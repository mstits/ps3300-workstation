//! A character: how a recorded voice performs, learned from recordings and played on one panel.
//!
//! Recordings are read every 10 ms as pitch, level, brightness and buzz, and cut into syllables,
//! stretches of unbroken pitch. A character keeps every syllable whole, classed by length, shape
//! and register, and which class followed which two in the recordings, with a phrase's start and
//! end. To perform, [`Performer`] draws a class from what followed the last two, then a real
//! syllable of that class with the rest that stood before it, so no two phrases repeat and each
//! one moves the way the recordings did. Of the class's syllables, those that begin near where
//! the last one ended, or back where the one before it did, come more often.
//!
//! A performance can be steered by an energy, 0 calm to 1 agitated ([`Steer`]). Each syllable and
//! class has an energy of its own, worked out when the character loads from its level, pitch span,
//! buzz and the rest before it (`energies`). A steered draw multiplies the learned weights by how
//! near each class and syllable lies to the energy asked for, and scales the rests; at 0.5 it leans
//! on nothing, and with no energy the draw is the learned one, bit for bit. The sizes of the steer
//! are design choices, not yet judged by ear.
//!
//! A character can also recite ([`Steer::recite`]): its syllables are played in the order the
//! recordings went, phrase by phrase, with nothing drawn but the rest between two phrases. The
//! order is read from the file as it stands ([`Loaded::recital`]), so nothing is added to it.
//!
//! [`Voice`] turns a frame into the knobs of one panel on a held key: the SCALE switch and COARSE
//! for the pitch, the wave form and CUTOFF for the brightness, MG1 at audio rate into the pitch
//! for the buzz, and the mixer volume for the level and the rests. No note is sent, so a hand on
//! one key is enough, and the key transposes the whole performance. Measured 2026-12-22 on LEFT
//! with key 84 held for 10 s: the take reads within 0.04 of what was sent.
//!
//! SCALE and COARSE reach 50 semitones, and the held key says which 50. A character keeps its
//! recordings' pitch on its home key ([`Loaded::home_key`]): of the keyboard's keys, the one on
//! which that reach leaves out the least of what the character holds. Every other key transposes
//! from there. Chirp's is 90. The take above was made when key 84 was every character's.
//!
//! The modulation is held to what the pitch can take (`deepest`): deeper, and the lines it puts
//! beside the tone are read as the pitch. So the buzziest frames come out less buzzy than they
//! were recorded, and keep their pitch.
//!
//! The policy runner owns one performer per run (`policy::PolicySpec::character`). It performs
//! while a key is held and rests the panel when the last key is let go.
//!
//! The built-in characters are original designs scored as control frames. scripts/chirp_score.py
//! and scripts/bramble_score.py write two of them. Bright and Low came into the repository as
//! finished scores of 10 ms frames, described as original with no recording named as a source; how
//! their numbers were made is not recorded, and no script here writes them again. Players can also
//! keep voices learned from recordings (`crate::learned`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

/// One frame of a character, s.
pub const FRAME_S: f64 = 0.01;
/// The class code that opens a phrase in `Next`.
pub const START: i32 = -1;
/// The class code that closes one.
pub const END: i32 = -2;
/// A context of one or two classes is drawn from only when the recordings held it this many times
/// or more; under that the draw backs off to a shorter one.
pub const MIN_SEEN: usize = 3;
/// The rest between two phrases, frames: drawn evenly between these.
pub const PHRASE_REST: [u32; 2] = [35, 70];
/// The pitch a performance stays inside, semitones from 1 kHz, on its home key, for a character
/// whose file names no `range_st`: the range Chirp is written for.
pub const PITCH_ST: [f32; 2] = [-23.0, 31.0];
/// The key the pitch knobs are stated on (`KEY_84_ST`, `Voice::centre`): C6.
const STATED_KEY: u8 = 84;
/// Half the most a syllable is transposed at `stray` 1, semitones: two even draws are summed.
pub const STRAY_ST: f32 = 4.0;
/// The most `Steer::lift` moves a syllable, semitones either way.
pub const LIFT_ST: f32 = 24.0;
/// How wide the bell around a steered energy is, as a share of the whole 0 to 1: at a steer of 0
/// or 1 a class or a syllable this far from it keeps 0.61 of its learned weight, one twice as far
/// 0.14; nearer the middle the lean is that much weaker (`near`). A design choice, not yet judged
/// by ear.
pub const ENERGY_WIDTH: f32 = 0.25;
/// The most a steered energy moves a rest: every rest lasts this many times its learned length at
/// energy 0, its learned length at 0.5 and one part in this many at 1. A design choice.
pub const ENERGY_REST: f32 = 2.0;
/// The energy that steers nothing: every weight is 1 and every rest keeps its learned length, so
/// the draw is the learned one. The lean (`near`), the rests and the energy the keys give one
/// held key (`policy::CHARACTER_HELD`) all read it here, so that a held key plays as learned
/// does not rest on three figures agreeing.
pub const ENERGY_AS_LEARNED: f32 = 0.5;

/// Where a steer to `e` stands between `ENERGY_AS_LEARNED` and the ends: 0 there, -1 at energy 0
/// and 1 at energy 1.
fn from_middle(e: f32) -> f64 {
    let (e, middle) = (f64::from(e), f64::from(ENERGY_AS_LEARNED));
    (e - middle) / if e > middle { 1.0 - middle } else { middle }
}

/// A stretch of unbroken pitch, frame by frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Syllable {
    /// Its class, an index into `Character::classes`.
    pub c: u16,
    /// The rest that stood before it in the recording, frames. 0 when a jump in pitch began it.
    pub gap: u16,
    /// Pitch, semitones from 1 kHz.
    pub st: Vec<f32>,
    /// Level, dB under the recording's loudest frame.
    pub db: Vec<f32>,
    /// Brightness: octaves from the pitch up to the spectrum's centre.
    pub bright: Vec<f32>,
    /// Buzz: the share of the power that is not on a harmonic of the pitch, 0 to 1.
    pub buzz: Vec<f32>,
}

/// The classes seen after one context in the recordings, once per time seen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Next {
    /// The last two classes, the last one, or none; `START` opens a phrase.
    pub ctx: Vec<i32>,
    /// What followed; `END` closes the phrase.
    pub to: Vec<i32>,
}

/// A character as its file holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Character {
    pub name: String,
    pub description: String,
    /// The frame length the syllables were read at, ms. Only 10 is played.
    pub frame_ms: f32,
    /// Each class as (length, shape, register).
    pub classes: Vec<[u8; 3]>,
    pub syllables: Vec<Syllable>,
    pub next: Vec<Next>,
    /// The lowest and highest pitch a performance may reach, semitones from 1 kHz on its home
    /// key. A learned character holds its recordings' own span here; absent, `PITCH_ST`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_st: Option<[f32; 2]>,
}

/// A character ready to perform: its syllables by class and its contexts by key.
#[derive(Debug)]
pub struct Loaded {
    pub character: Character,
    by_class: HashMap<i32, Vec<usize>>,
    next: HashMap<Vec<i32>, Vec<i32>>,
    /// The median brightness of each syllable, which settles its wave form where two fit as well.
    tone: Vec<f32>,
    /// The pitch a performance stays inside: `Character::range_st`, or `PITCH_ST`.
    range: [f32; 2],
    /// The first and the last pitch of each syllable as it is performed with nothing transposed.
    ends: Vec<[f32; 2]>,
    /// The energy of each syllable, 0 to 1 (`energies`).
    energy: Vec<f32>,
    /// The energy of each class, 0 to 1, by its index in `Character::classes`.
    class_energy: Vec<f32>,
    /// The recordings' own order (`recital_of`), or why this file holds none.
    recital: Result<Vec<Option<usize>>, String>,
    /// The key this character sounds as recorded on (`home_of`).
    home: u8,
}

/// How far a syllable whose pitch runs from `lo` to `hi` moves, as one piece, to play `transpose`
/// semitones up and still lie inside `range`.
fn fit_st(range: [f32; 2], lo: f32, hi: f32, transpose: f32) -> f32 {
    transpose + (range[1] - (hi + transpose)).min(0.0) + (range[0] - (lo + transpose)).max(0.0)
}

/// The lowest and highest pitch the knobs can be asked for when `home` is the home key, semitones
/// from 1 kHz: four octaves of SCALE and 7 semitones of COARSE either way, 50 semitones, and 1
/// higher for each key the home key lies above 84. On key 84 it is -30.2 to 19.8.
fn reach_st(home: u8) -> [f32; 2] {
    let lift = f32::from(home) - f32::from(STATED_KEY);
    [Voice::centre(0) - 7.0 + lift, Voice::centre(3) + 7.0 + lift]
}

/// The key a character sounds as recorded on: of the keyboard's keys, the one on which the pitch
/// knobs miss the least of it.
///
/// The held key moves the knobs' reach (`reach_st`), and a character keeps its recordings' pitch
/// on its home key, so the home key says which 50 semitones of the recordings the synth can play.
/// A frame counts by how many semitones outside the reach it asks: at the pitch the performer
/// plays it with nothing transposed (`fit_st`), less what its buzz adds, which COARSE has to take
/// back out (`SHIFT`). Keys that miss the same go to the one nearest 84, the lower first, so a
/// character the knobs reach whole on key 84 stays there.
///
/// For Chirp this is 90, the first key up from 84 whose knobs reach every frame of it. On key 84
/// they miss 2.8% of its frames by over 2 semitones, high notes held flat at 3136 Hz. Worked out
/// from the knob tables, not measured on the synth.
///
/// How much the buzz adds goes with the wave form, and that goes with the key held, so each key is
/// counted with the wave forms it would give. `tone` holds the median brightness of each syllable.
fn home_of(c: &Character, range: [f32; 2], tone: &[f32]) -> u8 {
    // Each syllable's move into the range, and the pitch each frame asks COARSE for on a wave form.
    let mut wants = Vec::with_capacity(c.syllables.len());
    for s in &c.syllables {
        let (lo, hi) = s.st.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
        let fit = fit_st(range, lo, hi, 0.0);
        let on = |wave| s.st.iter().zip(&s.buzz).map(|(&st, &buzz)| st + fit - through(&SHIFT, depth_for(wave, buzz, st + fit))).collect::<Vec<f32>>();
        wants.push((fit, [Wave::Triangle, Wave::Sawtooth, Wave::Pulse].map(on)));
    }
    let missed = |home: u8| {
        let ([low, high], held) = (reach_st(home), f32::from(home));
        let mut sum = 0.0;
        for ((s, &tone), (fit, wants)) in c.syllables.iter().zip(tone).zip(&wants) {
            let wave = wave_for(s.into(), *fit, held, by_median(tone, held, s.st[0] + fit));
            sum += wants[wave as usize].iter().map(|&w| f64::from((low - w).max(w - high).max(0.0))).sum::<f64>();
        }
        sum
    };
    let (low, high) = crate::scala::SPECTRUM_KEYS;
    (low..=high)
        .map(|key| (missed(key), key.abs_diff(STATED_KEY), key))
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)))
        .map_or(STATED_KEY, |(_, _, key)| key)
}

/// The order the recordings went in: each syllable by its place in the file, and `None` where a
/// phrase ended.
///
/// `counted` is the context of length 0, which holds every class and every phrase end once, in the
/// order they were counted, and that is the order of the recordings. The i-th count of a class is
/// the i-th syllable of that class in the file. This reads a file in recording order (what
/// `learned::learn` writes) and one grouped by class alike. For Chirp it gives the 16 phrases
/// it was written in.
///
/// A file where any class is counted more or fewer times than it has syllables holds no such
/// order, and the error names the class.
fn recital_of(by_class: &HashMap<i32, Vec<usize>>, counted: &[i32]) -> Result<Vec<Option<usize>>, String> {
    let mut seen: HashMap<i32, usize> = HashMap::new();
    let mut order = Vec::with_capacity(counted.len());
    for &class in counted {
        if class == END {
            order.push(None);
            continue;
        }
        let n = seen.entry(class).or_default();
        match by_class.get(&class).and_then(|of| of.get(*n)) {
            Some(&syllable) => order.push(Some(syllable)),
            None => return Err(format!("class {class} is counted more often than it has syllables")),
        }
        *n += 1;
    }
    // A count that leaves its last phrase open gets the end it lacks, so a recital that goes
    // round never joins its last phrase to its first.
    if order.last().is_some_and(Option::is_some) {
        order.push(None);
    }
    let short = by_class.iter().filter(|(class, of)| seen.get(class).copied().unwrap_or(0) != of.len()).map(|(&class, of)| (class, of.len())).min();
    match short {
        Some((class, has)) => Err(format!("class {class} has {has} syllables and is counted {} times", seen.get(&class).copied().unwrap_or(0))),
        None => Ok(order),
    }
}

