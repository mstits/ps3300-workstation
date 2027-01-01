//! The workstation's own settings, kept in one file: `settings.json` in the app data folder
//! ([`default_path`]). The window edits it in its Settings window, agents read it with
//! get_settings and change part of it with set_settings, and a launch flag (or the environment
//! variable that stands for one) overrides one setting for that run only ([`Flags`]), without
//! writing the file.
//!
//! The file is read leniently ([`parse_lenient`]): a key this version does not know, or a value it
//! cannot take, is left out of the running settings and named for the log. Its original JSON stays
//! in the file through edits to other settings, so a rollback can still read and save the rest.
//!
//! The disk budget and the save folders are read where they are used, from the settings the
//! process launched with ([`launch`]), so a change to them applies at the next launch.
//!
//! The speaker saver is never saved: it is on at every launch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use schemars::JsonSchema;
use serde::de::value::MapDeserializer;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::strike::Sloppy;
use crate::voice_mix::{self, SavedVoice, VoiceMix};

/// The file's name inside the app data folder.
pub const FILE_NAME: &str = "settings.json";
/// The MCP port with no setting and no flag.
pub const DEFAULT_MCP_PORT: u16 = 3300;
/// What the loop's level can be set to, dB. The lowest is silence.
pub const LOOP_LEVEL_DB: (f32, f32) = (-40.0, 12.0);
/// The longest delay kept for an output, ms.
pub const MAX_OUTPUT_DELAY_MS: f32 = 250.0;
/// The disk budget with no setting, in MiB: 2 GiB.
pub const DEFAULT_DISK_BUDGET_MB: u64 = 2048;
/// The highest input channel a setting may name (1-based).
pub const MAX_INPUT_CHANNEL: u16 = 64;

/// `<app data folder>/settings.json`, or `None` when the platform names no data folder.
pub fn default_path() -> Option<PathBuf> {
    crate::paths::app_data_dir().map(|d| d.join(FILE_NAME))
}

/// The settings this process launched with, flags applied, once the program has read them.
static LAUNCH: OnceLock<Settings> = OnceLock::new();

/// Make `settings` what this process launched with. The program does this once, before it serves
/// anything; a second call is refused (false) and changes nothing. Tests never call it, so they
/// read only what they are given.
pub fn set_launch(settings: Settings) -> bool {
    LAUNCH.set(settings).is_ok()
}

/// The settings this process launched with, or `None` in a process that read none (a test).
pub fn launch() -> Option<&'static Settings> {
    LAUNCH.get()
}

/// How the workstation treats the synth's Multi-channel MIDI setting (Global mode PROG 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MidiMode {
    /// Read it from the synth at every connect; assume multi-channel until then.
    #[default]
    Detect,
    /// Assume multi-channel until the synth is read, and when it cannot be.
    Multi,
    /// Assume single-channel (panel edits as NRPN on the Global channel) until the synth is read,
    /// and when it cannot be.
    Single,
}

impl MidiMode {
    pub const ALL: [MidiMode; 3] = [MidiMode::Detect, MidiMode::Multi, MidiMode::Single];

    pub fn name(self) -> &'static str {
        match self {
            MidiMode::Detect => "detect",
            MidiMode::Multi => "multi",
            MidiMode::Single => "single",
        }
    }

    /// Whether the workstation starts out sending as if Multi-channel MIDI were on.
    pub fn assumes_multi_channel(self) -> bool {
        self != MidiMode::Single
    }
}

/// Which MCP tools the server lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ToolList {
    /// Every tool.
    #[default]
    All,
    /// The fifteen core tools.
    Core,
}

impl ToolList {
    pub fn name(self) -> &'static str {
        match self {
            ToolList::All => "all",
            ToolList::Core => "core",
        }
    }
}

/// One audio input: a device and one of its channels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioInput {
    /// The device's name or part of it. None for the synth input means the microAUDIO.
    #[serde(default)]
    pub device: Option<String>,
    /// The device's channel, 1-based.
    #[serde(default = "first_channel")]
    pub channel: u16,
}

fn first_channel() -> u16 {
    1
}

impl Default for AudioInput {
    fn default() -> Self {
        Self { device: None, channel: 1 }
    }
}

/// What echo cancelling is set up for: where the synth is heard while a voice mode runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EchoPreset {
    /// Take the synth out of the mic while the mic hears it, and leave the mic alone otherwise.
    #[default]
    Auto,
    /// Off: the mic is read as it is.
    Headphones,
    /// Always on, for speakers beside the mic.
    DeskSpeakers,
    /// Always on, with a longer echo, for speakers across a room.
    BigRoom,
    /// The amount, the longest echo and the learning speed set by hand.
    Custom,
}

impl EchoPreset {
    pub const ALL: [EchoPreset; 5] =
        [EchoPreset::Auto, EchoPreset::Headphones, EchoPreset::DeskSpeakers, EchoPreset::BigRoom, EchoPreset::Custom];
}

/// How fast echo cancelling follows a change in the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum EchoLearning {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl EchoLearning {
    pub const ALL: [EchoLearning; 3] = [EchoLearning::Slow, EchoLearning::Normal, EchoLearning::Fast];
}

/// The longest echo that may be set by hand, ms.
pub const ECHO_MS: (u16, u16) = (50, 400);

/// Echo cancelling: taking the synth, heard through speakers, out of the mic for the voice modes.
/// The three values after the preset are the ones `custom` uses, kept while another preset runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct EchoCancel {
    /// auto, headphones (off), desk_speakers, big_room or custom.
    pub preset: EchoPreset,
    /// custom: how much of the synth to take out, 0 to 100 percent.
    pub amount_pct: u8,
    /// custom: the longest echo followed, 50 to 400 ms, from the synth's cable to the mic.
    pub longest_ms: u16,
    /// custom: slow, normal or fast.
    pub learning: EchoLearning,
}

impl Default for EchoCancel {
    fn default() -> Self {
        Self { preset: EchoPreset::Auto, amount_pct: 100, longest_ms: 150, learning: EchoLearning::Normal }
    }
}

