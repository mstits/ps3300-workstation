//! Reproduce the two off-grid FINE values seen once after a voice replay.
use super::*;
use panel::SG_FINE;

const LEFT: CcTarget = CcTarget::Panel(0);
const CENTER: CcTarget = CcTarget::Panel(1);

fn fixture() -> (Arc<Engine>, Worker, ProgramImage) {
    fixture_with_law(ps3300_core::pot_law::InUse::CURVE)
}

fn fixture_with_law(pot_law: ps3300_core::pot_law::InUse) -> (Arc<Engine>, Worker, ProgramImage) {
    let e = Engine::start(EngineConfig { midi_enabled: false, pot_law, ..Default::default() });
    e.shutdown();
    let (_, mut w) = worker(&e, WireLayout::default());
    let mut home = ProgramImage::from_patch(&e.live_patch());
    assert!(home.set_ten_bit(LEFT, SG_FINE, 536));
    assert!(home.set_ten_bit(CENTER, SG_FINE, 560));
    assert!(home.set_ten_bit(CcTarget::Panel(2), panel::RESO_1, 517));
    w.config.fake_synth = Some(FakeSynth::with_panel_response(home.clone()));
    w.last_dump = Some(home.clone());
    e.write(|s| s.load_patch("home", home.patch()));
    for (ch, cc, v) in e.live_patch().implemented_ccs() {
        w.scheduler.take_as_sent(ch, cc, v);
    }
    (e, w, home)
}

fn flush(w: &mut Worker, e: &Engine) {
    w.scheduler.begin_span();
    w.dump_in_span = false;
    w.flush(e, Instant::now(), true);
}

fn move_fine(e: &Engine, w: &mut Worker) -> RestoreTicket {
    let t = e.arm_restore();
    e.write_restorable(t, &[(LEFT, SG_FINE, 88), (CENTER, SG_FINE, 54)], &[]).unwrap();
    flush(w, e);
    assert_eq!(w.last_dump.as_ref().unwrap().cc(LEFT, SG_FINE), Some(88));
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
    t
}

#[test]
fn policy_admission_keeps_the_ticket_through_initialization_and_the_exact_return() {
    let (e, mut w, home) = fixture();
    let first = e.try_arm_policy_restore().unwrap();
    assert!(e.try_arm_policy_restore().unwrap_err().contains("starting"));
    assert!(first.is_current(&e));
    e.write_restorable(first, &[(LEFT, SG_FINE, 88)], &[]).unwrap();
    flush(&mut w, &e);
    assert!(e.policy_return().0);
    assert!(e.try_arm_policy_restore().unwrap_err().contains("starting"), "no running status published yet");
    assert!(first.is_current(&e));
    e.finish_restore(first).unwrap();
    assert_eq!(e.try_arm_policy_restore().unwrap_err(), POLICY_RETURN_PENDING);
    assert_eq!(e.policy_return(), (true, 0));
    flush(&mut w, &e);
    assert_eq!(e.policy_return(), (false, 0));
    assert_eq!(w.last_dump, Some(home));
    let next = e.try_arm_policy_restore().unwrap();
    assert!(next.is_current(&e));
    // Explicit replacement remains available to an engine caller.
    let replacement = e.arm_restore();
    assert!(!next.is_current(&e));
    assert!(replacement.is_current(&e));
    e.finish_restore(replacement).unwrap();
}

#[test]
fn policy_admission_keeps_a_panic_outcome_and_rejects_a_stale_operation() {
    use crate::operation::Operation;
    let (e, mut w, _) = fixture();
    let op = Operation::new(e.panic_count());
    let first = move_fine(&e, &mut w);
    e.stop_and_panic();
    assert!(e.try_arm_policy_restore().unwrap_err().contains("still ending after a PANIC"));
    assert_eq!(e.finish_restore(first).unwrap().1, Some(RESTORED_ON_PANIC));
    flush(&mut w, &e);
    assert_eq!(e.policy_return(), (false, 1));
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
    let stopped = Operation::enter(Some(op), || e.try_arm_policy_restore());
    assert!(stopped.unwrap_err().contains("PANIC"));
    let fresh = e.try_arm_policy_restore().unwrap();
    assert!(fresh.is_current(&e));
    e.finish_restore(fresh).unwrap();
}

