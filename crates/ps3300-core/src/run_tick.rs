//! `RunTick`: what one tick of a policy run heard and what the synth did about it, in the units
//! the live Stage figures draw.
//!
//! One record has two sources, both of one tick:
//!
//! - what the tick heard and decided ([`Decided`], from `policy::Runner::decided`): the voice, the
//!   notes, the bracket, the switches;
//! - what the synth holds once that tick's messages have left ([`Held`]): knobs and volumes as
//!   they were sent, after the hysteresis, the rate limits and the speaker saver. Where nothing
//!   was ever sent for a knob, it is the value of the live patch.
//!
//! So each field named for the synth is what was sent or is held, never what a rule wanted. The
//! notes are the ones the run started and has not released, and the keys down on the keyboard:
//! the synth reports neither back. None of it is a hearing of the synth.
//!
//! A value that is not there is `None`, never 0: no voice, no reading of a formant, no note yet.
//!
//! [`Recorder`] keeps the little that no single tick can say: the last note, so a silent bar stays
//! where it was, CHIRP's slow bracket, TALKBOX's word and WEIRD's leading knob. It allocates
//! nothing.

use crate::cc::{mixer, panel};
use crate::codec::{cc_to_bipolar, cc_to_selector, cc_to_switch, cc_to_unit};
use crate::curves;
use crate::hardware::CcTarget;
use crate::policy::{PolicyInput, HISS_CENTROID_HZ, HISS_RESO_KNOB, TALKBOX_LEVEL_OWN_DB, VOICE_BANDS_HZ};

/// One mark for each of the twelve notes, C first.
pub type Notes = [bool; 12];

/// WEIRD's nine knobs on LEFT, in the figure's order: PWM, CUT OFF, RESONATOR 1, PITCH, AMP MOD,
/// RESONATOR 2, MG1 INT, MG1 FREQ, RESONATOR 3.
pub const WEIRD_KNOBS: [u8; 9] = [
    panel::SG_PWM,
    panel::DLPF_CUTOFF,
    panel::RESO_1,
    panel::SG_COARSE,
    panel::AMP_MOD,
    panel::RESO_2,
    panel::SG_MOD_MG1,
    panel::MG1_FREQ,
    panel::RESO_3,
];

/// What sets WEIRD's speeds, in the page's order: JAW, MOUTH, KEYS.
pub const WEIRD_SPEEDS: [PolicyInput; 3] = [PolicyInput::VoiceF1Hz, PolicyInput::VoiceF2Hz, PolicyInput::KeyHighest];

/// TALKBOX's vowels, back to front, with their first two formants in Hz: OO, AW, AH, UH, AE, EH,
/// EE. [`TalkboxTick::word`] counts along them.
pub const VOWELS_HZ: [[f32; 2]; 7] = [[300.0, 870.0], [570.0, 840.0], [730.0, 1090.0], [640.0, 1190.0], [660.0, 1720.0], [530.0, 1840.0], [270.0, 2290.0]];
/// The word after the vowels: the hiss.
pub const WORD_S: usize = VOWELS_HZ.len();
/// How much nearer another vowel must be to take the word, octaves, and for how long, s. Design
/// choices, not measured.
const WORD_NEARER_OCT: f32 = 0.15;
const WORD_AFTER_S: f64 = 0.03;

/// CHIRP's bracket: how far back it reaches, s, what it leaves round the notes, semitones, and
/// the time constant it closes with, s. It opens at once. Design choices.
const REACH_S: f64 = 0.45;
const REACH_MARGIN: f32 = 0.8;
const REACH_CLOSE_S: f64 = 0.25;
/// The level range of CHIRP's bar, dB.
const LEVEL_RANGE_DB: f64 = 26.0;

/// WEIRD: how long a knob's travel counts, s, how far ahead another knob must be to lead, the
/// least time one leads and how long it takes to grow, s, the travel over the last second at
/// which `wild` leaves 0 and reaches 1, throws a second, and how long the volumes stand at 0
/// before the figure rests, s. Design choices.
const TRAVEL_S: f64 = 1.5;
const LEAD_BY: f32 = 1.25;
const LEAD_S: f64 = 1.0;
const GROW_S: f64 = 0.12;
const WILD_THROWS: [f32; 2] = [2.35, 47.0];
const REST_AFTER_S: f64 = 0.6;
/// Ticks in the last second.
const SECOND: usize = 100;