impl EchoCancel {
    /// What runs: the preset's own amount (None: only while the mic hears the synth), longest echo
    /// and learning speed, or the ones set by hand. On a held "ee" beside laptop speakers
    /// (2026-12-17) 150 and 250 ms read it right equally often; 250 lost more sung notes.
    pub fn runs(&self) -> (Option<u8>, u16, EchoLearning) {
        match self.preset {
            EchoPreset::Auto => (None, 150, EchoLearning::Normal),
            EchoPreset::Headphones => (Some(0), 150, EchoLearning::Normal),
            EchoPreset::DeskSpeakers => (Some(100), 150, EchoLearning::Normal),
            EchoPreset::BigRoom => (Some(100), 250, EchoLearning::Normal),
            EchoPreset::Custom => (Some(self.amount_pct), self.longest_ms, self.learning),
        }
    }
}

/// How Sing's chords follow the voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SingChords {
    /// A chord holds through slides and short gaps, and moves once a new note is held.
    #[default]
    Steady,
    /// A chord moves 40 ms sooner and stops as soon as the voice does, and chases slides.
    Quick,
}

impl SingChords {
    pub const ALL: [SingChords; 2] = [SingChords::Steady, SingChords::Quick];

    pub fn label(self) -> &'static str {
        match self {
            SingChords::Steady => "Steady",
            SingChords::Quick => "Quick",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            SingChords::Steady => "A chord holds through slides and short gaps, and moves once you hold a new note",
            SingChords::Quick => "A chord moves 40 ms sooner and stops as soon as you do, and chases slides",
        }
    }
}

/// Who Vocoder speaks as: what the synth plays under the words, and the mouth they come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum VocoderCharacter {
    /// Your own mouth on one bright sound.
    #[default]
    Clear,
    /// An octave under, from a bigger throat.
    Giant,
    /// An octave over, from a smaller one.
    Small,
    /// Breath with no pitch.
    Whisper,
    /// Flat, stepping notes with a metallic edge.
    Machine,
    /// Your note, the fifth and the octave.
    Choir,
    /// The synth's own knobs in motion under the words.
    Storm,
}

impl VocoderCharacter {
    pub const ALL: [VocoderCharacter; 7] = [Self::Clear, Self::Giant, Self::Small, Self::Whisper, Self::Machine, Self::Choir, Self::Storm];

    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "Clear",
            Self::Giant => "Giant",
            Self::Small => "Small",
            Self::Whisper => "Whisper",
            Self::Machine => "Machine",
            Self::Choir => "Choir",
            Self::Storm => "Storm",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Clear => "Your own mouth on one bright sound",
            Self::Giant => "An octave under you, from a bigger throat",
            Self::Small => "An octave over you, from a smaller throat",
            Self::Whisper => "The synth as breath, with no pitch",
            Self::Machine => "Flat notes that step and never bend, with a metallic edge",
            Self::Choir => "Your note, the fifth and the octave, three panels wide",
            Self::Storm => "The synth's knobs all in motion while the words stay",
        }
    }
}

/// The pitch Sing's chords sound at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SingPitch {
    /// The chords bend to the voice: its slides, and its sharp and flat notes, carry over.
    #[default]
    Sung,
    /// The chords sound on the note itself, of the key when one is set, and take only the
    /// voice's vibrato.
    Corrected,
}

impl SingPitch {
    pub const ALL: [SingPitch; 2] = [SingPitch::Sung, SingPitch::Corrected];

    pub fn label(self) -> &'static str {
        match self {
            SingPitch::Sung => "As sung",
            SingPitch::Corrected => "Corrected",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            SingPitch::Sung => "The chord bends with you: slides, and sharp or flat notes, come through",
            SingPitch::Corrected => "The chord plays each note in tune and keeps your vibrato",
        }
    }
}

/// The note a key is named for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum Tonic {
    #[default]
    C,
    Db,
    D,
    Eb,
    E,
    F,
    #[serde(rename = "F#")]
    Fs,
    G,
    Ab,
    A,
    Bb,
    B,
}

impl Tonic {
    /// By pitch class, C first.
    pub const ALL: [Tonic; 12] =
        [Tonic::C, Tonic::Db, Tonic::D, Tonic::Eb, Tonic::E, Tonic::F, Tonic::Fs, Tonic::G, Tonic::Ab, Tonic::A, Tonic::Bb, Tonic::B];

    pub fn label(self) -> &'static str {
        ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"][self as usize]
    }
}

/// The scale Sing's chords are taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SingScale {
    /// No key: the same major chord on every note, and every semitone has its own.
    #[default]
    Off,
    Major,
    /// The natural minor.
    Minor,
    /// The key the notes sung so far are in, major or minor, found as the run goes; no key until
    /// enough notes have been sung. The tonic is not read.
    Auto,
}

impl SingScale {
    pub const ALL: [SingScale; 4] = [SingScale::Off, SingScale::Major, SingScale::Minor, SingScale::Auto];

    pub fn label(self) -> &'static str {
        match self {
            SingScale::Off => "No key",
            SingScale::Major => "Major",
            SingScale::Minor => "Minor",
            SingScale::Auto => "Auto",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            SingScale::Off => "The same major chord on every note",
            SingScale::Major => "Each note takes the major or minor chord that fits this major key",
            SingScale::Minor => "Each note takes the major or minor chord that fits this minor key",
            SingScale::Auto => "Finds the key from the notes you sing; no key until it has heard enough",
        }
    }
}

/// The key Sing's chords are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SingKey {
    /// The key's note: C, Db, D, Eb, E, F, F#, G, Ab, A, Bb or B. May be left out under auto.
    #[serde(default)]
    pub tonic: Tonic,
    /// major, minor (natural), off for the same major chord on every note, or auto for the key
    /// the notes sung so far are in (the tonic is then not read).
    pub scale: SingScale,
}

impl SingKey {
    /// The scale as semitones over the tonic; None with no key, and for auto until the run resolves it.
    fn steps(self) -> Option<[i32; 7]> {
        match self.scale {
            SingScale::Off | SingScale::Auto => None,
            SingScale::Major => Some([0, 2, 4, 5, 7, 9, 11]),
            SingScale::Minor => Some([0, 2, 3, 5, 7, 8, 10]),
        }
    }

