//! Play this sound: a recorded tap, call or machine made into something to play from a key.
//!
//! [`fit`] hears up to 4 s of a recording and writes phrase files (`crate::phrase`) that play it on
//! the three panels. Nothing of the recording is in them or needed after. The ways differ in kind:
//!
//! - Struck: the strongest partials, one a panel at its own pitch, each falling at its own speed, so
//!   a glass stays a glass and not a chord.
//! - Breathed: noise on CENTER and RIGHT through resonators that follow the recording's bands, over a
//!   low hum on LEFT where the recording has one.
//! - Voiced: one pitched voice on LEFT and CENTER whose resonators and low-pass follow it.
//! - Still: the one steady spectrum Find a Sound fits, on LEFT, to compare with.
//!
//! Each file is scored by one measure on what the file itself holds: the measured levels of the
//! panels (`panels`) give the bands every 10 ms, and they are held against the recording's. That is a
//! prediction. How near the synth comes is for a take to say.

use std::f64::consts::PI;
use std::ops::RangeInclusive;

use serde::Serialize;

use crate::cc::{NOTE_MAX, NOTE_MIN};
use crate::codec::{OctaveFootage, SgWaveform, bipolar_to_cc, cc_to_bipolar};
use crate::hardware::HardwarePatch;
use crate::phrase::{
    CenterFrames, FRAME_S, Hold, KeyedSound, NoiseFrames, PHRASE_FORMAT, PHRASE_VERSION, PhraseFile, PhraseFrames, PhraseLaws, PhraseNoise,
    TUNE_ST, VoiceFrames,
};
use crate::semantic::{PartialPanelParams, SemanticPatch};

mod panels;
pub(crate) use panels::RIGHT_DB;
use panels::{BANDS, Bands, Bank, MOST_VOLUME, POINTS, Panels, Set, Spectrum, band_of, corner_hz, corner_step, db, point_at, power};

/// The longest sound taken, s.
pub const MOST_S: f64 = 4.0;
/// The shortest, s.
const LEAST_S: f64 = 0.05;
/// The middle of the keyboard. The key that plays a sound at the recording's own pitch is in the octave
/// round it wherever SCALE lets it be ([`tuned`]).
pub(crate) const HOME: u8 = 60;
/// Silent frames every table starts with, for the notes and the first settings to land.
const LEAD: usize = 2;
/// The loudest frame's level at the synth's return, dBFS rms, if every way can reach it.
const AIM_DB: f64 = -24.0;
/// How far under the recording's loudest band a level counts as silence, dB.
const FLOOR_DB: f64 = 40.0;
/// Frames a player can still tell a tap by: one that has lost 8 dB this long after its peak rings.
const RING_FRAMES: usize = 25;
/// LEFT's EM RELEASE, the slowest there is. Its key goes up with the player's. The volumes make the fall
/// that is left to play, so LEFT's own envelope is to stand still under them, and the run closes the note
/// after (`crate::phrase`). On four keys it lost 0.4 to 0.8 dB in 1 s and 1.0 to 2.4 dB in 3 s (measured
/// 2026-12-30).
pub(crate) const LEFT_RELEASE: f32 = 1.0;

const LEFT: usize = 0;
const CENTER: usize = 1;
const RIGHT: usize = 2;

/// How a file plays the sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Struck,
    Breathed,
    Voiced,
    Still,
}

impl Kind {
    pub const NEW: [Self; 3] = [Self::Struck, Self::Breathed, Self::Voiced];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Struck => "struck",
            Self::Breathed => "breathed",
            Self::Voiced => "voiced",
            Self::Still => "still",
        }
    }

    /// What a player hears, in words.
    pub fn says(self) -> &'static str {
        match self {
            Self::Struck => "Its strongest pitches, each dying away at its own speed",
            Self::Breathed => "Air and noise, shaped the way the recording is",
            Self::Voiced => "One singing voice that opens and closes as the recording does",
            Self::Still => "One steady tone colour",
        }
    }
}

/// A swing the recording keeps up while it sounds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Movement {
    /// "level" (dB), "brightness" (octaves) or "pitch" (semitones).
    pub of: &'static str,
    pub hz: f64,
    /// Peak to peak, in the unit of `of`.
    pub depth: f64,
}

/// What was heard in the recording.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Heard {
    /// Where the sound starts in what was given, s, and how long it lasts.
    pub from_s: f64,
    pub seconds: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    /// It dies away by itself, as a struck thing does. The others are held by the key.
    pub rings: bool,
    pub movement: Option<Movement>,
    /// Its middle pitch, if it has one.
    pub pitch_hz: Option<f64>,
}

/// How far a file is from the recording, dB, predicted: over all of it and in each part.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ErrorDb {
    pub all: f64,
    pub attack: f64,
    /// The tone colour while it sounds, averaged.
    pub body: f64,
    /// What changes about that average.
    pub movement: f64,
    pub release: f64,
}

/// One way to play the sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Way {
    pub kind: Kind,
    pub file: PhraseFile,
    pub error: ErrorDb,
}

/// The ways found, the nearest first, and the still one to hold them against.
#[derive(Debug, Clone, PartialEq)]
pub struct Fitted {
    pub heard: Heard,
    pub ways: Vec<Way>,
    pub still: Option<Way>,
    /// The kinds that need a panel left out, and why.
    pub passed_over: Vec<(Kind, String)>,
}

/// Fit a recording of one sound, mono at `rate`. The panels in `leave` stay shut.
pub fn fit(samples: &[f32], rate: f64, leave: [bool; 3]) -> Result<Fitted, String> {
    fit_as(samples, rate, leave, &Kind::NEW)
}

/// The same, one way alone, or why it cannot be played that way.
pub fn fit_one(samples: &[f32], rate: f64, leave: [bool; 3], kind: Kind) -> Result<Way, String> {
    let mut fitted = fit_as(samples, rate, leave, &[kind])?;
    let why = fitted.passed_over.iter().find(|p| p.0 == kind).map_or("no panel is left for it", |p| &p.1);
    fitted.ways.pop().ok_or_else(|| why.to_owned())
}

fn fit_as(samples: &[f32], rate: f64, leave: [bool; 3], kinds: &[Kind]) -> Result<Fitted, String> {
    if !(8_000.0..=192_000.0).contains(&rate) {
        return Err(format!("the recording runs at {rate} samples a second: 8000 to 192000 can be read"));
    }
    let seconds = samples.len() as f64 / rate;
    // A file cut at 4 s can hold a sample more.
    if seconds > MOST_S + 0.01 {
        return Err(format!("the recording is {seconds:.1} s long: choose {MOST_S} s of it or less"));
    }
    if samples.iter().any(|x| !x.is_finite()) {
        return Err("the recording holds values that are no numbers".into());
    }
    if leave == [true; 3] {
        return Err("every panel is left out, so nothing is left to play it".into());
    }
    let mut sound = Sound::hear(samples, rate)?;
    let mut fitted = sound.ways(leave, kinds);
    // The panels differ in how loud they go. Every way is fitted at one level, the highest all reach.
    let short = fitted.ways.iter().chain(&fitted.still).map(|w| sound.short_of_level(&w.file)).fold(0.0, f64::max);
    if short > 1.5 {
        let gain = power(-short.min(15.0));
        sound.bands.iter_mut().flatten().for_each(|p| *p *= gain);
        sound.partials.iter_mut().flat_map(|p| &mut p.power).for_each(|p| *p *= gain);
        fitted = sound.ways(leave, kinds);
    }
    fitted.ways.sort_by(|a, b| a.error.all.total_cmp(&b.error.all));
    Ok(fitted)
}