/// Where each value stands among the others: 0 for the lowest, 1 for the highest, and equal values
/// share the middle of their places. One value, or all equal, stands at 0.5.
fn standing(v: &[f32]) -> Vec<f32> {
    let n = v.len();
    if n < 2 {
        return vec![0.5; n];
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
    let mut out = vec![0.0; n];
    let mut i = 0;
    while i < n {
        let mut j = i;
        while j + 1 < n && v[order[j + 1]] == v[order[i]] {
            j += 1;
        }
        let place = (i + j) as f32 / 2.0 / (n - 1) as f32;
        for &k in &order[i..=j] {
            out[k] = place;
        }
        i = j + 1;
    }
    out
}

/// The energy of every syllable and of every class, each 0 to 1, from what the character already
/// holds; nothing is added to its file.
///
/// A syllable's four signs of energy are its mean level (louder is more), its pitch span, highest
/// less lowest (wider is more), its mean buzz (more is more) and the rest that stood before it
/// (shorter is more). They come in dB, semitones, a share and frames, each with its own long tail,
/// so each is first turned into the syllable's standing among all the syllables, 0 to 1, which
/// needs no constant fitted to one character. The four standings are averaged with equal weight,
/// and the syllable's energy is the standing of that average: the energies then lie evenly from 0
/// to 1, so a steer anywhere in that range has syllables near it.
///
/// A class's energy is the mean energy of its syllables, stretched so the calmest class reads 0
/// and the liveliest 1; when the classes do not differ, each reads 0.5. A class with no syllable
/// reads 0.5 and is never drawn.
fn energies(character: &Character) -> (Vec<f32>, Vec<f32>) {
    let s = &character.syllables;
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    let loud = standing(&s.iter().map(|x| mean(&x.db)).collect::<Vec<_>>());
    let span = standing(&s.iter().map(|x| x.st.iter().fold(f32::MIN, |h, &p| h.max(p)) - x.st.iter().fold(f32::MAX, |l, &p| l.min(p))).collect::<Vec<_>>());
    let buzz = standing(&s.iter().map(|x| mean(&x.buzz)).collect::<Vec<_>>());
    let rest = standing(&s.iter().map(|x| f32::from(x.gap)).collect::<Vec<_>>());
    let energy = standing(&(0..s.len()).map(|i| (loud[i] + span[i] + buzz[i] + (1.0 - rest[i])) / 4.0).collect::<Vec<_>>());
    let mut sum = vec![(0.0f32, 0u32); character.classes.len()];
    for (x, e) in s.iter().zip(&energy) {
        let at = &mut sum[usize::from(x.c)];
        *at = (at.0 + e, at.1 + 1);
    }
    let means: Vec<Option<f32>> = sum.iter().map(|&(t, n)| (n > 0).then(|| t / n as f32)).collect();
    let (lo, hi) = means.iter().flatten().fold((f32::MAX, f32::MIN), |(l, h), &m| (l.min(m), h.max(m)));
    let class_energy = means.iter().map(|m| m.filter(|_| hi > lo).map_or(0.5, |m| (m - lo) / (hi - lo))).collect();
    (energy, class_energy)
}

/// The share of its learned weight a class or syllable of `energy` keeps under a steer to `e`: a
/// bell `ENERGY_WIDTH` wide, 1 at the steer and never 0, so the steer leans on what was learned
/// and rules nothing out. How hard it leans grows with the steer's distance from the middle: at
/// 0.5 every weight is 1 and the draw is the learned one, and at 0 and 1 the bell is whole. Before
/// 2026-12-22 the bell was whole at every energy, so a steer to the middle left out the calmest
/// and the liveliest syllables alike (each kept 0.14 of its weight).
fn near(energy: f32, e: f32) -> f64 {
    let d = f64::from(energy - e) / f64::from(ENERGY_WIDTH);
    let lean = from_middle(e).abs().min(1.0);
    1.0 + lean * ((-0.5 * d * d).exp() - 1.0)
}

impl Loaded {
    /// Checks a character and indexes it. An error names the first thing wrong.
    pub fn new(character: Character) -> Result<Self, String> {
        if (character.frame_ms - 10.0).abs() > 1e-3 {
            return Err(format!("character {}: frame_ms {} is not 10", character.name, character.frame_ms));
        }
        if character.syllables.is_empty() {
            return Err(format!("character {}: no syllables", character.name));
        }
        let mut by_class: HashMap<i32, Vec<usize>> = HashMap::new();
        let mut tone = Vec::with_capacity(character.syllables.len());
        for (i, s) in character.syllables.iter().enumerate() {
            let n = s.st.len();
            if n < 1 || s.db.len() != n || s.bright.len() != n || s.buzz.len() != n {
                return Err(format!("character {}: syllable {i} holds {n} pitch frames and its other tracks differ, or it is empty", character.name));
            }
            if s.st.iter().chain(&s.db).chain(&s.bright).chain(&s.buzz).any(|v| !v.is_finite()) {
                return Err(format!("character {}: syllable {i} holds a value that is not a number", character.name));
            }
            if usize::from(s.c) >= character.classes.len() {
                return Err(format!("character {}: syllable {i} names class {} of {}", character.name, s.c, character.classes.len()));
            }
            by_class.entry(i32::from(s.c)).or_default().push(i);
            let mut b = s.bright.clone();
            b.sort_by(f32::total_cmp);
            tone.push(b[n / 2]);
        }
        let mut next = HashMap::new();
        for n in &character.next {
            if n.to.is_empty() || n.to.iter().any(|&c| c != END && !by_class.contains_key(&c)) {
                return Err(format!("character {}: context {:?} leads to nothing or to a class with no syllable", character.name, n.ctx));
            }
            next.insert(n.ctx.clone(), n.to.clone());
        }
        if !next.contains_key(&Vec::new()) {
            return Err(format!("character {}: no context of length 0 to fall back on", character.name));
        }
        if next[&Vec::new()].iter().all(|&c| c == END) {
            return Err(format!("character {}: every phrase would be empty", character.name));
        }
        let range = character.range_st.unwrap_or(PITCH_ST);
        if !(range[0].is_finite() && range[1].is_finite() && range[0] <= range[1]) {
            return Err(format!("character {}: range_st {range:?} is not a low and a high pitch", character.name));
        }
        let (energy, class_energy) = energies(&character);
        let recital = recital_of(&by_class, &next[&Vec::new()]);
        let home = home_of(&character, range, &tone);
        let ends_of = |s: &Syllable| {
            let (lo, hi) = s.st.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
            let fit = fit_st(range, lo, hi, 0.0);
            [s.st[0] + fit, s.st[s.st.len() - 1] + fit]
        };
        let ends = character.syllables.iter().map(ends_of).collect();
        Ok(Self { character, by_class, next, tone, range, ends, energy, class_energy, recital, home })
    }

    /// The key this character sounds as recorded on. Every other key transposes it by its
    /// distance from this one.
    pub fn home_key(&self) -> u8 {
        self.home
    }

    /// The recordings' own order, for a recital: each syllable by its place in the file, and
    /// `None` where a phrase ended. An error says why this file holds no such order.
    pub fn recital(&self) -> Result<&[Option<usize>], &str> {
        self.recital.as_deref().map_err(String::as_str)
    }

    /// The pitch a performance stays inside, semitones from 1 kHz, on its home key.
    pub fn range_st(&self) -> [f32; 2] {
        self.range
    }

    /// The contexts a draw after the classes `a` then `b` may use, longest first, each with what
    /// followed it in the recordings: the two classes when that context was seen `MIN_SEEN` times
    /// or more, `b` alone on the same terms, and the empty context, always. `Performer::choose`
    /// draws from the first of them and `learned::fit` reads all of them, so the order a
    /// performance is drawn from and the order a recording is scored against are one rule.
    pub fn contexts(&self, a: i32, b: i32) -> impl Iterator<Item = (Vec<i32>, &[i32])> {
        [vec![a, b], vec![b], vec![]].into_iter().filter_map(move |ctx| {
            let to = self.next.get(&ctx).filter(|to| ctx.is_empty() || to.len() >= MIN_SEEN)?;
            Some((ctx, to.as_slice()))
        })
    }
}

/// How far a jump in pitch between two joined syllables is before it weighs 1/e, semitones.
const JOIN_ST: f64 = 9.0;
/// How many times more a syllable weighs when it goes back to where the one before last ended,
/// within `BACK_ST` semitones.
const BACK_WEIGHT: f64 = 3.0;
const BACK_ST: f32 = 1.0;
/// Two syllables with no rest between them and no more than this from one to the next are heard,
/// and cut by the reader, as one.
const MERGE_ST: f32 = 2.5;
/// The most syllables of a class one draw weighs. Chirp's largest class holds 26.
const JOIN_LOOK: usize = 256;

/// SplitMix64: small, seeded and the same on every machine. `state` moves on by one draw.
pub(crate) fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// What steers a performance for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Steer {
    /// 0 plays each syllable as learned; up to 1 stretches it by that share and transposes it by
    /// `STRAY_ST` times that.
    pub stray: f32,
    /// How lively the character is, 0 calm to 1 agitated; `None` draws as learned, with nothing
    /// leaned on. With an energy the classes that may follow keep their learned
    /// weights times `near`, the syllable of the class is drawn the same way, and each rest is
    /// `ENERGY_REST` to the power 1 - 2 x energy times its learned length. At 0.5
    /// (`ENERGY_AS_LEARNED`) nothing is leaned on and the rests are as learned, so the middle
    /// talks as it does with no energy at all. It is read when a syllable is drawn, not inside
    /// one.
    pub energy: Option<f32>,
    /// Recite: play the syllables in the order the recordings went (`Loaded::recital`) in place
    /// of drawing them. Each phrase is played whole with the rests inside it as recorded, then a
    /// rest of `PHRASE_REST` as after an improvised phrase, since the recordings' own silences
    /// between phrases are not kept; after the last phrase comes the first. The stray still
    /// stretches and transposes each syllable, the lift still moves it, and the energy has no draw
    /// to lean on and only moves the rests. A character with no recital improvises as if this were
    /// off.
    pub recite: bool,
    /// Semitones added to a syllable's transposition as it is drawn or recited, up to `LIFT_ST`
    /// either way; the syllable is then kept inside the character's range as before, so a lift
    /// past the range stops at its end. 0 leaves the syllable where it was. It is read when a
    /// syllable is chosen, not inside one.
    pub lift: f32,
}

impl Steer {
    /// Only stray: no energy and no lift, so the draw is the learned one.
    pub fn stray(stray: f32) -> Self {
        Self { stray, ..Self::default() }
    }
}

/// The names `named` knows.
pub const NAMES: [&str; 4] = ["chirp", "Bright", "Low", "Bramble"];

/// Bramble as a creature to play: a policy whose energy and register come from how long a key is
/// held, how high it is and how fast keys follow each other.
pub const BRAMBLE_POLICY: &str = include_str!("characters/bramble.policy.json");

/// Title case keeps the designs distinct from existing lowercase files.
/// The library looks for an exact saved name before it looks here, where case does not count.
pub fn canonical(name: &str) -> Option<&'static str> {
    NAMES.into_iter().find(|n| n.eq_ignore_ascii_case(name))
}

/// Chirp's own character: an original voice written by `scripts/chirp_score.py`, 16 phrases
/// of chirps, glides, warbles, steady beeps and falls. No recording was read for it.
pub fn chirp() -> &'static Loaded {
    static CHIRP: OnceLock<Loaded> = OnceLock::new();
    CHIRP.get_or_init(|| {
        let c: Character = serde_json::from_str(include_str!("characters/chirp.json")).expect("the bundled chirp character parses");
        Loaded::new(c).expect("the bundled chirp character is sound")
    })
}

/// A built-in character by name.
pub fn named(name: &str) -> Option<&'static Loaded> {
    static BRIGHT: OnceLock<Loaded> = OnceLock::new();
    static LOW: OnceLock<Loaded> = OnceLock::new();
    static BRAMBLE: OnceLock<Loaded> = OnceLock::new();
    let (cell, score) = match canonical(name)? {
        // Written by scripts/bramble_score.py.
        "Bramble" => (&BRAMBLE, include_str!("characters/bramble.json")),
        "Bright" => (&BRIGHT, include_str!("characters/bright.json")),
        "Low" => (&LOW, include_str!("characters/low.json")),
        "chirp" => return Some(chirp()),
        _ => return None,
    };
    Some(cell.get_or_init(|| {
        let character = serde_json::from_str(score).expect("bundled character score parses");
        Loaded::new(character).expect("bundled character has valid frames and transitions")
    }))
}

/// What sounds for one 10 ms frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// False in a rest; the other fields then hold nothing to play.
    pub on: bool,
    /// The first frame of a syllable.
    pub start: bool,
    /// Pitch, semitones from 1 kHz, on key 84.
    pub st: f32,
    /// Level, dB under the loudest.
    pub db: f32,
    pub bright: f32,
    pub buzz: f32,
    /// The syllable's median brightness.
    pub tone: f32,
    /// The median pitch of the next 400 ms of this syllable, to pick the octave once for it.
    pub ahead_st: f32,
    /// The syllable it is a frame of, by its place in the character's file.
    pub syllable: usize,
    /// How far the whole syllable was moved from its learned pitch, semitones.
    pub moved: f32,
}

const REST: Frame = Frame { on: false, start: false, st: 0.0, db: -60.0, bright: 0.0, buzz: 0.0, tone: 0.0, ahead_st: 0.0, syllable: 0, moved: 0.0 };

#[derive(Debug, Clone, PartialEq)]
struct Sounding {
    syllable: usize,
    /// Its length as performed, frames.
    len: usize,
    at: usize,
    transpose: f32,
}

/// Improvises in a character, one frame a call. The same seed gives the same performance.
#[derive(Debug, Clone, PartialEq)]
pub struct Performer {
    rng: u64,
    ctx: [i32; 2],
    now: Option<Sounding>,
    /// A syllable drawn and waiting for its rest to pass.
    then: Option<Sounding>,
    rest: u32,
    /// Syllables begun since `restart`.
    pub syllables: u64,
    /// Where a recital goes on: the next place in `Loaded::recital`.
    place: usize,
    /// The recited phrase in hand: the place it began at, and whether a syllable of it has
    /// sounded yet. None between phrases and while nothing has been recited.
    phrase: Option<(usize, bool)>,
    /// Where the last syllable of this phrase ended and where the one before it did, by
    /// `Loaded::ends`: newest first, None at a phrase's start.
    ended: [Option<f32>; 2],
}

impl Performer {
    pub fn new(seed: u64) -> Self {
        Self { rng: seed, ctx: [START, START], now: None, then: None, rest: 0, syllables: 0, place: 0, phrase: None, ended: [None; 2] }
    }

    /// Begin a new phrase at the next frame, on `seed`. A recital goes on from `place`
    /// (`next_phrase` gives where the recordings' next phrase begins; 0 is their first).
    pub fn restart(&mut self, seed: u64, place: usize) {
        *self = Self { place, ..Self::new(seed) };
    }

    /// Where a recital stands: the next place in `Loaded::recital` it will play.
    pub fn place(&self) -> usize {
        self.place
    }

    /// Where a recital would begin its next phrase, for `restart`: the phrase in hand when none
    /// of it has sounded yet, the one after it when some has, and where it stands when it is
    /// between phrases. 0 for a character with no recital.
    pub fn next_phrase(&self, c: &Loaded) -> usize {
        let Ok(order) = c.recital() else { return 0 };
        let n = order.len().max(1);
        match self.phrase {
            None => self.place % n,
            Some((began, false)) => began % n,
            // Past the end of the phrase in hand; a recital with no end in it starts over.
            Some((_, true)) => (0..n).map(|i| (self.place + i) % n).find(|&i| order[i].is_none()).map_or(0, |end| (end + 1) % n),
        }
    }

    fn draw(&mut self) -> u64 {
        splitmix64(&mut self.rng)
    }

    fn pick(&mut self, n: usize) -> usize {
        (self.draw() % n.max(1) as u64) as usize
    }

    /// Evenly in -1 to 1.
    fn spread(&mut self) -> f32 {
        (self.draw() >> 11) as f32 / (1u64 << 52) as f32 - 1.0
    }

