//! One set of operations on the sound, for the tools and for the window alike: look at a change
//! before it is made, make it, keep a part of an earlier take, go back to the sound from before the
//! assistant began, undo and redo.
//!
//! The tools (`apply_semantic_patch`, `undo_or_redo`, `audition_chord`) and the window's strip call
//! the same functions here, so what a musician says and what a musician clicks end on the same
//! sound. What lies between them is one [`Desk`], shared by every clone of the server:
//!
//! - the takes: each audition gets the next name, "take 1", "take 2", with the sound it was played
//!   with;
//! - the last change asked for, looked at or made, with each control it moves;
//! - your sound: the sound from before the first change an assistant made;
//! - the movement the last change brought with it, while it plays (`follow`).
//!
//! Nothing here plays a note, and a look ([`Ps3300McpServer::preview`]) sends nothing and changes
//! nothing.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ps3300_core::cables::VirtualCable;
use ps3300_core::cc::{PANEL_NAMES, mixer, panel};
use ps3300_core::hands::{HandOn, HeldBack, Hold};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::history::MAX_HISTORY;
use ps3300_core::keep::{Pin, TakenBack};
use ps3300_core::parts::{self, Move, Part};
use ps3300_core::semantic::{PartialSemanticPatch, SemanticPatch};
use ps3300_core::state::SynthEngineState;
use ps3300_core::trajectory::NoteSwoop;
use ps3300_midi::{Engine, ProgramImage};
use rmcp::ErrorData;
use rmcp::model::CallToolResult;
use serde_json::{Value, json};

use crate::beat_tools::{every_pitch_field, pitch_fields};
use crate::server::{ApplySemanticPatchParams, Ps3300McpServer, cc_changes, fail, ok};

mod follow;
pub use follow::{Follow, Following, Swing};

/// The most takes kept. The oldest goes first, and its number is never given again.
const TAKES: usize = 40;

/// How many takes the status names, newest first.
const TAKES_SAID: usize = 8;

/// The numbers a take is asked for in words, from one.
const NUMBER_WORDS: [&str; 10] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];

/// The undo step of a return, as the history names it.
pub const RETURN: &str = "Back to your sound";

/// How long a return waits for its control changes to leave before its low bits follow. A whole
/// sound is 141 of them, at most 35 a tick.
const LOW_BITS_WITHIN: Duration = Duration::from_millis(500);

/// Why a panel left alone leaves two more things alone, for the window and, by name, for a tool.
const SHARED_STAYS: &str = "What all three panels share stays too.";
const SHARED_STAYS_BY_NAME: &str = "The sample and hold and the general envelope reach every panel, so they stay too.";

/// Refusals of a change by hand and of the way back.
const STORED: &str = "You are hearing the stored sound. Go back to the live one first (LIVE in the window, compare_with_stored with show \"live\")";
const NOTHING_TO_GO_BACK_TO: &str = "No assistant has changed the sound since it was yours, so there is nothing to go back to";
const IS_YOURS: &str = "The sound is as it was before the assistant began";

/// How a tool goes back to it, and what that costs the person.
const GO_BACK: &str = "undo_or_redo with direction restore. It goes over every change since, the person's own too";

/// One audition, and the sound it was played with.
#[derive(Debug, Clone, PartialEq)]
pub struct Take {
    pub number: u32,
    /// Who played it: "you", or the assistant's name.
    pub by: String,
    /// The keys, as MIDI notes.
    pub keys: Vec<u8>,
    /// The name the sound had.
    pub sound: String,
    pub patch: HardwarePatch,
}

impl Take {
    pub fn name(&self) -> String {
        format!("take {}", self.number)
    }
}

/// A change asked of the sound, by an assistant or by the person.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ask {
    /// What it is called in the window and in the undo history.
    pub title: String,
    /// The name the sound gets, or none to keep the one it has.
    pub name: Option<String>,
    pub rationale: String,
    pub patch: PartialSemanticPatch,
    /// The panels to leave alone: LEFT, CENTER, RIGHT.
    pub leave: [bool; 3],
    /// The movement the other panels follow from then on.
    pub follow: Option<Follow>,
    pub clear_cables: bool,
    pub store_as_reference: bool,
    /// What the person should know of it beside the controls it moves.
    pub notes: Vec<String>,
}

/// What a change moves, or moved, control by control.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    pub moves: Vec<Move>,
    /// The movement that comes with it.
    pub follows: Option<Following>,
    /// What it does beside moving controls, one sentence each: a cord off the drawing, another
    /// stored sound, a gesture or a movement ended.
    pub beside: Vec<String>,
    /// What stays as it is, and why, one sentence each.
    pub stays: Vec<String>,
    /// The speaker saver's.
    pub warnings: Vec<String>,
    pub done: bool,
    /// The CCs a look says would be sent, as a tool reports them.
    pub(crate) ccs: Vec<Value>,
    pub(crate) held: HeldBack,
    pub(crate) fields_set: usize,
    pub(crate) changed_ccs: usize,
    pub(crate) cables_cleared: usize,
    pub(crate) undo_label: String,
    /// Why the pitch controls could not go out again on their 7-bit steps.
    pub(crate) resend: Option<String>,
}

impl Change {
    /// What changes and what stays, in words.
    pub fn says(&self) -> String {
        let count = parts::count_words(&self.moves);
        let first = match (self.moves.is_empty(), self.done) {
            (true, _) if self.follows.is_some() => None,
            (true, _) if !self.beside.is_empty() => Some("No knob moves".to_string()),
            (true, false) => Some("This changes nothing".to_string()),
            (true, true) => Some("Nothing changed".to_string()),
            (false, false) => Some(format!("This changes {count}")),
            (false, true) => Some(format!("Changed {count}")),
        };
        let first = follow::beside_the_change(first, self.follows.as_ref());
        std::iter::once(first).chain(self.beside.iter().chain(&self.stays).cloned()).collect::<Vec<_>>().join(" ")
    }

    /// [`Self::says`] for a tool, which names what all three panels share.
    pub(crate) fn says_by_name(&self) -> String {
        self.says().replace(SHARED_STAYS, SHARED_STAYS_BY_NAME)
    }

    /// Whether it does anything at all.
    pub fn is_empty(&self) -> bool {
        self.moves.is_empty() && self.follows.is_none() && self.beside.is_empty()
    }

    /// Each control it moves with its old and its new value, as a tool reports them.
    pub(crate) fn rows(&self) -> Vec<Value> {
        let row = |m: &Move| json!({ "control": m.field(), "part": m.part, "panel": m.place(), "from": m.value(m.from), "to": m.value(m.to) });
        self.moves.iter().map(row).collect()
    }
}

/// The last change asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    /// Who asked: "you", or the assistant's name.
    pub by: String,
    pub ask: Ask,
    pub change: Change,
}

/// The sound from before the first change an assistant made, with what a sound's load replaces.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Yours {
    patch: HardwarePatch,
    /// The synth's own copy of `patch` at 10 bits, where the app has read one.
    image: Option<ProgramImage>,
    stored: HardwarePatch,
    swoop: Option<NoteSwoop>,
    name: String,
    rationale: String,
    /// Who made that first change: "you", or the assistant's name.
    by: String,
}

impl Yours {
    /// The person's sound now, with `by` about to change it. A/B plays the stored sound in its
    /// place and a policy run moves controls for its time, so neither is it: `under_run` is
    /// `Engine::patch_under_run`.
    fn of(s: &SynthEngineState, under_run: HardwarePatch, by: String) -> Self {
        Self {
            patch: s.set_aside().unwrap_or_else(|| if s.run_going() { under_run } else { s.own_patch() }),
            image: None,
            stored: s.stored_patch.clone(),
            swoop: s.note_swoop,
            name: s.assistant_banner.patch_name.clone(),
            rationale: s.assistant_banner.rationale.clone(),
            by,
        }
    }

    /// Whether this is the sound now, its glide included.
    fn is(&self, s: &SynthEngineState) -> bool {
        self.swoop == s.note_swoop && self.patch.same_sound(&s.own_patch())
    }
}

/// The way back to your sound.
#[derive(Debug, Clone, PartialEq)]
pub struct WayBack {
    /// The name your sound had. It can be empty.
    pub name: String,
    /// Who changed it first: "you", or the assistant's name.
    pub by: String,
}

/// Your sounds kept, each for the places in the undo history that lead back to it. The history
/// holds [`MAX_HISTORY`] steps each way, so an older one is out of reach.
const YOURS: usize = 2 * MAX_HISTORY + 1;

#[derive(Debug, Default)]
struct Papers {
    takes: VecDeque<Take>,
    numbered: u32,
    asked: Option<Asked>,
    /// Your sounds by the tag the history carries where each is the one to go back to.
    yours: VecDeque<(u64, Yours)>,
    tagged: u64,
    playing: Option<follow::Playing>,
    revision: u64,
}

