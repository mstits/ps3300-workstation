//! What crosses a connect, a program change or a stop: each case here once ended with the synth or
//! the live patch wrong.
//!
//! Each was seen failing with this switched off, in the order of the tests:
//! - the value under the write in `RunRestore::note_write`;
//! - `LinkEnds::synth_kept` (always false);
//! - the check in `Worker::incoming` that a reply is the probe's own;
//! - the detected mode for the put-back in `Worker::probe_step`;
//! - `over_synth` in `adopt_at_connect`;
//! - `PotWrites::closed` in `Engine::end_pot_writes`;
//! - the note of a run's write in `Engine::note_run`;
//! - the ticket in `RunEdits::write_pots`;
//! - the time of a pick, and then of a knob, against `Worker::last_program_change`;
//! - the fields no longer noted as a run's, which `adopt_at_connect` rebases;
//! - `ProgramWait::left`, `Worker::change_lost` and `RunWrites::also`, one at a time;
//! - the edit buffers, and then the knobs, dropped as stale in `Worker::on_connected`;
//! - `Worker::drop_pots_from_before`;
//! - `RunWrites::follow_load`;
//! - `Worker::runs_as_it_went` in `LinkEnds::synth_kept`;
//! - `RunRestore::rebase` in `adopt_at_connect`;
//! - `edited_since` there;
//! - `RunWrites::pots_taken`;
//! - in `Engine::note_run`, a panel's pots noted only when all 12 are in the write;
//! - `runs_last` in `adopt_at_connect` (always false);
//! - `loaded` there (always false);
//! - the fields the saver lowered, left out of `RunRestore::note_write`;
//! - `lowered` in `adopt_at_connect` (left empty, and the restore not told);
//! - `RunWrite::set` in `run_goes_on` (always true);
//! - `RunRestore::pot_moved` (doing nothing), and `edited` in `Engine::plan_pots_back` (always false);
//! - `RunRestore::pots_under` (the pots as they stand), its noting in `Engine::plan_pots_back`, and
//!   `RunRestore::read_under` (doing nothing), one at a time;
//! - the 7-bit fields `RunRestore::follow_pots` forgets with the pots (kept);
//! - `Worker::program_by_hand` for a pick in the window and for one on the synth (not set),
//!   `LinkEnds::by_hand` (`None`), and `UndoStack::tagged` where either is read (not looked at), one at
//!   a time;
//! - `Worker::change_at_connect` in `LinkEnds::by_hand` (not looked at), on its own, and with a pick
//!   noted with the cable out too;
//! - `OutputScheduler::spend` (doing nothing).

use super::*;

/// How many ticks a connect takes here, with room.
const CONNECTS: u64 = 40;

/// A stop puts a field back where someone set it during the run and before the run first took it.
#[test]
fn a_stop_keeps_what_was_set_before_the_run_took_the_field() {
    let mut r = Rig::new(synthetic_table(), 1);
    let run = r.e.arm_restore();
    r.edit(CUTOFF, 33);
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, 90)], &[]).unwrap();
    r.run(3);
    r.e.finish_restore(run);
    r.run(3);
    assert_eq!(r.live(CUTOFF), 33);
    r.agrees("after the stop");
}

/// The cable goes while a run holds the cutoff and comes back: the value the run had there as it went
/// is on the synth and is no sound, so a stop goes back to the one from before the run, whether it
/// comes with the cable out, during the connect or after.
#[test]
fn a_run_over_a_lost_cable_goes_back_to_the_sound_before_it() {
    for law in every_law() {
        for stop_at in 0..3 {
            let mut r = Rig::new(law, 1);
            let was = r.live(CUTOFF);
            let run = r.e.arm_restore();
            r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, was ^ 9)], &[]).unwrap();
            r.run(3);
            r.unplug();
            r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, was ^ 20)], &[]).unwrap();
            r.run(2);
            for at in 0..3 {
                if at == stop_at {
                    r.e.stop_and_panic();
                }
                match at {
                    0 => r.plug(),
                    1 => r.run(CONNECTS),
                    _ => r.run(3),
                }
            }
            assert!(r.w.probe.is_none());
            assert_eq!(r.live(CUTOFF), was, "table {}, stop {stop_at}", law.table());
            r.agrees("after the stop");
        }
    }
}