/// How far `file` is from part of a recording, rms dB over the bands, predicted: the recording's
/// frames `of` against the file's frames from `at` on, each side at the level of its own loudest one.
pub fn predicted_apart(recording: &[f32], rate: f64, of: std::ops::Range<usize>, file: &PhraseFile, at: usize) -> Result<f64, String> {
    let heard = Sound::hear(recording, rate)?.bands;
    let made = sounded(file);
    let (Some(want), Some(got)) = (heard.get(of.clone()), made.get(at..at + of.len())) else {
        return Err(format!("frames {of:?} from {at} are not in both: the recording has {}, the file {}", heard.len(), made.len()));
    };
    let level = |frames: &[Bands]| frames.iter().map(|b| b.iter().sum::<f64>()).fold(1e-30, f64::max);
    let (want_top, got_top) = (level(want), level(got));
    let floor = db(want.iter().flatten().copied().fold(0.0, f64::max) / want_top) - FLOOR_DB;
    let heard_at = |p: f64, top: f64| db(p / top).max(floor);
    let off = want.iter().flatten().zip(got.iter().flatten()).map(|(w, g)| (heard_at(*w, want_top) - heard_at(*g, got_top)).powi(2));
    Ok((off.sum::<f64>() / (of.len() * BANDS) as f64).sqrt())
}

/// How loud a file is on its home key, dBFS a frame, counting only `panels`. Predicted.
pub(crate) fn levels_db(file: &PhraseFile, panels: &[usize]) -> Vec<f64> {
    sounded_on(file, panels).iter().map(|b| db(b.iter().sum())).collect()
}

/// How far a take is from the recording it should sound like, by the measure the fits are scored
/// with: both heard the same way, each at its own loudest frame's level, from where each starts.
pub fn apart(recording: &[f32], take: &[f32], rate: f64) -> Result<(ErrorDb, Heard), String> {
    let (recording, take) = (Sound::hear(recording, rate)?, Sound::hear(take, rate)?);
    Ok((recording.error(&take.bands), take.heard))
}

/// Forward transform in place, radix 2: both lists are one power of two long, 2 or more.
fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let turns: Vec<(f64, f64)> = (0..len / 2).map(|k| (-2.0 * PI * k as f64 / len as f64).sin_cos()).collect();
        for start in (0..n).step_by(len) {
            for (k, &(s, c)) in turns.iter().enumerate() {
                let (a, b) = (start + k, start + k + len / 2);
                let (x, y) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                re[a] += x;
                im[a] += y;
            }
        }
        len *= 2;
    }
}

fn hann(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / n as f64).cos()).collect()
}

/// `samples` under `window` with its middle at `middle`, silence past the ends.
fn under<'a>(samples: &'a [f32], window: &'a [f64], middle: f64) -> impl Iterator<Item = f64> + 'a {
    let from = middle.round() as i64 - window.len() as i64 / 2;
    window.iter().enumerate().map(move |(i, w)| {
        let x = usize::try_from(from + i as i64).ok().and_then(|at| samples.get(at)).copied().unwrap_or(0.0);
        w * f64::from(x)
    })
}

/// Power at each step of a transform `size` long.
fn powers(samples: &[f32], window: &[f64], middle: f64, size: usize) -> Vec<f64> {
    let mut re: Vec<f64> = under(samples, window, middle).collect();
    re.resize(size, 0.0);
    let mut im = vec![0.0; size];
    fft(&mut re, &mut im);
    re.iter().zip(&im).map(|(a, b)| a * a + b * b).collect()
}

pub(crate) fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// The top of the curve through three points one apart, from the middle one.
fn summit(a: f64, b: f64, c: f64) -> f64 {
    let bend = a - 2.0 * b + c;
    if bend < 0.0 { (0.5 * (a - c) / bend).clamp(-0.5, 0.5) } else { 0.0 }
}

/// The pitch of one frame and how sure it is, 0 to 1, from the power at each step of its transform.
fn pitch_of(spectrum: &[f64], of_window: &[f64], rate: f64) -> Option<(f64, f64)> {
    let mut r = spectrum.to_vec();
    let mut im = vec![0.0; r.len()];
    fft(&mut r, &mut im);
    if r[0] <= 0.0 {
        return None;
    }
    let at = |lag: usize| (r[lag] / r[0]) / (of_window[lag] / of_window[0]);
    let (from, to) = ((rate / 1000.0) as usize, (rate / 60.0) as usize);
    let tops: Vec<(usize, f64)> =
        (from.max(2)..=to).map(|lag| (lag, at(lag))).filter(|&(lag, v)| v > 0.0 && v >= at(lag - 1) && v > at(lag + 1)).collect();
    let most = tops.iter().map(|t| t.1).fold(0.0, f64::max);
    let &(lag, sure) = tops.iter().find(|t| t.1 >= 0.87 * most)?;
    Some((rate / (lag as f64 + summit(at(lag - 1), sure, at(lag + 1))), sure.min(1.0)))
}

/// A steady pitch in the recording and its power every frame.
#[derive(Clone)]
struct Partial {
    hz: f64,
    power: Vec<f64>,
}

/// The recording as the fits see it: one entry a frame, from where it starts to where it ends.
#[derive(Clone)]
struct Sound {
    heard: Heard,
    /// Power in each band, scaled to the level aimed at.
    bands: Vec<Bands>,
    /// Against the loudest frame, dB.
    level_db: Vec<f64>,
    /// Every frame's pitch, Hz, carried over the frames that have none.
    pitch: Vec<f64>,
    partials: Vec<Partial>,
    loudest: usize,
    /// The first frame past the attack, and the first of the release.
    body: [usize; 2],
    /// The frames a held key goes round. None where it rings.
    round: Option<[usize; 2]>,
    /// Marks the files this recording made.
    mark: u64,
}

