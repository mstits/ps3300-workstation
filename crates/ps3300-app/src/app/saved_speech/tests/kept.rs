//! What the player keeps as it is, on the page of a sentence that has to change it.

use ps3300_core::cc::mixer;

use super::*;

const LEFT: Pin = Pin::Panel(0);
/// Kept too, and no sentence has a use for it.
const CLOCK: Pin = Pin::Control(CcTarget::Mixer, mixer::SH_CLOCK);

impl Page {
    fn keep(&mut self, pins: &[Pin]) {
        self.engine.write(|s| pins.iter().for_each(|&pin| _ = s.keep(pin)));
        self.h.run_steps(SETTLE);
    }

    fn pins(&self) -> Vec<Pin> {
        self.engine.read(|s| s.hands.pins().to_vec())
    }

    fn volumes(&self) -> [u8; 3] {
        let image = self.synth.edit_buffer().unwrap();
        mixer::CH_VOLUME.map(|cc| image.cc(CcTarget::Mixer, cc).unwrap())
    }
}

/// Seen failing with `free_to_move` letting everything through, and with the button left out.
#[test]
fn what_is_kept_in_its_way_is_named_and_one_button_lets_go_of_that_alone() {
    let mut p = Page::open("kept");
    p.keep(&[LEFT, CLOCK]);
    assert!(!p.says("You keep"), "none is chosen");
    p.press("Black cat");
    assert!(p.says("You keep LEFT as it is, and this has to change it."));
    p.press("Hear it");
    assert!(p.engine.policy_status().is_none(), "the button is shut");
    p.press("Let go of LEFT");
    assert_eq!(p.pins(), [CLOCK]);
    assert!(!p.says("You keep"));
    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
}

/// Kept from under a sentence that plays, by the Keep window or by an assistant. Seen failing with the run
/// looking at nothing again after the button.
#[test]
fn what_is_kept_while_it_plays_is_named_and_the_button_has_it_move_again() {
    let mut p = Page::open("kept-runs");
    p.press("Black cat");
    p.press("Hear it");
    // LEFT is shut for the sentence's first 40 ms. Kept in a moment it sounds, it goes on sounding.
    p.until("LEFT sounds", |p| p.engine.write(|s| s.live_patch.get(CcTarget::Mixer, mixer::CH_VOLUME[0]) > 0 && s.keep(LEFT)));
    p.keep(&[CLOCK]);
    assert!(p.says("You keep LEFT as it is now, so this cannot change it."));
    p.until("it is over", |p| p.live().is_some_and(|l| !l.playing) && p.volumes()[1..] == [0; 2]);
    assert!(p.volumes()[0] > 0);
    // On a busy Mac the line that part of it came late can come in this moment, over the button.
    p.h.run_steps(SETTLE);
    p.press("Let go of LEFT");
    assert_eq!(p.pins(), [CLOCK]);
    assert!(!p.says("You keep"));
    p.until("LEFT is shut with the others", |p| p.volumes() == [0; 3]);
    p.press("Stop");
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
    p.until("to the last bit", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
}

/// Kept while it plays and not let go of, LEFT comes back at Stop with the rest, so the page may say so.
/// It did not before a stop gave back what is only kept.
#[test]
fn a_panel_kept_while_it_plays_comes_back_at_stop_too() {
    let mut p = Page::open("kept-stop");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
    p.keep(&[LEFT]);
    p.press("Stop");
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
    assert!(!p.says("What you moved meanwhile"));
    p.until("to the last bit", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
    assert_eq!(p.pins(), [LEFT]);
}

/// With as much kept as makes three names, more sounds than fit and every other line the page can have
/// beside it, nothing the player can press leaves the page in the window at its least size. Seen
/// failing with the list of sounds as high as it is with nothing kept: "None" of Movement was cut.
#[test]
fn what_is_kept_leaves_every_button_and_dial_in_the_least_window() {
    let pins = [LEFT, Pin::Panel(1), Pin::Attack(0), Pin::Attack(1), Pin::Attack(2)];
    let no = NotReady { why: let_go::in_the_way(&pins), let_go: pins.to_vec(), ..Default::default() };
    let sounds: Vec<String> = (1..=20).map(|n| format!("Recording {n}")).collect();
    let many = |stands| View {
        sentences: rows::kept(&sounds.iter().map(String::as_str).collect::<Vec<_>>()),
        chosen: Some("Recording 1 struck".into()),
        ..view(stands)
    };
    let refused = View {
        ready: Err(no),
        problem: Some("Stopped: the synth went away. Connect it and press Hear it again".into()),
        came_back: Some((CameBack::Rounded, true)),
        ..many(Stands::Idle)
    };
    let quiet = crate::app::stage_switch::all_the_way_down("LEFT");
    let runs = View { held_down: vec![quiet], kept: pins.to_vec(), ..many(Stands::Runs(saying())) };
    for view in [refused, runs] {
        let h = picture(crate::app::MIN_WINDOW, view);
        all_inside(&h, &["Hear it", "Let go of these 3", "Melody", "Speed", "Body size", "Breath", "Plain", "None"]);
    }
}