/// A PULL, a program change sent and one picked, each at every tick of the mode probe: it finds the
/// mode, and leaves the pot it nudged where the program the synth ends on has it.
#[test]
fn a_mode_probe_reads_only_its_own_replies() {
    for lag in 1..4 {
        for at in 0..12 {
            for what in ["pull", "sent", "picked"] {
                let case = format!("{what} at {at}, reply after {lag}");
                let mut r = Rig::new(synthetic_table(), lag);
                r.plug();
                r.run(at);
                match what {
                    "pull" => r.tx.send(Command::DumpRequest(None)).unwrap(),
                    _ => r.change_program(what == "picked"),
                }
                let sound = if what == "pull" { open_image(12, "Pad") } else { r.synth.program.clone() };
                r.run(CONNECTS);
                assert!(r.w.probe.is_none() && r.e.status().mode_detected, "{case}: the mode is found");
                assert!(r.w.config.layout.multi_channel, "{case}");
                assert_eq!(r.pots(0), pots_of(&sound, 0), "{case}");
                r.agrees(&case);
            }
        }
    }
}

#[test]
fn a_missing_second_probe_reply_does_not_flush_the_old_editor_over_the_sound() {
    let mut r = Rig::new(synthetic_table(), 1);
    r.synth.image = r.synth.program.clone();
    r.synth.image.set_ten_bit(CcTarget::Panel(0), panel::TEMPERAMENT[0], 512);
    r.synth.image.set_cc(CcTarget::Panel(0), panel::TEMPERAMENT[1], 65);
    let before = r.synth.image.clone();
    r.plug();
    // The first reply is in flight. The request after the nudge times out.
    r.synth.answers = false;
    r.run(3);
    assert_eq!(r.w.probe_reads, 1);
    assert_eq!(r.pots(0)[1], sysex::cc_to_10bit(41));
    r.w.probe_tick(&r.e, r.clock.now() + crate::mode_probe::REPLY_TIMEOUT);
    r.run(60);
    assert!(!r.e.status().mode_detected && r.e.status().mode_probe_error.is_some());
    assert_eq!(r.synth.image.diff(&before), Vec::<usize>::new());
    r.agrees("use the matched first reply even if the second never comes");
}

#[test]
fn the_mode_probe_preserves_exact_tuning_even_when_left_c_reads_as_64() {
    for available in [Some((0, 1)), Some((2, 11)), None] {
        let mut r = Rig::new(synthetic_table(), 1);
        for p in 0..3 {
            for (k, cc) in panel::TEMPERAMENT.into_iter().enumerate() {
                let x = if available == Some((p, k)) { 524 } else { 512 };
                assert!(r.synth.image.set_ten_bit(CcTarget::Panel(p), cc, x));
            }
        }
        let before = r.synth.image.clone();
        let start = r.w.sent.len();
        r.plug();
        r.run(CONNECTS);
        assert!(r.w.probe.is_none());
        for p in 0..3 {
            assert_eq!(r.pots(p), pots_of(&before, p), "synth panel {p}");
            assert_eq!(pots_of(r.w.last_dump.as_ref().unwrap(), p), pots_of(&before, p), "copy panel {p}");
        }
        let nudges: Vec<_> = r.w.sent[start..].iter().filter(|m| m[0] & 0xf0 == 0xb0 && panel::TEMPERAMENT.contains(&m[1])).collect();
        if let Some((p, k)) = available {
            assert!(r.e.status().mode_detected);
            assert_eq!(nudges, [&vec![0xb0 | p, panel::TEMPERAMENT[k], 41], &vec![0xb0 | p, panel::TEMPERAMENT[k], 65]]);
        } else {
            assert!(!r.e.status().mode_detected && r.e.status().mode_probe_error.is_some());
            assert!(nudges.is_empty());
        }
        r.agrees("adopt the actual sound even if no reversible nudge exists");
    }
}

/// The pot the probe nudged goes back in the mode it found, not in the one configured, and the
/// worker's copy with it.
#[test]
fn the_probe_puts_its_pot_back_in_the_mode_it_found() {
    let mut r = Rig::new(synthetic_table(), 1);
    r.w.config.layout.multi_channel = false;
    let was = r.pots(0);
    r.plug();
    while r.w.probe.is_some() {
        r.run_tick();
    }
    assert!(r.w.config.layout.multi_channel);
    assert_eq!(pots_of(r.w.last_dump.as_ref().unwrap(), 0), was, "the copy");
    r.run(3);
    assert_eq!(r.pots(0), was);
    r.agrees("after the connect");
}