/// A Stage mode whose figure is drawn from these records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Sing,
    Robot,
    Talkbox,
    Voice,
    Chirp,
    Weird,
}

impl Mode {
    /// The mode a policy's name stands for. chirp_voice is drawn as CHIRP. `None` for the other
    /// modes, which have records of their own, and for a policy the person wrote.
    pub fn of(policy: &str) -> Option<Self> {
        Some(match policy {
            "sing" => Self::Sing,
            "robot" => Self::Robot,
            "talkbox" => Self::Talkbox,
            "voice" => Self::Voice,
            "chirp" | "chirp_voice" => Self::Chirp,
            "weird" => Self::Weird,
            _ => return None,
        })
    }
}

/// The voice on a figure's scale of notes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    /// Where it stands, MIDI, with its cents. On CHIRP, moved up to where LEFT plays it.
    pub note: f32,
    /// How loud, 0 to 1 over the 24 dB under the singer's own loud level. `None` while the policy
    /// keeps no such level.
    pub level: Option<f32>,
}

/// What one tick heard and decided. The runner fills it; [`Recorder::record`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Decided {
    /// The runner's tick number, and its time since the run's start, s.
    pub tick: u64,
    pub time_s: f64,
    pub mode: Option<Mode>,
    /// The pitch heard, MIDI, while the run takes it for a voice.
    pub pitch: Option<f32>,
    /// The level against the singer's own loud level, dB.
    pub own_db: Option<f32>,
    pub formants_hz: [Option<f32>; 3],
    /// The centre of the hiss, Hz, while the consonant level is over the foot of the map that
    /// opens RIGHT.
    pub hiss_hz: Option<f32>,
    /// The hiss switch. `None` in a policy with no such switch.
    pub hiss: Option<bool>,
    /// The keys down, a bit a MIDI key.
    pub keys: u128,
    /// The notes the run has sounding on each panel, the same way.
    pub notes: [u128; 3],
    /// The sung chord's note on each panel, while it sounds.
    pub chord: [Option<u8>; 3],
    /// How far over the sung note LEFT's key stands, semitones.
    pub transpose: f32,
    /// The keys have the voices resting.
    pub by_keys: bool,
    /// The notes of the key played in, by pitch class. `None` with no key.
    pub scale: Option<Notes>,
    /// Where the voice may go before the line moves, MIDI as sung.
    pub bracket: Option<(f32, f32)>,
    /// The share of the wait past the bracket's end that has run, 0 to 1. `None` inside it.
    pub far: Option<f32>,
    /// A character performs on LEFT, on this key.
    pub character: Option<u8>,
    /// The energy it is steered with, 0 to 1, as the last tick followed it. `None` while it does
    /// not perform or nothing steers it.
    pub energy: Option<f32>,
    /// How far a rule may take LEFT's COARSE, semitones.
    pub coarse_range: Option<(f32, f32)>,
    /// How far each of [`WEIRD_KNOBS`] may swing on LEFT now, as shares of its travel.
    pub swing: [Option<(f32, f32)>; 9],
    /// How far each of [`WEIRD_SPEEDS`] asks WEIRD's speeds from rest to full, 0 to 1. `None`
    /// while its input reads nothing.
    pub speeds: [Option<f32>; 3],
}

/// One panel as the synth holds it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HeldPanel {
    pub on: bool,
    /// CH VOLUME, CC.
    pub volume: u8,
    /// 0 for 16', 1 for 8', 2 for 4', 3 for 2'.
    pub scale: u8,
    pub coarse_semitones: f32,
    pub fine_cents: f32,
    pub mod_on: bool,
    /// The nine of [`WEIRD_KNOBS`], CC.
    pub knobs: [u8; 9],
}

/// The knobs a record reads, as the synth holds them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Held {
    pub panels: [HeldPanel; 3],
}

