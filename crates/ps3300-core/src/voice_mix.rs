//! The voice Vocoder speaks with, as six dials and the tone of a recorded voice. Each built-in character
//! ([`VocoderCharacter`]) is one setting of them, a voice saved by name is another, and two voices
//! blend by moving every dial from one to the other. [`crate::policy::vocoder_mix`] turns a setting
//! into what the synth plays and the mouth the software speaks with.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::settings::VocoderCharacter;

/// Where the dials stand, in percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceMix {
    /// How clearly the words come, 0 to 100 (the default). Lower runs them into each other.
    pub words: i8,
    /// The throat, -100 (a giant's) to 100 (a child's), 0 yours. Past 50 either way the synth also plays an octave
    /// under or over.
    pub size: i8,
    /// How much of a machine, 0 to 100: less bend, notes that step, a metallic edge, and from 50 an octave under.
    pub machine: i8,
    /// How many voices, 0 to 100: a wider unison up to 50, then the fifth and the octave.
    pub choir: i8,
    /// How much breath, 0 to 100: hoarse low down, a whisper with no pitch at the top.
    pub breath: i8,
    /// How far the synth's own knobs move under the words, 0 to 100.
    pub strange: i8,
    /// Start together, then ease CENTER and RIGHT apart on a sustained voiced pitch.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub voice_spread: bool,
    /// A recorded voice whose tone this one takes on. Absent: the speaker's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub like: Option<Like>,
}

impl Default for VoiceMix {
    fn default() -> Self {
        Self { words: 100, size: 0, machine: 0, choir: 0, breath: 0, strange: 0, voice_spread: false, like: None }
    }
}

/// The tone of a recorded voice, and how much of it to take on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Like {
    /// How far each of the vocoder's 48 bands is under the loudest on average, dB, lowest band first.
    pub tone: Tone,
    /// How much of the way to it, 0 to 100.
    pub pct: u8,
}

/// Bands a [`Tone`] has, which are the software vocoder's own.
pub const TONE_BANDS: usize = 48;

/// A voice's average level in each band, dB under its loudest. The recording itself is not kept.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "Vec<i8>", into = "Vec<i8>")]
pub struct Tone(pub [i8; TONE_BANDS]);

impl std::fmt::Debug for Tone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a recording's")
    }
}

impl TryFrom<Vec<i8>> for Tone {
    type Error = String;
    fn try_from(v: Vec<i8>) -> Result<Self, String> {
        let bands: [i8; TONE_BANDS] = v.try_into().map_err(|v: Vec<i8>| format!("a tone has {TONE_BANDS} bands, not {}", v.len()))?;
        if bands.iter().any(|b| *b > 0) {
            return Err("a tone's bands are dB under its loudest, 0 or less".into());
        }
        Ok(Self(bands))
    }
}

impl From<Tone> for Vec<i8> {
    fn from(t: Tone) -> Self {
        t.0.to_vec()
    }
}

/// `t` of the way from one voice's tone to the other's. Each counts by how much of it is taken on,
/// so a voice with none turns the other's down.
fn between(a: Option<Like>, b: Option<Like>, t: f32) -> Option<Like> {
    let part = |l: Option<Like>, t: f32| l.map_or(0.0, |l| f32::from(l.pct) * t);
    let (wa, wb) = (part(a, 1.0 - t), part(b, t));
    let (one, other) = (a.or(b)?.tone, b.or(a)?.tone);
    let tone = match (wa > 0.0, wb > 0.0) {
        (true, true) => Tone(std::array::from_fn(|i| ((f32::from(one.0[i]) * wa + f32::from(other.0[i]) * wb) / (wa + wb)).round() as i8)),
        (false, true) => other,
        (_, false) if t >= 1.0 => b?.tone,
        (_, false) => one,
    };
    Some(Like { tone, pct: (wa + wb).round() as u8 }).filter(|l| l.pct > 0 || (t <= 0.0 && a.is_some()) || (t >= 1.0 && b.is_some()))
}

/// A dial: its key, its label, its lowest value and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dial {
    pub key: &'static str,
    pub label: &'static str,
    pub lowest: i8,
    pub hint: &'static str,
}

/// Every dial, in the order [`VoiceMix::values`] gives them.
pub const DIALS: [Dial; 6] = [
    Dial { key: "words", label: "WORDS", lowest: 0, hint: "How clearly the words come. Lower runs them into each other" },
    Dial { key: "size", label: "SIZE", lowest: -100, hint: "The throat: a giant's on the left, a child's on the right. Past halfway the synth goes an octave under or over" },
    Dial { key: "machine", label: "MACHINE", lowest: 0, hint: "Less bend, notes that step and a metallic edge. From halfway, an octave under" },
    Dial { key: "choir", label: "CHOIR", lowest: 0, hint: "A wider unison, then from halfway your note, the fifth and the octave" },
    Dial { key: "breath", label: "BREATH", lowest: 0, hint: "Hoarse low down, a whisper with no pitch at the top" },
    Dial { key: "strange", label: "STRANGE", lowest: 0, hint: "How far the synth's own knobs move under the words" },
];