/// Pots asked for while the probe runs reach the synth, and who asked hears so once they have: a
/// run's, on a synth that holds another program than as the cable went, whose stop then puts that
/// program's pots back, and someone else's.
#[test]
fn pots_asked_for_during_a_connect_go_out() {
    for of_run in [true, false] {
        for at in 0..4 {
            let case = format!("a run's {of_run}, asked at {at}");
            let mut r = Rig::new(synthetic_table(), 2);
            r.unplug();
            r.run(1);
            r.synth.image = r.synth.program.clone();
            r.plug();
            r.run(at);
            let run = r.e.arm_restore();
            let sent = if of_run { ask_pots_for(&r.e, run, runs_left()) } else { ask_pots(&r.e, 0, runs_left()) };
            while !matches!(sent.try_recv(), Ok(told) if told.is_ok()) {
                assert!(r.tick < 100, "{case}: not told");
                r.run_tick();
            }
            r.run(CONNECTS);
            assert_eq!(r.pots(0), runs_left(), "{case}");
            r.e.finish_restore(run);
            r.run(5);
            if of_run {
                assert_eq!(r.pots(0).map(sysex::tenbit_to_cc), pots_of(&r.synth.program, 0).map(sysex::tenbit_to_cc), "{case}: after the stop");
                assert_eq!(r.pots(0)[1..], pots_of(&r.synth.program, 0)[1..], "{case}: after the stop");
            }
            r.agrees(&case);
        }
    }
}

/// A shutdown tells whoever still waits for pots, one whose pots were all turned since among them,
/// and pots asked for after it are refused.
#[test]
fn no_one_waits_for_pots_past_a_shutdown() {
    let mut r = Rig::new(synthetic_table(), 1);
    let lock = r.e.try_lock_slot_write();
    let turned = ask_pots(&r.e, 0, [600; 12]);
    (0..12).for_each(|k| r.edit(pot(k), 20));
    r.tx.send(Command::Shutdown).unwrap();
    let now = r.clock.now();
    assert!(!r.w.commands(&r.e, now));
    drop(lock);
    assert!(turned.try_recv().is_ok(), "told");
    let refused = r.e.write_pots(&[(0, [300; 12])], |_| {}).map(|_| ()).unwrap_err();
    assert!(refused.contains("no pots go to the synth any more"), "{refused}");
}

/// A run that sets its pots between a program change and its reply does so over the new program: its
/// stop leaves the pots the program stores.
#[test]
fn a_detune_between_a_program_change_and_its_reply_goes_back_to_the_programs_pots() {
    for law in every_law() {
        for picked in [true, false] {
            let mut r = Rig::new(law, 3);
            let run = r.e.arm_restore();
            r.change_program(picked);
            r.run(2);
            let ccs = panel::TEMPERAMENT.map(|cc| (CcTarget::Panel(0), cc, 99));
            let (_, sent) = r.e.for_run(run).write_pots(&[(0, [798; 12])], &ccs).unwrap();
            assert!(sent.is_err(), "no dump until the program is read");
            r.run(10);
            assert_eq!(r.live(pot(4)), 99, "the run goes on");
            r.e.finish_restore(run);
            r.run(5);
            let off: Vec<_> = r.synth.image.patch().diff(&r.synth.program.patch()).collect();
            assert_eq!(off, [], "table {}, picked {picked}", law.table());
            r.agrees("after the stop");
        }
    }
}

/// A run's pots that come after its PANIC are not written.
#[test]
fn a_detune_after_its_runs_stop_writes_nothing() {
    let r = Rig::new(synthetic_table(), 1);
    let run = r.e.arm_restore();
    r.e.stop_and_panic();
    let before = r.e.live_patch();
    let wrote = r.e.for_run(run).write_pots(&[(0, [600; 12])], &[(CUTOFF.0, CUTOFF.1, 1)]);
    assert!(wrote.is_none());
    assert_eq!(r.e.live_patch(), before);
}

/// A program picked on the synth just before a change from here reached it is heard after the change
/// left. The change is the later of the two, and the slot shown is its own.
#[test]
fn a_pick_older_than_our_own_change_is_not_followed() {
    let mut r = Rig::new(synthetic_table(), 2);
    let picked_at = r.clock.now();
    r.change_program(false);
    r.run(1);
    r.w.incoming_tx.send((picked_at, vec![0xC0, 2])).unwrap();
    r.run(10);
    assert_eq!(r.e.live_patch().metadata.program_slot, Some(ProgramSlot::new(0, 1)));
    r.agrees("after the change");
}

/// A knob turned just before a change from here reached the synth, and heard after an edit made since,
/// does not undo the edit: the program's load replaced the knob's value.
#[test]
fn a_knob_older_than_our_own_change_does_not_undo_an_edit() {
    let mut r = Rig::new(synthetic_table(), 3);
    let turned_at = r.clock.now();
    r.change_program(false);
    r.run(2);
    r.edit(CUTOFF, 33);
    r.w.incoming_tx.send((turned_at, vec![0xB0, CUTOFF.1, 99])).unwrap();
    r.run(10);
    assert_eq!(r.live(CUTOFF), 33);
    r.agrees("after the change");
}