impl Held {
    /// Read through `cc`, the value held for a control. `fine` is each panel's FINE in cents where
    /// it is known closer than its CC.
    pub fn read(cc: impl Fn(CcTarget, u8) -> u8, fine: [Option<f32>; 3]) -> Self {
        Self {
            panels: std::array::from_fn(|p| {
                let get = |n: u8| cc(CcTarget::Panel(p as u8), n);
                HeldPanel {
                    on: cc_to_switch(cc(CcTarget::Mixer, mixer::CH_ON[p])),
                    volume: cc(CcTarget::Mixer, mixer::CH_VOLUME[p]),
                    scale: cc_to_selector(get(panel::SG_SCALE), 4),
                    coarse_semitones: cc_to_bipolar(get(panel::SG_COARSE), 7.0),
                    fine_cents: fine[p].unwrap_or_else(|| cc_to_bipolar(get(panel::SG_FINE), 100.0)),
                    mod_on: cc_to_switch(get(panel::SG_MOD_ON)),
                    knobs: WEIRD_KNOBS.map(get),
                }
            }),
        }
    }
}

impl HeldPanel {
    /// Its channel is on and open.
    fn open(&self) -> bool {
        self.on && self.volume > 0
    }

    fn knob(&self, cc: u8) -> f32 {
        WEIRD_KNOBS.iter().position(|&k| k == cc).map_or(0.0, |i| cc_to_unit(self.knobs[i]))
    }

    /// The octave its SCALE adds, semitones: a key sounds at its own pitch on 4'.
    fn octave(&self) -> f32 {
        12.0 * (f32::from(self.scale) - 2.0)
    }

    /// The pitch `key` sounds at, MIDI, from SCALE, COARSE and FINE. The key's TEMPERAMENT pot is
    /// not in it, so with a pot off its middle this is off by as much.
    pub(crate) fn pitch(&self, key: u8) -> f32 {
        f32::from(key) + self.octave() + self.coarse_semitones + self.fine_cents / 100.0
    }

    /// The pitch class `key` plays, C 0: the name of its note. FINE is left out: it bends a note as
    /// a voice does, up to a semitone, and the note keeps its name.
    fn class(&self, key: u8) -> usize {
        (f32::from(key) + self.octave() + self.coarse_semitones).round().rem_euclid(12.0) as usize
    }

    /// Where resonator `band` peaks, Hz.
    fn reso_hz(&self, band: usize) -> f32 {
        let knob = self.knob([panel::RESO_1, panel::RESO_2, panel::RESO_3][band]);
        curves::RESO[band].forward(f64::from(knob)).value as f32
    }
}

/// SING. Notes are MIDI, so a place on the wheel is 30 degrees times the note, from C.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SingTick {
    /// Where LEFT's note stands, FINE and COARSE included. While nothing sounds, the last one;
    /// `None` before the first.
    pub note: Option<f32>,
    pub sounds: bool,
    /// The chord's notes that sound, by name. FINE is not in them: bent after a voice off the note,
    /// each keeps its name, and `note` says how far it is bent.
    pub chosen: Notes,
    /// Notes outside the key; none while no key is set or found.
    pub out: Notes,
    /// Where the voice may go before the chord moves, round the note the voice is on. While an
    /// ornament holds the chord, that is the ornament's note. Past an end the move still waits
    /// out its time, and the pitch's median has to pass too.
    pub bracket: Option<(f32, f32)>,
    pub voice: Option<Heard>,
}

/// Robot. Notes are MIDI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RobotTick {
    /// The pitch class on the first sounding panel, C 0, taking its lowest key in a chord.
    /// While nothing sounds, the last one, or `None` before the first.
    pub note: Option<usize>,
    pub sounds: bool,
    /// The note, or every key held.
    pub chosen: Notes,
    pub bracket: Option<(f32, f32)>,
    /// How much of the wait past the bracket's end has run, 0 to 1.
    pub far: Option<f32>,
    /// The keys pick the notes, until a while after the last one. No bracket then.
    pub by_keys: bool,
    pub voice: Option<Heard>,
}