    /// Evenly in 0 to 1, 1 left out.
    fn unit(&mut self) -> f64 {
        (self.draw() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// An index drawn by weight. The weights are over 0, so every index can come up.
    fn weighted(&mut self, w: &[f64]) -> usize {
        let mut x = self.unit() * w.iter().sum::<f64>();
        for (i, &v) in w.iter().enumerate() {
            if x < v {
                return i;
            }
            x -= v;
        }
        w.len().saturating_sub(1)
    }

    /// The next syllable, with the rest before it; a phrase's end gives a longer rest and a new
    /// phrase. A context seen fewer than `MIN_SEEN` times backs off to a shorter one
    /// (`Loaded::contexts`).
    ///
    /// With no `energy` every draw is even over what was learned. With one, each learned
    /// occurrence of a class weighs `near` of that class, so the learned order is leaned on and
    /// never replaced: a class that never followed this context is not in the list and cannot be
    /// drawn. A phrase's end weighs the mean of the classes beside it, so after any one context
    /// its chance stays as learned. The length of a phrase still moves with the energy, because
    /// the energy changes which contexts come up: over 500000 draws of Chirp a phrase held
    /// 11.7 syllables with no energy and at 0.5, 13.3 at 0 and 7.8 at 1.
    ///
    /// The syllable of the class is weighed by how it joins the one before it (`joined`), with an
    /// energy or without. The first of a phrase joins nothing and is drawn as said above. Either
    /// way it is one draw, so the order of the classes is the same whatever the syllables weigh.
    ///
    /// With `recite` and a character that holds its recordings' order, nothing is drawn but the
    /// rest after a phrase: the next syllable is the next of the recital (`recite`).
    ///
    /// `lift` is added to the syllable's transposition. It takes no draw, so the syllables and
    /// their order are the ones chosen without it.
    fn choose(&mut self, c: &Loaded, stray: f32, energy: Option<f32>, recite: bool, lift: f32) {
        let rest = |frames: u32| match energy {
            None => frames,
            Some(e) => (frames as f32 * ENERGY_REST.powf(-from_middle(e) as f32)).round() as u32,
        };
        if let Some(order) = c.recital().ok().filter(|_| recite) {
            return self.recite(c, order, stray, lift, rest);
        }
        for _ in 0..8 {
            let [a, b] = self.ctx;
            let (_, to) = c.contexts(a, b).next().expect("a loaded character has the empty context");
            let class = match energy {
                None => to[self.pick(to.len())],
                Some(e) => {
                    let of: Vec<Option<f64>> = to.iter().map(|&k| (k != END).then(|| near(c.class_energy[k as usize], e))).collect();
                    let classes = of.iter().flatten().count();
                    let end = if classes == 0 { 1.0 } else { of.iter().flatten().sum::<f64>() / classes as f64 };
                    let w: Vec<f64> = of.iter().map(|k| k.unwrap_or(end)).collect();
                    to[self.weighted(&w)]
                }
            };
            if class == END {
                // An empty phrase is drawn again, with no rest added.
                if b != START {
                    self.rest += rest(PHRASE_REST[0] + self.pick((PHRASE_REST[1] - PHRASE_REST[0]) as usize) as u32);
                }
                self.ctx = [START, START];
                self.ended = [None; 2];
                continue;
            }
            let of = &c.by_class[&class];
            let syllable = match (self.ended[0], energy) {
                (None, None) => of[self.pick(of.len())],
                _ => self.joined(c, of, energy, stray),
            };
            let s = &c.character.syllables[syllable];
            if b != START {
                self.rest += rest(u32::from(s.gap));
            }
            self.sound(c, syllable, stray, lift);
            self.ctx = [b, class];
            return;
        }
        // Eight empty phrases in a row: rest a frame and try again at the next.
        self.rest += 1;
    }

    /// One of the syllables `of` a class, drawn by how it would join the last one: the nearer its
    /// first pitch to where that ended the more it weighs (`JOIN_ST`), and `BACK_WEIGHT` times as
    /// much when it goes back to where the one before that ended, as a trill does. The recordings
    /// do both more often than an even draw does.
    ///
    /// A syllable that would run into the last with no rest and no jump over `MERGE_ST` weighs the
    /// mean of the others. Near as it is, it would weigh the most, and two syllables would be
    /// heard as one long one; the mean leaves that as likely in this draw as an even one would.
    /// With only such ones to draw from, all weigh the same. An energy leans on the weights
    /// (`near`), and on the mean with them.
    ///
    /// The pitches are the learned ones inside the range (`Loaded::ends`), with no stray and no
    /// lift. A stray can carry a syllable from just past `MERGE_ST` to under it, so the span that
    /// weighs the mean grows with it, by `STRAY_ST` at the most. That is all a stray does here,
    /// and a lift does nothing.
    ///
    /// At most `JOIN_LOOK` are weighed, held on the stack. Of a larger class it is every second,
    /// third and so on, from a place drawn anew each time. That place is read off the state of the
    /// draws and does not move it on, so the classes come in the same order. The count of
    /// syllables would not do: classes that come round in step with it show the same part always.
    fn joined(&mut self, c: &Loaded, of: &[usize], energy: Option<f32>, stray: f32) -> usize {
        let step = of.len().div_ceil(JOIN_LOOK).max(1);
        let from = (splitmix64(&mut !self.rng) % step as u64) as usize;
        let looked = || of.iter().skip(from).step_by(step).copied();
        let mut w = [1.0f64; JOIN_LOOK];
        let mut n = 0;
        for (w, i) in w.iter_mut().zip(looked()) {
            *w = energy.map_or(1.0, |e| near(c.energy[i], e));
            n += 1;
        }
        if let [Some(last), before] = self.ended {
            let runs_in = MERGE_ST + STRAY_ST * stray;
            let jump = |i: usize| Some((c.ends[i][0] - last).abs()).filter(|j| c.character.syllables[i].gap > 0 || *j > runs_in);
            let (mut sum, mut apart) = (0.0, 0.0);
            for (w, i) in w.iter_mut().zip(looked()) {
                let Some(jump) = jump(i) else { continue };
                let back = before.is_some_and(|b| (c.ends[i][0] - b).abs() < BACK_ST);
                apart += *w;
                *w *= (-f64::from(jump) / JOIN_ST).exp() * if back { BACK_WEIGHT } else { 1.0 };
                sum += *w;
            }
            // The ones that run in, once the mean of the others is known.
            for (w, _) in w.iter_mut().zip(looked()).filter(|(_, i)| apart > 0.0 && jump(*i).is_none()) {
                *w *= sum / apart;
            }
        }
        of[from + step * self.weighted(&w[..n])]
    }

    /// Queue `syllable` as the next to sound, stretched and transposed by `stray` and moved by
    /// `lift` semitones.
    fn sound(&mut self, c: &Loaded, syllable: usize, stray: f32, lift: f32) {
        self.ended = [Some(c.ends[syllable][1]), self.ended[0]];
        let n = c.character.syllables[syllable].st.len() as f32;
        let len = ((n * (1.0 + stray * self.spread())).round() as usize).max(1);
        // Two draws summed: nearer the middle than one, and inside 2 standard deviations.
        let transpose = stray * STRAY_ST * (self.spread() + self.spread());
        // No lift adds nothing at all, so a frame chosen without one keeps every bit it had.
        let transpose = if lift == 0.0 { transpose } else { transpose + lift };
        self.then = Some(Sounding { syllable, len, at: 0, transpose });
    }

    /// The next syllable of the recital `order`, with the rest before it. Inside a phrase that
    /// rest is the one recorded before the syllable. A phrase's end gives the rest an improvised
    /// phrase's end does, and the first syllable of a phrase comes with none of its own.
    fn recite(&mut self, c: &Loaded, order: &[Option<usize>], stray: f32, lift: f32, rest: impl Fn(u32) -> u32) {
        let n = order.len();
        // One pass at most finds a syllable: a loaded character's count holds at least one.
        for _ in 0..=n {
            let at = self.place % n;
            self.place = (at + 1) % n;
            let Some(syllable) = order[at] else {
                if self.phrase.take().is_some() {
                    self.rest += rest(PHRASE_REST[0] + self.pick((PHRASE_REST[1] - PHRASE_REST[0]) as usize) as u32);
                }
                self.ctx = [START, START];
                self.ended = [None; 2];
                continue;
            };
            let s = &c.character.syllables[syllable];
            match self.phrase {
                Some(_) => self.rest += rest(u32::from(s.gap)),
                None => self.phrase = Some((at, false)),
            }
            self.sound(c, syllable, stray, lift);
            // The context an improvisation would go on from, should the recital be switched off.
            self.ctx = [self.ctx[1], i32::from(s.c)];
            return;
        }
        self.rest += 1;
    }

    /// The next 10 ms, steered by `steer`. A stray that is not a number is 0, an energy that is
    /// not one is none, and both are held inside 0 to 1. A lift that is not a number is 0, and it
    /// is held inside `LIFT_ST` either way.
    pub fn frame(&mut self, c: &Loaded, steer: Steer) -> Frame {
        let stray = if steer.stray.is_finite() { steer.stray.clamp(0.0, 1.0) } else { 0.0 };
        let energy = steer.energy.filter(|e| e.is_finite()).map(|e| e.clamp(0.0, 1.0));
        let lift = if steer.lift.is_finite() { steer.lift.clamp(-LIFT_ST, LIFT_ST) } else { 0.0 };
        if self.now.is_none() {
            if self.then.is_none() {
                self.choose(c, stray, energy, steer.recite, lift);
            }
            if self.rest > 0 {
                self.rest -= 1;
                return REST;
            }
            self.now = self.then.take();
            if self.now.is_some() {
                self.syllables += 1;
                if let Some((_, sounded)) = &mut self.phrase {
                    *sounded = true;
                }
            }
        }
        let Some(mut s) = self.now.take() else { return REST };
        let u = &c.character.syllables[s.syllable];
        let last = (u.st.len() - 1) as f32;
        // Where frame `i` of the performed syllable falls in the learned one.
        let at = |i: usize| if s.len < 2 { 0.0 } else { (i as f32 * last / (s.len - 1) as f32).min(last) };
        let read = |v: &[f32], x: f32| {
            let i = x.floor() as usize;
            let j = (i + 1).min(v.len() - 1);
            v[i] + (v[j] - v[i]) * (x - i as f32)
        };
        // Keep the whole syllable inside the range, as one move, so its shape stays.
        let (lo, hi) = u.st.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
        let fit = fit_st(c.range, lo, hi, s.transpose);
        let x = at(s.at);
        let mut ahead: Vec<f32> = (s.at..s.len.min(s.at + 40)).map(|i| read(&u.st, at(i)) + fit).collect();
        ahead.sort_by(f32::total_cmp);
        let f = Frame {
            on: true,
            start: s.at == 0,
            st: read(&u.st, x) + fit,
            db: read(&u.db, x),
            bright: read(&u.bright, x),
            buzz: read(&u.buzz, x),
            tone: c.tone[s.syllable],
            ahead_st: ahead[ahead.len() / 2],
            syllable: s.syllable,
            moved: fit,
        };
        s.at += 1;
        if s.at < s.len {
            self.now = Some(s);
        }
        f
    }
}

/// The wave form a syllable plays on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wave {
    Triangle,
    Sawtooth,
    Pulse,
}

/// A syllable's pitch, brightness and buzz as learned, frame by frame: what its wave form is
/// chosen from.
#[derive(Debug, Clone, Copy)]
struct Learned<'a> {
    st: &'a [f32],
    bright: &'a [f32],
    buzz: &'a [f32],
}

impl<'a> From<&'a Syllable> for Learned<'a> {
    fn from(s: &'a Syllable) -> Self {
        Self { st: &s.st, bright: &s.bright, buzz: &s.buzz }
    }
}

/// One panel's knobs for a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Knobs {
    /// SCALE: 0 for 16', 1 for 8', 2 for 4', 3 for 2'.
    pub scale: u8,
    /// COARSE, semitones, -7 to 7.
    pub coarse: f32,
    pub wave: Wave,
    /// CUTOFF, 0 to 1.
    pub cutoff: f32,
    /// SG MODULATION from MG1, 0 to 1, with MG1 at `MG1_FREQ`.
    pub depth: f32,
    /// The panel's mixer volume, 0 to 1.
    pub volume: f32,
}

/// The pitch of key 84 at 4', semitones from 1 kHz: C6, 1046.5 Hz.
pub const KEY_84_ST: f32 = 0.787;
/// MG1's rate knob while a character plays: audio rate, where SG modulation reads as buzz.
pub const MG1_FREQ: f32 = 0.8;
/// The median brightness of a syllable at which `by_median` leaves the triangle.
pub const WAVE_AT: f32 = 0.28;
/// CUTOFF on a triangle, whose brightness the filter does not move (`TRIANGLE_BRIGHT`).
pub const TRIANGLE_CUTOFF: f32 = 0.6;
/// The brightness of a triangle, least and most: what it read at any cutoff, on keys 60 and 84.
const TRIANGLE_BRIGHT: [f32; 2] = [0.07, 0.11];
/// A frame is left out by a wave form when its brightness lies further than this outside what the
/// wave form reads there, octaves.
const BRIGHT_MISS: f32 = 0.1;
/// The most frames of a syllable `wave_for` looks at. Chirp's longest holds 28.
const WAVE_LOOK: usize = 128;