    /// Semitones from MIDI note `note` up to the third and the fifth of its chord in this key.
    /// None with no key, or for a note outside it.
    pub fn third_and_fifth(self, note: i32) -> Option<(i32, i32)> {
        let steps = self.steps()?;
        let at = steps.iter().position(|&s| s == (note - self.tonic as i32).rem_euclid(12))?;
        let up = |n: usize| steps[(at + n) % 7] + if at + n >= 7 { 12 } else { 0 } - steps[at];
        Some((up(2), up(4)))
    }

    /// The note of the key nearest `pitch`, the lower of two as near; the nearest semitone with
    /// no key.
    pub fn nearest(self, pitch: f64) -> i32 {
        let round = pitch.round() as i32;
        (round - 2..=round + 2)
            .filter(|&n| self.third_and_fifth(n).is_some())
            .min_by(|a, b| (f64::from(*a) - pitch).abs().total_cmp(&(f64::from(*b) - pitch).abs()))
            .unwrap_or(round)
    }

    pub fn label(self) -> String {
        match self.scale {
            SingScale::Off => "no key".into(),
            SingScale::Auto => "auto".into(),
            SingScale::Major => format!("{} major", self.tonic.label()),
            SingScale::Minor => format!("{} minor", self.tonic.label()),
        }
    }
}

/// The beats a bar Sing's meter may count: off, then two, three, four and six.
pub const SING_METER_BEATS: [u8; 5] = [0, 2, 3, 4, 6];
/// The tempo Sing's meter may be given, beats a minute, lowest and highest: the top leaves room for
/// the eighths of a quick six.
pub const SING_METER_BPM: (u16, u16) = (40, 300);
/// The tempo Sing's meter starts at, beats a minute.
pub const DEFAULT_SING_BPM: u16 = 100;

fn default_sing_bpm() -> u16 {
    DEFAULT_SING_BPM
}

/// The meter the person sings in, for Sing to lift the note on the downbeat: the beats a bar and
/// the tempo. The voice does not give it: on VocalSet's songs the note starts did not tell a song
/// in three from one in two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SingMeter {
    /// Beats a bar: 2, 3, 4 or 6, or 0 for off (the default). With 6 the beats are a bar's six
    /// eighths, and the fourth is the bar's second strong beat.
    #[serde(default)]
    pub beats: u8,
    /// The tempo of the beats `beats` counts, beats a minute, 40 to 300 (eighths under 6).
    /// Default 100.
    #[serde(default = "default_sing_bpm")]
    pub bpm: u16,
}

impl Default for SingMeter {
    fn default() -> Self {
        Self { beats: 0, bpm: DEFAULT_SING_BPM }
    }
}

impl SingMeter {
    /// Whether the meter is on.
    pub fn on(self) -> bool {
        self.beats > 0
    }

    /// The beats of an outside clock in one bar: four with no meter set, and three in six eight,
    /// whose eighths are half a clock's beat.
    pub fn clock_bar(self) -> f64 {
        match self.beats {
            0 => 4.0,
            6 => 3.0,
            b => f64::from(b),
        }
    }

    /// Why this meter cannot be used, if it cannot.
    pub fn check(self) -> Result<(), String> {
        if !SING_METER_BEATS.contains(&self.beats) {
            return Err(format!("sing_meter beats {} is not 0 (off), 2, 3, 4 or 6", self.beats));
        }
        if !(SING_METER_BPM.0..=SING_METER_BPM.1).contains(&self.bpm) {
            return Err(format!("sing_meter bpm {} is not {} to {}", self.bpm, SING_METER_BPM.0, SING_METER_BPM.1));
        }
        Ok(())
    }

    pub fn label(self) -> String {
        match self.beats {
            0 => "off".into(),
            b => format!("{b} beats a bar at {} bpm", self.bpm),
        }
    }
}

/// The call output: the synth input, and the microphone under it, played to an output device that
/// a video call takes as its microphone: PS-3300 Call, the loopback driver in `driver/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CallOutput {
    /// Playing or not.
    pub on: bool,
    /// The output device's name or part of it. None is "PS-3300 Call".
    pub device: Option<String>,
    /// How much of the microphone goes under the synth, 0 to 1. 0 plays the synth alone.
    pub voice_mix: f32,
    /// The gain on the whole output, 0 to 1.
    pub level: f32,
}

impl Default for CallOutput {
    fn default() -> Self {
        Self { on: false, device: None, voice_mix: 0.0, level: 1.0 }
    }
}

/// The character Chirp's keys perform with no setting: the built-in one.
pub const DEFAULT_STAGE_CHARACTER: &str = "chirp";

/// What the settings say about the Stage modes: Sing's chords and key, Talkbox's panels, who
/// Vocoder speaks as and the character Chirp's keys perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Singing {
    pub chords: SingChords,
    pub pitch: SingPitch,
    pub key: SingKey,
    /// The meter Sing lifts the downbeat in, or off.
    pub meter: SingMeter,
    /// How many panels Talkbox plays the keys on, 1 to 3 (`Settings::talkbox_panels`).
    pub talkbox_panels: u8,
    /// The voice Vocoder speaks with ([`Settings::voice`]).
    pub voice: VoiceMix,
    /// How exact every Stage mode plays ([`Settings::sloppy`]).
    pub sloppy: Sloppy,
    /// The character Chirp's keys perform, by name ([`Settings::stage_character`]). The policy
    /// names it as it is given here: whoever builds the policy first checks that it is still
    /// there ([`crate::learned::or_chirp`]).
    pub character: String,
}

impl Default for Singing {
    fn default() -> Self {
        Self {
            chords: SingChords::default(),
            pitch: SingPitch::default(),
            key: SingKey::default(),
            meter: SingMeter::default(),
            talkbox_panels: DEFAULT_TALKBOX_PANELS,
            voice: VoiceMix::default(),
            sloppy: Sloppy::default(),
            character: DEFAULT_STAGE_CHARACTER.into(),
        }
    }
}

