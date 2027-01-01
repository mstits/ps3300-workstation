//! A sound as levels over time, and two sounds against each other. Plain arithmetic on samples:
//! no files, no devices.
//!
//! [`read`] gives the level in each octave from 31.5 Hz to 8 kHz, the level of everything over 20 Hz
//! and the peak, one figure for every [`STEP_S`]. The lowest octave holds the fundamentals of the
//! keys C1 to E1. [`compare`] takes two of those, each read from its own [`onset`], and gives after
//! minus before: per octave over the time both last, per octave per step, and the moments an octave
//! moved in one sound and not as far in the other ([`Move`]).
//!
//! Levels are RMS, dBFS, with no weighting for the ear. The octaves are cut out of the whole
//! sound's spectrum at once, so a step holds the sound of its own 0.25 s and neighbouring octaves
//! add up to the whole. Their edges cross over a third of an octave: with hard edges a note lying
//! on one (F is 21 cents under one in every octave) would change octave with a few cents of drift.
//!
//! What it cannot tell is said, not guessed. An octave more than [`HEARD_DB`] under its own sound,
//! or lost in the noise before the onset, is not compared. Whether a difference is more than the
//! patch's own wobble is known only from takes the caller says are repeats.

use std::sync::Arc;

use rustfft::{Fft, FftPlanner, num_complex::Complex};

use crate::analysis::{median, midi_to_hz};
use crate::gesture::PitchTracker;
use crate::hub::plausible;

/// Seconds of sound in one step.
pub const STEP_S: f32 = 0.25;
/// The sample rates that can be read, Hz. Under the lowest the pitch tracker has no band to search;
/// over the highest one step alone would take gigabytes.
pub const RATES_HZ: std::ops::RangeInclusive<u32> = 1_000..=768_000;
/// The octaves' centres, Hz. Each runs from its centre over the square root of 2 to its centre
/// times that.
pub const OCTAVES_HZ: [f32; 9] = [31.5, 63.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0];
/// Half the width of the crossover between two octaves, octaves.
const CROSS_OCT: f32 = 1.0 / 6.0;
/// The level of the whole sound counts from here up, Hz: under it lie an input's offset and drift.
const WHOLE_FROM_HZ: f32 = 20.0;
/// The lowest level given, dBFS: a step of zeros reads as this.
pub const LOWEST_DBFS: f32 = -100.0;
/// A sound whose loudest [`ONSET_WINDOW_S`] is under this is silence, dBFS.
pub const SILENT_DBFS: f32 = -65.0;
/// An octave further than this under its own sound's level is too quiet to compare, dB.
pub const HEARD_DB: f32 = 45.0;
/// An octave has to be this far over the noise before the onset to be compared, dB.
const OVER_NOISE_DB: f32 = 6.0;
/// An octave that moves by more than this beyond what the other sound's does is a [`Move`], dB. A
/// move goes on until the octave turns back by more than this, however slow it is and whatever
/// smaller beating lies on it.
pub const MOVE_DB: f32 = 6.0;
/// The other sound's octave stayed when it went less than this the same way, dB.
const SAME_MOVE_DB: f32 = 3.0;
/// A move that is never within this of its sound's level is not counted, dB.
const MOVE_HEARD_DB: f32 = 40.0;
/// A move has begun once it is this far from where it started, dB.
const MOVE_BEGUN_DB: f32 = 1.0;
/// A sound that starts or stops at once spreads into the octaves beside its own for that moment. A
/// move there and back at such a moment, this far under the octave beside it, is that, dB.
const SPLASH_DB: f32 = 15.0;
/// A repeat makes the same move when it goes the same way, this many steps early or late at most ...
const SAME_TIME_STEPS: f32 = 2.0;
/// ... and at least this share of the way.
const SAME_SIZE: f32 = 0.75;
/// Octaves whose changes lie within this of each other moved together, dB.
const TOGETHER_DB: f32 = 2.0;
/// The level window and hop the onset is looked for with, seconds. The window holds one period of
/// the synth's lowest key, 32.7 Hz: a shorter one reads the swing inside each period as level.
const ONSET_WINDOW_S: f32 = 0.031;
const ONSET_HOP_S: f32 = 0.001;
/// The window that places the onset inside the one it was found in, seconds.
const ONSET_FINE_S: f32 = 0.003;
/// A start has to hold for three quarters of this, seconds: more than a click fills, since a click
/// lasts as long as the window that reads it.
const ONSET_HOLDS_S: f32 = 0.07;
/// The noise before a sound is read over this, seconds, from the first sample that is not zero.
const LEAD_S: f32 = 0.1;
/// What follows a silence is the noise of a stream just opened when it is this far under the
/// loudest, dB. The room in the microphone takes on disk lies 33 to 35 dB under the voice.
const OPENED_DB: f32 = 30.0;
/// What leads into a sound is its noise only when it is this far under the loudest, dB; nearer than
/// that it is sound. A start is counted from this far under the loudest of its first half second.
const START_DB: f32 = 20.0;
/// The noise is read up to this long before the onset, seconds: cut as narrow as the lowest octave
/// is, a sound's start spreads about that far ahead of it.
const NOISE_GAP_S: f32 = 0.1;
/// What a difference has to pass the repeats' spread by to count as outside it, dB, over the number
/// of repeats: a few takes show less than all the patch moves by itself, and two show the least.
const SPREAD_MARGIN_DB: f32 = 2.5;
/// A sound cut into while it plays is faded over this at the cut, seconds, so that the cut does
/// not read as a click in the high octaves.
const CUT_FADE_S: f32 = 0.005;
/// In the low octaves it still does, over about this long before the cut, seconds: a step that ends
/// nearer to the end of the samples counts neither in a comparison nor in the octaves' levels.
const CUT_SPREAD_S: f32 = 0.1;
/// The pitches one held note is looked for between, Hz.
pub const NOTE_BAND_HZ: (f32, f32) = (30.0, 2_100.0);
/// Pitch is read in at most this many places, spread over the sound.
const NOTE_FRAMES: usize = 200;

fn power_db(p: f64) -> f32 {
    ((10.0 * p.max(1e-30).log10()) as f32).max(LOWEST_DBFS)
}

/// Where a sound starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Onset {
    /// Seconds into the samples; 0 for a sound already playing there, and for silence.
    pub at_s: f32,
    /// The sound was within 20 dB of its first half second's loudest from the first sample, so where
    /// it really started is not known.
    pub already_sounding: bool,
    /// Nothing in it reaches [`SILENT_DBFS`].
    pub silent: bool,
}

