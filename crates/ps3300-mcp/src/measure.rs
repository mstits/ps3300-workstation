//! Plays notes on the synth while recording an audio input, then measures
//! each held note with `ps3300_audio::Analyzer`. Reference clips are measured
//! by the same analyzer, so the synth and the original are read the same way.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ps3300_audio::analysis::CLIP_DBFS;
use ps3300_audio::consent::Recording as RecordingPermit;
use ps3300_audio::gesture::{DEFAULT_BAND_HZ, band_around};
use ps3300_audio::hub::peak_dbfs;
use ps3300_audio::{
    Analyzer, AudioHub, GestureComparison, GesturePath, GuardWatch, HubInput, NoteAnalysis, NoteWindow, PREFLIGHT_MIN_DBFS, PREFLIGHT_MIN_SNR_DB,
    PitchTracker, Recorder, Recording, compare_paths, loudest_dbfs, median_window_dbfs, reached_dbfs, wav,
};
use ps3300_core::OctaveFootage;
use ps3300_core::profile::PanelCorrection;
use ps3300_core::scala::TuningCorrection;
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::trajectory::TrajectorySpec;
use ps3300_midi::Engine;
use serde_json::{Value, json};

use crate::clock::unix_ms;
use crate::meant_input::{self, Reading};

/// What stopped a take early: the panic, which the workstation window also
/// sends when it takes control from the agent.
pub const STOPPED_BY: &str = "stopped by PANIC or by the person at the workstation taking control";

/// What a job that sets knobs under its own takes (explore_region, search_patch) watches for: a
/// trajectory (play_trajectory, play_factory_gesture) or a MIDI file starting under it. Either
/// rewrites the sound every tick, so a take made under it measures that sound and not the job's
/// point, and the patch the job's later points build on is the playback's, even after it ends.
/// measure's repeated takes of the live patch against a reference watch for the same thing.
#[derive(Debug, Clone, Copy)]
pub struct PlaybackWatch {
    epoch: u64,
    panics: u64,
}

impl PlaybackWatch {
    /// Watch from now.
    pub fn start(engine: &Engine) -> Self {
        Self { epoch: engine.playback_epoch(), panics: engine.panic_count() }
    }

    /// The panic count when the watch started.
    pub fn panics(&self) -> u64 {
        self.panics
    }

    /// Why the job must stop: a trajectory or a MIDI file playing now ("started" when it started
    /// since the watch did, "is playing" when it was already playing then), or one that played
    /// since the watch started. `None` after a panic, which every job already stops on with its own
    /// reason.
    pub fn taken_over(&self, engine: &Engine) -> Option<String> {
        if engine.panic_count() != self.panics {
            return None;
        }
        let st = engine.status();
        let moved = engine.playback_epoch() != self.epoch;
        let how = if moved { "started" } else { "is playing" };
        let what = match (st.trajectory, st.midi_playback) {
            (Some(t), _) => format!("trajectory {} {how}", t.name),
            (None, Some(m)) => format!("MIDI file {} {how}", m.name),
            (None, None) if moved => "a trajectory or a MIDI file played".to_string(),
            (None, None) => return None,
        };
        Some(format!(
            "{what} under it, and a playback rewrites the sound every tick, so a take under it would measure the \
             playback's sound, not the patch the take is for"
        ))
    }
}

/// A modulation switch can explain a rejected steady pitch. It cannot prove
/// which note sounded. Preserve the rejection, measurements and original detail.
fn explain_pitch_fit(note: &mut NoteAnalysis, patch: &SemanticPatch, panel: Option<u8>) {
    if note.verdict != "wrong_note" {
        return;
    }
    let active: Vec<_> = patch.panels.iter().enumerate().filter_map(|(i, p)| {
        let selected = panel.is_none_or(|index| usize::from(index) == i);
        (selected && patch.mixer.channel_on(i) && patch.mixer.channel_volume(i) > 0.0
            && p.sg_mod_on && (p.sg_mod_mg1 > 0.0 || p.sg_mod_ext > 0.0))
            .then_some(["LEFT", "CENTER", "RIGHT"][i])
    }).collect();
    if !active.is_empty() {
        let panels = active.join(", ");
        let detail = note.verdict_detail.get_or_insert_default();
        if !detail.is_empty() {
            detail.push_str(". ");
        }
        detail.push_str(&format!(
            "Frequency modulation was enabled on {panels} at the start of the take. A moving pitch can fail this steady-note check. \
             For tuning, test one panel with sg_mod_on set to false, then restore it. For a deliberate glide, use compare_gesture with a reference."
        ));
    }
}

/// The longest take, seconds of notes plus gaps.
pub const MAX_TAKE_S: f32 = 120.0;
pub const MAX_NOTES: usize = 24;

pub struct PlannedNote {
    pub key: u8,
    pub hold_ms: u64,
    /// Cents the note is meant to sound off equal temperament, such as a temperament target. The
    /// analysis expects that pitch, so its wrong-note window is centred on the target, and the
    /// note's cents_off is read from the target.
    pub expect_cents: f32,
    /// Keys held with this one for the same hold, a chord: the note is read as one tone of it
    /// (`Analyzer::analyze_chord_tone`). Empty for a lone note. Folded already, none equal to `key`.
    pub with_keys: Vec<u8>,
}

/// The pitch a planned note should sound at, as a MIDI number.
pub fn expected_midi(key: u8, offset_semitones: f32, expect_cents: f32) -> f32 {
    f32::from(key) + offset_semitones + expect_cents / 100.0
}

pub struct TakeOptions {
    pub gap_ms: u64,
    /// 0-based panel, or every panel.
    pub panel: Option<u8>,
    pub offset_semitones: Option<f32>,
    pub device: Option<String>,
    /// 0-based input channel.
    pub channel: u16,
    pub save_wav: Option<PathBuf>,
}

pub struct Take {
    pub device: String,
    pub sample_rate: u32,
    pub offset_semitones: f32,
    /// The key actually played (after folding) and its measurement.
    pub notes: Vec<(u8, NoteAnalysis)>,
    pub saved_wav: Option<String>,
    /// Set when the save left the folders the disk budget covers over it (`save_take`).
    pub disk_budget: Option<Value>,
    /// The whole recording, pre-roll included, for a spectrogram.
    pub samples: Vec<f32>,
}

/// Write a take's WAV at `path` and, once it is written, add up the folders the disk budget
/// covers (`areas`) against `budget_bytes`: the disk_budget report when they are over it, logged
/// as a warning too (`retention::Usage::report`), else `None`. A take's save_wav always resolves
/// in the recordings jail (`server::jailed_wav`), so the takes pass the folders and the budget the
/// config sets (`retention::default_areas`, `retention::Policy::from_env`); a server's test
/// folders and `with_disk_budget` do not reach a take.
pub fn save_take(path: &std::path::Path, samples: &[f32], sample_rate: u32, areas: &[crate::retention::Area], budget_bytes: u64) -> Result<(String, Option<Value>), String> {
    wav::write_mono(path, samples, sample_rate)?;
    let over = crate::retention::usage(areas, budget_bytes).report(&format!("save_wav {}", path.display()));
    Ok((path.display().to_string(), over))
}

/// [`save_take`] into the folders and against the budget the config sets.
fn save_take_in_config(path: &std::path::Path, samples: &[f32], sample_rate: u32, permit: &RecordingPermit, engine: &Arc<Engine>) -> Result<(String, Option<Value>), String> {
    wav::write_recording(path, samples, sample_rate, permit)?;
    let home = crate::settings_tools::home_of(engine);
    let areas = home.as_ref().and_then(|h| h.data_dir()).map(crate::retention::areas_under).unwrap_or_default();
    let over = crate::retention::usage(&areas, crate::retention::Policy::from_env().budget_bytes).report(&format!("save_wav {}", path.display()));
    Ok((path.display().to_string(), over))
}

pub fn footage_semitones(f: OctaveFootage) -> f32 {
    match f {
        OctaveFootage::Ft16 => -24.0,
        OctaveFootage::Ft8 => -12.0,
        OctaveFootage::Ft4 => 0.0,
        OctaveFootage::Ft2 => 12.0,
    }
}

/// Semitones from the key played to the pitch that sounds: footage plus COARSE of
/// the panel heard loudest (highest mixer volume among those switched on; on a
/// tie, the higher footage, which is the pitch the ear follows).
pub fn sounding_offset(patch: &SemanticPatch, panel: Option<usize>) -> f32 {
    let candidates: Vec<usize> = match panel {
        Some(p) => vec![p.min(2)],
        None => (0..3).filter(|&i| patch.mixer.channel_on(i) && patch.mixer.channel_volume(i) > 0.0).collect(),
    };
    let key = |i: usize| (patch.mixer.channel_volume(i), footage_semitones(patch.panels[i].scale));
    let best = candidates
        .into_iter()
        .max_by(|&a, &b| {
            let ((va, fa), (vb, fb)) = (key(a), key(b));
            va.total_cmp(&vb).then(fa.total_cmp(&fb))
        })
        .unwrap_or(0);
    let p = &patch.panels[best];
    footage_semitones(p.scale) + p.coarse_semitones.round()
}

/// Sleep for `ms`, checking every 20 ms for a panic. False when one happened.
async fn wait_unless_panic(engine: &Engine, panics: u64, ms: u64) -> bool {
    wait_until_unless_panic(engine, panics, Instant::now() + Duration::from_millis(ms)).await
}

/// Keep a single time base across a take. A relative sleep after each
/// submission adds every late wake and every clip check to the following
/// notes. Recover only sub-tick delays from the gap. After a stall, start
/// a new grid instead of rushing the release or sending catch-up notes.
fn next_note_deadline(planned: Instant, at: Instant, hold_ms: u64, gap_ms: u64) -> Instant {
    use ps3300_midi::engine::TICK;
    let gap = Duration::from_millis(gap_ms);
    let start = if at.saturating_duration_since(planned) < TICK && gap >= 2 * TICK { planned } else { at };
    start + Duration::from_millis(hold_ms) + gap
}

async fn wait_until_unless_panic(engine: &Engine, panics: u64, until: Instant) -> bool {
    loop {
        if engine.panic_count() != panics || ps3300_midi::operation::Operation::check(engine).is_err() {
            return false;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        tokio::time::sleep(left.min(Duration::from_millis(20))).await;
    }
}

/// Silence recorded before the first note, ms.
const PRE_ROLL_MS: u64 = 250;

/// True when the recorder wrote at least 40% of the audio expected over `waited_ms`.
fn writing_confirmed(before: usize, after: usize, sample_rate: u32, waited_ms: u64) -> bool {
    let expected = sample_rate as f32 * waited_ms as f32 / 1000.0;
    after.saturating_sub(before) as f32 >= 0.4 * expected
}

/// The refusal for a first note whose loudest 10 ms is under `PREFLIGHT_MIN_DBFS`, or less than
/// `PREFLIGHT_MIN_SNR_DB` above `floor_dbfs` (the silence before it), naming the input gain.
/// None when the level is fine.
pub fn preflight_error(level_dbfs: f32, floor_dbfs: f32, device: &str, channel: u16) -> Option<String> {
    routed_preflight(level_dbfs, floor_dbfs, device, channel, None)
}

// A switched-off unit can still leave weak pitched lines on the synth input.
// Keep the same rejection threshold. Never diagnose a mixer mute as low gain.
fn muted_route(patch: &SemanticPatch, panel: Option<u8>) -> Option<&'static str> {
    let audible = |i| patch.mixer.channel_on(i) && patch.mixer.channel_volume(i) > 0.;
    match panel {
        Some(p) => ps3300_core::cc::PANEL_NAMES.get(usize::from(p)).copied().filter(|_| !audible(usize::from(p))),
        None => (!(0..3).any(audible)).then_some("all units"),
    }
}

fn routed_preflight(level_dbfs: f32, floor_dbfs: f32, device: &str, channel: u16, muted: Option<&str>) -> Option<String> {
    let snr = level_dbfs - floor_dbfs;
    let why = if level_dbfs < PREFLIGHT_MIN_DBFS {
        format!("under {PREFLIGHT_MIN_DBFS:.0} dBFS")
    } else if snr < PREFLIGHT_MIN_SNR_DB {
        format!("only {snr:.0} dB over the input's noise ({floor_dbfs:.0} dBFS before the note), under {PREFLIGHT_MIN_SNR_DB:.0} dB")
    } else {
        return None;
    };
    if let Some(unit) = muted {
        return Some(format!(
            "preflight: the first note peaked at {level_dbfs:.0} dBFS on {device} input {}, {why}. The mixer shows {unit} muted. \
             Check SIGNAL and channel volume before adjusting input gain. Nothing was measured.",
            channel + 1
        ));
    }
    Some(format!(
        "preflight: the first note peaked at {level_dbfs:.0} dBFS on {device} input {}, {why}, so the upper harmonics \
         would sit on the input's noise floor. Check routing, SIGNAL, channel volume and cable before adjusting INPUT GAIN. Nothing was measured.",
        channel + 1
    ))
}

/// The refusal for audio with a sample at or above `CLIP_DBFS`, naming the input gain. `what` says
/// which part of the take it was ("note 2 of 3", "the take"). None when the peak is under it. A
/// clipped input flattens the waveform and adds harmonics the synth does not make, so nothing of
/// such a take is measured. A refusal is logged.
pub fn clip_error(what: &str, peak_dbfs: f32, device: &str, channel: u16) -> Option<String> {
    (peak_dbfs >= CLIP_DBFS).then(|| {
        let e = format!(
            "preflight: {what} peaked at {peak_dbfs:.1} dBFS on {device} input {}, at or above the {CLIP_DBFS} dBFS clip \
             line, so the input was overloaded and its flattened peaks would read as harmonics the synth does not make. \
             Turn the INPUT GAIN for that input down (or the panel's mixer volume), then retake. Nothing was measured.",
            channel + 1
        );
        tracing::warn!("take refused: {e}");
        e
    })
}

/// `why` without its closing full stop, for a caller that puts its own punctuation after it: a
/// take's errors end in a sentence ("Nothing was measured."), and ". " after one gave "..".
pub fn clause(why: &str) -> &str {
    why.trim_end().trim_end_matches('.')
}

/// Arms the level guard on the input a take records, once it is open and before anything plays.
/// `None` when a guard watches that input already.
pub(crate) type ArmOn = Box<dyn Fn(&Arc<HubInput>) -> Option<GuardWatch> + Send + Sync>;

tokio::task_local! {
    /// What the take in this task tells of the input it opened ([`heard_by`]).
    static ARM_ON: ArmOn;
}

/// Run `take` with its input given to `arm`, whoever opened it: an input the take opens for itself
/// is in no hub slot, so only the take can say which it is.
pub(crate) fn heard_by<F: Future>(arm: ArmOn, take: F) -> impl Future<Output = F::Output> {
    ARM_ON.scope(arm, take)
}

/// A take's recorder and the level guard on its input, if it has one of its own.
struct TakeRecorder {
    rec: Recorder,
    permit: RecordingPermit,
    watch: Option<GuardWatch>,
}

impl std::ops::Deref for TakeRecorder {
    type Target = Recorder;

    fn deref(&self) -> &Recorder {
        &self.rec
    }
}

impl TakeRecorder {
    /// Stop the guard, then the recorder: that closes an input of the take's own, which a guard
    /// still on it would stop the synth for as blind. Waits for both, so off the runtime. A take
    /// the guard stopped at its very end is no take.
    fn stop(self) -> Result<Recording, String> {
        let trip = self.watch.and_then(GuardWatch::disarm);
        let result = self.rec.stop_measurement();
        self.permit.check()?;
        trip.map_or(result, |t| Err(t.message()))
    }
}

/// The recorder for a take: on the hub's input, or on the one the call named, opened for it.
fn open_recorder(hub: &AudioHub, device: Option<&str>, channel: u16) -> Result<(Recorder, RecordingPermit), String> {
    let Reading { input, private, permit } = meant_input::reading(hub, device, channel, "a take from this input")?;
    Recorder::on_input(input, private).map(|rec| (rec, permit))
}

async fn stop_quietly(rec: TakeRecorder) {
    drop(crate::jobs::blocking(move || rec.stop()).await);
}

/// Start the recorder on `hub`, record `PRE_ROLL_MS` of silence and confirm the buffer grew over
/// it before anything plays. Returns the recorder and the pre-roll's median 10 ms level (dBFS),
/// the input's own noise. `panics` is the count the caller started from; a panic before the
/// first note returns `Err(None)`.
async fn start_recorder(
    engine: &Engine,
    hub: &Arc<AudioHub>,
    panics: u64,
    device: Option<String>,
    channel: u16,
) -> Result<(TakeRecorder, f32), Option<String>> {
    let hub = hub.clone();
    let (rec, permit) = crate::jobs::blocking(move || open_recorder(&hub, device.as_deref(), channel))
        .await
        .map_err(|e| Some(format!("capture task failed: {e}")))?
        .map_err(Some)?;
    let watch = ARM_ON.try_with(|arm| arm(rec.input())).ok().flatten();
    let rec = TakeRecorder { rec, permit, watch };
    let before = rec.samples_recorded();
    if !wait_unless_panic(engine, panics, PRE_ROLL_MS).await {
        stop_quietly(rec).await;
        return Err(None);
    }
    if let Err(why) = rec.permit.check() {
        stop_quietly(rec).await;
        return Err(Some(why));
    }
    let after = rec.samples_recorded();
    if !writing_confirmed(before, after, rec.sample_rate, PRE_ROLL_MS) {
        let e = format!(
            "the recorder on {} is not writing: {} samples in {PRE_ROLL_MS} ms at {} Hz. Nothing was played.",
            rec.device,
            after.saturating_sub(before),
            rec.sample_rate
        );
        stop_quietly(rec).await;
        return Err(Some(e));
    }
    // The copy worker can lag the ring by one block. Check the exact
    // pre-roll used for the noise floor as well as the copier and stream.
    let head = rec.span(0.0, rec.seconds_at(Instant::now()));
    if head.is_empty() || head.iter().any(|v| !v.is_finite()) {
        stop_quietly(rec).await;
        return Err(Some("Invalid audio samples during pre-roll. Check the input. Nothing was played.".into()));
    }
    if let Err(reason) = rec.check_continuity() {
        stop_quietly(rec).await;
        return Err(Some(format!("{reason} Nothing was played.")));
    }
    let floor = median_window_dbfs(&head, rec.sample_rate);
    Ok((rec, floor))
}

/// The note a level check holds, let go once: at the end of its hold, by whoever ends the check, or
/// by the drop of the check. A PANIC has let it go already, and the same key may be the person's by
/// then, so nothing is sent after one.
#[derive(Clone)]
pub(crate) struct HeldNote {
    engine: Arc<Engine>,
    held: Arc<std::sync::Mutex<Option<Struck>>>,
}

