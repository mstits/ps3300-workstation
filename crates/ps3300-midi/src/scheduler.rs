//! Outgoing CC scheduler: deduplication, a coalescing dirty matrix with a
//! budget per 10 ms span of logical time, and the echo guard for incoming CCs.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::HardwarePatch;

use crate::messages::control_change;

/// Most CC wire messages the worker sends in one 10 ms span of logical time, from one grid tick
/// to the next, however many wakes the span holds ([`OutputScheduler::drain_in_span`]): 3,500 a
/// second.
pub const MAX_PER_TICK: usize = 35;
/// CCs drained per span on `layout`: `MAX_PER_TICK` wire messages, where a panel CC costs three
/// in single-channel mode.
pub fn tick_budget(layout: &crate::layout::WireLayout) -> usize {
    MAX_PER_TICK / layout.messages_per_panel_cc()
}

/// Incoming CCs on a `(channel, cc)` we wrote within this window are ignored.
pub const ECHO_WINDOW: Duration = Duration::from_millis(40);

/// How long a channel volume we wrote is known again by its value
/// ([`OutputScheduler::echoes_a_volume`]): over [`ECHO_WINDOW`], since a run's own echo taken for a
/// knob would lower the person's setting, and the next echo that one. An echo later than this is
/// taken for a knob.
pub const VOLUME_ECHO_WINDOW: Duration = Duration::from_millis(60);

/// How long any control we wrote is known again by its value while an agent's job goes on
/// ([`OutputScheduler::echoes_a_write`]). Longer than [`VOLUME_ECHO_WINDOW`]: an echo taken for a
/// knob takes the control from the job. A knob taken for an echo is seen at its next step away
/// from what the job wrote. A starting value: whether the synth sends a panel's control changes
/// back, and how late, is not measured.
pub const JOB_ECHO_WINDOW: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, Default)]
struct Sent {
    value: u8,
    /// When we last wrote this CC, whatever the hardware has reported since; `None` before we did.
    at: Option<Instant>,
}

/// Lower number goes first.
fn priority(channel: u8, cc: u8) -> u8 {
    let mixer_row = channel == 0 && mixer::ALL.contains(&cc);
    match cc {
        _ if mixer_row && mixer::CH_ON.contains(&cc) => 0,
        panel::SG_MOD_ON | panel::DLPF_MOD_ON | panel::RESO_MG2_MOD | panel::AMP_MOD_ON | panel::SG_WAVEFORM
        | panel::SG_SCALE | panel::MG1_WAVEFORM
            if !mixer_row =>
        {
            0
        }
        _ if mixer_row && mixer::CH_VOLUME.contains(&cc) => 1,
        panel::DLPF_CUTOFF | panel::DLPF_PEAK | panel::RESO_INT if !mixer_row => 2,
        _ => 3,
    }
}

/// A value queued to leave as a CC.
#[derive(Debug, Clone, Copy)]
struct Queued {
    value: u8,
    /// A timed step's move ([`OutputScheduler::step`]) set it, and no dump has carried it since.
    timed: bool,
}

/// A CC that timed steps moved and that neither the queue nor a dump has taken since.
#[derive(Debug, Clone, Copy)]
struct Moved {
    /// What the CC held before the first of those steps; `None` when nothing it held was sent.
    before: Option<u8>,
    /// What the last of them set.
    last: u8,
}

#[derive(Debug)]
pub struct OutputScheduler {
    last_sent: Box<[[Option<Sent>; 128]; 16]>,
    dirty: Box<[[Option<Queued>; 128]; 16]>,
    /// CCs another path carries for now (a fine stream's 41h dumps): staging them does nothing.
    held: Box<[[bool; 128]; 16]>,
    /// The timed moves nothing has taken yet, for the counts alone: no send reads them.
    moved: Box<[[Option<Moved>; 128]; 16]>,
    /// How many `moved` holds.
    moved_ccs: usize,
    pending: usize,
    max_per_tick: usize,
    /// CCs [`OutputScheduler::drain_in_span`] took since the span began.
    spent: usize,
    unsent: Unsent,
    /// The channel volumes written within [`VOLUME_ECHO_WINDOW`] of the last one, as (when, CC, value),
    /// oldest first ([`OutputScheduler::echoes_a_volume`]).
    volumes: VecDeque<(Instant, u8, u8)>,
    /// Every CC written within [`JOB_ECHO_WINDOW`] of the last one, as (when, channel, CC, value),
    /// oldest first ([`OutputScheduler::echoes_a_write`]). At most the budget of 26 spans.
    writes: VecDeque<(Instant, u8, u8, u8)>,
    /// Each channel volume's knob on the synth, as a run hears it turn.
    turns: [Turn; 3],
}

/// Two volumes this far apart in time or less, and at most [`TURN_STEP`] apart in value, are one
/// turn of the knob. Starting values, not measured on the synth.
const TURN_GAP: Duration = Duration::from_millis(250);
const TURN_STEP: u8 = 8;
/// How many writes in a row with no echo show that a volume was no echo either
/// ([`OutputScheduler::settled_volume`]).
const UNANSWERED: u32 = 3;

/// A knob's turn under a run.
#[derive(Debug, Clone, Copy, Default)]
struct Turn {
    /// The last value taken for the knob, and when it came.
    heard: Option<(Instant, u8)>,
    /// A value since then that was taken for an echo and goes on from it.
    doubt: Option<Doubt>,
}

