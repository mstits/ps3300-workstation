//! The mixer a run plays under: where the person set it, against the levels the run writes, on the
//! wire and on every way out of the run.

use super::*;
use ps3300_core::cc::mixer::{CH_ON, CH_VOLUME, CH1_VOLUME, CH2_ON, CH2_VOLUME, CH3_VOLUME};
use ps3300_core::run_mixer::level_under;

const M: CcTarget = CcTarget::Mixer;

/// A rig whose sound has every channel on at `own`.
fn rig(own: u8) -> Rig {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    let mut sound = r.e.live_patch();
    CH_VOLUME.iter().for_each(|&cc| sound.set(M, cc, own));
    CH_ON.iter().for_each(|&cc| sound.set(M, cc, 127));
    r.e.write(|s| s.load_patch("sound", sound));
    r.run(10);
    r.agrees("the sound");
    r
}

/// The person turns a control in the window.
fn turn(r: &Rig, cc: u8, value: u8) {
    r.e.write(|s| {
        s.set_cc_live(M, cc, value);
        s.set_by_hand(M, cc);
    });
}

/// The run asks for `value` on every channel, and a tick goes by.
fn ask(r: &mut Rig, run: RestoreTicket, value: u8) {
    r.e.write_restorable(run, &CH_VOLUME.map(|cc| (M, cc, value)), &[]).unwrap();
    r.run_tick();
}

fn on_synth(r: &Rig) -> [u8; 3] {
    let patch = r.synth.image.patch();
    CH_VOLUME.map(|cc| patch.get(M, cc))
}

fn settings(r: &Rig) -> [u8; 3] {
    r.e.read(|s| CH_VOLUME.map(|cc| s.setting(M, cc)))
}

/// A volume knob turned on the synth while a run writes that volume every tick is the person's, and
/// the most the run reaches from there. What comes back of the run's own writes moves nothing.
#[test]
fn a_volume_knob_on_the_synth_is_heard_through_a_run() {
    let mut r = rig(90);
    let run = r.e.arm_restore();
    // The run swells and falls, and each value it sends comes back a tick later.
    for k in 0..60u8 {
        let echo = on_synth(&r)[0];
        r.arrives(vec![0xB0, CH1_VOLUME, echo]);
        ask(&mut r, run, 40 + (k % 30) * 2);
        assert_eq!(settings(&r), [90; 3], "tick {k}: an echo is nobody's setting");
    }
    ask(&mut r, run, 100);
    r.knob((M, CH1_VOLUME), 50);
    for k in 0..30 {
        ask(&mut r, run, 100 - k);
        assert_eq!(settings(&r), [50, 90, 90], "tick {k}");
        assert!(on_synth(&r)[0] <= 50, "tick {k}: {:?}", on_synth(&r));
    }
    ask(&mut r, run, 100);
    assert_eq!(on_synth(&r), [50, 100, 100]);
    r.e.finish_restore(run).unwrap();
    r.run(5);
    assert_eq!(on_synth(&r), [50, 90, 90]);
    r.agrees("after the stop");
}

/// An echo that arrives after the knob was turned is still an echo, in the same tick or some ticks
/// later, and also once the run has stopped.
#[test]
fn an_echo_after_the_knob_is_no_new_setting() {
    for late in 0..=4 {
        let mut r = rig(90);
        let run = r.e.arm_restore();
        ask(&mut r, run, 100);
        r.knob((M, CH1_VOLUME), 50);
        r.run(late);
        r.arrives(vec![0xB0, CH1_VOLUME, 100]);
        r.run(2);
        assert_eq!(settings(&r), [50, 90, 90], "{late} ticks later");
        ask(&mut r, run, 100);
        assert_eq!(on_synth(&r)[0], 50, "{late} ticks later");
        ask(&mut r, run, 60);
        let sent = on_synth(&r)[0];
        r.knob((M, CH1_VOLUME), 45);
        r.run_tick();
        r.e.finish_restore(run).unwrap();
        r.arrives(vec![0xB0, CH1_VOLUME, sent]);
        r.run(8);
        assert_eq!(settings(&r), [45, 90, 90], "{late}: after the stop");
        assert_eq!(on_synth(&r), [45, 90, 90], "{late}: after the stop");
    }
}

