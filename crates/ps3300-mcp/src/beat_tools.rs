//! hold_beating_drone: hold an interval or a chord and keep the beat between two of its panels at
//! a rate or a tempo. It sits on its own router (`beat_router`), joined to the main one in
//! `server.rs`.
//!
//! The job holds the notes with `Engine::sustain`, renewed every few seconds without a second
//! note-on, so a job that dies leaves nothing sounding past the engine's 15 s hold. It reads the
//! synth input of the audio hub, feeds the band around the coincident partials to
//! `ps3300_audio::beat::BeatEstimator`, one reading per window, and hands each reading to
//! `ps3300_core::beats::BeatServo`, which trims FINE on the trimmed panel, starting where the plan
//! puts the target: through both panels' calibrations when both have one (`calibrated_partials`),
//! else through the knobs, never at the live FINE. FINE goes out at 10 bits
//! through a 41h dump stream (`Engine::start_fine_trim`), or by CC when asked or when no edit
//! buffer has been read. Every reading is logged as rate against time.
//!
//! A run that names no input reads the Synth audio input the person has open and opens none, since
//! an input nobody named can be the Mac's microphone ([`Hears`]). It is refused when none is open or
//! the open one looks like a microphone, and it ends when the person turns that input off or
//! chooses another. One that names another input needs Allow recording (`meant_input`), and ends
//! when the person takes that back.
//!
//! The governor counts the whole hold as sound: a hold that does not fit the hour's budget is
//! refused before anything plays. The job states its own cap, 20 minutes; the 60 s trajectory cap
//! does not apply, since nothing here is a trajectory. It stops on cancel_job or PANIC, when the
//! person at the workstation takes control, when the level guard trips, when a trajectory starts
//! (a trim is dropped while one plays), when a MIDI file starts that plays on or changes a panel the
//! drone holds, its `patch` included (it has that panel's keys and may set its FINE), when an edit
//! sets the pitch (FINE, COARSE, SCALE or TEMPERAMENT) of a panel it holds (apply_semantic_patch,
//! set_microtuning, load_preset and play_factory_gesture, which ask through `DroneClaims` and wait
//! for the drone to release its notes and end its trim before the edit lands), when FINE sits at its
//! end stop, when a sample of the audio it reads the beat from reaches the -0.5 dBFS clip line a
//! take is refused at (`input_clipped`, the same `CLIP_DBFS`, checked on every read before the
//! estimator sees it), or when no beat reads for a minute. It is refused while such a trajectory or
//! file already plays ([`plays_over`]). An edit that leaves the held panels' pitch alone (a filter, an envelope,
//! the mixer, a free panel) lets it run: the servo trims FINE only, and those fields do not move
//! the pitch it holds. A MIDI file on the other panels plays alongside: its notes may still reach the band
//! the estimator reads, which the caller keeps clear by register. While locked it appends the pair's drift to the unit's drift log once a minute and at
//! the end.
//!
//! With `when_unsure` `wait` the servo never searches. A reading that is weak, missing or holds two
//! rates, a key down on a panel of the pair and a free panel's key with a partial in the band each
//! leave FINE where it is (`ps3300_core::beat_doubt`), and it is trimmed again only once the beat
//! has read clean for a set time. A key is read from what the synth's keyboard and the file player
//! report, so a key nothing reports is not seen; the two rates it makes are. Such a run has no
//! limit on unread readings, so it ends on a lost connection instead, and when the pitch of a held
//! panel is changed by hand.
//!
//! Every run ends when the FINE it trims is somebody else's ([`RunFine`]): the person turns it in the
//! window or on the synth, comes to keep it or its panel, or another sound is loaded. The run moves it
//! no further from then on. With `put_back` FINE returns to its value from before the run, at
//! 10 bits, however the run ends, unless something has set it since the servo did: a hand, a
//! trajectory that names it, a file's patch, a loaded sound. A keep has not set it, so it goes back to
//! the person's own value past one. Under a trajectory it goes to its CC step at once and to its 10
//! bits when the trajectory has ended, and the job lasts until then. The job and its claim end only
//! once the synth has the value again (`RunFine::is_back`), since a START or an edit that waited for
//! them reads FINE next. While the run goes, undo points and saved sounds hold the FINE it puts back
//! (`SynthEngineState::trimmed_fine`).
//!
//! The Pulse page starts the same run ([`Ps3300McpServer::start_window_pulse`]) as a window job,
//! waiting and putting back, with no lease and no charge, and reads [`PulseNow`] while it goes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ps3300_audio::analysis::{CLIP_DBFS, midi_to_hz};
use ps3300_audio::beat::{BeatEstimator, BeatOptions, BeatReading};
use ps3300_audio::consent::{Recording, Source};
use ps3300_audio::hub::peak_dbfs;
use ps3300_audio::{GuardPolicy, HubInput, Role};
use ps3300_core::beat_doubt::{Doubt, SURE_CONFIDENCE, SURE_FOR_S, SURE_READINGS, SureGate};
use ps3300_core::beats::{self, BeatServo, Coincidence, FineResolution, HoldReading, HoldStats, ServoConfig, StepSize};
use ps3300_core::cc::panel::SG_FINE;
use ps3300_core::drift::{self, DriftEntry, PairDrift};
use ps3300_core::hardware::CcTarget;
use ps3300_core::pot_law::PotLaw;
use ps3300_core::profile::{PanelCorrection, pair_calibration_in_words};
use ps3300_core::scala::{TuningCorrection, pot_sounds};
use ps3300_core::semantic::SemanticPatch;
use ps3300_midi::operation::Operation;
use ps3300_midi::{Engine, EngineStatus, ServoStatus};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::clock;
use crate::jobs::JobFuture;
use crate::meant_input::{self, INPUT_GONE, Reading};
use crate::measure;
use crate::server::{MidiMode, LevelGuardParams, Ps3300McpServer, SwoopPause, Use, fail, ok, with_own_input};

/// Longest hold, minutes: the job's own cap.
pub const MAX_MINUTES: f64 = 20.0;
const MIN_MINUTES: f64 = 0.5;
const DEFAULT_MINUTES: f64 = 5.0;
/// How near the target a held rate must stay, BPM: the Phase 3 criterion.
const HOLD_BPM: f64 = 1.0;
/// Expected reading sds a hold keeps inside [`HOLD_BPM`] beyond half a FINE step
/// ([`DronePlan::hold_check`]): at 2.5 about 1 reading in 160 crosses on one side.
const HOLD_MARGIN_SDS: f64 = 2.5;
const DEFAULT_WINDOW_S: f64 = 4.0;
const MIN_WINDOW_S: f64 = 2.0;
const MAX_WINDOW_S: f64 = 10.0;
const DEFAULT_MAX_PARTIAL: u32 = 8;
const MAX_PARTIAL: u32 = 16;
/// The pair's partials must sit this close, cents, with the trimmed panel's FINE at 0.
const MAX_COINCIDENCE_CENTS: f64 = 25.0;
/// The FINE the target needs must stay this far inside FINE's 100 cents.
const FINE_MARGIN_CENTS: f64 = 5.0;
/// audition_chord's default velocity.
const VELOCITY: u8 = 96;
/// The engine's longest hold. The drone renews it every `RENEW`, so a job that stops renewing
/// leaves its notes sounding at most this long.
const HOLD_MS: u64 = ps3300_midi::engine::MAX_HOLD_MS;
const RENEW: Duration = Duration::from_secs(5);
/// Dumps a second at most on the 10-bit path: the top of the 1 to 20 Hz the 41h stream ran at
/// without a click (`reference/measured-response.md`, 41h dumps).
const TRIM_RATE_HZ: f32 = 20.0;
/// How long a run that is over waits for the synth to have the FINE it put back. That leaves with the
/// worker's next 10 ms tick; the rest is margin for a busy machine.
const PUT_BACK_LIMIT: Duration = Duration::from_secs(1);
/// Audio after a FINE move is skipped this long. On the 10-bit path the move waits up to one dump
/// period (50 ms at 20 Hz) and a 10 ms worker tick to leave; on the CC path only the tick. How long
/// the synth then takes to apply the new FINE, from a CC or a 41h dump, and settle at the new pitch
/// is not measured: the 8.2 ms of `reference/measured-response.md` (f) is note-on to audio onset,
/// not a control change. The rest of the 100 ms is margin for that unmeasured part.
const MOVE_LATENCY: Duration = Duration::from_millis(100);
/// Audio at the start is skipped this long, past the notes' attack.
const START_SETTLE: Duration = Duration::from_millis(500);
const TICK: Duration = Duration::from_millis(20);
/// The job stops when no confident reading came for this long.
const UNREAD_LIMIT: Duration = Duration::from_secs(60);
/// The job stops after FINE sat at its end stop this many readings in a row.
const PINNED_LIMIT: u32 = 5;
/// The job stops after this many side probes past the first.
const MAX_REPROBES: u32 = 10;
/// A locked servo appends its pair's drift this often.
const DRIFT_EVERY: Duration = Duration::from_secs(60);
/// Most rows the result's log keeps; the oldest go first.
const MAX_LOG_ROWS: usize = 1200;
const UNDO_LABEL: &str = "Beating drone";
/// Between the notes' release and FINE going back, so the start of their fall keeps its pitch.
const FALL: Duration = Duration::from_millis(400);
/// Why the window's own stop ended its pulse.
pub const PULSE_STOPPED: &str = "stopped from the Pulse page";
/// Why START did nothing while another job or a recording goes on.
pub const STILL_PLAYS: &str = "Something else is still playing or recording. Stop it first";
const TOOL: &str = "hold_beating_drone";
const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DroneNote {
    /// Panel that plays it: 1 LEFT, 2 CENTER, 3 RIGHT.
    pub panel: u8,
    /// MIDI key, 48 (C3) to 96 (C7).
    pub key: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The trimmed panel's partial above the reference panel's.
    Sharp,
    /// Below it.
    Flat,
}

/// What the servo does while the beat reads unsure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WhenUnsure {
    /// Two windows in a row with no reading move FINE to look for a beat that can be read.
    #[default]
    Search,
    /// FINE stays where it is until the beat has read clean for 8 s and two readings in a row.
    Wait,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldBeatingDroneParams {
    /// The held notes, 2 or 3, each on its own panel. Needs multi-channel MIDI mode.
    pub notes: Vec<DroneNote>,
    /// The panel whose FINE the servo trims, 1 to 3. Default the second note's panel.
    #[serde(default)]
    pub trim_panel: Option<u8>,
    /// The panel it beats against, 1 to 3. Default the first other note's panel.
    #[serde(default)]
    pub against_panel: Option<u8>,
    /// Beat rate to hold, Hz, 0.2 to 8. Give this or tempo_bpm.
    #[serde(default)]
    pub target_hz: Option<f64>,
    /// Tempo to hold the beat at, BPM, through throbs_per_beat. Give this or target_hz.
    #[serde(default)]
    pub tempo_bpm: Option<f64>,
    /// Beats (throbs) of the drone per beat of the tempo, 0.25 to 8. Default 1.
    #[serde(default)]
    pub throbs_per_beat: Option<f64>,
    /// Hold the trimmed panel's partial sharp of the reference partial (default) or flat.
    #[serde(default)]
    pub side: Option<Side>,
    /// How long to hold, minutes, 0.5 to 20. Default 5. The governor counts all of it as sound.
    #[serde(default)]
    pub minutes: Option<f64>,
    /// How FINE reaches the synth: ten_bit (default; 41h dumps, about 0.2 cents a step, measured at
    /// 0.188 to 0.194 cents a step under the beat lock) or cc (about 1.57 cents a step, 7.25 BPM a
    /// step at a 2 Hz beat on C3).
    #[serde(default)]
    pub resolution: Option<FineResolution>,
    /// Audio each reading covers, seconds, 2 to 10. Default 4. It must hold two beats.
    #[serde(default)]
    pub window_s: Option<f64>,
    /// Highest partial number searched for the coincidence, 1 to 16. Default 8.
    #[serde(default)]
    pub max_partial: Option<u32>,
    /// Minutes since the synth was powered on, when known: kept in the drift log.
    #[serde(default)]
    pub minutes_since_power_on: Option<f64>,
    /// search (default): before the beat is locked, two windows with no reading move FINE to look for one. wait: FINE
    /// stays put while a reading is missing, under 0.7 confident or holds two rates, while a key is down on a held
    /// panel, or while a free panel's key has a partial in the band; the log says why, and the servo goes on once the
    /// beat has read clean for 8 s and two readings in a row.
    #[serde(default)]
    pub when_unsure: Option<WhenUnsure>,
    /// true puts the trimmed panel's FINE back to its value from before the drone, at 10 bits, when it ends. Default
    /// false: FINE stays where the servo left it.
    #[serde(default)]
    pub put_back: Option<bool>,
    /// Level guard settings for the hold.
    #[serde(default)]
    pub level_guard: Option<LevelGuardParams>,
    /// Audio input to read the beat from, by name or part of it. Default: the open Synth audio input; with none open the
    /// call is refused. Any other input needs Allow recording in the window.
    #[serde(default)]
    pub input_device: Option<String>,
    /// Input channel to read, 1-based. Default: the synth's, or 1 on another device. Any channel but the
    /// synth's needs input_device too.
    #[serde(default)]
    pub input_channel: Option<u16>,
    /// Plan only: say which partials beat, the target detune, the step sizes and whether the hold
    /// fits the governor, and play nothing.
    #[serde(default)]
    pub dry_run: Option<bool>,
}

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

/// Musical inputs only. No device selection, guard settings or execution switch.
#[derive(Debug, Default, Clone, Copy)]
pub struct DroneRequest<'a> {
    pub notes: &'a [DroneNote],
    pub trim_panel: Option<u8>,
    pub against_panel: Option<u8>,
    pub target_hz: Option<f64>,
    pub tempo_bpm: Option<f64>,
    pub throbs_per_beat: Option<f64>,
    pub side: Option<Side>,
    pub minutes: Option<f64>,
    pub resolution: Option<FineResolution>,
    pub window_s: Option<f64>,
    pub max_partial: Option<u32>,
}

impl HoldBeatingDroneParams {
    fn request(&self) -> DroneRequest<'_> {
        DroneRequest {
            notes: &self.notes,
            trim_panel: self.trim_panel,
            against_panel: self.against_panel,
            target_hz: self.target_hz,
            tempo_bpm: self.tempo_bpm,
            throbs_per_beat: self.throbs_per_beat,
            side: self.side,
            minutes: self.minutes,
            resolution: self.resolution,
            window_s: self.window_s,
            max_partial: self.max_partial,
        }
    }
}

/// All evidence used by a plan. No engine, device, session or job is reachable from here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DroneSnapshot {
    pub patch: SemanticPatch,
    pub mode: MidiMode,
    pub corrections: [Option<TuningCorrection>; 3],
    pub laws: [PotLaw; 3],
}

impl DroneSnapshot {
    /// Pure calculation shared by Stage and both paths of hold_beating_drone.
    pub fn plan(&self, request: &DroneRequest<'_>) -> Result<DronePlan, String> {
        self.mode.require_per_panel()?;
        calculate(request, &self.patch, &self.corrections, self.laws)
    }
}

/// A checked drone: what plays, which pair beats, and the servo's target.
#[derive(Debug, Clone)]
pub struct DronePlan {
    /// (key, 0-based panel).
    notes: Vec<(u8, u8)>,
    trim: usize,
    against: usize,
    pub coincidence: Coincidence,
    pub target_hz: f64,
    throbs_per_beat: f64,
    sharp: bool,
    pub resolution: FineResolution,
    minutes: f64,
    pub window_s: f64,
    pub band_hz: f64,
    /// FINE the servo starts from, cents: where the plan puts the target (`start_from`).
    pub start_fine: f64,
    // Keep the servo and estimator on the original knob-model coincidence.
    // Predictions use the absolute frequencies from the selected tuning model.
    predicted_reference: f64,
    predicted_trim_at_zero: f64,
    /// What `start_fine` was read through: "calibration" when both panels of the pair have one,
    /// else "knobs".
    pub start_from: &'static str,
    /// The trimmed panel's FINE before the drone, cents.
    live_fine: f64,
    /// Partials of a third note inside the band, which would beat into the reading.
    pub crowding: Vec<String>,
}

/// The sounding Hz of `key` on panel `i`: footage, COARSE, the key's pot and, unless `with_fine`
/// is false, FINE.
fn sounding_hz(sem: &SemanticPatch, i: usize, key: u8, with_fine: bool) -> f64 {
    let p = &sem.panels[i];
    let cents = p.temperament_cents[usize::from(key % 12)] + if with_fine { p.fine_cents } else { 0.0 };
    f64::from(midi_to_hz(f32::from(key) + measure::sounding_offset(sem, Some(i)) + cents / 100.0))
}

/// The partials of `key` on panel `i` within `band_hz` of `partial`: number and Hz.
fn partials_in_band(sem: &SemanticPatch, i: usize, key: u8, partial: f64, band_hz: f64) -> impl Iterator<Item = (u32, f64)> {
    let f = sounding_hz(sem, i, key, true);
    (1..=MAX_PARTIAL).map(move |h| (h, f64::from(h) * f)).filter(move |(_, x)| (x - partial).abs() <= band_hz)
}

impl DronePlan {
    /// Model at the nearest available grid point, including any clamping of the start.
    pub fn predicted_hz(&self) -> f64 {
        self.predicted_at(self.resolution.quantize(self.start_fine))
    }

    /// The rate the model gives with the trimmed panel's FINE at `fine` cents.
    pub fn predicted_at(&self, fine: f64) -> f64 {
        (self.predicted_trim_at_zero * (fine / 1200.0).exp2() - self.predicted_reference).abs()
    }

    /// A difference of two beat rates as cents of the trimmed panel. A rate has no sign, so this
    /// is the pitch error only while both rates are on the same side of the coincidence.
    fn rate_in_cents(&self, hz: f64) -> f64 {
        hz * 1200.0 / (self.partial_hz() * std::f64::consts::LN_2)
    }

    /// Reference partial in the same model as the predicted beat.
    pub fn predicted_reference_hz(&self) -> f64 {
        self.predicted_reference
    }

    /// Conservative room on the tighter side, inside the planner's FINE margin.
    pub fn headroom_cents(&self) -> f64 {
        (beats::FINE_LIMIT_CENTS - FINE_MARGIN_CENTS - self.resolution.quantize(self.start_fine).abs()).max(0.0)
    }

    fn hold(&self) -> Duration {
        Duration::from_secs_f64(self.minutes * 60.0)
    }

    /// The panels it holds a note on.
    fn panels(&self) -> [bool; 3] {
        std::array::from_fn(|i| self.notes.iter().any(|&(_, q)| usize::from(q) == i))
    }

    /// The MIDI key it holds on the trimmed panel and on the one that beats against it.
    fn pair_keys(&self) -> [u8; 2] {
        [self.trim, self.against].map(|i| self.notes.iter().find(|n| usize::from(n.1) == i).map_or(0, |n| n.0))
    }

    fn partial_hz(&self) -> f64 {
        self.coincidence.reference_partial_hz
    }

    fn servo_config(&self, resolution: FineResolution) -> ServoConfig {
        ServoConfig::new(self.partial_hz(), self.target_hz, self.sharp, resolution)
    }

    /// The detune the target needs, cents.
    fn target_detune(&self) -> f64 {
        self.servo_config(self.resolution).target_detune()
    }

    /// One BPM of the tempo as a beat rate, Hz.
    fn bpm_hz(&self) -> f64 {
        self.throbs_per_beat / 60.0
    }

    fn bpm(&self, hz: f64) -> f64 {
        beats::beat_hz_to_bpm(hz, self.throbs_per_beat)
    }

    /// Whether the FINE grid can hold the rate within [`HOLD_BPM`] wherever the target falls between
    /// two points: the worst case is a target halfway, each neighbour half a step off, and then
    /// [`HOLD_MARGIN_SDS`] expected reading sds must still fit inside [`HOLD_BPM`]. The night of
    /// 2026-12-10 a unison at C3 had its target halfway between 10-bit points 0.98 BPM apart and
    /// 7 of 209 settled readings fell outside; at C2 the step was 0.40 to 0.47 and all 209 held.
    fn hold_check(&self) -> (Value, Option<String>) {
        let detune = self.target_detune();
        let bpm = |cents: f64| StepSize::at(self.partial_hz(), detune, cents, self.throbs_per_beat).bpm.abs();
        let step = bpm(self.resolution.step_cents());
        let sd = bpm(beats::EXPECTED_READING_NOISE_CENTS);
        let room = HOLD_BPM - HOLD_MARGIN_SDS * sd;
        let holds = step / 2.0 <= room;
        let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
        let v = json!({
            "step_bpm": r3(step),
            "half_step_bpm": r3(step / 2.0),
            "expected_reading_sd_bpm": r3(sd),
            "room_bpm": r3(room),
            "holds": holds,
            "rule": "half a FINE step must be at most 1 BPM less 2.5 expected reading sds, so a target halfway between two points still holds",
        });
        let warning = (!holds).then(|| {
            format!(
                "half a FINE step is {:.2} BPM, over the {:.2} BPM left inside 1 BPM after 2.5 reading sds ({:.2} BPM each): if the \
                 target falls between two points some readings will leave 1 BPM whatever the servo does. Hold on a lower \
                 coincident partial (8', or one near 65 Hz), where a 10-bit step is under about 0.5 BPM",
                step / 2.0,
                room.max(0.0),
                sd
            )
        });
        (v, warning)
    }