impl VoiceMix {
    /// The dials in the order of [`DIALS`].
    pub fn values(self) -> [i8; 6] {
        [self.words, self.size, self.machine, self.choir, self.breath, self.strange]
    }

    /// This voice with the dials at `values`, each held in its range.
    pub fn with(self, values: [i8; 6]) -> Self {
        let [words, size, machine, choir, breath, strange] = std::array::from_fn(|i| values[i].clamp(DIALS[i].lowest, 100));
        Self { words, size, machine, choir, breath, strange, ..self }
    }

    pub fn check(self) -> Result<(), String> {
        for (d, v) in DIALS.iter().zip(self.values()) {
            if !(d.lowest..=100).contains(&v) {
                return Err(format!("{} {v} is not {} to 100", d.key, d.lowest));
            }
        }
        if let Some(l) = self.like.filter(|l| l.pct > 100) {
            return Err(format!("sounds_like_pct {} is not 0 to 100", l.pct));
        }
        Ok(())
    }

    /// `pct` of the way from this voice to `other`, every dial at once.
    pub fn blend(self, other: VoiceMix, pct: u8) -> Self {
        let t = f32::from(pct.min(100)) / 100.0;
        let (a, b) = (self.values(), other.values());
        Self {
            voice_spread: if t < 0.5 { self.voice_spread } else { other.voice_spread },
            like: between(self.like, other.like, t),
            ..self.with(std::array::from_fn(|i| (f32::from(a[i]) * (1.0 - t) + f32::from(b[i]) * t).round() as i8))
        }
    }

    /// The built-in character these dials are, if they are one.
    pub fn character(self) -> Option<VocoderCharacter> {
        VocoderCharacter::ALL.into_iter().find(|c| c.mix() == self)
    }
}

impl VocoderCharacter {
    /// Where the dials stand for this character.
    pub fn mix(self) -> VoiceMix {
        let clear = VoiceMix::default();
        match self {
            Self::Clear => clear,
            Self::Giant => VoiceMix { size: -100, ..clear },
            Self::Small => VoiceMix { size: 100, ..clear },
            Self::Whisper => VoiceMix { breath: 100, ..clear },
            Self::Machine => VoiceMix { machine: 100, ..clear },
            Self::Choir => VoiceMix { choir: 100, ..clear },
            Self::Storm => VoiceMix { strange: 100, ..clear },
        }
    }
}

/// A voice kept by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavedVoice {
    pub name: String,
    pub mix: VoiceMix,
}

/// Voices the settings keep, and the longest name one has.
pub const MAX_SAVED: usize = 24;
pub const MAX_NAME: usize = 24;

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Why `name` cannot name a saved voice, or the name as it is kept.
pub fn name_of(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a voice needs a name".into());
    }
    if name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(format!("a voice's name is at most {MAX_NAME} characters on one line"));
    }
    if let Some(c) = VocoderCharacter::ALL.into_iter().find(|c| same(c.label(), name)) {
        return Err(format!("{} is a built-in voice; choose another name", c.label()));
    }
    Ok(name.to_string())
}

/// Keep `mix` as `name`, in place of the voice that had the name.
pub fn save(saved: &mut Vec<SavedVoice>, name: &str, mix: VoiceMix) -> Result<(), String> {
    let name = name_of(name)?;
    mix.check()?;
    match saved.iter().position(|v| same(&v.name, &name)) {
        Some(at) => saved[at] = SavedVoice { name, mix },
        None if saved.len() >= MAX_SAVED => return Err(format!("{MAX_SAVED} voices are kept already; forget one first")),
        None => saved.push(SavedVoice { name, mix }),
    }
    Ok(())
}

/// Drop the saved voice called `name`.
pub fn forget(saved: &mut Vec<SavedVoice>, name: &str) -> Result<(), String> {
    let at = saved.iter().position(|v| same(&v.name, name)).ok_or_else(|| no_such(saved, name))?;
    saved.remove(at);
    Ok(())
}

/// The built-in or saved voice called `name`.
pub fn find(saved: &[SavedVoice], name: &str) -> Result<VoiceMix, String> {
    let built_in = VocoderCharacter::ALL.into_iter().find(|c| same(c.label(), name)).map(VocoderCharacter::mix);
    built_in.or_else(|| saved.iter().find(|v| same(&v.name, name)).map(|v| v.mix)).ok_or_else(|| no_such(saved, name))
}

fn no_such(saved: &[SavedVoice], name: &str) -> String {
    let names: Vec<&str> = VocoderCharacter::ALL.iter().map(|c| c.label()).chain(saved.iter().map(|v| v.name.as_str())).collect();
    format!("no voice is called {:?}; there are {}", name.trim(), names.join(", "))
}

/// What a voice with these dials is called: a built-in's name, a saved one's, or Custom.
pub fn called(saved: &[SavedVoice], mix: VoiceMix) -> String {
    let built_in = mix.character().map(|c| c.label().to_string());
    built_in.or_else(|| saved.iter().find(|v| v.mix == mix).map(|v| v.name.clone())).unwrap_or_else(|| "Custom".into())
}

