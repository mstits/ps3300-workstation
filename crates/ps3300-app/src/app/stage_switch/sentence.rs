//! A kept sound the synth plays, chosen in Transform: the list of them, the one chosen with its dials
//! and its [`movement`], what keeps it from starting, and whether the player's own sound came back
//! after it. The calls that start, move, rest and cut its run are the switch's. It is called a sentence
//! here, as the first ones were. A tapped glass is one of them too, and all that is said of a sentence
//! goes for it.
//!
//! Its run ends as any mode's does (the switch's module doc lists how), but for these:
//! - Stop, PATCH, a scene or another mode: it falls silent at once and ends when no key is down.
//!   What was chosen after it waits for that ([`StageSwitch::sentence_rests`]).
//! - "Stop now" and the window closing end it under the keys, and so does the synth going away.
//! - It does not wait for a synth, nor start again by itself once one is back.
//! - It reads no voice, so it opens no microphone and none can end it.

use std::time::{Duration, Instant};

use ps3300_core::expression::{self, Lane};
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::keep::Pin;
use ps3300_core::performance::{CALL_OPENED, OffCall};
use ps3300_core::phrase::{self, Listed, LivePhrase, PhraseControls, PhraseMove, SayTiming, Seen, Store};
use ps3300_core::policy::{Files, PolicySpec};
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::performance_tools::synth_unheard;
use ps3300_mcp::policy_tools::LIFT_LIMIT;
use ps3300_midi::{Engine, EngineStatus};
use serde_json::json;

use super::{Policy, StageMode, StageSwitch};
use crate::app::keep::let_go;

mod movement;
pub use movement::Movement;
use movement::Movements;

/// What its policy's name begins with. No mode's is named so, so no button of Stage lights for it.
pub const RUN_NAME: &str = "kept sound: ";
/// How long a look at the folders of sentences and movements stands.
const LOOK: Duration = Duration::from_secs(1);
/// How long a mode chosen after a sentence waits for its keys: as long as its run goes on under them,
/// and 5 s for it to end. Past this it hangs.
const LIFT_WAIT: Duration = LIFT_LIMIT.saturating_add(Duration::from_secs(5));
/// How far a volume set by hand holds the voice down before the page says so, dB.
const HELD_DOWN_DB: f64 = -3.0;

/// What a volume of `panel` that shuts the voice is told by, in one line of the page at its least width.
pub fn all_the_way_down(panel: &str) -> String {
    format!("{panel}'s volume is all the way down, so nothing sounds. Turn it up to hear this.")
}

/// What became of the player's own sound when a sentence ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameBack {
    Exactly,
    /// Every control is back, some of them at the nearest MIDI step.
    Rounded,
    /// The synth went away, or something else had it before the app could tell.
    Unknown,
}

/// Why no sentence can start now, in the player's words, and the button that mends it if one does.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NotReady {
    pub why: String,
    /// Muting Call is all it takes.
    pub mute_call: bool,
    /// Letting go of these is all it takes. The player keeps them, and it has to change them.
    pub let_go: Vec<Pin>,
}

/// Call, over a sentence that ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    Muted,
    /// It ends for another reason. A key still down can sound what comes back into the call.
    Open,
    /// Opening it is why the sentence ends.
    EndsIt,
}

pub fn call_now(server: &Ps3300McpServer) -> Call {
    let ends = server.engine().policy_status().and_then(|p| p.phrase).and_then(|l| l.ends);
    match ends.as_deref() {
        Some(CALL_OPENED) => Call::EndsIt,
        _ if server.hub().call_private() => Call::Muted,
        _ => Call::Open,
    }
}

/// Where the sentence stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Stands {
    /// None was asked for.
    Idle,
    /// Asked for, and not running yet.
    Starting,
    /// It runs, and a key says it.
    Runs(Box<LivePhrase>),
    /// Stopped and silent, with a key still down on the synth or none.
    Rests { keys: bool },
}