struct Struck {
    /// The PANICs there had been.
    panics: u64,
    notes: Vec<(u8, Option<u8>)>,
    /// The wall clock at the strike's start and end, each with the hold on it, ms.
    until_ms: [u64; 2],
}

impl HeldNote {
    pub(crate) fn new(engine: &Arc<Engine>) -> Self {
        Self { engine: engine.clone(), held: Arc::default() }
    }

    /// Strike `key` on `panel` for `hold_ms`. No swoop is played with it, so no knob moves.
    fn strike(&self, key: u8, panel: Option<u8>, hold_ms: u64) -> Result<(), String> {
        let mut held = crate::poison::lock(&self.held, "level check note");
        let panics = self.engine.panic_count();
        let from = unix_ms();
        let notes = self.engine.sustain(&[(key, panel)], 100, hold_ms)?;
        *held = Some(Struck { panics, notes, until_ms: [from, unix_ms()].map(|at| at + hold_ms) });
        Ok(())
    }

    /// Whether `status` has notes held for a fixed time that are not this one's. The same key counts
    /// too: it is this one's only if it is held to the time this one is.
    pub(crate) fn others_sound(&self, status: &ps3300_midi::EngineStatus) -> bool {
        let Some(a) = status.audition.as_ref().filter(|a| a.until_ms > unix_ms()) else { return false };
        let held = crate::poison::lock(&self.held, "level check note");
        !held.as_ref().is_some_and(|s| {
            (s.until_ms[0]..=s.until_ms[1]).contains(&a.until_ms) && s.notes.iter().all(|(key, panel)| a.panel == *panel && a.notes == [*key])
        })
    }

    pub(crate) fn let_go(&self) {
        let held = crate::poison::lock(&self.held, "level check note").take();
        if let Some(Struck { panics, notes, .. }) = held
            && panics == self.engine.panic_count()
        {
            self.engine.release(&notes);
        }
    }
}

/// Lets the note go when a level check returns or is dropped.
struct LetGo(HeldNote);

impl Drop for LetGo {
    fn drop(&mut self) {
        self.0.let_go();
    }
}

/// What one held note left on the input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NoteLevel {
    /// The median 10 ms of the 0.2 s before it.
    pub before_dbfs: f32,
    /// What it reached for 0.1 s in all (`reached_dbfs`).
    pub level_dbfs: f32,
    pub peak_dbfs: f32,
    /// The change over the hold's last two steps of 0.2 s, the earlier first, dB.
    pub grew_db: [f32; 2],
    /// Every sample before and under it was exactly zero.
    pub exact_silence: bool,
}

/// How far a level check has come.
pub(crate) enum LevelStep {
    /// The recorder writes: the input's level in the silence before the first note.
    Silence(f32),
    Playing(Option<u8>),
    Read(Option<u8>, NoteLevel),
}

/// The notes of a level check.
pub(crate) struct LevelCheck {
    pub key: u8,
    pub hold_ms: u64,
    /// One note each; `None` sounds every panel.
    pub panels: Vec<Option<u8>>,
    pub channel: u16,
    pub panics: u64,
    pub note: HeldNote,
}

/// How often a level check asks whether it may go on.
const LEVEL_LOOK: Duration = Duration::from_millis(50);
/// The stretch a level before a note is read over, seconds.
const LEVEL_BEFORE_S: f32 = 0.2;
/// How long a check waits after a note for the input to come back, and how near to the silence of
/// the start that is.
const DIES_AWAY: (Duration, Duration) = (Duration::from_millis(500), Duration::from_secs(2));
pub(crate) const BACK_WITHIN_DB: f32 = 6.0;
/// An input that sends zeros reads as no level at all, and nothing can be so far over that.
const LEAST_DBFS: f32 = -100.0;

/// Play one note per panel and read the level each one left on the synth input. It records once
/// over all of them, saves no file and reads no pitch, and a note that is not heard is a reading
/// and not an error. `may_go_on` is asked before each note and every 50 ms; its refusal ends the
/// check, lets the note go and is returned. `on` hears each step, so what was read stays read when
/// a later note is ended.
pub(crate) async fn levels_since(
    engine: Arc<Engine>,
    hub: Arc<AudioHub>,
    c: LevelCheck,
    may_go_on: impl Fn() -> Result<(), String>,
    mut on: impl FnMut(LevelStep),
) -> Result<(), String> {
    let _let_go = LetGo(c.note.clone());
    let until = async |end: Instant| loop {
        may_go_on()?;
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok::<(), String>(());
        }
        tokio::time::sleep(left.min(LEVEL_LOOK)).await;
    };
    may_go_on()?;
    let (rec, floor) = match start_recorder(&engine, &hub, c.panics, None, c.channel).await {
        Ok(r) => r,
        Err(why) => {
            may_go_on()?;
            return Err(why.unwrap_or_else(|| STOPPED_BY.into()));
        }
    };
    on(LevelStep::Silence(floor.max(LEAST_DBFS)));
    let level_now = |rec: &TakeRecorder| {
        let now = rec.seconds_at(Instant::now());
        median_window_dbfs(&rec.span(now - LEVEL_BEFORE_S, now), rec.sample_rate).max(LEAST_DBFS)
    };
    let mut played = Ok(());
    for (i, &panel) in c.panels.iter().enumerate() {
        played = async {
            may_go_on()?;
            let at = Instant::now();
            let start_s = rec.seconds_at(at);
            let quiet = rec.span(start_s - LEVEL_BEFORE_S, start_s);
            c.note.strike(c.key, panel, c.hold_ms).map_err(|e| format!("the note was not played: {e}"))?;
            on(LevelStep::Playing(panel));
            until(at + Duration::from_millis(c.hold_ms)).await?;
            let end_s = start_s + c.hold_ms as f32 / 1000.0;
            let held = rec.span(start_s, end_s);
            c.note.let_go();
            let step = |back: f32| median_window_dbfs(&rec.span(end_s - (back + 1.0) * LEVEL_BEFORE_S, end_s - back * LEVEL_BEFORE_S), rec.sample_rate);
            let (last, middle, first) = (step(0.0), step(1.0), step(2.0));
            on(LevelStep::Read(
                panel,
                NoteLevel {
                    before_dbfs: median_window_dbfs(&quiet, rec.sample_rate).max(LEAST_DBFS),
                    level_dbfs: reached_dbfs(&held, rec.sample_rate).max(LEAST_DBFS),
                    peak_dbfs: peak_dbfs(&held).max(LEAST_DBFS),
                    grew_db: [middle - first, last - middle].map(|d| if d.is_finite() { d } else { 0.0 }),
                    exact_silence: quiet.iter().chain(&held).all(|v| *v == 0.0),
                },
            ));
            rec.check_continuity()?;
            if i + 1 < c.panels.len() {
                let off = Instant::now();
                until(off + DIES_AWAY.0).await?;
                while level_now(&rec) > floor.max(LEAST_DBFS) + BACK_WITHIN_DB && off.elapsed() < DIES_AWAY.1 {
                    until(Instant::now() + LEVEL_LOOK).await?;
                }
            }
            Ok::<(), String>(())
        }
        .await;
        if played.is_err() {
            break;
        }
    }
    c.note.let_go();
    // What the recorder says as it stops counts too: a permission taken back, or the level guard.
    let stopped = crate::jobs::blocking(move || rec.stop()).await.map_err(|e| format!("capture task failed: {e}"))?;
    played.and(stopped.map(|_| ()))
}

/// Play `notes` one at a time and measure each one, recording through `hub`. A panic stops the
/// take before its next note and returns an error; so does a note with a sample at or above
/// `CLIP_DBFS`, and the take is refused when one lies anywhere else in it.
pub async fn run(engine: Arc<Engine>, hub: Arc<AudioHub>, notes: Vec<PlannedNote>, o: TakeOptions) -> Result<Take, String> {
    let panics = engine.panic_count();
    run_since(engine, hub, notes, o, panics).await
}