/// A knob swept down on the synth across the levels a run sends. With no echo (`lag` 0) the setting
/// ends where the knob does. With every write echoed some ticks later no echo takes it below the
/// knob; the steps that cross the run's own levels are missed, and the next one is heard.
#[test]
fn a_swept_knob_is_never_walked_down_by_the_runs_own_echoes() {
    for lag in 0..=5usize {
        let mut r = rig(90);
        turn(&r, CH1_VOLUME, 88);
        let run = r.e.arm_restore();
        let mut echoes: VecDeque<(usize, u8)> = VecDeque::new();
        let mut seen = r.w.sent.len();
        let mut swept = 0;
        for k in 0..100usize {
            while echoes.front().is_some_and(|e| e.0 <= k) {
                r.arrives(vec![0xB0, CH1_VOLUME, echoes.pop_front().unwrap().1]);
            }
            if k < 20 {
                r.knob((M, CH1_VOLUME), 88 - 2 * k as u8);
            }
            if k == 70 {
                swept = settings(&r)[0];
                r.knob((M, CH1_VOLUME), 15);
            }
            ask(&mut r, run, 60 + (k % 40) as u8);
            for m in r.w.sent[seen..].iter().filter(|m| m[..2] == [0xB0, CH1_VOLUME] && lag > 0) {
                echoes.push_back((k + lag, m[2]));
            }
            seen = r.w.sent.len();
        }
        if lag == 0 {
            assert_eq!(swept, 50, "no echoes");
        }
        assert!((50..=60).contains(&swept), "echoes {lag} ticks late: {swept}");
        assert_eq!(settings(&r), [15, 90, 90], "echoes {lag} ticks late: the next move");
    }
}

/// However a run ends, the volumes and switches are where the person left them, on the synth too,
/// and the report says which were theirs.
#[test]
fn every_stop_leaves_the_mixer_where_the_person_set_it() {
    for how in ["its length", "a PANIC", "another run", "a playback"] {
        let mut r = rig(90);
        let run = r.e.arm_restore();
        r.e.write_restorable(run, &[(M, CH2_ON, 127)], &[]).unwrap();
        ask(&mut r, run, 30);
        turn(&r, CH1_VOLUME, 64);
        turn(&r, CH2_ON, 0);
        ask(&mut r, run, 80);
        assert_eq!(on_synth(&r), [level_under(80, 64), 80, 80], "{how}");
        match how {
            "a PANIC" => r.e.stop_and_panic(),
            "another run" => drop(r.e.arm_restore()),
            "a playback" => drop(r.e.play_trajectory(&sweep(50))),
            _ => {}
        }
        if let Some((outcome, _)) = r.e.finish_restore(run) {
            assert!(outcome.kept.contains(&("mixer.ch1_volume".into(), 64)), "{how}: {outcome:?}");
            assert!(outcome.kept.contains(&("mixer.ch2_on".into(), 0)), "{how}: {outcome:?}");
            assert!(outcome.put_back.contains(&("mixer.ch3_volume".into(), 80, 90)), "{how}: {outcome:?}");
        }
        r.run(20);
        assert_eq!(on_synth(&r), [64, 90, 90], "{how}");
        assert_eq!(r.synth.image.patch().get(M, CH2_ON), 0, "{how}");
    }
}

