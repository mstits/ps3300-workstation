//! Who hears the live microphone through a policy.
//!
//! The person's own modes hear it: they chose them in the window. A program that came in over the
//! local server hears it only while the person lets such programs record it
//! (`AudioHub::agent_record_mic`), since a policy's rules, get_job and the knobs that follow a voice
//! all tell what is said. A recorded voice (replay_voice) is not the live microphone.
//!
//! What a run was let in with is kept with it ([`Permits`]) and asked at every tick, so a permission
//! taken back ends the listening there and then, and a later one does not revive it. A mode that
//! plays from its keys goes on from them, and takes the microphone up once it is allowed again. A run
//! with a vocoder ends, whatever its keys could play.
//!
//! What a mode of the person's hears is theirs too: get_job leaves it out for any other reader
//! ([`without_the_voice`]). The knobs such a mode moves are the synth's, and every reader of the live
//! patch still sees them.

use ps3300_audio::consent::{Recording, Source};
use ps3300_audio::{AudioHub, HubInput, Role};
use ps3300_core::policy::PolicyInput;
use serde_json::{Value, json};

/// Why a program hears no microphone, in words for it and for the person. It names the switch.
pub(super) const NOT_ALLOWED: &str = "the live microphone is not open to assistants. The person opens it in Settings, under \
                                      Microphone access for local assistants, with Allow recording";

/// The mark in a run's report that it holds what the person's microphone heard. It says why a
/// reader finds no voice there.
const KEPT_BACK: &str = "voice_kept_back";

/// What a program's run may listen to, or nothing for the person's own.
#[derive(Default)]
pub(super) struct Permits {
    pub mic: Option<Recording>,
    /// The vocoder hears the microphone by itself, from the run's start to its end. So this is apart
    /// from `mic`, which is given up when the microphone stalls and the rules go on from the keys.
    pub vocoder: Option<Recording>,
    /// The synth input can be the microphone's channel under another name.
    pub synth: Option<Recording>,
}

/// Let a program's policy listen to `input`, which has `role`. `Err` when it is the live microphone and
/// the person has not allowed it.
pub(super) fn let_in(hub: &AudioHub, role: Role, input: &HubInput) -> Result<Recording, String> {
    if Source::input(hub, role, input).private() && !hub.agent_record_mic.allowed() {
        return Err(NOT_ALLOWED.into());
    }
    Recording::agent_input(hub, role, input, "a voice policy")
}

/// Mark `report`, of a run of the person's that heard the microphone, unless they let programs hear it.
pub(super) fn mark(report: &mut Value, hub: &AudioHub) {
    if !hub.agent_record_mic.allowed() {
        report[KEPT_BACK] = json!(format!("This mode is the person's own, and {NOT_ALLOWED}"));
    }
}

/// `job` as get_job gives it to a program: in a report that is marked, no reading of the voice. Of the
/// inputs and of a voice rule only what is named here is kept, so an input added later stays out. The
/// rest of the report is the other way round: a new field that tells of the voice has to be removed here.
pub(crate) fn without_the_voice(job: &mut Value) {
    const INPUTS: [&str; 9] = ["keys", "key_gesture", "time_s", "clock", "push", "synth_level_dbfs", "synth_pitch_midi", "synth_band_dbfs", "synth_hf_centroid_hz"];
    for at in ["/live", "/result/content"] {
        let Some(report) = job.pointer_mut(at).and_then(Value::as_object_mut).filter(|r| r.contains_key(KEPT_BACK)) else { continue };
        for heard in ["voice_spread", "sing_key_found", "echo", "sung", "input_trim_db", "switches"] {
            report.remove(heard);
        }
        for inputs in ["inputs", "last_inputs"] {
            if let Some(inputs) = report.get_mut(inputs).and_then(Value::as_object_mut) {
                inputs.retain(|name, _| INPUTS.contains(&name.as_str()));
            }
        }
        if let Some(character) = report.get_mut("character").and_then(Value::as_object_mut) {
            for heard in ["energy", "lift_semitones", "runs_by_switch"] {
                character.remove(heard);
            }
        }
        for rule in report.get_mut("rules").and_then(Value::as_array_mut).into_iter().flatten() {
            let of_the_voice = serde_json::from_value::<PolicyInput>(rule["input"].clone()).map_or(true, PolicyInput::needs_voice);
            if of_the_voice && let Some(rule) = rule.as_object_mut() {
                rule.retain(|name, _| matches!(name.as_str(), "id" | "input" | "unit"));
            }
        }
    }
}
