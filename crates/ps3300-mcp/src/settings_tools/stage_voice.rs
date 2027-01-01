//! The Stage Voices menu and its silent comparison for connected assistants.
//! These are shortcuts, separate from saved dial sets and Chirp characters.

use ps3300_audio::vocoder::{VocoderMix, VoiceBlend, VoiceColor};
use ps3300_core::{settings::Settings, voice_mix::{DIALS, VoiceMix}};
use serde_json::{Value, json};

/// A live choice sets both the six persistent dials and the temporary articulation.
#[derive(Clone, Copy)]
pub struct VoicePreset {
    pub name: &'static str,
    dials: [i8; 6],
    color: VoiceColor,
    pub cue: &'static str,
}

pub const QUICK_VOICES: [VoicePreset; 5] = [
    VoicePreset { name: "Natural", dials: [100, 0, 0, 0, 0, 0], color: VoiceColor { bass_db: 0, treble_db: 0, character: 0 },
        cue: "Follow the words with neutral formants and tone" },
    VoicePreset { name: "Pond", dials: [100, 44, 0, 8, 0, 36], color: VoiceColor { bass_db: -3, treble_db: 2, character: 74 },
        cue: "A smaller mouth and a narrow chorus" },
    VoicePreset { name: "Neon", dials: [99, -32, 66, 22, 0, 12], color: VoiceColor { bass_db: 2, treble_db: 3, character: 81 },
        cue: "A metallic voice with a low octave" },
    VoicePreset { name: "Bright", dials: [100, 28, 48, 0, 0, 0], color: VoiceColor { bass_db: -3, treble_db: 3, character: 38 },
        cue: "Clip the words and lift the last one" },
    VoicePreset { name: "Low", dials: [100, -46, 0, 18, 0, 12], color: VoiceColor { bass_db: 3, treble_db: -1, character: 32 },
        cue: "Slide slowly down a long vowel" },
];

pub const CYBERPUNK: [VoicePreset; 6] = [
    VoicePreset { name: "Chrome Choir", dials: [100, -15, 28, 44, 0, 0], color: VoiceColor { bass_db: 0, treble_db: 2, character: 37 },
        cue: "Hold an ah and widen CHOIR" },
    VoicePreset { name: "Ghost Relay", dials: [98, -18, 34, 38, 0, 12], color: VoiceColor { bass_db: -1, treble_db: 2, character: 45 },
        cue: "Trade short calls with a long reply" },
    VoicePreset { name: "Black Ice", dials: [90, 25, 12, 8, 67, 16], color: VoiceColor { bass_db: -3, treble_db: 2, character: 52 },
        cue: "Alternate a hiss with a short vowel" },
    VoicePreset { name: "Raincoat", dials: [100, -25, 18, 8, 27, 12], color: VoiceColor { bass_db: 2, treble_db: 1, character: 22 },
        cue: "Speak softly and close to the mic" },
    VoicePreset { name: "Tunnel Control", dials: [100, -35, 54, 12, 8, 16], color: VoiceColor { bass_db: -1, treble_db: 3, character: 48 },
        cue: "Speak in time and stretch the last beat" },
    VoicePreset { name: "Glass Kraken", dials: [78, -42, 32, 44, 27, 22], color: VoiceColor { bass_db: 2, treble_db: 0, character: 56 },
        cue: "Hum low and open slowly to an oh" },
];

impl VoicePreset {
    pub fn mix(self) -> VoiceMix {
        VoiceMix::default().with(self.dials)
    }

    pub fn articulation(self) -> VocoderMix {
        VocoderMix { blend: VoiceBlend::SynthOnly, fine_articulation: true, color: self.color }
    }
}

/// The header keeps the base name with Voice spread on. A recording,
/// even at zero percent, belongs to a different dial set.
pub fn matching(mix: VoiceMix, live: VocoderMix) -> Option<VoicePreset> {
    QUICK_VOICES.into_iter().chain(CYBERPUNK)
        .find(|v| live == v.articulation() && mix.like.is_none() && mix.values() == v.dials)
}

fn resolve(name: &str) -> Result<(&'static str, VoicePreset), String> {
    let name = name.trim();
    for (menu, voices) in [("Voices", &QUICK_VOICES[..]), ("Cyberpunk", &CYBERPUNK[..])] {
        if let Some(v) = voices.iter().find(|v| v.name.eq_ignore_ascii_case(name)) {
            return Ok((menu, *v));
        }
    }
    Err("Choose a Stage Vocoder shortcut from stage_vocoder.voices in get_settings without preview_voice. Saved dial sets and Chirp characters are separate.".into())
}

/// Keep zero, off and no attachment distinct. Inactive tone knobs have no
/// effective value. A stopped Vocoder has no run-local controls at all.
fn controls(mix: VoiceMix, live: Option<VocoderMix>) -> Value {
    let mut values = json!({
        "voice_spread": mix.voice_spread,
        "recording_pct": mix.like.map(|l| l.pct),
    });
    for (dial, value) in DIALS.iter().zip(mix.values()) {
        values[dial.key] = json!(value);
    }
    if let Some(run) = live {
        values["blend"] = json!(run.blend);
        values["fine_articulation"] = json!(run.fine_articulation);
        if run.blend == VoiceBlend::SynthOnly && run.fine_articulation {
            values["bass_db"] = json!(run.color.bass_db);
            values["treble_db"] = json!(run.color.treble_db);
            values["character"] = json!(run.color.character);
        }
    }
    values
}

pub(super) fn describe_controls(s: &Settings, live: Option<VocoderMix>, preview: Option<&str>) -> Result<Value, String> {
    let mix = s.voice();
    let base = live.and_then(|articulation| matching(mix, articulation));
    // Stage lists factory dials first, then saved dials, then live shortcuts.
    let (label, source) = if let Some(factory) = mix.character() {
        (factory.label(), "factory")
    } else if let Some(kept) = s.vocoder_voices.iter().find(|v| v.mix == mix) {
        (kept.name.as_str(), "saved")
    } else if let Some(voice) = base {
        (voice.name, "shortcut")
    } else {
        ("Your own", "custom")
    };
    let now = controls(mix, live);
    let mut result = json!({
        "voices": { "quick": QUICK_VOICES.map(|v| v.name), "cyberpunk": CYBERPUNK.map(|v| v.name) },
        "running": live.is_some(),
        "label": label,
        "label_source": source,
        "exact_shortcut": base.filter(|v| v.mix() == mix).map(|v| v.name),
        "controls": now,
        "scope": "Stage dial settings and current Vocoder controls. A separate policy can use other dials. Check call_output_now for routing.",
    });
    if let Some(name) = preview {
        let (menu, choice) = resolve(name)?;
        let target = controls(choice.mix(), Some(choice.articulation()));
        let mut changes = json!({});
        for (key, to) in target.as_object().expect("control object") {
            if now[key] != *to {
                changes[key] = json!({"from": now[key], "to": to});
            }
        }
        let collision = s.vocoder_voices.iter().find(|v| v.name.eq_ignore_ascii_case(choice.name));
        result["preview"] = json!({
            "menu": menu, "name": choice.name, "cue": choice.cue,
            "saved_name_collision": collision.map(|v| &v.name),
            "target": target, "changes": changes,
        });
    }
    Ok(result)
}
