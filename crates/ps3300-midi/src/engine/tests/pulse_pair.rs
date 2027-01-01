//! No port, listener, audio, app, sleeps or real-time scheduling assumptions.
//! Take the worker steps ourselves. Check actual fake receipts, not intent.
use super::pulse::{End, Owner};
use super::*;

const NOTES: [(u8, u8); 2] = [(0, 60), (1, 64)];

struct Rig {
    e: Arc<Engine>,
    tx: Sender<Command>,
    w: Worker,
    clock: TestClock,
    fake: FakeSynth,
}

impl Rig {
    fn new() -> Self {
        let e = offline();
        assert!(e.shutdown());
        let (tx, mut w, clock) = clocked_worker(&e);
        let fake = FakeSynth::new();
        fake.set_answer_reads(false);
        w.config.fake_synth = Some(fake.clone());
        e.update_status(|s| {
            s.mode_detected = true;
            s.connection = ConnectionStatus::Connected { port_name: "test".into() };
            s.layout = w.config.layout;
        });
        Self { e, tx, w, clock, fake }
    }

    fn prepare(&self) -> (Owner, Command) {
        self.e.prepare_pair(self.clock.now(), NOTES).unwrap()
    }

    fn queued(&self) -> Owner {
        let (owner, cmd) = self.prepare();
        self.tx.send(cmd).unwrap();
        owner
    }

    fn accept(&mut self) -> Owner {
        let owner = self.queued();
        assert!(self.w.commands(&self.e, self.clock.now()));
        assert!(self.w.pulse.is_some());
        owner
    }

    fn drain(&mut self) {
        self.w.settle();
        assert!(self.w.commands(&self.e, self.clock.now()));
        self.w.pulse_step(&self.e);
        self.w.settle();
        assert!(self.w.outbox.is_empty());
    }

    fn notes(&self) -> Vec<Vec<u8>> {
        self.fake.received().into_iter().filter(|m| is_note_message(m)).collect()
    }
}

fn expected(n: usize) -> Vec<Vec<u8>> {
    let keys = &NOTES[..n];
    keys.iter().map(|&(ch, k)| messages::note_on(ch, k, 64).to_vec()).chain(keys.iter().map(|&(ch, k)| messages::note_off(ch, k).to_vec())).collect()
}

#[test]
fn positive_control_starts_once_then_expires_without_a_lease_or_patch_edit() {
    let mut r = Rig::new();
    let patch = r.e.live_patch();
    let panics = r.e.panic_count();
    let owner = r.queued();
    let t = r.clock.now();
    assert!(r.w.tick(&r.e, t));
    assert_eq!(r.notes(), expected(2)[..2]);
    assert!(owner.done.try_recv().is_err());
    r.drain();
    assert_eq!(r.notes(), expected(2)[..2]);
    r.clock.sleep_until(t + Duration::from_millis(MAX_HOLD_MS));
    r.w.between(&r.e, r.clock.now());
    assert_eq!(owner.done.try_recv(), Ok(End::Released));
    r.drain();
    assert_eq!(r.notes(), expected(2));
    assert_eq!(r.e.live_patch(), patch);
    assert_eq!(r.e.panic_count(), panics);
    assert!(r.e.control_status().lease.is_none());
}

#[test]
fn a_policy_claim_retires_the_pair_even_if_the_policy_finishes_between_ticks() {
    for playing in [false, true] {
        let mut r = Rig::new();
        let owner = r.queued();
        if playing {
            r.drain();
            assert_eq!(r.notes(), expected(2)[..2]);
        }
        let ticket = r.e.arm_restore();
        assert!(r.e.prepare_pair(r.clock.now(), NOTES).is_none());
        assert!(owner.done.try_recv().is_err());
        r.e.finish_restore(ticket).unwrap();
        r.drain();
        assert_eq!(owner.done.try_recv(), Ok(if playing { End::Released } else { End::Silent }));
        let old = expected(if playing { 2 } else { 0 });
        assert_eq!(r.notes(), old);
        let fresh = r.queued();
        r.drain();
        assert_eq!(&r.notes()[old.len()..], &expected(2)[..2]);
        fresh.cancel.store(true, Ordering::SeqCst);
        r.drain();
        assert_eq!(fresh.done.try_recv(), Ok(End::Released));
        assert_eq!(&r.notes()[old.len()..], expected(2));
    }
}

