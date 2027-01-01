//! Stop a window policy at a controlled handoff, without a global PANIC.
use super::*;
use crate::operation::Operation;

fn rig() -> (Arc<Engine>, Worker) {
    // Retain the production admission, restore and command paths. Replace
    // only the joined offline worker with one drained explicitly by this test.
    let e = offline();
    assert!(e.shutdown());
    let mut e = Arc::try_unwrap(e).ok().unwrap();
    let (tx, rx) = mpsc::channel();
    e.tx = tx;
    e.life = Arc::new(WorkerLife::new());
    e.life.thread.set(std::thread::current().id()).unwrap();
    e.pot_writes().closed = None;
    let e = Arc::new(e);
    let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig {
        midi_enabled: false, layout: WireLayout { global_channel: 4, multi_channel: false },
        ..Default::default()
    });
    w.config.fake_synth = Some(FakeSynth::new());
    (e, w)
}

fn key(note: u8, velocity: u8) -> NoteEvent {
    NoteEvent { panel: 0, note, velocity }
}

fn stop(e: &Engine, w: &mut Worker, drain_move: bool) {
    let op = Operation::new(e.panic_count());
    Operation::enter(Some(op.clone()), || {
        let t = e.try_arm_policy_restore().unwrap();
        e.write_restorable(t, &[], &[key(60, 80)]).unwrap();
        w.commands(e, Instant::now());
        assert_eq!(notes_of(&w.sent, 0x90), [(4, 60)]);
        e.write_restorable(t, &[], &[key(60, 0), key(58, 80)]).unwrap();
        if drain_move {
            w.commands(e, Instant::now());
        }
        op.stop_with_reason("Window switched off");
        e.finish_restore(t).unwrap();
    });
}

#[test]
fn revoked_move_still_releases_the_original_key() {
    let (e, mut w) = rig();
    stop(&e, &mut w, false);
    w.commands(&e, Instant::now());
    assert_eq!(notes_of(&w.sent, 0x90), [(4, 60)]);
    assert_eq!(notes_of(&w.sent, 0x80), [(4, 60)]);
    assert_eq!(w.owners[4][60] | w.owners[4][58], 0);
}

#[test]
fn stopping_after_dispatch_releases_both_keys_once() {
    let (e, mut w) = rig();
    stop(&e, &mut w, true);
    w.commands(&e, Instant::now());
    assert_eq!(notes_of(&w.sent, 0x90), [(4, 58), (4, 60)]);
    assert_eq!(notes_of(&w.sent, 0x80), [(4, 58), (4, 60)]);
    assert_eq!(w.owners[4][60] | w.owners[4][58], 0);
}

#[test]
fn revoked_move_leaves_the_other_owner_in_control() {
    let (e, mut w) = rig();
    w.sustained(60, Some(0), Some(90));
    stop(&e, &mut w, false);
    w.commands(&e, Instant::now());
    assert_eq!(notes_of(&w.sent, 0x90), [(4, 60)]);
    assert!(notes_of(&w.sent, 0x80).is_empty());
    w.sustained(60, Some(0), None);
    assert_eq!(notes_of(&w.sent, 0x80), [(4, 60)]);
    assert_eq!(w.owners[4][60] | w.owners[4][58], 0);
}

#[test]
fn a_new_policy_can_strike_the_same_key_after_a_revoked_move() {
    let (e, mut w) = rig();
    stop(&e, &mut w, false);
    Operation::enter(Some(Operation::new(e.panic_count())), || {
        let t = e.try_arm_policy_restore().unwrap();
        e.write_restorable(t, &[], &[key(60, 90)]).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(w.sent, [[0x94, 60, 80], [0x84, 60, 0], [0x94, 60, 90]]);
        e.finish_restore(t).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(notes_of(&w.sent, 0x80), [(4, 60), (4, 60)]);
        assert_eq!(w.owners[4][60] | w.owners[4][58], 0);
    });
}

fn revoked_trace(before_enqueue: bool, on_first: bool) {
    use note_trace::{NoteDispatch, NoteReceipt, PolicyNoteTrace};
    let (e, mut w) = rig();
    let op = Operation::new(e.panic_count());
    let mut trace = PolicyNoteTrace::default();
    let mut changes = [key(60, 0), key(58, 80)];
    if on_first {
        changes.reverse();
    }
    Operation::enter(Some(op.clone()), || {
        let t = e.try_arm_policy_restore().unwrap();
        e.write_restorable(t, &[], &[key(60, 80)]).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(notes_of(&w.sent, 0x90), [(4, 60)]);
        if before_enqueue {
            // write_run calls touch after accepting the ticket but before
            // write_restorable_observed enqueues the mixed note command.
            let revoke = op.clone();
            e.set_repaint_callback(move || revoke.revoke());
        }
        let _ = e.write_restorable_observed(t, &[], &changes, Some(&mut trace));
        assert_eq!(op.valid(&e), !before_enqueue);
        op.revoke();
        e.finish_restore(t).unwrap();
    });
    w.commands(&e, Instant::now());
    assert!(!trace.pending());
    assert_eq!(notes_of(&w.sent, 0x90), [(4, 60)]);
    assert_eq!(notes_of(&w.sent, 0x80), [(4, 60)]);
    assert_eq!(w.owners[4][60] | w.owners[4][58], 0);
    // Removing a cancelled attack must not renumber later receipt slots.
    let off = usize::from(on_first);
    assert!(trace.receipt(1 - off).is_none());
    assert!(trace.timing(1 - off).is_none());
    let Some(NoteReceipt { channel: 4, dispatch: NoteDispatch::Port(m) }) = trace.receipt(off) else {
        panic!("missing the release receipt at slot {off}");
    };
    assert_eq!(m.bytes(), Some([0x84, 60, 0].as_slice()));
    assert_eq!(m.outcome, Outcome::Accepted);
    let timing = trace.timing(off).unwrap();
    assert!(timing.enqueue <= timing.drain);
}