impl Sound {
    fn hear(samples: &[f32], rate: f64) -> Result<Self, String> {
        let hop = FRAME_S * rate;
        let short = hann((0.02 * rate) as usize);
        let whole = (samples.len() as f64 / hop).floor() as usize;
        let level = |i: usize| {
            let sum: f64 = under(samples, &short, (i as f64 + 0.5) * hop).map(|x| x * x).sum();
            sum / short.iter().map(|w| w * w).sum::<f64>()
        };
        let levels: Vec<f64> = (0..whole).map(level).collect();
        let peak = levels.iter().copied().fold(0.0, f64::max);
        if peak < 1e-9 {
            return Err("nothing sounds in the recording".into());
        }
        // The quietest 10 ms of a recording's first and last 50 ms is the room it was made in, unless
        // the sound runs up to that end, loud or still dying away. The sound is what stands 10 dB over
        // the room.
        let quietest = |end: &[f64]| end.iter().copied().fold(f64::INFINITY, f64::min);
        let over = |room: f64| if room < peak * power(-20.0) { room * power(10.0) } else { 0.0 };
        let (before, after) = (quietest(&levels[..whole.min(5)]), quietest(&levels[whole.saturating_sub(5)..]));
        let first = levels.iter().position(|p| *p > over(before).max(peak * power(-40.0))).unwrap_or(0);
        let room = if after <= before && still_falls(&levels) { 0.0 } else { before.min(after) };
        let last = levels.iter().rposition(|p| *p > over(room).max(peak * power(-45.0))).unwrap_or(first);
        let n = last - first + 1;
        if (n as f64) * FRAME_S < LEAST_S {
            return Err(format!("the sound lasts {} ms: it takes {} ms or more", n * 10, LEAST_S * 1000.0));
        }
        let level_db: Vec<f64> = levels[first..=last].iter().map(|p| db(p / peak)).collect();
        let loudest = level_db.iter().position(|v| *v == 0.0).unwrap_or(0);
        let middle = |i: usize| ((first + i) as f64 + 0.5) * hop;

        // The bands of 40 ms round each frame, evened over three frames, at that frame's own level.
        let window = hann((0.04 * rate) as usize);
        let size = (2 * window.len()).next_power_of_two();
        let spectra: Vec<Vec<f64>> = (0..n).map(|i| powers(samples, &window, middle(i), size)).collect();
        let of_bin: Vec<Option<usize>> = (0..size / 2)
            .map(|k| {
                let point = point_at((k as f64 * rate / size as f64).max(1.0)).round();
                (0.0..POINTS as f64).contains(&point).then(|| band_of(point as usize))
            })
            .collect();
        let shares: Vec<(Bands, f64)> = spectra
            .iter()
            .map(|s| {
                let mut bands = [0.0; BANDS];
                for (p, band) in s.iter().zip(&of_bin).skip(1) {
                    if let Some(b) = band {
                        bands[*b] += p;
                    }
                }
                (bands, s[1..size / 2].iter().sum::<f64>())
            })
            .collect();
        let gain = power(AIM_DB);
        let bands: Vec<Bands> = (0..n)
            .map(|i| {
                let near = &shares[i.saturating_sub(1)..(i + 2).min(n)];
                let whole: f64 = near.iter().map(|s| s.1).sum::<f64>().max(1e-30);
                std::array::from_fn(|b| near.iter().map(|s| s.0[b]).sum::<f64>() / whole * power(level_db[i]) * gain)
            })
            .collect();

        let mut of_window = powers(&vec![1.0; window.len()], &window, window.len() as f64 / 2.0, size);
        fft(&mut of_window, &mut vec![0.0; size]);
        let found: Vec<Option<f64>> = (0..n)
            .map(|i| pitch_of(&spectra[i], &of_window, rate).filter(|p| p.1 > 0.6 && level_db[i] > -30.0).map(|p| p.0))
            .collect();

        let rings = dies_away(&level_db[loudest..]);
        let steady = median(level_db.iter().copied().filter(|v| *v > -20.0).collect());
        let (up_to, down_to) = if rings { (0.0, -20.0) } else { (steady - 3.0, steady - 6.0) };
        let start = level_db.iter().position(|v| *v >= up_to).unwrap_or(0);
        let end = level_db.iter().rposition(|v| *v >= down_to).unwrap_or(n - 1).max(start) + 1;
        let body = [start.min(n - 2), end.clamp(start.min(n - 2) + 1, n)];

        let partials = strongest(samples, rate, middle(loudest) + 0.035 * rate);
        let voiced = found.iter().flatten().count() * 4 >= n;
        let pitch = if voiced { carried(&found) } else { vec![partials.first().copied().unwrap_or(200.0).min(1000.0); n] };
        let pitch_hz = voiced.then(|| median(found.iter().flatten().copied().collect()));
        let scale = gain / peak;
        let partials = partials.into_iter().map(|hz| Partial { hz, power: track(samples, rate, hz, n, &middle, scale, rings.then_some(loudest)) }).collect();

        let mut sound = Self {
            heard: Heard {
                from_s: first as f64 * FRAME_S,
                seconds: n as f64 * FRAME_S,
                attack_ms: (start + 1) as f64 * 10.0,
                release_ms: (n - body[1]) as f64 * 10.0,
                rings,
                movement: None,
                pitch_hz,
            },
            bands,
            level_db,
            pitch,
            partials,
            loudest,
            body,
            round: None,
            mark: samples.iter().fold(0xcbf2_9ce4_8422_2325, |h, x| (h ^ u64::from(x.to_bits())).wrapping_mul(0x100_0000_01b3)),
        };
        if !rings {
            sound.heard.movement = sound.movement(voiced);
            sound.round = Some(sound.round());
        }
        Ok(sound)
    }

    fn frames(&self) -> usize {
        self.bands.len()
    }

    /// A regular swing of the level, the brightness or the pitch in the body.
    fn movement(&self, pitched: bool) -> Option<Movement> {
        let [from, to] = self.body;
        let brightness = |b: &Bands| {
            let total: f64 = b.iter().sum();
            b.iter().enumerate().map(|(i, p)| i as f64 / 3.0 * p).sum::<f64>() / total.max(1e-30)
        };
        let mut rows = vec![
            ("level", 2.0, self.level_db[from..to].to_vec()),
            ("brightness", 0.15, self.bands[from..to].iter().map(brightness).collect()),
        ];
        if pitched {
            rows.push(("pitch", 0.3, self.pitch[from..to].iter().map(|hz| 12.0 * hz.log2()).collect()));
        }
        let swing = |(of, least, row): (&'static str, f64, Vec<f64>)| {
            let row = levelled(&row);
            let spread: f64 = row.iter().map(|x| x * x).sum();
            let depth = 2.0 * (2.0 * spread / row.len() as f64).sqrt();
            let like = |lag: usize| {
                let (a, b) = (&row[lag..], &row[..row.len() - lag]);
                let across: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
                let (aa, bb): (f64, f64) = (a.iter().map(|x| x * x).sum(), b.iter().map(|x| x * x).sum());
                across / (aa * bb).sqrt().max(1e-12)
            };
            // 1 to 16 Hz, heard twice or more.
            let most = (row.len() / 2).min(100);
            let tops: Vec<(usize, f64)> =
                (6..most).map(|lag| (lag, like(lag))).filter(|&(lag, v)| v >= like(lag - 1) && v > like(lag + 1)).collect();
            let best = tops.iter().map(|t| t.1).fold(0.0, f64::max);
            let &(lag, sure) = tops.iter().find(|t| t.1 >= 0.85 * best)?;
            let lag = lag as f64 + summit(like(lag - 1), sure, like(lag + 1));
            (sure > 0.5 && depth > least).then_some((sure, Movement { of, hz: 1.0 / (lag * FRAME_S), depth }))
        };
        rows.into_iter().filter_map(swing).max_by(|a, b| a.0.total_cmp(&b.0)).map(|m| m.1)
    }

    /// The part of the body a held key goes round: whole swings of its movement, or else the part
    /// that changes least. Late rather than early, so little is left to play at the lift.
    fn round(&self) -> [usize; 2] {
        let [from, to] = self.body;
        let n = self.frames();
        let lengths: Vec<usize> = match self.heard.movement {
            Some(m) => (1..=8).map(|cycles| (f64::from(cycles) / (m.hz * FRAME_S)).round() as usize).collect(),
            None => vec![40, 30, 20, 15, 10, 5, 2],
        };
        let apart = |a: usize, b: usize| {
            let off = |k: usize| (self.floored(a, k) - self.floored(b, k)).powi(2);
            ((0..BANDS).map(off).sum::<f64>() / BANDS as f64).sqrt() + (12.0 * (self.pitch[a] / self.pitch[b]).log2()).abs()
        };
        let mut best = (f64::INFINITY, [from.min(n - 3), (from + 2).min(n - 1)]);
        for length in lengths {
            for start in (from..).take_while(|s| s + length <= to.min(n - 1)) {
                let end = start + length;
                // How far it jumps going round, how much it wanders where nothing swings, how short it
                // is, and how long the sound still runs after it.
                let wander = if self.heard.movement.is_some() { 0.0 } else { apart(start, start + length / 2) };
                let cost = apart(start, end) + wander + 20.0 / length as f64 + 4.0 * (n - end) as f64 * FRAME_S;
                if cost < best.0 {
                    best = (cost, [start, end]);
                }
            }
        }
        best.1
    }

    /// The level under which a band counts as silent, dB.
    fn floor_db(&self) -> f64 {
        db(self.bands.iter().flatten().copied().fold(0.0, f64::max)) - FLOOR_DB
    }

    fn floored(&self, i: usize, band: usize) -> f64 {
        db(self.bands[i][band]).max(self.floor_db())
    }