    fn json(&self) -> Value {
        let detune = self.target_detune();
        let fine_needed = detune - self.coincidence.cents_apart;
        let steps = |step: f64| json!(StepSize::at(self.partial_hz(), detune, step, self.throbs_per_beat));
        let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
        let (hold_check, warning) = self.hold_check();
        let mut v = json!({
            "notes": self.notes.iter().map(|&(k, p)| json!({ "panel": p + 1, "name": PANEL_NAMES[usize::from(p)], "key": k })).collect::<Vec<_>>(),
            "trim_panel": self.trim + 1,
            "against_panel": self.against + 1,
            "coincidence": {
                "reference_partial": self.coincidence.reference_partial,
                "trim_partial": self.coincidence.trim_partial,
                "reference_partial_hz": r3(self.coincidence.reference_partial_hz),
                "trim_partial_hz_at_fine_0": r3(self.coincidence.trim_partial_hz),
                "cents_apart_at_fine_0": r3(self.coincidence.cents_apart),
            },
            "target": {
                "hz": r3(self.target_hz),
                "bpm": r3(self.bpm(self.target_hz)),
                "throbs_per_beat": self.throbs_per_beat,
                "side": if self.sharp { "sharp" } else { "flat" },
                "detune_cents": r3(detune),
                "fine_cents_if_no_drift": r3(fine_needed),
                "one_bpm_hz": r3(self.bpm_hz()),
            },
            "start_fine_cents": r3(self.start_fine),
            "start_from": self.start_from,
            "live_fine_cents": r3(self.live_fine),
            "resolution": self.resolution,
            "step_sizes": {
                "fine_ten_bit": steps(beats::FINE_TEN_BIT_STEP_CENTS),
                "fine_cc": steps(beats::FINE_CC_STEP_CENTS),
                "temperament_pot_cc_measured": steps(beats::POT_CC_STEP_CENTS_MEASURED),
            },
            "estimator": { "center_hz": r3(self.partial_hz()), "band_hz": r3(self.band_hz), "window_s": self.window_s },
            "minutes": self.minutes,
            "crowding": self.crowding,
            "hold_check": hold_check,
        });
        if let Some(w) = warning {
            v["warnings"] = json!([w]);
        }
        v
    }
}

/// Reference and trim partial frequencies in Hz with the trimmed
/// panel's FINE at 0, each key read through its panel's calibration: the pot as
/// `scala::pot_sounds` reads it (what the key sounds with FINE at the calibration's), and FINE one
/// cent per cent away from the calibration's (FINE +50 measured +50.6). `None` unless both panels
/// have a calibration. The knob model the coincidence is found with reads each pot as the cents
/// sent and leaves out what the calibration measured; on 2026-12-10 it put the pair's meeting
/// point 12 cents from where the calibrated pots had placed it.
fn calibrated_partials(sem: &SemanticPatch, against: (usize, u8), trim: (usize, u8), co: &Coincidence, corrections: &[Option<TuningCorrection>; 3], laws: [PotLaw; 3]) -> Option<(f64, f64)> {
    let hz = |(i, key): (usize, u8), fine: f64| -> Option<f64> {
        let c = corrections[i].as_ref()?;
        let k = usize::from(key % 12);
        let cents = pot_sounds(laws[i], sem.panels[i].temperament_cents[k], k, Some(c)) + fine - f64::from(c.fine_cents);
        Some(f64::from(midi_to_hz(f32::from(key) + measure::sounding_offset(sem, Some(i)))) * (cents / 1200.0).exp2())
    };
    let f_ref = hz(against, f64::from(sem.panels[against.0].fine_cents))?;
    let f_trim = hz(trim, 0.0)?;
    Some((f64::from(co.reference_partial) * f_ref, f64::from(co.trim_partial) * f_trim))
}

/// Check a call against the live patch and plan the drone. Plays nothing. `corrections` are the
/// panels' calibrations, which place the servo's start when both panels of the pair have one, read
/// through `laws`, each panel's pot law (`Engine::pot_law`).
fn calculate(p: &DroneRequest<'_>, sem: &SemanticPatch, corrections: &[Option<TuningCorrection>; 3], laws: [PotLaw; 3]) -> Result<DronePlan, String> {
    if !(2..=3).contains(&p.notes.len()) {
        return Err(format!("{} notes: give 2 or 3, each on its own panel", p.notes.len()));
    }
    let mut notes: Vec<(u8, u8)> = Vec::new();
    for n in p.notes {
        if !(1..=3).contains(&n.panel) {
            return Err(format!("panel {} is not 1, 2 or 3", n.panel));
        }
        if !(ps3300_core::cc::NOTE_MIN..=ps3300_core::cc::NOTE_MAX).contains(&n.key) {
            return Err(format!("key {} is not 48 to 96", n.key));
        }
        if notes.iter().any(|&(_, q)| q == n.panel - 1) {
            return Err(format!("panel {} holds two notes; give each note its own panel", n.panel));
        }
        notes.push((n.key, n.panel - 1));
    }
    let panel_of = |name: &str, v: u8| -> Result<usize, String> {
        if !(1..=3).contains(&v) {
            return Err(format!("{name} {v} is not 1, 2 or 3"));
        }
        if !notes.iter().any(|&(_, q)| q == v - 1) {
            return Err(format!("{name} {v} plays none of the notes"));
        }
        Ok(usize::from(v - 1))
    };
    let trim = match p.trim_panel {
        Some(v) => panel_of("trim_panel", v)?,
        None => usize::from(notes[1].1),
    };
    let against = match p.against_panel {
        Some(v) => panel_of("against_panel", v)?,
        None => notes.iter().map(|&(_, q)| usize::from(q)).find(|&q| q != trim).unwrap_or(0),
    };
    if trim == against {
        return Err(format!("trim_panel and against_panel are both {}; the servo needs two panels", trim + 1));
    }
    let throbs = p.throbs_per_beat.unwrap_or(1.0);
    if !(throbs.is_finite() && (0.25..=8.0).contains(&throbs)) {
        return Err(format!("throbs_per_beat {throbs}: 0.25 to 8"));
    }
    let target_hz = match (p.target_hz, p.tempo_bpm) {
        (Some(hz), None) => hz,
        (None, Some(bpm)) if bpm.is_finite() && bpm > 0.0 => beats::tempo_to_beat_hz(bpm, throbs),
        (None, Some(bpm)) => return Err(format!("tempo_bpm {bpm} must be above 0")),
        _ => return Err("give target_hz or tempo_bpm: exactly one of them".into()),
    };
    if !(target_hz.is_finite() && (beats::MIN_BEAT_HZ..=beats::MAX_BEAT_HZ).contains(&target_hz)) {
        return Err(format!("a beat of {target_hz:.3} Hz is outside the 0.2 to 8 Hz the estimator reads"));
    }
    let minutes = p.minutes.unwrap_or(DEFAULT_MINUTES);
    if !(minutes.is_finite() && (MIN_MINUTES..=MAX_MINUTES).contains(&minutes)) {
        return Err(format!("minutes {minutes}: {MIN_MINUTES} to {MAX_MINUTES}"));
    }
    let window_s = p.window_s.unwrap_or(DEFAULT_WINDOW_S);
    if !(window_s.is_finite() && (MIN_WINDOW_S..=MAX_WINDOW_S).contains(&window_s)) {
        return Err(format!("window_s {window_s}: {MIN_WINDOW_S} to {MAX_WINDOW_S}"));
    }
    if window_s * target_hz < 2.0 {
        return Err(format!("window_s {window_s} holds {:.1} beats at {target_hz:.3} Hz; it must hold two", window_s * target_hz));
    }
    let max_partial = p.max_partial.unwrap_or(DEFAULT_MAX_PARTIAL);
    if !(1..=MAX_PARTIAL).contains(&max_partial) {
        return Err(format!("max_partial {max_partial}: 1 to {MAX_PARTIAL}"));
    }
    let off: Vec<String> = notes
        .iter()
        .map(|&(_, q)| usize::from(q))
        .filter(|&q| !sem.mixer.channel_on(q) || sem.mixer.channel_volume(q) <= 0.0)
        .map(|q| format!("{} ({})", q + 1, PANEL_NAMES[q]))
        .collect();
    if !off.is_empty() {
        return Err(format!("panel {} is off in the mixer, so nothing would sound; turn its channel on first", off.join(", ")));
    }
    let key_of = |panel: usize| notes.iter().find(|&&(_, q)| usize::from(q) == panel).map_or(60, |&(k, _)| k);
    let f_ref = sounding_hz(sem, against, key_of(against), true);
    let f_trim = sounding_hz(sem, trim, key_of(trim), false);
    let Some(coincidence) = beats::coincidence(f_ref, f_trim, max_partial, MAX_COINCIDENCE_CENTS) else {
        return Err(format!(
            "no partial of panel {} (up to {max_partial}) lies within {MAX_COINCIDENCE_CENTS} cents of one of panel {}, so they \
             do not beat; pick an interval such as a unison, an octave, a fifth or a third",
            trim + 1,
            against + 1
        ));
    };
    let sharp = p.side.unwrap_or(Side::Sharp) == Side::Sharp;
    let resolution = p.resolution.unwrap_or(FineResolution::TenBit);
    let partial = coincidence.reference_partial_hz;
    let detune = beats::detune_for_beat(partial, target_hz, sharp)
        .ok_or_else(|| format!("no flat detune beats at {target_hz:.3} Hz against a {partial:.1} Hz partial"))?;
    let fine_needed = detune - coincidence.cents_apart;
    let reach = beats::FINE_LIMIT_CENTS - FINE_MARGIN_CENTS;
    if fine_needed.abs() > reach {
        return Err(format!(
            "the target needs FINE near {fine_needed:.1} cents on panel {}, beyond the {reach} cents the servo keeps within",
            trim + 1
        ));
    }
    let f_min = f_ref.min(f_trim);
    let band_hz = (ps3300_audio::beat::DEFAULT_BAND_HZ + 0.02 * partial).min(f_min / 3.0);
    if band_hz < target_hz + 2.0 {
        return Err(format!("the band around the {partial:.1} Hz partial is {band_hz:.1} Hz wide, too narrow for a {target_hz:.2} Hz beat"));
    }
    let mut crowding = Vec::new();
    for &(k, q) in notes.iter().filter(|&&(_, q)| usize::from(q) != trim && usize::from(q) != against) {
        for (h, x) in partials_in_band(sem, usize::from(q), k, partial, band_hz) {
            crowding.push(format!("partial {h} of panel {} at {x:.1} Hz is inside the band; its beats join the reading", q + 1));
        }
    }
    // The servo starts where the plan puts the target, not at the live FINE: on 2026-12-10
    // set_microtuning had left the pair at the coincidence, 0.27 to 0.32 Hz, too slow for a 4 s
    // window, and the drone never locked.
    let (ideal_fine, start_from, predicted_reference, predicted_trim_at_zero) = match calibrated_partials(sem, (against, key_of(against)), (trim, key_of(trim)), &coincidence, corrections, laws) {
        Some((a, b)) => (detune - beats::cents(a, b), "calibration", a, b),
        None => (fine_needed, "knobs", partial, coincidence.trim_partial_hz),
    };
    Ok(DronePlan {
        notes,
        trim,
        against,
        coincidence,
        target_hz,
        throbs_per_beat: throbs,
        sharp,
        resolution,
        minutes,
        window_s,
        band_hz,
        start_fine: ideal_fine.clamp(-reach, reach),
        predicted_reference,
        predicted_trim_at_zero,
        start_from,
        live_fine: f64::from(sem.panels[trim].fine_cents),
        crowding,
    })
}

// ---------------------------------------------------------------------------
// Edits that set a held panel's pitch
// ---------------------------------------------------------------------------

/// The fields that set a panel's pitch. The servo trims FINE to hold the beat, so a change to any
/// of them on a held panel is one it would trim against; FINE itself is the servo's.
const PITCH_FIELDS: [&str; 4] = ["FINE", "COARSE", "SCALE", "TEMPERAMENT"];

/// How long an edit waits for a drone it asked to stop to release its notes and end its trim.
/// Covers the 3 s a starting drone waits for audio, which checks the request too.
const YIELD_LIMIT: Duration = Duration::from_secs(4);

/// The pitch fields a partial patch sets on each panel, `all_panels` included.
pub(crate) fn pitch_fields(p: &ps3300_core::semantic::PartialSemanticPatch) -> [Vec<&'static str>; 3] {
    std::array::from_fn(|i| {
        let mut x = p.all_panels.clone().unwrap_or_default();
        if let Some(own) = p.panel(i) {
            x.merge(own);
        }
        let set = [x.fine_cents.is_some(), x.coarse_semitones.is_some(), x.scale.is_some(), x.temperament_cents.is_some()];
        PITCH_FIELDS.iter().zip(set).filter(|(_, s)| *s).map(|(f, _)| *f).collect()
    })
}

/// Every pitch field on every panel: what a preset load sets.
pub(crate) fn every_pitch_field() -> [Vec<&'static str>; 3] {
    std::array::from_fn(|_| PITCH_FIELDS.to_vec())
}

/// The panels each running hold_beating_drone job holds, shared by every clone of the server, so
/// an edit that sets one of their pitches can stop the drone before the edit lands.
#[derive(Debug, Clone, Default)]
pub(crate) struct DroneClaims {
    inner: Arc<Mutex<ClaimList>>,
    /// What the running drone reads now, or the last one and why it ended.
    now: Arc<Mutex<Option<PulseNow>>>,
    /// The pitch each panel had before a tuning character was chosen (`tuning_character_tools`).
    pub(crate) before_character: Arc<Mutex<crate::tuning_character_tools::Before>>,
}

/// A held pulse as it stands, for the window: what it should beat at, what was read, how sure that
/// is, and whether the servo acts on it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PulseNow {
    /// Started from the window, which may stop it.
    pub from_window: bool,
    pub target_hz: f64,
    /// The rate the model gives at the FINE the newest reading was made at; at the start, at the
    /// plan's FINE.
    pub predicted_hz: f64,
    /// The newest reading: rate in Hz and confidence, 0 to 1. `None` where a window held no beat,
    /// and while a key keeps the audio from being read.
    pub reading: Option<(f64, f64)>,
    /// Why the servo leaves FINE alone, while it does.
    pub holding: Option<String>,
    /// The doubt is over and clean readings are being counted.
    pub settling: bool,
    /// The servo knows which side of the coincidence it is on and holds the rate.
    pub locked: bool,
    /// Which calibration the plan was read through, and how old it was at the start, in words.
    pub calibration: String,
    /// 0-based panels: the one trimmed and the one it beats against.
    pub trim: usize,
    pub against: usize,
    /// Cents the trimmed panel sounds above the other beyond what the knobs say, once locked.
    pub pair_cents: Option<f64>,
    /// The drift log's newest reading of the same pair from before this run: Unix seconds, cents.
    pub earlier: Option<(u64, f64)>,
    /// Minutes the synth has been on, as of the newest reading, where a calibration of this
    /// connection was given them.
    pub on_for_min: Option<f64>,
    /// Why it ended, once it has, in the page's words ([`Said::page`]).
    pub ended: Option<String>,
}

/// Why something was refused or ended, said twice: in full for an agent, a job's result and the
/// log, and for the person at the window in short words that name no tool and fit two rows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Said {
    pub(crate) full: String,
    pub(crate) page: String,
}

impl Said {
    pub(crate) fn new(full: impl Into<String>, page: impl Into<String>) -> Self {
        Self { full: full.into(), page: page.into() }
    }
}

/// A reason nothing here has words for yet.
impl From<String> for Said {
    fn from(full: String) -> Self {
        Self::new(full, "It did not work. The log says why")
    }
}

/// Marks the shown pulse ended however its job ends, a dropped future included.
struct ShownPulse(DroneClaims);

impl ShownPulse {
    fn set(&self, change: impl FnOnce(&mut PulseNow)) {
        if let Some(now) = self.0.lock_now().as_mut() {
            change(now);
        }
    }

    fn ended(&self, why: &str) {
        self.set(|now| {
            now.ended.get_or_insert_with(|| why.to_owned());
        });
    }
}

impl Drop for ShownPulse {
    fn drop(&mut self) {
        self.ended("it was cut off");
    }
}

#[derive(Debug, Default)]
struct ClaimList {
    next: u64,
    held: Vec<Claim>,
}

#[derive(Debug)]
struct Claim {
    id: u64,
    panels: [bool; 3],
    /// Why an edit asked the drone to stop, once one has.
    stop: Option<String>,
}

/// A drone's claim on its panels, given up when the job's future ends, after its cleanup.
struct ClaimGuard {
    claims: DroneClaims,
    id: u64,
}

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        self.claims.lock().held.retain(|c| c.id != self.id);
    }
}

impl DroneClaims {
    fn lock(&self) -> std::sync::MutexGuard<'_, ClaimList> {
        crate::poison::lock(&self.inner, "drone claims")
    }

    fn lock_now(&self) -> std::sync::MutexGuard<'_, Option<PulseNow>> {
        crate::poison::lock(&self.now, "the pulse shown")
    }

    /// Hold `panels` for a drone, or why not: one drone at a time holds a panel, since two would
    /// trim one FINE against each other.
    fn hold(&self, panels: [bool; 3]) -> Result<ClaimGuard, String> {
        let mut list = self.lock();
        let taken: Vec<&str> = (0..3).filter(|&i| panels[i] && list.held.iter().any(|c| c.panels[i])).map(|i| PANEL_NAMES[i]).collect();
        if !taken.is_empty() {
            let why = format!(
                "a {TOOL} job still holds {}. Nothing was started. Stop it with cancel_job, or wait until get_job shows it ended",
                taken.join(" and ")
            );
            tracing::warn!("{TOOL} refused: {why}");
            return Err(why);
        }
        list.next += 1;
        let id = list.next;
        list.held.push(Claim { id, panels, stop: None });
        Ok(ClaimGuard { claims: self.clone(), id })
    }

    /// Why an edit asked the drone behind `guard` to stop, if one has.
    fn stop_asked(&self, guard: &ClaimGuard) -> Option<String> {
        self.lock().held.iter().find(|c| c.id == guard.id).and_then(|c| c.stop.clone())
    }

    /// Ask every drone whose panels `fields` sets a pitch on to stop. Returns the reason given to
    /// the first, `None` when no drone holds such a panel.
    fn ask_to_stop(&self, tool: &str, fields: &[Vec<&'static str>; 3]) -> Option<String> {
        let mut list = self.lock();
        let mut first = None;
        for c in list.held.iter_mut() {
            let parts: Vec<String> = (0..3)
                .filter(|&i| c.panels[i] && !fields[i].is_empty())
                .map(|i| format!("{} on {}", fields[i].join(", "), PANEL_NAMES[i]))
                .collect();
            if parts.is_empty() {
                continue;
            }
            let held = if parts.len() == 1 { "a panel the drone holds" } else { "panels the drone holds" };
            let why = format!("{tool} set {} ({held}), and the servo trims FINE against any change to a held panel's pitch", parts.join(" and "));
            c.stop.get_or_insert(why.clone());
            first.get_or_insert(why);
        }
        first
    }

    /// Ask every drone to stop, whatever it holds. False when none runs.
    fn ask_all_to_stop(&self, why: &str) -> bool {
        let mut list = self.lock();
        list.held.iter_mut().for_each(|c| {
            c.stop.get_or_insert(why.to_owned());
        });
        !list.held.is_empty()
    }

    /// Whether a drone that was asked to stop still holds its panels.
    fn any_asked(&self) -> bool {
        self.lock().held.iter().any(|c| c.stop.is_some())
    }
}