/// `run`, stopped by any panic since the count was `panics`, so a caller that makes several takes
/// stops them all on one panic.
pub async fn run_since(engine: Arc<Engine>, hub: Arc<AudioHub>, notes: Vec<PlannedNote>, o: TakeOptions, panics: u64) -> Result<Take, String> {
    let patch = engine.read(|s| SemanticPatch::from_hardware(&s.live_patch));
    let muted = muted_route(&patch, o.panel);
    let offset = o.offset_semitones.unwrap_or_else(|| sounding_offset(&patch, o.panel.map(usize::from)));
    let stopped = |played: usize| {
        format!("{STOPPED_BY} after {played} of {} notes; nothing was measured", notes.len())
    };
    let (rec, input_floor) = match start_recorder(&engine, &hub, panics, o.device.clone(), o.channel).await {
        Ok(r) => r,
        Err(e) => return Err(e.unwrap_or_else(|| stopped(0))),
    };
    let mut windows: Vec<(u8, NoteWindow, Vec<f32>)> = Vec::with_capacity(notes.len());
    let mut planned = Instant::now();
    for (i, n) in notes.iter().enumerate() {
        if engine.panic_count() != panics {
            stop_quietly(rec).await;
            return Err(stopped(i));
        }
        let at = Instant::now();
        // A stopped worker refuses the key: the take ends here with why, not as a quiet take.
        let keys: Vec<u8> = std::iter::once(n.key).chain(n.with_keys.iter().copied()).collect();
        let op = ps3300_midi::operation::Operation::current().unwrap_or_else(|| ps3300_midi::operation::Operation::new(panics));
        let played = match ps3300_midi::operation::Operation::enter(Some(op), || engine.try_audition_on(&keys, 100, n.hold_ms, o.panel)) {
            Ok(k) => k,
            Err(e) => {
                stop_quietly(rec).await;
                tracing::warn!("take refused: note {} of {} was not played: {e}", i + 1, notes.len());
                return Err(format!("note {} of {} was not played: {e}. Nothing was measured.", i + 1, notes.len()));
            }
        };
        let key = played.first().copied().unwrap_or(n.key);
        // The chord's other tones as the worker played them, at the same footage offset.
        let others: Vec<f32> = played.iter().skip(1).map(|&k| expected_midi(k, offset, 0.0)).collect();
        let start_s = rec.seconds_at(at);
        let off_s = start_s + n.hold_ms as f32 / 1000.0;
        let end_s = off_s + o.gap_ms as f32 / 1000.0;
        // Never include the next attack in a recovered release window.
        if let Some((_, prior, _)) = windows.last_mut() {
            prior.end_s = prior.end_s.min(start_s);
        }
        windows.push((key, NoteWindow { expected_midi: expected_midi(key, offset, n.expect_cents), start_s, off_s, end_s }, others));
        planned = if i + 1 == notes.len() {
            // No next onset to align. Record the entire final release.
            at + Duration::from_millis(n.hold_ms + o.gap_ms)
        } else {
            next_note_deadline(planned, at, n.hold_ms, o.gap_ms)
        };
        if !wait_until_unless_panic(&engine, panics, planned).await {
            stop_quietly(rec).await;
            return Err(stopped(i + 1));
        }
        // Each note is checked for a clip as soon as it has played, so a take that overloads the
        // input stops there; the first note also gets the level preflight.
        let held = rec.span(start_s, off_s);
        let refused = clip_error(&format!("note {} of {}", i + 1, notes.len()), peak_dbfs(&held), &rec.device, o.channel)
            .or_else(|| if i == 0 { routed_preflight(loudest_dbfs(&held, rec.sample_rate), input_floor, &rec.device, o.channel, muted) } else { None });
        if let Some(e) = refused {
            stop_quietly(rec).await;
            return Err(e);
        }
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (save, channel) = (o.save_wav, o.channel);
    crate::jobs::blocking(move || {
        let permit = rec.permit.clone();
        let r = rec.stop()?;
        // The whole take, gaps and releases included, which the held spans above leave out.
        if let Some(e) = clip_error("the take", peak_dbfs(&r.samples), &r.device, channel) {
            return Err(e);
        }
        let (saved_wav, disk_budget) = match save {
            Some(p) => {
                let (saved, over) = save_take_in_config(&p, &r.samples, r.sample_rate, &permit, &engine)?;
                (Some(saved), over)
            }
            None => (None, None),
        };
        let an = Analyzer::new(r.sample_rate);
        let panel = o.panel;
        let notes = windows
            .iter()
            .map(|(k, w, others)| {
                let mut note = if others.is_empty() { an.analyze_note(&r.samples, w) } else { an.analyze_chord_tone(&r.samples, w, others) };
                explain_pitch_fit(&mut note, &patch, panel);
                (*k, note)
            })
            .collect();
        Ok(Take { device: r.device, sample_rate: r.sample_rate, offset_semitones: offset, notes, saved_wav, disk_budget, samples: r.samples })
    })
    .await
    .map_err(|e| format!("analysis task failed: {e}"))?
}

/// A note in a reference clip: the pitch expected and where it is held.
pub struct ReferenceSpan {
    pub expected_midi: f32,
    pub start_s: f32,
    pub end_s: f32,
    /// The other tones of a chord sounding over the span, as MIDI pitches; empty for a lone note.
    /// The note is then read as one tone of it, as the take's is.
    pub others_midi: Vec<f32>,
}

/// Measure spans of a reference WAV. The onset search starts 100 ms before
/// `start_s + 0.1`, i.e. at the given start, so the tail of a previous legato
/// note is not read as this one. A span that clips (`reference_clip_error`) refuses the whole
/// reference, as a clipped take is refused.
pub fn analyze_reference(path: &std::path::Path, channel: Option<u16>, spans: &[ReferenceSpan]) -> Result<Vec<NoteAnalysis>, String> {
    let (x, sr) = wav::read_mono(path, channel)?;
    let len_s = x.len() as f32 / sr as f32;
    for s in spans {
        if s.end_s > len_s || s.start_s >= s.end_s {
            return Err(format!("span {:.2}-{:.2} s is outside the {len_s:.1} s reference", s.start_s, s.end_s));
        }
    }
    if let Some(e) = reference_clip_error(path, channel, &x, sr, spans) {
        return Err(e);
    }
    let an = Analyzer::new(sr);
    Ok(spans
        .iter()
        .map(|s| {
            let w = NoteWindow { expected_midi: s.expected_midi, start_s: s.start_s + 0.1, off_s: s.end_s, end_s: s.end_s };
            if s.others_midi.is_empty() { an.analyze_note(&x, &w) } else { an.analyze_chord_tone(&x, &w, &s.others_midi) }
        })
        .collect())
}

/// A reference span holding this many samples in a row at or above `CLIP_DBFS` is refused as
/// clipped: the line a take is refused at, so both sides of a comparison pass the same
/// check. A single sample at the line is left alone: a lone peak is not a held one. A clean
/// recording normalized to within 0.5 dB of full scale also holds runs at the line, and this
/// check cannot tell it from a clipped one, so it is refused too and the refusal says so.
pub const REFERENCE_CLIP_RUN: usize = 2;

/// The longest run of consecutive samples of `x` whose magnitude is at or above `CLIP_DBFS`.
pub fn clip_run(x: &[f32]) -> usize {
    let line = 10f32.powf(CLIP_DBFS / 20.0);
    let (mut run, mut longest) = (0usize, 0usize);
    for v in x {
        run = if v.abs() >= line { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

/// The refusal for a reference whose note spans hold `REFERENCE_CLIP_RUN` or more samples in a row
/// at or above `CLIP_DBFS`, naming each such note; None when none does. `mono` is the reference as
/// read (`channel`, or every channel averaged), at `sr`. When the channels are averaged each one is
/// checked as well, since a clip on one channel is diluted in the average but its flattened peaks
/// are still in it. A refusal is logged. measure with reference_wav and search_patch's
/// compare_to_reference field read their reference through it (`analyze_reference`).
pub fn reference_clip_error(path: &std::path::Path, channel: Option<u16>, mono: &[f32], sr: u32, spans: &[ReferenceSpan]) -> Option<String> {
    let times: Vec<(f32, f32)> = spans.iter().map(|s| (s.start_s, s.end_s)).collect();
    clipped_spans_error(
        path,
        channel,
        mono,
        sr,
        &times,
        |i| format!("note {}", i + 1),
        "Flattened peaks read as harmonics the original does not have, so every harmonic of those notes would be scored against them.",
    )
}

/// `reference_clip_error` for a gesture's reference: the one span `start_s` to `end_s`, named
/// "the span". A gesture take is refused at the same line (`clip_error`, "the gesture's take"), so
/// both sides of compare_gesture's score pass one check. search_patch's compare_gesture mode reads
/// its reference through it.
pub fn gesture_reference_clip_error(path: &std::path::Path, channel: Option<u16>, mono: &[f32], sr: u32, start_s: f32, end_s: f32) -> Option<String> {
    clipped_spans_error(
        path,
        channel,
        mono,
        sr,
        &[(start_s, end_s)],
        |_| "the span".to_string(),
        "Flattened peaks move the level path, and can move the pitch path, that the take is scored against, as a clipped take's would.",
    )
}

/// One span of a reference WAV read as a texture (`ps3300_audio::texture::analyze_texture`), the
/// reading measure's texture mode gives its take. Refused when the span lies outside the file, when
/// it clips (the line a take is refused at, as `gesture_reference_clip_error` checks it), and when
/// the analysis refuses it: a sample rate under `texture::MIN_SAMPLE_RATE`, or a span shorter than
/// one frame. Each refusal is logged by the function that makes it or by the caller.
pub fn texture_reference(path: &std::path::Path, channel: Option<u16>, start_s: f32, end_s: f32) -> Result<ps3300_audio::texture::TextureProfile, String> {
    let (x, sr) = wav::read_mono(path, channel)?;
    let len_s = x.len() as f32 / sr as f32;
    if end_s > len_s || start_s >= end_s {
        return Err(format!("span {start_s:.2}-{end_s:.2} s is outside the {len_s:.1} s reference"));
    }
    let harm = "Flattened peaks spread flat content across the bands, which the take's band levels and flatness would be scored against.";
    if let Some(e) = clipped_spans_error(path, channel, &x, sr, &[(start_s, end_s)], |_| "the span".to_string(), harm) {
        return Err(e);
    }
    let a = ((start_s * sr as f32) as usize).min(x.len());
    let b = ((end_s * sr as f32) as usize).clamp(a, x.len());
    ps3300_audio::texture::analyze_texture(&x[a..b], sr).map_err(|e| format!("the reference span of {}: {e}", path.display()))
}

/// The refusal for spans (`(start_s, end_s)`) of a reference that hold `REFERENCE_CLIP_RUN` or more
/// samples in a row at or above `CLIP_DBFS`, each named by `name` from its index, with `harm`
/// saying what the flattened peaks would do to the score. See `reference_clip_error`.
fn clipped_spans_error(
    path: &std::path::Path,
    channel: Option<u16>,
    mono: &[f32],
    sr: u32,
    spans: &[(f32, f32)],
    name: impl Fn(usize) -> String,
    harm: &str,
) -> Option<String> {
    let cut = |x: &[f32], (start_s, end_s): (f32, f32)| -> usize {
        let a = ((start_s.max(0.0) * sr as f32) as usize).min(x.len());
        let b = ((end_s * sr as f32) as usize).clamp(a, x.len());
        clip_run(&x[a..b])
    };
    // Per span: the longest run, and the file channel (0-based) it was found on when not the mono read.
    let mut worst: Vec<(usize, Option<u16>)> = spans.iter().map(|s| (cut(mono, *s), None)).collect();
    if channel.is_none() {
        // read_mono refuses a channel past the file's last, which ends the walk.
        for c in 0..u16::MAX {
            let Ok((x, _)) = wav::read_mono(path, Some(c)) else { break };
            for (w, s) in worst.iter_mut().zip(spans) {
                let run = cut(&x, *s);
                if run > w.0 {
                    *w = (run, Some(c));
                }
            }
        }
    }
    let clipped: Vec<String> = worst
        .iter()
        .zip(spans)
        .enumerate()
        .filter(|(_, ((run, _), _))| *run >= REFERENCE_CLIP_RUN)
        .map(|(i, ((run, on), (start_s, end_s)))| {
            let on = on.map_or(String::new(), |c| format!(" on the file's channel {}", c + 1));
            format!("{} ({start_s:.2}-{end_s:.2} s{on}, {run} samples in a row)", name(i))
        })
        .collect();
    if clipped.is_empty() {
        return None;
    }
    let e = format!(
        "the reference clips: {} at or above the {CLIP_DBFS} dBFS clip line, the line a take is refused at. {harm} Use \
         an unclipped copy of the recording, or spans that stay under the line. A file normalized to full scale also \
         reaches the line: if it is known to be unclipped, a copy turned down 1 dB passes. A clipped file turned down \
         passes too but keeps its flattened peaks, so do not do that. Nothing was played.",
        clipped.join(", ")
    );
    tracing::warn!("reference refused: {e}");
    Some(e)
}

/// What compare_gesture plays.
pub enum GesturePlay {
    /// One key held for `hold_ms` with the live patch's own modulation (MG, swoop), on one panel
    /// (0-based) or all.
    Note { key: u8, hold_ms: u64, panel: Option<u8> },
    /// Keys held together for `hold_ms` with the live patch, on one panel (0-based) or all.
    Chord { keys: Vec<u8>, hold_ms: u64, panel: Option<u8> },
    /// A trajectory, started as play_trajectory starts it (one undo step).
    Trajectory(Box<TrajectorySpec>),
}

/// Called once the recorder is confirmed writing, just before the gesture plays, so a watcher
/// on the hub's input (the level guard) starts on the input the take records from. What it
/// returns comes back in [`GestureTake::on_start`].
pub type OnStart = Box<dyn FnOnce() -> serde_json::Value + Send>;

pub struct GestureOptions {
    /// Recording kept after the gesture ends, ms, so its release is in the take.
    pub tail_ms: u64,
    pub device: Option<String>,
    /// 0-based input channel.
    pub channel: u16,
    pub save_wav: Option<PathBuf>,
    pub on_start: Option<OnStart>,
}

pub struct GestureTake {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub device: String,
    /// When the gesture was started, seconds into the take.
    pub start_s: f32,
    /// End of the recorded tail, seconds into the take.
    pub end_s: f32,
    /// What played: the key after folding, or the trajectory's name.
    pub played: String,
    pub saved_wav: Option<String>,
    /// Set when the save left the folders the disk budget covers over it (`save_take`).
    pub disk_budget: Option<Value>,
    /// What `GestureOptions::on_start` returned.
    pub on_start: Option<serde_json::Value>,
}

/// Record one gesture through `hub`. A panic stops it and returns an error; so does a gesture
/// whose loudest 10 ms is under `PREFLIGHT_MIN_DBFS`, and a take with a sample at or above
/// `CLIP_DBFS`.
pub async fn run_gesture(engine: Arc<Engine>, hub: Arc<AudioHub>, play: GesturePlay, o: GestureOptions) -> Result<GestureTake, String> {
    let panics = engine.panic_count();
    run_gesture_since(engine, hub, play, o, panics).await
}

pub(crate) async fn run_gesture_since(engine: Arc<Engine>, hub: Arc<AudioHub>, play: GesturePlay, o: GestureOptions, panics: u64) -> Result<GestureTake, String> {
    let stopped = || format!("{STOPPED_BY} during the gesture; nothing was measured");
    let (rec, input_floor) =
        start_recorder(&engine, &hub, panics, o.device.clone(), o.channel).await.map_err(|e| e.unwrap_or_else(stopped))?;
    let muted = match &play {
        GesturePlay::Note { panel, .. } | GesturePlay::Chord { panel, .. } => engine.read(|s| muted_route(&s.semantic(), *panel)),
        GesturePlay::Trajectory(_) => None,
    };
    let on_start = o.on_start.map(|f| f());
    let at = Instant::now();
    // A stopped worker refuses the keys: the take ends with why, not as a quiet take.
    let not_played = |e: String| {
        tracing::warn!("take refused: the gesture was not played: {e}");
        format!("the gesture was not played: {e}. Nothing was measured.")
    };
    let op = ps3300_midi::operation::Operation::current().unwrap_or_else(|| ps3300_midi::operation::Operation::new(panics));
    let (length_ms, played) = match &play {
        GesturePlay::Note { key, hold_ms, panel } => match ps3300_midi::operation::Operation::enter(Some(op), || engine.try_audition_on(&[*key], 100, *hold_ms, *panel)) {
            Ok(k) => (*hold_ms, format!("key {}", k.first().copied().unwrap_or(*key))),
            Err(e) => {
                stop_quietly(rec).await;
                return Err(not_played(e));
            }
        },
        GesturePlay::Chord { keys, hold_ms, panel } => match ps3300_midi::operation::Operation::enter(Some(op), || engine.try_audition_on(keys, 100, *hold_ms, *panel)) {
            Ok(k) => (*hold_ms, format!("keys {}", k.iter().map(u8::to_string).collect::<Vec<_>>().join(" "))),
            Err(e) => {
                stop_quietly(rec).await;
                return Err(not_played(e));
            }
        },
        GesturePlay::Trajectory(spec) => match ps3300_midi::operation::Operation::enter(Some(op), || engine.play_trajectory(spec)) {
            Ok(info) => (info.duration_ms, format!("trajectory {}", info.name)),
            Err(e) => {
                stop_quietly(rec).await;
                return Err(format!("trajectory rejected: {e}"));
            }
        },
    };
    let start_s = rec.seconds_at(at);
    let total_ms = length_ms + o.tail_ms;
    if !wait_unless_panic(&engine, panics, total_ms).await {
        stop_quietly(rec).await;
        return Err(stopped());
    }
    let (save, channel) = (o.save_wav, o.channel);
    crate::jobs::blocking(move || {
        let permit = rec.permit.clone();
        let r = rec.stop()?;
        if let Some(e) = clip_error("the gesture's take", peak_dbfs(&r.samples), &r.device, channel) {
            return Err(e);
        }
        let sr = r.sample_rate as f32;
        let a = ((start_s * sr) as usize).min(r.samples.len());
        let b = (((start_s + length_ms as f32 / 1000.0) * sr) as usize).clamp(a, r.samples.len());
        if let Some(e) = routed_preflight(loudest_dbfs(&r.samples[a..b], r.sample_rate), input_floor, &r.device, channel, muted) {
            return Err(e);
        }
        // Past every refusal: a refused take is not left on disk, nor written over a good one.
        let (saved_wav, disk_budget) = match save {
            Some(p) => {
                let (saved, over) = save_take_in_config(&p, &r.samples, r.sample_rate, &permit, &engine)?;
                (Some(saved), over)
            }
            None => (None, None),
        };
        Ok(GestureTake {
            samples: r.samples,
            sample_rate: r.sample_rate,
            device: r.device,
            start_s,
            end_s: start_s + total_ms as f32 / 1000.0,
            played,
            saved_wav,
            disk_budget,
            on_start,
        })
    })
    .await
    .map_err(|e| format!("analysis task failed: {e}"))?
}

/// A span of mono audio to track.
pub struct Clip<'a> {
    pub samples: &'a [f32],
    pub sample_rate: u32,
    pub from_s: f32,
    pub to_s: f32,
}

impl Clip<'_> {
    fn path(&self, band: (f32, f32)) -> GesturePath {
        GesturePath::new(PitchTracker::new(self.sample_rate, band.0, band.1).track(self.samples, self.from_s, self.to_s))
    }
}

/// Where a gesture's pitch is looked for when `DEFAULT_BAND_HZ` finds none, Hz: from the tracker's
/// lowest, under key 48 at 16' (32.7 Hz), to twice the default band's floor. The default band
/// starts at 50 Hz. A sawtooth at MIDI 24 to 27 (32.7 to 41.2 Hz) had no period the tracker
/// accepts from there up, so its reference was refused; from MIDI 28 to 31 the tracker read the
/// band's edge, and the fifth of padding either side still reached the fundamental.
const LOW_BAND_HZ: (f32, f32) = (20.0, 100.0);

/// The pitch band for a gesture: 50 to 2500 Hz, or `LOW_BAND_HZ` when that finds no pitch,
/// narrowed to a fifth past the reference's own path.
pub fn gesture_band(reference: &Clip) -> Result<(f32, f32), String> {
    band_around(&reference.path(DEFAULT_BAND_HZ)).or_else(|| band_around(&reference.path(LOW_BAND_HZ))).ok_or_else(|| {
        "the reference span has fewer than 5 pitched frames between 20 and 2500 Hz; check the span or set pitch_band_hz".into()
    })
}

/// Track the reference and the take with one pitch band and the same tracker, then compare them
/// from their onsets. With no band given, it is narrowed around the reference's own path. Both
/// sides are tracked with their level per band (`band_level_rms_db`); the band search does not
/// need it.
pub fn analyze_gesture(reference: &Clip, take: &Clip, band: Option<(f32, f32)>) -> Result<GestureComparison, String> {
    let band = match band {
        Some(b) => b,
        None => gesture_band(reference)?,
    };
    let used = PitchTracker::new(reference.sample_rate, band.0, band.1).band_hz();
    let path = |c: &Clip| GesturePath::new(PitchTracker::new(c.sample_rate, used.0, used.1).track_with_level_bands(c.samples, c.from_s, c.to_s));
    compare_paths(&path(reference), &path(take), used)
}

/// Cents off equal temperament per pitch class (C to B), from a take's clean notes, at full
/// precision (`cents_off_exact`): calibrate_tuning plans from these, and the 0.1-cent display
/// rounding would put each key up to 0.05 cents off.
pub fn cents_by_pitch_class(notes: &[(u8, NoteAnalysis)]) -> [Option<f32>; 12] {
    let mut out = [None; 12];
    for (key, a) in notes {
        if a.is_ok() {
            out[usize::from(key % 12)] = a.cents_off_exact;
        }
    }
    out
}

/// The TEMPERAMENT and FINE pots move in 7-bit steps over +/-100 cents.
pub const POT_STEP_CENTS: f32 = 200.0 / 127.0;
/// With fewer pitch classes measured than this, no tuning is proposed.
pub const MIN_TUNING_KEYS: usize = 6;
pub const PITCH_CLASSES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/// New FINE and TEMPERAMENT values for one panel, from what its 12 keys measured.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct TuningProposal {
    /// Measured minus target, C to B, cents; None where the key did not measure cleanly.
    pub error_cents: [Option<f32>; 12],
    pub measured_keys: usize,
    /// Mean error, cents: the part FINE takes up.
    pub mean_error_cents: f32,
    /// Largest minus smallest error, cents: the part the TEMPERAMENT pots take up.
    pub spread_cents: f32,
    /// Proposed FINE, cents.
    pub fine_cents: f32,
    /// Proposed TEMPERAMENT pots, C to B, cents.
    pub temperament_cents: [f32; 12],
    /// Pitch classes whose pot would pass +/-100 cents and was clamped there.
    pub clamped: Vec<&'static str>,
    /// Pitch classes that did not measure cleanly. Their pots only follow the FINE move: they are
    /// not corrected, so re-run or check them by ear.
    pub unread: Vec<&'static str>,
    /// Under a measured pot law table, each key's offset over the table's level for the pot it was
    /// measured at, cents ([`propose_tuning_under_table`]); absent under the curve.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_offset_cents: Option<[f32; 12]>,
}

fn r1(x: f32) -> f32 {
    (x * 10.0).round() / 10.0
}

impl TuningProposal {
    /// The unit's correction this proposal stands for, given the `target` it was made for: FINE
    /// as proposed, each pot's distance from its target, and the target, so a pot law reads each
    /// pot from the point the proposal put on its target.
    pub fn correction(&self, target: &[f32; 12]) -> TuningCorrection {
        TuningCorrection {
            fine_cents: self.fine_cents,
            pot_cents: std::array::from_fn(|k| self.temperament_cents[k] - target[k]),
            target_cents: *target,
            table_offset_cents: self.table_offset_cents,
            ..Default::default()
        }
    }
}

/// A key that moved at least this far between two calibrations, cents, is named as unsettled. On
/// 2026-12-17 settled keys agreed within about 1.5 over five runs and one stray reading was 2.9
/// off, while CENTER's D rose 12 in four minutes of playing and fell back after a rest.
pub const UNSETTLED_CENTS: f32 = 3.0;
/// Only a run this recent is compared with: past it, the panel's slow drift looks the same.
pub const COMPARE_WITHIN_S: u64 = 30 * 60;

/// The keys of `now` that sound [`UNSETTLED_CENTS`] or more from where the panel's last
/// calibration read them, as (pitch class, cents moved, up is sharper). `None` when there is
/// nothing fair to compare with: no earlier run, one older than [`COMPARE_WITHIN_S`], or one made
/// under the other pot law. FINE and the pots count out, so a run after an applied correction
/// compares the synth and not the correction. A key `now` did not read is left out; one the last
/// run did not read holds that run's mean.
pub fn moved_since(last: Option<&PanelCorrection>, now: &TuningProposal, target: &[f32; 12]) -> Option<Vec<(usize, f32)>> {
    let last = last.filter(|l| l.age_s <= COMPARE_WITHIN_S)?.correction;
    let now_c = now.correction(target);
    if last.table_offset_cents.is_some() != now_c.table_offset_cents.is_some() {
        return None;
    }
    // Where the key sits by itself: what it sounded less the pot and FINE it was read through.
    let own = |c: &TuningCorrection, k: usize| c.table_offset_cents.map_or(-c.pot_cents[k], |t| t[k]) - c.fine_cents;
    let moved = |k: usize| own(&now_c, k) - own(&last, k);
    Some(
        (0..12)
            .filter(|&k| !now.unread.contains(&PITCH_CLASSES[k]) && !now.clamped.contains(&PITCH_CLASSES[k]))
            .map(|k| (k, r1(moved(k))))
            .filter(|m| m.1.abs() >= UNSETTLED_CENTS)
            .collect(),
    )
}

/// The proposal under a measured pot law table `law` (a panel's [`PotLaw::Table`]). Each key was
/// measured with its pot at `measured_at`, cents sent, the middle of a level the 41h dump set, so
/// its offset over the table is what it sounded, cents from equal temperament, less that level.
/// FINE stays at `current_fine`: the offsets carry the panel's mean, and no FINE law is assumed.
/// Each pot goes to the middle of the level that sounds its target less its offset, with no gain.
/// A key that did not measure takes the mean offset of those that did, and keeps its pot.
///
/// [`PotLaw::Table`]: ps3300_core::pot_law::PotLaw::Table
pub fn propose_tuning_under_table(
    law: ps3300_core::pot_law::PotLaw,
    current_fine: f32,
    measured_at: &[f32; 12],
    measured: &[Option<f32>; 12],
    target: &[f32; 12],
) -> Result<TuningProposal, String> {
    let error_cents: [Option<f32>; 12] = std::array::from_fn(|k| measured[k].map(|m| r1(m - target[k])));
    let errs: Vec<f32> = error_cents.iter().flatten().copied().collect();
    if errs.len() < MIN_TUNING_KEYS {
        return Err(format!("{} of 12 keys measured cleanly; at least {MIN_TUNING_KEYS} are needed to propose a tuning", errs.len()));
    }
    let mean = errs.iter().sum::<f32>() / errs.len() as f32;
    let spread = errs.iter().copied().fold(f32::MIN, f32::max) - errs.iter().copied().fold(f32::MAX, f32::min);
    let level = |k: usize| law.sounds(k, f64::from(measured_at[k])).value;
    let read: Vec<f64> = (0..12).filter_map(|k| measured[k].map(|m| f64::from(m) - level(k))).collect();
    let mean_offset = read.iter().sum::<f64>() / read.len() as f64;
    let offsets: [f32; 12] = std::array::from_fn(|k| measured[k].map_or(mean_offset, |m| f64::from(m) - level(k)) as f32);
    let mut clamped = Vec::new();
    let temperament_cents: [f32; 12] = std::array::from_fn(|k| {
        if measured[k].is_none() {
            return measured_at[k];
        }
        let s = law.sent_for(k, f64::from(target[k] - offsets[k]));
        if s.range == ps3300_core::curves::Range::Clamped {
            clamped.push(PITCH_CLASSES[k]);
        }
        s.knob as f32
    });
    Ok(TuningProposal {
        error_cents,
        measured_keys: errs.len(),
        mean_error_cents: r1(mean),
        spread_cents: r1(spread),
        fine_cents: current_fine,
        temperament_cents,
        clamped,
        unread: (0..12).filter(|&k| error_cents[k].is_none()).map(|k| PITCH_CLASSES[k]).collect(),
        table_offset_cents: Some(offsets),
    })
}

/// FINE takes the mean error and each TEMPERAMENT pot the rest of its key's error, so every
/// measured key moves by minus its error. A key that did not measure keeps its pitch: its pot
/// moves against the FINE change. `measured` is cents off equal temperament per pitch class.
pub fn propose_tuning(
    current_fine: f32,
    current_temperament: &[f32; 12],
    measured: &[Option<f32>; 12],
    target: &[f32; 12],
) -> Result<TuningProposal, String> {
    propose_tuning_with_gains(ps3300_core::pot_law::PotLaw::Curve, current_fine, current_temperament, measured, target, &[None; 12])
}

/// [`propose_tuning`] where some pots' own gains are known (cents sounded per cent sent): such a
/// pot moves by what its key must move over its gain, so a pot that sounds 0.82 of what it is
/// sent is sent more. A pot with no gain moves one cent sent per cent wanted, as before. Each move
/// goes through `law`, the panel's (`pot_law::PotLaw::moved`): under the shipped curve it is the
/// straight move just described; under a measured table the pot moves to the middle of the level
/// nearest, with no gain. calibrate_tuning proposes through [`propose_tuning_under_table`] under a
/// table instead.
pub fn propose_tuning_with_gains(
    law: ps3300_core::pot_law::PotLaw,
    current_fine: f32,
    current_temperament: &[f32; 12],
    measured: &[Option<f32>; 12],
    target: &[f32; 12],
    gains: &[Option<f32>; 12],
) -> Result<TuningProposal, String> {
    // The plan works from the full-precision errors; `error_cents` is rounded for display only.
    let exact: [Option<f32>; 12] = std::array::from_fn(|k| measured[k].map(|m| m - target[k]));
    let error_cents: [Option<f32>; 12] = exact.map(|e| e.map(r1));
    let errs: Vec<f32> = exact.iter().flatten().copied().collect();
    if errs.len() < MIN_TUNING_KEYS {
        return Err(format!("{} of 12 keys measured cleanly; at least {MIN_TUNING_KEYS} are needed to propose a tuning", errs.len()));
    }
    let mean = errs.iter().sum::<f32>() / errs.len() as f32;
    let spread = errs.iter().copied().fold(f32::MIN, f32::max) - errs.iter().copied().fold(f32::MAX, f32::min);
    let fine = (current_fine - mean).clamp(-100.0, 100.0);
    let fine_moved = fine - current_fine;
    let mut clamped = Vec::new();
    let temperament_cents: [f32; 12] = std::array::from_fn(|k| {
        let wanted = -(exact[k].unwrap_or(0.0) + fine_moved);
        let s = law.moved(k, f64::from(current_temperament[k]), f64::from(wanted), gains[k]);
        let want = s.knob as f32;
        if want.abs() > 100.0 || s.range == ps3300_core::curves::Range::Clamped {
            clamped.push(PITCH_CLASSES[k]);
        }
        r1(want.clamp(-100.0, 100.0))
    });
    Ok(TuningProposal {
        error_cents,
        measured_keys: errs.len(),
        mean_error_cents: r1(mean),
        spread_cents: r1(spread),
        fine_cents: r1(fine),
        temperament_cents,
        clamped,
        unread: (0..12).filter(|&k| error_cents[k].is_none()).map(|k| PITCH_CLASSES[k]).collect(),
        table_offset_cents: None,
    })
}

/// The two pot positions every pot's gain is read between, as 7-bit CCs: 9 steps either side of
/// the centre, -14.06 and +14.29 cents sent, both inside the shipped curve's measured inner points
/// (-18.86 and +15.25) and a span of 28.3 cents, about the 30 of b96d08d.
///
/// Before 2026-12-10's evening each pot's gain was read from wherever the pot stood to 15 (then
/// 30) cents toward the centre. The pot law has structure by position that all 36 pots share:
/// the 108 gains of that day's three runs, grouped by the two positions each was read between,
/// spread by 0.012 RMS inside a group and by 0.959 to 1.048 between group means
/// (`p6check/ji_buffer/gain_by_span.json`). A gain read from the pot's own start was the shared
/// law's local slope there, not the pot's own. Read between the same two positions on every pot,
/// gains compare across pots, and a pot's gain no longer depends on where it stood.
pub const POT_GAIN_CCS: (u8, u8) = (55, 73);
/// A pot whose second point sent less than this far from its first, cents, gets no gain: the
/// reading's noise would be too large a part of the move. The fixed points are 28.3 apart.
const POT_GAIN_MIN_MOVE_CENTS: f32 = 5.0;
/// A key whose two readings at the first point, before and after the second point's take, differ
/// by more than this, cents, gets no gain: the panel drifted under the takes. The pot sweeps of
/// 2026-12-10 read one pot setting again within 0.2 to 0.4 cents.
pub const POT_GAIN_REPEAT_CENTS: f32 = 0.5;

/// The pots of the three gain takes, in order: every pot at the first fixed point, every pot at
/// the second, every pot at the first again ([`POT_GAIN_CCS`]). The same for every pot and every
/// start: `current` is not read, and the parameter stays so the call shows what it no longer
/// depends on.
pub fn pot_gain_takes(_current: &[f32; 12]) -> [[f32; 12]; 3] {
    let (a, b) = pot_gain_points();
    [[a; 12], [b; 12], [a; 12]]
}

/// The two fixed points, cents sent, as the synth reads the CCs back.
pub fn pot_gain_points() -> (f32, f32) {
    let cents = |cc: u8| ps3300_core::codec::cc_to_bipolar(cc, 100.0);
    (cents(POT_GAIN_CCS.0), cents(POT_GAIN_CCS.1))
}

/// Each pot's gain from its takes at the two fixed points, as calibrate_tuning reports it.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct PotGains {
    /// The key's move over the pot law's move between the two points, C to B: under the shipped
    /// curve cents sounded per cent sent, under a measured table 1 for a pot that follows the
    /// table exactly. Null where it could not be read.
    pub gain: [Option<f32>; 12],
    /// The pots sent for the first point's takes and the second's, read back on the 7-bit grid:
    /// the same two for every pot ([`POT_GAIN_CCS`]).
    pub sent_first: [f32; 12],
    pub sent_second: [f32; 12],
    /// How far each key moved between the points, cents: the second point's take against the
    /// mean of the two at the first.
    pub sounded_move_cents: [Option<f32>; 12],
    /// How far each key moved between the two takes at the first point, cents: the panel's drift
    /// over the gain takes.
    pub repeat_cents: [Option<f32>; 12],
    /// Pitch classes with no gain, and why.
    pub unread: Vec<String>,
}

