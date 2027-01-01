//! What stays as it is while others change the sound, and what the assistant changed.
//!
//! # Pins
//!
//! A pin is the player's word that something stays as it is: a whole panel, its attack, its
//! envelope, or one control. It stands until they let it go. An agent's edit leaves a pinned
//! control where it is, by the step that leaves a control under the hand
//! ([`SynthEngineState::around_hands`]), and so does each tick of a policy run, a trajectory and a
//! MIDI file ([`SynthEngineState::beside_kept`]). The player's own move is never refused: a pinned
//! control they turn stays where they turned it.
//!
//! A pin made while a run or a job goes on moves nothing. What the job has somewhere else by then
//! stands there until the job ends, and the job's restore then puts the player's own value back,
//! past the pin: a job never moves what was kept before it, so what it has to put back is its own.
//! A volume is the same: kept before the run it stands where it is set, and kept during one at the
//! level the run held ([`crate::run_mixer`]). The speaker saver may still lower it, as it may any
//! volume.
//!
//! # The assistant's changes
//!
//! Each agent's write is noted per control, with the value before it. Taking the newest of them
//! back ([`SynthEngineState::undo_assistant`]) moves only the controls that still hold what the
//! agent wrote. What the player changed since stays, and so does what they pinned. It is one undo
//! step of its own, so a plain undo takes it back again.
//!
//! A change belongs to the undo step it was made on. While that step is undone nothing of the change
//! stands, whatever the controls read: the sound under it has values of its own, and one of them can
//! be the very number the agent wrote. A redo brings the change back. A whole sound loaded over it
//! ends it, and what a job of an agent's puts back is no change ([`SynthEngineState::assistant_puts_back`]).
//!
//! Values are the 7-bit readings the live patch holds. Low bits a 10-bit write left under one are
//! not kept here, as they are not in the undo history either.

use std::collections::VecDeque;

use crate::cc::{PANEL_NAMES, mixer, panel};
use crate::hands::{HandOn, Hold};
use crate::hardware::{CcTarget, HardwarePatch};
use crate::history::{MAX_HISTORY, UndoStack};
use crate::policy::field_name;
use crate::run_mixer::Change;
use crate::semantic::{FieldInfo, MIXER_FIELDS, PANEL_FIELDS, SemanticPatch};
use crate::state::SynthEngineState;

/// How a note begins: EM ATTACK, EM DECAY and EXPAND, by which the filter opens with it.
const ATTACK: [u8; 3] = [panel::EM_ATTACK, panel::EM_DECAY, panel::DLPF_EXPAND];
/// The whole course of a note: the attack, and SUSTAIN and RELEASE after it.
const ENVELOPE: [u8; 5] = [panel::EM_ATTACK, panel::EM_DECAY, panel::EM_SUSTAIN, panel::EM_RELEASE, panel::DLPF_EXPAND];

/// Something the player keeps as it is. Panels count from 0, LEFT, to 2, RIGHT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pin {
    /// Every control of a panel, with its volume and its switch on the mixer.
    Panel(u8),
    /// How the panel's note begins: EM ATTACK, EM DECAY and EXPAND.
    Attack(u8),
    /// The panel's whole envelope: attack, decay, sustain, release and EXPAND.
    Envelope(u8),
    /// One control. The twelve TEMPERAMENT pots of a panel are one: a patch sets them together.
    Control(CcTarget, u8),
}

fn fields(target: CcTarget) -> &'static [FieldInfo] {
    match target {
        CcTarget::Panel(_) => PANEL_FIELDS,
        CcTarget::Mixer => MIXER_FIELDS,
    }
}

/// The field `cc` of `target` belongs to; `None` for a control change the synth does not have.
pub(crate) fn field_of(target: CcTarget, cc: u8) -> Option<&'static FieldInfo> {
    fields(target).iter().find(|f| f.cc.contains(&cc))
}

impl Pin {
    /// Whether it keeps `cc` of `target`.
    pub fn covers(self, target: CcTarget, cc: u8) -> bool {
        match self {
            Pin::Panel(p) => match target {
                CcTarget::Panel(q) => p == q,
                CcTarget::Mixer => [mixer::CH_ON, mixer::CH_VOLUME].iter().any(|row| row.get(usize::from(p)) == Some(&cc)),
            },
            Pin::Attack(p) => target == CcTarget::Panel(p) && ATTACK.contains(&cc),
            Pin::Envelope(p) => target == CcTarget::Panel(p) && ENVELOPE.contains(&cc),
            Pin::Control(t, c) => t == target && field_of(t, c).is_some_and(|f| f.cc.contains(&cc)),
        }
    }