/// A program change whose reply had not come as the port opened again is read by the connect. A run's
/// stop then leaves what the program stores, where the run had just written that too.
#[test]
fn a_stop_after_a_connect_that_read_a_program_leaves_it_as_stored() {
    let mut r = Rig::new(synthetic_table(), 3);
    let run = r.e.arm_restore();
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, STORED)], &[]).unwrap();
    r.run(2);
    r.change_program(true);
    r.run(1);
    r.plug();
    r.run(CONNECTS);
    r.e.finish_restore(run);
    r.run(3);
    assert_eq!(r.live(CUTOFF), STORED);
    r.agrees("after the stop");
}

/// A program change that reached no synth, asked for with the cable out or still waiting for its
/// spacing as the port opened again, is dropped at the connect. The synth's sound stays, and a run's
/// stop goes back to it.
#[test]
fn a_program_change_that_never_left_is_dropped_at_the_connect() {
    // With the cable out as it is asked for; opened again as it waits; and the cable gone as it waits,
    // so that it leaves to nothing.
    for (out, goes, stopped) in [(true, false, false), (false, false, false), (false, false, true), (false, true, false), (false, true, true)] {
        let case = format!("cable out {out}, goes as the change waits {goes}, run stopped before the connect {stopped}");
        let mut r = Rig::new(synthetic_table(), 1);
        let was = r.live(CUTOFF);
        let run = r.e.arm_restore();
        r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, was ^ 9)], &[]).unwrap();
        r.run(3);
        if out {
            r.unplug();
        } else {
            r.tx.send(Command::DumpRequest(None)).unwrap();
        }
        r.e.write(|s| s.live_patch.metadata.program_slot = Some(ProgramSlot::new(0, 1)));
        r.tx.send(Command::Program(ProgramSlot::new(0, 1))).unwrap();
        let now = r.clock.now();
        r.w.tick(&r.e, now);
        assert_eq!(r.w.change_waits(), !out);
        if goes {
            r.unplug();
            r.run(5);
            assert!(!r.w.change_waits());
        }
        if stopped {
            r.e.finish_restore(run);
        }
        r.plug();
        r.run(CONNECTS);
        assert_eq!((r.e.program_change_pending(), r.e.live_patch().metadata.program_slot), (None, None), "{case}");
        r.e.finish_restore(run);
        r.run(5);
        assert_eq!(r.live(CUTOFF), was, "{case}");
        r.agrees(&case);
    }
}

/// An edit buffer that came on the connection before and was not read yet is none of the probe's.
#[test]
fn a_reply_from_the_connection_before_is_thrown_away() {
    let mut r = Rig::new(synthetic_table(), 2);
    r.arrives(sysex::current_dump_image(0, &open_image(71, "Pad")));
    r.plug();
    r.run(CONNECTS);
    assert!(r.e.status().mode_detected);
    // Taken for the probe's, it would name the value the nudged pot goes back to.
    assert_eq!(r.pots(0).map(sysex::tenbit_to_cc), pots_of(&open_image(12, "Pad"), 0).map(sysex::tenbit_to_cc));
    r.agrees("after the connect");
}

/// A knob turned before the connect and not read by then is no edit made during it: a program picked
/// on the synth since stands.
#[test]
fn a_knob_from_the_connection_before_is_not_an_edit() {
    let mut r = Rig::new(synthetic_table(), 1);
    r.knob(CUTOFF, 99);
    r.synth.image = r.synth.program.clone();
    r.plug();
    r.run(CONNECTS);
    assert_eq!(r.live(CUTOFF), STORED);
    r.agrees("after the connect");
}

/// Pots someone asked for before a connect, still waiting for a slot write, go as an edit from before
/// it does: the program the synth has stands, and who asked is told.
#[test]
fn pots_that_waited_from_before_a_connect_are_dropped() {
    let mut r = Rig::new(synthetic_table(), 1);
    let lock = r.e.try_lock_slot_write().unwrap();
    let sent = ask_pots(&r.e, 0, [600; 12]);
    r.run(2);
    r.unplug();
    r.synth.image = r.synth.program.clone();
    r.plug();
    drop(lock);
    assert!(matches!(sent.try_recv(), Ok(Err(why)) if why.contains("connected again")));
    r.run(CONNECTS);
    assert_eq!(r.pots(0)[1..], pots_of(&r.synth.program, 0)[1..]);
    r.agrees("after the connect");
}

