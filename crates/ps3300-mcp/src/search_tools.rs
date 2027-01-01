//! The search tools: search_patch starts a closed-loop search as a job, and search_propose feeds an
//! agent search its next batch. They sit on their own router (`search_router`), joined to the main
//! one in `server.rs`. The search itself is `crate::search`; here are the two objectives that play
//! and record the synth (the scores of the compare_to_reference and compare_gesture fields: measure
//! with a reference, and compare_gesture) and the job around them.
//!
//! Every take of a search goes through `admit` on the job's clone, so it needs the lease and is
//! charged to the governor like any other take, and names itself on the window's strip as the
//! tool whose comparison it runs (measure or compare_gesture), which the window reads as
//! MEASURING. The search is one undo step: the job records an undo point before the first
//! candidate, sets each candidate without one, and leaves the best patch in place at the end.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ps3300_audio::guard::StopOutcome;
use ps3300_audio::{NoteAnalysis, wav};
use ps3300_core::save_jail::SaveJail;
use ps3300_core::semantic::{PartialSemanticPatch, SemanticPatch};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::clock::unix_ms;
use crate::jobs::JobFuture;
use crate::measure::{self, Clip, GestureOptions, GesturePlay, PlannedNote, PlaybackWatch, ReferenceSpan, TakeOptions};
use crate::search::{
    self, AgentStrategy, Audio, CoordinateDescent, Limits, Measurement, Measuring, Objective, Param, Proposal, Screen, Search, Space,
    Strategy, WallClock,
};
use crate::server::{CompareGestureParams, CompareToReferenceParams, MAX_GESTURE_MS, Ps3300McpServer, Use, fail, ok, take_sound};

/// How long an agent search waits for its next batch before it ends.
pub const AGENT_IDLE: Duration = Duration::from_secs(120);
/// Wall time a take uses beyond its sound: the recorder's 250 ms pre-roll and 150 ms tail in
/// `measure.rs`, rounded up for the analysis.
const TAKE_OVERHEAD: Duration = Duration::from_millis(600);
/// Most takes one candidate can cost: a scheduled re-measure, its take, the incumbent before the
/// confirming take, the confirming take, and the fresh take of a new incumbent.
const TAKES_PER_CANDIDATE: u32 = 5;

/// A running agent search: who started it and where its batches go.
pub(crate) struct SearchHandle {
    owner_id: u64,
    owner: String,
    tx: mpsc::Sender<Proposal>,
    take: Duration,
}

pub(crate) type Searches = Arc<Mutex<HashMap<String, SearchHandle>>>;

/// The running agent searches, the ended ones dropped. The one place the map is locked: a
/// poisoned lock is recovered and the log says so once.
fn open_searches(searches: &Searches) -> std::sync::MutexGuard<'_, HashMap<String, SearchHandle>> {
    let mut map = crate::poison::lock(searches, "agent searches");
    map.retain(|_, h| !h.tx.is_closed());
    map
}