/// A matching CC can hide a changed value on every panel. Include a
/// unipolar and a bipolar boundary, and no FINE write to trigger the dump.
#[test]
fn stage_returns_the_owned_panel_and_mixer_low_bits_without_moving_fine() {
    let (e, mut w, mut home) = fixture();
    let fields = [
        (LEFT, panel::SG_PWM, 538), (CENTER, panel::AMP_MOD, 1022),
        (CcTarget::Panel(2), panel::MG2_FREQ, 618), (LEFT, panel::EM_DECAY, 536),
        (CENTER, panel::DLPF_EXPAND, 536), (CcTarget::Panel(2), panel::RESO_1, 517),
        (CcTarget::Mixer, mixer::CH1_VOLUME, 507),
    ];
    for (target, cc, value) in fields {
        assert!(home.set_ten_bit(target, cc, value));
    }
    w.config.fake_synth = Some(FakeSynth::with_panel_response(home.clone()));
    w.last_dump = Some(home.clone());
    e.write(|s| s.load_patch("off-grid", home.patch()));
    for (ch, cc, v) in home.patch().implemented_ccs() {
        w.scheduler.take_as_sent(ch, cc, v);
    }
    let t = e.arm_restore();
    e.write_restorable(t, &fields.map(|(target, cc, _)| (target, cc, 23)), &[]).unwrap();
    flush(&mut w, &e);
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
    for (target, cc, _) in fields {
        assert_eq!(w.last_dump.as_ref().unwrap().cc(target, cc), Some(23));
    }
    e.finish_restore(t).unwrap();
    for _ in 0..3 {
        flush(&mut w, &e);
    }
    let arrived = w.config.fake_synth.as_ref().unwrap().edit_buffer().unwrap();
    assert_eq!(arrived.patch(), home.patch());
    for (target, cc, value) in fields {
        assert_eq!(arrived.ten_bit(target, cc), Some(value), "{target:?} CC {cc}");
    }
    assert_eq!(arrived, home);
    assert_eq!(w.sent.iter().filter(|m| is_edit_buffer_dump(m)).count(), 1);
}

/// A knob turned on the synth on what a phrase carries costs the sound no low bits there, with the hand
/// first and with the run's own write first.
#[test]
fn a_knob_turned_under_a_phrase_goes_back_to_the_last_bit() {
    let reso = (CcTarget::Panel(2), panel::RESO_1);
    for written in [false, true] {
        let (e, mut w, home) = fixture();
        let synth = w.config.fake_synth.clone().unwrap();
        assert_ne!(home.ten_bit(reso.0, reso.1), home.cc(reso.0, reso.1).map(sysex::cc_to_10bit));
        let t = e.arm_restore();
        e.ride(t, vec![reso]);
        if written {
            e.write_restorable(t, &[(reso.0, reso.1, 23)], &[]).unwrap();
        }
        flush(&mut w, &e);
        let mut turned = synth.edit_buffer().unwrap();
        turned.set_cc(reso.0, reso.1, 90);
        synth.set_edit_buffer(turned);
        w.incoming_tx.send((w.clock.now(), vec![0xB2, reso.1, 90])).unwrap();
        w.incoming(&e);
        assert_eq!(e.live_patch().get(reso.0, reso.1), 90);
        // The worker looks between the hand and the run's next write.
        flush(&mut w, &e);
        if written {
            e.write_restorable(t, &[(reso.0, reso.1, 95)], &[]).unwrap();
            flush(&mut w, &e);
        }
        e.finish_restore(t).unwrap();
        for _ in 0..3 {
            flush(&mut w, &e);
        }
        assert_eq!(e.policy_return(), (false, 0));
        assert_eq!(synth.edit_buffer(), Some(home), "written first: {written}");
    }
}

#[test]
fn a_panel_turn_during_the_drain_vetoes_a_whole_image_over_the_hand() {
    let (e, mut w, _) = fixture();
    let t = move_fine(&e, &mut w);
    e.finish_restore(t).unwrap();
    let cc = panel::RESO_1;
    let mut edit = w.config.fake_synth.as_ref().unwrap().edit_buffer().unwrap();
    edit.set_ten_bit(LEFT, cc, 508);
    let v = edit.cc(LEFT, cc).unwrap();
    w.config.fake_synth.as_ref().unwrap().set_edit_buffer(edit);
    w.incoming_tx.send((w.clock.now(), vec![0xb0, cc, v])).unwrap();
    w.incoming(&e);
    assert_eq!(e.live_patch().get(LEFT, cc), v);
    for _ in 0..3 {
        flush(&mut w, &e);
    }
    assert_eq!(w.config.fake_synth.as_ref().unwrap().edit_buffer().unwrap().ten_bit(LEFT, cc), Some(508));
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
}

