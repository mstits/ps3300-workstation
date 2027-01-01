use super::*;
use crate::{EngineConfig, FakeSynth, ProgramImage};
use ps3300_core::cc::panel;
use ps3300_core::hardware::CcTarget;
use ps3300_core::policy::{self, Policy, STAGE_SENSITIVITY_DB};
use ps3300_core::run_tick::{Heard, Mode, SingTick};
use ps3300_core::settings::Singing;
use std::time::Duration;

fn offline() -> Arc<Engine> {
    Engine::start(EngineConfig { midi_enabled: false, ..Default::default() })
}

fn runner(mode: &str) -> Runner {
    Runner::new(Policy::new(policy::stage_mode(mode, STAGE_SENSITIVITY_DB, Singing::default()).unwrap()).unwrap())
}

#[test]
fn wait_until_keeps_the_first_ready_read_when_the_next_is_busy() {
    // held_on_synth uses try_lock. A second read may legitimately return Busy.
    let reads = std::cell::Cell::new(0);
    assert!(wait_until(|| {
        reads.set(reads.get() + 1);
        reads.get() == 2
    }));
    assert_eq!(reads.get(), 2);
}

fn wait_until(ok: impl Fn() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if ok() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A sung voice at tick `k`.
fn voice(k: u64) -> PolicyInputs {
    PolicyInputs {
        time_s: k as f64 / TICK_HZ,
        pitch_midi: Some(60.0),
        level_dbfs: Some(-24.0),
        band_dbfs: vec![-26.0, -34.0],
        f1_hz: Some(500.0 + 200.0 * (k as f32 / 20.0).sin()),
        f2_hz: Some(1500.0 + 500.0 * (k as f32 / 30.0).cos()),
        f3_hz: Some(2500.0),
        hf_share: Some(0.05),
        consonant_dbfs: Some(-100.0),
        ..Default::default()
    }
}

/// A record of tick `k` with its number where the voice stands.
fn sing(k: u64) -> RunTick {
    let voice = Some(Heard { note: k as f32, level: Some(1.0) });
    let figure = Figure::Sing(SingTick { note: None, sounds: false, chosen: [false; 12], out: [false; 12], bracket: None, voice });
    RunTick { tick: k, time_s: k as f64 / TICK_HZ, figure }
}

fn stood(f: &Figure) -> Option<f32> {
    match f {
        Figure::Sing(t) => t.voice.map(|v| v.note),
        _ => None,
    }
}

/// A ring with a run on it.
fn ring() -> Arc<RunTicks> {
    let r = RunTicks::new();
    r.run.store(1, Ordering::SeqCst);
    r
}

#[test]
fn nothing_is_recorded_while_no_figure_is_open() {
    let e = offline();
    let (ticks, mut r, mut rec) = (e.run_ticks(), runner("sing"), RunRecorder::begin(e.clone(), false));
    let live = e.live_patch();
    let mut run = |rec: &mut RunRecorder, k: std::ops::Range<u64>| {
        for k in k {
            rec.sent(&live);
            r.tick(voice(k).time_s, &voice(k), &live);
            rec.decided(&r, &voice(k), Instant::now());
        }
    };
    run(&mut rec, 1..20);
    assert_eq!((ticks.head.load(Ordering::SeqCst), rec.pending.is_some()), (0, false));
    let watch = ticks.watch();
    assert!(watch.read().is_none());
    run(&mut rec, 20..30);
    // The last tick is not sent yet.
    assert_eq!(watch.read().unwrap().now().tick, 28);
    drop(watch);
    run(&mut rec, 30..40);
    assert_eq!(ticks.head.load(Ordering::SeqCst), 9);
    // Opened again, it shows nothing from before.
    let watch = ticks.watch();
    assert!(watch.read().is_none());
    run(&mut rec, 40..43);
    assert_eq!(watch.read().unwrap().back().count(), 2);
    e.shutdown();
}

#[test]
fn a_read_reaches_back_over_the_trail_and_stops_at_a_gap() {
    let r = ring();
    let watch = r.watch();
    for k in 1..=300 {
        assert!(r.push(1, Instant::now(), sing(k)));
    }
    let v = watch.read().unwrap();
    let path = v.path(stood);
    assert_eq!((path.len(), v.now().tick), (46, 300));
    assert!(path.iter().enumerate().all(|(i, &(age, at))| (age - i as f32 * 0.01).abs() < 1e-5 && at == (300 - i) as f32), "{path:?}");
    // Tick 301 never came.
    for k in 302..=310 {
        r.push(1, Instant::now(), sing(k));
    }
    assert_eq!(watch.read().unwrap().path(stood).len(), 9);
    // Another mode's records are another trail.
    r.push(1, Instant::now(), RunTick { figure: Figure::None, ..sing(311) });
    assert_eq!(watch.read().unwrap().back().count(), 1);
}

/// A reader in the middle of the slot the writer comes to: the writer goes on without it.
#[test]
fn a_reader_holds_no_writer_up() {
    let r = ring();
    let watch = r.watch();
    r.push(1, Instant::now(), sing(1));
    let held = r.slot(2).lock().unwrap();
    let (done, told) = std::sync::mpsc::channel();
    let writer = r.clone();
    std::thread::spawn(move || done.send(writer.push(1, Instant::now(), sing(2))));
    assert_eq!(told.recv_timeout(Duration::from_secs(5)), Ok(false), "the writer waited for the reader");
    drop(held);
    assert_eq!(watch.read().unwrap().now().tick, 1);
    assert!(r.push(1, Instant::now(), sing(3)));
    assert_eq!(watch.read().unwrap().back().count(), 1);
}

/// However the run's loop is left, a panic included, its records end; an older run's do not end a
/// newer run's.
#[test]
fn the_records_end_with_their_run() {
    let e = offline();
    let (ticks, live) = (e.run_ticks(), e.live_patch());
    let watch = ticks.watch();
    let record = |rec: &mut RunRecorder| {
        let mut r = runner("sing");
        for k in 1..4 {
            rec.sent(&live);
            r.tick(voice(k).time_s, &voice(k), &live);
            rec.decided(&r, &voice(k), Instant::now());
        }
    };
    let mut first = RunRecorder::begin(e.clone(), false);
    record(&mut first);
    assert!(watch.read().is_some());
    let mut second = RunRecorder::begin(e.clone(), false);
    assert!(watch.read().is_none(), "the first run's records are not the second's");
    record(&mut second);
    let head = ticks.head.load(Ordering::SeqCst);
    record(&mut first);
    assert_eq!(ticks.head.load(Ordering::SeqCst), head, "an old run still writes");
    drop(first);
    assert!(watch.read().is_some(), "an old run's end took the new run's records");
    let ended = std::thread::spawn(move || {
        let _second = second;
        std::panic::resume_unwind(Box::new(()));
    });
    assert!(ended.join().is_err());
    assert!(watch.read().is_none(), "a run that panicked left its records standing");
    e.shutdown();
}

/// What a record says the synth holds is what left for it: a value the engine was asked for and the
/// worker never sent is not in it. With the worker's copy of the edit buffer, and without.
#[test]
fn held_is_what_was_sent_and_not_what_was_asked_for() {
    for buffer in [true, false] {
        let fake = FakeSynth::new();
        if buffer {
            fake.set_edit_buffer(ProgramImage::from_patch(&HardwarePatch::default()));
        }
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        assert!(wait_until(|| e.status().connection.is_connected()));
        if buffer {
            e.request_current_dump();
            assert!(wait_until(|| e.image_on_synth().is_some()));
        }
        assert_eq!(e.image_on_synth().is_some(), buffer);
        let (t, reso) = (CcTarget::Panel(0), panel::RESO_1);
        let at = |e: &Engine| reso_1_held(e);
        let ticket = e.arm_restore();
        e.write_restorable(ticket, &[(t, reso, 41)], &[]).unwrap();
        assert!(wait_until(|| at(&e) == Some(41) && e.cc_last_sent(t, reso).is_some_and(|s| s.0 == 41)), "buffer {buffer}");
        // The knob turned on the synth, later than the echo of what was sent, is what it holds.
        std::thread::sleep(Duration::from_millis(60));
        fake.send_cc(0, reso, 90);
        assert!(wait_until(|| at(&e) == Some(90)), "buffer {buffer}: {:?}, the knob stands at 90", at(&e));
        e.write_restorable(ticket, &[(t, reso, 41)], &[]).unwrap();
        assert!(wait_until(|| at(&e) == Some(41)), "buffer {buffer}");
        assert!(e.shutdown());
        e.write_restorable(ticket, &[(t, reso, 99)], &[]).unwrap();
        assert_eq!((e.live_patch().get(t, reso), at(&e)), (99, Some(41)), "buffer {buffer}");
    }
}

/// LEFT's RESONATOR 1 as a record would have it.
fn reso_1_held(e: &Engine) -> Option<u8> {
    match e.held_on_synth(&e.live_patch()) {
        OnSynth::Holds(h) => Some(h.panels[0].knobs[2]),
        _ => None,
    }
}

/// A program change replaces all the synth held: nothing sent before it is held any more, and
/// nothing is until the new program's edit buffer has come. No record is written meanwhile.
#[test]
fn a_program_change_leaves_nothing_held_until_the_edit_buffer_comes() {
    let fake = FakeSynth::new();
    let of = |reso| {
        let mut p = HardwarePatch::default();
        p.set(CcTarget::Panel(0), panel::RESO_1, reso);
        ProgramImage::from_patch(&p)
    };
    fake.set_edit_buffer(of(12));
    let slot = ps3300_core::hardware::ProgramSlot::new(0, 5);
    let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    assert!(wait_until(|| e.status().connection.is_connected()));
    e.request_current_dump();
    assert!(wait_until(|| e.image_on_synth().is_some()));
    e.write(|s| s.live_patch.set(CcTarget::Panel(0), panel::RESO_1, 41));
    assert!(wait_until(|| reso_1_held(&e) == Some(41)));
    let watch = e.run_ticks().watch();
    let (mut rec, mut r) = (RunRecorder::begin(e.clone(), false), runner("sing"));
    let mut tick = |k: u64| {
        rec.sent(&e.live_patch());
        r.tick(voice(k).time_s, &voice(k), &e.live_patch());
        rec.decided(&r, &voice(k), Instant::now());
        watch.read().map(|v| v.now().tick)
    };
    assert_eq!((1..=3).map(&mut tick).last().unwrap(), Some(2));
    fake.set_answer_reads(false);
    e.program_change(slot).unwrap();
    assert!(wait_until(|| e.image_on_synth().is_none()));
    assert_eq!(reso_1_held(&e), None, "the program before is still read");
    assert_eq!((4..=6).map(&mut tick).last().unwrap(), Some(2), "a record says what the synth held before");
    // The program it loaded.
    fake.set_edit_buffer(of(38));
    fake.set_answer_reads(true);
    e.request_current_dump();
    assert!(wait_until(|| reso_1_held(&e) == Some(38)), "{:?}", reso_1_held(&e));
    assert_eq!((7..=8).map(&mut tick).last().unwrap(), Some(7));
    e.shutdown();
}

/// While the worker publishes, a visit does not wait for it, and keeps what the last one read.
#[test]
fn a_busy_worker_holds_no_tick_up() {
    let e = offline();
    let (ticks, live) = (e.run_ticks(), e.live_patch());
    let watch = ticks.watch();
    let (mut rec, mut r) = (RunRecorder::begin(e.clone(), false), runner("sing"));
    let mut tick = |rec: &mut RunRecorder, k: u64| {
        rec.sent(&live);
        r.tick(voice(k).time_s, &voice(k), &live);
        rec.decided(&r, &voice(k), Instant::now());
    };
    (1..4).for_each(|k| tick(&mut rec, k));
    let (done, told) = std::sync::mpsc::channel();
    // The thread is joined once the lock is free, so a tick that waits fails here and does not hang.
    let went = std::thread::scope(|s| {
        e.with_image_locked(|| {
            s.spawn(|| {
                tick(&mut rec, 4);
                let _ = done.send(());
            });
            told.recv_timeout(Duration::from_secs(5))
        })
    });
    went.expect("the tick waited for the worker");
    assert_eq!(watch.read().unwrap().now().tick, 3);
    e.shutdown();
}

/// Not a check: what a tick's two visits cost with a figure open and shut, for each mode, beside the
/// runner's own tick. Run it with
/// `cargo test -p ps3300-midi --lib --release -- --ignored --nocapture what_a_record_costs`.
#[test]
#[ignore = "a measurement, not a check"]
fn what_a_record_costs() {
    let fake = FakeSynth::new();
    fake.set_edit_buffer(ProgramImage::from_patch(&HardwarePatch::default()));
    let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), ..Default::default() });
    assert!(wait_until(|| e.status().connection.is_connected()));
    e.request_current_dump();
    assert!(wait_until(|| e.image_on_synth().is_some()));
    for mode in ["sing", "robot", "talkbox", "voice", "chirp", "weird"] {
        assert!(Mode::of(mode).is_some());
        for open in [false, true] {
            let (mut r, mut rec) = (runner(mode), RunRecorder::begin(e.clone(), false));
            let watch = open.then(|| e.run_ticks().watch());
            let mut live = e.live_patch();
            let (mut record, mut whole) = (Vec::new(), Vec::new());
            for k in 1..=20_000 {
                let mut inputs = voice(k);
                if mode == "chirp" {
                    inputs.keys = vec![84];
                }
                let a = Instant::now();
                rec.sent(&live);
                let b = Instant::now();
                let writes = r.tick(inputs.time_s, &inputs, &live);
                let c = Instant::now();
                rec.decided(&r, &inputs, a);
                let d = Instant::now();
                r.take_notes();
                writes.iter().for_each(|w| live.set(w.target, w.cc, w.value));
                record.push((b - a) + (d - c));
                whole.push(c - b);
            }
            let at = |v: &mut Vec<Duration>, share: f64| {
                v.sort();
                v[((v.len() - 1) as f64 * share) as usize].as_nanos()
            };
            eprintln!(
                "{mode:8} open {open:5}: record median {} ns, p99 {} ns; the runner's tick median {} ns",
                at(&mut record, 0.5),
                at(&mut record, 0.99),
                at(&mut whole, 0.5)
            );
            drop(watch);
        }
    }
    e.shutdown();
}