/// Find where the sound in `x` starts: the first moment that holds over the noise before it and
/// comes within 20 dB of the loudest of its first half second. Both are read from the sound
/// itself, so one sound at two levels starts at the same moment. The noise is read from the head of
/// the samples alone, so how long the silence before a sound is, or the sound after it, does not
/// move the start.
pub fn onset(x: &[f32], sample_rate: u32) -> Onset {
    let sr = sample_rate.max(1) as f32;
    let samples = |s: f32| ((s * sr) as usize).max(1);
    let (win, hop) = (samples(ONSET_WINDOW_S), samples(ONSET_HOP_S));
    let mut sums = Vec::with_capacity(x.len() + 1);
    let mut sum = 0.0f64;
    sums.push(sum);
    for v in x {
        sum += f64::from(plausible(*v)).powi(2);
        sums.push(sum);
    }
    let level_of = |from: usize, len: usize| {
        let to = (from + len).min(x.len());
        power_db((sums[to] - sums[from.min(to)]) / len as f64)
    };
    let level: Vec<f32> = (0..=x.len().saturating_sub(win)).step_by(hop).map(|i| level_of(i, win)).collect();
    let loudest = level.iter().copied().fold(LOWEST_DBFS, f32::max);
    if loudest < SILENT_DBFS {
        return Onset { at_s: 0.0, already_sounding: false, silent: true };
    }
    let frames = |s: f32| (samples(s) / hop).max(1);
    let fine = samples(ONSET_FINE_S);
    // The head is read from the first window that lies wholly past a stretch of zeros.
    let zeros = level.iter().position(|l| *l > LOWEST_DBFS).unwrap_or(0);
    let head = if zeros == 0 { 0 } else { (zeros + frames(ONSET_WINDOW_S)).min(level.len() - 1) };
    let head = head..(head + frames(LEAD_S)).min(level.len());
    let lead = median(&level[head.clone()]).unwrap_or(LOWEST_DBFS);
    // After a silence, a short one too, the head may be a stream that has opened on its noise, or
    // the start of a sound that grows.
    let silence = zeros > 0 || head.clone().any(|i| level_of(i * hop, fine) < lead - START_DB);
    let noise = if lead < loudest - if silence { OPENED_DB } else { START_DB } { lead } else { LOWEST_DBFS };
    let over = (loudest - 40.0).max(noise + 10.0);
    let holds = |i: usize| level.get(i..i + frames(ONSET_HOLDS_S)).is_some_and(|next| next.iter().filter(|l| **l >= over).count() * 4 >= next.len() * 3);
    let first = (0..level.len()).find(|&i| level[i] >= over && holds(i)).or_else(|| level.iter().position(|l| *l >= over)).unwrap_or(0);
    let early = level[first..(first + frames(0.5)).min(level.len())].iter().copied().fold(LOWEST_DBFS, f32::max);
    let enough = over.max(early - START_DB);
    let at = (first..level.len()).find(|&i| level[i] >= enough).unwrap_or(first);

    let start = at * hop;
    let loud = |i: usize| level_of(start + i * hop, fine) >= enough;
    let window = frames(ONSET_WINDOW_S);
    let into = (0..window).find(|&i| loud(i)).unwrap_or(0);
    // At the head of the samples a quiet moment may be the start, or one of the quiet moments this
    // sound has in every period: then another follows, and sound after it.
    let mut then = (window..5 * window).map(loud);
    let ordinary = then.any(|l| !l) && then.any(|l| l);
    if at == 0 && (into == 0 || ordinary) {
        return Onset { at_s: 0.0, already_sounding: true, silent: false };
    }
    Onset { at_s: (start + into * hop) as f32 / sr, already_sounding: false, silent: false }
}

/// How many of `x` no input gives: not a number, or past +40 dBFS. They are read as silence.
pub fn unusable(x: &[f32]) -> usize {
    x.iter().filter(|v| plausible(**v).to_bits() != v.to_bits()).count()
}

/// Check the entire selected stretch, including samples before the detected onset.
/// Use the same silence substitution for invalid samples as the level readings.
pub fn reaches_clip_line(x: &[f32]) -> bool {
    let line = 10f32.powf(crate::analysis::CLIP_DBFS / 20.0);
    x.iter().any(|&v| plausible(v).abs() >= line)
}

/// Mean square of a stretch of sound, whole and per octave.
#[derive(Debug, Clone, PartialEq)]
struct Power {
    whole: f64,
    octaves: Vec<f64>,
}

impl Power {
    fn mean(of: &[Power]) -> Power {
        let n = of.len().max(1) as f64;
        let octaves = of.first().map_or(0, |p| p.octaves.len());
        Power {
            whole: of.iter().map(|p| p.whole).sum::<f64>() / n,
            octaves: (0..octaves).map(|o| of.iter().map(|p| p.octaves[o]).sum::<f64>() / n).collect(),
        }
    }
}

/// A sound's levels, step by step from `from_s`.
#[derive(Debug, Clone)]
pub struct OverTime {
    /// Seconds into the samples where the first step starts.
    pub from_s: f32,
    /// The octaves the sample rate can hold whole, by centre, Hz.
    pub octaves_hz: Vec<f32>,
    /// The octaves left out because they reach past the file's top frequency.
    pub left_out_hz: Vec<f32>,
    steps: Vec<Power>,
    /// How many of the steps end [`CUT_SPREAD_S`] or more before the samples do; at least 1.
    clear: usize,
    peaks: Vec<f32>,
    /// The quietest whole step before `from_s` (and [`NOISE_GAP_S`]), when there is one.
    noise: Option<Power>,
}

impl OverTime {
    pub fn steps(&self) -> usize {
        self.steps.len()
    }

    /// The level of each step, everything over 20 Hz, dBFS.
    pub fn level_steps_dbfs(&self) -> Vec<f32> {
        self.steps.iter().map(|p| power_db(p.whole)).collect()
    }

    /// The largest sample of each step, dBFS.
    pub fn peak_steps_dbfs(&self) -> Vec<f32> {
        self.peaks.iter().map(|p| power_db(f64::from(*p).powi(2))).collect()
    }

    /// The level of octave `o` of `octaves_hz` in each step, dBFS.
    pub fn octave_steps_dbfs(&self, o: usize) -> Vec<f32> {
        self.steps.iter().map(|p| power_db(p.octaves[o])).collect()
    }

    /// The level over every step together, dBFS.
    pub fn level_dbfs(&self) -> f32 {
        power_db(Power::mean(&self.steps).whole)
    }

    pub fn peak_dbfs(&self) -> f32 {
        self.peak_over(self.peaks.len())
    }

    /// The level of each octave over the steps together, dBFS, without one the end cuts into.
    pub fn octaves_dbfs(&self) -> Vec<f32> {
        Power::mean(&self.steps[..self.clear]).octaves.iter().map(|p| power_db(*p)).collect()
    }

    fn peak_over(&self, steps: usize) -> f32 {
        power_db(f64::from(self.peaks[..steps].iter().copied().fold(0.0, f32::max)).powi(2))
    }

    /// The level under which octave `o` is not heard, when the whole sound is at `level`, dBFS.
    fn floor(&self, o: usize, level: f32) -> f32 {
        let noise = self.noise.as_ref().map_or(LOWEST_DBFS, |n| power_db(n.octaves[o]) + OVER_NOISE_DB);
        (level - HEARD_DB).max(noise).max(LOWEST_DBFS)
    }
}

