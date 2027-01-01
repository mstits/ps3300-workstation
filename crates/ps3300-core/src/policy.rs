//! Policies: small declarative programs that turn live inputs into patch moves, run at 100 Hz.
//!
//! A policy is a list of rules. Each rule reads one input (a voice feature from the hub's mic,
//! the keys held on the synth's own keyboard, or the time since the start), smooths it with a
//! one-pole filter, maps it to one patch field on one or more panels (in knob units, or in the
//! field's physical unit through its measured curve in `curves`), and sends a new 7-bit value
//! only when the value has moved by the rule's hysteresis and the field's rate limit allows.
//!
//! A policy may also hold up to `MAX_SWITCHES` switches and mirror the keyboard. A switch reads
//! an input with two thresholds and a hold time; while on it sets a sparse panel patch (switch
//! and selector fields included, such as sg_mod_on and mg1_waveform) and holds a set of notes,
//! and when it turns off it puts back what it set and releases them. A rule can act only while a
//! switch is on, or only while it is off, so two rules can take turns on one field. Mirroring
//! plays the keys held on the synth's keyboard as notes on other panels. Held notes sound for the
//! whole run, so a rule on a volume can open them with no switch in the path. Every note a run
//! holds, mirrored, switched or held, counts against `MAX_NOTES`.
//!
//! A rule may carry a duck: a gain from a second input, with its own attack and release, that
//! scales the rule's value toward the low end of its range (voice mode ducks the vowel panels by
//! the consonant level).
//!
//! A rule may carry a motion (`motion`): the engine's own movement added to the rule's value,
//! whose speed and size the voice or the keys can drive.
//!
//! A policy may let the keys speak while no voice does (`key_voice`): its rules then read the
//! voice the keys make in place of the mic's, and nothing else about them changes.
//!
//! The language is not Turing-complete: no expressions, no loops, no state beyond each rule's
//! smoothed value, duck gain and motion, the last value each output sent, each switch's state and the
//! notes sounding.
//! A policy holds at most `MAX_RULES` rules and `MAX_OUTPUTS` outputs, and one tick evaluates
//! every switch and every rule once, so a tick sends at most `Policy::most_ccs_per_tick` CCs and
//! holds at most `MAX_NOTES` notes.
//!
//! The speaker saver is part of every policy. A policy runs only while the saver is on, every
//! value it writes goes through it, and an output on a mixer channel volume is capped by the
//! saver here too, so the value the policy remembers as sent is the value the synth received.
//!
//! Time is passed in, so a policy is tested without waiting. The runner in `ps3300-mcp` reads
//! the inputs and writes the CCs.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cc::{NOTE_MAX, NOTE_MIN, mixer, panel};
use crate::codec::{Codec, bipolar_to_cc, cc_to_bipolar};
use crate::curves::{self, Curve, Interp, volume_under};
use crate::hardware::{CcTarget, HardwarePatch};
use crate::key_voice::{Around, KeyLead, KeyVoice, Said};
use crate::motion::{MotionDrive, MotionShape, MotionState, RuleMotion};
use crate::phrase::{Hands, LivePhrase, Phrase, PhraseMove, PhraseRun};
use crate::run_tick::{Decided, Mode, WEIRD_KNOBS, WEIRD_SPEEDS};
use crate::push::{self, Layer, Pushed};
use crate::safety::{CAP_SINGLE, CAP_STACKED, SafetyLimiter};
use crate::strike::{RuleStrike, Sloppy, StrikeShape, Struck};
use crate::semantic::{FieldInfo, MIXER_FIELDS, PANEL_FIELDS, PartialMixerParams, PartialPanelParams, PartialSemanticPatch, SemanticPatch};
use crate::settings::{DEFAULT_TALKBOX_PANELS, SingChords, SingKey, SingMeter, SingPitch, SingScale, Singing, Tonic, VocoderCharacter};
use crate::voice_mix::{DIALS, Like, VoiceMix};
use crate::voice_match::{Deeper, ENVELOPE_POINTS, Envelope, MatchLook, MatchSent, PanelSet, VoiceMatch};
use crate::voice_trim::{Heard, InputTrim};

mod gesture;
mod kept;
mod phrase;
mod under;
pub mod witness;

pub use gesture::{GestureMove, GestureShape, GestureStart, LiveGesture, PolicyGesture, falls_after_strikes, falls_short};
pub use kept::KeptBefore;
pub use phrase::PolicyPhrase;

/// Evaluations per second.
pub const TICK_HZ: f64 = 100.0;
/// Most rules in one policy.
pub const MAX_RULES: usize = 32;
/// Most outputs (a rule's field on each of its panels) in one policy: under the 35 CCs the
/// worker sends per 10 ms tick, so one tick of a policy's rules fits one flush in multi-channel
/// mode. Sing uses all 33.
pub const MAX_OUTPUTS: usize = 33;
/// Smoothing time constants allowed, ms.
pub const SMOOTHING_MS: (f32, f32) = (0.0, 5000.0);
pub const DEFAULT_SMOOTHING_MS: f32 = 20.0;
/// Hysteresis allowed, in 7-bit steps: at least one, so a value sitting on a rounding boundary
/// cannot flip between two CCs.
pub const HYSTERESIS_STEPS: (f32, f32) = (1.0, 16.0);
pub const DEFAULT_HYSTERESIS_STEPS: f32 = 1.0;
/// CCs per second allowed on one output.
pub const RATE_HZ: (f32, f32) = (1.0, 100.0);
pub const DEFAULT_RATE_HZ: f32 = 50.0;
/// Voice gate allowed and its default, dBFS: under it the formants and the pitch read as absent.
pub const VOICE_GATE_DBFS: (f32, f32) = (-100.0, 0.0);
pub const DEFAULT_VOICE_GATE_DBFS: f32 = -50.0;
/// A send is allowed this much early, seconds, so tick jitter does not halve a rate.
const RATE_SLACK_S: f64 = 0.001;
/// An input absent for longer than this, seconds, starts its smoothing again from its next value.
const GAP_RESET_S: f64 = 0.1;
/// `PolicyInput::KeyRateHz` counts the presses of the last this many seconds.
pub const KEY_RATE_WINDOW_S: f64 = 2.0;
/// Factory policies, by name. The window's Stage switch runs all of them but chirp_voice, which
/// has no button there (`stage_mode` gives none for it; `factory_at` does).
pub const FACTORY: [&str; 9] = ["talkbox", "match", "voice", "sing", "robot", "chirp", "chirp_voice", "weird", "vocoder"];
/// Most switches in one policy. Sing uses all 3: the hiss, head voice and fry.
pub const MAX_SWITCHES: usize = 3;
/// Most keys one switch plays.
pub const MAX_SWITCH_KEYS: usize = 16;
/// Most notes a run holds sounding at once, mirrored and switched together. Past it the lowest
/// keys win and the rest are counted in the report as capped.
pub const MAX_NOTES: usize = 32;
/// Hold time allowed on a switch, ms: a switch stays in a state at least this long.
pub const SWITCH_HOLD_MS: (f32, f32) = (0.0, 2000.0);
pub const DEFAULT_SWITCH_HOLD_MS: f32 = 50.0;
/// A run's held notes start this far in, seconds: past two of the worker's 10 ms flushes, so the
/// setup applied just before the first tick (a volume at 0 among it) is on the wire before them.
pub const HELD_NOTES_AFTER_S: f64 = 0.02;
/// Band edges allowed on a `voice_band_dbfs` rule, Hz.
pub const BAND_HZ: (f32, f32) = (20.0, 24_000.0);
/// The velocity the synth's own keyboard sends whatever the touch, and the default for a policy's
/// notes.
pub const KEYBOARD_VELOCITY: u8 = 64;

/// What a rule reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PolicyInput {
    /// First formant of the voice on the mic, Hz. Absent while unvoiced or under the voice gate.
    /// In a policy with sung_notes, F1 to F3 are absent too while the sung pitch or the note
    /// sounding stands at or over `SUNG_VOWEL_CEILING_MIDI`, where the reading finds a harmonic,
    /// not the vowel: a rule on them keeps the vowel it read lower down.
    VoiceF1Hz,
    /// Second formant, Hz. Absent while unvoiced or under the voice gate.
    VoiceF2Hz,
    /// Third formant, Hz. Absent while unvoiced, under the gate, or not found.
    VoiceF3Hz,
    /// Strongest 1100 to 2500 Hz line in voiced sound. Absent under the gate or in a weak band.
    VoiceUpperPeakHz,
    /// Voiced power from 1500 to 3000 Hz relative to 900 to 1500 Hz, dB.
    VoiceVowelBalanceDb,
    /// Low, middle or high voiced balance, shared by linked resonators.
    VoiceVowelPosition,
    /// Level of the mic, dBFS RMS over the newest 20 ms. Absent only when no mic is open.
    VoiceLevelDbfs,
    /// Sung pitch as a fractional MIDI note. Absent while unvoiced or under the gate.
    VoicePitchMidi,
    /// Sung pitch, Hz. Absent while unvoiced or under the gate.
    VoicePitchHz,
    /// How far the sung pitch stands from the note sung_notes has sounding, cents: above it is
    /// positive. On fine_cents, from [-100, 100] to [-100, 100], the synth bends with the voice.
    /// A pitch read an octave off counts in the note's own octave. Needs sung_notes. Absent with no
    /// sung note sounding, and over 150 cents away, where the pitch is on its way to another note.
    VoicePitchOffCents,
    /// voice_pitch_off_cents, read as 0 while an ornament holds the chord (`SungNotes::ornament_ms`):
    /// on fine_cents the chord's other panels stay on the note the ornament holds, while a panel
    /// that reads voice_pitch_off_cents carries the trill or run. Needs sung_notes. Absent where
    /// voice_pitch_off_cents is.
    VoiceChordOffCents,
    /// Duration of the last finished sung note in ms, from onset to last reading. Moves within
    /// a line count as one note. Needs sung_notes. Absent until the first stop, then held until
    /// the next stop so each new note can take its shape from the previous one.
    VoiceNoteMs,
    /// The note length a sung note's attack should follow, ms: voice_note_ms, or 0 when a
    /// consonant burst comes before the note (a "d", "t", "k" or "s": a tick within the last
    /// `SUNG_BURST_MS` whose consonant reading stands within `SUNG_BURST_DB` of its own level, no
    /// more than `SUNG_BURST_SPAN_DB` under the voice's level now). The reading is the frame's
    /// `burst_dbfs`, floored only where a pitch is found, so a burst with most of its power low
    /// still counts; the hiss reads voice_consonant_dbfs, which floors that too. While no note sounds it reads
    /// 0 from the burst on, so an attack it sets goes out before the voice starts the note; a
    /// note started from silence keeps what it read at its start until it stops, moves included.
    /// Needs sung_notes. Absent until a note has stopped or a burst comes.
    VoiceAttackMs,
    /// How far the sung pitch moves on the note sounding, cents peak to peak over the last
    /// `SUNG_VIBRATO_WINDOW_S`, each reading taken in the note's octave and readings over 150 cents
    /// away left out: a sung vibrato reads its full swing, a straight tone the tracker's jitter.
    /// Needs sung_notes. Absent with no sung note sounding and until the note (or its last move)
    /// has sounded the whole window.
    VoiceVibratoCents,
    /// How long the note sounding has been sung straight, ms: since it started or moved, or since
    /// its pitch last moved more than `SUNG_STRAIGHT_CENTS` peak to peak over the window
    /// `VoiceVibratoCents` reads. Falls to 0 on the tick a vibrato starts or the note moves.
    /// Needs sung_notes. Absent with no sung note sounding.
    VoiceStraightMs,
    /// The singer's vibrato on its own, cents: the newest pitch reading on the note sounding less
    /// the mean of the window `VoiceVibratoCents` reads, so the wave carries over whatever the key
    /// and the singer's intonation. It reads 0 on a straight tone (the window's peak to peak at or
    /// under `SUNG_STRAIGHT_CENTS`) and on a glide (its readings crossing their mean fewer than
    /// `SUNG_WOBBLE_CROSSINGS` times), and comes in whole at `SUNG_WOBBLE_FULL_CENTS` peak to
    /// peak. 0 with no sung note sounding and until the note has sounded the whole window, so a
    /// rule on fine_cents puts the keys back on their own pitch. Needs sung_notes.
    VoiceWobbleCents,
    /// The sung line's tempo, beats a minute: 60 s over the median of the last `SUNG_TEMPO_NOTES`
    /// times between sung onsets, a new note from silence and a move within a line each counting
    /// as an onset. Needs sung_notes. Absent until `SUNG_TEMPO_NOTES` + 1 notes have started.
    VoiceTempoBpm,
    /// The silence before the sung note, ms: from the last sung reading of the note before to the
    /// onset of this one, 0 for a move within a line. While no note sounds it is the silence so
    /// far, so it climbs through a breath or a phrase's end. Needs sung_notes. Absent before the
    /// first note has stopped.
    VoiceGapMs,
    /// The last sung note's length as the chord's release should follow it, ms: voice_note_ms,
    /// counted no longer than `SUNG_RING_BEATS` beats of voice_tempo_bpm once the line has a tempo,
    /// so a held note in a fast line stays tight and one in a slow line rings. Needs sung_notes.
    /// Absent until a note has stopped, then held until the next one stops.
    VoiceRingMs,
    /// The mic level as a sung chord's volume should follow it, dBFS: after a note of at least
    /// `SUNG_HOLD_FROM_MS`, held at its last sung reading from when the voice stops reading as
    /// sung until the chord's release has run out (the first sung panel's em_release, to -40 dB on
    /// `curves::EM_RELEASE`, counted from the note-off) or the next note starts, so the chord ends
    /// on its own release and not on the voice's fall. The level itself the rest of the time, so a
    /// shorter note stops with the voice. Needs sung_notes.
    VoiceLevelHeldDbfs,
    /// `VoiceLevelHeldDbfs` lifted by the shape of the sung line, dBFS. The note sounding is
    /// measured from the last note held `SUNG_LINE_SETTLE_MS` or longer, so a scoop through a
    /// passing note counts from where it left: reached by a leap of `SUNG_LINE_LEAP_SEMITONES` or
    /// more it reads `SUNG_LINE_LEAP_DB` higher, and standing above that note `SUNG_LINE_RISE_DB`
    /// higher, the two adding. The notes are the ones sung, each pitch rounded to the semitone as
    /// the note starts or moves, not the keys a policy in a key snaps them to, so in C major a
    /// sung C to E flat is a minor third though its chord plays on D. The lift holds while the
    /// note sounds and while its release holds the level, and is 0 for a run's first note and
    /// once the release has run out. Needs sung_notes.
    VoiceLevelLineDbfs,
    /// `VoiceLevelHeldDbfs` against this singer's own loud level, dB: 0 at it, negative under.
    /// The loud level is the `SUNG_LOUD_QUANTILE` of the levels read while a note sounds this
    /// run, never under the note gate plus `SUNG_LOUD_OVER_GATE_DB`, so a swell's loudest lands
    /// at a map's top whatever the mic's gain, and soft singing alone stays under it. Kept by
    /// update_policy while both policies sing, as the register is. Needs sung_notes.
    VoiceLevelHeldOwnDb,
    /// `VoiceLevelHeldOwnDb` lifted by the shape of the line as `VoiceLevelLineDbfs` is, the whole
    /// lift from `SUNG_LIFT_TAPER_DB` under the loud level down and less nearer it, none at it.
    /// Needs sung_notes.
    VoiceLevelLineOwnDb,
    /// The note sung_notes has sounding, as the voice sings it: the sung pitch rounded, before the
    /// transpose and the fold an octave down. Steady through a vibrato or a slide inside the note,
    /// and taken in the note's own octave, where the raw pitch can read an octave off. Needs
    /// sung_notes. Absent with no sung note sounding.
    VoiceSungNote,
    /// Where the note sung_notes has sounding sits in the range this run has sung: 0 at its low
    /// end, 1 at its high end. The range is learned as the run goes, from the 5th to the 95th
    /// percentile of the notes started (`SUNG_REGISTER_QUANTILES`), and is at least an octave
    /// wide about its middle (`SUNG_REGISTER_MIN_SPAN`), so a bass and a soprano each cover the
    /// whole of it. A run starts with no range; update_policy keeps it while both policies sing
    /// and drops it otherwise. Needs sung_notes. Absent with no sung note sounding.
    VoiceSungRegister,
    /// How much brighter this singer's voice runs at the level it reads now than at their usual
    /// level, dB: the slope of the voice's upper-harmonic weight (its power from 2 to 5 kHz over
    /// its power from 50 Hz to 10 kHz, dB) against its level, fitted within each note this run has
    /// sounded and pooled over the notes, times the level less their mean. The slope starts at
    /// `SUNG_BRIGHT_PRIOR_SLOPE` and moves to the singer's own as they sing across a range of
    /// levels, so a voice that brightens steeply as it gets louder reads a wide swing and one that
    /// barely brightens a narrow one. Kept by update_policy while both policies sing, as the
    /// register is. A voice toward head voice reads darker, by up to `HEAD_DARK_DB`. Needs
    /// sung_notes. Absent until the first sung reading.
    VoiceBrightDb,
    /// How breathy the voice reads against this singer's own singing this run, in spreads: the
    /// breath reading (`VoiceAirDb`) less its median over the sung readings this run has heard,
    /// over their interquartile range, plus the cepstral peak prominence's median less its reading
    /// now, over its interquartile range. 0 is the singer's usual; breathy singing reads higher.
    /// Each part is read against the singer's own, so a dark mic or a voice whose air reads low
    /// throughout still moves it, and the two parts cover each other: the air told breathy from
    /// plain in the low voices where the cepstral peak did not, and the cepstral peak in the high
    /// ones where the air did not. Kept by update_policy while both policies sing, as the register
    /// is. Needs sung_notes. Absent with no pitch and until `SUNG_BREATH_WARMUP` sung readings.
    VoiceBreathiness,
    /// How far the voice reads toward falsetto or head voice, in standard deviations: a weighted
    /// sum (`VOICE_HEAD_WEIGHTS`) of the cepstral peak, the spectral tilt and H1-A1, each read
    /// against the line it follows in the pitch (`VoicingFit`), so a high note sung in chest does
    /// not read as head voice for being high. The line starts from 23 singers' plain singing
    /// (`VOICING_PRIOR`), so a take in falsetto from its first note reads as falsetto, and moves
    /// to this singer's own as the run goes on. 0 is plain singing; falsetto reads higher, belt
    /// lower. Breathy singing reads high too, and mixed voice between plain and falsetto, nearer
    /// plain: this does not tell falsetto from breath and has no mark of its own for mixed voice,
    /// which `VoiceBrightDb` plays part of the way dark (`HEAD_DARK_DB`). A switch may read it. 0
    /// in the quiet and away from a pitch (`VOICE_HEAD_HANG_S`).
    VoiceHead,
    /// How deep in fry the voice reads, semitones, `FRY_DEPTH` at most. Pulses that stand apart
    /// `FRY_PULSE_MS` or more read `FRY_DEPTH` with or without a pitch; pulses `FRY_LOW_PULSE_MS`
    /// or more apart read how far the pitch is under C3. 0 with no pulses standing apart, however
    /// low the pitch, and in the quiet. A switch may read it.
    VoiceFry,
    /// The settings whose sound is nearest the voice's own spectrum, found again each tick for all
    /// three panels together (`voice_match`). A rule on reso_1, reso_2, reso_3 or cutoff takes map
    /// follow with no scale and writes each panel its own knob. A rule on ch_volume takes a linear
    /// map from the voice's level against the singer's own loud level, dB (`VoiceLevelOwnDb`), to
    /// the loudest panel's knob, and sets the other panels under it as the match asks; it needs
    /// sung_notes. The match was fitted on a sawtooth with RESONANCE INT 1.0, PEAK 0 and EXPAND 0.
    /// It holds through a consonant or a breath, and is absent until a pitch is first found. No
    /// switch or duck may read it.
    VoiceMatch,
    /// How many keys are held on the synth's own keyboard (it sends them on channel 1 at velocity 64).
    KeysHeld,
    /// Lowest key held on the synth's keyboard, MIDI note. Absent when none is held.
    KeyLowest,
    /// Highest key held on the synth's keyboard, MIDI note. Absent when none is held.
    KeyHighest,
    /// How long the newest key still held on the synth's keyboard has been down, seconds: 0 on
    /// the tick it goes down and 0 with no key held. When the newest key is let go while an older
    /// one stays down, it reads the older one's time. Timed on the run's own clock.
    KeyHeldS,
    /// The step from the key pressed before to the key pressed last, semitones: positive going up,
    /// negative going down, -127 to 127. 0 until two keys have been pressed, and 0 for one key
    /// struck twice. It keeps its value after the keys are let go. Keys that go down on one tick
    /// (a chord) count as pressed from the lowest up.
    KeyIntervalSemitones,
    /// How fast keys are being pressed, presses per second: the presses of the last
    /// `KEY_RATE_WINDOW_S` seconds over that time, so it moves in steps of 0.5 and reads 0 once no
    /// key has gone down for 2 s. Each key of a chord is a press. A key already down when the run
    /// starts counts as pressed on its first tick.
    KeyRateHz,
    /// Seconds since the policy started.
    TimeS,
    /// Level of one band of the mic, dBFS RMS over the newest 20 ms: the rule's `band_hz` gives
    /// its edges. Absent only when no mic is open.
    VoiceBandDbfs,
    /// 1 while the voice reads unvoiced (at or above the gate, no pitch found, at least half its
    /// power above 2 kHz and spread as noise there, not in harmonics: an "s", "sh" or "f"),
    /// else 0. Absent only when no mic is open.
    VoiceUnvoiced,
    /// Power centroid from 2 to 10 kHz, in Hz, higher for "s" than "sh". Absent below the gate.
    VoiceHfCentroidHz,
    /// Power from 5 to 7.9 kHz relative to 3 to 5 kHz, dB. Needs both bands and an open gate, even without pitch.
    VoiceHfBalanceDb,
    /// Consonant level, dBFS: the mic's power above 2.5 kHz times that band's share of its power
    /// from 50 Hz up, from one 20 ms spectrum. An "s" reads about its high band's level; a vowel,
    /// whose power sits low, reads far under its own high band. Continuous, with no switch behind
    /// it. Over the gate it counts only an unvoiced reading (no pitch, half or more of the power
    /// above 2 kHz); any other reads the floor, so a loud vowel never passes for an "s". Read under
    /// the gate too; absent only when no mic is open.
    VoiceConsonantDbfs,
    /// `VoiceLevelDbfs` against this singer's own loud level, dB: 0 at it, negative under, and
    /// pushed further down as the mic falls to the room's own noise. The loud level is
    /// `VoiceLevelHeldOwnDb`'s, with a floor that comes down as the run hears the voice
    /// (`OWN_FLOOR_DROP_DB`); the noise is learned from the ticks with no voice (`RoomNoise`). So a
    /// map on it spans a voice's dynamics whatever the mic's gain, and shuts between phrases in a
    /// room whose noise stands over the voice gate. It holds nothing: it follows the voice down.
    /// Needs sung_notes. A switch or a duck may read it. Absent only when no mic is open.
    VoiceLevelOwnDb,
    /// `VoiceBandDbfs` against the same loud level, dB, pushed down with the mic's level as
    /// `VoiceLevelOwnDb` is. The rule's `band_hz` gives the band. Needs sung_notes.
    VoiceBandOwnDb,
    /// `VoiceConsonantDbfs` against the same loud level, dB, pushed down the same way: an "s" reads
    /// the same beside the singer's vowels on a hot mic and a quiet one. Needs sung_notes. A switch
    /// or a duck may read it.
    VoiceConsonantOwnDb,
    /// Breath in the voice, dB: the mic's power from 5 to 10 kHz less its power from 2 to 5 kHz,
    /// from one 20 ms spectrum. A sung tone's upper harmonics sit under 5 kHz and a breathy
    /// voice's noise runs on above it, so breathy singing reads higher: 9.0 to 13.9 dB over
    /// standard, loud, soft, straight and belted singing on VocalSet's 20 singers. The vowel moves
    /// it too: /u/ read 4.2 to 13.0 dB over /e/ in the same style there. Absent while no pitch is
    /// found or under the voice gate, so an "s" gives none.
    VoiceAirDb,
    /// Level of the synth's own output as it reaches the hub's synth input, dBFS RMS over the
    /// newest 20 ms. Absent only when no synth input is open. A rule reading the synth hears the
    /// chord the policy itself is playing, so a rule that follows this level closes a loop: keep
    /// it small, and the level guard and the run's own time limit cap what it can do.
    SynthLevelDbfs,
    /// The synth output's loudest partial as a fractional MIDI note, from the same analysis the
    /// sung pitch uses (no formants, since a synth has none). Absent when the level sits under
    /// the voice gate or no synth input is open. A rule reading it hears the chord the policy
    /// itself is playing, so a rule that follows this pitch closes a loop: keep it small, and the
    /// level guard and the run's own time limit cap what it can do.
    SynthPitchMidi,
    /// The synth output's loudest partial, Hz. Absent when the level sits under the voice gate or
    /// no synth input is open.
    SynthPitchHz,
    /// Level of one band of the synth's output, dBFS RMS over the newest 20 ms: the rule's
    /// `band_hz` gives its edges. Absent only when no synth input is open.
    SynthBandDbfs,
    /// Power-weighted mean frequency of the synth's output from 2 to 10 kHz, Hz. High for a
    /// bright, noisy patch, low for a dull one. Absent under the voice gate or when no synth
    /// input is open.
    SynthHfCentroidHz,
}

impl PolicyInput {
    pub fn unit(self) -> &'static str {
        match self {
            Self::VoiceF1Hz | Self::VoiceF2Hz | Self::VoiceF3Hz | Self::VoiceUpperPeakHz | Self::VoicePitchHz | Self::VoiceHfCentroidHz => "Hz",
            Self::VoiceVowelBalanceDb | Self::VoiceHfBalanceDb => "dB",
            Self::VoiceVowelPosition => "0, 1 or 2",
            Self::VoiceLevelDbfs | Self::VoiceBandDbfs | Self::VoiceConsonantDbfs => "dBFS",
            Self::VoicePitchMidi | Self::VoiceSungNote | Self::KeyLowest | Self::KeyHighest => "MIDI note",
            Self::KeysHeld => "keys",
            Self::KeyIntervalSemitones => "semitones",
            Self::KeyRateHz => "presses per second",
            Self::TimeS | Self::KeyHeldS => "s",
            Self::VoiceUnvoiced => "0 or 1",
            Self::VoiceSungRegister => "0 to 1",
            Self::SynthPitchHz | Self::SynthHfCentroidHz => "Hz",
            Self::SynthLevelDbfs | Self::SynthBandDbfs => "dBFS",
            Self::SynthPitchMidi => "MIDI note",
            Self::VoicePitchOffCents | Self::VoiceChordOffCents | Self::VoiceVibratoCents | Self::VoiceWobbleCents => "cents",
            Self::VoiceNoteMs | Self::VoiceAttackMs | Self::VoiceStraightMs | Self::VoiceGapMs | Self::VoiceRingMs => "ms",
            Self::VoiceLevelHeldDbfs | Self::VoiceLevelLineDbfs => "dBFS",
            Self::VoiceTempoBpm => "bpm",
            Self::VoiceAirDb | Self::VoiceBrightDb | Self::VoiceLevelHeldOwnDb | Self::VoiceLevelLineOwnDb => "dB",
            Self::VoiceLevelOwnDb | Self::VoiceBandOwnDb | Self::VoiceConsonantOwnDb => "dB",
            Self::VoiceBreathiness => "interquartile ranges",
            Self::VoiceHead => "standard deviations",
            Self::VoiceFry => "semitones",
            Self::VoiceMatch => "knob",
        }
    }

    /// Whether the input needs the mic.
    pub fn needs_voice(self) -> bool {
        let keys_or_clock = matches!(
            self,
            Self::KeysHeld | Self::KeyLowest | Self::KeyHighest | Self::KeyHeldS | Self::KeyIntervalSemitones | Self::KeyRateHz | Self::TimeS
        );
        !keys_or_clock && !self.needs_synth()
    }

    /// Whether the input needs the hub's synth input open.
    pub fn needs_synth(self) -> bool {
        matches!(
            self,
            Self::SynthLevelDbfs | Self::SynthPitchMidi | Self::SynthPitchHz | Self::SynthBandDbfs | Self::SynthHfCentroidHz
        )
    }

    /// Whether the input reads the rule's own `band_hz`, which a switch and a duck have not.
    pub(crate) fn reads_a_band(self) -> bool {
        matches!(self, Self::VoiceBandDbfs | Self::VoiceBandOwnDb | Self::SynthBandDbfs)
    }

    /// Whether the input is read against the singer's loud level, learned from sung_notes.
    fn reads_own_level(self) -> bool {
        matches!(self, Self::VoiceLevelOwnDb | Self::VoiceBandOwnDb | Self::VoiceConsonantOwnDb)
    }

    /// Whether a motion, or a character's energy or lift, cannot read this input from the tick's
    /// inputs: the runner reads it from its sung notes or its match settings, or it needs a rule's
    /// own band. [`PolicyInput::read`] gives the raw MIDI note for the two cents inputs.
    pub(crate) fn needs_more_than_a_tick(self) -> bool {
        self.from_sung_notes() || self.reads_a_band() || matches!(self, Self::VoiceMatch | Self::VoicePitchOffCents | Self::VoiceChordOffCents)
    }

    /// Frequencies are smoothed in octaves, so a glide sounds even in pitch.
    fn log_scale(self) -> bool {
        self.unit() == "Hz"
    }

    /// Whether the runner reads this input from its sung notes rather than from the frame: the
    /// inputs `read` gives nothing for even with every field of the frame present.
    pub fn from_sung_notes(self) -> bool {
        let full = PolicyInputs {
            voice_window_end_s: None,
            replay_fall_step: None,
            voice_input_lost: false,
            f1_hz: Some(500.0),
            f2_hz: Some(1500.0),
            upper_peak_hz: Some(1750.0),
            vowel_balance_db: Some(-5.0),
            vowel_position: Some(1),
            f3_hz: Some(2500.0),
            level_dbfs: Some(-30.0),
            pitch_midi: Some(60.0),
            keys: vec![60],
            physical_repeats: Vec::new(),
            after_rest: None,
            key_gesture: KeyGesture::default(),
            time_s: 1.0,
            clock: None,
            band_dbfs: vec![-30.0],
            unvoiced: Some(0.0),
            hf_centroid_hz: Some(4000.0),
            hf_balance_db: Some(3.0),
            consonant_dbfs: Some(-60.0),
            burst_dbfs: Some(-60.0),
            hf_share: Some(0.1),
            air_db: Some(-10.0),
            cpp_db: Some(3.0),
            tilt_db: Some(-12.0),
            h1_a1_db: Some(-3.0),
            pulse_ms: None,
            envelope_db: Some([-30.0; ENVELOPE_POINTS]),
            under_gate_midi: None,
            synth_in_mic: false,
            voice_head: Some(0.0),
            voice_fry: Some(0.0),
            voice_own_dbfs: Some(-30.0),
            synth_level_dbfs: Some(-30.0),
            synth_pitch_midi: Some(60.0),
            synth_band_dbfs: vec![-30.0],
            synth_hf_centroid_hz: Some(4000.0),
            push: 0.0,
        };
        self.read(&full, Some(0)).is_none()
    }

    /// The input's value this tick; `band` is the index of a band rule's edges in the policy's
    /// voice band list or synth band list, whichever its source reads.
    pub(crate) fn read(self, i: &PolicyInputs, band: Option<usize>) -> Option<f64> {
        let f = |x: Option<f32>| x.filter(|v| v.is_finite()).map(f64::from);
        match self {
            Self::VoiceF1Hz => f(i.f1_hz).filter(|&v| v > 0.0),
            Self::VoiceF2Hz => f(i.f2_hz).filter(|&v| v > 0.0),
            Self::VoiceF3Hz => f(i.f3_hz).filter(|&v| v > 0.0),
            Self::VoiceUpperPeakHz => f(i.upper_peak_hz).filter(|v| (1100.0..2500.0).contains(v)),
            Self::VoiceVowelBalanceDb => f(i.vowel_balance_db),
            Self::VoiceVowelPosition => i.vowel_position.map(f64::from),
            Self::VoiceLevelDbfs => f(i.level_dbfs),
            // VoicePitchOffCents reads the pitch too: the runner smooths it, then takes the note
            // sounding from it, so a move to a new note is not smeared.
            Self::VoicePitchMidi | Self::VoicePitchOffCents | Self::VoiceChordOffCents => f(i.pitch_midi),
            Self::VoicePitchHz => f(i.pitch_midi).map(|m| 440.0 * ((m - 69.0) / 12.0).exp2()),
            Self::KeysHeld => Some(i.keys.len() as f64),
            Self::KeyLowest => i.keys.iter().min().map(|&k| f64::from(k)),
            Self::KeyHighest => i.keys.iter().max().map(|&k| f64::from(k)),
            Self::KeyHeldS => Some(i.key_gesture.held_s),
            Self::KeyIntervalSemitones => Some(i.key_gesture.interval_semitones),
            Self::KeyRateHz => Some(i.key_gesture.rate_hz),
            Self::TimeS => Some(i.time_s),
            Self::VoiceBandDbfs => f(band.and_then(|b| i.band_dbfs.get(b).copied())),
            Self::VoiceUnvoiced => f(i.unvoiced),
            Self::VoiceHfCentroidHz => f(i.hf_centroid_hz).filter(|&v| v > 0.0),
            Self::VoiceHfBalanceDb => f(i.hf_balance_db),
            Self::VoiceConsonantDbfs => f(i.consonant_dbfs),
            Self::VoiceLevelOwnDb => Some(f(i.level_dbfs)? - i.voice_own_dbfs?),
            Self::VoiceBandOwnDb => Some(f(band.and_then(|b| i.band_dbfs.get(b).copied()))? - i.voice_own_dbfs?),
            Self::VoiceConsonantOwnDb => Some(f(i.consonant_dbfs)? - i.voice_own_dbfs?),
            Self::VoiceAirDb => f(i.air_db),
            Self::VoiceHead => i.voice_head.filter(|v| v.is_finite()),
            Self::VoiceFry => i.voice_fry.filter(|v| v.is_finite()),
            // Only whether there is a spectrum to match: the runner holds the settings themselves.
            Self::VoiceMatch => i.envelope_db.map(|_| 0.0),
            Self::SynthLevelDbfs => f(i.synth_level_dbfs),
            Self::SynthPitchMidi => f(i.synth_pitch_midi),
            Self::SynthPitchHz => f(i.synth_pitch_midi).map(|m| 440.0 * ((m - 69.0) / 12.0).exp2()),
            Self::SynthBandDbfs => f(band.and_then(|b| i.synth_band_dbfs.get(b).copied())),
            Self::SynthHfCentroidHz => f(i.synth_hf_centroid_hz).filter(|&v| v > 0.0),
            // The runner reads these from its sung notes.
            Self::VoiceNoteMs
            | Self::VoiceAttackMs
            | Self::VoiceVibratoCents
            | Self::VoiceStraightMs
            | Self::VoiceWobbleCents
            | Self::VoiceTempoBpm
            | Self::VoiceGapMs
            | Self::VoiceRingMs
            | Self::VoiceLevelHeldDbfs
            | Self::VoiceLevelLineDbfs
            | Self::VoiceLevelHeldOwnDb
            | Self::VoiceLevelLineOwnDb
            | Self::VoiceSungNote
            | Self::VoiceSungRegister
            | Self::VoiceBrightDb
            | Self::VoiceBreathiness => None,
        }
    }
}

/// The playing gesture on the synth's keyboard at one tick, as the key gesture inputs read it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct KeyGesture {
    /// `PolicyInput::KeyHeldS`, seconds.
    pub held_s: f64,
    /// `PolicyInput::KeyIntervalSemitones`.
    pub interval_semitones: f64,
    /// `PolicyInput::KeyRateHz`, presses per second.
    pub rate_hz: f64,
}

/// The presses behind `KeyGesture`, followed from the held-key list tick by tick. All its times
/// are the ticks' own `now_s`, never the wall clock, so a replay reads what the run read. It
/// belongs to the keyboard, not the policy: update_policy keeps it.
#[derive(Debug, Clone, Default)]
struct KeyPresses {
    /// The keys down, oldest press first, each with when it went down, s.
    down: Vec<(u8, f64)>,
    /// The key pressed last and the one pressed before it.
    last: Option<u8>,
    before: Option<u8>,
    /// When each press of the last `KEY_RATE_WINDOW_S` landed, s, oldest first.
    lately: std::collections::VecDeque<f64>,
}

impl KeyPresses {
    /// Take the keys held at `now_s` and read the gesture. A key in `keys` that was not down at
    /// the last step went down now; of several, the lowest first. `keys` gives no order of its
    /// own to go by: the engine keeps its held list sorted.
    fn step(&mut self, now_s: f64, keys: &[u8]) -> KeyGesture {
        self.down.retain(|(k, _)| keys.contains(k));
        let mut pressed: Vec<u8> = keys.iter().copied().filter(|k| !self.down.iter().any(|(d, _)| d == k)).collect();
        pressed.sort_unstable();
        pressed.dedup();
        for k in pressed {
            self.down.push((k, now_s));
            self.before = self.last.replace(k);
            self.lately.push_back(now_s);
        }
        while self.lately.front().is_some_and(|&t| now_s - t >= KEY_RATE_WINDOW_S - RATE_SLACK_S) {
            self.lately.pop_front();
        }
        KeyGesture {
            held_s: self.down.last().map_or(0.0, |&(_, t)| now_s - t),
            interval_semitones: self.before.zip(self.last).map_or(0.0, |(a, b)| f64::from(b) - f64::from(a)),
            rate_hz: self.lately.len() as f64 / KEY_RATE_WINDOW_S,
        }
    }
}

/// A pitch decision window on the replay source clock. No MIDI events or
/// control writes are generated while these observations are consumed.
#[derive(Clone, Copy, Debug)]
pub struct PitchPoint {
    pub step_5ms: u64,
    pub level_dbfs: f32,
    pub midi: Option<f32>,
    pub hf_share: Option<f32>,
}

/// Consecutive observations since the last dispatch, oldest first. An
/// empty slice means no fresh evidence. A gap breaks pitch confirmation.
#[derive(Clone, Copy)]
pub struct PitchBatch<'a> {
    pub points: &'a [PitchPoint],
    pub gap: bool,
}

/// What one tick of the runner read.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PolicyInputs {
    pub f1_hz: Option<f32>,
    pub f2_hz: Option<f32>,
    pub f3_hz: Option<f32>,
    pub upper_peak_hz: Option<f32>,
    pub vowel_balance_db: Option<f32>,
    pub vowel_position: Option<u8>,
    pub level_dbfs: Option<f32>,
    pub pitch_midi: Option<f32>,
    /// Keys held on the synth's own keyboard.
    pub keys: Vec<u8>,
    /// Still held at both reads, with a confirmed full release and fresh
    /// physical press in between. No screen or replay owner on either side.
    #[serde(skip)]
    pub physical_repeats: Vec<u8>,
    /// A press since the last tick that found every key up. `None` too where another keyboard than
    /// the synth's own has a key down.
    #[serde(skip)]
    pub after_rest: Option<crate::phrase::AfterRest>,
    /// What the hands are doing on those keys: `KeyHeldS`, `KeyIntervalSemitones` and `KeyRateHz`.
    /// The runner works it out from `keys` and the tick's time at the start of each tick and sets
    /// it here, over whatever the caller gave.
    pub key_gesture: KeyGesture,
    /// Seconds since the policy started.
    pub time_s: f64,
    /// End of this microphone window on the input's sample clock. Offline features can use tick time.
    #[serde(skip)]
    pub voice_window_end_s: Option<f64>,
    /// Optional short-window corroboration of a falling replay pitch at one
    /// 5 ms source step. Ignored outside the corresponding fresh pitch batch.
    #[serde(skip)]
    pub replay_fall_step: Option<u64>,
    /// The live mic detached this tick. A replacement may already have delivered audio.
    #[serde(skip)]
    pub voice_input_lost: bool,
    /// Where an outside MIDI clock is, while one runs and is followed: the motions keep its beat.
    pub clock: Option<crate::motion::ClockBeat>,
    /// Level of each band in the policy's band list (`Policy::voice_bands`), dBFS.
    pub band_dbfs: Vec<f32>,
    /// 1.0 while unvoiced, 0.0 otherwise.
    pub unvoiced: Option<f32>,
    pub hf_centroid_hz: Option<f32>,
    pub hf_balance_db: Option<f32>,
    pub consonant_dbfs: Option<f32>,
    /// The consonant level before the reader floors it over the gate, dBFS
    /// (`LiveVoiceFrame::burst_dbfs`): what the sung notes read for a burst before a note.
    pub burst_dbfs: Option<f32>,
    /// Share of the mic's power above 2 kHz, 0 to 1, at or above the gate. The sung notes read a
    /// pitch only under `SUNG_UNVOICED_SHARE`.
    pub hf_share: Option<f32>,
    /// Breath over tone, dB (`PolicyInput::VoiceAirDb`). `None` with no pitch or under the gate.
    pub air_db: Option<f32>,
    /// Cepstral peak prominence, dB (`LiveVoiceFrame::cpp_db`): `VoiceBreathiness` reads it.
    /// `None` with no pitch or under the gate.
    pub cpp_db: Option<f32>,
    /// Spectral tilt, dB per octave, and H1-A1, dB (`LiveVoiceFrame::tilt_db`, `h1_a1_db`):
    /// `VoiceHead` reads them. `None` with no pitch or under the gate.
    pub tilt_db: Option<f32>,
    pub h1_a1_db: Option<f32>,
    /// The time between the voice's pulses, ms, where they stand apart (`LiveVoiceFrame::pulse_ms`):
    /// `VoiceFry` reads it, with or without a pitch.
    pub pulse_ms: Option<f32>,
    /// The voice's spectral envelope, dB (`LiveVoiceFrame::envelope_db`): `VoiceMatch` follows it.
    /// `None` with no pitch or under the gate.
    pub envelope_db: Option<Envelope>,
    /// A pitch found under the gate (`LiveVoiceFrame::under_gate_midi`). Only the input trim reads
    /// it: it plays nothing.
    pub under_gate_midi: Option<f32>,
    /// The synth may be in the mic this tick, so the input trim learns nothing from it.
    pub synth_in_mic: bool,
    /// `VoiceHead`, standard deviations, and `VoiceFry`, semitones. The runner reads them from its
    /// own fit at the start of each tick and sets them here, over whatever the caller gave.
    pub voice_head: Option<f64>,
    pub voice_fry: Option<f64>,
    /// What `VoiceLevelOwnDb`, `VoiceBandOwnDb` and `VoiceConsonantOwnDb` read against, dBFS: the
    /// singer's loud level, raised as the mic falls to the room's noise. The runner sets it at the
    /// start of each tick, as it sets `voice_head`; None without sung_notes or a mic.
    pub voice_own_dbfs: Option<f64>,
    /// Level of the synth's own output, dBFS, from the hub's synth input. `None` when no synth
    /// input is open.
    pub synth_level_dbfs: Option<f32>,
    /// The synth output's loudest partial, a fractional MIDI note. `None` under the voice gate.
    pub synth_pitch_midi: Option<f32>,
    /// Level of each band in the policy's synth band list (`Policy::synth_bands`), dBFS.
    pub synth_band_dbfs: Vec<f32>,
    pub synth_hf_centroid_hz: Option<f32>,
    /// How far the person pushes the mode, 0 to 1 (`push`, the module). The runner eases it, and a
    /// policy with no push of its own does nothing with it.
    pub push: f32,
}

/// The unit a linear map's output range is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MapUnit {
    /// The field's own value, as apply_semantic_patch takes it (0 to 1, or -range to +range).
    #[default]
    Knob,
    /// The field's physical unit (Hz or ms), through the curve measured on this unit. Only for
    /// fields with a curve: reso_1 to reso_3, cutoff, em_attack, em_decay, em_release, mg1_freq,
    /// mg2_freq and sg_mod_mg1 (cents of vibrato). The cutoff follows the key, so cutoff in Hz is
    /// read every tick on the lowest key sounding on the panel (the policy's own notes there, and
    /// for LEFT the keys held on the synth's keyboard; a panel with none reads the keyboard's, and
    /// A3, key 57, while nothing sounds): a higher key gets a lower knob for the same Hz.
    Physical,
}

/// How a rule turns its smoothed input into the field's value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PolicyMap {
    /// Straight line from the input range to the output range, held at the ends.
    Linear {
        /// Input values [a, b] that map to the two ends of `to`; a may be above b to invert.
        from: [f32; 2],
        /// Output values [c, d], in `unit`.
        to: [f32; 2],
        /// knob (default) or physical.
        #[serde(default)]
        unit: Option<MapUnit>,
    },
    /// Hz input times `scale` through a Hz field's measured curve.
    Follow {
        /// Multiplier from 0.125 to 8. Default 1, octave up 2.
        #[serde(default)]
        scale: Option<f32>,
    },
    /// Follow F1, F2, F3 or the upper peak via a three-read median before smoothing.
    MedianFollow {
        /// Hz multiplier, 0.125 to 8. Default 1.
        #[serde(default)]
        scale: Option<f32>,
    },
}

/// Which field a rule writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyTarget {
    /// A panel field (reso_1, cutoff, fine_cents, ...; not switches, selectors or the temperament
    /// pots), ch_volume (the mixer volume of each panel listed), or a mixer field (ch1_volume,
    /// sh_clock, geg_attack, ...).
    pub field: String,
    /// Panels 1 (LEFT), 2 (CENTER), 3 (RIGHT) for a panel field or ch_volume; leave out for a
    /// mixer field. Formants live per panel: every key on a panel shares one vowel.
    #[serde(default)]
    pub panels: Option<Vec<u8>>,
}

/// One rule: input, smoothing, map, target and limits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyRule {
    /// Name, unique in the policy. update_policy keeps a rule's smoothed value and last sent CCs
    /// when the new policy has a rule of the same id and input.
    pub id: String,
    /// What the rule reads.
    pub input: PolicyInput,
    /// One-pole smoothing time constant, 0 to 5000 ms. Default 20. Frequencies smooth in octaves.
    #[serde(default)]
    pub smoothing_ms: Option<f32>,
    /// How the smoothed input becomes the field's value.
    pub map: PolicyMap,
    /// The field written, and on which panels.
    pub target: PolicyTarget,
    /// A new CC is sent only once the value has moved this many 7-bit steps from the last one
    /// sent, 1 to 16. Default 1. A volume that reaches 0 is sent whatever the step.
    #[serde(default)]
    pub hysteresis_steps: Option<f32>,
    /// Most CCs per second on each output of this rule, 1 to 100. Default 50.
    #[serde(default)]
    pub max_rate_hz: Option<f32>,
    /// The field's value is held inside [low, high], in knob units. Default the field's whole travel.
    #[serde(default)]
    pub range: Option<[f32; 2]>,
    /// For inputs voice_band_dbfs and synth_band_dbfs only, and needed there: the band's edges
    /// [low, high], Hz, 20 to 24000 (clipped to the input's Nyquist).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_hz: Option<[f32; 2]>,
    /// The rule acts only while this switch is in this state; it holds its outputs otherwise, and
    /// sends at once when its state comes back. Two rules may write one output when both name
    /// the same switch, one for on and one for off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<PolicyWhen>,
    /// A second input that scales the rule's value down toward the low end of its range: whole at
    /// or under `from[0]`, to the low end at or over `from[1]`, linear between, with a fast attack
    /// and a short release. Voice mode ducks LEFT and CENTER by the consonant level, so an "s"
    /// replaces the tone. Continuous, so it cannot chatter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<PolicyDuck>,
    /// The engine's own movement, added to the mapped value after the smoothing: sine, steps, glide,
    /// chop or chaos, at a rate and a depth the voice or the keys can drive. For a knob that only
    /// moves, map time_s to the middle of its range at both ends. max_rate_hz limits what reaches the
    /// synth, so raise it for a fast motion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<RuleMotion>,
    /// A one-shot move added to the value each time a key goes down on the synth's keyboard: fall,
    /// rise, blip, wobble, or any, where the key pressed picks the shape. It acts while the rule
    /// does, so put it on a rule that reads time_s, or one a switch on keys_held turns on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike: Option<RuleStrike>,
}

/// A rule's duck: a gain from 1 down to 0 read from a second input, applied to the rule's value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyDuck {
    /// What the duck reads, unsmoothed; the attack and release shape the gain.
    pub input: PolicyInput,
    /// Input values [a, b]: the gain is 1 at a and 0 at b, held at the ends; a may be above b.
    pub from: [f32; 2],
    /// Time for the gain to fall from 1 to 0 at most, 0 to 1000 ms. Default 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_ms: Option<f32>,
    /// Time for the gain to rise from 0 to 1 at most, 0 to 5000 ms. Default 35.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_ms: Option<f32>,
}

/// A duck's attack and release allowed, ms, and their defaults.
pub const DUCK_ATTACK_MS: (f32, f32) = (0.0, 1000.0);
pub const DUCK_RELEASE_MS: (f32, f32) = (0.0, 5000.0);
pub const DEFAULT_DUCK_ATTACK_MS: f32 = 5.0;
pub const DEFAULT_DUCK_RELEASE_MS: f32 = 35.0;

/// A rule's gate: the switch it follows and the state it acts in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyWhen {
    /// A switch's id in this policy.
    pub switch: String,
    /// true: act while the switch is on; false: while it is off.
    pub on: bool,
}

/// Keys held on the synth's own keyboard (channel 1) played as notes on other panels while the
/// policy runs, so every panel listed plays them. Released when the key is, and when the run
/// stops however it stops.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MirrorKeys {
    /// Panels 2 (CENTER) and 3 (RIGHT); LEFT already plays the keyboard. Needs the synth in
    /// multi-channel mode, where each panel has its own channel.
    pub panels: Vec<u8>,
    /// Note-on velocity, 1 to 127. Default 64, what the keyboard sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<u8>,
    /// true: mirror only on a multi-channel synth. In single-channel mode the keyboard already
    /// plays every panel, so nothing is mirrored and the policy does not need multi-channel mode
    /// for this. Default false: the mirror needs multi-channel mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi_channel_only: Option<bool>,
}

/// Notes a switch holds while it is on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SwitchNotes {
    /// Panel 1 to 3 that plays them. While the switch is on, keys mirrored onto this panel and its
    /// voice of the sung chord are released there, so the switch's notes replace them.
    pub panel: u8,
    /// MIDI keys on the keyboard, 48 to 96, at most 16, each once. The switch a character performs
    /// by (`character.when`) may leave them out: it then holds that character's home key, the one
    /// its recordings sound on as recorded, and the plan's `character_by_switch` names it. Every
    /// other list needs a key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<u8>,
    /// Note-on velocity, 1 to 127. Default 64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<u8>,
}

/// A two-state output: while its smoothed input is at or above `on_at` it turns on, applying
/// its patch (switches and selectors included) and holding its notes; once at or under `off_at`
/// it turns off, putting back what the patch moved and releasing the notes. `on_at` above
/// `off_at` and `hold_ms` keep it from chattering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicySwitch {
    /// Name, unique among the switches; rules name it in `when`.
    pub id: String,
    /// What it reads.
    pub input: PolicyInput,
    /// One-pole smoothing time constant, 0 to 5000 ms. Default 20.
    #[serde(default)]
    pub smoothing_ms: Option<f32>,
    /// Turns on at or above this smoothed value.
    pub on_at: f32,
    /// Turns off at or under this smoothed value; below on_at.
    pub off_at: f32,
    /// Stays in a state at least this long after a change, 0 to 2000 ms. Default 50.
    #[serde(default)]
    pub hold_ms: Option<f32>,
    /// Wait for 0 to 2000 ms of smoothed input at or below off_at before note-off.
    /// Missing reads restart the wait. Default 0.
    /// Notes only, no patch or character, release_ms zero or omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_ms: Option<f32>,
    /// Keep the switch on 0 to 2000 ms after off_at. Default 0.
    /// Notes stop at off_at and restart at on_at during this tail.
    /// A character's switch (character.when) keeps its
    /// notes down throughout the tail instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_ms: Option<f32>,
    /// Panel fields set while on, any field but the temperament pots (switches such as sg_mod_on
    /// and selectors such as mg1_waveform included); no mixer fields. No rule may write them but
    /// one gated to rest while this switch is on (`when` with on false): the switch puts back
    /// what that rule left, and the rule goes on from there.
    #[serde(default)]
    pub patch: PartialSemanticPatch,
    /// Notes held while on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<SwitchNotes>,
}

/// A policy as an assistant writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicySpec {
    /// Name, 1 to 60 characters.
    pub name: String,
    /// What it does, for the person at the workstation.
    #[serde(default)]
    pub description: Option<String>,
    /// Voice formants and pitch read as absent under this mic level, -100 to 0 dBFS. Default -50.
    #[serde(default)]
    pub voice_gate_dbfs: Option<f32>,
    /// A sparse patch applied once when the policy starts, as one undoable edit (the talkbox sets
    /// RESONANCE INT here).
    #[serde(default)]
    pub setup: Option<PartialSemanticPatch>,
    /// 1 to 32 rules, evaluated in order every 10 ms. None are needed beside a phrase or a gesture.
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
    /// Keys held on the synth's keyboard, played on other panels too while the policy runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror_keys: Option<MirrorKeys>,
    /// At most 3 switches, each evaluated before the rules every 10 ms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switches: Vec<PolicySwitch>,
    /// Notes held for the whole run, from 20 ms in until it stops however it stops, whatever the
    /// voice does: a sound kept armed behind a volume a rule moves. Keys mirrored onto the same
    /// panel play beside them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_notes: Option<SwitchNotes>,
    /// Notes that follow the sung pitch: the pitch rounded to a key plays a chord, one voice per
    /// panel, with no key held. Sing mode plays a triad here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sung_notes: Option<SungNotes>,
    /// Cents from equal temperament every TEMPERAMENT pot of each panel sounds for the run, LEFT,
    /// CENTER, RIGHT, -100 to 100: one constant per panel, so a chord whose intervals are fixed
    /// per panel sounds pure on any root. Planned through the panel's pot law and its tuning
    /// calibration as set_microtuning plans cents to sound, applied once at the start, and put
    /// back with every other field however the run stops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_detune_cents: Option<[f32; 3]>,
    /// Lay the voice on the synth's sound in software while the policy runs (a 48-band vocoder),
    /// heard from the computer, on the call output and in recordings. The synth's own output stays
    /// as it is. Needs the mic and the synth input. Default false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vocoder: bool,
    /// The mouth the vocoder speaks with. Absent: the voice's own. Only with vocoder true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocoder_voice: Option<VocoderVoice>,
    /// How exact the run is. On, each key press's strike starts a little late and comes out a
    /// little bigger, smaller, longer or shorter, and every knob a rule writes, the mixer's volumes
    /// apart, wanders slowly about its value, all by amount_pct and repeatable by seed. Absent or
    /// off: exact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sloppy: Option<Sloppy>,
    /// A learned character that performs on one panel for as long as a key is held on the synth's
    /// keyboard, or while the switch its `when` names is on, and rests the panel when neither holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<PolicyCharacter>,
    /// Held keys read as the voice while none is over the gate: a press opens a mouth on a vowel, a
    /// hold moves it on, the release shuts it. sung_notes sing the key pressed last, or the lowest
    /// of keys pressed together. A voice over the gate leads. Needs sung_notes. Absent: the rules
    /// read the mic alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_voice: Option<KeyVoice>,
    /// A saved sentence that a held key says, on all three panels. It needs no rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phrase: Option<PolicyPhrase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gesture: Option<PolicyGesture>,
}

/// The files a policy may name beside the built-in ones.
#[derive(Debug, Clone, Copy, Default)]
pub struct Files<'a> {
    pub characters: Option<&'a crate::learned::Store>,
    pub phrases: Option<&'a crate::phrase::Store>,
    pub expressions: Option<&'a crate::expression::Store>,
    /// The copies a kept performance carries, which are looked at first.
    pub carried: Option<&'a crate::performance::Carried>,
}

/// A character performed while keys are held: a voice written or learned from recordings, improvised 100
/// times a second on one panel's knobs. It sends no note. The held key sounds and transposes it
/// (its home key is the voice's own register, key 90 for Chirp, and the report gives it
/// as `character.home_key`), each press normally starts a new phrase, and `sloppy`
/// sets how far each syllable strays from the ones learned. While it plays it writes the panel's
/// SCALE, wave form, COARSE, CUTOFF, SG modulation (switch, MG1 depth, MG1's wave form and rate)
/// and mixer volume, so gate any rule on those fields off while keys are held.
///
/// With `when` it also performs with no key held, while a switch is on, on the note that switch
/// holds. `CharacterRun` says what happens at each hand-over between the keys and the switch, and
/// each way the note ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyCharacter {
    /// Name of a built-in character (chirp, Bright, Low or Bramble) or one learn_character made.
    pub name: String,
    /// The panel it plays: 1 (LEFT), 2 (CENTER) or 3 (RIGHT). Only LEFT sounds the keyboard without
    /// mirror_keys.
    pub panel: u8,
    /// What steers how lively it is. none, the default: nothing, it talks as learned.
    /// keys: how the keys are played. One held key talks as learned too (energy 0.5);
    /// playing faster raises the energy, to 1 at 4 presses a second; a leap between two presses
    /// adds up to 0.4 for about a second; and it falls back within a few seconds of the playing
    /// stopping. A higher energy leans the draw toward the louder, wider, buzzier syllables and
    /// shortens the rests.
    #[serde(default, skip_serializing_if = "CharacterSteer::is_none")]
    pub steer: CharacterSteer,
    /// An input that conducts the energy in place of the keys whenever it reads: a level, a pedal
    /// or the clock. While it reads nothing the keys steer if steer is keys, and otherwise the
    /// energy stays where it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_input: Option<CharacterEnergy>,
    /// Continue the phrase when adding keys below a sustained highest key. Lower notes
    /// still sound and count toward energy. A new highest press or a fresh attack after
    /// release starts a phrase. Default false keeps every press as a new phrase.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_phrase: bool,
    /// true recites: the syllables come in the order the recordings went, in place of being
    /// drawn. A held key runs through the recordings phrase by phrase and round again. Each
    /// attack (subject to hold_phrase) starts the next phrase, so tapping keys steps
    /// through them. For chirp a phrase is one of its 16 written phrases. The rest between two
    /// phrases is 0.35 to 0.69 s, since the recordings' own silences there are not kept. Sloppy
    /// still stretches and transposes each syllable, and the energy only moves the rests. Refused
    /// for a character whose file does not hold its recordings' order.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recite: bool,
    /// It also performs while this switch is on, with no key held, so an input such as the voice's
    /// level makes it talk. The switch must hold `notes` on this character's panel, and `on` must
    /// be true: those notes are what sounds, since the character sends none, and the highest of
    /// them is the key it reads for its register. Notes that list no keys are its home key, where
    /// it sounds as recorded. The switch turning on starts a new phrase, as a press does. This
    /// switch holds its notes until it turns off, its `release_ms` included, where
    /// any other switch's notes stop as its value falls: the phrase and its note go on through a
    /// pause shorter than the release, and both end the release after the value fell. Held keys
    /// come first: a key pressed while the switch performs starts a new phrase on that key and
    /// rests the switch's notes on this panel; when the last key is let go with the switch still
    /// on, the phrase goes on on the switch's note; the switch turning on or off while a key is
    /// held changes nothing. On CENTER or RIGHT a held key sounds the panel only through
    /// mirror_keys, as with no switch. With neither a key nor the switch, the panel rests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<PolicyWhen>,
    /// An input that lifts or lowers the register: semitones added to each syllable as it is
    /// drawn, before the syllable is kept inside the character's own range. It holds its last
    /// reading while the input reads nothing, and each new phrase starts from 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lift_input: Option<CharacterLift>,
}

impl PolicyCharacter {
    /// The inputs its energy and its lift read.
    fn inputs(&self) -> impl Iterator<Item = PolicyInput> + '_ {
        self.energy_input.iter().map(|e| e.input).chain(self.lift_input.iter().map(|l| l.input))
    }
}

/// What steers a character's energy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CharacterSteer {
    /// Nothing: every draw is the learned one.
    #[default]
    None,
    /// The playing gesture on the keys.
    Keys,
}

impl CharacterSteer {
    fn is_none(&self) -> bool {
        *self == Self::None
    }
}

/// An input read as a character's energy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CharacterEnergy {
    /// The input: one a tick reads by itself, such as voice_level_dbfs, synth_level_dbfs, time_s,
    /// keys_held or key_rate_hz, or the voice's level or consonant level against the singer's own
    /// loud level (voice_level_own_db, voice_consonant_own_db), which need sung_notes. Not a band,
    /// a sung-note input or voice_match.
    pub input: PolicyInput,
    /// The input's values that read as energy 0 and as energy 1, in its own unit; between them it
    /// is a straight line, outside them it is held. The first may be the higher.
    pub from: [f64; 2],
    /// The input conducts only while this switch is in this state, and counts as reading nothing
    /// the rest of the time, so the keys steer then if steer is keys. For an input that always
    /// reads, such as a level with a mic open: without this the keys would never steer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<PolicyWhen>,
}

impl CharacterEnergy {
    /// Stage's Chord size gesture uses distinct keys across the keyboard and window.
    pub const CHORD_SIZE: Self = Self { input: PolicyInput::KeysHeld, from: [1., 3.], when: None };

    /// Why this cannot conduct, if it cannot.
    fn check(&self) -> Result<(), String> {
        let i = self.input;
        if i.needs_more_than_a_tick() {
            return Err(format!("character.energy_input: {i:?} is not read from one tick alone (use a level, a pitch, a key input or time_s)"));
        }
        if !self.from.iter().all(|v| v.is_finite()) || self.from[0] == self.from[1] {
            return Err(format!("character.energy_input: from {:?} needs two different numbers", self.from));
        }
        Ok(())
    }

    /// The energy the input asks for this tick, 0 to 1; nothing while the input reads nothing.
    fn read(&self, inputs: &PolicyInputs) -> Option<f64> {
        let x = self.input.read(inputs, None)?;
        Some(((x - self.from[0]) / (self.from[1] - self.from[0])).clamp(0.0, 1.0))
    }
}

/// The most a character's `lift_input` lifts or lowers the register, semitones: what the
/// performer takes (`character::LIFT_ST`), which is as far as `SungNotes::transpose_semitones`
/// goes.
pub const CHARACTER_LIFT_ST: f32 = crate::character::LIFT_ST;

/// An input read as a lift of a character's register.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CharacterLift {
    /// The input: any one `energy_input` takes, or voice_sung_register, where the note sung sits
    /// in the voice's own range (0 its low end, 0.5 its middle, 1 its high end), which needs
    /// sung_notes and reads nothing while no sung note sounds.
    pub input: PolicyInput,
    /// The input's values that give the two ends of `semitones`, in its own unit; between them it
    /// is a straight line, outside them it is held. The first may be the higher.
    pub from: [f64; 2],
    /// Semitones added at the two ends of `from`, each -24 to 24: [-12, 12] over a register of
    /// [0, 1] lifts the character an octave at the top of the voice and lowers it one at the
    /// bottom.
    pub semitones: [f32; 2],
}

impl CharacterLift {
    /// Why this cannot lift, if it cannot.
    fn check(&self) -> Result<(), String> {
        let i = self.input;
        if i != PolicyInput::VoiceSungRegister && i.needs_more_than_a_tick() {
            return Err(format!("character.lift_input: {i:?} is not read from one tick alone (use voice_sung_register, a level, a pitch, a key input or time_s)"));
        }
        if !self.from.iter().all(|v| v.is_finite()) || self.from[0] == self.from[1] {
            return Err(format!("character.lift_input: from {:?} needs two different numbers", self.from));
        }
        if !self.semitones.iter().all(|s| s.is_finite() && s.abs() <= CHARACTER_LIFT_ST) {
            return Err(format!("character.lift_input: semitones {:?} is outside -{CHARACTER_LIFT_ST} to {CHARACTER_LIFT_ST}", self.semitones));
        }
        Ok(())
    }

    /// The lift the input asks for this tick, semitones; nothing while the input reads nothing.
    /// `register` is the runner's own reading of voice_sung_register, which no tick's inputs hold.
    fn read(&self, inputs: &PolicyInputs, register: Option<f64>) -> Option<f32> {
        let x = if self.input == PolicyInput::VoiceSungRegister { register } else { self.input.read(inputs, None) }?;
        let t = ((x - self.from[0]) / (self.from[1] - self.from[0])).clamp(0.0, 1.0) as f32;
        Some(self.semitones[0] + t * (self.semitones[1] - self.semitones[0]))
    }
}

/// Vocoder tone and pitch movement.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct VocoderVoice {
    /// Resonance ratio, 0.5 to 2. A larger throat at 0.8, smaller at 1.12. Default 1.
    pub formant: f32,
    /// Direct voice above 3 kHz for consonants, 0 to 1. Default 1.
    pub consonants: f32,
    /// Band decay, 0 to 1000 ms. Above 50 ms words blur. Default 0.
    pub smear_ms: f32,
    /// Widen CENTER and RIGHT FINE on held vowels. Default off.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub voice_spread: bool,
    /// Borrow a recording's tone. Omit for your own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub like: Option<Like>,
}

impl Default for VocoderVoice {
    fn default() -> Self {
        Self { formant: 1.0, consonants: 1.0, smear_ms: 0.0, voice_spread: false, like: None }
    }
}

impl VocoderVoice {
    fn check(&self) -> Result<(), String> {
        for (name, x, lo, hi) in [("formant", self.formant, 0.5, 2.0), ("consonants", self.consonants, 0.0, 1.0), ("smear_ms", self.smear_ms, 0.0, 1000.0)] {
            if !(x.is_finite() && (lo..=hi).contains(&x)) {
                return Err(format!("vocoder_voice {name} {x} is outside {lo} to {hi}"));
            }
        }
        if let Some(l) = self.like.filter(|l| l.pct > 100) {
            return Err(format!("vocoder_voice like pct {} is outside 0 to 100", l.pct));
        }
        Ok(())
    }
}

/// One voice of a sung chord: the panel that plays it and how far above the sung root.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SungVoice {
    /// Panel 1 (LEFT), 2 (CENTER) or 3 (RIGHT), each once.
    pub panel: u8,
    /// Semitones above the root, 0 to 24.
    pub semitones: u8,
}

/// The sung pitch as notes. A tick reads the voice as sung when the pitch is found at or over
/// `SUNG_PITCH_FLOOR_MIDI`, under half the mic's power lies above 2 kHz (an "s" can carry a
/// pitch), and the level is at or over `on_level_dbfs` (or, once a note sounds, over it less
/// `SUNG_LEVEL_HYSTERESIS_DB`). A note starts after `onset_ms` of singing when the recent
/// pitches span at most 50 cents. A slide can cross several keys during `change_ms` as long
/// as it stays beyond the current key's threshold. The median over `centre_ms` must also
/// cross the threshold. The latest pitch chooses the destination. A leap of 11 or more
/// semitones requires 100 ms or longer beyond the old key's threshold. New notes start
/// before old notes release for legato. After `release_ms` without singing the notes stop.
/// Defaults apply to omitted fields. Factory policies can set their own values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SungNotes {
    /// 0 to 3 voices, one per panel. With none the notes are only listened to: nothing plays, and
    /// the inputs that need sung_notes read the voice as sung notes (Voice mode and the talkbox).
    pub voices: Vec<SungVoice>,
    /// Semitones added to the sung pitch before it becomes the root key, -24 to 24. Default 0.
    /// With the panels at 8', which sound an octave under the key, 12 plays at the sung pitch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transpose_semitones: Option<i8>,
    /// Mic level a note needs to start, dBFS, -100 to 0.
    pub on_level_dbfs: f32,
    /// Chromatic movement threshold, 50 to 200 cents. In a scale it sets how much closer
    /// the pitch must be to the new key. Default 70.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_cents: Option<f32>,
    /// Time beyond the current key's threshold, 0 to 500 ms. Default 80.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_ms: Option<f32>,
    /// Time to confirm a sung onset within a 50-cent pitch span, 0 to 500 ms.
    /// Default 20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onset_ms: Option<f32>,
    /// How long the voice must be silent or unvoiced before the notes stop, ms, 0 to 1000.
    /// Default 150.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_ms: Option<f32>,
    /// Ornaments, 0 to 500 ms. The first quick move within this interval still moves the
    /// chord. Further quick moves hold it until the line settles for this long. The bend
    /// still follows the voice against the held chord. Zero moves the chord on every note.
    /// Default 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ornament_ms: Option<f32>,
    /// Vibrato, ms, 0 to 500: a move waits until the median pitch over this long has left the
    /// key too, so a vibrato whose peaks pass `change_cents` moves nothing. With it, `change_cents`
    /// is measured from where the voice stands on its note, up to 20 cents off the key. 0 judges
    /// each reading alone, from the key. Default `SING_CENTRE_MS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centre_ms: Option<f32>,
    /// Note-on velocity, 1 to 127. Default 64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<u8>,
    /// What voice_pitch_off_cents and voice_chord_off_cents read: "sung" (the default), the
    /// voice's own pitch against the note sounding, or "corrected", the note the voice is on (of
    /// the key, when one is set) and the voice's vibrato over it, so a slide or a note sung sharp
    /// or flat bends nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<SingPitch>,
    /// The key the chords are in. The root is then the note of the key nearest the pitch, and voices
    /// 4 and 7 semitones up (or those and an octave) take that chord's own third and fifth; on the
    /// note whose fifth is diminished they make the major chord a third below it. A rule from
    /// voice_pitch_off_cents to fine_cents also tunes each of those voices pure, whatever
    /// panel_detune_cents holds. Absent, or with scale off, the voices stay as given. With scale
    /// auto the run finds the key from the notes sung so far, and plays as with no key until it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<SingKey>,
    /// The meter the person sings in, as {"beats": 3, "bpm": 96}: the run's first note is beat 1
    /// of a bar, and a note that starts within `SUNG_BEAT_WINDOW` of a beat of that grid pulls it
    /// toward itself and takes that beat. voice_level_line_dbfs then reads `SUNG_DOWNBEAT_DB`
    /// higher on beat 1 and `SUNG_MIDBEAT_DB` on the bar's middle beat (3 of 4, 4 of 6). Absent, or
    /// with beats 0, no beat is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter: Option<SingMeter>,
    /// The keyboard comes first, ms, 0 to 5000: while a key is held, and this long after the last
    /// one is let go, the voices rest, and voice_pitch_off_cents and voice_chord_off_cents read the
    /// voice's vibrato alone, so the keys keep their own pitch. With no key held the sung pitch
    /// plays. Such a policy also runs on a single-channel synth, with the first voice alone, since
    /// one channel plays every panel there. Absent, the voices play whatever the keys do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys_first_ms: Option<f32>,
}

/// One place a rule writes.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub target: CcTarget,
    pub cc: u8,
    pub codec: Codec,
    /// The panel a panel field or channel volume belongs to, 0-based.
    pub panel: Option<usize>,
    /// The panel whose mixer volume this is, 0-based, for the speaker saver.
    pub volume_of: Option<usize>,
    pub curve: Option<&'static Curve>,
    /// e.g. "P1 reso_1", "mixer ch2_volume".
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Map {
    Linear { from: (f64, f64), to: (f64, f64), physical: bool },
    Follow { scale: f64, median: bool },
}

#[derive(Debug, Clone, PartialEq)]
struct Compiled {
    id: String,
    input: PolicyInput,
    tau_s: f64,
    map: Map,
    outputs: Vec<Output>,
    hysteresis: f64,
    min_interval_s: f64,
    range: (f64, f64),
    /// Index of the rule's band in the policy's voice band list (voice_band_dbfs) or synth band
    /// list (synth_band_dbfs).
    band: Option<usize>,
    /// The switch the rule follows and the state it acts in.
    gate: Option<(usize, bool)>,
    duck: Option<Duck>,
    motion: Option<RuleMotion>,
    strike: Option<RuleStrike>,
}

impl Compiled {
    /// Every input the rule reads: its own, its duck's and what drives its motion.
    fn reads(&self) -> impl Iterator<Item = PolicyInput> + '_ {
        std::iter::once(self.input).chain(self.duck.map(|d| d.input)).chain(self.motion.iter().flat_map(RuleMotion::inputs))
    }

    /// Whether a mixer volume this rule writes stands at 0 with no voice: the rule reads the mic,
    /// its linear map gives 0 at its quiet end and its range reaches 0, and no motion or strike of
    /// its own lifts the knob from there. The quiet end is the `to` value paired with the lower of
    /// the two `from` values, where an input that falls with the voice comes to rest. A 0 at the
    /// loud end does not count: that volume is open with no voice and shuts as the voice rises.
    ///
    /// It reads the map, not how the input itself goes quiet, so it is true of an input that
    /// falls with the voice, as a level does. An input that is absent with no voice (a pitch, a
    /// formant) leaves the volume where the voice last put it, and voice_gap_ms climbs through a
    /// silence, so there the answer says which end holds the 0 and no more.
    fn shut_without_voice(&self) -> bool {
        let quiet = match self.map {
            Map::Linear { from, to, .. } => Some(if from.0 < from.1 { to.0 } else { to.1 }),
            Map::Follow { .. } => None,
        };
        self.input.needs_voice() && quiet.is_some_and(|v| v <= 0.0) && self.range.0 <= 0.0 && self.motion.is_none() && self.strike.is_none()
    }
}

/// A compiled duck: input, the input values for gain 1 and 0, and the attack and release, s.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Duck {
    input: PolicyInput,
    from: (f64, f64),
    attack_s: f64,
    release_s: f64,
}

impl Duck {
    /// The gain the input asks for, 0 to 1.
    fn target(&self, x: f64) -> f64 {
        1.0 - ((x - self.from.0) / (self.from.1 - self.from.0)).clamp(0.0, 1.0)
    }

    /// One step of the gain from `prev` toward `target` over `dt_s`: a falling gain moves at most
    /// 1 per attack, a rising one at most 1 per release.
    fn step(&self, prev: f64, target: f64, dt_s: f64) -> f64 {
        let span = if target < prev { self.attack_s } else { self.release_s };
        if span <= 0.0 {
            return target;
        }
        let most = dt_s.max(0.0) / span;
        prev + (target - prev).clamp(-most, most)
    }
}

/// One CC a switch sets while on: target, cc, value.
type SwitchCc = (CcTarget, u8, u8);

#[derive(Debug, Clone, PartialEq)]
struct CompiledSwitch {
    id: String,
    input: PolicyInput,
    tau_s: f64,
    on_at: f64,
    off_at: f64,
    hold_s: f64,
    quiet_s: f64,
    release_s: f64,
    ccs: Vec<SwitchCc>,
    /// Panel (0-based), keys and velocity.
    notes: Option<(usize, Vec<u8>, u8)>,
}

/// A policy that passed validation.
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    spec: PolicySpec,
    rules: Vec<Compiled>,
    voice_gate_dbfs: f32,
    switches: Vec<CompiledSwitch>,
    /// Mirror panels (0-based) and velocity.
    mirror: Option<(Vec<usize>, u8)>,
    /// The mirror applies only on a multi-channel synth (`MirrorKeys::multi_channel_only`).
    mirror_multi_only: bool,
    /// Every distinct band a voice_band_dbfs rule reads, [low, high] Hz.
    bands: Vec<[f32; 2]>,
    /// Every distinct band a synth_band_dbfs rule reads, [low, high] Hz. Kept apart from
    /// `bands`: a policy may read the mic in one range and the synth's own output in another.
    synth_bands: Vec<[f32; 2]>,
    /// Notes held for the whole run: panel (0-based), keys and velocity.
    held: Option<(usize, Vec<u8>, u8)>,
    sung: Option<CompiledSung>,
    /// The panel the spec's character plays, 0-based, and the character.
    character: Option<(usize, crate::learned::Held)>,
    /// The switch the character's `when` names, by its place in `switches`, and the highest note
    /// that switch holds on the character's panel: the key the character reads while it performs
    /// by the switch.
    character_switch: Option<(usize, u8)>,
    /// The switch the character's energy input waits on, and the state it conducts in.
    energy_gate: Option<(usize, bool)>,
    phrase: Option<std::sync::Arc<Phrase>>,
    gesture: Option<gesture::Gesture>,
    /// What a push does to it, if its name is a mode's.
    pushed: Option<Pushed>,
    witness: bool,
    /// It runs on a single-channel synth (`Policy::on_single_channel`).
    single: bool,
}

/// Sung notes, checked: voices as (panel 0-based, semitones), times in seconds, the change in
/// semitones.
#[derive(Debug, Clone, PartialEq)]
struct CompiledSung {
    voices: Vec<(usize, u8)>,
    transpose: i32,
    on_level: f64,
    change: f64,
    change_s: f64,
    onset_s: f64,
    release_s: f64,
    /// A move this soon after the line's last one is an ornament, s; 0 for none.
    ornament_s: f64,
    /// The window whose median pitch must have left the key too before a move, s; 0 for none.
    centre_s: f64,
    velocity: u8,
    pitch: SingPitch,
    /// The key, when it has a scale. Under an auto key, the key found so far (`Runner::follow_key`).
    key: Option<SingKey>,
    /// The key is found as the run goes.
    auto: bool,
    /// The meter, when it is on: beats a bar and a beat's length, s.
    meter: Option<(u8, f64)>,
    /// What each panel's pots are detuned by for the run, cents.
    detune: [f32; 3],
    /// How long the voices rest after the last key is let go, s (`SungNotes::keys_first_ms`).
    keys_first_s: Option<f64>,
}

/// The lowest pitch the sung notes take as a voice, MIDI: a quarter tone over the live pitch
/// tracker's band floor, 65 Hz or MIDI 35.89 (`ps3300_audio::voice::PITCH_BAND_HZ`; a test in
/// ps3300-mcp holds the two together). A reading pegged at the floor is noise, not a voice: on
/// take paired_D of 2026-12-11 the live reader gave a pitch of 35.89 to 36.05 on 47 ticks,
/// nearly all in the room noise between phrases, all under this floor. The lowest sung C2 a
/// bass reaches sits on it and is not taken.
pub const SUNG_PITCH_FLOOR_MIDI: f64 = 36.14;
/// A reading with at least this share of the mic's power above 2 kHz is not sung, pitch or no
/// pitch: the live reader's unvoiced share (`ps3300_audio::voice::UNVOICED_HF_SHARE`). The "s"
/// of take paired_D read a pitch of MIDI 84.0 to 85.0 on 43 of its 299 ticks, every one with a
/// share of 0.66 to 0.99.
pub const SUNG_UNVOICED_SHARE: f32 = 0.5;
/// Once a note sounds the level may fall this far under `SungNotes::on_level_dbfs` before the
/// voice reads as silent, dB: a design value, so a note does not chatter on the gate.
pub const SUNG_LEVEL_HYSTERESIS_DB: f64 = 6.0;
/// A note starts once every pitch over the onset time lies within this many semitones of the
/// others: the 50 cents the step 1 measure of 2026-12-11 counted as stable. A same-key test
/// instead never started on a voice held near a quarter tone (take v1 at 15.5 s, MIDI 51.50).
pub const SUNG_ONSET_SPREAD: f64 = 0.5;
/// A move of this many semitones or more is an octave jump as likely as a leap: the live pitch
/// read an octave low for 5 ticks (50 ms) in a held vowel of take v1 (14.25 to 14.29 s), where
/// the offline reference read the same, so such a move waits `SUNG_LEAP_S`.
pub const SUNG_LEAP_SEMITONES: i32 = 11;
/// How long the pitch must stand past a leap before the note moves, s: twice the octave error
/// seen.
pub const SUNG_LEAP_S: f64 = 0.1;
/// With a `centre_ms`, a move is measured from where the voice stands on its note and not from the
/// piano key: a singer with nothing to tune to can hold a note near the middle of two keys, where
/// a small vibrato or drift passed `change_cents` on one side and traded the chord back and forth.
/// The centre is the median of the note's own readings over the last `SUNG_OWN_WINDOW_S`, once it
/// has stood `SUNG_OWN_SETTLE_S`, and counts for `SUNG_OWN_PULL` semitones at most. Set on
/// VocalSet's odd-numbered singers and GTSinger's EN-Alto-1, checked on the others
/// (docs/tools/voice-and-stage.md, "Notes between two keys"). It adds no wait of its own.
pub const SUNG_OWN_WINDOW_S: f64 = 2.0;
pub const SUNG_OWN_SETTLE_S: f64 = 0.1;
pub const SUNG_OWN_PULL: f64 = 0.2;
/// How many gaps between sung onsets `VoiceTempoBpm` takes the median of: an odd count, so one
/// long gap at a phrase's end, or one note split in two, does not move it.
pub const SUNG_TEMPO_NOTES: usize = 3;
/// The longest a note counts for `VoiceRingMs`, beats of the line's tempo. A design value: two
/// beats lets a note held into the next beat ring, and caps a held note in a fast line.
pub const SUNG_RING_BEATS: f64 = 2.0;
/// A note held this long or longer is held by `VoiceLevelHeldDbfs` as it lets go, ms; a shorter
/// one falls with the voice, so a short note stops with the singer. Sing's short note
/// (`SING_NOTE_MS`), checked equal by a test.
pub const SUNG_HOLD_FROM_MS: f64 = 250.0;
/// How long a note must sound to be the one `VoiceLevelLineDbfs` measures the next from, ms,
/// counted from its start or move to its stop or the next move. A leap sung with a scoop passes
/// through a passing note for a tick or more on its way. VocalSet's fast and slow scales and
/// arpeggios (1572 clips) replayed through the live reader and Sing at +6 dB (2026-12-17), this
/// input as built: the share of sounding time read as a leap of 4 or more was 0.04 in slow
/// scales, 0.17 in fast ones, 0.48 in slow arpeggios and 0.70 in fast ones. The same replay's
/// note times, measured from the last note held 100 ms instead, put slow arpeggios at 0.37 and
/// fast scales at 0.07: a fast scale's notes run 140 to 240 ms between the quartiles, so some
/// are passed over at 150.
pub const SUNG_LINE_SETTLE_MS: f64 = 150.0;
/// The interval from the last settled note that reads as a leap, semitones: a major third. On the
/// replay's note times, a leap from 3 read 0.15 of slow scales' sounding time and 0.41 of fast
/// ones', against 0.69 of slow arpeggios': a scale's sharp or flat step reads as a leap too often.
pub const SUNG_LINE_LEAP_SEMITONES: i32 = 4;
/// What a leap adds to `VoiceLevelLineDbfs`, dB. A design value: a third of Sing's bloom map.
pub const SUNG_LINE_LEAP_DB: f64 = 6.0;
/// What a note above the last settled one adds to `VoiceLevelLineDbfs`, dB. A design value. On
/// the replay above, the sign of each note's step from the last settled one matched the side of
/// the clip's top note (the offline tracker's highest) it fell on for 0.93 of slow scales'
/// sounding time, 0.92 of fast scales', 0.88 of slow arpeggios' and 0.89 of fast ones'.
pub const SUNG_LINE_RISE_DB: f64 = 3.0;
/// How near a beat of `SungNotes::meter`'s grid a note must start to take that beat, a share of
/// the beat either side. A design value; at it a start at a random time lands on a beat one time
/// in five.
pub const SUNG_BEAT_WINDOW: f64 = 0.1;
/// How far a note that starts on a beat pulls the grid toward its start, a share of the miss. A
/// design value: the tempo stays as given, and the beat follows a singer who drifts.
pub const SUNG_BEAT_PULL: f64 = 0.3;
/// What a note starting on a bar's first beat adds to `VoiceLevelLineDbfs`, dB. A design value.
pub const SUNG_DOWNBEAT_DB: f64 = 3.0;
/// What a note starting on a bar's middle beat (3 of 4, 4 of 6) adds, dB. A design value.
pub const SUNG_MIDBEAT_DB: f64 = 1.5;
/// The furthest from the sounding note `VoicePitchOffCents` reads, semitones.
const SUNG_OFF_MOST: f64 = 1.5;
/// The window `VoiceVibratoCents` reads, s: a sung vibrato at 5 Hz or faster swings through a whole
/// cycle in it.
pub const SUNG_VIBRATO_WINDOW_S: f64 = 0.3;
/// The most a note may move over that window and still read as straight (`VoiceStraightMs`),
/// cents peak to peak. Set from VocalSet's "Vibrato" (259 clips) and "Straight Tone" (361) takes,
/// 20 trained singers, replayed through the live reader and sing mode at +6 dB (2026-12-17):
/// their vibrato ran +/-80 cents (men) and +/-99 (women) at the median, +/-49 and +/-78 at the
/// 10th percentile, at 5.4 Hz; a straight long tone read a median of 24 (women) and 36 (men)
/// cents. At 60 a straight run of 0.7 s on one note came in 98% of the women's long tones and 85%
/// of the men's, and in 2 of the 259 vibrato clips; at 25 only 80% and 49% of the long tones.
/// Synthetic held notes put the line between a +/-25 cent vibrato (read 52 at the median) and
/// +/-30 (62).
pub const SUNG_STRAIGHT_CENTS: f64 = 60.0;
/// The window's peak to peak, cents, at which `VoiceWobbleCents` carries the whole of the wave:
/// between `SUNG_STRAIGHT_CENTS` and this it comes in by degrees, so the reading does not jump as a
/// vibrato starts. About the 10th percentile of the men's vibrato on VocalSet (+/-49 cents, above).
/// A design value.
pub const SUNG_WOBBLE_FULL_CENTS: f64 = 100.0;
/// The fewest times the window's readings cross their mean for `VoiceWobbleCents` to read a
/// vibrato: a 5.4 Hz vibrato crosses about three times in the 0.3 s window, a glide from one pitch
/// to another once. Replayed through the talkbox at +6 dB with a key held (2026-12-17), VocalSet's
/// vibrato clips swung FINE 173 cents (women) and 142 (men) peak to peak at the clip median with 3
/// here, against 175 and 146 with 2; its straight-tone clips 3 and 17 against 5 and 24 (66 and 75
/// against 79 and 85 at the 90th percentile), and its 20 spoken clips 16 and 28 against 35 and 61.
pub const SUNG_WOBBLE_CROSSINGS: usize = 3;
/// The rates, Hz, a sine is fitted at to the window `VoiceWobbleCents` reads, every 0.25 Hz: a
/// sung vibrato runs about 4.5 to 7.5 Hz (5.4 at the median on VocalSet, above).
pub const SUNG_WOBBLE_RATES_HZ: [f64; 2] = [4.0, 8.0];
/// The share of the window's variance the best fitted sine explains at which `VoiceWobbleCents`
/// starts to read, and at which it reads the whole wave: a vibrato is one smooth wave, a breathy
/// or ragged pitch reading is not. GTSinger and VocalSet replayed offline through Voice
/// (2026-12-17), FINE's motion off rest summed over each clip, with this against without: the
/// breathy clips kept 0% (EN-Alto-1, m4), 35% (EN-Alto-2), 12% (EN-Tenor-1) and 11% (f4); the
/// vibrato clips 77% (EN-Alto-2), 88% (EN-Tenor-1), 92% (m2) and 89% (m4); EN-Alto-1's faint
/// vibrato 18%, and m2's first straight tone 36%.
pub const SUNG_WOBBLE_SINE_SHARE: [f64; 2] = [0.7, 0.9];
/// The share of the notes a run has started that `VoiceSungRegister` reads past at each end of
/// the range: the 5th and 95th percentiles. Over the VocalSet Standard scales and arpeggios
/// (20 singers, 2026-12-17, replayed offline through Sing) a few notes started far outside the
/// rest: baritone m1's highest was 78 against a 95th percentile of 65, soprano f9's lowest 47
/// against a 5th percentile of 60.
pub const SUNG_REGISTER_QUANTILES: [f64; 2] = [0.05, 0.95];
/// The narrowest range `VoiceSungRegister` reads over, semitones, widened about its middle: the
/// first notes of a run sit near the middle instead of at an end. The narrowest 5th to 95th
/// percentile span of the 20 VocalSet singers was 15 (f4, 60 to 75), so a singer's own span
/// takes over once they have sung across it. A design value.
pub const SUNG_REGISTER_MIN_SPAN: f64 = 12.0;
/// The slope `VoiceBrightDb` starts from, dB of upper-harmonic weight per dB of level: the median
/// over the 269 swells found in VocalSet's 99 "Messa di Voce" clips (about three a clip, each on
/// its own note), each swell fitted alone through the live reader's voiced readings within 40 dB of its
/// peak (2026-12-17). Men's 158 swells ran 0.36, 0.82 and 1.50 at the 10th, 50th and 90th
/// percentile, women's 111 ran 0.22, 0.70 and 1.38; 263 of the 269 rose.
pub const SUNG_BRIGHT_PRIOR_SLOPE: f64 = 0.77;
/// How hard `VoiceBrightDb`'s slope holds to the prior, as the readings' summed squared level
/// spread (dB squared) that weighs as much: one second of readings 5 dB either side of their mean.
/// A voice held at one level keeps the prior; a swell's 17 to 18 dB span (VocalSet's medians, 5th
/// to 95th percentile) outweighs it within its first seconds. A design value.
pub const SUNG_BRIGHT_PRIOR_WEIGHT: f64 = 2500.0;
/// The slopes `VoiceBrightDb` keeps to. The floor is the 10th percentile of VocalSet's 269
/// swells (0.31; they ran -0.48 to 3.17, 0.52 to 1.12 between the quartiles). Four live takes of
/// 2026-12-17 on the SM7dB, by the same fit over the live reader's voiced readings from -48 dBFS,
/// came to -0.84, 0.06, -0.28 and -0.48: sung melodies, not swells, and
/// their 2 to 5 kHz band stood near -60 dBFS whether the voice read -44 or -24. Whether that is
/// the voice, the mic's proximity effect or the room is not known, so the floor keeps the cutoff
/// following the level at least gently. Past 2 a few loud readings could swing it its whole range
/// on a few dB. The ceiling is a design value.
pub const SUNG_BRIGHT_SLOPES: [f64; 2] = [0.3, 2.0];
/// The share of the levels read while a note sounds that this singer's loud level
/// (`VoiceLevelHeldOwnDb`) stands over. A design value, checked offline on VocalSet: see
/// docs/tools/voice-and-stage.md, Sing mode, Loudness.
pub const SUNG_LOUD_QUANTILE: f64 = 0.95;
/// The loud level never sits lower than the note gate plus this, dB: soft singing alone stays
/// under a map's top as it did before the level was learned (Sing's bloom map topped out 18 dB
/// over its note gate).
pub const SUNG_LOUD_OVER_GATE_DB: f64 = 18.0;
/// How far under the loud level `VoiceLevelLineOwnDb` carries the line's whole lift, dB. Nearer
/// the loud level the lift shrinks in step, to none at it: a leap still lifts the quiet part of a
/// swell, and only the singer's own loudest reaches the top. With the whole lift everywhere, a
/// rising leap's 9 dB held CENTER at its top for a median 50% of VocalSet's messa di voce, 30%
/// with the taper. A design value: the span of Sing's bloom map.
pub const SUNG_LIFT_TAPER_DB: f64 = 18.0;
/// The bins the loud level is counted in: 0.5 dB from -100 dBFS up.
pub const SUNG_LOUD_BIN_DB: f64 = 0.5;
pub const SUNG_LOUD_FLOOR_DBFS: f64 = -100.0;
/// How far the floor under the loud level (`SUNG_LOUD_OVER_GATE_DB`) comes down for
/// `VoiceLevelOwnDb` and its two siblings, dB, over these sung readings: a run starts as if the
/// voice were the one measured, and after 3 s of notes a quieter voice or mic has its own loud
/// level. Design values.
pub const OWN_FLOOR_DROP_DB: f64 = 12.0;
pub const OWN_FLOOR_READINGS: [f64; 2] = [100.0, 300.0];
/// The room's noise ceiling stands this far over the median level of the ticks with no voice, dB.
/// On nine takes of one voice through a laptop's own mic the ticks more than 150 ms from any voice
/// stood 4.0 to 6.2 dB over their median at their 95th percentile on eight, and 14.0 on the other
/// (2026-12-18).
pub const ROOM_OVER_MEDIAN_DB: f64 = 6.0;
/// Under the ceiling each dB the mic falls takes this many more off the reading: a downward
/// expander, 1 to 4, with no threshold to chatter on.
pub const ROOM_EXPAND: f64 = 3.0;
/// The ceiling never comes nearer the loud level than this, dB, so a voice over a loud room
/// still opens the map.
pub const ROOM_UNDER_LOUD_DB: f64 = 10.0;
/// A tick with no voice weighs this much less for each one after it, so the noise follows the room
/// over about the last 5 s of gaps, and none is read before this many of them.
const ROOM_FORGET: f64 = 0.998;
const ROOM_MIN_WEIGHT: f64 = 15.0;
/// The top of the room's noise: this share of the ticks with no voice stood under it, and the foot
/// of the talkbox's level map (`TALKBOX_LEVEL_OWN_DB`) stands this many dB over that while no voice
/// is heard, so a room louder than the voice gate opens nothing. The gate itself stays where it
/// is, for the voice. Replayed through the Talkbox at the window's sensitivity over 41 recordings,
/// a volume stood open on 19.6% of the 487 s more than 0.4 s from any voice before and 1.1% after,
/// and 971 of the 975 voiced stretches that opened it still did, half of them on the same tick and
/// 95% within 3 (2026-12-23).
pub const ROOM_TOP_QUANTILE: f64 = 0.95;
pub const ROOM_TOP_OVER_DB: f64 = 3.0;
/// What counts as a voice over a noisy room: this many ticks with an unvoiced reading, or with a
/// pitch within `VOICE_STEADY_ST` semitones of the one before it in any octave, none more than
/// `VOICE_GAP_TICKS` empty ticks after the last. In the empty room of
/// `stage_sing_bend_20261217_mic.wav` the tracker gives a pitch on 20% of the ticks, 1181 of the
/// 1201 under `SUNG_PITCH_FLOOR_MIDI`, and none under it counts. Of the 952 voiced stretches of
/// 0.1 s or more in 24 takes with a voice this found 950, half of them within 2 ticks and 95% within
/// 7; asking for three ticks in a row, each within a semitone, missed 31 (2026-12-23).
pub const VOICE_STREAK_TICKS: u32 = 3;
pub const VOICE_GAP_TICKS: u32 = 3;
pub const VOICE_STEADY_ST: f64 = 2.0;
/// How long a voice counts after its last such tick, s: over the closure of a stop consonant and
/// the fall of a vowel. A design choice.
pub const VOICE_STAYS_S: f64 = 0.2;
/// The key voice and a voice change over in this long, s: one reading fades into the other.
pub const VOICE_FADE_S: f64 = 0.1;
/// How long after a voice's last reading held keys take over, s: past the gaps inside a phrase and
/// short of those between phrases. In four live takes of 2026-12-17 the silences between notes of a
/// phrase ran 150 to 570 ms and those between phrases 660 to 2570. A key pressed after the voice
/// stopped takes over once the shorter of them is past.
pub const VOICE_PHRASE_S: f64 = 0.6;
pub const VOICE_NOTE_GAP_S: f64 = 0.15;
/// How far under its pitch a key's note starts in Sing with PITCH as sung, cents, and how long it
/// takes to arrive, s: a singer slides up into a note, and Corrected takes the slide out. Design
/// choices, not measured.
pub const KEY_SCOOP_CENTS: f64 = 40.0;
pub const KEY_SCOOP_S: f64 = 0.12;
/// While the synth may be in the mic, a pitch on a note that sounds is the synth's own unless it
/// stands this far over the loudest the mic read in the first `LEAK_HEARD_S` of the press, dB.
pub const LEAK_OVER_DB: f64 = 6.0;
pub const LEAK_HEARD_S: f64 = 0.3;
/// How long the room holds the synth after its output falls quiet, ms: the mic may still have a note
/// in it this long after its key is up. A design choice.
pub const LEAK_TAIL_MS: u64 = 1000;
/// How far a voice's mean sung level stands under its loud level, dB: what the key voice's brightness
/// is read against before the run has heard a voice. The median of 19 takes (2026-12-23).
pub const VOICE_MEAN_UNDER_LOUD_DB: f64 = 7.4;
/// What the mic reads for silence, and for a consonant when there is none, dBFS: `LIVE_FLOOR_DBFS`
/// in ps3300-audio.
pub(crate) const SILENT_DBFS: f64 = -100.0;
/// How often each of the twelve notes is heard in music in a major key, tonic first: Temperley's
/// profile, counted from the Kostka and Payne harmony corpus. Read on 2026-12-18 from music21's
/// `analysis/discrete.py` (`TemperleyKostkaPayne.getWeights`). They took the place of Krumhansl
/// and Kessler's probe-tone ratings, which give the notes outside the key a third of the tonic's
/// weight and so tell keys apart less well on a bare melody (docs/tools/voice-and-stage.md, "Auto
/// key").
pub const KEY_PROFILE_MAJOR: [f64; 12] = [0.748, 0.060, 0.488, 0.082, 0.670, 0.460, 0.096, 0.715, 0.104, 0.366, 0.057, 0.400];
/// The same in a minor key, tonic first, from the same source.
pub const KEY_PROFILE_MINOR: [f64; 12] = [0.712, 0.084, 0.474, 0.618, 0.049, 0.460, 0.105, 0.747, 0.404, 0.067, 0.133, 0.330];
/// How many notes an auto key hears before it names one: until then Sing plays as with no key.
/// Replayed per singer over VocalSet (2026-12-17, docs/tools/voice-and-stage.md), 6 and 10 ended
/// on the labelled key equally often (134 of 219 runs each), but at 6 the first key named was
/// right on 27 of the 60 song runs against 35 at 10.
pub const AUTO_KEY_MIN_NOTES: u32 = 10;
/// How far the best key's correlation must stand over the next best's for it to count as leading.
/// A design value, not swept.
pub const AUTO_KEY_LEAD: f64 = 0.05;
/// How many note ends in a row a new key must lead before the auto key takes it, so one phrase
/// that leans elsewhere does not move the chords. A design value, not swept.
pub const AUTO_KEY_HOLD_NOTES: u32 = 3;
/// How long the auto key remembers, seconds of singing: each pitch class's weight fades by e
/// over this much sung time, and not at all through silence. A design value: long against a
/// verse, so a key holds through a song, short against a set, so a new song in a new key wins.
pub const AUTO_KEY_MEMORY_S: f64 = 60.0;
/// The most readings kept of one note, a minute of them: a note held longer weighs as a minute, and
/// does not grow for as long as it is held.
const AUTO_KEY_NOTE_MOST: usize = (AUTO_KEY_MEMORY_S * TICK_HZ) as usize;
/// The short memory a new key must also lead in, seconds of singing. While a line moves from one
/// key to another the long memory holds both, and the key that fits the blend best can be neither
/// (C major into E major reads E minor for a stretch, a test shows); the short memory has only the
/// new key by then, so the two agree only once the long one has caught up. A design value.
pub const AUTO_KEY_RECENT_S: f64 = 8.0;
/// How long the auto key's tuning reference remembers, seconds of singing. A voice with no
/// instrument to tune to sits where it sits: VocalSet's song takes sit as much as 47 cents off
/// A440, and rounded to A440 a note there falls on either semitone. The reference is the
/// singer's own centre, the circular mean of each note's offset from its nearest semitone,
/// weighted by length and fading over this much singing; each note is rounded against it.
/// A design value: over VocalSet's 118 song takes (2026-12-18), an offline copy of the finder
/// fed the notes the runner heard ended on the sung key in 85, 84 and 84 at 10, 20 and 40 s.
pub const AUTO_KEY_TUNING_S: f64 = 20.0;
/// Added to a key's score when its tonic is the lowest settled note sung lately, and, smaller,
/// when its fifth is (the tonic a fourth above the lowest note, as a melody that dips to the
/// dominant below has it). A melody's correlation alone often cannot tell a major key from the
/// minor key on its third (D major from F sharp minor, F major from A minor: 29 of the 43 misses
/// over VocalSet's songs before this cue) or from its relative minor; the floor a melody settles
/// on can. Fitted on the odd-numbered VocalSet singers and minor melodies written for the test,
/// and checked on the even-numbered singers and public-domain melodies: there, 33 to 37 of 53
/// song takes ended on the key sung (docs/tools/voice-and-stage.md).
/// That was with Krumhansl and Kessler's profiles and half these weights. With Temperley's they
/// were doubled on 2026-12-18, the best of none, half and these on the odd-numbered singers'
/// scales and arpeggios: on the even-numbered ones they took those from 102 to 118 of 195 and the
/// songs from 40 to 41 of 45, in an offline copy of the finder.
pub const AUTO_KEY_LOW_TONIC: f64 = 0.2;
pub const AUTO_KEY_LOW_FIFTH: f64 = 0.1;
/// The lowest settled note is the lowest of the last this many notes that were held at least
/// `AUTO_KEY_SETTLED_S`, so a passing low note or a scoop does not count. Design values.
pub const AUTO_KEY_LOW_NOTES: usize = 30;
pub const AUTO_KEY_SETTLED_S: f64 = 0.3;

/// The 24 keys scored against a pitch-class weight `weight` (C first): each key's profile, turned
/// to its tonic, correlated with the weights (Pearson), plus `AUTO_KEY_LOW_TONIC` where the tonic
/// is `lowest`, the pitch class of the lowest settled note, and `AUTO_KEY_LOW_FIFTH` where the
/// fifth is. Best first; empty while all weights are equal.
pub fn key_scores(weight: &[f64; 12], lowest: Option<usize>) -> Vec<(SingKey, f64)> {
    let mean = |x: &[f64; 12]| x.iter().sum::<f64>() / 12.0;
    let mw = mean(weight);
    let sw: f64 = weight.iter().map(|w| (w - mw).powi(2)).sum::<f64>().sqrt();
    if sw <= 1e-12 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(24);
    for (scale, profile) in [(SingScale::Major, KEY_PROFILE_MAJOR), (SingScale::Minor, KEY_PROFILE_MINOR)] {
        let mp = mean(&profile);
        let sp: f64 = profile.iter().map(|p| (p - mp).powi(2)).sum::<f64>().sqrt();
        for tonic in Tonic::ALL {
            let r: f64 = (0..12).map(|pc| (weight[pc] - mw) * (profile[(pc + 12 - tonic as usize) % 12] - mp)).sum::<f64>() / (sw * sp);
            let low = match lowest {
                Some(l) if l == tonic as usize => AUTO_KEY_LOW_TONIC,
                Some(l) if l == (tonic as usize + 7) % 12 => AUTO_KEY_LOW_FIFTH,
                _ => 0.0,
            };
            out.push((SingKey { tonic, scale }, r + low));
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

/// The key the notes sung so far are in, for an auto key: a pitch-class weight read by sung time,
/// scored against the 24 keys at each note's end with the lowest settled note (`key_scores`).
#[derive(Debug, Clone, Default, PartialEq)]
struct KeyFinder {
    /// Seconds sung on each pitch class, C first, fading by `AUTO_KEY_MEMORY_S`: each note as it
    /// ends, its whole length on the pitch class of its median reading, rounded against the
    /// tuning reference. Read from the voice and not from the note sounding, which a key moves
    /// to its own notes, so a wrong key cannot hide what argues against it. One class per note
    /// and not per tick: rounded tick by tick, a VocalSet singer's vibrato and scoops put 11 to
    /// 12% of every take on the semitone each side of the tonic (2026-12-17).
    weight: [f64; 12],
    /// The same over `AUTO_KEY_RECENT_S`.
    recent: [f64; 12],
    /// The tuning reference (`AUTO_KEY_TUNING_S`): each note's offset from its nearest semitone
    /// as a phasor, one turn a semitone, summed by length and fading.
    tuning: (f64, f64),
    /// The last `AUTO_KEY_LOW_NOTES` notes, as (pitch against the tuning reference, seconds).
    lately: std::collections::VecDeque<(f64, f64)>,
    /// The note sounding, and its readings so far as semitones from it, folded into the octave
    /// about it (an octave misread lands on the note).
    note: Option<i32>,
    readings: Vec<f64>,
    /// Notes ended so far.
    notes: u32,
    found: Option<SingKey>,
    /// The note count the first key was found at.
    locked_at: Option<u32>,
    /// A key leading the one found, and at how many note ends in a row.
    leader: Option<(SingKey, u32)>,
}

impl KeyFinder {
    /// One tick of note `key` sounding, the voice reading `pitch`.
    fn hear(&mut self, key: i32, pitch: f64) {
        if self.note != Some(key) {
            self.readings.clear();
            self.note = Some(key);
        }
        let x = pitch - f64::from(key);
        if self.readings.len() < AUTO_KEY_NOTE_MOST {
            self.readings.push(x - 12.0 * (x / 12.0).round());
        }
    }

    /// A note ended (stopped or moved): weigh it, score the keys, and take a new one that has led
    /// by `AUTO_KEY_LEAD` in the long memory, and been best in the short one, for
    /// `AUTO_KEY_HOLD_NOTES` note ends in a row.
    fn note_ended(&mut self) {
        if let Some(key) = self.note.take().filter(|_| !self.readings.is_empty()) {
            self.readings.sort_by(f64::total_cmp);
            let sung = f64::from(key) + self.readings[self.readings.len() / 2];
            let secs = self.readings.len() as f64 / TICK_HZ;
            let pitch = sung - self.tuning_offset();
            let pc = (pitch.round() as i32).rem_euclid(12) as usize;
            for (w, memory) in [(&mut self.weight, AUTO_KEY_MEMORY_S), (&mut self.recent, AUTO_KEY_RECENT_S)] {
                let fade = (-secs / memory).exp();
                w.iter_mut().for_each(|x| *x *= fade);
                w[pc] += secs;
            }
            let fade = (-secs / AUTO_KEY_TUNING_S).exp();
            let turn = std::f64::consts::TAU * (sung - sung.round());
            self.tuning = (self.tuning.0 * fade + secs * turn.cos(), self.tuning.1 * fade + secs * turn.sin());
            if self.lately.len() == AUTO_KEY_LOW_NOTES {
                self.lately.pop_front();
            }
            self.lately.push_back((pitch, secs));
        }
        self.readings.clear();
        self.notes += 1;
        if self.notes < AUTO_KEY_MIN_NOTES {
            return;
        }
        let lowest = self.lowest();
        let recent = key_scores(&self.recent, lowest).first().map(|s| s.0);
        let lead = match key_scores(&self.weight, lowest).as_slice() {
            [(best, r), (_, next), ..] if r - next >= AUTO_KEY_LEAD && Some(*best) != self.found && Some(*best) == recent => Some(*best),
            _ => None,
        };
        let Some(best) = lead else {
            self.leader = None;
            return;
        };
        let n = match self.leader {
            Some((k, n)) if k == best => n + 1,
            _ => 1,
        };
        if n >= AUTO_KEY_HOLD_NOTES {
            self.found = Some(best);
            self.locked_at.get_or_insert(self.notes);
            self.leader = None;
        } else {
            self.leader = Some((best, n));
        }
    }

    /// Where the singer's semitones sit against A440, in semitones (within half of one either
    /// way): the tuning reference's angle; 0 before any note.
    fn tuning_offset(&self) -> f64 {
        let (re, im) = self.tuning;
        if re == 0.0 && im == 0.0 { 0.0 } else { im.atan2(re) / std::f64::consts::TAU }
    }

    /// The pitch class of the lowest note held `AUTO_KEY_SETTLED_S` or more among the last
    /// `AUTO_KEY_LOW_NOTES`.
    fn lowest(&self) -> Option<usize> {
        let low = self.lately.iter().filter(|n| n.1 >= AUTO_KEY_SETTLED_S).map(|n| n.0).min_by(f64::total_cmp)?;
        Some((low.round() as i32).rem_euclid(12) as usize)
    }
}
/// A consonant burst before a sung note (`VoiceAttackMs`): a tick within the last
/// `SUNG_BURST_MS` whose consonant reading (`PolicyInputs::burst_dbfs`: floored where a pitch is
/// found, not where the reading is unpitched with its power low, as `consonant_dbfs` is) stands
/// within `SUNG_BURST_DB` of its own level, at a level no more than `SUNG_BURST_SPAN_DB` under
/// the voice's now. VocalSet replayed through the live reader and Sing at +6 dB (2026-12-17),
/// each clip's first note started at once on 14 of 20 "Dona" (/d/) and 7 of 20 "Caro" (/k/), on
/// 58 of 1090 scales, arpeggios and long tones begun on a bare vowel, 26 of 197 breathy ones,
/// and none of 20 sung or 20 spoken "Row" (/r/); the later notes from silence inside the three
/// songs, begun on words, on 54 of 73, 71 of 127 and 37 of 64. Read from `consonant_dbfs` the
/// same replay gave 14, 6 and 53 first notes and 51, 71 and 37 later ones; read with no floor
/// at all, 66 and 244 of 444 bare-vowel first and later notes against 58 and 136. On GTSinger's
/// English songs, sung, 565 of 2057 first notes and 3199 of 5009 later ones started at once (no
/// phoneme labels). The attack went out 20 ms or more before the note-on, 30 ms at the median.
/// How long the level took to rise did not tell the onsets apart: from 30 dB under
/// the note's peak to 6 dB under, every kind ran 20 to 79 ms at its 10th percentile and 171 to
/// 377 at its 90th. The span keeps a quiet room's hiss out. Both thresholds are design values
/// chosen on an earlier replay, before the reader floored any consonant reading, where a span of
/// 20 or 40 dB caught 1% or 5% of the bare-vowel first notes.
pub const SUNG_BURST_MS: f64 = 150.0;
pub const SUNG_BURST_DB: f64 = -12.0;
pub const SUNG_BURST_SPAN_DB: f64 = 30.0;
/// The sung pitch from which a policy with sung notes holds its formants (MIDI, F sharp 4, 370
/// Hz): at or over it the formant reading is taken as absent, so every rule on F1 to F3 keeps the
/// vowel it last read lower down. Up there the harmonics stand too far apart for the LPC fit to
/// find the vowel between them, and F1 reads a harmonic. On VocalSet's slow scales and arpeggios
/// and straight tones (14592 notes, 2026-12-17) the live F1 of all five vowels read a median of
/// 704 to 709 Hz from MIDI 76 to 79 (women, a 740 Hz root), and the share of notes whose vowel
/// LEFT's two lower resonator knobs told (the nearest of the five as the other singers sang them
/// under MIDI 64) fell from 0.78 (men, 44 to 55) and 0.77 (women, 56 to 63) to 0.38 (men, 72 to
/// 79, 104 notes) and 0.22 (women, 76 to 79, 550 notes). Replayed with the hold, those rose to
/// 0.70 and 0.62, women's 72 to 75 from 0.34 to 0.61, and nothing under MIDI 64 moved. In a
/// simulation on the same readings, a hold from 64 or 68 told fewer apart than from 66.
pub const SUNG_VOWEL_CEILING_MIDI: f64 = 66.0;
pub const SUNG_ONSET_MS: (f32, f32) = (0.0, 500.0);
pub const SUNG_CHANGE_MS: (f32, f32) = (0.0, 500.0);
pub const SUNG_RELEASE_MS: (f32, f32) = (0.0, 1000.0);
pub const SUNG_CHANGE_CENTS: (f32, f32) = (50.0, 200.0);
pub const SUNG_ORNAMENT_MS: (f32, f32) = (0.0, 500.0);
pub const SUNG_CENTRE_MS: (f32, f32) = (0.0, 500.0);
pub const SUNG_KEYS_FIRST_MS: (f32, f32) = (0.0, 5000.0);

/// Sung notes as (panel 0-based, voices, ...), with what is wrong pushed onto `errors`.
fn compile_sung(s: &SungNotes, errors: &mut Vec<String>) -> CompiledSung {
    let mut voices: Vec<(usize, u8)> = Vec::new();
    if s.voices.len() > 3 {
        errors.push(format!("sung_notes.voices: {} voices, give 0 to 3", s.voices.len()));
    }
    for v in &s.voices {
        if !(1..=3).contains(&v.panel) {
            errors.push(format!("sung_notes.voices: panel {} is not 1, 2 or 3", v.panel));
        } else if voices.iter().any(|&(p, _)| p == usize::from(v.panel - 1)) {
            errors.push(format!("sung_notes.voices: panel {} is listed twice", v.panel));
        } else {
            voices.push((usize::from(v.panel - 1), v.semitones));
        }
        if v.semitones > 24 {
            errors.push(format!("sung_notes.voices: {} semitones is outside 0 to 24", v.semitones));
        }
    }
    let transpose = s.transpose_semitones.unwrap_or(0);
    if !(-24..=24).contains(&transpose) {
        errors.push(format!("sung_notes.transpose_semitones {transpose} is outside -24 to 24"));
    }
    if !in_range(s.on_level_dbfs, VOICE_GATE_DBFS) {
        errors.push(format!("sung_notes.on_level_dbfs {} is outside {} to {}", s.on_level_dbfs, VOICE_GATE_DBFS.0, VOICE_GATE_DBFS.1));
    }
    let mut ms = |v: Option<f32>, default: f32, range: (f32, f32), what: &str| {
        let x = v.unwrap_or(default);
        if !in_range(x, range) {
            errors.push(format!("sung_notes.{what} {x} is outside {} to {}", range.0, range.1));
        }
        f64::from(x)
    };
    let change = ms(s.change_cents, SING_CHANGE_CENTS, SUNG_CHANGE_CENTS, "change_cents") / 100.0;
    let change_s = ms(s.change_ms, SING_CHANGE_MS, SUNG_CHANGE_MS, "change_ms") / 1000.0;
    let onset_s = ms(s.onset_ms, SING_ONSET_MS, SUNG_ONSET_MS, "onset_ms") / 1000.0;
    let release_s = ms(s.release_ms, SING_RELEASE_MS, SUNG_RELEASE_MS, "release_ms") / 1000.0;
    let ornament_s = ms(s.ornament_ms, SING_ORNAMENT_MS, SUNG_ORNAMENT_MS, "ornament_ms") / 1000.0;
    let centre_s = ms(s.centre_ms, SING_CENTRE_MS, SUNG_CENTRE_MS, "centre_ms") / 1000.0;
    let keys_first_s = s.keys_first_ms.map(|x| ms(Some(x), 0.0, SUNG_KEYS_FIRST_MS, "keys_first_ms") / 1000.0);
    let velocity = s.velocity.unwrap_or(KEYBOARD_VELOCITY);
    if !(1..=127).contains(&velocity) {
        errors.push(format!("sung_notes.velocity {velocity} is outside 1 to 127"));
    }
    CompiledSung {
        voices,
        transpose: i32::from(transpose.clamp(-24, 24)),
        on_level: f64::from(s.on_level_dbfs),
        change,
        change_s,
        onset_s,
        release_s,
        ornament_s,
        centre_s,
        velocity,
        pitch: s.pitch.unwrap_or_default(),
        key: s.key.filter(|k| matches!(k.scale, SingScale::Major | SingScale::Minor)),
        auto: s.key.is_some_and(|k| k.scale == SingScale::Auto),
        meter: match s.meter {
            Some(m) if m.on() => match m.check() {
                Ok(()) => Some((m.beats, 60.0 / f64::from(m.bpm))),
                Err(e) => {
                    errors.push(format!("sung_notes.meter: {e}"));
                    None
                }
            },
            _ => None,
        },
        detune: [0.0; 3],
        keys_first_s,
    }
}

/// Cents a pure interval of `semitones` stands from the tempered one, for the thirds, fifths and
/// sixths of a triad (6/5, 5/4, 3/2, 8/5) and the octave; None for any other.
fn pure_cents(semitones: i32) -> Option<f64> {
    let ratio: f64 = match semitones.rem_euclid(12) {
        0 => return Some(0.0),
        3 => 6.0 / 5.0,
        4 => 5.0 / 4.0,
        7 => 3.0 / 2.0,
        8 => 8.0 / 5.0,
        _ => return None,
    };
    Some(1200.0 * ratio.log2() - f64::from(semitones.rem_euclid(12)) * 100.0)
}

impl CompiledSung {
    /// How far above sung key `key` a voice given as `semitones` sounds: in a key, its chord's own
    /// third or fifth. A chord with a diminished fifth takes the sixth in its place, which makes it
    /// the major chord a third below. As given with no key, or on a note outside it (one sung before
    /// the key changed).
    fn interval(&self, key: i32, semitones: u8) -> i32 {
        let given = i32::from(semitones);
        let Some((third, fifth)) = self.key.and_then(|k| k.third_and_fifth(key)) else { return given };
        match given % 12 {
            4 => given - 4 + third,
            7 => given - 7 + if fifth == 6 { 8 } else { fifth },
            _ => given,
        }
    }

    /// Cents FINE adds on `panel` so its voice sounds pure in the chord on sung key `key`, over
    /// what its pots already hold. 0 with no key.
    fn tuning(&self, key: i32, panel: usize) -> f64 {
        let voice = self.voices.iter().find(|v| v.0 == panel && self.key.is_some());
        voice.and_then(|v| pure_cents(self.interval(key, v.1))).map_or(0.0, |c| c - f64::from(self.detune[panel]))
    }

    /// The chord on sung key `key` by name, when the policy is in a key.
    fn chord(&self, key: i32) -> Option<String> {
        let (third, fifth) = self.key?.third_and_fifth(key)?;
        let (root, kind) = if fifth == 6 { (key + 8, "major") } else { (key, if third == 4 { "major" } else { "minor" }) };
        Some(format!("{} {kind}", Tonic::ALL[(root + self.transpose).rem_euclid(12) as usize].label()))
    }

    /// The key sounded for a pitch, before the transpose.
    fn nearest(&self, pitch: f64) -> i32 {
        self.key.unwrap_or_default().nearest(pitch)
    }

    /// Whether `pitch` has left sung key `cur` for another. In a key it must be nearer the new note
    /// than `cur` by what `change` asks between two semitones, so a whole tone's middle does not
    /// trade chords back and forth, and the notes between bend the chord.
    fn left(&self, cur: i32, pitch: f64) -> bool {
        let (off, k) = ((pitch - f64::from(cur)).abs(), self.nearest(pitch));
        match self.key {
            Some(_) => k != cur && off - (pitch - f64::from(k)).abs() >= 2.0 * self.change - 1.0 - 1e-9,
            None => off >= self.change - 1e-9,
        }
    }

    /// How long the voice must stand off `line` before the line moves to `to`, s.
    fn wait(&self, line: i32, to: i32) -> f64 {
        if (to - line).abs() >= SUNG_LEAP_SEMITONES { self.change_s.max(SUNG_LEAP_S) } else { self.change_s }
    }

    /// The pitches between which a voice stays on sung key `cur`: `left` is false inside and true
    /// past either end. An end past every other note tried reads two octaves off.
    fn edges(&self, cur: i32) -> (f64, f64) {
        let at = f64::from(cur);
        let Some(key) = self.key else { return (at - self.change, at + self.change) };
        let edge = |way: i32| {
            let mut gaps = (1..=26).filter(|g| key.third_and_fifth(cur + way * g).is_some()).map(f64::from).peekable();
            let mut before = 0.0;
            while let Some(gap) = gaps.next() {
                // Where the note this far off is the nearest, and where it is near enough.
                let from = ((gap + 2.0 * self.change - 1.0) / 2.0).max((before + gap) / 2.0);
                if gaps.peek().is_some_and(|next| from <= (gap + next) / 2.0) {
                    return from;
                }
                before = gap;
            }
            24.0
        };
        (at - edge(-1), at + edge(1))
    }

    /// The key the root plays for sung key `key`: transposed, then folded by octaves into the
    /// keyboard (`NOTE_MIN` to `NOTE_MAX`) with room for the highest voice above it, which on a
    /// diminished fifth sounds a semitone over what it was given. Room for the given semitones is
    /// kept on every note, so a minor third moves no fold.
    fn root(&self, key: i32) -> u8 {
        let top = i32::from(NOTE_MAX) - self.voices.iter().map(|v| i32::from(v.1).max(self.interval(key, v.1))).max().unwrap_or(0);
        let mut n = key + self.transpose;
        while n < i32::from(NOTE_MIN) {
            n += 12;
        }
        while n > top {
            n -= 12;
        }
        n.clamp(0, 127) as u8
    }
}

/// The fields a partial panel patch sets, by name.
fn fields_set(p: &PartialPanelParams) -> Vec<String> {
    match serde_json::to_value(p) {
        Ok(Value::Object(m)) => m.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, _)| k).collect(),
        _ => Vec::new(),
    }
}

/// The CCs `patch` sets, panel by panel, or why it may not be a switch's patch.
fn switch_ccs(patch: &PartialSemanticPatch) -> Result<Vec<SwitchCc>, String> {
    if patch.mixer.as_ref().is_some_and(|m| !m.is_empty()) {
        return Err("a switch's patch sets panel fields only, not the mixer".into());
    }
    let mut hw = HardwarePatch::default();
    crate::semantic::SemanticPatch::from_hardware(&hw).applied(patch).write_into(&mut hw);
    let mut out = Vec::new();
    for p in 0..3usize {
        let mut names = patch.all_panels.as_ref().map(fields_set).unwrap_or_default();
        names.extend(patch.panel(p).map(fields_set).unwrap_or_default());
        for name in names {
            let Some(f) = PANEL_FIELDS.iter().find(|f| f.name == name) else { continue };
            if f.cc.len() != 1 {
                return Err(format!("{name} is the temperament pots, which a switch does not set"));
            }
            let t = CcTarget::Panel(p as u8);
            if !out.iter().any(|&(o, c, _)| (o, c) == (t, f.cc[0])) {
                out.push((t, f.cc[0], hw.get(t, f.cc[0])));
            }
        }
    }
    Ok(out)
}

/// A list of notes as (panel 0-based, keys, velocity), with what is wrong with it pushed onto
/// `errors`, each named by `what` (notes, held_notes).
fn compile_notes(n: &SwitchNotes, what: &str, errors: &mut Vec<String>) -> (usize, Vec<u8>, u8) {
    if !(1..=3).contains(&n.panel) {
        errors.push(format!("{what}.panel {} is not 1, 2 or 3", n.panel));
    }
    if n.keys.is_empty() || n.keys.len() > MAX_SWITCH_KEYS {
        errors.push(format!(
            "{what}.keys: {} keys, a list holds 1 to {MAX_SWITCH_KEYS}. Only the switch a character's when names may leave them out, for that character's home key",
            n.keys.len()
        ));
    }
    if let Some(k) = n.keys.iter().find(|k| !on_keyboard(k)) {
        errors.push(format!("{what}.keys: {k} is not on the keyboard ({NOTE_MIN} to {NOTE_MAX}), and the synth sounds no other key"));
    }
    if n.keys.iter().enumerate().any(|(i, k)| n.keys[..i].contains(k)) {
        errors.push(format!("{what}.keys lists a key twice"));
    }
    let velocity = n.velocity.unwrap_or(KEYBOARD_VELOCITY);
    if !(1..=127).contains(&velocity) {
        errors.push(format!("{what}.velocity {velocity} is outside 1 to 127"));
    }
    (usize::from(n.panel.clamp(1, 3) - 1), n.keys.clone(), velocity)
}

fn compile_switch(s: &PolicySwitch) -> Result<CompiledSwitch, Vec<String>> {
    let mut errors = Vec::new();
    if s.id.trim().is_empty() {
        errors.push("id is empty".to_string());
    }
    let smoothing = s.smoothing_ms.unwrap_or(DEFAULT_SMOOTHING_MS);
    if !in_range(smoothing, SMOOTHING_MS) {
        errors.push(format!("smoothing_ms {smoothing} is outside {} to {}", SMOOTHING_MS.0, SMOOTHING_MS.1));
    }
    let hold = s.hold_ms.unwrap_or(DEFAULT_SWITCH_HOLD_MS);
    if !in_range(hold, SWITCH_HOLD_MS) {
        errors.push(format!("hold_ms {hold} is outside {} to {}", SWITCH_HOLD_MS.0, SWITCH_HOLD_MS.1));
    }
    let release = s.release_ms.unwrap_or(0.0);
    if !in_range(release, SWITCH_HOLD_MS) {
        errors.push(format!("release_ms {release} is outside {} to {}", SWITCH_HOLD_MS.0, SWITCH_HOLD_MS.1));
    }
    if let Some(quiet) = s.quiet_ms {
        if !in_range(quiet, SWITCH_HOLD_MS) {
            errors.push(format!("quiet_ms {quiet} is outside {} to {}", SWITCH_HOLD_MS.0, SWITCH_HOLD_MS.1));
        }
        if s.notes.is_none() || s.patch != PartialSemanticPatch::default() || release != 0.0 {
            errors.push("quiet_ms needs notes, an empty patch and no release_ms other than zero".into());
        }
    }
    if !(s.on_at.is_finite() && s.off_at.is_finite() && s.on_at > s.off_at) {
        errors.push(format!("on_at {} must be above off_at {}: the gap between them keeps the switch from chattering", s.on_at, s.off_at));
    }
    if s.input == PolicyInput::VoiceMatch {
        errors.push("a switch cannot read voice_match: it is a set of knobs, not a level".into());
    }
    if s.input.reads_a_band() {
        errors.push("a switch cannot read voice_band_dbfs, voice_band_own_db or synth_band_dbfs; it has no band_hz".into());
    }
    let ccs = switch_ccs(&s.patch).unwrap_or_else(|e| {
        errors.push(format!("patch: {e}"));
        Vec::new()
    });
    let notes = s.notes.as_ref().map(|n| compile_notes(n, "notes", &mut errors));
    if ccs.is_empty() && notes.is_none() && errors.is_empty() {
        errors.push("the switch sets nothing: give a patch, notes or both".into());
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(CompiledSwitch {
        id: s.id.trim().to_string(),
        input: s.input,
        tau_s: f64::from(smoothing) / 1000.0,
        on_at: f64::from(s.on_at),
        off_at: f64::from(s.off_at),
        hold_s: f64::from(hold) / 1000.0,
        quiet_s: f64::from(s.quiet_ms.unwrap_or(0.0)) / 1000.0,
        release_s: f64::from(release) / 1000.0,
        ccs,
        notes,
    })
}

fn travel(codec: Codec) -> (f64, f64) {
    match codec {
        Codec::Bipolar(r) => (-f64::from(r), f64::from(r)),
        _ => (0.0, 1.0),
    }
}

/// The 7-bit position of a value, unrounded. The mappings live in `codec` beside the rounded
/// encoders, so a change to one cannot drift from the other; a non-finite value reads at its
/// center (`codec::unit_to_pos`, `codec::bipolar_to_pos`).
fn position(codec: Codec, v: f64) -> f64 {
    match codec {
        Codec::Bipolar(r) => crate::codec::bipolar_to_pos(v, f64::from(r)),
        _ => crate::codec::unit_to_pos(v),
    }
}

/// The measured curve for `field` on `panel`, if the field has one, with the cutoff read on MIDI
/// key `key` (`curves::cutoff_on_key`). The cutoff follows the key, not the footage (`curves.rs`):
/// on B5 (83) the same knob sounds over an octave higher than on A3 (57) wherever both tables were
/// measured (0.4: 6321 Hz against 2058), so the runner reads it on the key sounding on the panel
/// (`Runner::keys_sounding`). No other field's curve moves with the key.
pub fn curve_for(field: &str, panel: Option<usize>, key: u8) -> Option<&'static Curve> {
    match field {
        "reso_1" => Some(&curves::RESO[0]),
        "reso_2" => Some(&curves::RESO[1]),
        "reso_3" => Some(&curves::RESO[2]),
        "sg_mod_mg1" => Some(&curves::SG_MG1_DEPTH[panel.unwrap_or(0).min(2)]),
        "cutoff" => Some(curves::cutoff_on_key(key)),
        "em_attack" => Some(&curves::EM_ATTACK),
        "em_decay" => Some(&curves::EM_DECAY),
        "em_release" => Some(&curves::EM_RELEASE),
        "mg1_freq" => Some(&curves::MG1_RATE),
        "mg2_freq" => Some(&curves::MG2_RATE),
        _ => None,
    }
}

fn continuous(f: &FieldInfo) -> bool {
    matches!(f.codec, Codec::Unit | Codec::Bipolar(_)) && f.cc.len() == 1
}

fn panel_label(p: usize) -> String {
    format!("P{}", p + 1)
}

/// The outputs of one target, or why there are none.
fn outputs_of(t: &PolicyTarget) -> Result<Vec<Output>, String> {
    let field = t.field.trim();
    let panels: Vec<usize> = match &t.panels {
        None => Vec::new(),
        Some(ps) => {
            let mut out = Vec::new();
            for &p in ps {
                if !(1..=3).contains(&p) {
                    return Err(format!("panel {p} is not 1, 2 or 3"));
                }
                if out.contains(&usize::from(p - 1)) {
                    return Err(format!("panel {p} is listed twice"));
                }
                out.push(usize::from(p - 1));
            }
            out
        }
    };
    if field == "ch_volume" {
        if panels.is_empty() {
            return Err("ch_volume needs panels: the mixer volume of each panel listed".into());
        }
        return Ok(panels
            .iter()
            .map(|&p| Output {
                target: CcTarget::Mixer,
                cc: mixer::CH_VOLUME[p],
                codec: Codec::Unit,
                panel: Some(p),
                volume_of: Some(p),
                curve: None,
                label: format!("mixer ch{}_volume", p + 1),
            })
            .collect());
    }
    if let Some(f) = PANEL_FIELDS.iter().find(|f| f.name == field) {
        if !continuous(f) {
            return Err(format!(
                "{field} is a switch, a selector or the temperament pots; a policy moves continuous fields only"
            ));
        }
        if panels.is_empty() {
            return Err(format!("{field} is a panel field: give panels, 1 to 3"));
        }
        return Ok(panels
            .iter()
            .map(|&p| Output {
                target: CcTarget::Panel(p as u8),
                cc: f.cc[0],
                codec: f.codec,
                panel: Some(p),
                volume_of: None,
                // On A3 for the checks a rule's map makes (unit, log); a tick reads it again on the
                // key sounding.
                curve: curve_for(f.name, Some(p), curves::CUTOFF_KEY),
                label: format!("{} {}", panel_label(p), f.name),
            })
            .collect());
    }
    if let Some(f) = MIXER_FIELDS.iter().find(|f| f.name == field) {
        if !continuous(f) {
            return Err(format!("{field} is a switch; a policy moves continuous fields only"));
        }
        if !panels.is_empty() {
            return Err(format!("{field} is a mixer field: leave panels out (or use ch_volume with panels)"));
        }
        let volume_of = mixer::CH_VOLUME.iter().position(|&c| c == f.cc[0]);
        return Ok(vec![Output {
            target: CcTarget::Mixer,
            cc: f.cc[0],
            codec: f.codec,
            panel: None,
            volume_of,
            curve: None,
            label: format!("mixer {}", f.name),
        }]);
    }
    Err(format!("{field:?} is not a field: a panel field, ch_volume, or a mixer field"))
}

fn in_range(x: f32, (lo, hi): (f32, f32)) -> bool {
    x.is_finite() && x >= lo && x <= hi
}

fn compile(r: &PolicyRule) -> Result<Compiled, Vec<String>> {
    let mut errors = Vec::new();
    let mut err = |e: String| errors.push(e);
    if r.id.trim().is_empty() {
        err("id is empty".into());
    }
    let smoothing = r.smoothing_ms.unwrap_or(DEFAULT_SMOOTHING_MS);
    if !in_range(smoothing, SMOOTHING_MS) {
        err(format!("smoothing_ms {smoothing} is outside {} to {}", SMOOTHING_MS.0, SMOOTHING_MS.1));
    }
    let hysteresis = r.hysteresis_steps.unwrap_or(DEFAULT_HYSTERESIS_STEPS);
    if !in_range(hysteresis, HYSTERESIS_STEPS) {
        err(format!(
            "hysteresis_steps {hysteresis} is outside {} to {}: under one step a value on a rounding boundary flips between two CCs",
            HYSTERESIS_STEPS.0, HYSTERESIS_STEPS.1
        ));
    }
    let rate = r.max_rate_hz.unwrap_or(DEFAULT_RATE_HZ);
    if !in_range(rate, RATE_HZ) {
        err(format!("max_rate_hz {rate} is outside {} to {} (the runner evaluates 100 times a second)", RATE_HZ.0, RATE_HZ.1));
    }
    let outputs = match outputs_of(&r.target) {
        Ok(o) => o,
        Err(e) => {
            err(format!("target: {e}"));
            Vec::new()
        }
    };
    // Every output of a rule is one field, so they share a codec and travel.
    let span = outputs.first().map_or((0.0, 1.0), |o| travel(o.codec));
    let range = match r.range {
        None => span,
        Some([lo, hi]) => {
            let (lo, hi) = (f64::from(lo), f64::from(hi));
            if !(lo.is_finite() && hi.is_finite() && lo < hi && lo >= span.0 - 1e-9 && hi <= span.1 + 1e-9) {
                err(format!("range [{lo}, {hi}] must rise and lie inside the field's travel {} to {}", span.0, span.1));
            }
            (lo.max(span.0), hi.min(span.1))
        }
    };
    let curve_of = |o: &Output| o.curve;
    let map = match &r.map {
        PolicyMap::Linear { from, to, unit } => {
            let physical = unit.unwrap_or_default() == MapUnit::Physical;
            if !(from[0].is_finite() && from[1].is_finite()) || from[0] == from[1] {
                err(format!("map.from {from:?} needs two different finite values"));
            }
            if !(to[0].is_finite() && to[1].is_finite()) {
                err(format!("map.to {to:?} needs two finite values"));
            }
            if physical {
                match outputs.first().and_then(curve_of) {
                    None if !outputs.is_empty() => {
                        err(format!("map.unit physical: {} has no measured curve; give the output in knob units", r.target.field));
                    }
                    Some(c) if c.interp == Interp::Log && (to[0] <= 0.0 || to[1] <= 0.0) => {
                        err(format!("map.to {to:?}: {} values must be above 0 {}", c.field, c.unit));
                    }
                    _ => {}
                }
            } else if !outputs.is_empty() {
                for v in to {
                    if !(f64::from(*v) >= span.0 - 1e-9 && f64::from(*v) <= span.1 + 1e-9) {
                        err(format!("map.to {v} is outside the field's travel {} to {}", span.0, span.1));
                    }
                }
            }
            Map::Linear { from: (f64::from(from[0]), f64::from(from[1])), to: (f64::from(to[0]), f64::from(to[1])), physical }
        }
        PolicyMap::Follow { scale } | PolicyMap::MedianFollow { scale } => {
            let median = matches!(r.map, PolicyMap::MedianFollow { .. });
            if median && !matches!(r.input, PolicyInput::VoiceF1Hz | PolicyInput::VoiceF2Hz | PolicyInput::VoiceF3Hz | PolicyInput::VoiceUpperPeakHz) {
                err("map median_follow needs a voice formant (voice_f1_hz, voice_f2_hz or voice_f3_hz) or voice_upper_peak_hz".into());
            }
            let scale = scale.unwrap_or(1.0);
            if !(0.125..=8.0).contains(&scale) {
                err(format!("map.scale {scale} is outside 0.125 to 8"));
            }
            if r.input.unit() != "Hz" && r.input != PolicyInput::VoiceMatch {
                err(format!("map follow needs a Hz input (voice_f1_hz, voice_f2_hz, voice_f3_hz, voice_upper_peak_hz, voice_pitch_hz, synth_pitch_hz), not {:?}", r.input));
            }
            if let Some(o) = outputs.first() {
                match o.curve {
                    Some(c) if c.unit == "Hz" => {}
                    _ => err(format!("map follow needs a field measured in Hz (reso_1 to reso_3, cutoff, mg1_freq, mg2_freq), not {}", r.target.field)),
                }
            }
            Map::Follow { scale: f64::from(scale), median }
        }
    };
    if r.input == PolicyInput::VoiceMatch {
        let knob = match &r.map {
            PolicyMap::Follow { scale } => matches!(r.target.field.trim(), "reso_1" | "reso_2" | "reso_3" | "cutoff") && scale.is_none_or(|s| s == 1.0),
            PolicyMap::MedianFollow { .. } => false,
            PolicyMap::Linear { unit, .. } => r.target.field.trim() == "ch_volume" && unit.unwrap_or_default() == MapUnit::Knob,
        };
        if !knob {
            errors.push(format!(
                "voice_match sets reso_1 to reso_3 and cutoff with map follow and no scale, and ch_volume with a linear map in knob units, not {} so",
                r.target.field
            ));
        }
    }
    match (r.input, r.band_hz) {
        (PolicyInput::VoiceBandDbfs, None) => errors.push("voice_band_dbfs needs band_hz: [low, high] Hz".into()),
        (PolicyInput::VoiceBandOwnDb, None) => errors.push("voice_band_own_db needs band_hz: [low, high] Hz".into()),
        (PolicyInput::VoiceBandDbfs | PolicyInput::VoiceBandOwnDb, Some([lo, hi])) if !(in_range(lo, BAND_HZ) && in_range(hi, BAND_HZ) && lo < hi) => {
            errors.push(format!("band_hz [{lo}, {hi}] must rise and lie inside {} to {} Hz", BAND_HZ.0, BAND_HZ.1));
        }
        (PolicyInput::VoiceBandDbfs | PolicyInput::VoiceBandOwnDb, Some(_)) => {}
        (PolicyInput::SynthBandDbfs, None) => errors.push("synth_band_dbfs needs band_hz: [low, high] Hz".into()),
        (PolicyInput::SynthBandDbfs, Some([lo, hi])) if !(in_range(lo, BAND_HZ) && in_range(hi, BAND_HZ) && lo < hi) => {
            errors.push(format!("band_hz [{lo}, {hi}] must rise and lie inside {} to {} Hz", BAND_HZ.0, BAND_HZ.1));
        }
        (PolicyInput::SynthBandDbfs, Some(_)) => {}
        (_, Some(_)) => errors.push(format!("band_hz is for voice_band_dbfs, voice_band_own_db and synth_band_dbfs only, not {:?}", r.input)),
        (_, None) => {}
    }
    let duck = r.duck.as_ref().map(|d| {
        if d.input == PolicyInput::VoiceMatch {
            errors.push("duck.input voice_match is a set of knobs, not a level; read another input".into());
        }
        if d.input.reads_a_band() {
            errors.push("duck.input voice_band_dbfs, voice_band_own_db or synth_band_dbfs has no band of its own; read another input".into());
        }
        if !(d.from[0].is_finite() && d.from[1].is_finite()) || d.from[0] == d.from[1] {
            errors.push(format!("duck.from {:?} needs two different finite values", d.from));
        }
        let attack = d.attack_ms.unwrap_or(DEFAULT_DUCK_ATTACK_MS);
        if !in_range(attack, DUCK_ATTACK_MS) {
            errors.push(format!("duck.attack_ms {attack} is outside {} to {}", DUCK_ATTACK_MS.0, DUCK_ATTACK_MS.1));
        }
        let release = d.release_ms.unwrap_or(DEFAULT_DUCK_RELEASE_MS);
        if !in_range(release, DUCK_RELEASE_MS) {
            errors.push(format!("duck.release_ms {release} is outside {} to {}", DUCK_RELEASE_MS.0, DUCK_RELEASE_MS.1));
        }
        Duck {
            input: d.input,
            from: (f64::from(d.from[0]), f64::from(d.from[1])),
            attack_s: f64::from(attack) / 1000.0,
            release_s: f64::from(release) / 1000.0,
        }
    });
    if let Some(m) = &r.motion {
        errors.extend(m.errors());
    }
    if let Some(s) = &r.strike {
        errors.extend(s.errors());
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Compiled {
        id: r.id.trim().to_string(),
        input: r.input,
        tau_s: f64::from(smoothing) / 1000.0,
        map,
        outputs,
        hysteresis: f64::from(hysteresis),
        min_interval_s: 1.0 / f64::from(rate),
        range,
        band: None,
        gate: None,
        duck,
        motion: r.motion.clone(),
        strike: r.strike.clone(),
    })
}

impl Policy {
    /// Check `spec` and resolve its targets. Every problem is listed, each with the rule it is in.
    /// Reads no file: `character` can name only a built-in one.
    pub fn new(spec: PolicySpec) -> Result<Self, String> {
        Self::with_characters(spec, None)
    }

    /// `new`, with `character` free to name one kept in `characters` too. A kept character's file
    /// is read here, once, and the policy holds it for its runs.
    pub fn with_characters(spec: PolicySpec, characters: Option<&crate::learned::Store>) -> Result<Self, String> {
        Self::with_files(spec, Files { characters, ..Default::default() })
    }

    /// `new`, with the spec free to name a character or a phrase kept in `files` too. Each file is
    /// read here, once. A phrase's own patch is laid over the spec's setup.
    pub fn with_files(mut spec: PolicySpec, files: Files) -> Result<Self, String> {
        let mut errors = Vec::new();
        let name = spec.name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            errors.push(format!("name {:?} must be 1 to 60 characters", spec.name));
        }
        let gate = spec.voice_gate_dbfs.unwrap_or(DEFAULT_VOICE_GATE_DBFS);
        if !in_range(gate, VOICE_GATE_DBFS) {
            errors.push(format!("voice_gate_dbfs {gate} is outside {} to {}", VOICE_GATE_DBFS.0, VOICE_GATE_DBFS.1));
        }
        if (spec.rules.is_empty() && spec.phrase.is_none() && spec.gesture.is_none()) || spec.rules.len() > MAX_RULES {
            errors.push(format!("{} rules: a policy has 1 to {MAX_RULES}", spec.rules.len()));
        }
        let phrase = spec.phrase.as_ref().and_then(|p| {
            errors.extend(p.set.check().err().map(|e| format!("phrase: {e}")));
            let name = p.name.trim();
            let copy = files.carried.and_then(|c| c.phrase(name));
            copy.unwrap_or_else(|| crate::phrase::find(name, files.phrases)).map_err(|e| errors.push(format!("phrase: {e}"))).ok()
        });
        if let Some(p) = &phrase {
            spec.setup.get_or_insert_default().merge(p.patch());
        }
        if spec.switches.len() > MAX_SWITCHES {
            errors.push(format!("{} switches: a policy has at most {MAX_SWITCHES}", spec.switches.len()));
        }
        // Read before the switches: the one it performs by may hold its home key, which only its
        // file gives.
        let found = spec.character.as_ref().and_then(|c| {
            let name = c.name.trim();
            let copy = files.carried.and_then(|c| c.character(name));
            copy.unwrap_or_else(|| crate::learned::find(name, files.characters)).map_err(|e| errors.push(format!("character: {e}"))).ok()
        });
        let mut asked = spec.switches.clone();
        if let Some((c, w)) = spec.character.as_ref().and_then(|c| c.when.as_ref().map(|w| (c, w))) {
            // A character that is not found has no home key. The policy is refused for its name
            // then, and any key on the keyboard keeps the switch from being named as wrong too.
            let home = found.as_ref().map_or(NOTE_MIN, |f| f.home_key());
            let by = asked.iter_mut().filter(|s| s.id.trim() == w.switch.trim()).filter_map(|s| s.notes.as_mut());
            by.filter(|n| n.panel == c.panel && n.keys.is_empty()).for_each(|n| n.keys.push(home));
        }
        let mut switches: Vec<CompiledSwitch> = Vec::new();
        for (i, s) in asked.iter().enumerate() {
            let at = format!("switches[{i}] ({})", s.id.trim());
            if s.quiet_ms.is_some() && spec.character.as_ref().is_some_and(|c| {
                c.when.iter().chain(c.energy_input.iter().filter_map(|e| e.when.as_ref())).any(|w| w.switch.trim() == s.id.trim())
            }) {
                errors.push(format!("{at}: quiet_ms cannot control a character"));
            }
            if asked[..i].iter().any(|o| o.id.trim() == s.id.trim()) {
                errors.push(format!("{at}: id is used by an earlier switch"));
            }
            match compile_switch(s) {
                Ok(c) => switches.push(c),
                Err(es) => errors.extend(es.into_iter().map(|e| format!("{at}: {e}"))),
            }
        }
        let held = spec.held_notes.as_ref().map(|n| compile_notes(n, "held_notes", &mut errors));
        let sung = spec
            .sung_notes
            .as_ref()
            .map(|s| CompiledSung { detune: spec.panel_detune_cents.unwrap_or_default(), ..compile_sung(s, &mut errors) });
        // A sung move holds the old chord and the new one for one tick.
        let sung_notes = sung.as_ref().map_or(0, |s| 2 * s.voices.len());
        let switch_notes: usize = switches.iter().filter_map(|s| s.notes.as_ref()).chain(&held).map(|n| n.1.len()).sum::<usize>() + sung_notes;
        if switch_notes > MAX_NOTES {
            errors.push(format!("the switches, held_notes and sung_notes hold {switch_notes} notes together: at most {MAX_NOTES}"));
        }
        if let Some(d) = spec.panel_detune_cents
            && let Some(c) = d.iter().find(|c| !(c.is_finite() && (-100.0..=100.0).contains(*c)))
        {
            errors.push(format!("panel_detune_cents {c} is outside -100 to 100"));
        }
        if let Some(v) = &spec.vocoder_voice {
            errors.extend(v.check().err());
            if !spec.vocoder {
                errors.push("vocoder_voice is the software vocoder's: set vocoder true with it".into());
            }
        }
        errors.extend(spec.sloppy.and_then(|s| s.validate().err()));
        // A switch a character names, by its place in the spec's list: the compiled list is short
        // of every switch that did not compile, and by then the policy is refused anyway.
        let named = |w: &PolicyWhen| asked.iter().position(|s| s.id.trim() == w.switch.trim());
        let (mut character_switch, mut energy_gate) = (None, None);
        let character = spec.character.as_ref().and_then(|c| {
            if let Some(why) = found.as_ref().filter(|_| c.recite).and_then(|f| f.recital().err()) {
                errors.push(format!("character: {} cannot recite, its file does not hold its recordings' order ({why}). Leave recite out and it improvises", c.name.trim()));
            }
            errors.extend(c.energy_input.as_ref().and_then(|e| e.check().err()));
            errors.extend(c.lift_input.as_ref().and_then(|l| l.check().err()));
            if let Some(w) = c.energy_input.as_ref().and_then(|e| e.when.as_ref()) {
                match named(w) {
                    Some(s) => energy_gate = Some((s, w.on)),
                    None => errors.push(format!("character.energy_input: when names switch {:?}, which the policy does not have", w.switch)),
                }
            }
            if !(1..=3).contains(&c.panel) {
                errors.push(format!("character: panel {} is not 1, 2 or 3", c.panel));
                return None;
            }
            if let Some(w) = &c.when {
                // The character sends no note, so the switch must hold the one that sounds.
                let top = |s: usize| asked[s].notes.as_ref().filter(|n| n.panel == c.panel).and_then(|n| n.keys.iter().copied().max());
                match named(w) {
                    None => errors.push(format!("character.when names switch {:?}, which the policy does not have", w.switch)),
                    Some(_) if !w.on => errors.push(format!(
                        "character.when: on is false, and switch {:?} holds its notes only while it is on, so the character would perform with no note sounding",
                        w.switch
                    )),
                    Some(s) => match top(s) {
                        Some(key) => character_switch = Some((s, key)),
                        None => errors.push(format!(
                            "character.when: switch {:?} holds no note on panel {}; the character sends none of its own, so give the switch notes on that panel: they sound it, and the highest is the key it reads",
                            w.switch, c.panel
                        )),
                    },
                }
            }
            found.map(|f| (usize::from(c.panel - 1), f))
        });
        let mirror = spec.mirror_keys.as_ref().map(|m| {
            let mut panels = Vec::new();
            for &p in &m.panels {
                if !(2..=3).contains(&p) {
                    errors.push(format!("mirror_keys: panel {p} is not 2 or 3 (LEFT plays the keyboard itself)"));
                } else if panels.contains(&usize::from(p - 1)) {
                    errors.push(format!("mirror_keys: panel {p} is listed twice"));
                } else {
                    panels.push(usize::from(p - 1));
                }
            }
            if m.panels.is_empty() {
                errors.push("mirror_keys: give panels, 2 or 3 or both".into());
            }
            let velocity = m.velocity.unwrap_or(KEYBOARD_VELOCITY);
            if !(1..=127).contains(&velocity) {
                errors.push(format!("mirror_keys: velocity {velocity} is outside 1 to 127"));
            }
            (panels, velocity)
        });
        let mut rules: Vec<Compiled> = Vec::new();
        let mut bands: Vec<[f32; 2]> = Vec::new();
        let mut synth_bands: Vec<[f32; 2]> = Vec::new();
        for (i, r) in spec.rules.iter().enumerate() {
            let at = format!("rules[{i}] ({})", r.id.trim());
            if spec.rules[..i].iter().any(|o| o.id.trim() == r.id.trim()) {
                errors.push(format!("{at}: id is used by an earlier rule"));
            }
            let when = match &r.when {
                None => None,
                Some(w) => match spec.switches.iter().position(|s| s.id.trim() == w.switch.trim()) {
                    Some(s) => Some((s, w.on)),
                    None => {
                        errors.push(format!("{at}: when names switch {:?}, which the policy does not have", w.switch));
                        None
                    }
                },
            };
            match compile(r) {
                Ok(mut c) => {
                    c.gate = when;
                    // A band rule's edges go into the list its source reads, so the mic and the
                    // synth's own output can each be listened to in their own ranges.
                    if let Some(b) = r.band_hz {
                        let list = if c.input == PolicyInput::SynthBandDbfs { &mut synth_bands } else { &mut bands };
                        c.band = Some(list.iter().position(|&x| x == b).unwrap_or_else(|| {
                            list.push(b);
                            list.len() - 1
                        }));
                    }
                    // Two rules share an output only when one acts while a switch is on and the
                    // other while the same switch is off.
                    let exclusive = |q: &Compiled| matches!((q.gate, c.gate), (Some((a, x)), Some((b, y))) if a == b && x != y);
                    for o in &c.outputs {
                        if let Some(other) = rules.iter().find(|q| !exclusive(q) && q.outputs.iter().any(|p| p.target == o.target && p.cc == o.cc)) {
                            errors.push(format!("{at}: {} is written by rule {} too; one rule per output", o.label, other.id));
                        }
                        // A rule that rests while the switch is on may share its patch's field:
                        // the switch puts back what the rule left, and the rule goes on from there.
                        let sets = |(k, s): &(usize, &CompiledSwitch)| c.gate != Some((*k, false)) && s.ccs.iter().any(|&(t, cc, _)| (t, cc) == (o.target, o.cc));
                        if let Some((_, s)) = switches.iter().enumerate().find(sets) {
                            errors.push(format!("{at}: {} is set by switch {} too; a switch's patch shares a field only with a rule that rests while it is on", o.label, s.id));
                        }
                    }
                    rules.push(c);
                }
                Err(es) => errors.extend(es.into_iter().map(|e| format!("{at}: {e}"))),
            }
        }
        let outputs: usize = rules.iter().map(|r| r.outputs.len()).sum();
        for (off, name, why) in [
            (PolicyInput::VoicePitchOffCents, "voice_pitch_off_cents", "it reads the pitch against the note they sound"),
            (PolicyInput::VoiceChordOffCents, "voice_chord_off_cents", "it reads the pitch against the note they sound"),
            (PolicyInput::VoiceNoteMs, "voice_note_ms", "it is the length of the last note they sounded"),
            (PolicyInput::VoiceAttackMs, "voice_attack_ms", "it is the length of the last note they sounded"),
            (PolicyInput::VoiceVibratoCents, "voice_vibrato_cents", "it reads the pitch against the note they sound"),
            (PolicyInput::VoiceStraightMs, "voice_straight_ms", "it times the note they sound"),
            (PolicyInput::VoiceWobbleCents, "voice_wobble_cents", "it reads the pitch against the note they sound"),
            (PolicyInput::VoiceTempoBpm, "voice_tempo_bpm", "it is read from the onsets of the notes they sound"),
            (PolicyInput::VoiceGapMs, "voice_gap_ms", "it is the silence between the notes they sound"),
            (PolicyInput::VoiceRingMs, "voice_ring_ms", "it is the length of the last note they sounded"),
            (PolicyInput::VoiceLevelHeldDbfs, "voice_level_held_dbfs", "it holds the level while the notes they sound let go"),
            (PolicyInput::VoiceLevelLineDbfs, "voice_level_line_dbfs", "it reads the line of the notes they sound"),
            (PolicyInput::VoiceLevelHeldOwnDb, "voice_level_held_own_db", "it is learned from the notes they sound"),
            (PolicyInput::VoiceLevelLineOwnDb, "voice_level_line_own_db", "it is learned from the notes they sound"),
            (PolicyInput::VoiceSungNote, "voice_sung_note", "it is the note they sound"),
            (PolicyInput::VoiceSungRegister, "voice_sung_register", "it places the note they sound in the range they have sounded"),
            (PolicyInput::VoiceBrightDb, "voice_bright_db", "it is learned from the notes they sound"),
            (PolicyInput::VoiceBreathiness, "voice_breathiness", "it is learned from the notes they sound"),
        ] {
            // Of these a character's lift reads only voice_sung_register; its check refuses the rest.
            let lifts = spec.character.as_ref().and_then(|c| c.lift_input.as_ref()).is_some_and(|l| l.input == off);
            if spec.sung_notes.is_none() && (lifts || spec.rules.iter().any(|r| r.input == off)) {
                errors.push(format!("{name} needs sung_notes: {why}"));
            }
            if spec.switches.iter().any(|s| s.input == off) || spec.rules.iter().any(|r| r.duck.as_ref().is_some_and(|d| d.input == off)) {
                errors.push(format!("{name} is for a rule's input only, not a switch's or a duck's"));
            }
        }
        let own_level = spec
            .rules
            .iter()
            .flat_map(|r| std::iter::once(r.input).chain(r.duck.as_ref().map(|d| d.input)).chain(r.motion.iter().flat_map(RuleMotion::inputs)))
            .chain(spec.switches.iter().map(|s| s.input))
            .chain(spec.character.iter().flat_map(PolicyCharacter::inputs))
            .any(PolicyInput::reads_own_level);
        if spec.sung_notes.is_none() && own_level {
            errors.push("voice_level_own_db, voice_band_own_db and voice_consonant_own_db need sung_notes: the loud level is learned from the notes they sound".into());
        }
        let match_level = |r: &PolicyRule| r.input == PolicyInput::VoiceMatch && matches!(r.map, PolicyMap::Linear { .. });
        if spec.sung_notes.is_none() && spec.rules.iter().any(match_level) {
            errors.push("voice_match on ch_volume needs sung_notes: the loud level is learned from the notes they sound".into());
        }
        if let Some(k) = &spec.key_voice {
            errors.extend(k.check().err());
            if spec.sung_notes.is_none() {
                errors.push("key_voice needs sung_notes: the keys speak against the loud level learned from the notes they sound".into());
            }
        }
        if outputs > MAX_OUTPUTS {
            errors.push(format!("{outputs} outputs (a rule's field on each of its panels): at most {MAX_OUTPUTS}"));
        }
        if let Some(phrase) = &phrase {
            errors.extend(phrase::not_beside_a_phrase(phrase, &spec, &rules, &switches));
        }
        let gesture = spec.gesture.as_ref().and_then(|g| gesture::Gesture::compile(g, spec.phrase.is_some(), files, &mut errors));
        if let Some(g) = &gesture {
            errors.extend(g.not_beside(&spec, &rules, &switches));
        }
        if !errors.is_empty() {
            return Err(format!("the policy is not valid: {}", errors.join("; ")));
        }
        let mirror_multi_only = spec.mirror_keys.as_ref().is_some_and(|m| m.multi_channel_only == Some(true));
        let pushed = Pushed::of(&spec.name);
        Ok(Self {
            spec,
            rules,
            voice_gate_dbfs: gate,
            switches,
            mirror,
            mirror_multi_only,
            bands,
            synth_bands,
            held,
            sung,
            character,
            character_switch,
            energy_gate,
            phrase,
            gesture,
            pushed,
            witness: false,
            single: false,
        })
    }

    /// The constant detune of each panel's pots for the run, cents to sound, if the policy sets one.
    pub fn panel_detune_cents(&self) -> Option<[f32; 3]> {
        self.spec.panel_detune_cents
    }

    /// Time in ms to confirm a sung onset within a 50-cent pitch span.
    /// None when the policy plays no sung notes, including listen-only policies.
    pub fn sung_onset_ms(&self) -> Option<f64> {
        self.sung_chord().map(|s| s.onset_s * 1000.0)
    }

    /// The sung notes when they play a chord: None with no sung_notes or with no voices.
    fn sung_chord(&self) -> Option<&CompiledSung> {
        self.sung.as_ref().filter(|s| !s.voices.is_empty())
    }

    /// Parse and check a policy from JSON.
    pub fn from_json(v: &Value) -> Result<Self, String> {
        Self::from_json_with_files(v, Files::default())
    }

    /// `from_json`, checked as `with_files` checks.
    pub fn from_json_with_files(v: &Value, files: Files) -> Result<Self, String> {
        let spec: PolicySpec = serde_json::from_value(v.clone()).map_err(|e| format!("the policy does not parse: {e}"))?;
        Self::with_files(spec, files)
    }

    pub fn spec(&self) -> &PolicySpec {
        &self.spec
    }

    /// The character this policy loaded. Compare its contents as `Runner::replace`
    /// does, even when a new recording was saved under the same name.
    pub fn performed_character(&self) -> Option<&crate::learned::Held> {
        self.character.as_ref().map(|(_, c)| c)
    }

    /// The sentence this policy loaded, as [`Self::performed_character`] gives its character.
    pub fn performed_phrase(&self) -> Option<&Phrase> {
        self.phrase.as_deref()
    }

    /// The movement this policy loaded, in the same way.
    pub fn performed_expression(&self) -> Option<&crate::expression::Expression> {
        self.gesture.as_ref().map(gesture::Gesture::shape)
    }

    pub fn name(&self) -> &str {
        self.spec.name.trim()
    }

    pub fn voice_gate_dbfs(&self) -> f32 {
        self.voice_gate_dbfs
    }

    /// The inputs that conduct the character's energy and lift its register, if any do.
    fn character_inputs(&self) -> impl Iterator<Item = PolicyInput> + '_ {
        self.spec.character.iter().flat_map(PolicyCharacter::inputs)
    }

    /// Whether any rule or switch, or the character's energy or lift, reads the mic.
    pub fn needs_voice(&self) -> bool {
        self.rules.iter().any(|r| r.reads().any(PolicyInput::needs_voice))
            || self.switches.iter().any(|s| s.input.needs_voice())
            || self.sung.is_some()
            || self.character_inputs().any(PolicyInput::needs_voice)
    }

    /// Whether keys held with no voice stay silent under this policy. True when, with a key down,
    /// every panel's mixer volume is written by rules that read the mic and fall to 0 without it
    /// (`Compiled::shut_without_voice`), and by nothing else: no rule on the keys or the clock, no
    /// character, which plays its panel's volume from the keys, and no `key_voice`, which speaks to
    /// those rules for the keys. A switch sets no volume (`switch_ccs`). A rule that follows the off
    /// state of a switch on the keys rests while a key is held, so it does not count as a writer.
    /// No factory policy is so: Talkbox, Match, Voice, Sing and Robot carry a key voice, Chirp,
    /// chirp_voice and Weird answer the keys themselves, and Vocoder writes no volume.
    ///
    /// It says who writes the volumes, not where they stand. A reader that tells the person the
    /// keys are waiting reads the three volumes in the live patch too.
    pub fn keys_wait_for_voice(&self) -> bool {
        if self.character.is_some() || self.spec.key_voice.is_some() {
            return false;
        }
        let rests_with_keys = |r: &Compiled| {
            r.gate.is_some_and(|(s, on)| !on && self.switches[s].input == PolicyInput::KeysHeld && self.switches[s].on_at <= 1.0)
        };
        (0..3).all(|p| {
            let mut writers = self.rules.iter().filter(|r| !rests_with_keys(r) && r.outputs.iter().any(|o| o.volume_of == Some(p))).peekable();
            writers.peek().is_some() && writers.all(Compiled::shut_without_voice)
        })
    }

    /// Whether the keys alone make this policy sound, so that a run with no microphone is worth
    /// starting: it has a key voice, a character (which performs under a held key), or a rule that
    /// opens a volume from a key input or while a switch on one is on. Of the factory policies all but
    /// Vocoder, whose words are the voice's. A phrase is said from the keys too.
    pub fn keys_suffice(&self) -> bool {
        let from_keys = |i: PolicyInput| !i.needs_voice() && !i.needs_synth() && i != PolicyInput::TimeS;
        self.spec.key_voice.is_some()
            || self.phrase.is_some()
            || self.gesture.is_some()
            || self.character.is_some()
            || self.rules.iter().filter(|r| r.outputs.iter().any(|o| o.volume_of.is_some())).any(|r| {
                from_keys(r.input) || r.gate.is_some_and(|(s, on)| on && from_keys(self.switches[s].input))
            })
    }

    /// Whether any rule or switch, or the character's energy or lift, reads the synth's own output.
    pub fn needs_synth(&self) -> bool {
        self.rules.iter().any(|r| r.reads().any(PolicyInput::needs_synth))
            || self.switches.iter().any(|s| s.input.needs_synth())
            || self.character_inputs().any(PolicyInput::needs_synth)
    }

    /// Each rule and switch that reads the mic: its input and its smoothing time constant, ms.
    pub fn voice_rules(&self) -> Vec<(PolicyInput, f64)> {
        let rules = self.rules.iter().map(|r| (r.input, r.tau_s));
        let switches = self.switches.iter().map(|s| (s.input, s.tau_s));
        rules.chain(switches).filter(|(i, _)| i.needs_voice()).map(|(i, tau)| (i, tau * 1000.0)).collect()
    }

    /// Each rule and switch that reads the synth's own output: its input and its smoothing time
    /// constant, ms.
    pub fn synth_rules(&self) -> Vec<(PolicyInput, f64)> {
        let rules = self.rules.iter().map(|r| (r.input, r.tau_s));
        let switches = self.switches.iter().map(|s| (s.input, s.tau_s));
        rules.chain(switches).filter(|(i, _)| i.needs_synth()).map(|(i, tau)| (i, tau * 1000.0)).collect()
    }

    /// The bands the voice_band_dbfs rules read, in the order `PolicyInputs::band_dbfs` gives them.
    pub fn voice_bands(&self) -> &[[f32; 2]] {
        &self.bands
    }

    /// The bands the synth_band_dbfs rules read, in the order `PolicyInputs::synth_band_dbfs` gives
    /// them.
    pub fn synth_bands(&self) -> &[[f32; 2]] {
        &self.synth_bands
    }

    /// Whether the policy plays notes: a phrase, mirrored keys, held notes or a switch's notes. Each
    /// panel needs its own MIDI channel for that. A mirror for a multi-channel synth only does not
    /// count: in single-channel mode `on_single_channel` drops it. Nor do sung notes that put the
    /// keys first, which it cuts to one voice.
    pub fn plays_notes(&self) -> bool {
        self.witness || self.phrase.is_some() || (self.mirror.is_some() && !self.mirror_multi_only)
            || self.gesture.as_ref().is_some_and(|g| g.strikes())
            || self.held.is_some()
            || self.sung_chord().is_some_and(|s| s.keys_first_s.is_none())
            || self.switches.iter().any(|s| s.notes.is_some())
    }

    /// Chirp's keyboard arrangement, including renamed policies. Only the
    /// physical keys may drive CENTER's mirror while they are down. A held
    /// note, a switch or a sung part there could own the same pitch. A phrase, and a gesture that
    /// alone plays notes, starts again on a key struck again.
    pub fn follows_physical_repeats(&self) -> bool {
        let alone = self.gesture.is_some() && self.mirror.is_none() && self.held.is_none() && self.sung.is_none() && self.switches.iter().all(|s| s.notes.is_none());
        if self.phrase.is_some() || alone { return !self.single; }
        !self.single && !self.spec.vocoder && !self.witness
            && matches!(self.character, Some((0, _))) && self.character_switch.is_none()
            && self.mirror.as_ref().is_some_and(|(panels, _)| panels == &[1])
            && self.held.is_none()
            && self.switches.iter().all(|s| !matches!(s.notes, Some((1, _, _))))
            && self.sung.as_ref().is_none_or(|s| s.keys_first_s.is_some())
    }

    /// The policy as it runs on a single-channel synth, where one note plays every panel: a mirror
    /// marked `multi_channel_only` is dropped, since the keyboard already plays every panel there,
    /// and sung notes that put the keys first keep their first voice alone. Unchanged otherwise.
    pub fn on_single_channel(mut self) -> Self {
        if self.mirror_multi_only {
            self.mirror = None;
        }
        if let Some(s) = self.sung.as_mut().filter(|s| s.keys_first_s.is_some()) {
            s.voices.truncate(1);
        }
        self.single = true;
        self
    }

    /// What a push does to this policy (`push::PUSHES`); `None` for one that has no push.
    pub fn push(&self) -> Option<&'static crate::push::Push> {
        if self.witness { return Some(&witness::PUSH); }
        crate::push::of(&self.spec.name)
    }

    /// The fields a push moves on this policy beside its volumes.
    pub fn push_fields(&self) -> impl Iterator<Item = (CcTarget, u8)> + '_ {
        // Chirp's scream is its own rule's, and chirp_voice has none.
        let has = |t, cc| self.pushed != Some(Pushed::Chirp) || self.rules(t, cc);
        self.pushed.iter().flat_map(|p| p.fields()).copied().filter(move |&(t, cc)| has(t, cc))
    }

    /// Whether a rule writes `cc` on `target`.
    fn rules(&self, target: CcTarget, cc: u8) -> bool {
        self.rules.iter().flat_map(|r| &r.outputs).any(|o| (o.target, o.cc) == (target, cc))
    }

    /// The CCs that bring `live` to this policy's setup while it runs: what the setup changes, less
    /// every output a rule or a phrase writes, which has it where it wants it. PEAK of CENTER stays in
    /// beside a phrase: only a character writes that, and sends it again at the next tick.
    pub fn setup_beside_rules(&self, live: &HardwarePatch) -> Vec<(CcTarget, u8, u8)> {
        let Some(setup) = &self.spec.setup else { return Vec::new() };
        let mut sem = SemanticPatch::from_hardware(live);
        // Written back unchanged first: a CC the codec rounds is no change of the setup's.
        let (mut was, mut want) = (live.clone(), live.clone());
        sem.write_into(&mut was);
        sem.apply(setup);
        sem.write_into(&mut want);
        let characters_own = (CcTarget::Panel(1), panel::DLPF_PEAK);
        want.diff(&was).filter(|&(t, cc, _)| !self.rules(t, cc) && (!self.phrase_writes(t, cc) || (t, cc) == characters_own)).collect()
    }

    /// What this policy's setup makes of a control whatever stands there; `None` for one it leaves as it
    /// is.
    fn setup_says(&self) -> impl Fn(CcTarget, u8) -> Option<u8> + use<> {
        let over = |value: u8| {
            let mut base = HardwarePatch { panels: [[value; 128]; 3], mixer: [value; 128], ..Default::default() };
            if let Some(setup) = &self.spec.setup {
                SemanticPatch::from_hardware(&base).applied(setup).write_into(&mut base);
            }
            base
        };
        let (low, high) = (over(0), over(127));
        move |target, cc| Some(low.get(target, cc)).filter(|&value| value == high.get(target, cc))
    }

    /// Where the spec has the phrase's controls start.
    fn phrase_set(&self) -> PhraseMove {
        self.spec.phrase.as_ref().map(|p| p.set).unwrap_or_default()
    }

    fn phrase_writes(&self, target: CcTarget, cc: u8) -> bool {
        self.phrase.as_ref().is_some_and(|p| p.writes().any(|f| f == (target, cc)))
    }

    /// Where the spec has the gesture's controls start.
    fn gesture_set(&self) -> GestureMove {
        self.spec.gesture.as_ref().map(PolicyGesture::set).unwrap_or_default()
    }

    /// Whether a run writes `cc` on `target` after its setup: a rule's output, a switch's patch, a
    /// push, a phrase, or a character on any panel, since a key switch can move one to another panel.
    pub fn may_write(&self, target: CcTarget, cc: u8) -> bool {
        self.rules(target, cc)
            || self.phrase_writes(target, cc)
            || self.gesture.as_ref().is_some_and(|g| g.fields().any(|f| f == (target, cc)))
            || self.push_fields().any(|f| f == (target, cc))
            || self.switches.iter().flat_map(|s| &s.ccs).any(|&(t, c, _)| (t, c) == (target, cc))
            || self.character.is_some()
                && if target == CcTarget::Mixer { mixer::CH_VOLUME.contains(&cc) } else { CHARACTER_CCS.contains(&cc) }
    }

    /// Whether the run needs `panel` (0 LEFT to 2 RIGHT) to be on at the mixer: it sets that
    /// channel, by a rule or its setup, or plays notes or performs a character there.
    pub fn plays_panel(&self, panel: usize) -> bool {
        if self.witness || self.phrase.is_some() { return panel < 3; }
        let by_setup = self.spec.setup.as_ref().and_then(|s| s.mixer.as_ref()).is_some_and(|m| {
            let channel = [(m.ch1_on, m.ch1_volume), (m.ch2_on, m.ch2_volume), (m.ch3_on, m.ch3_volume)][panel];
            channel.0 == Some(true) || channel.1.is_some()
        });
        by_setup
            || self.gesture.as_ref().is_some_and(|g| g.names(panel))
            || self.rules.iter().flat_map(|r| &r.outputs).any(|o| (o.target, o.cc) == (CcTarget::Mixer, mixer::CH_VOLUME[panel]))
            || self.character.as_ref().is_some_and(|c| c.0 == panel)
            || self.mirror.as_ref().is_some_and(|m| m.0.contains(&panel))
            || self.held.as_ref().is_some_and(|h| h.0 == panel)
            || self.sung.as_ref().is_some_and(|s| s.voices.iter().any(|v| v.0 == panel))
            || self.switches.iter().filter_map(|s| s.notes.as_ref()).any(|n| n.0 == panel)
    }

    /// In words, the panels this policy plays that are switched off on the mixer of `live`; none
    /// when every one is on.
    pub fn panels_off(&self, live: &HardwarePatch) -> Option<String> {
        let off: Vec<usize> = (0..3).filter(|&p| self.plays_panel(p) && live.get(CcTarget::Mixer, mixer::CH_ON[p]) < 64).collect();
        if off.is_empty() {
            return None;
        }
        let names = off.iter().map(|&p| crate::cc::PANEL_NAMES[p]).collect::<Vec<_>>().join(" and ");
        let switches = off.iter().map(|p| format!("CHANNEL {}", p + 1)).collect::<Vec<_>>().join(" and ");
        let (is, them) = if off.len() == 1 { ("is", "it") } else { ("are", "them") };
        Some(format!("{names} {is} silent: {switches} {is} switched off on the mixer. Switch {them} on to hear {them}"))
    }

    /// Outputs over every rule: the most CCs one tick can send.
    pub fn outputs(&self) -> usize {
        self.rules.iter().map(|r| r.outputs.len()).sum()
    }

    /// Every output's label with its rule's id and rate limit, for reports.
    pub fn plan(&self) -> Value {
        json!({
            "name": self.name(),
            "rules": self.rules.iter().map(|r| json!({
                "id": r.id,
                "input": r.input,
                "input_unit": r.input.unit(),
                "smoothing_ms": r.tau_s * 1000.0,
                "hysteresis_steps": r.hysteresis,
                "max_rate_hz": (1.0 / r.min_interval_s * 10.0).round() / 10.0,
                "outputs": r.outputs.iter().map(|o| o.label.clone()).collect::<Vec<_>>(),
                "band_hz": r.band.map(|b| match r.input {
                    PolicyInput::SynthBandDbfs => self.synth_bands[b],
                    _ => self.bands[b],
                }),
                "when": r.gate.map(|(s, on)| json!({ "switch": self.switches[s].id, "on": on })),
                "duck": r.duck.map(|d| json!({ "input": d.input, "from": [d.from.0, d.from.1], "attack_ms": d.attack_s * 1000.0, "release_ms": d.release_s * 1000.0 })),
                "motion": r.motion,
                "strike": r.strike,
            })).collect::<Vec<_>>(),
            "switches": self.switches.iter().map(|s| {
                let mut plan = json!({
                    "id": s.id,
                    "input": s.input,
                    "on_at": s.on_at,
                    "off_at": s.off_at,
                    "hold_ms": s.hold_s * 1000.0,
                    "release_ms": s.release_s * 1000.0,
                    "sets": s.ccs.iter().map(|&(t, cc, _)| field_name(t, cc)).collect::<Vec<_>>(),
                    "notes": s.notes.as_ref().map(|(p, keys, _)| json!({ "panel": p + 1, "keys": keys })),
                });
                if s.quiet_s > 0.0 {
                    plan["quiet_ms"] = json!(s.quiet_s * 1000.0);
                }
                plan
            }).collect::<Vec<_>>(),
            "mirror_keys_to_panels": self.mirror.as_ref().map(|(ps, _)| ps.iter().map(|p| p + 1).collect::<Vec<_>>()),
            "held_notes": self.held.as_ref().map(|(p, keys, _)| json!({ "panel": p + 1, "keys": keys })),
            "sung_notes": self.sung.as_ref().map(|s| json!({
                "voices": s.voices.iter().map(|&(p, semi)| json!({ "panel": p + 1, "semitones": semi })).collect::<Vec<_>>(),
                "transpose_semitones": s.transpose,
                "on_level_dbfs": s.on_level,
                "change_cents": s.change * 100.0,
                "change_ms": s.change_s * 1000.0,
                "onset_ms": s.onset_s * 1000.0,
                "release_ms": s.release_s * 1000.0,
                "ornament_ms": s.ornament_s * 1000.0,
                "centre_ms": s.centre_s * 1000.0,
                "pitch": s.pitch,
                "key": if s.auto { Some(SingKey { scale: SingScale::Auto, ..Default::default() }) } else { s.key },
                "meter": s.meter.map(|(beats, period)| json!({ "beats": beats, "bpm": (60.0 / period).round() as u16 })),
            })),
            "panel_detune_cents": self.spec.panel_detune_cents,
            "vocoder": self.spec.vocoder,
            "vocoder_voice": self.spec.vocoder_voice,
            "sloppy": self.spec.sloppy,
            "character": self.spec.character,
            "key_voice": self.spec.key_voice,
            "character_by_switch": self.character_switch.map(|(s, key)| json!({ "switch": self.switches[s].id, "key": key })),
            "phrase": self.phrase.as_ref().map(|p| json!({
                "name": p.name(),
                "says": p.says(),
                // At the speed it starts with, as a gesture's.
                "seconds": (p.seconds() / self.phrase_set().speed.unwrap_or(1.0) * 100.0).round() / 100.0,
                "home_key": p.home_key(),
            })),
            "gesture": self.gesture.as_ref().map(|g| g.plan(self.gesture_set())),
            "push": self.push().map(|p| json!({ "word": p.word, "moves": p.moves })),
            "most_notes": MAX_NOTES,
            "outputs": self.outputs(),
            "most_ccs_per_tick": self.most_ccs_per_tick(),
            "tick_hz": TICK_HZ,
        })
    }

    /// `plan` with the values a gesture sends on the sound `live`, under this policy's setup.
    pub fn plan_on(&self, live: &HardwarePatch) -> Value {
        let mut plan = self.plan();
        if let Some(g) = &self.gesture {
            let (mut sound, mut sem) = (live.clone(), SemanticPatch::from_hardware(live));
            if let Some(setup) = &self.spec.setup {
                sem.apply(setup);
                sem.write_into(&mut sound);
            }
            plan["gesture"]["controls"] = g.controls(self.gesture_set(), &sound);
            if let Some(says) = g.held_back(self.gesture_set(), &sound) {
                plan["gesture"]["held_back"] = json!(says);
            }
        }
        plan
    }

    /// The most CCs one tick can send: each output once, every field a push, a phrase or a gesture moves once, and
    /// every switch's patch once. Two rules share an output only when they take turns on one switch, and a
    /// tick runs only the one whose state the switch is in, so a shared output sends at most once.
    /// A push writes in place of the rule it shares a field with.
    pub fn most_ccs_per_tick(&self) -> usize {
        let mut outputs: Vec<(CcTarget, u8)> = Vec::new();
        for o in self.rules.iter().flat_map(|r| &r.outputs).map(|o| (o.target, o.cc)).chain(self.push_fields()) {
            if !outputs.contains(&o) {
                outputs.push(o);
            }
        }
        outputs.len()
            + self.switches.iter().map(|s| s.ccs.len()).sum::<usize>()
            + self.character.as_ref().map_or(0, |_| CHARACTER_CCS.len() + 1)
            + self.phrase.as_ref().map_or(0, |p| p.writes().count())
            + self.gesture.as_ref().map_or(0, |g| g.fields().count())
    }
}

/// A note a tick decided to start or stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteEvent {
    /// Panel, 0-based.
    pub panel: u8,
    pub note: u8,
    /// 0 for a note-off.
    pub velocity: u8,
}

impl NoteEvent {
    /// The MIDI message on the panel's channel.
    pub fn midi(self) -> [u8; 3] {
        let ch = crate::cc::PANEL_CHANNELS[usize::from(self.panel.min(2))];
        // Held to 127, not masked: a velocity of 128 masked is 0, which is a note-off, and a note
        // masked is another key.
        let note = self.note.min(127);
        if self.velocity == 0 { [0x80 | ch, note, 0] } else { [0x90 | ch, note, self.velocity.min(127)] }
    }
}

/// One CC a tick decided to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub target: CcTarget,
    pub cc: u8,
    pub value: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct OutState {
    sent: Option<u8>,
    sent_at: Option<f64>,
    /// A return to full gain can outlast this output’s rate limit.
    release_pending: bool,
    sends: u64,
    saver_caps: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct RuleState {
    /// Previous two valid formant readings in Hz, oldest first, for median_follow.
    formants: Option<[f64; 2]>,
    /// Smoothed input, in octaves for a frequency.
    smoothed: Option<f64>,
    last_t: Option<f64>,
    outs: Vec<OutState>,
    /// The duck's gain and when it was last stepped.
    duck_gain: Option<f64>,
    duck_t: Option<f64>,
    /// The duck came back to 1 this tick.
    released: bool,
    motion: MotionState,
    /// The key press the rule's strike runs from.
    struck: Option<Struck>,
    /// What it sent last was the push's (`push::louder`, a deeper match), so its own value goes out
    /// exactly the first tick without one.
    pushed: bool,
}

/// The mixer volume cap the speaker saver puts on `panel` in `live`, if the panel is hot.
pub fn saver_cap(live: &HardwarePatch, panel: usize) -> Option<u8> {
    let hot = SafetyLimiter::hot_panels(live);
    hot.contains(&panel).then_some(if hot.len() == 3 { CAP_STACKED } else { CAP_SINGLE })
}

#[derive(Debug, Clone, Default, PartialEq)]
struct SwitchState {
    on: bool,
    smoothed: Option<f64>,
    last_t: Option<f64>,
    changed_at: Option<f64>,
    /// Start of uninterrupted quiet on the tick and input clocks. The notes are still down.
    quiet_since: Option<(f64, f64)>,
    /// Last advancing microphone endpoint and the tick that first saw it.
    quiet_window: Option<(f64, f64)>,
    /// While on: when the value fell to off_at. The notes are off from here, unless a character
    /// performs by the switch (`Runner::tick_notes`), and the switch turns off its `release_s`
    /// later.
    falling: Option<f64>,
    /// While on: each CC the patch set, with its value before.
    saved: Vec<SwitchCc>,
    flips: u64,
}

impl SwitchState {
    /// An offline input can use tick time. Once the mic supplies a clock, a duplicate
    /// callback cannot advance quiet time and a missing endpoint cannot switch clocks.
    fn fresh_window(&mut self, now: f64, end: Option<f64>) -> Option<f64> {
        if end.is_none() && self.quiet_window.is_none() {
            return Some(now);
        }
        let Some(end) = end.filter(|w| w.is_finite() && *w >= 0.) else {
            self.quiet_since = None;
            return None;
        };
        if let Some((last, advanced)) = self.quiet_window {
            // A 2048-frame callback at 48 kHz takes 42.7 ms. A fixed 40 ms
            // cutoff would restart the quiet timer forever. For a longer step
            // require the clocks to agree to within one poll plus wake jitter.
            // Repeated polls cannot advance the timer or prove a discontinuity.
            let (audio, elapsed) = (end - last, now - advanced);
            if audio < 0. || (audio.max(elapsed) > 0.040 && audio > 0. && (audio - elapsed).abs() > 1.5 / TICK_HZ) {
                self.quiet_since = None;
            }
            if end <= last {
                return None;
            }
        } else {
            self.quiet_since = None;
        }
        self.quiet_window = Some((end, now));
        Some(end)
    }
}

/// One step of a one-pole filter at `now_s` from `(smoothed, last_t)` toward `g`, restarting
/// after a gap.
fn smooth(prev: Option<f64>, last_t: Option<f64>, tau_s: f64, now_s: f64, g: f64) -> f64 {
    match (prev, last_t) {
        (Some(y), Some(t)) if now_s - t <= GAP_RESET_S => {
            let dt = (now_s - t).max(0.0);
            let alpha = if tau_s <= 0.0 { 1.0 } else { 1.0 - (-dt / tau_s).exp() };
            y + alpha * (g - y)
        }
        _ => g,
    }
}

/// A sung onset still waiting for time, steadier pitch, or both.
#[derive(Debug, Clone, Copy)]
pub struct PendingOnset {
    pub age_s: f64,
    pub required_s: f64,
    pub wait_met: bool,
    pub spread_semitones: f64,
}

/// What the sung notes remember between ticks.
#[derive(Debug, Clone, Default, PartialEq)]
struct SungState {
    /// Last replay decision time and whether this dispatch saw a release.
    grid_time: Option<(f64, bool)>,
    /// A repeated poll or release tail may sustain a sounding voice, never
    /// introduce one that the startup guard or a switch had suppressed.
    grid_hold_only: bool,
    replay_falls: u64,
    /// The sung key sounding: the pitch rounded, before the transpose and the fold.
    key: Option<i32>,
    /// While no key sounds: the pitches read over the last onset time, with their times, and
    /// since when the voice has read as sung in a row.
    recent: Vec<(f64, f64)>,
    streak_since: Option<f64>,
    /// While a key sounds: since when the pitch has stood at least the move threshold from it.
    far_since: Option<f64>,
    /// When the voice last read as sung.
    last_sung: Option<f64>,
    /// When the voice began the note sounding, the onset time before the note started.
    began: Option<f64>,
    /// The last note's length, from `began` to its last sung reading, ms.
    last_note_ms: Option<f64>,
    /// While a key sounds: when it started or last moved, the pitches read on it over the last
    /// `SUNG_VIBRATO_WINDOW_S` as (time, semitones from the key), and since when it has been sung
    /// straight.
    note_since: Option<f64>,
    /// While a key sounds: when the voice reached it, its onset streak or the first reading that
    /// left the key before it. A move comes later by its own wait, which varies with the window.
    voice_on: Option<f64>,
    window: Vec<(f64, f64)>,
    straight_since: Option<f64>,
    /// The onsets of the last `SUNG_TEMPO_NOTES` + 1 notes, s: a start from silence at its
    /// `began`, a move at its tick.
    onsets: Vec<f64>,
    /// The last sung reading of the note before, set as it stops.
    ended: Option<f64>,
    /// The silence before the note sounding, ms, set at its onset.
    gap_ms: Option<f64>,
    /// Whether this tick's reading is sung, and the level of the last one that was, dBFS.
    sung_now: bool,
    sung_level: Option<f64>,
    /// When the last note let go (its key went to None).
    off_at: Option<f64>,
    /// While a key sounds: the key the voice is on, which an ornament moves without the chord,
    /// and when it last moved (none since the note started).
    line: Option<i32>,
    line_moved: Option<f64>,
    /// The note the voice sang as its line moved there, rounded and not snapped (`sung_semitone`).
    line_heard: Option<i32>,
    /// Whether the voice is in an ornament: its line moved within the ornament time of its
    /// move before, and has not yet stood that long on one key.
    ornament: bool,
    /// While a key sounds: the pitches read over the last `centre_ms`, with their times.
    centre: Vec<(f64, f64)>,
    /// While a key sounds: the pitches read on the line's note over the last `SUNG_OWN_WINDOW_S`,
    /// with their times, and those past the move threshold since it last left, which join them when
    /// the voice comes back. With a vibrato's peaks left out for good, the centre of a +/-100 cent
    /// one read low and its peaks moved the chord (a test shows it).
    stood: Vec<(f64, f64)>,
    away: Vec<(f64, f64)>,
    /// How far off the line's key the last sung tick measured a move from, semitones.
    off: f64,
    started: u64,
    moves: u64,
    /// Moves of the line an ornament held the chord through.
    held_moves: u64,
    /// How many notes this run has started or moved to on each key, MIDI 0 to 127.
    sung: Vec<u32>,
    /// The sung readings' level and upper-harmonic weight this run, for `VoiceBrightDb`.
    bright: BrightFit,
    /// How many readings this run has heard while a note sounds at each level, in
    /// `SUNG_LOUD_BIN_DB` bins from `SUNG_LOUD_FLOOR_DBFS` up, for `VoiceLevelHeldOwnDb`.
    levels: Vec<u32>,
    /// The sung readings' breath and cepstral peak this run, for `VoiceBreathiness`.
    breath: BreathFit,
    /// The key the notes sung so far are in, read whatever key the policy plays in.
    finder: KeyFinder,
    /// The note the voice sings on the key sounding, its pitch rounded to the semitone and not
    /// snapped to the policy's key; the last such note sung `SUNG_LINE_SETTLE_MS` or longer; and
    /// the note sounding (or the last one) less it, semitones, set at its onset:
    /// `VoiceLevelLineDbfs`.
    sung_note: Option<i32>,
    settled: Option<i32>,
    line_step: Option<i32>,
    /// The meter's grid: the meter it was laid for, a beat's time and its count from the run's
    /// first beat 1; the beat of the bar the note sounding (or the last one) started on, 1 up,
    /// None off the grid; and the notes started on a beat, and all started, under a meter.
    grid: Option<((u8, f64), f64, i64)>,
    beat: Option<u8>,
    on_beat: u64,
    metered: u64,
    /// The readings of the last `SUNG_BURST_MS` as (time, level dBFS, consonant dBFS), this
    /// tick's level, and whether the note sounding started on a consonant burst.
    heard: Vec<(f64, f64, f64)>,
    level_now: Option<f64>,
    burst_onset: bool,
    /// The note sounding, or the last one, is a key's (`step_keys`). The next voice reading that is
    /// sung ends that.
    keyed: bool,
    /// When the press that started the key's note sounding was, s; none once the note has moved on
    /// with no press or a voice has it.
    struck_at: Option<f64>,
    /// The level the volumes held the voice's note at as the keys took it over: where the change
    /// starts, since the mic is silent by then. None when they held none, and once the change is over.
    level_from: Option<f64>,
}

/// (level dB, upper-harmonic weight dB) readings kept as running sums per sung key, so the slope
/// is read within each note. A voice gets louder as it climbs without getting brighter: on
/// VocalSet's forte and pianissimo long tones the weight fell 0.62 dB a semitone (women) and 0.41
/// (men) at the median at one level, and with the key left out the women's level slope read 0.20
/// where the forte take stood 9.7 dB brighter than the pianissimo for 9.0 dB of level. Nor does
/// each note's own brightness follow a line in the key: f2's messa di voce on "a" swells on C4,
/// C5 and F#5 at median weights of -23.2, -18.5 and -23.1 dB, and a plane through level and key
/// read its slope at 0.19 where its notes' own came to 0.38 together.
#[derive(Debug, Clone, Default, PartialEq)]
struct BrightFit {
    /// Per key, MIDI 0 to 127: count, sums of level and weight, of level squared and of level
    /// times weight. Empty until the first reading.
    keys: Vec<[f64; 5]>,
}

impl BrightFit {
    fn add(&mut self, level: f64, key: i32, weight: f64) {
        if self.keys.is_empty() {
            self.keys = vec![[0.0; 5]; 128];
        }
        let s = &mut self.keys[key.clamp(0, 127) as usize];
        *s = [s[0] + 1.0, s[1] + level, s[2] + weight, s[3] + level * level, s[4] + level * weight];
        if self.n() > f64::from(2 * LEARNED_READINGS) {
            self.fade(LEARNED_READINGS);
        }
    }

    /// Weigh the readings down to `most` when there are more.
    fn fade(&mut self, most: u32) {
        let k = f64::from(most) / self.n().max(1.0);
        if k < 1.0 {
            self.keys.iter_mut().flatten().for_each(|v| *v *= k);
        }
    }

    /// How many readings it holds.
    fn n(&self) -> f64 {
        self.keys.iter().map(|s| s[0]).sum()
    }

    /// The mean level of the readings over every key, dB; None before the first.
    fn mean(&self) -> Option<f64> {
        let n = self.n();
        (n > 0.0).then(|| self.keys.iter().map(|s| s[1]).sum::<f64>() / n)
    }

    /// dB of weight per dB of level within a note: each key's readings taken about their own
    /// means, pooled over the keys, pulled toward `SUNG_BRIGHT_PRIOR_SLOPE` by
    /// `SUNG_BRIGHT_PRIOR_WEIGHT`, within `SUNG_BRIGHT_SLOPES`. A voice held at one level keeps
    /// the prior; one sung over a range of levels on its notes takes its own.
    fn slope(&self) -> f64 {
        let (mut sll, mut slw) = (SUNG_BRIGHT_PRIOR_WEIGHT, SUNG_BRIGHT_PRIOR_WEIGHT * SUNG_BRIGHT_PRIOR_SLOPE);
        for &[n, l, w, ll, lw] in self.keys.iter().filter(|s| s[0] > 0.0) {
            sll += (ll - l * l / n).max(0.0);
            slw += lw - l * w / n;
        }
        (slw / sll).clamp(SUNG_BRIGHT_SLOPES[0], SUNG_BRIGHT_SLOPES[1])
    }
}

/// Counts of values in fixed bins over `[lo, hi]` (out-of-range values land in the end bins),
/// from which a quantile is read to the bin's width.
#[derive(Debug, Clone, Default, PartialEq)]
struct Histogram {
    counts: Vec<u32>,
    n: u32,
}

impl Histogram {
    fn add(&mut self, v: f64, [lo, hi, step]: [f64; 3]) {
        let bins = ((hi - lo) / step).round() as usize;
        if self.counts.is_empty() {
            self.counts = vec![0; bins];
        }
        let i = (((v - lo) / step).floor().max(0.0) as usize).min(bins - 1);
        self.counts[i] += 1;
        self.n += 1;
        if self.n > 2 * LEARNED_READINGS {
            fade(&mut self.counts, 2 * LEARNED_READINGS, LEARNED_READINGS);
            self.n = self.counts.iter().sum();
        }
    }

    /// The `q` quantile, at its bin's middle; None while empty.
    fn quantile(&self, q: f64, [lo, _, step]: [f64; 3]) -> Option<f64> {
        if self.n == 0 {
            return None;
        }
        let rank = (q * f64::from(self.n - 1)).round() as u32;
        let mut seen = 0;
        let i = self.counts.iter().position(|&c| {
            seen += c;
            seen > rank
        })?;
        Some(lo + (i as f64 + 0.5) * step)
    }

    /// The median and the interquartile range, the latter no narrower than `min_iqr`.
    fn spread(&self, range: [f64; 3], min_iqr: f64) -> Option<(f64, f64)> {
        let (q1, m, q3) = (self.quantile(0.25, range)?, self.quantile(0.5, range)?, self.quantile(0.75, range)?);
        Some((m, (q3 - q1).max(min_iqr)))
    }
}

/// The breath (`VoiceAirDb`) and cepstral peak prominence of the sung readings this run, for
/// `VoiceBreathiness`.
#[derive(Debug, Clone, Default, PartialEq)]
struct BreathFit {
    air: Histogram,
    cpp: Histogram,
}

impl BreathFit {
    fn add(&mut self, air: f64, cpp: f64) {
        self.air.add(air, SUNG_BREATH_AIR_BINS);
        self.cpp.add(cpp, SUNG_BREATH_CPP_BINS);
    }

    /// How breathy `air` and `cpp` read against the run's own, in interquartile ranges: none
    /// before `SUNG_BREATH_WARMUP` readings.
    fn breathiness(&self, air: f64, cpp: f64) -> Option<f64> {
        if self.air.n < SUNG_BREATH_WARMUP {
            return None;
        }
        let (ma, sa) = self.air.spread(SUNG_BREATH_AIR_BINS, SUNG_BREATH_MIN_IQR[0])?;
        let (mc, sc) = self.cpp.spread(SUNG_BREATH_CPP_BINS, SUNG_BREATH_MIN_IQR[1])?;
        Some((air - ma) / sa + (mc - cpp) / sc)
    }
}

/// Semitones squared added to the spread of the pitch before a reading's line in it is fitted.
/// With little range sung the line stays near flat instead of chasing a few notes.
pub const VOICING_KEY_RIDGE: f64 = 4.0;
/// The narrowest spread a reading is divided by: the cepstral peak (dB), the spectral tilt (dB per
/// octave) and H1-A1 (dB).
pub const VOICING_MIN_SD: [f64; 3] = [0.5, 1.0, 1.0];
/// Pitched readings of plain singing each `VoicingFit` line starts with, as if heard before the
/// run: 20 s. A take sung in falsetto from its first note has no plain singing of its own to stand
/// against. As the singer's own readings pass this count, their own line takes over.
pub const VOICING_PRIOR_READINGS: f64 = 2000.0;
/// The plain singing every line starts from: the pitch's mean (MIDI) and variance (semitones
/// squared), then per reading in `VOICING_MIN_SD`'s order its mean, its variance and its
/// covariance with the pitch. Read through the live reader from VocalSet's 20 singers (straight,
/// soft, loud, fast and slow) and GTSinger's three English singers (their control takes), each
/// singer weighted alike, 1,678,222 pitched ticks, 2026-12-18.
pub const VOICING_PRIOR_KEY: [f64; 2] = [62.29, 66.86];
pub const VOICING_PRIOR: [[f64; 3]; 3] = [[4.600, 2.600, 4.330], [-11.828, 14.757, -9.055], [-3.088, 41.578, 17.823]];
/// `VoiceHead`'s weights on the cepstral peak, the spectral tilt and H1-A1, each in standard
/// deviations against the line. A falsetto's harmonics stand less clear of its noise and fall away
/// faster, both of which raise `VoiceHead`. H1-A1 counts only above the line, where it lowers it:
/// a first formant weak against the first harmonic is the mark of a leaking, breathy voice. Chosen
/// with the switch points on 640 takes, GTSinger's and VocalSet's among them
/// (`reference/measured-response.md`, Head voice and fry: spectral tilt and H1-A1).
pub const VOICE_HEAD_WEIGHTS: [f64; 3] = [-0.9, -0.5, -0.4];
/// Where the voice's pulses stand apart by `FRY_LOW_PULSE_MS`, `VoiceFry` reads the semitones under
/// this pitch, MIDI (C3), up to `FRY_DEPTH`, so one reading far under the range weighs little and
/// the growl lets go soon after a deep fry. A low pitch alone is not fry: it can be a bass's clean
/// note or the synth in the mic. Read without asking for the pulses, it had the growl on for 24% of
/// the loud ticks of the takes sung into the stage mic, and 7% with them (2026-12-18,
/// `reference/measured-response.md`).
pub const FRY_TOP_MIDI: f64 = 48.0;
pub const FRY_DEPTH: f64 = 8.0;
pub const FRY_LOW_PULSE_MS: f64 = 9.0;
/// Pulses that stand apart this far or farther, ms, read as `FRY_DEPTH` whatever the pitch
/// reader says: 83 pulses a second and under. At 11 ms VocalSet's fast soft singing read as
/// pulsing for 1.0% of its loud ticks, at 12 for 0.1% (2026-12-18,
/// `reference/measured-response.md`).
pub const FRY_PULSE_MS: f64 = 12.0;
/// Pulses count within this many dB of the loud level: fry is sung softer than the notes about it.
pub const FRY_SPAN_DB: f64 = 20.0;
/// How far a voice all the way to head voice (`VOICE_HEAD_SWITCH`'s on point) takes
/// `VoiceBrightDb` down, dB, and a voice part of the way, as mixed voice is, its share: half of
/// `SING_BRIGHT_DB`'s swing. Mixed voice has no mark of its own in the readings; it stands
/// between plain singing and falsetto. A design value.
pub const HEAD_DARK_DB: f64 = 8.0;
/// `VoiceHead` and `VoiceFry` read only a pitched reading within this many dB of the run's loud
/// level (`VOICING_LOUD_QUANTILE` of the pitched levels heard), and only such a reading moves
/// the lines. A quieter tick reads 0 on both once their hang is over, so the triangle and the
/// growl let go between phrases. Between phrases the reader still finds a pitch at a low level:
/// on a sung C major take the readings in the gaps were 10 to 15 dB under the voice and pitched
/// near C2 (2026-12-18).
pub const VOICING_SPAN_DB: f64 = 10.0;
pub const VOICING_LOUD_QUANTILE: f64 = 0.9;
/// The loud level never stands under the policy's voice gate plus this, so before anyone sings
/// the mic's own pitched noise does not set it: on a sung C major take two growls came on in the
/// first 2 s, at -52 and -54 dBFS, with nothing louder heard yet. With Sing's gate at -54 dBFS a
/// reading under -52 is quiet until the singing raises the loud level. 4.5% of the 619 takes
/// had a loud level under -42 dBFS and lose their readings under -52.
pub const VOICING_LOUD_OVER_GATE_DB: f64 = 12.0;
/// How long head voice and fry keep their last reading through ticks that do not count (a
/// consonant, a breath, the quiet, the synth in the mic) before they read 0: a voice activity
/// detector's hangover. Head voice holds longer, over the consonants inside a phrase, and its
/// last reading is read again on each such tick: no reading for longer than `GAP_RESET_S` would
/// start the switch's smoothing again, and the one tick after a consonant could then turn it on.
pub const VOICE_HEAD_HANG_S: f64 = 0.2;
pub const VOICE_FRY_HANG_S: f64 = 0.05;
/// Range of the level count the loud level is read from: 1 dB bins from -120 dBFS.
const VOICING_LEVEL_FLOOR_DBFS: f64 = -120.0;
/// Readings a `VoiceProfile` needs before a run starts from it instead of `VOICING_PRIOR`: 5 s.
pub const VOICE_PROFILE_MIN_READINGS: f64 = 500.0;
/// The most readings a `VoiceProfile` keeps, 5 minutes; past it the old ones are scaled down, so
/// the newest runs count most.
pub const VOICE_PROFILE_MAX_READINGS: f64 = 30_000.0;
/// What a run itself leans on, in readings: past twice as many, 10 minutes of pitched voice, the
/// older half of the weight goes, so the third hour follows the voice as well as the first did.
const VOICING_LEARNED: u32 = VOICE_PROFILE_MAX_READINGS as u32;

/// A voice through one mic, kept from run to run: the running sums against the pitch (`Line`'s
/// six) of the cepstral peak, the spectral tilt and H1-A1, from every reading `VoiceHead` counted,
/// in any register. This is per-channel cepstral mean and variance normalization, as speech
/// recognition does it: the readings depend on the mic, the room and the gain as well as on the
/// register. Three plain takes through an SM7dB at a desk read median cepstral peaks of 1.5 to 2.7
/// dB, where two studio singers' plain takes read 3.8 and 5.0 (2026-12-18).
///
/// A file kept before 2026-12-18's change of readings holds two lines, the second of the crest
/// factor, and a `pitches` list. It does not parse as this, so it is refused, not misread.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceProfile {
    pub lines: [[f64; 6]; 3],
    /// The rest of what the runs on this mic learned; None in a file from before it was kept.
    #[serde(default)]
    pub habits: Option<VoiceHabits>,
}

/// How much of what earlier runs learned a run starts from, in readings (100 a second) and in
/// notes: enough to know the voice from its first note, little enough that a new singer's first
/// minute outweighs it. Past twice as much the older half of the weight goes, in a run too.
pub const LEARNED_READINGS: u32 = 3000;
pub const LEARNED_NOTES: u32 = 100;

/// What a run learns of a singer besides `VoiceProfile::lines`, kept for the next run on the same
/// mic. Every level is as the mic gave it, before the trim.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceHabits {
    /// The input trim, dB, and the count of the voice's levels behind it (`InputTrim`).
    pub trim_db: f64,
    pub input_levels: Vec<f64>,
    /// Counts of the levels read while a note sounds (`SungState::levels`).
    pub note_levels: Vec<u32>,
    /// Notes sung on each key, for the range (`VoiceSungRegister`).
    pub notes: Vec<u32>,
    /// `BrightFit`'s sums by key.
    pub bright: Vec<[f64; 5]>,
    /// `BreathFit`'s counts: the breath and the cepstral peak.
    pub air: Vec<u32>,
    pub cpp: Vec<u32>,
}

impl VoiceHabits {
    /// Whether every list is empty or whole and every number one a run could have written.
    fn is_sound(&self) -> bool {
        let whole = |n: usize, want: usize| n == 0 || n == want;
        let bins = |[lo, hi, step]: [f64; 3]| ((hi - lo) / step).round() as usize;
        self.trim_db.is_finite()
            && self.input_levels.iter().all(|v| v.is_finite() && *v >= 0.0)
            && self.bright.iter().flatten().all(|v| v.is_finite())
            && self.bright.iter().all(|s| s[0] >= 0.0)
            && whole(self.note_levels.len(), LEVEL_BINS)
            && whole(self.notes.len(), 128)
            && whole(self.bright.len(), 128)
            && whole(self.air.len(), bins(SUNG_BREATH_AIR_BINS))
            && whole(self.cpp.len(), bins(SUNG_BREATH_CPP_BINS))
    }
}

/// Scale `counts` down to a total of about `most` when they hold more than `over`.
fn fade(counts: &mut [u32], over: u32, most: u32) {
    let n: u64 = counts.iter().map(|&c| u64::from(c)).sum();
    if n > u64::from(over) {
        let k = f64::from(most) / n as f64;
        counts.iter_mut().for_each(|c| *c = (f64::from(*c) * k).round() as u32);
    }
}

/// Move what `counts` holds `by` bins up; what would pass an end stays at it.
fn shift_bins<T: Copy + Default + std::ops::AddAssign>(counts: &mut [T], by: i64) {
    let last = counts.len() as i64 - 1;
    let old = counts.to_vec();
    counts.fill(T::default());
    for (i, c) in old.into_iter().enumerate() {
        counts[(i as i64 + by).clamp(0, last) as usize] += c;
    }
}

impl VoiceProfile {
    /// How many readings it holds.
    pub fn readings(&self) -> f64 {
        self.lines[0][0]
    }

    /// Whether every sum is finite and the counts agree: a file read back is used only then.
    pub fn is_sound(&self) -> bool {
        let n = self.lines[0][0];
        self.lines.iter().flatten().all(|v| v.is_finite())
            && n >= 0.0
            && self.lines.iter().all(|l| l[0] == n)
            && self.habits.as_ref().is_none_or(VoiceHabits::is_sound)
    }
}

/// One reading's running sums against the pitch: count, pitch, pitch squared, reading, reading
/// squared, pitch times reading.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Line([f64; 6]);

impl Line {
    fn add(&mut self, key: f64, x: f64) {
        let s = &mut self.0;
        *s = [s[0] + 1.0, s[1] + key, s[2] + key * key, s[3] + x, s[4] + x * x, s[5] + key * x];
    }

    /// How far `x` at `key` stands from the line the readings so far follow in the pitch, in
    /// their spread about it (at least `min_sd`), held within 6 either way.
    fn z(&self, key: f64, x: f64, min_sd: f64) -> f64 {
        let [n, sk, skk, sx, sxx, skx] = self.0;
        let (mk, mx) = (sk / n, sx / n);
        let (vk, vx, ckx) = (skk / n - mk * mk, sxx / n - mx * mx, skx / n - mk * mx);
        let b = ckx / (vk + VOICING_KEY_RIDGE);
        let sd = (vx - 2.0 * b * ckx + b * b * vk).max(min_sd * min_sd).sqrt();
        ((x - mx - b * (key - mk)) / sd).clamp(-6.0, 6.0)
    }
}

/// The readings behind `VoiceHead`, each with its line in the pitch, started from
/// `VOICING_PRIOR`'s plain singing and moved by every pitched reading this run hears, and the
/// levels that say which readings count for it and `VoiceFry`. Kept by the runner across
/// update_policy: it is the singer's, not the policy's.
#[derive(Debug, Clone, PartialEq)]
struct VoicingFit {
    lines: [Line; 3],
    heard: u32,
    /// Levels of the pitched readings heard, by 1 dB from `VOICING_LEVEL_FLOOR_DBFS`.
    levels: Vec<u32>,
    /// When the last reading counted, s, for `VOICE_HEAD_HANG_S` and `VOICE_FRY_HANG_S`, and the
    /// `VoiceHead` it gave.
    voiced_at: Option<f64>,
    last_head: f64,
    /// `VoiceHead` smoothed over `VOICE_HEAD_SMOOTHING_MS`, for `head_share`, and when it last moved.
    head_held: f64,
    head_at: Option<f64>,
    /// Every reading this run counted, in whatever register, for the next `VoiceProfile`.
    seen: VoiceProfile,
    /// Started from a `VoiceProfile`, not `VOICING_PRIOR`.
    from_profile: bool,
}

impl Default for VoicingFit {
    fn default() -> Self {
        let [mk, vk] = VOICING_PRIOR_KEY;
        let n = VOICING_PRIOR_READINGS;
        let lines = VOICING_PRIOR.map(|[mx, vx, c]| Line([n, n * mk, n * (vk + mk * mk), n * mx, n * (vx + mx * mx), n * (c + mk * mx)]));
        Self {
            lines,
            heard: 0,
            levels: vec![0; -VOICING_LEVEL_FLOOR_DBFS as usize + 1],
            voiced_at: None,
            last_head: 0.0,
            head_held: 0.0,
            head_at: None,
            seen: VoiceProfile::default(),
            from_profile: false,
        }
    }
}

impl VoicingFit {
    /// Start from `profile` instead of `VOICING_PRIOR` when it is sound and holds at least
    /// `VOICE_PROFILE_MIN_READINGS`: its lines weighed as `VOICING_PRIOR_READINGS` readings.
    fn from_profile(profile: &VoiceProfile) -> Self {
        let mut fit = Self::default();
        let n = profile.readings();
        if !profile.is_sound() || n < VOICE_PROFILE_MIN_READINGS {
            return fit;
        }
        let k = VOICING_PRIOR_READINGS / n;
        fit.lines = profile.lines.map(|l| Line(l.map(|v| v * k)));
        fit.from_profile = true;
        fit
    }

    /// Keep a counted reading for the next profile.
    fn keep(&mut self, key: f64, x: [f64; 3]) {
        for (l, v) in self.seen.lines.iter_mut().zip(x) {
            let mut line = Line(*l);
            line.add(key, v);
            *l = line.0;
        }
    }

    /// `old`'s lines with this run's readings added, scaled to at most `VOICE_PROFILE_MAX_READINGS`.
    fn profile(&self, old: Option<&VoiceProfile>) -> VoiceProfile {
        let mut p = self.seen.clone();
        if let Some(o) = old.filter(|o| o.is_sound()) {
            for (a, b) in p.lines.iter_mut().zip(&o.lines) {
                for (x, y) in a.iter_mut().zip(b) {
                    *x += y;
                }
            }
        }
        let n = p.readings();
        if n > VOICE_PROFILE_MAX_READINGS {
            let k = VOICE_PROFILE_MAX_READINGS / n;
            p.lines = p.lines.map(|l| l.map(|v| v * k));
        }
        p
    }

    /// Add this tick's reading, if pitched, whole and within `VOICING_SPAN_DB` of the loud level
    /// (held at least `VOICING_LOUD_OVER_GATE_DB` over `gate_dbfs`), and read `VoiceHead` and
    /// `VoiceFry` from it. Any other tick reads the last `VoiceHead` again and no `VoiceFry` until
    /// each one's hang is over, and then 0, not None: a switch with no reading keeps its state, and
    /// the head switch held through the quiet after a note for 97% of it on a held-note take
    /// (2026-12-18). Pulses `FRY_PULSE_MS` apart read as the deepest fry and as no head voice, with
    /// or without a pitch, and move no line: the pitch found under them is not a sung note's.
    fn hear(&mut self, now_s: f64, i: &PolicyInputs, gate_dbfs: f32) -> (Option<f64>, Option<f64>) {
        let (head, fry) = self.read(now_s, i, gate_dbfs);
        if let Some(h) = head {
            let dt = self.head_at.map_or(0.0, |t| (now_s - t).max(0.0));
            self.head_held += (h - self.head_held) * (1.0 - (-dt * 1000.0 / f64::from(VOICE_HEAD_SMOOTHING_MS)).exp());
            self.head_at = Some(now_s);
        }
        (head, fry)
    }

    /// How far the voice stands from plain singing to head voice, 0 to 1.
    fn head_share(&self) -> f64 {
        (self.head_held / f64::from(VOICE_HEAD_SWITCH[0])).clamp(0.0, 1.0)
    }

    fn read(&mut self, now_s: f64, i: &PolicyInputs, gate_dbfs: f32) -> (Option<f64>, Option<f64>) {
        let f = |x: Option<f32>| x.filter(|v| v.is_finite()).map(f64::from);
        let loud = self.loud_level().max(f64::from(gate_dbfs) + VOICING_LOUD_OVER_GATE_DB);
        // Never under the floor any reading keeps to before the first note.
        let soft = (loud - FRY_SPAN_DB).max(f64::from(gate_dbfs) + VOICING_LOUD_OVER_GATE_DB - VOICING_SPAN_DB);
        if f(i.pulse_ms).is_some_and(|ms| ms >= FRY_PULSE_MS) && f(i.level_dbfs).is_some_and(|l| l >= soft) {
            (self.voiced_at, self.last_head) = (Some(now_s), 0.0);
            return (Some(0.0), Some(FRY_DEPTH));
        }
        let quiet = f(i.level_dbfs).is_some_and(|l| l < loud - VOICING_SPAN_DB);
        let over = |hang: f64| self.voiced_at.is_none_or(|t| now_s - t > hang + RATE_SLACK_S);
        let head_now = if over(VOICE_HEAD_HANG_S) { 0.0 } else { self.last_head };
        let not_counted = (Some(head_now), over(VOICE_FRY_HANG_S).then_some(0.0));
        let (Some(key), Some(cpp), Some(tilt), Some(h1_a1)) = (f(i.pitch_midi), f(i.cpp_db), f(i.tilt_db), f(i.h1_a1_db)) else {
            return not_counted;
        };
        if let Some(level) = f(i.level_dbfs) {
            let last = self.levels.len() - 1;
            self.levels[((level - VOICING_LEVEL_FLOOR_DBFS).max(0.0) as usize).min(last)] += 1;
            fade(&mut self.levels, 2 * VOICING_LEARNED, VOICING_LEARNED);
        }
        if quiet {
            return not_counted;
        }
        let x = [cpp, tilt, h1_a1];
        for (line, &v) in self.lines.iter_mut().zip(&x) {
            line.add(key, v);
            let n = line.0[0];
            if n > 2.0 * VOICE_PROFILE_MAX_READINGS {
                line.0 = line.0.map(|v| v * VOICE_PROFILE_MAX_READINGS / n);
            }
        }
        self.heard += 1;
        self.keep(key, x);
        self.voiced_at = Some(now_s);
        let z = |k: usize| self.lines[k].z(key, x[k], VOICING_MIN_SD[k]);
        let [cpp_w, tilt_w, h1_a1_w] = VOICE_HEAD_WEIGHTS;
        let head = cpp_w * z(0) + tilt_w * z(1) + h1_a1_w * z(2).max(0.0);
        self.last_head = head;
        let pulsing = f(i.pulse_ms).is_some_and(|ms| ms >= FRY_LOW_PULSE_MS);
        (Some(head), Some(if pulsing { (FRY_TOP_MIDI - key).clamp(0.0, FRY_DEPTH) } else { 0.0 }))
    }

    /// The run's loud level, dBFS: the `VOICING_LOUD_QUANTILE` of the pitched levels heard, at the
    /// foot of its bin.
    fn loud_level(&self) -> f64 {
        let n: u32 = self.levels.iter().sum();
        let rank = (VOICING_LOUD_QUANTILE * f64::from(n.saturating_sub(1))).round() as u32;
        let mut seen = 0;
        let bin = self.levels.iter().position(|&c| {
            seen += c;
            seen > rank
        });
        bin.map_or(VOICING_LEVEL_FLOOR_DBFS, |b| VOICING_LEVEL_FLOOR_DBFS + b as f64)
    }

    /// How many pitched readings of the singer's it holds.
    fn n(&self) -> u32 {
        self.heard
    }
}

/// The room's noise as the mic hears it, learned from the ticks that carry no voice: no pitch and
/// not unvoiced. This is a voice activity detector's noise estimate, updated only where it decides
/// there is no speech; taking it from every tick instead (the lowest level of the last 8 s) rose
/// under long held notes and shut VocalSet's slow soft scales on 5% of their sung ticks against 2%.
#[derive(Debug, Clone, Default, PartialEq)]
struct RoomNoise {
    /// Weight of the levels heard, by 1 dB from -120 dBFS.
    levels: Vec<f64>,
    ceiling: Option<f64>,
    /// The top of the noise (`ROOM_TOP_QUANTILE`, `ROOM_TOP_OVER_DB`), dBFS.
    top: Option<f64>,
}

/// Whether a voice is over the gate now, apart from a room that is only loud: the ticks that read
/// as one with no long gap between them, the last one's pitch, the empty ticks since it, and when
/// the voice last counted (`VOICE_STREAK_TICKS`).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct VoiceNow {
    streak: u32,
    pitch: Option<f64>,
    empty: u32,
    last: Option<f64>,
}

impl VoiceNow {
    /// Take one tick's reading and say whether it is a voice's.
    pub(crate) fn hear(&mut self, now_s: f64, i: &PolicyInputs) -> bool {
        self.read(now_s, i.pitch_midi, i.unvoiced)
    }

    /// Whether the last tick's reading was a voice's, counted or not yet.
    pub(crate) fn begins(&self) -> bool {
        self.streak > 0 && self.empty == 0
    }

    /// `hear` on the two readings it goes by.
    pub(crate) fn read(&mut self, now_s: f64, pitch: Option<f32>, unvoiced: Option<f32>) -> bool {
        let pitch = pitch.map(f64::from).filter(|m| m.is_finite() && *m >= SUNG_PITCH_FLOOR_MIDI);
        if pitch.is_none() && unvoiced.is_none_or(|u| u <= 0.0) {
            self.empty += 1;
            if self.empty > VOICE_GAP_TICKS {
                self.streak = 0;
            }
            return false;
        }
        let apart = |a: f64, b: f64| ((a - b) - 12.0 * ((a - b) / 12.0).round()).abs();
        let steady = pitch.zip(self.pitch).is_none_or(|(a, b)| apart(a, b) < VOICE_STEADY_ST);
        self.streak = if steady { self.streak + 1 } else { 1 };
        (self.pitch, self.empty) = (pitch, 0);
        let counts = self.streak >= VOICE_STREAK_TICKS;
        if counts {
            self.last = Some(now_s);
        }
        counts
    }

    /// Whether a voice counted within `for_s` of `now_s`.
    fn within(&self, now_s: f64, for_s: f64) -> bool {
        self.last.is_some_and(|t| now_s - t < for_s - RATE_SLACK_S)
    }

    /// A pitch can disappear briefly inside a vowel. Bound the gap in elapsed time too,
    /// so a late read cannot postpone learning the room.
    fn bridges_gap(&self, now_s: f64) -> bool {
        self.empty <= VOICE_GAP_TICKS && self.within(now_s, f64::from(VOICE_GAP_TICKS + 1) / TICK_HZ)
    }
}

impl RoomNoise {
    /// The input trim moved by `db`, whole dB.
    fn shift(&mut self, db: f64) {
        shift_bins(&mut self.levels, db as i64);
        self.ceiling = self.ceiling.map(|c| c + db);
        self.top = self.top.map(|t| t + db);
    }

    fn hear(&mut self, i: &PolicyInputs) {
        let Some(level) = i.level_dbfs.filter(|l| l.is_finite()) else { return };
        if i.pitch_midi.is_some() || i.unvoiced.is_some_and(|u| u > 0.0) {
            return;
        }
        if self.levels.is_empty() {
            self.levels = vec![0.0; 121];
        }
        self.levels.iter_mut().for_each(|w| *w *= ROOM_FORGET);
        self.levels[((f64::from(level) + 120.0).max(0.0) as usize).min(120)] += 1.0;
        let total: f64 = self.levels.iter().sum();
        let at = |share: f64| {
            let mut seen = 0.0;
            let bin = self.levels.iter().position(|&w| {
                seen += w;
                seen >= total * share
            });
            bin.map(|b| b as f64 - 120.0)
        };
        self.top = at(ROOM_TOP_QUANTILE).map(|t| t + ROOM_TOP_OVER_DB);
        if total >= ROOM_MIN_WEIGHT {
            self.ceiling = at(0.5).map(|m| m + ROOM_OVER_MEDIAN_DB);
        }
    }

    /// `loud` raised by `ROOM_EXPAND` for each dB `level` stands under the ceiling, which is
    /// `gate` until the room has been heard. With no `voice` heard, it is no lower than puts the
    /// foot of the level map at the top of the room's noise.
    fn own_dbfs(&self, loud: f64, level: f64, gate: f64, voice: bool) -> f64 {
        let ceiling = self.ceiling.unwrap_or(gate).min(loud - ROOM_UNDER_LOUD_DB);
        let own = loud + ROOM_EXPAND * (ceiling - level).max(0.0);
        match self.top.filter(|_| !voice) {
            Some(top) => own.max(top - f64::from(TALKBOX_LEVEL_OWN_DB[0])),
            None => own,
        }
    }
}

/// Solve the 3 by 3 system `a` c = `b` by Cramer's rule; None when `a` is singular.
fn solve3(a: [[f64; 3]; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let det = |m: [[f64; 3]; 3]| m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let d = det(a);
    if d.abs() < 1e-12 {
        return None;
    }
    Some(std::array::from_fn(|k| {
        let mut m = a;
        for (row, &v) in m.iter_mut().zip(&b) {
            row[k] = v;
        }
        det(m) / d
    }))
}

/// The semitone a sung `pitch` rounds to, taken in the octave nearest sung key `key`, so a reading
/// an octave off reads the note sung and a key snapped to the scale does not stand in for it.
fn sung_semitone(pitch: f64, key: i32) -> i32 {
    let n = pitch.round() as i32;
    n + 12 * (f64::from(key - n) / 12.0).round() as i32
}

/// A sung reading's upper-harmonic weight, dB: its power from `HF_SPLIT` to `AIR_SPLIT` (2 to 5
/// kHz) over its power from 50 Hz to 10 kHz, from the share above 2 kHz and the breath reading,
/// which split the same spectrum there. None without both.
fn upper_weight_db(i: &PolicyInputs) -> Option<f64> {
    let share = f64::from(i.hf_share.filter(|s| s.is_finite() && *s > 0.0)?);
    let air = f64::from(i.air_db.filter(|a| a.is_finite())?);
    Some(10.0 * share.log10() - 10.0 * (1.0 + 10f64.powf(air / 10.0)).log10())
}

/// The median of the readings in `x`, (time, pitch) with at least one.
fn median(x: &[(f64, f64)]) -> f64 {
    let mut p: Vec<f64> = x.iter().map(|&(_, m)| m).collect();
    p.sort_by(f64::total_cmp);
    let n = p.len();
    if n % 2 == 1 { p[n / 2] } else { (p[n / 2 - 1] + p[n / 2]) / 2.0 }
}

/// Bins of `SungState::levels`.
const LEVEL_BINS: usize = (-SUNG_LOUD_FLOOR_DBFS / SUNG_LOUD_BIN_DB) as usize + 1;

impl SungState {
    /// Move every level kept by `db`, whole dB: the input trim moved by it. `breath` stays: its
    /// readings are the voice's air against its tone and the height of its cepstral peak, both
    /// taken within one frame, so a gain moves neither.
    fn shift(&mut self, db: f64) {
        shift_bins(&mut self.levels, (db / SUNG_LOUD_BIN_DB) as i64);
        for s in self.bright.keys.iter_mut() {
            let [n, l, w, ll, lw] = *s;
            *s = [n, l + n * db, w, ll + 2.0 * db * l + n * db * db, lw + db * w];
        }
        for (_, l, c) in self.heard.iter_mut() {
            (*l, *c) = (*l + db, *c + db);
        }
        self.sung_level = self.sung_level.map(|l| l + db);
    }

    /// Start from what earlier runs learned, at most `LEARNED_READINGS` and `LEARNED_NOTES` of it.
    fn recall(&mut self, h: &VoiceHabits) {
        let few = |counts: &[u32], most: u32| {
            let mut c = counts.to_vec();
            fade(&mut c, most, most);
            c
        };
        self.levels = few(&h.note_levels, LEARNED_READINGS);
        self.sung = few(&h.notes, LEARNED_NOTES);
        self.bright.keys = h.bright.clone();
        self.bright.fade(LEARNED_READINGS);
        let histogram = |counts: &[u32]| {
            let counts = few(counts, LEARNED_READINGS);
            Histogram { n: counts.iter().sum(), counts }
        };
        self.breath = BreathFit { air: histogram(&h.air), cpp: histogram(&h.cpp) };
    }

    /// Count a note started or moved to.
    fn took(&mut self, key: i32) {
        if self.sung.is_empty() {
            self.sung = vec![0; 128];
        }
        self.sung[key.clamp(0, 127) as usize] += 1;
        fade(&mut self.sung, 2 * LEARNED_NOTES, LEARNED_NOTES);
    }

    /// Where the note sounding sits in the range this run has sung, 0 at its low end and 1 at its
    /// high end (`VoiceSungRegister`).
    fn register(&self) -> Option<f64> {
        let key = f64::from(self.key?);
        let n: u32 = self.sung.iter().sum();
        if n == 0 {
            return None;
        }
        let at = |q: f64| {
            let rank = (q * f64::from(n - 1)).round() as u32;
            let mut seen = 0;
            self.sung.iter().position(|&c| {
                seen += c;
                seen > rank
            })
        };
        let (lo, hi) = (at(SUNG_REGISTER_QUANTILES[0])? as f64, at(SUNG_REGISTER_QUANTILES[1])? as f64);
        let half = (hi - lo).max(SUNG_REGISTER_MIN_SPAN) / 2.0;
        let mid = (lo + hi) / 2.0;
        Some(((key - (mid - half)) / (2.0 * half)).clamp(0.0, 1.0))
    }

    /// How much brighter the voice runs at `level` than at its mean sung level, dB, on the slope
    /// this run has learned (`VoiceBrightDb`). `usual` stands for the mean until one is learned.
    fn bright_db(&self, level: Option<f64>, usual: Option<f64>) -> Option<f64> {
        Some(self.bright.slope() * (level? - self.bright.mean().or(usual)?))
    }

    /// Count a level read while a note sounds.
    fn heard(&mut self, level: f64) {
        if self.levels.is_empty() {
            self.levels = vec![0; LEVEL_BINS];
        }
        let bin = ((level - SUNG_LOUD_FLOOR_DBFS) / SUNG_LOUD_BIN_DB).floor().max(0.0) as usize;
        let last = self.levels.len() - 1;
        self.levels[bin.min(last)] += 1;
        fade(&mut self.levels, 2 * LEARNED_READINGS, LEARNED_READINGS);
    }

    /// This singer's loud level, dBFS: the `SUNG_LOUD_QUANTILE` of the levels heard while a note
    /// sounds, at the foot of its bin so that a note sung at it reaches the map's top, and never
    /// under `floor`.
    fn loud_level(&self, floor: f64) -> f64 {
        let n: u32 = self.levels.iter().sum();
        if n == 0 {
            return floor;
        }
        let rank = (SUNG_LOUD_QUANTILE * f64::from(n - 1)).round() as u32;
        let mut seen = 0;
        let bin = self.levels.iter().position(|&c| {
            seen += c;
            seen > rank
        });
        let at = bin.map_or(0.0, |b| SUNG_LOUD_FLOOR_DBFS + b as f64 * SUNG_LOUD_BIN_DB);
        at.max(floor)
    }

    /// The loud level `VoiceLevelOwnDb` reads against, dBFS, under a note gate of `on_level`:
    /// `loud_level` with the floor sliding down by `OWN_FLOOR_DROP_DB` as the voice is heard.
    fn own_loud_level(&self, on_level: f64) -> f64 {
        let n: u32 = self.levels.iter().sum();
        let [from, to] = OWN_FLOOR_READINGS;
        let heard = ((f64::from(n) - from) / (to - from)).clamp(0.0, 1.0);
        self.loud_level(on_level + SUNG_LOUD_OVER_GATE_DB - OWN_FLOOR_DROP_DB * heard)
    }

    /// Whether a consonant burst stands within the last `SUNG_BURST_MS`, against this tick's level.
    fn burst(&self) -> bool {
        let Some(now) = self.level_now else { return false };
        self.heard.iter().any(|&(_, l, c)| l >= now - SUNG_BURST_SPAN_DB && c - l >= SUNG_BURST_DB)
    }

    /// `PolicyInput::VoiceAttackMs`: before the note, only once its onset streak is under way, so a
    /// burst with no note after it leaves nothing set.
    ///
    /// While the keys sing it stands at 0 between their notes too: a key sounds as it goes down, too
    /// late to set how.
    fn attack_ms(&self) -> Option<f64> {
        if self.keyed {
            return Some(0.0);
        }
        let burst = if self.key.is_some() { self.burst_onset } else { self.streak_since.is_some() && self.burst() };
        if burst { Some(0.0) } else { self.last_note_ms }
    }

    fn onset_check(&self, age_s: f64, required_s: f64) -> PendingOnset {
        let (lo, hi) = self.recent.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &(_, p)| (lo.min(p), hi.max(p)));
        PendingOnset { age_s, required_s, wait_met: age_s >= required_s - RATE_SLACK_S, spread_semitones: hi - lo }
    }

    /// One tick of the sung notes at `now_s`.
    fn step(&mut self, s: &CompiledSung, now_s: f64, i: &PolicyInputs) {
        self.grid_time = None;
        self.grid_hold_only = false;
        self.observe(s, now_s, i, true, s.onset_s, None);
    }

    fn pitch_batch(&mut self, s: &CompiledSung, batch: PitchBatch<'_>, live: &PolicyInputs) {
        let before = self.key;
        let Some(last) = batch.points.last() else {
            self.grid_hold_only = true;
            if let Some((_, released)) = &mut self.grid_time { *released = false; }
            return;
        };
        let end = last.step_5ms as f64 / 200.;
        if batch.gap {
            self.step(s, batch.points[0].step_5ms as f64 / 200., &PolicyInputs::default());
            // Drop a delayed ornament as well as the pending onset. Only
            // the actual held key can carry over through its release.
            self.line_from(self.key);
        }
        // Keep the full voiced wait, but compare pitch over the span a
        // regular 10 ms reader observes inside it. Quick's 15 ms wait
        // samples 10 ms of spread. Include every intermediate point so a
        // brief excursion cannot be hidden between the two endpoints.
        let ticks = ((s.onset_s + RATE_SLACK_S) * TICK_HZ).floor();
        let steady_s = s.onset_s.min(ticks.max(1.) / TICK_HZ);
        // A move must still be singable at dispatch. Check the final
        // observation at the held-note floor before an intermediate point
        // can move the chord, teach its range or count a beat.
        let floor = s.on_level - SUNG_LEVEL_HYSTERESIS_DB;
        let live_open = live.level_dbfs.is_some_and(|l| f64::from(l) >= floor);
        self.grid_hold_only = !live_open || Self::voiced_pitch(last.midi, Some(last.level_dbfs), last.hf_share, floor).is_none();
        // The corroborated estimate may be one point behind dispatch. The
        // exact frame and every later point still have to agree on this key.
        let fall = live.replay_fall_step.filter(|&step| {
            if self.grid_hold_only || batch.gap || last.step_5ms.checked_sub(step).is_none_or(|age| age > 1) {
                return false;
            }
            let Some(m) = Self::voiced_pitch(live.pitch_midi, live.level_dbfs, live.hf_share, floor) else { return false };
            batch.points.iter().filter(|p| p.step_5ms >= step).all(|p| {
                Self::voiced_pitch(p.midi, Some(p.level_dbfs), p.hf_share, floor).is_some_and(|x| x.round() == m.round())
            })
        });
        for point in batch.points {
            let learn = point.step_5ms == last.step_5ms;
            // Keep loudness, breath, burst and key learning at the original
            // dispatch rate. A pitch-only observation has no consonant value.
            let mut input = if learn { live.clone() } else { PolicyInputs::default() };
            input.pitch_midi = point.midi;
            input.level_dbfs = Some(point.level_dbfs);
            input.hf_share = point.hf_share;
            let fall_end = (fall == Some(point.step_5ms)).then_some(end);
            self.observe(s, point.step_5ms as f64 / 200., &input, learn, steady_s, fall_end);
        }
        // A note which started and became unvoiced between two dispatches
        // must not strike during its release tail. Existing notes may ring.
        self.grid_hold_only |= !self.sung_now;
        if self.key.is_some() && self.key != before && self.grid_hold_only {
            self.let_go(end);
            self.sung_now = false;
        }
        // Silence breaks the wait for an ornament to settle. Otherwise
        // the next voiced point could play the abandoned line first.
        if self.grid_hold_only && self.ornament && self.line != self.key {
            self.line_from(self.key);
        }
        self.grid_time = Some((end, before.is_some() && self.key.is_none()));
    }

    fn voiced_pitch(midi: Option<f32>, level: Option<f32>, hf_share: Option<f32>, floor: f64) -> Option<f64> {
        midi.filter(|m| m.is_finite())
            .map(f64::from)
            .filter(|&m| m >= SUNG_PITCH_FLOOR_MIDI)
            .filter(|_| hf_share.is_none_or(|h| h < SUNG_UNVOICED_SHARE))
            .filter(|_| level.is_some_and(|l| f64::from(l) >= floor))
    }

    fn observe(&mut self, s: &CompiledSung, now_s: f64, i: &PolicyInputs, learn: bool, steady_s: f64, fall_end: Option<f64>) {
        let finite = |x: Option<f32>| x.filter(|v| v.is_finite()).map(f64::from);
        self.level_now = finite(i.level_dbfs);
        self.heard.retain(|&(t, _, _)| t >= now_s - SUNG_BURST_MS / 1000.0 - RATE_SLACK_S);
        // Silence reads its level and consonant both at the floor, which would stand level.
        if let (Some(l), Some(c)) = (self.level_now, finite(i.burst_dbfs))
            && l >= s.on_level - SUNG_BURST_SPAN_DB
        {
            self.heard.push((now_s, l, c));
        }
        let floor = if self.key.is_some() { s.on_level - SUNG_LEVEL_HYSTERESIS_DB } else { s.on_level };
        let sung = Self::voiced_pitch(i.pitch_midi, i.level_dbfs, i.hf_share, floor);
        self.sung_now = sung.is_some();
        let Some(m) = sung else {
            self.recent.clear();
            self.streak_since = None;
            self.far_since = None;
            if self.key.is_some() && self.last_sung.is_none_or(|t| now_s - t >= s.release_s - RATE_SLACK_S) {
                self.let_go(now_s);
            }
            return;
        };
        // A late read can land beyond the entire confirmation window. The pitch before
        // that gap cannot establish that the new one lasted through it. Allow one
        // ordinary read interval even for waits shorter than a tick.
        let previous = self.last_sung.replace(now_s);
        if self.grid_hold_only && self.key.is_some() {
            // This reading extends the old note's release, even though
            // its candidate replacement won't reach the wire.
            self.sung_level = i.level_dbfs.map(f64::from);
            self.far_since = None;
            return;
        }
        let interrupted = |wait: f64| previous.is_some_and(|t| now_s - t > wait.max(1.0 / TICK_HZ) + RATE_SLACK_S);
        (self.keyed, self.struck_at) = (false, None);
        // Read while a note sounds, against its key, which holds through an octave misread.
        if learn && let (Some(k), Some(l), Some(w)) = (self.key, i.level_dbfs.filter(|l| l.is_finite()), upper_weight_db(i)) {
            self.bright.add(f64::from(l), k, w);
        }
        if learn && let (Some(_), Some(l)) = (self.key, i.level_dbfs.filter(|l| l.is_finite())) {
            self.heard(f64::from(l));
        }
        if learn && let (Some(_), Some(air), Some(cpp)) = (self.key, finite(i.air_db), finite(i.cpp_db)) {
            self.breath.add(air, cpp);
        }
        if let Some(cur) = self.key {
            self.follow(cur, now_s, m);
            if learn { self.finder.hear(cur, m); }
        }
        // The level a note's chord is held at: read while a note sounds, from its onset tick.
        let level = i.level_dbfs.map(f64::from);
        let Some(cur) = self.key else {
            // The wait and the observed pitch span can differ on the replay grid.
            if interrupted(s.onset_s) {
                self.streak_since = None;
            }
            let streak = *self.streak_since.get_or_insert(now_s);
            let from = now_s - steady_s - RATE_SLACK_S;
            self.recent.retain(|&(t, _)| t >= from);
            self.recent.push((now_s, m));
            let check = self.onset_check(now_s - streak, s.onset_s);
            if check.wait_met && check.spread_semitones <= SUNG_ONSET_SPREAD {
                let k = s.nearest(m);
                let heard = sung_semitone(m, k);
                self.line_step = self.settled.map(|from| heard - from);
                self.sung_note = Some(heard);
                self.key = Some(k);
                self.burst_onset = self.burst();
                self.line_from(Some(k));
                self.took(k);
                self.began = Some(streak);
                self.voice_on = Some(streak);
                self.new_note(Some(now_s));
                // The streak's first reading is a sung reading after the silence: one tick past
                // the gap's last silent one.
                self.gap_ms = self.ended.map(|e| (streak - e - 1.0 / TICK_HZ).max(0.0) * 1000.0);
                self.onset(streak);
                self.count_beat(s.meter, streak);
                self.sung_level = level;
                self.started += 1;
                self.recent.clear();
                self.streak_since = None;
            }
            return;
        };
        self.sung_level = level;
        // The voice's own note, which an ornament moves while the chord holds.
        let line = self.line.unwrap_or(cur);
        // Whether the line's last move came under the ornament time ago.
        let quick = s.ornament_s > 0.0 && self.line_moved.is_some_and(|t| now_s - t < s.ornament_s - RATE_SLACK_S);
        // Once the voice has stood the ornament time on one note, the ornament is over and the
        // chord takes that note.
        if self.ornament && !quick {
            self.ornament = false;
            if line != cur {
                let heard = self.line_heard.unwrap_or(line);
                let on = self.line_moved.unwrap_or(now_s);
                self.move_to(line, heard, now_s, on);
                self.count_beat(s.meter, on);
            }
        }
        self.centre.retain(|&(t, _)| t > now_s - s.centre_s + RATE_SLACK_S);
        self.centre.push((now_s, m));
        // How far off the key this note is sung, so a move is measured from where the voice stands.
        let off = if s.centre_s > 0.0 { self.own_centre(line, now_s) } else { 0.0 };
        self.off = off;
        if !s.left(line, m - off) {
            self.far_since = None;
            self.stood.append(&mut self.away);
            self.stood.retain(|&(t, _)| t > now_s - SUNG_OWN_WINDOW_S + RATE_SLACK_S);
            self.stood.push((now_s, m));
            return;
        }
        // Kept apart until the voice comes back, which shows them a vibrato's peak and not a new
        // note; a misread octave is never the note.
        if (m - f64::from(line)).abs() <= SUNG_OFF_MOST {
            self.away.push((now_s, m));
        }
        let k = s.nearest(m);
        let wait = s.wait(line, k);
        if interrupted(wait) {
            self.far_since = None;
        }
        let since = *self.far_since.get_or_insert(now_s);
        // The pitch the voice is centred on: a vibrato's peaks pass the threshold, its middle
        // does not.
        let c = median(&self.centre);
        if !s.left(line, c - off) {
            return;
        }
        // A voice that stands off its key can pass the threshold with that key still the nearest.
        if k == line {
            return;
        }
        // Only shorten a chromatic move from a settled chord. Keep the
        // ordinary decision if this batch can already complete its wait.
        let early = fall_end.is_some_and(|end| {
            k < line && !self.keyed && s.key.is_none() && s.ornament_s == 0. && s.centre_s == 0.
                && wait == 0.020 && s.change == 1.5 && end - since < wait - RATE_SLACK_S
                && now_s - since >= wait / 2. - RATE_SLACK_S
                && self.note_since.is_some_and(|start| now_s - start >= 4. * wait - RATE_SLACK_S)
        });
        if now_s - since >= wait - RATE_SLACK_S || early {
            self.replay_falls += u64::from(early);
            let heard = sung_semitone(m, k);
            (self.line, self.line_moved, self.line_heard) = (Some(k), Some(now_s), Some(heard));
            self.far_since = None;
            self.stood.clear();
            self.away.clear();
            self.off = 0.0;
            if self.ornament {
                self.held_moves += 1;
                return;
            }
            // The move that shows the ornament still moves the chord: in a trill it is the turn
            // back to the main note. The moves after it hold.
            self.ornament = quick;
            self.move_to(k, heard, now_s, since);
            self.count_beat(s.meter, since);
        }
    }

    /// The note sounding stops at `now_s`.
    fn let_go(&mut self, now_s: f64) {
        self.settle(now_s);
        self.key = None;
        self.burst_onset = false;
        self.line_from(None);
        self.new_note(None);
        self.finder.note_ended();
        if let (Some(a), Some(b)) = (self.began.take(), self.last_sung) {
            self.last_note_ms = Some((b - a + 1.0 / TICK_HZ) * 1000.0);
        }
        self.ended = self.last_sung;
        self.off_at = Some(now_s);
    }

    /// One tick on which the keys are the voice (`key_voice`), at `level` dBFS. The key is the note
    /// sung and nothing about it is unsure, so it starts on the press, with no onset, move or
    /// ornament time; it lets go after the release time as a voice does. A press on a note sounding
    /// starts it again, on its own beat, and a note that moves with no press is a move. The key
    /// finder hears it. The loud level, the brightness, the breath and the range do not: they are
    /// the singer's.
    fn step_keys(&mut self, s: &CompiledSung, now_s: f64, said: &Said, level: f64) {
        self.level_now = Some(level);
        self.heard.clear();
        self.recent.clear();
        (self.streak_since, self.far_since) = (None, None);
        self.sung_now = said.key.is_some();
        let Some(m) = said.key.map(|k| i32::from(k) - s.transpose) else {
            if self.key.is_some() && self.last_sung.is_none_or(|t| now_s - t >= s.release_s - RATE_SLACK_S) {
                self.let_go(now_s);
            }
            return;
        };
        let k = s.nearest(f64::from(m));
        if !self.keyed {
            let held = self.began.zip(self.last_sung).is_some_and(|(a, b)| (b - a) * 1000.0 >= SUNG_HOLD_FROM_MS);
            self.level_from = self.sung_level.filter(|_| self.key.is_some() && held);
        }
        if said.struck || self.key.is_none() {
            if self.key.is_some() {
                self.let_go(now_s);
            }
            self.line_step = self.settled.map(|from| m - from);
            (self.sung_note, self.key) = (Some(m), Some(k));
            self.burst_onset = true;
            self.line_from(Some(k));
            (self.began, self.voice_on) = (Some(now_s), Some(now_s));
            self.new_note(Some(now_s));
            self.gap_ms = self.ended.map(|e| (now_s - e - 1.0 / TICK_HZ).max(0.0) * 1000.0);
            self.onset(now_s);
            self.count_beat(s.meter, now_s);
            self.started += 1;
            self.struck_at = said.struck.then_some(now_s);
        } else if self.key != Some(k) || !self.keyed {
            (self.keyed, self.struck_at) = (true, None);
            self.line_from(Some(k));
            self.move_to(k, m, now_s, now_s);
        }
        self.keyed = true;
        self.last_sung = Some(now_s);
        self.sung_level = Some(level);
        self.follow(k, now_s, f64::from(k));
        self.finder.hear(k, f64::from(m));
    }

    /// How far under its note a key's note still stands at `now_s`, semitones: `KEY_SCOOP_CENTS` as
    /// it is struck, gone after `KEY_SCOOP_S` or a third of the time since the note before. A note
    /// the keys take from a voice, or that goes back to an older key, starts straight.
    fn key_scoop(&self, now_s: f64) -> f64 {
        let Some(from) = self.struck_at else { return 0.0 };
        let gap = match self.onsets.as_slice() {
            [.., a, b] => b - a,
            _ => f64::INFINITY,
        };
        let left = 1.0 - (now_s - from) / KEY_SCOOP_S.min(gap / 3.0).max(1e-6);
        KEY_SCOOP_CENTS / 100.0 * left.clamp(0.0, 1.0).powi(2)
    }

    /// The voice leaves the note sounding at `now_s`: it becomes the one the line is measured from
    /// if the voice stood on it `SUNG_LINE_SETTLE_MS` or longer.
    fn settle(&mut self, now_s: f64) {
        if let (Some(k), Some(since)) = (self.sung_note, self.voice_on)
            && self.key.is_some()
            && (now_s - since) * 1000.0 >= SUNG_LINE_SETTLE_MS - RATE_SLACK_S * 1000.0
        {
            self.settled = Some(k);
        }
    }

    /// What the line adds to `VoiceLevelLineDbfs` at `now_s`, dB, while the note sounds or the
    /// chord's release (`release_s`) runs after it: its step from the last settled note, and the
    /// beat of the bar it started on under a meter.
    fn line_lift_db(&self, now_s: f64, release_s: f64) -> f64 {
        let lit = self.key.is_some() || self.off_at.is_some_and(|off| now_s - off < release_s - RATE_SLACK_S);
        if !lit {
            return 0.0;
        }
        let step = match self.line_step {
            Some(d) => {
                let leap = if d.abs() >= SUNG_LINE_LEAP_SEMITONES { SUNG_LINE_LEAP_DB } else { 0.0 };
                leap + if d > 0 { SUNG_LINE_RISE_DB } else { 0.0 }
            }
            None => 0.0,
        };
        let beats = self.grid.map(|((b, _), ..)| b);
        let accent = match (self.beat, beats) {
            (Some(1), Some(_)) => SUNG_DOWNBEAT_DB,
            (Some(3), Some(4)) | (Some(4), Some(6)) => SUNG_MIDBEAT_DB,
            _ => 0.0,
        };
        step + accent
    }

    /// A note starts at voice time `t` under `meter` (beats a bar, a beat's length): the run's
    /// first note under it lays the grid with itself on beat 1; a later one within
    /// `SUNG_BEAT_WINDOW` of a beat takes that beat and pulls the grid `SUNG_BEAT_PULL` of the way
    /// to itself, and one further off takes none. A meter changed in the run lays the grid again.
    fn count_beat(&mut self, meter: Option<(u8, f64)>, t: f64) {
        let Some((beats, period)) = meter else {
            (self.grid, self.beat) = (None, None);
            return;
        };
        self.metered += 1;
        let (at, n) = match self.grid.filter(|(m, ..)| *m == (beats, period)) {
            None => (t, 0),
            Some((_, at, n0)) => {
                let k = ((t - at) / period).round();
                let miss = t - (at + k * period);
                if miss.abs() > SUNG_BEAT_WINDOW * period + RATE_SLACK_S {
                    self.beat = None;
                    return;
                }
                (at + k * period + SUNG_BEAT_PULL * miss, n0 + k as i64)
            }
        };
        self.grid = Some(((beats, period), at, n));
        self.beat = Some((n.rem_euclid(i64::from(beats)) + 1) as u8);
        self.on_beat += 1;
    }

    /// A note starts on sung key `k`, or with `None` stops: the line starts on it with no
    /// ornament and no move behind it, so a slide into a note is not taken for one.
    fn line_from(&mut self, k: Option<i32>) {
        (self.line, self.line_moved, self.line_heard, self.ornament) = (k, None, None, false);
        self.centre.clear();
        self.stood.clear();
        self.away.clear();
        self.off = 0.0;
    }

    /// Where the voice sings the note the line is on, semitones from key `line`: the median of its
    /// readings that have stood on the note over the last `SUNG_OWN_WINDOW_S`, no more than
    /// `SUNG_OWN_PULL` either way. 0 until the note has stood `SUNG_OWN_SETTLE_S`.
    fn own_centre(&self, line: i32, now_s: f64) -> f64 {
        let settled = self.stood.first().is_some_and(|&(t, _)| now_s - t >= SUNG_OWN_SETTLE_S - RATE_SLACK_S);
        if !settled {
            return 0.0;
        }
        (median(&self.stood) - f64::from(line)).clamp(-SUNG_OWN_PULL, SUNG_OWN_PULL)
    }

    /// The chord moves to sung key `k` at `now_s`, a move within the line, the voice having
    /// reached it at `voice_on`, singing note `heard` (`sung_semitone`).
    fn move_to(&mut self, k: i32, heard: i32, now_s: f64, voice_on: f64) {
        self.finder.note_ended();
        self.settle(voice_on);
        self.voice_on = Some(voice_on);
        self.line_step = self.settled.map(|from| heard - from);
        self.sung_note = Some(heard);
        self.key = Some(k);
        self.new_note(Some(now_s));
        self.gap_ms = Some(0.0);
        self.onset(now_s);
        // The range is the singer's: a key's note is not in it.
        if !self.keyed {
            self.took(k);
        }
        self.moves += 1;
    }

    /// A note starts or moves at `now_s`, or with `None` stops: its pitch window starts empty.
    fn new_note(&mut self, now_s: Option<f64>) {
        (self.note_since, self.straight_since) = (now_s, now_s);
        self.window.clear();
    }

    /// Take the pitch `m` read at `now_s` into the window of the key `cur` sounding, in its octave,
    /// and restart the straight time when the window moves more than `SUNG_STRAIGHT_CENTS`.
    fn follow(&mut self, cur: i32, now_s: f64, m: f64) {
        let k = f64::from(cur);
        let x = m + 12.0 * ((k - m) / 12.0).round() - k;
        if x.abs() > SUNG_OFF_MOST {
            return;
        }
        self.window.retain(|&(t, _)| t > now_s - SUNG_VIBRATO_WINDOW_S + RATE_SLACK_S);
        self.window.push((now_s, x));
        if self.spread().is_some_and(|c| c > SUNG_STRAIGHT_CENTS) {
            self.straight_since = Some(now_s);
        }
    }

    /// The window's peak to peak, cents.
    fn spread(&self) -> Option<f64> {
        let (lo, hi) = self.window.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &(_, x)| (lo.min(x), hi.max(x)));
        (lo <= hi).then_some((hi - lo) * 100.0)
    }

    /// `VoiceVibratoCents` at `now_s`.
    fn vibrato_cents(&self, now_s: f64) -> Option<f64> {
        let full = self.note_since.is_some_and(|t| now_s - t >= SUNG_VIBRATO_WINDOW_S - RATE_SLACK_S);
        self.key.and(full.then(|| self.spread()).flatten())
    }

    /// `VoiceStraightMs` at `now_s`.
    fn straight_ms(&self, now_s: f64) -> Option<f64> {
        self.key.and(self.straight_since).map(|t| (now_s - t) * 1000.0)
    }

    /// `VoiceWobbleCents` at `now_s`: the newest reading in the window less the window's mean,
    /// cents, scaled in from `SUNG_STRAIGHT_CENTS` to `SUNG_WOBBLE_FULL_CENTS` of peak to peak;
    /// 0 on a glide, with no note, or before the window is full.
    fn wobble_cents(&self, now_s: f64) -> f64 {
        let (Some(spread), Some(&(_, last))) = (self.vibrato_cents(now_s), self.window.last()) else { return 0.0 };
        let gain = ((spread - SUNG_STRAIGHT_CENTS) / (SUNG_WOBBLE_FULL_CENTS - SUNG_STRAIGHT_CENTS)).clamp(0.0, 1.0);
        if gain == 0.0 {
            return 0.0;
        }
        let mean = self.window.iter().map(|&(_, x)| x).sum::<f64>() / self.window.len() as f64;
        let crossings = self.window.windows(2).filter(|w| (w[0].1 - mean).signum() != (w[1].1 - mean).signum()).count();
        if crossings < SUNG_WOBBLE_CROSSINGS {
            return 0.0;
        }
        let [lo, hi] = SUNG_WOBBLE_SINE_SHARE;
        let smooth = ((self.sine_share() - lo) / (hi - lo)).clamp(0.0, 1.0);
        gain * smooth * (last - mean) * 100.0
    }

    /// The share of the window's variance that the best sine at `SUNG_WOBBLE_RATES_HZ`, with its
    /// own phase and offset, explains: 1 for one smooth wave, near 0 for a ragged reading.
    fn sine_share(&self) -> f64 {
        let Some(&(t0, _)) = self.window.last() else { return 0.0 };
        let n = self.window.len() as f64;
        let mean = self.window.iter().map(|&(_, x)| x).sum::<f64>() / n;
        let var: f64 = self.window.iter().map(|&(_, x)| (x - mean).powi(2)).sum();
        if var <= 0.0 {
            return 0.0;
        }
        let [lo, hi] = SUNG_WOBBLE_RATES_HZ;
        let steps = ((hi - lo) / 0.25).round() as usize;
        (0..=steps)
            .map(|k| {
                let w = std::f64::consts::TAU * (lo + 0.25 * k as f64);
                // Least squares on [sin, cos, 1] through the normal equations.
                let mut a = [[0.0f64; 3]; 3];
                let mut b = [0.0f64; 3];
                for &(t, x) in &self.window {
                    let row = [(w * (t - t0)).sin(), (w * (t - t0)).cos(), 1.0];
                    for i in 0..3 {
                        b[i] += row[i] * x;
                        for j in 0..3 {
                            a[i][j] += row[i] * row[j];
                        }
                    }
                }
                let Some(c) = solve3(a, b) else { return 0.0 };
                let resid: f64 = self.window.iter().map(|&(t, x)| (x - (c[0] * (w * (t - t0)).sin() + c[1] * (w * (t - t0)).cos() + c[2])).powi(2)).sum();
                1.0 - resid / var
            })
            .fold(0.0, f64::max)
    }

    fn onset(&mut self, t: f64) {
        self.onsets.push(t);
        if self.onsets.len() > SUNG_TEMPO_NOTES + 1 {
            self.onsets.remove(0);
        }
    }

    /// `PolicyInput::VoiceTempoBpm`.
    fn tempo_bpm(&self) -> Option<f64> {
        if self.onsets.len() < SUNG_TEMPO_NOTES + 1 {
            return None;
        }
        let mut gaps: Vec<f64> = self.onsets.windows(2).map(|w| w[1] - w[0]).collect();
        gaps.sort_by(f64::total_cmp);
        let n = gaps.len();
        let median = if n % 2 == 1 { gaps[n / 2] } else { (gaps[n / 2 - 1] + gaps[n / 2]) / 2.0 };
        (median > 0.0).then(|| 60.0 / median)
    }

    /// `PolicyInput::VoiceRingMs`.
    fn ring_ms(&self) -> Option<f64> {
        let n = self.last_note_ms?;
        Some(match self.tempo_bpm() {
            Some(bpm) => n.min(SUNG_RING_BEATS * 60_000.0 / bpm),
            None => n,
        })
    }

    /// `PolicyInput::VoiceLevelHeldDbfs` at `now_s`, from this tick's `level` and how long the
    /// chord's release runs, `release_s`.
    fn held_level(&self, now_s: f64, level: Option<f64>, release_s: f64) -> Option<f64> {
        let long = |ms: f64| ms >= SUNG_HOLD_FROM_MS;
        let held = match (self.key, self.off_at) {
            // The keys are taking the note over from the voice that held it.
            (Some(_), _) if self.level_from.is_some() => true,
            // A note sounding: held through a reading that is not sung, until the note lets go or
            // the voice comes back.
            (Some(_), _) => !self.sung_now && self.began.zip(self.last_sung).is_some_and(|(a, b)| long((b - a) * 1000.0)),
            // Let go: held while its release runs; the voice coming back before the next note
            // starts does not end it.
            (None, Some(off)) => now_s - off < release_s - RATE_SLACK_S && self.last_note_ms.is_some_and(long),
            (None, None) => false,
        };
        if held { self.sung_level.or(level) } else { level }
    }

    /// `PolicyInput::VoiceGapMs` at `now_s`.
    fn gap_ms(&self, now_s: f64) -> Option<f64> {
        match (self.key, self.ended) {
            (None, Some(e)) => Some((now_s - e) * 1000.0),
            (Some(_), _) => self.gap_ms,
            (None, None) => None,
        }
    }
}

/// What the sung notes read at one tick (`Runner::sung_readings`), whether or not a rule uses it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SungReadings {
    /// Whether this tick's reading counts as sung.
    pub sung: bool,
    /// The note the chord plays, and the one the voice is on, as sung.
    pub key: Option<i32>,
    pub line: Option<i32>,
    /// Whether the chord holds through an ornament.
    pub ornament: bool,
    /// Chords started and moved so far.
    pub notes: u64,
    /// `VoiceVibratoCents`, `VoiceStraightMs`, `VoiceWobbleCents`, `VoiceNoteMs`, `VoiceTempoBpm`.
    pub vibrato_cents: Option<f64>,
    pub straight_ms: Option<f64>,
    pub wobble_cents: f64,
    pub last_note_ms: Option<f64>,
    pub tempo_bpm: Option<f64>,
    /// The loud level learned so far, dBFS, with no floor under it.
    pub loud_level_dbfs: f64,
    /// `VoiceBrightDb`'s slope, dB per dB.
    pub bright_slope: f64,
    /// The key found from the notes sung, whatever key the policy plays in.
    pub key_found: Option<SingKey>,
}

/// One decision per voiced frame, shared by all rules. Missing readings leave
/// the hardware where it was and cannot cause a pending transition.
#[derive(Debug, Clone, Default)]
struct VowelPosition {
    last: Option<(u8, f64)>,
}

impl VowelPosition {
    fn hear(&mut self, now: f64, balance: Option<f32>) -> Option<u8> {
        let db = balance.filter(|v| v.is_finite())?;
        let previous = self.last.map(|(p, _)| p);
        if let Some((p, changed)) = self.last
            && now - changed < 0.040 - RATE_SLACK_S
        {
            return Some(p);
        }
        let low = if previous == Some(0) { -7.5 } else { -9.0 };
        let high = if previous == Some(2) { -2.5 } else { -1.0 };
        let position = u8::from(db > low) + u8::from(db > high);
        if previous != Some(position) {
            self.last = Some((position, now));
        }
        Some(position)
    }
}

/// Voice levels used in the last decision, in the reader's gain at that tick.
pub struct VoiceReference {
    pub room_top_dbfs: Option<f64>,
    pub confirmed_age_ms: Option<f64>,
    pub reference_dbfs: Option<f64>,
}

/// Why the active Vocoder gesture is narrow or wide at this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpreadPhase {
    Waiting,
    Holding,
    Opening,
    Open,
    Brief,
    Pause,
    PitchChanged,
    NewAttack,
    Missing,
    Stale,
    Interrupted,
}

/// One request before FINE smoothing, rate limits, other bends or Push.
/// This is neither a MIDI readback nor a pitch measurement.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LiveSpread {
    pub phase: SpreadPhase,
    pub held_ms: u64,
    /// Requested magnitude per side, in cents.
    pub target_cents: f64,
}

impl LiveSpread {
    fn narrow(phase: SpreadPhase) -> Self {
        Self { phase, held_ms: 0, target_cents: 0.0 }
    }
}

/// One continuous, pitched part of a phrase. An opt-in Vocoder gesture uses only the
/// existing FINE rules. There are no queued events, independent threads or new notes.
/// A new run starts empty. The existing owner takes care of cancellation and restoration.
#[derive(Debug, Clone, Copy)]
struct SpreadHold {
    began: f64,
    last: f64,
    first_window: f64,
    last_window: f64,
    advanced_at: f64,
    pitch: f32,
}

impl SpreadHold {
    fn step(hold: &mut Option<Self>, last: Option<LiveSpread>, now: f64, input: &PolicyInputs, gate: f32, attack: Option<SpreadPhase>) -> LiveSpread {
        use SpreadPhase::*;
        let pitched = input.pitch_midi.filter(|x| x.is_finite())
            .filter(|_| input.level_dbfs.is_some_and(|x| x.is_finite() && x >= gate))
            .filter(|_| input.unvoiced == Some(0.0));
        let Some(pitch) = pitched else {
            *hold = None;
            return LiveSpread::narrow(match last.map(|s| s.phase) {
                Some(Open | Opening | Pause) => Pause,
                Some(Holding | NewAttack | PitchChanged | Brief) => Brief,
                _ => Waiting,
            });
        };
        let window = input.voice_window_end_s.unwrap_or(now);
        // A long interval without observations is not evidence of a held vowel.
        // A 1024-sample callback at 44.1 kHz can span three 10 ms reads.
        // Compare against the first pitch, so a slow glide cannot accumulate width.
        let restart = match hold {
            None => Some(attack.unwrap_or(Holding)),
            Some(h) if !(0.0..=0.025).contains(&(now - h.last))
                || !(0.0..=0.040).contains(&(window - h.last_window)) => Some(Interrupted),
            Some(h) if now - h.advanced_at > 0.040 => Some(if window == h.last_window { Stale } else { Interrupted }),
            Some(h) if (pitch - h.pitch).abs() > 0.8 => Some(PitchChanged),
            _ => attack,
        };
        if let Some(phase) = restart {
            *hold = Some(Self { began: now, last: now, first_window: window, last_window: window, advanced_at: now, pitch });
            return LiveSpread::narrow(phase);
        }
        let Some(h) = hold else { return LiveSpread::narrow(Waiting) };
        h.last = now;
        if window > h.last_window {
            h.last_window = window;
            h.advanced_at = now;
        }
        // A repeated window cannot advance the gesture, nor can a burst of catch-up samples.
        let held = (h.advanced_at - h.began).min(window - h.first_window);
        let u = ((held - 0.180) / 0.120).clamp(0.0, 1.0);
        let phase = if u >= 1.0 {
            Open
        } else if u > 0.0 {
            Opening
        } else {
            // Keep a reset visible during the short hold. A frozen reader
            // stays marked until a fresh window actually arrives.
            match last.map(|s| s.phase) {
                Some(Stale) if window == h.first_window => Stale,
                Some(p @ (NewAttack | PitchChanged | Interrupted)) => p,
                _ => Holding,
            }
        };
        LiveSpread { phase, held_ms: (held * 1000.0).round() as u64, target_cents: 7.0 * u * u * (3.0 - 2.0 * u) }
    }
}

/// A policy and what it remembers between ticks.
#[derive(Debug, Clone)]
pub struct Runner {
    policy: Policy,
    states: Vec<RuleState>,
    switch_states: Vec<SwitchState>,
    sung: SungState,
    vowel: VowelPosition,
    /// The singer's readings behind `VoiceHead` and `VoiceFry`.
    voicing: VoicingFit,
    /// The room's noise, kept across update_policy: it is the mic's, not the policy's.
    room: RoomNoise,
    /// Whether a voice is over the gate, kept across update_policy too.
    voice_now: VoiceNow,
    spread: Option<SpreadHold>,
    live_spread: Option<LiveSpread>,
    witness: witness::Witness,
    /// The input trim learned, kept across update_policy for the same reason.
    trim: InputTrim,
    /// The settings `VoiceMatch` rules write, kept across update_policy: they are the voice's.
    matched: VoiceMatch,
    /// Attenuation shared by Robot's three matched volumes while playing chords.
    robot_chord: ChordHeadroom,
    /// The push on the running mode, and Match's answer under one.
    push: Layer,
    deeper: Deeper,
    ticks: u64,
    /// CCs to send at the next tick: the put-back of a switch that update_policy dropped while on.
    pending: Vec<Write>,
    /// Notes sounding now, as (panel, note).
    sounding: Vec<(u8, u8)>,
    /// Note events decided and not yet taken.
    notes: Vec<NoteEvent>,
    notes_started: u64,
    /// The most notes left out at once by `MAX_NOTES`.
    notes_capped: usize,
    /// Keys the run plays on LEFT as if held on the keyboard (`play_keys`), for a replay with no
    /// one at the synth. Sounded and released through `sounding` like every other note.
    played_keys: Vec<u8>,
    /// When a key was last held, for sung notes that put the keys first.
    key_held_at: Option<f64>,
    /// Last live input window during Vocoder keyboard priority. A second
    /// read of it cannot start a new carrier when priority ends.
    priority_window: Option<f64>,
    /// Whether the keys have the run's sung voices resting (`SungNotes::keys_first_ms`).
    by_keys: bool,
    /// The keys held at the last tick, to tell a key going down from one still held.
    keys_before: Vec<u8>,
    /// Ticks on which a key went down, since the run started.
    presses: u64,
    /// The presses the key gesture inputs read, and the gesture as the last tick read it.
    key_presses: KeyPresses,
    key_gesture: KeyGesture,
    /// The spec's character, performing or at rest.
    character: CharacterRun,
    /// Where the spec's phrase stands, and the volume each panel is held under by hand.
    phrase: PhraseRun,
    by_hand: [u8; 3],
    gesture: gesture::GestureRun,
    /// The singer's own loud level the last tick read the voice against, dBFS.
    own_dbfs: Option<f64>,
    /// The spec's key voice, and what the last tick read while the keys spoke.
    key_lead: KeyLead,
    spoken: Option<PolicyInputs>,
    /// When the mic last gave a level, s.
    heard_at: Option<f64>,
    /// The channel volumes that sound, where they are not the ones this run asked for
    /// ([`Self::tick_in_run`]).
    sound_at: Option<[u8; 3]>,
}

/// The panel CCs a character writes, in the order `CharacterRun` keeps them; the panel's mixer
/// volume is one more.
const CHARACTER_CCS: [u8; 8] = [
    panel::SG_MOD_ON,
    panel::MG1_WAVEFORM,
    panel::MG1_FREQ,
    panel::SG_SCALE,
    panel::SG_WAVEFORM,
    panel::SG_COARSE,
    panel::DLPF_CUTOFF,
    panel::SG_MOD_MG1,
];
/// The most frames one tick plays when the ticks came late, so a stall is not answered with a burst.
const CHARACTER_CATCH_UP: u64 = 5;
/// How far a character's syllables stray at Sloppy 100%, as `character::Performer::frame` takes it.
pub const CHARACTER_STRAY: f32 = 0.4;
/// The key rates between which the keys raise a character's energy, presses a second: at or under
/// the first, one press in `KEY_RATE_WINDOW_S`, the energy is `CHARACTER_HELD`; at the second it
/// is 1; between them a straight line. Like every figure of the steer, a design choice not yet
/// judged by ear.
pub const CHARACTER_RATE_HZ: [f64; 2] = [0.5, 4.0];
/// The energy the keys give a held key with no playing: the middle
/// (`character::ENERGY_AS_LEARNED`), where the draw and the rests are as learned, so a held key
/// talks as it does with nothing steering it. Energies under it are an `energy_input`'s to reach.
/// It was 0.25 until 2026-12-22. On the synth one take of a held key then sounded 0.63 of the
/// time against 0.83 with nothing steering (reference/measured-response.md, "The held key
/// steered calm").
pub const CHARACTER_HELD: f64 = crate::character::ENERGY_AS_LEARNED as f64;
/// What a leap of an octave or more between two presses adds to the energy the keys ask for; a
/// smaller leap adds its share of an octave of it.
pub const CHARACTER_LEAP: f64 = 0.4;
/// How long a leap's addition takes to fall to 0.37 of itself, s.
pub const CHARACTER_LEAP_S: f64 = 1.0;
/// The time constants the energy follows what is asked with, s: rising, then falling. It rises
/// faster than it falls, so a burst of playing is heard at once and it settles back slowly.
pub const CHARACTER_ENERGY_S: [f64; 2] = [0.5, 1.5];

/// A character's run inside a policy run. It starts on the tick a key is first held, or the
/// switch its `when` names turns on, and ends on the tick neither holds: there it sends the
/// volume to 0 and puts back the panel fields it moved, as they stood when it started. A run that
/// stops while it plays leaves those to the run's own put-back, which holds every CC a tick wrote.
///
/// Its energy belongs to the playing, not to one held key: it is followed on every tick, keys
/// held or not, so a run of short notes builds it up across the gaps between them.
///
/// Performing by the switch, it reads the highest note the switch holds on its panel as its key
/// (`Policy::character_switch`), and that note is the one that sounds: the character sends none.
/// `Runner::evaluate` picks the key it reads and `Runner::tick_notes` the note that sounds. At
/// each hand-over:
///
/// - The switch turns on with no key held: a new phrase starts on the switch's note, on a seed
///   of its own (`switched`).
/// - A key is pressed while the switch performs: even with hold_phrase the first physical or
///   screen key starts a new phrase. The switch's notes on the panel rest. Two notes on
///   the panel would double the character at the interval between them. The resting switch
///   claims no panel, so on CENTER or RIGHT the key sounds through `mirror_keys` as it does with
///   no switch, and with no mirror there the panel has no note while the key is held.
/// - The last key is let go with the switch still on: the phrase goes on, reading the switch's
///   note again. That note starts on the tick after, so a note the key shared gets its note-off
///   before its note-on.
/// - The switch turns on or off while a key is held: nothing changes, the keys perform.
/// - Neither holds: the run ends, as above.
///
/// The note the switch holds for the character outlives the tick that starts it. It lasts as
/// long as the character performs by the switch, so through the switch's release after its value
/// has fallen (`Runner::tick_notes`), and a pause shorter than the release sends no note. It ends:
///
/// - when the switch turns off, the release after its value fell, on the tick the run ends;
/// - when a key is held: it rests, and starts again the tick after the last key is let go if the
///   switch is still on;
/// - when the policy run stops, by whichever path: its length, a cancel, a PANIC, the window or
///   another session taking control, the speaker saver turned off, the mic stopping, a trajectory
///   or a MIDI file starting, or a panic on the runner's thread. The note went out as one of the
///   run's notes, so the run's put-back holds it and releases it (`RunRestore::notes_off`), and
///   every one of those stops ends in that put-back;
/// - when `Runner::replace` swaps in a policy that no longer holds it: the next tick releases
///   it. A swap that keeps the switch and changes the character starts a new phrase (`recast`) and
///   keeps the note, or moves it to the new character's home key when the switch lists no keys
///   (`SwitchNotes::keys`).
#[derive(Debug, Clone, PartialEq, Default)]
struct CharacterRun {
    performer: Option<crate::character::Performer>,
    voice: crate::character::Voice,
    /// Whether the input actually conducted this tick, after its gate and availability checks.
    input_read: bool,
    /// The energy the performer is steered with, 0 to 1; none while nothing steers it.
    energy: Option<f64>,
    /// What the last leap still adds, and when the energy was last followed, s.
    leap: f64,
    energy_at: Option<f64>,
    /// When the key that started this phrase went down, and the frames played since.
    began: f64,
    frames: u64,
    /// Press count at the last attack. Adding a lower key can steer the energy
    /// without changing PUSH's random offset for the current syllable.
    phrase_presses: u64,
    /// The last catch-up already played the frame a prompt next tick may ask for.
    caught_up: bool,
    /// The share of a frame a push still owes, over the clock's.
    ahead: f32,
    /// Each of `CHARACTER_CCS` and the volume, as the synth held it before the first key.
    before: [u8; 9],
    sent: [Option<u8>; 9],
    phrases: u64,
    /// Runs the switch started with no key held. A press seeds its phrase with the count of
    /// presses; a run the switch starts has no press, so it adds this, and two of them differ.
    switched: u64,
    /// The register lift last read, semitones: 0 from each new phrase until the lift input reads.
    lift: f32,
    sends: u64,
    /// The policy was swapped for one with another character while this one performed
    /// (`Runner::replace`): the next tick starts a new phrase in the new one, as a press does.
    /// The performer's place is a syllable and a context of the old character, and the new one
    /// need not have them.
    recast: bool,
    /// Where a recital goes on when the next key goes down after every key was let go: the place
    /// of the recordings' next phrase in `character::Loaded::recital`. 0 again for another
    /// character.
    place: usize,
    /// The key it performs on; none while it is silent between keys.
    key: Option<u8>,
}

/// What drove the last character decision. A gated input can yield to
/// playing speed, or leave the performer at its previous energy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CharacterSteering {
    Speed,
    ChordSize,
    Input,
    Held,
    None,
}

/// A borrowed reading from the same tick as the policy inputs. No recording,
/// character data, file paths or extra reads of the instrument are needed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct LiveCharacter<'a> {
    pub name: &'a str,
    pub panel: u8,
    pub playing: bool,
    /// A switch can supply this key even when no fingers are down.
    pub key: Option<u8>,
    pub held_keys: usize,
    /// A lower key added under the sustained top note leaves this phrase running.
    pub hold_phrase: bool,
    pub steering: CharacterSteering,
    pub energy_input: Option<PolicyInput>,
    /// Phrase starts in this run and syllable starts in the current phrase.
    pub phrases: u64,
    pub syllables: Option<u64>,
    /// The eased Chirp Push amount applied separately from the energy reading.
    pub push: Option<f64>,
    /// Smoothed energy before Push, as shown in Stage. Absent between phrases
    /// with no performer, or when no energy has been set.
    pub energy: Option<f32>,
}

impl CharacterRun {
    /// The `i`th control it writes on `panel`: `CHARACTER_CCS`, then the volume.
    fn field(panel: usize, i: usize) -> (CcTarget, u8) {
        CHARACTER_CCS.get(i).map_or((CcTarget::Mixer, mixer::CH_VOLUME[panel]), |&cc| (CcTarget::Panel(panel as u8), cc))
    }

    /// A swap laid another setup over `panel`, and `says` is what that has for a control: there the
    /// panel goes back to when the last key goes up.
    fn laid_over(&mut self, panel: usize, says: impl Fn(CcTarget, u8) -> Option<u8>) {
        for (i, was) in self.before.iter_mut().enumerate() {
            let (target, cc) = Self::field(panel, i);
            *was = says(target, cc).unwrap_or(*was);
        }
    }

    fn active_energy(&self) -> Option<f32> {
        self.key.and(self.energy).map(|e| e as f32)
    }

    /// Follow the energy for one tick and give what the performer is steered with.
    ///
    /// The keys ask for `CHARACTER_HELD` up to 1 by their rate (`CHARACTER_RATE_HZ`), plus what
    /// the last leap still adds: on the tick of a press, `CHARACTER_LEAP` times the step from the
    /// press before as a share of an octave, which then dies away over `CHARACTER_LEAP_S`. A key
    /// held with no new press needs no reading of its own: `rate_hz` reads 0 once
    /// `KEY_RATE_WINDOW_S` has passed since the last press, and that asks for the middle. `held_s`
    /// is not read, because it jumps to an old key's age each time a trill over a held key lifts.
    /// `outside` is the energy input's reading and takes the keys' place on a tick it reads.
    ///
    /// The energy follows what is asked through one pole, `CHARACTER_ENERGY_S` rising or falling,
    /// so it never jumps from one frame to the next; only its first value is taken as asked.
    /// With no steer and no reading it stays where it was, and none at all draws as learned.
    fn conduct(&mut self, steer: CharacterSteer, now_s: f64, gesture: KeyGesture, pressed: bool, outside: Option<f64>) -> Option<f32> {
        self.input_read = outside.is_some();
        let dt = self.energy_at.replace(now_s).map_or(0.0, |t| (now_s - t).max(0.0));
        self.leap *= (-dt / CHARACTER_LEAP_S).exp();
        if pressed {
            self.leap = self.leap.max(CHARACTER_LEAP * (gesture.interval_semitones.abs() / 12.0).min(1.0));
        }
        let keys = (steer == CharacterSteer::Keys).then(|| {
            let [held, full] = CHARACTER_RATE_HZ;
            let rate = ((gesture.rate_hz - held) / (full - held)).clamp(0.0, 1.0);
            (CHARACTER_HELD + (1.0 - CHARACTER_HELD) * rate + self.leap).min(1.0)
        });
        if let Some(asked) = outside.or(keys) {
            self.energy = Some(match self.energy {
                None => asked,
                Some(e) => {
                    let tau = CHARACTER_ENERGY_S[usize::from(asked < e)];
                    e + (asked - e) * (1.0 - (-dt / tau).exp())
                }
            });
        }
        self.energy.map(|e| e as f32)
    }

    /// One tick: the CCs to send on `panel` (0-based) with `keys` held. `by_switch` says `keys`
    /// is the note of the switch the character performs by, standing in with no key held.
    /// `pressed` is a key that starts a phrase this tick, `presses` counts all presses in the run,
    /// `energy` what `conduct` gave for this tick, `recite` the spec's own, `lift` what the
    /// lift input reads on this tick, and `wilder` how far a push has it: it talks up to twice as
    /// fast, strays that share of the way to a full stray from wherever Sloppy has it, and throws
    /// each syllable by up to `push::CHIRP_THROW_ST`.
    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        c: &crate::character::Loaded,
        panel: usize,
        now_s: f64,
        keys: &[u8],
        by_switch: bool,
        pressed: Option<u8>,
        presses: u64,
        live: &HardwarePatch,
        sloppy: Option<Sloppy>,
        energy: Option<f32>,
        recite: bool,
        lift: Option<f32>,
        wilder: f32,
    ) -> Vec<Write> {
        use crate::character::{FRAME_S, MG1_FREQ, Performer, Steer, Wave};
        use crate::codec::{bipolar_to_cc, selector_to_cc, unit_to_cc};
        let target = |i: usize| Self::field(panel, i);
        let mut out = Vec::new();
        self.key = keys.iter().max().copied();
        let Some(key) = self.key else {
            // The last key was let go, or the switch turned off: silence first, then the panel as
            // it was.
            if let Some(p) = self.performer.take() {
                // A recital goes on from its next phrase at the next key or the switch's next turn.
                self.place = p.next_phrase(c);
                for i in [8, 0, 1, 2, 3, 4, 5, 6, 7] {
                    let v = if i == 8 { 0 } else { self.before[i] };
                    if self.sent[i].is_some_and(|s| s != v) {
                        let (target, cc) = target(i);
                        out.push(Write { target, cc, value: v });
                    }
                }
                self.sends += out.len() as u64;
                self.sent = [None; 9];
                self.voice = crate::character::Voice::default();
            }
            return out;
        };
        if self.performer.is_none() {
            for i in 0..9 {
                let (t, cc) = target(i);
                self.before[i] = live.get(t, cc);
            }
            self.sent = self.before.map(Some);
            if by_switch {
                self.switched += 1;
            }
        }
        let recast = std::mem::take(&mut self.recast);
        let restart = self.performer.is_none() || pressed.is_some() || recast;
        if restart {
            self.phrase_presses = presses;
        }
        let seed = u64::from(sloppy.map_or(0, |s| s.seed)) << 32 | (self.phrase_presses + self.switched);
        if restart {
            // Each attack starts a new phrase, on its own seed. So does the switch turning
            // on with no key held, and so does another character. A recital goes on at the
            // recordings' next phrase, and another character's at its first.
            let place = if recast { 0 } else { self.performer.as_ref().map_or(self.place, |p| p.next_phrase(c)) };
            self.performer.get_or_insert_with(|| Performer::new(seed)).restart(seed, place);
            (self.began, self.frames, self.phrases, self.lift) = (now_s, 0, self.phrases + 1, 0.0);
            self.caught_up = false;
        }
        self.lift = lift.unwrap_or(self.lift);
        let Some(p) = &mut self.performer else { return out };
        let stray = sloppy.filter(|s| s.on).map_or(0.0, |s| f32::from(s.amount_pct) / 100.0 * CHARACTER_STRAY);
        let stray = stray + (1.0 - stray) * wilder;
        // Allow a millisecond of jitter in seconds before counting 10 ms frames.
        // A late wake at 19.1 ms can already play the 20 ms frame. If the next
        // tick asks for that same frame, keep it. Releases and new phrases
        // have already been handled above. Ordinary ticks still play at least one.
        let due = ((now_s - self.began + RATE_SLACK_S) / FRAME_S).floor() as u64 + 1;
        if self.caught_up && due == self.frames {
            return out;
        }
        let play = due.saturating_sub(self.frames).clamp(1, CHARACTER_CATCH_UP);
        self.caught_up = play > 1;
        self.frames = due.max(self.frames + play);
        // Every frame due goes through the voice, late or not, so the octave and the wave form are
        // chosen on the same frames as in a run on time; only the last one's values are sent.
        let mut want = self.sent;
        // Pushed, it talks faster: up to one frame more a tick, over the clock's own.
        self.ahead = if wilder > 0.0 { self.ahead + wilder } else { 0.0 };
        let more = self.ahead.floor();
        self.ahead -= more;
        for _ in 0..play + more as u64 {
            // And it throws each syllable up or down, the way its count in the phrase draws.
            let thrown = if wilder > 0.0 { wilder * push::CHIRP_THROW_ST * crate::motion::noise(seed, p.syllables) as f32 } else { 0.0 };
            let frame = p.frame(c, Steer { stray, energy, recite, lift: self.lift + thrown });
            let k = self.voice.knobs(&frame, key, c);
            let wave = match k.wave {
                Wave::Triangle => 0,
                Wave::Sawtooth => 1,
                Wave::Pulse => 4,
            };
            let volume = unit_to_cc(k.volume);
            want[8] = Some(saver_cap(live, panel).map_or(volume, |cap| volume.min(cap)));
            // In a rest only the volume moves: the knobs stay where the last syllable left them.
            if frame.on {
                let knobs = [
                    127,
                    selector_to_cc(0, 6),
                    unit_to_cc(MG1_FREQ),
                    selector_to_cc(k.scale, 4),
                    selector_to_cc(wave, 6),
                    bipolar_to_cc(k.coarse, 7.0),
                    unit_to_cc(k.cutoff),
                    unit_to_cc(k.depth),
                ];
                for (slot, v) in want.iter_mut().zip(knobs) {
                    *slot = Some(v);
                }
            }
        }
        for (i, v) in want.into_iter().enumerate() {
            if let Some(v) = v.filter(|_| v != self.sent[i]) {
                self.sent[i] = Some(v);
                let (target, cc) = target(i);
                out.push(Write { target, cc, value: v });
            }
        }
        self.sends += out.len() as u64;
        out
    }
}

/// Whether the synth's keyboard has this key. Notes outside it move nothing on the synth.
fn on_keyboard(key: &u8) -> bool {
    (NOTE_MIN..=NOTE_MAX).contains(key)
}

/// Approximate equal power for N separate keys. This is a musical balance,
/// not a peak limit. The independent return guard still watches the sum.
#[derive(Debug, Clone, Copy, Default)]
struct ChordHeadroom {
    db: f64,
    release_after: f64,
}

impl ChordHeadroom {
    fn follow(&mut self, now_s: f64, keys: &[u8]) -> f64 {
        let mask = keys.iter().copied().filter(on_keyboard).fold(0u128, |set, k| set | (1u128 << k));
        let target = 10.0 * f64::from(mask.count_ones().max(1)).log10();
        if target >= self.db {
            self.db = target;
            // Let the key voice close before bringing the volume back up.
            self.release_after = now_s + 0.120;
        } else if now_s > self.release_after {
            // At most 0.25 dB per read even if a tick came late.
            self.db = target.max(self.db - 0.25);
        }
        self.db
    }
}

impl Runner {
    /// Play `keys` on LEFT, at the keyboard's velocity, from the next tick until the run ends, as
    /// a hand on the keyboard would; the caller also reads them into `PolicyInputs::keys`, so the
    /// mirror and the key inputs see them as held. Each key once, at most `MAX_NOTES`. A key off
    /// the keyboard (`NOTE_MIN` to `NOTE_MAX`) is left out, since the synth sounds none there;
    /// saying so to the person is the caller's.
    pub fn play_keys(&mut self, keys: &[u8]) {
        let mut k: Vec<u8> = keys.iter().copied().filter(on_keyboard).collect();
        k.sort_unstable();
        k.dedup();
        k.truncate(MAX_NOTES);
        self.played_keys = k;
    }

    pub fn new(policy: Policy) -> Self {
        let states = policy.rules.iter().map(|r| RuleState { outs: vec![OutState::default(); r.outputs.len()], ..Default::default() }).collect();
        let switch_states = vec![SwitchState::default(); policy.switches.len()];
        Self {
            phrase: PhraseRun::starting(policy.phrase_set()),
            by_hand: [127; 3],
            gesture: gesture::GestureRun::starting(policy.gesture_set()),
            policy,
            states,
            switch_states,
            sung: SungState::default(),
            vowel: VowelPosition::default(),
            voicing: VoicingFit::default(),
            room: RoomNoise::default(),
            voice_now: VoiceNow::default(),
            spread: None,
            live_spread: None,
            witness: witness::Witness::default(),
            trim: InputTrim::default(),
            matched: VoiceMatch::default(),
            robot_chord: ChordHeadroom::default(),
            push: Layer::default(),
            deeper: Deeper::default(),
            ticks: 0,
            pending: Vec::new(),
            sounding: Vec::new(),
            notes: Vec::new(),
            notes_started: 0,
            notes_capped: 0,
            played_keys: Vec::new(),
            key_held_at: None,
            priority_window: None,
            by_keys: false,
            keys_before: Vec::new(),
            presses: 0,
            key_presses: KeyPresses::default(),
            key_gesture: KeyGesture::default(),
            character: CharacterRun::default(),
            own_dbfs: None,
            key_lead: KeyLead::default(),
            spoken: None,
            heard_at: None,
            sound_at: None,
        }
    }

    /// [`Self::tick`] for a run on the live state: the rules read the volumes as the run asked for
    /// them, and what the panels make in the room is read at the ones that sound, which a volume the
    /// person set lowers.
    pub fn tick_in_run(&mut self, now_s: f64, inputs: &PolicyInputs, sees: &crate::run_mixer::RunSees) -> Vec<Write> {
        self.tick_in_run_with_pitch(now_s, inputs, sees, None)
    }

    /// One real dispatch, optionally observing the intervening pitch of
    /// a replay. All rules, CC budgets and note ownership still tick once.
    pub fn tick_in_run_with_pitch(&mut self, now_s: f64, inputs: &PolicyInputs, sees: &crate::run_mixer::RunSees, pitch: Option<PitchBatch<'_>>) -> Vec<Write> {
        if self.policy.witness {
            self.witness.limits = Some([sees.limits[1], sees.limits[2]]);
        }
        self.by_hand = sees.limits;
        self.gesture.under.sees(sees);
        self.sound_at = Some(mixer::CH_VOLUME.map(|cc| sees.sounds.get(CcTarget::Mixer, cc)));
        match pitch {
            Some(batch) => self.tick_with_pitch(now_s, inputs, &sees.asked, Some(batch)),
            None => self.tick(now_s, inputs, &sees.asked),
        }
    }

    /// Whether the keys spoke for the voice at the last tick (`PolicySpec::key_voice`).
    pub fn keys_speak(&self) -> bool {
        self.key_lead.leads()
    }

    /// Whether the last tick took what the mic heard for the synth's own sound, so that no voice
    /// was heard whatever its level. Judged under a key voice alone.
    pub fn hears_only_the_synth(&self) -> bool {
        self.key_lead.hears_only_the_synth()
    }

    /// The playing gesture as the last tick read it, for a report of what the rules saw.
    pub fn key_gesture(&self) -> KeyGesture {
        self.key_gesture
    }

    /// Whether the keys held, or let go within `SungNotes::keys_first_ms`, have the sung voices
    /// resting at `now_s`. False for a policy whose voices play whatever the keys do.
    fn keys_come_first(&mut self, now_s: f64, keys: &[u8]) -> bool {
        if !keys.is_empty() {
            self.key_held_at = Some(now_s);
        }
        let wait = self.policy.sung.as_ref().and_then(|s| s.keys_first_s);
        wait.zip(self.key_held_at).is_some_and(|(w, t)| !keys.is_empty() || now_s - t < w - RATE_SLACK_S)
    }

    /// The sung line's `VoiceTempoBpm` and `VoiceGapMs` at `now_s`, as a rule reads them.
    pub fn sung_timing(&self, now_s: f64) -> (Option<f64>, Option<f64>) {
        (self.sung.tempo_bpm(), self.sung.gap_ms(now_s))
    }

    /// Replay moves made with a corroborated fall before the ordinary wait.
    pub fn replay_falls(&self) -> u64 {
        self.sung.replay_falls
    }

    /// What the sung notes read at `now_s`, for a log or a replay.
    pub fn sung_readings(&self, now_s: f64) -> SungReadings {
        let s = &self.sung;
        SungReadings {
            sung: s.sung_now,
            key: s.key,
            line: s.line,
            ornament: s.ornament,
            notes: s.started + s.moves,
            vibrato_cents: s.vibrato_cents(now_s),
            straight_ms: s.straight_ms(now_s),
            wobble_cents: s.wobble_cents(now_s),
            last_note_ms: s.last_note_ms,
            tempo_bpm: s.tempo_bpm(),
            loud_level_dbfs: s.loud_level(f64::NEG_INFINITY),
            bright_slope: s.bright.slope(),
            key_found: s.finder.found,
        }
    }

    /// What the last tick heard and decided, for a figure's record (`run_tick`). `inputs` are the
    /// ones it was given, and are read here for what the voice alone says; while the keys speak,
    /// what they say is read in its place. It reads and changes nothing, and allocates nothing.
    pub fn decided(&self, inputs: &PolicyInputs) -> Decided {
        let inputs = self.spoken.as_ref().unwrap_or(inputs);
        let (p, now_s) = (&self.policy, inputs.time_s);
        let mode = Mode::of(p.name());
        let own = |x: Option<f32>| Some((f64::from(x.filter(|v| v.is_finite())?) - self.own_dbfs?) as f32);
        let hz = |x: Option<f32>| x.filter(|v| v.is_finite() && *v > 0.0);
        let bits = |keys: &mut dyn Iterator<Item = u8>| keys.fold(0u128, |set, k| set | 1 << k.min(127));
        let pitch = inputs.pitch_midi.filter(|m| m.is_finite() && (p.sung.is_none() || self.sung.sung_now));
        let mut out = Decided {
            tick: self.ticks,
            time_s: now_s,
            mode,
            pitch,
            own_db: own(inputs.level_dbfs),
            formants_hz: [inputs.f1_hz, inputs.f2_hz, inputs.f3_hz].map(hz),
            hiss: self.switch_on("hiss"),
            keys: bits(&mut inputs.keys.iter().copied()),
            notes: std::array::from_fn(|q| bits(&mut self.sounding.iter().filter(|n| usize::from(n.0) == q).map(|n| n.1))),
            by_keys: self.by_keys,
            character: p.character.as_ref().filter(|(q, _)| *q == 0).and(self.character.key),
            ..Decided::default()
        };
        // The foot of the map that opens RIGHT on a consonant.
        let foot = p.rules.iter().find_map(|r| match r.map {
            Map::Linear { from, .. } if r.input == PolicyInput::VoiceConsonantOwnDb && r.outputs.iter().any(|o| o.volume_of == Some(2)) => Some(from.0),
            _ => None,
        });
        out.hiss_hz = hz(inputs.hf_centroid_hz).filter(|_| own(inputs.consonant_dbfs).zip(foot).is_some_and(|(db, foot)| f64::from(db) > foot));
        if let Some(s) = &p.sung {
            out.scale = s.key.filter(|k| k.scale != SingScale::Auto).map(|k| std::array::from_fn(|n| k.third_and_fifth(n as i32).is_some()));
            out.transpose = self.sung.key.map_or(s.transpose, |k| i32::from(s.root(k)) - k) as f32;
        }
        if let (Some(s), Some(key), false) = (&p.sung, self.sung.key, self.by_keys) {
            let root = s.root(key);
            for &(q, semi) in &s.voices {
                let note = root.saturating_add(s.interval(key, semi) as u8).min(127);
                out.chord[q] = self.sounding.contains(&(q as u8, note)).then_some(note);
            }
            if self.sung.keyed && !s.voices.is_empty() {
                // LEFT's own, which ends with its key though the chord goes on under the others.
                out.chord[0] = self.key_lead.note().filter(|k| inputs.keys.contains(k));
            }
            let line = self.sung.line.unwrap_or(key);
            let (low, high) = s.edges(line);
            out.bracket = Some(((low + self.sung.off) as f32, (high + self.sung.off) as f32));
            out.far = pitch.zip(self.sung.far_since).map(|(m, since)| ((now_s - since) / s.wait(line, s.nearest(f64::from(m)))).clamp(0.0, 1.0) as f32);
        }
        match mode {
            Some(Mode::Chirp) => {
                let coarse = |o: &Output| (o.target, o.cc) == (CcTarget::Panel(0), panel::SG_COARSE);
                out.coarse_range = p.rules.iter().find(|r| r.outputs.iter().any(coarse)).map(|r| (r.range.0 as f32, r.range.1 as f32));
                out.energy = out.character.and(self.character.active_energy());
            }
            Some(Mode::Weird) => {
                let drives = |input: PolicyInput| p.rules.iter().filter_map(|r| r.motion.as_ref()?.rate_by.as_ref()).find(|d| d.input == input);
                out.speeds = WEIRD_SPEEDS.map(|input| drives(input)?.share(inputs).map(|x| x as f32));
                for (r, st) in p.rules.iter().zip(&self.states) {
                    // A knob that only moves: its map gives one value.
                    let (Some(m), Map::Linear { to, physical: false, .. }) = (&r.motion, &r.map) else { continue };
                    let half = (r.range.1 - r.range.0) / 2.0 * st.motion.depth(m);
                    for o in r.outputs.iter().filter(|o| o.target == CcTarget::Panel(0) && to.0 == to.1) {
                        if let Some(i) = WEIRD_KNOBS.iter().position(|&cc| cc == o.cc) {
                            let share = |knob: f64| (position(o.codec, knob.clamp(r.range.0, r.range.1)) / 127.0) as f32;
                            out.swing[i] = Some((share(to.0 - half), share(to.0 + half)));
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// Whether switch `id` is on; None when the policy has no such switch.
    pub fn switch_on(&self, id: &str) -> Option<bool> {
        self.policy.switches.iter().position(|s| s.id == id).map(|i| self.switch_states[i].on)
    }

    /// The note events decided since the last call, in order: note-offs before note-ons of a tick.
    pub fn take_notes(&mut self) -> Vec<NoteEvent> {
        std::mem::take(&mut self.notes)
    }

    /// Read head voice and fry against `profile` from here on, not `VOICING_PRIOR`'s studio
    /// singers (`VoiceProfile`), and take up its `habits`: the input trim, the loud level, the
    /// range, the brightness and the breath. Call before the run hears a mic; a profile too short or
    /// not sound leaves the prior.
    pub fn start_from_voice(&mut self, profile: &VoiceProfile) {
        self.voicing = VoicingFit::from_profile(profile);
        let Some(h) = profile.habits.as_ref().filter(|_| profile.is_sound()) else { return };
        self.trim = InputTrim::from_earlier(h.trim_db, &h.input_levels);
        self.sung.recall(h);
        self.sung.shift(self.trim.db());
    }

    /// `old`'s lines with this run's readings added, and this run's habits, which it started from
    /// `old`'s: what the next run on the same mic starts from. None while the lines hold under
    /// `VOICE_PROFILE_MIN_READINGS` and the trim has not heard enough to know the voice.
    pub fn voice_profile(&self, old: Option<&VoiceProfile>) -> Option<VoiceProfile> {
        let mut p = self.voicing.profile(old);
        if p.readings() < VOICE_PROFILE_MIN_READINGS && !self.trim.knows_the_voice() {
            return None;
        }
        let mut s = self.sung.clone();
        s.shift(-self.trim.db());
        p.habits = Some(VoiceHabits {
            trim_db: self.trim.db(),
            input_levels: self.trim.voice_levels().to_vec(),
            note_levels: s.levels,
            notes: s.sung,
            bright: s.bright.keys,
            air: s.breath.air.counts,
            cpp: s.breath.cpp.counts,
        });
        Some(p)
    }

    /// The input trim learned, whole dB: the caller reads the mic this much louder from the next
    /// tick (`LiveVoice::set_trim_db`).
    pub fn trim_db(&self) -> f32 {
        self.trim.db() as f32
    }

    /// Observe immediately after a tick. The room histogram may already have
    /// shifted to the *next* trim. The decision itself used the previous one.
    pub fn voice_reference(&self, now_s: f64, reader_trim_db: f32) -> VoiceReference {
        let shift = self.trim.db() - f64::from(reader_trim_db);
        VoiceReference {
            room_top_dbfs: self.room.top.map(|v| v - shift),
            confirmed_age_ms: self.voice_now.last.map(|last| (now_s - last) * 1000.0),
            reference_dbfs: self.own_dbfs,
        }
    }

    /// Whether the trim has heard enough of this voice to be set by it, in this run or before.
    pub fn knows_the_voice(&self) -> bool {
        self.trim.knows_the_voice()
    }

    /// Notes sounding now, as (panel 0-based, note).
    pub fn sounding(&self) -> &[(u8, u8)] {
        &self.sounding
    }

    /// The note sung_notes has sounding as the voice sings it (`VoiceSungNote`), MIDI.
    pub fn sung_key(&self) -> Option<i32> {
        self.sung.key
    }

    /// Evidence from the last tick. A confirmed held key is not waiting.
    pub fn pending_sung_onset(&self) -> Option<PendingOnset> {
        if self.sung.key.is_some() || !self.sung.sung_now {
            return None;
        }
        let age = self.sung.recent.last()?.0 - self.sung.streak_since?;
        Some(self.sung.onset_check(age, self.policy.sung.as_ref()?.onset_s))
    }

    /// Seconds since the last accepted voice reading and the configured
    /// release, while bridging a gap and on the very tick the key drops.
    /// Call with the time of the last tick.
    pub fn sung_release_gap(&self, now_s: f64) -> Option<(f64, f64)> {
        let (now_s, released) = self.sung.grid_time.unwrap_or((now_s, self.sung.off_at == Some(now_s)));
        if self.sung.sung_now || (self.sung.key.is_none() && !released) {
            return None;
        }
        // A later point in the same batch can start a new streak after
        // the key dropped. The ending belongs to the previous streak.
        let age = if released {
            self.sung.off_at? - self.sung.ended?
        } else {
            now_s - self.sung.last_sung?
        };
        Some((age, self.policy.sung.as_ref()?.release_s))
    }

    /// The key an auto key has found, and the note count it was first found at. None while the
    /// policy plays in no auto key, or before it has found one.
    pub fn found_key(&self) -> Option<(SingKey, u32)> {
        let auto = self.policy.sung.as_ref().is_some_and(|s| s.auto);
        auto.then_some(()).and(self.sung.finder.found.zip(self.sung.finder.locked_at))
    }

    /// Under a Sing meter, the beat of the bar the note sounding started on, 1 the downbeat; None
    /// with no meter, before a note, or for a note that started between beats.
    pub fn sung_beat(&self) -> Option<u8> {
        self.policy.sung.as_ref().and_then(|s| s.meter).and(self.sung.beat)
    }

    /// Under an auto key, play in the key found so far.
    fn follow_key(&mut self) {
        let found = self.sung.finder.found;
        if let Some(s) = self.policy.sung.as_mut().filter(|s| s.auto) {
            s.key = found;
        }
    }

    /// The key each panel's cutoff in Hz is read on: the lowest key sounding there. A panel
    /// sounds the notes this run holds on it (held, switched, mirrored, sung) as the last tick
    /// left them, so a note a tick starts is read from the next tick on; LEFT also sounds the keys
    /// held on the synth's keyboard (`keyboard`). A panel with no note of its own reads the
    /// keyboard's lowest key, which every panel plays in single-channel mode and which nothing
    /// sounds to hear on CENTER or RIGHT in multi-channel mode; with no key at all, A3
    /// (`curves::CUTOFF_KEY`). One knob serves every key a panel sounds, so a chord's cutoff is
    /// right in Hz on its lowest key and tracks up from there.
    pub fn keys_sounding(&self, keyboard: &[u8]) -> [u8; 3] {
        self.keys_heard(keyboard).map(|key| key.unwrap_or(curves::CUTOFF_KEY))
    }

    /// [`Self::keys_sounding`], and none for a panel that sounds no key.
    fn keys_heard(&self, keyboard: &[u8]) -> [Option<u8>; 3] {
        let played = keyboard.iter().copied().min();
        std::array::from_fn(|p| {
            let own = self.sounding.iter().filter(|&&(q, _)| usize::from(q) == p).map(|&(_, k)| k).min();
            match (own, played) {
                (Some(o), Some(k)) if p == 0 => Some(o.min(k)),
                (Some(o), _) => Some(o),
                (None, k) => k,
            }
        })
    }

    /// The pitches the panels sound now, MIDI, unrounded: each note this run holds on its panel,
    /// and each key of `keyboard` on LEFT and on any panel the run holds no note on, which sounds it
    /// in single-channel mode. SCALE, COARSE, FINE and the key's TEMPERAMENT pot are read from
    /// `live`. The notes a policy holds itself (`held_notes`, a switch's) are left out: they sound a
    /// hiss, and stand on every pitch class at once. With them, what those panels' volume knobs make
    /// together, dB.
    fn pitches(&self, keyboard: &[u8], live: &HardwarePatch) -> (Vec<f64>, f64) {
        let panels = crate::run_tick::Held::read(|t, cc| live.get(t, cc), [None; 3]).panels;
        let sounds = |p: usize, key: u8| {
            let pot = crate::codec::cc_to_bipolar(live.get(CcTarget::Panel(p as u8), panel::TEMPERAMENT[usize::from(key % 12)]), 100.0);
            f64::from(panels[p].pitch(key) + pot / 100.0)
        };
        let holds = self.policy.held.iter().chain(self.policy.switches.iter().filter_map(|s| s.notes.as_ref()));
        let hiss = |p: u8, key: u8| holds.clone().any(|(q, keys, _)| *q == usize::from(p) && keys.contains(&key));
        let own = self.sounding.iter().filter(|n| !hiss(n.0, n.1)).map(|&(p, k)| (usize::from(p), k));
        let played = (0..3).filter(|&p| p == 0 || !self.sounding.iter().any(|n| usize::from(n.0) == p));
        let notes: Vec<(usize, u8)> = own.chain(played.flat_map(|p| keyboard.iter().map(move |&k| (p, k)))).collect();
        let power = (0..3).filter(|p| notes.iter().any(|n| n.0 == *p)).map(|p| {
            let knob = f64::from(crate::codec::cc_to_unit(self.sound_at.map_or(panels[p].volume, |v| v[p])));
            10f64.powf(curves::CH_VOLUME.forward(knob).value.max(curves::SILENCE_DB) / 10.0)
        });
        let made_db = 10.0 * power.sum::<f64>().max(10f64.powf(curves::SILENCE_DB / 10.0)).log10();
        (notes.into_iter().map(|(p, k)| sounds(p, k)).collect(), made_db)
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The last decision of this run. A replacement has no reading until its first tick.
    pub fn live_spread(&self) -> Option<LiveSpread> {
        self.live_spread
    }

    /// Where the phrase stands, for a policy that has one.
    pub fn live_phrase(&self) -> Option<LivePhrase> {
        self.policy.phrase.as_ref().map(|p| self.phrase.live(p))
    }

    /// When the plan had the step of the tick at `now_s` ([`PhraseRun::due_s`]).
    pub fn phrase_due_s(&self, now_s: f64) -> f64 {
        self.phrase.due_s(now_s)
    }

    /// For a phrase that does not stand ready yet: whether something of its patch, or of what it wrote since,
    /// still `waits` to leave for the synth. True back while it does not stand ready.
    pub fn phrase_waits(&mut self, waits: bool) -> bool {
        self.phrase.patch_waits(waits);
        self.policy.phrase.is_some() && !self.phrase.stands_ready()
    }

    /// Move the phrase's controls from the next tick on, or have it say itself.
    pub fn move_phrase(&mut self, by: &PhraseMove) {
        self.phrase.moved(by);
    }

    /// Tune the phrase to the synth it plays on, whichever one the run comes to have.
    pub fn tune_phrase_to(&mut self, tuning: crate::phrase::PhraseTuning) {
        self.phrase.tune_to(tuning);
    }

    /// The knobs turned on the synth on what the phrase carries ([`Policy::turnable`]), for the next tick.
    pub fn knobs(&mut self, turned: Vec<crate::run_mixer::KnobTurn>) {
        self.phrase.knobs(turned);
    }

    /// Where the gesture stands, for a policy that has one.
    pub fn live_gesture(&self) -> Option<LiveGesture> {
        self.policy.gesture.as_ref().map(|g| self.gesture.live(g))
    }

    /// Move the gesture's controls from the next tick on.
    pub fn move_gesture(&mut self, by: &GestureMove) {
        self.gesture.turned(by);
    }

    /// Shut every panel of a phrase from the next tick on, keys held or not, and say whether there
    /// is one. The run then waits for the keys before it ends.
    pub fn hush_phrase(&mut self) -> bool {
        self.phrase.hush();
        self.policy.phrase.is_some()
    }

    /// Whether a key let go on a phrase still sounds LEFT by its own envelope, though its volume is shut.
    pub fn left_rings(&self, now_s: f64) -> bool {
        self.phrase.left_rings(now_s)
    }

    /// Read after the tick, before the next policy swap. The job supplies the
    /// same sorted, deduplicated keys to the runner and the input report.
    pub fn live_character(&self) -> Option<LiveCharacter<'_>> {
        let config = self.policy.spec.character.as_ref()?;
        let loaded = self.policy.performed_character()?;
        let input = config.energy_input.as_ref().filter(|_| self.character.input_read);
        let steering = match input {
            Some(e) if e.input == PolicyInput::KeysHeld && e.from == CharacterEnergy::CHORD_SIZE.from => CharacterSteering::ChordSize,
            Some(_) => CharacterSteering::Input,
            None if config.steer == CharacterSteer::Keys => CharacterSteering::Speed,
            None if self.character.energy.is_some() => CharacterSteering::Held,
            None => CharacterSteering::None,
        };
        Some(LiveCharacter {
            name: &loaded.character.name,
            panel: config.panel,
            playing: self.character.performer.is_some(),
            hold_phrase: config.hold_phrase,
            key: self.character.key,
            held_keys: self.keys_before.len(),
            steering,
            energy_input: input.map(|e| e.input),
            phrases: self.character.phrases,
            syllables: self.character.performer.as_ref().map(|p| p.syllables),
            push: (self.policy.pushed == Some(Pushed::Chirp)).then(|| self.push.at()),
            energy: self.character.active_energy(),
        })
    }

    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Most recent voiced decision, including while held across a gap.
    pub fn last_vowel_position(&self) -> Option<u8> {
        self.vowel.last.map(|(p, _)| p)
    }

    /// The tick just made, as Match's figure shows it: `live` and `keyboard` are what that tick was
    /// given and `writes` what it returned. None for a policy with no `voice_match` rule.
    pub fn match_look(&self, keyboard: &[u8], live: &HardwarePatch, writes: &[Write]) -> Option<MatchLook> {
        if !self.policy.rules.iter().any(|r| r.input == PolicyInput::VoiceMatch) {
            return None;
        }
        let keys = self.keys_sounding(keyboard);
        let set = |target, cc| {
            let new = writes.iter().rev().find(|w| (w.target, w.cc) == (target, cc));
            f64::from(crate::codec::cc_to_unit(new.map_or_else(|| live.get(target, cc), |w| w.value)))
        };
        let panels = std::array::from_fn(|p| {
            let knob = |cc| set(CcTarget::Panel(p as u8), cc);
            let volume_db = curves::CH_VOLUME.forward(set(CcTarget::Mixer, mixer::CH_VOLUME[p])).value;
            PanelSet {
                reso: [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(knob),
                cutoff: knob(panel::DLPF_CUTOFF),
                volume_db: Some(volume_db).filter(|db| *db > curves::SILENCE_DB && set(CcTarget::Mixer, mixer::CH_ON[p]) >= 0.5),
                key: keys[p],
                // The synth's own keyboard plays LEFT, and the others too on a synth with one channel,
                // where there is no mirror (`Policy::on_single_channel`).
                held: (!keyboard.is_empty() && (p == 0 || self.policy.mirror.is_none())) || self.sounding.iter().any(|&(q, _)| usize::from(q) == p),
            }
        });
        Some(MatchLook { tick: self.ticks, heard: self.matched.heard(), sent: MatchSent::of(&panels) })
    }

    /// Swap in `policy` at a tick boundary. A rule with the same id and input keeps its smoothed
    /// value, and each of its outputs that writes the same CC keeps its last value, time and
    /// counts, so the swap moves nothing by itself.
    pub fn replace(&mut self, policy: Policy) {
        if policy.pushed != self.policy.pushed { self.robot_chord = ChordHeadroom::default(); }
        if policy.witness != self.policy.witness { self.witness = witness::Witness::default(); }
        self.spread = None;
        self.live_spread = None;
        let states: Vec<RuleState> = policy
            .rules
            .iter()
            .map(|r| {
                let old = self.policy.rules.iter().position(|o| o.id == r.id && o.input == r.input);
                let outs = r
                    .outputs
                    .iter()
                    .map(|o| {
                        old.and_then(|i| {
                            let j = self.policy.rules[i].outputs.iter().position(|p| p.target == o.target && p.cc == o.cc)?;
                            let mut out = self.states[i].outs[j];
                            out.release_pending &= self.policy.rules[i].duck.map(|d| d.input) == r.duck.map(|d| d.input);
                            Some(out)
                        })
                        .unwrap_or_default()
                    })
                    .collect();
                match old {
                    Some(i) => {
                        let same_duck = self.policy.rules[i].duck.map(|d| d.input) == r.duck.map(|d| d.input);
                        let (duck_gain, duck_t) = if same_duck { (self.states[i].duck_gain, self.states[i].duck_t) } else { (None, None) };
                        let was = &self.states[i];
                        let formants = if matches!(r.map, Map::Follow { median: true, .. }) { was.formants } else { None };
                        RuleState {
                            formants, smoothed: was.smoothed, last_t: was.last_t, outs, duck_gain, duck_t,
                            released: false, motion: was.motion.clone(), struck: was.struck, pushed: was.pushed,
                        }
                    }
                    None => RuleState { outs, ..Default::default() },
                }
            })
            .collect();
        // Another setup lies over the sound from here. What was kept to be put back later would go out
        // over it, so that is what the setup has there, but for a control a rule goes on writing. The
        // run's end puts back what stood before the run. With the setup there already the values kept
        // are its own.
        let another_setup = policy.spec.setup != self.policy.spec.setup;
        if another_setup {
            let says = policy.setup_says();
            self.gesture.under.laid_over(&says);
            let outputs = || policy.rules.iter().zip(&states).flat_map(|(r, st)| r.outputs.iter().zip(&st.outs));
            let goes_on = |target, cc| outputs().any(|(o, os)| (o.target, o.cc) == (target, cc) && os.sent.is_some());
            let says = |target, cc| says(target, cc).filter(|_| !goes_on(target, cc));
            self.push.laid_over(says);
            for (target, cc, was) in self.switch_states.iter_mut().flat_map(|st| &mut st.saved) {
                *was = says(*target, *cc).unwrap_or(*was);
            }
            if let Some((panel, _)) = &self.policy.character {
                self.character.laid_over(*panel, says);
            }
        }
        // A switch with the same id, input and patch keeps its state; one dropped (or changed)
        // while on puts back what it set at the next tick, and its notes stop there too.
        let mut kept = vec![false; self.switch_states.len()];
        let switch_states = policy
            .switches
            .iter()
            .map(|s| {
                // A quiet hold belongs to the old panel and keys only. Carrying it to
                // new notes would strike them during the pause.
                let old = self.policy.switches.iter().position(|o| {
                    o.id == s.id && o.input == s.input && o.ccs == s.ccs
                        && ((o.quiet_s == 0.0 && s.quiet_s == 0.0) || o.notes == s.notes)
                });
                match old {
                    Some(i) => {
                        kept[i] = true;
                        let mut state = self.switch_states[i].clone();
                        let previous = &self.policy.switches[i];
                        if (previous.quiet_s > 0.0 || s.quiet_s > 0.0) && previous != s {
                            state.quiet_since = None;
                            // An ordinary release tail has already let go of its notes.
                            // Changing the switch must not strike them again in silence.
                            if state.falling.take().is_some() {
                                state.on = false;
                                state.changed_at = None;
                            }
                        }
                        state
                    }
                    None => SwitchState::default(),
                }
            })
            .collect();
        // A control a sentence moves itself is left to it. It comes with a whole patch, so a push and a
        // gesture have nothing to put back under it.
        for (st, _) in self.switch_states.iter_mut().zip(&kept).filter(|(st, k)| st.on && !**k) {
            let back = st.saved.drain(..).filter(|&(target, cc, _)| !policy.phrase_writes(target, cc));
            self.pending.extend(back.map(|(target, cc, value)| Write { target, cc, value }));
        }
        if another_setup && policy.phrase.is_some() {
            self.push = Layer::default();
            self.gesture.forget();
        }
        // The sung key carries over when both policies sing, so a sensitivity move does not
        // restart a note; a policy that does not sing releases it at the next tick.
        if policy.sung.is_none() {
            self.sung = SungState::default();
        }
        // The mouth goes on under the same keys, or shuts with the policy that had it.
        if policy.spec.key_voice.is_none() {
            (self.key_lead, self.spoken, self.sung.keyed) = (KeyLead::default(), None, false);
        }
        // Another character on the same panel takes over at the next tick with a new phrase, the
        // key still held: the panel's fields from before the first key stay the ones put back.
        // The same character, read again from its file, goes on where it was. A recital of
        // another character begins at its first phrase, whether or not a key is held now.
        if self.policy.character.as_ref().map(|(_, c)| c) != policy.character.as_ref().map(|(_, c)| c) {
            self.character.place = 0;
            self.character.recast = self.character.performer.is_some();
        }
        // The same sentence goes on where it was, and a spec that asks for other settings moves them.
        // Another one lays its own patch, so it stands ready as a new run does.
        if self.policy.phrase != policy.phrase {
            self.phrase.recast(policy.phrase_set());
        } else {
            if self.policy.phrase_set() != policy.phrase_set() {
                self.phrase.set_anew(&self.policy.phrase_set(), &policy.phrase_set());
            }
            // The swap may have laid the patch over what the sentence had written.
            self.phrase.look_again();
        }
        // The same gesture goes on where it was, at the settings asked for and with the parts asked for.
        // Another starts from its top.
        let same = self.policy.gesture.as_ref().zip(policy.gesture.as_ref()).is_some_and(|(was, is)| was.goes_on_as(is));
        if self.policy.gesture != policy.gesture && !same {
            self.gesture.recast(policy.gesture_set());
        } else if self.policy.gesture_set() != policy.gesture_set() {
            self.gesture.turned(&policy.gesture_set());
        }
        self.policy = policy;
        self.states = states;
        self.switch_states = switch_states;
        self.follow_key();
    }

    /// Evaluate the switches: turn each on or off past its thresholds once its hold is over, and
    /// return the CCs that changes send and which switches changed.
    fn tick_switches(&mut self, now_s: f64, inputs: &PolicyInputs, live: &HardwarePatch) -> (Vec<Write>, Vec<usize>) {
        let (mut writes, mut turned) = (Vec::new(), Vec::new());
        for (i, (sw, st)) in self.policy.switches.iter().zip(self.switch_states.iter_mut()).enumerate() {
            if inputs.voice_input_lost && sw.quiet_s > 0. && sw.input.needs_voice() {
                // A notes-only switch has no patch to restore. Relinquish its
                // notes through tick_notes and let the new mic start a new clock.
                let was_on = st.on;
                if was_on { turned.push(i); }
                *st = SwitchState { flips: st.flips + u64::from(st.on), ..Default::default() };
                if was_on || inputs.voice_window_end_s.is_none() { continue; }
            }
            let Some(x) = sw.input.read(inputs, None) else {
                st.quiet_since = None;
                continue;
            };
            // A gap of one and a half ticks rounds to a missed reading. Allow ordinary
            // wake jitter, or slightly uneven ticks could keep the notes down indefinitely.
            if st.quiet_since.is_some() && st.last_t.is_some_and(|t| now_s - t >= 1.5 / TICK_HZ - 1e-9) {
                st.quiet_since = None;
            }
            let g = if sw.input.log_scale() { x.log2() } else { x };
            let smoothed = smooth(st.smoothed, st.last_t, sw.tau_s, now_s, g);
            st.smoothed = Some(smoothed);
            st.last_t = Some(now_s);
            let v = if sw.input.log_scale() { smoothed.exp2() } else { smoothed };
            // Count only consecutive quiet readings. A release tail would drop the notes
            // immediately, and a hold after switching off would block the next attack.
            if sw.quiet_s > 0.0 {
                let mut sample = now_s;
                if sw.input.needs_voice() {
                    let Some(end) = st.fresh_window(now_s, inputs.voice_window_end_s) else { continue };
                    sample = end;
                }
                if st.on {
                    if v > sw.off_at {
                        st.quiet_since = None;
                        continue;
                    }
                    let (began, first) = *st.quiet_since.get_or_insert((now_s, sample));
                    if (now_s - began).min(sample - first) < sw.quiet_s - 1e-9 {
                        continue;
                    }
                }
            }
            if st.changed_at.is_some_and(|t| now_s - t < sw.hold_s - RATE_SLACK_S) {
                continue;
            }
            if !st.on && v >= sw.on_at {
                st.saved = sw.ccs.iter().map(|&(t, cc, _)| (t, cc, live.get(t, cc))).collect();
                writes.extend(sw.ccs.iter().filter(|&&(t, cc, v)| live.get(t, cc) != v).map(|&(target, cc, value)| Write { target, cc, value }));
            } else if st.on {
                if v >= sw.on_at {
                    st.falling = None;
                } else if st.falling.is_none() && v <= sw.off_at {
                    st.falling = Some(now_s);
                }
                if st.falling.is_none_or(|t| now_s - t < sw.release_s - RATE_SLACK_S) {
                    continue;
                }
                st.falling = None;
                writes.extend(st.saved.drain(..).filter(|&(t, cc, v)| live.get(t, cc) != v).map(|(target, cc, value)| Write { target, cc, value }));
            } else {
                continue;
            }
            st.on = !st.on;
            st.quiet_since = None;
            st.changed_at = Some(now_s);
            st.flips += 1;
            turned.push(i);
        }
        (writes, turned)
    }

    /// Decide this tick's notes at `now_s`: the held notes once `HELD_NOTES_AFTER_S` has passed,
    /// each switch that is on holds its notes until its value falls, and the keys held are mirrored
    /// onto each mirror panel, and the sung chord plays on each of its panels, that no switch that
    /// is on plays notes on, at most `MAX_NOTES`.
    ///
    /// The switch a character performs by (`performs`) holds its notes until it turns off, its
    /// release included: the character performs through the release (`evaluate`'s stand-in), and
    /// that note is what sounds it, so the two last the same ticks. A pause shorter than the
    /// release then sends no note at all.
    ///
    /// That switch rests while `keys` are held, and on the tick the last one is let go
    /// (`keys_were_held`: keys were held at the last tick): it holds no note and claims no panel
    /// then, so the keys alone sound the character, and the keys a replay plays and the mirror go
    /// on as with no switch. The tick of rest after the last key is the order between the two
    /// actors on one note: a note the key shared is released before the switch starts it again.
    fn tick_notes(&mut self, now_s: f64, keys: &[u8], keys_were_held: bool, repeats: &[u8]) {
        let mut want: Vec<(u8, u8, u8)> = Vec::new();
        let mut push = |p: usize, k: u8, v: u8| {
            if !want.iter().any(|&(q, n, _)| (usize::from(q), n) == (p, k)) {
                want.push((p as u8, k, v));
            }
        };
        if let Some((p, held, v)) = &self.policy.held
            && now_s >= HELD_NOTES_AFTER_S - RATE_SLACK_S
        {
            for &k in held {
                push(*p, k, *v);
            }
        }
        let performs = self.policy.character_switch.map(|(s, _)| s);
        let resting = performs.filter(|_| !keys.is_empty() || keys_were_held);
        let on_panels: Vec<usize> = self
            .policy
            .switches
            .iter()
            .zip(&self.switch_states)
            .enumerate()
            .filter(|(i, (_, st))| st.on && resting != Some(*i))
            .filter_map(|(i, (sw, st))| sw.notes.as_ref().map(|n| (n, st.falling.is_some() && performs != Some(i))))
            .map(|((p, keys, v), falling)| {
                for &k in keys.iter().filter(|_| !falling) {
                    push(*p, k, *v);
                }
                *p
            })
            .collect();
        // Before the played and mirrored keys: the cap below cuts from the end, and a policy is
        // compiled to have room for its held, switched and sung notes, not for every key held.
        if let (false, Some(s), Some(key)) = (self.by_keys, &self.policy.sung, self.sung.key)
            && now_s >= HELD_NOTES_AFTER_S - RATE_SLACK_S
        {
            let root = s.root(key);
            // Sung by a key, LEFT has that key sounding already, bent onto the chord.
            let taken = |p: &usize| on_panels.contains(p) || (self.sung.keyed && *p == 0);
            for &(p, semi) in s.voices.iter().filter(|(p, _)| !taken(p)) {
                let note = root.saturating_add(s.interval(key, semi) as u8).min(127);
                if !self.sung.grid_hold_only || self.sounding.contains(&(p as u8, note)) {
                    push(p, note, s.velocity);
                }
            }
        }
        // A key held on the synth's own keyboard sounds LEFT itself and shares the MIDI note of
        // anything the run plays there: a note-off for the run's would stop the key too, and the key
        // could not be heard again until it was pressed again. So the run starts no note on such a
        // key, and one it had sounding already it lets go of with the key.
        let keyboard: Vec<u8> = keys.iter().copied().filter(|k| on_keyboard(k) && !self.played_keys.contains(k)).collect();
        want.retain(|&(p, k, _)| p != 0 || !keyboard.contains(&k));
        for &k in keyboard.iter().filter(|&&k| self.sounding.contains(&(0, k))) {
            want.push((0, k, KEYBOARD_VELOCITY));
        }
        let mut push = |p: usize, k: u8, v: u8| {
            if !want.iter().any(|&(q, n, _)| (usize::from(q), n) == (p, k)) {
                want.push((p as u8, k, v));
            }
        };
        if !on_panels.contains(&0) {
            // Those of a sentence wait for its patch. One that went down before it came in stays down.
            let ready = self.policy.phrase.is_none() || self.phrase.stands_ready();
            for &k in self.played_keys.iter().filter(|&&k| ready || self.sounding.contains(&(0, k))) {
                push(0, k, KEYBOARD_VELOCITY);
            }
        }
        if let Some((panels, v)) = &self.policy.mirror {
            let mut held: Vec<u8> = keys.iter().copied().filter(on_keyboard).collect();
            held.sort_unstable();
            for &p in panels.iter().filter(|p| !on_panels.contains(p)) {
                for &k in &held {
                    push(p, k, *v);
                }
            }
        }
        if self.policy.witness && !self.policy.single && let Some(root) = self.witness.root {
            // Hold both keys throughout the fade. Their volumes move, so crossing
            // back through the midpoint never retriggers the envelopes.
            push(1, root + 3, KEYBOARD_VELOCITY);
            push(2, root + 4, KEYBOARD_VELOCITY);
        }
        if let Some(phrase) = &self.policy.phrase {
            // The cap below cuts from the end, so the consonants go first and CENTER's oldest keys last.
            for k in self.phrase.noise_keys(phrase) {
                push(2, k, KEYBOARD_VELOCITY);
            }
            if let Some(k) = self.phrase.own_key() {
                push(0, k, KEYBOARD_VELOCITY);
            }
            for k in self.phrase.center_keys(phrase).rev() {
                push(1, k, KEYBOARD_VELOCITY);
            }
        }
        if let Some(gesture) = self.policy.gesture.as_ref().filter(|_| !self.policy.single) {
            for &k in keys.iter().filter(|k| on_keyboard(k)) {
                for p in gesture.played().filter(|p| !on_panels.contains(p)) {
                    push(p, k, KEYBOARD_VELOCITY);
                }
            }
        }
        self.pushed_notes(now_s, keys, &on_panels, &keyboard, &mut want);
        self.notes_capped = self.notes_capped.max(want.len().saturating_sub(MAX_NOTES));
        want.truncate(MAX_NOTES);
        let wanted = |&(p, n): &(u8, u8)| want.iter().any(|&(q, m, _)| (q, m) == (p, n));
        let offs: Vec<NoteEvent> = self.sounding.iter().filter(|x| !wanted(x)).map(|&(panel, note)| NoteEvent { panel, note, velocity: 0 }).collect();
        self.sounding.retain(wanted);
        let mut ons = Vec::new();
        // An onset of the gesture strikes the held keys again on the panels it plays.
        let struck = |panel: u8, note: u8| {
            let plays = |g: &gesture::Gesture| g.played().any(|p| p == usize::from(panel));
            keys.contains(&note) && (self.gesture.strikes_now() || repeats.contains(&note)) && self.policy.gesture.as_ref().is_some_and(plays)
        };
        for (panel, note, velocity) in want {
            if self.sounding.contains(&(panel, note)) {
                // This already-sounding mirror survived the cap. Keep its
                // claim and send one ordered pair together. The sung legato
                // order below would turn the new attack off immediately.
                // A phrase can have CENTER an interval over the key struck.
                let center = |k: u8| self.policy.phrase.as_ref().map_or(Some(k), |p| self.phrase.center_key(p, k));
                if (panel == 1 && repeats.iter().any(|&k| center(k) == Some(note))) || struck(panel, note) {
                    self.notes.push(NoteEvent { panel, note, velocity: 0 });
                    self.notes.push(NoteEvent { panel, note, velocity });
                    self.notes_started += 1;
                }
            } else {
                self.sounding.push((panel, note));
                ons.push(NoteEvent { panel, note, velocity });
                self.notes_started += 1;
            }
        }
        // A policy that sings sends a tick's note-ons first, so a moved chord's new notes start
        // before the old ones release (legato); any other sends its note-offs first.
        if self.policy.sung_chord().is_some() {
            self.notes.extend(ons.into_iter().chain(offs));
        } else {
            self.notes.extend(offs.into_iter().chain(ons));
        }
    }

    /// Add what a push on Vocoder, Match or Sing asks for to the notes `want`ed, after all of them,
    /// so the cap cuts these first. None on a panel a switch plays (`on_panels`), off the keyboard, or on
    /// LEFT at a key held on the synth's own `keyboard`, which sounds it already.
    fn pushed_notes(&self, now_s: f64, keys: &[u8], on_panels: &[usize], keyboard: &[u8], want: &mut Vec<(u8, u8, u8)>) {
        let (Some((mode, _)), Some(s)) = (self.push.on(), &self.policy.sung) else { return };
        let root = self.sung.key.filter(|_| !self.by_keys && now_s >= HELD_NOTES_AFTER_S - RATE_SLACK_S).map(|k| s.root(k));
        let more: Vec<(usize, i32)> = match (mode, self.sung.key) {
            (Pushed::Vocoder | Pushed::Match, _) => {
                let mut held: Vec<u8> = keys.iter().copied().filter(on_keyboard).collect();
                held.sort_unstable();
                if held.is_empty() {
                    held.extend(root);
                }
                let taken = |p: usize, n: i32| {
                    let key = u8::try_from(n).ok().filter(on_keyboard);
                    key.is_none_or(|k| want.iter().any(|w| (usize::from(w.0), w.1) == (p, k)) || (p == 0 && keyboard.contains(&k)))
                };
                self.push.more_notes(&held, self.policy.single, taken)
            }
            (Pushed::Sing, Some(key)) if !self.policy.single => {
                // Sung by a key, LEFT sounds that key itself, and FINE brings it to the chord.
                let own = |p: usize, note: i32| if self.sung.keyed && p == 0 { self.key_lead.note().map(i32::from) } else { Some(note) };
                let note = |root: u8, semi: u8| i32::from(root) + s.interval(key, semi);
                root.iter()
                    .flat_map(|&root| s.voices.iter().filter_map(move |&(p, semi)| Some((p, own(p, note(root, semi))? + self.push.sing_octave(p)?))))
                    .collect()
            }
            _ => return,
        };
        for (p, n) in more {
            // For Sing an octave under the keyboard's lowest key is the octave over the note instead.
            let n = if n < i32::from(NOTE_MIN) { n + 24 } else { n };
            let Some(k) = u8::try_from(n).ok().filter(on_keyboard) else { continue };
            let sounds = want.iter().any(|w| (usize::from(w.0), w.1) == (p, k)) || (p == 0 && keyboard.contains(&k));
            if !on_panels.contains(&p) && !sounds {
                want.push((p as u8, k, s.velocity));
            }
        }
    }

    /// One evaluation at `now_s` seconds: the switches, then every rule once, then the notes.
    /// At most `most_ccs_per_tick` writes. `live` is the patch as it stands, for the speaker saver
    /// and for what a switch puts back. The notes decided are taken with `take_notes`.
    pub fn tick(&mut self, now_s: f64, inputs: &PolicyInputs, live: &HardwarePatch) -> Vec<Write> {
        self.tick_with_pitch(now_s, inputs, live, None)
    }

    fn tick_with_pitch(&mut self, now_s: f64, inputs: &PolicyInputs, live: &HardwarePatch, pitch: Option<PitchBatch<'_>>) -> Vec<Write> {
        self.gesture.under.look(live);
        let writes = self.evaluate(now_s, inputs, live, pitch);
        self.gesture.under.note(live, &writes);
        // Last, so that this tick's levels are read against what was learned with the same trim on
        // them; the next tick's are read with the new one.
        if let Some(level) = inputs.level_dbfs {
            let pitched = inputs.pitch_midi.is_some() || inputs.under_gate_midi.is_some();
            let heard = Heard { level_dbfs: f64::from(level), pitched, synth: inputs.synth_in_mic };
            if let Some(by) = self.trim.hear(now_s, heard, f64::from(self.policy.voice_gate_dbfs)) {
                self.room.shift(by);
                self.sung.shift(by);
                shift_bins(&mut self.voicing.levels, by as i64);
            }
        }
        writes
    }

    fn evaluate(&mut self, now_s: f64, inputs: &PolicyInputs, live: &HardwarePatch, pitch: Option<PitchBatch<'_>>) -> Vec<Write> {
        self.ticks += 1;
        // What a swap took from the gesture goes back before the new policy looks at the sound, and
        // whatever that writes goes over it.
        let back = self.gesture.give_back(self.policy.gesture.as_ref(), live, self.by_hand);
        let given_back = (!back.is_empty()).then(|| {
            let mut own = live.clone();
            back.iter().for_each(|w| own.set(w.target, w.cc, w.value));
            own
        });
        let live = given_back.as_ref().unwrap_or(live);
        if self.policy.witness { self.witness.step(inputs, live); }
        // Read before the switches, so a switch can read them.
        let (voice_head, voice_fry) = self.voicing.hear(now_s, inputs, self.policy.voice_gate_dbfs);
        self.voice_now.hear(now_s, inputs);
        // Keep brief gaps in a confirmed voice out of the room's noise estimate.
        if !self.voice_now.bridges_gap(now_s) {
            self.room.hear(inputs);
        }
        let voice = self.voice_now.within(now_s, VOICE_STAYS_S);
        // With no mic a policy the keys suffice for reads silence, so its panels shut between keys. A
        // policy the voice alone moves holds where the voice left it, and so does any for the odd
        // tick whose reading is missing. A character performs from the keys when it has read nothing
        // yet; once it has, a mic that stops must not leave it talking on.
        let missing_read = inputs.level_dbfs.is_none();
        if !missing_read {
            self.heard_at = Some(now_s);
        }
        let stale = self.heard_at.map_or(self.policy.character.is_none(), |t| now_s - t >= VOICE_STAYS_S - RATE_SLACK_S);
        let deaf = self.policy.keys_suffice() && stale;
        let nothing = Some(SILENT_DBFS as f32);
        let level = if deaf { nothing } else { inputs.level_dbfs };
        let voice_own_dbfs = self.policy.sung.as_ref().zip(level.filter(|l| l.is_finite())).map(|(s, level)| {
            self.room.own_dbfs(self.sung.own_loud_level(s.on_level), f64::from(level), f64::from(self.policy.voice_gate_dbfs), voice)
        });
        // Before the switches too: a switch, a duck and a motion's drive read the gesture as a rule does.
        // A released-and-restruck key looks held in both snapshots. Never
        // reconstruct a completed tap, or an attack for a screen-owned key.
        let repeats = if !inputs.physical_repeats.is_empty() && self.policy.follows_physical_repeats() {
            inputs.physical_repeats.iter().copied().filter(|k| {
                on_keyboard(k) && inputs.keys.contains(k) && self.keys_before.contains(k) && !self.played_keys.contains(k)
            }).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if !repeats.is_empty() {
            self.key_presses.down.retain(|(k, _)| !repeats.contains(k));
        }
        self.key_gesture = self.key_presses.step(now_s, &inputs.keys);
        let key_gesture = self.key_gesture;
        let mut mic = PolicyInputs { voice_head, voice_fry, voice_own_dbfs, key_gesture, ..inputs.clone() };
        if deaf {
            (mic.level_dbfs, mic.consonant_dbfs, mic.unvoiced) = (nothing, nothing, Some(0.0));
            mic.hf_balance_db = None;
            mic.band_dbfs = vec![SILENT_DBFS as f32; self.policy.bands.len()];
        }
        // The keys in the voice's place: from here on every rule reads what they say.
        let (pitches, made_db) = if self.policy.spec.key_voice.is_some() { self.pitches(&inputs.keys, live) } else { Default::default() };
        let known = self.knows_the_voice();
        let mut lead = self.policy.spec.key_voice.as_ref().zip(self.policy.sung.as_ref()).and_then(|(voice, s)| {
            let loud = self.sung.loud_level(s.on_level + SUNG_LOUD_OVER_GATE_DB);
            let around = Around { pitches: &pitches, made_db, loud, known, against: voice_own_dbfs };
            let lead = self.key_lead.step(now_s, inputs, voice, self.policy.spec.sloppy, &around)?;
            Some((lead, loud, lead.inputs(&mic, loud, &self.policy.bands, s.transpose)))
        });
        let heard = lead.as_mut().map_or(&mut mic, |l| &mut l.2);
        if deaf || !heard.pitch_midi.is_some_and(f32::is_finite) {
            heard.vowel_balance_db = None;
        }
        heard.vowel_position = self.vowel.hear(now_s, heard.vowel_balance_db);
        let inputs = lead.as_ref().map_or(&mic, |l| &l.2);
        self.own_dbfs = inputs.voice_own_dbfs;
        let keys_lead = lead.as_ref().filter(|l| l.0.leads);
        let mut writes = back;
        writes.append(&mut self.pending);
        // From here the mode reads the patch as it stands without the push: a switch that saves a
        // field for later must not save what the push made of it. The speaker saver reads `live`.
        let (back, without) = self.push.follow(now_s, inputs.push, self.policy.pushed, live);
        writes.extend(back);
        let own = without.as_ref().unwrap_or(live);
        let push = self.push.on();
        let (switched, turned) = self.tick_switches(now_s, inputs, own);
        writes.extend(switched);
        let keys = self.keys_sounding(&inputs.keys);
        let priority = self.keys_come_first(now_s, &inputs.keys);
        let vocoder = self.policy.spec.vocoder;
        if vocoder && priority {
            self.priority_window = inputs.voice_window_end_s.filter(|end| end.is_finite()).or(self.priority_window);
        }
        let waiting_for_input = vocoder && !priority && self.priority_window.is_some_and(|last| {
            inputs.voice_window_end_s.is_none_or(|end| !end.is_finite() || end <= last)
        });
        let by_keys = priority || waiting_for_input;
        if !vocoder || !by_keys { self.priority_window = None; }
        // Before the rules, so a bend is read against the note this tick starts, not the last one.
        let (was, was_keyed) = (self.sung.key, self.sung.keyed);
        if let Some(s) = &self.policy.sung {
            match keys_lead {
                Some((l, loud, _)) => self.sung.step_keys(s, now_s, &l.said, loud + l.said.own_db),
                // The voice's own readings, with none of the keys' in them as the two change over.
                None if waiting_for_input => self.sung.step(s, now_s, &PolicyInputs::default()),
                None => match pitch {
                    Some(batch) => self.sung.pitch_batch(s, batch, &mic),
                    None => self.sung.step(s, now_s, &mic),
                },
            }
            // A short gap between words may sustain a note that is already
            // playing. While keys own the synth, that same timer would strike
            // an old note afresh on handoff. Keep tracking a continuing
            // singer, but retire a hidden note when its evidence ends.
            if vocoder && (by_keys || self.by_keys) && !self.sung.sung_now && self.sung.key.is_some() {
                self.sung.let_go(now_s);
            }
            // But for the level a note is held at, which takes part in the change as the level itself
            // does: a volume that holds it goes over in the same fade, either way.
            if let Some((l, loud, mixed)) = lead.as_ref().filter(|_| self.sung.key.is_some()) {
                let keys = loud + l.said.own_db;
                self.sung.level_from = self.sung.level_from.filter(|_| l.leads && l.share < 1.0);
                self.sung.sung_level = match self.sung.level_from {
                    Some(from) => Some(from + (keys - from) * l.share),
                    None => mixed.level_dbfs.map(f64::from),
                };
            }
        }
        // A bend read against the note before goes over to the new one as it stood, so the change
        // from a voice to the keys or back has no swoop in it; a key pressed starts straight, and so
        // does a note that goes back to an older key.
        let bend_moved = match (was, self.sung.key) {
            (Some(a), Some(b)) if was_keyed != self.sung.keyed => Some(f64::from(b - a)),
            _ => None,
        };
        let struck = keys_lead.is_some_and(|l| l.0.said.struck);
        // How far over the key held the chord's root stands, semitones: what brings LEFT, which
        // sounds the key itself, onto the chord. With the key up nothing is read and FINE stays.
        let left_off = keys_lead.zip(self.policy.sung_chord()).and_then(|(l, s)| {
            let over = i32::from(s.root(self.sung.key?)) - i32::from(l.0.said.key?);
            Some(f64::from(over - 12 * (f64::from(over) / 12.0).round() as i32))
        });
        // As sung, a key's note comes in from under its pitch (`KEY_SCOOP_CENTS`).
        let scoop = keys_lead.zip(self.policy.sung_chord().filter(|s| s.pitch == SingPitch::Sung)).map_or(0.0, |_| self.sung.key_scoop(now_s));
        // A key found changes only as a note ends, so the chord sounding never changes under it.
        self.follow_key();
        let (sung_key, sung_moved) = (self.sung.key.map(f64::from), self.sung.key != was);
        let handed_over = std::mem::replace(&mut self.by_keys, by_keys) != by_keys;
        // Over the vowel ceiling the formant reading finds a harmonic: rules on it hold. The keys'
        // vowels are not read from a sound.
        let vowel_held = self.policy.sung.is_some()
            && keys_lead.is_none()
            && [PolicyInput::VoicePitchMidi.read(inputs, None), sung_key].into_iter().flatten().any(|m| m >= SUNG_VOWEL_CEILING_MIDI);
        // How long the chord's release runs, s: the first sung panel's release knob as the synth
        // holds it now, to -40 dB.
        let release_s = self.policy.sung.as_ref().and_then(|s| s.voices.first()).map_or(0.0, |&(p, _)| {
            let knob = crate::codec::cc_to_unit(live.get(CcTarget::Panel(p as u8), crate::cc::panel::EM_RELEASE));
            curves::EM_RELEASE.forward(f64::from(knob)).value / 1000.0
        });
        self.matched.rest();
        if let Some(envelope) = &inputs.envelope_db
            && self.policy.rules.iter().any(|r| r.input == PolicyInput::VoiceMatch)
        {
            self.matched.follow(envelope);
        }
        // Match pushed: the settings for the same vowel from a longer throat. No pushed answer on this
        // tick, for want of a push or in another mode, and the pushed search is over.
        if self.policy.pushed == Some(Pushed::Match) {
            self.deeper.hear(inputs.envelope_db.as_ref());
        }
        let match_push = push.filter(|&(mode, _)| mode == Pushed::Match);
        let deeper = match_push.and_then(|(_, at)| self.deeper.answer(at, &self.matched));
        if deeper.is_none() {
            self.deeper.end();
        }
        let matched = deeper.as_ref().or(self.matched.found());
        let headroom_db = if self.policy.pushed == Some(Pushed::Robot) {
            self.robot_chord.follow(now_s, &inputs.keys)
        } else {
            0.0
        };
        // Of several new attacks in this tick, take the lowest.
        let pressed = inputs.keys.iter().copied().filter(|k| !self.keys_before.contains(k) || repeats.contains(k)).min();
        let keys_were_held = !self.keys_before.is_empty();
        let spreading = self.policy.spec.vocoder_voice.is_some_and(|v| v.voice_spread);
        self.live_spread = spreading.then(|| {
            let attack = if self.keys_before != inputs.keys || handed_over {
                Some(SpreadPhase::NewAttack)
            } else {
                (sung_moved && was.is_some()).then_some(SpreadPhase::PitchChanged)
            };
            let mut reading = SpreadHold::step(&mut self.spread, self.live_spread, now_s, inputs, self.policy.voice_gate_dbfs, attack);
            // A missing microphone can be replaced by silence for the rules.
            // Do not describe that as a pause by the player.
            if missing_read && self.spread.is_none() { reading.phase = SpreadPhase::Missing; }
            reading
        });
        let width = self.live_spread.map_or(0.0, |s| s.target_cents);
        self.keys_before.clone_from(&inputs.keys);
        if pressed.is_some() {
            self.presses += 1;
        }
        let sloppy = self.policy.spec.sloppy;
        // An early tick can smooth a new bend without sending it. During
        // a pause LEFT holds its last output. Close matching sides on that
        // same step, even if the new pitch would round several steps away.
        // Independent maps, chord tuning and modulated rules keep their own bend.
        let plain_bend = |r: &Compiled| {
            r.input == PolicyInput::VoicePitchOffCents && r.gate.is_none()
                && r.motion.is_none() && r.strike.is_none() && r.duck.is_none()
        };
        let held_bend = if spreading && !by_keys && sloppy.is_none()
            && self.policy.sung.as_ref().is_some_and(|s| s.key.is_none())
            && PolicyInput::VoicePitchOffCents.read(inputs, None).is_none()
        {
            self.policy.rules.iter().zip(&self.states).find_map(|(rule, state)| {
                let [out] = rule.outputs.as_slice() else { return None };
                if plain_bend(rule) && out.target == CcTarget::Panel(0) && out.cc == panel::SG_FINE {
                    Some((rule, state.outs[0].sent?))
                } else {
                    None
                }
            })
        } else { None };
        // These two levels divide a single allowance. An early tick may
        // otherwise raise one side while the other's reduction is blocked.
        // Notes (including releases) and saver reductions never wait here.
        let wait_for_pair = self.policy.witness && self.policy.rules.iter().zip(&self.states).any(|(rule, state)| {
            state.outs.iter().any(|out| out.sent_at.is_some_and(|t| now_s - t < rule.min_interval_s - RATE_SLACK_S))
        });
        for (index, (rule, st)) in self.policy.rules.iter().zip(self.states.iter_mut()).enumerate() {
            // Before the gate, so a rule that waits on a switch comes back where its motion is now,
            // in step with the others on its path.
            if let Some(m) = &rule.motion {
                st.motion.step(m, now_s, inputs, push.map_or(0.0, |(mode, at)| if mode == Pushed::Weird { at } else { 0.0 }));
            }
            // Before the gate too: the press that turns a switch on is the one its rule strikes from.
            if let (Some(_), Some(key)) = (&rule.strike, pressed) {
                st.struck = Some(Struck { at_s: now_s, key, n: self.presses });
            }
            if let Some((s, on)) = rule.gate {
                if self.switch_states[s].on != on {
                    st.formants = None;
                    continue;
                }
                // Back in its state: the field may hold another value now, so send at once.
                if turned.contains(&s) {
                    for o in &mut st.outs {
                        (o.sent, o.sent_at) = (None, None);
                    }
                }
            }
            // The duck steps every tick its input is read, whether or not the rule's own is.
            st.released = false;
            if let Some(d) = rule.duck
                && let Some(y) = d.input.read(inputs, None)
            {
                let target = d.target(y);
                let prev = st.duck_gain;
                let gain = match (prev, st.duck_t) {
                    (Some(p), Some(t)) if now_s - t <= GAP_RESET_S => d.step(p, target, now_s - t),
                    _ => target,
                };
                (st.duck_gain, st.duck_t) = (Some(gain), Some(now_s));
                if gain < 1.0 || prev.is_some_and(|p| p < 1.0) {
                    for out in &mut st.outs {
                        out.release_pending = gain >= 1.0;
                    }
                }
            }
            let read = match rule.input {
                PolicyInput::VoiceNoteMs => self.sung.last_note_ms,
                PolicyInput::VoiceAttackMs => self.sung.attack_ms(),
                PolicyInput::VoiceF1Hz | PolicyInput::VoiceF2Hz | PolicyInput::VoiceF3Hz if vowel_held => None,
                PolicyInput::VoiceVibratoCents => self.sung.vibrato_cents(now_s),
                PolicyInput::VoiceStraightMs => self.sung.straight_ms(now_s),
                PolicyInput::VoiceWobbleCents => Some(self.sung.wobble_cents(now_s)),
                PolicyInput::VoiceTempoBpm => self.sung.tempo_bpm(),
                PolicyInput::VoiceGapMs => self.sung.gap_ms(now_s),
                PolicyInput::VoiceRingMs => self.sung.ring_ms(),
                PolicyInput::VoiceLevelHeldDbfs => self.sung.held_level(now_s, PolicyInput::VoiceLevelDbfs.read(inputs, None), release_s),
                PolicyInput::VoiceLevelLineDbfs => self
                    .sung
                    .held_level(now_s, PolicyInput::VoiceLevelDbfs.read(inputs, None), release_s)
                    .map(|l| l + self.sung.line_lift_db(now_s, release_s)),
                PolicyInput::VoiceLevelHeldOwnDb | PolicyInput::VoiceLevelLineOwnDb => {
                    let lift = if rule.input == PolicyInput::VoiceLevelLineOwnDb { self.sung.line_lift_db(now_s, release_s) } else { 0.0 };
                    let floor = self.policy.sung.as_ref().map_or(f64::MIN, |s| s.on_level + SUNG_LOUD_OVER_GATE_DB);
                    self.sung
                        .held_level(now_s, PolicyInput::VoiceLevelDbfs.read(inputs, None), release_s)
                        .map(|l| {
                            let under = l - self.sung.loud_level(floor);
                            under + lift * (-under / SUNG_LIFT_TAPER_DB).clamp(0.0, 1.0)
                        })
                }
                // Over the keys' own notes the bend is the vibrato alone, 0 with no voice, so a bend
                // the voice left does not stay on them. In semitones, as a pitch is.
                PolicyInput::VoicePitchOffCents | PolicyInput::VoiceChordOffCents if by_keys => Some(self.sung.wobble_cents(now_s) / 100.0),
                PolicyInput::VoiceSungNote => sung_key,
                PolicyInput::VoiceSungRegister => self.sung.register(),
                PolicyInput::VoiceBrightDb => {
                    // The keys sing in the singer's own colours, and a singer's usual ones before any
                    // is heard. They have no head voice.
                    let usual = lead.as_ref().map(|l| l.1 - VOICE_MEAN_UNDER_LOUD_DB);
                    let head = self.voicing.head_share() * (1.0 - lead.as_ref().map_or(0.0, |l| l.0.share));
                    self.sung.bright_db(PolicyInput::VoiceLevelDbfs.read(inputs, None), usual).map(|b| b - HEAD_DARK_DB * head)
                }
                PolicyInput::VoiceBreathiness if keys_lead.is_some() => Some(0.0),
                PolicyInput::VoiceBreathiness => {
                    let f = |x: Option<f32>| x.filter(|v| v.is_finite()).map(f64::from);
                    f(inputs.air_db).zip(f(inputs.cpp_db)).and_then(|(a, c)| self.sung.breath.breathiness(a, c))
                }
                // The volumes are read from the level, then set apart by the match, below.
                PolicyInput::VoiceMatch => matched.and_then(|_| match rule.map {
                    Map::Linear { .. } => PolicyInput::VoiceLevelOwnDb.read(inputs, None),
                    Map::Follow { .. } => Some(0.0),
                }),
                input => input.read(inputs, rule.band),
            };
            // Vocoder holds a bent note through a pause. Close the sides around
            // that bend without inventing a new pitch reading or moving LEFT.
            let closing = read.is_none() && spreading && rule.input == PolicyInput::VoicePitchOffCents
                && rule.outputs.iter().all(|o| o.cc == panel::SG_FINE && matches!(o.target, CcTarget::Panel(1 | 2)));
            let close_to = held_bend.and_then(|(left, cc)| {
                (closing && plain_bend(rule) && left.map == rule.map && left.tau_s == rule.tau_s
                    && left.range == rule.range).then_some(cc)
            });
            let Some(mut x) = (if closing { st.smoothed } else { read }) else {
                st.formants = None;
                continue;
            };
            if matches!(rule.map, Map::Follow { median: true, .. }) {
                // Seed both places from the first vowel. Clamping to the two previous
                // readings gives the middle of three without looking into the future.
                if st.last_t.is_some_and(|t| now_s - t > GAP_RESET_S) {
                    st.formants = None;
                }
                let [a, b] = st.formants.unwrap_or([x; 2]);
                st.formants = Some([b, x]);
                x = x.clamp(a.min(b), a.max(b));
            }
            let bend = matches!(rule.input, PolicyInput::VoicePitchOffCents | PolicyInput::VoiceChordOffCents);
            if bend && handed_over {
                // A bend from one kind of note says nothing of the other: start again, and at once.
                (st.smoothed, st.released) = (None, true);
                st.outs.iter_mut().for_each(|o| o.sent_at = None);
            }
            if let Some(by) = bend_moved.filter(|_| bend && !by_keys) {
                st.smoothed = st.smoothed.map(|s| s + by);
            }
            let note = if bend && by_keys {
                Some(0.0)
            } else if close_to.is_some() && sung_key.is_none() {
                // Silence at keyboard handoff retires the hidden sung note
                // before this tick. Matching FINE outputs still have to close
                // on LEFT's sent step. They need no note or new pitch to do it.
                None
            } else if bend && keys_lead.is_some() {
                // A key is on its note: nothing bends but the scoop into it, and LEFT where the chord
                // is in a key and the key held is not.
                let Some(k) = sung_key else { continue };
                x = k - scoop + left_off.filter(|_| rule.outputs.iter().any(|o| o.panel == Some(0))).unwrap_or(0.0);
                if struck || (sung_moved && was_keyed) {
                    (st.smoothed, st.released) = (None, true);
                    st.outs.iter_mut().for_each(|o| o.sent_at = None);
                }
                Some(k)
            } else if bend {
                // The tracker reads some ticks an octave off, so the pitch is taken in the octave
                // nearest the note, and the smoothing follows it there.
                let octave = |from: f64, to: f64| 12.0 * ((to - from) / 12.0).round();
                let Some(k) = sung_key else { continue };
                // Corrected, the bend is to the note the voice is on, which an ornament moves
                // while the chord holds, with the vibrato over it.
                if self.policy.sung.as_ref().is_some_and(|s| s.pitch == SingPitch::Corrected) {
                    x = self.sung.line.map_or(k, f64::from) + self.sung.wobble_cents(now_s) / 100.0;
                    if sung_moved {
                        // Smoothed from the note before, the new one would scoop in from it.
                        st.smoothed = None;
                    }
                }
                // An ornament holds the chord's own panels on its note.
                if rule.input == PolicyInput::VoiceChordOffCents && self.sung.ornament {
                    x = k;
                }
                x += octave(x, k);
                if (x - k).abs() > SUNG_OFF_MOST {
                    continue;
                }
                st.smoothed = st.smoothed.map(|s| s + octave(s, x));
                // A new note needs its own bend with it: inside the rate window and the hysteresis
                // it would sound up to a semitone off until the next send.
                if sung_moved {
                    st.released = true;
                    st.outs.iter_mut().for_each(|o| o.sent_at = None);
                }
                Some(k)
            } else {
                None
            };
            let g = if rule.input.log_scale() { x.log2() } else { x };
            let smoothed = smooth(st.smoothed, st.last_t, rule.tau_s, now_s, g);
            if !closing {
                st.smoothed = Some(smoothed);
                st.last_t = Some(now_s);
            }
            let value = match note {
                Some(k) => (smoothed - k) * 100.0,
                None if rule.input.log_scale() => smoothed.exp2(),
                None => smoothed,
            };
            // After the smoothing, which goes on under a push as it does without one.
            let louder = push.and_then(|(mode, at)| {
                let Map::Linear { from, .. } = rule.map else { return None };
                push::louder(mode, at, &rule.id, value, from.1, PolicyInput::VoiceLevelOwnDb.read(inputs, None))
            });
            let under_push = louder.is_some() || (deeper.is_some() && rule.input == PolicyInput::VoiceMatch);
            if std::mem::replace(&mut st.pushed, under_push) && !under_push {
                st.released = true;
                st.outs.iter_mut().for_each(|o| o.sent_at = None);
            }
            let value = louder.unwrap_or(value);
            for (k, (o, os)) in rule.outputs.iter().zip(st.outs.iter_mut()).enumerate() {
                // The cutoff in Hz on the key sounding on the output's panel.
                let curve = o.curve.and_then(|c| curve_for(c.field, o.panel, o.panel.map_or(curves::CUTOFF_KEY, |p| keys[p.min(2)])));
                // A bend also carries the chord's tuning on this panel.
                let tuning = match (note, &self.policy.sung, self.sung.key, o.panel) {
                    (Some(_), Some(s), Some(k), Some(p)) if !by_keys => s.tuning(k, p),
                    _ => 0.0,
                };
                let value = value + tuning;
                let knob = match &rule.map {
                    Map::Linear { from, to, physical } => {
                        let t = ((value - from.0) / (from.1 - from.0)).clamp(0.0, 1.0);
                        let v = to.0 + t * (to.1 - to.0);
                        match (physical, curve) {
                            (true, Some(c)) => c.inverse(v).knob,
                            _ => v,
                        }
                    }
                    Map::Follow { .. } if rule.input == PolicyInput::VoiceMatch => {
                        let (Some(m), Some(p)) = (matched, o.panel) else { continue };
                        match [panel::RESO_1, panel::RESO_2, panel::RESO_3].iter().position(|&cc| cc == o.cc) {
                            Some(band) => m.reso[p][band],
                            None => m.cutoff_on(p, keys[p]),
                        }
                    }
                    Map::Follow { scale, .. } => match curve {
                        Some(c) => c.inverse(value * scale).knob,
                        None => continue,
                    },
                };
                let knob = match (rule.input, &rule.map, matched, o.volume_of) {
                    (PolicyInput::VoiceMatch, Map::Linear { .. }, Some(m), Some(p)) => volume_under(knob, m.under_db[p] - headroom_db),
                    _ => knob,
                };
                let half = (rule.range.1 - rule.range.0) / 2.0;
                let swing = rule.motion.as_ref().map_or(0.0, |m| st.motion.swing(m, k)) * half;
                let hit = rule.strike.as_ref().zip(st.struck).map_or(0.0, |(s, h)| s.offset(h, now_s, k, sloppy)) * half;
                // The mixer's volumes stay exact: the speaker saver and the levels are set on them.
                let wander = sloppy.filter(|_| o.volume_of.is_none()).map_or(0.0, |s| s.wander(index, k, now_s)) * half;
                // Stay inside the rule's range, rate limit, coalescing and existing
                // restoration claims. A fully stepped voice has constant FINE rules.
                let spread = if o.cc == panel::SG_FINE && matches!(rule.input, PolicyInput::VoicePitchOffCents | PolicyInput::TimeS) {
                    match o.target {
                        CcTarget::Panel(1) => width,
                        CcTarget::Panel(2) => -width,
                        _ => 0.0,
                    }
                } else { 0.0 };
                let knob = (knob + swing + hit + wander + spread).clamp(rule.range.0, rule.range.1);
                // The two declared volume rules keep their ordinary rate,
                // limiter, deduplication, reporting and restoration paths.
                let knob = if self.policy.witness { f64::from(self.witness.levels[index]) / 127.0 } else { knob };
                let knob = rule.range.0 + (knob - rule.range.0) * st.duck_gain.unwrap_or(1.0);
                let pos = close_to.map_or_else(|| position(o.codec, knob), f64::from);
                let cap = o.volume_of.and_then(|p| saver_cap(live, p));
                let over_cap = matches!((os.sent, cap), (Some(s), Some(c)) if s > c);
                // Linear endpoints come from f32. 72/127 multiplied back in f64 is
                // 72.0000035, short of a step from 73. Recognize an exact normalized
                // CC endpoint without relaxing the deadband on fractional motion.
                let moved = os.release_pending || st.released || os.sent.is_none_or(|s| {
                    let delta = (pos - f64::from(s)).abs();
                    delta >= rule.hysteresis
                        || (rule.hysteresis == 1.0 && pos.round() != f64::from(s)
                            && !matches!(o.codec, Codec::Bipolar(_))
                            && knob == f64::from(pos.round() as f32 / 127.0))
                });
                // A volume falling to 0 gets there: inside the hysteresis it would park at CC 1 for
                // the whole silence. It cannot chatter, since leaving 0 still takes the hysteresis.
                let shut = o.volume_of.is_some() && pos < 0.5 && os.sent.is_some_and(|s| s > 0);
                if !(moved || over_cap || shut) {
                    continue;
                }
                let wanted = pos.round().clamp(0.0, 127.0) as u8;
                let v = cap.map_or(wanted, |c| wanted.min(c));
                if os.sent == Some(v) {
                    os.release_pending = false;
                    continue;
                }
                // A cap reduction goes out even inside the rate window: the ceiling is being
                // violated now, and once `sent` holds the capped value `over_cap` is false, so
                // this sends at most one extra message per violation.
                if !over_cap && (wait_for_pair || os.sent_at.is_some_and(|t| now_s - t < rule.min_interval_s - RATE_SLACK_S)) {
                    continue;
                }
                os.release_pending = false;
                if v < wanted {
                    os.saver_caps += 1;
                }
                os.sent = Some(v);
                os.sent_at = Some(now_s);
                os.sends += 1;
                writes.push(Write { target: o.target, cc: o.cc, value: v });
            }
        }
        // After the rules, so on the tick a key goes down its values are the last word.
        if let Some(((panel, c), how)) = self.policy.character.as_ref().zip(self.policy.spec.character.as_ref()) {
            // The energy input is read as a rule's is, from this tick's inputs with the gesture in
            // them, and only while the switch it waits on, if it names one, is in its state.
            let conducts = self.policy.energy_gate.is_none_or(|(s, on)| self.switch_states[s].on == on);
            let outside = how.energy_input.as_ref().filter(|_| conducts).and_then(|e| e.read(inputs));
            let energy = self.character.conduct(how.steer, now_s, key_gesture, pressed.is_some(), outside);
            // Pushed, it is agitated and strays from wherever the playing and Sloppy have it. The
            // syllable sounding ends as it began, and the next one is drawn with the push.
            let wilder = push.map_or(0.0, |(mode, at)| if mode == Pushed::Chirp { at as f32 } else { 0.0 });
            let energy = if wilder > 0.0 { energy.or(Some(crate::character::ENERGY_AS_LEARNED)).map(|e| e + (1.0 - e) * wilder) } else { energy };
            let lift = how.lift_input.as_ref().and_then(|l| l.read(inputs, self.sung.register()));
            // With no key held, the switch the character performs by stands in with its own note,
            // through its release too: a pause shorter than the release is the same phrase.
            let stand_in = self.policy.character_switch.filter(|&(s, _)| inputs.keys.is_empty() && self.switch_states[s].on).map(|(_, key)| [key]);
            let keys = stand_in.as_ref().map_or(inputs.keys.as_slice(), |k| k.as_slice());
            // Only the phrase trigger changes. Lower keys still sound, count
            // toward energy and get their own mirrored attacks and releases.
            // Compare the whole chord: several new keys may arrive at once,
            // and a switch supplying the same pitch is not a held finger.
            let attack = pressed.filter(|_| {
                !how.hold_phrase || !keys_were_held || keys.iter().max().copied() != self.character.key
                    || self.character.key.is_some_and(|lead| repeats.contains(&lead))
            });
            writes.extend(self.character.step(c, *panel, now_s, keys, stand_in.is_some(), attack, self.presses, own, sloppy, energy, how.recite, lift, wilder));
        }
        if self.policy.pushed.is_some() {
            let hissing = self.policy.switches.iter().zip(&self.switch_states).any(|(s, st)| s.id == "hiss" && st.on);
            let around = push::Around { hissing, performing: self.character.performer.is_some() };
            let policy = &self.policy;
            self.push.over(now_s, around, live, |t, cc| policy.rules(t, cc), &mut writes);
        }
        if let Some(phrase) = &self.policy.phrase {
            let hands = Hands { keys: &inputs.keys, restruck: !repeats.is_empty() };
            self.phrase.pressed_after(inputs.after_rest);
            let by;
            if let Some(gesture) = &self.policy.gesture {
                self.phrase.leave_room(self.gesture.reach(gesture));
                let started = self.phrase.go(phrase, now_s, hands);
                by = self.gesture.carry(gesture, now_s, self.phrase.keys(), self.phrase.playing(), started, live);
                // Said by the run itself, it would never come to its end.
                if self.gesture.strikes_now() && !hands.keys.is_empty() {
                    self.phrase.start(phrase, now_s);
                }
            } else {
                self.phrase.leave_room([0.0; 2]);
                let started = self.phrase.go(phrase, now_s, hands);
                by = self.gesture.let_go(now_s, started);
            }
            self.phrase.carry(by);
            let said = self.phrase.write(phrase, now_s, live, phrase::level(self.by_hand, live));
            writes.extend(said.into_iter().map(|(target, cc, value)| Write { target, cc, value }));
        }
        if let Some(gesture) = self.policy.gesture.as_ref().filter(|g| !g.carries()) {
            let hands = Hands { keys: &inputs.keys, restruck: !repeats.is_empty() };
            let heard = self.keys_heard(&inputs.keys);
            writes.extend(self.gesture.step(gesture, now_s, hands, heard, live, self.by_hand));
        }
        self.tick_notes(now_s, &inputs.keys, keys_were_held, &repeats);
        self.spoken = lead.map(|l| l.2);
        writes
    }

    /// Where a recital of this run's character stands: the phrase of the recordings it is in or
    /// will begin with, counted from 1, and how many there are. None for a character with no
    /// recital.
    fn recital(&self) -> Option<(usize, usize)> {
        let order = self.policy.character.as_ref()?.1.recital().ok()?;
        let place = self.character.performer.as_ref().map_or(self.character.place, |p| p.place());
        // The place is the next to play: a phrase's end still ahead belongs to the phrase in hand.
        let ends = |upto: usize| order[..upto.min(order.len())].iter().filter(|o| o.is_none()).count();
        let phrases = ends(order.len()).max(1);
        Some((ends(place) % phrases + 1, phrases))
    }

    /// Per rule: the smoothed input and, per output, the CCs sent and the last value.
    pub fn report(&self) -> Value {
        let rules: Vec<Value> = self
            .policy
            .rules
            .iter()
            .zip(&self.states)
            .map(|(r, st)| {
                let value = match (r.input, st.smoothed, if self.by_keys { Some(0) } else { self.sung.key }) {
                    (PolicyInput::VoicePitchOffCents | PolicyInput::VoiceChordOffCents, Some(s), Some(k)) => Some((s - f64::from(k)) * 100.0),
                    (PolicyInput::VoicePitchOffCents | PolicyInput::VoiceChordOffCents, ..) => None,
                    (_, s, _) => s.map(|s| if r.input.log_scale() { s.exp2() } else { s }),
                };
                json!({
                    "id": r.id,
                    "input": r.input,
                    "smoothed": value.map(|v| (v * 100.0).round() / 100.0),
                    "unit": r.input.unit(),
                    "duck_gain": st.duck_gain.map(|g| (g * 100.0).round() / 100.0),
                    "outputs": r.outputs.iter().zip(&st.outs).map(|(o, s)| json!({
                        "output": o.label,
                        "ccs_sent": s.sends,
                        "last_cc": s.sent,
                        "speaker_saver_caps": s.saver_caps,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let switches: Vec<Value> = self
            .policy
            .switches
            .iter()
            .zip(&self.switch_states)
            .map(|(s, st)| {
                let v = st.smoothed.map(|g| if s.input.log_scale() { g.exp2() } else { g });
                json!({ "id": s.id, "on": st.on, "changes": st.flips, "smoothed": v.map(|v| (v * 100.0).round() / 100.0) })
            })
            .collect();
        json!({
            "policy": self.policy.name(),
            "ticks": self.ticks,
            "key_presses": self.presses,
            "key_voice": self.policy.spec.key_voice.map(|_| json!({ "speaks": self.keys_speak(), "syllables": self.key_lead.presses() })),
            "push": self.policy.push().map(|p| json!({ "word": p.word, "at": (self.push.at() * 100.0).round() / 100.0 })),
            "character": self.policy.spec.character.as_ref().map(|c| json!({
                "name": c.name,
                "home_key": self.policy.character.as_ref().map(|l| l.1.home_key()),
                "hold_phrase": c.hold_phrase,
                "playing": self.character.performer.is_some(),
                "phrases": self.character.phrases,
                "runs_by_switch": self.character.switched,
                "syllables": self.character.performer.as_ref().map(|p| p.syllables),
                "energy": self.character.energy.map(|e| (e * 100.0).round() / 100.0),
                "recite": self.recital().filter(|_| c.recite).map(|(phrase, phrases)| json!({ "phrase": phrase, "phrases": phrases })),
                "lift_semitones": (f64::from(self.character.lift) * 10.0).round() / 10.0,
                "sends": self.character.sends,
            })),
            "phrase": self.live_phrase(),
            "gesture": self.live_gesture(),
            "rules": rules,
            "switches": switches,
            "input_trim_db": self.trim.db(),
            "notes": { "started": self.notes_started, "sounding": self.sounding.len(), "most_left_out_by_the_cap": self.notes_capped },
            "sung": self.policy.sung.as_ref().map(|s| json!({
                "root_key": self.sung.key.map(|k| s.root(k)),
                "resting_for_keys": self.by_keys,
                "chord": self.sung.key.and_then(|k| s.chord(k)),
                "notes_started": self.sung.started,
                "moves": self.sung.moves,
                "ornament_moves_held": self.sung.held_moves,
                "bright_slope_db_per_db": (self.sung.bright.slope() * 100.0).round() / 100.0,
                "bright_readings": self.sung.bright.n(),
                "loud_level_dbfs": (self.sung.loud_level(s.on_level + SUNG_LOUD_OVER_GATE_DB) * 10.0).round() / 10.0,
                "breath_readings": self.sung.breath.air.n,
                "voicing_readings": self.voicing.n(),
                "voicing_started_from": if self.voicing.from_profile { "your voice profile" } else { "the studio singers" },
                "key": if s.auto { "auto".to_string() } else { s.key.unwrap_or_default().label() },
                "key_found": self.found_key().map(|(k, _)| k.label()),
                "key_found_after_notes": self.found_key().map(|(_, n)| n),
                "line_step_semitones": self.sung.line_step,
                "meter": s.meter.map(|(beats, period)| json!({
                    "beats": beats,
                    "bpm": (60.0 / period).round(),
                    "beat": self.sung.beat,
                    "notes_on_a_beat": self.sung.on_beat,
                    "notes": self.sung.metered,
                })),
            })),
        })
    }

    /// CCs sent on every output together.
    pub fn sends(&self) -> u64 {
        self.states.iter().flat_map(|s| &s.outs).map(|o| o.sends).sum::<u64>() + self.character.sends + self.phrase.sends() + self.gesture.sends()
    }
}

/// What a policy run puts back when it stops: every field it moved, its outputs and its setup
/// edits, goes back to the value it had as the run first wrote it. A field whose live value is no
/// longer the one the run left there was moved by someone else since (a knob in the window, an
/// edit, a MIDI file's patch), and is kept as they left it, or goes back there when the run has
/// written it again ([`Self::follow`]). A sound loaded during the run is the one to go back to.
#[derive(Debug, Clone)]
pub struct RunRestore {
    before: HardwarePatch,
    /// Sounds loaded when `before` was taken.
    loaded: u64,
    /// Each field the run moved, in the order first moved, with the value the run left there
    /// after the speaker saver.
    left: Vec<(CcTarget, u8, u8)>,
    /// Fields the run had moved that someone else then moved, for the report of those kept.
    by_hand: Vec<(CcTarget, u8)>,
    /// Notes the run holds sounding, as (panel 0-based, note, the 0-based channel it went out on):
    /// mirrored keys and switch notes.
    notes: Vec<(u8, u8, u8)>,
    /// Panels whose TEMPERAMENT pots the run set at 10 bits by dump: (panel 0-based, the pots
    /// before, the pots the run left), as the synth holds them. A pot set between two 7-bit steps
    /// can read the same CC before and after, so the 7-bit fields alone would not put it back.
    pots: Vec<(u8, [u16; 12], [u16; 12])>,
    /// Pots the synth was read to hold under the run ([`Self::rebase`]), at 10 bits, each with its
    /// panel: what a pot the run took before `pots` could be noted goes back to.
    read: Vec<(u8, usize, u16)>,
}

/// What a restore did: the fields put back, as (field, value the run left, value put back), the
/// fields kept because something else had moved them, as (field, value found), and the notes
/// released, as (panel 1 to 3, note). Pots the run set at 10 bits: the panels (1 to 3) put back
/// at their 10-bit values from before the run, and those kept because the synth's pots were no
/// longer the ones the run left.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RestoreOutcome {
    pub put_back: Vec<(String, u8, u8)>,
    pub kept: Vec<(String, u8)>,
    pub notes_released: Vec<(u8, u8)>,
    pub pots_put_back: Vec<u8>,
    pub pots_kept: Vec<u8>,
}

/// The 10-bit pots a restore puts back, as (panel 0-based, 12 pots), and the panels (1 to 3) put
/// back and kept.
pub type PotRestore = (Vec<(usize, [u16; 12])>, Vec<u8>, Vec<u8>);

/// A field's name as `apply_semantic_patch` spells it, with its row: `mixer.ch1_volume`,
/// `panel_2.reso_1`, `panel_3.temperament_cents[4]`.
pub fn field_name(target: CcTarget, cc: u8) -> String {
    let (row, fields) = match target {
        CcTarget::Mixer => ("mixer".to_string(), MIXER_FIELDS),
        CcTarget::Panel(p) => (format!("panel_{}", p + 1), PANEL_FIELDS),
    };
    match fields.iter().find_map(|f| f.cc.iter().position(|&c| c == cc).map(|i| (f, i))) {
        Some((f, _)) if f.cc.len() == 1 => format!("{row}.{}", f.name),
        Some((f, i)) => format!("{row}.{}[{i}]", f.name),
        None => format!("{row}.cc{cc}"),
    }
}

impl RunRestore {
    /// A restore to `before`, the live patch as the run starts, with no field moved yet, and the
    /// count of sounds loaded so far (`SynthEngineState::sounds_loaded`).
    pub fn new(before: HardwarePatch, loaded: u64) -> Self {
        Self { before, loaded, left: Vec::new(), by_hand: Vec::new(), notes: Vec::new(), pots: Vec::new(), read: Vec::new() }
    }

    /// Take in what someone else did to `live` since the run's last write, before the run writes
    /// again. A sound loaded since becomes the one to go back to, whole. Without a load, each
    /// field no longer where the run left it was moved by hand, and goes back to where the hand
    /// put it. Without this the run's next write covers the change, and the stop then puts the
    /// old sound's value in its place.
    pub fn follow(&mut self, live: &HardwarePatch, loaded: u64) {
        self.follow_load(live, loaded);
        for (target, cc, left) in std::mem::take(&mut self.left) {
            let now = live.get(target, cc);
            if now == left || self.by_ten_bit(target, cc) {
                if now != left {
                    self.pot_moved(target, cc, now);
                }
                self.left.push((target, cc, left));
            } else {
                self.before.set(target, cc, now);
                if !self.by_hand.contains(&(target, cc)) {
                    self.by_hand.push((target, cc));
                }
            }
        }
    }

    /// Take a sound loaded since the run's last write as the one to go back to: every field it
    /// holds, the ones that happen to equal what the run left among them.
    pub fn follow_load(&mut self, live: &HardwarePatch, loaded: u64) {
        if loaded != self.loaded {
            self.loaded = loaded;
            self.before = live.clone();
            self.left.clear();
            self.by_hand.clear();
            self.pots.clear();
            self.read.clear();
        }
    }

    /// True for a TEMPERAMENT pot of a panel the run set at 10 bits, which goes back through
    /// `plan_pots` from the synth's own 10-bit copy.
    fn by_ten_bit(&self, target: CcTarget, cc: u8) -> bool {
        match target {
            CcTarget::Panel(p) => crate::cc::panel::TEMPERAMENT.contains(&cc) && self.pots.iter().any(|q| q.0 == p),
            CcTarget::Mixer => false,
        }
    }

    /// Note one write of the run's: `was` is the live patch it wrote over, once [`Self::follow`] has
    /// taken it in, and `live` the patch after it. Every field that differs is the run's doing, one
    /// the speaker saver lowered under the write among them, and so is each in `named`, which the
    /// write set to whatever it read before. A field the run was not holding goes back to its value
    /// in `was`, where someone may have put it since the run started.
    pub fn note_write(&mut self, was: &HardwarePatch, live: &HardwarePatch, named: &[(CcTarget, u8)]) {
        for (target, cc) in named.iter().copied().chain(live.diff(was).map(|(t, c, _)| (t, c))) {
            // A volume has a separate setting under the run, including any hand edit.
            if crate::run_mixer::is_volume(target, cc) {
                continue;
            }
            if !self.left.iter().any(|l| (l.0, l.1) == (target, cc)) {
                self.before.set(target, cc, was.get(target, cc));
            }
            self.note(target, cc, live);
        }
    }

    /// A pot reads `value` under the run: where its 10 bits noted from before read otherwise, a hand
    /// set it since. With a copy of the synth's pots, [`Self::note_pots`] knows its low bits too.
    fn pot_moved(&mut self, target: CcTarget, cc: u8, value: u8) {
        let CcTarget::Panel(p) = target else { return };
        let Some(k) = crate::cc::panel::TEMPERAMENT.iter().position(|&c| c == cc) else { return };
        if let Some((_, under, _)) = self.pots.iter_mut().find(|q| q.0 == p)
            && crate::codec::ten_bit_to_cc(under[k]) != value
        {
            under[k] = crate::codec::cc_to_ten_bit(value);
        }
    }

    /// Note panel `panel`'s pots (0-based) as set by a write of the run's: `before` as they stood
    /// under that write, at 10 bits, `left` as it left them. A pot the run had set and that still
    /// reads the same keeps the `before` from under the run's first write; one that reads otherwise
    /// was moved by someone else since, and goes back to where they put it.
    pub fn note_pots(&mut self, panel: u8, before: [u16; 12], left: [u16; 12]) {
        let reads = crate::codec::ten_bit_to_cc;
        match self.pots.iter_mut().find(|p| p.0 == panel) {
            Some((_, under, had)) => {
                for k in (0..12).filter(|&k| reads(before[k]) != reads(had[k])) {
                    under[k] = before[k];
                }
                *had = left;
            }
            None => self.pots.push((panel, before, left)),
        }
    }

    /// Someone else set all of panel `panel`'s pots (0-based) since the run did, to 10-bit values
    /// other than `last`: what the run had noted of them is over, at 7 bits too, or a pot they set
    /// that reads as the run left it would pass for the run's ([`Self::pots_under`]).
    pub fn follow_pots(&mut self, panel: u8, last: [u16; 12]) {
        if self.pots_left(panel).is_some_and(|left| left != last) {
            self.pots.retain(|p| p.0 != panel);
            self.left.retain(|l| l.0 != CcTarget::Panel(panel) || !crate::cc::panel::TEMPERAMENT.contains(&l.1));
        }
    }

    /// Panel `panel`'s pots (0-based) under a write about to be noted, where they stand at `now`. The
    /// run may have set some while no copy of the synth's pots was held (a program change's reply
    /// still to come), so that no [`Self::note_pots`] came with them: where one still reads as the
    /// run left it, the sound's own is under it, and with pots noted earlier it counts as still where
    /// they were left, which is no hand's move.
    pub fn pots_under(&self, panel: u8, now: [u16; 12]) -> [u16; 12] {
        let (reads, had) = (crate::codec::ten_bit_to_cc, self.pots_left(panel));
        std::array::from_fn(|k| {
            let (target, cc) = (CcTarget::Panel(panel), crate::cc::panel::TEMPERAMENT[k]);
            if self.left_at(target, cc) != Some(reads(now[k])) {
                return now[k];
            }
            if let Some(had) = had {
                return had[k];
            }
            let sound = self.before.get(target, cc);
            match self.read.iter().find(|r| (r.0, r.1) == (panel, k) && reads(r.2) == sound) {
                Some(r) => r.2,
                // The run set it to what it was: no write went over its low bits.
                None if reads(now[k]) == sound => now[k],
                None => crate::codec::cc_to_ten_bit(sound),
            }
        })
    }

    /// Pot `k` of panel `panel` (both 0-based) was read from the synth at 10 bits, `x`, before the
    /// run's own value reached it: it is the sound's where it reads as the sound does and the run's
    /// does not.
    pub fn read_under(&mut self, panel: u8, k: usize, x: u16) {
        let (target, cc) = (CcTarget::Panel(panel), crate::cc::panel::TEMPERAMENT[k]);
        let reads = crate::codec::ten_bit_to_cc(x);
        if reads == self.before.get(target, cc) && self.left.iter().any(|l| (l.0, l.1) == (target, cc) && l.2 != reads) {
            self.read.retain(|r| (r.0, r.1) != (panel, k));
            self.read.push((panel, k, x));
        }
    }

    /// Where the run last left `cc` of `target`; `None` where it moved nothing, or a hand has since.
    pub fn left_at(&self, target: CcTarget, cc: u8) -> Option<u8> {
        self.left.iter().find(|l| (l.0, l.1) == (target, cc)).map(|l| l.2)
    }

    /// Panel `panel`'s pots (0-based) as the run left them at 10 bits; `None` where it set none.
    pub fn pots_left(&self, panel: u8) -> Option<[u16; 12]> {
        self.pots.iter().find(|p| p.0 == panel).map(|p| p.2)
    }

    /// `cc` of `target` goes back to `value` from now on (`ten` at 10 bits, where that is known): the
    /// sound under the run was read from the synth again. `stays` when the run's own value stands
    /// over it; otherwise the field holds `value` now, as if a hand had put it there, which reading
    /// the live patch cannot tell when the run had left the same one. A `ten` that reads otherwise is
    /// from under a later edit, and `value` counts.
    pub fn rebase(&mut self, target: CcTarget, cc: u8, value: u8, ten: Option<u16>, stays: bool) {
        self.before.set(target, cc, value);
        if !stays && self.left.iter().any(|l| (l.0, l.1) == (target, cc)) {
            self.left.retain(|l| (l.0, l.1) != (target, cc));
            if !self.by_hand.contains(&(target, cc)) {
                self.by_hand.push((target, cc));
            }
        }
        let (CcTarget::Panel(p), Some(k), Some(x)) = (target, crate::cc::panel::TEMPERAMENT.iter().position(|&c| c == cc), ten) else { return };
        let x = if crate::codec::ten_bit_to_cc(x) == value { x } else { crate::codec::cc_to_ten_bit(value) };
        self.read.retain(|r| (r.0, r.1) != (p, k));
        self.read.push((p, k, x));
        if let Some((_, under, had)) = self.pots.iter_mut().find(|q| q.0 == p) {
            under[k] = x;
            if !stays {
                had[k] = x;
            }
        }
    }

    /// The 10-bit pots to put back, as (panel 0-based, pots), given the pots the synth holds now
    /// (`on_synth`, per panel, `None` where unknown), and the panels (1 to 3) put back and kept.
    /// A panel whose pots are no longer the ones the run left was moved by someone else (a
    /// preset load, set_microtuning) and is kept; one already at its pots from before sends
    /// nothing; with no copy of the synth's pots they go back.
    pub fn plan_pots(&self, on_synth: &[Option<[u16; 12]>; 3]) -> PotRestore {
        let (mut writes, mut put_back, mut kept) = (Vec::new(), Vec::new(), Vec::new());
        for &(p, before, left) in &self.pots {
            match on_synth[usize::from(p.min(2))] {
                Some(now) if now == before => {}
                Some(now) if now != left => kept.push(p + 1),
                // As the run left them, or no copy to tell by: they go back.
                _ => {
                    writes.push((usize::from(p), before));
                    put_back.push(p + 1);
                }
            }
        }
        (writes, put_back, kept)
    }

    /// Note the run's note events, a note-on holding its (panel, note) until its note-off, and give
    /// the messages that play them. `wire` puts a panel's message on the channel the synth takes it
    /// on now. A release goes out on the channel its note went out on, whatever that is by then: the
    /// synth's MIDI mode is read at a connect, which a run may cross. A note struck again on another
    /// channel is let go of on the one before.
    #[must_use = "the messages are what plays and releases the notes"]
    pub fn note_notes(&mut self, events: &[NoteEvent], wire: impl Fn([u8; 3]) -> [u8; 3]) -> Vec<[u8; 3]> {
        let mut out = Vec::with_capacity(events.len());
        for e in events {
            let m = wire(e.midi());
            let held = self.notes.iter().position(|n| (n.0, n.1) == (e.panel, e.note)).map(|i| self.notes.remove(i).2);
            if e.velocity == 0 {
                out.push(held.map_or(m, |ch| [m[0] & 0xF0 | ch, m[1], m[2]]));
                continue;
            }
            let ch = m[0] & 0x0F;
            out.extend(held.filter(|&was| was != ch).map(|was| [0x80 | was, m[1], 0]));
            out.push(m);
            self.notes.push((e.panel, e.note, ch));
        }
        out
    }

    /// The notes the run holds, as (panel 1 to 3, note).
    pub fn notes_held(&self) -> Vec<(u8, u8)> {
        self.notes.iter().map(|&(p, n, _)| (p + 1, n)).collect()
    }

    /// A note-off for every note the run holds, as the restore sends them.
    pub fn notes_off(&self) -> Vec<[u8; 3]> {
        self.notes.iter().map(|&(panel, note, ch)| [0x80 | ch, NoteEvent { panel, note, velocity: 0 }.midi()[1], 0]).collect()
    }

    /// Note `cc` of `target` as moved by the run, left at its value in `live`.
    pub fn note(&mut self, target: CcTarget, cc: u8, live: &HardwarePatch) {
        let value = live.get(target, cc);
        match self.left.iter_mut().find(|(t, c, _)| (*t, *c) == (target, cc)) {
            Some(slot) => slot.2 = value,
            None => self.left.push((target, cc, value)),
        }
    }

    /// The writes that put the run's fields back on `live`, as (target, cc, value), and what
    /// they do. A field already at its value from before the run sends nothing.
    pub fn plan(&self, live: &HardwarePatch) -> (Vec<(CcTarget, u8, u8)>, RestoreOutcome) {
        let mut writes = Vec::new();
        let mut out = RestoreOutcome { notes_released: self.notes.iter().map(|&(p, n, _)| (p + 1, n)).collect(), ..Default::default() };
        // Moved by hand and not written by the run since: it stays as it is.
        for &(target, cc) in &self.by_hand {
            let field = field_name(target, cc);
            if !self.left.iter().any(|&(t, c, _)| (t, c) == (target, cc)) {
                out.kept.push((field, live.get(target, cc)));
            }
        }
        for &(target, cc, left) in self.left.iter().filter(|&&(t, c, _)| !self.by_ten_bit(t, c)) {
            let (now, was) = (live.get(target, cc), self.before.get(target, cc));
            if now != left {
                out.kept.push((field_name(target, cc), now));
            } else if now != was {
                writes.push((target, cc, was));
                out.put_back.push((field_name(target, cc), left, was));
            }
        }
        (writes, out)
    }
}

/// The talkbox: the voice on the mic speaks through all three panels' resonators while the
/// keyboard plays. F1, F2 and F3 follow onto resonator bands 1 to 3 of each panel through the
/// measured band laws (a band moves about 69 cents per 7-bit step: 69.4 for band 1 by its law,
/// and 68 to 71 for all three in ps3300-mcp's `voice_map::reso_step_cents` test), so every chord shares one
/// vowel; the mic level drives each panel's mixer volume up to 0.79 (CC 100, the speaker saver's
/// single-panel cap). RESONANCE INT is set to 0.85 at the start (+8.8 dB was measured at 0.75 and
/// +13.4 dB at 0.9). The level is read against the singer's own loud level and over the room's
/// noise (`PolicyInput::VoiceLevelOwnDb`), so no mic or gain moves it, and LEFT and CENTER duck
/// under an "s" as they do in Sing and Voice mode.
///
/// Smoothing is 5 ms on the level and 8 ms on F1 to F3, measured on 2026-12-11 with a voice on an
/// SM7dB, voice and synth on one clock, per "ah" onset (reference/measured-response.md, Phase 3):
/// 29 ms median to the synth's first 10 dB and 39 ms to half its rise, against 46 to 50 ms with
/// the earlier 25 ms and 20 ms.
///
/// Over the keys it takes Sing's expression (`expression`): the cutoff and FINE on all three
/// panels, the register from the keys on LEFT and CENTER, the breath on RIGHT. It listens to the
/// voice as sung notes for them (`listening`). On a multi-channel synth it copies the keys held
/// to CENTER and RIGHT (`talkbox_mirror`; the setting talkbox_panels makes it fewer), since the
/// keyboard plays LEFT alone there; it still needs no multi-channel mode.
pub fn talkbox() -> PolicySpec {
    let all = Some(vec![1, 2, 3]);
    let formant = |id: &str, input: PolicyInput, field: &str| PolicyRule {
        id: id.into(),
        input,
        smoothing_ms: Some(8.0),
        map: PolicyMap::Follow { scale: None },
        target: PolicyTarget { field: field.into(), panels: all.clone() },
        hysteresis_steps: Some(1.0),
        max_rate_hz: Some(50.0),
        range: None,
        band_hz: None,
        when: None,
        duck: None,
        motion: None,
        strike: None,
    };
    PolicySpec {
        name: "talkbox".into(),
        description: Some(
            "Sing while you play: the voice's formants set the three resonator bands of every panel, and its level sets \
             each panel's volume. Its brightening opens the cutoff, its vibrato moves the keys, and breath flattens RIGHT's vowel."
                .into(),
        ),
        voice_gate_dbfs: Some(-45.0),
        setup: Some(PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { reso_intensity: Some(0.85), ..Default::default() }),
            ..Default::default()
        }),
        rules: talkbox_consonants([
            formant("f1", PolicyInput::VoiceF1Hz, "reso_1"),
            formant("f2", PolicyInput::VoiceF2Hz, "reso_2"),
            formant("f3", PolicyInput::VoiceF3Hz, "reso_3"),
            PolicyRule {
                id: "level".into(),
                input: PolicyInput::VoiceLevelOwnDb,
                smoothing_ms: Some(5.0),
                map: PolicyMap::Linear { from: TALKBOX_LEVEL_OWN_DB, to: [0.0, 100.0 / 127.0], unit: None },
                target: PolicyTarget { field: "ch_volume".into(), panels: all },
                hysteresis_steps: Some(2.0),
                max_rate_hz: Some(100.0),
                range: None,
                band_hz: None,
                when: None,
                duck: Some(consonant_duck(0.0)),
                motion: None,
                strike: None,
            },
        ]
        .into_iter()
        .chain(expression([1, 2, 3], [1, 2], 3))
        .collect(), 0.0),
        mirror_keys: talkbox_mirror(DEFAULT_TALKBOX_PANELS),
        switches: std::iter::once(talkbox_hiss(0.0)).chain(voicing_switches(&[1, 2], false)).collect(),
        held_notes: None,
        sung_notes: Some(listening(0.0)),
        panel_detune_cents: None,
        vocoder: false,
        vocoder_voice: None,
        sloppy: None,
        character: None,
        key_voice: Some(KeyVoice::default()),
        phrase: None,
        gesture: None,
    }
}

/// The talkbox's consonant layer, on RIGHT: what its rules become with the hiss switch
/// (`talkbox_hiss`). Every rule on RIGHT but FINE rests while the switch is on, under its own id
/// with `_right` added where it also plays LEFT or CENTER; in its place RIGHT takes Sing's hiss
/// rules: the volume on the consonant level up to `HISS_VOLUME_MAX` and the resonators on the HF
/// centroid. LEFT and CENTER keep the vowel, and their volume ducks under the hiss
/// (`consonant_duck`); RIGHT's own rests instead. The consonant level map moves down by `shift`.
/// The rules for LEFT and CENTER come first, in their order.
fn talkbox_consonants(rules: Vec<PolicyRule>, shift: f32) -> Vec<PolicyRule> {
    let hissing = |on: bool| Some(PolicyWhen { switch: "hiss".into(), on });
    let mut right = Vec::new();
    let mut out: Vec<PolicyRule> = rules
        .into_iter()
        .map(|r| {
            let panels = r.target.panels.clone().unwrap_or_else(|| vec![1, 2, 3]);
            if !panels.contains(&3) || r.target.field == "fine_cents" {
                return r;
            }
            let rest: Vec<u8> = panels.into_iter().filter(|&p| p != 3).collect();
            let on_right = PolicyTarget { field: r.target.field.clone(), panels: Some(vec![3]) };
            if rest.is_empty() {
                return PolicyRule { target: on_right, when: hissing(false), ..r };
            }
            right.push(PolicyRule { id: format!("{}_right", r.id), target: on_right, when: hissing(false), duck: None, ..r.clone() });
            PolicyRule { target: PolicyTarget { field: r.target.field.clone(), panels: Some(rest) }, ..r }
        })
        .collect();
    out.extend(right);
    let consonant = |id: String, input: PolicyInput, from: [f32; 2], to: [f32; 2], field: &str| PolicyRule {
        id,
        input,
        smoothing_ms: Some(CONSONANT_SMOOTHING_MS),
        map: PolicyMap::Linear { from, to, unit: None },
        target: PolicyTarget { field: field.into(), panels: Some(vec![3]) },
        hysteresis_steps: Some(1.0),
        max_rate_hz: Some(50.0),
        range: None,
        band_hz: None,
        when: hissing(true),
        duck: None,
        motion: None,
        strike: None,
    };
    let level = CONSONANT_OWN_DB.map(|l| l - shift);
    let cons = PolicyInput::VoiceConsonantOwnDb;
    out.push(PolicyRule {
        hysteresis_steps: Some(2.0),
        max_rate_hz: Some(100.0),
        ..consonant("hiss_level".into(), cons, level, [0.0, HISS_VOLUME_MAX], "ch_volume")
    });
    for (k, spread) in (1..).zip(HISS_RESO_SPREAD) {
        out.push(consonant(format!("hiss_{k}"), PolicyInput::VoiceHfCentroidHz, HISS_CENTROID_HZ, HISS_RESO_KNOB.map(|r| r + spread), &format!("reso_{k}")));
    }
    out
}

/// The talkbox's hiss switch, on the consonant level against the singer's own loud level
/// (`HISS_OWN_SWITCH_DB`, moved down by `shift`), with Sing's let-go time. While it is on, RIGHT's
/// own keys, the ones the player holds, turn to noise: MG1 runs pink noise at 1.0 into their pitch
/// at 0.25, as Sing's and Voice mode's hiss do, on a sawtooth at 2' (`talkbox_hiss_patch`). It plays
/// no notes, so the talkbox still needs one MIDI channel, and the keys stay the player's. When it
/// lets go, RIGHT's own patch comes back.
fn talkbox_hiss(shift: f32) -> PolicySwitch {
    PolicySwitch {
        id: "hiss".into(),
        input: PolicyInput::VoiceConsonantOwnDb,
        smoothing_ms: Some(CONSONANT_SMOOTHING_MS),
        on_at: HISS_OWN_SWITCH_DB[0] - shift,
        off_at: HISS_OWN_SWITCH_DB[1] - shift,
        hold_ms: None,
        quiet_ms: None,
        release_ms: Some(SING_HISS_LET_GO_MS),
        patch: PartialSemanticPatch { panel_3: Some(talkbox_hiss_patch()), ..Default::default() },
        notes: None,
    }
}

/// What RIGHT's hiss sets on the held keys: the measured hiss's noise (MG1 pink noise at 1.0 into
/// the pitch at 0.25, `HISS_KEYS`) on a sawtooth at 2', an octave over the key held, so a chord
/// held around C5 sounds near C6, where the hiss keys sit at 4'. The noise on a chord this low is
/// not measured. The cutoff opens and RESONANCE INT stands at 1.0, where the hiss's resonator
/// ends were measured. Those two are in the patch, not in rules, so the switch puts back the
/// brightness and the breath RIGHT had: their readings can be absent after an "s" (before their
/// warm-up, or with no pitch), and a rule with nothing to read would leave RIGHT open and ringing.
fn talkbox_hiss_patch() -> PartialPanelParams {
    PartialPanelParams {
        cutoff: Some(1.0),
        reso_intensity: Some(1.0),
        sg_waveform: Some(crate::codec::SgWaveform::Sawtooth),
        scale: Some(crate::codec::OctaveFootage::Ft2),
        sg_mod_on: Some(true),
        mg1_waveform: Some(crate::codec::Mg1Waveform::PinkNoise),
        mg1_freq: Some(1.0),
        sg_mod_mg1: Some(0.25),
        ..Default::default()
    }
}

/// The keyboard's keys, MIDI: 49 keys, C3 to C7 (docs/hardware.md). The talkbox and Voice mode
/// read the register from the highest key held across them.
pub const KEYBOARD_MIDI: [f32; 2] = [48.0, 96.0];

/// The sung notes the talkbox and Voice mode listen to and do not play: Sing's gate, onset, move
/// and release, so a voice reads as the same notes in all three modes, moved down by the
/// sensitivity `s`.
fn listening(s: f32) -> SungNotes {
    SungNotes {
        voices: Vec::new(),
        transpose_semitones: None,
        on_level_dbfs: SING_ON_LEVEL_DBFS - s,
        change_cents: None,
        change_ms: None,
        onset_ms: None,
        release_ms: None,
        ornament_ms: None,
        centre_ms: None,
        velocity: None,
        pitch: None,
        key: None,
        meter: None,
        keys_first_ms: None,
    }
}

/// The expression the talkbox and Voice mode take from Sing, over the keys the player holds:
/// - `bright`: the cutoff on `tone` follows how much brighter the singer's own voice runs at the
///   level they sing now (`VoiceBrightDb`), on Sing's map;
/// - `vibrato`: FINE on `tone` carries the singer's vibrato and nothing else
///   (`VoiceWobbleCents`), so a straight tone leaves the keys straight and a glide or the
///   singer's intonation does not detune them;
/// - `register`: RESONANCE INT on `register` follows the highest key held across the keyboard,
///   on Sing's register map, so high chords ring more open and low ones darker;
/// - `breath`: RESONANCE INT on `breath` falls as the voice turns breathier than the singer's
///   own singing this run (`VoiceBreathiness`), on Sing's breath map.
fn expression(tone: impl Into<Vec<u8>> + Clone, register: impl Into<Vec<u8>>, breath: u8) -> Vec<PolicyRule> {
    let rule = |id: &str, input: PolicyInput, smoothing_ms: f32, from: [f32; 2], to: [f32; 2], field: &str, panels: Vec<u8>| PolicyRule {
        id: id.into(),
        input,
        smoothing_ms: Some(smoothing_ms),
        map: PolicyMap::Linear { from, to, unit: None },
        target: PolicyTarget { field: field.into(), panels: Some(panels) },
        hysteresis_steps: Some(1.0),
        max_rate_hz: Some(50.0),
        range: None,
        band_hz: None,
        when: None,
        duck: None,
        motion: None,
        strike: None,
    };
    vec![
        rule("bright", PolicyInput::VoiceBrightDb, 40.0, SING_BRIGHT_DB, SING_CUTOFF, "cutoff", tone.clone().into()),
        PolicyRule {
            max_rate_hz: Some(100.0),
            ..rule("vibrato", PolicyInput::VoiceWobbleCents, SING_BEND_SMOOTHING_MS, [-100.0, 100.0], [-100.0, 100.0], "fine_cents", tone.into())
        },
        rule("register", PolicyInput::KeyHighest, SING_REGISTER_SMOOTHING_MS, KEYBOARD_MIDI, SING_REGISTER_RESO, "reso_intensity", register.into()),
        rule("breath", PolicyInput::VoiceBreathiness, SING_AIR_SMOOTHING_MS, SING_BREATH_SPREADS, SING_AIR_RESO, "reso_intensity", vec![breath]),
    ]
}

/// The head switch on `VoiceHead`, standard deviations: on at the first, off at the second.
/// Replayed through Sing with each take its own fresh run and each singer left out of the line it
/// started from (2026-12-18, `reference/measured-response.md`, Head voice and fry: spectral tilt
/// and H1-A1), it was on for 45% of GTSinger's three English singers' falsetto and 2% of the same
/// phrases sung plain, and for 29% of VocalSet's breathy singing and 1 to 12% of its straight,
/// soft, loud and belted.
pub const VOICE_HEAD_SWITCH: [f32; 2] = [1.15, 0.25];
/// Smoothing on `VoiceHead` before the head switch reads it, ms: a register holds over a phrase,
/// and a tick's reading moves with each vowel.
pub const VOICE_HEAD_SMOOTHING_MS: f32 = 500.0;
/// The fry switch on `VoiceFry`, semitones under C3: on at the first (G2), off at the second.
/// Replayed the same way (the same record), it was on for 24% of VocalSet's fry and at most 0.6%
/// of any other class. VocalSet's fry is mostly sung at pitch, which this does not catch.
pub const VOICE_FRY_SWITCH: [f32; 2] = [5.0, 0.5];
/// Smoothing on `VoiceFry` before the fry switch reads it, ms.
pub const VOICE_FRY_SMOOTHING_MS: f32 = 400.0;
/// The least time either switch stays in a state, ms.
pub const VOICING_HOLD_MS: f32 = 100.0;
/// The fry growl: LEFT's MG1 at this rate, Hz, into its amplitude (AMP MOD ON), a pulse near
/// fry's own. MG1 is measured to 32.5 Hz at 0.6 and 93 at 0.7 (`curves::MG1_RATE`); the amplitude
/// path from MG1 is measured at 128 Hz (reference/measured-response.md, MG1 on LEFT's pitch). How
/// it sounds at this rate is a design guess until heard on the synth.
pub const FRY_MG1_HZ: f64 = 40.0;
/// AMP MOD depth for the growl: 0.5 read a first-harmonic AM index of 0.38 at 128 Hz.
pub const FRY_AMP_MOD: f32 = 0.5;

/// The register switches the three Stage modes share. `head` reads `VoiceHead` and while on sets
/// SG WAVE FORM to triangle on `head_panels`, the panels whose RESONANCE INT follows the register:
/// triangle is this unit's purest wave (h2 13.4 dB and h3 32.8 dB under h1, `codec`), so a
/// falsetto plays a purer tone with less for the resonators to ring on. `fry` reads `VoiceFry` and
/// while on turns on LEFT's AMP MOD with MG1 at `FRY_MG1_HZ`, a growl. A mode that keeps the AM
/// depth in its own setup (`fry_depth_in_setup`) leaves it and MG1's wave out of the switch, which
/// saves two CCs a tick; otherwise the switch sets both, so the growl does not hang on the
/// player's own patch. While off, each puts back what it found.
fn voicing_switches(head_panels: &[u8], fry_depth_in_setup: bool) -> Vec<PolicySwitch> {
    let tri = || Some(PartialPanelParams { sg_waveform: Some(crate::codec::SgWaveform::Triangle), ..Default::default() });
    let growl = PartialPanelParams {
        amp_mod_on: Some(true),
        mg1_freq: Some(curves::MG1_RATE.inverse(FRY_MG1_HZ).knob as f32),
        amp_mod: (!fry_depth_in_setup).then_some(FRY_AMP_MOD),
        mg1_waveform: (!fry_depth_in_setup).then_some(crate::codec::Mg1Waveform::Triangle),
        ..Default::default()
    };
    vec![
        PolicySwitch {
            id: "head".into(),
            input: PolicyInput::VoiceHead,
            smoothing_ms: Some(VOICE_HEAD_SMOOTHING_MS),
            on_at: VOICE_HEAD_SWITCH[0],
            off_at: VOICE_HEAD_SWITCH[1],
            hold_ms: Some(VOICING_HOLD_MS),
            quiet_ms: None,
            release_ms: None,
            patch: PartialSemanticPatch {
                panel_1: if head_panels.contains(&1) { tri() } else { None },
                panel_2: if head_panels.contains(&2) { tri() } else { None },
                panel_3: if head_panels.contains(&3) { tri() } else { None },
                ..Default::default()
            },
            notes: None,
        },
        PolicySwitch {
            id: "fry".into(),
            input: PolicyInput::VoiceFry,
            smoothing_ms: Some(VOICE_FRY_SMOOTHING_MS),
            on_at: VOICE_FRY_SWITCH[0],
            off_at: VOICE_FRY_SWITCH[1],
            hold_ms: Some(VOICING_HOLD_MS),
            quiet_ms: None,
            release_ms: None,
            patch: PartialSemanticPatch { panel_1: Some(growl), ..Default::default() },
            notes: None,
        },
    ]
}

/// How far the window's sensitivity control shifts a level map, dB. Positive hears a quieter
/// voice: the voice gate, the note gate and the level ranges move down by it, but for Sing's
/// volume maps, which its note gate moves (`sing_mode`).
pub const SENSITIVITY_DB: (f32, f32) = (-12.0, 12.0);
/// The voice gate that suited a normal speaking voice on the SM7dB on 2026-12-11, dBFS, at a
/// sensitivity of 0.
pub const SM7DB_GATE_DBFS: f32 = -48.0;

/// The keys Talkbox copies from LEFT so `panels` panels play them (1 to 3, clamped): none for
/// LEFT alone, CENTER for two, CENTER and RIGHT for three. On a multi-channel synth only; in
/// single-channel mode the keyboard plays every panel. Without the copies, a multi-channel synth
/// sounds LEFT alone and the breath move on RIGHT and the register move on CENTER fall on panels
/// that play nothing.
pub fn talkbox_mirror(panels: u8) -> Option<MirrorKeys> {
    let panels: Vec<u8> = (2..=panels.clamp(1, 3)).collect();
    (!panels.is_empty()).then_some(MirrorKeys { panels, velocity: None, multi_channel_only: Some(true) })
}

/// How far the Talkbox's and Voice mode's maps against the singer's own loud level move down at
/// `sensitivity_db`: none at the window's start, `STAGE_SENSITIVITY_DB`, where they were read, so
/// the slider still opens the panels for a softer part of the voice as it rises.
fn own_shift(sensitivity_db: f32) -> f32 {
    sensitivity_db - STAGE_SENSITIVITY_DB
}

/// The duck on the tone panels under an "s" (`VOICE_DUCK_OWN_DB`), moved down by `shift`.
fn consonant_duck(shift: f32) -> PolicyDuck {
    PolicyDuck {
        input: PolicyInput::VoiceConsonantOwnDb,
        from: VOICE_DUCK_OWN_DB.map(|l| l - shift),
        attack_ms: Some(VOICE_DUCK_ATTACK_MS),
        release_ms: Some(VOICE_DUCK_RELEASE_MS),
    }
}

/// The talkbox with its voice gate at the SM7dB's, and its level maps, moved down by
/// `sensitivity_db` (held inside `SENSITIVITY_DB`), as the window starts it.
pub fn talkbox_at(sensitivity_db: f32) -> PolicySpec {
    let s = sensitivity_db.clamp(SENSITIVITY_DB.0, SENSITIVITY_DB.1);
    let shift = own_shift(s);
    let mut spec = talkbox();
    spec.voice_gate_dbfs = Some(SM7DB_GATE_DBFS - s);
    for r in spec.rules.iter_mut() {
        if let PolicyMap::Linear { from, .. } = &mut r.map {
            match r.id.as_str() {
                "level" | "level_right" => *from = TALKBOX_LEVEL_OWN_DB.map(|l| l - shift),
                "hiss_level" => *from = CONSONANT_OWN_DB.map(|l| l - shift),
                _ => {}
            }
        }
        if r.duck.is_some() {
            r.duck = Some(consonant_duck(shift));
        }
    }
    // The hiss moves with the sensitivity; the register switches read the voice against itself
    // and stay as talkbox() set them.
    for sw in spec.switches.iter_mut().filter(|sw| sw.id == "hiss") {
        *sw = talkbox_hiss(shift);
    }
    spec.sung_notes = Some(listening(s));
    // The slider is the mic's: the keys speak as loud wherever it stands.
    spec.key_voice = Some(KeyVoice { level_db: Some(-shift), consonants: None });
    spec
}

/// The talkbox's level map onto each volume, dB against the singer's own loud level
/// (`VoiceLevelOwnDb`). On the absolute map it replaces, -48 to -30 dBFS less the sensitivity, 180
/// spoken GTSinger clips held the volume at its top for 88% of their voiced ticks and open for 33%
/// of their silent ones; on this one 13% and 4% (2026-12-18).
pub const TALKBOX_LEVEL_OWN_DB: [f32; 2] = [-24.0, 0.0];
/// Voice mode's band maps, dB against the singer's own loud level (`VoiceBandOwnDb`): LEFT's, then
/// CENTER's, lower because the second formant's band carries less.
pub const VOICE_BAND_OWN_DB: [[f32; 2]; 2] = [[-23.0, -1.0], [-34.0, -10.0]];
/// The consonant level onto RIGHT's volume, dB against the singer's own loud level
/// (`VoiceConsonantOwnDb`).
pub const CONSONANT_OWN_DB: [f32; 2] = [-44.0, -20.0];
/// Where the talkbox's hiss turns on and off on the same reading. At the window's start these fall
/// within 2 dB of Sing's -62 and -66 dBFS on a voice whose loud level is -24 dBFS.
pub const HISS_OWN_SWITCH_DB: [f32; 2] = [-40.0, -44.0];
/// The duck on the tone panels, on the same reading: whole at -40, 0 at -36.
pub const VOICE_DUCK_OWN_DB: [f32; 2] = [-40.0, -36.0];
/// Voice mode's two vowel bands, Hz: LEFT and CENTER. A design split: F1 of most vowels sits in
/// the first, F2 in the second. RIGHT reads the consonant level instead.
pub const VOICE_BANDS_HZ: [[f32; 2]; 2] = [[250.0, 900.0], [900.0, 3000.0]];
/// Sing's consonant level map at sensitivity 0, dBFS, onto RIGHT's volume, from the SM7dB takes of
/// 2026-12-11 (`LiveVoiceFrame::consonant_dbfs`): the v2 "s" frames read -43.8, -37.3 and -33.5 at
/// their 5th, 50th and 95th percentiles; the voiced frames of v1 and v2 read -72.1 and -74.0 at
/// their 95th, and every frame of both takes under half its power above 2 kHz (3465, the "s"
/// tails among them) -59.3 at its 99th. From -56, 11 dB over the loudest voiced frame of v1
/// (-67.1), to -38, under the "s" median, so a held "s" opens RIGHT fully.
pub const CONSONANT_LEVELS_DBFS: [f32; 2] = [-56.0, -38.0];
/// Smoothing on the consonant level, ms: as the talkbox's level, 5 ms, the setting measured at 29
/// ms median end to end on 2026-12-11.
pub const CONSONANT_SMOOTHING_MS: f32 = 5.0;
/// Sing's duck on LEFT and CENTER, consonant level at sensitivity 0, dBFS: their volumes pass whole
/// at -56, where RIGHT starts to open, and fall to 0 at -52, under a quarter of RIGHT's travel.
/// The CC counts here are from RIGHT's first ceiling of 64 CC and CENTER's first map, -45 to -31.
/// Chosen on 2026-12-11 by replaying takes paired_A, paired_B and paired_C2 through the reader and
/// the runner: with no duck, CENTER stayed open on 591 of the 1312 ticks RIGHT was open in
/// paired_B, mostly on "sh" (its 900 to 3000 Hz band read up to -31 dBFS there, over CENTER's
/// -45 floor), and on 96 of 416 in paired_C2; with this duck and its release 6 and 47, every one
/// with RIGHT at 1 to 14 CC. Every opening had LEFT and CENTER at 2 CC or under within 2 ticks.
/// From -56 to -50 (35 ms release) left 5 ticks in paired_C2 with RIGHT at 16 to 21 CC and CENTER
/// at 3 to 12.
pub const VOICE_DUCK_DBFS: [f32; 2] = [-56.0, -52.0];
/// The duck's attack, ms: under one 10 ms tick, so the vowels go when RIGHT comes.
pub const VOICE_DUCK_ATTACK_MS: f32 = 5.0;
/// The duck's release, ms. RIGHT itself closes some 17 ms after an "s" ends (the spectrum's lag
/// and its smoothing), so the release has under 25 ms left of a 40 ms return: at 35 ms the
/// synthetic "ah" after an "s" came back 47 ms after it, at 25 ms in 37.5. In the replays of
/// paired_A, paired_B and paired_C2, LEFT and CENTER were back within 2 CC of the volumes with no
/// duck 0 to 20 ms after RIGHT closed (0 to 30 at 35 ms), the "i" of "sister" included.
pub const VOICE_DUCK_RELEASE_MS: f32 = 25.0;
/// The three resonators of a panel follow its formant at these multiples: spread a little, about
/// three semitones either side, around the formant. A design choice.
pub const VOICE_SPREAD: [f32; 3] = [0.85, 1.0, 1.18];
/// The hiss: keys held on RIGHT for the whole run, measured on 2026-12-11 as the flattest noise
/// this unit makes (sawtooth 4', cutoff 1.0, MG1 pink noise at 1.0 into the pitch at 0.25:
/// spectral flatness 0.22 to 0.24 from 0.5 to 12 kHz over keys 84 to 95).
pub const HISS_KEYS: std::ops::RangeInclusive<u8> = 84..=95;
/// Where the HF centroid puts RIGHT's resonators: an "s" near the top, an "sh" near the bottom.
/// The knob ends were measured on the 12-key pink hiss with RESONANCE INT 1.0 on 2026-12-11
/// (about 0.92 gave a centroid of 5.9 kHz, an "s"; about 0.72 gave 2.2 kHz, an "sh"). The
/// centroid range they map from is a design guess for a voice; the SM7dB "s" of take v2 read
/// 6 to 9 kHz, past its top, so an "s" sits at the top knob.
pub const HISS_CENTROID_HZ: [f32; 2] = [3500.0, 6500.0];
pub const HISS_RESO_KNOB: [f32; 2] = [0.72, 0.92];
/// The measured spread around the middle band on the "s": 0.94 and 0.90.
pub const HISS_RESO_SPREAD: [f32; 3] = [0.02, 0.0, -0.02];
/// RIGHT's volume ceiling, knob units. First a guess (twelve keys read 11 dB louder than one and
/// RESONANCE INT 1.0 adds about 14 dB, so the hiss got a lower ceiling than the voiced 0.79);
/// take v2 of 2026-12-11 measured the hiss at a ceiling of 0.5 at -32 to -36 dBFS on the synth's
/// output. A live take of 2026-12-17 put it at a median of -23.0 dBFS there, 15 dB over the vowels
/// of the same take (-38.5, one key held on a plain sawtooth), so the ceiling came down to 0.3,
/// which the mixer volume law puts about 12 dB lower.
pub const HISS_VOLUME_MAX: f32 = 0.3;

/// Voice mode: LEFT and CENTER as a two-band vocoder on the synth's own sound, and RIGHT as an
/// always-armed consonant layer. Keys held on the keyboard are mirrored to CENTER. LEFT's
/// resonators cluster on F1 and CENTER's on F2, and each one's volume follows the voice's level
/// in its band (`VOICE_BANDS_HZ`). The setup sets RIGHT once to the measured hiss with its volume
/// at 0, and the run holds the cluster 84 to 95 on RIGHT from 20 ms in to its stop; RIGHT's volume
/// follows the consonant level (`PolicyInput::VoiceConsonantOwnDb`) through 5 ms of smoothing, so
/// an "s" reaches the sound as one volume CC, as the talkbox's level does, and its resonators
/// follow the HF centroid. On a vowel the consonant level sits far under RIGHT's map. LEFT's and
/// CENTER's volumes are ducked by the same consonant level (`VOICE_DUCK_OWN_DB`, a 5 ms attack and
/// a 25 ms release), so as RIGHT opens they go to 0 and an "s" or "sh" replaces the tone instead
/// of layering over it. The layers take turns through two continuous maps, with no switch to
/// chatter. `sensitivity_db` shifts every level map, the duck and the gate down. LEFT and CENTER
/// take the talkbox's expression (`expression`): the cutoff and FINE on both, the register from
/// the keys on LEFT, the breath on CENTER.
///
/// What is measured: the hiss settings and keys, the resonator knob ends for "s" and "sh", and
/// the band, consonant and duck maps, read from the SM7dB takes of 2026-12-11. What is a design guess:
/// the band edges, the formant spread, the HF centroid range, and how far the maps hold for
/// another voice, mic or room.
pub fn voice_mode(sensitivity_db: f32) -> PolicySpec {
    let s = sensitivity_db.clamp(SENSITIVITY_DB.0, SENSITIVITY_DB.1);
    let shift = own_shift(s);
    let rule = |id: String, input: PolicyInput, map: PolicyMap, field: &str, panel: u8| PolicyRule {
        id,
        input,
        smoothing_ms: Some(8.0),
        map,
        target: PolicyTarget { field: field.into(), panels: Some(vec![panel]) },
        hysteresis_steps: Some(1.0),
        max_rate_hz: Some(50.0),
        range: None,
        band_hz: None,
        when: None,
        duck: None,
        motion: None,
        strike: None,
    };
    let mut rules = Vec::new();
    for (panel, (name, input)) in [("f1", PolicyInput::VoiceF1Hz), ("f2", PolicyInput::VoiceF2Hz)].into_iter().enumerate() {
        for (band, scale) in VOICE_SPREAD.into_iter().enumerate() {
            rules.push(rule(format!("p{}_{name}_{}", panel + 1, band + 1), input, PolicyMap::Follow { scale: Some(scale) }, ["reso_1", "reso_2", "reso_3"][band], panel as u8 + 1));
        }
    }
    for (band, spread) in HISS_RESO_SPREAD.into_iter().enumerate() {
        let to = [HISS_RESO_KNOB[0] + spread, HISS_RESO_KNOB[1] + spread];
        rules.push(rule(format!("p3_hiss_{}", band + 1), PolicyInput::VoiceHfCentroidHz, PolicyMap::Linear { from: HISS_CENTROID_HZ, to, unit: None }, ["reso_1", "reso_2", "reso_3"][band], 3));
    }
    let volume = |id: &str, input: PolicyInput, [lo, hi]: [f32; 2], panel: u8, top: f32| {
        let mut r = rule(id.into(), input, PolicyMap::Linear { from: [lo - shift, hi - shift], to: [0.0, top], unit: None }, "ch_volume", panel);
        r.smoothing_ms = Some(5.0);
        r.hysteresis_steps = Some(2.0);
        r.max_rate_hz = Some(100.0);
        r
    };
    for (panel, id) in ["p1_level", "p2_level"].into_iter().enumerate() {
        let band = PolicyRule {
            band_hz: Some(VOICE_BANDS_HZ[panel]),
            duck: Some(consonant_duck(shift)),
            ..volume(id, PolicyInput::VoiceBandOwnDb, VOICE_BAND_OWN_DB[panel], panel as u8 + 1, 100.0 / 127.0)
        };
        rules.push(band);
    }
    let consonant = volume("p3_consonant", PolicyInput::VoiceConsonantOwnDb, CONSONANT_OWN_DB, 3, HISS_VOLUME_MAX);
    rules.push(PolicyRule { smoothing_ms: Some(CONSONANT_SMOOTHING_MS), ..consonant });
    // The tone panels take Sing's expression; RIGHT stays the hiss.
    rules.extend(expression([1, 2], [1], 2));
    let hiss = PartialPanelParams {
        sg_waveform: Some(crate::codec::SgWaveform::Sawtooth),
        scale: Some(crate::codec::OctaveFootage::Ft4),
        cutoff: Some(1.0),
        mg1_waveform: Some(crate::codec::Mg1Waveform::PinkNoise),
        mg1_freq: Some(1.0),
        sg_mod_on: Some(true),
        sg_mod_mg1: Some(0.25),
        reso_intensity: Some(1.0),
        ..Default::default()
    };
    PolicySpec {
        name: "voice".into(),
        description: Some(
            "Voice mode: play keys and speak or sing. LEFT and CENTER follow the voice's low and middle bands, with \
             their resonators on F1 and F2; RIGHT holds a hiss, silent until an \"s\" or \"sh\" opens it, and \
             LEFT and CENTER dip while it is open."
                .into(),
        ),
        voice_gate_dbfs: Some(SM7DB_GATE_DBFS - s),
        setup: Some(PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { reso_intensity: Some(0.85), ..Default::default() }),
            panel_3: Some(hiss),
            mixer: Some(crate::semantic::PartialMixerParams { ch3_volume: Some(0.0), ..Default::default() }),
            ..Default::default()
        }),
        rules,
        mirror_keys: Some(MirrorKeys { panels: vec![2], velocity: None, multi_channel_only: None }),
        switches: voicing_switches(&[1], false),
        held_notes: Some(SwitchNotes { panel: 3, keys: HISS_KEYS.collect(), velocity: None }),
        sung_notes: Some(listening(s)),
        panel_detune_cents: None,
        vocoder: false,
        vocoder_voice: None,
        sloppy: None,
        character: None,
        key_voice: Some(KeyVoice { level_db: Some(-shift), consonants: Some(VOICE_KEY_CONSONANTS) }),
        phrase: None,
        gesture: None,
    }
}

/// How many of Voice mode's presses begin with an "s" or "sh", on RIGHT's hiss: one in three. A
/// design choice.
pub const VOICE_KEY_CONSONANTS: f32 = 1.0 / 3.0;

/// Sing mode's chord: semitones above the sung root on LEFT, CENTER and RIGHT (root, fifth, the
/// major third an octave up).
pub const SING_INTERVALS: [u8; 3] = [0, 7, 16];
/// Each panel's pots for a pure triad, cents from equal temperament: 0 on the root; 3/2 is
/// 701.955 cents, 1.955 over the tempered fifth's 700; 5/2 is 1586.314, 13.686 under 1600. Every
/// pot of a panel takes its panel's value, so the chord is pure on any root.
pub const SING_DETUNE_CENTS: [f32; 3] = [0.0, 1.955, -13.686];
/// CENTER's and RIGHT's FINE at the sung pitch, cents: a slow chorus against LEFT, two of FINE's
/// steps.
pub const SING_CHORUS_CENTS: [f32; 3] = [0.0, 3.0, -3.0];
/// Smoothing on the bend, ms. Two live takes of 2026-12-17 replayed through this mode stood a
/// median of 7 and 3 cents from the voice at 10 ms, 14 and 7 at 20, 25 and 12 at 40; the bare
/// key stood 57 and 38.
pub const SING_BEND_SMOOTHING_MS: f32 = 10.0;
/// Semitones added to the sung pitch: the panels play at 8', which sounds an octave under the
/// key (`codec::OctaveFootage`, measured on the FS), so the root sounds at the sung pitch.
pub const SING_TRANSPOSE: i8 = 12;
/// The level a note needs to start at sensitivity 0, dBFS; the window's sensitivity moves it down,
/// so at the default +6 dB it is -48, and Sing's volumes move with it while their maps stay
/// (`sing_mode`). From the SM7dB takes of 2026-12-11 replayed through the live reader and this
/// mode: the sung vowels' 20 ms level read -46 to -35 dBFS at their 5th percentile (paired_C2,
/// paired_D, paired_A, v1). With the gate 6 dB lower, the speech of paired_C2 started one note
/// where the offline reference found no voice; 6 dB higher, it started 16 notes, not 21, and the
/// other three takes the same number.
pub const SING_ON_LEVEL_DBFS: f32 = -42.0;
/// Default onset, ms. The live pitch first read within 8 ms (90th percentile) of a sung onset
/// and stood within 50 cents of the offline reference for three ticks 35 to 55 ms (median) after
/// it on the 2026-12-11 takes. Replayed through this mode at +6 dB, an onset of 10 ms started 4
/// notes where the reference found no voice (v1 at 13.71 s: two ticks at MIDI 64.2 in the breath
/// before a D3), 20 ms one, 30 ms none but 6 fewer notes started in all; 20 ms holds the pitch
/// still for three ticks.
pub const SING_ONSET_MS: f32 = 20.0;
/// Default move threshold, cents from the key sounding. The live pitch stood 3.3 to 9.1 cents
/// (standard deviation) from the offline reference on held vowels of the 2026-12-11 takes, and
/// moved 12 to 28 cents tick to tick at its 99th percentile; 70 keeps a vibrato of +/-30 cents
/// centred on a key, with that jitter, under the threshold, 20 cents past the half-way point
/// between two keys.
pub const SING_CHANGE_CENTS: f32 = 70.0;
/// Default move time, ms: a vibrato of +/-30 cents at 5 Hz centred 45 cents from a key stands
/// past 70 cents for 37 ms of each 200 ms cycle, under this. At 40 ms (`SING_QUICK_MS`) a chord
/// chased every slide: two live takes of 2026-12-17 replayed through this mode started or moved
/// 6.1 and 3.4 chords per second of sound, and 2.8 and 1.2 with 80 here and a 150 ms release.
pub const SING_CHANGE_MS: f32 = 80.0;
/// Default release, ms: a consonant inside a line no longer restarts the chord. The same two live
/// takes started 52 and 53 chords from silence with 40 ms, and 16 and 11 with 150. After a note
/// under 250 ms the volumes follow the voice down at once, so the chord is not heard to hang on;
/// after a longer one they hold through it and the release (`VoiceLevelHeldDbfs`).
pub const SING_RELEASE_MS: f32 = 150.0;
/// The move time and the release of `SingChords::Quick`, ms. 40 holds a note through the one-tick
/// dropouts inside the sung vowels of the 2026-12-11 takes.
pub const SING_QUICK_MS: f32 = 40.0;
/// Default ornament time, ms (`SungNotes::ornament_ms`): a move this soon after the voice's last
/// one holds the chord. VocalSet's fast scales, replayed through Sing (2026-12-17, 391 clips),
/// held their notes a median of 180 ms (the offline tracker's notes) and Steady moved LEFT after
/// a median of 170 ms; the slow scales' Steady notes ran a median of 470. At 200 the fast scales'
/// chord moves fell from 4.06 to 2.58 a second of sound and the trills' (95 clips) from 1.92 to
/// 1.59, while the slow scales' fell from 1.98 to 1.93 and their held notes (400 ms or more)
/// still reached their chord a median of 100 ms in. At 250 the fast scales fell to 1.97, but their
/// held notes waited 285 ms for the chord against 110; at 150 they kept 3.89.
pub const SING_ORNAMENT_MS: f32 = 200.0;
/// Default vibrato window, ms (`SungNotes::centre_ms`): one cycle of VocalSet's median vibrato
/// (5.4 Hz, 185 ms), so its median sits on the note the vibrato swings about. Three messa di voce
/// clips that moved the synth's chord 134 times in 9 notes on 2026-12-18, replayed offline through
/// Steady at +6 dB, moved it 44 times before and 22 with this; five long tones 38 and 26 in 17.
/// Over VocalSet the long tones fell from 0.79 moves a second of sound to 0.55, and the slow
/// scales' long notes reached their chord a median of 110 ms in against 100, on 2% fewer notes.
/// Asking the median to stand 80 or 90 cents from the key cost 6% and 11% of those notes.
pub const SING_CENTRE_MS: f32 = 200.0;
/// The hiss in Sing: the twelve keys RIGHT holds during an "s". At the 8' Sing plays at, with the
/// PWM wave, they read a centroid of 5352 Hz and a flatness of 0.50 on 2026-12-17, against 5812 Hz
/// and 0.43 for Voice's own hiss (sawtooth, 4') in the same series.
pub const SING_HISS_KEYS: std::ops::RangeInclusive<u8> = 85..=96;
/// Where the hiss takes RIGHT and gives it back, consonant level at sensitivity 0, dBFS: on at the
/// foot of `CONSONANT_LEVELS_DBFS`, where its volume starts to open, so no change of patch is heard
/// in the tone, and off 4 dB under.
pub const SING_HISS_SWITCH_DBFS: [f32; 2] = [-56.0, -60.0];
/// How long RIGHT stays a hiss once its keys are let go, ms. Its release knob stands at
/// `SING_HISS_RELEASE` by then, which dies away in under 30 ms (`curves::EM_RELEASE`); without the
/// wait the twelve keys ring on as a cluster at the chord's own release.
pub const SING_HISS_LET_GO_MS: f32 = 40.0;
pub const SING_HISS_RELEASE: f32 = 0.1;
/// Each panel's attack and the release on a held note, knob units: LEFT speaks first and the other
/// two swell in behind it; the release lets a moved chord overlap the next. Kept by ear on
/// 2026-12-17.
pub const SING_ATTACK: [f32; 3] = [0.25, 0.5, 0.55];
pub const SING_RELEASE: f32 = 0.55;
/// A short note's release, knob units: 40 ms to -40 dB (`curves::EM_RELEASE`).
pub const SING_SHORT_RELEASE: f32 = 0.2;
/// The last note's length that maps to a short note and to a held one, ms (`VoiceNoteMs`): at or
/// under the first, LEFT and CENTER start at once and stop in 40 ms; at or over the second they
/// swell and ring as a held note does. Two sung takes of 2026-12-17, sung smooth and replayed
/// through this mode, held 35 notes of 290 ms to 8.8 s, 6 of them under 500 ms. A design guess
/// until a take sung short is measured.
pub const SING_NOTE_MS: [f32; 2] = [250.0, 600.0];
/// How long a note must be sung straight before the chord takes on its own vibrato, ms
/// (`VoiceStraightMs`): none at the first, all of `SING_VIBRATO_STEPS` from the second.
pub const SING_STRAIGHT_MS: [f32; 2] = [500.0, 700.0];
/// The chord's own vibrato depth on LEFT and CENTER, `sg_mod_mg1` in 7-bit steps: the smallest
/// step that bends either pitch at all (CENTER's step 1 is in its dead zone), so the vibrato
/// cannot be shallower. What the steps give was read twice, one panel at a time with MG1 triangle
/// at 0.4: +/-4 and +/-3 cents at F5 and B4 at 4' (2026-12-08, `curves::SG_MG1_DEPTH`), and 20 and
/// 13 cents peak to peak at C3, about +/-10 and +/-6.5, with the tracker reading 3 at rest
/// (2026-12-18). The two readings are 2.5 times apart and not yet reconciled.
pub const SING_VIBRATO_STEPS: [u8; 2] = [1, 2];
/// The vibrato's rate on LEFT and CENTER, Hz, through `curves::MG1_RATE`. A design guess, to be
/// kept or changed by ear; MG1 at 0.4 read 4.5 Hz on 2026-12-18.
pub const SING_VIBRATO_HZ: [f64; 2] = [4.0, 4.8];
/// The release's reach, `VoiceRingMs` to knob units: a note of 250 ms or under stops in 40 ms
/// (`SING_SHORT_RELEASE`), one of 1200 ms or over rings 650 ms to -40 dB (0.7 on
/// `curves::EM_RELEASE`), knob in a line between them. A design guess until heard on the synth:
/// replayed offline, the 2026-12-17 takes set it at the ring on 30 of 91 note-offs and short on 13.
pub const SING_RING_MS: [f32; 2] = [250.0, 1200.0];
pub const SING_RING_RELEASE: f32 = 0.7;
/// RESONANCE INT on LEFT and CENTER at the bottom and the top of the singer's range, as
/// `VoiceSungRegister` learns it from the run. The range is not fixed: over the VocalSet Standard
/// scales and arpeggios (2026-12-17, replayed offline) the bass m8 sang notes 41 to 60 and the
/// sopranos 60 to 75 or 78 (5th to 95th percentile), and a fixed A2 to G sharp 4 would hold every
/// soprano note over 68 at the top. The note is read, not the raw pitch: on the live take
/// `sing_cmaj_live_20261217_mic.wav` the raw pitch smoothed over `SING_REGISTER_SMOOTHING_MS`
/// stood over 3 semitones from the note sounding on 655 of 2666 ticks; on 320 of them the reading
/// itself stood over 9 semitones off, an octave misread, and 291 came within 200 ms of a new note.
/// The measured boost is
/// +2 dB at 0.5, +9 at 0.75, +13 at 0.9 and +15 at 1.0; 0.7 and 0.95 themselves are not measured,
/// and nor is how far the change reads on the synth's output (the probe in
/// docs/tools/voice-and-stage.md, Sing mode, Register). The middle of the range sits at 0.825,
/// near the setup's 0.85. LEFT's PEAK stays at 0.4 or under, so the speaker saver is not reached.
pub const SING_REGISTER_RESO: [f32; 2] = [0.7, 0.95];
/// Smoothing on the register, ms: a move to the next note glides the vowel over about this long
/// instead of stepping it. A design guess.
pub const SING_REGISTER_SMOOTHING_MS: f32 = 120.0;
/// The breathiness (`VoiceBreathiness`, interquartile ranges over the singer's own) that leaves
/// RIGHT's RESONANCE INT at rest, and the breathiness that takes it all the way down. Over
/// GTSinger's three English singers and VocalSet's 20, breathy against plain scales, arpeggios and
/// phrases, each singer's files in one run through the live reader (2026-12-17), the reading
/// smoothed 150 ms had a plain median of -0.88 to -0.02 and a breathy median of 0.53 to 2.71
/// (GTSinger 0.59 to 0.86). So 0.5 keeps most plain singing at rest and 2 is about VocalSet's
/// breathy median. Replayed through Sing so, RIGHT read a mean CC of 96.5 to 98.8 on GTSinger's
/// breathy phrases against 104.5 to 107.4 on the plain ones (108 at rest), and 67.0 to 94.1
/// against 101.0 to 106.3 on VocalSet's.
pub const SING_BREATH_SPREADS: [f32; 2] = [0.5, 2.0];
/// How many sung readings `VoiceBreathiness` waits for before it reads: a second of notes, so the
/// median it reads against is the singer's and not their first vowel's. A design value.
pub const SUNG_BREATH_WARMUP: u32 = 100;
/// The narrowest interquartile ranges `VoiceBreathiness` divides by, of the breath reading (dB)
/// and of the cepstral peak prominence (dB): under every singer's measured on GTSinger and
/// VocalSet (2026-12-17: breath 7.7 to 15.8, cepstral peak 1.40 to 3.18), so they hold only while
/// the first readings sit on one vowel. A design value.
pub const SUNG_BREATH_MIN_IQR: [f64; 2] = [3.0, 0.5];
/// The bins `VoiceBreathiness` counts the breath reading in, dB: low, high, width. The live
/// reader read -51.7 to 29.0 over GTSinger's and VocalSet's breathy and plain singing.
pub const SUNG_BREATH_AIR_BINS: [f64; 3] = [-80.0, 40.0, 0.25];
/// The bins it counts the cepstral peak prominence in, dB: low, high, width. It read -0.75 to
/// 11.5 over the same singing.
pub const SUNG_BREATH_CPP_BINS: [f64; 3] = [-4.0, 16.0, 0.025];
/// RIGHT's RESONANCE INT at rest (Sing's setup) and with the voice fully breathy. The boost is
/// measured at +9 dB at 0.75, +13 at 0.9 and +2 at 0.5, so a breathy voice takes RIGHT's vowel
/// from between +9 and +13 dB of boost down to +2; 0.85 itself is not a measured point.
pub const SING_AIR_RESO: [f32; 2] = [0.85, 0.5];
/// Smoothing on the breath, ms. The reading's spread on the live takes is the vowels and notes,
/// not tick to tick noise: from 10 to 250 ms of smoothing its 10th to 90th percentile only went
/// from -13.3 to 0.1 dB to -12.2 to -0.3. 150 ms follows a phrase without chasing each tick.
pub const SING_AIR_SMOOTHING_MS: f32 = 150.0;
/// The swing of the voice's own brightening (`VoiceBrightDb`) that takes every panel's cutoff
/// across `SING_CUTOFF`, dB either side of the singer's mean. Through a VocalSet swell the men's
/// upper-harmonic weight rose 13.6 dB at the median from 20 dB under the swell's peak level to
/// the peak, the women's 10.7, so 16 dB covers a swell from 20 dB under. A design value.
pub const SING_BRIGHT_DB: [f32; 2] = [-8.0, 8.0];
/// LEFT's volume map, dB against the singer's own loud level (`VoiceLevelHeldOwnDb`): it opens
/// 24 dB under and reaches CC 100 at the loud level. On the fixed map it had before (full at
/// -38 dBFS at the window's +6 dB) LEFT stood at its top for a median 0.8 of the sounding time
/// of VocalSet's messa di voce, 0.4 on this one. A design value.
pub const SING_LEAD_DB: [f32; 2] = [-24.0, 0.0];
/// CENTER's and RIGHT's volume map, dB against the same loud level (`VoiceLevelLineOwnDb`): they
/// swell in from 18 dB under to 0.68 at it, the span the fixed map had. VocalSet's messa di voce
/// clips stand a median 14 dB between their median and 95th percentile sounding level. A design
/// value.
pub const SING_BLOOM_DB: [f32; 2] = [-18.0, 0.0];
/// The cutoff knob at either end of `SING_BRIGHT_DB`, the range the level map had before.
pub const SING_CUTOFF: [f32; 2] = [0.36, 0.72];

/// Sing mode: sing a melody and the synth plays it as a just-intonation triad, with no key held.
/// The sung pitch rounded to a key plays the root on LEFT, the fifth on CENTER and the third an
/// octave up on RIGHT (`SungNotes`, `SING_INTERVALS`), each panel's pots detuned by one constant
/// for the run (`SING_DETUNE_CENTS`) so the triad is pure on any root. Over that the voice shapes
/// it: its distance from the key bends FINE on every panel, so vibrato, slides and intonation
/// carry over; its formants set the resonators; its level opens LEFT first and CENTER and RIGHT as
/// it gets louder, so soft singing is one line and loud a chord; the cutoff opens as far as this
/// singer's own voice brightens at that level (`VoiceBrightDb`, `SING_BRIGHT_DB`); its 2 to 5
/// kHz band raises LEFT's PEAK; where it sits in the range sung so far (`VoiceSungRegister`) sets
/// LEFT's and CENTER's RESONANCE INT, so high notes ring more open and low ones darker.
/// `sensitivity_db` moves the note gate, the voice gate, the levels the hiss and the duck read and
/// the map from the 2 to 5 kHz band onto LEFT's PEAK down, so LEFT still brightens as it rises once
/// the volumes have stopped. The volumes read the voice against its own loud level and their maps
/// stay where they are: that loud level never falls under the note gate plus
/// `SUNG_LOUD_OVER_GATE_DB`, so the sensitivity moves them through it. Moved as well, the way
/// Talkbox and Voice mode move theirs, they would count it twice, and at -12 dB CENTER and RIGHT,
/// opening from 0 dB up, would stay shut.
///
/// An "s", an "sh" or a breath taken with most of its power high borrows RIGHT: the switch `hiss`
/// turns its third into voice mode's noise for as long as the consonant level lasts, its volume and
/// resonators following the breath, while LEFT and CENTER duck as they do there. The third comes
/// back with the voice. All three panels play the chord, so a held note carries no breath of its
/// own: noise into the pitch of the third moved its bands above 1 kHz by 1 dB at most (0.03 against
/// 0.25 of MG1 depth, 2026-12-17).
///
/// LEFT and CENTER are sawtooth and RIGHT is PWM with MG2 at 0.03 for ensemble motion, all at 8'.
/// The resonators start on "ah". LEFT speaks first (attack 0.25) and the other two swell in behind
/// it (0.5 and 0.55); the release of 0.55 lets a moved chord overlap the next. Sung short, LEFT and
/// CENTER start at once and stop in 40 ms: their attack and release follow the last note's length
/// (`VoiceNoteMs`, `SING_NOTE_MS`), so a run of short notes is played short from its second note,
/// and a note that ends short stops short itself. On the synth a release turned from 1.0 to 0.1
/// 0.3 s into a fade cut it 48 dB within 0.2 s (2026-12-17), so a release sent as the note lets go
/// takes hold.
///
/// A note begun on a consonant ("d", "t", "k", "s") starts at once too: their attack reads
/// `VoiceAttackMs`, which reads 0 when a burst of consonant comes in the 150 ms before the note
/// (`SUNG_BURST_MS`), set as the voice's onset begins, 20 ms or more before the note-on. A note
/// begun on a vowel or a breath keeps the shape of the note before. On high notes the vowel holds:
/// from F sharp 4 up (`SUNG_VOWEL_CEILING_MIDI`) the resonators keep the vowel read lower down,
/// since there the formant reading finds a harmonic of the note for every vowel.
///
/// A note sung straight (`VoiceStraightMs`, `SUNG_STRAIGHT_CENTS`) takes on a vibrato of the
/// chord's own over `SING_STRAIGHT_MS`: LEFT's and CENTER's MG1 triangle into pitch, at the
/// smallest depth step each pot makes (`SING_VIBRATO_STEPS`) and at slightly different rates
/// (`SING_VIBRATO_HZ`). It goes on the tick the singer's own vibrato starts or the note moves, and
/// the bend then carries the singer's. RIGHT has none: its MG1 is the hiss's noise.
///
/// Phrasing: the volumes read `VoiceLevelHeldDbfs`, so after a note of 250 ms or more they stay
/// where the voice left them until LEFT's release has run out or the next note starts, and the
/// chord ends on its release, not on the voice's fall. The release follows `VoiceRingMs`, the
/// note's length counted at most two beats of the line's tempo (`SING_RING_MS`): a held note rings
/// up to 650 ms in a slow line and stays short in a fast one. Replayed offline, the four live takes
/// of 2026-12-17 left 150 to 570 ms of silence between notes of a phrase and 660 to 2570 ms
/// between phrases; a phrase's end is known only once its silence has outrun the ring, so the
/// ring is set from the note as it ends. VocalSet's 118 sung excerpts, replayed the same way,
/// show no such split: their 530 gaps run on from 150 ms to 2150, a third of them over 600, and
/// a clip's largest gap is over 600 in 78 of 118 but so is its second in 37 of 115. No gap
/// threshold is used. On VocalSet's fast and slow scales and arpeggios, `VoiceTempoBpm` read the
/// fast take faster than its slow twin in 656 of 725 pairs (median ratio 2.47; scales 357 of 366,
/// arpeggios 299 of 359), so the cap holds a held note's ring to about 45 ms at their fast medians
/// (300 to 375 bpm) and lets it reach 120 to 230 ms at their slow ones (122 to 160).
///
/// Ornaments: a move that comes within `SING_ORNAMENT_MS` of the voice's last one (a trill, a fast
/// run, a melisma) does not move the chord, which holds until the voice stands that long on one
/// note and then takes it. The move that shows the ornament still moves it, so a trill holds on
/// the note it turns back to. Through it LEFT's FINE follows the voice against the note held, up to
/// FINE's 100 cents, while CENTER's and RIGHT's read `VoiceChordOffCents` and stay on it: the
/// trill or run sounds as LEFT's line over a steady chord. At the fast scales' 170 to 180 ms a note
/// a chord that moved every note came 80 ms (`SING_CHANGE_MS`) into each, nearly half of it.
///
/// Sung breathy, the third loses its vowel: RIGHT's RESONANCE INT falls from 0.85 toward 0.5 as
/// the voice reads breathier than the singer's own singing this run (`VoiceBreathiness`,
/// `SING_BREATH_SPREADS`): its air above 5 kHz and the cepstral peak of its harmonics, each against
/// the singer's own median, so the map holds whatever the mic and the singer. Breath is the one
/// register or timbre that the live readings separate from plain singing in every singer of
/// VocalSet and GTSinger's English set; belt
/// reads as loud singing, which the cutoff already brightens, and fry did not separate in men.
///
/// Dynamics: a crescendo brightens a singer's tone as it gets louder, by an amount that is their
/// own. Through VocalSet's swells the weight of the voice from 2 to 5 kHz rose a median 0.82 dB
/// per dB of level in men and 0.70 in women, the swells' 10th to 90th percentiles running from
/// 0.22 (women) to 1.50 (men), and swelling and fading read the same at one level. Sing fits
/// that slope from the voice as it sings, within each note it plays
/// (`SUNG_BRIGHT_PRIOR_SLOPE`), and moves the cutoff by it about the singer's mean level, not by
/// the level itself.
///
/// The line: CENTER and RIGHT bloom on the line's shape as well as its level
/// (`VoiceLevelLineDbfs`). A note reached by a leap of a major third or more from the last note
/// held 150 ms stands 6 dB higher on their map, and a note above that one 3 dB higher, so a leap
/// and the climb of a rising phrase open the whole chord. Replayed through Sing, VocalSet's slow
/// scales read a leap for 0.04 of their sounding time and its slow arpeggios for 0.48, and a
/// note's direction matched the side of the clip's top note for 0.88 to 0.93 of it. The meter of
/// its songs did not read from the onsets, so no downbeat is marked.
///
/// What is measured: the pitch tracker's figures behind the onset, move and release times and the
/// note gate (reference/measured-response.md, Sing mode), the bend's smoothing, and the footage
/// law. What is a design guess, kept by ear on 2026-12-17: the patch and the level maps, and how
/// far the gate holds for another voice, mic or room.
pub fn sing_mode(sensitivity_db: f32) -> PolicySpec {
    let s = sensitivity_db.clamp(SENSITIVITY_DB.0, SENSITIVITY_DB.1);
    let voice = |sg_waveform: crate::codec::SgWaveform, panel: usize| PartialPanelParams {
        sg_waveform: Some(sg_waveform),
        scale: Some(crate::codec::OctaveFootage::Ft8),
        fine_cents: Some(SING_CHORUS_CENTS[panel]),
        coarse_semitones: Some(0.0),
        cutoff: Some(0.38),
        peak: Some(0.1),
        reso_1: Some(0.5),
        reso_2: Some(0.59),
        reso_3: Some(0.74),
        reso_intensity: Some(0.85),
        reso_mg2_mod_on: Some(false),
        // LEFT's and CENTER's MG1 stands ready as the chord's own vibrato, at no depth until a
        // note is sung straight.
        sg_mod_on: Some(panel < 2),
        sg_mod_mg1: Some(0.0),
        sg_mod_ext: Some(0.0),
        mg1_waveform: Some(crate::codec::Mg1Waveform::Triangle),
        mg1_freq: SING_VIBRATO_HZ.get(panel).map(|&hz| curves::MG1_RATE.inverse(hz).knob as f32),
        em_attack: Some(SING_ATTACK[panel]),
        em_sustain: Some(1.0),
        em_release: Some(SING_RELEASE),
        // LEFT's AM depth stands ready for the fry switch, which turns AMP MOD on.
        amp_mod: (panel == 0).then_some(FRY_AMP_MOD),
        ..Default::default()
    };
    // RIGHT's MG1 stands ready as the hiss's noise, reaching nothing until the switch turns SG MOD on.
    let right = PartialPanelParams {
        // The third stops as short as a short note's, so a short note is not carried on by it
        // (2026-12-18: a sung take replayed with the patch's RIGHT release at 0.8, short notes fell
        // 20 dB in a median 155 ms, held ones in 140). The hiss switch puts it back after an "s".
        em_release: Some(SING_SHORT_RELEASE),
        sg_pwm_intensity: Some(0.6),
        mg2_freq: Some(0.03),
        mg1_waveform: Some(crate::codec::Mg1Waveform::PinkNoise),
        mg1_freq: Some(1.0),
        sg_mod_mg1: Some(0.25),
        sg_mod_ext: Some(0.0),
        cutoff_mod_on: Some(false),
        amp_mod_on: Some(false),
        ..voice(crate::codec::SgWaveform::Pwm, 2)
    };
    let rule = |id: String, input: PolicyInput, smoothing_ms: f32, map: PolicyMap, field: &str, panels: Vec<u8>| PolicyRule {
        id,
        input,
        smoothing_ms: Some(smoothing_ms),
        map,
        target: PolicyTarget { field: field.into(), panels: Some(panels) },
        hysteresis_steps: Some(1.0),
        max_rate_hz: Some(50.0),
        range: None,
        band_hz: None,
        when: None,
        duck: None,
        motion: None,
        strike: None,
    };
    // A level map at sensitivity 0, moved down by the sensitivity.
    let level = |from: [f32; 2], to: [f32; 2]| PolicyMap::Linear { from: [from[0] - s, from[1] - s], to, unit: None };
    // The volumes hold at the last sung level while the chord lets go, so it ends on its release.
    let held = PolicyInput::VoiceLevelHeldOwnDb;
    let hissing = |on: bool| Some(PolicyWhen { switch: "hiss".into(), on });
    let duck = Some(PolicyDuck {
        input: PolicyInput::VoiceConsonantDbfs,
        from: VOICE_DUCK_DBFS.map(|l| l - s),
        attack_ms: Some(VOICE_DUCK_ATTACK_MS),
        release_ms: Some(VOICE_DUCK_RELEASE_MS),
    });
    // CENTER and RIGHT bloom on the shape of the line as well: a leap, or a note above the last.
    // The volumes read the level against this singer's own loud level, so a swell's loudest lands
    // at the top of each map and its middle under it, whatever the mic's gain.
    let line = PolicyInput::VoiceLevelLineOwnDb;
    let own = |from: [f32; 2], to: [f32; 2]| PolicyMap::Linear { from, to, unit: None };
    let bloom = |id: &str, panel: u8| PolicyRule { hysteresis_steps: Some(2.0), ..rule(id.into(), line, 60.0, own(SING_BLOOM_DB, [0.0, 0.68]), "ch_volume", vec![panel]) };
    // The cutoff follows how much brighter this singer's own voice runs at the level they sing
    // now, on the slope learned from them, not the level itself: no sensitivity moves it.
    let bright = |id: &str, panels: Vec<u8>| {
        let map = PolicyMap::Linear { from: SING_BRIGHT_DB, to: SING_CUTOFF, unit: None };
        rule(id.into(), PolicyInput::VoiceBrightDb, 40.0, map, "cutoff", panels)
    };
    let mut rules = vec![
        PolicyRule {
            hysteresis_steps: Some(2.0),
            max_rate_hz: Some(100.0),
            duck: duck.clone(),
            ..rule("lead".into(), held, 5.0, own(SING_LEAD_DB, [0.0, 100.0 / 127.0]), "ch_volume", vec![1])
        },
        PolicyRule { duck, ..bloom("bloom_2", 2) },
        PolicyRule { when: hissing(false), ..bloom("bloom_3", 3) },
        bright("bright", vec![1, 2]),
        PolicyRule { when: hissing(false), ..bright("bright_3", vec![3]) },
        PolicyRule { band_hz: Some([2000.0, 5000.0]), ..rule("edge".into(), PolicyInput::VoiceBandDbfs, 60.0, level([-64.0, -40.0], [0.05, 0.4]), "peak", vec![1]) },
    ];
    for (panel, c) in (1u8..=3).zip(SING_CHORUS_CENTS) {
        // FINE ends at 100 cents either way, so the span leaves room for the chorus.
        let span = 100.0 - c.abs();
        let map = PolicyMap::Linear { from: [-span, span], to: [c - span, c + span], unit: None };
        // LEFT carries a trill or a run; CENTER and RIGHT stay on the note it holds.
        let off = if panel == 1 { PolicyInput::VoicePitchOffCents } else { PolicyInput::VoiceChordOffCents };
        let bend = rule(format!("bend_{panel}"), off, SING_BEND_SMOOTHING_MS, map, "fine_cents", vec![panel]);
        rules.push(PolicyRule { max_rate_hz: Some(100.0), ..bend });
    }
    // Each panel's vowel stands a little apart, and behind LEFT the vowel moves slower.
    for (panel, scale, smoothing) in [(1u8, 1.0, 15.0), (2, 0.94, 45.0), (3, 1.06, 45.0)] {
        for (k, input) in [(1, PolicyInput::VoiceF1Hz), (2, PolicyInput::VoiceF2Hz), (3, PolicyInput::VoiceF3Hz)] {
            let vowel = rule(format!("p{panel}_f{k}"), input, smoothing, PolicyMap::Follow { scale: Some(scale) }, &format!("reso_{k}"), vec![panel]);
            rules.push(PolicyRule { when: if panel == 3 { hissing(false) } else { None }, ..vowel });
        }
    }
    // Short notes sung short, held ones swelling: LEFT and CENTER take their attack from the last
    // note's length, and their release from it counted at most two beats of the line, so a held
    // note rings in a slow line and stays tight in a fast one. RIGHT's are the hiss switch's, so
    // it keeps its swell; the setup gives it the short release.
    let shape = |id: &str, input: PolicyInput, from: [f32; 2], field: &str, to: [f32; 2], panels: Vec<u8>| PolicyRule {
        max_rate_hz: Some(100.0),
        ..rule(id.into(), input, 0.0, PolicyMap::Linear { from, to, unit: None }, field, panels)
    };
    // A consonant burst before the note ("d", "t", "k", "s") starts it at once too.
    let note = PolicyInput::VoiceAttackMs;
    rules.push(shape("attack_1", note, SING_NOTE_MS, "em_attack", [0.0, SING_ATTACK[0]], vec![1]));
    rules.push(shape("attack_2", note, SING_NOTE_MS, "em_attack", [0.0, SING_ATTACK[1]], vec![2]));
    rules.push(shape("release", PolicyInput::VoiceRingMs, SING_RING_MS, "em_release", [SING_SHORT_RELEASE, SING_RING_RELEASE], vec![1, 2]));
    // A note sung straight takes on a shallow vibrato of the chord's own on LEFT and CENTER, and
    // drops it on the tick the singer's own vibrato starts or the note moves.
    // The depth goes as knob steps, not cents: the steps are the floor the pots can make. The map
    // ends 0.4 of a step past the step, which still rounds to it: step / 127 in f32 lands a hair
    // under the step, where the one-step hysteresis never lets it go out.
    for (panel, step) in (1u8..).zip(SING_VIBRATO_STEPS) {
        rules.push(PolicyRule {
            max_rate_hz: Some(100.0),
            ..rule(
                format!("vibrato_{panel}"),
                PolicyInput::VoiceStraightMs,
                0.0,
                PolicyMap::Linear { from: SING_STRAIGHT_MS, to: [0.0, (f32::from(step) + 0.4) / 127.0], unit: None },
                "sg_mod_mg1",
                vec![panel],
            )
        });
    }
    // Where the voice sits in its range: high opens LEFT's and CENTER's vowel, low closes it.
    let register = PolicyMap::Linear { from: [0.0, 1.0], to: SING_REGISTER_RESO, unit: None };
    rules.push(rule("register".into(), PolicyInput::VoiceSungRegister, SING_REGISTER_SMOOTHING_MS, register, "reso_intensity", vec![1, 2]));
    // A breathy voice flattens the third's vowel: RIGHT's formant boost falls as the breath
    // rises. It rests while RIGHT hisses, where the reading is mostly absent anyway.
    let breath = PolicyMap::Linear { from: SING_BREATH_SPREADS, to: SING_AIR_RESO, unit: None };
    rules.push(PolicyRule { when: hissing(false), ..rule("breath".into(), PolicyInput::VoiceBreathiness, SING_AIR_SMOOTHING_MS, breath, "reso_intensity", vec![3]) });
    // While it hisses, RIGHT takes voice mode's consonant rules.
    let consonant = PolicyInput::VoiceConsonantDbfs;
    let hiss = |id: String, input: PolicyInput, map: PolicyMap, field: &str| PolicyRule { when: hissing(true), ..rule(id, input, CONSONANT_SMOOTHING_MS, map, field, vec![3]) };
    rules.push(PolicyRule {
        hysteresis_steps: Some(2.0),
        max_rate_hz: Some(100.0),
        ..hiss("hiss_level".into(), consonant, level(CONSONANT_LEVELS_DBFS, [0.0, HISS_VOLUME_MAX]), "ch_volume")
    });
    rules.push(hiss("hiss_open".into(), consonant, level(CONSONANT_LEVELS_DBFS, [1.0, 1.0]), "cutoff"));
    for (k, spread) in (1..).zip(HISS_RESO_SPREAD) {
        let map = PolicyMap::Linear { from: HISS_CENTROID_HZ, to: HISS_RESO_KNOB.map(|r| r + spread), unit: None };
        rules.push(hiss(format!("hiss_{k}"), PolicyInput::VoiceHfCentroidHz, map, &format!("reso_{k}")));
    }
    PolicySpec {
        name: "sing".into(),
        description: Some(
            "Sing mode: sing a melody, no keys. The sung pitch plays a pure major triad, root on LEFT, fifth on CENTER, \
             third an octave up on RIGHT, that bends with the voice, takes its vowels, and opens and brightens as it gets louder. \
             An \"s\", an \"sh\" or a sharp breath turns RIGHT into a hiss while it lasts."
                .into(),
        ),
        voice_gate_dbfs: Some(SM7DB_GATE_DBFS - s),
        setup: Some(PartialSemanticPatch {
            panel_1: Some(voice(crate::codec::SgWaveform::Sawtooth, 0)),
            panel_2: Some(voice(crate::codec::SgWaveform::Sawtooth, 1)),
            panel_3: Some(right),
            mixer: Some(crate::semantic::PartialMixerParams { ch1_volume: Some(0.0), ch2_volume: Some(0.0), ch3_volume: Some(0.0), ..Default::default() }),
            ..Default::default()
        }),
        rules,
        mirror_keys: None,
        switches: vec![PolicySwitch {
            id: "hiss".into(),
            input: PolicyInput::VoiceConsonantDbfs,
            smoothing_ms: Some(CONSONANT_SMOOTHING_MS),
            on_at: SING_HISS_SWITCH_DBFS[0] - s,
            off_at: SING_HISS_SWITCH_DBFS[1] - s,
            hold_ms: None,
            quiet_ms: None,
            release_ms: Some(SING_HISS_LET_GO_MS),
            patch: PartialSemanticPatch {
                panel_3: Some(PartialPanelParams { sg_mod_on: Some(true), em_attack: Some(0.0), em_release: Some(SING_HISS_RELEASE), ..Default::default() }),
                ..Default::default()
            },
            notes: Some(SwitchNotes { panel: 3, keys: SING_HISS_KEYS.collect(), velocity: None }),
        }]
        .into_iter()
        .chain(voicing_switches(&[1, 2], true))
        .collect(),
        held_notes: None,
        sung_notes: Some(SungNotes {
            voices: (1..=3).zip(SING_INTERVALS).map(|(panel, semitones)| SungVoice { panel, semitones }).collect(),
            transpose_semitones: Some(SING_TRANSPOSE),
            on_level_dbfs: SING_ON_LEVEL_DBFS - s,
            change_cents: None,
            change_ms: None,
            onset_ms: None,
            release_ms: None,
            ornament_ms: None,
            centre_ms: None,
            velocity: None,
            pitch: None,
            key: None,
            meter: None,
            keys_first_ms: None,
        }),
        panel_detune_cents: Some(SING_DETUNE_CENTS),
        vocoder: false,
        vocoder_voice: None,
        sloppy: None,
        character: None,
        // The volumes read the voice against a loud level the sensitivity moves with it, so the
        // keys need nothing taken out.
        key_voice: Some(KeyVoice::default()),
        phrase: None,
        gesture: None,
    }
}

/// The sensitivity the window's Stage switch starts at, dB. Chosen by ear on 2026-12-11 against
/// +3 and +9 on the SM7dB; at 0 a held "ah" fell under LEFT's map floor and the tone faded within
/// about 0.4 s. The sing takes of the voice corpus were sung at it.
pub const STAGE_SENSITIVITY_DB: f32 = 6.0;

/// Match: the note sung, or the keys held, sound on all three panels, and the panels together take
/// the voice's whole spectrum (`voice_match`) where the talkbox takes three formants. It is the
/// talkbox with these changes:
/// - with no key held the panels play the note sung, in unison and at its pitch, and FINE bends
///   them with the voice. The keys come first: one pressed takes over at once, and the voice plays
///   again `MATCH_KEYS_FIRST_MS` after the last is let go. The panels chase every note the voice
///   moves to (`MATCH_CHANGE_CENTS`), since no chord stands behind a trill here;
/// - nine resonators, three cutoffs and three volumes come from the match, each panel its own. The
///   loudest panel's volume follows the voice's level on the talkbox's map;
/// - the setup makes the synth the sound the match was fitted on, whatever patch was up: a
///   sawtooth at 8' on every panel with RESONANCE INT 1.0, PEAK and EXPAND 0, no modulation of the
///   filter, and an envelope that opens at once and holds;
/// - the brightness, register and breath rules and the head voice switch go: all they did is in
///   the spectrum now. The vibrato, the fry growl and the hiss on RIGHT stay.
pub fn match_mode(sensitivity_db: f32) -> PolicySpec {
    let mut spec = talkbox_at(sensitivity_db);
    spec.name = "match".into();
    spec.description = Some(
        "Sing or speak: the three panels' resonators, cutoffs and volumes are solved together, 100 times a second, for \
         the sound nearest your voice's spectrum. They play the keys you hold, or the note you sing when you hold none."
            .into(),
    );
    let carrier = PartialPanelParams {
        sg_waveform: Some(crate::codec::SgWaveform::Sawtooth),
        scale: Some(crate::codec::OctaveFootage::Ft8),
        coarse_semitones: Some(0.0),
        peak: Some(0.0),
        expand: Some(0.0),
        kbd_filter_balance: Some(0.0),
        cutoff_mod_on: Some(false),
        reso_mg2_mod_on: Some(false),
        reso_intensity: Some(1.0),
        em_attack: Some(0.0),
        em_decay: Some(1.0),
        em_sustain: Some(1.0),
        em_release: Some(0.1),
        sg_mod_on: Some(false),
        amp_mod_on: Some(false),
        ..Default::default()
    };
    // The volumes start shut: the match writes none before the first word or key, and the first note
    // would begin at the patch's.
    let mixer = PartialMixerParams {
        ch1_on: Some(true),
        ch2_on: Some(true),
        ch3_on: Some(true),
        ch1_volume: Some(0.0),
        ch2_volume: Some(0.0),
        ch3_volume: Some(0.0),
        ..Default::default()
    };
    spec.setup = Some(PartialSemanticPatch { all_panels: Some(carrier), mixer: Some(mixer), ..Default::default() });
    spec.rules.retain(|r| !["bright", "register", "breath"].contains(&r.id.trim_end_matches("_right")));
    for r in &mut spec.rules {
        match r.id.as_str() {
            "f1" | "f2" | "f3" | "f1_right" | "f2_right" | "f3_right" => {
                (r.input, r.smoothing_ms, r.max_rate_hz) = (PolicyInput::VoiceMatch, Some(0.0), Some(100.0));
            }
            "level" | "level_right" => r.input = PolicyInput::VoiceMatch,
            _ => {}
        }
    }
    let cutoffs: Vec<PolicyRule> = spec
        .rules
        .iter()
        .filter(|r| r.id == "f1" || r.id == "f1_right")
        .map(|r| PolicyRule {
            id: r.id.replace("f1", "cutoff"),
            target: PolicyTarget { field: "cutoff".into(), panels: r.target.panels.clone() },
            ..r.clone()
        })
        .collect();
    spec.rules.extend(cutoffs);
    spec.switches.retain(|s| s.id != "head");
    spec.mirror_keys = talkbox_mirror(3);
    for r in spec.rules.iter_mut().filter(|r| r.input == PolicyInput::VoiceWobbleCents) {
        r.input = PolicyInput::VoicePitchOffCents;
    }
    if let Some(n) = &mut spec.sung_notes {
        n.voices = (1..=3).map(|panel| SungVoice { panel, semitones: 0 }).collect();
        n.transpose_semitones = Some(SING_TRANSPOSE);
        (n.change_cents, n.change_ms) = (Some(MATCH_CHANGE_CENTS), Some(SING_QUICK_MS));
        (n.centre_ms, n.ornament_ms) = (Some(0.0), Some(0.0));
        n.keys_first_ms = Some(MATCH_KEYS_FIRST_MS);
    }
    spec
}

/// How long after the last key is let go Match waits before the voice plays the note, ms: long
/// enough to move a hand from one chord to the next. A design choice, not measured.
pub const MATCH_KEYS_FIRST_MS: f32 = 500.0;
/// How far the voice leaves the note before Match moves it, cents: as far as FINE bends. Over 42
/// recorded takes with no key held, moves after `SING_QUICK_MS` with no vibrato window, the panels
/// stood within 50 cents of a pitch the voice sang in the last 50 ms on 98.3% of the ticks they
/// sounded, at 3.3 notes a second; at 70 cents 98.2% and 4.3, and on Sing's steady settings 94.7%
/// and 2.5 (2026-12-18).
pub const MATCH_CHANGE_CENTS: f32 = 100.0;

/// How far apart Robot's CENTER and RIGHT stand either side of the note, cents.
pub const ROBOT_SPLIT_CENTS: f32 = 9.0;
/// The rate CENTER's loudness beats at in Robot, Hz: a fixed rate, so its side tones fall off the
/// voice's harmonics whatever the note.
pub const ROBOT_RING_HZ: f64 = 70.0;
/// How far, cents, and how long, ms, the voice must leave a note before Robot moves: speech holds one
/// pitch through a phrase and then steps.
pub const ROBOT_STEP: (f32, f32) = (200.0, 200.0);

/// Robot: the voice as a machine would say it. It is Match, so the words keep the voice's spectrum,
/// with everything human in the pitch taken out:
/// - the note holds until the voice has left it by `ROBOT_STEP`, and then steps. Nothing bends: no
///   vibrato, no slide;
/// - LEFT sounds an octave under, and CENTER and RIGHT stand `ROBOT_SPLIT_CENTS` either side of the
///   note, a slow hollow sweep no throat makes;
/// - CENTER's loudness beats at `ROBOT_RING_HZ` (its MG1 into AMP MOD), which adds tones between the
///   voice's harmonics.
///
/// The character is a design choice, judged by ear; what is measured is in
/// reference/measured-response.md, "Robot and Chirp".
pub fn robot_mode(sensitivity_db: f32) -> PolicySpec {
    let mut spec = match_mode(sensitivity_db);
    spec.name = "robot".into();
    spec.description = Some(
        "Speak or sing and a machine says it: your words on a flat, stepping pitch, with an octave under it and a \
         metallic edge. Hold keys to choose the notes."
            .into(),
    );
    if let Some(setup) = &mut spec.setup {
        let fine = |cents: f32| PartialPanelParams { fine_cents: Some(cents), ..Default::default() };
        setup.panel_1 = Some(PartialPanelParams { scale: Some(crate::codec::OctaveFootage::Ft16), ..fine(0.0) });
        setup.panel_2 = Some(PartialPanelParams {
            mg1_waveform: Some(crate::codec::Mg1Waveform::Triangle),
            mg1_freq: Some(curves::MG1_RATE.inverse(ROBOT_RING_HZ).knob as f32),
            amp_mod_on: Some(true),
            amp_mod: Some(0.5),
            ..fine(ROBOT_SPLIT_CENTS)
        });
        setup.panel_3 = Some(fine(-ROBOT_SPLIT_CENTS));
    }
    spec.rules.retain(|r| r.input != PolicyInput::VoicePitchOffCents);
    // The growl is a throat's, and it bends.
    spec.switches.retain(|s| s.id == "hiss");
    if let Some(n) = &mut spec.sung_notes {
        (n.change_cents, n.change_ms) = (Some(ROBOT_STEP.0), Some(ROBOT_STEP.1));
    }
    spec
}

/// The second formant that puts Chirp's COARSE at its ends, Hz. The mouth moves it as a whistler's
/// does: about 900 on "oo" and "aw", 2300 on "ee".
pub const CHIRP_MOUTH_HZ: [f32; 2] = [900.0, 2300.0];
/// The first formant that puts CENTER's COARSE at its ends, Hz, the other way up.
pub const CHIRP_JAW_HZ: [f32; 2] = [300.0, 800.0];
/// The level, dB against the voice's own loud level, over which Chirp starts to scream, and where
/// it screams in full. From -9 dB the scream was on for 93% of a spoken take's sounding time
/// (2026-12-18).
/// The top is 1 dB, not more: a held shout raises the loud level it is read against.
pub const CHIRP_SCREAM_DB: [f32; 2] = [-4.0, 1.0];
/// How long Chirp's whistles take to follow the mouth and jaw, ms. At 12, with the
/// scream from -9 dB, the whistle swept 67 semitones a second at the median; with both changed, 33.
pub const CHIRP_MOUTH_SMOOTHING_MS: f32 = 30.0;
/// How long a key's throw of the pitch lasts on Weird, ms, before the key stretches or shortens it
/// by half.
pub const CHIRP_KEY_SWOOP_MS: f32 = 180.0;

/// Chirp: the voice as whistles, chirps and screams, for talking to a machine that answers in
/// beeps. No words are left, only their shape:
/// - LEFT whistles a triangle two octaves over the voice's pitch at 2', three in all, and COARSE
///   follows the mouth (the second formant, `CHIRP_MOUTH_HZ`) through 14 semitones, so a vowel is a
///   pitch and a diphthong a swoop;
/// - CENTER whistles the same note with COARSE on the jaw (the first formant), the other way up,
///   and comes in as the voice gets louder;
/// - RIGHT trades two notes back and forth, an octave up, on the loudest of it, and the same
///   loudness shakes LEFT's pitch into a scream;
/// - an "s" or "sh" is a run of falling chirps on RIGHT;
/// - held keys play it with no voice: for as long as a key is down, LEFT performs the chirp
///   character (`character`), phrases improvised from written chirps, glides, warbles, steady beeps
///   and falls. The key sets the register (key 90, Chirp's home key, is the one it was written
///   for), each key going down starts a new phrase, and Sloppy sets how far it strays.
///   How the keys are played steers it (`CharacterSteer::Keys`): faster playing agitates it and
///   one held key plays it as learned. CENTER and RIGHT rest. The voice plays again `MATCH_KEYS_FIRST_MS` after the last key is let go.
///   `stage_mode` and `factory` put the settings' stage_character in chirp's place (`cast`), so a
///   character learn_character made plays from the same keys.
///
/// The figures of its range and sweeps are in reference/measured-response.md, "Robot and Chirp".
pub fn chirp_mode(sensitivity_db: f32) -> PolicySpec {
    use crate::codec::{Mg1Waveform, OctaveFootage, SgWaveform};
    let s = sensitivity_db.clamp(SENSITIVITY_DB.0, SENSITIVITY_DB.1);
    let shift = own_shift(s);
    let whistle = PartialPanelParams {
        sg_waveform: Some(SgWaveform::Triangle),
        scale: Some(OctaveFootage::Ft2),
        fine_cents: Some(0.0),
        coarse_semitones: Some(0.0),
        cutoff: Some(0.6),
        cutoff_mod_on: Some(false),
        peak: Some(0.0),
        expand: Some(0.0),
        kbd_filter_balance: Some(0.0),
        reso_intensity: Some(0.0),
        reso_mg2_mod_on: Some(false),
        em_attack: Some(0.0),
        em_decay: Some(1.0),
        em_sustain: Some(1.0),
        em_release: Some(0.1),
        amp_mod_on: Some(false),
        sg_mod_on: Some(true),
        sg_mod_ext: Some(0.0),
        sg_mod_mg1: Some(0.0),
        ..Default::default()
    };
    let rate = |hz: f64| Some(curves::MG1_RATE.inverse(hz).knob as f32);
    let rule = |id: &str, input: PolicyInput, smoothing_ms: f32, from: [f32; 2], to: [f32; 2], field: &str, panels: &[u8]| PolicyRule {
        id: id.into(),
        input,
        smoothing_ms: Some(smoothing_ms),
        map: PolicyMap::Linear { from, to, unit: None },
        target: PolicyTarget { field: field.into(), panels: Some(panels.to_vec()) },
        hysteresis_steps: Some(1.0),
        max_rate_hz: Some(100.0),
        range: None,
        band_hz: None,
        when: None,
        duck: None,
        motion: None,
        strike: None,
    };
    let loud = CHIRP_SCREAM_DB.map(|l| l - shift);
    let own = PolicyInput::VoiceLevelOwnDb;
    let chirping = |on: bool| Some(PolicyWhen { switch: "chirp".into(), on });
    let playing = |on: bool| Some(PolicyWhen { switch: "keys".into(), on });
    let rules = vec![
        PolicyRule { when: playing(false), ..rule("level", own, 5.0, TALKBOX_LEVEL_OWN_DB.map(|l| l - shift), [0.0, 100.0 / 127.0], "ch_volume", &[1]) },
        PolicyRule { when: playing(false), ..rule("jaw_level", own, 5.0, [loud[0] - 6.0, loud[1]], [0.0, 0.55], "ch_volume", &[2]) },
        // While keys are held LEFT is the character's, and CENTER, which the keys mirror onto, rests.
        PolicyRule { when: playing(true), ..rule("keys_rest", PolicyInput::TimeS, 0.0, [0.0, 1.0], [0.0, 0.0], "ch_volume", &[2]) },
        PolicyRule { when: chirping(false), ..rule("siren_level", own, 5.0, loud, [0.0, 0.55], "ch_volume", &[3]) },
        PolicyRule {
            when: chirping(true),
            ..rule("chirp_level", PolicyInput::VoiceConsonantOwnDb, CONSONANT_SMOOTHING_MS, CONSONANT_OWN_DB.map(|l| l - shift), [0.0, 0.6], "ch_volume", &[3])
        },
        PolicyRule { when: playing(false), ..rule("mouth", PolicyInput::VoiceF2Hz, CHIRP_MOUTH_SMOOTHING_MS, CHIRP_MOUTH_HZ, [-7.0, 7.0], "coarse_semitones", &[1]) },
        PolicyRule { when: playing(false), ..rule("jaw", PolicyInput::VoiceF1Hz, CHIRP_MOUTH_SMOOTHING_MS, CHIRP_JAW_HZ, [7.0, -7.0], "coarse_semitones", &[2]) },
        rule("bend", PolicyInput::VoicePitchOffCents, SING_BEND_SMOOTHING_MS, [-100.0, 100.0], [-100.0, 100.0], "fine_cents", &[1, 2]),
        PolicyRule { when: playing(false), ..rule("scream", own, 20.0, loud, [0.0, 0.05], "sg_mod_mg1", &[1]) },
    ];
    PolicySpec {
        name: "chirp".into(),
        description: Some(
            "Talk and a small machine answers: your mouth and pitch steer whistles and swoops, loud turns to a scream, and an \"s\" \
             chirps. No words come through. Or hold a key with no voice and it talks by itself, in phrases of chirps, \
             warbles and beeps: higher keys talk higher. Lift all keys and tap again for a new phrase."
                .into(),
        ),
        voice_gate_dbfs: Some(SM7DB_GATE_DBFS - s),
        setup: Some(PartialSemanticPatch {
            all_panels: Some(whistle),
            panel_1: Some(PartialPanelParams { mg1_waveform: Some(Mg1Waveform::Triangle), mg1_freq: rate(22.0), ..Default::default() }),
            panel_3: Some(PartialPanelParams { mg1_waveform: Some(Mg1Waveform::Rectangle), mg1_freq: rate(9.0), sg_mod_mg1: Some(0.09), ..Default::default() }),
            mixer: Some(PartialMixerParams {
                ch1_on: Some(true),
                ch2_on: Some(true),
                ch3_on: Some(true),
                ch1_volume: Some(0.0),
                ch2_volume: Some(0.0),
                ch3_volume: Some(0.0),
                ..Default::default()
            }),
            ..Default::default()
        }),
        rules,
        mirror_keys: talkbox_mirror(2),
        switches: vec![
            PolicySwitch {
                id: "keys".into(),
                input: PolicyInput::KeysHeld,
                smoothing_ms: Some(0.0),
                on_at: 0.6,
                off_at: 0.4,
                hold_ms: Some(0.0),
                quiet_ms: None,
                release_ms: Some(MATCH_KEYS_FIRST_MS),
                // As on Weird: the keys ring on a little when let go.
                patch: PartialSemanticPatch { all_panels: Some(PartialPanelParams { em_release: Some(0.6), ..Default::default() }), ..Default::default() },
                notes: None,
            },
            PolicySwitch {
                id: "chirp".into(),
                input: PolicyInput::VoiceConsonantOwnDb,
                smoothing_ms: Some(CONSONANT_SMOOTHING_MS),
                on_at: HISS_OWN_SWITCH_DB[0] - shift,
                off_at: HISS_OWN_SWITCH_DB[1] - shift,
                hold_ms: None,
                quiet_ms: None,
                release_ms: Some(SING_HISS_LET_GO_MS),
                patch: PartialSemanticPatch {
                    panel_3: Some(PartialPanelParams { mg1_waveform: Some(Mg1Waveform::Saw1), mg1_freq: rate(14.0), sg_mod_mg1: Some(0.06), ..Default::default() }),
                    ..Default::default()
                },
                notes: Some(SwitchNotes { panel: 3, keys: vec![88], velocity: None }),
            },
        ],
        held_notes: None,
        sung_notes: Some(SungNotes {
            voices: [0, 0, 12].into_iter().zip(1..).map(|(semitones, panel)| SungVoice { panel, semitones }).collect(),
            keys_first_ms: Some(MATCH_KEYS_FIRST_MS),
            transpose_semitones: Some(24),
            change_cents: Some(MATCH_CHANGE_CENTS),
            change_ms: Some(SING_QUICK_MS),
            centre_ms: Some(0.0),
            ornament_ms: Some(0.0),
            release_ms: Some(SING_QUICK_MS),
            ..listening(s)
        }),
        panel_detune_cents: None,
        vocoder: false,
        vocoder_voice: None,
        sloppy: None,
        character: Some(PolicyCharacter { name: "chirp".into(), panel: 1, steer: CharacterSteer::Keys, energy_input: None, hold_phrase: false, recite: false, when: None, lift_input: None }),
        // The keys perform the character.
        key_voice: None,
        phrase: None,
        gesture: None,
    }
}

/// Where chirp_voice's `voice` switch turns on and off, dB against the voice's own loud level
/// (`VoiceLevelOwnDb`), at the window's start sensitivity. A design choice, not a measurement: on
/// where Chirp's volume starts to open (the foot of `TALKBOX_LEVEL_OWN_DB`), off 6 dB under it.
pub const CHIRP_VOICE_SWITCH_DB: [f32; 2] = [-24.0, -30.0];
/// The least time chirp_voice's `voice` switch stays on or off after a change, ms (its
/// `hold_ms`): none. The release already keeps the switch on `CHIRP_VOICE_RELEASE_MS` at the
/// least, so a hold adds nothing to that, and it delays the release: with 100 ms here a sound
/// of 20 ms talked on for 0.35 s in the engine, against 0.26 s for a long one
/// (`chirp_voice_talks_on_no_longer_after_a_short_sound_than_after_a_long_one`). A design choice.
pub const CHIRP_VOICE_HOLD_MS: f32 = 0.0;
/// How long the voice stays under the off level before chirp_voice's character stops, ms (the
/// switch's `release_ms`): a breath between words shorter than this goes on in the same phrase
/// with the key still down, and the character talks on this long after the voice stops. A design
/// choice, not a measurement.
pub const CHIRP_VOICE_RELEASE_MS: f32 = 250.0;
/// The voice's level that reads as chirp_voice's energy 0 and 1, dB against its own loud level,
/// at the window's start sensitivity: louder is more agitated. A design choice, not a measurement.
/// The top is the loud level itself, near where `CHIRP_SCREAM_DB` ends, because a held shout
/// raises the level it is read against.
pub const CHIRP_VOICE_ENERGY_DB: [f32; 2] = [-12.0, 0.0];
/// How far chirp_voice's register follows the voice, semitones: at the low end of the range the
/// voice has sounded, then at its high end (`VoiceSungRegister` 0 and 1). A design choice, not a
/// measurement.
pub const CHIRP_VOICE_LIFT_ST: [f32; 2] = [-12.0, 12.0];

/// chirp_voice: talk and the character answers in its own language. Chirp turns the voice itself
/// into whistles; this one only listens for it, and the character Chirp's keys perform does the
/// talking:
/// - LEFT performs the character (`character`, with its `when`) while the voice sounds: a switch
///   on the voice's level against its own loud level (`CHIRP_VOICE_SWITCH_DB`) holds the
///   character's home key on LEFT, so it talks in its recordings' own register, whichever
///   character is cast (the switch lists no keys: `SwitchNotes::keys`). A new phrase starts each
///   time the voice does. A pause shorter than `CHIRP_VOICE_RELEASE_MS` is the same phrase, with
///   the key still down, and the character stops that long after the voice does;
/// - the voice's level conducts the energy while it sounds (`CHIRP_VOICE_ENERGY_DB`): louder is
///   more agitated;
/// - the voice's pitch lifts the register: the note it sounds, placed in the range it has
///   sounded, moves each syllable by up to `CHIRP_VOICE_LIFT_ST`;
/// - held keys perform it as in Chirp, and come first: the key sets the register and the playing
///   steers it while the voice is silent (`CharacterRun` has each hand-over);
/// - RIGHT keeps Chirp's falling run on an "s", and CENTER rests.
///
/// None of Chirp's mouth, jaw, level, bend or scream rules is here, and no sung voice plays: the
/// sung notes are only listened to, for the loud level and the register. `factory` and
/// `factory_at` put the settings' stage_character in chirp's place (`cast`). The window's Stage
/// switch has no position for it (`stage_mode`).
pub fn chirp_voice(sensitivity_db: f32) -> PolicySpec {
    let s = sensitivity_db.clamp(SENSITIVITY_DB.0, SENSITIVITY_DB.1);
    let shift = own_shift(s);
    let mut spec = chirp_mode(s);
    spec.name = "chirp_voice".into();
    spec.description = Some(
        "Talk and the character answers in its own language: while you speak it talks on LEFT, in phrases of \
         its own, and it stops when you stop. Speak louder and it gets agitated, speak higher and it talks \
         higher, and an \"s\" chirps. No words come through. Hold a key and it talks with no voice, as in Chirp."
            .into(),
    );
    let talking = || Some(PolicyWhen { switch: "voice".into(), on: true });
    // RIGHT's chirp is Chirp's own rule and switch, and the only rule left. Its map's foot is the
    // switch's off level (`CONSONANT_OWN_DB`, `HISS_OWN_SWITCH_DB`), so the volume closes as a
    // chirp ends, and between chirps no note plays on RIGHT.
    spec.rules.retain(|r| r.id == "chirp_level");
    spec.switches.retain(|sw| sw.id == "chirp");
    spec.switches.push(PolicySwitch {
        id: "voice".into(),
        input: PolicyInput::VoiceLevelOwnDb,
        smoothing_ms: None,
        on_at: CHIRP_VOICE_SWITCH_DB[0] - shift,
        off_at: CHIRP_VOICE_SWITCH_DB[1] - shift,
        hold_ms: Some(CHIRP_VOICE_HOLD_MS),
        quiet_ms: None,
        release_ms: Some(CHIRP_VOICE_RELEASE_MS),
        patch: PartialSemanticPatch::default(),
        notes: Some(SwitchNotes { panel: 1, keys: Vec::new(), velocity: None }),
    });
    spec.mirror_keys = None;
    if let Some(n) = &mut spec.sung_notes {
        n.voices.clear();
        (n.keys_first_ms, n.transpose_semitones) = (None, None);
    }
    spec.character = Some(PolicyCharacter {
        name: "chirp".into(),
        panel: 1,
        steer: CharacterSteer::Keys,
        energy_input: Some(CharacterEnergy { input: PolicyInput::VoiceLevelOwnDb, from: CHIRP_VOICE_ENERGY_DB.map(|l| f64::from(l - shift)), when: talking() }),
        hold_phrase: false,
        recite: false,
        when: talking(),
        lift_input: Some(CharacterLift { input: PolicyInput::VoiceSungRegister, from: [0.0, 1.0], semitones: CHIRP_VOICE_LIFT_ST }),
    });
    spec
}

/// The volume the keys play Weird at with no voice, a knob value.
pub const WEIRD_KEYS_VOLUME: f32 = 0.6;
/// The first formant that moves Weird's speeds from rest to full, Hz: a closed jaw to an open one.
pub const WEIRD_JAW_HZ: [f32; 2] = [300.0, 800.0];
/// The same for the second formant, Hz: "oo" to "ee".
pub const WEIRD_MOUTH_HZ: [f32; 2] = [900.0, 2300.0];
/// The highest key held that moves Weird's speeds from rest to full, MIDI.
pub const WEIRD_KEYS: [f32; 2] = [48.0, 84.0];
/// How far a key going down opens Weird's filter, as a share of half the cutoff rule's range, and
/// how long it takes to fall back, ms. A design choice, not measured.
pub const WEIRD_KEY_PLUCK: f32 = 0.8;
/// See `WEIRD_KEY_PLUCK`.
pub const WEIRD_KEY_PLUCK_MS: f32 = 250.0;
/// How far a key going down throws Weird's pitch, as a share of half COARSE's range. A design
/// choice, not measured.
pub const WEIRD_KEY_THROW: f32 = 0.6;

/// Weird: nine knobs on every panel in motion at once, up to 100 times a second each, for noises no
/// hand could play.
/// - MG1 runs at audio rate and wanders, into the pitch and into AMP MOD, so a note breaks into
///   clangs, growls and side tones: lightly on LEFT and CENTER, where the steps and the sweeps are
///   heard, and deeper on RIGHT;
/// - the cutoff, the resonators and COARSE each take their own path (`motion`), and each panel its
///   own version of it;
/// - the voice's level sets how far everything swings, the mouth and the highest key held set how
///   fast. A held note keeps moving, and quiet is a slow drift;
/// - held keys play it with no voice at all. With none held the panels take the note sung;
/// - each key going down plucks the filter open (`WEIRD_KEY_PLUCK`) and throws the pitch that
///   key's own way (`WEIRD_KEY_THROW`), on top of the paths;
/// - an "s" or "sh" swaps CENTER's and RIGHT's MG1 for noise.
///
/// PEAK and RESONANCE INT stay under the speaker saver's line, so it has nothing to clamp. The
/// character is a design choice, judged by ear; what is measured is in
/// reference/measured-response.md, "Weird".
pub fn weird_mode(sensitivity_db: f32) -> PolicySpec {
    use crate::codec::{Mg1Waveform, SgWaveform};
    use MotionShape::{Chaos, Chop, Glide, Steps};
    let s = sensitivity_db.clamp(SENSITIVITY_DB.0, SENSITIVITY_DB.1);
    let shift = own_shift(s);
    let level = TALKBOX_LEVEL_OWN_DB.map(|l| l - shift);
    let rule = |id: &str, input: PolicyInput, from: [f32; 2], to: [f32; 2], field: &str| PolicyRule {
        id: id.into(),
        input,
        smoothing_ms: Some(0.0),
        map: PolicyMap::Linear { from, to, unit: None },
        target: PolicyTarget { field: field.into(), panels: Some(vec![1, 2, 3]) },
        hysteresis_steps: Some(1.0),
        max_rate_hz: Some(100.0),
        range: None,
        band_hz: None,
        when: None,
        duck: None,
        motion: None,
        strike: None,
    };
    let by = |input: PolicyInput, from: [f32; 2]| Some(MotionDrive { input, from });
    let (jaw, mouth, keys) = (by(PolicyInput::VoiceF1Hz, WEIRD_JAW_HZ), by(PolicyInput::VoiceF2Hz, WEIRD_MOUTH_HZ), by(PolicyInput::KeyHighest, WEIRD_KEYS));
    // A knob that only moves, about the middle of its range.
    let moving = |seed: u32, field: &str, range: [f32; 2], shape: MotionShape, rate_hz: [f32; 2], rest: f32, rate_by: &Option<MotionDrive>| {
        let middle = (range[0] + range[1]) / 2.0;
        PolicyRule {
            range: Some(range),
            motion: Some(RuleMotion {
                shape,
                rate_hz,
                depth: [rest, 1.0],
                rate_by: rate_by.clone(),
                depth_by: by(PolicyInput::VoiceLevelOwnDb, level),
                seed: Some(seed),
            }),
            ..rule(field, PolicyInput::TimeS, [0.0, 1.0], [middle, middle], field)
        }
    };
    let on = |id: &str, panels: &[u8], r: PolicyRule| {
        let field = r.target.field.clone();
        PolicyRule { id: id.into(), target: PolicyTarget { field, panels: Some(panels.to_vec()) }, ..r }
    };
    let playing = |on: bool| Some(PolicyWhen { switch: "keys".into(), on });
    let rules = vec![
        PolicyRule { smoothing_ms: Some(5.0), when: playing(false), ..rule("level", PolicyInput::VoiceLevelOwnDb, level, [0.0, 100.0 / 127.0], "ch_volume") },
        PolicyRule {
            when: playing(true),
            ..rule("keys_level", PolicyInput::TimeS, [0.0, 1.0], [WEIRD_KEYS_VOLUME, WEIRD_KEYS_VOLUME], "ch_volume")
        },
        // Each key going down opens the filter and lets it fall back, a pluck on top of its path,
        // and throws the pitch its own way for that key.
        PolicyRule {
            strike: Some(RuleStrike { shape: StrikeShape::Fall, ms: WEIRD_KEY_PLUCK_MS, depth: WEIRD_KEY_PLUCK, seed: Some(1) }),
            ..moving(1, "cutoff", [0.2, 0.9], Chaos, [0.7, 12.0], 0.5, &mouth)
        },
        moving(2, "reso_1", [0.15, 0.75], Glide, [1.5, 25.0], 0.8, &keys),
        moving(3, "reso_2", [0.3, 0.9], Steps, [3.0, 30.0], 0.8, &jaw),
        moving(4, "reso_3", [0.4, 1.0], Chaos, [1.0, 16.0], 0.8, &keys),
        PolicyRule {
            strike: Some(RuleStrike { shape: StrikeShape::Any, ms: CHIRP_KEY_SWOOP_MS, depth: WEIRD_KEY_THROW, seed: Some(5) }),
            ..moving(5, "coarse_semitones", [-7.0, 7.0], Steps, [2.0, 25.0], 0.5, &mouth)
        },
        moving(6, "mg1_freq", [0.6, 1.0], Glide, [0.8, 20.0], 0.5, &jaw),
        // Deep on every panel, MG1 turned the whole mode into one wash of noise.
        on("pitch_mg1", &[1, 2], moving(27, "sg_mod_mg1", [0.0, 0.03], Chaos, [0.5, 10.0], 0.9, &keys)),
        on("pitch_mg1_right", &[3], moving(7, "sg_mod_mg1", [0.0, 0.12], Chaos, [0.5, 10.0], 0.3, &keys)),
        // A chop tosses a coin each cycle, so at 2 Hz it sat on one side for seconds.
        on("amp_mg1", &[1, 2], moving(28, "amp_mod", [0.0, 0.25], Chop, [6.0, 25.0], 0.3, &mouth)),
        on("amp_mg1_right", &[3], moving(8, "amp_mod", [0.0, 0.6], Chop, [6.0, 25.0], 0.3, &mouth)),
        moving(9, "sg_pwm_intensity", [0.0, 1.0], Glide, [0.5, 15.0], 0.8, &jaw),
    ];
    let wave = |sg, mg1| Some(PartialPanelParams { sg_waveform: Some(sg), mg1_waveform: Some(mg1), ..Default::default() });
    let noise = || Some(PartialPanelParams { mg1_waveform: Some(Mg1Waveform::WhiteNoise), ..Default::default() });
    PolicySpec {
        name: "weird".into(),
        description: Some(
            "Strange noises: 27 knobs move at once, up to 100 times a second each. Louder is wilder, the mouth and higher keys \
             are faster, and held keys play it with no voice."
                .into(),
        ),
        voice_gate_dbfs: Some(SM7DB_GATE_DBFS - s),
        setup: Some(PartialSemanticPatch {
            all_panels: Some(PartialPanelParams {
                scale: Some(crate::codec::OctaveFootage::Ft8),
                fine_cents: Some(0.0),
                sg_mod_on: Some(true),
                sg_mod_ext: Some(0.0),
                cutoff_mod_on: Some(false),
                peak: Some(0.7),
                expand: Some(0.0),
                kbd_filter_balance: Some(0.0),
                reso_intensity: Some(0.74),
                reso_mg2_mod_on: Some(false),
                mg2_freq: Some(0.5),
                amp_mod_on: Some(true),
                em_attack: Some(0.0),
                em_decay: Some(1.0),
                em_sustain: Some(1.0),
                em_release: Some(0.1),
                ..Default::default()
            }),
            panel_1: wave(SgWaveform::Pwm, Mg1Waveform::Triangle),
            panel_2: wave(SgWaveform::Pwm, Mg1Waveform::Rectangle),
            panel_3: wave(SgWaveform::Pwm, Mg1Waveform::Saw1),
            mixer: Some(PartialMixerParams {
                ch1_on: Some(true),
                ch2_on: Some(true),
                ch3_on: Some(true),
                ch1_volume: Some(0.0),
                ch2_volume: Some(0.0),
                ch3_volume: Some(0.0),
                ..Default::default()
            }),
        }),
        rules,
        mirror_keys: talkbox_mirror(3),
        switches: vec![
            PolicySwitch {
                id: "keys".into(),
                input: PolicyInput::KeysHeld,
                smoothing_ms: Some(0.0),
                on_at: 0.6,
                off_at: 0.4,
                hold_ms: Some(0.0),
                quiet_ms: None,
                release_ms: Some(MATCH_KEYS_FIRST_MS),
                // The keys ring on a little when let go; the voice stops when it stops.
                patch: PartialSemanticPatch { all_panels: Some(PartialPanelParams { em_release: Some(0.6), ..Default::default() }), ..Default::default() },
                notes: None,
            },
            PolicySwitch {
                id: "hiss".into(),
                input: PolicyInput::VoiceConsonantOwnDb,
                smoothing_ms: Some(CONSONANT_SMOOTHING_MS),
                on_at: HISS_OWN_SWITCH_DB[0] - shift,
                off_at: HISS_OWN_SWITCH_DB[1] - shift,
                hold_ms: None,
                quiet_ms: None,
                release_ms: Some(SING_HISS_LET_GO_MS),
                patch: PartialSemanticPatch { panel_2: noise(), panel_3: noise(), ..Default::default() },
                notes: None,
            },
        ],
        held_notes: None,
        sung_notes: Some(SungNotes {
            voices: [0, 0, 12].into_iter().zip(1..).map(|(semitones, panel)| SungVoice { panel, semitones }).collect(),
            transpose_semitones: Some(SING_TRANSPOSE),
            change_cents: Some(MATCH_CHANGE_CENTS),
            change_ms: Some(SING_QUICK_MS),
            centre_ms: Some(0.0),
            ornament_ms: Some(0.0),
            keys_first_ms: Some(MATCH_KEYS_FIRST_MS),
            ..listening(s)
        }),
        panel_detune_cents: None,
        vocoder: false,
        vocoder_voice: None,
        sloppy: None,
        character: None,
        // The keys open the volumes and throw the knobs themselves.
        key_voice: None,
        phrase: None,
        gesture: None,
    }
}

/// How loud the panels hold while Vocoder runs, on the mixer's volumes: 88 is the most the speaker
/// saver lets three sounding panels have.
const VOCODER_VOLUME: f32 = 80.0 / 127.0;
/// How loud LEFT holds the octave under Small, on the same volumes.
const SMALL_UNDER_VOLUME: f32 = 50.0 / 127.0;
/// Cents CENTER stands over the note and RIGHT under it in Vocoder, so three on one note sound as
/// more than one. On FINE, not the pots, which need the synth's edit buffer.
const VOCODER_SPLIT_CENTS: f32 = 6.0;
/// How long Vocoder holds the last note with no voice, ms: the software is quiet when the voice is,
/// so a word that starts finds the synth already sounding.
const VOCODER_HOLD_MS: f32 = 1000.0;

/// Vocoder: the synth holds one bright, steady sound, and software lays the voice's words on it
/// (`PolicySpec::vocoder`). The synth's own nine resonators carry vowels and lose the words, so
/// here they do nothing. It is Match's carrier and notes (the keys held, else the note sung):
/// - filters open, volumes fixed, and no rule but FINE on the voice's pitch: a chord of keys
///   stays still, and the voice alone bends the note it sings;
/// - the note holds `VOCODER_HOLD_MS` through a silence, and CENTER and RIGHT stand
///   `VOCODER_SPLIT_CENTS` either side of it.
pub fn vocoder_mode(sensitivity_db: f32) -> PolicySpec {
    let mut spec = match_mode(sensitivity_db);
    spec.name = "vocoder".into();
    spec.description = Some(
        "Speak or sing and the synth says your words, clearly: the panels hold one bright sound on the keys you hold, or \
         the note you sing, and software shapes it with your voice in 48 bands and keeps your consonants."
            .into(),
    );
    if let Some(setup) = &mut spec.setup {
        if let Some(all) = &mut setup.all_panels {
            (all.cutoff, all.fine_cents) = (Some(1.0), Some(0.0));
            [all.reso_1, all.reso_2, all.reso_3] = [Some(0.5); 3];
            all.reso_intensity = Some(0.0);
        }
        if let Some(m) = &mut setup.mixer {
            [m.ch1_volume, m.ch2_volume, m.ch3_volume] = [Some(VOCODER_VOLUME); 3];
        }
    }
    spec.rules.retain(|r| r.input == PolicyInput::VoicePitchOffCents);
    spec.switches.clear();
    if let Some(n) = &mut spec.sung_notes {
        n.release_ms = Some(VOCODER_HOLD_MS);
    }
    let bend = spec.rules.clone();
    spec.rules = [(1u8, 0.0), (2, VOCODER_SPLIT_CENTS), (3, -VOCODER_SPLIT_CENTS)]
        .into_iter()
        .flat_map(|(panel, cents)| {
            bend.iter().map(move |r| PolicyRule {
                id: format!("{}_{panel}", r.id),
                // One cent for one, moved by the split.
                map: PolicyMap::Linear {
                    from: [(-100.0 - cents).max(-100.0), (100.0 - cents).min(100.0)],
                    to: [(-100.0 + cents).max(-100.0), (100.0 + cents).min(100.0)],
                    unit: None,
                },
                target: PolicyTarget { panels: Some(vec![panel]), ..r.target.clone() },
                ..r.clone()
            })
        })
        .collect();
    spec.vocoder = true;
    // It writes no volume, so the keys sound with no voice as they are.
    spec.key_voice = None;
    spec
}

/// How far Size moves the mouth's resonances at its two ends, as a ratio. At 1.25 for the small end a
/// recognizer lost another tenth of one take's words.
const SIZE_FORMANT: [f32; 2] = [0.8, 1.12];
/// How long a band takes to fall with Words at 0, ms.
const WORDS_SMEAR_MS: f32 = 250.0;
/// Cents Choir adds to the split at its middle, where the unison is widest and the chord comes in.
const CHOIR_WIDER_CENTS: f32 = 10.0;
/// The dial value from which Size, Machine, Choir and Strange change which notes sound.
const DIAL_STEP: i8 = 50;

/// Vocoder with the voice `mix` describes: the synth plays what the dials are made of, the software
/// gives the words their mouth, and the words stay because the software lays them on whatever the
/// synth does.
/// - Words: the software's smear, and how much of the voice's own consonants goes through;
/// - Size: the mouth, and past `DIAL_STEP` an octave. An octave up has half the harmonics for the
///   words to sit on, so LEFT stays on the note under it, quieter, and fills the gaps;
/// - Machine: FINE follows the voice less, the note waits longer to move (Robot's `ROBOT_STEP`), CENTER's
///   loudness beats at Robot's rate, and from `DIAL_STEP` LEFT is an octave under;
/// - Choir: the split, then the fifth and the octave;
/// - Breath: noise into the pitch, at the top far past Talkbox's hiss, so no note is left;
/// - Strange: Weird's knobs, swinging from where Vocoder rests them toward Weird's own ranges. The
///   volumes hold: the words' own level is the software's to set.
///
/// Each panel has one MG1. Machine takes CENTER's when it stands at least as high as Breath and
/// Strange; the higher of those two takes the rest.
///
/// The shifts are design choices; how many words each built-in character keeps is measured
/// (reference/measured-response.md, "Vocoder characters").
pub fn vocoder_mix(sensitivity_db: f32, mix: VoiceMix) -> PolicySpec {
    use crate::codec::{Mg1Waveform, OctaveFootage, SgWaveform};
    let lerp = |a: f32, b: f32, t: f32| a * (1.0 - t) + b * t;
    let part = |v: i8| f32::from(v.clamp(0, 100)) / 100.0;
    let (words, machine, choir, breath, strange) = (part(mix.words), part(mix.machine), part(mix.choir), part(mix.breath), part(mix.strange));
    let size = f32::from(mix.size.clamp(-100, 100)) / 100.0;
    let mut spec = vocoder_mode(sensitivity_db);
    match mix.character() {
        Some(VocoderCharacter::Clear) => {}
        Some(who) => spec.description = Some(format!("Speak or sing and the synth says your words as {}: {}.", who.label(), who.hint())),
        None => {
            let mut at: Vec<String> = DIALS.iter().zip(mix.values()).map(|(d, v)| format!("{} {v}", d.key)).collect();
            at.extend(mix.like.map(|l| format!("a recording's tone {}%", l.pct)));
            spec.description = Some(format!("Speak or sing and the synth says your words in a voice of your own: {}.", at.join(", ")));
        }
    }

    let voice = VocoderVoice {
        formant: if size < 0.0 { SIZE_FORMANT[0].powf(-size) } else { SIZE_FORMANT[1].powf(size) },
        consonants: words,
        smear_ms: WORDS_SMEAR_MS * (1.0 - words),
        voice_spread: mix.voice_spread,
        like: mix.like,
    };
    spec.vocoder_voice = Some(voice).filter(|v| *v != VocoderVoice::default());

    // What each panel's MG1 is for.
    let windy = breath > 0.0 && breath >= strange;
    let rings = machine > 0.0 && machine >= breath.max(strange);
    let moved_mg1: Vec<u8> = (1..=3u8).filter(|&p| strange > 0.0 && !windy && !(rings && p == 2)).collect();

    let mut setup = spec.setup.take().unwrap_or_default();
    let mut all = setup.all_panels.take().unwrap_or_default();
    let mut panels: [PartialPanelParams; 3] = Default::default();
    let (under, over) = (mix.size <= -DIAL_STEP, mix.size >= DIAL_STEP);
    all.scale = Some(if under { OctaveFootage::Ft16 } else if over { OctaveFootage::Ft4 } else { OctaveFootage::Ft8 });
    if over {
        panels[0].scale = Some(OctaveFootage::Ft8);
        if let Some(m) = &mut setup.mixer {
            m.ch1_volume = Some(SMALL_UNDER_VOLUME);
        }
    } else if mix.machine >= DIAL_STEP {
        panels[0].scale = Some(OctaveFootage::Ft16);
    }
    if strange > 0.0 {
        let weird = weird_mode(sensitivity_db);
        let theirs = weird.setup.unwrap_or_default();
        if let Some(w) = &theirs.all_panels {
            (all.peak, all.reso_intensity) = (w.peak.map(|x| x * strange), w.reso_intensity.map(|x| x * strange));
            all.mg2_freq = w.mg2_freq;
        }
        for (p, w) in panels.iter_mut().zip([&theirs.panel_1, &theirs.panel_2, &theirs.panel_3]) {
            if mix.strange >= DIAL_STEP {
                p.sg_waveform = Some(SgWaveform::Pwm);
            }
            p.mg1_waveform = w.as_ref().and_then(|w| w.mg1_waveform);
        }
    }
    for (p, n) in panels.iter_mut().zip(1..=3u8) {
        if moved_mg1.contains(&n) {
            (p.sg_mod_on, p.sg_mod_ext, p.amp_mod_on) = (Some(true), Some(0.0), Some(true));
        } else if rings && n == 2 {
            (p.mg1_waveform, p.mg1_freq) = (Some(Mg1Waveform::Triangle), Some(curves::MG1_RATE.inverse(ROBOT_RING_HZ).knob as f32));
            (p.amp_mod_on, p.amp_mod) = (Some(true), Some(0.5 * machine));
        } else if windy {
            (p.sg_mod_on, p.sg_mod_ext, p.sg_mod_mg1) = (Some(true), Some(0.0), Some(breath));
            (p.mg1_waveform, p.mg1_freq) = (Some(Mg1Waveform::WhiteNoise), Some(1.0));
        }
    }

    // FINE: the voice's bend, less of it the more machine, and the split either side of the note.
    let bend = (1.0 - machine) * (1.0 - strange);
    let wider = CHOIR_WIDER_CENTS * 2.0 * choir.min(1.0 - choir);
    let split = if mix.voice_spread { 0.0 } else { lerp(lerp(VOCODER_SPLIT_CENTS + wider, ROBOT_SPLIT_CENTS, machine), 0.0, strange) };
    for ((r, p), cents) in spec.rules.iter_mut().zip(&mut panels).zip([0.0, split, -split]) {
        if bend > 0.0 {
            // Cents out are `bend` of the cents in, about the split, inside FINE's travel.
            let from = [((-100.0 - cents) / bend).max(-100.0), ((100.0 - cents) / bend).min(100.0)];
            r.map = PolicyMap::Linear { from, to: from.map(|x| x * bend + cents), unit: None };
        } else {
            p.fine_cents = Some(cents);
            r.input = PolicyInput::TimeS;
            r.map = PolicyMap::Linear { from: [0.0, 1.0], to: [cents, cents], unit: None };
        }
    }
    if strange > 0.0 {
        if strange >= 1.0 && !mix.voice_spread {
            spec.rules.clear();
        }
        // Where Vocoder rests each knob Weird moves.
        let rests = |field: &str| match field {
            "cutoff" => Some(1.0),
            "reso_1" | "reso_2" | "reso_3" => Some(0.5),
            "coarse_semitones" | "sg_mod_mg1" | "amp_mod" => Some(0.0),
            _ => None,
        };
        for mut r in weird_mode(sensitivity_db).rules {
            let field = r.target.field.as_str();
            if field == "ch_volume" {
                continue;
            }
            if matches!(field, "mg1_freq" | "sg_mod_mg1" | "amp_mod") {
                let on: Vec<u8> = r.target.panels.iter().flatten().copied().filter(|p| moved_mg1.contains(p)).collect();
                if on.is_empty() {
                    continue;
                }
                r.target.panels = Some(on);
            }
            if let Some(rest) = rests(&r.target.field) {
                let near = |x: [f32; 2]| x.map(|x| lerp(rest, x, strange));
                r.range = r.range.map(near);
                if let PolicyMap::Linear { to, .. } = &mut r.map {
                    *to = near(*to);
                }
            }
            spec.rules.push(r);
        }
    }
    if let Some(n) = &mut spec.sung_notes {
        let chord = if mix.choir >= DIAL_STEP { [0, 7, 12] } else if mix.strange >= DIAL_STEP { [0, 0, 12] } else { [0; 3] };
        n.voices = chord.into_iter().zip(1..).map(|(semitones, panel)| SungVoice { panel, semitones }).collect();
        (n.change_cents, n.change_ms) = (Some(lerp(MATCH_CHANGE_CENTS, ROBOT_STEP.0, machine)), Some(lerp(SING_QUICK_MS, ROBOT_STEP.1, machine)));
    }
    let [a, b, c] = panels.map(|p| Some(p).filter(|p| !p.is_empty()));
    (setup.panel_1, setup.panel_2, setup.panel_3) = (a, b, c);
    setup.all_panels = Some(all);
    spec.setup = Some(setup);
    spec
}

/// A Stage mode by its factory name (`FACTORY`) at `sensitivity_db`, as the window's
/// Stage switch runs it: the talkbox at the SM7dB range (`talkbox_at`) on `singing`'s panels,
/// voice and sing mode as they are, sing's chords as `singing` says, Chirp's keys performing
/// `singing`'s character. `None` for any other name, chirp_voice among them: the window's switch
/// has no position for it, and a scene names only what the switch can run (`Scene::check`).
pub fn stage_mode(name: &str, sensitivity_db: f32, singing: impl Into<Singing>) -> Option<PolicySpec> {
    let singing = singing.into();
    let spec = match name.trim() {
        "talkbox" => Some(PolicySpec { mirror_keys: talkbox_mirror(singing.talkbox_panels), ..talkbox_at(sensitivity_db) }),
        "match" => Some(match_mode(sensitivity_db)),
        "voice" => Some(voice_mode(sensitivity_db)),
        "sing" => Some(sing_with(sensitivity_db, &singing)),
        "robot" => Some(robot_mode(sensitivity_db)),
        "chirp" => Some(cast(chirp_mode(sensitivity_db), &singing.character)),
        "weird" => Some(weird_mode(sensitivity_db)),
        "vocoder" => Some(vocoder_mix(sensitivity_db, singing.voice)),
        _ => None,
    };
    spec.map(|s| loosened(s, singing.sloppy))
}

/// `spec` as loose as `sloppy` says: every mode takes it, and off leaves the spec without it.
fn loosened(spec: PolicySpec, sloppy: Sloppy) -> PolicySpec {
    PolicySpec { sloppy: Some(sloppy).filter(|s| s.on), ..spec }
}

/// `spec` with its keys performing the character called `name` (the settings' stage_character)
/// where it performs one: the panel and the steering stay the mode's own. A name learned by
/// learn_character is found only by a policy built with the store (`Policy::with_characters`),
/// and one that is gone is refused there, so the caller passes a name `learned::or_chirp` gave.
fn cast(mut spec: PolicySpec, name: &str) -> PolicySpec {
    if let Some(c) = &mut spec.character {
        c.name = name.trim().to_string();
    }
    spec
}

/// A factory policy by name (`FACTORY`) at `sensitivity_db`: a Stage mode as the window runs it
/// (`stage_mode`), or chirp_voice, performing `singing`'s character as Chirp's keys do.
/// replay_voice runs a factory through this. `None` for any other name.
pub fn factory_at(name: &str, sensitivity_db: f32, singing: impl Into<Singing>) -> Option<PolicySpec> {
    let singing = singing.into();
    match name.trim() {
        "chirp_voice" => Some(loosened(cast(chirp_voice(sensitivity_db), &singing.character), singing.sloppy)),
        _ => stage_mode(name, sensitivity_db, singing),
    }
}

/// A factory policy by name, sing's chords as `singing` says, Talkbox on its panels, and Chirp's
/// keys and chirp_voice performing its character. The Stage modes but Talkbox are built at
/// sensitivity 0, which the window's slider then moves. Talkbox is [`talkbox`] as it stands: its
/// level maps and its hiss are the ones the window starts with, at `STAGE_SENSITIVITY_DB`, where
/// they were measured, with a voice gate 9 dB higher and a note gate 6 dB higher. chirp_voice has
/// no slider, so it is built at `STAGE_SENSITIVITY_DB`, where its levels were chosen: run_policy
/// runs the policy replay_voice runs at its default.
pub fn factory(name: &str, singing: impl Into<Singing>) -> Option<PolicySpec> {
    let singing = singing.into();
    let spec = match name.trim() {
        "talkbox" => Some(PolicySpec { mirror_keys: talkbox_mirror(singing.talkbox_panels), ..talkbox() }),
        "match" => Some(match_mode(0.0)),
        "voice" => Some(voice_mode(0.0)),
        "sing" => Some(sing_with(0.0, &singing)),
        "robot" => Some(robot_mode(0.0)),
        "chirp" => Some(cast(chirp_mode(0.0), &singing.character)),
        "chirp_voice" => Some(cast(chirp_voice(STAGE_SENSITIVITY_DB), &singing.character)),
        "weird" => Some(weird_mode(0.0)),
        "vocoder" => Some(vocoder_mix(0.0, singing.voice)),
        _ => None,
    };
    spec.map(|s| loosened(s, singing.sloppy))
}

/// Whether the factory policy `name` performs a character, so that its caller checks the
/// settings' stage_character before building it (`learned::or_chirp`). Read from the factory
/// itself, so a factory that gains a character is covered with no list of names to keep.
pub fn factory_casts(name: &str) -> bool {
    factory(name, Singing::default()).is_some_and(|spec| spec.character.is_some())
}

/// Sing mode with its chords moving, and in the key, that `singing` says.
fn sing_with(sensitivity_db: f32, singing: &Singing) -> PolicySpec {
    let mut spec = sing_mode(sensitivity_db);
    if let Some(n) = &mut spec.sung_notes {
        if singing.chords == SingChords::Quick {
            // Quick chases the voice: a move judged on each reading, vibrato and all.
            (n.change_ms, n.release_ms, n.centre_ms) = (Some(SING_QUICK_MS), Some(SING_QUICK_MS), Some(0.0));
        }
        n.pitch = Some(singing.pitch).filter(|&p| p != SingPitch::default());
        n.key = Some(singing.key).filter(|k| k.scale != SingScale::Off);
        n.meter = Some(singing.meter).filter(|m| m.on());
    }
    spec
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::panel;
    use crate::codec::unit_to_cc;

    fn rule(v: Value) -> PolicyRule {
        serde_json::from_value(v).unwrap()
    }

    fn spec_of(rules: Vec<Value>) -> PolicySpec {
        PolicySpec {
            name: "t".into(),
            description: None,
            voice_gate_dbfs: None,
            setup: None,
            rules: rules.into_iter().map(rule).collect(),
            mirror_keys: None,
            switches: Vec::new(),
            held_notes: None,
            sung_notes: None,
            panel_detune_cents: None,
            vocoder: false,
            vocoder_voice: None,
            sloppy: None,
            character: None,
            key_voice: None,
            phrase: None,
            gesture: None,
        }
    }

    fn policy(rules: Vec<Value>) -> Policy {
        Policy::new(spec_of(rules)).unwrap()
    }

    fn level(db: f32) -> PolicyInputs {
        PolicyInputs { level_dbfs: Some(db), ..Default::default() }
    }

    #[test]
    fn vowel_position_holds_during_gaps_dwell_and_small_reversals() {
        let mut v = VowelPosition::default();
        assert_eq!(v.hear(0., None), None);
        assert_eq!(v.hear(0.01, Some(-10.)), Some(0));
        assert_eq!(v.hear(0.03, Some(2.)), Some(0));
        assert_eq!(v.hear(0.05, Some(-8.)), Some(0));
        assert_eq!(v.hear(0.06, Some(-7.)), Some(1));
        assert_eq!(v.hear(0.08, Some(f32::NAN)), None);
        assert_eq!(v.hear(0.09, Some(1.)), Some(1));
        assert_eq!(v.hear(0.10, Some(1.)), Some(2));
        assert_eq!(v.hear(0.11, None), None);
        assert_eq!(v.hear(0.50, Some(-2.)), Some(2));
        assert_eq!(v.hear(0.51, Some(-3.)), Some(1));
        assert_eq!(VowelPosition::default().hear(0., Some(-2.)), Some(1));
    }

    #[test]
    fn one_step_hysteresis_honors_exact_cc_endpoints() {
        let sent = |to: f32| {
            let mut runner = Runner::new(policy(vec![json!({"id":"r","input":"voice_level_dbfs",
                "map":{"kind":"linear","from":[-30,-20],"to":[73.0_f32/127.,to/127.]},
                "smoothing_ms":0,"hysteresis_steps":1,"max_rate_hz":50,
                "target":{"field":"reso_1","panels":[2]}})]));
            let mut live = HardwarePatch::default();
            let mut result = Vec::new();
            for (t, level_db) in [(0., -30.), (0.1, -20.), (0.2, -30.)] {
                for w in runner.tick(t, &level(level_db), &live) {
                    result.push(w.value);
                    live.set(w.target, w.cc, w.value);
                }
            }
            result
        };
        assert_eq!(sent(72.), [73, 72, 73]);
        assert_eq!(sent(72.001), [73]);
        assert_eq!(sent(74.), [73, 74, 73]);
    }

    #[test]
    fn vowel_tracking_changes_only_left_cutoff_and_compensates_for_falling_keys() {
        let control = include_str!("../../../scripts/measure/probes/vowel-control.json");
        let tracked = include_str!("../../../scripts/measure/probes/vowel-tracking.json");
        let run = |spec: &str| {
            let policy = Policy::new(serde_json::from_str(spec).unwrap()).unwrap();
            let mut live = HardwarePatch::default();
            for (dest, cc, v) in policy.setup_beside_rules(&live) {
                live.set(dest, cc, v);
            }
            let mut r = Runner::new(policy);
            let mut motion = Vec::new();
            let mut cutoff = Vec::new();
            for i in 0..90 {
                let input = PolicyInputs {
                    pitch_midi: Some(if i < 30 { 56. } else { 45. }),
                    f1_hz: Some(if i < 60 { 400. } else { 800. }),
                    level_dbfs: Some(-16.),
                    hf_share: Some(0.),
                    ..Default::default()
                };
                let mut writes = r.tick(i as f64 / 100., &input, &live);
                for w in &writes {
                    live.set(w.target, w.cc, w.value);
                }
                writes.retain(|w| (w.target, w.cc) != (CcTarget::Panel(0), panel::DLPF_CUTOFF));
                motion.push((writes, r.take_notes()));
                cutoff.push(live.get(CcTarget::Panel(0), panel::DLPF_CUTOFF));
            }
            (motion, cutoff)
        };
        let (original, fixed) = run(control);
        let (changed, adaptive) = run(tracked);
        assert_eq!(original, changed);
        assert!(fixed.iter().all(|&v| v == 25));
        assert!(adaptive[29] < adaptive[59], "same formant on a lower key");
        assert!(adaptive[59] < adaptive[89], "higher formant on the same key");
    }

    #[test]
    fn quick_move_timer_counts_time_away_from_the_old_note() {
        let run = |steps: [f32; 3]| {
            let spec = serde_json::from_str(include_str!("../../../scripts/measure/probes/quick-speech.json")).unwrap();
            let mut r = Runner::new(Policy::new(spec).unwrap());
            let live = HardwarePatch::default();
            let mut tick = |k: usize, m| {
                let inputs = PolicyInputs { pitch_midi: Some(m), level_dbfs: Some(-16.), hf_share: Some(0.), ..Default::default() };
                r.tick(k as f64 * 0.01, &inputs, &live);
                r.sung_key()
            };
            for i in 0..30 {
                tick(i, 60.);
            }
            std::array::from_fn::<_, 3, _>(|i| tick(30 + i, steps[i]))
        };
        let moved = [Some(60), Some(60), Some(62)];
        assert_eq!(run([62.; 3]), moved);
        assert_eq!(run([62., 58., 62.]), moved);
        assert_eq!(run([62., 60., 62.]), [Some(60); 3]);
        assert_eq!(run([72.; 3]), [Some(60); 3]);
    }

    const DT: f64 = 1.0 / TICK_HZ;

    #[test]
    fn the_talkbox_is_valid_and_follows_formants_onto_each_panel() {
        let smoothing: Vec<(String, Option<f32>)> = talkbox().rules.iter().take(4).map(|r| (r.id.clone(), r.smoothing_ms)).collect();
        let measured = [("f1", 8.0), ("f2", 8.0), ("f3", 8.0), ("level", 5.0)].map(|(id, ms)| (id.to_string(), Some(ms)));
        assert_eq!(smoothing, measured, "the smoothing measured on 2026-12-11");
        let p = Policy::new(talkbox()).unwrap();
        assert!(p.needs_voice());
        assert!(!p.plays_notes(), "it listens to the sung notes and plays none, so one MIDI channel serves");
        assert_eq!(p.outputs(), 25, "three bands, a volume, a cutoff and FINE on three panels, the register on two, the breath on one, and RIGHT's hiss on four of them");
        assert_eq!(p.sung_onset_ms(), None, "no chord to time");
        let mut r = Runner::new(p);
        // One tick is no voice yet, and a level with none is the room's.
        r.voice_now.last = Some(0.0);
        let i = PolicyInputs { f1_hz: Some(730.0), f2_hz: Some(1090.0), f3_hz: Some(2440.0), level_dbfs: Some(-15.0), ..Default::default() };
        let w = r.tick(0.0, &i, &HardwarePatch::default());
        assert_eq!(w.len(), 15, "the bands, the volumes and FINE send on the first tick; nothing reads a key, a breath or a sung note yet");
        let fine_rest = crate::codec::bipolar_to_cc(0.0, 100.0);
        assert!(w.iter().filter(|x| x.cc == panel::SG_FINE).all(|x| x.value == fine_rest), "FINE at the keys' own pitch: {w:?}");
        assert!(r.take_notes().is_empty());
        for (band, hz) in [(0usize, 730.0), (1, 1090.0), (2, 2440.0)] {
            let want = unit_to_cc(curves::RESO[band].inverse(hz).knob as f32);
            for p in 0..3u8 {
                let got = w.iter().find(|x| x.target == CcTarget::Panel(p) && x.cc == [panel::RESO_1, panel::RESO_2, panel::RESO_3][band]).unwrap().value;
                assert_eq!(got, want, "panel {p} band {band}");
            }
        }
        assert!(w.iter().filter(|x| x.target == CcTarget::Mixer).all(|x| x.value == 100));
    }

    /// A step in the input reaches 1 - 1/e of the way after one time constant.
    #[test]
    fn smoothing_is_one_pole_with_its_time_constant() {
        let p = policy(vec![json!({"id": "v", "input": "voice_level_dbfs", "smoothing_ms": 100,
            "map": {"kind": "linear", "from": [0, 127], "to": [0, 1]}, "target": {"field": "ch1_volume"}, "max_rate_hz": 100})]);
        let mut r = Runner::new(p);
        let live = HardwarePatch::default();
        r.tick(0.0, &level(0.0), &live);
        let mut last = 0;
        for k in 1..=10 {
            for w in r.tick(k as f64 * DT, &level(127.0), &live) {
                last = w.value;
            }
        }
        // After 100 ms of a step from 0 to 127: 127 (1 - e^-1) = 80.3.
        assert!((79..=81).contains(&last), "{last}");
    }

    /// A value sitting on a rounding boundary, wobbling by under a step, sends once; a move of a
    /// whole step sends again.
    #[test]
    fn hysteresis_holds_a_wobble_on_a_rounding_boundary() {
        let p = policy(vec![json!({"id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 127], "to": [0, 1]}, "target": {"field": "ch1_volume"}, "max_rate_hz": 100})]);
        let mut r = Runner::new(p);
        let live = HardwarePatch::default();
        let mut sent = Vec::new();
        for k in 0..100 {
            let x = 60.5 + if k % 2 == 0 { 0.3 } else { -0.3 };
            sent.extend(r.tick(k as f64 * DT, &level(x), &live).into_iter().map(|w| w.value));
        }
        assert_eq!(sent, vec![61], "one CC for the wobble");
        sent.extend(r.tick(1.0, &level(62.0), &live).into_iter().map(|w| w.value));
        assert_eq!(sent, vec![61, 62]);
    }

    /// An input that changes every tick sends at most max_rate_hz CCs a second per output.
    #[test]
    fn the_rate_limit_holds_each_output_to_its_rate() {
        let p = policy(vec![json!({"id": "t", "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 1], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1, 3]}, "max_rate_hz": 25})]);
        let mut r = Runner::new(p);
        let live = HardwarePatch::default();
        let mut per = [0usize; 3];
        for k in 0..100 {
            let t = k as f64 * DT;
            for w in r.tick(t, &PolicyInputs { time_s: t, ..Default::default() }, &live) {
                if let CcTarget::Panel(p) = w.target {
                    per[usize::from(p)] += 1;
                }
            }
        }
        assert_eq!(per, [25, 0, 25], "25 a second on panels 1 and 3, none on 2");
    }

    #[test]
    fn a_range_holds_the_field_inside_it() {
        let p = policy(vec![json!({"id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0, "range": [0.2, 0.6],
            "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "peak", "panels": [2]}})]);
        let mut r = Runner::new(p);
        let live = HardwarePatch::default();
        let low = r.tick(0.0, &level(-80.0), &live);
        let high = r.tick(1.0, &level(0.0), &live);
        assert_eq!((low[0].value, high[0].value), (unit_to_cc(0.2), unit_to_cc(0.6)));
        assert_eq!((low[0].target, low[0].cc), (CcTarget::Panel(1), panel::DLPF_PEAK));
    }

    /// A panel with peak and RESONANCE INT both past 0.75 gets at most CC 100 on its volume from
    /// the policy, and a volume sent before it went hot is brought down at once.
    #[test]
    fn the_speaker_saver_caps_a_hot_panels_volume() {
        let p = policy(vec![json!({"id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [1, 2]}})]);
        let mut r = Runner::new(p);
        let mut live = HardwarePatch::default();
        let first = r.tick(0.0, &level(0.0), &live);
        assert!(first.iter().all(|w| w.value == 127), "{first:?}");
        live.set(CcTarget::Panel(0), panel::DLPF_PEAK, 110);
        live.set(CcTarget::Panel(0), panel::RESO_INT, 110);
        let w = r.tick(DT * 3.0, &level(0.0), &live);
        assert_eq!(w, vec![Write { target: CcTarget::Mixer, cc: mixer::CH1_VOLUME, value: CAP_SINGLE }], "panel 2 is not hot");
        assert!(r.tick(DT * 6.0, &level(0.0), &live).is_empty(), "held at the cap");
        assert_eq!(r.report()["rules"][0]["outputs"][0]["speaker_saver_caps"], 1);
    }

    #[test]
    fn follow_reads_the_band_law_and_scale_moves_it() {
        let p = policy(vec![json!({"id": "f", "input": "voice_f1_hz", "smoothing_ms": 0, "map": {"kind": "follow", "scale": 2.0},
            "target": {"field": "reso_1", "panels": [1]}})]);
        let mut r = Runner::new(p);
        let w = r.tick(0.0, &PolicyInputs { f1_hz: Some(400.0), ..Default::default() }, &HardwarePatch::default());
        assert_eq!(w[0].value, unit_to_cc(curves::RESO[0].inverse(800.0).knob as f32));
        // An absent formant (unvoiced) holds the band where it was.
        assert!(r.tick(DT, &PolicyInputs::default(), &HardwarePatch::default()).is_empty());
    }

    #[test]
    fn keys_from_the_synth_keyboard_are_an_input() {
        let p = policy(vec![json!({"id": "k", "input": "keys_held", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}})]);
        let mut r = Runner::new(p);
        let live = HardwarePatch::default();
        let none = r.tick(0.0, &PolicyInputs::default(), &live);
        let two = r.tick(1.0, &PolicyInputs { keys: vec![60, 64], ..Default::default() }, &live);
        assert_eq!((none[0].value, two[0].value), (unit_to_cc(0.2), unit_to_cc(0.4)));
    }

    /// A runner with one unsmoothed rule that maps `input` over `from` onto LEFT's cutoff, 0 to 1.
    fn gesture_runner(input: &str, from: [f64; 2]) -> Runner {
        Runner::new(policy(vec![json!({"id": "g", "input": input, "smoothing_ms": 0,
            "map": {"kind": "linear", "from": from, "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}})]))
    }

    /// Tick `r` at tick `k` of the 100 Hz clock with `keys` held: the cutoff CC it sent, if any.
    fn play(r: &mut Runner, k: u32, keys: &[u8]) -> Option<u8> {
        let t = f64::from(k) * DT;
        let inputs = PolicyInputs { keys: keys.to_vec(), time_s: t, ..Default::default() };
        r.tick(t, &inputs, &HardwarePatch::default()).last().map(|w| w.value)
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// keys_held counts the keys down through a press, a second key, one of two let go, and a
    /// chord struck at once.
    #[test]
    fn keys_held_counts_the_keys_down() {
        let mut r = gesture_runner("keys_held", [0.0, 5.0]);
        let cc = |n: f32| Some(unit_to_cc(n / 5.0));
        assert_eq!(play(&mut r, 0, &[]), cc(0.0));
        assert_eq!(play(&mut r, 10, &[60]), cc(1.0));
        assert_eq!(play(&mut r, 20, &[60, 64]), cc(2.0));
        assert_eq!(play(&mut r, 30, &[60]), cc(1.0), "one of two let go");
        assert_eq!(play(&mut r, 40, &[]), cc(0.0));
        assert_eq!(play(&mut r, 50, &[48, 52, 55, 58]), cc(4.0), "a chord on one tick");
    }

    /// key_held_s times the newest key still down on the tick clock: 0 with none, 0 as a key goes
    /// down, the older key's time once the newer of two is let go, and a chord's from its tick.
    #[test]
    fn key_held_s_times_the_newest_key_still_down() {
        let mut r = gesture_runner("key_held_s", [0.0, 2.0]);
        let mut at = |k: u32, keys: &[u8]| {
            let cc = play(&mut r, k, keys);
            (r.key_gesture().held_s, cc)
        };
        assert_eq!(at(0, &[]).0, 0.0);
        assert_eq!(at(5, &[]).0, 0.0, "no key, however long the run");
        assert_eq!(at(10, &[60]).0, 0.0, "the tick it goes down");
        let (held, cc) = at(60, &[60]);
        assert!(near(held, 0.5), "{held}");
        assert_eq!(cc, Some(unit_to_cc(0.25)), "a rule reads it: 0.5 s of 2");
        assert_eq!(at(110, &[60, 64]).0, 0.0, "a second key starts the time again");
        assert!(near(at(160, &[60, 64]).0, 0.5), "the newer key's 0.5 s, not the older one's 1.5");
        assert!(near(at(161, &[60]).0, 1.51), "the newer one let go: the older key's time");
        assert_eq!(at(200, &[]).0, 0.0);
        assert_eq!(at(300, &[48, 52, 55]).0, 0.0);
        assert!(near(at(350, &[48, 52, 55]).0, 0.5), "a chord's keys went down together");
        assert!(near(at(360, &[48, 52]).0, 0.6), "one of the chord let go: the others' time");
    }

    /// key_interval_semitones is the step from the key pressed before to the one pressed last,
    /// signed: 0 until two are pressed, unmoved by a release, and a chord counts from the lowest up.
    #[test]
    fn key_interval_semitones_is_the_step_between_the_last_two_presses() {
        let mut r = gesture_runner("key_interval_semitones", [-12.0, 12.0]);
        let mut at = |k: u32, keys: &[u8]| {
            let cc = play(&mut r, k, keys);
            (r.key_gesture().interval_semitones, cc)
        };
        assert_eq!(at(0, &[]).0, 0.0);
        assert_eq!(at(10, &[60]).0, 0.0, "one key pressed: no step yet");
        assert_eq!(at(20, &[60, 64]), (4.0, Some(unit_to_cc(16.0 / 24.0))), "up a major third, and a rule reads it");
        assert_eq!(at(30, &[60]).0, 4.0, "letting a key go is not a press");
        assert_eq!(at(40, &[57, 60]), (-7.0, Some(unit_to_cc(5.0 / 24.0))), "down a fifth from the last key pressed, 64");
        assert_eq!(at(50, &[]).0, -7.0, "kept with no key down");
        assert_eq!(at(60, &[48, 52, 55]).0, 3.0, "a chord on one tick: lowest first, so 52 to 55");
        assert_eq!(at(70, &[]).0, 3.0);
        assert_eq!(at(80, &[55]).0, 0.0, "the same key again");
    }

    /// key_rate_hz is the presses of the last 2 s over 2 s on the tick clock: a release is not a
    /// press, each key of a chord is one, and a press leaves the count 2 s after it landed.
    #[test]
    fn key_rate_hz_counts_the_presses_of_the_last_two_seconds() {
        let mut r = gesture_runner("key_rate_hz", [0.0, 4.0]);
        let mut at = |k: u32, keys: &[u8]| {
            let cc = play(&mut r, k, keys);
            (r.key_gesture().rate_hz, cc)
        };
        assert_eq!(at(0, &[60]).0, 0.5, "a key down at the start is a press");
        assert_eq!(at(10, &[]).0, 0.5);
        assert_eq!(at(50, &[62]).0, 1.0);
        assert_eq!(at(100, &[62, 64]), (1.5, Some(unit_to_cc(0.375))), "three presses in 2 s, and a rule reads it");
        assert_eq!(at(110, &[62]).0, 1.5, "one of two let go: not a press");
        assert_eq!(at(199, &[62]).0, 1.5);
        assert_eq!(at(200, &[62]).0, 1.0, "the press at 0 s is 2 s old");
        assert_eq!(at(210, &[62, 65, 69]).0, 2.0, "two more keys on one tick: two presses");
        assert_eq!(at(250, &[62, 65, 69]).0, 1.5);
        assert_eq!(at(300, &[62, 65, 69]).0, 1.0, "held keys press nothing");
        assert_eq!(at(410, &[]).0, 0.0);
    }

    /// The gesture is the keyboard's, not the policy's: update_policy keeps the presses behind it.
    #[test]
    fn the_key_gesture_carries_over_update_policy() {
        let mut r = gesture_runner("key_held_s", [0.0, 2.0]);
        play(&mut r, 0, &[60]);
        play(&mut r, 10, &[60, 67]);
        r.replace(gesture_runner("key_interval_semitones", [-12.0, 12.0]).policy().clone());
        play(&mut r, 60, &[60, 67]);
        let g = r.key_gesture();
        assert!(near(g.held_s, 0.5), "{g:?}");
        assert_eq!((g.interval_semitones, g.rate_hz), (7.0, 1.0));
    }

    #[test]
    fn physical_units_go_through_the_fields_curve() {
        let p = policy(vec![json!({"id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [-60, 0], "to": [200, 2000], "unit": "physical"}, "target": {"field": "cutoff", "panels": [3]}})]);
        let mut r = Runner::new(p);
        let w = r.tick(0.0, &level(0.0), &HardwarePatch::default());
        assert_eq!(w[0].value, unit_to_cc(curves::CUTOFF.inverse(2000.0).knob as f32));
    }

    /// A physical cutoff is read on the key sounding on its panel, not the A3
    /// table. 2000 Hz on RIGHT while RIGHT holds B5 (83) is B5's knob (CC 23 by its table), not
    /// A3's (CC 50); a key held on the keyboard moves LEFT's onto that key; with nothing
    /// sounding, both read A3.
    #[test]
    fn a_physical_cutoff_is_read_on_the_key_sounding_on_its_panel() {
        let mut spec = spec_of(vec![json!({"id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0, "max_rate_hz": 100,
            "map": {"kind": "linear", "from": [-60, 0], "to": [200, 2000], "unit": "physical"}, "target": {"field": "cutoff", "panels": [1, 3]}})]);
        spec.held_notes = Some(SwitchNotes { panel: 3, keys: vec![83], velocity: None });
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let live = HardwarePatch::default();
        let cc = |key: u8| unit_to_cc(curves::cutoff_on_key(key).inverse(2000.0).knob as f32);
        let (a3, b5, c5) = (cc(57), cc(83), cc(72));
        assert_eq!((a3, b5), (unit_to_cc(curves::CUTOFF.inverse(2000.0).knob as f32), 23), "B5's table: 1945 Hz at 0.18, 2431 at 0.21");
        assert!(a3 == 50 && c5 + 4 < a3, "{a3} {c5}");
        let by_panel = |w: &[Write]| w.iter().filter_map(|w| match w.target { CcTarget::Panel(p) => Some((p, w.value)), _ => None }).collect::<Vec<_>>();
        assert_eq!(by_panel(&r.tick(0.0, &level(0.0), &live)), [(0, a3), (2, a3)], "nothing sounds yet");
        // The held note starts at 20 ms; the tick after it reads RIGHT on B5.
        assert!(by_panel(&r.tick(0.02, &level(0.0), &live)).is_empty());
        assert_eq!(r.keys_sounding(&[]), [57, 57, 83], "only RIGHT sounds a note, and no key is held");
        assert_eq!(r.keys_sounding(&[64, 60]), [60, 60, 83], "the keyboard's lowest key on LEFT and on a panel with none of its own");
        assert_eq!(by_panel(&r.tick(0.03, &level(0.0), &live)), [(2, b5)]);
        let held = PolicyInputs { keys: vec![72, 76], ..level(0.0) };
        assert_eq!(by_panel(&r.tick(0.04, &held, &live)), [(0, c5)], "LEFT plays the keyboard's C5");
    }

    #[test]
    fn invalid_policies_say_what_is_wrong_and_where() {
        let bad = |rules: Vec<Value>| {
            Policy::new(spec_of(rules)).unwrap_err()
        };
        let lin = json!({"kind": "linear", "from": [0, 1], "to": [0, 1]});
        let e = bad(vec![json!({"id": "a", "input": "time_s", "map": lin, "target": {"field": "reso_4", "panels": [1]}})]);
        assert!(e.contains("rules[0] (a): target: \"reso_4\" is not a field"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "time_s", "map": lin, "hysteresis_steps": 0.5, "target": {"field": "cutoff", "panels": [1]}})]);
        assert!(e.contains("hysteresis_steps 0.5"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "voice_level_dbfs", "map": {"kind": "follow"}, "target": {"field": "reso_1", "panels": [1]}})]);
        assert!(e.contains("follow needs a Hz input"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "voice_f1_hz", "map": {"kind": "follow"}, "target": {"field": "peak", "panels": [1]}})]);
        assert!(e.contains("follow needs a field measured in Hz"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "time_s", "map": lin, "target": {"field": "ch1_volume", "panels": [1]}})]);
        assert!(e.contains("mixer field"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "time_s", "map": lin, "target": {"field": "sg_mod_on", "panels": [1]}})]);
        assert!(e.contains("continuous fields only"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "time_s", "map": lin, "target": {"field": "cutoff", "panels": [4]}})]);
        assert!(e.contains("panel 4"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "time_s", "map": lin, "max_rate_hz": 200, "target": {"field": "cutoff", "panels": [1]}})]);
        assert!(e.contains("max_rate_hz 200"), "{e}");
        let e = bad(vec![json!({"id": "a", "input": "time_s", "map": lin, "range": [0.5, 1.5], "target": {"field": "cutoff", "panels": [1]}})]);
        assert!(e.contains("range"), "{e}");
        let e = bad(vec![
            json!({"id": "a", "input": "time_s", "map": lin, "target": {"field": "cutoff", "panels": [1, 2]}}),
            json!({"id": "b", "input": "time_s", "map": lin, "target": {"field": "cutoff", "panels": [2]}}),
        ]);
        assert!(e.contains("rules[1] (b): P2 cutoff is written by rule a too"), "{e}");
        let fields = ["cutoff", "peak", "reso_1", "reso_2", "reso_3", "expand", "em_attack", "em_decay", "em_release", "em_sustain", "reso_intensity"];
        let at_bound: Vec<Value> = fields.iter().map(|f| json!({"id": f, "input": "time_s", "map": lin, "target": {"field": f, "panels": [1, 2, 3]}})).collect();
        let mut many = at_bound.clone();
        many.push(json!({"id": "mg1_freq", "input": "time_s", "map": lin, "target": {"field": "mg1_freq", "panels": [1]}}));
        assert!(bad(many).contains("34 outputs"), "a policy past the output bound is refused");
        assert!(Policy::new(spec_of(at_bound)).is_ok(), "33 outputs is at the bound");
        assert!(Policy::from_json(&json!({"name": "t", "rules": [], "loop": true})).unwrap_err().contains("unknown field `loop`"));
    }

    #[test]
    fn replace_keeps_a_rules_state_by_id_so_the_swap_moves_nothing() {
        let rules = |hi: f32| {
            vec![json!({"id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0,
                "map": {"kind": "linear", "from": [-60, 0], "to": [0, hi]}, "target": {"field": "ch_volume", "panels": [1]}})]
        };
        let live = HardwarePatch::default();
        let mut r = Runner::new(policy(rules(1.0)));
        assert_eq!(r.tick(0.0, &level(-30.0), &live)[0].value, 64);
        r.replace(policy(rules(1.0)));
        assert!(r.tick(DT, &level(-30.0), &live).is_empty(), "same rule, same value: nothing sent");
        r.replace(policy(rules(0.5)));
        assert_eq!(r.tick(2.0 * DT, &level(-30.0), &live)[0].value, 32, "the new map applies at the next tick");
        assert_eq!(r.report()["rules"][0]["outputs"][0]["ccs_sent"], 2, "the count carried over");
    }

    #[test]
    fn duck_release_inside_interval_waits_for_first_allowed_tick() {
        let mut tick = duck_ticks();
        assert_eq!(tick(0, 100.0, -98.0), [98]);
        assert!(tick(1, 100.0, -100.0).is_empty());
        assert!(tick(3, 100.0, -100.0).is_empty());
        assert_eq!(tick(4, 100.0, -100.0), [100]);
        assert!(tick(8, 101.0, -100.0).is_empty());
    }

    #[test]
    fn duck_release_restores_staggered_outputs_at_their_own_rate_limit() {
        let mut r = Runner::new(policy(vec![json!({
            "id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0, "hysteresis_steps": 3, "max_rate_hz": 25,
            "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "range": [0.2, 0.8],
            "target": {"field": "ch_volume", "panels": [1, 2]},
            "duck": {"input": "voice_consonant_dbfs", "from": [-100, 0], "attack_ms": 5, "release_ms": 40}
        })]));
        let mut live = HardwarePatch::default();
        let volume = |cc, value| Write { target: CcTarget::Mixer, cc, value };
        let mut tick = |k: u32, db, live: &HardwarePatch| {
            let inputs = PolicyInputs { consonant_dbfs: Some(db), ..level(0.0) };
            r.tick(f64::from(k) * DT, &inputs, live)
        };
        let (a, b) = (mixer::CH1_VOLUME, mixer::CH2_VOLUME);
        assert_eq!(tick(0, -99.0, &live), [volume(a, 101), volume(b, 101)]);

        // Stagger the last sends by making each panel hot one tick apart.
        for (k, panel, cc) in [(4, 0, a), (5, 1, b)] {
            live.set(CcTarget::Panel(panel), panel::DLPF_PEAK, 110);
            live.set(CcTarget::Panel(panel), panel::RESO_INT, 110);
            assert_eq!(tick(k, -99.0, &live), [volume(cc, CAP_SINGLE)]);
        }

        // Once cool, full gain wants 102, inside the three-step hysteresis from 100.
        live = HardwarePatch::default();
        assert!(tick(6, -100.0, &live).is_empty());
        assert!(tick(7, -100.0, &live).is_empty());
        assert_eq!(tick(8, -100.0, &live), [volume(a, 102)]);
        assert_eq!(tick(9, -100.0, &live), [volume(b, 102)]);

        // Full duck still respects each new 40 ms interval and the lower bound.
        assert!(tick(10, 0.0, &live).is_empty());
        assert!(tick(11, 0.0, &live).is_empty());
        assert_eq!(tick(12, 0.0, &live), [volume(a, 25)]);
        assert_eq!(tick(13, 0.0, &live), [volume(b, 25)]);
    }

    fn duck_ticks() -> impl FnMut(u32, f32, f32) -> Vec<u8> {
        let mut r = Runner::new(policy(vec![json!({
            "id": "v", "input": "voice_level_dbfs", "smoothing_ms": 0, "hysteresis_steps": 3, "max_rate_hz": 25,
            "map": {"kind": "linear", "from": [0, 127], "to": [0, 1]}, "target": {"field": "ch1_volume"},
            "duck": {"input": "voice_consonant_dbfs", "from": [-100, 0], "attack_ms": 5, "release_ms": 40}
        })]));
        let live = HardwarePatch::default();
        move |k, x, db| {
            let inputs = PolicyInputs { consonant_dbfs: Some(db), ..level(x) };
            r.tick(f64::from(k) * DT, &inputs, &live).into_iter().map(|w| w.value).collect()
        }
    }

    #[test]
    fn re_duck_cancels_a_deferred_release() {
        let mut tick = duck_ticks();
        assert_eq!(tick(0, 100.0, -98.0), [98]);
        assert!(tick(1, 100.0, -100.0).is_empty());
        assert!(tick(2, 100.0, -97.0).is_empty());
        assert!(tick(4, 100.0, -97.0).is_empty());
        assert_eq!(tick(5, 100.0, -100.0), [100]);
    }

    #[test]
    fn already_restored_release_does_not_bypass_later_hysteresis() {
        let mut tick = duck_ticks();
        assert_eq!(tick(0, 100.0, -98.0), [98]);
        assert!(tick(1, 98.0, -100.0).is_empty());
        assert!(tick(4, 99.0, -100.0).is_empty());
    }

    #[test]
    fn steady_full_gain_respects_hysteresis() {
        let mut tick = duck_ticks();
        assert_eq!(tick(0, 100.0, -100.0), [100]);
        assert!(tick(4, 102.0, -100.0).is_empty());
        assert_eq!(tick(5, 104.0, -100.0), [104]);
    }

    /// A duck scales its rule's value by a gain that falls within its attack and climbs linearly
    /// over its release; the last step back to 1 is sent past the hysteresis; update_policy keeps
    /// the gain; a bad duck is refused. Seen failing three ways: with the attack and release
    /// swapped in `Duck::step` (the second tick sent 76, not 0), with the release's send past the
    /// hysteresis taken out (nothing sent on the last tick), and with replace dropping the gain
    /// (102, not 51, after the swap).
    #[test]
    fn a_duck_falls_fast_comes_back_over_its_release_and_survives_a_swap() {
        let rules = || {
            vec![json!({"id": "v", "input": "time_s", "smoothing_ms": 0, "hysteresis_steps": 3, "max_rate_hz": 100,
                "map": {"kind": "linear", "from": [0, 1000], "to": [0.8, 0.8]}, "target": {"field": "ch_volume", "panels": [1]},
                "duck": {"input": "voice_consonant_dbfs", "from": [-56, -52], "attack_ms": 5, "release_ms": 40}})]
        };
        let live = HardwarePatch::default();
        let mut r = Runner::new(policy(rules()));
        let at = |db: f32, k: u32| PolicyInputs { consonant_dbfs: Some(db), time_s: f64::from(k) * DT, ..Default::default() };
        let mut sent = Vec::new();
        let mut step = |r: &mut Runner, db: f32, k: u32| {
            let w = r.tick(f64::from(k) * DT, &at(db, k), &live);
            sent.push(w.first().map(|w| w.value));
        };
        step(&mut r, -80.0, 0);
        step(&mut r, -40.0, 1);
        step(&mut r, -40.0, 2);
        step(&mut r, -80.0, 3);
        r.replace(policy(rules()));
        step(&mut r, -80.0, 4);
        step(&mut r, -55.92, 5);
        step(&mut r, -55.92, 6);
        step(&mut r, -80.0, 7);
        // 0.8 of 127 is 102; the gain falls to 0 in one tick, then climbs 0.25 a tick to 0.98
        // (99.6, sent as 100), and the last 1.6 steps to 102 go out past the 3-step hysteresis.
        assert_eq!(sent, vec![Some(102), Some(0), None, Some(25), Some(51), Some(76), Some(100), Some(102)]);
        assert_eq!(r.report()["rules"][0]["duck_gain"], 1.0);
        assert_eq!(policy(rules()).plan()["rules"][0]["duck"]["release_ms"], 40.0);
        let bad = |duck: Value| {
            let mut v = rules();
            v[0]["duck"] = duck;
            Policy::new(spec_of(v)).unwrap_err()
        };
        assert!(bad(json!({"input": "voice_consonant_dbfs", "from": [-50, -50]})).contains("duck.from"));
        assert!(bad(json!({"input": "voice_consonant_dbfs", "from": [-56, -52], "attack_ms": 2000})).contains("duck.attack_ms"));
        assert!(bad(json!({"input": "voice_consonant_dbfs", "from": [-56, -52], "release_ms": -1})).contains("duck.release_ms"));
        assert!(bad(json!({"input": "voice_band_dbfs", "from": [-56, -52]})).contains("duck.input"));
    }

    #[test]
    fn every_factory_policy_is_valid() {
        for name in FACTORY {
            let spec = factory(name, SingChords::Steady).unwrap();
            assert_eq!(spec.name, name);
            let v = serde_json::to_value(&spec).unwrap();
            assert_eq!(Policy::from_json(&v).unwrap().spec(), &spec, "{name} round-trips through JSON");
        }
        assert!(factory("choir", SingChords::Steady).is_none());
    }

    fn band_rule(id: &str, band: [f32; 2], panel: u8) -> Value {
        json!({"id": id, "input": "voice_band_dbfs", "band_hz": band, "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [-60, -30], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [panel]}})
    }

    /// Each voice_band_dbfs rule reads its own band's level: the policy lists every distinct band
    /// once, in order, and a rule reads the level at its band's place. Seen failing with every
    /// band rule reading the first band: CENTER's volume went to 127 with its band at -60.
    #[test]
    fn band_rules_read_their_own_band() {
        let p = policy(vec![band_rule("low", [250.0, 900.0], 1), band_rule("mid", [900.0, 2500.0], 2), band_rule("low2", [250.0, 900.0], 3)]);
        assert_eq!(p.voice_bands(), &[[250.0, 900.0], [900.0, 2500.0]], "a band read twice is listed once");
        assert!(p.needs_voice());
        let mut r = Runner::new(p);
        let w = r.tick(0.0, &PolicyInputs { band_dbfs: vec![-30.0, -60.0], ..Default::default() }, &HardwarePatch::default());
        let vol = |p: usize| w.iter().find(|x| x.cc == mixer::CH_VOLUME[p]).map(|x| x.value);
        assert_eq!((vol(0), vol(1), vol(2)), (Some(127), Some(0), Some(127)));
        let e = Policy::new(spec_of(vec![json!({"id": "b", "input": "voice_band_dbfs", "map": {"kind": "linear", "from": [-60, -30], "to": [0, 1]},
            "target": {"field": "ch_volume", "panels": [1]}})]))
        .unwrap_err();
        assert!(e.contains("needs band_hz"), "{e}");
        let e = Policy::new(spec_of(vec![json!({"id": "b", "input": "voice_level_dbfs", "band_hz": [1, 2], "map": {"kind": "linear", "from": [-60, -30], "to": [0, 1]},
            "target": {"field": "ch_volume", "panels": [1]}})]))
        .unwrap_err();
        assert!(e.contains("band_hz is for voice_band_dbfs, voice_band_own_db and synth_band_dbfs only"), "{e}");
    }

    /// The synth's own output as a policy input: a rule on synth_level_dbfs moves with the synth
    /// fields and not with the mic's, and one on synth_pitch_midi with the synth's pitch. A
    /// synth-only policy needs the synth input and not the mic. Seen failing with the synth
    /// fields reading the mic's: the synth level rule moved with level_dbfs.
    #[test]
    fn synth_rules_read_the_synth_not_the_mic() {
        let p = policy(vec![
            json!({"id": "sv", "input": "synth_level_dbfs", "smoothing_ms": 0,
                "map": {"kind": "linear", "from": [-60, -20], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [1]}}),
            json!({"id": "sp", "input": "synth_pitch_midi", "smoothing_ms": 0,
                "map": {"kind": "linear", "from": [60, 72], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}),
        ]);
        assert!(p.needs_synth());
        assert!(!p.needs_voice(), "the synth's own output is not the voice");
        let mut r = Runner::new(p);
        let live = HardwarePatch::default();
        // Each tick a second apart: at one time the rate window would hold every write after
        // the first tick back.
        let mut now = 0.0f64;
        let mut tick = |r: &mut Runner, level: Option<f32>, pitch: Option<f32>, mic: Option<f32>| {
            now += 1.0;
            r.tick(
                now,
                &PolicyInputs { synth_level_dbfs: level, synth_pitch_midi: pitch, level_dbfs: mic, ..Default::default() },
                &live,
            )
        };
        let w = tick(&mut r, Some(-40.0), Some(60.0), Some(-40.0));
        assert_eq!(w.len(), 2, "both synth rules fire");
        let sv = tick(&mut r, Some(-40.0), Some(60.0), None);
        assert!(sv.is_empty(), "the mic going quiet moves nothing: {sv:?}");
        assert!(tick(&mut r, None, None, Some(-30.0)).is_empty(), "the mic moving moves nothing: the rules read the synth");
        let w = tick(&mut r, Some(-20.0), Some(66.0), None);
        assert_eq!(w.len(), 2, "the synth's own level and pitch move them: {w:?}");
        assert_eq!(r.report()["rules"][0]["smoothed"], -20.0, "synth level smoothed, in dBFS as the report reads it");
        assert_eq!(r.report()["rules"][1]["smoothed"], 66.0, "synth pitch smoothed, in MIDI notes as the report reads it");
    }

    /// A synth band rule's edges go into the policy's synth band list, apart from the mic's, and
    /// it reads the level at its own band's place in that list. Seen failing with the synth band
    /// put into the voice band list: the mic's voice band rule read the synth band's level.
    #[test]
    fn synth_bands_are_listed_apart_from_the_voice_bands() {
        let p = policy(vec![band_rule("voice", [250.0, 900.0], 1), json!({"id": "sb", "input": "synth_band_dbfs", "band_hz": [900.0, 2500.0], "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [-60, -30], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [2]}})]);
        assert_eq!(p.voice_bands(), &[[250.0, 900.0]], "the voice list holds only the voice band");
        assert_eq!(p.synth_bands(), &[[900.0, 2500.0]], "the synth list holds only the synth band");
        assert_eq!(p.plan()["rules"][0]["band_hz"], json!([250.0, 900.0]), "plan names each rule its own band");
        assert_eq!(p.plan()["rules"][1]["band_hz"], json!([900.0, 2500.0]));
        let mut r = Runner::new(p);
        let w = r.tick(
            0.0,
            &PolicyInputs { band_dbfs: vec![-30.0], synth_band_dbfs: vec![-60.0], ..Default::default() },
            &HardwarePatch::default(),
        );
        let vol = |p: usize| w.iter().find(|x| x.cc == mixer::CH_VOLUME[p]).map(|x| x.value);
        assert_eq!((vol(0), vol(1)), (Some(127), Some(0)), "each rule read its own list");
        let e = Policy::new(spec_of(vec![json!({"id": "sb", "input": "synth_band_dbfs", "map": {"kind": "linear", "from": [-60, -30], "to": [0, 1]},
            "target": {"field": "ch_volume", "panels": [1]}})]))
        .unwrap_err();
        assert!(e.contains("synth_band_dbfs needs band_hz"), "{e}");
        let e = Policy::new(spec_of(vec![json!({"id": "s", "input": "synth_level_dbfs", "band_hz": [1, 2], "map": {"kind": "linear", "from": [-60, -20], "to": [0, 1]},
            "target": {"field": "ch_volume", "panels": [1]}})]))
        .unwrap_err();
        assert!(e.contains("band_hz is for voice_band_dbfs, voice_band_own_db and synth_band_dbfs only"), "{e}");
    }

    /// A follow map is written from the synth's loudest partial too, and a switch and a duck are
    /// refused on synth_band_dbfs as on the mic's band.
    #[test]
    fn a_synth_follow_compiles_and_a_synth_band_switch_or_duck_is_refused() {
        let follow = policy(vec![json!({"id": "f", "input": "synth_pitch_hz", "smoothing_ms": 0,
            "map": {"kind": "follow", "scale": 1.0}, "target": {"field": "cutoff", "panels": [1]}})]);
        assert!(follow.needs_synth());
        let mut spec = spec_of(vec![]);
        spec.switches = vec![serde_json::from_value(json!({"id": "s", "input": "synth_band_dbfs", "on_at": 0.6, "off_at": 0.3,
            "patch": {"panel_1": {"sg_mod_on": true}}})).unwrap()];
        let e = Policy::new(spec).unwrap_err();
        assert!(e.contains("a switch cannot read voice_band_dbfs, voice_band_own_db or synth_band_dbfs"), "{e}");
        let e = Policy::new(spec_of(vec![json!({"id": "f", "input": "synth_pitch_hz", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [100, 2000], "to": [0, 1]}, "target": {"field": "ch_volume", "panels": [1]},
            "duck": {"input": "synth_band_dbfs", "from": [-56, -52]}})]))
        .unwrap_err();
        assert!(e.contains("duck.input voice_band_dbfs, voice_band_own_db or synth_band_dbfs"), "{e}");
    }

    /// A policy whose switch `hiss` reads voice_unvoiced with no smoothing, sets RIGHT's MG1
    /// waveform and SG MOD switch, and holds keys 84 and 85 on RIGHT.
    fn switched(hold_ms: f32) -> PolicySpec {
        let mut spec = spec_of(vec![json!({"id": "t", "input": "time_s", "map": {"kind": "linear", "from": [0, 1000], "to": [0.5, 0.5]},
            "target": {"field": "cutoff", "panels": [1]}})]);
        spec.switches = vec![serde_json::from_value(json!({"id": "hiss", "input": "voice_unvoiced", "smoothing_ms": 0, "on_at": 0.6, "off_at": 0.3,
            "hold_ms": hold_ms, "patch": {"panel_3": {"mg1_waveform": "pink_noise", "sg_mod_on": true}},
            "notes": {"panel": 3, "keys": [84, 85]}}))
        .unwrap()];
        spec
    }

    fn unvoiced(x: f32, keys: &[u8]) -> PolicyInputs {
        PolicyInputs { unvoiced: Some(x), keys: keys.to_vec(), ..Default::default() }
    }

    /// The switch turns on at on_at, sets its switch and selector fields, and holds there between
    /// the thresholds; at off_at it puts back what it set. Seen failing with off_at read as on_at
    /// (no hysteresis): a value of 0.45 after on turned it off.
    #[test]
    fn a_switch_sets_its_fields_holds_between_its_thresholds_and_puts_them_back() {
        let mut r = Runner::new(Policy::new(switched(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let step = |r: &mut Runner, t: f64, x: f32, live: &mut HardwarePatch| {
            let w = r.tick(t, &unvoiced(x, &[]), live);
            for x in &w {
                live.set(x.target, x.cc, x.value);
            }
            w
        };
        let before = (live.get(CcTarget::Panel(2), panel::MG1_WAVEFORM), live.get(CcTarget::Panel(2), panel::SG_MOD_ON));
        step(&mut r, 0.0, 0.0, &mut live);
        assert_eq!(r.switch_on("hiss"), Some(false));
        let on = step(&mut r, DT, 1.0, &mut live);
        assert_eq!(r.switch_on("hiss"), Some(true));
        assert!(on.iter().any(|w| (w.target, w.cc, w.value) == (CcTarget::Panel(2), panel::SG_MOD_ON, 127)), "{on:?}");
        let pink = crate::codec::ParamValue::encode(crate::codec::Mg1Waveform::PinkNoise, Codec::Selector(6));
        assert!(on.iter().any(|w| (w.target, w.cc, w.value) == (CcTarget::Panel(2), panel::MG1_WAVEFORM, pink)), "{on:?}");
        for k in 2..20 {
            step(&mut r, k as f64 * DT, 0.45, &mut live);
        }
        assert_eq!(r.switch_on("hiss"), Some(true), "between the thresholds it holds on");
        let off = step(&mut r, 0.3, 0.3, &mut live);
        assert_eq!(r.switch_on("hiss"), Some(false));
        assert_eq!((live.get(CcTarget::Panel(2), panel::MG1_WAVEFORM), live.get(CcTarget::Panel(2), panel::SG_MOD_ON)), before, "{off:?}");
        for k in 31..50 {
            step(&mut r, k as f64 * DT, 0.45, &mut live);
        }
        assert_eq!(r.switch_on("hiss"), Some(false), "between the thresholds it holds off");
    }

    /// An input that flips every tick moves the switch at most once per hold. Seen failing with
    /// the hold ignored: 100 changes in a second.
    #[test]
    fn a_switch_does_not_chatter_past_its_hold() {
        let mut r = Runner::new(Policy::new(switched(100.0)).unwrap());
        let live = HardwarePatch::default();
        for k in 0..100 {
            r.tick(k as f64 * DT, &unvoiced(if k % 2 == 0 { 1.0 } else { 0.0 }, &[]), &live);
        }
        let changes = r.report()["switches"][0]["changes"].as_u64().unwrap();
        assert!((5..=10).contains(&changes), "{changes} changes in 1 s with a 100 ms hold");
    }

    fn quiet_switch(ms: f32) -> PolicySpec {
        let mut spec = switched(0.0);
        spec.switches[0].patch = PartialSemanticPatch::default();
        spec.switches[0].quiet_ms = Some(ms);
        spec
    }

    #[test]
    fn quiet_ms_is_optional_and_only_valid_on_notes_without_a_patch_release_or_character() {
        let old = switched(35.0);
        assert!(serde_json::to_value(&old).unwrap()["switches"][0].get("quiet_ms").is_none());
        assert!(Policy::new(old.clone()).unwrap().plan()["switches"][0].get("quiet_ms").is_none());
        let mut zero = quiet_switch(0.0);
        zero.switches[0].release_ms = Some(0.0);
        Policy::new(zero).unwrap();
        let max = quiet_switch(2000.0);
        assert_eq!(Policy::new(max.clone()).unwrap().plan()["switches"][0]["quiet_ms"], 2000.0);
        assert_eq!(serde_json::from_value::<PolicySpec>(serde_json::to_value(&max).unwrap()).unwrap(), max);
        let refused = |s| assert!(Policy::new(s).unwrap_err().contains("quiet_ms"));
        for ms in [-0.01, 2000.1, f32::NAN, f32::INFINITY] {
            refused(quiet_switch(ms));
        }
        let mut patch = old;
        patch.switches[0].quiet_ms = Some(35.0);
        refused(patch);
        let mut empty = quiet_switch(35.0);
        empty.switches[0].notes = None;
        refused(empty);
        let mut tail = quiet_switch(35.0);
        tail.switches[0].release_ms = Some(1.0);
        refused(tail);
        let mut character = by_switch(0.0, 1, &[84], talker());
        character.switches[0].quiet_ms = Some(35.0);
        refused(character);
        let mut energy = by_switch(0.0, 3, &[84], json!({
            "name": "chirp", "panel": 1,
            "energy_input": {"input": "voice_level_dbfs", "from": [-40, 0], "when": {"switch": "talk", "on": true}}
        }));
        energy.switches[0].quiet_ms = Some(35.0);
        refused(energy);
    }

    #[test]
    fn quiet_ms_tolerates_jitter_but_a_skipped_tick_starts_a_new_interval() {
        for times in [&[10., 19., 30.2, 39.2, 50.4][..], &[10., 20., 35., 45., 55., 65., 70.]] {
            let live = HardwarePatch::default();
            let mut r = Runner::new(Policy::new(quiet_switch(35.0)).unwrap());
            r.tick(0., &unvoiced(1.0, &[]), &live);
            assert_eq!(r.take_notes().len(), 2);
            for (i, &ms) in times.iter().enumerate() {
                r.tick(ms / 1000.0, &unvoiced(0.0, &[]), &live);
                assert_eq!(r.sounding().is_empty(), i + 1 == times.len(), "{ms} ms in {times:?}");
            }
        }
    }

    #[test]
    fn quiet_ms_needs_continuous_quiet_readings_and_does_not_hold_off_an_attack() {
        let live = HardwarePatch::default();
        for interruption in [None, Some(f32::NAN), Some(0.45), Some(1.0), Some(0.0)] {
            let mut r = Runner::new(Policy::new(quiet_switch(35.0)).unwrap());
            let mut hear = |ms: u32, unvoiced| {
                r.tick(f64::from(ms) / 1000.0, &PolicyInputs { unvoiced, ..Default::default() }, &live);
                r.take_notes()
            };
            let notes = |velocity| [84, 85].map(|note| NoteEvent { panel: 2, note, velocity });
            assert_eq!(hear(0, Some(1.0)), notes(64));
            for ms in [10, 20, 30] {
                assert!(hear(ms, Some(0.3)).is_empty());
            }
            if interruption != Some(0.0) {
                assert!(hear(40, interruption).is_empty());
            }
            for ms in [50, 60, 70, 80, 84] {
                assert!(hear(ms, Some(0.3)).is_empty(), "interruption {interruption:?}, {ms} ms");
            }
            assert_eq!(hear(85, Some(0.3)), notes(0));
            assert_eq!(hear(95, Some(0.6)), notes(64));
        }
    }

    #[test]
    fn quiet_ms_keeps_no_keys_after_switch_removal_and_never_restarts_a_released_note() {
        let live = HardwarePatch::default();
        let mut release = quiet_switch(35.0);
        release.switches[0].quiet_ms = None;
        release.switches[0].release_ms = Some(100.0);
        let mut r = Runner::new(Policy::new(release).unwrap());
        let hear = |r: &mut Runner, tick: u32, level| {
            r.tick(f64::from(tick) * DT, &unvoiced(level, &[]), &live);
            r.take_notes()
        };
        let off = [84, 85].map(|note| NoteEvent { panel: 2, note, velocity: 0 });
        assert_eq!(hear(&mut r, 0, 1.0).len(), 2);
        assert_eq!(hear(&mut r, 1, 0.0), off);
        r.replace(Policy::new(quiet_switch(35.0)).unwrap());
        assert!(hear(&mut r, 2, 0.0).is_empty());
        assert_eq!(hear(&mut r, 3, 1.0).len(), 2);
        assert!(hear(&mut r, 4, 0.0).is_empty());
        let mut removed = quiet_switch(35.0);
        removed.switches.clear();
        r.replace(Policy::new(removed).unwrap());
        assert_eq!(hear(&mut r, 5, 0.0), off);
        assert!(r.sounding().is_empty());
        assert!(hear(&mut r, 6, 1.0).is_empty());
    }

    #[test]
    fn quiet_ms_releases_on_slow_callbacks_only_when_both_clocks_advance_together() {
        let live = HardwarePatch::default();
        // Capture delivers 2048 frames at a time. The policy ticks more often than
        // the input, so it reads the same endpoint four or five times in a row.
        for rate in [44100., 48000., 51200.] {
            let mut r = Runner::new(Policy::new(quiet_switch(35.)).unwrap());
            for tick in 0..=24 {
                let now = f64::from(tick) * DT;
                let block = (now * rate / 2048.).floor();
                let input = PolicyInputs {
                    voice_window_end_s: Some(block * 2048. / rate),
                    ..unvoiced(if block == 0. || block == 3. { 1. } else { 0. }, &[])
                };
                r.tick(now, &input, &live);
                let notes = r.take_notes();
                let prior = (f64::from(tick - 1) * DT * rate / 2048.).floor();
                let event = prior != block && matches!(block as i32, 0 | 2 | 3 | 5);
                assert_eq!(notes.len(), if event { 2 } else { 0 }, "{rate} Hz tick {tick}");
                assert_eq!(r.sounding().is_empty(), block == 2. || block >= 5., "{rate} Hz tick {tick}");
            }
        }
    }

    #[test]
    fn quiet_ms_retires_a_lost_mic_before_reading_its_replacement() {
        let live = HardwarePatch::default();
        let mut r = Runner::new(Policy::new(quiet_switch(35.)).unwrap());
        let mut tick = |i: u32, end, lost, x| {
            let input = PolicyInputs { voice_window_end_s: end, voice_input_lost: lost, ..unvoiced(x, &[]) };
            r.tick(f64::from(i) * DT, &input, &live);
            r.take_notes()
        };
        let notes = |velocity| [84, 85].map(|note| NoteEvent { panel: 2, note, velocity });
        assert_eq!(tick(0, Some(300.), false, 1.), notes(64));
        assert!(tick(1, Some(300.01), false, 0.).is_empty());
        // An out-of-order reading alone cannot claim a new clock.
        assert!(tick(2, Some(0.01), false, 0.).is_empty());
        // A delivery on the tick of the loss must not hide the release.
        assert_eq!(tick(3, Some(0.02), true, 1.), notes(0));
        assert_eq!(tick(4, Some(0.03), false, 1.), notes(64));
        assert_eq!(tick(5, None, true, 0.), notes(0));
        assert!(tick(6, None, true, 0.).is_empty());
        // When already off, the new input may only have one tick of sound.
        assert_eq!(tick(7, Some(0.02), true, 1.), notes(64));
        // An audio jump can't complete the quiet interval ahead of a fresh start.
        for (i, end) in (8..).zip([0.03, 0.04, 0.05, 0.20, 0.21, 0.22, 0.23]) {
            assert!(tick(i, Some(end), false, 0.).is_empty());
        }
        assert_eq!(tick(15, Some(0.24), false, 0.), notes(0));
    }

    #[test]
    fn quiet_ms_keeps_a_mirrored_key_when_a_mixed_policy_loses_the_mic() {
        let mut spec = quiet_switch(35.);
        spec.rules = spec_of(vec![json!({"id":"keys", "input":"keys_held",
            "map":{"kind":"linear", "from":[0,1], "to":[0,0.3]}, "target":{"field":"ch_volume", "panels":[1]}})]).rules;
        spec.mirror_keys = Some(MirrorKeys { panels: vec![3], velocity: None, multi_channel_only: None });
        let policy = Policy::new(spec).unwrap();
        assert!(policy.keys_suffice());
        let mut r = Runner::new(policy);
        let live = HardwarePatch::default();
        let mut tick = |i: u32, input| {
            r.tick(f64::from(i) * DT, &input, &live);
            r.take_notes()
        };
        let mic = PolicyInputs { voice_window_end_s: Some(300.), level_dbfs: Some(-30.), ..unvoiced(1., &[84]) };
        assert_eq!(tick(0, mic).len(), 2);
        let lost = PolicyInputs { voice_input_lost: true, keys: vec![84], ..Default::default() };
        assert_eq!(tick(1, lost), [NoteEvent { panel: 2, note: 85, velocity: 0 }]);
        assert_eq!(tick(2, PolicyInputs::default()), [NoteEvent { panel: 2, note: 84, velocity: 0 }]);
    }

    #[test]
    fn quiet_ms_uses_fresh_microphone_windows_and_elapsed_time_together() {
        let mut spec = quiet_switch(35.0);
        let sw = &mut spec.switches[0];
        sw.input = PolicyInput::VoiceLevelDbfs;
        sw.on_at = -74.;
        sw.off_at = -90.;
        let live = HardwarePatch::default();
        let listen = |r: &mut Runner, tick: u32, end_ms: Option<f64>, level| {
            let input = PolicyInputs { level_dbfs: Some(level), voice_window_end_s: end_ms.map(|ms| ms / 1000.), ..Default::default() };
            r.tick(f64::from(tick) * DT, &input, &live);
            r.take_notes()
        };
        for bad in [None, Some(f64::NAN), Some(24.), Some(-1.)] {
            let mut r = Runner::new(Policy::new(spec.clone()).unwrap());
            assert_eq!(listen(&mut r, 0, Some(0.), -50.).len(), 2);
            for i in 1..4 {
                assert!(listen(&mut r, i, Some(f64::from(i) * 10.), -100.).is_empty());
            }
            for i in 4..10 {
                assert!(listen(&mut r, i, bad, -100.).is_empty(), "{bad:?} at tick {i}");
            }
            for i in 10..14 {
                assert!(listen(&mut r, i, Some(f64::from(i) * 10.), -100.).is_empty());
            }
            assert_eq!(listen(&mut r, 14, Some(140.), -100.).len(), 2);
        }
        let mut r = Runner::new(Policy::new(spec).unwrap());
        assert_eq!(listen(&mut r, 0, Some(0.), -50.).len(), 2);
        // Neither frozen audio nor a catch-up burst counts as uninterrupted quiet.
        for i in 1..11 {
            assert!(listen(&mut r, i, Some(10.), -100.).is_empty());
        }
        for (i, end) in (11..).zip([30., 50., 70., 70., 70.]) {
            assert!(listen(&mut r, i, Some(end), -100.).is_empty(), "tick {i}");
        }
        assert_eq!(listen(&mut r, 16, Some(90.), -100.).len(), 2);
        assert_eq!(listen(&mut r, 17, Some(100.), -50.).len(), 2);
        // A callback every second tick can still prove continuous quiet.
        for (i, end) in (18..).zip([120., 120., 140., 140.]) {
            assert!(listen(&mut r, i, Some(end), -100.).is_empty());
        }
        assert_eq!(listen(&mut r, 22, Some(160.), -100.).len(), 2);
        assert_eq!(listen(&mut r, 23, Some(170.), -50.).len(), 2);
        for i in 24..31 {
            let end = 180. + f64::from(i - 24) * 5.;
            assert!(listen(&mut r, i, Some(end), -100.).is_empty(), "slow input, tick {i}");
        }
        assert_eq!(listen(&mut r, 31, Some(215.), -100.).len(), 2);
    }

    #[test]
    fn quiet_ms_does_not_transfer_a_silent_hold_to_new_keys_or_panels() {
        let live = HardwarePatch::default();
        for (panel, keys) in [(3, vec![85, 86]), (2, vec![84, 85])] {
            let mut r = Runner::new(Policy::new(quiet_switch(35.)).unwrap());
            r.tick(0., &unvoiced(1., &[]), &live);
            assert_eq!(r.take_notes().len(), 2);
            r.tick(DT, &unvoiced(0., &[]), &live);
            assert!(r.take_notes().is_empty());
            let mut next = quiet_switch(35.);
            next.switches[0].notes = Some(SwitchNotes { panel, keys: keys.clone(), velocity: None });
            r.replace(Policy::new(next).unwrap());
            r.tick(2. * DT, &unvoiced(0., &[]), &live);
            assert_eq!(r.take_notes(), [84, 85].map(|note| NoteEvent { panel: 2, note, velocity: 0 }));
            assert!(r.sounding().is_empty());
            r.tick(3. * DT, &unvoiced(1., &[]), &live);
            assert_eq!(r.take_notes(), keys.into_iter().map(|note| NoteEvent { panel: panel - 1, note, velocity: 64 }).collect::<Vec<_>>());
        }
    }

    fn mirrored(panels: &[u8]) -> Policy {
        let mut spec = switched(0.0);
        spec.mirror_keys = Some(MirrorKeys { panels: panels.to_vec(), velocity: None, multi_channel_only: None });
        Policy::new(spec).unwrap()
    }

    /// Keys held are mirrored onto CENTER and RIGHT at the keyboard's velocity and released with
    /// the key; while the switch is on RIGHT drops the mirrored keys for its own, and takes them
    /// back when it turns off. Seen failing with the release step skipped: key 64 stayed on.
    #[test]
    fn mirrored_keys_follow_the_keyboard_and_give_way_to_a_switchs_notes() {
        let mut r = Runner::new(mirrored(&[2, 3]));
        let live = HardwarePatch::default();
        let ev = |p: u8, n: u8, v: u8| NoteEvent { panel: p, note: n, velocity: v };
        r.tick(0.0, &unvoiced(0.0, &[64, 60]), &live);
        assert_eq!(r.take_notes(), vec![ev(1, 60, 64), ev(1, 64, 64), ev(2, 60, 64), ev(2, 64, 64)]);
        assert_eq!(ev(1, 60, 64).midi(), [0x91, 60, 64], "CENTER plays on channel 2");
        r.tick(DT, &unvoiced(0.0, &[60]), &live);
        assert_eq!(r.take_notes(), vec![ev(1, 64, 0), ev(2, 64, 0)]);
        assert_eq!(ev(2, 64, 0).midi(), [0x82, 64, 0]);
        r.tick(2.0 * DT, &unvoiced(1.0, &[60]), &live);
        assert_eq!(r.take_notes(), vec![ev(2, 60, 0), ev(2, 84, 64), ev(2, 85, 64)], "RIGHT's mirrored key gives way to the hiss");
        r.tick(3.0 * DT, &unvoiced(0.0, &[60]), &live);
        assert_eq!(r.take_notes(), vec![ev(2, 84, 0), ev(2, 85, 0), ev(2, 60, 64)]);
        r.tick(4.0 * DT, &unvoiced(0.0, &[]), &live);
        assert_eq!(r.take_notes(), vec![ev(1, 60, 0), ev(2, 60, 0)]);
        assert!(r.sounding().is_empty());
    }

    /// No more than `MAX_NOTES` sound at once: 20 keys mirrored onto two panels are 40 notes, and
    /// 32 start. Seen failing with the cap off: 40 started.
    #[test]
    fn the_note_cap_holds_a_run_to_its_most_notes() {
        let mut r = Runner::new(mirrored(&[2, 3]));
        let keys: Vec<u8> = (60..80).collect();
        r.tick(0.0, &unvoiced(0.0, &keys), &HardwarePatch::default());
        let on = r.take_notes();
        assert_eq!(on.len(), MAX_NOTES, "{} notes", on.len());
        assert_eq!(r.sounding().len(), MAX_NOTES);
        assert_eq!(r.report()["notes"]["most_left_out_by_the_cap"], 8);
    }

    /// What the cap leaves out is keys, never the sung chord: with 20 keys mirrored onto CENTER and
    /// RIGHT and a three-voice chord sung over them, the whole chord sounds. Seen failing with the
    /// mirrored keys counted before the sung notes: none of the chord started.
    #[test]
    fn the_note_cap_leaves_out_keys_before_the_sung_chord() {
        let mut spec = switched(0.0);
        spec.mirror_keys = Some(MirrorKeys { panels: vec![2, 3], velocity: None, multi_channel_only: None });
        let voices = [(1, 0), (2, 7), (3, 16)].map(|(panel, semitones)| SungVoice { panel, semitones }).to_vec();
        spec.sung_notes = Some(SungNotes { voices, keys_first_ms: None, ..listening(0.0) });
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let keys: Vec<u8> = (71..91).collect();
        for k in 1..60u32 {
            let t = f64::from(k) / TICK_HZ;
            let hz = PolicyInputs { keys: keys.clone(), unvoiced: Some(0.0), pitch_midi: Some(50.0), level_dbfs: Some(-20.0), hf_share: Some(0.1), time_s: t, ..Default::default() };
            r.tick(t, &hz, &HardwarePatch::default());
        }
        assert_eq!(r.sounding().len(), MAX_NOTES);
        for note in [(0, 50), (1, 57), (2, 66)] {
            assert!(r.sounding().contains(&note), "{note:?} of the chord is missing: {:?}", r.sounding());
        }
    }

    /// Every note a sung chord plays is on the keyboard, whatever the key, the note sung and the
    /// voices' given semitones: a diminished fifth sounds a semitone over what it was given, and
    /// the fold keeps room for it. Seen failing with room for the given semitones alone: F6 in
    /// F sharp major with a voice at 7 played key 97.
    #[test]
    fn a_sung_chord_stays_on_the_keyboard() {
        for scale in SingScale::ALL {
            for tonic in Tonic::ALL {
                for given in 0..=24u8 {
                    let key = Some(SingKey { tonic, scale });
                    let voices = vec![SungVoice { panel: 1, semitones: 0 }, SungVoice { panel: 2, semitones: given }];
                    let mut errors = Vec::new();
                    let s = compile_sung(&SungNotes { voices, key, ..listening(0.0) }, &mut errors);
                    assert!(errors.is_empty(), "{errors:?}");
                    for sung in 24..=108 {
                        for v in [0, given] {
                            let plays = i32::from(s.root(sung)) + s.interval(sung, v);
                            assert!((i32::from(NOTE_MIN)..=i32::from(NOTE_MAX)).contains(&plays), "{key:?} sung {sung}, a voice at {v}: key {plays}");
                        }
                    }
                }
            }
        }
    }

    /// A list of notes names keys the synth has, C3 to C7: it sounds none outside them, so a key
    /// past either end is refused by name and not held in silence. Seen failing with the check at
    /// 127, which took 47 and 97.
    #[test]
    fn a_list_of_notes_holds_only_keys_the_synth_has() {
        let held = |k: u8| {
            let mut spec = switched(0.0);
            spec.held_notes = Some(SwitchNotes { panel: 1, keys: vec![k], velocity: None });
            Policy::new(spec)
        };
        assert!(held(48).is_ok() && held(96).is_ok(), "both ends of the keyboard");
        for k in [0, 47, 97, 128] {
            let e = held(k).unwrap_err();
            assert!(e.contains(&format!("held_notes.keys: {k} is not on the keyboard (48 to 96)")), "{e}");
        }
        let mut spec = switched(0.0);
        spec.switches[0].notes = Some(SwitchNotes { panel: 3, keys: vec![97], velocity: None });
        assert!(Policy::new(spec).unwrap_err().contains("97 is not on the keyboard"));
    }

    /// A note-on stays a note-on: a velocity past 127 is sent as 127. Seen failing with the bytes
    /// masked to 7 bits, which sent velocity 128 as 0, a note-off.
    #[test]
    fn a_note_on_is_never_sent_as_a_note_off() {
        assert_eq!(NoteEvent { panel: 0, note: 60, velocity: 128 }.midi(), [0x90, 60, 127]);
        assert_eq!(NoteEvent { panel: 1, note: 128, velocity: 64 }.midi(), [0x91, 127, 64]);
        assert_eq!(NoteEvent { panel: 2, note: 60, velocity: 0 }.midi(), [0x82, 60, 0]);
    }

    /// Two rules share an output when gated on opposite states of one switch: the one in force
    /// writes, and the other sends at once when its state returns, even a value it sent before.
    /// Seen failing with no reset on the state's return: the off rule sent nothing after the
    /// switch had been on.
    #[test]
    fn gated_rules_take_turns_on_one_output() {
        let mut spec = switched(0.0);
        let hold = |id: &str, v: f32, on: bool| {
            json!({"id": id, "input": "time_s", "smoothing_ms": 0, "map": {"kind": "linear", "from": [0, 1000], "to": [v, v]},
                "target": {"field": "reso_1", "panels": [3]}, "when": {"switch": "hiss", "on": on}})
        };
        spec.rules.push(rule(hold("voiced", 0.3, false)));
        spec.rules.push(rule(hold("hissing", 0.9, true)));
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let mut live = HardwarePatch::default();
        let mut reso = |r: &mut Runner, t: f64, x: f32| {
            for w in r.tick(t, &unvoiced(x, &[]), &live) {
                live.set(w.target, w.cc, w.value);
            }
            live.get(CcTarget::Panel(2), panel::RESO_1)
        };
        assert_eq!(reso(&mut r, 0.0, 0.0), unit_to_cc(0.3));
        assert_eq!(reso(&mut r, DT, 1.0), unit_to_cc(0.9));
        assert_eq!(reso(&mut r, 2.0 * DT, 0.0), unit_to_cc(0.3), "the off rule sends again when the switch turns off");
        let e = Policy::new(spec_of(vec![hold("a", 0.3, false)])).unwrap_err();
        assert!(e.contains("does not have"), "{e}");
    }

    /// An output two rules take turns on counts once in `most_ccs_per_tick`, since a tick runs
    /// only one of them; it still counts twice against `MAX_OUTPUTS`. Seen failing with every
    /// output counted: the shared output added 2.
    #[test]
    fn an_output_two_rules_take_turns_on_counts_once_per_tick() {
        let mut spec = switched(0.0);
        let base = Policy::new(spec.clone()).unwrap();
        let hold = |id: &str, on: bool| {
            json!({"id": id, "input": "time_s", "smoothing_ms": 0, "map": {"kind": "linear", "from": [0, 1], "to": [0, 1]},
                "target": {"field": "reso_1", "panels": [3]}, "when": {"switch": "hiss", "on": on}})
        };
        spec.rules.push(rule(hold("voiced", false)));
        spec.rules.push(rule(hold("hissing", true)));
        let p = Policy::new(spec).unwrap();
        assert_eq!(p.outputs(), base.outputs() + 2);
        assert_eq!(p.most_ccs_per_tick(), base.most_ccs_per_tick() + 1);
    }

    /// Talkbox copies the keys from LEFT to as many panels as the setting says, its copies do not
    /// make it need multi-channel mode, and on a single-channel synth it copies none. Seen failing
    /// with `talkbox_mirror` copying to no panel: "two: CENTER", left [] right [1].
    #[test]
    fn talkbox_plays_the_keys_on_the_panels_the_settings_say() {
        let on = |n: u8| {
            let singing = Singing { talkbox_panels: n, ..Default::default() };
            let mut r = Runner::new(Policy::new(stage_mode("talkbox", 0.0, singing).unwrap()).unwrap());
            let inputs = PolicyInputs { keys: vec![48], ..Default::default() };
            r.tick(0.0, &inputs, &HardwarePatch::default());
            let mut panels: Vec<u8> = r.take_notes().iter().filter(|e| e.velocity > 0).map(|e| e.panel).collect();
            panels.sort_unstable();
            panels
        };
        assert_eq!(on(1), Vec::<u8>::new(), "one panel: LEFT plays the key itself");
        assert_eq!(on(2), vec![1], "two: CENTER");
        assert_eq!(on(3), vec![1, 2], "three: CENTER and RIGHT");
        let talkbox = Policy::new(factory("talkbox", Singing::default()).unwrap()).unwrap();
        assert!(!talkbox.plays_notes(), "its copies do not make it need multi-channel mode");
        let mut r = Runner::new(talkbox.on_single_channel());
        r.tick(0.0, &PolicyInputs { keys: vec![48], ..Default::default() }, &HardwarePatch::default());
        assert!(r.take_notes().is_empty(), "on a single-channel synth it copies nothing");
    }

    #[test]
    fn invalid_switches_and_mirrors_say_what_is_wrong() {
        let bad = |f: &dyn Fn(&mut PolicySpec)| {
            let mut spec = switched(0.0);
            f(&mut spec);
            Policy::new(spec).unwrap_err()
        };
        let e = bad(&|s| s.switches[0].off_at = 0.7);
        assert!(e.contains("must be above off_at"), "{e}");
        let e = bad(&|s| s.switches[0].release_ms = Some(2001.0));
        assert!(e.contains("release_ms 2001 is outside"), "{e}");
        let e = bad(&|s| s.switches[0].patch.mixer = Some(crate::semantic::PartialMixerParams { ch3_on: Some(false), ..Default::default() }));
        assert!(e.contains("not the mixer"), "{e}");
        let e = bad(&|s| s.switches[0].patch.panel_3.as_mut().unwrap().temperament_cents = Some([0.0; 12]));
        assert!(e.contains("temperament"), "{e}");
        let e = bad(&|s| s.switches[0].notes.as_mut().unwrap().keys = (60..77).collect());
        assert!(e.contains("17 keys"), "{e}");
        let e = bad(&|s| s.held_notes = Some(SwitchNotes { panel: 4, keys: vec![84, 84], velocity: None }));
        assert!(e.contains("held_notes.panel 4") && e.contains("held_notes.keys lists a key twice"), "{e}");
        let e = bad(&|s| s.mirror_keys = Some(MirrorKeys { panels: vec![1], velocity: None, multi_channel_only: None }));
        assert!(e.contains("panel 1 is not 2 or 3"), "{e}");
        let e = bad(&|s| s.switches = vec![s.switches[0].clone(); MAX_SWITCHES + 1]);
        assert!(e.contains(&format!("{} switches", MAX_SWITCHES + 1)), "{e}");
        let e = bad(&|s| {
            s.rules.push(rule(json!({"id": "w", "input": "time_s", "map": {"kind": "linear", "from": [0, 1], "to": [0, 1]},
                "target": {"field": "sg_mod_mg1", "panels": [3]}})));
            s.switches[0].patch.panel_3.as_mut().unwrap().sg_mod_mg1 = Some(0.25);
        });
        assert!(e.contains("is set by switch hiss too"), "{e}");
        // A rule that acts while the switch is on still may not share its field; one that rests
        // then may, and the switch puts back what it left.
        let gated = |on: bool| {
            let mut s = switched(0.0);
            s.rules.push(rule(json!({"id": "w", "input": "time_s", "map": {"kind": "linear", "from": [0, 1], "to": [0, 1]},
                "target": {"field": "sg_mod_mg1", "panels": [3]}, "when": {"switch": "hiss", "on": on}})));
            s.switches[0].patch.panel_3.as_mut().unwrap().sg_mod_mg1 = Some(0.25);
            Policy::new(s)
        };
        assert!(gated(true).unwrap_err().contains("is set by switch hiss too"));
        assert!(gated(false).is_ok(), "{:?}", gated(false).err());
    }

    /// A restore releases every note the run still holds, and none it already released.
    #[test]
    fn a_restore_releases_the_notes_the_run_holds() {
        let mut restore = RunRestore::new(HardwarePatch::default(), 0);
        let on = |panel, note| NoteEvent { panel, note, velocity: 64 };
        assert_eq!(restore.note_notes(&[on(1, 60), on(2, 60), on(2, 84)], |m| m), [[0x91, 60, 64], [0x92, 60, 64], [0x92, 84, 64]]);
        assert_eq!(restore.note_notes(&[NoteEvent { panel: 2, note: 60, velocity: 0 }], |m| m), [[0x82, 60, 0]]);
        assert_eq!(restore.notes_off(), [[0x81, 60, 0], [0x82, 84, 0]]);
        assert_eq!(restore.plan(&HardwarePatch::default()).1.notes_released, vec![(2, 60), (3, 84)]);
    }

    /// Voice mode as built: no switch on the consonant path (its two switches read the register);
    /// the setup sets RIGHT to the measured hiss once, with its
    /// volume at 0; the cluster 84 to 95 is held on RIGHT for the whole run; keys mirror to CENTER
    /// only; LEFT and CENTER follow F1 and F2 and their two bands; RIGHT's volume follows the
    /// consonant level with at most 5 ms smoothing and no gate; the sensitivity moves every level
    /// map and the gate down by its dB. Seen failing on the switched design of bc50397: it had a
    /// switch.
    #[test]
    fn voice_mode_arms_right_once_and_follows_the_consonant_level() {
        let spec = voice_mode(0.0);
        let p = Policy::new(spec.clone()).unwrap();
        assert!(
            spec.switches.iter().all(|s| s.notes.is_none() && s.patch.panel_3.is_none() && matches!(s.input, PolicyInput::VoiceHead | PolicyInput::VoiceFry)),
            "no switch in the consonant path"
        );
        assert_eq!(p.voice_bands(), &VOICE_BANDS_HZ);
        assert!(p.plays_notes() && p.needs_voice());
        let plan = p.plan();
        assert_eq!(plan["held_notes"], json!({"panel": 3, "keys": (84..=95).collect::<Vec<u8>>()}));
        assert_eq!(plan["mirror_keys_to_panels"], json!([2]));
        let setup = spec.setup.as_ref().unwrap();
        let right = setup.panel_3.as_ref().unwrap();
        assert_eq!(right.mg1_waveform, Some(crate::codec::Mg1Waveform::PinkNoise));
        assert_eq!((right.sg_mod_on, right.sg_mod_mg1, right.reso_intensity, right.cutoff), (Some(true), Some(0.25), Some(1.0), Some(1.0)));
        assert_eq!(setup.mixer.as_ref().and_then(|m| m.ch3_volume), Some(0.0), "RIGHT starts silent");
        let inputs: Vec<PolicyInput> = spec.rules.iter().map(|r| r.input).collect();
        assert!(!inputs.contains(&PolicyInput::VoiceF3Hz) && !inputs.contains(&PolicyInput::VoiceUnvoiced), "{inputs:?}");
        let consonant = spec.rules.iter().find(|r| r.input == PolicyInput::VoiceConsonantOwnDb).unwrap();
        assert_eq!(consonant.target, PolicyTarget { field: "ch_volume".into(), panels: Some(vec![3]) });
        assert!(consonant.smoothing_ms.unwrap() <= 5.0 && consonant.when.is_none(), "{consonant:?}");
        let louder = voice_mode(6.0);
        assert_eq!(louder.voice_gate_dbfs, Some(SM7DB_GATE_DBFS - 6.0));
        let from = |s: &PolicySpec, id: &str| match &s.rules.iter().find(|r| r.id == id).unwrap().map {
            PolicyMap::Linear { from, .. } => *from,
            m => panic!("{m:?}"),
        };
        assert_eq!(STAGE_SENSITIVITY_DB, 6.0);
        assert_eq!(from(&louder, "p1_level"), VOICE_BAND_OWN_DB[0], "as read at the window's start");
        assert_eq!(from(&louder, "p3_consonant"), CONSONANT_OWN_DB);
        assert_eq!(from(&spec, "p1_level"), VOICE_BAND_OWN_DB[0].map(|l| l + 6.0));
        assert_eq!(from(&talkbox(), "level"), TALKBOX_LEVEL_OWN_DB);
        assert_eq!(from(&talkbox_at(0.0), "level"), TALKBOX_LEVEL_OWN_DB.map(|l| l + 6.0));
        assert_eq!(from(&talkbox_at(40.0), "level"), TALKBOX_LEVEL_OWN_DB.map(|l| l - 6.0), "held to 12 dB");
    }

    /// The factory talkbox opens as far as the window's does where it starts, rule for rule and
    /// switch for switch, and only its two gates stand higher. Seen failing with the factory built
    /// at sensitivity 0, whose maps stand 6 dB higher.
    #[test]
    fn the_factory_talkbox_opens_as_the_windows_does() {
        let factory = factory("talkbox", Singing::default()).unwrap();
        let window = stage_mode("talkbox", STAGE_SENSITIVITY_DB, Singing::default()).unwrap();
        assert_eq!(factory.rules, window.rules);
        assert_eq!(factory.switches, window.switches);
        assert_eq!(factory.voice_gate_dbfs.unwrap_or(DEFAULT_VOICE_GATE_DBFS) - window.voice_gate_dbfs.unwrap(), 9.0);
        assert_eq!(factory.sung_notes.unwrap().on_level_dbfs - window.sung_notes.unwrap().on_level_dbfs, 6.0);
    }

    /// The Talkbox on one voice at three mic gains, the window's sensitivity and C4 held: 4 s of
    /// notes 0.5 s long, loud and 12 dB softer in turn, with 0.5 s pauses of room noise 18 dB under
    /// the loud ones, then a loud note, a soft one, a pause and an "s" in it. At every gain the loud
    /// note opens LEFT near its top, the soft one about half way, the pause shuts it, and the "s"
    /// opens the hiss and shuts LEFT, in both modes.
    /// Seen failing three ways: with the level read against a fixed -30 dBFS (the loud note at 65 on
    /// the quiet mic), with `ROOM_EXPAND` at 0 (the pause open), and with the Talkbox's duck off (LEFT
    /// open through the "s").
    #[test]
    fn a_voice_plays_the_same_at_any_mic_gain_and_a_noisy_room_stays_shut() {
        for gain in [0.0f32, 10.0, 20.0] {
            let loud = -38.0 + gain;
            let voice = |level: f32| PolicyInputs {
                keys: vec![60],
                pitch_midi: Some(60.0),
                level_dbfs: Some(level),
                band_dbfs: vec![level - 2.0, level - 10.0],
                f1_hz: Some(730.0),
                f2_hz: Some(1090.0),
                f3_hz: Some(2440.0),
                unvoiced: Some(0.0),
                consonant_dbfs: Some(-100.0),
                hf_share: Some(0.05),
                ..Default::default()
            };
            let room = PolicyInputs {
                keys: vec![60],
                level_dbfs: Some(loud - 18.0),
                band_dbfs: vec![loud - 20.0, loud - 24.0],
                unvoiced: Some(0.0),
                consonant_dbfs: Some(loud - 45.0),
                ..Default::default()
            };
            let s = PolicyInputs {
                level_dbfs: Some(loud - 14.0),
                band_dbfs: vec![loud - 18.0, loud - 14.0],
                unvoiced: Some(1.0),
                hf_centroid_hz: Some(7000.0),
                hf_share: Some(0.9),
                consonant_dbfs: Some(loud - 16.0),
                ..room.clone()
            };
            let at = |t: f64| match t {
                t if t < 8.0 && t % 1.0 >= 0.5 => room.clone(),
                t if t < 8.0 => voice(if (t as u32).is_multiple_of(2) { loud } else { loud - 12.0 }),
                t if t < 8.5 => voice(loud),
                t if t < 9.0 => voice(loud - 12.0),
                t if (9.5..9.8).contains(&t) => s.clone(),
                _ => room.clone(),
            };
            for spec in [talkbox_at(STAGE_SENSITIVITY_DB), voice_mode(STAGE_SENSITIVITY_DB)] {
                let name = spec.name.clone();
                let mut left = Vec::new();
                let mut right = Vec::new();
                run_mode(spec, 1000, |t| PolicyInputs { time_s: t, ..at(t) }, |_, live| {
                    left.push(live.get(CcTarget::Mixer, mixer::CH_VOLUME[0]));
                    right.push(live.get(CcTarget::Mixer, mixer::CH_VOLUME[2]));
                });
                let v = |t: f64| left[(t * TICK_HZ) as usize - 1];
                assert!(v(8.4) >= 85, "{name} at {gain} dB: the loud note at {}", v(8.4));
                assert!((30..=60).contains(&v(8.9)), "{name} at {gain} dB: the soft note at {}", v(8.9));
                assert!(v(9.4) <= 4, "{name} at {gain} dB: the pause at {}", v(9.4));
                assert!(v(9.7) <= 2, "{name} at {gain} dB: LEFT under the \"s\" at {}", v(9.7));
                let r = right[970 - 1];
                assert!(r >= 20 && r <= unit_to_cc(HISS_VOLUME_MAX), "{name} at {gain} dB: the hiss at {r}");
            }
        }
    }

    /// A short loss of pitch inside a loud vowel must not teach that vowel as the room
    /// and close the mixer on the next, softer vowel.
    #[test]
    fn brief_pitch_gaps_leave_the_following_soft_vowel_open() {
        let levels = |miss| {
            let mut left = Vec::new();
            let at = |t: f64| {
                let k = (t * TICK_HZ).round() as u32;
                let loud = k <= 120;
                let room = k > 170;
                let missing = miss && loud && k % 10 >= 7;
                let level = if room { -50.0 } else if loud { -30.0 } else { -46.0 };
                PolicyInputs {
                    time_s: t,
                    level_dbfs: Some(level),
                    pitch_midi: (!missing && !room).then_some(48.0),
                    band_dbfs: vec![level - 2.0, level - 10.0],
                    unvoiced: Some(0.0),
                    consonant_dbfs: Some(-100.0),
                    ..Default::default()
                }
            };
            let runner = run_mode(talkbox_at(STAGE_SENSITIVITY_DB), 230, at, |_, live| {
                left.push(live.get(CcTarget::Mixer, mixer::CH_VOLUME[0]));
            });
            (left[159], left[229], runner.room.ceiling)
        };
        let continuous = levels(false);
        assert!(continuous.0 > 20, "{continuous:?}");
        assert_eq!(levels(true), continuous);
        assert_eq!((continuous.1, continuous.2), (0, Some(-50.0 + ROOM_OVER_MEDIAN_DB)));
    }

    #[test]
    fn voice_reference_reports_the_room_as_it_was_before_the_next_trim() {
        let mut r = Runner::new(Policy::new(talkbox()).unwrap());
        let mut levels = vec![0.; 121];
        levels[80] = crate::voice_trim::FIRST_READINGS;
        r.trim = InputTrim::from_earlier(0., &levels);
        let was = r.trim_db();
        let i = PolicyInputs { time_s: 1., level_dbfs: Some(-80.), ..Default::default() };
        r.tick(1., &i, &HardwarePatch::default());
        assert_ne!(was, r.trim_db());
        let v = r.voice_reference(1., was);
        assert_eq!(v.room_top_dbfs, Some(-80. + ROOM_TOP_OVER_DB));
        assert_eq!(v.confirmed_age_ms, None);
        assert_ne!(v.room_top_dbfs, r.room.top);
    }

    #[test]
    fn short_air_attack_separates_confirmed_voice_from_room_top() {
        // Recreate the reference boundary from M03 at 8.453/8.454 s.
        // Keep the burst, sung level and room identical. Change only
        // the time since the last confirmed voice and the room-top guard.
        let at = |age_ms: usize, remove_top: bool| {
            let spec = serde_json::from_str(include_str!("../../../scripts/measure/probes/quick-speech.json")).unwrap();
            let mut r = Runner::new(Policy::new(spec).unwrap());
            let mut live = HardwarePatch::default();
            let bands = r.policy().voice_bands();
            let mut band = vec![-100.0; bands.len()];
            let air = bands.iter().position(|b| *b == [3000., 7900.]).unwrap();
            let end = 129 + age_ms / 10;
            for k in 0..=end {
                let t = k as f64 / TICK_HZ;
                let pitched = (100..130).contains(&k);
                let burst = k >= end - 1;
                let level = if pitched { -28. } else if burst { -47.12 } else if (90..100).contains(&k) { -40. } else { -69. };
                if burst && remove_top {
                    r.room.top = None;
                }
                if burst {
                    band[air] = if k == end { -48.39 } else { -57.78 };
                }
                let i = PolicyInputs {
                    time_s: t, level_dbfs: Some(level), pitch_midi: pitched.then_some(48.),
                    unvoiced: Some(if burst { 1. } else { 0. }), band_dbfs: band.clone(), ..Default::default()
                };
                for w in r.tick(t, &i, &live) {
                    live.set(w.target, w.cc, w.value);
                }
                r.take_notes();
            }
            assert_eq!(r.room.ceiling, Some(-63.));
            assert_eq!(r.room.top, (!remove_top).then_some(-37.));
            assert_eq!(r.sung.own_loud_level(r.policy.sung.as_ref().unwrap().on_level), -28.);
            assert_eq!(r.voice_now.streak, 2);
            let v = r.voice_reference(end as f64 / TICK_HZ, r.trim_db());
            assert_eq!(v.confirmed_age_ms.unwrap().round() as usize, age_ms);
            assert_eq!(v.reference_dbfs, r.own_dbfs);
            (r.own_dbfs, live.get(CcTarget::Mixer, crate::cc::mixer::CH_VOLUME[2]))
        };
        assert_eq!(at(190, false), (Some(-28.), 13));
        // The unvoiced pair has not established a new voice. When
        // the old one expires, the room top sets the foot of the map.
        assert_eq!(at(200, false), (Some(-13.), 2));
        assert_eq!(at(220, false), (Some(-13.), 2));
        assert_eq!(at(220, true), at(190, false));
    }

    #[test]
    fn room_learning_only_waits_through_a_short_gap_after_a_confirmed_voice() {
        let after = |pitched: u32, empty: u32, spacing: f64| {
            let mut r = Runner::new(Policy::new(talkbox()).unwrap());
            let live = HardwarePatch::default();
            for k in 1..=pitched + empty {
                let t = f64::from(k.min(pitched)) / TICK_HZ + f64::from(k.saturating_sub(pitched)) * spacing;
                let i = PolicyInputs { time_s: t, level_dbfs: Some(-39.0), pitch_midi: (k <= pitched).then_some(48.0), ..Default::default() };
                r.tick(t, &i, &live);
            }
            r.room.top
        };
        let heard = Some(-39.0 + ROOM_TOP_OVER_DB);
        let tick = 1.0 / TICK_HZ;
        assert_eq!(after(VOICE_STREAK_TICKS, VOICE_GAP_TICKS, tick), None);
        assert_eq!(after(VOICE_STREAK_TICKS, VOICE_GAP_TICKS + 1, tick / 2.0), heard);
        assert_eq!(after(VOICE_STREAK_TICKS, 1, 0.2), heard);
        assert_eq!(after(VOICE_STREAK_TICKS - 1, 1, tick), heard);
    }

    /// A room louder than the voice gate, its level wandering from -39 to -55 dBFS with a stray
    /// pitch now and then, as on 2026-12-22, opens LEFT in neither mode, and a voice 5 dB
    /// over the top of that room opens it within 50 ms. Seen failing with the room's top left out of
    /// `RoomNoise::own_dbfs` (LEFT at 61 with nobody speaking).
    #[test]
    fn a_room_louder_than_the_gate_opens_nothing_and_a_voice_over_it_does() {
        for spec in [talkbox_at(STAGE_SENSITIVITY_DB), voice_mode(STAGE_SENSITIVITY_DB)] {
            let name = spec.name.clone();
            let spec = PolicySpec { mirror_keys: None, ..spec };
            let mut left = Vec::new();
            let at = |t: f64| {
                let k = (t * TICK_HZ).round() as u64;
                let level = -47.0 + 8.0 * crate::motion::noise(7, k / 8) as f32;
                let voice = t >= 10.0;
                PolicyInputs {
                    time_s: t,
                    level_dbfs: Some(if voice { -34.0 } else { level }),
                    band_dbfs: if voice { vec![-36.0, -44.0] } else { vec![level - 3.0, level - 5.0] },
                    pitch_midi: if voice { Some(52.0) } else { k.is_multiple_of(29).then_some(47.0) },
                    unvoiced: Some(0.0),
                    consonant_dbfs: Some(-100.0),
                    hf_share: Some(0.05),
                    ..Default::default()
                }
            };
            run_mode(spec, 1010, at, |_, live| left.push(live.get(CcTarget::Mixer, mixer::CH_VOLUME[0])));
            // The first second is the room being learned.
            let loudest = left[100..999].iter().max().unwrap();
            assert_eq!(*loudest, 0, "{name}: LEFT opened on the room");
            assert!(left[1004] >= 30, "{name}: a voice left LEFT at {}", left[1004]);
        }
    }

    /// A volume on a 2-step hysteresis that steps from 4 to 1 to 0 reaches 0, and a level that then
    /// wavers by one step leaves it there. A cutoff on the same steps keeps its hysteresis. Seen
    /// failing without the runner's `shut`: the volume stayed at 1.
    #[test]
    fn a_volume_falling_inside_its_hysteresis_still_shuts() {
        let rule = |id: &str, field: &str| {
            json!({"id": id, "input": "voice_level_dbfs", "smoothing_ms": 0, "hysteresis_steps": 2, "max_rate_hz": 100,
                "map": {"kind": "linear", "from": [0, 127], "to": [0, 1]}, "target": {"field": field, "panels": [1]}})
        };
        let mut r = Runner::new(policy(vec![rule("v", "ch_volume"), rule("c", "cutoff")]));
        let mut live = HardwarePatch::default();
        let mut seen = Vec::new();
        for (k, level) in [4.0f32, 1.0, 0.0, 1.0, 0.0, 1.0].into_iter().enumerate() {
            for w in r.tick(k as f64 * DT, &PolicyInputs { level_dbfs: Some(level), ..Default::default() }, &live) {
                live.set(w.target, w.cc, w.value);
            }
            seen.push((live.get(CcTarget::Mixer, mixer::CH_VOLUME[0]), live.get(CcTarget::Panel(0), panel::DLPF_CUTOFF)));
        }
        assert_eq!(seen, [(4, 4), (1, 1), (0, 1), (0, 1), (0, 1), (0, 1)]);
    }

    /// The inputs read against the singer's loud level are refused in a policy that does not listen
    /// to sung notes: a rule, a duck and a switch on one, and the band without its band_hz. Seen
    /// failing with the sung_notes check left out.
    #[test]
    fn the_own_level_inputs_need_sung_notes_and_a_band() {
        let bad = |mut rule: serde_json::Value, switch: bool| {
            rule["id"] = json!("r");
            rule["target"] = json!({"field": "ch_volume", "panels": [1]});
            let mut spec = spec_of(vec![rule]);
            if switch {
                spec.switches = vec![serde_json::from_value(json!({"id": "s", "input": "voice_consonant_own_db", "on_at": -40, "off_at": -44,
                    "patch": {"panel_1": {"sg_mod_on": true}}})).unwrap()];
            }
            Policy::new(spec).unwrap_err()
        };
        let map = json!({"kind": "linear", "from": [-24, 0], "to": [0, 1]});
        let e = bad(json!({"input": "voice_level_own_db", "map": map}), false);
        assert!(e.contains("need sung_notes"), "{e}");
        let e = bad(json!({"input": "voice_level_dbfs", "map": map, "duck": {"input": "voice_consonant_own_db", "from": [-40, -36]}}), false);
        assert!(e.contains("need sung_notes"), "{e}");
        let e = bad(json!({"input": "voice_level_dbfs", "map": map}), true);
        assert!(e.contains("need sung_notes"), "{e}");
        let e = bad(json!({"input": "voice_band_own_db", "map": map}), false);
        assert!(e.contains("voice_band_own_db needs band_hz"), "{e}");
    }

    /// Match on an "ah" then an "ee": the three panels take different resonators, the "ee" moves
    /// them, the loudest volume is the one the level asks for with the others under it, an "s"
    /// shuts LEFT and CENTER and leaves their resonators where the vowel had them, a silence shuts
    /// all three, and no tick sends more than 35 CCs. Seen failing with `follow` returning at once
    /// (nothing written) and with `volume_under` giving back the knob it is given (the volumes level).
    #[test]
    fn match_sets_each_panel_its_own_and_holds_through_an_s() {
        let peaks = |formants: [f64; 2]| -> Envelope {
            std::array::from_fn(|i| {
                let octaves = 35f64.log2() * i as f64 / (ENVELOPE_POINTS - 1) as f64;
                let near = |f: f64| 18.0 * (-((octaves - (f / 200.0).log2()) / 0.35).powi(2)).exp();
                (near(formants[0]) + near(formants[1]) - 5.0 * octaves) as f32
            })
        };
        let voice = |formants| PolicyInputs {
            keys: vec![48],
            pitch_midi: Some(50.0),
            level_dbfs: Some(-24.0),
            unvoiced: Some(0.0),
            consonant_dbfs: Some(-100.0),
            hf_share: Some(0.05),
            envelope_db: Some(peaks(formants)),
            ..Default::default()
        };
        let quiet = PolicyInputs { keys: vec![48], level_dbfs: Some(-90.0), unvoiced: Some(0.0), consonant_dbfs: Some(-100.0), ..Default::default() };
        let s = PolicyInputs {
            level_dbfs: Some(-36.0),
            unvoiced: Some(1.0),
            hf_share: Some(0.9),
            hf_centroid_hz: Some(7000.0),
            consonant_dbfs: Some(-38.0),
            ..quiet.clone()
        };
        let policy = Policy::new(match_mode(STAGE_SENSITIVITY_DB)).unwrap();
        let mut live = HardwarePatch::default();
        live = crate::semantic::SemanticPatch::from_hardware(&live).applied(policy.spec().setup.as_ref().unwrap()).to_hardware(Default::default());
        let mut r = Runner::new(policy);
        let mut tick = 0;
        let mut play = |inputs: &PolicyInputs, ticks: usize| {
            for _ in 0..ticks {
                tick += 1;
                let w = r.tick(f64::from(tick) / TICK_HZ, inputs, &live);
                assert!(w.len() <= 35, "{} CCs in one tick", w.len());
                w.iter().for_each(|w| live.set(w.target, w.cc, w.value));
            }
            let resos = [0, 1, 2].map(|p| [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| live.get(CcTarget::Panel(p), cc)));
            (resos, mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc)))
        };
        let (ah, volumes) = play(&voice([730.0, 1090.0]), 200);
        assert!(ah[0] != ah[1] && ah[1] != ah[2], "each panel its own: {ah:?}");
        let (most, least) = (volumes.iter().max().unwrap(), volumes.iter().min().unwrap());
        assert!(*most > 70 && least + 5 < *most, "one panel at the level's volume, the others under it: {volumes:?}");
        let (ee, _) = play(&voice([270.0, 2290.0]), 100);
        assert_ne!(ah, ee, "another vowel, other resonators");
        let (held, volumes) = play(&s, 10);
        assert_eq!((held[0], held[1]), (ee[0], ee[1]), "an s leaves the vowel's resonators");
        assert_eq!(volumes[..2], [0, 0], "and shuts LEFT and CENTER");
        let (_, volumes) = play(&quiet, 50);
        assert_eq!(volumes, [0, 0, 0], "silence");
    }

    /// Match's record is of one tick: the first one with another vowel has that vowel's bands, the
    /// answer to it, and the knobs as that tick's own CCs leave them. Had they not been sent, the synth
    /// would stand where it was, whatever the answer. An "s" has no voice and leaves the resonators, a
    /// silence has no synth either, and another policy has no record.
    #[test]
    fn match_shows_the_voice_and_the_synth_of_one_tick() {
        let voice = |formant: f64| PolicyInputs {
            keys: vec![48],
            pitch_midi: Some(50.0),
            level_dbfs: Some(-24.0),
            unvoiced: Some(0.0),
            consonant_dbfs: Some(-100.0),
            hf_share: Some(0.05),
            envelope_db: Some(std::array::from_fn(|i| {
                let octaves = 35f64.log2() * i as f64 / (ENVELOPE_POINTS - 1) as f64;
                (20.0 * (-((octaves - (formant / 200.0).log2()) / 0.5).powi(2)).exp() - 5.0 * octaves) as f32
            })),
            ..Default::default()
        };
        let quiet = PolicyInputs { keys: vec![48], level_dbfs: Some(-90.0), unvoiced: Some(0.0), consonant_dbfs: Some(-100.0), ..Default::default() };
        let policy = Policy::new(match_mode(STAGE_SENSITIVITY_DB)).unwrap();
        let setup = policy.spec().setup.clone().unwrap();
        let mut live = crate::semantic::SemanticPatch::default().applied(&setup).to_hardware(Default::default());
        let mut r = Runner::new(policy);
        let mut tick = 0u64;
        let mut unsent = None;
        let mut play = |inputs: &PolicyInputs, ticks: usize| {
            let mut look = None;
            for _ in 0..ticks {
                tick += 1;
                let w = r.tick(tick as f64 / TICK_HZ, inputs, &live);
                if tick == 201 {
                    unsent = r.match_look(&inputs.keys, &live, &[]);
                }
                let now = r.match_look(&inputs.keys, &live, &w).unwrap();
                w.iter().for_each(|w| live.set(w.target, w.cc, w.value));
                // The patch with the tick's CCs on it says the same as the patch before and the CCs.
                assert_eq!(now, r.match_look(&inputs.keys, &live, &[]).unwrap());
                assert_eq!(now.tick, tick);
                look = Some(now);
            }
            look.unwrap()
        };
        let far = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        let low = play(&voice(400.0), 200);
        assert!(low.sent.sounds && far(low.sent.bands.unwrap(), low.heard.unwrap().answer) < 1.5, "{low:?}");
        let first = play(&voice(1600.0), 1);
        let settled = play(&voice(1600.0), 100);
        let (then, now) = (first.heard.unwrap(), settled.heard.unwrap());
        assert_eq!(then.voice, now.voice, "the voice of the tick itself");
        assert!(far(then.voice, low.heard.unwrap().voice) > 5.0, "{then:?}");
        assert!(far(first.sent.bands.unwrap(), low.sent.bands.unwrap()) > 5.0, "the CCs of the tick itself: {first:?}");
        assert!(far(settled.sent.bands.unwrap(), now.answer) < 1.5, "{settled:?}");
        let s = PolicyInputs { level_dbfs: Some(-36.0), unvoiced: Some(1.0), hf_share: Some(0.9), hf_centroid_hz: Some(7000.0), consonant_dbfs: Some(-38.0), ..quiet.clone() };
        let s = play(&s, 10);
        assert_eq!((s.heard, s.sent.resonators[0]), (None, settled.sent.resonators[0]));
        let silence = play(&quiet, 50);
        assert_eq!((silence.heard, silence.sent.bands, silence.sent.sounds), (None, None, false));
        assert!(play(&PolicyInputs { keys: vec![], ..voice(400.0) }, 100).sent.sounds, "with no key it plays the note sung");
        let unsent = unsent.unwrap();
        assert_eq!((unsent.sent, unsent.heard), (low.sent, first.heard), "sent, not wanted");
        let other = Runner::new(Policy::new(talkbox()).unwrap());
        assert_eq!(other.match_look(&[48], &live, &[]), None);
    }

    /// 60 ticks of `resonators_apart`: the mode, its push, and whether the vowel sounds, with a key held, or
    /// a breath is taken. In the breath the key is up: one still held would speak in the voice's place.
    type Part = (PolicySpec, f32, bool);

    /// Two runs of Match on each of the nine held-out singers' 45 vowels: how far the one's resonators stand
    /// from the other's at the end, CCs, the furthest of the nine.
    fn resonators_apart(one: [Part; 4], other: [Part; 4]) -> Vec<(u8, String)> {
        let file: serde_json::Value = serde_json::from_str(include_str!("voice_match/held_out_vowels.json")).unwrap();
        let mut apart = Vec::new();
        for (singer, vowels) in file["singers"].as_object().unwrap() {
            for (name, vowel) in vowels.as_object().unwrap() {
                let envelope: Envelope = serde_json::from_value(vowel["db"].clone()).unwrap();
                let resonators = |parts: &[Part; 4]| {
                    let policy = Policy::new(parts[0].0.clone()).unwrap();
                    let mut live = crate::semantic::SemanticPatch::default().applied(policy.spec().setup.as_ref().unwrap()).to_hardware(Default::default());
                    let (mut r, mut tick) = (Runner::new(policy), 0);
                    for (mode, push, sounds) in parts {
                        if r.policy.spec().name != mode.name {
                            r.replace(Policy::new(mode.clone()).unwrap());
                        }
                        let vowel = PolicyInputs { keys: vec![48], envelope_db: Some(envelope), ..spoken(50.0, 700.0, 1100.0, -24.0) };
                        let breath = PolicyInputs { level_dbfs: Some(-90.0), unvoiced: Some(0.0), consonant_dbfs: Some(-100.0), ..Default::default() };
                        let heard = PolicyInputs { push: *push, ..if *sounds { vowel } else { breath } };
                        speak(&mut r, &mut live, &mut tick, &heard, 60);
                    }
                    [0, 1, 2].map(|p| [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| live.get(CcTarget::Panel(p), cc)))
                };
                let (one, other) = (resonators(&one), resonators(&other));
                let far = one.iter().flatten().zip(other.iter().flatten()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                apart.push((far, format!("{singer} {name}")));
            }
        }
        apart.sort();
        assert_eq!(apart.len(), 45);
        apart
    }

    /// A push of 0.05 on a held vowel gives the same resonators whether or not a full push was let go
    /// before it: the runner ends that one (`Deeper::end`), so the next does not begin where it left the
    /// pushed search. On the nine held-out singers' 45 vowels no resonator is over 1 CC off, one step of
    /// it. Seen failing with the call to `end` taken out of the runner: 28 of 45 vowels over, female4's
    /// "a" by 7 CCs (2026-12-31).
    ///
    /// It guards the ending of a push and not the place the next one starts from. With both pushes
    /// starting from the vowel table it passes; that place is guarded by
    /// `a_hair_of_a_push_begun_on_a_vowel_is_the_plain_answer` in voice_match.
    #[test]
    fn a_push_of_match_after_another_answers_as_the_first_did() {
        let matched = || match_mode(STAGE_SENSITIVITY_DB);
        let run = |before| [0.0, before, 0.0, 0.05].map(|push| (matched(), push, true));
        let apart = resonators_apart(run(0.0), run(1.0));
        let off: Vec<_> = apart.iter().filter(|a| a.0 > 1).collect();
        assert!(off.is_empty(), "after another push {} of 45 vowels have a resonator over 1 CC off: {off:?}", off.len());
    }

    /// A full push of Match held on through 60 ticks of Vocoder is over for Match: back in Match, a push of
    /// 0.05 gives the resonators it gives with no push before it. None of the 45 vowels has one over 1 CC
    /// off; measured, none is off at all, with the vowel table before either.
    ///
    /// Seen failing with the pushed search ended only while the mode is Match: 7 of 45 vowels over,
    /// female4's "e" by 7 CCs (2026-12-31).
    #[test]
    fn a_push_of_match_held_through_another_mode_begins_again() {
        let (matched, away) = (|| match_mode(STAGE_SENSITIVITY_DB), || vocoder_mode(STAGE_SENSITIVITY_DB));
        let run = |held| [(matched(), 0.0, true), (matched(), held, true), (away(), held, true), (matched(), 0.05, true)];
        let apart = resonators_apart(run(0.0), run(1.0));
        let off: Vec<_> = apart.iter().filter(|a| a.0 > 1).collect();
        assert!(off.is_empty(), "after a push held through another mode {} of 45 vowels have a resonator over 1 CC off: {off:?}", off.len());
    }

    /// A full push of Match that begins as the singer takes a breath moves the vowel sung before it, as it
    /// would with the vowel still sounding: the runner hears the voice for the push on every tick in Match,
    /// pushed or not (`Deeper::hear`). None of the 45 vowels has a resonator over 1 CC off; measured, four
    /// are off by 1, and one with the vowel table before.
    ///
    /// Seen failing with the voice heard only while a push is on: all 45 vowels over, by 13 CCs at the
    /// least and 25 at the most, male10's "u" (2026-12-31).
    #[test]
    fn a_push_of_match_begun_in_a_breath_moves_the_vowel_before_it() {
        let parts = |sounds| [(0.0, true), (0.0, true), (1.0, sounds), (1.0, sounds)];
        let run = |sounds| parts(sounds).map(|(push, sounds)| (match_mode(STAGE_SENSITIVITY_DB), push, sounds));
        let apart = resonators_apart(run(true), run(false));
        let off: Vec<_> = apart.iter().filter(|a| a.0 > 1).collect();
        assert!(off.is_empty(), "with the push begun in a breath {} of 45 vowels have a resonator over 1 CC off: {off:?}", off.len());
    }

    /// A voiced tick for the Robot, Chirp and Weird tests: `pitch` MIDI, the mouth's formants, the level.
    fn spoken(pitch: f32, f1: f32, f2: f32, level: f32) -> PolicyInputs {
        PolicyInputs {
            pitch_midi: Some(pitch),
            f1_hz: Some(f1),
            f2_hz: Some(f2),
            level_dbfs: Some(level),
            unvoiced: Some(0.0),
            consonant_dbfs: Some(-100.0),
            hf_share: Some(0.05),
            ..Default::default()
        }
    }

    /// Runs `ticks` ticks of `inputs` from tick `from`, keeps what they wrote in `live`, and returns the
    /// CCs written.
    fn speak(r: &mut Runner, live: &mut HardwarePatch, from: &mut u32, inputs: &PolicyInputs, ticks: u32) -> Vec<Write> {
        let mut all = Vec::new();
        for _ in 0..ticks {
            *from += 1;
            for w in r.tick(f64::from(*from) / TICK_HZ, inputs, live) {
                live.set(w.target, w.cc, w.value);
                all.push(w);
            }
        }
        all
    }

    #[test]
    fn robot_chord_release_does_not_jump_on_a_roll_or_late_tick() {
        let mut trim = ChordHeadroom::default();
        assert_eq!(trim.follow(0.0, &[]), 0.0);
        assert_eq!(trim.follow(0.01, &[48, 48, 47, 97, 255]), 0.0);
        let three = trim.follow(0.02, &[48, 55, 52, 55]);
        assert!((three - 4.77).abs() < 0.01);
        assert_eq!(trim.follow(0.09, &[52]), three);
        assert_eq!(trim.follow(0.13, &[]), three);
        assert_eq!(trim.follow(1.0, &[]), three - 0.25);
        for i in 1..=25 { trim.follow(1.0 + f64::from(i) / TICK_HZ, &[60]); }
        assert_eq!(trim.db, 0.0);
    }

    #[test]
    fn keyboard_robot_keeps_headroom_during_a_sensitivity_change_and_releases_the_mirrors() {
        let policy = Policy::new(robot_mode(STAGE_SENSITIVITY_DB)).unwrap();
        let mut live = crate::semantic::SemanticPatch::from_hardware(&HardwarePatch::default())
            .applied(policy.spec().setup.as_ref().unwrap()).to_hardware(Default::default());
        let mut r = Runner::new(policy);
        let mut tick = 0;
        let mut held = PolicyInputs { keys: vec![48, 52, 55], ..Default::default() };
        speak(&mut r, &mut live, &mut tick, &held, 50);
        assert!(r.keys_speak());
        let db = r.robot_chord.db;
        assert!((db - 4.77).abs() < 0.01);
        for panel in [1, 2] {
            for &key in &held.keys { assert!(r.sounding().contains(&(panel, key))); }
        }
        r.replace(Policy::new(robot_mode(0.0)).unwrap());
        held.keys.pop();
        speak(&mut r, &mut live, &mut tick, &held, 1);
        assert_eq!(r.robot_chord.db, db);
        assert!(r.sounding().iter().all(|&(_, k)| k != 55));
        held.keys.clear();
        speak(&mut r, &mut live, &mut tick, &held, 100);
        assert_eq!(r.robot_chord.db, 0.0);
        assert!(r.sounding().is_empty());
        for cc in mixer::CH_VOLUME { assert_eq!(live.get(CcTarget::Mixer, cc), 0); }
    }

    #[test]
    fn robot_chords_leave_headroom_without_revoicing_the_vowel() {
        let play = |spec: PolicySpec, keys: &[u8], push: f32| {
            let mut live = crate::semantic::SemanticPatch::from_hardware(&HardwarePatch::default())
                .applied(spec.setup.as_ref().unwrap()).to_hardware(Default::default());
            let mut r = Runner::new(Policy::new(spec).unwrap());
            let input = PolicyInputs {
                keys: keys.to_vec(), push, envelope_db: Some([0.0; ENVELOPE_POINTS]),
                ..spoken(50.0, 730.0, 1090.0, -18.0)
            };
            speak(&mut r, &mut live, &mut 0, &input, 80);
            let levels = mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc));
            let bands = [0, 1, 2].map(|p| [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| live.get(CcTarget::Panel(p), cc)));
            (levels, bands)
        };
        let keys = [48, 52, 55];
        for push in [0.0, 1.0] {
            let robot = robot_mode(STAGE_SENSITIVITY_DB);
            let (one, bands) = play(robot.clone(), &keys[..1], push);
            let (three, chord_bands) = play(robot, &keys, push);
            assert_eq!(bands, chord_bands);
            assert!(*one.iter().max().unwrap() > 60, "{one:?}");
            for (solo, chord) in one.into_iter().zip(three) {
                assert!(chord <= solo);
                if solo > 45 {
                    let trim = curves::volume_db(solo) - curves::volume_db(chord);
                    assert!((trim - 4.77).abs() < 1.0, "{one:?} -> {three:?}");
                }
            }
        }
        let plain = match_mode(STAGE_SENSITIVITY_DB);
        assert_eq!(play(plain.clone(), &keys[..1], 0.0), play(plain, &keys, 0.0));
    }

    /// Robot speaks on one flat note through the rise and fall of speech and steps when the voice has
    /// gone for good, and nothing it sends bends a panel.
    #[test]
    fn robot_holds_one_flat_note_and_steps() {
        let spec = robot_mode(STAGE_SENSITIVITY_DB);
        let setup = spec.setup.clone().unwrap();
        let fine = [1, 2, 3].map(|p| [&setup.panel_1, &setup.panel_2, &setup.panel_3][p - 1].as_ref().unwrap().fine_cents.unwrap());
        assert_eq!(fine, [0.0, ROBOT_SPLIT_CENTS, -ROBOT_SPLIT_CENTS], "the split either side of the note");
        assert_eq!(setup.panel_1.unwrap().scale, Some(crate::codec::OctaveFootage::Ft16), "LEFT an octave under the others");
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let (mut live, mut tick) = (HardwarePatch::default(), 0);
        let mut sent = speak(&mut r, &mut live, &mut tick, &spoken(48.0, 500.0, 1500.0, -24.0), 40);
        let held = r.sounding().to_vec();
        assert_eq!(held, [(0, 60), (1, 60), (2, 60)]);
        sent.extend(speak(&mut r, &mut live, &mut tick, &spoken(49.6, 500.0, 1500.0, -24.0), 60));
        assert_eq!(r.sounding(), held, "1.6 semitones up for 0.6 s is speech, not a new note");
        sent.extend(speak(&mut r, &mut live, &mut tick, &spoken(53.0, 500.0, 1500.0, -24.0), 60));
        assert_eq!(r.sounding(), [(0, 65), (1, 65), (2, 65)], "a fourth up steps");
        assert!(sent.iter().all(|w| w.cc != panel::SG_FINE), "nothing bends");
    }

    fn spread_voice(mix: VoiceMix) -> Policy {
        Policy::new(vocoder_mix(STAGE_SENSITIVITY_DB, VoiceMix { voice_spread: true, ..mix })).unwrap()
    }

    fn fine_triplet(h: &HardwarePatch) -> [u8; 3] {
        [0, 1, 2].map(|p| h.get(CcTarget::Panel(p), panel::SG_FINE))
    }

    #[test]
    fn voice_spread_closes_if_the_singer_stops_during_keyboard_handoff() {
        let chrome = VoiceMix { size: -15, machine: 28, choir: 44, ..Default::default() };
        // End the vowel just before, on and just after the 500 ms
        // keyboard priority boundary. Include a bend and a skipped observation.
        for (pitch, voiced_ticks, skip) in [(69., 49, 0), (69.3, 48, 1), (69., 50, 0), (69., 47, 0)] {
            let (mut r, mut h, mut tick) = (Runner::new(spread_voice(chrome)), HardwarePatch::default(), 0);
            let voice = spoken(pitch, 500.0, 1500.0, -24.0);
            let keyed = PolicyInputs { keys: vec![60], ..voice.clone() };
            let quiet = PolicyInputs { level_dbfs: Some(-90.0), ..Default::default() };
            speak(&mut r, &mut h, &mut tick, &voice, 40);
            speak(&mut r, &mut h, &mut tick, &keyed, 6);
            speak(&mut r, &mut h, &mut tick, &voice, voiced_ticks);
            let [before, center, right] = fine_triplet(&h);
            if voiced_ticks < 50 {
                assert!(center > before && before > right);
            }
            tick += skip;
            speak(&mut r, &mut h, &mut tick, &quiet, 12);
            let [l, c, right] = fine_triplet(&h);
            assert_eq!(r.live_spread().unwrap().target_cents, 0.0);
            if voiced_ticks < 50 {
                assert_eq!(l, before, "LEFT stays on its last step");
                assert!(r.sounding().is_empty(), "no old note at handoff");
            }
            assert!(c.abs_diff(l) <= 1 && right.abs_diff(l) <= 1,
                "after {voiced_ticks} voiced ticks and {skip} skipped: {l} {c} {right}");
        }
    }

    #[test]
    fn voice_spread_keeps_the_attack_together_and_returns_without_a_note_or_volume_change() {
        let chrome = VoiceMix { size: -15, machine: 28, choir: 44, ..Default::default() };
        let (mut r, mut h, mut tick) = (Runner::new(spread_voice(chrome)), HardwarePatch::default(), 0);
        let mut baseline = Runner::new(Policy::new(vocoder_mix(STAGE_SENSITIVITY_DB, chrome)).unwrap());
        let (mut plain, mut at) = (h.clone(), 0);
        let voice = spoken(48.0, 500.0, 1500.0, -24.0);
        let quiet = PolicyInputs { level_dbfs: Some(-90.0), ..Default::default() };
        let mut width = Vec::new();
        for i in 1..=200 {
            let input = if i <= 45 { &voice } else { &quiet };
            let sent = speak(&mut r, &mut h, &mut tick, input, 1);
            speak(&mut baseline, &mut plain, &mut at, input, 1);
            assert_eq!(r.take_notes(), baseline.take_notes(), "note ownership at {i}");
            assert!(sent.iter().all(|w| w.cc == panel::SG_FINE) && sent.len() <= 3);
            let [l, c, right] = fine_triplet(&h);
            if (10..=18).contains(&i) || i >= 50 {
                assert_eq!([l, c, right], [64; 3], "at {i}");
            }
            if (18..=45).contains(&i) {
                assert!(c >= l && right <= l, "at {i}");
                width.push(c - right);
            }
        }
        assert!(width.windows(2).all(|w| w[1] >= w[0]));
        assert!(width.iter().any(|&w| (2..=6).contains(&w)), "ease between the endpoints {width:?}");
        assert!((8..=10).contains(width.last().unwrap()), "seven cents either way on the CC grid {width:?}");
        assert!(r.sounding().is_empty());
    }

    #[test]
    fn voice_spread_keeps_an_independent_right_bend_on_a_pause() {
        let mix = VoiceMix { voice_spread: true, ..VoiceMix::default() };
        let mut spec = vocoder_mix(STAGE_SENSITIVITY_DB, mix);
        spec.rules[2].map = PolicyMap::Linear {
            from: [-100., 100.], to: [-25., 25.], unit: None,
        };
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let (mut live, mut tick) = (HardwarePatch::default(), 0);
        speak(&mut r, &mut live, &mut tick, &spoken(57.32, 500., 1500., -24.), 45);
        let bent = fine_triplet(&live);
        speak(&mut r, &mut live, &mut tick, &PolicyInputs { level_dbfs: Some(-90.), ..Default::default() }, 10);
        let [left, center, right] = fine_triplet(&live);
        assert_eq!([left, center], [bent[0]; 2]);
        assert!(right > bent[2] && (68..=70).contains(&right), "{bent:?} to {left} {center} {right}");
    }

    #[test]
    fn voice_spread_closes_on_the_bend_left_sent_even_after_an_early_tick() {
        let mix = VoiceMix::default().with([100, -15, 28, 44, 0, 0]);
        for interval_ms in [7, 8, 9, 10] {
            for last in [56.5, 57.3] {
                let mut r = Runner::new(spread_voice(mix));
                let (mut h, mut at) = (HardwarePatch::default(), 0);
                speak(&mut r, &mut h, &mut at, &spoken(57., 500., 1500., -24.), 44);
                speak(&mut r, &mut h, &mut at, &spoken(56.8, 500., 1500., -24.), 1);
                let before = fine_triplet(&h);
                let mut time = 0.45 + f64::from(interval_ms) / 1000.;
                for w in r.tick(time, &spoken(last, 500., 1500., -24.), &h) {
                    h.set(w.target, w.cc, w.value);
                }
                let bent = fine_triplet(&h);
                if interval_ms < 9 {
                    assert_eq!(bent, before);
                } else {
                    assert_ne!(bent[0], before[0]);
                }
                assert!(bent[1] > bent[0] && bent[0] > bent[2]);
                r.take_notes();
                let pause = PolicyInputs { level_dbfs: Some(-90.), ..Default::default() };
                for _ in 0..10 {
                    time += 0.01;
                    for w in r.tick(time, &pause, &h) {
                        assert_eq!(w.cc, panel::SG_FINE);
                        assert_ne!(w.target, CcTarget::Panel(0));
                        h.set(w.target, w.cc, w.value);
                    }
                    assert_eq!(fine_triplet(&h), [bent[0]; 3], "{interval_ms} ms after {before:?}, then {bent:?}");
                    assert!(r.take_notes().is_empty());
                }
            }
        }
    }

    #[test]
    fn voice_spread_closes_around_the_last_bend_without_moving_left() {
        let mut r = Runner::new(spread_voice(VoiceMix::default()));
        let mut manual = Runner::new(Policy::new(vocoder_mix(STAGE_SENSITIVITY_DB, VoiceMix::default())).unwrap());
        let (mut h, mut tick) = (HardwarePatch::default(), 0);
        let (mut other, mut at) = (h.clone(), 0);
        let sung = spoken(48.32, 500.0, 1500.0, -24.0);
        let gap = PolicyInputs { pitch_midi: None, ..sung.clone() };
        let next = spoken(48.13, 500.0, 1500.0, -24.0);
        for (input, duration) in [(&sung, 45), (&gap, 16), (&next, 12)] {
            for _ in 0..duration {
                speak(&mut r, &mut h, &mut tick, input, 1);
                speak(&mut manual, &mut other, &mut at, input, 1);
                let [l, c, right] = fine_triplet(&h);
                assert_eq!(l, fine_triplet(&other)[0], "the reference bend changed at {tick}");
                if tick == 45 {
                    assert!(c > l && l > right && l != 64);
                }
                if tick >= 50 {
                    assert!(c.abs_diff(l) <= 1 && right.abs_diff(l) <= 1, "at {tick} {l} {c} {right}");
                }
            }
        }
    }

    #[test]
    fn voice_spread_reports_the_deciding_windows_without_turning_repeats_into_time() {
        use SpreadPhase::*;
        let (mut r, mut h, mut tick) = (Runner::new(spread_voice(VoiceMix::default())), HardwarePatch::default(), 0);
        assert!(r.live_spread().is_none());
        let mut v = spoken(48.0, 500.0, 1500.0, -24.0);
        let quiet = PolicyInputs { level_dbfs: Some(-90.0), ..Default::default() };
        speak(&mut r, &mut h, &mut tick, &quiet, 2);
        assert_eq!(r.live_spread().unwrap().phase, Waiting);
        v.voice_window_end_s = Some(5.0);
        speak(&mut r, &mut h, &mut tick, &v, 3);
        let held = r.live_spread().unwrap();
        assert_eq!((held.phase, held.held_ms, held.target_cents), (Holding, 0, 0.0));
        // The policy's existing reset repeats while the cursor is frozen.
        // The player should see one continuous warning.
        speak(&mut r, &mut h, &mut tick, &v, 4);
        for _ in 0..30 {
            speak(&mut r, &mut h, &mut tick, &v, 1);
            assert_eq!(r.live_spread().unwrap().phase, Stale);
        }
        for i in 1..=36 {
            v.voice_window_end_s = Some(5.0 + f64::from(i) * 0.01);
            speak(&mut r, &mut h, &mut tick, &v, 1);
            let s = r.live_spread().unwrap();
            if i == 10 {
                assert_eq!((s.phase, s.target_cents), (Holding, 0.0));
            } else if i == 24 {
                assert_eq!(s.phase, Opening);
                assert!((3.0..4.0).contains(&s.target_cents), "{s:?}");
            } else if i == 36 {
                assert_eq!((s.phase, s.target_cents), (Open, 7.0));
            }
        }
        speak(&mut r, &mut h, &mut tick, &quiet, 30);
        let s = r.live_spread().unwrap();
        assert_eq!((s.phase, s.held_ms, s.target_cents), (Pause, 0, 0.0));
        speak(&mut r, &mut h, &mut tick, &v, 2);
        speak(&mut r, &mut h, &mut tick, &quiet, 30);
        assert_eq!(r.live_spread().unwrap().phase, Brief);
        speak(&mut r, &mut h, &mut tick, &PolicyInputs::default(), 50);
        assert_eq!(r.live_spread().unwrap().phase, Missing);
    }

    #[test]
    fn voice_spread_identifies_restarts_and_drops_the_previous_run() {
        use SpreadPhase::*;
        let enabled = spread_voice(VoiceMix::default());
        let (mut r, mut h, mut tick) = (Runner::new(enabled.clone()), HardwarePatch::default(), 0);
        let mut v = spoken(48.0, 500.0, 1500.0, -24.0);
        speak(&mut r, &mut h, &mut tick, &v, 40);
        assert_eq!(r.live_spread().unwrap().phase, Open);
        v.pitch_midi = Some(49.0);
        speak(&mut r, &mut h, &mut tick, &v, 7);
        assert_eq!(r.live_spread().unwrap().phase, PitchChanged);
        tick += 7;
        speak(&mut r, &mut h, &mut tick, &v, 7);
        assert_eq!(r.live_spread().unwrap().phase, Interrupted);
        v.keys = vec![60];
        speak(&mut r, &mut h, &mut tick, &v, 6);
        let chord = r.live_spread().unwrap();
        assert_eq!((chord.phase, chord.target_cents), (NewAttack, 0.0));
        speak(&mut r, &mut h, &mut tick, &v, 40);
        assert_eq!(r.live_spread().unwrap().phase, Open);
        r.replace(enabled);
        assert!(r.live_spread().is_none());
        speak(&mut r, &mut h, &mut tick, &v, 7);
        assert_eq!(r.live_spread().unwrap().target_cents, 0.0);
        r.replace(Policy::new(vocoder_mode(STAGE_SENSITIVITY_DB)).unwrap());
        speak(&mut r, &mut h, &mut tick, &v, 40);
        assert!(r.live_spread().is_none());
    }

    #[test]
    fn voice_spread_cannot_widen_on_repeated_reads_of_one_window() {
        let (mut r, mut h, mut tick) = (Runner::new(spread_voice(VoiceMix::default())), HardwarePatch::default(), 0);
        let mut voice = spoken(48.0, 500.0, 1500.0, -24.0);
        voice.voice_window_end_s = Some(5.0);
        speak(&mut r, &mut h, &mut tick, &voice, 40);
        assert_eq!(fine_triplet(&h), [64; 3], "the input never advanced");
        for i in 1..=20 {
            voice.voice_window_end_s = Some(5.0 + 0.020 * f64::from(i));
            speak(&mut r, &mut h, &mut tick, &voice, 2);
        }
        assert_ne!(fine_triplet(&h), [64; 3], "a fresh window every second tick works");
        speak(&mut r, &mut h, &mut tick, &voice, 10);
        assert_eq!(fine_triplet(&h), [64; 3], "a stalled reader lets the gesture go");
    }

    #[test]
    fn voice_spread_requires_continuous_voicing_and_restarts_on_keys_and_policy_change() {
        let (mut r, mut h, mut tick) = (Runner::new(spread_voice(VoiceMix::default())), HardwarePatch::default(), 0);
        let mut voice = spoken(48.0, 500.0, 1500.0, -24.0);
        voice.keys = vec![60];
        for broken in [
            PolicyInputs { unvoiced: Some(1.0), ..voice.clone() },
            PolicyInputs { level_dbfs: Some(-90.0), ..voice.clone() },
            PolicyInputs { pitch_midi: None, ..voice.clone() },
            PolicyInputs { pitch_midi: Some(f32::NAN), ..voice.clone() },
        ] {
            speak(&mut r, &mut h, &mut tick, &voice, 42);
            assert_ne!(fine_triplet(&h), [64; 3]);
            speak(&mut r, &mut h, &mut tick, &broken, 8);
            assert_eq!(fine_triplet(&h), [64; 3]);
            speak(&mut r, &mut h, &mut tick, &voice, 16);
            assert_eq!(fine_triplet(&h), [64; 3]);
        }
        speak(&mut r, &mut h, &mut tick, &voice, 42);
        tick += 7;
        speak(&mut r, &mut h, &mut tick, &voice, 10);
        assert_eq!(fine_triplet(&h), [64; 3], "a skipped block cannot count as a sustained vowel");
        for pitch in [48., 50., 48., 50., 48.] {
            voice.pitch_midi = Some(pitch);
            speak(&mut r, &mut h, &mut tick, &voice, 10);
            assert_eq!(fine_triplet(&h), [64; 3], "the pitch did not settle");
        }
        speak(&mut r, &mut h, &mut tick, &voice, 40);
        voice.keys = vec![60, 64];
        speak(&mut r, &mut h, &mut tick, &voice, 6);
        assert_eq!(fine_triplet(&h), [64; 3], "new chord");
        speak(&mut r, &mut h, &mut tick, &voice, 40);
        r.replace(Policy::new(vocoder_mode(STAGE_SENSITIVITY_DB)).unwrap());
        speak(&mut r, &mut h, &mut tick, &voice, 10);
        assert_ne!(fine_triplet(&h), [64; 3], "manual split comes back");
        r.replace(spread_voice(VoiceMix::default()));
        speak(&mut r, &mut h, &mut tick, &voice, 10);
        assert_eq!(fine_triplet(&h), [64; 3], "no stale width");
    }

    #[test]
    fn voice_spread_respects_the_declared_budget_even_at_the_dial_limits() {
        for mix in [VocoderCharacter::Machine.mix(), VocoderCharacter::Storm.mix(), VocoderCharacter::Clear.mix()] {
            let mut r = Runner::new(spread_voice(mix));
            let (mut h, mut tick) = (HardwarePatch::default(), 0);
            let voice = PolicyInputs { keys: vec![60], ..spoken(48.0, 500.0, 1500.0, -24.0) };
            for i in 0..50 {
                let w = speak(&mut r, &mut h, &mut tick, &voice, 1);
                assert!(w.len() <= r.policy().most_ccs_per_tick());
                if i == 12 { assert_eq!(fine_triplet(&h), [64; 3]); }
            }
            let [l, c, right] = fine_triplet(&h);
            assert!(c > l && l > right, "{mix:?}");
        }
    }

    /// With the release timer alone, an old sung note restarted on all
    /// panels when the keyboard's half-second of priority expired.
    #[test]
    fn vocoder_handoff_needs_a_voice_to_start_again() {
        for single in [false, true] {
            for case in ["quiet", "missing", "frozen", "continuous", "new pitch"] {
                let mut policy = Policy::new(vocoder_mix(STAGE_SENSITIVITY_DB, VoiceMix::default().with([98, -18, 34, 38, 0, 12]))).unwrap();
                if single { policy = policy.on_single_channel(); }
                let mut r = Runner::new(policy);
                let mut live = HardwarePatch::default();
                for tick in 0..180 {
                    let t = f64::from(tick) / TICK_HZ;
                    let mut x = match (case, tick) {
                        ("quiet", 40..=119) | ("new pitch", 40..=88) => PolicyInputs { level_dbfs: Some(-90.), ..Default::default() },
                        ("missing", 40..=119) => PolicyInputs::default(),
                        (_, 120..) | ("new pitch", 89..) => spoken(55., 600., 1400., -24.),
                        _ => spoken(48., 500., 1500., -24.),
                    };
                    if (20..40).contains(&tick) { x.keys = vec![51]; }
                    x.time_s = t;
                    x.voice_window_end_s = match (case, tick) {
                        ("frozen", 40..=119) => Some(0.39),
                        ("missing", 40..=119) => None,
                        _ => Some(t),
                    };
                    for w in r.tick(t, &x, &live) { live.set(w.target, w.cc, w.value); }
                    let events = r.take_notes();
                    if tick == 19 { assert_eq!(r.sounding().len(), if single { 1 } else { 3 }); }
                    if (40..89).contains(&tick) || (89..120).contains(&tick) && case != "continuous" && case != "new pitch" {
                        assert!(events.iter().all(|e| e.velocity == 0) && r.sounding().is_empty(),
                            "{case} single={single} tick={tick} {:?}", r.sounding());
                    }
                    if case == "continuous" && tick == 89 {
                        assert!(r.sounding().contains(&(0, 60)), "a continuing vowel resumes on time");
                    }
                    if case == "new pitch" && tick >= 89 {
                        assert!(!r.sounding().contains(&(0, 60)), "the earlier pitch cannot own the new attack");
                    }
                }
                assert!(r.sounding().contains(&(0, 67)), "{case}: a new vowel plays normally");
            }
        }
    }

    /// Vocoder keeps the synth still under the voice: the note sung sounds on every panel at a fixed
    /// volume, a pause between words does not let it go, and nothing but FINE moves.
    #[test]
    fn vocoder_holds_a_steady_sound_through_the_words() {
        let spec = vocoder_mode(STAGE_SENSITIVITY_DB);
        assert!(spec.vocoder && FACTORY.iter().filter(|n| factory(n, SingChords::Steady).unwrap().vocoder).count() == 1);
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let (mut live, mut tick) = (HardwarePatch::default(), 0);
        let mut sent = speak(&mut r, &mut live, &mut tick, &spoken(48.0, 500.0, 1500.0, -24.0), 40);
        let held = r.sounding().to_vec();
        assert_eq!(held, [(0, 60), (1, 60), (2, 60)]);
        let quiet = PolicyInputs { level_dbfs: Some(-90.0), unvoiced: Some(0.0), consonant_dbfs: Some(-100.0), ..Default::default() };
        sent.extend(speak(&mut r, &mut live, &mut tick, &quiet, 60));
        assert_eq!(r.sounding(), held, "0.6 s between words");
        sent.extend(speak(&mut r, &mut live, &mut tick, &spoken(48.3, 800.0, 1200.0, -12.0), 40));
        let s = PolicyInputs { level_dbfs: Some(-24.0), unvoiced: Some(1.0), consonant_dbfs: Some(-12.0), hf_share: Some(0.9), ..Default::default() };
        sent.extend(speak(&mut r, &mut live, &mut tick, &s, 10));
        assert!(sent.iter().any(|w| w.cc == panel::SG_FINE) && sent.iter().all(|w| w.cc == panel::SG_FINE), "only the bend");
        speak(&mut r, &mut live, &mut tick, &quiet, 120);
        assert_eq!(r.sounding(), [], "and a long silence lets go");
    }

    /// Every character is a policy that runs, on Clear's note and volumes, and each sets what the
    /// one before it moved: the octave, the mouth, the noise, the notes that step, the chord and
    /// the moving knobs.
    #[test]
    fn each_vocoder_character_changes_what_the_synth_plays() {
        let quiet = PolicyInputs { level_dbfs: Some(-90.0), unvoiced: Some(0.0), consonant_dbfs: Some(-100.0), ..Default::default() };
        let as_who = |who: VocoderCharacter| stage_mode("vocoder", STAGE_SENSITIVITY_DB, Singing { voice: who.mix(), ..Default::default() }).unwrap();
        let mut seen: Vec<String> = Vec::new();
        for who in VocoderCharacter::ALL {
            let spec = as_who(who);
            let what = serde_json::to_string(&(&spec.setup, &spec.rules, &spec.sung_notes, &spec.vocoder_voice)).unwrap();
            assert!(!seen.contains(&what), "{who:?} is another character's");
            seen.push(what);
            assert!(spec.vocoder && spec.name == "vocoder" && spec.switches.is_empty(), "{who:?}");
            assert!(spec.rules.iter().all(|r| r.target.field != "ch_volume"), "{who:?}: the volumes hold");
            let volumes = spec.setup.as_ref().and_then(|s| s.mixer.as_ref()).map(|m| [m.ch1_volume, m.ch2_volume, m.ch3_volume]);
            let left = if who == VocoderCharacter::Small { SMALL_UNDER_VOLUME } else { VOCODER_VOLUME };
            assert_eq!(volumes, Some([left, VOCODER_VOLUME, VOCODER_VOLUME].map(Some)), "{who:?}");
            let left = spec.setup.as_ref().and_then(|s| s.panel_1.as_ref()).and_then(|p| p.scale);
            assert_eq!(left == Some(crate::codec::OctaveFootage::Ft8), who == VocoderCharacter::Small, "{who:?}: only Small fills in under itself");
            let mut r = Runner::new(Policy::new(spec).unwrap_or_else(|e| panic!("{who:?}: {e}")));
            let (mut live, mut tick) = (HardwarePatch::default(), 0);
            let sent = speak(&mut r, &mut live, &mut tick, &spoken(48.0, 500.0, 1500.0, -24.0), 100);
            let keys: Vec<u8> = r.sounding().iter().map(|&(_, k)| k).collect();
            let want = match who {
                VocoderCharacter::Choir => [60, 67, 72],
                VocoderCharacter::Storm => [60, 60, 72],
                _ => [60, 60, 60],
            };
            assert_eq!(keys, want, "{who:?}");
            assert_eq!(sent.iter().any(|w| w.cc != panel::SG_FINE), who == VocoderCharacter::Storm, "{who:?}: only Storm moves knobs");
            let bent = speak(&mut r, &mut live, &mut tick, &spoken(48.4, 500.0, 1500.0, -24.0), 40);
            let bends = bent.iter().any(|w| w.cc == panel::SG_FINE);
            assert_eq!(bends, !matches!(who, VocoderCharacter::Machine | VocoderCharacter::Storm), "{who:?} and a voice 40 cents up");
            speak(&mut r, &mut live, &mut tick, &quiet, 60);
            assert_eq!(r.sounding().len(), 3, "{who:?} holds through 0.6 s between words");
        }
        let voice = |who| as_who(who).vocoder_voice.unwrap_or_default().formant;
        assert!(voice(VocoderCharacter::Giant) < 1.0 && voice(VocoderCharacter::Small) > 1.0 && voice(VocoderCharacter::Clear) == 1.0);
        let alone = PolicySpec { vocoder: false, ..as_who(VocoderCharacter::Giant) };
        assert!(Policy::new(alone).unwrap_err().to_string().contains("set vocoder true"), "a mouth with no vocoder says nothing");
        let wide = PolicySpec { vocoder_voice: Some(VocoderVoice { formant: 3.0, ..Default::default() }), ..as_who(VocoderCharacter::Clear) };
        assert!(Policy::new(wide).unwrap_err().to_string().contains("formant 3"));
    }

    /// Anywhere the dials can stand is a policy that runs, with the three panels sounding at
    /// volumes that hold and every knob inside its travel.
    #[test]
    fn every_setting_of_the_dials_runs() {
        let at = [0, 49, 50, 100];
        let mut tried = 0;
        for n in 0..4usize.pow(4) * 5 {
            let pick = |k: u32| at[n / 5 / 4usize.pow(k) % 4];
            let size = [-100, -50, 0, 50, 100][n % 5];
            for words in [0, 100] {
                let mix = VoiceMix { words, size, machine: pick(0), choir: pick(1), breath: pick(2), strange: pick(3), ..Default::default() };
                let spec = vocoder_mix(STAGE_SENSITIVITY_DB, mix);
                assert!(spec.rules.iter().all(|r| r.target.field != "ch_volume"), "{mix:?}");
                let mut r = Runner::new(Policy::new(spec).unwrap_or_else(|e| panic!("{mix:?}: {e}")));
                let (mut live, mut tick) = (HardwarePatch::default(), 0);
                speak(&mut r, &mut live, &mut tick, &spoken(48.0, 500.0, 1500.0, -24.0), 12);
                assert_eq!(r.sounding().len(), 3, "{mix:?}");
                tried += 1;
            }
        }
        assert_eq!(tried, 2560);
    }

    /// Between the characters each dial does its part: half a machine bends half as far, a small
    /// Size moves the mouth and leaves the octave, a quarter of Strange swings the cutoff a
    /// quarter as wide, and a ring and a breath each have an MG1.
    #[test]
    fn a_dial_part_way_does_part_of_it() {
        let clear = VoiceMix::default();
        let spec = |mix| vocoder_mix(STAGE_SENSITIVITY_DB, mix);
        let bent = |mix| {
            let mut r = Runner::new(Policy::new(spec(mix)).unwrap());
            let (mut live, mut tick) = (HardwarePatch::default(), 0);
            let fine = |live: &HardwarePatch| crate::codec::cc_to_bipolar(live.get(CcTarget::Panel(0), panel::SG_FINE), 100.0);
            speak(&mut r, &mut live, &mut tick, &spoken(48.0, 500.0, 1500.0, -24.0), 60);
            let rest = fine(&live);
            speak(&mut r, &mut live, &mut tick, &spoken(48.4, 500.0, 1500.0, -24.0), 60);
            fine(&live) - rest
        };
        let (whole, half) = (bent(clear), bent(VoiceMix { machine: 49, ..clear }));
        assert!((whole - 40.0).abs() < 3.0 && (half - 20.4).abs() < 3.0, "{whole} and {half} cents for 40");

        let bigger = spec(VoiceMix { size: -49, ..clear });
        assert!((0.88..0.91).contains(&bigger.vocoder_voice.unwrap().formant), "{:?}", bigger.vocoder_voice);
        assert_eq!(bigger.setup.unwrap().all_panels.unwrap().scale, Some(crate::codec::OctaveFootage::Ft8));
        let run = spec(VoiceMix { words: 40, ..clear }).vocoder_voice.unwrap();
        assert_eq!((run.consonants, run.smear_ms.round()), (0.4, 150.0));
        let like = Some(Like { tone: crate::voice_mix::Tone([-7; 48]), pct: 60 });
        let toned = spec(VoiceMix { like, ..clear });
        assert_eq!(toned.vocoder_voice.unwrap().like, like);
        assert!(toned.description.as_ref().unwrap().contains("a recording's tone 60%"), "{:?}", toned.description);
        assert!(Policy::new(toned).is_ok());
        let over = VocoderVoice { like: like.map(|l| Like { pct: 101, ..l }), ..Default::default() };
        assert!(Policy::new(PolicySpec { vocoder_voice: Some(over), ..spec(clear) }).is_err());

        let cutoff = |strange| spec(VoiceMix { strange, ..clear }).rules.into_iter().find(|r| r.id == "cutoff").and_then(|r| r.range).unwrap();
        let (part, all) = (cutoff(25), cutoff(100));
        assert!(((part[1] - part[0]) / (all[1] - all[0]) - 0.25).abs() < 0.01 && part[1] > 0.95, "{part:?} of {all:?}");

        let both = spec(VoiceMix { machine: 60, breath: 30, ..clear }).setup.unwrap();
        let mg1 = [both.panel_1, both.panel_2, both.panel_3].map(|p| p.unwrap().mg1_waveform.unwrap());
        use crate::codec::Mg1Waveform::{Triangle, WhiteNoise};
        assert_eq!(mg1, [WhiteNoise, Triangle, WhiteNoise]);
        let wide = |choir| spec(VoiceMix { choir, ..clear }).rules[1].map.clone();
        assert_ne!(wide(0), wide(40), "a wider unison");
    }

    /// A running Vocoder goes from one voice to another by the CCs `setup_beside_rules` gives and
    /// its own rules, and ends where a fresh start of the second voice does.
    #[test]
    fn a_voice_changed_as_it_plays_ends_where_a_fresh_one_starts() {
        let voices = [VocoderCharacter::Storm.mix(), VocoderCharacter::Machine.mix(), VocoderCharacter::Whisper.mix(), VocoderCharacter::Small.mix(), VoiceMix::default()];
        let calm = spoken(48.0, 500.0, 1500.0, -24.0);
        for from in voices {
            for to in voices.into_iter().filter(|&to| to != from && to.strange == 0) {
                let start = |mix: VoiceMix| {
                    let spec = vocoder_mix(STAGE_SENSITIVITY_DB, mix);
                    let mut live = HardwarePatch::default();
                    let mut sem = SemanticPatch::from_hardware(&live);
                    sem.apply(spec.setup.as_ref().unwrap());
                    sem.write_into(&mut live);
                    (Runner::new(Policy::new(spec).unwrap()), live)
                };
                let (mut fresh, mut want) = start(to);
                speak(&mut fresh, &mut want, &mut 0, &calm, 60);
                let (mut r, mut live) = start(from);
                let mut tick = 0;
                speak(&mut r, &mut live, &mut tick, &calm, 60);
                r.replace(Policy::new(vocoder_mix(STAGE_SENSITIVITY_DB, to)).unwrap());
                for (t, cc, v) in r.policy().setup_beside_rules(&live) {
                    assert!((t, cc) != (CcTarget::Panel(0), panel::SG_FINE), "a rule has FINE");
                    live.set(t, cc, v);
                }
                speak(&mut r, &mut live, &mut tick, &calm, 60);
                // What an off switch leaves behind it is not heard: MG1 and its depths.
                let silent = [panel::MG1_FREQ, panel::MG1_WAVEFORM, panel::SG_MOD_MG1, panel::AMP_MOD, panel::MG2_FREQ, panel::SG_PWM];
                let left: Vec<_> = live.diff(&want).filter(|(t, cc, _)| *t == CcTarget::Mixer || !silent.contains(cc)).collect();
                assert!(left.is_empty(), "{from:?} to {to:?}: {left:?}");
                assert_eq!(r.sounding(), fresh.sounding(), "{from:?} to {to:?}");
            }
        }
    }

    /// Chirp's whistles sit two octaves over the voice's key, the mouth and the jaw swing them
    /// through the whole of COARSE, a shout shakes LEFT and brings RIGHT in, and an "s" chirps.
    #[test]
    fn chirp_whistles_with_the_mouth_screams_and_chirps() {
        let mut r = Runner::new(Policy::new(chirp_mode(STAGE_SENSITIVITY_DB)).unwrap());
        let (mut live, mut tick) = (HardwarePatch::default(), 0);
        let coarse = |live: &HardwarePatch| [0, 1].map(|p| live.get(CcTarget::Panel(p), panel::SG_COARSE));
        speak(&mut r, &mut live, &mut tick, &spoken(48.0, CHIRP_JAW_HZ[0], CHIRP_MOUTH_HZ[1], -40.0), 60);
        assert_eq!(r.sounding(), [(0, 72), (1, 72), (2, 84)]);
        assert_eq!(coarse(&live), [127, 127], "\"ee\": LEFT up, and CENTER up on a closed jaw");
        assert_eq!(live.get(CcTarget::Panel(0), panel::SG_MOD_MG1), 0, "quiet is a clear whistle");
        assert_eq!(live.get(CcTarget::Mixer, mixer::CH3_VOLUME), 0, "and RIGHT rests");
        speak(&mut r, &mut live, &mut tick, &spoken(48.0, CHIRP_JAW_HZ[1], CHIRP_MOUTH_HZ[0], -40.0), 60);
        assert!(coarse(&live).iter().all(|&c| c <= 1), "\"aw\": both down, {:?}", coarse(&live));
        speak(&mut r, &mut live, &mut tick, &spoken(48.0, 500.0, 1500.0, -1.0), 60);
        assert_eq!(live.get(CcTarget::Panel(0), panel::SG_MOD_MG1), unit_to_cc(0.05), "a shout shakes LEFT");
        let siren = live.get(CcTarget::Mixer, mixer::CH3_VOLUME);
        assert!(siren > 40, "and RIGHT's two tones come in: {siren}");
        assert_eq!(r.switch_on("chirp"), Some(false));
        let s = PolicyInputs { level_dbfs: Some(-24.0), unvoiced: Some(1.0), consonant_dbfs: Some(-12.0), hf_share: Some(0.9), ..Default::default() };
        speak(&mut r, &mut live, &mut tick, &s, 10);
        assert_eq!(r.switch_on("chirp"), Some(true));
        assert!(r.sounding().contains(&(2, 88)), "the chirp's key: {:?}", r.sounding());
    }

    /// A motion swings a rule's value about its middle and stays in its range, goes on over
    /// update_policy from where it was, and is refused when its numbers are out of bounds.
    #[test]
    fn a_rule_moves_by_itself() {
        let spec = |motion: Value| {
            let mut r = rule(json!({ "id": "a", "input": "time_s", "smoothing_ms": 0, "map": { "kind": "linear", "from": [0, 1], "to": [0.5, 0.5] },
                "target": { "field": "cutoff", "panels": [1] }, "max_rate_hz": 100, "range": [0.25, 0.75] }));
            r.motion = serde_json::from_value(motion).unwrap();
            PolicySpec { name: "m".into(), rules: vec![r], ..spec_of(vec![]) }
        };
        let sine = json!({ "shape": "sine", "rate_hz": [1, 1], "depth": [1, 1] });
        let policy = Policy::new(spec(sine.clone())).unwrap();
        let run = |swap: bool| {
            let (mut r, mut live, mut tick) = (Runner::new(policy.clone()), HardwarePatch::default(), 0);
            let mut sent: Vec<u8> = Vec::new();
            for k in 0..200u32 {
                if swap && k == 130 {
                    r.replace(policy.clone());
                }
                let inputs = PolicyInputs { time_s: f64::from(k) / 100.0, ..Default::default() };
                sent.extend(speak(&mut r, &mut live, &mut tick, &inputs, 1).iter().map(|w| w.value));
            }
            sent
        };
        let sent = run(false);
        assert_eq!((sent.iter().min(), sent.iter().max()), (Some(&32), Some(&95)), "both ends of the range");
        assert!(sent.len() > 150, "moving most ticks: {}", sent.len());
        assert_eq!(run(true), sent, "a swap moves nothing");
        for (bad, says) in [
            (json!({ "shape": "sine", "rate_hz": [1, 80], "depth": [0, 1] }), "motion.rate_hz 80"),
            (json!({ "shape": "sine", "rate_hz": [1, 1], "depth": [0, 2] }), "motion.depth 2"),
            (json!({ "shape": "sine", "rate_hz": [1, 1], "depth": [0, 1], "depth_by": { "input": "voice_sung_note", "from": [0, 1] } }), "cannot drive a motion"),
            (json!({ "shape": "sine", "rate_hz": [1, 1], "depth": [0, 1], "depth_by": { "input": "voice_level_own_db", "from": [-20, 0] } }), "need sung_notes"),
        ] {
            let e = Policy::new(spec(bad)).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }

    /// The cents off the note sung come from the sung notes, not from the tick, so they drive no
    /// motion: read from the tick they are the MIDI note itself, 57 where the voice is 12 cents
    /// off. Seen failing with the refusal listing its inputs by hand, which let both through.
    #[test]
    fn the_cents_off_a_sung_note_drive_no_motion() {
        for input in ["voice_pitch_off_cents", "voice_chord_off_cents"] {
            for by in ["rate_by", "depth_by"] {
                let mut motion = json!({ "shape": "sine", "rate_hz": [1, 2], "depth": [0, 1] });
                motion[by] = json!({ "input": input, "from": [-50, 50] });
                let mut r = rule(json!({ "id": "a", "input": "time_s", "smoothing_ms": 0, "map": { "kind": "linear", "from": [0, 1], "to": [0.5, 0.5] },
                    "target": { "field": "cutoff", "panels": [1] }, "max_rate_hz": 100, "range": [0.25, 0.75] }));
                r.motion = serde_json::from_value(motion).unwrap();
                let spec = PolicySpec { name: "m".into(), rules: vec![r], sung_notes: Some(listening(0.0)), ..spec_of(vec![]) };
                let e = Policy::new(spec).unwrap_err();
                assert!(e.contains(&format!("motion.{by}.input")) && e.contains("cannot drive a motion"), "{input}: {e}");
            }
        }
    }

    /// A rule on LEFT's cutoff at the middle of 0.25 to 0.75, with `strike` and `sloppy` as given.
    fn struck_spec(strike: Value, sloppy: Option<Sloppy>) -> PolicySpec {
        let mut r = rule(json!({ "id": "a", "input": "time_s", "smoothing_ms": 0, "map": { "kind": "linear", "from": [0, 1], "to": [0.5, 0.5] },
            "target": { "field": "cutoff", "panels": [1] }, "max_rate_hz": 100, "range": [0.25, 0.75] }));
        r.strike = serde_json::from_value(strike).unwrap();
        let level = rule(json!({ "id": "v", "input": "time_s", "smoothing_ms": 0, "map": { "kind": "linear", "from": [0, 1], "to": [0.5, 0.5] },
            "target": { "field": "ch_volume", "panels": [1] }, "max_rate_hz": 100 }));
        PolicySpec { name: "s".into(), rules: vec![r, level], sloppy, ..spec_of(vec![]) }
    }

    /// LEFT's cutoff after each tick of `keys`, one entry of held keys a tick.
    fn cutoff_over(r: &mut Runner, live: &mut HardwarePatch, tick: &mut u32, keys: &[&[u8]]) -> Vec<u8> {
        keys.iter()
            .map(|held| {
                speak(r, live, tick, &PolicyInputs { keys: held.to_vec(), ..Default::default() }, 1);
                live.get(CcTarget::Panel(0), panel::DLPF_CUTOFF)
            })
            .collect()
    }

    /// A key going down fires the rule's strike once: the knob jumps and falls back in the strike's
    /// time. A key still held fires nothing, a second key down while the first is held fires again,
    /// and update_policy leaves a strike where it was. Seen failing with the press never read (the
    /// knob stays at 64), with every held tick read as a press (the knob stays at 95 while held),
    /// and with `replace` dropping the strike (the swap cuts it to 64).
    #[test]
    fn a_key_going_down_strikes_once() {
        let policy = Policy::new(struck_spec(json!({ "shape": "fall", "ms": 200, "depth": 1 }), None)).unwrap();
        let (mut r, mut live, mut tick) = (Runner::new(policy.clone()), HardwarePatch::default(), 0);
        let (none, one, two): (&[u8], &[u8], &[u8]) = (&[], &[60], &[60, 64]);
        assert_eq!(cutoff_over(&mut r, &mut live, &mut tick, &[none; 5]), [64; 5], "at rest in the middle");
        let down = cutoff_over(&mut r, &mut live, &mut tick, &[one; 30]);
        assert_eq!(down[0], 95, "the press jumps to the top of the range");
        assert!(down[..20].windows(2).all(|w| w[1] <= w[0]) && down[10] < 75, "and falls: {down:?}");
        assert!(down[20..].iter().all(|&v| v == 64), "back at rest by 200 ms and still held: {down:?}");
        assert_eq!(cutoff_over(&mut r, &mut live, &mut tick, &[two])[0], 95, "a second key down strikes again");
        r.replace(policy);
        let after = cutoff_over(&mut r, &mut live, &mut tick, &[two; 3]);
        assert!(after[0] < 95 && after[0] > 80 && after[2] < after[0], "a swap leaves the strike running: {after:?}");
        cutoff_over(&mut r, &mut live, &mut tick, &[none; 30]);
        assert_eq!(cutoff_over(&mut r, &mut live, &mut tick, &[one])[0], 95, "the same key again, after it was let go");
        assert_eq!(r.report()["key_presses"], 3);
        for (bad, says) in [(json!({ "shape": "fall", "ms": 5, "depth": 1 }), "strike.ms 5"), (json!({ "shape": "fall", "ms": 200, "depth": 2 }), "strike.depth 2")] {
            let e = Policy::new(struck_spec(bad, None)).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }

    /// Sloppy off or absent, a run is exact. On, the knob wanders about its value inside its share,
    /// the mixer's volume does not move, two presses of one key differ, and one seed repeats.
    /// Seen failing with the wander left out of the knob (it stays at 64) and with the volume not
    /// kept out of it (CH-1 VOLUME leaves 64).
    #[test]
    fn sloppy_loosens_knobs_and_presses_and_keeps_the_volumes() {
        let strike = json!({ "shape": "fall", "ms": 200, "depth": 1 });
        let run = |sloppy: Option<Sloppy>| {
            let (mut r, mut live, mut tick) = (Runner::new(Policy::new(struck_spec(strike.clone(), sloppy)).unwrap()), HardwarePatch::default(), 0);
            let (none, one): (&[u8], &[u8]) = (&[], &[60]);
            let rest = cutoff_over(&mut r, &mut live, &mut tick, &[none; 3000]);
            let first = cutoff_over(&mut r, &mut live, &mut tick, &[one; 40]);
            cutoff_over(&mut r, &mut live, &mut tick, &[none; 10]);
            let second = cutoff_over(&mut r, &mut live, &mut tick, &[one; 40]);
            (rest, first, second, live.get(CcTarget::Mixer, mixer::CH1_VOLUME))
        };
        let exact = run(None);
        assert!(exact.0.iter().all(|&v| v == 64) && exact.1 == exact.2, "exact: every press alike");
        assert_eq!(run(Some(Sloppy::default())), exact, "off is exact");
        assert_eq!(run(Some(Sloppy { on: true, amount_pct: 0, seed: 9 })), exact, "on at 0 is exact");
        let on = Sloppy { on: true, amount_pct: 100, seed: 0 };
        let loose = run(Some(on));
        let (lo, hi) = (*loose.0.iter().min().unwrap(), *loose.0.iter().max().unwrap());
        // 0.06 of half the range 0.25 to 0.75 is 0.015 either side: 1.9 of the knob's 127 steps.
        assert!(lo >= 62 && hi <= 66 && lo < 64 && hi > 64, "the knob wanders a little: {lo} to {hi}");
        assert_ne!(loose.1, loose.2, "no two presses alike");
        assert_eq!(loose.3, 64, "the volume is not loosened");
        assert_eq!(exact.3, 64);
        assert_eq!(run(Some(on)), loose, "one seed repeats");
        assert_ne!(run(Some(Sloppy { seed: 1, ..on })), loose, "another seed, another run");
        let e = Policy::new(struck_spec(strike.clone(), Some(Sloppy { amount_pct: 120, ..on }))).unwrap_err();
        assert!(e.contains("sloppy.amount_pct 120"), "{e}");
    }

    /// Chirp from the keys alone: LEFT performs while a key is held, CENTER copies the key and
    /// rests with RIGHT, two presses make two different phrases, the voice's notes rest while a key
    /// is held, and letting go closes the panels again. Seen failing with the character taken off
    /// Chirp's spec (COARSE never leaves 64).
    #[test]
    fn chirp_plays_from_the_keys_with_no_voice() {
        let policy = Policy::new(chirp_mode(STAGE_SENSITIVITY_DB)).unwrap();
        assert_eq!(policy.plan()["mirror_keys_to_panels"], json!([2]));
        let (mut r, mut live, mut tick) = (Runner::new(policy), HardwarePatch::default(), 0);
        let coarse = |live: &HardwarePatch| [0, 1].map(|p| live.get(CcTarget::Panel(p), panel::SG_COARSE));
        let volumes = |live: &HardwarePatch| [mixer::CH1_VOLUME, mixer::CH2_VOLUME, mixer::CH3_VOLUME].map(|cc| live.get(CcTarget::Mixer, cc));
        // The three volumes as Chirp's setup leaves them before the first tick.
        [mixer::CH1_VOLUME, mixer::CH2_VOLUME, mixer::CH3_VOLUME].iter().for_each(|&cc| live.set(CcTarget::Mixer, cc, 0));
        let mut press = |key: u8| {
            // A mic that hears nothing, as in the room: with no mic at all the level rules never act.
            let quiet = PolicyInputs { level_dbfs: Some(-90.0), ..Default::default() };
            let held = PolicyInputs { keys: vec![key], ..quiet.clone() };
            let path: Vec<[u8; 2]> = (0..300).map(|_| {
                speak(&mut r, &mut live, &mut tick, &held, 1);
                coarse(&live)
            }).collect();
            let (at, sounding) = (volumes(&live), r.sounding().to_vec());
            speak(&mut r, &mut live, &mut tick, &quiet, 80);
            (path, at, sounding, volumes(&live))
        };
        let (c4, at, sounding, after) = press(60);
        assert_eq!(at[1..], [0, 0], "CENTER and RIGHT rest while the keys play");
        assert_eq!(sounding, [(1, 60)], "CENTER copies the key; the synth plays LEFT itself");
        assert_eq!(after, [0, 0, 0], "let go, the panels close");
        let moved = c4.iter().map(|c| c[0]).collect::<std::collections::BTreeSet<_>>().len();
        assert!(moved > 10, "LEFT's COARSE performs: {moved} values in 3 s");
        assert!(c4.iter().all(|c| c[1] == 64), "CENTER's COARSE stays at rest");
        let (e4, ..) = press(64);
        assert_ne!(c4, e4, "another press, another phrase");
    }

    /// Each factory policy runs on the runner with a key held under a mic that hears nothing, and
    /// its three volumes are watched: `Policy::keys_wait_for_voice` says the keys wait exactly
    /// where no panel opens. None waits as it ships; with the key voice taken out the five it was
    /// made for do, and those are named here, so one added to `FACTORY` that waits fails until it
    /// has one. Seen failing with `keys_wait_for_voice` answering as `needs_voice` does (Chirp
    /// opens under the key and reads as waiting), and with the runner taking no key voice (no
    /// panel of talkbox opened).
    #[test]
    fn keys_wait_for_the_voice_exactly_where_no_panel_opens_under_a_held_key() {
        let envelope: Envelope = std::array::from_fn(|i| -30.0 - 0.4 * i as f32);
        let volumes = |live: &HardwarePatch| mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc));
        let mut waiting = Vec::new();
        for (name, keys_speak) in FACTORY.into_iter().flat_map(|n| [(n, true), (n, false)]) {
            let mut spec = factory_at(name, STAGE_SENSITIVITY_DB, SingChords::Steady).unwrap();
            spec.key_voice = spec.key_voice.filter(|_| keys_speak);
            let policy = Policy::new(spec).unwrap();
            let (waits, bands) = (policy.keys_wait_for_voice(), policy.voice_bands().len());
            // The volumes open, as on a patch that sounds, under whatever the mode's setup makes of them.
            let mut live = HardwarePatch::default();
            mixer::CH_VOLUME.iter().for_each(|&cc| live.set(CcTarget::Mixer, cc, 90));
            if let Some(setup) = policy.spec().setup.as_ref() {
                live = crate::semantic::SemanticPatch::from_hardware(&live).applied(setup).to_hardware(Default::default());
            }
            let (mut r, mut tick) = (Runner::new(policy), 0);
            // Two seconds of a voice first, so its level is learned and Match has found a vowel.
            let voice = PolicyInputs { envelope_db: Some(envelope), band_dbfs: vec![-24.0; bands], ..spoken(50.0, 700.0, 1100.0, -24.0) };
            speak(&mut r, &mut live, &mut tick, &voice, 200);
            // Then a mic that hears nothing: a second with no key, and three with one held.
            let quiet = PolicyInputs {
                level_dbfs: Some(-90.0),
                unvoiced: Some(0.0),
                consonant_dbfs: Some(-100.0),
                band_dbfs: vec![-90.0; bands],
                ..Default::default()
            };
            speak(&mut r, &mut live, &mut tick, &quiet, 100);
            let held = PolicyInputs { keys: vec![60], ..quiet.clone() };
            let opened = (0..300).filter(|_| {
                speak(&mut r, &mut live, &mut tick, &held, 1);
                volumes(&live) != [0, 0, 0]
            });
            let opened = opened.count();
            assert_eq!(waits, opened == 0, "{name}: a panel stood open on {opened} of 300 ticks under the held key");
            if waits {
                waiting.push((name, keys_speak));
            }
        }
        assert_eq!(waiting, ["talkbox", "match", "voice", "sing", "robot"].map(|n| (n, false)));
    }

    /// `keys_wait_for_voice` over small policies, one for each thing it reads: only the voice
    /// alone on every volume, falling to 0, counts as waiting. Seen failing with each condition
    /// taken out in turn: the case that condition decides joins the list.
    ///
    /// The 0 has to stand at the map's quiet end. A volume that falls as the voice rises is open
    /// with no voice, so its keys do not wait, and the same rising map written from its loud end
    /// still waits; the runner is asked what each leaves under a held key and a mic that hears
    /// nothing. Seen failing with a 0 at either end of `to` counted ("the volume falls as the
    /// voice rises" joined the list), and with `to`'s first value read whatever `from`'s order
    /// ("a rising volume written from its loud end" left it).
    #[test]
    fn keys_wait_for_the_voice_only_when_the_voice_alone_writes_every_volume() {
        let mapped = |id: &str, input: &str, from: [f32; 2], to: [f32; 2], panels: &[u8]| {
            rule(json!({ "id": id, "input": input, "map": { "kind": "linear", "from": from, "to": to }, "target": { "field": "ch_volume", "panels": panels } }))
        };
        let volume = |id: &str, input: &str, to: [f32; 2], panels: &[u8]| mapped(id, input, [-60.0, 0.0], to, panels);
        let on_keys = |on: bool| {
            move |s: &mut PolicySpec| {
                let keys = json!({ "id": "keys", "input": "keys_held", "smoothing_ms": 0, "on_at": 0.6, "off_at": 0.4, "patch": { "panel_1": { "sg_mod_on": true } } });
                s.switches = vec![serde_json::from_value(keys).unwrap()];
                s.rules[0].when = Some(PolicyWhen { switch: "keys".into(), on });
            }
        };
        /// One change to the policy whose three volumes follow the voice.
        type Change<'a> = &'a dyn Fn(&mut PolicySpec);
        let changed = |change: Change| {
            let mut spec = spec_of(vec![]);
            spec.rules = vec![volume("v", "voice_level_dbfs", [0.0, 1.0], &[1, 2, 3])];
            change(&mut spec);
            Policy::new(spec).unwrap_or_else(|e| panic!("{e}"))
        };
        let waits = |change: Change| changed(change).keys_wait_for_voice();
        let falling: Change = &|s| s.rules = vec![volume("v", "voice_level_dbfs", [1.0, 0.0], &[1, 2, 3])];
        let from_loud: Change = &|s| s.rules = vec![mapped("v", "voice_level_dbfs", [0.0, -60.0], [1.0, 0.0], &[1, 2, 3])];
        let cases: [(&str, Change); 12] = [
            ("the voice on all three", &|_| {}),
            ("the volume falls as the voice rises", falling),
            ("a rising volume written from its loud end", from_loud),
            ("a floor above 0", &|s| s.rules = vec![volume("v", "voice_level_dbfs", [0.2, 1.0], &[1, 2, 3])]),
            ("RIGHT written by no rule", &|s| s.rules = vec![volume("v", "voice_level_dbfs", [0.0, 1.0], &[1, 2])]),
            ("RIGHT on the clock", &|s| s.rules = vec![volume("v", "voice_level_dbfs", [0.0, 1.0], &[1, 2]), volume("t", "time_s", [0.0, 1.0], &[3])]),
            ("a range that stops short of 0", &|s| s.rules[0].range = Some([0.2, 1.0])),
            ("a strike on the volume", &|s| s.rules[0].strike = serde_json::from_value(json!({ "shape": "fall", "ms": 200, "depth": 1 })).unwrap()),
            ("a motion on the volume", &|s| s.rules[0].motion = serde_json::from_value(json!({ "shape": "sine", "rate_hz": [1, 1], "depth": [1, 1] })).unwrap()),
            ("the rule rests while a key is held", &on_keys(false)),
            ("the rule acts while a key is held", &on_keys(true)),
            ("a character on LEFT", &|s| s.character = Some(serde_json::from_value(json!({ "name": "chirp", "panel": 1 })).unwrap())),
        ];
        let waiting: Vec<&str> = cases.iter().filter(|(_, change)| waits(*change)).map(|(what, _)| *what).collect();
        assert_eq!(waiting, ["the voice on all three", "a rising volume written from its loud end", "the rule acts while a key is held"]);
        // Whether the runner leaves each volume open, a second into a held key with no voice, from
        // `start` on all three.
        let left_open = |change: Change, start: u8| {
            let (mut r, mut live, mut tick) = (Runner::new(changed(change)), HardwarePatch::default(), 0);
            mixer::CH_VOLUME.iter().for_each(|&cc| live.set(CcTarget::Mixer, cc, start));
            let held = PolicyInputs { level_dbfs: Some(-90.0), keys: vec![60], ..Default::default() };
            speak(&mut r, &mut live, &mut tick, &held, 100);
            mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc) > 0)
        };
        assert_eq!(left_open(falling, 0), [true; 3], "opened with no voice, so the keys sound");
        assert_eq!(left_open(from_loud, 90), [false; 3], "shut with no voice, so the keys wait");
        assert_eq!(left_open(&|_| {}, 90), [false; 3], "shut with no voice, so the keys wait");
    }

    /// A policy needs a rule: this one reads the mic, which these runs do not have, so it never acts.
    fn idle_rule() -> Value {
        json!({ "id": "idle", "input": "voice_level_dbfs", "map": { "kind": "linear", "from": [-60, 0], "to": [0, 1] }, "target": { "field": "ch_volume", "panels": [3] } })
    }

    /// A spec with only the chirp character on LEFT, and a runner on it with a patch whose LEFT
    /// fields are set apart from anything the character sends.
    fn character_run(sloppy: Option<Sloppy>) -> (Runner, HardwarePatch) {
        character_run_of(json!({ "name": "chirp", "panel": 1 }), sloppy)
    }

    /// The same on a character given as a spec holds it.
    fn character_run_of(character: Value, sloppy: Option<Sloppy>) -> (Runner, HardwarePatch) {
        let character = Some(serde_json::from_value(character).expect("the character parses"));
        let spec = PolicySpec { character, sloppy, ..spec_of(vec![idle_rule()]) };
        let mut live = HardwarePatch::default();
        for (i, cc) in CHARACTER_CCS.into_iter().enumerate() {
            live.set(CcTarget::Panel(0), cc, 3 + i as u8);
        }
        live.set(CcTarget::Mixer, mixer::CH1_VOLUME, 90);
        (Runner::new(Policy::new(spec).unwrap()), live)
    }

    /// Ten seconds of Chirp on key 84: every knob it owns moves, it rests and comes back, a
    /// tick never carries more than the policy says, and nothing else is written. Seen failing with
    /// the runner's call to the character taken out (no CC at all).
    #[test]
    fn a_character_performs_on_its_panels_knobs_while_a_key_is_held() {
        let (mut r, mut live) = character_run(None);
        let most = r.policy().most_ccs_per_tick();
        assert_eq!(most, 10, "eight panel fields and the volume, and the idle rule's one output");
        let held = PolicyInputs { keys: vec![84], ..Default::default() };
        let mut seen: std::collections::BTreeMap<u8, std::collections::BTreeSet<u8>> = Default::default();
        let (mut silences, mut was_loud) = (0, false);
        for tick in 1..=1000 {
            let w = r.tick(f64::from(tick) / TICK_HZ, &held, &live);
            assert!(w.len() <= most, "tick {tick} sends {}", w.len());
            for w in w {
                let own = match w.target {
                    CcTarget::Panel(0) => CHARACTER_CCS.contains(&w.cc),
                    CcTarget::Mixer => w.cc == mixer::CH1_VOLUME,
                    _ => false,
                };
                assert!(own, "tick {tick} writes {:?} CC {}", w.target, w.cc);
                live.set(w.target, w.cc, w.value);
                seen.entry(if w.target == CcTarget::Mixer { 0 } else { w.cc }).or_default().insert(w.value);
            }
            let loud = live.get(CcTarget::Mixer, mixer::CH1_VOLUME) > 0;
            silences += u32::from(was_loud && !loud);
            was_loud = loud;
        }
        let values = |cc: u8| seen.get(&cc).map_or(0, |v| v.len());
        assert!(values(panel::SG_COARSE) > 40, "COARSE took {} values", values(panel::SG_COARSE));
        assert!(values(panel::DLPF_CUTOFF) > 10, "CUTOFF took {} values", values(panel::DLPF_CUTOFF));
        assert!(values(panel::SG_MOD_MG1) > 5, "the buzz took {} values", values(panel::SG_MOD_MG1));
        assert!(values(panel::SG_SCALE) >= 2, "the octave switched");
        assert!(values(panel::SG_WAVEFORM) >= 2, "the wave form changed");
        assert!(values(0) > 10 && silences >= 2, "the volume shapes syllables and rests: {} values, {silences} rests", values(0));
        assert_eq!(seen[&panel::SG_MOD_ON], [127].into(), "SG modulation is switched on once");
        assert_eq!(seen[&panel::MG1_FREQ], [crate::codec::unit_to_cc(crate::character::MG1_FREQ)].into());
        let report = r.report();
        assert_eq!((report["character"]["playing"].clone(), report["character"]["phrases"].clone()), (json!(true), json!(1)), "{report}");
    }

    /// What leaves for the synth is inside its bounds, read off the CCs the runner writes and not
    /// off the knobs behind them: the modulation never deeper than the pitch those CCs sound can
    /// take (index 1.15 from 650 Hz up, CC 13 under it), CUTOFF inside the span its tables were
    /// read over (CC 44 to 102) and a sounding volume inside the mixer law's (CC 20 to 89).
    ///
    /// Two characters ask for it: Chirp as learned and at full energy, and a made one that
    /// asks for buzz 1 on every frame while it sweeps the whole range of pitch, brightness and
    /// level. Keys 48 to 96 take the pitch far past the knobs' reach at both ends. Seen failing
    /// with the cap left out (Chirp on key 48, CC 53 at 156 Hz), and with the depth taken from
    /// the pitch asked where the reach holds the pitch under it (key 52, CC 25 at 551 Hz).
    #[test]
    fn what_a_character_sends_stays_inside_its_bounds_on_every_key() {
        use crate::character::{Character, END, KEY_84_ST, Next, Syllable};
        use crate::codec::{cc_to_bipolar, cc_to_selector};
        let dir = std::env::temp_dir().join(format!("ps3300-policy-bounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::learned::Store::new(dir.clone());
        let sweep = |n: usize, lo: f32, hi: f32| (0..30).map(|i| lo + (hi - lo) * ((n * 30 + i) % 240) as f32 / 239.0).collect::<Vec<f32>>();
        let syllable = |n: usize| Syllable {
            c: 0,
            gap: 0,
            st: sweep(n, -23.0, 31.0),
            db: sweep(n * 3 + 1, -40.0, 0.0),
            bright: sweep(n * 5 + 2, -0.5, 3.0),
            buzz: vec![1.0; 30],
        };
        let made = Character {
            name: "shrill".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: vec![[0, 0, 0]],
            syllables: (0..8).map(syllable).collect(),
            next: vec![Next { ctx: vec![], to: vec![0, 0, 0, 0, 0, 0, 0, 0, END] }],
            range_st: None,
        };
        store.save(&made).unwrap();
        // Half the swing of each step, cents, and the semitones it adds, both read off the synth.
        let at = |points: &[(f32, f32)], x: f32| {
            let w = points.windows(2).find(|w| x <= w[1].0).expect("inside the points");
            w[0].1 + (x - w[0].0) / (w[1].0 - w[0].0) * (w[1].1 - w[0].1)
        };
        let swing = [(0.0, 0.0), (1.0, 0.0), (2.0, 46.0), (3.0, 103.0), (4.0, 156.0), (5.0, 208.0), (13.0, 537.0), (32.0, 1229.0), (127.0, 4200.0)];
        let adds = [(0.0, 0.0), (12.7, 0.8), (31.75, 2.5), (63.5, 6.6), (127.0, 14.0)];
        let mut deepest = 0;
        for (name, energy) in [("chirp", None), ("chirp", Some(json!({ "input": "time_s", "from": [-1, 0] }))), ("shrill", None)] {
            for key in (48..=96).step_by(4) {
                let mut character = json!({ "name": name, "panel": 1 });
                if let Some(e) = &energy {
                    character["energy_input"] = e.clone();
                }
                let spec = PolicySpec { character: Some(serde_json::from_value(character).unwrap()), ..spec_of(vec![idle_rule()]) };
                let mut r = Runner::new(Policy::with_characters(spec, Some(&store)).unwrap());
                let mut live = HardwarePatch::default();
                let mut tick = 0;
                let mut sounded = 0;
                while tick < 800 {
                    speak(&mut r, &mut live, &mut tick, &PolicyInputs { keys: vec![key], ..Default::default() }, 1);
                    let [scale, coarse, cutoff, depth] = [panel::SG_SCALE, panel::SG_COARSE, panel::DLPF_CUTOFF, panel::SG_MOD_MG1].map(|cc| live.get(CcTarget::Panel(0), cc));
                    let volume = live.get(CcTarget::Mixer, mixer::CH1_VOLUME);
                    if volume == 0 {
                        continue;
                    }
                    sounded += 1;
                    deepest = deepest.max(depth);
                    let depth = f32::from(depth);
                    let st = KEY_84_ST + 12.0 * (f32::from(cc_to_selector(scale, 4)) - 2.0) + cc_to_bipolar(coarse, 7.0) + f32::from(key) - 84.0 + at(&adds, depth);
                    let hz = 1000.0 * (st / 12.0).exp2();
                    // COARSE is sent in steps of 11 cents, so the pitch and the index are read to 1%.
                    let index = at(&swing, depth) * 4.682e-4 * hz / 265.3;
                    assert!(depth <= 13.0 || (hz > 643.0 && index <= 1.1615), "{name} on key {key}, tick {tick}: CC {depth} at {hz} Hz is index {index}");
                    assert!((44..=102).contains(&cutoff), "{name} on key {key}, tick {tick}: CUTOFF {cutoff}");
                    assert!((20..=89).contains(&volume), "{name} on key {key}, tick {tick}: volume {volume}");
                }
                assert!(sounded > 300, "{name} on key {key} sounds on {sounded} ticks of 800");
            }
        }
        assert!(deepest > 13, "the cap over 650 Hz is reached: {deepest}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The last key let go: the panel is silent on that tick and the fields the character moved
    /// are back as they stood before the first key, and the next key plays again. Seen failing with
    /// the put-back loop skipped (SCALE stays where the last syllable left it).
    #[test]
    fn a_character_rests_and_puts_its_panel_back_when_the_keys_are_let_go() {
        let (mut r, mut live) = character_run(None);
        let before = live.clone();
        let (held, none) = (PolicyInputs { keys: vec![84], ..Default::default() }, PolicyInputs::default());
        let mut tick = 0;
        speak(&mut r, &mut live, &mut tick, &none, 10);
        assert_eq!(live, before, "no key, nothing written");
        speak(&mut r, &mut live, &mut tick, &held, 300);
        assert_ne!(live, before);
        speak(&mut r, &mut live, &mut tick, &none, 1);
        assert_eq!(live.get(CcTarget::Mixer, mixer::CH1_VOLUME), 0, "silent on the tick the key is let go");
        for cc in CHARACTER_CCS {
            assert_eq!(live.get(CcTarget::Panel(0), cc), before.get(CcTarget::Panel(0), cc), "CC {cc} is back");
        }
        assert!(speak(&mut r, &mut live, &mut tick, &none, 50).is_empty(), "and it stays at rest");
        assert_eq!(r.report()["character"]["playing"], json!(false));
        assert!(!speak(&mut r, &mut live, &mut tick, &held, 5).is_empty(), "the next key plays again");
    }

    /// One seed and the same playing make the same performance; a key going down starts a new
    /// phrase; Sloppy strays from it; and a performance keeps its time when ticks come late. Seen
    /// failing with one frame a tick whatever the clock (the late run falls behind).
    #[test]
    fn a_character_repeats_restarts_on_a_press_strays_and_keeps_time() {
        let coarse = |sloppy: Option<Sloppy>, second_at: Option<u32>, every: u32| {
            let (mut r, mut live) = character_run(sloppy);
            let mut path = Vec::new();
            for tick in (every..=600).step_by(every as usize) {
                let keys = if second_at.is_some_and(|t| tick >= t) { vec![72, 84] } else { vec![84] };
                for w in r.tick(f64::from(tick) / TICK_HZ, &PolicyInputs { keys, ..Default::default() }, &live) {
                    live.set(w.target, w.cc, w.value);
                }
                path.push((tick, live.get(CcTarget::Panel(0), panel::SG_COARSE), live.get(CcTarget::Mixer, mixer::CH1_VOLUME)));
            }
            (path, r.report()["character"]["phrases"].clone())
        };
        let (exact, phrases) = coarse(None, None, 1);
        assert_eq!(phrases, json!(1));
        assert_eq!(coarse(None, None, 1).0, exact, "the same again");
        let (pressed, phrases) = coarse(None, Some(200), 1);
        assert_eq!(phrases, json!(2), "a second key starts a new phrase");
        assert_eq!(pressed[..199], exact[..199]);
        assert_ne!(pressed[199..], exact[199..]);
        let on = Sloppy { on: true, amount_pct: 100, seed: 0 };
        assert_ne!(coarse(Some(on), None, 1).0, exact, "Sloppy strays");
        assert_eq!(coarse(Some(Sloppy { on: false, ..on }), None, 1).0, exact, "and off is exact");
        // Ticks 30 ms apart. That run's first tick is the third, so it began 20 ms after the on-time
        // one: at each of its ticks the knobs are where the on-time run had them two ticks earlier.
        let (late, _) = coarse(None, None, 3);
        let same = late.iter().filter(|l| exact.iter().any(|e| (e.0 + 2, e.1, e.2) == **l)).count();
        assert_eq!(same, late.len(), "late ticks that match the on-time run");
    }

    #[test]
    fn physical_repeats_restart_only_the_mirror_and_the_right_phrase() {
        for name in ["Bright", "Low"] {
            for hold in [true, false] {
                let mut spec = chirp_mode(STAGE_SENSITIVITY_DB);
                let how = spec.character.as_mut().unwrap();
                how.name = name.into();
                how.hold_phrase = hold;
                let (mut r, mut live) = run_of(spec);
                let before = left(&live);
                let mut tick = 0;
                let mut at = |keys: &[u8], repeats: &[u8]| {
                    let inputs = PolicyInputs { keys: keys.into(), physical_repeats: repeats.into(), ..Default::default() };
                    let notes = hear(&mut r, &mut live, &mut tick, &inputs, 1).notes;
                    let wire: Vec<_> = notes.iter().map(|(_, n)| n.midi()).collect();
                    (wire, r.live_character().unwrap().phrases, r.key_gesture().held_s)
                };
                assert_eq!(at(&[84], &[]), (vec![[0x91,84,64]], 1, 0.0));
                assert!(at(&[84], &[]).2 > 0.);
                assert_eq!(at(&[84], &[84]), (vec![[0x81,84,0], [0x91,84,64]], 2, 0.0), "{name}");
                assert!(at(&[84], &[]).0.is_empty(), "no stale replay");
                let _ = at(&[81,84], &[]);
                let lower = if hold { 2 } else { 4 };
                assert_eq!(at(&[81,84], &[81]), (vec![[0x81,81,0],[0x91,81,64]], lower, 0.0));
                assert_eq!(at(&[81,84], &[84]), (vec![[0x81,84,0],[0x91,84,64]], lower + 1, 0.0));
                assert_eq!(at(&[84], &[81]).0, [[0x81,81,0]], "a lifted key must stay up");
                assert_eq!(at(&[], &[84]).0, [[0x81,84,0]]);
                assert!(r.sounding().is_empty());
                assert_eq!(left(&live), before);
            }
        }
    }

    #[test]
    fn character_hold_phrase_keeps_the_top_note_and_does_not_reseed_push() {
        // Keep energy constant in both arms to isolate the player's phrase
        // (including Push's random throw) from its separate energy gesture.
        for name in ["Bright", "Low", "chirp"] {
            let play = |with_lower_keys: bool| {
                let mut spec = chirp_mode(STAGE_SENSITIVITY_DB);
                let how = spec.character.as_mut().unwrap();
                how.name = name.into();
                how.steer = CharacterSteer::None;
                how.hold_phrase = true;
                let (mut r, mut h) = run_of(spec);
                let before = left(&h);
                let mut path = Vec::new();
                let mut tick = 0;
                for i in 0..300 {
                    let keys = match i {
                        40..80 | 200..240 if with_lower_keys => vec![77, 81, 84],
                        80..150 if with_lower_keys => vec![79, 84],
                        _ => vec![84],
                    };
                    let input = PolicyInputs { keys, push: 1., ..Default::default() };
                    let _ = hear(&mut r, &mut h, &mut tick, &input, 1);
                    let at = r.live_character().unwrap();
                    assert!(at.hold_phrase && at.key == Some(84));
                    assert_eq!(at.phrases, 1, "{name} at {tick}");
                    path.push((left(&h), at.syllables));
                }
                // Release PUSH while the key is still down, then let go.
                let _ = hear(&mut r, &mut h, &mut tick, &mic(-90., &[84]), 100);
                let _ = hear(&mut r, &mut h, &mut tick, &mic(-90., &[]), 1);
                assert_eq!(left(&h), before);
                assert!(r.sounding().is_empty());
                path
            };
            for (i, (plain, chord)) in play(false).into_iter().zip(play(true)).enumerate() {
                assert_eq!(chord, plain, "{name} at {i}");
            }
        }
    }

    #[test]
    fn character_hold_phrase_is_explicit_and_a_new_upper_attack_still_restarts() {
        for hold in [true, false] {
            let mut c = json!({"name":"Bright","panel":1,"energy_input":{"input":"keys_held","from":[1,3]}});
            if hold { c["hold_phrase"] = json!(true); }
            let (mut r, mut h) = character_run_of(c, None);
            let mut tick = 0;
            let extra = u64::from(!hold);
            for (keys, count) in [
                (vec![84], 1), (vec![77, 84], 1 + extra),
                // The lowest newcomer is below C6, but D6 is new as well.
                (vec![76, 77, 84, 86], 2 + extra), (vec![77, 84], 2 + extra),
                (vec![79], 3 + extra), (vec![], 3 + extra), (vec![79], 4 + extra),
            ] {
                let _ = hear(&mut r, &mut h, &mut tick, &PolicyInputs { keys, ..Default::default() }, 4);
                let live = r.live_character().unwrap();
                assert_eq!(live.hold_phrase, hold);
                assert_eq!(live.phrases, count, "tick {tick}");
            }
        }
        // Switch and hand can share the same pitch. First touch still wins.
        let mut c = talker();
        c["hold_phrase"] = json!(true);
        let (mut r, mut h) = run_of(by_switch(0., 1, &[84], c));
        let mut tick = 0;
        for (keys, count) in [(vec![], 1), (vec![84], 2), (vec![81, 84], 2), (vec![], 2), (vec![84], 3)] {
            let _ = hear(&mut r, &mut h, &mut tick, &mic(-20., &keys), 12);
            assert_eq!(r.live_character().unwrap().phrases, count);
        }
    }

    /// One omitted read after the phrase starts just off the grid used to leave
    /// every subsequent observation one frame behind. Compare the panel at each
    /// surviving observation, including the silent gaps and the final release.
    #[test]
    fn character_phase_survives_a_missed_tick_and_an_isolated_late_wake() {
        for name in ["Bright", "Low"] {
            for on in [false, true] {
                let play = |first_ms: f64, second_ms: f64, skip: Option<u32>| {
                    let singing = Singing { character: name.into(), ..Default::default() };
                    let mut spec = stage_mode("chirp", STAGE_SENSITIVITY_DB, singing).unwrap();
                    spec.sloppy = Some(Sloppy { on, amount_pct: 100, seed: 0 });
                    let (mut r, mut live) = run_of(spec);
                    let before = left(&live);
                    let mut path = Vec::new();
                    let mut notes = Vec::new();
                    for tick in 0..=300 {
                        if skip == Some(tick) {
                            path.push(None);
                            continue;
                        }
                        let ms = match tick {
                            0 => first_ms,
                            1 => second_ms,
                            _ => f64::from(tick * 10),
                        };
                        let keys: &[u8] = if tick < 300 { &[84] } else { &[] };
                        let writes = r.tick(ms / 1000., &mic(-90., keys), &live);
                        assert!(writes.len() <= r.policy().most_ccs_per_tick());
                        for w in writes {
                            live.set(w.target, w.cc, w.value);
                        }
                        notes.extend(r.take_notes());
                        path.push(Some((left(&live), r.character.frames)));
                    }
                    assert_eq!(notes, [NoteEvent { panel: 1, ..KEY_84_ON }, NoteEvent { panel: 1, ..KEY_84_OFF }]);
                    assert_eq!(left(&live), before);
                    assert!(r.sounding().is_empty());
                    path
                };
                let exact = play(0., 10., None);
                for skip in [None, Some(1), Some(10)] {
                    for first_ms in [0.5, 0.99] {
                        let other = play(first_ms, 10., skip);
                        for (i, row) in other.iter().enumerate().filter(|(_, row)| row.is_some()) {
                            assert_eq!(row, &exact[i], "{name}, Sloppy {on}, first {first_ms}, skip {skip:?}, tick {i}");
                        }
                    }
                }
                // 0 to 19.1 ms looks just like 0.9 to 20 ms with a missed
                // observation. A prompt follow-up must keep the same frame.
                let late = play(0., 19.1, None);
                assert_eq!(late[1], exact[2]);
                for tick in 2..=300 {
                    assert_eq!(late[tick], exact[tick], "{name}, Sloppy {on}, late wake, tick {tick}");
                }
                let outside = play(1.01, 10., Some(10));
                for tick in 11..=12 {
                    assert_eq!(outside[tick], exact[tick - 1], "outside the 1 ms allowance, tick {tick}");
                }
            }
        }
    }

    /// Chirp's keys perform the character the settings name: the factory and the Stage mode both
    /// carry it, on LEFT and steered by the keys as chirp is, and no other mode takes it. A name
    /// learn_character made is found with the store and refused without it. Seen failing with
    /// `cast` giving the spec back as it came: the plan named "chirp", not "whale".
    #[test]
    fn chirp_performs_the_character_the_settings_name() {
        let dir = std::env::temp_dir().join(format!("ps3300-policy-cast-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::learned::Store::new(dir.clone());
        store.save(&crate::learned::learn("whale", "", &[crate::learned::tests::reading(30)]).unwrap().character).unwrap();
        let named = Singing { character: "whale".into(), ..Default::default() };
        for spec in [stage_mode("chirp", STAGE_SENSITIVITY_DB, named.clone()).unwrap(), factory("chirp", named.clone()).unwrap()] {
            assert_eq!(
                spec.character,
                Some(PolicyCharacter { name: "whale".into(), panel: 1, steer: CharacterSteer::Keys, energy_input: None, hold_phrase: false, recite: false, when: None, lift_input: None })
            );
            let policy = Policy::with_characters(spec.clone(), Some(&store)).unwrap();
            assert_eq!(policy.character.as_ref().map(|(panel, c)| (*panel, c.character.name.as_str())), Some((0, "whale")));
            assert!(Policy::new(spec).unwrap_err().contains("no character named \"whale\" (there is: chirp, Bright, Low, Bramble)"));
        }
        assert_eq!(stage_mode("chirp", 0.0, Singing::default()).unwrap().character.map(|c| c.name), Some("chirp".to_string()));
        for other in FACTORY.into_iter().filter(|f| !["chirp", "chirp_voice"].contains(f)) {
            assert_eq!(factory(other, named.clone()).unwrap().character, None, "{other}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn chirp_plays_distinct_phrases_for_the_built_in_characters_until_release() {
        use std::collections::BTreeSet;
        let mut phrases = BTreeSet::new();
        let held = mic(-90.0, &[84]);
        for name in ["chirp", "Bright", "Low"] {
            let settings = Singing { character: name.into(), ..Default::default() };
            let (mut r, mut live) = run_of(stage_mode("chirp", STAGE_SENSITIVITY_DB, settings).unwrap());
            let before = left(&live);
            let mut tick = 0;
            let mut phrase = Vec::new();
            for _ in 0..300 {
                hear(&mut r, &mut live, &mut tick, &held, 1);
                let volume = live.get(CcTarget::Mixer, mixer::CH1_VOLUME);
                if volume > 0 {
                    phrase.push([live.get(CcTarget::Panel(0), panel::SG_COARSE), volume]);
                }
            }
            let values = |i: usize| phrase.iter().map(|p| p[i]).collect::<BTreeSet<_>>().len();
            assert!(values(0) > 5 && values(1) > 5, "{name} used {} COARSE values and {} volumes", values(0), values(1));
            assert!(phrases.insert(phrase), "{name} repeated another character's controls");
            assert_eq!(r.report()["character"]["name"], json!(name));
            hear(&mut r, &mut live, &mut tick, &mic(-90.0, &[]), 1);
            assert_eq!(left(&live), before, "{name} should close LEFT and restore its controls");
            assert!(r.sounding().is_empty() && r.character.performer.is_none(), "{name} kept playing");
        }
    }

    /// A run swapped to a policy with another character while a key is held goes on in the new
    /// one from the next tick, as a new phrase, and the fields from before the first key are
    /// still the ones put back; swapped to the same character it goes on where it was. The new
    /// character here has 30 syllables against chirp's hundreds, so the performer's place in
    /// chirp is not a place in it. Seen failing with `replace` leaving `recast` unset: the tick
    /// after the swap panicked, "index out of bounds: the len is 30 but the index is 603".
    #[test]
    fn a_swap_to_another_character_starts_a_new_phrase_in_it() {
        let dir = std::env::temp_dir().join(format!("ps3300-policy-recast-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::learned::Store::new(dir.clone());
        let whale = crate::learned::learn("whale", "", &[crate::learned::tests::reading(30)]).unwrap().character;
        assert_eq!(whale.syllables.len(), 30);
        assert!(crate::character::chirp().character.syllables.len() > 100);
        store.save(&whale).unwrap();
        let as_who = |name: &str| {
            let character = Some(PolicyCharacter { name: name.into(), panel: 1, steer: CharacterSteer::Keys, energy_input: None, hold_phrase: false, recite: false, when: None, lift_input: None });
            Policy::with_characters(PolicySpec { character, ..spec_of(vec![idle_rule()]) }, Some(&store)).unwrap()
        };
        let (mut r, mut live) = character_run(None);
        let before = live.clone();
        let held = PolicyInputs { keys: vec![84], ..Default::default() };
        let mut tick = 0u32;
        let mut play = |r: &mut Runner, live: &mut HardwarePatch, inputs: &PolicyInputs, ticks: u32| {
            for _ in 0..ticks {
                tick += 1;
                for w in r.tick(f64::from(tick) / TICK_HZ, inputs, live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
        };
        play(&mut r, &mut live, &held, 300);
        assert_eq!(r.report()["character"]["phrases"], json!(1));
        // The same character again, as a sensitivity move makes it: no new phrase.
        r.replace(as_who("chirp"));
        play(&mut r, &mut live, &held, 100);
        assert_eq!(r.report()["character"]["phrases"], json!(1), "the same character goes on");
        r.replace(as_who("whale"));
        play(&mut r, &mut live, &held, 600);
        let report = r.report();
        assert_eq!((report["character"]["name"].clone(), report["character"]["phrases"].clone(), report["character"]["playing"].clone()), (json!("whale"), json!(2), json!(true)), "{report}");
        // The whale spans 2 to 9 semitones over 1 kHz: its phrase is in its own syllables.
        assert!(r.character.performer.as_ref().is_some_and(|p| p.syllables > 3), "{:?}", r.character.performer);
        play(&mut r, &mut live, &PolicyInputs::default(), 1);
        for cc in CHARACTER_CCS {
            assert_eq!(live.get(CcTarget::Panel(0), cc), before.get(CcTarget::Panel(0), cc), "CC {cc} is back as before the first key");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A recited character goes through its phrases in order, and each key going down starts the
    /// next one: with a key still held, and after every key was let go. Its first four phrases
    /// begin at places 0, 8, 17 and 27, and the report counts phrases from 1. Another character
    /// begins at its own first phrase, swapped in with no key held or under a held one. A
    /// character whose file holds no order is refused with the reason, and a spec that recites is
    /// written back as it came. Seen failing five ways: with the place not kept when the last key
    /// is let go, with `step` handing the performer no `recite` (the place stayed 0 through the
    /// first ticks), with `replace` keeping the place of the character before, with a swap under
    /// a held key going on as a press does (phrase 2, not phrase 1), and with the recital not
    /// checked when the policy is built (the odd file was taken).
    #[test]
    fn a_recited_character_goes_on_at_the_next_phrase_with_each_key_going_down() {
        let dir = std::env::temp_dir().join(format!("ps3300-policy-recite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::learned::Store::new(dir.clone());
        let whale = crate::learned::learn("whale", "", &[crate::learned::tests::reading(30)]).unwrap().character;
        store.save(&whale).unwrap();
        // The same file with one class counted once more than it has syllables.
        let mut odd = whale.clone();
        odd.name = "odd".into();
        let class = i32::from(odd.syllables[0].c);
        odd.next.iter_mut().find(|n| n.ctx.is_empty()).expect("the context of length 0").to.push(class);
        store.save(&odd).unwrap();
        let reciting = |name: &str| {
            let character = Some(serde_json::from_value(json!({ "name": name, "panel": 1, "recite": true })).unwrap());
            Policy::with_characters(PolicySpec { character, ..spec_of(vec![idle_rule()]) }, Some(&store))
        };
        let e = reciting("odd").unwrap_err();
        assert!(e.contains("character: odd cannot recite") && e.contains("is counted more often than it has syllables"), "{e}");

        let spec = json!({ "name": "chirp", "panel": 1, "recite": true });
        let c: PolicyCharacter = serde_json::from_value(spec.clone()).unwrap();
        assert_eq!((c.recite, serde_json::to_value(&c).unwrap()), (true, spec.clone()));
        let (mut r, mut live) = character_run_of(spec, None);
        let mut tick = 0;
        let place = |r: &Runner| r.character.performer.as_ref().map(|p| p.place());
        let phrase = |r: &Runner| r.report()["character"]["recite"].clone();
        let mut hold = |r: &mut Runner, live: &mut HardwarePatch, keys: &[u8], ticks: u32| {
            speak(r, live, &mut tick, &PolicyInputs { keys: keys.to_vec(), ..Default::default() }, ticks);
        };
        hold(&mut r, &mut live, &[84], 30);
        assert!(place(&r).is_some_and(|p| (1..8).contains(&p)), "30 ticks into the first phrase: {:?}", place(&r));
        assert_eq!(phrase(&r), json!({ "phrase": 1, "phrases": 16 }));
        hold(&mut r, &mut live, &[84, 86], 1);
        assert_eq!((place(&r), phrase(&r)), (Some(9), json!({ "phrase": 2, "phrases": 16 })), "a second key down: the second phrase from its top");
        hold(&mut r, &mut live, &[], 20);
        assert_eq!((place(&r), r.character.place, phrase(&r)), (None, 17, json!({ "phrase": 3, "phrases": 16 })), "every key let go");
        hold(&mut r, &mut live, &[72], 1);
        assert_eq!(place(&r), Some(18), "the next key down: the third phrase");
        // With no key held the whale is swapped in: its recital begins at its own first phrase.
        hold(&mut r, &mut live, &[], 5);
        assert_eq!(r.character.place, 27);
        r.replace(reciting("whale").unwrap());
        assert_eq!(r.character.place, 0);
        hold(&mut r, &mut live, &[84], 1);
        assert_eq!((place(&r), phrase(&r)), (Some(1), json!({ "phrase": 1, "phrases": 8 })));
        // And Chirp swapped back in under the held key starts at its first, where a press
        // would have gone on to the whale's next.
        hold(&mut r, &mut live, &[84], 200);
        assert!(place(&r).is_some_and(|p| p > 5), "{:?}", place(&r));
        r.replace(reciting("chirp").unwrap());
        hold(&mut r, &mut live, &[84], 1);
        assert_eq!((place(&r), phrase(&r)), (Some(1), json!({ "phrase": 1, "phrases": 16 })));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The runner counts a character's pitch knobs from its home key. Two characters hold the same
    /// four sweeps, one of them 7 semitones up: the first fills the knobs' reach on key 84 and is
    /// at home there, the second on key 91. Held on one key they send the same SCALE and COARSE
    /// tick for tick, the second sounding 7 semitones lower there than on its own key, and it
    /// sends them again on key 91, where the oscillator and not the knobs follows the key. The
    /// report names each one's home key. Seen failing with the runner giving the knobs key 84 as
    /// every character's home (the second character's first COARSE was 66 where the first's
    /// was 2).
    #[test]
    fn a_characters_pitch_knobs_are_counted_from_its_home_key() {
        let dir = std::env::temp_dir().join(format!("ps3300-policy-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::learned::Store::new(dir.clone());
        let sweeps = |name: &str, lift: f32| {
            use crate::character::{Character, END, Next, Syllable};
            let st = |i: usize| -30.0 + lift + i as f32 * 49.7 / 119.0;
            let syllable = |s: usize| Syllable { c: 0, gap: 5, st: (0..30).map(|j| st(s * 30 + j)).collect(), db: vec![0.0; 30], bright: vec![0.1; 30], buzz: vec![0.0; 30] };
            let made = Character {
                name: name.into(),
                description: String::new(),
                frame_ms: 10.0,
                classes: vec![[0, 0, 0]],
                syllables: (0..4).map(syllable).collect(),
                next: vec![Next { ctx: vec![], to: vec![0, 0, 0, 0, END] }],
                range_st: Some([-30.0 + lift, 19.7 + lift]),
            };
            store.save(&made).unwrap();
        };
        sweeps("low", 0.0);
        sweeps("high", 7.0);
        let pitch_knobs = |name: &str, key: u8| {
            let character = Some(serde_json::from_value(json!({ "name": name, "panel": 1, "recite": true })).unwrap());
            let mut r = Runner::new(Policy::with_characters(PolicySpec { character, ..spec_of(vec![idle_rule()]) }, Some(&store)).unwrap());
            let mut live = HardwarePatch::default();
            let sent: Vec<(u8, u8)> = speak(&mut r, &mut live, &mut 0, &PolicyInputs { keys: vec![key], ..Default::default() }, 150)
                .into_iter()
                .filter(|w| w.target == CcTarget::Panel(0) && [panel::SG_SCALE, panel::SG_COARSE].contains(&w.cc))
                .map(|w| (w.cc, w.value))
                .collect();
            (sent, r.report()["character"]["home_key"].clone())
        };
        let (low, high) = (pitch_knobs("low", 84), pitch_knobs("high", 84));
        assert_eq!((low.1, high.1), (json!(84), json!(91)));
        let coarse: std::collections::BTreeSet<u8> = low.0.iter().filter(|w| w.0 == panel::SG_COARSE).map(|w| w.1).collect();
        assert!(coarse.len() > 60 && low.0.iter().filter(|w| w.0 == panel::SG_SCALE).count() >= 4, "COARSE took {} values in {} sends", coarse.len(), low.0.len());
        assert_eq!(high.0, low.0);
        assert_eq!(pitch_knobs("high", 91).0, low.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What a character did over a stretch of ticks: the share of them it sounded on, the syllables
    /// it began a second, the energy the report gave at the end, the most the energy moved from
    /// one tick to the next, and the highest it stood.
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Stretch {
        sounding: f64,
        syllables_hz: f64,
        energy: Option<f64>,
        step: f64,
        peak: f64,
    }

    /// Run `r` for `ticks` with `keys_at(tick)` held, and read the stretch.
    fn stretch(r: &mut Runner, live: &mut HardwarePatch, tick: &mut u32, ticks: u32, keys_at: impl Fn(u32) -> Vec<u8>) -> Stretch {
        let (mut on, mut begun, mut step, mut peak) = (0u32, 0u64, 0.0f64, 0.0f64);
        for _ in 0..ticks {
            let before = (r.character.performer.as_ref().map_or(0, |p| p.syllables), r.character.energy);
            // `speak` runs the tick after `tick`.
            speak(r, live, tick, &PolicyInputs { keys: keys_at(*tick + 1), ..Default::default() }, 1);
            // A press starts the count again from 0, so a fall is a new phrase's own count.
            let now = r.character.performer.as_ref().map_or(0, |p| p.syllables);
            begun += if now >= before.0 { now - before.0 } else { now };
            on += u32::from(live.get(CcTarget::Mixer, mixer::CH1_VOLUME) > 0);
            step = step.max(before.1.zip(r.character.energy).map_or(0.0, |(a, b)| (b - a).abs()));
            peak = peak.max(r.character.energy.unwrap_or(0.0));
        }
        let s = f64::from(ticks) / TICK_HZ;
        Stretch { sounding: f64::from(on) / f64::from(ticks), syllables_hz: begun as f64 / s, energy: r.report()["character"]["energy"].as_f64(), step, peak }
    }

    /// One key held for 10 s, then two keys traded six times a second for 5 s with never a gap,
    /// then the last of them held for 15 s more; the energy is also read 3 s into that hold.
    /// `seed` picks the performance: Sloppy off strays nowhere and still gives the draw its seed.
    fn held_played_held(steer: &str, seed: u32) -> [Stretch; 4] {
        let sloppy = Some(Sloppy { on: false, amount_pct: 0, seed });
        let (mut r, mut live) = character_run_of(json!({ "name": "chirp", "panel": 1, "steer": steer }), sloppy);
        let mut tick = 0;
        let held = stretch(&mut r, &mut live, &mut tick, 1000, |_| vec![84]);
        let played = stretch(&mut r, &mut live, &mut tick, 500, |t| vec![if (t - 1001) * 6 / 100 % 2 == 0 { 86 } else { 84 }]);
        let soon = stretch(&mut r, &mut live, &mut tick, 300, |_| vec![84]);
        let after = stretch(&mut r, &mut live, &mut tick, 1200, |_| vec![84]);
        [held, played, soon, after]
    }

    /// Playing fast raises the energy and with it how much the character talks, and holding one key
    /// lets it fall back to the middle, where it talks as it does with nothing steering.
    ///
    /// The energy is the keys' own arithmetic and is read on one run: 0.5 on the held key, 1.0
    /// while two keys trade six times a second, 0.66 at 3 s into the hold after it and 0.5 at the
    /// end of it, never moving more than 0.0046 in a tick.
    ///
    /// What the energy does to the talking is read on the mean of seeds 0 to 59, measured
    /// 2026-12-22 as the share of the ticks that sound. The first held key: 0.756 with the keys
    /// steering against 0.764 with nothing steering. The fast playing: 0.982 against 0.949 (each
    /// press starts a phrase, so it talks most of the time either way). The last 12 s of the hold
    /// after it: 0.773 against 0.760. One 10 s performance cannot carry these checks, since its
    /// share moves more with its draw than with the steer; before 2026-12-22 this test compared
    /// one seed's stretches with each other and passed or failed by the draw.
    ///
    /// Seen failing four ways, when the syllables of a class were still drawn evenly: with the
    /// held key's energy at 0.25 (the first held key sounds on 0.667 of the ticks against 0.767),
    /// with the performer given no energy (the fast playing sounds on 0.9506 with the keys and
    /// with nothing steering alike), with the key rate left out of what the keys ask
    /// (energy 0.56 while playing), and with the energy taken as asked each tick (0.5 at 3 s after the playing, a step of 0.072).
    #[test]
    fn playing_faster_raises_a_characters_energy_and_holding_one_key_brings_it_back() {
        let [held, played, soon, after] = held_played_held("keys", 0);
        assert_eq!(held.energy, Some(CHARACTER_HELD), "{held:?}");
        assert!(played.energy.is_some_and(|e| e > 0.95), "six presses a second: {played:?}");
        assert!(soon.energy.is_some_and(|e| (CHARACTER_HELD + 0.02..0.7).contains(&e)), "3 s after the playing it is on its way down: {soon:?}");
        assert!(after.energy.is_some_and(|e| e <= CHARACTER_HELD + 0.01), "and 15 s after it is back at the middle: {after:?}");
        let most = [held, played, soon, after].iter().map(|s| s.step).fold(0.0, f64::max);
        assert!(most > 0.0 && most < 0.01, "the most the energy moves in a tick is {most}");
        // With nothing steering, the same playing reports no energy.
        assert!(held_played_held("none", 0).iter().all(|s| s.energy.is_none() && s.step == 0.0));
        // What the energy does to the talking is read on the mean of 60 performances, since one
        // 10 s performance moves more with its draw than with the steer.
        let ([held, played, after], [as_learned, played_unsteered, after_unsteered]) = (shares("keys"), shares("none"));
        assert!((held - as_learned).abs() < 0.05, "a held key sounds on {held} of the ticks against {as_learned} with nothing steering");
        assert!(played > played_unsteered + 0.015, "fast playing sounds on {played} of the ticks against {played_unsteered} with nothing steering");
        assert!((after - after_unsteered).abs() < 0.05, "back on a held key it sounds on {after} of the ticks against {after_unsteered}");
    }

    /// The mean share of the ticks a character sounds on over seeds 0 to 59: on the first held
    /// key, on the fast playing, and on the last 12 s of the hold after it.
    fn shares(steer: &str) -> [f64; 3] {
        let mut mean = [0.0; 3];
        for seed in 0..60 {
            let [held, played, _, after] = held_played_held(steer, seed);
            for (m, s) in mean.iter_mut().zip([held, played, after]) {
                *m += s.sounding / 60.0;
            }
        }
        mean
    }

    /// A leap between two presses lifts the energy for a moment. Measured in this run, 2026-12-22,
    /// with the held key at 0.5: after 5 s on key 60, a press an octave up peaks at 0.70, and 4 s
    /// after the press the energy is 0.55; a press 2 semitones up peaks at 0.53; two octaves do
    /// what one does. Seen failing with `CHARACTER_LEAP` at 0 (both peaks 0.5), and with the energy
    /// taken as asked each tick (an octave's peak 0.9 in one step of 0.4).
    #[test]
    fn a_leap_between_presses_lifts_the_energy_for_a_moment() {
        let leap = |to: u8| {
            let (mut r, mut live) = character_run_of(json!({ "name": "chirp", "panel": 1, "steer": "keys" }), None);
            let mut tick = 0;
            stretch(&mut r, &mut live, &mut tick, 500, |_| vec![60]);
            stretch(&mut r, &mut live, &mut tick, 400, |_| vec![to])
        };
        let (step, octave, two) = (leap(62), leap(72), leap(84));
        assert!(octave.peak > step.peak + 0.12, "{octave:?} against {step:?}");
        assert!(octave.peak < CHARACTER_HELD + CHARACTER_LEAP && octave.step < 0.01, "it comes in through the rise, not at once: {octave:?}");
        assert!(octave.energy.is_some_and(|e| e < CHARACTER_HELD + 0.07), "4 s on it has died away: {octave:?}");
        assert_eq!(two, octave, "an octave is the most a leap adds");
    }

    /// A spec written before the steer holds neither new field: it parses, is written back as it
    /// came, and runs with no energy, so every draw is the learned one. Chirp's own keys are
    /// steered. Seen failing with `steer` required in the spec (missing field `steer`).
    #[test]
    fn a_character_spec_from_before_the_steer_parses_and_runs_unsteered() {
        let old = json!({ "name": "chirp", "panel": 1 });
        let c: PolicyCharacter = serde_json::from_value(old.clone()).expect("an old spec parses");
        assert_eq!(c, PolicyCharacter { name: "chirp".into(), panel: 1, steer: CharacterSteer::None, energy_input: None, hold_phrase: false, recite: false, when: None, lift_input: None });
        assert_eq!(serde_json::to_value(&c).unwrap(), old);
        let (mut r, mut live) = character_run_of(old, None);
        let mut tick = 0;
        let run = stretch(&mut r, &mut live, &mut tick, 500, |_| vec![84]);
        assert!(run.energy.is_none() && run.sounding > 0.5 && r.report()["character"]["playing"] == json!(true), "{run:?}");
        // Said outright, none is the same run.
        let (mut r, mut live) = character_run_of(json!({ "name": "chirp", "panel": 1, "steer": "none" }), None);
        assert_eq!(stretch(&mut r, &mut live, &mut 0, 500, |_| vec![84]), run);
        let chirp = chirp_mode(STAGE_SENSITIVITY_DB).character.expect("Chirp has its character");
        assert_eq!(serde_json::to_value(&chirp).unwrap(), json!({ "name": "chirp", "panel": 1, "steer": "keys" }));
    }

    /// An input conducts the energy in place of the keys while it reads, through its range, and
    /// the run asks for the mic when that input needs it. Seen failing twice: with the reading
    /// left out of what is asked (the energy stays none), and with the character left out of
    /// `needs_voice`.
    #[test]
    fn an_input_conducts_a_characters_energy_and_the_keys_take_over_while_it_reads_nothing() {
        let by_level = |steer: &str| json!({ "name": "chirp", "panel": 1, "steer": steer, "energy_input": { "input": "voice_level_dbfs", "from": [-40, 0] } });
        let run = |steer: &str, level: Option<f32>, ticks: u32| {
            let (mut r, mut live) = character_run_of(by_level(steer), None);
            speak(&mut r, &mut live, &mut 0, &PolicyInputs { keys: vec![84], level_dbfs: level, ..Default::default() }, ticks);
            r.report()["character"]["energy"].as_f64()
        };
        // -10 dBFS in -40 to 0 is 0.75, taken as asked on the first tick; 0 dBFS is 1 and -60 is 0.
        assert_eq!([run("none", Some(-10.0), 300), run("none", Some(0.0), 1), run("none", Some(-60.0), 1)], [Some(0.75), Some(1.0), Some(0.0)]);
        assert_eq!([run("none", None, 300), run("keys", None, 300)], [None, Some(CHARACTER_HELD)], "no reading: nothing, or the keys");
        assert_eq!(run("keys", Some(-10.0), 300), Some(0.75), "a reading comes before the keys");
        let needs = |c: Value| {
            let p = Policy::new(PolicySpec { character: Some(serde_json::from_value(c).unwrap()), ..spec_of(vec![json!({ "id": "t", "input": "time_s", "map": { "kind": "linear", "from": [0, 1], "to": [0, 1] }, "target": { "field": "ch_volume", "panels": [3] } })]) }).unwrap();
            (p.needs_voice(), p.needs_synth())
        };
        assert_eq!(needs(json!({ "name": "chirp", "panel": 1 })), (false, false));
        assert_eq!(needs(by_level("none")), (true, false));
        assert_eq!(needs(json!({ "name": "chirp", "panel": 1, "energy_input": { "input": "synth_level_dbfs", "from": [-40, 0] } })), (false, true));
        let refused = |input: &str, from: [f64; 2]| {
            let c = serde_json::from_value(json!({ "name": "chirp", "panel": 1, "energy_input": { "input": input, "from": from } })).unwrap();
            Policy::new(PolicySpec { character: Some(c), ..spec_of(vec![idle_rule()]) }).unwrap_err()
        };
        assert!(refused("voice_sung_note", [0.0, 1.0]).contains("character.energy_input: VoiceSungNote is not read from one tick alone"), "{}", refused("voice_sung_note", [0.0, 1.0]));
        assert!(refused("voice_band_dbfs", [0.0, 1.0]).contains("VoiceBandDbfs is not read from one tick alone"));
        assert!(refused("time_s", [3.0, 3.0]).contains("character.energy_input: from [3.0, 3.0] needs two different numbers"), "{}", refused("time_s", [3.0, 3.0]));
    }

    #[test]
    fn a_character_that_is_not_known_or_on_no_panel_is_refused() {
        let with = |name: &str, panel: u8| {
            let character = PolicyCharacter { name: name.into(), panel, steer: CharacterSteer::None, energy_input: None, hold_phrase: false, recite: false, when: None, lift_input: None };
            Policy::new(PolicySpec { character: Some(character), ..spec_of(vec![idle_rule()]) })
        };
        let e = with("whale", 1).unwrap_err();
        assert!(e.contains("no character named \"whale\" (there is: chirp, Bright, Low, Bramble)"), "{e}");
        let e = with("chirp", 4).unwrap_err();
        assert!(e.contains("character: panel 4 is not 1, 2 or 3"), "{e}");
        assert!(with("chirp", 3).is_ok());
    }

    #[test]
    fn live_character_uses_the_conductor_that_read_and_the_key_that_performs() {
        let c = json!({
            "name": "low", "panel": 1, "steer": "keys", "when": {"switch": "talk", "on": true},
            "energy_input": {"input": "voice_level_dbfs", "from": [-40, 0], "when": {"switch": "talk", "on": true}}
        });
        let (mut r, mut live) = run_of(by_switch(250., 1, &[84], c));
        let mut tick = 0;
        hear(&mut r, &mut live, &mut tick, &mic(-90., &[72]), 25);
        let quiet = r.live_character().unwrap();
        assert_eq!(quiet.name, "Low");
        assert_eq!(quiet.steering, CharacterSteering::Speed);
        assert_eq!((quiet.energy_input, quiet.key, quiet.held_keys, quiet.energy), (None, Some(72), 1, Some(0.5)));
        hear(&mut r, &mut live, &mut tick, &mic(-10., &[]), 25);
        let voice = r.live_character().unwrap();
        assert_eq!(voice.steering, CharacterSteering::Input);
        assert_eq!(voice.energy_input, Some(PolicyInput::VoiceLevelDbfs));
        assert_eq!((voice.key, voice.held_keys, voice.playing), (Some(84), 0, true));
        let e = voice.energy.unwrap();
        assert!(e > 0.5 && e < 0.75, "a smoothed value, got {e}");
        hear(&mut r, &mut live, &mut tick, &mic(-90., &[]), 50);
        let off = r.live_character().unwrap();
        assert_eq!((off.playing, off.key, off.energy), (false, None, None));
        assert_eq!(off.steering, CharacterSteering::Speed);
    }

    #[test]
    fn live_character_tells_an_unsteered_draw_from_a_held_energy_and_custom_key_range() {
        let c = json!({ "name":"chirp", "panel":1, "energy_input":{"input":"voice_level_dbfs","from":[-40,0]} });
        let (mut r, mut live) = character_run_of(c, None);
        let keys = PolicyInputs { keys: vec![84], ..Default::default() };
        let mut tick = 0;
        speak(&mut r, &mut live, &mut tick, &keys, 5);
        assert_eq!(r.live_character().unwrap().steering, CharacterSteering::None);
        speak(&mut r, &mut live, &mut tick, &mic(-10., &[84]), 5);
        let energy = r.live_character().unwrap().energy;
        speak(&mut r, &mut live, &mut tick, &keys, 5);
        let held = r.live_character().unwrap();
        assert_eq!(held.steering, CharacterSteering::Held);
        assert_eq!((held.energy, held.energy_input), (energy, None));
        let c = json!({ "name":"Bright", "panel":1, "energy_input":{"input":"keys_held","from":[3,1]} });
        let (mut r, mut live) = character_run_of(c, None);
        speak(&mut r, &mut live, &mut 0, &keys, 5);
        let reversed = r.live_character().unwrap();
        assert_eq!((reversed.steering, reversed.energy), (CharacterSteering::Input, Some(1.)));
        assert_eq!(reversed.energy_input, Some(PolicyInput::KeysHeld));
    }

    /// Chirp on LEFT, performing while keys are held and while the switch `talk` is on. The
    /// switch reads the mic's level with no smoothing and no hold, on at -30 dBFS and off at -40,
    /// turns off `release_ms` after the level falls, and holds `keys` on `panel`. The one rule
    /// holds RIGHT's cutoff where it is, so nothing but the character moves LEFT.
    fn by_switch(release_ms: f32, panel: u8, keys: &[u8], character: Value) -> PolicySpec {
        let mut spec = spec_of(vec![json!({ "id": "t", "input": "time_s", "map": { "kind": "linear", "from": [0, 1000], "to": [0.5, 0.5] }, "target": { "field": "cutoff", "panels": [3] } })]);
        spec.switches = vec![
            serde_json::from_value(json!({ "id": "talk", "input": "voice_level_dbfs", "smoothing_ms": 0, "on_at": -30, "off_at": -40, "hold_ms": 0, "release_ms": release_ms, "notes": { "panel": panel, "keys": keys } }))
                .unwrap(),
        ];
        spec.character = Some(serde_json::from_value(character).unwrap());
        spec
    }

    /// The character `by_switch` runs when a test asks nothing more of it.
    fn talker() -> Value {
        json!({ "name": "chirp", "panel": 1, "when": { "switch": "talk", "on": true } })
    }

    /// A runner on `spec`, on a patch whose three volumes are closed and whose LEFT fields are set
    /// apart from anything the character sends.
    fn run_of(spec: PolicySpec) -> (Runner, HardwarePatch) {
        let mut live = HardwarePatch::default();
        for (i, cc) in CHARACTER_CCS.into_iter().enumerate() {
            live.set(CcTarget::Panel(0), cc, 3 + i as u8);
        }
        mixer::CH_VOLUME.iter().for_each(|&cc| live.set(CcTarget::Mixer, cc, 0));
        (Runner::new(Policy::new(spec).unwrap()), live)
    }

    /// A tick with the mic at `db` dBFS and `keys` held. A mic that is open always reads a level:
    /// -90 is the room with nobody talking.
    fn mic(db: f32, keys: &[u8]) -> PolicyInputs {
        PolicyInputs { keys: keys.to_vec(), ..level(db) }
    }

    /// LEFT as a character leaves it: its eight fields and LEFT's volume.
    fn left(live: &HardwarePatch) -> ([u8; 8], u8) {
        (CHARACTER_CCS.map(|cc| live.get(CcTarget::Panel(0), cc)), live.get(CcTarget::Mixer, mixer::CH1_VOLUME))
    }

    /// What `hear` ran: each note event with its tick, and every CC written.
    #[derive(Debug, Default)]
    struct Told {
        notes: Vec<(u32, NoteEvent)>,
        writes: Vec<Write>,
    }

    /// `ticks` ticks of `inputs` as `speak` runs them, each one held to the CCs the policy states
    /// for a tick.
    fn hear(r: &mut Runner, live: &mut HardwarePatch, tick: &mut u32, inputs: &PolicyInputs, ticks: u32) -> Told {
        let most = r.policy().most_ccs_per_tick();
        let mut told = Told::default();
        for _ in 0..ticks {
            let w = speak(r, live, tick, inputs, 1);
            assert!(w.len() <= most, "tick {tick} sends {} CCs, and the policy states {most}", w.len());
            told.writes.extend(w);
            told.notes.extend(r.take_notes().into_iter().map(|n| (*tick, n)));
        }
        told
    }

    const KEY_84_ON: NoteEvent = NoteEvent { panel: 0, note: 84, velocity: KEYBOARD_VELOCITY };
    const KEY_84_OFF: NoteEvent = NoteEvent { panel: 0, note: 84, velocity: 0 };

    /// A character with `when` performs with no key held while its switch is on. The tick the
    /// switch turns on starts a phrase and the run holds the switch's key on LEFT, and only the
    /// character's fields move. The level falling changes nothing yet: the key stays down and
    /// the phrase goes on through the release, 250 ms here. Then the switch turns off, and on that
    /// one tick the key is let go and the run ends: LEFT is silent and its fields are back as
    /// they stood. The switch turning on again starts another phrase on another seed. Seen
    /// failing three times: with the switch never standing in for a key ("COARSE took 1 values
    /// and the volume 1"), with the runs the switch starts left out of the seed (the second
    /// phrase was the first again), and with the switch's key stopped as its value falls, as any
    /// other switch's is ("the level falls: the key stays down", the key let go on tick 321).
    #[test]
    fn a_character_performs_while_its_switch_is_on_with_no_key_held() {
        let (mut r, mut live) = run_of(by_switch(250.0, 1, &[84], talker()));
        assert_eq!(r.policy().plan()["character_by_switch"], json!({ "switch": "talk", "key": 84 }));
        let before = live.clone();
        let mut tick = 0;
        let quiet = hear(&mut r, &mut live, &mut tick, &mic(-90.0, &[]), 20);
        assert!(quiet.notes.is_empty() && left(&live) == left(&before), "nobody talks, nothing plays");
        // 3 s of the voice: the notes, the CCs, and COARSE and the volume tick by tick.
        let phrase = |r: &mut Runner, live: &mut HardwarePatch, tick: &mut u32| {
            let (mut path, mut all) = (Vec::new(), Told::default());
            for _ in 0..300 {
                let told = hear(r, live, tick, &mic(-20.0, &[]), 1);
                all.notes.extend(told.notes);
                all.writes.extend(told.writes);
                path.push([live.get(CcTarget::Panel(0), panel::SG_COARSE), live.get(CcTarget::Mixer, mixer::CH1_VOLUME)]);
            }
            (path, all)
        };
        let values = |path: &[[u8; 2]], i: usize| path.iter().map(|p| p[i]).collect::<std::collections::BTreeSet<_>>().len();
        let (first, told) = phrase(&mut r, &mut live, &mut tick);
        assert_eq!(told.notes, vec![(21, KEY_84_ON)], "the switch's key on LEFT, from the tick the voice starts");
        assert!(values(&first, 0) > 10 && values(&first, 1) > 10, "COARSE took {} values and the volume {}", values(&first, 0), values(&first, 1));
        let own = |w: &Write| match w.target {
            CcTarget::Panel(0) => CHARACTER_CCS.contains(&w.cc),
            CcTarget::Mixer => w.cc == mixer::CH1_VOLUME,
            _ => false,
        };
        assert!(told.writes.iter().all(own), "only the character's fields move: {:?}", told.writes.iter().find(|w| !own(w)));
        let report = r.report();
        assert_eq!(
            (report["character"]["playing"].clone(), report["character"]["phrases"].clone(), report["character"]["runs_by_switch"].clone()),
            (json!(true), json!(1), json!(1)),
            "{report}"
        );
        assert_eq!(r.sounding(), [(0, 84)]);
        // The voice stops.
        let fell = hear(&mut r, &mut live, &mut tick, &mic(-90.0, &[]), 1);
        assert_eq!((fell.notes, r.sounding()), (vec![], &[(0, 84)][..]), "the level falls: the key stays down");
        assert_eq!(r.report()["character"]["playing"], json!(true), "inside the release the run goes on");
        let mut let_go = Vec::new();
        let ended = (1..=40).find(|_| {
            let_go.extend(hear(&mut r, &mut live, &mut tick, &mic(-90.0, &[]), 1).notes);
            r.report()["character"]["playing"] == json!(false)
        });
        assert_eq!(ended, Some(25), "the run ends the release after the level fell");
        assert_eq!(let_go, vec![(346, KEY_84_OFF)], "and the key is let go on the tick it ends");
        assert_eq!(left(&live), left(&before), "silent, and LEFT's fields are back");
        assert!(r.sounding().is_empty());
        // And starts again.
        let (second, told) = phrase(&mut r, &mut live, &mut tick);
        assert_eq!(told.notes, vec![(347, KEY_84_ON)]);
        assert_eq!((r.character.phrases, r.character.switched), (2, 2));
        assert!(second != first, "another phrase, on another seed: the second was the first again");
    }

    /// A pause shorter than the switch's release is the same phrase: the key stays down through
    /// it, no note is sent, and the performance is, tick for tick, the one a voice with no pause
    /// gets. A pause longer than the release lets the key go the release after the level fell
    /// and ends the run, and the voice coming back starts another. Seen failing twice: with the
    /// switch standing in only while its value is up ("200 ms under a release of 250 ms", 2
    /// phrases against 1), and with the switch's key stopped as its value falls ("the key stays
    /// down through the pause": it was let go on tick 101 and came back on tick 121).
    #[test]
    fn a_pause_shorter_than_the_switchs_release_is_the_same_phrase() {
        let run = |pause: u32| {
            let (mut r, mut live) = run_of(by_switch(250.0, 1, &[84], talker()));
            let (mut tick, mut path, mut notes) = (0, Vec::new(), Vec::new());
            for t in 1..=300u32 {
                let db = if (101..=100 + pause).contains(&t) { -90.0 } else { -20.0 };
                notes.extend(hear(&mut r, &mut live, &mut tick, &mic(db, &[]), 1).notes.into_iter().map(|(at, n)| (at, n.velocity > 0)));
                path.push(live.get(CcTarget::Panel(0), panel::SG_COARSE));
            }
            (path, notes, r.character.phrases)
        };
        let (straight, notes, phrases) = run(0);
        assert_eq!((notes, phrases), (vec![(1, true)], 1));
        let (paused, notes, phrases) = run(20);
        assert_eq!(phrases, 1, "200 ms under a release of 250 ms");
        assert_eq!(notes, vec![(1, true)], "the key stays down through the pause");
        assert_eq!(paused, straight, "and the performance goes on through it");
        let (long, notes, phrases) = run(40);
        assert_eq!(phrases, 2, "400 ms over it");
        assert_eq!(notes, vec![(1, true), (126, false), (141, true)], "let go the release after the level fell on tick 101, and down again with the voice");
        assert_ne!(long, straight);
    }

    /// Held keys come before the switch, and each hand-over does what `CharacterRun` says: a key
    /// pressed while the switch performs starts a new phrase and rests the switch's key; the key
    /// let go with the switch still on goes on in the same phrase, and the switch's key starts
    /// the tick after; the switch turning off and on under a held key changes nothing; a key on
    /// the switch's own note shares it, is not cut while it is down, and is released and started
    /// again in that order when it is let go; with neither, the run ends. Seen failing twice: with
    /// the switch never resting ("a key pressed: the switch's key rests", no note-off), and with
    /// the tick of rest after the last key left out (the key came back on tick 151, not 152).
    #[test]
    fn held_keys_take_a_character_over_from_its_switch_and_give_it_back() {
        let (mut r, mut live) = run_of(by_switch(250.0, 1, &[84], talker()));
        let mut tick = 0;
        let mut go = |r: &mut Runner, db: f32, keys: &[u8], ticks: u32| hear(r, &mut live, &mut tick, &mic(db, keys), ticks).notes;
        assert_eq!(go(&mut r, -20.0, &[], 100), vec![(1, KEY_84_ON)]);
        assert_eq!(go(&mut r, -20.0, &[72], 50), vec![(101, KEY_84_OFF)], "a key pressed: the switch's key rests");
        assert_eq!((r.character.phrases, r.sounding().len()), (2, 0), "and the press starts a phrase; LEFT plays the key itself");
        assert_eq!(go(&mut r, -20.0, &[], 50), vec![(152, KEY_84_ON)], "the key let go on tick 151: the switch's key starts the tick after");
        assert_eq!((r.character.phrases, r.character.performer.is_some()), (2, true), "in the same phrase");
        // A key on the switch's own note.
        assert_eq!(go(&mut r, -20.0, &[84], 50), vec![], "the key shares the note the run holds");
        assert_eq!((r.character.phrases, r.sounding()), (3, &[(0, 84)][..]));
        assert_eq!(go(&mut r, -90.0, &[84], 50), vec![], "the switch turns off under the key: the key's note is not cut");
        assert_eq!((r.switch_on("talk"), r.character.phrases, r.character.performer.is_some()), (Some(false), 3, true));
        assert_eq!(go(&mut r, -20.0, &[84], 50), vec![], "and on again under it");
        assert_eq!((r.switch_on("talk"), r.character.phrases), (Some(true), 3));
        assert_eq!(go(&mut r, -20.0, &[], 50), vec![(351, KEY_84_OFF), (352, KEY_84_ON)], "let go: released, then the switch's own");
        assert_eq!((r.character.phrases, r.character.switched), (3, 1));
        // The switch turns off under a key, and the key is then let go.
        assert_eq!(go(&mut r, -20.0, &[60], 10), vec![(401, KEY_84_OFF)]);
        assert_eq!(go(&mut r, -90.0, &[60], 50), vec![]);
        assert_eq!((r.switch_on("talk"), r.character.phrases, r.character.performer.is_some()), (Some(false), 4, true), "the keys perform");
        assert_eq!(go(&mut r, -90.0, &[], 1), vec![]);
        assert!(r.character.performer.is_none() && r.sounding().is_empty(), "neither holds: the run ends");
        assert_eq!(live.get(CcTarget::Mixer, mixer::CH1_VOLUME), 0);
    }

    /// A switch that rests under held keys claims no panel, so what the keys play there goes on
    /// as with no switch, on a panel other than LEFT too. On CENTER, with three keys on the switch
    /// and the keyboard mirrored there: the voice starts the three notes and the character moves
    /// CENTER and nothing on LEFT; a key pressed on the switch's top note rests the other two, and
    /// the top one goes on as the mirrored key with no note-off; the key let go releases it and
    /// the switch starts all three a tick later; the voice stopping lets them go the release
    /// after and puts CENTER back. With no mirror a held key leaves CENTER with no note, as it
    /// does with no switch, since only LEFT sounds the keyboard. Seen failing with the resting
    /// switch still claiming its panel, which shut the mirror out: "a key on the top note", three
    /// note-offs on tick 321 where two were expected, the mirrored key's among them.
    #[test]
    fn a_resting_switch_leaves_its_panel_to_the_mirror() {
        let on_center = |mirror: bool| {
            let character = json!({ "name": "chirp", "panel": 2, "when": { "switch": "talk", "on": true } });
            let mut spec = by_switch(250.0, 2, &[60, 84, 72], character);
            spec.mirror_keys = mirror.then(|| MirrorKeys { panels: vec![2], velocity: None, multi_channel_only: None });
            run_of(spec)
        };
        let all = |tick: u32, on: bool| [60, 84, 72].map(|note| (tick, NoteEvent { panel: 1, note, velocity: if on { KEYBOARD_VELOCITY } else { 0 } })).to_vec();
        let center = |live: &HardwarePatch| (CHARACTER_CCS.map(|cc| live.get(CcTarget::Panel(1), cc)), live.get(CcTarget::Mixer, mixer::CH_VOLUME[1]));

        let (mut r, mut live) = on_center(true);
        let before = live.clone();
        let mut tick = 0;
        assert!(hear(&mut r, &mut live, &mut tick, &mic(-90.0, &[]), 20).notes.is_empty(), "nobody talks");
        let told = hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 300);
        assert_eq!(told.notes, all(21, true), "the switch's three keys on CENTER");
        let own = |w: &Write| match w.target {
            CcTarget::Panel(1) => CHARACTER_CCS.contains(&w.cc),
            CcTarget::Mixer => w.cc == mixer::CH_VOLUME[1],
            _ => false,
        };
        let coarse: std::collections::BTreeSet<u8> = told.writes.iter().filter(|w| w.target == CcTarget::Panel(1) && w.cc == panel::SG_COARSE).map(|w| w.value).collect();
        assert!(coarse.len() > 10 && told.writes.iter().all(own), "the character moves CENTER alone: COARSE took {} values, {:?}", coarse.len(), told.writes.iter().find(|w| !own(w)));
        let pressed = hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[84]), 50).notes;
        assert_eq!(pressed, vec![all(321, false)[0], all(321, false)[2]], "a key on the top note: the other two rest, and the mirror keeps the top one down");
        assert_eq!((r.sounding(), r.character.phrases), (&[(1, 84)][..], 2));
        let let_go = hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 50).notes;
        assert_eq!(let_go, [vec![all(371, false)[1]], all(372, true)].concat(), "the key let go: its note is released, then the switch starts its three");
        let stopped = hear(&mut r, &mut live, &mut tick, &mic(-90.0, &[]), 40).notes;
        assert_eq!(stopped, all(446, false), "the voice stops on tick 421: the three are let go the release after");
        assert!(r.sounding().is_empty() && r.character.performer.is_none());
        assert_eq!((center(&live), left(&live)), (center(&before), left(&before)), "CENTER is back, and LEFT never moved");

        // No mirror: the key rests the switch, and nothing sounds CENTER while it is held.
        let (mut r, mut live) = on_center(false);
        let mut tick = 0;
        assert_eq!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 100).notes, all(1, true));
        assert_eq!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[84]), 50).notes, all(101, false), "the key rests all three");
        assert!(r.sounding().is_empty() && r.character.performer.is_some(), "the character performs with no note on CENTER");
        assert_eq!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 50).notes, all(152, true), "and the switch takes it back");
    }

    /// A key a replay plays (`Runner::play_keys`) is a note the run itself sends on LEFT, and it
    /// sounds while the switch a character performs by rests under it, the switch on and holding
    /// no note. Seen failing with the resting switch still claiming LEFT: no note was sent.
    #[test]
    fn a_key_a_replay_plays_sounds_while_the_characters_switch_rests() {
        let (mut r, mut live) = run_of(by_switch(250.0, 1, &[84], talker()));
        r.play_keys(&[72]);
        let played = hear(&mut r, &mut live, &mut 0, &mic(-20.0, &[72]), 50).notes;
        assert_eq!(played, vec![(1, NoteEvent { panel: 0, note: 72, velocity: KEYBOARD_VELOCITY })], "the played key sounds, and the switch holds no note under it");
        assert_eq!((r.switch_on("talk"), r.character.performer.is_some()), (Some(true), true));
    }

    /// Keys the synth's keyboard does not have are not held: with 36, 60 and 100 played for a
    /// replay and mirrored, the run holds 60 on each panel and nothing else, and its report counts
    /// no note the synth cannot sound. Seen failing twice: with `play_keys` taking every MIDI key,
    /// LEFT held 36 and 100, and with the mirror copying every key held, CENTER and RIGHT did.
    #[test]
    fn a_key_off_the_keyboard_is_neither_played_nor_mirrored() {
        let mut r = Runner::new(mirrored(&[2, 3]));
        r.play_keys(&[36, 60, 100]);
        r.tick(0.0, &unvoiced(0.0, &[36, 60, 100]), &HardwarePatch::default());
        assert_eq!(r.sounding(), [(0, 60), (1, 60), (2, 60)]);
        assert_eq!(r.report()["notes"]["started"], 3);
    }

    /// The key a switch holds for its character is one of the run's notes, so a run that stops
    /// mid-phrase releases it: the put-back holds it from its note-on, through the switch's
    /// release after the level has fallen, and no longer once a key has taken over or the switch
    /// has turned off. The notes go to the put-back as the engine's write sends them. Seen failing
    /// three times: with the switch's key never started ("stopped mid-phrase, the key is
    /// released", the put-back held no note), with the switch never resting under a key ("under a
    /// held key the run holds no note on LEFT"), and with the switch's key stopped as its value
    /// falls ("stopped inside the release, the key is released", the put-back held no note).
    #[test]
    fn a_run_stopped_mid_phrase_releases_the_key_its_switch_holds() {
        let (mut r, mut live) = run_of(by_switch(250.0, 1, &[84], talker()));
        let mut restore = RunRestore::new(live.clone(), 0);
        let mut tick = 0;
        let mut go = |r: &mut Runner, restore: &mut RunRestore, db: f32, keys: &[u8], ticks: u32| {
            for _ in 0..ticks {
                let notes: Vec<NoteEvent> = hear(r, &mut live, &mut tick, &mic(db, keys), 1).notes.into_iter().map(|(_, n)| n).collect();
                let _ = restore.note_notes(&notes, |m| m);
            }
        };
        go(&mut r, &mut restore, -20.0, &[], 100);
        assert_eq!(restore.notes_off(), [KEY_84_OFF.midi()], "stopped mid-phrase, the key is released");
        assert_eq!(restore.plan(&HardwarePatch::default()).1.notes_released, vec![(1, 84)]);
        go(&mut r, &mut restore, -20.0, &[72], 10);
        assert!(restore.notes_off().is_empty(), "under a held key the run holds no note on LEFT");
        go(&mut r, &mut restore, -20.0, &[], 10);
        assert_eq!(restore.notes_off(), [KEY_84_OFF.midi()], "given back");
        go(&mut r, &mut restore, -90.0, &[], 10);
        assert_eq!(restore.notes_off(), [KEY_84_OFF.midi()], "stopped inside the release, the key is released");
        go(&mut r, &mut restore, -90.0, &[], 20);
        assert!(restore.notes_off().is_empty() && r.switch_on("talk") == Some(false), "the switch turned off: already let go");
    }

    /// A run swapped mid-phrase while its switch performs: to the same character it goes on; to
    /// another it starts a new phrase in it with the switch's key still held, as the keys' run
    /// does; to a policy without the switch the next tick releases the key and ends the run, with
    /// LEFT back as it stood before the first phrase. Seen failing with `replace` leaving `recast`
    /// unset: the tick after the swap panicked, "index out of bounds: the len is 30 but the index
    /// is 687".
    #[test]
    fn a_swap_mid_phrase_recasts_a_run_its_switch_performs() {
        let dir = std::env::temp_dir().join(format!("ps3300-policy-recast-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::learned::Store::new(dir.clone());
        store.save(&crate::learned::learn("whale", "", &[crate::learned::tests::reading(30)]).unwrap().character).unwrap();
        let as_who = |name: &str| {
            let character = json!({ "name": name, "panel": 1, "when": { "switch": "talk", "on": true } });
            Policy::with_characters(by_switch(250.0, 1, &[84], character), Some(&store)).unwrap()
        };
        let (mut r, mut live) = run_of(by_switch(250.0, 1, &[84], talker()));
        let before = live.clone();
        let mut tick = 0;
        assert_eq!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 300).notes, vec![(1, KEY_84_ON)]);
        r.replace(as_who("chirp"));
        assert!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 100).notes.is_empty());
        assert_eq!(r.character.phrases, 1, "the same character goes on");
        r.replace(as_who("whale"));
        assert!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 600).notes.is_empty(), "the switch's key stays held");
        let report = r.report();
        assert_eq!(
            (report["character"]["name"].clone(), report["character"]["phrases"].clone(), report["character"]["runs_by_switch"].clone(), report["character"]["playing"].clone()),
            (json!("whale"), json!(2), json!(1), json!(true)),
            "{report}"
        );
        assert!(r.character.performer.as_ref().is_some_and(|p| p.syllables > 3), "{:?}", r.character.performer);
        // The keys' own chirp, with no switch.
        let keys_only = PolicySpec { switches: Vec::new(), character: Some(serde_json::from_value(json!({ "name": "chirp", "panel": 1 })).unwrap()), ..by_switch(250.0, 1, &[84], talker()) };
        r.replace(Policy::new(keys_only).unwrap());
        assert_eq!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 1).notes, vec![(1001, KEY_84_OFF)], "the next tick releases the key");
        assert!(r.character.performer.is_none() && r.sounding().is_empty(), "and ends the run");
        assert_eq!(left(&live), left(&before), "LEFT is back as before the first phrase");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A character's `when` must name a switch the policy has, in its on state, that holds a note
    /// on the character's panel, since that note is the one that sounds: every other shape is
    /// refused, saying which. A switch with several keys gives the highest as the key read. Seen
    /// failing with the note check taken out: "called `Result::unwrap_err()` on an `Ok` value".
    #[test]
    fn a_character_whose_switch_holds_no_note_on_its_panel_is_refused() {
        let refused = |spec: PolicySpec| Policy::new(spec).unwrap_err();
        let e = refused(by_switch(250.0, 3, &[84], talker()));
        assert!(e.contains("character.when: switch \"talk\" holds no note on panel 1; the character sends none of its own"), "its notes are on RIGHT: {e}");
        let mut patched = by_switch(250.0, 1, &[84], talker());
        patched.switches = vec![serde_json::from_value(json!({ "id": "talk", "input": "voice_level_dbfs", "on_at": -30, "off_at": -40, "patch": { "panel_3": { "mg1_waveform": "pink_noise" } } })).unwrap()];
        let e = refused(patched);
        assert!(e.contains("character.when: switch \"talk\" holds no note on panel 1"), "it holds a patch and no notes: {e}");
        let e = refused(by_switch(250.0, 1, &[84], json!({ "name": "chirp", "panel": 1, "when": { "switch": "talk", "on": false } })));
        assert!(e.contains("character.when: on is false, and switch \"talk\" holds its notes only while it is on"), "{e}");
        let e = refused(by_switch(250.0, 1, &[84], json!({ "name": "chirp", "panel": 1, "when": { "switch": "sing", "on": true } })));
        assert!(e.contains("character.when names switch \"sing\", which the policy does not have"), "{e}");
        let center = Policy::new(by_switch(250.0, 2, &[60, 84, 72], json!({ "name": "chirp", "panel": 2, "when": { "switch": "talk", "on": true } }))).unwrap();
        assert_eq!(center.plan()["character_by_switch"], json!({ "switch": "talk", "key": 84 }), "on CENTER, the highest of its keys");
    }

    /// The switch a character performs by may list no keys, and then holds that character's home
    /// key: 90 for Chirp, 84 for one the knobs reach whole from there. A swap to another
    /// character mid-phrase moves the note to that one's home, and the spec is written back as it
    /// came. A list with no keys is refused, naming the one that may, on another panel, on a
    /// switch no character performs by and in `held_notes`; beside a character that is not known,
    /// only the name is refused. Seen failing with every character given 84 ("left: [84, 84],
    /// right: [88, 84]", when Chirp's home was 88) and with the empty list left empty ("notes.keys: 0 keys").
    #[test]
    fn a_switch_that_lists_no_keys_holds_its_characters_home_key() {
        let dir = std::env::temp_dir().join(format!("ps3300-policy-home-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = crate::learned::Store::new(dir.clone());
        store.save(&crate::learned::learn("whale", "", &[crate::learned::tests::reading(30)]).unwrap().character).unwrap();
        let as_who = |name: &str| by_switch(250.0, 1, &[], json!({ "name": name, "panel": 1, "when": { "switch": "talk", "on": true } }));
        let [chirp, whale] = ["chirp", "whale"].map(|name| Policy::with_characters(as_who(name), Some(&store)).unwrap());
        assert_eq!([&chirp, &whale].map(|p| p.plan()["character_by_switch"]["key"].clone()), [json!(90), json!(84)]);
        assert_eq!(serde_json::to_value(chirp.spec()).unwrap()["switches"][0]["notes"], json!({ "panel": 1 }), "written back as it came");
        let note = |note: u8, velocity: u8| NoteEvent { panel: 0, note, velocity };
        let (mut r, mut live) = run_of(as_who("chirp"));
        let mut tick = 0;
        assert_eq!(hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 100).notes, vec![(1, note(90, KEYBOARD_VELOCITY))]);
        r.replace(whale);
        let moved = hear(&mut r, &mut live, &mut tick, &mic(-20.0, &[]), 100).notes;
        assert_eq!(moved, vec![(101, note(90, 0)), (101, KEY_84_ON)], "the note moves with the character");
        assert_eq!(r.character.phrases, 2, "in a new phrase");
        let refused = |spec: PolicySpec| Policy::new(spec).unwrap_err();
        let but = "0 keys, a list holds 1 to 16. Only the switch a character's when names may leave them out, for that character's home key";
        let e = refused(by_switch(250.0, 2, &[], talker()));
        assert!(e.contains("switches[0] (talk): notes.keys: ") && e.contains(but), "its notes are on CENTER, the character on LEFT: {e}");
        let e = refused(PolicySpec { character: None, ..by_switch(250.0, 1, &[], talker()) });
        assert!(e.contains("switches[0] (talk): notes.keys: ") && e.contains(but), "no character performs by it: {e}");
        let e = refused(PolicySpec { held_notes: Some(SwitchNotes { panel: 3, keys: Vec::new(), velocity: None }), ..as_who("chirp") });
        assert!(e.contains("held_notes.keys: ") && e.contains(but), "{e}");
        let e = refused(as_who("whale"));
        assert!(e.contains("no character named \"whale\"") && !e.contains("keys"), "with no store the name alone is refused: {e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An energy input that waits on a switch conducts only while the switch is in its state.
    /// With a key held and the room quiet the keys steer, where the level alone holds the energy
    /// at 0; once the voice turns the switch on, the level conducts. A `when` that names a switch
    /// the policy does not have is refused. Seen failing with the wait left out of what conducts:
    /// the energy read 0.0 under the held key, not 0.5.
    #[test]
    fn an_energy_input_that_waits_on_a_switch_leaves_the_keys_to_steer_until_it_is_on() {
        let conducted = |when: Option<&str>| {
            let mut c = json!({ "name": "chirp", "panel": 1, "steer": "keys", "when": { "switch": "talk", "on": true }, "energy_input": { "input": "voice_level_dbfs", "from": [-40, 0] } });
            if let Some(switch) = when {
                c["energy_input"]["when"] = json!({ "switch": switch, "on": true });
            }
            by_switch(250.0, 1, &[84], c)
        };
        let energy = |r: &Runner| r.report()["character"]["energy"].as_f64();
        let (mut r, mut live) = run_of(conducted(Some("talk")));
        let mut tick = 0;
        hear(&mut r, &mut live, &mut tick, &mic(-90.0, &[72]), 300);
        assert_eq!(energy(&r), Some(CHARACTER_HELD), "a quiet room and one held key: the keys steer");
        hear(&mut r, &mut live, &mut tick, &mic(-10.0, &[72]), 800);
        assert_eq!(energy(&r), Some(0.75), "the voice at -10 dBFS in -40 to 0 conducts");
        let (mut r, mut live) = run_of(conducted(None));
        hear(&mut r, &mut live, &mut 0, &mic(-90.0, &[72]), 300);
        assert_eq!(energy(&r), Some(0.0), "with no wait the room's level conducts all the time");
        let e = Policy::new(conducted(Some("sing"))).unwrap_err();
        assert!(e.contains("character.energy_input: when names switch \"sing\", which the policy does not have"), "{e}");
    }

    /// A lift input adds its semitones to the register: here the highest key held, 60 to 96, reads
    /// onto -12 to 12 semitones. The pitch LEFT's knobs ask for is the octave switch and COARSE.
    /// What is short of 12 on the mean of the ticks that sound in both runs is the character's range
    /// holding a syllable in, and the pitch modulation's own shift, which COARSE takes out; COARSE
    /// goes in steps of 11 cents, so the mean may pass 12 by one. Key 78, the middle, lifts by 0 and asks for
    /// the pitches of the run with no lift. What a lift cannot read from one tick, numbers out of
    /// range and voice_sung_register without sung_notes are refused, and a level against the
    /// voice's own needs sung_notes for the energy as for a rule. Seen failing with the lift left
    /// out of the frame: "key 96 lifts the mean by 0".
    #[test]
    fn a_lift_input_moves_a_characters_register() {
        let lifted = json!({ "name": "chirp", "panel": 1, "lift_input": { "input": "key_highest", "from": [60, 96], "semitones": [-12, 12] } });
        let plain = json!({ "name": "chirp", "panel": 1 });
        // The pitch asked for on each tick that sounds, and the lift the run ends on.
        let pitches = |character: &Value, key: u8| {
            let (mut r, mut live) = character_run_of(character.clone(), None);
            let (mut tick, mut out) = (0, Vec::new());
            for _ in 0..1000 {
                speak(&mut r, &mut live, &mut tick, &PolicyInputs { keys: vec![key], ..Default::default() }, 1);
                let scale = crate::codec::cc_to_selector(live.get(CcTarget::Panel(0), panel::SG_SCALE), 4);
                let coarse = crate::codec::cc_to_bipolar(live.get(CcTarget::Panel(0), panel::SG_COARSE), 7.0);
                out.push((live.get(CcTarget::Mixer, mixer::CH1_VOLUME) > 0).then_some(12.0 * f32::from(scale) + coarse));
            }
            (out, r.character.lift)
        };
        let mean_lift = |key: u8| {
            let ((with, lift), (without, none)) = (pitches(&lifted, key), pitches(&plain, key));
            assert_eq!(none, 0.0);
            let by: Vec<f32> = with.iter().zip(&without).filter_map(|(a, b)| Some((*a)? - (*b)?)).collect();
            assert!(by.len() > 300, "{} ticks sound in both", by.len());
            (by.iter().sum::<f32>() / by.len() as f32, lift)
        };
        let (up, lift) = mean_lift(96);
        assert_eq!(lift, 12.0);
        assert!((9.0..=12.11).contains(&up), "key 96 lifts the mean by {up}");
        let (down, lift) = mean_lift(60);
        assert_eq!(lift, -12.0);
        assert!((-12.11..=-9.0).contains(&down), "key 60 lowers the mean by {down}");
        assert_eq!(pitches(&lifted, 78), pitches(&plain, 78), "the middle key lifts by 0");
        let compiled = |character: Value, sung: bool| {
            let character = Some(serde_json::from_value(character).unwrap());
            Policy::new(PolicySpec { character, sung_notes: sung.then(|| listening(0.0)), ..spec_of(vec![idle_rule()]) }).map(|p| (p.needs_voice(), p.plan()["character_by_switch"].clone()))
        };
        let lifting = |input: &str, from: [f64; 2], semitones: [f32; 2]| json!({ "name": "chirp", "panel": 1, "lift_input": { "input": input, "from": from, "semitones": semitones } });
        let e = compiled(lifting("voice_sung_note", [0.0, 1.0], [-12.0, 12.0]), true).unwrap_err();
        assert!(e.contains("character.lift_input: VoiceSungNote is not read from one tick alone"), "{e}");
        let e = compiled(lifting("voice_band_dbfs", [0.0, 1.0], [-12.0, 12.0]), true).unwrap_err();
        assert!(e.contains("character.lift_input: VoiceBandDbfs is not read from one tick alone"), "{e}");
        let e = compiled(lifting("key_highest", [60.0, 60.0], [-12.0, 12.0]), false).unwrap_err();
        assert!(e.contains("character.lift_input: from [60.0, 60.0] needs two different numbers"), "{e}");
        let e = compiled(lifting("key_highest", [60.0, 96.0], [-12.0, 30.0]), false).unwrap_err();
        assert!(e.contains("character.lift_input: semitones [-12.0, 30.0] is outside -24 to 24"), "{e}");
        let e = compiled(lifting("voice_sung_register", [0.0, 1.0], [-12.0, 12.0]), false).unwrap_err();
        assert!(e.contains("voice_sung_register needs sung_notes: it places the note they sound in the range they have sounded"), "{e}");
        assert_eq!(compiled(lifting("voice_sung_register", [0.0, 1.0], [-24.0, 24.0]), true), Ok((true, Value::Null)), "with sung_notes it compiles and asks for the mic");
        let own = json!({ "name": "chirp", "panel": 1, "energy_input": { "input": "voice_level_own_db", "from": [-12, 0] } });
        let e = compiled(own.clone(), false).unwrap_err();
        assert!(e.contains("voice_level_own_db, voice_band_own_db and voice_consonant_own_db need sung_notes"), "{e}");
        assert_eq!(compiled(own, true), Ok((true, Value::Null)));
    }

    /// `chirp_voice` at the window's sensitivity, on a patch whose LEFT fields are set apart from
    /// anything the character sends and whose volumes are closed.
    fn chirp_voice_run() -> (Runner, HardwarePatch) {
        run_of(chirp_voice(STAGE_SENSITIVITY_DB))
    }

    /// The note that sounds `chirp_voice`: Chirp's home key on LEFT, let go at velocity 0.
    fn home(velocity: u8) -> NoteEvent {
        NoteEvent { panel: 0, note: crate::character::chirp().home_key(), velocity }
    }

    /// Speech for the `chirp_voice` tests: a voiced tick at `level` dBFS and `pitch` MIDI.
    fn talking(level: f32, pitch: f32) -> PolicyInputs {
        spoken(pitch, 600.0, 1500.0, level)
    }

    /// The room with nobody talking, for the `chirp_voice` tests.
    fn hush() -> PolicyInputs {
        PolicyInputs { level_dbfs: Some(-90.0), unvoiced: Some(0.0), consonant_dbfs: Some(-100.0), hf_share: Some(0.05), ..Default::default() }
    }

    /// The "s" the Chirp tests make.
    fn ess() -> PolicyInputs {
        PolicyInputs { level_dbfs: Some(-24.0), unvoiced: Some(1.0), consonant_dbfs: Some(-12.0), hf_share: Some(0.9), ..Default::default() }
    }

    /// `chirp_voice` is what its description says. Talking starts a phrase on LEFT: the note on
    /// for Chirp's home key, 90, goes out on LEFT, its knobs move, CENTER stays closed and RIGHT
    /// stays closed until an "s". The voice stopping ends the run inside 0.3 s, and on that tick
    /// the key is let go, LEFT is silent and its fields are back. No tick sends more CCs than the
    /// policy states, 13, and the run needs the mic and a synth in multi-channel mode. Measured in
    /// this run, 2026-12-22, on these inputs, a step from a room at -90 dBFS to a voice at -10 and
    /// back: the key goes down on the voice's second tick, and the run ends, with the key let go,
    /// 26 ticks after the voice stops. Seen failing four times: with the runner's stand-in taken out
    /// ("COARSE took 1 values and the volume 1"), with the switch's key never started ("talking
    /// starts the key on LEFT", no note), with the factory's character given no `when` (the plan
    /// named no switch), and with the switch's key stopped as its value falls ("the key is let go
    /// on the tick the run ends", 1 against 26).
    #[test]
    fn chirp_voice_talks_on_left_while_the_voice_does_and_stops_with_it() {
        let (mut r, mut live) = chirp_voice_run();
        let policy = r.policy().clone();
        assert_eq!(policy.most_ccs_per_tick(), 13, "the chirp's volume on RIGHT, the chirp's three fields, the character's nine");
        assert!(policy.most_ccs_per_tick() <= 35);
        assert!(policy.needs_voice() && policy.plays_notes(), "it reads the mic and holds a note, so the synth must be in multi-channel mode");
        assert_eq!(policy.plan()["character_by_switch"], json!({ "switch": "voice", "key": 90 }));
        let before = live.clone();
        let mut tick = 0;
        let quiet = hear(&mut r, &mut live, &mut tick, &hush(), 100);
        assert!(quiet.notes.is_empty() && left(&live) == left(&before), "nobody talks: nothing sounds and LEFT is as it stood");
        // Three seconds of talk.
        let (mut coarse, mut volume, mut notes, mut others) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new(), Vec::new(), [0u8; 2]);
        for _ in 0..300 {
            notes.extend(hear(&mut r, &mut live, &mut tick, &talking(-10.0, 50.0), 1).notes);
            coarse.insert(live.get(CcTarget::Panel(0), panel::SG_COARSE));
            volume.insert(live.get(CcTarget::Mixer, mixer::CH1_VOLUME));
            others = [others[0].max(live.get(CcTarget::Mixer, mixer::CH2_VOLUME)), others[1].max(live.get(CcTarget::Mixer, mixer::CH3_VOLUME))];
        }
        assert_eq!(notes.iter().map(|(_, n)| *n).collect::<Vec<_>>(), vec![home(KEYBOARD_VELOCITY)], "talking starts the key on LEFT");
        // The voice's first tick is 101.
        let started = notes[0].0 - 100;
        assert!(started <= 5, "the key goes down on tick {started} of the voice");
        assert!(coarse.len() > 10 && volume.len() > 10, "COARSE took {} values and the volume {}", coarse.len(), volume.len());
        assert_eq!(others, [0, 0], "CENTER rests, and RIGHT waits for an s");
        let report = r.report();
        assert_eq!((report["character"]["playing"].clone(), report["character"]["phrases"].clone(), report["character"]["runs_by_switch"].clone()), (json!(true), json!(1), json!(1)), "{report}");
        // The voice stops.
        let mut off = None;
        let ended = (1..=60u32).find(|n| {
            let told = hear(&mut r, &mut live, &mut tick, &hush(), 1);
            if told.notes.iter().any(|(_, n)| *n == home(0)) {
                off = Some(*n);
            }
            r.report()["character"]["playing"] == json!(false)
        });
        let (off, ended) = (off.expect("the key is let go"), ended.expect("the run ends"));
        assert_eq!(off, ended, "the key is let go on the tick the run ends");
        assert!(ended <= 30, "the run ends {ended} ticks after the voice stops: inside 0.3 s");
        // The figures the comment above states.
        assert_eq!((started, ended), (2, 26));
        assert_eq!(left(&live), left(&before), "LEFT is silent and its fields are back");
        assert!(r.sounding().is_empty());
    }

    /// `chirp_voice` stops when its mic goes in the middle of a word, since the run goes on without
    /// one, and a key still performs it. Seen failing with a character's stale voice never read as
    /// silence: it talked on for the whole 2 s.
    #[test]
    fn chirp_voice_stops_talking_when_its_mic_goes() {
        let (mut r, mut live) = chirp_voice_run();
        let mut tick = 0;
        hear(&mut r, &mut live, &mut tick, &hush(), 100);
        hear(&mut r, &mut live, &mut tick, &talking(-10.0, 50.0), 100);
        let playing = |r: &Runner| r.report()["character"]["playing"] == json!(true);
        assert!(playing(&r));
        let ended = (1..=200u32).find(|_| {
            hear(&mut r, &mut live, &mut tick, &PolicyInputs::default(), 1);
            !playing(&r)
        });
        // As long as a voice that stops takes, and `VOICE_STAYS_S` before the mic counts as gone.
        assert!(ended.is_some_and(|n| n <= 50), "{ended:?}");
        assert!(r.sounding().is_empty());
        hear(&mut r, &mut live, &mut tick, &PolicyInputs { keys: vec![72], ..Default::default() }, 10);
        assert!(playing(&r), "a key performs it with no mic");
    }

    /// Every Stage mode but Vocoder can be played from its keys, and a policy only a voice, the
    /// synth or the time moves cannot. Seen failing with the key voice not counted: match.
    #[test]
    fn keys_suffice_for_every_mode_but_vocoder() {
        let suffice = |name: &str| Policy::new(factory_at(name, 0.0, Singing::default()).unwrap()).unwrap().keys_suffice();
        for name in ["match", "talkbox", "voice", "sing", "robot", "chirp", "chirp_voice", "weird"] {
            assert!(suffice(name), "{name}");
        }
        assert!(!suffice("vocoder"));
        for input in ["voice_level_dbfs", "time_s"] {
            let spec = json!({"name": "v", "rules": [{"id": "v", "input": input, "map": {"kind": "linear", "from": [-60, 0], "to": [0, 0.5]},
                "target": {"field": "ch_volume", "panels": [1]}}]});
            assert!(!Policy::new(serde_json::from_value(spec).unwrap()).unwrap().keys_suffice(), "{input}");
        }
    }

    /// `chirp_voice` stops inside 0.3 s of the sound stopping whatever the sound's length, the
    /// shortest that starts it included: the bound is checked at the input that stretches it,
    /// since a switch's hold keeps its release from starting. A sound of one tick does not start
    /// it. Measured in this run, 2026-12-22, a step from a room at -90 dBFS to a voice at -10 and
    /// back: the run ends, with no note left sounding, 26 ticks after a sound of 2, 3, 5, 10, 30
    /// or 300 ticks. Seen failing with the factory's hold at 100 ms: 35, 34, 32, 27, 26 and 26
    /// ticks.
    #[test]
    fn chirp_voice_talks_on_no_longer_after_a_short_sound_than_after_a_long_one() {
        let talks_on = |voiced: u32| {
            let (mut r, mut live) = chirp_voice_run();
            let mut tick = 0;
            hear(&mut r, &mut live, &mut tick, &hush(), 100);
            hear(&mut r, &mut live, &mut tick, &talking(-10.0, 50.0), voiced);
            let playing = |r: &Runner| r.report()["character"]["playing"] == json!(true);
            let started = playing(&r);
            let ended = (1..=100u32).find(|_| {
                hear(&mut r, &mut live, &mut tick, &hush(), 1);
                !playing(&r)
            });
            (started, ended, r.sounding().is_empty())
        };
        assert!(!talks_on(1).0, "one tick of sound is under the switch's smoothing and starts nothing");
        let after: Vec<_> = [2, 3, 5, 10, 30, 300].into_iter().map(talks_on).collect();
        assert!(after.iter().all(|(started, ended, silent)| *started && ended.is_some_and(|n| n <= 30) && *silent), "inside 0.3 s of each: {after:?}");
        // The figures the comment above states.
        assert_eq!(after.iter().map(|a| a.1).collect::<Vec<_>>(), [Some(26); 6]);
    }

    /// In `chirp_voice` a breath between words is the same phrase and a longer stop is not: the
    /// voice coming back 150 ms later goes on in the phrase it was in, and 500 ms later starts
    /// another. Seen failing with the factory's release at 0: "a breath of 150 ms", 2 phrases
    /// against 1.
    #[test]
    fn chirp_voice_keeps_its_phrase_through_a_breath() {
        let phrases = |pause: u32| {
            let (mut r, mut live) = chirp_voice_run();
            let mut tick = 0;
            hear(&mut r, &mut live, &mut tick, &talking(-10.0, 50.0), 150);
            hear(&mut r, &mut live, &mut tick, &hush(), pause);
            hear(&mut r, &mut live, &mut tick, &talking(-10.0, 50.0), 150);
            (r.character.phrases, r.character.performer.is_some())
        };
        assert_eq!(phrases(15), (1, true), "a breath of 150 ms");
        assert_eq!(phrases(50), (2, true), "a stop of 500 ms");
    }

    /// In `chirp_voice` the voice's level conducts the energy while it talks, louder is more
    /// agitated, and with no voice the keys steer as in Chirp. The level is read against the
    /// singer's own loud level, which the run learns from the voice: 6 s at -10 dBFS sets it
    /// there, and the same voice 12 dB down then asks for no energy at all. Seen failing twice:
    /// with the factory's energy input taken out ("loud 0.5 against soft 0.5", what one held key
    /// asks), and with the energy input's wait on the switch ignored (the held key read 0.0, not
    /// 0.5).
    #[test]
    fn chirp_voice_is_more_agitated_the_louder_the_voice() {
        let (mut r, mut live) = chirp_voice_run();
        let mut tick = 0;
        let mut energy = |r: &mut Runner, level: f32, ticks: u32| {
            hear(r, &mut live, &mut tick, &talking(level, 50.0), ticks);
            r.report()["character"]["energy"].as_f64().unwrap_or(f64::NAN)
        };
        let loud = energy(&mut r, -10.0, 600);
        assert_eq!(r.report()["sung"]["loud_level_dbfs"], json!(-10.0), "the run has learned the voice's loud level");
        let soft = energy(&mut r, -22.0, 800);
        assert!(loud > 0.95 && soft < 0.05, "loud {loud} against soft {soft}");
        assert_eq!(r.character.phrases, 1, "one phrase through both");
        let (mut r, mut live) = chirp_voice_run();
        hear(&mut r, &mut live, &mut 0, &PolicyInputs { keys: vec![72], ..hush() }, 800);
        assert_eq!(r.report()["character"]["energy"], json!(CHARACTER_HELD), "no voice and one held key: the keys steer, as learned");
    }

    /// In `chirp_voice` the keys still perform the character as in Chirp, and come before the
    /// voice: a key held with no voice plays it with no note sent, a key pressed while the voice
    /// performs takes over and rests the key the voice holds, and the key let go gives the phrase
    /// back to the voice. RIGHT chirps on an "s" and closes again after it, CENTER stays closed,
    /// and none of Chirp's mouth, jaw, level, bend or scream rules is there. An "s" is loud enough
    /// to count as the voice, so LEFT talks through it too. Seen failing three times: with the
    /// switch never resting under a key ("under a held key the voice starts no note"), with the
    /// tick of rest after the last key left out (the voice's key came back on tick 351, not 352),
    /// and with the factory's chirp note moved off RIGHT ("an s chirps on RIGHT: volume 76, notes
    /// [(1, 88), (0, 84)]").
    #[test]
    fn chirp_voice_keeps_the_keys_and_the_s_and_none_of_chirps_mouth() {
        let (mut r, mut live) = chirp_voice_run();
        let mut tick = 0;
        let volume = |live: &HardwarePatch, cc: u8| live.get(CcTarget::Mixer, cc);
        // The keys alone.
        let mut seen = std::collections::BTreeSet::new();
        let mut notes = Vec::new();
        for _ in 0..300 {
            notes.extend(hear(&mut r, &mut live, &mut tick, &PolicyInputs { keys: vec![72], ..hush() }, 1).notes);
            seen.insert(volume(&live, mixer::CH1_VOLUME));
        }
        assert!(notes.is_empty() && seen.len() > 10, "a held key performs with no note sent: {notes:?}, {} volumes", seen.len());
        assert_eq!((r.character.phrases, r.character.switched), (1, 0));
        // The voice joins, the key is let go, and the voice has the phrase.
        assert!(hear(&mut r, &mut live, &mut tick, &PolicyInputs { keys: vec![72], ..talking(-10.0, 50.0) }, 50).notes.is_empty(), "under a held key the voice starts no note");
        let given = hear(&mut r, &mut live, &mut tick, &talking(-10.0, 50.0), 50).notes;
        assert_eq!(given, vec![(352, home(KEYBOARD_VELOCITY))], "the key let go on tick 351: the voice's key starts the tick after");
        assert_eq!((r.character.phrases, r.character.switched), (1, 0), "in the phrase the key started");
        let taken = hear(&mut r, &mut live, &mut tick, &PolicyInputs { keys: vec![60], ..talking(-10.0, 50.0) }, 50).notes;
        assert_eq!(taken, vec![(401, home(0))], "a key pressed while the voice performs: the voice's key rests");
        assert_eq!(r.character.phrases, 2, "and the press starts a phrase");
        // An s.
        hear(&mut r, &mut live, &mut tick, &hush(), 100);
        assert_eq!([volume(&live, mixer::CH1_VOLUME), volume(&live, mixer::CH2_VOLUME), volume(&live, mixer::CH3_VOLUME)], [0, 0, 0], "silence");
        hear(&mut r, &mut live, &mut tick, &ess(), 30);
        assert!(volume(&live, mixer::CH3_VOLUME) > 0 && r.sounding().contains(&(2, 88)), "an s chirps on RIGHT: volume {}, notes {:?}", volume(&live, mixer::CH3_VOLUME), r.sounding());
        assert_eq!(volume(&live, mixer::CH2_VOLUME), 0, "CENTER rests");
        hear(&mut r, &mut live, &mut tick, &hush(), 100);
        assert!(volume(&live, mixer::CH3_VOLUME) == 0 && r.sounding().is_empty(), "RIGHT closes after the s");
        // What it is made of.
        let spec = chirp_voice(STAGE_SENSITIVITY_DB);
        let on = |r: &PolicyRule| (r.id.clone(), r.target.field.clone(), r.target.panels.clone().unwrap_or_default());
        assert_eq!(spec.rules.iter().map(on).collect::<Vec<_>>(), [("chirp_level".to_string(), "ch_volume".to_string(), vec![3])], "RIGHT's chirp, and no rule on LEFT or CENTER");
        assert_eq!(spec.switches.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["chirp", "voice"]);
        assert!(spec.mirror_keys.is_none() && spec.held_notes.is_none());
        assert!(spec.sung_notes.as_ref().is_some_and(|n| n.voices.is_empty()), "the sung notes are listened to and not played");
    }

    /// `chirp_voice` lifts the register with the voice's pitch against its own middle: once the
    /// voice has sounded a range, here an octave, a note at its top lifts the character an octave,
    /// one at its bottom lowers it one, and one three quarters up lifts it 6 semitones. The first
    /// note heard is the middle, since one note is no range yet. Seen failing with the factory's
    /// lift input taken out: every lift stayed 0.0, against 12.0 and -12.0.
    #[test]
    fn chirp_voice_talks_higher_when_the_voice_is_higher() {
        let (mut r, mut live) = chirp_voice_run();
        let mut tick = 0;
        let mut lifts = Vec::new();
        for pitch in [45.0, 57.0, 45.0, 57.0, 51.0] {
            hear(&mut r, &mut live, &mut tick, &talking(-10.0, pitch), 150);
            lifts.push((r.character.lift, r.sung.register()));
        }
        let want = [(0.0, Some(0.5)), (12.0, Some(1.0)), (-12.0, Some(0.0)), (12.0, Some(1.0)), (0.0, Some(0.5))];
        assert_eq!(lifts, want, "one note is the middle; then the top lifts an octave, the bottom lowers one, and the middle is no lift");
        hear(&mut r, &mut live, &mut tick, &talking(-10.0, 54.0), 150);
        assert_eq!((r.character.lift, r.report()["character"]["lift_semitones"].clone()), (6.0, json!(6.0)), "three quarters up the range, and the report says so");
        assert_eq!(r.character.phrases, 1);
    }

    /// `chirp_voice` is a factory policy and no Stage mode: `factory` and `factory_at` give it,
    /// cast with the character the settings name, and `stage_mode` does not, so the window's
    /// switch and a scene cannot name it. `factory_at` gives every other factory as `stage_mode`
    /// does, and `factory_casts` names the two factories that perform a character. `factory`
    /// builds it at the window's start sensitivity, so run_policy runs the policy replay_voice
    /// runs at its default. Seen failing four times: with `factory_at` sent straight to
    /// `stage_mode` ("chirp_voice is a factory", none given), with it cast as chirp whatever the
    /// settings name (Some("chirp") against Some("whale")), with `factory_casts` true for chirp
    /// alone (["chirp"] against ["chirp", "chirp_voice"]), and with `factory` building it at
    /// sensitivity 0 (a `voice_gate_dbfs` of -48 against -54).
    #[test]
    fn chirp_voice_is_a_factory_policy_and_not_a_stage_mode() {
        assert!(FACTORY.contains(&"chirp_voice"));
        assert!(stage_mode("chirp_voice", STAGE_SENSITIVITY_DB, Singing::default()).is_none(), "the Stage switch has no such mode");
        let named = Singing { character: "whale".into(), ..Singing::default() };
        let at = factory_at("chirp_voice", STAGE_SENSITIVITY_DB, named.clone()).expect("chirp_voice is a factory");
        assert_eq!(at.name, "chirp_voice");
        assert_eq!(at.character.as_ref().map(|c| c.name.as_str()), Some("whale"), "it performs the character the settings name");
        assert_eq!(factory("chirp_voice", named.clone()).and_then(|p| p.character).map(|c| c.name), Some("whale".into()));
        assert_eq!(factory("chirp_voice", named.clone()), Some(at.clone()), "run_policy's factory is the policy replay_voice runs at its default sensitivity");
        assert_eq!(factory_at("chirp_voice", STAGE_SENSITIVITY_DB, Singing::default()).and_then(|p| p.character).map(|c| c.name), Some("chirp".into()));
        for name in FACTORY.into_iter().filter(|n| *n != "chirp_voice") {
            let (a, b) = (factory_at(name, STAGE_SENSITIVITY_DB, named.clone()), stage_mode(name, STAGE_SENSITIVITY_DB, named.clone()));
            assert!(a.is_some() && a == b, "{name}");
        }
        assert!(factory_at("whale", STAGE_SENSITIVITY_DB, Singing::default()).is_none());
        assert_eq!(FACTORY.into_iter().filter(|n| factory_casts(n)).collect::<Vec<_>>(), ["chirp", "chirp_voice"], "the factories that perform a character");
        assert!(!factory_casts("whale"));
        let said = chirp_voice(0.0).description.unwrap_or_default();
        assert!(said.starts_with("Talk and the character answers in its own language"), "{said}");
    }

    /// Weird keeps every knob of every panel moving, wilder with a loud voice than a quiet one, plays
    /// held keys with no voice, is silent with neither, and never sends more than a tick can carry.
    #[test]
    fn weird_moves_everything_and_plays_from_keys_or_voice() {
        let policy = Policy::new(weird_mode(STAGE_SENSITIVITY_DB)).unwrap();
        assert!(policy.most_ccs_per_tick() <= 35, "{} CCs a tick", policy.most_ccs_per_tick());
        assert!(!policy.plays_notes(), "Weird runs on a single-channel synth");
        let volumes = |live: &HardwarePatch| mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc));
        // Travel of each knob of each panel over two seconds of one input.
        // The voice is judged against the loudest heard, so `before` is heard first.
        let play_after = |before: &PolicyInputs, inputs: &PolicyInputs| {
            let (mut r, mut live, mut tick) = (Runner::new(policy.clone()), HardwarePatch::default(), 0);
            speak(&mut r, &mut live, &mut tick, before, 100);
            speak(&mut r, &mut live, &mut tick, inputs, 100);
            let mut seen: std::collections::BTreeMap<(String, u8), (u8, u8)> = Default::default();
            let sent = speak(&mut r, &mut live, &mut tick, inputs, 200);
            for w in sent.iter().filter(|w| matches!(w.target, CcTarget::Panel(_))) {
                let e = seen.entry((format!("{:?}", w.target), w.cc)).or_insert((127, 0));
                *e = (e.0.min(w.value), e.1.max(w.value));
            }
            (seen, sent.len(), volumes(&live), r.sounding().to_vec())
        };
        let play = |inputs: &PolicyInputs| play_after(inputs, inputs);
        let voice = |level: f32| spoken(48.0, 800.0, 2300.0, level);
        let (loud, sends, at, notes) = play(&voice(-1.0));
        assert_eq!(loud.len(), 27, "nine knobs on three panels: {loud:?}");
        assert!(sends > 2000, "{sends} moves in two seconds");
        assert!(at.iter().all(|&v| v > 60), "{at:?}");
        assert_eq!(notes, [(0, 60), (1, 60), (2, 72)]);
        let travel = |s: &std::collections::BTreeMap<(String, u8), (u8, u8)>| s.values().map(|(a, b)| u32::from(b.saturating_sub(*a))).sum::<u32>();
        let (quiet, ..) = play_after(&voice(-1.0), &voice(-45.0));
        assert!(travel(&loud) * 2 > travel(&quiet) * 3, "louder swings wider: {} and {}", travel(&loud), travel(&quiet));
        let (keyed, _, at, notes) = play(&PolicyInputs { keys: vec![60, 67], ..Default::default() });
        assert!(at.iter().all(|&v| v == unit_to_cc(WEIRD_KEYS_VOLUME)), "the keys alone sound: {at:?}");
        assert_eq!(notes, [(1, 60), (1, 67), (2, 60), (2, 67)], "on every panel, LEFT from the keyboard itself");
        assert_eq!(keyed.len(), 27, "and everything moves: {keyed:?}");
        let silence = PolicyInputs { level_dbfs: Some(-90.0), ..Default::default() };
        let (_, _, at, notes) = play_after(&voice(-1.0), &silence);
        assert_eq!((at, notes), ([0, 0, 0], vec![]), "nobody there");
        // A key going down plucks the filter and throws the pitch. Two runs hold key 60; one adds a
        // lower key after 2 s, so the highest key, which sets the speeds, is the same in both.
        // Seen failing with the two strikes taken off the rules: the runs never differed.
        let after_press = |second: Option<u8>| {
            let (mut r, mut live, mut tick) = (Runner::new(policy.clone()), HardwarePatch::default(), 0);
            let keys = |k: &[u8]| PolicyInputs { keys: k.to_vec(), ..Default::default() };
            speak(&mut r, &mut live, &mut tick, &keys(&[60]), 200);
            let both: Vec<u8> = [Some(60), second].into_iter().flatten().collect();
            let knobs = |live: &HardwarePatch| [panel::DLPF_CUTOFF, panel::SG_COARSE].map(|cc| live.get(CcTarget::Panel(0), cc));
            (0..80).map(|_| {
                speak(&mut r, &mut live, &mut tick, &keys(&both), 1);
                knobs(&live)
            }).collect::<Vec<_>>()
        };
        let (held, pressed) = (after_press(None), after_press(Some(55)));
        assert!(pressed[0][0] > held[0][0], "the press opens the filter: {} over {}", pressed[0][0], held[0][0]);
        assert!((0..20).any(|i| pressed[i][1] != held[i][1]), "and throws the pitch");
        assert_eq!(pressed[60..], held[60..], "and both are over inside 600 ms");
    }

    /// Match with no key held: a voice 30 cents over C3 plays C4 (8' sounds an octave under) on all
    /// three panels, with FINE carrying the 30 cents. A key pressed takes over in the same tick and
    /// FINE goes back to the middle; a key on the voice's own note keeps LEFT's note going, since a
    /// note-off would stop the key. The voice plays again 500 ms after the key is let go, not
    /// before. On a single-channel synth the voice plays one note. Seen failing with
    /// `keys_come_first` returning false (the voice's notes under the keys), with its wait at 0
    /// (the voice back at once), with the shared note let go, with the bend left on the voice under
    /// the keys, and with `on_single_channel` leaving three voices.
    #[test]
    fn match_plays_the_note_sung_and_the_keys_come_first() {
        let voice = |keys: Vec<u8>| PolicyInputs {
            keys,
            pitch_midi: Some(48.3),
            level_dbfs: Some(-24.0),
            unvoiced: Some(0.0),
            consonant_dbfs: Some(-100.0),
            hf_share: Some(0.05),
            ..Default::default()
        };
        let policy = Policy::new(match_mode(STAGE_SENSITIVITY_DB)).unwrap();
        assert!(!policy.plays_notes(), "Match runs on a single-channel synth");
        let mut live = HardwarePatch::default();
        let mut r = Runner::new(policy.clone());
        let mut tick = 0;
        let mut play = |keys: Vec<u8>, ticks: usize| {
            for _ in 0..ticks {
                tick += 1;
                for w in r.tick(f64::from(tick) / TICK_HZ, &voice(keys.clone()), &live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
            let mut notes = r.sounding().to_vec();
            notes.sort_unstable();
            (notes, [0, 1, 2].map(|p| live.get(CcTarget::Panel(p), panel::SG_FINE)), r.take_notes())
        };
        let sung = vec![(0, 60), (1, 60), (2, 60)];
        let middle = unit_to_cc(0.5);
        let (notes, fine, _) = play(vec![], 30);
        assert_eq!(notes, sung, "the note sung, in unison");
        assert!(fine.iter().all(|&f| (middle + 15..=middle + 23).contains(&f)), "30 cents up: {fine:?}");
        let (notes, fine, _) = play(vec![67], 1);
        assert_eq!(notes, vec![(1, 67), (2, 67)], "the key takes over; LEFT plays it from the keyboard");
        assert!(fine.iter().all(|&f| f.abs_diff(middle) <= 1), "the key keeps its own pitch: {fine:?}");
        assert_eq!(play(vec![], 40).0, vec![], "a hand between chords");
        assert_eq!(play(vec![], 15).0, sung, "and the voice again");
        let (notes, _, events) = play(vec![60], 5);
        assert_eq!(notes, sung);
        assert_eq!(events, vec![], "a key on the voice's note cuts nothing");
        assert_eq!(play(vec![], 5).0, vec![], "and lets go with the key");

        let mut one = Runner::new(policy.on_single_channel());
        for k in 1..=30 {
            one.tick(f64::from(k) / TICK_HZ, &voice(vec![]), &live);
        }
        assert_eq!(one.sounding(), [(0, 60)], "one channel plays every panel");
    }

    /// voice_match is refused on a field it has no knob for, with the wrong map, in a switch or a
    /// duck, and on the volumes without sung_notes.
    #[test]
    fn voice_match_is_refused_where_it_has_no_knob() {
        let bad = |rule: serde_json::Value| Policy::new(spec_of(vec![rule])).unwrap_err();
        let follow = json!({"kind": "follow"});
        let linear = json!({"kind": "linear", "from": [-24, 0], "to": [0, 1]});
        let to = |field: &str| json!({"field": field, "panels": [1]});
        let why = "voice_match sets reso_1 to reso_3 and cutoff";
        assert!(bad(json!({"id": "r", "input": "voice_match", "map": follow, "target": to("mg1_freq")})).contains(why));
        assert!(bad(json!({"id": "r", "input": "voice_match", "map": linear, "target": to("reso_1")})).contains(why));
        assert!(bad(json!({"id": "r", "input": "voice_match", "map": {"kind": "follow", "scale": 2.0}, "target": to("reso_1")})).contains(why));
        assert!(bad(json!({"id": "r", "input": "voice_match", "map": linear, "target": to("ch_volume")})).contains("needs sung_notes"));
        let e = bad(json!({"id": "r", "input": "voice_level_dbfs", "map": linear, "target": to("ch_volume"), "duck": {"input": "voice_match", "from": [0, 1]}}));
        assert!(e.contains("duck.input voice_match"), "{e}");
        let mut spec = spec_of(vec![json!({"id": "r", "input": "voice_match", "map": follow, "target": to("reso_1")})]);
        assert!(Policy::new(spec.clone()).is_ok());
        spec.switches = vec![serde_json::from_value(json!({"id": "s", "input": "voice_match", "on_at": 1, "off_at": 0, "patch": {"panel_1": {"sg_mod_on": true}}})).unwrap()];
        assert!(Policy::new(spec).unwrap_err().contains("a switch cannot read voice_match"));
    }

    /// Voice mode on a laptop's own microphone, at the window's sensitivity, from the levels of the
    /// live take of 2026-12-17, against the loud level a run starts from: the median vowel (-55.3
    /// dBFS in CENTER's band) opens CENTER, a pause (-65.0) leaves it shut, and the hiss tops out
    /// well under the vowels' ceiling. Seen failing on the first maps (CENTER from -45, the hiss up
    /// to 0.5).
    #[test]
    fn voice_mode_opens_center_on_a_quiet_mic_and_keeps_the_hiss_under_the_vowels() {
        let spec = voice_mode(STAGE_SENSITIVITY_DB);
        let map = |id: &str| match &spec.rules.iter().find(|r| r.id == id).unwrap().map {
            PolicyMap::Linear { from, to, .. } => (*from, *to),
            m => panic!("{m:?}"),
        };
        let at = |id: &str, x: f32| {
            let ([a, b], [lo, hi]) = map(id);
            lo + (hi - lo) * ((x - a) / (b - a)).clamp(0.0, 1.0)
        };
        let on_level = f64::from(spec.sung_notes.as_ref().unwrap().on_level_dbfs);
        let mut sung = SungState::default();
        let first = sung.own_loud_level(on_level) as f32;
        assert!(at("p2_level", -55.3 - first) > 0.25, "median vowel: {}", at("p2_level", -55.3 - first));
        assert_eq!(at("p2_level", -65.0 - first), 0.0, "a pause");
        // 3 s of notes as quiet as that: the loud level comes down to the voice, no further than its
        // floor.
        for _ in 0..OWN_FLOOR_READINGS[1] as usize {
            sung.heard(-50.0);
        }
        assert_eq!(f64::from(first) - sung.own_loud_level(on_level), OWN_FLOOR_DROP_DB);
        assert!(map("p3_consonant").1[1] < map("p1_level").1[1] / 2.0, "the hiss ceiling");
    }

    /// What the live readers gave on the SM7dB takes of 2026-12-11, near the edge of each class:
    /// a sung "ah" (v2's voiced frames: consonant level -74 at its 95th percentile, low band -30,
    /// middle band -37) and an "s" (v2's "s" frames: consonant -37 at its median, low band -58
    /// and middle band -49 at their 95th).
    fn ah_inputs(keys: &[u8]) -> PolicyInputs {
        PolicyInputs {
            f1_hz: Some(730.0),
            f2_hz: Some(1090.0),
            level_dbfs: Some(-26.0),
            pitch_midi: Some(48.0),
            keys: keys.to_vec(),
            band_dbfs: vec![-30.0, -37.0],
            unvoiced: Some(0.0),
            hf_centroid_hz: Some(3700.0),
            consonant_dbfs: Some(-74.0),
            ..Default::default()
        }
    }

    fn s_inputs(keys: &[u8]) -> PolicyInputs {
        PolicyInputs {
            level_dbfs: Some(-34.0),
            keys: keys.to_vec(),
            band_dbfs: vec![-58.0, -49.0],
            unvoiced: Some(1.0),
            hf_centroid_hz: Some(7300.0),
            consonant_dbfs: Some(-37.0),
            ..Default::default()
        }
    }

    /// Voice mode on "ah", "s", "ah": on the vowel RIGHT's volume stays at 0 while LEFT and CENTER
    /// open; on the "s" RIGHT reaches its ceiling at the second tick and LEFT and CENTER fall to 0
    /// by their own bands; back on the vowel RIGHT is at 0 by the second tick. The cluster sounds
    /// from 20 ms to the end with no note-off, and a key held mirrors to CENTER (channel 2) only.
    /// Seen failing on the switched design of bc50397: RIGHT followed a 2.5 to 8 kHz band onto
    /// 0.79 on the vowel, and on the "s" it waited for the switch's 20 ms smoothing.
    #[test]
    fn on_a_vowel_right_is_silent_and_on_an_s_it_opens_within_two_ticks() {
        let mut r = Runner::new(Policy::new(voice_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let mut vol = [None::<u8>; 3];
        let mut notes = Vec::new();
        let mut step = |r: &mut Runner, k: usize, i: &PolicyInputs, live: &mut HardwarePatch| {
            for w in r.tick(k as f64 * DT, i, live) {
                live.set(w.target, w.cc, w.value);
                if let Some(p) = mixer::CH_VOLUME.iter().position(|&c| w.target == CcTarget::Mixer && c == w.cc) {
                    vol[p] = Some(w.value);
                }
            }
            notes.extend(r.take_notes().into_iter().map(|n| (k, n)));
            vol
        };
        let ceiling = unit_to_cc(HISS_VOLUME_MAX);
        for k in 0..30 {
            let v = step(&mut r, k, &ah_inputs(&[60]), &mut live);
            assert_eq!(v[2], Some(0), "tick {k}: RIGHT on the vowel");
            assert!(v[0].unwrap() > 0 && v[1].unwrap() > 0, "tick {k}: {v:?}");
        }
        let rise: Vec<[Option<u8>; 3]> = (30..45).map(|k| step(&mut r, k, &s_inputs(&[60]), &mut live)).collect();
        assert_eq!(rise[1][2], Some(ceiling), "RIGHT at its ceiling by the second tick of the s: {rise:?}");
        assert_eq!((rise[14][0], rise[14][1]), (Some(0), Some(0)), "LEFT and CENTER fall on the s");
        let fall: Vec<[Option<u8>; 3]> = (45..60).map(|k| step(&mut r, k, &ah_inputs(&[60]), &mut live)).collect();
        assert_eq!(fall[1][2], Some(0), "RIGHT back at 0 by the second tick of the vowel: {fall:?}");
        let cluster: Vec<(usize, NoteEvent)> = notes.iter().copied().filter(|(_, n)| n.panel == 2).collect();
        assert_eq!(cluster.iter().map(|(_, n)| n.note).collect::<Vec<_>>(), HISS_KEYS.collect::<Vec<_>>(), "{cluster:?}");
        assert!(cluster.iter().all(|&(k, n)| k == 2 && n.velocity > 0), "on at 20 ms, never off: {cluster:?}");
        let mirrored: Vec<NoteEvent> = notes.iter().map(|&(_, n)| n).filter(|n| n.note == 60).collect();
        assert_eq!(mirrored, vec![NoteEvent { panel: 1, note: 60, velocity: KEYBOARD_VELOCITY }], "channel 2 only");
        let switches = r.report()["switches"].clone();
        let ids: Vec<&str> = switches.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["head", "fry"], "only the register switches");
        assert!(switches.as_array().unwrap().iter().all(|s| s["changes"] == 0), "neither moved on the s: {switches}");
    }

    /// Sing mode as built: the root, fifth and tenth on LEFT, CENTER and RIGHT, an octave up so the
    /// 8' footage sounds the sung pitch; each panel detuned to the pure interval against equal
    /// temperament; the sensitivity moves the note gate, the voice gate, the consonant levels and
    /// the band level behind LEFT's PEAK down together; each panel's bend rests on the FINE its
    /// setup sets. Seen failing with RIGHT's detune at +13.7 cents. Soft singing sounds LEFT
    /// alone; loud opens all three. The cutoff follows the singer's own brightening, not the level
    /// (`the_cutoff_follows_the_singers_own_brightening`).
    #[test]
    fn note_trace_distinguishes_wait_from_spread_at_the_real_confirmation_boundary() {
        let mut spec = sing_mode(STAGE_SENSITIVITY_DB);
        spec.sung_notes.as_mut().unwrap().onset_ms = Some(20.);
        spec.sung_notes.as_mut().unwrap().release_ms = Some(185.);
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let live = HardwarePatch::default();
        let pitch = |m| PolicyInputs { pitch_midi: Some(m), level_dbfs: Some(-16.), hf_share: Some(0.), ..Default::default() };
        r.tick(0., &pitch(60.), &live);
        let first = r.pending_sung_onset().unwrap();
        assert!(!first.wait_met && first.spread_semitones == 0.);
        r.tick(0.010, &pitch(72.), &live);
        r.tick(0.0195, &pitch(72.), &live);
        let pending = r.pending_sung_onset().unwrap();
        assert!(pending.wait_met && pending.age_s < pending.required_s);
        assert_eq!(pending.spread_semitones, 12.);
        assert!(r.sung_key().is_none());
        r.tick(0.030, &pitch(72.), &live);
        assert!(r.pending_sung_onset().is_none());
        assert_eq!(r.sung_key(), Some(72));
        assert!(r.sung_release_gap(0.030).is_none());
        let quiet = PolicyInputs::default();
        r.tick(0.210, &quiet, &live);
        assert!(r.sung_release_gap(0.210).is_some() && r.sung_key().is_some());
        r.tick(0.215, &quiet, &live);
        assert!(r.sung_key().is_none());
        let (age, release) = r.sung_release_gap(0.215).expect("missing release evidence at note off");
        assert!((age - 0.185).abs() < 1e-6 && (release - 0.185).abs() < 1e-6);
        r.tick(0.225, &quiet, &live);
        assert!(r.sung_release_gap(0.225).is_none());
    }

    #[test]
    fn sing_mode_plays_a_pure_triad_and_opens_with_the_voice_level() {
        let spec = sing_mode(0.0);
        let p = Policy::new(spec.clone()).unwrap();
        assert!(p.plays_notes() && p.needs_voice());
        let pure = |ratio: f64, et: f64| (1200.0 * ratio.log2() - et) as f32;
        let d = p.panel_detune_cents().unwrap();
        assert!((d[0]).abs() < 1e-3 && (d[1] - pure(3.0 / 2.0, 700.0)).abs() < 1e-3 && (d[2] - pure(5.0 / 2.0, 1600.0)).abs() < 1e-3, "{d:?}");
        let plan = p.plan();
        assert_eq!(
            plan["sung_notes"]["voices"],
            json!([{"panel": 1, "semitones": 0}, {"panel": 2, "semitones": 7}, {"panel": 3, "semitones": 16}])
        );
        assert_eq!(plan["sung_notes"]["transpose_semitones"], json!(12));
        let setup = spec.setup.as_ref().unwrap();
        for (k, panel) in [&setup.panel_1, &setup.panel_2, &setup.panel_3].into_iter().enumerate() {
            let panel = panel.as_ref().unwrap();
            assert_eq!(panel.scale, Some(crate::codec::OctaveFootage::Ft8));
            let bend = spec.rules.iter().find(|r| r.id == format!("bend_{}", k + 1)).unwrap();
            let PolicyMap::Linear { from, to, .. } = bend.map else { panic!("linear") };
            // LEFT carries an ornament, the other two hold the chord's note through it.
            let off = if k == 0 { PolicyInput::VoicePitchOffCents } else { PolicyInput::VoiceChordOffCents };
            assert_eq!((bend.input, from[0] + from[1]), (off, 0.0));
            assert_eq!(panel.fine_cents, Some((to[0] + to[1]) / 2.0), "in tune, panel {} rests where the setup put it", k + 1);
            assert_eq!(to[1] - to[0], from[1] - from[0], "a cent sung is a cent bent");
        }
        // The chord's own vibrato: LEFT's and CENTER's MG1 into pitch, at no depth until a rule
        // moves it; RIGHT's MG1 stays the hiss's noise, off until the switch.
        use crate::codec::Mg1Waveform;
        for (panel, on, waveform, depth) in
            [(&setup.panel_1, true, Mg1Waveform::Triangle, 0.0), (&setup.panel_2, true, Mg1Waveform::Triangle, 0.0), (&setup.panel_3, false, Mg1Waveform::PinkNoise, 0.25)]
        {
            let panel = panel.as_ref().unwrap();
            assert_eq!((panel.sg_mod_on, panel.mg1_waveform, panel.sg_mod_mg1, panel.sg_mod_ext), (Some(on), Some(waveform), Some(depth), Some(0.0)));
        }
        let outputs: Vec<String> = plan["rules"].as_array().unwrap().iter().flat_map(|r| r["outputs"].as_array().unwrap().iter().map(|o| o.as_str().unwrap().to_string())).collect();
        let depth: Vec<&String> = outputs.iter().filter(|o| o.ends_with("sg_mod_mg1")).collect();
        assert_eq!(depth, ["P1 sg_mod_mg1", "P2 sg_mod_mg1"], "only the vibrato rule writes the depth, RIGHT's stays the hiss's");
        assert!(p.most_ccs_per_tick() <= 35, "one tick of sing fits one flush: {}", p.most_ccs_per_tick());
        let more = sing_mode(6.0);
        assert_eq!(more.voice_gate_dbfs, spec.voice_gate_dbfs.map(|g| g - 6.0));
        assert_eq!(more.sung_notes.as_ref().unwrap().on_level_dbfs, SING_ON_LEVEL_DBFS - 6.0);
        let leveled = |r: &PolicyRule| matches!(r.input, PolicyInput::VoiceLevelDbfs | PolicyInput::VoiceBandDbfs | PolicyInput::VoiceConsonantDbfs);
        for (a, b) in spec.rules.iter().zip(&more.rules).filter(|(a, _)| leveled(a)) {
            assert_eq!(b.duck.as_ref().map(|d| d.from), a.duck.as_ref().map(|d| d.from.map(|x| x - 6.0)));
            let (PolicyMap::Linear { from: a, .. }, PolicyMap::Linear { from: b, .. }) = (&a.map, &b.map) else { panic!("linear") };
            assert_eq!(*b, a.map(|x| x - 6.0));
        }
        let (a, b) = (&spec.switches[0], &more.switches[0]);
        assert_eq!((b.on_at, b.off_at), (a.on_at - 6.0, a.off_at - 6.0));
        let settled = |level: f32| {
            let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
            let mut live = HardwarePatch::default();
            for k in 1..100u32 {
                let t = f64::from(k) / TICK_HZ;
                for w in r.tick(t, &sung(t, Some(48.0), level, 0.1), &live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
            mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc))
        };
        let (soft, loud) = (settled(-41.9), settled(-22.0));
        assert!(soft[0] > 20 && soft[1] <= 2 && soft[2] <= 2, "soft is one line: {soft:?}");
        assert!(loud.iter().all(|&v| v > 80), "loud is the open chord: {loud:?} against {soft:?}");
    }

    /// A loud singer's swell crosses the whole volume range, not only its foot. Three messa di
    /// voce on C3, each rising for 3 s from -42 dBFS to a 0.7 s hold at -12 and falling as long:
    /// by the third, the voice's middle (-27 dBFS) sits under two thirds of LEFT's and CENTER's
    /// tops, the loudest reaches both tops, and neither stands at its top for a fifth of the
    /// swell. Here LEFT reads 39 at the middle and stands at its top 13% of the swell, CENTER 20
    /// and 14%. Seen failing with Sing's volumes on the fixed maps (`voice_level_held_dbfs` from
    /// -48 to -32 dBFS for LEFT, `voice_level_line_dbfs` from -42 to -24 for CENTER): LEFT at its
    /// top for 72% of the swell and 98 at the middle, CENTER 49% and 77.
    #[test]
    fn a_loud_singers_swell_spans_the_volumes_under_their_top() {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let up = 300u32;
        let level = |k: u32| {
            let k = k % (2 * up);
            (-42.0 + 34.0 * (if k < up { k } else { 2 * up - k }) as f32 / up as f32).min(-12.0)
        };
        let mut last = Vec::new();
        for k in 0..3 * 2 * up {
            let t = f64::from(k + 1) / TICK_HZ;
            for w in r.tick(t, &sung(t, Some(48.0), level(k), 0.1), &live) {
                live.set(w.target, w.cc, w.value);
            }
            if k >= 2 * 2 * up {
                let v = mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc));
                last.push((level(k), v[0], v[1]));
            }
        }
        let top = |i: usize| if i == 0 { 100 } else { unit_to_cc(0.68) };
        for (i, name) in [(0usize, "LEFT"), (1, "CENTER")] {
            let read = |s: &(f32, u8, u8)| if i == 0 { s.1 } else { s.2 };
            // Both rules hold back moves of 2 steps or less, so a slow rise can stop 2 short.
            let at_top = last.iter().filter(|s| read(s) + 2 >= top(i)).count() as f64 / last.len() as f64;
            let middle = last.iter().filter(|s| (s.0 - -27.0).abs() < 0.3).map(read).max().unwrap();
            let loudest = last.iter().map(read).max().unwrap();
            assert!(at_top < 0.2, "{name} at its top for {at_top:.2} of the swell");
            assert!(middle < top(i) * 2 / 3, "{name} at the swell's middle: {middle} of {}", top(i));
            assert!(loudest + 2 >= top(i), "{name} reaches its top at the loudest: {loudest} of {}", top(i));
        }
        assert_eq!(r.report()["sung"]["loud_level_dbfs"], -12.0, "the report gives the loud level learned");
    }

    /// The sensitivity moves Sing's volumes dB for dB and leaves their tops in reach: a swell sung
    /// 6 dB softer at 6 dB more plays the same volumes tick for tick, and at each sensitivity its
    /// loudest opens LEFT and CENTER whole. Seen failing with the two maps moved by the sensitivity
    /// as Talkbox's are: at -12 dB LEFT stopped at 25 of 100 and CENTER never opened.
    #[test]
    fn the_sensitivity_moves_sings_volumes_and_keeps_their_tops() {
        let volumes = |s: f32| {
            let mut r = Runner::new(Policy::new(sing_mode(s)).unwrap());
            let mut live = HardwarePatch::default();
            (1..=600u32)
                .map(|k| {
                    let t = f64::from(k) / TICK_HZ;
                    let level = -40.0 + 26.0 * k.min(400) as f32 / 400.0 - s;
                    for w in r.tick(t, &sung(t, Some(48.0), level, 0.1), &live) {
                        live.set(w.target, w.cc, w.value);
                    }
                    [mixer::CH1_VOLUME, mixer::CH2_VOLUME].map(|cc| live.get(CcTarget::Mixer, cc))
                })
                .collect::<Vec<_>>()
        };
        let at_0 = volumes(0.0);
        // A rule holds back a move of its hysteresis or less, 2 steps, so a rise can stop 2 short.
        let whole = |v: [u8; 2]| v[0] + 2 >= 100 && v[1] + 2 >= unit_to_cc(0.68);
        for s in [-12.0, 0.0, 6.0, 12.0] {
            let v = volumes(s);
            assert!(whole(v[599]), "at {s} dB the loudest stops at {:?}", v[599]);
            assert_eq!(v, at_0, "at {s} dB");
        }
    }

    /// The range is the singer's own, learned as the run goes. A bass who has sung a scale from 41
    /// to 59 (VocalSet's m8 sang 41 to 60) and a soprano from 60 to 78 (the sopranos 60 to 75 or
    /// 78) each get the low end of LEFT's and CENTER's RESONANCE INT on their own bottom note and
    /// the high end on their top note; RIGHT's is not moved. The first note of a run sits in the
    /// middle. A pitch read an octave down for 50 ms inside the top note leaves it where it was.
    /// Seen failing with the register rule out (28 outputs, and RESONANCE INT at CC 0 on every
    /// panel), with the rule on `voice_pitch_midi` (the octave misread pulled the top from 121 to
    /// 115), and with the fixed A2 to G sharp 4 map on `voice_sung_note` (the bass's top note
    /// reached CC 108 of 121), with the new input's refusal renamed, and with the range cleared
    /// on a swap (the bass's top note read CC 105 after it, a fresh range's middle).
    #[test]
    fn sing_opens_the_vowel_high_in_the_range_and_closes_it_low() {
        for name in ["voice_sung_note", "voice_sung_register"] {
            let mut alone = sing_mode(0.0);
            alone.sung_notes = None;
            alone.rules = vec![rule(json!({"id": "r", "input": name, "map": {"kind": "linear", "from": [0, 1], "to": [0, 1]},
                "target": {"field": "reso_intensity", "panels": [1]}}))];
            let e = Policy::new(alone).unwrap_err();
            assert!(e.contains(&format!("{name} needs sung_notes")), "{e}");
        }
        let p = Policy::new(sing_mode(0.0)).unwrap();
        assert_eq!(p.outputs(), MAX_OUTPUTS, "Sing uses every output");
        assert!(p.most_ccs_per_tick() <= 35, "one tick fits one flush of the worker: {}", p.most_ccs_per_tick());
        // Each note sung for 300 ms with 300 ms of silence after it, so each starts a note of its
        // own; then a note held, read after 1.5 s.
        let run = |notes: &[f32], held: &[(f32, u32)]| {
            let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
            let mut live = HardwarePatch::default();
            let mut k = 0u32;
            let mut step = |r: &mut Runner, pitch: Option<f32>, ticks: u32| {
                for _ in 0..ticks {
                    k += 1;
                    let t = f64::from(k) / TICK_HZ;
                    let level = if pitch.is_some() { -24.0 } else { -90.0 };
                    for w in r.tick(t, &sung(t, pitch, level, 0.1), &live) {
                        live.set(w.target, w.cc, w.value);
                    }
                }
            };
            for &n in notes {
                step(&mut r, Some(n), 30);
                step(&mut r, None, 30);
            }
            for &(n, ticks) in held {
                step(&mut r, Some(n), ticks);
            }
            [0u8, 1, 2].map(|q| live.get(CcTarget::Panel(q), panel::RESO_INT))
        };
        let [lo, hi] = SING_REGISTER_RESO.map(unit_to_cc);
        let bass: Vec<f32> = (41..=59).step_by(2).map(|n| n as f32).collect();
        let soprano: Vec<f32> = (60..=78).step_by(2).map(|n| n as f32).collect();
        for (voice, scale) in [("bass", &bass), ("soprano", &soprano)] {
            let (bottom, top) = (scale[0], scale[scale.len() - 1]);
            let low = run(scale, &[(bottom, 150)]);
            let high = run(scale, &[(top, 150)]);
            assert_eq!(([low[0], low[1]], [high[0], high[1]]), ([lo, lo], [hi, hi]), "{voice}: low {low:?}, high {high:?}");
            assert_eq!(low[2], high[2], "{voice}: RIGHT keeps its own");
            let misread = run(scale, &[(top, 150), (top - 12.0, 5), (top, 1)]);
            assert_eq!([misread[0], misread[1]], [hi, hi], "{voice}: an octave misread keeps the note's vowel: {misread:?}");
        }
        let first = run(&[], &[(41.0, 150)]);
        assert!(lo < first[0] && first[0] < hi, "a run's first note sits between the ends: {first:?}");
        // A swap to Sing at another sensitivity keeps the range learned.
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let mut k = 0u32;
        let mut step = |r: &mut Runner, pitch: Option<f32>, ticks: u32| {
            for _ in 0..ticks {
                k += 1;
                let t = f64::from(k) / TICK_HZ;
                let level = if pitch.is_some() { -24.0 } else { -90.0 };
                for w in r.tick(t, &sung(t, pitch, level, 0.1), &live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
        };
        for &n in &bass {
            step(&mut r, Some(n), 30);
            step(&mut r, None, 30);
        }
        r.replace(Policy::new(sing_mode(6.0)).unwrap());
        step(&mut r, Some(bass[bass.len() - 1]), 150);
        assert_eq!(live.get(CcTarget::Panel(0), panel::RESO_INT), hi, "the bass's top note is still the top after a swap");
    }

    /// A pitched reading: the cepstral peak, the spectral tilt and H1-A1 this far off the line
    /// `VOICING_PRIOR` gives plain singing at `key`. `k` spreads each tick by tick, by about the
    /// spread the prior has about its line.
    fn voiced(t: f64, key: f32, k: u32, [cpp, tilt, h1_a1]: [f32; 3]) -> PolicyInputs {
        let read = |j: usize, off: f32| {
            let [mx, vx, c] = VOICING_PRIOR[j];
            let jitter = ((k * 7 + j as u32 * 13) % 11) as f32 / 10.0 - 0.5;
            let line = mx + c / VOICING_PRIOR_KEY[1] * (f64::from(key) - VOICING_PRIOR_KEY[0]);
            Some(line as f32 + off + 3.0 * vx.sqrt() as f32 * jitter)
        };
        PolicyInputs {
            cpp_db: read(0, cpp),
            tilt_db: read(1, tilt),
            h1_a1_db: read(2, h1_a1),
            // Under C3 the voice is fry, one pulse a period; a note over it has none standing apart.
            pulse_ms: (f64::from(key) < FRY_TOP_MIDI).then(|| 1000.0 / (440.0 * ((key - 69.0) / 12.0).exp2())),
            ..sung(t, Some(key), -24.0, 0.05)
        }
    }

    /// Plain singing: on the line. Falsetto: the cepstral peak 2 dB and the tilt 4 dB an octave
    /// under it (GTSinger's falsetto read 0.7 to 1.5 and 2.3 to 3.9 under the same singers' plain
    /// phrases, medians, 2026-12-18). Fry: the reader follows its pulses, here at C2.
    const PLAIN: [f32; 3] = [0.0, 0.0, 0.0];
    const FALSETTO: [f32; 3] = [-2.0, -4.0, 0.0];
    const FRY_KEY: f32 = 36.0;

    /// The tick each of head and fry first read on, and the last tick.
    type FirstOn = ([Option<u32>; 2], u32);

    /// Sing into `r` from tick `k` on: `key` (below 0: a scale from 48 to 59, 40 ticks a note),
    /// the readings `v`, for `ticks`.
    fn sing_voiced(r: &mut Runner, live: &mut HardwarePatch, k: &mut u32, key: f32, v: [f32; 3], ticks: u32) -> FirstOn {
        let mut first_on = [None, None];
        for _ in 0..ticks {
            *k += 1;
            let t = f64::from(*k) / TICK_HZ;
            let key = if key < 0.0 { 48.0 + ((*k / 40) % 12) as f32 } else { key };
            for w in r.tick(t, &voiced(t, key, *k, v), live) {
                live.set(w.target, w.cc, w.value);
            }
            for (j, id) in ["head", "fry"].into_iter().enumerate() {
                if first_on[j].is_none() && r.switch_on(id) == Some(true) {
                    first_on[j] = Some(*k);
                }
            }
        }
        (first_on, *k)
    }

    /// A fresh Sing runner, its patch and its tick count.
    fn voicing_rig() -> (Runner, HardwarePatch, u32) {
        (Runner::new(Policy::new(sing_mode(STAGE_SENSITIVITY_DB)).unwrap()), HardwarePatch::default(), 0)
    }

    /// Phrases of a 0.8 s note and a 0.4 s gap at `raw` dBFS from the mic, over a scale, read as the
    /// live reader reads them: with the runner's trim on them, and under the gate by pitch alone.
    /// The notes started in each phrase.
    fn sing_at(r: &mut Runner, live: &mut HardwarePatch, raw: f32, phrases: u32) -> Vec<u64> {
        let gate = r.policy().voice_gate_dbfs();
        let mut started = Vec::new();
        for p in 0..phrases {
            let before = r.sung.started;
            for j in 0..120 {
                let k = r.ticks() as u32 + 1;
                let t = f64::from(k) / TICK_HZ;
                let key = 48.0 + (p % 12) as f32;
                let level = if j < 80 { raw } else { -95.0 } + r.trim_db();
                let quiet = PolicyInputs { time_s: t, level_dbfs: Some(level), unvoiced: Some(0.0), ..Default::default() };
                let i = match (j < 80, level >= gate) {
                    (true, true) => PolicyInputs { level_dbfs: Some(level), ..voiced(t, key, k, PLAIN) },
                    (true, false) => PolicyInputs { under_gate_midi: Some(key), ..quiet },
                    _ => quiet,
                };
                for w in r.tick(t, &i, live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
            started.push(r.sung.started - before);
        }
        started
    }

    /// A voice at -60 dBFS, under Sing's gate, plays nothing until the run has heard 3 s of it;
    /// from then every phrase sounds. The next run on that mic, from the profile as its file holds
    /// it, plays its first phrase, with the range, the loud level and the brightness already
    /// learned, and what it read of them the same whatever the trim stood at. Seen failing with
    /// `start_from_voice` leaving the habits out (the second run's first phrase was silent).
    #[test]
    fn a_voice_under_the_gate_is_learned_and_the_next_run_starts_from_it() {
        let (mut r, mut live, _) = voicing_rig();
        let heard = sing_at(&mut r, &mut live, -60.0, 24);
        assert_eq!(heard[..3], [0, 0, 0], "{heard:?}");
        assert!(heard[6..].iter().all(|&n| n == 1), "{heard:?}");
        assert_eq!(r.trim_db(), 24.0, "as far as the trim goes");
        let file = serde_json::to_string(&r.voice_profile(None).unwrap()).unwrap();
        let profile: VoiceProfile = serde_json::from_str(&file).unwrap();
        let top = profile.habits.as_ref().unwrap().note_levels.iter().rposition(|&c| c > 0).unwrap();
        assert!((SUNG_LOUD_FLOOR_DBFS + top as f64 * SUNG_LOUD_BIN_DB + 60.0).abs() < 1.0, "levels kept as the mic gave them");

        let (mut next, mut live, _) = voicing_rig();
        next.start_from_voice(&profile);
        assert!((next.sung.loud_level(-100.0) - r.sung.loud_level(-100.0)).abs() < 1.0);
        assert!((next.sung.bright.slope() - r.sung.bright.slope()).abs() < 1e-6);
        assert_eq!(sing_at(&mut next, &mut live, -60.0, 3), [1, 1, 1]);
    }

    /// What a voice's breath was learned as holds through a move of the trim, since the readings
    /// it is made of do not move with the gain. Seen failing with the air's histogram shifted as the
    /// levels are: 17 dB of trim moved one same reading from 0.0 to -1.5 spreads.
    #[test]
    fn the_breath_learned_does_not_move_with_the_trim() {
        let mut s = SungState::default();
        for k in 0..2_000 {
            s.breath.add(-8.0 + f64::from(k % 5), 14.0 + f64::from(k % 3));
        }
        let plain = s.breath.breathiness(-6.0, 15.0).unwrap();
        for by in [17.0, -17.0] {
            s.shift(by);
            assert_eq!(s.breath.breathiness(-6.0, 15.0).unwrap(), plain, "trim moved by {by}");
        }
    }

    /// Weights fade and levels move with the trim: a shifted fit reads a shifted voice the same.
    #[test]
    fn what_was_learned_moves_with_the_trim_and_fades() {
        let mut s = SungState::default();
        for k in 0..20_000 {
            let level = -50.0 + f64::from(k % 20);
            s.heard(level);
            s.bright.add(level, 60 + k % 5, 0.6 * level);
        }
        assert!(s.levels.iter().sum::<u32>() <= 2 * LEARNED_READINGS && s.bright.n() <= f64::from(2 * LEARNED_READINGS));
        let (loud, bright, slope) = (s.loud_level(-100.0), s.bright_db(Some(-35.0), None).unwrap(), s.bright.slope());
        s.shift(17.0);
        assert_eq!(s.loud_level(-100.0), loud + 17.0);
        assert!((s.bright_db(Some(-18.0), None).unwrap() - bright).abs() < 1e-6 && (s.bright.slope() - slope).abs() < 1e-6);
    }

    /// A run has no end of its own in the window, so nothing a singer does grows with it. Three
    /// hours of voice leave the head voice's lines and levels at 10 minutes' weight, and a note
    /// held for an hour leaves a minute of it for the key. Seen failing with each bound off:
    /// 1,082,000 readings in a line, 1,080,000 in the levels and 360,000 kept of the one note.
    #[test]
    fn hours_of_singing_leave_a_bounded_memory() {
        let mut fit = VoicingFit::default();
        let mut i = PolicyInputs { level_dbfs: Some(-30.0), pitch_midi: Some(60.0), cpp_db: Some(8.0), tilt_db: Some(-12.0), h1_a1_db: Some(2.0), ..Default::default() };
        for k in 0..3 * 360_000u32 {
            i.pitch_midi = Some(55.0 + (k % 12) as f32);
            fit.read(f64::from(k) / TICK_HZ, &i, -60.0);
        }
        let most = 2.0 * VOICE_PROFILE_MAX_READINGS;
        assert!(fit.lines.iter().all(|l| l.0[0] <= most), "{:?}", fit.lines[0]);
        assert!(f64::from(fit.levels.iter().sum::<u32>()) <= most + 1.0, "{}", fit.levels.iter().sum::<u32>());
        let mut key = KeyFinder::default();
        for _ in 0..360_000 {
            key.hear(60, 60.1);
        }
        assert_eq!(key.readings.len(), AUTO_KEY_NOTE_MOST);
    }

    /// `VoiceHead` reads each measure the way falsetto moves it, against the line: a lower cepstral
    /// peak or a steeper tilt raises it, H1-A1 over the line (breath) lowers it and under the line
    /// leaves it alone, and a tick short of any one of the three is not read. Plain singing at C6
    /// reads plain. `VoiceFry` is 0 at C3 and over, counts the semitones under it and stops at
    /// `FRY_DEPTH`. Seen failing with the tilt's weight at 0, with H1-A1 counted under the line
    /// too, with the line taken flat in the pitch (-0.76 at C6) and with no `FRY_DEPTH` (18 at
    /// MIDI 30).
    #[test]
    fn head_and_fry_read_each_measure_the_way_the_register_moves_it() {
        let read_at = |key: f64, off: [f32; 3]| {
            let at = |j: usize| Some((VOICING_PRIOR[j][0] + VOICING_PRIOR[j][2] / VOICING_PRIOR_KEY[1] * (key - VOICING_PRIOR_KEY[0])) as f32 + off[j]);
            let i = PolicyInputs { cpp_db: at(0), tilt_db: at(1), h1_a1_db: at(2), ..sung(0.0, Some(key as f32), -24.0, 0.05) };
            VoicingFit::default().hear(0.0, &i, -54.0).0.unwrap()
        };
        let on_line = |off: [f32; 3]| read_at(VOICING_PRIOR_KEY[0], off);
        let plain = on_line(PLAIN);
        assert!(plain.abs() < 0.01, "on the line: {plain}");
        let high = read_at(84.0, PLAIN);
        assert!(high.abs() < 0.15, "plain singing at C6: {high}");
        assert!(on_line([-2.0, 0.0, 0.0]) > 0.8, "a lower cepstral peak");
        assert!(on_line([0.0, -4.0, 0.0]) > 0.4, "a steeper tilt");
        assert!(on_line([0.0, 0.0, 7.0]) < -0.3, "H1-A1 over the line is breath");
        assert!((on_line([0.0, 0.0, -7.0]) - plain).abs() < 0.01, "H1-A1 under the line counts for nothing");
        let short = PolicyInputs { tilt_db: None, ..voiced(0.0, 60.0, 1, FALSETTO) };
        assert_eq!(VoicingFit::default().hear(0.0, &short, -54.0), (Some(0.0), Some(0.0)), "no tilt, no reading");
        for (key, want) in [(84.0, 0.0), (48.0, 0.0), (43.0, 5.0), (40.0, 8.0), (30.0, 8.0)] {
            assert_eq!(VoicingFit::default().hear(0.0, &voiced(0.0, key, 1, PLAIN), -54.0).1, Some(want), "fry at {key}");
        }
    }

    /// The tick after a consonant weighs no more than any other: on plain singing, 150 ms with no
    /// pitch and then one tick that reads far toward falsetto leave head voice off. Seen failing
    /// with no reading given in the hang: the smoothing started again and that tick turned it on.
    #[test]
    fn one_tick_after_a_consonant_does_not_turn_head_voice_on() {
        let (mut r, mut live, mut k) = voicing_rig();
        sing_voiced(&mut r, &mut live, &mut k, -1.0, PLAIN, 400);
        for _ in 0..15 {
            k += 1;
            let t = f64::from(k) / TICK_HZ;
            r.tick(t, &sung(t, None, -24.0, 0.05), &live);
        }
        let ([h, _], _) = sing_voiced(&mut r, &mut live, &mut k, 60.0, [-5.0, -12.0, 0.0], 1);
        assert_eq!(h, None, "one reading after the gap");
    }

    /// A take sung in falsetto from its first note turns head voice on within 1 s, and one that
    /// opens in fry turns the growl on: neither has plain singing of its own to stand against, so
    /// head voice reads against `VOICING_PRIOR`. Plain singing from the first note leaves both off.
    /// Seen failing with `VOICING_PRIOR_READINGS` near 0 (head voice never turned on), and with
    /// `FRY_TOP_MIDI` at C1 (the growl never did).
    #[test]
    fn a_take_in_falsetto_or_fry_from_its_first_note_switches_on() {
        let (mut r, mut live, mut k) = voicing_rig();
        let ([h, f], _) = sing_voiced(&mut r, &mut live, &mut k, 60.0, FALSETTO, 100);
        assert!(h.is_some(), "falsetto from the first note turns head voice on within 1 s");
        assert_eq!(f, None);
        let (mut r, mut live, mut k) = voicing_rig();
        let ([h, f], _) = sing_voiced(&mut r, &mut live, &mut k, FRY_KEY, PLAIN, 50);
        assert!(f.is_some(), "fry from the first note turns the growl on within 0.5 s");
        assert_eq!(h, None);
        let (mut r, mut live, mut k) = voicing_rig();
        let ([h, f], _) = sing_voiced(&mut r, &mut live, &mut k, -1.0, PLAIN, 600);
        assert_eq!((h, f), (None, None), "plain singing over the scale from the first note");
    }

    /// Pulses 20 ms apart turn the growl on within 0.5 s whether the pitch reader finds nothing or
    /// finds a sung A3 over them, 15 dB under the singing too; pulses 8 ms apart, or 25 dB under it,
    /// leave it off, and so does a C2 with no pulses standing apart, as the synth's own bass reads in
    /// the mic. Seen failing with `FRY_PULSE_MS` at 1000 (no growl at either pitch) and with a low
    /// pitch read as fry without its pulses (the C2 growled).
    #[test]
    fn slow_pulses_growl_whatever_the_pitch_reader_finds() {
        let growls = |pitch: Option<f32>, pulse_ms: f32, level: f32| {
            let pulse_ms = (pulse_ms > 0.0).then_some(pulse_ms);
            let (mut r, mut live, mut k) = voicing_rig();
            sing_voiced(&mut r, &mut live, &mut k, 57.0, PLAIN, 200);
            (0..50).any(|_| {
                k += 1;
                let t = f64::from(k) / TICK_HZ;
                let i = PolicyInputs { pitch_midi: pitch, level_dbfs: Some(level), pulse_ms, ..voiced(t, 57.0, k, PLAIN) };
                for w in r.tick(t, &i, &live) {
                    live.set(w.target, w.cc, w.value);
                }
                r.switch_on("fry") == Some(true)
            })
        };
        assert!(growls(None, 20.0, -24.0), "fry under the pitch reader's range");
        assert!(growls(Some(57.0), 20.0, -24.0), "fry the pitch reader takes for A3");
        assert!(growls(None, 20.0, -39.0), "fry sung softer than the notes");
        assert!(!growls(Some(57.0), 8.0, -24.0), "pulses as fast as a low sung note's");
        assert!(!growls(None, 20.0, -49.0), "pulses far under the singing");
        assert!(!growls(Some(36.0), 0.0, -24.0), "a clean low note, or the synth in the mic");
    }

    /// A voice part of the way to falsetto, as mixed voice is, plays between the two: 3 s held on
    /// A3 at one level leave LEFT's cutoff lower than plain singing's and higher than falsetto's,
    /// with LEFT's wave still the patch's own. Seen failing with `HEAD_DARK_DB` at 0 (all three
    /// cutoffs the same).
    #[test]
    fn a_mixed_voice_plays_between_plain_and_falsetto() {
        let cutoff = |v: [f32; 3]| {
            let (mut r, mut live, _) = voicing_rig();
            for k in 1..=300 {
                let t = f64::from(k) / TICK_HZ;
                for w in r.tick(t, &PolicyInputs { air_db: Some(-10.0), ..voiced(t, 57.0, k, v) }, &live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
            (live.get(CcTarget::Panel(0), panel::DLPF_CUTOFF), r.switch_on("head"))
        };
        let ((plain, _), (mixed, on), (falsetto, full)) = (cutoff(PLAIN), cutoff(FALSETTO.map(|x| x * 0.4)), cutoff(FALSETTO));
        assert_eq!((on, full), (Some(false), Some(true)));
        assert!(plain >= mixed + 4 && mixed >= falsetto + 4, "plain {plain}, mixed {mixed}, falsetto {falsetto}");
    }

    /// Feed `ticks` quiet readings at `key` and `level` dBFS, checking each tick with `check`.
    fn sing_quiet(r: &mut Runner, live: &mut HardwarePatch, k: &mut u32, key: f32, level: f32, ticks: u32, mut check: impl FnMut(&Runner, u32)) {
        for _ in 0..ticks {
            *k += 1;
            let t = f64::from(*k) / TICK_HZ;
            let quiet = PolicyInputs { level_dbfs: Some(level), ..voiced(t, key, *k, PLAIN) };
            for w in r.tick(t, &quiet, live) {
                live.set(w.target, w.cc, w.value);
            }
            check(r, *k);
        }
    }

    /// A quiet pitch between phrases turns on neither switch, and a growl on lets go in the gap:
    /// after 4 s of plain singing at -24 dBFS, 3 s of readings at C2 and -45 dBFS leave the growl
    /// and the triangle off; fry at -24 then 1.3 s at -45 turns the growl off within it, and falsetto
    /// then 1.5 s at -45 turns head voice off within it. Before anything is sung, readings at C2
    /// and -55 dBFS (the mic's own noise under Sing's -54 gate plus `VOICING_LOUD_OVER_GATE_DB`)
    /// leave it off. The case a sung C major take met on the synth on 2026-12-18: the growl on for 69%
    /// of the gaps. Seen failing with `VOICING_SPAN_DB` at 200 (the growl turned on in the gap), with
    /// `VOICE_FRY_HANG_S` or `VOICE_HEAD_HANG_S` at 1000 (that switch stayed on through the gap), and
    /// with `VOICING_LOUD_OVER_GATE_DB` at -100 (the noise before the first note turned it on).
    #[test]
    fn a_quiet_pitch_between_phrases_switches_nothing_on() {
        let (mut r, mut live, mut k) = voicing_rig();
        let ([h, f], _) = sing_voiced(&mut r, &mut live, &mut k, -1.0, PLAIN, 400);
        assert_eq!((h, f), (None, None), "plain singing over the scale");
        sing_quiet(&mut r, &mut live, &mut k, 36.0, -45.0, 300, |r, k| {
            assert_eq!((r.switch_on("head"), r.switch_on("fry")), (Some(false), Some(false)), "a quiet C2 in the gap, tick {k}");
        });
        let ([_, f], _) = sing_voiced(&mut r, &mut live, &mut k, FRY_KEY, PLAIN, 50);
        assert!(f.is_some(), "fry at the singing level turns the growl on");
        sing_quiet(&mut r, &mut live, &mut k, 36.0, -45.0, 130, |_, _| {});
        assert_eq!(r.switch_on("fry"), Some(false), "the growl lets go within 1.3 s of quiet");
        let ([h, _], _) = sing_voiced(&mut r, &mut live, &mut k, 60.0, FALSETTO, 100);
        assert!(h.is_some(), "falsetto at the singing level turns head voice on");
        sing_quiet(&mut r, &mut live, &mut k, 60.0, -45.0, 150, |_, _| {});
        assert_eq!(r.switch_on("head"), Some(false), "head voice lets go within 1.5 s of quiet");
        let (mut r, mut live, mut k) = voicing_rig();
        sing_quiet(&mut r, &mut live, &mut k, 36.0, -55.0, 300, |r, k| {
            assert_eq!(r.switch_on("fry"), Some(false), "noise at C2 before the first note, tick {k}");
        });
    }

    /// A loud sound with no pitch (a breath, the synth in the mic) lets both switches go: falsetto,
    /// then fry, each turned on and followed by 1.5 s at the singing level with no pitch, reads off
    /// by its end. 30 ms with no pitch, a consonant's length, turns neither off. Seen failing
    /// with `VOICE_HEAD_HANG_S` and with `VOICE_FRY_HANG_S` at 1000 (that switch stayed on).
    #[test]
    fn a_loud_sound_with_no_pitch_lets_head_voice_and_fry_go() {
        let breath = |r: &mut Runner, live: &mut HardwarePatch, k: &mut u32, ticks: u32| {
            for _ in 0..ticks {
                *k += 1;
                let t = f64::from(*k) / TICK_HZ;
                for w in r.tick(t, &sung(t, None, -24.0, 0.05), live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
        };
        let (mut r, mut live, mut k) = voicing_rig();
        sing_voiced(&mut r, &mut live, &mut k, -1.0, PLAIN, 400);
        for (id, key, v) in [("head", 60.0, FALSETTO), ("fry", FRY_KEY, PLAIN)] {
            sing_voiced(&mut r, &mut live, &mut k, key, v, 100);
            assert_eq!(r.switch_on(id), Some(true), "{id} on while it is sung");
            breath(&mut r, &mut live, &mut k, 3);
            assert_eq!(r.switch_on(id), Some(true), "{id} held through a consonant");
            sing_voiced(&mut r, &mut live, &mut k, key, v, 20);
            breath(&mut r, &mut live, &mut k, 150);
            assert_eq!(r.switch_on(id), Some(false), "{id} lets go within 1.5 s of a breath");
        }
    }

    /// A mic that reads every voice's cepstral peak 2 dB lower and its tilt 4 dB an octave steeper
    /// than the studio prior turns head voice on for plain singing in a run that starts from the
    /// prior. The profile that run leaves, read by the next run, leaves the same plain singing off
    /// from its first note, and falsetto through the same mic still turns head voice on in 1.5 s.
    /// A run under `VOICE_PROFILE_MIN_READINGS` leaves no profile. Seen failing
    /// with `VoicingFit::from_profile` keeping the prior's lines (plain singing turned head voice on
    /// in the second run).
    #[test]
    fn a_run_starts_from_the_voice_its_mic_has_heard() {
        const DARK: [f32; 3] = [-2.0, -4.0, 0.0];
        const DARK_FALSETTO: [f32; 3] = [-4.0, -8.0, 0.0];
        let (mut r, mut live, mut k) = voicing_rig();
        let ([h, _], _) = sing_voiced(&mut r, &mut live, &mut k, -1.0, DARK, 100);
        assert!(h.is_some(), "the prior reads a dark mic's plain voice as head voice");
        assert_eq!(r.voice_profile(None), None, "1 s of singing leaves no profile");
        sing_voiced(&mut r, &mut live, &mut k, -1.0, DARK, 1100);
        let profile = r.voice_profile(None).expect("12 s of singing leaves a profile");
        assert_eq!(r.report()["sung"]["voicing_started_from"], "the studio singers");
        let (mut r, mut live, mut k) = voicing_rig();
        r.start_from_voice(&profile);
        let ([h, f], _) = sing_voiced(&mut r, &mut live, &mut k, -1.0, DARK, 600);
        assert_eq!((h, f), (None, None), "plain singing through the dark mic, read against its own profile");
        assert_eq!(r.report()["sung"]["voicing_started_from"], "your voice profile");
        let ([h, _], _) = sing_voiced(&mut r, &mut live, &mut k, 60.0, DARK_FALSETTO, 150);
        assert!(h.is_some(), "falsetto through the dark mic turns head voice on within 1.5 s");
        let kept = r.voice_profile(Some(&profile)).unwrap();
        assert!(kept.readings() > profile.readings(), "the next profile adds this run's readings");
    }

    /// Head voice and fry in a run: after 4 s of plain singing over a scale, a plain note five
    /// semitones over the scale's top leaves the head switch off and the scale's lowest note
    /// leaves fry off; falsetto turns head voice on within 1 s and sets LEFT's and CENTER's SG
    /// WAVE FORM to triangle, RIGHT's untouched; plain singing puts both back within 2 s. Fry at C2
    /// turns on LEFT's AMP MOD with MG1 at 40 Hz, and plain singing puts it back. Sing fits its
    /// switches: 3 of `MAX_SWITCHES` and at most 35 CCs a tick. Seen failing with the switches left
    /// out of Sing (1 switch, not 3).
    #[test]
    fn head_voice_and_fry_switch_in_a_run_and_put_the_patch_back() {
        let p = Policy::new(sing_mode(STAGE_SENSITIVITY_DB)).unwrap();
        assert_eq!(p.switches.len(), MAX_SWITCHES);
        assert!(p.most_ccs_per_tick() <= 35, "{} CCs a tick", p.most_ccs_per_tick());
        let (mut r, mut live, mut k) = voicing_rig();
        let mut sing = |r: &mut Runner, live: &mut HardwarePatch, key, v, ticks| sing_voiced(r, live, &mut k, key, v, ticks);
        let saw = live.get(CcTarget::Panel(0), panel::SG_WAVEFORM);
        let mut tri = HardwarePatch::default();
        let all = PartialPanelParams { sg_waveform: Some(crate::codec::SgWaveform::Triangle), ..Default::default() };
        crate::semantic::SemanticPatch::from_hardware(&tri).applied(&PartialSemanticPatch { all_panels: Some(all), ..Default::default() }).write_into(&mut tri);
        let tri = tri.get(CcTarget::Panel(0), panel::SG_WAVEFORM);
        assert_ne!(saw, tri);
        let l = &mut live;
        let ([h, f], _) = sing(&mut r, l, -1.0, PLAIN, 400);
        assert_eq!((h, f, r.report()["sung"]["voicing_readings"].as_u64()), (None, None, Some(400)), "plain singing over the scale");
        let ([h, f], _) = sing(&mut r, l, 64.0, PLAIN, 100);
        assert_eq!((h, f), (None, None), "a plain note over the scale's top");
        let ([h, f], _) = sing(&mut r, l, 48.0, PLAIN, 100);
        assert_eq!((h, f), (None, None), "the scale's lowest note");
        let ([h, _], end) = sing(&mut r, l, 60.0, FALSETTO, 100);
        assert!(h.is_some_and(|h| h > end - 100), "falsetto turns head voice on within 1 s");
        let wave = |live: &HardwarePatch, p: u8| live.get(CcTarget::Panel(p), panel::SG_WAVEFORM);
        assert_eq!([wave(l, 0), wave(l, 1), wave(l, 2)], [tri, tri, saw], "LEFT and CENTER go to triangle");
        sing(&mut r, l, -1.0, PLAIN, 200);
        assert_eq!((r.switch_on("head"), [wave(l, 0), wave(l, 1)]), (Some(false), [saw, saw]), "plain singing puts them back");
        let growl = |live: &HardwarePatch| (live.get(CcTarget::Panel(0), panel::AMP_MOD_ON), live.get(CcTarget::Panel(0), panel::MG1_FREQ));
        let before = growl(l);
        let ([_, f], end) = sing(&mut r, l, FRY_KEY, PLAIN, 50);
        assert!(f.is_some_and(|f| f > end - 50), "fry turns the growl on within 0.5 s");
        let rate_on = unit_to_cc(curves::MG1_RATE.inverse(FRY_MG1_HZ).knob as f32);
        assert_eq!(growl(l), (127, rate_on));
        sing(&mut r, l, -1.0, PLAIN, 150);
        assert_eq!(growl(l), before, "plain singing puts LEFT back");
    }

    /// Talkbox and Voice switch on the same readings: head voice turns the register panels to
    /// triangle (Talkbox LEFT and CENTER, Voice LEFT), fry turns on LEFT's growl with its AM depth
    /// and MG1 wave set by the switch, since the player's own patch holds them. Seen failing with
    /// the switches left out of the talkbox ("talkbox has no head switch").
    #[test]
    fn talkbox_and_voice_switch_on_head_voice_and_fry() {
        for (spec, head) in [(talkbox_at(STAGE_SENSITIVITY_DB), vec![1u8, 2]), (voice_mode(STAGE_SENSITIVITY_DB), vec![1])] {
            let name = spec.name.clone();
            let p = Policy::new(spec.clone()).unwrap();
            assert!(p.most_ccs_per_tick() <= 35, "{name}: {} CCs a tick", p.most_ccs_per_tick());
            let sw = |id: &str| spec.switches.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("{name} has no {id} switch"));
            let (h, f) = (sw("head"), sw("fry"));
            assert_eq!((h.input, f.input), (PolicyInput::VoiceHead, PolicyInput::VoiceFry));
            let tri = Some(crate::codec::SgWaveform::Triangle);
            let set: Vec<u8> = (1..=3).filter(|&p| h.patch.panel(p as usize - 1).is_some_and(|x| x.sg_waveform == tri)).collect();
            assert_eq!(set, head, "{name}: the head switch's panels");
            let growl = f.patch.panel_1.as_ref().unwrap();
            assert_eq!((growl.amp_mod_on, growl.amp_mod, growl.mg1_waveform), (Some(true), Some(FRY_AMP_MOD), Some(crate::codec::Mg1Waveform::Triangle)), "{name}");
        }
    }

    fn sung(t: f64, pitch: Option<f32>, level: f32, hf: f32) -> PolicyInputs {
        PolicyInputs { time_s: t, pitch_midi: pitch, level_dbfs: Some(level), hf_share: Some(hf), ..Default::default() }
    }

    /// Ornaments in Sing, sung as exact pitches at 10 ms: A3 held, a semitone trill A3/B flat 3 at
    /// 120 ms a note, A3 held; then a run up and down A3 B3 C#4 D4 E4 D4 C#4 B3 at 150 ms a note
    /// into a held A3; then a slow line A3 B3 C#4 at 500 ms a note. The trill moves the chord to
    /// B flat and back to A3 on its first two notes and then holds it, so LEFT plays 3 roots, not
    /// 11; through the held part LEFT's FINE swings the trill's 100 cents while CENTER's and
    /// RIGHT's stay where they are; the run holds on C#4 from its third note and lands on A3 once
    /// the voice stands there, 4 roots, not 8. The slow line plays the same events as with
    /// ornaments off. Seen failing with `SING_ORNAMENT_MS` at 0: LEFT played 11 roots in the
    /// trill and 8 in the run, and CENTER's FINE swung with LEFT's.
    #[test]
    fn a_trill_or_a_run_holds_the_chord_and_left_carries_it() {
        // (from s, to s, pitch) over the run; silence elsewhere.
        let mut line: Vec<(f64, f64, f32)> = vec![(0.0, 0.6, 57.0)];
        line.extend((0..10).map(|i| (0.6 + 0.12 * f64::from(i), 0.72 + 0.12 * f64::from(i), if i % 2 == 0 { 58.0 } else { 57.0 })));
        line.push((1.8, 2.4, 57.0));
        line.extend([57.0, 59.0, 61.0, 62.0, 64.0, 62.0, 61.0, 59.0].into_iter().enumerate().map(|(i, p)| (2.7 + 0.15 * i as f64, 2.85 + 0.15 * i as f64, p)));
        line.push((3.9, 4.5, 57.0));
        line.extend([57.0, 59.0, 61.0].into_iter().enumerate().map(|(i, p)| (4.8 + 0.5 * i as f64, 5.3 + 0.5 * i as f64, p)));
        let pitch_at = |t: f64| line.iter().find(|n| t >= n.0 - 1e-9 && t < n.1 - 1e-9).map(|n| n.2);
        // Per tick: time, LEFT's note-ons, and the three panels' FINE.
        let run = |ornament_ms: f32| {
            let mut spec = sing_mode(0.0);
            spec.sung_notes.as_mut().unwrap().ornament_ms = Some(ornament_ms);
            let mut r = Runner::new(Policy::new(spec).unwrap());
            let mut live = HardwarePatch::default();
            let mut trace: Vec<(f64, Vec<u8>, [u8; 3])> = Vec::new();
            for k in 1..=620u32 {
                let t = f64::from(k) / TICK_HZ;
                let p = pitch_at(t);
                let level = if p.is_some() { -24.0 } else { -90.0 };
                for w in r.tick(t, &sung(t, p, level, 0.1), &live) {
                    live.set(w.target, w.cc, w.value);
                }
                let ons = r.take_notes().iter().filter(|e| e.panel == 0 && e.velocity > 0).map(|e| e.note).collect();
                trace.push((t, ons, [0, 1, 2].map(|p| live.get(CcTarget::Panel(p), panel::SG_FINE))));
            }
            trace
        };
        let ons = |trace: &[(f64, Vec<u8>, [u8; 3])], from: f64, to: f64| -> Vec<u8> { trace.iter().filter(|x| x.0 >= from && x.0 < to).flat_map(|x| x.1.clone()).collect() };
        let (with, without) = (run(SING_ORNAMENT_MS), run(0.0));
        assert_eq!(ons(&without, 0.0, 2.6).len(), 11, "ornaments off, the trill moves the chord on every note");
        assert_eq!(ons(&with, 0.0, 2.6), [69, 70, 69], "the trill holds on A3 from its second note");
        // Held part of the trill: from its fourth note to its last.
        let held: Vec<&[u8; 3]> = with.iter().filter(|x| x.0 >= 0.96 && x.0 < 1.8).map(|x| &x.2).collect();
        let span = |p: usize| held.iter().map(|f| f[p]).max().unwrap() - held.iter().map(|f| f[p]).min().unwrap();
        assert!(span(0) >= 50, "LEFT's FINE carries the trill's 100 cents: a span of {} CC", span(0));
        assert_eq!((span(1), span(2)), (0, 0), "CENTER's and RIGHT's FINE stay on the chord's note");
        assert_eq!(ons(&without, 2.6, 4.7).len(), 9, "ornaments off, the run moves the chord on every note");
        assert_eq!(ons(&with, 2.6, 4.7), [69, 71, 73, 69], "the run holds on C#4 and lands on A3");
        assert_eq!(ons(&with, 4.7, 6.3), ons(&without, 4.7, 6.3), "a slow line moves as it did");
        let when = |trace: &[(f64, Vec<u8>, [u8; 3])]| trace.iter().filter(|x| x.0 >= 4.7 && !x.1.is_empty()).map(|x| x.0).collect::<Vec<_>>();
        assert_eq!(when(&with), when(&without), "and on the same ticks");
    }

    /// A held A2 with a +/-100 cent vibrato at 4.6 Hz, centred 40 cents sharp (f2's messa di voce
    /// swung +/-97 at about 4.5 Hz), stands past 70 cents from the key for longer than the move time
    /// on each peak: judged reading by reading it moves the chord back and forth; judged on the
    /// median over the vibrato window it holds. A run in whole tones, 150 ms a note, still moves on
    /// every note, under 100 ms in. Seen failing with `SING_CENTRE_MS` at 0: the vibrato moved LEFT
    /// 19 times after its first 0.3 s; and with the peaks left out of the singer's own centre
    /// (`SungState::away`), once at 2.71 s.
    #[test]
    fn a_wide_vibrato_holds_the_chord_and_a_run_still_moves_it() {
        let run = |centre_ms: f32, pitch_at: &dyn Fn(f64) -> Option<f32>, ticks: u32| {
            let mut spec = sing_mode(0.0);
            let n = spec.sung_notes.as_mut().unwrap();
            (n.ornament_ms, n.centre_ms) = (Some(0.0), Some(centre_ms));
            let mut r = Runner::new(Policy::new(spec).unwrap());
            let live = HardwarePatch::default();
            let mut ons: Vec<(f64, u8)> = Vec::new();
            for k in 1..=ticks {
                let t = f64::from(k) / TICK_HZ;
                let p = pitch_at(t);
                r.tick(t, &sung(t, p, if p.is_some() { -24.0 } else { -90.0 }, 0.1), &live);
                ons.extend(r.take_notes().iter().filter(|e| e.panel == 0 && e.velocity > 0).map(|e| (t, e.note)));
            }
            ons
        };
        let vibrato = |t: f64| (t < 3.0).then(|| (45.4 + (std::f64::consts::TAU * 4.6 * t).sin()) as f32);
        let held = run(SING_CENTRE_MS, &vibrato, 320);
        // The onset can land on a peak; the median then settles the chord on A2 (LEFT's 57).
        let after = |ons: &[(f64, u8)]| ons.iter().filter(|o| o.0 > 0.3).count();
        assert_eq!((after(&held), held.last().map(|o| o.1)), (0, Some(57)), "the vibrato holds A2: {held:?}");
        let chased = run(0.0, &vibrato, 320);
        assert!(after(&chased) > 2, "judged reading by reading, the vibrato moves the chord: {chased:?}");
        let notes = [45.0f32, 47.0, 49.0, 50.0, 52.0, 50.0, 49.0, 47.0, 45.0];
        let scale = |t: f64| notes.get((t / 0.15) as usize).copied();
        let moved = run(SING_CENTRE_MS, &scale, 160);
        assert_eq!(moved.iter().map(|o| o.1).collect::<Vec<_>>(), [57, 59, 61, 62, 64, 62, 61, 59, 57], "every note of the run");
        for (i, &(t, _)) in moved.iter().enumerate().skip(1) {
            let late = t - 0.15 * i as f64;
            assert!(late < 0.1 + 1e-9, "note {i} moved {late:.2} s in");
        }
    }

    /// A note held 45 cents over A2 that drifts 30 cents either way over 1.5 s, as a singer with
    /// nothing to tune to holds one, keeps its chord; a step of a whole tone from it, and a step of
    /// a semitone back to the note's own pitch after that, still move it, within 100 ms. Seen
    /// failing with `SUNG_OWN_PULL` at 0: the drift struck A#2, then A2, and on again, 7 moves.
    #[test]
    fn a_note_held_between_two_keys_keeps_its_chord() {
        let mut spec = sing_mode(0.0);
        spec.sung_notes.as_mut().unwrap().ornament_ms = Some(0.0);
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let live = HardwarePatch::default();
        let mut ons: Vec<(f64, u8)> = Vec::new();
        for k in 1..=700u32 {
            let t = f64::from(k) / TICK_HZ;
            let pitch = match t {
                t if t < 5.0 => 45.45 + 0.3 * (std::f64::consts::TAU * t / 1.5).sin(),
                t if t < 6.0 => 47.45,
                _ => 46.45,
            };
            r.tick(t, &sung(t, Some(pitch as f32), -24.0, 0.1), &live);
            ons.extend(r.take_notes().iter().filter(|e| e.panel == 0 && e.velocity > 0).map(|e| (t, e.note)));
        }
        assert_eq!(ons.iter().map(|o| o.1).collect::<Vec<_>>(), [57, 59, 58], "A2, then the steps: {ons:?}");
        assert!(ons[1].0 < 5.1 + 1e-9 && ons[2].0 < 6.1 + 1e-9, "{ons:?}");
    }

    /// An "s" between two sung notes: RIGHT's third gives way to the twelve hiss keys with its noise
    /// on, LEFT and CENTER go to 0 and RIGHT's volume opens. When the "s" ends, the keys go off
    /// first and RIGHT is still a hiss 30 ms later; then its attack, release and SG MOD come back
    /// and the third plays again. An "s" that comes back inside that time starts the keys again.
    /// Seen failing three ways: with the chord left on the switch's panel, the third sounded through
    /// the "s"; with release_ms 0, SG MOD was off on the tick the keys let go; with the ducks out,
    /// LEFT and CENTER stood at CC 100 and 86.
    #[test]
    fn an_s_in_sing_borrows_right_and_gives_it_back() {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        for (cc, v) in [(panel::EM_ATTACK, 70), (panel::EM_RELEASE, 70)] {
            live.set(CcTarget::Panel(2), cc, v);
        }
        let mut k = 0u32;
        let mut step = |r: &mut Runner, s: bool, ticks: u32| {
            for _ in 0..ticks {
                k += 1;
                let t = f64::from(k) / TICK_HZ;
                let i = if s {
                    PolicyInputs { consonant_dbfs: Some(-38.0), hf_centroid_hz: Some(6500.0), ..sung(t, None, -24.0, 0.95) }
                } else {
                    PolicyInputs { consonant_dbfs: Some(-90.0), ..sung(t, Some(48.0), -24.0, 0.1) }
                };
                for w in r.tick(t, &i, &live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
            let of = |p: u8| r.sounding().iter().filter(|n| n.0 == p).map(|n| n.1).collect::<Vec<_>>();
            let right = [panel::SG_MOD_ON, panel::EM_ATTACK, panel::EM_RELEASE].map(|cc| live.get(CcTarget::Panel(2), cc));
            (of(0), of(2), mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc)), right)
        };
        let hiss: Vec<u8> = SING_HISS_KEYS.collect();
        let (root, third, vol, tone) = step(&mut r, false, 60);
        assert_eq!((root, third, tone), (vec![60], vec![76], [0, 70, 70]));
        assert!(vol.iter().all(|&v| v > 70), "{vol:?}");
        let noise = [127, 0, unit_to_cc(SING_HISS_RELEASE)];
        let (root, right, vol, set) = step(&mut r, true, 10);
        assert_eq!((root, right, set), (vec![60], hiss.clone(), noise), "a short \"s\" keeps the root and turns RIGHT");
        assert_eq!([vol[0], vol[1]], [0, 0], "{vol:?}");
        assert!(vol[2] >= unit_to_cc(HISS_VOLUME_MAX) - 2, "{vol:?}");
        // The first tick takes the smoothed level under off_at, and the other three are 30 ms.
        let (_, right, _, set) = step(&mut r, false, 4);
        assert_eq!((right, set), (vec![], noise), "the keys let go on the hiss's own settings");
        let (_, right, ..) = step(&mut r, true, 2);
        assert_eq!(right, hiss, "back within the release, the keys start again");
        let (_, right, vol, set) = step(&mut r, false, 40);
        assert_eq!((right, set), (vec![76], [0, 70, 70]), "the third is back on its own settings");
        assert!(vol.iter().all(|&v| v > 70), "{vol:?}");
    }

    /// A note sung straight: LEFT's and CENTER's MG1 depth stays at step 0 for the first
    /// `SING_STRAIGHT_MS[0]` of the note and stands at `SING_VIBRATO_STEPS` (LEFT 1, CENTER 2, the
    /// smallest that bend the pitch) by `SING_STRAIGHT_MS[1]`. A +/-80 cent vibrato at 5.5 Hz (the median of VocalSet's men)
    /// takes both back to rest within 50 ms,
    /// a straight tone again brings them back, and a move to another note takes them to rest on
    /// the tick the new chord starts. Seen failing with sing mode's vibrato rule left out: LEFT's
    /// depth never left 0.
    #[test]
    fn a_note_sung_straight_takes_on_a_vibrato_and_the_voices_own_takes_it_off() {
        let mut spec = sing_mode(0.0);
        // Sing fills the output bound; the register rule makes room for the probe and moves
        // neither field read here.
        spec.rules.retain(|r| r.id != "register");
        spec.rules.push(rule(json!({"id": "probe", "input": "voice_vibrato_cents", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 127], "to": [0, 1]}, "target": {"field": "expand", "panels": [1]}})));
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let mut live = HardwarePatch::default();
        let rest = [0u8, 0];
        let deep = SING_VIBRATO_STEPS;
        let mut trace: Vec<(u32, [u8; 2], bool)> = Vec::new();
        let mut cents: Vec<Option<f64>> = Vec::new();
        for k in 1..=500u32 {
            let t = f64::from(k) / TICK_HZ;
            let pitch = match k {
                150..250 => 48.0 + 0.8 * (std::f64::consts::TAU * 5.5 * (t - 1.5)).sin(),
                400.. => 50.0,
                _ => 48.0,
            };
            for w in r.tick(t, &sung(t, Some(pitch as f32), -24.0, 0.1), &live) {
                live.set(w.target, w.cc, w.value);
            }
            let started = r.take_notes().iter().any(|e| e.panel == 0 && e.velocity > 0);
            trace.push((k, [0, 1].map(|p| live.get(CcTarget::Panel(p), panel::SG_MOD_MG1)), started));
            let report = r.report();
            let probe = report["rules"].as_array().unwrap().iter().find(|v| v["id"] == "probe").map(|v| v["smoothed"].as_f64());
            cents.push(probe.flatten().filter(|_| report["sung"]["root_key"].is_u64()));
        }
        let at = |k: u32| trace[k as usize - 1].1;
        let first = trace.iter().find(|x| x.2).unwrap().0;
        let deep_from = trace.iter().find(|x| x.1 == deep).map(|x| x.0).unwrap_or(u32::MAX);
        let (lo, hi) = (first + SING_STRAIGHT_MS[0] as u32 / 10, first + SING_STRAIGHT_MS[1] as u32 / 10);
        assert!(trace[..lo as usize - 1].iter().all(|x| x.1[0] == 0), "no vibrato in the first {} ms", SING_STRAIGHT_MS[0]);
        assert!(deep_from <= hi && at(149) == deep, "the note's straight from tick {first}: deep from {deep_from}, {:?} at 1.49 s", at(149));
        assert!((155..250).all(|k| at(k) == rest), "the voice's vibrato: {:?}", trace[149..160].iter().map(|x| x.1).collect::<Vec<_>>());
        assert_eq!(at(399), deep, "straight again");
        let moved = trace[399..].iter().find(|x| x.2).unwrap().0;
        assert_eq!((at(moved - 1), at(moved)), (deep, rest), "the move takes it off on its own tick");
        // voice_vibrato_cents: absent until the note has sounded the window, 0 sung straight, the
        // swing's 160 cents peak to peak once a whole cycle of the vibrato is in the window.
        let window = (SUNG_VIBRATO_WINDOW_S * TICK_HZ).round() as u32;
        assert_eq!(cents[first as usize - 1..(first + window - 1) as usize].iter().flatten().count(), 0, "{:?}", &cents[..40]);
        assert_eq!(cents[140], Some(0.0));
        let swing: Vec<f64> = cents[200..245].iter().map(|c| c.unwrap()).collect();
        assert!(swing.iter().all(|c| (c - 160.0).abs() < 4.0), "{swing:?}");
    }

    /// A sung reading's breath and cepstral peak, tick `k`, as a dark mic gives them: the breath
    /// reads -6 dB throughout, under the 0 dB the old absolute map started from. Plain singing's
    /// cepstral peak cycles 4, 5 and 6 dB (quartiles 4 and 6); breathy singing's reads 0.5, 2.25
    /// interquartile ranges over the plain median.
    fn breath_at(k: u32, breathy: bool) -> (f32, f32) {
        (-6.0, if breathy { 0.51 } else { [4.01, 5.01, 6.01][k as usize % 3] })
    }

    /// A breathy voice takes RIGHT's RESONANCE INT from Sing's 0.85 down to 0.5, and a plain one
    /// brings it back, read against the singer's own: through a dark mic whose breath reading never
    /// rises, the cepstral peak alone moves it. Nothing moves before `SUNG_BREATH_WARMUP` sung
    /// readings; while RIGHT hisses the breath moves nothing, and LEFT's and CENTER's INT, which
    /// the register sets, do not move with it. Sing fits a tick: its outputs within `MAX_OUTPUTS`
    /// and its most CCs per tick within the worker's 35. Seen failing with the rule on
    /// `VoiceAirDb` from 0 to 6 dB, as before: RIGHT's INT stayed at rest on the breathy voice.
    #[test]
    fn a_breathy_voice_flattens_the_thirds_vowel() {
        let p = Policy::new(sing_mode(STAGE_SENSITIVITY_DB)).unwrap();
        assert!(p.outputs() <= MAX_OUTPUTS && p.most_ccs_per_tick() <= 35, "{} outputs, {} CCs a tick", p.outputs(), p.most_ccs_per_tick());
        let mut r = Runner::new(p);
        let mut live = HardwarePatch::default();
        let mut k = 0u32;
        let mut step = |r: &mut Runner, breathy: bool, s: bool, ticks: u32| {
            for _ in 0..ticks {
                k += 1;
                let t = f64::from(k) / TICK_HZ;
                let (air, cpp) = breath_at(k, breathy);
                let i = if s {
                    PolicyInputs { consonant_dbfs: Some(-38.0), hf_centroid_hz: Some(6500.0), ..sung(t, None, -24.0, 0.95) }
                } else {
                    PolicyInputs { consonant_dbfs: Some(-90.0), air_db: Some(air), cpp_db: Some(cpp), ..sung(t, Some(48.0), -24.0, 0.1) }
                };
                for w in r.tick(t, &i, &live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
            [0, 1, 2].map(|p| live.get(CcTarget::Panel(p), panel::RESO_INT))
        };
        let rest = unit_to_cc(SING_AIR_RESO[0]);
        let flat = unit_to_cc(SING_AIR_RESO[1]);
        let early = step(&mut r, true, false, 60);
        assert_ne!(early[2], flat, "a breathy start before the warm-up has nothing to read against");
        let plain = step(&mut r, false, false, 900);
        assert_eq!(plain[2], rest, "plain singing leaves RIGHT's vowel as the setup has it");
        let breathy = step(&mut r, true, false, 150);
        assert_eq!(breathy[2], flat, "breathy singing flattens it");
        assert_eq!([breathy[0], breathy[1]], [plain[0], plain[1]], "LEFT's and CENTER's vowel do not move with the breath");
        assert_eq!(step(&mut r, true, true, 30)[2], flat, "while RIGHT hisses the breath moves nothing");
        assert_eq!(step(&mut r, false, false, 150)[2], rest, "plain singing brings the vowel back");
    }

    /// A sung reading whose share above 2 kHz and breath give an upper-harmonic weight of `weight`
    /// dB (breath at -10 dB).
    fn weighted(t: f64, pitch: Option<f32>, level: f64, weight: f64) -> PolicyInputs {
        let air = -10.0f64;
        let share = 10f64.powf(weight / 10.0) * (1.0 + 10f64.powf(air / 10.0));
        PolicyInputs { air_db: Some(air as f32), ..sung(t, pitch, level as f32, share as f32) }
    }

    /// Run Sing at sensitivity 0 over `ticks` ticks of `at(t)`, and give the span LEFT's and
    /// RIGHT's cutoff crossed over the last quarter, CC, and the slope the run learned.
    fn bright_run(ticks: u32, at: impl Fn(f64) -> PolicyInputs) -> ([u8; 2], f64) {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let mut span = [(u8::MAX, 0u8); 2];
        for k in 1..=ticks {
            let t = f64::from(k) / TICK_HZ;
            // Levels as the live reader gives them, with the trim the run has learned on them.
            let mut i = at(t);
            i.level_dbfs = i.level_dbfs.map(|l| l + r.trim_db());
            for w in r.tick(t, &i, &live) {
                live.set(w.target, w.cc, w.value);
            }
            if k > ticks * 3 / 4 {
                for (s, p) in span.iter_mut().zip([0u8, 2]) {
                    let c = live.get(CcTarget::Panel(p), panel::DLPF_CUTOFF);
                    *s = (s.0.min(c), s.1.max(c));
                }
            }
        }
        (span.map(|(lo, hi)| hi - lo), r.report()["sung"]["bright_slope_db_per_db"].as_f64().unwrap())
    }

    /// Two singers swell through the same levels, -38 to -18 dBFS every 4 s on one note, one whose
    /// upper harmonics rise 1.2 dB per dB of level (VocalSet's swells reached 1.5 at the 90th
    /// percentile) and one whose do not move. After three swells LEFT's and RIGHT's cutoff cross
    /// most of `SING_CUTOFF` on the steep voice's fourth and under half of it on the flat one's,
    /// which the floor of `SUNG_BRIGHT_SLOPES` keeps moving a little; a voice held at one level
    /// holds its cutoff. Seen failing with `bright` and `bright_3` back on the level map: the
    /// flat voice crossed 36 of the 45 CC.
    #[test]
    fn the_cutoff_follows_the_singers_own_brightening() {
        let swell = |slope: f64, depth: f64| {
            bright_run(1600, |t| {
                let level = -28.0 - depth * (std::f64::consts::TAU * t / 4.0).cos();
                weighted(t, Some(48.0), level, -18.0 + slope * (level + 28.0))
            })
        };
        let full = unit_to_cc(SING_CUTOFF[1]) - unit_to_cc(SING_CUTOFF[0]);
        let ((steep, s1), (flat, s0)) = (swell(1.2, 10.0), swell(0.0, 10.0));
        assert!(steep.iter().all(|&s| s >= full * 3 / 4), "the steep voice crosses {steep:?} of {full} CC, slope {s1}");
        assert!(flat.iter().all(|&s| s > 0 && s <= full / 2), "the flat voice crosses {flat:?} of {full} CC, slope {s0}");
        assert_eq!(s0, SUNG_BRIGHT_SLOPES[0], "a voice that does not brighten keeps the floor");
        assert!(swell(1.2, 0.0).0.iter().all(|&s| s <= 1), "a voice at one level holds its cutoff");
    }

    /// A voice that sings C3 softly and C4 20 dB louder, swelling 4 dB either way on each, whose
    /// upper harmonics rise 0.9 dB per dB of level and fall 1.2 dB a semitone at one level
    /// (VocalSet's women fell 1.06 at the 10th percentile): the climb brightens it only 3.6 dB for
    /// its 20 dB. Its slope is learned as 0.9 or near it, not read off the climb. Seen failing
    /// with the key left out of the fit (every reading at key 0): the slope stood at the floor, 0.3.
    #[test]
    fn a_louder_higher_note_is_not_read_as_brightening() {
        let (_, slope) = bright_run(3000, |t| {
            let (high, phase) = ((t / 2.0) as u32 % 2 == 1, t % 2.0);
            if phase > 1.7 {
                return sung(t, None, -90.0, 0.0);
            }
            let (key, base) = if high { (60.0, -18.0) } else { (48.0, -38.0) };
            let level = base + 4.0 * (std::f64::consts::TAU * phase / 1.7).sin();
            weighted(t, Some(key as f32), level, -18.0 + 0.9 * (level + 28.0) - 1.2 * (key - 48.0))
        });
        assert!((0.8..=1.0).contains(&slope), "the slope learned {slope}");
    }

    /// Three swells on C3, C4 and F#4, each 10 dB louder than the one before and each rising
    /// 0.9 dB per dB, whose own brightness does not follow a line in the key (0, +8 and -6 dB),
    /// as f2's messa di voce does not: the slope is learned near 0.9. Seen failing with a plane
    /// through level and key (the fit of the first version): the slope stood at the floor, 0.3.
    #[test]
    fn notes_whose_brightness_does_not_follow_the_key_keep_their_own_slope() {
        let (_, slope) = bright_run(3000, |t| {
            let (note, phase) = ((t / 2.0) as u32 % 3, t % 2.0);
            if phase > 1.7 {
                return sung(t, None, -90.0, 0.0);
            }
            let (key, base, own) = [(48.0, -38.0, 0.0), (60.0, -28.0, 8.0), (66.0, -18.0, -6.0)][note as usize];
            let level = base + 4.0 * (std::f64::consts::TAU * phase / 1.7).sin();
            weighted(t, Some(key as f32), level, -18.0 + 0.9 * (level - base) + own)
        });
        assert!((0.8..=1.0).contains(&slope), "the slope learned {slope}");
    }

    /// Short against held: after a 150 ms note LEFT and CENTER start at once and stop in 40 ms,
    /// sent on the tick the note stops; after a 2 s note they swell and ring again. Before any note
    /// has stopped they keep the setup's. Seen failing with the note's length taken from the note's
    /// start to its stop (the release time added): LEFT's and CENTER's attack went out at 4 and 7 CC,
    /// not 0, and their release at 30, not 25. RIGHT stops short throughout: seen failing with the
    /// setup's release left out, the setup gave RIGHT no release and the patch's stayed.
    #[test]
    fn a_short_note_is_played_short_and_a_held_one_swells() {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let mut k = 0u32;
        let mut sing = |r: &mut Runner, voiced: bool, ticks: u32| {
            let mut sent = Vec::new();
            for _ in 0..ticks {
                k += 1;
                let t = f64::from(k) / TICK_HZ;
                let i = if voiced { sung(t, Some(48.0), -24.0, 0.1) } else { sung(t, None, -90.0, 0.0) };
                for w in r.tick(t, &i, &live) {
                    live.set(w.target, w.cc, w.value);
                    sent.push(w);
                }
            }
            let shape = |p: u8| [panel::EM_ATTACK, panel::EM_RELEASE].map(|cc| live.get(CcTarget::Panel(p), cc));
            (sent, [shape(0), shape(1)], live.get(CcTarget::Panel(2), panel::EM_RELEASE))
        };
        let (sent, _, _) = sing(&mut r, true, 15);
        assert!(!sent.iter().any(|w| [panel::EM_ATTACK, panel::EM_RELEASE].contains(&w.cc)), "nothing before a note has stopped");
        let (_, shape, right) = sing(&mut r, false, 30);
        let short = [unit_to_cc(0.0), unit_to_cc(SING_SHORT_RELEASE)];
        assert_eq!(shape, [short, short], "a 150 ms note is short");
        let untouched = HardwarePatch::default().get(CcTarget::Panel(2), panel::EM_RELEASE);
        assert_eq!(right, untouched, "no rule writes RIGHT's release");
        let setup = sing_mode(0.0).setup.unwrap();
        assert_eq!(setup.panel_3.unwrap().em_release, Some(SING_SHORT_RELEASE), "RIGHT's third stops short: the setup's");
        sing(&mut r, true, 200);
        let (_, shape, right) = sing(&mut r, false, 30);
        let ring = unit_to_cc(SING_RING_RELEASE);
        assert_eq!(shape, [[unit_to_cc(SING_ATTACK[0]), ring], [unit_to_cc(SING_ATTACK[1]), ring]], "a 2 s note swells and rings");
        assert_eq!(right, untouched, "RIGHT's release stays the setup's through a held note");
    }

    /// A consonant burst before a note: LEFT's and CENTER's attack go to 0 before the note starts
    /// and hold there until it stops, then go back to the last note's. A vowel onset, a burst with
    /// no note after it, and a hiss 46 dB under the voice leave the swell. Seen failing three
    /// ways: with the attack on voice_note_ms, the burst's note swelled (CC 32 and 64, not 0);
    /// with the span left out, the hiss set both to 0; with no onset streak needed, the lone burst
    /// before the run's first note set both to 0, and no note had stopped to set them back.
    #[test]
    fn a_consonant_before_a_note_starts_it_at_once() {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        // The setup's swell.
        for (p, a) in [(0, SING_ATTACK[0]), (1, SING_ATTACK[1])] {
            live.set(CcTarget::Panel(p), panel::EM_ATTACK, unit_to_cc(a));
        }
        let mut k = 0u32;
        // (key sounding, LEFT's and CENTER's attack) after each tick.
        let mut run = |r: &mut Runner, i: fn(f64) -> PolicyInputs, ticks: u32| {
            let mut out = Vec::new();
            for _ in 0..ticks {
                k += 1;
                let t = f64::from(k) / TICK_HZ;
                for w in r.tick(t, &i(t), &live) {
                    live.set(w.target, w.cc, w.value);
                }
                out.push((r.sung.key, [0, 1].map(|p| live.get(CcTarget::Panel(p), panel::EM_ATTACK))));
            }
            out
        };
        let vowel: fn(f64) -> PolicyInputs = |t| sung(t, Some(48.0), -24.0, 0.1);
        let silence: fn(f64) -> PolicyInputs = |t| sung(t, None, -90.0, 0.0);
        // A "d" with most of its power low: over the gate the reader floors its consonant level,
        // and only the raw reading shows the burst.
        let burst: fn(f64) -> PolicyInputs =
            |t| PolicyInputs { consonant_dbfs: Some(-100.0), burst_dbfs: Some(-52.0), ..sung(t, None, -50.0, 0.3) };
        let hiss: fn(f64) -> PolicyInputs = |t| PolicyInputs { consonant_dbfs: Some(-70.0), burst_dbfs: Some(-70.0), ..sung(t, None, -70.0, 0.9) };
        let swell = [unit_to_cc(SING_ATTACK[0]), unit_to_cc(SING_ATTACK[1])];
        // At the run's start, with no note stopped yet, the setup's swell stands: a burst with no
        // note after it leaves it there for the first note.
        let first: Vec<_> = [run(&mut r, burst, 2), run(&mut r, silence, 50), run(&mut r, vowel, 200)].concat();
        assert!(first.iter().all(|x| x.1 == swell), "a lone burst before the first note moves nothing: {:?}", first.iter().find(|x| x.1 != swell));
        run(&mut r, silence, 30);
        // A held note, so the next note's attack is the swell.
        run(&mut r, vowel, 200);
        assert_eq!(run(&mut r, silence, 30).last().unwrap().1, swell, "after a held note");
        // A vowel onset.
        let note = run(&mut r, vowel, 200);
        assert!(note.iter().all(|x| x.1 == swell), "a vowel onset swells: {:?}", note.iter().find(|x| x.1 != swell));
        run(&mut r, silence, 30);
        // A burst, a closure, then the voice.
        run(&mut r, burst, 2);
        let before = run(&mut r, silence, 3);
        let note = run(&mut r, vowel, 200);
        let on = note.iter().position(|x| x.0.is_some()).expect("the note starts");
        assert!(on > 0 && note[on - 1].1 == [0, 0], "the attack is 0 before the note starts: {:?}", &note[..=on]);
        assert!(before.iter().all(|x| x.1 == swell), "nothing moves before the voice: {before:?}");
        assert!(note[on..].iter().all(|x| x.1 == [0, 0]), "and holds through the note");
        assert_eq!(run(&mut r, silence, 30).last().unwrap().1, swell, "then the last note's again");
        // A burst with no note after it, then a vowel onset.
        let lone: Vec<_> = [run(&mut r, burst, 2), run(&mut r, silence, 50), run(&mut r, vowel, 200)].concat();
        assert!(lone.iter().all(|x| x.1 == swell), "a lone burst moves nothing: {:?}", lone.iter().find(|x| x.1 != swell));
        run(&mut r, silence, 30);
        // A room's hiss before a vowel onset.
        let hissed: Vec<_> = [run(&mut r, hiss, 10), run(&mut r, vowel, 200)].concat();
        assert!(hissed.iter().all(|x| x.1 == swell), "a hiss under the voice moves nothing: {:?}", hissed.iter().find(|x| x.1 != swell));
    }

    /// The vowel holds over the ceiling: an "ah" sung at MIDI 60 sets LEFT's resonators, and on
    /// MIDI 70, where the formant reading finds the root (466 Hz) and its octave, they stay; back
    /// under the ceiling an "ee" moves them. Seen failing with the hold left out: LEFT's three
    /// resonators went from CC 62, 73 and 93 to 50, 68 and 95 on the high note.
    #[test]
    fn the_vowel_holds_where_the_formants_read_harmonics() {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let mut k = 0u32;
        let mut sing = |r: &mut Runner, pitch: f32, f: [f32; 3], ticks: u32| {
            for _ in 0..ticks {
                k += 1;
                let t = f64::from(k) / TICK_HZ;
                let i = PolicyInputs { f1_hz: Some(f[0]), f2_hz: Some(f[1]), f3_hz: Some(f[2]), ..sung(t, Some(pitch), -24.0, 0.1) };
                for w in r.tick(t, &i, &live) {
                    live.set(w.target, w.cc, w.value);
                }
            }
            [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| live.get(CcTarget::Panel(0), cc))
        };
        let ah = sing(&mut r, 60.0, [750.0, 1200.0, 2600.0], 100);
        let high = sing(&mut r, 70.0, [466.0, 932.0, 2800.0], 100);
        assert_eq!(high, ah, "the vowel holds over the ceiling");
        let ee = sing(&mut r, 64.0, [300.0, 2300.0, 3000.0], 100);
        assert!(ee[0] < ah[0] && ee[1] > ah[1], "under it the vowel moves: {ah:?} to {ee:?}");
    }

    /// One tick of a sung line, as the tests below read it.
    #[derive(Debug, Clone, Copy)]
    struct LineTick {
        t: f64,
        key: Option<i32>,
        tempo: Option<f64>,
        gap: Option<f64>,
        /// LEFT's volume CC as the synth holds it after the tick.
        lead: u8,
    }

    /// Sing a line through `r` from where it stands: `parts` is (pitch, level dBFS, ticks) in turn,
    /// a pitch of None being silence at -90 dBFS. Every CC sent goes into `live`.
    fn sing_line(r: &mut Runner, live: &mut HardwarePatch, parts: &[(Option<f32>, f32, u32)]) -> Vec<LineTick> {
        let mut out = Vec::new();
        for &(pitch, level, ticks) in parts {
            for _ in 0..ticks {
                let t = (r.ticks() + 1) as f64 / TICK_HZ;
                let i = match pitch {
                    Some(_) => sung(t, pitch, level, 0.1),
                    None => sung(t, None, -90.0, 0.0),
                };
                for w in r.tick(t, &i, live) {
                    live.set(w.target, w.cc, w.value);
                }
                let (tempo, gap) = r.sung_timing(t);
                out.push(LineTick { t, key: r.sung.key, tempo, gap, lead: live.get(CcTarget::Mixer, mixer::CH_VOLUME[0]) });
            }
        }
        out
    }

    /// The line's timing as a rule reads it. Notes of 300 ms with 200 ms of silence between: the
    /// second note reads a gap of 200 ms while it sounds, the silence reads as it grows once a
    /// note lets go, and the tempo is 120 bpm from the fourth onset, absent before. A fifth note
    /// after 1.5 s of silence leaves the tempo at 120 (the median of the last three times between
    /// onsets) and reads that gap, and a move inside it counts as an onset with a gap of 0. Seen
    /// failing with the mean of the three in place of the median: 64 bpm at the fifth note.
    #[test]
    fn the_line_has_a_tempo_and_gaps() {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let (note, rest) = ((Some(48.0), -24.0, 30), (None, -90.0, 20));
        let a = sing_line(&mut r, &mut live, &[note, rest, note, rest, note, rest]);
        assert!(a.iter().all(|s| s.tempo.is_none()), "no tempo before the fourth onset");
        assert_eq!(a[60].gap.map(f64::round), Some(200.0), "the second note's gap, read while it sounds");
        let let_go = (1..a.len()).find(|&k| a[k - 1].key.is_some() && a[k].key.is_none()).unwrap();
        assert_eq!(a[let_go].gap.map(f64::round), Some(150.0), "the silence so far once a note lets go, the sung release of 150 ms");
        let b = sing_line(&mut r, &mut live, &[note, (None, -90.0, 150)]);
        let fourth = b.iter().find(|s| s.key.is_some()).unwrap();
        assert_eq!(fourth.tempo.map(f64::round), Some(120.0), "120 bpm at the fourth onset");
        let c = sing_line(&mut r, &mut live, &[(Some(48.0), -24.0, 30), (Some(50.0), -24.0, 30)]);
        let fifth = c.iter().find(|s| s.key.is_some()).unwrap();
        assert_eq!((fifth.tempo.map(f64::round), fifth.gap.map(f64::round)), (Some(120.0), Some(1500.0)), "a phrase's gap leaves the tempo");
        assert_eq!(c.last().unwrap().gap, Some(0.0), "a move has no gap");
        let moved = c.iter().position(|s| s.key == Some(50)).unwrap();
        assert_eq!(r.sung.onsets.last().copied(), Some(c[moved].t), "and counts as an onset");
    }

    /// A 2 s note at the end of a slow line rings (release 0.7), and at the end of a fast one stays
    /// tight: after four notes 300 ms apart (200 bpm) it counts as two beats, 600 ms, and LEFT's
    /// and CENTER's release goes to the knob 600 ms reads on `SING_RING_MS`. Seen failing with the
    /// cap turned into a floor: the release went out at CC 89, the ring's, not 49.
    #[test]
    fn a_held_note_rings_in_a_slow_line_and_stays_tight_in_a_fast_one() {
        let release_after = |gap_ticks: u32| {
            let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
            let mut live = HardwarePatch::default();
            let note = (Some(48.0), -24.0, 15);
            for _ in 0..4 {
                sing_line(&mut r, &mut live, &[note, (None, -90.0, gap_ticks)]);
            }
            sing_line(&mut r, &mut live, &[(Some(48.0), -24.0, 200), (None, -90.0, 20)]);
            [0, 1].map(|p| live.get(CcTarget::Panel(p), panel::EM_RELEASE))
        };
        let t = (600.0 - SING_RING_MS[0]) / (SING_RING_MS[1] - SING_RING_MS[0]);
        let tight = unit_to_cc(SING_SHORT_RELEASE + t * (SING_RING_RELEASE - SING_SHORT_RELEASE));
        assert_eq!(release_after(15), [tight; 2], "a fast line, 300 ms between onsets");
        assert_eq!(release_after(85), [unit_to_cc(SING_RING_RELEASE); 2], "a slow line, 1 s between onsets");
    }

    /// CENTER's and RIGHT's volumes after C3 held 300 ms and then `to` held 400 ms, sung at
    /// -33 dBFS: 9 dB under the loud level a run starts from at sensitivity 0 (the note gate plus
    /// `SUNG_LOUD_OVER_GATE_DB`, -24 dBFS), the bloom map's middle. `via` is a passing note sung on the way
    /// for `via_ticks` first.
    fn bloom_after(to: f32, via: Option<(f32, u32)>) -> ([u8; 2], Option<i32>) {
        let (vol, step, key) = bloom_in(sing_mode(0.0), to, via);
        assert_eq!(key, Some(to.round() as i32), "the line ends on {to}");
        (vol, step)
    }

    /// `bloom_after` through `spec`, with the sung key the line ends on.
    fn bloom_in(spec: PolicySpec, to: f32, via: Option<(f32, u32)>) -> ([u8; 2], Option<i32>, Option<i32>) {
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let mut live = HardwarePatch::default();
        sing_line(&mut r, &mut live, &[(Some(48.0), -33.0, 30)]);
        if let Some((p, ticks)) = via {
            sing_line(&mut r, &mut live, &[(Some(p), -33.0, ticks)]);
        }
        sing_line(&mut r, &mut live, &[(Some(to), -33.0, 40)]);
        ([1, 2].map(|p| live.get(CcTarget::Mixer, mixer::CH_VOLUME[p])), r.sung.line_step, r.sung.key)
    }

    /// C3 and D3 in turn, `ticks` each at -33 dBFS, through Sing with `meter`: per note, the beat
    /// it started on and CENTER's volume at its end.
    fn sing_in_meter(meter: SingMeter, ticks: &[u32]) -> Vec<(Option<u8>, u8)> {
        let spec = stage_mode("sing", 0.0, Singing { meter, ..Default::default() }).unwrap();
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let mut live = HardwarePatch::default();
        let mut out = Vec::new();
        for (i, &n) in ticks.iter().enumerate() {
            let pitch = if i % 2 == 0 { 48.0 } else { 50.0 };
            sing_line(&mut r, &mut live, &[(Some(pitch), -33.0, n)]);
            out.push((r.sung.beat, live.get(CcTarget::Mixer, mixer::CH_VOLUME[1])));
        }
        out
    }

    /// In three at 120 bpm, notes 500 ms apart fall on beats 1, 2, 3, 1, 2, 3, the run's first
    /// note being beat 1, and the D on the second bar's downbeat blooms `SUNG_DOWNBEAT_DB` over
    /// the D on beat 2 (both rise from C, `SUNG_LINE_RISE_DB`). A note that starts 200 ms late,
    /// past the beat window, takes no beat and no accent, and the one after it, back on the grid,
    /// takes its beat. With the meter off nothing is read. Seen failing with the accent left out
    /// of the line lift: the downbeat D stood at CC 56, the D on beat 2 at 57, against 72.
    #[test]
    fn a_note_on_the_downbeat_of_a_meter_the_person_gives_blooms() {
        let three = SingMeter { beats: 3, bpm: 120 };
        let notes = sing_in_meter(three, &[50, 50, 50, 50, 50, 50]);
        let beats: Vec<Option<u8>> = notes.iter().map(|n| n.0).collect();
        assert_eq!(beats, [Some(1), Some(2), Some(3), Some(1), Some(2), Some(3)]);
        let (on_two, on_one) = (notes[1].1, notes[3].1);
        let want = [bloom_cc(SUNG_LINE_RISE_DB as f32), bloom_cc((SUNG_LINE_RISE_DB + SUNG_DOWNBEAT_DB) as f32)];
        assert!(on_two.abs_diff(want[0]) <= 2 && on_one.abs_diff(want[1]) <= 2, "D on beat 2 at CC {on_two}, on beat 1 at {on_one}, want {want:?}");
        // The third note starts 200 ms late (beat 3 at 1.0 s, it at 1.2 s); the fourth at 1.5 s.
        let late = sing_in_meter(three, &[50, 70, 30, 50]);
        assert_eq!(late.iter().map(|n| n.0).collect::<Vec<_>>(), [Some(1), Some(2), None, Some(1)]);
        let off = sing_in_meter(SingMeter::default(), &[50, 50, 50, 50]);
        assert!(off.iter().all(|n| n.0.is_none()) && off[1].1.abs_diff(off[3].1) <= 2, "with the meter off: {off:?}");
    }

    /// In a key the chord snaps to the key's notes, but the line is read from the notes sung. In
    /// C major, C3 to E flat 3 is a minor third sung, a rise and not a leap, though its chord
    /// plays on a note of the key; C3 to B flat 2 is a whole tone down. Seen failing with the
    /// step counted between the snapped keys: E flat, snapped to D, read 2 (the synth read -1 for
    /// the B flat on 2026-12-18), on the code before and with `sung_semitone` returning the key.
    #[test]
    fn the_line_is_read_from_the_notes_sung_not_the_keys_they_snap_to() {
        let c = Singing { key: SingKey { tonic: Tonic::C, scale: SingScale::Major }, ..Default::default() };
        for (to, want, db) in [(51.0, 3, SUNG_LINE_RISE_DB), (46.0, -2, 0.0)] {
            let (vol, step, key) = bloom_in(stage_mode("sing", 0.0, c.clone()).unwrap(), to, None);
            assert_ne!(key, Some(to as i32), "{to} is off the key, so its chord snaps");
            assert_eq!(step, Some(want), "the step sung to {to}");
            let cc = bloom_cc(db as f32);
            assert!(vol.iter().all(|&v| v.abs_diff(cc) <= 2), "C3 to {to}: CENTER and RIGHT at {vol:?}, want CC {cc}");
        }
    }

    /// The bloom map's CC for a line lift of `db` at its middle, 9 dB under the loud level, where
    /// the taper leaves half the lift (`SUNG_LIFT_TAPER_DB`).
    fn bloom_cc(db: f32) -> u8 {
        let under = -9.0;
        let lifted = under + db * (-under / SUNG_LIFT_TAPER_DB as f32);
        unit_to_cc(0.68 * (lifted - SING_BLOOM_DB[0]) / (SING_BLOOM_DB[1] - SING_BLOOM_DB[0]))
    }

    /// The shape of the line blooms CENTER and RIGHT: a note reached by a leap of a major third or
    /// more stands `SUNG_LINE_LEAP_DB` louder on the bloom map than a step at the same level, and
    /// a note above the last stands `SUNG_LINE_RISE_DB` louder, so C up to G gets both, C down to
    /// G2 the leap alone, C up to D the rise alone and C down to B flat neither; sung 9 dB under
    /// the loud level, each lift is half its size (`SUNG_LIFT_TAPER_DB`). LEFT, the lead,
    /// follows the voice alone. Seen failing with the bloom rules reading voice_level_held_dbfs:
    /// C3 to G3 left CENTER and RIGHT at CC 43, not 86 as the whole lift then gave.
    #[test]
    fn a_leap_and_a_rising_line_bloom_the_chord() {
        for (to, db) in [(55.0, SUNG_LINE_LEAP_DB + SUNG_LINE_RISE_DB), (43.0, SUNG_LINE_LEAP_DB), (50.0, SUNG_LINE_RISE_DB), (46.0, 0.0)] {
            let (vol, step) = bloom_after(to, None);
            assert_eq!(step, Some(to as i32 - 48), "the step to {to}");
            let want = bloom_cc(db as f32);
            assert!(vol.iter().all(|&v| v.abs_diff(want) <= 2), "C3 to {to}: CENTER and RIGHT at {vol:?}, want CC {want} ({db} dB)");
        }
    }

    /// A leap sung with a scoop: C3, then a note that passes through F3 for 140 ms on its way down
    /// to E3. E3 is measured from C3, where the line left, not from the F it passed through, and
    /// blooms as a leap up of a major third. Seen failing with `SUNG_LINE_SETTLE_MS` at 0: E3 read
    /// a step down of 1 from the F.
    #[test]
    fn a_note_passed_through_on_a_scoop_is_not_where_the_line_left() {
        let (vol, step) = bloom_after(52.0, Some((53.0, 14)));
        assert_eq!(step, Some(4), "E3 from C3");
        let want = bloom_cc((SUNG_LINE_LEAP_DB + SUNG_LINE_RISE_DB) as f32);
        assert!(vol.iter().all(|&v| v.abs_diff(want) <= 2), "CENTER and RIGHT at {vol:?}, want CC {want}");
    }

    /// The hold, both ends. After a 2 s note LEFT's volume stays where the voice left it through
    /// the 150 ms of the sung release and then as long as LEFT's release runs to -40 dB (the
    /// ring, 0.7 on `curves::EM_RELEASE`), and falls to the voice on the tick that has run out.
    /// A 150 ms note is not held: its volume falls with the voice on the first silent tick. A
    /// note sung inside the hold, softer, ends it on the tick the note starts: the lead rule sends
    /// LEFT's volume from the voice on that tick and not before. An "s" still ducks LEFT
    /// (an_s_in_sing_borrows_right_and_gives_it_back). Seen failing with the hold switched off
    /// (voice_level_held_dbfs read as the plain level): after the 2 s note LEFT's volume left its
    /// top on the first silent tick, 0.14 s before the note-off, against a release of 0.66 s; and
    /// with every note held, short ones too: the 150 ms note fell 40 ms after its note-off, not
    /// with the voice 150 ms before it.
    #[test]
    fn the_chord_rings_on_its_release_then_the_voice_takes_over() {
        let release_s = |knob: f32| curves::EM_RELEASE.forward(f64::from(crate::codec::cc_to_unit(unit_to_cc(knob)))).value / 1000.0;
        let falls = |line: &[LineTick]| {
            // From the note-off to the first tick LEFT is under its top; negative before the note-off.
            let off = line.iter().position(|s| s.key.is_none()).unwrap();
            let drop = line.iter().position(|s| s.lead < 100).unwrap();
            ((line[off].t - line[0].t), line[drop].t - line[off].t)
        };
        assert_eq!(SUNG_HOLD_FROM_MS, f64::from(SING_NOTE_MS[0]), "a note Sing plays short is not held");
        // A held note is held as it lets go, for its release; a short one falls with the voice,
        // on the first silent tick, 150 ms before its note-off.
        for (sung_ticks, knob, want) in [(200u32, SING_RING_RELEASE, release_s(SING_RING_RELEASE)), (15, SING_SHORT_RELEASE, -0.15)] {
            let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
            let mut live = HardwarePatch::default();
            sing_line(&mut r, &mut live, &[(Some(48.0), -24.0, sung_ticks)]);
            assert_eq!(live.get(CcTarget::Mixer, mixer::CH_VOLUME[0]), 100, "LEFT at its top while sung");
            let line = sing_line(&mut r, &mut live, &[(None, -90.0, 150)]);
            let (off, fall) = falls(&line);
            assert!((off - 0.15).abs() < 0.011, "the note lets go 150 ms after the voice: {off}");
            assert_eq!(live.get(CcTarget::Panel(0), panel::EM_RELEASE), unit_to_cc(knob), "LEFT's release for a {sung_ticks}-tick note");
            assert!((fall - want).abs() <= 0.011, "a {sung_ticks}-tick note: LEFT's volume falls {fall} s after the note-off, want {want} s");
            assert_eq!(line.last().unwrap().lead, 0, "and then follows the silence");
        }
        // The next note inside the hold: the volume holds until its onset tick, then reads the
        // voice: -40 dBFS is 16 dB under the -24 this singer sang loud, a third of the way up
        // LEFT's 24 dB map.
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        sing_line(&mut r, &mut live, &[(Some(48.0), -24.0, 200), (None, -90.0, 30)]);
        let line = sing_line(&mut r, &mut live, &[(Some(48.0), -40.0, 10)]);
        let onset = line.iter().position(|s| s.key.is_some()).unwrap();
        assert!(onset > 0 && line[..onset].iter().all(|s| s.lead == 100), "held while the onset builds: {line:?}");
        // Its 5 ms smoothing takes most of the way in one tick, then the rest.
        assert!(line[onset].lead < 100 && (28..=38).contains(&line[onset + 2].lead), "the lead rule reads the voice from the onset tick: {line:?}");
    }

    /// Sing with FINE following the voice: a pitch 30 cents under its note sends FINE 30 cents down; a
    /// vibrato moves it both ways; and when the note moves from C to D flat, the new note leaves with
    /// its own bend, 20 cents under, on the same tick. A pitch read an octave low bends as the sung
    /// one does, and a leap of a fourth sends nothing.
    /// Seen failing with the bend read against the tick before's note: the D flat left without it;
    /// and with the octave left in: nothing sent over the glitch.
    #[test]
    fn a_bend_follows_the_voice_and_changes_with_the_note() {
        let mut spec = sing_mode(0.0);
        spec.rules = vec![rule(json!({"id": "bend", "input": "voice_pitch_off_cents", "smoothing_ms": 0, "max_rate_hz": 100,
            "map": {"kind": "linear", "from": [-100, 100], "to": [-100, 100]}, "target": {"field": "fine_cents", "panels": [1]}}))];
        let mut alone = spec.clone();
        alone.sung_notes = None;
        assert!(Policy::new(alone).unwrap_err().contains("needs sung_notes"));
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let live = HardwarePatch::default();
        let cents = |w: &[Write]| w.iter().find(|w| w.cc == panel::SG_FINE).map(|w| (f64::from(w.value) - 64.0) * 100.0 / 64.0);
        let mut seen: Vec<(u32, f64)> = Vec::new();
        let mut on = None;
        for k in 1..120u32 {
            let t = f64::from(k) / TICK_HZ;
            let pitch = match k {
                0..40 => 47.7,
                40..60 => 48.0 + 0.4 * (t * 5.5 * std::f64::consts::TAU).sin() as f32,
                60..65 => 36.2,
                65..70 => 48.2,
                70..75 => 53.0,
                _ => 48.8,
            };
            let w = r.tick(t, &sung(t, Some(pitch), -30.0, 0.1), &live);
            seen.extend(cents(&w).map(|c| (k, c)));
            if k >= 75 && r.take_notes().iter().any(|e| e.velocity > 0 && e.panel == 0) {
                on = Some(k);
            }
        }
        let at = |a: u32, b: u32| seen.iter().filter(|s| (a..b).contains(&s.0)).map(|s| s.1).collect::<Vec<f64>>();
        assert!((at(1, 40)[0] + 30.0).abs() < 2.0 && at(1, 40).len() == 1, "{seen:?}");
        let vib = at(40, 60);
        assert!(vib.iter().any(|&c| c > 30.0) && vib.iter().any(|&c| c < -30.0), "{vib:?}");
        assert!(at(60, 61).first().is_some_and(|c| (c - 20.0).abs() < 2.0), "read an octave low, the bend still follows: {seen:?}");
        assert!(at(70, 75).is_empty(), "a leap bends nothing until its note sounds: {seen:?}");
        let on = on.expect("the note moves");
        assert!(at(on, on + 1).first().is_some_and(|c| (c + 20.0).abs() < 2.0), "the new note's bend leaves with it at tick {on}: {seen:?}");
    }

    /// Sung up an octave, 30 cents sharp on both notes, with the bend smoothed 10 ms: the bend stays
    /// at 30 cents through the wait and the move. Seen failing with the smoothing left in the old
    /// octave: the new note left 100 cents flat.
    #[test]
    fn an_octave_leap_keeps_the_bend() {
        let mut r = Runner::new(Policy::new(sing_mode(0.0)).unwrap());
        let mut live = HardwarePatch::default();
        let (mut fines, mut moved) = (Vec::new(), false);
        for k in 1..80u32 {
            let t = f64::from(k) / TICK_HZ;
            for w in r.tick(t, &sung(t, Some(if k < 40 { 48.3 } else { 60.3 }), -30.0, 0.1), &live) {
                live.set(w.target, w.cc, w.value);
            }
            moved |= r.take_notes().iter().any(|e| k >= 40 && e.velocity > 0);
            if k >= 20 {
                fines.push((f64::from(live.get(CcTarget::Panel(0), panel::SG_FINE)) - 64.0) * 100.0 / 64.0);
            }
        }
        assert!(moved && fines.iter().all(|c| (c - 30.0).abs() < 3.0), "{fines:?}");
    }

    /// Sing in C major, then A minor: every note of the key gets its own chord, read off what
    /// sounds, and each voice is pure over the root by pots and FINE together, the chorus left out.
    /// B, whose fifth is diminished, sounds G major. Seen failing with `tuning` at 0: D's third
    /// stood 29.3 cents flat.
    #[test]
    fn sing_in_a_key_gives_each_note_its_own_pure_chord() {
        for (tonic, scale, wanted) in [
            (Tonic::C, SingScale::Major, ["C major", "D minor", "E minor", "F major", "G major", "A minor", "G major"]),
            (Tonic::A, SingScale::Minor, ["A minor", "G major", "C major", "D minor", "E minor", "F major", "G major"]),
        ] {
            let key = SingKey { tonic, scale };
            let notes: Vec<i32> = (0..12).map(|n| 48 + tonic as i32 + n).filter(|&n| key.third_and_fifth(n).is_some()).collect();
            for (&n, chord) in notes.iter().zip(wanted) {
                let spec = stage_mode("sing", 0.0, Singing { key, ..Default::default() }).unwrap();
                let detune = spec.panel_detune_cents.unwrap();
                let mut r = Runner::new(Policy::new(spec).unwrap());
                let mut live = HardwarePatch::default();
                for k in 1..40u32 {
                    let t = f64::from(k) / TICK_HZ;
                    for w in r.tick(t, &sung(t, Some(n as f32), -30.0, 0.1), &live) {
                        live.set(w.target, w.cc, w.value);
                    }
                }
                assert_eq!(r.report()["sung"]["chord"], *chord, "{key:?} {n}");
                // Pitch of each panel over the sung note, cents.
                let cents: [f64; 3] = std::array::from_fn(|p| {
                    let note = r.sounding().iter().find(|s| usize::from(s.0) == p).unwrap().1;
                    let fine = (f64::from(live.get(CcTarget::Panel(p as u8), panel::SG_FINE)) - 64.0) * 100.0 / 64.0;
                    f64::from(i32::from(note) - n - 12) * 100.0 + f64::from(detune[p]) + fine - f64::from(SING_CHORUS_CENTS[p])
                });
                let over = |ratio: f64| 1200.0 * ratio.log2();
                let pure = match chord {
                    _ if key.third_and_fifth(n).unwrap().1 == 6 => [over(8.0 / 5.0), over(12.0 / 5.0)],
                    c if c.ends_with("minor") => [over(3.0 / 2.0), over(12.0 / 5.0)],
                    _ => [over(3.0 / 2.0), over(5.0 / 2.0)],
                };
                // One of FINE's steps is 1.6 cents, and the rule leaves up to one unsent.
                assert!(cents[0].abs() < 2.4 && (cents[1] - pure[0]).abs() < 2.4 && (cents[2] - pure[1]).abs() < 2.4, "{chord} on {n}: {cents:?}, pure {pure:?}");
            }
        }
    }

    /// Corrected, a note held 40 cents flat sounds on the note on all three panels, a slide up to
    /// the next note of the key bends nothing and its chord starts in tune, and a vibrato still
    /// comes through. As sung, the same flat note sounds flat. Seen failing with the runner's
    /// corrected reading switched off (the flat note read 39 cents flat) and with the smoothing
    /// left running over the move (the new chord started off its note).
    #[test]
    fn corrected_sing_plays_the_note_and_keeps_the_vibrato() {
        let key = SingKey { tonic: Tonic::C, scale: SingScale::Major };
        // FINE on each panel less its chorus and chord tuning, cents, at every tick from 0.3 s.
        let bends = |pitch: SingPitch, sing: &dyn Fn(f64) -> f64| {
            let spec = stage_mode("sing", 0.0, Singing { pitch, key, ..Default::default() }).unwrap();
            let mut r = Runner::new(Policy::new(spec).unwrap());
            let mut live = HardwarePatch::default();
            let mut out: Vec<(f64, [f64; 3], Option<i32>)> = Vec::new();
            for k in 1..=300u32 {
                let t = f64::from(k) / TICK_HZ;
                for w in r.tick(t, &sung(t, Some(sing(t) as f32), -30.0, 0.1), &live) {
                    live.set(w.target, w.cc, w.value);
                }
                r.take_notes();
                let s = r.policy.sung.as_ref().unwrap();
                let fine: [f64; 3] = std::array::from_fn(|p| {
                    let cc = f64::from(live.get(CcTarget::Panel(p as u8), panel::SG_FINE));
                    (cc - 64.0) * 100.0 / 64.0 - f64::from(SING_CHORUS_CENTS[p]) - r.sung.key.map_or(0.0, |n| s.tuning(n, p))
                });
                if t > 0.3 {
                    out.push((t, fine, r.sung.key));
                }
            }
            out
        };
        // One of FINE's steps is 1.6 cents, and the rule leaves up to one unsent.
        let near = |x: f64, want: f64| (x - want).abs() < 2.4;
        let flat = |_: f64| 59.6;
        for (t, f, _) in bends(SingPitch::Corrected, &flat) {
            assert!(f.iter().all(|&x| near(x, 0.0)), "corrected at {t:.2} s: {f:?}");
        }
        assert!(bends(SingPitch::Sung, &flat).iter().all(|b| near(b.1[0], -40.0)), "as sung it stays flat");
        // C to D over 1 s, from 1 s on.
        let slide = |t: f64| 60.0 + 2.0 * (t - 1.0).clamp(0.0, 1.0);
        let slid = bends(SingPitch::Corrected, &slide);
        for (t, f, _) in &slid {
            assert!(f.iter().all(|&x| near(x, 0.0)), "the slide at {t:.2} s: {f:?}");
        }
        assert_eq!((slid[0].2, slid.last().unwrap().2), (Some(60), Some(62)), "the chord went from C to D");
        let vibrato = |t: f64| 60.0 + 0.5 * (std::f64::consts::TAU * 5.5 * t).sin();
        let waved: Vec<f64> = bends(SingPitch::Corrected, &vibrato).iter().filter(|b| b.0 > 1.0).map(|b| b.1[0]).collect();
        let (lo, hi) = waved.iter().fold((f64::MAX, f64::MIN), |(l, h), &x| (l.min(x), h.max(x)));
        assert!(lo < -30.0 && hi > 30.0, "the vibrato of +/-50 cents reads {lo:.0} to {hi:.0}");
    }

    /// In C major a slide from C through D flat to D bends the C chord up and strikes D once, and a
    /// vibrato a quarter tone either side of D flat trades nothing. With no key the same slide
    /// strikes D flat. Seen failing with a key's notes left as any other is: D and C in turn.
    #[test]
    fn in_a_key_the_notes_between_bend_the_chord() {
        let ons = |key: SingKey, pitch: &dyn Fn(f64) -> f64| {
            let mut r = Runner::new(Policy::new(stage_mode("sing", 0.0, Singing { key, ..Default::default() }).unwrap()).unwrap());
            let live = HardwarePatch::default();
            let mut on = Vec::new();
            for k in 1..200u32 {
                let t = f64::from(k) / TICK_HZ;
                r.tick(t, &sung(t, Some(pitch(t) as f32), -30.0, 0.1), &live);
                on.extend(r.take_notes().iter().filter(|e| e.velocity > 0 && e.panel == 0).map(|e| e.note));
            }
            on
        };
        let c = SingKey { tonic: Tonic::C, scale: SingScale::Major };
        let slide = |t: f64| 48.0 + 2.0 * ((t - 0.4) / 0.8).clamp(0.0, 1.0);
        assert_eq!(ons(c, &slide), [60, 62]);
        assert_eq!(ons(SingKey::default(), &slide), [60, 61, 62]);
        let wavering = |t: f64| if t < 0.4 { 48.0 } else { 49.0 + 0.15 * (t * 2.0 * std::f64::consts::TAU).sin() };
        assert_eq!(ons(c, &wavering), [60]);
    }

    /// Sing `tune` as (MIDI pitch, seconds) from `t`, each note followed by 150 ms of silence, and
    /// return per note the chord reported while it sounded and the key found as it ended.
    fn sing_tune(r: &mut Runner, tune: &[(f64, f64)], t: &mut f64) -> Vec<(Value, Option<SingKey>)> {
        let live = HardwarePatch::default();
        let mut out = Vec::new();
        for &(pitch, secs) in tune {
            let mut chord = Value::Null;
            for (on, len) in [(true, secs), (false, 0.15)] {
                let end = *t + len;
                while *t < end - 1e-9 {
                    *t += 1.0 / TICK_HZ;
                    r.tick(*t, &sung(*t, on.then_some(pitch as f32), -30.0, 0.1), &live);
                    r.take_notes();
                    if on && chord.is_null() {
                        chord = r.report()["sung"]["chord"].clone();
                    }
                }
            }
            out.push((chord, r.found_key().map(|f| f.0)));
        }
        out
    }

    /// A line in C major and one in A minor (with its raised G sharp), each also a tone higher,
    /// sung under an auto key: the first `AUTO_KEY_MIN_NOTES` - 1 notes play as with no key (no
    /// chord named), the key is found by the end with no other key named on the way, and the
    /// report names it. Seen failing with `note_ended` never taking a key (none found), and with
    /// `AUTO_KEY_MIN_NOTES` at 1 (C major named as the fifth note ended).
    #[test]
    fn an_auto_key_finds_major_and_minor_and_plays_no_key_until_then() {
        let major = [(60.0, 0.6), (62.0, 0.3), (64.0, 0.3), (65.0, 0.3), (67.0, 0.6), (69.0, 0.3), (67.0, 0.3), (64.0, 0.3), (65.0, 0.3), (62.0, 0.3), (59.0, 0.3), (60.0, 0.9), (64.0, 0.3), (67.0, 0.3), (72.0, 0.6), (67.0, 0.3), (60.0, 0.9)];
        let minor = [(57.0, 0.6), (59.0, 0.3), (60.0, 0.3), (62.0, 0.3), (64.0, 0.6), (65.0, 0.3), (64.0, 0.3), (60.0, 0.3), (62.0, 0.3), (59.0, 0.3), (56.0, 0.3), (57.0, 0.9), (60.0, 0.3), (64.0, 0.3), (69.0, 0.6), (64.0, 0.3), (57.0, 0.9)];
        let auto = SingKey { scale: SingScale::Auto, ..Default::default() };
        for (tune, up, want) in [
            (&major, 0.0, SingKey { tonic: Tonic::C, scale: SingScale::Major }),
            (&major, 2.0, SingKey { tonic: Tonic::D, scale: SingScale::Major }),
            (&minor, 0.0, SingKey { tonic: Tonic::A, scale: SingScale::Minor }),
            (&minor, 2.0, SingKey { tonic: Tonic::B, scale: SingScale::Minor }),
        ] {
            let tune: Vec<(f64, f64)> = tune.iter().map(|&(p, s)| (p + up - 12.0, s)).collect();
            let mut r = Runner::new(Policy::new(stage_mode("sing", 0.0, Singing { key: auto, ..Default::default() }).unwrap()).unwrap());
            let heard = sing_tune(&mut r, &tune, &mut 0.0);
            let early = &heard[..AUTO_KEY_MIN_NOTES as usize - 1];
            assert!(early.iter().all(|(c, k)| c.is_null() && k.is_none()), "{want:?}: {early:?}");
            assert_eq!(heard.last().unwrap().1, Some(want), "{heard:?}");
            assert!(heard.iter().all(|h| h.1.is_none() || h.1 == Some(want)), "{want:?} named another key first: {heard:?}");
            assert_eq!(r.report()["sung"]["key_found"], want.label());
            assert_eq!(r.report()["sung"]["key"], "auto");
        }
    }

    /// Sing `tune` as (semitones from `tonic`, beats) twice through at `beat` seconds a beat, the
    /// n-th note `offsets[n % len]` semitones off, and return the keys named in order.
    fn keys_named(tune: &[(f64, f64)], tonic: f64, beat: f64, offsets: &[f64]) -> Vec<SingKey> {
        let auto = Singing { key: SingKey { scale: SingScale::Auto, ..Default::default() }, ..Default::default() };
        let mut r = Runner::new(Policy::new(stage_mode("sing", 0.0, auto).unwrap()).unwrap());
        let line: Vec<(f64, f64)> = tune.iter().chain(tune).enumerate().map(|(i, &(s, b))| (tonic + s + offsets[i % offsets.len()], b * beat)).collect();
        let heard = sing_tune(&mut r, &line, &mut 0.0);
        heard.iter().filter_map(|h| h.1).fold(Vec::new(), |mut v, k| {
            if v.last() != Some(&k) {
                v.push(k);
            }
            v
        })
    }

    /// Beethoven's "Ode to Joy" in D major, sung in tune: its notes alone correlate best with F
    /// sharp minor for a stretch (the minor key on the third, the commonest miss over VocalSet's
    /// songs), but its lowest settled note is the A below the tonic, which counts for D, and D
    /// major is the only key named. Seen failing with the lowest note left out of the score under
    /// Krumhansl and Kessler's profiles: D major, then F sharp minor, then D major. Under
    /// Temperley's it passes without that cue, which the next test needs.
    #[test]
    fn an_auto_key_holds_a_major_melody_against_the_minor_on_its_third() {
        let ode = [
            (4.0, 1.0), (4.0, 1.0), (5.0, 1.0), (7.0, 1.0), (7.0, 1.0), (5.0, 1.0), (4.0, 1.0), (2.0, 1.0), (0.0, 1.0), (0.0, 1.0), (2.0, 1.0), (4.0, 1.0), (4.0, 1.5), (2.0, 0.5), (2.0, 2.0),
            (4.0, 1.0), (4.0, 1.0), (5.0, 1.0), (7.0, 1.0), (7.0, 1.0), (5.0, 1.0), (4.0, 1.0), (2.0, 1.0), (0.0, 1.0), (0.0, 1.0), (2.0, 1.0), (4.0, 1.0), (2.0, 1.5), (0.0, 0.5), (0.0, 2.0),
            (2.0, 1.0), (2.0, 1.0), (4.0, 1.0), (0.0, 1.0), (2.0, 1.0), (4.0, 0.5), (5.0, 0.5), (4.0, 1.0), (0.0, 1.0), (2.0, 1.0), (4.0, 0.5), (5.0, 0.5), (4.0, 1.0), (2.0, 1.0), (0.0, 1.0), (2.0, 1.0), (-5.0, 2.0),
        ];
        assert_eq!(keys_named(&ode, 50.0, 0.4, &[0.0]), [SingKey { tonic: Tonic::D, scale: SingScale::Major }]);
    }

    /// A natural minor line in D, whose notes are F major's too: its lowest settled note is the D,
    /// and D minor is the only key named. Seen failing with the lowest note left out of the score
    /// (`AUTO_KEY_LOW_TONIC` and `AUTO_KEY_LOW_FIFTH` at 0): F major, then D minor.
    #[test]
    fn an_auto_key_tells_a_minor_line_from_its_relative_major() {
        let line = [
            (0.0, 1.0), (3.0, 1.0), (7.0, 2.0), (8.0, 1.0), (7.0, 1.0), (5.0, 1.0), (3.0, 1.0), (5.0, 2.0), (2.0, 1.0), (5.0, 1.0), (3.0, 2.0), (10.0, 1.0),
            (8.0, 1.0), (7.0, 2.0), (5.0, 1.0), (3.0, 1.0), (2.0, 1.0), (0.0, 3.0),
        ];
        assert_eq!(keys_named(&line, 50.0, 0.4, &[0.0]), [SingKey { tonic: Tonic::D, scale: SingScale::Minor }]);
    }

    /// "Mary Had a Little Lamb" in D major: all but 3 of its 26 notes are the second, third and
    /// fifth degrees, which lie in F sharp minor and A major as well, and D is the only key named.
    /// Seen failing with Krumhansl and Kessler's probe-tone ratings for the profiles and the lowest
    /// note's cue at 0.1 and 0.05: F sharp minor and no other.
    #[test]
    fn an_auto_key_hears_the_tonic_of_a_tune_that_leans_on_its_third() {
        let mary = [
            (4.0, 1.5), (2.0, 0.5), (0.0, 1.0), (2.0, 1.0), (4.0, 1.0), (4.0, 1.0), (4.0, 2.0), (2.0, 1.0), (2.0, 1.0), (2.0, 2.0), (4.0, 1.0), (7.0, 1.0), (7.0, 2.0),
            (4.0, 1.5), (2.0, 0.5), (0.0, 1.0), (2.0, 1.0), (4.0, 1.0), (4.0, 1.0), (4.0, 1.0), (4.0, 1.0), (2.0, 1.0), (2.0, 1.0), (4.0, 1.0), (2.0, 1.0), (0.0, 4.0),
        ];
        assert_eq!(keys_named(&mary, 50.0, 0.4, &[0.0]), [SingKey { tonic: Tonic::D, scale: SingScale::Major }]);
    }

    /// A natural minor line in A (no G sharp to give it away) sung sharp, its notes 30, 45 and 60
    /// cents over A440 in turn, as an unaccompanied singer can sit: rounded to A440 the 60 cent
    /// notes land a semitone up; rounded against the singer's own centre they do not, and A minor
    /// is the only key named. Seen failing with each note rounded to A440: A major, then A minor.
    #[test]
    fn an_auto_key_rounds_a_singer_against_their_own_tuning() {
        let line = [
            (0.0, 2.0), (2.0, 1.0), (3.0, 1.0), (5.0, 2.0), (7.0, 2.0), (8.0, 1.0), (7.0, 1.0), (5.0, 1.0), (3.0, 1.0), (2.0, 2.0),
            (3.0, 1.0), (5.0, 1.0), (7.0, 2.0), (5.0, 1.0), (3.0, 1.0), (2.0, 2.0), (0.0, 4.0),
            (7.0, 2.0), (8.0, 1.0), (10.0, 1.0), (12.0, 2.0), (10.0, 1.0), (8.0, 1.0), (7.0, 2.0), (5.0, 1.0), (3.0, 1.0), (2.0, 2.0),
            (3.0, 1.0), (2.0, 1.0), (-2.0, 1.0), (2.0, 1.0), (0.0, 4.0),
        ];
        assert_eq!(keys_named(&line, 45.0, 0.3, &[0.30, 0.45, 0.60]), [SingKey { tonic: Tonic::A, scale: SingScale::Minor }]);
    }

    /// Locked in C major, a line that moves to E major: the key goes straight from C to E, with no
    /// key between, and every chord named after the change is one of E major's. A phrase in F
    /// sharp major sung in the middle of a C major line does not move it. Seen failing with the
    /// short memory's agreement taken out: C major, then E minor, then E major.
    #[test]
    fn an_auto_key_moves_to_a_new_key_with_no_key_between() {
        let c_line = [(60.0, 0.6), (64.0, 0.3), (67.0, 0.3), (65.0, 0.3), (62.0, 0.3), (59.0, 0.3), (60.0, 0.6), (67.0, 0.3), (69.0, 0.3), (65.0, 0.3), (64.0, 0.3), (62.0, 0.3), (60.0, 0.9)];
        let e_line: Vec<(f64, f64)> = c_line.iter().map(|&(p, s)| (p + 4.0, s)).collect();
        let fs_phrase: Vec<(f64, f64)> = c_line[..5].iter().map(|&(p, s)| (p + 6.0, s)).collect();
        let auto = Singing { key: SingKey { scale: SingScale::Auto, ..Default::default() }, ..Default::default() };
        let c = SingKey { tonic: Tonic::C, scale: SingScale::Major };
        let e = SingKey { tonic: Tonic::E, scale: SingScale::Major };

        let mut r = Runner::new(Policy::new(stage_mode("sing", 0.0, auto).unwrap()).unwrap());
        let mut t = 0.0;
        let mut heard = sing_tune(&mut r, &[c_line.as_slice(), &c_line].concat(), &mut t);
        assert_eq!(heard.last().unwrap().1, Some(c));
        heard = sing_tune(&mut r, &[fs_phrase.as_slice(), &c_line].concat(), &mut t);
        assert!(heard.iter().all(|h| h.1 == Some(c)), "{heard:?}");
        let mut moved = Vec::new();
        for _ in 0..12 {
            moved.extend(sing_tune(&mut r, &e_line, &mut t));
        }
        let keys: Vec<Option<SingKey>> = moved.iter().map(|h| h.1).fold(Vec::new(), |mut v, k| {
            if v.last() != Some(&k) {
                v.push(k);
            }
            v
        });
        assert_eq!(keys, [Some(c), Some(e)], "{moved:?}");
        let at = moved.iter().position(|h| h.1 == Some(e)).unwrap();
        let e_chords = ["E major", "F# minor", "Ab minor", "A major", "B major", "Db minor"];
        let after: Vec<&Value> = moved[at + 1..].iter().map(|h| &h.0).collect();
        assert!(after.iter().all(|c| e_chords.iter().any(|w| c == w)), "{after:?}");
    }

    /// Locked in C major, a line in G major sung note by note: G is taken only at a note end where
    /// it has led the long memory by `AUTO_KEY_LEAD`, and been best in the short one, for the
    /// third note end in a row, scored here from the finder's own memories. Seen failing with the
    /// hold at one note (taken at the first such note end) and with the lead at 0 (taken where G
    /// led by 0.045).
    #[test]
    fn an_auto_key_takes_a_new_key_only_after_a_clear_lead_held_three_notes() {
        let mut f = KeyFinder::default();
        let sing = |f: &mut KeyFinder, pc: i32| {
            for _ in 0..30 {
                f.hear(60 + pc, f64::from(60 + pc));
            }
            f.note_ended();
        };
        for _ in 0..3 {
            for pc in [0, 2, 4, 5, 7, 9, 11, 7, 4, 0] {
                sing(&mut f, pc);
            }
        }
        let c = SingKey { tonic: Tonic::C, scale: SingScale::Major };
        let g = SingKey { tonic: Tonic::G, scale: SingScale::Major };
        assert_eq!(f.found, Some(c));
        let (mut streak, mut leads) = (0, Vec::new());
        for _ in 0..12 {
            for pc in [7, 9, 11, 0, 2, 4, 6, 2, 11, 7] {
                let before = f.found;
                sing(&mut f, pc);
                let long = key_scores(&f.weight, f.lowest());
                let short = key_scores(&f.recent, f.lowest());
                let lead = long[0].1 - long[1].1;
                let g_leads = long[0].0 == g && short[0].0 == g && lead >= AUTO_KEY_LEAD;
                streak = if g_leads { streak + 1 } else { 0 };
                if long[0].0 == g {
                    leads.push(lead);
                }
                if before != f.found {
                    assert_eq!(f.found, Some(g));
                    assert!(streak >= 3, "G taken after {streak} note ends of a clear lead; its leads {leads:?}");
                    return;
                }
            }
        }
        panic!("G major never taken; its leads {leads:?}");
    }

    /// Steady moves a chord 90 ms after the pitch has left it (its 80 ms, then the median of its
    /// vibrato window crossing) and lets it go 150 ms after the voice; Quick does both in 40. Seen
    /// failing with the two swapped in `sing_with`.
    #[test]
    fn steady_and_quick_chords_differ_in_how_soon_they_move_and_stop() {
        let times = |chords: SingChords| {
            let mut r = Runner::new(Policy::new(stage_mode("sing", 0.0, chords).unwrap()).unwrap());
            let live = HardwarePatch::default();
            let (mut moved, mut off) = (0, 0);
            for k in 1..120u32 {
                let t = f64::from(k) / TICK_HZ;
                r.tick(t, &sung(t, (k < 80).then_some(if k < 40 { 48.0 } else { 50.0 }), -30.0, 0.1), &live);
                let notes = r.take_notes();
                if k >= 40 && notes.iter().any(|e| e.velocity > 0) {
                    moved = (k - 40) * 10;
                }
                if k >= 80 && r.sounding().is_empty() && off == 0 {
                    off = (k - 79) * 10;
                }
            }
            (moved, off)
        };
        assert_eq!(times(SingChords::Steady), (90, 150));
        assert_eq!(times(SingChords::Quick), (40, 40));
    }

    fn pitch_runner() -> Runner {
        let mut spec = spec_of(vec![idle_rule()]);
        spec.sung_notes = Some(SungNotes {
            voices: vec![SungVoice { panel: 1, semitones: 0 }],
            onset_ms: Some(15.),
            change_ms: Some(20.),
            change_cents: Some(150.),
            release_ms: Some(40.),
            centre_ms: Some(0.),
            ornament_ms: Some(0.),
            ..listening(0.)
        });
        Runner::new(Policy::new(spec).unwrap())
    }

    // A real control dispatch with a batch of source observations. The main
    // read deliberately still sees pitch 60 when no observer point is fresh.
    fn dispatch_pitch(r: &mut Runner, host_ms: u32, start: u64, pitches: &[Option<f32>], gap: bool) -> Vec<(u8, bool)> {
        let points: Vec<_> = pitches.iter().enumerate().map(|(i, &midi)| PitchPoint {
            step_5ms: start + i as u64,
            level_dbfs: if midi.is_some() { -16. } else { -90. },
            midi,
            hf_share: Some(0.1),
        }).collect();
        let sees = crate::run_mixer::RunSees { limits: [127; 3], asked: HardwarePatch::default(), sounds: HardwarePatch::default(), set: [127; 3], loaded: 0 };
        let t = f64::from(host_ms) / 1000.;
        let pitch = pitches.last().copied().unwrap_or(Some(60.));
        let inputs = sung(t, pitch, if pitch.is_some() { -16. } else { -90. }, 0.1);
        let ticks = r.ticks;
        r.tick_in_run_with_pitch(t, &inputs, &sees, Some(PitchBatch { points: &points, gap }));
        assert_eq!(r.ticks, ticks + 1);
        r.take_notes().into_iter().map(|ev| {
            assert_eq!(ev.panel, 0);
            (ev.note, ev.velocity > 0)
        }).collect()
    }

    #[test]
    fn replay_fall_requires_a_settled_note_and_a_fresh_agreeing_dispatch() {
        let run = |step: Option<u64>, live: Option<f32>, level, last, held, gap| {
            let mut r = pitch_runner();
            for i in 0..held {
                let _ = dispatch_pitch(&mut r, 520 + 10 * i, 103 + 2 * u64::from(i), &[Some(60.); 2], false);
            }
            let first = 103 + 2 * u64::from(held);
            let t = (first + 3) as f64 / 200.;
            let mut inputs = sung(t, live, level, 0.1);
            inputs.replay_fall_step = step.map(|offset: u64| first + offset);
            let mut points = [58.4, 58.3, 58.1, 57.8].map(|midi| PitchPoint {
                step_5ms: first, level_dbfs: -18., midi: Some(midi), hf_share: Some(0.1),
            });
            for (i, p) in points.iter_mut().enumerate() { p.step_5ms += i as u64; }
            points[3].midi = last;
            r.tick_with_pitch(t, &inputs, &HardwarePatch::default(), Some(PitchBatch { points: &points, gap }));
            (r.sung_key(), r.replay_falls(), r.take_notes().len())
        };
        let stayed = (Some(60), 0, 0);
        let pitch = Some(57.8);
        assert_eq!(run(None, pitch, -16., pitch, 12, false), stayed);
        assert_eq!(run(Some(2), pitch, -16., pitch, 12, false), (Some(58), 1, 2));
        assert_eq!(run(Some(2), pitch, -16., pitch, 5, false), stayed);
        assert_eq!(run(Some(2), pitch, -16., None, 12, false), stayed);
        assert_eq!(run(Some(2), None, -16., pitch, 12, false), stayed);
        assert_eq!(run(Some(2), Some(57.4), -16., pitch, 12, false), stayed);
        assert_eq!(run(Some(2), pitch, -90., pitch, 12, false), stayed);
        assert_eq!(run(Some(2), pitch, -16., pitch, 12, true), stayed);
        assert_eq!(run(Some(1), pitch, -16., pitch, 12, false), stayed);
    }

    #[test]
    fn a_descending_onset_can_cross_the_next_key_after_the_wait() {
        // Both mature windows round entirely to 55, but the slide is
        // still wider than 50 cents. Confirming 55 now would also mask
        // the 54 that follows, inside the change hysteresis.
        for split in [false, true] {
            let mut r = pitch_runner();
            let falling = [55.60, 55.45, 55.23, 54.89, 54.71].map(Some);
            if split {
                assert!(dispatch_pitch(&mut r, 520, 101, &falling[..4], false).is_empty());
                assert!(dispatch_pitch(&mut r, 525, 105, &falling[4..], false).is_empty());
            } else {
                assert!(dispatch_pitch(&mut r, 525, 101, &falling, false).is_empty());
            }
            let pending = r.pending_sung_onset().unwrap();
            assert!(pending.wait_met && pending.spread_semitones > SUNG_ONSET_SPREAD);
            assert_eq!(dispatch_pitch(&mut r, 530, 106, &[Some(54.49)], false), [(54, true)]);
        }
    }

    #[test]
    fn pitch_batch_confirms_a_gentle_glide_without_shortening_the_wait() {
        // Four 5 ms windows span 0.6 semitones. Three span 0.4, what
        // the 10 ms reader saw once the 15 ms wait elapsed.
        let mut r = pitch_runner();
        let first = [Some(55.8), Some(55.6), Some(55.4)];
        assert!(dispatch_pitch(&mut r, 515, 101, &first, false).is_empty());
        assert_eq!(dispatch_pitch(&mut r, 520, 104, &[Some(55.2)], false), [(55, true)]);
        // Do not accept a faster slide or a jump back between the endpoints.
        for run in [[55.9, 55.6, 55.3, 55.], [55., 55., 56., 55.]] {
            let mut r = pitch_runner();
            assert!(dispatch_pitch(&mut r, 520, 101, &run.map(Some), false).is_empty());
            let pending = r.pending_sung_onset().unwrap();
            assert!(pending.wait_met && pending.spread_semitones > SUNG_ONSET_SPREAD);
        }
        let mut r = pitch_runner();
        r.policy.sung.as_mut().unwrap().onset_s = 0.020;
        assert!(dispatch_pitch(&mut r, 525, 101, &[55.8,55.6,55.4,55.2,55.].map(Some), false).is_empty());
    }

    #[test]
    fn pitch_batch_gap_cannot_resolve_a_pending_ornament() {
        let mut r = pitch_runner();
        let s = r.policy.sung.as_mut().unwrap();
        s.ornament_s = 0.03;
        s.release_s = 0.075;
        assert_eq!(dispatch_pitch(&mut r, 520, 101, &[Some(60.); 4], false), [(60, true)]);
        r.sung.line = Some(62);
        r.sung.line_moved = Some(0.520);
        r.sung.ornament = true;
        assert!(dispatch_pitch(&mut r, 555, 111, &[Some(60.)], true).is_empty());
        assert_eq!(r.sung_key(), Some(60));
        assert!(!r.sung.ornament);
        assert_eq!(r.sung.line, Some(60));
    }

    #[test]
    fn pitch_batch_cannot_play_a_muted_ornament_when_the_held_pitch_returns() {
        for last in [Some(62.), None] {
            let mut r = pitch_runner();
            r.policy.sung.as_mut().unwrap().ornament_s = 0.030;
            assert_eq!(dispatch_pitch(&mut r, 520, 101, &[Some(60.); 4], false), [(60, true)]);
            assert!(dispatch_pitch(&mut r, 530, 105, &[Some(62.); 2], false).is_empty());
            assert_eq!(dispatch_pitch(&mut r, 545, 107, &[Some(62.); 3], false), [(62, true), (60, false)]);
            assert!(dispatch_pitch(&mut r, 555, 110, &[Some(60.); 2], false).is_empty());
            assert_eq!(dispatch_pitch(&mut r, 570, 112, &[Some(60.); 3], false), [(60, true), (62, false)]);
            for (ms, step, n) in [(580, 115, 2), (595, 117, 3), (605, 120, 2), (620, 122, 3)] {
                assert!(dispatch_pitch(&mut r, ms, step, &[Some(62.); 3][..n], false).is_empty());
            }
            assert!(r.sung.ornament && r.sung.line == Some(62));
            // The line would settle at 625 ms. The dispatch is already silent.
            assert!(dispatch_pitch(&mut r, 630, 125, &[last, None], false).is_empty());
            assert_eq!(dispatch_pitch(&mut r, 640, 127, &[Some(60.); 2], false), []);
            assert_eq!(r.sounding(), &[(0, 60)]);
            assert_eq!(r.sung.moves, 2);
            assert_eq!(r.sung.sung.iter().sum::<u32>(), 3);
            assert!(dispatch_pitch(&mut r, 660, 129, &[Some(62.); 4], false).is_empty());
            assert_eq!(dispatch_pitch(&mut r, 665, 133, &[Some(62.)], false), [(62, true), (60, false)]);
        }
    }

    #[test]
    fn pitch_batch_requires_fresh_evidence_for_a_delayed_first_note() {
        for stale in [&[][..], &[None, None]] {
            let mut r = pitch_runner();
            r.policy.sung.as_mut().unwrap().onset_s = 0.005;
            assert!(dispatch_pitch(&mut r, 10, 1, &[Some(60.); 2], false).is_empty());
            assert_eq!(r.sung_key(), Some(60));
            assert!(dispatch_pitch(&mut r, 20, 3, stale, false).is_empty());
            assert_eq!(dispatch_pitch(&mut r, 30, 5, &[Some(60.); 2], false), [(60, true)]);
            assert!(dispatch_pitch(&mut r, 40, 7, stale, false).is_empty());
            assert_eq!(r.sounding(), &[(0,60)]);
        }
    }

    #[test]
    fn pitch_batch_release_uses_the_voice_that_ended() {
        let mut r = pitch_runner();
        assert_eq!(dispatch_pitch(&mut r, 520, 101, &[Some(60.); 4], false), [(60, true)]);
        assert!(dispatch_pitch(&mut r, 540, 105, &[None; 4], false).is_empty());
        assert!(dispatch_pitch(&mut r, 555, 109, &[None; 3], false).is_empty());
        assert_eq!(dispatch_pitch(&mut r, 570, 112, &[None, Some(60.), None], false), [(60, false)]);
        let (age, release) = r.sung_release_gap(0.570).unwrap();
        assert!((age - release).abs() < 1e-6);
        assert!(dispatch_pitch(&mut r, 580, 115, &[], false).is_empty());
        assert!(r.sung_release_gap(0.580).is_none());
    }

    /// The fifth 53 confirms a move at 2250 ms. When 2255 is already
    /// unvoiced in the same dispatch, no new note can be sounded. The
    /// last voiced reading still starts the release clock for the old one.
    #[test]
    fn pitch_batch_keeps_the_sounding_key_when_a_move_ends_before_dispatch() {
        for split in [false, true] {
            let mut r = pitch_runner();
            let s = r.policy.sung.as_mut().unwrap();
            s.release_s = 0.075;
            s.meter = Some((4, 0.5));
            assert_eq!(dispatch_pitch(&mut r, 2227, 442, &[Some(55.); 4], false), [(55, true)]);
            assert!(dispatch_pitch(&mut r, 2247, 446, &[Some(53.); 4], false).is_empty());
            let held = if split {
                assert_eq!(dispatch_pitch(&mut r, 2252, 450, &[Some(53.)], false), [(53, true), (55, false)]);
                assert!(dispatch_pitch(&mut r, 2262, 451, &[None], false).is_empty());
                53
            } else {
                let notes = dispatch_pitch(&mut r, 2257, 450, &[Some(53.), None], false);
                assert_eq!(notes, [], "the old key is only 5 ms into its release");
                55
            };
            assert_eq!(r.sounding(), &[(0, held)]);
            assert_eq!(r.sung_key(), Some(held.into()));
            assert_eq!(r.sung.moves, u64::from(split));
            assert_eq!(r.sung.metered, 1 + u64::from(split));
            assert_eq!(r.sung.sung.iter().sum::<u32>(), 1 + u32::from(split));
            let (gap, release) = r.sung_release_gap(2.260).unwrap();
            assert!((gap - 0.005).abs() < 1e-6 && (release - 0.075).abs() < 1e-6);
            assert!(dispatch_pitch(&mut r, 2320, 452, &[None; 13], false).is_empty());
            assert_eq!(dispatch_pitch(&mut r, 2325, 465, &[None], false), [(held, false)]);
            assert!(dispatch_pitch(&mut r, 2335, 466, &[None; 2], false).is_empty());
        }
    }

    #[test]
    fn pitch_batch_rejects_a_move_when_the_newer_level_or_final_pitch_is_unvoiced() {
        for quiet in [false, true] {
            let mut r = pitch_runner();
            assert_eq!(dispatch_pitch(&mut r, 520, 101, &[Some(55.); 4], false), [(55, true)]);
            assert!(dispatch_pitch(&mut r, 540, 105, &[Some(53.); 4], false).is_empty());
            let live = sung(0.552, Some(53.), if quiet { -90. } else { -16. }, 0.1);
            let points = [109, 110].map(|step_5ms| PitchPoint {
                step_5ms, midi: Some(53.), level_dbfs: -16.,
                hf_share: Some(if step_5ms == 110 && !quiet { SUNG_UNVOICED_SHARE } else { 0.1 }),
            });
            r.tick_with_pitch(0.552, &live, &HardwarePatch::default(), Some(PitchBatch { points: &points, gap: false }));
            assert!(r.take_notes().is_empty());
            assert_eq!(r.sounding(), &[(0, 55)]);
            assert_eq!(r.sung.moves, 0);
            assert_eq!(r.sung.line, Some(55));
            assert!(r.sung.far_since.is_none());
        }
    }

    #[test]
    fn pitch_batches_preserve_a_move_across_a_missing_dispatch() {
        // At step 110 the glide has stood away for 20 ms. Before the next
        // dispatch it passes the rounding boundary. The key stays at 62.
        let pitches = [
            Some(60.), Some(60.), Some(60.), Some(60.), Some(60.), Some(61.8),
            Some(62.), Some(62.), Some(62.2), Some(62.49), Some(62.51), Some(62.6),
        ];
        for ends in [&[2, 4, 6, 8, 10, 12][..], &[2, 4, 6, 8, 12]] {
            let mut r = pitch_runner();
            let mut from = 0;
            let mut notes = Vec::new();
            for &to in ends {
                notes.extend(dispatch_pitch(&mut r, 500 + to as u32 * 5, 101 + from as u64, &pitches[from..to], false));
                from = to;
            }
            assert_eq!(notes, [(60, true), (62, true), (60, false)]);
            assert_eq!(r.sung_key(), Some(62));
        }
    }

    #[test]
    fn pitch_batch_gaps_restart_onset_and_move_confirmation() {
        let mut r = pitch_runner();
        assert!(dispatch_pitch(&mut r, 515, 101, &[Some(60.); 3], false).is_empty());
        assert!(dispatch_pitch(&mut r, 525, 104, &[], false).is_empty());
        // Drop step 104. Ten ms between samples is too short for the
        // ordinary stall guard, so only the explicit gap clears the wait.
        assert!(dispatch_pitch(&mut r, 535, 105, &[Some(60.); 3], true).is_empty());
        assert_eq!(dispatch_pitch(&mut r, 545, 108, &[Some(60.)], false), [(60, true)]);
        assert!(dispatch_pitch(&mut r, 555, 109, &[Some(62.); 3], false).is_empty());
        assert!(dispatch_pitch(&mut r, 575, 113, &[Some(62.); 3], true).is_empty());
        assert_eq!(r.sung_key(), Some(60));
        assert_eq!(dispatch_pitch(&mut r, 585, 116, &[Some(62.); 2], false), [(62, true), (60, false)]);
    }

    #[test]
    fn pitch_batch_does_not_strike_a_pulse_already_over_at_dispatch() {
        let mut r = pitch_runner();
        assert!(dispatch_pitch(&mut r, 510, 101, &[Some(60.); 2], false).is_empty());
        // Step 104 confirms onset. The next point is silent before any
        // note reaches a dispatch, well within the 40 ms release tail.
        assert!(dispatch_pitch(&mut r, 530, 103, &[Some(60.), Some(60.), None, None], false).is_empty());
        assert_eq!(r.sung_key(), None);
        assert!(dispatch_pitch(&mut r, 540, 107, &[None; 2], false).is_empty());
        assert!(r.sounding().is_empty());
    }

    #[test]
    fn pitch_batch_cannot_start_a_note_over_a_newer_silent_read() {
        let mut runner = pitch_runner();
        let live = sung(0.524, None, -100., 0.1);
        let points = [101, 102, 103, 104].map(|step_5ms| PitchPoint {
            step_5ms, midi: Some(60.), level_dbfs: -18., hf_share: Some(0.1),
        });
        runner.tick_with_pitch(0.524, &live, &HardwarePatch::default(), Some(PitchBatch { points: &points, gap: false }));
        assert!(runner.take_notes().is_empty());
        assert!(runner.sung_key().is_none());
    }

    #[test]
    fn pitch_batch_learns_once_and_releases_a_held_note_once() {
        let mut r = pitch_runner();
        assert_eq!(dispatch_pitch(&mut r, 520, 101, &[Some(60.); 4], false), [(60, true)]);
        let learned = |r: &Runner| r.sung.levels.iter().sum::<u32>();
        let before = learned(&r);
        assert!(dispatch_pitch(&mut r, 540, 105, &[Some(60.); 4], false).is_empty());
        assert_eq!(learned(&r), before + 1);
        assert!(dispatch_pitch(&mut r, 560, 109, &[None; 4], false).is_empty());
        assert!(dispatch_pitch(&mut r, 575, 113, &[None; 3], false).is_empty());
        assert_eq!(r.sung_key(), Some(60));
        assert_eq!(dispatch_pitch(&mut r, 585, 116, &[None; 2], false), [(60, false)]);
        assert!(dispatch_pitch(&mut r, 595, 118, &[None; 2], false).is_empty());
        assert!(r.sounding().is_empty());
    }

    #[test]
    fn the_same_pitch_window_can_hold_different_keys_after_an_earlier_onset() {
        // Four analysis windows of an invented descending pitch. The first
        // voiced sample arrives at 11 ms. Only the first read differs by 1 ms.
        let play = |ends_ms: [u32; 4], steady: bool| {
            let mut spec = sing_mode(0.);
            let notes = spec.sung_notes.as_mut().unwrap();
            notes.onset_ms = Some(15.);
            notes.change_cents = Some(150.);
            notes.change_ms = Some(20.);
            notes.centre_ms = Some(0.);
            let mut runner = Runner::new(Policy::new(spec).unwrap());
            let live = HardwarePatch::default();
            ends_ms.map(|end| {
                let pitch = match end {
                    0..=10 => None,
                    _ if steady => Some(60.2),
                    11..=19 => Some(60.9),
                    20..=29 => Some(60.7),
                    30..=39 => Some(60.6),
                    _ => Some(60.4),
                };
                let t = f64::from(end) / 1000.;
                runner.tick(t, &sung(t, pitch, -16., 0.), &live);
                runner.sung_key()
            })
        };
        let a = [11, 21, 31, 41];
        let b = [10, 21, 31, 41];
        // At 31 ms only a has 15 ms of confirmation. At the common 41 ms
        // window b rounds down. The held key in a has not moved 150 cents.
        assert_eq!(play(a, false), [None, None, Some(61), Some(61)]);
        assert_eq!(play(b, false), [None, None, None, Some(60)]);
        assert_eq!(play(a, true), [None, None, Some(60), Some(60)]);
        assert_eq!(play(b, true), [None, None, None, Some(60)]);
    }

    #[test]
    fn a_glide_counts_time_away_from_the_current_key() {
        let play = |pitches: [f32; 3], change_ms| {
            let mut spec = sing_mode(0.);
            let notes = spec.sung_notes.as_mut().unwrap();
            notes.change_cents = Some(150.);
            notes.change_ms = Some(change_ms);
            notes.centre_ms = Some(0.);
            notes.ornament_ms = Some(0.);
            let mut runner = Runner::new(Policy::new(spec).unwrap());
            let live = HardwarePatch::default();
            let mut tick = 0;
            let mut step = |pitch| {
                tick += 1;
                let t = f64::from(tick) / TICK_HZ;
                runner.tick(t, &sung(t, Some(pitch), -16., 0.), &live);
                runner.sung_key()
            };
            assert_eq!([60.; 4].map(&mut step)[3], Some(60));
            pitches.map(step)
        };
        let moved = [Some(60), Some(60), Some(62)];
        assert_eq!(play([62., 62., 62.], 20.), moved);
        assert_eq!(play([62., 58., 62.], 20.), moved);
        // The last pitch first reaches key 63 when the 20 ms wait expires.
        assert_eq!(play([61.6, 62.2, 62.7], 20.), [Some(60), Some(60), Some(63)]);
        assert_eq!(play([61.6, 62.2, 62.7], 25.), [Some(60); 3]);
        assert_eq!(play([62., 61., 62.], 20.), [Some(60); 3], "reentry restarts the wait");
    }

    /// The sung notes tick by tick: a held E3 starts after the onset time; a one-tick dropout
    /// holds it; a 60 ms octave glitch, past the move time but under the leap wait, does not move
    /// it (the v1 take of 2026-12-11 read an octave low for 5 ticks at 14.25 s); an "s" with a
    /// pitch, a pitch pegged at the reader's floor and a voice under the gate start nothing; the
    /// note goes off after the release time. Seen failing with the leap wait taken out: the
    /// glitch moved the chord to E4.
    #[test]
    fn sung_notes_hold_through_dropouts_and_glitches_and_ignore_noise() {
        // Quick, so the glitch is past the move time and only the leap wait holds the chord.
        let mut r = Runner::new(Policy::new(sing_with(0.0, &SingChords::Quick.into())).unwrap());
        let live = HardwarePatch::default();
        let mut events: Vec<(u32, NoteEvent)> = Vec::new();
        let run = |r: &mut Runner, events: &mut Vec<(u32, NoteEvent)>, from: u32, to: u32, f: &dyn Fn(f64) -> PolicyInputs| {
            for k in from..to {
                let t = f64::from(k) / TICK_HZ;
                r.tick(t, &f(t), &live);
                events.extend(r.take_notes().into_iter().map(|e| (k, e)));
            }
        };
        run(&mut r, &mut events, 1, 20, &|t| sung(t, Some(84.4), -30.0, 0.9));
        run(&mut r, &mut events, 20, 40, &|t| sung(t, Some(35.9), -30.0, 0.1));
        run(&mut r, &mut events, 40, 60, &|t| sung(t, Some(52.0), -50.0, 0.1));
        assert!(events.is_empty(), "an s, the floor and a quiet voice start nothing: {events:?}");
        run(&mut r, &mut events, 60, 100, &|t| sung(t, Some(52.0), -30.0, 0.1));
        run(&mut r, &mut events, 100, 101, &|t| sung(t, None, -30.0, 0.1));
        run(&mut r, &mut events, 101, 120, &|t| sung(t, Some(52.0), -30.0, 0.1));
        run(&mut r, &mut events, 120, 126, &|t| sung(t, Some(64.0), -30.0, 0.1));
        run(&mut r, &mut events, 126, 150, &|t| sung(t, Some(52.0), -30.0, 0.1));
        let ons: Vec<(u32, u8, u8)> = events.iter().filter(|(_, e)| e.velocity > 0).map(|&(k, e)| (k, e.panel, e.note)).collect();
        assert_eq!(ons.iter().map(|o| (o.1, o.2)).collect::<Vec<_>>(), [(0, 64), (1, 71), (2, 80)], "{events:?}");
        assert!(ons[0].0 <= 63, "on by the third tick of the voice: {ons:?}");
        assert!(events.iter().all(|(_, e)| e.velocity > 0), "no note-off while the voice holds: {events:?}");
        run(&mut r, &mut events, 150, 160, &|t| sung(t, None, -80.0, 0.1));
        let offs: Vec<(u32, u8)> = events.iter().filter(|(_, e)| e.velocity == 0).map(|&(k, e)| (k, e.note)).collect();
        assert_eq!(offs.len(), 3, "{offs:?}");
        assert!(offs.iter().all(|&(k, _)| (153..=155).contains(&k)), "off about 40 ms after the voice: {offs:?}");
        assert_eq!(r.report()["sung"]["notes_started"], json!(1));
        assert_eq!(r.report()["sung"]["moves"], json!(0));
    }

    /// A restore puts 10-bit pots back by plan_pots, not by their 7-bit fields: a panel still at
    /// the pots the run left goes back to its pots from before, one moved by someone else is kept,
    /// one already back sends nothing, one with no copy goes back; and the 7-bit TEMPERAMENT
    /// fields of those panels are left out of the field plan. Seen failing with the 7-bit fields
    /// left in the plan: TEMPERAMENT of LEFT was put back by CC as well.
    #[test]
    fn a_restore_puts_ten_bit_pots_back_and_keeps_moved_ones() {
        let (before, left, other) = ([500u16; 12], [520u16; 12], [600u16; 12]);
        let mut restore = RunRestore::new(HardwarePatch::default(), 0);
        let mut live = HardwarePatch::default();
        live.set(CcTarget::Panel(0), panel::TEMPERAMENT[0], 65);
        restore.note(CcTarget::Panel(0), panel::TEMPERAMENT[0], &live);
        restore.note_pots(0, before, [510; 12]);
        restore.note_pots(0, [510; 12], left);
        restore.note_pots(1, before, left);
        restore.note_pots(2, before, left);
        let (writes, put_back, kept) = restore.plan_pots(&[Some(left), Some(other), Some(before)]);
        assert_eq!((writes, put_back, kept), (vec![(0, before)], vec![1], vec![2]));
        assert_eq!(restore.plan_pots(&[None, None, None]).0.len(), 3, "no copy: every panel goes back");
        let (writes, outcome) = restore.plan(&live);
        assert!(writes.iter().all(|w| w.1 != panel::TEMPERAMENT[0]), "{writes:?}");
        assert!(outcome.put_back.is_empty() && outcome.kept.is_empty(), "{outcome:?}");
    }

    /// A field goes back to what stood there as the run took it, and a pot turned under the run to
    /// where it was turned; after `rebase` both go back to what the synth was read to hold, and a
    /// field that holds it already is no longer the run's. Seen failing with the value under the
    /// write not taken in `note_write`, with the turned pot not taken in `note_pots`, with `rebase`
    /// empty, and with its `ten` taken where it reads otherwise.
    #[test]
    fn a_restore_goes_back_to_what_was_under_the_run() {
        let (left, cutoff, first) = (CcTarget::Panel(0), panel::DLPF_CUTOFF, panel::TEMPERAMENT[0]);
        let mut restore = RunRestore::new(HardwarePatch::default(), 0);
        let mut was = HardwarePatch::default();
        was.set(left, cutoff, 33);
        let mut live = was.clone();
        live.set(left, cutoff, 90);
        restore.note_write(&was, &live, &[(left, cutoff)]);
        assert_eq!(restore.plan(&live).0, vec![(left, cutoff, 33)]);

        restore.note_pots(0, [500; 12], [520; 12]);
        let mut turned = [520; 12];
        turned[0] = 700;
        restore.note_pots(0, turned, [530; 12]);
        let mut want = [500; 12];
        want[0] = 700;
        assert_eq!(restore.plan_pots(&[None; 3]).0, vec![(0, want)]);

        restore.rebase(left, first, crate::codec::ten_bit_to_cc(610), Some(610), true);
        want[0] = 610;
        assert_eq!(restore.plan_pots(&[None; 3]).0, vec![(0, want)]);
        restore.rebase(left, first, 40, Some(610), true);
        want[0] = crate::codec::cc_to_ten_bit(40);
        assert_eq!(restore.plan_pots(&[None; 3]).0, vec![(0, want)], "10 bits from under a later edit do not count");
        restore.rebase(left, cutoff, 90, None, false);
        let (writes, outcome) = restore.plan(&live);
        assert_eq!((writes, outcome.kept.len()), (vec![], 1));
    }

    /// Pots a run set before the synth's 10-bit ones were known go back to the sound's, at the 10
    /// bits `rebase` read there where they still read as the sound does. Seen failing with
    /// `pots_under` giving back `now` (the run's own 800), and with `read` left empty.
    #[test]
    fn pots_set_before_the_synths_were_known_go_back_to_the_sounds() {
        let (left, reads, middle) = (CcTarget::Panel(0), crate::codec::ten_bit_to_cc, crate::codec::cc_to_ten_bit);
        let (a, b) = (panel::TEMPERAMENT[0], panel::TEMPERAMENT[1]);
        let mut was = HardwarePatch::default();
        was.set(left, a, 40);
        was.set(left, b, 50);
        let mut live = was.clone();
        live.set(left, a, reads(800));
        live.set(left, b, reads(800));
        let mut restore = RunRestore::new(was.clone(), 0);
        restore.note_write(&was, &live, &[(left, a), (left, b)]);
        let ten = middle(70) + 1;
        assert_eq!(reads(ten), 70);
        restore.rebase(left, a, 70, Some(ten), true);
        let under = restore.pots_under(0, [800; 12]);
        let mut want = [800; 12];
        (want[0], want[1]) = (ten, middle(50));
        assert_eq!(under, want);
        restore.note_pots(0, under, [900; 12]);
        assert_eq!(restore.plan_pots(&[None; 3]).0, vec![(0, want)]);
    }

    /// Run `spec` from tick 1 to `ticks` on `at(t)`, calling `each` with the patch after every
    /// tick, and give the runner back.
    fn run_mode(spec: PolicySpec, ticks: u32, at: impl Fn(f64) -> PolicyInputs, mut each: impl FnMut(f64, &HardwarePatch)) -> Runner {
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let mut live = HardwarePatch::default();
        for k in 1..=ticks {
            let t = f64::from(k) / TICK_HZ;
            for w in r.tick(t, &at(t), &live) {
                live.set(w.target, w.cc, w.value);
            }
            each(t, &live);
        }
        r
    }

    /// The talkbox and Voice mode, keys in hand, on a held "ah" at MIDI 48 sung three ways for
    /// 1.5 s: with a +/-50 cent vibrato at 5.5 Hz FINE swings on every tone panel with it; with a
    /// +/-10 cent wobble (a straight tone, read under `SUNG_STRAIGHT_CENTS`) and with a slide
    /// 68 cents down over 0.3 s after a held start (a glide, past the straight line but one
    /// crossing) FINE stays at the keys' own pitch, and so it does on a ragged reading, +/-45
    /// cents of jitter from tick to tick, as a breathy voice's pitch reads. Voice mode leaves
    /// RIGHT's hiss alone. Seen failing three ways: with no crossings asked of `wobble_cents`, the
    /// slide moved FINE 2 CC; with the rule reading `voice_pitch_off_cents`, the straight tone
    /// swung it 11 CC; with `SUNG_WOBBLE_SINE_SHARE` not applied, the ragged reading swung
    /// LEFT's FINE from 45 to 76.
    #[test]
    fn the_talkbox_and_voice_mode_carry_a_sung_vibrato_and_leave_a_straight_tone_or_a_glide() {
        use std::f64::consts::TAU;
        let rest = crate::codec::bipolar_to_cc(0.0, 100.0);
        for (name, spec, tone) in [("talkbox", talkbox_at(0.0), vec![0u8, 1, 2]), ("voice", voice_mode(0.0), vec![0, 1])] {
            let fine_span = |pitch: &dyn Fn(f64) -> f64| {
                let mut span = vec![(u8::MAX, 0u8); 3];
                run_mode(
                    spec.clone(),
                    150,
                    |t| PolicyInputs { keys: vec![60], ..sung(t, Some(pitch(t) as f32), -30.0, 0.1) },
                    |t, live| {
                        if t > 0.7 {
                            for (p, s) in span.iter_mut().enumerate() {
                                let c = live.get(CcTarget::Panel(p as u8), panel::SG_FINE);
                                *s = (s.0.min(c), s.1.max(c));
                            }
                        }
                    },
                );
                span
            };
            let vibrato = fine_span(&|t| 48.0 + 0.5 * (TAU * 5.5 * t).sin());
            let straight = fine_span(&|t| 48.0 + 0.1 * (TAU * 5.5 * t).sin());
            let glide = fine_span(&|t| 48.0 - 0.68 * ((t - 0.5) / 0.3).clamp(0.0, 1.0));
            // A breathy voice's pitch reading: +/-45 cents of uneven jitter, tick to tick.
            let ragged = fine_span(&|t| {
                let k = (t * TICK_HZ).round() as u64;
                let h = k.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407) >> 33;
                48.0 + 0.9 * ((h % 1000) as f64 / 1000.0 - 0.5)
            });
            for p in 0..3 {
                if tone.contains(&(p as u8)) {
                    assert!(vibrato[p].1 - vibrato[p].0 >= 40, "{name} panel {p}: the vibrato swings FINE {:?}", vibrato[p]);
                    assert_eq!(straight[p], (rest, rest), "{name} panel {p}: a straight tone");
                    assert_eq!(glide[p], (rest, rest), "{name} panel {p}: a glide");
                    assert_eq!(ragged[p], (rest, rest), "{name} panel {p}: a ragged reading");
                } else {
                    assert_eq!(vibrato[p].0, vibrato[p].1, "{name} panel {p} is not a tone panel");
                }
            }
        }
    }

    /// Voice mode and the talkbox listen to the sung notes and play none of them: the talkbox stays
    /// a single-channel policy, Voice mode keeps sending a moved key's note-off before the next
    /// note-on, as a policy that plays no chord does, and neither times a chord's onset. A policy
    /// with four voices is still refused. Seen failing with `plays_notes` and the note order on
    /// `sung` alone: the talkbox needed multi-channel mode, and Voice mode sent CENTER's 62 before
    /// its 60 let go.
    #[test]
    fn the_talkbox_and_voice_mode_listen_to_the_sung_notes_and_play_none() {
        let talk = Policy::new(talkbox_at(STAGE_SENSITIVITY_DB)).unwrap();
        assert!(!talk.plays_notes());
        let voice = Policy::new(voice_mode(STAGE_SENSITIVITY_DB)).unwrap();
        assert_eq!((talk.sung_onset_ms(), voice.sung_onset_ms()), (None, None));
        assert_eq!(voice.plan()["sung_notes"]["on_level_dbfs"], json!(SING_ON_LEVEL_DBFS - STAGE_SENSITIVITY_DB), "Sing's gate, moved by the sensitivity");
        let mut r = Runner::new(voice);
        let live = HardwarePatch::default();
        let keys = |k: u8| PolicyInputs { keys: vec![k], ..sung(0.0, Some(48.0), -30.0, 0.1) };
        r.tick(0.03, &keys(60), &live);
        r.take_notes();
        r.tick(0.04, &keys(62), &live);
        let center: Vec<(u8, u8)> = r.take_notes().into_iter().filter(|n| n.panel == 1).map(|n| (n.note, n.velocity)).collect();
        assert_eq!(center, [(60, 0), (62, KEYBOARD_VELOCITY)], "the mirrored key's note-off first");
        let mut four = voice_mode(0.0);
        four.sung_notes.as_mut().unwrap().voices = (1..=4).map(|panel| SungVoice { panel, semitones: 0 }).collect();
        assert!(Policy::new(four).unwrap_err().contains("give 0 to 3"));
    }

    /// The talkbox and Voice mode on keys held: the highest key held takes LEFT's and CENTER's
    /// (the talkbox) or LEFT's (Voice) RESONANCE INT across `SING_REGISTER_RESO` from the bottom of
    /// the keyboard to its top; a voice turning breathy after 9 s of plain singing (`breath_at`,
    /// a dark mic's breath reading) takes RIGHT's (the talkbox) or CENTER's (Voice) down to the
    /// bottom of `SING_AIR_RESO`, and no rule sends Voice mode's hiss its own. Seen failing with
    /// the register and breath rules out of `expression`: no RESONANCE INT moved; and with the
    /// breath rule on `VoiceAirDb` from 0 to 6 dB: the breathy voice left it at rest.
    #[test]
    fn the_keys_set_the_register_and_a_breathy_voice_flattens_a_panels_vowel() {
        let cc = |x: f32| unit_to_cc(x);
        for (name, spec, register, breath) in [("talkbox", talkbox_at(0.0), vec![0u8, 1], 2u8), ("voice", voice_mode(0.0), vec![0], 1)] {
            // Plain singing for 9 s, then breathy for the last 1.5 s or not at all.
            let reso = |key: u8, breathy: bool| {
                let mut live = HardwarePatch::default();
                let at = |t: f64| {
                    let k = (t * TICK_HZ).round() as u32;
                    let (air, cpp) = breath_at(k, breathy && k > 900);
                    PolicyInputs { keys: vec![key, key.saturating_sub(7).max(KEYBOARD_MIDI[0] as u8)], air_db: Some(air), cpp_db: Some(cpp), ..sung(t, Some(48.0), -30.0, 0.1) }
                };
                run_mode(spec.clone(), 1050, at, |_, l| live = l.clone());
                [0u8, 1, 2].map(|p| live.get(CcTarget::Panel(p), panel::RESO_INT))
            };
            let (low, high) = (reso(KEYBOARD_MIDI[0] as u8, false), reso(KEYBOARD_MIDI[1] as u8, true));
            for p in register.iter().map(|&p| usize::from(p)) {
                assert_eq!((low[p], high[p]), (cc(SING_REGISTER_RESO[0]), cc(SING_REGISTER_RESO[1])), "{name} panel {p}: low and high keys");
            }
            let b = usize::from(breath);
            assert_eq!((low[b], high[b]), (cc(SING_AIR_RESO[0]), cc(SING_AIR_RESO[1])), "{name}: plain and breathy");
            if name == "voice" {
                assert_eq!(high[2], 0, "the hiss's RESONANCE INT is the setup's, which no rule sends");
            }
        }
    }

    /// The talkbox and Voice mode on a swell, keys in hand: a voice whose upper harmonics rise 1.2 dB
    /// per dB of level opens every tone panel's cutoff across most of `SING_CUTOFF` by its fourth
    /// swell; one whose do not move crosses under half. Seen failing with the cutoff left off
    /// `expression`: no cutoff moved.
    #[test]
    fn the_talkbox_and_voice_mode_brighten_with_the_singers_own_brightening() {
        let full = unit_to_cc(SING_CUTOFF[1]) - unit_to_cc(SING_CUTOFF[0]);
        for (name, spec, tone) in [("talkbox", talkbox_at(0.0), 3usize), ("voice", voice_mode(0.0), 2)] {
            let swell = |slope: f64| {
                let mut span = [(u8::MAX, 0u8); 3];
                let at = |t: f64| {
                    let level = -28.0 - 10.0 * (std::f64::consts::TAU * t / 4.0).cos();
                    PolicyInputs { keys: vec![60], ..weighted(t, Some(48.0), level, -18.0 + slope * (level + 28.0)) }
                };
                run_mode(spec.clone(), 1600, at, |t, live| {
                    if t > 12.0 {
                        for (p, s) in span.iter_mut().enumerate() {
                            let c = live.get(CcTarget::Panel(p as u8), panel::DLPF_CUTOFF);
                            *s = (s.0.min(c), s.1.max(c));
                        }
                    }
                });
                span.map(|(lo, hi)| hi.saturating_sub(lo))
            };
            let (steep, flat) = (swell(1.2), swell(0.0));
            for p in 0..tone {
                assert!(steep[p] >= full * 3 / 4, "{name} panel {p}: the steep voice crosses {} of {full} CC", steep[p]);
                assert!(flat[p] > 0 && flat[p] <= full / 2, "{name} panel {p}: the flat voice crosses {} of {full} CC", flat[p]);
            }
            if tone == 2 {
                assert_eq!(steep[2], 0, "Voice mode's hiss keeps its cutoff");
            }
        }
    }

    /// The talkbox with C4 E4 G4 held: an "ah" sung on C4, then 0.3 s of "s" (no pitch, the
    /// consonant level at -40 dBFS, HF centroid 7 kHz), then the "ah" again. Through the "s" RIGHT
    /// turns its own keys to the hiss (`talkbox_hiss_patch`) with the cutoff open, RESONANCE INT at
    /// 1.0, its resonators at the "s" end of `HISS_RESO_KNOB` and its volume on the consonant level,
    /// while RIGHT still plays the keys held and nothing else; LEFT and CENTER keep their vowel
    /// and duck to silence. After the "s" RIGHT's patch comes back and its volume follows the voice
    /// again. The window's +6 dB moves the switch down with the maps. Seen failing with the
    /// consonant layer off (`talkbox_consonants` handing the rules back as they came, no switch):
    /// RIGHT's cutoff, RESONANCE INT and patch did not move on the "s".
    #[test]
    fn the_talkbox_turns_rights_own_keys_to_a_hiss_on_an_s() {
        let keys = vec![60u8, 64, 67];
        let ah = |t: f64| PolicyInputs {
            time_s: t,
            keys: keys.clone(),
            pitch_midi: Some(60.0),
            level_dbfs: Some(-30.0),
            f1_hz: Some(730.0),
            f2_hz: Some(1090.0),
            f3_hz: Some(2440.0),
            consonant_dbfs: Some(-100.0),
            hf_share: Some(0.05),
            ..Default::default()
        };
        let s = |t: f64| PolicyInputs {
            time_s: t,
            keys: keys.clone(),
            level_dbfs: Some(-50.0),
            consonant_dbfs: Some(-40.0),
            hf_centroid_hz: Some(7000.0),
            hf_share: Some(0.9),
            ..Default::default()
        };
        let (left, right) = (CcTarget::Panel(0), CcTarget::Panel(2));
        let hiss = switch_ccs(&PartialSemanticPatch { panel_3: Some(talkbox_hiss_patch()), ..Default::default() }).unwrap();
        let rest = HardwarePatch::default();
        let mut seen: Vec<(f64, HardwarePatch)> = Vec::new();
        let mut r = run_mode(talkbox_at(0.0), 140, |t| if (0.5..0.8).contains(&t) { s(t) } else { ah(t) }, |t, live| seen.push((t, live.clone())));
        let at = |t: f64| &seen.iter().find(|(u, _)| (u - t).abs() < 1e-6).unwrap().1;
        let (before, during, after) = (at(0.45), at(0.75), at(1.4));
        assert!(hiss.iter().all(|&(t, cc, v)| during.get(t, cc) == v), "RIGHT is the hiss through the \"s\"");
        let reso = HISS_RESO_KNOB[1];
        assert_eq!(
            [panel::DLPF_CUTOFF, panel::RESO_INT, panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| during.get(right, cc)),
            [1.0, 1.0, reso + HISS_RESO_SPREAD[0], reso, reso + HISS_RESO_SPREAD[2]].map(unit_to_cc),
            "open, ringing and on the \"s\""
        );
        let volume = |p: &HardwarePatch, k: usize| p.get(CcTarget::Mixer, mixer::CH_VOLUME[k]);
        assert!(volume(during, 2) > 0 && volume(during, 2) <= unit_to_cc(HISS_VOLUME_MAX), "RIGHT's hiss at {}", volume(during, 2));
        for cc in [panel::RESO_1, panel::RESO_2, panel::RESO_3, panel::SG_MOD_ON, panel::SG_SCALE] {
            assert_eq!(during.get(left, cc), before.get(left, cc), "LEFT keeps its vowel and its patch, CC {cc}");
        }
        assert!(volume(before, 0) > 0 && volume(during, 0) == 0 && volume(during, 1) == 0, "LEFT and CENTER duck under it");
        assert!(hiss.iter().all(|&(t, cc, _)| after.get(t, cc) == rest.get(t, cc)), "RIGHT's own patch is back");
        assert_eq!(after.get(right, panel::DLPF_CUTOFF), after.get(left, panel::DLPF_CUTOFF), "RIGHT's cutoff follows the voice again");
        assert!(volume(after, 2).abs_diff(volume(after, 0)) <= 2, "and so does its volume, inside the level's hysteresis: {} and {}", volume(after, 2), volume(after, 0));
        assert_eq!(r.switch_on("hiss"), Some(false));
        let right_keys: Vec<u8> = r.sounding().iter().filter(|s| s.0 == 2).map(|s| s.1).collect();
        assert_eq!(right_keys, keys, "RIGHT plays the keys held, on a multi-channel synth");
        assert!(r.take_notes().iter().all(|n| keys.contains(&n.note)), "no hiss keys");
        let louder = talkbox_at(6.0);
        assert_eq!([louder.switches[0].on_at, louder.switches[0].off_at], HISS_OWN_SWITCH_DB, "as read at the window's start");
    }

    /// A policy names the panels it plays that are off on the mixer, and no panel it leaves alone.
    #[test]
    fn a_policy_names_the_panels_it_plays_that_are_off() {
        let mut live = HardwarePatch::default();
        mixer::CH_ON.into_iter().for_each(|cc| live.set(CcTarget::Mixer, cc, 0));
        let plays = |spec: PolicySpec| Policy::new(spec).unwrap();
        assert_eq!(
            plays(voice_mode(0.0)).panels_off(&live).as_deref(),
            Some("LEFT and CENTER and RIGHT are silent: CHANNEL 1 and CHANNEL 2 and CHANNEL 3 are switched off on the mixer. Switch them on to hear them")
        );
        let held: PolicySpec = serde_json::from_value(serde_json::json!({"name": "cutoff", "rules": [{"id": "t", "input": "time_s",
            "map": {"kind": "linear", "from": [0, 2], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}],
            "held_notes": {"panel": 3, "keys": [60]}}))
        .unwrap();
        let held = plays(held);
        assert_eq!([0, 1, 2].map(|p| held.plays_panel(p)), [false, false, true]);
        assert!(held.panels_off(&live).is_some_and(|s| s.starts_with("RIGHT is silent: CHANNEL 3 is")));
        live.set(CcTarget::Mixer, mixer::CH3_ON, 127);
        assert_eq!(held.panels_off(&live), None);
    }

    /// What the panels make in the room, which the echo reading goes by, is read at the volumes that
    /// leave: under a setting of 40 it falls by what the setting takes off, though the run asks for
    /// the same.
    #[test]
    fn a_run_reads_its_own_loudness_at_the_volumes_that_leave() {
        let made = |by_hand: Option<u8>| {
            let mut s = crate::SynthEngineState::default();
            s.set_ccs_live(&mixer::CH_ON.map(|cc| (CcTarget::Mixer, cc, 127)));
            for cc in mixer::CH_VOLUME {
                s.set_cc_live(CcTarget::Mixer, cc, by_hand.unwrap_or(100));
                if by_hand.is_some() {
                    s.set_by_hand(CcTarget::Mixer, cc);
                }
            }
            s.begin_run();
            s.set_run_ccs(&mixer::CH_VOLUME.map(|cc| (CcTarget::Mixer, cc, 100)));
            let mut r = Runner::new(Policy::new(voice_mode(0.0)).unwrap());
            let sees = s.run_sees();
            r.tick_in_run(0.0, &PolicyInputs { keys: vec![60], ..Default::default() }, &sees);
            (r.pitches(&[60], &sees.asked).1, s.live_patch.get(CcTarget::Mixer, mixer::CH1_VOLUME))
        };
        let ((loud, full), (low, level)) = (made(None), made(Some(40)));
        assert_eq!((full, level), (100, crate::run_mixer::level_under(100, 40)));
        let fell = curves::volume_db(full) - curves::volume_db(level);
        assert!(fell > 15.0 && (loud - low - fell).abs() < 1e-6, "{loud} to {low} dB, for {fell} dB");
    }

    /// Both modes stay inside the MIDI budget with their expression on.
    #[test]
    fn the_talkbox_and_voice_mode_send_at_most_35_ccs_a_tick() {
        // The talkbox's hiss rules write four of the 21 outputs RIGHT's vowel writes, and its switch
        // sets eight fields; the register switches add 6 CCs to the talkbox (triangle on two
        // panels, the growl's four fields) and 5 to voice mode (triangle on one).
        for (spec, outputs, ccs) in [(talkbox_at(0.0), 25, 35), (voice_mode(0.0), 18, 23)] {
            let p = Policy::new(spec).unwrap();
            assert_eq!((p.outputs(), p.most_ccs_per_tick()), (outputs, ccs), "{}", p.name());
            assert!(p.most_ccs_per_tick() <= 35);
        }
    }
}