/// A sound loaded during a connect is kept, where it has a value a run had just left there too.
#[test]
fn a_sound_loaded_over_a_run_during_a_connect_is_kept() {
    let mut r = Rig::new(synthetic_table(), 1);
    r.plug();
    let run = r.e.arm_restore();
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, 90)], &[]).unwrap();
    let sound = r.e.live_patch();
    r.e.write(|s| s.load_patch("Load: Same", sound));
    r.run(CONNECTS);
    r.e.finish_restore(run);
    r.run(3);
    assert_eq!(r.live(CUTOFF), 90);
    r.agrees("after the stop");
}

/// A run that began with the cable out, over an edit made with it out, has left nothing on the synth:
/// the synth's own value stands after the connect, as it does with no run.
#[test]
fn a_run_begun_with_the_cable_out_keeps_the_synths_sound() {
    let mut r = Rig::new(synthetic_table(), 1);
    let was = r.live(CUTOFF);
    r.unplug();
    r.edit(CUTOFF, was ^ 5);
    r.run(2);
    let run = r.e.arm_restore();
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, was ^ 9)], &[]).unwrap();
    r.run(2);
    r.plug();
    r.run(CONNECTS);
    r.e.finish_restore(run);
    r.run(3);
    assert_eq!(r.live(CUTOFF), was);
    r.agrees("after the stop");
}

/// A run that begins during a connect and writes just what the synth's new program stores there goes
/// back to that, not to the old sound the window still showed as it wrote.
#[test]
fn a_run_begun_during_a_connect_goes_back_to_what_the_synth_holds() {
    let mut r = Rig::new(synthetic_table(), 1);
    assert_ne!(r.live(CUTOFF), STORED);
    r.unplug();
    r.run(1);
    r.synth.image = r.synth.program.clone();
    r.plug();
    let run = r.e.arm_restore();
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, STORED)], &[]).unwrap();
    r.run(CONNECTS);
    r.e.finish_restore(run);
    r.run(3);
    assert_eq!(r.live(CUTOFF), STORED);
    r.agrees("after the stop");
}

/// An edit made during a connect to a field a run holds, and written over by the run before the
/// connect ends, is what the stop goes back to.
#[test]
fn an_edit_under_a_run_during_a_connect_is_kept() {
    let mut r = Rig::new(synthetic_table(), 1);
    r.plug();
    let run = r.e.arm_restore();
    r.run(1);
    r.edit(CUTOFF, 33);
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, 90)], &[]).unwrap();
    r.run(CONNECTS);
    r.e.finish_restore(run);
    r.run(3);
    assert_eq!(r.live(CUTOFF), 33);
    r.agrees("after the stop");
}

/// Pots someone asks for during a connect, over those a run's stop put back, are theirs where they
/// read the same too.
#[test]
fn pots_that_read_like_a_runs_are_kept_at_a_connect() {
    let mut r = Rig::new(synthetic_table(), 1);
    let run = r.e.arm_restore();
    let before = detune(&r.e, run, [600; 12]);
    r.run(3);
    r.e.finish_restore(run);
    r.run(3);
    assert_eq!(r.pots(0), before);
    // Within a step of the pots the stop put back.
    let theirs = before.map(|x| [x + 2, x - 2].into_iter().find(|&y| sysex::tenbit_to_cc(y) == sysex::tenbit_to_cc(x)).unwrap());
    r.unplug();
    r.run(1);
    r.synth.image = r.synth.program.clone();
    r.plug();
    let sent = ask_pots(&r.e, 0, theirs);
    r.run(CONNECTS);
    assert!(matches!(sent.try_recv(), Ok(Ok(_))));
    assert_eq!(r.pots(0), theirs);
    r.agrees("after the connect");
}

/// A pot a run set by its 7-bit reading goes back under a table to the 10 bits it had.
#[test]
fn a_pot_a_run_set_by_its_reading_goes_back_at_10_bits() {
    let mut r = Rig::new(synthetic_table(), 1);
    let before = r.pots(0);
    let run = r.e.arm_restore();
    r.e.write_restorable(run, &[(pot(3).0, pot(3).1, 113)], &[]).unwrap();
    r.run(10);
    assert_eq!(sysex::tenbit_to_cc(r.pots(0)[3]), 113, "the run's is on the synth");
    r.e.finish_restore(run);
    r.run(10);
    assert_eq!(r.pots(0), before);
    r.agrees("after the stop");
}

