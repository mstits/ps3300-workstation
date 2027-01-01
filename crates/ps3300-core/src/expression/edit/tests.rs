use super::*;
use crate::expression::{EXPRESSION_EXTENSION, Lanes, Store, find};
use crate::hardware::{CcTarget, HardwarePatch};
use crate::policy::falls_short;

const LINES: [Lane; 3] = [Lane::Accent, Lane::Brightness, Lane::Pitch];

fn hum() -> Expression {
    Expression::clone(&find("Rising hum", None).unwrap())
}

fn breath() -> Expression {
    Expression::clone(&find("Breathe", None).unwrap())
}

/// What of `now` is not as it was in `was`, but for `lane`: the other lanes, the grid and the length.
fn else_changed(was: &Expression, now: &Expression, lane: Lane) -> Vec<&'static str> {
    let mut out: Vec<&str> = LINES.into_iter().filter(|&l| l != lane && was.line(l) != now.line(l)).map(Lane::word).collect();
    if lane != Lane::Rhythm && was.lanes.strikes != now.lanes.strikes {
        out.push("strikes");
    }
    if was.lanes.decay_s != now.lanes.decay_s {
        out.push("decay");
    }
    if was.frame_s != now.frame_s || LINES.iter().any(|&l| was.line(l).map(<[f64]>::len) != now.line(l).map(<[f64]>::len)) {
        out.push("the grid");
    }
    if was.seconds() != now.seconds() {
        out.push("the length");
    }
    out
}

/// The places at which `lane` differs.
fn moved(was: &Expression, now: &Expression, lane: Lane) -> Vec<usize> {
    let (a, b) = (was.line(lane).unwrap(), now.line(lane).unwrap());
    (0..a.len()).filter(|&i| a[i] != b[i]).collect()
}

/// Seen failing with the value's neighbour set too, with a value past the range let through, and with
/// every value put on the lane's steps: a file with finer ones had all of them changed.
#[test]
fn one_point_changes_that_value_and_nothing_else() {
    for (lane, to) in [(Lane::Accent, -31.5), (Lane::Brightness, 1.25), (Lane::Pitch, -3.0)] {
        let (was, mut e) = (hum(), hum());
        e.pull(lane, 40, to, 0.0).unwrap();
        assert_eq!(moved(&was, &e, lane), [40], "{lane:?}");
        assert_eq!((e.line(lane).unwrap()[40], else_changed(&was, &e, lane)), (to, vec![]));
        // What it cannot hold is refused with its size, and nothing moves.
        for far in [1000.0, -1000.0, f64::NAN] {
            let before = e.clone();
            assert!(e.pull(lane, 40, far, 0.0).is_err(), "{lane:?} {far}");
            assert_eq!(e, before);
        }
        assert!(e.pull(lane, 100_000, 0.0, 0.0).unwrap_err().contains("has no value 100000"));
    }
    let mut e = hum();
    assert_eq!(e.pull(Lane::Pitch, 3, 25.0, 0.0).unwrap_err(), "its pitch would go 25.00 semitones from the key, and a movement holds 24 either way");
    assert!(breath().pull(Lane::Pitch, 3, 1.0, 0.0).unwrap_err().contains("Breathe has no pitch"));
    assert!(e.pull(Lane::Rhythm, 0, 1.0, 0.0).is_err(), "strikes are no line");
    let was = Expression { lanes: Lanes { pitch_st: (0..9).map(|i| f64::from(i) / 7.0).collect(), ..Default::default() }, ..hum() };
    let mut e = was.clone();
    e.pull(Lane::Pitch, 4, 2.004, 0.0).unwrap();
    assert_eq!((moved(&was, &e, Lane::Pitch), e.lanes.pitch_st[4]), (vec![4], 2.0));
}