/// The mixer law: level under the top against the volume knob. From 0.30 up it is the CH1 VOLUME
/// table of reference/measured-response.md ("Mixer law", 2026-12-14); under 0.30 it is a straight
/// line on from it, not measured.
const VOLUME: [(f32, f32); 8] = [(-30.0, 0.16), (-26.0, 0.2), (-16.9, 0.30), (-13.0, 0.35), (-6.8, 0.45), (-2.9, 0.55), (-0.6, 0.65), (0.0, 0.70)];
/// CUTOFF at each column of a brightness or level row.
const CUTOFF: [f32; 4] = [0.35, 0.5, 0.65, 0.8];
/// The keys the brightness and level tables were read on.
const TABLE_KEYS: [f32; 3] = [72.0, 84.0, 96.0];
/// A pitch that sounds, semitones from 1 kHz, and the reading there at each `CUTOFF`.
type Row = (f32, [f32; 4]);
/// Sawtooth brightness, PEAK 0, per key of `TABLE_KEYS`, by the pitch SCALE put the oscillator
/// at. The filter follows the key and not SCALE, so a higher key is brighter at one pitch and a
/// higher pitch is duller on one key. Read from one take on LEFT, 2026-12-22
/// (recordings/grammar/probe2.wav). Outside the pitches read on a key, the nearest row stands.
const SAWTOOTH: [&[Row]; 3] = [
    &[(-23.1, [0.88, 1.16, 1.3, 1.38]), (-11.3, [0.55, 0.86, 1.04, 1.13]), (0.7, [0.15, 0.54, 0.75, 0.86])],
    &[(-23.1, [1.08, 1.27, 1.34, 1.34]), (-11.3, [0.81, 1.03, 1.12, 1.12]), (0.8, [0.47, 0.76, 0.86, 0.87]), (12.8, [0.13, 0.44, 0.56, 0.57])],
    &[(-11.3, [0.95, 1.1, 1.11, 1.11]), (0.8, [0.65, 0.84, 0.86, 0.86]), (12.8, [0.33, 0.54, 0.56, 0.56]), (24.8, [0.06, 0.21, 0.23, 0.23])],
];
/// Pulse brightness, as `SAWTOOTH`, from the same take.
const PULSE: [&[Row]; 3] = [
    &[(-23.1, [1.69, 1.91, 2.05, 2.11]), (-11.3, [1.22, 1.71, 1.84, 1.93]), (0.7, [0.43, 1.27, 1.65, 1.75])],
    &[(-23.1, [1.85, 2.03, 2.1, 2.11]), (-11.3, [1.63, 1.83, 1.91, 1.92]), (0.8, [1.14, 1.63, 1.7, 1.7]), (12.8, [0.42, 1.07, 1.3, 1.34])],
    &[(-11.3, [1.84, 1.99, 2.02, 2.03]), (0.8, [1.56, 1.78, 1.79, 1.79]), (12.8, [0.89, 1.28, 1.35, 1.36]), (24.8, [0.2, 0.48, 0.51, 0.52])],
];
/// How much louder than the triangle a sawtooth is, dB, at one volume knob, key and pitch: rows and
/// columns as `SAWTOOTH`, from the same take. The triangle beside each row is the cell with the
/// modulation at depth 0.1, which moves no wave form's level by more than 0.4 dB.
const SAWTOOTH_DB: [&[Row]; 3] = [
    &[(-23.1, [4.0, 3.87, 3.72, 3.62]), (-11.3, [3.53, 3.6, 3.51, 3.44]), (0.7, [2.52, 3.2, 3.26, 3.25])],
    &[(-23.1, [4.2, 3.97, 3.82, 3.74]), (-11.3, [3.72, 3.67, 3.59, 3.55]), (0.8, [3.22, 3.43, 3.44, 3.44]), (12.8, [1.98, 3.01, 3.24, 3.32])],
    &[(-11.3, [3.89, 3.74, 3.66, 3.62]), (0.8, [3.46, 3.52, 3.52, 3.53]), (12.8, [2.82, 3.26, 3.39, 3.46]), (24.8, [1.19, 2.94, 3.4, 3.6])],
];
/// The same for a pulse, which the filter thins as the pitch rises.
const PULSE_DB: [&[Row]; 3] = [
    &[(-23.1, [1.23, 1.1, 1.02, 0.97]), (-11.3, [-0.09, 0.55, 0.58, 0.58]), (0.7, [-2.8, -1.1, -0.37, -0.09])],
    &[(-23.1, [1.3, 1.2, 1.13, 1.09]), (-11.3, [0.69, 0.76, 0.78, 0.78]), (0.8, [-0.95, -0.01, 0.21, 0.31]), (12.8, [-4.17, -2.13, -1.16, -0.61])],
    &[(-11.3, [0.24, 0.28, 0.3, 0.32]), (0.8, [-0.89, -0.36, -0.21, -0.11]), (12.8, [-3.36, -1.9, -1.19, -0.84]), (24.8, [-7.86, -5.2, -3.83, -3.0])],
];
/// A pitch that sounds, semitones from 1 kHz, and the modulation index (`index`) for each buzz.
type Buzz = (f32, &'static [(f32, f32)]);
/// Buzz against the modulation index with MG1 at 0.8, read from the pitch up as the recordings
/// are. Each wave form has rows of its own, because the lines round every overtone count too: at
/// 1 kHz CC 5 reads 0.05 on a triangle, 0.19 on a sawtooth and 0.45 on a pulse.
///
/// The steps between CC 0 and 13 come from a model of the probe's tone, the median over keys 72 to
/// 96 and CUTOFF 0.35 to 0.65. Where probe.wav and probe2.wav hold a cell that kept its pitch the
/// model is within 0.03 of it. No probe has a pulse under MG1. A recital played on the synth has:
/// its 866 modulated frames that could be lined up read 0.064 from these rows on the mean, 0.071
/// on a pulse. On a triangle one row serves from -11.3 semitones up.
const TRIANGLE_BUZZ: &[Buzz] = &[
    (-23.1, &[(0.0, 0.0), (0.02, 0.57), (0.47, 1.03)]),
    (-11.3, &[(0.0, 0.0), (0.05, 0.38), (0.12, 0.61), (0.18, 0.76), (0.31, 0.99), (0.41, 1.2)]),
];
const SAWTOOTH_BUZZ: &[Buzz] = &[
    (-23.1, &[(0.0, 0.0), (0.06, 0.57), (0.43, 1.03)]),
    (-11.3, &[(0.0, 0.0), (0.04, 0.09), (0.16, 0.3), (0.25, 0.49), (0.47, 1.18)]),
    (0.8, &[(0.0, 0.0), (0.06, 0.19), (0.19, 0.38), (0.31, 0.61), (0.47, 0.99), (0.55, 1.19)]),
    (12.8, &[(0.0, 0.0), (0.1, 0.38), (0.22, 0.58), (0.35, 0.77), (0.43, 0.92), (0.57, 1.22)]),
    (24.8, &[(0.0, 0.0), (0.03, 0.34), (0.15, 0.76), (0.37, 1.15), (0.63, 1.54)]),
];
const PULSE_BUZZ: &[Buzz] = &[
    (-23.1, &[(0.0, 0.0), (0.16, 0.57)]),
    (-11.3, &[(0.0, 0.0), (0.09, 0.09), (0.15, 0.14), (0.37, 0.3), (0.54, 0.49), (0.59, 1.2)]),
    (0.8, &[(0.0, 0.0), (0.03, 0.09), (0.16, 0.19), (0.31, 0.29), (0.45, 0.38), (0.61, 0.61), (0.69, 0.99), (0.7, 1.2)]),
    (12.8, &[(0.0, 0.0), (0.04, 0.17), (0.19, 0.38), (0.41, 0.58), (0.59, 0.77), (0.71, 1.07), (0.73, 1.22)]),
    (24.8, &[(0.0, 0.0), (0.02, 0.34), (0.14, 0.76), (0.4, 1.15), (0.59, 1.54)]),
];
/// How much brighter than `TRIANGLE_BRIGHT` a triangle reads at a modulation index, octaves: 0.05
/// at 523 Hz and 0.11 at 1 kHz with CC 13 in probe2.wav, and the model of its tone between. Higher
/// up the same index gives up to 0.05 less.
const TRIANGLE_LIFT: [(f32, f32); 4] = [(0.0, 0.0), (0.49, 0.05), (0.99, 0.11), (1.2, 0.14)];
/// The pitch a modulation depth adds, semitones: (depth, shift). Read where the pitch held:
/// 0.8 at depth 0.1 at four pitches, 2.5 at 0.25 and 6.6 at 0.5 at the lowest.
const SHIFT: [(f32, f32); 4] = [(0.0, 0.0), (0.1, 0.8), (0.25, 2.5), (0.5, 6.6)];
/// MG1's rate at `MG1_FREQ`, Hz: the spacing of the lines it put round a tone in probe2.wav.
const MG1_HZ: f32 = 265.3;
/// Half the pitch swing of each step of SG MODULATION: (cents, CC). Fitted to the lines in
/// probe.wav and probe2.wav at CC 13, 32 and 64, and to an earlier probe at CC 2 to 5.
const HALF_SWING: [(f32, f32); 8] = [(0.0, 1.0), (46.0, 2.0), (103.0, 3.0), (156.0, 4.0), (208.0, 5.0), (537.0, 13.0), (1229.0, 32.0), (2214.0, 64.0)];
/// The modulation index of the line next to the tone, for each cent of half swing and each time
/// the pitch goes into MG1's rate: 8 ln 2 / (1200 pi^2), for the triangle MG1 plays.
const INDEX_PER_CENT: f32 = 4.682e-4;
/// The largest index a pitch is taken to live with. Over it the lines beside the tone grow as tall
/// as the tone, and the reader takes one of them for the pitch. From a model of the probe's sound:
/// no take with this cap in it has been made.
const CAP_INDEX: f32 = 1.15;
/// Under this pitch the index does not say where the pitch goes, so one step stands for all of it:
/// in the model the pitch went between CC 15 and 20 from 470 to 630 Hz. Lower down it held to
/// CC 20 at 440 Hz and CC 32 at 260 Hz, so there the step is a cautious one.
const CAP_FROM_HZ: f32 = 650.0;
const CAP_LOW_CC: u8 = 13;

/// The reading at each `CUTOFF` for `key` held and `st` sounding, between the rows read.
fn row_at(tables: &[&[Row]; 3], key: f32, st: f32) -> [f32; 4] {
    let at = |rows: &[Row]| -> [f32; 4] {
        let (first, last) = (rows[0], rows[rows.len() - 1]);
        if st <= first.0 {
            return first.1;
        }
        for w in rows.windows(2) {
            if st <= w[1].0 {
                let t = (st - w[0].0) / (w[1].0 - w[0].0);
                return std::array::from_fn(|i| w[0].1[i] + t * (w[1].1[i] - w[0].1[i]));
            }
        }
        last.1
    };
    let k = ((key - TABLE_KEYS[0]) / 12.0).clamp(0.0, 2.0);
    let (lo, t) = (if k >= 1.0 { 1 } else { 0 }, k.fract() + if k >= 2.0 { 1.0 } else { 0.0 });
    let (a, b) = (at(tables[lo]), at(tables[lo + 1]));
    std::array::from_fn(|i| a[i] + t * (b[i] - a[i]))
}

/// The CUTOFF that reads `want` on a row; held at the row's ends.
fn cutoff_for(row: [f32; 4], want: f32) -> f32 {
    if want <= row[0] {
        return CUTOFF[0];
    }
    for i in 1..4 {
        if want <= row[i] {
            let d = row[i] - row[i - 1];
            return if d <= 1e-6 { CUTOFF[i] } else { CUTOFF[i - 1] + (want - row[i - 1]) / d * (CUTOFF[i] - CUTOFF[i - 1]) };
        }
    }
    CUTOFF[3]
}

/// How much louder than a triangle `wave` sounds at the same volume knob, dB, with `key` held, `st`
/// sounding and CUTOFF at `cutoff`.
fn over_triangle(wave: Wave, key: f32, st: f32, cutoff: f32) -> f32 {
    let row = match wave {
        Wave::Triangle => return 0.0,
        Wave::Sawtooth => row_at(&SAWTOOTH_DB, key, st),
        Wave::Pulse => row_at(&PULSE_DB, key, st),
    };
    let points: [(f32, f32); 4] = std::array::from_fn(|i| (CUTOFF[i], row[i]));
    through(&points, cutoff)
}

/// The wave form by the syllable's median brightness, `tone`, with `held` down and `st` sounding:
/// a triangle under `WAVE_AT`, a sawtooth while it can reach that brightness here, and a pulse past
/// that.
fn by_median(tone: f32, held: f32, st: f32) -> Wave {
    if tone < WAVE_AT {
        Wave::Triangle
    } else if tone <= row_at(&SAWTOOTH, held, st)[3].max(WAVE_AT) {
        Wave::Sawtooth
    } else {
        Wave::Pulse
    }
}

/// The wave form for a whole syllable: the one that leaves the fewest of its frames over
/// `BRIGHT_MISS` from the brightness they ask, whatever CUTOFF does. `up` is how far over its
/// learned pitch the syllable sounds and `held` the key. A triangle counts with what its own
/// modulation adds. Where `usual` leaves as few as any it stays; of two others that tie, the
/// plainer one.
///
/// It runs once a syllable and looks at `WAVE_LOOK` frames at the most, evenly spread, so a long
/// syllable costs no more than a middling one.
fn wave_for(s: Learned, up: f32, held: f32, usual: Wave) -> Wave {
    const ORDER: [Wave; 3] = [Wave::Triangle, Wave::Sawtooth, Wave::Pulse];
    let mut out = [0u32; 3];
    for i in (0..s.st.len()).step_by(s.st.len().div_ceil(WAVE_LOOK).max(1)) {
        let (st, bright) = (s.st[i] + up, s.bright[i]);
        let (saw, pulse) = (row_at(&SAWTOOTH, held, st), row_at(&PULSE, held, st));
        let triangle = TRIANGLE_BRIGHT.map(|b| b + triangle_lift(depth_for(Wave::Triangle, s.buzz[i], st), st));
        for (n, [low, high]) in out.iter_mut().zip([triangle, [saw[0], saw[3]], [pulse[0], pulse[3]]]) {
            *n += u32::from((low - bright).max(bright - high) > BRIGHT_MISS);
        }
    }
    let least = out.into_iter().min().unwrap_or(0);
    let fits = |w: &Wave| out[*w as usize] == least;
    if fits(&usual) { usual } else { ORDER.into_iter().find(fits).unwrap_or(usual) }
}

/// The deepest SG MODULATION, as the CC sent, at which `st` sounding still reads as its own pitch.
///
/// From `CAP_FROM_HZ` up it is the last whole step whose index is at or under `CAP_INDEX`: CC 25 at
/// 659 Hz, 16 at 1 kHz, 7 at 2 kHz, 4 at 4 kHz. Under `CAP_FROM_HZ` it is `CAP_LOW_CC`. It never
/// falls under CC 1, which does not move the pitch at all.
///
/// `st` is the pitch asked. COARSE holds the oscillator under it by what the modulation adds, so
/// the index that sounds is a little under the one worked out here.
fn deepest(st: f32) -> u8 {
    let hz = 1000.0 * (st / 12.0).exp2();
    if hz < CAP_FROM_HZ {
        return CAP_LOW_CC;
    }
    through(&HALF_SWING, CAP_INDEX / index_per_cent(st)).floor() as u8
}

/// The modulation index each cent of half swing gives with `st` sounding (`INDEX_PER_CENT`).
fn index_per_cent(st: f32) -> f32 {
    INDEX_PER_CENT * 1000.0 * (st / 12.0).exp2() / MG1_HZ
}

/// The modulation depth at which `wave` reads `buzz` with `st` sounding, between the pitches read,
/// and no deeper than the pitch can take (`deepest`). Past that a frame buzzes less than was asked
/// and keeps its pitch.
fn depth_for(wave: Wave, buzz: f32, st: f32) -> f32 {
    if buzz <= 0.0 {
        return 0.0;
    }
    let rows = match wave {
        Wave::Triangle => TRIANGLE_BUZZ,
        Wave::Sawtooth => SAWTOOTH_BUZZ,
        Wave::Pulse => PULSE_BUZZ,
    };
    let (first, last) = (rows[0], rows[rows.len() - 1]);
    let asked = if st <= first.0 {
        through(first.1, buzz)
    } else if let Some(w) = rows.windows(2).find(|w| st <= w[1].0) {
        let t = (st - w[0].0) / (w[1].0 - w[0].0);
        let (a, b) = (through(w[0].1, buzz), through(w[1].1, buzz));
        a + t * (b - a)
    } else {
        through(last.1, buzz)
    };
    through(&HALF_SWING, asked / index_per_cent(st)).min(f32::from(deepest(st))) / 127.0
}

/// How much brighter a triangle reads with the modulation at `depth` and `st` sounding.
fn triangle_lift(depth: f32, st: f32) -> f32 {
    let swing = HALF_SWING.map(|(cents, cc)| (cc, cents));
    through(&TRIANGLE_LIFT, through(&swing, depth * 127.0) * index_per_cent(st))
}

/// `x` through a table of (x, y) rising in x, held at its ends.
fn through(table: &[(f32, f32)], x: f32) -> f32 {
    let (first, last) = (table[0], table[table.len() - 1]);
    if x <= first.0 {
        return first.1;
    }
    for w in table.windows(2) {
        if x <= w[1].0 {
            let t = (x - w[0].0) / (w[1].0 - w[0].0);
            return w[0].1 + t * (w[1].1 - w[0].1);
        }
    }
    last.1
}

/// The pitch a modulation `depth` (an SG MODULATION knob) adds while a character plays, semitones,
/// held at the last depth it was read at.
pub fn shift_st(depth: f32) -> f32 {
    through(&SHIFT, depth)
}

/// The volume knob of a character's loudest frame.
pub fn loudest() -> f32 {
    VOLUME[VOLUME.len() - 1].1
}

/// Turns frames into knobs, keeping the octave and the wave form between frames.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Voice {
    scale: Option<u8>,
    wave: Option<Wave>,
}

impl Voice {
    /// The pitch a scale's middle sounds at on key 84, semitones from 1 kHz.
    fn centre(scale: u8) -> f32 {
        KEY_84_ST + 12.0 * (f32::from(scale) - 2.0)
    }

    /// The knobs for `f`, a frame performed from `c`, with `key` held. The oscillator follows the
    /// key, so the key transposes the performance and does not enter the pitch knobs; it only moves
    /// which cutoff gives a brightness and which wave form a syllable takes. The character's home
    /// key does enter them: it is the key the frame's own pitch sounds on. A rest gives the last
    /// octave and wave form at volume 0.
    pub fn knobs(&mut self, f: &Frame, key: u8, c: &Loaded) -> Knobs {
        let s = &c.character.syllables[f.syllable];
        self.turn(f, key, c.home, s.into())
    }

    /// `knobs`, for a character at home on `home`, from a frame of the syllable `s`.
    fn turn(&mut self, f: &Frame, key: u8, home: u8, s: Learned) -> Knobs {
        if !f.on {
            return Knobs {
                scale: self.scale.unwrap_or(3),
                coarse: 0.0,
                wave: self.wave.unwrap_or(Wave::Triangle),
                cutoff: TRIANGLE_CUTOFF,
                depth: 0.0,
                volume: 0.0,
            };
        }
        // What the listener hears: the performance's pitch, moved by the key from the home key.
        let (held, sounding) = (f32::from(key), f.st + f32::from(key) - f32::from(home));
        // The pitch knobs are stated on key 84, and the home key sounds this far above them.
        let lift = f32::from(home) - f32::from(STATED_KEY);
        let wave = match self.wave {
            Some(w) if !f.start => w,
            _ => wave_for(s, f.moved + sounding - f.st, held, by_median(f.tone, held, sounding)),
        };
        // Over the reach of SCALE and COARSE the pitch is held at the top, and what the modulation
        // adds still comes on top of that. The depth is one that both pitches can take.
        let top = reach_st(home)[1];
        let held_at = |st: f32| depth_for(wave, f.buzz, sounding + (f.st.min(st) - f.st));
        let depth = held_at(top);
        let depth = depth.min(held_at(top + through(&SHIFT, depth)));
        // The modulation raises the mean pitch; COARSE takes it back out.
        let want = f.st - lift - through(&SHIFT, depth);
        let nearest = |p: f32| (0u8..4).min_by(|&a, &b| (p - Self::centre(a)).abs().total_cmp(&(p - Self::centre(b)).abs())).unwrap_or(3);
        let scale = match self.scale {
            // Inside COARSE's reach the octave stays, so the switch moves as seldom as it can.
            Some(s) if (want - Self::centre(s)).abs() <= 7.0 => s,
            _ => {
                let s = nearest(f.ahead_st - lift);
                if (want - Self::centre(s)).abs() <= 7.0 { s } else { nearest(want) }
            }
        };
        let cutoff = match wave {
            Wave::Triangle => TRIANGLE_CUTOFF,
            Wave::Sawtooth => cutoff_for(row_at(&SAWTOOTH, held, sounding), f.bright),
            Wave::Pulse => cutoff_for(row_at(&PULSE, held, sounding), f.bright),
        };
        (self.scale, self.wave) = (Some(scale), Some(wave));
        // The wave form's own level comes out here, so one level asked is one level heard. The knob
        // still ends at 0.70: a pulse high up that asks for more than that sounds under it.
        let db = f.db.max(-30.0) - over_triangle(wave, held, sounding, cutoff);
        Knobs { scale, coarse: (want - Self::centre(scale)).clamp(-7.0, 7.0), wave, cutoff, depth, volume: through(&VOLUME, db) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn designed_voices_have_playable_recitals_and_aliases() {
        for (name, alias) in [("Bright", "bright"), ("Low", "LOW"), ("Bramble", "bramble")] {
            let voice = named(name).expect("the voice is built in");
            assert_eq!(voice.character.name, name);
            assert!(std::ptr::eq(voice, named(alias).unwrap()));
            assert!((48..=96).contains(&voice.home_key()));
            let score = voice.recital().unwrap();
            assert_eq!(score.iter().flatten().count(), voice.character.syllables.len());
            assert!(score.iter().any(Option::is_none));
            crate::settings::check_stage_character(alias).unwrap();
        }
    }

    #[test]
    fn the_bundled_chirp_character_loads_and_holds_what_its_score_says() {
        let d = chirp();
        assert_eq!(d.character.name, "chirp");
        assert_eq!(d.character.syllables.len(), 154);
        assert_eq!(d.character.syllables.iter().map(|s| s.st.len()).sum::<usize>(), 1274);
        assert_eq!(named("chirp").map(|l| l.character.classes.len()), Some(19));
        assert!(named("whale").is_none());
    }

    /// A character is found by its own name alone, and Robot is a Stage mode. Seen failing with
    /// `canonical` giving this character for "robot".
    #[test]
    fn robot_names_no_character() {
        for name in ["robot", "Robot", "ROBOT"] {
            assert_eq!(canonical(name), None, "{name}");
            assert!(named(name).is_none(), "{name}");
        }
    }

    #[test]
    fn a_character_that_is_not_sound_is_refused_with_the_reason() {
        let good = chirp().character.clone();
        let broken = |f: &dyn Fn(&mut Character)| {
            let mut c = good.clone();
            f(&mut c);
            Loaded::new(c).unwrap_err()
        };
        assert!(broken(&|c| c.frame_ms = 5.0).contains("frame_ms 5 is not 10"));
        assert!(broken(&|c| c.syllables.clear()).contains("no syllables"));
        assert!(broken(&|c| c.syllables[3].db.pop().map(|_| ()).unwrap()).contains("syllable 3"));
        assert!(broken(&|c| c.syllables[0].st[0] = f32::NAN).contains("not a number"));
        assert!(broken(&|c| c.syllables[0].c = 999).contains("class 999"));
        assert!(broken(&|c| c.next.retain(|n| !n.ctx.is_empty())).contains("length 0"));
        assert!(broken(&|c| c.next[0].to = vec![777]).contains("no syllable"));
        assert!(broken(&|c| c.range_st = Some([3.0, -3.0])).contains("range_st"));
    }

    /// 20 s of Chirp on `seed`.
    fn perform(seed: u64, stray: f32) -> Vec<Frame> {
        let mut p = Performer::new(seed);
        (0..2000).map(|_| p.frame(chirp(), Steer::stray(stray))).collect()
    }

    #[test]
    fn a_performance_repeats_on_its_seed_and_differs_on_another() {
        assert_eq!(perform(7, 0.2), perform(7, 0.2));
        assert_ne!(perform(7, 0.2), perform(8, 0.2));
        // Stray is heard: the same seed strays to other pitches.
        assert_ne!(perform(7, 0.0), perform(7, 0.5));
    }

    #[test]
    fn a_performance_has_syllables_rests_and_phrases_inside_the_range() {
        for seed in 0..20 {
            let f = perform(seed, 0.3);
            let on = f.iter().filter(|x| x.on).count();
            assert!((900..=1900).contains(&on), "seed {seed}: {on} frames of 2000 sound");
            assert!(f.iter().filter(|x| x.on).all(|x| (PITCH_ST[0] - 0.01..=PITCH_ST[1] + 0.01).contains(&x.st)), "seed {seed}");
            let starts = f.iter().filter(|x| x.start).count();
            assert!((40..=800).contains(&starts), "seed {seed}: {starts} syllables");
            // A phrase rest: at least one silence of 350 ms or more.
            let longest = f.split(|x| x.on).map(<[Frame]>::len).max().unwrap_or(0);
            assert!(longest >= PHRASE_REST[0] as usize, "seed {seed}: the longest rest is {longest} frames");
            // Every syllable begins with `start`, and nothing else does.
            for (i, x) in f.iter().enumerate().skip(1) {
                if x.on && !f[i - 1].on {
                    assert!(x.start, "seed {seed} frame {i}");
                }
            }
        }
    }

    #[test]
    fn with_no_stray_every_syllable_is_one_the_character_holds() {
        let f = perform(3, 0.0);
        let d = chirp();
        let mut i = 0;
        let mut checked = 0;
        while i < f.len() {
            if !f[i].start {
                i += 1;
                continue;
            }
            let end = (i + 1..f.len()).find(|&j| !f[j].on || f[j].start).unwrap_or(f.len());
            if end < f.len() {
                let got: Vec<f32> = f[i..end].iter().map(|x| x.st).collect();
                assert!(
                    // The same shape; a syllable that left the range was moved as a whole.
                    d.character.syllables.iter().any(|s| s.st.len() == got.len() && s.st.iter().zip(&got).all(|(a, b)| ((a - s.st[0]) - (b - got[0])).abs() < 1e-3)),
                    "the syllable at frame {i}, {} frames, is not in the character",
                    got.len()
                );
                checked += 1;
            }
            i = end;
        }
        assert!(checked > 50, "{checked} syllables checked");
    }

    #[test]
    fn restart_begins_a_phrase_at_once() {
        let mut p = Performer::new(1);
        for _ in 0..500 {
            p.frame(chirp(), Steer::default());
        }
        p.restart(9, 0);
        let f = p.frame(chirp(), Steer::default());
        assert!(f.on && f.start, "{f:?}");
    }

    const RECITE: Steer = Steer { stray: 0.0, energy: None, recite: true, lift: 0.0 };

    /// A recital's phrases, each as its syllables' places in the file.
    fn phrases(c: &Loaded) -> Vec<Vec<usize>> {
        let order = c.recital().expect("the character holds its recordings' order");
        order.split(Option::is_none).map(|p| p.iter().flatten().copied().collect::<Vec<usize>>()).filter(|p| !p.is_empty()).collect()
    }

    /// The places of a recital its phrases begin at.
    fn opens(c: &Loaded) -> Vec<usize> {
        let order = c.recital().expect("the character holds its recordings' order");
        (0..order.len()).filter(|&i| order[i].is_some() && (i == 0 || order[i - 1].is_none())).collect()
    }

    /// Chirp's phrases come back as `scripts/chirp_score.py` wrote them: 16 phrases, every
    /// syllable once, each phrase opening with no rest. Where a syllable has no rest before it the
    /// pitch jumps over 2.5 semitones, so the two are heard as two. Seen failing with the phrase
    /// ends taken out of the recital: one phrase of 154.
    #[test]
    fn chirps_recital_is_its_phrases_as_written() {
        let d = chirp();
        let s = &d.character.syllables;
        let order = d.recital().expect("the character holds the order it was written in");
        assert_eq!((order.len(), order.iter().flatten().count()), (170, 154));
        let mut seen: Vec<usize> = order.iter().flatten().copied().collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..154).collect::<Vec<_>>(), "every syllable once");
        let phrases = phrases(d);
        assert_eq!(phrases.iter().map(Vec::len).collect::<Vec<_>>(), [7, 8, 9, 10, 13, 7, 11, 10, 8, 9, 8, 11, 12, 12, 10, 9]);
        let mut joins = 0;
        for p in &phrases {
            assert_eq!(s[p[0]].gap, 0, "a phrase opens with no rest before it");
            for w in p.windows(2).filter(|w| s[w[1]].gap == 0) {
                let step = (s[w[1]].st[0] - s[w[0]].st.last().unwrap()).abs();
                assert!(step > 2.5, "syllables {} and {} join with no rest and a step of {step} semitones", w[0], w[1]);
                joins += 1;
            }
        }
        assert_eq!(joins, 92);
    }