// ---------------------------------------------------------------------------
// Parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchKnob {
    /// The knob as scope.field: "panel_1.cutoff", "all_panels.reso_1", "mixer.ch2_volume". Continuous knobs only:
    /// switches and selectors stay out (set them first with apply_semantic_patch), and so do fine_cents,
    /// coarse_semitones and temperament_cents, which move the pitch the comparison expects. An all_panels knob sets
    /// the three panels to one value: where they differ it is refused unless start or start_physical is given.
    pub field: String,
    /// [low, high] in knob units, inside the knob's travel (0 to 1; -1 to 1 for the balance knobs). Both ends are
    /// moved inward onto the 7-bit grid. Default the whole travel.
    #[serde(default)]
    pub range: Option<[f64; 2]>,
    /// Where the search starts this knob, in knob units inside range. Default the live patch's value (for an
    /// all_panels knob the value the three panels share; where they differ, give start or start_physical).
    #[serde(default)]
    pub start: Option<f64>,
    /// Where it starts, in the unit of the knob's measured curve, turned into the knob through that curve: cutoff
    /// and reso_1 to reso_3 in Hz, em_attack, em_decay and em_release in ms, mg1_freq and mg2_freq in Hz,
    /// sg_mod_mg1 in +/- cents. These are the curves apply_semantic_patch and play_trajectory use for the same
    /// fields. The cutoff follows the key, so cutoff in Hz is read on the key the search plays (the gesture's note,
    /// or the first reference note, folded into 48 to 96), the key apply_semantic_patch reads it on when its
    /// physical.key names that key; with reference notes on several keys the others hear the same knob as another
    /// Hz. Give start or start_physical, not both.
    #[serde(default)]
    pub start_physical: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchStrategyName {
    /// One knob at a time from the start, a step either way, the step halving down to one 7-bit step.
    CoordinateDescent,
    /// Every knob at once over a two-level design around the incumbent (the full 2^k for 1 to 4 knobs, 16 runs
    /// for 5 to 8), then steps along the knobs' effects; one knob at a time once the takes left cannot hold a design.
    Screen,
    /// You propose batches of candidates with search_propose; the server measures and scores them.
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GestureScore {
    /// RMS level difference over the compared frames, dB (compare_gesture's level_rms_db).
    LevelRmsDb,
    /// RMS pitch difference over the frames voiced on both sides, cents (pitch_rms_semitones times 100).
    PitchRmsCents,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchPatchParams {
    /// Score each take as measure with a reference does, with the same arguments (reference_wav, notes with
    /// ref_start_s and ref_end_s, gap_ms, panel, input_device ...). The score is the mean of harmonic_err_db's cells
    /// from the unrounded levels, over the cells (note, and h2 to h8 or an octave band above h8) any scored take of
    /// the seed scored, the same cells every take, in dB; lower is better. save_wav is refused. Give this or
    /// compare_gesture.
    #[serde(default)]
    pub compare_to_reference: Option<CompareToReferenceParams>,
    /// Score each take as compare_gesture does, with note (one held key) and a span of the reference. A
    /// trajectory is refused: it rewrites the searched knobs every 10 ms. save_wav is refused. Give this or
    /// compare_to_reference.
    #[serde(default)]
    pub compare_gesture: Option<CompareGestureParams>,
    /// With compare_gesture: level_rms_db (default) or pitch_rms_cents.
    #[serde(default)]
    pub gesture_score: Option<GestureScore>,
    /// The knobs to search, 1 to 8.
    pub params: Vec<SearchKnob>,
    /// coordinate_descent (default), screen or agent. screen moves every knob at once over a two-level design (the
    /// full 2^k runs for 1 to 4 knobs, 16 for 5 to 8, each a candidate under the same noise rule) and then steps along
    /// the knobs' effects, so knobs that pay off only together move together; it goes on one knob at a time once the takes
    /// left cannot hold a design and one run settled (the runs and 5), and its result's strategy then says so.
    #[serde(default)]
    pub strategy: Option<SearchStrategyName>,
    /// Most takes, the seed's and the re-measures included, 9 to 120: at least the seed's 4 scored takes and the 5 one
    /// candidate needs to settle. Default 60. The governor's budget (by default 60 takes in any 10 minutes and 30
    /// minutes of sound in any hour, shared by every session) caps a search near 60 whatever this says. A candidate starts only when the takes
    /// left under this and under both of the governor's budgets cover it to a settled best (5; 6 with a re-measure
    /// due, 7 once a candidate has replaced the seed, which is then taken at each re-measure too), so the search may
    /// end up to that many takes short of the limit.
    #[serde(default)]
    pub max_takes: Option<u32>,
    /// Most minutes, waiting for an assistant included, up to 10. Default 10.
    #[serde(default)]
    pub max_minutes: Option<f64>,
    /// Takes between two takes of the incumbent, 10 to 20. Default 12.
    #[serde(default)]
    pub remeasure_every: Option<u32>,
    /// A short name for the undo label and the log file. Default "search".
    #[serde(default)]
    pub name: Option<String>,
    /// Minutes since the synth was powered on, when known, 0 to 100000: the synth drifts as it warms up. Kept on the
    /// trial log's first line and on every take's line, advanced by the search's own time to that take.
    #[serde(default)]
    pub minutes_since_power_on: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchProposeParams {
    /// The job id search_patch returned for a search started with strategy agent.
    pub job_id: String,
    /// 1 to 8 candidates, each a map from knob name (as given in search_patch's params) to a knob value inside its
    /// range, e.g. [{"panel_1.cutoff": 0.42}, {"panel_1.cutoff": 0.5, "panel_1.reso_1": 0.61}]. Knobs left out keep
    /// the incumbent's value. Values are moved onto the 7-bit grid; one outside its range refuses the batch.
    #[serde(default)]
    pub candidates: Vec<BTreeMap<String, f64>>,
    /// true ends the search after this batch, or at once with no candidates. Default false.
    #[serde(default)]
    pub finish: Option<bool>,
}

// ---------------------------------------------------------------------------
// Objectives
// ---------------------------------------------------------------------------

const STOPPED: &str = "the search stopped: a panic since it started (cancel_job, STOP, or the person at the workstation took control)";

/// The job name a search's takes run under the measurement guard as.
const TAKE_JOB: &str = "search_patch take";

/// The watch a search's takes run under, shared by its objective and `run_search`, so both read
/// one panic count and one playback epoch. It starts again after a take the measurement guard
/// stopped at the clip level (`skip_clipped`): that PANIC was the guard's own, for that
/// candidate, and the search goes on. Any other panic ends the search.
#[derive(Clone)]
struct SearchWatch(Arc<Mutex<PlaybackWatch>>);

impl SearchWatch {
    fn new(watch: PlaybackWatch) -> Self {
        Self(Arc::new(Mutex::new(watch)))
    }

    /// The watch as it stands.
    fn now(&self) -> PlaybackWatch {
        *crate::poison::lock(&self.0, "search watch")
    }

    /// Watch from now when the guard's own PANIC is the one change since the take began: the
    /// panic count is `panics` and the playback epoch `epoch`, each one past where the take began,
    /// since a PANIC moves both. A trajectory or MIDI file that started under the take moved the
    /// epoch as well, and a second panic the count; either ends the search, as it does between
    /// takes. True when it started again.
    fn restart_at(&self, engine: &ps3300_midi::Engine, panics: u64, epoch: u64) -> bool {
        // The new watch reads both itself. The epoch is read again after it, and only grows, so
        // when that read is `epoch` the watch's own is too (the guard's PANIC had moved it there);
        // a panic or a playback after the watch's reads is a change the next take sees.
        let fresh = PlaybackWatch::start(engine);
        if fresh.panics() != panics || engine.playback_epoch() != epoch {
            return false;
        }
        *crate::poison::lock(&self.0, "search watch") = fresh;
        true
    }
}

/// A take that failed because the measurement guard stopped it at the clip level is skipped: the
/// candidate gets no score, the skip is logged, and the watch starts again past the guard's PANIC.
/// That needs the guard's stop to be this take's, for a level and not a blind input, with its
/// PANIC confirmed, and that PANIC to be the only change since the take began (`panics` and
/// `epoch`, read as it began): another panic (cancel_job, STOP, the window taking control), or a
/// trajectory or MIDI file started under the take, and the search stops. `None` otherwise: the
/// search stops.
async fn skip_clipped(server: &Ps3300McpServer, watch: &SearchWatch, panics: u64, epoch: u64, take_started_ms: u64) -> Option<Measurement> {
    let engine = server.engine().clone();
    let trip = server.guard_stop(TAKE_JOB, take_started_ms).await?;
    let stops = if trip.blind.is_some() {
        Some("its input went blind, so nothing heard the take")
    } else if trip.panic == StopOutcome::NoSynth {
        Some("no synth port was open for All Notes Off")
    } else if trip.panic != StopOutcome::Sent {
        Some("its PANIC was not confirmed")
    } else if !watch.restart_at(&engine, panics + 1, epoch + 1) || !ps3300_midi::operation::Operation::resume_after_own_stop(&engine, panics) {
        Some("another panic, or a trajectory or MIDI file, came during the take")
    } else {
        None
    };
    if let Some(why) = stops {
        tracing::warn!("search_patch: the measurement guard stopped a take and the search stops: {why}. {}", trip.message());
        return None;
    }
    tracing::warn!("search_patch: a candidate's take was stopped at the clip level and skipped; the search goes on: {}", trip.message());
    let detail = json!({
        "error": format!("skipped: {} The candidate is not scored and the search goes on.", trip.message()),
        "level_guard": trip,
    });
    Some(Measurement { score: None, detail, ..Default::default() })
}

/// Set `patch` on the live sound without an undo entry, as a trajectory tick does.
pub(crate) fn set_candidate(server: &Ps3300McpServer, patch: &PartialSemanticPatch) -> Vec<String> {
    server.edit(|s| {
        let sem: SemanticPatch = s.semantic().applied(patch);
        s.set_sound_live(&sem)
    })
}

/// Wait until the synth input has fallen quiet before a take (`session_tools::wait_for_quiet`, as
/// a replay's take and each explore_region point wait), so the last take's release tail is not
/// read as the input's noise in the preflight or as part of this candidate's sound. `None` before
/// the input is open: nothing of this search has sounded yet.
async fn quiet_before_take(server: &Ps3300McpServer, panics: u64, device: Option<&str>, channel: u16) -> Result<Option<Value>, String> {
    match server.hub().find(device, channel) {
        Some(input) => crate::session_tools::wait_for_quiet(server, panics, &input).await.map(Some).map_err(|why| format!("the search stopped: {why}")),
        None => Ok(None),
    }
}

/// The compare_to_reference field's score of a take: harmonic_err_db over every usable note's scored cells.
struct ReferenceObjective {
    server: Ps3300McpServer,
    reference: Vec<NoteAnalysis>,
    notes: Vec<(u8, u64)>,
    gap_ms: u64,
    panel: Option<u8>,
    offset: f32,
    device: Option<String>,
    channel: u16,
    /// A panic, or a trajectory or MIDI file starting under the search, stops it.
    watch: SearchWatch,
    sound: Duration,
    /// The floor under the search's noise, from the noise the takes so far read.
    floor: NoiseFloor,
}

impl ReferenceObjective {
    fn measure_take<'a>(&'a mut self, patch: &'a PartialSemanticPatch) -> Measuring<'a> {
        Box::pin(async move {
            let engine = self.server.engine().clone();
            let watch = self.watch.now();
            let panics = watch.panics();
            // Read before `taken_over`: once it finds no playback since the watch began, this is
            // the watch's own epoch, the one a clipped take's skip counts from.
            let epoch = engine.playback_epoch();
            if engine.panic_count() != panics {
                return Err(STOPPED.into());
            }
            if let Some(why) = watch.taken_over(&engine) {
                return Err(format!("the search stopped: {why}"));
            }
            let _admitted = self.server.admit(Use::Record(self.sound)).map_err(|e| format!("the search stopped: {e}"))?;
            self.server.mark("measure");
            self.server.still_plays(patch).map_err(|why| format!("the search stopped: {why}"))?;
            let saver = set_candidate(&self.server, patch);
            let quiet = quiet_before_take(&self.server, panics, self.device.as_deref(), self.channel).await?;
            let notes = self.notes.iter().map(|&(key, hold_ms)| PlannedNote { key, hold_ms, expect_cents: 0.0, with_keys: Vec::new() }).collect();
            let opts = TakeOptions {
                gap_ms: self.gap_ms,
                panel: self.panel,
                offset_semitones: Some(self.offset),
                device: self.device.clone(),
                channel: self.channel,
                save_wav: None,
            };
            let taken = measure::run_since(engine.clone(), self.server.hub().clone(), notes, opts, panics);
            let take_started_ms = unix_ms();
            let take = match self.server.guarded_take_on(TAKE_JOB, self.device.as_deref(), self.channel, taken).await.0 {
                Ok(t) => t,
                Err(e) if engine.panic_count() != panics => match skip_clipped(&self.server, &self.watch, panics, epoch, take_started_ms).await {
                    Some(skipped) => return Ok(skipped),
                    None => return Err(format!("the search stopped: {e}")),
                },
                Err(e) => return Ok(Measurement { score: None, detail: json!({ "error": e }), ..Default::default() }),
            };
            // A playback that started during the take rewrote the knobs under it: not a take.
            if let Some(why) = self.watch.now().taken_over(&engine) {
                return Err(format!("the search stopped and its last take was not scored: {why}"));
            }
            self.server.still_plays(patch).map_err(|why| format!("the search stopped and its last take was not scored: {why}"))?;
            let analysed: Vec<NoteAnalysis> = take.notes.iter().map(|(_, s)| s.clone()).collect();
            let (score, parts, scored_bands) = reference_parts(&self.reference, &analysed);
            let usable = self.reference.iter().zip(&analysed).filter(|(r, s)| r.is_ok() && s.is_ok()).count();
            let floor = self.floor.observe(&self.reference, &analysed);
            let mut detail = json!({
                "usable_notes": usable,
                "scored_harmonics": parts.iter().filter(|p| p.scored).count() - scored_bands,
                "scored_bands": scored_bands,
                "take_level_dbfs": self.reference.iter().zip(&analysed).find(|(r, s)| r.is_ok() && s.is_ok()).and_then(|(_, s)| s.level_dbfs),
                "floor_db": floor.map(|f| (f * 1e4).round() / 1e4),
            });
            if score.is_none() {
                detail["error"] = json!("no note was usable on both sides with a scored harmonic");
            }
            if !saver.is_empty() {
                detail["speaker_saver"] = json!(saver);
            }
            if let Some(q) = quiet {
                detail["quiet_before_take"] = q;
            }
            Ok(Measurement { score, detail, audio: Some(Audio { samples: take.samples, sample_rate: take.sample_rate }), parts })
        })
    }
}

/// The floor under a reference search's noise, in place of the 0.1 dB measure with a reference rounds
/// its cells to (the search's score reads the unrounded levels, `exact_cells`, so that step is not
/// one it has): `NOISE_SDS` times the spread from take to take that the takes' own noise predicts
/// for their score (`take_score_sd`), pooled over the takes so far as a root mean square, as the
/// measured sd is pooled. The noise is `NOISE_SDS` times the measured pooled sd; this holds it at
/// least at what the noise each take read predicts, so takes that happen to agree, or equal
/// repeats, cannot make a gain under that a win. Every take that scores a cell over a finite
/// spectral floor sets it above 0, since h1 enters every cell. Each part `take_score_sd` leaves
/// out makes it lower than the take's real spread, so it stays a floor: it does not hide a gain
/// the measured spread would show.
#[derive(Debug, Default, Clone, Copy)]
struct NoiseFloor {
    /// Sum of each take's predicted variance, dB squared.
    variance: f64,
    takes: usize,
}

impl NoiseFloor {
    /// Add one take; returns the floor that take alone sets, dB.
    fn observe(&mut self, reference: &[NoteAnalysis], take: &[NoteAnalysis]) -> Option<f64> {
        let sd = take_score_sd(reference, take)?;
        self.variance += sd * sd;
        self.takes += 1;
        Some(search::NOISE_SDS * sd)
    }

    fn value(&self) -> f64 {
        if self.takes == 0 { 0.0 } else { search::NOISE_SDS * (self.variance / self.takes as f64).sqrt() }
    }
}

/// A cell whose partial reads at least this far over the take's spectral floor, dB, enters
/// `take_score_sd` with its own spread. Over synthesized takes of a 220 Hz tone in white noise (a
/// scratch run on 2026-12-13, 40 takes a point), the measured spread of a harmonic from take to
/// take was 0.87 to 1.06 of `frame_spread_db` over the frames that do not overlap from 9.8 to 29
/// dB over the floor, at holds of 0.4 and 1 s; at 6.1 dB the rule read 1.33 times the measured
/// spread, too high for a floor. `the_floor_predicts_the_spread_of_its_takes` keeps one
/// point of it: 20 takes at 13 dB, the score's measured spread 0.98 of the floor's.
const SPREAD_FROM_DB: f64 = 10.0;

/// The rms of what noise at a take's spectral floor does to one frame's reading of a partial
/// `height_db` over that floor, dB: the noise at a random phase against the partial, in its
/// small-noise form, (20 / ln 10) r / sqrt(2) with r = 10^(-height/20). The height is read
/// against the analysis's floor (a 20th percentile between the harmonics), not the noise's own
/// level; `SPREAD_FROM_DB` gives how the result compared with measured spread.
fn frame_spread_db(height_db: f64) -> f64 {
    20.0 / std::f64::consts::LN_10 / std::f64::consts::SQRT_2 * 10f64.powf(-height_db / 20.0)
}

/// The frames of a note's held stretch that do not overlap: (held_frames - 1) HOP_S / frame_s + 1.
/// Its readings are medians over frames hopped 10 ms apart under an 85 ms window (longer for a
/// low note), so neighbours share most of their samples and only frames a window apart see
/// independent noise; the median's spread from take to take is a frame's over the square root of
/// these, the count the synthesized takes bore out.
fn independent_frames(a: &NoteAnalysis) -> f64 {
    let hop = f64::from(ps3300_audio::analysis::HOP_S);
    let frame = f64::from(a.frame_s);
    if frame > 0.0 { (a.held_frames.saturating_sub(1) as f64 * hop / frame + 1.0).max(1.0) } else { 1.0 }
}

/// The spread from take to take that a take's own noise predicts for its score, dB: the score is
/// the mean of the cells its rule scores, pooled over notes, each the synth's partial against h1.
/// A harmonic cell `SPREAD_FROM_DB` or more over the note's spectral floor adds its own spread
/// (`frame_spread_db` over `independent_frames`); h1's spread, at its height over the same floor
/// (minus the floor, h1 sitting at 0 dB), enters every scored cell of its note alike. Left out,
/// each lowering it: a cell under `SPREAD_FROM_DB`, where the rule reads too high or the partial
/// is floor-bound, and the octave bands above h8, which sum many bins: their spread measured 0.06
/// to 0.09 of the rule's (the scratch run, and `the_floor_predicts_the_spread_of_its_takes`). The
/// reference's noise is the same in every take and moves no take against another. None when the
/// take scores no cell.
fn take_score_sd(reference: &[NoteAnalysis], take: &[NoteAnalysis]) -> Option<f64> {
    let (mut cells, mut variance) = (0usize, 0.0f64);
    for (r, s) in reference.iter().zip(take) {
        let scored: Vec<(usize, ps3300_audio::ExactCell)> =
            ps3300_audio::exact_cells(r, s).into_iter().enumerate().filter(|(_, c)| c.scored).collect();
        if scored.is_empty() {
            continue;
        }
        let frames = independent_frames(s);
        let spread = |height: f64| frame_spread_db(height).powi(2) / frames;
        let floor = s.noise_floor_exact_db.map(f64::from).filter(|f| f.is_finite());
        cells += scored.len();
        if let Some(f) = floor {
            variance += (scored.len() as f64).powi(2) * spread(-f);
        }
        for (k, c) in &scored {
            if let (false, Some(level), Some(f)) = (c.band, s.harmonics_exact_db.get(*k).copied().flatten(), floor)
                && f64::from(level) - f >= SPREAD_FROM_DB
            {
                variance += spread(f64::from(level) - f);
            }
        }
    }
    (cells > 0).then(|| variance.sqrt() / cells as f64)
}

/// compare_gesture reports level_rms_db to 0.1 dB and pitch_rms_semitones to 0.01 semitone
/// (`ps3300_audio::gesture`), 1 cent.
const GESTURE_LEVEL_STEP_DB: f64 = 0.1;
const GESTURE_PITCH_STEP_CENTS: f64 = 1.0;

/// A take's parts, every note's h2 to h8 and octave bands above h8 (`ps3300_audio::analysis::BANDS`)
/// in note order from the unrounded levels; its own score, the mean of the parts
/// measure with a reference scores; and how many of those scored parts are bands.
fn reference_parts(reference: &[NoteAnalysis], take: &[NoteAnalysis]) -> (Option<f64>, Vec<search::Part>, usize) {
    let cells: Vec<ps3300_audio::ExactCell> = reference.iter().zip(take).flat_map(|(r, s)| ps3300_audio::exact_cells(r, s)).collect();
    let parts: Vec<search::Part> = cells.iter().map(|c| search::Part { scored: c.scored, value: c.value.map(f64::from) }).collect();
    let own: Vec<f64> = parts.iter().filter(|p| p.scored).filter_map(|p| p.value).collect();
    let score = (!own.is_empty()).then(|| own.iter().sum::<f64>() / own.len() as f64);
    (score, parts, cells.iter().filter(|c| c.scored && c.band).count())
}

/// The compare_gesture score of one held key: level_rms_db or pitch RMS in cents.
struct GestureObjective {
    server: Ps3300McpServer,
    reference: Arc<Vec<f32>>,
    reference_sr: u32,
    band: (f32, f32),
    key: u8,
    hold_ms: u64,
    panel: Option<u8>,
    tail_ms: u64,
    device: Option<String>,
    channel: u16,
    /// A panic, or a trajectory or MIDI file starting under the search, stops it.
    watch: SearchWatch,
    sound: Duration,
    metric: GestureScore,
}

impl GestureObjective {
    fn measure_take<'a>(&'a mut self, patch: &'a PartialSemanticPatch) -> Measuring<'a> {
        Box::pin(async move {
            let engine = self.server.engine().clone();
            let watch = self.watch.now();
            let panics = watch.panics();
            // Read before `taken_over`, as `ReferenceObjective::measure_take` reads it.
            let epoch = engine.playback_epoch();
            if engine.panic_count() != panics {
                return Err(STOPPED.into());
            }
            if let Some(why) = watch.taken_over(&engine) {
                return Err(format!("the search stopped: {why}"));
            }
            let _admitted = self.server.admit(Use::Record(self.sound)).map_err(|e| format!("the search stopped: {e}"))?;
            self.server.mark("compare_gesture");
            self.server.still_plays(patch).map_err(|why| format!("the search stopped: {why}"))?;
            let saver = set_candidate(&self.server, patch);
            let quiet = quiet_before_take(&self.server, panics, self.device.as_deref(), self.channel).await?;
            let play = GesturePlay::Note { key: self.key, hold_ms: self.hold_ms, panel: self.panel };
            let opts =
                GestureOptions { tail_ms: self.tail_ms, device: self.device.clone(), channel: self.channel, save_wav: None, on_start: None };
            let taken = measure::run_gesture(engine.clone(), self.server.hub().clone(), play, opts);
            let take_started_ms = unix_ms();
            let take = match self.server.guarded_take_on(TAKE_JOB, self.device.as_deref(), self.channel, taken).await.0 {
                Ok(t) => t,
                Err(e) if engine.panic_count() != panics => match skip_clipped(&self.server, &self.watch, panics, epoch, take_started_ms).await {
                    Some(skipped) => return Ok(skipped),
                    None => return Err(format!("the search stopped: {e}")),
                },
                Err(e) => return Ok(Measurement { score: None, detail: json!({ "error": e }), ..Default::default() }),
            };
            // A playback that started during the take rewrote the knobs under it: not a take.
            if let Some(why) = self.watch.now().taken_over(&engine) {
                return Err(format!("the search stopped and its last take was not scored: {why}"));
            }
            self.server.still_plays(patch).map_err(|why| format!("the search stopped and its last take was not scored: {why}"))?;
            let (reference, sr, band) = (self.reference.clone(), self.reference_sr, self.band);
            let span = reference.len() as f32 / sr as f32;
            let analysed = crate::jobs::blocking(move || {
                let r = Clip { samples: &reference, sample_rate: sr, from_s: 0.0, to_s: span };
                let t = Clip { samples: &take.samples, sample_rate: take.sample_rate, from_s: (take.start_s - 0.05).max(0.0), to_s: take.end_s };
                (measure::analyze_gesture(&r, &t, Some(band)), take)
            })
            .await
            .map_err(|e| format!("the search stopped: gesture analysis failed: {e}"))?;
            let (comparison, take) = analysed;
            let c = match comparison {
                Ok(c) => c,
                Err(e) => return Ok(Measurement { score: None, detail: json!({ "error": e }), ..Default::default() }),
            };
            let pitch_cents = c.pitch_rms_semitones.map(|s| f64::from(s) * 100.0);
            let score = match self.metric {
                GestureScore::LevelRmsDb => c.level_rms_db.map(f64::from),
                GestureScore::PitchRmsCents => pitch_cents,
            };
            let mut detail = json!({
                "level_rms_db": c.level_rms_db,
                "band_level_rms_db": c.band_level_rms_db,
                "level_bands_hz": c.level_bands_hz,
                "pitch_rms_cents": pitch_cents,
                "voicing_mismatch_pct": c.voicing_mismatch_pct,
                "take_peak_dbfs": c.take_peak_dbfs,
            });
            if !saver.is_empty() {
                detail["speaker_saver"] = json!(saver);
            }
            if let Some(q) = quiet {
                detail["quiet_before_take"] = q;
            }
            Ok(Measurement { score, detail, audio: Some(Audio { samples: take.samples, sample_rate: take.sample_rate }), parts: Vec::new() })
        })
    }
}

/// The objective a search_patch call asked for.
enum Real {
    Reference(Box<ReferenceObjective>),
    Gesture(Box<GestureObjective>),
}

impl Real {
    /// The sound one take is charged to the governor.
    fn sound(&self) -> Duration {
        match self {
            Real::Reference(o) => o.sound,
            Real::Gesture(o) => o.sound,
        }
    }

    /// The watch the takes run under, shared: it reads as the takes left it.
    fn watch(&self) -> SearchWatch {
        match self {
            Real::Reference(o) => o.watch.clone(),
            Real::Gesture(o) => o.watch.clone(),
        }
    }
}

impl Objective for Real {
    fn describe(&self) -> Value {
        match self {
            Real::Reference(o) => json!({
                "tool": "measure",
                "score": "harmonic_err_db's cells from the unrounded levels, averaged over the cells (note, and h2 to h8 \
                          or an octave band above h8) the seed's takes scored, the same cells every take",
                "unit": "dB",
                "notes": o.notes.len(),
                "expect_offset_semitones": o.offset,
            }),
            Real::Gesture(o) => json!({
                "tool": "compare_gesture",
                "score": match o.metric { GestureScore::LevelRmsDb => "level_rms_db", GestureScore::PitchRmsCents => "pitch_rms_cents" },
                "unit": match o.metric { GestureScore::LevelRmsDb => "dB", GestureScore::PitchRmsCents => "cents" },
                "key": o.key,
                "hold_ms": o.hold_ms,
            }),
        }
    }

    fn take_time(&self) -> Duration {
        self.sound() + TAKE_OVERHEAD
    }

    fn resolution(&self) -> f64 {
        match self {
            Real::Reference(o) => o.floor.value(),
            Real::Gesture(o) => match o.metric {
                GestureScore::LevelRmsDb => GESTURE_LEVEL_STEP_DB,
                GestureScore::PitchRmsCents => GESTURE_PITCH_STEP_CENTS,
            },
        }
    }

    /// Takes of this search's sound the governor has room for now, under its take count and its
    /// sound budget both. Old takes leave its windows as they slide and other sessions spend from
    /// them too, so this is an estimate; admit still decides every take.
    fn takes_left(&self) -> Option<usize> {
        let server = match self {
            Real::Reference(o) => &o.server,
            Real::Gesture(o) => &o.server,
        };
        Some(server.governor_takes_left(self.sound()))
    }

    fn measure<'a>(&'a mut self, patch: &'a PartialSemanticPatch, _knobs: &'a [f64]) -> Measuring<'a> {
        match self {
            Real::Reference(o) => o.measure_take(patch),
            Real::Gesture(o) => o.measure_take(patch),
        }
    }
}

// ---------------------------------------------------------------------------
// Planning a search
// ---------------------------------------------------------------------------

/// The reference span a search's picture shows.
fn cut(x: &[f32], sr: u32, from_s: f32, to_s: f32) -> Vec<f32> {
    let a = ((from_s.max(0.0) * sr as f32) as usize).min(x.len());
    let b = ((to_s * sr as f32) as usize).clamp(a, x.len());
    x[a..b].to_vec()
}

/// The key a search's takes play, folded as the synth gets it: the gesture's note, or the first
/// reference note. A cutoff in Hz is read on it. Reference notes on other keys hear the same
/// knob as another Hz; with none named it is A3 (57), and the call is refused later.
fn search_key(p: &SearchPatchParams) -> u8 {
    let midi = match (&p.compare_to_reference, &p.compare_gesture) {
        (Some(r), _) => r.notes.first().map(|n| n.midi),
        (None, Some(g)) => g.note.as_ref().map(|n| n.midi),
        (None, None) => None,
    };
    midi.map_or(ps3300_core::curves::CUTOFF_KEY, ps3300_core::trajectory::fold_note)
}

/// A name safe for a file: letters, digits, - and _, at most 40.
fn file_name(name: Option<&str>) -> String {
    let n: String =
        name.unwrap_or("search").trim().chars().take(40).map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    if n.is_empty() { "search".into() } else { n }
}

impl Ps3300McpServer {
    async fn plan_reference(&self, job: &Ps3300McpServer, p: CompareToReferenceParams, watch: PlaybackWatch) -> Result<(Real, Audio), String> {
        let path = crate::server::reference_wav(&p.reference_wav)?;
        if p.reference_channel == Some(0) {
            return Err("reference_channel is 1-based".into());
        }
        if p.take.save_wav.is_some() {
            return Err("save_wav is refused in a search: every take would replace the last. capture_last saves what the hub heard".into());
        }
        if let Some(n) = p.repeats {
            return Err(format!(
                "repeats {n} is refused in a search: it repeats its own takes (the seed {} times, then the incumbent every \
                 remeasure_every takes) and judges each candidate against their noise",
                search::SEED_TAKES
            ));
        }
        if let Some(i) = p.notes.iter().position(|n| n.with_keys.is_some()) {
            return Err(format!(
                "note {} has with_keys: a search plays and scores lone notes only. Score a chord with measure, or search on one \
                 of its tones",
                i + 1
            ));
        }
        let opts = self.take_options(&p.take)?;
        let notes = p.planned();
        Self::check_take_length(&notes, opts.gap_ms)?;
        let offset = opts.offset_semitones.unwrap_or_else(|| {
            self.engine().read(|s| measure::sounding_offset(&SemanticPatch::from_hardware(&s.live_patch), opts.panel.map(usize::from)))
        });
        let spans: Vec<ReferenceSpan> = p
            .notes
            .iter()
            .map(|n| ReferenceSpan {
                expected_midi: f32::from(ps3300_core::trajectory::fold_note(n.midi)) + offset,
                start_s: n.ref_start_s,
                end_s: n.ref_end_s,
                // A search refuses with_keys above, so every note is a lone one.
                others_midi: Vec::new(),
            })
            .collect();
        let (from_s, to_s) = spans.iter().fold((f32::MAX, 0.0f32), |(a, b), s| (a.min(s.start_s), b.max(s.end_s)));
        let channel = p.reference_channel.map(|c| c - 1);
        let loaded = crate::jobs::blocking(move || -> Result<(Vec<NoteAnalysis>, Audio), String> {
            let reference = measure::analyze_reference(&path, channel, &spans)?;
            let (x, sr) = wav::read_mono(&path, channel)?;
            Ok((reference, Audio { samples: cut(&x, sr, from_s, to_s), sample_rate: sr }))
        })
        .await
        .map_err(|e| format!("reference analysis failed: {e}"))??;
        let (reference, clip) = loaded;
        if !reference.iter().any(NoteAnalysis::is_ok) {
            return Err("no note of the reference measured cleanly (each was wrong_note, no_signal or too_short); check the spans with \
                 measure and reference_wav first"
                .into());
        }
        let sound = take_sound(&notes, opts.gap_ms);
        let objective = ReferenceObjective {
            server: job.clone(),
            reference,
            notes: notes.iter().map(|n| (n.key, n.hold_ms)).collect(),
            gap_ms: opts.gap_ms,
            panel: opts.panel,
            offset,
            device: opts.device,
            channel: opts.channel,
            watch: SearchWatch::new(watch),
            sound,
            floor: NoiseFloor::default(),
        };
        Ok((Real::Reference(Box::new(objective)), clip))
    }

    async fn plan_gesture(&self, job: &Ps3300McpServer, p: CompareGestureParams, metric: GestureScore, watch: PlaybackWatch) -> Result<(Real, Audio), String> {
        let path = crate::server::reference_wav(&p.reference_wav)?;
        if p.reference_channel == Some(0) {
            return Err("reference_channel is 1-based".into());
        }
        if p.save_wav.is_some() {
            return Err("save_wav is refused in a search: every take would replace the last. capture_last saves what the hub heard".into());
        }
        // One figure per search: the top-level field is the one the trial log keeps and advances
        // to each take, so a second one here could only disagree with it.
        if let Some(m) = p.minutes_since_power_on {
            let why = format!(
                "compare_gesture.minutes_since_power_on {m} is refused in a search: give search_patch's own minutes_since_power_on, \
                 which the trial log keeps on its first line and advances to each take"
            );
            tracing::warn!("search_patch refused: {why}");
            return Err(why);
        }
        let (start, end) = (p.ref_start_s, p.ref_end_s);
        let max_s = MAX_GESTURE_MS as f32 / 1000.0;
        if !(start.is_finite() && end.is_finite() && start >= 0.0 && end - start >= 0.05 && end - start <= max_s) {
            return Err(format!("ref_start_s {start} to ref_end_s {end}: the span starts at 0 s or later and lasts 0.05 to {max_s:.0} s"));
        }
        let band = match p.pitch_band_hz {
            None => None,
            Some([lo, hi]) if lo.is_finite() && hi.is_finite() && lo >= 20.0 && hi > lo * 1.06 => Some((lo, hi)),
            Some(b) => return Err(format!("pitch_band_hz {b:?}: the low edge is at least 20 Hz and the high edge above it")),
        };
        if p.trajectory.is_some() {
            return Err("a search plays note, not a trajectory: a trajectory rewrites the searched knobs every 10 ms".into());
        }
        let Some(n) = p.note.as_ref() else { return Err("compare_gesture in a search needs note".into()) };
        let panel = self.resolve_panel(n.panel)?;
        let (key, hold_ms, tail_ms, sound) = (n.midi, CompareGestureParams::note_hold(n), p.tail(), p.sound());
        self.require_connected()?;
        let (device, channel) = self.meant_input(p.input_device.as_deref(), p.input_channel)?;
        let ref_channel = p.reference_channel.map(|c| c - 1);
        let loaded = crate::jobs::blocking(move || -> Result<(Audio, (f32, f32)), String> {
            let (x, sr) = wav::read_mono(&path, ref_channel)?;
            let len_s = x.len() as f32 / sr as f32;
            if end > len_s {
                return Err(format!("span {start:.2}-{end:.2} s is outside the {len_s:.1} s reference"));
            }
            // The takes are refused at the clip line, so the reference they are scored against is too.
            if let Some(e) = measure::gesture_reference_clip_error(&path, ref_channel, &x, sr, start, end) {
                return Err(e);
            }
            let span = cut(&x, sr, start, end);
            let band = match band {
                Some(b) => b,
                None => measure::gesture_band(&Clip { samples: &span, sample_rate: sr, from_s: 0.0, to_s: end - start })?,
            };
            Ok((Audio { samples: span, sample_rate: sr }, band))
        })
        .await
        .map_err(|e| format!("reference read failed: {e}"))??;
        let (clip, band) = loaded;
        let objective = GestureObjective {
            server: job.clone(),
            reference: Arc::new(clip.samples.clone()),
            reference_sr: clip.sample_rate,
            band,
            key,
            hold_ms,
            panel,
            tail_ms,
            device,
            channel,
            watch: SearchWatch::new(watch),
            sound,
            metric,
        };
        Ok((Real::Gesture(Box::new(objective)), clip))
    }

    /// Check a search_patch call, write the log's first line and build the job. Nothing plays
    /// before the job's first take. Split from start_search so a chain's legs can build each
    /// one at run time, starting from what the leg before it left live.
    async fn build_leg(server: &Ps3300McpServer, p: SearchPatchParams) -> Result<BuiltLeg, String> {
        ps3300_midi::operation::Operation::check(server.engine())?;
        let params = p.params.iter().map(|k| Param::parse(&k.field, k.range)).collect::<Result<Vec<_>, _>>()?;
        let live_patch = server.engine().read(|s| s.semantic());
        let key = search_key(&p);
        let space = Space::new(params, key, &live_patch)?;
        let limits = Limits::new(p.max_takes, p.max_minutes, p.remeasure_every)?;
        let minutes_on = ps3300_core::atlas::minutes_on(p.minutes_since_power_on)?;
        let name = file_name(p.name.as_deref());
        let mut seed = space.read(&live_patch);
        let mut starts = Vec::new();
        for (i, (k, param)) in p.params.iter().zip(&space.params).enumerate() {
            let from = match (k.start, k.start_physical) {
                (Some(_), Some(_)) => return Err(format!("{}: give start or start_physical, not both", param.name)),
                (Some(v), None) => {
                    if !(v.is_finite() && v >= param.low - 1e-9 && v <= param.high + 1e-9) {
                        return Err(format!("{}: start {v} is outside its range [{:.4}, {:.4}]", param.name, param.low, param.high));
                    }
                    seed[i] = param.quantize(v);
                    json!("start")
                }
                (None, Some(asked)) => {
                    let (knob, range) = param.knob_for_physical(asked, key)?;
                    let wanted = param.curve(key).map_or(knob, |c| c.inverse_on_grid(asked).knob);
                    if (wanted - knob).abs() > param.step() {
                        return Err(format!(
                            "{}: start_physical {asked} needs the knob at {wanted:.3}, outside its range [{:.4}, {:.4}]",
                            param.name, param.low, param.high
                        ));
                    }
                    seed[i] = knob;
                    let mut from = json!({ "start_physical": asked, "unit": param.curve(key).map(|c| c.unit), "curve_range": range, "curve": "curves.rs" });
                    if param.keyed() {
                        from["key"] = json!(key);
                    }
                    from
                }
                (None, None) => json!("live patch"),
            };
            starts.push(json!({ "knob": param.name, "range": [param.low, param.high], "start": seed[i], "from": from }));
        }
        // Each start read as the seed plays it: on the search's key, at the balance the seed leaves.
        let read = space.physical(&seed);
        for (s, param) in starts.iter_mut().zip(&space.params) {
            s["physical"] = read.get(&param.name).cloned().unwrap_or(Value::Null);
        }
        // An all_panels knob sets the three panels to one value. Where they differ, starting from
        // LEFT's value would change the start patch itself before the first take, so that needs
        // an explicit start; it is reported either way.
        let mut refused = Vec::new();
        for (name, values) in space.panels_differ(&live_patch) {
            let Some(i) = space.params.iter().position(|p| p.name == name) else { continue };
            let k = &p.params[i];
            let per_panel = format!("LEFT {:.3}, CENTER {:.3}, RIGHT {:.3}", values[0], values[1], values[2]);
            if k.start.is_none() && k.start_physical.is_none() {
                let field = space.params[i].field;
                refused.push(format!(
                    "{name}: the panels differ ({per_panel}), and an all_panels knob sets all three to one value. Search \
                     panel_1.{field}, panel_2.{field} and panel_3.{field}, or give start to set them alike on purpose"
                ));
            } else {
                starts[i]["replaces_panel_values"] = json!(values);
            }
        }
        if !refused.is_empty() {
            return Err(format!("{}. Nothing was played.", refused.join("; ")));
        }
        // Both ends of every range: a take plays any point between them.
        let ends: [Vec<f64>; 2] = [space.params.iter().map(|k| k.low).collect(), space.params.iter().map(|k| k.high).collect()];
        server.patches_free(&format!("search {name}"), &ends.map(|x| space.patch(&x)))?;
        let job = server.for_job();
        server.principal().take_for_job();
        let watch = PlaybackWatch::start(server.engine());
        let (objective, clip) = match (p.compare_to_reference, p.compare_gesture) {
            (Some(r), None) => {
                if p.gesture_score.is_some() {
                    return Err("gesture_score is for compare_gesture".into());
                }
                server.plan_reference(&job, r, watch).await?
            }
            (None, Some(g)) => server.plan_gesture(&job, g, p.gesture_score.unwrap_or(GestureScore::LevelRmsDb), watch).await?,
            _ => return Err("give compare_to_reference or compare_gesture: exactly one of them".into()),
        };
        let strategy_name = p.strategy.unwrap_or(SearchStrategyName::CoordinateDescent);
        let (strategy, tx): (Box<dyn Strategy>, _) = match strategy_name {
            SearchStrategyName::CoordinateDescent => (Box::new(CoordinateDescent::new(&space)), None),
            SearchStrategyName::Screen => (Box::new(Screen::new(&space)), None),
            SearchStrategyName::Agent => {
                let (tx, rx) = mpsc::channel(1);
                (Box::new(AgentStrategy::new(&space, rx, AGENT_IDLE)), Some(tx))
            }
        };
        let dir = server.search_dir().ok_or("no data directory on this system, so the trial log has nowhere to go. Nothing was started")?;
        let jail = SaveJail::new("search log", Some(dir), vec![]).require_extension("jsonl");
        let log_path = jail.resolve(&format!("{name}-{}.jsonl", unix_ms())).map_err(|e| e.to_string())?;
        let mut log = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&log_path)
            .map_err(|e| format!("cannot create the trial log {}: {e}. Nothing was started", log_path.display()))?;
        let take = objective.take_time();
        let strategy_label = strategy.name();
        let mut header = json!({
            "search": name,
            "started_unix_ms": unix_ms(),
            "strategy": strategy.name(),
            "objective": objective.describe(),
            "knobs": starts,
            "limits": { "max_takes": limits.max_takes, "max_s": limits.max_time.as_secs_f64(), "remeasure_every": limits.remeasure_every },
        });
        if let Some(m) = minutes_on {
            header["minutes_since_power_on"] = json!(m);
        }
        writeln!(log, "{header}").map_err(|e| format!("cannot write the trial log {}: {e}. Nothing was started", log_path.display()))?;
        let live = Arc::new(Mutex::new(json!({ "takes_used": 0, "note": "measuring the seed" })));
        let sound = objective.sound();
        let expected = limits.max_time.min(take * limits.max_takes as u32);
        let limits_view = json!({ "max_takes": limits.max_takes, "max_s": limits.max_time.as_secs_f64(), "remeasure_every": limits.remeasure_every });
        Ok(BuiltLeg {
            run: SearchRun {
                job,
                space,
                objective,
                limits,
                seed,
                strategy,
                log,
                log_path: log_path.clone(),
                live,
                name,
                clip,
                minutes_on,
            },
            log_path,
            knobs: Value::Array(starts),
            sound,
            expected,
            take,
            strategy_label: strategy_label.to_string(),
            strategy_name,
            tx,
            limits_view,
        })
    }

    /// Launch a built leg as search_patch's own job.
    async fn start_search(&self, p: SearchPatchParams) -> Result<Value, String> {
        let built = Self::build_leg(self, p).await?;
        let live = built.run.live.clone();
        let call: JobFuture = Box::pin(run_search(built.run, false));
        let id = match self.launch_job("search_patch", built.sound, built.expected, call, Some(live)) {
            Ok(id) => id,
            Err(e) => {
                let _ = std::fs::remove_file(&built.log_path);
                return Err(e);
            }
        };
        let who = self.claimant();
        if let Some(tx) = built.tx {
            open_searches(self.searches()).insert(id.clone(), SearchHandle { owner_id: who.id, owner: who.label, tx, take: built.take });
        }
        let next = match built.strategy_name {
            SearchStrategyName::CoordinateDescent | SearchStrategyName::Screen => {
                "Runs on its own. Poll get_job with this id; cancel_job stops it."
            }
            SearchStrategyName::Agent => {
                "Measuring the seed now. Send batches of 1 to 8 candidates with search_propose (job_id, candidates); each call \
                 returns their scores. finish true ends it. With no batch for 120 s it ends on its own."
            }
        };
        Ok(json!({
            "job_id": id,
            "strategy": built.strategy_label,
            "knobs": built.knobs,
            "take_s": (built.take.as_secs_f64() * 10.0).round() / 10.0,
            "expected_s": (built.expected.as_secs_f64() * 10.0).round() / 10.0,
            "limits": built.limits_view,
            "log": built.log_path.display().to_string(),
            "note": next,
        }))
    }
}