#[test]
fn return_is_one_current_dump_after_the_last_control() {
    let (e, mut w, mut home) = fixture();
    let t = move_fine(&e, &mut w);
    // CENTER reaches its starting CC during vibrato. Its low bits are still gone.
    let center = home.cc(CENTER, SG_FINE).unwrap();
    e.write_restorable(t, &[(CENTER, SG_FINE, center)], &[]).unwrap();
    flush(&mut w, &e);
    assert_ne!(w.last_dump.as_ref().unwrap().ten_bit(CENTER, SG_FINE), Some(560));
    e.finish_restore(t).unwrap();
    // A separate edit must travel with the return and remain audible.
    e.write(|s| s.set_ccs_live(&[(LEFT, panel::RESO_2, 78)]));
    home.set_cc(LEFT, panel::RESO_2, 78);
    for _ in 0..5 {
        flush(&mut w, &e);
    }
    let dumps: Vec<_> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).collect();
    assert_eq!(dumps.len(), 1);
    assert_eq!(dumps[0], (None, home.clone()));
    assert_eq!(w.config.fake_synth.as_ref().unwrap().edit_buffer(), Some(home.clone()));
    assert_eq!(w.last_dump, Some(home));
    assert!(is_edit_buffer_dump(w.sent.last().unwrap()));
}

#[test]
fn keep_the_newer_hand_edit_and_restore_only_the_other_panel() {
    let (e, mut w, mut home) = fixture();
    let t = move_fine(&e, &mut w);
    e.write(|s| s.set_ccs_live(&[(LEFT, SG_FINE, 42)]));
    e.finish_restore(t).unwrap();
    flush(&mut w, &e);
    home.set_cc(LEFT, SG_FINE, 42);
    assert_eq!(w.last_dump.as_ref().unwrap().ten_bit(CENTER, SG_FINE), Some(560));
    assert_eq!(w.last_dump, Some(home));
}

#[test]
fn never_forward_a_previous_sound_or_interrupted_return() {
    for reason in ["route", "load", "panic", "slot", "keyboard", "no image", "program", "other dump"] {
        let (e, mut w, home) = fixture();
        let t = move_fine(&e, &mut w);
        e.finish_restore(t).unwrap();
        let mut slot = None;
        match reason {
            "route" => e.retire_route(),
            "load" => {
                e.write(|s| s.load_patch("another", home.patch()));
            }
            "panic" => {
                e.panic_count.fetch_add(1, Ordering::SeqCst);
            }
            "slot" => slot = Some(e.try_lock_slot_write().unwrap()),
            "keyboard" => record_keyboard_note(&e, 0, 60, 64, true, Instant::now()),
            "no image" => w.copy_lost(),
            "program" => w.program_epoch += 1,
            "other dump" => w.dumped(ProgramImage::from_patch(&e.live_patch())),
            _ => unreachable!(),
        }
        flush(&mut w, &e);
        drop(slot);
        record_keyboard_note(&e, 0, 60, 0, false, Instant::now());
        for _ in 0..4 {
            flush(&mut w, &e);
        }
        assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)), "{reason}");
    }
}

#[test]
fn stop_inside_flush_preserves_the_earlier_snapshot_until_the_next_drain() {
    let (e, mut w, home) = fixture();
    let t = move_fine(&e, &mut w);
    w.in_flush = Some(Box::new(move |e| {
        e.finish_restore(t).unwrap();
    }));
    flush(&mut w, &e);
    w.in_flush = None;
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
    flush(&mut w, &e);
    assert_eq!(w.last_dump.as_ref().unwrap().ten_bit(LEFT, SG_FINE), Some(536));
    assert_eq!(w.last_dump, Some(home));
}

#[test]
fn a_requested_cc_resend_wins_even_at_the_starting_reading() {
    let (e, mut w, home) = fixture();
    let t = move_fine(&e, &mut w);
    e.finish_restore(t).unwrap();
    let cc = home.cc(LEFT, SG_FINE).unwrap();
    w.send_as_given(&[0xb0, SG_FINE, cc]);
    flush(&mut w, &e);
    assert_eq!(w.last_dump.as_ref().unwrap().ten_bit(LEFT, SG_FINE), Some(sysex::cc_to_10bit(cc)));
}

#[test]
fn the_policy_releases_its_last_key_before_the_return() {
    for law in [ps3300_core::pot_law::InUse::CURVE, synthetic_table()] {
        let (_, _, home) = fixture();
        let fake = FakeSynth::with_panel_response(home.clone());
        let e = Engine::start(EngineConfig {
            midi_enabled: false,
            fake_synth: Some(fake.clone()),
            pot_law: law,
            adopt_edit_buffer: true,
            ..Default::default()
        });
        e.request_current_dump();
        assert!(wait_until(|| e.image_on_synth().as_ref() == Some(&home), 1500));
        let t = e.arm_restore();
        e.write_restorable(t, &[(LEFT, SG_FINE, 88), (CENTER, SG_FINE, 54)], &[NoteEvent { panel: 2, note: 84, velocity: 44 }]).unwrap();
        assert!(wait_until(|| e.image_on_synth().is_some_and(|image| image.cc(LEFT, SG_FINE) == Some(88)), 1000));
        let moved = fake.edit_buffer().unwrap();
        assert_eq!(moved.cc(LEFT, SG_FINE), Some(88));
        assert_eq!(moved.cc(CENTER, SG_FINE), Some(54));
        e.finish_restore(t).unwrap();
        assert!(wait_until(|| e.image_on_synth().as_ref() == Some(&home), 1000));
        let sent = fake.received();
        let off = sent.iter().position(|m| m == &[0x82, 84, 0]).unwrap();
        let dump = sent.iter().rposition(|m| sysex::dump_image(m).is_some_and(|(_, i)| i == home)).unwrap();
        assert!(off < dump);
        assert_eq!(fake.edit_buffer(), Some(home));
        assert!(fake.program_writes().is_empty());
        e.shutdown();
    }
}

