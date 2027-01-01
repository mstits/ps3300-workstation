//! Phrases: a planned utterance kept as a table of 10 ms frames and played from a key.
//!
//! The planner (`scripts/measure/planned_speech`) works out what each panel does every 10 ms for
//! the synth to speak a recording. A phrase file keeps that table with the patch it was planned on
//! and the measured laws it was planned with. Playing one needs no recording, no planner and no
//! audio input: every sound comes from the synth.
//!
//! What a key changes and what it leaves alone:
//! - LEFT sounds the key itself and CENTER the same key, played by the run. The recording's own
//!   pitch movement rides on the key through COARSE and FINE, held to [`TUNE_ST`] either way. Asked
//!   for more of it than fits, each bend grows by less the wider it is, so none is cut off.
//! - The resonators do not follow a key, so their knobs go out as planned.
//! - The low-pass does follow one. Its knob is worked out again for the key, so the corner in Hz
//!   stays where the plan put it, as far down as the planner takes the knob. High on the keyboard
//!   LEFT's stands at that end, and its corner goes up with the key. The law is measured on a few keys
//!   and goes on in a straight line outside them.
//! - RIGHT makes the consonants' noise from clusters of its own keys, as planned. No key moves it.
//!
//! The four controls ([`PhraseControls`]) act on the table as it is read, so they can move while a
//! phrase sounds: how much of the pitch movement is kept, the speed, the length of the vocal tract
//! and the breath. Speed steps through the frames faster or slower. Values between two frames are
//! mixed only inside one sound, never across a change of sound. A character may say the phrase
//! ([`PhraseCharacter`]) by an amount that moves like the four. It leaves the consonants as planned.
//!
//! [`PhraseRun`] is one player's place in a phrase. A policy run steps it on its own 100 Hz tick
//! (`policy::Runner`), so it stops, releases its notes and gives back the synth's settings with
//! that run. It says on each tick which controls to send and which notes to hold:
//! - Armed with no key down, all three volumes are shut and the panels stand ready for the first
//!   sound. LEFT sounds the player's key before the app hears of it, so its volume has to be shut
//!   before a key goes down.
//! - For its first [`SETTLE_TICKS`] ticks it only stands ready, and for as long after them as something of
//!   the patch still waits to leave ([`PhraseRun::patch_waits`]). A key held through that time starts the
//!   phrase after it, and one the run itself plays on LEFT goes down only then
//!   ([`PhraseRun::stands_ready`]).
//! - A key pressed with none held starts the phrase from the top, and so does one let go and struck
//!   again. That one cuts what sounds: a panel that is silent at the top is shut on that tick and
//!   moved on the next. A key pressed while another is held keeps the place and moves the pitch, or
//!   starts again if the phrase had ended or has no voice left for it to move.
//! - The last key let go shuts the volumes on that tick and releases RIGHT's keys. The panels move to
//!   where they stand ready once that is done. Another key within [`LEGATO_S`] of the lift goes on, as
//!   one struck over a held key does, and by when the keys went down, not by which ticks saw them.
//! - A phrase that reaches its end shuts the volumes and waits for the next press.
//! - A file can hold another sound than a sentence ([`KeyedSound`], made by `crate::play_sound`). With
//!   a hold, the table goes round it while a key is down and the lift goes on to the release. One that
//!   rings plays to its end whatever the hand does, and each press strikes it again. After the lift
//!   CENTER and RIGHT stay on their keys, and LEFT, whose key is the player's, sounds on through its
//!   own envelope. That has the slowest release there is, so that it outlasts the table at any speed and
//!   stands nearly still meanwhile. The volumes make the fall on LEFT as on the others, and nothing is
//!   added for the envelope.
//! - LEFT keeps an envelope for each key, so its long release is for the last key alone. A strike over
//!   one that still rings closes that one first, by a short release for as long as the table is silent,
//!   and the table's end closes the last. A run told to fall silent keeps the release short, which closes
//!   a key let go before that as well, and says when it has ([`PhraseRun::left_rings`]).
//! - A late tick lands on the frame the clock is at. The frames passed over are counted.
//! - The three volumes make one voice, so the caller lowers them alike (`step`'s `level`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cc::{NOTE_MAX, NOTE_MIN, mixer, panel};
use crate::codec::{Codec, OctaveFootage, ParamValue, SgWaveform, bipolar_to_cc, cc_to_bipolar, switch_to_cc, unit_to_cc, unit_to_pos};
use crate::hardware::{CcTarget, HardwarePatch};
use crate::play_sound::{LEFT_RELEASE, median};
use crate::semantic::{PANEL_FIELDS, PartialSemanticPatch, SemanticPatch};

mod character;
mod in_tune;
mod turned;

pub use character::PhraseCharacter;
pub use in_tune::{Meant, PhraseTuning, UnitTuning};
pub use turned::{Turned, by_hand};

/// The `format` of every phrase file.
pub const PHRASE_FORMAT: &str = "ps3300-phrase";
/// The file version this build reads.
pub const PHRASE_VERSION: u32 = 1;
/// The length of a frame, s.
pub const FRAME_S: f64 = 0.010;
/// The longest phrase, frames: 30 s.
pub const MAX_FRAMES: usize = 3000;
/// How far COARSE and FINE move a key together, semitones either way.
pub const TUNE_ST: f64 = 7.9;
/// COARSE's travel, semitones, and FINE's, cents, either way.
const COARSE_ST: f32 = 7.0;
const FINE_CENTS: f32 = 100.0;
/// CENTER's low-pass knob while it makes noise: open.
const CENTER_NOISE_CUTOFF: f64 = 0.75;
/// The longest name of a phrase, characters.
pub const NAME_MAX: usize = 40;
/// Ticks a run stands ready before a phrase can start. Laying the patch on the player's sound can
/// take the MIDI worker four of its ticks, and nothing may sound on half of it.
const SETTLE_TICKS: u32 = 4;
/// A voice this far under the phrase's loudest is too faint for a key struck then to be heard, dB. A
/// starting value: the last words of the app's own phrases fall through it within 40 ms.
const FAINT_DB: f64 = 30.0;
/// No key down for less than this, and the next one goes on where the phrase stands, as one struck
/// over a held key does, s. A starting value: how it feels under the hands is for a player to say.
const LEGATO_S: f64 = 0.030;
/// A key pressed this soon after it was let go itself is struck again and starts the phrase over, s.
/// Longer than [`LEGATO_S`], because the keys of a chord do not all leave at once.
const REPEAT_S: f64 = 0.060;
/// How long a sentence keeps its place once the keys are up, s: [`LEGATO_S`], and up to a tick at each
/// end before the run sees it. It ends between two ticks.
const KEPT_S: f64 = 0.045;
/// The EM RELEASE that closes a note, 0.05 as every sentence's patch has it: 24 ms to -40 dB by
/// `curves::EM_RELEASE`.
const SHORT_RELEASE: u8 = 6;
/// Ticks LEFT stands at [`SHORT_RELEASE`] to close a note that still rings: under a key struck over it,
/// and where its table ends. A sound made by `crate::play_sound` starts with as many silent frames.
const CLOSING_TICKS: u32 = 2;
/// How long after it is asked for the short release has closed a note already dying away, s. Measured on
/// the synth with [`CLOSING_TICKS`] of it (2026-12-30). With EM RELEASE at 101, 6 and back the note was
/// 41 dB further down after 40 ms and 51 dB after 60 ms, and stayed down. From 127, on four keys, it was
/// under the noise after 40 ms, 60 dB down or more.
const CLOSED_S: f64 = 0.060;
/// The end of a phrase file's name.
pub const PHRASE_EXTENSION: &str = ".phrase.json";

const LEFT: usize = 0;
const CENTER: usize = 1;
const RIGHT: usize = 2;
const BANDS: [u8; 3] = [panel::RESO_1, panel::RESO_2, panel::RESO_3];

/// A control and the value to send it.
pub type Setting = (CcTarget, u8, u8);

/// A phrase as stored on disk. Knob positions are control values, 0 to 127.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhraseFile {
    /// Always [`PHRASE_FORMAT`].
    pub format: String,
    pub version: u32,
    /// What it says, for the person choosing one.
    #[serde(default)]
    pub says: String,
    /// What planned it and from what: free text, with a hash of the recording when there is one.
    #[serde(default)]
    pub made_by: String,
    /// The patch it was planned on: every panel control but TEMPERAMENT, which belongs to the
    /// instrument and stays as the player has it.
    pub patch: PartialSemanticPatch,
    /// The key nearest the recording's middle pitch.
    pub key: u8,
    pub laws: PhraseLaws,
    /// The noises RIGHT makes. A frame names one by its place in this list.
    pub noises: Vec<PhraseNoise>,
    pub frames: PhraseFrames,
    /// How a key holds it. Left out, it is a sentence: the lift ends it.
    #[serde(default, skip_serializing_if = "KeyedSound::is_sentence")]
    pub keyed: KeyedSound,
}

/// What a sound played from a key needs and a sentence does not (`crate::play_sound` makes them).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyedSound {
    /// While a key is down the table goes round inside this, and the lift moves it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    /// A struck sound: it plays to its end whether or not the key stays down.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rings: bool,
    /// Semitones from the key held to the key CENTER plays.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub center_interval: i8,
    /// LEFT's and CENTER's low-pass moves with the key, as a struck thing's partials do, and RIGHT's
    /// `noises` are tones whose keys move with it too. Left out, the corner stays and so do the keys.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partials: bool,
    /// Beside `partials`, RIGHT makes noise all the same, and stays where it was planned with its keys
    /// and its resonators (`crate::weave`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub right_is_noise: bool,
    /// The frame a strike has settled at, before the `hold` begins (`crate::weave`). A key let go sooner
    /// plays on to here, and then goes to the release. At 0 it goes there at once.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub settles_at: usize,
}

/// The frames a held key goes round, `from` up to but not into `to`, and where the lift goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hold {
    pub from: usize,
    pub to: usize,
    pub release_from: usize,
}

impl KeyedSound {
    fn is_sentence(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the table plays on once every key is up.
    fn outlives_the_key(&self) -> bool {
        self.rings || self.hold.is_some()
    }

    /// Whether RIGHT plays tones that go with the key. If not, it makes noise, and `breath_db` moves it.
    pub fn right_is_a_tone(&self) -> bool {
        self.partials && !self.right_is_noise
    }
}

fn is_zero<T: Default + PartialEq>(n: &T) -> bool {
    *n == T::default()
}

/// What the synth does, as measured on the instrument the phrase was planned for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhraseLaws {
    /// log10 of a resonator's Hz as `a + b k + c k²` over its knob, 0 to 1: the three resonators
    /// of LEFT, of CENTER and of RIGHT.
    pub resonators: [[[f64; 3]; 3]; 3],
    /// The low-pass corner on LEFT and on CENTER, for each measured key.
    pub low_pass: [Vec<LowPassAt>; 2],
    /// The knob range the low-pass is kept to, 0 to 1.
    pub low_pass_knob: [f64; 2],
    /// Points of mixer value and dB against value 100.
    pub mixer_db: Vec<[f64; 2]>,
    /// The mixer values a noise is kept between when its breath is raised or lowered.
    pub noise_volume: [f64; 2],
}

/// The low-pass on one held key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LowPassAt {
    pub key: u8,
    /// Points of knob, 0 to 1, and log2 of the corner in Hz. Both rise.
    pub points: Vec<[f64; 2]>,
}

/// One of RIGHT's noises: a cluster of keys under a fast modulation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhraseNoise {
    pub waveform: SgWaveform,
    pub scale: OctaveFootage,
    /// SG MOD MG1.
    pub depth: u8,
    pub keys: Vec<u8>,
}

/// The table: one entry a frame in every list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhraseFrames {
    /// 0 quiet, 1 voice, 2 noise. Values are mixed between two frames of one class only.
    pub class: Vec<u8>,
    pub left: VoiceFrames,
    pub center: CenterFrames,
    pub right: NoiseFrames,
}

/// LEFT: the voice's source and its first formant. A frame with no voice holds `null`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceFrames {
    pub volume: Vec<u8>,
    /// Semitones from the recording's middle pitch.
    pub bend: Vec<Option<f64>>,
    pub bands: Vec<Option<[u8; 3]>>,
    pub corner_hz: Vec<Option<f64>>,
}

/// CENTER: the upper formants, or a noise of its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CenterFrames {
    pub volume: Vec<u8>,
    /// 0 shut, 1 the voice, 2 noise.
    pub mode: Vec<u8>,
    /// For the voice its own bend. For noise the bend of the voice beside it, or `null`.
    pub bend: Vec<Option<f64>>,
    pub bands: Vec<Option<[u8; 3]>>,
    /// The voice's corner only.
    pub corner_hz: Vec<Option<f64>>,
}

/// RIGHT: the consonants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseFrames {
    /// The gaps between two noises are filled in a straight line, so a noise starts at its level.
    pub volume: Vec<u8>,
    /// Which of the file's `noises` sounds.
    pub noise: Vec<Option<u8>>,
    /// Whether the resonators shape it (RESONANCE INT full) or not (INT 0).
    pub shaped: Vec<bool>,
    pub bands: Vec<Option<[u8; 3]>>,
}

/// What a player moves while a phrase sounds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PhraseControls {
    /// How much of the recording's own pitch movement is kept: 0 is one steady pitch, a sentence's on the
    /// key and a kept sound's where it has it, and 1 the movement as recorded.
    pub pitch: f64,
    /// Speed against the recording's.
    pub speed: f64,
    /// A ratio on every formant. Under 1 is a longer vocal tract, a larger body.
    pub tract: f64,
    /// dB on every noise.
    pub breath_db: f64,
    /// Who says it. None is the plain voice, and so is any character at amount 0. The characters are for
    /// sentences and other voiced sounds.
    pub character: Option<PhraseCharacter>,
    /// How far the character goes, 0 to 1.
    pub amount: f64,
}

impl Default for PhraseControls {
    fn default() -> Self {
        Self { pitch: 1.0, speed: 1.0, tract: 1.0, breath_db: 0.0, character: None, amount: 0.5 }
    }
}

impl PhraseControls {
    pub const PITCH: [f64; 2] = [0.0, 2.0];
    pub const SPEED: [f64; 2] = [0.25, 2.0];
    pub const TRACT: [f64; 2] = [0.8, 1.25];
    pub const BREATH_DB: [f64; 2] = [-12.0, 12.0];
    pub const AMOUNT: [f64; 2] = [0.0, 1.0];

    /// Every value outside its range, in words.
    pub fn check(&self) -> Result<(), String> {
        let wrong: Vec<String> = [
            ("pitch", self.pitch, Self::PITCH),
            ("speed", self.speed, Self::SPEED),
            ("tract", self.tract, Self::TRACT),
            ("breath_db", self.breath_db, Self::BREATH_DB),
            ("amount", self.amount, Self::AMOUNT),
        ]
        .into_iter()
        .filter(|(_, v, [lo, hi])| !(v.is_finite() && (*lo..=*hi).contains(v)))
        .map(|(name, v, [lo, hi])| format!("{name} {v} is outside {lo} to {hi}"))
        .collect();
        if wrong.is_empty() { Ok(()) } else { Err(wrong.join("; ")) }
    }
}

/// A move of a phrase's controls. What is left out stays where it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PhraseMove {
    /// How much of the recording's pitch movement to keep, 0 to 2. At 0 a sentence stays on the key and a
    /// kept sound on its own pitch. 1 is as recorded. The tuning ends 7.9 semitones either side of the
    /// key, so over 1 the widest bends grow least.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f64>,
    /// Speed against the recording's, 0.25 to 2. The pitch does not change with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// A ratio on every formant, 0.8 to 1.25. Under 1 is a larger body. Words hold down to 0.85 and get
    /// unclear above about 1.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tract: Option<f64>,
    /// dB on every breath and consonant, -12 to 12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breath_db: Option<f64>,
    /// Who says it. Bright is precise: it steps from note to note, with a metallic edge. Low is
    /// fluid, with a colour that drifts. The consonants stay as planned. For sentences and other voiced sounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<PhraseCharacter>,
    /// How far the character goes, 0 to 1. 0 is the plain voice. It starts at 0.5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    /// true: say it once from the top, on the key held or else on its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub say: bool,
    /// true: forget the knobs the person turned on it on the synth.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_it_was: bool,
}

impl PhraseMove {
    fn on(&self, c: PhraseControls) -> PhraseControls {
        PhraseControls {
            pitch: self.pitch.unwrap_or(c.pitch),
            speed: self.speed.unwrap_or(c.speed),
            tract: self.tract.unwrap_or(c.tract),
            breath_db: self.breath_db.unwrap_or(c.breath_db),
            character: self.character.or(c.character),
            amount: self.amount.unwrap_or(c.amount),
        }
    }

    /// Every value outside its range, in words.
    pub fn check(&self) -> Result<(), String> {
        self.on(PhraseControls::default()).check()
    }

    /// This move with `next` made after it.
    pub fn then(&self, next: &Self) -> Self {
        Self {
            pitch: next.pitch.or(self.pitch),
            speed: next.speed.or(self.speed),
            tract: next.tract.or(self.tract),
            breath_db: next.breath_db.or(self.breath_db),
            character: next.character.or(self.character),
            amount: next.amount.or(self.amount),
            say: next.say || self.say,
            as_it_was: next.as_it_was || self.as_it_was,
        }
    }
}

/// Read `points` along column `from`: the other column's value at `x`, on the line through the two
/// points beside it. Past an end it goes on from the end two. Both columns rise, two points or more.
fn along(points: &[[f64; 2]], from: usize, x: f64) -> f64 {
    let to = 1 - from;
    let i = points.partition_point(|p| p[from] < x).clamp(1, points.len() - 1);
    let (a, b) = (points[i - 1], points[i]);
    a[to] + (b[to] - a[to]) * (x - a[from]) / (b[from] - a[from])
}

/// The x in `lo..=hi` where a rising law reaches `want`.
fn solve(law: impl Fn(f64) -> f64, want: f64, [mut lo, mut hi]: [f64; 2]) -> f64 {
    for _ in 0..30 {
        let mid = (lo + hi) / 2.0;
        if law(mid) < want { lo = mid } else { hi = mid }
    }
    (lo + hi) / 2.0
}

fn rising(points: &[[f64; 2]]) -> bool {
    points.len() >= 2 && points.iter().flatten().all(|v| v.is_finite()) && points.windows(2).all(|w| w[1][0] > w[0][0] && w[1][1] > w[0][1])
}

/// The control value of a knob at 0 to 1. Half way between two frames is often half way between two
/// steps too. That goes up, whichever way the arithmetic left its last bit.
fn knob_cc(knob: f64) -> u8 {
    (unit_to_pos(knob) + 1e-9).round() as u8
}

impl PhraseLaws {
    fn check(&self, errors: &mut Vec<String>) {
        for (p, bands) in self.resonators.iter().enumerate() {
            for (b, &[a, slope, bow]) in bands.iter().enumerate() {
                let finite = [a, slope, bow].iter().all(|v| v.is_finite());
                if !finite || slope <= 0.0 || slope + 2.0 * bow <= 0.0 {
                    errors.push(format!("laws.resonators: panel {} resonator {} does not rise over the knob", p + 1, b + 1));
                }
            }
        }
        for (p, keys) in self.low_pass.iter().enumerate() {
            let in_order = keys.windows(2).all(|w| w[1].key > w[0].key);
            if keys.len() < 2 || !in_order || !keys.iter().all(|k| rising(&k.points)) {
                errors.push(format!("laws.low_pass: panel {} needs two keys or more in order, each with rising points", p + 1));
            }
        }
        let [lo, hi] = self.low_pass_knob;
        if !(0.0 <= lo && lo < hi && hi <= 1.0) {
            errors.push(format!("laws.low_pass_knob {lo} to {hi} is not a range inside 0 to 1"));
        }
        let rise = self.mixer_rise();
        if !rising(rise) || rise.last().is_none_or(|p| p[1] < 0.0) {
            errors.push("laws.mixer_db does not rise to 0 dB".into());
        }
        let [lo, hi] = self.noise_volume;
        if !(0.0 <= lo && lo < hi && hi <= 127.0) {
            errors.push(format!("laws.noise_volume {lo} to {hi} is not a range inside 0 to 127"));
        }
    }

    /// The mixer law up to the first value at 0 dB. It is level from there on.
    fn mixer_rise(&self) -> &[[f64; 2]] {
        let top = self.mixer_db.iter().position(|p| p[1] >= 0.0).map_or(self.mixer_db.len(), |i| i + 1);
        &self.mixer_db[..top]
    }

    fn band_hz(&self, p: usize, band: usize, knob: f64) -> f64 {
        let [a, b, c] = self.resonators[p][band];
        10f64.powf(a + b * knob + c * knob * knob)
    }

    /// A resonator's knob moved so its centre is `ratio` times as high.
    fn band_moved(&self, p: usize, band: usize, knob: f64, ratio: f64) -> f64 {
        if ratio == 1.0 {
            return knob;
        }
        solve(|k| self.band_hz(p, band, k), self.band_hz(p, band, knob) * ratio, [0.0, 1.0])
    }