/// A run that ended, until it is known what came back.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ended {
    pub generation: u64,
    /// The exact returns skipped before it started.
    pub skipped: u64,
    /// Its result says what it put back.
    pub put_back: bool,
    /// The player moved a control during it, which stays.
    pub kept: bool,
}

/// What the switch holds of saved sentences between frames.
#[derive(Default)]
pub(super) struct Sentence {
    store: Option<Store>,
    rows: Vec<Listed>,
    /// The files as the list last read them.
    seen: Option<Vec<Seen>>,
    looked: Option<Instant>,
    name: Option<String>,
    dials: PhraseControls,
    movements: Movements,
    /// The window's run says a sentence, until it has been seen to end.
    pub(super) runs: bool,
    /// When that run was stopped, and whether it was told to end under the keys.
    pub(super) stopped: Option<Instant>,
    pub(super) cut: bool,
    /// The MIDI connection it runs on.
    pub(super) route: u64,
    pub(super) ended: Option<Ended>,
    /// What that run said last and how late that was, until another one starts. Another can be chosen
    /// before the run ends, so whoever tells it goes by the name.
    pub(super) late: Option<(String, SayTiming)>,
    came_back: Option<(CameBack, bool)>,
    /// The engine's policy generation and count of sounds loaded as that was found.
    found_at: (u64, u64),
}

impl Sentence {
    pub(super) fn new(store: Option<Store>, movements: Option<expression::Store>) -> Self {
        Self { store, movements: Movements::new(movements), ..Self::default() }
    }

    /// Look at both folders, once in [`LOOK`], and read again what moved.
    fn look(&mut self, now: Instant) {
        if self.looked.is_some_and(|t| now.saturating_duration_since(t) < LOOK) {
            return;
        }
        self.looked = Some(now);
        let seen = self.store.as_ref().map(Store::files).unwrap_or_default();
        if self.seen.as_ref() != Some(&seen) {
            self.rows = phrase::listed(self.store.as_ref());
            self.seen = Some(seen);
        }
        self.movements.look();
    }

    /// One starts: what was said of the one before is not this one's.
    pub(super) fn begins(&mut self) {
        (self.ended, self.came_back, self.late) = (None, None, None);
    }

    fn at_its_dials(&self, say: bool) -> PhraseMove {
        let d = self.dials;
        // No character in the dials leaves the run its last one, at amount 0.
        let amount = if d.character.is_some() { d.amount } else { 0.0 };
        PhraseMove {
            pitch: Some(d.pitch),
            speed: Some(d.speed),
            tract: Some(d.tract),
            breath_db: Some(d.breath_db),
            character: d.character,
            amount: Some(amount),
            say,
            as_it_was: false,
        }
    }

    /// Whether the one chosen is a strike with a breath under it, as of the last look.
    fn is_woven(&self) -> bool {
        self.rows.iter().any(|l| self.name.as_ref() == Some(&l.name) && l.keyed.right_is_noise)
    }

    /// The policy that says the one chosen, with its dials and its movement as they stand.
    pub(super) fn policy(&self, say: bool) -> Result<Policy, String> {
        let name = self.name.as_deref().ok_or("choose a sentence or a sound first")?;
        let mut spec = json!({ "name": format!("{RUN_NAME}{name}"), "phrase": { "name": name, "set": self.at_its_dials(say) } });
        let moves = &self.movements;
        if let Some(movement) = &moves.chosen {
            spec["gesture"] = json!({ "expression": movement, "depth": moves.depth });
            // Read from the files, which can be newer than the last look. One that is not there is refused
            // below, by its name.
            let woven = phrase::find(name, self.store.as_ref()).is_ok_and(|p| p.file().keyed.right_is_noise);
            if woven && expression::find(movement, moves.store.as_ref()).is_ok_and(|e| movement::only_bends(&e)) {
                spec["gesture"]["lanes"] = json!([Lane::Pitch]);
            }
        }
        let spec: PolicySpec = serde_json::from_value(spec).map_err(|e| e.to_string())?;
        Policy::with_files(spec, Files { phrases: self.store.as_ref(), expressions: moves.store.as_ref(), ..Files::default() })
    }
}

