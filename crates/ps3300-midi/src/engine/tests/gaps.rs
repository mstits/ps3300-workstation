//! What the synth and the live patch hold once two things that crossed have settled: a stop, an
//! edit, a knob or a reconnect in the gap between a message and its answer, or between a write and
//! the dump that carries it. A [`Rig`] ticks the worker by hand against a model of the synth.

mod crossed;
mod keys;

use std::collections::VecDeque;

use super::*;

#[path = "gaps/mixer.rs"]
mod mixer_tests;
mod yields;

/// LEFT's cutoff, which a run sweeps.
const CUTOFF: (CcTarget, u8) = (CcTarget::Panel(0), panel::DLPF_CUTOFF);
/// What the program changed to stores there.
const STORED: u8 = 40;

/// The synth's end: an edit buffer that follows what the worker sends, answering each request with
/// what it held as the request came, `lag` ticks later.
struct Model {
    image: ProgramImage,
    program: ProgramImage,
    replies: VecDeque<(u64, Vec<u8>)>,
    lag: u64,
    /// Answers requests at all.
    answers: bool,
}

struct Rig {
    e: Arc<Engine>,
    tx: Sender<Command>,
    w: Worker,
    synth: Model,
    clock: TestClock,
    tick: u64,
    /// How many of the worker's messages the synth has read.
    read: usize,
}

impl Rig {
    fn new(law: ps3300_core::pot_law::InUse, lag: u64) -> Self {
        let image = open_image(12, "Pad");
        let e = Engine::start(EngineConfig { midi_enabled: false, pot_law: law, ..Default::default() });
        e.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch = image.patch();
        });
        // The rig's worker alone reads what is asked for. Its commands go to `tx`.
        assert!(e.shutdown());
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let port = FakeSynth::new();
        port.set_answer_reads(false);
        port.set_status_reply(None);
        w.config.fake_synth = Some(port);
        let clock = TestClock(Arc::new(Mutex::new(Instant::now())));
        w.clock = Box::new(TestClock(clock.0.clone()));
        let mut program = open_image(44, "Strings");
        program.set_cc(CUTOFF.0, CUTOFF.1, STORED);
        let synth = Model { image, program, replies: VecDeque::new(), lag, answers: true };
        let mut r = Rig { e, tx, w, synth, clock, tick: 0, read: 0 };
        r.arrives(sysex::current_dump_image(0, &r.synth.image));
        r.run(10);
        r.agrees("at the start");
        r
    }

    fn arrives(&self, message: Vec<u8>) {
        self.w.incoming_tx.send((self.clock.now(), message)).unwrap();
    }

    /// The cable goes. What the worker sends from here reaches nothing.
    fn unplug(&mut self) {
        self.synth.replies.clear();
        self.w.config.fake_synth = None;
    }

    /// The cable comes back, or the port opens again, and the mode probe begins.
    fn plug(&mut self) {
        self.synth.replies.clear();
        link_silent(&mut self.w);
        self.w.config.adopt_edit_buffer = true;
        self.w.connect_baseline = Some(self.e.read(Baseline::of));
        self.read = self.w.sent.len();
        let now = self.clock.now();
        self.w.on_connected(&self.e, now);
        self.synth_reads();
    }

    fn synth_reads(&mut self) {
        if !self.w.linked() {
            self.read = self.w.sent.len();
        }
        while let Some(m) = self.w.sent.get(self.read).cloned() {
            self.read += 1;
            if let Some((None, image)) = sysex::dump_image(&m) {
                self.synth.image = image;
            } else if sysex::is_current_dump_request(&m) && self.synth.answers {
                self.synth.replies.push_back((self.tick + self.synth.lag, sysex::current_dump_image(0, &self.synth.image)));
            } else if is_program_change(&m) {
                self.synth.image = self.synth.program.clone();
            } else if let [status, cc, value] = m[..]
                && status & 0xF0 == 0xB0
                && let Some(target) = HardwarePatch::route_incoming(status & 0x0F, cc)
            {
                self.synth.image.set_cc(target, cc, value);
            }
        }
    }

    /// One grid tick, and the wake a waiting message's spacing ends at before the next.
    fn run_tick(&mut self) {
        self.tick += 1;
        while self.synth.replies.front().is_some_and(|r| r.0 <= self.tick) {
            let reply = self.synth.replies.pop_front().unwrap().1;
            self.arrives(reply);
        }
        let now = {
            let mut t = self.clock.0.lock().unwrap();
            *t += TICK;
            *t
        };
        self.w.tick(&self.e, now);
        self.synth_reads();
        if let Some(due) = self.w.outbox_due() {
            let due = due.clamp(now, now + TICK / 2);
            *self.clock.0.lock().unwrap() = due;
            self.w.between(&self.e, due);
            self.synth_reads();
            *self.clock.0.lock().unwrap() = now;
        }
    }

    fn run(&mut self, ticks: u64) {
        (0..ticks).for_each(|_| self.run_tick());
    }

    /// The program is changed from here, or picked on the synth's panel.
    fn change_program(&mut self, picked: bool) {
        if picked {
            self.synth.image = self.synth.program.clone();
            self.arrives(vec![0xC0, 1]);
        } else {
            self.tx.send(Command::Program(ProgramSlot::new(0, 1))).unwrap();
        }
    }

    fn knob(&mut self, (target, cc): (CcTarget, u8), value: u8) {
        self.synth.image.set_cc(target, cc, value);
        self.arrives(vec![0xB0 | target.channel(), cc, value]);
    }

    fn edit(&self, (target, cc): (CcTarget, u8), value: u8) {
        self.e.write(|s| s.set_cc_live(target, cc, value));
    }

    fn live(&self, (target, cc): (CcTarget, u8)) -> u8 {
        self.e.live_patch().get(target, cc)
    }

    fn pots(&self, panel: u8) -> [u16; 12] {
        pots_of(&self.synth.image, panel)
    }

    /// The live patch and the worker's copy hold what the synth does.
    fn agrees(&self, case: &str) {
        let live = self.e.live_patch();
        let off: Vec<_> = live.implemented_ccs().filter(|&(ch, cc, v)| !self.synth.image.holds(HardwarePatch::route_incoming(ch, cc).unwrap(), cc, v)).collect();
        assert_eq!(off, [], "{case}: the live patch, (channel, CC, value), is not the synth's");
        let copy = self.w.last_dump.as_ref().expect("the worker holds a copy");
        assert_eq!([0, 1, 2].map(|p| pots_of(copy, p)), [0, 1, 2].map(|p| self.pots(p)), "{case}: the worker's copy");
    }
}