impl From<SingChords> for Singing {
    fn from(chords: SingChords) -> Self {
        Self { chords, ..Self::default() }
    }
}

impl From<&Settings> for Singing {
    fn from(s: &Settings) -> Self {
        Self {
            chords: s.sing_chords,
            pitch: s.sing_pitch,
            key: s.sing_key,
            meter: s.sing_meter,
            talkbox_panels: s.talkbox_panels,
            voice: s.voice(),
            sloppy: s.sloppy,
            character: s.stage_character.clone(),
        }
    }
}

/// Talkbox plays the keys on all three panels unless the settings say fewer.
pub const DEFAULT_TALKBOX_PANELS: u8 = 3;

/// Every setting the file keeps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The MIDI port's name or part of it. None finds the PS-3300 by itself.
    pub midi_port: Option<String>,
    /// The synth's Global MIDI channel, 1 to 16 (set on the synth by powering on with SHIFT held).
    pub global_channel: u8,
    /// Multi-channel MIDI: read from the synth, or assumed when it cannot be read.
    pub midi_mode: MidiMode,
    /// The audio input the synth is patched into. None opens no synth input at launch; it then
    /// opens with the first measurement.
    pub synth_input: Option<AudioInput>,
    /// A microphone input kept open for the voice and the Stage switch. None opens no microphone.
    pub mic_input: Option<AudioInput>,
    /// Taking the synth out of the mic when speakers play it.
    pub echo_cancel: EchoCancel,
    /// How Sing's chords follow the voice: steady or quick.
    pub sing_chords: SingChords,
    /// The pitch Sing's chords sound at: as sung, or corrected to the note.
    pub sing_pitch: SingPitch,
    /// The key Sing's chords are in.
    pub sing_key: SingKey,
    /// The meter Sing lifts the downbeat in: beats a bar and tempo, off by default.
    pub sing_meter: SingMeter,
    /// How many panels Talkbox plays the keys held on, 1 to 3: LEFT alone, LEFT and CENTER, or
    /// all three. On a multi-channel synth the keyboard plays LEFT alone and Talkbox copies the
    /// keys to the others; in single-channel mode the keyboard plays every panel, and this has no
    /// effect.
    pub talkbox_panels: u8,
    /// How exact every Stage mode plays. On, each key press's move comes out a little late, bigger,
    /// smaller, longer or shorter, and the knobs a mode moves wander slowly, by amount_pct; one
    /// seed repeats. Off, every mode is exact.
    pub sloppy: Sloppy,
    /// The character Chirp's keys perform, by name: chirp (built in, the default) or one
    /// learn_character made. While the one named is not in the characters folder, Chirp plays
    /// chirp and says so.
    pub stage_character: String,
    /// Whether the window's Record and Keep last minute also write the microphone, as a file of
    /// its own beside the synth's. Off, they write the synth alone.
    pub record_mic: bool,
    /// Whether Stage's Vocoder plays on this computer. A call and a recording have it either way.
    pub hear_vocoder: bool,
    /// The output Vocoder plays on. None, or one that is not plugged in, is the one macOS uses now.
    pub vocoder_output: Option<String>,
    /// Who Vocoder speaks as.
    pub vocoder_character: VocoderCharacter,
    /// Where the voice's dials stand when they are not the character's own. None is the character.
    pub vocoder_mix: Option<VoiceMix>,
    /// Voices kept by name.
    pub vocoder_voices: Vec<SavedVoice>,
    /// How loud the loop plays, dB over how it was played; the lowest is silence.
    pub loop_level_db: f32,
    /// How late each output is heard past what its own timestamps say, ms, by the output's name:
    /// measured by the looper, which plays that much ahead. One not named is 0.
    pub output_delays_ms: BTreeMap<String, f32>,
    /// The synth, and the voice under it, played to a device a video call takes as its microphone.
    pub call_output: CallOutput,
    /// The preset library folder. None uses the presets folder found beside the program.
    pub presets_dir: Option<PathBuf>,
    /// The port agents connect to. Applies at the next launch.
    pub mcp_port: u16,
    /// Which tools agents see. Applies at the next launch.
    pub tool_profile: ToolList,
    /// What recordings, search logs and slot backups may hold together, in MiB. None is 2048.
    /// Applies at the next launch; PS3300_DISK_BUDGET_MB, when set, wins over it.
    pub disk_budget_mb: Option<u64>,
    /// Further folders a tool may save files under, besides the app data folder. Applies at the
    /// next launch; PS3300_SAVE_DIRS, when set, wins over it.
    pub save_dirs: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            midi_port: None,
            global_channel: 1,
            midi_mode: MidiMode::Detect,
            synth_input: Some(AudioInput::default()),
            mic_input: None,
            echo_cancel: EchoCancel::default(),
            sing_chords: SingChords::default(),
            sing_pitch: SingPitch::default(),
            sing_key: SingKey::default(),
            sing_meter: SingMeter::default(),
            talkbox_panels: DEFAULT_TALKBOX_PANELS,
            sloppy: Sloppy::default(),
            stage_character: DEFAULT_STAGE_CHARACTER.into(),
            record_mic: false,
            hear_vocoder: true,
            vocoder_output: None,
            vocoder_character: VocoderCharacter::default(),
            vocoder_mix: None,
            vocoder_voices: Vec::new(),
            loop_level_db: 0.0,
            output_delays_ms: BTreeMap::new(),
            call_output: CallOutput::default(),
            presets_dir: None,
            mcp_port: DEFAULT_MCP_PORT,
            tool_profile: ToolList::All,
            disk_budget_mb: None,
            save_dirs: Vec::new(),
        }
    }
}

/// When a change to a setting takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Applies {
    /// At once, while the program runs.
    Now,
    /// When the program next starts.
    NextLaunch,
}

/// Who may change a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangedBy {
    /// The window or an agent.
    Anyone,
    /// The window only: it widens what agents may do, or where the program writes.
    WindowOnly,
}