/// The gain of each pot from three takes in the order first point, second point, first point
/// again: the key's move from the mean of the two first-point readings to the second-point one,
/// over the move `law` gives between the two pots sent (`PotLaw::gain_basis`: the cents sent under
/// the shipped curve, the table's cents under a table). A drift that runs evenly through the
/// takes cancels. `first`, `second` and `again` are cents off equal temperament per class, FINE
/// unchanged between them. A class gets no gain when a take did not read it, when its two
/// first-point readings differ by more than `POT_GAIN_REPEAT_CENTS`, when its pot moved under 5
/// cents, or when the gain falls outside `scala::POT_GAIN_RANGE`, which a misread note would give.
pub fn pot_gains(
    law: ps3300_core::pot_law::PotLaw,
    sent_first: &[f32; 12],
    sent_second: &[f32; 12],
    first: &[Option<f32>; 12],
    second: &[Option<f32>; 12],
    again: &[Option<f32>; 12],
) -> PotGains {
    let (lo, hi) = ps3300_core::scala::POT_GAIN_RANGE;
    let mut unread = Vec::new();
    let mut sounded_move_cents = [None; 12];
    let mut repeat_cents = [None; 12];
    let gain = std::array::from_fn(|k| {
        let sent = sent_second[k] - sent_first[k];
        let (Some(a1), Some(b), Some(a2)) = (first[k], second[k], again[k]) else {
            unread.push(format!("{}: a take did not read the key", PITCH_CLASSES[k]));
            return None;
        };
        let a = (a1 + a2) / 2.0;
        repeat_cents[k] = Some(r2(a2 - a1));
        sounded_move_cents[k] = Some(r2(b - a));
        if (a2 - a1).abs() > POT_GAIN_REPEAT_CENTS {
            unread.push(format!(
                "{}: the key read {:+.2} cents apart before and after the moved take, over {POT_GAIN_REPEAT_CENTS}: the panel drifted",
                PITCH_CLASSES[k],
                a2 - a1
            ));
            return None;
        }
        if sent.abs() < POT_GAIN_MIN_MOVE_CENTS {
            unread.push(format!("{}: the pot moved {sent:.1} cents, under {POT_GAIN_MIN_MOVE_CENTS}", PITCH_CLASSES[k]));
            return None;
        }
        let law_move = law.gain_basis(k, f64::from(sent_second[k])) - law.gain_basis(k, f64::from(sent_first[k]));
        let g = ((f64::from(b) - f64::from(a)) / law_move) as f32;
        if !(lo..=hi).contains(&g) {
            unread.push(format!("{}: gain {g:.2} is outside {lo} to {hi}, taken for a misread", PITCH_CLASSES[k]));
            return None;
        }
        Some((g * 1000.0).round() / 1000.0)
    });
    PotGains { gain, sent_first: *sent_first, sent_second: *sent_second, sounded_move_cents, repeat_cents, unread }
}

fn r2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

// ---------------------------------------------------------------------------
// Repeated takes of one patch (measure's repeats against a reference)
// ---------------------------------------------------------------------------

/// Most takes measure with reference_wav makes of one patch in one call.
pub const MAX_REPEATS: u32 = 5;
/// Takes measure with reference_wav makes when more than one panel sounds and the call names none.
pub const MULTI_PANEL_REPEATS: u32 = 3;
/// A beat slower than this, Hz, comes from two panels the knobs set to one pitch (a period over
/// 1000 s): their real rate is set by each panel's drift, which the knobs do not show.
const SAME_PITCH_HZ: f64 = 1e-3;
/// How far apart, cents, two panels the knobs set to one pitch can be taken to sit on the synth:
/// after calibrate_tuning 35 of 36 keys sat within 1 cent of their target (docs/hardware-findings.md,
/// "Tuning drifts by 10 to 12 cents and calibrates to within 1 cent"), so two such panels sit up to
/// about 2 cents apart. Their beat on a partial at f Hz is then at most f (2^(2/1200) - 1), one
/// cycle every 6.6 s at 130.8 Hz (C3, key 60 at 8'). A stand-in for the drift on the day, which
/// the knobs do not show: it stops holding on a unit not calibrated that day, whose panels sit 10
/// to 12 cents flat on average and can sit further apart, and then beat faster, so a hold the
/// warning calls short may cover their beat.
pub const DRIFT_CENTS: f64 = 2.0;
/// Partials at most this many cents apart are read as beating against each other. A beat slow
/// enough to outlast the shortest hold (400 ms, 2.5 Hz) lies within about 130 cents only on a
/// partial under 33 Hz, under the lowest key at 16'.
const BEAT_MAX_CENTS: f64 = 100.0;

/// The panels (0-based) a take hears: `panel` alone when one is given, else each panel whose
/// mixer channel is on with its volume above 0, as `sounding_offset` reads them.
pub fn sounding_panels(patch: &SemanticPatch, panel: Option<usize>) -> Vec<usize> {
    match panel {
        Some(p) => vec![p.min(2)],
        None => (0..3).filter(|&i| patch.mixer.channel_on(i) && patch.mixer.channel_volume(i) > 0.0).collect(),
    }
}

/// Takes when the call names none: `MULTI_PANEL_REPEATS` when more than one panel sounds, since
/// panels beat against each other and one take hears one stretch of the beat; else 1.
pub fn default_repeats(patch: &SemanticPatch, panel: Option<usize>) -> u32 {
    if sounding_panels(patch, panel).len() > 1 { MULTI_PANEL_REPEATS } else { 1 }
}

/// The beat between two sounding panels on one key, from their knobs.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct PanelBeat {
    /// The two panels, 1-based.
    pub panels: [usize; 2],
    /// The partial of each that meet: 1 and 1 for a unison, 1 and 2 for an octave.
    pub partials: [u32; 2],
    /// The second panel's partial over the first's, cents.
    pub cents_apart: f64,
    pub beat_hz: f64,
    /// The first panel's partial that meets the second's, Hz.
    pub meet_hz: f64,
}

impl PanelBeat {
    /// One cycle of the beat, seconds; None when the knobs set the two panels to one pitch.
    pub fn period_s(&self) -> Option<f64> {
        (self.beat_hz >= SAME_PITCH_HZ).then(|| 1.0 / self.beat_hz)
    }

    /// For two panels the knobs set to one pitch, the shortest cycle their drift gives at
    /// `DRIFT_CENTS` apart on the partial they meet on, seconds: their beat is at least this slow.
    /// None for a beat the knobs set (`period_s`).
    pub fn drift_period_s(&self) -> Option<f64> {
        self.period_s().is_none().then(|| 1.0 / (self.meet_hz * ((DRIFT_CENTS / 1200.0).exp2() - 1.0)))
    }
}

/// The pitch panel `i` sounds `key` at, Hz, from its knobs: footage, COARSE, FINE and the key's
/// TEMPERAMENT pot, the pots at face value as hold_beating_drone reads them without a calibration.
/// A stand-in for the pitch that sounds: it holds while each panel sits where its knobs say, and
/// stops holding by each panel's drift and each pot's own law, so two panels the knobs set alike
/// still beat on the synth, at a rate this cannot give.
fn knob_hz(patch: &SemanticPatch, i: usize, key: u8) -> f64 {
    let p = &patch.panels[i];
    let cents = f64::from(p.temperament_cents[usize::from(key % 12)]) + f64::from(p.fine_cents);
    f64::from(ps3300_audio::analysis::midi_to_hz(f32::from(key) + sounding_offset(patch, Some(i)))) * (cents / 1200.0).exp2()
}

/// Every pair of `panels` whose partials meet on `key` (`beats::coincidence`, up to h8, within
/// `BEAT_MAX_CENTS`), each with its beat from the knobs (`knob_hz`).
pub fn panel_beats(patch: &SemanticPatch, panels: &[usize], key: u8) -> Vec<PanelBeat> {
    let mut out = Vec::new();
    for (n, &a) in panels.iter().enumerate() {
        for &b in &panels[n + 1..] {
            let max_partial = ps3300_audio::analysis::HARMONICS as u32;
            if let Some(co) = ps3300_core::beats::coincidence(knob_hz(patch, a, key), knob_hz(patch, b, key), max_partial, BEAT_MAX_CENTS) {
                out.push(PanelBeat {
                    panels: [a + 1, b + 1],
                    partials: [co.reference_partial, co.trim_partial],
                    cents_apart: co.cents_apart,
                    beat_hz: co.beat_hz,
                    meet_hz: co.reference_partial_hz,
                });
            }
        }
    }
    out
}

/// One note's beat check: its panel beats and their periods, and the warnings that the hold is
/// shorter than a beat, so each take hears a different stretch of the beat and the takes differ by
/// where it fell. One warning when the hold is shorter than the slowest beat the knobs set; one when
/// two panels the knobs set to one pitch beat, by their drift, slower than the hold lasts: their
/// rate is not known here, but at `DRIFT_CENTS` apart one cycle on the partial they meet on is
/// already longer than the hold (`PanelBeat::drift_period_s`), and closer it is longer still.
/// `label` names the note ("note 1 of 2").
pub fn beat_check(patch: &SemanticPatch, panels: &[usize], key: u8, hold_ms: u64, label: &str) -> (Value, Vec<String>) {
    let beats = panel_beats(patch, panels, key);
    let hold_s = hold_ms as f64 / 1000.0;
    let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
    let slowest = beats.iter().filter(|b| b.period_s().is_some()).min_by(|a, b| a.beat_hz.total_cmp(&b.beat_hz));
    let alike: Vec<&PanelBeat> = beats.iter().filter(|b| b.period_s().is_none()).collect();
    let pair = |b: &PanelBeat| format!("{} and {}", b.panels[0], b.panels[1]);
    let v = json!({
        "key": key,
        "hold_s": r3(hold_s),
        "beats": beats.iter().map(|b| json!({
            "panels": b.panels,
            "partials": b.partials,
            "cents_apart": r3(b.cents_apart),
            "beat_hz": r3(b.beat_hz),
            "period_s": b.period_s().map(r3),
            "drift_period_at_least_s": b.drift_period_s().map(r3),
        })).collect::<Vec<_>>(),
        "slowest_period_s": slowest.and_then(PanelBeat::period_s).map(r3),
        "same_pitch_panels": alike.iter().map(|b| pair(b)).collect::<Vec<_>>(),
        "from": format!(
            "the knobs (footage, COARSE, FINE and the key's TEMPERAMENT pot); each panel's drift is not in it. Panels set to \
             one pitch beat by their drift: drift_period_at_least_s is one cycle at {DRIFT_CENTS} cents apart, how far apart \
             calibrated panels sit"
        ),
    });
    let mut warnings = Vec::new();
    if let Some((b, period)) = slowest.and_then(|b| b.period_s().map(|p| (b, p)))
        && hold_s < period
    {
        warnings.push(format!(
            "{label} (key {key}) holds {hold_s:.1} s, shorter than one cycle of the slowest beat the knobs set: {period:.1} s \
             between panels {} and {} (h{} against h{}, {:.1} cents apart). Each take hears a different stretch of the beat, \
             so takes differ by where it fell: hold the note at least {period:.1} s, or keep repeats at 3 or more and read the \
             interval",
            b.panels[0], b.panels[1], b.partials[0], b.partials[1], b.cents_apart
        ));
    }
    let drifting: Vec<(&PanelBeat, f64)> =
        alike.iter().filter_map(|b| b.drift_period_s().filter(|p| hold_s < *p).map(|p| (*b, p))).collect();
    if let Some(&(fastest, period)) = drifting.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
        warnings.push(format!(
            "{label} (key {key}) holds {hold_s:.1} s, and panels {} are set to one pitch, so they beat at the rate their drift \
             sets, which the knobs do not show. Calibrated panels sit within about {DRIFT_CENTS} cents of each other, and at \
             that the quickest of these beats (panels {}, h{} at {:.1} Hz) takes {period:.1} s a cycle, longer than the hold; \
             closer, it is slower still. Each take hears a different stretch of the beat, so takes differ by where it fell: \
             keep repeats at 3 or more and read the interval",
            drifting.iter().map(|(b, _)| pair(b)).collect::<Vec<_>>().join(", "),
            pair(fastest),
            fastest.partials[0],
            fastest.meet_hz,
        ));
    }
    (v, warnings)
}

/// The mean of `levels`' powers, dB: 10 log10 of the mean of 10^(L/10). None when empty.
pub fn power_mean_db(levels: &[f32]) -> Option<f32> {
    (!levels.is_empty()).then(|| {
        let p = levels.iter().map(|l| 10f64.powf(f64::from(*l) / 10.0)).sum::<f64>() / levels.len() as f64;
        (10.0 * p.log10()) as f32
    })
}