/// TALKBOX. Frequencies in Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TalkboxTick {
    /// Where RESONATOR 1 to 3 peak: the geometric mean over the panels that sound the vowel, or
    /// over all of them while none does. RIGHT is left out while it hisses.
    pub sent: [f32; 3],
    /// F1 to F3 of the voice.
    pub heard: [Option<f32>; 3],
    pub sounds: bool,
    /// The vowel of [`VOWELS_HZ`] nearest `sent`, while it sounds, or [`WORD_S`] while the hiss is
    /// on.
    pub word: Option<usize>,
}

/// VOICE: LOW on LEFT, MIDDLE on CENTER, HISS on RIGHT. Places are shares of each dial's travel,
/// and one past an end is under 0 or over 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceTick {
    pub sent: [f32; 3],
    pub heard: [Option<f32>; 3],
    pub sounds: [bool; 3],
}

/// CHIRP. Notes are MIDI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChirpTick {
    /// The pitch LEFT plays: its key with SCALE, COARSE and FINE, and for a character what its
    /// modulation adds. While nothing sounds, the last one; `None` before the first.
    pub note: Option<f32>,
    pub sounds: bool,
    /// LEFT's volume, 0 to 1 over the 26 dB under the loudest it plays here.
    pub level: f32,
    /// How far MG1 shakes the pitch each way, semitones, from the depth sent.
    pub swing: f32,
    /// A key held: the ground covered over the last .45 s. A voice playing: as far as its mouth
    /// can take the note.
    pub bracket: Option<(f32, f32)>,
    /// The key held that the character performs on.
    pub key: Option<u8>,
    /// The energy the character is steered with, 0 calm to 1 wild. `None` while none performs.
    pub energy: Option<f32>,
    /// While the voice plays, moved up by as much as LEFT stands over it.
    pub voice: Option<Heard>,
}

/// WEIRD: LEFT's nine knobs, in the order of [`WEIRD_KNOBS`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeirdTick {
    pub sounds: bool,
    /// Shares of each knob's travel.
    pub knobs: [f32; 9],
    /// How large each is drawn, 0 to 1: the one with the most travel lately, and the one before
    /// it as it shrinks.
    pub grown: [f32; 9],
    /// How far the leading knob's motion may swing now. A key's strike and Sloppy go on top.
    pub bracket: Option<(f32, f32)>,
    /// How much all nine moved over the last second, 0 to 1.
    pub wild: f32,
    /// What sets the speed: the jaw, the mouth and the highest key held, each 0 at rest to 1 at
    /// full. `None` with no voice, or no key. The speeds follow these a little behind.
    pub speeds: [Option<f32>; 3],
}

/// A mode's own part of a record.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Figure {
    /// A policy with no figure drawn from here.
    #[default]
    None,
    Sing(SingTick),
    Robot(RobotTick),
    Talkbox(TalkboxTick),
    Voice(VoiceTick),
    Chirp(ChirpTick),
    Weird(WeirdTick),
}

/// One tick of a run, for a figure.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RunTick {
    /// The runner's tick number: what was heard and what was sent are both this tick's.
    pub tick: u64,
    /// The tick's time since the run's start, s.
    pub time_s: f64,
    pub figure: Figure,
}

/// Makes records, and keeps what one tick cannot say. Start a new one when a figure opens.
#[derive(Debug, Clone)]
pub struct Recorder {
    /// The keys on the keyboard sound every panel (single-channel mode), not LEFT alone.
    keys_everywhere: bool,
    mode: Option<Mode>,
    last_s: Option<f64>,
    note: Option<f32>,
    reach: Reach,
    word: Option<usize>,
    /// Since when another vowel has been nearer.
    word_wrong: Option<f64>,
    weird: Weird,
}

impl Recorder {
    /// `keys_everywhere`: the synth is in single-channel mode, where the keyboard plays every
    /// panel.
    pub fn new(keys_everywhere: bool) -> Self {
        Self { keys_everywhere, mode: None, last_s: None, note: None, reach: Reach::default(), word: None, word_wrong: None, weird: Weird::default() }
    }