#[test]
fn stop_before_enqueue_in_queue_after_accept_and_during_playback() {
    for stage in 0..4 {
        let mut r = Rig::new();
        let (owner, cmd) = r.prepare();
        let stop = || owner.cancel.store(true, Ordering::SeqCst);
        if stage == 0 {
            stop();
        }
        r.tx.send(cmd).unwrap();
        if stage == 1 {
            stop();
        }
        r.w.commands(&r.e, r.clock.now());
        if stage == 2 {
            stop();
        }
        r.w.pulse_step(&r.e);
        if stage == 3 {
            stop();
        }
        r.drain();
        assert_eq!(owner.done.try_recv(), Ok(if stage == 3 { End::Released } else { End::Silent }));
        assert_eq!(r.notes(), expected(if stage == 3 { 2 } else { 0 }));
        // A stale guard cannot stop a later explicit request.
        let next = r.accept();
        stop();
        r.w.pulse_step(&r.e);
        drop(next);
        r.drain();
        assert!(r.notes().ends_with(&expected(2)));
    }
}

#[test]
fn guard_or_owner_cancel_at_each_wire_boundary() {
    for index in 0..2 {
        for committed in [false, true] {
            let mut r = Rig::new();
            let owner = r.accept();
            let guard = owner.cancel.clone();
            let (entered, at_boundary) = mpsc::channel();
            let (resume, wait) = mpsc::channel();
            r.w.pulse_boundary = Some(Box::new(move |inside, bytes| {
                if inside == committed && bytes == expected(2)[index] {
                    entered.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                }
            }));
            std::thread::scope(|scope| {
                let worker = &mut r.w;
                let engine = &r.e;
                scope.spawn(move || worker.pulse_step(engine));
                at_boundary.recv_timeout(Duration::from_secs(5)).unwrap();
                guard.store(true, Ordering::SeqCst);
                assert_eq!(owner.done.try_recv(), Err(mpsc::TryRecvError::Empty));
                resume.send(()).unwrap();
            });
            let n = index + usize::from(committed);
            assert_eq!(owner.done.try_recv(), Ok(if n == 0 { End::Silent } else { End::Released }));
            r.drain();
            assert_eq!(r.notes(), expected(n));
        }
    }
}

#[test]
fn handshake_and_budget_drains_keep_other_notes_only() {
    for accepted in [false, true] {
        let mut r = Rig::new();
        let owner = if accepted { r.accept() } else { r.queued() };
        r.w.notes_held = Some(Vec::new());
        for key in 20..50 {
            r.w.note_on_to(key, 80, Some(2));
        }
        r.w.commands(&r.e, r.clock.now());
        r.w.pulse_step(&r.e);
        assert_eq!(owner.done.try_recv(), Ok(End::Silent));
        assert!(r.notes().is_empty());
        r.w.release_held_notes("test handshake");
        assert_eq!(r.notes().len(), MAX_NOTE_MESSAGES_PER_TICK);
        let next = r.queued();
        r.w.commands(&r.e, r.clock.now());
        assert_eq!(next.done.try_recv(), Ok(End::Silent));
        assert_eq!(r.w.send_released_notes(MAX_NOTE_MESSAGES_PER_TICK), 30 - MAX_NOTE_MESSAGES_PER_TICK);
        r.drain();
        assert_eq!(r.notes(), (20..50).map(|k| messages::note_on(2, k, 80).to_vec()).collect::<Vec<_>>());
    }
}

#[test]
fn spaced_program_and_drop_drain_do_not_replay_a_pair() {
    for exit in [false, true] {
        for active in [false, true] {
            let mut r = Rig::new();
            let owner = r.accept();
            if active {
                r.w.pulse_step(&r.e);
            }
            r.w.send_raw(&sysex::current_dump_request(0));
            r.w.send_raw(&[0xC0, 4]);
            assert!(r.w.change_waits());
            r.w.note_on_to(71, 87, Some(2));
            let queued = r.queued();
            r.w.commands(&r.e, r.clock.now());
            assert_eq!(queued.done.try_recv(), Err(mpsc::TryRecvError::Empty));
            queued.cancel.store(true, Ordering::SeqCst);
            if exit {
                // Actual WorkerExit drop calls send_all_waiting -> put_out.
                drop(WorkerExit { worker: r.w, life: Arc::new(WorkerLife::new()), why: None });
                assert_eq!(queued.done.try_recv(), Err(mpsc::TryRecvError::Disconnected));
            } else {
                owner.cancel.store(true, Ordering::SeqCst);
                r.w.between(&r.e, r.clock.now());
                assert!(r.w.change_waits());
                r.drain();
                assert_eq!(queued.done.try_recv(), Ok(End::Silent));
            }
            assert_eq!(owner.done.try_recv(), Ok(if active { End::Released } else { End::Silent }));
            let mut want = expected(if active { 2 } else { 0 });
            want.push(messages::note_on(2, 71, 87).to_vec());
            let sent = r.fake.received();
            assert!(sent.iter().any(|m| is_program_change(m)));
            assert_eq!(sent.into_iter().filter(|m| is_note_message(m)).collect::<Vec<_>>(), want);
        }
    }
}

