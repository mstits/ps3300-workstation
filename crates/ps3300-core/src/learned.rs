//! Learned characters: a `character::Character` made from recordings, and the folder they are
//! kept in.
//!
//! [`learn`] takes recordings already read as frames and cut into syllables
//! (`ps3300_audio::syllables`) and counts them:
//! - A syllable's class is its length (under 5 frames, under 11, under 26, or more), its shape
//!   (level when its pitch spans under 1 semitone; a wobble when it turns 3 times or more and ends
//!   near where it began; else rising or falling by its two ends) and its register (its median
//!   pitch under 1 kHz, under 2 kHz, or over).
//! - A rest of `PHRASE_REST_FRAMES` or more, or a new recording, begins a phrase.
//! - For every syllable and every phrase end, the class is counted after the two classes before
//!   it, after the one before it, and after none.
//!
//! Checked by hand on 2026-12-22 against a separate script that counts the same way, on one
//! 12.5 s take of the synth that is not kept in the repo: 238 syllables in 2 phrases, 35
//! classes and 145 contexts from both, with the same class and rest for every syllable.
//!
//! [`Store`] keeps each learned character as `<name>.json` in one folder, `characters/` in the
//! app's data folder outside tests. [`find`] checks for an exact learned name before trying
//! a built-in alias, so existing policies keep their voices (`policy::Policy::with_characters`).
//! A file is read when a policy that names it is built, never during a run.
//!
//! [`fit`] reads how well recordings keep a character's order. [`phrases`] gives a recording's
//! classes, cut and classed by the function `learn` counts from. [`bits_per_syllable`] is the mean
//! number of bits the character's order needs to say which class each syllable is, after the two
//! before it:
//! - The contexts are the ones a performance is drawn from (`Loaded::contexts`): the two classes
//!   before when that context was seen `character::MIN_SEEN` times or more, the one before on the
//!   same terms, and none.
//! - A class that never followed a context still has a chance (Witten-Bell smoothing): each
//!   context's counts are joined by as many more draws as it had different followers, shared out
//!   as the next shorter context has them. The empty context has none shorter: its extra draws
//!   are shared evenly among the `CLASS_CODES` classes and the phrase end.
//! - Where a phrase ends is taken as given: a syllable's chance is its class's among the classes,
//!   with the phrase end's chance taken out.
//!
//! [`shuffled_bits`] is the first baseline: the same for the recording's own classes in shuffled
//! order, each recording shuffled inside itself with its phrase lengths kept. A recorded order
//! that needs fewer bits than these holds order the character predicts. But most syllables are
//! pieces of one unbroken sound, with no rest before them ([`sounds`] keeps the sounds apart).
//! The pieces of a sound follow one another however the sound came about, and a shuffle of
//! syllables parts them, so that gap alone does not show that a performance drew its sounds in
//! the character's order: a take of random gestures on the synth read 4.3 standard deviations
//! under its syllable shuffles.
//!
//! [`sound_shuffled_bits`] is the second baseline, for that: whole sounds are moved and the
//! syllables inside each keep their order. A recorded order that needs fewer bits than these
//! holds an order between its sounds, which no cutting of a sound makes. It needs more to read:
//! a recording has far fewer sounds than syllables.
//!
//! Both read the order of the syllables as cut, whoever made it. Neither says anything of timbre,
//! and a character's own source recordings read lower than new ones would, since their order was
//! counted into it. What both showed on a learned character's recordings and on takes of
//! the synth is in reference/measured-response.md ("How well a recording keeps a character's
//! order", 2026-12-22).

use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::character::{self, Character, END, Loaded, Next, START, Syllable};

/// The fewest syllables a character is learned from. Under this the class order is mostly
/// contexts seen once, and a performance repeats the recording instead of improvising on it.
pub const MIN_SYLLABLES: usize = 20;
/// A rest this long or longer ends a phrase, frames: 300 ms.
pub const PHRASE_REST_FRAMES: usize = 30;
/// The longest name a learned character takes.
pub const NAME_MAX: usize = 24;
/// The class codes there are: 4 lengths, 4 shapes and 3 registers. Three of them never occur (a
/// wobble turns 3 times, which takes 5 frames, and the shortest length is under 5); they are
/// counted all the same, so the figure is a plain product.
pub const CLASS_CODES: usize = 4 * 4 * 3;
/// The shuffles a fit's baseline is drawn from in `learn_character`.
pub const FIT_SHUFFLES: usize = 1000;
/// The seed they are drawn on, so one recording reads the same every time.
pub const FIT_SEED: u64 = 0;
/// A gap of this many of the shuffles' standard deviations or more reads as the character's
/// order, for either baseline. A convention, not a fitted figure. On paper, with a character
/// learned from 20 recordings, 20 performances of 10 s drawn from its order read 8.7 to 14.1 under
/// their syllable shuffles and 20 of random gestures from 1.6 over to 1.4 under.
/// Under their sound shuffles, 20 performances of 30 s read 4.3 to 8.2 and 20 of random gestures
/// from 1.2 over to 1.0 under; at 10 s only 6 of the 19 performances whose sound shuffles
/// had a spread reached it (reference/measured-response.md, 2026-12-22).
pub const FIT_CLEAR_SD: f64 = 3.0;
/// From this many up to `FIT_CLEAR_SD` it reads as a weak sign; under it, as none.
pub const FIT_WEAK_SD: f64 = 2.0;
/// Shuffles whose bits per syllable spread less than this read the same, and a gap is then not
/// given in standard deviations: with no order to read, the sums differ only in their last bits.
pub const FIT_NO_SPREAD: f64 = 1e-9;

/// One recording as its reader gave it: a value per 10 ms frame, and the syllables as
/// (start, end) frames in time order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    /// Pitch, semitones from 1 kHz.
    pub st: Vec<f32>,
    /// Level, dB under the recording's loudest frame.
    pub db: Vec<f32>,
    /// Brightness: octaves from the pitch up to the spectrum's centre.
    pub bright: Vec<f32>,
    /// Buzz: the share of the power that is not on a harmonic of the pitch, 0 to 1.
    pub buzz: Vec<f32>,
    /// Each syllable's first frame and the frame after its last.
    pub spans: Vec<(usize, usize)>,
}

/// What `learn` made, with the counts a caller reports.
#[derive(Debug, Clone, PartialEq)]
pub struct Learned {
    pub character: Character,
    pub phrases: usize,
}

/// Why `name` cannot be a learned character's, or `Ok`.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > NAME_MAX || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
        return Err(format!("name {name:?} must be 1 to {NAME_MAX} of a to z, 0 to 9, - and _"));
    }
    if character::NAMES.contains(&name) {
        return Err(format!("name {name:?} is a built-in character's"));
    }
    Ok(())
}

