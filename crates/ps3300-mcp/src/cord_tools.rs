//! verify_cords: check by ear that the patch cords the person says are in are in. It sits on its own router
//! (`cord_router`), joined to the main one in `server.rs`.
//!
//! The hardware does not report cords. For each cord into a PSU-3301 input, `JackId::capability` (in
//! `ps3300_core::cables`) says how to switch the cord's path in and out with everything else held: the jack's depth
//! knob (EXT FREQ, EXT CUTOFF), the resonator coming in (EXT PEAK FREQ), or, where nothing on the panel reaches the
//! path (EXT ATTACK, EXT RELEASE), the same note on another panel with no cord in that jack. The job plays the
//! destination panel alone on a plain probe voice, control and probe takes in turn, measures each with the
//! measure path (`measure::run_since`, the one measure uses), and calls the cord plugged, unplugged or
//! unclear with `call_feature` and `call_cord`.
//!
//! Every take passes `admit` on the job's clone as a recording, so it needs the lease and is charged to the
//! governor, and names itself on the strip as measure, which the window reads as MEASURING (`RECORDING_TOOLS`). The job records
//! one undo point with the first probe write. A changed checklist (including junction feeds and twin
//! inputs) invalidates the comparison. Finish the current take, discard all verdicts and start no more.
//! Only the sound goes back, and only while control, the MIDI route, playback and our last write
//! still agree. PANIC, cancellation, takeover or another sound edit veto that write too.
//! Read the whole edit buffer before probing, before the CC return and after the drain.
//! Never send a saved dump. A missing or inconsistent reply ends the job without a retry.
//! Simulate every interrupted CC round trip before taking a single note. A probe that
//! would round even one original setting must leave the instrument alone.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ps3300_audio::{Analyzer, NoteAnalysis};
use ps3300_core::cables::{
    self, CordVerdict, Feature, FeatureCall, JackCapability, JackId, MG1_PROBE_FREQ, MG2_PROBE_FREQ, PROBE_DEPTH, Probe, SourceKind,
    VirtualCable,
};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::{HardwarePatch, SynthEngineState};
use ps3300_midi::operation::Operation;
use ps3300_midi::ProgramImage;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::jobs::JobFuture;
use crate::measure::{self, PlannedNote, TakeOptions};
use crate::server::{MidiMode, Ps3300McpServer, Use, fail, ok};

/// Most cords one call probes.
pub const MAX_CORDS: usize = 6;
/// Takes on each side of a cord: at least `cables::MIN_TAKES_PER_SIDE`, at most this.
pub const MAX_TAKES_PER_SIDE: u32 = 4;
const DEFAULT_KEY: u8 = 60;
const DEFAULT_HOLD_MS: u64 = 1000;
/// The vibrato reading needs 60 held frames 10 ms apart after an 85 ms analysis frame.
const MIN_HOLD_MS: u64 = 800;
const MAX_HOLD_MS: u64 = 3000;
/// Silence after each note: room for the probe voice's 50 ms release.
const GAP_MS: u64 = 300;
/// After a note on an EXT RELEASE probe: room for a release several times the probe's 150 ms.
const RELEASE_GAP_MS: u64 = 1200;
/// Wall time a take uses beyond its sound: the recorder's 250 ms pre-roll and 150 ms tail in `measure.rs`,
/// rounded up for the analysis.
const TAKE_OVERHEAD: Duration = Duration::from_millis(600);
/// Brightness frames start this long after the onset and end this long before note-off.
const EDGE_S: f32 = 0.05;
/// Mixer volume for the panel a take plays: the mixer's default.
const PROBE_VOLUME: f32 = 100.0 / 127.0;

const STOPPED: &str = "verify_cords stopped: a panic since it started (cancel_job, STOP, or the person at the workstation took control)";
const CHANGED: &str = "The cord checklist changed. All verdicts were discarded. Review the current routes and start a new check.";
const RESTORE_SCOPE: &str = "The job refuses a probe if its 7-bit CC return would round a 10-bit setting. Only return_verified=true confirms a fresh, byte-for-byte match of the original edit buffer.";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyCordsParams {
    /// Up to 6 cords by ID from suggest_patch_cables or get_synth_status_and_patch. IDs can select
    /// unmarked rows. Omit for all marked rows. A checklist change invalidates the entire run.
    #[serde(default)]
    pub cable_ids: Option<Vec<String>>,
    /// Takes on each side, control and probe, for each cord: 2 to 4. Default 2. More takes narrow the margin.
    #[serde(default)]
    pub takes_per_side: Option<u32>,
    /// The depth knob a probe of EXT FREQUENCY or EXT CUT OFF sets (sg_mod_ext, cutoff_mod_ext), 0.05 to 1. Default
    /// 0.5. The EXT jacks' response is not measured on this unit; lower it if the probe loses the note.
    #[serde(default)]
    pub depth: Option<f32>,
    /// The key each take holds, MIDI 48 to 96. Default 60. The probe voice is at 8', so it sounds an octave down.
    #[serde(default)]
    pub key: Option<u8>,
    /// How long each note is held, 800 to 3000 ms. Default 1000.
    #[serde(default)]
    pub hold_ms: Option<u64>,
    /// Audio input to record, by name or part of it. Default: the open Synth audio input; with none open the call is
    /// refused. Any other input needs Allow recording in the window.
    #[serde(default)]
    pub input_device: Option<String>,
    /// Input channel to record, 1-based. Default: the synth's, or 1 on another device. Any channel but the
    /// synth's needs input_device too.
    #[serde(default)]
    pub input_channel: Option<u16>,
}

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

/// One cord a probe can check.
#[derive(Debug, Clone)]
struct CordPlan {
    cable: VirtualCable,
    capability: JackCapability,
    probe: Probe,
    /// 0-based panel the cord goes into.
    panel: usize,
    /// 0-based panel the control takes play: the same panel, or a Twin's other panel.
    control_panel: usize,
    /// The output that feeds the cord, through a junction if need be.
    source: Option<JackId>,
    source_kind: SourceKind,
    gap_ms: u64,
}

/// The same jack on another panel (1-based), for the jacks a Twin probe reads.
fn same_jack_on(jack: JackId, panel: u8) -> Option<JackId> {
    match jack {
        JackId::ExtAttackControl(_) => Some(JackId::ExtAttackControl(panel)),
        JackId::ExtReleaseControl(_) => Some(JackId::ExtReleaseControl(panel)),
        _ => None,
    }
}

/// Plan one cord, or say why it cannot be probed.
fn plan_cord(cable: &VirtualCable, all: &[VirtualCable]) -> Result<CordPlan, String> {
    if cable.to.is_junction() {
        return Err("it goes into a junction, which feeds whatever is plugged into the multiple; check the cord out of the multiple".into());
    }
    let Some(capability) = cable.to.capability() else {
        return Err(format!("{} is not a PSU-3301 input, and only those have a probe", cable.to.label()));
    };
    let Some(probe) = capability.probe else {
        return Err(format!("no probe for {}: {}", cable.to.label(), capability.no_probe.unwrap_or("none")));
    };
    let panel = usize::from(cable.to.panel().unwrap_or(1).clamp(1, 3) - 1);
    let control_panel = match probe {
        Probe::Twin => (0..3u8)
            .filter(|&q| usize::from(q) != panel)
            .find(|&q| {
                let twin = same_jack_on(cable.to, q + 1);
                !all.iter().any(|c| Some(c.to) == twin)
            })
            .map(usize::from)
            .ok_or_else(|| {
                format!("every other panel has a cord in its own {} too, so no panel can play the control", cable.to.label())
            })?,
        _ => panel,
    };
    let source = cables::source_of(cable, all);
    Ok(CordPlan {
        cable: cable.clone(),
        capability,
        probe,
        panel,
        control_panel,
        source,
        source_kind: source.map_or(SourceKind::MayRest, JackId::source_kind),
        gap_ms: if matches!(cable.to, JackId::ExtReleaseControl(_)) { RELEASE_GAP_MS } else { GAP_MS },
    })
}

/// The live patch with one take's probe voice: `play` (0-based) on the probe voice, the path in or out, the
/// source's modulator at its probe rate, and the mixer passing `play` alone.
fn take_patch(original: &SemanticPatch, plan: &CordPlan, probe_side: bool, depth: f32) -> (SemanticPatch, usize) {
    let mut sem = *original;
    let play = if probe_side { plan.panel } else { plan.control_panel };
    cables::probe_voice(&mut sem.panels[play], plan.cable.to);
    plan.probe.set(&mut sem.panels[play], probe_side, depth);
    match plan.source {
        Some(JackId::Mg1Out(q)) => sem.panels[usize::from(q.clamp(1, 3) - 1)].mg1_freq = MG1_PROBE_FREQ,
        Some(JackId::Mg2Out(q)) => sem.panels[usize::from(q.clamp(1, 3) - 1)].mg2_freq = MG2_PROBE_FREQ,
        _ => {}
    }
    let m = &mut sem.mixer;
    (m.ch1_on, m.ch2_on, m.ch3_on) = (play == 0, play == 1, play == 2);
    match play {
        0 => m.ch1_volume = PROBE_VOLUME,
        1 => m.ch2_volume = PROBE_VOLUME,
        _ => m.ch3_volume = PROBE_VOLUME,
    }
    (sem, play)
}

// ---------------------------------------------------------------------------
// Readings
// ---------------------------------------------------------------------------

/// What one take measured, for every feature a signature can ask for.
#[derive(Debug, Clone, Default)]
struct Readings {
    verdict: &'static str,
    pitch: Option<f64>,
    wobble: Option<f64>,
    brightness: Option<f64>,
    spread: Option<f64>,
    attack: Option<f64>,
    release: Option<f64>,
}