/// The same with the port opened again while the run goes, with the cable out before it or not. The
/// mode probe moves another pot of the panel and puts it back by CC, which is no one's edit.
#[test]
fn a_pot_a_run_set_by_its_reading_goes_back_after_a_connect() {
    for out in [true, false] {
        for at in 0..5 {
            let case = format!("cable out {out}, the port opened {at} ticks after the write");
            let mut r = Rig::new(synthetic_table(), 1);
            let before = r.pots(0);
            let run = r.e.arm_restore();
            r.e.write_restorable(run, &[(pot(3).0, pot(3).1, 113)], &[]).unwrap();
            r.run(at);
            if out {
                r.unplug();
                r.run(2);
            }
            r.plug();
            r.run(CONNECTS);
            r.e.finish_restore(run);
            r.run(10);
            assert_eq!(r.pots(0), before, "{case}");
            r.agrees(&case);
        }
    }
}

/// Pots someone asks for under a sweep are what its stop goes back to, also where one of them reads as
/// the sweep had just left it.
#[test]
fn pots_asked_for_where_a_sweep_left_them_are_what_its_stop_goes_back_to() {
    let mut r = Rig::new(synthetic_table(), 1);
    let run = r.e.arm_restore();
    r.e.write_restorable(run, &[(pot(3).0, pot(3).1, 60)], &[]).unwrap();
    r.run(3);
    let mut asked = r.pots(0).map(|x| x ^ 64);
    asked[3] = sysex::cc_to_10bit(60) + 1;
    assert_eq!(sysex::tenbit_to_cc(asked[3]), 60);
    let sent = ask_pots(&r.e, 0, asked);
    r.run(3);
    assert!(matches!(sent.try_recv(), Ok(Ok(_))));
    r.e.write_restorable(run, &[(pot(3).0, pot(3).1, 67)], &[]).unwrap();
    r.run(3);
    r.e.finish_restore(run);
    r.run(10);
    assert_eq!(r.pots(0), asked);
    r.agrees("after the stop");
}

/// With no copy of the synth's pots held, a hand's turn of a pot a run is moving is what the stop goes
/// back to, whether the run wrote over it again or not. A program picked on the synth took the copy,
/// and the port opened again before its reply.
#[test]
fn a_pot_turned_under_a_run_with_no_copy_held_stays_where_it_was_turned() {
    for again in [false, true] {
        let mut r = Rig::new(synthetic_table(), 1);
        let run = r.e.arm_restore();
        r.e.write_restorable(run, &[(pot(3).0, pot(3).1, 76)], &[]).unwrap();
        r.run(3);
        r.change_program(true);
        r.run(1);
        r.plug();
        assert_eq!(r.e.pots_on_synth(0), None, "no copy is held");
        r.edit(pot(3), 49);
        if again {
            r.e.write_restorable(run, &[(pot(3).0, pot(3).1, 83)], &[]).unwrap();
        }
        r.e.finish_restore(run);
        r.run(CONNECTS);
        assert_eq!(sysex::tenbit_to_cc(r.pots(0)[3]), 49, "written again {again}");
        r.agrees("after the connect");
    }
}

/// A program change that never left takes nothing of a run with it: a sweep that goes on across it and
/// the connect that drops it goes back to the pots from before the sweep, wherever its writes fell.
#[test]
fn a_sweep_across_a_change_that_never_left_goes_back_at_10_bits() {
    for writes in 0..16 {
        let case = format!("writes, as bits: before the change 1, before the connect 2, during it 4, after it 8: {writes}");
        let mut r = Rig::new(synthetic_table(), 1);
        // A sound loaded once, as after any start, with its pots off the middle of their steps.
        r.e.write(|s| s.load_patch("Load: Bells", open_image(71, "Bells").patch()));
        r.run(30);
        let off: [u16; 12] = std::array::from_fn(|k| sysex::cc_to_10bit(30 + 5 * k as u8) + 1);
        let sent = ask_pots(&r.e, 0, off);
        r.run(5);
        assert!(matches!(sent.try_recv(), Ok(Ok(_))));
        assert_eq!(r.pots(0), off);
        let run = r.e.arm_restore();
        let write = |r: &Rig, bit: u8, v: u8| {
            if writes & bit != 0 {
                r.e.write_restorable(run, &[(pot(3).0, pot(3).1, v)], &[]).unwrap();
            }
        };
        write(&r, 1, 80);
        r.run(3);
        write(&r, 1, 87);
        // A request just sent holds the change back.
        r.tx.send(Command::DumpRequest(None)).unwrap();
        r.change_program(false);
        r.w.commands(&r.e, r.clock.now());
        assert!(r.w.change_waits(), "the change has not left");
        write(&r, 2, 94);
        r.plug();
        write(&r, 4, 101);
        r.run(CONNECTS);
        write(&r, 8, 108);
        r.run(3);
        r.e.finish_restore(run);
        r.run(10);
        assert_eq!(r.pots(0)[1..], off[1..], "{case}");
        r.agrees(&case);
    }
}