    /// The sound with the chance ups and downs of its noise evened out over 50 ms, away from its edges.
    /// The panels' noise has ups and downs of its own, and one on top of the other would be twice as
    /// rough as the recording.
    fn evened(&self) -> Self {
        const EDGE_DB: f64 = 10.0;
        let n = self.frames();
        let bands = (0..n)
            .map(|i| {
                let near = i.saturating_sub(2)..(i + 3).min(n);
                let levels = &self.level_db[near.clone()];
                let (low, high) = levels.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
                if high - low > EDGE_DB {
                    return self.bands[i];
                }
                std::array::from_fn(|b| self.bands[near.clone()].iter().map(|x| x[b]).sum::<f64>() / near.len() as f64)
            })
            .collect();
        Self { bands, ..self.clone() }
    }

    /// How many dB a file's loudest frame falls short of the recording's.
    fn short_of_level(&self, file: &PhraseFile) -> f64 {
        self.loudest_db() - sounded(file).iter().map(|b| db(b.iter().sum())).fold(f64::NEG_INFINITY, f64::max)
    }

    fn loudest_db(&self) -> f64 {
        self.bands.iter().map(|b| db(b.iter().sum())).fold(f64::NEG_INFINITY, f64::max)
    }

    fn ways(&self, leave: [bool; 3], kinds: &[Kind]) -> Fitted {
        let mut fitted = Fitted { heard: self.heard.clone(), ways: Vec::new(), still: None, passed_over: Vec::new() };
        let laws = crate::phrase::measured().1;
        for &kind in kinds {
            let plan = match kind {
                Kind::Struck => self.struck(leave, &laws),
                Kind::Breathed => self.breathed(leave, &laws),
                _ => self.voiced(leave, &laws),
            };
            match plan {
                Ok(plan) => fitted.ways.push(self.way(kind, plan)),
                Err(why) => fitted.passed_over.push((kind, why)),
            }
        }
        match self.still(leave, &laws) {
            Ok(plan) => fitted.still = Some(self.way(Kind::Still, plan)),
            Err(why) => fitted.passed_over.push((Kind::Still, why)),
        }
        fitted
    }

    /// A plan as a file as loud as the recording. A fit band by band can come out nearest while it is
    /// quieter, and then it could not be told from the others by ear at one level.
    fn way(&self, kind: Kind, plan: Plan) -> Way {
        let trim = self.short_of_level(&plan.file(kind, self, 0.0));
        let file = plan.file(kind, self, trim.clamp(-20.0, 20.0));
        let error = self.error(&sounded(&file)[LEAD..]);
        Way { kind, file, error }
    }

    fn error(&self, sounds: &[Bands]) -> ErrorDb {
        let floor = self.floor_db();
        let n = self.frames();
        let off: Vec<Bands> = (0..n)
            .map(|i| std::array::from_fn(|b| db(sounds.get(i).map_or(0.0, |s| s[b])).max(floor) - self.floored(i, b)))
            .collect();
        // What is far under the peak counts for less, and never for nothing.
        let weight = |i: usize| ((self.level_db[i] + 40.0) / 30.0).clamp(0.1, 1.0);
        let over = |from: usize, to: usize| {
            let all: f64 = (from..to).map(weight).sum();
            let sum: f64 = (from..to).map(|i| weight(i) * off[i].iter().map(|x| x * x).sum::<f64>() / BANDS as f64).sum();
            if all > 0.0 { (sum / all).sqrt() } else { 0.0 }
        };
        let [start, end] = self.body;
        let mean: Bands = std::array::from_fn(|b| off[start..end].iter().map(|o| o[b]).sum::<f64>() / (end - start) as f64);
        let about: f64 = off[start..end].iter().flat_map(|o| (0..BANDS).map(|b| (o[b] - mean[b]).powi(2))).sum();
        ErrorDb {
            all: over(0, n),
            attack: over(0, start + 1),
            body: (mean.iter().map(|x| x * x).sum::<f64>() / BANDS as f64).sqrt(),
            movement: (about / ((end - start) * BANDS) as f64).sqrt(),
            release: over(end.min(n - 1), n),
        }
    }

    /// The strongest partials, up to one a panel, the set of three out of six that comes nearest.
    fn struck(&self, leave: [bool; 3], laws: &PhraseLaws) -> Result<Plan, String> {
        let free: Vec<usize> = (0..3).filter(|p| !leave[*p]).collect();
        let panels = Panels::get();
        let sounds: Vec<Vec<Bands>> = self
            .partials
            .iter()
            .map(|p| {
                let one = unit(&panels.tone(p.hz, LEFT), None, Some(corner_step(1.3 * p.hz)));
                let whole: f64 = one.iter().sum();
                p.power.iter().map(|w| one.map(|b| b / whole * w)).collect()
            })
            .collect();
        let mut best: Option<(f64, Vec<usize>)> = None;
        for set in 1u32..1 << self.partials.len() {
            if set.count_ones() as usize != free.len().min(self.partials.len()) {
                continue;
            }
            let chosen: Vec<usize> = (0..self.partials.len()).filter(|k| set >> k & 1 == 1).collect();
            let sum: Vec<Bands> =
                (0..self.frames()).map(|i| std::array::from_fn(|b| chosen.iter().map(|&k| sounds[k][i][b]).sum())).collect();
            let error = self.error(&sum).all;
            if best.as_ref().is_none_or(|b| error < b.0) {
                best = Some((error, chosen));
            }
        }
        let mut chosen: Vec<&Partial> = best.map(|b| b.1).unwrap_or_default().into_iter().map(|k| &self.partials[k]).collect();
        chosen.sort_by(|a, b| a.hz.total_cmp(&b.hz));
        if chosen.is_empty() {
            return Err("no steady pitch stands out in it".into());
        }
        let mut plan = Plan { keyed: KeyedSound { partials: true, ..Default::default() }, ..Plan::new() };
        for p in &mut plan.patch {
            (p.sg_waveform, p.reso_intensity) = (Some(SgWaveform::Triangle), Some(0.0));
        }
        for (&p, partial) in free.iter().zip(chosen) {
            let Some(at) = tuned(partial.hz, partial.hz, if p == LEFT { HOME } else { 70 }) else { continue };
            let tone = panels.tone(partial.hz, p);
            let corner = 1.3 * partial.hz;
            let level = db(unit(&tone, None, Some(corner_step(corner))).iter().sum());
            let steps = partial
                .power
                .iter()
                .map(|w| Step { bands: [64; 3], corner_hz: corner, bend: at.bend(partial.hz), gain_db: db(*w) - level })
                .collect();
            plan.patch[p].scale = Some(at.scale);
            match p {
                LEFT => (plan.key, plan.left) = (at.key, Some(steps)),
                CENTER => {
                    plan.keyed.center_interval = (i16::from(at.key) - i16::from(plan.key)) as i8;
                    plan.center = Some((steps, false));
                }
                _ => {
                    // RIGHT's table has no pitch or corner, so its patch has them.
                    let bend = at.bend(partial.hz) as f32;
                    let coarse = cc_to_bipolar(bipolar_to_cc(bend.clamp(-7.0, 7.0), 7.0), 7.0);
                    plan.patch[p].coarse_semitones = Some(coarse);
                    plan.patch[p].fine_cents = Some(((bend - coarse) * 100.0).clamp(-99.0, 99.0));
                    plan.patch[p].cutoff = Some(laws.low_pass_knob_for(CENTER, corner, at.key) as f32);
                    plan.patch[p].sg_mod_on = Some(false);
                    plan.noises = vec![PhraseNoise { waveform: SgWaveform::Triangle, scale: at.scale, depth: 0, keys: vec![at.key] }];
                    plan.right = Some((steps, false));
                }
            }
        }
        Ok(plan)
    }