/// One setting: its key in the file, its label in the window, when a change applies and who may
/// make it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub applies: Applies,
    pub changed_by: ChangedBy,
}

/// Every setting, in the order the window shows them. A test holds this to the struct's fields.
pub const FIELDS: [Field; 27] = [
    Field { key: "midi_port", label: "MIDI port", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "global_channel", label: "Global channel", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "midi_mode", label: "Multi-channel MIDI", applies: Applies::NextLaunch, changed_by: ChangedBy::Anyone },
    Field { key: "synth_input", label: "Synth audio input", applies: Applies::Now, changed_by: ChangedBy::WindowOnly },
    Field { key: "mic_input", label: "Microphone", applies: Applies::Now, changed_by: ChangedBy::WindowOnly },
    Field { key: "echo_cancel", label: "Echo cancelling", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "sing_chords", label: "Sing chords", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "sing_pitch", label: "Sing pitch", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "sing_key", label: "Sing key", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "sing_meter", label: "Sing meter", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "talkbox_panels", label: "Talkbox panels", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "sloppy", label: "Sloppy", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "stage_character", label: "Chirp character", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "record_mic", label: "Record the microphone", applies: Applies::Now, changed_by: ChangedBy::WindowOnly },
    Field { key: "hear_vocoder", label: "Hear Vocoder here", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "vocoder_output", label: "Vocoder and loop output", applies: Applies::Now, changed_by: ChangedBy::WindowOnly },
    Field { key: "vocoder_character", label: "Vocoder character", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "vocoder_mix", label: "Vocoder dials", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "vocoder_voices", label: "Vocoder voices", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "loop_level_db", label: "Loop level", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "output_delays_ms", label: "Output delays", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "call_output", label: "Call output", applies: Applies::Now, changed_by: ChangedBy::Anyone },
    Field { key: "presets_dir", label: "Presets folder", applies: Applies::Now, changed_by: ChangedBy::WindowOnly },
    Field { key: "mcp_port", label: "Assistant port", applies: Applies::NextLaunch, changed_by: ChangedBy::WindowOnly },
    Field { key: "tool_profile", label: "Assistant tools", applies: Applies::NextLaunch, changed_by: ChangedBy::WindowOnly },
    Field { key: "disk_budget_mb", label: "Disk budget", applies: Applies::NextLaunch, changed_by: ChangedBy::WindowOnly },
    Field { key: "save_dirs", label: "Save folders", applies: Applies::NextLaunch, changed_by: ChangedBy::WindowOnly },
];

/// Why `name` cannot be the character Chirp's keys perform, or `Ok`: it is a built-in one's name
/// or one a learned character could have. Whether one of that name is kept is not asked here,
/// since no folder is read: set_settings and the window's picker ask that when it is set, and
/// Chirp plays chirp while the one named is gone.
pub fn check_stage_character(name: &str) -> Result<(), String> {
    if crate::character::canonical(name).is_some() {
        return Ok(());
    }
    crate::learned::check_name(name).map_err(|e| format!("stage_character: {e}"))
}

/// The setting under `key`, if there is one.
pub fn field(key: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|f| f.key == key)
}

impl Settings {
    /// Why these settings cannot be used, if they cannot: a value out of its range.
    pub fn check(&self) -> Result<(), String> {
        if !(1..=16).contains(&self.global_channel) {
            return Err(format!("global_channel {} is not 1 to 16", self.global_channel));
        }
        for (key, input) in [("synth_input", &self.synth_input), ("mic_input", &self.mic_input)] {
            if let Some(i) = input
                && !(1..=MAX_INPUT_CHANNEL).contains(&i.channel)
            {
                return Err(format!("{key} channel {} is not 1 to {MAX_INPUT_CHANNEL}", i.channel));
            }
        }
        if !(1..=3).contains(&self.talkbox_panels) {
            return Err(format!("talkbox_panels {} is not 1 to 3", self.talkbox_panels));
        }
        self.sloppy.validate()?;
        check_stage_character(&self.stage_character)?;
        self.sing_meter.check()?;
        if let Some(m) = self.vocoder_mix {
            m.check().map_err(|e| format!("vocoder_mix: {e}"))?;
        }
        voice_mix::check_saved(&self.vocoder_voices).map_err(|e| format!("vocoder_voices: {e}"))?;
        if !(LOOP_LEVEL_DB.0..=LOOP_LEVEL_DB.1).contains(&self.loop_level_db) {
            return Err(format!("loop_level_db {} is not {} to {}", self.loop_level_db, LOOP_LEVEL_DB.0, LOOP_LEVEL_DB.1));
        }
        if let Some((name, ms)) = self.output_delays_ms.iter().find(|(_, ms)| !(0.0..=MAX_OUTPUT_DELAY_MS).contains(*ms)) {
            return Err(format!("output_delays_ms for {name} is {ms}, not 0 to {MAX_OUTPUT_DELAY_MS}"));
        }
        let echo = &self.echo_cancel;
        if echo.amount_pct > 100 {
            return Err(format!("echo_cancel amount_pct {} is not 0 to 100", echo.amount_pct));
        }
        if !(ECHO_MS.0..=ECHO_MS.1).contains(&echo.longest_ms) {
            return Err(format!("echo_cancel longest_ms {} is not {} to {}", echo.longest_ms, ECHO_MS.0, ECHO_MS.1));
        }
        for (name, x) in [("voice_mix", self.call_output.voice_mix), ("level", self.call_output.level)] {
            if !(0.0..=1.0).contains(&x) {
                return Err(format!("call_output {name} {x} is not 0 to 1"));
            }
        }
        if self.call_output.device.as_deref().is_some_and(|d| d.trim().is_empty()) {
            return Err("call_output device is blank; leave it out for PS-3300 Call".into());
        }
        if self.mcp_port == 0 {
            return Err("mcp_port 0 is not a port".into());
        }
        if self.disk_budget_mb == Some(0) {
            return Err("disk_budget_mb 0 would leave no room for a single take".into());
        }
        if self.midi_port.as_deref().is_some_and(|p| p.trim().is_empty()) {
            return Err("midi_port is blank; leave it out to find the PS-3300 by itself".into());
        }
        Ok(())
    }

