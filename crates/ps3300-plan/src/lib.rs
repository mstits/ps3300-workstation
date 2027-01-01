//! Plans a speech clip as controls for the three panels of a PS-3300 FS.
//!
//! This is a port of the Python package `scripts/measure/planned_speech`. It reads the same six
//! measurement tables. [`phrase_of`] is all a caller needs: a clip goes in, and the text of the
//! phrase file the app plays from a key comes out.

use std::fmt;

pub mod analysis;
pub mod dsp;
pub mod hiss;
pub mod json;
pub mod laws;
pub mod lsq;
pub mod midi;
pub mod noise;
pub mod npy;
pub mod phrase;
pub mod plan;
pub mod table;
pub mod targets;
pub mod voiced;

/// The only sample rate the laws were measured at, Hz.
pub const SAMPLE_RATE: usize = 48_000;

/// Where the planner is, for a progress line. `done` is 0 to 1 over the whole plan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    pub done: f32,
}

/// What the planner is doing, in the order it does it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Reading the clip's level, pitch and formants.
    Listening,
    /// Fitting LEFT and CENTER to the voice.
    Voice,
    /// Fitting RIGHT and CENTER to the consonants and the breath.
    Noise,
    /// Writing the phrase file.
    Writing,
}

/// Asked on the way through one fit, with how much of the fit is done, 0 to 1. An error ends it, which is
/// [`Error::Stopped`] from [`phrase_of`]'s own question.
pub type GoOn<'a> = dyn FnMut(f64) -> Result<(), Error> + 'a;

/// A recording: one channel, full scale at 1.
#[derive(Clone, Copy, Debug)]
pub struct Clip<'a> {
    pub samples: &'a [f64],
    pub sample_rate: usize,
}

/// The words the phrase file carries beside the sound. They go in as they are given.
#[derive(Clone, Copy, Debug)]
pub struct Words<'a> {
    /// What the phrase says, for the person choosing one.
    pub says: &'a str,
    /// What made it, and from what.
    pub made_by: &'a str,
}

/// How long a clip may be, s. The app takes no phrase over 30 s.
const SECONDS: std::ops::RangeInclusive<f64> = 0.1..=30.0;
/// The level the loudest 20 ms of a clip must reach, dBFS. The analysis has fixed floors, so a clip
/// is read differently the quieter it is. Six development clips turned down until their loudest 20 ms
/// stood here kept all but 4 of their frames' classes, and their harmonics stayed within 0.5 dB rms.
/// 10 dB further down it was 15 frames and 1.1 dB, and at -80 most of the voice was lost.
const QUIETEST_DB: f64 = -60.0;
/// The most of a clip's loud samples that may lie on tops cut flat ([`cut_flat`]). The 78
/// development clips have none. With their peaks cut by 3 dB, 44 percent of them are over this. With
/// 6 dB all are, and in the six measured the harmonics a fit aims at were then 2.5 to 4.0 dB rms from
/// the clip's own. Turned into quiet or 8-bit recordings, which have a few flat tops of their own,
/// the clips stay under 0.06.
const MOST_CUT_FLAT: f64 = 0.1;
/// Under this peak a clip has no tops to cut: silence, one step of dither and a hum of two steps stand
/// flat for their whole length. No 20 ms of such a clip reach [`QUIETEST_DB`], so it is refused as too
/// quiet, which is what a person can mend.
const FAINTEST_PEAK: f64 = 0.001;

/// Why a clip was not planned. Each reads as one sentence that says what a person can do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// `go_on` said to stop.
    Stopped,
    /// The clip has this many samples a second, and not [`SAMPLE_RATE`].
    WrongRate(usize),
    /// The clip is under a tenth of a second long.
    TooShort,
    /// The clip is over 30 s long.
    TooLong,
    /// A sample is nan or infinite.
    Damaged,
    /// The clip's loudest 20 ms stay under -60 dBFS.
    TooQuiet,
    /// The clip's peaks are cut off flat.
    Clipped,
    /// No frame has a voice in it, and a phrase is played on the key its voice holds.
    NoVoice,
    /// The plan came out with a value that is no number, which a phrase file cannot hold.
    NoResult,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Stopped => "Planning was stopped, and nothing was kept.",
            Error::WrongRate(rate) => {
                return write!(f, "This recording has {rate} samples a second: save it again with {SAMPLE_RATE}.");
            }
            Error::TooShort => "This recording is too short: choose a part with a whole syllable in it.",
            Error::TooLong => "This recording is too long: choose a part of up to 30 seconds.",
            Error::Damaged => "Some samples of this recording are not numbers: save it again from an audio editor, or choose another.",
            Error::TooQuiet => "This recording is too quiet: choose a louder part, or record it again closer to the microphone.",
            Error::Clipped => "This recording is distorted, with its peaks cut off: record it again at a lower level, or choose another part.",
            Error::NoVoice => "No voice was found in this recording: choose a part with a spoken or sung vowel in it.",
            Error::NoResult => "This recording could not be worked out: choose another part of it.",
        })
    }
}