#[test]
fn revoked_before_enqueue_off_then_on() {
    revoked_trace(true, false);
}

#[test]
fn revoked_before_enqueue_on_then_off() {
    revoked_trace(true, true);
}

#[test]
fn revoked_before_drain_on_then_off() {
    revoked_trace(false, true);
}

#[test]
fn revoked_before_drain_off_then_on() {
    revoked_trace(false, false);
}

// The connect queue stores bare MIDI, so a revocable attack must not
// enter it. Exercise both the edit-buffer wait and the released backlog.
fn waiting_policy(backlog: bool, guarded: bool, attack: bool) {
    use note_trace::{NoteDispatch, PolicyNoteTrace};
    let (e, mut w) = rig();
    let op = guarded.then(|| Operation::new(e.panic_count()));
    let mut trace = PolicyNoteTrace::default();
    let mut reason = None;
    w.sustained(65, Some(1), Some(77));
    let other = w.owners[4][65];
    assert_ne!(other, 0);
    Operation::enter(op.clone(), || {
        let t = e.try_arm_policy_restore().unwrap();
        e.write_restorable(t, &[], &[key(60, 80)]).unwrap();
        w.commands(&e, Instant::now());
        assert!(w.linked());
        assert_eq!(w.sent, [[0x94, 65, 77], [0x94, 60, 80]]);
        w.notes_held = Some(Vec::new());
        if backlog {
            for _ in 0..=MAX_NOTE_MESSAGES_PER_TICK / 2 {
                w.sustained(50, Some(2), Some(80));
                w.sustained(50, Some(2), None);
            }
            w.release_held_notes("one span has gone, older notes still queued");
            assert!(w.notes_held.is_none());
            assert_eq!(w.notes_released.len(), 2);
        }
        let before = w.sent.len();
        let changes = [key(58, 90), key(60, 0)];
        let start = usize::from(!attack);
        e.write_restorable_observed(t, &[], &changes[start..], Some(&mut trace)).unwrap();
        w.commands(&e, Instant::now());
        reason = Operation::check(&e).err();
        assert_eq!(w.sent.len(), before, "the policy must not bypass the connection wait");
        // Revoke even when the guard failed to stop the job. A later drain
        // must never sound a previously cancelled attack.
        if let Some(op) = op.as_ref().filter(|_| attack) {
            op.revoke();
        }
        e.finish_restore(t).unwrap();
        w.commands(&e, Instant::now());
    });
    assert!(!trace.pending());
    let at = w.sent.len();
    w.release_held_notes("the probe finished");
    w.send_released_notes(MAX_NOTE_MESSAGES_PER_TICK);
    assert!(w.notes_held.is_none() && w.notes_released.is_empty());
    let tail = if backlog {
        assert_eq!(w.sent[at..at + 2], [[0x94, 50, 80], [0x84, 50, 0]]);
        &w.sent[at + 2..]
    } else {
        &w.sent[at..]
    };
    if guarded && attack {
        assert_eq!(tail, [[0x84, 60, 0]], "a revoked attack escaped the connection queue");
        let why = reason.expect("the worker must stop this operation");
        assert!(!why.is_empty() && !why.starts_with("Stopped by PANIC or cancellation"));
        assert!(trace.receipt(0).is_none() && trace.timing(0).is_none());
    } else if attack {
        assert_eq!(tail, [[0x94, 58, 90], [0x84, 60, 0], [0x84, 58, 0]]);
        assert_eq!(trace.receipt(0).unwrap().dispatch, NoteDispatch::Deferred);
    } else {
        assert_eq!(tail, [[0x84, 60, 0]]);
        assert_eq!(reason, None, "a release alone does not stop a policy");
    }
    assert_eq!(trace.receipt(usize::from(attack)).unwrap().dispatch, NoteDispatch::Deferred);
    assert_eq!(w.owners[4][58] | w.owners[4][60], 0);
    assert_eq!(w.owners[4][65], other);
    w.sustained(65, Some(1), None);
    assert_eq!(w.sent.last().unwrap(), &[0x84, 65, 0]);
}

#[test]
fn guarded_attack_during_connect_never_escapes_after_revoke() {
    waiting_policy(false, true, true);
}

#[test]
fn guarded_attack_behind_a_connect_backlog_never_escapes_after_revoke() {
    waiting_policy(true, true, true);
}

#[test]
fn guarded_release_alone_preserves_connect_order_without_stopping() {
    for backlog in [false, true] {
        waiting_policy(backlog, true, false);
    }
}

#[test]
fn unguarded_policy_preserves_connect_queue_order() {
    for backlog in [false, true] {
        waiting_policy(backlog, false, true);
    }
}