/// A sound loaded while a connect's probe runs is kept whole: where it reads as the live patch did
/// before it, the synth's own value, turned there with the cable out, does not take its place.
#[test]
fn a_sound_loaded_during_a_connect_is_kept_where_it_reads_as_before() {
    for law in every_law() {
        for at in 0..2 {
            let case = format!("table {}, loaded {at} ticks into the probe", law.table());
            let mut r = Rig::new(law, 1);
            let mut sound = open_image(71, "Bells").patch();
            sound.set(CUTOFF.0, CUTOFF.1, r.live(CUTOFF));
            r.unplug();
            r.synth.image.set_cc(CUTOFF.0, CUTOFF.1, r.live(CUTOFF) ^ 40);
            r.run(1);
            r.plug();
            r.run(at);
            assert!(r.w.probe.is_some(), "{case}: the probe runs");
            r.e.write(|s| s.load_patch("Load: Bells", sound.clone()));
            r.run(CONNECTS);
            assert_eq!(r.e.live_patch().diff(&sound).collect::<Vec<_>>(), [], "{case}");
            assert_eq!(r.e.live_patch().metadata.name, sound.metadata.name, "{case}");
            r.agrees(&case);
        }
    }
}

const PEAK: (CcTarget, u8) = (CcTarget::Panel(0), panel::DLPF_PEAK);
const VOLUME: (CcTarget, u8) = (CcTarget::Mixer, mixer::CH1_VOLUME);

/// A rig with the speaker saver on and a sound it lowers once LEFT's PEAK goes up.
fn loud_rig(law: ps3300_core::pot_law::InUse) -> Rig {
    let mut r = Rig::new(law, 1);
    r.e.write(|s| {
        let on = (CcTarget::Mixer, mixer::CH1_ON, 127);
        s.set_ccs_live(&[on, (CcTarget::Panel(0), panel::RESO_INT, 100), (PEAK.0, PEAK.1, 40), (VOLUME.0, VOLUME.1, 120)]);
        assert!(s.set_speaker_saver(true).iter().all(|w| !w.contains("CH 1")));
    });
    r.run(20);
    r.agrees("the loud sound");
    r
}

/// A volume the speaker saver lowered under a run's write goes back with the run's stop.
#[test]
fn a_volume_the_saver_lowered_under_a_run_goes_back() {
    for law in every_law() {
        let mut r = loud_rig(law);
        let run = r.e.arm_restore();
        r.e.write_restorable(run, &[(PEAK.0, PEAK.1, 110)], &[]).unwrap();
        r.run(3);
        assert_eq!((r.live(VOLUME), r.live(PEAK)), (100, 110));
        r.agrees("under the run");
        r.e.finish_restore(run);
        r.run(3);
        assert_eq!((r.live(VOLUME), r.live(PEAK)), (120, 40));
        r.agrees("after the stop");
    }
}

/// The same where the run brought the saver in during a connect: the synth still has the loud volume,
/// and the saver lowers it once more as the synth's sound is taken, under the run's PEAK.
#[test]
fn a_volume_the_saver_lowered_during_a_connect_goes_back() {
    for (turned_up, began, again) in [(false, false, true), (true, false, true), (false, true, false), (false, true, true), (true, true, false)] {
        let case = format!("turned up on the synth with the cable out {turned_up}, the run moved PEAK before it {began}, and after it {again}");
        let mut r = loud_rig(synthetic_table());
        if turned_up {
            r.edit(VOLUME, 60);
            r.run(3);
        }
        let run = r.e.arm_restore();
        if began {
            r.e.write_restorable(run, &[(PEAK.0, PEAK.1, 90)], &[]).unwrap();
            r.run(3);
        }
        r.unplug();
        if turned_up {
            r.synth.image.set_cc(VOLUME.0, VOLUME.1, 120);
        }
        r.plug();
        r.e.write_restorable(run, &[(PEAK.0, PEAK.1, 110)], &[]).unwrap();
        r.run(CONNECTS);
        if again {
            r.e.write_restorable(run, &[(PEAK.0, PEAK.1, 111)], &[]).unwrap();
        }
        r.run(3);
        assert_eq!(r.live(VOLUME), 100, "{case}: under the run");
        r.agrees(&case);
        r.e.finish_restore(run);
        r.run(3);
        assert_eq!((r.live(VOLUME), r.live(PEAK)), (120, 40), "{case}");
        r.agrees(&case);
    }
}