    /// Every control it keeps.
    pub fn controls(self) -> impl Iterator<Item = (CcTarget, u8)> {
        let on_mixer = mixer::ALL.into_iter().map(|cc| (CcTarget::Mixer, cc));
        let on_panels = (0..3).flat_map(|p| panel::ALL.into_iter().map(move |cc| (CcTarget::Panel(p), cc)));
        on_mixer.chain(on_panels).filter(move |&(t, cc)| self.covers(t, cc))
    }

    /// Put back into `patch` every control it keeps, as `from` has it.
    pub fn put_back(self, patch: &mut HardwarePatch, from: &HardwarePatch) {
        for (target, cc) in self.controls() {
            patch.set(target, cc, from.get(target, cc));
        }
    }

    /// In a person's words: "LEFT", "LEFT attack", "LEFT envelope"; one control by its name in a
    /// patch, "panel_1.cutoff".
    pub fn name(self) -> String {
        let unit = |p: u8| PANEL_NAMES[usize::from(p.min(2))];
        match self {
            Pin::Panel(p) => unit(p).to_string(),
            Pin::Attack(p) => format!("{} attack", unit(p)),
            Pin::Envelope(p) => format!("{} envelope", unit(p)),
            // Without the place in the row of twelve, which are kept together.
            Pin::Control(t, cc) => field_name(t, cc).split('[').next().unwrap_or_default().to_string(),
        }
    }

    /// What `said` names: "left", "left attack", "left envelope", "attack" for all three panels,
    /// "left cutoff", or a control as a patch spells it, "panel_1.cutoff" or "mixer.sh_clock".
    pub fn parse(said: &str) -> Result<Vec<Pin>, String> {
        let text = said.trim().to_ascii_lowercase().replace("panel_", "panel ");
        let words: Vec<&str> = text.split([' ', '.', '-', '\t']).filter(|w| !w.is_empty()).collect();
        let unknown = || {
            format!(
                "\"{said}\" is nothing to keep. Say left, center or right for a panel, left attack, left envelope, attack for \
                 all three, or a control such as panel_1.cutoff"
            )
        };
        let (panels, rest): (Vec<u8>, &[&str]) = match words.as_slice() {
            ["mixer", name] => {
                let field = MIXER_FIELDS.iter().find(|f| f.name == *name).ok_or_else(unknown)?;
                return Ok(vec![Pin::Control(CcTarget::Mixer, field.cc[0])]);
            }
            ["panel", n, rest @ ..] => (vec![n.parse::<u8>().ok().filter(|n| (1..=3).contains(n)).ok_or_else(unknown)? - 1], rest),
            ["left", rest @ ..] => (vec![0], rest),
            ["center" | "centre", rest @ ..] => (vec![1], rest),
            ["right", rest @ ..] => (vec![2], rest),
            // Every panel at once only for a part of it: "keep everything" is no change at all.
            ["attack" | "envelope"] => (vec![0, 1, 2], &words),
            _ => return Err(unknown()),
        };
        let make: Box<dyn Fn(u8) -> Pin> = match rest {
            [] | ["panel"] => Box::new(Pin::Panel),
            ["attack"] => Box::new(Pin::Attack),
            ["envelope"] => Box::new(Pin::Envelope),
            name => {
                let name = name.join("_");
                let cc = PANEL_FIELDS.iter().find(|f| f.name == name).ok_or_else(unknown)?.cc[0];
                Box::new(move |p| Pin::Control(CcTarget::Panel(p), cc))
            }
        };
        Ok(panels.into_iter().map(make).collect())
    }
}

/// One control the assistant moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wrote {
    target: CcTarget,
    cc: u8,
    before: u8,
    after: u8,
}

/// One change of the assistant's: an edit with an undo step, and the live writes that went on
/// from it.
#[derive(Debug, Clone)]
struct Batch {
    label: String,
    /// The edit the sound stood on when it was made ([`crate::UndoStack::stands_on`]): its own, or for
    /// a live write the one before it.
    edit: Option<u64>,
    wrote: Vec<Wrote>,
}

impl Batch {
    /// Whether the edit it was made on is not undone.
    fn is_made(&self, history: &UndoStack) -> bool {
        self.edit.is_none_or(|edit| history.is_made(edit))
    }
}

/// What agents wrote, newest last, as far back as the undo history goes.
#[derive(Debug, Clone, Default)]
pub struct Assistant {
    batches: VecDeque<Batch>,
    /// Sounds loaded when the last of them was noted. Another count means someone else loaded one
    /// since, and nothing the assistant wrote before that stands.
    loads: u64,
}