/// A volume that can be an echo or the knob.
#[derive(Debug, Clone, Copy)]
struct Doubt {
    at: Instant,
    value: u8,
    /// Our writes of this volume since it came.
    writes: u32,
    /// When the echo of the last write that counts must have come.
    answer_by: Option<Instant>,
}

/// Values that never left as their own message, counted since the last
/// [`OutputScheduler::take_unsent`].
///
/// The moves of timed steps ([`OutputScheduler::step`]) balance: each one leaves by a CC or a dump,
/// or it is counted here, so the moves made are the moves carried plus [`Unsent::merged`]. A move
/// still waiting is in neither.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unsent {
    /// A timed step's value, queued, whose place a newer value for the same CC took.
    pub replaced: u32,
    /// A timed step's value, queued, that a later timed step took back to the value last sent, so
    /// nothing was left to send. Each stands for two moves: the one that waited and the one that
    /// undid it.
    pub cancelled: u32,
    /// A timed step's value, queued, and dropped because a dump or the synth itself set the CC to a
    /// different one.
    pub dropped: u32,
    /// Set by a timed step and never queued or carried by a dump: another value for the same CC
    /// came first.
    pub steps_replaced: u32,
    /// Moves of timed steps that brought a CC back to where it was, or to what the synth holds, so
    /// nothing was left to send.
    pub steps_cancelled: u32,
    /// Queued values that are no timed step's waiting move, and that never left as a CC: what a
    /// preset, a hand edit or an undo set, or a step's value a dump had already carried. No move
    /// was lost with them, so [`Unsent::merged`] leaves them out.
    pub untimed: u32,
}

impl Unsent {
    /// The moves of timed steps these counts stand for.
    pub fn merged(&self) -> u32 {
        self.steps_replaced + self.steps_cancelled + self.replaced + 2 * self.cancelled + self.dropped
    }
}

impl Default for OutputScheduler {
    fn default() -> Self {
        Self::new(MAX_PER_TICK)
    }
}

impl OutputScheduler {
    pub fn new(max_per_tick: usize) -> Self {
        Self {
            last_sent: Box::new([[None; 128]; 16]),
            dirty: Box::new([[None; 128]; 16]),
            held: Box::new([[false; 128]; 16]),
            moved: Box::new([[None; 128]; 16]),
            moved_ccs: 0,
            pending: 0,
            max_per_tick: max_per_tick.max(1),
            spent: 0,
            unsent: Unsent::default(),
            volumes: VecDeque::new(),
            writes: VecDeque::new(),
            turns: [Turn::default(); 3],
        }
    }

    /// Keep a CC written at `at` for [`OutputScheduler::echoes_a_write`], and a channel volume for
    /// [`OutputScheduler::echoes_a_volume`].
    fn note_write(&mut self, channel: u8, cc: u8, value: u8, at: Instant) {
        while self.writes.front().is_some_and(|w| at.saturating_duration_since(w.0) >= JOB_ECHO_WINDOW) {
            self.writes.pop_front();
        }
        self.writes.push_back((at, channel & 0x0F, cc & 0x7F, value));
        if channel == 0 && mixer::CH_VOLUME.contains(&cc) {
            self.volumes.retain(|v| at.saturating_duration_since(v.0) < VOLUME_ECHO_WINDOW);
            self.volumes.push_back((at, cc, value));
            for (turn, _) in self.turns.iter_mut().zip(mixer::CH_VOLUME).filter(|t| t.1 == cc) {
                if let Some(d) = turn.doubt.as_mut().filter(|d| at > d.at) {
                    d.writes += 1;
                    if d.writes == UNANSWERED {
                        d.answer_by = Some(at + VOLUME_ECHO_WINDOW);
                    }
                }
            }
        }
    }

    /// Whether `(channel, cc)` coming in at `value` can be one we wrote in the last
    /// [`JOB_ECHO_WINDOW`], within one step of it as the synth reads a value back. A job writes its
    /// controls up to 100 times a second, so a knob turned under one would never pass
    /// [`OutputScheduler::accept_incoming`].
    pub fn echoes_a_write(&self, channel: u8, cc: u8, value: u8, at: Instant) -> bool {
        self.writes.iter().any(|&(t, ch, c, v)| {
            (ch, c) == (channel & 0x0F, cc & 0x7F) && v.abs_diff(value) <= 1 && at.saturating_duration_since(t) < JOB_ECHO_WINDOW
        })
    }

    /// Whether channel volume `cc` coming in at `value` can be one we wrote in the last
    /// [`VOLUME_ECHO_WINDOW`]: within one step of it, as the synth reads a value back. A policy writes
    /// these volumes up to 100 times a second, so a knob turned under one would never pass
    /// [`OutputScheduler::accept_incoming`]. A knob that stands where the run was in that window is
    /// taken for an echo too, and is seen at its next step or by [`OutputScheduler::settled_volume`].
    pub fn echoes_a_volume(&self, cc: u8, value: u8, at: Instant) -> bool {
        self.volumes.iter().any(|&(t, c, v)| c == cc && at.saturating_duration_since(t) < VOLUME_ECHO_WINDOW && v.abs_diff(value) <= 1)
    }

