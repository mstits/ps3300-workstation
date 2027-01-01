//! A knob the player turns on the synth while an agent's job moves it, and what they keep as it is
//! while a run writes it: what the job writes, what reaches the synth and what the stop puts back.

use super::*;
use crate::control::Claimant;
use ps3300_core::hands::Hold;
use ps3300_core::keep::Pin;

const LEFT: CcTarget = CcTarget::Panel(0);
const RESO: (CcTarget, u8) = (LEFT, panel::RESO_1);
const ATTACK: (CcTarget, u8) = (LEFT, panel::EM_ATTACK);

fn agent() -> Claimant {
    Claimant { id: 7, label: "an agent".into() }
}

/// The run writes `cutoff` and moves RESO 1 along with it, and a tick goes by.
fn writes(r: &mut Rig, run: RestoreTicket, cutoff: u8) {
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, cutoff), (RESO.0, RESO.1, cutoff / 2)], &[]).unwrap();
    r.run_tick();
}

fn on_synth(r: &Rig, (target, cc): (CcTarget, u8)) -> u8 {
    r.synth.image.patch().get(target, cc)
}

/// A cutoff turned on the synth while an agent's run sweeps it is the player's until the run ends:
/// the run writes everything else, the synth gets no more of its cutoff, the stop leaves it, and it
/// is said in the log. With nobody at the knob, what comes back of the run's own writes, up to 200
/// ms late, takes nothing.
#[test]
fn a_knob_on_the_synth_takes_its_control_from_an_agents_run() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    let was = r.live(RESO);
    let work = r.e.begin_work(&agent());
    let run = r.e.arm_restore();
    let mut echoes: VecDeque<u8> = VecDeque::new();
    for k in 0..120u8 {
        writes(&mut r, run, 60 + (k % 40));
        echoes.push_back(on_synth(&r, CUTOFF));
        if echoes.len() > 20 {
            r.arrives(vec![0xB0, CUTOFF.1, echoes.pop_front().unwrap()]);
        }
        assert!(r.e.read(|s| s.hands.kept().is_empty()), "tick {k}: an echo is no hand");
    }

    let (lines, _guard) = WarnLines::capture_every_level();
    r.knob(CUTOFF, 20);
    r.run_tick();
    let sent = r.w.sent.len();
    for k in 0..40u8 {
        writes(&mut r, run, 60 + k);
        assert_eq!((r.live(CUTOFF), on_synth(&r, CUTOFF)), (20, 20), "tick {k}");
        assert_eq!(on_synth(&r, RESO), (60 + k) / 2, "the rest of the run goes on");
    }
    assert!(!r.w.sent[sent..].iter().any(|m| m[..] == [0xB0, CUTOFF.1, m[m.len() - 1]]), "no cutoff was sent");
    let held = r.e.read(|s| s.hands.kept());
    assert_eq!(held.iter().map(|h| (h.name(), h.by)).collect::<Vec<_>>(), [("panel_1.cutoff".to_string(), Hold::Taken)]);
    let said = |what: &str| lines.lines().iter().filter(|l| l.contains(what)).count();
    assert_eq!(said("panel_1.cutoff turned on the synth during an agent's job"), 1);
    assert_eq!(said("a running job did not move panel_1.cutoff, which the person took"), 1, "{:?}", lines.lines());

    let (done, _) = r.e.finish_restore(run).unwrap();
    r.run(3);
    assert_eq!((on_synth(&r, CUTOFF), on_synth(&r, RESO)), (20, was), "the knob stays and the rest goes back: {done:?}");
    assert!(!r.e.read(|s| s.hands.kept().is_empty()), "the job is still under way");
    drop(work);
    r.run(2);
    assert!(r.e.read(|s| s.hands.kept().is_empty()), "over with the job");
    r.agrees("after the job");
}

/// The value the player left is the very one the run last wrote, so nothing in the numbers tells
/// the knob from the run: the stop still leaves it.
#[test]
fn a_knob_left_where_the_run_was_stays_at_the_stop() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    let _work = r.e.begin_work(&agent());
    let run = r.e.arm_restore();
    (0..10).for_each(|_| writes(&mut r, run, 100));
    r.knob(CUTOFF, 30);
    r.run_tick();
    r.knob(CUTOFF, 100);
    r.run_tick();
    r.e.finish_restore(run).unwrap();
    r.run(3);
    assert_eq!(on_synth(&r, CUTOFF), 100);
}