    /// log2 of the corner in Hz on LEFT or CENTER at `knob` with `key` held. Between two measured
    /// keys it is a straight line. Outside them the slope over all of them goes on from the middle
    /// one, which is how the planner reads it.
    fn corner_log2(&self, p: usize, knob: f64, key: u8) -> f64 {
        let keys = &self.low_pass[p];
        let at = |i: usize| along(&keys[i].points, 0, knob);
        let last = keys.len() - 1;
        let k = f64::from(key);
        if key < keys[0].key || key > keys[last].key {
            let middle = keys.len() / 2;
            return at(middle) + (at(last) - at(0)) / f64::from(keys[last].key - keys[0].key) * (k - f64::from(keys[middle].key));
        }
        let i = keys.partition_point(|t| t.key < key).clamp(1, last);
        let (a, b) = (f64::from(keys[i - 1].key), f64::from(keys[i].key));
        at(i - 1) + (at(i) - at(i - 1)) * (k - a) / (b - a)
    }

    /// The low-pass knob that puts the corner at `hz` with `key` held.
    fn low_pass_for(&self, p: usize, hz: f64, key: u8) -> f64 {
        solve(|knob| self.corner_log2(p, knob, key), hz.log2(), self.low_pass_knob)
    }

    /// A noise's mixer value moved by `db`.
    fn lifted(&self, volume: f64, db: f64) -> f64 {
        if db == 0.0 {
            return volume;
        }
        let [lo, hi] = self.noise_volume;
        self.volume_moved(volume, db).clamp(lo, hi)
    }

    /// A mixer value moved by `db`, as far as the mixer goes.
    pub(crate) fn volume_moved(&self, volume: f64, db: f64) -> f64 {
        let rise = self.mixer_rise();
        let (bottom, top) = (rise[0], rise[rise.len() - 1]);
        let want = (along(rise, 0, volume.min(top[0])) + db).clamp(bottom[1], top[1]);
        (along(rise, 1, want) + 1e-9).round()
    }

    /// The level of a mixer value, dB against value 100.
    pub(crate) fn volume_db(&self, volume: f64) -> f64 {
        let rise = self.mixer_rise();
        along(rise, 0, volume.min(rise[rise.len() - 1][0]))
    }

    /// The low-pass knob, 0 to 1, that puts LEFT's or CENTER's corner at `hz` with `key` held.
    pub(crate) fn low_pass_knob_for(&self, p: usize, hz: f64, key: u8) -> f64 {
        self.low_pass_for(p, hz, key)
    }

    /// The corner in Hz on LEFT or CENTER at `knob` with `key` held.
    pub(crate) fn corner_hz(&self, p: usize, knob: f64, key: u8) -> f64 {
        self.corner_log2(p, knob, key).exp2()
    }

    /// A resonator's centre in Hz at a control value.
    pub(crate) fn resonator_hz(&self, p: usize, band: usize, value: u8) -> f64 {
        self.band_hz(p, band, f64::from(value) / 127.0)
    }
}

/// `key` moved by `by` semitones, if that is on the keyboard.
fn on_keyboard(key: u8, by: i16) -> Option<u8> {
    u8::try_from(i16::from(key) + by).ok().filter(|k| (NOTE_MIN..=NOTE_MAX).contains(k))
}

/// A voice's settings on LEFT or CENTER at one moment. Knobs are 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Voice {
    bands: [f64; 3],
    corner_hz: f64,
    bend: f64,
    /// The frame it was read at.
    at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Center {
    Voice(Voice),
    Noise { bands: [f64; 3], bend: Option<f64> },
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Noise {
    which: usize,
    shaped: bool,
    bands: Option<[f64; 3]>,
}

/// The table read at one place.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Moment {
    left: Option<Voice>,
    center: Option<Center>,
    right: Option<Noise>,
    volume: [f64; 3],
}

/// A phrase that passed its checks.
#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    name: String,
    file: PhraseFile,
    /// The first thing each panel does, with the volumes shut: what the panels stand ready with
    /// before a key goes down, all but the switch for a noise of CENTER's ([`PhraseRun::write`]).
    ready: Moment,
    /// The last frame with a voice for a key to move ([`Phrase::last_voice`]).
    last_voice: usize,
    /// The pitch its melody moves round, semitones over the key ([`Phrase::own_pitch`]).
    own_pitch: f64,
    /// The lowest and the highest bend of LEFT and CENTER, semitones, as far as the tuning goes: one past
    /// its end sounds at the end with no more of the melody than planned.
    widest: [f64; 2],
    /// LEFT's EM RELEASE while it plays. A sentence has its patch's. A kept sound's table goes on after the
    /// lift and its volumes make the fall, so there it is [`LEFT_RELEASE`] whatever the file says: one kept
    /// before 2026-12-30 has a release that was sized for the table at speed 1, and played slower LEFT would
    /// be gone before the others.
    left_release: u8,
    /// How long LEFT's own envelope takes to fall 40 dB on that once its key is up, ms. It says when the note
    /// is gone and nothing of the way there, which is no straight line in dB: at EM RELEASE 101 it was 2 to
    /// 5 dB down, by the key, where such a line is 16 (measured 2026-12-30, 0.72 s of the 1.76).
    left_release_ms: f64,
    /// RIGHT's tone where it plays one and not noise. The table has none for it, so its patch does.
    right_tone: Option<Tone>,
    /// LEFT or CENTER makes a voice in it, with a melody. Tones of fixed pitch are none, nor is the hum
    /// under a noise, which LEFT plays with its resonators shut.
    voice: bool,
    /// It has noise, which the breath's level moves.
    breath: bool,
}

/// A panel's pitch from its key, semitones, and its low-pass.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tone {
    corner_hz: f64,
    bend: f64,
}

impl Phrase {
    /// Check a file. Every problem is listed. A phrase goes by the name of its file, so the file
    /// holds none.
    pub fn new(name: &str, file: PhraseFile) -> Result<Self, String> {
        let mut errors = Vec::new();
        if file.format != PHRASE_FORMAT {
            return Err(format!("format {:?} is not {PHRASE_FORMAT:?}", file.format));
        }
        if file.version != PHRASE_VERSION {
            return Err(unread_version(file.version));
        }
        errors.extend(check_name(name).err());
        if !(NOTE_MIN..=NOTE_MAX).contains(&file.key) {
            errors.push(format!("key {} is not on the keyboard ({NOTE_MIN} to {NOTE_MAX})", file.key));
        }
        check_patch(&file.patch, &mut errors);
        file.laws.check(&mut errors);
        for (i, n) in file.noises.iter().enumerate() {
            let on_keyboard = n.keys.iter().all(|k| (NOTE_MIN..=NOTE_MAX).contains(k));
            if !(1..=12).contains(&n.keys.len()) || !on_keyboard || n.depth > 127 {
                errors.push(format!("noises[{i}] needs 1 to 12 keys on the keyboard and a depth of 0 to 127"));
            }
        }
        check_frames(&file, &mut errors);
        check_keyed(&file, &mut errors);
        if !errors.is_empty() {
            return Err(format!("the phrase is not valid: {}", errors.join("; ")));
        }
        let sound = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(&file.patch);
        let release = if file.keyed.outlives_the_key() { LEFT_RELEASE } else { sound.panels[LEFT].em_release };
        let left_release_ms = crate::curves::EM_RELEASE.forward(release.into()).value;
        let right = &sound.panels[RIGHT];
        let right_tone = file.noises.first().filter(|_| file.keyed.right_is_a_tone()).map(|n| Tone {
            corner_hz: file.laws.corner_hz(CENTER, right.cutoff.into(), n.keys[0]),
            bend: f64::from(right.coarse_semitones) + f64::from(right.fine_cents) / 100.0,
        });
        let (f, tones) = (&file.frames, file.keyed.partials);
        let left_speaks = sound.panels[LEFT].reso_intensity > 0.0 && f.left.bands.iter().any(Option::is_some);
        let voice = !tones && (left_speaks || f.center.mode.contains(&1));
        let breath = file.keyed.right_is_noise || !tones && (f.center.mode.contains(&2) || f.right.noise.iter().any(Option::is_some));
        let mut phrase = Self {
            name: name.to_owned(),
            file,
            ready: Moment::default(),
            last_voice: 0,
            own_pitch: 0.0,
            widest: [0.0; 2],
            left_release: unit_to_cc(release),
            left_release_ms,
            right_tone,
            voice,
            breath,
        };
        let moments = || (0..phrase.frames()).map(|i| phrase.at(i as f64));
        let ready = Moment {
            left: moments().find_map(|m| m.left),
            center: moments().find_map(|m| m.center),
            right: moments().find_map(|m| m.right),
            volume: [0.0; 3],
        };
        phrase.ready = ready;
        phrase.last_voice = phrase.last_voice();
        phrase.own_pitch = phrase.own_pitch();
        let bends = phrase.file.frames.left.bend.iter().chain(&phrase.file.frames.center.bend).flatten();
        phrase.widest = bends.fold([phrase.own_pitch; 2], |[low, high], &b| [low.min(b).max(-TUNE_ST), high.max(b).min(TUNE_ST)]);
        Ok(phrase)
    }

    /// The frames in which LEFT or CENTER has a voice within [`FAINT_DB`] of the loudest.
    fn clear_frames(&self) -> impl DoubleEndedIterator<Item = usize> {
        let f = &self.file.frames;
        let voice = move |i: usize| f.left.volume[i].max(if f.center.mode[i] == 1 { f.center.volume[i] } else { 0 });
        let db = move |i: usize| self.file.laws.volume_db(voice(i).into());
        let loudest = (0..self.frames()).map(db).fold(f64::NEG_INFINITY, f64::max);
        (0..self.frames()).filter(move |&i| voice(i) > 0 && db(i) >= loudest - FAINT_DB)
    }

    /// The last frame with a clear voice, or the last of all where there is none. RIGHT's noises stay
    /// where they are under any key.
    fn last_voice(&self) -> usize {
        self.clear_frames().next_back().unwrap_or(self.frames() - 1)
    }

    /// The pitch its melody moves round, semitones over the key. A sentence is planned round the key itself.
    /// A kept sound stands on the key nearest to it, and the way from there to its own pitch is no melody:
    /// up to half a semitone for a steady one, and 7.43 in one that was fitted before 2026-12-30.
    fn own_pitch(&self) -> f64 {
        if self.file.keyed.is_sentence() {
            return 0.0;
        }
        let f = &self.file.frames;
        let bend = |i: usize| f.left.bend[i].filter(|_| f.left.volume[i] > 0).or(f.center.bend[i]);
        median(self.clear_frames().filter_map(bend).collect()).clamp(-TUNE_ST, TUNE_ST)
    }

    /// Semitones over the key for `bend` with `pitch` times the melody. Over 1 the widest bend of a side
    /// may ask for more than the tuning has ([`TUNE_ST`]). It then lands at the end, and the smaller ones
    /// give way by less, so the melody keeps its shape. Cut off there, the end of every sentence would
    /// stand on one note.
    fn melody(&self, bend: f64, pitch: f64) -> f64 {
        if pitch == 1.0 {
            return bend;
        }
        let (own, [low, high]) = (self.own_pitch, self.widest);
        let asked = (bend - own) * pitch;
        let (most, room) = if asked < 0.0 { (pitch * (own - low), TUNE_ST + own) } else { (pitch * (high - own), TUNE_ST - own) };
        let gives_way = if pitch <= 1.0 || most <= room { 1.0 } else { 1.0 + asked.abs() * (1.0 / room - 1.0 / most) };
        own + asked / gives_way
    }

    pub fn from_json(name: &str, text: &str) -> Result<Self, String> {
        // The version first: a newer file may hold keys this build does not know, and the answer
        // then is to update the app, not that a key is unknown.
        #[derive(Deserialize)]
        struct Head {
            #[serde(default)]
            format: String,
            #[serde(default)]
            version: u32,
        }
        let head: Head = serde_json::from_str(text).map_err(|e| format!("not a phrase file: {e}"))?;
        if head.format == PHRASE_FORMAT && head.version > PHRASE_VERSION {
            return Err(unread_version(head.version));
        }
        Self::new(name, serde_json::from_str(text).map_err(|e| format!("the phrase does not parse: {e}"))?)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it says.
    pub fn says(&self) -> &str {
        &self.file.says
    }

    /// The file it was read from, for a performance to carry a copy of.
    pub fn file(&self) -> &PhraseFile {
        &self.file
    }

    /// The patch it was planned on.
    pub fn patch(&self) -> &PartialSemanticPatch {
        &self.file.patch
    }

    /// The key nearest the recording's own pitch.
    pub fn home_key(&self) -> u8 {
        self.file.key
    }

    /// Where a key let go at frame `at` goes on in the release: the first frame of it that is no more than
    /// 2 dB louder than the three volumes are there. So a tap let go in the attack, or a swing let go in its
    /// dip, does not jump up at the lift.
    fn let_go_at(&self, hold: Hold, at: f64) -> f64 {
        let power = |db: f64| 10f64.powf(db / 10.0);
        let loud = |at: f64| self.at(at).volume.map(|v| power(self.file.laws.volume_db(v))).iter().sum::<f64>();
        let most = loud(at) * power(2.0);
        (hold.release_from..self.frames()).find(|&i| loud(i as f64) <= most).unwrap_or(self.frames() - 1) as f64
    }

    pub fn frames(&self) -> usize {
        self.file.frames.class.len()
    }

    /// Its length at speed 1, s. One with a hold sounds for as long as the key is down.
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 * FRAME_S
    }

    /// The table at frame `at`, which may fall between two frames.
    fn at(&self, at: f64) -> Moment {
        let f = &self.file.frames;
        let last = self.frames() - 1;
        let at = at.clamp(0.0, last as f64);
        let i = (at + 1e-9).floor() as usize;
        let j = (i + 1).min(last);
        let share = (at - i as f64).clamp(0.0, 1.0);
        let near = if share < 0.5 { i } else { j };
        let sound = |n: usize| (f.class[n], f.center.mode[n], f.right.noise[n], f.right.shaped[n]);
        let (i, j, share) = if sound(i) == sound(j) { (i, j, share) } else { (near, near, 0.0) };
        let mix = |a: f64, b: f64| a * (1.0 - share) + b * share;
        let bend = |v: &[Option<f64>]| Some(mix(v[i]?, v[j]?));
        let hz = |v: &[Option<f64>]| Some(mix(v[i]?.ln(), v[j]?.ln()).exp());
        let knobs = |v: &[Option<[u8; 3]>]| -> Option<[f64; 3]> {
            let (a, b) = (v[i]?, v[j]?);
            Some(std::array::from_fn(|k| mix(f64::from(a[k]), f64::from(b[k])) / 127.0))
        };
        let volume = |v: &[u8]| mix(f64::from(v[i]), f64::from(v[j]));
        let voice = |bands: &[Option<[u8; 3]>], corner: &[Option<f64>], bends: &[Option<f64>]| {
            Some(Voice { bands: knobs(bands)?, corner_hz: hz(corner)?, bend: bend(bends)?, at })
        };
        Moment {
            left: voice(&f.left.bands, &f.left.corner_hz, &f.left.bend),
            center: match f.center.mode[near] {
                1 => voice(&f.center.bands, &f.center.corner_hz, &f.center.bend).map(Center::Voice),
                2 => knobs(&f.center.bands).map(|bands| Center::Noise { bands, bend: bend(&f.center.bend) }),
                _ => None,
            },
            right: f.right.noise[near].map(|which| Noise { which: usize::from(which), shaped: f.right.shaped[near], bands: knobs(&f.right.bands) }),
            volume: [volume(&f.left.volume), volume(&f.center.volume), volume(&f.right.volume)],
        }
    }

    /// Every control a run of a phrase may write, whichever phrase it is.
    pub fn fields() -> impl Iterator<Item = (CcTarget, u8)> {
        let voice = [panel::DLPF_CUTOFF, panel::SG_COARSE, panel::SG_FINE];
        let noise = [panel::SG_WAVEFORM, panel::SG_SCALE, panel::SG_MOD_MG1, panel::RESO_INT];
        let of = |p: usize, ccs: Vec<u8>| ccs.into_iter().map(move |cc| (CcTarget::Panel(p as u8), cc));
        of(LEFT, [&BANDS[..], &voice[..]].concat())
            .chain(of(CENTER, [&BANDS[..], &voice[..], &[panel::SG_MOD_ON, panel::DLPF_PEAK]].concat()))
            .chain(of(RIGHT, [&BANDS[..], &noise[..]].concat()))
            .chain(of(LEFT, vec![panel::EM_RELEASE]))
            .chain(mixer::CH_VOLUME.into_iter().map(|cc| (CcTarget::Mixer, cc)))
    }

    /// Every control a run of this one may write: [`Phrase::fields`], and RIGHT's pitch and low-pass
    /// where RIGHT plays a tone.
    pub fn writes(&self) -> impl Iterator<Item = (CcTarget, u8)> + use<> {
        let tone = [panel::DLPF_CUTOFF, panel::SG_COARSE, panel::SG_FINE].map(|cc| (CcTarget::Panel(RIGHT as u8), cc));
        Self::fields().chain(tone.into_iter().filter(|_| self.right_tone.is_some()).collect::<Vec<_>>())
    }

    /// How many keys above the planned ones CENTER and RIGHT play with `key` held. A tone is a key and at
    /// most [`TUNE_ST`] of tuning, and on these two panels the app picks the key: the one nearest to the
    /// tone, since a panel is best in tune in the middle of COARSE. A movement that goes `reach` semitones
    /// down and up takes it further from there, as far as it needs to and no further than LEFT can follow
    /// on the player's own key. A sound that is going already stays as many keys up as it is (`now`)
    /// where that gives `key` one too. A tone that changes its key starts anew.
    fn room(&self, key: u8, reach: [f64; 2], now: Option<[i16; 2]>) -> [i16; 2] {
        let center = match self.ready.center {
            Some(Center::Voice(v)) if self.file.keyed.partials => Some((self.file.keyed.center_interval.into(), v.bend)),
            _ => None,
        };
        let right = self.right_tone.map(|t| (i16::from(self.file.noises[0].keys[0]) - i16::from(self.home_key()), t.bend));
        let tones: [Option<(i16, f64)>; 2] = [center, right];
        let left = self.ready.left.map_or(0.0, |v| v.bend);
        let [low, high] = reach.map(|st| st.clamp(-TUNE_ST - left, TUNE_ST - left));
        std::array::from_fn(|i| {
            let Some((interval, bend)) = tones[i] else { return 0 };
            let now = now.map(|by| by[i]);
            if let Some(by) = now.filter(|&by| on_keyboard(key, interval + by).is_some()) {
                return by;
            }
            let planned = i16::from(key) + interval;
            let tuned = |by: i16| bend - f64::from(by);
            // What the movement would lack there counts before the way from the middle.
            let cost = |by: i16| {
                let lacks = (tuned(by) + high - TUNE_ST).max(0.0) + (-TUNE_ST - tuned(by) - low).max(0.0);
                100.0 * lacks + tuned(by).abs()
            };
            let keys = (NOTE_MIN..=NOTE_MAX).map(|k| i16::from(k) - planned).filter(|&by| tuned(by).abs() <= TUNE_ST);
            // A tone too high for the keyboard is not played, and takes nothing from the ones held beside it.
            keys.min_by(|&a, &b| cost(a).total_cmp(&cost(b))).or(now).unwrap_or(bend.round() as i16)
        })
    }
}

fn unread_version(version: u32) -> String {
    if version > PHRASE_VERSION {
        format!("version {version} is newer than this app reads ({PHRASE_VERSION}). Update the app to play it")
    } else {
        format!("version {version} is no phrase version ({PHRASE_VERSION})")
    }
}

/// Why `name` cannot be a phrase's, or `Ok`: a phrase goes by its file's name.
pub fn check_name(name: &str) -> Result<(), String> {
    let n = name.chars().count();
    let fits = (1..=NAME_MAX).contains(&n) && name.trim() == name && name.chars().all(|c| c.is_ascii_alphanumeric() || " -_".contains(c));
    if fits { Ok(()) } else { Err(format!("name {name:?} must be 1 to {NAME_MAX} letters, digits, spaces, hyphens or underscores")) }
}

/// A phrase's patch decides every panel control, so nothing of the player's sound shapes the
/// words, and leaves TEMPERAMENT alone.
fn check_patch(patch: &PartialSemanticPatch, errors: &mut Vec<String>) {
    // A control the patch decides comes out the same over any sound it is laid on.
    let over = |value: u8| {
        let mut base = HardwarePatch { panels: [[value; 128]; 3], mixer: [value; 128], ..Default::default() };
        SemanticPatch::from_hardware(&base).applied(patch).write_into(&mut base);
        base
    };
    let (low, high) = (over(0), over(127));
    let (mut open, mut tuned) = (Vec::new(), false);
    for p in 0..3u8 {
        for field in PANEL_FIELDS {
            for &cc in field.cc {
                let decided = low.get(CcTarget::Panel(p), cc) == high.get(CcTarget::Panel(p), cc);
                if panel::TEMPERAMENT.contains(&cc) {
                    tuned |= decided;
                } else if !decided {
                    open.push(format!("panel_{}.{}", p + 1, field.name));
                }
            }
        }
    }
    if !open.is_empty() {
        errors.push(format!("the patch leaves {} to the player's sound", open.join(", ")));
    }
    if tuned {
        errors.push("the patch sets TEMPERAMENT, which belongs to the instrument".into());
    }
}

