//! What the page says of a sentence that the Mac made late.

use egui_kittest::kittest::NodeT;

use super::*;

const LINE: &str = "The Mac was busy, so part came late. Close other apps, then";

/// As one was on a Mac that built software while the synth spoke.
pub(super) const BUSY: SayTiming =
    SayTiming { late_wakes: 3, worst_wake_ms: 61.4, changes_late: 25, worst_change_ms: 71.0, frames_passed_over: 5, said_s: 1.7 };

/// Seen failing with the figures left out of the run's status, and with none kept once it is over.
#[test]
fn a_late_sentence_says_so_and_offers_it_again() {
    let mut p = Page::open("late");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
    p.engine.hold_worker(Duration::from_millis(70)).unwrap();
    assert!(!p.says(LINE), "it is not over");
    p.until("it is over and was late", |p| p.live().is_some_and(|l| !l.playing) && p.says(LINE));
    let said = p.live().unwrap().phrases;
    p.press("Say it again");
    p.until("it is said again", |p| p.live().is_some_and(|l| l.phrases > said));
    p.until("a sentence that plays has no such line", |p| !p.says(LINE));

    p.engine.hold_worker(Duration::from_millis(70)).unwrap();
    p.until("it was late once more", |p| p.says(LINE));
    p.press("Stop");
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
    assert!(p.says(LINE), "it stands once the sentence is over");
    p.press("Say it again");
    p.until("it starts again", |p| p.live().is_some());
    p.press("Stop");
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
}

/// Another one is chosen: what was said of the last is not this one's.
#[test]
fn what_was_late_is_not_said_of_another_one() {
    let mut p = Page::open("late-other");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
    p.engine.hold_worker(Duration::from_millis(70)).unwrap();
    p.until("it was late", |p| p.says(LINE));
    p.press("Stop");
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
    assert!(p.says(LINE));
    p.choose("Fresh bread");
    assert!(!p.says(LINE));
}

/// Another one is chosen while the late one still waits for the key, after Stop and after Call was opened.
/// Seen failing with the figures of the run taken whatever is chosen when it ends.
#[test]
fn one_that_was_late_and_ends_is_not_the_one_chosen_meanwhile() {
    let mut said_of_another = Vec::new();
    for by_call in [false, true] {
        let mut p = Page::open(if by_call { "late-call-other" } else { "late-stop-other" });
        p.press("Black cat");
        p.press("Hear it");
        p.until("it runs", |p| p.live().is_some());
        p.synth.play_key(67, true);
        p.until("a key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(67)));
        p.engine.hold_worker(Duration::from_millis(70)).unwrap();
        p.until("the wake was counted", |p| p.live().is_some_and(|l| l.timing.late_wakes > 0));
        if by_call {
            p.hub.set_call_private(false);
        } else {
            p.press("Stop");
        }
        p.until("it waits for the lift", |p| p.live().is_some_and(|l| l.waits_for_the_lift));
        p.choose("Fresh bread");
        p.synth.play_key(67, false);
        p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
        if p.h.state().stage_switch.sentence_timing().is_some() || p.says(LINE) {
            said_of_another.push(if by_call { "after Call" } else { "after Stop" });
        }
        // They are the figures of this one still.
        p.choose("Black cat");
        assert!(p.h.state().stage_switch.sentence_timing().is_some_and(|t| t.late_wakes > 0) && p.says(LINE), "by Call: {by_call}");
    }
    assert_eq!(said_of_another, Vec::<&str>::new());
}

/// The button is shut while Hear it is: Call is open here.
#[test]
fn say_it_again_is_shut_while_hear_it_is() {
    let no = NotReady { why: "Mute Call first, so that nobody on a call hears this.".into(), mute_call: true, ..Default::default() };
    for (ready, shut) in [(Ok(()), false), (Err(no), true)] {
        let h = picture(crate::app::MIN_WINDOW, View { timing: Some(BUSY), ready, ..view(Stands::Idle) });
        for label in ["Hear it", "Say it again"] {
            assert_eq!(h.get_by_label(label).accesskit_node().is_disabled(), shut, "{label}");
        }
    }
}

/// Details has the figures in words, and says so when nothing was late.
#[test]
fn details_says_how_late_the_last_one_was() {
    let calm = SayTiming { said_s: 1.7, ..Default::default() };
    assert_eq!(last_time(&calm), "Last time: nothing was late.");
    assert_eq!(
        last_time(&BUSY),
        "Last time: 3 late moments, the longest 61 ms. 25 changes reached the synth late. The app skipped 50 ms of it to keep time."
    );
    assert_eq!(last_time(&SayTiming { frames_passed_over: 2, ..calm }), "Last time: the app skipped 20 ms of it to keep time.");
    for (timing, line) in [(Some(calm), true), (None, false)] {
        let mut h = picture(crate::app::DEFAULT_WINDOW, View { timing, ..view(Stands::Idle) });
        assert!(h.query_by_label_contains("The Mac was busy").is_none());
        h.get_by_label("Details").click();
        h.run_steps(SETTLE);
        assert_eq!(h.query_by_label_contains("Last time:").is_some(), line);
    }
}

/// The line is one line, so with the one it stands in the place of gone the page is hardly higher.
#[test]
fn the_page_after_a_late_sentence_at_both_sizes() {
    let after = View { came_back: Some((CameBack::Exactly, false)), ..view(Stands::Idle) };
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        let details = |h: &Harness<'static, Ps3300App>| h.get_by_label("Details").rect().top();
        let plain = details(&picture(size, after.clone()));
        let mut h = picture(size, View { timing: Some(BUSY), ..after.clone() });
        all_inside(&h, &["Hear it", "Say it again", "Melody", "Breath", "Plain", "None", "Depth"]);
        let (line, button) = (h.get_by_label(LINE).rect(), h.get_by_label("Say it again").rect());
        assert!(button.y_range().contains(line.center().y), "{line:?} and {button:?} are two lines");
        assert!(details(&h) - plain < 8.0, "{} under {plain}", details(&h));
        h.snapshot(format!("saved_speech_late{tail}"));
        snapshots.extend(h.take_snapshot_results());
    }
}