/// A line of many values gets one bend and no needle, and keeps what it does along the way. Seen failing
/// with no reach, with silence pulled along by sound, with a value let past the loudest there is, and with
/// the two ends of a round one taken for two moments.
#[test]
fn a_pulled_line_bends_and_gets_no_needle() {
    let flat = |v: f64| Expression { lanes: Lanes { level_db: vec![v; 41], ..Default::default() }, ..hum() };
    let lane = Lane::Accent;
    let (was, mut e) = (flat(-20.0), flat(-20.0));
    // 0.2 s is ten of its steps, so the tenth stands still.
    e.pull(lane, 20, -10.0, 0.2).unwrap();
    let line = e.line(lane).unwrap();
    assert_eq!((line[20], moved(&was, &e, lane)), (-10.0, (11..=29).collect()));
    assert!((0..=20).all(|k| line[20 - k] == line[20 + k]), "{line:?}");
    assert!(line[..=20].windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < 2.0), "{line:?}");
    // The vibrato on the last note goes on over the bend.
    let (was, mut e) = (hum(), hum());
    e.pull(Lane::Pitch, 110, was.lanes.pitch_st[110] + 3.0, 0.2).unwrap();
    let by: Vec<f64> = e.lanes.pitch_st.iter().zip(&was.lanes.pitch_st).map(|(now, was)| now - was).collect();
    assert!((by[110] - 3.0).abs() < 0.006 && by[100] == 0.0 && by[100..=110].windows(2).all(|w| w[1] - w[0] > 0.0 && w[1] - w[0] < 0.6), "{by:?}");

    // Sound beside a pause leaves it a pause, and what is lifted out of silence comes up smoothly.
    let mut e = flat(-20.0);
    e.lanes.level_db[10..30].fill(SILENT_DB);
    let gap = e.clone();
    e.pull(lane, 8, -5.0, 0.2).unwrap();
    assert_eq!((e.line(lane).unwrap()[8], moved(&gap, &e, lane)), (-5.0, (0..10).collect()));
    let mut e = gap.clone();
    e.pull(lane, 20, -20.0, 0.1).unwrap();
    assert_eq!((e.line(lane).unwrap()[20], moved(&gap, &e, lane)), (-20.0, (16..=24).collect()));
    // Beside the one pulled, the line stops at its loudest and at silence.
    let mut e = flat(-2.0);
    e.lanes.level_db[20] = -40.0;
    let dip = e.clone();
    e.pull(lane, 20, -10.0, 0.2).unwrap();
    assert!(e.line(lane).unwrap()[19] == 0.0 && e.check().is_ok());
    let mut e = dip;
    e.pull(lane, 20, SILENT_DB, 0.2).unwrap();
    assert!(e.line(lane).unwrap()[19] > -24.0 && e.check().is_ok());

    // Over the seam of one that goes round, its first and its last value being one moment.
    let (was, mut e) = (breath(), breath());
    let last = was.line(lane).unwrap().len() - 1;
    let to = was.line(lane).unwrap()[1] - 6.0;
    e.pull(lane, 1, to, 0.75).unwrap();
    assert_eq!(moved(&was, &e, lane), [0, 1, 2, 3, last - 1, last]);
    assert_eq!(e.line(lane).unwrap()[0], e.line(lane).unwrap()[last]);
}

/// Seen failing with only a hand that goes to the right drawing, and with the first pass over a place
/// left standing.
#[test]
fn a_stretch_drawn_anew_is_a_straight_line_between_the_two_places() {
    let (was, mut e) = (hum(), hum());
    // From 1.0 s to 0.6 s, as a hand that draws to the left does.
    e.draw(Lane::Pitch, &[(1.0, 6.0), (0.6, 2.0)]).unwrap();
    assert_eq!(else_changed(&was, &e, Lane::Pitch), Vec::<&str>::new());
    let line = e.line(Lane::Pitch).unwrap();
    assert_eq!([line[30], line[40], line[50]], [2.0, 4.0, 6.0]);
    assert!(moved(&was, &e, Lane::Pitch).iter().all(|i| (30..=50).contains(i)));
    // To 1.0 s and half the way back.
    let mut e = hum();
    e.draw(Lane::Pitch, &[(0.6, 1.0), (1.0, 1.0), (1.0, 5.0), (0.8, 5.0)]).unwrap();
    let line = e.line(Lane::Pitch).unwrap();
    assert!(line[30..40].iter().all(|v| *v == 1.0) && line[40..=50].iter().all(|v| *v == 5.0), "{line:?}");
    // A hand that stays inside one value's room sets that one, on a coarse grid too.
    let (was, mut e) = (breath(), breath());
    e.draw(Lane::Accent, &[(1.24, -30.0), (1.27, -20.0)]).unwrap();
    assert_eq!((moved(&was, &e, Lane::Accent), e.line(Lane::Accent).unwrap()[5]), (vec![5], -20.0));
    assert!(e.draw(Lane::Accent, &[(f64::NAN, 0.0), (1.0, 0.0)]).is_err());
}