#[test]
fn a_queued_policy_release_and_a_full_cc_span_can_finish_first() {
    let (e, mut w, home) = fixture();
    let t = move_fine(&e, &mut w);
    command_now(&e, &mut w, Command::PolicyNotes(vec![[0x92, 84, 44]], None));
    e.finish_restore(t).unwrap();
    w.scheduler.set_budget(1);
    flush(&mut w, &e);
    flush(&mut w, &e);
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
    command_now(&e, &mut w, Command::PolicyNotes(vec![[0x82, 84, 0]], None));
    flush(&mut w, &e);
    assert_eq!(w.last_dump.as_ref().unwrap().ten_bit(LEFT, SG_FINE), Some(536));
    assert_eq!(w.last_dump, Some(home));
    assert!(is_edit_buffer_dump(w.sent.last().unwrap()));
}

#[test]
fn refuse_a_return_when_the_other_controls_are_unsafe() {
    let (e, mut w, _) = fixture();
    let t = move_fine(&e, &mut w);
    e.finish_restore(t).unwrap();
    e.write(|s| {
        s.live_patch.set(LEFT, panel::DLPF_PEAK, 120);
        s.live_patch.set(LEFT, panel::RESO_INT, 120);
        s.live_patch.set(CcTarget::Mixer, mixer::CH_ON[0], 127);
        s.live_patch.set(CcTarget::Mixer, mixer::CH_VOLUME[0], 127);
    });
    flush(&mut w, &e);
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
}

#[test]
fn discard_a_return_between_drains_on_a_new_route_or_a_new_run() {
    for new_run in [false, true] {
        let (e, mut w, _) = fixture();
        let t = move_fine(&e, &mut w);
        e.finish_restore(t).unwrap();
        w.scheduler.set_budget(1);
        flush(&mut w, &e);
        assert!(w.scheduler.pending() > 0);
        if new_run {
            let t = e.arm_restore();
            e.finish_restore(t).unwrap();
        } else {
            e.retire_route();
        }
        for _ in 0..4 {
            flush(&mut w, &e);
        }
        assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
    }
}

#[test]
fn takeover_retires_the_return_before_status_or_the_next_worker_command() {
    for why in [RESTORED_ON_PANIC, RESTORED_ON_TRAJECTORY, RESTORED_ON_PLAYBACK] {
        for finished in [false, true] {
            let (e, mut w, _) = fixture();
            let t = move_fine(&e, &mut w);
            if finished {
                e.finish_restore(t).unwrap();
            }
            e.apply_restore(why, None);
            if !finished {
                assert_eq!(e.finish_restore(t).unwrap().1, Some(why));
            }
            flush(&mut w, &e);
            assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)), "{why} after finish = {finished}");
        }
    }
}

#[test]
fn pending_note_traffic_on_connect_prevents_a_return() {
    let (e, mut w, _) = fixture();
    let t = move_fine(&e, &mut w);
    e.finish_restore(t).unwrap();
    w.notes_released.push_back(vec![0x82, 84, 0]);
    flush(&mut w, &e);
    w.notes_released.clear();
    flush(&mut w, &e);
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
}

#[test]
fn an_expired_measure_audition_is_history_when_the_policy_returns() {
    let (e, mut w, home) = fixture();
    // Measure strikes a timed note. Its release retires the worker's
    // deadline, but the most recent audition stays in EngineStatus.
    let at = Instant::now();
    e.update_status(|s| s.audition = Some(AuditionStatus { notes: vec![60], panel: None, started_ms: 1, until_ms: 621 }));
    w.strike_audition(60, 100, None, at, false);
    w.auditions(at);
    assert!(w.audition_offs.is_empty());
    assert!(e.status().audition.is_some());
    let t = move_fine(&e, &mut w);
    e.finish_restore(t).unwrap();
    flush(&mut w, &e);
    assert_eq!(w.sent.iter().filter(|m| is_edit_buffer_dump(m)).count(), 1);
    assert_eq!(w.last_dump, Some(home));
}