    /// The knob of channel volume `cc` was heard at `at`. A value of ours that left at about that time
    /// can have reached the synth after the knob moved, so what the synth holds is not known, and the
    /// next value staged leaves even where it is the knob's own. "At about that time" is
    /// [`VOLUME_ECHO_WINDOW`], far over the way there and back: one message too many does no harm.
    pub fn volume_crossed(&mut self, cc: u8, at: Instant) {
        if self.volumes.iter().any(|&(t, c, _)| c == cc && at.saturating_duration_since(t) < VOLUME_ECHO_WINDOW) {
            self.last_sent[0][usize::from(cc)] = None;
        }
    }

    /// Channel volume `cc` came in at `value` under a run and was taken for an echo or, with `echo`
    /// false, for the knob. For [`OutputScheduler::settled_volume`].
    pub fn volume_came_in(&mut self, cc: u8, value: u8, at: Instant, echo: bool) {
        let Some(p) = mixer::CH_VOLUME.iter().position(|&c| c == cc) else { return };
        let turn = &mut self.turns[p];
        let last = turn.doubt.map(|d| (d.at, d.value)).or(turn.heard);
        if !echo {
            *turn = Turn { heard: Some((at, value)), doubt: None };
            return;
        }
        let goes_on = last.is_some_and(|(t, v)| at.saturating_duration_since(t) < TURN_GAP && v.abs_diff(value) <= TURN_STEP);
        turn.doubt = goes_on.then_some(Doubt { at, value, writes: 0, answer_by: None });
    }

    /// A channel volume taken for an echo that was the knob after all, as (CC, value): it went on
    /// from a turn just heard, and [`UNANSWERED`] later writes of ours have had the whole
    /// [`VOLUME_ECHO_WINDOW`] with nothing coming back, which a synth that echoes would have
    /// answered. Without this the end of a turn that crosses the run's own level is lost on a synth
    /// that echoes nothing. Each is returned once.
    pub fn settled_volume(&mut self, now: Instant) -> Option<(u8, u8)> {
        let due = |d: &Doubt| d.answer_by.is_some_and(|t| now >= t);
        let p = self.turns.iter().position(|t| t.doubt.as_ref().is_some_and(due))?;
        let doubt = self.turns[p].doubt.take()?;
        self.turns[p].heard = Some((doubt.at, doubt.value));
        Some((mixer::CH_VOLUME[p], doubt.value))
    }

    /// The three channel volumes the synth holds, as last sent or reported by it.
    pub fn volumes_held(&self) -> [Option<u8>; 3] {
        mixer::CH_VOLUME.map(|cc| self.last_sent[0][usize::from(cc)].map(|s| s.value))
    }

    /// The values that never left as their own message since the last call.
    pub fn take_unsent(&mut self) -> Unsent {
        std::mem::take(&mut self.unsent)
    }

    fn set_moved(&mut self, ch: usize, c: usize, to: Option<Moved>) {
        let had = std::mem::replace(&mut self.moved[ch][c], to).is_some();
        self.moved_ccs = self.moved_ccs + usize::from(to.is_some()) - usize::from(had);
    }

    /// A timed step moved a CC of the live patch from one value to another. Counts it only: the
    /// next [`OutputScheduler::stage`] queues the value. A move that waits, because no flush came or
    /// the CC is held, and that this step's value replaces is counted here, at the step that lost it.
    pub fn step(&mut self, channel: u8, cc: u8, from: u8, to: u8) {
        if from == to {
            return;
        }
        let (ch, c) = (usize::from(channel & 0x0F), usize::from(cc & 0x7F));
        let next = match self.moved[ch][c] {
            None => Some(Moved { before: Some(from), last: to }),
            Some(m) => {
                self.unsent.steps_replaced += 1;
                let back = m.before == Some(to);
                self.unsent.steps_cancelled += u32::from(back);
                (!back).then_some(Moved { last: to, ..m })
            }
        };
        self.set_moved(ch, c, next);
    }

    /// A dump took this CC's timed move, at 10 bits: its 7-bit reading may be a step off the value
    /// the step set.
    pub fn carried(&mut self, channel: u8, cc: u8) {
        self.set_moved(usize::from(channel & 0x0F), usize::from(cc & 0x7F), None);
    }

    /// A 41h dump leaves; `holds` says whether it has a CC (channel, CC, value) at that value. It
    /// carries the timed moves it holds, those in the queue past the CC budget among them. A queued
    /// value stays queued and still leaves as a CC in its turn, but what becomes of it no longer
    /// counts as a move's. The synth holds it from now on, so a return to the value sent before it
    /// is a change to send, not one that needs no message.
    pub fn dump_leaves(&mut self, holds: impl Fn(u8, u8, u8) -> bool) {
        if self.moved_ccs == 0 && self.pending == 0 {
            return;
        }
        for ch in 0..16u8 {
            for cc in 0..128u8 {
                let (row, col) = (usize::from(ch), usize::from(cc));
                if self.moved[row][col].is_some_and(|m| holds(ch, cc, m.last)) {
                    self.carried(ch, cc);
                }
                if let Some(q) = self.dirty[row][col].as_mut().filter(|q| holds(ch, cc, q.value)) {
                    q.timed = false;
                    // The time of the last CC stays: the echo guard goes by it.
                    self.last_sent[row][col].get_or_insert_default().value = q.value;
                }
            }
        }
    }

