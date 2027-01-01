//! Bounded undo/redo history of whole hardware patches.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::hardware::HardwarePatch;
use crate::run_mixer::HandMarks;

/// Maximum entries kept on each stack.
pub const MAX_HISTORY: usize = 100;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// What the change was, e.g. "Agent (session 3): Slow Brass" or "Manual Knob Edit".
    pub label: String,
    /// The patch as it was before the change.
    pub patch: HardwarePatch,
    /// Which of its mixer volumes and switches were set by hand.
    pub marks: HandMarks,
    /// The tag of the place it leads to ([`UndoStack::tag`]).
    #[serde(default)]
    pub tag: u64,
    /// Which edit it is ([`UndoStack::latest_edit`]), the same through an undo and a redo of it.
    #[serde(default)]
    pub edit: u64,
    /// The sound the synth's edit buffer brought, where the change was a read of it.
    #[serde(default)]
    pub read: Option<Box<HardwarePatch>>,
}

#[derive(Debug, Clone, Default)]
pub struct UndoStack {
    revision: u64,
    latest_edit: Option<u64>,
    tag: u64,
    tagged: u64,
    undo: VecDeque<HistoryEntry>,
    redo: VecDeque<HistoryEntry>,
}

impl UndoStack {
    /// Invalidates a comparison even if edits followed by Undo reach identical settings.
    pub fn revision(&self) -> u64 { self.revision }

    /// Revision of the newest edit, even if it is currently undone. A new
    /// edit after Undo has a different identity even with the same label
    /// and values. Undo and Redo alone never replace this identity.
    pub fn latest_edit(&self) -> Option<u64> { self.latest_edit }

    /// The edit the sound stands on: the newest that is not undone. `None` at the bottom.
    pub fn stands_on(&self) -> Option<u64> { self.undo.back().map(|e| e.edit) }

    /// Whether `edit` is made and not undone, as far back as the history goes.
    pub fn is_made(&self, edit: u64) -> bool { self.undo.iter().any(|e| e.edit == edit) }

    /// The edit the sound stands on was a read of the synth, which brought `sound`.
    pub(crate) fn was_read(&mut self, sound: HardwarePatch) {
        if let Some(e) = self.undo.back_mut() {
            e.read = Some(Box::new(sound));
        }
    }

    /// Whether undo alone led here from `from`, which the sound stood on ([`Self::stands_on`]), and all
    /// it took back were reads of the synth with nothing moved after them: nobody made that sound.
    pub fn undid_only_reads(&self, from: Option<u64>) -> bool {
        let undone = |e: &&HistoryEntry| Some(e.edit) > self.stands_on() && Some(e.edit) <= from;
        let as_read = |e: &HistoryEntry| e.read.as_ref().is_some_and(|read| read.same_sound(&e.patch));
        self.stands_on() < from && self.redo.iter().filter(undone).all(as_read)
    }

    /// What a caller marked this place in the history with, 0 until one does. A new edit keeps it, a
    /// whole sound loaded starts at 0, and Undo and Redo bring back the one of the place they lead
    /// to. The server's change desk says with it which sound is the person's from there.
    pub fn tag(&self) -> u64 { self.tag }
    pub fn set_tag(&mut self, tag: u64) {
        self.tag = tag;
        self.tagged += u64::from(tag != 0);
    }

    /// Moves each time a caller tags a place, also with the tag it has already. The engine tells by
    /// it, as a sound it waited for comes from the synth, whether a caller made a change meanwhile.
    pub fn tagged(&self) -> u64 { self.tagged }

    /// The actual destination of the next step. Controls arriving between
    /// steps may change the opposite stack without adding a new edit.
    pub fn undo_target(&self) -> Option<&HardwarePatch> { self.undo.back().map(|e| &e.patch) }
    pub fn redo_target(&self) -> Option<&HardwarePatch> { self.redo.back().map(|e| &e.patch) }

    /// Make room on the caller's thread for an A/B interrupted by a MIDI control.
    pub(crate) fn reserve_compare(&mut self) {
        self.undo.reserve(1);
    }

    /// An undoable edit already saved the temporary preview. Replace that entry so one
    /// undo restores the draft and a second undo reaches the edit preceding the compare.
    /// A bare control move saved nothing, so it needs its own entry.
    pub(crate) fn recover_compare(&mut self, revision: u64, shown: &HardwarePatch, draft: HistoryEntry) {
        if self.revision != revision && let Some(last) = self.undo.back_mut() && last.patch == *shown {
            *last = HistoryEntry { tag: last.tag, edit: last.edit, ..draft };
        } else {
            self.push(draft.label, draft.patch, draft.marks);
        }
    }