/// What the link to the synth lacks before a sentence can start. `read` says the app has the sound
/// the synth holds. Until the synth has answered, the MIDI mode is only what the app was set to.
fn link_lacks(link: &EngineStatus, read: bool) -> Option<&'static str> {
    if !link.on_hardware() {
        Some("Connect the PS-3300 first.")
    } else if !link.mode_detected || !read {
        Some("The app has not read your sound from the synth yet. Wait a moment, or press PULL.")
    } else if !link.layout.multi_channel {
        Some("Set the PS-3300 to Multi-channel MIDI first.")
    } else {
        None
    }
}

impl StageSwitch {
    /// The sentences there are at `now`, the app's own first. A file that cannot be played is among
    /// them with the reason. The folder is looked at once in [`LOOK`] and read when a file moved.
    pub fn sentences(&mut self, now: Instant) -> Vec<Listed> {
        self.sentence.look(now);
        self.sentence.rows.clone()
    }

    pub fn sentence(&self) -> Option<&str> {
        self.sentence.name.as_deref()
    }

    pub fn sentence_dials(&self) -> PhraseControls {
        self.sentence.dials
    }

    /// What the chosen sentence runs as, and the dials as they stand. `None` once another run has begun,
    /// whose dials these are not: a performance that was opened runs under the same name.
    pub fn sentence_at_its_dials(&self) -> Option<(String, PhraseMove)> {
        let (name, server) = (self.sentence()?, self.server.as_ref()?);
        let ours = server.engine().policy_generation() == self.run_generation;
        ours.then(|| (format!("{RUN_NAME}{name}"), self.sentence.at_its_dials(false)))
    }

    /// What came back after the last one, and whether a control the player moved stays moved.
    pub fn sentence_came_back(&self) -> Option<(CameBack, bool)> {
        self.sentence.came_back
    }

    /// How late the last saying of the one chosen was, once it is over: of the run that stands, or of the
    /// last one. None while it plays or ends, before the first, and where the last one was another.
    pub fn sentence_timing(&self) -> Option<SayTiming> {
        let (name, timing) = match self.sentence_stands() {
            Stands::Runs(l) if !l.playing => (l.name, l.timing),
            Stands::Idle => self.sentence.late.clone()?,
            Stands::Runs(_) | Stands::Starting | Stands::Rests { .. } => return None,
        };
        (self.sentence() == Some(name.as_str()) && timing.said_s > 0.0).then_some(timing)
    }

    fn sentence_runs(&self) -> bool {
        self.mode == StageMode::Sentence && self.waiting.is_none() && self.run.is_some()
    }

    /// The keys on screen are a sentence's: it runs or is about to, or it was stopped and has not ended.
    pub fn sentence_has_keys(&self) -> bool {
        self.mode == StageMode::Sentence || self.sentence.runs
    }

    /// One was stopped and is silent until the keys are up. A mode chosen meanwhile waits for that.
    pub fn sentence_rests(&self) -> bool {
        let s = &self.sentence;
        s.runs && !s.cut && self.mode != StageMode::Sentence && s.stopped.is_some_and(|at| at.elapsed() < LIFT_WAIT)
    }

    pub fn sentence_stands(&self) -> Stands {
        let Some(server) = &self.server else { return Stands::Idle };
        if self.mode == StageMode::Sentence {
            let run = self.sentence_runs().then(|| server.engine().policy_status()).flatten();
            match run.filter(|p| p.from_window).and_then(|p| p.phrase) {
                None => return Stands::Starting,
                Some(l) if !l.waits_for_the_lift => return Stands::Runs(l.into()),
                // It ends by itself, with the switch still on it.
                Some(_) => {}
            }
        } else if !self.sentence.runs {
            return Stands::Idle;
        }
        Stands::Rests { keys: !server.engine().status().keyboard_notes_seen.held.is_empty() }
    }

    /// Call, for the words over one that ends.
    pub fn call(&self) -> Call {
        self.server.as_ref().map_or(Call::Muted, call_now)
    }