/// A built leg, before the job system launches it: the job's input plus what the response and
/// the chain's accounting need from it.
struct BuiltLeg {
    run: SearchRun,
    /// The trial log's path, so a failed launch removes the file it wrote.
    log_path: PathBuf,
    /// The response's knob lines.
    knobs: Value,
    /// The leg's sound and expected time, for the job record's admission.
    sound: Duration,
    expected: Duration,
    /// One take's time, for an agent search's idle window.
    take: Duration,
    /// The strategy's label and name, for the response and the chain's notes.
    strategy_label: String,
    strategy_name: SearchStrategyName,
    /// The agent channel, when strategy agent.
    tx: Option<mpsc::Sender<Proposal>>,
    /// The limits as the response writes them.
    limits_view: Value,
}

/// search_chain's arguments: the searches to run in order, each one search_patch call's
/// arguments, one after another with nobody at the synth.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchChainParams {
    /// The searches to run in order. A leg starts from what the leg before it ended live, so
    /// plan them as a walk: each one's knobs are the previous one's winners.
    pub legs: Vec<SearchPatchParams>,
}

/// Everything the search job owns.
struct SearchRun {
    job: Ps3300McpServer,
    space: Space,
    objective: Real,
    limits: Limits,
    seed: Vec<f64>,
    strategy: Box<dyn Strategy>,
    log: std::fs::File,
    log_path: PathBuf,
    live: Arc<Mutex<Value>>,
    name: String,
    clip: Audio,
    /// Minutes since power-on at the call, as the caller gave it.
    minutes_on: Option<f64>,
}