/// The takes, the last change asked for and your sound, for this session of the workstation.
///
/// Its lock is taken inside a write of the engine's state, so nothing here reads the engine while
/// it holds it.
#[derive(Debug, Clone, Default)]
pub struct Desk(Arc<Mutex<Papers>>);

impl Desk {
    fn papers(&self) -> MutexGuard<'_, Papers> {
        crate::poison::lock(&self.0, "change desk")
    }

    fn change(&self, f: impl FnOnce(&mut Papers)) {
        let mut p = self.papers();
        f(&mut p);
        p.revision += 1;
    }

    /// Moves with everything that is put here or taken away.
    pub fn revision(&self) -> u64 {
        self.papers().revision
    }

    /// The takes, newest first.
    pub fn takes(&self) -> Vec<Take> {
        self.papers().takes.iter().rev().cloned().collect()
    }

    /// The last change asked for, if one stands.
    pub fn asked(&self) -> Option<Asked> {
        self.papers().asked.clone()
    }

    /// Name what was just played: the next take, with the sound as it is now, or as it stands under
    /// a run that moves it. A key the person presses names one only when the sound is another than
    /// the last take's (`every` false).
    pub fn played(&self, engine: &Engine, by: &str, keys: &[u8], every: bool) -> String {
        let under_run = engine.patch_under_run();
        let (patch, sound) = engine.read(|s| (if s.run_going() { under_run } else { s.own_patch() }, sound_name(s)));
        let mut p = self.papers();
        if !every && let Some(last) = p.takes.back().filter(|t| t.patch.same_sound(&patch)) {
            return last.name();
        }
        p.numbered += 1;
        p.revision += 1;
        let take = Take { number: p.numbered, by: by.to_string(), keys: keys.to_vec(), sound, patch };
        let name = take.name();
        p.takes.push_back(take);
        if p.takes.len() > TAKES {
            p.takes.pop_front();
        }
        name
    }

    /// The take called `name`: "take 2", "Take 2", "take two" or "2".
    fn take(&self, name: &str) -> Result<Take, String> {
        let p = self.papers();
        let word = name.trim().to_ascii_lowercase();
        let word = word.strip_prefix("take").unwrap_or(&word).trim();
        let in_words = (1..).zip(NUMBER_WORDS).find_map(|(n, said)| (said == word).then_some(n));
        let number = in_words.or_else(|| word.parse().ok());
        p.takes.iter().find(|t| Some(t.number) == number).cloned().ok_or_else(|| {
            let have = match (p.takes.front(), p.takes.back()) {
                (Some(first), Some(last)) if first.number != last.number => format!("The takes are {} to {}", first.name(), last.name()),
                (Some(only), _) => format!("The only take is {}", only.name()),
                _ => "Nothing was auditioned yet. audition_chord names each one".to_string(),
            };
            format!("There is no {name:?}. {have}")
        })
    }

    /// Ask for `parts` of the take called `from`, on every panel but the ones in `leave`.
    pub fn keep(&self, parts: &[Part], from: &str, leave: [bool; 3]) -> Result<Ask, String> {
        let take = self.take(from)?;
        if leave == [true; 3] {
            return Err("Every panel is left alone, so there is nothing to keep it on".into());
        }
        let parts: Vec<Part> = Part::ALL.into_iter().filter(|p| parts.contains(p)).collect();
        let mut what = parts::list_words(&parts.iter().map(|p| p.word()).collect::<Vec<_>>());
        if let Some(first) = what.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        Ok(Ask {
            title: format!("{what} from {}", take.name()),
            // What reaches the panels in `leave` goes out of it in `Ps3300McpServer::within`.
            patch: parts::part_of(&SemanticPatch::from_hardware(&take.patch), &parts, [true; 3]),
            leave,
            ..Default::default()
        })
    }

    /// The way back to your sound, while there is one and the sound is another.
    pub fn way_back(&self, s: &SynthEngineState) -> Option<WayBack> {
        self.yours(s).filter(|y| !y.is(s)).map(|y| WayBack { name: y.name, by: y.by })
    }

    /// The sound as it is now is the person's: there is nothing to go back to, until an
    /// assistant's next change. A whole sound they load is theirs without this
    /// ([`SynthEngineState::load_patch`]), and so is a program they pick
    /// ([`Engine::pick_program`]). An Undo of either brings the way back again.
    pub fn this_is_mine(&self) {
        self.change(|p| {
            p.yours.clear();
            p.asked = None;
        });
    }

    /// Before the person's own change: when the sound came back to yours by itself, as after a
    /// gesture that ends where it began, there is nothing to go back to from here on.
    pub fn before_your_change(&self, engine: &Engine) {
        if engine.read(|s| self.yours(s).is_some_and(|y| y.is(s))) {
            engine.write(|s| {
                if let Some(yours) = self.yours(s) {
                    self.stands(s, yours);
                }
            });
        }
    }

    /// Take the last change asked for off the desk.
    pub fn put_away(&self) {
        self.change(|p| p.asked = None);
    }

    /// Undo (`back`) or redo up to `steps` changes, for the window's Undo and for undo_or_redo.
    /// Returns the label of each. What there is to go back to is what there was at the place in the
    /// history it leads to: an undone return can be made again, and an undone change of an
    /// assistant's has no way back until it is redone.
    pub fn step(&self, s: &mut SynthEngineState, back: bool, steps: u8) -> Vec<String> {
        let mut labels = Vec::new();
        for _ in 0..steps {
            let here = self.yours(s);
            let Some(label) = (if back { s.undo() } else { s.redo() }) else { break };
            labels.push(label);
            // The glide is in no undo step, so an assistant's stays on, and so does the way back.
            let glide = here.filter(|y| y.swoop != s.note_swoop);
            let there = self.yours(s).or_else(|| {
                let y = glide?;
                Some(Yours { patch: s.own_patch(), image: None, ..y })
            });
            if let Some(yours) = there {
                self.stands(s, yours);
            }
        }
        if !labels.is_empty() {
            // What it says it changed is no longer so.
            self.change(|p| drop(p.asked.take_if(|a| a.change.done)));
        }
        labels
    }

    /// Take back the newest change of the assistant's that still stands and nothing else, for the
    /// window's button and for undo_or_redo ([`SynthEngineState::undo_assistant`]).
    pub fn undo_assistants(&self, s: &mut SynthEngineState) -> Option<TakenBack> {
        let back = s.undo_assistant()?;
        // The step it made carries the tag of the one before it. With nothing of the assistant's
        // left the sound is yours again, and there is no way back to offer.
        if let Some(yours) = self.yours(s) {
            self.stands(s, yours);
        }
        self.change(|p| drop(p.asked.take_if(|a| a.change.done)));
        Some(back)
    }

    /// Your sound, when there is one to go back to from this place in the history.
    fn yours(&self, s: &SynthEngineState) -> Option<Yours> {
        let tag = s.history.tag();
        self.papers().yours.iter().find(|(t, _)| *t == tag).map(|(_, y)| y.clone())
    }

    /// `yours` is what there is to go back to from here.
    fn mark(&self, s: &mut SynthEngineState, yours: Yours) {
        self.change(|p| {
            let known = p.yours.iter().find(|(_, y)| *y == yours).map(|(t, _)| *t);
            let tag = known.unwrap_or_else(|| {
                p.tagged += 1;
                p.yours.push_back((p.tagged, yours));
                if p.yours.len() > YOURS {
                    p.yours.pop_front();
                }
                p.tagged
            });
            s.history.set_tag(tag);
        });
    }

    /// [`Self::mark`], or nothing to go back to when the sound is `yours` again.
    fn stands(&self, s: &mut SynthEngineState, yours: Yours) {
        if yours.is(s) {
            self.change(|_| s.history.set_tag(0));
        } else {
            self.mark(s, yours);
        }
    }

    /// An assistant that changes the sound went on from what it only looked at.
    fn looks_are_over(&self) {
        if self.papers().asked.as_ref().is_some_and(|a| !a.change.done && a.by != "you") {
            self.put_away();
        }
    }
}

/// The panels `named` by number: 1 LEFT, 2 CENTER, 3 RIGHT. None of them when it is empty.
pub(crate) fn named_panels(named: &[u8]) -> Result<[bool; 3], String> {
    let mut on = [false; 3];
    if !named.is_empty() {
        crate::server::panel_indices(&Some(named.to_vec()))?.into_iter().for_each(|i| on[i] = true);
    }
    Ok(on)
}

/// The parts and the take in "attack and filter from take 2".
fn parts_and_take(said: &str) -> Result<(Vec<Part>, String), String> {
    let low = said.to_ascii_lowercase();
    let read = low.split_once(" from ").and_then(|(what, take)| {
        let words = what.split([',', ' ']).filter(|w| !matches!(*w, "" | "and" | "the"));
        let parts: Vec<Part> = words.map(|w| Part::ALL.into_iter().find(|p| p.word() == w)).collect::<Option<_>>()?;
        (!parts.is_empty()).then(|| (parts, take.trim().to_string()))
    });
    read.ok_or_else(|| {
        let parts = parts::list_words(&Part::ALL.map(Part::word));
        format!("keep {said:?} does not name a part and a take, as \"attack and filter from take 2\" does. The parts are {parts}")
    })
}