    /// What a performance sounded: each syllable's level track, and the rest before each one after
    /// the first.
    fn sounded(frames: &[Frame]) -> (Vec<Vec<f32>>, Vec<usize>) {
        let (mut tracks, mut rests, mut rest): (Vec<Vec<f32>>, Vec<usize>, usize) = (Vec::new(), Vec::new(), 0);
        for f in frames {
            if !f.on {
                rest += 1;
                continue;
            }
            if f.start {
                if !tracks.is_empty() {
                    rests.push(rest);
                }
                tracks.push(Vec::new());
            }
            rest = 0;
            tracks.last_mut().expect("a syllable opens with its start frame").push(f.db);
        }
        (tracks, rests)
    }

    /// A recital plays every syllable whole, in the recordings' order, and after the last phrase
    /// the first again. The level track is the one compared, since the pitch may be moved to fit
    /// the range. A rest inside a phrase is the one recorded, and the rest after a phrase is one
    /// of `PHRASE_REST`. One round of Chirp is 1274 frames of sound, 128 of written rests and
    /// the 16 rests after its phrases, the only part a seed moves. Seen failing with the steer's
    /// `recite` not handed to the draw.
    #[test]
    fn a_recital_plays_every_syllable_in_the_recordings_order_and_goes_round() {
        let d = chirp();
        let s = &d.character.syllables;
        let order: Vec<usize> = d.recital().unwrap().iter().flatten().copied().collect();
        let firsts: Vec<usize> = phrases(d).iter().map(|p| p[0]).collect();
        let mut p = Performer::new(3);
        let frames: Vec<Frame> = (0..7000).map(|_| p.frame(d, RECITE)).collect();
        let (tracks, rests) = sounded(&frames);
        assert!(tracks.len() > order.len() + 20, "{} syllables in 70 s", tracks.len());
        for (k, track) in tracks.iter().enumerate().take(order.len() + 20) {
            let i = order[k % order.len()];
            assert_eq!(track, &s[i].db, "syllable {k} sounded is not syllable {i} of the file");
            if k > 0 && firsts.contains(&i) {
                assert!((PHRASE_REST[0] as usize..PHRASE_REST[1] as usize).contains(&rests[k - 1]), "the rest before phrase start {i} is {} frames", rests[k - 1]);
            } else if k > 0 {
                assert_eq!(rests[k - 1], usize::from(s[i].gap), "the rest before syllable {i}");
            }
        }
        let round = frames.iter().enumerate().filter(|(_, f)| f.start).nth(order.len()).map(|(at, _)| at);
        let written = 1274 + 128;
        let rests = [PHRASE_REST[0], PHRASE_REST[1] - 1].map(|r| 16 * r as usize);
        assert!(round.is_some_and(|at| (written + rests[0]..=written + rests[1]).contains(&at)), "the second round begins at frame {round:?}");
    }

    /// A restart goes on at the recordings' next phrase: the one after the phrase that is
    /// sounding, the phrase in hand when none of it has sounded yet, and the first after the last.
    /// Seen failing two ways: with `next_phrase` giving the place it stands at, and with a phrase
    /// in hand always skipped.
    #[test]
    fn a_restart_goes_on_at_the_recitals_next_phrase() {
        let d = chirp();
        let s = &d.character.syllables;
        let order = d.recital().unwrap();
        let opens = opens(d);
        let (second, third, fourth, last) = (opens[1], opens[2], opens[3], *opens.last().unwrap());
        let mut p = Performer::new(1);
        assert_eq!(p.next_phrase(d), 0, "nothing recited yet");
        for _ in 0..3 {
            p.frame(d, RECITE);
        }
        assert_eq!(p.phrase, Some((0, true)));
        assert_eq!(p.next_phrase(d), second, "the first phrase is sounding: {} is the place it stands at", p.place());
        p.restart(7, second);
        let f = p.frame(d, RECITE);
        assert!(f.on && f.start && f.db == s[order[second].unwrap()].db[0], "{f:?}");
        // Through the second phrase to the rest after it: the third is in hand and has not sounded.
        while p.phrase != Some((third, false)) {
            p.frame(d, RECITE);
        }
        assert_eq!(p.next_phrase(d), third, "a press in the rest before a phrase starts that phrase");
        while p.phrase != Some((third, true)) {
            p.frame(d, RECITE);
        }
        assert_eq!(p.next_phrase(d), fourth);
        p.restart(7, last);
        p.frame(d, RECITE);
        assert_eq!((p.phrase, p.next_phrase(d)), (Some((last, true)), 0), "after the last phrase comes the first");
    }

    /// A file that counts a class more often than it has syllables holds no recital. It says so,
    /// and a steer that asks for one improvises: with `recite` on, the frames are the same as with
    /// it off. Seen failing with `recital_of` taking a count past a class's last syllable as its
    /// last: the error then comes from the check at the end, 1 syllable counted 3 times.
    #[test]
    fn a_character_with_no_recital_says_why_and_improvises() {
        let one = Character {
            name: "one".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: vec![[0, 0, 0]],
            syllables: vec![Syllable { c: 0, gap: 20, st: vec![0.0; 2], db: vec![0.0; 2], bright: vec![0.5; 2], buzz: vec![0.0; 2] }],
            next: vec![Next { ctx: vec![], to: vec![0, 0, 0, END] }],
            range_st: None,
        };
        let c = Loaded::new(one).unwrap();
        assert_eq!(c.recital(), Err("class 0 is counted more often than it has syllables"));
        let run = |recite: bool| {
            let mut p = Performer::new(2);
            ((0..600).map(|_| p.frame(&c, Steer { recite, ..Steer::default() })).collect::<Vec<_>>(), p.next_phrase(&c))
        };
        assert_eq!(run(true), run(false));
        assert_eq!(run(true).1, 0);
        // Counted less often than it has syllables: the other way a file holds no order.
        let mut two = c.character.clone();
        two.syllables.push(two.syllables[0].clone());
        two.next[0].to = vec![0, END];
        assert_eq!(Loaded::new(two.clone()).unwrap().recital(), Err("class 0 has 2 syllables and is counted 1 times"));
        // A count that never ends its last phrase: the recital closes it, so going round rests
        // there. Seen failing with the end not added (the recital is the two syllables alone).
        two.next[0].to = vec![0, 0];
        assert_eq!(Loaded::new(two).unwrap().recital(), Ok(&[Some(0), Some(1), None][..]));
    }

    /// FNV-1a over every field of every frame, bit for bit.
    fn digest(frames: &[Frame]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for f in frames {
            for v in [u32::from(f.on), u32::from(f.start), f.st.to_bits(), f.db.to_bits(), f.bright.to_bits(), f.buzz.to_bits(), f.tone.to_bits(), f.ahead_st.to_bits()] {
                h = (h ^ u64::from(v)).wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        h
    }

    /// 30 s of Chirp on `seed`, steered.
    fn steered(seed: u64, steer: Steer) -> Vec<Frame> {
        let mut p = Performer::new(seed);
        (0..3000).map(|_| p.frame(chirp(), steer)).collect()
    }

    /// With no energy the performer draws what it did when these digests were taken, bit for bit.
    /// They go with Chirp's file: a new score takes new ones, and any other change that moves
    /// them has changed how every character performs. Seen failing with the syllable drawn evenly.
    #[test]
    fn with_no_energy_the_frames_are_bit_for_bit_the_ones_on_record() {
        let run = |seed: u64, stray: f32| digest(&steered(seed, Steer::stray(stray)));
        assert_eq!(
            [run(7, 0.0), run(7, 0.3), run(1234, 0.0), run(1234, 1.0)],
            [10269507352987289328, 2468848768729750334, 2849747625789948361, 7601932986865465829]
        );
    }

    /// How the syllables of `c` join over 30 s on each of seeds 0 to 59, the mean of the seeds.
    /// Read from the frames: a join has no rest in it, and a jump is from a syllable's last frame
    /// to the next one's first.
    #[derive(Debug)]
    struct Joins {
        /// The median jump of those over 2.5 semitones, which are heard as jumps.
        median: f32,
        /// The share of those of 7 semitones or less.
        small: f32,
        /// Of the joins round a syllable of 1 or 2 frames, the share that land within a semitone
        /// of where the syllable before it ended.
        back: f32,
        /// The share of all joins of 2.5 semitones or less, where two syllables are heard as one.
        merged: f32,
        /// The longest run of syllables that comes twice in the 30 s.
        repeat: f32,
        /// The class of every syllable, a list for each seed.
        classes: Vec<Vec<u16>>,
    }

    fn joins(c: &Loaded, steer: Steer) -> Joins {
        const SEEDS: u16 = 60;
        let mut out = Joins { median: 0.0, small: 0.0, back: 0.0, merged: 0.0, repeat: 0.0, classes: Vec::new() };
        for seed in 0..SEEDS {
            let mut p = Performer::new(u64::from(seed));
            let f: Vec<Frame> = (0..3000).map(|_| p.frame(c, steer)).collect();
            let starts: Vec<usize> = (0..f.len()).filter(|&i| f[i].start).collect();
            let joined = |i: usize| i > 0 && f[i - 1].on;
            let jumps: Vec<f32> = starts.iter().filter(|&&i| joined(i)).map(|&i| (f[i].st - f[i - 1].st).abs()).collect();
            let mut heard: Vec<f32> = jumps.iter().copied().filter(|&j| j > 2.5).collect();
            heard.sort_by(f32::total_cmp);
            let back: Vec<bool> = starts.windows(2).filter(|w| w[1] - w[0] <= 2 && joined(w[0]) && joined(w[1])).map(|w| (f[w[1]].st - f[w[0] - 1].st).abs() < 1.0).collect();
            let order: Vec<usize> = starts.iter().map(|&i| f[i].syllable).collect();
            let mut run = vec![0u16; order.len() + 1];
            let mut longest = 0;
            for i in 0..order.len() {
                for j in (0..i).rev() {
                    run[j + 1] = if order[i] == order[j] { run[j] + 1 } else { 0 };
                    longest = longest.max(run[j + 1]);
                }
            }
            let share = |n: usize, of: usize| n as f32 / of as f32 / f32::from(SEEDS);
            out.median += heard[heard.len() / 2] / f32::from(SEEDS);
            out.small += share(heard.iter().filter(|j| **j <= 7.0).count(), heard.len());
            out.back += share(back.iter().filter(|b| **b).count(), back.len());
            out.merged += share(jumps.len() - heard.len(), jumps.len());
            out.repeat += f32::from(longest) / f32::from(SEEDS);
            out.classes.push(order.iter().map(|&i| c.character.syllables[i].c).collect());
        }
        out
    }

    /// Chirp with nothing to weigh a join by: every syllable begins and ends on one pitch, so
    /// all of a class weigh the same.
    fn unweighed() -> Loaded {
        let mut c = Loaded::new(chirp().character.clone()).unwrap();
        c.ends.fill([0.0; 2]);
        c
    }

    /// Chirp's syllables join near where the last one ended or back where the one before did,
    /// and the order of the classes stays the one written. On the mean of seeds 0 to 59, against an
    /// even draw of the syllables: the median jump is 9.60 semitones for 11.42, 0.345 of the jumps
    /// are of 7 or less for 0.258, and 0.117 go back for 0.089. As many joins run in, 0.135 for
    /// 0.131. Its classes hold 8 syllables on the mean, so the draw has few to choose between.
    /// Seen failing with every syllable weighed alike.
    #[test]
    fn a_syllable_is_drawn_by_how_it_joins_the_last() {
        let (now, even) = (joins(chirp(), Steer::default()), joins(&unweighed(), Steer::default()));
        assert!(now.median < even.median - 1.0, "median jump {} semitones, {} unweighed", now.median, even.median);
        assert!(now.small > even.small + 0.05, "share of small jumps {}, {} unweighed", now.small, even.small);
        assert!(now.back > even.back + 0.015, "share that goes back {}, {} unweighed", now.back, even.back);
        assert!(now.repeat < 2.5, "longest repeat {}", now.repeat);
        assert!((now.merged - even.merged).abs() < 0.01, "share that merge {}, {} unweighed", now.merged, even.merged);
        // The classes come in the same order, as far as both runs got in 30 s, with an energy too.
        let at_1 = Steer { energy: Some(1.0), ..Steer::default() };
        let (lively, lively_even) = (joins(chirp(), at_1), joins(&unweighed(), at_1));
        let runs = now.classes.iter().zip(&even.classes).chain(lively.classes.iter().zip(&lively_even.classes));
        for (run, (a, b)) in runs.enumerate() {
            let n = a.len().min(b.len());
            assert!(n > 150 && a[..n] == b[..n], "run {run}: the order of the classes moved in {n}");
        }
        assert!(lively.median < lively_even.median - 1.0, "at energy 1: {} semitones, {} unweighed", lively.median, lively_even.median);
    }

    /// Sloppy at its most (a stray of 0.4) moves syllables after they are weighed, and still few
    /// more of them run together than an even draw gives: 0.141 for 0.132, with a median jump of
    /// 9.93 semitones for 11.48. Seen failing with the span that weighs the mean left at 2.5
    /// semitones.
    #[test]
    fn a_stray_runs_no_more_syllables_together() {
        let (now, even) = (joins(chirp(), Steer::stray(0.4)), joins(&unweighed(), Steer::stray(0.4)));
        assert!(now.merged < even.merged + 0.011, "share that merge {}, {} unweighed", now.merged, even.merged);
        assert!(now.median < even.median - 1.0, "median jump {} semitones, {} unweighed", now.median, even.median);
    }

    /// What one join weighs, on syllables of a made character: after one that ends at 0 st, over
    /// 40000 draws from one class. A syllable 3 st off comes e^(1/3) times as often as one 6 st
    /// off, one that goes back to where the syllable before last ended 3 times as often as its
    /// distance alone gives, and one that would run into the last as often as the mean of the
    /// others. A phrase's first syllable is drawn evenly, and a restart forgets the last one.
    /// Seen failing with a syllable that runs in weighed by its distance (0.378 of the
    /// draws for 0.25).
    ///
    /// With an energy the one that runs in keeps the share an even draw at that energy gives it.
    /// Seen failing with the mean taken before the energy leans on it (0.140 of the draws for
    /// 0.292).
    #[test]
    fn a_join_weighs_by_its_distance_its_return_and_whether_it_runs_in() {
        let made = |st: f32| Syllable { c: 0, gap: 0, st: vec![st; 2], db: vec![0.0; 2], bright: vec![0.5; 2], buzz: vec![0.0; 2] };
        let c = Character {
            name: "made".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: vec![[0, 0, 0]],
            syllables: [1.0, 3.0, 6.0, -12.0].map(made).to_vec(),
            next: vec![Next { ctx: vec![], to: vec![0, 0, 0, END] }],
            range_st: None,
        };
        let c = Loaded::new(c).unwrap();
        let draw = |c: &Loaded, ended: [Option<f32>; 2], energy: Option<f32>| {
            let mut p = Performer::new(11);
            let mut n = [0.0f64; 4];
            for _ in 0..40000 {
                p.ended = ended;
                n[p.joined(c, &[0, 1, 2, 3], energy, 0.0)] += 1.0 / 40000.0;
            }
            n
        };
        let share = |ended| draw(&c, ended, None);
        let far = |st: f64| (-st / 9.0).exp();
        let expect = |others: [f64; 3]| {
            let mean = others.iter().sum::<f64>() / 3.0;
            let all = 4.0 * mean;
            [mean / all, others[0] / all, others[1] / all, others[2] / all]
        };
        for (ended, want) in [([Some(0.0), None], expect([far(3.0), far(6.0), far(12.0)])), ([Some(0.0), Some(-12.5)], expect([far(3.0), far(6.0), 3.0 * far(12.0)])), ([None, None], [0.25; 4])] {
            let got = share(ended);
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01), "after {ended:?}: {got:?}, not {want:?}");
        }
        // At energy 1 the near ones, 3 and 6 semitones off, are calm and the far one lively.
        let mut leaned = Loaded::new(c.character.clone()).unwrap();
        leaned.energy = vec![0.7, 0.4, 0.5, 1.0];
        let (runs_in, even) = (draw(&leaned, [Some(0.0), None], Some(1.0))[0], draw(&leaned, [None; 2], Some(1.0))[0]);
        assert!((runs_in - even).abs() < 0.01, "at energy 1 the one that runs in is {runs_in} of the draws, {even} in an even draw");
        let mut p = Performer::new(1);
        let held = (0..1000).any(|_| {
            p.frame(&c, Steer::default());
            p.ended[1].is_some()
        });
        assert!(held, "two syllables on, the performer holds where both ended");
        p.restart(1, 0);
        assert_eq!(p.ended, [None; 2]);
    }

