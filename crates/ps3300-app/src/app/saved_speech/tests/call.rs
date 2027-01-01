//! Call opened while a sentence runs: what the page says of it, and the way on.

use egui_kittest::kittest::NodeT;

use super::*;

const OVER: &str = "Stopped: Call was opened. Mute Call, then press Hear it.";
const UNDER_A_KEY: &str = "Call was opened, so it went silent. Release the keys to finish.";
const OPEN_UNDER_A_KEY: &str = "Call is open. Release the keys, or people on the call can hear the synth.";

#[test]
fn the_page_says_that_call_ended_it_until_the_next_press() {
    let mut p = Page::open("call");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
    p.hub.set_call_private(false);
    p.until("the page says why it stopped", |p| p.says(OVER));
    p.until("the sound is back", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
    p.h.run_steps(200);
    assert!(p.says(OVER), "it stands until a press");
    assert!(!p.hub.call_private(), "Call stays as the person set it");
    p.press("Mute Call");
    assert!(p.hub.call_private());
    p.press("Hear it");
    p.until("it says itself again", |p| p.live().is_some_and(|l| l.playing));
    assert!(!p.says(OVER));
    p.press("Stop");
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
}

/// A key holds the end up. The dials and the list are for the next one meanwhile, and leave no complaint.
#[test]
fn under_a_key_the_page_says_why_it_went_silent() {
    let mut p = Page::open("call-key");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    p.synth.play_key(67, true);
    p.until("a key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(67)));
    p.hub.set_call_private(false);
    p.until("the page says why it is silent", |p| p.says(UNDER_A_KEY));
    assert!(p.h.get_by_label("Hear it").accesskit_node().is_disabled());
    let to = PhraseControls { speed: 0.8, ..Default::default() };
    p.h.state_mut().stage_switch.turn_sentence(to);
    assert_eq!(p.h.state_mut().stage_switch.choose_sentence("Fresh bread"), Ok(()));
    assert_eq!(p.h.state().stage_switch.sentence_dials(), to);
    assert!(p.h.state_mut().hear_sentence().unwrap_err().contains("Release the keys"));
    p.h.run_steps(SETTLE);
    assert!(p.says(UNDER_A_KEY));
    p.synth.play_key(67, false);
    p.until("it is over", |p| p.says(OVER));
    p.until("the sound is back", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
}

/// Stop came first and is why it ends. The key that is still down would sound the player's own patch into
/// the call. Seen failing with the page asking only why it ends.
#[test]
fn call_opened_over_a_stopped_one_is_named_until_it_is_muted() {
    let mut p = Page::open("call-over");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    p.synth.play_key(67, true);
    p.until("a key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(67)));
    p.press("Stop");
    p.until("it waits for the lift", |p| p.says("Release the keys to finish."));
    assert!(!p.says("Call is open"));
    p.hub.set_call_private(false);
    p.until("the page names Call", |p| p.says(OPEN_UNDER_A_KEY));
    assert_eq!(p.live().unwrap().ends.as_deref(), Some("the window's Stage switch turned Off"), "the first reason stands");
    p.hub.set_call_private(true);
    p.until("Call is muted again", |p| !p.says("Call is open") && p.says("Release the keys to finish."));
    p.synth.play_key(67, false);
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
}

/// Neither button is on Stage, so the words there name the way to the page that has both. Seen failing
/// with the page's own words said everywhere.
#[test]
fn away_from_the_page_the_words_lead_to_it() {
    let mut p = Page::open("call-stage");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
    p.h.state_mut().start.open = false;
    p.h.state_mut().stage = true;
    p.h.run_steps(SETTLE);
    p.hub.set_call_private(false);
    p.until("the switch says why it stopped", |p| p.h.state().stage_switch.problem().is_some());
    p.h.run_steps(SETTLE);
    assert!(p.h.query_by_label("Mute Call").is_none() && p.h.query_by_label("Hear it").is_none());
    let way = ["Start here", "Transform", "Play from the keys"];
    let way_on = way.join(", ");
    let problem = p.h.state().stage_switch.problem().unwrap().to_string();
    assert!(problem.ends_with(&format!("Call was opened. To go on, open {way_on}.")), "{problem}");
    // Stage draws it in its own few words, over the switch's.
    assert!(p.says(&problem) && !p.says("press Hear it"));
    let drawn = format!("Kept sound stopped: Call was opened. To go on, leave Stage and open {way_on}.");
    assert_eq!(stage_play::words::short(&problem), drawn);
    p.h.state_mut().stage = false;
    p.h.run_steps(SETTLE);
    for label in way {
        p.press(label);
    }
    assert!(p.says(OVER) && !p.says("To go on, open"));
    p.press("Mute Call");
    p.press("Hear it");
    p.until("it says itself again", |p| p.live().is_some_and(|l| l.playing));
}

#[test]
fn the_page_after_call_was_opened_at_both_sizes() {
    let no = NotReady { why: "Mute Call first, so that nobody on a call hears this.".into(), mute_call: true, ..Default::default() };
    let after = View { ready: Err(no), problem: Some(OVER.into()), came_back: Some((CameBack::Exactly, false)), ..view(Stands::Idle) };
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        for (call, says) in [(stage_switch::Call::EndsIt, UNDER_A_KEY), (stage_switch::Call::Open, OPEN_UNDER_A_KEY)] {
            let waits = picture(size, View { call, ..view(Stands::Rests { keys: true }) });
            all_inside(&waits, &["Hear it", says, "Melody", "Plain", "None"]);
        }
        let mut h = picture(size, after.clone());
        all_inside(&h, &["Hear it", "Mute Call", OVER, "Melody", "Breath", "Plain", "None", "Depth", "Details"]);
        assert!(h.query_by_label_contains("Mute Call first").is_none(), "the way on is said once");
        h.snapshot(format!("saved_speech_call{tail}"));
        snapshots.extend(h.take_snapshot_results());
    }
}