impl Assistant {
    fn note(&mut self, before: &HardwarePatch, after: &HardwarePatch, edit: Option<u64>, loads: u64, label: &str) {
        if self.loads != loads {
            self.batches.clear();
        }
        // A search or a movement writes many times under one step: it is one change.
        let same = self.batches.back().is_some_and(|b| b.edit == edit);
        let last = if same { self.batches.pop_back() } else { None };
        let mut batch = last.unwrap_or_else(|| Batch { label: label.to_string(), edit, wrote: Vec::new() });
        for (target, cc, now) in after.diff(before) {
            let was = before.get(target, cc);
            match batch.wrote.iter_mut().find(|w| (w.target, w.cc) == (target, cc)) {
                Some(w) if w.after == was => w.after = now,
                // The player moved it in between: theirs is the value to go back to.
                Some(w) => (w.before, w.after) = (was, now),
                None => batch.wrote.push(Wrote { target, cc, before: was, after: now }),
            }
        }
        // What it took back itself is no change.
        batch.wrote.retain(|w| w.before != w.after);
        if batch.wrote.is_empty() {
            return;
        }
        self.batches.push_back(batch);
        while self.batches.len() > MAX_HISTORY {
            self.batches.pop_front();
        }
    }

    /// A job put `cc` of `target` back from `was` to `now`. The writes that had taken it there are
    /// gone, newest first, until one that began at `now`. With none that did, `now` is the middle of
    /// the newest of them: that one ends there again.
    fn put_back(&mut self, history: &UndoStack, target: CcTarget, cc: u8, was: u8, now: u8) {
        let mut at = was;
        let mut gone = Vec::new();
        for (i, batch) in self.batches.iter().enumerate().rev().filter(|(_, b)| b.is_made(history)) {
            let Some(w) = batch.wrote.iter().find(|w| (w.target, w.cc, w.after) == (target, cc, at)) else { continue };
            at = w.before;
            gone.push(i);
            if at == now {
                break;
            }
        }
        if at == now {
            for i in gone {
                self.batches[i].wrote.retain(|w| (w.target, w.cc) != (target, cc));
            }
        } else if let Some(&newest) = gone.first() {
            let ends = self.batches[newest].wrote.iter_mut().find(|w| (w.target, w.cc) == (target, cc));
            ends.into_iter().for_each(|w| w.after = now);
        }
        self.batches.retain(|b| !b.wrote.is_empty());
    }
}

/// What [`SynthEngineState::undo_assistant`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakenBack {
    /// What the change was.
    pub label: String,
    /// The controls put back, by name, with the value the assistant had left and the one before.
    pub put_back: Vec<(String, u8, u8)>,
    /// The controls it had moved that the player changed since, with the value they stand at.
    pub stays: Vec<(String, u8)>,
    /// The controls it had moved that the player keeps as they are.
    pub kept: Vec<String>,
    /// The speaker saver's notices.
    pub warnings: Vec<String>,
}

/// `label` without the agent's name before it.
fn plain(label: &str) -> &str {
    label.strip_prefix("Agent (").and_then(|rest| rest.split_once("): ")).map_or(label, |(_, what)| what)
}

impl SynthEngineState {
    /// Keep `pin` as it is from here. It moves nothing: what a run or a job has somewhere else stands
    /// there until that ends, and then goes back to the player's own value. False when it was kept
    /// already.
    pub fn keep(&mut self, pin: Pin) -> bool {
        self.hands.pin(pin)
    }

    /// Let a running job's `write` change the live patch and leave every kept control where it
    /// was, noting which of them it tried to move ([`crate::hands::Hands::take_news`]). For use
    /// inside [`Self::live_as_set`], whose saver looks at the patch after it, so a peak that was
    /// put back lowers no volume.
    pub(crate) fn beside_kept(&mut self, write: impl FnOnce(&mut Self)) {
        let kept: Vec<(HandOn, u8)> = self.hands.kept().into_iter().map(|h| (h, self.live_patch.get(h.target, h.cc))).collect();
        write(self);
        for (h, was) in kept {
            if self.live_patch.get(h.target, h.cc) != was {
                self.live_patch.set(h.target, h.cc, was);
                self.hands.job_tried(h);
            }
        }
    }

    /// [`Self::set_sound_live`] for a MIDI file's step, which leaves what is kept.
    pub fn set_sound_by_job(&mut self, sem: &SemanticPatch) -> Vec<String> {
        self.live_as_set(Change::Sound, &[], |s| s.beside_kept(|s| sem.write_into(&mut s.live_patch)))
    }

    /// [`Self::set_ccs_live`] for a MIDI file's step, which leaves what is kept.
    pub fn set_ccs_by_job(&mut self, ccs: &[(CcTarget, u8, u8)]) -> Vec<String> {
        self.live_as_set(Change::Control, &[], |s| s.beside_kept(|s| ccs.iter().for_each(|&(t, cc, v)| s.live_patch.set(t, cc, v))))
    }