    /// The voice Vocoder speaks with: its dials where they were moved, else its character's.
    pub fn voice(&self) -> VoiceMix {
        self.vocoder_mix.unwrap_or_else(|| self.vocoder_character.mix())
    }

    /// Speak with `mix` from now on. Dials that stand where a character's do are that character.
    pub fn set_voice(&mut self, mix: VoiceMix) {
        match mix.character() {
            Some(who) => (self.vocoder_character, self.vocoder_mix) = (who, None),
            None => self.vocoder_mix = Some(mix),
        }
    }

    /// These settings with the launch flags of one run applied over them ([`Flags`]).
    pub fn with_flags(&self, flags: &Flags) -> Settings {
        let mut s = self.clone();
        if let Some(p) = &flags.midi_port {
            s.midi_port = Some(p.clone());
        }
        if let Some(c) = flags.global_channel {
            s.global_channel = c;
        }
        if flags.single_channel {
            s.midi_mode = MidiMode::Single;
        }
        if flags.synth_input_off {
            s.synth_input = None;
        } else if flags.synth_input_device.is_some() || flags.synth_input_channel.is_some() {
            let base = s.synth_input.clone().unwrap_or_default();
            s.synth_input = Some(AudioInput {
                device: flags.synth_input_device.clone().or(base.device),
                channel: flags.synth_input_channel.unwrap_or(base.channel),
            });
        }
        if let Some(d) = &flags.mic_input_device {
            let channel = flags.mic_input_channel.or(s.mic_input.as_ref().map(|m| m.channel)).unwrap_or(1);
            s.mic_input = Some(AudioInput { device: Some(d.clone()), channel });
        }
        if let Some(d) = &flags.presets_dir {
            s.presets_dir = Some(d.clone());
        }
        if let Some(p) = flags.mcp_port {
            s.mcp_port = p;
        }
        if let Some(t) = flags.tool_profile {
            s.tool_profile = t;
        }
        if let Some(mb) = flags.disk_budget_mb {
            s.disk_budget_mb = Some(mb);
        }
        if let Some(dirs) = &flags.save_dirs {
            s.save_dirs.clone_from(dirs);
        }
        s
    }

    /// The disk budget in bytes.
    pub fn disk_budget_bytes(&self) -> u64 {
        self.disk_budget_mb.unwrap_or(DEFAULT_DISK_BUDGET_MB).saturating_mul(1024 * 1024)
    }
}

/// The launch flags of one run that stand for a setting, and the environment variables that do.
/// One given wins over the file for that run, and the file is not written. One left out is `None`
/// (or false), so the file's value holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flags {
    /// `--midi-port`.
    pub midi_port: Option<String>,
    /// `--global-channel`, 1 to 16.
    pub global_channel: Option<u8>,
    /// `--single-channel`.
    pub single_channel: bool,
    /// `--no-audio-hub`: no synth input opens at launch.
    pub synth_input_off: bool,
    /// `--audio-input`.
    pub synth_input_device: Option<String>,
    /// `--audio-channel`, 1-based.
    pub synth_input_channel: Option<u16>,
    /// `--mic-input`.
    pub mic_input_device: Option<String>,
    /// `--mic-channel`, 1-based; only with `--mic-input`.
    pub mic_input_channel: Option<u16>,
    /// `--presets-dir`.
    pub presets_dir: Option<PathBuf>,
    /// `--port`.
    pub mcp_port: Option<u16>,
    /// `--tools`, else PS3300_TOOLS.
    pub tool_profile: Option<ToolList>,
    /// PS3300_DISK_BUDGET_MB.
    pub disk_budget_mb: Option<u64>,
    /// PS3300_SAVE_DIRS.
    pub save_dirs: Option<Vec<PathBuf>>,
}

impl Flags {
    /// The keys of the settings these flags set for the run, in [`FIELDS`] order.
    pub fn keys(&self) -> Vec<&'static str> {
        let set = |key: &'static str| match key {
            "midi_port" => self.midi_port.is_some(),
            "global_channel" => self.global_channel.is_some(),
            "midi_mode" => self.single_channel,
            "synth_input" => self.synth_input_off || self.synth_input_device.is_some() || self.synth_input_channel.is_some(),
            "mic_input" => self.mic_input_device.is_some(),
            "presets_dir" => self.presets_dir.is_some(),
            "mcp_port" => self.mcp_port.is_some(),
            "tool_profile" => self.tool_profile.is_some(),
            "disk_budget_mb" => self.disk_budget_mb.is_some(),
            "save_dirs" => self.save_dirs.is_some(),
            _ => false,
        };
        FIELDS.iter().map(|f| f.key).filter(|k| set(k)).collect()
    }
}

/// A key the file held that was not loaded, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dropped {
    pub key: String,
    pub why: String,
    /// The original JSON value, for the file alone. Keep it out of serialized diagnostics.
    #[serde(skip)]
    raw: String,
}

/// The settings file as read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Loaded {
    pub settings: Settings,
    /// Each key that was not loaded: unknown to this version, or a value it cannot take.
    pub dropped: Vec<Dropped>,
    /// Whether the file was there. A first launch has none.
    pub found: bool,
}

/// The settings a file's text holds, read leniently: each top-level key this version does not
/// know, and each whose value it cannot take, is set aside verbatim, and the rest load over the
/// defaults. Text that is not a JSON object is the error.
pub fn parse_lenient(text: &str) -> Result<(Settings, Vec<Dropped>), String> {
    let map: BTreeMap<String, &RawValue> = serde_json::from_str(text)
        .map_err(|e| if e.is_data() { "not a JSON object".into() } else { format!("not JSON: {e}") })?;
    let mut settings = Settings::default();
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for (key, &raw) in &map {
        let why = if field(key).is_none() {
            "this version has no such setting".into()
        } else {
            let entry = (key.as_str(), raw);
            let trial = MapDeserializer::new(kept.iter().copied().chain([entry]));
            match Settings::deserialize(trial).map_err(|e| e.to_string()).and_then(|s| s.check().map(|()| s)) {
                Ok(valid) => {
                    settings = valid;
                    kept.push(entry);
                    continue;
                }
                Err(why) => why,
            }
        };
        dropped.push(Dropped { key: key.clone(), why, raw: raw.get().to_owned() });
    }
    Ok((settings, dropped))
}