#[test]
fn a_new_audition_or_a_late_note_off_still_prevents_the_return() {
    for queued in [false, true] {
        let (e, mut w, _) = fixture();
        let t = move_fine(&e, &mut w);
        e.finish_restore(t).unwrap();
        let until_ms = if queued { u64::MAX } else { 621 };
        e.update_status(|s| s.audition = Some(AuditionStatus { notes: vec![60], panel: None, started_ms: 1, until_ms }));
        let at = Instant::now();
        if !queued {
            // The reported end can precede the worker's actual release.
            w.strike_audition(60, 100, None, at, false);
        }
        flush(&mut w, &e);
        e.update_status(|s| s.audition = None);
        w.auditions(at);
        flush(&mut w, &e);
        assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)), "queued = {queued}");
    }
}

#[test]
fn playback_admitted_before_its_worker_command_takes_priority() {
    let (e, mut w, _) = fixture();
    let t = move_fine(&e, &mut w);
    e.finish_restore(t).unwrap();
    e.update_status(|s| {
        s.midi_playback = Some(TrajectoryProgress { name: "song".into(), progress: 0.0, elapsed_ms: 0, duration_ms: 5000, started_ms: 1 });
    });
    flush(&mut w, &e);
    e.update_status(|s| s.midi_playback = None);
    flush(&mut w, &e);
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
}

#[test]
fn an_unreleased_policy_key_expires_the_return() {
    let (e, mut w, _) = fixture();
    let t = move_fine(&e, &mut w);
    command_now(&e, &mut w, Command::PolicyNotes(vec![[0x92, 84, 44]], None));
    e.finish_restore(t).unwrap();
    for _ in 0..11 {
        flush(&mut w, &e);
    }
    command_now(&e, &mut w, Command::PolicyNotes(vec![[0x82, 84, 0]], None));
    flush(&mut w, &e);
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
}

#[test]
fn refused_return_neither_updates_the_copy_nor_retries() {
    let (e, mut w, home) = fixture();
    let t = move_fine(&e, &mut w);
    e.finish_restore(t).unwrap();
    // Accept both CCs and refuse just the 41h.
    w.port_takes = Some(2);
    flush(&mut w, &e);
    w.port_takes = None;
    flush(&mut w, &e);
    assert_eq!(w.sent.iter().filter(|m| is_edit_buffer_dump(m)).count(), 1);
    let reached = w.config.fake_synth.as_ref().unwrap().edit_buffer().unwrap();
    assert_ne!(reached, home);
    assert_eq!(w.last_dump, Some(reached));
}

#[test]
fn out_of_range_panel_cannot_index_the_saved_values() {
    let (e, mut w, _) = fixture();
    let t = move_fine(&e, &mut w);
    e.write_restorable(t, &[(CcTarget::Panel(3), SG_FINE, 50)], &[]).unwrap();
    flush(&mut w, &e);
    e.finish_restore(t).unwrap();
}

/// The movement Bright air. Initial raw CCs and the final controller
/// values in the restore report, in panel::ALL and mixer::ALL order.
/// Only FINE is known here below CC resolution. This checks the restore
/// load at stop, not the timing or sound of the preceding performance.
#[test]
fn a_recorded_bright_air_take_restores_after_all_three_panels_and_mixer_drain() {
    replay_drain(Drain::Quiet);
}

#[test]
fn hand_volume_during_the_restore_drain_survives_the_fine_return() {
    replay_drain(Drain::Turn(&[8]));
}

#[test]
fn later_steps_of_a_turn_still_count_after_the_first_vetoes_the_dump() {
    replay_drain(Drain::Turn(&[15, 12, 8]));
}

#[test]
fn volume_echoes_and_replaced_turns_do_not_cancel_the_return() {
    replay_drain(Drain::Echoes);
    replay_drain(Drain::Replaced);
}

#[test]
fn the_time_guard_still_applies_without_a_current_return() {
    for retired in [false, true] {
        let (e, mut w, home) = fixture();
        if retired {
            let t = move_fine(&e, &mut w);
            e.finish_restore(t).unwrap();
            e.retire_route();
        }
        let cc = mixer::CH1_VOLUME;
        let own = home.cc(CcTarget::Mixer, cc).unwrap();
        let at = w.clock.now();
        w.scheduler.mark_sent(0, cc, own, at);
        w.incoming_tx.send((at + Duration::from_millis(5), vec![0xb0, cc, own ^ 64])).unwrap();
        w.incoming(&e);
        assert_eq!(e.live_patch().get(CcTarget::Mixer, cc), own);
        assert_eq!(w.scheduler.volumes_held()[0], Some(own));
    }
}