/// The gain of an octave centred on `centre` at `hz`: 1 inside it, 0 outside, and over each
/// crossover the cosine that adds in power to 1 with the neighbour's.
fn octave_gain(hz: f32, centre: f32) -> f32 {
    if hz <= 0.0 {
        return 0.0;
    }
    let from_edge = ((hz / centre).log2().abs() - 0.5) / CROSS_OCT;
    ((from_edge.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4).cos().max(0.0)
}

/// The gain of the whole sound at `hz`: everything from 20 Hz up, nothing under 10 Hz.
fn whole_gain(hz: f32) -> f32 {
    if hz <= 0.0 { 0.0 } else { ((WHOLE_FROM_HZ / hz).log2().clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2).cos().max(0.0) }
}

/// The levels of mono `x` in steps of [`STEP_S`] from `from_s`. Only whole steps are read, except
/// that a sound shorter than one step is one step. None when nothing lies after `from_s`.
pub fn read(x: &[f32], sample_rate: u32, from_s: f32) -> Option<OverTime> {
    let sr = sample_rate.max(1) as f32;
    let from = (from_s.max(0.0) * sr).round() as usize;
    if from >= x.len() {
        return None;
    }
    let step = ((STEP_S * sr).round() as usize).max(1);
    let (octaves_hz, left_out_hz): (Vec<f32>, Vec<f32>) = OCTAVES_HZ.iter().partition(|c| **c * std::f32::consts::SQRT_2 <= sr / 2.0);
    let count = ((x.len() - from) / step).max(1);
    let spans: Vec<(usize, usize)> = (0..count).map(|i| (from + i * step, (from + (i + 1) * step).min(x.len()))).collect();
    let quiet_to = from.saturating_sub((NOISE_GAP_S * sr) as usize);
    let before: Vec<(usize, usize)> = (0..quiet_to / step).map(|i| (quiet_to - (i + 1) * step, quiet_to - i * step)).collect();
    let mut steps = vec![Power { whole: 0.0, octaves: vec![0.0; octaves_hz.len()] }; count];
    let mut quiet = vec![steps[0].clone(); before.len()];

    let mut faded: Vec<f32> = x.iter().map(|v| plausible(*v)).collect();
    fade_cuts(&mut faded, sample_rate);
    let n = (faded.len() + step).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let (forward, back): (Arc<dyn Fft<f32>>, Arc<dyn Fft<f32>>) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let mut spectrum: Vec<Complex<f32>> = faded.iter().map(|&v| Complex::new(v, 0.0)).collect();
    spectrum.resize(n, Complex::default());
    forward.process(&mut spectrum);

    // Each way back carries two bands, one as the real part and one as the imaginary: both are
    // real signals, since a band's gain is the same at a frequency and its mirror.
    let bands: Vec<Option<f32>> = octaves_hz.iter().map(|c| Some(*c)).chain([None]).collect();
    let gain = |band: Option<f32>, hz: f32| band.map_or_else(|| whole_gain(hz), |c| octave_gain(hz, c));
    let scale = 1.0 / n as f32;
    for (pair, two) in bands.chunks(2).enumerate() {
        let mut out: Vec<Complex<f32>> = spectrum
            .iter()
            .enumerate()
            .map(|(k, v)| {
                let hz = k.min(n - k) as f32 * sr / n as f32;
                v * Complex::new(gain(two[0], hz), two.get(1).map_or(0.0, |b| gain(*b, hz))) * scale
            })
            .collect();
        back.process(&mut out);
        for (list, at) in [(&mut steps, &spans), (&mut quiet, &before)] {
            for (p, &(a, b)) in list.iter_mut().zip(at) {
                let len = (b - a) as f64;
                let mut set = |band: usize, v: f64| {
                    if band < octaves_hz.len() {
                        p.octaves[band] = v / len;
                    } else if band == octaves_hz.len() {
                        p.whole = v / len;
                    }
                };
                set(pair * 2, out[a..b].iter().map(|c| f64::from(c.re).powi(2)).sum());
                set(pair * 2 + 1, out[a..b].iter().map(|c| f64::from(c.im).powi(2)).sum());
            }
        }
    }
    let peaks = spans.iter().map(|&(a, b)| x[a..b].iter().fold(0.0f32, |m, v| m.max(plausible(*v).abs()))).collect();
    let noise = quiet.into_iter().min_by(|a, b| a.whole.total_cmp(&b.whole));
    let clear = ((x.len() - from).saturating_sub((CUT_SPREAD_S * sr) as usize) / step).max(1);
    Some(OverTime { from_s: from as f32 / sr, octaves_hz, left_out_hz, steps, clear, peaks, noise })
}

/// Fade the ends of `x` that are cut into a sound still playing.
fn fade_cuts(x: &mut [f32], sample_rate: u32) {
    let n = ((CUT_FADE_S * sample_rate as f32) as usize).min(x.len() / 2);
    for i in 0..n {
        let g = 0.5 - 0.5 * (std::f32::consts::PI * (i as f32 + 0.5) / n as f32).cos();
        let last = x.len() - 1 - i;
        x[i] *= g;
        x[last] *= g;
    }
}

/// What can be said of a difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Repeats were given, and the difference is outside their spread by the margin that many
    /// repeats need.
    OutsideWobble,
    /// Repeats were given, and the difference is inside their spread and that margin.
    NotToldApart,
    /// No repeats were given, so nothing says how much the patch moves by itself.
    WobbleUnknown,
}

/// One figure of after minus before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    /// After minus before, dB.
    pub db: f32,
    /// The largest minus the smallest of the same figure over the before and its repeats, dB.
    pub wobble_db: Option<f32>,
    /// How many repeats the wobble was read from.
    pub repeats: usize,
}

impl Change {
    /// A difference of `db`, with the wobble of the figure `first` read in the before and
    /// `repeats` read in its repeats.
    fn against(db: f32, first: f32, repeats: &[f32]) -> Change {
        let wobble_db = (!repeats.is_empty()).then(|| {
            let (lo, hi) = repeats.iter().fold((first, first), |(lo, hi), r| (lo.min(*r), hi.max(*r)));
            hi - lo
        });
        Change { db, wobble_db, repeats: repeats.len() }
    }

    pub fn verdict(&self) -> Verdict {
        match self.wobble_db {
            None => Verdict::WobbleUnknown,
            Some(w) if self.db.abs() <= w + SPREAD_MARGIN_DB / self.repeats.max(1) as f32 => Verdict::NotToldApart,
            Some(_) => Verdict::OutsideWobble,
        }
    }
}

/// The one of two sounds an octave is too quiet to compare in. Its level there is known only to lie
/// under a floor, and a difference is read from that floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unheard {
    Before,
    After,
}

impl Unheard {
    /// Whether a difference of `db` read from the floor says anything: the true one is that large
    /// or larger the same way. With the floor over the level heard in the other sound it could be
    /// smaller, or go the other way.
    fn bounds(self, db: f32) -> bool {
        match self {
            Unheard::Before => db > 0.0,
            Unheard::After => db < 0.0,
        }
    }
}

/// One octave of a comparison, over the time both sounds last.
#[derive(Debug, Clone, PartialEq)]
pub struct OctaveChange {
    pub hz: f32,
    pub before_dbfs: f32,
    pub after_dbfs: f32,
    /// After minus before as recorded; None when the octave is too quiet to compare: in both, or
    /// in one whose floor lies over what the other holds.
    pub as_recorded: Option<Change>,
    /// The same with the two sounds brought to one level first: the change of tone.
    pub level_matched: Option<Change>,
    /// The octave is too quiet to compare in this one, so each change given is at least that large.
    pub unheard: Option<Unheard>,
}

impl OctaveChange {
    /// The change against one of `shared_db` that the octaves made together; None when it cannot
    /// be told, or cannot be told from that.
    pub fn against_shared(&self, shared_db: f32) -> Option<Change> {
        let change = Change { db: self.as_recorded?.db - shared_db, ..self.level_matched? };
        self.unheard.is_none_or(|side| side.bounds(change.db)).then_some(change)
    }
}

/// An octave that rose or fell by over [`MOVE_DB`] more in one sound than in the other.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Move {
    pub hz: f32,
    /// The start of the step in which it began, seconds from the onset. A move that is over within
    /// two steps is given by the step it had arrived in.
    pub at_s: f32,
    /// The start of the step in which it came within [`MOVE_DB`] of its end; `at_s` for a sudden one.
    pub until_s: f32,
    /// How far it went, dB: over 0 a rise, under 0 a fall. When the other sound went part of the way
    /// too (`alone` is false), how much further than the other.
    pub db: f32,
    /// The other sound's octave stayed, within [`SAME_MOVE_DB`].
    pub alone: bool,
    /// It happened in the after; false for the before.
    pub in_after: bool,
    /// A repeat of the before parts from the before by the same move at about the same time, so the
    /// patch does this by itself. None without repeats, and for a move after the repeats' end.
    pub repeats_do_it: Option<bool>,
}