impl Readings {
    fn get(&self, f: Feature) -> Option<f64> {
        match f {
            Feature::PitchCents => self.pitch,
            Feature::PitchWobbleCents => self.wobble,
            Feature::BrightnessCents => self.brightness,
            Feature::BrightnessSpreadCents => self.spread,
            Feature::AttackLog2Ms => self.attack,
            Feature::ReleaseLog2Ms => self.release,
        }
    }
}

/// The value at quantile `q` of sorted `v`.
fn quantile(v: &[f64], q: f64) -> f64 {
    let i = ((v.len() - 1) as f64 * q).round() as usize;
    v[i.min(v.len() - 1)]
}

/// Median of a centroid track in cents (1200 log2 Hz), and the 10th to 90th percentile spread after a straight line
/// through it is taken out. None with fewer than 5 frames.
fn brightness(track: &[f32]) -> Option<(f64, f64)> {
    let cents: Vec<f64> = track.iter().filter(|c| **c > 0.0).map(|c| 1200.0 * f64::from(*c).log2()).collect();
    if cents.len() < 5 {
        return None;
    }
    let n = cents.len() as f64;
    let mx = (n - 1.0) / 2.0;
    let my = cents.iter().sum::<f64>() / n;
    let sxy: f64 = cents.iter().enumerate().map(|(i, y)| (i as f64 - mx) * (y - my)).sum();
    let sxx: f64 = (0..cents.len()).map(|i| (i as f64 - mx).powi(2)).sum();
    let slope = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    let mut residual: Vec<f64> = cents.iter().enumerate().map(|(i, y)| y - my - slope * (i as f64 - mx)).collect();
    residual.sort_by(f64::total_cmp);
    let mut sorted = cents;
    sorted.sort_by(f64::total_cmp);
    Some((quantile(&sorted, 0.5), quantile(&residual, 0.9) - quantile(&residual, 0.1)))
}

/// Every feature of one analysed note. A reading the analysis could not make is None: pitch needs a tracked
/// fundamental, brightness an onset, the envelope times their own readings.
fn readings(a: &NoteAnalysis, samples: &[f32], sample_rate: u32, hold_ms: u64) -> Readings {
    let log2_ms = |ms: Option<f32>| ms.map(|m| f64::from(m.max(1.0)).log2());
    let tracked = a.measured_hz.is_some();
    let (brightness, spread) = a
        .onset_s
        .and_then(|on| {
            let track = Analyzer::new(sample_rate).centroid_track(samples, on + EDGE_S, on + hold_ms as f32 / 1000.0 - EDGE_S);
            brightness(&track)
        })
        .unzip();
    Readings {
        verdict: a.verdict,
        pitch: a.cents_off.filter(|_| tracked).map(f64::from),
        wobble: a.vibrato.as_ref().map(|v| f64::from(v.depth_cents)),
        brightness,
        spread,
        attack: log2_ms(a.attack_ms),
        release: log2_ms(a.release_ms),
    }
}

// ---------------------------------------------------------------------------
// The job
// ---------------------------------------------------------------------------

/// History catches edits followed by Undo. Live CCs and checklist ticks can change without history.
struct Snapshot {
    patch: HardwarePatch,
    revision: u64,
    loaded: u64,
    cord_revision: u64,
}

impl Snapshot {
    fn read(s: &SynthEngineState) -> Self {
        Self {
            patch: s.live_patch.clone(),
            revision: s.history.revision(),
            loaded: s.sounds_loaded,
            cord_revision: s.cord_revision(),
        }
    }

    fn checklist_changed(&self, s: &SynthEngineState) -> bool {
        // A tick and its reversal leave identical rows. Also compare actual endpoints, since
        // an unselected row can feed a junction or occupy the twin panel's jack.
        s.cord_revision() != self.cord_revision || s.live_patch.virtual_cables != self.patch.virtual_cables
    }
}

/// Everything the job owns.
struct CordRun {
    job: Ps3300McpServer,
    plans: Vec<CordPlan>,
    skipped: Vec<Value>,
    original: SemanticPatch,
    start: Snapshot,
    route: u64,
    playback: u64,
    probe_epoch: u64,
    takes_per_side: u32,
    depth: f32,
    key: u8,
    hold_ms: u64,
    device: Option<String>,
    channel: u16,
    panics: u64,
    live: Arc<Mutex<Value>>,
}

/// How one take went.
enum Take {
    Measured(Readings),
    /// The take ran into an error that was not a stop (a preflight refusal, a recorder fault).
    Failed(String),
}

impl CordRun {
    fn sound(&self, plan: &CordPlan) -> Duration {
        Duration::from_millis(self.hold_ms + plan.gap_ms)
    }

    /// Called inside the same state lock as the write. Check only atomics and the locked state
    /// here. Admission (lease) and the initial playback status check must stay outside this lock.
    fn check_write(&self, s: &SynthEngineState, expected: &Snapshot) -> Result<(), String> {
        let engine = self.job.engine();
        if engine.panic_count() != self.panics {
            return Err(STOPPED.into());
        }
        Operation::check(engine)?;
        if engine.playback_epoch() != self.playback {
            return Err("a trajectory or MIDI playback took over the sound".into());
        }
        if engine.probe_epoch() != self.probe_epoch || engine.route_generation() != self.route {
            return Err("the control session, hardware controls, program or connection changed during verification".into());
        }
        if !s.limiter.speaker_saver || s.run_going() {
            return Err("Enable speaker saver and stop other performances before checking a cord.".into());
        }
        if s.history.revision() != expected.revision || s.sounds_loaded != expected.loaded || !s.live_patch.same_sound(&expected.patch) {
            return Err("the sound or its edit history changed during verification".into());
        }
        Ok(())
    }

    fn check_take(&self, s: &SynthEngineState, last: Option<&Snapshot>) -> Result<(), String> {
        if self.start.checklist_changed(s) {
            return Err(CHANGED.into());
        }
        self.check_write(s, last.unwrap_or(&self.start))
    }

    /// An agent must get the entire probe. A partial edit would leave a different sound after
    /// around_hands restores a protected control. Test the same change under the write lock.
    fn check_probe(s: &SynthEngineState, sem: &SemanticPatch, agent: bool, at: std::time::Instant) -> Result<(), String> {
        if agent && let Some(hand) = s.hands_in_the_way(at, [|trial: &mut SynthEngineState| drop(trial.set_sound_live(sem))]).first() {
            return Err(format!("The probe would move {} under the player's hand.", hand.name()));
        }
        Ok(())
    }

    /// The editor holds CCs. Model what will actually be overwritten, including
    /// a source oscillator on a different panel or an unpatched twin.
    fn projected(start: &Snapshot, original: &ProgramImage, patch: &HardwarePatch) -> Result<ProgramImage, String> {
        let mut next = original.clone();
        for (target, cc, value) in patch.diff(&start.patch) {
            if !next.set_cc(target, cc, value) {
                return Err(format!("Cannot check the return of {}.", ps3300_core::policy::field_name(target, cc)));
            }
        }
        Ok(next)
    }

    /// Every possible last take has to return exactly. The probe sets the
    /// entire sound each time. A field returning to its starting CC between
    /// two takes is safe only if that CC also restores its original bytes.
    fn preflight(&self, image: &ProgramImage) -> Result<(), String> {
        let mut trial = self.job.engine().read(Clone::clone);
        self.check_take(&trial, None)?;
        if !image.patch().same_sound(&self.start.patch) || (0..3).any(|i| image.attack_hold(i)) {
            return Err("The instrument and editor disagree or attack hold is on. Review the sound before testing.".into());
        }
        for plan in &self.plans {
            for side in [false, true] {
                let (sem, _) = take_patch(&self.original, plan, side, self.depth);
                trial.set_sound_live(&sem);
                let mut returned = Self::projected(&self.start, image, &trial.live_patch)?;
                for (target, cc, value) in self.start.patch.diff(&trial.live_patch) {
                    returned.set_cc(target, cc, value);
                    if let Some(before) = image.ten_bit(target, cc)
                        && let Some(after) = returned.ten_bit(target, cc)
                        && before != after
                    {
                        let name = ps3300_core::policy::field_name(target, cc);
                        return Err(format!("Checking {} would round {name} from {before} to {after} on return. Check the plugs by hand or use a different patch.", plan.cable.id));
                    }
                }
                trial.set_sound_live(&self.original);
                if returned != *image || !trial.live_patch.same_sound(&self.start.patch) {
                    return Err("The probe cannot return every control exactly. Check both plugs by hand.".into());
                }
            }
        }
        Ok(())
    }

    /// A worker copy matching the target only tells us when to ask. The
    /// separate instrument reply must arrive on this route, within the
    /// worker's reply window and with no intervening edit.
    async fn read_image(&self, snapshot: &Snapshot, expected: Option<&ProgramImage>) -> Result<ProgramImage, String> {
        use std::sync::mpsc::TryRecvError;
        let engine = self.job.engine();
        let check = || {
            if let Some(why) = self.job.lost_control(self.panics) {
                return Err(why);
            }
            if engine.program_change_pending().is_some() {
                return Err("A program change is pending.".into());
            }
            engine.read(|s| self.check_write(s, snapshot))
        };
        let pause = Duration::from_millis(10);
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while expected.is_some_and(|want| engine.image_on_synth().as_ref() != Some(want)) {
            check()?;
            if std::time::Instant::now() >= deadline {
                return Err("The expected control changes have not reached the MIDI output.".into());
            }
            tokio::time::sleep(pause).await;
        }
        check()?;
        let reply = engine.verify_probe_image(self.route)?;
        let deadline = std::time::Instant::now() + ps3300_midi::mode_probe::REPLY_TIMEOUT;
        loop {
            check()?;
            match reply.try_recv() {
                Ok(answer) => {
                    let fresh = answer?;
                    if expected.is_some_and(|want| *want != fresh) {
                        return Err("A 10-bit control or another edit-buffer byte changed.".into());
                    }
                    check()?;
                    return Ok(fresh);
                }
                Err(TryRecvError::Empty) if std::time::Instant::now() < deadline => tokio::time::sleep(pause).await,
                Err(_) => return Err("No matching fresh edit buffer reply from the instrument.".into()),
            }
        }
    }