/// A run's setup leaves a panel off that the person switched off, says so in the log, and the next
/// run does too. It switches on one the sound came with off.
#[test]
fn a_run_switches_on_no_panel_the_person_switched_off() {
    let mut r = rig(90);
    r.e.write(|s| {
        let mut sound = s.live_patch.clone();
        sound.set(M, CH_ON[2], 0);
        s.load_patch("RIGHT off", sound);
    });
    turn(&r, CH2_ON, 0);
    let (lines, _guard) = WarnLines::capture_every_level();
    for _ in 0..2 {
        let run = r.e.arm_restore();
        r.e.write_restorable(run, &CH_ON.map(|cc| (M, cc, 127)), &[]).unwrap();
        r.run(3);
        let patch = r.synth.image.patch();
        assert_eq!(CH_ON.map(|cc| patch.get(M, cc)), [127, 0, 127]);
        r.e.finish_restore(run).unwrap();
        r.run(3);
    }
    let said = lines.lines().iter().filter(|l| l.contains("a policy left CENTER off")).count();
    assert_eq!(said, 2, "{:?}", lines.lines());
}

/// A connect in a run reads the run's levels off the synth, and one after a run that stopped with
/// the cable out reads the levels it left there. Neither is a setting.
#[test]
fn a_reconnect_brings_back_no_level_as_a_setting() {
    for stops_away in [false, true] {
        let mut r = rig(90);
        turn(&r, CH1_VOLUME, 70);
        let run = r.e.arm_restore();
        ask(&mut r, run, 20);
        r.run(3);
        let levels = on_synth(&r);
        assert_eq!(levels, [level_under(20, 70), 20, 20]);
        r.e.update_status(|s| s.connection = ConnectionStatus::Disconnected);
        // The run goes on with the cable out, and the synth hears none of it.
        r.e.write_restorable(run, &CH_VOLUME.map(|cc| (M, cc, 60)), &[]).unwrap();
        if stops_away {
            r.e.finish_restore(run).unwrap();
            assert_eq!(settings(&r), [70, 90, 90]);
        }
        let before = r.e.read(Baseline::of);
        adopt_at_connect(&r.e, r.synth.image.patch(), None, Some(before), &LinkEnds::default());
        assert_eq!(settings(&r), [70, 90, 90], "stopped away {stops_away}");
        if !stops_away {
            r.e.update_status(|s| s.connection = ConnectionStatus::Connected { port_name: "test".into() });
            r.e.finish_restore(run).unwrap();
        }
        r.run(5);
        assert_eq!(on_synth(&r), [70, 90, 90], "stopped away {stops_away}");
    }
}

/// A mode started with no synth linked: the first connect reads the synth's own volumes, and those
/// are the settings, but where the person set one in the run.
#[test]
fn a_first_connect_in_a_run_takes_the_synths_own_volumes() {
    for (turned, moving) in [(false, false), (true, false), (false, true)] {
        let mut r = rig(40);
        r.w.config.fake_synth = None;
        let run = r.e.arm_restore();
        ask(&mut r, run, 60);
        if turned {
            turn(&r, CH2_VOLUME, 30);
        }
        let before = r.e.read(Baseline::of);
        if moving {
            r.e.write_restorable(run, &CH_VOLUME.map(|cc| (M, cc, 70)), &[]).unwrap();
        }
        let mut own = r.synth.image.patch();
        CH_VOLUME.iter().for_each(|&cc| own.set(M, cc, 90));
        adopt_at_connect(&r.e, own, None, Some(before), &LinkEnds::default());
        let want = if turned { [90, 30, 90] } else { [90; 3] };
        assert_eq!(settings(&r), want, "turned {turned}, moving {moving}");
        r.e.finish_restore(run).unwrap();
        assert_eq!(settings(&r), want, "turned {turned}, moving {moving}: after the stop");
    }
}

