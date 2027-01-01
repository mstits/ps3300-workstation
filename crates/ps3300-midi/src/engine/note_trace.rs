//! Optional evidence for a bounded replay window. One preallocated slot
//! per logical note, filled only by its own worker command. There is no
//! waiter, retry or extra message. A refused or discarded command leaves
//! the slot empty. Stopping the replay drops the reader, and completion or
//! disposal of the last command releases the remaining references.
use crate::send_log::Message;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// Keep a small diagnostic excerpt, even for a very long policy.
pub const TRACE_NOTES: usize = 128;
/// Allow an attack and release for each of the 128 indexed replay starts.
pub const REPLAY_NOTES: usize = 2 * TRACE_NOTES;

/// What the worker did with one logical note at dispatch time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteDispatch {
    /// The actual send-log entry for this call, including a refusal.
    Port(Message),
    /// Another owner is holding this physical key.
    Shared,
    /// This panel had no claim on the key it asked to release.
    Unowned,
    /// The connection was holding notes. No claim about eventual delivery.
    Deferred,
    /// No matching send observed inside the command.
    Unknown,
}

/// Channel is the actual worker's channel at dispatch, zero based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteReceipt {
    pub channel: u8,
    pub dispatch: NoteDispatch,
}

/// One command, potentially several keys. The interval includes submission
/// itself. Neither timestamp claims that the MIDI device received anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchTiming {
    pub enqueue: Instant,
    pub drain: Instant,
    /// Nominal worker grid place served, independent of actual wake time.
    pub grid: Option<Instant>,
}

type Slot = OnceLock<(NoteReceipt, Option<BatchTiming>)>;
type Slots = Arc<[Slot]>;

/// One reader for a policy's selected note batches. Indices are in
/// decision order. A missing receipt never means that a note was silent.
pub struct PolicyNoteTrace {
    entries: Slots,
    next: usize,
}

impl Default for PolicyNoteTrace {
    fn default() -> Self {
        Self::with_slots(TRACE_NOTES)
    }
}

impl PolicyNoteTrace {
    /// Separate storage for notes outside the selected replay window. An
    /// earlier burst must never consume any of the window's own receipts.
    pub fn outside_window() -> Self {
        Self::with_slots(REPLAY_NOTES)
    }

    fn with_slots(count: usize) -> Self {
        Self { entries: (0..count).map(|_| OnceLock::new()).collect(), next: 0 }
    }

    /// Only a queued or executing command can hold a second reference.
    /// A dropped command can leave entries empty after this returns false.
    pub fn pending(&self) -> bool {
        Arc::strong_count(&self.entries) > 1
    }

    pub fn receipt(&self, index: usize) -> Option<NoteReceipt> {
        Some(self.entries.get(index)?.get()?.0)
    }

    /// Published together with the receipt. No inferred queue time for
    /// dropped commands or a direct test injection that skipped submission.
    pub fn timing(&self, index: usize) -> Option<BatchTiming> {
        self.entries.get(index)?.get()?.1
    }

    pub(super) fn reserve(&mut self, n: usize) -> Option<Batch> {
        let start = self.next;
        self.next += n.min(self.entries.len() - start);
        (start < self.next).then(|| Batch { entries: self.entries.clone(), start, end: self.next, enqueue: None })
    }
}

pub(super) struct Batch {
    entries: Slots,
    start: usize,
    end: usize,
    pub(super) enqueue: Option<Instant>,
}

impl Batch {
    pub(super) fn slot(&self, i: usize) -> Option<&Slot> {
        self.entries[self.start..self.end].get(i)
    }
}