/// Seen failing with the silence scaled as any other level: Smaller made the end of the hum sound.
#[test]
fn bigger_and_smaller_are_exact_and_each_others_way_back() {
    for lane in LINES {
        let (was, mut e) = (hum(), hum());
        e.scale(lane, SMALLER).unwrap();
        let small = e.clone();
        let silent = |e: &Expression, i: usize| lane == Lane::Accent && e.line(lane).unwrap()[i] <= SILENT_DB;
        e.scale(lane, BIGGER).unwrap();
        assert_eq!(else_changed(&was, &e, lane), Vec::<&str>::new(), "{lane:?}");
        for (i, (&a, &b)) in small.line(lane).unwrap().iter().zip(e.line(lane).unwrap()).enumerate() {
            assert_eq!([silent(&was, i), silent(&small, i)], [silent(&e, i); 2], "{lane:?} {i}: what is silent stays so, and nothing else becomes so");
            assert!(silent(&e, i) || (b - a * 1.5).abs() < 0.0501, "{lane:?} {i}: {a} to {b}");
        }
        // Bigger, then Smaller, is where it was, to the last bit.
        let before = e.clone();
        if e.scale(lane, BIGGER).is_ok() {
            e.scale(lane, SMALLER).unwrap();
            assert_eq!(e, before, "{lane:?}");
        }
    }
    assert_eq!(hum().line(Lane::Accent).unwrap().last(), Some(&SILENT_DB));
}

/// Seen failing with a value held to the range in place of the refusal.
#[test]
fn bigger_past_what_a_movement_holds_is_refused_and_changes_nothing() {
    let mut e = hum();
    e.scale(Lane::Pitch, BIGGER).unwrap();
    e.scale(Lane::Pitch, BIGGER).unwrap();
    let before = e.clone();
    let why = e.scale(Lane::Pitch, BIGGER).unwrap_err();
    assert!(why.starts_with("its pitch would go 24.6") && why.ends_with("a movement holds 24 either way"), "{why}");
    assert_eq!(e, before);
    e.scale(Lane::Accent, BIGGER).unwrap();
    let why = e.scale(Lane::Accent, BIGGER).unwrap_err();
    assert!(why.contains("-60 is silence already"), "{why}");
    assert!(e.scale(Lane::Accent, f64::NAN).is_err() && e.scale(Lane::Accent, 0.0).is_err());
}

/// Seen failing with the values near an end smoothed over what lies on one side of them: the first one
/// went from -27.2 to -23.1 dB.
#[test]
fn smoother_keeps_the_ends_a_slope_and_the_silence() {
    for lane in LINES {
        let (was, mut e) = (hum(), hum());
        e.smooth(lane).unwrap();
        let (a, b) = (was.line(lane).unwrap(), e.line(lane).unwrap());
        assert_eq!(else_changed(&was, &e, lane), Vec::<&str>::new());
        assert_eq!((a.first(), a.last()), (b.first(), b.last()), "{lane:?}");
        let turns = |v: &[f64]| v.windows(3).map(|w| (w[0] - 2.0 * w[1] + w[2]).abs()).sum::<f64>();
        assert!(turns(b) < 0.7 * turns(a), "{lane:?}: {} from {}", turns(b), turns(a));
        let reach = |v: &[f64]| v.iter().fold([f64::MAX, f64::MIN], |[lo, hi], &x| [lo.min(x), hi.max(x)]);
        assert!(reach(b)[0] >= reach(a)[0] && reach(b)[1] <= reach(a)[1], "{lane:?} goes further than it did");
    }
    // One pass halves the vibrato on the last note, 5.5 Hz.
    let swing = |e: &Expression| e.line(Lane::Pitch).unwrap()[100..125].iter().fold([f64::MAX, f64::MIN], |[lo, hi], &x| [lo.min(x), hi.max(x)]);
    let (was, mut e) = (swing(&hum()), hum());
    e.smooth(Lane::Pitch).unwrap();
    let now = swing(&e);
    assert!((0.4..0.65).contains(&((now[1] - now[0]) / (was[1] - was[0]))), "{was:?} to {now:?}");

    let slope: Vec<f64> = (0..30).map(|i| f64::from(i) * -0.5).collect();
    let mut e = Expression { lanes: Lanes { level_db: slope.clone(), ..Default::default() }, ..hum() };
    e.smooth(Lane::Accent).unwrap();
    assert_eq!(e.line(Lane::Accent).unwrap(), slope);
    let gap = [vec![-10.0; 10], vec![SILENT_DB; 10], vec![-10.0; 10]].concat();
    let mut e = Expression { lanes: Lanes { level_db: gap, ..Default::default() }, ..hum() };
    e.smooth(Lane::Accent).unwrap();
    assert_eq!(e.line(Lane::Accent).unwrap()[10..20], [SILENT_DB; 10], "a pause began to sound");
}

