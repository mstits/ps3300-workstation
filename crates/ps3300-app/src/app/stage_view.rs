//! Stage in the window: what the page (`stage_play`) is drawn from in this frame, and where each thing
//! a hand asks for on it goes.
//!
//! Every value comes from the part of the app that has it: the engine's status, the live patch, the
//! audio hub, the record of the run (`stage_live`), the settings through the Stage switch, the
//! recorder, the loop and the scenes. With no value there is nothing to draw, and the page shows a scale
//! alone. Each ask goes the way the same control goes elsewhere in the window, so the speaker saver, the
//! level guard and the taking of control see it as they always do.
//!
//! # The voice
//!
//! Whether a voice is heard is the run's own word ([`PolicyStatus::voice_over_gate_db`]): what is left of
//! the microphone once the synth is taken out of it, over a gate that knows the room. The page reads no
//! microphone, so HEARD and the mode cannot disagree. With no run nothing listens and nothing is said.
//!
//! # The keys pressed on the page
//!
//! One function has them, [`Ps3300App::page_keys`]. In PATCH a key there plays as one of the main
//! window's keyboard does (`Ps3300App::hold_keys`). In a mode the run plays it, as it plays the synth's
//! own keys ([`StageSwitch::press_keys`](super::stage_switch::StageSwitch::press_keys)). In a mode an
//! agent runs the keyboard shows, dimmed, and does not play: that run takes the synth's keys alone.
//! What ends a key held on the page, in either:
//! - it is let go, or the pointer leaves the keys: the page then no longer asks for it
//! - the window loses the focus: `page_keys`, since the key-up goes to another app
//! - a mode is chosen, by any hand: `Ps3300App::start_stage_mode`
//! - the mode ends by itself: its run lets go of the notes it plays, and the patch does not take them up
//! - Stage is left, by its button or by the shortcut
//! - PANIC, from anywhere: the engine lets go, and the key is silent until it is pressed again
//! - the window closes (`on_exit`), or stops drawing: its hold runs out (`front_panel::KEY_HOLD_MS`, and
//!   as long in a run, `policy_tools`)

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Rect, RichText, Ui, UiBuilder, vec2};
use ps3300_audio::call::DEFAULT_DEVICE;
use ps3300_audio::looper::{LoopState, LoopStatus, Looper};
use ps3300_audio::{HubInput, Role, Trip};
use ps3300_core::cc::mixer;
use ps3300_core::codec::cc_to_unit;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::settings::{SingChords, SingKey, SingPitch, SingScale, Tonic, VocoderCharacter};
use ps3300_mcp::loop_tools::LoopDo;
use ps3300_mcp::settings_tools::{SettingsHome, home_of};
use ps3300_midi::engine::WorkerStatus;
use ps3300_midi::{EngineStatus, KeyboardNotesSeen, KeysForgotten, PolicyStatus};

use super::heard_return;
use super::activity::PANEL_NAMES;
use super::figures::{self, Look, LoopLook, Notes, SingLook};
use super::panel_pen::{Pen, SILK, SILK_SOFT};
use super::pulse::PLATE;
use super::stage::{beat_line, control_tip, elapsed, elapsed_tip, keys_chip, latency_chip, learned_line, lit_mode};
use super::stage_live::{Live, Reading, Shown, Source};
use super::stage_play::words::{self, Shut};
use super::stage_play::{self, Ask, LoopAsk, NoMic, Place, Player, Plays, Sent, Set, SetUp, Trouble, WordsOut, WordsTo};
#[cfg(test)]
use super::stage_sound::Heard;
use super::stage_sound::{Playing, SynthSound};
use super::stage_switch::{RETURN_SKIPPED, StageMode};
use super::stage_wait::WaitsFor;
use super::voices::Ink;
use super::{Edit, NOTICE_MS, Ps3300App, cast, rings};
use crate::echo_ui;
use crate::widgets::WARN_ORANGE;

/// How often the outputs of this computer are listed again while the page names one of them.
const OUTPUTS_AGAIN: Duration = Duration::from_secs(3);
/// How long a panel has been shut for one reason before the page gives it. A voice opens and shuts them
/// with every syllable, and a line that came and went with it could not be read.
const SHUT_STANDS: Duration = Duration::from_secs(1);
/// The voice's level while the run has measured none, dB over the gate: under all the bar shows.
const NO_VOICE_DB: f32 = -60.0;
/// The page's name for this computer's output while that is not known.
const THIS_COMPUTER: &str = "This computer";

/// What stands in the face's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum View {
    Vowels,
    Keys,
    /// The face of the mode that runs.
    #[default]
    Face,
    Rings,
    Loop,
    Glass,
    Pulse,
}

impl View {
    pub(super) const ALL: [View; 7] = [View::Vowels, View::Keys, View::Face, View::Rings, View::Loop, View::Glass, View::Pulse];

    pub(super) fn name(self) -> &'static str {
        ["VOWELS", "KEYS", "FACE", "RINGS", "LOOP", "GLASS", "PULSE"][self as usize]
    }

    pub(super) fn hint(self) -> &'static str {
        match self {
            View::Vowels => "Your vowels against the panels' resonators",
            View::Keys => "The keys this workstation sends each panel",
            View::Face => "The mode's own face",
            View::Rings => "The 36 tone generators as three rings: what each is tuned to, what sounds, and how fast the panels beat",
            View::Loop => "Where the loop is, and its layers",
            View::Pulse => "Hold a slow pulse between two panels, and choose how the instrument is tuned",
            View::Glass => "The synth's sound as it scrolls by, with the resonators over it",
        }
    }
}

/// The microphone while it is open.
#[derive(Debug, Clone, PartialEq)]
struct Mic {
    /// "SM7dB, channel 1".
    name: String,
    /// The voice, dB over the gate the modes open at.
    over_db: f32,
    /// It is heard ([`Live::hears`]).
    heard: bool,
}

/// The outputs' names, and the one macOS uses.
type Listed = (Vec<String>, Option<String>);

/// This computer's outputs, listed on a thread of their own: macOS can take a moment to answer.
#[derive(Default)]
struct Outputs {
    names: Vec<String>,
    macos: Option<String>,
    looked: Option<Instant>,
    listing: Option<Mutex<Receiver<Listed>>>,
}

impl Outputs {
    fn look(&mut self, home: Option<&Arc<SettingsHome>>, now: Instant) {
        if let Some(rx) = &self.listing {
            match rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok((names, macos)) => (self.names, self.macos) = (names, macos),
                Err(TryRecvError::Disconnected) => {}
            }
            self.listing = None;
        }
        let Some(home) = home.filter(|_| self.looked.is_none_or(|at| now.saturating_duration_since(at) >= OUTPUTS_AGAIN)) else { return };
        self.looked = Some(now);
        let (tx, rx) = mpsc::channel();
        let home = home.clone();
        let spawned = std::thread::Builder::new().name("ps3300-stage-outputs".into()).spawn(move || {
            let names = home.output_devices().into_iter().map(|o| o.name).collect();
            let _ = tx.send((names, home.default_output()));
        });
        match spawned {
            Ok(_) => self.listing = Some(Mutex::new(rx)),
            Err(e) => tracing::warn!("Stage cannot list the audio outputs ({e})"),
        }
    }
}

/// Why each panel is shut, once that has stood [`SHUT_STANDS`].
#[derive(Default)]
struct Reasons([Option<(Option<Shut>, Option<Instant>)>; 3]);

