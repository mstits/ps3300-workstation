//! The Stage switch: Off or one of the modes, started and stopped from the window, and the
//! sensitivity that moves the gates and the voice level maps (`policy::SENSITIVITY_DB`).
//!
//! A run started here goes through the MCP server the HTTP thread serves, so get_job lists it
//! and cancel_job and PANIC stop it, and while it runs every agent is refused (the window wins).
//! It takes no lease and is not charged to the governor. Choosing a mode takes control first,
//! as any window control does.
//!
//! A run has no length: it goes on until something ends it, and it ends with its restore whichever
//! that is. The switch then reads Off and the notice says why. What ends it:
//! - the switch turned off or to another mode, a scene that changes the mode, the window closing
//!   (`close`)
//! - a PANIC, from anyone, and `cancel_job`
//! - the speaker saver turned off, or the level guard: the synth too loud for too long, or its audio
//!   input silent to the guard while it watches
//! - the microphone stopping, for Vocoder. Every other mode goes on from its keys, and takes up a
//!   microphone that delivers again ([`StageSwitch::without_mic`] says that it has none)
//! - a trajectory or a MIDI file starting
//! - a panic on the run's own thread
//!
//! The synth going away ends the run and not the choice: the mode waits and starts again when the
//! synth is back, as one chosen with no synth connected starts when one is (`stage_wait`, which says
//! what ends that wait). A run that ended for want of an input's sound in the seconds before the
//! synth was missed counts as that too, since the sound of a synth switched off goes first
//! (`Lost`).
//!
//! Chirp's keys perform the character the settings name (`stage_character`), which Stage's
//! CHARACTER picker sets. A change reaches a running Chirp as a Sloppy change does: at the next
//! `poll` the run's policy is swapped at a tick boundary (`follow_chords`), the run goes on, and
//! a key held through an explicit pick starts a new phrase in the new character. A change to the
//! file alone waits for release, even if a control moves in the meantime. A saved character whose
//! file is gone is not refused: Chirp plays the built-in one, the log says why once, and the
//! picker shows it (`policy_for`).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use ps3300_audio::Role;
use ps3300_core::policy::{self, GestureMove, Policy, SENSITIVITY_DB};
use ps3300_core::scene::{self, Scene};
use ps3300_core::settings::{AudioInput, EchoCancel, SING_METER_BPM, Settings, SingChords, SingKey, SingMeter, SingPitch, Singing};
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::phrase::{PhraseMove, SayTiming};
use ps3300_core::strike::Sloppy;
use ps3300_core::trajectory::NoteSwoop;
use ps3300_core::voice_mix::{self, SavedVoice, Tone, VoiceMix};
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::character_tools::cast_for_chirp;
use ps3300_mcp::measure::STOPPED_BY;
use ps3300_mcp::settings_tools::{SettingsHome, home_of, read_tone};
use serde::Deserialize;

use super::cast::{Cast, Row};
use super::stage_wait::{self, ForSynth, LOST_LOOK, Link, Look, WaitsFor};
#[cfg(test)]
pub use sentence::all_the_way_down;

mod analog;
mod drawn;
mod sentence;
pub use analog::{Articulation, Tuning};
pub use drawn::Manner;
pub use sentence::{Call, CameBack, Movement, NotReady, Stands, call_now};

/// The way on once Call has ended a sentence, said after why it stopped. The switch is read on Stage and
/// at the top of the window, where neither button is. The page has both and says it in its own words.
pub const AFTER_CALL: &str = ". To go on, open Start here, Transform, Play from the keys.";

/// How long a new mode waits for the run before it to finish stopping. The runner stops within
/// one 10 ms tick; the restore and the job's end follow at once.
pub const SWITCH_WAIT: Duration = Duration::from_secs(2);

/// What came of opening a microphone, and the one Settings then names.
type Opened = (Result<String, String>, Option<AudioInput>);

/// A microphone that did not open: why, the one Settings named then, and when the answer was read.
struct MicRefused {
    why: String,
    named: Option<AudioInput>,
    at: Instant,
}

/// What the switch is set to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageMode {
    Off,
    /// Temporary performance under PATCH. It has no scene or mode-strip slot.
    Witness,
    /// A saved sentence, chosen in Transform. As temporary as False Witness.
    Sentence,
    Talkbox,
    Match,
    Voice,
    Sing,
    Robot,
    Chirp,
    Weird,
    Vocoder,
    /// A movement as it is drawn in its window (`drawn`). As temporary as False Witness.
    Movement,
}

impl StageMode {
    /// In the order the switch shows them, the one that keeps the words first.
    pub const ALL: [StageMode; 9] = [
        StageMode::Off,
        StageMode::Vocoder,
        StageMode::Talkbox,
        StageMode::Match,
        StageMode::Voice,
        StageMode::Sing,
        StageMode::Robot,
        StageMode::Chirp,
        StageMode::Weird,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StageMode::Off => "Off",
            StageMode::Witness => "False Witness",
            StageMode::Sentence => "Kept sound",
            StageMode::Talkbox => "Talkbox",
            StageMode::Match => "Match",
            StageMode::Voice => "Voice",
            StageMode::Sing => "Sing",
            StageMode::Robot => "Robot",
            StageMode::Chirp => "Chirp",
            StageMode::Weird => "Weird",
            StageMode::Vocoder => "Vocoder",
            StageMode::Movement => "Movement",
        }
    }

    /// What the factory policies and the scenes call it.
    pub fn name(self) -> &'static str {
        match self {
            StageMode::Off => scene::OFF,
            StageMode::Witness => policy::witness::PUSH.mode,
            StageMode::Sentence => "kept sound",
            StageMode::Talkbox => "talkbox",
            StageMode::Match => "match",
            StageMode::Voice => "voice",
            StageMode::Sing => "sing",
            StageMode::Robot => "robot",
            StageMode::Chirp => "chirp",
            StageMode::Weird => "weird",
            StageMode::Vocoder => "vocoder",
            StageMode::Movement => "movement",
        }
    }

    /// The mode [`StageMode::name`] gives `name` for.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }

    /// The policy this mode runs at `sensitivity_db`, Sing's chords as `singing` says; `None` for
    /// Off, and for a saved sentence, whose policy is the one chosen (`sentence`).
    pub fn policy(self, sensitivity_db: f32, singing: impl Into<Singing>) -> Option<Policy> {
        if self == Self::Witness { return Policy::false_witness().ok(); }
        // The factory specs are checked by ps3300-core's tests; a failure here is a bug there.
        Policy::new(policy::stage_mode(self.name(), sensitivity_db, singing)?).ok()
    }
}

/// A setting changed from Stage: the value as the person set it, until it is saved.
struct Saver<T> {
    /// What the notice calls it.
    what: &'static str,
    write: Write<T>,
    set: Option<T>,
    /// The save under way: what it saves, and its answer.
    saving: Option<(T, Receiver<Result<(), String>>)>,
}

/// Lays a value onto the settings, or says why they cannot take it.
type Write<T> = Arc<dyn Fn(&mut Settings, T) -> Result<(), String> + Send + Sync>;

impl<T: Clone + PartialEq + Send + 'static> Saver<T> {
    fn new(what: &'static str, write: fn(&mut Settings, T)) -> Self {
        Self::if_it_fits(what, move |s, v| {
            write(s, v);
            Ok(())
        })
    }

    fn if_it_fits(what: &'static str, write: impl Fn(&mut Settings, T) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self { what, write: Arc::new(write), set: None, saving: None }
    }

    /// Save what was set, on a thread of its own, once the person has let go of the control
    /// (`settled`): a drag is one save. Returns why a save failed.
    fn step(&mut self, server: Option<&Ps3300McpServer>, settled: bool) -> Option<String> {
        if let Some((sent, rx)) = &self.saving {
            let answer = match rx.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err("the save stopped before it finished".into()),
                Ok(answer) => answer,
            };
            // A refused value is not tried again; one set since is.
            if self.set.as_ref() == Some(sent) {
                self.set = None;
            }
            self.saving = None;
            if let Err(e) = answer {
                tracing::warn!("{} not saved: {e}", self.what);
                return Some(format!("{} not saved: {e}", self.what));
            }
        }
        let (Some(set), true, Some(server)) = (self.set.clone(), settled, server) else { return None };
        let engine = server.engine().clone();
        let write = self.write.clone();
        let saves = set.clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("ps3300-save-stage".into()).spawn(move || {
            let _ = tx.send(match home_of(&engine) {
                Some(home) => home.change_if(&engine, "the window", move |s| write(s, saves)).map(|_| ()),
                None => Err("this run keeps no settings".into()),
            });
        });
        match spawned {
            Ok(_) => {
                self.saving = Some((set, rx));
                None
            }
            Err(e) => {
                self.set = None;
                tracing::warn!("{} not saved: no thread to save on ({e})", self.what);
                Some(format!("{} not saved: no thread to save on ({e})", self.what))
            }
        }
    }
}

/// What Stage does with the voices kept by name.
#[derive(Debug, Clone, PartialEq)]
enum VoiceEdit {
    Keep(String, VoiceMix),
    Forget(String),
}

/// A blend under way: from the voice there was, toward the one called `to`.
#[derive(Debug, Clone, PartialEq)]
pub struct Blend {
    pub to: String,
    pub from: VoiceMix,
    pub toward: VoiceMix,
    pub pct: u8,
}

/// The sensitivity a new switch starts at (`policy::STAGE_SENSITIVITY_DB`, where its source is
/// given); replay_voice defaults to it too.
pub const START_SENSITIVITY_DB: f32 = policy::STAGE_SENSITIVITY_DB;
/// The longest a closing window waits for a run to put its fields and notes back.
const CLOSE_WAIT: Duration = Duration::from_secs(2);
/// What stands before the reason in what is said of a run that has no microphone.
pub(super) const NO_MIC: &str = ", with no microphone: ";
/// The end of what is said of a mode that a PANIC ended.
pub(super) const PANICKED: &str = " was ended by a PANIC";
/// The mode may still have switched successfully. Only the fine return was skipped.
pub(super) const RETURN_SKIPPED: &str = "Stage skipped the 10-bit return. Some values may have rounded to MIDI steps. Check fine settings before saving.";
/// How far an outside clock's tempo moves before Sing's meter is given the new one.
const CLOCK_STEADY_BPM: f64 = 0.8;

/// A mode chosen that does not run yet.
struct Wait {
    mode: StageMode,
    /// Since when nothing but the run before it, or an agent's job that is ending, holds it up.
    since: Instant,
    /// What it waited for at the last look.
    on: WaitsFor,
    /// The wait for a synth, from the first look that found none.
    synth: Option<ForSynth>,
    /// The choice follows the intentional handover from the previous owner.
    setup_panics: Option<u64>,
}

/// A run that ended for want of an input's sound, while the synth still seemed to be there.
struct Lost {
    mode: StageMode,
    at: Instant,
    panics: u64,
}

/// The switch's state between frames.
pub struct StageSwitch {
    server: Option<Ps3300McpServer>,
    /// Hosts the job the run goes on (the jobs list needs a tokio runtime to start one).
    rt: Option<tokio::runtime::Runtime>,
    /// The job of the window's run, while it has not been seen to end.
    run: Option<String>,
    /// `Engine::panic_count` as that run started.
    run_panics: u64,
    /// The engine's restore generation when this job was admitted.
    run_generation: u64,
    /// The run of the kept performance that was opened last, or of the movement a change brought since.
    /// The window ends it before a start here.
    pub(super) opened: Option<String>,
    /// Missed worker returns before this mode started.
    returns_skipped: u64,
    mode: StageMode,
    analog: Option<analog::Analog>,
    sentence: sentence::Sentence,
    // This gesture belongs to the connection on which it was selected.
    witness_origin: Option<(u64, u64)>,
    waiting: Option<Wait>,
    lost: Option<Lost>,
    drawn: drawn::Drawn,
    /// The microphone being opened, for a chosen mode or by SET UP's OPEN, until the answer is read.
    opening: Option<Receiver<Opened>>,
    /// OPEN was pressed and has no answer yet ([`Self::open_mic`]).
    asked_mic: bool,
    sensitivity_db: f32,
    echo: Saver<EchoCancel>,
    chords: Saver<SingChords>,
    pitch: Saver<SingPitch>,
    key: Saver<SingKey>,
    meter: Saver<SingMeter>,
    panels: Saver<u8>,
    sloppy: Saver<Sloppy>,
    character: Saver<String>,
    /// The characters there are, for the picker and for Chirp's policy.
    cast: Cast,
    /// Share the character loaded by the last Chirp policy. Another file can
    /// have the same name and picker details but start a new phrase.
    run_character: Option<ps3300_core::learned::Held>,
    /// Why the Chirp policy last built here plays the built-in character and not the one saved, if it
    /// does. Kept so the reason is logged when it changes, not at every sensitivity move.
    fell_back: Option<String>,
    /// Retry a control edit that discovered a character change mid-phrase. Sensitivity
    /// is outside `run_singing`, so comparing settings alone would miss its retry.
    deferred_chirp: bool,
    /// Window-only preference. Saved characters and agent policies keep their own steering.
    pub(super) chirp_chord_size: bool,
    record_mic: Saver<bool>,
    /// Whether Vocoder's words play here, and on which output.
    hear: Saver<(bool, Option<String>)>,
    loop_level: Saver<f32>,
    voice: Saver<VoiceMix>,
    voices: Saver<VoiceEdit>,
    /// The name being typed for a voice to keep, and the blend under way.
    pub voice_name: String,
    pub blend: Option<Blend>,
    /// The dialog a recording is being chosen in, and the one being read for its tone.
    picking: Option<Receiver<PathBuf>>,
    reading: Option<Receiver<Result<Tone, String>>>,
    /// What the run plays its chords by, so a change made anywhere reaches a running Sing.
    run_singing: Singing,
    /// The last of the changes the run took that the log does not have yet: a control being turned
    /// changes it every frame, and the log says where it was let go ([`Self::log_taken`]).
    taken: Option<String>,
    /// The tempo of the outside clock followed, quarter notes a minute.
    clock_bpm: Option<f64>,
    /// Why the last chosen mode did not start or stopped on its own, kept until the next choice.
    /// The notice beside PANIC fades and is cut short; on 2026-12-11 "Sing not started" read as
    /// "Sing no..." for an hour while the synth was unplugged.
    problem: Option<String>,
    /// The last microphone that did not open, until one is open.
    mic_refused: Option<MicRefused>,
    /// What the window says while the run goes on from its keys with no microphone, and whether the
    /// person has read it.
    without_mic: Option<(String, bool)>,
    /// What was last said of the panels the run plays that are switched off on the mixer.
    panels_off: Option<String>,
    /// The keys pressed on screen that the run was last told of, and those that stay silent until
    /// they are pressed again.
    on_screen: Vec<u8>,
    muted: Vec<u8>,
    push: PushHeld,
}

/// The push on screen (`ps3300_core::push`), as the switch has it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct PushHeld {
    /// The run was told of one that is not let go yet.
    down: bool,
    /// It does nothing until it is let go and pressed again.
    muted: bool,
    /// The page said how far it is since the last `poll`.
    said: bool,
}

/// A tokio runtime dropped waits without end for its blocking work, and a run is one that ends only
/// when it is stopped. On 2026-12-23 a window closed with Chirp running froze on that wait.
impl Drop for StageSwitch {
    fn drop(&mut self) {
        self.close();
    }
}