    /// Run an agent's `edit` and note what it moved, as `name` when it makes no undo step of its
    /// own to name it by. An undo or a redo in it brings back what was there and is no change.
    pub fn by_assistant<R>(&mut self, name: &str, edit: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.own_patch();
        let (last, stood_on, loads) = (self.history.latest_edit(), self.history.stands_on(), self.sounds_loaded);
        let done = edit(self);
        let now = self.history.stands_on();
        let new_step = self.history.latest_edit() != last;
        if new_step || now == stood_on {
            let own_step = new_step.then(|| self.history.recent_labels(1).pop()).flatten();
            self.assistant.note(&before, &self.own_patch(), now, loads, plain(own_step.as_deref().unwrap_or(name)));
            self.assistant.loads = self.sounds_loaded;
        }
        done
    }

    /// Run `edit`, by which a job of an agent's puts back what it moved. That is no change of its
    /// own, and what it takes back no longer stands.
    pub fn assistant_puts_back<R>(&mut self, edit: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.own_patch();
        let done = edit(self);
        for (target, cc, now) in self.own_patch().diff(&before) {
            self.assistant.put_back(&self.history, target, cc, before.get(target, cc), now);
        }
        done
    }

    /// The player set `cc` of `target` by hand to where it stands now. Where that is the very value
    /// the assistant had written, it is the player's from here.
    pub(crate) fn no_longer_the_assistants(&mut self, target: CcTarget, cc: u8) {
        let now = self.setting(target, cc);
        for batch in &mut self.assistant.batches {
            batch.wrote.retain(|w| (w.target, w.cc, w.after) != (target, cc, now));
        }
    }

    /// The newest of the assistant's changes that is not undone, with a control that still holds what
    /// it wrote and that the player does not keep.
    fn standing(&self) -> Option<&Batch> {
        let stands = |w: &Wrote| self.setting(w.target, w.cc) == w.after && !self.hands.pinned(w.target, w.cc);
        let newest = self.assistant.batches.iter().rev().filter(|b| b.is_made(&self.history)).find(|b| b.wrote.iter().any(stands));
        newest.filter(|_| self.assistant.loads == self.sounds_loaded)
    }

    /// What [`Self::undo_assistant`] would take back now; `None` with nothing of the assistant's
    /// left standing.
    pub fn assistants_change(&self) -> Option<&str> {
        self.standing().map(|b| b.label.as_str())
    }

    /// Take back the newest of the assistant's changes that still stands: each control that holds
    /// what it wrote goes back to its value from before. What the player changed since stays, and
    /// so does what they keep. One undo step.
    pub fn undo_assistant(&mut self) -> Option<TakenBack> {
        let Batch { label, wrote, .. } = self.standing()?.clone();
        let mut out = TakenBack { label, ..Default::default() };
        let mut back = Vec::new();
        for w in wrote {
            let (field, now) = (field_name(w.target, w.cc), self.setting(w.target, w.cc));
            if now != w.after {
                out.stays.push((field, now));
            } else if self.hands.pinned(w.target, w.cc) {
                out.kept.push(field);
            } else {
                out.put_back.push((field, w.after, w.before));
                back.push(w);
            }
        }
        let step = format!("Undo only: {}", out.label);
        out.warnings = self.edit(step, |hw| back.iter().for_each(|w| hw.set(w.target, w.cc, w.before))).warnings;
        Some(out)
    }

    /// `sound`, a gesture's at 10 bits, with every control the gesture must leave as the live patch
    /// has it, for the dumps that carry it.
    pub fn beside_kept_sound(&self, sound: &SemanticPatch) -> SemanticPatch {
        let kept = self.hands.kept();
        if kept.is_empty() {
            return *sound;
        }
        sound.applied(&self.semantic().only(|t, cc| kept.iter().any(|h| (h.target, h.cc) == (t, cc))))
    }

    /// The names of what the player keeps, in the order they said so.
    pub fn kept_names(&self) -> Vec<String> {
        self.hands.pins().iter().map(|p| p.name()).collect()
    }
}