impl Reasons {
    /// The reasons to print of those there are at `now`. The first there ever is stands already: nothing
    /// was read before it. An open panel has none at once.
    fn stood(&mut self, why: [Option<Shut>; 3], now: Instant) -> [Option<Shut>; 3] {
        std::array::from_fn(|p| {
            match &mut self.0[p] {
                at @ None => *at = Some((why[p], None)),
                Some((was, since)) if *was != why[p] => (*was, *since) = (why[p], Some(now)),
                Some(_) => {}
            }
            let since = self.0[p].and_then(|(_, since)| since);
            why[p].filter(|_| since.is_none_or(|at| now.saturating_duration_since(at) >= SHUT_STANDS))
        })
    }
}

/// Either finger can keep this key down while the other lifts.
struct ChordKey {
    note: u8,
    instrument: Option<u64>,
    screen: bool,
}

impl ChordKey {
    fn continues(&self, was: &Self) -> bool {
        self.note == was.note
            && ((self.screen && was.screen) || (self.instrument.is_some() && self.instrument == was.instrument))
    }
}

/// A pending Clear belongs to the loop the musician saw. Each completed
/// layer owns one immutable set of sound spans, cloned by reference on
/// every status read. Two takes can have identical spans and duration.
struct ClearReview {
    deck: std::sync::Weak<Looper>,
    seen: LoopStatus,
    panic: u64,
}

impl ClearReview {
    fn matches(&self, status: &LoopStatus, app: &Ps3300App) -> bool {
        let previous = &self.seen;
        app.engine.panic_count() == self.panic
            && app.hub.looper().is_some_and(|deck| self.deck.ptr_eq(&Arc::downgrade(&deck)))
            && status.state != LoopState::Empty
            && status.state == previous.state
            && status.layers == previous.layers
            && status.undone == previous.undone
            && status.sounding.len() == previous.sounding.len()
            && status.sounding.iter().zip(&previous.sounding).all(|(now, was)| Arc::ptr_eq(now, was))
            && status.take_s >= previous.take_s
            && previous.take_from_s.is_none_or(|start| status.take_from_s == Some(start))
    }

    fn show(&self, ui: &mut Ui) -> (bool, bool) {
        let recording = matches!(self.seen.state, LoopState::Recording | LoopState::Overdubbing);
        let undone = self.seen.undone;
        let total = self.seen.layers + undone + usize::from(recording);
        let layers = |n| if n == 1 { "layer" } else { "layers" };
        ui.set_width(360.0);
        ui.heading(RichText::new(format!("Clear {total} {}?", layers(total))).strong());
        if recording {
            ui.label("One layer is still recording. Clearing stops and discards it.");
        }
        if undone > 0 {
            ui.label(format!("This includes {undone} undone {} you can still redo.", layers(undone)));
        }
        ui.label("This erases the entire loop. You cannot undo it. Saved WAV files stay on disk.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let cancel = ui.add_sized([100.0, 30.0], egui::Button::new("Cancel")).clicked();
            let clear = ui.add_sized([130.0, 30.0], egui::Button::new("Clear Loop")).clicked();
            (cancel, clear)
        }).inner
    }
}

/// What the page keeps from one frame to the next.
#[derive(Default)]
pub(crate) struct StagePage {
    setup: bool,
    leaf: usize,
    view: View,
    pulse: super::pulse::Pulse,
    /// The voices window is open.
    pub(super) voices: bool,
    /// The loop's problem the person dismissed. It is said again when it changes, when it comes back
    /// after it was gone, and in the next loop.
    loop_read: Option<String>,
    clear_review: Option<ClearReview>,
    /// There was no loop in the frame before.
    loop_empty: bool,
    /// The record of the mode that runs, held open while the page shows it.
    pub(super) live: Live,
    /// What the synth's audio input hears.
    sound: SynthSound,
    outputs: Outputs,
    /// The output of this computer VOCODER's words had before they went to the synth's interface. None:
    /// the one macOS uses.
    before: Option<String>,
    /// Remember a selected interface even if its input and output both disappear.
    via: Option<String>,
    /// The run the page follows, its guard job and whether a voice has been heard in it.
    run: Option<(u64, String)>,
    level_stop: Option<Trip>,
    spoke: bool,
    reasons: Reasons,
    /// The keys held in the frame before.
    was_held: Vec<u8>,
    /// Run, character and remaining fingers after reaching C6, A5 and F5.
    chord_peak: Option<(String, String, Vec<ChordKey>)>,
    /// The microphone a test has open, in place of the hub's: a synthetic input reads as closed once
    /// a busy machine has taken half a second over a frame.
    #[cfg(test)]
    test_mic: Option<Mic>,
    #[cfg(test)]
    test_waits: Option<StageMode>,
    #[cfg(test)]
    test_heard: Option<Heard>,
    #[cfg(test)]
    test_monitor: Option<ps3300_audio::vocoder::VocoderMonitor>,
    /// What the page was drawn from last.
    #[cfg(test)]
    drawn: Option<Player>,
}

impl StagePage {
    pub(super) fn view(&self) -> View {
        self.view
    }

    /// Tests: open a microphone called `name`, its voice over the gate or not.
    #[cfg(test)]
    pub(crate) fn test_mic(&mut self, name: &str, heard: bool) {
        self.test_mic = Some(Mic { name: name.into(), over_db: if heard { 9.0 } else { -9.0 }, heard });
    }

    /// Tests: read the hub's microphone again.
    #[cfg(test)]
    pub(crate) fn test_no_mic(&mut self) {
        self.test_mic = None;
    }

    /// Tests: macOS plays on the output called `name`.
    #[cfg(test)]
    pub(crate) fn test_output(&mut self, name: &str) {
        self.outputs.macos = Some(name.into());
        self.test_monitor = Some(ps3300_audio::vocoder::VocoderMonitor {
            state: ps3300_audio::vocoder::MonitorState::Active,
            target: Some(name.into()), active: Some(name.into()), ..Default::default()
        });
    }

    /// Tests: the mode called `name` waits for the synth to be read.
    #[cfg(test)]
    pub(crate) fn test_waits(&mut self, name: &str) {
        self.test_waits = StageMode::named(name);
    }

    /// Tests: the synth's input reads `level_dbfs` under keys that are not heard.
    #[cfg(test)]
    pub(crate) fn test_unheard(&mut self, level_dbfs: f32) {
        self.test_heard = Some(Heard { level_dbfs: Some(level_dbfs), nothing: true });
    }

    /// Tests: have the record say `reading` while the page has it open.
    #[cfg(test)]
    pub(crate) fn test_live(&mut self, reading: Option<Reading>) {
        self.live.test = reading;
    }

    /// Tests: let the page forget what it showed a moment ago.
    #[cfg(test)]
    pub(crate) fn test_forget(&mut self) {
        self.live.close();
        self.spoke = false;
        self.reasons = Reasons::default();
    }

    /// Tests: what the page was drawn from last.
    #[cfg(test)]
    pub(super) fn test_player(&self) -> &Player {
        self.drawn.as_ref().expect("the page has been drawn")
    }

    /// Whether the page shows anything drawn from the record of the mode that runs: its face, or in SET UP
    /// MATCH's resonators.
    fn reads_live(&self, lit: StageMode) -> bool {
        if self.setup { lit == StageMode::Match } else { self.view == View::Face }
    }

    /// Agent runs have no switch notice. Match the guard to the run we actually
    /// saw, never to an earlier stop or a different input failure.
    fn follow_run(&mut self, policy: Option<&PolicyStatus>, heard: bool, hub: &ps3300_audio::AudioHub) -> bool {
        if let Some(p) = policy {
            if self.run.as_ref().map(|(start, _)| *start) != Some(p.started_ms) {
                let job = p.guard_job.clone().unwrap_or_else(|| format!("run_policy {}", p.name));
                self.run = Some((p.started_ms, job));
                self.spoke = false;
                self.level_stop = None;
            }
            self.spoke |= heard;
        } else if let Some((start, job)) = self.run.take() {
            self.spoke = false;
            self.level_stop = hub.last_trip().filter(|t| t.at_unix_ms >= start && t.job == job && t.blind.is_none());
        } else if let Some(stop) = &mut self.level_stop
            && stop.panic == ps3300_audio::guard::StopOutcome::Pending
            && let Some(t) = hub.last_trip()
            && t.at_unix_ms == stop.at_unix_ms && t.job == stop.job && t.blind.is_none()
        {
            stop.panic = t.panic;
        }
        self.spoke
    }