/// The class of a syllable from its pitch: (length, shape, register).
fn class_of(st: &[f32]) -> [u8; 3] {
    let n = st.len();
    let (lo, hi) = st.iter().fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
    let span = hi - lo;
    let d = st[n - 1] - st[0];
    // The directions it moves in, steps of no size left out, and how often they change.
    let signs: Vec<bool> = st.windows(2).filter(|w| w[1] != w[0]).map(|w| w[1] > w[0]).collect();
    let turns = signs.windows(2).filter(|w| w[0] != w[1]).count();
    let shape = if span < 1.0 {
        0
    } else if turns >= 3 && span < d.abs() * 3.0 + 2.0 && d.abs() < span * 0.5 {
        3
    } else if d > 0.0 {
        1
    } else {
        2
    };
    let mut sorted = st.to_vec();
    sorted.sort_by(f32::total_cmp);
    let median = if n % 2 == 1 { sorted[n / 2] } else { (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0 };
    let length = [5, 11, 26].iter().filter(|&&edge| n >= edge).count() as u8;
    let register = [0.0, 12.0].iter().filter(|&&edge| median >= edge).count() as u8;
    [length, shape, register]
}

/// A syllable where it lies in its reading: its class, the rest before it and its frames.
struct Found {
    class: [u8; 3],
    gap: usize,
    from: usize,
    to: usize,
}

/// The syllables of one reading, phrase by phrase: each classed by `class_of`, and a rest of
/// `PHRASE_REST_FRAMES` or more begins a phrase. `learn` counts the order of what this gives and
/// `phrases` hands the same classes to a fit, so a recording is cut and classed one way for both.
/// Refused with the reason when the reading does not hold together.
fn found(reading: &Reading) -> Result<Vec<Vec<Found>>, String> {
    let frames = reading.st.len();
    if reading.db.len() != frames || reading.bright.len() != frames || reading.buzz.len() != frames {
        return Err(format!("its pitch holds {frames} frames and its other tracks differ"));
    }
    let mut phrases = Vec::new();
    let mut prev: Option<usize> = None;
    let mut phrase = Vec::new();
    for &(a, b) in &reading.spans {
        if a >= b || b > frames || prev.is_some_and(|p| a < p) {
            return Err(format!("the syllable at frames {a} to {b} is empty, out of order or past the end at {frames}"));
        }
        let mut gap = prev.map_or(0, |p| a - p);
        if gap >= PHRASE_REST_FRAMES && !phrase.is_empty() {
            phrases.push(std::mem::take(&mut phrase));
            gap = 0;
        }
        phrase.push(Found { class: class_of(&reading.st[a..b]), gap, from: a, to: b });
        prev = Some(b);
    }
    if !phrase.is_empty() {
        phrases.push(phrase);
    }
    Ok(phrases)
}

/// A character named `name` from `readings`. Refused with the reason when the name cannot be
/// kept, a reading does not hold together, or there are fewer than `MIN_SYLLABLES` syllables.
pub fn learn(name: &str, description: &str, readings: &[Reading]) -> Result<Learned, String> {
    check_name(name)?;
    // Each phrase with the reading it lies in.
    let mut phrases: Vec<(&Reading, Vec<Found>)> = Vec::new();
    for (r, reading) in readings.iter().enumerate() {
        let cut = found(reading).map_err(|e| format!("recording {}: {e}", r + 1))?;
        phrases.extend(cut.into_iter().map(|phrase| (reading, phrase)));
    }
    let count: usize = phrases.iter().map(|(_, phrase)| phrase.len()).sum();
    if count < MIN_SYLLABLES {
        return Err(format!(
            "the audio holds {count} syllables in {} recordings; a character needs at least {MIN_SYLLABLES}. Give more or longer recordings",
            readings.len()
        ));
    }
    let mut classes: Vec<[u8; 3]> = phrases.iter().flat_map(|(_, phrase)| phrase).map(|s| s.class).collect();
    classes.sort_unstable();
    classes.dedup();
    let index = |class: &[u8; 3]| classes.binary_search(class).expect("every syllable's class is in the list") as i32;
    let round = |v: &[f32], to: f32| -> Vec<f32> { v.iter().map(|x| (x * to).round() / to).collect() };
    let mut syllables = Vec::with_capacity(count);
    let mut next: BTreeMap<(usize, Vec<i32>), Vec<i32>> = BTreeMap::new();
    for (reading, phrase) in &phrases {
        let mut order = vec![START, START];
        for found in phrase {
            let (a, b) = (found.from, found.to);
            order.push(index(&found.class));
            syllables.push(Syllable {
                c: index(&found.class) as u16,
                gap: found.gap as u16,
                st: round(&reading.st[a..b], 100.0),
                db: round(&reading.db[a..b], 100.0),
                bright: round(&reading.bright[a..b], 1000.0),
                buzz: round(&reading.buzz[a..b], 1000.0),
            });
        }
        order.push(END);
        for i in 2..order.len() {
            for ctx in [&order[i - 2..i], &order[i - 1..i], &order[i..i]] {
                next.entry((ctx.len(), ctx.to_vec())).or_default().push(order[i]);
            }
        }
    }
    let (lo, hi) = syllables.iter().flat_map(|s| &s.st).fold((f32::MAX, f32::MIN), |(l, h), &p| (l.min(p), h.max(p)));
    let character = Character {
        name: name.to_string(),
        description: description.trim().to_string(),
        frame_ms: 10.0,
        classes,
        syllables,
        next: next.into_iter().map(|((_, ctx), to)| Next { ctx, to }).collect(),
        range_st: Some([lo, hi]),
    };
    // What is handed back is what loads: a character that would not perform is refused here.
    Loaded::new(character.clone())?;
    Ok(Learned { character, phrases: phrases.len() })
}

/// One recording's syllables as classes, phrase by phrase.
pub type Phrases = Vec<Vec<[u8; 3]>>;

/// The class of every syllable of `reading`, phrase by phrase, exactly as `learn` takes them:
/// both are cut and classed by `found`. Refused when the reading does not hold together.
pub fn phrases(reading: &Reading) -> Result<Phrases, String> {
    Ok(found(reading)?.into_iter().map(|phrase| phrase.into_iter().map(|s| s.class).collect()).collect())
}

/// One recording's syllables as classes, sound by sound inside each phrase: a phrase is a list of
/// unbroken sounds, and a sound the classes of the syllables it was cut into, in order.
pub type Sounds = Vec<Vec<Vec<[u8; 3]>>>;

/// The syllables of `reading` as `phrases` gives them, kept in the unbroken sounds they were cut
/// from: a syllable that begins on the frame the one before it ended on is another piece of the
/// same sound, and a rest of a frame or more, or a new phrase, begins a sound. A fit needs the
/// sounds because the pieces of one sound follow one another whoever made the sound: where the
/// syllables far outnumber the sounds, what a shuffle of syllables takes away is mostly that.
/// Refused when the reading does not hold together.
pub fn sounds(reading: &Reading) -> Result<Sounds, String> {
    let cut = |phrase: Vec<Found>| {
        let mut sounds: Vec<Vec<[u8; 3]>> = Vec::new();
        for s in phrase {
            match sounds.last_mut() {
                Some(sound) if s.gap == 0 => sound.push(s.class),
                _ => sounds.push(vec![s.class]),
            }
        }
        sounds
    };
    Ok(found(reading)?.into_iter().map(cut).collect())
}

/// `sounds` with each phrase's sounds run together: what `phrases` gives for the same reading.
pub fn joined(sounds: &Sounds) -> Phrases {
    sounds.iter().map(|phrase| phrase.concat()).collect()
}

/// The code of a class the character does not hold. No list of followers holds it
/// (`Loaded::new` refuses a follower that is neither the phrase end nor a class with a syllable),
/// so its own chance is what the smoothing alone leaves it, and `Order::bits` passes over any
/// context that names it, so what comes after it is read from a shorter context.
const UNHELD: i32 = i32::MIN;

/// What followed one context, counted.
struct Followers {
    /// How many times the context was seen.
    seen: f64,
    /// How many different outcomes followed it, the phrase end among them.
    kinds: f64,
    /// How many times each one did.
    times: HashMap<i32, f64>,
}

impl Followers {
    fn of(to: &[i32]) -> Self {
        let mut times: HashMap<i32, f64> = HashMap::new();
        for &k in to {
            *times.entry(k).or_default() += 1.0;
        }
        Self { seen: to.len() as f64, kinds: times.len() as f64, times }
    }

    /// The chance of `k` here, when the context under this one gives it `under`: the times `k`
    /// followed, with `kinds` more draws shared out as that shorter context has them.
    fn chance(&self, k: i32, under: f64) -> f64 {
        (self.times.get(&k).copied().unwrap_or(0.0) + self.kinds * under) / (self.seen + self.kinds)
    }
}

/// One recording as an order reads it: its classes as the character's codes, end to end, and
/// the length of each phrase.
struct Coded {
    codes: Vec<i32>,
    phrases: Vec<usize>,
}

/// A character's order, read as the bits a class takes after the two before it.
struct Order<'a> {
    character: &'a Loaded,
    /// Each class the character holds, to its code. Where a file lists a class twice, the first.
    codes: HashMap<[u8; 3], i32>,
    /// The contexts counted so far.
    followers: HashMap<Vec<i32>, Followers>,
    /// The bits worked out so far, by (class before last, last class, class).
    bits: HashMap<[i32; 3], f64>,
}

impl<'a> Order<'a> {
    fn new(character: &'a Loaded) -> Self {
        let mut codes = HashMap::new();
        for (i, class) in character.character.classes.iter().enumerate() {
            codes.entry(*class).or_insert(i as i32);
        }
        Self { character, codes, followers: HashMap::new(), bits: HashMap::new() }
    }

    /// The character's code for `class`, or `UNHELD`.
    fn code(&self, class: &[u8; 3]) -> i32 {
        self.codes.get(class).copied().unwrap_or(UNHELD)
    }

    fn coded(&self, recording: &Phrases) -> Coded {
        Coded { codes: recording.iter().flatten().map(|class| self.code(class)).collect(), phrases: recording.iter().map(Vec::len).collect() }
    }

    /// The bits class `k` takes after `a` then `b`: minus the base 2 logarithm of its chance among
    /// the classes, the phrase end left out. The chance starts even, one in `CLASS_CODES + 1`,
    /// and is carried up through each context a performance may draw from (`Loaded::contexts`),
    /// the empty one first; one that names a class the character does not hold is not among
    /// them, whatever a file was made to say.
    fn bits(&mut self, a: i32, b: i32, k: i32) -> f64 {
        if let Some(&bits) = self.bits.get(&[a, b, k]) {
            return bits;
        }
        let character = self.character;
        let even = 1.0 / (CLASS_CODES + 1) as f64;
        let (mut class, mut end) = (even, even);
        let chain: Vec<(Vec<i32>, &[i32])> = character.contexts(a, b).filter(|(ctx, _)| !ctx.contains(&UNHELD)).collect();
        for (ctx, to) in chain.into_iter().rev() {
            let followers = self.followers.entry(ctx).or_insert_with(|| Followers::of(to));
            (class, end) = (followers.chance(k, class), followers.chance(END, end));
        }
        let bits = -(class / (1.0 - end)).log2();
        self.bits.insert([a, b, k], bits);
        bits
    }

    /// The bits of `codes` laid out end to end in phrases of `lens` syllables.
    fn total(&mut self, codes: &[i32], lens: &[usize]) -> f64 {
        let mut sum = 0.0;
        let mut at = 0;
        for &len in lens {
            let (mut a, mut b) = (START, START);
            for &k in &codes[at..at + len] {
                sum += self.bits(a, b, k);
                (a, b) = (b, k);
            }
            at += len;
        }
        sum
    }
}

/// The mean number of bits `character`'s order needs for the class of each syllable of
/// `recordings`, in the order recorded; `None` when they hold no syllable. The module doc says
/// how a chance is worked out. A lower figure is a likelier order, and 5.6 bits is a guess among
/// `CLASS_CODES` classes with nothing known.
pub fn bits_per_syllable(character: &Loaded, recordings: &[Phrases]) -> Option<f64> {
    let mut order = Order::new(character);
    let coded: Vec<Coded> = recordings.iter().map(|r| order.coded(r)).collect();
    let syllables: usize = coded.iter().map(|c| c.codes.len()).sum();
    (syllables > 0).then(|| coded.iter().map(|c| order.total(&c.codes, &c.phrases)).sum::<f64>() / syllables as f64)
}