    /// A class past `JOIN_LOOK` syllables is weighed a part at a time, so a draw costs no more in
    /// a big character, and the part changes, so every syllable still comes up. Seen failing with
    /// the part always the first: 218 of 600 came up. The same holds for two classes that take
    /// turns with no phrase end between them, 0 always before 1 and 1 before 0. Seen failing with
    /// the part taken from the count of syllables, which goes round in step with them: 300 of 600.
    #[test]
    fn every_syllable_of_a_class_too_large_to_weigh_whole_still_comes_up() {
        let came_up = |classes: u16, next: Vec<Next>, frames: usize| {
            let each = 600 / usize::from(classes);
            let made = |i: usize| Syllable { c: (i / each) as u16, gap: 0, st: vec![-20.0 + (i % each) as f32 * 0.05], db: vec![0.0], bright: vec![0.5], buzz: vec![0.0] };
            let c = Character {
                name: "large".into(),
                description: String::new(),
                frame_ms: 10.0,
                classes: vec![[0, 0, 0]; classes.into()],
                syllables: (0..600).map(made).collect(),
                next,
                range_st: None,
            };
            let c = Loaded::new(c).unwrap();
            let mut p = Performer::new(4);
            let mut seen = vec![false; 600];
            for _ in 0..frames {
                let f = p.frame(&c, Steer::default());
                if f.on {
                    seen[f.syllable] = true;
                }
            }
            seen.iter().filter(|s| **s).count()
        };
        let one = vec![Next { ctx: vec![], to: [vec![0; 600], vec![END]].concat() }];
        assert_eq!(came_up(1, one, 20000), 600, "syllables of 600 that came up");
        let turns = vec![
            Next { ctx: vec![], to: [vec![0; 300], vec![1; 300], vec![END]].concat() },
            Next { ctx: vec![0], to: vec![1; 300] },
            Next { ctx: vec![1], to: vec![0; 300] },
        ];
        assert_eq!(came_up(2, turns, 60000), 600, "syllables of 600 that came up, two classes in turn");
    }

    /// A phrase recited to its end does not weigh on the one after it. A recital has the next
    /// phrase's first syllable in hand as soon as one ends, so a performance that stops reciting
    /// there draws its next syllable by how it joins that one, with nothing before it to go back
    /// to. Seen failing with the reset taken out of `recite`: the last phrase's end still stands
    /// as the place to go back to.
    #[test]
    fn a_recited_phrase_does_not_weigh_on_the_next_drawn_syllable() {
        let d = chirp();
        // A seed whose first draw after the recital goes on with the phrase.
        let mut p = Performer::new(2);
        let second = opens(d)[1];
        while p.phrase != Some((second, false)) {
            p.frame(d, RECITE);
        }
        let first = d.recital().unwrap()[second].unwrap();
        assert_eq!(p.ended, [Some(d.ends[first][1]), None], "the first syllable of a phrase has nothing behind it");
        // Switched off, the syllable in hand sounds and the next is drawn with it behind.
        while p.ended[1].is_none() {
            p.frame(d, Steer::default());
        }
        assert_eq!(p.ended[1], Some(d.ends[first][1]));
    }

    /// Chirp on seed 7 with `lift`, against the same 30 s with none: how far each sounding
    /// frame's pitch moved, semitones. Everything but the pitch is checked equal, every lifted
    /// frame inside the range, and each syllable moved as one.
    fn moved_by(lift: f32) -> Vec<f32> {
        let [lo, hi] = chirp().range_st();
        let plain = steered(7, Steer::default());
        let lifted = steered(7, Steer { lift, ..Steer::default() });
        let (mut by, mut whole) = (Vec::new(), 0.0);
        for (a, b) in plain.iter().zip(&lifted) {
            assert_eq!((a.on, a.start, a.db, a.bright, a.buzz, a.tone), (b.on, b.start, b.db, b.bright, b.buzz, b.tone), "lift {lift}: only the pitch moves");
            if !a.on {
                continue;
            }
            assert!(b.st >= lo - 1e-3 && b.st <= hi + 1e-3, "lift {lift}: {} is outside {lo} to {hi}", b.st);
            if a.start {
                whole = b.st - a.st;
            }
            assert!((b.st - a.st - whole).abs() < 1e-3, "lift {lift}: a syllable moved by {} and then by {}", whole, b.st - a.st);
            by.push(b.st - a.st);
        }
        by
    }

    /// A lift moves each syllable by its semitones, whole, and the range still holds: a syllable
    /// the lift would carry past an end stops there. It takes no draw, so the syllables, their
    /// lengths and all but their pitch are the ones drawn without it. A lift past `LIFT_ST` is
    /// held at it, and one that is not a number is none. Over
    /// 30 s of Chirp on seed 7, 1891 sounding frames, a lift of 12 moves 0.89 of them by the
    /// full 12 and none by more, and -12 moves 0.97 of them by the full -12; the rest stop at the
    /// range's end. Seen failing with `choose` leaving the lift out: "0 of the frames moved by 12".
    #[test]
    fn a_lift_moves_each_syllable_whole_and_keeps_it_inside_the_range() {
        let share = |by: &[f32], full: f32| by.iter().filter(|d| (**d - full).abs() < 1e-3).count() as f32 / by.len() as f32;
        let up = moved_by(12.0);
        assert!(up.len() > 1000 && up.iter().all(|d| (-1e-3..=12.001).contains(d)), "up by at most 12");
        assert!(share(&up, 12.0) > 0.6, "{} of the frames moved by 12", share(&up, 12.0));
        let down = moved_by(-12.0);
        assert!(down.iter().all(|d| (-12.001..=1e-3).contains(d)), "down by at most 12");
        assert!(share(&down, -12.0) > 0.6, "{} of the frames moved by -12", share(&down, -12.0));
        let most = moved_by(60.0).into_iter().fold(0.0, f32::max);
        assert!((most - LIFT_ST).abs() < 1e-3, "a lift of 60 moves a frame by {most}");
        let none = Steer { lift: f32::NAN, ..Steer::default() };
        assert_eq!(digest(&steered(7, none)), digest(&steered(7, Steer::default())));
    }

    /// (share of frames sounding, syllables a second, mean level dB, mean pitch span of a syllable
    /// in semitones, mean buzz) over 30 s on each of seeds 0 to 9.
    fn manner(energy: Option<f32>) -> [f32; 5] {
        manner_over(energy, 0..10)
    }

    /// The same over the seeds of `seeds`.
    fn manner_over(energy: Option<f32>, seeds: std::ops::Range<u16>) -> [f32; 5] {
        let mut sum = [0.0f32; 5];
        let runs = f32::from(seeds.end - seeds.start);
        for seed in seeds.map(u64::from) {
            let f = steered(seed, Steer { energy, ..Steer::default() });
            let on: Vec<&Frame> = f.iter().filter(|x| x.on).collect();
            let starts = f.iter().filter(|x| x.start).count();
            let mut span = 0.0;
            let mut i = 0;
            while i < f.len() {
                if !f[i].start {
                    i += 1;
                    continue;
                }
                let end = (i + 1..f.len()).find(|&j| !f[j].on || f[j].start).unwrap_or(f.len());
                let (lo, hi) = f[i..end].iter().fold((f32::MAX, f32::MIN), |(l, h), x| (l.min(x.st), h.max(x.st)));
                span += hi - lo;
                i = end;
            }
            let n = on.len() as f32;
            let got = [n / 3000.0, starts as f32 / 30.0, on.iter().map(|x| x.db).sum::<f32>() / n, span / starts as f32, on.iter().map(|x| x.buzz).sum::<f32>() / n];
            for (s, g) in sum.iter_mut().zip(got) {
                *s += g / runs;
            }
        }
        sum
    }

    /// What the energy moves, on the mean of ten 3000-frame runs, at energy 0, 0.5 and 1: 0.36, 0.59
    /// and 0.74 of the frames sound; the level is -12.4, -7.4 and -4.9 dB; a syllable spans 0.56,
    /// 4.21 and 6.80 semitones; the buzz is 0.028, 0.057 and 0.116. The margins are about half of
    /// each difference. Syllables a second are not asserted: they read 7.3, 7.3 and 6.5, because
    /// the livelier syllables are the longer ones. Seen failing with `near` giving 1 for
    /// everything; the rests have their own test below.
    #[test]
    fn a_higher_energy_sounds_more_of_the_time_louder_wider_and_buzzier() {
        let d = chirp();
        assert!(d.energy.iter().chain(&d.class_energy).all(|e| (0.0..=1.0).contains(e)));
        let of = |v: &[f32]| v.iter().fold((f32::MAX, f32::MIN), |(l, h), &e| (l.min(e), h.max(e)));
        assert_eq!((of(&d.energy), of(&d.class_energy)), ((0.0, 1.0), (0.0, 1.0)), "the calmest reads 0 and the liveliest 1");
        let [low, mid, high] = [0.0, 0.5, 1.0].map(|e| manner(Some(e)));
        for (i, (what, margin)) in [("share sounding", 0.19), ("", 0.0), ("level dB", 3.7), ("span st", 3.1), ("buzz", 0.044)].into_iter().enumerate() {
            if what.is_empty() {
                continue;
            }
            assert!(high[i] > low[i] + margin, "{what}: {} at energy 1 against {} at 0", high[i], low[i]);
            assert!(low[i] < mid[i] && mid[i] < high[i], "{what} rises all the way: {} {} {}", low[i], mid[i], high[i]);
        }
        // At 0.5 the rests are the learned length and nothing is leaned on, so the middle is near
        // the unsteered run in all of it. Over 200 seeds: 0.617 of the frames against 0.611, and a
        // span of 4.42 semitones against 4.36. Two hundred seeds and not the ten above, because ten
        // leave the span to the draw.
        let (mid, none) = (manner_over(Some(0.5), 0..200), manner_over(None, 0..200));
        assert!((mid[0] - none[0]).abs() < 0.05, "{} at 0.5 against {} unsteered", mid[0], none[0]);
        assert!((mid[3] - none[3]).abs() < 0.2, "span: {} at 0.5 against {} unsteered", mid[3], none[3]);
    }

    /// Of 2000 draws on each of seeds 0 to 9, the share that came from the liveliest tenth of the
    /// chirp's syllables (energy 0.9 or over) and from the calmest tenth (0.1 or under).
    fn ends(energy: Option<f32>) -> [f64; 2] {
        let c = chirp();
        let (mut lively, mut calm, mut n) = (0u32, 0u32, 0u32);
        for seed in 0..10 {
            let mut p = Performer::new(seed);
            for _ in 0..2000 {
                p.choose(c, 0.0, energy, false, 0.0);
                p.rest = 0;
                if let Some(s) = p.then.take() {
                    lively += u32::from(c.energy[s.syllable] >= 0.9);
                    calm += u32::from(c.energy[s.syllable] <= 0.1);
                    n += 1;
                }
            }
        }
        [f64::from(lively) / f64::from(n), f64::from(calm) / f64::from(n)]
    }

    /// At the middle energy the draw leans on nothing, so the liveliest and the calmest syllables
    /// come up as often as with no energy at all, and the ends of the steer still lean. Over
    /// 20000 draws, as (liveliest tenth, calmest tenth): 0.083 and 0.106 with no energy, 0.082 and
    /// 0.107 at 0.5, 0.0001 and 0.280 at 0, 0.299 and 0 at 1. Seen failing with the bell whole at
    /// every energy: a syllable of energy 0 kept 0.135 of its weight at the middle.
    #[test]
    fn the_middle_energy_draws_as_learned_and_the_ends_still_lean() {
        for x in [0.0, 0.3, 0.5, 1.0] {
            assert_eq!(near(x, 0.5), 1.0, "a syllable of energy {x} under a steer to the middle");
        }
        let bell = (-0.5f64).exp();
        assert!((near(0.75, 1.0) - bell).abs() < 1e-9 && (near(0.25, 0.0) - bell).abs() < 1e-9, "the bell is whole at the ends");
        // Half way to the end the lean is half: a syllable three widths off keeps half its weight
        // and half of the bell's 0.011 there, 0.505554.
        assert!((near(0.0, 0.75) - (0.5 + 0.5 * (-4.5f64).exp())).abs() < 1e-9, "half as hard half way: {}", near(0.0, 0.75));
        let [none, mid, low, high] = [None, Some(0.5), Some(0.0), Some(1.0)].map(ends);
        assert!((mid[0] - none[0]).abs() < 0.02 && (mid[1] - none[1]).abs() < 0.02, "the middle against no energy: {mid:?} against {none:?}");
        assert!(high[0] > 2.0 * none[0] && high[1] < 0.5 * none[1], "energy 1 leans to the lively: {high:?} against {none:?}");
        assert!(low[1] > 2.0 * none[1] && low[0] < 0.5 * none[0], "energy 0 leans to the calm: {low:?} against {none:?}");
    }