    /// Take a timed value off the queue and count it as moved and not yet taken: its path closed
    /// before it left, and the live patch still holds it for the next one. False, with nothing
    /// changed, when no timed value is queued.
    fn requeue_as_moved(&mut self, ch: usize, c: usize) -> bool {
        let Some(q) = self.dirty[ch][c].filter(|q| q.timed) else { return false };
        self.dirty[ch][c] = None;
        self.pending -= 1;
        let before = self.last_sent[ch][c].map(|s| s.value);
        let last = match self.moved[ch][c] {
            None => q.value,
            Some(later) => {
                self.unsent.steps_replaced += 1;
                later.last
            }
        };
        let back = before == Some(last);
        self.unsent.steps_cancelled += u32::from(back);
        self.set_moved(ch, c, (!back).then_some(Moved { before, last }));
        true
    }

    /// Queue one CC. Later values for the same CC overwrite earlier ones, and
    /// a value equal to what the hardware already holds is dropped. A held CC
    /// is not queued.
    pub fn stage(&mut self, channel: u8, cc: u8, value: u8) {
        self.stage_value(channel, cc, value, false);
    }

    /// A pitch control between grid points can read the requested CC without
    /// sounding at it. Keep holds, replacement and the ordinary wire budget.
    pub(crate) fn stage_value(&mut self, channel: u8, cc: u8, value: u8, reassert: bool) {
        let (ch, c) = (usize::from(channel & 0x0F), usize::from(cc & 0x7F));
        let held = self.held[ch][c];
        let mut timed = false;
        if let Some(m) = self.moved[ch][c] {
            if m.last != value {
                // Something that is no timed step set the CC since.
                self.unsent.steps_replaced += 1;
                self.set_moved(ch, c, None);
            } else if !held {
                timed = true;
                self.set_moved(ch, c, None);
            }
        }
        if held {
            return;
        }
        let already = !reassert && self.last_sent[ch][c].is_some_and(|s| s.value == value);
        let slot = &mut self.dirty[ch][c];
        // Only a timed step's value is a move: up to two are lost here, the one that waited and the
        // one this call queues.
        match (already, *slot) {
            (_, Some(waited)) if waited.value == value => {
                // One message will leave for both: a second timed move to the value is the older
                // one's end.
                self.unsent.replaced += u32::from(waited.timed && timed);
                *slot = Some(Queued { value, timed: waited.timed || timed });
            }
            (true, Some(waited)) => {
                *slot = None;
                self.pending -= 1;
                match (waited.timed, timed) {
                    (true, true) => self.unsent.cancelled += 1,
                    (true, false) => self.unsent.replaced += 1,
                    (false, _) => {
                        self.unsent.untimed += 1;
                        self.unsent.steps_cancelled += u32::from(timed);
                    }
                }
            }
            (true, None) => self.unsent.steps_cancelled += u32::from(timed),
            (false, None) => {
                *slot = Some(Queued { value, timed });
                self.pending += 1;
            }
            (false, Some(waited)) => {
                *slot = Some(Queued { value, timed });
                if waited.timed {
                    self.unsent.replaced += 1;
                } else {
                    self.unsent.untimed += 1;
                }
            }
        }
    }

    /// Queue every implemented CC of `patch`.
    pub fn stage_patch(&mut self, patch: &HardwarePatch) {
        for (ch, cc, v) in patch.implemented_ccs() {
            self.stage(ch, cc, v);
        }
    }

    /// Whether `value` is news to the synth as far as the messages sent tell: another value was last
    /// sent for this CC. False with none sent or read, which tells nothing.
    pub fn would_send(&self, channel: u8, cc: u8, value: u8) -> bool {
        self.last_sent[usize::from(channel & 0x0F)][usize::from(cc & 0x7F)].is_some_and(|s| s.value != value)
    }

    pub fn pending(&self) -> usize {
        self.pending
    }

    /// Take up to one span's budget of messages, highest priority first; anything left stays
    /// queued. For a caller that drains once a span, as the timeline's simulated ticks do. The
    /// worker can drain more than once in a span and uses [`OutputScheduler::drain_in_span`].
    pub fn drain(&mut self, now: Instant) -> Vec<[u8; 3]> {
        self.take(now, self.max_per_tick)
    }

    /// A new 10 ms span of logical time begins (a grid tick): its whole budget is free again.
    pub fn begin_span(&mut self) {
        self.spent = 0;
    }

    /// Another path sent `ccs` control changes in this span: its drains take that many fewer.
    pub fn spend(&mut self, ccs: usize) {
        self.spent += ccs;
    }

    /// Take what the current span's budget has left, highest priority first, and count it as
    /// spent, so a span sends at most one budget however many times it drains; anything left stays
    /// queued for the next span ([`OutputScheduler::begin_span`]).
    pub fn drain_in_span(&mut self, now: Instant) -> Vec<[u8; 3]> {
        let out = self.take(now, self.max_per_tick.saturating_sub(self.spent));
        self.spent += out.len();
        out
    }

    /// Take up to `budget` messages, highest priority first.
    fn take(&mut self, now: Instant, budget: usize) -> Vec<[u8; 3]> {
        if self.pending == 0 || budget == 0 {
            return Vec::new();
        }
        let mut items: Vec<(u8, u8, u8)> = Vec::with_capacity(self.pending);
        for (ch, row) in self.dirty.iter().enumerate() {
            for (cc, v) in row.iter().enumerate() {
                if let Some(q) = v {
                    items.push((ch as u8, cc as u8, q.value));
                }
            }
        }
        items.sort_by_key(|&(ch, cc, _)| (priority(ch, cc), ch, cc));
        items.truncate(budget);
        items
            .into_iter()
            .map(|(ch, cc, v)| {
                self.dirty[usize::from(ch)][usize::from(cc)] = None;
                self.pending -= 1;
                self.last_sent[usize::from(ch)][usize::from(cc)] = Some(Sent { value: v, at: Some(now) });
                self.note_write(ch, cc, v, now);
                control_change(ch, cc, v)
            })
            .collect()
    }

