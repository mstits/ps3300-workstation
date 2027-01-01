use super::*;
use ps3300_core::codec::cc_to_ten_bit;

fn rig() -> (Arc<Engine>, Sender<Command>, Worker, ProgramImage) {
    let e = offline();
    e.shutdown();
    let (tx, mut w) = worker(&e, WireLayout::default());
    let home = ProgramImage::from_patch(&e.live_patch());
    for (ch, cc, value) in e.live_patch().implemented_ccs() {
        w.scheduler.take_as_sent(ch, cc, value);
    }
    w.last_dump = Some(home.clone());
    w.send_tick(&e, Instant::now());
    w.sent.clear();
    e.write(|s| s.note_swoop = ps3300_core::factory::rave_swoop().note_swoop);
    (e, tx, w, home)
}

#[test]
fn same_display_different_precision_after_enqueue_blocks_all_three_panels() {
    for panel in 0..3 {
        let (e, tx, mut w, mut image) = rig();
        let target = CcTarget::Panel(panel);
        let now = Instant::now();
        let editor = e.live_patch();
        tx.send(swoop_strike(&e, Some(0), 81, 200)).unwrap();
        let cc = editor.get(target, SG_COARSE);
        assert!(image.set_ten_bit(target, SG_COARSE, cc_to_ten_bit(cc) + 1));
        assert_eq!(image.cc(target, SG_COARSE), Some(cc));
        w.last_dump = Some(image.clone());
        w.commands(&e, now);
        w.send_tick(&e, now);
        assert!(w.sent.is_empty(), "panel {panel} saw {:?}", w.sent);
        assert!(w.swoop.is_none() && w.deferred_notes.is_empty() && w.audition_offs.is_empty());
        assert_eq!(e.rejected_starts(), 1);
        assert_eq!(e.live_patch(), editor);
        assert_eq!(e.image_on_synth(), Some(image));
    }
}

#[test]
fn queued_glide_cannot_follow_a_changed_hand_program_setting_or_destination() {
    for change in ["hand", "image", "lost", "setting", "mode", "port", "global", "panic", "program"] {
        let (e, tx, mut w, mut home) = rig();
        let now = Instant::now();
        let pending = swoop_strike(&e, Some(0), 81, 200);
        match change {
            "hand" => e.write(|s| { s.set_cc_live(CcTarget::Panel(1), SG_COARSE, 50); }),
            "image" => {
                home.set_cc(CcTarget::Panel(1), SG_COARSE, 50);
                w.last_dump = Some(home);
            }
            "lost" => w.copy_lost(),
            "setting" => e.write(|s| s.note_swoop = None),
            "mode" => w.set_multi_channel(&e, false),
            "port" => tx.send(Command::SelectPort(Some("other".into()))).unwrap(),
            "global" => tx.send(Command::SetGlobalChannel(8)).unwrap(),
            "panic" => { e.panic_count.fetch_add(1, Ordering::SeqCst); tx.send(Command::Panic(None)).unwrap(); }
            "program" => w.read_after_program_change(&e, ProgramSlot { bank: 0, program: 3 }, now, ChangedBy::Synth),
            _ => unreachable!(),
        }
        w.commands(&e, now);
        w.sent.clear();
        let editor = e.live_patch();
        let image = w.last_dump.clone();
        tx.send(pending).unwrap();
        w.commands(&e, now);
        assert!(w.sent.is_empty() && w.swoop.is_none() && w.deferred_notes.is_empty() && w.audition_offs.is_empty(), "{change}");
        assert_eq!(e.live_patch(), editor, "{change}");
        assert_eq!(w.last_dump, image, "{change}");
        assert_eq!(e.rejected_starts(), 1, "{change}");
    }
}

