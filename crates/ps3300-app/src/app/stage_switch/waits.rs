//! A mode and a synth that comes and goes. The demo's synth stands in for the real one, since it can be
//! put on the port and taken off it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use ps3300_audio::{AudioHub, HubInput};
use ps3300_core::cc::mixer;
use ps3300_core::hardware::CcTarget;
use ps3300_midi::{Claimant, DemoEvent, Engine, FakeSynth, fake_synth::filled_image};

use super::tests::{poll_until, rig_in};
use super::*;

const SR: u32 = 16_000;

thread_local! {
    static AT_LAUNCH: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

/// After the last readiness decision, before character loading and admission.
pub(super) fn at_launch() {
    if let Some(f) = AT_LAUNCH.take() {
        f();
    }
}

#[test]
fn stage_route_replaced_after_ready_requires_a_fresh_choice() {
    let mut r = rig("ready-route");
    r.plug(true);
    poll_until(&mut r.sw, |_| r.engine.status().mode_detected);
    let engine = r.engine.clone();
    let same = r.synth.clone();
    let route = engine.route_generation();
    r.sw.choose(StageMode::Voice, Instant::now());
    AT_LAUNCH.set(Some(Box::new(move || {
        engine.set_demo(None).unwrap();
        engine.set_demo(Some(same.clone())).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while !engine.status().mode_detected {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        same.take_demo();
    })));
    poll_until(&mut r.sw, |s| s.run().is_some() || s.mode() == StageMode::Off);
    assert_ne!(r.engine.route_generation(), route);
    assert!(r.engine.status().connection.is_connected());
    r.stays(125);
    assert!(r.sw.problem().is_some_and(|why| why.contains("connection changed")), "{:?}", r.sw.problem());
    assert!(!r.synth.take_demo().iter().any(|e| matches!(e, DemoEvent::Note { velocity: 1.., .. })));
}

#[test]
fn stage_panic_between_choice_and_first_poll_cancels_the_choice() {
    let mut r = rig("before-poll");
    r.plug(true);
    poll_until(&mut r.sw, |_| r.engine.status().mode_detected);
    r.sw.choose(StageMode::Chirp, Instant::now());
    r.engine.stop_and_panic();
    r.stays(100);
    assert_eq!((r.sw.mode(), r.sw.waits_for()), (StageMode::Off, None));
}

#[test]
fn stage_panic_after_ready_leaves_no_setup_or_note_and_a_fresh_choice_works() {
    for mode in [StageMode::Witness, StageMode::Voice] {
        let mut r = rig(&format!("ready-{mode:?}"));
        r.plug(true);
        poll_until(&mut r.sw, |_| r.engine.status().mode_detected);
        let snapshot = || (r.engine.live_patch(), r.engine.read(|s| s.history.len()));
        let before = snapshot();
        let count = r.engine.panic_count();
        let engine = r.engine.clone();
        r.synth.take_demo();
        r.sw.choose(mode, Instant::now());
        AT_LAUNCH.set(Some(Box::new(move || engine.stop_and_panic())));
        poll_until(&mut r.sw, |s| s.run().is_some() || s.mode() == StageMode::Off);
        assert_eq!(r.engine.panic_count(), count + 1);
        // Voice holds notes even with its volume shut. Check the actual
        // wire attacks and undo history as well as the current patch.
        std::thread::sleep(Duration::from_millis(150));
        let notes = r.synth.take_demo().iter().filter(|e| matches!(e, DemoEvent::Note { velocity: 1.., .. })).count();
        let (patch, undo) = snapshot();
        assert_eq!((r.sw.mode(), patch.diff(&before.0).count(), undo, notes),
                   (StageMode::Off, 0, before.1, 0), "{mode:?} got past PANIC");
        assert!(r.sw.run().is_none() && r.engine.policy_status().is_none());
        assert!(r.sw.problem().is_some());
        r.sw.choose(mode, Instant::now());
        r.runs();
        poll_until(&mut r.sw, |_| r.engine.policy_status().is_some());
        r.sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut r.sw, |s| s.run().is_none());
        assert_eq!(r.engine.live_patch().diff(&before.0).count(), 0);
    }
}

/// A switch over a server whose synth is off the port, with a microphone that hears nothing and an
/// input the synth sounds into, which hears nothing either until `cut` is set and it stops.
struct Rig {
    server: Ps3300McpServer,
    engine: Arc<Engine>,
    sw: StageSwitch,
    synth: FakeSynth,
    stop: Arc<AtomicBool>,
    cut: Arc<AtomicBool>,
    dir: PathBuf,
}

impl Drop for Rig {
    /// The runs go first: the switch's own drop would wait for them on a stopped engine.
    fn drop(&mut self) {
        self.sw.close();
        self.stop.store(true, Ordering::SeqCst);
        self.engine.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn rig(tag: &str) -> Rig {
    let hub = Arc::new(AudioHub::new());
    let (input, mut w) = HubInput::synthetic("Test Synth", 1, SR);
    w.push(&[0.0; 160]);
    hub.insert(Role::Synth, input);
    let (server, _, stop, dir) = rig_in(&format!("waits-{tag}"), vec![0.0; 16_000], SR, hub);
    let cut = Arc::new(AtomicBool::new(false));
    let (gone, over) = (cut.clone(), stop.clone());
    std::thread::spawn(move || {
        while !over.load(Ordering::SeqCst) {
            if !gone.load(Ordering::SeqCst) {
                w.push(&[0.0; 160]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let engine = server.engine().clone();
    let synth = FakeSynth::demo(filled_image(7, "Waits"));
    let mut r = Rig { sw: StageSwitch::new(Some(server.new_session())), engine, server, synth, stop, cut, dir };
    r.plug(true);
    r.plug(false);
    r
}

impl Rig {
    /// Put the synth on the port, or take it off.
    fn plug(&mut self, on: bool) {
        self.engine.set_demo(on.then(|| self.synth.clone())).unwrap();
        assert_eq!(self.engine.status().connection.is_connected(), on);
    }

    /// The window's run, once there is one.
    fn runs(&mut self) -> String {
        poll_until(&mut self.sw, |s| s.run().is_some() || s.mode() == StageMode::Off);
        self.sw.run().unwrap_or_else(|| panic!("{:?}, {:?}", self.sw.waits_for(), self.sw.problem())).to_string()
    }

    /// Poll for `ms`, with no run at any time.
    fn stays(&mut self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            self.sw.poll(Instant::now());
            assert!(self.sw.run().is_none(), "{:?} runs", self.sw.mode());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Poll until the mode waits for the synth and the run before has ended.
    fn waits(&mut self) {
        poll_until(&mut self.sw, |s| s.run().is_none() && s.waits_for() == Some(&WaitsFor::Synth));
        assert_eq!((self.sw.run(), self.sw.waits_for()), (None, Some(&WaitsFor::Synth)), "{:?}: {:?}", self.sw.mode(), self.sw.problem());
    }
}

/// The first key held on a panel whose volume is up, as (panel, key, volume). Voice holds its hiss's
/// twelve keys on RIGHT from its first tick, with the volume shut until an s opens it.
fn sounds(sent: &[DemoEvent]) -> Option<(usize, u8, u8)> {
    let (mut volumes, mut held) = ([0; 3], [None; 3]);
    for e in sent {
        match e {
            DemoEvent::Patch(image) => volumes = mixer::CH_VOLUME.map(|cc| image.patch().get(CcTarget::Mixer, cc)),
            DemoEvent::Note { panel, note, velocity: 1.. } => held[usize::from(*panel)] = Some(*note),
            DemoEvent::AllOff { panel, .. } => held[usize::from(*panel)] = None,
            DemoEvent::Note { .. } => {}
        }
        if let Some(p) = (0..3).find(|p| volumes[*p] > 0 && held[*p].is_some()) {
            return held[p].map(|key| (p, key, volumes[p]));
        }
    }
    None
}

/// Every mode chosen with no synth connected waits, hours if it must, starts when one is, and starts
/// without a sound while nobody sings or plays. Seen failing with the wait skipped (Vocoder ran on no
/// synth), and with a tone at the microphone in place of the silence: Vocoder was heard to sound.
#[test]
fn a_mode_chosen_with_no_synth_waits_and_starts_when_one_connects() {
    let mut r = rig("each");
    for mode in StageMode::ALL.into_iter().filter(|m| *m != StageMode::Off) {
        assert!(r.sw.choose(mode, Instant::now()).is_none());
        let said = r.sw.poll(Instant::now()).expect("a notice");
        assert_eq!(said, format!("Stage switch: {} waits for the synth, and starts by itself when it is connected", mode.label()));
        r.waits();
        assert_eq!(r.sw.poll(Instant::now() + Duration::from_secs(3 * 3600)), None, "said once");
        assert_eq!((r.sw.mode(), r.sw.problem()), (mode, None));
        assert!(r.sw.watches(), "a hidden window goes on looking");
        r.plug(true);
        r.runs();
        assert!(r.engine.status().mode_detected, "{mode:?} started before the synth had said its MIDI mode");
        poll_until(&mut r.sw, |_| r.engine.policy_status().is_some());
        let plays_until = Instant::now() + Duration::from_millis(300);
        poll_until(&mut r.sw, |_| Instant::now() > plays_until);
        assert!(r.engine.policy_status().is_some_and(|p| p.name == mode.name() && p.from_window), "{mode:?}");
        let sent = r.synth.take_demo();
        assert!(!sent.is_empty(), "the stand-in says what it was sent");
        assert_eq!(sounds(&sent), None, "{mode:?} sounds by itself");
        r.sw.choose(StageMode::Off, Instant::now());
        poll_until(&mut r.sw, |s| s.run().is_none());
        r.plug(false);
    }
}

/// The synth goes away under a run and comes back, twice: the mode waits with its fields put back,
/// then runs again as the person had it. Seen failing with `synth_went` answering None: the first
/// run went on with no synth.
#[test]
fn a_synth_that_goes_away_takes_the_run_and_not_the_choice() {
    let mut r = rig("back");
    r.plug(true);
    poll_until(&mut r.sw, |_| r.engine.status().mode_detected);
    let before = r.engine.live_patch();
    r.sw.choose(StageMode::Weird, Instant::now());
    let mut ids = vec![r.runs()];
    for _ in 0..2 {
        r.plug(false);
        r.waits();
        assert_eq!((r.sw.mode(), r.sw.problem()), (StageMode::Weird, None));
        assert_eq!(r.engine.live_patch().diff(&before).count(), 0, "every field is back");
        let last = ids.last().unwrap();
        let ended = r.server.window_policy_ended(last).expect("it has ended");
        // Stage may ask for the stop first, or the runner can catch the
        // port change without a screen update.
        assert!(ended.contains("the synth went away") || stage_wait::route_changed(&ended), "{ended}");
        r.stays(100);
        r.plug(true);
        ids.push(r.runs());
    }
    ids.dedup();
    assert_eq!(ids.len(), 3, "three runs: {ids:?}");
}

#[test]
fn runner_stops_on_disconnect_before_a_stage_frame_and_respects_panic() {
    for extra in [false, true] {
        let mut r = rig(&format!("port-before-frame-{extra}"));
        r.plug(true);
        poll_until(&mut r.sw, |_| r.engine.status().mode_detected);
        let before = r.engine.live_patch();
        r.sw.choose(StageMode::Chirp, Instant::now());
        let id = r.runs();
        poll_until(&mut r.sw, |_| r.engine.policy_status().is_some());
        r.plug(false);
        // No Stage poll until the runner independently stops.
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(why) = r.server.window_policy_ended(&id) {
                assert!(stage_wait::route_changed(&why), "{why}");
                break;
            }
            assert!(Instant::now() < until, "Chirp stayed active across the route change");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(r.engine.live_patch().diff(&before).count(), 0);
        if extra { r.engine.stop_and_panic(); }
        r.sw.poll(Instant::now());
        r.plug(true);
        if extra {
            assert_eq!(r.sw.mode(), StageMode::Off);
            r.stays(150);
        } else {
            assert_ne!(id, r.runs());
        }
    }
}

/// What ends a wait: Off, a PANIC, the window closing and Stage left, and another mode, which then waits
/// in its place. Seen failing with the PANIC not looked at (nothing was said), with `choose` leaving the
/// wait at Off, and with `close` leaving it (the switch still waited after either). A mode that runs
/// goes on when Stage is left.
#[test]
fn a_person_who_chose_otherwise_gets_no_mode_when_the_synth_is_back() {
    for how in ["off", "panic", "close", "leave"] {
        for lost in [false, true] {
            let mut r = rig(&format!("{how}-{lost}"));
            if lost {
                r.plug(true);
                r.sw.choose(StageMode::Chirp, Instant::now());
                r.runs();
                r.plug(false);
            } else {
                r.sw.choose(StageMode::Chirp, Instant::now());
            }
            r.waits();
            match how {
                "off" => drop(r.sw.choose(StageMode::Off, Instant::now())),
                "close" => r.sw.close(),
                "leave" => assert_eq!(r.sw.leave(Instant::now()).as_deref(), Some("Chirp waits no more for the synth: Stage was left")),
                _ => {
                    r.engine.stop_and_panic();
                    let said = r.sw.poll(Instant::now());
                    assert_eq!((said.as_deref(), r.sw.problem()), (Some("Stage switch: Chirp was ended by a PANIC"), None));
                }
            }
            assert_eq!((r.sw.mode(), r.sw.waits_for()), (StageMode::Off, None), "{how}");
            r.plug(true);
            poll_until(&mut r.sw, |_| r.engine.status().mode_detected);
            r.stays(200);
        }
    }
    let mut r = rig("other");
    r.sw.choose(StageMode::Chirp, Instant::now());
    r.waits();
    r.sw.choose(StageMode::Weird, Instant::now());
    r.waits();
    r.plug(true);
    r.runs();
    poll_until(&mut r.sw, |_| r.engine.policy_status().is_some());
    assert_eq!(r.sw.leave(Instant::now()), None);
    assert_eq!((r.engine.policy_status().map(|p| p.name), r.sw.mode()), (Some("weird".to_string()), StageMode::Weird));
}

/// The level guard sent its own PANIC before Stage saw the input go away.
/// A second PANIC in that same interval still cancels automatic recovery.
#[test]
fn a_panic_after_the_guard_but_before_the_next_frame_cancels_chirp_recovery() {
    for extra in [false, true] {
        let mut r = rig(&format!("chirp-guard-{extra}"));
        r.plug(true);
        r.sw.set_character("Bright");
        r.sw.choose(StageMode::Chirp, Instant::now());
        let id = r.runs();
        poll_until(&mut r.sw, |_| r.engine.policy_status().is_some());
        let before = r.engine.panic_count();
        r.cut.store(true, Ordering::SeqCst);
        // Do not poll the switch until the job and both stop requests are over.
        let until = Instant::now() + Duration::from_secs(5);
        let why = loop {
            if let Some(why) = r.server.window_policy_ended(&id) {
                break why;
            }
            assert!(Instant::now() < until, "the guard never stopped Chirp");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(why.contains("nothing hears the synth on"), "{why}");
        assert_eq!(r.engine.panic_count(), before + 1);
        if extra {
            r.engine.stop_and_panic();
        }
        r.sw.poll(Instant::now());
        r.plug(false);
        r.sw.poll(Instant::now());
        r.cut.store(false, Ordering::SeqCst);
        r.plug(true);
        if extra {
            poll_until(&mut r.sw, |_| r.engine.status().mode_detected);
            r.stays(250);
            assert_eq!((r.sw.mode(), r.sw.waits_for()), (StageMode::Off, None));
        } else {
            assert_ne!(id, r.runs());
            assert_eq!(r.sw.mode(), StageMode::Chirp);
        }
    }
}

/// The synth is switched off: its sound stops at once, which ends Vocoder, and its port is missed
/// later. The mode waits all the same. A run that ended so with the synth still there reads Off, and
/// so does one a PANIC followed. Seen failing with `lost` never set: the switch stayed Off; and with
/// its panics not looked at: Vocoder waited after the PANIC.
#[test]
fn a_run_that_loses_the_sound_before_the_synth_waits_for_it() {
    for (gone, panics) in [(true, false), (false, false), (true, true)] {
        let mut r = rig(&format!("sound-{gone}-{panics}"));
        r.plug(true);
        r.sw.choose(StageMode::Vocoder, Instant::now());
        r.runs();
        r.cut.store(true, Ordering::SeqCst);
        let said = poll_until(&mut r.sw, |s| s.run().is_none());
        assert!(said.iter().any(|n| n.starts_with("Stage switch: Vocoder stopped: ")), "{said:?}");
        assert_eq!(r.sw.mode(), StageMode::Off);
        assert!(r.sw.problem().is_some() && r.sw.watches());
        if panics {
            r.engine.stop_and_panic();
        }
        if gone {
            r.plug(false);
        }
        r.sw.poll(Instant::now());
        if gone && !panics {
            r.waits();
            assert_eq!((r.sw.mode(), r.sw.problem()), (StageMode::Vocoder, None));
            r.cut.store(false, Ordering::SeqCst);
            r.plug(true);
            r.runs();
        } else {
            r.sw.poll(Instant::now() + LOST_LOOK);
            assert_eq!((r.sw.mode(), r.sw.waits_for()), (StageMode::Off, None));
            assert!(!r.sw.watches(), "nothing is left to look for");
        }
    }
}

/// An agent takes control while the mode waits: the synth's return takes it from nobody, and the
/// mode starts once the agent has let go, or when the person chooses it again. Seen failing with the
/// holder not looked at: Chirp ran while the agent had control.
#[test]
fn a_mode_that_waited_takes_the_synth_from_no_agent() {
    let agent = Claimant { id: 9, label: "an agent".into() };
    for again in [false, true] {
        let mut r = rig(&format!("agent-{again}"));
        r.sw.choose(StageMode::Chirp, Instant::now());
        r.waits();
        r.engine.claim_control(&agent, true, Duration::ZERO).unwrap();
        r.plug(true);
        poll_until(&mut r.sw, |s| matches!(s.waits_for(), Some(WaitsFor::Agent(_))));
        assert_eq!(r.sw.waits_for(), Some(&WaitsFor::Agent("an agent".into())));
        r.stays(200);
        if again {
            // As `start_stage_mode` does it.
            r.sw.choose(StageMode::Chirp, Instant::now());
            r.engine.window_took_control("Stage switch: Chirp");
        } else {
            r.engine.release_control(agent.id);
        }
        r.runs();
    }
}
