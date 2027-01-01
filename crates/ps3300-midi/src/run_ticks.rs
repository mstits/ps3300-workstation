//! The policy run's record for the live Stage figures: a ring of `RunTick`, one for each tick,
//! written only while a figure is open.
//!
//! The page opens a [`RunWatch`] with [`RunTicks::watch`] ([`crate::Engine::run_ticks`] gives the
//! ring) and drops it when the figure closes: that is the switch. Each frame it calls
//! [`RunWatch::read`], which gives the newest record and the ones before it back to [`TRAIL_S`],
//! so the page keeps no trail of its own.
//!
//! # One tick, twice visited
//!
//! A tick decides its values just before the MIDI worker sends them, so what was sent is not known
//! until the next tick. A [`RunRecorder`] therefore writes tick `n` in two visits: `decided`, at the
//! end of tick `n`, keeps what it heard and decided; `sent`, at the start of tick `n + 1`, reads
//! what the synth holds by then and puts the record in the ring. Bar and lamp are then one tick's,
//! and a record reaches the page one tick, about 10 ms, after it was heard. A message the worker
//! had to hold back (its budget, a program change) is not in the record until it has left.
//!
//! What the synth holds is read in this order: the worker's copy of the edit buffer, which every
//! dump and CC it sends changes, and every knob turned on the synth; where the worker has no such
//! copy, the last CC of the control, sent to the synth or by it; where there was none, the live
//! patch. A program change or a new connection makes all of that untrue, so from then on no record
//! is written until the synth has sent its edit buffer or every control read has had a CC.
//!
//! # It never makes the tick wait
//!
//! With no figure open both visits are one load of an atomic. With one open they take only locks
//! they can have at once: a record whose slot a reader is copying is dropped, and a visit that
//! finds the worker publishing keeps the values of the visit before. Nothing here allocates on the
//! tick; the ring is made with the engine. A reader does not wait either.
//!
//! # What ends it
//!
//! The records belong to one run. [`RunRecorder`] is owned by the runner's loop and ends the run's
//! records when it is dropped, so every way a run stops ends them, a panic on the runner's thread
//! included: its length, a cancel, a PANIC, the window or another session taking control, the
//! speaker saver turned off, an input stopping, a trajectory or a MIDI file starting. From then on
//! `read` gives nothing. An older run's recorder dropped late does not end a newer run's records.
//!
//! A swap by update_policy keeps the run, and the trail ends at the swap when the mode changed. A
//! watch dropped and opened again never sees records from before it. A runner stuck in a tick
//! leaves the last record standing: [`RunView::age_s`] says how old it is.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Instant;

use ps3300_core::HardwarePatch;
use ps3300_core::policy::{PolicyInputs, Runner, TICK_HZ};
use ps3300_core::run_tick::{Decided, Figure, Held, Recorder, RunTick};

use crate::engine::{Engine, OnSynth};

/// How far back a read reaches, s.
pub const TRAIL_S: f64 = 0.45;
/// Records kept: over twice what a read reaches back, so a reader is long done with a slot before
/// the writer comes round to it.
const SLOTS: usize = 128;

#[derive(Clone, Copy)]
struct Entry {
    /// The record's number in the ring, from 1; 0 for a slot never written.
    number: u64,
    run: u64,
    /// When the tick was heard.
    at: Instant,
    tick: RunTick,
}

/// The ring, the switch and the run it belongs to.
pub struct RunTicks {
    slots: Box<[Mutex<Entry>]>,
    /// Records ever written: the number of the newest.
    head: AtomicU64,
    /// Watches open.
    open: AtomicUsize,
    /// Runs ever begun, and the one recording; 0 while none is.
    runs: AtomicU64,
    run: AtomicU64,
}

impl RunTicks {
    pub(crate) fn new() -> Arc<Self> {
        let empty = Entry { number: 0, run: 0, at: Instant::now(), tick: RunTick::default() };
        let slots: Box<[Mutex<Entry>]> = (0..SLOTS).map(|_| Mutex::new(empty)).collect();
        // A mutex may allocate the first time it is locked: here, and not on a tick.
        for slot in &slots {
            drop(slot.lock());
        }
        Arc::new(Self { slots, head: AtomicU64::new(0), open: AtomicUsize::new(0), runs: AtomicU64::new(0), run: AtomicU64::new(0) })
    }

    /// Open the record for a figure. It is written while any watch is held.
    pub fn watch(self: &Arc<Self>) -> RunWatch {
        self.open.fetch_add(1, Ordering::SeqCst);
        RunWatch { ticks: self.clone(), from: self.head.load(Ordering::SeqCst) }
    }

    /// Whether a figure is open.
    pub fn watched(&self) -> bool {
        self.open.load(Ordering::Relaxed) > 0
    }

    fn slot(&self, number: u64) -> &Mutex<Entry> {
        &self.slots[(number % SLOTS as u64) as usize]
    }