    /// Noise on CENTER and RIGHT, over a hum on LEFT where a low steady pitch is there.
    fn breathed(&self, leave: [bool; 3], laws: &PhraseLaws) -> Result<Plan, String> {
        if leave[CENTER] && leave[RIGHT] {
            return Err("it is played on CENTER and RIGHT, and both are left out".into());
        }
        let panels = Panels::get();
        let hum = (!leave[LEFT]).then(|| self.partials.iter().map(|p| p.hz).filter(|hz| *hz < 224.0).fold(f64::INFINITY, f64::min));
        let hum = hum.filter(|hz| hz.is_finite()).and_then(|hz| Some((hz, tuned(hz, hz, HOME)?)));
        let key = hum.as_ref().map_or(HOME, |h| h.1.key);
        let hum_source = hum.as_ref().map(|h| vec![panels.voice(h.0)]);
        let air = vec![panels.center_noise(key)];
        let mut parts = Vec::new();
        if let Some((hz, _)) = hum {
            parts.push(Part { source: hum_source.as_ref().unwrap_or(&air), bank: None, corner: Some([corner_step(hz), corner_step(4.0 * hz)]) });
        }
        if !leave[CENTER] {
            parts.push(Part { source: &air, bank: Some(Bank::Center), corner: None });
        }
        let noise: Vec<Vec<Spectrum>> = panels.noises.iter().map(|n| vec![n.1]).collect();
        let goal = if self.heard.pitch_hz.is_none() { self.evened() } else { self.clone() };
        let mut which = (0, false);
        if !leave[RIGHT] {
            // RIGHT keeps one source from end to end. Try each on frames spread over the sound.
            let (_, chosen) = (0..noise.len())
                .flat_map(|k| [(k, true), (k, false)])
                .map(|(k, shaped)| {
                    let mut with = parts.clone();
                    with.push(Part { source: &noise[k], bank: shaped.then_some(Bank::Right), corner: None });
                    let at = [1, 3].map(|j| self.body[0] + (self.body[1] - self.body[0] - 1) * j / 4);
                    (at.into_iter().chain([self.loudest]).map(|i| goal.start(&with, i, 2).1).sum::<f64>(), (k, shaped))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap_or((0.0, (0, false)));
            which = chosen;
            parts.push(Part { source: &noise[which.0], bank: which.1.then_some(Bank::Right), corner: None });
        }
        let mut found = goal.follow(&parts).into_iter();
        let mut plan = Plan { key, ..Plan::new() };
        let mut steps = |bend: f64| found.next().map(|row| row.iter().map(|k| k.step(bend)).collect::<Vec<Step>>());
        if let Some((hz, at)) = hum {
            plan.patch[LEFT].scale = Some(at.scale);
            plan.patch[LEFT].reso_intensity = Some(0.0);
            plan.left = steps(at.bend(hz));
        }
        if !leave[CENTER] {
            plan.center = steps(0.0).map(|s| (s, true));
        }
        if !leave[RIGHT] {
            plan.noises = vec![panels.noises[which.0].0.clone()];
            plan.right = steps(0.0).map(|s| (s, which.1));
        }
        let _ = laws;
        Ok(plan)
    }

    /// One pitched voice on LEFT and CENTER.
    fn voiced(&self, leave: [bool; 3], laws: &PhraseLaws) -> Result<Plan, String> {
        if leave[LEFT] && leave[CENTER] {
            return Err("it is played on LEFT and CENTER, and both are left out".into());
        }
        let loud = || self.pitch.iter().zip(&self.level_db).filter(|(_, v)| **v > -25.0).map(|(hz, _)| *hz);
        let (low, high) = (loud().fold(f64::INFINITY, f64::min), loud().fold(0.0, f64::max));
        let middle = median(loud().collect());
        let at = tuned(low, high, HOME).or_else(|| tuned(middle, middle, HOME)).ok_or("its pitch is off the keyboard")?;
        let panels = Panels::get();
        let sounding: Vec<f64> = self.pitch.iter().map(|hz| at.sounds(at.bend(*hz))).collect();
        let source: Vec<Spectrum> = sounding.iter().map(|hz| panels.voice(*hz)).collect();
        let reach = |p: usize| laws.low_pass_knob.map(|knob| corner_step(laws.corner_hz(p, knob, at.key)));
        let parts: Vec<Part> = [(LEFT, Bank::Left), (CENTER, Bank::Center)]
            .into_iter()
            .filter(|(p, _)| !leave[*p])
            .map(|(p, bank)| Part { source: &source, bank: Some(bank), corner: Some(reach(p)) })
            .collect();
        let mut found = self.follow(&parts).into_iter();
        let mut plan = Plan { key: at.key, ..Plan::new() };
        let mut steps = || found.next().map(|row| row.iter().zip(&self.pitch).map(|(k, hz)| k.step(at.bend(*hz))).collect::<Vec<Step>>());
        for p in [LEFT, CENTER] {
            plan.patch[p].scale = Some(at.scale);
        }
        if !leave[LEFT] {
            plan.left = steps();
        }
        if !leave[CENTER] {
            plan.center = steps().map(|s| (s, false));
        }
        Ok(plan)
    }

    /// The steady tone colour Find a Sound fits: its resonators, cutoff and envelope on LEFT alone.
    fn still(&self, leave: [bool; 3], laws: &PhraseLaws) -> Result<Plan, String> {
        if leave[LEFT] {
            return Err("it is played on LEFT, which is left out".into());
        }
        let [from, to] = self.body;
        let middle: Bands = std::array::from_fn(|b| median(self.bands[from..to].iter().map(|x| db(x[b])).collect()));
        let envelope = crate::voice_match::envelope_hz().map(|hz| {
            let at = ((point_at(hz) - 23.5) / 4.0).clamp(0.0, (BANDS - 3) as f64);
            let (i, over) = (at.floor() as usize + 2, at.fract());
            (middle[i] * (1.0 - over) + middle[(i + 1).min(BANDS - 1)] * over) as f32
        });
        let ([a, b, c, cutoff], _) = crate::voice_match::reference::fit(envelope);
        let hz = median(self.pitch[from..to].to_vec());
        // Find a Sound does not tune it. The footage is the one nearest, and the key plays itself.
        let scale = tuned_on(HOME..=HOME, hz, hz, HOME).map_or(OctaveFootage::Ft8, |t| t.scale);
        let sounds = Tuned { scale, key: HOME }.sounds(0.0);
        // The corner it found is for C3 and tracks the key from there.
        let corner = laws.corner_hz(LEFT, f64::from(cutoff) / 127.0, 48) * laws.corner_hz(LEFT, 0.4, HOME) / laws.corner_hz(LEFT, 0.4, 48);
        let source = Panels::get().voice(sounds);
        let one: f64 = unit(&source, Some((Bank::LeftFull, [a, b, c].map(i32::from))), Some(corner_step(corner))).iter().sum();
        let mut plan = Plan { keyed: KeyedSound { partials: true, ..Default::default() }, still: Some(to), ..Plan::new() };
        let of = |cc: u8| Some(f32::from(cc) / 127.0);
        plan.patch[LEFT] = PartialPanelParams {
            scale: Some(scale),
            reso_intensity: Some(1.0),
            em_attack: of(38),
            em_decay: of(68),
            em_sustain: of(97),
            em_release: of(38),
            ..Default::default()
        };
        plan.left = Some(vec![Step { bands: [a, b, c], corner_hz: corner, bend: 0.0, gain_db: self.loudest_db() - db(one) }; to.max(2) + 1]);
        Ok(plan)
    }

    /// The settings of `parts` that come nearest frame `i`, from `places` places, up to 6.
    fn start(&self, parts: &[Part], i: usize, places: usize) -> (Vec<Knobs>, f64) {
        const STARTS: [[i32; 3]; 6] = [[45, 70, 95], [55, 85, 110], [65, 90, 105], [40, 60, 80], [75, 95, 115], [50, 62, 100]];
        (0..places.min(STARTS.len()))
            .map(|s| {
                let from: Vec<Knobs> = parts
                    .iter()
                    .enumerate()
                    .map(|(p, part)| Knobs {
                        bands: STARTS[(s + 2 * p) % STARTS.len()],
                        corner: part.corner.map_or(0, |[lo, hi]| lo + (hi - lo) * (s as i32 % 3 + 1) / 4),
                        gain_db: 0.0,
                    })
                    .collect();
                self.settle(parts, i, &from, None, &[16, 6, 2])
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or_default()
    }

    /// The settings of `parts` at every frame, one row a part: found at the loudest frame and followed
    /// out from there both ways.
    fn follow(&self, parts: &[Part]) -> Vec<Vec<Knobs>> {
        const STEPS: [i32; 2] = [5, 1];
        let n = self.frames();
        let (first, _) = self.start(parts, self.loudest, 6);
        let mut frames = vec![first.clone(); n];
        for i in self.loudest + 1..n {
            frames[i] = self.settle(parts, i, &frames[i - 1], Some(&frames[i - 1]), &STEPS).0;
        }
        for i in (0..self.loudest).rev() {
            frames[i] = self.settle(parts, i, &frames[i + 1], Some(&frames[i + 1]), &STEPS).0;
        }
        (0..parts.len()).map(|p| frames.iter().map(|f| f[p]).collect()).collect()
    }

    /// Turn one knob at a time, `steps` at a time, while that comes nearer frame `i`. `beside` is the
    /// frame next to it, which it should not leave without cause.
    fn settle(&self, parts: &[Part], i: usize, from: &[Knobs], beside: Option<&[Knobs]>, steps: &[i32]) -> (Vec<Knobs>, f64) {
        let floor = self.floor_db();
        let goal: Bands = std::array::from_fn(|b| self.floored(i, b));
        let most = db(Panels::get().gain(MOST_VOLUME));
        let mut at = from.to_vec();
        let mut units: Vec<Bands> = parts.iter().zip(&at).map(|(p, k)| p.unit(i, k)).collect();
        let cost = |units: &[Bands], at: &[Knobs]| {
            let gains: Vec<f64> = at.iter().map(|k| power(k.gain_db)).collect();
            let off = |b: usize| {
                let sum: f64 = units.iter().zip(&gains).map(|(u, g)| u[b] * g).sum();
                (db(sum).max(floor) - goal[b]).powi(2)
            };
            let moved: f64 = beside.map_or(0.0, |was| at.iter().zip(was).map(|(a, b)| a.moved_from(b)).sum());
            (0..BANDS).map(off).sum::<f64>() / BANDS as f64 + moved
        };
        let mut best = cost(&units, &at);
        for &step in steps {
            for _ in 0..4 {
                let was = best;
                for p in 0..parts.len() {
                    for knob in 0..5 {
                        for by in [-step, step] {
                            let mut next = at[p];
                            if !next.turn(knob, by, &parts[p], most) {
                                continue;
                            }
                            let unit = if knob == 4 { units[p] } else { parts[p].unit(i, &next) };
                            if knob != 4 {
                                // As loud as it was, so a better shape is not refused for its level.
                                let (old, new) = (units[p].iter().sum::<f64>(), unit.iter().sum::<f64>());
                                next.gain_db = (next.gain_db + db(old) - db(new)).min(most);
                            }
                            let before = (at[p], units[p]);
                            (at[p], units[p]) = (next, unit);
                            let now = cost(&units, &at);
                            if now < best {
                                best = now;
                            } else {
                                (at[p], units[p]) = before;
                            }
                        }
                    }
                }
                if was - best < 0.02 {
                    break;
                }
            }
        }
        (at, best)
    }
}

/// What one panel sounds at mixer value 40.
fn unit(source: &Spectrum, bank: Option<(Bank, [i32; 3])>, corner: Option<i32>) -> Bands {
    let mut out = [0.0; BANDS];
    Panels::get().add(&mut out, &Set { source, bank, corner, volume: 40 });
    out
}

/// A panel in a search: what it plays and which of its knobs move.
#[derive(Clone, Copy)]
struct Part<'a> {
    /// One spectrum a frame, or one for all.
    source: &'a [Spectrum],
    bank: Option<Bank>,
    /// How far its corner goes, as `corner_step`s.
    corner: Option<[i32; 2]>,
}

impl Part<'_> {
    fn unit(&self, i: usize, k: &Knobs) -> Bands {
        unit(&self.source[i.min(self.source.len() - 1)], self.bank.map(|b| (b, k.bands)), self.corner.map(|_| k.corner))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Knobs {
    bands: [i32; 3],
    corner: i32,
    /// Over mixer value 40, dB.
    gain_db: f64,
}

impl Knobs {
    /// Move resonator 0 to 2, the corner (3) or the volume (4). False where it does not go.
    fn turn(&mut self, knob: usize, by: i32, part: &Part, most_db: f64) -> bool {
        let before = *self;
        match (knob, part.corner) {
            (0..=2, _) if part.bank.is_some() => self.bands[knob] = (self.bands[knob] + by).clamp(10, 124),
            (3, Some([lo, hi])) => self.corner = (self.corner + 2 * by).clamp(lo, hi),
            (4, _) => self.gain_db = (self.gain_db + 0.5 * f64::from(by)).clamp(-45.0, most_db),
            _ => {}
        }
        before != *self
    }

    /// What it costs to move here in one frame, in dB squared of error: a little for any move, so a
    /// still sound stays still, and more the further it goes.
    fn moved_from(&self, was: &Self) -> f64 {
        const TURNED: f64 = 0.12;
        let band = |a: i32, b: i32| if a == b { 0.0 } else { TURNED + 0.013 * f64::from(a - b).powi(2) };
        let corner = if self.corner == was.corner { 0.0 } else { TURNED + 0.0006 * f64::from(self.corner - was.corner).powi(2) };
        corner + self.bands.iter().zip(&was.bands).map(|(a, b)| band(*a, *b)).sum::<f64>()
    }

    fn step(&self, bend: f64) -> Step {
        Step { bands: self.bands.map(|b| b as u8), corner_hz: corner_hz(self.corner), bend, gain_db: self.gain_db }
    }
}

/// One panel in one frame, as a table holds it.
#[derive(Debug, Clone, Copy)]
struct Step {
    bands: [u8; 3],
    corner_hz: f64,
    bend: f64,
    /// Over mixer value 40, dB.
    gain_db: f64,
}

/// A key and footage that play a pitch.
pub(crate) struct Tuned {
    pub(crate) scale: OctaveFootage,
    pub(crate) key: u8,
}

/// Semitones a footage sounds over the MIDI note.
pub(crate) fn footage_st(scale: OctaveFootage) -> f64 {
    match scale {
        OctaveFootage::Ft16 => -24.0,
        OctaveFootage::Ft8 => -12.0,
        OctaveFootage::Ft4 => 0.0,
        OctaveFootage::Ft2 => 12.0,
    }
}

pub(crate) fn midi(hz: f64) -> f64 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// The key and footage nearest to the pitches from `low` to `high` Hz, if COARSE and FINE reach them all
/// from there. Of two an octave apart it is the one nearer `near`. LEFT sounds the player's own key, so how
/// far it is tuned from this one is how much less a movement has left to go, and how much less well in tune
/// it is (`crate::phrase`).
fn tuned(low: f64, high: f64, near: u8) -> Option<Tuned> {
    tuned_on(NOTE_MIN..=NOTE_MAX, low, high, near)
}

/// The same with only `keys` to choose from.
fn tuned_on(keys: RangeInclusive<u8>, low: f64, high: f64, near: u8) -> Option<Tuned> {
    let mut best: Option<(f64, Tuned)> = None;
    for scale in [OctaveFootage::Ft16, OctaveFootage::Ft8, OctaveFootage::Ft4, OctaveFootage::Ft2] {
        for key in keys.clone() {
            let at = f64::from(key) + footage_st(scale);
            let far = (midi(high) - at).abs().max((midi(low) - at).abs());
            let cost = far + 0.01 * f64::from(key.abs_diff(near));
            if far <= TUNE_ST - 0.1 && best.as_ref().is_none_or(|b| cost < b.0) {
                best = Some((cost, Tuned { scale, key }));
            }
        }
    }
    best.map(|b| b.1)
}

impl Tuned {
    /// Semitones from the key to `hz`, as far as COARSE and FINE go.
    pub(crate) fn bend(&self, hz: f64) -> f64 {
        let st = midi(hz) - f64::from(self.key) - footage_st(self.scale);
        (st.clamp(-TUNE_ST, TUNE_ST) * 100.0).round() / 100.0
    }

    pub(crate) fn sounds(&self, bend: f64) -> f64 {
        440.0 * ((f64::from(self.key) + footage_st(self.scale) + bend - 69.0) / 12.0).exp2()
    }
}

/// A way as fitted, one entry a frame of the recording.
struct Plan {
    key: u8,
    /// What it changes of the patch the measurements were made on, a panel each.
    patch: [PartialPanelParams; 3],
    noises: Vec<PhraseNoise>,
    left: Option<Vec<Step>>,
    /// Whether CENTER makes noise.
    center: Option<(Vec<Step>, bool)>,
    /// Whether the resonators shape RIGHT.
    right: Option<(Vec<Step>, bool)>,
    keyed: KeyedSound,
    /// A steady tone the key holds, up to this frame.
    still: Option<usize>,
}

impl Plan {
    fn new() -> Self {
        Self {
            key: HOME,
            patch: Default::default(),
            noises: Vec::new(),
            left: None,
            center: None,
            right: None,
            keyed: KeyedSound::default(),
            still: None,
        }
    }

    /// The plan as a file, every level moved by `trim_db`.
    fn file(&self, kind: Kind, sound: &Sound, trim_db: f64) -> PhraseFile {
        let (mut patch, laws) = crate::phrase::measured();
        let mut keyed = self.keyed.clone();
        let round = match self.still {
            Some(to) => Some([0, to.max(2)]),
            None => sound.round,
        };
        let n = LEAD + self.left.as_ref().map_or(sound.frames(), Vec::len);
        keyed.rings = round.is_none();
        keyed.hold = round.map(|[from, to]| Hold { from: LEAD + from, to: LEAD + to, release_from: LEAD + to });

        for (p, change) in self.patch.iter().enumerate() {
            patch.panel_mut(p).merge(change);
        }
        if self.still.is_none() {
            patch.panel_mut(LEFT).em_release = Some(LEFT_RELEASE);
        }

        // The lead stands at the first frame's settings with the volumes shut.
        let row = |steps: &[Step]| -> Vec<Step> {
            let lead = Step { gain_db: f64::NEG_INFINITY, ..steps[0] };
            std::iter::repeat_n(lead, LEAD).chain(steps.iter().copied()).collect()
        };
        let left = self.left.as_deref().map(row);
        let center = self.center.as_ref().map(|(s, noise)| (row(s), *noise));
        let right = self.right.as_ref().map(|(s, shaped)| (row(s), *shaped));
        let volume = |x: &Step| Panels::get().volume_for(x.gain_db + trim_db);
        let volumes = |steps: Option<&Vec<Step>>| steps.map_or(vec![0; n], |s| s.iter().map(volume).collect());
        let bands = |steps: Option<&Vec<Step>>| steps.map_or(vec![None; n], |s| s.iter().map(|x| Some(x.bands)).collect());
        let corners = |steps: Option<&Vec<Step>>| steps.map_or(vec![None; n], |s| s.iter().map(|x| Some(x.corner_hz.round())).collect());
        let bends = |steps: Option<&Vec<Step>>| steps.map_or(vec![None; n], |s| s.iter().map(|x| Some(x.bend)).collect());
        let center_steps = center.as_ref().map(|c| &c.0);
        let center_voice = center.as_ref().filter(|c| !c.1).map(|c| &c.0);
        let right_steps = right.as_ref().map(|r| &r.0);
        let shaped = right.as_ref().is_some_and(|r| r.1);
        PhraseFile {
            format: PHRASE_FORMAT.into(),
            version: PHRASE_VERSION,
            says: kind.says().into(),
            made_by: format!("play_sound, {}, from {:.2} s of a recording ({:016x})", kind.name(), sound.heard.seconds, sound.mark),
            patch,
            key: self.key,
            laws,
            noises: self.noises.clone(),
            frames: PhraseFrames {
                class: vec![if left.is_some() || center_voice.is_some() { 1 } else { 2 }; n],
                left: VoiceFrames {
                    volume: volumes(left.as_ref()),
                    bend: bends(left.as_ref()),
                    bands: bands(left.as_ref()),
                    corner_hz: corners(left.as_ref()),
                },
                center: CenterFrames {
                    volume: volumes(center_steps),
                    mode: vec![center.as_ref().map_or(0, |c| if c.1 { 2 } else { 1 }); n],
                    bend: bends(center_voice),
                    bands: bands(center_steps),
                    corner_hz: corners(center_voice),
                },
                right: NoiseFrames {
                    volume: volumes(right_steps),
                    noise: vec![right.as_ref().map(|_| 0); n],
                    shaped: vec![shaped; n],
                    bands: if shaped { bands(right_steps) } else { vec![None; n] },
                },
            },
            keyed,
        }
    }
}

/// What a file sounds on its home key, power in each band every frame, through the hold once. LEFT's
/// own envelope is taken to stand still after the lift.
fn sounded(file: &PhraseFile) -> Vec<Bands> {
    sounded_on(file, &[LEFT, CENTER, RIGHT])
}

/// The same of the panels in `heard` alone.
fn sounded_on(file: &PhraseFile, heard: &[usize]) -> Vec<Bands> {
    let panels = Panels::get();
    let patch = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(&file.patch).panels;
    let f = &file.frames;
    let bank = |p: usize| match patch[p].reso_intensity {
        x if x < 0.01 => None,
        x if x > 0.99 && p == LEFT => Some(Bank::LeftFull),
        _ => Some([Bank::Left, Bank::Center, Bank::Right][p]),
    };
    let source = |p: usize, wave: SgWaveform, hz: f64| if wave == SgWaveform::Triangle { panels.tone(hz, p) } else { panels.voice(hz) };
    let landed = |p: usize, hz: f64, key: u8| {
        let knob = (file.laws.low_pass_knob_for(p, hz, key) * 127.0).round() / 127.0;
        corner_step(file.laws.corner_hz(p, knob, key))
    };
    let center_key = (i16::from(file.key) + i16::from(file.keyed.center_interval)) as u8;
    let air = panels.center_noise(center_key);
    let right = file.noises.first().map(|n| {
        let tone = || {
            let bend = f64::from(patch[RIGHT].coarse_semitones) + f64::from(patch[RIGHT].fine_cents) / 100.0;
            let hz = Tuned { scale: n.scale, key: n.keys[0] }.sounds(bend);
            (panels.tone(hz, RIGHT), Some(corner_step(file.laws.corner_hz(CENTER, f64::from(patch[RIGHT].cutoff), n.keys[0]))))
        };
        panels.noises.iter().find(|m| m.0 == *n).map_or_else(tone, |m| (m.1, None))
    });
    (0..f.class.len())
        .map(|i| {
            let mut out = [0.0; BANDS];
            let mut voice = |p: usize, key: u8, volume: u8, bands: Option<[u8; 3]>, corner: Option<f64>, bend: Option<f64>| {
                let (Some(bands), Some(corner), Some(bend)) = (bands, corner, bend) else { return };
                if volume == 0 || !heard.contains(&p) {
                    return;
                }
                let hz = Tuned { scale: patch[p].scale, key }.sounds(bend);
                let set = Set {
                    source: &source(p, patch[p].sg_waveform, hz),
                    bank: bank(p).map(|b| (b, bands.map(i32::from))),
                    corner: Some(landed(p, corner, key)),
                    volume: volume.into(),
                };
                panels.add(&mut out, &set);
            };
            voice(LEFT, file.key, f.left.volume[i], f.left.bands[i], f.left.corner_hz[i], f.left.bend[i]);
            if f.center.mode[i] == 1 {
                voice(CENTER, center_key, f.center.volume[i], f.center.bands[i], f.center.corner_hz[i], f.center.bend[i]);
            } else if let (2, Some(bands), true) = (f.center.mode[i], f.center.bands[i], heard.contains(&CENTER)) {
                let bank = Some((Bank::Center, bands.map(i32::from)));
                panels.add(&mut out, &Set { source: &air, bank, corner: None, volume: f.center.volume[i].into() });
            }
            if let (Some((source, corner)), Some(_), true) = (&right, f.right.noise[i], heard.contains(&RIGHT)) {
                let bank = f.right.bands[i].filter(|_| f.right.shaped[i]).map(|b| (Bank::Right, b.map(i32::from)));
                panels.add(&mut out, &Set { source, bank, corner: *corner, volume: f.right.volume[i].into() });
            }
            out
        })
        .collect()
}

/// Whether a recording's levels are still on their way down where it stops. That is read over its last
/// 10 dB, in thirds: a steady fall loses 3.3 dB from one to the next, and a room lies level.
fn still_falls(levels: &[f64]) -> bool {
    let n = levels.len();
    let end = &levels[n.saturating_sub(5)..];
    let near = end.iter().sum::<f64>() / end.len() as f64 * power(10.0);
    let part = (n - levels.iter().rposition(|p| *p > near).map_or(0, |i| i + 1)) / 3;
    let mean = |back: usize| levels[n - back * part..][..part].iter().map(|p| db(*p)).sum::<f64>() / part as f64;
    part > 1 && mean(2) - mean(1) > 2.0
}

/// Whether a level, dB from its peak on, dies away by itself as a struck thing's does: past 8 dB within
/// [`RING_FRAMES`], or slower and all the way. That is read in quarters, which even out a beat or a swing.
/// A held note can sink too, but it falls most where it is let go, at its end.
fn dies_away(level_db: &[f64]) -> bool {
    if level_db.iter().skip(RING_FRAMES).all(|v| *v < -8.0) {
        return true;
    }
    let part = level_db.len() / 4;
    let mean = |i: usize| level_db[i * part..(i + 1) * part].iter().sum::<f64>() / part as f64;
    let [first, second, last]: [f64; 3] = std::array::from_fn(|i| mean(i) - mean(i + 1));
    first.min(second).min(last) > 1.5 && first + second + last > 8.0 && last < 1.5 * first.max(second)
}

/// The strongest steady pitches in 80 ms round `middle`, Hz, strongest first: six at most, none more
/// than 30 dB under the first, on pitches a panel can play.
fn strongest(samples: &[f32], rate: f64, middle: f64) -> Vec<f64> {
    let window = hann((0.08 * rate) as usize);
    let size = (2 * window.len()).next_power_of_two();
    let p = powers(samples, &window, middle, size);
    let hz = |k: f64| k * rate / size as f64;
    let mut tops: Vec<(f64, f64)> = (2..size / 2 - 1)
        .filter(|&k| p[k] >= p[k - 1] && p[k] > p[k + 1])
        .map(|k| (hz(k as f64 + summit(db(p[k - 1]), db(p[k]), db(p[k + 1]))), p[k]))
        .filter(|t| (55.0..=5000.0).contains(&t.0))
        .collect();
    tops.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for t in tops {
        let first = out.first().map_or(t.1, |f| f.1);
        if out.len() < 6 && t.1 > first * 1e-3 && out.iter().all(|o| (o.0 - t.0).abs() > 45.0) {
            out.push(t);
        }
    }
    out.into_iter().map(|t| t.0).collect()
}

/// The power of the partial at `hz` in each of `n` frames, times `scale`. `struck_at` is the frame a
/// blow lands in: the 30 ms looked at reach over its edge, so the first two frames from there are
/// read off the fall after them.
fn track(samples: &[f32], rate: f64, hz: f64, n: usize, middle: &dyn Fn(usize) -> f64, scale: f64, struck_at: Option<usize>) -> Vec<f64> {
    let window = hann((0.03 * rate) as usize);
    let whole: f64 = window.iter().sum();
    let turn = 2.0 * PI * hz / rate;
    let mut out: Vec<f64> = (0..n)
        .map(|i| {
            let (mut re, mut im) = (0.0, 0.0);
            for (k, x) in under(samples, &window, middle(i)).enumerate() {
                let (s, c) = (turn * k as f64).sin_cos();
                re += x * c;
                im += x * s;
            }
            2.0 * (re * re + im * im) / (whole * whole) * scale
        })
        .collect();
    if let Some(at) = struck_at.filter(|at| at + 5 < n) {
        let fall = ((db(out[at + 2]) - db(out[at + 5])) / 3.0).clamp(0.0, 6.0);
        for back in 1..=2 {
            out[at + 2 - back] = out[at + 2] * power(fall * back as f64);
        }
    }
    out
}

/// The pitch at every frame: the ones found, less the odd leap, with straight lines over the gaps.
fn carried(found: &[Option<f64>]) -> Vec<f64> {
    let there: Vec<(usize, f64)> = found.iter().enumerate().filter_map(|(i, hz)| Some((i, hz.as_ref()?.log2()))).collect();
    let calm: Vec<(usize, f64)> = (0..there.len())
        .map(|k| {
            let near = median(there[k.saturating_sub(3)..(k + 4).min(there.len())].iter().map(|t| t.1).collect());
            (there[k].0, if (there[k].1 - near).abs() > 0.3 { near } else { there[k].1 })
        })
        .collect();
    (0..found.len())
        .map(|i| {
            let k = calm.partition_point(|t| t.0 <= i);
            let log = match (k.checked_sub(1).map(|k| calm[k]), calm.get(k)) {
                (Some((a, x)), Some(&(b, y))) => x + (y - x) * (i - a) as f64 / (b - a) as f64,
                (Some((_, x)), None) => x,
                (None, Some(&(_, y))) => y,
                (None, None) => 0.0,
            };
            log.exp2()
        })
        .collect()
}

/// A row less the straight line through it.
fn levelled(row: &[f64]) -> Vec<f64> {
    let n = row.len() as f64;
    let (mid, mean) = ((n - 1.0) / 2.0, row.iter().sum::<f64>() / n);
    let across: f64 = (0..row.len()).map(|i| (i as f64 - mid).powi(2)).sum();
    let slope = row.iter().enumerate().map(|(i, x)| (i as f64 - mid) * (x - mean)).sum::<f64>() / across.max(1e-9);
    row.iter().enumerate().map(|(i, x)| x - mean - slope * (i as f64 - mid)).collect()
}

#[cfg(test)]
mod tests;