/// Why the saved voices cannot be used, if they cannot.
pub fn check_saved(saved: &[SavedVoice]) -> Result<(), String> {
    let mut seen = Vec::new();
    for v in saved {
        save(&mut seen, &v.name, v.mix).map_err(|e| format!("{:?}: {e}", v.name))?;
    }
    if seen.len() != saved.len() {
        return Err("two voices have one name".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_spread_blends_at_the_midpoint_and_does_not_change_old_files() {
        let plain = VoiceMix::default();
        let animated = VoiceMix { voice_spread: true, ..plain };
        let old = serde_json::to_value(plain).unwrap();
        assert!(old.get("voice_spread").is_none());
        assert_eq!(serde_json::from_value::<VoiceMix>(old).unwrap(), plain);
        assert_eq!(plain.blend(animated, 49), plain);
        assert_eq!(plain.blend(animated, 50), animated);
        assert_eq!(animated.blend(plain, 100), plain);
        assert!(animated.character().is_none());
    }

    #[test]
    fn a_blend_goes_from_one_voice_to_the_other() {
        let (giant, machine) = (VocoderCharacter::Giant.mix(), VocoderCharacter::Machine.mix());
        assert_eq!((giant.blend(machine, 0), giant.blend(machine, 100)), (giant, machine));
        let half = giant.blend(machine, 50);
        assert_eq!((half.size, half.machine, half.words), (-50, 50, 100));
        assert_eq!(giant.blend(VocoderCharacter::Small.mix(), 50), VoiceMix::default(), "a giant and a child meet in you");
    }

    #[test]
    fn a_recordings_tone_blends_and_is_kept_with_the_voice() {
        let tone = |db| Tone([db; TONE_BANDS]);
        let like = |db, pct| VoiceMix { like: Some(Like { tone: tone(db), pct }), ..Default::default() };
        let (a, b, none) = (like(-10, 100), like(-30, 100), VoiceMix::default());
        for (from, to, pct, gives) in [
            (a, b, 0, a),
            (a, b, 50, like(-20, 100)),
            (a, b, 100, b),
            (a, none, 25, like(-10, 75)),
            (none, b, 50, like(-30, 50)),
            (a, none, 100, none),
            (like(-10, 0), b, 0, like(-10, 0)),
            (like(-10, 0), b, 100, b),
        ] {
            assert_eq!(from.blend(to, pct), gives, "{pct}%");
        }
        assert_eq!(a.character(), None, "with a tone it is no built-in voice");
        assert_eq!(a.with([50, 0, 0, 0, 0, 0]).like, a.like, "a dial keeps it");
        assert!(like(-10, 101).check().unwrap_err().contains("sounds_like_pct 101"));
        let file = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<VoiceMix>(&file).unwrap(), a);
        assert!(!serde_json::to_string(&none).unwrap().contains("like"), "a file from before reads the same");
        for (bad, why) in [("[-1,-2]", "48 bands, not 2".to_string()), (&format!("{:?}", [1; TONE_BANDS]), "0 or less".into())] {
            assert!(serde_json::from_str::<Tone>(bad).unwrap_err().to_string().contains(&why));
        }
    }

    #[test]
    fn a_saved_voice_is_found_by_name_and_a_built_in_keeps_its_own() {
        let mut saved = Vec::new();
        let mix = VoiceMix { machine: 60, size: -30, ..Default::default() };
        save(&mut saved, " Bright ", mix).unwrap();
        assert_eq!((find(&saved, "bright"), called(&saved, mix)), (Ok(mix), "Bright".into()));
        let other = VoiceMix { breath: 40, ..mix };
        save(&mut saved, "BRIGHT", other).unwrap();
        assert_eq!((saved.len(), find(&saved, "Bright")), (1, Ok(other)), "the same name is replaced");
        assert!(save(&mut saved, "giant", mix).unwrap_err().contains("built-in"));
        assert!(save(&mut saved, "  ", mix).is_err() && save(&mut saved, &"x".repeat(25), mix).is_err());
        assert!(save(&mut saved, "Loud", VoiceMix { words: 120, ..mix }).unwrap_err().contains("words 120"));
        assert_eq!(find(&saved, "Giant"), Ok(VocoderCharacter::Giant.mix()));
        assert!(find(&saved, "nobody").unwrap_err().contains("BRIGHT"), "the answer names the ones there are");
        assert_eq!(called(&saved, mix), "Custom");
        forget(&mut saved, "bright").unwrap();
        assert!(saved.is_empty() && forget(&mut saved, "bright").is_err());
        for i in 0..MAX_SAVED {
            save(&mut saved, &format!("v{i}"), mix).unwrap();
        }
        assert!(save(&mut saved, "one more", mix).unwrap_err().contains("forget one"));
        assert!(check_saved(&saved).is_ok());
        saved[1].name = "V0".into();
        assert!(check_saved(&saved).is_err(), "two of one name");
    }
}