/// Seen failing with the seam left open.
#[test]
fn a_movement_that_goes_round_still_starts_over_with_no_step() {
    let closed = |e: &Expression, lane| e.line(lane).unwrap().first() == e.line(lane).unwrap().last();
    let lane = Lane::Accent;
    let last = breath().line(lane).unwrap().len() - 1;
    let mut e = breath();
    e.pull(lane, 0, -20.0, 0.0).unwrap();
    assert_eq!((closed(&e, lane), moved(&breath(), &e, lane)), (true, vec![0, last]));
    e.pull(lane, last, -8.0, 0.0).unwrap();
    assert!(closed(&e, lane) && e.line(lane).unwrap()[0] == -8.0);
    e.draw(lane, &[(0.0, -30.0), (5.0, -3.0)]).unwrap();
    assert!(closed(&e, lane), "drawn from end to end");
    e.smooth(lane).unwrap();
    e.scale(lane, SMALLER).unwrap();
    assert!(closed(&e, lane) && e.check().is_ok());
    // One that is played once keeps two ends of its own.
    let mut e = hum();
    e.pull(Lane::Pitch, 0, 1.0, 0.0).unwrap();
    assert_eq!(moved(&hum(), &e, Lane::Pitch), [0]);
}

/// Seen failing with the neighbours not looked at, for a new strike and for a moved one, and with the
/// end following the last strike.
#[test]
fn strikes_stay_in_order_apart_and_inside() {
    let (was, mut e) = (hum(), hum());
    assert_eq!(e.lanes.strikes, [0.0, 0.72, 1.42]);
    assert_eq!(e.add_strike(1.0), Ok(2));
    assert_eq!(e.lanes.strikes, [0.0, 0.72, 1.0, 1.42]);
    assert_eq!(e.add_strike(0.82), Ok(2), "as near as they may stand");
    let before = e.clone();
    let why = e.add_strike(0.75).unwrap_err();
    assert_eq!((why.as_str(), &e), ("there is a strike at 0.72 s already, and two stand at least 0.1 s apart", &before));
    assert!(e.add_strike(99.0).unwrap_err().contains("outside the movement") && e.add_strike(f64::NAN).is_err());
    e.take_out_strike(2).unwrap();
    // A strike pushed against its neighbour stops short of it.
    assert_eq!(e.move_strike(1, 5.0), Ok(0.9));
    assert_eq!(e.move_strike(1, -5.0), Ok(0.1));
    assert_eq!(e.move_strike(3, 99.0), Ok(was.seconds()));
    assert_eq!(e.move_strike(0, -1.0), Ok(0.0));
    assert!(e.move_strike(9, 1.0).is_err() && e.take_out_strike(9).is_err() && e.move_strike(0, f64::NAN).is_err());
    assert_eq!((else_changed(&was, &e, Lane::Rhythm), e.check()), (vec![], Ok(())));

    // With no line in it the last strike says where it ends, and moving it does not move the end.
    let taps = Expression { lanes: Lanes { strikes: vec![0.0, 0.5, 1.0], decay_s: Some(0.4), ..Default::default() }, ..hum() };
    type Edit = fn(&mut Expression) -> Result<(), String>;
    let edits: [Edit; 3] = [|e| e.move_strike(2, 0.7).map(drop), |e| e.take_out_strike(2), |e| e.add_strike(1.2).map(drop)];
    for edit in edits {
        let mut e = taps.clone();
        edit(&mut e).unwrap();
        assert_eq!((e.seconds(), e.check()), (taps.seconds(), Ok(())));
    }
    let mut one = Expression { lanes: Lanes { strikes: vec![0.3], ..Default::default() }, ..hum() };
    assert!(one.take_out_strike(0).unwrap_err().contains("nothing would be left"));
}