/// The settings file at `path`. No file is the defaults with `found` false. A file that cannot be
/// read, or holds no JSON object, is the error; the caller runs on the defaults and says so.
pub fn load(path: &Path) -> Result<Loaded, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let (settings, dropped) = parse_lenient(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Loaded { settings, dropped, found: true })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Loaded::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Merge only at the file boundary. Unknown keys are absent from both typed settings. A rejected
/// known key reads as its fallback until the caller supplies a different valid value.
fn settings_text(loaded: &Loaded, settings: &Settings) -> serde_json::Result<String> {
    let text = serde_json::to_string_pretty(settings)?;
    if loaded.dropped.is_empty() {
        return Ok(text);
    }
    let original = serde_json::to_string_pretty(&loaded.settings)?;
    let before: BTreeMap<String, &RawValue> = serde_json::from_str(&original)?;
    let mut after: BTreeMap<String, &RawValue> = serde_json::from_str(&text)?;
    for d in &loaded.dropped {
        if before.get(&d.key).map(|v| v.get()) == after.get(&d.key).map(|v| v.get()) {
            after.insert(d.key.clone(), serde_json::from_str(&d.raw)?);
        }
    }
    serde_json::to_string_pretty(&after)
}

/// Write `settings` to `path` as pretty JSON, creating its folder. Keep ignored values from the
/// existing file and refuse to overwrite an unreadable file. The file is replaced whole.
pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    save_if(path, settings, || Ok(()))
}

