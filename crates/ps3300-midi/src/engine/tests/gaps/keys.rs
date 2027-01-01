//! A Stage mode played from the keys alone, over what crosses a run: the real `Runner` writes through
//! the engine at every tick, as `run_policy`'s loop has it, and its stop gives back the sound.

use ps3300_core::policy::{Policy, PolicyInputs, Runner, STAGE_SENSITIVITY_DB, factory_at};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::settings::Singing;

use super::*;

/// What crosses the run, at its 60th tick.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Crosses {
    Nothing,
    /// The cable goes and comes back.
    Connect,
    /// The same, on a synth that was turned to another program meanwhile.
    AnotherProgram,
    Load,
    /// A program change that waits as the port opens again, so it never leaves.
    LostChange,
}

/// How many ticks a connect takes here, with room.
const CONNECTS: u64 = 40;
const KEYS: std::ops::Range<u64> = 20..110;
const CROSSES_AT: u64 = 60;
const STOPS_AT: u64 = 120;

/// A run's note is released on the channel it went out on, though the synth's MIDI mode was read
/// meanwhile and puts a panel's notes elsewhere: by the run, by a new press of it and by the stop.
/// The seeded drive found it, at seed 1216. Seen failing with every release on the channel of the
/// mode by then: the off for 60 went to channel 1 and left it sounding on channel 2.
#[test]
fn a_note_is_released_where_it_went_out_whatever_mode_is_read_meanwhile() {
    let mut e = Engine::start(EngineConfig { midi_enabled: false, layout: WireLayout { global_channel: 0, multi_channel: true }, ..Default::default() });
    assert!(e.shutdown());
    ENGINES.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| !std::ptr::eq(r.engine.as_ptr(), Arc::as_ptr(&e)));
    // What the engine asks its worker to send comes here.
    let (tx, asked) = mpsc::channel();
    let own = Arc::get_mut(&mut e).expect("its worker is gone and the list let go");
    (own.tx, own.life) = (tx, Arc::new(WorkerLife::new()));
    // Logical policy messages are now mapped by the worker. Verify wire
    // bytes across the actual layout transition, including the early drain.
    let mut w = Worker::new(Arc::downgrade(&e), asked, EngineConfig {
        midi_enabled: false, layout: WireLayout { global_channel: 0, multi_channel: true }, ..Default::default()
    });
    let sent = |w: &mut Worker| -> Vec<Vec<u8>> {
        w.commands(&e, Instant::now());
        std::mem::take(&mut w.sent).into_iter().filter(|m| matches!(m[0] & 0xf0, 0x80 | 0x90)).collect()
    };
    let event = |note, velocity| NoteEvent { panel: 1, note, velocity };
    let run = e.arm_restore();
    e.write_restorable(run, &[], &[event(60, 64), event(62, 64), event(64, 64)]).unwrap();
    assert_eq!(sent(&mut w), [[0x91, 60, 64], [0x91, 62, 64], [0x91, 64, 64]]);
    w.set_multi_channel(&e, false);
    assert_eq!(sent(&mut w), [[0x81, 60, 0], [0x81, 62, 0], [0x81, 64, 0]], "old route drained");
    e.write_restorable(run, &[], &[event(60, 0), event(62, 64)]).unwrap();
    assert_eq!(sent(&mut w), [[0x90, 62, 64]], "by the run");
    e.finish_restore(run);
    assert_eq!(sent(&mut w), [[0x80, 62, 0]], "by the stop");
}

/// No mic, one key held on the synth and one in the window: what the mode moved, its setup and its
/// detune too, is back after the stop, and a sound that came during the run stands. Seen failing with
/// a run's writes not noted in the restore (`Engine::note_run`), and with `RunRestore::follow_load`
/// and `RunRestore::rebase` doing nothing.
#[test]
fn a_mode_played_from_the_keys_gives_the_sound_back_whatever_crosses_it() {
    for law in every_law() {
        for mode in ["talkbox", "match", "voice", "sing", "weird"] {
            for crosses in [Crosses::Nothing, Crosses::Connect, Crosses::AnotherProgram, Crosses::Load, Crosses::LostChange] {
                let case = format!("{mode}, {crosses:?}, table {}", law.table());
                let mut r = Rig::new(law, 1);
                let mut sound = r.e.live_patch();
                let policy = Policy::new(factory_at(mode, STAGE_SENSITIVITY_DB, Singing::default()).unwrap()).unwrap();
                let run = r.e.arm_restore();
                if let Some(setup) = &policy.spec().setup {
                    let to = SemanticPatch::from_hardware(&sound).applied(setup).to_hardware(Default::default());
                    let ccs: Vec<_> = to.diff(&sound).collect();
                    r.e.write_restorable(run, &ccs, &[]).unwrap();
                }
                if law.table() && policy.panel_detune_cents().is_some() {
                    detune(&r.e, run, runs_left());
                }
                let mut runner = Runner::new(policy);
                let mut moved = false;
                for k in 0..STOPS_AT {
                    if k == CROSSES_AT {
                        match crosses {
                            Crosses::Nothing => {}
                            Crosses::Connect => r.unplug(),
                            Crosses::AnotherProgram => {
                                r.unplug();
                                r.synth.image = r.synth.program.clone();
                                // The run has sent channel levels. The player's settings
                                // survive a reconnect even when a different sound comes back.
                                let previous = sound;
                                sound = r.synth.program.patch();
                                for cc in mixer::CH_VOLUME {
                                    sound.set(CcTarget::Mixer, cc, previous.get(CcTarget::Mixer, cc));
                                }
                            }
                            Crosses::Load => {
                                sound = open_image(71, "Bells").patch();
                                r.e.write(|s| s.load_patch("Load: Bells", sound.clone()));
                            }
                            Crosses::LostChange => {
                                // A request just sent holds the change back.
                                r.tx.send(Command::DumpRequest(None)).unwrap();
                                r.change_program(false);
                                r.w.commands(&r.e, r.clock.now());
                                assert!(r.w.change_waits(), "{case}");
                                r.plug();
                            }
                        }
                    }
                    if k == CROSSES_AT + 5 && matches!(crosses, Crosses::Connect | Crosses::AnotherProgram) {
                        r.plug();
                    }
                    let held = KEYS.contains(&k);
                    runner.play_keys(if held { &[64] } else { &[] });
                    let inputs = PolicyInputs { time_s: k as f64 / 100.0, keys: if held { vec![60, 64] } else { Vec::new() }, ..Default::default() };
                    let writes: Vec<_> = runner.tick(inputs.time_s, &inputs, &r.e.live_patch()).iter().map(|w| (w.target, w.cc, w.value)).collect();
                    r.e.write_restorable(run, &writes, &runner.take_notes()).unwrap_or_else(|| panic!("{case}: tick {k}"));
                    r.run_tick();
                    moved |= [mixer::CH1_VOLUME, mixer::CH2_VOLUME, mixer::CH3_VOLUME].iter().any(|&cc| held && r.live((CcTarget::Mixer, cc)) > 0);
                }
                assert!(moved, "{case}: the keys open a volume");
                r.e.finish_restore(run);
                r.run(CONNECTS);
                let off: Vec<_> = r.e.live_patch().diff(&sound).collect();
                assert_eq!(off, [], "{case}");
                r.agrees(&case);
            }
        }
    }
}