/// 2,000 actions in no order leave a movement a run takes, on the grid it had. Seen failing with the
/// range check in `each` left out.
#[test]
fn any_row_of_actions_leaves_a_movement_that_can_be_played() {
    for mut e in [hum(), breath()] {
        let mut seed = 9_301u64;
        let mut roll = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let mut refused = 0;
        for step in 0..2_000 {
            let lane = LINES[roll(3) as usize];
            let (a, b) = (roll(600) as f64 / 100.0, roll(600) as f64 / 100.0);
            let (u, v) = (roll(700) as f64 / 10.0 - 65.0, roll(700) as f64 / 10.0 - 65.0);
            let was = e.clone();
            let what = roll(9);
            let done = match what {
                0 => e.pull(lane, (a * 20.0) as usize, u, b / 4.0),
                1 | 2 => e.draw(lane, &[(a, u / 10.0), (b, v / 10.0)]),
                3 => e.smooth(lane),
                4 => e.scale(lane, BIGGER),
                5 => e.scale(lane, SMALLER),
                6 => e.add_strike(a).map(drop),
                7 => e.move_strike((b * 2.0) as usize, a).map(drop),
                _ => e.take_out_strike((b * 2.0) as usize),
            };
            refused += usize::from(done.is_err());
            assert_eq!(e.check(), Ok(()), "step {step}, action {what}");
            let own = if what >= 6 { Lane::Rhythm } else { lane };
            assert_eq!(else_changed(&was, &e, own), Vec::<&str>::new(), "step {step}, action {what} on {lane:?}");
            assert!(done.is_ok() || e == was, "step {step}: refused and changed all the same");
        }
        assert!((200..1_500).contains(&refused), "{refused} of 2000 were refused, so little was tried");
    }
}

/// Seen failing with each change under the mouse kept as a step of its own, with the check in
/// `Draft::change` left out, and with each change under the mouse made of the one before it: a hand that
/// came back had pulled the line out of shape on its way.
#[test]
fn a_drag_is_one_step_back_and_the_way_back_is_exact() {
    let mut d = Draft::new(find("Rising hum", None).unwrap());
    assert!(!d.changed() && !d.can_undo() && !d.undo() && !d.redo());
    d.change(|e| e.smooth(Lane::Pitch)).unwrap();
    let smooth = d.now().clone();
    let path: Vec<(f64, f64)> = (0..30).map(|i| (f64::from(i) * 0.02, 2.0)).collect();
    d.take_hold();
    for so_far in 2..=30 {
        d.change(|e| e.draw(Lane::Pitch, &path[..so_far])).unwrap();
    }
    assert!(d.let_go());
    let drawn = d.now().clone();
    assert!(d.undo() && *d.now() == smooth, "the whole drag goes at once");
    assert!(d.undo() && !d.changed() && !d.can_undo());
    assert!(d.redo() && d.redo() && *d.now() == drawn && !d.redo());
    // A press that moved nothing, a refused action and one that leaves all as it was are no steps.
    d.take_hold();
    assert!(!d.let_go());
    // Nor is a hand that goes up, down and back to where it took the line.
    d.take_hold();
    for to in [3.0, 9.0, -4.0, drawn.lanes.pitch_st[50]] {
        d.change(|e| e.pull(Lane::Pitch, 50, to, 0.1)).unwrap();
    }
    assert!(*d.now() == drawn && !d.let_go());
    // Whatever is done to it, what no run would take does not get in.
    let by_force = |e: &mut Expression| {
        e.lanes.pitch_st[0] = 99.0;
        Ok(())
    };
    assert!(d.change(by_force).is_err() && *d.now() == drawn, "what no run would take got in");
    assert!(d.change(|e| e.pull(Lane::Pitch, 0, 99.0, 0.0)).is_err());
    d.change(|e| e.pull(Lane::Pitch, 0, 2.0, 0.0)).unwrap();
    assert!(d.undo() && *d.now() == smooth);
    // An undo with the mouse down takes the drag back.
    d.take_hold();
    d.change(|e| e.pull(Lane::Pitch, 0, 5.0, 0.0)).unwrap();
    assert!(d.undo() && *d.now() == smooth && !d.let_go());
    // Another change after a step back leaves nothing to go on to.
    d.change(|e| e.scale(Lane::Accent, SMALLER)).unwrap();
    assert!(!d.can_redo());
    assert_eq!((d.opened(), d.named("My hum").name.as_str()), (&hum(), "My hum"));
    assert_eq!(d.named("My hum").made_from, "Rising hum, changed by hand");
}