    /// A changed tick alone does not give away the sound. Read the last
    /// probe before touching it and confirm the entire return afterwards.
    /// Never send a saved dump or a second repair on a failed check.
    async fn restore(&self, last: &Snapshot, original: &ProgramImage) -> Result<(), String> {
        let probe = Self::projected(&self.start, original, &last.patch)?;
        self.read_image(last, Some(&probe)).await?;
        let _admitted = self.job.admit(Use::Edit)?;
        let agent = !self.job.principal().is_window();
        let returned = self.job.edit_back(|s| {
            self.check_write(s, last)?;
            // A Keep pressed since the probe was set does not hold its return back.
            let back = |trial: &mut SynthEngineState| drop(trial.set_sound_live(&self.original));
            if agent && let Some(hand) = s.moved_in_the_way(std::time::Instant::now(), [back]).first() {
                return Err(format!("The return would move {} under the player's hand.", hand.name()));
            }
            s.set_sound_live(&self.original);
            Ok::<_, String>(Snapshot::read(s))
        })?;
        if !returned.patch.same_sound(&self.start.patch) {
            return Err("the current controls differ from the starting sound".into());
        }
        self.read_image(&returned, Some(original)).await?;
        Ok(())
    }

    /// One take of one side of a cord. Err ends the job, even on the last side of the last cord.
    async fn take(&self, plan: &CordPlan, probe_side: bool, last: &mut Option<Snapshot>, takes_used: &mut u32) -> Result<Take, String> {
        let engine = self.job.engine().clone();
        let agent = !self.job.principal().is_window();
        let (sem, play) = take_patch(&self.original, plan, probe_side, self.depth);
        engine.read(|s| {
            self.check_take(s, last.as_ref())?;
            Self::check_probe(s, &sem, agent, std::time::Instant::now())
        })?;
        let _admitted = self.job.admit(Use::Record(self.sound(plan))).map_err(|e| format!("verify_cords stopped: {e}"))?;
        *takes_used += 1;
        self.job.mark("measure");
        let at = std::time::Instant::now();
        self.job.edit(|s| {
            Self::check_probe(s, &sem, agent, at)?;
            self.check_take(s, last.as_ref())?;
            if last.is_none() {
                s.begin_gesture("Verify cords");
            }
            s.set_sound_live(&sem);
            *last = Some(Snapshot::read(s));
            Ok::<_, String>(())
        })?;
        engine.read(|s| self.check_take(s, last.as_ref()))?;
        // In single-channel mode every panel hears the note; the probe patch's mixer passes `play` alone.
        let panel = MidiMode::of(&engine.status()).per_panel.then_some(play as u8);
        let opts = TakeOptions { gap_ms: plan.gap_ms, panel, offset_semitones: None, device: self.device.clone(), channel: self.channel, save_wav: None };
        let notes = vec![PlannedNote { key: self.key, hold_ms: self.hold_ms, expect_cents: 0.0, with_keys: Vec::new() }];
        let taken = measure::run_since(engine.clone(), self.job.hub().clone(), notes, opts, self.panics);
        // Watched on the input the take records, so a clip there stops it (`guarded_take_on`).
        let take = match self.job.guarded_take_on("verify_cords take", self.device.as_deref(), self.channel, taken).await.0 {
            Ok(t) => t,
            Err(e) if engine.panic_count() != self.panics => return Err(format!("verify_cords stopped: {e}")),
            Err(e) => {
                engine.read(|s| self.check_take(s, last.as_ref()))?;
                return Ok(Take::Failed(e));
            }
        };
        let hold_ms = self.hold_ms;
        let read = crate::jobs::blocking(move || {
            take.notes.first().map(|(_, a)| readings(a, &take.samples, take.sample_rate, hold_ms))
        })
        .await
        .map_err(|e| format!("verify_cords stopped: the analysis failed: {e}"))?;
        if let Some(why) = self.job.lost_control(self.panics) {
            return Err(why);
        }
        engine.read(|s| self.check_take(s, last.as_ref()))?;
        Ok(read.map_or_else(|| Take::Failed("the take measured no note".into()), Take::Measured))
    }

    fn progress(&self, cord: usize, takes: u32, note: &str) {
        *self.live.lock().unwrap_or_else(|e| e.into_inner()) =
            json!({ "cord": cord + 1, "cords": self.plans.len(), "takes_used": takes, "note": note });
    }
}

fn probe_json(plan: &CordPlan, depth: f32) -> Value {
    let (control, probe) = match plan.probe {
        Probe::Depth(_) => (json!(0.0), json!(depth)),
        Probe::ResonatorGate => (json!({ "reso_intensity": 0.0 }), json!({ "reso_intensity": cables::RESO_GATE_ON })),
        Probe::Twin => (json!({ "panel": plan.control_panel + 1 }), json!({ "panel": plan.panel + 1 })),
    };
    json!({
        "kind": plan.probe,
        "depth": plan.capability.depth,
        "effect": plan.capability.effect,
        "panel": plan.panel + 1,
        "control": control,
        "probe": probe,
        "source": plan.source.map(JackId::label),
        "source_kind": plan.source_kind,
    })
}

/// Jobs expose stopped as a top-level reason, including in the compact list.
fn refused(why: &str) -> Result<CallToolResult, ErrorData> {
    tracing::warn!("verify_cords refused before the first probe: {why}");
    fail(json!({
        "stopped": format!("{why} Nothing was played."),
        "cords": [], "takes_used": 0, "live_patch": "unchanged by verify_cords: no probe patch was set",
        "return_verified": false, "restore_scope": RESTORE_SCOPE,
    }).to_string())
}

async fn run_cords(mut r: CordRun) -> Result<CallToolResult, ErrorData> {
    if let Some(op) = Operation::current() {
        op.bind_route(r.route);
    }
    let first_claim = !r.job.principal().is_window() && r.job.engine().control_status().lease.is_none();
    if r.probe_epoch != r.job.engine().probe_epoch() {
        return refused("Instrument or control changed before verification.");
    }
    let _control = match r.job.admit(Use::Edit) {
        Ok(admitted) => admitted,
        Err(e) => return refused(&e),
    };
    // Only the initial, previously unheld agent lease may move the epoch.
    // Sampling the count again here would absorb a takeover during admission.
    r.probe_epoch = r.probe_epoch.wrapping_add(u64::from(first_claim));
    r.progress(0, 0, "checking the original 10-bit settings");
    let original = match r.read_image(&r.start, None).await.and_then(|image| r.preflight(&image).map(|_| image)) {
        Ok(image) => image,
        Err(why) => return refused(&why),
    };
    let mut last = None;
    let mut takes_used = 0u32;
    let mut cords = Vec::new();
    let mut stopped: Option<String> = None;
    'cords: for (i, plan) in r.plans.iter().enumerate() {
        let (mut control, mut probe, mut errors) = (Vec::new(), Vec::new(), Vec::new());
        // Control and probe in turn, so a slow drift lands on both sides alike.
        for _ in 0..r.takes_per_side {
            for probe_side in [false, true] {
                r.progress(i, takes_used, if probe_side { "probe take" } else { "control take" });
                match r.take(plan, probe_side, &mut last, &mut takes_used).await {
                    Ok(Take::Measured(m)) => {
                        if probe_side { probe.push(m) } else { control.push(m) }
                    }
                    Ok(Take::Failed(e)) => {
                        errors.push(json!({ "side": if probe_side { "probe" } else { "control" }, "error": e }));
                    }
                    Err(e) => {
                        stopped = Some(e);
                        break 'cords;
                    }
                }
            }
        }
        let features: Vec<FeatureCall> = plan
            .capability
            .signature
            .iter()
            .map(|sig| {
                let c: Vec<Option<f64>> = control.iter().map(|m| m.get(sig.feature)).collect();
                let p: Vec<Option<f64>> = probe.iter().map(|m| m.get(sig.feature)).collect();
                cables::call_feature(sig, &c, &p)
            })
            .collect();
        let (verdict, why) = cables::call_cord(&features, plan.source_kind);
        let verdicts = |side: &[Readings]| side.iter().map(|m| m.verdict).collect::<Vec<_>>();
        cords.push(json!({
            "cable_id": plan.cable.id,
            "from": plan.cable.from.label(),
            "to": plan.cable.to.label(),
            "verdict": verdict,
            "why": why,
            "probe": probe_json(plan, r.depth),
            "features": features,
            "note_verdicts": { "control": verdicts(&control), "probe": verdicts(&probe) },
            "take_errors": errors,
        }));
    }
    let (live_patch, return_verified) = match last.as_ref() {
        None => ("unchanged by verify_cords: no probe patch was set".to_string(), false),
        Some(probe) => match r.restore(probe, &original).await {
            Ok(()) => ("put back as it was".to_string(), true),
            Err(e) => {
                stopped.get_or_insert_with(|| format!("verify_cords stopped: {e}"));
                cords.clear();
                (format!("Return unverified or not put back: {e}. Check the current sound and history before using undo_or_redo undo."), false)
            }
        },
    };
    // An earlier verdict may refer to an ID that now means a different route. Drop all
    // conclusions together, keeping the admitted take count and the actual restore outcome.
    let skipped = if r.job.engine().read(|s| r.start.checklist_changed(s)) {
        stopped.get_or_insert_with(|| CHANGED.into());
        cords.clear();
        Vec::new()
    } else {
        r.skipped
    };
    let count = |v: CordVerdict| cords.iter().filter(|c| c["verdict"] == json!(v)).count();
    let mut report = json!({
        "cords": cords,
        "summary": {
            "plugged": count(CordVerdict::Plugged),
            "unplugged": count(CordVerdict::Unplugged),
            "unclear": count(CordVerdict::Unclear),
            "not_probed": skipped.len(),
        },
        "not_probed": skipped,
        "takes_used": takes_used,
        "live_patch": live_patch,
        "return_verified": return_verified,
        "restore_scope": RESTORE_SCOPE,
        "note": "Thresholds are design values and the probe depth is not measured: the EXT jacks' response on this unit \
            has not been swept. Plugged says a signal reaches the jack, not which source sends it. The cord checkboxes \
            are left as the person set them.",
    });
    if let Some(e) = &stopped {
        tracing::warn!("verify_cords stopped after {takes_used} admitted takes: {e}. Live patch: {live_patch}");
        report["stopped"] = json!(e);
    }
    let text = ContentBlock::text(serde_json::to_string_pretty(&report).unwrap_or_default());
    Ok(if stopped.is_some() { CallToolResult::error(vec![text]) } else { CallToolResult::success(vec![text]) })
}