/// The name of the sound: the banner's, or the patch's own.
fn sound_name(s: &SynthEngineState) -> String {
    let banner = s.assistant_banner.patch_name.trim();
    if banner.is_empty() { s.live_patch.metadata.name.clone() } else { banner.to_string() }
}

/// `to` with every control that reaches a panel in `leave` as `now` has it.
fn leave_panels(mut to: HardwarePatch, now: &HardwarePatch, leave: [bool; 3]) -> HardwarePatch {
    if leave == [false; 3] {
        return to;
    }
    let row = to.mixer;
    to.mixer = now.mixer;
    for (i, stays) in leave.into_iter().enumerate() {
        if stays {
            to.panels[i] = now.panels[i];
        } else {
            for cc in [mixer::CH_ON[i], mixer::CH_VOLUME[i]] {
                to.mixer[usize::from(cc)] = row[usize::from(cc)];
            }
        }
    }
    to
}

/// Every control of the mixer and of the three panels.
fn every_control() -> impl Iterator<Item = (CcTarget, u8)> {
    let on_mixer = mixer::ALL.into_iter().map(|cc| (CcTarget::Mixer, cc));
    on_mixer.chain((0..3u8).flat_map(|p| panel::ALL.into_iter().map(move |cc| (CcTarget::Panel(p), cc))))
}

/// The pitch fields of the panels that are not left alone.
fn pitch_beside(leave: [bool; 3]) -> [Vec<&'static str>; 3] {
    let mut set = every_pitch_field();
    set.iter_mut().zip(leave).filter(|(_, stays)| *stays).for_each(|(fields, _)| fields.clear());
    set
}

/// The cords marked as plugged in that `to` does not draw. The app cannot pull one out.
fn still_plugged(now: &HardwarePatch, to: &HardwarePatch) -> Vec<VirtualCable> {
    let drawn = |c: &VirtualCable| to.virtual_cables.iter().any(|t| (t.from, t.to) == (c.from, c.to));
    now.virtual_cables.iter().filter(|c| c.acknowledged_by_user && !drawn(c)).cloned().collect()
}

/// "RIGHT stays as it is.", and what stays with it. Nothing asked moves a panel left alone, so one
/// among `moves` was turned down by the speaker saver, which the words then say.
fn left_alone(leave: [bool; 3], shared_asked: bool, moves: &[Move]) -> Vec<String> {
    let turned_down = |i: usize| moves.iter().any(|m| m.panel() == Some(i));
    let names = |down: bool| -> Vec<&str> { (0..3).filter(|&i| leave[i] && turned_down(i) == down).map(|i| PANEL_NAMES[i]).collect() };
    let whole = match names(false).as_slice() {
        [] => None,
        [one] => Some(format!("{one} stays as it is.")),
        more => Some(format!("{} stay as they are.", parts::list_words(more))),
    };
    let down = match names(true).as_slice() {
        [] => None,
        down => Some(format!("The speaker saver turns {} down, and nothing else moves there.", parts::list_words(down))),
    };
    let shared = (shared_asked && leave != [false; 3]).then(|| SHARED_STAYS.to_string());
    whole.into_iter().chain(down).chain(shared).collect()
}

/// What `ask` does beside moving controls, with `cords` drawn now. These read the same before and
/// after it is done.
fn beside(ask: &Ask, cords: &[VirtualCable]) -> Vec<String> {
    let mut said = Vec::new();
    if ask.clear_cables && !cords.is_empty() {
        let plugged = cords.iter().filter(|c| c.acknowledged_by_user).count();
        let drawn = if cords.len() == 1 { "1 cord leaves".to_string() } else { format!("{} cords leave", cords.len()) };
        let pull = match plugged {
            0 => String::new(),
            1 => " Pull out the one you plugged in.".into(),
            n => format!(" Pull out the {n} you plugged in."),
        };
        said.push(format!("{drawn} the drawing.{pull}"));
    }
    if ask.store_as_reference {
        said.push("This becomes the stored sound, and Undo does not bring the old one back.".into());
    }
    said
}

/// What stays although the change asked for it, in words: what the person just moved, and what they
/// keep.
fn still_theirs(held: &[HandOn]) -> Vec<String> {
    let said = |pinned: bool, one: &str, more: &str| match held.iter().filter(|h| (h.by == Hold::Pinned) == pinned).count() {
        0 => None,
        1 => Some(format!("1 control {one}.")),
        n => Some(format!("{n} controls {more}.")),
    };
    let moved = said(false, "you just moved by hand stays where you put it", "you just moved by hand stay where you put them");
    moved.into_iter().chain(said(true, "you keep stays as it is", "you keep stay as they are")).collect()
}

impl Ps3300McpServer {
    /// The takes, the last change asked for and your sound.
    pub fn change_desk(&self) -> &Desk {
        &self.change_desk
    }

    /// The panels a change leaves alone: the ones it was asked to leave, and the ones the person
    /// keeps whole. A smaller part they keep stays by [`Self::write_kept`].
    fn stays_put(&self, asked: [bool; 3]) -> [bool; 3] {
        self.engine().read(|s| std::array::from_fn(|i| asked[i] || s.hands.pins().contains(&Pin::Panel(i as u8))))
    }