/// `v` in a new order drawn from `state`: Fisher-Yates on SplitMix64, so one seed gives one order
/// on every machine.
fn shuffle<T>(v: &mut [T], state: &mut u64) {
    for i in (1..v.len()).rev() {
        let j = (character::splitmix64(state) % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
}

/// The baseline: `bits_per_syllable` of each of `shuffles` shuffles of `recordings`, drawn on
/// `seed`. A shuffle takes the recorded order and moves each recording's classes among that
/// recording's own syllables, keeping the length of every phrase, so what is left is the same
/// syllables with their order gone. One generator runs through every recording and every
/// shuffle. Empty when there is no syllable.
pub fn shuffled_bits(character: &Loaded, recordings: &[Phrases], shuffles: usize, seed: u64) -> Vec<f64> {
    let mut order = Order::new(character);
    let coded: Vec<Coded> = recordings.iter().map(|r| order.coded(r)).collect();
    let syllables: usize = coded.iter().map(|c| c.codes.len()).sum();
    if syllables == 0 {
        return Vec::new();
    }
    let mut state = seed;
    let mut moved = Vec::new();
    (0..shuffles)
        .map(|_| {
            let mut sum = 0.0;
            for c in &coded {
                moved.clone_from(&c.codes);
                shuffle(&mut moved, &mut state);
                sum += order.total(&moved, &c.phrases);
            }
            sum / syllables as f64
        })
        .collect()
}

/// The stricter baseline: `bits_per_syllable` of each of `shuffles` shuffles of `recordings` that
/// move whole sounds, drawn on `seed`. A shuffle takes the recorded order and moves each
/// recording's sounds among that recording's own places for a sound, keeping how many sounds
/// every phrase holds and the order of the syllables inside every sound. What is left is the same
/// sounds with the order between them gone, so a recorded order that needs fewer bits than these
/// holds an order of its sounds the character predicts, which the cutting of a sound into
/// syllables cannot make. With every sound a single syllable this is `shuffled_bits`, bit for
/// bit. One generator runs through every recording and every shuffle. Empty when there is no
/// syllable.
pub fn sound_shuffled_bits(character: &Loaded, recordings: &[Sounds], shuffles: usize, seed: u64) -> Vec<f64> {
    let mut order = Order::new(character);
    // Each recording as its sounds' codes and the number of sounds in each phrase.
    let coded: Vec<(Vec<Vec<i32>>, Vec<usize>)> = recordings
        .iter()
        .map(|r| {
            let sounds = r.iter().flatten().map(|sound| sound.iter().map(|class| order.code(class)).collect()).collect();
            (sounds, r.iter().map(Vec::len).collect())
        })
        .collect();
    let syllables: usize = coded.iter().flat_map(|(sounds, _)| sounds).map(Vec::len).sum();
    if syllables == 0 {
        return Vec::new();
    }
    let mut state = seed;
    let (mut places, mut moved, mut lens) = (Vec::new(), Vec::new(), Vec::new());
    (0..shuffles)
        .map(|_| {
            let mut sum = 0.0;
            for (sounds, phrases) in &coded {
                places.clear();
                places.extend(0..sounds.len());
                shuffle(&mut places, &mut state);
                moved.clear();
                lens.clear();
                let mut at = 0;
                for &count in phrases {
                    let before = moved.len();
                    for &place in &places[at..at + count] {
                        moved.extend_from_slice(&sounds[place]);
                    }
                    lens.push(moved.len() - before);
                    at += count;
                }
                sum += order.total(&moved, &lens);
            }
            sum / syllables as f64
        })
        .collect()
}

/// How many of the syllables of `recordings` are of a class among `Character::classes`.
fn held(character: &Loaded, recordings: &[Phrases]) -> usize {
    let order = Order::new(character);
    recordings.iter().flat_map(|r| order.coded(r).codes).filter(|&k| k != UNHELD).count()
}

/// The share of the syllables of `recordings` whose class is one of `Character::classes`; `None`
/// when they hold no syllable. A character's own source recordings read 1.
pub fn known_share(character: &Loaded, recordings: &[Phrases]) -> Option<f64> {
    let syllables: usize = recordings.iter().flatten().map(Vec::len).sum();
    (syllables > 0).then(|| held(character, recordings) as f64 / syllables as f64)
}

/// One baseline of a fit: what a set of shuffles read, beside the recorded order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Baseline {
    /// The mean of the shuffles' bits per syllable.
    pub mean: f64,
    /// Their standard deviation, as of a sample (n - 1).
    pub sd: f64,
    /// How many of them read as few bits as the recorded order, or fewer.
    pub at_or_under: usize,
}

impl Baseline {
    /// What `shuffled` read, beside a recorded order of `bits`. With no shuffle drawn the
    /// baseline is the recorded order itself, and with one there is no spread.
    fn of(shuffled: &[f64], bits: f64) -> Self {
        let n = shuffled.len() as f64;
        let mean = if shuffled.is_empty() { bits } else { shuffled.iter().sum::<f64>() / n };
        let sd = if shuffled.len() < 2 { 0.0 } else { (shuffled.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt() };
        // A shuffle that leaves the order as it was sums the same bits in the same order; the
        // margin takes in one that differs in its last bits alone.
        Self { mean, sd, at_or_under: shuffled.iter().filter(|&&x| x <= bits + FIT_NO_SPREAD).count() }
    }

    /// The shuffles' mean less the recorded order's `bits`: over 0 when the recorded order is the
    /// likelier one.
    fn gap_bits(&self, bits: f64) -> f64 {
        self.mean - bits
    }

    /// `gap_bits` in the shuffles' standard deviations; `None` when the shuffles spread under
    /// `FIT_NO_SPREAD`, since every order then reads the same.
    fn gap_sd(&self, bits: f64) -> Option<f64> {
        (self.sd >= FIT_NO_SPREAD).then(|| self.gap_bits(bits) / self.sd)
    }
}

/// A gap in standard deviations as a sentence prints it, to one decimal. A gap is judged on this
/// figure, so the one a sentence names is never on the other side of the line it was judged by.
fn printed(gap_sd: Option<f64>) -> Option<f64> {
    gap_sd.map(|sd| (sd * 10.0).round() / 10.0)
}

/// How well some recordings keep a character's order (`fit`).
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    /// The syllables read.
    pub syllables: usize,
    /// The unbroken sounds they were cut from.
    pub sounds: usize,
    /// The phrases they stand in.
    pub phrases: usize,
    /// `bits_per_syllable` in the order recorded.
    pub bits: f64,
    /// The same syllables shuffled one by one (`shuffled_bits`).
    pub shuffled: Baseline,
    /// The same sounds shuffled whole (`sound_shuffled_bits`).
    pub sound_shuffled: Baseline,
    /// The shuffles drawn for each baseline.
    pub shuffles: usize,
    /// How many of the syllables are of a class the character holds.
    pub held: usize,
}

impl Fit {
    /// The syllable shuffles' mean less the recorded order's bits: over 0 when the recorded order
    /// is the likelier one.
    pub fn gap_bits(&self) -> f64 {
        self.shuffled.gap_bits(self.bits)
    }

    /// `gap_bits` in those shuffles' standard deviations; `None` when they spread under
    /// `FIT_NO_SPREAD`, since every order then reads the same.
    pub fn gap_sd(&self) -> Option<f64> {
        self.shuffled.gap_sd(self.bits)
    }

    /// The sound shuffles' mean less the recorded order's bits: what the order of the sounds
    /// alone is worth, with the order inside each sound left as it was.
    pub fn sound_gap_bits(&self) -> f64 {
        self.sound_shuffled.gap_bits(self.bits)
    }

    /// `sound_gap_bits` in those shuffles' standard deviations; `None` when they spread under
    /// `FIT_NO_SPREAD`: one sound, or sounds any order of which reads the same.
    pub fn sound_gap_sd(&self) -> Option<f64> {
        self.sound_shuffled.gap_sd(self.bits)
    }

    /// `known_share` of what was read.
    pub fn known_share(&self) -> f64 {
        self.held as f64 / self.syllables as f64
    }

    /// The result in plain sentences, for the character named `name`. They speak of the order
    /// of the syllables as read and of nothing else: not of who made that order, and not of the
    /// sound.
    ///
    /// The first reads the recorded order against the syllable shuffles. Where a sound was cut
    /// into more than one syllable, the next reads it against the sound shuffles, since the
    /// pieces of a sound follow one another however the sound came about: a gap to the syllable
    /// shuffles with none to the sound shuffles is the order inside the sounds and no more.
    /// Each gap is judged as `printed` gives it.
    pub fn reading(&self, name: &str) -> String {
        let figures = format!("{:.2} bits a syllable against {:.2} for the same syllables shuffled", self.bits, self.shuffled.mean);
        let few = format!("{} of {} shuffles read as few bits", self.shuffled.at_or_under, self.shuffles);
        let judged = printed(self.gap_sd());
        let mut said = match judged {
            None if self.syllables == 1 => "One syllable has no order to judge.".to_string(),
            None => format!("Every order of these {} syllables reads the same under {name}'s order, so it cannot be judged.", self.syllables),
            Some(sd) if sd >= FIT_CLEAR_SD => format!("The syllables stand in an order {name}'s order predicts: {figures}, {sd:.1} standard deviations under ({few})."),
            Some(sd) if sd >= FIT_WEAK_SD => format!("A weak sign of {name}'s order: {figures}, {sd:.1} standard deviations under ({few}). A longer recording would settle it."),
            Some(sd) => format!("No sign of {name}'s order: {figures}, {:.1} standard deviations {} ({few}).", sd.abs(), if sd >= 0.0 { "under" } else { "over" }),
        };
        if judged.is_some() && self.sounds < self.syllables {
            said.push(' ');
            said.push_str(&self.reading_of_sounds(name, judged.is_some_and(|sd| sd >= FIT_WEAK_SD)));
        }
        let unheld = self.syllables - self.held;
        if unheld > 0 {
            let are = if unheld == 1 { "is" } else { "are" };
            said.push_str(&format!(" {unheld} of the {} syllables {are} of a class {name} does not hold.", self.syllables));
        }
        said
    }

    /// What the order of the sounds shows, for `reading`. `gap` says whether the syllable
    /// shuffles left a gap to explain.
    fn reading_of_sounds(&self, name: &str, gap: bool) -> String {
        let sounds = if self.sounds == 1 { "1 unbroken sound".to_string() } else { format!("{} unbroken sounds", self.sounds) };
        let figures = format!("{:.2} with whole sounds shuffled", self.sound_shuffled.mean);
        let few = format!("{} of {}", self.sound_shuffled.at_or_under, self.shuffles);
        let pieces = if self.sounds == 1 { "inside it" } else { "inside a sound" };
        match printed(self.sound_gap_sd()) {
            None => {
                let none = if self.sounds == 1 {
                    format!("They were cut from {sounds}, so there is no order of sounds to judge")
                } else {
                    format!("Every order of the {sounds} they were cut from reads the same, so there is no order of sounds to judge")
                };
                if gap { format!("{none}, and the gap is how the pieces {pieces} follow one another.") } else { format!("{none}.") }
            }
            Some(sd) if sd >= FIT_CLEAR_SD => {
                format!("The order of the {sounds} they were cut from is one {name}'s order predicts: {figures}, {sd:.1} standard deviations under ({few}).")
            }
            Some(sd) if sd >= FIT_WEAK_SD => {
                format!("The order of the {sounds} they were cut from gives a weak sign of it: {figures}, {sd:.1} standard deviations under ({few}).")
            }
            Some(sd) => {
                let level = format!(
                    "The order of the {sounds} they were cut from shows no sign of it: {figures}, {:.1} standard deviations {} ({few}).",
                    sd.abs(),
                    if sd >= 0.0 { "under" } else { "over" }
                );
                if gap { format!("{level} The gap is then how the pieces {pieces} follow one another.") } else { level }
            }
        }
    }
}

/// How well `recordings`, taken together, keep `character`'s order: their bits per syllable, the
/// same for `shuffles` shuffles of their syllables and for `shuffles` shuffles of their whole
/// sounds, each drawn on `seed`, and how many of their classes the character holds. `None` when
/// they hold no syllable. With no shuffle drawn, each baseline is the recorded order itself and
/// nothing is said of a gap.
pub fn fit(character: &Loaded, recordings: &[Sounds], shuffles: usize, seed: u64) -> Option<Fit> {
    let run_together: Vec<Phrases> = recordings.iter().map(joined).collect();
    let bits = bits_per_syllable(character, &run_together)?;
    Some(Fit {
        syllables: run_together.iter().flatten().map(Vec::len).sum(),
        sounds: recordings.iter().flatten().map(Vec::len).sum(),
        phrases: recordings.iter().map(Vec::len).sum(),
        bits,
        shuffled: Baseline::of(&shuffled_bits(character, &run_together, shuffles, seed), bits),
        sound_shuffled: Baseline::of(&sound_shuffled_bits(character, recordings, shuffles, seed), bits),
        shuffles,
        held: held(character, &run_together),
    })
}

/// The folder learned characters are kept in, one `<name>.json` each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.json"))
    }

    /// The names kept, sorted. A file whose name could not be a character's is left out.
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_string))
            .filter(|n| check_name(n).is_ok())
            .collect();
        out.sort();
        out
    }

    /// Keep `c` under its name, replacing a character of that name. Refused when the name cannot
    /// be kept or the character would not load.
    pub fn save(&self, c: &Character) -> Result<PathBuf, String> {
        check_name(&c.name)?;
        Loaded::new(c.clone())?;
        let path = self.file(&c.name);
        let text = serde_json::to_vec(c).map_err(|e| format!("character {}: {e}", c.name))?;
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        crate::save_jail::write_replacing(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    /// The character kept as `name`, checked; `Ok(None)` when none is. A file that does not parse,
    /// does not load or holds another name is an error that names the file.
    pub fn load(&self, name: &str) -> Result<Option<Loaded>, String> {
        if check_name(name).is_err() {
            return Ok(None);
        }
        let path = self.file(name);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let c: Character = serde_json::from_str(&text).map_err(|e| format!("{} does not parse: {e}", path.display()))?;
        if c.name != name {
            return Err(format!("{} holds a character named {:?}, not {name:?}", path.display(), c.name));
        }
        Loaded::new(c).map(Some).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// A character a policy performs: a built-in one, or one read from a store.
#[derive(Debug, Clone)]
pub enum Held {
    BuiltIn(&'static Loaded),
    Kept(Arc<Loaded>),
}

impl Deref for Held {
    type Target = Loaded;

    fn deref(&self) -> &Loaded {
        match self {
            Held::BuiltIn(l) => l,
            Held::Kept(l) => l,
        }
    }
}

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        self.character == other.character
    }
}

/// Every name `find` knows: the built-in ones, then those kept in `store`.
pub fn names(store: Option<&Store>) -> Vec<String> {
    character::NAMES.iter().map(|n| n.to_string()).chain(store.map(Store::names).unwrap_or_default()).collect()
}

/// An exact learned name takes precedence over an alias, even if the file is broken.
/// [`Store::load`] excludes canonical built-in names before constructing a path.
pub fn find(name: &str, store: Option<&Store>) -> Result<Held, String> {
    if let Some(kept) = store.map(|s| s.load(name)).transpose()?.flatten() {
        return Ok(Held::Kept(Arc::new(kept)));
    }
    character::named(name).map(Held::BuiltIn).ok_or_else(|| format!("no character named {name:?} (there is: {})", names(store).join(", ")))
}

/// The character Stage's Chirp plays for the saved name `name`, using its canonical name
/// when found, else the built-in chirp with why (the file was removed, or is no longer sound). The
/// caller logs the reason and shows it; nothing is saved here, so the setting stands and the
/// character plays again once its file is back.
pub fn or_chirp(name: &str, store: Option<&Store>) -> (String, Option<String>) {
    match find(name, store) {
        Ok(held) => (held.character.name.clone(), None),
        Err(e) => (crate::settings::DEFAULT_STAGE_CHARACTER.to_string(), Some(format!("{e}: Chirp plays {}", crate::settings::DEFAULT_STAGE_CHARACTER))),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::character::{Performer, Steer};

    /// A fresh folder for one test, by its tag.
    fn tmp(tag: &str) -> PathBuf {
        crate::test_dir::fresh(&format!("learned-{tag}"))
    }

    /// A reading of `count` syllables between 2 and 9 semitones over 1 kHz: level ones, rises,
    /// falls and wobbles of several lengths, 4 to a phrase.
    pub(crate) fn reading(count: usize) -> Reading {
        let mut r = Reading::default();
        for i in 0..count {
            let rest = if i == 0 { 5 } else if i % 4 == 0 { 40 } else { 6 };
            for _ in 0..rest {
                r.st.push(0.0);
                r.db.push(-60.0);
                r.bright.push(0.0);
                r.buzz.push(0.0);
            }
            let len = [4, 8, 16, 30][i % 4];
            let a = r.st.len();
            for f in 0..len {
                let x = f as f32 / (len - 1) as f32;
                let st = match i % 5 {
                    0 => 5.0,
                    1 => 2.0 + 6.0 * x,
                    2 => 9.0 - 5.0 * x,
                    3 => 5.0 + 2.0 * (x * 25.0).sin(),
                    _ => 3.0 + 0.4 * x,
                };
                r.st.push(st);
                r.db.push(-3.0 - x);
                r.bright.push(0.5 + 0.1 * (i % 3) as f32);
                r.buzz.push(0.1);
            }
            r.spans.push((a, a + len));
        }
        r
    }

    /// Seen failing with the length edges off by one, with the wobble shape taken out, and with
    /// the median of an even count taken as its upper middle.
    #[test]
    fn a_syllable_is_classed_by_length_shape_and_register() {
        let line = |n: usize, f: &dyn Fn(f32) -> f32| -> Vec<f32> { (0..n).map(|i| f(i as f32 / (n.max(2) - 1) as f32)).collect() };
        assert_eq!(class_of(&line(4, &|_| -3.0)), [0, 0, 0]);
        assert_eq!(class_of(&line(5, &|_| 0.0)), [1, 0, 1]);
        assert_eq!(class_of(&line(11, &|x| 12.0 + 4.0 * x)), [2, 1, 2]);
        assert_eq!(class_of(&line(26, &|x| 6.0 - 4.0 * x)), [3, 2, 1]);
        // Five turns and it ends where it began: a wobble, not a rise or a fall.
        assert_eq!(class_of(&[0.0, 2.0, 0.0, 2.0, 0.0, 2.0, 0.2]), [1, 3, 1]);
        // A span under a semitone is level however it turns.
        assert_eq!(class_of(&[0.0, 0.4, 0.0, 0.4, 0.0, 0.4]), [1, 0, 1]);
        // An even count takes the mean of the middle two: -1 and 0.5 give -0.25, under 1 kHz.
        assert_eq!(class_of(&[-1.0, -1.0, 0.5, 0.5])[2], 0);
    }

    /// A learned character recites its recordings in order: the syllables of its recital are the
    /// recordings' syllables one after another, level and brightness alike, and a phrase ends at
    /// each rest of 300 ms or more and where a recording ends. The second recording here is the
    /// first one's opening 1 dB lower, so its syllables share their classes with the first's and
    /// only the order tells them apart. Seen failing with the recital taking each class's
    /// syllables last to first.
    #[test]
    fn a_learned_character_recites_its_recordings_in_order() {
        let mut second = reading(9);
        second.db.iter_mut().for_each(|v| *v -= 1.0);
        let readings = [reading(30), second];
        let l = crate::character::Loaded::new(learn("whale", "", &readings).unwrap().character).unwrap();
        let order = l.recital().expect("a learned character holds its recordings' order");
        let round = |v: &[f32], to: f32| -> Vec<f32> { v.iter().map(|x| (x * to).round() / to).collect() };
        let recorded: Vec<(Vec<f32>, Vec<f32>)> = readings.iter().flat_map(|r| r.spans.iter().map(|&(a, b)| (round(&r.db[a..b], 100.0), round(&r.bright[a..b], 1000.0)))).collect();
        let recited: Vec<(Vec<f32>, Vec<f32>)> = order.iter().flatten().map(|&i| (l.character.syllables[i].db.clone(), l.character.syllables[i].bright.clone())).collect();
        assert_eq!(recited.len(), 39);
        let first = recited.iter().zip(&recorded).position(|(a, b)| a != b);
        assert_eq!(first, None, "the recital leaves the recordings' order at syllable {first:?}");
        // 30 syllables 4 to a phrase are 8 phrases, and 9 more are 3.
        let phrases: Vec<usize> = order.split(Option::is_none).map(<[Option<usize>]>::len).filter(|&n| n > 0).collect();
        assert_eq!(phrases, [4, 4, 4, 4, 4, 4, 4, 2, 4, 4, 1]);
    }

    /// The class order is counted as the recordings had it. Seen failing with the phrase split
    /// taken out: 2 phrases, one a recording, for 12.
    #[test]
    fn learning_counts_what_followed_what_with_phrase_starts_and_ends() {
        let l = learn("test-voice", " Made for a test. ", &[reading(24), reading(24)]).unwrap();
        let c = &l.character;
        assert_eq!((c.name.as_str(), c.description.as_str(), c.frame_ms), ("test-voice", "Made for a test.", 10.0));
        assert_eq!((c.syllables.len(), l.phrases), (48, 12));
        let to = |ctx: &[i32]| c.next.iter().find(|n| n.ctx == ctx).map(|n| n.to.clone()).unwrap_or_default();
        // After none: every syllable and every phrase end.
        assert_eq!(to(&[]).len(), 48 + 12);
        assert_eq!(to(&[]).iter().filter(|&&k| k == END).count(), 12);
        // A phrase opens after two starts and after one, 12 times each.
        assert_eq!((to(&[START, START]).len(), to(&[START]).len()), (12, 12));
        // The rest before a phrase's first syllable is not kept; the 6 frames inside one are.
        let gaps: Vec<u16> = c.syllables.iter().take(5).map(|s| s.gap).collect();
        assert_eq!(gaps, [0, 6, 6, 6, 0]);
        assert_eq!(c.range_st, Some([2.0, 9.0]));
        // Sorted, so the same audio gives the same file.
        assert!(c.classes.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(learn("test-voice", "Made for a test.", &[reading(24), reading(24)]).unwrap(), l);
    }

    /// Seen failing with the count check taken out of `learn`: 19 syllables made a character.
    #[test]
    fn too_little_audio_is_refused_with_the_count() {
        let e = learn("thin", "", &[reading(19)]).unwrap_err();
        assert!(e.contains("holds 19 syllables in 1 recordings") && e.contains("at least 20"), "{e}");
        assert!(learn("thin", "", &[reading(20)]).is_ok());
        assert!(learn("thin", "", &[]).unwrap_err().contains("holds 0 syllables"));
    }

    /// Seen failing with the span check cut down to "not empty": the span past the end panicked.
    #[test]
    fn a_reading_that_does_not_hold_together_and_a_bad_name_are_refused() {
        let mut short = reading(24);
        short.db.pop();
        assert!(learn("x", "", &[short]).unwrap_err().contains("recording 1"));
        let mut past = reading(24);
        past.spans.push((5000, 5004));
        assert!(learn("x", "", &[reading(24), past]).unwrap_err().contains("recording 2: the syllable at frames 5000 to 5004"));
        for name in ["", "Whale", "a b", "../x", "x.json", &"n".repeat(25)] {
            assert!(learn(name, "", &[reading(24)]).unwrap_err().contains("must be 1 to 24"), "{name:?}");
        }
        assert!(learn("chirp", "", &[reading(24)]).unwrap_err().contains("built-in"));
    }

    /// A learned character stays in its recordings' pitch span however far it strays. Seen
    /// failing with the performer back on `PITCH_ST` for every character: frames left 2 to 9.
    #[test]
    fn a_learned_character_performs_inside_its_recordings_span() {
        let l = Loaded::new(learn("narrow", "", &[reading(40)]).unwrap().character).unwrap();
        assert_eq!(l.range_st(), [2.0, 9.0]);
        // As learned, and steered calm and agitated: the span holds under each.
        for (seed, energy) in (0..10).flat_map(|seed| [None, Some(0.0), Some(1.0)].map(|e| (seed, e))) {
            let mut p = Performer::new(seed);
            let frames: Vec<_> = (0..3000).map(|_| p.frame(&l, crate::character::Steer { stray: 1.0, energy, ..Default::default() })).filter(|f| f.on).collect();
            assert!(frames.len() > 500, "seed {seed}, energy {energy:?}: {} frames sound", frames.len());
            let (lo, hi) = frames.iter().fold((f32::MAX, f32::MIN), |(a, b), f| (a.min(f.st), b.max(f.st)));
            assert!(lo >= 2.0 - 1e-3 && hi <= 9.0 + 1e-3, "seed {seed}, energy {energy:?}: the performance spans {lo} to {hi}");
        }
    }

    /// Seen failing with `find` looking only at the built-in characters: the kept one was not found.
    #[test]
    fn a_kept_character_is_found_by_name_after_the_built_in_ones() {
        let store = Store::new(tmp("find"));
        assert_eq!(names(Some(&store)), ["chirp", "Bright", "Low", "Bramble"]);
        let made = learn("whale", "Long calls.", &[reading(30)]).unwrap().character;
        let path = store.save(&made).unwrap();
        assert_eq!(path, store.dir().join("whale.json"));
        assert_eq!(names(Some(&store)), ["chirp", "Bright", "Low", "Bramble", "whale"]);
        let found = find("whale", Some(&store)).unwrap();
        assert_eq!(found.character, made, "what was saved is what loads");
        assert!(matches!(find("chirp", Some(&store)).unwrap(), Held::BuiltIn(_)));
        // Without the store, and for a name in neither, the refusal lists what there is.
        assert_eq!(find("whale", None).unwrap_err(), "no character named \"whale\" (there is: chirp, Bright, Low, Bramble)");
        assert_eq!(find("seal", Some(&store)).unwrap_err(), "no character named \"seal\" (there is: chirp, Bright, Low, Bramble, whale)");
        // A name that could leave the folder is only ever unknown.
        assert!(find("../whale", Some(&store)).unwrap_err().starts_with("no character named"));
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    #[test]
    fn aliases_play_the_canonical_character_without_extra_list_entries() {
        assert_eq!(names(None), ["chirp", "Bright", "Low", "Bramble"]);
        for (alias, canonical) in [("bright", "Bright"), ("low", "Low"), ("LOW", "Low")] {
            assert_eq!(or_chirp(alias, None), (canonical.to_string(), None));
        }
    }

    #[test]
    fn an_exact_learned_name_takes_precedence_over_a_built_in_alias() {
        let store = Store::new(tmp("aliases"));
        for (name, canonical) in [("bright", "Bright"), ("low", "Low")] {
            let made = learn(name, "Kept voice.", &[reading(30)]).unwrap().character;
            let path = store.save(&made).unwrap();
            assert_eq!(find(name, Some(&store)).unwrap().character, made);
            assert_eq!(or_chirp(name, Some(&store)), (name.to_string(), None));
            assert!(matches!(find(canonical, Some(&store)).unwrap(), Held::BuiltIn(_)));
            assert!(store.load(canonical).unwrap().is_none());
            std::fs::write(&path, "{").unwrap();
            assert!(find(name, Some(&store)).unwrap_err().contains("does not parse"));
            std::fs::remove_file(path).unwrap();
            assert_eq!(or_chirp(name, Some(&store)), (canonical.to_string(), None));
        }
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    /// The character Stage's Chirp plays for a saved name: the name itself while it is kept or
    /// built in, and chirp with the reason once its file is removed or no longer parses. Seen
    /// failing with `or_chirp` giving the saved name back whatever `find` said: the removed
    /// whale read ("whale", None) where ("chirp", Some(..)) was expected.
    #[test]
    fn a_saved_character_that_is_gone_falls_back_to_chirp_and_says_why() {
        let store = Store::new(tmp("or-chirp"));
        store.save(&learn("whale", "", &[reading(30)]).unwrap().character).unwrap();
        assert_eq!(or_chirp("whale", Some(&store)), ("whale".to_string(), None));
        assert_eq!(or_chirp("chirp", None), ("chirp".to_string(), None));
        std::fs::remove_file(store.dir().join("whale.json")).unwrap();
        let (plays, why) = or_chirp("whale", Some(&store));
        assert_eq!((plays.as_str(), why.as_deref()), ("chirp", Some("no character named \"whale\" (there is: chirp, Bright, Low, Bramble): Chirp plays chirp")));
        std::fs::write(store.dir().join("otter.json"), "{").unwrap();
        let (plays, why) = or_chirp("otter", Some(&store));
        assert!(plays == "chirp" && why.as_deref().is_some_and(|w| w.contains("otter.json does not parse") && w.ends_with("Chirp plays chirp")), "{why:?}");
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    /// Seen failing with the name in the file not compared with the file's: seal.json loaded as
    /// the whale.
    #[test]
    fn a_kept_file_that_is_not_sound_is_refused_by_its_path() {
        let store = Store::new(tmp("unsound"));
        let mut c = learn("whale", "", &[reading(30)]).unwrap().character;
        store.save(&c).unwrap();
        std::fs::write(store.dir().join("seal.json"), std::fs::read(store.dir().join("whale.json")).unwrap()).unwrap();
        let e = find("seal", Some(&store)).unwrap_err();
        assert!(e.contains("seal.json holds a character named \"whale\", not \"seal\""), "{e}");
        std::fs::write(store.dir().join("otter.json"), "{").unwrap();
        assert!(find("otter", Some(&store)).unwrap_err().contains("otter.json does not parse"));
        // Neither a built-in name nor an unsound character is saved.
        c.name = "chirp".into();
        assert!(store.save(&c).unwrap_err().contains("built-in"));
        c.name = "whale".into();
        c.syllables[0].st.push(1.0);
        assert!(store.save(&c).unwrap_err().contains("syllable 0"));
        std::fs::remove_dir_all(store.dir()).unwrap();
    }

    /// A character of three classes, one syllable each, 2 frames long and marked by its buzz
    /// (class i buzzes i tenths), whose order is `next` as (context, what followed it).
    fn hand_made(next: &[(&[i32], &[i32])]) -> Loaded {
        let c = Character {
            name: "hand".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: (0..3).map(|i| [i, 0, 0]).collect(),
            syllables: (0..3u8).map(|i| Syllable { c: u16::from(i), gap: 0, st: vec![0.0; 2], db: vec![0.0; 2], bright: vec![0.5; 2], buzz: vec![f32::from(i) / 10.0; 2] }).collect(),
            next: next.iter().map(|(ctx, to)| Next { ctx: ctx.to_vec(), to: to.to_vec() }).collect(),
            range_st: None,
        };
        Loaded::new(c).unwrap()
    }

    /// Three classes that go round, nine times in ten: 0 to 1 to 2 to 0. A phrase opens on 0 and
    /// ends after one 2 in ten.
    fn cycle() -> Loaded {
        hand_made(&[
            (&[], &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, END, END]),
            (&[START, START], &[0, 0, 0]),
            (&[0], &[1, 1, 1, 1, 1, 1, 1, 1, 1, 2]),
            (&[1], &[2, 2, 2, 2, 2, 2, 2, 2, 2, 0]),
            (&[2], &[0, 0, 0, 0, 0, 0, 0, 0, 1, END]),
        ])
    }

    /// The same three classes with no order: the empty context alone, class 0 ten times in
    /// twenty, class 1 seven and class 2 three.
    fn no_order() -> Loaded {
        hand_made(&[(&[], &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, END])])
    }

    /// The classes `c` performs over `frames` frames on `seed`, phrase by phrase, read off the
    /// performer's own frames: a syllable's class by its buzz, and a phrase's end by the rest
    /// after it (a `hand_made` character keeps no rest inside a phrase).
    fn performed(c: &Loaded, seed: u64, frames: usize) -> Phrases {
        let mut p = Performer::new(seed);
        let mut out: Phrases = vec![Vec::new()];
        let mut rested = false;
        for _ in 0..frames {
            let f = p.frame(c, Steer::default());
            if !f.on {
                rested = true;
                continue;
            }
            if f.start {
                if rested && out.last().is_some_and(|phrase| !phrase.is_empty()) {
                    out.push(Vec::new());
                }
                let class = c.character.classes[(f.buzz * 10.0).round() as usize];
                out.last_mut().expect("one phrase at least").push(class);
            }
            rested = false;
        }
        out.retain(|phrase| !phrase.is_empty());
        out
    }

    /// `recording` with every syllable a sound of its own, as a recording with a rest before each
    /// syllable is cut.
    fn each_alone(recording: &Phrases) -> Sounds {
        recording.iter().map(|phrase| phrase.iter().map(|class| vec![*class]).collect()).collect()
    }

    /// `fit` on the tool's own shuffles and seed, of sounds as cut.
    fn fit_of_sounds(c: &Loaded, recordings: &[Sounds]) -> Fit {
        fit(c, recordings, FIT_SHUFFLES, FIT_SEED).expect("syllables to fit")
    }

    /// `fit_of_sounds` of recordings whose every syllable is a sound of its own.
    fn fit_of(c: &Loaded, recordings: &[Phrases]) -> Fit {
        fit_of_sounds(c, &recordings.iter().map(each_alone).collect::<Vec<_>>())
    }

    /// A fit reads a recording's classes and phrases as `learn` took them: the same classes in
    /// the same order, in as many phrases. Seen failing with `phrases` not cutting at the rests:
    /// one phrase of 24 syllables and one of 22.
    #[test]
    fn a_recording_is_cut_and_classed_for_a_fit_as_learn_cuts_and_classes_it() {
        let readings = [reading(24), reading(22)];
        let l = learn("test-voice", "", &readings).unwrap();
        let cut: Vec<Phrases> = readings.iter().map(|r| phrases(r).unwrap()).collect();
        let learned: Vec<[u8; 3]> = l.character.syllables.iter().map(|s| l.character.classes[usize::from(s.c)]).collect();
        let read: Vec<[u8; 3]> = cut.iter().flatten().flatten().copied().collect();
        assert_eq!(read, learned);
        // 24 and 22 syllables, 4 to a phrase: 6 phrases each, the last of the second one of 2.
        assert_eq!(cut.iter().map(|p| p.iter().map(Vec::len).collect::<Vec<_>>()).collect::<Vec<_>>(), [vec![4; 6], vec![4, 4, 4, 4, 4, 2]]);
        assert_eq!(cut.iter().map(Vec::len).sum::<usize>(), l.phrases);
        // The same syllables kept in their sounds are the same classes in the same phrases.
        for (r, phrases) in readings.iter().zip(&cut) {
            assert_eq!(&joined(&sounds(r).unwrap()), phrases);
        }
        // A reading that does not hold together is refused here as it is there, without the
        // recording's number, which only `learn` knows.
        let mut past = reading(24);
        past.spans.push((5000, 5004));
        assert!(phrases(&past).unwrap_err().starts_with("the syllable at frames 5000 to 5004"));
        assert!(sounds(&past).unwrap_err().starts_with("the syllable at frames 5000 to 5004"));
    }

    /// Syllables with no rest between them are pieces of one sound. Three syllables end to end,
    /// one after a rest of 2 frames, and after a rest of 40 frames, which begins a phrase, two
    /// more end to end: 6 syllables in 2 phrases, cut from 3 sounds of 3, 1 and 2 syllables.
    /// Seen failing with a rest of up to 5 frames taken as none: the first phrase came back as
    /// one sound of 4 syllables.
    #[test]
    fn syllables_with_no_rest_between_them_are_kept_as_one_sound() {
        let frames = 80;
        let r = Reading {
            st: vec![3.0; frames],
            db: vec![0.0; frames],
            bright: vec![0.5; frames],
            buzz: vec![0.0; frames],
            spans: vec![(0, 3), (3, 6), (6, 12), (14, 20), (60, 64), (64, 70)],
        };
        // Level at 3 semitones over 1 kHz: under 5 frames is the shortest length, 6 the next.
        let (short, longer) = ([0, 0, 1], [1, 0, 1]);
        let cut = sounds(&r).unwrap();
        assert_eq!(cut, vec![vec![vec![short, short, longer], vec![longer]], vec![vec![short, longer]]]);
        assert_eq!(joined(&cut), phrases(&r).unwrap());
        assert_eq!(joined(&cut).iter().map(Vec::len).collect::<Vec<_>>(), [4, 2]);
        assert_eq!(sounds(&Reading::default()), Ok(vec![]));
    }

    /// A performance drawn from an order reads under its own shuffles, and one drawn with no
    /// order reads level with them under that same order. Measured on seed 1 over 600 frames:
    /// the cycle's performance, 174 syllables in 5 phrases, reads 0.65 bits a syllable against
    /// 2.47 for its shuffles, which spread 0.12: 1.82 bits and 15.2 standard deviations. The
    /// margins are about half of that. The performance with no order, 131 syllables, reads 0.48
    /// standard deviations over its shuffles under the cycle. Seen failing with the order read
    /// from the empty context alone (1.75 bits against 1.75) and with the shuffle left out (0.65
    /// against 0.65): no gap either way.
    #[test]
    fn a_performance_of_an_order_reads_under_its_shuffles_and_one_with_no_order_reads_level() {
        let (cycle, flat) = (cycle(), no_order());
        let ordered = performed(&cycle, 1, 600);
        let f = fit_of(&cycle, std::slice::from_ref(&ordered));
        assert_eq!((f.syllables, f.phrases, f.shuffles, f.held), (174, 5, FIT_SHUFFLES, 174));
        assert!(f.gap_bits() > 0.9, "{f:?}");
        assert!(f.gap_sd().is_some_and(|sd| sd > 7.0), "{:?} in {f:?}", f.gap_sd());
        assert_eq!(f.shuffled.at_or_under, 0, "{f:?}");
        assert_eq!(
            f.reading("hand"),
            "The syllables stand in an order hand's order predicts: 0.65 bits a syllable against 2.47 for the same syllables shuffled, 15.2 standard deviations under (0 of 1000 shuffles read as few bits)."
        );
        // The same three classes drawn with no order, under the cycle: no gap to speak of.
        let unordered = performed(&flat, 1, 600);
        let f = fit_of(&cycle, std::slice::from_ref(&unordered));
        assert_eq!(f.syllables, 131);
        assert!(f.gap_sd().is_some_and(|sd| sd.abs() < FIT_WEAK_SD), "{:?} in {f:?}", f.gap_sd());
        assert!(f.shuffled.at_or_under > 100, "{f:?}");
        assert!(f.reading("hand").starts_with("No sign of hand's order: "), "{}", f.reading("hand"));
    }

    /// Under a character with no order every order of the same syllables reads the same, so the
    /// gap is nothing and is not given in standard deviations, whatever the recording: its own
    /// performance, or the cycle's, which is all order. Seen failing with the gap given in
    /// standard deviations whatever the spread: -1.01, one rounding error over another.
    #[test]
    fn a_character_with_no_order_reads_every_order_the_same() {
        let (cycle, flat) = (cycle(), no_order());
        for recording in [performed(&flat, 1, 600), performed(&cycle, 1, 600)] {
            let f = fit_of(&flat, std::slice::from_ref(&recording));
            assert!(f.gap_bits().abs() < FIT_NO_SPREAD && f.shuffled.sd < FIT_NO_SPREAD, "{f:?}");
            assert_eq!((f.gap_sd(), f.sound_gap_sd()), (None, None), "{f:?}");
            assert_eq!(f.shuffled.at_or_under, FIT_SHUFFLES, "{f:?}");
            assert_eq!(f.reading("flat"), format!("Every order of these {} syllables reads the same under flat's order, so it cannot be judged.", f.syllables));
        }
    }

    /// The bits of five syllables worked out by hand, through every path of the smoothing. The
    /// character holds classes 0 and 1: nothing came before 0 three times, 1 once and a phrase
    /// end once, and after 1 came 0 three times. So the empty context was seen 5 times with 3
    /// kinds of follower, and with 49 outcomes it gives 0 the chance (3 + 3/49) / 8 = 150/392, 1
    /// and the phrase end 52/392, and a class it does not hold 3/392. The context of 1 was seen
    /// 3 times with 1 kind, so after 1 it gives 1 and the phrase end (0 + 52/392) / 4 = 13/392
    /// each and a class not held (0 + 3/392) / 4 = 3/1568. A class's chance is then taken among
    /// the classes: divided by 1 less the phrase end's. The file is also made to hold a context
    /// under the code a class not held is given, which no recording makes: it is passed over.
    /// Seen failing four ways against the 3.78 bits a syllable worked out here: with no
    /// smoothing (infinite), with a class not held read as class 0 (2.03), with the context under
    /// its code used (4.21), and with the phrase end's chance left in (3.93). The sentence's one
    /// syllable of a class not held was seen failing as "1 of the 5 syllables are".
    #[test]
    fn a_class_that_never_followed_and_a_class_not_held_take_the_bits_the_smoothing_leaves() {
        let c = Loaded::new(Character {
            name: "two".into(),
            description: String::new(),
            frame_ms: 10.0,
            classes: vec![[0, 0, 0], [1, 0, 0]],
            syllables: (0..2).map(|c| Syllable { c, gap: 0, st: vec![0.0; 2], db: vec![0.0; 2], bright: vec![0.5; 2], buzz: vec![0.0; 2] }).collect(),
            next: vec![Next { ctx: vec![], to: vec![0, 0, 0, 1, END] }, Next { ctx: vec![1], to: vec![0, 0, 0] }, Next { ctx: vec![UNHELD], to: vec![1, 1, 1] }],
            range_st: None,
        })
        .unwrap();
        let not_held = [3, 3, 2];
        let bits = |p: f64| -p.log2();
        // 0 and then 1 with nothing before them: the empty context.
        let opening = bits(150.0 / 340.0) + bits(52.0 / 340.0);
        // 1 after 1, which never followed it, and a class not held after 1.
        let after_one = bits(13.0 / 379.0) + bits(3.0 / 1516.0);
        // 0 after the class not held: no context holds that class, so the empty one again.
        let after_unheld = bits(150.0 / 340.0);
        let recording: Phrases = vec![vec![[0, 0, 0], [1, 0, 0], [1, 0, 0], not_held, [0, 0, 0]]];
        let got = bits_per_syllable(&c, std::slice::from_ref(&recording)).unwrap();
        assert!((got - (opening + after_one + after_unheld) / 5.0).abs() < 1e-12, "{got} for {}", (opening + after_one + after_unheld) / 5.0);
        // A class not held costs most: 9.0 bits after 1, against 4.9 for 1 itself there.
        assert!((bits(3.0 / 1516.0) - 8.98).abs() < 0.01 && (bits(13.0 / 379.0) - 4.87).abs() < 0.01);
        assert_eq!(known_share(&c, std::slice::from_ref(&recording)), Some(0.8));
        let f = fit_of(&c, std::slice::from_ref(&recording));
        assert_eq!((f.syllables, f.held, f.known_share()), (5, 4, 0.8));
        assert!(f.reading("two").ends_with(" 1 of the 5 syllables is of a class two does not hold."), "{}", f.reading("two"));
        // A second phrase opens on the empty context again, whatever closed the first.
        let two: Phrases = vec![vec![[1, 0, 0]], vec![[1, 0, 0]]];
        let got = bits_per_syllable(&c, std::slice::from_ref(&two)).unwrap();
        assert!((got - bits(52.0 / 340.0)).abs() < 1e-12, "{got}");
    }

    /// One seed gives one baseline, the shuffle is the one a second implementation gives, and a
    /// shuffle keeps every recording's own classes and the length of each of its phrases. The
    /// orders expected of `shuffle` were worked out by SplitMix64 and Fisher-Yates written again
    /// in Python. Seen failing with the swap drawn from one place fewer (3, 7, 5, 1, 6, 4, 0, 2),
    /// with the seed not used, with one shuffle taken across both recordings, and with a
    /// shuffle's phrases run together.
    #[test]
    fn one_seed_gives_one_baseline_and_a_shuffle_stays_inside_its_recording_and_its_phrases() {
        let mut state = 0;
        let mut v: Vec<i32> = (0..8).collect();
        shuffle(&mut v, &mut state);
        assert_eq!(v, [2, 5, 0, 3, 4, 6, 1, 7]);
        v = (0..8).collect();
        shuffle(&mut v, &mut state);
        assert_eq!(v, [3, 7, 0, 5, 6, 2, 1, 4], "the generator runs on from one shuffle to the next");
        let (mut v, mut state) = ((0..8).collect::<Vec<i32>>(), 7);
        shuffle(&mut v, &mut state);
        assert_eq!(v, [1, 4, 5, 2, 6, 0, 3, 7]);

        let c = cycle();
        let recording = performed(&c, 1, 600);
        let base = shuffled_bits(&c, std::slice::from_ref(&recording), 50, 3);
        assert_eq!(base.len(), 50);
        assert_eq!(base, shuffled_bits(&c, std::slice::from_ref(&recording), 50, 3));
        assert_ne!(base, shuffled_bits(&c, std::slice::from_ref(&recording), 50, 4));
        assert!(base.iter().all(|b| b.is_finite() && *b > 0.0), "{base:?}");

        // Two recordings of one class each: a shuffle inside a recording changes nothing, where
        // one across them would.
        let apart: [Phrases; 2] = [vec![vec![[0, 0, 0]; 6]], vec![vec![[1, 0, 0]; 6]]];
        let as_recorded = bits_per_syllable(&c, &apart).unwrap();
        assert!(shuffled_bits(&c, &apart, 50, 0).iter().all(|b| *b == as_recorded));
        // One 0 among four 1s, in phrases of 1 and 4 syllables: every shuffle is one of the five
        // places the 0 can take with the phrases kept. The third and fourth places read the same
        // (each is a 1, then the 0, then a 1, inside the second phrase), so `position` names both
        // as the third, and all four readings come up in 200 shuffles.
        let lone: Phrases = vec![vec![[0, 0, 0]], vec![[1, 0, 0]; 4]];
        let places: Vec<f64> = (0..5)
            .map(|at| {
                let mut flat = [[1, 0, 0]; 5];
                flat[at] = [0, 0, 0];
                bits_per_syllable(&c, &[vec![flat[..1].to_vec(), flat[1..].to_vec()]]).unwrap()
            })
            .collect();
        assert!((places[2] - places[3]).abs() < 1e-12, "{places:?}");
        let base = shuffled_bits(&c, std::slice::from_ref(&lone), 200, 0);
        assert!(base.iter().all(|b| places.iter().any(|p| (p - b).abs() < 1e-12)), "{base:?} outside {places:?}");
        let mut seen: Vec<usize> = base.iter().filter_map(|b| places.iter().position(|p| (p - b).abs() < 1e-12)).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen, [0, 1, 2, 4], "each reading came up in 200 shuffles");
    }

    /// The sentence says what the gap to the syllable shuffles shows at each size of it and
    /// counts the syllables of a class the character does not hold. Seen failing with the gap
    /// judged before it is rounded (2.96 read as a weak sign and printed as 3.0) and with the
    /// count of classes not held left out.
    #[test]
    fn the_reading_names_the_gap_by_its_size_and_the_classes_not_held() {
        let at = |bits: f64, sd: f64| {
            let shuffled = Baseline { mean: 4.0, sd, at_or_under: 3 };
            Fit { syllables: 40, sounds: 40, phrases: 2, bits, shuffled, sound_shuffled: shuffled, shuffles: 1000, held: 40 }
        };
        let clear = at(3.4, 0.2);
        assert_eq!(clear.gap_sd().map(|sd| (sd * 1e9).round() / 1e9), Some(FIT_CLEAR_SD));
        assert_eq!(
            clear.reading("chirp"),
            "The syllables stand in an order chirp's order predicts: 3.40 bits a syllable against 4.00 for the same syllables shuffled, 3.0 standard deviations under (3 of 1000 shuffles read as few bits)."
        );
        assert!(at(3.42, 0.2).reading("chirp").starts_with("A weak sign of chirp's order: 3.42 bits a syllable against 4.00 for the same syllables shuffled, 2.9 standard deviations under"));
        assert!(at(3.42, 0.2).reading("chirp").ends_with("A longer recording would settle it."));
        // The gap is judged as it is printed, to one decimal: 2.96 standard deviations print as
        // 3.0 and read as the order, and a gap a hair under 2 prints as 2.0 and reads as a weak
        // sign, so no sentence names a figure on the wrong side of its own line.
        let near = at(3.408, 0.2);
        assert!(near.gap_sd().is_some_and(|sd| (2.95..FIT_CLEAR_SD).contains(&sd)), "{:?}", near.gap_sd());
        assert!(near.reading("chirp").starts_with("The syllables stand in an order chirp's order predicts: 3.41 bits a syllable against 4.00 for the same syllables shuffled, 3.0 standard deviations under"), "{}", near.reading("chirp"));
        assert!(at(3.6, 0.2).gap_sd().is_some_and(|sd| sd < FIT_WEAK_SD), "the sum leaves it a hair under 2");
        assert!(at(3.6, 0.2).reading("chirp").starts_with("A weak sign of chirp's order: 3.60 bits a syllable against 4.00 for the same syllables shuffled, 2.0 standard deviations under"), "{}", at(3.6, 0.2).reading("chirp"));
        assert_eq!(at(3.62, 0.2).reading("chirp"), "No sign of chirp's order: 3.62 bits a syllable against 4.00 for the same syllables shuffled, 1.9 standard deviations under (3 of 1000 shuffles read as few bits).");
        assert!(at(4.3, 0.2).reading("chirp").contains("1.5 standard deviations over ("), "{}", at(4.3, 0.2).reading("chirp"));
        // No spread: nothing is said of the gap, and one syllable is said as one.
        assert_eq!(at(4.0, 0.0).gap_sd(), None);
        assert_eq!(at(4.0, 0.0).reading("chirp"), "Every order of these 40 syllables reads the same under chirp's order, so it cannot be judged.");
        assert_eq!(Fit { syllables: 1, sounds: 1, held: 1, ..at(4.0, 0.0) }.reading("chirp"), "One syllable has no order to judge.");
        let some = Fit { held: 37, ..at(3.4, 0.2) };
        assert!(some.reading("chirp").ends_with("read as few bits). 3 of the 40 syllables are of a class chirp does not hold."), "{}", some.reading("chirp"));
        assert_eq!(some.known_share(), 0.925);
    }

    /// Where a sound was cut into more than one syllable, the sentence goes on to the order of
    /// the sounds: what the gap to the sound shuffles shows at each size of it, and, where the
    /// syllable shuffles left a gap and the sound shuffles none, that the gap is the order
    /// inside the sounds. Seen failing with the sounds never read (each sentence ended at the
    /// syllable shuffles) and with their gap judged before it is rounded (2.96 read as a weak
    /// sign and printed as 3.0).
    #[test]
    fn the_reading_goes_on_to_the_order_of_the_sounds_where_a_sound_holds_more_than_one_syllable() {
        // 40 syllables that read 3.40 bits each: 3.0 standard deviations under their syllable
        // shuffles, or 1.9 with the shuffles at 3.78, and cut from `sounds` sounds whose own
        // shuffles read `mean` and spread `sd`.
        let cut = |shuffled_mean: f64, sounds: usize, mean: f64, sd: f64, at_or_under: usize| Fit {
            syllables: 40,
            sounds,
            phrases: 2,
            bits: 3.4,
            shuffled: Baseline { mean: shuffled_mean, sd: 0.2, at_or_under: 3 },
            sound_shuffled: Baseline { mean, sd, at_or_under },
            shuffles: 1000,
            held: 40,
        };
        let sign = "The syllables stand in an order chirp's order predicts: 3.40 bits a syllable against 4.00 for the same syllables shuffled, 3.0 standard deviations under (3 of 1000 shuffles read as few bits).";
        let no_sign = "No sign of chirp's order: 3.40 bits a syllable against 3.78 for the same syllables shuffled, 1.9 standard deviations under (3 of 1000 shuffles read as few bits).";
        let goes_on = |f: Fit, first: &str, then: &str| assert_eq!(f.reading("chirp"), format!("{first} {then}"), "{f:?}");
        goes_on(
            cut(4.0, 12, 3.7, 0.1, 0),
            sign,
            "The order of the 12 unbroken sounds they were cut from is one chirp's order predicts: 3.70 with whole sounds shuffled, 3.0 standard deviations under (0 of 1000).",
        );
        goes_on(
            cut(4.0, 12, 3.65, 0.1, 7),
            sign,
            "The order of the 12 unbroken sounds they were cut from gives a weak sign of it: 3.65 with whole sounds shuffled, 2.5 standard deviations under (7 of 1000).",
        );
        // A gap to the syllable shuffles and none to the sound shuffles: the order inside the
        // sounds, which the sentence says, under their shuffles or over them.
        goes_on(
            cut(4.0, 12, 3.41, 0.1, 400),
            sign,
            "The order of the 12 unbroken sounds they were cut from shows no sign of it: 3.41 with whole sounds shuffled, 0.1 standard deviations under (400 of 1000). The gap is then how the pieces inside a sound follow one another.",
        );
        goes_on(
            cut(4.0, 12, 3.3, 0.1, 800),
            sign,
            "The order of the 12 unbroken sounds they were cut from shows no sign of it: 3.30 with whole sounds shuffled, 1.0 standard deviations over (800 of 1000). The gap is then how the pieces inside a sound follow one another.",
        );
        // One sound, or sounds any order of which reads the same: nothing to judge.
        goes_on(cut(4.0, 1, 3.4, 0.0, 1000), sign, "They were cut from 1 unbroken sound, so there is no order of sounds to judge, and the gap is how the pieces inside it follow one another.");
        goes_on(
            cut(4.0, 3, 3.4, 0.0, 1000),
            sign,
            "Every order of the 3 unbroken sounds they were cut from reads the same, so there is no order of sounds to judge, and the gap is how the pieces inside a sound follow one another.",
        );
        // With no gap to the syllable shuffles there is none to explain.
        goes_on(cut(3.78, 12, 3.41, 0.1, 400), no_sign, "The order of the 12 unbroken sounds they were cut from shows no sign of it: 3.41 with whole sounds shuffled, 0.1 standard deviations under (400 of 1000).");
        goes_on(cut(3.78, 1, 3.4, 0.0, 1000), no_sign, "They were cut from 1 unbroken sound, so there is no order of sounds to judge.");
        // The sounds' gap is judged as it is printed too: 2.96 prints as 3.0 and reads as the order.
        let near = cut(4.0, 12, 3.696, 0.1, 1);
        assert!(near.sound_gap_sd().is_some_and(|sd| (2.95..FIT_CLEAR_SD).contains(&sd)), "{:?}", near.sound_gap_sd());
        goes_on(near, sign, "The order of the 12 unbroken sounds they were cut from is one chirp's order predicts: 3.70 with whole sounds shuffled, 3.0 standard deviations under (1 of 1000).");
        // The classes not held come last, and where every syllable is a sound of its own, or
        // every order of the syllables reads the same, the sounds add nothing.
        let some = Fit { held: 37, ..cut(4.0, 12, 3.7, 0.1, 0) };
        assert!(some.reading("chirp").ends_with("3.0 standard deviations under (0 of 1000). 3 of the 40 syllables are of a class chirp does not hold."), "{}", some.reading("chirp"));
        assert_eq!(cut(4.0, 40, 3.7, 0.1, 0).reading("chirp"), sign);
        let flat = Fit { shuffled: Baseline { mean: 3.4, sd: 0.0, at_or_under: 1000 }, ..cut(4.0, 12, 3.4, 0.0, 1000) };
        assert_eq!(flat.reading("chirp"), "Every order of these 40 syllables reads the same under chirp's order, so it cannot be judged.");
    }

    /// With no syllable there is nothing to fit, and with no shuffle drawn nothing is said of
    /// the gap. Seen failing with the check for no syllable taken out: a figure that is not a
    /// number came back.
    #[test]
    fn recordings_with_no_syllable_have_no_fit() {
        let c = cycle();
        let empty: [Phrases; 2] = [vec![], vec![vec![]]];
        assert_eq!(bits_per_syllable(&c, &empty), None);
        assert_eq!(known_share(&c, &empty), None);
        assert!(shuffled_bits(&c, &empty, 10, 0).is_empty());
        let no_sound: [Sounds; 3] = [vec![], vec![vec![]], vec![vec![vec![]]]];
        assert!(sound_shuffled_bits(&c, &no_sound, 10, 0).is_empty());
        assert_eq!(fit(&c, &no_sound, 10, 0), None);
        assert_eq!(fit(&c, &[], 10, 0), None);
        let recording = each_alone(&performed(&c, 1, 600));
        let f = fit(&c, std::slice::from_ref(&recording), 0, 0).unwrap();
        let as_recorded = Baseline { mean: f.bits, sd: 0.0, at_or_under: 0 };
        assert_eq!((f.shuffles, f.shuffled, f.sound_shuffled, f.gap_sd(), f.sound_gap_sd()), (0, as_recorded, as_recorded, None, None));
        // One shuffle has no spread either.
        let f = fit(&c, std::slice::from_ref(&recording), 1, 0).unwrap();
        assert_eq!((f.shuffles, f.gap_sd(), f.sound_gap_sd()), (1, None, None));
    }

    /// A shuffle of whole sounds keeps the syllables of every sound together and in their order,
    /// every recording's own sounds, and how many sounds each phrase holds; one seed gives one
    /// baseline; and with every sound a single syllable it is the syllable shuffle, bit for bit.
    /// Seen failing with the syllables moved one by one and with the two phrases run into one
    /// (each time a reading outside the six orders the three sounds can take), with one shuffle
    /// taken across both recordings, and with the seed not used.
    #[test]
    fn a_shuffle_of_whole_sounds_keeps_each_sound_together_and_each_phrase_its_count_of_sounds() {
        let c = cycle();
        // Three sounds of 2, 1 and 3 syllables, one in the first phrase and two in the second.
        let (a, b, d) = (vec![[0, 0, 0], [1, 0, 0]], vec![[2, 0, 0]], vec![[1, 0, 0], [1, 0, 0], [0, 0, 0]]);
        let recording: Sounds = vec![vec![a.clone()], vec![b.clone(), d.clone()]];
        // Every order of the three sounds, with one in the first phrase and two in the second.
        let orders: Vec<f64> = [[&a, &b, &d], [&a, &d, &b], [&b, &a, &d], [&b, &d, &a], [&d, &a, &b], [&d, &b, &a]]
            .iter()
            .map(|o| bits_per_syllable(&c, &[vec![o[0].clone(), [o[1].clone(), o[2].clone()].concat()]]).unwrap())
            .collect();
        let among = |bits: &f64| orders.iter().position(|o| (o - bits).abs() < 1e-12);
        let base = sound_shuffled_bits(&c, std::slice::from_ref(&recording), 200, 0);
        assert_eq!(base.len(), 200);
        assert!(base.iter().all(|bits| among(bits).is_some()), "{base:?} outside {orders:?}");
        let mut seen: Vec<usize> = base.iter().filter_map(among).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen, [0, 1, 2, 3, 4, 5], "each order of the sounds came up in 200 shuffles");
        // The check can see a sound taken apart: shuffles of the same six syllables one by one
        // read outside those six orders.
        let one_by_one = shuffled_bits(&c, &[joined(&recording)], 200, 0);
        assert!(one_by_one.iter().any(|bits| among(bits).is_none()), "{one_by_one:?}");

        assert_eq!(base, sound_shuffled_bits(&c, std::slice::from_ref(&recording), 200, 0));
        assert_ne!(base, sound_shuffled_bits(&c, std::slice::from_ref(&recording), 200, 1));
        // Two recordings, each of one kind of sound: a shuffle inside a recording changes
        // nothing, where one across them would.
        let apart: [Sounds; 2] = [vec![vec![a.clone(); 4]], vec![vec![d.clone(); 4]]];
        let as_recorded = bits_per_syllable(&c, &[joined(&apart[0]), joined(&apart[1])]).unwrap();
        assert!(sound_shuffled_bits(&c, &apart, 50, 0).iter().all(|bits| *bits == as_recorded));
        // With every sound one syllable, the two shuffles are one.
        let performance = performed(&c, 1, 600);
        let alone = each_alone(&performance);
        assert_eq!(sound_shuffled_bits(&c, std::slice::from_ref(&alone), 50, 3), shuffled_bits(&c, std::slice::from_ref(&performance), 50, 3));
        let f = fit_of(&c, std::slice::from_ref(&performance));
        assert_eq!((f.sounds, f.sound_shuffled), (f.syllables, f.shuffled));
    }

    /// What the sound shuffle is for. Under the cycle (0 to 1 to 2 to 0), take two kinds of
    /// sound, one cut into the syllables 0 then 1 and one the single syllable 2, 40 of each.
    /// Turn about, they are the cycle: 120 syllables at 0.35 bits each, against 2.45 for their
    /// syllable shuffles (14.8 standard deviations) and 1.34 for their sound shuffles (8.8).
    /// The same 80 sounds in an order drawn on a seed keep no order between them, yet inside
    /// every sound of the first kind 0 is still followed by 1: on eight seeds they read 6.4 to
    /// 9.6 standard deviations under their syllable shuffles, which is not the order of the
    /// sounds, and from 1.8 over to 1.8 under their sound shuffles, which says so. The margins
    /// asked of the gaps are about half of what was measured. Seen failing with the sound
    /// baseline drawn from shuffles of single syllables: the first seed's sounds read 8.0
    /// standard deviations under it, and the sounds in order read both baselines at 2.45.
    #[test]
    fn sounds_in_no_order_read_level_with_their_sound_shuffles_though_their_pieces_keep_an_order() {
        let c = cycle();
        let (pair, single) = (vec![[0, 0, 0], [1, 0, 0]], vec![[2, 0, 0]]);
        let in_order: Sounds = vec![(0..80).map(|i| if i % 2 == 0 { pair.clone() } else { single.clone() }).collect()];
        for seed in 1..=8 {
            let mut mixed = in_order.clone();
            let mut state = seed;
            shuffle(&mut mixed[0], &mut state);
            let f = fit_of_sounds(&c, std::slice::from_ref(&mixed));
            assert_eq!((f.syllables, f.sounds), (120, 80));
            assert!(f.gap_sd().is_some_and(|sd| sd > 3.2), "seed {seed}: {f:?}");
            assert!(f.sound_gap_sd().is_some_and(|sd| sd.abs() < FIT_WEAK_SD), "seed {seed}: {:?} in {f:?}", f.sound_gap_sd());
            assert!(f.sound_shuffled.at_or_under > 20, "seed {seed}: {f:?}");
            let said = f.reading("hand");
            assert!(said.starts_with("The syllables stand in an order hand's order predicts: "), "seed {seed}: {said}");
            assert!(said.contains(" The order of the 80 unbroken sounds they were cut from shows no sign of it: "), "seed {seed}: {said}");
            assert!(said.ends_with(" The gap is then how the pieces inside a sound follow one another."), "seed {seed}: {said}");
        }
        let f = fit_of_sounds(&c, std::slice::from_ref(&in_order));
        assert_eq!((f.syllables, f.sounds, f.phrases), (120, 80, 1));
        assert!(f.gap_sd().is_some_and(|sd| sd > 7.0) && f.sound_gap_sd().is_some_and(|sd| sd > 4.0), "{f:?}");
        assert!(f.sound_gap_bits() > 0.5 && f.sound_gap_bits() < f.gap_bits(), "{f:?}");
        assert_eq!(f.sound_shuffled.at_or_under, 0, "{f:?}");
        assert!(
            f.reading("hand").ends_with(" The order of the 80 unbroken sounds they were cut from is one hand's order predicts: 1.34 with whole sounds shuffled, 8.8 standard deviations under (0 of 1000)."),
            "{}",
            f.reading("hand")
        );
    }

    /// Recordings scored together are each shuffled on draws of their own, the one generator
    /// running on from one recording to the next. One recording given twice then reads the bits
    /// a syllable it reads alone, and each baseline spreads as the mean of two shuffles drawn
    /// apart does: the spread alone over the root of 2, which is 0.71 of it. Measured: 0.72 of it
    /// for the syllable shuffles (0.103 against 0.143) and 0.70 for the sound shuffles (0.079
    /// against 0.113). Seen failing with every recording of a round shuffled from the state the
    /// round began on, in `shuffled_bits` and then in `sound_shuffled_bits`: that baseline spread
    /// 1 of what one alone does, and no other test here saw it.
    #[test]
    fn recordings_scored_together_are_each_shuffled_on_draws_of_their_own() {
        let c = cycle();
        let (pair, single) = (vec![[0, 0, 0], [1, 0, 0]], vec![[2, 0, 0]]);
        let in_order: Sounds = vec![(0..80).map(|i| if i % 2 == 0 { pair.clone() } else { single.clone() }).collect()];
        let alone = fit_of_sounds(&c, std::slice::from_ref(&in_order));
        let twice = fit_of_sounds(&c, &[in_order.clone(), in_order.clone()]);
        assert_eq!((twice.syllables, twice.sounds, twice.phrases, twice.bits), (240, 160, 2, alone.bits));
        for (baseline, two, one) in [("syllable", twice.shuffled, alone.shuffled), ("sound", twice.sound_shuffled, alone.sound_shuffled)] {
            let share = two.sd / one.sd;
            assert!((0.62..0.80).contains(&share), "the {baseline} shuffles of two together spread {share} of what one alone does");
        }
    }
}
