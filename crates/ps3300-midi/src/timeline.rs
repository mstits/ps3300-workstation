//! What a trajectory or a note sequence sends, tick by tick, worked out on a simulated 10 ms
//! clock with no port and no thread. The parts are the ones the worker plays with: the
//! trajectory runner or the sequence player, `apply_sound` or `sequencer::apply_controls`
//! on a copy of the live state, the output scheduler at the worker's per-tick budget, and the
//! sequence note budget. Each tick runs in the worker's order. The worker also wakes between
//! ticks to send a trajectory's note or a sequence's step at its own time; this clock does not,
//! so a note here lands on the tick at or after its time. A trajectory tick sends its notes,
//! then the CC flush. A sequence tick queues its notes, then follows the worker's `send_tick`:
//! the queued note-offs of keys already sounding (`sequencer::take_releases`), then the CC flush,
//! then the other queued notes within the note budget the releases left.
//!
//! export_gesture writes a trajectory's timeline as a MIDI file, and the round-trip test plays
//! that file's sequence through `sequence` and compares the two.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ps3300_core::hardware::HardwarePatch;
use ps3300_core::safety::SafetyLimiter;
use ps3300_core::state::SynthEngineState;
use ps3300_core::trajectory::{MAX_SEQUENCE_MS, NoteSequence, ResolvedTrajectory};

use crate::layout::WireLayout;
use crate::runner::TrajectoryRunner;
use crate::scheduler::{OutputScheduler, tick_budget};
use crate::sequencer::{self, MAX_NOTE_MESSAGES_PER_TICK, NoteMsg, SequencePlayer};

/// The worker's tick, ms.
pub const TICK_MS: u64 = 10;
/// A timeline stops this long past the longest sequence, even if CCs are still queued.
const OVERRUN_MS: u64 = 10_000;

/// One thing sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A control change in the canonical layout: mixer CCs and LEFT on channel 0, CENTER on 1,
    /// RIGHT on 2 (`WireLayout::encode` turns it into what goes on the wire).
    Cc { channel: u8, cc: u8, value: u8 },
    /// A note message before channel routing.
    Note(NoteMsg),
}

/// Everything sent, each event at the tick it went out on, ms from the start.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timeline {
    /// In send order.
    pub events: Vec<(u64, Event)>,
    /// A trajectory's notes: the index in `events` of each note and when it was due, ms from the
    /// start (`RunnerTick::due_ms`). On this clock a note goes out on the first tick at or after
    /// it, so one due a few microseconds after a tick goes out 10 ms late. The worker does not
    /// place notes that way: it wakes between its ticks to send each one at its due time
    /// (`TrajectoryRunner::next_due`), so this time, not the tick, is when the synth gets it.
    /// Empty for a sequence.
    pub note_due_ms: Vec<(usize, f64)>,
    /// The live patch after the last tick.
    pub end_patch: HardwarePatch,
}

impl Timeline {
    /// The wire messages of each tick that sent any, in send order, through `layout`.
    pub fn wire(&self, layout: &WireLayout) -> Vec<(u64, Vec<[u8; 3]>)> {
        let mut out: Vec<(u64, Vec<[u8; 3]>)> = Vec::new();
        for &(at, e) in &self.events {
            let msgs = match e {
                Event::Cc { channel, cc, value } => layout.encode([0xB0 | channel, cc, value]),
                Event::Note(m) => sequencer::encode_note(layout, m),
            };
            match out.last_mut() {
                Some(last) if last.0 == at => last.1.extend(msgs),
                _ => out.push((at, msgs)),
            }
        }
        out
    }

    /// When the last event went out, ms.
    pub fn last_ms(&self) -> u64 {
        self.events.last().map_or(0, |e| e.0)
    }
}

/// A scheduler at the worker's budget that already holds `live` as sent, as the worker's does
/// once the live patch has gone out.
fn primed(live: &HardwarePatch, layout: &WireLayout, at: Instant) -> OutputScheduler {
    let mut s = OutputScheduler::new(tick_budget(layout));
    s.stage_patch(live);
    while s.pending() > 0 {
        s.drain(at);
    }
    s
}

fn state(live: HardwarePatch, limiter: SafetyLimiter) -> SynthEngineState {
    let mut st = SynthEngineState::default();
    st.live_patch = live;
    st.limiter = limiter;
    st
}

/// Stage the live patch and record what the scheduler sends this tick.
fn flush(sched: &mut OutputScheduler, st: &SynthEngineState, now: Instant, at_ms: u64, out: &mut Vec<(u64, Event)>) {
    sched.stage_patch(&st.live_patch);
    for m in sched.drain(now) {
        out.push((at_ms, Event::Cc { channel: m[0] & 0x0F, cc: m[1], value: m[2] }));
    }
}