/// Check the caller's authority after the file has been written and
/// synced, immediately before replacing the current settings.
pub fn save_if(path: &Path, settings: &Settings, publish: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    settings.check()?;
    let text = settings_text(&load(path)?, settings).map_err(|e| e.to_string())? + "\n";
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    crate::save_jail::write_replacing_if(path, text.as_bytes(), || publish().map_err(std::io::Error::other))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the calling test's own.
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = crate::test_dir::fresh(&format!("settings-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Every setting round-trips through the file: what is saved is what loads, and nothing is
    /// dropped. Each field is moved off its default, so a field the save leaves out reads back
    /// as its default and fails here. Seen failing with save_dirs left out of the known keys: the
    /// load dropped it and read the two folders back as none.
    #[test]
    fn every_setting_round_trips_through_the_file() {
        let dir = temp_dir("round-trip");
        let path = dir.join("nested").join(FILE_NAME);
        let s = Settings {
            midi_port: Some("PS-3300 Port 2".into()),
            global_channel: 7,
            midi_mode: MidiMode::Single,
            synth_input: Some(AudioInput { device: Some("Scarlett".into()), channel: 2 }),
            mic_input: Some(AudioInput { device: Some("MacBook".into()), channel: 1 }),
            echo_cancel: EchoCancel { preset: EchoPreset::BigRoom, amount_pct: 60, longest_ms: 300, learning: EchoLearning::Fast },
            sing_chords: SingChords::Quick,
            sing_pitch: SingPitch::Corrected,
            sing_key: SingKey { tonic: Tonic::Fs, scale: SingScale::Minor },
            sing_meter: SingMeter { beats: 3, bpm: 96 },
            talkbox_panels: 2,
            sloppy: Sloppy { on: true, amount_pct: 35, seed: 7 },
            stage_character: "chirper".into(),
            record_mic: true,
            hear_vocoder: false,
            vocoder_output: Some("Scarlett".into()),
            vocoder_character: VocoderCharacter::Giant,
            vocoder_mix: Some(VoiceMix { size: -40, machine: 70, ..Default::default() }),
            vocoder_voices: vec![SavedVoice { name: "Bright".into(), mix: VoiceMix { words: 80, breath: 10, ..Default::default() } }],
            loop_level_db: -6.0,
            output_delays_ms: BTreeMap::from([("Scarlett".into(), 12.5)]),
            call_output: CallOutput { on: true, device: Some("PS-3300 Call".into()), voice_mix: 0.25, level: 0.5 },
            presets_dir: Some(dir.join("presets")),
            mcp_port: 3311,
            tool_profile: ToolList::Core,
            disk_budget_mb: Some(512),
            save_dirs: vec![dir.join("a"), dir.join("b")],
        };
        save(&path, &s).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(back, Loaded { settings: s.clone(), dropped: Vec::new(), found: true });
        let fields: Vec<String> = serde_json::to_value(&s).unwrap().as_object().unwrap().keys().cloned().collect();
        let mut keys: Vec<String> = FIELDS.iter().map(|f| f.key.to_string()).collect();
        keys.sort();
        assert_eq!(fields, keys, "FIELDS names every setting the file keeps");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_keeps_newer_values_in_the_file_only_until_their_setting_changes() {
        let dir = temp_dir("rollback");
        let path = dir.join(FILE_NAME);
        let voices = r#"[{"name":"Future", "mix":{"next_spread":true,"size":23}}]"#;
        let future = r#"{"levels": [null, 1.2345678901234567890123, 2e+06], "name":"\u0041"}"#;
        let original = format!(r#"{{"vocoder_voices":{voices},"future":{future},"mcp_port":0,"global_channel":7}}"#);
        std::fs::write(&path, original).unwrap();
        let mut loaded = load(&path).unwrap();
        assert_eq!(loaded.settings, Settings { global_channel: 7, ..Default::default() });
        assert_eq!(loaded.dropped.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(), ["future", "mcp_port", "vocoder_voices"]);
        assert!(!serde_json::to_string(&loaded.dropped).unwrap().contains("Future"));

        loaded.settings.global_channel = 9;
        save_if(&path, &loaded.settings, || Ok(())).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains(voices), "{saved}");
        assert!(saved.contains(future), "{saved}");
        assert_eq!(load(&path).unwrap(), loaded);

        // A real edit to a rejected key supersedes only that key's original value.
        loaded.settings.mcp_port = 4321;
        save(&path, &loaded.settings).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(back.settings, loaded.settings);
        assert_eq!(back.dropped.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(), ["future", "vocoder_voices"]);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains(voices) && saved.contains(future), "{saved}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rollback_refuses_to_replace_a_file_it_cannot_read_as_settings() {
        let dir = temp_dir("rollback-malformed");
        let path = dir.join(FILE_NAME);
        for original in ["[]", r#"{"future": "#] {
            std::fs::write(&path, original).unwrap();
            assert!(save(&path, &Settings::default()).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancelling_after_sync_keeps_the_original_settings_file() {
        let dir = temp_dir("cancel-publish");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"future":1234567890123456789012345}"#).unwrap();
        let mut s = load(&path).unwrap().settings;
        let before = std::fs::read(&path).unwrap();
        s.output_delays_ms.insert("Phones".into(), 32.);
        let result = save_if(&path, &s, || {
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            assert_eq!(std::fs::read(&path).unwrap(), before);
            let part = std::fs::read_dir(&dir).unwrap().map(|file| file.unwrap().path()).find(|p| p != &path).unwrap();
            assert!(std::fs::read_to_string(&part).unwrap().contains("1234567890123456789012345"));
            assert_eq!(load(&part).unwrap().settings, s);
            Err("timing stopped".into())
        });
        assert!(result.unwrap_err().contains("timing stopped"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// No file is a first launch: the defaults, with `found` false. The defaults match what the
    /// program did with no flag before the file existed.
    #[test]
    fn no_file_is_the_defaults_and_says_so() {
        let dir = temp_dir("none");
        let loaded = load(&dir.join(FILE_NAME)).unwrap();
        assert!(!loaded.found && loaded.dropped.is_empty());
        let d = loaded.settings;
        assert_eq!((d.global_channel, d.midi_mode, d.mcp_port, d.tool_profile), (1, MidiMode::Detect, 3300, ToolList::All));
        assert_eq!(d.synth_input, Some(AudioInput { device: None, channel: 1 }), "the synth input opens at launch");
        assert!(d.mic_input.is_none() && d.midi_port.is_none() && d.presets_dir.is_none() && d.save_dirs.is_empty());
        assert_eq!(d.disk_budget_bytes(), 2 * 1024 * 1024 * 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A key this version does not know, and a value out of range, are each dropped and named;
    /// every other setting loads. Text that is no object is an error, not the defaults.
    #[test]
    fn an_unknown_key_or_a_bad_value_is_dropped_and_named_and_the_rest_loads() {
        let text = r#"{"global_channel": 9, "colour": "red", "mcp_port": 0, "mic_input": {"device": "USB", "channel": 2}}"#;
        let (s, dropped) = parse_lenient(text).unwrap();
        assert_eq!(s.global_channel, 9);
        assert_eq!(s.mic_input, Some(AudioInput { device: Some("USB".into()), channel: 2 }));
        assert_eq!(s.mcp_port, DEFAULT_MCP_PORT, "a bad value keeps the default");
        let names: Vec<&str> = dropped.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(names, ["colour", "mcp_port"]);
        assert!(dropped[0].why.contains("no such setting") && dropped[1].why.contains("not a port"), "{dropped:?}");
        assert!(parse_lenient("[1, 2]").is_err());
        assert!(parse_lenient("{\"global_channel\": ").is_err());
    }

    /// Values set by hand run only under custom, and one out of range is dropped and named. Seen
    /// failing with `runs` reading the hand-set values under every preset.
    #[test]
    fn echo_cancelling_runs_its_preset_and_keeps_the_hand_set_values() {
        let by_hand = EchoCancel { preset: EchoPreset::Custom, amount_pct: 40, longest_ms: 320, learning: EchoLearning::Slow };
        assert_eq!(by_hand.runs(), (Some(40), 320, EchoLearning::Slow));
        assert_eq!(EchoCancel { preset: EchoPreset::Auto, ..by_hand }.runs(), (None, 150, EchoLearning::Normal));
        assert_eq!(EchoCancel { preset: EchoPreset::Headphones, ..by_hand }.runs().0, Some(0));
        let (s, dropped) = parse_lenient(r#"{"echo_cancel": {"preset": "custom", "longest_ms": 900}}"#).unwrap();
        assert_eq!(s.echo_cancel, EchoCancel::default());
        assert!(dropped[0].why.contains("longest_ms 900 is not 50 to 400"), "{dropped:?}");
    }

    /// A flag given wins over the file for the run; a flag left out leaves the file's value.
    #[test]
    fn a_flag_wins_over_the_file_and_one_left_out_does_not() {
        let file = Settings {
            global_channel: 5,
            midi_port: Some("Port A".into()),
            synth_input: Some(AudioInput { device: Some("Scarlett".into()), channel: 2 }),
            mic_input: Some(AudioInput { device: Some("USB Mic".into()), channel: 3 }),
            ..Settings::default()
        };
        assert_eq!(file.with_flags(&Flags::default()), file, "no flag changes nothing");
        let run = file.with_flags(&Flags { global_channel: Some(2), synth_input_channel: Some(1), ..Flags::default() });
        assert_eq!(run.global_channel, 2);
        assert_eq!(run.synth_input, Some(AudioInput { device: Some("Scarlett".into()), channel: 1 }), "the device stays the file's");
        assert_eq!(run.midi_port.as_deref(), Some("Port A"));
        let off = file.with_flags(&Flags { synth_input_off: true, mic_input_device: Some("MacBook".into()), single_channel: true, ..Flags::default() });
        assert_eq!(off.synth_input, None);
        assert_eq!(off.mic_input, Some(AudioInput { device: Some("MacBook".into()), channel: 3 }), "the file's channel with the flag's device");
        assert_eq!(off.midi_mode, MidiMode::Single);
        let flags = Flags { global_channel: Some(2), mcp_port: Some(4000), ..Flags::default() };
        assert_eq!(flags.keys(), ["global_channel", "mcp_port"]);
    }
}