impl Move {
    /// Whether `other`, read in a repeat, is this move again: the same octave, the same way, within
    /// [`SAME_TIME_STEPS`] and at least [`SAME_SIZE`] as large.
    fn is_made_by(&self, other: &Move) -> bool {
        self.hz == other.hz
            && self.in_after == other.in_after
            && self.db * other.db > 0.0
            && (self.at_s - other.at_s).abs() <= SAME_TIME_STEPS * STEP_S
            && other.db.abs() >= SAME_SIZE * self.db.abs()
    }
}

/// Two sounds against each other, each from its own onset.
#[derive(Debug, Clone)]
pub struct Comparison {
    /// Steps both sounds last.
    pub steps: usize,
    /// The whole sound's level, after minus before.
    pub level: Change,
    pub peak_db: f32,
    pub octaves: Vec<OctaveChange>,
    /// After minus before as recorded, one row for each octave and one figure for each step. None
    /// where the octave is too quiet to compare; where it is so in one alone, at least that much.
    pub octave_steps_db: Vec<Vec<Option<f32>>>,
    /// The whole sound's level in each step, after minus before.
    pub level_steps_db: Vec<f32>,
    /// What most octaves moved by together, dB, when at least six in ten lie within
    /// [`TOGETHER_DB`]: a change of level rather than of tone.
    pub together_db: Option<f32>,
    pub moves: Vec<Move>,
    /// Steps the wobble was read over; under `steps` when a repeat is shorter.
    pub wobble_steps: Option<usize>,
}

/// `after` against `before`, step by step from where each was read ([`read`] from the [`onset`]),
/// with the wobble read from `repeats` of the before.
pub fn compare(before: &OverTime, after: &OverTime, repeats: &[OverTime]) -> Comparison {
    let steps = before.clear.min(after.clear);
    let octaves_hz: Vec<f32> = [before, after].into_iter().chain(repeats).map(|s| &s.octaves_hz).min_by_key(|o| o.len()).cloned().unwrap_or_default();
    let (b, a) = (Heard::of(before, steps), Heard::of(after, steps));
    // The wobble compares the before with its repeats over one length of time, each like the other.
    let wobble_steps = repeats.iter().map(|r| r.clear).fold(steps, usize::min);
    let base = Heard::of(before, wobble_steps);
    let again: Vec<Heard> = repeats.iter().map(|r| Heard::of(r, wobble_steps)).collect();

    let octaves: Vec<OctaveChange> = octaves_hz
        .iter()
        .enumerate()
        .map(|(o, &hz)| {
            let (heard, unheard) = heard_in(b.is_heard(o), a.is_heard(o));
            let change = |matched: bool| {
                let at = |h: &Heard| h.octave(o) - if matched { h.level } else { 0.0 };
                let rest: Vec<f32> = again.iter().map(at).collect();
                let change = Change::against(at(&a) - at(&b), at(&base), &rest);
                (heard && unheard.is_none_or(|side| side.bounds(change.db))).then_some(change)
            };
            OctaveChange { hz, before_dbfs: b.mean[o], after_dbfs: a.mean[o], as_recorded: change(false), level_matched: change(true), unheard }
        })
        .collect();
    let octave_steps_db = (0..octaves_hz.len())
        .map(|o| {
            (0..steps)
                .map(|i| {
                    let (vb, va) = (b.steps[o][i], a.steps[o][i]);
                    let (heard, unheard) = heard_in(vb > b.floors[o], va > a.floors[o]);
                    (heard && unheard.is_none_or(|side| side.bounds(va - vb))).then_some(va - vb)
                })
                .collect()
        })
        .collect();
    let mut moves = moves_apart(&octaves_hz, &b, &a);
    if !repeats.is_empty() {
        let by_itself: Vec<Move> = again.iter().flat_map(|r| moves_apart(&octaves_hz, &base, r)).collect();
        for m in &mut moves {
            m.repeats_do_it = (m.at_s < wobble_steps as f32 * STEP_S).then(|| by_itself.iter().any(|r| m.is_made_by(r)));
        }
    }
    Comparison {
        steps,
        level: Change::against(a.level - b.level, base.level, &again.iter().map(|r| r.level).collect::<Vec<_>>()),
        peak_db: after.peak_over(steps) - before.peak_over(steps),
        together_db: together(&octaves),
        octaves,
        octave_steps_db,
        level_steps_db: (0..steps).map(|i| power_db(after.steps[i].whole) - power_db(before.steps[i].whole)).collect(),
        moves,
        wobble_steps: (!repeats.is_empty()).then_some(wobble_steps),
    }
}

/// Whether an octave is heard at all, and the one sound it is not heard in, when it is only one.
fn heard_in(before: bool, after: bool) -> (bool, Option<Unheard>) {
    match (before, after) {
        (true, true) => (true, None),
        (true, false) => (true, Some(Unheard::After)),
        (false, true) => (true, Some(Unheard::Before)),
        (false, false) => (false, None),
    }
}

/// One sound over its first steps, in dB, with each octave held at the level it stops being heard.
struct Heard {
    level: f32,
    /// Each octave's level over the steps together, as it is.
    mean: Vec<f32>,
    floors: Vec<f32>,
    /// Each octave's level in each step, not under its floor.
    steps: Vec<Vec<f32>>,
}

impl Heard {
    fn of(sound: &OverTime, steps: usize) -> Heard {
        let mean = Power::mean(&sound.steps[..steps]);
        let level = power_db(mean.whole);
        let floors: Vec<f32> = (0..sound.octaves_hz.len()).map(|o| sound.floor(o, level)).collect();
        let steps = floors.iter().enumerate().map(|(o, f)| sound.steps[..steps].iter().map(|p| power_db(p.octaves[o]).max(*f)).collect()).collect();
        Heard { level, mean: mean.octaves.iter().map(|p| power_db(*p)).collect(), floors, steps }
    }

    fn is_heard(&self, o: usize) -> bool {
        self.mean[o] > self.floors[o] && !self.is_splash(o)
    }

    fn octave(&self, o: usize) -> f32 {
        if self.is_heard(o) { self.mean[o] } else { self.floors[o] }
    }

    /// Whether octave `o` stands over its floor only while an octave beside it starts or stops later
    /// in the sound, [`SPLASH_DB`] or more over it: what is heard there is that start.
    fn is_splash(&self, o: usize) -> bool {
        let beside = [o.checked_sub(1), Some(o + 1)].into_iter().flatten().filter_map(|n| self.steps.get(n));
        let beside: Vec<&Vec<f32>> = beside.collect();
        let mut heard = (0..self.steps[o].len()).filter(|&i| self.steps[o][i] > self.floors[o]).peekable();
        heard.peek().is_some()
            && heard.all(|i| {
                i > 0
                    && beside.iter().any(|n| {
                        let near = &n[i - 1..=(i + 1).min(n.len() - 1)];
                        let (low, high) = near.iter().fold((f32::INFINITY, LOWEST_DBFS), |(l, h), v| (l.min(*v), h.max(*v)));
                        high - low > SPLASH_DB && high > self.steps[o][i] + SPLASH_DB
                    })
            })
    }
}

/// The level most octaves changed by together: the largest group within [`TOGETHER_DB`], when it
/// holds at least four octaves and six in ten of those compared.
fn together(octaves: &[OctaveChange]) -> Option<f32> {
    let mut db: Vec<f32> = octaves.iter().filter(|o| o.unheard.is_none()).filter_map(|o| o.as_recorded).map(|c| c.db).collect();
    db.sort_by(f32::total_cmp);
    let compared = octaves.iter().filter(|o| o.as_recorded.is_some()).count();
    let group = (0..db.len()).map(|i| &db[i..i + db[i..].iter().take_while(|v| **v - db[i] <= TOGETHER_DB).count()]).max_by_key(|g| g.len())?;
    (group.len() >= 4 && group.len() * 10 >= compared * 6).then(|| {
        let mid = group.len() / 2;
        if group.len() % 2 == 1 { group[mid] } else { 0.5 * (group[mid - 1] + group[mid]) }
    })
}