    /// Echo guard: false if we wrote `(channel, cc)` within the last 40 ms.
    pub fn accept_incoming(&self, channel: u8, cc: u8, at: Instant) -> bool {
        match self.last_sent[usize::from(channel & 0x0F)][usize::from(cc & 0x7F)] {
            Some(Sent { at: Some(t), .. }) => at.saturating_duration_since(t) >= ECHO_WINDOW,
            _ => true,
        }
    }

    /// Record a value the hardware reported so it is not sent back. The time of our last CC stays,
    /// since its echo may still come.
    pub fn note_incoming(&mut self, channel: u8, cc: u8, value: u8) {
        let (ch, c) = (usize::from(channel & 0x0F), usize::from(cc & 0x7F));
        self.last_sent[ch][c].get_or_insert_default().value = value;
        // A timed move to the value the synth has just sent needs no message.
        let queued = self.dirty[ch][c].is_some_and(|q| q.timed && q.value == value);
        let moved = self.moved[ch][c].is_some_and(|m| m.last == value);
        self.unsent.steps_cancelled += u32::from(queued) + u32::from(moved);
        if moved {
            self.set_moved(ch, c, None);
        }
        self.drop_queued(ch, c, Some(value));
    }

    /// `value` is not to be sent any more: the synth loaded another program under it. What waits for
    /// this CC is dropped and `value` counts as sent, so only a change from it goes out. The time of
    /// the last CC stays, since the echo guard goes by it.
    pub fn take_as_sent(&mut self, channel: u8, cc: u8, value: u8) {
        let (ch, c) = (usize::from(channel & 0x0F), usize::from(cc & 0x7F));
        self.last_sent[ch][c].get_or_insert_default().value = value;
        // A turn heard before it was made on the program that is gone.
        self.turns = [Turn::default(); 3];
        self.drop_queued(ch, c, None);
    }

    /// Change how many messages one span may send. What the current span spent still counts.
    pub fn set_budget(&mut self, max_per_tick: usize) {
        self.max_per_tick = max_per_tick.max(1);
    }

    /// Stop sending these `(channel, cc)` until [`OutputScheduler::release_held`]: anything queued
    /// for them is dropped, and staging them does nothing. A timed step's value goes back to
    /// waiting rather than being counted lost: a dump or the release may still carry it.
    pub fn hold(&mut self, ccs: impl IntoIterator<Item = (u8, u8)>) {
        for (channel, cc) in ccs {
            let (ch, c) = (usize::from(channel & 0x0F), usize::from(cc & 0x7F));
            self.held[ch][c] = true;
            if !self.requeue_as_moved(ch, c) {
                self.drop_queued(ch, c, None);
            }
        }
    }

    /// Take a queued value off the queue because another path set the CC, to `now` when it is known:
    /// counted unless that is the value that waited.
    fn drop_queued(&mut self, ch: usize, c: usize, now: Option<u8>) {
        if let Some(waited) = self.dirty[ch][c].take() {
            self.pending -= 1;
            let lost = if waited.timed { &mut self.unsent.dropped } else { &mut self.unsent.untimed };
            *lost += u32::from(now != Some(waited.value));
        }
    }

    /// Send every CC again as it is staged.
    pub fn release_held(&mut self) {
        *self.held = [[false; 128]; 16];
    }

    /// True while `(channel, cc)` is held.
    pub fn is_held(&self, channel: u8, cc: u8) -> bool {
        self.held[usize::from(channel & 0x0F)][usize::from(cc & 0x7F)]
    }

    /// Record that another path set `(channel, cc)` to `value` at `at` (a fine stream's dump), so
    /// the same value is not sent again as a CC.
    pub fn mark_sent(&mut self, channel: u8, cc: u8, value: u8, at: Instant) {
        let (ch, c) = (usize::from(channel & 0x0F), usize::from(cc & 0x7F));
        self.last_sent[ch][c] = Some(Sent { value, at: Some(at) });
        self.note_write(channel, cc, value, at);
        self.drop_queued(ch, c, Some(value));
    }

    /// Forget everything sent (after a reconnect) so the full patch goes out again.
    pub fn reset(&mut self) {
        *self.last_sent = [[None; 128]; 16];
        self.turns = [Turn::default(); 3];
        if self.pending > 0 {
            for ch in 0..16 {
                for c in 0..128 {
                    self.requeue_as_moved(ch, c);
                }
            }
        }
        *self.dirty = [[None; 128]; 16];
        self.unsent.untimed += self.pending as u32;
        self.pending = 0;
    }
}

/// Watches incoming traffic to spot a synth whose Multi-channel MIDI setting
/// differs from the workstation's.
#[derive(Debug, Default, Clone)]
pub struct ChannelActivity {
    panel_ccs_per_channel: [u32; 3],
    nrpn_selects: u32,
}

/// NRPN parameter selects seen before we call the synth single-channel.
pub const NRPN_THRESHOLD: u32 = 3;