    /// Record `before`, with its `marks`, ahead of a change labelled `label`. Clears redo. A caller
    /// outside this crate goes through [`crate::SynthEngineState::push_undo`].
    pub(crate) fn push(&mut self, label: impl Into<String>, before: HardwarePatch, marks: HandMarks) {
        self.revision = self.revision.wrapping_add(1);
        self.latest_edit = Some(self.revision);
        self.undo.push_back(HistoryEntry { label: label.into(), patch: before, marks, tag: self.tag, edit: self.revision, read: None });
        while self.undo.len() > MAX_HISTORY {
            self.undo.pop_front();
        }
        self.redo.clear();
    }

    /// Step back. Returns the entry to restore, with the label undone.
    pub(crate) fn undo(&mut self, current: HardwarePatch, marks: HandMarks) -> Option<HistoryEntry> {
        let entry = self.undo.pop_back()?;
        self.revision = self.revision.wrapping_add(1);
        let tag = std::mem::replace(&mut self.tag, entry.tag);
        self.redo.push_back(HistoryEntry { patch: current, marks, tag, label: entry.label.clone(), edit: entry.edit, read: entry.read.clone() });
        while self.redo.len() > MAX_HISTORY {
            self.redo.pop_front();
        }
        Some(entry)
    }

    /// Step forward. Returns the entry to restore, with the label redone.
    pub(crate) fn redo(&mut self, current: HardwarePatch, marks: HandMarks) -> Option<HistoryEntry> {
        let entry = self.redo.pop_back()?;
        self.revision = self.revision.wrapping_add(1);
        let tag = std::mem::replace(&mut self.tag, entry.tag);
        self.undo.push_back(HistoryEntry { patch: current, marks, tag, label: entry.label.clone(), edit: entry.edit, read: entry.read.clone() });
        while self.undo.len() > MAX_HISTORY {
            self.undo.pop_front();
        }
        Some(entry)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Most recent undo labels, newest first.
    pub fn recent_labels(&self, n: usize) -> Vec<String> {
        self.undo.iter().rev().take(n).map(|e| e.label.clone()).collect()
    }

    pub fn len(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::panel;
    use crate::hardware::CcTarget;

    fn with_cutoff(v: u8) -> HardwarePatch {
        let mut p = HardwarePatch::default();
        p.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, v);
        p
    }

    #[test]
    fn undo_redo_cycle() {
        let mut h = UndoStack::default();
        let none = HandMarks::default();
        h.push("a", with_cutoff(1), none);
        h.push("b", with_cutoff(2), none);
        let undone = h.undo(with_cutoff(3), none).unwrap();
        assert_eq!(undone.label, "b");
        assert_eq!(undone.patch, with_cutoff(2));
        let redone = h.redo(undone.patch, none).unwrap();
        assert_eq!(redone.patch, with_cutoff(3));
        assert_eq!(h.recent_labels(5), vec!["b".to_string(), "a".to_string()]);
    }

    /// Undone reads are told from work: a control moved after the read, a step over it and a new edit
    /// since are somebody's.
    #[test]
    fn only_reads_that_nobody_touched_count_as_undone_reads() {
        let none = HandMarks::default();
        let read = |h: &mut UndoStack, before, brought| {
            h.push("read", with_cutoff(before), none);
            h.was_read(with_cutoff(brought));
        };
        let mut h = UndoStack::default();
        h.push("a", with_cutoff(1), none);
        read(&mut h, 2, 3);
        read(&mut h, 3, 4);
        let from = h.stands_on();
        assert!(!h.undid_only_reads(from), "nothing is undone");
        h.undo(with_cutoff(4), none);
        h.undo(with_cutoff(3), none);
        assert!(h.undid_only_reads(from));
        h.undo(with_cutoff(2), none);
        assert!(!h.undid_only_reads(from), "with the step under them");

        let mut h = UndoStack::default();
        read(&mut h, 2, 3);
        let from = h.stands_on();
        h.undo(with_cutoff(9), none);
        assert!(!h.undid_only_reads(from), "a control was moved after the read");
        h.push("b", with_cutoff(2), none);
        assert!(!h.undid_only_reads(from), "a new edit since");
    }

    #[test]
    fn new_edit_clears_redo_and_history_is_bounded() {
        let mut h = UndoStack::default();
        for i in 0..150u8 {
            h.push(format!("e{i}"), with_cutoff(i % 128), HandMarks::default());
        }
        assert_eq!(h.len().0, MAX_HISTORY);
        h.undo(with_cutoff(0), HandMarks::default());
        assert!(h.can_redo());
        h.push("new", with_cutoff(9), HandMarks::default());
        assert!(!h.can_redo());
    }
}