/// A run going on over a new program does not bring the volume the saver held the old sound to: the
/// program's own, lower here, is what sounds under it and after it.
#[test]
fn a_volume_the_saver_lowered_does_not_follow_a_run_to_a_new_program() {
    for picked in [false, true] {
        let mut r = loud_rig(synthetic_table());
        r.synth.program.set_cc(VOLUME.0, VOLUME.1, 50);
        let run = r.e.arm_restore();
        r.change_program(picked);
        // Between the change and its reply, over the old sound the live patch still shows.
        r.run(1);
        assert!(r.e.program_change_pending().is_some());
        r.e.write_restorable(run, &[(PEAK.0, PEAK.1, 112)], &[]).unwrap();
        assert_eq!(r.live(VOLUME), 100);
        r.run(10);
        assert_eq!((r.live(VOLUME), r.live(PEAK)), (50, 112), "picked {picked}, under the run");
        r.e.finish_restore(run);
        r.run(3);
        assert_eq!(r.live(VOLUME), 50, "picked {picked}");
        r.agrees("after the stop");
    }
}

/// A program the person picks, on the synth or in the window, is their own sound once it is read, by
/// a connect too: the history has no tag then of a sound to go back to. The tag stays where a caller
/// asked for the program, and where one tagged the history since the pick for an edit of its own, which
/// stands on the new program. Either way one Undo leads to the sound before, with the tag it had.
#[test]
fn a_program_the_person_picks_leaves_no_sound_to_go_back_to() {
    let tag = |r: &Rig| r.e.read(|s| s.history.tag());
    for by in [ChangedBy::Synth, ChangedBy::Window, ChangedBy::Caller] {
        for (connects, edited) in [(false, false), (true, false), (false, true), (true, true)] {
            let case = format!("changed by {by:?}, read by a connect {connects}, an edit in between {edited}");
            let mut r = Rig::new(synthetic_table(), 3);
            let before = r.live(CUTOFF);
            r.e.write(|s| s.history.set_tag(7));
            match by {
                ChangedBy::Window => r.tx.send(Command::Pick(ProgramSlot::new(0, 1))).unwrap(),
                by => r.change_program(by == ChangedBy::Synth),
            }
            r.run(1);
            assert_eq!(r.synth.image.name(), r.synth.program.name(), "{case}: the synth changed");
            if connects {
                r.plug();
            }
            let peak = r.synth.program.patch().get(PEAK.0, PEAK.1) ^ 9;
            if edited {
                r.edit(PEAK, peak);
                r.e.write(|s| s.history.set_tag(7));
            }
            r.run(CONNECTS);
            assert_eq!((r.e.program_change_pending(), r.live(CUTOFF)), (None, STORED), "{case}: the new sound is read");
            assert_eq!(r.live(PEAK) == peak, edited, "{case}: the edit stands");
            r.agrees(&case);
            assert_eq!(tag(&r), if edited || by == ChangedBy::Caller { 7 } else { 0 }, "{case}");
            r.e.write(|s| s.undo()).expect("the load can be undone");
            assert_eq!((r.live(CUTOFF), tag(&r)), (before, 7), "{case}, undone");
        }
    }
}

/// One picked in the window with the cable out, or still waiting for its spacing as the port opened
/// again, never left: the synth has the sound from before it, and the tag of that sound stays.
#[test]
fn a_picked_program_that_never_left_takes_no_tag_off() {
    for out in [true, false] {
        let mut r = Rig::new(synthetic_table(), 1);
        let before = r.live(CUTOFF);
        r.e.write(|s| s.history.set_tag(7));
        if out {
            r.unplug();
        } else {
            r.tx.send(Command::DumpRequest(None)).unwrap();
        }
        r.tx.send(Command::Pick(ProgramSlot::new(0, 1))).unwrap();
        let now = r.clock.now();
        r.w.tick(&r.e, now);
        assert_eq!(r.w.change_waits(), !out);
        r.plug();
        r.run(CONNECTS);
        assert_eq!((r.live(CUTOFF), r.e.read(|s| s.history.tag())), (before, 7), "cable out {out}");
        r.agrees("after the connect");
    }
}

/// The tick a connect's probe ends in puts its pot back within the 35 CC messages a tick may send.
#[test]
fn the_probes_put_back_counts_towards_the_ticks_budget() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    r.plug();
    r.e.write(|s| s.load_patch("Load: Bells", open_image(71, "Bells").patch()));
    let mut most = 0;
    for _ in 0..CONNECTS {
        let from = r.w.sent.len();
        r.run_tick();
        most = most.max(r.w.sent[from..].iter().filter(|m| m[0] & 0xF0 == 0xB0 && m[1] < 120).count());
    }
    assert!(r.w.probe.is_none());
    assert_eq!(most, 35, "a whole sound fills its ticks, and none goes over");
    r.agrees("after the connect");
}