/// One note's takes read as one. Each level the comparison scores (h2 to h8 and the bands above h8
/// relative to h1, their floors, the octave and fifth below and their floors, the held level) is
/// the power mean of the usable takes' readings (`power_mean_db`), not a median or a mean of their
/// dB: a beat's quiet stretches pull a dB average down, while power adds the way the ear and a
/// longer recording hear it. A band is averaged over the takes that read it over the same
/// harmonics as the first usable take. Pitch, vibrato, attack, sustain and release are the first
/// usable take's. With one usable take or none, the first usable take (else the first) unchanged.
pub fn power_average(takes: &[&NoteAnalysis]) -> Option<NoteAnalysis> {
    let usable: Vec<&NoteAnalysis> = takes.iter().copied().filter(|a| a.is_ok()).collect();
    let first = *usable.first().or(takes.first())?;
    if usable.len() <= 1 {
        return Some(first.clone());
    }
    let mean = |from: &[&NoteAnalysis], f: &dyn Fn(&NoteAnalysis) -> Option<f32>| power_mean_db(&from.iter().filter_map(|a| f(a)).collect::<Vec<f32>>());
    let mut out = first.clone();
    out.level_dbfs = mean(&usable, &|a| a.level_dbfs);
    for k in 0..out.harmonics_exact_db.len() {
        let v = mean(&usable, &|a| a.harmonics_exact_db.get(k).copied().flatten());
        out.harmonics_exact_db[k] = v;
        out.harmonics_db[k] = v.map(r1);
    }
    for b in 0..out.bands_exact_db.len() {
        let same: Vec<&NoteAnalysis> = usable.iter().copied().filter(|a| a.band_harmonics.get(b) == first.band_harmonics.get(b)).collect();
        let v = mean(&same, &|a| a.bands_exact_db.get(b).copied().flatten());
        out.bands_exact_db[b] = v;
        out.bands_db[b] = v.map(r1);
        let f = mean(&same, &|a| a.band_floors_exact_db.get(b).copied().flatten());
        if let Some(slot) = out.band_floors_exact_db.get_mut(b) {
            *slot = f;
        }
        if let Some(slot) = out.band_floors_db.get_mut(b) {
            *slot = f.map(r1);
        }
    }
    out.noise_floor_exact_db = mean(&usable, &|a| a.noise_floor_exact_db);
    out.noise_floor_db = out.noise_floor_exact_db.map(r1);
    out.octave_below_db = mean(&usable, &|a| a.octave_below_db).map(r1);
    out.fifth_below_db = mean(&usable, &|a| a.fifth_below_db).map(r1);
    out.octave_below_floor_db = mean(&usable, &|a| a.octave_below_floor_db).map(r1);
    out.fifth_below_floor_db = mean(&usable, &|a| a.fifth_below_floor_db).map(r1);
    let margin = ps3300_audio::analysis::FLOOR_MARGIN_DB;
    out.octave_below_resolved = out.octave_below_db.zip(out.octave_below_floor_db).map(|(v, f)| v >= f + margin);
    out.fifth_below_resolved = out.fifth_below_db.zip(out.fifth_below_floor_db).map(|(v, f)| v >= f + margin);
    Some(out)
}

/// Student's t, two-sided 95%, for 1 to 10 degrees of freedom, from the t distribution's CDF.
/// Past 10 the value for 10 is used, which only widens the interval.
const T_975: [f64; 10] = [12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228];

/// Mean, sample sd and the two-sided 95% interval of the mean of repeated readings (Student's t on
/// n - 1 degrees of freedom). sd and the interval need two readings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spread {
    pub n: usize,
    pub mean: f64,
    pub sd: Option<f64>,
    pub interval_95: Option<[f64; 2]>,
}