impl std::error::Error for Error {}

impl From<phrase::Refusal> for Error {
    fn from(refusal: phrase::Refusal) -> Error {
        match refusal {
            phrase::Refusal::NoVoice => Error::NoVoice,
            phrase::Refusal::TooLong(_) => Error::TooLong,
        }
    }
}

/// Plan a clip as a phrase file (the JSON text `phrase.py` writes). `go_on` is asked between
/// steps: false ends it with [`Error::Stopped`].
///
/// It works on the thread it is called from, for seconds. On the way it asks before each of the four starts
/// of a voiced stretch and before each round of the solver on a noise.
pub fn phrase_of(clip: Clip, words: Words, go_on: &mut dyn FnMut(Progress) -> bool) -> Result<String, Error> {
    check(&clip)?;
    let laws = laws::Laws::measured();
    let planned = plan::plan_clip(laws, clip.samples, clip.sample_rate, go_on)?;
    if !go_on(Progress { stage: Stage::Writing, done: 1.0 }) {
        return Err(Error::Stopped);
    }
    let file = phrase::phrase(laws, &planned, words.says, words.made_by)?;
    phrase::text(&file).ok_or(Error::NoResult)
}

/// Refuse a clip that cannot be planned well, before any work goes into it.
fn check(clip: &Clip) -> Result<(), Error> {
    if clip.sample_rate != SAMPLE_RATE {
        return Err(Error::WrongRate(clip.sample_rate));
    }
    let seconds = clip.samples.len() as f64 / SAMPLE_RATE as f64;
    if seconds < *SECONDS.start() {
        return Err(Error::TooShort);
    }
    if seconds > *SECONDS.end() {
        return Err(Error::TooLong);
    }
    if clip.samples.iter().any(|sample| !sample.is_finite()) {
        return Err(Error::Damaged);
    }
    let loudest = analysis::level_db(clip.samples, clip.sample_rate).into_iter().fold(f64::NEG_INFINITY, f64::max);
    if loudest < QUIETEST_DB {
        return Err(Error::TooQuiet);
    }
    if is_clipped(clip) {
        return Err(Error::Clipped);
    }
    Ok(())
}

/// Whether a clip is distorted, with its peaks cut off flat. [`phrase_of`] asks it of the clip it is
/// given. Resampling moves the samples of a flat top apart and leaves the distortion, so a caller that
/// brings a recording to [`SAMPLE_RATE`] has to ask it of the recording first.
///
/// Silence is not distorted, and neither is a clip that is next to it: [`FAINTEST_PEAK`].
pub fn is_clipped(clip: &Clip) -> bool {
    cut_flat(clip) > MOST_CUT_FLAT
}

/// How much of a clip's loud part lies on tops cut flat: of its samples at half the peak or over, the
/// share that stand at exactly the clip's highest or lowest value for three samples on end, or for as
/// long at a higher rate. A quiet peak of whole steps stays level for that many more samples there.
fn cut_flat(clip: &Clip) -> f64 {
    let samples = clip.samples;
    let least = (3 * clip.sample_rate).div_ceil(SAMPLE_RATE).max(3);
    let highest = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let lowest = samples.iter().copied().fold(f64::INFINITY, f64::min);
    if highest.max(-lowest) < FAINTEST_PEAK {
        return 0.0;
    }
    let half = highest.max(-lowest) / 2.0;
    let loud = samples.iter().filter(|sample| sample.abs() >= half).count();
    let flat: usize = samples
        .chunk_by(|a, b| a == b)
        .filter(|run| run.len() >= least && (run[0] == highest || run[0] == lowest))
        .map(<[f64]>::len)
        .sum();
    flat as f64 / loud as f64
}
