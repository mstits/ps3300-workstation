//! Hand a guarded two-panel change to the real worker after the target grid drain.
//! Only the order of wakes uses the test clock. The send log uses the host clock.

use super::*;
use crate::operation::Operation;
use note_trace::{NoteDispatch, PolicyNoteTrace};

const WRITE: Duration = Duration::from_micros(1048);
const CHECK: Duration = Duration::from_micros(1500);

fn prepare() -> (Drive, RestoreTicket) {
    let case = Case {
        law: 0,
        multi: true,
        other_mode: false,
        lags: [1; 4],
        made_late: false,
        shutdown: false,
        loud: false,
        rests: false,
        steps: vec![],
    };
    let mut d = Drive::new(&case, &[ps3300_core::pot_law::InUse::CURVE; 3]);
    d.step(Step::Wait(8)).unwrap();
    let ticket = d.e.arm_restore();
    let notes = [0, 1].map(|panel| NoteEvent { panel, note: 66, velocity: 64 });
    d.e.write_restorable(ticket, &[], &notes).unwrap();
    d.tick().unwrap();
    assert_eq!(d.synth.sounding.len(), 2);
    (d, ticket)
}

fn change(d: &Drive, ticket: RestoreTicket) -> (Operation, PolicyNoteTrace) {
    let op = Operation::new(d.e.panic_count());
    op.bind_route(d.e.route_generation());
    let mut trace = PolicyNoteTrace::default();
    let notes = [(0, 66, 0), (1, 66, 0), (0, 64, 64), (1, 64, 64)].map(|(panel, note, velocity)| NoteEvent { panel, note, velocity });
    let ccs = [(CcTarget::Panel(0), panel::DLPF_CUTOFF, 53)];
    Operation::enter(Some(op.clone()), || {
        d.e.write_restorable_observed(ticket, &ccs, &notes, Some(&mut trace)).unwrap();
    });
    assert!(trace.pending());
    (op, trace)
}

fn wake(d: &mut Drive, at: Instant) {
    d.clock.sleep_until(at);
    assert_eq!(d.clock.now(), at);
    let life = d.life.clone();
    assert!(d.worker().wake(&life).is_none());
}

const CHANGE: [[u8; 3]; 4] = [[0x80, 66, 0], [0x81, 66, 0], [0x90, 64, 64], [0x91, 64, 64]];
const CUTOFF: [u8; 3] = [0xb0, panel::DLPF_CUTOFF, 53];

/// The three writes of a gap, `each` of them made 10 ms after the one before, and then the late wake.
/// Gives what left at it, and checks that nothing is left for the wake after.
fn over_a_gap(d: &mut Drive, mut each: impl FnMut(&Drive, usize)) -> Vec<Vec<u8>> {
    let target = d.worker().next_wake();
    wake(d, target);
    let from = d.port.received().len();
    for n in 0..3 {
        d.clock.sleep_until(target + TICK * n as u32 + WRITE);
        each(d, n);
        d.pass_commands();
    }
    let late = target + TICK * 3 + WRITE;
    wake(d, late);
    let sent = d.port.received_since(from);
    let next = d.worker().next_wake();
    wake(d, next);
    assert_eq!(d.port.received_since(from), sent, "none is played after it");
    sent
}

/// What a sentence rests on when the worker wakes late: the changes of the gap are laid into the next
/// one. A volume shut in the gap and opened again in it is heard as open.
#[test]
fn a_late_wake_sends_the_newest_of_each_change_once() {
    let (mut d, ticket) = prepare();
    let volume = (CcTarget::Mixer, mixer::CH_VOLUME[1]);
    let sent = over_a_gap(&mut d, |d, n| {
        let cutoff = (CcTarget::Panel(0), panel::DLPF_CUTOFF, [40, 47, 53][n]);
        d.e.write_restorable(ticket, &[cutoff, (volume.0, volume.1, [30, 0, 0][n])], &[]).unwrap();
    });
    let mut sent = sent;
    sent.sort();
    assert_eq!(sent, [[0xb0 | volume.0.channel(), volume.1, 0], CUTOFF]);
}

/// Notes are not laid together: each leaves at the late wake, in the order they were played.
#[test]
fn notes_of_a_gap_leave_in_order_and_none_stays_on() {
    let (mut d, ticket) = prepare();
    let on = |note, velocity| NoteEvent { panel: 2, note, velocity };
    let played = [[on(60, 64), on(60, 0)], [on(62, 64), on(62, 0)], [on(66, 64), on(66, 0)]];
    let sent = over_a_gap(&mut d, |d, n| {
        d.e.write_restorable(ticket, &[], &played[n]).unwrap();
    });
    let want: Vec<[u8; 3]> = [60, 62, 66].into_iter().flat_map(|k| [[0x92, k, 64], [0x82, k, 0]]).collect();
    assert_eq!(sent, want);
    assert_eq!(d.synth.sounding.len(), 2, "the two held from before");
}

/// The hold of a test makes one late wake of its size less a tick, and the record has it.
#[test]
fn a_held_worker_makes_one_late_wake_of_that_size() {
    for ms in [20, 60, 150] {
        let (mut d, _) = prepare();
        let next = d.worker().next_wake();
        wake(&mut d, next);
        let before = d.worker().lateness.status();
        d.e.hold_worker(Duration::from_millis(ms + 10)).unwrap();
        d.pass_commands();
        let next = d.worker().next_wake();
        wake(&mut d, next);
        let now = d.clock.now();
        wake(&mut d, now);
        let after = d.worker().lateness.status();
        let late = |s: &TickLateness| s.ticks[s.ticks.len() - 4..].iter().sum::<u64>();
        assert_eq!((late(&after) - late(&before), after.worst_tick_ms), (1, ms as f64));
    }
}

#[test]
fn a_late_policy_write_misses_one_grid_without_skipping_a_worker_tick() {
    let (mut d, ticket) = prepare();
    let target = d.worker().next_wake();
    wake(&mut d, target);
    let from = d.port.received().len();
    d.clock.sleep_until(target + WRITE);
    let (_op, trace) = change(&d, ticket);
    d.pass_commands();
    wake(&mut d, target + CHECK);
    assert!(d.port.received_since(from).is_empty());
    assert!(trace.pending());
    assert_eq!(d.worker().next_wake(), target + TICK);
    wake(&mut d, target + TICK);
    let sends = d.port.received_since(from);
    assert_eq!(sends[..4], CHANGE);
    assert_eq!(sends[4..], [CUTOFF]);
    for i in 0..4 {
        assert_eq!(trace.timing(i).unwrap().grid, Some(target + TICK));
        assert!(matches!(trace.receipt(i).unwrap().dispatch, NoteDispatch::Port(_)));
    }
    assert_eq!(d.worker().lateness.status().ticks_skipped, 0);
    assert!(d.worker().sent_at.ends_with(&[target + TICK; 5]));
}