    /// The record of the tick that decided `d`, the synth holding `h` since.
    pub fn record(&mut self, d: &Decided, h: &Held) -> RunTick {
        if d.mode != self.mode {
            *self = Self { mode: d.mode, ..Self::new(self.keys_everywhere) };
        }
        let dt = self.last_s.replace(d.time_s).map_or(0.0, |t| (d.time_s - t).max(0.0));
        let on: [u128; 3] = std::array::from_fn(|p| d.notes[p] | if p == 0 || self.keys_everywhere { d.keys } else { 0 });
        let figure = match d.mode {
            None => Figure::None,
            Some(Mode::Sing) => Figure::Sing(self.sing(d, h)),
            Some(Mode::Robot) => Figure::Robot(self.robot(d, h, on)),
            Some(Mode::Talkbox) => Figure::Talkbox(self.talkbox(d, h, on)),
            Some(Mode::Voice) => Figure::Voice(voice(d, h, on)),
            Some(Mode::Chirp) => Figure::Chirp(self.chirp(d, h, dt)),
            Some(Mode::Weird) => Figure::Weird(self.weird.step(d, h, dt)),
        };
        RunTick { tick: d.tick, time_s: d.time_s, figure }
    }

    /// `now` if something sounds, else the last note that did.
    fn stands(&mut self, now: Option<f32>) -> Option<f32> {
        self.note = now.or(self.note);
        self.note
    }

    fn sing(&mut self, d: &Decided, h: &Held) -> SingTick {
        let left = &h.panels[0];
        let at = d.chord[0].filter(|_| left.open()).map(|k| left.pitch(k));
        SingTick {
            note: self.stands(at),
            sounds: at.is_some(),
            chosen: chord(d, h),
            out: d.scale.map_or([false; 12], |s| s.map(|inside| !inside)),
            bracket: d.bracket,
            voice: heard(d, 0.0),
        }
    }

    fn robot(&mut self, d: &Decided, h: &Held, on: [u128; 3]) -> RobotTick {
        // A hand or the vowel match can shut LEFT while the other panels keep playing.
        let at = h.panels.iter().enumerate().find_map(|(p, panel)| {
            let key = if d.by_keys { lowest(on[p] & d.keys) } else { d.chord[p] };
            key.filter(|_| panel.open()).map(|k| panel.class(k) as f32)
        });
        RobotTick {
            note: self.stands(at).map(|c| c as usize),
            sounds: at.is_some(),
            chosen: if d.by_keys { classes(d.keys) } else { chord(d, h) },
            bracket: d.bracket,
            far: d.far,
            by_keys: d.by_keys,
            voice: heard(d, 0.0),
        }
    }

    fn talkbox(&mut self, d: &Decided, h: &Held, on: [u128; 3]) -> TalkboxTick {
        let hiss = d.hiss == Some(true);
        let vowels = if hiss { 2 } else { 3 };
        let sounding: [bool; 3] = std::array::from_fn(|p| p < vowels && h.panels[p].open() && on[p] != 0);
        let sounds = sounding.contains(&true);
        let read = |p: usize| if sounds { sounding[p] } else { p < vowels };
        let sent = std::array::from_fn(|band| {
            let (sum, n) = (0..3).filter(|&p| read(p)).fold((0.0, 0.0), |(s, n), p| (s + h.panels[p].reso_hz(band).ln(), n + 1.0));
            (sum / n).exp()
        });
        self.word = match (hiss, sounds) {
            (true, _) => Some(WORD_S),
            (false, false) => None,
            (false, true) => Some(self.nearest_word(sent, d.time_s)),
        };
        if hiss || !sounds {
            self.word_wrong = None;
        }
        TalkboxTick { sent, heard: d.formants_hz, sounds, word: self.word }
    }

    /// The vowel nearest `sent`, or the one before while no other has been nearer long enough.
    fn nearest_word(&mut self, sent: [f32; 3], now_s: f64) -> usize {
        let away = |v: [f32; 2]| (sent[0] / v[0]).log2().hypot((sent[1] / v[1]).log2());
        let nearest = (0..VOWELS_HZ.len()).min_by(|&a, &b| away(VOWELS_HZ[a]).total_cmp(&away(VOWELS_HZ[b]))).unwrap_or(0);
        let Some(last) = self.word.filter(|&w| w < WORD_S) else { return nearest };
        if away(VOWELS_HZ[last]) - away(VOWELS_HZ[nearest]) < WORD_NEARER_OCT {
            self.word_wrong = None;
            return last;
        }
        let since = *self.word_wrong.get_or_insert(now_s);
        if now_s - since < WORD_AFTER_S - 1e-6 {
            return last;
        }
        self.word_wrong = None;
        nearest
    }