enum Drain {
    Quiet,
    Turn(&'static [u8]),
    Echoes,
    Replaced,
}

fn replay_drain(input: Drain) {
    let start = [
        [
            0, 67, 67, 77, 85, 0, 127, 45, 65, 82, 116, 67, 50, 127, 0, 0, 0, 62, 68, 60, 66, 105, 67, 72, 0, 127, 81, 127, 51, 84, 73, 66,
            59, 62, 56, 64, 60, 58, 61, 66, 61, 61, 63,
        ],
        [
            0, 62, 70, 69, 85, 0, 127, 47, 70, 77, 84, 66, 49, 127, 0, 17, 66, 61, 76, 33, 62, 60, 0, 0, 0, 127, 127, 127, 51, 81, 60, 64,
            60, 61, 60, 62, 69, 62, 64, 60, 64, 58, 61,
        ],
        [
            51, 52, 67, 70, 0, 0, 127, 49, 64, 118, 91, 65, 63, 127, 0, 1, 43, 61, 53, 56, 67, 36, 52, 63, 60, 127, 127, 127, 51, 75, 77,
            62, 62, 58, 62, 61, 65, 62, 59, 55, 59, 58, 62,
        ],
    ];
    let end = [
        [
            25, 67, 68, 64, 42, 0, 0, 45, 65, 29, 0, 64, 0, 0, 0, 0, 0, 127, 127, 13, 66, 94, 41, 34, 38, 0, 81, 0, 51, 84, 73, 66, 59, 62,
            56, 64, 60, 58, 61, 66, 61, 61, 63,
        ],
        [
            25, 62, 68, 64, 42, 0, 0, 0, 70, 67, 0, 64, 0, 0, 0, 17, 0, 127, 127, 13, 62, 117, 80, 81, 82, 0, 127, 0, 102, 127, 60, 64, 60,
            61, 60, 62, 69, 62, 64, 60, 64, 58, 61,
        ],
        [
            25, 52, 67, 118, 127, 0, 127, 9, 64, 127, 0, 64, 0, 0, 0, 1, 0, 127, 127, 13, 67, 94, 103, 101, 97, 0, 127, 0, 102, 127, 77,
            62, 62, 58, 62, 61, 65, 62, 59, 55, 59, 58, 62,
        ],
    ];
    let (e, mut w, _) = fixture();
    let mut patch = e.live_patch();
    let mut changes = Vec::new();
    let mut field = |target, cc, before, after| {
        patch.set(target, cc, before);
        if before != after {
            changes.push((target, cc, after));
        }
    };
    for p in 0..3 {
        for (i, cc) in panel::ALL.into_iter().enumerate() {
            field(CcTarget::Panel(p as u8), cc, start[p][i], end[p][i]);
        }
    }
    for (i, cc) in mixer::ALL.into_iter().enumerate() {
        field(CcTarget::Mixer, cc, [0, 0, 127, 127, 127, 64, 63, 65, 3, 54, 42, 43][i], [0, 0, 127, 127, 127, 0, 0, 0, 3, 54, 42, 43][i]);
    }
    assert_eq!(changes.len(), 66);
    let mut home = ProgramImage::from_patch(&patch);
    for (p, x) in [536, 560, 536].into_iter().enumerate() {
        assert!(home.set_ten_bit(CcTarget::Panel(p as u8), SG_FINE, x));
    }
    assert!(patch.diff(&home.patch()).next().is_none());
    let fake = FakeSynth::with_panel_response(home.clone());
    w.config.fake_synth = Some(fake.clone());
    w.last_dump = Some(home.clone());
    w.clock = Box::new(TestClock(Arc::new(Mutex::new(Instant::now()))));
    e.write(|s| s.load_patch("F07 start", patch.clone()));
    for (ch, cc, v) in patch.implemented_ccs() {
        w.scheduler.take_as_sent(ch, cc, v);
    }
    let t = e.arm_restore();
    assert!(e.write_restorable(t, &changes, &[]).unwrap().is_empty());
    for _ in 0..3 {
        flush(&mut w, &e);
    }
    let at_stop = fake.edit_buffer().unwrap().patch();
    for (target, cc, value) in changes {
        assert_eq!(at_stop.get(target, cc), value, "{target:?} CC {cc}");
    }
    e.finish_restore(t).unwrap();
    flush(&mut w, &e);
    assert!(w.scheduler.pending() > 0);
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
    let volume = mixer::CH1_VOLUME;
    assert_eq!(fake.edit_buffer().unwrap().cc(CcTarget::Mixer, volume), Some(64));
    let sent = w.sent.len();
    let values: &[u8] = match input {
        Drain::Quiet => &[],
        Drain::Turn(steps) => steps,
        // Both the run's last level and the restore can echo within one step.
        Drain::Echoes => &[0, 1, 63, 64, 65],
        Drain::Replaced => &[8],
    };
    for &value in values {
        w.clock.sleep_until(w.clock.now() + Duration::from_millis(5));
        let at = w.clock.now();
        assert!(!w.scheduler.accept_incoming(0, volume, at));
        if matches!(input, Drain::Turn(_)) {
            let mut edit = fake.edit_buffer().unwrap();
            // A hand turn need not land on a CC's exact 10-bit value.
            assert!(edit.set_ten_bit(CcTarget::Mixer, volume, sysex::cc_to_10bit(value) + 1));
            assert_eq!(edit.cc(CcTarget::Mixer, volume), Some(value));
            fake.set_edit_buffer(edit);
        } else if matches!(input, Drain::Replaced) {
            w.last_program_change = Some(at + Duration::from_millis(1));
        }
        w.incoming_tx.send((at, vec![0xb0, volume, value])).unwrap();
        w.incoming(&e);
        if matches!(input, Drain::Turn(_)) {
            assert_eq!(e.live_patch().get(CcTarget::Mixer, volume), value);
        }
    }
    if matches!(input, Drain::Echoes) {
        // Panel controls still use the ordinary guard during the drain.
        let at = w.clock.now();
        assert!(!w.scheduler.accept_incoming(0, panel::DLPF_CUTOFF, at));
        w.incoming_tx.send((at, vec![0xb0, panel::DLPF_CUTOFF, 29])).unwrap();
        w.incoming(&e);
    }
    for _ in 0..3 {
        flush(&mut w, &e);
    }
    let arrived = fake.edit_buffer().unwrap();
    assert_eq!(w.scheduler.pending(), 0);
    assert!(w.fine_return.is_none());
    if matches!(input, Drain::Turn(_)) {
        assert_eq!(arrived.cc(CcTarget::Mixer, volume), Some(8));
        assert_eq!(arrived.ten_bit(CcTarget::Mixer, volume), Some(sysex::cc_to_10bit(8) + 1));
        patch.set(CcTarget::Mixer, volume, 8);
        assert!(patch.diff(&arrived.patch()).next().is_none());
        assert_eq!(e.live_patch().get(CcTarget::Mixer, volume), 8);
        assert_eq!(w.scheduler.volumes_held()[0], Some(8));
        assert_eq!(w.last_dump.as_ref().unwrap().cc(CcTarget::Mixer, volume), Some(8));
        assert!(!w.sent[sent..].iter().any(|m| m.starts_with(&[0xb0, volume])));
        assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
        assert!(fake.program_writes().is_empty());
        return;
    }
    assert!(patch.diff(&arrived.patch()).next().is_none());
    assert_eq!(arrived.ten_bit(LEFT, SG_FINE), Some(536));
    assert_eq!(arrived.ten_bit(CENTER, SG_FINE), Some(560));
    assert_eq!(arrived, home);
    assert_eq!(w.sent.iter().filter(|m| is_edit_buffer_dump(m)).count(), 1);
    assert!(fake.program_writes().is_empty());
}

#[test]
fn an_ordinary_cc_aligned_start_needs_no_dump() {
    let (e, mut w, mut home) = fixture();
    for target in [LEFT, CENTER] {
        home.set_cc(target, SG_FINE, 64);
    }
    e.write(|s| s.load_patch("on the grid", home.patch()));
    w.last_dump = Some(home.clone());
    let t = move_fine(&e, &mut w);
    e.finish_restore(t);
    flush(&mut w, &e);
    assert_eq!(w.last_dump, Some(home));
    assert!(!w.sent.iter().any(|m| is_edit_buffer_dump(m)));
}

/// Sing's setup can land in the same flush as its table tuning, or a tick
/// earlier. Both its detune and the tuning restore send a 41h of their own.
#[test]
fn sing_keeps_panel_and_mixer_low_bits_through_its_own_tuning_dumps() {
    for separate in [false, true] {
        let (e, mut w, mut home) = fixture_with_law(shipped_table());
        assert!(home.set_ten_bit(CcTarget::Mixer, mixer::CH2_VOLUME, 725));
        let at = Instant::now();
        e.write(|s| s.load_patch("Sing start", home.patch()));
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &home), patch: home.patch(), received_at: at, received_ms: 0 });
        let fake = FakeSynth::with_panel_response(home.clone());
        w.config.fake_synth = Some(fake.clone());
        w.last_dump = Some(home.clone());
        for (ch, cc, v) in home.patch().implemented_ccs() {
            w.scheduler.take_as_sent(ch, cc, v);
        }
        w.send_tick(&e, at);
        let t = e.arm_restore();
        e.write_restorable(t, &[(LEFT, SG_FINE, 88), (CENTER, SG_FINE, 54)], &[]).unwrap();
        if separate {
            w.send_tick(&e, at_tick(at, 1));
        }
        let pots = [455; 12];
        assert_eq!(detune(&e, t, pots), left_pots(&home));
        w.send_tick(&e, at_tick(at, 2));
        assert_eq!(left_pots(&fake.edit_buffer().unwrap()), pots);
        assert_eq!(fake.edit_buffer().unwrap().cc(LEFT, SG_FINE), Some(88));
        e.write_restorable(t, &[(CcTarget::Mixer, mixer::CH2_VOLUME, 27)], &[]).unwrap();
        w.send_tick(&e, at_tick(at, 3));
        assert_eq!(fake.edit_buffer().unwrap().cc(CcTarget::Mixer, mixer::CH2_VOLUME), Some(27));
        e.finish_restore(t).unwrap();
        for k in 4..10 {
            w.dump_in_span = false;
            w.send_tick(&e, at_tick(at, k));
        }
        assert_eq!(e.policy_return(), (false, 0));
        let after = fake.edit_buffer().unwrap();
        assert_eq!(left_pots(&after), left_pots(&home));
        assert_eq!(after.patch(), home.patch());
        assert_eq!(after.ten_bit(LEFT, SG_FINE), Some(536), "separate = {separate}");
        assert_eq!(after.ten_bit(CcTarget::Mixer, mixer::CH2_VOLUME), Some(725));
        assert_eq!(after, home);
        assert_eq!(e.image_on_synth(), Some(home));
        assert!(fake.program_writes().is_empty());
    }
}