impl Ps3300McpServer {
    /// Before an edit that sets the pitch fields `fields` (per panel): stop any drone holding one
    /// of those panels and wait until it has released its notes and ended its trim, so the edit
    /// lands after the servo's last FINE write. `Ok(Some(reason))` when one stopped, `Ok(None)`
    /// when none held such a panel, Err (nothing changed) when it did not stop in time.
    pub(crate) async fn yield_drone(&self, tool: &str, fields: &[Vec<&'static str>; 3]) -> Result<Option<String>, String> {
        let Some(why) = self.drones().ask_to_stop(tool, fields) else { return Ok(None) };
        let until = Instant::now() + YIELD_LIMIT;
        while self.drones().any_asked() {
            if Instant::now() >= until {
                return Err(format!(
                    "{TOOL} was asked to stop ({why}) and still held its notes after {} s. Nothing was changed.",
                    YIELD_LIMIT.as_secs()
                ));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(Some(format!("{TOOL} stopped: {why}")))
    }

    /// The window closes: every drone lets its notes go, and a FINE that goes back has left for the
    /// synth before the engine stops, whose PANIC would drop it. Blocks until then, [`YIELD_LIMIT`]
    /// at most, so it is called off the runtime the drones run on and while that runtime still is.
    pub fn close_drones(&self) {
        if !self.drones().ask_all_to_stop("the window closed") {
            return;
        }
        let until = Instant::now() + YIELD_LIMIT;
        while self.drones().any_asked() {
            if Instant::now() >= until {
                tracing::warn!("the window closed before {TOOL} had let its notes go and put FINE back");
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

// ---------------------------------------------------------------------------
// The job
// ---------------------------------------------------------------------------

struct DroneRun {
    job: Ps3300McpServer,
    plan: DronePlan,
    policy: GuardPolicy,
    hears: Hears,
    panics: u64,
    minutes_since_power_on: Option<f64>,
    live: Arc<Mutex<Value>>,
    /// Leave FINE alone while the beat reads unsure ([`WhenUnsure::Wait`]).
    wait: bool,
    /// The trimmed panel's FINE as the run was asked for, so that a hand on it while the input is
    /// waited for counts.
    fine: RunFine,
    /// The person's own run from the window: no lease and no governor charge.
    window: bool,
    /// The calibration the plan was read through, as [`calibration_json`] gives it.
    calibration: Value,
    /// What the window is shown until the first reading.
    begins: PulseNow,
    /// The drone's claim on its panels. Dropped last, when the job's future ends, after
    /// `DroneCleanup` has released the notes and ended the trim and the synth has a FINE put back.
    claim: ClaimGuard,
}

/// One reading as the log keeps it. `read_at` is the FINE it was made at, `step.fine_cents` the FINE
/// after it.
fn row(t_s: f64, reading: Option<&BeatReading>, read_at: f64, step: &beats::ServoStep, plan: &DronePlan) -> Value {
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    json!({
        "t_s": r3(t_s),
        "rate_hz": reading.map(|r| r3(r.rate_hz)),
        "bpm": reading.map(|r| r3(plan.bpm(r.rate_hz))),
        "predicted_hz": r3(plan.predicted_at(read_at)),
        "confidence": reading.map(|r| r3(r.confidence)),
        "other_hz": reading.and_then(|r| r.other_hz).map(r3),
        "fine_cents": r3(step.fine_cents),
        "moved": step.moved,
        "phase": step.phase,
        "error_cents": step.error_cents.map(r3),
        "note": step.note,
    })
}

/// What a plan was read through: whether both panels of the pair had a calibration, where each came
/// from and how old it is.
fn calibration_json(plan: &DronePlan, used: &[Option<PanelCorrection>; 3]) -> Value {
    let pair = [plan.against, plan.trim];
    json!({
        "used": plan.start_from == "calibration",
        "says": pair_calibration_in_words(pair.map(|i| used[i].as_ref())),
        "panels": pair.map(|i| used[i].as_ref().map(|c| json!({
            "panel": i + 1,
            "source": c.source,
            "age_s": c.age_s,
            "minutes_since_power_on": c.minutes_since_power_on,
        }))),
    })
}

/// What a key that is down now makes doubtful in the pair's beat. Keys are read from the synth's
/// own keyboard, which plays LEFT in the multi-channel mode a drone needs, from the file that
/// plays and from the window's keys, which take the drone's hold over (`ours` are the keys of the
/// drone's own). A trajectory ends the drone, so its keys are not read.
fn key_doubt(engine: &Engine, st: &EngineStatus, plan: &DronePlan, ours: &[u8]) -> Option<Doubt> {
    let own = st.keyboard_notes_seen.held.iter().map(|&k| (Some(0), k));
    let played = st.midi_playback.iter().flat_map(|_| st.playback_notes.iter().copied());
    let shown = st.audition.iter().filter(|a| a.notes != ours).flat_map(|a| a.notes.iter().map(|&k| (a.panel, k)));
    let mut free = Vec::new();
    for (panel, key) in own.chain(played).chain(shown) {
        match panel.map(usize::from) {
            Some(i) if i != plan.trim && i != plan.against => free.push((i, key)),
            i => return Some(Doubt::KeyOnPair { panel: i.unwrap_or(plan.trim) as u8, key }),
        }
    }
    if free.is_empty() {
        return None;
    }
    let sem = engine.read(|s| s.semantic());
    free.into_iter()
        .find(|&(i, key)| sem.mixer.channel_on(i) && partials_in_band(&sem, i, key, plan.partial_hz(), plan.band_hz).next().is_some())
        .map(|(i, key)| Doubt::KeyInBand { panel: i as u8, key })
}

/// What sets a panel's pitch: its SCALE, COARSE, 12 pots and FINE.
type PitchKnobs = (ps3300_core::OctaveFootage, f32, [f32; 12], f32);

/// The pitch knobs of the held panels as the live patch shows them, for a run that ends when a hand
/// moves one. The trimmed panel's FINE is not among them: the run moves that one, and [`RunFine`]
/// says when it is somebody else's.
fn pitch_knobs(engine: &Engine, plan: &DronePlan) -> [Option<PitchKnobs>; 3] {
    let sem = engine.read(|s| s.semantic());
    std::array::from_fn(|i| {
        let p = &sem.panels[i];
        let fine = if i == plan.trim { 0.0 } else { p.fine_cents };
        plan.notes.iter().any(|&(_, q)| usize::from(q) == i).then_some((p.scale, p.coarse_semitones, p.temperament_cents, fine))
    })
}

/// Put `panel`'s FINE to `cents` at 10 bits where the synth's edit buffer has been read, else by CC,
/// and leave FINE to the CC path. A PANIC ends a trim stream with no last dump, so a new one is
/// started for this.
pub(crate) fn put_fine_back(engine: &Engine, panel: u8, cents: f32) -> Result<(), String> {
    if engine.has_edit_buffer() {
        engine.start_fine_trim(panel, TRIM_RATE_HZ)?;
    }
    let put = engine.trim_fine(panel, cents);
    engine.end_fine_trim();
    put
}

/// A hold's counts as the result shows them. Tolerance is 1 BPM at the plan's throbs per beat.
fn hold_json(s: &HoldStats) -> Value {
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    json!({
        "settled_after_s": s.settled_after_s.map(r3),
        "readings_settled": s.readings_settled,
        "within_1_bpm_settled": s.within_settled,
        "unread_settled": s.unread_settled,
        "fraction_within_1_bpm_settled": s.fraction_within_settled.map(r3),
        "longest_run_within_1_bpm_s": r3(s.longest_run_within_s),
        "longest_run_from_s": s.longest_run_from_s.map(r3),
        "reading": "Counted from the first locked reading within 1 BPM (settled_after_s); the side probe and the pull-in \
            before it are left out, and every reading after it counts, a missing or doubtful one as not within. A run is \
            timed from its first reading to its last, so it is shorter than the sound it covers by about one window.",
    })
}

/// What a drone reads its beat from.
enum Hears {
    /// The Synth audio input as the person has it open. The run opens nothing, and it ends when they
    /// turn that input off or choose another.
    Synth(Arc<HubInput>),
    /// The device and 0-based channel an agent's call names, opened for the run when nothing else
    /// has it open.
    Named(String, u16),
}

/// Why a run ends when it may not read its input any more, in the page's words.
const MAY_NOT_READ: &str = "its input may no longer be read";

/// The input the run reads, with the permission to. The person's own run needs none for the input
/// they chose.
async fn drone_input(r: &DroneRun) -> Result<Reading, String> {
    let hub = r.job.hub().clone();
    match &r.hears {
        Hears::Synth(input) => {
            let permit = if r.window { Recording::local(Source::Synth) } else { Recording::agent_input(&hub, Role::Synth, input, TOOL)? };
            Ok(Reading { input: input.clone(), private: false, permit })
        }
        Hears::Named(device, channel) => {
            let (device, channel) = (device.clone(), *channel);
            crate::jobs::blocking(move || meant_input::reading(&hub, Some(&device), channel, TOOL))
                .await
                .map_err(|e| format!("the audio input did not open: {e}"))?
        }
    }
}

/// What a drone puts back when it ends, however it ends: the loop's own exit, a panic in the job
/// or a dropped future all run this. Until it runs, the trim stream holds the trimmed panel's FINE
/// from the CC path, so a FINE edit from the window or the agent would not reach the synth.
///
/// An input the job opened for itself is not closed here: its stream ends when the drone and the
/// level guard on it have both let go of it. Closed under the guard, it would read as an input gone
/// blind and the guard would send PANIC.
struct DroneCleanup<'a> {
    engine: Arc<Engine>,
    /// Read by the level guard: false once the notes are released.
    sounding: Arc<AtomicBool>,
    notes: Vec<(u8, Option<u8>)>,
    /// True once a 10-bit trim stream runs.
    end_trim: bool,
    /// The FINE the run trims, until it is somebody else's.
    fine: &'a mut RunFine,
    /// Dropped after the rest, so a note swoop comes back once the notes are released.
    _pause: SwoopPause,
}

/// The FINE a run trims. It is the run's while it reads as the run last set it, no other sound has
/// been loaded, and the person has neither turned it on the synth nor come to keep it. From then on
/// the run moves it no further.
#[derive(Debug)]
struct RunFine {
    panel: u8,
    /// The CC step the run last set it to, its put back included, and the sounds loaded when the run
    /// began.
    set: u8,
    loaded: u64,
    /// Where it was before the run, cents, for a run that puts it back.
    back_to: Option<f32>,
}

/// Who has the FINE a run trimmed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Theirs {
    /// The person keeps the panel or the knob as it is. A keep that comes while a run goes moves
    /// nothing itself: a run that puts FINE back still does, since the value it stands at is the
    /// run's and not the player's.
    Kept,
    /// Something else has set it: a hand, here or on the synth, a trajectory that names it, a file's
    /// patch.
    Set,
    /// It came with another sound.
    Loaded,
}

impl RunFine {
    /// `panel`'s FINE as a run finds it.
    fn new(engine: &Engine, panel: u8, puts_back: bool) -> Self {
        let (set, loaded) = engine.read(|s| (s.live_patch.get(CcTarget::Panel(panel), SG_FINE), s.sounds_loaded));
        // At 10 bits where the synth's copy has caught up with the live patch.
        let (sounds, reads) = (engine.sounding_fine_cents()[usize::from(panel)], ps3300_core::codec::cc_to_bipolar(set, 100.0));
        let back_to = puts_back.then_some(if Self::step(sounds) == set { sounds } else { reads });
        Self { panel, set, loaded, back_to }
    }

    /// The CC step `Engine::trim_fine` gives the live patch for `cents`.
    fn step(cents: f32) -> u8 {
        ps3300_midi::sysex::tenbit_to_cc(ps3300_core::codec::bipolar_to_ten_bit(cents, 100.0))
    }

    /// Whose it is, when it is not the run's any more.
    fn theirs(&self, engine: &Engine) -> Option<Theirs> {
        let at = CcTarget::Panel(self.panel);
        engine.read(|s| {
            if s.sounds_loaded != self.loaded {
                Some(Theirs::Loaded)
            } else if s.live_patch.get(at, SG_FINE) != self.set || s.hands.turned(at, SG_FINE) {
                Some(Theirs::Set)
            } else {
                s.hands.pinned(at, SG_FINE).then_some(Theirs::Kept)
            }
        })
    }

    /// Where it goes when the run ends: back, unless something else has set it since.
    fn goes_back(&self, engine: &Engine) -> Option<f32> {
        self.back_to.filter(|_| matches!(self.theirs(engine), None | Some(Theirs::Kept)))
    }

    /// FINE goes back to `cents` while a trajectory plays, which drops a trim: to its CC step now, so
    /// the movement plays in tune, and once it has ended the cleanup gives it its 10 bits. Waits until
    /// then, or until `stop`.
    async fn under_a_movement(&mut self, engine: &Engine, cents: f32, stop: impl Fn() -> bool) {
        self.set = Self::step(cents);
        engine.write(|s| {
            s.set_cc_live(CcTarget::Panel(self.panel), SG_FINE, self.set);
            s.trimmed_fine = None;
        });
        while engine.status().trajectory.is_some() && !stop() {
            tokio::time::sleep(TICK).await;
        }
    }

    /// Wait until the synth has the FINE that went back. Until then its 10-bit value
    /// (`Engine::sounding_fine_cents`) is still the run's. There is nothing to wait for when FINE did
    /// not go back, when something has set it since, or while a trajectory plays, which drops a trim.
    async fn is_back(&self, engine: &Engine) {
        let ten = |cents| ps3300_core::codec::bipolar_to_ten_bit(cents, 100.0);
        let until = Instant::now() + PUT_BACK_LIMIT;
        while let Some(cents) = self.goes_back(engine) {
            let panel = usize::from(self.panel);
            let sounds = engine.sounding_fine_cents()[panel];
            if ten(sounds) == ten(cents) || engine.status().trajectory.is_some() {
                return;
            }
            if Instant::now() >= until {
                let (name, waited) = (PANEL_NAMES[panel], PUT_BACK_LIMIT.as_secs());
                tracing::warn!("{TOOL}: {name}'s FINE went back to {cents:.2} cents, and {waited} s later the synth has it at {sounds:.2}");
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

impl<'a> DroneCleanup<'a> {
    fn new(engine: Arc<Engine>, fine: &'a mut RunFine) -> Self {
        let pause = SwoopPause::new(engine.clone());
        Self { engine, sounding: Arc::new(AtomicBool::new(true)), notes: Vec::new(), end_trim: false, fine, _pause: pause }
    }

    /// The run moves its FINE to `cents`. One that is somebody else's by now stays, and the run ends
    /// at its next look.
    fn trim(&mut self, cents: f32) -> Result<(), String> {
        if self.fine.theirs(&self.engine).is_none() {
            self.engine.trim_fine(self.fine.panel, cents)?;
            self.fine.set = RunFine::step(cents);
        }
        Ok(())
    }

    /// Where its FINE goes when the run ends.
    fn goes_back(&self) -> Option<f32> {
        self.fine.goes_back(&self.engine)
    }
}

impl Drop for DroneCleanup<'_> {
    fn drop(&mut self) {
        self.engine.set_servo_status(None);
        self.sounding.store(false, Ordering::SeqCst);
        self.engine.release(&self.notes);
        match self.goes_back() {
            Some(cents) => match put_fine_back(&self.engine, self.fine.panel, cents) {
                Ok(()) => self.fine.set = RunFine::step(cents),
                Err(e) => {
                    self.fine.back_to = None;
                    tracing::warn!("{TOOL}: FINE on {} could not go back to {cents:.2} cents: {e}", PANEL_NAMES[usize::from(self.fine.panel.min(2))]);
                }
            },
            None if self.end_trim => self.engine.end_fine_trim(),
            None => {}
        }
        self.engine.write(|s| s.trimmed_fine = None);
    }
}

/// Why a run that trims `panel`'s FINE (0 to 2) ends or does not begin when it is somebody else's.
/// `goes_back` when a run puts it back past a keep.
fn fine_is_theirs(panel: usize, who: Theirs, goes_back: bool) -> Said {
    let name = PANEL_NAMES[panel];
    match who {
        Theirs::Kept => {
            let back = if goes_back { ", so its FINE knob is back where it was" } else { "" };
            Said::new(format!("the person keeps {name}'s FINE as it is"), format!("you keep {name} as it is{back}"))
        }
        Theirs::Set => Said::new(format!("{name}'s FINE was changed by hand"), format!("{name}'s FINE knob was changed by hand")),
        Theirs::Loaded => Said::new(format!("another sound was loaded, and {name}'s FINE is its own"), "another sound was loaded"),
    }
}

/// Whether something plays that a drone on `panels` cannot sound beside: a trajectory, under which
/// a trim is dropped, or a MIDI file with one of the panels, which has its keys and may set its
/// FINE. In words for the page.
fn plays_over(engine: &Engine, panels: [bool; 3]) -> Option<&'static str> {
    if engine.status().trajectory.is_some() {
        return Some("a movement");
    }
    let file = engine.playback_panels().is_some_and(|p| (0..3).any(|i| p[i] && panels[i]));
    file.then_some("a MIDI file")
}

/// Refuse `plan` while [`plays_over`] its panels: it would strike its notes, let them go at once and
/// have moved FINE.
fn nothing_plays_over(engine: &Engine, plan: &DronePlan) -> Result<(), Said> {
    let Some(what) = plays_over(engine, plan.panels()) else { return Ok(()) };
    Err(Said::new(
        format!("{TOOL} not started: {what} is playing, and the FINE it trims is not free. Nothing was played. Wait for it to end, or stop it first."),
        "A movement or a MIDI file is playing. Wait for it, or press PANIC",
    ))
}

/// Why a drone stopped when the audio its beat is read from reached `peak_dbfs`, at or above
/// `CLIP_DBFS`, the line a measurement take is refused at. Logged.
fn input_clipped(input: &HubInput, peak_dbfs: f32) -> String {
    let e = format!(
        "{} input {} peaked at {peak_dbfs:.1} dBFS, at or above the {CLIP_DBFS} dBFS clip line, in the audio the beat is read \
         from: an overloaded input flattens the peaks and adds partials the panels do not make, which the beat reading would \
         follow. Turn the INPUT GAIN for that input down (or the panels' mixer volume), then start the drone again",
        input.device,
        input.channel + 1
    );
    tracing::warn!("{TOOL} stopped: {e}");
    e
}

/// Run the drone, shown to the window from its first moment, so a start that is refused leaves
/// the pulse shown before it alone. One that never sounded says why there too.
async fn run_drone(mut r: DroneRun) -> Result<CallToolResult, ErrorData> {
    let shown = ShownPulse(r.job.drones().clone());
    *shown.0.lock_now() = Some(r.begins.clone());
    let held = hold_drone(&mut r, &shown).await;
    r.fine.is_back(r.job.engine()).await;
    match held {
        Ok(out) => out,
        Err(why) => {
            tracing::warn!("{TOOL} never sounded: {}", why.full);
            shown.ended(&why.page);
            fail(why.full)
        }
    }
}

/// The hold itself. Err when it never sounded, with why.
async fn hold_drone(r: &mut DroneRun, shown: &ShownPulse) -> Result<Result<CallToolResult, ErrorData>, Said> {
    let engine = r.job.engine().clone();
    let plan = r.plan.clone();
    let lost = || {
        if !r.window {
            return r.job.lost_control(r.panics);
        }
        // The window holds no lease, so its run is lost to a PANIC, a stop or a new connection.
        let panicked = engine.panic_count() != r.panics && Operation::current().is_none();
        panicked.then(|| crate::measure::STOPPED_BY.to_string()).or_else(|| Operation::check(&engine).err())
    };
    // Kept to the end of the hold; its charge goes back unless the notes start. The window's own
    // run is charged nothing, and no agent can take control while it goes.
    let (_admitted, charge) = if r.window {
        (None, None)
    } else {
        let mut admitted = r.job.admit(Use::Record(plan.hold()))?;
        let charge = r.job.charge_of(&mut admitted);
        (Some(admitted), Some(charge))
    };
    let no_input = "no sound comes from the synth's input. Check it in Settings";
    let Reading { input, private, permit } = drone_input(r).await.map_err(|e| Said::new(format!("{e}. Nothing was played."), no_input))?;
    // The person has turned the input off, chosen another or taken back the permission to read it.
    // Held on to, it would go on being read.
    let input_gone = || {
        let theirs = matches!(r.hears, Hears::Synth(_));
        if theirs && !r.job.hub().input(Role::Synth).is_some_and(|now| Arc::ptr_eq(&now, &input)) {
            return Some(Said::new(INPUT_GONE, INPUT_GONE));
        }
        permit.check().err().map(|why| Said::new(why, MAY_NOT_READ))
    };
    let before = input.written();
    let waited = Instant::now();
    while input.written() <= before {
        let stop = r.job.drones().stop_asked(&r.claim).or_else(|| r.window.then(&lost).flatten());
        let why = match (stop, input_gone()) {
            (Some(why), _) => {
                let page = if why == PULSE_STOPPED { PULSE_STOPPED } else { "it was stopped before it sounded" };
                Said::new(format!("{TOOL} stopped: {why}. Nothing was played."), page)
            }
            (None, Some(gone)) => Said::new(format!("{TOOL} not started: {}. Nothing was played.", gone.full), gone.page),
            (None, None) if waited.elapsed() > Duration::from_secs(3) => {
                Said::new(format!("{} delivered no audio within 3 s. Nothing was played.", input.device), no_input)
            }
            (None, None) => {
                tokio::time::sleep(TICK).await;
                continue;
            }
        };
        if private {
            input.close();
        }
        return Err(why);
    }
    // What started, or took the FINE, while the input was waited for.
    let over = plays_over(&engine, plan.panels()).map(|what| format!("{what} started playing")).map(|why| Said::new(why.clone(), why));
    if let Some(why) = over.or_else(|| Some(fine_is_theirs(plan.trim, r.fine.theirs(&engine)?, false))) {
        if private {
            input.close();
        }
        return Err(Said::new(format!("{TOOL} not started: {}. Nothing was played.", why.full), why.page));
    }
    let mut cleanup = DroneCleanup::new(engine.clone(), &mut r.fine);
    let trim = plan.trim as u8;
    let puts_back = cleanup.fine.back_to;
    // A run that puts FINE back leaves the patch as it was, so it makes no undo step.
    if puts_back.is_some() {
        engine.write(|s| s.trimmed_fine = Some((trim, cleanup.fine.set)));
    } else {
        engine.write(|s| s.begin_gesture(UNDO_LABEL));
    }
    let (resolution, path_note) = match plan.resolution {
        FineResolution::TenBit => match engine.start_fine_trim(trim, TRIM_RATE_HZ) {
            Ok(_) => {
                cleanup.end_trim = true;
                (FineResolution::TenBit, None)
            }
            Err(e) => (FineResolution::Cc, Some(format!("the 10-bit path was not available ({e}), so FINE was trimmed by CC"))),
        },
        FineResolution::Cc => (FineResolution::Cc, None),
    };
    let mut cfg = plan.servo_config(resolution);
    if r.wait {
        // The gate below decides what the servo sees, and it never looks for a beat by itself.
        cfg.search_after_unread = 0;
        cfg.min_confidence = SURE_CONFIDENCE;
    }
    let mut servo = BeatServo::new(cfg, plan.start_fine);
    if (servo.fine_cents() - plan.live_fine).abs() > 1e-6 {
        // FINE goes to the plan's start before the notes sound, so the first window reads there.
        cleanup
            .trim(servo.fine_cents() as f32)
            .map_err(|e| Said::new(format!("{TOOL} stopped: {e}. Nothing was played."), "the synth did not take its FINE"))?;
    }
    let pairs: Vec<(u8, Option<u8>)> = plan.notes.iter().map(|&(k, q)| (k, Some(q))).collect();
    let started = Instant::now();
    let started_ms = clock::unix_ms();
    // Armed before the notes, so their first moment is watched; `sounding` holds until the cleanup.
    let flag = cleanup.sounding.clone();
    let level_guard = r.job.guard_sound(r.policy, TOOL, move || flag.load(Ordering::SeqCst));
    let flag = cleanup.sounding.clone();
    let own = r.job.guard_own_input(&input, r.policy, TOOL, move || flag.load(Ordering::SeqCst));
    let level_guard = with_own_input(level_guard, own.map(|(report, _)| report));
    let refused = |e| Said::new(format!("{TOOL} stopped: {e}. Nothing was played."), "the synth did not take its notes");
    let notes = engine.sustain(&pairs, VELOCITY, HOLD_MS).map_err(refused)?;
    if let Some(charge) = charge {
        charge.started();
    }
    cleanup.notes = notes.clone();
    let ours: Vec<u8> = notes.iter().map(|&(k, _)| k).collect();
    let knobs = pitch_knobs(&engine, &plan);
    let on_for = || r.begins.on_for_min.map(|m| m + started.elapsed().as_secs_f64() / 60.0);
    let route = engine.route_generation();
    let mut gate = SureGate::default();
    // When FINE was left alone and when it was taken up again, for the result.
    let mut waits: Vec<Value> = Vec::new();
    let mut first_reading = Value::Null;
    // Who has taken the FINE, when that is what ended the run.
    let (mut taken, mut played_over) = (None, false);
    let stage = |reading: Option<&BeatReading>, locked: bool| ServoStatus {
        panel: trim,
        against: plan.against as u8,
        target_hz: plan.target_hz,
        beat_hz: reading.map(|x| x.rate_hz),
        confidence: reading.map(|x| x.confidence),
        locked,
        started_ms,
        duration_ms: plan.hold().as_millis() as u64,
    };
    engine.set_servo_status(Some(stage(None, false)));
    let opts = BeatOptions { band_hz: plan.band_hz, window_s: plan.window_s, ..BeatOptions::default() };
    let mut est = BeatEstimator::new(input.sample_rate, plan.partial_hz(), opts);
    let hold = plan.hold();
    let one_bpm = plan.bpm_hz();
    let (mut from, mut skip_until) = (None::<u64>, started + START_SETTLE);
    let (mut last_renew, mut last_read, mut last_drift) = (started, started, started);
    let (mut buf, mut rows, mut dropped_rows) = (Vec::new(), Vec::<Value>::new(), 0usize);
    let mut held: Vec<HoldReading> = Vec::new();
    let mut drift_log = Value::Null;
    let pair_entry = |servo: &BeatServo| -> Option<DriftEntry> {
        let offset = servo.offset_cents().filter(|_| servo.is_locked())?;
        Some(DriftEntry {
            at_unix_s: clock::unix_s(),
            minutes_since_power_on: r.minutes_since_power_on.map(|m| m + started.elapsed().as_secs_f64() / 60.0),
            source: TOOL.into(),
            panels: [None, None, None],
            pair: Some(PairDrift {
                panel: trim + 1,
                against: plan.against as u8 + 1,
                cents: offset - plan.coincidence.cents_apart,
                keys: Some(plan.pair_keys()),
            }),
            session: None,
        })
    };
    const LINK_LOST: &str = "the connection to the synth was lost";
    let linked = || engine.status().connection.is_connected() && engine.route_generation() == route;
    let stopped: Option<Said> = loop {
        tokio::time::sleep(TICK).await;
        let now = Instant::now();
        if let Some(why) = lost() {
            // A guard's stop is kept in the hub before its PANIC, and again with the PANIC's
            // outcome once the worker answers: read it then, so it says sent only when it was.
            if let Some(t) = r.job.guard_stop(TOOL, started_ms).await {
                break Some(Said::new(format!("the level guard tripped: {}", t.message()), "it got too loud, so the level guard stopped it"));
            }
            let page = match why.as_str() {
                PULSE_STOPPED => PULSE_STOPPED,
                _ if engine.panic_count() != r.panics => "PANIC stopped every note",
                _ if !linked() => LINK_LOST,
                _ => "it was stopped",
            };
            break Some(Said::new(why, page));
        }
        if let Some(why) = r.job.drones().stop_asked(&r.claim) {
            engine.release(&notes);
            break Some(Said::new(why, "the tuning of its panels was changed"));
        }
        if let Some(gone) = input_gone() {
            tracing::warn!("{TOOL} stopped: {}", gone.full);
            engine.release(&notes);
            break Some(gone);
        }
        let status = engine.status();
        // Its FINE goes back all the same, below.
        if let Some(what) = plays_over(&engine, plan.panels()) {
            engine.release(&notes);
            played_over = true;
            let full = if status.trajectory.is_some() {
                "a trajectory started, and a trim is dropped while one plays"
            } else {
                "a MIDI file playback started on a panel the drone holds, and it has that panel's keys"
            };
            break Some(Said::new(full, format!("{what} started playing")));
        }
        let t_s = now.duration_since(started).as_secs_f64();
        if r.wait && !linked() {
            tracing::warn!("{TOOL} stopped: {LINK_LOST}");
            break Some(Said::new(LINK_LOST, LINK_LOST));
        }
        // Whoever has the FINE now keeps it, so there is nothing left to hold the rate with.
        taken = cleanup.fine.theirs(&engine);
        if let Some(who) = taken {
            let why = fine_is_theirs(plan.trim, who, puts_back.is_some());
            tracing::warn!("{TOOL} stopped: {}", why.full);
            engine.release(&notes);
            break Some(why);
        }
        if r.wait {
            let set = pitch_knobs(&engine, &plan);
            if set != knobs {
                let moved: Vec<&str> = (0..3).filter(|&i| set[i] != knobs[i]).map(|i| PANEL_NAMES[i]).collect();
                let why = format!("the pitch of {} was changed by hand", moved.join(" and "));
                tracing::warn!("{TOOL} stopped: {why}");
                engine.release(&notes);
                break Some(Said::new(why.clone(), why));
            }
            // A key that is down is doubted before any reading it could have got into.
            if let Some(why) = key_doubt(&engine, &status, &plan, &ours) {
                if gate.holding() != Some(&why) {
                    tracing::warn!("{TOOL}: FINE left alone from {t_s:.1} s: {}", why.says());
                    waits.push(json!({ "t_s": (t_s * 1000.0).round() / 1000.0, "adjusting": false, "why": why.says(), "doubt": why }));
                }
                shown.set(|s| {
                    s.holding = Some(why.says());
                    s.settling = false;
                    s.reading = None;
                    s.on_for_min = on_for();
                });
                gate.doubt(t_s, why);
                est.clear();
                from = None;
            }
        }
        if now.duration_since(started) >= hold {
            break None;
        }
        if now.duration_since(last_renew) >= RENEW {
            if let Err(e) = engine.sustain(&notes, VELOCITY, HOLD_MS) {
                tracing::warn!("{TOOL} stopped: its notes could not be renewed: {e}");
                break Some(Said::new(format!("its notes could not be renewed: {e}"), "the synth did not take its notes"));
            }
            last_renew = now;
        }
        if now >= skip_until {
            let w = input.written();
            let f = *from.get_or_insert(w);
            buf.clear();
            match input.read_into(f, w, &mut buf) {
                // The audio the beat is read from passes the clip check a take does: an overloaded
                // input adds partials the panels do not make, and the servo would trim on them.
                Ok(()) if peak_dbfs(&buf) >= CLIP_DBFS => {
                    engine.release(&notes);
                    break Some(Said::new(input_clipped(&input, peak_dbfs(&buf)), "the synth's input is too loud. Turn its INPUT GAIN down"));
                }
                Ok(()) => est.push(&buf),
                Err(_) => {
                    input.note_reader_overrun();
                    est.clear();
                }
            }
            from = Some(w);
        }
        if est.ready() {
            let reading = est.estimate();
            est.clear();
            let read_at = servo.fine_cents();
            let predicted = plan.predicted_at(read_at);
            let rate = reading.map(|x| (x.rate_hz, x.confidence));
            // The gate says whether the servo gets this reading. Searching, it gets every one.
            let was_shut = gate.holding().is_some();
            let act = if r.wait {
                match Doubt::in_reading(rate, reading.and_then(|x| x.other_hz)) {
                    Some(why) => {
                        if gate.holding() != Some(&why) {
                            waits.push(json!({ "t_s": (t_s * 1000.0).round() / 1000.0, "adjusting": false, "why": why.says(), "doubt": why }));
                        }
                        if !was_shut {
                            tracing::warn!("{TOOL}: FINE left alone from {t_s:.1} s: {}", why.says());
                        }
                        gate.doubt(t_s, why);
                        false
                    }
                    None => gate.clean(t_s),
                }
            } else {
                true
            };
            if act && was_shut {
                tracing::info!("{TOOL}: the beat has read clean, FINE is trimmed again from {t_s:.1} s");
                waits.push(json!({ "t_s": (t_s * 1000.0).round() / 1000.0, "adjusting": true }));
            }
            let clean = !r.wait || gate.holding().is_none() || gate.settling();
            let confident = reading.filter(|x| x.confidence >= cfg.min_confidence && clean);
            if let Some(x) = confident.filter(|_| first_reading.is_null()) {
                // The model against the synth at one FINE, before the servo has corrected anything.
                let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
                first_reading = json!({
                    "t_s": r3(t_s),
                    "fine_cents": r3(read_at),
                    "predicted_hz": r3(predicted),
                    "measured_hz": r3(x.rate_hz),
                    "error_hz": r3(x.rate_hz - predicted),
                    "error_cents": r3(plan.rate_in_cents(x.rate_hz - predicted)),
                    "confidence": r3(x.confidence),
                });
            }
            let step = servo.update(rate.filter(|_| act));
            if confident.is_some() {
                last_read = now;
            }
            held.push(HoldReading { t_s, rate_hz: confident.map(|x| x.rate_hz), locked: step.phase == "locked" });
            if rows.len() == MAX_LOG_ROWS {
                rows.remove(0);
                dropped_rows += 1;
            }
            let mut logged = row(t_s, reading.as_ref(), read_at, &step, &plan);
            if let Some(why) = gate.holding() {
                let because = if gate.settling() { "the beat reads clean again, and is watched a while longer".into() } else { why.says() };
                logged["note"] = json!(format!("FINE left alone: {because}"));
            }
            rows.push(logged);
            engine.set_servo_status(Some(stage(reading.as_ref(), servo.is_locked())));
            shown.set(|s| {
                s.predicted_hz = predicted;
                s.reading = rate;
                s.holding = gate.holding().map(Doubt::says);
                s.settling = gate.settling();
                s.locked = servo.is_locked();
                s.pair_cents = pair_entry(&servo).and_then(|e| e.pair).map(|p| p.cents);
                s.on_for_min = on_for();
            });
            if step.moved {
                if let Err(e) = cleanup.trim(step.fine_cents as f32) {
                    tracing::warn!("{TOOL} stopped: FINE could not move: {e}");
                    break Some(Said::new(format!("FINE could not move: {e}"), "the synth did not take its FINE"));
                }
                skip_until = now + MOVE_LATENCY;
                from = None;
            }
            *crate::poison::lock(&r.live, "drone live status") = json!({
                "readings": rows.len() + dropped_rows,
                "last": rows.last(),
                "locked": servo.is_locked(),
                "adjusting": gate.holding().is_none(),
                "fine_cents": step.fine_cents,
                "elapsed_s": now.duration_since(started).as_secs(),
            });
            if servo.pinned_in_a_row() >= PINNED_LIMIT {
                break Some(Said::new(
                    format!("FINE sat at its end stop for {PINNED_LIMIT} readings: the target is out of its reach"),
                    "the FINE knob reached its end, so this rate is out of reach",
                ));
            }
            if servo.reprobes() > MAX_REPROBES {
                break Some(Said::new(
                    format!("the servo lost the beat's side {} times; the reading is not steady enough to hold", servo.reprobes()),
                    "the beat was too unsteady to follow",
                ));
            }
        }
        // A run that waits when it is unsure sounds on, and its page and log say why.
        if !r.wait && now.duration_since(last_read) >= UNREAD_LIMIT {
            break Some(Said::new(
                format!("no beat read for {} s: check that both panels sound and that the input hears them", UNREAD_LIMIT.as_secs()),
                "no beat was heard for a minute",
            ));
        }
        if now.duration_since(last_drift) >= DRIFT_EVERY {
            if let Some(e) = pair_entry(&servo) {
                drift_log = r.job.append_drift(&e);
            }
            last_drift = now;
        }
    };
    let held_s = started.elapsed().as_secs_f64();
    if !linked() {
        // A connect takes what the live patch had as it began for the player's own edits
        // (`Engine`'s `adopt_at_connect`), and FINE going back has to read as one.
        engine.write(|s| s.trimmed_fine = None);
    }
    if cleanup.goes_back().is_some() {
        engine.release(&notes);
        tokio::time::sleep(FALL).await;
    }
    // What plays on over the pair may have FINE, so the page says who does.
    let tell = |back: bool| {
        let why = stopped.as_ref().map_or("its time was up", |why| why.page.as_str());
        let knob = format!("{}'s FINE knob", PANEL_NAMES[plan.trim]);
        let says = match (played_over && puts_back.is_some(), back) {
            (false, _) => why.to_owned(),
            (true, true) => format!("{why}. {knob} is back where it was"),
            (true, false) => format!("{why}, and it set {knob}"),
        };
        shown.set(|now| now.ended = Some(says));
    };
    tell(cleanup.goes_back().is_some());
    if engine.status().trajectory.is_some()
        && let Some(cents) = cleanup.goes_back()
    {
        let stop = || r.job.drones().stop_asked(&r.claim).is_some() || Operation::check(&engine).is_err();
        cleanup.fine.under_a_movement(&engine, cents, stop).await;
        if cleanup.goes_back().is_none() {
            tell(false);
        }
    }
    let goes_back = cleanup.goes_back();
    drop(cleanup);
    if let Some(e) = pair_entry(&servo) {
        drift_log = r.job.append_drift(&e);
    }
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let fine_note = match (taken, puts_back.is_some(), goes_back) {
        (Some(Theirs::Set), ..) => "FINE stays where a hand put it, and was not put back.".to_string(),
        (Some(Theirs::Loaded), ..) => "FINE is the loaded sound's own, and was not put back.".into(),
        (_, false, _) => "FINE stays where the servo left it; undo_or_redo undo returns to the patch before the drone.".into(),
        (_, true, Some(cents)) => format!("FINE on {} went back to {cents:.2} cents, where it was before the drone.", PANEL_NAMES[plan.trim]),
        (_, true, None) => "FINE was not put back: something else has set it since the servo did.".into(),
    };
    let mut report = json!({
        "held_s": r3(held_s),
        "plan": plan.json(),
        "resolution": resolution,
        "servo": {
            "locked": servo.is_locked(),
            "fine_cents": r3(servo.fine_cents()),
            "offset_cents": servo.offset_cents().map(r3),
            "reprobes": servo.reprobes(),
            "reading_noise_cents": r3(servo.reading_noise_cents()),
            "reading_lag1": r3(servo.reading_lag1()),
        },
        "hold": hold_json(&beats::hold_stats(&held, plan.target_hz, one_bpm)),
        "log": rows,
        "log_rows_dropped": dropped_rows,
        "drift_log": drift_log,
        "level_guard": level_guard,
        "prediction": { "calibration": r.calibration, "first_reading": first_reading },
        "note": fine_note,
    });
    if puts_back.is_none() {
        report["undo_label"] = json!(UNDO_LABEL);
    }
    if r.wait {
        report["waits"] = json!({
            "log": waits,
            "rule": format!("FINE is left alone from a doubt until the beat has read clean for {SURE_FOR_S} s and {SURE_READINGS} readings in a row, each at least {SURE_CONFIDENCE} confident"),
        });
    }
    if let Some(n) = path_note {
        report["resolution_note"] = json!(n);
    }
    if let Some(why) = &stopped {
        report["stopped"] = json!(format!("{TOOL} stopped: {}", why.full));
    }
    let text = ContentBlock::text(serde_json::to_string_pretty(&report).unwrap_or_default());
    Ok(Ok(if stopped.is_some() { CallToolResult::error(vec![text]) } else { CallToolResult::success(vec![text]) }))
}

impl Ps3300McpServer {
    /// What a plan is made from now, and the calibration in it with its source and age.
    fn drone_snapshot(&self) -> (DroneSnapshot, [Option<PanelCorrection>; 3]) {
        // FINE as the synth holds it: a drone before this one leaves its 10-bit trim, which the
        // patch reads on the nearest CC step, up to 0.8 cents away.
        let mut patch = self.engine().read(|s| s.semantic());
        for (p, c) in patch.panels.iter_mut().zip(self.engine().sounding_fine_cents()) {
            p.fine_cents = c;
        }
        let used = self.corrections();
        let corrections = used.map(|c| c.map(|c| c.correction));
        (DroneSnapshot { patch, mode: self.midi_mode(), corrections, laws: self.engine().pot_law().laws() }, used)
    }

    /// What the window shows from the start of a run: what it aims at, what it was read through, and
    /// what the drift log last read of the same pair.
    fn pulse_begins(&self, plan: &DronePlan, used: &[Option<PanelCorrection>; 3], from_window: bool) -> PulseNow {
        let pair = [plan.against, plan.trim].map(|i| used[i].as_ref());
        // A calibration held in memory goes with its connection, so the synth has been on since.
        let on_for_min = pair.iter().flatten().find_map(|c| {
            let at = c.minutes_since_power_on.filter(|_| c.source == ps3300_core::profile::CorrectionSource::Session)?;
            Some(f64::from(at) + c.age_s as f64 / 60.0)
        });
        let [trimmed, reference] = plan.pair_keys();
        let (trim, against) = ((plan.trim as u8 + 1, trimmed), (plan.against as u8 + 1, reference));
        let earlier = self.drift_log().and_then(|log| log.read()).ok().and_then(|(entries, _)| drift::last_pair(&entries, trim, against));
        PulseNow {
            from_window,
            target_hz: plan.target_hz,
            predicted_hz: plan.predicted_hz(),
            calibration: pair_calibration_in_words(pair),
            trim: plan.trim,
            against: plan.against,
            earlier,
            on_for_min,
            ..PulseNow::default()
        }
    }

    /// The Synth audio input the person chose in Settings, as it is open now, for a run that names
    /// none. Refused when there is none, since an input nobody named can be the Mac's microphone,
    /// and when the chosen one looks like a microphone.
    fn open_synth_input(&self) -> Result<Arc<HubInput>, Said> {
        let hub = self.hub();
        let Some(input) = hub.input(Role::Synth).filter(|i| i.is_open()) else {
            return Err(Said::new(
                format!("{TOOL} not started: no Synth audio input is open to read the beat from. Nothing was played."),
                "Choose the Synth audio input in Settings first",
            ));
        };
        match hub.synth_input_note() {
            Some(note) => Err(Said::new(
                format!("{TOOL} not started: {note}, or name input_device. Nothing was played."),
                "The Synth audio input looks like a microphone. Change it in Settings",
            )),
            None => Ok(input),
        }
    }

    /// The held pulse as it stands, or the last one and why it ended. The window reads it every
    /// frame.
    pub fn pulse_now(&self) -> Option<PulseNow> {
        self.drones().lock_now().clone()
    }

    /// Start the pulse the Pulse page plans, for the person at the window: hold_beating_drone's own
    /// run, which leaves FINE alone while it is unsure and puts it back at the end. It holds for
    /// [`MAX_MINUTES`] at most, or until [`Self::stop_window_pulse`]. It takes no lease and is
    /// charged nothing; the caller takes control for the window first. Returns the job id, or why
    /// not in the page's words. Called inside a runtime.
    pub fn start_window_pulse(&self, request: &DroneRequest<'_>) -> Result<String, String> {
        let start = || -> Result<String, Said> {
            let (snapshot, used) = self.drone_snapshot();
            let plan = snapshot
                .plan(&DroneRequest { minutes: Some(MAX_MINUTES), ..*request })
                .map_err(|why| Said::new(why, "These two notes cannot beat at this rate"))?;
            self.require_connected().map_err(|why| Said::new(why, "Connect the synth first"))?;
            let hears = Hears::Synth(self.open_synth_input()?);
            let engine = self.engine();
            nothing_plays_over(engine, &plan)?;
            let fine = RunFine::new(engine, plan.trim as u8, true);
            if fine.theirs(engine) == Some(Theirs::Kept) {
                let name = PANEL_NAMES[plan.trim];
                return Err(Said::new(
                    format!("{TOOL} not started: the person keeps {name}'s FINE as it is, and the beat is held with it"),
                    format!("You keep {name} as it is. Let it go in Keep, on Macros"),
                ));
            }
            let op = Operation::new(engine.panic_count());
            op.bind_route(engine.route_generation());
            let claim = self.drones().hold(plan.panels()).map_err(|why| Said::new(why, "Another pulse is still letting go. Try again"))?;
            let live = Arc::new(Mutex::new(json!({ "readings": 0, "note": "starting" })));
            let hold = plan.hold();
            let begins = self.pulse_begins(&plan, &used, true);
            let run = DroneRun {
                claim,
                minutes_since_power_on: begins.on_for_min,
                begins,
                calibration: calibration_json(&plan, &used),
                job: self.for_job(),
                plan,
                policy: LevelGuardParams::default().policy()?,
                hears,
                panics: engine.panic_count(),
                live: live.clone(),
                wait: true,
                fine,
                window: true,
            };
            self.launch_window_job_with(TOOL, hold, Box::pin(run_drone(run)), Some(live), op)
                .map_err(|why| Said::new(why, STILL_PLAYS))
        };
        start().map_err(|why| {
            tracing::warn!("the window's pulse was not started: {}", why.full);
            why.page
        })
    }

    /// Stop the window's pulse `id`: its notes are released and FINE goes back. False when it has
    /// already stopped.
    pub fn stop_window_pulse(&self, id: &str) -> bool {
        self.jobs().ask_stop_for(id, PULSE_STOPPED)
    }

    /// Check a hold_beating_drone call and start its job, or with dry_run return the plan.
    fn start_drone(&self, p: HoldBeatingDroneParams) -> Result<Value, String> {
        self.midi_mode().require_per_panel()?;
        let (snapshot, used) = self.drone_snapshot();
        let plan = snapshot.plan(&p.request())?;
        let wait = p.when_unsure.unwrap_or_default() == WhenUnsure::Wait;
        let put_back = p.put_back.unwrap_or(false);
        let policy = p.level_guard.as_ref().map_or_else(|| LevelGuardParams::default().policy(), LevelGuardParams::policy)?;
        let minutes_since_power_on = match p.minutes_since_power_on {
            Some(m) if !(m.is_finite() && m >= 0.0) => return Err(format!("minutes_since_power_on {m} must be 0 or more")),
            m => m,
        };
        if p.dry_run.unwrap_or(false) {
            let mut v = plan.json();
            v["dry_run"] = json!(true);
            v["predicted_hz"] = json!((plan.predicted_hz() * 1000.0).round() / 1000.0);
            v["calibration"] = calibration_json(&plan, &used);
            v["when_unsure"] = json!(p.when_unsure.unwrap_or_default());
            v["put_back"] = json!(put_back);
            v["fits_governor"] = match self.fits_sound(plan.hold()) {
                Ok(()) => json!(true),
                Err(why) => json!(why),
            };
            v["note"] = json!("Nothing was played. Without dry_run the hold runs as a job; get_job shows the rate against time.");
            return Ok(v);
        }
        self.require_connected()?;
        let logged = |why: Said| {
            tracing::warn!("{}", why.full);
            why.full
        };
        let (device, channel) = self.meant_input(p.input_device.as_deref(), p.input_channel).map_err(|why| format!("{TOOL} not started: {why}"))?;
        let hears = match device {
            Some(device) => {
                // Asked here too, so a call without the permission is told so at once.
                meant_input::may_read(self.hub(), &device, channel, TOOL).map_err(|why| format!("{why}. Nothing was played."))?;
                Hears::Named(device, channel)
            }
            None => Hears::Synth(self.open_synth_input().map_err(logged)?),
        };
        nothing_plays_over(self.engine(), &plan).map_err(logged)?;
        self.free_controls("the drone's FINE trim", |t, cc| {
            t == CcTarget::Panel(plan.trim as u8) && cc == SG_FINE
        })?;
        let live = Arc::new(Mutex::new(json!({ "readings": 0, "note": "starting" })));
        let hold = plan.hold();
        let plan_json = plan.json();
        // A hold the budget has no room for is told so first: waiting for the panels would not help.
        let claim = self.drones().hold(plan.panels()).map_err(|why| {
            let over = if self.principal().is_window() { None } else { self.fits_sound(hold).err() };
            over.unwrap_or(why)
        })?;
        self.principal().take_for_job();
        let run = DroneRun {
            claim,
            begins: self.pulse_begins(&plan, &used, false),
            calibration: calibration_json(&plan, &used),
            job: self.for_job(),
            fine: RunFine::new(self.engine(), plan.trim as u8, put_back),
            plan,
            policy,
            hears,
            panics: self.engine().panic_count(),
            minutes_since_power_on,
            live: live.clone(),
            wait,
            window: false,
        };
        let call: JobFuture = Box::pin(run_drone(run));
        let id = self.launch_job(TOOL, hold, hold, call, Some(live))?;
        Ok(json!({
            "job_id": id,
            "plan": plan_json,
            "note": "Runs on its own. Poll get_job with this id for the rate against time; cancel_job stops it and releases \
                the notes.",
        }))
    }
}

// ---------------------------------------------------------------------------
// Tool
// ---------------------------------------------------------------------------

#[tool_router(router = beat_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// hold_beating_drone's description in full, served under the guide's Tool details.
    pub(crate) const HOLD_BEATING_DRONE_DETAILS: &str = "Hold an interval or chord (2 or 3 notes, each on its own panel, multi-channel mode) and keep the beat \
            between two panels at a rate (target_hz, 0.2 to 8) or a tempo (tempo_bpm with throbs_per_beat): starts a job \
            that measures the beat from the band around the pair's coincident partials (unison 1:1, octave 2:1, fifth \
            3:2, third 5:4, found within 25 cents) and trims FINE on trim_panel with a PI servo, logging rate against \
            time. FINE goes at 10 bits through 41h dumps by default (measured 0.188 to 0.194 cents a step against 0.1955) \
            or by CC (resolution cc, about 1.57 cents a step); a step's effect on the rate is in the plan's step_sizes, and \
            its hold_check warns when half a step leaves no room for 2.5 reading sds inside 1 BPM (a unison at C3 and 120 \
            BPM, 0.9 BPM a 10-bit step, cannot hold within 1 BPM wherever the target falls; at C2, about 0.46, it held). \
            FINE starts where the plan puts the target (start_fine_cents), read through both panels' calibrations when \
            both have one (start_from calibration, else knobs), not at the live FINE (live_fine_cents): a window reads a \
            beat only when it holds two, so near the coincidence (under 0.5 Hz at 4 s) nothing reads. \
            A rate has no sign, so the servo first probes which side of the coincidence it is on. Before that is known, \
            two windows in a row with no reading move FINE back to where its search last was (the next probe then goes \
            the other way), else one and then two target detunes either side of the start. Within two steps of \
            the target a reading moves FINE one step at most, so one outlying reading cannot set it ringing; once a \
            reading falls within half a step, FINE leaves its grid point only when a line fitted to the last 48 \
            readings puts the target past half a step by 2.5 standard errors, so noisy readings do not dither it off \
            the best point and a slow drift is still followed. The standard error counts the readings' own spread \
            and their correlation (successive readings at one FINE correlate about 0.6 on the synth; the result's \
            servo gives reading_noise_cents and reading_lag1 at the end). \
            when_unsure wait never searches: while a key sounds on the pair's panels or inside its band, two rates beat \
            there, or a reading is missing or under 0.7 confident, FINE stays where it is and the log says why. It moves \
            again only 8 s after the last doubt, with two clean readings in a row. A minute with no beat read does not \
            end that hold; a lost connection or a hand on the pair's pitch does. put_back returns FINE at the end to its \
            value from before the run (else it stays where the servo left it). The result's prediction gives the \
            calibration used with its source and age, and the first clean reading beside the rate the plan gives at the \
            same FINE. The \
            result's hold counts from the first locked reading within 1 BPM (settled_after_s): the longest unbroken \
            run within 1 BPM and the fraction within over the settled span. \
            The governor counts the whole hold as sound (0.5 to 20 minutes, default 5; the job's own cap is 20 minutes, \
            the 60 s trajectory cap does not apply): a hold that does not fit the hour's budget is refused before \
            anything plays. It stops on cancel_job, PANIC, the person at the workstation taking control, a level-guard \
            trip, a trajectory starting, a MIDI file starting that plays on or changes one of the drone's panels (its \
            patch included), an edit that sets FINE, COARSE, SCALE or TEMPERAMENT on one of its panels \
            (apply_semantic_patch, set_microtuning, load_preset, play_factory_gesture: the drone stops first and the \
            edit's result names it under stopped_drone; other fields leave it running), FINE \
            at its end stop, a minute with no beat read, the person turning or coming to keep the FINE it trims, another \
            sound loaded, or the Synth audio input it reads turned off or changed. A call that names no input_device reads \
            the Synth audio input the person has open and opens none: it is refused with none open, with one that looks \
            like a microphone, or with an input_channel that is not that input's. Any other input needs Allow recording in \
            the window, for as long as the drone reads it. A MIDI file on the other panels plays \
            alongside (play_midi_file groups), so a melody on the free panel can sound over the drone; keep its partials \
            out of the plan's estimator band. While locked \
            it appends the pair's drift to the unit's drift log (ps3300://calibration/current shows the trend). \
            dry_run returns the plan and plays nothing. Returns the job id at once; get_job shows progress and the log.";

    #[tool(
        description = "Hold an interval or chord (2 or 3 notes, each on its own panel, multi-channel mode) and keep the beat \
            between two panels at a rate (target_hz, 0.2 to 8) or a tempo (tempo_bpm with throbs_per_beat): starts a job that \
            measures the beat and trims FINE on trim_panel with a PI servo, logging rate against time. The whole hold (0.5 to \
            20 minutes, default 5) counts against the governor before anything plays. It stops on cancel_job, PANIC, the \
            window, a trajectory or an edit to its panels' pitch. dry_run returns the plan. Returns the job id; get_job shows \
            progress. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn hold_beating_drone(&self, params: Parameters<HoldBeatingDroneParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("hold_beating_drone");
        match self.start_drone(params.0) {
            Ok(v) => ok(v),
            Err(e) => fail(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governor::Limits;
    use crate::resources;
    use ps3300_audio::AudioHub;
    use ps3300_core::codec::{cc_to_bipolar, ten_bit_to_bipolar};
    use ps3300_core::keep::Pin;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::tuning_character::TuningCharacter;
    use ps3300_midi::sysex::{self, ProgramImage};
    use ps3300_midi::{Engine, EngineConfig, FakeSynth};
    use std::path::PathBuf;

    const SR: u32 = 8000;
    /// The plant runs this many times faster than real time, so a 4 s reading takes 0.5 s.
    const SPEED: f64 = 8.0;
    /// Each panel's own pitch error, cents: the drift the servo has to find. CENTER against LEFT
    /// sits 12 cents flat at FINE 0.
    const BIAS: [f64; 3] = [3.0, -9.0, 0.0];

    /// A server on a fake PS-3300 that answers the Device Inquiry and has sent its edit buffer, and
    /// a synthetic synth input that sounds the held drone: each panel's note at its key, footage,
    /// pot, FINE as the fake synth last received it (by CC or in a 41h dump) and its bias, four
    /// harmonics each.
    struct Rig {
        server: Ps3300McpServer,
        fake: FakeSynth,
        dir: PathBuf,
        stop: Arc<AtomicBool>,
        /// Set to put one full-scale click, two samples long, into the next block the input gets.
        click: Arc<AtomicBool>,
        /// Set while a third tone sounds 3 Hz above the drone's last note, so two rates beat.
        third: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            // The window's pulse holds for 20 minutes, so a test that fails would wait for it.
            let _ = self.server.engine().panic_confirmed(Duration::from_secs(2));
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn plan_drone(p: &HoldBeatingDroneParams, patch: &SemanticPatch, corrections: &[Option<TuningCorrection>; 3], laws: [PotLaw; 3]) -> Result<DronePlan, String> {
        calculate(&p.request(), patch, corrections, laws)
    }

    fn rig(tag: &str, drone: Vec<(u8, usize)>, limits: Option<Limits>) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("beat-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = FakeSynth::new();
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        engine.write(|s| s.limiter.speaker_saver = false);
        fake.set_edit_buffer(ProgramImage::from_patch(&engine.live_patch()));
        engine.device_inquiry();
        engine.request_current_dump();
        let until = Instant::now() + Duration::from_secs(5);
        while (engine.status().capabilities.is_none() || engine.last_edit_buffer_dump().is_none() || !engine.status().connection.is_connected())
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(engine.status().capabilities.is_some() && engine.last_edit_buffer_dump().is_some(), "the fake synth answered");
        let hub = Arc::new(AudioHub::new());
        // The second channel of its interface: a run that took the first would find nothing there.
        let (input, mut w) = HubInput::synthetic("synthetic synth", 1, SR);
        w.push(&[0.0; 64]);
        hub.insert(Role::Synth, input);
        let stop = Arc::new(AtomicBool::new(false));
        let click = Arc::new(AtomicBool::new(false));
        let third = Arc::new(AtomicBool::new(false));
        let (e, f, flag, clicks, thirds) = (engine.clone(), fake.clone(), stop.clone(), click.clone(), third.clone());
        std::thread::spawn(move || {
            let sem = e.read(|s| s.semantic());
            let mut fine: [f64; 3] = std::array::from_fn(|i| f64::from(sem.panels[i].fine_cents));
            let (start, mut pushed, mut seen, mut phase) = (Instant::now(), 0u64, 0usize, [0.0f64; 3]);
            let mut phase_3 = 0.0f64;
            while !flag.load(Ordering::SeqCst) {
                let received = f.received_since(seen);
                for m in &received {
                    if m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == SG_FINE && usize::from(m[0] & 0x0F) < 3 {
                        fine[usize::from(m[0] & 0x0F)] = f64::from(cc_to_bipolar(m[2], 100.0));
                    } else if let Some((None, image)) = sysex::dump_image(m) {
                        for (p, x) in fine.iter_mut().enumerate() {
                            if let Some(v) = image.ten_bit(CcTarget::Panel(p as u8), SG_FINE) {
                                *x = f64::from(ten_bit_to_bipolar(v, 100.0));
                            }
                        }
                    }
                }
                seen += received.len();
                let now_ms = clock::unix_ms();
                let on = e.status().audition.is_some_and(|a| a.until_ms >= now_ms);
                let due = (start.elapsed().as_secs_f64() * f64::from(SR) * SPEED) as u64;
                while pushed < due {
                    let mut block = [0.0f32; 64];
                    if on {
                        for &(key, p) in &drone {
                            let cents = f64::from(sem.panels[p].temperament_cents[usize::from(key % 12)]) + fine[p] + BIAS[p];
                            let f0 = f64::from(midi_to_hz(f32::from(key) + measure::sounding_offset(&sem, Some(p)))) * (cents / 1200.0).exp2();
                            for s in block.iter_mut() {
                                phase[p] += 2.0 * std::f64::consts::PI * f0 / f64::from(SR);
                                *s += (1..=4).map(|h| 0.08 / f64::from(h) * (phase[p] * f64::from(h)).sin()).sum::<f64>() as f32;
                                if thirds.load(Ordering::SeqCst) && drone.last() == Some(&(key, p)) {
                                    phase_3 += 2.0 * std::f64::consts::PI * (f0 + 3.0) / f64::from(SR);
                                    *s += 0.08 * phase_3.sin() as f32;
                                }
                            }
                        }
                    }
                    if clicks.swap(false, Ordering::SeqCst) {
                        block[10] = 1.0;
                        block[11] = -1.0;
                    }
                    w.push(&block);
                    pushed += 64;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let mut server =
            Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), hub);
        if let Some(l) = limits {
            server = server.with_governor(l);
        }
        Rig { server, fake, dir, stop, click, third }
    }

    /// Wait up to `s` seconds for `f`, or fail with the pulse as it is shown.
    async fn until(r: &Rig, what: &str, s: u64, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(s);
        while !f() {
            assert!(Instant::now() < end, "{what}: not within {s} s: {:?}", r.server.pulse_now());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// CENTER and RIGHT in unison at C3, LEFT free, with RIGHT's FINE between two CC steps. Returns
    /// the rig, the key and that FINE.
    async fn free_left(tag: &str) -> (Rig, u8, f32) {
        let probe = rig(&format!("{tag}-probe"), vec![], None);
        let key = c3_key(&probe.server);
        drop(probe);
        let r = rig(tag, vec![(key, 1), (key, 2)], None);
        put_fine_back(r.server.engine(), 2, 7.3).unwrap();
        until(&r, "FINE sits between two CC steps", 3, || (r.server.engine().sounding_fine_cents()[2] - 7.3).abs() < 0.1).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let fine = r.server.engine().sounding_fine_cents()[2];
        (r, key, fine)
    }

    fn struck(r: &Rig) -> [usize; 3] {
        let all = r.fake.received();
        std::array::from_fn(|ch| all.iter().filter(|m| m.len() == 3 && usize::from(m[0]) == 0x90 + ch && m[2] > 0).count())
    }

    /// With `when_unsure` wait the servo leaves FINE alone while a key sounds in the pair's band
    /// and while two rates beat there, says why, and trims again only after the beat has read clean
    /// for [`SURE_FOR_S`]. A key far from the band disturbs nothing. The notes are struck once, and
    /// FINE goes back to its 10-bit value. Seen failing with the key's doubt left out, and with the
    /// gate opened at the first clean reading.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_waiting_drone_leaves_fine_alone_until_it_is_sure() {
        let (r, key, fine_before) = free_left("wait").await;
        let s = &r.server;
        let call = json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "target_hz": 1, "minutes": 2, "when_unsure": "wait", "put_back": true});
        let v = json_of(&s.hold_beating_drone(params(call)).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        // None until the job has begun.
        let now = || s.pulse_now().unwrap_or_default();
        let fine = || s.engine().sounding_fine_cents()[2];
        until(&r, "the servo knows its side", 20, || now().locked && now().holding.is_none()).await;
        assert!((now().reading.unwrap().0 - now().predicted_hz).abs() < 2.0, "{:?}", now());

        r.fake.play_key(96, true);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(now().holding.is_none(), "a key far above the pair does not disturb it: {:?}", now());
        r.fake.play_key(96, false);

        r.fake.play_key(key, true);
        until(&r, "a key in the band is doubted", 3, || now().holding.is_some()).await;
        let why = now().holding.unwrap();
        assert!(why.contains("LEFT"), "{why}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let held = fine();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(fine(), held, "FINE stays while the key is down");
        r.fake.play_key(key, false);
        let up = Instant::now();
        until(&r, "clean readings are counted", 5, || now().settling).await;
        while up.elapsed() < Duration::from_secs_f64(SURE_FOR_S - 1.0) {
            assert!(now().holding.is_some(), "it waits {SURE_FOR_S} s, not {:?}", up.elapsed());
            assert_eq!(fine(), held);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        until(&r, "it goes on", 6, || now().holding.is_none()).await;

        r.third.store(true, Ordering::SeqCst);
        until(&r, "a second rate is doubted", 5, || now().holding.is_some()).await;
        r.third.store(false, Ordering::SeqCst);
        s.jobs().ask_stop_for(&id, "the test is over");
        let job = ended(s, &id).await;
        let res = &job["result"]["content"];
        assert_eq!(struck(&r), [0, 1, 1], "each note is struck once");
        let log = res["waits"]["log"].as_array().unwrap();
        let kinds: Vec<&str> = log.iter().filter_map(|w| w["doubt"]["kind"].as_str()).collect();
        assert!(kinds.contains(&"key_in_band"), "{log:#?}");
        assert!(log.iter().any(|w| w["adjusting"] == true), "{log:#?}");
        let first = &res["prediction"]["first_reading"];
        assert!(first["predicted_hz"].is_f64() && first["measured_hz"].is_f64(), "{res:#}");
        until(&r, "FINE is back at 10 bits", 3, || fine() == fine_before).await;
        assert!(s.engine().status().audition.is_none());
    }

    /// The window's pulse is hold_beating_drone's run: the same plan from the same calibration, no
    /// charge, no lease. It ends at the button, at a PANIC and at a hand on the FINE it trims, with
    /// the reason shown, and FINE goes back except to the hand that moved it. Seen failing with the
    /// put back left out of the cleanup.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_window_s_pulse_is_the_tool_s_and_goes_back_however_it_ends() {
        let (r, key, fine_before) = free_left("window").await;
        let s = &r.server;
        let cal = |p: usize| Some(TuningCorrection { fine_cents: -BIAS[p] as f32, ..Default::default() });
        s.engine().record_session_tuning([None, cal(1), cal(2)], Instant::now(), Some(60.0));
        let notes = [DroneNote { panel: 2, key }, DroneNote { panel: 3, key }];
        let request = DroneRequest { notes: &notes, trim_panel: Some(3), target_hz: Some(1.0), ..Default::default() };
        let dry = json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "trim_panel": 3, "target_hz": 1, "dry_run": true});
        let dry = json_of(&s.hold_beating_drone(params(dry)).await.unwrap());
        let page = s.window_session();
        let fine = || s.engine().sounding_fine_cents()[2];
        for how in ["button", "panic", "hand"] {
            let before = s.pulse_now();
            let id = page.start_window_pulse(&request).unwrap();
            until(&r, "the beat is read", 10, || s.pulse_now() != before && s.pulse_now().is_some_and(|p| p.reading.is_some() && p.ended.is_none())).await;
            let now = s.pulse_now().unwrap();
            assert!(now.from_window && now.calibration == dry["calibration"]["says"], "{now:?} {dry:#}");
            assert!(now.calibration.starts_with("Calibration from this session"), "{now:?}");
            assert!((now.predicted_hz - dry["predicted_hz"].as_f64().unwrap()).abs() < 0.4, "{now:?}");
            assert!(now.on_for_min.is_some_and(|m| m >= 60.0), "{now:?}");
            until(&r, "the time since power-on moves on", 10, || s.pulse_now().unwrap().on_for_min > now.on_for_min).await;
            for_a_person(&page.start_window_pulse(&request).expect_err("one pulse at a time"));
            match how {
                "button" => assert!(page.stop_window_pulse(&id)),
                "panic" => s.engine().stop_and_panic(),
                _ => {
                    s.engine().write(|st| st.set_cc_live(CcTarget::Panel(2), SG_FINE, 90));
                }
            }
            let job = ended(s, &id).await;
            let why = s.pulse_now().unwrap().ended.expect("the page is told");
            assert!(s.engine().status().audition.is_none(), "{how}: the notes are released");
            for_a_person(&why);
            match how {
                "button" => assert_eq!((job["state"].as_str(), why.as_str()), (Some("stopped"), PULSE_STOPPED)),
                "panic" => assert_eq!(why, "PANIC stopped every note"),
                _ => assert!(why.contains("RIGHT") && why.contains("by hand"), "{why}"),
            }
            if how == "hand" {
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert_eq!(s.engine().live_patch().get(CcTarget::Panel(2), SG_FINE), 90, "the hand's FINE stays");
            } else {
                until(&r, how, 3, || fine() == fine_before).await;
            }
        }
        assert!(s.engine().control_status().lease.is_none(), "the page takes no lease");
        assert!(!page.stop_window_pulse("no-such-job"));
    }

    /// The pulse reads the Synth audio input the person has open, which the rig has on its
    /// interface's second channel, and opens none. It ends, with FINE back, when they turn that
    /// input off. With none open, or with a microphone in its place, START and the tool strike
    /// nothing. Seen failing with START and the tool naming no input and channel 1, as they did: the
    /// pulse never heard the synth, and with the input's end not looked at: it held on for over a
    /// minute.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pulse_reads_the_input_from_settings_and_opens_none() {
        let (r, key, fine_before) = free_left("settings").await;
        let s = &r.server;
        let page = s.window_session();
        let notes = [DroneNote { panel: 2, key }, DroneNote { panel: 3, key }];
        let request = DroneRequest { notes: &notes, trim_panel: Some(3), target_hz: Some(2.0), ..Default::default() };
        let id = page.start_window_pulse(&request).unwrap();
        until(&r, "the beat is read", 10, || s.pulse_now().is_some_and(|p| p.reading.is_some())).await;
        s.hub().switch(Role::Synth, None, &|_, _| Err("this test opens no input".into())).unwrap();
        ended(s, &id).await;
        let why = s.pulse_now().unwrap().ended.unwrap();
        for_a_person(&why);
        assert_eq!(why, INPUT_GONE);
        until(&r, "FINE is back", 3, || s.engine().sounding_fine_cents()[2] == fine_before).await;

        let once = struck(&r);
        let call = json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "trim_panel": 3, "target_hz": 2, "minutes": 1});
        for (there, says) in [(None, "Choose the Synth audio input"), (Some("MacBook Pro Microphone"), "looks like a microphone")] {
            if let Some(device) = there {
                s.hub().insert(Role::Synth, HubInput::synthetic(device, 1, SR).0);
            }
            let why = page.start_window_pulse(&request).expect_err(says);
            for_a_person(&why);
            assert!(why.contains(says), "{why}");
            for channel in [Value::Null, json!(1)] {
                let mut call = call.clone();
                call["input_channel"] = channel;
                let tool = s.hold_beating_drone(params(call)).await.unwrap();
                assert!(tool.is_error == Some(true) && text(&tool).contains("Nothing was played"), "{}", text(&tool));
            }
        }
        assert_eq!(struck(&r), once, "nothing more was struck");
    }

    /// A call that names no device reads the Synth audio input and never another channel of its
    /// interface, which can be the microphone's, with the Microphone on in Settings or off: nothing is
    /// played. The input's own channel may be named, and the run ends with that input. Seen failing
    /// with the call taking that channel of the chosen device, as it did: a job started, with the
    /// Microphone off and with it on.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_channel_alone_reaches_no_other_input() {
        let (r, key, _) = free_left("channel").await;
        let s = &r.server;
        let call = |channel: u16| {
            params(json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "trim_panel": 3, "target_hz": 2, "minutes": 1, "input_channel": channel}))
        };
        for microphone_on in [false, true] {
            if microphone_on {
                s.hub().insert(Role::Mic, HubInput::synthetic("synthetic synth", 0, SR).0);
            }
            let tool = s.hold_beating_drone(call(1)).await.unwrap();
            let says = text(&tool);
            let named = says.contains("channel 2 of synthetic synth") && says.contains("Nothing was played");
            assert!(tool.is_error == Some(true) && named, "microphone on {microphone_on}: {says}");
        }
        let v = json_of(&s.hold_beating_drone(call(2)).await.unwrap());
        until(&r, "the beat is read", 10, || s.pulse_now().is_some_and(|p| p.reading.is_some())).await;
        s.hub().switch(Role::Synth, None, &|_, _| Err("this test opens no input".into())).unwrap();
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert!(job["result"]["content"]["stopped"].as_str().unwrap().contains(INPUT_GONE), "{job:#}");
        assert_eq!(struck(&r), [0, 1, 1], "only the call on the Synth input's own channel sounded");
    }

    /// An input the call names is read only while the person allows recording, the first channel of
    /// the synth's own interface included. Without that nothing is struck and no time is used, whether
    /// the hub has the input open or not. When they take it back the run ends and lets its notes go.
    /// Seen failing with a named input read without asking, as it was: a job started; and with the
    /// permission not looked at during the run: it still ran 5 s after it was taken back.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drone_reads_an_input_it_names_only_while_recording_is_allowed() {
        let (r, key, _) = free_left("allowed").await;
        let s = &r.server;
        let (desk, mut w) = HubInput::synthetic("desk", 0, SR);
        s.hub().insert(Role::Mic, desk);
        let stop = r.stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                w.push(&[0.01; 64]);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let call = |device: &str, channel: u16| {
            let notes = json!([{"panel": 2, "key": key}, {"panel": 3, "key": key}]);
            params(json!({"notes": notes, "trim_panel": 3, "target_hz": 2, "minutes": 1, "input_device": device, "input_channel": channel}))
        };
        for (device, channel) in [("desk", 1), ("an input the hub has not open", 1), ("synthetic synth", 1)] {
            let tool = s.hold_beating_drone(call(device, channel)).await.unwrap();
            let says = text(&tool);
            let refused = says.contains("needs microphone permission") && says.contains("Nothing was played");
            assert!(tool.is_error == Some(true) && refused, "{device}: {says}");
        }
        assert_eq!((struck(&r), s.budget().takes_used), ([0; 3], 0));
        s.hub().agent_record_mic.set_from_window(true);
        let v = json_of(&s.hold_beating_drone(call("desk", 1)).await.unwrap());
        until(&r, "it sounds", 3, || struck(&r) == [0, 1, 1]).await;
        s.hub().agent_record_mic.set_from_window(false);
        let id = v["job_id"].as_str().unwrap();
        until(&r, "it ends with the permission", 5, || s.jobs().get(id).is_some_and(|j| j["state"] != "running")).await;
        let job = ended(s, id).await;
        assert!(job["result"]["content"]["stopped"].as_str().is_some_and(|why| why.contains("permission withdrawn")), "{job:#}");
        until(&r, "its notes are let go", 2, || s.engine().status().audition.is_none_or(|a| a.until_ms <= crate::clock::unix_ms())).await;
        for_a_person(MAY_NOT_READ);
    }

    /// Words the page can show a player: no tool, no part of this program, and after "The pulse
    /// stopped: " no longer than the longest that `pulse_rendering_and_controls_fit` draws whole.
    fn for_a_person(says: &str) {
        for agent in ["servo", "trajectory", "job", "calibrate_tuning", TOOL, "41h", "live patch"] {
            assert!(!says.contains(agent), "{agent:?} in {says:?}");
        }
        assert!(!says.is_empty() && says.len() <= 68, "{} characters: {says:?}", says.len());
    }

    /// A movement of `ms` to `target`, a semantic patch.
    fn sweep(target: &Value, ms: u32) -> ps3300_core::trajectory::TrajectorySpec {
        serde_json::from_value(json!({"name": "sweep", "duration_ms": ms, "keyframes": [{"time_norm": 1.0, "patch_target": target}]})).unwrap()
    }

    /// What play_midi_file sends for a file of one note on `panel` (0 to 2).
    fn one_note(panel: u8) -> ps3300_core::trajectory::NoteSequence {
        let note = ps3300_core::trajectory::TimedNote { start_ms: 0, hold_ms: 2500, note: 84, velocity: 100, panel: Some(panel) };
        ps3300_core::trajectory::NoteSequence { name: "one note".into(), notes: vec![note], controls: vec![] }
    }

    /// START and the tool strike nothing and leave FINE alone while a movement plays, or a file on
    /// the pair, also when it begins while the run still waits for its input. A file on LEFT is no
    /// hindrance. Seen failing with `nothing_plays_over` passing all, and with the second look, after
    /// the input's wait, left out.
    #[tokio::test(flavor = "multi_thread")]
    async fn start_strikes_nothing_while_something_plays_over_the_pair() {
        let (r, key, fine_before) = free_left("busy").await;
        let s = &r.server;
        let e = s.engine();
        let page = s.window_session();
        let notes = [DroneNote { panel: 2, key }, DroneNote { panel: 3, key }];
        let request = DroneRequest { notes: &notes, trim_panel: Some(3), target_hz: Some(2.0), ..Default::default() };
        let struck = || r.fake.received().iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[1] == key && m[2] > 0).count();
        let fine = || e.sounding_fine_cents()[2];
        let cutoff = json!({"panel_1": {"cutoff": 0.05}});
        for over in ["movement", "file"] {
            if over == "file" {
                e.play_sequence(one_note(1), 0).unwrap();
            } else {
                e.play_trajectory(&sweep(&cutoff, 2500)).unwrap();
            }
            for_a_person(&page.start_window_pulse(&request).expect_err(over));
            let call = json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "trim_panel": 3, "target_hz": 2});
            let tool = s.hold_beating_drone(params(call)).await.unwrap();
            assert!(tool.is_error == Some(true) && text(&tool).contains("is playing"), "{}", text(&tool));
            e.stop_and_panic();
            until(&r, "it stops", 2, || e.status().trajectory.is_none() && e.status().midi_playback.is_none()).await;
            assert_eq!((struck(), fine()), (0, fine_before), "{over}");
        }
        e.play_sequence(one_note(0), 0).unwrap();
        let id = page.start_window_pulse(&request).expect("a file on LEFT leaves the pair free");
        until(&r, "the pair sounds", 3, || struck() == 2).await;
        page.stop_window_pulse(&id);
        ended(s, &id).await;
        until(&r, "FINE is back", 3, || fine() == fine_before).await;

        let (quiet, mut w) = HubInput::synthetic("not yet heard", 0, SR);
        s.hub().insert(Role::Synth, quiet);
        let id = page.start_window_pulse(&request).unwrap();
        e.play_trajectory(&sweep(&cutoff, 20_000)).unwrap();
        until(&r, "the movement plays", 2, || e.status().trajectory.is_some()).await;
        // Heard until the run ends, since it counts only what comes after it began to wait.
        let mut heard = tokio::time::interval(Duration::from_millis(50));
        let over = ended(s, &id);
        tokio::pin!(over);
        loop {
            tokio::select! {
                _ = &mut over => break,
                _ = heard.tick() => w.push(&[0.0; 64]),
            }
        }
        assert_eq!(s.pulse_now().unwrap().ended.as_deref(), Some("a movement started playing"));
        assert_eq!((struck(), fine()), (2, fine_before), "nothing more was struck");
        e.stop_and_panic();
    }