#[test]
fn reconnect_cannot_revive_setup_queued_accepted_or_playing_notes() {
    for stage in 0..4 {
        let mut r = Rig::new();
        let (owner, cmd) = r.prepare();
        let mut late = Some(cmd);
        if stage > 0 {
            r.tx.send(late.take().unwrap()).unwrap();
        }
        if stage > 1 {
            r.w.commands(&r.e, r.clock.now());
        }
        if stage == 3 {
            r.w.pulse_step(&r.e);
        }
        // A replacement in one scan, without an intervening offline tick.
        let replacement = FakeSynth::new();
        replacement.set_answer_reads(false);
        r.w.config.fake_synth = Some(replacement.clone());
        let t = r.clock.now();
        r.w.on_connected(&r.e, t);
        r.w.probe_tick(&r.e, t + crate::mode_probe::REPLY_TIMEOUT);
        r.w.settle();
        // Same name, mode and layout again. Only the generation differs.
        r.e.update_status(|s| s.mode_detected = true);
        assert!(r.w.probe.is_none() && r.w.notes_held.is_none());
        if let Some(cmd) = late {
            r.tx.send(cmd).unwrap();
        }
        r.drain();
        assert_eq!(owner.done.try_recv(), Ok(if stage >= 2 { End::Unconfirmed } else { End::Silent }));
        assert_eq!(r.notes().len(), if stage == 3 { 2 } else { 0 });
        assert!(!replacement.received().iter().any(|m| is_note_message(m)));
        let fresh = r.accept();
        r.drain();
        drop(fresh);
        r.drain();
        assert!(replacement.received().ends_with(&expected(2)));
    }
}

#[test]
fn panic_overtakes_blocked_commands_and_stale_setup() {
    for active in [false, true] {
        let mut r = Rig::new();
        let (late, cmd) = r.prepare();
        let owner = r.accept();
        if active {
            r.w.pulse_step(&r.e);
        }
        r.w.send_raw(&sysex::current_dump_request(0));
        r.w.send_raw(&[0xC0, 4]);
        let queued = r.queued();
        assert!(r.w.change_waits());
        // The public half invalidates synchronously, even before the worker
        // can dequeue PANIC. The manual worker has its own command sender.
        r.e.stop_and_panic();
        r.w.between(&r.e, r.clock.now());
        assert_eq!(owner.done.try_recv(), Ok(if active { End::Released } else { End::Silent }));
        r.tx.send(Command::Panic(None)).unwrap();
        r.tx.send(cmd).unwrap();
        r.drain();
        assert_eq!(queued.done.try_recv(), Ok(End::Silent));
        assert_eq!(late.done.try_recv(), Ok(End::Silent));
        assert_eq!(r.notes(), expected(if active { 2 } else { 0 }));
        assert!(r.fake.received().iter().any(|m| matches!(m.as_slice(), [_, 123, 0])));
    }
}

#[test]
fn physical_edit_window_touch_and_mode_change_win() {
    for action in 0..4 {
        for active in [false, true] {
            let mut r = Rig::new();
            let (late, cmd) = r.prepare();
            let owner = r.accept();
            if active {
                r.w.pulse_step(&r.e);
            }
            match action {
                0 => {
                    let msg = messages::control_change(0, panel::SG_FINE, 75);
                    r.w.incoming_tx.send((r.clock.now(), msg.to_vec())).unwrap();
                    r.w.incoming(&r.e);
                    assert_eq!(r.e.live_patch().get(CcTarget::Panel(0), panel::SG_FINE), 75);
                }
                1 => {
                    r.e.window_touched("FINE");
                }
                2 => {
                    r.w.set_multi_channel(&r.e, false);
                    r.w.set_multi_channel(&r.e, true);
                }
                _ => {
                    for msg in [messages::note_on(0, 48, 77), messages::note_off(0, 48)] {
                        r.w.incoming_tx.send((r.clock.now(), msg.to_vec())).unwrap();
                    }
                    r.w.incoming(&r.e);
                }
            }
            r.tx.send(cmd).unwrap();
            r.drain();
            assert_eq!(late.done.try_recv(), Ok(End::Silent));
            assert_eq!(owner.done.try_recv(), Ok(if active { End::Released } else { End::Silent }));
            assert_eq!(r.notes(), expected(if active { 2 } else { 0 }));
            if action == 0 {
                assert_eq!(r.e.live_patch().get(CcTarget::Panel(0), panel::SG_FINE), 75);
            }
        }
    }
}