/// Seen failing with `save` in its place, which wrote over the first, and with the names not looked at,
/// which took the app's own.
#[test]
fn a_kept_movement_is_never_written_over() {
    let dir = std::env::temp_dir().join(format!("ps3300-expressions-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Store::new(dir.clone());
    let mut d = Draft::new(find("Rising hum", None).unwrap());
    d.change(|e| e.scale(Lane::Pitch, SMALLER)).unwrap();
    let path = store.save_new(&d.named("My hum")).unwrap();
    let first = std::fs::read(&path).unwrap();
    d.change(|e| e.smooth(Lane::Pitch)).unwrap();
    for taken in ["My hum", "my HUM", "Rising hum", "breathe"] {
        assert!(store.save_new(&d.named(taken)).unwrap_err().contains("already"), "{taken}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), first);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    assert!(store.save_new(&d.named("../out")).unwrap_err().contains("letters, digits"));
    // What was kept reads back as it was drawn.
    store.save_new(&d.named("My hum 2")).unwrap();
    assert_eq!(*find("My hum 2", Some(&store)).unwrap(), d.named("My hum 2"));
    assert!(dir.join(format!("My hum 2{EXPRESSION_EXTENSION}")).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The hum's own top is inside what COARSE and FINE reach, and half as much again is not. Seen
/// failing with a panel that is switched off counted.
#[test]
fn what_the_sound_cannot_follow_is_named_where_it_happens() {
    use crate::cc::{mixer, panel};
    let mut live = HardwarePatch::default();
    for p in 0..3 {
        live.set(CcTarget::Mixer, mixer::CH_ON[p], 127);
        live.set(CcTarget::Panel(p as u8), panel::DLPF_CUTOFF, 60);
    }
    let short = |e: &Expression, lane, live: &HardwarePatch| falls_short(e, lane, 1.0, live, 60).iter().filter(|s| **s).count();
    let mut e = hum();
    assert_eq!([Lane::Accent, Lane::Brightness, Lane::Pitch].map(|l| short(&e, l, &live)), [0, 0, 0]);
    e.scale(Lane::Pitch, BIGGER).unwrap();
    let flags = falls_short(&e, Lane::Pitch, 1.0, &live, 60);
    let past: Vec<bool> = e.line(Lane::Pitch).unwrap().iter().map(|v| v.abs() > 7.9).collect();
    assert!(past.iter().any(|p| *p) && flags == past, "7.9 semitones is as far as COARSE and FINE go");
    assert!(falls_short(&e, Lane::Pitch, 0.5, &live, 60).iter().all(|s| !s), "at half the depth it is inside");
    // A low-pass that is open already cannot open further.
    live.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, 127);
    let open = short(&hum(), Lane::Brightness, &live);
    assert!(open > 20, "{open}");
    live.set(CcTarget::Mixer, mixer::CH_ON[1], 0);
    assert_eq!(short(&hum(), Lane::Brightness, &live), 0, "CENTER is switched off, so nothing is missed");
    assert!(falls_short(&breath(), Lane::Pitch, 1.0, &live, 60).is_empty());
}