/// A run that stops once the port is open again and before the connect has read the synth: what is
/// read is a level of the run's, also where the run stood at the setting as the port opened.
#[test]
fn a_stop_between_the_port_and_the_edit_buffer_leaves_no_level() {
    let mut r = rig(90);
    let run = r.e.arm_restore();
    ask(&mut r, run, 20);
    assert_eq!(on_synth(&r), [20; 3]);
    r.e.update_status(|s| s.connection = ConnectionStatus::Disconnected);
    r.e.write_restorable(run, &CH_VOLUME.map(|cc| (M, cc, 90)), &[]).unwrap();
    let before = r.e.read(Baseline::of);
    r.e.update_status(|s| s.connection = ConnectionStatus::Connected { port_name: "test".into() });
    r.e.finish_restore(run).unwrap();
    adopt_at_connect(&r.e, r.synth.image.patch(), None, Some(before), &LinkEnds::default());
    assert_eq!(settings(&r), [90; 3]);
    r.run(3);
    assert_eq!(on_synth(&r), [90; 3]);
    // The synth has them back, so the next connect takes what it reads.
    let mut turned = r.synth.image.patch();
    turned.set(M, CH1_VOLUME, 33);
    adopt_at_connect(&r.e, turned, None, None, &LinkEnds::default());
    assert_eq!(settings(&r), [33, 90, 90]);
}

/// A volume turned between a program change and its reply limits a mode started after the reply,
/// and one whose run stopped before it.
#[test]
fn a_volume_turned_while_a_program_loads_limits_the_next_mode() {
    for stopped_between in [false, true] {
        let mut r = rig(90);
        r.synth.lag = 3;
        for (volume, on) in CH_VOLUME.into_iter().zip(CH_ON) {
            r.synth.program.set_cc(M, volume, 75);
            r.synth.program.set_cc(M, on, 127);
        }
        let first = stopped_between.then(|| r.e.arm_restore());
        r.change_program(true);
        r.run_tick();
        turn(&r, CH1_VOLUME, 40);
        if let Some(run) = first {
            ask(&mut r, run, 100);
            r.e.finish_restore(run).unwrap();
        }
        r.run(15);
        assert_eq!(r.e.program_change_pending(), None);
        assert_eq!(settings(&r), [40, 75, 75], "stopped between {stopped_between}");
        let run = r.e.arm_restore();
        ask(&mut r, run, 127);
        r.run(2);
        assert_eq!(on_synth(&r), [40, 127, 127], "stopped between {stopped_between}");
    }
}

/// A PULL in a run reads the run's levels, which are nobody's setting.
#[test]
fn a_pull_in_a_run_reads_no_setting() {
    let mut r = rig(90);
    let run = r.e.arm_restore();
    ask(&mut r, run, 30);
    r.e.request_current_dump();
    r.arrives(sysex::current_dump_image(0, &r.synth.image));
    ask(&mut r, run, 60);
    r.run(3);
    assert_eq!(settings(&r), [90; 3]);
    assert_eq!(on_synth(&r), [60; 3]);
    r.e.finish_restore(run).unwrap();
    r.run(3);
    assert_eq!(on_synth(&r), [90; 3]);
}

/// The program changes in a run: its stored volumes are the settings, but the one the person turned
/// after the change, which stays theirs through the reply and the stop.
#[test]
fn a_volume_turned_while_a_program_loads_is_the_persons_on_it() {
    for (picked, lag) in [(true, 1), (true, 3), (false, 2)] {
        let case = format!("picked {picked}, reply after {lag}");
        let mut r = rig(90);
        r.synth.lag = lag;
        for (volume, on) in CH_VOLUME.into_iter().zip(CH_ON) {
            r.synth.program.set_cc(M, volume, 75);
            r.synth.program.set_cc(M, on, 127);
        }
        turn(&r, CH3_VOLUME, 50);
        let run = r.e.arm_restore();
        ask(&mut r, run, 100);
        r.change_program(picked);
        r.run_tick();
        turn(&r, CH2_VOLUME, 40);
        for k in 0..20 {
            ask(&mut r, run, 80 + k);
        }
        assert_eq!(r.e.program_change_pending(), None, "{case}");
        assert_eq!(settings(&r), [75, 40, 75], "{case}");
        ask(&mut r, run, 100);
        assert_eq!(on_synth(&r), [100, 40, 100], "{case}");
        assert_eq!(r.e.patch_under_run().get(M, CH1_VOLUME), 75, "{case}");
        r.e.finish_restore(run).unwrap();
        r.run(5);
        assert_eq!(on_synth(&r), [75, 40, 75], "{case}");
        r.agrees(&case);
    }
}