impl StageSwitch {
    /// A switch over `server`; with `None` (no server, as in snapshot tests) it stays Off and
    /// says so when used.
    pub fn new(server: Option<Ps3300McpServer>) -> Self {
        let rt = server.as_ref().and_then(|_| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("ps3300-stage")
                .enable_all()
                .build()
                .inspect_err(|e| tracing::warn!("the Stage switch has no runtime: {e}"))
                .ok()
        });
        let cast = Cast::new(server.as_ref().and_then(|s| s.characters().cloned()));
        let kept = server.as_ref();
        let sentence = sentence::Sentence::new(kept.and_then(|s| s.phrases().cloned()), kept.and_then(|s| s.expressions().cloned()));
        Self {
            server,
            rt,
            run: None,
            run_panics: 0,
            run_generation: 0,
            opened: None,
            returns_skipped: 0,
            mode: StageMode::Off,
            analog: None,
            sentence,
            witness_origin: None,
            waiting: None,
            lost: None,
            drawn: drawn::Drawn::default(),
            opening: None,
            asked_mic: false,
            sensitivity_db: START_SENSITIVITY_DB,
            echo: Saver::new("Echo cancelling", |s, v| s.echo_cancel = v),
            chords: Saver::new("Sing chords", |s, v| s.sing_chords = v),
            pitch: Saver::new("Sing pitch", |s, v| s.sing_pitch = v),
            key: Saver::new("Sing key", |s, v| s.sing_key = v),
            meter: Saver::new("Sing meter", |s, v| s.sing_meter = v),
            panels: Saver::new("Talkbox panels", |s, v| s.talkbox_panels = v),
            sloppy: Saver::new("Sloppy", |s, v| s.sloppy = v),
            character: Saver::new("Chirp's character", |s, v| s.stage_character = v),
            cast,
            run_character: None,
            fell_back: None,
            deferred_chirp: false,
            chirp_chord_size: false,
            record_mic: Saver::new("Mic track", |s, v| s.record_mic = v),
            // One save for both, or a device could be opened for the half that came first.
            hear: Saver::new("Where the words play", |s, (hear, output)| (s.hear_vocoder, s.vocoder_output) = (hear, output)),
            loop_level: Saver::new("Loop level", |s, v| s.loop_level_db = v),
            voice: Saver::new("Vocoder's voice", |s, v| s.set_voice(v)),
            voices: Saver::if_it_fits("Voice", |s, v| match v {
                VoiceEdit::Keep(name, mix) => voice_mix::save(&mut s.vocoder_voices, &name, mix),
                VoiceEdit::Forget(name) => voice_mix::forget(&mut s.vocoder_voices, &name),
            }),
            voice_name: String::new(),
            blend: None,
            picking: None,
            reading: None,
            run_singing: Singing::default(),
            taken: None,
            clock_bpm: None,
            problem: None,
            mic_refused: None,
            without_mic: None,
            panels_off: None,
            on_screen: Vec::new(),
            muted: Vec::new(),
            push: PushHeld::default(),
        }
    }

    /// The settings that run; the defaults in a run that keeps none.
    fn running(&self) -> Settings {
        self.server.as_ref().and_then(|s| home_of(s.engine())).map(|h| h.running()).unwrap_or_default()
    }

    /// Echo cancelling as the controls show it: what was just set here, or what runs.
    pub fn echo_set(&self) -> EchoCancel {
        self.echo.set.unwrap_or_else(|| self.running().echo_cancel)
    }

    pub fn set_echo(&mut self, set: EchoCancel) {
        self.echo.set = Some(set);
    }

    /// How Sing's chords move, as the control shows it: what was just set here, or what runs.
    pub fn chords_set(&self) -> SingChords {
        self.chords.set.unwrap_or_else(|| self.running().sing_chords)
    }

    /// Set how Sing's chords move; a Sing running from here takes it at the next `poll`.
    pub fn set_chords(&mut self, set: SingChords) {
        self.chords.set = Some(set);
    }

    /// The pitch Sing's chords sound at, as the control shows it: what was just set here, or what
    /// runs.
    pub fn pitch_set(&self) -> SingPitch {
        self.pitch.set.unwrap_or_else(|| self.running().sing_pitch)
    }

    /// Set the pitch Sing's chords sound at; a Sing running from here takes it at the next `poll`.
    pub fn set_pitch(&mut self, set: SingPitch) {
        self.pitch.set = Some(set);
    }

    /// The key Sing's chords are in, as the control shows it: what was just set here, or what runs.
    pub fn key_set(&self) -> SingKey {
        self.key.set.unwrap_or_else(|| self.running().sing_key)
    }

    /// Set the key Sing's chords are in; a Sing running from here takes it at the next `poll`.
    pub fn set_key(&mut self, set: SingKey) {
        self.key.set = Some(set);
    }

    /// The meter Sing accents, as the control shows it: what was just set here, or what runs.
    pub fn meter_set(&self) -> SingMeter {
        self.meter.set.unwrap_or_else(|| self.running().sing_meter)
    }

    /// Set the meter Sing accents; a Sing running from here takes it at the next `poll`.
    pub fn set_meter(&mut self, set: SingMeter) {
        self.meter.set = Some(set);
    }

    /// How many panels Talkbox plays the keys on, 1 to 3, as the control shows it: what was just
    /// set here, or what runs.
    pub fn panels_set(&self) -> u8 {
        self.panels.set.unwrap_or_else(|| self.running().talkbox_panels)
    }

    /// Set how many panels Talkbox plays the keys on; a Talkbox running from here takes it at the
    /// next `poll`.
    pub fn set_panels(&mut self, set: u8) {
        self.panels.set = Some(set.clamp(1, 3));
    }

    /// How exact the modes play, as the control shows it: what was just set here, or what runs.
    pub fn sloppy_set(&self) -> Sloppy {
        self.sloppy.set.unwrap_or_else(|| self.running().sloppy)
    }

    /// Set how exact the modes play; a mode running from here takes it at the next `poll`.
    pub fn set_sloppy(&mut self, set: Sloppy) {
        self.sloppy.set = Some(Sloppy { amount_pct: set.amount_pct.min(100), ..set });
    }

    /// The character Chirp's keys perform, by name, as it is saved: what was just set here, or
    /// what runs. It may name one whose file is gone; `characters` and `cast::gone` say so.
    pub fn character_set(&self) -> String {
        self.character.set.clone().unwrap_or_else(|| self.running().stage_character)
    }

    /// Set the character Chirp's keys perform; Chirp running from here takes it at the next
    /// `poll`, with a new phrase.
    pub fn set_character(&mut self, name: &str) {
        self.character.set = Some(name.trim().to_string());
    }

    /// The characters there are at `now`, built-in ones first, for the picker.
    pub fn characters(&mut self, now: Instant) -> Vec<Row> {
        self.cast.rows(now).to_vec()
    }

    /// A folder refresh can arrive during a phrase. Keep the pick, and
    /// distinguish the character in use from the one due on release.
    pub(super) fn pending_character(&self, name: &str, available: bool) -> Option<(String, String)> {
        if self.mode != StageMode::Chirp || self.run.is_none() || self.waiting.is_some()
            || self.run_singing.character != name || name == ps3300_core::settings::DEFAULT_STAGE_CHARACTER
            || available != self.fell_back.is_some()
        {
            return None;
        }
        let (now, next) = if available { ("Chirp", name) } else { (name, "Chirp") };
        Some((now.into(), next.into()))
    }

    /// Tests: why the Chirp policy last built here plays the built-in character and not the one saved,
    /// if it does.
    #[cfg(test)]
    pub(crate) fn fell_back(&self) -> Option<&str> {
        self.fell_back.as_deref()
    }

    /// Tests: keep learned characters in `store`, as a server's own folder does.
    #[cfg(test)]
    pub(crate) fn test_characters(&mut self, store: ps3300_core::learned::Store) {
        self.cast = Cast::new(Some(store));
    }

    fn keys_held(&self) -> bool {
        !self.keys_on_screen().is_empty()
            || self.server.as_ref().is_some_and(|s| !s.engine().status().keyboard_notes_seen.held.is_empty())
    }

    /// Change only the steering of this window's Chirp. Runner::replace keeps the
    /// performer when the loaded character is the same. Never schedule a toggle
    /// for a later job or silently load a different file during a phrase.
    pub(super) fn set_chirp_chord_size(&mut self, enabled: bool) {
        if self.chirp_chord_size == enabled || self.mode != StageMode::Chirp
            || self.waiting.is_some() || self.run.is_none()
            || !self.server.as_ref().is_some_and(|s| {
                s.engine().policy_status().is_some_and(|p| p.from_window && p.name == "chirp")
            })
        {
            return;
        }
        let old = std::mem::replace(&mut self.chirp_chord_size, enabled);
        let singing = self.run_singing.clone();
        let update = self.policy_for(StageMode::Chirp, &singing)
            .ok_or_else(|| "Release the keys before changing the Chirp gesture.".to_owned())
            .and_then(|policy| self.update_running_policy(policy));
        if let Err(why) = update {
            self.chirp_chord_size = old;
            tracing::warn!("Chirp gesture unchanged. {why}");
            self.problem = Some(why);
        } else {
            tracing::info!("Chirp gesture is {}", if enabled { "chord size" } else { "playing speed" });
        }
    }

    /// The policy `mode` runs by `singing` at the sensitivity set. Only Chirp reads a
    /// character file. If it cannot load, play the built-in one and log why once.
    fn policy_for(&mut self, mode: StageMode, singing: &Singing) -> Option<Policy> {
        if mode == StageMode::Voice && let Some(analog) = self.analog {
            return analog.policy(self.sensitivity_db).inspect_err(|e| tracing::warn!("Analog speech: {e}")).ok();
        }
        if mode != StageMode::Chirp {
            return mode.policy(self.sensitivity_db, singing.clone());
        }
        let same_pick = self.run.is_some() && singing.character == self.run_singing.character;
        if same_pick && self.deferred_chirp && self.keys_held() {
            // A sensitivity drag can call again every frame. Read once on release.
            return None;
        }
        let make_spec = |cast: Singing| {
            let mut spec = policy::stage_mode(mode.name(), self.sensitivity_db, cast)?;
            if self.chirp_chord_size {
                let character = spec.character.as_mut()?;
                character.energy_input = Some(policy::CharacterEnergy::CHORD_SIZE);
                character.hold_phrase = true;
            }
            Some(spec)
        };
        let spec = make_spec(singing.clone())?;
        let (policy, why) = match Policy::with_characters(spec, self.cast.store()) {
            Ok(policy) => (policy, None),
            Err(e) => {
                // Only look up the fallback after a failed load. A valid file is read
                // once and the character we check is the one the runner will get.
                let (played, why) = cast_for_chirp(singing.clone(), self.cast.store());
                if why.is_none() {
                    tracing::warn!("Chirp's policy not built: {e}");
                    return None;
                }
                (Policy::new(make_spec(played)?).ok()?, why)
            }
        };
        if same_pick && why.is_some() != self.fell_back.is_some() {
            // A control can see a newer file than the cached picker. Refresh the list
            // too, or the old row will ask for the reverse swap on every poll.
            self.cast = Cast::new(self.cast.store().cloned());
        }
        if same_pick && self.keys_held() && policy.performed_character() != self.run_character.as_ref() {
            self.deferred_chirp = true;
            return None;
        }
        self.run_character = policy.performed_character().cloned();
        self.deferred_chirp = false;
        if why != self.fell_back {
            match &why {
                Some(why) => tracing::warn!("Chirp's character {:?} is not played: {why}", singing.character),
                None => tracing::info!("Chirp's character {:?} plays", singing.character),
            }
            self.fell_back = why;
        }
        Some(policy)
    }

    /// Whether Record writes the microphone too, as the control shows it: what was just set here,
    /// or what is saved.
    pub fn record_mic_set(&self) -> bool {
        self.record_mic.set.unwrap_or_else(|| self.running().record_mic)
    }

    pub fn set_record_mic(&mut self, on: bool) {
        self.record_mic.set = Some(on);
    }

    /// Whether Vocoder's words play on this computer, and the output named for them, with none for the
    /// one macOS uses. As the control shows it: what was just set here, or what runs.
    pub fn words_set(&self) -> (bool, Option<String>) {
        self.hear.set.clone().unwrap_or_else(|| {
            let runs = self.running();
            (runs.hear_vocoder, runs.vocoder_output)
        })
    }

    pub fn set_words(&mut self, hear: bool, output: Option<String>) {
        self.hear.set = Some((hear, output));
    }

    /// The name or part of a name Settings has for the synth's audio input.
    pub fn synth_input_set(&self) -> Option<String> {
        self.running().synth_input.and_then(|i| i.device)
    }

    /// How loud the loop plays, as the control shows it: what was just set here, or what runs.
    pub fn loop_level_set(&self) -> f32 {
        self.loop_level.set.unwrap_or_else(|| self.running().loop_level_db)
    }

    pub fn set_loop_level(&mut self, db: f32) {
        self.loop_level.set = Some(db);
    }

    /// The voice Vocoder speaks with, as the controls show it: what was just set here, or what runs.
    pub fn voice_set(&self) -> VoiceMix {
        self.voice.set.unwrap_or_else(|| self.running().voice())
    }

    /// Set the voice Vocoder speaks with; one running from here takes it at the next `poll`.
    pub fn set_voice(&mut self, mix: VoiceMix) {
        self.voice.set = Some(mix);
    }

    /// The voices kept by name.
    pub fn voices(&self) -> Vec<SavedVoice> {
        self.running().vocoder_voices
    }

    /// Keep the voice as it stands under the name typed. Returns why the name will not do.
    pub fn keep_voice(&mut self) -> Result<(), String> {
        let name = voice_mix::name_of(&self.voice_name)?;
        self.voices.set = Some(VoiceEdit::Keep(name, self.voice_set()));
        self.voice_name.clear();
        Ok(())
    }

    /// Wait for the recording chosen in a dialog; one opened after it takes its place.
    pub fn pick_recording(&mut self, from: Option<Receiver<PathBuf>>) {
        self.picking = from;
    }

    /// Whether a recording is being read.
    pub fn reading_recording(&self) -> bool {
        self.reading.is_some()
    }

    /// Read the tone of the voice in `path`, on a thread of its own: a long file takes a moment.
    /// Its name is offered as the voice's. One chosen while another is read takes its place.
    pub fn read_recording(&mut self, path: PathBuf, ctx: &egui::Context) {
        if self.voice_name.trim().is_empty()
            && let Some(stem) = path.file_stem()
        {
            self.voice_name = stem.to_string_lossy().chars().filter(|c| !c.is_control()).take(voice_mix::MAX_NAME).collect();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_tone(&path));
            ctx.request_repaint();
        });
        self.reading = Some(rx);
    }

    /// Called every frame: starts reading a recording once it is chosen, and gives its tone, or why
    /// it has none, once it is read.
    pub fn recording_read(&mut self, ctx: &egui::Context) -> Option<Result<Tone, String>> {
        match self.picking.as_ref().map(Receiver::try_recv) {
            Some(Ok(path)) => {
                self.picking = None;
                self.read_recording(path, ctx);
            }
            // Cancelled.
            Some(Err(TryRecvError::Disconnected)) => self.picking = None,
            _ => {}
        }
        let read = match self.reading.as_ref()?.try_recv() {
            Ok(read) => read,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("the recording's reading stopped".into()),
        };
        self.reading = None;
        Some(read)
    }

    /// Drop the voice kept as `name`. Vocoder goes on speaking with it.
    pub fn forget_voice(&mut self, name: &str) {
        self.voices.set = Some(VoiceEdit::Forget(name.to_string()));
    }

    /// Save what was set here ([`Saver::step`]), and log what the run took of it, once the control is
    /// let go (`settled`). A save that fails stands as the problem.
    pub fn save_settings(&mut self, settled: bool) {
        if settled {
            self.log_taken();
        }
        let server = self.server.as_ref();
        let failed = [
            self.echo.step(server, settled),
            self.chords.step(server, settled),
            self.pitch.step(server, settled),
            self.key.step(server, settled),
            self.meter.step(server, settled),
            self.panels.step(server, settled),
            self.sloppy.step(server, settled),
            self.character.step(server, settled),
            self.record_mic.step(server, settled),
            self.hear.step(server, settled),
            self.loop_level.step(server, settled),
            self.voice.step(server, settled),
            self.voices.step(server, settled),
        ];
        if let Some(why) = failed.into_iter().flatten().next() {
            self.problem = Some(why);
        }
    }

    /// Why the last chosen mode did not start or stopped on its own, until the next choice or
    /// [`Self::dismiss`].
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// That the run plays from its keys alone for want of a microphone, and why, until one delivers
    /// or [`Self::dismiss`].
    pub fn without_mic(&self) -> Option<&str> {
        self.without_mic.as_ref().filter(|(_, read)| !read).map(|(why, _)| why.as_str())
    }

    /// The person has read the problem, and that there is no microphone.
    pub fn dismiss(&mut self) {
        if let Some(read) = self.problem.take() {
            tracing::info!("dismissed on Stage: {read}");
        }
        if let Some((_, read)) = &mut self.without_mic {
            *read = true;
        }
    }

    /// Say once which panels the running mode plays that are switched off on the mixer, and again
    /// when they are others. The run writes the log line.
    fn follow_panels_off(&mut self) -> Option<String> {
        let run = self.run.as_ref().and(self.server.as_ref()).filter(|_| self.waiting.is_none());
        let off = run.and_then(|s| s.engine().policy_status()).and_then(|p| p.panels_off);
        if off == self.panels_off {
            return None;
        }
        self.panels_off = off;
        self.panels_off.as_ref().map(|off| format!("Stage switch: {}: {off}", self.mode.label()))
    }

    /// Starting a keyboard character must respect Microphone Off. OPEN MIC can
    /// still opt in mid-phrase. Consult the in-memory setting, never disk per frame.
    fn chirp_keys_only(&self, mode: StageMode) -> bool {
        mode == StageMode::Chirp && self.home().is_some_and(|home| home.running().mic_input.is_none())
    }

    /// Follow whether the run has a microphone.
    fn follow_mic(&mut self) {
        if self.mic_refused.is_some() && self.home().is_some_and(|h| h.mic_is_live()) {
            self.mic_refused = None;
        }
        let missing = self.run.as_ref().zip(self.server.as_ref()).and_then(|(id, s)| s.window_policy_without_mic(id));
        match missing {
            None => self.without_mic = None,
            // One being opened is not missing yet.
            Some(_) if self.without_mic.is_some() || self.opening.is_some() => {}
            // The face already says MIC CLOSED. Keep genuine device failures visible.
            Some(_) if self.mic_refused.is_none() && self.chirp_keys_only(self.mode) => {}
            Some(why) => {
                let why = self.mic_refused.as_ref().map_or(why, |r| r.why.clone());
                self.without_mic = Some((format!("{} plays from the keys alone{NO_MIC}{why}", self.mode.label()), false));
            }
        }
    }

    /// Say which `keys` are pressed on screen, every frame while Stage is drawn, in PATCH too: the
    /// running mode plays them as it does the synth's own. A key that was down as the mode was
    /// chosen, or while none ran (after a PANIC too), is silent until it is pressed again. What ends
    /// a key is in `policy_tools`' module doc; the window's part is [`Self::let_go_keys`].
    pub fn press_keys(&mut self, keys: &[u8]) {
        // The one that is held as it starts is what a movement plays.
        if self.movement_starts() {
            return;
        }
        self.muted.retain(|k| keys.contains(k));
        let down: Vec<u8> = keys.iter().copied().filter(|k| !self.muted.contains(k)).collect();
        if down.is_empty() && self.on_screen.is_empty() {
            return;
        }
        self.on_screen = down;
        // A run turned off is still there while it stops, and takes no new key.
        let run = self.run.as_ref().zip(self.server.as_ref()).filter(|_| self.waiting.is_none() && self.mode != StageMode::Off);
        if !run.is_some_and(|(id, server)| server.window_policy_keys(id, &self.on_screen)) {
            self.muted.append(&mut self.on_screen);
        }
    }

    /// `keys` are down on screen since before the run could play them: they are silent until pressed
    /// again. None that the run plays is among them.
    pub fn keys_rest(&mut self, keys: &[u8]) {
        self.muted = keys.to_vec();
    }

    /// The keys pressed on screen that the run plays.
    pub fn keys_on_screen(&self) -> &[u8] {
        &self.on_screen
    }

    /// A key is still down on screen that is silent until it is pressed again.
    pub fn waits_for_a_press(&self) -> bool {
        !self.muted.is_empty()
    }

    /// Let go of every key pressed on screen: the window lost the focus, so a key's release goes to
    /// another app, or Stage closed. One still down is silent until it is pressed again.
    pub fn let_go_keys(&mut self) {
        if self.on_screen.is_empty() {
            return;
        }
        self.muted.append(&mut self.on_screen);
        if let (Some(id), Some(server)) = (&self.run, &self.server) {
            server.window_policy_keys(id, &[]);
        }
    }

    /// Say how far the person pushes the running mode, 0 to 1, every frame while they hold it
    /// (`ps3300_core::push` has each mode's word and what moves). 0 lets go, and so does a frame
    /// that says nothing: the next `poll` sees it. A push held as the mode was chosen, or while none
    /// ran (after a PANIC too), does nothing until it is let go and pressed again. What else ends it
    /// is in `policy_tools`' module doc; the window's part is [`Self::let_go_push`].
    pub fn press_push(&mut self, amount: f32) {
        self.push.said = true;
        // What is no number is no push.
        if !amount.is_finite() || amount <= 0.0 {
            self.release_push();
        } else if !self.push.muted {
            let run = self.run.as_ref().zip(self.server.as_ref()).filter(|_| self.waiting.is_none());
            self.push.down = run.is_some_and(|(id, server)| server.window_policy_push(id, amount));
            self.push.muted = !self.push.down;
        }
    }

    /// Let go of the push on screen: the window lost the focus, so its release goes to another app,
    /// or Stage closed. One still held does nothing until it is let go and pressed again.
    pub fn let_go_push(&mut self) {
        if self.push.down {
            self.release_push();
            self.push.muted = true;
        }
    }

    fn release_push(&mut self) {
        self.push.muted = false;
        if std::mem::take(&mut self.push.down)
            && let (Some(id), Some(server)) = (&self.run, &self.server)
        {
            server.window_policy_push(id, 0.0);
        }
    }

    pub fn mode(&self) -> StageMode {
        self.mode
    }

    pub fn sensitivity_db(&self) -> f32 {
        self.sensitivity_db
    }

    /// The job id of the window's run, while it runs.
    pub fn run(&self) -> Option<&str> {
        self.run.as_deref()
    }

    /// What the chosen mode waits for, as long as it does not run.
    pub fn waits_for(&self) -> Option<&WaitsFor> {
        self.waiting.as_ref().map(|w| &w.on)
    }

    /// The chosen mode, or one whose synth may be gone, has to be looked at again soon, whether or
    /// not anything is drawn.
    pub fn watches(&self) -> bool {
        self.mode != StageMode::Off || self.run.is_some() || self.lost.is_some() || self.asked_mic
    }

    /// The person chose `mode`: the window's run, if any, is asked to stop, and a new mode waits
    /// for it and starts at the next `poll`, or once a synth is connected. The caller takes control
    /// before that poll, as for any window control. The mode that waits for an agent to let go,
    /// chosen again, waits for it no more. Off chosen where the switch is off already clears what stands
    /// of the mode before: the person has seen it and wants the patch. Returns a notice for the window.
    pub fn choose(&mut self, mode: StageMode, now: Instant) -> Option<String> {
        let setup_panics = self.server.as_ref().map(|s| s.engine().panic_count());
        self.lost = None;
        if mode != StageMode::Voice {
            self.analog = None;
        }
        if mode == self.mode {
            if mode == StageMode::Off {
                self.dismiss();
            }
            if let Some(w) = self.waiting.as_mut().filter(|w| matches!(w.on, WaitsFor::Agent(_))) {
                (w.synth, w.since, w.setup_panics) = (None, now, setup_panics);
            }
            return None;
        }
        self.witness_origin = self.server.as_ref().filter(|_| mode == StageMode::Witness)
            .map(|s| (s.engine().route_generation(), s.engine().panic_count()));
        self.mode = mode;
        self.problem = None;
        // An answer that has come is older than this choice.
        if self.read_opening(now.checked_sub(Duration::from_nanos(1)).unwrap_or(now)).is_some() {
            self.asked_mic = false;
        }
        if self.waits_for().is_some_and(WaitsFor::is_long) {
            tracing::info!("the wait for the synth ended: the Stage switch moved to {}", mode.label());
        }
        self.waiting = (mode != StageMode::Off).then_some(Wait { mode, since: now, on: WaitsFor::RunBefore, synth: None, setup_panics });
        if let (Some(id), Some(server)) = (&self.run, &self.server) {
            let why = match mode {
                StageMode::Off => "the window's Stage switch turned Off".to_string(),
                _ => format!("the window's Stage switch moved to {}", mode.label()),
            };
            // A saved sentence falls silent and ends when the keys are up. Any other run stops now.
            server.rest_window_policy(id, &why);
            self.sentence.stopped.get_or_insert(now);
        }
        if mode == StageMode::Sentence {
            self.sentence.begins();
        }
        // The stop is asynchronous. A following poll can still report a skipped return.
        (mode == StageMode::Off).then(|| "Stage switch off: PATCH selected".to_string())
    }

    /// Stage was left. A mode that still waits to start is given up: nothing off Stage shows that
    /// one is to come, and it would take the synth hours later. One that runs goes on. Returns a notice
    /// for the window.
    pub fn leave(&mut self, now: Instant) -> Option<String> {
        let waiting = self.waits_for()?;
        let what = if waiting.is_long() { "the synth" } else { "setup" };
        let mode = self.mode;
        self.choose(StageMode::Off, now);
        let said = format!("{} waits no more for {what}: Stage was left", mode.label());
        tracing::info!("{said}");
        Some(said)
    }

    /// Open the microphone as a mode does, with none chosen. The answer comes from [`Self::poll`]: the
    /// input that opened, or why none did, which stands as the problem.
    pub fn open_mic(&mut self) {
        let now = Instant::now();
        // Asked for by hand, so one that was refused before is asked again.
        if self.opening.is_none()
            && let Some(done) = self.mic_ready(false, now, now)
        {
            // It is open already, or there is no thread to open it on.
            if let Err(e) = done {
                self.mic_said(Err(e));
            }
            return;
        }
        self.asked_mic = true;
    }

    /// The answer to OPEN: a notice, or a problem that stands.
    fn mic_said(&mut self, done: Result<String, String>) -> String {
        self.asked_mic = false;
        match done {
            Ok(_) => "The microphone is open".into(),
            Err(e) => {
                let said = format!("Not opened: {e}");
                tracing::warn!("Stage: {said}");
                self.problem = Some(said.clone());
                said
            }
        }
    }

    /// Only the job this window started can take a live change. All Stage
    /// controls share the same tick-boundary swap and stop check.
    fn update_running_policy(&self, policy: Policy) -> Result<(), String> {
        let (Some(id), Some(server)) = (&self.run, &self.server) else {
            return Err("Stage stopped before the control changed.".into());
        };
        server.update_window_policy(id, policy)
    }

    /// Move the sensitivity, held inside `SENSITIVITY_DB`; a running mode takes it at its next
    /// tick.
    pub fn set_sensitivity(&mut self, db: f32) -> Option<String> {
        self.sensitivity_db = db.clamp(SENSITIVITY_DB.0, SENSITIVITY_DB.1);
        if self.run.is_none() || self.server.is_none() {
            return None;
        }
        let singing = self.run_singing.clone();
        let policy = self.policy_for(self.mode, &singing)?;
        self.update_running_policy(policy).err()
    }

    /// Follow an outside clock's tempo, or none. A clock a little unsteady about one tempo is that
    /// tempo.
    pub fn follow_clock(&mut self, bpm: Option<f64>) {
        match (self.clock_bpm, bpm) {
            (Some(was), Some(now)) if (was - now).abs() < CLOCK_STEADY_BPM => {}
            _ => self.clock_bpm = bpm.map(f64::round),
        }
    }

    /// The meter Sing plays by: the one set, at the outside clock's tempo while one is followed.
    pub(super) fn meter_played(&self) -> SingMeter {
        let set = self.meter_set();
        let Some(bpm) = self.clock_bpm.filter(|_| set.on()) else { return set };
        // Under 6 the beats are eighths, and the clock counts quarters.
        let beats = if set.beats == 6 { bpm * 2.0 } else { bpm };
        SingMeter { bpm: (beats.round() as u16).clamp(SING_METER_BPM.0, SING_METER_BPM.1), ..set }
    }

    /// The Stage controls as they stand, as a scene of `patch` keeps them.
    pub fn scene(&self, name: &str, patch: HardwarePatch, note_swoop: Option<NoteSwoop>) -> Scene {
        Scene {
            name: name.into(),
            patch,
            note_swoop,
            mode: self.mode.name().into(),
            sensitivity_db: self.sensitivity_db,
            chords: self.chords_set(),
            pitch: self.pitch_set(),
            key: self.key_set(),
            meter: self.meter_set(),
            talkbox_panels: self.panels_set(),
            voice: self.voice_set(),
            sloppy: Some(self.sloppy_set()),
            character: Some(self.character_set()),
        }
    }

    /// Set the Stage controls as `scene` keeps them. Its mode is the caller's to start. Sloppy
    /// goes through the setter the SLOPPY box uses, so it is saved to the settings and a mode
    /// takes it the same way; a scene that keeps none leaves it as it stands. Chirp's character
    /// goes the same way through the CHARACTER picker's setter.
    pub fn set_controls(&mut self, scene: &Scene) {
        if let Some(sloppy) = scene.sloppy {
            self.set_sloppy(sloppy);
        }
        if let Some(character) = &scene.character {
            self.set_character(character);
        }
        self.sensitivity_db = scene.sensitivity_db;
        self.blend = None;
        self.set_chords(scene.chords);
        self.set_pitch(scene.pitch);
        self.set_key(scene.key);
        self.set_meter(scene.meter);
        self.set_panels(scene.talkbox_panels);
        self.set_voice(scene.voice);
    }

    /// What Sing plays its chords by and Talkbox its panels, as the controls show it.
    fn singing_set(&self) -> Singing {
        Singing {
            chords: self.chords_set(),
            pitch: self.pitch_set(),
            key: self.key_set(),
            meter: self.meter_played(),
            talkbox_panels: self.panels_set(),
            voice: self.voice_set(),
            sloppy: self.sloppy_set(),
            character: self.character_set(),
        }
    }

    /// Give a running Sing the chord settings, a running Talkbox its panels, a running Vocoder its
    /// voice, a running Chirp its character or any running mode how sloppy it plays, when one has
    /// changed, here, in Settings or by an agent. The run goes on: its policy is swapped at a
    /// tick boundary.
    fn follow_chords(&mut self, now: Instant) {
        if self.mode == StageMode::Off || self.waiting.is_some() || self.run.is_none() || self.server.is_none() {
            // The run ended under a control still turned: it had taken this much.
            self.log_taken();
            return;
        }
        let set = self.singing_set();
        let picked = self.mode == StageMode::Chirp && set.character != self.run_singing.character;
        // A file may disappear or be restored without a new pick. The
        // character list is cached. Only rebuild the policy on a transition.
        let changed_on_disk = self.mode == StageMode::Chirp && !picked
            && set.character != ps3300_core::settings::DEFAULT_STAGE_CHARACTER && {
                let rows = self.cast.rows(now);
                let available = super::cast::resolve(rows, &set.character).filter(|r| r.syllables.is_ok());
                self.deferred_chirp || available.is_some() == self.fell_back.is_some()
                    || available.zip(self.run_character.as_ref()).is_some_and(|(row, held)| row.name != held.character.name)
            };
        if set == self.run_singing && !changed_on_disk {
            return;
        }
        if changed_on_disk && self.keys_held() {
            // A swap starts a new phrase. Let the player finish this one.
            return;
        }
        let loosened = set.sloppy != self.run_singing.sloppy;
        let recast = changed_on_disk || picked;
        // Sing's chords, Talkbox's panels, Vocoder's voice and Chirp's character are those modes'
        // own: another mode takes only the sloppiness, and nothing when that has not moved.
        if !loosened && !recast && !matches!(self.mode, StageMode::Sing | StageMode::Talkbox | StageMode::Vocoder) {
            self.run_singing = set;
            return;
        }
        let Some(policy) = self.policy_for(self.mode, &set) else { return };
        let what = match self.mode {
            _ if loosened && set.sloppy.on => format!("Sloppy: on at {}%", set.sloppy.amount_pct),
            _ if loosened => "Sloppy: off".to_string(),
            StageMode::Chirp => format!("Chirp's character: {}", policy.spec().character.as_ref().map_or("none", |c| c.name.as_str())),
            StageMode::Talkbox => format!("Talkbox panels: {}", set.talkbox_panels),
            StageMode::Vocoder => format!("Vocoder's voice: {:?}", set.voice),
            _ => format!("Sing chords: {}, {}, {}", set.chords.label(), set.key.label(), set.meter.label()),
        };
        // Refused only when the run has just ended; the next start reads the settings itself.
        match self.update_running_policy(policy) {
            // A dial dragged moves the voice every frame; the save says where it was let go.
            Ok(()) if self.mode == StageMode::Vocoder => tracing::debug!("{what}"),
            Ok(()) => {
                tracing::debug!("{what}");
                self.taken = Some(what);
            }
            Err(e) => tracing::warn!("{what} not applied: {e}"),
        }
        self.run_singing = set;
    }

    fn log_taken(&mut self) {
        if let Some(what) = self.taken.take() {
            tracing::info!("{what}");
        }
    }

    /// The window closes: the run is asked to stop, and given [`CLOSE_WAIT`] to put its fields and
    /// notes back. No mode starts after it.
    pub fn close(&mut self) {
        let Some(rt) = self.rt.take() else { return };
        self.log_taken();
        self.waiting = None;
        self.lost = None;
        self.opening = None;
        if let (Some(id), Some(server)) = (self.run.take(), &self.server) {
            tracing::info!("the window closes with {} running: the mode stops", self.mode.label());
            server.stop_window_policy(&id, "the window closed");
            // The runtime goes only once the run's job has its result: a job cut off reads as running.
            let until = Instant::now() + CLOSE_WAIT;
            while server.window_policy_ended(&id).is_none() {
                if Instant::now() >= until {
                    tracing::warn!("the window closed before {} had put its fields back", self.mode.label());
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.mode = StageMode::Off;
        rt.shutdown_background();
    }

    /// Called every frame: notes a run that ended, and starts a chosen mode once the run before
    /// it has ended. Returns a notice for the window; a refusal or a run that stopped on its own
    /// is also logged and kept as `problem`. One ended by a PANIC is neither: somebody wanted quiet and
    /// has it, so it is news and no more.
    pub fn poll(&mut self, now: Instant) -> Option<String> {
        // The frame before said nothing of the push, so the hand is off it.
        if !std::mem::take(&mut self.push.said) {
            self.release_push();
        }
        // One notice a poll: a panel that is off waits for the next.
        let notice = self.poll_inner(now).or_else(|| self.follow_panels_off());
        if self.mode == StageMode::Off && self.analog.take().is_some() {
            self.lost = None;
        }
        self.sentence_settles();
        self.follow_mic();
        self.follow_chords(now);
        if let Some(n) = &notice {
            if n.ends_with(" running") || n.contains(" waits for ") || n.contains(PANICKED) {
                tracing::info!("{n}");
            } else if n.contains(" not started: ") || n.contains(" stopped: ") {
                tracing::warn!("{n}");
                self.problem = Some(n.clone());
            }
        }
        notice
    }

    fn poll_inner(&mut self, now: Instant) -> Option<String> {
        // Read whatever the switch is set to: the next mode goes by what was refused.
        let answer = self.read_opening(now);
        if !self.watches() {
            return None;
        }
        if let Some(done) = answer.filter(|_| self.asked_mic) {
            // A mode that waits for the microphone says so itself, by starting or by why it did not.
            if self.waits_for() != Some(&WaitsFor::Microphone) {
                return Some(self.mic_said(done));
            }
            self.asked_mic = false;
        }
        // Read the PANIC count after any stop reported for this run.
        let ended = self.run.as_ref().zip(self.server.as_ref()).and_then(|(id, s)| s.window_policy_ended(id));
        // A waiting choice can follow a reconnect. Once ready, pin the
        // connection from before the status read through loading and setup.
        let route = self.server.as_ref().map_or(0, |s| s.engine().route_generation());
        let link = self.link();
        if self.waiting.as_ref().is_some_and(|w| w.mode == StageMode::Witness)
            && (!link.connected || self.witness_origin != self.server.as_ref().map(|s| (s.engine().route_generation(), link.panics)))
        {
            return Some(self.not_started("check the connection and choose False Witness again"));
        }
        if self.analog_selected() && self.waiting.is_some() && let Err(e) = self.check_analog() {
            return Some(self.not_started(e));
        }
        if !link.connected && self.waiting.as_ref().is_some_and(|w| matches!(w.mode, StageMode::Sentence | StageMode::Movement)) {
            return Some(self.not_started("connect the PS-3300 and press Hear it again"));
        }
        // A connected synth skips ForSynth::look. Remember the generation
        // across short waits too, particularly a slow Vocoder mic open.
        if let Some(w) = &mut self.waiting
            && w.synth.is_none()
            && *w.setup_panics.get_or_insert(link.panics) != link.panics
        {
            let said = self.panicked();
            self.waiting = None;
            self.mode = StageMode::Off;
            self.lost = None;
            return Some(said);
        }
        let mut notice = None;
        // The job can finish a few worker ticks before its CC and note
        // drain. Arming a new ticket now would cancel the 10-bit return.
        let (pending, skipped) = self.server.as_ref().map_or((false, 0), |s| s.engine().policy_return());
        // Read the generation after progress. Another job may already
        // own the worker by the time we collect this job's result.
        let ours = link.connected && link.panics == self.run_panics
            && self.server.as_ref().is_some_and(|s| s.engine().policy_generation() == self.run_generation);
        if let (Some(why), Some(server)) = (ended.filter(|_| !(ours && pending)), &self.server) {
            if std::mem::take(&mut self.sentence.runs) {
                let (ended, late) = sentence_ended(server, self.run.as_deref(), self.run_generation, self.returns_skipped);
                (self.sentence.ended, self.sentence.late) = (Some(ended), late);
            }
            self.run = None;
            self.run_character = None;
            self.deferred_chirp = false;
            // Allow the guard's own confirmed PANIC, never a second one before this frame.
            let guard_panic = link.panics == self.run_panics.wrapping_add(1)
                && server.hub().last_trip().is_some_and(|trip| {
                    trip.blind.is_some() && trip.panic == ps3300_audio::guard::StopOutcome::Sent && why.ends_with(&trip.message())
                });
            // The runner may notice the route change before Stage sees a
            // disconnect. Only a missing port qualifies for this recovery.
            let disconnected = !link.connected && stage_wait::route_changed(&why);
            let recover = (stage_wait::an_input_went(&why) || disconnected) && (link.panics == self.run_panics || guard_panic);
            match &mut self.waiting {
                Some(w) if recover && w.synth.is_some() => w.synth = Some(ForSynth::new(link.panics)),
                Some(_) => {}
                None if self.mode != StageMode::Off => {
                    // The level guard's own stop says so in place of this, and stands.
                    let panicked = why.contains(STOPPED_BY);
                    let to_do = if why.ends_with(ps3300_core::performance::CALL_OPENED) { AFTER_CALL } else { "" };
                    notice = Some(if panicked { self.panicked() } else { format!("Stage switch: {} stopped: {why}{to_do}", self.mode.label()) });
                    self.lost = (recover && self.mode != StageMode::Witness).then_some(Lost { mode: self.mode, at: now, panics: link.panics });
                    self.mode = StageMode::Off;
                }
                None => {}
            }
            // Before a mode that waited can start and make the synth its own.
            self.sentence_settles();
            if notice.is_none() && ours && skipped != self.returns_skipped {
                let warning = RETURN_SKIPPED.to_string();
                self.problem = Some(warning.clone());
                tracing::warn!("{warning}");
                return Some(warning);
            }
        }
        notice = self.synth_went(&link, now).or(notice);
        let Some((mode, since)) = self.waiting.as_ref().map(|w| (w.mode, w.since)) else { return notice };
        let in_time = now.saturating_duration_since(since) < SWITCH_WAIT;
        if self.run.is_some() {
            if self.sentence_rests() {
                // Its end is the player's to give. What the start may take counts from there.
                self.wait_on(WaitsFor::Lift, now);
                return notice;
            }
            if in_time {
                return notice;
            }
            return Some(self.not_started("the run before it did not stop"));
        }
        let run_panics = link.panics;
        if let Some(said) = self.synth_ready(link, now) {
            return said.or(notice);
        }
        // A policy started elsewhere has no id in this switch. Its
        // worker can still be finishing the exact return.
        if pending {
            if in_time {
                return notice;
            }
            return Some(self.not_started("the previous policy's 10-bit return did not finish"));
        }
        // The keys are enough for every mode but Vocoder: it plays at once, and takes the microphone
        // up when it opens (`policy_tools`' `Ear::find`).
        let from_keys = self.keys_suffice(mode);
        let ready = if matches!(mode, StageMode::Witness | StageMode::Sentence | StageMode::Movement) || self.chirp_keys_only(mode) {
            Some(Ok(()))
        } else {
            self.mic_ready(from_keys, since, now)
        };
        match ready {
            _ if from_keys => {}
            // The wait for a run before it counts from when the mic is open.
            None => {
                self.wait_on(WaitsFor::Microphone, now);
                return notice;
            }
            Some(Ok(())) => {}
            Some(Err(e)) => return Some(self.not_started(&e)),
        }
        match self.start(mode, (route, run_panics)) {
            Ok(id) => {
                self.waiting = None;
                // What was said, or read, of the run before is not this one's.
                self.without_mic = None;
                self.run = Some(id);
                self.run_panics = run_panics;
                self.run_generation = self.server.as_ref().map_or(0, |s| s.engine().policy_generation());
                self.returns_skipped = skipped;
                let s = &mut self.sentence;
                (s.runs, s.stopped, s.cut, s.route) = (mode == StageMode::Sentence, None, false, route);
                Some(format!("Stage switch: {} running", mode.label()))
            }
            // A job or its final drain can win the race after the readiness check.
            Err(e) if in_time && (e.contains("is starting") || e.contains("is running") || e.contains("is still ending")) => notice,
            Err(e) => Some(self.not_started(&e)),
        }
    }

    /// The chosen mode is given up, for `why`: the switch reads Off.
    fn not_started(&mut self, why: &str) -> String {
        self.waiting = None;
        let mode = std::mem::replace(&mut self.mode, StageMode::Off);
        format!("Stage switch: {} not started: {why}", mode.label())
    }

    /// The chosen mode waits for `on`. What holds up a start for a moment is timed from here.
    fn wait_on(&mut self, on: WaitsFor, now: Instant) {
        if let Some(w) = &mut self.waiting {
            if w.on != on && on.is_long() {
                tracing::info!("{}: {}", w.mode.label(), on.says());
            }
            (w.on, w.since) = (on, now);
        }
    }

    /// The synth as the wait for one looks at it. With no server a start says so by itself.
    fn link(&self) -> Link {
        let Some(server) = &self.server else {
            return Link { connected: true, read: true, panics: 0, holder: None, away: None };
        };
        let engine = server.engine();
        let status = engine.status();
        // Only a mode that waits reads the inputs, and only Vocoder cannot start without them: any
        // other plays from the keys and takes the microphone up when it is back.
        let away = self.waiting.as_ref().filter(|w| w.synth.is_some() && w.mode == StageMode::Vocoder).and_then(|_| {
            let reads = |input: &str| input == Role::Mic.name() || input == Role::Synth.name();
            home_of(engine)?.waiting().into_iter().find(|i| reads(i.input)).map(|i| i.device)
        });
        Link {
            connected: status.connection.is_connected(),
            read: status.mode_detected,
            panics: engine.panic_count(),
            holder: engine.control_status().lease.map(|l| l.holder),
            away,
        }
    }

    /// The synth went away under the run, or a moment ago took the run with it: the mode waits for it.
    fn synth_went(&mut self, link: &Link, now: Instant) -> Option<String> {
        if self.lost.as_ref().is_some_and(|l| l.panics != link.panics || now.saturating_duration_since(l.at) >= LOST_LOOK) {
            self.lost = None;
        }
        if link.connected || self.waiting.is_some() {
            return None;
        }
        let mode = if let Some(l) = self.lost.take() {
            self.problem = None;
            l.mode
        } else {
            let (Some(id), Some(server)) = (&self.run, &self.server) else { return None };
            // A PANIC has stopped the run, or it has just ended: the next look says why.
            if self.mode == StageMode::Off || link.panics != self.run_panics || !server.stop_window_policy(id, "the synth went away") {
                return None;
            }
            self.mode
        };
        if mode == StageMode::Witness {
            self.mode = StageMode::Off;
            return Some("Stage switch: False Witness stopped: reconnect and choose it again".into());
        }
        if mode == StageMode::Sentence {
            self.mode = StageMode::Off;
            return Some(format!("Stage switch: {} stopped: the synth went away. Connect it and press Hear it again", mode.label()));
        }
        if self.analog.is_some() {
            self.mode = StageMode::Off;
            return Some("Analog speech stopped. Check the MIDI connection before starting again.".into());
        }
        if mode == StageMode::Movement {
            self.mode = StageMode::Off;
            return Some("Stage switch: Movement stopped: the synth went away. Connect it and press Hear it again".into());
        }
        self.mode = mode;
        self.waiting = Some(Wait { mode, since: now, on: WaitsFor::Synth, synth: Some(ForSynth::new(link.panics)), setup_panics: None });
        Some(format!("Stage switch: {} waits for the synth, which went away, and starts again when it is back", mode.label()))
    }

    /// Whether the chosen mode may start on the synth there is. `None` when it may; else what to say
    /// of it, if anything. A later PANIC invalidates the pending launch.
    fn synth_ready(&mut self, link: Link, now: Instant) -> Option<Option<String>> {
        let w = self.waiting.as_mut()?;
        let mut said = None;
        if w.synth.is_none() {
            if link.connected {
                return None;
            }
            w.synth = Some(ForSynth::new(link.panics));
            said = Some(format!("Stage switch: {} waits for the synth, and starts by itself when it is connected", w.mode.label()));
        }
        match w.synth.as_mut()?.look(link, now) {
            Look::Ready => None,
            Look::Waits(on) => {
                self.wait_on(on, now);
                Some(said)
            }
            Look::Panicked => {
                let said = self.panicked();
                self.waiting = None;
                self.mode = StageMode::Off;
                Some(Some(said))
            }
        }
    }

    /// What is said of the mode a PANIC ended, running or waiting.
    fn panicked(&self) -> String {
        format!("Stage switch: {}{PANICKED}", self.mode.label())
    }

    /// Stop now: end a sentence that waits for the keys under them, with its patch put back as far as
    /// a held key lets it.
    pub fn cut_sentence(&mut self) {
        if self.sentence.runs && !std::mem::replace(&mut self.sentence.cut, true)
            && let (Some(id), Some(server)) = (&self.run, &self.server)
        {
            server.stop_window_policy(id, "Stop now was pressed with a key down");
        }
    }

    /// Move the sentence that runs. False when its run has ended.
    fn move_running_sentence(&self, by: PhraseMove) -> bool {
        let (Some(id), Some(server)) = (&self.run, &self.server) else { return false };
        server.move_window_phrase(id, by).inspect_err(|why| tracing::warn!("the sentence was not moved: {why}")).is_ok()
    }

    /// Move the movement beside it. False when the run has ended.
    fn move_running_movement(&self, by: GestureMove) -> bool {
        let (Some(id), Some(server)) = (&self.run, &self.server) else { return false };
        server.move_window_gesture(id, by).inspect_err(|why| tracing::warn!("the movement was not moved: {why}")).is_ok()
    }

    /// Whether a job runs that a start here would not end. It ends the kept performance that is open. A
    /// job that is ending is waited for.
    fn anothers_job(&self) -> bool {
        let Some(server) = self.server.as_ref().filter(|_| self.run.is_none()) else { return false };
        let opened_plays = self.opened.as_deref().is_some_and(|run| server.window_policy_ended(run).is_none());
        !opened_plays && server.active_job_summary().is_some_and(|(_, _, ending)| !ending)
    }

    /// Whether `mode` plays from the keys with no microphone.
    fn keys_suffice(&mut self, mode: StageMode) -> bool {
        if matches!(mode, StageMode::Sentence | StageMode::Movement) {
            return true;
        }
        let singing = self.singing_set();
        self.policy_for(mode, &singing).is_some_and(|p| p.keys_suffice())
    }

    fn home(&self) -> Option<Arc<SettingsHome>> {
        home_of(self.server.as_ref()?.engine())
    }

    /// Read what came of opening the microphone, once it has, and give it.
    fn read_opening(&mut self, now: Instant) -> Option<Result<String, String>> {
        let (done, named) = match self.opening.as_ref()?.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => (Err("opening the microphone stopped before it finished".into()), None),
        };
        self.opening = None;
        self.mic_refused = done.as_ref().err().map(|why| MicRefused { why: why.clone(), named, at: now });
        Some(done)
    }

    /// Whether a mode chosen at `since` can read the voice now. With no mic open, one is opened on a
    /// thread of its own, since a device can take seconds and the window keeps drawing; `None` until
    /// it is done. For a mode that plays `from_keys`, a microphone that did not open is asked for
    /// again only once Settings names another: the settings home goes on trying it
    /// (`settings_tools::inputs`). One that needs the voice asks each time it is chosen. Without
    /// saved settings there is no mic to open, and the start says what is missing.
    fn mic_ready(&mut self, from_keys: bool, since: Instant, now: Instant) -> Option<Result<(), String>> {
        if self.opening.is_some() {
            return None;
        }
        let Some(home) = self.home().filter(|h| !h.mic_is_live()) else { return Some(Ok(())) };
        if let Some(r) = &self.mic_refused
            && (r.at >= since || from_keys && r.named == home.saved().mic_input)
        {
            return Some(Err(r.why.clone()));
        }
        let engine = self.server.as_ref()?.engine().clone();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("ps3300-open-mic".into()).spawn(move || {
            let done = home.open_mic(&engine);
            let _ = tx.send((done, home.saved().mic_input));
        });
        match spawned {
            Ok(_) => {
                self.opening = Some(rx);
                None
            }
            Err(e) => {
                let why = format!("no thread to open the microphone on ({e})");
                self.mic_refused = Some(MicRefused { why: why.clone(), named: None, at: now });
                Some(Err(why))
            }
        }
    }

    /// Whether the microphone is being opened for a chosen mode, which may run already, or for OPEN.
    pub fn opening_mic(&self) -> bool {
        self.opening.is_some() && (self.mode != StageMode::Off || self.asked_mic)
    }

    fn start(&mut self, mode: StageMode, origin: (u64, u64)) -> Result<String, String> {
        if self.analog_selected() {
            self.check_analog()?;
        }
        self.run_singing = self.singing_set();
        #[cfg(test)]
        waits::at_launch();
        let (Some(server), Some(rt)) = (&self.server, &self.rt) else {
            return Err("the window has no MCP server to run it".into());
        };
        if mode == StageMode::Witness {
            let (route, panics) = self.witness_origin.ok_or("choose False Witness again")?;
            let _enter = rt.enter();
            return server.start_window_witness(route, panics);
        }
        let singing = self.run_singing.clone();
        let policy = if mode == StageMode::Sentence {
            // The page asked this too, but Call or the synth input can have changed since.
            self.sentence_ready(false).map_err(|no| no.why)?;
            self.sentence.policy(true)?
        } else if mode == StageMode::Movement {
            self.movement_ready()?;
            self.drawn_policy()?.clone()
        } else {
            self.policy_for(mode, &singing).ok_or("no policy for this mode")?
        };
        let (Some(server), Some(rt)) = (&self.server, &self.rt) else {
            return Err("the window has no MCP server to run it".into());
        };
        let _enter = rt.enter();
        server.start_stage_policy(policy, origin, self.analog_selected())
    }
}

/// The sentence's run `id` as it ended: what tells whether the player's sound came back, and what it said
/// last and how late that was.
fn sentence_ended(server: &Ps3300McpServer, id: Option<&str>, generation: u64, skipped: u64) -> (sentence::Ended, Option<(String, SayTiming)>) {
    let job = id.and_then(|id| server.job_json(id)).unwrap_or_default();
    let answer = &job["result"]["content"];
    let restored = &answer["restored"];
    let kept = restored["kept"].as_array().is_some_and(|k| !k.is_empty());
    let said = answer["phrase"]["name"].as_str().map(str::to_owned);
    let late = said.zip(SayTiming::deserialize(&answer["timing"]["last"]).ok());
    (sentence::Ended { generation, skipped, put_back: restored.is_object(), kept }, late)
}

#[cfg(test)]
mod waits;

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_audio::{AudioHub, HubInput, Role, fixtures, wav};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::settings::{SingScale, Tonic};
    use ps3300_midi::{Engine, EngineConfig, FakeSynth};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A server on a fake synth, with a mic playing the golden "ah" until `stop` is set.
    fn rig(tag: &str) -> (Ps3300McpServer, FakeSynth, Arc<AtomicBool>, std::path::PathBuf) {
        let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        rig_on(tag, x, sr)
    }

    /// `rig` with the mic looping `x` at `sr`.
    fn rig_on(tag: &str, x: Vec<f32>, sr: u32) -> (Ps3300McpServer, FakeSynth, Arc<AtomicBool>, std::path::PathBuf) {
        rig_in(tag, x, sr, Arc::new(AudioHub::new()))
    }

    pub(super) fn rig_in(tag: &str, x: Vec<f32>, sr: u32, hub: Arc<AudioHub>) -> (Ps3300McpServer, FakeSynth, Arc<AtomicBool>, std::path::PathBuf) {
        rig_with_synth(tag, x, sr, hub, FakeSynth::new())
    }

    fn rig_with_synth(tag: &str, x: Vec<f32>, sr: u32, hub: Arc<AudioHub>, fake: FakeSynth) -> (Ps3300McpServer, FakeSynth, Arc<AtomicBool>, std::path::PathBuf) {
        let dir = ps3300_core::test_dir::fresh(&format!("stage-switch-{tag}"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let (input, mut w) = HubInput::synthetic("Test Mic", 0, sr);
        w.push(&x[..160]);
        hub.insert(Role::Mic, input);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 160usize;
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(sr)) as usize + 160;
                while pushed < due {
                    let i = pushed % x.len();
                    let n = 160.min(x.len() - i);
                    w.push(&x[i..i + n]);
                    pushed += n;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let server = Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.join("presets")), hub);
        let until = Instant::now() + Duration::from_secs(3);
        while !server.engine().status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        (server, fake, stop, dir)
    }

    /// Poll the switch until `done` holds or 3 s pass.
    pub(super) fn poll_until(sw: &mut StageSwitch, mut done: impl FnMut(&StageSwitch) -> bool) -> Vec<String> {
        let mut notices = Vec::new();
        let until = Instant::now() + Duration::from_secs(3);
        while !done(sw) && Instant::now() < until {
            notices.extend(sw.poll(Instant::now()));
            std::thread::sleep(Duration::from_millis(10));
        }
        notices
    }

    /// Talkbox picked with no microphone set: the switch opens one by itself and the mode runs,
    /// with nothing to set first.
    #[test]
    fn a_mode_opens_the_mic_it_needs() {
        check_mic_start(StageMode::Talkbox);
    }

    /// The keyboard exercise starts with Microphone Off. Starting Chirp must not
    /// silently choose and save the computer's microphone for this or the next launch.
    #[test]
    fn chirp_leaves_the_mic_off_until_open_mic() {
        check_mic_start(StageMode::Chirp);
    }

    fn check_mic_start(mode: StageMode) {
        use ps3300_core::settings::{self, Flags};
        use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};
        let dir = ps3300_core::test_dir::fresh(&format!("stage-switch-opens-mic-{}", mode.label()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let writers = Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = writers.clone();
        let presets = dir.join("presets");
        let reach = Reach {
            hub: hub.clone(),
            open: Arc::new(move |hint: Option<&str>, channel: u16| {
                let (input, mut w) = HubInput::synthetic(hint.unwrap_or("Default Input"), channel, 48_000);
                w.push(&[0.0; 480]);
                kept.lock().unwrap().push(w);
                Ok(input)
            }),
            list: Arc::new(|| {
                ["microAUDIO 722", "Laptop Mic"].map(|n| ps3300_audio::hub::InputDevice { name: n.into(), channels: 1 }).to_vec()
            }),
            presets: Arc::new(move |_| presets.clone()),
        };
        let home = SettingsHome::load(dir.join(settings::FILE_NAME), &Flags::default(), reach);
        attach(&engine, home.clone());
        let server = Ps3300McpServer::with_hub(None, engine.clone(), home.library(), hub.clone());
        let until = Instant::now() + Duration::from_secs(3);
        while !engine.status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut sw = StageSwitch::new(Some(server.new_session()));
        assert!(!home.mic_is_live());
        sw.choose(mode, Instant::now());
        let mut heard = false;
        let notices = poll_until(&mut sw, |sw| {
            heard |= sw.run().is_some();
            heard || sw.problem().is_some()
        });
        assert_eq!(notices.first(), Some(&format!("Stage switch: {} running", mode.label())), "{notices:?}");
        if mode == StageMode::Chirp {
            assert!(heard && !sw.opening_mic(), "choosing a keyboard character requested a microphone");
            sw.poll(Instant::now());
            assert!(home.saved().mic_input.is_none() && writers.lock().unwrap().is_empty());
            assert!(sw.without_mic().is_none(), "a deliberately closed mic is not an input failure");
            sw.open_mic();
            poll_until(&mut sw, |sw| home.mic_is_live() && !sw.opening_mic());
            assert_eq!(hub.input(Role::Mic).map(|i| i.device.clone()).as_deref(), Some("Laptop Mic"));
            assert!(sw.run().is_some() && home.saved().mic_input.is_some());
            sw.choose(StageMode::Off, Instant::now());
            engine.shutdown();
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        // It plays from the keys at once, and the mic opens beside it.
        poll_until(&mut sw, |sw| home.mic_is_live() && !sw.opening_mic());
        assert_eq!(hub.input(Role::Mic).map(|i| i.device.clone()).as_deref(), Some("Laptop Mic"));
        // Echo cancelling set in Stage: shown at once, held while the pointer is down, then saved
        // and running. Seen failing with `settled` ignored: it was saved mid-drag.
        let set = EchoCancel { preset: settings::EchoPreset::Custom, amount_pct: 70, ..EchoCancel::default() };
        sw.set_echo(set);
        sw.save_settings(false);
        assert!(sw.echo_set() == set && sw.echo.saving.is_none(), "not while it is being dragged");
        let until = Instant::now() + Duration::from_secs(3);
        while (sw.echo.set.is_some() || sw.echo.saving.is_some()) && Instant::now() < until {
            sw.save_settings(true);
            std::thread::sleep(Duration::from_millis(10));
        }
        // Sing's chords are saved the same way.
        sw.set_chords(SingChords::Quick);
        let until = Instant::now() + Duration::from_secs(3);
        while (sw.chords.set.is_some() || sw.chords.saving.is_some()) && Instant::now() < until {
            sw.save_settings(true);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(sw.chords_set(), SingChords::Quick);
        // A voice is kept as it stands, stays the one spoken with when forgotten, and a built-in's
        // name is refused before anything is saved.
        let settle = |sw: &mut StageSwitch| {
            let until = Instant::now() + Duration::from_secs(3);
            while (sw.voice.set.is_some() || sw.voices.set.is_some() || sw.voices.saving.is_some()) && Instant::now() < until {
                sw.save_settings(true);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let mix = VoiceMix { size: -30, machine: 60, ..Default::default() };
        sw.set_voice(mix);
        sw.voice_name = "giant".into();
        assert!(sw.keep_voice().unwrap_err().contains("built-in"));
        sw.voice_name = "Bright".into();
        sw.keep_voice().unwrap();
        settle(&mut sw);
        assert_eq!((sw.voices(), sw.voice_set()), (vec![SavedVoice { name: "Bright".into(), mix }], mix), "{:?}", sw.problem());
        sw.forget_voice("Bright");
        settle(&mut sw);
        assert_eq!((sw.voices(), sw.voice_set()), (Vec::new(), mix), "{:?}", sw.problem());
        assert_eq!(settings::load(&dir.join(settings::FILE_NAME)).unwrap().settings.sing_chords, SingChords::Quick, "{:?}", sw.problem());
        assert_eq!(home_of(&engine).unwrap().running().echo_cancel, set, "{:?}", sw.problem());
        assert_eq!(settings::load(&dir.join(settings::FILE_NAME)).unwrap().settings.echo_cancel, set);
        sw.choose(StageMode::Off, Instant::now());
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no microphone to open, Talkbox runs from its keys and the switch says why it has none,
    /// until one delivers or the person has read it; Vocoder does not start. Seen failing with the
    /// refusal kept for every mode: "Talkbox not started: macOS refused it"; and with the words read of
    /// the run before kept for the next, which then said nothing.
    #[test]
    fn a_mode_whose_keys_suffice_starts_when_no_microphone_opens() {
        use ps3300_core::settings::{self, Flags};
        use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};
        let dir = std::env::temp_dir().join(format!("ps3300-stage-switch-no-mic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let presets = dir.join("presets");
        let reach = Reach {
            hub: hub.clone(),
            open: Arc::new(|_: Option<&str>, _: u16| Err("macOS refused it".into())),
            list: Arc::new(|| vec![ps3300_audio::hub::InputDevice { name: "Laptop Mic".into(), channels: 1 }]),
            presets: Arc::new(move |_| presets.clone()),
        };
        let home = SettingsHome::load(dir.join(settings::FILE_NAME), &Flags::default(), reach);
        attach(&engine, home.clone());
        let server = Ps3300McpServer::with_hub(None, engine.clone(), home.library(), hub.clone());
        let until = Instant::now() + Duration::from_secs(3);
        while !engine.status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.choose(StageMode::Talkbox, Instant::now());
        let notices = poll_until(&mut sw, |sw| sw.without_mic().is_some() || sw.problem().is_some());
        assert_eq!(notices, ["Stage switch: Talkbox running"], "{:?}", sw.problem());
        let said = sw.without_mic().unwrap_or_default().to_string();
        assert!(said.starts_with("Talkbox plays from the keys alone, with no microphone: ") && said.contains("macOS refused it"), "{said}");
        assert_eq!(sw.problem(), None, "nothing was refused");
        sw.dismiss();
        sw.poll(Instant::now());
        assert_eq!(sw.without_mic(), None, "read once");

        sw.choose(StageMode::Match, Instant::now());
        poll_until(&mut sw, |sw| sw.without_mic().is_some());
        assert!(sw.without_mic().is_some_and(|w| w.starts_with("Match plays")), "another mode says it again: {:?}", sw.without_mic());
        let (input, mut w) = HubInput::synthetic("Laptop Mic", 0, 16_000);
        w.push(&[0.0; 160]);
        hub.insert(Role::Mic, input);
        let mut heard = false;
        poll_until(&mut sw, |sw| {
            w.push(&[0.0; 160]);
            heard |= sw.without_mic().is_none();
            heard
        });
        assert!(heard && sw.run().is_some(), "the microphone that delivers is taken up");

        drop(w);
        hub.close(Role::Mic);
        sw.choose(StageMode::Vocoder, Instant::now());
        poll_until(&mut sw, |sw| sw.problem().is_some());
        let why = sw.problem().unwrap_or_default();
        assert!(why.starts_with("Stage switch: Vocoder not started: ") && why.contains("macOS refused it"), "{why}");
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A microphone that answers only after 3 s holds up no mode the keys can play: each runs before
    /// the answer, and one that was refused is not asked for again by the next mode until Settings
    /// names another. Vocoder waits for its answer and asks each time. Seen failing with the start
    /// waiting for the microphone (Talkbox ran only after the answer) and with the refusal forgotten
    /// at the next mode (asked for twice).
    #[test]
    fn a_slow_microphone_holds_up_no_mode_the_keys_can_play() {
        use ps3300_core::settings::{self, Flags};
        use ps3300_mcp::settings_tools::{Reach, attach};
        const SLOW: Duration = Duration::from_secs(3);
        let dir = std::env::temp_dir().join(format!("ps3300-stage-switch-slow-mic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let presets = dir.join("presets");
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let answered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counts = (asked.clone(), answered.clone());
        let reach = Reach {
            hub: hub.clone(),
            open: Arc::new(move |_: Option<&str>, _: u16| {
                counts.0.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(SLOW);
                counts.1.fetch_add(1, Ordering::SeqCst);
                Err("it delivered no audio".into())
            }),
            list: Arc::new(|| ["Laptop Mic", "Desk Mic"].map(|n| ps3300_audio::hub::InputDevice { name: n.into(), channels: 1 }).to_vec()),
            presets: Arc::new(move |_| presets.clone()),
        };
        let home = SettingsHome::load(dir.join(settings::FILE_NAME), &Flags::default(), reach);
        attach(&engine, home.clone());
        let server = Ps3300McpServer::with_hub(None, engine.clone(), home.library(), hub.clone());
        let until = Instant::now() + Duration::from_secs(3);
        while !engine.status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut sw = StageSwitch::new(Some(server.new_session()));
        let polled = |sw: &mut StageSwitch, what: &str, done: &dyn Fn(&StageSwitch) -> bool| {
            let until = Instant::now() + 5 * SLOW;
            while !done(sw) {
                assert!(Instant::now() < until, "{what}: {:?}", sw.problem());
                sw.poll(Instant::now());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let runs = |mode: StageMode| move |sw: &StageSwitch| sw.waiting.is_none() && sw.mode() == mode && sw.run().is_some();
        for mode in [StageMode::Talkbox, StageMode::Match] {
            sw.choose(mode, Instant::now());
            polled(&mut sw, mode.label(), &runs(mode));
            assert_eq!(answered.load(Ordering::SeqCst), 0, "{} ran only after the microphone's answer", mode.label());
            assert!(sw.opening_mic() && sw.without_mic().is_none(), "one being opened is not missing: {:?}", sw.without_mic());
        }
        polled(&mut sw, "the refusal is told", &|sw| sw.without_mic().is_some());
        assert!(sw.without_mic().is_some_and(|w| w.contains("it delivered no audio")), "{:?}", sw.without_mic());
        sw.choose(StageMode::Chirp, Instant::now());
        polled(&mut sw, "Chirp", &|sw| runs(StageMode::Chirp)(sw) && sw.without_mic().is_some());
        assert!(sw.without_mic().is_some_and(|w| w.contains("it delivered no audio")), "{:?}", sw.without_mic());
        assert_eq!(asked.load(Ordering::SeqCst), 1, "a refused microphone was asked for again");

        sw.choose(StageMode::Vocoder, Instant::now());
        polled(&mut sw, "Vocoder is refused", &|sw| sw.problem().is_some());
        assert_eq!((asked.load(Ordering::SeqCst), answered.load(Ordering::SeqCst)), (2, 2), "Vocoder asks again, and waits");
        assert!(sw.problem().is_some_and(|p| p.starts_with("Stage switch: Vocoder not started: ")), "{:?}", sw.problem());

        // Another microphone picked: the pick itself asks for it, and so does the next mode, once.
        let _ = home.change(&engine, "a test", |s| s.mic_input = Some(AudioInput { device: Some("Desk Mic".into()), channel: 1 }));
        let before = asked.load(Ordering::SeqCst);
        for mode in [StageMode::Weird, StageMode::Robot] {
            sw.choose(mode, Instant::now());
            polled(&mut sw, mode.label(), &|sw| runs(mode)(sw) && !sw.opening_mic());
        }
        assert_eq!(asked.load(Ordering::SeqCst), before + 1, "a microphone picked since is asked for once");
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The keys pressed on screen reach the run and end with what ends them, while one sounds, on a
    /// synth in either MIDI mode: another mode chosen, a PANIC, and the window letting go. A key held
    /// through any of them stays silent until it is pressed again. Seen failing with `muted` not
    /// filled in `press_keys`: Robot, chosen with 60 down, struck it by itself; and in `let_go_keys`: 60
    /// was struck again at the next frame.
    #[test]
    fn keys_pressed_on_screen_play_the_run_and_end_with_it() {
        for (tag, multi_channel, channel) in [("screen-keys", true, 0u8), ("screen-keys-single", false, 5)] {
            let fake = FakeSynth::new();
            let layout = ps3300_midi::WireLayout { global_channel: 5, multi_channel };
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), layout, ..Default::default() });
            let dir = ps3300_core::test_dir::fresh(&format!("stage-switch-{tag}"));
            let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.clone()), Arc::new(AudioHub::new()));
            let until = Instant::now() + Duration::from_secs(3);
            while !engine.status().connection.is_connected() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            let mut sw = StageSwitch::new(Some(server.new_session()));
            // How often 60 was struck and let go on LEFT's channel so far.
            let sent = |on: bool| {
                let is = |m: &[u8]| m.len() == 3 && m[0] == (if on { 0x90 } else { 0x80 }) | channel && m[1] == 60;
                fake.received().iter().filter(|m| is(m)).count()
            };
            let frames = |sw: &mut StageSwitch, keys: &[u8], done: &dyn Fn(&StageSwitch) -> bool, what: &str| {
                let until = Instant::now() + Duration::from_secs(5);
                while !done(sw) {
                    assert!(Instant::now() < until, "{tag}: {what}: struck {}, let go {}, {:?}", sent(true), sent(false), sw.problem());
                    sw.poll(Instant::now());
                    sw.press_keys(keys);
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            sw.choose(StageMode::Match, Instant::now());
            frames(&mut sw, &[], &|sw| sw.run().is_some(), "Match starts");
            let mut struck = 0;
            // Pressed, it sounds; `ends` ends it; still down, it is not struck again.
            for end in ["another mode", "PANIC", "the window lets go"] {
                frames(&mut sw, &[60], &|_| sent(true) > struck, "60 sounds");
                assert_eq!(sent(false), struck, "{tag}: {end}: 60 still sounds");
                struck += 1;
                match end {
                    "another mode" => drop(sw.choose(StageMode::Robot, Instant::now())),
                    "PANIC" => drop(engine.panic_confirmed(Duration::from_secs(2)).unwrap()),
                    _ => sw.let_go_keys(),
                }
                frames(&mut sw, &[60], &|_| sent(false) == struck, end);
                match end {
                    "another mode" => frames(&mut sw, &[60], &|sw| sw.run().is_some(), "Robot starts"),
                    "PANIC" => {
                        frames(&mut sw, &[60], &|sw| sw.mode() == StageMode::Off, "the PANIC ends the mode");
                        sw.choose(StageMode::Robot, Instant::now());
                        frames(&mut sw, &[60], &|sw| sw.run().is_some(), "Robot starts again");
                    }
                    _ => {}
                }
                let quiet = Instant::now() + Duration::from_millis(300);
                frames(&mut sw, &[60], &|_| Instant::now() >= quiet, "300 ms pass");
                assert_eq!(sent(true), struck, "{tag}: {end}: 60 was struck again though nobody pressed it");
                frames(&mut sw, &[], &|sw| sw.muted.is_empty(), "60 is up");
            }
            sw.choose(StageMode::Off, Instant::now());
            frames(&mut sw, &[], &|sw| sw.run().is_none(), "Off");
            engine.shutdown();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A push on screen moves the running mode and ends with what ends it: 0, a frame that says
    /// nothing of it, another mode, a PANIC and the window letting go. Held through any of the last
    /// three it does nothing until it is let go and pressed again. Seen failing with `poll` letting
    /// go of nothing ("a silent frame"), and with `muted` never set in `press_push`: Robot, chosen
    /// under a held push, started pushed.
    #[test]
    fn a_push_on_screen_moves_the_run_and_ends_with_it() {
        use ps3300_core::cc::panel;
        use ps3300_core::hardware::CcTarget;
        let (server, _fake, stop, dir) = rig("push");
        let engine = server.engine().clone();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        // Frames that say `push`, or nothing of it.
        let frames = |sw: &mut StageSwitch, push: Option<f32>, done: &dyn Fn(&StageSwitch) -> bool, what: &str| {
            let until = Instant::now() + Duration::from_secs(5);
            while !done(sw) {
                assert!(Instant::now() < until, "{what}: {:?}", sw.problem());
                sw.poll(Instant::now());
                if let Some(push) = push {
                    sw.press_push(push);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let int = || engine.live_patch().get(CcTarget::Panel(0), panel::RESO_INT);
        // Robot's AMP MOD on CENTER: 0.5 on its own, whole under a full push.
        let amp = || engine.live_patch().get(CcTarget::Panel(1), panel::AMP_MOD);
        let wait = |sw: &mut StageSwitch, push| {
            let quiet = Instant::now() + Duration::from_millis(400);
            frames(sw, push, &|_| Instant::now() >= quiet, "400 ms pass");
        };
        for end in ["0", "a silent frame", "the window lets go", "another mode", "PANIC"] {
            sw.choose(StageMode::Talkbox, Instant::now());
            frames(&mut sw, None, &|sw| sw.run().is_some() && sw.waiting.is_none(), "Talkbox starts");
            wait(&mut sw, None);
            let rest = int();
            assert_ne!(rest, 127);
            frames(&mut sw, Some(1.0), &|_| int() == 127, end);
            match end {
                "0" => frames(&mut sw, Some(0.0), &|_| int() == rest, "0 lets go"),
                "a silent frame" => {
                    let gone = Instant::now();
                    frames(&mut sw, None, &|_| int() == rest, "a silent frame lets go");
                    assert!(gone.elapsed() < Duration::from_millis(1_200), "let go, and not run out");
                }
                "the window lets go" => {
                    sw.let_go_push();
                    frames(&mut sw, Some(1.0), &|_| int() == rest, "the window lets go");
                }
                "another mode" => drop(sw.choose(StageMode::Robot, Instant::now())),
                _ => {
                    engine.panic_confirmed(Duration::from_secs(2)).unwrap();
                    // A requested PANIC is a one-shot notice on this Stage.
                    let expected = sw.panicked();
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        assert!(Instant::now() < deadline, "missing {expected}");
                        let notice = sw.poll(Instant::now());
                        sw.press_push(1.0);
                        if notice.as_ref() == Some(&expected) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    assert_eq!(sw.mode(), StageMode::Off);
                    assert!(sw.run().is_none() && sw.problem().is_none());
                    sw.choose(StageMode::Off, Instant::now());
                    sw.choose(StageMode::Robot, Instant::now());
                }
            }
            if ["another mode", "PANIC"].contains(&end) {
                frames(&mut sw, Some(1.0), &|sw| sw.run().is_some() && sw.waiting.is_none(), "Robot starts");
                wait(&mut sw, Some(1.0));
                assert!(amp() < 100, "{end}: Robot starts pushed though nobody pressed it: AMP MOD {}", amp());
                frames(&mut sw, Some(0.0), &|sw| !sw.push.muted, "the hand is off");
                frames(&mut sw, Some(1.0), &|_| amp() == 127, "pressed again it pushes Robot");
            } else if end == "the window lets go" {
                wait(&mut sw, Some(1.0));
                assert_eq!(int(), rest, "still held, it does nothing");
            }
            // What is no number is no push.
            wait(&mut sw, Some(f32::NAN));
            sw.choose(StageMode::Off, Instant::now());
            frames(&mut sw, None, &|sw| sw.run().is_none(), "Off");
        }
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Quick, then corrected pitch, then a key, then a meter, chosen while Sing runs, each reach
    /// that run once. Seen failing with `follow_chords` taken out of `poll`: no update; and with
    /// any one of the pitch, the key and the meter left out of `singing_set`: one short.
    #[test]
    fn a_running_sing_takes_the_chord_setting() {
        let (server, fake, stop, dir) = rig("chords");
        let engine = server.engine().clone();
        // Sing sets its pots by dump, so it needs the edit buffer read first.
        fake.set_edit_buffer(ps3300_midi::fake_synth::filled_image(7, "Sing Test"));
        engine.request_current_dump();
        let until = Instant::now() + Duration::from_secs(3);
        while engine.pots_on_synth(2).is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.choose(StageMode::Sing, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "sing"));
        let id = sw.run().unwrap().to_string();
        std::thread::sleep(Duration::from_millis(400));
        sw.set_chords(SingChords::Quick);
        for k in 0..80 {
            if k == 20 {
                sw.set_pitch(SingPitch::Corrected);
            }
            if k == 40 {
                sw.set_key(SingKey { tonic: Tonic::A, scale: SingScale::Minor });
            }
            if k == 60 {
                sw.set_meter(SingMeter { beats: 3, bpm: 120 });
            }
            sw.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        let job = server.job_json(&id).unwrap();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let report = &job["result"]["content"];
        assert_eq!(report["updates"], 4, "{report:#}");
        assert_eq!(report["sung"]["meter"]["beats"], 3, "{report:#}");
        assert_eq!(report["sung"]["notes_started"], 1, "the note sounding carries on: {report:#}");
    }

    /// TEMPO turned under a running Sing reaches the run at each step and the log once, where it was
    /// let go, or as the run ends under it. Seen failing with each step logged as it was: 20 lines;
    /// with `save_settings` not logging: none; and with the end not logging: one short.
    #[test]
    fn a_control_turned_is_logged_where_it_is_let_go() {
        use super::super::safety_tests::LogLines;
        let (server, fake, stop, dir) = rig("tempo-log");
        let engine = server.engine().clone();
        fake.set_edit_buffer(ps3300_midi::fake_synth::filled_image(7, "Sing Test"));
        engine.request_current_dump();
        assert!(poll_until(&mut StageSwitch::new(None), |_| engine.pots_on_synth(2).is_some()).is_empty());
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.choose(StageMode::Sing, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "sing"));
        assert!(sw.run().is_some(), "{:?}", sw.problem());
        let (log, _guard) = LogLines::capture_from(tracing::Level::INFO);
        let lines = || log.lines().into_iter().filter(|l| l.starts_with("Sing chords: ")).collect::<Vec<_>>();
        let turn = |sw: &mut StageSwitch, to: std::ops::Range<u16>| {
            for bpm in to {
                sw.set_meter(SingMeter { beats: 3, bpm });
                sw.poll(Instant::now());
                assert_eq!(sw.run_singing.meter.bpm, bpm, "the run takes each step");
                sw.save_settings(false);
            }
        };
        turn(&mut sw, 100..120);
        assert_eq!(lines(), Vec::<String>::new(), "it is still turned");
        sw.save_settings(true);
        sw.save_settings(true);
        let said = lines();
        assert!(said.len() == 1 && said[0].contains("119"), "{said:?}");
        turn(&mut sw, 120..130);
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        let said = lines();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        assert!(said.len() == 2 && said[1].contains("129"), "{said:?}");
    }

    #[test]
    fn chirp_chord_size_keeps_the_phrase_and_handles_a_missing_character() {
        use ps3300_core::policy::{PolicyInputs, Runner, TICK_HZ};
        let mut sw = StageSwitch::new(None);
        let mut singing = Singing {
            character: "Bright".to_string(),
            ..Default::default()
        };
        let mut live = HardwarePatch::default();
        let keys = PolicyInputs {
            keys: vec![84],
            ..Default::default()
        };
        let first = sw.policy_for(StageMode::Chirp, &singing).unwrap();
        assert!(first.spec().character.as_ref().unwrap().energy_input.is_none());
        let mut runner = Runner::new(first);
        for tick in 1..=500 {
            if tick == 21 || tick == 351 {
                sw.chirp_chord_size = tick == 21;
                runner.replace(sw.policy_for(StageMode::Chirp, &singing).unwrap());
            }
            for write in runner.tick(f64::from(tick) / TICK_HZ, &keys, &live) {
                live.set(write.target, write.cc, write.value);
            }
            let notes = runner.take_notes();
            assert_eq!(notes.len(), usize::from(tick == 1));
            if tick == 350 || tick == 500 {
                let report = runner.report();
                assert_eq!(report["character"]["phrases"], 1);
                let energy = report["character"]["energy"].as_f64().unwrap();
                if tick == 350 {
                    assert!(energy < 0.1, "{energy}");
                } else {
                    assert!(energy > 0.4, "{energy}");
                }
            }
        }
        // The fallback has to use the same gesture, including after knob changes.
        singing.character = "missing".into();
        sw.chirp_chord_size = true;
        sw.set_sensitivity(3.);
        let fallback = sw.policy_for(StageMode::Chirp, &singing).unwrap();
        let c = fallback.spec().character.as_ref().unwrap();
        assert_eq!(c.name, "chirp");
        let e = c.energy_input.as_ref().unwrap();
        assert_eq!((e.input, e.from), (policy::PolicyInput::KeysHeld, [1., 3.]));
        assert!(
            sw.policy_for(StageMode::Weird, &singing)
                .unwrap()
                .spec()
                .character
                .is_none()
        );
    }

    /// Replacing a learned file during a phrase must not smuggle a new score
    /// into the current performer through a gesture change.
    #[test]
    fn chirp_chord_size_refusal_keeps_the_previous_selection() {
        let (server, _fake, stop, dir) = rig("chord-size-replaced");
        let engine = server.engine().clone();
        let store = super::super::cast::tests::store_with("chord-size-replaced", &["whale"], 40);
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.test_characters(store.clone());
        sw.set_character("whale");
        sw.choose(StageMode::Chirp, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "chirp"));
        let id = sw.run().unwrap().to_string();
        let live = || server.job_json(&id).unwrap()["live"].clone();
        sw.press_keys(&[60]);
        poll_until(&mut sw, |_| live()["inputs"]["keys"][0] == 60);
        assert_eq!(live()["inputs"]["keys"][0], 60);
        std::fs::remove_file(store.dir().join("whale.json")).unwrap();
        sw.set_chirp_chord_size(true);
        let refused = sw.problem().is_some_and(|why| why.contains("Release the keys"));
        let shown = sw.chirp_chord_size;
        let held = live();
        sw.press_keys(&[]);
        poll_until(&mut sw, |_| live()["updates"] == 1);
        let fallback = live();
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        let job = server.job_json(&id).unwrap();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(store.dir());
        assert!(refused);
        assert!(
            !shown && !sw.chirp_chord_size,
            "a refused gesture must never take effect on release"
        );
        assert_eq!(held["updates"], 0);
        assert_eq!(held["character"]["name"], "whale");
        assert_eq!(held["character"]["steering"], "speed");
        assert_eq!(fallback["character"]["name"], "chirp");
        assert_eq!(fallback["character"]["steering"], "speed");
        assert_eq!(fallback["character"]["playing"], false);
        assert_eq!(job["result"]["content"]["updates"], 1);
        assert_eq!(job["result"]["content"]["character"]["name"], "chirp");
    }

    /// A character picked while Chirp runs reaches that run once and the run goes on under the
    /// same id; one whose file is not there reaches it too, as the built-in character, with the
    /// reason kept, and the name set stands. Seen failing with `recast` left out of
    /// `follow_chords` (0 updates, not 2, the run still on chirp) and with `policy_for` taking
    /// the saved name unchecked (1 update, the run still on chirper).
    #[test]
    fn a_running_chirp_takes_the_character_and_chirp_for_one_that_is_gone() {
        let (server, _fake, stop, dir) = rig("cast");
        let engine = server.engine().clone();
        let store = super::super::cast::tests::store_with("switch", &["chirper"], 40);
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.test_characters(store.clone());
        sw.choose(StageMode::Chirp, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "chirp"));
        let id = sw.run().expect("Chirp runs").to_string();
        assert_eq!((sw.character_set().as_str(), sw.fell_back()), ("chirp", None));
        sw.set_character("chirper");
        for _ in 0..20 {
            sw.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!((sw.run(), sw.fell_back()), (Some(id.as_str()), None), "the same run, playing chirper");
        sw.set_character("whale");
        for _ in 0..20 {
            sw.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        let (run, set, why) = (sw.run().map(str::to_string), sw.character_set(), sw.fell_back().map(str::to_string));
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        let job = server.job_json(&id).unwrap();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(store.dir());
        assert_eq!((run.as_deref(), set.as_str()), (Some(id.as_str()), "whale"), "the run goes on and the name set stands");
        assert_eq!(job["result"]["content"]["updates"], 2, "one for chirper and one for chirp in place of whale: {:#}", job["result"]["content"]);
        assert_eq!(job["result"]["content"]["character"]["name"], "chirp", "what the run ended on");
        let why = why.expect("a reason is kept");
        assert!(why.contains("whale") && why.ends_with("Chirp plays chirp"), "{why}");
    }

    /// Whether the picker refreshes first or a Sloppy edit sees the new file first,
    /// the same run takes whale once on release without another pick.
    #[test]
    fn a_running_chirp_takes_a_restored_character_once_without_another_pick() {
        check_chirp_restoration(None);
        check_chirp_restoration(Some(Sloppy { on: true, amount_pct: 37, ..Default::default() }));
    }

    fn check_chirp_restoration(edit: Option<Sloppy>) {
        let (server, _fake, stop, dir) = rig("cast-restored");
        let engine = server.engine().clone();
        let store = super::super::cast::tests::store_with("switch-restored", &[], 40);
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.test_characters(store.clone());
        sw.set_character("whale");
        sw.choose(StageMode::Chirp, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "chirp"));
        let id = sw.run().expect("Chirp runs").to_string();
        assert!(sw.fell_back().is_some_and(|why| why.contains("whale")));
        let now = Instant::now();
        assert!(!sw.characters(now).iter().any(|row| row.name == "whale"));
        sw.press_keys(&[60]);
        assert_eq!(sw.keys_on_screen(), &[60]);
        store.save(&super::super::cast::tests::short("whale", 40)).unwrap();
        if let Some(sloppy) = edit {
            sw.set_sloppy(sloppy);
            sw.poll(now);
            assert!(sw.fell_back().is_some(), "Sloppy must not bring whale back under a held key");
            assert_ne!(sw.run_singing.sloppy, sloppy, "the edit waits with the character change");
        }
        sw.poll(now + Duration::from_secs(1));
        assert!(sw.fell_back().is_some(), "a folder change must not restart a held phrase");
        assert_eq!(sw.pending_character("whale", true), Some(("Chirp".into(), "whale".into())));
        sw.press_keys(&[]);
        for seconds in [2, 4] {
            let refresh = now + Duration::from_secs(seconds);
            assert!(sw.characters(refresh).iter().any(|row| row.name == "whale" && row.syllables == Ok(40)));
            for frame in 0..10 {
                sw.poll(refresh + Duration::from_millis(frame * 10));
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(sw.pending_character("whale", true), None);
        if let Some(sloppy) = edit {
            assert_eq!(sw.run_singing.sloppy, sloppy, "the released phrase takes the edit");
        }
        let (run, set, why) = (sw.run().map(str::to_string), sw.character_set(), sw.fell_back().map(str::to_string));
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        let job = server.job_json(&id).unwrap();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(store.dir());
        assert_eq!((run.as_deref(), set.as_str()), (Some(id.as_str()), "whale"));
        assert_eq!(job["result"]["content"]["updates"], 1, "one update for the restoration and any edit");
        assert_eq!(job["result"]["content"]["character"]["name"], "whale");
        assert_eq!(why, None);
    }

    #[test]
    fn chirp_sloppy_waits_for_release_when_whale_is_replaced() {
        check_whale_replacement("cast-replaced-sloppy", true);
    }

    #[test]
    fn chirp_sensitivity_waits_for_release_when_whale_is_replaced() {
        check_whale_replacement("cast-replaced-sensitivity", false);
    }

    fn check_whale_replacement(tag: &str, sloppy: bool) {
        let (server, _fake, stop, dir) = rig(tag);
        let engine = server.engine().clone();
        let store = super::super::cast::tests::store_with(tag, &[], 40);
        // Same name, description, syllable count and file size. The runner's
        // home key tells us which actual pitch track it took on release.
        let save = |pitch| {
            let mut whale = super::super::cast::tests::short("whale", 40);
            for syllable in &mut whale.syllables {
                syllable.st.fill(pitch);
                syllable.buzz.fill(0.0);
            }
            let path = store.save(&whale).unwrap();
            (store.load("whale").unwrap().unwrap().home_key(), std::fs::metadata(path).unwrap().len())
        };
        let (old_key, size) = save(10.0);
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.test_characters(store.clone());
        sw.set_character("whale");
        sw.choose(StageMode::Chirp, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "chirp"));
        let id = sw.run().expect("Chirp runs").to_string();
        let live = || server.job_json(&id).unwrap()["live"].clone();
        sw.press_keys(&[60]);
        let edit = |sw: &mut StageSwitch, amount| {
            if sloppy {
                sw.set_sloppy(Sloppy { on: true, amount_pct: amount, ..Default::default() });
            } else {
                assert_eq!(sw.set_sensitivity(f32::from(amount)), None);
            }
            sw.poll(Instant::now());
        };
        save(10.0);
        edit(&mut sw, 2);
        poll_until(&mut sw, |_| live()["updates"] == 1);
        let before = live();
        assert_eq!(before["updates"], 1, "an identical rewrite allows an immediate control edit");
        assert_eq!(before["inputs"]["keys"][0], 60);
        let (new_key, new_size) = save(30.0);
        assert_eq!(size, new_size);
        assert_ne!(old_key, new_key);
        edit(&mut sw, 4);
        let tick = live()["ticks"].as_u64().unwrap();
        poll_until(&mut sw, |_| live()["ticks"].as_u64().is_some_and(|n| n > tick));
        let held = live();
        sw.press_keys(&[]);
        poll_until(&mut sw, |_| live()["updates"] == 2 && live()["inputs"]["keys"][0].is_null());
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        let job = server.job_json(&id).unwrap();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(store.dir());
        assert!(held["ticks"].as_u64().unwrap() > tick);
        assert_eq!(held["inputs"]["keys"][0], 60);
        assert_eq!(held["updates"], 1, "a replacement must wait for the held key");
        let result = &job["result"]["content"];
        assert_eq!(result["character"]["phrases"], 1, "same phrase throughout the hold");
        assert_eq!(result["updates"], 2, "the replacement and edit reach the run once on release");
        assert_eq!(result["character"]["home_key"], new_key);
    }

    #[test]
    fn chirp_sensitivity_waits_for_release_when_a_character_disappears_but_off_does_not() {
        let (server, _fake, stop, dir) = rig("cast-removed");
        let engine = server.engine().clone();
        let store = super::super::cast::tests::store_with("switch-removed", &["whale"], 40);
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.test_characters(store.clone());
        sw.set_character("whale");
        sw.choose(StageMode::Chirp, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "chirp"));
        let id = sw.run().expect("Chirp runs").to_string();
        let now = Instant::now();
        assert!(sw.characters(now).iter().any(|row| row.name == "whale"));
        sw.press_keys(&[60]);
        std::fs::remove_file(store.dir().join("whale.json")).unwrap();
        assert_eq!(sw.set_sensitivity(3.0), None);
        assert_eq!(sw.fell_back(), None, "sensitivity must not drop whale under a held key");
        sw.press_keys(&[]);
        for _ in 0..10 {
            sw.poll(now);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(sw.fell_back().is_some(), "retry on release, before the usual refresh");
        sw.press_keys(&[60]);
        store.save(&super::super::cast::tests::short("whale", 40)).unwrap();
        sw.set_sensitivity(6.0);
        assert!(sw.fell_back().is_some());
        sw.choose(StageMode::Off, now);
        poll_until(&mut sw, |s| s.run().is_none());
        let job = server.job_json(&id).unwrap();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(store.dir());
        assert_eq!(job["result"]["content"]["updates"], 1, "retry once and cancel the next pending change");
        assert_eq!(job["result"]["content"]["character"]["name"], "chirp");
    }

    /// A dial dragged while Vocoder runs reaches that run and the synth as it moves, with no undo
    /// entries, and what it set goes back when the mode stops. Seen failing with the runner not
    /// setting the new setup, and with the voice not followed: LEFT stayed at 8'; and with the
    /// restore not told of it: 16' on all three panels and CENTER's ring stayed behind.
    #[test]
    fn a_running_vocoder_changes_character() {
        let hub = Arc::new(AudioHub::new());
        let (synth, mut w) = HubInput::synthetic("Test Synth", 1, 16_000);
        w.push(&[0.0; 160]);
        hub.insert(Role::Synth, synth);
        let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        let (server, _fake, stop, dir) = rig_in("character", x, sr, hub);
        // An input that stalls ends the run.
        let flag = stop.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                w.push(&[0.0; 160]);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let engine = server.engine().clone();
        let before = engine.live_patch();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.choose(StageMode::Vocoder, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "vocoder"));
        let first = sw.run().unwrap_or_else(|| panic!("{:?}", sw.problem())).to_string();
        let scale = || engine.live_patch().panels[0][usize::from(ps3300_core::cc::panel::SG_SCALE)];
        let began = scale();
        let undo = engine.read(|s| s.history.len());
        // Size dragged down to the giant's end, and a ring with it.
        for size in (0..=10).map(|k| -10 * k) {
            sw.set_voice(VoiceMix { size, machine: 80, ..Default::default() });
            sw.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
        poll_until(&mut sw, |_| scale() == 0);
        let moved = engine.live_patch();
        let runs = (sw.run().map(str::to_string), sw.mode());
        let undo_after = engine.read(|s| s.history.len());
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        let left: Vec<_> = engine.live_patch().diff(&before).collect();
        let job = server.job_json(&first).unwrap();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        // Read first and checked here: a check that fails with the run still going never ends,
        // for the switch's runtime waits for the run.
        let at = |p: usize, cc: u8| moved.panels[p][usize::from(cc)];
        assert_ne!(began, 0, "8' to begin with");
        assert_eq!(at(0, ps3300_core::cc::panel::SG_SCALE), 0, "16' on LEFT");
        assert_eq!(at(1, ps3300_core::cc::panel::AMP_MOD_ON), 127, "and CENTER rings");
        assert_eq!(runs, (Some(first), StageMode::Vocoder), "the run goes on");
        assert_eq!(undo_after, undo, "a drag leaves no undo entries");
        assert_eq!(left, [], "what the dials set goes back with the rest");
        assert!(job["result"]["content"]["updates"].as_u64() > Some(3), "{job:#}");
    }

    /// A new switch starts at the sensitivity chosen by ear on 2026-12-11.
    #[test]
    fn a_new_switch_starts_at_the_chosen_sensitivity() {
        let sw = StageSwitch::new(None);
        assert_eq!(sw.sensitivity_db(), START_SENSITIVITY_DB);
        assert_eq!(START_SENSITIVITY_DB, 6.0);
    }

    /// The switch starts Voice, moves to Talkbox once Voice has stopped, and Off stops the run
    /// with every field back; a PANIC stops a run and the switch reads Off. Seen failing with
    /// the wait for the run before skipped: Talkbox was refused as "job job-1 (run_policy) is
    /// running".
    #[test]
    fn the_switch_starts_swaps_and_stops_the_window_run() {
        let (server, _fake, stop, dir) = rig("cycle");
        let engine = server.engine().clone();
        let before = engine.live_patch();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        assert!(sw.choose(StageMode::Voice, Instant::now()).is_none());
        assert_eq!(sw.poll(Instant::now()).as_deref(), Some("Stage switch: Voice running"));
        poll_until(&mut sw, |_| engine.policy_status().is_some());
        let p = engine.policy_status().unwrap();
        assert!(p.from_window && p.name == "voice", "{p:?}");

        assert!(sw.set_sensitivity(6.0).is_none());
        assert_eq!(sw.sensitivity_db(), 6.0);
        assert!(sw.set_sensitivity(40.0).is_none());
        assert_eq!(sw.sensitivity_db(), SENSITIVITY_DB.1, "held inside the range");

        assert!(sw.choose(StageMode::Talkbox, Instant::now()).is_none());
        let notices = poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "talkbox"));
        assert_eq!(notices, vec!["Stage switch: Talkbox running".to_string()]);
        assert_eq!(sw.mode(), StageMode::Talkbox);

        assert!(sw.choose(StageMode::Off, Instant::now()).is_some());
        poll_until(&mut sw, |s| s.run().is_none());
        assert_eq!(sw.mode(), StageMode::Off);
        assert!(engine.policy_status().is_none());
        assert_eq!(engine.live_patch().diff(&before).count(), 0, "every field is back");

        sw.choose(StageMode::Talkbox, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some());
        engine.stop_and_panic();
        let notices = poll_until(&mut sw, |s| s.run().is_none());
        assert_eq!(sw.mode(), StageMode::Off);
        assert_eq!((notices.last().map(String::as_str), sw.problem()), (Some("Stage switch: Talkbox was ended by a PANIC"), None), "news, and no refusal");
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A window closed while a mode runs closes, and every field the mode moved goes back first. Seen
    /// failing with `close` doing nothing: the drop had not come back after 10 s, which is how a window
    /// closed on a running Chirp froze. Seen failing too with the runtime ended before the job had its
    /// result: the job read as running, and the next mode was refused.
    #[test]
    fn closing_the_window_on_a_running_mode_stops_it_and_comes_back() {
        let (server, _fake, stop, dir) = rig("closed");
        let engine = server.engine().clone();
        for mode in [StageMode::Chirp, StageMode::Talkbox, StageMode::Weird] {
            let before = engine.live_patch();
            let mut sw = StageSwitch::new(Some(server.new_session()));
            sw.choose(mode, Instant::now());
            poll_until(&mut sw, |_| engine.policy_status().is_some());
            assert!(engine.policy_status().is_some(), "{mode:?} runs");
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                drop(sw);
                let _ = tx.send(());
            });
            assert!(rx.recv_timeout(CLOSE_WAIT * 5).is_ok(), "{mode:?}: the window never closed");
            assert!(engine.policy_status().is_none(), "{mode:?} still runs");
            assert_eq!(engine.live_patch().diff(&before).count(), 0, "{mode:?}: every field is back");
        }
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Moving the switch from Talkbox to Voice ends the Talkbox job as stopped, with the switch's
    /// reason, not as failed with none, as it did on 2026-12-11. Seen failing before the job knew
    /// a stop the window asked for: it read "failed", its reason "the person turned the window's
    /// Stage switch off".
    #[test]
    fn a_mode_switch_ends_the_run_before_it_as_stopped_with_the_reason() {
        let (server, _fake, stop, dir) = rig("mode-switch");
        let engine = server.engine().clone();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        sw.choose(StageMode::Talkbox, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "talkbox"));
        let talkbox = sw.run().unwrap().to_string();
        sw.choose(StageMode::Voice, Instant::now());
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "voice"));
        let (state, why) = (server.job_state(&talkbox), server.window_policy_ended(&talkbox));
        // Stopped before the asserts, so a failure does not leave Voice running.
        sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut sw, |s| s.run().is_none());
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(state.as_deref(), Some("stopped"));
        assert_eq!(why.as_deref(), Some("the policy stopped: the window's Stage switch moved to Voice"));
    }

    /// What the window does when the person picks `mode` (`App::choose_stage_mode`): the switch
    /// takes control, moves and is polled at once.
    fn pick(sw: &mut StageSwitch, server: &Ps3300McpServer, mode: StageMode) {
        if mode != StageMode::Off {
            server.engine().window_took_control(&format!("Stage switch: {}", mode.label()));
        }
        sw.choose(mode, Instant::now());
        sw.poll(Instant::now());
    }

    /// The runner can finish before the worker has drained all of its CCs.
    /// Poll as soon as it ends to exercise admission of the very next mode.
    #[test]
    fn a_stage_switch_waits_for_the_exact_return_and_reports_a_held_key_veto() {
        switch_during_return(false);
    }

    #[test]
    fn a_fresh_stage_switch_waits_for_another_jobs_exact_return() {
        switch_during_return(true);
    }

    fn off_grid_patch() -> ps3300_midi::sysex::ProgramImage {
        use ps3300_core::cc::{mixer, panel};
        use ps3300_core::hardware::CcTarget;
        use ps3300_midi::sysex::ProgramImage;
        let mut home = ProgramImage::from_patch(&HardwarePatch::default());
        let fields = [
            (CcTarget::Panel(0), panel::SG_FINE),
            (CcTarget::Panel(1), panel::DLPF_CUTOFF),
            (CcTarget::Mixer, mixer::CH2_VOLUME),
        ];
        for (target, cc) in fields {
            let x = home.ten_bit(target, cc).unwrap();
            assert!(home.set_ten_bit(target, cc, if x > 2 { x - 2 } else { x + 2 }));
        }
        home
    }

    /// Another session can start after the old job and its return have
    /// finished, before the window next polls the old job id.
    #[test]
    fn a_late_stage_poll_does_not_claim_another_jobs_return_or_warning() {
        for veto in [false, true] {
            let home = off_grid_patch();
            let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
            let fake = FakeSynth::with_panel_response(home.clone());
            let (server, fake, stop, dir) = rig_with_synth("late-switch", x, sr, Arc::new(AudioHub::new()), fake);
            let engine = server.engine();
            let mut first = StageSwitch::new(Some(server.new_session()));
            let mut second = StageSwitch::new(Some(server.new_session()));
            poll_until(&mut first, |_| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home));
            pick(&mut first, &server, StageMode::Voice);
            poll_until(&mut first, |_| engine.policy_return().0);
            assert!(engine.policy_return().0);
            let id = first.run().unwrap().to_owned();
            first.choose(StageMode::Off, Instant::now());
            poll_until(&mut second, |_| server.window_policy_ended(&id).is_some() && !engine.policy_return().0);
            assert_eq!(engine.policy_return(), (false, 0));
            pick(&mut second, &server, StageMode::Voice);
            poll_until(&mut second, |_| engine.policy_return().0);
            assert!(engine.policy_return().0);
            let next = second.run().unwrap().to_owned();
            if veto {
                fake.play_key(60, true);
                poll_until(&mut second, |_| !engine.status().keyboard_notes_seen.held.is_empty());
                second.choose(StageMode::Off, Instant::now());
                poll_until(&mut second, |s| s.run().is_none());
                assert_eq!(engine.policy_return(), (false, 1));
                assert!(second.problem().is_some());
            }
            first.poll(Instant::now());
            assert!(first.run().is_none(), "the other policy is still playing");
            assert_eq!(first.problem(), None, "the other policy skipped its return");
            if !veto {
                assert_eq!(server.window_policy_ended(&next), None);
                assert!(engine.policy_return().0);
                second.choose(StageMode::Off, Instant::now());
                poll_until(&mut second, |s| s.run().is_none());
            }
            stop.store(true, Ordering::SeqCst);
            engine.shutdown();
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    fn switch_during_return(fresh: bool) {
        use ps3300_core::cc::mixer;
        use ps3300_core::hardware::CcTarget;
        use ps3300_midi::sysex;
        let home = off_grid_patch();
        let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        let fake = FakeSynth::with_panel_response(home.clone());
        let tag = if fresh { "new-switch-low-bits" } else { "switch-low-bits" };
        let (server, fake, stop, dir) = rig_with_synth(tag, x, sr, Arc::new(AudioHub::new()), fake);
        let engine = server.engine();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        poll_until(&mut sw, |_| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home));
        assert_eq!(fake.edit_buffer().unwrap(), home);
        pick(&mut sw, &server, StageMode::Voice);
        let moved = || fake.edit_buffer().unwrap().cc(CcTarget::Mixer, mixer::CH2_VOLUME) != home.cc(CcTarget::Mixer, mixer::CH2_VOLUME);
        poll_until(&mut sw, |_| moved());
        assert!(moved(), "the policy really moved the mixer");
        // Pause the fake worker at a repaint of an unchanged switch,
        // after incoming MIDI but before the ordinary stop flush. The
        // runner can now finish its job without the final CCs leaving.
        let (paused, ready) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let once = std::sync::Mutex::new(Some(wait));
        engine.set_repaint_callback(move || {
            if std::thread::current().name() == Some("ps3300-midi-worker")
                && let Some(wait) = once.lock().unwrap().take()
            {
                let _ = paused.send(());
                let _ = wait.recv_timeout(SWITCH_WAIT);
            }
        });
        fake.send_cc(0, mixer::SH_SYNCHRO, home.cc(CcTarget::Mixer, mixer::SH_SYNCHRO).unwrap());
        ready.recv_timeout(SWITCH_WAIT).expect("fake worker paused");
        let voice = sw.run().unwrap().to_string();
        let sent = fake.received().len();
        pick(&mut sw, &server, StageMode::Chirp);
        poll_until(&mut sw, |_| server.window_policy_ended(&voice).is_some());
        assert!(server.window_policy_ended(&voice).is_some());
        sw.poll(Instant::now());
        assert_eq!(sw.run(), Some(voice.as_str()), "the next ticket would cancel the pending return");
        if fresh {
            // A previous job can have left the job list without this
            // switch ever having held its id.
            sw = StageSwitch::new(Some(server.new_session()));
            pick(&mut sw, &server, StageMode::Chirp);
            assert!(sw.run().is_none());
            assert_eq!(sw.waits_for(), Some(&WaitsFor::RunBefore));
            assert!(sw.problem().is_none());
        }
        resume.send(()).unwrap();
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "chirp"));
        assert!(engine.policy_status().is_some_and(|p| p.name == "chirp"));
        assert!(fake.received_since(sent).iter().any(|m| sysex::dump_image(m).is_some_and(|(_, image)| image == home)),
            "before Chirp takes the patch, Voice must return the original raw settings");
        fake.play_key(60, true);
        poll_until(&mut sw, |_| !engine.status().keyboard_notes_seen.held.is_empty() && moved());
        assert!(moved());
        pick(&mut sw, &server, StageMode::Off);
        poll_until(&mut sw, |s| s.run().is_none());
        let warning = sw.problem().map(str::to_owned);
        let sent = fake.received().len();
        fake.play_key(60, false);
        poll_until(&mut sw, |_| engine.status().keyboard_notes_seen.held.is_empty());
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        assert!(warning.as_deref().is_some_and(|w| w.contains("10-bit")), "{warning:?}");
        assert!(fake.received_since(sent).iter().all(|m| sysex::dump_image(m).is_none()));
        assert!(fake.program_writes().is_empty());
    }

    #[test]
    fn analog_speech_runs_only_on_the_reviewed_route_then_restores_voice() {
        use ps3300_midi::sysex::ProgramImage;
        let fake = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        let hub = Arc::new(AudioHub::new());
        let (server, fake, stop, dir) = rig_with_synth("analog", x, sr, hub.clone(), fake);
        let engine = server.engine();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        poll_until(&mut sw, |_| engine.status().mode_detected);
        let (input, mut feed) = HubInput::synthetic("Synth input", 0, sr);
        hub.insert(Role::Synth, input);
        feed.push(&[0.; 160]);
        hub.set_call_private(false);
        assert!(sw.prepare_analog(Tuning::Keep, Articulation::Independent).unwrap_err().contains("Mute Call"));
        assert!(sw.prepare_analog(Tuning::Keep, Articulation::BrightAir).unwrap_err().contains("Mute Call"));
        assert!(sw.prepare_analog(Tuning::Keep, Articulation::StrongerSpeech).unwrap_err().contains("Mute Call"));
        hub.set_call_private(true);
        let before = engine.live_patch();
        sw.prepare_analog(Tuning::Keep, Articulation::Independent).unwrap();
        sw.choose(StageMode::Voice, Instant::now());
        hub.set_call_private(false);
        sw.poll(Instant::now());
        assert_eq!(sw.mode(), StageMode::Off);
        assert!(sw.run().is_none() && sw.analog.is_none());
        hub.set_call_private(true);
        for (choice, name) in [
            (Articulation::Original, "Analog speech"),
            (Articulation::BrightAir, "Bright air"),
            (Articulation::QuickSpeech, "Quick speech"),
            (Articulation::StrongerSpeech, "Stronger speech"),
        ] {
            feed.push(&[0.; 160]);
            let start = fake.received().len();
            let air_keys = [84, 86, 89, 91, 94];
            sw.prepare_analog(Tuning::Keep, choice).unwrap();
            pick(&mut sw, &server, StageMode::Voice);
            let notes = poll_until(&mut sw, |_| {
                feed.push(&[0.; 160]);
                engine.policy_status().is_some_and(|p| p.name == name)
                    && (!choice.is_shared() || {
                        let wire = fake.received();
                        air_keys.iter().all(|&key| wire[start..].iter().any(|m| m.as_slice() == [0x92, key, 44]))
                    })
            });
            assert!(sw.analog_selected() && sw.run().is_some(), "{notes:?} {:?}", sw.problem());
            assert!(hub.vocoded().is_none() && hub.call_private());
            hub.set_call_private(false);
            assert!(hub.call_private(), "an analog performance must keep its dry microphone private");
            assert!(sw.set_sensitivity(3.).is_none());
            let running = engine.policy_status().unwrap().name;
            let off = fake.received().len();
            pick(&mut sw, &server, StageMode::Off);
            poll_until(&mut sw, |s| s.run().is_none());
            assert_eq!(running, name);
            assert!(sw.run().is_none() && sw.analog.is_none());
            assert!(hub.call_private(), "stopping never opens the mic");
            hub.set_call_private(false);
            assert!(!hub.call_private(), "a new explicit choice is possible after restoration");
            hub.set_call_private(true);
            assert_eq!(engine.live_patch().diff(&before).count(), 0);
            assert_eq!(sw.policy_for(StageMode::Voice, &Singing::default()).unwrap().name(), "voice");
            if choice.is_shared() {
                let wire = fake.received();
                for key in air_keys {
                    assert!(wire[start..off].iter().any(|m| m.as_slice() == [0x92, key, 44]), "no RIGHT note {key}");
                    assert!(wire[off..].iter().any(|m| m.len() == 3 && m[1] == key && (m[0] == 0x82 || m.as_slice() == [0x92, key, 0])), "no release for {key}");
                }
            }
        }
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Voice on, Off, Voice on again at once, then Off, twice over, on a mic that alternates an
    /// "ah" and an "s" every 0.25 s so every volume rule is moving when each stop lands. After the
    /// last stop every mixer field, its ON switches and volumes, reads what it read before the
    /// first run, in the live patch and on the wire. Written to catch a restore snapshot taken
    /// while the run before still held its values (2026-12-11: ch1_volume 0, ch2_on and ch3_on
    /// false, ch2_volume and ch3_volume partway); it passes on the code it was written against,
    /// so that race is not what happened. Seen failing with the restore's writes dropped:
    /// ch1_volume 100 to 0, ch2_volume 100 to 61, ch3_volume 100 to 64.
    #[test]
    fn quick_voice_off_voice_off_leaves_every_mixer_field_as_it_was() {
        use ps3300_core::cc::mixer;
        use ps3300_core::hardware::CcTarget;
        let (ah, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        let (centre, bw) = ps3300_audio::voice::synthetic::S;
        let s = ps3300_audio::voice::synthetic::fricative(sr, 0.3, centre, bw, 1.0);
        let quarter = sr as usize / 4;
        let mut x: Vec<f32> = ah.iter().cycle().take(quarter).copied().collect();
        x.extend(s.iter().take(quarter));
        let (server, fake, stop, dir) = rig_on("quick", x, sr);
        let engine = server.engine().clone();
        let start: ps3300_core::semantic::PartialSemanticPatch = serde_json::from_value(serde_json::json!({"all_panels": {"peak": 0.9}, "mixer": {
            "ch1_on": true, "ch2_on": true, "ch3_on": true, "ch1_volume": 0.787, "ch2_volume": 0.787, "ch3_volume": 0.787}}))
        .unwrap();
        engine.write(|st| st.apply_semantic("start", &start));
        let before = engine.live_patch();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        fake.play_key(60, true);
        for (i, mid) in [(0, 330u64), (1, 210)] {
            pick(&mut sw, &server, StageMode::Voice);
            poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "voice"));
            let first = sw.run().map(str::to_string);
            std::thread::sleep(Duration::from_millis(mid));
            pick(&mut sw, &server, StageMode::Off);
            pick(&mut sw, &server, StageMode::Voice);
            poll_until(&mut sw, |s| s.run().is_some() && s.run().map(str::to_string) != first);
            assert_eq!(sw.mode(), StageMode::Voice, "round {i}: the second Voice started");
            std::thread::sleep(Duration::from_millis(mid + 70));
            pick(&mut sw, &server, StageMode::Off);
            poll_until(&mut sw, |s| s.run().is_none());
        }
        std::thread::sleep(Duration::from_millis(150));
        let after = engine.live_patch();
        let wire = fake.received();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let field = |cc: u8| ps3300_core::policy::field_name(CcTarget::Mixer, cc);
        let moved: Vec<(String, u8, u8)> =
            mixer::ALL.iter().filter(|&&cc| after.get(CcTarget::Mixer, cc) != before.get(CcTarget::Mixer, cc)).map(|&cc| (field(cc), before.get(CcTarget::Mixer, cc), after.get(CcTarget::Mixer, cc))).collect();
        assert!(moved.is_empty(), "mixer fields moved, as (field, before, after): {moved:?}");
        for cc in mixer::CH_VOLUME.into_iter().chain(mixer::CH_ON) {
            let last = wire.iter().rev().find(|m| m.len() == 3 && m[0] == 0xB0 && m[1] == cc).map(|m| m[2]);
            assert!(last.is_none_or(|v| v == before.get(CcTarget::Mixer, cc)), "{} last sent {last:?}, before {}", field(cc), before.get(CcTarget::Mixer, cc));
        }
    }

    /// The one path in this code that reproduces the 2026-12-11 mixer: the synth's own port sends
    /// mixer control changes mid-run (the FS transmits CCs 18 to 20 and 22 to 24, its MIDI chart
    /// says). The engine takes them into the live patch, and the run's restore keeps a field whose
    /// live value is not the one the run left, as it keeps a knob the person turned. After Off the
    /// mixer reads what the synth sent, ON switches included, and the job lists the volumes as
    /// kept. Documents the mechanism; it passes on the code it was written against, and was seen
    /// failing with the incoming CCs not sent (the mixer read as before the run).
    #[test]
    fn mixer_changes_the_synth_sends_mid_run_stay_after_the_stop() {
        use ps3300_core::cc::mixer;
        use ps3300_core::hardware::CcTarget;
        let (server, fake, stop, dir) = rig("synth-sends");
        let engine = server.engine().clone();
        let mut sw = StageSwitch::new(Some(server.new_session()));
        pick(&mut sw, &server, StageMode::Voice);
        poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "voice"));
        let id = sw.run().unwrap().to_string();
        // The engine takes an incoming CC within 40 ms of its own write to that CC for an echo and
        // drops it, so the synth speaks once the run has left the mixer alone for 200 ms.
        let until = Instant::now() + Duration::from_secs(5);
        let mixer_now = || mixer::ALL.iter().map(|&cc| engine.live_patch().get(CcTarget::Mixer, cc)).collect::<Vec<u8>>();
        let (mut last, mut since) = (mixer_now(), Instant::now());
        while since.elapsed() < Duration::from_millis(200) {
            assert!(Instant::now() < until, "the run's volumes never settled: {last:?}");
            std::thread::sleep(Duration::from_millis(10));
            let now = mixer_now();
            if now != last {
                (last, since) = (now, Instant::now());
            }
        }
        let sent = [(mixer::CH2_ON, 0), (mixer::CH3_ON, 0), (mixer::CH1_VOLUME, 0), (mixer::CH2_VOLUME, 70), (mixer::CH3_VOLUME, 56)];
        for (cc, v) in sent {
            fake.send_cc(0, cc, v);
        }
        std::thread::sleep(Duration::from_millis(100));
        pick(&mut sw, &server, StageMode::Off);
        poll_until(&mut sw, |s| s.run().is_none());
        let after = engine.live_patch();
        let job = server.job_json(&id).unwrap_or_default();
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        for (cc, v) in sent {
            assert_eq!(after.get(CcTarget::Mixer, cc), v, "{}", ps3300_core::policy::field_name(CcTarget::Mixer, cc));
        }
        assert!(after.get(CcTarget::Mixer, mixer::CH1_ON) >= 64, "CH1 stays on");
        let kept: Vec<&str> = job["result"]["content"]["restored"]["kept"].as_array().unwrap().iter().filter_map(|k| k["field"].as_str()).collect();
        assert!(kept.contains(&"mixer.ch2_volume") && kept.contains(&"mixer.ch3_volume"), "{job:#}");
    }

    /// A mode that plays a panel switched off on the mixer says so once, in a notice of its own.
    #[test]
    fn a_mode_on_a_panel_switched_off_says_so_once() {
        use ps3300_core::cc::mixer;
        use ps3300_core::hardware::CcTarget;
        let (server, _fake, stop, dir) = rig("panel-off");
        let engine = server.engine().clone();
        engine.write(|st| {
            mixer::CH_ON.into_iter().for_each(|cc| drop(st.set_cc_live(CcTarget::Mixer, cc, if cc == mixer::CH2_ON { 0 } else { 127 })));
            st.set_by_hand(CcTarget::Mixer, mixer::CH2_ON);
        });
        let mut sw = StageSwitch::new(Some(server.new_session()));
        pick(&mut sw, &server, StageMode::Voice);
        let mut said = poll_until(&mut sw, |s| s.panels_off.is_some());
        let until = Instant::now() + Duration::from_millis(300);
        said.extend(poll_until(&mut sw, |_| Instant::now() > until));
        stop.store(true, Ordering::SeqCst);
        drop(sw);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        let about: Vec<_> = said.iter().filter(|n| n.contains("switched off")).collect();
        assert_eq!(about, ["Stage switch: Voice: CENTER is silent: CHANNEL 2 is switched off on the mixer. Switch it on to hear it"], "{said:?}");
    }

    /// Sing detunes every panel's pots for the pure triad as it starts, at 10 bits by dump under
    /// the measured pot law table, and every stop puts every pot back at its 10-bit value from
    /// before: the switch moved Off, a PANIC, and the switch moved to Voice. The pots start at
    /// CC 67 (540 at 10 bits). Seen failing with the restore's pot plan dropped: after Off the
    /// pots stayed as Sing set them, LEFT at 516 and 517, CENTER at 447 and 451, RIGHT at 526
    /// and 527.
    #[test]
    fn sing_detunes_the_pots_and_every_stop_puts_them_back() {
        use ps3300_core::hardware::CcTarget;
        use ps3300_midi::sysex;
        let (server, fake, stop, dir) = rig("sing-pots");
        let engine = server.engine().clone();
        let mut image = ps3300_midi::fake_synth::filled_image(7, "Sing Test");
        for p in 0..3u8 {
            for &cc in &ps3300_core::cc::panel::TEMPERAMENT {
                image.set_ten_bit(CcTarget::Panel(p), cc, sysex::cc_to_10bit(67));
            }
        }
        fake.set_edit_buffer(image);
        engine.request_current_dump();
        let until = Instant::now() + Duration::from_secs(3);
        while engine.pots_on_synth(2).is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let pots = || -> [Option<[u16; 12]>; 3] { std::array::from_fn(|p| engine.pots_on_synth(p)) };
        let before = pots();
        assert!(before.iter().all(|p| *p == Some([sysex::cc_to_10bit(67); 12])), "{before:?}");
        let fields = engine.live_patch();
        let laws = engine.pot_law();
        assert!(laws.table(), "the test runs under the measured pot law table");
        let mut sw = StageSwitch::new(Some(server.new_session()));
        type Pots = [Option<[u16; 12]>; 3];
        let mut stops: Vec<(&str, Pots, usize)> = Vec::new();
        for (how, next) in [("Off", StageMode::Off), ("PANIC", StageMode::Off), ("Voice", StageMode::Voice)] {
            pick(&mut sw, &server, StageMode::Sing);
            poll_until(&mut sw, |_| engine.policy_status().is_some_and(|p| p.name == "sing"));
            let until = Instant::now() + Duration::from_secs(3);
            while pots()[1] == before[1] && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            let sounding = engine.sounding_pot_cents();
            for (p, cents) in ps3300_core::policy::SING_DETUNE_CENTS.iter().enumerate() {
                let plan = ps3300_core::scala::plan_pots(laws.for_panel(p), &[*cents; 12], true, None);
                for (k, (sent, planned)) in sounding[p].iter().zip(plan.temperament_cents).enumerate() {
                    assert!((sent - planned).abs() < 0.2, "{how}: panel {} pot {k} sent {sent} for {cents}, planned {planned}", p + 1);
                }
            }
            match how {
                "PANIC" => engine.stop_and_panic(),
                _ => pick(&mut sw, &server, next),
            }
            poll_until(&mut sw, |s| if next == StageMode::Off { s.run().is_none() } else { engine.policy_status().is_some_and(|p| p.name == "voice") });
            let until = Instant::now() + Duration::from_secs(3);
            while pots() != before && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            // Voice sets up panel fields of its own; after it only the pots are Sing's to put back.
            let ours = |cc: u8| next == StageMode::Off || ps3300_core::cc::panel::TEMPERAMENT.contains(&cc);
            stops.push((how, pots(), engine.live_patch().diff(&fields).filter(|d| matches!(d.0, CcTarget::Panel(_)) && ours(d.1)).count()));
            if next != StageMode::Off {
                pick(&mut sw, &server, StageMode::Off);
                poll_until(&mut sw, |s| s.run().is_none());
            }
        }
        stop.store(true, Ordering::SeqCst);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
        for (how, after, moved) in stops {
            assert_eq!(after, before, "{how}: every pot back at 10 bits");
            assert_eq!(moved, 0, "{how}: every panel field Sing moved is back");
        }
    }

    #[test]
    fn pending_vocoder_cannot_start_after_panic_or_leave() {
        for leave in [false, true] {
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() });
            let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("empty")), Arc::new(AudioHub::new()));
            let mut sw = StageSwitch::new(Some(server));
            // No executor or settings home. Even a regression cannot run a policy or open a device.
            drop(sw.rt.take());
            poll_until(&mut sw, |_| engine.status().connection.is_connected());
            let (tx, rx) = mpsc::channel();
            sw.opening = Some(rx);
            sw.choose(StageMode::Vocoder, Instant::now());
            sw.poll(Instant::now());
            assert_eq!(sw.waits_for(), Some(&WaitsFor::Microphone));
            if leave {
                sw.leave(Instant::now());
            } else {
                engine.stop_and_panic();
            }
            tx.send((Ok("synthetic".into()), None)).unwrap();
            sw.poll(Instant::now());
            assert_eq!(sw.problem(), None, "attempted a start after cancellation");
            assert_eq!(sw.mode(), StageMode::Off);
            assert!(sw.waiting.is_none() && sw.run.is_none());
            engine.shutdown();
        }
    }

    /// With no server the switch says so and stays Off. Seen failing with a start that reports
    /// success without a server: the switch read Voice.
    #[test]
    fn without_a_server_the_switch_stays_off() {
        let mut sw = StageSwitch::new(None);
        sw.choose(StageMode::Voice, Instant::now());
        let n = sw.poll(Instant::now());
        assert_eq!(sw.mode(), StageMode::Off);
        assert!(n.unwrap().contains("no MCP server"));
    }

    /// A refusal stays readable in full until the next choice: the notice beside PANIC fades and
    /// was cut to "Sing no..." on 2026-12-11. Seen failing with `problem` never set: it read None.
    #[test]
    fn a_refusal_is_kept_until_the_next_choice() {
        let mut sw = StageSwitch::new(None);
        sw.choose(StageMode::Sing, Instant::now());
        sw.poll(Instant::now());
        let why = sw.problem().expect("kept").to_string();
        assert!(why.starts_with("Stage switch: Sing not started: ") && why.contains("no MCP server"), "{why}");
        sw.poll(Instant::now());
        assert_eq!(sw.problem(), Some(why.as_str()), "a later frame keeps it");
        // The refusal left the switch Off, so the next choice is another mode.
        sw.choose(StageMode::Voice, Instant::now());
        assert_eq!(sw.problem(), None, "the next choice clears it");
        sw.poll(Instant::now());
        assert!(sw.problem().is_some());
        sw.choose(StageMode::Off, Instant::now());
        assert_eq!(sw.problem(), None, "and so does PATCH, with the switch off already");
    }
}