    /// What plays over a held pulse ends it, and RIGHT is not left sharp. FINE goes back at once
    /// under a movement that leaves it alone and under a file, and to its 10 bits, and the
    /// movement's undo step does not hold the servo's FINE. A movement that names FINE keeps it.
    /// Seen failing with the put back given up when something plays, with FINE put back over the
    /// movement that named it, and with `trimmed_fine` left unset: the undo left RIGHT at 34.9 cents
    /// where it had been at 7.3.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_plays_over_the_pulse_ends_it_and_does_not_leave_it_sharp() {
        let (r, key, fine_before) = free_left("over").await;
        let s = &r.server;
        let e = s.engine();
        let page = s.window_session();
        let notes = [DroneNote { panel: 2, key }, DroneNote { panel: 3, key }];
        let request = DroneRequest { notes: &notes, trim_panel: Some(3), target_hz: Some(2.0), ..Default::default() };
        let fine = || e.sounding_fine_cents()[2];
        let cc = || e.live_patch().get(CcTarget::Panel(2), SG_FINE);
        let cc_before = cc();
        let playing = || e.status().trajectory.is_some() || e.status().midi_playback.is_some();
        for (how, target) in [
            ("movement", json!({"panel_1": {"cutoff": 0.05}})),
            ("file", Value::Null),
            ("movement that names it", json!({"panel_3": {"fine_cents": 60}})),
        ] {
            let before = s.pulse_now();
            let id = page.start_window_pulse(&request).unwrap();
            until(&r, "RIGHT is trimmed", 10, || s.pulse_now() != before && s.pulse_now().is_some_and(|p| p.reading.is_some()) && cc().abs_diff(cc_before) > 3).await;
            if how == "file" {
                e.play_sequence(one_note(1), 0).unwrap();
            } else {
                e.play_trajectory(&sweep(&target, 2500)).unwrap();
            }
            until(&r, how, 2, || s.pulse_now().unwrap().ended.is_some()).await;
            let why = s.pulse_now().unwrap().ended.unwrap();
            for_a_person(&why);
            if how == "movement that names it" {
                assert!(why.contains("it set RIGHT's FINE knob"), "{why}");
                ended(s, &id).await;
                until(&r, "the movement ends", 4, || !playing()).await;
                assert_eq!(cc(), ps3300_core::codec::bipolar_to_cc(60.0, 100.0), "{how}: its FINE stays");
                continue;
            }
            assert!(why.contains("RIGHT's FINE knob is back"), "{why}");
            until(&r, "FINE is back", 1, || cc() == cc_before).await;
            assert!(playing(), "{how}: RIGHT is in tune under what still plays");
            let job = ended(s, &id).await;
            assert!(job["result"]["content"]["note"].as_str().unwrap().contains("went back to 7."), "{job:#}");
            until(&r, "FINE is back at 10 bits", 3, || fine() == fine_before).await;
            until(&r, "it ends", 4, || !playing()).await;
            if how == "movement" {
                assert!(e.write(|st| st.undo()).is_some(), "the movement is one undo step");
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert_eq!((cc(), fine()), (cc_before, fine_before), "undone, RIGHT is not sharp again");
            }
        }
    }

    /// The person takes RIGHT's FINE from a drone an agent started while it trims it: they turn it on
    /// the synth, set it in the window, or load another sound. The drone ends and says so, with
    /// `put_back` and without, and the FINE they set stays, on the synth as well. Seen failing with
    /// FINE put back without a look at where it is: it read CC 69 where they had set 90, and with the
    /// look at every tick and before a trim left out: the run went on and moved the knob they had
    /// turned to 90 back to 75.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fine_the_person_set_is_not_put_back_over() {
        let (r, key, _) = free_left("person").await;
        let e = r.server.engine();
        let right = CcTarget::Panel(2);
        let cc = || e.live_patch().get(right, SG_FINE);
        // The window last: a control moved there is held from an agent for the next 10 s.
        for (how, put_back) in [("turned", true), ("turned", false), ("loaded", true), ("window", true)] {
            let (cc_before, once) = (cc(), struck(&r)[2]);
            let call = json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "trim_panel": 3, "target_hz": 2, "minutes": 1, "put_back": put_back});
            let v = json_of(&r.server.hold_beating_drone(params(call)).await.unwrap());
            until(&r, "RIGHT is trimmed and sounds", 10, || cc().abs_diff(cc_before) > 3 && struck(&r)[2] > once).await;
            // Past the moment in which the synth's own word on a control just written is not heard.
            tokio::time::sleep(Duration::from_millis(100)).await;
            match how {
                "turned" => r.fake.turn_knob(2, SG_FINE, 90),
                "window" => {
                    e.window_touched("FINE");
                    e.write(|st| st.set_cc_live(right, SG_FINE, 90));
                }
                _ => {
                    let mut sound = e.live_patch();
                    sound.set(right, SG_FINE, 90);
                    e.write(|st| st.load_patch("Another sound", sound));
                }
            }
            let job = ended(&r.server, v["job_id"].as_str().unwrap()).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(cc(), 90, "{how}: {job:#}");
            let theirs = e.read(|s| s.semantic()).panels[2].fine_cents;
            assert!((e.sounding_fine_cents()[2] - theirs).abs() < 0.8, "{how}: {} on the synth, {theirs} set", e.sounding_fine_cents()[2]);
            let result = &job["result"]["content"];
            assert!(result["note"].as_str().unwrap().contains("was not put back"), "{how}: {job:#}");
            if how != "window" {
                let why = result["stopped"].as_str().unwrap();
                assert!(why.contains("RIGHT's FINE"), "{how}: {why}");
            }
            assert!(e.status().audition.is_none(), "{how}: the notes are released");
            put_fine_back(e, 2, 7.3).unwrap();
            until(&r, "FINE is back between two steps", 3, || (e.sounding_fine_cents()[2] - 7.3).abs() < 0.1).await;
        }
    }

    /// The person comes to keep RIGHT while a drone trims its FINE. The run moves it no further and
    /// ends, naming RIGHT, and FINE goes back to the player's own value where the run puts it back:
    /// the value it stood at was the run's. A pulse is not started on a RIGHT that is kept already,
    /// and the pin is still there after each. Seen failing with the keep not looked at: the pulse was
    /// still trimming the kept FINE a minute later.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drone_ends_when_the_person_keeps_the_fine_it_trims() {
        let (r, key, fine_before) = free_left("kept").await;
        let s = &r.server;
        let e = s.engine();
        let page = s.window_session();
        let right = Pin::Panel(2);
        let cc = || e.live_patch().get(CcTarget::Panel(2), SG_FINE);
        let notes = [DroneNote { panel: 2, key }, DroneNote { panel: 3, key }];
        let request = DroneRequest { notes: &notes, trim_panel: Some(3), target_hz: Some(2.0), ..Default::default() };
        for how in ["pulse", "put back", "left"] {
            let (cc_before, before) = (cc(), s.pulse_now());
            let id = if how == "pulse" {
                page.start_window_pulse(&request).unwrap()
            } else {
                let call = json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "trim_panel": 3, "target_hz": 2, "minutes": 1, "put_back": how == "put back"});
                json_of(&s.hold_beating_drone(params(call)).await.unwrap())["job_id"].as_str().unwrap().to_string()
            };
            until(&r, "RIGHT is trimmed and sounds", 10, || cc().abs_diff(cc_before) > 3 && s.pulse_now() != before && e.status().audition.is_some()).await;
            let kept_at = Instant::now();
            e.write(|st| assert!(st.keep(right)));
            let at = cc();
            let job = ended(s, &id).await;
            assert!(kept_at.elapsed() < Duration::from_secs(3), "{how}: it ends at once, not {:?}", kept_at.elapsed());
            let why = job["result"]["content"]["stopped"].as_str().unwrap();
            assert!(why.contains("the person keeps RIGHT's FINE"), "{why}");
            let shown = s.pulse_now().unwrap().ended.unwrap();
            for_a_person(&shown);
            assert_eq!(shown.contains("back where it was"), how != "left", "{shown}");
            if how == "left" {
                assert_eq!(cc(), at, "it stays where it stood when they kept it");
            } else {
                until(&r, "the player's own FINE is back", 3, || e.sounding_fine_cents()[2] == fine_before).await;
            }
            assert_eq!(e.read(|st| st.hands.pins().to_vec()), [right], "{how}: RIGHT is still kept");
            let sounded = struck(&r);
            let refused = page.start_window_pulse(&request).expect_err("RIGHT is kept");
            for_a_person(&refused);
            assert!(refused.contains("RIGHT") && refused.contains("Keep"), "{refused}");
            assert_eq!(struck(&r), sounded, "{how}: nothing is struck on a kept RIGHT");
            e.write(|st| assert!(st.hands.let_go(right)));
        }
    }

    /// A run that ends before its loop does, as when a PANIC refuses its notes just after FINE has
    /// gone to its start, puts FINE back all the same, and not over the FINE a person has set
    /// meanwhile. The wait for a FINE that went back ends with it on the synth. There is no wait
    /// where nothing comes: a hand has it, on the step the player had it on too, a movement plays,
    /// which drops a trim, or the worker is gone. Seen failing with that look left to the end of the
    /// loop: RIGHT went back to 7.3 cents. The wait was seen failing too: with the cleanup not marking
    /// what it put back RIGHT was still at 26 cents, and with each of the three left out in turn it
    /// waited its whole second for nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_that_ends_early_leaves_a_person_s_fine_alone() {
        let (r, _, fine_before) = free_left("early").await;
        let e = r.server.engine();
        let right = CcTarget::Panel(2);
        let fine = || e.sounding_fine_cents()[2];
        let step_before = e.live_patch().get(right, SG_FINE);
        for how in ["it goes back", "a hand on the same step", "a hand", "a movement", "no worker"] {
            put_fine_back(e, 2, fine_before).unwrap();
            until(&r, "RIGHT is as the player had it", 3, || fine() == fine_before).await;
            let mut run = RunFine::new(e, 2, true);
            let mut cleanup = DroneCleanup::new(e.clone(), &mut run);
            e.start_fine_trim(2, TRIM_RATE_HZ).unwrap();
            cleanup.end_trim = true;
            cleanup.trim(26.0).unwrap();
            until(&r, "RIGHT is at its start", 3, || (fine() - 26.0).abs() < 0.2).await;
            let theirs = match how {
                "a hand on the same step" => Some(step_before),
                "a hand" => Some(90),
                _ => None,
            };
            if let Some(cc) = theirs {
                e.write(|st| st.set_cc_live(right, SG_FINE, cc));
            }
            match how {
                "a movement" => {
                    e.play_trajectory(&sweep(&json!({"panel_1": {"cutoff": 0.05}}), 20_000)).unwrap();
                    until(&r, "the movement plays", 2, || e.status().trajectory.is_some()).await;
                }
                "no worker" => assert!(e.shutdown()),
                _ => {}
            }
            drop(cleanup);
            let over = Instant::now();
            run.is_back(e).await;
            if how == "it goes back" {
                assert_eq!(fine(), fine_before, "RIGHT");
                continue;
            }
            assert!(over.elapsed() < PUT_BACK_LIMIT / 2, "{how}: it waited {:?} for a FINE that does not come", over.elapsed());
            if let Some(cc) = theirs {
                tokio::time::sleep(Duration::from_millis(400)).await;
                let want = cc_to_bipolar(cc, 100.0);
                assert!((fine() - want).abs() < 0.05, "{how}: RIGHT is at {}, not {want}", fine());
            }
            e.stop_and_panic();
            until(&r, "the movement stops", 2, || e.status().trajectory.is_none()).await;
        }
    }

    /// A run that puts FINE back is over only once the synth has it again. START pressed over an
    /// assistant's drone, and a tuning key that ends the pulse, go on in the moment the run lets go,
    /// and they read the player's own FINE: the pulse sounds at its planned start, and STOP and
    /// NATURAL leave RIGHT where the player had it, to the 10-bit step. Seen failing with `is_back`
    /// left out of `run_drone`: START read the drone's 26.19 cents, the pulse sounded with RIGHT at
    /// 7.34 and not at its start, and STOP left it at 7.94 where the player had 7.34. So did NATURAL
    /// after SPREAD.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_waits_for_a_run_to_end_finds_the_player_s_fine() {
        let (r, key, fine_before) = free_left("back").await;
        let s = &r.server;
        let e = s.engine();
        let page = s.window_session();
        let notes = [DroneNote { panel: 2, key }, DroneNote { panel: 3, key }];
        let request = DroneRequest { notes: &notes, trim_panel: Some(3), target_hz: Some(2.0), ..Default::default() };
        let call = json!({"notes": [{"panel": 2, "key": key}, {"panel": 3, "key": key}], "trim_panel": 3, "target_hz": 2, "minutes": 1, "put_back": true});
        let fine = || e.sounding_fine_cents()[2];
        let sounds = || (fine() - fine_before).abs() > 5.0 && e.status().audition.is_some();
        for _ in 0..3 {
            s.new_session().hold_beating_drone(params(call.clone())).await.unwrap();
            until(&r, "the drone sounds", 10, sounds).await;
            // The drone corrects its first step by one once the key is down.
            let mut stood = (fine(), Instant::now());
            until(&r, "RIGHT's FINE stands", 5, || {
                if fine() != stood.0 {
                    stood = (fine(), Instant::now());
                }
                stood.1.elapsed() >= Duration::from_millis(100)
            })
            .await;
            let start = stood.0;
            e.window_took_control("Pulse");
            let pressed = Instant::now();
            // Closer than a frame, so START comes in the moment the drone lets go.
            while page.synth_is_free().is_err() {
                assert!(pressed.elapsed() < Duration::from_secs(5), "the drone lets go");
                tokio::task::yield_now().await;
            }
            let read = fine();
            let id = page.start_window_pulse(&request).unwrap();
            until(&r, "the pulse sounds", 5, || e.status().audition.is_some()).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let held = fine();
            page.stop_window_pulse(&id);
            ended(s, &id).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!([read, held, fine()], [fine_before, start, fine_before], "RIGHT's FINE at START, under the pulse and after STOP");
        }
        for _ in 0..3 {
            page.start_window_pulse(&request).unwrap();
            until(&r, "the pulse sounds", 10, sounds).await;
            page.set_character(TuningCharacter::Spread { cents: 6.0, seed: 1 }, &[0, 1, 2], false).await.unwrap();
            page.set_character(TuningCharacter::Natural, &[0, 1, 2], false).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(fine(), fine_before, "RIGHT's FINE after SPREAD over the pulse and NATURAL");
        }
    }

    /// A key whose note sounds at C3 (130.8 Hz) on the default patch's footage.
    fn c3_key(s: &Ps3300McpServer) -> u8 {
        let offset = s.engine().read(|st| measure::sounding_offset(&st.semantic(), Some(0)));
        (48.0 - offset).round() as u8
    }

    fn params(v: Value) -> Parameters<HoldBeatingDroneParams> {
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
        for _ in 0..600 {
            let v = s.jobs().get(id).unwrap();
            if !matches!(v["state"].as_str(), Some("running" | "cancelling")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{id} never ended: {}", s.jobs().get(id).unwrap());
    }

    fn unison(s: &Ps3300McpServer) -> Vec<(u8, usize)> {
        let k = c3_key(s);
        vec![(k, 0), (k, 1)]
    }

    /// A drone whose beat is read on another input is guarded on that input as well as on the synth
    /// input. Seen failing without `guard_own_input` in `run_drone`: no PANIC in 5 s.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drone_is_guarded_on_the_input_it_reads() {
        let probe = rig("own-input-probe", vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig("own-input", drone.clone(), None);
        // -1.9 dBFS: over the guard's -3 dBFS, under the clip line the drone stops itself at.
        let (loud, mut w) = HubInput::synthetic("loud desk", 0, SR);
        w.push(&[0.8; 64]);
        r.server.hub().insert(Role::Mic, loud);
        r.server.hub().agent_record_mic.set_from_window(true);
        let stop = r.stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                w.push(&[0.8; 64]);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let key = drone[0].0;
        let notes = json!([{"panel": 1, "key": key}, {"panel": 2, "key": key}]);
        let call = json!({"notes": notes, "target_hz": 1, "minutes": 1, "input_device": "loud desk"});
        let v = json_of(&r.server.hold_beating_drone(params(call)).await.unwrap());
        let until = Instant::now() + Duration::from_secs(5);
        while r.server.engine().panic_count() == 0 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(r.server.engine().panic_count() > 0, "the guard stopped the drone");
        let trip = r.server.hub().last_trip().expect("the stop is kept in the hub");
        assert_eq!((trip.device.as_str(), trip.job.as_str()), ("loud desk", TOOL), "{trip:?}");
        ended(&r.server, v["job_id"].as_str().unwrap()).await;
    }

    /// The plant: the beat the synthetic input carries follows FINE as the synth receives it, at
    /// the rate `beats::beat_hz` gives for the detune.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_beat_rate_follows_fine() {
        let probe = rig("plant-probe", vec![], None);
        let key = c3_key(&probe.server);
        drop(probe);
        let r = rig("plant", vec![(key, 0), (key, 1)], None);
        let e = r.server.engine();
        let partial = f64::from(midi_to_hz(48.0));
        e.sustain(&[(key, Some(0)), (key, Some(1))], VELOCITY, HOLD_MS).unwrap();
        let input = r.server.hub().input(Role::Synth).unwrap();
        let opts = BeatOptions { window_s: 4.0, ..BeatOptions::default() };
        let mut rates = Vec::new();
        for fine in [0.0f32, 20.0, 30.0] {
            e.trim_fine(1, fine).unwrap();
            // The CC reaches the fake synth within a few ticks; then 4 s of the plant's audio.
            tokio::time::sleep(Duration::from_millis(150 + (4000.0 / SPEED) as u64)).await;
            let x = input.last_seconds(4.0);
            let reading = ps3300_audio::beat::estimate(&x, SR, partial, opts).expect("a beat reads");
            let sent = FineResolution::Cc.quantize(f64::from(fine));
            let want = beats::beat_hz(partial, sent + BIAS[1] - BIAS[0]);
            assert!((reading.rate_hz - want).abs() < 0.02 * want, "FINE {fine}: read {reading:?}, want {want:.3} Hz");
            rates.push(reading.rate_hz);
        }
        // 12 cents flat, 8 sharp, 18 sharp.
        assert!(rates[1] < rates[0] && rates[2] > rates[0], "{rates:?}");
        e.release(&[(key, Some(0)), (key, Some(1))]);
        assert!(r.fake.received().iter().any(|m| m.len() == 3 && m[0] == 0xB1 && m[1] == SG_FINE), "FINE went by CC");
    }

    /// However a drone ends, a panic in its job included, its notes are released and FINE goes
    /// back to the CC path: a FINE edit after the end reaches the synth as a CC.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drone_that_panics_still_releases_its_notes_and_fine() {
        let r = rig("panic-cleanup", vec![], None);
        let e = r.server.engine().clone();
        let key = c3_key(&r.server);
        let job = {
            let e = e.clone();
            tokio::spawn(async move {
                let mut fine = RunFine::new(&e, 1, false);
                let mut cleanup = DroneCleanup::new(e.clone(), &mut fine);
                e.start_fine_trim(1, TRIM_RATE_HZ).unwrap();
                cleanup.end_trim = true;
                cleanup.notes = e.sustain(&[(key, Some(0)), (key, Some(1))], VELOCITY, HOLD_MS).unwrap();
                cleanup.trim(7.3).unwrap();
                e.set_servo_status(Some(ServoStatus {
                    panel: 1,
                    against: 0,
                    target_hz: 2.0,
                    beat_hz: None,
                    confidence: None,
                    locked: false,
                    started_ms: 0,
                    duration_ms: 60_000,
                }));
                tokio::time::sleep(Duration::from_millis(200)).await;
                panic!("the drone's job failed");
            })
        };
        assert!(job.await.unwrap_err().is_panic());
        assert!(e.servo_status().is_none(), "Stage Mode stops showing a servo whose job panicked");
        let is_dump = |m: &Vec<u8>| sysex::dump_image(m).is_some();
        assert!(r.fake.received().iter().any(is_dump), "the trim stream ran");
        assert!(e.status().audition.is_none(), "the notes are released");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let seen = r.fake.received().len();
        let edit = 10u8;
        assert_ne!(e.live_patch().get(CcTarget::Panel(1), SG_FINE), edit);
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), SG_FINE, edit));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let after = r.fake.received_since(seen);
        assert!(after.iter().any(|m| m[..] == [0xB1, SG_FINE, edit]), "the edit went out as a CC: {after:?}");
        assert!(!after.iter().any(is_dump), "no dump after the end");
    }

    /// Uncalibrated, the plan starts FINE at the knob model's 13.18 cents, 1.2 cents from the
    /// plant's coincidence (BIAS), where no window reads; the search steps out, and the servo
    /// finds the side, locks onto 1 Hz (60 BPM) at 10 bits and holds it within 1 BPM;
    /// cancel_job stops it cleanly: the notes are released, the dump stream ends, one undo point
    /// was taken, and the pair's drift is in the unit's drift log and the calibration resource.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_servo_locks_holds_within_one_bpm_and_stops_cleanly() {
        let probe = rig("lock-probe", vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig("lock", drone.clone(), None);
        let s = &r.server;
        let key = drone[0].0;
        let undo_before = s.engine().read(|st| st.history.len().0);
        let called_ms = clock::unix_ms();
        let v = json_of(
            &s.hold_beating_drone(params(json!({
                "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}],
                "tempo_bpm": 60, "minutes": 2, "window_s": 4
            })))
            .await
            .unwrap(),
        );
        assert_eq!(v["plan"]["coincidence"]["reference_partial"], 1, "{v:#}");
        assert_eq!(v["plan"]["target"]["hz"], 1.0, "{v:#}");
        let id = v["job_id"].as_str().unwrap().to_string();
        let one_bpm = 1.0 / 60.0;
        let mut held = false;
        for _ in 0..600 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let job = s.jobs().get(&id).unwrap();
            assert_eq!(job["state"], "running", "{job:#}");
            if job["live"]["readings"].as_u64().unwrap_or(0) >= 24 {
                held = true;
                break;
            }
        }
        assert!(held, "24 readings within a minute");
        assert!(r.fake.received().iter().any(|m| sysex::dump_image(m).is_some()), "the trim stream sent dumps");
        // Stage Mode reads the servo from the engine: CENTER against LEFT at 1 Hz, the newest
        // reading beside it, and the hold's length.
        let stage = s.engine().servo_status().expect("the window sees the running servo");
        assert_eq!((stage.panel, stage.against, stage.target_hz, stage.duration_ms), (1, 0, 1.0, 120_000), "{stage:?}");
        assert!(stage.beat_hz.is_some_and(|b| b > 0.0) && stage.confidence.is_some(), "{stage:?}");
        // Read to the millisecond: a start truncated to the second reads up to 1 s early, and the
        // level guard's trip filter would then take a trip from before this drone.
        assert!(stage.started_ms >= called_ms, "started {} before the call at {called_ms}", stage.started_ms);
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        assert!(s.engine().servo_status().is_none(), "the window stops showing the servo when it stops");
        let res = &job["result"]["content"];
        assert!(res["stopped"].as_str().unwrap().contains("stopped by PANIC"), "{res:#}");
        assert_eq!(res["resolution"], "ten_bit", "{res:#}");
        let log = res["log"].as_array().unwrap();
        let locked: Vec<&Value> = log.iter().filter(|r| r["phase"] == "locked").collect();
        assert!(locked.len() >= 12, "locked most of the time: {log:#?}");
        let tail: Vec<f64> = log.iter().rev().take(10).map(|r| r["rate_hz"].as_f64().unwrap()).collect();
        assert!(tail.iter().all(|r| (r - 1.0).abs() <= one_bpm), "the last 10 readings within 1 BPM of 60: {tail:?}");
        // The detune: 13.18 cents sharp at 1 Hz on C3, against 12 flat at FINE 0, so FINE near 25.2.
        let fine = res["servo"]["fine_cents"].as_f64().unwrap();
        assert!((fine - 25.18).abs() < 0.5, "FINE {fine}: {res:#}");
        let fine_steps = log.iter().filter_map(|r| r["fine_cents"].as_f64()).filter(|f| (FineResolution::Cc.quantize(*f) - f).abs() > 0.05).count();
        assert!(fine_steps > 0, "FINE moved between CC steps");
        // Clean stop: nothing sounds, no dump goes out after it, and FINE is back on the CC path,
        // so an edit after the stop reaches the synth as a CC. On this path the PANIC ends the
        // stream with no last dump; the drone's own cleanup ends it on every other stop.
        assert!(s.engine().status().audition.is_none());
        tokio::time::sleep(Duration::from_millis(300)).await;
        let dumps = || r.fake.received().iter().filter(|m| sysex::dump_image(m).is_some()).count();
        let (dumps_after, seen) = (dumps(), r.fake.received().len());
        let edit = 10u8;
        assert_ne!(s.engine().live_patch().get(CcTarget::Panel(1), SG_FINE), edit);
        s.engine().write(|st| st.set_cc_live(CcTarget::Panel(1), SG_FINE, edit));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(dumps(), dumps_after, "no dump after the stop");
        let after = r.fake.received_since(seen);
        assert!(after.iter().any(|m| m[..] == [0xB1, SG_FINE, edit]), "a FINE edit after the stop went out as a CC: {after:?}");
        assert_eq!(s.engine().read(|st| st.history.len().0), undo_before + 1);
        assert_eq!(res["drift_log"]["appended"], true, "{res:#}");
        let drift = resources_drift(s);
        let pair = &drift["pairs"][0];
        assert_eq!((pair["panel"].as_u64(), pair["against"].as_u64()), (Some(2), Some(1)), "{drift:#}");
        let cents = pair["trend"]["last_cents"].as_f64().unwrap();
        assert!((cents - (BIAS[1] - BIAS[0])).abs() < 0.5, "the pair's drift is the bias difference: {drift:#}");
        assert_eq!(s.engine().write(|st| st.undo()).as_deref(), Some(UNDO_LABEL));
    }

    /// A drone is refused while another still holds one of its panels, with nothing started; the
    /// free panel can still be held, and the panels are free once the first lets go. Seen failing
    /// with every claim granted: the second drone on LEFT was given a job.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_drones_never_hold_one_panel() {
        let r = rig("claims", vec![], None);
        let s = &r.server;
        let first = s.drones().hold([true, false, false]).unwrap();
        let key = c3_key(s);
        let ask = json!({"notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}], "target_hz": 1, "minutes": 1});
        let refused = s.hold_beating_drone(params(ask)).await.unwrap();
        assert_eq!(refused.is_error, Some(true), "{}", text(&refused));
        assert!(text(&refused).contains("still holds") && text(&refused).contains(PANEL_NAMES[0]), "{}", text(&refused));
        assert!(!text(&refused).contains(PANEL_NAMES[1]), "only the panel both want: {}", text(&refused));
        assert!(s.jobs().running().is_none(), "nothing was started");
        let beside = s.drones().hold([false, false, true]).expect("a panel nobody holds");
        drop(first);
        assert!(s.drones().hold([true, true, false]).is_ok(), "let go with its drone");
        assert!(s.drones().hold([false, true, true]).is_err());
        drop(beside);
    }

    /// A drone before this one left CENTER's FINE at 10 bits, between CC steps. The plan reads it
    /// as the synth holds it, and the status gives it beside the patch's CC step. Seen failing
    /// with the plan read from the patch: live_fine_cents read 7.937, the CC step, for 7.241.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drone_starts_from_the_ten_bit_fine_a_trim_left() {
        let r = rig("tenbit-start", vec![], None);
        let s = &r.server;
        s.engine().start_fine_trim(1, 10.0).unwrap();
        let c = 7.3f32;
        s.engine().trim_fine(1, c).unwrap();
        s.engine().end_fine_trim();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let ten = f64::from(ps3300_core::codec::ten_bit_to_bipolar(ps3300_core::codec::bipolar_to_ten_bit(c, 100.0), 100.0));
        let patch = f64::from(s.engine().read(|st| st.semantic().panels[1].fine_cents));
        assert!((patch - ten).abs() > 0.1, "the patch reads the CC step {patch}, not {ten}");
        let status = crate::server::status_json(s.engine(), false);
        assert!((status["sounding_fine_cents"][1].as_f64().unwrap() - ten).abs() < 1e-3, "{}", status["sounding_fine_cents"]);
        let notes = json!([{"panel": 1, "key": 48}, {"panel": 2, "key": 48}]);
        let dry = json_of(&s.hold_beating_drone(params(json!({"notes": notes, "target_hz": 1, "dry_run": true}))).await.unwrap());
        let live = dry["live_fine_cents"].as_f64().unwrap();
        assert!((live - ten).abs() < 1e-3, "live_fine_cents {live} against {ten}: {dry:#}");
    }

    /// 2026-12-10, movement III: set_microtuning had put the pair at the coincidence, where a 4 s
    /// window reads nothing, and the servo started at the live FINE. With both panels calibrated
    /// the plan reads the pair through the calibrations and the servo starts at the target: the
    /// first reading is already near 1 Hz and no search was needed. The knob model alone would
    /// start 9 cents flat of it (BIAS, which the calibrations measured).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_calibrated_pair_left_at_the_coincidence_starts_at_the_target() {
        let probe = rig("calstart-probe", vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig("calstart", drone.clone(), None);
        let s = &r.server;
        let key = drone[0].0;
        // What calibrate_tuning keeps: the FINE that centres each panel's keys, against its BIAS.
        let cal = |p: usize| Some(TuningCorrection { fine_cents: -BIAS[p] as f32, ..Default::default() });
        s.engine().record_session_tuning([cal(0), cal(1), None], Instant::now(), None);
        // The pair at the coincidence, as the runner's calibrated set_microtuning left it.
        s.engine().trim_fine(0, -BIAS[0] as f32).unwrap();
        s.engine().trim_fine(1, -BIAS[1] as f32).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let v = json_of(
            &s.hold_beating_drone(params(json!({
                "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}], "tempo_bpm": 60, "minutes": 1
            })))
            .await
            .unwrap(),
        );
        let plan = &v["plan"];
        assert_eq!(plan["start_from"], "calibration", "{plan:#}");
        let detune = plan["target"]["detune_cents"].as_f64().unwrap();
        let left_sounds = FineResolution::Cc.quantize(-BIAS[0]) + BIAS[0];
        let want = detune + left_sounds - BIAS[1];
        let start = plan["start_fine_cents"].as_f64().unwrap();
        assert!((start - want).abs() < 0.05, "start {start} against {want}: {plan:#}");
        let live = plan["live_fine_cents"].as_f64().unwrap();
        assert!((live - FineResolution::Cc.quantize(-BIAS[1])).abs() < 1e-3, "{plan:#}");
        let id = v["job_id"].as_str().unwrap().to_string();
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if s.jobs().get(&id).unwrap()["live"]["readings"].as_u64().unwrap_or(0) >= 4 {
                break;
            }
        }
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        let log = job["result"]["content"]["log"].as_array().cloned().unwrap_or_default();
        assert!(log.len() >= 4, "{job:#}");
        let first = log[0]["rate_hz"].as_f64();
        assert!(first.is_some_and(|r| (r - 1.0).abs() < 0.1), "the first window reads the target's rate: {log:#?}");
        assert!(!log.iter().any(|row| row["note"].as_str().is_some_and(|n| n.contains("search"))), "{log:#?}");
    }

    fn resources_drift(s: &Ps3300McpServer) -> Value {
        let r = serde_json::to_value(s.read_resource_uri(resources::CALIBRATION_URI).unwrap()).unwrap();
        let v: Value = serde_json::from_str(r["contents"][0]["text"].as_str().unwrap()).unwrap();
        v["drift"].clone()
    }

    /// A level-guard trip stops the drone and releases its notes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_level_guard_trip_stops_the_drone() {
        let probe = rig("guard-probe", vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig("guard", drone.clone(), None);
        let s = &r.server;
        let key = drone[0].0;
        let v = json_of(
            &s.hold_beating_drone(params(json!({
                "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}],
                "target_hz": 2, "minutes": 1, "level_guard": {"ceiling_dbfs": -40, "hold_ms": 50}
            })))
            .await
            .unwrap(),
        );
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        let res = &job["result"]["content"];
        assert!(res["stopped"].as_str().unwrap().contains("the level guard tripped"), "{res:#}");
        for_a_person(&s.pulse_now().unwrap().ended.unwrap());
        assert_eq!(res["level_guard"]["watching"], true, "{res:#}");
        assert!(s.engine().status().audition.is_none(), "the notes are released");
    }

    /// A full-scale click in the audio the beat is read from, mid-run, stops the drone with the
    /// clip named and releases its notes, while the level guard (at the clip line, but over
    /// 5 s) does not trip on two samples. The drone has read for a while first, so the stop is the
    /// click's and not the start's. Seen failing with the check removed from the read: the job ran
    /// on with the click in its readings.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_clip_in_the_drone_input_stops_it() {
        let probe = rig("clip-probe", vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig("clip", drone.clone(), None);
        let s = &r.server;
        let key = drone[0].0;
        let v = json_of(
            &s.hold_beating_drone(params(json!({
                "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}],
                "target_hz": 1, "minutes": 1, "level_guard": {"ceiling_dbfs": -0.5, "hold_ms": 5000}
            })))
            .await
            .unwrap(),
        );
        let id = v["job_id"].as_str().unwrap().to_string();
        let mut readings = 0;
        for _ in 0..100 {
            readings = s.jobs().get(&id).unwrap()["live"]["readings"].as_u64().unwrap_or(0);
            if readings >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(readings >= 2, "the drone reads before the click: {}", s.jobs().get(&id).unwrap());
        // Audio written while a FINE move settles is never read, so the click repeats every 10 ms
        // (a real overload lasts) until the job ends, for at most 10 s of the 60 s hold.
        for _ in 0..1000 {
            r.click.store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(10)).await;
            if s.jobs().get(&id).unwrap()["state"] != "running" {
                break;
            }
        }
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_default().to_string();
        assert!(stopped.contains("peaked at 0.0 dBFS") && stopped.contains("clip line") && stopped.contains("INPUT GAIN"), "{stopped}");
        for_a_person(&s.pulse_now().unwrap().ended.unwrap());
        assert!(!stopped.contains("level guard tripped"), "{stopped}");
        assert!(s.engine().status().audition.is_none(), "the notes are released");
    }

    /// A MIDI file on the panel the drone leaves free plays alongside it; one on a drone panel
    /// stops it and releases its notes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_midi_file_on_the_free_panel_plays_alongside_and_one_on_a_drone_panel_stops_it() {
        use ps3300_core::trajectory::{NoteSequence, TimedNote};
        let probe = rig("alongside-probe", vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig("alongside", drone.clone(), None);
        let s = &r.server;
        let key = drone[0].0;
        // What play_midi_file sends for a one-note file routed by groups to one panel.
        let melody = |panel: u8| NoteSequence {
            name: "melody".into(),
            notes: vec![TimedNote { start_ms: 0, hold_ms: 4000, note: 84, velocity: 100, panel: Some(panel) }],
            controls: vec![],
        };
        let v = json_of(
            &s.hold_beating_drone(params(json!({
                "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}], "target_hz": 1, "minutes": 1
            })))
            .await
            .unwrap(),
        );
        let id = v["job_id"].as_str().unwrap().to_string();
        let held = |s: &Ps3300McpServer| s.engine().status().audition.is_some();
        for _ in 0..100 {
            if held(s) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(held(s), "the drone holds its notes");
        s.engine().play_sequence(melody(2), 0).unwrap();
        assert_eq!(s.engine().playback_panels(), Some([false, false, true]));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(s.jobs().get(&id).unwrap()["state"], "running", "a file on RIGHT leaves the LEFT and CENTER drone running");
        assert!(held(s), "and its notes sounding");
        assert!(s.engine().status().midi_playback.is_some(), "while the file plays");
        s.engine().play_sequence(melody(1), 0).unwrap();
        let job = ended(s, &id).await;
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_default().to_string();
        assert!(stopped.contains("a MIDI file playback started on a panel the drone holds"), "{job:#}");
        assert!(!held(s), "the drone's notes are released");
        s.engine().stop_and_panic();
    }

    /// play_midi_file's patch counts with its notes: a file on the drone's free panel whose patch
    /// changes only that panel plays alongside, and the same file with a patch on a drone panel
    /// stops the drone, though no note or control of the file reaches that panel.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_midi_file_whose_patch_changes_a_drone_panel_stops_it() {
        use crate::server::PlayMidiFileParams;
        use ps3300_core::smf::{self, TrackOut};
        let probe = rig("patched-probe", vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig("patched", drone.clone(), None);
        let s = &r.server;
        let key = drone[0].0;
        let path = r.dir.join("melody.mid");
        let events = vec![(0, [0x90, 84, 100]), (4000, [0x80, 84, 0])];
        std::fs::write(&path, smf::write_format_1("melody", smf::tempo_us(120.0), &[TrackOut { name: "melody".into(), events }])).unwrap();
        // Track 1 (after the conductor) on RIGHT, with a patch on the panel named.
        let play = |patch: Value| -> Parameters<PlayMidiFileParams> {
            Parameters(serde_json::from_value(json!({"path": path, "groups": {"panel_3": [1]}, "patch": patch})).unwrap())
        };
        let v = json_of(
            &s.hold_beating_drone(params(json!({
                "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}], "target_hz": 1, "minutes": 1
            })))
            .await
            .unwrap(),
        );
        let id = v["job_id"].as_str().unwrap().to_string();
        let held = |s: &Ps3300McpServer| s.engine().status().audition.is_some();
        for _ in 0..100 {
            if held(s) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(held(s), "the drone holds its notes");
        json_of(&s.call_play_midi_file(play(json!({"panel_3": {"fine_cents": 20}}))).await.unwrap());
        assert_eq!(s.engine().playback_panels(), Some([false, false, true]), "a patch on RIGHT touches RIGHT only");
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(s.jobs().get(&id).unwrap()["state"], "running", "a patch on RIGHT leaves the drone running");
        assert!(held(s), "and its notes sounding");
        json_of(&s.call_play_midi_file(play(json!({"panel_2": {"fine_cents": 20}}))).await.unwrap());
        assert_eq!(s.engine().playback_panels(), Some([false, true, true]), "the patch's CENTER counts");
        let job = ended(s, &id).await;
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_default().to_string();
        assert!(stopped.contains("a MIDI file playback started on a panel the drone holds"), "{job:#}");
        assert!(!held(s), "the drone's notes are released");
        s.engine().stop_and_panic();
    }

    /// A rig whose drone holds LEFT and CENTER in unison, running, its notes held. Returns the
    /// rig and the job id.
    async fn held_unison(tag: &str) -> (Rig, String) {
        let probe = rig(&format!("{tag}-probe"), vec![], None);
        let drone = unison(&probe.server);
        drop(probe);
        let r = rig(tag, drone.clone(), None);
        let key = drone[0].0;
        let v = json_of(
            &r.server
                .hold_beating_drone(params(json!({
                    "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}], "target_hz": 1, "minutes": 1
                })))
                .await
                .unwrap(),
        );
        let id = v["job_id"].as_str().unwrap().to_string();
        for _ in 0..100 {
            if r.server.engine().status().audition.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(r.server.engine().status().audition.is_some(), "the drone holds its notes");
        (r, id)
    }

    /// The edit `name` with `args` stops the drone before it lands: its result names the stop, the
    /// job ends with the same reason, which names the tool, and the notes are released.
    async fn edit_stops_the_drone(s: &Ps3300McpServer, id: &str, name: &str, args: Value, says: &str) -> Value {
        let v = json_of(&s.call_edit_tool(name, args).await.unwrap());
        let stopped = v["stopped_drone"].as_str().unwrap_or_default().to_string();
        assert!(stopped.starts_with("hold_beating_drone stopped: ") && stopped.contains(says), "{name}: {v:#}");
        let job = ended(s, id).await;
        let reason = job["result"]["content"]["stopped"].as_str().unwrap_or_default().to_string();
        assert_eq!(reason, stopped, "{name}: the job gives the same reason: {job:#}");
        assert!(s.engine().status().audition.is_none(), "{name}: the drone's notes are released");
        v
    }

    /// apply_semantic_patch: fields that leave the held panels' pitch alone (CUTOFF on CENTER,
    /// FINE on the free RIGHT) leave the drone running; FINE on a held panel stops it before the
    /// edit lands, so the edit's FINE stays where it was put and goes out as a CC.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fine_edit_on_a_held_panel_stops_the_drone_and_an_unrelated_one_does_not() {
        let (r, id) = held_unison("edit-fine").await;
        let s = &r.server;
        let unrelated = json!({"patch_name": "Brighter", "patch": {"panel_2": {"cutoff": 0.7}, "panel_3": {"fine_cents": 10}}});
        let v = json_of(&s.call_edit_tool("apply_semantic_patch", unrelated).await.unwrap());
        assert!(v.get("stopped_drone").is_none(), "{v:#}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(s.jobs().get(&id).unwrap()["state"], "running", "an edit off the held pitch leaves the drone running");

        let fine = json!({"patch_name": "Detuned", "patch": {"panel_2": {"fine_cents": 20}}});
        edit_stops_the_drone(s, &id, "apply_semantic_patch", fine, "apply_semantic_patch set FINE on CENTER (a panel the drone holds)").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let live = s.engine().read(|st| st.semantic().panels[1].fine_cents);
        assert!((live - 20.0).abs() < 1.0, "the edit's FINE stayed: {live}");
        let sent = s.engine().cc_last_sent(CcTarget::Panel(1), SG_FINE).map(|(v, _)| v);
        assert_eq!(sent, Some(ps3300_core::codec::bipolar_to_cc(20.0, 100.0)), "the edit's FINE went out as a CC");
        s.engine().stop_and_panic();
    }

    /// set_microtuning on the free panel leaves the drone running; on a held panel it sets
    /// TEMPERAMENT there and stops the drone first.
    #[tokio::test(flavor = "multi_thread")]
    async fn set_microtuning_on_a_held_panel_stops_the_drone() {
        let (r, id) = held_unison("edit-temperament").await;
        let s = &r.server;
        let v = json_of(&s.call_edit_tool("set_microtuning", json!({"mode": "just_intonation", "panels": [3]})).await.unwrap());
        assert!(v.get("stopped_drone").is_none(), "{v:#}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(s.jobs().get(&id).unwrap()["state"], "running", "RIGHT is free");
        let args = json!({"mode": "just_intonation", "panels": [1]});
        edit_stops_the_drone(s, &id, "set_microtuning", args, "set_microtuning set TEMPERAMENT on LEFT").await;
        s.engine().stop_and_panic();
    }

    /// load_preset sets every panel's pitch, so it stops a drone whatever panels it holds.
    #[tokio::test(flavor = "multi_thread")]
    async fn load_preset_stops_the_drone() {
        let (r, id) = held_unison("edit-preset").await;
        let s = &r.server;
        let args = json!({"name": ps3300_core::factory::JUMP_BRASS_FILE});
        let v = edit_stops_the_drone(s, &id, "load_preset", args, "load_preset set FINE, COARSE, SCALE, TEMPERAMENT on LEFT and").await;
        assert!(v["loaded"].as_str().is_some(), "{v:#}");
        s.engine().stop_and_panic();
    }

    /// The way back to the person's sound sets every panel's pitch, so it stops the drone first. With
    /// no sound to go back to it is refused, and the drone plays on.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_way_back_stops_the_drone() {
        let (r, id) = held_unison("edit-restore").await;
        let s = &r.server;
        let refused = s.restore_tool(&[]).await.unwrap();
        assert!(refused.is_error == Some(true), "{}", text(&refused));
        assert_eq!(s.jobs().get(&id).unwrap()["state"], "running");
        let edit = json!({"patch_name": "Brighter", "patch": {"panel_2": {"cutoff": 0.7}}});
        let v = json_of(&s.call_edit_tool("apply_semantic_patch", edit).await.unwrap());
        assert!(v.get("stopped_drone").is_none(), "{v:#}");
        let v = json_of(&s.restore_tool(&[]).await.unwrap());
        assert!(v["stopped_drone"].as_str().unwrap_or_default().starts_with("hold_beating_drone stopped: undo_or_redo set FINE"), "{v:#}");
        assert_eq!(ended(s, &id).await["result"]["content"]["stopped"], v["stopped_drone"]);
        s.engine().stop_and_panic();
    }

    /// play_factory_gesture loads its preset before the trajectory starts, so it stops the drone
    /// itself, naming the tool, rather than the trajectory stopping it a tick after the preset.
    #[tokio::test(flavor = "multi_thread")]
    async fn play_factory_gesture_stops_the_drone_before_its_preset_lands() {
        let (r, id) = held_unison("edit-gesture").await;
        let s = &r.server;
        edit_stops_the_drone(s, &id, "play_factory_gesture", json!({}), "play_factory_gesture set FINE, COARSE, SCALE, TEMPERAMENT").await;
        s.engine().stop_and_panic();
    }

    /// The governor counts the whole hold: 15 minutes fit the 30 an hour allows, and then 20 more
    /// do not. Refusals play nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_governor_counts_the_whole_hold() {
        let r = rig("governor", vec![], None);
        let s = &r.server;
        let key = c3_key(s);
        let notes = json!([{"panel": 1, "key": key}, {"panel": 2, "key": key + 7}]);
        let dry = json_of(&s.hold_beating_drone(params(json!({"notes": notes, "target_hz": 1, "minutes": 15, "dry_run": true}))).await.unwrap());
        assert_eq!(dry["fits_governor"], true, "{dry:#}");
        assert_eq!((dry["coincidence"]["reference_partial"].as_u64(), dry["coincidence"]["trim_partial"].as_u64()), (Some(3), Some(2)), "a fifth: {dry:#}");
        assert!(s.jobs().list().is_empty() && s.engine().status().audition.is_none(), "a dry run plays nothing");
        let v = json_of(&s.hold_beating_drone(params(json!({"notes": notes, "target_hz": 1, "minutes": 15}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let until = Instant::now() + Duration::from_secs(5);
        while s.budget().sound_used_s < 900 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(s.budget().sound_used_s, 900, "the job charged its whole hold");
        let refused = s.hold_beating_drone(params(json!({"notes": notes, "target_hz": 1, "minutes": 20}))).await.unwrap();
        assert!(refused.is_error == Some(true) && text(&refused).contains("would sound for 1200 s"), "{}", text(&refused));
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        assert_eq!(ended(s, &id).await["state"], "cancelled");
        // The same session under a budget of 10 minutes an hour.
        let tight = s.clone().with_governor(Limits { sound: Duration::from_secs(600), ..Limits::default() });
        let refused = tight.hold_beating_drone(params(json!({"notes": notes, "target_hz": 1, "minutes": 15}))).await.unwrap();
        assert!(text(&refused).contains("longer than"), "{}", text(&refused));
    }

    /// A drone that ends before its notes start is charged nothing. Seen failing with the charge
    /// kept: 1 take and 1200 s were used by a drone whose input delivered nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drone_that_never_played_is_charged_nothing() {
        let r = rig("no-charge", vec![], None);
        let s = &r.server;
        let (silent, mut w) = HubInput::synthetic("silent desk", 0, SR);
        w.push(&[0.0; 64]);
        s.hub().insert(Role::Mic, silent);
        s.hub().agent_record_mic.set_from_window(true);
        let key = c3_key(s);
        let notes = json!([{"panel": 1, "key": key}, {"panel": 2, "key": key}]);
        let call = json!({"notes": notes, "target_hz": 1, "minutes": 20, "input_device": "silent desk"});
        let v = json_of(&s.hold_beating_drone(params(call)).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert!(job["result"]["content"].as_str().is_some_and(|w| w.contains("delivered no audio") && w.contains("Nothing was played")), "{job:#}");
        assert_eq!((s.budget().takes_used, s.budget().sound_used_s), (0, 0), "{job:#}");
    }

    #[test]
    fn a_plan_finds_the_pair_and_refuses_what_cannot_beat() {
        let sem = SemanticPatch::default();
        let k = (48.0 - measure::sounding_offset(&sem, Some(0))).round() as u8;
        let call = |v: Value| plan_drone(&serde_json::from_value(v).unwrap(), &sem, &[None; 3], [PotLaw::Curve; 3]);
        // A major third: partial 5 of the lower against 4 of the upper, 13.7 cents apart in ET.
        let third = call(json!({"notes": [{"panel": 1, "key": k}, {"panel": 3, "key": k + 4}], "target_hz": 2})).unwrap();
        assert_eq!((third.coincidence.reference_partial, third.coincidence.trim_partial, third.trim, third.against), (5, 4, 2, 0));
        assert!((third.coincidence.cents_apart - 13.69).abs() < 0.01, "{:?}", third.coincidence);
        // 120 BPM at two throbs a beat is 4 Hz.
        let tempo = call(json!({"notes": [{"panel": 2, "key": k}, {"panel": 1, "key": k + 12}], "tempo_bpm": 120, "throbs_per_beat": 2})).unwrap();
        assert_eq!((tempo.target_hz, tempo.trim, tempo.against, tempo.coincidence.trim_partial), (4.0, 0, 1, 1));
        // A third note's partial inside the band is named.
        let chord = call(json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}, {"panel": 3, "key": k + 12}], "target_hz": 1, "trim_panel": 2})).unwrap();
        assert!(chord.crowding.is_empty(), "{:?}", chord.crowding);
        let crowded = call(json!({"notes": [{"panel": 1, "key": k + 12}, {"panel": 2, "key": k + 12}, {"panel": 3, "key": k}], "target_hz": 1, "trim_panel": 2})).unwrap();
        assert_eq!(crowded.crowding.len(), 1, "partial 2 of the lower note: {:?}", crowded.crowding);
        let refusals = [
            (json!({"notes": [{"panel": 1, "key": k}], "target_hz": 1}), "give 2 or 3"),
            (json!({"notes": [{"panel": 1, "key": k}, {"panel": 1, "key": k + 7}], "target_hz": 1}), "holds two notes"),
            (json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k + 6}], "target_hz": 1, "max_partial": 4}), "do not beat"),
            (json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}], "target_hz": 9}), "outside the 0.2 to 8"),
            (json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}], "target_hz": 1, "tempo_bpm": 60}), "exactly one"),
            (json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}], "target_hz": 1, "minutes": 21}), "minutes 21"),
            (json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}], "target_hz": 0.3, "window_s": 4}), "must hold two"),
            (json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}], "target_hz": 1, "trim_panel": 3}), "plays none"),
            (json!({"notes": [{"panel": 1, "key": 96}, {"panel": 2, "key": 96}], "target_hz": 8, "side": "flat"}), ""),
        ];
        for (v, why) in refusals.iter().take(8) {
            let e = call(v.clone()).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        assert!(call(refusals[8].0.clone()).is_ok(), "8 Hz flat at C7 is within reach");
        let mut off = sem;
        off.mixer.ch2_on = false;
        let e = plan_drone(&serde_json::from_value(json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}], "target_hz": 1})).unwrap(), &off, &[None; 3], [PotLaw::Curve; 3]).unwrap_err();
        assert!(e.contains("off in the mixer"), "{e}");
        // 8 Hz against C3's 130.8 Hz needs 104 cents, past what FINE reaches.
        let e = call(json!({"notes": [{"panel": 1, "key": k}, {"panel": 2, "key": k}], "target_hz": 8})).unwrap_err();
        assert!(e.contains("beyond the"), "{e}");
    }

    /// The plan warns when the FINE grid cannot hold the rate within 1 BPM wherever the target
    /// falls: half a step past 1 BPM less 2.5 expected reading sds. The night of 2026-12-10 a
    /// unison at C3 (130.8 Hz) and 120 BPM failed with its target halfway between two 10-bit FINE
    /// points 0.98 BPM apart (sd 0.26 to 0.31 BPM), and the same at C2 (65.4 Hz, a step of 0.40 to
    /// 0.47 BPM, sd 0.12 to 0.15) held 209 of 209 readings within 1 BPM. Seen failing with no
    /// hold_check in the plan.
    #[test]
    fn the_plan_warns_when_half_a_fine_step_leaves_no_room_for_the_noise() {
        let sem = SemanticPatch::default();
        let c3 = (48.0 - measure::sounding_offset(&sem, Some(0))).round() as u8;
        let plan = |key: u8, resolution: &str| {
            let v = json!({"notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}], "tempo_bpm": 120, "resolution": resolution});
            plan_drone(&serde_json::from_value(v).unwrap(), &sem, &[None; 3], [PotLaw::Curve; 3]).unwrap().json()
        };
        let high = plan(c3, "ten_bit");
        let check = &high["hold_check"];
        let (step, sd) = (check["step_bpm"].as_f64().unwrap_or(0.0), check["expected_reading_sd_bpm"].as_f64().unwrap_or(0.0));
        assert!((0.85..0.95).contains(&step), "C3: a 10-bit step of about 0.9 BPM: {high:#}");
        assert!((0.24..0.30).contains(&sd), "C3: the night's readings sd 0.26 to 0.31: {high:#}");
        assert_eq!(check["holds"], false, "{high:#}");
        assert!(high["warnings"].as_array().is_some_and(|w| w.iter().any(|x| x.as_str().unwrap_or("").contains("half a FINE step"))), "{high:#}");

        let low = plan(c3 - 12, "ten_bit");
        let (step, sd) = (low["hold_check"]["step_bpm"].as_f64().unwrap_or(0.0), low["hold_check"]["expected_reading_sd_bpm"].as_f64().unwrap_or(0.0));
        assert!((0.40..0.47).contains(&step) && (0.12..0.15).contains(&sd), "C2: {low:#}");
        assert_eq!(low["hold_check"]["holds"], true, "{low:#}");
        assert!(low.get("warnings").is_none(), "{low:#}");

        let cc = plan(c3 - 12, "cc");
        assert_eq!(cc["hold_check"]["holds"], false, "by CC a FINE step is 1.57 cents: {cc:#}");
    }
}

#[cfg(test)]
mod silent_plan_tests {
    use super::*;

    #[test]
    fn calibrated_prediction_uses_absolute_partials_and_preserves_servo_start() {
        // A4 against A3 at 4-foot footage. Both coincident partials are 440 Hz.
        let mut patch = SemanticPatch::default();
        for p in &mut patch.panels {
            p.scale = ps3300_core::OctaveFootage::Ft4;
            p.coarse_semitones = 0.0;
            p.fine_cents = 0.0;
            p.temperament_cents = [0.0; 12];
        }
        let notes = [DroneNote { panel: 1, key: 69 }, DroneNote { panel: 2, key: 57 }];
        for (left, right, side, resolution) in [
            (24.0, 24.0, Side::Sharp, FineResolution::TenBit),
            (-7.0, 12.0, Side::Flat, FineResolution::Cc),
            (-60.0, 55.0, Side::Sharp, FineResolution::TenBit),
            (60.0, -55.0, Side::Flat, FineResolution::TenBit),
        ] {
            let cal = |fine: f64| Some(TuningCorrection { fine_cents: fine as f32, ..Default::default() });
            let snapshot = DroneSnapshot {
                patch, mode: MidiMode { per_panel: true, read_from_synth: true },
                corrections: [cal(left), cal(right), None], laws: [PotLaw::Curve; 3],
            };
            let request = DroneRequest { notes: &notes, target_hz: Some(2.0), side: Some(side), resolution: Some(resolution), ..Default::default() };
            let plan = snapshot.plan(&request).unwrap();
            let desired: f64 = if side == Side::Sharp { 442.0 } else { 438.0 };
            let start = (1200.0 * (desired / 440.0).log2() + right - left).clamp(-95.0, 95.0);
            assert!((plan.start_fine - start).abs() < 1e-9);
            assert_eq!(plan.json()["estimator"]["center_hz"], 440.0);
            let reference = 440.0 * 2f64.powf(-left / 1200.0);
            let trim = 2.0 * 220.0 * 2f64.powf((resolution.quantize(start) - right) / 1200.0);
            assert!((plan.predicted_reference_hz() - reference).abs() < 1e-9);
            assert!((plan.predicted_hz() - (trim - reference).abs()).abs() < 1e-9);
        }
    }

    #[test]
    fn snapshot_matches_drone_dry_run_calculation() {
        let mut snapshot = DroneSnapshot {
            patch: SemanticPatch::default(),
            mode: MidiMode { per_panel: true, read_from_synth: false },
            corrections: [None; 3],
            laws: [PotLaw::Curve; 3],
        };
        for key in [47, 48, 96, 97] {
            let notes = [DroneNote { panel: 1, key }, DroneNote { panel: 2, key }];
            let request = DroneRequest {
                notes: &notes,
                tempo_bpm: Some(120.0),
                throbs_per_beat: Some(1.0),
                ..Default::default()
            };
            let mcp: HoldBeatingDroneParams = serde_json::from_value(json!({
                "notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}],
                "tempo_bpm": 120, "throbs_per_beat": 1, "dry_run": true
            })).unwrap();
            let original = snapshot.plan(&mcp.request());
            let typed = snapshot.plan(&request);
            assert_eq!(typed.as_ref().map(DronePlan::json), original.as_ref().map(DronePlan::json));
            if matches!(key, 47 | 97) {
                assert!(typed.unwrap_err().contains("48 to 96"));
            } else {
                let plan = typed.unwrap();
                assert_eq!(plan.target_hz, 2.0);
                assert_eq!(plan.start_from, "knobs");
                assert_eq!(plan.window_s, 4.0);
                assert!(plan.headroom_cents() > 0.0);
                assert!((plan.predicted_hz() - beats::beat_hz(plan.partial_hz(), plan.resolution.quantize(plan.start_fine))).abs() < 1e-10);
            }
        }
        let mut p = DroneRequest {
            notes: &[DroneNote { panel: 1, key: 60 }, DroneNote { panel: 2, key: 60 }, DroneNote { panel: 3, key: 48 }],
            target_hz: Some(1.0),
            ..Default::default()
        };
        assert!(!snapshot.plan(&p).unwrap().crowding.is_empty());
        p.notes = &[DroneNote { panel: 1, key: 60 }; 2];
        assert!(snapshot.plan(&p).unwrap_err().contains("holds two"));
        snapshot.mode.per_panel = false;
        assert_eq!(snapshot.plan(&p).unwrap_err(), snapshot.mode.require_per_panel().unwrap_err());
    }
}