    fn chirp(&mut self, d: &Decided, h: &Held, dt: f64) -> ChirpTick {
        let left = &h.panels[0];
        let depth = if left.mod_on { left.knob(panel::SG_MOD_MG1) } else { 0.0 };
        let (at, loudest) = match (d.character, d.chord[0]) {
            (Some(key), _) => (Some(left.pitch(key) + crate::character::shift_st(depth)), crate::character::loudest()),
            (None, Some(note)) => (Some(left.pitch(note)), 100.0 / 127.0),
            (None, None) => (None, 1.0),
        };
        let db = |knob: f32| curves::CH_VOLUME.forward(f64::from(knob)).value;
        let level = 1.0 + (db(cc_to_unit(left.volume)) - db(loudest)) / LEVEL_RANGE_DB;
        // A character's rest moves the volume alone, so its pitch stands through one.
        let note = self.stands(at);
        let bracket = match (d.character, note) {
            (Some(_), Some(note)) => Some(self.reach.step(note, d.time_s, dt)),
            _ => {
                self.reach = Reach::default();
                let bare = d.chord[0].map(|k| left.pitch(k) - left.coarse_semitones);
                bare.zip(d.coarse_range).map(|(at, (down, up))| (at + down, at + up))
            }
        };
        ChirpTick {
            note,
            sounds: at.is_some() && left.open(),
            level: if left.open() { level.clamp(0.0, 1.0) as f32 } else { 0.0 },
            swing: curves::SG_MG1_DEPTH[0].forward(f64::from(depth)).value as f32 / 100.0,
            bracket,
            key: d.character.filter(|&k| d.keys >> k & 1 == 1),
            energy: d.energy,
            voice: heard(d, d.transpose + left.octave()).filter(|_| !d.by_keys && d.character.is_none()),
        }
    }
}

fn heard(d: &Decided, up: f32) -> Option<Heard> {
    let [quiet, loud] = TALKBOX_LEVEL_OWN_DB;
    d.pitch.map(|p| Heard { note: p + up, level: d.own_db.map(|db| ((db - quiet) / (loud - quiet)).clamp(0.0, 1.0)) })
}

/// The lowest key of a set.
fn lowest(keys: u128) -> Option<u8> {
    (keys != 0).then(|| keys.trailing_zeros() as u8)
}

fn classes(keys: u128) -> Notes {
    std::array::from_fn(|c| (0..128).skip(c).step_by(12).any(|k| keys >> k & 1 == 1))
}

/// The sung chord's notes on the panels that are open.
fn chord(d: &Decided, h: &Held) -> Notes {
    let mut out = [false; 12];
    for (key, panel) in d.chord.iter().zip(&h.panels) {
        if let Some(k) = key.filter(|_| panel.open()) {
            out[panel.class(k)] = true;
        }
    }
    out
}

fn voice(d: &Decided, h: &Held, on: [u128; 3]) -> VoiceTick {
    let by_ratio = |hz: f32, [low, high]: [f32; 2]| (hz / low).ln() / (high / low).ln();
    let between = |v: f32, [low, high]: [f32; 2]| (v - low) / (high - low);
    let [low, middle] = VOICE_BANDS_HZ;
    VoiceTick {
        sent: [
            by_ratio(h.panels[0].reso_hz(1), low),
            by_ratio(h.panels[1].reso_hz(1), middle),
            between(h.panels[2].knob(panel::RESO_2), HISS_RESO_KNOB),
        ],
        heard: [
            d.formants_hz[0].map(|hz| by_ratio(hz, low)),
            d.formants_hz[1].map(|hz| by_ratio(hz, middle)),
            d.hiss_hz.map(|hz| between(hz, HISS_CENTROID_HZ)),
        ],
        sounds: std::array::from_fn(|p| h.panels[p].open() && on[p] != 0),
    }
}

/// The ground a note covered over the last `REACH_S`.
#[derive(Debug, Clone, Default)]
struct Reach {
    /// The last notes with their times, a ring, and how many there have been.
    notes: RingOf<(f64, f32), 64>,
    now: Option<(f32, f32)>,
}