fn check_frames(file: &PhraseFile, errors: &mut Vec<String>) {
    let f = &file.frames;
    let n = f.class.len();
    if !(2..=MAX_FRAMES).contains(&n) {
        errors.push(format!("{n} frames: a phrase has 2 to {MAX_FRAMES}"));
        return;
    }
    let lengths = [
        ("left.volume", f.left.volume.len()),
        ("left.bend", f.left.bend.len()),
        ("left.bands", f.left.bands.len()),
        ("left.corner_hz", f.left.corner_hz.len()),
        ("center.volume", f.center.volume.len()),
        ("center.mode", f.center.mode.len()),
        ("center.bend", f.center.bend.len()),
        ("center.bands", f.center.bands.len()),
        ("center.corner_hz", f.center.corner_hz.len()),
        ("right.volume", f.right.volume.len()),
        ("right.noise", f.right.noise.len()),
        ("right.shaped", f.right.shaped.len()),
        ("right.bands", f.right.bands.len()),
    ];
    let off: Vec<String> = lengths.iter().filter(|(_, m)| *m != n).map(|(name, m)| format!("{name} has {m}")).collect();
    if !off.is_empty() {
        errors.push(format!("the lists differ in length: class has {n}, {}", off.join(", ")));
        return;
    }
    // One line a fault, for the first frame that has it.
    let mut first = |what: &str, bad: &dyn Fn(usize) -> bool| {
        if let Some(i) = (0..n).find(|&i| bad(i)) {
            errors.push(format!("frame {i}: {what}"));
        }
    };
    let corner = |hz: f64| hz.is_finite() && (20.0..=48_000.0).contains(&hz);
    let bend = |st: f64| st.is_finite() && st.abs() <= 48.0;
    let voiced = |i: usize| f.left.bands[i].is_some();
    first("a volume is over 127", &|i| f.left.volume[i].max(f.center.volume[i]).max(f.right.volume[i]) > 127);
    first("a resonator knob is over 127", &|i| [f.left.bands[i], f.center.bands[i], f.right.bands[i]].into_iter().flatten().flatten().any(|k| k > 127));
    first("class is not 0, 1 or 2", &|i| f.class[i] > 2);
    first("center.mode is not 0, 1 or 2", &|i| f.center.mode[i] > 2);
    first("a corner is outside 20 to 48000 Hz", &|i| ![f.left.corner_hz[i], f.center.corner_hz[i]].into_iter().flatten().all(corner));
    first("a bend is over 48 semitones", &|i| ![f.left.bend[i], f.center.bend[i]].into_iter().flatten().all(bend));
    first("LEFT's bands, corner and bend are not all there or all null", &|i| {
        f.left.corner_hz[i].is_some() != voiced(i) || f.left.bend[i].is_some() != voiced(i)
    });
    first("LEFT is open with no voice", &|i| f.left.volume[i] > 0 && !voiced(i));
    first("CENTER's voice lacks its bands, corner or bend", &|i| {
        f.center.mode[i] == 1 && !(f.center.bands[i].is_some() && f.center.corner_hz[i].is_some() && f.center.bend[i].is_some())
    });
    first("CENTER's noise lacks its bands", &|i| f.center.mode[i] == 2 && f.center.bands[i].is_none());
    first("CENTER is open in mode 0", &|i| f.center.volume[i] > 0 && f.center.mode[i] == 0);
    first("right.noise names no noise of this file", &|i| f.right.noise[i].is_some_and(|k| usize::from(k) >= file.noises.len()));
    if (0..n).all(|i| !voiced(i) && f.center.mode[i] == 0 && f.right.noise[i].is_none()) {
        errors.push("nothing sounds in it".into());
    }
}

fn check_keyed(file: &PhraseFile, errors: &mut Vec<String>) {
    let k = &file.keyed;
    let n = file.frames.class.len();
    if let Some(Hold { from, to, release_from }) = k.hold {
        if !(from < to && to - from >= 2 && to <= release_from && release_from < n) {
            errors.push(format!("keyed.hold goes round frames {from} to {to} and on from {release_from}: it needs two frames or more, then the release, inside the {n} there are"));
        }
        if k.rings {
            errors.push("keyed: a sound that rings to its end has no hold".into());
        }
    }
    if k.settles_at > k.hold.map_or(0, |h| h.from) {
        errors.push(format!("keyed.settles_at {} is past the start of the hold: let go before it, the sound would never end", k.settles_at));
    }
    if k.right_is_noise && !k.partials {
        errors.push("keyed.right_is_noise goes with partials: without them RIGHT is noise already".into());
    }
    if k.center_interval.unsigned_abs() > NOTE_MAX - NOTE_MIN {
        errors.push(format!("keyed.center_interval {} is over the keyboard's {} semitones", k.center_interval, NOTE_MAX - NOTE_MIN));
    }
}

/// How long the slowest panel's note takes to fall 40 dB once its key is up, ms, as the releases stand
/// in `live`.
pub fn release_ms(live: &HardwarePatch) -> f64 {
    let ms = |p: u8| crate::curves::EM_RELEASE.forward(f64::from(live.get(CcTarget::Panel(p), panel::EM_RELEASE)) / 127.0).value;
    (0..3).map(ms).fold(0.0, f64::max)
}

/// What the player's hands did since the last tick.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hands<'a> {
    /// The keys down now.
    pub keys: &'a [u8],
    /// Whether one of them was let go and struck again since the last tick.
    pub restruck: bool,
}

/// A press that found every key up, by when the messages came. The keys at two ticks do not tell
/// whether they all were, or for how long.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AfterRest {
    /// How long no key had been down, s.
    pub rest_s: f64,
    /// How long the key pressed had been up itself, s.
    pub own_s: f64,
}

/// What a gesture beside a phrase does to all of it at one tick (`policy::PolicyGesture`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Carried {
    /// Added to the pitch of every panel that has one.
    pub semitones: f64,
    /// Added to the level of the three panels.
    pub db: f64,
    /// Added to the low-pass of LEFT and CENTER while they make a tone.
    pub octaves: f64,
}

/// A run's place in a phrase.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhraseRun {
    pub controls: PhraseControls,
    /// The ticks it has stood ready, up to [`SETTLE_TICKS`].
    settled: u32,
    /// Its patch has not all left for the synth, however long that has been ([`PhraseRun::patch_waits`]).
    waits: bool,
    /// The settle ticks are over and nothing of its patch waits.
    ready: bool,
    hushed: bool,
    /// When the phrase sounding began, and the 10 ms places taken since.
    began: f64,
    places: u64,
    /// The frame it stands at.
    at: f64,
    playing: bool,
    /// The keys down, oldest first. The voice follows the newest. A sound that outlives its key keeps
    /// the last ones here while it plays on.
    down: Vec<u8>,
    /// The tick that saw the last key up, on a sound that plays on or a sentence that waits
    /// ([`PhraseRun::between_keys`]), and where it stood there: its frame and its places.
    lifted: Option<f64>,
    left: (f64, u64),
    /// What [`PhraseRun::pressed_after`] said, until the next tick.
    after_rest: Option<AfterRest>,
    /// The panels the last tick left open.
    open: [bool; 3],
    /// RIGHT was cut off while it was open, and has had no noise since. What rings on in it stays unheard.
    right_cut: bool,
    /// The place has left the hold.
    released: bool,
    /// The keys LEFT sounded at the last tick, and when the last one let go has fallen 40 dB.
    on_left: Vec<u8>,
    rings_until: f64,
    /// Ticks more that LEFT's release stays short.
    closing: u32,
    /// Asked to say the phrase once from the top.
    asked: bool,
    /// The key it holds by itself while it says the phrase.
    own: Option<u8>,
    /// The noise whose keys sound.
    noise: Option<usize>,
    carried: Carried,
    /// The lowest and highest semitones a gesture will go under a key.
    reach: [f64; 2],
    /// Keys CENTER and RIGHT play above the planned ones since the last press ([`Phrase::room`]).
    moved: [i16; 2],
    /// The last key it sounded on: a start's, or one the sound went on to without a new strike.
    last_key: Option<u8>,
    tuning: PhraseTuning,
    /// The last value sent to each control since the phrase began, by [`place`].
    sent: BTreeMap<(u8, u8), u8>,
    worn: character::Worn,
    /// The knobs the player turned on the synth since it began.
    turns: turned::Turns,
    sends: u64,
    phrases: u64,
    late: u64,
    passed_over: u64,
}

/// `bend` as far as a panel tuned `at` semitones from its key can still take it. No bend moves nothing.
fn still_in_reach(bend: f64, at: f64) -> f64 {
    if bend > 0.0 { bend.min((TUNE_ST - at).max(0.0)) } else { bend.max((-TUNE_ST - at).min(0.0)) }
}

/// A control's place in what was sent: the mixer comes after the three panels.
fn place(target: CcTarget, cc: u8) -> (u8, u8) {
    match target {
        CcTarget::Panel(p) => (p, cc),
        CcTarget::Mixer => (3, cc),
    }
}

/// How late one saying was: from its first step to the wake after its volumes had shut.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct SayTiming {
    /// Wakes of the MIDI worker that came 10 ms late or more, and the worst of them.
    pub late_wakes: u64,
    pub worst_wake_ms: f64,
    /// Changes that left more than 30 ms after their time in the plan, and the worst of them.
    pub changes_late: u64,
    pub worst_change_ms: f64,
    /// Frames its own thread came too late for.
    pub frames_passed_over: u64,
    /// From the time of its first step to the moment the last volume had shut.
    pub said_s: f64,
}

impl SayTiming {
    /// Whether the computer was late: the worker or the run's own thread. A change that left late with
    /// neither has another cause.
    pub fn was_late(&self) -> bool {
        self.late_wakes > 0 || self.frames_passed_over > 0
    }
}

/// What a window or a report shows of a run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LivePhrase {
    pub name: String,
    pub says: String,
    pub playing: bool,
    /// It was stopped, and is silent until the keys are up.
    pub waits_for_the_lift: bool,
    /// Why it was stopped, while it waits. None at the end of its length too. The run's job fills it in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends: Option<String>,
    /// The key the voice follows.
    pub key: Option<u8>,
    /// How far through the phrase it stands, 0 to 1.
    pub progress: f32,
    pub controls: PhraseControls,
    /// Phrases started in this run.
    pub phrases: u64,
    /// Ticks that came late enough to pass over a frame, and the frames passed over.
    pub late_ticks: u64,
    pub frames_passed_over: u64,
    /// The knobs the player turned on the synth, each on top of its movement.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub turned: Vec<Turned>,
    /// A calibration puts every key at its pitch: today's, or the one a kept performance has in its file.
    /// Otherwise each sounds as it stands on the synth.
    pub in_tune: bool,
    /// How late the saying was that sounds, or that sounded last. The run's job fills it in.
    pub timing: SayTiming,
}

/// The settings of one tick, for the key the voice follows.
struct Settings<'a> {
    laws: &'a PhraseLaws,
    controls: PhraseControls,
    /// The key each panel sounds.
    keys: [u8; 3],
    /// What the key and a gesture do to the corner, a ratio: 1 where the formants stay.
    corner: f64,
    /// Semitones on top of each panel's own bend.
    lift: [f64; 3],
    /// What this synth needs on top of that.
    trim: in_tune::Trim,
    out: Vec<Setting>,
    /// The voice LEFT and CENTER were set to, for a character to say.
    said: [Option<Voice>; 2],
    /// This tick or the next has a noise of CENTER's, so its switch may go on.
    noise_near: bool,
    /// CENTER was set for a noise, with the switch on or still to come.
    for_noise: bool,
}

impl Settings<'_> {
    fn set(&mut self, p: usize, cc: u8, value: u8) {
        self.out.push((CcTarget::Panel(p as u8), cc, value));
    }

    fn bands(&mut self, p: usize, knobs: [f64; 3]) {
        for (b, knob) in knobs.into_iter().enumerate() {
            let moved = self.laws.band_moved(p, b, knob, self.controls.tract);
            self.set(p, BANDS[b], knob_cc(moved));
        }
    }

    fn tune(&mut self, p: usize, bend: f64) {
        let st = (bend * self.controls.pitch + self.lift[p] + self.trim.cents[p] / 100.0).clamp(-TUNE_ST, TUNE_ST);
        let [coarse, fine] = if self.trim.measured {
            in_tune::knobs_that_sound(st)
        } else {
            let coarse = bipolar_to_cc(st as f32, COARSE_ST);
            let rest = (st - f64::from(cc_to_bipolar(coarse, COARSE_ST))) * 100.0;
            [coarse, bipolar_to_cc(rest.clamp(-99.0, 99.0) as f32, FINE_CENTS)]
        };
        self.set(p, panel::SG_COARSE, coarse);
        self.set(p, panel::SG_FINE, fine);
    }

    fn set_voice(&mut self, p: usize, v: Voice) {
        self.said[p] = Some(v);
        self.bands(p, v.bands);
        self.tone(p, Tone { corner_hz: v.corner_hz, bend: v.bend });
    }

    fn tone(&mut self, p: usize, t: Tone) {
        // The laws have no low-pass for RIGHT, so CENTER's stands in for it.
        let knob = self.laws.low_pass_for(p.min(CENTER), t.corner_hz * self.controls.tract * self.corner, self.keys[p]);
        self.set(p, panel::DLPF_CUTOFF, knob_cc(knob));
        self.tune(p, t.bend);
    }

    fn center(&mut self, center: Center) {
        match center {
            Center::Voice(v) => {
                self.set(CENTER, panel::SG_MOD_ON, switch_to_cc(false));
                self.set_voice(CENTER, v);
            }
            Center::Noise { bands, bend } => {
                self.for_noise = true;
                self.set(CENTER, panel::SG_MOD_ON, switch_to_cc(self.noise_near));
                self.bands(CENTER, bands);
                self.set(CENTER, panel::DLPF_CUTOFF, knob_cc(CENTER_NOISE_CUTOFF));
                if let Some(bend) = bend {
                    self.tune(CENTER, bend);
                }
            }
        }
    }

    /// RIGHT's wave form, footage and modulation.
    fn source(&mut self, n: &PhraseNoise) {
        self.set(RIGHT, panel::SG_WAVEFORM, n.waveform.encode(Codec::Selector(6)));
        self.set(RIGHT, panel::SG_SCALE, n.scale.encode(Codec::Selector(4)));
        self.set(RIGHT, panel::SG_MOD_MG1, n.depth);
    }

    fn noise(&mut self, n: Noise) {
        self.set(RIGHT, panel::RESO_INT, if n.shaped { 127 } else { 0 });
        if let Some(knobs) = n.bands {
            self.bands(RIGHT, knobs);
        }
    }
}

impl PhraseRun {
    /// Move the controls. Asked to say the phrase, it does so once from the top: by itself on its
    /// home key, or on the player's key if one is down.
    pub fn moved(&mut self, by: &PhraseMove) {
        self.controls = by.on(self.controls);
        self.asked |= by.say;
        if by.as_it_was {
            self.turns.forget();
        }
    }

    /// A policy that gave `was` is replaced by one that gives `now`. A control that only `was` names
    /// goes back to as planned. One that neither names stays where the player moved it.
    pub fn set_anew(&mut self, was: &PhraseMove, now: &PhraseMove) {
        let (planned, c) = (PhraseControls::default(), self.controls);
        self.controls = PhraseControls {
            pitch: was.pitch.map_or(c.pitch, |_| planned.pitch),
            speed: was.speed.map_or(c.speed, |_| planned.speed),
            tract: was.tract.map_or(c.tract, |_| planned.tract),
            breath_db: was.breath_db.map_or(c.breath_db, |_| planned.breath_db),
            character: was.character.map_or(c.character, |_| planned.character),
            amount: was.amount.map_or(c.amount, |_| planned.amount),
        };
        self.moved(now);
    }

    /// Tune it to the synth it plays on, whichever phrase the run comes to have.
    pub fn tune_to(&mut self, tuning: PhraseTuning) {
        self.tuning = tuning;
    }

    /// From the next press on, leave room for a gesture that goes this many semitones down and up.
    pub fn leave_room(&mut self, reach: [f64; 2]) {
        self.reach = reach;
    }

    /// Move all of it by this much, until told otherwise.
    pub fn carry(&mut self, by: Carried) {
        self.carried = by;
    }

    /// For the next tick: a key went down since the last one and found every key up.
    pub fn pressed_after(&mut self, rest: Option<AfterRest>) {
        self.after_rest = rest;
    }

    /// The keys are up, and a sentence waits shut for one that follows at once.
    fn between_keys(&self, phrase: &Phrase) -> bool {
        self.lifted.is_some() && !phrase.file.keyed.outlives_the_key()
    }

    /// The key the run holds by itself on LEFT and CENTER while it says the phrase.
    pub fn own_key(&self) -> Option<u8> {
        self.own
    }

    /// The keys the sound is on: the player's or the run's own, oldest first. None until the patch
    /// has landed. While a sentence waits for the next key of a line, the ones let go.
    pub fn keys(&self) -> &[u8] {
        &self.down
    }

    /// Whether it sounds. A key held past its end is down and plays nothing.
    pub fn playing(&self) -> bool {
        self.playing
    }

    /// The key CENTER plays under `key`, or none where that is off the keyboard.
    pub fn center_key(&self, phrase: &Phrase, key: u8) -> Option<u8> {
        on_keyboard(key, i16::from(phrase.file.keyed.center_interval) + self.moved[0])
    }

    /// The keys CENTER sounds, oldest first.
    pub fn center_keys(&self, phrase: &Phrase) -> impl DoubleEndedIterator<Item = u8> {
        let shut = self.between_keys(phrase);
        self.down.iter().filter(move |_| !shut).filter_map(|&k| self.center_key(phrase, k))
    }

    /// Controls sent.
    pub fn sends(&self) -> u64 {
        self.sends
    }

    /// Whether a note let go on LEFT has yet to fall 40 dB, by LEFT's release and the short one that
    /// closes it ([`Self::write`]). The player's own patch over it before that would sound a note nobody
    /// played.
    pub fn left_rings(&self, now_s: f64) -> bool {
        now_s < self.rings_until
    }

    /// Follow the keys LEFT sounds, the hands' and the run's own. True where one went up since the last tick.
    fn follow_left(&mut self, phrase: &Phrase, now_s: f64, keys: &[u8]) -> bool {
        let on: Vec<u8> = keys.iter().copied().chain(self.own).collect();
        let went_up = self.on_left.iter().any(|k| !on.contains(k));
        if went_up {
            self.rings_until = self.rings_until.max(now_s + phrase.left_release_ms / 1000.0);
        }
        self.on_left = on;
        went_up
    }

    /// The keys of RIGHT that sound now: a noise's cluster as planned, or tones moved with the key.
    pub fn noise_keys(&self, phrase: &Phrase) -> Vec<u8> {
        let key = self.down.last().copied().unwrap_or(phrase.home_key());
        self.noise.map_or(Vec::new(), |n| self.right_keys(phrase, n, key))
    }

    /// The keys RIGHT plays for noise `n` under `key`.
    fn right_keys(&self, phrase: &Phrase, n: usize, key: u8) -> Vec<u8> {
        let by = if phrase.file.keyed.right_is_a_tone() { i16::from(key) - i16::from(phrase.home_key()) + self.moved[1] } else { 0 };
        phrase.file.noises[n].keys.iter().filter_map(|&k| on_keyboard(k, by)).collect()
    }

    /// The key each panel plays its tone on under `key`, or none where that is off the keyboard.
    fn played_on(&self, phrase: &Phrase, key: u8) -> [Option<u8>; 3] {
        let right = phrase.right_tone.and_then(|_| self.right_keys(phrase, 0, key).first().copied());
        [Some(key), self.center_key(phrase, key), right]
    }

    pub fn live(&self, phrase: &Phrase) -> LivePhrase {
        let playing = self.playing && !self.between_keys(phrase);
        LivePhrase {
            name: phrase.name().to_owned(),
            says: phrase.says().to_owned(),
            playing,
            waits_for_the_lift: self.hushed,
            ends: None,
            key: self.down.last().copied().filter(|_| !self.between_keys(phrase)),
            progress: if playing { (self.at / (phrase.frames() - 1) as f64) as f32 } else { 0.0 },
            controls: self.controls,
            phrases: self.phrases,
            late_ticks: self.late,
            frames_passed_over: self.passed_over,
            turned: self.turns.list(),
            in_tune: self.tuning.keys.is_some(),
            timing: SayTiming::default(),
        }
    }

    /// The places of 10 ms from the start of the phrase to the one nearest `now_s`.
    fn places_at(&self, now_s: f64) -> u64 {
        ((now_s - self.began) / FRAME_S).round().max(0.0) as u64
    }

    /// When the plan had the step of a tick at `now_s`. After a late tick that is the place it landed
    /// on and not one it passed over: `frames_passed_over` counts those.
    pub fn due_s(&self, now_s: f64) -> f64 {
        self.began + self.places_at(now_s) as f64 * FRAME_S
    }

    /// A run with its controls where `set` puts them.
    pub fn starting(set: PhraseMove) -> Self {
        let mut run = Self::default();
        run.moved(&set);
        run
    }

    /// The run goes on with another phrase, whose patch was just laid on the sound: it stands ready
    /// as at its start. The counts go on, and a run told to fall silent stays silent. What a character
    /// moved is still on the synth, so the run still knows of it.
    pub fn recast(&mut self, set: PhraseMove) {
        *self = Self {
            worn: std::mem::take(&mut self.worn),
            hushed: self.hushed,
            open: self.open,
            on_left: std::mem::take(&mut self.on_left),
            rings_until: self.rings_until,
            // The other table's end would have closed what still rings of it.
            closing: CLOSING_TICKS,
            tuning: self.tuning,
            sends: self.sends,
            phrases: self.phrases,
            late: self.late,
            passed_over: self.passed_over,
            ..Self::starting(set)
        };
    }

    /// Whether a key the run plays on LEFT may go down. Before that it would sound the player's own patch,
    /// or half of this one. A key a hand holds on the synth sounds there without being asked.
    pub fn stands_ready(&self) -> bool {
        self.ready
    }