    /// It ends by itself, with the switch still on it: nothing is asked of it any more.
    pub fn sentence_ends_by_itself(&self) -> bool {
        self.sentence_runs() && matches!(self.sentence_stands(), Stands::Rests { .. })
    }

    /// Choose `name`. A sentence that runs goes over to it, silent until it is asked for or a key is
    /// down. A key held through the change starts it. One that cannot be played leaves the choice as
    /// it was.
    pub fn choose_sentence(&mut self, name: &str) -> Result<(), String> {
        if !self.sentence.rows.iter().any(|l| l.name == name) {
            // It was kept since the last look at the folder. The list is to have it at once.
            self.sentence.looked = None;
        }
        let before = self.sentence.name.replace(name.to_owned());
        if !self.sentence_runs() || self.sentence_ends_by_itself() || before.as_deref() == Some(name) {
            return Ok(());
        }
        self.sentence.policy(false).and_then(|p| self.update_running_policy(p)).inspect_err(|why| {
            tracing::warn!("the sentence {name:?} was not taken up: {why}");
            self.sentence.name = before;
        })
    }

    /// Set the dials. A sentence that runs follows at its next tick.
    pub fn turn_sentence(&mut self, to: PhraseControls) {
        if to != self.sentence.dials {
            self.sentence.dials = to;
            self.move_sentence(false);
        }
    }

    /// Say the one that runs from the top. False when none does.
    pub fn say_sentence(&mut self) -> bool {
        self.move_sentence(true)
    }

    /// Bring the run to the dials, and have it say itself if `say`. False when none runs or it ends.
    fn move_sentence(&self, say: bool) -> bool {
        self.sentence_runs() && !self.sentence_ends_by_itself() && self.move_running_sentence(self.sentence.at_its_dials(say))
    }

    /// Whether the one chosen can start: any could, and the player keeps nothing it has to change.
    /// `recording` says the window's recorder is at work. Asked again as the run starts.
    pub fn sentence_ready(&self, recording: bool) -> Result<(), NotReady> {
        self.any_sentence_ready(recording)?;
        self.sentence_is_free(|engine| Some(engine.patch_under_run()))
    }

    /// Whether the player keeps nothing that the one chosen has to change, laid on the sound `on`. With
    /// none chosen or no such sound, nothing is.
    fn sentence_is_free(&self, on: impl FnOnce(&Engine) -> Option<HardwarePatch>) -> Result<(), NotReady> {
        let Some(server) = &self.server else { return Ok(()) };
        let engine = server.engine();
        // The page asks this at each frame, and to read a policy takes a while.
        if engine.read(|s| s.hands.pins().is_empty()) {
            return Ok(());
        }
        let (Some(on), Ok(policy)) = (on(engine), self.sentence.policy(false)) else { return Ok(()) };
        self.free_to_move(&policy, &on)
    }

    /// Whether the player keeps nothing that `policy` has to change, laid on the sound `own`. For a page
    /// that starts a sentence of its own, `own` is the sound it puts on the synth first.
    pub fn free_to_move(&self, policy: &Policy, own: &HardwarePatch) -> Result<(), NotReady> {
        let Some(server) = &self.server else { return Ok(()) };
        let pins = server.engine().read(|s| s.hands.pins().to_vec());
        match policy.kept_from_its_phrase(&pins, own) {
            kept if kept.is_empty() => Ok(()),
            kept => Err(NotReady { why: let_go::in_the_way(&kept), let_go: kept, ..Default::default() }),
        }
    }

    /// What the player keeps as it is under the one that runs or rests, and it has to change. The run
    /// goes round it, so it stands still there until they let go, and then the run takes it up by itself.
    pub fn sentence_kept(&self) -> Vec<Pin> {
        if !self.sentence.runs {
            return Vec::new();
        }
        // Its patch is laid by now, so what is kept where the patch has it is in the way of nothing. Whether
        // it runs and what stands there are read at once: as it ends, the player's values go back.
        let on_synth = |engine: &Engine| engine.read(|s| s.run_going().then(|| s.live_patch.clone()));
        self.sentence_is_free(on_synth).err().map(|no| no.let_go).unwrap_or_default()
    }