/// A run nobody but the player started takes no knob for theirs: inside the echo window its writes
/// go on as before.
#[test]
fn a_run_of_the_players_own_goes_on() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    let run = r.e.arm_restore();
    for k in 0..10 {
        writes(&mut r, run, 60 + k);
    }
    r.knob(CUTOFF, 20);
    r.run_tick();
    writes(&mut r, run, 80);
    assert_eq!(r.live(CUTOFF), 80);
    assert!(r.e.read(|s| s.hands.kept().is_empty()));
}

/// A control that a phrase carries turns on, under an agent's run and under the player's own: a knob
/// comes through inside the echo window and is not taken from the run, what comes back of the run's
/// own writes up to 200 ms late does not, and the stop puts back what the sound had there.
#[test]
fn a_knob_on_what_a_phrase_carries_is_the_runs_and_the_sound_comes_back() {
    for agents in [true, false] {
        let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
        let was = [CUTOFF, RESO].map(|c| r.live(c));
        let _work = agents.then(|| r.e.begin_work(&agent()));
        let run = r.e.arm_restore();
        r.e.ride(run, vec![CUTOFF]);
        let mut echoes: VecDeque<u8> = VecDeque::new();
        for k in 0..120u8 {
            writes(&mut r, run, 60 + (k % 40));
            assert_eq!(r.live(CUTOFF), 60 + (k % 40), "tick {k}: an echo came through");
            echoes.push_back(on_synth(&r, CUTOFF));
            if echoes.len() > 20 {
                r.arrives(vec![0xB0, CUTOFF.1, echoes.pop_front().unwrap()]);
            }
        }
        r.knob(CUTOFF, 20);
        r.run_tick();
        assert_eq!(r.live(CUTOFF), 20, "agent {agents}: the knob did not come through");
        assert!(r.e.read(|s| s.hands.kept().is_empty()), "it was taken from the run");
        // The phrase goes on around it, and the knob is turned once more before the stop.
        writes(&mut r, run, 30);
        assert_eq!(on_synth(&r, CUTOFF), 30);
        r.knob(CUTOFF, 11);
        r.run_tick();
        let (done, _) = r.e.finish_restore(run).unwrap();
        r.run(3);
        assert_eq!([CUTOFF, RESO].map(|c| on_synth(&r, c)), was, "agent {agents}: {done:?}");
        assert!(r.e.read(|s| s.ridden().is_empty()), "over with the run");
        r.agrees("after the run");
    }
}

/// The stop puts back what the sound had under a knob turned on the synth, whatever the run had
/// written there by then, and leaves an edit made in the app, as it does without a phrase.
#[test]
fn a_turn_on_the_synth_goes_back_at_the_stop_and_an_edit_in_the_app_stays() {
    enum Does {
        Run(u8),
        Knob(u8),
        Edit(u8),
        /// The policy is swapped for one with no phrase, which writes something else.
        Swap,
    }
    use Does::{Edit, Knob, Run, Swap};
    for (case, does, stays) in [
        ("a knob after the run wrote there", vec![Run(45), Knob(20), Run(30)], None),
        ("a knob before the run wrote there", vec![Knob(20), Run(30)], None),
        ("a knob alone", vec![Knob(20)], None),
        ("an edit", vec![Run(45), Edit(20), Run(30)], Some(20)),
        ("an edit to where the knob had been", vec![Run(45), Knob(20), Run(30), Edit(20), Run(31)], Some(20)),
        ("a knob, and an edit over it", vec![Run(45), Knob(20), Edit(50), Run(30)], Some(50)),
        ("an edit, and a knob over it", vec![Run(45), Edit(50), Knob(20), Knob(22), Run(30)], Some(50)),
        ("a knob in a rest, and a swap", vec![Run(45), Knob(20), Swap], None),
    ] {
        let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
        let own = r.live(CUTOFF);
        assert!(![20, 30, 45, 50].contains(&own), "{own} tells nothing");
        let run = r.e.arm_restore();
        r.e.ride(run, vec![CUTOFF]);
        for one in does {
            match one {
                Run(v) => _ = r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, v)], &[]).unwrap(),
                Knob(v) => r.knob(CUTOFF, v),
                Edit(v) => r.edit(CUTOFF, v),
                Swap => {
                    r.e.ride(run, Vec::new());
                    r.e.write_restorable(run, &[(RESO.0, RESO.1, 30)], &[]).unwrap();
                }
            }
            // Past the time in which the run's own value could come back.
            r.run(40);
        }
        r.e.finish_restore(run).unwrap();
        r.run(3);
        let ends = stays.unwrap_or(own);
        assert_eq!((r.live(CUTOFF), on_synth(&r, CUTOFF)), (ends, ends), "{case}");
        r.agrees(case);
    }
}

