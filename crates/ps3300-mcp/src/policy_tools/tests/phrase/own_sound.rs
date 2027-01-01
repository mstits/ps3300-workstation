//! The player's own sound under a run and after it, on the fake synth: what Undo, Redo, a preset and
//! the XY pad find while a sentence speaks or a mode moves the knobs. Save is tested beside its tool
//! (`a_preset_saved_during_a_run_is_the_players_sound`).
//!
//! Each test here was seen failing with `SynthEngineState::own_patch` reading what sounds, and the one
//! with a preset with edits made on what sounds (`SynthEngineState::as_set`): a history step held the
//! sound of the middle of a word, and up to 63 controls stayed at it.

use super::*;

const LEFT: CcTarget = CcTarget::Panel(0);
/// The knob the player turns.
const TURNED: (CcTarget, u8) = (LEFT, panel::DLPF_PEAK);

/// The player turns PEAK of LEFT on the front panel, with its undo step (`App::apply_edits`).
fn turns(st: &Stage) {
    st.engine().write(|e| {
        e.begin_gesture("LEFT PEAK");
        e.set_cc_live(TURNED.0, TURNED.1, 90);
        e.set_by_hand(TURNED.0, TURNED.1);
    });
}

/// The window's Undo or Redo.
fn steps(st: &Stage, back: bool) {
    let labels = st.engine().write(|e| st.window.change_desk().step(e, back, 1));
    assert_eq!(labels.len(), 1);
}

/// Every control that is not as `sound` has it: where it is, what it holds, what it should hold.
fn off(st: &Stage, sound: &HardwarePatch) -> Vec<(CcTarget, u8, u8, u8)> {
    st.engine().live_patch().diff(sound).map(|(t, cc, v)| (t, cc, v, sound.get(t, cc))).collect()
}

/// The hand comes up and the run ends, if it has not ended before.
async fn over(st: &Stage, id: &str) {
    tokio::time::sleep(Duration::from_millis(100)).await;
    st.synth.play_key(60, false);
    st.window.rest_window_policy(id, "Stop was pressed");
    ended(&st.r.server, id).await;
}