#[test]
fn finer_takeover_during_a_glide_survives_the_return_and_panic() {
    for panic in [false, true] {
        let (e, tx, mut w, mut home) = rig();
        let now = Instant::now();
        tx.send(swoop_strike(&e, Some(0), 81, 200)).unwrap();
        w.commands(&e, now);
        w.send_tick(&e, now);
        let target = CcTarget::Panel(1);
        let live = e.live_patch().get(target, SG_COARSE);
        assert_ne!(home.cc(target, SG_COARSE), Some(live));
        let precise = cc_to_ten_bit(live) - 1;
        assert!(w.last_dump.as_mut().unwrap().set_ten_bit(target, SG_COARSE, precise));
        assert_eq!(w.last_dump.as_ref().unwrap().cc(target, SG_COARSE), Some(live));
        home.set_ten_bit(target, SG_COARSE, precise);
        let later = now + Duration::from_secs(2);
        if panic {
            tx.send(Command::Panic(None)).unwrap();
            w.commands(&e, later);
        } else {
            w.auditions(later);
            w.swoop_tick(&e, later);
        }
        w.send_tick(&e, later);
        assert_eq!(e.live_patch().get(target, SG_COARSE), live);
        assert_eq!(e.image_on_synth(), Some(home));
        assert_eq!(w.sent.iter().filter(|m| is_note_message(m)).cloned().collect::<Vec<_>>(), [vec![0x90, 60, 81], vec![0x80, 60, 0]]);
    }
}

#[test]
fn after_admission_a_second_edit_before_the_first_flush_cannot_be_rounded_or_start_a_key() {
    for change in ["image", "hand", "panic"] {
        let (e, tx, mut w, mut expected) = rig();
        let now = Instant::now();
        let target = CcTarget::Panel(2);
        tx.send(swoop_strike(&e, Some(0), 81, 200)).unwrap();
        w.commands(&e, now);
        assert!(w.sent.is_empty() && !w.deferred_notes.is_empty());
        match change {
            "image" => {
                expected.set_ten_bit(target, SG_COARSE, 517);
                w.last_dump = Some(expected.clone());
            }
            "hand" => {
                e.write(|s| { s.set_cc_live(target, SG_COARSE, 50); });
                expected.set_cc(target, SG_COARSE, 50);
            }
            "panic" => { e.panic_count.fetch_add(1, Ordering::SeqCst); }
            _ => unreachable!(),
        }
        w.swoop_tick(&e, now);
        w.send_tick(&e, now);
        let end = now + Duration::from_secs(2);
        w.auditions(end);
        w.swoop_tick(&e, end);
        w.send_tick(&e, end);
        assert!(w.sent.iter().all(|m| change == "hand" && m == &[0xb2, SG_COARSE, 50]), "{change} saw {:?}", w.sent);
        assert_eq!(e.image_on_synth(), Some(expected.clone()));
        assert_eq!(expected.cc(target, SG_COARSE), Some(e.live_patch().get(target, SG_COARSE)));
        assert!(w.swoop.is_none() && w.deferred_notes.is_empty() && w.audition_offs.is_empty());
    }
}

#[test]
fn switching_route_or_mode_finishes_a_sounding_glide_on_its_original_layout() {
    for change in ["mode", "global", "port"] {
        let (e, tx, mut w, home) = rig();
        let now = Instant::now();
        tx.send(swoop_strike(&e, Some(1), 81, 200)).unwrap();
        w.commands(&e, now);
        w.send_tick(&e, now);
        match change {
            "mode" => w.set_multi_channel(&e, false),
            "global" => w.set_global_channel(&e, 8),
            "port" => {
                tx.send(Command::SelectPort(Some("other".into()))).unwrap();
                w.commands(&e, now);
            }
            _ => unreachable!(),
        }
        assert!(w.swoop.is_none() && w.audition_offs.is_empty(), "{change}");
        assert_eq!(w.last_dump, Some(home), "{change}");
        assert_eq!(w.sent.iter().filter(|m| is_note_message(m)).cloned().collect::<Vec<_>>(), [vec![0x91, 60, 81], vec![0x81, 60, 0]]);
        w.sent.clear();
        let end = now + Duration::from_secs(2);
        w.swoop_tick(&e, end);
        w.send_tick(&e, end);
        assert!(w.sent.is_empty(), "{change} sent {:?} to the next layout", w.sent);
    }
}