/// Run the chain. The first leg is built and charged before the chain's job starts, so a
/// chain the governor cannot admit at all is refused with nothing played; each later leg is
/// built only when it runs, so it starts from what the leg before it left live, and the chain
/// stops at the first leg that ends in an error or that the governor will not admit.
async fn run_chain(server: &Ps3300McpServer, first: BuiltLeg, rest: Vec<SearchPatchParams>, note: Arc<Mutex<Value>>) -> Result<CallToolResult, ErrorData> {
    let total = 1 + rest.len();
    let mut legs_run = 0usize;
    let mut last_log = first.log_path.display().to_string();
    let mut stopped: Option<String> = None;
    let mut built = first;
    let mut queue = rest;
    loop {
        let index = legs_run + 1;
        *crate::poison::lock(&note, "search chain live status") = json!({ "note": format!("leg {index} of {total} running"), "legs_run": legs_run });
        let outcome = run_search(built.run, true).await;
        let interrupted = ps3300_midi::operation::Operation::check(server.engine()).err();
        let failure = match outcome {
            Err(e) => Some(e.message.to_string()),
            Ok(r) if r.is_error == Some(true) => Some(r.content.iter().find_map(|b|
                b.as_text().map(|v| v.text.clone())).unwrap_or_else(|| "leg stopped".into())),
            _ => None,
        };
        if let Some(why) = interrupted.or(failure) {
            stopped = Some(format!("leg {index}: {why}"));
            break;
        }
        legs_run = index;
        last_log = built.log_path.display().to_string();
        if legs_run == total {
            break;
        }
        let Some(leg) = (!queue.is_empty()).then(|| queue.remove(0)) else {
            break;
        };
        if let Err(why) = ps3300_midi::operation::Operation::check(server.engine()) {
            stopped = Some(why);
            break;
        }
        match Ps3300McpServer::build_leg(server, leg).await {
            Ok(next) => built = next,
            Err(e) => {
                stopped = Some(format!("leg {}: {e}", legs_run + 1));
                break;
            }
        }
    }
    let mut reply = json!({
        "legs_run": legs_run,
        "legs_total": total,
        "log": last_log,
        "note": "each leg's trial log reads its takes; the synth sits on the last leg's best patch",
    });
    if let Some(why) = stopped {
        reply["stopped_at"] = json!(why);
        reply["note"] = json!("Chain interrupted. Check the live patch before resuming.");
        return crate::server::fail_json(reply);
    }
    ok(reply)
}