/// What playing `traj` from `live` sends. On this clock the trajectory's notes go out the tick
/// they fall in, each with the time it was due in `note_due_ms`; the worker sends each at that
/// time.
pub fn trajectory(traj: ResolvedTrajectory, live: HardwarePatch, limiter: SafetyLimiter, layout: &WireLayout) -> Timeline {
    let t0 = Instant::now();
    let mut sched = primed(&live, layout, t0);
    let mut st = state(live, limiter);
    let mut runner = Some(TrajectoryRunner::new(traj, t0));
    let mut events = Vec::new();
    let mut note_due_ms = Vec::new();
    let limit = MAX_SEQUENCE_MS + OVERRUN_MS;
    let mut at_ms = 0;
    while at_ms <= limit {
        let now = t0 + Duration::from_millis(at_ms);
        if let Some(r) = runner.as_mut() {
            let tick = r.tick(now);
            r.apply_sound(&mut st, &tick);
            for (m, due) in tick.notes.into_iter().zip(tick.due_ms) {
                note_due_ms.push((events.len(), due));
                events.push((at_ms, Event::Note(m)));
            }
            if tick.finished {
                runner = None;
            }
        }
        flush(&mut sched, &st, now, at_ms, &mut events);
        if runner.is_none() && sched.pending() == 0 {
            break;
        }
        at_ms += TICK_MS;
    }
    Timeline { events, note_due_ms, end_patch: st.live_patch }
}