    fn already_shown(&self, text: &str) -> bool {
        self.level_stop.as_ref().is_some_and(|t| text.ends_with(&t.message()))
    }

    /// Whether a key went down since the frame before.
    fn pressed(&mut self, held: &[u8]) -> bool {
        let new = held.iter().any(|k| !self.was_held.contains(k));
        self.was_held = held.to_vec();
        new
    }

    /// A tap between repaints only matters if a remaining key started over.
    /// Follow both owners each frame so an overlap can hand off either way.
    /// This is display state, never a source of notes.
    fn lifting_chord(&mut self, at: &Player, run: Option<&str>, keyboard: &KeyboardNotesSeen, screen: &[u8]) -> bool {
        let character = at.set.character.and_then(|i| at.set.characters.get(i));
        if let Some((id, who)) = run.zip(character)
            && !at.held.is_empty() && words::chord_cue(at).is_some()
        {
            let keys = at.held.iter().map(|&note| ChordKey {
                note, instrument: keyboard.hold_id(note), screen: screen.contains(&note),
            });
            if let Some((job, name, seen)) = &mut self.chord_peak
                && job == id && name == who
                && keys.clone().all(|key| seen.iter().any(|was| key.continues(was)))
            {
                seen.clear();
                seen.extend(keys);
                return true;
            }
            if at.held.len() == 3 {
                self.chord_peak = Some((id.to_owned(), who.clone(), keys.collect()));
                return true;
            }
        }
        self.chord_peak = None;
        false
    }
}

/// What the rings show in this frame, and their words by place.
struct Rings {
    reading: rings::Reading,
    words: rings::PageWords,
}

/// The key SING's run is in: the one set, or under AUTO the one it found.
fn sing_key(set: SingKey, found: Option<&str>) -> Option<SingKey> {
    match set.scale {
        SingScale::Off => None,
        SingScale::Major | SingScale::Minor => Some(set),
        SingScale::Auto => {
            let every = Tonic::ALL.into_iter().flat_map(|tonic| [SingScale::Major, SingScale::Minor].map(|scale| SingKey { tonic, scale }));
            every.into_iter().find(|k| found == Some(k.label().as_str()))
        }
    }
}

/// The notes outside `key`, which SING's face dims.
fn outside(key: Option<SingKey>) -> Notes {
    std::array::from_fn(|n| key.is_some_and(|k| k.third_and_fifth(60 + n as i32).is_none()))
}

/// The title a refusal stands under, from its own words.
pub(super) fn titled_by(line: &str) -> &'static str {
    if line == RETURN_SKIPPED {
        "CHECK PATCH"
    } else if line.contains(" not started: ") {
        "NOT STARTED"
    } else if line.contains(" stopped: ") {
        "STOPPED"
    } else if line.starts_with("Not opened: ") {
        "NOT OPENED"
    } else {
        "REFUSED"
    }
}

/// The loop: how long, where it is, where each layer has its sound, and the one being recorded from
/// where it began.
fn tape(s: &LoopStatus) -> LoopLook {
    if s.state == LoopState::Empty {
        return LoopLook::default();
    }
    // The first take has no length yet: the scale is the longest one there can be.
    let length = if s.length_s > 0.0 { s.length_s } else { LoopLook::default().length };
    let layers = (0..s.layers).map(|i| s.sounding.get(i).map_or_else(Vec::new, |spans| spans.to_vec())).collect();
    let first = (s.state == LoopState::Recording && s.position_s > 0.0).then_some((0.0, s.position_s));
    let take = first.or(s.take_from_s.zip(s.take_s));
    LoopLook { length, at: s.position_s, on: s.state != LoopState::Stopped, layers, undone: s.undone, take }
}

/// The lettering of the row under Pulse, the least the page has.
const ROW_PX: f32 = 15.0;

/// The place of Pulse and, under it, of the row with the signal path while a mode has the place of its
/// controls. With no room for Pulse at its own height, where its lettering is the least the page has, both
/// go up and down to the lines round the place.
fn over_a_row(place: Place) -> (Rect, Rect) {
    let inner = place.inner();
    let line = inner.bottom() - 22.0;
    if line - 2.0 - inner.top() >= PLATE.y {
        return (inner.with_max_y(line - 2.0), inner.with_min_y(line));
    }
    let all = inner.with_min_y(place.rect.top()).with_max_y(place.rect.bottom());
    let line = all.bottom() - 20.0;
    (all.with_max_y(line), all.with_min_y(line))
}

impl Ps3300App {
    /// Stage, over the whole window.
    pub(super) fn stage_view(&mut self, ui: &mut Ui, status: &EngineStatus, live: &HardwarePatch, worker: &WorkerStatus, now: u64) {
        let policy = self.engine.policy_status();
        let waits = self.stage_switch.waits_for().cloned();
        let lit = match lit_mode(policy.as_ref(), self.stage_switch.mode(), self.stage_switch.run().is_some() || waits.is_some()) {
            // Stopped with a key down, a sentence has the synth until the lift, though the switch is off.
            StageMode::Off if policy.is_some() && self.stage_switch.sentence_rests() => StageMode::Sentence,
            lit => lit,
        };
        #[cfg(test)]
        let (lit, waits) = self.stage_page.test_waits.map_or((lit, waits), |mode| (mode, Some(WaitsFor::SynthRead)));
        if lit == StageMode::Vocoder {
            self.vocoder_upkeep(ui.ctx());
        }
        let (sent, own) = self.keys_held(status);
        let at = self.player(status, live, worker, now, (lit, policy.as_ref(), waits.as_ref()), (sent, own));
        let room = ui.max_rect();
        let answer = stage_play::page(ui, room, &at);
        if let Some(place) = answer.place {
            self.view_in(ui, (place, answer.free), (status, live, now), (sent, own), &at.looped);
        }
        ui.advance_cursor_after_rect(room);
        self.do_asks(ui.ctx(), answer.asks, &at);
        if self.stage && self.stage_page.setup {
            self.review_clear(ui.ctx(), &at.looped);
            self.recording_comparison(ui.ctx());
        } else {
            self.compare_recordings(false);
        }
        if lit == StageMode::Vocoder {
            let ctx = ui.ctx().clone();
            self.voices_window(&ctx, at.spread);
        }
        #[cfg(test)]
        {
            self.stage_page.drawn = Some(at);
        }
    }

    // ----- what it is drawn from ----------------------------------------------

