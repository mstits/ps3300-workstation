//! A character put on a sentence by the tool while a key says it, and the synth's own sound back when
//! the run ends.

use super::keys::until;
use super::*;
use ps3300_core::phrase::PhraseCharacter;
use ps3300_midi::ProgramImage;

/// Ends the run when the test does: one with no length would hang the test program.
struct Ends(Rig);

impl Drop for Ends {
    fn drop(&mut self) {
        let _ = self.0.server.engine().panic_confirmed(Duration::from_secs(2));
    }
}

/// A run the window started goes over to a plain sentence while CENTER's PEAK is up, by a character or by
/// the setup of the policy before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_plain_sentence_taken_up_by_a_window_run_has_no_peak_on_center() {
    let cutoff = json!({ "id": "cutoff", "input": "keys_held", "map": { "kind": "linear", "from": [0.0, 1.0], "to": [0.0, 1.0] }, "target": { "field": "cutoff", "panels": [1] } });
    for before in [
        json!({ "name": "a character", "phrase": { "name": "Black cat", "set": { "character": "Bright", "amount": 1.0 } } }),
        json!({ "name": "a high setup", "setup": { "all_panels": { "peak": 0.9, "reso_intensity": 0.2 } }, "rules": [cutoff] }),
    ] {
        let home = ProgramImage::from_patch(&Default::default());
        let synth = FakeSynth::with_panel_response(home.clone());
        let r = Ends(rig_with("phrase-after", None, |c| {
            c.fake_synth = Some(synth.clone());
            c.adopt_edit_buffer = true;
        }));
        let s = &r.0.server;
        let peak = || synth.edit_buffer().unwrap().cc(CcTarget::Panel(1), panel::DLPF_PEAK).unwrap();
        until("the edit buffer is read", || s.engine().image_on_synth().as_ref() == Some(&home)).await;

        let window = s.new_session();
        let id = window.start_window_policy(Policy::from_json(&before).unwrap(), None::<Duration>).unwrap();
        running(s).await;
        synth.play_key(60, true);
        until("PEAK is up on CENTER", || peak() > 60).await;
        window.update_window_policy(&id, Policy::from_json(&json!({ "name": "next", "phrase": { "name": "Fresh bread" } })).unwrap()).unwrap();
        let far = |p: &ps3300_core::phrase::LivePhrase| p.name == "Fresh bread" && p.playing && p.progress > 0.3;
        until("the next sentence speaks", || s.engine().policy_status().and_then(|p| p.phrase).is_some_and(|p| far(&p))).await;
        assert_eq!(peak(), 0, "after {}", before["name"]);

        synth.play_key(60, false);
        until("the key is up", || s.engine().status().keyboard_notes_seen.held.is_empty()).await;
        s.jobs().cancel(&id);
        ended(s, &id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_character_goes_on_by_the_tool_and_center_gets_its_own_peak_back() {
    // PEAK set by hand between two 7-bit steps, which only a dump puts back.
    let mut home = ProgramImage::from_patch(&Default::default());
    assert!(home.set_ten_bit(CcTarget::Panel(1), panel::DLPF_PEAK, 333));
    let synth = FakeSynth::with_panel_response(home.clone());
    let r = Ends(rig_with("phrase-character", None, |c| {
        c.fake_synth = Some(synth.clone());
        c.adopt_edit_buffer = true;
    }));
    let s = &r.0.server;
    let peak = || synth.edit_buffer().unwrap().cc(CcTarget::Panel(1), panel::DLPF_PEAK).unwrap();
    until("the edit buffer is read", || s.engine().image_on_synth().as_ref() == Some(&home)).await;

    let sentence = json!({ "policy": { "name": "says Black cat", "phrase": { "name": "Black cat" } }, "duration_s": 60 });
    let started = body(&s.run_policy(Parameters(serde_json::from_value(sentence).unwrap())).await.unwrap());
    let id = started["job_id"].as_str().expect("a run has an id").to_string();
    running(s).await;
    until("PEAK goes to the plain sentence's", || peak() == 0).await;
    let on = json!({ "job_id": id, "phrase": { "character": "Bright", "amount": 1.0 } });
    body(&s.update_policy(Parameters(serde_json::from_value(on).unwrap())).await.unwrap());
    synth.play_key(60, true);
    until("PEAK comes up on CENTER while it speaks", || peak() > 60).await;
    // The status is told less often than the synth is written.
    let controls = || s.engine().policy_status().and_then(|p| p.phrase).expect("a sentence runs").controls;
    until("the status has the character", || (controls().character, controls().amount) == (Some(PhraseCharacter::Bright), 1.0)).await;

    synth.play_key(60, false);
    until("the key is up", || s.engine().status().keyboard_notes_seen.held.is_empty()).await;
    s.jobs().cancel(&id);
    let job = ended(s, &id).await;
    assert_eq!(job["state"], "cancelled", "{job:#}");
    until("the synth holds its own sound", || synth.edit_buffer().as_ref() == Some(&home)).await;
}