async fn run_search(r: SearchRun, chain: bool) -> Result<CallToolResult, ErrorData> {
    let SearchRun { job, space, objective, limits, seed, mut strategy, log, log_path, live, name, clip, minutes_on } = r;
    // Shared with the takes: past a take the guard skipped at the clip level, it counts from
    // that PANIC, so the end reads the panics and playbacks the takes did.
    let watch = objective.watch();
    if let Err(e) = job.admit(Use::Edit) {
        return fail(format!("{e} The search did not start."));
    }
    job.engine().write(|s| s.begin_gesture(format!("Search: {name}")));
    let mut search =
        Search::new(space.clone(), objective, limits, WallClock::start(), &seed).with_log(Box::new(log)).with_live(live).with_minutes_on(minutes_on);
    search::run(&mut search, strategy.as_mut()).await;
    let watch = watch.now();
    let panicked = job.engine().panic_count() != watch.panics();
    let best = space.patch(search.incumbent());
    let mut applied = false;
    let left = if panicked {
        "not set: a panic stopped the search, so the live patch is the last candidate played".to_string()
    } else if watch.taken_over(job.engine()).is_some() {
        "not set: a trajectory or a MIDI file took the sound over, and it keeps it".to_string()
    } else {
        match job.admit(Use::Edit) {
            Ok(_) => {
                ps3300_midi::operation::Operation::check(job.engine()).map_err(|e| ErrorData::internal_error(e, None))?;
                let theirs = job.theirs_by_now(&best);
                set_candidate(&job, &best);
                applied = theirs.is_none();
                theirs.map_or_else(|| "set to the best patch".to_string(), |held| format!("set to the best patch but for {held}"))
            }
            Err(e) => format!("not set: {e}"),
        }
    };
    let mut report = search.report();
    report["strategy"] = json!(strategy.name());
    report["live_patch"] = json!(left);
    report["undo"] = json!("undo_or_redo undo returns to the patch before the search, in one step");
    report["log"] = json!(log_path.display().to_string());
    search.write_log(&json!({ "result": report }));
    if chain {
        if panicked || !search.may_advance() || !applied {
            return fail(format!("{} ({left})", search.stop_reason().unwrap_or("interrupted")));
        }
        return ok(json!({ "completed": true }));
    }
    let best_audio = search.best_audio().cloned();
    let pictures = crate::jobs::blocking(move || {
        let mut out = vec![("reference", crate::voice_tools::take_picture(&clip.samples, clip.sample_rate))];
        if let Some(a) = best_audio {
            out.push(("best take", crate::voice_tools::take_picture(&a.samples, a.sample_rate)));
        }
        out
    })
    .await
    .unwrap_or_default();
    let mut images = Vec::new();
    let mut drawn = Vec::new();
    for (label, pic) in pictures {
        match pic {
            Ok(block) => {
                drawn.push(label.to_string());
                images.push(block);
            }
            Err(e) => drawn.push(format!("{label}: not drawn: {e}")),
        }
    }
    report["images"] = json!(drawn);
    let text = ContentBlock::text(serde_json::to_string_pretty(&report).unwrap_or_default());
    let mut result = if panicked { CallToolResult::error(vec![text]) } else { CallToolResult::success(vec![text]) };
    result.content.extend(images);
    Ok(result)
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

#[tool_router(router = search_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// search_patch's description in full, served under the guide's Tool details. The seed's
    /// schedule in it is search.rs's (`SEED_TAKES`, `SEED_RETAKES`, `REMEASURE_EVERY`,
    /// `TAKES_TO_SETTLE`, `MAX_TAKES`); `the_seed_schedule_in_the_text_is_search_rs_s` holds them equal.
    pub(crate) const SEARCH_PATCH_DETAILS: &str = "Search for the patch that best matches a reference: start a job that sets candidate patches, plays \
            and records each one, and scores it as measure with a reference (the field compare_to_reference) or \
            compare_gesture does against the reference and its spans. Name 1 to 8 continuous knobs with ranges (switches and the pitch knobs stay out). An \
            all_panels knob over panels that differ in that field is refused, with their values, unless start is \
            given. coordinate_descent, the default, moves one knob at a time from the start (the live patch, start, or start_physical \
            through the measured curves), halving its step to one 7-bit step, and plays no patch twice against one \
            incumbent. screen moves every knob at once over a two-level design around the incumbent (the full 2^k runs \
            for 1 to 4 knobs, 16 runs in two batches of 8 for 5 to 8), each run a candidate under the same noise rule, then \
            steps along the knobs whose effect clears the noise; it goes on one knob at a time when the takes left cannot \
            hold a design and one run settled, and its strategy then reads 'screen, then coordinate_descent'. Its take \
            count on the synth is not yet measured. agent measures the batches you send with search_propose. A take against a reference is scored \
            from the unrounded harmonic levels, over the cells (note, and h2 to h8 or an octave band above h8) the \
            seed's takes scored, the same cells every take. Before the first candidate the seed is taken until 4 takes \
            score on those cells, with up to 2 more for takes that could not; the incumbent is taken again every \
            remeasure_every takes (10 to 20, default 12), and once a candidate has replaced the seed the seed is taken \
            again at each of those re-measures, so its takes span the run and carry its drift; the noise is twice the \
            pooled standard deviation of those repeats, \
            never less than a floor: for a reference twice the spread from take to take that the noise each \
            take read under its partials predicts for its score (each take's log line gives the floor_db it sets), for \
            compare_gesture the step it reports (0.1 dB; 1 cent for pitch_rms_cents). A candidate is \
            kept only when its own take and a confirming take each beat the incumbent by more than it. start_check \
            warns when the seed starts within 4 noise widths of a perfect 0, where a win is unlikely to show. At most \
            120 takes (at least 9) and 10 minutes; the governor's default budget, 60 takes in any 10 minutes and 30 \
            minutes of sound in any hour shared by every session, caps one search near 60. A candidate starts only when \
            the takes left under max_takes and under the governor's take count and sound budget cover it to a settled \
            best (5; 6 with a re-measure due, 7 with the seed's take beside it), so a stop by either ends on a best \
            with two takes of its own. Each take starts once the synth input has fallen quiet (up to 6 s, as \
            explore_region's points do), so the last candidate's release is not read under the next; its log line \
            gives quiet_before_take. Every take needs control of the synth and counts against the governor, and is \
            one line of a JSONL log under the app data directory's search folder. Returns the job id at once: get_job \
            shows the takes, incumbent, noise and start_check while it runs, and at the end the best patch, two near \
            misses, the noise and whether the best beat the seed by more than it (render true adds spectrograms of the \
            reference and the best take). The synth is left on the best patch; the whole search is one undo step. A \
            trajectory (play_trajectory, play_factory_gesture) or a MIDI file starting under it stops it, since it \
            rewrites the searched knobs every tick: the take it started in is not scored and the best is not set.";

    #[tool(
        description = "Search for the patch that best matches a reference: start a job that sets candidate patches, plays and \
            records each, and scores it as measure with a reference or compare_gesture does (the compare_to_reference or \
            compare_gesture field). Name 1 to 8 continuous knobs with ranges; the strategy field says how candidates are \
            chosen. A candidate is kept only when it and a confirming take each beat the incumbent by more than the noise, \
            read from repeated takes of the seed. Returns the job id; get_job shows the takes and, at the end, the best \
            patch. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn search_patch(&self, params: Parameters<SearchPatchParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("search_patch");
        match self.start_search(params.0).await {
            Ok(v) => ok(v),
            Err(e) => fail(e),
        }
    }

    /// search_propose's description in full, served under the guide's Tool details.
    pub(crate) const SEARCH_PROPOSE_DETAILS: &str = "Send the next batch of an assistant's search (search_patch with strategy agent): 1 to 8 candidates, each \
            a map from knob name to knob value. Knobs left out keep the incumbent's value. The server plays and scores \
            each one under the same noise rule as coordinate descent and returns, per candidate, its score, the \
            confirming take's score when there was one, and its verdict (accepted, not_better, rejected_on_confirm, \
            unusable, duplicate or not_measured), with the incumbent, the noise and the takes and time left. finish true \
            ends the search after the batch. Only the session that started the search may send to it; a batch with a \
            value outside its knob's range is refused before anything plays.";

    #[tool(
        description = "Send the next batch of an assistant's search (search_patch with strategy agent): 1 to 8 candidates, each a map \
            from knob name to knob value; knobs left out keep the incumbent's value. The server plays and scores each under \
            the same noise rule as coordinate descent and returns, per candidate, its score, the confirming take's score and \
            its verdict. finish true ends the search. Only the session that started the search may send to it; a value \
            outside its knob's range is refused before anything plays. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn search_propose(&self, params: Parameters<SearchProposeParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("search_propose");
        let p = params.0;
        let id = p.job_id.trim().to_string();
        let handle = open_searches(self.searches()).get(&id).map(|h| (h.owner_id, h.owner.clone(), h.tx.clone(), h.take));
        let Some((owner_id, owner, tx, take)) = handle else {
            return fail(format!(
                "no agent search is running as {id}: search_patch with strategy agent starts one, and get_job reads one that ended"
            ));
        };
        let who = self.claimant();
        if owner_id != who.id {
            return fail(format!("{id} is the search of {owner}; only that session sends it batches. Nothing was played."));
        }
        if let Err(why) = self.principal().check() {
            return fail(format!("{why}. Nothing was played."));
        }
        let n = p.candidates.len().max(1) as u32;
        let (reply, answer) = oneshot::channel();
        if tx.send(Proposal { candidates: p.candidates, finish: p.finish.unwrap_or(false), reply }).await.is_err() {
            return fail(format!("the search {id} has ended; read its result with get_job"));
        }
        let wait = take * (TAKES_PER_CANDIDATE * n) + Duration::from_secs(30);
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(Ok(mut v))) => {
                v["job_id"] = json!(id);
                ok(v)
            }
            Ok(Ok(Err(e))) => fail(e),
            Ok(Err(_)) => fail(format!("the search {id} ended before it measured this batch; read its result with get_job")),
            Err(_) => ok(json!({
                "job_id": id,
                "pending": true,
                "note": format!("still measuring after {} s; get_job shows the search's progress", wait.as_secs()),
            })),
        }
    }

    /// search_chain's description in full, served under the guide's Tool details.
    pub(crate) const SEARCH_CHAIN_DETAILS: &str = "Run search_patch calls one after another, with nobody at the synth: legs is a list of \
            search_patch call arguments, run in order, each starting from what the leg before it left live. The first leg is \
            charged before the chain starts, so a chain the governor cannot admit at all is refused with nothing played; each \
            later leg is charged only as it runs, and the chain stops at the first leg that ends in an error or that the \
            governor will not admit. reply legs_run counts the legs that ended, log is the last leg's trial log, and \
            stopped_at names the leg that stopped the chain when one did. At most 8 legs.";

    #[tool(
        description = "Run search_patch calls one after another, with nobody at the synth: legs is a list of search_patch call \
            arguments, run in order, each starting from what the leg before it left live. Each later leg is charged only as it \
            runs, and the chain stops at the first leg that ends in an error or that the governor will not admit. At most 8 \
            legs. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn search_chain(&self, params: Parameters<SearchChainParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("search_chain");
        let p = params.0;
        if p.legs.is_empty() {
            return fail("give legs: at least one search_patch call to run. Nothing was started.");
        }
        if p.legs.len() > 8 {
            return fail(format!(
                "at most 8 legs (got {}), so a chain stays inside a session's takes. Nothing was started.",
                p.legs.len()
            ));
        }
        let mut queue = p.legs;
        let legs_total = queue.len();
        let first = match Self::build_leg(self, queue.remove(0)).await {
            Ok(b) => b,
            Err(e) => return fail(e),
        };
        let log_path = first.log_path.clone();
        let note = Arc::new(Mutex::new(json!({ "note": "measuring the first leg's seed" })));
        let sound = first.sound;
        let expected = first.expected;
        let chain_server = self.clone();
        let chain_note = note.clone();
        let call: JobFuture = Box::pin(async move { run_chain(&chain_server, first, queue, chain_note).await });
        match self.launch_job("search_chain", sound, expected, call, Some(note)) {
            Ok(id) => ok(json!({
                "job_id": id,
                "legs_total": legs_total,
                "note": "the first leg's seed is measuring now; get_job shows the chain's progress",
            })),
            Err(e) => {
                let _ = std::fs::remove_file(&log_path);
                fail(e)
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
    use ps3300_core::curves::CUTOFF;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Claimant, Engine, EngineConfig, FakeSynth};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    const SR: u32 = 16_000;
    /// The reference's CUTOFF knob. The measured curve puts it at 488 Hz.
    const TARGET: f32 = 0.2;

    /// The seed's schedule in search_patch's full description, in max_takes' doc and in the guide
    /// is the one search.rs runs: the text once said the seed is taken 4 times, where search.rs
    /// takes it until 4 takes score, up to 2 more.
    #[test]
    fn the_seed_schedule_in_the_text_is_search_rs_s() {
        use crate::search::{DEFAULT_MAX_TAKES, DEFAULT_REMEASURE_EVERY, MAX_TAKES, REMEASURE_EVERY, SEED_RETAKES, SEED_TAKES, TAKES_TO_SETTLE};
        let lowest = SEED_TAKES + TAKES_TO_SETTLE;
        let (settle, due, seed_too) = (TAKES_TO_SETTLE, TAKES_TO_SETTLE + 1, TAKES_TO_SETTLE + 2);
        let details = Ps3300McpServer::SEARCH_PATCH_DETAILS;
        for said in [
            format!("the seed is taken until {SEED_TAKES} takes score on those cells, with up to {SEED_RETAKES} more"),
            format!("every remeasure_every takes ({} to {}, default {DEFAULT_REMEASURE_EVERY})", REMEASURE_EVERY.0, REMEASURE_EVERY.1),
            format!("At most {MAX_TAKES} takes (at least {lowest})"),
            format!("a settled best ({settle}; {due} with a re-measure due, {seed_too} with the seed's take beside it)"),
        ] {
            assert!(details.contains(&said), "search_patch's details do not say: {said}");
        }
        let schema = Ps3300McpServer::full_input_schema("search_patch").expect("search_patch is a tool");
        let doc = |field: &str| schema["properties"][field]["description"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        for said in [
            format!("{lowest} to {MAX_TAKES}: at least the seed's {SEED_TAKES} scored takes and the {TAKES_TO_SETTLE} one candidate needs"),
            format!("Default {DEFAULT_MAX_TAKES}."),
            format!("({settle}; {due} with a re-measure due, {seed_too} once a candidate has replaced the seed"),
        ] {
            assert!(doc("max_takes").contains(&said), "max_takes' doc does not say: {said}");
        }
        let every = format!("{} to {}. Default {DEFAULT_REMEASURE_EVERY}.", REMEASURE_EVERY.0, REMEASURE_EVERY.1);
        assert!(doc("remeasure_every").contains(&every), "remeasure_every's doc does not say: {every}");
        let guide = crate::knowledge::acoustic_guide().split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(guide.contains(&format!("unknown before the seed gives {SEED_TAKES} scored takes")));
    }

    /// Every strategy the strategy field takes is named where search_patch's rules are read: its
    /// details, which the guide serves, and the guide's closed-loop search section. The strategy
    /// field's own doc is not enough: the short description sends the reader to the details.
    /// Seen failing with screen's sentence taken out of the details: "search_patch's details do
    /// not name screen".
    #[test]
    fn every_search_strategy_is_named_in_the_details_and_the_guide() {
        let schema = Ps3300McpServer::full_input_schema("search_patch").expect("search_patch is a tool");
        let strategies = serde_json::to_string(&schema["$defs"]["SearchStrategyName"]).unwrap();
        let names: Vec<&str> = strategies.split("\"const\":\"").skip(1).filter_map(|r| r.split('"').next()).collect();
        assert!(names.len() >= 3, "the strategies were read: {strategies}");
        let guide = crate::knowledge::acoustic_guide();
        let section = guide.split("## Closed-loop search").nth(1).and_then(|s| s.split("\n## ").next()).unwrap_or_default();
        for name in names {
            assert!(Ps3300McpServer::SEARCH_PATCH_DETAILS.contains(name), "search_patch's details do not name {name}");
            assert!(section.contains(&format!("`{name}`")), "the guide's closed-loop search does not name {name}");
        }
    }

    /// Harmonics 1 to 8 of `key` sounding an octave down (the default patch is at 8'), each 1/h,
    /// through a two-pole low-pass at the frequency the measured CUTOFF curve gives `knob`.
    fn tone(key: u8, knob: f32, phase: &mut f64, n: usize, out: &mut Vec<f32>) {
        let f0 = f64::from(midi_to_hz(f32::from(key) - 12.0));
        let fc = CUTOFF.forward(f64::from(knob)).value;
        let gains: Vec<f64> = (1..=8).map(|h| 0.3 / h as f64 / (1.0 + (h as f64 * f0 / fc).powi(4)).sqrt()).collect();
        for _ in 0..n {
            *phase += 2.0 * std::f64::consts::PI * f0 / f64::from(SR);
            out.push(gains.iter().enumerate().map(|(i, g)| g * (*phase * (i + 1) as f64).sin()).sum::<f64>() as f32);
        }
    }

    /// A server on a fake synth whose synth input sounds the key the engine holds, as bright as
    /// LEFT's live CUTOFF makes it, and a reference WAV of key 60 at `TARGET`.
    struct Rig {
        server: Ps3300McpServer,
        dir: PathBuf,
        reference: PathBuf,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(tag: &str, budget: Option<Budget>) -> Rig {
        rig_with(tag, budget, |_| {})
    }

    /// `rig` on an engine `config` adjusts (the MIDI layout, the fake synth's identity).
    fn rig_with(tag: &str, budget: Option<Budget>, config: impl FnOnce(&mut EngineConfig)) -> Rig {
        rig_with_tail(tag, budget, config, None)
    }

    /// A release after each key: the key keeps sounding, falling 40 dB over `seconds`, over hiss
    /// at about -80 dBFS. `heads` gets the level of the 50 ms before each key, dBFS.
    struct Tail {
        seconds: f64,
        heads: Arc<std::sync::Mutex<Vec<f32>>>,
    }

    fn rig_with_tail(tag: &str, budget: Option<Budget>, config: impl FnOnce(&mut EngineConfig), tail: Option<Tail>) -> Rig {
        rig_full(tag, budget, config, tail, None)
    }

    /// `rig_with_tail`, whose input reads 0.99 full scale, over the measurement guard's clip
    /// level, for a second from the start of the `loud`th key (1-based, counted by audition).
    fn rig_full(tag: &str, budget: Option<Budget>, config: impl FnOnce(&mut EngineConfig), tail: Option<Tail>, loud: Option<usize>) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("search-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut x = vec![0.0f32; (0.2 * SR as f32) as usize];
        tone(60, TARGET, &mut 0.0, (0.7 * SR as f32) as usize, &mut x);
        x.extend(vec![0.0f32; (0.3 * SR as f32) as usize]);
        let reference = dir.join("ref.wav");
        wav::write_mono(&reference, &x, SR).unwrap();

        let mut cfg = EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() };
        config(&mut cfg);
        let engine = Engine::start(cfg);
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
            // Auditions heard so far, and the start of the last one.
            let (mut keys_heard, mut heard_from) = (0usize, None::<u64>);
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as u64;
                while pushed < due {
                    block.clear();
                    let now_ms = unix_ms();
                    let audition = e.status().audition.filter(|a| (a.started_ms..a.until_ms).contains(&now_ms));
                    if let Some(a) = &audition
                        && heard_from != Some(a.started_ms)
                    {
                        heard_from = Some(a.started_ms);
                        keys_heard += 1;
                    }
                    let key = audition.as_ref().and_then(|a| a.notes.first().copied());
                    let knob = e.read(|s| s.semantic().panels[0].cutoff);
                    // From its key's start for a second: past the guard's 300 ms hold while the
                    // take still records, and past a PANIC that clears the key.
                    if loud == Some(keys_heard) && heard_from.is_some_and(|t| now_ms < t + 1000) {
                        block.extend([0.99f32; 64]);
                        recent.extend(block.iter().copied());
                        w.push(&block);
                        pushed += 64;
                        continue;
                    }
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
                            tone(k, knob, &mut phase, 64, &mut block);
                        }
                        (None, Some(t)) => {
                            let fall = last.map_or(f64::INFINITY, |(_, until)| now_ms.saturating_sub(until) as f64 / 1000.0 / t.seconds);
                            if let (Some((k, _)), true) = (last, fall < 1.0) {
                                let g = 10f64.powf(-2.0 * fall) as f32;
                                let at = block.len();
                                tone(k, knob, &mut phase, 64, &mut block);
                                block[at..].iter_mut().for_each(|v| *v *= g);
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
        Rig { server, dir, reference, stop }
    }

    fn params(r: &Rig, extra: Value) -> Parameters<SearchPatchParams> {
        let mut v = json!({
            "compare_to_reference": {
                "reference_wav": r.reference,
                "notes": [{"midi": 60, "ref_start_s": 0.2, "ref_end_s": 0.9, "hold_ms": 400}],
                "gap_ms": 200,
            },
            "params": [{"field": "all_panels.cutoff", "range": [0.0, 0.6], "start": 0.5}],
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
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

    fn cc(knob: &Value) -> u8 {
        ps3300_core::codec::unit_to_cc(knob.as_f64().unwrap() as f32)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_search_closes_the_loop_through_the_recorder_and_lands_on_the_reference() {
        let r = rig("cd", None);
        let s = &r.server;
        let before = s.engine().read(|st| st.semantic().panels[0].cutoff);
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 20, "remeasure_every": 10, "name": "brightness"}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        assert_eq!(v["knobs"][0]["start"].as_f64().map(|k| ps3300_core::codec::unit_to_cc(k as f32)), Some(64), "{v:#}");
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "done", "{job:#}");
        let res = &job["result"]["content"];
        assert_eq!(res["improved"], true, "{res:#}");
        let best = &res["best"]["knobs"]["all_panels.cutoff"];
        let target = ps3300_core::codec::unit_to_cc(TARGET);
        assert!(cc(best).abs_diff(target) <= 6, "best CC {} against the reference's {target}: {res:#}", cc(best));
        assert!(res["seed"]["score"].as_f64().unwrap() - res["best"]["score"].as_f64().unwrap() > res["noise"]["value"].as_f64().unwrap());
        assert_eq!(res["live_patch"], "set to the best patch");
        assert_eq!(res["images"], json!(["reference", "best take"]));
        assert_eq!(s.jobs().images(&id).len(), 2);
        // Every take passed admit: the governor counted each one.
        let used = res["takes_used"].as_u64().unwrap() as usize;
        assert_eq!(s.budget().takes_used, used);
        // The synth is left on the best patch, every panel.
        let live = s.engine().read(|st| st.semantic());
        assert!(live.panels.iter().all(|p| ps3300_core::codec::unit_to_cc(p.cutoff) == cc(best)));
        // One JSON line per take, after the header and before the result.
        let log = std::fs::read_to_string(res["log"].as_str().unwrap()).unwrap();
        let lines: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), used + 2);
        assert_eq!(lines[0]["search"], "brightness");
        assert!(lines[1..=used].iter().all(|l| l["take"].is_u64() && l["detail"]["scored_harmonics"].as_u64() > Some(0)), "{log}");
        assert!(lines[used + 1]["result"]["improved"] == true);
        let jail = r.dir.join("search").canonicalize().unwrap();
        assert!(PathBuf::from(res["log"].as_str().unwrap()).canonicalize().unwrap().starts_with(&jail), "the log is in the search jail");
        // The whole search is one undo step.
        let label = s.engine().write(|st| st.undo());
        assert_eq!(label.as_deref(), Some("Search: brightness"));
        assert_eq!(s.engine().read(|st| st.semantic().panels[0].cutoff), before);
    }

    /// strategy screen runs through search_patch on the recorder loop: its trial log's header and
    /// its result name the screen, and it lands near the reference as coordinate descent does.
    /// Seen failing with screen wired to coordinate descent: the call's strategy read
    /// coordinate_descent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_screen_search_closes_the_loop_and_names_its_strategy() {
        let r = rig("screen", None);
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"strategy": "screen", "max_takes": 20, "name": "screen"}))).await.unwrap());
        assert_eq!(v["strategy"], "screen", "{v:#}");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "done", "{job:#}");
        let res = &job["result"]["content"];
        assert!(res["strategy"].as_str().is_some_and(|n| n.starts_with("screen")), "{res:#}");
        assert_eq!(res["improved"], true, "{res:#}");
        let best = &res["best"]["knobs"]["all_panels.cutoff"];
        let target = ps3300_core::codec::unit_to_cc(TARGET);
        assert!(cc(best).abs_diff(target) <= 6, "best CC {} against the reference's {target}: {res:#}", cc(best));
        let log = std::fs::read_to_string(res["log"].as_str().unwrap()).unwrap();
        let header: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        assert_eq!(header["strategy"], "screen", "{header}");
    }

    /// The map of running agent searches is locked by search_patch and search_propose. A thread
    /// that panicked holding it leaves it poisoned: the call goes on with the map and the log says
    /// so once, naming it. Seen failing with the silent recovery both calls had before: no line
    /// named the lock.
    #[tokio::test]
    async fn a_poisoned_agent_search_map_is_recovered_with_a_warning() {
        let r = rig("poisoned-map", None);
        let s = &r.server;
        let map = s.searches().clone();
        let _ = std::thread::spawn(move || {
            let _held = map.lock().unwrap();
            panic!("a call panicked holding the agent searches");
        })
        .join();
        assert!(s.searches().is_poisoned());
        let (lines, _guard) = crate::test_log::capture();
        let p = SearchProposeParams { job_id: "job-404".into(), candidates: vec![], finish: None };
        let res = s.search_propose(Parameters(p)).await.unwrap();
        assert!(text(&res).contains("no agent search is running as job-404"), "{}", text(&res));
        assert_eq!(lines.with(&["WARN", "agent searches", "poisoned"]).len(), 1, "{:?}", lines.all());
    }

    /// Each take starts once the synth input has fallen quiet, as explore_region's points and a
    /// replay's take do, so the last candidate's release is not under the next one's pre-roll or
    /// first note. The rig rings 1.5 s after each key over hiss at about -80 dBFS, against a gap of
    /// 200 ms. Seen failing with the wait off: the 50 ms before takes 2 to 4 read -29.6, -23.0 and
    /// -23.5 dBFS, and the search ended after 4 takes.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_search_take_starts_after_the_last_ones_release_has_died_away() {
        let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
        let r = rig_with_tail("tail", None, |_| {}, Some(Tail { seconds: 1.5, heads: heads.clone() }));
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 9, "name": "tail"}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        let heads = heads.lock().unwrap().clone();
        assert!(heads.len() >= 3, "{heads:?}: {job:#}");
        for (i, h) in heads.iter().enumerate().skip(1) {
            assert!(*h < -65.0, "the 50 ms before take {} read {h} dBFS: {heads:?}", i + 1);
        }
        let log = std::fs::read_to_string(res["log"].as_str().unwrap()).unwrap();
        let takes: Vec<Value> = log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|l| l["take"].is_u64()).collect();
        assert!(!takes.is_empty(), "{log}");
        for t in &takes {
            assert_eq!(t["detail"]["quiet_before_take"]["quiet"], true, "{t:#}");
        }
        // The floor under the noise comes from what each take's own noise predicts for its score,
        // pooled as a root mean square, not the 0.1 dB the comparison rounds to. Seen failing
        // with Real::resolution back on that constant: the floor read 0.1.
        let floors: Vec<f64> = takes.iter().filter_map(|t| t["detail"]["floor_db"].as_f64()).collect();
        assert!(!floors.is_empty(), "{log}");
        let pooled = (floors.iter().map(|f| f * f).sum::<f64>() / floors.len() as f64).sqrt();
        let floor = res["noise"]["floor"].as_f64().unwrap();
        assert!((floor - pooled).abs() < 1e-3, "the search's floor {floor} against its takes' pooled {pooled}: {floors:?}");
        assert!(floors.iter().all(|f| *f > 0.0 && *f < 1.0), "{floors:?}");
    }

    /// One take's floor from its own levels, on a note held 1.1 s whose spectral floor sits 60 dB
    /// under h1: with h2 to h8 each 20 dB over that floor, each cell adds a frame's spread at 20 dB
    /// and h1's at 60 dB enters all seven, over the frames that do not overlap. With h2 to h8 at 3
    /// dB over the floor (synth_missing, scored but floor-bound) h1's spread still sets a floor
    /// above 0. The search's floor pools its takes' variances. Seen failing with a cell under
    /// SPREAD_FROM_DB left out of the count as well as the sum (the first rule, which needed a
    /// partial over the margin): the take at 3 dB set no floor.
    #[test]
    fn a_takes_noise_floor_comes_from_its_own_noise() {
        use ps3300_audio::{Analyzer, NoteWindow};
        let sr = 48_000u32;
        let x: Vec<f32> = (0..(1.4 * f64::from(sr)) as usize)
            .map(|i| {
                let t = i as f64 / f64::from(sr);
                if t < 0.2 { 0.0 } else { (0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32 }
            })
            .collect();
        let base = Analyzer::new(sr).analyze_note(&x, &NoteWindow { expected_midi: 57.0, start_s: 0.2, off_s: 1.3, end_s: 1.4 });
        assert!(base.is_ok(), "{:?}", base.verdict_detail);
        let at = |height: f32| {
            let mut n = base.clone();
            n.noise_floor_exact_db = Some(-60.0);
            n.harmonics_exact_db = vec![Some(-60.0 + height); n.harmonics_exact_db.len()];
            n.bands_exact_db = vec![None; n.bands_exact_db.len()];
            n
        };
        // HOP_S is 0.01 as an f32.
        let frames = (base.held_frames as f64 - 1.0) * 0.01 / f64::from(base.frame_s) + 1.0;
        assert!((frames - independent_frames(&base)).abs() < 1e-6 && frames > 10.0 && frames < 15.0, "{frames}");
        let frames = independent_frames(&base);
        let c = 20.0 / std::f64::consts::LN_10 / std::f64::consts::SQRT_2;
        let spread = |height: f64| (c * 10f64.powf(-height / 20.0)).powi(2) / frames;
        let want = (7.0 * spread(20.0) + 49.0 * spread(60.0)).sqrt() / 7.0;
        let got = take_score_sd(&[at(20.0)], &[at(20.0)]).unwrap();
        assert!((got - want).abs() < 1e-9 && got > 0.05 && got < 0.08, "{got} against {want}");
        let floor_bound = take_score_sd(&[at(20.0)], &[at(3.0)]).expect("the floor-bound cells are still scored");
        assert!((floor_bound - spread(60.0).sqrt()).abs() < 1e-9 && floor_bound > 0.0, "h1 alone: {floor_bound}");
        let mut f = NoiseFloor::default();
        assert_eq!(f.value(), 0.0);
        let one = f.observe(&[at(20.0)], &[at(20.0)]).unwrap();
        assert!((one - 2.0 * want).abs() < 1e-9, "{one}");
        f.observe(&[at(40.0)], &[at(40.0)]);
        let forty = (7.0 * spread(40.0) + 49.0 * spread(60.0)).sqrt() / 7.0;
        assert!((f.value() - 2.0 * ((want * want + forty * forty) / 2.0).sqrt()).abs() < 1e-9, "{}", f.value());
    }

    /// The floor predicts the spread it stands in for, measured as a search measures it: 20 takes
    /// of one sound (220 Hz; h2 at -20 dB, h5 at -66 dB, about 13 dB over the floor, and h10 and
    /// h13 at -50 dB under h1; held 1 s over white noise at -60 dBFS, each take its own noise), each
    /// analysed as a take is and scored on exact cells against a reference whose h2, h5 and h9-h16
    /// band sit well apart from the synth's, so each score is a fixed gap plus the take's noise.
    /// Twice the sd of the 20 scores against the floor the takes set: within 0.6 to 1.5 of it. The
    /// band's own spread, which the floor leaves out, is under 0.3 of what the harmonic rule would
    /// give it. Seen failing with each cell's spread taken from one frame, not divided by the
    /// frames that do not overlap; and with the first rule's floor (each cell's worst single frame plus
    /// h1's, averaged over the cells): both read well over the measured spread.
    #[test]
    fn the_floor_predicts_the_spread_of_its_takes() {
        use ps3300_audio::{Analyzer, NoteWindow};
        let sr = 48_000u32;
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        let db = |x: f64| 10f64.powf(x / 20.0);
        // Partials (number, level under h1 in dB) held 0.2 to 1.2 s of 1.5 s, plus `noise`.
        let tone = |partials: &[(f64, f64)], noise: &mut dyn FnMut() -> f64| -> Vec<f32> {
            (0..(1.5 * f64::from(sr)) as usize)
                .map(|i| {
                    let t = i as f64 / f64::from(sr);
                    let w = std::f64::consts::TAU * 220.0 * t;
                    let s = if (0.2..1.2).contains(&t) { 0.3 * partials.iter().map(|(k, l)| db(*l) * (k * w).sin()).sum::<f64>() } else { 0.0 };
                    (s + noise()) as f32
                })
                .collect()
        };
        let window = NoteWindow { expected_midi: 57.0, start_s: 0.2, off_s: 1.2, end_s: 1.5 };
        let an = Analyzer::new(sr);
        let reference = an.analyze_note(&tone(&[(1.0, 0.0), (2.0, -10.0), (5.0, -40.0), (10.0, -30.0), (13.0, -30.0)], &mut || 0.0), &window);
        assert!(reference.is_ok(), "{:?}", reference.verdict_detail);
        // White noise at -60 dBFS rms, by Box and Muller.
        let mut gauss = move || 1e-3 * (-2.0 * uniform().ln()).sqrt() * (std::f64::consts::TAU * uniform()).cos();
        let (mut scores, mut bands, mut band_rule, mut floor) = (Vec::new(), Vec::new(), Vec::new(), NoiseFloor::default());
        for _ in 0..20 {
            let take = an.analyze_note(&tone(&[(1.0, 0.0), (2.0, -20.0), (5.0, -66.0), (10.0, -50.0), (13.0, -50.0)], &mut gauss), &window);
            assert!(take.is_ok(), "{:?}", take.verdict_detail);
            let scored: Vec<bool> = ps3300_audio::exact_cells(&reference, &take).iter().map(|c| c.scored).collect();
            assert_eq!(scored.iter().filter(|s| **s).count(), 3, "h2, h5 and h9-h16: {scored:?}");
            scores.push(measure::exact_score(std::slice::from_ref(&reference), &[&take]).unwrap());
            let (band, band_floor) = (f64::from(take.bands_exact_db[0].unwrap()), f64::from(take.band_floors_exact_db[0].unwrap()));
            bands.push(band);
            band_rule.push(frame_spread_db(band - band_floor) / independent_frames(&take).sqrt());
            floor.observe(std::slice::from_ref(&reference), std::slice::from_ref(&take));
        }
        let sd = |v: &[f64]| {
            let mean = v.iter().sum::<f64>() / v.len() as f64;
            (v.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
        };
        let ratio = 2.0 * sd(&scores) / floor.value();
        assert!((0.6..1.5).contains(&ratio), "twice the measured sd {:.4} against the floor {:.4}: {ratio:.2}; {scores:?}", 2.0 * sd(&scores), floor.value());
        let rule = band_rule.iter().sum::<f64>() / band_rule.len() as f64;
        assert!(sd(&bands) < 0.3 * rule, "the band's spread {:.4} against the harmonic rule's {rule:.4}", sd(&bands));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_search_is_refused_before_anything_plays() {
        let r = rig("refuse", None);
        let s = &r.server;
        let nine: Vec<Value> = ["cutoff", "peak", "expand", "em_attack", "em_decay", "em_release", "reso_1", "reso_2", "reso_3"]
            .iter()
            .map(|f| json!({"field": format!("panel_1.{f}")}))
            .collect();
        let gesture = json!({"reference_wav": r.reference, "ref_start_s": 0.1, "ref_end_s": 0.9, "note": {"midi": 60}});
        for (extra, why) in [
            (json!({"params": nine}), "at most 8"),
            (json!({"params": [{"field": "panel_1.sg_mod_on"}]}), "switch or a selector"),
            (json!({"params": [{"field": "panel_1.coarse_semitones"}]}), "moves the pitch"),
            (json!({"max_takes": 121}), "120"),
            (json!({"max_takes": 8}), "a candidate needs up to 5"),
            (json!({"max_minutes": 11.0}), "max_minutes"),
            (json!({"remeasure_every": 5}), "remeasure_every"),
            (json!({"compare_gesture": gesture}), "exactly one"),
            (json!({"compare_to_reference": null}), "exactly one"),
            (json!({"compare_to_reference": null, "compare_gesture": {"reference_wav": r.reference, "ref_start_s": 0.1, "ref_end_s": 0.9,
                "trajectory": {"name": "t", "duration_ms": 500, "keyframes": []}}}), "not a trajectory"),
            (json!({"gesture_score": "level_rms_db"}), "for compare_gesture"),
            (json!({"params": [{"field": "all_panels.cutoff", "range": [0.0, 0.6], "start": 0.9}]}), "outside its range"),
            (json!({"params": [{"field": "all_panels.cutoff", "start": 0.3, "start_physical": 500.0}]}), "not both"),
            (json!({"params": [{"field": "all_panels.peak", "start_physical": 500.0}]}), "no measured curve"),
            (json!({"params": [{"field": "all_panels.cutoff", "range": [0.0, 0.3], "start_physical": 5000.0}]}), "outside its range"),
            (json!({"minutes_since_power_on": -1.0}), "minutes_since_power_on -1 is outside"),
        ] {
            let res = s.search_patch(params(&r, extra.clone())).await.unwrap();
            assert!(res.is_error == Some(true) && text(&res).contains(why), "{extra}: {}", text(&res));
        }
        let mut p = params(&r, json!({}));
        p.0.compare_to_reference.as_mut().unwrap().take.save_wav = Some("x.wav".into());
        let res = s.search_patch(p).await.unwrap();
        assert!(text(&res).contains("save_wav is refused"), "{}", text(&res));
        let mut p = params(&r, json!({}));
        p.0.compare_to_reference.as_mut().unwrap().repeats = Some(3);
        let res = s.search_patch(p).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("repeats 3 is refused in a search"), "{}", text(&res));
        // A reference that clips is refused by the search's reference reading too, before a take.
        let (mut x, sr) = wav::read_mono(&r.reference, None).unwrap();
        x.iter_mut().for_each(|v| *v = (*v * 20.0).clamp(-1.0, 1.0));
        let clipped = r.dir.join("clipped.wav");
        wav::write_mono(&clipped, &x, sr).unwrap();
        let mut p = params(&r, json!({}));
        p.0.compare_to_reference.as_mut().unwrap().reference_wav = clipped.display().to_string();
        let res = s.search_patch(p).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("the reference clips: note 1"), "{}", text(&res));
        // So is a clipped gesture reference in compare_gesture mode, whose takes are refused at
        // the same line. Seen failing with plan_gesture's clip check removed: the search started.
        let gesture = json!({"reference_wav": clipped, "ref_start_s": 0.1, "ref_end_s": 0.9, "note": {"midi": 60}});
        let res = s.search_patch(params(&r, json!({"compare_to_reference": null, "compare_gesture": gesture}))).await.unwrap();
        let t = text(&res);
        assert!(res.is_error == Some(true) && t.contains("the reference clips: the span (0.10-0.90 s") && t.contains("level path"), "{t}");
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.jobs().list().is_empty());
        assert!(s.engine().status().audition.is_none(), "nothing played");
        let logs = std::fs::read_dir(r.dir.join("search")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(logs, 0, "no log for a refused search");
    }

    /// A search takes the warm-up figure once, at its top level, where the trial log keeps it and
    /// advances it to each take. The same field inside compare_gesture is refused before anything
    /// plays, naming the field to use, and the schema says so where search_patch's clients read
    /// it. Seen failing with the refusal in plan_gesture taken out: the search started, its job
    /// listed; and with the field's doc put back: the schema did not name the top-level field.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_gesture_search_takes_minutes_since_power_on_at_its_top_level_only() {
        let r = rig("gesture-minutes", None);
        let s = &r.server;
        let gesture = json!({"reference_wav": r.reference, "ref_start_s": 0.1, "ref_end_s": 0.9, "note": {"midi": 60}, "minutes_since_power_on": 30.0});
        let res = s.search_patch(params(&r, json!({"compare_to_reference": null, "compare_gesture": gesture, "minutes_since_power_on": 30.0}))).await.unwrap();
        let t = text(&res);
        assert!(res.is_error == Some(true) && t.contains("compare_gesture.minutes_since_power_on 30 is refused in a search"), "{t}");
        assert!(t.contains("search_patch's own minutes_since_power_on"), "{t}");
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.jobs().list().is_empty(), "no job started");
        assert!(s.engine().status().audition.is_none(), "nothing played");
        let logs = std::fs::read_dir(r.dir.join("search")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(logs, 0, "no trial log for a refused search");
        let tools = Ps3300McpServer::tool_definitions();
        let schema = &tools.iter().find(|t| t.name == "search_patch").unwrap().input_schema;
        let doc = schema["$defs"]["CompareGestureParams"]["properties"]["minutes_since_power_on"]["description"].as_str().unwrap_or_default();
        assert!(doc.contains("Refused inside search_patch's compare_gesture") && doc.contains("search_patch's own minutes_since_power_on"), "{doc}");
    }

    /// A reference WAV over `server::reference_wav`'s cap is refused by both of search_patch's plans
    /// (plan_reference and plan_gesture) before a take, a job or a log. The file is the rig's own
    /// reference padded (sparse) past the cap, so its header still says the rig's length and, read
    /// unchecked, it reads as the rig's reference does. Each mode runs on a rig of its own, so a
    /// search one mode starts cannot refuse the other's. Seen failing with the size check removed
    /// from `reference_wav`: both searches started.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_search_reference_over_the_cap_is_refused_before_anything_plays() {
        let mut seen = Vec::new();
        for mode in ["compare_to_reference", "compare_gesture"] {
            let r = rig(&format!("over-cap-{mode}"), None);
            let s = &r.server;
            let huge = r.dir.join("huge.wav");
            std::fs::copy(&r.reference, &huge).unwrap();
            std::fs::OpenOptions::new().write(true).open(&huge).unwrap().set_len(crate::server::MAX_REFERENCE_WAV_BYTES + 1).unwrap();
            let p = if mode == "compare_to_reference" {
                let mut p = params(&r, json!({}));
                p.0.compare_to_reference.as_mut().unwrap().reference_wav = huge.display().to_string();
                p
            } else {
                let gesture = json!({"reference_wav": huge, "ref_start_s": 0.1, "ref_end_s": 0.9, "note": {"midi": 60}});
                params(&r, json!({"compare_to_reference": null, "compare_gesture": gesture}))
            };
            let res = s.search_patch(p).await.unwrap();
            let logs = std::fs::read_dir(r.dir.join("search")).map(|d| d.count()).unwrap_or(0);
            let quiet = s.budget().takes_used == 0 && s.jobs().list().is_empty() && s.engine().status().audition.is_none() && logs == 0;
            seen.push((mode, res.is_error == Some(true) && text(&res).contains("bytes; a reference or voice WAV is at most"), quiet, text(&res)));
        }
        assert!(seen.iter().all(|(_, refused, quiet, _)| *refused && *quiet), "each mode refused, with no take, job, sound or log: {seen:#?}");
    }

    /// A physical start goes through curves.rs, the curve apply_semantic_patch and play_trajectory
    /// use, even when the unit's profile holds a fitted curve for that panel: the same Hz gives the
    /// same knob in every tool. No tool writes fitted curves yet.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_physical_start_uses_the_curve_every_tool_uses_even_with_a_fitted_profile() {
        use ps3300_core::curve_fit::{self, Point};
        use ps3300_core::profile::{ProfileStore, UnitIdentity, UnitProfile};
        let fake = FakeSynth::new();
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let r = rig_with("profile", None, |c| c.fake_synth = Some(fake));
        r.server.engine().device_inquiry();
        let until = Instant::now() + Duration::from_secs(5);
        while r.server.engine().status().capabilities.is_none() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let c = r.server.engine().status().capabilities.expect("the fake synth answered the inquiry");
        // LEFT's filter reads 1.5 times the unit-wide CUTOFF curve, recorded from 0.1 to 0.8.
        let pts: Vec<Point> = (1..=8).map(|i| f64::from(i) / 10.0).map(|k| Point { knob: k, value: CUTOFF.forward(k).value * 1.5 }).collect();
        let mut profile = UnitProfile::new(UnitIdentity::new(c.identity, &c.manufacturer, c.family, c.member, c.version));
        profile.record_curve(curve_fit::fit("cutoff", 0, &pts).unwrap());
        let store = ProfileStore::new(r.dir.join("profiles"));
        store.save(&profile).unwrap();
        let s = r.server.clone();

        // The search plays C4 (60), so the shipped law is the one read on that key: 0.5 is 4100 Hz.
        let hz = ps3300_core::curves::cutoff_on_key(60).forward(0.5).value;
        let shipped = ps3300_core::codec::unit_to_cc(0.5);
        let fitted = ps3300_core::codec::unit_to_cc(profile.curves[0][0].inverse(hz).knob as f32);
        assert!(fitted + 3 < shipped, "the fitted curve would need a lower knob: {fitted} against {shipped}");
        let knobs = json!([
            {"field": "panel_1.cutoff", "start_physical": hz},
            {"field": "panel_2.cutoff", "start_physical": hz},
        ]);
        let v = json_of(&s.search_patch(params(&r, json!({"params": knobs, "max_takes": 9}))).await.unwrap());
        let _ = s.jobs().cancel(v["job_id"].as_str().unwrap());
        let start = |i: usize| v["knobs"][i]["start"].as_f64().map(|k| ps3300_core::codec::unit_to_cc(k as f32));
        for i in 0..2 {
            assert_eq!(start(i), Some(shipped), "knob {i} starts where curves.rs puts {hz} Hz: {v:#}");
            assert_eq!(v["knobs"][i]["from"]["curve"], "curves.rs", "{v:#}");
            assert!(v["knobs"][i]["physical"].get("curve").is_none(), "the start's reading comes from curves.rs too: {v:#}");
        }
    }

    /// A cutoff asked in Hz starts the search on the knob that gives it on the key the search
    /// plays, and the start and the trial log's first line read it back on that key: 4100 Hz is
    /// 0.5 on C4 (60), the reference note's key, where the A3 table puts it near 0.52. The key is
    /// the gesture's note or the first reference note, folded as the synth gets it. The
    /// case here is a key other than 57.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_physical_cutoff_start_is_read_on_the_key_the_search_plays() {
        use ps3300_core::codec::unit_to_cc;
        let r = rig("start-key", None);
        let s = &r.server;
        let knobs = json!([{"field": "panel_1.cutoff", "start_physical": 4100.0}]);
        let v = json_of(&s.search_patch(params(&r, json!({"params": knobs, "max_takes": 9, "minutes_since_power_on": 30.0}))).await.unwrap());
        let _ = s.jobs().cancel(v["job_id"].as_str().unwrap());
        let k = &v["knobs"][0];
        assert_eq!(k["start"].as_f64().map(|x| unit_to_cc(x as f32)), Some(unit_to_cc(0.5)), "{v:#}");
        assert_ne!(unit_to_cc(0.5), unit_to_cc(CUTOFF.inverse(4100.0).knob as f32), "the A3 table gives another knob");
        assert_eq!((k["from"]["key"].as_u64(), k["physical"]["key"].as_u64()), (Some(60), Some(60)), "{v:#}");
        // The start sits on CC 64 (0.504), which C4's table reads as 4173 Hz, a 7-bit step over 4100.
        let on_c4 = ps3300_core::curves::cutoff_on_key(60).forward(k["start"].as_f64().unwrap()).value;
        let hz = k["physical"]["value"].as_f64().unwrap();
        assert!((hz / on_c4 - 1.0).abs() < 1e-4 && (hz / 4100.0 - 1.0).abs() < 0.02, "{hz} against {on_c4}: {v:#}");
        let log = std::fs::read_to_string(v["log"].as_str().unwrap()).unwrap();
        let head: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        assert_eq!((head["knobs"][0]["physical"]["key"].as_u64(), head["minutes_since_power_on"].as_f64()), (Some(60), Some(30.0)), "{head:#}");
        let key_of = |extra: Value| search_key(&params(&r, extra).0);
        let notes = |keys: &[u8]| {
            let notes: Vec<Value> = keys.iter().map(|&k| json!({"midi": k, "ref_start_s": 0.2, "ref_end_s": 0.9})).collect();
            json!({"compare_to_reference": {"reference_wav": r.reference, "notes": notes}})
        };
        assert_eq!(key_of(notes(&[83, 60])), 83, "the first reference note");
        assert_eq!(key_of(notes(&[30])), 54, "folded into 48 to 96");
        let gesture = json!({"reference_wav": r.reference, "ref_start_s": 0.1, "ref_end_s": 0.9, "note": {"midi": 71}});
        assert_eq!(key_of(json!({"compare_to_reference": null, "compare_gesture": gesture})), 71);
    }

    /// A search that plays one panel asks the MIDI mode through `MidiMode::of` and, in
    /// single-channel mode, is refused with the front-panel steps before anything plays.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_panel_search_in_single_channel_mode_is_refused_before_anything_plays() {
        let r = rig_with("single", None, |c| c.layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel: false });
        let s = &r.server;
        let reference = json!({"reference_wav": r.reference, "notes": [{"midi": 60, "ref_start_s": 0.2, "ref_end_s": 0.9, "hold_ms": 400}],
            "gap_ms": 200, "panel": 2});
        let gesture = json!({"reference_wav": r.reference, "ref_start_s": 0.1, "ref_end_s": 0.9, "note": {"midi": 60, "panel": 2}});
        for extra in [json!({"compare_to_reference": reference}), json!({"compare_to_reference": null, "compare_gesture": gesture})] {
            let res = s.search_patch(params(&r, extra.clone())).await.unwrap();
            assert!(res.is_error == Some(true) && text(&res) == crate::server::PANEL_NEEDS_MULTI_CHANNEL, "{extra}: {}", text(&res));
        }
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.jobs().list().is_empty());
        assert!(s.engine().status().audition.is_none(), "nothing played");
        // The same search on all panels runs in single-channel mode.
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 9}))).await.unwrap());
        let _ = s.jobs().cancel(v["job_id"].as_str().unwrap());
    }

    /// A trajectory starting under a search would rewrite the searched knobs under its takes every
    /// tick, so a take made then scores the trajectory's sound: the search stops, naming it, and
    /// does not set its best patch over the trajectory.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_trajectory_starting_under_a_search_stops_it() {
        let r = rig("trajectory", None);
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 30}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let until = Instant::now() + Duration::from_secs(20);
        while s.budget().takes_used < 2 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(s.budget().takes_used >= 2, "the search is taking");
        let sweep: ps3300_core::trajectory::TrajectorySpec = serde_json::from_value(json!({"name": "sweep", "duration_ms": 3000,
            "keyframes": [{"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.05}}}]}))
        .unwrap();
        s.engine().play_trajectory(&sweep).unwrap();
        let job = ended(s, &id).await;
        let res = &job["result"]["content"];
        let why = res["stop_reason"].as_str().unwrap_or_default();
        assert!(why.starts_with("the search stopped") && why.contains("trajectory sweep started under it"), "{res:#}");
        assert!(res["live_patch"].as_str().unwrap().starts_with("not set"), "{res:#}");
        s.engine().stop_and_panic();
    }

    /// A searched knob turned on the synth would hold every later candidate at it, so the search
    /// stops, names it, and leaves it where the person turned it as the rest goes to the best patch.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_searched_knob_turned_on_the_synth_stops_the_search() {
        use ps3300_core::cc::panel::DLPF_CUTOFF;
        const LEFT: ps3300_core::hardware::CcTarget = ps3300_core::hardware::CcTarget::Panel(0);
        let r = rig("turned", None);
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 30}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let until = Instant::now() + Duration::from_secs(20);
        while s.budget().takes_used < 2 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(s.budget().takes_used >= 2, "the search is taking");
        s.engine().write(|st| {
            st.set_cc_live(LEFT, DLPF_CUTOFF, 20);
            st.set_by_hand(LEFT, DLPF_CUTOFF);
            st.hands.take(LEFT, DLPF_CUTOFF);
        });
        let job = ended(s, &id).await;
        let res = &job["result"]["content"];
        let why = res["stop_reason"].as_str().unwrap_or_default();
        assert!(why.starts_with("the search stopped") && why.contains("it moves panel_1.cutoff, which the person took"), "{res:#}");
        assert!(res["live_patch"].as_str().unwrap().starts_with("set to the best patch but for panel_1.cutoff"), "{res:#}");
        assert_eq!(s.engine().live_patch().get(LEFT, DLPF_CUTOFF), 20);
        s.engine().stop_and_panic();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_take_needs_the_lease_and_is_charged_to_the_governor() {
        let budget = Budget { takes: 5, ..Budget::default() };
        let r = rig("lease", Some(budget));
        let s = &r.server;
        let other = Claimant { id: 999_999, label: "MCP session 999999 (other)".into() };
        s.engine().claim_control(&other, true, Duration::ZERO).unwrap();
        let res = s.search_patch(params(&r, json!({}))).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("other"), "{}", text(&res));
        assert!(s.jobs().list().is_empty());
        s.engine().release_control(other.id);

        // The governor allows 5 takes: the seed's 4, and then too few for a candidate and its
        // confirmation, so the search stops before one, naming the governor.
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 30}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        assert_eq!(job["state"], "done", "{job:#}");
        assert_eq!(res["takes_used"], 4, "{res:#}");
        assert_eq!(s.budget().takes_used, 4, "every take was charged");
        assert!(res["stop_reason"].as_str().unwrap().starts_with("governor: its budget has room for 1"), "{res:#}");
    }

    /// The governor's sound budget binds before its take count: 3 s of sound holds the seed's
    /// four takes of 0.6 s (400 ms held, 200 ms gap) and one more. The search stops before a
    /// candidate, naming the governor, and settles. It once counted takes only, started a
    /// candidate, and ended on admit's refusal partway through, unsettled.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_search_stops_before_a_candidate_when_the_sound_budget_binds() {
        let budget = Budget { sound: Duration::from_secs(3), ..Budget::default() };
        let r = rig("sound", Some(budget));
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 30}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        assert_eq!(job["state"], "done", "{job:#}");
        assert_eq!(res["takes_used"], 4, "no candidate was started: {res:#}");
        assert!(res["stop_reason"].as_str().unwrap().starts_with("governor: its budget has room for 1"), "{res:#}");
        assert_eq!(s.budget().sound_used_s, 3, "four takes of 0.6 s, rounded up: {:?}", s.budget());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_search_takes_batches_from_its_own_session_only() {
        let r = rig("agent", None);
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"strategy": "agent", "max_takes": 30}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let propose = |server: &Ps3300McpServer, candidates: Value, finish: bool| {
            let p = SearchProposeParams { job_id: id.clone(), candidates: serde_json::from_value(candidates).unwrap(), finish: Some(finish) };
            let server = server.clone();
            async move { server.search_propose(Parameters(p)).await.unwrap() }
        };
        let other = s.new_session();
        let res = propose(&other, json!([{"all_panels.cutoff": 0.2}]), false).await;
        assert!(res.is_error == Some(true) && text(&res).contains("only that session"), "{}", text(&res));
        let res = SearchProposeParams { job_id: "job-77".into(), candidates: vec![], finish: None };
        let res = s.search_propose(Parameters(res)).await.unwrap();
        assert!(text(&res).contains("no agent search"), "{}", text(&res));

        let v = json_of(&propose(s, json!([{"all_panels.cutoff": 0.2}, {"all_panels.cutoff": 0.55}]), false).await);
        assert_eq!(v["results"][0]["verdict"], "accepted", "{v:#}");
        assert_eq!(v["results"][1]["verdict"], "not_better", "{v:#}");
        assert_eq!(cc(&v["search"]["incumbent"]["all_panels.cutoff"]), ps3300_core::codec::unit_to_cc(0.2));
        let used = v["search"]["takes_used"].clone();
        let res = propose(s, json!([{"all_panels.cutoff": 0.9}]), false).await;
        assert!(text(&res).contains("outside its range") && text(&res).contains("Nothing was played"), "{}", text(&res));
        let v = json_of(&propose(s, json!([]), true).await);
        assert_eq!((v["finished"].clone(), v["search"]["takes_used"].clone()), (json!(true), used), "the refused batch played nothing");
        let job = ended(s, &id).await;
        let res = &job["result"]["content"];
        assert_eq!((res["strategy"].as_str(), res["improved"].as_bool()), (Some("agent"), Some(true)), "{res:#}");
        assert!(res["stop_reason"].as_str().unwrap().contains("agent finished"));
        let res = propose(s, json!([{"all_panels.cutoff": 0.3}]), false).await;
        assert!(text(&res).contains("no agent search"), "an ended search takes no batch: {}", text(&res));
    }

    /// Two takes whose h2 sits 0.04 dB apart on a tilted spectrum. compare_to_reference rounds
    /// each cell to 0.1 dB, so a score from its cells moves by 0 or 0.1 over the cells scored; the
    /// search's score moves by the 0.04.
    #[test]
    fn the_reference_score_resolves_less_than_the_reported_step() {
        use ps3300_audio::{Analyzer, NoteWindow};
        let sr = 48_000u32;
        let note = |h2_db: f64| -> NoteAnalysis {
            let gains = [(1.0, 0.0), (2.0, h2_db), (3.0, -20.0), (4.0, -31.0), (5.0, -38.0)];
            let x: Vec<f32> = (0..3 * sr as usize)
                .map(|i| {
                    let t = i as f64 / f64::from(sr);
                    if t < 0.2 {
                        return 0.0;
                    }
                    let s: f64 = gains.iter().map(|(k, g)| 10f64.powf(g / 20.0) * (2.0 * std::f64::consts::PI * 220.0 * k * t).sin()).sum();
                    (0.3 * s) as f32
                })
                .collect();
            Analyzer::new(sr).analyze_note(&x, &NoteWindow { expected_midi: 57.0, start_s: 0.2, off_s: 2.7, end_s: 3.0 })
        };
        let reference = vec![note(-12.0)];
        let (a, parts, _) = reference_parts(&reference, &[note(-13.02)]);
        let (b, _, _) = reference_parts(&reference, &[note(-12.98)]);
        let scored = parts.iter().filter(|p| p.scored).count();
        assert!(scored >= 3, "{parts:?}");
        let moved = a.unwrap() - b.unwrap();
        let want = 0.04 / scored as f64;
        assert!((moved - want).abs() < 0.002, "the score moved {moved}, the h2 move over {scored} cells is {want}");
    }

    /// Two takes that match the reference on h2 to h8 and differ only above h8: one as bright as
    /// the reference, one 20 dB duller from h9 up. The search scored h2 to h8 alone and could not
    /// tell them apart; the bands above h8 are parts of its score now.
    #[test]
    fn the_search_score_hears_above_the_8th_harmonic() {
        use ps3300_audio::{Analyzer, NoteWindow};
        let sr = 48_000u32;
        let note = |above_h8_db: f64| -> NoteAnalysis {
            let mut seed = 5u32;
            let x: Vec<f32> = (0..(1.4 * f64::from(sr)) as usize)
                .map(|i| {
                    let t = i as f64 / f64::from(sr);
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let hiss = 1e-5 * ((seed >> 8) as f64 / f64::from(1u32 << 24) * 2.0 - 1.0);
                    if t < 0.2 {
                        return hiss as f32;
                    }
                    let s: f64 = (1..=60u32)
                        .map(|k| {
                            let gain = if k > 8 { 10f64.powf(above_h8_db / 20.0) } else { 1.0 };
                            gain / f64::from(k) * (2.0 * std::f64::consts::PI * 220.0 * f64::from(k) * t).sin()
                        })
                        .sum();
                    (0.2 * s + hiss) as f32
                })
                .collect();
            Analyzer::new(sr).analyze_note(&x, &NoteWindow { expected_midi: 57.0, start_s: 0.2, off_s: 1.3, end_s: 1.4 })
        };
        let reference = vec![note(0.0)];
        let (same, _, _) = reference_parts(&reference, &[note(0.0)]);
        let (dull, parts, bands) = reference_parts(&reference, &[note(-20.0)]);
        let (same, dull) = (same.unwrap(), dull.unwrap());
        assert!(same < 0.2, "the reference against itself: {same}");
        assert!(dull > same + 3.0, "20 dB duller above h8 scores worse: {dull} against {same}, parts {parts:?}");
        assert!(bands >= 2, "the bands above h8 are scored parts: {parts:?}");
    }

    /// The panels of a detuned multi-panel patch differ; an all_panels knob would set all three to
    /// LEFT's value before the first take. Refused with the values, unless start is given.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_all_panels_knob_over_panels_that_differ_is_refused_before_anything_plays() {
        let r = rig("differ", None);
        let s = &r.server;
        s.engine().write(|st| {
            let mut sem = st.semantic();
            sem.panels[1].cutoff = 0.42;
            sem.panels[2].cutoff = 0.61;
            st.set_sound_live(&sem)
        });
        // The live patch holds what the synth was sent, on the 7-bit grid.
        let live = s.engine().read(|st| st.semantic());
        let (centre, right) = (live.panels[1].cutoff, live.panels[2].cutoff);
        assert!((centre - 0.42).abs() < 0.008 && (right - 0.61).abs() < 0.008, "{centre} {right}");
        let res = s.search_patch(params(&r, json!({"params": [{"field": "all_panels.cutoff", "range": [0.0, 0.7]}]}))).await.unwrap();
        let t = text(&res);
        assert!(res.is_error == Some(true), "{t}");
        assert!(t.contains(&format!("CENTER {centre:.3}, RIGHT {right:.3}")) && t.contains("panel_2.cutoff"), "{t}");
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.jobs().list().is_empty());
        assert_eq!(s.engine().read(|st| st.semantic().panels[2].cutoff), right, "nothing was overwritten");
        // With start the three are set alike on purpose, and the reply says what they were.
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 9}))).await.unwrap());
        let _ = s.jobs().cancel(v["job_id"].as_str().unwrap());
        let replaced = v["knobs"][0]["replaces_panel_values"].as_array().unwrap();
        assert!((replaced[2].as_f64().unwrap() - f64::from(right)).abs() < 1e-6, "{v:#}");
    }

    /// A take the measurement guard stops at the clip level is that candidate's, not the search's:
    /// the candidate is skipped, unscored and logged with the guard's stop, and the search goes on
    /// to its end and sets its best patch. Seen failing with the skip taken out of
    /// `ReferenceObjective::measure_take`: the search stopped at the trip.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_clipped_candidate_is_skipped_and_the_search_goes_on() {
        // The seed takes 4; the 5th key is the first candidate's.
        let r = rig_full("clip", None, |_| {}, None, Some(5));
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 14, "name": "clip"}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        assert_eq!(job["state"], "done", "{job:#}");
        let why = res["stop_reason"].as_str().unwrap_or_default();
        assert!(!why.starts_with("the search stopped"), "{res:#}");
        let log = std::fs::read_to_string(res["log"].as_str().unwrap()).unwrap();
        let lines: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let skipped: Vec<usize> = (0..lines.len()).filter(|&i| lines[i]["detail"]["level_guard"]["panic"] == "sent").collect();
        assert_eq!(skipped.len(), 1, "{log}");
        let at = &lines[skipped[0]];
        assert_eq!(at["kind"], "candidate", "the loud key is a candidate's take, not the seed's: {log}");
        let said = at["detail"]["error"].as_str().unwrap_or_default();
        assert!(at["score"].is_null() && said.starts_with("skipped: Level guard stopped search_patch take"), "{at}");
        assert!(lines[skipped[0] + 1..].iter().any(|l| l["take"].is_u64() && l["score"].is_number()), "the search took on: {log}");
        assert_eq!(res["live_patch"], "set to the best patch", "{res:#}");
        assert_eq!(s.engine().panic_count(), 1, "the guard's PANIC only");
    }

    /// The same for a compare_gesture search: a take the measurement guard stops at the clip
    /// level skips that candidate, and the search goes on to its end. Seen failing with the skip
    /// taken out of `GestureObjective::measure_take`: the search stopped at the trip.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_clipped_candidate_is_skipped_in_a_gesture_search_too() {
        // One key a take: the seed's takes, then the first candidate's. The seed is taken again
        // only at re-measures after a candidate has replaced it (`Search::remeasure_seed`), so the
        // key after the seed's is still a candidate's; the kind check below fails if it is not.
        let r = rig_full("clip-gesture", None, |_| {}, None, Some(search::SEED_TAKES + 1));
        let s = &r.server;
        let gesture = json!({"reference_wav": r.reference, "ref_start_s": 0.2, "ref_end_s": 0.9, "note": {"midi": 60, "hold_ms": 700}});
        let extra = json!({"compare_to_reference": null, "compare_gesture": gesture, "max_takes": 14, "name": "clip gesture"});
        let v = json_of(&s.search_patch(params(&r, extra)).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        assert_eq!(job["state"], "done", "{job:#}");
        let why = res["stop_reason"].as_str().unwrap_or_default();
        assert!(!why.starts_with("the search stopped"), "{res:#}");
        let log = std::fs::read_to_string(res["log"].as_str().unwrap()).unwrap();
        let lines: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let skipped: Vec<usize> = (0..lines.len()).filter(|&i| lines[i]["detail"]["level_guard"]["panic"] == "sent").collect();
        assert_eq!(skipped.len(), 1, "{log}");
        let at = &lines[skipped[0]];
        assert_eq!(at["kind"], "candidate", "the loud key is a candidate's take, not the seed's: {log}");
        let said = at["detail"]["error"].as_str().unwrap_or_default();
        assert!(at["score"].is_null() && said.starts_with("skipped: Level guard stopped search_patch take"), "{at}");
        assert!(lines[skipped[0] + 1..].iter().any(|l| l["take"].is_u64() && l["score"].is_number()), "the search took on: {log}");
        let bands = json!([[20.0, 200.0], [400.0, 8000.0]]);
        let per_band = |l: &Value| l["detail"]["level_bands_hz"] == bands && l["detail"]["band_level_rms_db"].as_array().is_some_and(|a| a.len() == 2 && a.iter().all(Value::is_number));
        assert!(lines.iter().filter(|l| l["score"].is_number()).all(per_band), "each scored take carries the level per band: {log}");
        assert_eq!(res["live_patch"], "set to the best patch", "{res:#}");
        assert_eq!(s.engine().panic_count(), 1, "the guard's PANIC only");
    }

    /// The search goes on past a clipped take only when the guard's PANIC is the one change since
    /// the take began. A MIDI file started under the take moved the playback epoch as well, and it
    /// ends the search, as it does between takes; so does a second panic. Seen failing
    /// with `SearchWatch::restart_at` reading the panic count alone: the watch started again past
    /// the MIDI file.
    #[test]
    fn a_search_goes_on_past_the_guards_own_panic_only() {
        let e = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let watch = SearchWatch::new(PlaybackWatch::start(&e));
        let from = |e: &Engine| (e.panic_count(), e.playback_epoch());
        let (panics, epoch) = from(&e);
        e.stop_and_panic();
        assert!(watch.restart_at(&e, panics + 1, epoch + 1), "the guard's PANIC alone: the search goes on");
        assert_eq!(watch.now().panics(), panics + 1);
        assert_eq!(watch.now().taken_over(&e), None, "the new watch counts from the guard's PANIC");

        let (panics, epoch) = from(&e);
        e.play_sequence(ps3300_core::trajectory::NoteSequence { name: "song".into(), ..Default::default() }, 0).unwrap();
        e.stop_and_panic();
        let past_a_file = watch.restart_at(&e, panics + 1, epoch + 1);

        let (panics, epoch) = from(&e);
        e.stop_and_panic();
        e.stop_and_panic();
        let past_two_panics = watch.restart_at(&e, panics + 1, epoch + 1);
        e.shutdown();
        assert!(!past_a_file, "a MIDI file started under the take: the search stops");
        assert!(!past_two_panics, "a second panic: the search stops");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn instrument_cancelled_chain_cannot_plan_another_leg() {
        let r = rig("cancel-chain", None);
        let s = &r.server;
        let legs = ["leg-a", "leg-b"].into_iter().map(|name| params(&r, json!({"name":name,"max_takes":30})).0).collect();
        let v = json_of(&s.search_chain(Parameters(SearchChainParams { legs })).await.unwrap());
        assert_eq!(v["legs_total"], 2);
        let id = v["job_id"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while s.engine().status().audition.is_none() { tokio::task::yield_now().await; }
        }).await.unwrap();
        s.jobs().cancel(id);
        s.engine().panic_confirmed(Duration::from_secs(1)).unwrap();
        let result = ended(s, id).await;
        assert_eq!(result["state"], "cancelled", "{result}");
        assert_eq!(result["live"]["legs_run"], 0);
        assert_eq!(std::fs::read_dir(r.dir.join("search")).unwrap().count(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_search_applies_nothing_and_says_so() {
        let r = rig("cancel", None);
        let s = &r.server;
        let v = json_of(&s.search_patch(params(&r, json!({"max_takes": 30}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        for _ in 0..300 {
            if s.jobs().get(&id).unwrap()["live"]["takes_used"].as_u64() >= Some(5) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // What cancel_job does.
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        let res = &job["result"]["content"];
        assert!(res["live_patch"].as_str().unwrap().starts_with("not set: a panic"), "{res:#}");
        assert!(res["stop_reason"].as_str().unwrap().to_lowercase().contains("panic"), "{res:#}");
    }
}