/// `held` in one line for an answer or the log: each reason with its controls. Pinned controls go
/// by the pin's name where `pins` has one that covers them, so a whole panel is one word.
pub fn said(held: &[HandOn], pins: &[Pin]) -> String {
    let mut parts = Vec::new();
    for by in [Hold::Moved, Hold::Taken, Hold::Pinned] {
        let of: Vec<&HandOn> = held.iter().filter(|h| h.by == by).collect();
        let mut names: Vec<String> = Vec::new();
        for h in &of {
            let pin = pins.iter().find(|p| by == Hold::Pinned && p.covers(h.target, h.cc));
            let name = pin.map_or_else(|| h.name(), |p| p.name());
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if let Some(longest) = of.iter().map(|h| h.left).max() {
            let why = match by {
                Hold::Moved => format!("which the person just moved in the window (theirs for {} s more)", longest.as_secs() + 1),
                Hold::Taken => "which the person took by turning it on the synth (theirs until the job ends)".to_string(),
                Hold::Pinned => "which the person keeps as it is (until they let it go)".to_string(),
            };
            parts.push(format!("{}, {why}", names.join(", ")));
        }
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::semantic::PartialSemanticPatch;

    const LEFT: CcTarget = CcTarget::Panel(0);
    const CENTER: CcTarget = CcTarget::Panel(1);

    fn partial(text: &str) -> PartialSemanticPatch {
        serde_json::from_str(text).unwrap()
    }

    /// An agent's edit as the server makes it: noted, and beside what the player holds.
    fn agent(s: &mut SynthEngineState, label: &str, patch: &str) -> Vec<String> {
        let patch = partial(patch);
        let ((), held) = s.by_assistant("edit", |s| s.around_hands(Instant::now(), |s| drop(s.apply_semantic(format!("Agent (x): {label}"), &patch))));
        held.controls.iter().map(HandOn::name).collect()
    }

    fn by_hand(s: &mut SynthEngineState, target: CcTarget, cc: u8, value: u8) {
        s.set_cc_live(target, cc, value);
        s.set_by_hand(target, cc);
    }

    #[test]
    fn a_pin_covers_its_controls_and_no_other() {
        let named = |said: &str| Pin::parse(said).unwrap().into_iter().map(Pin::name).collect::<Vec<_>>();
        assert_eq!(named("LEFT"), ["LEFT"]);
        assert_eq!(named("panel_2"), ["CENTER"]);
        assert_eq!(named("left attack"), ["LEFT attack"]);
        assert_eq!(named("right.envelope"), ["RIGHT envelope"]);
        assert_eq!(named("attack"), ["LEFT attack", "CENTER attack", "RIGHT attack"]);
        assert_eq!(named("panel_3.em_attack"), ["panel_3.em_attack"]);
        assert_eq!(named("left reso_1"), ["panel_1.reso_1"]);
        assert_eq!(named("mixer.sh_clock"), ["mixer.sh_clock"]);
        assert_eq!(named("panel_1.temperament_cents"), ["panel_1.temperament_cents"]);
        for nothing in ["", "everything", "panel_4", "left wobble", "mixer", "panel", "panel_0.cutoff"] {
            assert!(Pin::parse(nothing).unwrap_err().contains("panel_1.cutoff"), "{nothing}");
        }
        let count = |pin: Pin| pin.controls().count();
        assert_eq!(count(Pin::Panel(0)), panel::ALL.len() + 2, "with its volume and its switch");
        assert!(Pin::Panel(0).covers(CcTarget::Mixer, mixer::CH1_VOLUME) && !Pin::Panel(0).covers(CcTarget::Mixer, mixer::CH2_VOLUME));
        assert!(!Pin::Panel(0).covers(CENTER, panel::DLPF_CUTOFF));
        assert_eq!((count(Pin::Attack(1)), count(Pin::Envelope(1))), (3, 5));
        assert_eq!(count(Pin::Control(LEFT, panel::TEMPERAMENT[4])), 12, "a patch sets the twelve together");
    }

    /// An agent's edit, a load, an undo and a morph leave a pinned panel as it is and move the rest.
    /// The player's own move of it goes through, and then that is where it stays.
    #[test]
    fn an_agent_leaves_what_is_pinned_and_the_player_does_not() {
        let mut s = SynthEngineState::default();
        s.edit("start", |hw| (0..3).for_each(|p| hw.set(CcTarget::Panel(p), panel::EM_ATTACK, 40)));
        s.hands.pin(Pin::Attack(0));
        let left_alone = agent(&mut s, "Slow", r#"{"all_panels": {"em_attack": 0.8, "cutoff": 0.2}}"#);
        assert_eq!(left_alone, ["panel_1.em_attack"]);
        let attack = |s: &SynthEngineState| [0, 1].map(|p| s.live_patch.get(CcTarget::Panel(p), panel::EM_ATTACK));
        assert_eq!(attack(&s), [40, 102]);
        assert_eq!(s.live_patch.get(LEFT, panel::DLPF_CUTOFF), 25, "the rest of LEFT is open");

        s.around_hands(Instant::now(), |s| drop(s.load_patch("other", HardwarePatch::default())));
        assert_eq!(attack(&s)[0], 40, "a load by an agent");
        s.around_hands(Instant::now(), |s| drop(s.undo()));
        assert_eq!(attack(&s), [40, 102]);

        by_hand(&mut s, LEFT, panel::EM_ATTACK, 90);
        assert_eq!(attack(&s)[0], 90, "the player's own hand is never refused");
        agent(&mut s, "Fast", r#"{"all_panels": {"em_attack": 0.0}}"#);
        assert_eq!(attack(&s), [90, 0]);
        assert!(s.hands.let_go(Pin::Attack(0)) && !s.hands.let_go(Pin::Attack(0)));
        agent(&mut s, "Fast", r#"{"all_panels": {"em_attack": 0.0}}"#);
        assert_eq!(attack(&s), [0, 0]);
    }

    /// The setup of a run the person starts leaves what they keep, and the window names it though
    /// no tick of the run asks for it again.
    #[test]
    fn what_a_persons_own_setup_did_not_get_is_named_once() {
        let mut s = SynthEngineState::default();
        s.live_patch.set(LEFT, panel::RESO_1, 10);
        s.keep(Pin::Panel(0));
        let (_, back) = s.around_kept(|s| drop(s.set_cc_live(LEFT, panel::RESO_1, 99)));
        assert_eq!((s.live_patch.get(LEFT, panel::RESO_1), back.controls.len()), (10, 1));
        assert_eq!(s.hands.kept_from_the_job(), ["LEFT"]);
        assert!(s.hands.take_news().is_empty(), "the caller tells of these itself");
    }

    /// A policy run's write and a file's step leave a pinned control, say which they tried to
    /// move, and move every other.
    #[test]
    fn a_running_job_leaves_what_is_pinned() {
        let mut s = SynthEngineState::default();
        by_hand(&mut s, CcTarget::Mixer, mixer::CH1_VOLUME, 90);
        s.live_patch.set(LEFT, panel::RESO_1, 10);
        s.keep(Pin::Panel(0));
        s.begin_run();
        s.set_run_ccs(&[(CcTarget::Mixer, mixer::CH1_VOLUME, 20), (LEFT, panel::RESO_1, 99), (CENTER, panel::RESO_1, 99)]);
        assert_eq!(s.live_patch.get(CcTarget::Mixer, mixer::CH1_VOLUME), 90, "kept before the run: where it is set");
        assert_eq!([LEFT, CENTER].map(|t| s.live_patch.get(t, panel::RESO_1)), [10, 99]);
        let news = s.hands.take_news();
        assert_eq!(news.iter().map(HandOn::name).collect::<Vec<_>>(), ["mixer.ch1_volume", "panel_1.reso_1"]);
        assert_eq!(s.hands.kept_from_the_job(), ["LEFT"], "one name for the window");
        s.set_run_ccs(&[(LEFT, panel::RESO_1, 98)]);
        assert!(s.hands.take_news().is_empty(), "each is told once");
        s.end_run();

        let mut sem = s.semantic();
        sem.panels[0].cutoff = 0.1;
        sem.panels[1].cutoff = 0.1;
        let was = s.live_patch.get(LEFT, panel::DLPF_CUTOFF);
        s.set_sound_by_job(&sem);
        s.set_ccs_by_job(&[(LEFT, panel::DLPF_PEAK, 127), (LEFT, panel::RESO_INT, 127), (CENTER, panel::DLPF_PEAK, 77)]);
        assert_eq!((s.live_patch.get(LEFT, panel::DLPF_CUTOFF), s.live_patch.get(CENTER, panel::DLPF_CUTOFF)), (was, 13));
        assert_eq!(s.live_patch.get(CENTER, panel::DLPF_PEAK), 77);
        assert_eq!(s.live_patch.get(CcTarget::Mixer, mixer::CH1_VOLUME), 90, "no peak was let in, so the saver lowers nothing");
    }

    /// Keep pressed while a run holds a volume down moves nothing, and the run's stop gives back
    /// where it is set. The player's own turn of it sounds at once.
    #[test]
    fn a_volume_kept_during_a_run_stands_and_comes_back_at_the_stop() {
        const VOLUME: (CcTarget, u8) = (CcTarget::Mixer, mixer::CH1_VOLUME);
        for turned in [false, true] {
            let mut s = SynthEngineState::default();
            by_hand(&mut s, VOLUME.0, VOLUME.1, 90);
            s.begin_run();
            s.set_run_ccs(&[(VOLUME.0, VOLUME.1, 0)]);
            s.keep(Pin::Panel(0));
            assert_eq!(s.live_patch.get(VOLUME.0, VOLUME.1), 0, "a key may be down");
            s.set_run_ccs(&[(VOLUME.0, VOLUME.1, 100)]);
            assert_eq!(s.live_patch.get(VOLUME.0, VOLUME.1), 0, "nor does the run move it");
            if turned {
                by_hand(&mut s, VOLUME.0, VOLUME.1, 70);
                assert_eq!(s.live_patch.get(VOLUME.0, VOLUME.1), 70, "the player's own hand is never refused");
            }
            let back = s.end_run().unwrap();
            assert_eq!(back.back, if turned { vec![] } else { vec![(VOLUME.0, VOLUME.1, 0, 90)] });
        }
    }

    /// A sweep has the cutoff somewhere else when the player presses Keep. As it puts its start back
    /// the player's own value returns past the pin, but not over a knob they turned since.
    #[test]
    fn a_job_puts_back_what_it_moved_before_the_keep() {
        for turned in [false, true] {
            let mut s = SynthEngineState::default();
            s.edit("mine", |hw| hw.set(LEFT, panel::DLPF_CUTOFF, 100));
            let start = s.semantic();
            agent(&mut s, "a point", r#"{"panel_1": {"cutoff": 0.05}}"#);
            s.keep(Pin::Panel(0));
            if turned {
                by_hand(&mut s, LEFT, panel::DLPF_CUTOFF, 44);
                assert!(s.hands.take(LEFT, panel::DLPF_CUTOFF), "one they keep is theirs too once they turn it");
            }
            let ((), held) = s.around_moved(Instant::now(), |s| drop(s.set_sound_live(&start)));
            assert_eq!(s.live_patch.get(LEFT, panel::DLPF_CUTOFF), if turned { 44 } else { 100 });
            assert_eq!(held.controls.len(), usize::from(turned));
        }
    }

    /// Taking back the assistant's change moves only what still holds it, in one undo step. A knob
    /// the player turned since stays, and the next press reaches the change before.
    #[test]
    fn only_the_assistants_change_is_undone() {
        let mut s = SynthEngineState::default();
        s.edit("start", |hw| hw.set(LEFT, panel::DLPF_CUTOFF, 64));
        assert_eq!(s.assistants_change(), None);
        agent(&mut s, "Dark", r#"{"panel_1": {"cutoff": 0.1, "reso_1": 0.9}}"#);
        agent(&mut s, "Soft", r#"{"panel_1": {"em_attack": 0.5, "peak": 0.5, "em_release": 0.5}}"#);
        let after = s.live_patch.clone();
        by_hand(&mut s, LEFT, panel::DLPF_PEAK, 11);
        by_hand(&mut s, CENTER, panel::DLPF_CUTOFF, 12);
        let steps = s.history.len().0;
        assert_eq!(s.assistants_change(), Some("Soft"));
        let back = s.undo_assistant().unwrap();
        assert_eq!(back.label, "Soft");
        assert_eq!(back.put_back.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["panel_1.em_attack", "panel_1.em_release"]);
        assert_eq!(back.stays, [("panel_1.peak".to_string(), 11)]);
        let live = |s: &SynthEngineState, cc| s.live_patch.get(LEFT, cc);
        let init = HardwarePatch::default();
        assert_eq!(live(&s, panel::EM_ATTACK), init.get(LEFT, panel::EM_ATTACK));
        assert_eq!((live(&s, panel::DLPF_PEAK), s.live_patch.get(CENTER, panel::DLPF_CUTOFF)), (11, 12), "the player's own");
        assert_eq!(live(&s, panel::DLPF_CUTOFF), 13, "the change before it stands");
        assert_eq!(s.history.len().0, steps + 1, "one undo step");

        assert_eq!(s.undo().as_deref(), Some("Undo only: Soft"));
        assert_eq!(live(&s, panel::EM_ATTACK), after.get(LEFT, panel::EM_ATTACK));
        assert_eq!(s.assistants_change(), Some("Soft"), "a plain undo brings it back whole");
        s.undo_assistant().unwrap();
        assert_eq!(s.undo_assistant().unwrap().label, "Dark");
        assert_eq!(live(&s, panel::DLPF_CUTOFF), 64);
        assert_eq!(s.undo_assistant(), None);
    }

    /// A control the player set to the very value the assistant wrote is theirs, one they keep stays
    /// as it is, and a sound they loaded leaves nothing of the assistant's to take back.
    #[test]
    fn what_became_the_players_is_not_taken_back() {
        let mut s = SynthEngineState::default();
        agent(&mut s, "Dark", r#"{"panel_1": {"cutoff": 0.1, "reso_1": 0.9, "reso_2": 0.9}}"#);
        by_hand(&mut s, LEFT, panel::DLPF_CUTOFF, 13);
        s.hands.pin(Pin::Control(LEFT, panel::RESO_1));
        let back = s.undo_assistant().unwrap();
        assert_eq!(back.put_back.len(), 1, "{back:?}");
        assert_eq!(back.kept, ["panel_1.reso_1"]);
        assert_eq!(s.live_patch.get(LEFT, panel::DLPF_CUTOFF), 13);
        assert_eq!(s.assistants_change(), None, "what is left of it is kept or the player's");
        s.hands.let_go(Pin::Control(LEFT, panel::RESO_1));
        assert_eq!(s.assistants_change(), Some("Dark"));
        let same = s.live_patch.clone();
        s.load_patch("theirs", same);
        assert_eq!(s.assistants_change(), None);
    }

    /// The player's sound, an assistant's start state over it, and a change over that which writes RESO 1
    /// to the very value the player's sound has.
    fn over_a_start_state() -> (SynthEngineState, HardwarePatch) {
        let mut s = SynthEngineState::default();
        s.edit("mine", |hw| {
            hw.set(LEFT, panel::RESO_1, 0);
            hw.set(LEFT, panel::DLPF_CUTOFF, 64);
        });
        let mine = s.live_patch.clone();
        agent(&mut s, "Start state", r#"{"panel_1": {"cutoff": 0.1, "reso_1": 0.9}}"#);
        agent(&mut s, "Pulse take", r#"{"panel_1": {"cutoff": 0.8, "reso_1": 0.0}}"#);
        (s, mine)
    }

    /// Once the player's sound is back by plain undos, nothing the assistant wrote before that stands,
    /// also where a write of its own has the very value the player's sound has. A redo brings its
    /// change back, and the offer with it.
    #[test]
    fn an_undone_change_leaves_nothing_of_the_assistants_standing() {
        let (mut s, mine) = over_a_start_state();
        s.undo().unwrap();
        assert_eq!(s.assistants_change(), Some("Start state"), "the one before it stands");
        s.undo().unwrap();
        assert!(s.live_patch.same_sound(&mine));
        assert_eq!(s.assistants_change(), None);
        assert_eq!(s.undo_assistant(), None);
        assert!(s.live_patch.same_sound(&mine), "the button moved nothing");

        (0..2).for_each(|_| drop(s.redo().unwrap()));
        assert_eq!(s.assistants_change(), Some("Pulse take"));
        (0..2).for_each(|_| drop(s.undo().unwrap()));
        by_hand(&mut s, CENTER, panel::DLPF_CUTOFF, 12);
        s.edit("the player's own step", |hw| hw.set(CENTER, panel::EM_ATTACK, 33));
        assert_eq!(s.assistants_change(), None, "nor after a step of the player's, which ends the redo");
    }

    /// Nor does anything of it stand once the whole sound was put back over it in one step.
    #[test]
    fn a_sound_given_back_leaves_nothing_of_the_assistants_standing() {
        let (mut s, mine) = over_a_start_state();
        s.load_patch("Back to your sound", mine.clone());
        assert_eq!(s.assistants_change(), None);
        assert_eq!(s.undo_assistant(), None);
        s.by_assistant("pull_edit_buffer", |_| ());
        assert_eq!(s.assistants_change(), None, "nor when the assistant calls again");
        assert!(s.live_patch.same_sound(&mine));
    }

    /// A job that opens an undo step of its own on the way and then puts back what it held has changed
    /// nothing that stands: taking the giving back for a change would offer to undo that.
    #[test]
    fn what_a_job_put_back_is_no_change() {
        let mut s = SynthEngineState::default();
        s.edit("mine", |hw| hw.set(LEFT, panel::DLPF_CUTOFF, 64));
        let mine = s.semantic();
        s.by_assistant("calibrate_tuning", |s| drop(s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 100)));
        s.begin_gesture("Pot gain take");
        s.assistant_puts_back(|s| drop(s.set_sound_live(&mine)));
        assert_eq!(s.assistants_change(), None);
        assert_eq!(s.undo_assistant(), None);
        assert_eq!(s.live_patch.get(LEFT, panel::DLPF_CUTOFF), 64);

        // What it changed before the job stands as it did.
        agent(&mut s, "Dark", r#"{"panel_1": {"cutoff": 0.1}}"#);
        let dark = s.semantic();
        s.by_assistant("calibrate_tuning", |s| drop(s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 100)));
        s.assistant_puts_back(|s| drop(s.set_sound_live(&dark)));
        assert_eq!(s.assistants_change(), Some("Dark"));
        s.undo_assistant().unwrap();
        assert_eq!(s.live_patch.get(LEFT, panel::DLPF_CUTOFF), 64);
    }

    /// Writes that go on under one step are one change, which goes back to where it began. What an
    /// agent took back itself is no change.
    #[test]
    fn a_search_is_one_change() {
        let mut s = SynthEngineState::default();
        let start = s.live_patch.get(LEFT, panel::DLPF_CUTOFF);
        s.begin_gesture("Search: bright");
        for v in [20, 90, 50] {
            s.by_assistant("search_patch", |s| drop(s.set_cc_live(LEFT, panel::DLPF_CUTOFF, v)));
        }
        assert_eq!(s.assistants_change(), Some("search_patch"));
        s.undo_assistant().unwrap();
        assert_eq!(s.live_patch.get(LEFT, panel::DLPF_CUTOFF), start);
        agent(&mut s, "Dark", r#"{"panel_1": {"cutoff": 0.1}}"#);
        s.by_assistant("undo_or_redo", |s| drop(s.undo()));
        assert_eq!(s.assistants_change(), None);
    }
}