/// What playing `seq` from `live` sends, from the moment its first note may sound (after any
/// lead-in). Notes queue for the per-tick note budget, and each tick sends releases, CCs and new
/// notes in that order, as on the worker.
pub fn sequence(seq: NoteSequence, live: HardwarePatch, limiter: SafetyLimiter, layout: &WireLayout) -> Timeline {
    let t0 = Instant::now();
    let mut sched = primed(&live, layout, t0);
    let mut st = state(live, limiter);
    let mut player = Some(SequencePlayer::new(seq, t0));
    let mut queue: VecDeque<NoteMsg> = VecDeque::new();
    let mut events = Vec::new();
    let limit = MAX_SEQUENCE_MS + OVERRUN_MS;
    let mut at_ms = 0;
    while at_ms <= limit {
        let now = t0 + Duration::from_millis(at_ms);
        if let Some(p) = player.as_mut() {
            let tick = p.tick(now);
            sequencer::apply_controls(&mut st, p, |_, _, _, _| {});
            queue.extend(tick.notes.iter().copied());
            if tick.finished {
                player = None;
            }
        }
        // send_tick's order and budget: releases first, then the flush, then the other notes.
        let released = sequencer::take_releases(&mut queue, layout, MAX_NOTE_MESSAGES_PER_TICK);
        let used: usize = released.iter().map(|&m| sequencer::encode_note(layout, m).len()).sum();
        events.extend(released.into_iter().map(|m| (at_ms, Event::Note(m))));
        flush(&mut sched, &st, now, at_ms, &mut events);
        if used < MAX_NOTE_MESSAGES_PER_TICK {
            let sent = sequencer::take_notes(&mut queue, layout, MAX_NOTE_MESSAGES_PER_TICK - used);
            events.extend(sent.into_iter().map(|m| (at_ms, Event::Note(m))));
        }
        if player.is_none() && sched.pending() == 0 && queue.is_empty() {
            break;
        }
        at_ms += TICK_MS;
    }
    Timeline { events, note_due_ms: Vec::new(), end_patch: st.live_patch }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::semantic::{PartialPanelParams, PartialSemanticPatch, SemanticPatch};
    use ps3300_core::trajectory::{EasingCurve, NoteAction, NoteCluster, TimedControl, TimedNote, TrajectoryKeyframe, TrajectorySpec};

    const MULTI: WireLayout = WireLayout { global_channel: 0, multi_channel: true };

    fn sweep() -> TrajectorySpec {
        let cutoff = |v| PartialSemanticPatch { panel_1: Some(PartialPanelParams { cutoff: Some(v), ..Default::default() }), ..Default::default() };
        TrajectorySpec {
            name: "sweep".into(),
            duration_ms: 500,
            keyframes: vec![
                TrajectoryKeyframe {
                    time_norm: 0.0,
                    easing: EasingCurve::Linear,
                    patch_target: cutoff(0.0),
                    note_events: vec![NoteCluster { notes: vec![60], velocity: 90, action: NoteAction::Hold }],
                    physical: None,
                },
                TrajectoryKeyframe { time_norm: 1.0, easing: EasingCurve::Linear, patch_target: cutoff(1.0), note_events: vec![], physical: None },
            ],
            audition_notes: vec![],
            release_notes_at_end: true,
        }
    }

    #[test]
    fn a_trajectory_sends_its_note_its_cutoff_lane_and_the_release() {
        let live = HardwarePatch::default();
        let traj = sweep().resolve(&SemanticPatch::from_hardware(&live)).unwrap();
        let t = trajectory(traj, live, SafetyLimiter::default(), &MULTI);
        assert_eq!(t.events[0], (0, Event::Note(NoteMsg::On { note: 60, velocity: 90, panel: None })));
        let cutoffs: Vec<(u64, u8)> = t
            .events
            .iter()
            .filter_map(|&(at, e)| match e {
                Event::Cc { channel: 0, cc: panel::DLPF_CUTOFF, value } => Some((at, value)),
                _ => None,
            })
            .collect();
        assert_eq!(cutoffs.first(), Some(&(0, 0)));
        assert_eq!(cutoffs.last(), Some(&(500, 127)));
        assert!(cutoffs.windows(2).all(|w| w[1].0 > w[0].0 && w[1].1 > w[0].1), "one rising value per tick: {cutoffs:?}");
        assert!(t.events.iter().all(|e| !matches!(e.1, Event::Cc { channel: 1 | 2, .. })), "only the LEFT lane moves");
        // The last tick's release goes out before its CC flush, as on the worker.
        let last: Vec<Event> = t.events.iter().filter(|e| e.0 == 500).map(|e| e.1).collect();
        assert_eq!(last, [Event::Note(NoteMsg::Off { note: 60, panel: None }), Event::Cc { channel: 0, cc: panel::DLPF_CUTOFF, value: 127 }]);
        assert_eq!(t.end_patch.get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 127);
    }

    #[test]
    fn a_sequence_applies_its_control_changes_and_queues_notes_past_the_budget() {
        let live = HardwarePatch::default();
        // 30 all-panel notes at once cost 90 wire messages in multi-channel mode: four ticks at 24.
        let notes = (0..30).map(|k| TimedNote { start_ms: 0, hold_ms: 1000, note: 48 + k, velocity: 100, panel: None }).collect();
        let controls = vec![TimedControl { at_ms: 200, patch: PartialSemanticPatch::default(), ccs: vec![(CcTarget::Panel(2), panel::DLPF_PEAK, 33)], pot_dump: None }];
        let t = sequence(NoteSequence { name: "s".into(), notes, controls }, live, SafetyLimiter::default(), &MULTI);
        let on_ticks: Vec<u64> = t.events.iter().filter(|e| matches!(e.1, Event::Note(NoteMsg::On { .. }))).map(|e| e.0).collect();
        assert_eq!((on_ticks.first(), on_ticks.last(), on_ticks.len()), (Some(&0), Some(&30), 30));
        assert!(t.events.contains(&(200, Event::Cc { channel: 2, cc: panel::DLPF_PEAK, value: 33 })));
        assert_eq!(t.end_patch.get(CcTarget::Panel(2), panel::DLPF_PEAK), 33);
    }

    /// The worker's send_tick order: releases of keys already sounding, then the CC flush, then
    /// the other notes in what budget the releases left. Ten all-panel notes end at 200 ms (30
    /// wire messages in multi-channel mode) as a CC and two new notes fall due.
    #[test]
    fn a_sequence_tick_sends_releases_then_control_changes_then_new_notes() {
        let live = HardwarePatch::default();
        let mut notes: Vec<TimedNote> = (0..10).map(|k| TimedNote { start_ms: 0, hold_ms: 200, note: 48 + k, velocity: 100, panel: None }).collect();
        notes.extend([70, 72].map(|note| TimedNote { start_ms: 200, hold_ms: 100, note, velocity: 100, panel: Some(0) }));
        let controls = vec![TimedControl { at_ms: 200, patch: PartialSemanticPatch::default(), ccs: vec![(CcTarget::Panel(0), panel::DLPF_PEAK, 40)], pot_dump: None }];
        let t = sequence(NoteSequence { name: "s".into(), notes, controls }, live, SafetyLimiter::default(), &MULTI);
        let at = |ms: u64| -> Vec<Event> { t.events.iter().filter(|e| e.0 == ms).map(|e| e.1).collect() };
        let kind = |e: &Event| match e {
            Event::Note(NoteMsg::Off { .. }) => 'x',
            Event::Cc { .. } => 'c',
            Event::Note(NoteMsg::On { .. }) => 'o',
        };
        // Eight offs fill the 24-message note budget ahead of the CC; the new notes wait a tick.
        assert_eq!(at(200).iter().map(kind).collect::<String>(), "xxxxxxxxc", "{:?}", at(200));
        assert_eq!(at(200)[8], Event::Cc { channel: 0, cc: panel::DLPF_PEAK, value: 40 });
        assert_eq!(at(210).iter().map(kind).collect::<String>(), "xxoo", "{:?}", at(210));
        for (ms, msgs) in t.wire(&MULTI) {
            let notes = msgs.iter().filter(|m| m[0] & 0xE0 == 0x80).count();
            assert!(notes <= MAX_NOTE_MESSAGES_PER_TICK, "{ms} ms sent {notes} note messages");
        }
    }
}