fn pot(k: usize) -> (CcTarget, u8) {
    (CcTarget::Panel(0), panel::TEMPERAMENT[k])
}

fn every_law() -> [ps3300_core::pot_law::InUse; 2] {
    [ps3300_core::pot_law::InUse::CURVE, synthetic_table()]
}

/// A run writes the cutoff each tick across a program change. Until its stop the live patch has the
/// run's value; the sound under it, the A/B copy and the stop's end are the program's stored one. An
/// edit someone else makes on the new program before the reply stands through it all. Seen failing
/// with `kept_for_reply` empty: the run's value was the one gone back to; and with nothing done in
/// `run_goes_on`: the run's last write was gone from the live patch.
#[test]
fn a_run_across_a_program_change_goes_back_to_what_the_program_stores() {
    let peak = (CcTarget::Panel(1), panel::DLPF_PEAK);
    for law in every_law() {
        for (picked, lag) in [(true, 1), (true, 2), (true, 3), (false, 1), (false, 2), (false, 3)] {
            let case = format!("table {}, picked {picked}, reply after {lag}", law.table());
            let mut r = Rig::new(law, lag);
            let run = r.e.arm_restore();
            let stored_peak = r.synth.program.patch().get(peak.0, peak.1);
            let mut value = 60;
            for k in 0..60 {
                if k == 20 {
                    r.change_program(picked);
                }
                if k == 21 && lag == 3 {
                    r.edit(peak, stored_peak ^ 1);
                }
                value = 60 + k;
                r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, value)], &[]).unwrap();
                r.run_tick();
                if k > 20 {
                    assert_eq!(r.live(CUTOFF), value, "{case}: tick {k}, the run goes on");
                }
            }
            assert_eq!(r.e.program_change_pending(), None);
            assert_eq!(r.synth.image.patch().get(CUTOFF.0, CUTOFF.1), value, "{case}: on the synth too");
            assert_eq!(r.e.patch_under_run().get(CUTOFF.0, CUTOFF.1), STORED, "{case}: under the run");
            assert_eq!(r.e.read(|s| s.stored_patch.get(CUTOFF.0, CUTOFF.1)), STORED, "{case}: A/B");
            r.e.finish_restore(run);
            r.run(5);
            assert_eq!(r.live(CUTOFF), STORED, "{case}: after the stop");
            assert_eq!(r.live(peak), if lag == 3 { stored_peak ^ 1 } else { stored_peak }, "{case}: someone else's edit");
            r.agrees(&case);
        }
    }
}