impl Ps3300McpServer {
    /// Check a verify_cords call and start its job. Nothing plays before the job's first take.
    fn start_cords(&self, p: VerifyCordsParams) -> Result<Value, String> {
        let takes_per_side = p.takes_per_side.unwrap_or(cables::MIN_TAKES_PER_SIDE as u32);
        if !(cables::MIN_TAKES_PER_SIDE as u32..=MAX_TAKES_PER_SIDE).contains(&takes_per_side) {
            return Err(format!("takes_per_side {takes_per_side}: 2 to {MAX_TAKES_PER_SIDE}"));
        }
        let depth = p.depth.unwrap_or(PROBE_DEPTH);
        if !(depth.is_finite() && (0.05..=1.0).contains(&depth)) {
            return Err(format!("depth {depth}: 0.05 to 1"));
        }
        let key = p.key.unwrap_or(DEFAULT_KEY);
        if !(48..=96).contains(&key) {
            return Err(format!("key {key}: 48 to 96"));
        }
        let hold_ms = p.hold_ms.unwrap_or(DEFAULT_HOLD_MS);
        if !(MIN_HOLD_MS..=MAX_HOLD_MS).contains(&hold_ms) {
            return Err(format!("hold_ms {hold_ms}: {MIN_HOLD_MS} to {MAX_HOLD_MS}"));
        }
        let route = self.engine().route_generation();
        self.require_connected()?;
        let (device, channel) = self.meant_input(p.input_device.as_deref(), p.input_channel)?;
        let start = self.engine().read(Snapshot::read);
        let all = &start.patch.virtual_cables;
        let original = SemanticPatch::from_hardware(&start.patch);
        let chosen: Vec<VirtualCable> = match &p.cable_ids {
            Some(ids) => {
                let mut out: Vec<VirtualCable> = Vec::new();
                for id in ids {
                    let id = id.trim();
                    let Some(c) = all.iter().find(|c| c.id == id) else {
                        let known: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
                        return Err(format!("no cord {id} on the patch; the cords are {known:?}"));
                    };
                    if !out.iter().any(|o| o.id == c.id) {
                        out.push(c.clone());
                    }
                }
                out
            }
            None => all.iter().filter(|c| c.acknowledged_by_user).cloned().collect(),
        };
        if chosen.is_empty() {
            return Err("no cord to check: none is confirmed as plugged in. Confirm them with suggest_patch_cables \
                 (confirm_cable_ids) or the window's checklist, or name them in cable_ids"
                .into());
        }
        let (mut plans, mut skipped) = (Vec::new(), Vec::new());
        for c in &chosen {
            match plan_cord(c, all) {
                Ok(plan) => plans.push(plan),
                Err(why) => skipped.push(json!({ "cable_id": c.id, "from": c.from.label(), "to": c.to.label(), "verdict": CordVerdict::Unclear, "why": why })),
            }
        }
        if plans.is_empty() {
            return Err(format!("none of these cords can be probed. Nothing was played. {}", serde_json::to_string(&skipped).unwrap_or_default()));
        }
        if plans.len() > MAX_CORDS {
            return Err(format!("{} cords to probe; at most {MAX_CORDS} in one call. Name some with cable_ids", plans.len()));
        }
        let per_take = |plan: &CordPlan| Duration::from_millis(hold_ms + plan.gap_ms);
        let first = per_take(&plans[0]);
        let expected: Duration = plans.iter().map(|pl| (per_take(pl) + TAKE_OVERHEAD) * (2 * takes_per_side)).sum();
        let live = Arc::new(Mutex::new(json!({ "takes_used": 0, "note": "starting" })));
        let planned: Vec<Value> = plans
            .iter()
            .map(|pl| json!({ "cable_id": pl.cable.id, "from": pl.cable.from.label(), "to": pl.cable.to.label(), "probe": probe_json(pl, depth) }))
            .collect();
        let takes = plans.len() as u32 * 2 * takes_per_side;
        let sounds: Vec<SemanticPatch> = plans.iter().flat_map(|pl| [false, true].map(|side| take_patch(&original, pl, side, depth).0)).collect();
        self.free_of_hands("verify_cords", sounds.iter().map(|sem| |s: &mut ps3300_core::state::SynthEngineState| drop(s.set_sound_live(sem))))?;
        self.principal().take_for_job();
        let playback = self.engine().playback_epoch();
        let watch = measure::PlaybackWatch::start(self.engine());
        if let Some(why) = watch.taken_over(self.engine()) {
            return Err(format!("verify_cords refused: {why}"));
        }
        let run = CordRun {
            job: self.for_job(),
            probe_epoch: self.engine().probe_epoch(),
            plans,
            skipped: skipped.clone(),
            original,
            start,
            route,
            playback,
            takes_per_side,
            depth,
            key,
            hold_ms,
            device,
            channel,
            panics: watch.panics(),
            live: live.clone(),
        };
        let call: JobFuture = Box::pin(run_cords(run));
        let id = self.launch_job("verify_cords", first, expected, call, Some(live))?;
        Ok(json!({
            "job_id": id,
            "cords": planned,
            "not_probed": skipped,
            "takes": takes,
            "restore_scope": RESTORE_SCOPE,
            "expected_s": (expected.as_secs_f64() * 10.0).round() / 10.0,
            "note": "Poll get_job with this id. The audio test infers an effect at the input. It cannot identify \
                the source jack. Changing the checklist invalidates all verdicts. Check live_patch on completion. \
                PANIC or cancel_job can leave the probe patch active.",
        }))
    }
}

// ---------------------------------------------------------------------------
// Tool
// ---------------------------------------------------------------------------