/// The moves of each octave of each sound that the other sound's octave does not make as far.
fn moves_apart(octaves_hz: &[f32], before: &Heard, after: &Heard) -> Vec<Move> {
    let mut found = Vec::new();
    for (o, &hz) in octaves_hz.iter().enumerate() {
        for (one, other, in_after) in [(before, after, false), (after, before, true)] {
            for (from, to) in legs(&one.steps[o]) {
                found.extend(apart(one, other, o, from, to).map(|m| (Move { hz, in_after, ..m }, one.steps[o][from].max(one.steps[o][to]))));
            }
        }
    }
    let splash = |(m, loud): &(Move, f32)| {
        let there = |n: &Move| n.in_after == m.in_after && (n.at_s - m.at_s).abs() <= SAME_TIME_STEPS * STEP_S;
        let back = found.iter().any(|(n, _)| n.hz == m.hz && n.db * m.db < 0.0 && there(n));
        let beside = |n: &Move| (n.hz / m.hz).log2().abs().round() == 1.0;
        back && found.iter().any(|(n, l)| beside(n) && there(n) && *l > loud + SPLASH_DB)
    };
    let mut found: Vec<Move> = found.iter().filter(|m| !splash(m)).map(|(m, _)| *m).collect();
    found.sort_by(|a, b| a.at_s.total_cmp(&b.at_s).then(a.hz.total_cmp(&b.hz)));
    found
}

/// The rises and falls of `level` as (first, last) step: each goes on until the level has turned
/// back by more than [`MOVE_DB`], and is itself more than that.
fn legs(level: &[f32]) -> Vec<(usize, usize)> {
    // The lowest and the highest step until it has gone far enough either way to be a leg.
    let (mut low, mut high) = (0, 0);
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, l) in level.iter().enumerate() {
        if let Some((from, to)) = out.last_mut() {
            let way = (level[*to] - level[*from]).signum();
            let further = (l - level[*to]) * way;
            if further > 0.0 {
                *to = i;
            } else if -further > MOVE_DB {
                let turned = *to;
                out.push((turned, i));
            }
            continue;
        }
        low = if *l < level[low] { i } else { low };
        high = if *l > level[high] { i } else { high };
        if level[high] - level[low] > MOVE_DB {
            out.push((low.min(high), low.max(high)));
        }
    }
    out
}

/// What octave `o` of `one` did from step `from` to step `to` that it did not do in `other`; None
/// when that is not more than [`MOVE_DB`]. `hz` and `in_after` are left for the caller.
///
/// Where the other octave is too quiet to be heard, that it stayed is not known: a sound that fades
/// into the noise stops falling there. So the two are held against each other over the steps in
/// which the other is heard, and over the quiet rest `one` counts only for as far as it stands over
/// the level at which the other would have been heard doing the same.
fn apart(one: &Heard, other: &Heard, o: usize, from: usize, to: usize) -> Option<Move> {
    let (x, y, floor) = (&one.steps[o], &other.steps[o], other.floors[o]);
    let rises = x[to] > x[from];
    if x[from].max(x[to]) < one.level - MOVE_HEARD_DB {
        return None;
    }
    let heard = |i: &usize| y[*i] > floor;
    let went = |v: &[f32], a: usize, b: usize| if rises { v[b] - v[a] } else { v[a] - v[b] };
    let mut best: Option<(usize, usize, f32)> = None;
    if let (Some(a), Some(b)) = ((from..=to).find(heard), (from..=to).rfind(heard)) {
        // Only what the other does while this one is on its way counts, not before or long after.
        let left = (a..=b).rfind(|&i| went(x, a, i) <= MOVE_BEGUN_DB).unwrap_or(a);
        let there = (left..=b).find(|&i| went(x, i, b) <= MOVE_BEGUN_DB).unwrap_or(b);
        // A note's start may fall on either side of a step's edge, so the other may be a step early
        // or late.
        let near = |i: usize| y[i.saturating_sub(1)..=(i + 1).min(y.len() - 1)].iter().copied();
        let (low, high) = if rises { (left, there) } else { (there, left) };
        let same = near(high).fold(LOWEST_DBFS, f32::max) - near(low).fold(f32::INFINITY, f32::min);
        best = Some((a, b, went(x, a, b) - same.max(0.0)));
    }
    // A step beside one in which the other is heard belongs to those, for the same reason.
    let near_heard = |i: &usize| (i.saturating_sub(1)..=(i + 1).min(y.len() - 1)).any(|i| heard(&i));
    let quiet = if rises {
        let end = (from..=to).find(near_heard).unwrap_or(to + 1);
        (end > from).then(|| (from, end - 1))
    } else {
        let start = (from..=to).rfind(near_heard).map_or(from, |i| i + 1);
        (start <= to).then_some((start, to))
    };
    if let Some((a, b)) = quiet {
        let over = (x[a].max(x[b]) - one.level) - (floor - other.level);
        let alone = went(x, a, b).min(over);
        if best.is_none_or(|(_, _, most)| alone > most) {
            best = Some((a, b, alone));
        }
    }
    let (a, b, further) = best.filter(|(_, _, further)| *further > MOVE_DB)?;
    let all = went(x, a, b);
    let began = (a + 1..=b).find(|&i| went(x, a, i) >= MOVE_BEGUN_DB).unwrap_or(b);
    let until = (began..=b).find(|&i| went(x, i, b) <= MOVE_DB).unwrap_or(b);
    let sudden = until <= began + 1;
    let at = if sudden { until } else { began };
    let alone = all - further < SAME_MOVE_DB || !(a..=b).any(|i| heard(&i));
    if sudden && !alone {
        // Both start or stop there: how far each step reads hangs on where its edge falls.
        return None;
    }
    let db = if alone { all } else { further };
    Some(Move {
        hz: 0.0,
        at_s: at as f32 * STEP_S,
        until_s: until as f32 * STEP_S,
        db: if rises { db } else { -db },
        alone,
        in_after: false,
        repeats_do_it: None,
    })
}

/// The pitch of the one note held through `x` from `from_s`, as a fractional MIDI note. None when
/// it is not one held note, or cannot be told: a chord, a line of notes, a glide, noise.
///
/// The tracker finds the period of the whole, and a chord has one too, under all its notes
/// (C, E and G in just tune repeat at the C two octaves down). So the pitch counts only when the
/// sound holds it: its fundamental within 40 dB of its strongest harmonic.
pub fn held_note(x: &[f32], sample_rate: u32, from_s: f32) -> Option<f32> {
    let sr = sample_rate.max(1) as f32;
    let len_s = x.len() as f32 / sr;
    let tracker = PitchTracker::new(sample_rate, NOTE_BAND_HZ.0, NOTE_BAND_HZ.1);
    let every = ((len_s - from_s) / NOTE_FRAMES as f32).max(0.025);
    // From a tenth of a second in: a pluck's first moment is noise.
    let frames: Vec<_> = (0..NOTE_FRAMES)
        .map(|i| from_s + 0.1 + i as f32 * every)
        .take_while(|t| t + 0.05 < len_s)
        .flat_map(|t| tracker.track(x, t, t))
        .collect();
    let loudest = frames.iter().max_by(|a, b| a.level_dbfs.total_cmp(&b.level_dbfs))?;
    if loudest.level_dbfs < SILENT_DBFS {
        return None;
    }
    let sounding: Vec<_> = frames.iter().filter(|f| f.level_dbfs >= loudest.level_dbfs - 30.0).collect();
    let mut midi: Vec<f32> = sounding.iter().filter_map(|f| f.midi).collect();
    midi.sort_by(f32::total_cmp);
    if midi.len() < 8 || midi.len() * 10 < sounding.len() * 8 {
        return None;
    }
    let mid = midi[midi.len() / 2];
    if midi.iter().filter(|m| (**m - mid).abs() <= 0.6).count() * 10 < midi.len() * 9 {
        return None;
    }
    let centre = (loudest.t_s * sr) as usize;
    let half = (0.25 * sr) as usize;
    let span = &x[centre.saturating_sub(half)..(centre + half).min(x.len())];
    let harmonics: Vec<f32> = (1..=12u32).map(|h| midi_to_hz(mid) * h as f32).take_while(|hz| *hz < sr / 2.0).map(|hz| level_at(span, sr, hz)).collect();
    let strongest = harmonics.iter().copied().fold(LOWEST_DBFS, f32::max);
    (harmonics.first()? + 40.0 >= strongest).then_some(mid)
}