    /// One syllable of 2 frames with a rest of 20 frames before it, and a phrase that ends one time
    /// in four: every silence is that rest or a phrase rest of 35 to 69 frames. Energy 0 doubles
    /// both, 0.5 leaves them as learned and 1 halves them. Seen failing with the rests left as
    /// learned at every energy.
    #[test]
    fn rests_stretch_at_low_energy_and_shorten_at_high_inside_a_factor_of_two() {
        let c = Character {
            name: "one".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: vec![[0, 0, 0]],
            syllables: vec![Syllable { c: 0, gap: 20, st: vec![0.0; 2], db: vec![0.0; 2], bright: vec![0.5; 2], buzz: vec![0.0; 2] }],
            next: vec![Next { ctx: vec![], to: vec![0, 0, 0, END] }],
            range_st: None,
        };
        let c = Loaded::new(c).unwrap();
        let rests = |energy: Option<f32>| {
            let mut p = Performer::new(5);
            let f: Vec<Frame> = (0..3000).map(|_| p.frame(&c, Steer { energy, ..Steer::default() })).collect();
            // The silences between two syllables; the run's last one is cut short and left out.
            let mut all: Vec<usize> = f.split(|x| x.on).map(<[Frame]>::len).filter(|&n| n > 0).collect();
            all.pop();
            let phrase = all.iter().copied().filter(|&n| n > 40).collect::<Vec<_>>();
            (all.iter().copied().min(), phrase.iter().copied().min(), all.iter().copied().max())
        };
        let learned = rests(None);
        assert!(learned.0 == Some(20) && learned.1 >= Some(41) && learned.2 <= Some(69), "{learned:?}");
        let half = rests(Some(0.5));
        assert!(half.0 == Some(20) && half.2 <= Some(69), "{half:?}");
        let calm = rests(Some(0.0));
        assert!(calm.0 == Some(40) && calm.1 >= Some(70) && calm.2 <= Some(138), "{calm:?}");
        let lively = rests(Some(1.0));
        assert!(lively.0 == Some(10) && lively.1.is_none() && lively.2 <= Some(35), "{lively:?}");
    }

    /// Three classes, the third the liveliest by every sign, and nothing in the learned order ever
    /// leads to it. The steer leans on the learned weights and does not replace them, so no energy
    /// draws it, not even the one that points straight at it. Seen failing with the class drawn
    /// from every class that has a syllable, by `near` alone.
    #[test]
    fn a_class_the_order_never_leads_to_is_never_drawn_at_any_energy() {
        let syllable = |c: u16, gap: u16, db: f32, span: f32, buzz: f32| Syllable { c, gap, st: vec![0.0, span], db: vec![db; 2], bright: vec![0.5; 2], buzz: vec![buzz; 2] };
        let c = Character {
            name: "three".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: vec![[0, 0, 0], [1, 0, 0], [2, 0, 0]],
            syllables: vec![syllable(0, 30, -30.0, 0.0, 0.0), syllable(1, 10, -15.0, 2.0, 0.3), syllable(2, 0, 0.0, 9.0, 0.9)],
            next: vec![Next { ctx: vec![], to: vec![0, 1, END] }],
            range_st: None,
        };
        let c = Loaded::new(c).unwrap();
        assert_eq!(c.class_energy, [0.0, 0.5, 1.0]);
        for energy in [None, Some(0.0), Some(0.5), Some(0.9), Some(1.0)] {
            let mut drawn = [0u32; 3];
            for seed in 0..5 {
                let mut p = Performer::new(seed);
                for _ in 0..3000 {
                    let f = p.frame(&c, Steer { energy, ..Steer::default() });
                    if f.start {
                        drawn[[0.0, 0.3, 0.9].iter().position(|&b| b == f.buzz).expect("a syllable of the three")] += 1;
                    }
                }
            }
            assert!(drawn[0] + drawn[1] > 100, "energy {energy:?}: the learned classes are performed, {drawn:?}");
            assert_eq!(drawn[2], 0, "energy {energy:?} drew the class nothing leads to: {drawn:?}");
        }
    }

    /// The contexts a draw may use: one seen `MIN_SEEN` times is kept, one seen fewer is passed
    /// over, and the empty one is there however little it holds. Seen failing with a context
    /// kept at any count: after 1 then 0 the draw then had the two contexts seen twice as well.
    #[test]
    fn a_draw_uses_the_contexts_seen_three_times_and_always_the_empty_one() {
        let c = Character {
            name: "two".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: vec![[0, 0, 0], [1, 0, 0]],
            syllables: (0..2).map(|c| Syllable { c, gap: 0, st: vec![0.0; 2], db: vec![0.0; 2], bright: vec![0.5; 2], buzz: vec![0.0; 2] }).collect(),
            next: vec![
                Next { ctx: vec![], to: vec![0, END] },
                Next { ctx: vec![0], to: vec![1, 1] },
                Next { ctx: vec![1], to: vec![0, 0, 1] },
                Next { ctx: vec![0, 1], to: vec![0, 1, END] },
                Next { ctx: vec![1, 0], to: vec![1, 1] },
            ],
            range_st: None,
        };
        let c = Loaded::new(c).unwrap();
        assert_eq!(MIN_SEEN, 3);
        let used = |a: i32, b: i32| c.contexts(a, b).map(|(ctx, to)| (ctx, to.to_vec())).collect::<Vec<_>>();
        assert_eq!(used(0, 1), [(vec![0, 1], vec![0, 1, END]), (vec![1], vec![0, 0, 1]), (vec![], vec![0, END])]);
        // Both contexts that end on 0 were seen twice: the empty one alone is left.
        assert_eq!(used(1, 0), [(vec![], vec![0, END])]);
        // A context the character does not hold is passed over like one seen too little.
        assert_eq!(used(START, 1), [(vec![1], vec![0, 0, 1]), (vec![], vec![0, END])]);
        assert_eq!(used(START, START), [(vec![], vec![0, END])]);
    }

    fn frame(st: f32, tone: f32) -> Frame {
        Frame { on: true, start: true, st, db: 0.0, bright: tone, buzz: 0.0, tone, ahead_st: st, syllable: 0, moved: 0.0 }
    }

    impl Voice {
        /// The knobs for a frame that is a whole syllable, for a character at home on `home`.
        fn one(&mut self, f: &Frame, key: u8, home: u8) -> Knobs {
            self.turn(f, key, home, Learned { st: &[f.st], bright: &[f.bright], buzz: &[f.buzz] })
        }
    }

    #[test]
    fn the_voice_reaches_every_pitch_with_scale_and_coarse() {
        // What sounds on key 84: the scale's middle plus COARSE.
        for tenth in -230..=310 {
            let st = tenth as f32 / 10.0;
            let k = Voice::default().one(&frame(st, 0.0), 84, 84);
            let sounds = Voice::centre(k.scale) + k.coarse;
            let reach = Voice::centre(3) + 7.0;
            if st <= reach {
                assert!((sounds - st).abs() < 1e-3, "{st} st: scale {} coarse {} sounds {sounds}", k.scale, k.coarse);
            } else {
                assert!((sounds - reach).abs() < 1e-3, "{st} st is over the reach and sounds {sounds}");
            }
        }
    }

    #[test]
    fn the_octave_stays_while_coarse_can_reach_and_moves_when_it_cannot() {
        let mut v = Voice::default();
        let a = v.one(&frame(1.0, 0.0), 84, 84);
        assert_eq!(a.scale, 2);
        // 6.5 semitones up is nearer 2' but inside COARSE at 4': the switch stays.
        let b = v.one(&Frame { start: false, ..frame(7.5, 0.0) }, 84, 84);
        assert_eq!((b.scale, (b.coarse - 6.713).abs() < 1e-3), (2, true), "{b:?}");
        let c = v.one(&Frame { start: false, ..frame(9.0, 0.0) }, 84, 84);
        assert_eq!(c.scale, 3, "{c:?}");
    }

    #[test]
    fn brightness_picks_the_wave_and_the_cutoff_and_buzz_the_depth() {
        let k = |tone: f32, bright: f32, buzz: f32| Voice::default().one(&Frame { bright, buzz, ..frame(0.9, tone) }, 84, 84);
        assert_eq!(k(0.1, 0.1, 0.0).wave, Wave::Triangle);
        assert_eq!(k(0.6, 0.6, 0.0).wave, Wave::Sawtooth);
        assert_eq!(k(1.5, 1.5, 0.0).wave, Wave::Pulse);
        // At 1053 Hz on key 84 a sawtooth read 0.47 at cutoff 0.35 and 0.76 at 0.5.
        assert!((k(0.6, 0.47, 0.0).cutoff - 0.35).abs() < 0.01);
        assert!((k(0.6, 0.76, 0.0).cutoff - 0.5).abs() < 0.01);
        assert!(k(0.6, 0.6, 0.0).cutoff > 0.35 && k(0.6, 0.6, 0.0).cutoff < 0.5);
        // Buzz 0.31 read at CC 13, which raised the pitch 0.8 semitones: COARSE takes it out.
        let buzzy = k(0.1, 0.1, 0.31);
        assert!((buzzy.depth - 13.0 / 127.0).abs() < 2e-3, "{buzzy:?}");
        assert!((buzzy.coarse - (k(0.1, 0.1, 0.0).coarse - 0.8)).abs() < 0.03, "{buzzy:?}");
        // The wave holds inside a syllable, whatever one frame's brightness reads.
        let mut v = Voice::default();
        v.one(&frame(0.9, 0.1), 84, 84);
        assert_eq!(v.one(&Frame { start: false, ..frame(0.9, 1.5) }, 84, 84).wave, Wave::Triangle);
    }

    /// The filter follows the key and the buzz follows the pitch, so the same syllable takes other
    /// knobs on another key: the figures are the probe's own cells (probe2.wav). Seen failing with
    /// the key and pitch left out of the tables (key 84 at 4' for every frame).
    #[test]
    fn the_key_and_the_pitch_that_sounds_move_the_cutoff_the_wave_and_the_depth() {
        let k = |key: u8, st: f32, tone: f32, bright: f32, buzz: f32| Voice::default().one(&Frame { bright, buzz, ..frame(st, tone) }, key, 84);
        // One pitch sounding (0.8 st), three keys: a sawtooth at brightness 0.75.
        let on_72 = k(72, 12.8, 0.75, 0.75, 0.0);
        let on_84 = k(84, 0.8, 0.75, 0.75, 0.0);
        let on_96 = k(96, -11.2, 0.75, 0.75, 0.0);
        assert!((on_72.cutoff - 0.65).abs() < 0.01, "{on_72:?}");
        assert!((on_84.cutoff - 0.495).abs() < 0.01, "{on_84:?}");
        assert!(on_96.cutoff > 0.35 && on_96.cutoff < 0.5, "{on_96:?}");
        // On key 96 two octaves up a sawtooth tops out at 0.23, so 0.4 takes the pulse.
        assert_eq!(k(84, 0.8, 0.4, 0.4, 0.0).wave, Wave::Sawtooth);
        let top = k(96, 12.8, 0.4, 0.4, 0.0);
        assert_eq!(top.wave, Wave::Pulse);
        assert!((top.cutoff - 0.46).abs() < 0.02, "{top:?}");
        // Buzz 0.08 reads at CC 13 an octave down and 0.3 there takes the most the pitch bears.
        assert!((k(84, -11.3, 0.1, 0.1, 0.08).depth * 127.0 - 13.0).abs() < 0.6);
        assert!((k(84, -11.3, 0.1, 0.1, 0.3).depth - 13.0 / 127.0).abs() < 1e-6);
        // The same buzz takes less depth the higher the pitch: 0.15 at 0.8, 12.8 and 24.8 st, where
        // the model of the tone reads it at CC 9, 4.5 and 3.
        let deep = [0.8, 12.8, 24.8].map(|st| k(96, st - 12.0, 0.1, 0.1, 0.15).depth * 127.0);
        assert!(deep.iter().zip([9.0, 4.5, 3.0]).all(|(d, cc)| (d - cc).abs() < 0.4), "{deep:?}");
    }

    /// Each wave form is sent the depth that reads the buzz asked on that wave form. The cells are
    /// probe.wav's and probe2.wav's at CC 13, read from the pitch up as the recordings are, and the
    /// pulse's are frames of the recital played on LEFT, 2026-12-22: 95 of
    /// them near 1 kHz at CC 6.2 on the mean and 111 at CC 10.8. A pulse is given 2 steps of room
    /// or 3, since its cells are means over frames. Seen failing two ways: with the one table there
    /// was before, a triangle's read from 100 Hz up ("Triangle at -11.3 st, buzz 0.08: CC
    /// 5.8366976"), and with the triangle's rows for all three ("Sawtooth at 0.8 st, buzz 0.47: CC
    /// 15").
    #[test]
    fn each_wave_form_is_sent_the_depth_that_buzzes_as_asked_on_it() {
        let cells = [
            (Wave::Triangle, -11.3, 0.08, 13.0, 1.0),
            (Wave::Triangle, 0.8, 0.31, 13.0, 1.0),
            (Wave::Sawtooth, 0.8, 0.47, 13.0, 1.0),
            (Wave::Pulse, 0.8, 0.42, 6.2, 2.0),
            (Wave::Pulse, 0.8, 0.61, 10.8, 3.0),
        ];
        for (wave, st, buzz, cc, room) in cells {
            let sent = depth_for(wave, buzz, st) * 127.0;
            assert!((sent - cc).abs() < room, "{wave:?} at {st} st, buzz {buzz}: CC {sent}, and it read that at CC {cc}");
        }
    }

    /// The modulation brightens a triangle, and the choice of wave form counts it: buzz 0.31 at
    /// 1 kHz takes CC 13, where probe2.wav's triangle read 0.20 and not 0.08, so brightness 0.28
    /// is within its reach and under a sawtooth's 0.47. The same frame with no buzz is out of reach
    /// of all three. Seen failing with the triangle held at its plain brightness (Pulse).
    #[test]
    fn a_triangle_counts_with_the_brightness_its_modulation_adds() {
        let wave = |buzz: f32| wave_for(Learned { st: &[0.8], bright: &[0.28], buzz: &[buzz] }, 0.0, 84.0, Wave::Pulse);
        assert_eq!([wave(0.31), wave(0.0)], [Wave::Triangle, Wave::Pulse]);
        let read = TRIANGLE_BRIGHT[0] + triangle_lift(13.0 / 127.0, 0.8);
        assert!((read - 0.19).abs() < 0.02, "a triangle at CC 13 and 1 kHz reads {read}");
    }

    /// The modulation index of `cc` on SG MODULATION with a tone at `hz` and MG1 at 265.3 Hz, by
    /// the half swings read off the synth: written out here and not taken from the voice.
    fn index_of(cc: u8, hz: f32) -> f32 {
        let swing = [(1.0, 0.0), (2.0, 46.0), (3.0, 103.0), (4.0, 156.0), (5.0, 208.0), (13.0, 537.0), (32.0, 1229.0), (64.0, 2214.0)];
        through(&swing, f32::from(cc)) * 4.682e-4 * hz / 265.3
    }

    /// The modulation sent never goes deeper than the pitch that sounds can take, whatever buzz
    /// is asked: the CC is checked, not the knob before it is rounded. From 650 Hz up the index
    /// stays at or under 1.15, and buzz 1 takes the last step that does, so the cap is no lower than
    /// it says. Under 650 Hz the CC stays at or under 13. The pitch runs from the lowest a
    /// character can be lifted down to on key 48 to the highest it can reach on key 96, and the buzz
    /// goes past 1, which a hand-made file may hold. Seen failing with the cap left out: "buzz
    /// 0.05 at -70 st, 17.538467 Hz: CC 33".
    #[test]
    fn the_depth_sent_never_loses_the_pitch() {
        use crate::codec::unit_to_cc;
        for wave in [Wave::Triangle, Wave::Sawtooth, Wave::Pulse] {
            let sent = |st: f32, buzz: f32| unit_to_cc(depth_for(wave, buzz, st));
            for tenth in -700..=500 {
                let st = tenth as f32 / 10.0;
                let hz = 1000.0 * (st / 12.0).exp2();
                for buzz in (0..=24).map(|i| i as f32 / 20.0) {
                    let cc = sent(st, buzz);
                    assert!(if hz < 650.0 { cc <= 13 } else { index_of(cc, hz) <= 1.1501 }, "{wave:?}, buzz {buzz} at {st} st, {hz} Hz: CC {cc} is index {}", index_of(cc, hz));
                }
                assert!(hz < 650.0 || index_of(sent(st, 1.0) + 1, hz) > 1.1499, "{wave:?} at {st} st stops at CC {}, a step early", sent(st, 1.0));
            }
        }
        assert_eq!([659.0, 1000.0, 1500.0, 2000.0, 3000.0, 4000.0].map(|hz: f32| deepest(12.0 * (hz / 1000.0).log2())), [25, 16, 10, 7, 5, 4]);
    }