/// A PANIC on either side of a program change and its reply leaves the new program as stored: what
/// it puts back, and an edit not sent yet as the program changed, are the old one's. Seen failing
/// with `kept_for_reply` empty: the old program's cutoff was on the synth; and with the live patch
/// not taken as sent at the change: the edit was.
#[test]
fn a_panic_between_a_program_change_and_its_reply_leaves_the_program_as_stored() {
    for law in every_law() {
        for picked in [false, true] {
            for (at, edited) in [(0, false), (1, false), (2, false), (3, false), (0, true)] {
                let case = format!("table {}, picked {picked}, PANIC {at} ticks after, edited {edited}", law.table());
                let mut r = Rig::new(law, 2);
                let run = r.e.arm_restore();
                r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, (r.live(CUTOFF) + 50) % 128)], &[]).unwrap();
                r.run(5);
                r.change_program(picked);
                if edited {
                    r.edit((CcTarget::Panel(2), panel::RESO_1), r.synth.program.patch().get(CcTarget::Panel(2), panel::RESO_1) ^ 1);
                }
                r.run(at);
                r.e.stop_and_panic();
                r.run(10);
                r.agrees(&case);
                let off: Vec<_> = r.synth.image.patch().diff(&r.synth.program.patch()).collect();
                assert_eq!(off, [], "{case}: the synth is not at the program");
                r.e.finish_restore(run).unwrap();
            }
        }
    }
}

/// With a synth that never answers, what a run writes and its stop puts back after a program change
/// go out once the worker stops asking. Seen failing with `reply_due` left set: the synth stayed
/// at the program's stored value.
#[test]
fn a_runs_writes_go_out_again_once_no_reply_is_due() {
    let mut r = Rig::new(synthetic_table(), 1);
    let was = r.live(CUTOFF);
    let run = r.e.arm_restore();
    r.synth.answers = false;
    r.change_program(false);
    r.run(2);
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, 99)], &[]).unwrap();
    r.run(5);
    let on_synth = |r: &Rig| r.synth.image.patch().get(CUTOFF.0, CUTOFF.1);
    assert_eq!(on_synth(&r), STORED, "kept back while the reply is due");
    let wait = crate::mode_probe::REPLY_TIMEOUT.as_millis() / TICK.as_millis();
    r.run(u64::from(PROGRAM_CHANGE_ASKS) * wait as u64 + 10);
    assert_eq!(on_synth(&r), 99);
    r.e.finish_restore(run);
    r.run(2);
    assert_eq!(on_synth(&r), was);
}

/// A trajectory started over a detuning run leaves the pots as they were before the run. Seen
/// failing with the readings not written in `put_back`: LEFT kept the run's, at 7 bits.
#[test]
fn a_trajectory_over_a_detuning_run_starts_from_the_pots_before_it() {
    let port = FakeSynth::new();
    port.set_edit_buffer(open_image(12, "Pad"));
    let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(port), pot_law: synthetic_table(), ..Default::default() });
    assert!(wait_until(|| e.status().mode_detected || e.status().connection.is_connected(), 5000));
    e.request_current_dump();
    assert!(wait_until(|| e.has_edit_buffer() && e.pots_on_synth(0).is_some(), 5000));
    let run = e.arm_restore();
    let before = detune(&e, run, runs_left());
    assert!(wait_until(|| e.pots_on_synth(0) == Some(runs_left()), 5000));
    e.play_trajectory(&sweep(200)).unwrap();
    assert!(wait_until(|| e.status().trajectory.is_none(), 5000));
    assert!(wait_until(|| e.pots_on_synth(0) == Some(before), 1000), "{:?}, not {before:?}", e.pots_on_synth(0));
    assert_eq!(panel::TEMPERAMENT.map(|cc| e.live_patch().get(CcTarget::Panel(0), cc)), before.map(sysex::tenbit_to_cc));
    e.shutdown();
}