/// Panel CCs on channel 1 with none on 2 or 3 before we warn.
pub const SINGLE_CHANNEL_THRESHOLD: u32 = 48;

impl ChannelActivity {
    pub fn record(&mut self, channel: u8, cc: u8) {
        if cc == ps3300_core::cc::CC_NRPN_MSB {
            self.nrpn_selects += 1;
        }
        if channel < 3 && panel::ALL.contains(&cc) {
            self.panel_ccs_per_channel[usize::from(channel)] += 1;
        }
    }

    pub fn single_channel_suspected(&self) -> bool {
        let [a, b, c] = self.panel_ccs_per_channel;
        self.nrpn_selects >= NRPN_THRESHOLD || (a >= SINGLE_CHANNEL_THRESHOLD && b == 0 && c == 0)
    }

    /// True when the synth's mode looks different from `expect_multi`.
    pub fn mode_mismatch_suspected(&self, expect_multi: bool) -> bool {
        if expect_multi {
            self.single_channel_suspected()
        } else {
            let [_, b, c] = self.panel_ccs_per_channel;
            b + c >= SINGLE_CHANNEL_THRESHOLD
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::hardware::CcTarget;

    #[test]
    fn unchanged_ccs_produce_zero_bytes() {
        let mut s = OutputScheduler::new(10_000);
        let p = HardwarePatch::default();
        let t = Instant::now();
        s.stage_patch(&p);
        let first = s.drain(t);
        assert_eq!(first.len(), p.implemented_ccs().count());
        for _ in 0..5 {
            s.stage_patch(&p);
            assert!(s.drain(t).is_empty());
        }
        let mut p2 = p.clone();
        p2.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, 3);
        s.stage_patch(&p2);
        assert_eq!(s.drain(t), vec![[0xB1, panel::DLPF_CUTOFF, 3]]);
    }

    #[test]
    fn coalescing_keeps_only_the_latest_value() {
        let mut s = OutputScheduler::default();
        for v in 0..100 {
            s.stage(0, panel::DLPF_CUTOFF, v);
        }
        assert_eq!(s.pending(), 1);
        assert_eq!(s.drain(Instant::now()), vec![[0xB0, panel::DLPF_CUTOFF, 99]]);
    }

    #[test]
    fn staging_back_to_the_sent_value_cancels() {
        let mut s = OutputScheduler::default();
        let t = Instant::now();
        s.stage(0, 39, 10);
        s.drain(t);
        s.stage(0, 39, 20);
        s.stage(0, 39, 10);
        assert_eq!(s.pending(), 0);
        assert!(s.drain(t).is_empty());
    }

    /// A queued value that no timed step set and that never leaves is counted apart, once: replaced,
    /// put back, or dropped for another path. None of it is a merged move. Staging the value
    /// already waiting, and another path setting that same value, lose nothing. Seen failing with
    /// `stage` counting every value as a step's: "replaced, left: Unsent { replaced: 1, .., untimed:
    /// 0 }, right: Unsent { replaced: 0, .., untimed: 1 }".
    #[test]
    fn a_queued_value_no_step_set_is_counted_apart_when_it_never_leaves() {
        let mut s = OutputScheduler::default();
        let t = Instant::now();
        s.stage(0, 39, 10);
        s.drain(t);
        let count = |untimed| Unsent { untimed, ..Default::default() };
        s.stage(0, 39, 20);
        s.stage(0, 39, 20);
        assert_eq!(s.take_unsent(), count(0), "the same value again");
        s.stage(0, 39, 30);
        assert_eq!(s.take_unsent(), count(1), "replaced");
        s.stage(0, 39, 10);
        assert_eq!(s.take_unsent(), count(1), "back at the value last sent");
        s.stage(0, 39, 40);
        s.mark_sent(0, 39, 40, t);
        assert_eq!(s.take_unsent(), count(0), "a dump carried the value that waited");
        s.stage(0, 39, 50);
        s.mark_sent(0, 39, 51, t);
        s.stage(0, 39, 60);
        s.note_incoming(0, 39, 61);
        s.stage(0, 39, 70);
        s.hold([(0, 39)]);
        s.release_held();
        s.stage(0, 39, 80);
        s.reset();
        assert_eq!(s.take_unsent(), count(4));
        assert_eq!(s.pending(), 0);
    }

    /// Two values that meet in the queue, each a timed step's or not: only the steps' count as
    /// merged moves, and each of those once. 10 is the value last sent. Seen failing with `stage`
    /// counting whatever waited as a step's: "another's 20, then a step's 30, left: (1, 1, 0),
    /// right: (1, 0, 1)".
    #[test]
    fn only_the_moves_of_timed_steps_count_as_merged() {
        let t = Instant::now();
        // (sent, moves merged, other values that never left)
        let meet = |first: (bool, u8), second: (bool, u8)| {
            let mut s = OutputScheduler::default();
            s.stage(0, 39, 10);
            s.drain(t);
            let mut held = 10;
            for (timed, v) in [first, second] {
                if timed {
                    s.step(0, 39, held, v);
                }
                s.stage(0, 39, v);
                held = v;
            }
            let u = s.take_unsent();
            (s.drain(t).len(), u.merged(), u.untimed)
        };
        let (step, other) = (|v| (true, v), |v| (false, v));
        assert_eq!(meet(step(20), step(30)), (1, 1, 0), "a step's 20, then a step's 30");
        assert_eq!(meet(other(20), step(30)), (1, 0, 1), "another's 20, then a step's 30");
        assert_eq!(meet(step(20), other(30)), (1, 1, 0), "a step's 20, then another's 30");
        assert_eq!(meet(other(20), other(30)), (1, 0, 1), "another's 20, then another's 30");
        assert_eq!(meet(step(20), step(10)), (0, 2, 0), "a step's 20, put back by a step");
        assert_eq!(meet(other(20), step(10)), (0, 1, 1), "another's 20, put back by a step");
        assert_eq!(meet(step(20), other(10)), (0, 1, 0), "a step's 20, put back by another");
        assert_eq!(meet(other(20), other(10)), (0, 0, 1), "another's 20, put back by another");

        // Moved elsewhere by hand before a flush, a step brings the CC to the value that waits: one
        // message leaves for the two steps' moves.
        let mut s = OutputScheduler::default();
        s.stage(0, 39, 10);
        s.drain(t);
        s.step(0, 39, 10, 20);
        s.stage(0, 39, 20);
        s.step(0, 39, 30, 20);
        s.stage(0, 39, 20);
        assert_eq!((s.take_unsent().merged(), s.drain(t).len()), (1, 1), "the same value twice");

        // Another way sets a different value while a step's waits.
        let mut s = OutputScheduler::default();
        s.step(0, 39, 10, 20);
        s.stage(0, 39, 20);
        s.mark_sent(0, 39, 21, t);
        assert_eq!(s.take_unsent(), Unsent { dropped: 1, ..Default::default() });
    }

    /// Timed moves on one CC leave, wait or are counted, whatever closes the path under them: held
    /// for a dump, forgotten at a new connection, taken by a dump, sent by the synth. What is
    /// neither sent nor counted is what still waits. Seen failing with `hold` dropping a timed
    /// value as it drops any other: "held with a value queued, and the dump takes it, left: 1,
    /// right: 0"; and with `dump_leaves` passing the queue over: "queued at 20, a dump leaves with
    /// 20, left: (1, 0), right: (0, 1)".
    #[test]
    fn timed_moves_balance_whatever_closes_the_path_under_them() {
        let t = Instant::now();
        let start = || {
            let mut s = OutputScheduler::default();
            s.stage(0, 39, 10);
            s.drain(t);
            s
        };
        // One step of the live patch and the flush after it.
        let step = |s: &mut OutputScheduler, from: u8, to: u8| {
            s.step(0, 39, from, to);
            s.stage(0, 39, to);
        };
        let mut s = start();
        step(&mut s, 10, 20);
        s.hold([(0, 39)]);
        step(&mut s, 20, 30);
        s.release_held();
        s.stage(0, 39, 30);
        let sent = s.drain(t).len() as u32;
        assert_eq!((sent, s.take_unsent().merged() + sent), (1, 2), "held, then released at another value");

        let mut s = start();
        step(&mut s, 10, 20);
        s.hold([(0, 39)]);
        s.dump_leaves(|_, _, v| v == 20);
        assert_eq!(s.take_unsent().merged(), 0, "held with a value queued, and the dump takes it");

        let mut s = start();
        step(&mut s, 10, 20);
        s.reset();
        s.stage(0, 39, 20);
        assert_eq!((s.drain(t).len(), s.take_unsent()), (1, Unsent::default()), "a new connection takes the move");

        let mut s = start();
        s.hold([(0, 39)]);
        step(&mut s, 10, 20);
        step(&mut s, 20, 30);
        s.dump_leaves(|_, _, v| v == 20);
        assert_eq!(s.take_unsent().merged(), 1, "the first is replaced");
        step(&mut s, 30, 40);
        assert_eq!(s.take_unsent().merged(), 1, "a dump with another value took nothing");
        s.dump_leaves(|ch, cc, v| (ch, cc, v) == (0, 39, 40));
        step(&mut s, 40, 50);
        assert_eq!(s.take_unsent(), Unsent::default(), "a dump with its value took the last");

        let mut s = start();
        step(&mut s, 10, 20);
        s.note_incoming(0, 39, 20);
        assert_eq!(s.take_unsent().merged(), 1, "the synth set the same value");

        // A value past the budget waits in the queue while a dump leaves with it: carried, so the
        // next step's value replaces nothing. One the dump does not hold still counts.
        for (held, merged) in [(20, 0), (19, 1)] {
            let mut s = start();
            step(&mut s, 10, 20);
            s.dump_leaves(|_, _, v| v == held);
            assert_eq!(s.pending(), 1, "it still leaves in its turn");
            step(&mut s, 20, 30);
            let u = s.take_unsent();
            assert_eq!((u.merged(), u.untimed), (merged, 1 - merged), "queued at 20, a dump leaves with {held}");
        }
    }

    /// 10 was sent, 20 waits past the budget and a dump leaves with it: the synth holds 20. Going
    /// back to 10 is then a CC to send, though 10 is the last value a CC carried, and 20 left alone
    /// still goes out in its turn. Seen failing with `dump_leaves` leaving `last_sent` alone: "left:
    /// [], right: [[176, 39, 10]]".
    #[test]
    fn a_return_to_the_value_before_a_dump_is_sent() {
        let t = Instant::now();
        for (value, timed) in [(10, true), (10, false), (20, true)] {
            let mut s = OutputScheduler::default();
            s.stage(0, 39, 10);
            s.drain(t);
            s.step(0, 39, 10, 20);
            s.stage(0, 39, 20);
            s.dump_leaves(|_, _, v| v == 20);
            if timed {
                s.step(0, 39, 20, value);
            }
            s.stage(0, 39, value);
            assert_eq!(s.drain(t), vec![[0xB0, 39, value]]);
            assert_eq!(s.take_unsent().merged(), 0);
            assert!(!s.accept_incoming(0, 39, t), "the echo guard still runs");
        }
    }

    #[test]
    fn budget_and_priority() {
        let mut s = OutputScheduler::default();
        let t = Instant::now();
        s.stage_patch(&HardwarePatch::default());
        let total = s.pending();
        assert!(total > MAX_PER_TICK);
        let first = s.drain(t);
        assert_eq!(first.len(), MAX_PER_TICK);
        assert_eq!(first[0], [0xB0, mixer::CH1_ON, 127]);
        assert!(first.contains(&[0xB0, mixer::CH3_VOLUME, 100]));
        let mut sent = first.len();
        while s.pending() > 0 {
            let n = s.drain(t).len();
            assert!(n <= MAX_PER_TICK);
            sent += n;
        }
        assert_eq!(sent, total, "nothing is dropped");
    }

    /// Drains inside one span share its budget: the first takes part of it, the next what is left,
    /// a third nothing; the next span's whole budget is free again. Seen failing with
    /// `drain_in_span` not counting what it took: the second drain took a whole budget, 35, not
    /// the 15 left.
    #[test]
    fn drains_in_one_span_share_one_budget() {
        let mut s = OutputScheduler::default();
        let t = Instant::now();
        for cc in 0..20 {
            s.stage(1, cc, 1);
        }
        s.begin_span();
        assert_eq!(s.drain_in_span(t).len(), 20);
        s.stage_patch(&HardwarePatch::default());
        assert!(s.pending() > MAX_PER_TICK);
        assert_eq!(s.drain_in_span(t).len(), MAX_PER_TICK - 20, "what the span has left");
        assert!(s.drain_in_span(t).is_empty(), "and then nothing");
        s.begin_span();
        assert_eq!(s.drain_in_span(t).len(), MAX_PER_TICK, "a new span's whole budget");
    }

    #[test]
    fn echo_guard_window() {
        let mut s = OutputScheduler::default();
        let t0 = Instant::now();
        s.stage(1, 39, 50);
        s.drain(t0);
        assert!(!s.accept_incoming(1, 39, t0 + Duration::from_millis(10)));
        assert!(!s.accept_incoming(1, 39, t0 + Duration::from_millis(39)));
        assert!(s.accept_incoming(1, 39, t0 + Duration::from_millis(40)));
        assert!(s.accept_incoming(2, 39, t0), "other channels are unaffected");
        assert!(s.accept_incoming(1, 40, t0), "other CCs are unaffected");
    }

    #[test]
    fn incoming_values_are_not_echoed_back() {
        let mut s = OutputScheduler::default();
        s.note_incoming(0, 39, 77);
        s.stage(0, 39, 77);
        assert_eq!(s.pending(), 0);
        assert!(s.accept_incoming(0, 39, Instant::now()));
    }

    #[test]
    fn a_held_cc_is_not_sent_and_a_marked_value_is_not_repeated() {
        let mut s = OutputScheduler::default();
        let t = Instant::now();
        s.stage(0, panel::DLPF_CUTOFF, 10);
        s.stage(0, panel::DLPF_PEAK, 10);
        s.hold([(0, panel::DLPF_CUTOFF)]);
        assert_eq!(s.pending(), 1, "the queued cutoff is dropped");
        s.stage(0, panel::DLPF_CUTOFF, 20);
        assert!(s.is_held(0, panel::DLPF_CUTOFF) && !s.is_held(1, panel::DLPF_CUTOFF));
        assert_eq!(s.drain(t), vec![[0xB0, panel::DLPF_PEAK, 10]], "only the other field goes out");
        // The stream's last dump left cutoff at 20: once released, 20 is not sent again, 21 is.
        s.mark_sent(0, panel::DLPF_CUTOFF, 20, t);
        s.release_held();
        s.stage(0, panel::DLPF_CUTOFF, 20);
        assert!(s.drain(t).is_empty());
        s.stage(0, panel::DLPF_CUTOFF, 21);
        assert_eq!(s.drain(t), vec![[0xB0, panel::DLPF_CUTOFF, 21]]);
        assert!(!s.accept_incoming(0, panel::DLPF_CUTOFF, t), "a marked write starts the echo guard too");
    }

    #[test]
    fn reset_forces_resend() {
        let mut s = OutputScheduler::default();
        let t = Instant::now();
        s.stage(0, 39, 1);
        s.drain(t);
        s.reset();
        s.stage(0, 39, 1);
        assert_eq!(s.drain(t).len(), 1);
    }

    #[test]
    fn single_channel_detection() {
        let mut a = ChannelActivity::default();
        for _ in 0..SINGLE_CHANNEL_THRESHOLD {
            a.record(0, panel::DLPF_CUTOFF);
        }
        assert!(a.single_channel_suspected());
        a.record(1, panel::DLPF_CUTOFF);
        assert!(!a.single_channel_suspected());
        let mut m = ChannelActivity::default();
        for _ in 0..100 {
            m.record(0, mixer::CH1_VOLUME);
        }
        assert!(!m.single_channel_suspected(), "mixer moves do not count");
    }
}