    /// Whether something of its patch still waits to leave for the synth, for the next tick: the ticks alone
    /// do not tell where the MIDI worker is late, and notes leave ahead of settings that wait with them. Once
    /// it stands ready this changes nothing.
    pub fn patch_waits(&mut self, waits: bool) {
        self.waits = waits;
    }

    /// Compare every control with the synth's at the next tick: something else may have moved one.
    pub fn look_again(&mut self) {
        self.sent.clear();
    }

    /// The last turn of each knob the player turned on the synth in this run, for the next tick.
    pub fn knobs(&mut self, turned: Vec<crate::run_mixer::KnobTurn>) {
        self.turns.knobs(turned);
    }

    /// Fall silent for good, whatever the hands do: every volume shut and no key of its own.
    pub fn hush(&mut self) {
        (self.hushed, self.own) = (true, None);
        self.fall_silent();
    }

    fn fall_silent(&mut self) {
        self.playing = false;
        self.lifted = None;
        self.down.clear();
    }

    /// One tick at `now_s`: the settings to send. `live` is the patch as it stands, read for a
    /// control this run has not sent yet. `level` gives the value to ask of a panel's volume from
    /// the one the phrase has there: a volume set by hand and the speaker saver have a say in it.
    pub fn step(&mut self, phrase: &Phrase, now_s: f64, hands: Hands, live: &HardwarePatch, level: impl Fn(usize, u8) -> u8) -> Vec<Setting> {
        self.go(phrase, now_s, hands);
        self.write(phrase, now_s, live, level)
    }

    /// Start it from the top, under the keys down.
    pub fn start(&mut self, phrase: &Phrase, now_s: f64) {
        (self.began, self.places, self.at, self.playing) = (now_s, 0, 0.0, true);
        self.released = false;
        self.phrases += 1;
        self.last_key = self.down.last().copied();
        self.moved = phrase.room(self.last_key.unwrap_or(phrase.home_key()), self.reach, None);
        // A knob may have been turned since the last phrase.
        self.look_again();
    }

    /// The first half of [`Self::step`]: take the hands in and move on. True where it started.
    pub fn go(&mut self, phrase: &Phrase, now_s: f64, hands: Hands) -> bool {
        let after_rest = self.after_rest.take();
        let went_up = self.follow_left(phrase, now_s, hands.keys);
        if self.hushed || self.settled < SETTLE_TICKS || (self.waits && !self.ready) {
            self.settled = (self.settled + 1).min(SETTLE_TICKS);
            return false;
        }
        self.ready = true;
        let asked = std::mem::take(&mut self.asked);
        if hands.keys.is_empty() {
            if asked {
                self.own = Some(phrase.home_key());
                self.down.clear();
            }
        } else if self.own.take().is_some() {
            // The player takes over from a phrase the run was saying by itself, from the top.
            self.down.clear();
        }
        let own = self.own;
        let keys = own.as_ref().map_or(hands.keys, std::slice::from_ref);
        if keys.is_empty() && self.playing {
            self.advance(phrase, now_s);
            if self.lifted.is_none() && self.playing {
                self.lifted = Some(now_s);
                self.left = (self.at, self.places);
            }
            // However short the press, a strike plays out before the release.
            if self.playing && !self.released && self.at >= phrase.file.keyed.settles_at as f64 {
                self.released = true;
                // This is the note that is to ring on.
                self.closing = 0;
                if let Some(h) = phrase.file.keyed.hold {
                    self.at = self.at.max(phrase.let_go_at(h, self.at));
                }
            }
            if !phrase.file.keyed.outlives_the_key() && self.lifted.is_none_or(|up| now_s - up > KEPT_S) {
                self.fall_silent();
            }
            return false;
        }
        // Every key was up, between two ticks or since the tick at `up`: the next goes on in the same
        // line, or starts over.
        let up = self.lifted.take();
        let again = match (after_rest, up) {
            (Some(a), _) => a.rest_s >= LEGATO_S || a.own_s < REPEAT_S,
            // Keys that come without their times: the ticks stand in for them, right to within one.
            (None, Some(up)) => now_s - up + FRAME_S / 2.0 >= LEGATO_S || keys.iter().any(|k| self.down.contains(k)),
            (None, None) => false,
        };
        if again {
            self.down.clear();
        } else if up.is_some() {
            // Where it would stand had a key been down all along.
            self.released = false;
            self.at = self.landed(phrase, self.left.0 + (self.places - self.left.1) as f64 * self.controls.speed);
        }
        let held = !self.down.is_empty();
        self.down.retain(|k| keys.contains(k));
        let mut new: Vec<u8> = keys.iter().copied().filter(|k| !self.down.contains(k)).collect();
        new.sort_unstable();
        new.dedup();
        let pressed = !new.is_empty();
        self.down.append(&mut new);
        if (pressed || went_up) && self.left_rings(now_s) {
            // LEFT opens again for this key, and would sound the one before with it.
            self.closing = CLOSING_TICKS;
        }
        if self.down.is_empty() {
            self.playing = false;
        } else if (pressed && !(held && self.playing && !phrase.file.keyed.rings)) || (hands.restruck && self.down.len() == 1) || asked {
            self.start(phrase, now_s);
            return true;
        } else if self.playing {
            if let Some(&key) = self.down.last() {
                self.last_key = Some(key);
                self.moved = phrase.room(key, self.reach, Some(self.moved));
            }
            self.advance(phrase, now_s);
            // A key struck where no voice is left to move would be silent for as long as it is held.
            if pressed && phrase.file.keyed.hold.is_none() && self.at > phrase.last_voice as f64 {
                self.start(phrase, now_s);
                return true;
            }
        }
        false
    }

    /// Move on by the clock, so a late tick lands on the frame that is due. A run wakes ahead of the
    /// MIDI worker by a few ms, more or fewer from tick to tick, so a tick counts for the place
    /// nearest to it.
    fn advance(&mut self, phrase: &Phrase, now_s: f64) {
        let due = self.places_at(now_s);
        let steps = due.saturating_sub(self.places);
        self.places = self.places.max(due);
        let on = self.at + steps as f64 * self.controls.speed;
        self.at = self.landed(phrase, on);
        // Said by the run itself, a hold goes by once.
        self.released |= self.own.is_some() && self.at != on;
        if steps > 1 {
            self.late += 1;
            self.passed_over += steps - 1;
        }
        if self.at > (phrase.frames() - 1) as f64 {
            self.playing = false;
            if self.own.take().is_some() || self.lifted.is_some() {
                // LEFT's note is on its slow release still, under a volume the next strike opens.
                self.closing = CLOSING_TICKS;
                self.fall_silent();
            }
        }
    }

    /// Where a step to frame `at` comes out: round the hold under the player's key, and on to the
    /// release for a sound the run plays by itself.
    fn landed(&self, phrase: &Phrase, at: f64) -> f64 {
        let Some(h) = phrase.file.keyed.hold.filter(|h| !self.released && at >= h.to as f64) else { return at };
        let over = at - h.to as f64;
        if self.own.is_some() { h.release_from as f64 + over } else { h.from as f64 + over % (h.to - h.from) as f64 }
    }

    /// The second half of [`Self::step`]: the settings to send.
    pub fn write(&mut self, phrase: &Phrase, now_s: f64, live: &HardwarePatch, level: impl Fn(usize, u8) -> u8) -> Vec<Setting> {
        let own = phrase.left_release;
        let closes = self.hushed || self.closing > 0;
        let release = if closes { own.min(SHORT_RELEASE) } else { own };
        if closes {
            // It closes a note already dying away as well.
            self.rings_until = self.rings_until.min(now_s + CLOSED_S);
        }
        self.closing = self.closing.saturating_sub(1);
        let release = (CcTarget::Panel(LEFT as u8), panel::EM_RELEASE, release);
        // A sound that is cut is shut before anything else moves: a switch, a wave form and a footage
        // leave ahead of the volumes of the same tick, and a volume takes up to 10 ms to shut. LEFT's
        // release leaves after them.
        if self.hushed || self.between_keys(phrase) || (!self.playing && self.open.contains(&true)) {
            self.right_cut |= self.open[RIGHT];
            (self.noise, self.open) = (None, [false; 3]);
            let shut = (0..3).map(|p| (CcTarget::Mixer, mixer::CH_VOLUME[p], level(p, 0)));
            return self.news(shut.chain([release]).collect(), live);
        }
        if !self.playing && self.down.is_empty() {
            // The panels stand tuned as for the last key: 50 ms after a jump of COARSE the pitch still lacks
            // 3 percent of it, and 0.7 after a second.
            self.moved = phrase.room(self.last_key.unwrap_or(phrase.home_key()), self.reach, None);
        }
        // What sounds now, and what the panels must be ready for one and two ticks on. The controls
        // of one tick reach the synth in the flush's own order, not in this list's. So a panel that
        // is quiet now takes the next sound's settings a tick early, and RIGHT its source two. LEFT and
        // CENTER take their first sound's at the press: the low-pass has to move to the key, and it
        // closes slowly. CENTER's noise switch does not stand ready with the rest: the noise leaves the
        // panel sharp for seconds after, so it goes on one tick ahead and not while the run waits.
        let last = (phrase.frames() - 1) as f64;
        let ahead = |ticks: f64| {
            let at = self.landed(phrase, self.at + ticks * self.controls.speed);
            (self.playing && at <= last).then(|| phrase.at(at))
        };
        let now = if self.playing { phrase.at(self.at) } else { phrase.ready };
        // Struck over itself with a silent top, the phrase is cut as well, and its first settings wait a
        // tick for the volumes. A press from silence finds nothing new at its second tick. RIGHT is silent
        // where it has no noise: its volume stands at the level of its first one from the top on.
        let silent = [now.volume[LEFT] == 0.0, now.volume[CENTER] == 0.0, now.volume[RIGHT] == 0.0 || now.right.is_none()];
        let cut: [bool; 3] = std::array::from_fn(|p| self.began == now_s && self.open[p] && silent[p]);
        let press = (self.playing && self.places <= 1).then_some(phrase.ready);
        let (next, after) = (ahead(1.0), ahead(2.0));
        // A table that begins on the noise itself has no tick to put the switch ahead of it.
        let near = if self.playing { now.center.or(next.and_then(|m| m.center)) } else { phrase.at(0.0).center };
        let noise_near = matches!(near, Some(Center::Noise { .. }));
        self.noise = now.right.filter(|_| self.playing).map(|n| n.which);
        let key = self.down.last().copied().unwrap_or(phrase.home_key());
        let laws = &phrase.file.laws;
        let partials = phrase.file.keyed.partials;
        // A partial's bend is where it is tuned, and so is a hum's under noise: not a movement of the
        // pitch to keep more or less of.
        let pitch = if phrase.voice { self.controls.pitch } else { 1.0 };
        let melody = |bend: f64| phrase.melody(bend, pitch);
        let sung = |v: Voice| Voice { bend: melody(v.bend), ..v };
        // The bends have the melody's share in them from here on.
        let controls = PhraseControls { pitch: 1.0, ..self.controls };
        let left = now.left.or(next.and_then(|m| m.left)).or(press.and_then(|m| m.left)).map(sung);
        let center = now.center.or(next.and_then(|m| m.center)).or(press.and_then(|m| m.center)).map(|c| match c {
            Center::Voice(v) => Center::Voice(sung(v)),
            Center::Noise { bands, bend } => Center::Noise { bands, bend: bend.map(melody) },
        });
        let Carried { semitones: asked, octaves, .. } = self.carried;
        // The panels bend as one, so all of them stop where the first comes to the end of its tuning. One
        // whose key would be off the keyboard plays nothing and holds none back.
        let on = self.played_on(phrase, key);
        let of_center = if let Some(Center::Voice(v)) = center { on[CENTER].map(|_| v.bend) } else { None };
        let bends = [left.map(|v| v.bend), of_center, phrase.right_tone.filter(|_| on[RIGHT].is_some()).map(|t| t.bend)];
        let keys = on.map(|k| k.unwrap_or(key));
        // With no key down the panels keep the last key's cents as well.
        let tuned_for = self.down.last().copied().or(self.last_key).unwrap_or(key);
        let trim = self.tuning.on(self.played_on(phrase, tuned_for).map(|k| k.unwrap_or(tuned_for)));
        let from_keys = [0, self.moved[0], self.moved[1]].map(f64::from);
        let stand = (0..3).filter_map(|p| Some(bends[p]? - from_keys[p] + trim.cents[p] / 100.0));
        let semitones = stand.fold(asked, still_in_reach);
        // A tone's low-pass goes with its pitch. A voice's stays, or its vowels would move.
        let (of_the_key, of_a_bend) = if partials { (f64::from(key) - f64::from(phrase.home_key()), semitones) } else { (0.0, 0.0) };
        let corner = ((of_the_key + of_a_bend) / 12.0 + octaves).exp2();
        let lift = from_keys.map(|by| semitones - by);
        // Without what a gesture does at this moment, so that a knob position always gives the same sound.
        self.turns.look(phrase, controls.tract, keys, (of_the_key / 12.0).exp2(), now_s, live);
        let out = Vec::with_capacity(28);
        let mut set = Settings { laws, controls, keys, corner, lift, trim, out, said: [None; 2], noise_near, for_noise: false };
        if let Some(v) = left.filter(|_| !cut[LEFT]) {
            set.set_voice(LEFT, v);
        }
        if let Some(c) = center.filter(|_| !cut[CENTER]) {
            set.center(c);
        }
        let right = now.right.or(next.and_then(|m| m.right));
        if let Some(n) = right.or(after.and_then(|m| m.right)).filter(|_| !cut[RIGHT]) {
            let from = set.out.len();
            set.source(&phrase.file.noises[n.which]);
            // Notes leave ahead of the settings of their tick. Where two noises touch, RIGHT's keys are
            // up for the tick that changes what they sound.
            let stands = |target, cc| self.sent.get(&place(target, cc)).copied().unwrap_or_else(|| live.get(target, cc));
            if set.out[from..].iter().any(|&(target, cc, value)| stands(target, cc) != value) {
                self.noise = None;
            }
        }
        if let Some(n) = right.filter(|_| !cut[RIGHT]) {
            set.noise(n);
        }
        if let Some(t) = phrase.right_tone.filter(|_| !cut[RIGHT]) {
            set.tone(RIGHT, t);
        }
        let on_top = [LEFT, CENTER].map(|p| trim.cents[p] / 100.0);
        let scene = character::Scene { phrase, seed: self.phrases, seconds: self.places as f64 * FRAME_S, bent: asked, trim: on_top };
        let for_noise = set.for_noise;
        let mut wanted = self.worn.over(set, scene);
        let center_is_noise = matches!(now.center, Some(Center::Noise { .. }));
        self.turns.over(laws, for_noise, &mut wanted, now_s, &mut self.sent);
        // Cut off, RIGHT stays shut up to the tick before its next noise.
        self.right_cut = cut[RIGHT] || (self.right_cut && right.is_none());
        for (p, volume) in now.volume.into_iter().enumerate() {
            let volume = if p == RIGHT && self.right_cut { 0.0 } else { volume };
            let noise = (p == RIGHT && !phrase.file.keyed.right_is_a_tone()) || (p == CENTER && center_is_noise);
            let volume = if noise && volume > 0.0 { laws.lifted(volume, self.controls.breath_db) } else { volume };
            let by = self.carried.db;
            let volume = if by != 0.0 && volume > 0.0 { laws.volume_moved(volume, by) } else { volume };
            let asked = level(p, volume.round() as u8);
            self.open[p] = asked > 0;
            wanted.push((CcTarget::Mixer, mixer::CH_VOLUME[p], asked));
        }
        wanted.push(release);
        self.news(wanted, live)
    }

    /// The settings that differ from the last one sent of each control.
    fn news(&mut self, mut wanted: Vec<Setting>, live: &HardwarePatch) -> Vec<Setting> {
        wanted.retain(|&(target, cc, value)| {
            let before = self.sent.insert(place(target, cc), value);
            // A run holds a mixer volume only once it has asked for it, so each is asked for on
            // the first tick, even where the patch already has it.
            before.map_or(target == CcTarget::Mixer || live.get(target, cc) != value, |v| v != value)
        });
        self.sends += wanted.len() as u64;
        wanted
    }
}

/// The folder phrases are kept in, one file each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    dir: PathBuf,
}