/// What the player keeps as it is stays through a run and its stop, and is said once in the log.
/// Kept while the run held it somewhere else, it stands there until the stop, which gives back what
/// the player had, on the synth too. A plain undo and redo then step over the player's own edits.
#[test]
fn a_run_and_its_stop_leave_what_is_pinned() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    r.edit(ATTACK, 33);
    r.e.write(|s| s.edit("mine", |hw| hw.set(CUTOFF.0, CUTOFF.1, 77)));
    r.run(3);
    r.e.write(|s| s.keep(Pin::Attack(0)));
    let run = r.e.arm_restore();
    let (lines, _guard) = WarnLines::capture();
    for k in 0..10 {
        r.e.write_restorable(run, &[(ATTACK.0, ATTACK.1, 90 + k), (CUTOFF.0, CUTOFF.1, 90 + k)], &[]).unwrap();
        r.run_tick();
        assert_eq!((on_synth(&r, ATTACK), on_synth(&r, CUTOFF)), (33, 90 + k));
    }
    r.e.write(|s| s.keep(Pin::Control(CUTOFF.0, CUTOFF.1)));
    r.e.write_restorable(run, &[(CUTOFF.0, CUTOFF.1, 10)], &[]).unwrap();
    r.run_tick();
    assert_eq!(on_synth(&r, CUTOFF), 99, "Keep moves nothing, and nor does the run from there on");
    let (done, _) = r.e.finish_restore(run).unwrap();
    r.run(3);
    assert_eq!((on_synth(&r, ATTACK), on_synth(&r, CUTOFF)), (33, 77), "{done:?}");
    assert!(done.put_back.contains(&("panel_1.cutoff".to_string(), 99, 77)), "{done:?}");
    r.e.write(|s| s.undo());
    r.e.write(|s| s.redo());
    assert_eq!(r.live(CUTOFF), 77, "no step holds a value of the run's");
    r.run(3);
    let of_it: Vec<String> = lines.lines().into_iter().filter(|l| l.contains("keeps as it is")).collect();
    assert_eq!(of_it.len(), 2, "one line for each: {of_it:?}");
    assert!(of_it[0].contains("LEFT attack"), "{of_it:?}");
    r.agrees("after the run");
}

/// One they keep and then turn on the synth under an agent's run is theirs: the stop leaves it.
#[test]
fn a_kept_knob_turned_under_a_run_stays_at_the_stop() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    let _work = r.e.begin_work(&agent());
    let run = r.e.arm_restore();
    (0..10).for_each(|_| writes(&mut r, run, 100));
    r.e.write(|s| s.keep(Pin::Panel(0)));
    r.knob(CUTOFF, 30);
    r.run_tick();
    r.knob(CUTOFF, 100);
    r.run_tick();
    r.e.finish_restore(run).unwrap();
    r.run(3);
    assert_eq!(on_synth(&r, CUTOFF), 100, "where the run had it, and the player left it there");
}

/// A control taken from one job is open to a run that begins before the worker's next tick.
#[test]
fn a_taken_control_is_open_to_the_next_run() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    let work = r.e.begin_work(&agent());
    r.knob(CUTOFF, 33);
    r.run_tick();
    assert_eq!(r.e.read(|s| s.hands.taken_names()), ["panel_1.cutoff"]);
    drop(work);
    let run = r.e.arm_restore();
    writes(&mut r, run, 90);
    assert_eq!((r.live(CUTOFF), on_synth(&r, CUTOFF)), (90, 90));
    assert!(r.e.read(|s| s.hands.taken_names().is_empty()));
}

/// What the player shows on the synth is kept with the port's own times.
#[test]
fn a_movement_on_the_synth_is_watched() {
    let mut r = Rig::new(ps3300_core::pot_law::InUse::CURVE, 1);
    let start = r.live(CUTOFF);
    let now = r.clock.now();
    r.e.write(|s| s.watch(now));
    r.run_tick();
    for k in 1..=30u8 {
        r.knob(CUTOFF, start + k);
        r.run_tick();
    }
    let shown = r.e.write(|s| s.watched()).unwrap();
    assert_eq!(shown.paths.len(), 1);
    let path = &shown.paths[0];
    assert!(path.followed && path.name() == "panel_1.cutoff", "{path:?}");
    assert_eq!((path.points[0], *path.points.last().unwrap()), ((0, start), (shown.ms, start + 30)));
    assert_eq!(shown.ms, 300, "one report a tick from the first tick on");
}