    /// Entry `number`, unless it was overwritten or is being written over.
    fn get(&self, number: u64) -> Option<Entry> {
        let entry = match self.slot(number).try_lock() {
            Ok(e) => *e,
            Err(TryLockError::Poisoned(e)) => *e.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        (entry.number == number).then_some(entry)
    }

    /// Add a record. For the live run's recorder only. False when a reader holds the slot: the
    /// record is dropped.
    fn push(&self, run: u64, at: Instant, tick: RunTick) -> bool {
        let number = self.head.load(Ordering::Relaxed) + 1;
        let mut slot = match self.slot(number).try_lock() {
            Ok(s) => s,
            Err(TryLockError::Poisoned(s)) => s.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        *slot = Entry { number, run, at, tick };
        drop(slot);
        self.head.store(number, Ordering::Release);
        true
    }
}

/// The record held open for a figure. Dropping it closes the record.
pub struct RunWatch {
    ticks: Arc<RunTicks>,
    /// The newest record when it opened.
    from: u64,
}

impl Drop for RunWatch {
    fn drop(&mut self) {
        self.ticks.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl RunWatch {
    /// What the figure shows now. `None` while no run records, and until its first record since
    /// this watch opened.
    pub fn read(&self) -> Option<RunView> {
        let run = self.ticks.run.load(Ordering::Acquire);
        let head = self.ticks.head.load(Ordering::Acquire);
        if run == 0 || head <= self.from {
            return None;
        }
        let newest = self.ticks.get(head).filter(|e| e.run == run)?;
        let mode = std::mem::discriminant(&newest.tick.figure);
        let mut ticks = vec![newest.tick];
        for number in (self.from + 1..head).rev() {
            let Some(e) = self.ticks.get(number) else { break };
            let before = &ticks[ticks.len() - 1];
            // A tick missing is a stretch no one saw: the trail ends there and is not drawn across.
            let follows = e.run == run && e.tick.tick + 1 == before.tick && std::mem::discriminant(&e.tick.figure) == mode;
            if !follows || newest.tick.time_s - e.tick.time_s > TRAIL_S + 0.5 / TICK_HZ {
                break;
            }
            ticks.push(e.tick);
        }
        Some(RunView { age_s: newest.at.elapsed().as_secs_f32(), ticks })
    }
}

/// The newest record and the ones just before it.
#[derive(Debug, Clone, PartialEq)]
pub struct RunView {
    /// How long ago the newest tick was heard, s: 10 ms and over while the run goes.
    pub age_s: f32,
    /// Newest first, never empty, with no tick missing between two.
    ticks: Vec<RunTick>,
}

impl RunView {
    /// The newest record: every mark but a trail is read from this one.
    pub fn now(&self) -> &RunTick {
        &self.ticks[0]
    }

    /// The records back over [`TRAIL_S`], newest first, each with how long before the newest its
    /// tick was heard, s.
    pub fn back(&self) -> impl Iterator<Item = (f32, &Figure)> {
        let now = self.now().time_s;
        self.ticks.iter().map(move |t| ((now - t.time_s) as f32, &t.figure))
    }

    /// The places `place` finds in the records, as (age in seconds, place), newest first: a bar's
    /// way or a lamp's trail. A tick with no such place is left out.
    pub fn path(&self, place: impl Fn(&Figure) -> Option<f32>) -> Vec<(f32, f32)> {
        self.back().filter_map(|(age, f)| Some((age, place(f)?))).collect()
    }
}

/// Writes one run's records. The runner's loop owns it: `sent` at the start of each tick, `decided`
/// at its end.
pub struct RunRecorder {
    engine: Arc<Engine>,
    ticks: Arc<RunTicks>,
    run: u64,
    keys_everywhere: bool,
    /// What is kept while a figure is open.
    recorder: Option<Recorder>,
    /// The last tick, still to be sent.
    pending: Option<(Decided, Instant)>,
    held: Option<Held>,
}

impl RunRecorder {
    /// Begin a run's records. `keys_everywhere`: the synth is in single-channel mode, where its
    /// keyboard plays every panel.
    pub fn begin(engine: Arc<Engine>, keys_everywhere: bool) -> Self {
        let ticks = engine.run_ticks();
        let run = ticks.runs.fetch_add(1, Ordering::SeqCst) + 1;
        ticks.run.store(run, Ordering::SeqCst);
        Self { engine, ticks, run, keys_everywhere, recorder: None, pending: None, held: None }
    }

    /// The tick before has been sent: put its record in the ring. `live` is the live patch now,
    /// before this tick writes to it.
    pub fn sent(&mut self, live: &HardwarePatch) {
        let Some((decided, at)) = self.pending.take() else { return };
        // A newer run has the ring once it has begun.
        if !self.ticks.watched() || self.ticks.run.load(Ordering::SeqCst) != self.run {
            return;
        }
        match self.engine.held_on_synth(live) {
            OnSynth::Holds(held) => self.held = Some(held),
            OnSynth::Unknown => self.held = None,
            OnSynth::Busy => {}
        }
        let Some(held) = &self.held else { return };
        let recorder = self.recorder.get_or_insert_with(|| Recorder::new(self.keys_everywhere));
        let tick = recorder.record(&decided, held);
        self.ticks.push(self.run, at, tick);
    }

    /// This tick is decided, and its writes are with the engine. `heard` is when the tick read its
    /// inputs.
    pub fn decided(&mut self, runner: &Runner, inputs: &PolicyInputs, heard: Instant) {
        if !self.ticks.watched() {
            // Opened again, the figure starts over: nothing it kept is still true.
            (self.recorder, self.held) = (None, None);
            return;
        }
        self.pending = Some((runner.decided(inputs), heard));
    }
}

impl Drop for RunRecorder {
    fn drop(&mut self) {
        let _ = self.ticks.run.compare_exchange(self.run, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// The ring reaches back over a trail with room to spare.
const _: () = assert!(SLOTS as f64 > 2.0 * TRAIL_S * TICK_HZ);

#[cfg(test)]
mod tests;