    /// How many of `c`'s frames the voice plays over 0.1 from the brightness they ask, with `key`
    /// held: each syllable as learned, through the voice, and what it sounds read back from the
    /// wave form and the CUTOFF as sent, by the tables. `median` takes the wave form by the
    /// syllable's median brightness alone.
    fn dull_or_bright(c: &Loaded, key: u8, median: bool) -> usize {
        let mut v = Voice::default();
        let mut out = 0;
        for (i, s) in c.character.syllables.iter().enumerate() {
            let (lo, hi) = s.st.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
            let fit = fit_st(c.range, lo, hi, 0.0);
            for (j, &st) in s.st.iter().enumerate() {
                let f = Frame { start: j == 0, st: st + fit, bright: s.bright[j], buzz: s.buzz[j], syllable: i, moved: fit, ..frame(st + fit, c.tone[i]) };
                let sounding = f.st + f32::from(key) - f32::from(c.home);
                if median {
                    // Not a start, so the voice keeps the wave form it is given here.
                    v.wave = Some(if j == 0 { by_median(c.tone[i], f32::from(key), sounding) } else { v.wave.unwrap() });
                }
                let k = v.knobs(&Frame { start: f.start && !median, ..f }, key, c);
                let cutoff = crate::codec::cc_to_unit(crate::codec::unit_to_cc(k.cutoff));
                let at = |tables| through(&std::array::from_fn::<_, 4, _>(|i| (CUTOFF[i], row_at(tables, f32::from(key), sounding)[i])), cutoff);
                let reads = match k.wave {
                    Wave::Triangle => {
                        let lift = triangle_lift(k.depth, sounding);
                        f.bright.clamp(0.07 + lift, 0.11 + lift)
                    }
                    Wave::Sawtooth => at(&SAWTOOTH),
                    Wave::Pulse => at(&PULSE),
                };
                out += usize::from((reads - f.bright).abs() > 0.1);
            }
        }
        out
    }

    /// A syllable takes the wave form that leaves the fewest of its frames out. Over Chirp's
    /// 154 syllables on its home key the voice misses 473 of 1274 frames by over 0.1 where the
    /// median brightness alone misses 544, and it misses fewer on every key from 78 to 96. Seen
    /// failing with the wave form left to the median, and with only the first 128 frames of a long
    /// syllable looked at (the last of the three is a triangle and not a pulse).
    #[test]
    fn a_syllable_takes_the_wave_form_that_leaves_the_fewest_frames_out() {
        let d = chirp();
        let out = dull_or_bright(d, d.home_key(), false);
        assert!(out < 510, "{out} frames out");
        for key in (78..=96).step_by(3) {
            let (fewest, median) = (dull_or_bright(d, key, false), dull_or_bright(d, key, true));
            assert!(fewest < median, "key {key}: {fewest} frames out, {median} by the median");
        }
        let wave = |st: f32, bright: &[f32], up: f32, usual: Wave| {
            let (st, buzz) = (vec![st; bright.len()], vec![0.0; bright.len()]);
            wave_for(Learned { st: &st, bright, buzz: &buzz }, up, 84.0, usual)
        };
        // Seven dark frames and four bright ones: at 0.8 st on key 84 the triangle leaves out four,
        // the sawtooth and the pulse seven or more. The median says triangle too. In a syllable
        // longer than what is looked at the frames looked at are spread over all of it: 200 dark
        // ones and then 500 bright are a pulse's.
        let mix = |dark: usize, light: usize| [vec![0.1; dark], vec![1.5; light]].concat();
        assert_eq!([mix(7, 4), mix(700, 400), mix(200, 500)].map(|b| wave(0.8, &b, 0.0, Wave::Sawtooth)), [Wave::Triangle, Wave::Triangle, Wave::Pulse]);
        // What the usual one leaves out no more of than another, it keeps: 0.12 at 12.8 st reads on
        // a triangle and on a sawtooth.
        assert_eq!([Wave::Triangle, Wave::Sawtooth].map(|usual| wave(12.8, &[0.12], 0.0, usual)), [Wave::Triangle, Wave::Sawtooth]);
        // The pitch that sounds decides and not the one learned: lifted 24 semitones, 0.95 is over
        // the sawtooth's top and inside the pulse's row.
        assert_eq!([0.0, 24.0].map(|up| wave(-11.3, &[0.95], up, Wave::Triangle)), [Wave::Sawtooth, Wave::Pulse]);
    }

    /// A syllable performed off its learned pitch takes the wave form for the pitch it sounds at:
    /// Chirp lifted an octave, 60 s through the voice, on its home key and an octave under it.
    /// The move is read here from what sounds, not from `Frame::moved`. Seen failing with `moved`
    /// left out of the choice: a sawtooth for a pulse, 12 semitones up.
    #[test]
    fn a_lifted_syllable_takes_the_wave_form_of_the_pitch_it_sounds_at() {
        let d = chirp();
        for key in [d.home_key(), d.home_key() - 12] {
            let (mut p, mut v, mut told) = (Performer::new(3), Voice::default(), 0);
            for _ in 0..6000 {
                let f = p.frame(d, Steer { lift: 12.0, ..Steer::default() });
                let k = v.knobs(&f, key, d);
                if !f.start {
                    continue;
                }
                let (s, held, by_key) = (&d.character.syllables[f.syllable], f32::from(key), f32::from(key) - f32::from(d.home_key()));
                let at = |up: f32| wave_for(s.into(), up, held, by_median(f.tone, held, f.st + by_key));
                let up = f.st - s.st[0] + by_key;
                assert_eq!(k.wave, at(up), "syllable {} on key {key}, {up} semitones up", f.syllable);
                told += u32::from(at(up) != at(by_key));
            }
            assert!(told > 20, "key {key}: the move decides the wave form of {told} syllables");
        }
    }

    /// One level asked is one level heard, whatever the wave form: the volume as sent, read back
    /// through the mixer law, plus how far that wave form sounds over a triangle there. The figures
    /// are cells of probe2.wav, each at the brightness that lands on its CUTOFF. Seen failing with
    /// the wave form's level left in: "asked -10 dB, Sawtooth on key 84 at 0.8 st is heard at
    /// -6.582362".
    #[test]
    fn one_level_asked_is_one_level_heard_on_every_wave_form() {
        use crate::codec::{cc_to_unit, unit_to_cc};
        let cells = [
            (Wave::Sawtooth, 84, 0.8, 0.47, 3.22),
            (Wave::Sawtooth, 84, 0.8, 0.76, 3.43),
            (Wave::Pulse, 84, 0.8, 1.14, -0.95),
            (Wave::Pulse, 84, -11.3, 1.83, 0.76),
            (Wave::Sawtooth, 72, -11.3, 0.55, 3.53),
            (Wave::Pulse, 72, 0.7, 0.43, -2.8),
            (Wave::Sawtooth, 96, 24.8, 0.06, 1.19),
            (Wave::Pulse, 96, 12.8, 0.89, -3.36),
            (Wave::Pulse, 96, 24.8, 0.2, -7.86),
            (Wave::Triangle, 84, 0.8, 0.1, 0.0),
        ];
        let law = VOLUME.map(|(db, knob)| (knob, db));
        let sent = |wave: Wave, key: u8, st: f32, bright: f32, db: f32| {
            let mut v = Voice { wave: Some(wave), ..Voice::default() };
            // Not a start, so the wave form stays; at home on the key, so `st` is what sounds.
            unit_to_cc(v.one(&Frame { start: false, bright, db, ..frame(st, bright) }, key, key).volume)
        };
        for asked in [-10.0, -12.0, -14.0] {
            for (wave, key, st, bright, over) in cells {
                let heard = through(&law, cc_to_unit(sent(wave, key, st, bright, asked))) + over;
                assert!((heard - asked).abs() < 0.5, "asked {asked} dB, {wave:?} on key {key} at {st} st is heard at {heard}");
            }
        }
        // Past the top of the knob there is nothing to add, and under its floor nothing to take.
        assert_eq!([sent(Wave::Pulse, 96, 24.8, 0.2, 0.0), sent(Wave::Sawtooth, 84, 0.8, 0.76, -60.0)], [89, 20]);
    }

    #[test]
    fn level_goes_through_the_mixer_law_and_a_rest_is_silent() {
        let at = |db: f32| Voice::default().one(&Frame { db, ..frame(0.9, 0.1) }, 84, 84).volume;
        assert!((at(0.0) - 0.70).abs() < 1e-3);
        assert!((at(-6.8) - 0.45).abs() < 1e-3);
        assert!((at(-16.9) - 0.30).abs() < 1e-3);
        assert!(at(-60.0) >= 0.16);
        assert_eq!(Voice::default().one(&REST, 84, 84).volume, 0.0);
    }

    /// The pitch the knobs `k` sound on `key` itself, semitones from 1 kHz: the scale's middle and
    /// COARSE, the key's distance from key 84, and what the modulation adds.
    fn given(k: &Knobs, key: u8) -> f32 {
        Voice::centre(k.scale) + k.coarse + f32::from(key) - 84.0 + through(&SHIFT, k.depth)
    }

    /// Every syllable of `c` through the knobs as if `home` were its home key and the key held:
    /// the mean semitones the pitch given lies from the pitch asked, the share of frames over 2
    /// semitones away, and the furthest one.
    fn missed(c: &Loaded, home: u8) -> (f64, f64, f32) {
        let (mut sum, mut far, mut n, mut worst) = (0.0, 0.0, 0.0, 0f32);
        let mut v = Voice::default();
        for (i, s) in c.character.syllables.iter().enumerate() {
            let (lo, hi) = s.st.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
            let fit = fit_st(c.range, lo, hi, 0.0);
            for (j, &st) in s.st.iter().enumerate() {
                let f = Frame { on: true, start: j == 0, st: st + fit, db: s.db[j], bright: s.bright[j], buzz: s.buzz[j], tone: c.tone[i], ahead_st: st + fit, syllable: i, moved: fit };
                let miss = (given(&v.turn(&f, home, home, s.into()), home) - f.st).abs();
                sum += f64::from(miss);
                far += f64::from(u8::from(miss > 2.0));
                worst = worst.max(miss);
                n += 1.0;
            }
        }
        (sum / n, far / n, worst)
    }

    /// Chirp is at home on key 90, the first key up from 84 whose knobs reach every frame of it.
    /// On key 84 they miss 0.149 semitones a frame, 2.8% of the frames by over 2 and one by 5.4.
    /// Seen failing with every character left at home on key 84.
    #[test]
    fn chirps_home_key_is_where_the_knobs_miss_the_least_of_it() {
        let d = chirp();
        assert_eq!(d.home_key(), 90);
        let (on_84, on_90) = (missed(d, 84), missed(d, 90));
        assert!((on_84.0 - 0.149).abs() < 1e-3 && (on_84.1 - 0.0283).abs() < 5e-4 && (on_84.2 - 5.4).abs() < 0.05, "on key 84: {on_84:?}");
        assert!(on_90.2 < 1e-3, "on key 90: {on_90:?}");
        for key in crate::scala::SPECTRUM_KEYS.0..90 {
            let here = missed(d, key).2;
            assert!(here > 0.1, "key {key} misses {here} at the most, so it would do as well as key 90");
        }
    }

    /// A character's home key follows its pitch. One that goes over the knobs' top on key 84 is at
    /// home on the lowest key that reaches all of it, one under their bottom on the highest that
    /// does, and one they reach whole on key 84 stays there. Seen failing with every character
    /// left on key 84 (84 is not 95), and with the keys that miss nothing going to the lowest one
    /// in place of the one nearest 84 (the low character came out on key 48).
    #[test]
    fn a_high_and_a_low_character_are_each_at_home_where_the_knobs_reach_them() {
        let made = |lo: f32, hi: f32| {
            let st: Vec<f32> = (0..20).map(|i| lo + (hi - lo) * i as f32 / 19.0).collect();
            let s = Syllable { c: 0, gap: 0, st, db: vec![0.0; 20], bright: vec![0.1; 20], buzz: vec![0.0; 20] };
            let made = Character {
                name: "made".into(),
                description: String::new(),
                frame_ms: 10.0,
                classes: vec![[0, 0, 0]],
                syllables: vec![s],
                next: vec![Next { ctx: vec![], to: vec![0, END] }],
                range_st: Some([lo, hi]),
            };
            Loaded::new(made).unwrap()
        };
        // The top on key 84 is 19.787: 30 needs it 10.213 higher, so key 95.
        let high = made(22.0, 30.0);
        assert_eq!((high.home_key(), missed(&high, 95).2 < 1e-3, missed(&high, 94).2 > 0.2), (95, true, true));
        // The bottom is -30.213: -45 needs it 14.787 lower, so key 69.
        let low = made(-45.0, -35.0);
        assert_eq!((low.home_key(), missed(&low, 69).2 < 1e-3, missed(&low, 70).2 > 0.2), (69, true, true));
        assert_eq!(made(-20.0, 15.0).home_key(), 84);
    }

    /// The home key counts the modulation of the wave form each syllable plays on. This one spans
    /// 50.2 semitones, 0.2 more than the knobs reach, and buzzes 0.05 at the bottom. Bright, it is
    /// a pulse, which reads that at a small depth, and key 96 leaves out least of it. On a triangle
    /// the same buzz takes CC 13, COARSE goes 0.5 semitones further down, and key 95 would be
    /// home. Seen failing with every syllable counted as a triangle (95 is not 96).
    #[test]
    fn a_home_key_counts_the_modulation_of_the_wave_form_played() {
        let s = |st: f32, bright: f32, buzz: f32| Syllable { c: 0, gap: 0, st: vec![st], db: vec![0.0], bright: vec![bright], buzz: vec![buzz] };
        let home = |bright: f32| {
            let c = Character {
                name: "made".into(),
                description: String::new(),
                frame_ms: 10.0,
                classes: vec![[0, 0, 0]],
                syllables: vec![s(-18.5, bright, 0.05), s(31.7, 0.1, 0.0)],
                next: vec![Next { ctx: vec![], to: vec![0, 0, END] }],
                range_st: Some([-18.5, 31.7]),
            };
            Loaded::new(c).unwrap().home_key()
        };
        assert_eq!([home(1.9), home(0.1)], [96, 95]);
    }

    /// On its home key a frame sounds at its own pitch, whichever key that is: the pitch knobs are
    /// those of the same frame on key 84, taken as far down as the home key lies above 84. Another
    /// key then moves what sounds and not the pitch knobs: key 84 under a character at home on 72
    /// sounds an octave up, so its wave form, cutoff and depth are those of a frame an octave
    /// higher on key 84, and its SCALE and COARSE still give the frame's own pitch on key 72. Seen
    /// failing three ways: with the home key left out of the pitch the knobs give (home 60 at -23
    /// semitones took COARSE -7, not 0.213), with it left out of the pitch looked ahead to (home
    /// 60 at -17.2 semitones took octave 0, not 1), and with what sounds counted from key 84 (a
    /// sawtooth at depth 0.221, not a pulse at 0.1).
    #[test]
    fn the_home_key_sounds_a_frame_as_recorded_and_other_keys_transpose_from_it() {
        for home in [60u8, 72, 88, 90, 96] {
            let lift = f32::from(home) - 84.0;
            for tenth in -230..=310 {
                let st = tenth as f32 / 10.0;
                let (here, there) = (Voice::default().one(&frame(st + lift, 0.0), home, home), Voice::default().one(&frame(st, 0.0), 84, 84));
                assert_eq!(here.scale, there.scale, "home {home}, {st} st on key 84");
                assert!((here.coarse - there.coarse).abs() < 1e-3, "home {home}, {st} st on key 84: COARSE {} and {}", here.coarse, there.coarse);
            }
        }
        let buzzy = |st: f32| Frame { bright: 0.75, buzz: 0.3, ..frame(st, 0.75) };
        let moved = Voice::default().one(&buzzy(0.8), 84, 72);
        let same = Voice::default().one(&buzzy(12.8), 84, 84);
        assert_eq!((moved.wave, moved.cutoff, moved.depth), (same.wave, same.cutoff, same.depth));
        assert!((moved.depth - 0.0276).abs() < 1e-3, "{moved:?}");
        assert!((given(&moved, 72) - 0.8).abs() < 1e-3, "{moved:?}");
        // On its own key the same frame sounds an octave lower, where that buzz takes more depth.
        let at_home = Voice::default().one(&buzzy(0.8), 72, 72);
        assert!((at_home.depth - 0.0608).abs() < 1e-3 && (given(&at_home, 72) - 0.8).abs() < 1e-3, "{at_home:?}");
    }
}