    /// Make `edit` on the live sound, for one of the operations below, and send the pitch controls
    /// in `set` again. What the person keeps stays as it is, also when they pressed the button
    /// themselves: they said so before they saw the change. `whose` is the assistant's change by
    /// name, to be noted as its own, or None for one that only brings back what was there. Returns
    /// what `edit` returned, what stayed, and why the pitch controls could not go out again.
    fn write_kept<R>(&self, set: &[Vec<&'static str>; 3], whose: Option<&str>, edit: impl FnOnce(&mut SynthEngineState) -> R) -> (R, HeldBack, Option<String>) {
        let window = self.principal().is_window();
        let under_run = self.engine().patch_under_run();
        let (done, held) = self.engine().write(|s| match whose {
            Some(_) if !window => self.beside_hands_yours_first(s, under_run, edit),
            Some(name) => s.by_assistant(name, |s| self.beside_hands_in_a_run(s, edit)),
            None => self.beside_hands_in_a_run(s, edit),
        });
        // The window's answer is the change itself: it has no call whose answer would name them.
        if !window {
            self.held_back(&held);
        } else if !held.controls.is_empty() {
            tracing::info!("the window left {} controls as the person keeps them", held.controls.len());
        }
        (done, held, self.resend_pitch(set))
    }

    /// `ask` without what would change a panel left alone.
    fn within(&self, ask: &Ask) -> PartialSemanticPatch {
        parts::leave_alone(&ask.patch, self.stays_put(ask.leave))
    }

    /// The words for what stays when `ask` makes `moves`: the panels in `alone`, and `kept`, the
    /// controls the person just moved or keeps.
    fn what_stays(ask: &Ask, alone: [bool; 3], moves: &[Move], kept: &[HandOn]) -> Vec<String> {
        let shared = ask.patch.mixer.as_ref().is_some_and(parts::names_shared);
        let stays = left_alone(alone, shared, moves);
        stays.into_iter().chain(ask.notes.iter().cloned()).chain(still_theirs(kept)).collect()
    }

    /// What a call of apply_semantic_patch asks: the parts of a take it keeps, then `patch`, its
    /// other knobs, on top.
    pub(crate) fn ask_of(&self, p: &ApplySemanticPatchParams, patch: &PartialSemanticPatch) -> Result<Ask, String> {
        let leave = named_panels(p.leave.as_deref().unwrap_or_default())?;
        let mut ask = match &p.keep {
            None => Ask { leave, ..Default::default() },
            Some(said) => {
                let (parts, take) = parts_and_take(said)?;
                let mut ask = self.change_desk.keep(&parts, &take, leave)?;
                ask.notes.insert(0, format!("{}.", ask.title));
                ask
            }
        };
        ask.patch.merge(patch);
        ask.follow = p.follow.as_deref().map(|said| self.follow_of(said, leave)).transpose()?;
        ask.title = p.patch_name.trim().to_string();
        ask.name = Some(ask.title.clone());
        ask.rationale.clone_from(&p.rationale);
        ask.clear_cables = p.clear_cables.unwrap_or(false);
        ask.store_as_reference = p.store_as_reference.unwrap_or(false);
        Ok(ask)
    }

    /// The pitch controls `ask` would set, per panel, for the drone that must stop first.
    pub(crate) fn pitch_of(&self, ask: &Ask) -> [Vec<&'static str>; 3] {
        pitch_fields(&self.within(ask))
    }

    /// What `ask` would change now. Nothing is sent, nothing changes, and nothing is put on the
    /// desk.
    pub fn look_at(&self, ask: &Ask) -> Change {
        let (patch, alone) = (self.within(ask), self.stays_put(ask.leave));
        let movement = ask.follow.as_ref().map(|f| (f, self.movement(f, ask.leave)));
        // Measured from the sound as it stands, not from where a movement that plays has it.
        let rest = self.follows().map(|_| self.engine().patch_under_run());
        self.engine().read(|s| {
            let at_rest = rest.map(|patch| {
                let mut s = s.run_trial();
                s.live_patch = patch;
                s
            });
            let s = at_rest.as_ref().unwrap_or(s);
            let mut trial = s.clone();
            let (outcome, held) = self.beside_hands_in_a_run(&mut trial, |trial| {
                trial.apply_semantic_with_cable_clear("look", &patch, ask.clear_cables)
            });
            let moves = parts::moves(&s.own_patch(), &trial.own_patch());
            let mut stays = Self::what_stays(ask, alone, &moves, &held.controls);
            let follows = movement.and_then(|(f, run)| match run {
                Ok((policy, panels)) => Some(follow::following(f, &policy, panels, &trial)),
                Err(why) => {
                    stays.push(format!("{why}."));
                    None
                }
            });
            Change {
                stays,
                moves,
                follows,
                beside: beside(ask, &s.live_patch.virtual_cables),
                warnings: outcome.warnings,
                ccs: cc_changes(&s.live_patch, &trial.live_patch),
                held,
                ..Default::default()
            }
        })
    }

    /// [`Self::look_at`], shown in the window as the last change asked for.
    pub fn preview(&self, ask: &Ask) -> Change {
        let change = self.look_at(ask);
        if !change.is_empty() {
            self.asked(ask, &change);
        }
        change
    }

    fn asked(&self, ask: &Ask, change: &Change) {
        let asked = Asked { by: self.who(), ask: ask.clone(), change: change.clone() };
        self.change_desk.change(|p| p.asked = Some(asked));
    }

    /// Make the change `ask`, and start the movement it brings. Err, with nothing changed, when that
    /// movement cannot play now, as on the stored sound: there would be no exact way back from it. A
    /// change without one is refused there for the person alone, since an assistant can start A/B
    /// between the window's look and its click. An assistant's own ends A/B, as every tool's does.
    pub fn carry_out(&self, ask: &Ask) -> Result<Change, String> {
        match &ask.follow {
            None => self.make(ask),
            Some(follow) => self.make_and_follow(ask, follow),
        }
    }

    /// Make the change `ask` as one undo step. The sound from before it is kept as the person's
    /// when none is.
    fn make(&self, ask: &Ask) -> Result<Change, String> {
        let (patch, alone) = (self.within(ask), self.stays_put(ask.leave));
        let label = self.undo_label(&ask.title);
        let by_hand = self.principal().is_window();
        let under_run = self.engine().patch_under_run();
        // Whose idea it was: the person can do what an assistant suggested. It stays the assistant's
        // change when they press "Do it".
        let suggested = self.change_desk.asked().filter(|a| a.ask == *ask);
        let whose = suggested.map_or_else(|| self.who(), |a| a.by);
        let theirs = !by_hand || whose != "you";
        let (made, held, resend) = self.write_kept(&pitch_fields(&patch), theirs.then_some(ask.title.as_str()), |s| {
            if by_hand && s.showing_stored() {
                return None;
            }
            // An assistant's is kept around the whole write (`Self::edit`), the person's hand included.
            let yours = by_hand.then(|| self.change_desk.yours(s).unwrap_or_else(|| self.sound_now(s, under_run, whose)));
            let before = s.own_patch();
            let beside = beside(ask, &s.live_patch.virtual_cables);
            let cables_cleared = if ask.clear_cables { s.live_patch.virtual_cables.len() } else { 0 };
            let outcome = s.apply_semantic_with_cable_clear(label.clone(), &patch, ask.clear_cables);
            if let Some(name) = &ask.name {
                s.live_patch.metadata.name.clone_from(name);
                s.live_patch.metadata.rationale.clone_from(&ask.rationale);
                s.live_patch.metadata.author = "MCP agent".into();
            }
            if ask.store_as_reference {
                s.mark_stored();
            }
            let (moves, kept) = self.moved(s, &before);
            if let Some(yours) = yours.filter(|_| !moves.is_empty()) {
                self.change_desk.stands(s, yours);
            }
            let change = Change {
                stays: Self::what_stays(ask, alone, &moves, &kept),
                moves,
                beside,
                warnings: outcome.warnings,
                fields_set: patch.touched_fields(),
                changed_ccs: outcome.changed_ccs,
                cables_cleared,
                undo_label: label.clone(),
                done: true,
                ..Default::default()
            };
            let banner = &s.assistant_banner;
            let words = match &ask.name {
                Some(name) => (name.clone(), ask.rationale.clone()),
                None => (banner.patch_name.clone(), banner.rationale.clone()),
            };
            Some((change, words.0, words.1))
        });
        let Some((mut change, name, rationale)) = made else { return Err(STORED.into()) };
        change.resend = resend;
        change.warnings.extend(held.warnings);
        self.banner(&name, &rationale, &change.warnings);
        self.asked(ask, &change);
        Ok(change)
    }

    /// Every control that moved since `before`, but for the ones the write gives back to the person
    /// when it ends ([`Self::write_kept`]), and those.
    fn moved(&self, s: &SynthEngineState, before: &HardwarePatch) -> (Vec<Move>, Vec<HandOn>) {
        let mut held = self.left_to_them(s);
        let mut moves = parts::moves(before, &s.own_patch());
        held.retain(|h| moves.iter().any(|m| (h.target, h.cc) == (m.target, m.cc)));
        moves.retain(|m| !held.iter().any(|h| (h.target, h.cc) == (m.target, m.cc)));
        (moves, held)
    }

    /// Whether there is a sound to go back to, or why not. Asked before anything that plays is
    /// stopped for it, and again inside the write.
    fn can_go_back(&self, s: &SynthEngineState) -> Result<Yours, String> {
        if s.showing_stored() {
            return Err(STORED.into());
        }
        self.change_desk.yours(s).ok_or_else(|| NOTHING_TO_GO_BACK_TO.into())
    }

    /// The way back to your sound, while there is one: another sound is on the synth, or what a
    /// change brought with it still moves the knobs.
    pub fn way_back(&self) -> Option<WayBack> {
        let to_a_sound = self.engine().read(|s| self.change_desk.way_back(s));
        to_a_sound.or_else(|| {
            let by = self.change_desk.playing_by().filter(|_| self.follows().is_some())?;
            Some(WayBack { name: self.engine().read(sound_name), by })
        })
    }

    /// Bring back the sound from before the assistant began, as one undo step, with the panels in
    /// `leave` as they are now. A movement a change brought ends first, and so does a gesture or a
    /// MIDI file that moves controls, since its next tick would write over the sound. Err, with
    /// nothing changed, when there is none to go back to and while A/B plays the stored sound.
    pub fn back_to_yours(&self, leave: [bool; 3]) -> Result<Change, String> {
        let leave = self.stays_put(leave);
        let yours = match self.engine().read(|s| self.can_go_back(s)) {
            Ok(yours) => yours,
            Err(why) => return self.only_the_movement_goes().ok_or(why),
        };
        self.end_movement(RETURN);
        let stopped = self.take_ended().map(|p| p.name).or_else(|| self.engine().stop_what_moves());
        if let Some(name) = &stopped {
            tracing::info!("{} stopped {name}: the sound from before the assistant began comes back", self.session_label());
        }
        let label = self.undo_label(RETURN);
        // Where the synth's own copy is known the pitch goes back at 10 bits below, and not to a step.
        let set = if yours.image.is_some() { Default::default() } else { pitch_beside(leave) };
        let (change, held, resend) = self.write_kept(&set, None, |s| {
            let yours = self.can_go_back(s)?;
            let before = s.own_patch();
            let mut to = leave_panels(yours.patch.clone(), &before, leave);
            let glides = s.note_swoop != yours.swoop;
            if to.same_sound(&before) && !glides && stopped.is_none() {
                return Err(IS_YOURS.to_string());
            }
            let mut beside: Vec<String> = stopped.iter().map(|name| format!("{name} was stopped, or it would move the controls again.")).collect();
            if glides {
                beside.push("The pitch glide is as you had it.".into());
            }
            let plugged = still_plugged(&before, &to);
            let pull = match plugged.len() {
                0 => None,
                1 => Some("Pull out 1 cord: a cord you plugged in stays in until you do.".to_string()),
                n => Some(format!("Pull out {n} cords: a cord you plugged in stays in until you do.")),
            };
            to.virtual_cables.extend(plugged);
            let outcome = s.load_patch(label.clone(), to);
            s.stored_patch.clone_from(&yours.stored);
            s.note_swoop = yours.swoop;
            let (moves, kept) = self.moved(s, &before);
            let stays = left_alone(leave, false, &moves).into_iter().chain(pull).chain(still_theirs(&kept)).collect();
            let words = (yours.name.clone(), yours.rationale.clone());
            // A panel left alone can still be another than yours, and so can what the person keeps:
            // those controls get their values back only when this write ends.
            if kept.is_empty() {
                self.change_desk.stands(s, yours);
            } else {
                self.change_desk.mark(s, yours);
            }
            let change = Change { moves, beside, stays, warnings: outcome.warnings, changed_ccs: outcome.changed_ccs, undo_label: label.clone(), done: true, ..Default::default() };
            Ok((change, words))
        });
        let (mut change, (name, rationale)) = change?;
        change.resend = resend;
        if let Some(image) = &yours.image {
            change.stays.extend(self.low_bits_back(image, leave));
        }
        change.warnings.extend(held.warnings);
        self.banner(&name, &rationale, &change.warnings);
        self.change_desk.put_away();
        Ok(change)
    }

    /// A return goes by control changes, which land on steps. Once they have left, put back the low
    /// bits `yours` has, on every control but the ones that stay. When that cannot be done now, the
    /// pitch goes to its steps at least, and the words say why. A panel whose pitch is still where it
    /// was to the last bit is sent nothing, since a control change would round it.
    fn low_bits_back(&self, yours: &ProgramImage, leave: [bool; 3]) -> Option<String> {
        let why = self.try_low_bits_back(yours, leave).err()?;
        tracing::warn!("the way back stands on 7-bit steps: {why}");
        let now = self.engine().image_on_synth();
        let pitch = |image: &ProgramImage, p: u8| panel::TEMPERAMENT.into_iter().chain([panel::SG_FINE]).map(|cc| image.ten_bit(CcTarget::Panel(p), cc)).collect::<Vec<_>>();
        let stands = |p: u8| now.as_ref().is_some_and(|now| pitch(now, p) == pitch(yours, p));
        let stays = std::array::from_fn(|i| leave[i] || stands(i as u8));
        let resend = self.resend_pitch(&pitch_beside(stays)).map(|e| format!(" {e}."));
        Some(format!("Every knob is within one step of where it was, not on it to the last bit: {why}.{}", resend.unwrap_or_default()))
    }

    fn try_low_bits_back(&self, yours: &ProgramImage, leave: [bool; 3]) -> Result<(), String> {
        let engine = self.engine();
        let now = engine.image_on_synth().ok_or("the app has no copy of the synth's sound")?;
        let mut to = yours.clone();
        engine.read(|s| {
            let stays = |t, cc| s.hands.pinned(t, cc) || (0..3u8).any(|p| leave[usize::from(p)] && Pin::Panel(p).covers(t, cc));
            for (t, cc) in every_control().filter(|&(t, cc)| stays(t, cc)) {
                now.ten_bit(t, cc).map(|x| to.set_ten_bit(t, cc, x));
            }
        });
        // Under a measured table the pots have a dump of their own.
        let pots = |image: &ProgramImage, p: u8| panel::TEMPERAMENT.map(|cc| image.ten_bit(CcTarget::Panel(p), cc).unwrap_or_default());
        let moved: Vec<_> = (0..3u8).filter(|&p| pots(&now, p) != pots(&to, p)).map(|p| (usize::from(p), pots(&to, p))).collect();
        if engine.pot_law().table() && !moved.is_empty() {
            let ((), sent) = engine.write_pots(&moved, |_| ())?;
            sent.recv_timeout(crate::server::POT_DUMP_WAIT).map_err(|e| e.to_string())??;
        }
        let until = Instant::now() + LOW_BITS_WITHIN;
        loop {
            match engine.return_low_bits(to.clone())?.recv_timeout(LOW_BITS_WITHIN).map_err(|e| e.to_string())? {
                Ok(_) => return Ok(()),
                Err(no) if !no.passes || Instant::now() >= until => return Err(no.why),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// undo_or_redo's `restore`, for a session let in to edit.
    pub(crate) async fn restore_tool(&self, leave: &[u8]) -> Result<CallToolResult, ErrorData> {
        let leave = match named_panels(leave) {
            Ok(leave) => leave,
            Err(e) => return fail(format!("{e}. Nothing was changed.")),
        };
        let refuse = |e: String| {
            tracing::warn!("undo_or_redo restore refused: {e}");
            fail(format!("{e}. Nothing was changed."))
        };
        // Asked before a drone is stopped for it. A movement alone goes back with no sound kept.
        if let Err(e) = self.engine().read(|s| self.can_go_back(s)).map(drop)
            && self.follows().is_none()
        {
            return refuse(e);
        }
        let stopped_drone = match self.yield_drone("undo_or_redo", &every_pitch_field()).await {
            Ok(why) => why,
            Err(e) => return fail(e),
        };
        match self.off_the_runtime(move |s| s.back_to_yours(leave)).await {
            Ok(change) => {
                let mut v = json!({
                    "direction": "restore",
                    "says": change.says(),
                    "controls": change.rows(),
                    "safety_warnings": change.warnings,
                    "undo_label": change.undo_label,
                    "now": self.engine().read(sound_name),
                });
                if let Some(why) = stopped_drone {
                    v["stopped_drone"] = json!(why);
                }
                if let Some(e) = change.resend {
                    v["pots_on_grid_error"] = json!(e);
                }
                ok(v)
            }
            Err(e) => refuse(e),
        }
    }

    /// Your sound as the assistant called `by` is about to change it: the one there is to go back
    /// to, or the sound now.
    fn yours_now(&self, by: String, s: &SynthEngineState, under_run: HardwarePatch) -> Yours {
        self.change_desk.yours(s).unwrap_or_else(|| self.sound_now(s, under_run, by))
    }

    /// [`Yours::of`] with the synth's own copy of that sound: what it holds now, or under a movement
    /// that a change started what it held before. None under another run, and while A/B plays the
    /// stored sound.
    fn sound_now(&self, s: &SynthEngineState, under_run: HardwarePatch, by: String) -> Yours {
        let image = match (s.showing_stored(), s.run_going()) {
            (true, _) => None,
            (false, true) => self.follows().and_then(|_| self.change_desk.copy_under(&under_run)),
            (false, false) => self.engine().image_on_synth(),
        };
        Yours { image, ..Yours::of(s, under_run, by) }
    }

    /// Run an assistant's `edit` on the live sound. When it changed the sound, its glide included,
    /// your sound from before it stands as the one to go back to, also after an undo or a redo of
    /// the assistant's: what the history says of the place it led to is what was true there.
    pub(crate) fn yours_first<R>(&self, s: &mut SynthEngineState, under_run: HardwarePatch, edit: impl FnOnce(&mut SynthEngineState) -> R) -> R {
        self.yours_first_for(self.who(), s, under_run, edit)
    }

    /// [`Self::yours_first`] for an edit the window makes because the assistant called `by` asked
    /// for it, as a change of scene is. It is marked as the sound goes in, and not when the call is
    /// answered: the answer can be an error by then, or come after the assistant stopped waiting.
    pub fn change_for<R>(&self, by: &str, edit: impl FnOnce(&mut SynthEngineState) -> R) -> R {
        let under_run = self.engine().patch_under_run();
        self.engine().write(|s| self.yours_first_for(by.into(), s, under_run, edit))
    }

    fn yours_first_for<R>(&self, by: String, s: &mut SynthEngineState, under_run: HardwarePatch, edit: impl FnOnce(&mut SynthEngineState) -> R) -> R {
        let (sound, glide, tag) = (s.own_patch(), s.note_swoop, s.history.tag());
        let (stood_on, stood) = (s.history.stands_on(), self.change_desk.yours(s).is_some());
        let yours = self.yours_now(by, s, under_run);
        let done = edit(s);
        // A load takes the mark off, also of the sound that was here already.
        if s.note_swoop != glide || s.history.tag() != tag || !s.own_patch().same_sound(&sound) {
            // The sound a read of the synth brought is nobody's: with the read taken back there is no
            // way back to it, and the next change keeps the sound that is there then.
            if stood || !s.history.undid_only_reads(stood_on) {
                self.change_desk.stands(s, yours);
            } else {
                tracing::info!("the sound that was read from the synth is taken back, and is not kept as the person's");
            }
            self.change_desk.looks_are_over();
        }
        done
    }

    /// Your sound, when this session is an assistant's about to change it another way than by
    /// [`Self::edit`]. Give it to [`Self::now_changed`] once the change began.
    pub(crate) fn before_a_change(&self) -> Option<Yours> {
        let under_run = self.engine().patch_under_run();
        (!self.principal().is_window()).then(|| self.engine().read(|s| self.yours_now(self.who(), s, under_run)))
    }

    /// The change after [`Self::before_a_change`] began. It can still be on its way, so the sound is
    /// not asked whether it moved.
    pub(crate) fn now_changed(&self, before: Option<Yours>) {
        if let Some(yours) = before {
            self.engine().write(|s| self.change_desk.mark(s, yours));
            self.change_desk.looks_are_over();
        }
    }

    /// The takes, the last change and the way back, as get_synth_status_and_patch reports them.
    pub(crate) fn changes_json(&self) -> Value {
        let desk = &self.change_desk;
        let way_back = self.way_back();
        let takes: Vec<Value> = desk.takes().iter().take(TAKES_SAID).map(|t| json!({ "take": t.name(), "by": t.by, "keys": t.keys, "sound": t.sound })).collect();
        json!({
            "takes": takes,
            "last_change": self.asked_now().map(|a| json!({ "title": a.ask.title, "by": a.by, "made": a.change.done, "says": a.change.says_by_name(), "follows": self.follows() })),
            "your_sound": way_back.map(|w| json!({ "name": w.name, "changed_by": w.by, "go_back": GO_BACK })),
        })
    }

    /// The last change asked for, as it stands now: one not made yet measured from the sound there
    /// is, and one that was made with whether its movement still plays.
    pub fn asked_now(&self) -> Option<Asked> {
        let mut asked = self.change_desk.asked()?;
        if !asked.change.done {
            asked.change = self.look_at(&asked.ask);
        } else if let Some(f) = &mut asked.change.follows {
            f.over = self.follows().is_none();
        }
        Some(asked)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use ps3300_core::cables::JackId;
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::fake_synth::filled_image;
    use ps3300_midi::{EngineConfig, FakeSynth};

    use super::*;

    mod your_sound;

    const LEFT: CcTarget = CcTarget::Panel(0);
    const RIGHT: CcTarget = CcTarget::Panel(2);

    /// An assistant's session and the window's on one offline engine. What is read is the live
    /// patch, which the MIDI worker mirrors to the synth, and the undo history.
    struct Rig {
        agent: Ps3300McpServer,
        window: Ps3300McpServer,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.agent.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(tag: &str) -> Self {
            Self::on(tag, None)
        }

        fn on(tag: &str, fake_synth: Option<FakeSynth>) -> Self {
            let dir = ps3300_core::test_dir::fresh(&format!("operations-{tag}"));
            std::fs::create_dir_all(&dir).unwrap();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth, ..Default::default() });
            let hub = Arc::new(ps3300_audio::AudioHub::new());
            hub.set_agent_input_from_window(Some(&dir)).unwrap();
            let agent = Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.clone()), hub);
            Self { window: agent.window_session(), agent, dir }
        }

        fn sound(&self) -> HardwarePatch {
            self.agent.engine().read(SynthEngineState::own_patch)
        }

        fn undo_steps(&self) -> usize {
            self.agent.engine().read(|s| s.history.len().0)
        }

        /// The person moves one control in the window.
        fn turn(&self, target: CcTarget, cc: u8, value: u8) {
            self.window.edit(|s| s.edit("a knob", |p| p.set(target, cc, value)));
        }

        fn way_back(&self) -> Option<WayBack> {
            self.window.engine().read(|s| self.window.change_desk().way_back(s))
        }

        /// Whether a sound is kept as the person's, moved from yet or not.
        fn kept(&self) -> bool {
            self.agent.engine().read(|s| self.agent.change_desk().yours(s).is_some())
        }

        /// The window's Undo (`back`) or Redo, once.
        fn step(&self, back: bool) -> Vec<String> {
            self.window.engine().write(|s| self.window.change_desk().step(s, back, 1))
        }

        /// `name` called by an MCP client over an in-process pipe, as an assistant calls it.
        async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
            use rmcp::ServiceExt;
            use rmcp::model::CallToolRequestParams;
            let (server_end, client_end) = tokio::io::duplex(1 << 16);
            let served = self.agent.clone();
            tokio::spawn(async move {
                if let Ok(running) = served.serve(server_end).await {
                    let _ = running.waiting().await;
                }
            });
            let client = ().serve(client_end).await.unwrap();
            let args = args.as_object().cloned().unwrap_or_default();
            let r = client.call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(args)).await;
            let _ = client.cancel().await;
            let r = r.unwrap_or_else(|e| panic!("{name}: {e}"));
            let text = r.content[0].as_text().unwrap().text.clone();
            if r.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
        }