    /// The page's state in this frame.
    fn player(
        &mut self,
        status: &EngineStatus,
        live: &HardwarePatch,
        worker: &WorkerStatus,
        now: u64,
        (lit, policy, waits): (StageMode, Option<&PolicyStatus>, Option<&WaitsFor>),
        (sent, own): ([u128; 3], [u128; 3]),
    ) -> Player {
        let at = Instant::now();
        let linked = status.connection.is_connected();
        let key = sing_key(self.stage_switch.key_set(), policy.and_then(|p| p.sing_key_found.as_deref()));

        // The record of the run, read once: the face and the speeds are one tick's.
        let source = Source::of(lit, policy.is_some()).filter(|_| self.stage_page.reads_live(lit));
        let reading = self.stage_page.live.read(source, &self.engine, &self.hub, self.guard_server.as_ref(), at);
        let settled = self.stage_page.live.settled(reading.as_ref(), lit, linked, at);
        // SING's key is known before there is a record.
        let look = settled.or_else(|| (lit == StageMode::Sing).then(|| Look::Sing(SingLook { out: outside(key), ..Default::default() })));
        let energy = reading.as_ref().and_then(Reading::energy);
        let speeds = reading.as_ref().map_or([None; 3], Reading::speeds);

        // With no synth nothing plays the keys, and the page says that.
        let keys_down = std::array::from_fn(|p| if linked { sent[p] | own[p] } else { 0 });
        let analog = self.stage_switch.articulation();
        let synth = if analog.is_some() { self.hub.instrument_return() } else { self.hub.input(Role::Synth) };
        let sound = self.stage_page.sound.look(synth.as_ref(), &Playing::of(keys_down, live), at);
        #[cfg(test)]
        let sound = self.stage_page.test_heard.unwrap_or(sound);
        let mic = self.stage_mic(policy, at);
        let volumes = mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc));
        self.stage_page.live.shows(
            Shown {
                look: look.clone(),
                dials: [energy.or(speeds[0]), speeds[1], speeds[2]],
                volumes,
                keys: std::array::from_fn(|p| sent[p] | own[p]),
                heard: mic.as_ref().is_some_and(|m| m.heard),
            },
            at,
        );

        let looped = self.loop_status();
        let empty = looped.state == LoopState::Empty;
        if looped.problem.is_none() || empty != self.stage_page.loop_empty {
            self.stage_page.loop_read = None;
        }
        self.stage_page.loop_empty = empty;

        let on_page = self.held.sounding().iter().chain(self.stage_switch.keys_on_screen()).chain(self.performances.keys_on_screen());
        let mut held = if linked { status.keyboard_notes_seen.held.iter().chain(on_page).copied().collect() } else { Vec::new() };
        held.sort_unstable();
        held.dedup();
        // The patch plays on: why the mode before it stopped has had its time.
        if self.stage_page.pressed(&held) && lit == StageMode::Off && self.stage_switch.problem().is_some_and(|why| why.contains(" stopped: ")) {
            self.problem_read();
        }
        let heard = mic.as_ref().is_some_and(|m| m.heard);
        let spoke = self.stage_page.follow_run(policy, heard, &self.hub);
        let voice_first = policy.is_some_and(|p| p.keys_wait_for_voice);
        let trouble = self.trouble(worker, &looped, linked, lit, policy, waits);
        let news = self.news(now, &trouble);
        let going = self.recorder.going();
        let (whole, print, color) = self.record_line();
        let wrong = color == WARN_ORANGE;
        let take = going.is_some().then(|| (whole.clone(), wrong));
        let beat = self.engine.servo_status().map(|s| beat_line(&s, now));
        // An agent's take says whose it is.
        let standing = match (&going, wrong) {
            (Some(_), true) => Some((print, true)),
            (Some(_), false) if whole.starts_with("An assistant") => Some((whole, false)),
            _ => beat.as_ref().map(|(says, _)| (format!("Assistant's beat: {says}"), false)),
        };
        let control = self.engine.control_status();
        let plays = match policy {
            Some(p) if !p.from_window => Plays::AgentsMode,
            _ if control.lease.is_some() => Plays::Agent,
            _ => Plays::Person,
        };
        // A sound read from the synth is named by where it was read (`synth_sound_title`): here by its own
        // name.
        let patch = self.engine.read(|s| s.assistant_banner.patch_name.clone());
        let patch = patch.strip_prefix("Synth edit buffer").map_or(patch.clone(), |name| match name.trim_start_matches(": ") {
            "" => "The synth's own".into(),
            name => name.into(),
        });
        // An agent's policy that is none of the modes stands under its own name.
        let patch = policy.filter(|_| lit == StageMode::Off).map_or(patch, |p| p.name.replace('_', " "));
        let words = self.words_out(lit, at);
        let monitor = if lit == StageMode::Vocoder { self.hub.vocoder_monitor() } else { Default::default() };
        #[cfg(test)]
        let monitor = self.stage_page.test_monitor.clone().filter(|_| words.to != WordsTo::Calls).unwrap_or(monitor);
        let mut set = self.set(lit, live, at);
        // Dials are settings. Signal triangles and gate feedback still follow the level.
        if let Some(channels) = self.engine.read(|s| s.channels_under_run()) {
            set.volumes = channels.map(|c| f32::from(c.set));
        }
        let setup = self.stage_page.setup.then(|| self.set_up(status, policy, lit, mic.as_ref(), volumes, now)).map(|s| SetUp { take, beat, ..s });
        let mut player = Player {
            mode: lit,
            // A pending switch takes priority even if the previous run
            // is still releasing. An unrelated warning cannot hide it.
            on_leave: if waits.is_some() {
                stage_play::OnLeave::CancelStart
            } else if self.stage_switch.mode() != StageMode::Off && self.stage_switch.run().is_some()
                && policy.is_some_and(|p| p.from_window)
            {
                stage_play::OnLeave::KeepMode
            } else {
                stage_play::OnLeave::Panel
            },
            witness_scale: (linked && lit == StageMode::Witness).then(|| {
                use ps3300_core::codec::{Codec, OctaveFootage, ParamValue};
                [0, 1, 2].map(|p| {
                    let cc = live.get(CcTarget::Panel(p), ps3300_core::cc::panel::SG_SCALE);
                    OctaveFootage::decode(cc, Codec::Selector(4))
                })
            }),
            analog,
            private_instrument: analog.is_some() && synth.is_some(),
            sending_instrument: analog.is_some() && self.hub.sending_instrument(),
            patch: if patch.is_empty() { "Init patch".into() } else { patch },
            linked,
            simulator: status.demo || (!status.midi_enabled && self.engine.midi_refusal().is_none()),
            trouble,
            plays,
            custom_run: policy.filter(|p| !p.from_window && lit == StageMode::Off).map(|p| stage_play::CustomRun {
                elapsed: elapsed(p, now),
                changes: p.ccs_sent,
                keys: match rings::notice(status, self.rings.keys.missed) {
                    Some((_, why)) if linked && !self.rings.keys.missed => Err(("Waiting for MIDI routing", why)),
                    Some(problem) => Err(problem),
                    None => Ok(keys_down),
                },
            }),
            lease: control_tip(&control).unwrap_or_default(),
            news,
            standing,
            // A custom agent policy has no Stage button. Off in that case
            // does not mean the keyboard is free to take over the patch.
            plays_here: policy.map_or(lit == StageMode::Off, |p| p.from_window),
            forgotten: held.is_empty()
                && (status.keyboard_notes_seen.forgotten.as_ref().is_some_and(KeysForgotten::may_be_down)
                    || if lit == StageMode::Off { self.held.waits_for_a_press() } else { self.stage_switch.waits_for_a_press() }),
            held,
            no_mic: match self.stage_switch.without_mic() {
                _ if self.stage_switch.opening_mic() => NoMic::Opening,
                Some(why) => NoMic::Missing(why.to_string()),
                None => NoMic::Closed,
            },
            voice: mic.as_ref().map(|m| m.over_db),
            spread: policy.filter(|p| lit == StageMode::Vocoder && p.name == "vocoder" && waits.is_none())
                .and_then(|p| p.voice_spread),
            heard,
            sound: sound.level_dbfs,
            quiet: sound.nothing,
            voice_first,
            // An agent's policy may write no volume before the first word, and until then the keys sound.
            // From then on it goes by the voice, whatever the volumes are in this moment.
            waits: voice_first && !heard && (spoke || volumes == [0; 3]),
            rests: lit == StageMode::Sentence && (self.stage_switch.sentence_rests() || self.stage_switch.sentence_ends_by_itself()),
            // The saver holds the live patch itself under its caps, so what stands there is what goes out.
            sent: std::array::from_fn(|p| Sent { volume: cc_to_unit(volumes[p]) as f32, on: live.get(CcTarget::Mixer, mixer::CH_ON[p]) >= 64 }),
            look,
            energy,
            phrase: None,
            lifting_chord: false,
            // A run goes on without a synth, and then nothing sings.
            sung: if linked { self.stage_page.live.sung().to_vec() } else { Vec::new() },
            speeds,
            sing_key: key.filter(|_| policy.is_some()).map(|k| k.label()),
            words,
            monitor,
            call_private: lit == StageMode::Vocoder && self.hub.call_private(),
            looped,
            take_s: going.as_ref().map(|g| g.elapsed.as_secs_f32()),
            next_take_mic: self.stage_switch.record_mic_set(),
            busy: !self.recorder_free(going.as_ref()),
            set,
            view: self.stage_page.view,
            setup,
            shut: [None; 3],
        };
        player.shut = self.stage_page.reasons.stood(words::why_shut(&player), at);
        player.phrase = player.live_phrase(|| self.guard_server.as_ref()?.job_json(self.stage_switch.run()?));
        player.lifting_chord = self.stage_page.lifting_chord(
            &player, self.stage_switch.run(), &status.keyboard_notes_seen, self.stage_switch.keys_on_screen(),
        );
        player
    }

    /// The microphone, while it is open, and the voice in it as the run reads it.
    fn stage_mic(&mut self, policy: Option<&PolicyStatus>, now: Instant) -> Option<Mic> {
        #[cfg(test)]
        if self.stage_page.test_mic.is_some() {
            return self.stage_page.test_mic.clone();
        }
        let input: Arc<HubInput> = self.hub.input(Role::Mic).filter(|i| i.is_live())?;
        let over_db = policy.and_then(|p| p.voice_over_gate_db).unwrap_or(NO_VOICE_DB);
        Some(Mic { name: format!("{}, channel {}", input.device, input.channel + 1), over_db, heard: self.stage_page.live.hears(over_db, now) })
    }

    /// The keys sent to each panel, from the send log, and those held on the synth's own keyboard. The
    /// page's reading of the synth's input and the KEYS view both go by these.
    pub(super) fn keys_held(&self, status: &EngineStatus) -> ([u128; 3], [u128; 3]) {
        let sent = self.rings.keys.panels(status.layout);
        #[cfg(test)]
        let sent = self.rings.test_sent.as_ref().map_or(sent, |s| [0, 1, 2].map(|i| rings::key_bits(&s[i])));
        (sent, rings::own_keys(&status.keyboard_notes_seen.held, status.layout))
    }

    /// What keeps the page from playing. A refusal stands until it is read, an alarm until it is over,
    /// and both come before a wait: with an alarm nothing here may reach the synth.
    fn trouble(&self, worker: &WorkerStatus, looped: &LoopStatus, linked: bool, lit: StageMode, policy: Option<&PolicyStatus>, waits: Option<&WaitsFor>) -> Trouble {
        let mut lines = self.safety_lines(worker);
        let alarms = lines.len();
        if let Some(t) = &self.stage_page.level_stop {
            use ps3300_audio::guard::StopOutcome;
            let single_line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
            let mode = single_line(t.job.trim_start_matches("run_policy ")).to_uppercase();
            let outcome = match &t.panic {
                StopOutcome::Pending => "PANIC not confirmed yet.".into(),
                StopOutcome::NotConfirmed(_) => "PANIC not confirmed.".into(),
                _ => t.panic.said(),
            };
            // Keep the action visible even with long device names and other standing alarms.
            lines.insert(0, format!(
                "Peak {:.1} dBFS. Guard accumulated {} ms above {:.1} dBFS.\nLower TOTAL VOLUME. Check the interface input gain.\n{outcome}",
                t.level_dbfs, t.over_ms, t.ceiling_dbfs,
            ));
            let mut detail = format!("{mode} stopped. {} input {}.", single_line(&t.device), t.input_channel);
            if let StopOutcome::NotConfirmed(why) = &t.panic {
                detail.push(' ');
                detail.push_str(&single_line(why));
            }
            lines.push(detail);
        }
        let of_loop = looped.problem.clone().filter(|why| self.stage_page.loop_read.as_ref() != Some(why));
        for line in [self.stage_switch.problem().map(str::to_string), self.refusal.clone(), of_loop].into_iter().flatten() {
            if !lines.contains(&line) && !self.stage_page.already_shown(&line) {
                lines.push(line);
            }
        }
        if let Some(first) = lines.first() {
            let title = if alarms > 0 { "WARNING" } else if self.stage_page.level_stop.is_some() { "LEVEL GUARD" } else { titled_by(first) };
            return Trouble::Refused { title, dismiss: lines.len() > alarms, lines };
        }
        match waits {
            _ if !linked => Trouble::NoSynth,
            Some(w) if w.is_long() => Trouble::Waiting(w.short()),
            Some(w) => Trouble::Starting(w.short()),
            None if lit != StageMode::Off && policy.is_none() => Trouble::Starting("the mode is starting".into()),
            None => Trouble::None,
        }
    }

    /// The newest notice for as long as it is new, unless it stands as a refusal already.
    fn news(&self, now: u64, trouble: &Trouble) -> Option<String> {
        let (text, at) = self.notice.as_ref()?;
        let stands = matches!(trouble, Trouble::Refused { lines, .. } if lines.contains(text));
        (now.saturating_sub(*at) < NOTICE_MS && !stands && !self.stage_page.already_shown(text)).then(|| text.clone())
    }

    /// Where VOCODER's words play. The outputs are listed only while the page names one.
    fn words_out(&mut self, lit: StageMode, now: Instant) -> WordsOut {
        if lit == StageMode::Vocoder {
            self.stage_page.outputs.look(home_of(&self.engine).as_ref(), now);
        }
        let (hear, picked) = self.stage_switch.words_set();
        let input = self.hub.input(Role::Synth).map(|i| i.device.clone()).or_else(|| self.stage_switch.synth_input_set());
        let outputs = &self.stage_page.outputs;
        let named = |want: &str| outputs.names.iter().find(|n| *n == want).cloned();
        // A fallback is still the interface step of the cycle. Treating it
        // as the computer step would overwrite the previous computer choice.
        if !hear || self.stage_page.via != picked {
            self.stage_page.via = None;
        }
        let interface = self.stage_page.via.clone().or_else(|| {
            input.filter(|n| !n.contains(DEFAULT_DEVICE) && (picked.as_ref() == Some(n) || outputs.names.contains(n)))
        });
        let to = match (&picked, &interface) {
            _ if !hear => WordsTo::Calls,
            (Some(out), Some(i)) if out == i => {
                if lit == StageMode::Vocoder { self.stage_page.via.clone_from(&picked); }
                WordsTo::Synth
            }
            _ => WordsTo::Computer,
        };
        // This is the selector. Only the watcher's report names the live output.
        let own = if to == WordsTo::Computer { picked } else { self.stage_page.before.clone() };
        let computer = own.as_deref().and_then(named).or_else(|| outputs.macos.clone()).unwrap_or_else(|| THIS_COMPUTER.into());
        // An interface that is this computer's output already is not a second place.
        let synth = interface.filter(|i| to == WordsTo::Synth || *i != computer);
        WordsOut { to, computer, synth }
    }

    /// The page asks for the words to play at `to`. It is saved with the settings.
    fn send_words(&mut self, to: WordsTo, now: &WordsOut) {
        let (_, picked) = self.stage_switch.words_set();
        if now.to == WordsTo::Computer {
            self.stage_page.before.clone_from(&picked);
        }
        match (to, &now.synth) {
            (WordsTo::Synth, Some(interface)) => self.stage_switch.set_words(true, Some(interface.clone())),
            (WordsTo::Synth, None) => tracing::warn!("Stage: the words stay where they are, since the synth's interface has no output"),
            (WordsTo::Computer, _) => self.stage_switch.set_words(true, self.stage_page.before.clone()),
            (WordsTo::Calls, _) => self.stage_switch.set_words(false, picked),
        }
    }

    /// The voices VOCODER can speak with, what each is, and its dials: the built-in ones, then the kept.
    fn vocoder_voices(&self) -> Vec<(String, String, ps3300_core::voice_mix::VoiceMix)> {
        let built_in = VocoderCharacter::ALL.into_iter().map(|c| (c.label().to_string(), c.hint().to_string(), c.mix()));
        built_in.chain(self.stage_switch.voices().into_iter().map(|v| (v.name, "A voice you kept".to_string(), v.mix))).collect()
    }

    /// Where the page's controls stand.
    fn set(&mut self, lit: StageMode, live: &HardwarePatch, now: Instant) -> Set {
        let switch = &mut self.stage_switch;
        let (voice, sloppy, key) = (switch.voice_set(), switch.sloppy_set(), switch.key_set());
        let mut set = Set {
            sensitivity_db: switch.sensitivity_db(),
            sloppy_pct: if sloppy.on { f32::from(sloppy.amount_pct) } else { 0.0 },
            voice,
            talkbox_panels: usize::from(switch.panels_set()),
            characters: Vec::new(),
            about: Vec::new(),
            unread: Vec::new(),
            character: None,
            other: ("Your own".into(), "A voice of your own, from the dials".into()),
            pending_character: None,
            chirp_chord_size: lit == StageMode::Chirp && switch.chirp_chord_size,
            key,
            quick: switch.chords_set() == SingChords::Quick,
            corrected: switch.pitch_set() == SingPitch::Corrected,
            volumes: mixer::CH_VOLUME.map(|cc| f32::from(live.get(CcTarget::Mixer, cc))),
        };
        match lit {
            StageMode::Vocoder => {
                let voices = self.vocoder_voices();
                set.character = voices.iter().position(|(_, _, mix)| *mix == voice);
                if set.character.is_none() && let Some((name, cue)) = self.live_voice_name(voice) {
                    let cue = if voice.voice_spread { "Hold a steady vowel to spread CENTER and RIGHT" } else { cue };
                    set.other = (name.into(), cue.into());
                }
                (set.characters, set.about) = voices.into_iter().map(|(name, about, _)| (name, about)).unzip();
            }
            StageMode::Chirp => {
                let (rows, was) = (switch.characters(now), switch.character_set());
                set.other = cast::plays(&rows, &was);
                let selected = cast::resolve(&rows, &was).map(|r| r.name.clone());
                let (read, unread): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.syllables.is_ok());
                set.character = read.iter().position(|r| Some(&r.name) == selected.as_ref());
                set.pending_character = switch.pending_character(&was, set.character.is_some());
                set.about = read.iter().map(cast::about).collect();
                set.characters = read.into_iter().map(|r| r.name).collect();
                set.unread = unread.iter().map(|r| (r.name.clone(), cast::about(r))).collect();
            }
            _ => {}
        }
        set
    }

    /// What SET UP shows.
    fn set_up(&self, status: &EngineStatus, policy: Option<&PolicyStatus>, lit: StageMode, mic: Option<&Mic>, volumes: [u8; 3], now: u64) -> SetUp {
        let waiting = home_of(&self.engine).map(|h| h.waiting()).unwrap_or_default();
        let waits = |role: Role| waiting.iter().find(|w| w.input == role.name()).map(|w| format!("waiting for {}", w.device));
        let opens = mic.is_none() && !self.stage_switch.opening_mic();
        let mic = match mic {
            Some(m) => m.name.clone(),
            None if !opens => "opening".into(),
            None if let Some(w) = waits(Role::Mic) => w,
            None if policy.is_some() => "closed".into(),
            None => "closed. A mode opens it too".into(),
        };
        let synth = self.hub.input(Role::Synth).filter(|i| i.is_live());
        let synth_open = synth.is_some();
        let synth_input = synth.map(|i| format!("{}, channel {}", i.device, i.channel + 1)).or_else(|| waits(Role::Synth)).unwrap_or_else(|| "closed. SETTINGS picks it".into());
        let run = policy.filter(|_| lit != StageMode::Off);
        let echo_set = self.stage_switch.echo_set();
        let echo = policy.and_then(|p| p.echo);
        let (echo_whole, echo_warns) = echo_ui::reading(echo, synth_open, &echo_set);
        let latency = latency_chip(policy);
        let keys = keys_chip(&status.keyboard_notes_seen, policy, volumes, now);
        let meter = self.stage_switch.meter_set();
        let board = self.scenes_near();
        SetUp {
            leaf: self.stage_page.leaf,
            mic,
            mic_opens: opens,
            learned: run.map_or("it learns your voice while a mode runs".into(), |r| learned_line(r.voice_trim_db)),
            synth_input,
            echo: echo_set.preset,
            echo_level: echo.filter(|_| synth_open).map(|e| echo_ui::share(e.against_voice_db)),
            echo_from: echo_ui::share(ps3300_audio::echo::AUTO_ON_DB),
            echo_says: echo_ui::reading_short(echo, synth_open, &echo_set),
            echo_whole,
            echo_warns,
            latency: match latency.text.trim_start_matches("LATENCY ") {
                "-" => "timed while a mode runs".into(),
                ms => ms.to_string(),
            },
            latency_tip: latency.tip,
            latency_warns: latency.color == WARN_ORANGE,
            ran: policy.map(|p| (elapsed(p, now), elapsed_tip(p))),
            last_key: Some(keys.text.trim_start_matches("KEYS ").to_string()),
            keys_tip: keys.tip,
            counts: run.filter(|_| meter.on()).and_then(|r| r.sing_beat).map(|b| format!("{b} of {}", meter.beats)),
            clock: self.clock_line().map(|(tempo, from)| format!("{}. {from}", tempo.trim_start_matches("CLOCK "))),
            beat: None,
            scenes: board.names,
            scene_modes: board.modes,
            scene: board.on,
            coming: board.coming,
            scene_name: self.scenes.name.clone(),
            loop_db: self.stage_switch.loop_level_set(),
            mic_track: self.stage_switch.record_mic_set(),
            last_take: self.recorder.last_name(),
            take: None,
            order: self.rings.order,
            beats: meter.beats,
            bpm: f32::from(meter.bpm),
            bpm_played: f32::from(self.stage_switch.meter_played().bpm),
        }
    }

    // ----- the views in the face's place ----------------------------------------

    /// Show `view` in the face's place. The rings are told, which read their corrections again.
    pub(super) fn choose_view(&mut self, view: View) {
        self.stage_page.pulse.clear_reading();
        self.stage_switch.let_go_push();
        self.stage_page.view = view;
        if self.rings.open != (view == View::Rings) {
            self.rings.toggle();
        }
    }

    /// The view chosen, in `place`, and what goes with it in `free`.
    fn view_in(&mut self, ui: &mut Ui, (place, free): (Place, Option<Rect>),(status, live, now): (&EngineStatus, &HardwarePatch, u64), held: ([u128; 3], [u128; 3]), looped: &LoopStatus) {
        let rect = place.inner();
        let ink = Ink::stage(place.k, place.big);
        match self.stage_page.view {
            View::Pulse => {
                let mut pulse = std::mem::take(&mut self.stage_page.pulse);
                let (plate, path) = free.map_or_else(|| over_a_row(place), |free| (rect, free));
                self.pulse_view(&mut pulse, ui, plate);
                self.stage_page.pulse = pulse;
                let mut place_of_path = ui.new_child(UiBuilder::new().id_salt("signal path").max_rect(path));
                heard_return::in_brief(&mut place_of_path, if place.big { 20.0 } else { ROW_PX }, free.is_some());
            }
            View::Face => {}
            View::Loop => {
                let pen = Pen { painter: ui.painter_at(rect), origin: rect.center(), ps: 1.0, s: 1.0, dx: 0.0, dy: 0.0, overview: false };
                figures::tape(&pen, rect.height() / 2.0, &tape(looped));
            }
            View::Rings => {
                let now = self.read_rings(status, live, now);
                self.rings_view(ui, rect, &now, ink);
            }
            View::Glass => self.glass_view(ui, rect, live, now, ink),
            View::Vowels => self.vowels_view(ui, rect, live, ink),
            View::Keys => self.keys_view(ui, rect, status, held, now, ink),
        }
    }

    /// The rings as they stand now.
    fn read_rings(&mut self, status: &EngineStatus, live: &HardwarePatch, now: u64) -> Rings {
        let input = self.hub.input(Role::Synth).filter(|i| i.is_live());
        let engine = self.engine.clone();
        let frame = rings::Frame { engine: &engine, status, patch: SemanticPatch::from_hardware(live), now, level_dbfs: input.map(|i| i.level_dbfs(0.05)) };
        let reading = rings::read(&mut self.rings, &frame, || super::window_corrections(&engine, self.lab.profiles.as_ref()));
        let words = reading.words();
        Rings { reading, words }
    }

    /// The rings at the left of `rect`, and what they say beside them: the beat, each panel's tuning, the
    /// keys, and the rate heard while something measures one.
    fn rings_view(&self, ui: &mut Ui, rect: Rect, now: &Rings, ink: Ink) {
        let r = rect.height() / 2.0;
        rings::figure(ui, &self.rings, &now.reading, rect.left_center() + vec2(r, 0.0), r);
        let beside = Rect::from_min_max(rect.left_top() + vec2(2.0 * r + ink.l(8.0), 0.0), rect.right_bottom());
        let words = &now.words;
        let mut lines: Vec<(String, f32, Color32, String)> = vec![
            (words.beat.text.clone(), 14.0, SILK, format!("{}\n\n{}", words.beat.hover, rings::ABOUT)),
            (words.beat.note.clone(), 11.0, SILK_SOFT, words.beat.hover.clone()),
        ];
        for (name, p) in PANEL_NAMES.iter().zip(&words.panels) {
            lines.push((format!("{name} {}", p.text), 11.0, SILK, format!("{name}: {}\n{}", p.note, p.hover)));
        }
        if !words.keys.text.is_empty() {
            lines.push((words.keys.text.clone(), 11.0, SILK, format!("{}\n{}", words.keys.note, words.keys.hover)));
        }
        if !words.heard.text.is_empty() {
            lines.push((format!("heard {}", words.heard.text), 11.0, SILK, format!("{}\n{}", words.heard.note, words.heard.hover)));
        }
        if let Some((short, whole)) = now.reading.notice {
            lines.push((short.to_string(), 11.0, WARN_ORANGE, whole.to_string()));
        }
        ui.scope_builder(UiBuilder::new().max_rect(beside), |ui| {
            ui.spacing_mut().item_spacing.y = ink.l(4.0);
            for (text, px, color, hover) in lines.into_iter().filter(|(text, ..)| !text.is_empty()) {
                ui.add(egui::Label::new(RichText::new(text).font(ink.words(px)).color(color)).wrap()).on_hover_text(hover);
            }
        });
    }

    // ----- what a hand asks for -------------------------------------------------

    fn review_clear(&mut self, ctx: &egui::Context, status: &LoopStatus) {
        let Some(mut review) = self.stage_page.clear_review.take() else { return };
        if !review.matches(status, self) {
            self.say("The loop changed. Clear was canceled.", false);
            return;
        }
        review.seen.take_s = status.take_s;
        review.seen.take_from_s = status.take_from_s;
        let mut open = true;
        let (mut cancel, mut clear) = (false, false);
        egui::Window::new("Loop")
            .id(egui::Id::unique("review clear loop"))
            .order(super::VIEW_ORDER)
            // Leave Stop and Keep on the right within reach during review.
            .anchor(egui::Align2::CENTER_CENTER, vec2(-ctx.content_rect().width() * 0.25, 0.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| (cancel, clear) = review.show(ui));
        if !open || cancel {
            return;
        }
        if !clear {
            self.stage_page.clear_review = Some(review);
        } else if review.matches(&self.loop_status(), self) {
            self.do_loop(LoopDo::Clear, Instant::now(), "the window");
        } else {
            self.refuse("The loop changed. Review it again before clearing.");
        }
    }

    fn do_asks(&mut self, ctx: &egui::Context, asks: Vec<Ask>, at: &Player) {
        let (mut key, mut resting) = (None, None);
        for ask in asks {
            if !matches!(ask, Ask::Key(_) | Ask::Resting(_) | Ask::LoopLevel(_)) {
                self.stage_page.clear_review = None;
            }
            match ask {
                Ask::Push(value) => self.stage_switch.press_push(value),
                Ask::Key(k) => key = Some(k),
                Ask::Resting(k) => resting = Some(k),
                Ask::Panic => self.panic(),
                Ask::Leave => self.leave_stage(),
                Ask::OpenMic => self.stage_switch.open_mic(),
                Ask::SetUp(open) => {
                    self.stage_switch.let_go_push();
                    self.stage_page.setup = open;
                }
                Ask::Leaf(leaf) => self.stage_page.leaf = leaf,
                Ask::Mode(mode) => self.press_mode(mode, at.mode),
                Ask::Loop(LoopAsk::Keep) => {
                    if let Err(e) = self.recorder.keep_loop(self.loop_desk()) {
                        self.refuse(format!("Recorder: {e}"));
                    }
                }
                Ask::LoopPress => self.do_loop(LoopDo::Press, Instant::now(), "the window"),
                Ask::Loop(LoopAsk::Stop) => self.do_loop(LoopDo::Stop, Instant::now(), "the window"),
                Ask::Loop(LoopAsk::Undo) => self.do_loop(LoopDo::Undo, Instant::now(), "the window"),
                Ask::Loop(LoopAsk::Redo) => self.do_loop(LoopDo::Redo, Instant::now(), "the window"),
                Ask::Loop(LoopAsk::Clear) => {
                    self.stage_page.clear_review = self.hub.looper().map(|deck| ClearReview {
                        deck: Arc::downgrade(&deck),
                        seen: at.looped.clone(),
                        panic: self.engine.panic_count(),
                    });
                }
                Ask::LoopLevel(db) => self.stage_switch.set_loop_level(db),
                Ask::Record => self.press_record(),
                Ask::KeepLastMinute => self.press_keep(),
                Ask::ShowFiles => self.show_files(),
                Ask::CompareTakes => self.compare_recordings(true),
                Ask::MicTrack(on) => self.stage_switch.set_record_mic(on),
                Ask::Dismiss => self.dismiss(at),
                Ask::Settings => crate::settings_ui::ask_to_open(ctx),
                Ask::Sensitivity(db) => self.move_sensitivity(db),
                Ask::Sloppy(pct) => {
                    let mut set = self.stage_switch.sloppy_set();
                    // Off keeps the amount, for the ones that ask for it by its switch.
                    set.on = pct > 0.0;
                    if set.on {
                        set.amount_pct = pct as u8;
                    }
                    self.stage_switch.set_sloppy(set);
                }
                Ask::Volume(p, v) => {
                    let label = format!("Mixer CH-{} VOLUME", p + 1);
                    self.apply_edits(vec![Edit { target: CcTarget::Mixer, cc: mixer::CH_VOLUME[p], value: v as u8, discrete: false, label }]);
                }
                Ask::Voice(dial, v) => {
                    let mix = self.stage_switch.voice_set();
                    let mut values = mix.values();
                    values[dial] = v as i8;
                    self.stage_switch.blend = None;
                    self.stage_switch.set_voice(mix.with(values));
                }
                Ask::Voices => self.stage_page.voices = !self.stage_page.voices,
                Ask::ChirpChordSize(on) => self.stage_switch.set_chirp_chord_size(on),
                Ask::Character(i) => match at.mode {
                    StageMode::Vocoder => {
                        if let Some((_, _, mix)) = self.vocoder_voices().get(i) {
                            self.stage_switch.blend = None;
                            self.stage_switch.set_voice(*mix);
                        }
                    }
                    _ => {
                        if let Some(name) = at.set.characters.get(i) {
                            self.stage_switch.set_character(name);
                        }
                    }
                },
                Ask::Words(to) => self.send_words(to, &at.words),
                Ask::Panels(n) => self.stage_switch.set_panels(n as u8),
                Ask::SingKey(key) => self.stage_switch.set_key(key),
                Ask::Quick(on) => self.stage_switch.set_chords(if on { SingChords::Quick } else { SingChords::Steady }),
                Ask::Corrected(on) => self.stage_switch.set_pitch(if on { SingPitch::Corrected } else { SingPitch::Sung }),
                Ask::Beats(beats) => {
                    let mut set = self.stage_switch.meter_set();
                    set.beats = beats;
                    self.stage_switch.set_meter(set);
                }
                Ask::Bpm(bpm) => {
                    let mut set = self.stage_switch.meter_set();
                    set.bpm = bpm as u16;
                    self.stage_switch.set_meter(set);
                }
                Ask::Echo(preset) => {
                    let mut set = self.stage_switch.echo_set();
                    set.preset = preset;
                    self.stage_switch.set_echo(set);
                }
                Ask::View(view) => self.choose_view(view),
                Ask::Order(order) => self.rings.order = order,
                Ask::Scene(i) => {
                    if let Some(name) = at.setup.as_ref().and_then(|s| s.scenes.get(i)) {
                        self.change_to_scene(name);
                    }
                }
                Ask::SceneName(name) => self.scenes.name = name,
                Ask::SaveScene => self.press_save_scene(),
                Ask::SetList => self.scenes.open = !self.scenes.open,
            }
        }
        // As the page stands after all that was asked: a mode chosen in this frame has the keys now.
        let mode = if self.stage && self.stage_switch.mode() == StageMode::Off { at.mode } else { self.stage_switch.mode() };
        self.page_keys(key.filter(|_| self.stage), mode, ctx.input(|i| i.focused));
        if let Some(k) = resting {
            // Known to both, so that the page says to press it again.
            self.held.played_elsewhere(&[k]);
            self.stage_switch.keys_rest(&[k]);
        }
    }

    /// The key held on the page's own keyboard while `mode` has it, or none: every key that is down
    /// there goes through here, each frame, to the patch or to the mode's run. The one that does not
    /// play it is told of it all the same, so that a key still down as a mode starts or ends is not
    /// struck by itself. Without the focus both let go: a finger that comes up is not seen here.
    fn page_keys(&mut self, key: Option<u8>, mode: StageMode, focused: bool) {
        if !focused {
            self.let_go_keys();
            self.stage_switch.let_go_keys();
            return;
        }
        let keys: Vec<u8> = key.into_iter().collect();
        self.stage_switch.press_keys(&keys);
        if mode == StageMode::Off && !self.stage_switch.sentence_has_keys() {
            self.hold_keys(keys);
        } else {
            self.let_go_keys();
            self.held.played_elsewhere(&keys);
        }
    }

    /// Let go of the keys the window holds of the patch; those a mode plays are
    /// [`StageSwitch::let_go_keys`](super::stage_switch::StageSwitch::let_go_keys)'s. One still under the
    /// finger is silent until it is pressed again, also where the mode chosen over it does not start.
    pub(super) fn let_go_keys(&mut self) {
        let held = self.held.mute();
        if !held.is_empty() {
            self.hold_keys(held);
        }
    }

    /// Back to the front panel, by the button or the shortcut. A mode that runs goes on, and one that
    /// waits to start is given up ([`StageSwitch::leave`](super::stage_switch::StageSwitch::leave)).
    pub(super) fn leave_stage(&mut self) {
        self.stage_page.clear_review = None;
        self.compare_recordings(false);
        self.stage_page.pulse.clear_reading();
        self.stage = false;
        self.stage_switch.let_go_push();
        self.let_go_keys();
        self.stage_switch.let_go_keys();
        if let Some(said) = self.stage_switch.leave(Instant::now()) {
            self.notify(said);
        }
    }

    /// Why a mode ended or did not start has been read. Its text is the newest notice too, and would
    /// stand on as that.
    fn problem_read(&mut self) {
        if self.stage_switch.problem().is_some_and(|why| self.notice.as_ref().is_some_and(|(text, _)| text == why)) {
            self.notice = None;
        }
        self.stage_switch.dismiss();
    }

    /// The button of `mode`, pressed while `lit` is on.
    fn press_mode(&mut self, mode: StageMode, lit: StageMode) {
        self.stage_page.level_stop = None;
        let policy = self.engine.policy_status();
        let agents = policy.as_ref().is_some_and(|p| !p.from_window);
        // A mode that waits for an agent to let go is lit, and pressed again it takes the synth.
        let takes = mode != StageMode::Off && matches!(self.stage_switch.waits_for(), Some(WaitsFor::Agent(_)));
        if mode == lit && !takes && (mode != StageMode::Off || policy.is_none()) {
            // PATCH where the switch is off already still says that a mode the synth took with it is not
            // to come back, and that what stands of the last one has been read.
            if mode == StageMode::Off {
                self.problem_read();
                self.stage_switch.choose(mode, Instant::now());
            }
            return;
        }
        match mode {
            // A stopped sentence ends by itself once the keys are up. A PANIC would round what it gives back.
            StageMode::Off if !agents && self.stage_switch.sentence_rests() => {}
            // The switch is off already, so choosing that again would do nothing: an agent's mode is
            // stopped the way any agent's run is, with a PANIC. A movement a change brought is
            // stopped before it, which the PANIC would round too, and the person's own needs none.
            StageMode::Off if agents || self.stage_switch.mode() == StageMode::Off => {
                if !self.stop_the_movement("PATCH was pressed on Stage") || agents {
                    self.panic();
                }
            }
            mode => self.choose_stage_mode(mode),
        }
    }

    /// What stands refused has been read. Its text is the newest notice too, and would stand on as that;
    /// the history keeps it.
    fn dismiss(&mut self, at: &Player) {
        let guard = self.notice.as_ref().is_some_and(|(text, _)| self.stage_page.already_shown(text));
        self.stage_page.level_stop = None;
        self.stage_switch.dismiss();
        self.refusal = None;
        let said = |text: &String| matches!(&at.trouble, Trouble::Refused { lines, .. } if lines.contains(text));
        if guard || self.notice.as_ref().is_some_and(|(text, _)| said(text)) {
            self.notice = None;
        }
        self.stage_page.loop_read.clone_from(&at.looped.problem);
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod walk;