/// A TEMPERAMENT pot the player moved follows them in a dump of the whole sound. One that leaves after a
/// run's first writes puts them where the synth held values between two MIDI steps, and those are lost.
/// The return then counts as left out, at whichever tick the run began, and only a return that brought
/// them back does not. Seen failing with a dump looked at only for the run's own pots: a run that began
/// in the tick of the dump counted nothing, and FINE read 540 for 536.
#[test]
fn a_run_that_begins_as_a_moved_pot_follows_counts_what_it_lost() {
    let pot = (CcTarget::Panel(2), panel::TEMPERAMENT[1]);
    let ends = [0u64, 1, 2, 3, 4, 5, 6].map(|gap| {
        let (e, mut w, home) = fixture_with_law(shipped_table());
        let at = Instant::now();
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &home), patch: home.patch(), received_at: at, received_ms: 0 });
        let mut ticks = 0..;
        let mut wait = |w: &mut Worker, n: u64| {
            for k in ticks.by_ref().take(n as usize) {
                w.dump_in_span = false;
                w.send_tick(&e, at_tick(at, k));
            }
        };
        // The first move leaves at once, and the second one waits for its turn.
        for v in [70, 75] {
            wait(&mut w, 1);
            e.write(|s| s.set_cc_live(pot.0, pot.1, v));
        }
        wait(&mut w, gap);
        let t = e.arm_restore();
        e.write_restorable(t, &[(LEFT, SG_FINE, 88)], &[]).unwrap();
        wait(&mut w, 10);
        e.finish_restore(t).unwrap();
        wait(&mut w, 10);
        let after = w.config.fake_synth.as_ref().unwrap().edit_buffer().unwrap();
        assert_eq!((after.cc(pot.0, pot.1), after.cc(LEFT, SG_FINE)), (Some(75), home.cc(LEFT, SG_FINE)), "began {gap} ticks after");
        (e.policy_return(), after.ten_bit(LEFT, SG_FINE).unwrap())
    });
    let (lost, back) = (((false, 1), 540), ((false, 0), 536));
    assert!(ends.iter().all(|end| [lost, back].contains(end)) && ends.contains(&lost) && ends.contains(&back), "{ends:?}");
}