/// A sound loaded right after a stop has its own pots, where they read the same as the run's detune
/// too. Seen failing with the readings not written in `put_back`: the pots from before the run took
/// their place.
#[test]
fn a_sound_loaded_as_a_stops_pots_wait_keeps_its_own() {
    for writing in [false, true] {
        let mut r = Rig::new(synthetic_table(), 1);
        let run = r.e.arm_restore();
        detune(&r.e, run, [sysex::cc_to_10bit(64); 12]);
        r.run(3);
        let lock = writing.then(|| r.e.try_lock_slot_write().unwrap());
        r.e.stop_and_panic();
        r.run(if writing { 5 } else { 0 });
        let mut sound = r.e.live_patch();
        panel::TEMPERAMENT.iter().for_each(|&cc| sound.set(CcTarget::Panel(0), cc, 64));
        r.e.write(|s| s.load_patch("Load: Untuned", sound));
        drop(lock);
        r.run(10);
        assert_eq!(r.pots(0).map(sysex::tenbit_to_cc), [64; 12], "slot write {writing}");
        r.agrees("after the load");
    }
}

/// A run's detune goes back pot by pot: a pot turned since stays, a panel someone else asked pots
/// for since is theirs, and an earlier run's pots still on the synth are not the ones gone back to.
/// Seen failing with the pots under the run read from `pots_on_synth` in `under_run`: LEFT ended at
/// the earlier run's; and with the whole panel put back when its last ask is the run's, in
/// `plan_pots_back`: the pot turned went back too.
#[test]
fn a_detune_goes_back_to_the_pots_to_come_and_leaves_later_ones() {
    for (turned, theirs) in [(false, false), (true, false), (false, true)] {
        let mut r = Rig::new(synthetic_table(), 1);
        let first = r.e.arm_restore();
        let mut want = detune(&r.e, first, runs_left());
        r.run(3);
        r.e.finish_restore(first).unwrap();
        // The second run starts with the first's pots on the synth.
        assert_eq!(r.e.pots_on_synth(0), Some(runs_left()));
        let second = r.e.arm_restore();
        let _ = ask_pots_for(&r.e, second, [600; 12]);
        if turned {
            r.edit(pot(5), 90);
            want[5] = sysex::cc_to_10bit(90);
        }
        if theirs {
            ask_pots(&r.e, 0, [300; 12]);
            want = [300; 12];
        }
        r.e.stop_and_panic();
        r.run(10);
        assert_eq!(r.pots(0), want, "turned {turned}, theirs {theirs}");
        r.agrees("after the put-back");
    }
}

/// An edit that lands inside a flush that sends a pot dump reaches the synth and stays. Seen failing
/// with the live patch read again for the CCs: the dump behind the edit's CC put the old value back.
#[test]
fn an_edit_inside_a_flush_is_not_undone_by_its_dump() {
    for law in every_law() {
        let mut r = Rig::new(law, 1);
        let value = r.live(CUTOFF) ^ 1;
        let mut edits = 0;
        r.w.in_flush = Some(Box::new(move |e| {
            edits += 1;
            if edits == 1 {
                e.write(|s| s.set_cc_live(CUTOFF.0, CUTOFF.1, value));
            }
        }));
        let now = r.clock.now();
        r.w.sequence = Some(SequencePlayer::new(pot_move_on(1, [600; 12]), now));
        r.run(5);
        assert_eq!(r.pots(1), [600; 12], "a dump left");
        assert_eq!(r.synth.image.patch().get(CUTOFF.0, CUTOFF.1), value, "table {}", law.table());
        r.agrees("after the flush");
    }
}

/// A knob whose CC comes ahead of a reply the synth made before it moved keeps its place, and where
/// the reply was made after it, the reply's 10 bits stand. Seen failing with a knob's CC not kept
/// for the reply (`field_set`): the live patch went back to the reply's.
#[test]
fn a_knob_ahead_of_an_older_reply_stands() {
    let reso = (CcTarget::Panel(1), panel::RESO_1);
    for law in every_law() {
        let mut r = Rig::new(law, 3);
        r.tx.send(Command::DumpRequest(None)).unwrap();
        r.run_tick();
        let turned = r.live(reso) ^ 1;
        r.knob(reso, turned);
        r.run(10);
        assert_eq!(r.live(reso), turned, "table {}", law.table());
        r.agrees("after the reply");

        r.tx.send(Command::DumpRequest(None)).unwrap();
        r.run_tick();
        r.knob(pot(3), 90);
        let between = sysex::cc_to_10bit(90) + 1;
        assert_eq!(sysex::tenbit_to_cc(between), 90);
        r.synth.image.set_ten_bit(pot(3).0, pot(3).1, between);
        r.synth.replies = [(r.tick + 2, sysex::current_dump_image(0, &r.synth.image))].into();
        r.run(5);
        assert_eq!(r.pots(0)[3], between);
        r.agrees("after a reply with the knob in it");
    }
}