#[test]
fn failed_handoffs_and_lost_links_never_acknowledge_release() {
    for n in 0..=3 {
        let mut r = Rig::new();
        r.w.port_takes = Some(n);
        let owner = r.accept();
        r.drain();
        owner.cancel.store(true, Ordering::SeqCst);
        r.drain();
        assert_eq!(owner.done.try_recv(), Ok(End::Unconfirmed));
        assert_eq!(r.notes(), expected(2)[..n]);
        r.w.port_takes = None;
        r.drain();
        assert_eq!(r.notes().len(), n);
    }
    let mut r = Rig::new();
    let owner = r.accept();
    r.drain();
    r.w.config.fake_synth = None;
    r.w.between(&r.e, r.clock.now());
    assert_eq!(owner.done.try_recv(), Ok(End::Unconfirmed));
}

#[test]
fn stale_expired_or_unverified_request_never_waits_for_better_conditions() {
    for condition in 0..6 {
        let mut r = Rig::new();
        let owner = r.queued();
        match condition {
            0 => r.e.update_status(|s| s.mode_detected = false),
            1 => r.e.update_status(|s| s.connection = ConnectionStatus::SingleChannelWarning { port_name: "test".into() }),
            2 => r.w.config.layout.multi_channel = false,
            3 => r.w.config.fake_synth = None,
            4 => r.clock.sleep_until(r.clock.now() + Duration::from_millis(MAX_HOLD_MS)),
            _ => r.w.notes_spent = MAX_NOTE_MESSAGES_PER_TICK - 1,
        }
        r.drain();
        assert_eq!(owner.done.try_recv(), Ok(End::Silent));
        r.w.config.fake_synth = Some(r.fake.clone());
        r.w.config.layout.multi_channel = true;
        r.e.update_status(|s| {
            s.mode_detected = true;
            s.connection = ConnectionStatus::Connected { port_name: "test".into() };
        });
        r.w.notes_spent = 0;
        r.drain();
        assert!(r.notes().is_empty());
    }
}

#[test]
fn an_unrelated_hold_survives_and_a_reused_key_has_no_late_off() {
    let mut r = Rig::new();
    let existing = Command::Sustain { notes: vec![(70, Some(2))], velocity: 88, hold: Duration::from_secs(5) };
    r.tx.send(existing).unwrap();
    let owner = r.queued();
    r.drain();
    assert_eq!(owner.done.try_recv(), Ok(End::Silent));
    assert_eq!(r.notes(), [messages::note_on(2, 70, 88)]);
    r.tx.send(Command::Release(vec![(70, Some(2))])).unwrap();
    r.drain();
    let current = r.accept();
    r.drain();
    let later = messages::note_on(0, 60, 99);
    r.w.send_raw(&later);
    assert_eq!(current.done.try_recv(), Ok(End::Released));
    drop(current);
    r.drain();
    assert!(r.notes()[2..].starts_with(&expected(2)));
    assert_eq!(r.notes().last().unwrap(), &later);
}

#[test]
fn stop_waits_for_each_release_to_return() {
    for index in 2..4 {
        let mut r = Rig::new();
        let owner = r.accept();
        r.drain();
        let (entered, at_boundary) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        r.w.pulse_boundary = Some(Box::new(move |inside, bytes| {
            if inside && bytes == expected(2)[index] {
                entered.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }));
        owner.cancel.store(true, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let worker = &mut r.w;
            let engine = &r.e;
            scope.spawn(move || worker.reap_pulse(engine));
            at_boundary.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(r.fake.received(), expected(2)[..=index]);
            assert_eq!(owner.done.try_recv(), Err(mpsc::TryRecvError::Empty));
            resume.send(()).unwrap();
        });
        assert_eq!(owner.done.try_recv(), Ok(End::Released));
        r.drain();
        assert_eq!(r.notes(), expected(2));
    }
}

#[test]
fn own_releases_do_not_acknowledge_a_refused_timed_strike() {
    let mut r = Rig::new();
    let owner = r.accept();
    r.drain();
    // Exactly the two Pulse offs get through, then the timed batch fails.
    r.w.port_takes = Some(2);
    let (sent, ack) = mpsc::channel();
    r.tx.send(Command::Timed { msgs: vec![messages::note_on(0, 60, 99).to_vec()], sent }).unwrap();
    r.drain();
    assert_eq!(owner.done.try_recv(), Ok(End::Released));
    assert!(ack.try_recv().unwrap().unwrap_err().contains("0 of 1"));
    assert_eq!(r.notes(), expected(2));
}