/// The level of `x` at `hz`, dB, through a Hann window.
fn level_at(x: &[f32], sr: f32, hz: f32) -> f32 {
    let n = x.len().max(1) as f64;
    let turn = std::f64::consts::TAU;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (turn * i as f64 / n).cos();
        let (s, c) = (turn * f64::from(hz) * i as f64 / f64::from(sr)).sin_cos();
        re += f64::from(plausible(*v)) * w * c;
        im += f64::from(plausible(*v)) * w * s;
    }
    power_db((re * re + im * im) * 8.0 / (n * n))
}

/// The nearest note to `midi` and the cents over or under it.
pub fn nearest_note(midi: f32) -> (i32, f32) {
    let near = midi.round();
    (near as i32, (midi - near) * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// `seconds` of harmonics of `hz` up to 14 kHz, each 3 dB an octave under the last and scaled
    /// by `gain` of its frequency, with a 20 ms attack.
    fn note(hz: f32, seconds: f32, gain: impl Fn(f32) -> f32) -> Vec<f32> {
        let mut x = vec![0.0f32; (seconds * SR as f32) as usize];
        for h in (1..).take_while(|h| *h as f32 * hz < 14_000.0) {
            let f = hz * h as f32;
            let a = 0.05 * gain(f) / (h as f32).sqrt();
            let turn = std::f64::consts::TAU * f64::from(f) / f64::from(SR);
            for (i, v) in x.iter_mut().enumerate() {
                *v += a * (turn * i as f64 + f64::from(h) * 1.7).sin() as f32;
            }
        }
        for (i, v) in x.iter_mut().enumerate() {
            *v *= (i as f32 / (0.02 * SR as f32)).min(1.0);
        }
        x
    }

    /// The same noise for a seed every time, between -`peak` and `peak`.
    fn noise(n: usize, peak: f32, mut seed: u32) -> Vec<f32> {
        (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * peak
            })
            .collect()
    }

    fn mix(a: &[f32], b: &[f32], at_s: f32) -> Vec<f32> {
        let from = (at_s * SR as f32) as usize;
        let mut out = a.to_vec();
        out.resize(a.len().max(from + b.len()), 0.0);
        for (v, w) in out[from..].iter_mut().zip(b) {
            *v += w;
        }
        out
    }

    fn after(silence_s: f32, x: &[f32]) -> Vec<f32> {
        mix(&vec![0.0; (silence_s * SR as f32) as usize], x, silence_s)
    }

    fn from_onset(x: &[f32]) -> OverTime {
        read(x, SR, onset(x, SR).at_s).unwrap()
    }

    fn against(before: &[f32], after: &[f32]) -> Comparison {
        compare(&from_onset(before), &from_onset(after), &[])
    }

    fn db_of(c: Option<Change>) -> f32 {
        c.expect("the octave is compared").db
    }

    #[test]
    fn a_shelf_of_3_db_above_3_khz_reads_in_the_top_two_octaves_alone() {
        let c = against(&note(110.0, 3.0, |_| 1.0), &note(110.0, 3.0, |hz| if hz > 3_000.0 { 10f32.powf(3.0 / 20.0) } else { 1.0 }));
        for o in c.octaves.iter().filter(|o| o.as_recorded.is_some()) {
            let db = db_of(o.as_recorded);
            if o.hz >= 4_000.0 {
                assert!((2.6..=3.05).contains(&db), "{} Hz: {db}", o.hz);
            } else {
                assert!(db.abs() < 0.2, "{} Hz: {db}", o.hz);
            }
        }
        assert_eq!(c.octaves.iter().filter(|o| o.as_recorded.is_some()).count(), 7, "every octave from 125 Hz up: {:?}", c.octaves);
        assert!(c.moves.is_empty(), "{:?}", c.moves);
    }

    #[test]
    fn the_same_sound_12_db_quieter_is_a_change_of_level_and_not_of_tone() {
        let x = note(110.0, 3.0, |_| 1.0);
        let quieter: Vec<f32> = x.iter().map(|v| v * 10f32.powf(-12.0 / 20.0)).collect();
        let c = against(&x, &quieter);
        assert!((c.level.db + 12.0).abs() < 0.05 && (c.peak_db + 12.0).abs() < 0.05, "{:?}", c.level);
        assert!((c.together_db.unwrap() + 12.0).abs() < 0.05, "{:?}", c.together_db);
        for o in c.octaves.iter().filter(|o| o.as_recorded.is_some()) {
            assert!((db_of(o.as_recorded) + 12.0).abs() < 0.05 && db_of(o.level_matched).abs() < 0.05, "{o:?}");
        }
        assert!(c.moves.is_empty(), "{:?}", c.moves);
    }

    #[test]
    fn a_low_note_that_comes_in_late_is_reported_when_it_comes_in() {
        let x = note(330.0, 4.0, |_| 1.0);
        let c = against(&x, &mix(&x, &note(55.0, 1.5, |hz| if hz < 200.0 { 2.0 } else { 0.0 }), 2.5));
        let low: Vec<&Move> = c.moves.iter().filter(|m| m.hz < 100.0).collect();
        assert_eq!(low.len(), 1, "one move in the 63 Hz octave: {:?}", c.moves);
        assert!(low[0].in_after && low[0].db > 20.0 && (low[0].at_s - 2.5).abs() <= STEP_S, "{:?}", low[0]);
        assert!(c.moves.iter().all(|m| m.hz < 300.0), "{:?}", c.moves);
        // Its octave in the steps says the same: nothing before, a rise from then on.
        assert!(c.octave_steps_db[1][..9].iter().all(Option::is_none), "{:?}", c.octave_steps_db[1]);
        assert!(c.octave_steps_db[1][11].unwrap() > 20.0);
        // The octave under it holds its start and nothing else, so it did not change.
        assert!(c.octaves[1].as_recorded.unwrap().db > 20.0 && c.octaves[0].as_recorded.is_none(), "{:?}", c.octaves);
    }

    #[test]
    fn a_silence_before_the_sound_makes_no_difference() {
        let x = note(110.0, 3.0, |_| 1.0);
        let late = after(0.4, &x);
        assert!((onset(&late, SR).at_s - onset(&x, SR).at_s - 0.4).abs() < 0.002, "{:?}", onset(&late, SR));
        let c = against(&x, &late);
        assert!(c.steps >= 11 && c.moves.is_empty(), "{} steps, {:?}", c.steps, c.moves);
        assert!(c.octave_steps_db.iter().flatten().flatten().all(|db| db.abs() < 0.2), "{:?}", c.octave_steps_db);
    }

    #[test]
    fn a_sound_cut_into_while_it_plays_is_said_to_be() {
        let x = note(110.0, 3.0, |_| 1.0);
        assert!(!onset(&x, SR).already_sounding);
        assert_eq!(onset(&x[SR as usize..], SR), Onset { at_s: 0.0, already_sounding: true, silent: false });
    }

    #[test]
    fn silence_is_read() {
        let still = vec![0.0f32; SR as usize];
        assert_eq!(onset(&still, SR), Onset { at_s: 0.0, already_sounding: false, silent: true });
        let s = from_onset(&still);
        assert_eq!((s.steps(), s.level_dbfs(), s.peak_dbfs()), (4, LOWEST_DBFS, LOWEST_DBFS));
        assert!(read(&[], SR, 0.0).is_none());
        let c = against(&note(110.0, 1.0, |_| 1.0), &still);
        assert!(c.level.db < -50.0 && c.octaves[2].unheard == Some(Unheard::After), "{c:?}");
    }

    /// Two notes 10 cents apart whose partials lie on the edge between two octaves.
    #[test]
    fn a_few_cents_of_drift_across_an_octave_s_edge_is_not_a_change_of_tone() {
        let c = against(&note(705.0, 2.0, |_| 1.0), &note(705.0 * 2f32.powf(10.0 / 1200.0), 2.0, |_| 1.0));
        for o in c.octaves.iter().filter(|o| o.as_recorded.is_some()) {
            assert!(db_of(o.as_recorded).abs() < 1.0, "{o:?}");
        }
    }

    /// The noise under a sound does not get quieter with it, and is not read as a brighter tone.
    #[test]
    fn an_octave_that_holds_only_the_input_s_noise_is_not_compared() {
        let x = note(110.0, 3.0, |hz| if hz < 1_000.0 { 1.0 } else { 0.0 });
        let hiss = noise(5 * SR as usize, 0.002, 7);
        let loud = mix(&hiss, &x, 0.6);
        let quiet = mix(&hiss, &x.iter().map(|v| v * 0.25).collect::<Vec<_>>(), 0.6);
        let c = against(&loud, &quiet);
        let top = c.octaves.last().unwrap();
        assert!(top.as_recorded.is_none(), "{top:?}");
        assert!((db_of(c.octaves[2].as_recorded) + 12.0).abs() < 0.3, "{:?}", c.octaves[2]);
    }

    fn db(gain: f32) -> f32 {
        10f32.powf(gain / 20.0)
    }

    /// `x` with its level at each moment changed by `gain` of the time, dB.
    fn shaped(x: &[f32], gain: impl Fn(f32) -> f32) -> Vec<f32> {
        x.iter().enumerate().map(|(i, v)| v * db(gain(i as f32 / SR as f32))).collect()
    }

    fn tone(hz: f32, seconds: f32, peak: f32) -> Vec<f32> {
        (0..(seconds * SR as f32) as usize).map(|i| peak * (std::f32::consts::TAU * (hz * (i as f32 / SR as f32)).fract()).sin()).collect()
    }

    #[test]
    fn a_change_of_the_lowest_key_s_fundamental_reads_in_the_lowest_octave_alone() {
        let c = against(&note(32.7, 3.0, |_| 1.0), &note(32.7, 3.0, |hz| if hz < 40.0 { 4.0 } else { 1.0 }));
        assert_eq!(c.octaves[0].hz, 31.5);
        assert!((db_of(c.octaves[0].as_recorded) - 12.04).abs() < 0.2, "{:?}", c.octaves[0]);
        assert!(c.octaves[1..].iter().all(|o| db_of(o.as_recorded).abs() < 0.2), "{:?}", c.octaves);
        assert!(c.level.db > 3.0, "{:?}", c.level);
    }

    #[test]
    fn a_low_note_starts_where_it_starts_however_long_it_is_held() {
        for hz in [32.7, 55.0] {
            for seconds in [4.0, 20.0] {
                for hiss in [0.0, db(-75.0)] {
                    let x = after(0.3, &note(hz, seconds, |_| 1.0));
                    let at = onset(&mix(&x, &noise(x.len(), hiss, 5), 0.0), SR);
                    assert!((at.at_s - 0.3).abs() < 0.02 && !at.already_sounding, "{hz} Hz for {seconds} s, hiss {hiss}: {at:?}");
                }
            }
        }
    }

    #[test]
    fn one_take_trimmed_to_several_leads_has_one_onset() {
        // A chord that dies away, so that its own tail is not the quietest thing in the file.
        let held = shaped(&mix(&note(130.8, 5.0, |_| 1.0), &note(196.0, 5.0, |_| 1.0), 0.0), |t| -3.0 * t);
        let take = mix(&noise(6 * SR as usize, db(-68.0), 9), &held, 0.98);
        let full = onset(&take, SR).at_s;
        assert!((full - 0.98).abs() < 0.02, "{full}");
        for cut_s in [0.3, 0.6, 0.8, 0.9, 0.96] {
            let at = onset(&take[(cut_s * SR as f32) as usize..], SR);
            assert!((at.at_s + cut_s - full).abs() < 0.003 && !at.already_sounding, "{cut_s} s cut: {at:?} against {full}");
        }
        // A sound that starts 25 dB under what it grows to is no noise, however short its lead.
        let grows = shaped(&note(110.0, 4.0, |_| 1.0), |t| if t < 1.0 { -25.0 } else { 0.0 });
        for (lead_s, hiss) in [(0.5, 0.0), (0.5, db(-80.0)), (0.05, db(-80.0)), (0.02, db(-80.0))] {
            let x = after(lead_s, &grows);
            let at = onset(&mix(&x, &noise(x.len(), hiss, 5), 0.0), SR);
            assert!((at.at_s - lead_s).abs() < 0.02 && !at.already_sounding, "{lead_s} s, hiss {hiss}: {at:?}");
        }
        // An input that opens on its noise after a few zeros starts with the note, not the noise.
        for zeros_s in [0.004, 0.2] {
            let room = after(zeros_s, &noise(4 * SR as usize, db(-52.0), 5));
            let at = onset(&mix(&room, &note(110.0, 2.0, |_| 1.0), 1.5), SR);
            assert!((at.at_s - 1.5).abs() < 0.02, "{zeros_s} s of zeros: {at:?}");
        }
    }

    #[test]
    fn a_floor_over_what_the_other_side_holds_says_nothing() {
        let x = mix(&note(220.0, 4.0, |hz| if hz < 2_000.0 { 1.0 } else { 0.0 }), &tone(8_000.0, 4.0, db(-60.0)), 0.0);
        // Hiss before the before alone: the tone is lost in it there, and not in the quieter sound.
        let mut loud = after(1.0, &x);
        for (v, h) in loud.iter_mut().zip(noise(9 * SR as usize / 10, db(-48.0), 7)) {
            *v += h;
        }
        let c = against(&loud, &after(1.0, &shaped(&x, |_| -20.0)));
        let top = c.octaves.last().unwrap();
        assert_eq!((top.unheard, top.as_recorded, top.level_matched), (Some(Unheard::Before), None, None), "{top:?}");
        assert!(c.octave_steps_db.last().unwrap().iter().all(Option::is_none), "{:?}", c.octave_steps_db.last());
        assert!((c.together_db.unwrap() + 20.0).abs() < 0.1 && top.against_shared(-20.0).is_none(), "{:?}", c.together_db);
        // The other way round the floor lies under what is heard, and the change is at least that.
        let up = against(&after(1.0, &shaped(&x, |_| -20.0)), &after(1.0, &mix(&x, &tone(4_000.0, 4.0, 0.1), 0.0)));
        let four = &up.octaves[7];
        assert!(four.unheard == Some(Unheard::Before) && db_of(four.as_recorded) > 30.0, "{four:?}");
    }

    #[test]
    fn a_move_is_the_patch_s_own_only_when_a_repeat_makes_the_same_one() {
        let x = note(330.0, 5.0, |_| 1.0);
        let low = |gain: &dyn Fn(f32) -> f32| mix(&x, &shaped(&tone(55.0, 5.0, 0.1), gain), 0.0);
        let jumps = |at_s: f32, up: f32| from_onset(&low(&move |t| if t > at_s { up - 30.0 } else { -30.0 }));
        let (before, sound, still) = (jumps(9.0, 0.0), jumps(2.5, 30.0), jumps(9.0, 0.0));
        let verdict = |repeats: &[OverTime]| {
            let c = compare(&before, &sound, repeats);
            c.moves.iter().find(|m| m.hz == 63.0).unwrap_or_else(|| panic!("{:?}", c.moves)).repeats_do_it
        };
        assert_eq!(verdict(&[]), None);
        assert_eq!(verdict(&[still.clone(), jumps(2.75, 28.0)]), Some(true), "the same move a step later");
        assert_eq!(verdict(&[still.clone(), jumps(4.0, 30.0)]), Some(false), "at another time");
        assert_eq!(verdict(&[still.clone(), jumps(2.5, 10.0)]), Some(false), "much smaller");
        let falls = from_onset(&low(&|t| if t > 2.5 { -60.0 } else { -30.0 }));
        assert_eq!(verdict(&[still, falls]), Some(false), "the other way");
        let short = from_onset(&low(&|_| -30.0)[..2 * SR as usize]);
        assert_eq!(verdict(&[short]), None, "a repeat that ends before it");
    }

    #[test]
    fn a_slow_fade_is_a_move_and_small_beating_on_it_does_not_hide_it() {
        let x = note(330.0, 12.0, |hz| if hz < 4_000.0 { 1.0 } else { 0.0 });
        let top = |gain: &dyn Fn(f32) -> f32| mix(&x, &shaped(&tone(8_000.0, 12.0, 0.05), gain), 0.0);
        let beat = |t: f32| 20.0 * (1.0 + 0.25 * (std::f32::consts::TAU * 0.9 * t).sin()).log10();
        for (name, before, sound) in [
            ("steady", top(&|_| 0.0), top(&|t| -1.8 * t)),
            ("beating", top(&beat), top(&|t| beat(t) - 1.8 * t)),
        ] {
            let c = against(&before, &sound);
            let m: Vec<&Move> = c.moves.iter().filter(|m| m.hz == 8_000.0).collect();
            assert_eq!(m.len(), 1, "{name}: {:?}", c.moves);
            assert!(m[0].in_after && m[0].db < -15.0 && m[0].at_s < 2.0 && m[0].until_s > 7.0, "{name}: {:?}", m[0]);
        }
    }

    #[test]
    fn a_slow_entry_has_a_start_and_an_end() {
        let x = note(330.0, 8.0, |_| 1.0);
        let swell = shaped(&tone(55.0, 7.0, 0.2), |t| 12.0 * (t.min(5.0) - 5.0));
        let c = against(&x, &mix(&x, &swell, 1.0));
        let m = c.moves.iter().find(|m| m.hz == 63.0).unwrap();
        assert!((1.0..=2.5).contains(&m.at_s) && (5.0..=6.0).contains(&m.until_s), "{m:?}");
    }

    #[test]
    fn a_move_both_sounds_make_is_left_out() {
        let x = note(330.0, 5.0, |_| 1.0);
        let late = |at_s: f32, peak: f32| mix(&x, &tone(55.0, 5.0 - at_s, peak), at_s);
        // The same low note in both, a step apart and 3 dB louder in one.
        let c = against(&late(2.5, 0.1), &late(2.6, 0.14));
        assert!(c.moves.iter().all(|m| m.hz != 63.0), "{:?}", c.moves);
        // One sound dying away into its noise sooner than the other is not a move of the louder.
        let dying = shaped(&x, |t| -12.0 * t);
        let hiss = mix(&noise(6 * SR as usize, db(-60.0), 3), &dying, 1.0);
        let c = against(&hiss, &after(1.0, &shaped(&dying, |_| -20.0)));
        assert!(c.moves.is_empty(), "{:?}", c.moves);
    }

    #[test]
    fn the_cut_at_the_end_of_the_samples_is_not_part_of_the_sound() {
        let x = note(55.0, 6.0, |hz| if hz < 60.0 { 1.0 } else { 0.0 });
        // 2.27 s and 6 s of one steady tone: the shorter is cut 0.02 s into its last step's edge.
        let c = against(&x, &x[..(2.27 * SR as f32) as usize]);
        assert_eq!(c.steps, 8);
        assert!(c.octaves.iter().all(|o| o.as_recorded.is_none_or(|c| c.db.abs() < 0.2)) && c.moves.is_empty(), "{c:?}");
    }

    #[test]
    fn samples_no_input_gives_are_counted() {
        assert_eq!(unusable(&[0.0, -0.0, 1.0, -100.0, f32::NAN, f32::INFINITY, 1e30]), 3);
    }

    #[test]
    fn a_difference_is_held_against_the_spread_of_the_repeats() {
        let at = |db: f32| from_onset(&note(110.0, 2.0, |hz| if hz > 3_000.0 { 10f32.powf(db / 20.0) } else { 1.0 }));
        let top = |c: &Comparison| c.octaves.last().unwrap().as_recorded.unwrap();
        let alone = compare(&at(0.0), &at(3.0), &[]);
        assert_eq!((top(&alone).wobble_db, top(&alone).verdict()), (None, Verdict::WobbleUnknown));
        let steady = compare(&at(0.0), &at(3.0), &[at(0.1), at(-0.1)]);
        assert!((top(&steady).wobble_db.unwrap() - 0.2).abs() < 0.05, "{:?}", top(&steady));
        assert_eq!(top(&steady).verdict(), Verdict::OutsideWobble);
        let loose = compare(&at(0.0), &at(3.0), &[at(2.5), at(-1.5)]);
        assert!((top(&loose).wobble_db.unwrap() - 4.0).abs() < 0.05, "{:?}", top(&loose));
        assert_eq!(top(&loose).verdict(), Verdict::NotToldApart);
        // One repeat close to the before is not proof that the patch holds still.
        assert_eq!(top(&compare(&at(0.0), &at(2.0), &[at(0.1)])).verdict(), Verdict::NotToldApart);
    }

    #[test]
    fn octaves_past_the_top_frequency_are_left_out() {
        let s = read(&vec![0.1; 16_000], 16_000, 0.0).unwrap();
        assert_eq!(s.left_out_hz, [8_000.0]);
        assert_eq!(s.octaves_hz.last(), Some(&4_000.0));
    }

    #[test]
    fn one_held_note_is_told_and_a_chord_is_not() {
        for (hz, midi) in [(41.203, 28.0), (110.0, 45.0), (443.8, 69.149)] {
            let read = held_note(&note(hz, 1.0, |_| 1.0), SR, 0.0).unwrap_or_else(|| panic!("{hz} Hz is one note"));
            assert!((read - midi).abs() < 0.05, "{hz} Hz: {read}");
        }
        let just = mix(&mix(&note(264.0, 1.0, |_| 1.0), &note(330.0, 1.0, |_| 1.0), 0.0), &note(396.0, 1.0, |_| 1.0), 0.0);
        assert_eq!(held_note(&just, SR, 0.0), None, "a just C, E and G repeat at a C no one played");
        let line = mix(&note(220.0, 0.8, |_| 1.0), &note(330.0, 0.8, |_| 1.0), 0.8);
        assert_eq!(held_note(&line, SR, 0.0), None, "two notes one after the other");
        assert_eq!(held_note(&vec![0.0; SR as usize], SR, 0.0), None);
        assert_eq!(held_note(&noise(SR as usize, 0.3, 3), SR, 0.0), None);
    }
}