/// A file of the folder as a list last saw it: its name before [`PHRASE_EXTENSION`], when it
/// changed and its size. A list is read again only when one of these moved.
pub type Seen = (String, Option<SystemTime>, u64);

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Every phrase file here, in the order of their names, whether or not it can be played.
    pub fn files(&self) -> Vec<Seen> {
        let mut files: Vec<Seen> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().strip_suffix(PHRASE_EXTENSION)?.to_owned();
                let about = e.metadata().ok()?;
                Some((name, about.modified().ok(), about.len()))
            })
            .collect();
        files.sort_unstable();
        files
    }

    /// Keep one under a name nothing has yet. It is checked as a run would check it.
    pub fn save_new(&self, name: &str, file: &PhraseFile) -> Result<PathBuf, String> {
        Phrase::new(name, file.clone())?;
        if built_in(name).is_some() {
            return Err(format!("the app has its own phrase named {name:?}"));
        }
        let path = self.dir.join(format!("{name}{PHRASE_EXTENSION}"));
        let text = serde_json::to_string(file).map_err(|e| format!("{name}: {e}"))?;
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        crate::save_jail::write_new(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    /// Whether a file of the app's own or of this folder has the name.
    pub fn has(&self, name: &str) -> bool {
        built_in(name).is_some() || self.dir.join(format!("{name}{PHRASE_EXTENSION}")).exists()
    }

    /// Why the file of that name in this folder is not the phrase that plays, where there is one: the
    /// app's own goes before it.
    pub fn passed_over(&self, name: &str) -> Option<String> {
        let why = self.load(name).err().filter(|_| built_in(name).is_some())?;
        let there = self.files().iter().any(|f| f.0 == name);
        there.then(|| format!("{} is not played: {why}", self.dir.join(format!("{name}{PHRASE_EXTENSION}")).display()))
    }

    /// Read one, or none if it is not here.
    pub fn load(&self, name: &str) -> Result<Option<Phrase>, String> {
        check_name(name)?;
        if built_in(name).is_some() {
            return Err(format!("the app has its own phrase named {name:?}. Give this file another name"));
        }
        let path = self.dir.join(format!("{name}{PHRASE_EXTENSION}"));
        match std::fs::read_to_string(&path) {
            Ok(text) => Phrase::from_json(name, &text).map(Some).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

/// Phrases that come with the app: name and file.
const BUILT_IN: [(&str, &str); 4] = [
    ("Black cat", include_str!("phrases/Black cat.phrase.json")),
    ("Fresh bread", include_str!("phrases/Fresh bread.phrase.json")),
    ("Row your boat", include_str!("phrases/Row your boat.phrase.json")),
    ("Wash the cup", include_str!("phrases/Wash the cup.phrase.json")),
];

fn built_in(name: &str) -> Option<Result<Phrase, String>> {
    let (name, text) = BUILT_IN.iter().find(|(n, _)| *n == name)?;
    Some(Phrase::from_json(name, text).map_err(|e| format!("{name}: {e}")))
}

/// A patch that sets every control a phrase must, and the laws measured beside it, as the app's own
/// phrases hold them: what a new table starts from.
pub(crate) fn measured() -> (PartialSemanticPatch, PhraseLaws) {
    let own = Phrase::from_json(BUILT_IN[0].0, BUILT_IN[0].1).expect("the app's own phrase is part of the program");
    (own.file.patch, own.file.laws)
}

/// A row of the list a player chooses from.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub name: String,
    pub built_in: bool,
    /// What it says, or why it cannot be played.
    pub says: Result<String, String>,
    /// How a key plays it: a sentence's way where it cannot be played.
    pub keyed: KeyedSound,
    /// It has a voice, which a character and the melody's control change, and noise, which the breath's
    /// does. Neither where it cannot be played.
    pub voice: bool,
    pub breath: bool,
}

impl Listed {
    /// The row of `found`, looked for under `name`.
    pub fn of(name: &str, built_in: bool, found: Result<Phrase, String>) -> Self {
        let has = |of: fn(&Phrase) -> bool| found.as_ref().is_ok_and(of);
        Self {
            name: name.to_owned(),
            built_in,
            keyed: found.as_ref().map(|p| p.file.keyed.clone()).unwrap_or_default(),
            voice: has(|p| p.voice),
            breath: has(|p| p.breath),
            says: found.map(|p| p.file.says),
        }
    }
}

/// Every phrase there is: the app's own, then a row for each file in `store`, those that cannot be
/// played with the reason.
pub fn listed(store: Option<&Store>) -> Vec<Listed> {
    let own = BUILT_IN.iter().filter_map(|(name, _)| Some(Listed::of(name, true, built_in(name)?)));
    let kept = store.into_iter().flat_map(|s| {
        // A file can go between the look at the folder and the read.
        s.files().into_iter().filter_map(|(name, ..)| Some(Listed::of(&name, false, s.load(&name).transpose()?)))
    });
    own.chain(kept).collect()
}

/// The phrase of that name: one of the app's own, or one kept in `store`.
pub fn find(name: &str, store: Option<&Store>) -> Result<Arc<Phrase>, String> {
    if let Some(own) = built_in(name) {
        return own.map(Arc::new);
    }
    if let Some(kept) = store.map(|s| s.load(name)).transpose()?.flatten() {
        return Ok(Arc::new(kept));
    }
    let there: Vec<String> = listed(store).into_iter().filter(|l| l.says.is_ok()).map(|l| l.name).collect();
    let more = store.map_or(String::new(), |s| format!(". Another is read from the folder {}, as <name>{PHRASE_EXTENSION}", s.dir.display()));
    Err(format!("no phrase named {name:?}. There are: {}{more}", there.join(", ")))
}

/// Black cat from its first noise that follows two silent frames, with those in front. The noise is one of
/// `panel`'s: CENTER's, or RIGHT's with CENTER silent. None of the app's own sentences opens with a
/// noise, and a recording can.
#[cfg(test)]
fn from_a_noise(panel: usize) -> Phrase {
    let mut file: serde_json::Value = serde_json::from_str(BUILT_IN[0].1).unwrap();
    let (mode, noise) = (&file["frames"]["center"]["mode"], &file["frames"]["right"]["noise"]);
    let starts = |i: usize| if panel == CENTER { mode[i] == 2 } else { mode[i] == 0 && !noise[i].is_null() };
    let silent = |i: usize| mode[i] == 0 && noise[i].is_null();
    let first = (2..mode.as_array().unwrap().len()).find(|&i| silent(i - 2) && silent(i - 1) && starts(i)).unwrap();
    let cut = |column: &mut serde_json::Value| drop(column.as_array_mut().unwrap().drain(..first - 2));
    cut(&mut file["frames"]["class"]);
    for list in ["left", "center", "right"] {
        file["frames"][list].as_object_mut().unwrap().values_mut().for_each(cut);
    }
    Phrase::from_json("From a noise", &file.to_string()).unwrap()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// A phrase on a synth that holds what it is sent, one tick every 10 ms.
    #[derive(Clone)]
    struct Rig {
        phrase: Phrase,
        run: PhraseRun,
        live: HardwarePatch,
        now: f64,
    }

    impl Rig {
        /// Started, with the phrase's patch on the synth and no tick made.
        fn started(name: &str) -> Self {
            let phrase = built_in(name).unwrap().unwrap();
            let live = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(phrase.patch()).to_hardware(Default::default());
            Self { phrase, run: PhraseRun::default(), live, now: 0.0 }
        }

        /// Standing ready with no key down.
        fn ready(name: &str) -> Self {
            let mut rig = Self::started(name);
            rig.ticks(SETTLE_TICKS, &[]);
            rig
        }

        fn at(&mut self, now: f64, hands: Hands) -> Vec<Setting> {
            self.now = now;
            let sent = self.run.step(&self.phrase, now, hands, &self.live, |_, volume| volume);
            for &(target, cc, value) in &sent {
                self.live.set(target, cc, value);
            }
            sent
        }

        fn tick(&mut self, keys: &[u8]) -> Vec<Setting> {
            self.at(self.now + 0.010, Hands { keys, restruck: false })
        }

        fn ticks(&mut self, n: u32, keys: &[u8]) {
            (0..n).for_each(|_| drop(self.tick(keys)));
        }

        /// Ticks until `there`, at most a phrase's length.
        fn until(&mut self, keys: &[u8], there: impl Fn(&Self) -> bool) {
            let most = self.phrase.frames();
            assert!((0..most).any(|_| {
                self.tick(keys);
                there(self)
            }), "it never came");
        }

        fn volumes(&self) -> [u8; 3] {
            mixer::CH_VOLUME.map(|cc| self.live.get(CcTarget::Mixer, cc))
        }

        fn left(&self, cc: u8) -> u8 {
            self.live.get(CcTarget::Panel(LEFT as u8), cc)
        }

        /// Semitones over its key panel `p` is tuned to.
        fn tuned(&self, p: usize) -> f64 {
            let [coarse, fine] = [panel::SG_COARSE, panel::SG_FINE].map(|cc| self.live.get(CcTarget::Panel(p as u8), cc));
            f64::from(cc_to_bipolar(coarse, COARSE_ST)) + f64::from(cc_to_bipolar(fine, FINE_CENTS)) / 100.0
        }

        fn noise(&self) -> bool {
            !self.run.noise_keys(&self.phrase).is_empty()
        }

        fn shown(&self) -> LivePhrase {
            self.run.live(&self.phrase)
        }
    }

    const SHUT: [u8; 3] = [0; 3];
    const SAY: PhraseMove = PhraseMove { pitch: None, speed: None, tract: None, breath_db: None, character: None, amount: None, say: true, as_it_was: false };

    #[test]
    fn it_stands_ready_with_every_volume_shut() {
        let mut rig = Rig::started("Black cat");
        let first = rig.tick(&[]);
        // The patch has them at 0 already. LEFT stays shut under a run only once the run asks for it.
        for cc in mixer::CH_VOLUME {
            assert!(first.contains(&(CcTarget::Mixer, cc, 0)), "volume {cc} was not asked for on the first tick");
        }
        rig.ticks(20, &[]);
        assert_eq!((rig.volumes(), rig.noise(), rig.shown().playing, rig.shown().phrases), (SHUT, false, false, 0));
        let first_voice = rig.phrase.ready.left.unwrap();
        assert_eq!(BANDS.map(|cc| rig.left(cc)), first_voice.bands.map(knob_cc), "LEFT does not stand at its first sound");
        assert!(rig.tick(&[]).is_empty(), "it goes on sending while nothing changes");
    }

    /// Noise on its oscillators leaves CENTER sharp for seconds after, so the switch is not on while a run
    /// waits. In a rest straight after a noise nothing is sent for CENTER, and it stays as it was, and so it
    /// does on the tick after the last frame, which shuts the volumes and moves nothing else.
    #[test]
    fn center_makes_no_noise_before_the_frame_that_needs_it() {
        for (name, _) in BUILT_IN {
            for wait in [0, 200] {
                let mut rig = Rig::started(name);
                let said = SETTLE_TICKS + rig.phrase.frames() as u32 + 5;
                let (mut on, mut noises) = (false, 0);
                for tick in 0..wait + said + 200 {
                    let played = rig.shown().playing;
                    rig.tick(if (wait..wait + said).contains(&tick) { &[60] } else { &[] });
                    let near = |frames: f64| rig.shown().playing.then(|| rig.phrase.at(rig.run.at + frames).center).flatten();
                    let sound = near(0.0).or(near(1.0));
                    let may = match sound {
                        Some(center) => matches!(center, Center::Noise { .. }),
                        None => (rig.shown().playing || played) && on,
                    };
                    on = rig.live.get(CcTarget::Panel(CENTER as u8), panel::SG_MOD_ON) > 0;
                    noises += u32::from(on);
                    assert!(may || !on, "{name}, pressed at tick {wait}: the switch is on at tick {tick}, frame {}", rig.run.at);
                }
                assert!(noises > 5, "{name}: {noises} ticks of noise");
            }
        }
    }

    #[test]
    fn the_switch_leads_the_first_noise_by_one_tick() {
        for wait in [0, 200] {
            let mut rig = Rig::of(from_a_noise(CENTER).file);
            rig.ticks(wait, &[]);
            let first = (0..rig.phrase.frames()).find(|&f| rig.phrase.at(f as f64).volume[CENTER] > 0.0).unwrap();
            let mut seen = Vec::new();
            for _ in 0..=first {
                rig.tick(&[60]);
                seen.push((rig.live.get(CcTarget::Panel(CENTER as u8), panel::SG_MOD_ON), rig.volumes()[CENTER] > 0));
            }
            assert_eq!((first, seen), (2, vec![(0, false), (127, false), (127, true)]), "pressed after {wait} ticks");
        }
    }

    #[test]
    fn nothing_sounds_until_the_patch_has_landed() {
        for by_itself in [false, true] {
            let mut rig = Rig::started("Black cat");
            let keys: &[u8] = if by_itself { &[] } else { &[60] };
            if by_itself {
                rig.run.moved(&SAY);
            }
            for tick in 0..SETTLE_TICKS {
                rig.tick(keys);
                assert_eq!((rig.volumes(), rig.shown().phrases, rig.run.own_key()), (SHUT, 0, None), "tick {tick}");
            }
            rig.tick(keys);
            assert_eq!(rig.shown().phrases, 1, "a key held or a word asked for in that time was forgotten");
            rig.until(keys, |r| r.volumes()[LEFT] > 0);
        }
    }

    #[test]
    fn a_key_says_it_from_the_top_and_letting_go_stops_it() {
        let mut rig = Rig::ready("Black cat");
        rig.tick(&[60]);
        assert_eq!((rig.shown().playing, rig.shown().key, rig.shown().progress), (true, Some(60), 0.0));
        rig.until(&[60], |r| r.noise() && r.volumes()[RIGHT] > 0);
        rig.tick(&[]);
        assert_eq!((rig.volumes(), rig.noise(), rig.shown().playing), (SHUT, false, false));
        rig.ticks(5, &[]);
        rig.tick(&[60]);
        assert_eq!((rig.shown().progress, rig.shown().phrases), (0.0, 2), "the next press did not start at the top");
    }

    #[test]
    fn the_low_pass_moves_to_the_key_on_the_press_itself() {
        let mut rig = Rig::ready("Black cat");
        let v = rig.phrase.ready.left.unwrap();
        let on = |key| knob_cc(rig.phrase.file.laws.low_pass_for(LEFT, v.corner_hz, key));
        let (home, high) = (on(rig.phrase.home_key()), on(76));
        assert!(high + 5 < home, "the two keys have to differ: {home} and {high}");
        assert_eq!(rig.left(panel::DLPF_CUTOFF), home);
        rig.tick(&[76]);
        // RIGHT's keys open and shut it, so its volume may already stand at its first noise's.
        assert_eq!((rig.left(panel::DLPF_CUTOFF), &rig.volumes()[..RIGHT]), (high, &SHUT[..RIGHT]));
    }

    #[test]
    fn a_second_key_keeps_the_place_and_letting_go_of_it_goes_back() {
        let mut rig = Rig::ready("Black cat");
        rig.until(&[60], |r| r.shown().progress > 0.3 && r.volumes()[LEFT] > 0 && r.volumes()[CENTER] > 0);
        let place = rig.run.at;
        rig.tick(&[60, 67]);
        assert_eq!((rig.run.at, rig.shown().key, rig.shown().phrases), (place + 1.0, Some(67), 1));
        // A lower key pressed later leads too: the newest one does, not the highest.
        rig.tick(&[55, 60, 67]);
        assert_eq!((rig.run.at, rig.shown().key), (place + 2.0, Some(55)));
        let corner = rig.phrase.at(rig.run.at).left.unwrap().corner_hz;
        let on = |key| knob_cc(rig.phrase.file.laws.low_pass_for(LEFT, corner, key));
        assert_eq!(rig.left(panel::DLPF_CUTOFF), on(55), "the low-pass is at {} for key 67", on(67));
        rig.tick(&[60, 67]);
        assert_eq!((rig.run.at, rig.shown().key), (place + 3.0, Some(67)));
        rig.tick(&[60]);
        assert_eq!((rig.run.at, rig.shown().key, rig.shown().phrases), (place + 4.0, Some(60), 1));
        assert!(rig.volumes()[LEFT] > 0, "the change of key shut the voice");
    }

    #[test]
    fn a_key_let_go_and_struck_between_two_ticks_starts_again() {
        let mut rig = Rig::ready("Black cat");
        rig.ticks(50, &[60]);
        rig.at(rig.now + 0.010, Hands { keys: &[60], restruck: true });
        assert_eq!((rig.run.at, rig.shown().phrases), (0.0, 2));
        rig.ticks(50, &[60, 64]);
        rig.at(rig.now + 0.010, Hands { keys: &[60, 64], restruck: true });
        assert_eq!((rig.run.at, rig.shown().phrases), (51.0, 2), "one key of two struck again lost the place");
    }

    #[test]
    fn the_end_shuts_the_panels_and_waits_for_a_press() {
        let mut rig = Rig::ready("Black cat");
        rig.ticks(rig.phrase.frames() as u32 + 1, &[60]);
        assert_eq!((rig.volumes(), rig.noise(), rig.shown().playing), (SHUT, false, false));
        rig.ticks(100, &[60]);
        assert_eq!((rig.volumes(), rig.shown().phrases), (SHUT, 1), "a key held past the end said it again");
        rig.tick(&[60, 64]);
        assert_eq!((rig.shown().playing, rig.shown().key, rig.shown().phrases), (true, Some(64), 2));
    }

    /// One sentence after another, each on a key struck before the last one is let go.
    #[test]
    fn a_key_struck_over_a_held_one_is_heard_wherever_the_phrase_stands() {
        for (name, _) in BUILT_IN {
            for speed in [0.5, 1.0, 2.0] {
                let mut held = Rig::ready(name);
                held.run.controls.speed = speed;
                let whole = (held.phrase.frames() as f64 / speed) as u32 + 3;
                let last = (40.0 / speed) as u32;
                held.ticks(whole - last, &[60]);
                let mut again = Vec::new();
                for before in (0..last).rev() {
                    let mut rig = held.clone();
                    rig.tick(&[60, 67]);
                    // All three have their first voice within 0.4 s of the top.
                    let heard = (0..last).any(|_| {
                        let open = rig.volumes()[LEFT] > 20;
                        rig.tick(&[67]);
                        open
                    });
                    assert!(heard, "{name} at speed {speed}: struck {before} ticks before the end, the key stays silent");
                    again.push(rig.shown().phrases == 2);
                    held.tick(&[60]);
                }
                // While a voice is left it goes on, and from there on it starts again.
                assert!(!again[0] && again.is_sorted() && again[again.len() - 1], "{name} at speed {speed}: {again:?}");
            }
        }
    }

    /// The flush sends a switch, a wave form and a footage ahead of the volumes of the same tick.
    #[test]
    fn a_sentence_cut_short_is_shut_before_a_panel_moves() {
        type Cut = fn(&mut Rig) -> Vec<Setting>;
        let cuts: [(&str, Cut); 3] = [
            ("let go", |r| r.tick(&[])),
            ("stopped", |r| {
                r.run.hush();
                r.tick(&[60])
            }),
            ("changed for another", |r| {
                r.run.recast(PhraseMove::default());
                r.tick(&[60])
            }),
        ];
        for (name, _) in BUILT_IN {
            let mut held = Rig::ready(name);
            let ready = held.live.clone();
            let mut sounding = 0;
            for frame in 0..held.phrase.frames() {
                held.tick(&[60]);
                if held.volumes() == SHUT {
                    continue;
                }
                sounding += 1;
                for (what, cut) in cuts {
                    let mut rig = held.clone();
                    let sent = cut(&mut rig);
                    assert_eq!((rig.volumes(), rig.noise()), (SHUT, false), "{name} {what} at frame {frame}");
                    assert!(sent.iter().all(|s| s.0 == CcTarget::Mixer), "{name} {what} at frame {frame}: {sent:?}");
                }
                let mut rig = held.clone();
                rig.ticks(10, &[]);
                assert!(rig.live == ready && rig.run.keys().is_empty(), "{name} let go at frame {frame} does not stand ready again");
            }
            assert!(sounding > 100, "{name}: {sounding} frames looked at");
        }
    }

    /// The top is silent, so a voice struck over itself is cut as if it was let go. So is a noise of RIGHT's.
    /// Its keys go up, and in the table its volume has its first noise's level from the top on, up to 34 dB
    /// over the one that is cut. A key up for one tick comes back to a noise that still rings.
    #[test]
    fn struck_again_a_panel_waits_for_its_volume() {
        let stands = |rig: &Rig, panels: &[usize]| -> Vec<Setting> {
            let writes = rig.phrase.writes().filter(|w| panels.iter().any(|&p| w.0 == CcTarget::Panel(p as u8)));
            writes.map(|(target, cc)| (target, cc, rig.live.get(target, cc))).collect()
        };
        // A tick some ms on, with the key struck again before it or not.
        let on = |rig: &Rig, ms: f64, restruck: bool| {
            let mut rig = rig.clone();
            rig.at(rig.now + ms / 1000.0, Hands { keys: &[60], restruck });
            rig
        };
        for (name, _) in BUILT_IN {
            let mut held = Rig::ready(name);
            let press = on(&held, 10.0, false);
            let fresh = on(&press, 10.0, false);
            // Two ticks can fall on one place.
            assert_eq!(on(&press, 4.0, false).volumes(), press.volumes(), "{name}, 4 ms after a press from silence");
            let (mut cut, mut noises) = ([0; 3], 0);
            for frame in 0..held.phrase.frames() {
                let what = format!("{name} struck again at frame {frame}");
                held.tick(&[60]);
                let mut rig = held.clone();
                let sent = rig.at(rig.now + 0.010, Hands { keys: &[60], restruck: true });
                assert_eq!((rig.run.at, rig.volumes(), rig.noise()), (0.0, SHUT, false), "{what}");
                for p in (0..3).filter(|&p| held.volumes()[p] > 0) {
                    cut[p] += 1;
                    assert!(sent.iter().all(|s| s.0 != CcTarget::Panel(p as u8)), "{what}: {sent:?}");
                }
                assert_eq!(on(&rig, 4.0, false).volumes(), SHUT, "{what}, 4 ms on");
                assert_eq!(on(&rig, 10.0, true).volumes(), SHUT, "{what} and at once once more");
                assert!(stands(&on(&rig, 10.0, false), &[LEFT, CENTER]) == stands(&fresh, &[LEFT, CENTER]), "{what} is not ready for its top a tick later");
                if !held.noise() {
                    continue;
                }
                noises += 1;
                let mut back = held.clone();
                back.tick(&[]);
                back.tick(&[60]);
                // RIGHT stays shut up to the tick before its first noise, and that one is as after a silence.
                for (mut rig, how) in [(rig, ""), (back, ", up for a tick")] {
                    let (mut first, mut heard) = (press.clone(), false);
                    while !heard || first.noise() {
                        let at = first.run.at;
                        if first.noise() || first.phrase.at(at + 1.0).right.is_some() {
                            let right = |r: &Rig| (r.volumes()[RIGHT], stands(r, &[RIGHT]), r.run.noise_keys(&r.phrase));
                            assert_eq!(right(&rig), right(&first), "{what}{how}: its first noise, at frame {at}");
                        } else {
                            assert_eq!(rig.volumes()[RIGHT], 0, "{what}{how}: RIGHT is open at frame {at}, before its noise");
                        }
                        heard |= first.noise();
                        rig.tick(&[60]);
                        first.tick(&[60]);
                    }
                }
            }
            assert!(cut.iter().all(|&n| n > 100) && noises > 30, "{name}: {cut:?} cuts looked at, {noises} in a noise");
        }
    }

    /// A clip can begin with a noise of RIGHT's, and its table does too. Struck again in another of its noises,
    /// the first one's keys wait for their source, as where two noises touch.
    #[test]
    fn struck_again_rights_keys_wait_for_their_source() {
        // It has two silent frames before its first noise.
        for silent in [2, 1, 0] {
            let mut file: Value = serde_json::to_value(from_a_noise(RIGHT).file).unwrap();
            let shorten = |column: &mut Value| drop(column.as_array_mut().unwrap().drain(..2 - silent));
            shorten(&mut file["frames"]["class"]);
            for list in ["left", "center", "right"] {
                file["frames"][list].as_object_mut().unwrap().values_mut().for_each(shorten);
            }
            let mut held = Rig::of(serde_json::from_value(file).unwrap());
            let source = |rig: &Rig| [panel::SG_WAVEFORM, panel::SG_SCALE, panel::SG_MOD_MG1].map(|cc| rig.live.get(CcTarget::Panel(RIGHT as u8), cc));
            let mut moved = 0;
            for frame in 0..held.phrase.frames() {
                held.tick(&[60]);
                let mut rig = held.clone();
                for tick in 0..3 {
                    let before = source(&rig);
                    let sent = rig.at(rig.now + 0.010, Hands { keys: &[60], restruck: tick == 0 });
                    let what = format!("{silent} silent frames, struck again at frame {frame}, tick {tick}");
                    assert!(!rig.noise() || source(&rig) == before, "{what}: what RIGHT's keys sound moves under them");
                    let cut = silent > 0 && tick == 0 && held.volumes()[RIGHT] > 0;
                    assert!(!cut || sent.iter().all(|s| s.0 != CcTarget::Panel(RIGHT as u8)), "{what}: {sent:?}");
                }
                assert_eq!(rig.run.noise_keys(&rig.phrase), rig.phrase.file.noises[0].keys, "{silent} silent frames, struck again at frame {frame}: no first noise");
                moved += usize::from(source(&rig) != source(&held));
            }
            assert!(moved > 50, "the source moved for {moved} strikes only");
        }
    }

    /// What the hands do as a run reads it: the keys at ticks 10 ms apart, and beside them the last
    /// press that found every key up, by its own time. It stands in for the engine and the run's loop.
    /// `hands` is (ms, key, down) in order, and the first tick comes `phase` ms in.
    fn played(rig: &mut Rig, hands: &[(f64, u8, bool)], phase: f64, ticks: u32) {
        let from = rig.now;
        let mut hands = hands.iter().peekable();
        let (mut keys, mut last_up, mut let_go) = (Vec::new(), f64::NEG_INFINITY, BTreeMap::new());
        for tick in 0..ticks {
            let at = phase + 10.0 * f64::from(tick);
            let mut rest = None;
            while let Some(&(ms, key, down)) = hands.next_if(|h| h.0 <= at) {
                if down {
                    if keys.is_empty() {
                        let own = let_go.get(&key).copied().unwrap_or(f64::NEG_INFINITY);
                        rest = Some(AfterRest { rest_s: (ms - last_up) / 1000.0, own_s: (ms - own) / 1000.0 });
                    }
                    keys.push(key);
                } else {
                    keys.retain(|&k| k != key);
                    let_go.insert(key, ms);
                    last_up = ms;
                }
            }
            rig.run.pressed_after(rest);
            rig.at(from + at / 1000.0, Hands { keys: &keys, restruck: false });
        }
    }

    #[test]
    fn the_time_between_two_keys_says_whether_a_line_goes_on() {
        let sounds: [fn() -> Rig; 2] = [|| Rig::ready("Black cat"), || Rig::of(keyed(ROUND))];
        for (new, up) in sounds.into_iter().flat_map(|new| [(new, 150.0), (new, 400.0)]) {
            for phase in (0..10).map(f64::from) {
                let mut held = new();
                played(&mut held, &[(0.0, 60, true)], phase, 60);
                for gap in [2.0, 5.0, 8.0, 12.0, 19.0, 25.0, 29.0, 31.0, 35.0, 45.0, 90.0] {
                    let what = format!("up at {up} ms for {gap} ms, the ticks {phase} ms in");
                    let mut line = new();
                    played(&mut line, &[(0.0, 60, true), (up, 60, false), (up + gap, 67, true)], phase, 60);
                    let goes_on = gap < 30.0;
                    assert_eq!((line.run.phrases, line.shown().key), (if goes_on { 1 } else { 2 }, Some(67)), "{what}");
                    assert!(!goes_on || line.run.at == held.run.at, "{what}: at {} and not at {}", line.run.at, held.run.at);
                    // The keys of a chord leave and land one by one, and any of them may be first.
                    for (first, then) in [(60, 64), (64, 60)] {
                        let mut chord = new();
                        let (lift, again) = (up + 8.0, up + 8.0 + gap);
                        let hands = [(0.0, 60, true), (3.0, 64, true), (up, 60, false), (lift, 64, false), (again, first, true), (again + 4.0, then, true)];
                        played(&mut chord, &hands, phase, 60);
                        assert_eq!(chord.run.phrases, 2, "a chord struck again on {first}, {what}");
                    }
                }
            }
        }
        // Keys on screen come without their times, and the ticks stand in for them.
        for (up, phrases) in [(1, 1), (2, 1), (3, 2)] {
            let mut rig = Rig::ready("Black cat");
            rig.ticks(40, &[60]);
            rig.ticks(up, &[]);
            rig.tick(&[64]);
            assert_eq!((rig.run.phrases, rig.shown().key), (phrases, Some(64)), "{up} ticks with no key");
        }
    }

    /// The melody of each of the app's own sentences falls to the very end of the tuning.
    #[test]
    fn with_more_of_the_melody_it_keeps_its_shape_to_the_last_fall() {
        // LEFT's tuning on every tick it sounds.
        let sung = |name: &str, pitch: f64| -> Vec<Option<f64>> {
            let mut rig = Rig::ready(name);
            rig.run.controls.pitch = pitch;
            (0..rig.phrase.frames())
                .map(|_| {
                    rig.tick(&[60]);
                    (rig.volumes()[LEFT] > 0).then_some(rig.tuned(LEFT))
                })
                .collect()
        };
        let steps = |sung: &[Option<f64>]| sung.windows(2).map(|w| w[1].zip(w[0]).map_or(0.0, |(b, a)| b - a)).collect::<Vec<f64>>();
        for (name, _) in BUILT_IN {
            let planned = steps(&sung(name, 1.0));
            for pitch in [1.25, 1.5, 2.0] {
                let more = sung(name, pitch);
                assert!(more.iter().flatten().all(|st| st.abs() < TUNE_ST + 0.02), "{name} at {pitch} is tuned past its end");
                let more = steps(&more);
                for (frame, (a, b)) in planned.iter().zip(&more).enumerate().filter(|(_, (a, _))| a.abs() > 0.08) {
                    assert!(a * b > 0.0, "{name} at {pitch}: planned to move {a:.2} st after frame {frame}, it moves {b:.2}");
                }
                let way = |steps: &[f64]| steps.iter().map(|s| s.abs()).sum::<f64>();
                assert!(way(&more) > 1.1 * way(&planned), "{name} at {pitch}: {:.1} st in all, {:.1} as planned", way(&more), way(&planned));
            }
        }
    }

    /// A clip that moves by more than the tuning reaches has bends past its ends in the file.
    #[test]
    fn the_melody_turned_up_never_moves_less() {
        let bends = [-20.0, -7.0, -5.0, -0.5, 0.5, 3.0, 9.0, 12.0];
        let mut file = keyed(KeyedSound::default());
        file.frames.left.bend.iter_mut().zip(bends).for_each(|(b, wide)| *b = Some(wide));
        let mut held = Rig::of(file);
        for bend in bends {
            let turned = [0.0, 0.5, 0.9, 1.0, 1.01, 1.1, 1.25, 1.5, 2.0].map(|pitch| {
                let mut rig = held.clone();
                rig.run.controls.pitch = pitch;
                rig.tick(&[60]);
                rig.tuned(LEFT)
            });
            assert!((turned[3] - bend.clamp(-TUNE_ST, TUNE_ST)).abs() < 0.02, "a bend of {bend} st as planned is {} st", turned[3]);
            assert!(turned.windows(2).all(|w| w[1].abs() > w[0].abs() - 0.02), "a bend of {bend} st with more and more of the melody: {turned:.2?}");
            held.tick(&[60]);
        }
    }

    /// LEFT and CENTER can stand apart in a table made elsewhere. A gesture moves both until the first comes
    /// to the end of its tuning, and more of the melody brings that one nearer to it.
    #[test]
    fn a_gesture_leaves_two_voices_the_interval_the_melody_has() {
        let mut file = keyed(KeyedSound::default());
        file.frames.left.bend.fill(Some(0.5));
        file.frames.center.bend.fill(Some(4.5));
        let mut rig = Rig::of(file);
        rig.run.controls.pitch = 1.5;
        for (asked, want) in [(0.0, [0.75, 6.75]), (1.0, [1.75, 7.75]), (3.0, [TUNE_ST - 6.0, TUNE_ST])] {
            rig.run.carry(Carried { semitones: asked, ..Default::default() });
            rig.tick(&[60]);
            let stand = [LEFT, CENTER].map(|p| rig.tuned(p));
            assert!(stand.iter().zip(want).all(|(st, want)| (st - want).abs() < 0.02), "{asked} semitones on top: {stand:.2?} for {want:.2?}");
        }
    }

    /// The notes of a tick leave ahead of its settings, and the depth of a noise is among the last.
    #[test]
    fn rights_keys_find_their_source_on_the_panel() {
        for (name, _) in BUILT_IN {
            let mut rig = Rig::ready(name);
            // Where the table goes from one noise straight to another, or has one silent frame between them.
            let touch = rig.phrase.file.frames.right.noise.windows(3).filter(|w| w[2].is_some() && if w[1].is_some() { w[1] != w[2] } else { w[0].is_some() }).count();
            // RIGHT's wave form, footage and depth at the end of each tick, and the keys it has down.
            let ticks: Vec<([u8; 3], Vec<u8>)> = (0..rig.phrase.frames())
                .map(|_| {
                    rig.tick(&[60]);
                    let source = [panel::SG_WAVEFORM, panel::SG_SCALE, panel::SG_MOD_MG1].map(|cc| rig.live.get(CcTarget::Panel(RIGHT as u8), cc));
                    (source, rig.run.noise_keys(&rig.phrase))
                })
                .collect();
            let (mut fresh, mut touching) = (0, 0);
            for i in (2..ticks.len()).filter(|&i| !ticks[i].1.is_empty()) {
                assert_eq!(ticks[i - 1].0, ticks[i].0, "{name}: what RIGHT's keys sound moves under them at frame {i}");
                if !ticks[i - 1].1.is_empty() {
                    continue;
                }
                if ticks[i - 2].1.is_empty() {
                    fresh += 1;
                    assert_eq!(ticks[i - 2].0, ticks[i].0, "{name}: RIGHT has its source less than two ticks before its keys at frame {i}");
                } else {
                    touching += 1;
                }
            }
            assert!(fresh > 2 && touching == touch, "{name}: {fresh} noises after silence and {touching} after another");
        }
    }

    #[test]
    fn it_says_itself_once_on_its_home_key() {
        let mut rig = Rig::ready("Fresh bread");
        rig.run.moved(&SAY);
        rig.tick(&[]);
        let home = rig.phrase.home_key();
        assert_eq!((rig.run.own_key(), rig.shown().key), (Some(home), Some(home)));
        rig.until(&[], |r| r.volumes()[LEFT] > 0);
        rig.ticks(rig.phrase.frames() as u32, &[]);
        assert_eq!((rig.run.own_key(), rig.volumes(), rig.noise(), rig.shown().phrases), (None, SHUT, false, 1));
        rig.ticks(100, &[]);
        assert_eq!(rig.shown().phrases, 1);
    }

    #[test]
    fn the_players_key_comes_before_the_runs_own() {
        let mut rig = Rig::ready("Black cat");
        rig.run.moved(&SAY);
        rig.ticks(50, &[]);
        rig.tick(&[70]);
        assert_eq!((rig.run.own_key(), rig.run.at, rig.shown().key, rig.shown().phrases), (None, 0.0, Some(70), 2));
        rig.ticks(50, &[70]);
        rig.run.moved(&SAY);
        rig.tick(&[70]);
        assert_eq!((rig.run.own_key(), rig.run.at, rig.shown().key, rig.shown().phrases), (None, 0.0, Some(70), 3));
        // Its own key can be the player's too.
        let home = rig.phrase.home_key();
        rig.ticks(3, &[]);
        rig.run.moved(&SAY);
        rig.ticks(50, &[]);
        rig.tick(&[home]);
        assert_eq!((rig.run.own_key(), rig.run.at, rig.shown().phrases), (None, 0.0, 5));
    }

    #[test]
    fn a_tick_counts_for_the_place_nearest_to_it() {
        // A run's wakes wander by a few ms about the MIDI worker's ticks.
        let mut rig = Rig::ready("Black cat");
        let start = rig.now + 0.010;
        for i in 0..100u32 {
            let off = [0.004, -0.004, 0.0, -0.002, 0.003][i as usize % 5];
            rig.at(start + f64::from(i) * 0.010 + off, Hands { keys: &[60], restruck: false });
            // The first tick is the one the others are counted from.
            assert_eq!(rig.run.at, f64::from(i) - if i > 0 && off < -0.001 { 1.0 } else { 0.0 }, "tick {i}");
        }
    }

    #[test]
    fn a_late_tick_lands_on_the_clock_and_is_counted() {
        let mut rig = Rig::ready("Black cat");
        rig.ticks(21, &[60]);
        assert_eq!((rig.run.at, rig.shown().late_ticks, rig.shown().frames_passed_over), (20.0, 0, 0));
        rig.at(rig.now + 0.040, Hands { keys: &[60], restruck: false });
        assert_eq!((rig.run.at, rig.shown().late_ticks, rig.shown().frames_passed_over), (24.0, 1, 3));
        rig.tick(&[60]);
        assert_eq!((rig.run.at, rig.shown().late_ticks), (25.0, 1));
    }

    #[test]
    fn the_time_a_step_was_due_is_the_plans() {
        let mut rig = Rig::ready("Black cat");
        rig.tick(&[60]);
        let began = rig.now;
        // Four ms early, then three frames late: each step has the time of its place.
        for (at, place) in [(0.006, 1.0), (0.020, 2.0), (0.053, 5.0)] {
            rig.at(began + at, Hands { keys: &[60], restruck: false });
            let due = rig.run.due_s(began + at) - began;
            assert!((due - place * FRAME_S).abs() < 1e-9 && rig.run.at == place, "{at}: due at {due}, at frame {}", rig.run.at);
        }
    }

    #[test]
    fn speed_moves_the_place_from_where_it_stands() {
        let mut rig = Rig::ready("Black cat");
        rig.ticks(11, &[60]);
        rig.run.controls.speed = 0.5;
        rig.ticks(20, &[60]);
        assert_eq!(rig.run.at, 20.0);
        rig.run.controls.speed = 2.0;
        rig.ticks(20, &[60]);
        assert_eq!(rig.run.at, 60.0);
    }

    #[test]
    fn the_caller_has_the_last_word_on_a_volume() {
        let mut rig = Rig::ready("Black cat");
        let (mut most, mut open) = ([0; 3], [0; 3]);
        for i in 0..rig.phrase.frames() {
            let sent = rig.run.step(&rig.phrase, i as f64 * 0.010, Hands { keys: &[60], restruck: false }, &rig.live, |p, volume| {
                volume.min([50, 20, 10][p])
            });
            for (target, cc, value) in sent {
                rig.live.set(target, cc, value);
            }
            let planned = rig.phrase.at(rig.run.at).volume;
            for p in 0..3 {
                most[p] = most[p].max(rig.volumes()[p]);
                open[p] = open[p].max(planned[p] as u8);
            }
        }
        assert!(open[LEFT] > 50 && open[CENTER] > 20 && open[RIGHT] > 10, "the phrase never reaches the limits: {open:?}");
        assert_eq!(most, [50, 20, 10]);
    }

    #[test]
    fn hushed_it_stays_silent_under_a_key_and_when_asked() {
        let mut rig = Rig::ready("Black cat");
        rig.ticks(40, &[60]);
        assert_ne!(rig.volumes(), SHUT);
        rig.run.hush();
        rig.run.moved(&SAY);
        rig.tick(&[60]);
        assert_eq!((rig.volumes(), rig.run.keys(), rig.shown().waits_for_the_lift), (SHUT, &[][..], true));
        for keys in [&[60][..], &[], &[62, 65]] {
            rig.ticks(20, keys);
            assert!(rig.volumes() == SHUT && !rig.shown().playing && rig.run.noise_keys(&rig.phrase).is_empty());
            // Another sentence laid while it waits is silent too.
            rig.run.recast(SAY);
        }
    }

    #[test]
    fn a_knob_turned_while_it_waits_is_put_right_at_the_press() {
        let mut rig = Rig::ready("Black cat");
        let planned = rig.left(panel::RESO_1);
        rig.live.set(CcTarget::Panel(LEFT as u8), panel::RESO_1, planned / 2);
        rig.ticks(5, &[]);
        assert_eq!(rig.left(panel::RESO_1), planned / 2, "it took the knob from the hand with nothing sounding");
        rig.tick(&[60]);
        // Moved in the app. One that the engine says came in from the synth stays turned (`turned`).
        assert_eq!((rig.left(panel::RESO_1), rig.shown().turned.len()), (planned, 0));
    }

    #[test]
    fn a_move_leaves_the_other_controls_where_they_are() {
        let mut run = PhraseRun::default();
        run.moved(&PhraseMove { speed: Some(0.5), breath_db: Some(-3.0), ..Default::default() });
        run.moved(&PhraseMove { speed: Some(0.75), pitch: Some(0.0), ..Default::default() });
        assert_eq!(run.controls, PhraseControls { pitch: 0.0, speed: 0.75, breath_db: -3.0, ..Default::default() });
        run.moved(&PhraseMove { character: Some(PhraseCharacter::Low), ..Default::default() });
        run.moved(&PhraseMove { amount: Some(0.8), ..Default::default() });
        assert_eq!((run.controls.character, run.controls.amount, run.controls.speed), (Some(PhraseCharacter::Low), 0.8, 0.75));
        // Two moves in one tick come to the same as one after the other, and neither loses the call.
        let both = PhraseMove { speed: Some(0.5), say: true, ..Default::default() }.then(&PhraseMove { speed: Some(0.75), tract: Some(0.9), ..Default::default() });
        assert_eq!(both, PhraseMove { speed: Some(0.75), tract: Some(0.9), say: true, ..Default::default() });
        assert_eq!(PhraseMove { tract: Some(2.0), ..Default::default() }.check().unwrap_err(), "tract 2 is outside 0.8 to 1.25");
    }

    #[test]
    fn it_writes_only_the_controls_it_names() {
        let named: Vec<(CcTarget, u8)> = Phrase::fields().collect();
        let mut written = Vec::new();
        for (name, _) in BUILT_IN {
            for (key, tract, breath_db) in [(NOTE_MIN, PhraseControls::TRACT[0], PhraseControls::BREATH_DB[0]), (NOTE_MAX, PhraseControls::TRACT[1], PhraseControls::BREATH_DB[1])] {
                let mut rig = Rig::ready(name);
                rig.run.controls = PhraseControls { pitch: 2.0, speed: 1.3, tract, breath_db, ..Default::default() };
                for _ in 0..rig.phrase.frames() {
                    let sent = rig.tick(&[key]);
                    assert!(sent.len() <= named.len());
                    written.extend(sent.into_iter().map(|(target, cc, value)| {
                        assert!(value <= 127);
                        (target, cc)
                    }));
                }
            }
        }
        written.sort_unstable_by_key(|&(target, cc)| place(target, cc));
        written.dedup();
        assert!(written.iter().all(|w| named.contains(w)), "{written:?}");
        assert!(written.len() > 15, "only {} controls moved", written.len());
    }

    #[test]
    fn another_phrase_stands_ready_as_at_a_start() {
        let mut rig = Rig::ready("Black cat");
        rig.ticks(60, &[60]);
        rig.run.recast(PhraseMove::default());
        rig.phrase = built_in("Wash the cup").unwrap().unwrap();
        let first = rig.tick(&[60]);
        assert_eq!((rig.volumes(), rig.noise(), rig.shown().playing, rig.shown().phrases), (SHUT, false, false, 1));
        assert!(mixer::CH_VOLUME.iter().all(|&cc| first.contains(&(CcTarget::Mixer, cc, 0))));
        rig.ticks(SETTLE_TICKS, &[60]);
        assert_eq!((rig.shown().playing, rig.run.at, rig.shown().phrases), (true, 0.0, 2));
    }

    #[test]
    fn breath_moves_a_noise_by_its_db_and_keeps_it_in_range() {
        let laws = &built_in("Black cat").unwrap().unwrap().file.laws;
        let db = |volume: f64| along(laws.mixer_rise(), 0, volume);
        for db_up in [-6.0, -3.0, 3.0, 6.0] {
            let moved = db(laws.lifted(50.0, db_up)) - db(50.0);
            assert!((moved - db_up).abs() < 0.4, "asked for {db_up} dB, moved {moved}");
        }
        assert_eq!((laws.lifted(50.0, 0.0), laws.lifted(88.0, 12.0), laws.lifted(5.0, -12.0)), (50.0, 90.0, 4.0));
    }

    #[test]
    fn the_controls_say_what_is_out_of_range() {
        assert_eq!(PhraseControls::default().check(), Ok(()));
        let wrong = PhraseControls { pitch: -0.1, speed: f64::NAN, tract: 1.3, amount: 1.5, ..Default::default() };
        assert_eq!(wrong.check().unwrap_err(), "pitch -0.1 is outside 0 to 2; speed NaN is outside 0.25 to 2; tract 1.3 is outside 0.8 to 1.25; amount 1.5 is outside 0 to 1");
    }

    /// The first built-in file with one thing changed, as a refusal.
    fn refused(change: impl FnOnce(&mut Value)) -> String {
        let mut file: Value = serde_json::from_str(BUILT_IN[0].1).unwrap();
        change(&mut file);
        Phrase::from_json("Test", &file.to_string()).expect_err("the changed file was taken")
    }

    #[test]
    fn a_bad_file_is_refused_with_what_is_wrong() {
        let frames = built_in(BUILT_IN[0].0).unwrap().unwrap().frames();
        let says = |change: fn(&mut Value), what: &str| {
            let why = refused(change);
            assert!(why.contains(what), "{why:?} does not say {what:?}");
        };
        says(|f| f["format"] = json!("wav"), "format \"wav\" is not \"ps3300-phrase\"");
        says(|f| (f["version"], f["new"]) = (json!(2), json!(1)), "version 2 is newer than this app reads (1). Update the app");
        says(|f| f["version"] = json!(0), "version 0 is no phrase version");
        says(|f| f["new"] = json!(1), "unknown field `new`");
        says(|f| f["key"] = json!(47), "key 47 is not on the keyboard (48 to 96)");
        says(|f| f["patch"]["panel_2"]["peak"] = Value::Null, "the patch leaves panel_2.peak to the player's sound");
        says(|f| f["patch"]["panel_1"]["temperament_cents"] = json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), "TEMPERAMENT, which belongs to the instrument");
        says(|f| f["laws"]["resonators"][1][2] = json!([1.8, -2.0, 0.0]), "panel 2 resonator 3 does not rise");
        says(|f| f["laws"]["low_pass"][0][1]["key"] = json!(48), "laws.low_pass: panel 1 needs two keys or more in order");
        says(|f| f["laws"]["low_pass_knob"] = json!([0.8, 0.2]), "laws.low_pass_knob 0.8 to 0.2");
        says(|f| f["laws"]["mixer_db"] = json!([[0.0, -70.0], [100.0, -1.0]]), "laws.mixer_db does not rise to 0 dB");
        says(|f| f["laws"]["noise_volume"] = json!([4.0, 200.0]), "laws.noise_volume 4 to 200");
        says(|f| f["noises"][0]["keys"] = json!([]), "noises[0] needs 1 to 12 keys");
        says(|f| f["frames"]["left"]["volume"].as_array_mut().unwrap().truncate(9), &format!("the lists differ in length: class has {frames}, left.volume has 9"));
        says(|f| f["frames"]["left"]["volume"][0] = json!(90), "frame 0: LEFT is open with no voice");
        says(|f| f["frames"]["center"]["volume"][0] = json!(90), "frame 0: CENTER is open in mode 0");
        says(|f| f["frames"]["center"]["mode"][0] = json!(1), "frame 0: CENTER's voice lacks its bands, corner or bend");
        says(|f| f["frames"]["center"]["mode"][0] = json!(2), "frame 0: CENTER's noise lacks its bands");
        says(|f| f["frames"]["right"]["noise"][3] = json!(9), "frame 3: right.noise names no noise of this file");
        says(|f| f["frames"]["right"]["volume"][5] = json!(130), "frame 5: a volume is over 127");
        says(|f| f["frames"]["left"]["bend"][0] = json!(0.5), "frame 0: LEFT's bands, corner and bend are not all there or all null");
        says(|f| f["frames"]["class"][1] = json!(3), "frame 1: class is not 0, 1 or 2");
    }

    #[test]
    fn a_silent_or_endless_table_is_refused() {
        let stretch = |file: &mut Value, n: usize| {
            for list in ["left", "center", "right"] {
                for column in file["frames"][list].as_object_mut().unwrap().values_mut() {
                    let first = column[0].clone();
                    *column = Value::Array(vec![first; n]);
                }
            }
            file["frames"]["class"] = json!(vec![0; n]);
        };
        assert!(refused(|f| stretch(f, 20)).contains("nothing sounds in it"));
        assert!(refused(|f| stretch(f, 1)).contains("1 frames: a phrase has 2 to 3000"));
        assert!(refused(|f| stretch(f, 3001)).contains("3001 frames"));
    }

    #[test]
    fn the_apps_own_phrases_load_and_say_what_they_say() {
        for row in listed(None) {
            let phrase = find(&row.name, None).unwrap();
            assert!(row.built_in && !phrase.says().is_empty() && row.says == Ok(phrase.says().to_owned()), "{row:?}");
        }
        assert_eq!(listed(None).len(), BUILT_IN.len());
        assert_eq!(find("Nobody", None).unwrap_err(), "no phrase named \"Nobody\". There are: Black cat, Fresh bread, Row your boat, Wash the cup");
    }

    /// A short sound to play from a key. CENTER's volume is 20 and the frame's number.
    fn keyed(keyed: KeyedSound) -> PhraseFile {
        const N: usize = 30;
        let (patch, laws) = measured();
        PhraseFile {
            format: PHRASE_FORMAT.into(),
            version: PHRASE_VERSION,
            says: String::new(),
            made_by: String::new(),
            patch,
            key: 60,
            laws,
            noises: vec![PhraseNoise { waveform: SgWaveform::Triangle, scale: OctaveFootage::Ft4, depth: 0, keys: vec![72] }],
            frames: PhraseFrames {
                class: vec![1; N],
                left: VoiceFrames { volume: vec![40; N], bend: vec![Some(0.0); N], bands: vec![Some([64; 3]); N], corner_hz: vec![Some(900.0); N] },
                center: CenterFrames {
                    volume: (20..20 + N as u8).collect(),
                    mode: vec![1; N],
                    bend: vec![Some(0.0); N],
                    bands: vec![Some([64; 3]); N],
                    corner_hz: vec![Some(900.0); N],
                },
                right: NoiseFrames { volume: vec![50; N], noise: vec![Some(0); N], shaped: vec![false; N], bands: vec![None; N] },
            },
            keyed,
        }
    }

    const ROUND: KeyedSound =
        KeyedSound { hold: Some(Hold { from: 10, to: 20, release_from: 24 }), rings: false, center_interval: 0, partials: false, right_is_noise: false, settles_at: 0 };
    const RINGS: KeyedSound = KeyedSound { hold: None, rings: true, ..ROUND };

    impl Rig {
        /// A `keyed` file standing ready.
        fn of(file: PhraseFile) -> Self {
            let phrase = Phrase::new("made", file).unwrap();
            let live = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(phrase.patch()).to_hardware(Default::default());
            let mut rig = Self { phrase, run: PhraseRun::default(), live, now: 0.0 };
            rig.ticks(SETTLE_TICKS, &[]);
            rig
        }

        /// The frames a `keyed` file stands at over `n` ticks, none where it is shut.
        fn places(&mut self, n: usize, keys: &[u8]) -> Vec<Option<usize>> {
            (0..n)
                .map(|_| {
                    self.tick(keys);
                    usize::from(self.volumes()[CENTER]).checked_sub(20)
                })
                .collect()
        }
    }

    fn frames(of: std::ops::Range<usize>) -> Vec<Option<usize>> {
        of.map(Some).collect()
    }

    #[test]
    fn a_held_key_goes_round_and_the_lift_goes_on_to_the_release() {
        let mut rig = Rig::of(keyed(ROUND));
        assert_eq!(rig.places(50, &[60]), [frames(0..20), frames(10..20), frames(10..20), frames(10..20)].concat());
        assert_eq!(rig.places(6, &[]), frames(24..30));
        assert_eq!(rig.run.keys(), [60], "CENTER and RIGHT sound to the end of the table");
        assert_eq!((rig.places(1, &[]), rig.volumes(), rig.run.keys().len()), (vec![None], SHUT, 0));
        // Let go before it gets there, it goes to the release as well.
        assert_eq!(rig.places(5, &[60]), frames(0..5));
        assert_eq!(rig.places(7, &[]), [frames(24..30), vec![None]].concat());
    }

    #[test]
    fn a_key_let_go_before_the_strike_has_settled_waits_for_it() {
        let struck = |settles_at| KeyedSound { settles_at, ..ROUND };
        for held in [1, 4, 6] {
            let mut rig = Rig::of(keyed(struck(6)));
            assert_eq!(rig.places(held, &[60]), frames(0..held));
            assert_eq!(rig.places(13 - held, &[]), [frames(held..6), frames(24..30), vec![None]].concat(), "held for {held}");
            assert_eq!((rig.volumes(), rig.run.keys().len()), (SHUT, 0));
        }
        // Another key while it waits goes on with the strike at once, as in any line, or strikes it again.
        for (up, from) in [(2, 4), (3, 0)] {
            let mut rig = Rig::of(keyed(struck(6)));
            rig.places(2, &[60]);
            rig.places(up, &[]);
            assert_eq!(rig.places(20 - from, &[64]), frames(from..20), "{up} ticks with no key");
            assert_eq!(rig.places(1, &[64]), frames(10..11));
        }
        // Past the start of the hold it would go round for ever with no key down.
        for bad in [struck(11), KeyedSound { settles_at: 1, ..RINGS }] {
            assert!(Phrase::new("bad", keyed(bad)).unwrap_err().contains("would never end"));
        }
    }

    #[test]
    fn said_by_itself_a_sound_goes_through_its_hold_once() {
        let mut rig = Rig::of(keyed(ROUND));
        rig.run.moved(&SAY);
        assert_eq!(rig.places(27, &[]), [frames(0..20), frames(24..30), vec![None]].concat());
        assert_eq!(rig.run.own_key(), None);
    }

    #[test]
    fn a_sound_that_rings_plays_to_its_end_and_a_sentence_stops_at_the_lift() {
        let mut rig = Rig::of(keyed(RINGS));
        assert_eq!(rig.places(3, &[60]), frames(0..3));
        assert_eq!(rig.places(28, &[]), [frames(3..30), vec![None]].concat());
        assert_eq!(rig.volumes(), SHUT);
        let mut rig = Rig::of(keyed(KeyedSound::default()));
        assert_eq!(rig.places(3, &[60]), frames(0..3));
        assert_eq!((rig.places(1, &[]), rig.volumes()), (vec![None], SHUT));
    }

    #[test]
    fn a_press_over_a_ringing_sound_starts_it_again() {
        let mut rig = Rig::of(keyed(RINGS));
        rig.places(8, &[60]);
        rig.places(4, &[]);
        assert_eq!(rig.places(2, &[64]), frames(0..2));
        assert_eq!(rig.run.keys(), [64]);
        // Every press strikes it, over a key still down too. A held sound only moves its pitch.
        assert_eq!(rig.places(2, &[64, 67]), frames(0..2));
        let mut rig = Rig::of(keyed(ROUND));
        rig.places(8, &[64]);
        assert_eq!(rig.places(2, &[64, 67]), frames(8..10));
    }

    /// Turned up by a straight line to its envelope's -40 dB, LEFT rang on at 0.63 to 0.71 of a glass's
    /// speed on the synth (2026-12-30): the envelope had not fallen yet.
    #[test]
    fn after_the_lift_left_has_the_volumes_of_its_table() {
        let mut file = keyed(RINGS);
        file.patch.panel_mut(LEFT).em_release = Some(0.7);
        file.frames.left.volume = (0..30).map(|i| 60 - i).collect();
        let table = file.frames.left.volume.clone();
        let mut rig = Rig::of(file);
        let mut played = |ticks: usize, keys: &[u8]| -> Vec<u8> {
            let volumes = (0..ticks).map(|_| {
                rig.tick(keys);
                rig.volumes()[LEFT]
            });
            volumes.collect()
        };
        assert_eq!([played(3, &[60]), played(27, &[])].concat(), table);
    }

    /// Played slower a table takes longer, and LEFT's envelope is not to be over first. The release in a
    /// sound kept before 2026-12-30 was sized for speed 1. Here it falls in a straight line to its -40 dB,
    /// further than it did on the synth. A sentence has the release of its patch.
    #[test]
    fn at_any_speed_lefts_envelope_stands_still_under_the_table() {
        for (keyed_as, in_the_file) in [(RINGS, 0.7), (RINGS, 1.0), (ROUND, 0.7), (KeyedSound::default(), 0.7)] {
            let mut file = keyed(keyed_as.clone());
            file.patch.panel_mut(LEFT).em_release = Some(in_the_file);
            for speed in [0.25, 0.5, 1.0, 2.0] {
                let mut rig = Rig::of(file.clone());
                rig.run.controls.speed = speed;
                rig.ticks(3, &[60]);
                rig.tick(&[]);
                let mut fallen = 0.0;
                while rig.volumes()[LEFT] > 0 {
                    fallen += 40.0 * 10.0 / crate::curves::EM_RELEASE.forward(f64::from(rig.left_release()) / 127.0).value;
                    rig.tick(&[]);
                }
                assert!(fallen < 4.0, "{keyed_as:?} with {in_the_file} in its file, speed {speed}: the envelope is {fallen:.1} dB down where the table ends");
            }
            if keyed_as == KeyedSound::default() {
                assert_eq!(Rig::of(file).left_release(), unit_to_cc(in_the_file));
            }
        }
    }

    /// A sound that rings, with two shut frames before it opens and LEFT's EM RELEASE at 0.7.
    fn ringing() -> PhraseFile {
        let mut file = keyed(RINGS);
        file.frames.left.volume[..2].fill(0);
        file.patch.panel_mut(LEFT).em_release = Some(0.7);
        file
    }

    impl Rig {
        fn left_release(&self) -> u8 {
            self.left(panel::EM_RELEASE)
        }

        /// How far a note already let go on LEFT falls over ticks of these `keys` until LEFT opens, dB: at the
        /// release the synth has on each tick, by the measured law. A release under way follows the knob
        /// ([`CLOSED_S`]).
        fn falls_until_left_opens(&mut self, keys: &[u8]) -> f64 {
            let mut fallen = 0.0;
            for _ in 0..10 {
                self.tick(keys);
                if self.volumes()[LEFT] > 0 {
                    return fallen;
                }
                fallen += 40.0 * 10.0 / crate::curves::EM_RELEASE.forward(f64::from(self.left_release()) / 127.0).value;
            }
            panic!("LEFT never opened");
        }
    }

    /// LEFT has an envelope for each key, so the key before is still there when a strike opens its volume.
    #[test]
    fn the_note_before_is_closed_before_a_strike_opens_left() {
        let mut rig = Rig::of(ringing());
        let own = rig.left_release();
        rig.places(10, &[60]);
        rig.places(20, &[]);
        assert_eq!(rig.left_release(), own, "the lift itself cut the ring");
        let fallen = rig.falls_until_left_opens(&[64]);
        assert!(fallen > 30.0, "the key before is {fallen} dB further down when LEFT opens for the next");
        assert_eq!(rig.left_release(), own, "the new note would not ring");
        // Let go before that is over, the new note has its ring back on the same tick.
        rig.places(20, &[]);
        rig.tick(&[67]);
        assert!(rig.left_release() < own);
        rig.tick(&[]);
        assert_eq!(rig.left_release(), own);
        // The first of two keys held together goes up: its note is closed too.
        rig.places(60, &[]);
        rig.places(20, &[60, 64]);
        rig.tick(&[64]);
        assert!(rig.left_release() < own, "the key let go rings on under the one held");
        rig.places(2, &[64]);
        assert_eq!(rig.left_release(), own);
        // A sentence's notes close by themselves, so nothing is sent for them.
        let mut rig = Rig::ready("Black cat");
        rig.ticks(20, &[60]);
        rig.ticks(1, &[]);
        assert!(rig.tick(&[64]).iter().all(|s| s.1 != panel::EM_RELEASE));
    }

    /// A note left on its slow release sounds for seconds more, and the next strike opens the volume over it.
    #[test]
    fn where_a_table_ends_its_note_on_left_is_closed() {
        let closed = |rig: &mut Rig, own: u8, keys: &[u8]| {
            assert_eq!((rig.volumes(), rig.left_release()), (SHUT, SHORT_RELEASE), "it rings on under the shut volume");
            rig.ticks(CLOSING_TICKS, keys);
            assert_eq!(rig.left_release(), own, "a key tapped now would not ring");
            rig.now += CLOSED_S;
            assert!(!rig.run.left_rings(rig.now));
        };
        let mut rig = Rig::of(ringing());
        let own = rig.left_release();
        rig.places(10, &[60]);
        rig.places(20, &[]);
        assert!(rig.left_release() == own && rig.run.left_rings(rig.now + 0.4), "it is cut before its end");
        rig.tick(&[]);
        closed(&mut rig, own, &[]);
        // Held past its end, the key closes when it goes up.
        rig.places(40, &[64]);
        assert_eq!((rig.volumes(), rig.left_release()), (SHUT, own));
        rig.tick(&[]);
        closed(&mut rig, own, &[]);
        // Another sound is chosen while it rings.
        rig.places(10, &[60]);
        rig.places(5, &[]);
        rig.run.recast(PhraseMove::default());
        rig.tick(&[]);
        closed(&mut rig, own, &[]);
    }

    /// Hushed, a sound's run gives the player's own patch back once LEFT has closed. The short release does
    /// that to a note let go before it as well as to one let go after.
    #[test]
    fn hushed_it_closes_left_and_says_when_it_has() {
        let rings_for = |rig: &mut Rig| {
            let from = rig.now;
            for _ in 0..300 {
                if !rig.run.left_rings(rig.now) {
                    return rig.now - from;
                }
                rig.tick(&[]);
            }
            panic!("it rings for ever");
        };
        let soon = |rig: &mut Rig| {
            assert_eq!((rig.volumes(), rig.left_release()), (SHUT, SHORT_RELEASE), "nothing closes the note");
            let left = rings_for(rig);
            assert!((left - CLOSED_S).abs() < 0.015, "{left} s");
        };
        let mut rig = Rig::of(ringing());
        rig.places(10, &[60]);
        rig.places(3, &[]);
        assert!(rig.run.left_rings(rig.now + 0.5), "its own release is over already");
        rig.run.hush();
        rig.tick(&[]);
        soon(&mut rig);
        // Let go once it is hushed.
        let mut rig = Rig::of(ringing());
        rig.places(10, &[60]);
        rig.run.hush();
        rig.places(5, &[60]);
        assert!(!rig.run.left_rings(rig.now));
        rig.tick(&[]);
        soon(&mut rig);
        // Played by itself, the run lets go of LEFT's key when it is hushed.
        let mut rig = Rig::of(ringing());
        rig.run.moved(&SAY);
        rig.places(10, &[]);
        rig.run.hush();
        rig.tick(&[]);
        soon(&mut rig);
    }

    /// Let go anywhere in the attack or the hold, it sounds no louder than it would held on.
    #[test]
    fn letting_go_never_makes_it_louder() {
        let mut file = keyed(ROUND);
        // Up over 10 frames, level with a dip in it, and down over the last 6.
        let course: Vec<u8> = (0..30).map(|i| if i < 10 { 10 + 5 * i } else if i == 15 { 30 } else if i < 24 { 60 } else { 60 - 10 * (i - 24) }).collect();
        for volume in [&mut file.frames.left.volume, &mut file.frames.center.volume, &mut file.frames.right.volume] {
            volume.clone_from(&course);
        }
        let laws = file.laws.clone();
        let loud = |v: [u8; 3]| 10.0 * v.iter().map(|v| 10f64.powf(laws.volume_db(f64::from(*v)) / 10.0)).sum::<f64>().log10();
        for held in 1..=20 {
            let mut on = Rig::of(file.clone());
            on.places(held + 1, &[60]);
            let mut rig = Rig::of(file.clone());
            rig.places(held, &[60]);
            rig.tick(&[]);
            let (on, off) = (loud(on.volumes()), loud(rig.volumes()));
            assert!(off < on + 2.5, "let go after {held} ticks it sounds at {off} dB, and held on at {on} dB");
            rig.places(7, &[]);
            assert_eq!(rig.volumes(), SHUT, "let go after {held} ticks it goes on");
        }
    }

    #[test]
    fn a_struck_things_partials_all_move_with_the_key() {
        let struck = KeyedSound { center_interval: 7, partials: true, ..RINGS };
        let mut rig = Rig::of(keyed(struck));
        let keys = |rig: &Rig| (rig.run.center_keys(&rig.phrase).collect::<Vec<_>>(), rig.run.noise_keys(&rig.phrase));
        rig.tick(&[60]);
        assert_eq!(keys(&rig), (vec![67], vec![72]));
        let at_home = rig.left(panel::DLPF_CUTOFF);
        rig.tick(&[]);
        rig.tick(&[72]);
        assert_eq!(keys(&rig), (vec![79], vec![84]));
        let (corner, at) = (rig.phrase.file.laws.corner_hz(LEFT, f64::from(rig.left(panel::DLPF_CUTOFF)) / 127.0, 72), at_home);
        assert!((corner / 1800.0 - 1.0).abs() < 0.03, "{corner} Hz an octave up, from {at}");
        // Off the top of the keyboard a partial plays the top key tuned up, and is left out where its
        // tuning cannot reach: CENTER's is 3 semitones off and RIGHT's 8.
        rig.tick(&[]);
        rig.tick(&[92]);
        assert_eq!(keys(&rig), (vec![96], vec![]));
        assert_eq!(rig.run.moved, [-3, 0]);
        // A sentence's noises and corners stay where they were planned.
        let mut rig = Rig::of(keyed(RINGS));
        rig.tick(&[72]);
        assert_eq!(keys(&rig), (vec![72], vec![72]));
        let corner = rig.phrase.file.laws.corner_hz(LEFT, f64::from(rig.left(panel::DLPF_CUTOFF)) / 127.0, 72);
        assert!((corner / 900.0 - 1.0).abs() < 0.03, "{corner} Hz");
    }

    /// A glass as the first fits kept it: CENTER 5.74 semitones off its key and RIGHT 7.22.
    fn off_its_keys() -> PhraseFile {
        let mut file = keyed(KeyedSound { center_interval: 10, partials: true, ..RINGS });
        file.noises[0].keys = vec![79];
        file.frames.left.bend.fill(Some(1.17));
        file.frames.center.bend.fill(Some(5.74));
        let right = file.patch.panel_mut(RIGHT);
        (right.coarse_semitones, right.fine_cents, right.cutoff) = (Some(7.0), Some(22.0), Some(0.276));
        file
    }

    /// Tuned 6 semitones up, CENTER stood 8 to 13 cents flat on the synth at noon and 15 to 27 in the
    /// afternoon. Near the middle of COARSE it had hardly moved (2026-12-30).
    #[test]
    fn a_tone_plays_on_the_key_nearest_to_it() {
        let stand = |rig: &Rig, cc: u8| [LEFT, CENTER, RIGHT].map(|p| rig.live.get(CcTarget::Panel(p as u8), cc));
        for key in NOTE_MIN..=NOTE_MAX {
            let mut rig = Rig::of(off_its_keys());
            let [ready, corners] = [panel::SG_COARSE, panel::DLPF_CUTOFF].map(|cc| stand(&rig, cc));
            rig.ticks(3, &[key]);
            let struck = stand(&rig, panel::SG_COARSE);
            assert!(key != rig.phrase.home_key() || stand(&rig, panel::DLPF_CUTOFF) == corners, "the low-pass moved from {corners:?}");
            let on = [rig.run.center_keys(&rig.phrase).next(), rig.run.noise_keys(&rig.phrase).first().copied()];
            for (i, (p, over)) in [(CENTER, 15.74), (RIGHT, 26.22)].into_iter().enumerate() {
                let tone = f64::from(key) + over;
                let nearest = tone.round().min(NOTE_MAX.into());
                let Some(k) = on[i] else {
                    assert!(tone - nearest > TUNE_ST, "key {key}: panel {p} is silent and its tone is {:.2} from a key", tone - nearest);
                    continue;
                };
                assert_eq!(f64::from(k), nearest, "key {key}: panel {p} plays its tone from {:.2} semitones off", tone - f64::from(k));
                let sounds = f64::from(k) + rig.tuned(p);
                assert!((sounds - tone).abs() < 0.02, "key {key}: panel {p} sounds {sounds:.2} for {tone:.2}");
                // Moved under the strike, COARSE lags behind for the first half second of it.
                assert!(tone > 96.5 || struck[p] == ready[p], "key {key}: panel {p}'s COARSE went from {} to {} at the strike", ready[p], struck[p]);
            }
            // Past the end of the keyboard it has to move, once.
            rig.ticks(40, &[]);
            assert!(!rig.run.playing());
            assert_eq!(stand(&rig, panel::SG_COARSE), struck, "key {key}: COARSE moved after the strike");
        }
    }

    /// No key gives a tone room for 16 semitones, and LEFT cannot follow them either. So the other two go no
    /// further from the middle of COARSE than LEFT's own way asks for.
    #[test]
    fn a_movement_too_wide_takes_a_kept_sound_as_far_as_left_goes() {
        for (reach, asked, end) in [([0.0, 16.0], 16.0, TUNE_ST - 1.17), ([-16.0, 0.0], -16.0, -TUNE_ST - 1.17), ([-16.0, 16.0], 16.0, TUNE_ST - 1.22)] {
            let mut rig = Rig::of(off_its_keys());
            rig.run.leave_room(reach);
            rig.ticks(2, &[60]);
            let stand = |rig: &Rig| {
                let keys = [60, rig.run.center_keys(&rig.phrase).next().unwrap(), rig.run.noise_keys(&rig.phrase)[0]];
                [LEFT, CENTER, RIGHT].map(|p| f64::from(keys[p]) + rig.tuned(p))
            };
            let from = stand(&rig);
            let far = [LEFT, CENTER, RIGHT].map(|p| rig.tuned(p));
            assert!(far.iter().all(|st| st.abs() < 2.0), "{reach:?}: the panels are tuned {far:.2?} semitones from their keys before it moves");
            for step in 1..=16 {
                let by = asked * f64::from(step) / 16.0;
                rig.run.carry(Carried { semitones: by, ..Default::default() });
                rig.tick(&[60]);
                let (now, want) = (stand(&rig), if by.abs() < end.abs() { by } else { end });
                let went = [LEFT, CENTER, RIGHT].map(|p| now[p] - from[p]);
                assert!(went.iter().all(|st| (st - want).abs() < 0.03), "{reach:?}, asked for {by}: the panels moved {went:.2?} semitones for {want:.2}");
            }
        }
    }

    /// A synth each of whose keys is off by an amount of its own, cents, as one read on 2026-12-30.
    const OFF: UnitTuning = UnitTuning {
        sounds: [
            [-5.3, 1.8, -0.3, -2.2, -1.1, -1.6, -2.0, -1.4, -5.9, -9.0, -2.8, -7.6],
            [0.6, 5.2, 0.7, -1.0, -1.2, 0.9, 0.3, -0.5, -2.9, -1.8, 3.6, 1.2],
            [-7.8, -2.4, -14.6, -4.7, -8.8, -8.3, -9.2, -6.2, -1.1, -7.8, -7.5, -1.5],
        ],
        meant: Meant { scale: [0.0; 12], apart: [[0.0; 12]; 3] },
    };
    /// Half a step of FINE and a hair, semitones: as near to a pitch as the two knobs come.
    const AS_NEAR: f64 = 0.0095;

    impl Rig {
        /// Such a synth and a calibration of it, standing ready.
        fn calibrated(file: PhraseFile, unit: UnitTuning) -> Self {
            let mut rig = Self::of(file);
            rig.run.tune_to(PhraseTuning { keys: Some(unit), ..Default::default() });
            rig.tick(&[]);
            rig
        }

        /// The key each panel plays a tone on.
        fn tones_on(&self) -> [Option<u8>; 3] {
            let right = self.run.noise_keys(&self.phrase).first().copied().filter(|_| self.phrase.file.keyed.right_is_a_tone());
            [self.shown().key, self.run.center_keys(&self.phrase).next_back(), right]
        }

        /// The pitches those are on `unit`, as MIDI notes at 4'. The synth holds a knob at ten bits.
        fn pitches(&self, unit: &UnitTuning) -> [Option<f64>; 3] {
            let on = self.tones_on();
            std::array::from_fn(|p| {
                let knob = |cc| (f64::from(crate::codec::cc_to_ten_bit(self.live.get(CcTarget::Panel(p as u8), cc))) - 516.0) / 511.5;
                on[p].map(|key| f64::from(key) + 7.0 * knob(panel::SG_COARSE) + knob(panel::SG_FINE) + unit.sounds[p][usize::from(key % 12)] / 100.0)
            })
        }
    }

    #[test]
    fn a_calibration_puts_every_tone_of_a_sound_at_its_pitch() {
        let mut held = off_its_keys();
        (held.keyed.hold, held.keyed.rings) = (ROUND.hold, false);
        // Struck, and as the last key of a line, which a held sound takes up without a new strike.
        for (file, line) in [(off_its_keys(), false), (held, true)] {
            let mut heard = 0;
            for key in NOTE_MIN..=NOTE_MAX {
                let mut rig = Rig::calibrated(file.clone(), OFF);
                // It stays for the next sound of the run.
                rig.run.recast(PhraseMove::default());
                rig.ticks(SETTLE_TICKS, &[]);
                if line {
                    rig.ticks(3, &[60]);
                    rig.ticks(3, &[60, key]);
                }
                rig.ticks(3, &[key]);
                assert!(rig.shown().in_tune && rig.shown().phrases == 1);
                for (p, over) in [1.17, 15.74, 26.22].into_iter().enumerate() {
                    let tone = f64::from(key) + over;
                    // No key is near a tone past the keyboard, and the last cents of COARSE and FINE are its own.
                    let Some(sounds) = rig.pitches(&OFF)[p].filter(|_| tone < f64::from(NOTE_MAX) + TUNE_ST - 0.15) else { continue };
                    assert!((sounds - tone).abs() < AS_NEAR, "key {key}: panel {p} is {:.1} cents off", 100.0 * (sounds - tone));
                    heard += 1;
                }
                // It stands ready for the same key again.
                let stand = |rig: &Rig| [panel::SG_COARSE, panel::SG_FINE].map(|cc| [LEFT, CENTER, RIGHT].map(|p| rig.live.get(CcTarget::Panel(p as u8), cc)));
                let sounded = stand(&rig);
                rig.ticks(40, &[]);
                assert!(!rig.run.playing());
                assert_eq!(stand(&rig), sounded, "key {key}, in a line {line}: COARSE and FINE moved after the sound");
            }
            assert!(heard > 100, "in a line {line}: {heard} tones were looked at");
        }
    }

    /// A character bends the voice over the plain sentence, and has to land on the same synth.
    #[test]
    fn a_calibration_puts_a_sentence_at_its_pitch_whoever_says_it() {
        use PhraseCharacter::{Bright, Low};
        // LEFT is 5.9 cents flat here and CENTER 2.9.
        const KEY: u8 = 68;
        let perfect = UnitTuning { sounds: [[0.0; 12]; 3], ..OFF };
        for character in [None, Some(Bright), Some(Low)] {
            let [mut off, mut right] = [OFF, perfect].map(|unit| {
                let mut rig = Rig::calibrated(built_in("Black cat").unwrap().unwrap().file, unit);
                rig.run.moved(&PhraseMove { character, amount: Some(1.0), ..Default::default() });
                rig
            });
            let mut heard = 0;
            for tick in 0..off.phrase.frames() {
                off.tick(&[KEY]);
                right.tick(&[KEY]);
                let now = off.phrase.at(off.run.at);
                let center = if let Some(Center::Voice(v)) = now.center { Some(v) } else { None };
                for (p, v) in [now.left, center].into_iter().enumerate() {
                    // Low takes CENTER to the end of its tuning, where nothing is left to add.
                    let Some(v) = v.filter(|_| off.tuned(p).abs() < TUNE_ST - 0.1) else { continue };
                    let [is, planned] = [off.pitches(&OFF)[p].unwrap(), f64::from(KEY) + v.bend];
                    let same = (is - right.pitches(&perfect)[p].unwrap()).abs();
                    assert!(same < 2.0 * AS_NEAR, "{character:?}, tick {tick}: panel {p} is {:.1} cents from where a synth in tune has it", 100.0 * same);
                    assert!(character.is_some() || (is - planned).abs() < AS_NEAR, "tick {tick}: panel {p} is {:.1} cents off", 100.0 * (is - planned));
                    heard += 1;
                }
            }
            assert!(heard > 50, "{character:?}: {heard} voices were looked at");
        }
    }

    /// A scale goes by the key that is played, and what one panel has alone by the key it plays its tone on.
    #[test]
    fn a_calibration_leaves_what_the_pots_are_there_for() {
        let scale = [0.0, -24.0, -6.8, 10.3, -13.7, 3.4, -20.5, -3.4, -27.4, -10.3, 6.8, -17.1];
        let apart = [scale.map(|c: f64| c / 3.0), scale.map(|c| -c), [0.0; 12]];
        for meant in [Meant { scale, ..Default::default() }, Meant { apart, ..Default::default() }, Meant { scale, apart }] {
            let pot = |p: usize, k: usize| meant.scale[k] + meant.apart[p][k];
            let unit = UnitTuning { sounds: std::array::from_fn(|p| std::array::from_fn(|k| OFF.sounds[p][k] + pot(p, k))), meant };
            for key in 48..60 {
                let mut rig = Rig::calibrated(off_its_keys(), unit);
                rig.ticks(3, &[key]);
                let (on, sounds) = (rig.tones_on().map(Option::unwrap), rig.pitches(&unit).map(Option::unwrap));
                for (p, over) in [1.17, 15.74, 26.22].into_iter().enumerate() {
                    let by = meant.scale[usize::from(key % 12)] + meant.apart[p][usize::from(on[p] % 12)];
                    let off = 100.0 * (sounds[p] - f64::from(key) - over) - by;
                    let has = [meant.scale != [0.0; 12], meant.apart != [[0.0; 12]; 3]];
                    assert!(off.abs() < 100.0 * AS_NEAR, "scale and apart {has:?}, key {key}: panel {p} is {off:.1} cents from the {by:.1} it is meant to be off");
                }
            }
        }
    }

    /// Where LEFT's key is flat the end of its tuning comes sooner, and the other two stop there with it.
    #[test]
    fn a_calibrated_sound_moves_as_one_up_to_the_end_of_its_tuning() {
        let flat = UnitTuning { sounds: [[-60.0; 12], OFF.sounds[CENTER], OFF.sounds[RIGHT]], ..OFF };
        let mut rig = Rig::calibrated(off_its_keys(), flat);
        rig.run.leave_room([0.0, 16.0]);
        rig.ticks(2, &[60]);
        let from = rig.pitches(&flat).map(Option::unwrap);
        rig.run.carry(Carried { semitones: 16.0, ..Default::default() });
        rig.tick(&[60]);
        let now = rig.pitches(&flat).map(Option::unwrap);
        let went = [LEFT, CENTER, RIGHT].map(|p| now[p] - from[p]);
        let end = TUNE_ST - 1.17 - 0.60;
        assert!(went.iter().all(|st| (st - end).abs() < 2.0 * AS_NEAR), "the panels moved {went:.2?} semitones for {end:.2}");
    }

    /// A phrase sets FINE itself, so what somebody would have added there comes to it this way. The knobs go
    /// by the plan's own law, and each lands on a step of 1.6 cents.
    #[test]
    fn cents_for_fine_move_each_panel_by_as_much() {
        let by = [10.0, -12.5, 6.0];
        let [plain, moved] = [[0.0; 3], by].map(|fine_cents| {
            let mut rig = Rig::of(off_its_keys());
            rig.run.tune_to(PhraseTuning { fine_cents, ..Default::default() });
            rig.ticks(3, &[60]);
            assert!(!rig.shown().in_tune);
            [LEFT, CENTER, RIGHT].map(|p| 100.0 * rig.tuned(p))
        });
        for p in [LEFT, CENTER, RIGHT] {
            let went = moved[p] - plain[p];
            assert!((went - by[p]).abs() < 1.6, "panel {p} moved {went:.1} cents for {}", by[p]);
        }
    }

    /// They can come from a performance's file, and a damaged one may hold any number.
    #[test]
    fn cents_beyond_all_measure_leave_the_panels_within_their_tuning() {
        let mut rig = Rig::of(built_in("Black cat").unwrap().unwrap().file);
        rig.run.tune_to(PhraseTuning { fine_cents: [1e9, -1e9, 0.0], ..Default::default() });
        rig.run.moved(&PhraseMove { character: Some(PhraseCharacter::Bright), amount: Some(1.0), ..Default::default() });
        for tick in 0..100 {
            rig.tick(&[60]);
            let stand = [LEFT, CENTER].map(|p| rig.tuned(p));
            assert!(stand.iter().all(|st| st.abs() < TUNE_ST + 0.01), "tick {tick}: the panels are tuned {stand:.2?} semitones from their keys");
        }
    }

    /// Read on the synth with FINE in the middle (2026-12-08). Two steps of FINE are 3 cents.
    #[test]
    fn coarse_lands_where_it_was_measured() {
        for (sounded, coarse) in [(3.53, 96), (6.97, 127), (-7.07, 0)] {
            let [c, fine] = in_tune::knobs_that_sound(sounded);
            assert!(c == coarse && fine.abs_diff(64) <= 2, "{sounded} semitones were COARSE {coarse} and FINE 64, not {c} and {fine}");
        }
    }

    /// RIGHT sounds a tone of a struck thing. Near the top of the keyboard, CENTER and RIGHT are tuned up to
    /// where their partials belong.
    #[test]
    fn a_struck_thing_struck_again_on_another_key_waits_for_its_volumes() {
        let mut file = keyed(KeyedSound { center_interval: 12, partials: true, ..RINGS });
        // Such a sound begins shut.
        let PhraseFrames { left, center, right, .. } = &mut file.frames;
        for volume in [&mut left.volume, &mut center.volume, &mut right.volume] {
            volume[0] = 0;
        }
        let mut rig = Rig::of(file);
        rig.ticks(8, &[60]);
        assert!(!rig.volumes().contains(&0), "{:?}", rig.volumes());
        let [a, b, c] = mixer::CH_VOLUME.map(|cc| (CcTarget::Mixer, cc, 0));
        let closes = (CcTarget::Panel(0), panel::EM_RELEASE, SHORT_RELEASE);
        assert_eq!(rig.tick(&[88]), [a, b, c, closes]);
        let then = rig.tick(&[88]);
        for p in 0..3 {
            assert!(then.iter().any(|s| s.0 == CcTarget::Panel(p)), "nothing of panel {p} a tick later: {then:?}");
        }
    }

    /// How far a kept sound stands from its key is no melody. A steady one stays there with `pitch` at any
    /// value, as a partial does, and another moves round the pitch it has most, of what can be heard. A
    /// sentence is planned round the key.
    #[test]
    fn the_pitch_control_moves_a_kept_sound_round_its_own_pitch() {
        // Where LEFT and CENTER stand in each frame. The last bend goes on to the end.
        let stands = |sound: &KeyedSound, bends: &[f64], pitch: f64| -> Vec<[f64; 2]> {
            let mut file = keyed(sound.clone());
            for i in 0..file.frames.class.len() {
                let bend = Some(bends[i.min(bends.len() - 1)]);
                (file.frames.left.bend[i], file.frames.center.bend[i]) = (bend, bend);
                if i >= 20 {
                    (file.frames.left.volume[i], file.frames.center.volume[i]) = (1, 1);
                }
            }
            let mut rig = Rig::of(file);
            rig.run.controls.pitch = pitch;
            let each = |_| {
                rig.tick(&[60]);
                [LEFT, CENTER].map(|p| rig.tuned(p))
            };
            (0..30).map(each).collect()
        };
        let partials = KeyedSound { partials: true, ..RINGS };
        let sentence = KeyedSound::default();
        // Over its key by 6, half a semitone either way, and far under it at the end, too faint to hear.
        let moves: Vec<f64> = [[6.5; 6], [6.0; 6], [5.5; 6]].concat().into_iter().chain([6.0, 6.0, -3.0]).collect();
        for pitch in [0.0, 0.5, 1.0, 1.5, 2.0] {
            for sound in [&RINGS, &ROUND, &partials] {
                for own in [7.43, 0.45, -4.74] {
                    let stood = stands(sound, &[own], pitch);
                    // CENTER plays a partial on the key nearest to it.
                    let stays = |[left, center]: &[f64; 2]| (left - own).abs() < 0.02 && (sound.partials || center == left);
                    assert!(stood.iter().all(stays), "{sound:?} at {own} semitones, {pitch} of the melody: {stood:.2?}");
                }
            }
            let stood = stands(&RINGS, &moves, pitch);
            for (i, want) in [(3, 6.0 + 0.5 * pitch), (9, 6.0), (15, 6.0 - 0.5 * pitch)] {
                assert!(stood[i].iter().all(|st| (st - want).abs() < 0.02), "{pitch} of the melody, frame {i}: {:.2?} for {want}", stood[i]);
            }
            let stood = stands(&sentence, &[3.0], pitch);
            assert!(stood.iter().flatten().all(|st| (st - 3.0 * pitch).abs() < 0.02), "a sentence, {pitch} of the melody: {stood:.2?}");
        }
        // Its widest bend comes to the end of the tuning and not past it. The others give way by less.
        let stood = stands(&RINGS, &[7.5, 7.0, 6.0, 6.0, 6.0, 6.0, 4.0, 6.0], 2.0);
        assert!([(0, TUNE_ST), (2, 6.0), (6, 2.0)].iter().all(|&(i, want)| (stood[i][LEFT] - want).abs() < 0.02), "{stood:.2?}");
        assert!((7.1..7.8).contains(&stood[1][LEFT]), "{stood:.2?}");
    }

    #[test]
    fn a_hold_that_cannot_be_gone_round_is_refused() {
        let hold = |from: u32, to: u32, release_from: u32| refused(|f| f["keyed"] = json!({ "hold": { "from": from, "to": to, "release_from": release_from } }));
        assert!(hold(10, 11, 12).contains("keyed.hold goes round frames 10 to 11"));
        assert!(hold(10, 20, 19).contains("on from 19"));
        assert!(hold(10, 20, 9999).contains("on from 9999"));
        assert!(refused(|f| f["keyed"] = json!({ "hold": { "from": u64::MAX, "to": 5, "release_from": 6 } })).contains("goes round frames 18446744073709551615 to 5"));
        assert!(refused(|f| f["keyed"] = json!({ "rings": true, "hold": { "from": 2, "to": 9, "release_from": 9 } })).contains("has no hold"));
        assert!(refused(|f| f["keyed"] = json!({ "center_interval": 60 })).contains("over the keyboard's 48 semitones"));
        // A sentence's file is written as it was before there were any.
        assert!(!serde_json::to_string(&built_in("Black cat").unwrap().unwrap().file).unwrap().contains("keyed"));
    }

    #[test]
    fn a_new_file_is_kept_once_and_only_if_it_plays() {
        let dir = std::env::temp_dir().join(format!("ps3300-phrases-new-{}", std::process::id()));
        let store = Store::new(dir.clone());
        let path = store.save_new("Tap", &keyed(RINGS)).unwrap();
        assert_eq!(find("Tap", Some(&store)).unwrap().file, keyed(RINGS));
        let before = std::fs::read(&path).unwrap();
        store.save_new("Tap", &keyed(ROUND)).unwrap_err();
        assert_eq!(std::fs::read(&path).unwrap(), before, "a kept file was written over");
        assert!(store.has("Tap") && store.has("Black cat") && !store.has("Other"));
        assert!(store.save_new("Black cat", &keyed(RINGS)).unwrap_err().contains("the app has its own"));
        let mut silent = keyed(RINGS);
        silent.frames.class.clear();
        assert!(store.save_new("Silent", &silent).is_err() && !store.has("Silent"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn kept_files_are_listed_and_the_unusable_ones_say_why() {
        let dir = std::env::temp_dir().join(format!("ps3300-phrases-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(dir.clone());
        let keep = |name: &str, text: &str| std::fs::write(dir.join(format!("{name}{PHRASE_EXTENSION}")), text).unwrap();
        keep("Mine", BUILT_IN[1].1);
        keep("Broken", "{");
        keep("Fresh bread", BUILT_IN[1].1);
        keep("no!", BUILT_IN[1].1);
        std::fs::write(dir.join("notes.txt"), "not a phrase").unwrap();
        let rows = listed(Some(&store));
        let why = |name: &str| rows.iter().find(|r| r.name == name && !r.built_in).unwrap().says.clone();
        assert_eq!(rows.len(), BUILT_IN.len() + 4, "{rows:?}");
        let words = built_in(BUILT_IN[1].0).unwrap().unwrap().file.says;
        assert_eq!(why("Mine"), Ok(words.clone()));
        assert!(why("Broken").unwrap_err().contains("not a phrase file"));
        assert!(why("Fresh bread").unwrap_err().contains("the app has its own phrase named"));
        assert!(why("no!").unwrap_err().contains("must be 1 to 40 letters"));
        assert_eq!(find("Mine", Some(&store)).unwrap().name(), "Mine");
        assert!(find("../Mine", Some(&store)).unwrap_err().contains("must be 1 to 40 letters"));
        let there = find("Nobody", Some(&store)).unwrap_err();
        let folder = format!("Another is read from the folder {}, as <name>.phrase.json", dir.display());
        assert!(there.ends_with(&format!("There are: Black cat, Fresh bread, Row your boat, Wash the cup, Mine. {folder}")), "{there}");
        // The app's own is played, and the file of its name is told of.
        assert_eq!(find("Fresh bread", Some(&store)).unwrap().says(), words);
        let left_out = store.passed_over("Fresh bread").unwrap();
        assert!(left_out.contains("Fresh bread.phrase.json is not played: the app has its own phrase named"), "{left_out}");
        assert!(["Black cat", "Mine", "Broken", "Nobody", "no!"].iter().all(|name| store.passed_over(name).is_none()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