#[test]
fn a_cancelled_operation_cannot_start_a_deferred_attack_before_or_during_flush() {
    for change in ["revoke", "revoke within flush", "panic within flush", "disconnect within flush"] {
        let (e, tx, mut w, home) = rig();
        let op = crate::operation::Operation::new(e.panic_count());
        op.bind_route(e.route_generation());
        let strike = swoop_strike(&e, Some(2), 81, 200);
        tx.send(Command::Guarded(op.clone(), e.panic_count(), Box::new(strike))).unwrap();
        let now = Instant::now();
        w.commands(&e, now);
        assert!(!w.deferred_notes.is_empty());
        if change == "revoke" {
            op.revoke();
        } else {
            w.in_flush = Some(Box::new(move |e| match change {
                "revoke within flush" => op.revoke(),
                "panic within flush" => { e.panic_count.fetch_add(1, Ordering::SeqCst); }
                "disconnect within flush" => e.retire_route(),
                _ => unreachable!(),
            }));
        }
        w.send_tick(&e, now);
        w.in_flush = None;
        assert!(!w.sent.iter().any(|m| is_note_message(m)), "{change} saw {:?}", w.sent);
        if change == "revoke" {
            assert!(w.sent.is_empty());
        }
        assert!(w.audition_offs.is_empty() && w.deferred_notes.is_empty() && w.swoop.is_none());
        if change != "disconnect within flush" {
            w.send_tick(&e, now + TICK);
            assert_eq!(e.image_on_synth(), Some(home));
        }
    }
}

#[test]
fn a_players_touch_without_a_visible_change_owns_that_control() {
    for during in [false, true] {
        let (e, tx, mut w, mut home) = rig();
        let target = CcTarget::Panel(1);
        let now = Instant::now();
        tx.send(swoop_strike(&e, Some(0), 81, 200)).unwrap();
        w.commands(&e, now);
        if during {
            w.send_tick(&e, now);
            home.set_cc(target, SG_COARSE, e.live_patch().get(target, SG_COARSE));
        }
        e.write(|s| s.hands.touched(target, SG_COARSE, Instant::now()));
        w.send_tick(&e, now + TICK);
        let end = now + Duration::from_secs(2);
        w.auditions(end);
        w.swoop_tick(&e, end);
        w.send_tick(&e, end);
        if !during {
            assert!(w.sent.is_empty(), "{:?}", w.sent);
        }
        assert_eq!(e.image_on_synth(), Some(home));
    }
}

#[test]
fn a_loaded_patch_owns_even_the_same_coarse_position_as_the_glide() {
    let (e, tx, mut w, home) = rig();
    let now = Instant::now();
    tx.send(swoop_strike(&e, Some(1), 81, 200)).unwrap();
    w.commands(&e, now);
    w.send_tick(&e, now);
    let peak = w.last_dump.clone().unwrap();
    assert_ne!(peak, home);
    let next = e.live_patch();
    e.write(|s| s.load_patch("Another sound", next));
    let later = now + Duration::from_secs(2);
    w.auditions(later);
    w.swoop_tick(&e, later);
    w.send_tick(&e, later);
    for p in 0..3 {
        let target = CcTarget::Panel(p);
        assert_eq!(w.last_dump.as_ref().unwrap().ten_bit(target, SG_COARSE), peak.ten_bit(target, SG_COARSE));
    }
    assert!(w.swoop.is_none());
}

#[test]
fn a_glide_cannot_strike_when_the_first_coarse_changes_missed_the_flush() {
    let (e, tx, mut w, home) = rig();
    let now = Instant::now();
    tx.send(swoop_strike(&e, Some(1), 81, 200)).unwrap();
    w.commands(&e, now);
    w.scheduler.spend(100);
    w.send_step(&e, now, false);
    w.send_tick(&e, now + TICK);
    assert!(w.sent.is_empty(), "a deferred start needs its pitch first: {:?}", w.sent);
    assert_eq!(e.image_on_synth(), Some(home));
    assert!(w.swoop.is_none() && w.audition_offs.is_empty());
}

#[test]
fn a_connected_synth_without_a_dump_can_still_play_without_a_glide() {
    let fake = FakeSynth::new();
    let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    e.write(|s| s.note_swoop = ps3300_core::factory::rave_swoop().note_swoop);
    let why = e.try_audition_on(&[60], 81, 200, None).unwrap_err();
    assert!(why.contains("COARSE") && why.contains("0 semitones"), "{why}");
    assert!(e.status().audition.is_none());
    e.write(|s| s.note_swoop = None);
    e.try_audition_on(&[62], 97, 200, Some(0)).unwrap();
    assert!(wait_until(|| fake.received().contains(&vec![0x80, 62, 0]), 2000));
    assert!(e.shutdown());
    let notes = fake.received().into_iter().filter(|m| is_note_message(m)).collect::<Vec<_>>();
    assert_eq!(notes, [vec![0x90, 62, 97], vec![0x80, 62, 0]]);
}
