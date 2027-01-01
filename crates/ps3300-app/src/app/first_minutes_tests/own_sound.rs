//! What a person presses in the window while a run plays, and what that does to their own sound. Undo,
//! Redo and the XY pad under a run are tested beside the policy tools
//! (`policy_tools/tests/phrase/own_sound.rs`).

use ps3300_audio::{fixtures, wav};

use super::*;
use crate::app::stage_switch::StageMode;

/// The two controls that CUTOFF of the Sound Lab's Panels page moves, which starts on LEFT and RIGHT.
const DIAL: [(CcTarget, u8); 2] = [(CcTarget::Panel(0), pn::DLPF_CUTOFF), (CcTarget::Panel(2), pn::DLPF_CUTOFF)];

/// Each control of `sound` that is not as the player has it: where it is, what it holds, what theirs is.
fn off(sound: &HardwarePatch) -> Vec<(CcTarget, u8, u8, u8)> {
    let own = players().patch();
    sound.diff(&own).map(|(target, cc, v)| (target, cc, v, own.get(target, cc))).collect()
}

/// Fails unless the dial alone moved, and down as it was dragged.
fn only_the_dial(when: &str, sound: &HardwarePatch) {
    let off = off(sound);
    let moved: Vec<_> = off.iter().map(|o| (o.0, o.1)).collect();
    assert!(moved == DIAL && off.iter().all(|o| o.2 < o.3), "{when}: {} controls are not the player's: {off:?}", off.len());
}

/// CUTOFF turned down on the Sound Lab's Panels page while a run plays, put in corner A and then
/// applied, each with one press.
fn stage_and_apply_a_dial(w: &mut Walk, when: &str) {
    for label in ["Macros", "Sound Lab…", "Panels"] {
        w.click(label);
    }
    w.drag_down("CUTOFF");
    assert_eq!(off(&w.engine.patch_under_run()), [], "{when}: a preview is only looked at");
    w.click("A");
    let corner = w.engine.read(|s| s.corner_patches[0].clone());
    only_the_dial(&format!("{when}, corner A"), &corner.unwrap_or_else(|| panic!("{when}: the corner was refused")));
    let steps = w.engine.read(|s| s.history.len().0);
    w.click("Apply to PS-3300");
    assert_eq!(w.engine.read(|s| s.history.len().0), steps + 1, "{when}: Apply was refused");
    only_the_dial(&format!("{when}, applied"), &w.engine.patch_under_run());
    assert!(w.engine.read(|s| s.run_going()), "{when}: it plays on");
}

/// One Undo after the run brings the player's sound back whole.
fn undo_gives_theirs_back(w: &mut Walk, when: &str) {
    w.until("the sound is back", |w| !w.engine.read(|s| s.run_going()) && !w.engine.policy_return().0);
    only_the_dial(&format!("{when}, stopped"), &w.engine.live_patch());
    w.h.state_mut().undo();
    w.h.run_steps(SETTLE);
    assert_eq!(off(&w.engine.live_patch()), [], "{when}, undone");
}

/// The Sound Lab works on the player's own sound under a sentence.
#[test]
fn a_dial_of_the_sound_lab_in_a_sentence_moves_nothing_else() {
    let (dir, synth) = (Dir::new("own-lab"), synth());
    let mut w = Walk::start(&dir, &synth, true);
    for label in ["Start here", "Transform", "Play from the keys", "Black cat", "Hear it"] {
        w.click(label);
    }
    w.until("it has said itself", |w| w.live().is_some_and(|l| l.phrases > 0 && !l.playing));
    assert!(off(&w.engine.live_patch()).len() > 20, "the sentence holds the synth");
    stage_and_apply_a_dial(&mut w, "in a sentence");
    w.click("Stop");
    undo_gives_theirs_back(&mut w, "in a sentence");
    w.quit();
}

/// And under each mode a voice drives. Those move the sound all the time, so a press that looked at
/// what sounds would also be refused as a sound that changed.
#[test]
fn a_dial_of_the_sound_lab_in_a_sung_mode_moves_nothing_else() {
    for mode in [StageMode::Sing, StageMode::Voice, StageMode::Talkbox] {
        let (dir, synth, when) = (Dir::new(&format!("own-lab-{mode:?}")), synth(), format!("in {mode:?}"));
        let mut w = Walk::start(&dir, &synth, true);
        let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        let hub = w.h.state().hub.clone();
        let _mic = feed(&hub, Input::Mic, x, sr, Arc::new(AtomicBool::new(true)));
        w.h.state_mut().set_stage_by_hand(mode);
        w.until("the mode moves the sound", |w| w.engine.read(|s| s.run_going()) && !off(&w.engine.live_patch()).is_empty());
        stage_and_apply_a_dial(&mut w, &when);
        w.h.state_mut().set_stage_by_hand(StageMode::Off);
        undo_gives_theirs_back(&mut w, &when);
        w.quit();
    }
}