impl Reach {
    fn step(&mut self, note: f32, now_s: f64, dt: f64) -> (f32, f32) {
        self.notes.push((now_s, note));
        let (low, high) = self.notes.iter().filter(|n| n.0 > now_s - REACH_S).fold((note, note), |(lo, hi), n| (lo.min(n.1), hi.max(n.1)));
        let close = (1.0 - (-dt / REACH_CLOSE_S).exp()) as f32;
        let (lo, hi) = self.now.unwrap_or((low, high));
        let (lo, hi) = (low.min(lo + (low - lo) * close), high.max(hi + (high - hi) * close));
        self.now = Some((lo, hi));
        (lo - REACH_MARGIN, hi + REACH_MARGIN)
    }
}

/// The last `N` values, in no order.
#[derive(Debug, Clone)]
struct RingOf<T, const N: usize> {
    at: [T; N],
    n: usize,
}

impl<T: Copy + Default, const N: usize> Default for RingOf<T, N> {
    fn default() -> Self {
        Self { at: [T::default(); N], n: 0 }
    }
}

impl<T: Copy, const N: usize> RingOf<T, N> {
    fn push(&mut self, x: T) {
        self.at[self.n % N] = x;
        self.n += 1;
    }

    fn iter(&self) -> impl Iterator<Item = &T> {
        self.at[..self.n.min(N)].iter()
    }
}

/// WEIRD's leading knob and how wild it is.
#[derive(Debug, Clone, Default)]
struct Weird {
    knobs: Option<[f32; 9]>,
    /// Each knob's travel, fading over `TRAVEL_S`.
    travel: [f32; 9],
    /// All nine's travel, a tick each, over the last second.
    second: RingOf<f32, SECOND>,
    /// The leader, since when, and the one before it.
    leads: Option<(usize, f64)>,
    before: Option<usize>,
    /// When a panel was last open.
    open_at: Option<f64>,
}

impl Weird {
    fn step(&mut self, d: &Decided, h: &Held, dt: f64) -> WeirdTick {
        let knobs = h.panels[0].knobs.map(cc_to_unit);
        let was = self.knobs.replace(knobs).unwrap_or(knobs);
        let fade = (-dt / TRAVEL_S).exp() as f32;
        let mut all = 0.0;
        for i in 0..9 {
            let moved = (knobs[i] - was[i]).abs();
            self.travel[i] = self.travel[i] * fade + moved;
            all += moved;
        }
        self.second.push(all);
        if h.panels.iter().any(HeldPanel::open) {
            self.open_at = Some(d.time_s);
        }
        let sounds = self.open_at.is_some_and(|t| d.time_s - t < REST_AFTER_S);
        let top = (0..9).max_by(|&a, &b| self.travel[a].total_cmp(&self.travel[b])).filter(|&i| self.travel[i] > 0.0);
        if let Some(top) = top {
            let take = match self.leads {
                None => true,
                Some((who, since)) => top != who && d.time_s - since >= LEAD_S && self.travel[top] > LEAD_BY * self.travel[who],
            };
            if take {
                self.before = self.leads.map(|l| l.0);
                self.leads = Some((top, d.time_s));
            }
        }
        let mut grown = [0.0; 9];
        let leads = self.leads.filter(|_| sounds);
        if let Some((who, since)) = leads {
            let share = ((d.time_s - since) / GROW_S).clamp(0.0, 1.0) as f32;
            if let Some(b) = self.before {
                grown[b] = 1.0 - share;
            }
            grown[who] = share;
        }
        // Throws a second, over what there is of the last second.
        let throws = self.second.iter().sum::<f32>() * SECOND as f32 / self.second.n.clamp(1, SECOND) as f32;
        let [least, most] = WILD_THROWS;
        WeirdTick {
            sounds,
            knobs,
            grown,
            bracket: leads.and_then(|(who, _)| d.swing[who]),
            wild: if sounds { ((throws.max(1e-6) / least).ln() / (most / least).ln()).clamp(0.0, 1.0) } else { 0.0 },
            speeds: d.speeds,
        }
    }
}

#[cfg(test)]
mod tests;