        /// The person's own sound, then two of an assistant's, each auditioned: "take 1" comes in
        /// slowly, "take 2" at once, and they differ on every panel. Returns the person's.
        async fn two_takes(&self) -> HardwarePatch {
            self.turn(LEFT, panel::DLPF_CUTOFF, 77);
            let mine = self.sound();
            let sounds = [
                ("Slow", json!({"all_panels": {"em_attack": 0.6, "em_release": 0.3, "cutoff": 0.5}, "panel_2": {"em_attack": 0.5}, "mixer": {"ch3_volume": 0.4}})),
                ("Quick", json!({"all_panels": {"em_attack": 0.1, "em_release": 0.7, "cutoff": 0.8}, "mixer": {"ch3_volume": 0.6}})),
            ];
            for (i, (name, patch)) in sounds.into_iter().enumerate() {
                self.call("apply_semantic_patch", json!({"patch_name": name, "patch": patch})).await.unwrap();
                let played = self.call("audition_chord", json!({"midi_notes": [57], "hold_ms": 100})).await.unwrap();
                assert_eq!(played["take"], format!("take {}", i + 1), "{played}");
            }
            mine
        }
    }

    /// "Keep the attack from take one, leave RIGHT alone", said to an assistant, clicked in the
    /// window, and looked at by the assistant and then accepted in the window: one change, the same
    /// list, the same sound, one undo step each. Then the way back, both ways.
    #[tokio::test]
    async fn what_is_said_and_what_is_clicked_end_on_the_same_sound() {
        let (said, clicked, accepted) = (Rig::new("said"), Rig::new("clicked"), Rig::new("accepted"));
        let mut mine = Vec::new();
        for r in [&said, &clicked, &accepted] {
            mine.push(r.two_takes().await);
        }
        let ask = json!({"patch_name": "Quick", "keep": "the attack from take 1", "leave": [3]});
        let mut look = ask.clone();
        look["dry_run"] = json!(true);
        let (quick, steps) = (said.sound(), said.undo_steps());

        let made = said.call("apply_semantic_patch", ask).await.unwrap();
        let moved: Vec<String> = parts::moves(&quick, &said.sound()).iter().map(Move::field).collect();
        assert_eq!(moved, ["panel_1.em_attack", "panel_2.em_attack"], "the attack on LEFT and CENTER and nothing else");
        assert_eq!(said.sound().get(LEFT, panel::EM_ATTACK), 76, "0.6 as take 1 had it");
        assert!(made["says"].as_str().unwrap().starts_with("Changed 2 controls on LEFT and CENTER. RIGHT stays as it is."), "{made}");

        let keep = clicked.window.change_desk().keep(&[Part::Attack], "take 1", [false, false, true]).unwrap();
        assert_eq!(keep.title, "Attack from take 1");
        let seen = clicked.window.preview(&keep);
        let done = clicked.window.carry_out(&keep).unwrap();
        assert_eq!(seen.moves, done.moves);
        assert_eq!(json!(done.rows()), made["controls"]);

        let looked = accepted.call("apply_semantic_patch", look).await.unwrap();
        assert_eq!(looked["controls"], made["controls"]);
        let proposal = accepted.window.change_desk().asked().expect("the window has the assistant's proposal");
        assert!(!proposal.change.done && proposal.by != "you", "{}", proposal.by);
        accepted.window.carry_out(&proposal.ask).unwrap();
        let whole = |r: &Rig| r.agent.engine().live_patch();
        assert_eq!(whole(&accepted), whole(&said), "name and all");

        let after = said.sound();
        for (r, mine) in [&said, &clicked, &accepted].into_iter().zip(&mine) {
            assert!(r.sound().same_sound(&after));
            assert_eq!(r.undo_steps(), steps + 1);
            assert!(r.way_back().is_some());
            let here = r.sound();
            let back = if std::ptr::eq(r, &said) {
                said.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap()["controls"].clone()
            } else {
                json!(r.window.back_to_yours([false; 3]).unwrap().rows())
            };
            assert_eq!(back.as_array().unwrap().len(), parts::moves(&here, mine).len());
            assert!(r.sound().same_sound(mine), "the sound from before the assistant began");
            assert_eq!((r.undo_steps(), r.way_back()), (steps + 2, None), "one undo step, and nothing more to go back to");
        }
    }

    /// A look changes neither the sound nor the history nor what "your sound" is, and lists what
    /// the same request then does. An empty one leaves the last proposal standing.
    #[tokio::test]
    async fn a_look_changes_nothing() {
        let r = Rig::new("look");
        r.turn(LEFT, panel::DLPF_CUTOFF, 77);
        let (before, steps) = (r.agent.engine().live_patch(), r.undo_steps());
        let ask = json!({"patch_name": "Dark", "dry_run": true, "patch": {"all_panels": {"cutoff": 0.2}}});
        let v = r.call("apply_semantic_patch", ask).await.unwrap();
        assert_eq!((v["cc_count"].as_u64(), v["controls"].as_array().map(Vec::len)), (Some(3), Some(3)), "{v}");
        assert_eq!(v["says"], "This changes 3 controls on LEFT, CENTER and RIGHT.");
        assert_eq!((r.agent.engine().live_patch(), r.undo_steps()), (before, steps));
        assert_eq!((r.way_back(), r.kept()), (None, false), "nothing was changed, so there is nothing to go back to");
        r.call("apply_semantic_patch", json!({"patch_name": "Same", "dry_run": true})).await.unwrap();
        assert_eq!(r.window.change_desk().asked().unwrap().ask.title, "Dark");
    }

    /// Every audition has a name of its own, in order, and none is given twice. A key pressed on
    /// the sound of the last take is that take. A take that is not there is refused by name.
    #[tokio::test]
    async fn every_audition_has_a_name_that_is_never_given_twice() {
        let r = Rig::new("names");
        r.two_takes().await;
        let (desk, engine) = (r.window.change_desk(), r.window.engine());
        assert_eq!(desk.played(engine, "you", &[60], false), "take 2");
        r.turn(RIGHT, panel::EM_DECAY, 5);
        assert_eq!(desk.played(engine, "you", &[60], false), "take 3");
        let status = r.call("get_synth_status_and_patch", json!({})).await.unwrap();
        let said: Vec<(&str, &str)> = status["changes"]["takes"].as_array().unwrap().iter().map(|t| (t["take"].as_str().unwrap(), t["sound"].as_str().unwrap())).collect();
        assert_eq!(said, [("take 3", "Quick"), ("take 2", "Quick"), ("take 1", "Slow")]);

        let before = r.sound();
        let refused = |keep: &str| {
            let ask = json!({"patch_name": "x", "keep": keep});
            async { r.call("apply_semantic_patch", ask).await.unwrap_err() }
        };
        let gone = refused("attack from take 9").await;
        assert!(gone.contains("There is no \"take 9\". The takes are take 1 to take 3. Nothing was changed."), "{gone}");
        for unread in ["attack", "punch from take 1", "from take 1", "attack and punch from take 1"] {
            let said = refused(unread).await;
            assert!(said.contains("does not name a part and a take") && said.contains("modulation and mix. Nothing was changed."), "{said}");
        }
        let unknown = refused("attack from take eleven").await;
        assert!(unknown.contains("There is no \"take eleven\". The takes are take 1 to take 3."), "{unknown}");
        assert!(r.sound().same_sound(&before));
        assert_eq!(parts_and_take("The attack, filter and mix from Take 2").unwrap(), (vec![Part::Attack, Part::Filter, Part::Mix], "take 2".into()));
        for said in ["take 2", "2", "take two", "Take Two", "two"] {
            assert_eq!(desk.keep(&[Part::Attack], said, [false; 3]).map(|ask| ask.title).as_deref(), Ok("Attack from take 2"), "{said}");
        }

        (0..TAKES).for_each(|_| drop(desk.played(engine, "you", &[60], true)));
        assert_eq!((desk.takes().len(), desk.takes()[0].number), (TAKES, TAKES as u32 + 3));
        assert!(desk.keep(&[Part::Attack], "take 3", [false; 3]).is_err(), "the oldest went first");
        assert!(desk.keep(&[Part::Attack], "4", [false; 3]).is_ok());
    }

    /// Your sound is the one from before an assistant's first change. The person's own changes make
    /// none, a second change of the assistant's does not replace it, an undone return can be gone
    /// back to again, and "keep this sound" ends it.
    #[tokio::test]
    async fn your_sound_is_the_one_from_before_the_assistant_began() {
        let r = Rig::new("yours");
        r.turn(LEFT, panel::DLPF_CUTOFF, 77);
        assert_eq!(r.way_back(), None, "the person's own change");
        assert!(r.window.back_to_yours([false; 3]).is_err());
        let mine = r.sound();
        // What the window's dots and its banner show beside the sound itself.
        let shown = || r.window.engine().read(|s| (s.stored_patch.clone(), s.assistant_banner.patch_name.clone()));
        let before = shown();
        let edit = |cutoff: f32| r.call("apply_semantic_patch", json!({"patch_name": "Theirs", "store_as_reference": true, "patch": {"all_panels": {"cutoff": cutoff}}}));
        edit(0.2).await.unwrap();
        edit(0.9).await.unwrap();
        assert_ne!(shown(), before);
        r.window.back_to_yours([false; 3]).unwrap();
        assert!(r.sound().same_sound(&mine));
        assert_eq!(shown(), before, "the stored reference and the name come back too");

        assert_eq!(r.step(true), [RETURN]);
        assert!(r.way_back().is_some(), "the assistant's sound is here again, and so is the way back");
        assert_eq!(r.step(false), [RETURN]);
        r.turn(LEFT, panel::DLPF_CUTOFF, 30);
        assert_eq!(r.way_back(), None, "the person's own change on their own sound");

        let mine = r.sound();
        edit(0.5).await.unwrap();
        r.window.back_to_yours([false; 3]).unwrap();
        assert!(r.sound().same_sound(&mine), "a new change of the assistant's, a new sound to go back to");
        edit(0.6).await.unwrap();
        r.window.change_desk().this_is_mine();
        assert_eq!(r.way_back(), None);
    }

    /// An assistant's gesture or MIDI file that moves a control changes the sound too, and one of
    /// notes alone does not.
    #[tokio::test]
    async fn a_gesture_that_moves_a_control_has_a_way_back() {
        for moves in [false, true] {
            let r = Rig::new("gesture");
            let patch = if moves { json!({"all_panels": {"cutoff": 0.1}}) } else { json!({}) };
            let frames = json!([{"time_norm": 0.0, "note_events": []}, {"time_norm": 1.0, "patch_target": patch}]);
            r.call("play_trajectory", json!({"trajectory": {"name": "Sweep", "duration_ms": 200, "keyframes": frames}})).await.unwrap();
            assert_eq!(r.kept(), moves, "play_trajectory");

            let r = Rig::new("file");
            // One key for 2 s: 384 ticks at 96 a beat and 120 BPM.
            let track = [0, 0x90, 60, 100, 0x83, 0, 0x80, 60, 0, 0, 0xFF, 0x2F, 0];
            let mut midi = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x0D".to_vec();
            midi.extend(track);
            let path = r.dir.join("note.mid");
            std::fs::write(&path, midi).unwrap();
            let mut file = json!({"path": path.display().to_string()});
            if moves {
                file["note_automation"] = json!([{"track": 0, "panel": 1, "at_onset": {"reso_1": 0.1}, "after_ms": 100, "min_hold_ms": 200, "delayed": {"reso_1": 0.4}}]);
            }
            r.call("play_midi_file", file).await.unwrap();
            assert_eq!(r.kept(), moves, "play_midi_file");
        }
    }

    /// The hardware take in small, read back each time from the edit buffer of a synth that follows
    /// every control change: the keep moves the two controls it names and no other, and the way back
    /// ends on what the synth held before, on its 7-bit steps. What no change moved keeps its
    /// 10-bit value all through.
    #[tokio::test]
    async fn the_synth_holds_what_was_named_and_then_what_it_held_before() {
        let image = filled_image(41, "Mine");
        let synth = FakeSynth::demo(image);
        let r = Rig::on("synth", Some(synth.clone()));
        // The app's own patch, as it connects, and each change after it go out over several ticks. The
        // tuning pots stay the synth's own.
        let on_its_way = || {
            let mut left: Vec<_> = synth.edit_buffer().unwrap().patch().diff(&r.sound()).collect();
            left.retain(|(_, cc, _)| !panel::TEMPERAMENT.contains(cc));
            left
        };
        // Every continuous control the synth holds once it has the live patch, by panel (3 is the
        // mixer) and CC.
        let read = || async {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !on_its_way().is_empty() {
                assert!(std::time::Instant::now() < until, "the synth has the live patch but for {:?}", on_its_way());
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let v = r.call("pull_edit_buffer", json!({})).await.unwrap()["ten_bit"].clone();
            let rows = v["panels"].as_array().unwrap().iter().chain([&v["mixer"]]).enumerate();
            rows.flat_map(|(at, row)| row.as_object().unwrap().iter().map(move |(cc, x)| ((at, cc.parse().unwrap()), x.as_u64().unwrap() as u16)).collect::<Vec<_>>())
                .collect::<std::collections::BTreeMap<(usize, u8), u16>>()
        };
        let differ = |a: &std::collections::BTreeMap<(usize, u8), u16>, b: &std::collections::BTreeMap<(usize, u8), u16>, bits: u32| {
            a.iter().filter(|(k, x)| *x >> (10 - bits) != b[*k] >> (10 - bits)).map(|(k, _)| *k).collect::<Vec<_>>()
        };
        let (mine, sound) = (read().await, r.sound());
        for (name, attack) in [("Slow", 0.6), ("Quick", 0.2)] {
            r.call("apply_semantic_patch", json!({"patch_name": name, "patch": {"all_panels": {"em_attack": attack, "cutoff": attack}}})).await.unwrap();
            r.call("audition_chord", json!({"midi_notes": [57], "hold_ms": 100})).await.unwrap();
        }
        let quick = read().await;
        r.call("apply_semantic_patch", json!({"patch_name": "Quick", "keep": "attack from take 1", "leave": [3]})).await.unwrap();
        let kept = read().await;
        assert_eq!(differ(&quick, &kept, 10), [(0, panel::EM_ATTACK), (1, panel::EM_ATTACK)]);
        r.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
        let back = read().await;
        assert!(differ(&mine, &back, 7).is_empty(), "{:?}", differ(&mine, &back, 7));
        let moved = differ(&mine, &back, 10);
        assert!(moved.iter().all(|(_, cc)| [panel::EM_ATTACK, panel::DLPF_CUTOFF].contains(cc)), "{moved:?}");
        assert!(r.sound().same_sound(&sound), "the switches and selectors too");
    }

    /// RIGHT left alone stays through a patch for all three panels, its mixer channel and what the
    /// panels share included, and through a return.
    #[tokio::test]
    async fn a_panel_left_alone_stays() {
        let r = Rig::new("leave");
        let right = |p: &HardwarePatch| (p.panels[2], p.get(CcTarget::Mixer, mixer::CH3_VOLUME), p.get(CcTarget::Mixer, mixer::SH_CLOCK));
        let mine = r.sound();
        let patch = json!({"all_panels": {"cutoff": 0.2, "scale": "ft2"}, "mixer": {"ch1_volume": 0.5, "ch3_volume": 0.1, "sh_clock": 0.9}});
        let v = r.call("apply_semantic_patch", json!({"patch_name": "Two", "patch": patch, "leave": [3]})).await.unwrap();
        assert_eq!(right(&r.sound()), right(&mine));
        assert_eq!(v["controls"].as_array().unwrap().len(), 5, "{v}");
        assert!(v["says"].as_str().unwrap().ends_with(&format!("RIGHT stays as it is. {SHARED_STAYS_BY_NAME}")), "{v}");
        let seen = r.window.change_desk().asked().unwrap().change.says();
        assert!(seen.ends_with(&format!("RIGHT stays as it is. {SHARED_STAYS}")), "the window says it without the two names: {seen}");
        assert!(r.call("apply_semantic_patch", json!({"patch_name": "x", "leave": [4]})).await.is_err());

        r.turn(RIGHT, panel::EM_DECAY, 5);
        let now = r.sound();
        let undo = r.call("undo_or_redo", json!({"direction": "undo", "leave": [3]})).await.unwrap_err();
        assert!(undo.contains("leave goes with direction restore") && r.sound().same_sound(&now), "{undo}");
        r.call("undo_or_redo", json!({"direction": "restore", "leave": [3]})).await.unwrap();
        assert_eq!(right(&r.sound()), right(&now), "RIGHT is as the person just set it");
        assert_eq!(r.sound().panels[0], mine.panels[0]);
        assert!(r.way_back().is_some(), "RIGHT is still another than it was");
    }

    /// The control under the person's hand is not counted as changed, and the words say it stays.
    #[tokio::test]
    async fn a_control_under_the_hand_is_not_said_to_change() {
        let r = Rig::new("hand");
        r.window.engine().write(|s| s.hands.touched(LEFT, panel::DLPF_CUTOFF, Instant::now()));
        let edit = |dry| r.call("apply_semantic_patch", json!({"patch_name": "Dark", "dry_run": dry, "patch": {"all_panels": {"cutoff": 0.2}}}));
        for dry in [true, false] {
            let v = edit(dry).await.unwrap();
            assert_eq!(v["controls"].as_array().unwrap().len(), 2, "{v}");
            assert!(v["says"].as_str().unwrap().contains("2 controls on CENTER and RIGHT. 1 control you just moved by hand stays"), "{v}");
        }
    }

    /// What the person keeps stays through a change an assistant makes and through one of the
    /// assistant's that the person accepts with "Do it", and the look says so before. Both are the
    /// assistant's to undo alone, without what the person turned since. The way back leaves what is
    /// kept too, stays open for it, and is no change of the assistant's.
    #[tokio::test]
    async fn what_the_person_keeps_stays_whoever_presses_the_button() {
        for clicks in [false, true] {
            let r = Rig::new(if clicks { "kept-clicked" } else { "kept-said" });
            let mine = r.two_takes().await;
            let quick = r.sound();
            r.window.engine().write(|s| [Pin::Attack(0), Pin::Panel(2)].map(|p| s.keep(p)));
            let mut ask = json!({"patch_name": "Quick", "keep": "the attack from take 1", "dry_run": true});
            let looked = r.call("apply_semantic_patch", ask.clone()).await.unwrap();
            let says = looked["says"].as_str().unwrap();
            assert!(says.starts_with("This changes 1 control on CENTER. RIGHT stays as it is."), "{says}");
            assert!(says.ends_with("1 control you keep stays as it is."), "{says}");
            if clicks {
                let asked = r.window.change_desk().asked().unwrap().ask;
                assert_eq!(r.window.look_at(&asked).says(), says, "the strip says what the tool says");
                r.window.carry_out(&asked).unwrap();
            } else {
                ask["dry_run"] = json!(false);
                r.call("apply_semantic_patch", ask).await.unwrap();
            }
            let moved = |from: &HardwarePatch| parts::moves(from, &r.sound()).iter().map(Move::field).collect::<Vec<_>>();
            assert_eq!(moved(&quick), ["panel_2.em_attack"], "clicks: {clicks}");

            r.turn(LEFT, panel::DLPF_CUTOFF, 30);
            let undone = r.call("undo_or_redo", json!({"direction": "undo", "only": "assistant"})).await.unwrap();
            assert_eq!(undone["undone"][0]["put_back"][0]["control"], "panel_2.em_attack", "{undone}");
            assert_eq!(moved(&quick), ["panel_1.cutoff"], "the knob the person turned stays");
            assert_eq!(r.window.change_desk().asked(), None, "the strip no longer says it was changed");

            let kept = (r.sound().get(LEFT, panel::EM_ATTACK), r.sound().panels[2]);
            if clicks {
                r.window.back_to_yours([false; 3]).unwrap();
            } else {
                r.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
            }
            assert_eq!((r.sound().get(LEFT, panel::EM_ATTACK), r.sound().panels[2]), kept);
            assert!(moved(&mine).iter().all(|f| f == "panel_1.em_attack" || f.starts_with("panel_3") || f == "mixer.ch3_volume"), "{:?}", moved(&mine));
            assert!(r.way_back().is_some(), "what is kept is still another than it was");
            let refused = r.call("undo_or_redo", json!({"direction": "undo", "only": "assistant"})).await.unwrap_err();
            assert!(refused.contains("no change of the assistant's is left standing"), "{refused}");
            r.window.engine().write(|s| [Pin::Attack(0), Pin::Panel(2)].map(|p| s.hands.let_go(p)));
            r.window.back_to_yours([false; 3]).unwrap();
            assert!(r.sound().same_sound(&mine));
            assert_eq!(r.way_back(), None);
            let both = r.call("undo_or_redo", json!({"direction": "restore", "only": "assistant"})).await.unwrap_err();
            assert!(both.contains("goes with undo"), "{both}");
        }
    }

    /// The way back brings the cords drawn then, and keeps the one the person marked as plugged in
    /// since, which only a hand can pull out.
    #[tokio::test]
    async fn a_cord_plugged_in_since_stays_drawn() {
        let r = Rig::new("cords");
        r.call("apply_semantic_patch", json!({"patch_name": "Dark", "patch": {"all_panels": {"cutoff": 0.2}}})).await.unwrap();
        r.window.engine().write(|s| {
            let cords = [JackId::ExtFreqControl(1), JackId::ExtFreqControl(2)].map(|to| VirtualCable::new(JackId::Mg1Out(1), to, "wobble"));
            let ids = s.add_cables(cords.to_vec(), false).unwrap();
            s.set_cable_acknowledged(&ids[1], true);
        });
        let says = r.window.back_to_yours([false; 3]).unwrap().says();
        assert!(says.contains("Pull out 1 cord"), "{says}");
        let drawn: Vec<JackId> = r.agent.engine().live_patch().virtual_cables.iter().map(|c| c.to).collect();
        assert_eq!(drawn, [JackId::ExtFreqControl(2)]);
    }
}