/// A PANIC during a reconnect's mode probe, or after it, puts all twelve of LEFT's pots back, the
/// one the probe moved by CC among them. Seen failing with the pots compared at 10 bits in
/// `plan_pots_back`: LEFT's first kept the run's reading.
#[test]
fn a_stop_after_a_reconnect_puts_back_the_pot_the_probe_moved() {
    let mut during = 0;
    for at in 0..10 {
        let mut r = Rig::new(synthetic_table(), 1);
        let run = r.e.arm_restore();
        let before = detune(&r.e, run, runs_left());
        r.run(3);
        let now = r.clock.now();
        r.w.on_connected(&r.e, now);
        r.synth_reads();
        r.run(at);
        during += u32::from(r.w.probe.is_some());
        r.e.stop_and_panic();
        r.run(60);
        assert!(r.w.probe.is_none());
        assert_eq!(r.pots(0), before, "PANIC {at} ticks after the connect");
        r.agrees("after the probe");
    }
    assert!((1..10).contains(&during), "on both sides of the probe's end: {during}");
}

/// Another caller's pots wait on LEFT, a run asks over them and is stopped: they are the ones the
/// stop puts back, so their waiter hears they left, and the run's hears that its own did not. Seen
/// failing with every waiter of the panel dropped: both were told no.
#[test]
fn pots_a_stop_sends_again_are_not_reported_lost() {
    let mut r = Rig::new(synthetic_table(), 1);
    let lock = r.e.try_lock_slot_write().unwrap();
    let theirs = ask_pots(&r.e, 0, [600; 12]);
    let run = r.e.arm_restore();
    let runs = ask_pots_for(&r.e, run, runs_left());
    r.run(3);
    r.e.stop_and_panic();
    assert!(matches!(runs.try_recv(), Ok(Err(why)) if why.contains("stopped first")));
    assert!(theirs.try_recv().is_err(), "not told before they leave");
    drop(lock);
    r.run(3);
    assert!(matches!(theirs.try_recv(), Ok(Ok(_))));
    assert_eq!(r.pots(0), [600; 12]);
}

/// A shutdown sends the pots that still wait for a dump: those a stop put back during a slot write
/// that ends inside the flush's bound, and one turned right after the last dump. With the write
/// still running at the bound the flush ends, and who waited is told. Seen failing with the pots
/// not counted in `flush_for_stop`: LEFT kept the run's; and with only the pots asked for counted,
/// not those the live patch reads otherwise than the copy: the pot turned kept its first value.
#[test]
fn a_shutdown_sends_the_pots_that_wait() {
    fn stop(r: &mut Rig) -> Duration {
        let began = Instant::now();
        r.tx.send(Command::Shutdown).unwrap();
        let now = r.clock.now();
        assert!(!r.w.commands(&r.e, now));
        r.synth_reads();
        began.elapsed()
    }
    for ends in [true, false] {
        let mut r = Rig::new(synthetic_table(), 1);
        let run = r.e.arm_restore();
        let before = detune(&r.e, run, runs_left());
        r.run(3);
        let mut lock = r.e.try_lock_slot_write();
        assert!(lock.is_some());
        r.e.stop_and_panic();
        let theirs = ask_pots(&r.e, 2, [600; 12]);
        let mut passes = 0;
        r.w.in_flush = Some(Box::new(move |_| {
            passes += 1;
            if ends && passes == 3 {
                drop(lock.take());
            }
        }));
        let took = stop(&mut r);
        let told = theirs.try_recv();
        if ends {
            assert_eq!((r.pots(0), r.pots(2)), (before, [600; 12]));
            assert!(matches!(told, Ok(Ok(_))), "{told:?}");
        } else {
            assert_eq!(r.pots(0), runs_left(), "no dump during a slot write");
            assert!(matches!(&told, Ok(Err(why)) if why.contains("shut down")), "{told:?}");
            assert!(took < WORKER_STOP_WAIT, "{took:?}");
        }
    }

    let mut r = Rig::new(synthetic_table(), 1);
    r.edit(pot(5), 90);
    r.run_tick();
    r.edit(pot(5), 20);
    let dumps = r.w.sent.len();
    stop(&mut r);
    r.agrees("a pot turned twice");
    assert!(r.w.sent[dumps..].iter().any(|m| is_dump(m)));
}
