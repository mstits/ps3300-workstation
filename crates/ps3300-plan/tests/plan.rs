//! A whole plan against Python's of the two synthetic clips: what follows Python's own fits, then
//! the clip planned from end to end.
//!
//! `examples/plan_parity.rs` makes the same comparisons on any number of clips.

mod support;
#[path = "support/beside.rs"]
mod beside;
#[path = "support/plans.rs"]
mod plans;

use beside::{Beside, LEVEL_BAR, over};
use ps3300_plan::analysis::Class;
use ps3300_plan::laws::{self, CENTER, LEFT, Laws};
use ps3300_plan::plan::{self, Plan};
use support::Reference;

const CLIPS: [&str; 2] = ["synthetic", "hiss"];

#[test]
fn what_follows_the_fits_is_python_s() {
    let laws = Laws::measured();
    for name in CLIPS {
        let reference = Reference::fixture(name);
        let saved = plans::plan(laws, &reference);
        let power = plan::predicted_power(&saved.classes, &saved.voiced, &reference.table("target"));
        for (i, (got, want)) in power.iter().zip(&saved.power).enumerate() {
            assert!((got - want).abs() <= 1e-12 * want, "{name}, frame {i}: {got} against {want}");
        }
        let gain_db = plan::common_gain(laws, &saved.classes, &saved.voiced, &saved.power);
        assert!((gain_db - saved.gain_db).abs() < 1e-9, "{name}: {gain_db} against {}", saved.gain_db);
        assert_eq!(plan::mixer(laws, &saved.classes, &saved.voiced, &saved.noise, saved.gain_db), saved.mixer, "{name}");
    }
}

#[test]
fn the_loudest_voiced_frame_fits_under_mixer_value_90() {
    let laws = Laws::measured();
    let reference = Reference::fixture("synthetic");
    let mut saved = plans::plan(laws, &reference);
    let frame = saved.voiced_frames().iter().position(|&on| on).expect("a voiced frame") + 5;
    let highest = |plan: &Plan, gain_db: f64| {
        let mixer = plan::mixer(laws, &plan.classes, &plan.voiced, &plan.noise, gain_db);
        [mixer[0][frame], mixer[1][frame]].map(|cc| cc.expect("a voiced frame sounds"))
    };
    // LEFT's level is control 7 and CENTER's 6. Either one, far over the rest, brings the gain down.
    for (control, panel) in [(7, 0), (6, 1)] {
        let as_it_was = saved.voiced.controls.row(frame)[control];
        saved.voiced.controls.row_mut(frame)[control] = 40.0;
        let gain_db = plan::common_gain(laws, &saved.classes, &saved.voiced, &saved.power);
        assert_eq!(highest(&saved, gain_db)[panel], 90);
        saved.voiced.controls.row_mut(frame)[control] = as_it_was;
    }
}

#[test]
fn a_noise_that_sounds_never_shuts_its_panel_and_one_without_a_level_does() {
    let laws = Laws::measured();
    let mut saved = plans::plan(laws, &Reference::fixture("synthetic"));
    // Frames 5 and 6 are noise on RIGHT and on CENTER.
    for (frame, level_db) in [(5, -70.0), (6, f64::NAN)] {
        saved.noise.right_level_db[frame] = level_db;
        saved.noise.center_level_db[frame] = level_db;
    }
    let mixer = plan::mixer(laws, &saved.classes, &saved.voiced, &saved.noise, saved.gain_db);
    assert_eq!([mixer[1][5], mixer[2][5]], [Some(4); 2]);
    assert_eq!([mixer[1][6], mixer[2][6]], [None; 2]);
}

/// The synthetic clips planned here, each beside Python's plan of it.
fn planned(name: &str) -> (Plan, Plan) {
    let laws = Laws::measured();
    let reference = Reference::fixture(name);
    let ours = plan::plan_clip(laws, &reference.samples, reference.sr, &mut |_| true).expect("a plan");
    (ours, plans::plan(laws, &reference))
}

#[test]
fn a_clip_is_planned_as_python_plans_it() {
    let laws = Laws::measured();
    for name in CLIPS {
        let (ours, theirs) = planned(name);
        let beside = Beside::of(laws, &ours, &theirs);
        eprintln!("{name}: {beside:?}");
        assert_eq!(ours.classes, theirs.classes, "{name}");
        assert_eq!((&ours.noise_alone, &ours.noise_over), (&theirs.noise_alone, &theirs.noise_over), "{name}");
        assert_eq!(ours.voiced.keys, theirs.voiced.keys, "{name}");
        assert_eq!(ours.noise.center_key, theirs.noise.center_key, "{name}");
        assert_eq!((&ours.noise.right_on, &ours.noise.center_on), (&theirs.noise.right_on, &theirs.noise.center_on), "{name}");
        assert_eq!((&ours.noise.kind, &ours.noise.shape), (&theirs.noise.kind, &theirs.noise.shape), "{name}");
        assert!(over(beside.voice_cost) < 1.0 && over(beside.noise_cost) < 1.0, "{name}: {beside:?}");
        assert!(beside.voice_gap.rms() < LEVEL_BAR && beside.noise_gap.rms() < LEVEL_BAR, "{name}: {beside:?}");
        // Every knob within 0.02 and every level within 0.5 dB in 95 frames of 100. A fit is a search,
        // and a last bit can end it at other controls that make the same sound. Those pass where the
        // fit costs no more than Python's.
        let dearer = |control: &String| {
            let of_noise = control.starts_with("RIGHT") || control.starts_with("breath");
            over(if of_noise { beside.noise_cost } else { beside.voice_cost }) > 0.1
        };
        let astray: Vec<String> = beside.under(0.95).into_iter().filter(dearer).collect();
        assert_eq!(astray, Vec::<String>::new(), "{name}: {beside:?}");
        hold_whole_steps(laws, &ours);
    }
}

/// Every control of a voiced frame is one the synth can hold: a whole step of its 7-bit range.
fn hold_whole_steps(laws: &Laws, plan: &Plan) {
    for i in (0..plan.frames).filter(|&i| plan.classes[i] == Class::Voiced) {
        let (fit, key) = (&plan.voiced, f64::from(plan.voiced.keys[i]));
        let cutoffs = [(LEFT, fit.left_corner_hz(i)), (CENTER, fit.center_corner_hz(i))];
        let cutoffs = cutoffs.map(|(panel, hz)| laws.cutoff_knob(panel, hz, key));
        for knob in fit.left_knobs(i).iter().chain(fit.center_knobs(i)).chain(&cutoffs) {
            let steps = knob * 127.0;
            // The low-pass opens no further than the range it was measured over.
            let at_an_end = laws::CUTOFF_RANGE.iter().any(|end| (knob - end).abs() < 1e-9);
            assert!((steps - steps.round()).abs() < 1e-6 || at_an_end, "frame {i}: {steps} steps");
        }
    }
}