impl Spread {
    pub fn of(v: &[f64]) -> Option<Spread> {
        let n = v.len();
        if n == 0 {
            return None;
        }
        let mean = v.iter().sum::<f64>() / n as f64;
        let sd = (n > 1).then(|| (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt());
        let interval_95 = sd.map(|sd| {
            let half = T_975[(n - 2).min(T_975.len() - 1)] * sd / (n as f64).sqrt();
            [mean - half, mean + half]
        });
        Some(Spread { n, mean, sd, interval_95 })
    }

    /// The interval lies wholly on one side of 0: the mean differs from 0 beyond the takes'
    /// spread, at 95%. None with one reading.
    pub fn excludes_zero(&self) -> Option<bool> {
        self.interval_95.map(|[a, b]| a > 0.0 || b < 0.0)
    }

    /// For a result, to 0.01 dB.
    pub fn json(&self) -> Value {
        let r = |x: f64| (x * 100.0).round() / 100.0;
        json!({
            "takes": self.n,
            "mean_db": r(self.mean),
            "sd_db": self.sd.map(r),
            "interval_95_db": self.interval_95.map(|[a, b]| [r(a), r(b)]),
            "excludes_zero": self.excludes_zero(),
        })
    }
}

/// A take's score from the unrounded levels: the mean of the scored cells' values
/// (`exact_cells`, the cells measure with reference_wav scores) pooled over every note, as `harmonic_err_db` pools
/// them. None when no cell is scored.
pub fn exact_score(reference: &[NoteAnalysis], take: &[&NoteAnalysis]) -> Option<f64> {
    let scored: Vec<f64> = reference
        .iter()
        .zip(take)
        .flat_map(|(r, s)| ps3300_audio::exact_cells(r, s))
        .filter(|c| c.scored)
        .filter_map(|c| c.value.map(f64::from))
        .collect();
    (!scored.is_empty()).then(|| scored.iter().sum::<f64>() / scored.len() as f64)
}

/// Each cell's difference across the takes of one note, synth minus reference, dB, from the
/// unrounded levels: h2 to h8, then each band above h8, keyed "h2" .. "h8", "h9-h16" ... A take
/// adds a cell when both notes are usable and both sides read it (a band only where both read it
/// over the same harmonics). The interval is of the mean difference: where it excludes 0 the synth
/// differs from the reference there beyond the takes' own spread.
pub fn cell_spreads(reference: &NoteAnalysis, takes: &[&NoteAnalysis]) -> Value {
    let usable: Vec<&NoteAnalysis> = takes.iter().copied().filter(|s| reference.is_ok() && s.is_ok()).collect();
    let mut out = serde_json::Map::new();
    for k in 0..reference.harmonics_exact_db.len() {
        let d: Vec<f64> = usable
            .iter()
            .filter_map(|s| reference.harmonics_exact_db[k].zip(s.harmonics_exact_db.get(k).copied().flatten()).map(|(r, s)| f64::from(s - r)))
            .collect();
        out.insert(format!("h{}", k + 2), Spread::of(&d).map_or(Value::Null, |s| s.json()));
    }
    for (b, (lo, hi)) in ps3300_audio::analysis::BANDS.iter().enumerate() {
        let d: Vec<f64> = usable
            .iter()
            .filter(|s| s.band_harmonics.get(b) == reference.band_harmonics.get(b))
            .filter_map(|s| reference.bands_exact_db.get(b).copied().flatten().zip(s.bands_exact_db.get(b).copied().flatten()))
            .map(|(r, s)| f64::from(s - r))
            .collect();
        out.insert(format!("h{lo}-h{hi}"), Spread::of(&d).map_or(Value::Null, |s| s.json()));
    }
    Value::Object(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ps3300_core::semantic::SemanticPatch;
    use ps3300_midi::EngineConfig;
    use std::sync::Mutex;

    #[test]
    fn note_deadlines_do_not_accumulate_small_delays() {
        let origin = Instant::now();
        let mut planned = origin;
        for i in 0..19 {
            let at = planned + Duration::from_millis(if i == 0 { 0 } else { 2 });
            planned = next_note_deadline(planned, at, 620, 1550);
        }
        assert_eq!(planned.duration_since(origin), Duration::from_millis(19 * 2170));
    }

    #[test]
    fn note_deadlines_rebase_after_a_stall_and_keep_the_hold() {
        let origin = Instant::now();
        let at = origin + Duration::from_millis(700);
        assert_eq!(next_note_deadline(origin, at, 480, 200), at + Duration::from_millis(680));
        let late = at + Duration::from_millis(3);
        assert_eq!(next_note_deadline(at, late, 370, 250), at + Duration::from_millis(620));
        assert_eq!(next_note_deadline(at, late, 370, 0), late + Duration::from_millis(370));
    }

    #[tokio::test]
    async fn a_panic_cuts_a_measurement_wait_short() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let panics = engine.panic_count();
        assert!(wait_unless_panic(&engine, panics, 30).await, "no panic: the wait runs out");

        let e = Arc::clone(&engine);
        let t0 = Instant::now();
        let waiter = tokio::spawn(async move { wait_unless_panic(&e, panics, 5_000).await });
        tokio::time::sleep(Duration::from_millis(60)).await;
        engine.stop_and_panic();
        assert!(!waiter.await.unwrap(), "a panic ends the wait with false");
        assert!(t0.elapsed() < Duration::from_millis(1_000), "it stops within a poll, not after 5 s");
        assert_ne!(engine.panic_count(), panics);
    }

    /// The runs of 2026-12-17 on CENTER: two in a row while D rose name D alone, two settled ones
    /// name nothing, and one after a rest names D the other way. FINE moved between runs does not
    /// count as the keys moving; an old run, one under the other pot law and an unread key are
    /// not compared. Seen failing with FINE left in, every key named, and with the age let past.
    #[test]
    fn a_key_that_moved_since_the_last_run_is_named() {
        let proposal = |offsets: [f32; 12], fine: f32| TuningProposal {
            error_cents: offsets.map(Some),
            measured_keys: 12,
            mean_error_cents: 0.0,
            spread_cents: 0.0,
            fine_cents: fine,
            temperament_cents: [0.0; 12],
            clamped: Vec::new(),
            unread: Vec::new(),
            table_offset_cents: Some(offsets.map(|o| o + fine)),
        };
        let zero = [0.0; 12];
        let ran = |p: &TuningProposal, age_s: u64| PanelCorrection {
            correction: p.correction(&zero),
            age_s,
            source: ps3300_core::profile::CorrectionSource::Session,
            minutes_since_power_on: None,
        };
        let r1 = proposal([-5.5, -2.3, -20.3, -9.2, -11.4, -12.6, -8.9, -8.5, -13.1, -8.4, -3.8, -4.2], 0.0);
        let r2 = proposal([-6.1, -2.2, -15.9, -8.9, -10.8, -12.0, -8.4, -8.0, -12.7, -8.2, -3.4, -3.7], 0.0);
        let r4 = proposal([-6.3, -1.3, -9.5, -9.0, -10.5, -10.4, -8.5, -8.0, -12.8, -8.4, -3.4, -3.9], 0.0);
        let r5 = proposal([-6.4, -1.2, -8.4, -9.2, -10.4, -9.7, -8.6, -8.1, -12.6, -8.4, -3.4, -4.0], 0.0);
        let moved = |last: &TuningProposal, now: &TuningProposal, age| moved_since(Some(&ran(last, age)), now, &zero);
        assert_eq!(moved(&r1, &r2, 72), Some(vec![(2, 4.4)]), "D rising");
        assert_eq!(moved(&r4, &r5, 18), Some(vec![]), "settled");
        assert_eq!(moved(&r5, &r1, 300), Some(vec![(2, -11.9)]), "D back down after a rest");
        assert_eq!(moved(&r4, &proposal([-6.4, -1.2, -8.4, -9.2, -10.4, -9.7, -8.6, -8.1, -12.6, -8.4, -3.4, -4.0], 9.0), 18), Some(vec![]), "FINE moved, the keys did not");
        assert_eq!(moved(&r1, &r2, COMPARE_WITHIN_S + 1), None, "too old to tell from drift");
        assert_eq!(moved_since(None, &r2, &zero), None, "no earlier run");
        assert_eq!(moved(&TuningProposal { table_offset_cents: None, ..r1.clone() }, &r2, 72), None, "the other pot law");
        assert_eq!(moved(&r1, &TuningProposal { unread: vec!["D"], ..r2.clone() }, 72), Some(vec![]), "D was not read");
    }

    /// A take's save_wav that leaves the three folders over the disk budget says so in the take and
    /// the log, counting the search logs and backups with the recordings: here the recordings alone
    /// sit under the budget and the backups take the folders over it. Under the budget it adds
    /// nothing. Seen failing with `save_take`'s report switched off (`over` always None).
    #[test]
    fn a_take_saved_over_the_disk_budget_says_so() {
        use crate::retention::{Area, Kind};
        let root = std::env::temp_dir().join(format!("ps3300-measure-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let areas = [(Kind::Recording, "recordings"), (Kind::SearchLog, "search"), (Kind::Backup, "backups")]
            .map(|(kind, d)| Area { kind, dir: root.join(d) });
        for d in ["recordings", "backups"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("backups/A-01-1000.syx"), vec![0u8; 100_000]).unwrap();
        let take = root.join("recordings/take.wav");
        let samples = vec![0.1f32; 8000];
        let (lines, _guard) = crate::test_log::capture();
        let (saved, under) = save_take(&take, &samples, 8000, &areas, 1 << 30).unwrap();
        assert_eq!((saved, under), (take.display().to_string(), None), "under the budget nothing is added");
        let wav_bytes = std::fs::metadata(&take).unwrap().len();
        let budget = wav_bytes + 50_000;
        let (_, over) = save_take(&take, &samples, 8000, &areas, budget).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let over = over.unwrap_or_else(|| panic!("no disk_budget with {wav_bytes} bytes of recordings and 100000 of backups against {budget}"));
        assert_eq!((over["used_bytes"].as_u64(), over["recordings_bytes"].as_u64(), over["budget_bytes"].as_u64()), (Some(wav_bytes + 100_000), Some(wav_bytes), Some(budget)), "{over:#}");
        assert_eq!(over["folders"].as_array().map(Vec::len), Some(3), "{over:#}");
        let logged = lines.with(&["WARN", "save_wav", "take.wav", "over the disk budget"]);
        assert_eq!(logged.len(), 1, "{:?}", lines.all());
    }

    #[test]
    fn measurement_rejects_a_late_microphone_alias() {
        use ps3300_audio::Role;
        let hub = AudioHub::new();
        let (input, mut writer) = HubInput::synthetic("interface", 0, 8000);
        hub.insert(Role::Synth, input);
        let (stop, done) = std::sync::mpsc::channel::<()>();
        let feeding = std::thread::spawn(move || {
            while done.recv_timeout(Duration::from_millis(5)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                writer.push(&[0.01; 40]);
            }
        });
        let (rec, permit) = open_recorder(&hub, None, 0).unwrap();
        assert!(permit.check().is_ok());
        // Reassign the channel while this take still owns the original handle.
        let (mic, _writer) = HubInput::synthetic("interface", 0, 8000);
        hub.insert(Role::Mic, mic);
        let result = TakeRecorder { rec, permit, watch: None }.stop();
        drop(stop);
        feeding.join().unwrap();
        assert!(result.is_err_and(|e| e.contains("microphone")));
    }

    /// A take records through the hub its server was built on, so that server's audio_hub status
    /// and capture_last see the input it used. The process-wide hub holds a decoy under the same
    /// name, fed too, so a recorder that went there would find it rather than open a device.
    #[tokio::test]
    async fn the_recorder_takes_the_hub_it_is_given() {
        use ps3300_audio::{AudioHub, HubInput, Role};
        use std::sync::atomic::{AtomicBool, Ordering};
        const SR: u32 = 8000;
        let stop = Arc::new(AtomicBool::new(false));
        let fed = |device: &str| {
            let (input, mut w) = HubInput::synthetic(device, 11, SR);
            let stop = stop.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                let mut pushed = 0usize;
                while !stop.load(Ordering::SeqCst) {
                    let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as usize;
                    while pushed < due {
                        w.push(&[0.01; 80]);
                        pushed += 80;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            input
        };
        AudioHub::global().insert(Role::Mic, fed("ps3300 hub test global"));
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("ps3300 hub test private"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let got = start_recorder(&engine, &hub, engine.panic_count(), Some("ps3300 hub test".into()), 11).await;
        AudioHub::global().close(Role::Mic);
        let (rec, _) = got.unwrap_or_else(|e| panic!("{e:?}"));
        let device = rec.device.clone();
        stop_quietly(rec).await;
        stop.store(true, Ordering::SeqCst);
        assert_eq!(device, "ps3300 hub test private");
    }

    #[test]
    fn the_recorder_must_be_seen_writing_before_a_note_plays() {
        assert!(writing_confirmed(1_000, 1_000 + 48_000 / 4, 48_000, 250), "a full pre-roll");
        assert!(writing_confirmed(0, 20_000, 192_000, 250), "40% of 250 ms at 192 kHz");
        assert!(!writing_confirmed(5_000, 5_000, 48_000, 250), "the buffer did not grow");
        assert!(!writing_confirmed(5_000, 6_000, 48_000, 250), "a trickle is not a running stream");
    }

    #[test]
    fn muted_unit_does_not_prompt_a_gain_increase() {
        let mut patch = SemanticPatch::default();
        patch.mixer.ch1_on = true;
        patch.mixer.ch1_volume = 0.6;
        patch.mixer.ch2_on = false;
        patch.mixer.ch2_volume = 0.67;
        patch.mixer.ch3_on = true;
        patch.mixer.ch3_volume = 0.;
        assert_eq!(muted_route(&patch, None), None);
        assert_eq!(muted_route(&patch, Some(0)), None);
        for (p, unit) in [(1, "CENTER"), (2, "RIGHT")] {
            let muted = muted_route(&patch, Some(p));
            let e = routed_preflight(-75., -120., "interface", 0, muted).unwrap();
            assert!(e.contains(unit) && e.contains("SIGNAL") && !e.contains("Turn up"), "{e}");
            assert!(routed_preflight(-32., -120., "interface", 0, muted).is_none());
        }
        patch.mixer.ch1_on = false;
        assert_eq!(muted_route(&patch, None), Some("all units"));
    }

    #[test]
    fn the_preflight_refuses_a_quiet_first_note_and_names_the_input_gain() {
        let quiet_input = -120.0;
        let e = preflight_error(-78.4, quiet_input, "microAUDIO 22", 0).unwrap();
        assert!(e.contains("INPUT GAIN") && e.contains("microAUDIO 22 input 1") && e.contains("-78 dBFS"), "{e}");
        assert!(e.contains("Nothing was measured"), "{e}");
        assert!(preflight_error(-41.0, quiet_input, "microAUDIO 22", 0).is_none());
        assert!(preflight_error(-69.9, quiet_input, "x", 1).is_none(), "the level bound is -70");
    }

    #[test]
    fn the_preflight_refuses_a_note_too_close_to_the_input_noise() {
        // A -44 dBFS note passes the -70 dBFS level bound, but over -75 dBFS of input noise it
        // clears that noise by only 31 dB. (Measured 2026-12-09 at +12 dB input gain: -71 dBFS.)
        let e = preflight_error(-44.0, -75.0, "microAUDIO 22", 0).unwrap();
        assert!(e.contains("only 31 dB over") && e.contains("INPUT GAIN"), "{e}");
        assert!(preflight_error(-32.0, -75.0, "microAUDIO 22", 0).is_none(), "43 dB clears 35");
        assert!(preflight_error(-40.0, f32::NEG_INFINITY, "x", 0).is_none(), "digital silence before the note");
    }

    #[test]
    fn a_sample_at_the_clip_line_refuses_and_names_the_input_gain() {
        let e = clip_error("note 2 of 3", -0.4, "microAUDIO 22", 0).unwrap();
        assert!(e.contains("note 2 of 3 peaked at -0.4 dBFS on microAUDIO 22 input 1"), "{e}");
        assert!(e.contains("INPUT GAIN for that input down") && e.contains("Nothing was measured"), "{e}");
        assert!(clip_error("the take", -0.5, "x", 0).is_some(), "the line itself is a clip");
        assert!(clip_error("the take", -0.6, "x", 0).is_none());
    }

    const CLIP_RIG_SR: u32 = 16_000;

    /// A private hub whose synth input ("ps3300 clip test", channel 0, 16 kHz) is fed in real time
    /// with a 440 Hz sine over a hiss 80 dB down. `level` picks the sine's amplitude from the
    /// engine's latest audition and the wall clock in ms since the Unix epoch, the clock the
    /// audition's times are on; the sum is clamped to +/-1, as a converter clips. Set the flag to
    /// stop the feeder.
    fn clip_rig(
        engine: &Arc<Engine>,
        level: impl Fn(Option<&ps3300_midi::AuditionStatus>, u64) -> f64 + Send + 'static,
    ) -> (Arc<AudioHub>, Arc<std::sync::atomic::AtomicBool>) {
        use ps3300_audio::{HubInput, Role};
        use std::sync::atomic::{AtomicBool, Ordering};
        let (input, mut w) = HubInput::synthetic("ps3300 clip test", 0, CLIP_RIG_SR);
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, input);
        let stop = Arc::new(AtomicBool::new(false));
        let (engine, flag) = (Arc::clone(engine), stop.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 0usize;
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(CLIP_RIG_SR)) as usize;
                while pushed < due {
                    let a = level(engine.status().audition.as_ref(), crate::clock::unix_ms());
                    let chunk: Vec<f32> = (pushed..pushed + 80)
                        .map(|n| {
                            let t = n as f64 / f64::from(CLIP_RIG_SR);
                            let hiss = if n % 2 == 0 { 1e-4 } else { -1e-4 };
                            (a * (2.0 * std::f64::consts::PI * 440.0 * t).sin() + hiss).clamp(-1.0, 1.0) as f32
                        })
                        .collect();
                    w.push(&chunk);
                    pushed += 80;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        (hub, stop)
    }

    fn clip_take(gap_ms: u64) -> TakeOptions {
        TakeOptions {
            gap_ms,
            panel: None,
            offset_semitones: Some(0.0),
            device: Some("ps3300 clip test".into()),
            channel: 0,
            save_wav: None,
        }
    }

    /// A take whose second of three notes drives the input past full scale is refused when that
    /// note has played, naming it, and the third note never plays. Before the clip check a take
    /// was refused only when it was too quiet, and a clipped one was measured.
    #[tokio::test]
    async fn a_clipped_note_stops_the_take_there_and_is_named() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = clip_rig(&engine, |a, now| match a {
            Some(a) if (a.started_ms..a.until_ms).contains(&now) => {
                if a.notes == [62] {
                    1.2
                } else {
                    0.3
                }
            }
            _ => 0.0,
        });
        let notes: Vec<PlannedNote> =
            [60, 62, 64].into_iter().map(|key| PlannedNote { key, hold_ms: 300, expect_cents: 0.0, with_keys: Vec::new() }).collect();
        let got = run(Arc::clone(&engine), hub, notes, clip_take(200)).await;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let e = got.err().expect("a clipped note refuses the take");
        assert!(e.contains("note 2 of 3 peaked at") && e.contains("INPUT GAIN"), "{e}");
        assert_eq!(engine.status().audition.map(|a| a.notes), Some(vec![62]), "the third note never played");
    }

    /// A clip after the hold, in the gap where a release rings, is outside every held span the
    /// per-note check reads. The whole take is checked once it stops.
    #[tokio::test]
    async fn a_clip_between_notes_refuses_the_take() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = clip_rig(&engine, |a, now| match a {
            Some(a) if (a.started_ms..a.until_ms).contains(&now) => 0.3,
            Some(a) if (a.until_ms + 100..a.until_ms + 250).contains(&now) => 1.2,
            _ => 0.0,
        });
        let notes = vec![PlannedNote { key: 60, hold_ms: 300, expect_cents: 0.0, with_keys: Vec::new() }];
        let got = run(Arc::clone(&engine), hub, notes, clip_take(400)).await;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let e = got.err().expect("a clip in the gap refuses the take");
        assert!(e.contains("the take peaked at") && e.contains("INPUT GAIN"), "{e}");
    }

    #[tokio::test]
    async fn interrupted_measurement_refuses_bad_preflight_and_never_overwrites_a_take() {
        use std::sync::atomic::{AtomicBool, Ordering};
        for (preflight, corrupt) in [(true, false), (false, false), (true, true)] {
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let device = format!("test interrupted private input {preflight}-{corrupt}");
            let (input, writer) = HubInput::synthetic(&device, 0, 8000);
            meant_input::offer(input.clone());
            let writer = Arc::new(Mutex::new(writer));
            let feed = writer.clone();
            let done = Arc::new(AtomicBool::new(false));
            let quit = done.clone();
            let feeder = std::thread::spawn(move || {
                // The fake input runs at 8 kHz even when the host delays a
                // wake. One block per wake produced just 680 samples in
                // 250 ms under load and hid the injected stream error.
                let start = Instant::now();
                let mut blocks = 0;
                while !quit.load(Ordering::Relaxed) {
                    let due = 1 + start.elapsed().as_millis() / 5;
                    while blocks < due {
                        feed.lock().unwrap().push(&[0.1; 40]);
                        blocks += 1;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let armed = writer.clone();
            let start = Arc::new(AtomicBool::new(false));
            let seen = start.clone();
            let path = std::env::temp_dir().join(format!("ps3300-interrupted-{preflight}-{}.wav", std::process::id()));
            std::fs::write(&path, b"earlier").unwrap();
            let options = GestureOptions {
                tail_ms: 100, device: Some(device), channel: 0, save_wav: Some(path.clone()),
                on_start: Some(Box::new(move || {
                    seen.store(true, Ordering::Relaxed);
                    writer.lock().unwrap().stream_error();
                    Value::Null
                })),
            };
            let play = GesturePlay::Note { key: 60, hold_ms: 100, panel: None };
            let hub = Arc::new(AudioHub::new());
            hub.agent_record_mic.set_from_window(true);
            let take = run_gesture(engine.clone(), hub, play, options);
            let result = heard_by(Box::new(move |_| {
                if corrupt {
                    armed.lock().unwrap().push(&[f32::NAN, 0.]);
                } else if preflight {
                    armed.lock().unwrap().stream_error();
                }
                None
            }), take).await;
            done.store(true, Ordering::Relaxed);
            feeder.join().unwrap();
            let kept = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            engine.shutdown();
            let why = result.err().expect("a stream error invalidates the measurement");
            assert!(why.contains(if corrupt { "Invalid audio samples" } else { "Audio interrupted" }), "{why}");
            assert_eq!(start.load(Ordering::Relaxed), !preflight);
            assert_eq!(kept, b"earlier");
            assert!(!input.is_open());
        }
    }

    #[tokio::test]
    async fn a_clipped_gesture_is_refused() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = clip_rig(&engine, |a, now| if a.is_some_and(|a| (a.started_ms..a.until_ms).contains(&now)) { 1.2 } else { 0.0 });
        let play = GesturePlay::Note { key: 60, hold_ms: 300, panel: None };
        let o = GestureOptions { tail_ms: 200, device: Some("ps3300 clip test".into()), channel: 0, save_wav: None, on_start: None };
        let got = run_gesture(Arc::clone(&engine), hub, play, o).await;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let e = got.err().expect("a clipped gesture is refused");
        assert!(e.contains("the gesture's take peaked at") && e.contains("INPUT GAIN"), "{e}");
    }

    /// A gesture refused as too quiet is not saved: the take already at the path stays. Seen
    /// failing with the save ahead of the level check: the file was the refused take.
    #[tokio::test]
    async fn a_gesture_refused_as_quiet_leaves_the_file_alone() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = clip_rig(&engine, |_, _| 0.00001);
        let path = std::env::temp_dir().join(format!("ps3300-quiet-gesture-{}.wav", std::process::id()));
        std::fs::write(&path, b"an earlier take").unwrap();
        let play = GesturePlay::Note { key: 60, hold_ms: 300, panel: None };
        let o = GestureOptions { tail_ms: 200, device: Some("ps3300 clip test".into()), channel: 0, save_wav: Some(path.clone()), on_start: None };
        let got = run_gesture(Arc::clone(&engine), hub, play, o).await;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let kept = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        let e = got.err().expect("a quiet gesture is refused");
        assert!(e.contains("dBFS"), "{e}");
        assert_eq!(kept.unwrap(), b"an earlier take");
    }

    /// A take and a gesture on a stopped MIDI worker end with the worker's refusal, naming the
    /// note, instead of reading as a quiet take. Seen failing with the strikes through the
    /// fire-and-forget `audition_on`: the take was refused by the preflight as under -70 dBFS, and
    /// the gesture likewise.
    #[tokio::test]
    async fn a_take_on_a_stopped_worker_says_so_instead_of_reading_quiet() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = clip_rig(&engine, |a, now| if a.is_some_and(|a| (a.started_ms..a.until_ms).contains(&now)) { 0.3 } else { 0.0 });
        assert!(engine.shutdown(), "the worker ended");
        let notes: Vec<PlannedNote> =
            [60, 62].into_iter().map(|key| PlannedNote { key, hold_ms: 300, expect_cents: 0.0, with_keys: Vec::new() }).collect();
        let take = run(Arc::clone(&engine), hub.clone(), notes, clip_take(200)).await;
        let play = GesturePlay::Chord { keys: vec![60, 64], hold_ms: 300, panel: None };
        let o = GestureOptions { tail_ms: 200, device: Some("ps3300 clip test".into()), channel: 0, save_wav: None, on_start: None };
        let gesture = run_gesture(Arc::clone(&engine), hub, play, o).await;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let e = take.err().expect("no take from a stopped worker");
        assert!(e.starts_with("note 1 of 2 was not played: the MIDI worker has stopped") && e.ends_with("Nothing was measured."), "{e}");
        let e = gesture.err().expect("no gesture from a stopped worker");
        assert!(e.starts_with("the gesture was not played: the MIDI worker has stopped"), "{e}");
    }

    /// A note with with_keys holds the whole chord: the input here sounds only while keys 69, 72
    /// and 76 are held together, so a take that struck the note alone reads silence and is refused.
    /// Seen failing with the strike given `[n.key]` only: the preflight refused the take.
    #[tokio::test]
    async fn a_note_with_keys_holds_the_chord_and_reads_its_own_tone() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = clip_rig(&engine, |a, now| match a {
            Some(a) if (a.started_ms..a.until_ms).contains(&now) && a.notes == [69, 72, 76] => 0.3,
            _ => 0.0,
        });
        let notes = vec![PlannedNote { key: 69, hold_ms: 800, expect_cents: 0.0, with_keys: vec![72, 76] }];
        let take = run(Arc::clone(&engine), hub, notes, clip_take(200)).await;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let take = take.expect("the chord sounds and is measured");
        let (key, a) = &take.notes[0];
        assert_eq!(*key, 69);
        assert_eq!(a.verdict, "ok", "{a:?}");
        // Read as a chord tone: no bands, nothing below the fundamental.
        assert!(a.bands_db.iter().all(Option::is_none) && a.octave_below_db.is_none(), "{a:?}");
    }

    #[test]
    fn the_input_floor_is_the_median_window_not_the_quietest() {
        let sr = 48_000;
        // 50 ms of digital zeros at stream start, then 200 ms of noise at about -80 dBFS RMS.
        let mut x = vec![0.0f32; 2_400];
        x.extend((0..9_600).map(|i| if i % 2 == 0 { 1e-4 } else { -1e-4 }));
        let f = median_window_dbfs(&x, sr);
        assert!((f + 80.0).abs() < 0.5, "{f}");
    }

    /// A 16-bit stereo WAV of `left` and `right` at `sr`, written by hand (hound is not a
    /// dependency of this crate).
    pub(crate) fn write_stereo(path: &std::path::Path, left: &[f32], right: &[f32], sr: u32) {
        let pcm: Vec<u8> = left
            .iter()
            .zip(right)
            .flat_map(|(l, r)| [*l, *r])
            .flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes())
            .collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&sr.to_le_bytes());
        b.extend_from_slice(&(sr * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        b.extend_from_slice(&pcm);
        std::fs::write(path, b).unwrap();
    }

    /// A reference whose second note clips, flat at full scale for a stretch of each cycle, is
    /// refused before anything plays, naming that note and not the clean first; a clean one is
    /// analysed. Stereo, with the clipping on the right channel only and the left in antiphase
    /// quieter: the mix of the two stays under the line, so only the per-channel read finds it.
    /// Seen failing with `reference_clip_error` returning None: the clipped note was analysed.
    #[test]
    fn a_clipped_reference_note_is_refused_and_a_clean_one_is_measured() {
        let dir = std::env::temp_dir().join(format!("ps3300-measure-refclip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sr = 48_000u32;
        let tone = held_tone(220.0, 1.0);
        let clean: Vec<f32> = tone.iter().map(|v| v * 1.5).collect();
        let peak = clean.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.9, "the clean note peaks at {peak}");
        // Note 1 clean, note 2 pushed 3x and flattened at full scale.
        let mut right = clean.clone();
        right.extend(tone.iter().map(|v| (v * 4.0).clamp(-1.0, 1.0)));
        let left: Vec<f32> = right.iter().map(|v| -0.5 * v).collect();
        let path = dir.join("ref.wav");
        write_stereo(&path, &left, &right, sr);
        let one = |s: f32| ReferenceSpan { expected_midi: 57.0, start_s: s + 0.2, end_s: s + 1.2, others_midi: Vec::new() };
        let spans = [one(0.0), one(1.5)];
        let mix_peak = wav::read_mono(&path, None).unwrap().0.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(mix_peak < 0.6, "the mix stays under the line: {mix_peak}");
        let e = analyze_reference(&path, None, &spans).expect_err("the clipped note is refused");
        assert!(e.contains("the reference clips: note 2 (1.70-2.70 s on the file's channel 2"), "{e}");
        assert!(!e.contains("note 1 ("), "the clean note is not named: {e}");
        assert!(e.contains("-0.5 dBFS") && e.contains("Nothing was played"), "{e}");
        let e = analyze_reference(&path, Some(1), &spans).expect_err("on the named channel too");
        assert!(e.contains("note 2 (1.70-2.70 s,"), "{e}");
        let got = analyze_reference(&path, None, &spans[..1]).expect("a clean note is measured");
        assert_eq!(got[0].verdict, "ok", "{:?}", got[0].verdict_detail);
        // One full-scale sample in a span is not a run.
        assert_eq!(clip_run(&[0.1, 1.0, 0.2, -1.0, 0.3]), 1);
        assert_eq!(clip_run(&[0.1, 0.95, -0.96, 0.2]), 2, "-0.5 dBFS is 0.944");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn reading(h2: f32, band: f32, floor: f32) -> NoteAnalysis {
        let mut a = Analyzer::new(48_000).analyze_note(&held_tone(220.0, 1.0), &NoteWindow { expected_midi: 57.0, start_s: 0.3, off_s: 1.2, end_s: 1.5 });
        assert!(a.is_ok(), "{:?}", a.verdict_detail);
        a.harmonics_exact_db[0] = Some(h2);
        a.bands_exact_db[0] = Some(band);
        a.noise_floor_exact_db = Some(floor);
        a
    }

    /// Two takes 10 dB apart on h2 average by power, 2.6 dB under the louder, not by their dB
    /// (5 dB under it). Seen failing with `power_mean_db` taking the mean of the dB: -15.0.
    #[test]
    fn takes_average_by_power_not_by_their_db() {
        let (a, b) = (reading(-10.0, -30.0, -80.0), reading(-20.0, -30.0, -80.0));
        let avg = power_average(&[&a, &b]).unwrap();
        let h2 = avg.harmonics_exact_db[0].unwrap();
        assert!((h2 - -12.596).abs() < 0.01, "h2 {h2}");
        assert_eq!(avg.harmonics_db[0], Some(-12.6));
        assert!((avg.bands_exact_db[0].unwrap() - -30.0).abs() < 1e-4, "equal readings stay put");
        // An unusable take is left out; one usable take is returned unchanged.
        let mut bad = reading(-40.0, -30.0, -80.0);
        bad.verdict = "no_signal";
        let one = power_average(&[&a, &bad]).unwrap();
        assert_eq!(one.harmonics_exact_db[0], Some(-10.0));
        assert!(power_average(&[]).is_none());
    }

    /// Mean, sd and the 95% interval of three readings, against numbers worked by hand: 1, 2 and
    /// 3 have mean 2, sd 1, and a half-width of 4.303 / sqrt(3) = 2.484 (t on 2 degrees of
    /// freedom). An interval wholly above 0 excludes it.
    #[test]
    fn the_spread_of_repeated_takes_gives_a_t_interval() {
        let s = Spread::of(&[1.0, 2.0, 3.0]).unwrap();
        assert_eq!((s.n, s.mean, s.sd), (3, 2.0, Some(1.0)));
        let [lo, hi] = s.interval_95.unwrap();
        assert!((lo - (2.0 - 2.484)).abs() < 1e-3 && (hi - (2.0 + 2.484)).abs() < 1e-3, "{lo} {hi}");
        assert_eq!(s.excludes_zero(), Some(false));
        let tight = Spread::of(&[1.9, 2.0, 2.1]).unwrap();
        assert_eq!(tight.excludes_zero(), Some(true));
        let one = Spread::of(&[2.0]).unwrap();
        assert_eq!((one.sd, one.interval_95, one.excludes_zero()), (None, None, None));
        assert!(Spread::of(&[]).is_none());
        let j = s.json();
        assert_eq!(j["interval_95_db"], json!([-0.48, 4.48]));
        // The difference per cell over takes, synth minus reference.
        let r = reading(-10.0, -30.0, -80.0);
        let (t1, t2) = (reading(-9.0, -30.0, -80.0), reading(-11.0, -29.0, -80.0));
        let cells = cell_spreads(&r, &[&t1, &t2]);
        assert_eq!(cells["h2"]["mean_db"], json!(0.0));
        assert_eq!(cells["h2"]["sd_db"], json!(1.41));
        assert_eq!(cells["h9-h16"]["mean_db"], json!(0.5));
    }

    /// Two panels at 8' on key 60 (130.8 Hz sounding), the second 1 cent sharp by FINE: their
    /// unison beats at 0.076 Hz, a 13.2 s cycle, longer than a 1 s hold, so the check warns. At
    /// 4' the same key sounds an octave up and beats twice as fast, 6.6 s: the footage is read,
    /// not the key. 20 cents apart at 8' they beat at 1.5 Hz and a 1 s hold covers it. With one
    /// panel named, or one panel on, there is no pair, one take is the default and nothing warns.
    /// Seen failing with the warning's comparison turned around (hold_s > period): the 13.2 s
    /// beat went unwarned.
    ///
    /// Set alike by the knobs, two panels beat by their drift: at `DRIFT_CENTS` (2) apart on
    /// 130.8 Hz one cycle takes 6.6 s, so a 1 s hold warns, naming every pair alike; a 7 s hold
    /// covers it and nothing warns. At 8' against 4' alike the pair meets on 8' h2 at 261.6 Hz, a
    /// 3.3 s cycle. Seen failing with the drift warning taken out: the default patch's three
    /// panels in unison went unwarned.
    #[test]
    fn a_hold_shorter_than_the_slowest_beat_warns_and_sets_three_takes() {
        use ps3300_core::codec::OctaveFootage;
        let mut p = SemanticPatch::default();
        p.mixer.ch3_on = false;
        p.panels[1].fine_cents = 1.0;
        let panels = sounding_panels(&p, None);
        assert_eq!(panels, vec![0, 1]);
        assert_eq!(default_repeats(&p, None), MULTI_PANEL_REPEATS);
        let (v, warnings) = beat_check(&p, &panels, 60, 1_000, "note 1 of 1");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let w = &warnings[0];
        assert!(w.contains("note 1 of 1 (key 60) holds 1.0 s") && w.contains("13.2 s") && w.contains("panels 1 and 2"), "{w}");
        assert_eq!(v["beats"][0]["partials"], json!([1, 1]));
        let hz = v["beats"][0]["beat_hz"].as_f64().unwrap();
        assert!((hz - 0.076).abs() < 0.001, "{v}");
        p.panels[0].scale = OctaveFootage::Ft4;
        p.panels[1].scale = OctaveFootage::Ft4;
        let (_, warnings) = beat_check(&p, &panels, 60, 1_000, "note 1 of 1");
        assert!(warnings.len() == 1 && warnings[0].contains("6.6 s"), "4' beats twice as fast: {warnings:?}");
        p.panels[0].scale = OctaveFootage::Ft8;
        p.panels[1].scale = OctaveFootage::Ft8;
        p.panels[1].fine_cents = 20.0;
        let (v, warnings) = beat_check(&p, &panels, 60, 1_000, "note 1 of 1");
        assert!(warnings.is_empty(), "{v}");
        assert!((v["slowest_period_s"].as_f64().unwrap() - 0.66).abs() < 0.01, "{v}");

        // Set alike, the beat is the drift's, at least 6.6 s a cycle on 130.8 Hz.
        let mut p = SemanticPatch::default();
        let panels = sounding_panels(&p, None);
        assert_eq!(panels, vec![0, 1, 2], "the default patch sounds three panels");
        let (v, warnings) = beat_check(&p, &panels, 60, 1_000, "note 1 of 1");
        assert_eq!(v["same_pitch_panels"], json!(["1 and 2", "1 and 3", "2 and 3"]), "{v}");
        assert!((v["beats"][0]["drift_period_at_least_s"].as_f64().unwrap() - 6.613).abs() < 0.01, "{v}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let w = &warnings[0];
        assert!(w.contains("holds 1.0 s, and panels 1 and 2, 1 and 3, 2 and 3 are set to one pitch") && w.contains("6.6 s a cycle"), "{w}");
        let (_, warnings) = beat_check(&p, &panels, 60, 7_000, "note 1 of 1");
        assert!(warnings.is_empty(), "a 7 s hold covers a 6.6 s cycle: {warnings:?}");
        p.panels[1].scale = OctaveFootage::Ft4;
        let (v, warnings) = beat_check(&p, &panels[..2], 60, 1_000, "note 1 of 1");
        assert_eq!(v["beats"][0]["partials"], json!([2, 1]), "{v}");
        assert!(warnings.len() == 1 && warnings[0].contains("h2 at 261.6 Hz") && warnings[0].contains("3.3 s a cycle"), "{warnings:?}");
        assert_eq!(default_repeats(&p, Some(0)), 1, "one panel named");
        p.mixer.ch2_on = false;
        p.mixer.ch3_on = false;
        assert_eq!(default_repeats(&p, None), 1, "one panel on");
    }

    /// `hz` held from 0.2 s to `0.2 + hold` s, a sawtooth-ish tone, at 48 kHz.
    fn held_tone(hz: f32, hold: f32) -> Vec<f32> {
        let sr = 48_000.0;
        let mut phase = 0.0f64;
        (0..((hold + 0.5) * sr) as usize)
            .map(|i| {
                let t = i as f32 / sr;
                if !(0.2..0.2 + hold).contains(&t) {
                    return 0.0;
                }
                phase += 2.0 * std::f64::consts::PI * f64::from(hz) / f64::from(sr);
                (1..=5).map(|k| 0.2 / k as f32 * (phase * f64::from(k)).sin() as f32).sum()
            })
            .collect()
    }

    /// Measure 12 keys from `start_key` the way a calibration take does, with each key sounding
    /// `cents(pitch class)` off equal temperament.
    fn measure_keys(start_key: u8, cents: impl Fn(usize) -> f32) -> [Option<f32>; 12] {
        let an = Analyzer::new(48_000);
        let notes: Vec<(u8, NoteAnalysis)> = (start_key..start_key + 12)
            .map(|key| {
                let midi = f32::from(key) + cents(usize::from(key % 12)) / 100.0;
                let x = held_tone(ps3300_audio::analysis::midi_to_hz(midi), 1.0);
                (key, an.analyze_note(&x, &NoteWindow { expected_midi: f32::from(key), start_s: 0.2, off_s: 1.2, end_s: 1.5 }))
            })
            .collect();
        cents_by_pitch_class(&notes)
    }

    /// A fake panel whose pots differ, as the 2026-12-10 ones did (RIGHT A 0.82, RIGHT B 0.85,
    /// LEFT B 1.12, CENTER C 1.13, put here on A, B, A# and D#), with each key drifted flat. Its
    /// keys are rendered and read by the same analysis as a take, at the pots as first found (the
    /// proposal's take), then at the two fixed gain points and at the first again; one key of the
    /// last take is misread 7 cents sharp, the bias a release tail put on one panel's calibration
    /// that day. The gains read back within 0.02, the misread key gets none, the proposal centres
    /// every key, and plan_pots then lands each pot of a 5-limit JI target within 0.25 cents
    /// before the grid. The same misread in the second point's take would pass on a 28-cent move
    /// (a gain of 1 read 1.25); `pot_gains_cancel_an_even_drift_and_refuse_a_large_one` shows
    /// where the range still holds. The plant is a straight line per pot, the shipped curve's
    /// model of a pot with a gain, so the gains are read under the curve.
    #[test]
    fn pot_gains_read_from_two_takes_land_each_pot_of_a_plan() {
        use ps3300_core::pot_law::PotLaw;
        use ps3300_core::scala::{TuningCorrection, plan_pots, pot_on_grid};
        let gain = [1.0, 0.95, 1.05, 1.13, 0.97, 1.02, 1.0, 0.92, 1.08, 0.82, 1.12, 0.85];
        let drift = [-11.0, -14.0, -9.0, -12.0, -16.0, -10.0, -13.0, -8.0, -15.0, -12.0, -10.0, -14.0];
        // Cents off equal temperament with FINE and the pots at these values (cents sent).
        let plant = |k: usize, fine: f32, pot: f32| drift[k] + fine + gain[k] * pot;
        let start = [0.0, 20.0, -30.0, 0.0, 0.0, 10.0, 0.0, 0.0, -5.0, 0.0, 0.0, 0.0].map(pot_on_grid);
        let [at_a, at_b, _] = pot_gain_takes(&start);
        assert!(at_a.iter().zip(&at_b).all(|(a, b)| (b - a).abs() > 28.0 && a.abs() < 15.0 && b.abs() < 15.0), "{at_a:?} {at_b:?}");
        let first = measure_keys(60, |k| plant(k, 0.0, start[k]));
        let misread = 6;
        let a1 = measure_keys(60, |k| plant(k, 0.0, at_a[k]));
        let moved = measure_keys(60, |k| plant(k, 0.0, at_b[k]));
        let again = measure_keys(60, |k| plant(k, 0.0, at_a[k]) + if k == misread { 7.0 } else { 0.0 });
        let read = pot_gains(PotLaw::Curve, &at_a, &at_b, &a1, &moved, &again);
        for k in 0..12 {
            if k == misread {
                assert!(read.gain[k].is_none() && read.unread.iter().any(|u| u.starts_with("F#")), "{read:?}");
            } else {
                assert!((read.gain[k].unwrap() - gain[k]).abs() < 0.02, "{} read {:?} for {}", PITCH_CLASSES[k], read.gain[k], gain[k]);
            }
        }
        let p = propose_tuning_with_gains(PotLaw::Curve, 0.0, &start, &first, &[0.0; 12], &read.gain).unwrap();
        for (k, name) in PITCH_CLASSES.iter().enumerate() {
            let off = plant(k, p.fine_cents, p.temperament_cents[k]);
            assert!(off.abs() < 0.25, "{name} sounds {off:.2} after the proposal");
        }
        let ji: [f32; 12] = std::array::from_fn(|k| {
            let (n, d) = ps3300_core::adaptive::RATIOS_5_LIMIT[k];
            (1200.0 * (f64::from(n) / f64::from(d)).log2() - 100.0 * k as f64) as f32
        });
        let c = TuningCorrection { pot_gain: read.gain, ..p.correction(&[0.0; 12]) };
        let plan = plan_pots(PotLaw::Curve, &ji, true, Some(&c));
        let fine = plan.fine_cents.unwrap();
        // The misread key falls back to the shared law, which is near its pot's gain of 1.
        let worst = (0..12).map(|k| (plant(k, fine, plan.temperament_cents[k]) - ji[k]).abs()).fold(0.0, f32::max);
        assert!(worst < 0.25, "a pot lands {worst:.2} cents from its JI target");
        assert_eq!(plan.per_pot_gain.len(), 11, "{:?}", plan.per_pot_gain);
    }

    /// A panel that drifts evenly under the gain takes, 0.2 cents a take: the first-point reading
    /// before and after the second point's take straddle it, so the gain reads exact; a single
    /// first-point reading would put 0.2 cents on a 28-cent move (0.007 of gain). A panel that
    /// drifts 0.3 cents a take reads its first point 0.6 apart and gets no gain, with the drift
    /// named.
    #[test]
    fn pot_gains_cancel_an_even_drift_and_refuse_a_large_one() {
        use ps3300_core::pot_law::PotLaw;
        let gain = [1.0, 0.95, 1.05, 1.13, 0.97, 1.02, 1.0, 0.92, 1.08, 0.82, 1.12, 0.85];
        let start = [0.0, 20.0, -30.0, 0.0, 0.0, 10.0, 0.0, 0.0, -5.0, 0.0, 0.0, 0.0];
        let [first, second, _] = pot_gain_takes(&start);
        let take = |pots: &[f32; 12], drift: f32| -> [Option<f32>; 12] { std::array::from_fn(|k| Some(-10.0 + drift + gain[k] * pots[k])) };
        let read = pot_gains(PotLaw::Curve, &first, &second, &take(&first, 0.0), &take(&second, 0.2), &take(&first, 0.4));
        for k in 0..12 {
            let g = read.gain[k].unwrap_or(f32::NAN);
            assert!((g - gain[k]).abs() < 0.001, "{}: read {g} for {}: {read:?}", PITCH_CLASSES[k], gain[k]);
        }
        // A second-point misread past 0.3 of the move still reads as a gain outside the range.
        let mut moved = take(&second, 0.2);
        moved[0] = moved[0].map(|c| c + 10.0);
        let read = pot_gains(PotLaw::Curve, &first, &second, &take(&first, 0.0), &moved, &take(&first, 0.4));
        assert!(read.gain[0].is_none() && read.unread[0].contains("taken for a misread"), "{read:?}");
        let read = pot_gains(PotLaw::Curve, &first, &second, &take(&first, 0.0), &take(&second, 0.3), &take(&first, 0.6));
        assert!(read.gain.iter().all(Option::is_none), "{read:?}");
        assert!(read.unread.iter().all(|u| u.contains("+0.60 cents apart") && u.contains("drifted")), "{:?}", read.unread);
        assert_eq!(read.repeat_cents[0], Some(0.6));
    }

    /// Cents a pot sounds at each 7-bit CC under the law the 2026-12-10 pots shared: steps of 0.9,
    /// 1.9 and 1.9 cents in turn (p5 pot_drift sweep of LEFT D, E and F), 0 at the centre.
    fn three_step_cents() -> [f64; 128] {
        const STEPS: [f64; 3] = [0.9, 1.9, 1.9];
        let mut out = [0.0; 128];
        for v in 65..128usize {
            out[v] = out[v - 1] + STEPS[(v - 65) % 3];
        }
        for v in (0..64usize).rev() {
            out[v] = out[v + 1] - STEPS[2 - (63 - v) % 3];
        }
        out
    }

    /// A pot's gain does not depend on where the pot stood. On a plant where every pot follows the
    /// shared three-step law times its own gain, two calibrations that found the pots in different
    /// places (all at 0, and each a CC or two off) read the same gain for each pot: the pot's own
    /// times the law's slope between the two fixed points, the same factor for all. Under a table
    /// no gain applies (`PotLaw::applies_pot_gain`), so the curve is the case. Seen failing with
    /// the b96d08d takes (the pot where it stood, then 30 cents toward the centre): D, own gain
    /// 1.05, read 1.019 from 0 and 1.054 from two CC steps up.
    #[test]
    fn a_pots_gain_does_not_depend_on_where_the_pot_stood() {
        use ps3300_core::codec::{bipolar_to_cc, cc_to_bipolar};
        use ps3300_core::pot_law::PotLaw;
        let law = three_step_cents();
        let gain = [1.0, 0.95, 1.05, 1.13, 0.97, 1.02, 1.0, 0.92, 1.08, 0.82, 1.12, 0.85];
        let plant = |k: usize, pot: f32| -3.0 + gain[k] * law[usize::from(bipolar_to_cc(pot, 100.0))];
        let take = |pots: &[f32; 12]| -> [Option<f32>; 12] { std::array::from_fn(|k| Some(plant(k, pots[k]) as f32)) };
        let read = |start: &[f32; 12]| {
            let [a, b, again] = pot_gain_takes(start);
            pot_gains(PotLaw::Curve, &a, &b, &take(&a), &take(&b), &take(&again)).gain.map(|g| g.unwrap_or(f32::NAN))
        };
        let at_zero = [0.0f32; 12];
        let moved: [f32; 12] = std::array::from_fn(|k| cc_to_bipolar(64 + (k % 3) as u8, 100.0));
        let (g0, g1) = (read(&at_zero), read(&moved));
        for k in 0..12 {
            assert!((g0[k] - g1[k]).abs() < 1e-4, "{}: {} from 0, {} from {}", PITCH_CLASSES[k], g0[k], g1[k], moved[k]);
        }
        let slope = g1;
        for k in 1..12 {
            let ratio = f64::from(slope[k] / slope[0]);
            assert!((ratio - gain[k] / gain[0]).abs() < 2e-3, "{}: the curve's gains keep the pots' ratios", PITCH_CLASSES[k]);
        }
    }

    /// A calibration aimed at a target other than equal temperament: the harmonic series on C
    /// (A# at h7, -31.2 cents; F# at h11, -48.7). The proposed pot sounds the target, so a pot's
    /// response is read from there, not from the proposal minus the target. Two panels: one whose
    /// pots have their own gains (the 2026-12-10 spread, 0.82 to 1.13) and one whose pots follow
    /// the shared law, which bends past -19 cents. Planned again for the same target, for equal
    /// temperament and for 5-limit JI, every key lands within 0.25 cents (gains) or 0.3 (law).
    /// Seen failing with the zero at the proposal minus the target: with gains A# sounded 5.62
    /// cents off its own calibration target, and through the law F# sounded 4.64 off.
    #[test]
    fn a_calibration_to_a_non_zero_target_plans_from_the_pot_that_sounded_it() {
        use ps3300_core::scala::{TuningCorrection, overtone_series, plan_pots};
        let gain = [1.0, 0.95, 1.05, 1.13, 0.97, 1.02, 1.0, 0.92, 1.08, 0.85, 0.82, 1.12];
        let drift = [-11.0, -14.0, -9.0, -12.0, -16.0, -10.0, -13.0, -8.0, -15.0, -12.0, -12.0, -14.0];
        let series = overtone_series(0).map(|o| o.cents as f32);
        assert!((series[10] + 31.17).abs() < 0.01 && (series[6] + 48.68).abs() < 0.01, "{series:?}");
        let ji: [f32; 12] = std::array::from_fn(|k| {
            let (n, d) = ps3300_core::adaptive::RATIOS_5_LIMIT[k];
            (1200.0 * (f64::from(n) / f64::from(d)).log2() - 100.0 * k as f64) as f32
        });
        use ps3300_core::pot_law::PotLaw;
        let law = |c: f32| PotLaw::Curve.sounds(0, f64::from(c)).value as f32;
        let with_gains = |k: usize, fine: f32, pot: f32| drift[k] + fine + gain[k] * pot;
        let by_law = |k: usize, fine: f32, pot: f32| drift[k] + fine + law(pot);
        for (name, plant, gains, tol) in [
            ("gains", &with_gains as &dyn Fn(usize, f32, f32) -> f32, gain.map(Some), 0.25),
            ("law", &by_law, [None; 12], 0.3),
        ] {
            // Calibrate until the keys sit on the series, as a re-run does.
            let (mut fine, mut pots) = (0.0f32, [0.0f32; 12]);
            let mut correction = TuningCorrection::default();
            for _ in 0..4 {
                let read = measure_keys(60, |k| plant(k, fine, pots[k]));
                let p = propose_tuning_with_gains(PotLaw::Curve, fine, &pots, &read, &series, &gains).unwrap();
                correction = TuningCorrection { pot_gain: gains, ..p.correction(&series) };
                (fine, pots) = (p.fine_cents, p.temperament_cents);
            }
            for k in 0..12 {
                let off = plant(k, fine, pots[k]) - series[k];
                assert!(off.abs() < tol, "{name}: {} sounds {off:.2} from the series after calibrating", PITCH_CLASSES[k]);
            }
            for (what, target) in [("the series", series), ("equal temperament", [0.0; 12]), ("5-limit JI", ji)] {
                let plan = plan_pots(PotLaw::Curve, &target, true, Some(&correction));
                let fine = plan.fine_cents.unwrap();
                let off: Vec<f32> = (0..12).map(|k| r2(plant(k, fine, plan.temperament_cents[k]) - target[k])).collect();
                assert!(off.iter().all(|o| o.abs() < tol), "{name}, {what}: C to B sound {off:?} from their targets");
            }
        }
    }

    #[test]
    fn a_target_near_half_a_semitone_is_measured_from_the_target() {
        // 2026-12-09, LEFT, harmonic series on C: F# (partial 11) aims at -48.68 cents and sounded
        // at -66. Read from equal temperament that is past the 60 cent wrong-note window, so the
        // calibration dropped F# and never corrected it.
        let an = Analyzer::new(48_000);
        let x = held_tone(ps3300_audio::analysis::midi_to_hz(90.0 - 0.66), 1.0);
        let window = |expect_cents: f32| NoteWindow {
            expected_midi: expected_midi(90, 0.0, expect_cents),
            start_s: 0.2,
            off_s: 1.2,
            end_s: 1.5,
        };
        let from_et = an.analyze_note(&x, &window(0.0));
        assert_eq!(from_et.verdict, "wrong_note", "{from_et:?}");
        let from_target = an.analyze_note(&x, &window(-48.68));
        assert!(from_target.is_ok(), "{from_target:?}");
        let off = from_target.cents_off.unwrap();
        assert!((off + 17.3).abs() <= 1.5, "read {off} cents from the target, expected about -17.3");
    }

    /// calibrate_tuning builds `table_offset_cents` and its proposals from these readings. On the
    /// 2026-12-10 wide-table JI run every offset moved in whole 0.1-cent steps, since cents_off was
    /// rounded for display before the calibration read it. Two takes of the same 12 keys, the
    /// second 0.04 cents sharper, must read 0.04 apart on every key; rounded, each key reads 0 or
    /// 0.1 apart.
    #[test]
    fn calibration_readings_keep_hundredths_of_a_cent() {
        let drift = |pc: usize| -3.0 + 0.37 * pc as f32;
        let first = measure_keys(60, drift);
        let second = measure_keys(60, |pc| drift(pc) + 0.04);
        for pc in 0..12 {
            let moved = second[pc].unwrap() - first[pc].unwrap();
            assert!((moved - 0.04).abs() <= 0.015, "{}: read {moved:+.3} cents apart, sent 0.04", PITCH_CLASSES[pc]);
        }
    }

    /// The proposal under the curve plans FINE from the mean of the full-precision errors: eleven
    /// keys 0.049 sharp and one 0.149 average 0.057, so FINE goes 0.1 down. Rounded to 0.1 first,
    /// the errors read 0.0 and 0.1, average 0.008, and FINE stayed.
    #[test]
    fn the_proposal_plans_from_unrounded_errors() {
        let mut measured = [Some(0.049); 12];
        measured[0] = Some(0.149);
        let p = propose_tuning(0.0, &[0.0; 12], &measured, &[0.0; 12]).unwrap();
        assert_eq!(p.fine_cents, -0.1, "{p:?}");
    }

    #[test]
    fn a_calibration_on_synthetic_keys_centres_them() {
        // The overnight RIGHT panel: -21 to -30 cents, G keys flatter than C keys.
        let drift = |pc: usize| -21.0 - 9.0 * ((pc as f32 * 0.7).sin().abs()) - if pc == 7 { 3.0 } else { 0.0 };
        let measured = measure_keys(60, drift);
        assert!(measured.iter().all(Option::is_some), "{measured:?}");
        for (pc, m) in measured.iter().enumerate() {
            assert!((m.unwrap() - drift(pc)).abs() <= 1.0, "{pc}: {m:?} vs {}", drift(pc));
        }
        let current = [0.0f32; 12];
        let p = propose_tuning(-2.0, &current, &measured, &[0.0; 12]).unwrap();
        assert_eq!(p.measured_keys, 12);
        assert!(p.mean_error_cents < -20.0 && p.fine_cents > 18.0, "FINE takes up the common flatness: {p:?}");
        assert!(p.clamped.is_empty());
        // Close the loop: each pot moves the key by its change in cents. Re-measure.
        let after = measure_keys(60, |pc| drift(pc) + (p.fine_cents - -2.0) + (p.temperament_cents[pc] - current[pc]));
        for (pc, m) in after.iter().enumerate() {
            assert!(m.unwrap().abs() <= 1.0, "{} still {m:?} cents off after calibration", PITCH_CLASSES[pc]);
        }
    }

    #[test]
    fn a_class_that_did_not_measure_is_named_as_unread() {
        let mut measured = [Some(-5.0f32); 12];
        measured[6] = None;
        let p = propose_tuning(0.0, &[0.0; 12], &measured, &[0.0; 12]).unwrap();
        assert_eq!(p.unread, vec!["F#"], "{p:?}");
    }

    #[test]
    fn a_series_layered_on_a_calibration_measures_on_its_targets() {
        // Calibrate a drifting panel to equal temperament, then tune the harmonic series over the
        // correction without measuring again, and measure the keys the series asks for.
        let drift = |pc: usize| -21.0 - 9.0 * ((pc as f32 * 0.7).sin().abs()) - if pc == 7 { 3.0 } else { 0.0 };
        let (fine0, pots0) = (-2.0f32, [0.0f32; 12]);
        let series = ps3300_core::scala::overtone_series(0).map(|o| o.cents as f32);
        // Calibrated to equal temperament, and to just intonation: the correction must not
        // carry the calibration's own target into the series.
        let just = ps3300_core::Temperament::JustIntonationMajor.offsets(0, 0);
        for target in [[0.0f32; 12], just] {
            let p = propose_tuning(fine0, &pots0, &measure_keys(60, drift), &target).unwrap();
            let correction = p.correction(&target);
            let plan = ps3300_core::scala::plan_pots(ps3300_core::pot_law::PotLaw::Curve, &series, false, Some(&correction));
            let fine = plan.fine_cents.unwrap();
            let heard = measure_keys(60, |pc| drift(pc) + (fine - fine0) + (plan.temperament_cents[pc] - pots0[pc]));
            for (pc, m) in heard.iter().enumerate() {
                assert!((m.unwrap() - series[pc]).abs() <= 1.0, "{}: {m:?} against the series' {}", PITCH_CLASSES[pc], series[pc]);
            }
        }
        // Without the correction the same series sounds the drift.
        let bare = ps3300_core::scala::plan_pots(ps3300_core::pot_law::PotLaw::Curve, &series, false, None);
        let heard = measure_keys(60, |pc| drift(pc) + (bare.temperament_cents[pc] - pots0[pc]));
        let off: Vec<f32> = heard.iter().enumerate().filter_map(|(pc, m)| m.map(|m| m - series[pc])).collect();
        assert!(off.len() >= 6 && off.iter().all(|d| *d < -15.0), "{heard:?}");
    }

    #[test]
    fn a_proposal_keeps_unmeasured_keys_and_aims_at_a_target_temperament() {
        let mut measured = [Some(-10.0f32); 12];
        measured[3] = None;
        // Just intonation's major third on E: aim E at -13.7 rather than at 0.
        let mut target = [0.0f32; 12];
        target[4] = -13.7;
        let current = [5.0f32; 12];
        let p = propose_tuning(0.0, &current, &measured, &target).unwrap();
        assert_eq!(p.measured_keys, 11);
        // Errors: ten keys at -10, E at +3.7; mean -8.75, so FINE goes up 8.75.
        let mean = (10.0 * -10.0 + 3.7) / 11.0;
        assert!((p.fine_cents + mean).abs() < 0.06, "{p:?}");
        // D# did not measure: its pot moves against FINE, so D# keeps sounding where it did.
        assert!((p.temperament_cents[3] - (5.0 + mean)).abs() < 0.11, "{p:?}");
        // E: measured -10, target -13.7, error +3.7; total move -3.7.
        assert!(((p.fine_cents - 0.0) + (p.temperament_cents[4] - 5.0) + 3.7).abs() < 0.11, "{p:?}");
        let few = [Some(1.0), None, None, None, None, None, None, None, None, None, None, Some(2.0)];
        assert!(propose_tuning(0.0, &current, &few, &[0.0; 12]).unwrap_err().contains("2 of 12"));
        let far = [Some(-95.0f32); 12];
        let p = propose_tuning(-90.0, &[-60.0; 12], &far, &[0.0; 12]).unwrap();
        assert_eq!(p.fine_cents, 5.0);
        assert_eq!(p.clamped.len(), 0, "{p:?}");
        let p = propose_tuning(90.0, &[-60.0; 12], &far, &[0.0; 12]).unwrap();
        assert_eq!(p.fine_cents, 100.0, "FINE clamps at +100 after moving 10");
        assert_eq!(p.temperament_cents[0], 25.0, "the pots take the other 85: {p:?}");
        let p = propose_tuning(90.0, &[60.0; 12], &far, &[0.0; 12]).unwrap();
        assert_eq!((p.temperament_cents[0], p.clamped.len()), (100.0, 12), "{p:?}");
    }

    #[test]
    fn a_gesture_is_compared_with_one_band_across_sample_rates() {
        // The reference is a 48 kHz render of a 660 to 330 Hz siren dip; the take was recorded at
        // 192 kHz, starts 0.3 s later in its file and dips a semitone short.
        let dip = |depth: f32| move |t: f32| 76.0 - depth * (std::f32::consts::PI * (t / 0.4).min(1.0)).sin();
        let make = |sr: u32, start: f32, len: f32, midi: &dyn Fn(f32) -> f32| -> Vec<f32> {
            let mut phase = 0.0f64;
            (0..(len * sr as f32) as usize)
                .map(|i| {
                    let t = i as f32 / sr as f32 - start;
                    if !(0.0..0.4).contains(&t) {
                        return 0.0;
                    }
                    phase += 2.0 * std::f64::consts::PI * f64::from(ps3300_audio::analysis::midi_to_hz(midi(t))) / f64::from(sr);
                    0.3 * phase.sin() as f32
                })
                .collect()
        };
        let reference = make(48_000, 0.1, 0.7, &dip(12.0));
        let take = make(192_000, 0.4, 1.0, &dip(11.0));
        let r = Clip { samples: &reference, sample_rate: 48_000, from_s: 0.05, to_s: 0.55 };
        let t = Clip { samples: &take, sample_rate: 192_000, from_s: 0.35, to_s: 0.95 };
        let c = analyze_gesture(&r, &t, None).unwrap();
        assert!(c.pitch_band_hz[0] < 330.0 && c.pitch_band_hz[1] > 660.0, "{c:?}");
        assert!((c.take_onset_s - c.reference_onset_s - 0.3).abs() < 0.011, "onsets aligned: {c:?}");
        let rms = c.pitch_rms_semitones.unwrap();
        assert!(rms > 0.4 && rms < 1.0, "a semitone short at the bottom only: {c:?}");
        assert!(c.voiced_frames > 70, "{c:?}");
        let same = analyze_gesture(&r, &Clip { samples: &reference, sample_rate: 48_000, from_s: 0.05, to_s: 0.55 }, None).unwrap();
        assert_eq!(same.pitch_rms_semitones, Some(0.0));
        let silent = vec![0.0; 48_000];
        let s = Clip { samples: &silent, sample_rate: 48_000, from_s: 0.0, to_s: 0.5 };
        assert!(analyze_gesture(&s, &t, None).unwrap_err().contains("pitch_band_hz"));
    }

    /// MIDI 24 to 31 (32.7 to 49 Hz) sit under the default band's 50 Hz floor. With no
    /// pitch_band_hz, a sawtooth reference at MIDI 24 to 27 was refused: no period the tracker
    /// accepts from 50 Hz up. The low band finds the fundamental, not h2, and a take a semitone
    /// flat reads a semitone flat; MIDI 31 and 36, which the default band found, still do.
    #[test]
    fn a_gesture_at_the_bottom_of_16_foot_is_tracked_with_no_band_given() {
        let sr = 48_000u32;
        let saw = |midi: f32| -> Vec<f32> {
            let f = f64::from(ps3300_audio::analysis::midi_to_hz(midi));
            (0..sr as usize)
                .map(|i| {
                    let t = i as f64 / f64::from(sr);
                    if !(0.1..0.9).contains(&t) {
                        return 0.0;
                    }
                    (1..=40u32).map(|k| 0.3 / f64::from(k) * (2.0 * std::f64::consts::PI * f * f64::from(k) * t).sin()).sum::<f64>() as f32
                })
                .collect()
        };
        for midi in [24.0f32, 27.0, 31.0, 36.0] {
            let (reference, flat) = (saw(midi), saw(midi - 1.0));
            let clip = |x| Clip { samples: x, sample_rate: sr, from_s: 0.0, to_s: 1.0 };
            let c = analyze_gesture(&clip(&reference), &clip(&flat), None).unwrap_or_else(|e| panic!("MIDI {midi}: {e}"));
            let f0 = ps3300_audio::analysis::midi_to_hz(midi);
            assert!(c.pitch_band_hz[0] < f0 && c.pitch_band_hz[1] > f0, "MIDI {midi}: {c:?}");
            let sung: Vec<f32> = c.path.reference_midi.iter().flatten().copied().collect();
            let mid = sung[sung.len() / 2];
            assert!((mid - midi).abs() < 0.1, "MIDI {midi} tracked at {mid}");
            assert!(c.pitch_mean_diff_semitones.is_some_and(|d| (d + 1.0).abs() < 0.1), "MIDI {midi}: {c:?}");
        }
    }

    #[test]
    fn the_swell_fixture_matches_itself_played_later() {
        // The golden swell, and the same file behind 120 ms of silence: the onsets differ by the
        // silence, and the aligned paths agree in pitch and level.
        use ps3300_audio::fixtures;
        let (x, sr) = ps3300_audio::wav::read_mono(&fixtures::path("swell_a3.wav"), None).unwrap();
        let mut later = vec![0.0; (0.12 * sr as f32) as usize];
        later.extend_from_slice(&x);
        let r = Clip { samples: &x, sample_rate: sr, from_s: 0.0, to_s: 0.9 };
        let t = Clip { samples: &later, sample_rate: sr, from_s: 0.0, to_s: 1.02 };
        let c = analyze_gesture(&r, &t, None).unwrap();
        assert!((c.take_onset_s - c.reference_onset_s - 0.12).abs() < 0.006, "{c:?}");
        assert!(c.pitch_rms_semitones.unwrap() < 0.05, "{c:?}");
        assert!(c.level_rms_db.unwrap() < 0.5, "{c:?}");
        assert!(c.voiced_frames > 100 && c.step_timing_diff_ms.is_empty(), "{c:?}");
        // The gate opens 30 dB under the top: 36 dB of swell crosses it 30/36 of the way back from the top.
        let ramp_s = (fixtures::SWELL_TOP_S - fixtures::SWELL_START_S) as f32;
        let gate_at = fixtures::SWELL_TOP_S as f32 - ramp_s * 30.0 / 36.0;
        assert!((c.reference_onset_s - gate_at).abs() < 0.015, "onset {} against {gate_at}", c.reference_onset_s);
    }

    #[test]
    fn a_moving_pitch_is_explained_without_overriding_the_rejection() {
        let mut patch = SemanticPatch::default();
        patch.panels[1].sg_mod_on = true;
        patch.panels[1].sg_mod_mg1 = 0.37;
        patch.mixer.ch2_on = true;
        patch.mixer.ch2_volume = 0.5;
        let w = NoteWindow { expected_midi: 60., start_s: 0., off_s: 0.7, end_s: 1. };
        let mut a = Analyzer::new(48_000).analyze_note(&vec![0.; 48_000], &w);
        let silent = a.clone();
        explain_pitch_fit(&mut a, &patch, None);
        assert_eq!(a, silent);
        a.verdict = "wrong_note";
        a.verdict_detail = Some("strongest partial is not a harmonic".into());
        let original = a.clone();
        explain_pitch_fit(&mut a, &patch, Some(0));
        assert_eq!(a, original);
        explain_pitch_fit(&mut a, &patch, Some(1));
        let detail = a.verdict_detail.as_deref().unwrap();
        assert!(detail.starts_with("strongest partial") && detail.contains("CENTER") && detail.contains("sg_mod_on"), "{detail}");
        a.verdict_detail = original.verdict_detail.clone();
        assert_eq!(a, original);
        patch.mixer.ch2_on = false;
        explain_pitch_fit(&mut a, &patch, None);
        assert_eq!(a, original);
        patch.mixer.ch2_on = true;
        patch.panels[1].sg_mod_on = false;
        explain_pitch_fit(&mut a, &patch, None);
        assert_eq!(a, original);
    }

    #[test]
    fn sounding_offset_follows_the_loudest_panel() {
        let mut p = SemanticPatch::default();
        p.panels[0].scale = OctaveFootage::Ft4;
        p.panels[1].scale = OctaveFootage::Ft4;
        p.panels[2].scale = OctaveFootage::Ft8;
        p.mixer.ch1_volume = 0.7;
        p.mixer.ch2_volume = 0.7;
        p.mixer.ch3_volume = 0.3;
        assert_eq!(sounding_offset(&p, None), 0.0, "preset 09: the 4' pair is the note");
        assert_eq!(sounding_offset(&p, Some(2)), -12.0, "RIGHT alone is the 8' layer");
        p.mixer.ch1_on = false;
        p.mixer.ch2_on = false;
        p.panels[2].coarse_semitones = 7.0;
        assert_eq!(sounding_offset(&p, None), -5.0, "8' plus COARSE +7");
    }
}