/// A knob turned while a sentence speaks, then Undo, or Undo and Redo. Nothing but that knob may
/// differ from the player's sound once the run is over.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_while_it_speaks_leaves_the_players_sound() {
    let mut wrong = Vec::new();
    for redo in [false, true] {
        let st = Stage::new(if redo { "own-redo" } else { "own-undo" }).await;
        let own = st.engine().live_patch();
        let id = st.says("Black cat").await;
        st.speaks_under(60).await;
        turns(&st);
        tokio::time::sleep(Duration::from_millis(400)).await;
        steps(&st, true);
        if redo {
            tokio::time::sleep(Duration::from_millis(50)).await;
            steps(&st, false);
        }
        over(&st, &id).await;
        let mut off = off(&st, &own);
        off.retain(|o| (o.0, o.1) != TURNED);
        if !off.is_empty() {
            wrong.push(format!("with redo {redo}, {} controls are not the player's: {off:?}", off.len()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A knob turned while it speaks, Stop, then one Undo: that knob goes back and nothing else moves.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_after_a_sentence_takes_back_the_knob_alone() {
    let st = Stage::new("own-after").await;
    let own = st.engine().live_patch();
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    turns(&st);
    over(&st, &id).await;
    assert_eq!(off(&st, &own).iter().map(|o| (o.0, o.1)).collect::<Vec<_>>(), [TURNED], "after the run");
    steps(&st, true);
    let off = off(&st, &own);
    assert!(off.is_empty(), "{} controls are not the player's: {off:?}", off.len());
}

/// The status and `ps3300://live/patch` both say whether the sound was edited since it was loaded. A
/// sentence the player only listens to is no edit. A knob they turn while it speaks is one.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_is_no_edit_of_the_sound_and_a_knob_is() {
    let st = Stage::new("own-edited").await;
    st.engine().write(|e| e.mark_stored());
    let says = || {
        let said = [crate::server::status_json(st.engine(), false), crate::resources::live_patch(st.engine())];
        said.map(|v| v["edited_since_load"].as_bool().unwrap())
    };
    let before = says();
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    let listened = says();
    turns(&st);
    let turned = says();
    over(&st, &id).await;
    assert_eq!((before, listened, turned, says()), ([false; 2], [false; 2], [true; 2], [true; 2]), "each is the status, then the resource");
}

/// A TEMPERAMENT knob turned while it speaks goes to the synth in a dump of the whole sound, and that
/// rounds what the synth held between two MIDI steps. The report says so, and names a knob among the
/// reasons.
#[tokio::test(flavor = "multi_thread")]
async fn a_tuning_knob_turned_while_it_speaks_is_a_reason_the_report_gives() {
    let st = Stage::new("own-tuning").await;
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    st.engine().write(|e| e.set_cc_live(LEFT, panel::TEMPERAMENT[1], 75));
    over(&st, &id).await;
    let (how, line) = report_of(&ended(&st.r.server, &id).await);
    assert!(how == "rounded" && line.contains("a knob turned"), "{how}: {line}");
}

/// A preset loaded over a sentence ends it and stays. One Undo then gives the player's sound.
#[tokio::test(flavor = "multi_thread")]
async fn an_undo_of_a_preset_loaded_over_a_sentence_is_the_players_sound() {
    let st = Stage::new("own-preset").await;
    let own = st.engine().live_patch();
    let mut preset = own.clone();
    preset.set(LEFT, panel::DLPF_CUTOFF, 33);
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    st.engine().write(|e| e.load_patch("Load preset: Another", preset.clone()));
    over(&st, &id).await;
    assert_eq!(off(&st, &preset), [], "the preset stays");
    steps(&st, true);
    let off = off(&st, &own);
    assert!(off.is_empty(), "{} controls are not the player's: {off:?}", off.len());
}

/// Corner A holds the player's sound with RESONATOR 1 of LEFT moved. The pad halfway to it while a
/// sentence speaks ends the sentence, and leaves the player's sound with that one knob halfway.
#[tokio::test(flavor = "multi_thread")]
async fn the_pad_under_a_sentence_mixes_with_the_players_sound() {
    let st = Stage::new("own-pad").await;
    let own = st.engine().live_patch();
    let mut corner = own.clone();
    corner.set(LEFT, panel::RESO_1, 100);
    st.engine().write(|e| e.corner_patches[0] = Some(corner));
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    let made = st.engine().write(|e| {
        e.begin_gesture("XY morph");
        e.morph_to(0.5, 0.0);
        e.own_patch()
    });
    over(&st, &id).await;
    let (moved, off) = (off(&st, &made).len(), off(&st, &own));
    let knobs: Vec<_> = off.iter().map(|o| (o.0, o.1)).collect();
    assert!(
        knobs == [(LEFT, panel::RESO_1)] && moved == 0,
        "{} controls are not the player's, and {moved} are not what the pad had just made: {off:?}",
        off.len()
    );
}

/// A pad step that puts a knob exactly where the sentence has it at that moment is the player's all the
/// same, and stays. By chance it happened once in a whole run of the tests: the low-pass stood at 33 for
/// both, and the stop gave back the 96 from before the sentence. Seen failing with a value that reads as
/// it sounds taken for the run's.
#[tokio::test(flavor = "multi_thread")]
async fn a_knob_the_pad_puts_where_the_sentence_has_it_stays() {
    const CUTOFF: (CcTarget, u8) = (LEFT, panel::DLPF_CUTOFF);
    let st = Stage::new("own-met").await;
    let own = st.engine().live_patch();
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    let sounds = || st.engine().live_patch().get(CUTOFF.0, CUTOFF.1);
    until("the sentence moves the low-pass", || sounds() != own.get(CUTOFF.0, CUTOFF.1)).await;
    let made = st.engine().write(|e| {
        let mut sound = e.own_patch();
        sound.set(CUTOFF.0, CUTOFF.1, e.live_patch.get(CUTOFF.0, CUTOFF.1));
        e.set_sound_live(&ps3300_core::semantic::SemanticPatch::from_hardware(&sound));
        e.own_patch()
    });
    assert_ne!(made.get(CUTOFF.0, CUTOFF.1), own.get(CUTOFF.0, CUTOFF.1));
    over(&st, &id).await;
    assert_eq!(off(&st, &made), []);
}

/// The pad held halfway to a corner while a mode runs stands still. The mode's writes between two steps
/// made each step start from the last one's mix, so it crept to the corner: 82, 104, 116, 122, 125.
#[tokio::test(flavor = "multi_thread")]
async fn the_pad_at_rest_in_a_mode_does_not_creep() {
    let st = Stage::new("own-creep").await;
    let own = st.engine().live_patch();
    let mut corner = own.clone();
    corner.set(LEFT, panel::RESO_1, 127);
    let half = own.get(LEFT, panel::RESO_1).midpoint(127);
    st.engine().write(|e| e.corner_patches[0] = Some(corner));
    let rule = json!({ "id": "peak", "input": "time_s", "map": { "kind": "linear", "from": [0, 2], "to": [0, 1] }, "target": { "field": "peak", "panels": [1] } });
    let id = st.agent_runs(json!({ "name": "moves", "rules": [rule] })).await;
    let mut at = Vec::new();
    for _ in 0..5 {
        st.engine().write(|e| e.morph_to(0.5, 0.0));
        at.push(st.engine().live_patch().get(LEFT, panel::RESO_1));
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    cancel(&st.r.server, &id).await;
    assert!(at.iter().all(|v| v.abs_diff(half) <= 1), "halfway is {half}, and RESONATOR 1 went {at:?}");
}