    /// Whether any sentence can start on the synth there is, whatever the player keeps. A page that
    /// starts one of its own asks this and [`Self::free_to_move`].
    pub fn any_sentence_ready(&self, recording: bool) -> Result<(), NotReady> {
        let not = |why: &str| Err(NotReady { why: why.into(), ..Default::default() });
        let Some(server) = &self.server else { return not("Open the workstation with MIDI enabled.") };
        let (engine, hub) = (server.engine(), server.hub());
        let status = engine.status();
        if let Some(why) = link_lacks(&status, engine.has_edit_buffer()) {
            return not(why);
        }
        if !engine.read(|s| s.limiter.speaker_saver) {
            return not("Turn on Speaker saver at the top of the window.");
        }
        OffCall::Sentence.may_start(hub.call_private()).map_err(|why| NotReady { why: why.into(), mute_call: true, ..Default::default() })?;
        if let Some(why) = synth_unheard(hub) {
            return not(why);
        }
        if recording {
            return not("A recording is running. Stop it first.");
        }
        if status.trajectory.is_some() || status.midi_playback.is_some() || status.replay.is_some() {
            return not("Something else is playing. Stop it first.");
        }
        if self.anothers_job() {
            return not("The synth is busy with a job. Wait for it to end, or press PANIC.");
        }
        Ok(())
    }

    /// What on the mixer holds the voice down while it runs, a line for each. The run brings all three
    /// down to the lowest volume set by hand (`policy::phrase::level`), that of a panel switched off
    /// among them.
    pub fn sentence_held_down(&self) -> Vec<String> {
        let Some(server) = self.server.as_ref().filter(|_| self.sentence_runs() && !self.sentence_ends_by_itself()) else { return Vec::new() };
        let engine = server.engine();
        let channels = engine.read(|s| s.channels_under_run());
        let mut lines: Vec<String> = channels
            .into_iter()
            .flatten()
            .zip(["LEFT", "CENTER", "RIGHT"])
            .filter(|(c, _)| c.limits)
            .filter_map(|(c, panel)| match ps3300_core::curves::volume_db(c.set) {
                db if db <= ps3300_core::curves::SILENCE_DB => Some(all_the_way_down(panel)),
                db if db <= HELD_DOWN_DB => Some(format!("{panel}'s volume holds the whole voice down. Turn it up to make it louder.")),
                _ => None,
            })
            .collect();
        lines.extend(engine.policy_status().and_then(|p| p.panels_off));
        lines
    }

    /// Tell what came back once the synth has taken the player's sound, or cannot say so any more. It
    /// is told until something else moves the sound, and not again after that: another run, a playback
    /// or a PANIC, or a sound loaded. A synth that comes back loads its own, and that leaves "not
    /// known" standing.
    pub(super) fn sentence_settles(&mut self) {
        let Some(server) = &self.server else { return };
        let engine = server.engine();
        let now = (engine.policy_generation(), engine.read(|s| s.sounds_loaded));
        let at = self.sentence.found_at;
        if self.sentence.came_back.is_some_and(|(back, _)| at.0 != now.0 || back != CameBack::Unknown && at.1 != now.1) {
            self.sentence.came_back = None;
        }
        let Some(was) = self.sentence.ended else { return };
        let (pending, skipped) = engine.policy_return();
        let ours = was.put_back
            && engine.status().connection.is_connected()
            && engine.route_generation() == self.sentence.route
            && engine.policy_generation() == was.generation;
        if ours && pending {
            return;
        }
        let back = match ours {
            false => CameBack::Unknown,
            true if skipped != was.skipped => CameBack::Rounded,
            true => CameBack::Exactly,
        };
        tracing::info!("after the sentence the player's sound is back: {back:?}{}", if was.kept { ", with the controls moved meanwhile where they were left" } else { "" });
        (self.sentence.ended, self.sentence.came_back, self.sentence.found_at) = (None, Some((back, was.kept)), now);
    }
}

#[cfg(test)]
mod tests;