/// The tuning return is still an ordinary dump if a second caller's
/// request shares it. Even a new ten-bit tuning at the same CC wins.
#[test]
fn a_mixed_tuning_dump_still_retires_the_policy_return() {
    let (e, mut w, home) = fixture_with_law(shipped_table());
    let at = Instant::now();
    e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &home), patch: home.patch(), received_at: at, received_ms: 0 });
    w.send_tick(&e, at);
    let t = move_fine(&e, &mut w);
    detune(&e, t, [455; 12]);
    w.send_tick(&e, at_tick(at, 1));
    e.finish_restore(t).unwrap();
    assert_eq!(e.policy_return(), (true, 0));
    let cc = panel::TEMPERAMENT[0];
    let right = CcTarget::Panel(2);
    let x = home.ten_bit(right, cc).unwrap() + 1;
    assert_eq!(Some(sysex::tenbit_to_cc(x)), home.cc(right, cc));
    let sent = ask_pots(&e, 2, [x; 12]);
    for k in 2..8 {
        w.dump_in_span = false;
        w.send_tick(&e, at_tick(at, k));
    }
    assert!(sent.try_recv().unwrap().is_ok());
    assert_eq!(e.policy_return(), (false, 1));
    let after = w.config.fake_synth.as_ref().unwrap().edit_buffer().unwrap();
    assert_eq!(after.ten_bit(right, cc), Some(x));
    assert_eq!(left_pots(&after), left_pots(&home));
    assert_eq!(w.sent.iter().filter(|m| is_edit_buffer_dump(m)).count(), 2);
}