#[tool_router(router = cord_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// verify_cords's description in full, served under the guide's Tool details.
    pub(crate) const VERIFY_CORDS_DETAILS: &str = "Test the audible effect of a planned cord. USB cannot sense plugs or identify endpoints. \
            The job infers plugged, unplugged or unclear for confirmed cords or cable_ids (up to 6). Only \
            cords into a PSU-3301 input can be probed: EXT FREQUENCY and EXT CUT OFF by their depth knob (sg_mod_ext, \
            cutoff_mod_ext) at 0 against the probe depth, EXT PEAK FREQUENCY by the resonator out against in (only a \
            moving source shows), EXT ATTACK and EXT RELEASE against the same note on a panel with no cord in that jack; \
            EXT PWM, EXT MG1 LEVEL and EXT MG1 FREQ and the other jacks are listed as not probed. The cord's panel plays \
            alone on a plain sawtooth probe voice, control and probe in turn, 2 to 4 takes each, measured as \
            measure does: pitch and its wobble, spectral centroid and its spread, attack or release. A feature \
            counts when it moves past its threshold by more than its margin (twice the pooled standard deviation of the \
            takes times sqrt(1/n + 1/n)); unclear inside the margin. A null from a source that may sit still (anything \
            but MG1 OUT and MG2 OUT) is unclear, not unplugged; an MG1 or MG2 source is set to 7.1 or 5.8 Hz for the \
            probe. Each take needs control and counts against the governor. A checklist change stops the job after \
            the current take and discards all verdicts. Check live_patch in get_job. PANIC, cancellation, playback, \
            loss of control, a new MIDI route or an intervening sound edit can prevent restoration. The job reads the \
            instrument before playing and refuses a probe that would round a 10-bit control on return. It checks the \
            whole edit buffer before returning the controls and again afterwards. Only return_verified=true confirms \
            an exact reply. A failed check can leave a probe active. Review the sound before any further edit.";

    #[tool(
        description = "Test the audible effect of a planned cord. USB cannot sense plugs or identify endpoints. Check the \
            physical wiring first. Plays test notes for marked PSU-3301 inputs or cable_ids (up to 6). Refuses before \
            playing if the return would round a 10-bit control. Each take requires control. Check live_patch and \
            return_verified in get_job. PANIC, cancellation or an unanswered read can leave the probe active. \
            See the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn verify_cords(&self, params: Parameters<VerifyCordsParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("verify_cords");
        match self.start_cords(params.0) {
            Ok(v) => ok(v),
            Err(e) => fail(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governor::Limits as Budget;
    use ps3300_audio::analysis::midi_to_hz;
    use ps3300_audio::{AudioHub, HubInput, Role};
    use ps3300_core::curves::{CUTOFF, EM_ATTACK};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Claimant, Engine, EngineConfig, FakeSynth};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    const SR: u32 = 16_000;

    /// Which panels (0-based) have a cord that carries a moving source into which jack: the synthetic synth's truth.
    #[derive(Debug, Clone, Copy, Default)]
    struct Truth {
        freq: [bool; 3],
        cutoff: [bool; 3],
        attack: [bool; 3],
    }

    /// Harmonics in the synthetic sawtooth: key 60 at 8' is 130.8 Hz, so 56 of them stay under the 8 kHz Nyquist.
    const HARMONICS: usize = 56;

    /// One panel's sound for one block: harmonics 1 to `HARMONICS` of the key an octave down (the probe voice is at
    /// 8'), each 1/h, through a low-pass at the measured CUTOFF curve's point for the panel's knob. A cord in EXT FREQ
    /// with sg_mod_on and depth wobbles the pitch 80 cents per unit of depth at 6 Hz; one in EXT CUTOFF moves the
    /// low-pass 2 octaves per unit at 5.8 Hz; one in EXT ATTACK makes the attack 4 times the curve's.
    fn panel_block(p: &ps3300_core::PanelParams, cords: (bool, bool, bool), key: u8, t0: f64, phase: &mut f64, out: &mut [f32]) {
        let f0 = f64::from(midi_to_hz(f32::from(key) - 12.0));
        let attack_s = EM_ATTACK.forward(f64::from(p.em_attack)).value / 1000.0 * if cords.2 { 4.0 } else { 1.0 };
        for (i, o) in out.iter_mut().enumerate() {
            let t = t0 + i as f64 / f64::from(SR);
            let wobble = if cords.0 && p.sg_mod_on { 80.0 * f64::from(p.sg_mod_ext) * (2.0 * std::f64::consts::PI * 6.0 * t).sin() } else { 0.0 };
            let sweep = if cords.1 && p.cutoff_mod_on { 2.0 * f64::from(p.cutoff_mod_ext) * (2.0 * std::f64::consts::PI * 5.8 * t).sin() } else { 0.0 };
            let fc = CUTOFF.forward(f64::from(p.cutoff)).value * sweep.exp2();
            let f = f0 * (wobble / 1200.0).exp2();
            *phase += 2.0 * std::f64::consts::PI * f / f64::from(SR);
            let env = (t / attack_s.max(1e-3)).min(1.0);
            let s: f64 = (1..=HARMONICS)
                .map(|h| 0.3 / h as f64 / (1.0 + (h as f64 * f / fc).powi(4)).sqrt() * (*phase * h as f64).sin())
                .sum();
            *o += (env * s) as f32;
        }
    }

    /// A server on a fake synth whose synth input sounds the key the engine holds, on every panel the audition
    /// plays and the mixer passes, as the truth's cords make it.
    struct Rig {
        server: Ps3300McpServer,
        fake: FakeSynth,
        dir: PathBuf,
        stop: Arc<AtomicBool>,
    }

    impl Rig {
        fn starts(&self) -> usize {
            self.fake.received().iter().filter(|m| m.len() == 3 && m[0] & 0xf0 == 0x90 && m[2] > 0).count()
        }

        async fn wait_for_note(&self, n: usize) {
            let until = Instant::now() + Duration::from_secs(15);
            while self.starts() < n {
                assert!(Instant::now() < until, "no note {n}: {:?}", self.server.jobs().list());
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(tag: &str, truth: Truth, budget: Option<Budget>) -> Rig {
        rig_with_image(tag, truth, budget, ProgramImage::from_patch(&HardwarePatch::default()))
    }

    fn rig_with_image(tag: &str, truth: Truth, budget: Option<Budget>, image: ProgramImage) -> Rig {
        let fake = FakeSynth::with_panel_response(image.clone());
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let dir = ps3300_core::test_dir::fresh(&format!("cords-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::start(EngineConfig {
            midi_enabled: false,
            adopt_edit_buffer: true,
            fake_synth: Some(fake.clone()),
            ..Default::default()
        });
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("synthetic synth", 0, SR);
        w.push(&[0.0; 64]);
        hub.insert(Role::Synth, input);
        let stop = Arc::new(AtomicBool::new(false));
        let (e, flag) = (engine.clone(), stop.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            let (mut pushed, mut phase) = (0u64, [0.0f64; 3]);
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as u64;
                while pushed < due {
                    let mut block = [0.0f32; 64];
                    let now_ms = crate::clock::unix_ms();
                    if let Some(a) = e.status().audition.filter(|a| (a.started_ms..a.until_ms).contains(&now_ms)) {
                        let sem = e.read(|s| s.semantic());
                        let key = a.notes.first().copied().unwrap_or(60);
                        let t0 = (now_ms - a.started_ms) as f64 / 1000.0;
                        for p in (0..3usize).filter(|&p| a.panel.is_none_or(|q| usize::from(q) == p) && sem.mixer.channel_on(p)) {
                            let cords = (truth.freq[p], truth.cutoff[p], truth.attack[p]);
                            panel_block(&sem.panels[p], cords, key, t0, &mut phase[p], &mut block);
                        }
                    }
                    w.push(&block);
                    pushed += 64;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let mut server = Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.join("presets")), hub);
        if let Some(b) = budget {
            server = server.with_governor(b);
        }
        let until = Instant::now() + Duration::from_secs(5);
        while !server.engine().status().mode_detected || server.engine().image_on_synth().as_ref() != Some(&image) {
            assert!(Instant::now() < until, "the fake did not adopt the initial image");
            std::thread::sleep(Duration::from_millis(10));
        }
        Rig { server, fake, dir, stop }
    }

    /// Put `cords` on the patch, confirmed as the window's checklist would, and return their ids.
    fn plug(s: &Ps3300McpServer, cords: &[(JackId, JackId)]) -> Vec<String> {
        s.engine().write(|st| {
            let ids = st.add_cables(cords.iter().map(|&(a, b)| VirtualCable::new(a, b, "")).collect(), true).unwrap();
            ids.iter().for_each(|id| st.set_cable_acknowledged(id, true));
            ids
        })
    }

    fn verify(v: Value) -> Parameters<VerifyCordsParams> {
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

    #[tokio::test(flavor = "multi_thread")]
    async fn verify_cords_hears_a_cord_that_is_in_and_one_that_is_not() {
        let truth = Truth { freq: [true, false, false], ..Truth::default() };
        let r = rig("in-out", truth, None);
        let s = &r.server;
        // MG1 of CENTER into LEFT's EXT FREQ is in; MG2 of RIGHT into LEFT's EXT CUT OFF is not (the truth has no
        // cutoff cord); a cord into EXT PWM has no probe.
        let ids = plug(
            s,
            &[
                (JackId::Mg1Out(2), JackId::ExtFreqControl(1)),
                (JackId::Mg2Out(3), JackId::ExtCutoffControl(1)),
                (JackId::Mg2Out(1), JackId::ExtPwmControl(2)),
            ],
        );
        let (before, undo_before) = s.engine().read(|st| (st.semantic(), st.history.len().0));
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        assert_eq!((v["takes"].as_u64(), v["cords"].as_array().map(Vec::len)), (Some(8), Some(2)), "{v:#}");
        assert_eq!(v["not_probed"][0]["cable_id"], json!(ids[2]), "{v:#}");
        assert!(v["not_probed"][0]["why"].as_str().unwrap().contains("no probe for CENTER EXT PWM CONTROL"), "{v:#}");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "done", "{job:#}");
        let res = &job["result"]["content"];
        let cords = res["cords"].as_array().unwrap();
        assert_eq!((cords[0]["cable_id"].clone(), cords[0]["verdict"].clone()), (json!(ids[0]), json!("plugged")), "{:#}", cords[0]);
        assert_eq!((cords[1]["cable_id"].clone(), cords[1]["verdict"].clone()), (json!(ids[1]), json!("unplugged")), "{:#}", cords[1]);
        assert_eq!(cords[0]["probe"]["source_kind"], "free_running");
        assert!(cords[0]["features"].as_array().unwrap().iter().any(|f| f["feature"] == "pitch_wobble_cents" && f["verdict"] == "plugged"));
        assert_eq!(res["summary"], json!({"plugged": 1, "unplugged": 1, "unclear": 0, "not_probed": 1}));
        // Every take passed admit as a recording: the governor counted each one.
        assert_eq!((res["takes_used"].as_u64(), s.budget().takes_used), (Some(8), 8));
        // The live patch is put back, the cord checkboxes are the person's, and one undo point was taken.
        assert_eq!(res["live_patch"], "put back as it was");
        assert_eq!(s.engine().read(|st| st.semantic()), before);
        assert!(s.engine().read(|st| st.live_patch.virtual_cables.iter().all(|c| c.acknowledged_by_user)));
        assert_eq!(s.engine().read(|st| st.history.len().0), undo_before + 1);
        assert_eq!(s.engine().write(|st| st.undo()).as_deref(), Some("Verify cords"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cord_out_of_a_multiple_is_probed_from_what_feeds_it() {
        let truth = Truth { cutoff: [false, false, true], ..Truth::default() };
        let r = rig("junction", truth, None);
        let s = &r.server;
        // MG2 of LEFT feeds the multiple; a cord from another of its jacks goes into RIGHT's EXT CUT OFF.
        let ids = plug(s, &[(JackId::Mg2Out(1), JackId::Junction(1)), (JackId::Junction(3), JackId::ExtCutoffControl(3))]);
        let v = json_of(&s.verify_cords(verify(json!({"takes_per_side": 3}))).await.unwrap());
        assert_eq!(v["not_probed"][0]["cable_id"], json!(ids[0]), "the feed goes into a junction: {v:#}");
        assert_eq!(v["cords"][0]["probe"]["source"], "LEFT MG2 OUT");
        assert_eq!(v["takes"], 6);
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let cord = &job["result"]["content"]["cords"][0];
        assert_eq!((cord["verdict"].clone(), cord["probe"]["source_kind"].clone()), (json!("plugged"), json!("free_running")), "{cord:#}");
        let spread = cord["features"].as_array().unwrap().iter().find(|f| f["feature"] == "brightness_spread_cents").unwrap();
        assert_eq!((spread["verdict"].clone(), spread["probe"].as_array().map(Vec::len)), (json!("plugged"), Some(3)), "{cord:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_always_live_jack_is_checked_against_a_twin_panel() {
        let truth = Truth { attack: [false, true, false], ..Truth::default() };
        let r = rig("twin", truth, None);
        let s = &r.server;
        let ids = plug(s, &[(JackId::Mg1Out(1), JackId::ExtAttackControl(2))]);
        let v = json_of(&s.verify_cords(verify(json!({"cable_ids": ids}))).await.unwrap());
        assert_eq!((v["cords"][0]["probe"]["control"]["panel"].as_u64(), v["cords"][0]["probe"]["probe"]["panel"].as_u64()), (Some(1), Some(2)));
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let cord = &job["result"]["content"]["cords"][0];
        assert_eq!(cord["verdict"], "plugged", "{cord:#}");
        // 4 times the attack is 2 in log2, read at the analysis's resolution. The rig's control rises
        // 10 to 90% in 28 ms (TWIN_ATTACK is a 35 ms ramp) and its probe in 112 ms, and the analysis
        // counts a rise in whole 10 ms envelope frames, so where the onset falls in the frame grid
        // moves each reading by a frame or so: the control has read 20 or 40 ms and the probe 100 to
        // 120 ms, an effect of log2(100 / 40) = 1.32 to log2(120 / 20) = 2.58. At 1.5 to 2.5 it
        // failed about once in 64 runs under load.
        let effect = cord["features"][0]["effect"].as_f64().unwrap();
        assert!((1.3..=2.6).contains(&effect), "{cord:#}");
    }

    /// A take is watched on the input it records: with input_device naming a mic that clips, the
    /// guard on the mic stops the first take and the check stops there, named, while the synth
    /// input stays under the clip level. Seen failing with the take under `guarded_take`, which
    /// watches the synth input: each take was refused by its own clip check and the check ran on.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cord_take_is_watched_on_the_input_it_records() {
        let r = rig("own-input", Truth::default(), None);
        let s = &r.server;
        let (mic, mut w) = HubInput::synthetic("test mic", 0, SR);
        w.push(&[0.99; 64]);
        s.hub().insert(Role::Mic, mic);
        // Exercise the live level guard after the player permits the measurement.
        s.hub().agent_record_mic.set_from_window(true);
        // Fed until the rig drops, whatever the asserts below do.
        let flag = r.stop.clone();
        std::thread::spawn(move || {
            let (start, mut pushed) = (Instant::now(), 0u64);
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as u64;
                while pushed < due {
                    w.push(&[0.99; 64]);
                    pushed += 64;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let v = json_of(&s.verify_cords(verify(json!({"input_device": "test mic"}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        let stopped = res["stopped"].as_str().unwrap_or_default();
        assert!(stopped.contains("Level guard stopped verify_cords take: test mic input 1"), "{res:#}");
        assert!(s.hub().last_trip().is_some_and(|t| t.device == "test mic"), "{:?}", s.hub().last_trip());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_call_is_refused_before_anything_plays() {
        let r = rig("refuse", Truth::default(), None);
        let s = &r.server;
        let refused = |res: CallToolResult, why: &str| assert!(res.is_error == Some(true) && text(&res).contains(why), "{why}: {}", text(&res));
        refused(s.verify_cords(verify(json!({}))).await.unwrap(), "none is confirmed");
        let ids = plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1)), (JackId::Mg2Out(2), JackId::ExtMg1FreqControl(1))]);
        refused(s.verify_cords(verify(json!({"cable_ids": ["cable-77"]}))).await.unwrap(), "no cord cable-77");
        refused(s.verify_cords(verify(json!({"cable_ids": [ids[1]]}))).await.unwrap(), "none of these cords can be probed");
        refused(s.verify_cords(verify(json!({"takes_per_side": 5}))).await.unwrap(), "takes_per_side");
        refused(s.verify_cords(verify(json!({"hold_ms": 500}))).await.unwrap(), "hold_ms");
        refused(s.verify_cords(verify(json!({"depth": 0.0}))).await.unwrap(), "depth");
        refused(s.verify_cords(verify(json!({"key": 30}))).await.unwrap(), "key");
        let other = Claimant { id: 999_998, label: "MCP session 999998 (other)".into() };
        s.engine().claim_control(&other, true, Duration::ZERO).unwrap();
        refused(s.verify_cords(verify(json!({}))).await.unwrap(), "other");
        s.engine().release_control(other.id);
        let tight = Ps3300McpServer::with_hub(None, s.engine().clone(), PresetLibrary::new(r.dir.join("p2")), s.hub().clone())
            .with_governor(Budget { sound: Duration::from_millis(500), ..Budget::default() });
        refused(tight.verify_cords(verify(json!({}))).await.unwrap(), "longer than");
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.jobs().list().is_empty());
        assert!(s.engine().status().audition.is_none(), "nothing played");
    }

    #[tokio::test]
    async fn cord_guard_refuses_a_hand_that_arrives_between_planning_and_the_first_write() {
        let r = rig("hand", Truth::default(), None);
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let snapshot = || s.engine().read(|st| (st.live_patch.clone(), st.history.revision()));
        let before = snapshot();
        // The spawned job cannot run on this single-threaded runtime until the next yield.
        let v = s.start_cords(verify(json!({})).0).unwrap();
        s.engine().write(|st| st.hands.touched(ps3300_core::CcTarget::Panel(0), ps3300_core::cc::panel::DLPF_CUTOFF, Instant::now()));
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        assert_eq!(r.starts(), 0);
        assert_eq!(snapshot(), before);
        assert!(job["reason"].as_str().unwrap_or_default().contains("hand"), "{job:#}");
    }

    async fn waiting_for_read(r: &Rig) {
        let until = Instant::now() + Duration::from_secs(4);
        while r.fake.replies_held() == 0 {
            assert!(Instant::now() < until, "no fresh read: {:?}", r.server.jobs().list());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_precision_refuses_a_loss_on_either_side_before_any_probe() {
        use ps3300_core::{CcTarget::{Panel, Mixer}, cc::{panel, mixer}};
        for (tag, target, cc, to) in [
            ("precision", Panel(0), panel::DLPF_CUTOFF, JackId::ExtFreqControl(1)),
            ("source", Panel(1), panel::MG1_FREQ, JackId::ExtFreqControl(1)),
            ("mixer", Mixer, mixer::CH_VOLUME[0], JackId::ExtFreqControl(1)),
            ("twin", Panel(1), panel::DLPF_CUTOFF, JackId::ExtAttackControl(1)),
        ] {
            let mut image = ProgramImage::from_patch(&HardwarePatch::default());
            assert!(image.set_ten_bit(target, cc, 517));
            assert!(image.set_ten_bit(Panel(2), panel::DLPF_CUTOFF, 518));
            let r = rig_with_image(tag, Truth::default(), None, image.clone());
            let s = &r.server;
            let ids = if tag == "precision" {
                // The first plan is reversible. An unsafe later plan must stop the whole job before it plays.
                plug(s, &[(JackId::Mg2Out(2), JackId::ExtFreqControl(2)), (JackId::Mg1Out(2), to)])
            } else {
                plug(s, &[(JackId::Mg1Out(2), to)])
            };
            let snapshot = || s.engine().read(|st| (st.live_patch.clone(), st.history.len()));
            let before = snapshot();
            let at = r.fake.received().len();
            let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
            let job = ended(s, v["job_id"].as_str().unwrap()).await;
            assert_eq!(job["state"], "failed", "{tag}: {job:#}");
            let why = job["reason"].as_str().unwrap_or_default();
            assert!(why.contains(ids.last().unwrap()) && why.contains("517") && why.contains("516") && why.contains(&ps3300_core::policy::field_name(target, cc)), "{tag}: {why}");
            assert_eq!(r.fake.edit_buffer(), Some(image));
            assert_eq!((r.starts(), s.budget().takes_used), (0, 0));
            assert_eq!(snapshot(), before);
            assert_eq!(r.fake.received_since(at), [ps3300_midi::sysex::current_dump_request(0)]);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_precision_waits_for_the_instrument_and_keeps_unrelated_low_bits() {
        use ps3300_core::{CcTarget::Panel, cc::panel::DLPF_CUTOFF};
        let mut image = ProgramImage::from_patch(&HardwarePatch::default());
        assert!(image.set_ten_bit(Panel(2), DLPF_CUTOFF, 518));
        let r = rig_with_image("unrelated", Truth::default(), None, image.clone());
        let s = &r.server;
        let ids = plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let before = s.engine().read(|st| st.history.len());
        r.fake.set_hold_replies(true);
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        waiting_for_read(&r).await;
        assert_eq!(r.starts(), 0);
        assert_eq!(s.engine().read(|st| st.history.len()), before);
        assert!(r.fake.release_reply(0));
        r.wait_for_note(1).await;
        s.engine().write(|st| st.set_cable_acknowledged(&ids[0], false));
        waiting_for_read(&r).await;
        assert_ne!(r.fake.edit_buffer(), Some(image.clone()));
        assert!(r.fake.release_reply(0));
        waiting_for_read(&r).await;
        let id = v["job_id"].as_str().unwrap();
        assert_eq!(s.jobs().get(id).unwrap()["state"], "running");
        assert_eq!(r.fake.edit_buffer().as_ref(), Some(&image));
        assert!(r.fake.release_reply(0));
        let job = ended(s, id).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        assert_eq!(job["result"]["content"]["return_verified"], true, "{job:#}");
        assert_eq!(s.engine().image_on_synth(), Some(image));
        assert_eq!(r.starts(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_precision_treats_a_missing_last_reply_as_unverified() {
        let r = rig("no-final", Truth::default(), None);
        let s = &r.server;
        let before = r.fake.edit_buffer();
        let at = r.fake.received().len();
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        r.fake.set_hold_replies(true);
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        waiting_for_read(&r).await;
        assert!(r.fake.release_reply(0), "original image");
        r.wait_for_note(4).await;
        waiting_for_read(&r).await;
        assert_ne!(r.fake.edit_buffer(), before, "the probe changed the sound");
        assert!(r.fake.release_reply(0), "last probe image");
        // Leave only the post-restore reply in the queue. Silence on an earlier
        // read would instead stop the job before it could put the sound back.
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        let request = ps3300_midi::sysex::current_dump_request(0);
        assert_eq!(r.fake.received_since(at).iter().filter(|m| **m == request).count(), 3, "{job:#}");
        assert_eq!(r.fake.replies_held(), 1, "{job:#}");
        assert_eq!(r.fake.edit_buffer(), before, "{job:#}");
        let res = &job["result"]["content"];
        assert_eq!(res["cords"], json!([]));
        assert_eq!(res["return_verified"], false);
        assert!(res["live_patch"].as_str().unwrap().contains("unverified"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_precision_stale_cache_cannot_start_or_clear_the_plan() {
        use ps3300_core::{CcTarget::Panel, cc::panel::DLPF_CUTOFF};
        let mut image = ProgramImage::from_patch(&HardwarePatch::default());
        assert!(image.set_ten_bit(Panel(2), DLPF_CUTOFF, 517));
        let r = rig_with_image("stale", Truth::default(), None, image.clone());
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let snapshot = || s.engine().read(|st| (st.live_patch.clone(), st.history.len()));
        let before = snapshot();
        let same_cc = image.cc(Panel(2), DLPF_CUTOFF);
        assert!(image.set_ten_bit(Panel(2), DLPF_CUTOFF, 518));
        assert_eq!(image.cc(Panel(2), DLPF_CUTOFF), same_cc);
        r.fake.set_edit_buffer(image.clone());
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        assert!(job["reason"].as_str().unwrap().contains("differs"), "{job:#}");
        assert_eq!((r.starts(), s.budget().takes_used), (0, 0));
        assert_eq!(r.fake.edit_buffer(), Some(image));
        assert_eq!(snapshot(), before);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_precision_never_starts_after_a_pending_read_loses_ownership() {
        for cause in ["cancel", "program", "lease", "connection"] {
            let r = rig(cause, Truth::default(), None);
            let s = &r.server;
            plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
            r.fake.set_hold_replies(true);
            let at = r.fake.received().len();
            let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
            let id = v["job_id"].as_str().unwrap();
            waiting_for_read(&r).await;
            match cause {
                "cancel" => { s.jobs().cancel(id); }
                "program" => s.engine().program_change(ps3300_core::hardware::ProgramSlot::new(0, 2)).unwrap(),
                "lease" => { assert!(s.engine().release_control(s.claimant().id)); }
                _ => s.engine().set_global_channel(1).unwrap(),
            }
            let job = ended(s, id).await;
            assert!(matches!(job["state"].as_str(), Some("failed" | "cancelled")), "{cause}: {job:#}");
            assert!(r.fake.release_reply(0));
            assert_eq!((r.starts(), s.budget().takes_used), (0, 0));
            assert!(r.fake.received_since(at).iter().all(|m| ps3300_midi::sysex::dump_image(m).is_none()));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_precision_same_cc_on_the_instrument_cancels_the_return() {
        let r = rig("physical-touch", Truth::default(), None);
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        r.wait_for_note(1).await;
        // Outside the echo interval, a real turn can still transmit the same CC.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let probe = r.fake.edit_buffer().unwrap();
        let cc = ps3300_core::cc::panel::DLPF_CUTOFF;
        r.fake.send_cc(0, cc, probe.cc(ps3300_core::CcTarget::Panel(0), cc).unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(r.starts(), 1, "{job:#}");
        assert_eq!(r.fake.edit_buffer(), Some(probe));
        assert_eq!(job["result"]["content"]["return_verified"], false);
        assert!(job["reason"].as_str().unwrap().contains("hardware controls"), "{job:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_precision_rechecks_before_restoring_even_after_an_aba() {
        for reason in ["hand", "owner", "history"] {
            let r = rig(reason, Truth::default(), None);
            let s = &r.server;
            let ids = plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
            let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
            r.wait_for_note(1).await;
            r.fake.set_hold_replies(true);
            s.engine().write(|st| st.set_cable_acknowledged(&ids[0], false));
            waiting_for_read(&r).await;
            let before = r.fake.edit_buffer();
            let at = r.fake.received().len();
            let target = ps3300_core::CcTarget::Panel(0);
            let cc = ps3300_core::cc::panel::DLPF_CUTOFF;
            match reason {
                "hand" => s.engine().write(|st| st.hands.touched(target, cc, Instant::now())),
                "owner" => {
                    assert!(s.engine().release_control(s.claimant().id));
                    let other = s.new_session();
                    other.principal().claim(true, Duration::ZERO).unwrap();
                    assert!(s.engine().release_control(other.claimant().id));
                    s.principal().claim(true, Duration::ZERO).unwrap();
                }
                _ => s.engine().write(|st| {
                    st.edit("temporary", |p| p.set(target, cc, 1));
                    st.undo().unwrap();
                }),
            }
            assert!(r.fake.release_reply(0));
            let job = ended(s, v["job_id"].as_str().unwrap()).await;
            assert_eq!(job["state"], "failed", "{reason}: {job:#}");
            assert_eq!(r.starts(), 1);
            assert_eq!(job["result"]["content"]["return_verified"], false);
            assert_eq!(r.fake.edit_buffer(), before);
            assert!(r.fake.received_since(at).is_empty(), "{reason} saw a later write");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_guard_stops_after_an_untick_and_puts_only_the_sound_back() {
        let r = rig("untick", Truth::default(), None);
        let s = &r.server;
        let ids = plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let before = s.engine().live_patch();
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        r.wait_for_note(1).await;
        assert!(!s.engine().live_patch().same_sound(&before));
        s.engine().write(|st| st.set_cable_acknowledged(&ids[0], false));
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        assert_eq!((r.starts(), s.budget().takes_used), (1, 1));
        assert!(job["reason"].as_str().unwrap_or_default().contains("checklist"), "{job:#}");
        assert_eq!(res["cords"], json!([]));
        assert_eq!(res["live_patch"], "put back as it was");
        let now = s.engine().live_patch();
        assert!(now.same_sound(&before));
        assert!(!now.virtual_cables[0].acknowledged_by_user);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_guard_discards_the_last_take_when_a_junction_feed_changes() {
        let r = rig("last-take", Truth::default(), None);
        let s = &r.server;
        let ids = plug(s, &[(JackId::Mg1Out(2), JackId::Junction(1)), (JackId::Junction(3), JackId::ExtFreqControl(1))]);
        // Explicit IDs can select an unmarked row. Its feed is outside the selection.
        s.engine().write(|st| st.set_cable_acknowledged(&ids[1], false));
        let v = json_of(&s.verify_cords(verify(json!({"cable_ids": [ids[1]], "hold_ms": 800}))).await.unwrap());
        r.wait_for_note(v["takes"].as_u64().unwrap() as usize).await;
        s.engine().write(|st| st.live_patch.virtual_cables[0].from = JackId::Mg2Out(3));
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        assert!(job["reason"].as_str().unwrap_or_default().contains("checklist"), "{job:#}");
        assert_eq!(job["result"]["content"]["cords"], json!([]));
        assert_eq!(s.engine().live_patch().virtual_cables[0].from, JackId::Mg2Out(3));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_guard_discards_earlier_verdicts_when_a_tick_changes_and_changes_back() {
        let r = rig("retick", Truth::default(), None);
        let s = &r.server;
        let ids = plug(s, &[
            (JackId::Mg1Out(2), JackId::ExtFreqControl(1)),
            (JackId::Mg2Out(3), JackId::ExtCutoffControl(1)),
        ]);
        let before = s.engine().live_patch();
        let v = json_of(&s.verify_cords(verify(json!({"takes_per_side": 2, "hold_ms": 800}))).await.unwrap());
        // Four takes for the first row, then change that row during the next control take.
        r.wait_for_note(5).await;
        s.engine().write(|st| {
            st.set_cable_acknowledged(&ids[0], false);
            st.set_cable_acknowledged(&ids[0], true);
        });
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        assert_eq!((r.starts(), s.budget().takes_used, res["takes_used"].as_u64()), (5, 5, Some(5)));
        assert!(job["reason"].as_str().unwrap_or_default().contains("checklist"), "{job:#}");
        assert_eq!(res["cords"], json!([]));
        assert_eq!(s.engine().live_patch(), before);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_guard_never_overwrites_a_later_sound_edit() {
        let r = rig("later-edit", Truth::default(), None);
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        r.wait_for_note(1).await;
        let edited = s.engine().write(|st| {
            let target = ps3300_core::hardware::CcTarget::Panel(2);
            let cc = ps3300_core::cc::panel::DLPF_CUTOFF;
            st.set_cc_live(target, cc, st.live_patch.get(target, cc) ^ 64);
            st.live_patch.clone()
        });
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(s.engine().live_patch(), edited);
        assert_eq!(r.starts(), 1);
        assert_eq!(job["result"]["content"]["cords"], json!([]));
        assert!(job["result"]["content"]["live_patch"].as_str().unwrap().contains("not put back"), "{job:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_guard_does_not_probe_or_restore_on_a_replacement_midi_route() {
        let r = rig("midi-route", Truth::default(), None);
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        r.wait_for_note(1).await;
        let probe = s.engine().live_patch();
        let route = s.engine().route_generation();
        s.engine().set_global_channel(s.engine().status().layout.global_channel ^ 1).unwrap();
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_ne!(s.engine().route_generation(), route);
        assert_eq!(r.starts(), 1);
        assert_eq!(s.engine().live_patch(), probe);
        assert_eq!(job["result"]["content"]["cords"], json!([]));
        assert!(job["reason"].as_str().unwrap_or_default().contains("connection changed"), "{job:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_guard_yields_even_to_a_playback_that_already_ended() {
        let r = rig("playback", Truth::default(), None);
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        r.wait_for_note(1).await;
        let sweep = serde_json::from_value(json!({"name": "sweep", "duration_ms": 3000,
            "keyframes": [{"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.05}}}]})).unwrap();
        s.engine().play_trajectory(&sweep).unwrap();
        assert_eq!(s.engine().stop_trajectory().as_deref(), Some("sweep"));
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(r.starts(), 1);
        assert_eq!(job["result"]["content"]["cords"], json!([]));
        assert!(job["reason"].as_str().unwrap_or_default().contains("trajectory"), "{job:#}");
        assert!(job["result"]["content"]["live_patch"].as_str().unwrap().contains("not put back"), "{job:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cord_guard_checks_revocation_after_admission_before_the_first_write() {
        let r = rig("pre-write", Truth::default(), None);
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let snapshot = || s.engine().read(|st| (st.live_patch.clone(), st.history.len()));
        let before = snapshot();
        // Marking the take for the window is between recording admission and the write.
        let weak = Arc::downgrade(s.engine());
        s.engine().set_repaint_callback(move || {
            if let Some(op) = ps3300_midi::operation::Operation::current()
                && let Some(engine) = weak.upgrade()
                && engine.read(|st| st.assistant_banner.last_tool == "measure")
            {
                op.revoke();
            }
        });
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        assert_eq!(snapshot(), before);
        assert_eq!(r.starts(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_check_leaves_the_patch_for_undo_and_says_so() {
        let r = rig("cancel", Truth::default(), Some(Budget { takes: 3, ..Budget::default() }));
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        // The governor allows 3 of the 4 takes: the fourth is refused and the job stops, putting the patch back.
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = &job["result"]["content"];
        assert!(res["stopped"].as_str().unwrap().starts_with("verify_cords stopped"), "{res:#}");
        assert_eq!((res["takes_used"].as_u64(), s.budget().takes_used), (Some(3), 3), "{res:#}");
        assert_eq!(res["live_patch"], "put back as it was", "{res:#}");
        // A panic mid-take leaves the probe patch and points at undo.
        let r = rig("panic", Truth::default(), None);
        let s = &r.server;
        plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let v = json_of(&s.verify_cords(verify(json!({}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        r.wait_for_note(1).await;
        let probe = s.engine().live_patch();
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        assert_eq!(r.starts(), 1);
        assert_eq!(s.engine().live_patch(), probe);
        assert!(job["result"]["content"]["live_patch"].as_str().unwrap().contains("undo_or_redo undo"), "{job:#}");
    }

    /// A check started from the window while an agent holds control runs to its end. The window
    /// ends the agent's lease before the job reads the panic count it stops on, so that PANIC is
    /// not the job's own stop, and while the job runs the agent can neither take control back nor
    /// play into its takes. Seen failing with the job tools' takeover switched off (the job ended
    /// "failed", stopped by "a panic since it started") and with the window's job left out of the
    /// agents' refusal (the agent could take control mid-job).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_window_check_runs_to_its_end_over_an_agent_s_control() {
        let truth = Truth { freq: [true, false, false], ..Truth::default() };
        let r = rig("window-job", truth, None);
        let s = &r.server;
        let ids = plug(s, &[(JackId::Mg1Out(2), JackId::ExtFreqControl(1))]);
        let agent = s.new_session();
        agent.principal().claim(true, Duration::ZERO).expect("the agent takes control");
        let before = s.engine().read(|st| st.semantic());
        let window = s.window_session();
        let v = json_of(&window.verify_cords(verify(json!({}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let refused = agent.window_run_refusal();
        assert!(refused.as_deref().is_some_and(|why| why.contains("verify_cords")), "acquire_control asks this first: {refused:?}");
        assert!(agent.admit(Use::Edit).is_err(), "the agent cannot change the patch mid-job");
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "done", "{job:#}");
        assert_eq!(job["owner"], crate::server::WINDOW_OWNER, "{job:#}");
        let res = &job["result"]["content"];
        assert_eq!((res["cords"][0]["cable_id"].clone(), res["cords"][0]["verdict"].clone()), (json!(ids[0]), json!("plugged")), "{res:#}");
        assert_eq!(res["live_patch"], "put back as it was", "{res:#}");
        assert_eq!(s.engine().read(|st| st.semantic()), before);
        assert_eq!(s.budget().takes_used, 0, "the window's takes are charged nothing");
        let control = s.engine().control_status();
        assert!(control.lease.is_none(), "{:?}", control.lease);
        assert_eq!(control.last_window_takeover.map(|t| t.from), Some(agent.session_label()), "the window took control from the agent");
        assert!(agent.window_run_refusal().is_none(), "once the job has ended the agent may ask again");
        assert!(agent.principal().claim(true, Duration::ZERO).is_ok());
    }

    #[test]
    fn a_take_patch_plays_one_panel_with_only_the_probed_path_switched() {
        let all = [
            VirtualCable::new(JackId::Mg2Out(3), JackId::ExtPeakFreqControl(2), ""),
            VirtualCable::new(JackId::Mg1Out(1), JackId::ExtReleaseControl(1), ""),
            VirtualCable::new(JackId::GegOut(1), JackId::ExtReleaseControl(3), ""),
        ];
        let original = SemanticPatch::default();
        let peak = plan_cord(&all[0], &all).unwrap();
        let (control, play) = take_patch(&original, &peak, false, 0.5);
        let (probe, _) = take_patch(&original, &peak, true, 0.5);
        assert_eq!(play, 1);
        assert_eq!((control.panels[1].reso_intensity, probe.panels[1].reso_intensity), (0.0, cables::RESO_GATE_ON));
        assert_eq!((control.mixer.ch1_on, control.mixer.ch2_on, control.mixer.ch3_on), (false, true, false));
        assert_eq!(control.panels[2].mg2_freq, MG2_PROBE_FREQ, "the source's MG2 runs at its probe rate");
        assert_eq!(peak.source_kind, SourceKind::FreeRunning);
        // A twin's control plays the one other panel with no cord in its own EXT RELEASE.
        let release = plan_cord(&all[1], &all).unwrap();
        assert_eq!((release.panel, release.control_panel, release.gap_ms), (0, 1, RELEASE_GAP_MS));
        let (control, play) = take_patch(&original, &release, false, 0.5);
        assert_eq!((play, control.panels[1].em_release, control.mixer.ch2_on, control.mixer.ch1_on), (1, cables::TWIN_RELEASE, true, false));
        let busy = [all[1].clone(), all[2].clone(), VirtualCable::new(JackId::Mg1Out(2), JackId::ExtReleaseControl(2), "")];
        assert!(plan_cord(&busy[0], &busy).unwrap_err().contains("no panel can play the control"));
        let into_junction = VirtualCable::new(JackId::Mg1Out(1), JackId::Junction(1), "");
        assert!(plan_cord(&into_junction, std::slice::from_ref(&into_junction)).unwrap_err().contains("junction"));
    }

    #[test]
    fn brightness_reads_a_moving_centroid_as_spread_and_a_drift_as_none() {
        let steady = vec![1000.0f32; 40];
        let (median, spread) = brightness(&steady).unwrap();
        assert!((median - 1200.0 * 1000f64.log2()).abs() < 1e-6 && spread.abs() < 1e-9);
        // A straight glide up an octave is taken out; a +/- 300 cent wobble is not.
        let glide: Vec<f32> = (0..40).map(|i| 1000.0 * (i as f32 / 39.0).exp2()).collect();
        assert!(brightness(&glide).unwrap().1 < 1.0);
        let wobble: Vec<f32> = (0..40).map(|i| 1000.0 * (0.25 * (i as f32 * 0.9).sin()).exp2()).collect();
        assert!(brightness(&wobble).unwrap().1 > 400.0, "{:?}", brightness(&wobble));
        assert!(brightness(&steady[..4]).is_none());
    }
}
