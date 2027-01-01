//! A channel vocoder on the synth's own sound: the voice's level in each of [`BANDS`] bands is laid
//! on the synth's, and what the voice has above 3 kHz goes through as it is, so the consonants stay.
//!
//! The synth's nine resonators follow a mouth's vowels and lose its words: a speech recognizer read
//! none of them from the Voice, Talkbox and Sing modes, and most of them from this
//! (reference/measured-response.md, "Words through the synth"). The synth holds a bright sound; the
//! software does the talking.
//!
//! The microphone is taken as it is. The synth sings the voice's note, so an echo canceller takes the
//! voice out with the speakers, and loses more than it gains up to 28 dB over a MacBook's speakers.
//!
//! [`Vocoder`] is the sound, one hop at a time, with no allocation after it is made. [`VocoderRun`]
//! runs it live: a thread reads the hub's synth and microphone inputs and writes the result to an
//! input of its own ([`VocoderRun::output`]), which the call output, a recording and the rewind read
//! as they read any other. [`AudioHub::start_vocoder`] keeps a run on the hub's inputs and plays it
//! on this computer's own output, with a watcher that looks every [`WATCH_EVERY`].
//!
//! The events that end it or that it survives:
//! - [`VocoderOn`] dropped: the policy run that holds it has ended, however it ended (its length,
//!   a stop, PANIC, the level guard, a panic). The thread ends, the output closes and is kept for
//!   the rewind, and the call output goes back to the synth;
//! - an input switched, let go or closed: the watcher starts a new run on the hub's inputs now, and
//!   the sound stops until both are open. A recording's vocoder track ends there. A start on a
//!   voice of its own ([`AudioHub::start_vocoder_on`], a replayed one) reads that to the end,
//!   whatever takes the microphone's role, and follows the synth's input as any other;
//! - an input that stalls: the voice's feed gives zeros and goes on when it is back; the synth's
//!   input paces the run, so with that one stalled the output waits;
//! - inputs on two clocks, or at two rates: the feed skips or repeats a sample, and the voice is
//!   converted to the synth's rate ([`crate::call::RateFeed`]);
//! - this computer's output changed, unplugged or stopped: the watcher opens the one macOS uses
//!   now; with none, or with PS-3300 Call, nothing is played here and the rest goes on;
//! - changing the local destination or enable setting mutes the monitor and retires pending opens.
//!   The watcher can reuse the same stream once it has checked the new choice. Call is independent;
//! - another mouth ([`VocoderOn::speak_as`]): taken at the next hop;
//! - a panic in the thread: the watcher finds the thread ended and starts another.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::call::{CallDevices, CallOutput, Counters, DEFAULT_DEVICE, Levels, RateFeed, WATCH_EVERY};
use crate::hub::{AudioHub, HubInput, REWIND_SECONDS, Role, STALL_AFTER, Stretch, Writer, plausible_samples};
use crate::look::{LookCell, LookWatch, LookWriter};

/// Bands the voice is read in, even on the ear's scale (ERB) from [`BAND_HZ`]`[0]` to `[1]`. By
/// ESTOI (Jensen and Taal, 2016) words got clearer up to here and little past it
/// (reference/measured-response.md, "Words through the synth").
pub const BANDS: usize = 48;
const BAND_HZ: [f32; 2] = [90.0, 12_000.0];
/// Shortest analysis window, seconds: the window is the power of two samples at or above it.
pub const WINDOW_S: f32 = 0.0105;
/// The result is put back through the last part of the window only, this many times shorter, which
/// is what it waits for (Mauler and Martin, "A low delay, variable resolution, perfect
/// reconstruction spectral analysis-synthesis system for speech enhancement", 2007).
const SHORTER: usize = 2;
/// Hops in that part.
const OVERLAP: usize = 4;
/// The voice's own sound comes in between these, Hz.
const HISS_HZ: [f32; 2] = [2500.0, 4000.0];
/// How far under its recent loudest a band of the synth still gets filled up, dB: past it there is
/// nothing to shape but the interface's noise.
const CARRIER_FLOOR_DB: f32 = 60.0;
/// Loudest the output is set to play a loud word at, dBFS rms, and the most it turns up to get there.
const LOUD_DBFS: f32 = -18.0;
const MOST_GAIN_DB: f32 = 40.0;
/// The most the voice's level goes over [`LOUD_DBFS`] in the output, dB.
const HEADROOM_DB: f32 = 4.0;
/// The output opens between these levels under the voice's loud level, dB: the room stays out.
pub const GATE_DB: [f32; 2] = [-42.0, -32.0];
/// How far under the loud level still counts as the voice, dB.
const SPEECH_DB: f32 = 22.0;
/// How far under a loud word's strongest a part of [`VocoderLook::bands`] reads as shut, dB.
const LOOK_DB: f32 = 45.0;
/// How often a run tells how it stands, seconds.
const LOOK_EVERY_S: f32 = 0.01;

/// One moment of the vocoder, to be shown. All of it is of one hop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VocoderLook {
    /// How far the words hold the synth open in each twelfth of the bands, lowest first, 0 to 1: the
    /// level the strongest of a loud word gets is 1 and 45 dB under it is 0. It is the shape laid on the
    /// synth, with the mouth, the smear, the tone and the gate in it. What the synth has there to be
    /// shaped is not in it.
    pub bands: [f32; 12],
    /// How far the gate is open, 0 to 1: shut at [`GATE_DB`]`[0]` under the loud level, open at `[1]`.
    pub gate: f32,
    /// The voice's level now, dBFS. None while the microphone gives nothing.
    pub level: Option<f32>,
    /// The voice's own loud level, dBFS, which `level` is read against: 0 on the figure's scale. Until
    /// a voice has been heard it is where the vocoder starts from.
    pub loud: f32,
    /// What came out, dB about the level a loud word comes out at, so on the scale of `level` less
    /// `loud`. It is measured on the sound made, by the reading `level` is: with no sound from the
    /// synth, or the gate shut, it is far down.
    pub out: f32,
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

fn gain(d: f32) -> f32 {
    10f32.powf(d / 20.0)
}

/// One band: its first bin and its weights, a triangle on the ERB scale.
struct Band {
    first: usize,
    weights: Vec<f32>,
}

fn bank(n: usize, sample_rate: f32) -> Vec<Band> {
    let erb = |f: f32| 21.4 * (1.0 + 0.004_37 * f).log10();
    let hz = |e: f32| (10f32.powf(e / 21.4) - 1.0) / 0.004_37;
    let (lo, hi) = (erb(BAND_HZ[0]), erb(BAND_HZ[1].min(sample_rate * 0.45)));
    let edge = |i: usize| hz(lo + (hi - lo) * i as f32 / (BANDS + 1) as f32);
    (0..BANDS)
        .map(|b| {
            let (a, c, d) = (edge(b), edge(b + 1), edge(b + 2));
            let weight = |k: usize| {
                let f = k as f32 * sample_rate / n as f32;
                ((f - a) / (c - a)).min((d - f) / (d - c)).max(0.0)
            };
            let hit: Vec<usize> = (0..=n / 2).filter(|&k| weight(k) > 0.0).collect();
            match (hit.first(), hit.last()) {
                (Some(&first), Some(&last)) => Band { first, weights: (first..=last).map(weight).collect() },
                // Narrower than a bin: the nearest one.
                _ => Band { first: ((c * n as f32 / sample_rate).round() as usize).min(n / 2), weights: vec![1.0] },
            }
        })
        .collect()
}

/// Whose mouth the synth speaks with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    /// Where the voice's resonances land, as a ratio: under 1 a bigger throat, over 1 a smaller.
    /// With `like` it moves the mouth and the tone taken on together, so a recording's tone goes
    /// on a giant. The fit to the recording leaves it out: counted in, the fit would undo it.
    pub formant: f32,
    /// How much of the voice's own sound goes through for the consonants, 0 to 1.
    pub consonants: f32,
    /// How long a band takes to fall once the voice leaves it, ms: words run into each other.
    pub smear_ms: f32,
    /// The average tone of another voice ([`tone_of`]) to bring this one to, and how much of the way, 0 to 1.
    pub like: Option<([i8; BANDS], f32)>,
}

impl Default for Shape {
    fn default() -> Self {
        Self { formant: 1.0, consonants: 1.0, smear_ms: 0.0, like: None }
    }
}

/// The furthest a band goes up or down toward another voice's tone, dB. Between four speakers 12
/// closed as much of the gap as no limit did, and 6 less (reference/measured-response.md, "Sound
/// like a recording").
const MOST_TONE_DB: f32 = 12.0;
/// A throat is told from the averages over these frequencies, Hz, smoothed over this many bands, up
/// to this ratio either way in this many steps, an octave of it costing as much as a tone this far
/// off, dB.
const THROAT_HZ: [f32; 2] = [250.0, 5500.0];
const THROAT_SMOOTH: usize = 5;
const THROAT_MOST: f32 = 1.28;
const THROAT_STEPS: i32 = 20;
const THROAT_COST_DB: f32 = 3.0;
/// Voice heard before the first reading of it, how often it is read again, and how it gets there, s.
const THROAT_AFTER_S: f32 = 3.0;
const THROAT_EVERY_S: f32 = 1.0;
const THROAT_EASE_S: f32 = 0.5;
/// A tone goes no further under its loudest band, dB: the rest is the recording's own silence.
const TONE_FLOOR_DB: f32 = 60.0;
/// Voice heard before half of a tone's change is made, and how much of it the average remembers, s.
const TONE_HALF_S: f32 = 1.0;
const TONE_MEMORY_S: f32 = 20.0;
/// How quickly a band moves to its new gain, s.
const TONE_EASE_S: f32 = 0.05;
/// The least voice a recording must hold, s.
pub const TONE_LEAST_S: f32 = 5.0;

/// The average tone of the voice in a recording: how far each band is under the loudest, dB, over
/// the parts within [`SPEECH_DB`] of its loud level.
pub fn tone_of(x: &[f32], sample_rate: u32) -> Result<[i8; BANDS], String> {
    const SR: u32 = 48_000;
    let resampled;
    let x = if sample_rate == SR {
        x
    } else {
        resampled = crate::voice::resample(x, sample_rate, SR);
        &resampled
    };
    let mut v = Vocoder::new(SR);
    let (n, step) = (v.n, v.n / 2);
    let levels: Vec<f32> = x.windows(n).step_by(step).map(|w| db((w.iter().map(|x| x * x).sum::<f32>() / n as f32).sqrt())).collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted.get(sorted.len() * 95 / 100).copied().unwrap_or(-180.0);
    if loud < -70.0 {
        return Err("the recording is silent".into());
    }
    let (mut sum, mut count) = ([0.0f64; BANDS], 0usize);
    for (w, _) in x.windows(n).step_by(step).zip(&levels).filter(|(_, l)| **l > loud - SPEECH_DB) {
        for (z, (x, g)) in v.spectrum.iter_mut().zip(w.iter().zip(&v.window)) {
            *z = Complex32::new(x * g, 0.0);
        }
        v.forward.process_with_scratch(&mut v.spectrum, &mut v.scratch);
        for (s, b) in sum.iter_mut().zip(&v.bands) {
            let (mut power, mut weight) = (0.0, 0.0);
            for (k, w) in (b.first..).zip(&b.weights) {
                power += w * v.spectrum[k].norm_sqr();
                weight += w;
            }
            *s += f64::from(db((power / weight).sqrt()));
        }
        count += 1;
    }
    let heard = (count * step) as f32 / SR as f32;
    if heard < TONE_LEAST_S {
        return Err(format!("it holds {heard:.1} s of voice, and a tone needs {TONE_LEAST_S} s"));
    }
    let top = sum.iter().copied().fold(f64::MIN, f64::max);
    Ok(sum.map(|s| ((s - top) / count as f64).max(-f64::from(TONE_FLOOR_DB)).round() as i8))
}

impl Shape {
    /// Within what the engine plays: a third of an octave is about a child to a giant.
    fn held(self) -> Self {
        let ok = |x: f32, a: f32, b: f32, or: f32| if x.is_finite() { x.clamp(a, b) } else { or };
        Self { formant: ok(self.formant, 0.5, 2.0, 1.0), consonants: ok(self.consonants, 0.0, 1.0, 1.0), smear_ms: ok(self.smear_ms, 0.0, 1000.0, 0.0), like: self.like.map(|(t, by)| (t, ok(by, 0.0, 1.0, 0.0))) }
    }
}

/// `x` at a place between two of its bands.
fn between(x: &[f32; BANDS], at: f32) -> f32 {
    let (b, part) = (at as usize, at.fract());
    x[b] * (1.0 - part) + x[(b + 1).min(BANDS - 1)] * part
}

/// As [`between`], for levels: in dB, so a resonance moves whole.
fn between_db(x: &[f32; BANDS], at: f32) -> f32 {
    let (b, part) = (at as usize, at.fract());
    x[b].max(1e-9).powf(1.0 - part) * x[(b + 1).min(BANDS - 1)].max(1e-9).powf(part)
}

/// Mauler and Martin's pair of windows: `n` long to look through, and the last `short` of it to
/// put the result back through. Their product is a Hann window of `short`.
fn windows(n: usize, short: usize) -> (Vec<f32>, Vec<f32>) {
    let root = |i: usize, len: usize| (std::f32::consts::PI * i as f32 / len as f32).sin();
    let half = short / 2;
    let rise = |i: usize| root(i, 2 * (n - half));
    let look = (0..n).map(|i| if i < n - half { rise(i) } else { root(i + short - n, short) }).collect();
    let back = (0..short)
        .map(|j| {
            let h = root(j, short);
            if j < half { h * h / rise(j + n - short) } else { h }
        })
        .collect();
    (look, back)
}

/// The vocoder's sound, fed a hop of each input at a time.
pub struct Vocoder {
    n: usize,
    hop: usize,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    back: Vec<f32>,
    /// Who speaks, and each band's place among the voice's for that mouth.
    who: Shape,
    from: [f32; BANDS],
    held: Vec<f32>,
    /// The voice's own average in each band, dB and as power, how long it has been heard, s, and
    /// the gain each band has now toward the tone of [`Shape::like`], dB.
    own: [f32; BANDS],
    own_power: [f32; BANDS],
    own_s: f32,
    toward: [f32; BANDS],
    /// The tone the throat was last read for and when it is read next, what that reading came to and
    /// where the mouth is on its way there, in octaves, and each band's place among the voice's for it.
    fitted: Option<([i8; BANDS], f32)>,
    next_fit_s: f32,
    throat_to: f32,
    throat: f32,
    mouth: [f32; BANDS],
    /// How far the gains have put the voice over its ceiling lately, dB.
    over_db: f32,
    bands: Vec<Band>,
    /// Each band's middle, Hz, and its weights added up, in bins.
    centers: Vec<f32>,
    widths: Vec<f32>,
    /// The sum of the bands' weights at each bin, and how much of the voice itself goes through.
    cover: Vec<f32>,
    hiss: Vec<f32>,
    speech_band: Vec<f32>,
    puppet_band: Vec<f32>,
    puppet_mix: f32,
    presence: Vec<f32>,
    detail_mix: f32,
    detail_target: bool,
    color: VoiceColor,
    shelves: Vec<[f32;2]>,
    shelf_gain: [f32;2],
    speech_mix: f32,
    blend: VoiceBlend,
    consonant_mix: f32,
    voice: Vec<f32>,
    synth: Vec<f32>,
    tail: Vec<f32>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
    shape: Vec<f32>,
    through: Vec<f32>,
    /// The synth's loudest band lately, linear.
    carrier_peak: f32,
    /// The voice's level now and its loud level, dBFS.
    level_db: f32,
    loud_db: f32,
    /// For [`Vocoder::look`]: the gate, the level the words are played at and the one that came out,
    /// both dB about [`LOUD_DBFS`].
    open: f32,
    said_db: f32,
    out_db: f32,
    hop_s: f32,
}

/// Which parts of the microphone may pass directly into the effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum VoiceBlend {
    Consonants = 0,
    #[default]
    SynthOnly = 1,
    Speech = 2,
}

/// A single run-local choice so adding speech and removing it cannot both be selected.
pub struct VoiceBlendControl(AtomicU8, std::sync::atomic::AtomicU32);

impl Default for VoiceBlendControl {
    fn default() -> Self {
        Self(AtomicU8::new(VoiceBlend::default() as u8), Default::default())
    }
}

/// Live synth-only articulation and tone. Neutral follows the fine speech spectrum.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct VoiceColor {
    pub bass_db: i8,
    pub treble_db: i8,
    pub character: u8,
}

impl VoiceColor {
    fn neutral(&self) -> bool { *self == Self::default() }
}

impl VoiceBlendControl {
    pub fn color(&self) -> VoiceColor {
        let [lo,hi,character,_] = self.1.load(Ordering::Relaxed).to_le_bytes();
        VoiceColor { bass_db:lo as i8,treble_db:hi as i8, character }
    }

    pub fn set_color(&self, c:VoiceColor) {
        let bytes = [c.bass_db.clamp(-6,6) as u8,c.treble_db.clamp(-6,6) as u8,c.character.min(100),0];
        self.1.store(u32::from_le_bytes(bytes),Ordering::Relaxed);
    }
    pub fn get(&self) -> VoiceBlend {
        match self.0.load(Ordering::Relaxed) {
            0 => VoiceBlend::Consonants,
            2 => VoiceBlend::Speech,
            _ => VoiceBlend::SynthOnly,
        }
    }

    pub fn set(&self, blend: VoiceBlend) {
        self.0.store(blend as u8, Ordering::Relaxed);
    }
}

impl Vocoder {
    /// Follow fine speech magnitudes with the carrier's phase. No added dry voice.
    pub fn set_detail(&mut self, active: bool) {
        self.detail_target = active;
    }

    /// Blend some time-aligned, unshifted speech into the current effect.
    /// Off by default. This deliberately makes the original voice more recognizable.
    pub fn set_speech_focus(&mut self, active: bool) {
        self.set_voice_blend(if active { VoiceBlend::Speech } else { VoiceBlend::Consonants });
    }

    /// Fade direct microphone paths over 25 ms. This is an effect control, not a mute.
    pub fn set_voice_blend(&mut self, blend: VoiceBlend) {
        self.blend = blend;
    }

    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8000) as f32;
        let n = ((sr * WINDOW_S).ceil() as usize).next_power_of_two();
        let short = n / SHORTER;
        let hop = short / OVERLAP;
        let mut planner = FftPlanner::new();
        let (forward, inverse) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let bands = bank(n, sr);
        let mut cover = vec![0.0; n / 2 + 1];
        for b in &bands {
            for (c, w) in cover[b.first..].iter_mut().zip(&b.weights) {
                *c += w;
            }
        }
        let hz = |k: usize| k as f32 * sr / n as f32;
        let hiss = (0..=n / 2).map(|k| ((hz(k) - HISS_HZ[0]) / (HISS_HZ[1] - HISS_HZ[0])).clamp(0.0, 1.0)).collect();
        // Their product is a Hann window: four of them a hop apart add to 2.
        let (window, back) = windows(n, short);
        let scratch = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        Self {
            n,
            hop,
            forward,
            inverse,
            window,
            back,
            who: Shape::default(),
            from: std::array::from_fn(|b| b as f32),
            held: vec![0.0; BANDS],
            own: [0.0; BANDS],
            own_power: [0.0; BANDS],
            own_s: 0.0,
            toward: [0.0; BANDS],
            fitted: None,
            next_fit_s: 0.0,
            throat_to: 0.0,
            throat: 0.0,
            mouth: std::array::from_fn(|b| b as f32),
            over_db: 0.0,
            centers: bands
                .iter()
                .map(|b| {
                    let (sum, at) = (b.first..).zip(&b.weights).fold((0.0, 0.0), |(s, a), (k, w)| (s + w, a + w * hz(k)));
                    at / sum
                })
                .collect(),
            widths: bands.iter().map(|b| b.weights.iter().sum()).collect(),
            bands,
            cover,
            hiss,
            // Complement the existing sibilance bypass in the articulation band.
            speech_band: (0..=n/2).map(|k| ((hz(k)-100.)/220.).clamp(0.,1.) *
                ((4000.-hz(k))/1500.).clamp(0.,1.)).collect(),
            // With no direct consonant path, preserve fine spectral structure
            // from the low voice through fricatives using instrument phase.
            puppet_band: (0..=n/2).map(|k| ((hz(k)-40.)/60.).clamp(0.,1.) *
                ((9000.-hz(k))/1600.).clamp(0.,1.)).collect(),
            puppet_mix: 0.,
            presence: (0..=n/2).map(|k| {
                let f = hz(k);
                0.6 + 0.75 * ((f - 220.) / 1050.).clamp(0., 1.) - 0.35 * ((f - 3200.) / 1800.).clamp(0., 1.)
            }).collect(),
            detail_mix: 0.,
            detail_target: false,
            color: VoiceColor::default(),
            shelves: (0..=n/2).map(|k| {
                let f = hz(k);
                [((520.-f)/340.).clamp(0.,1.), ((f-1700.)/1700.).clamp(0.,1.)]
            }).collect(),
            shelf_gain: [1.;2],
            speech_mix: 0.,
            blend: VoiceBlend::default(),
            consonant_mix: 1.,
            voice: vec![0.0; n],
            synth: vec![0.0; n],
            tail: vec![0.0; short],
            spectrum: vec![Complex32::default(); n],
            scratch: vec![Complex32::default(); scratch],
            shape: vec![0.0; n / 2 + 1],
            through: vec![0.0; n / 2 + 1],
            carrier_peak: 0.0,
            level_db: -120.0,
            // Near a spoken voice on a set microphone, so the first word is neither lost nor a blast.
            loud_db: -36.0,
            open: 0.0,
            said_db: -120.0,
            out_db: -120.0,
            hop_s: hop as f32 / sr,
        }
    }

    /// Samples taken and given at a time.
    pub fn hop(&self) -> usize {
        self.hop
    }

    /// How far the output is behind what went in, samples.
    pub fn delay(&self) -> usize {
        self.back.len() - self.hop
    }

    /// Speak with another mouth from the next hop on.
    pub fn speak_as(&mut self, who: Shape) {
        let who = who.held();
        if who == self.who {
            return;
        }
        if who.formant != self.who.formant {
            self.from = self.places(who.formant);
        }
        self.who = who;
    }

    /// Where each band reads its level from, for a mouth whose resonances land `formant` times as high.
    fn places(&self, formant: f32) -> [f32; BANDS] {
        let erb = |f: f32| 21.4 * (1.0 + 0.004_37 * f).log10();
        let hz = |e: f32| (10f32.powf(e / 21.4) - 1.0) / 0.004_37;
        let top = (self.hop as f32 / self.hop_s * 0.45).min(BAND_HZ[1]);
        let (lo, hi) = (erb(BAND_HZ[0]), erb(top));
        let step = (hi - lo) / (BANDS + 1) as f32;
        std::array::from_fn(|b| ((erb(hz(lo + step * (b + 1) as f32) / formant) - lo) / step - 1.0).clamp(0.0, (BANDS - 1) as f32))
    }

    /// How much longer or shorter a throat `tone`'s voice has than this one, as a ratio for
    /// [`places`](Self::places): the shift that lays this voice's average over it most closely
    /// where the vowels' resonances are, a shift counting against itself so that none is made for
    /// little (reference/measured-response.md, "Sound like a recording").
    fn throat_of(&self, tone: &[i8; BANDS]) -> f32 {
        let within: Vec<usize> = (0..BANDS).filter(|&b| (THROAT_HZ[0]..THROAT_HZ[1]).contains(&self.centers[b])).collect();
        // Over a few bands each, or a high voice's separate harmonics would be taken for resonances.
        let smooth = |x: &dyn Fn(usize) -> f32| -> [f32; BANDS] {
            let reach = THROAT_SMOOTH as i32 / 2;
            std::array::from_fn(|b| (-reach..=reach).map(|d| x((b as i32 + d).clamp(0, BANDS as i32 - 1) as usize)).sum::<f32>() / THROAT_SMOOTH as f32)
        };
        let (theirs, own) = (smooth(&|b| f32::from(tone[b])), smooth(&|b| self.own[b]));
        let miss = |r: f32| {
            let from = self.places(r);
            let off: Vec<f32> = within.iter().map(|&b| theirs[b] - between(&own, from[b])).collect();
            let mean = off.iter().sum::<f32>() / off.len().max(1) as f32;
            (off.iter().map(|o| (o - mean).powi(2)).sum::<f32>() / off.len().max(1) as f32).sqrt() + THROAT_COST_DB * r.log2().abs()
        };
        let most = THROAT_MOST.log2();
        let ratios = (-THROAT_STEPS..=THROAT_STEPS).map(|i| 2f32.powf(most * i as f32 / THROAT_STEPS as f32));
        ratios.map(|r| (miss(r), r)).min_by(|a, b| a.0.total_cmp(&b.0)).map_or(1.0, |(_, r)| r)
    }

    /// How it stands after the last hop. `hears` is whether the microphone gives anything.
    pub fn look(&self, hears: bool) -> VocoderLook {
        const EACH: usize = BANDS / 12;
        let power: [f32; 12] = std::array::from_fn(|i| self.held[i * EACH..][..EACH].iter().map(|v| v * v).sum());
        let most = power.iter().copied().fold(1e-18, f32::max);
        VocoderLook {
            bands: power.map(|p| (1.0 + (10.0 * (p / most).max(1e-18).log10() + self.said_db) / LOOK_DB).clamp(0.0, 1.0)),
            gate: self.open,
            level: hears.then_some(self.level_db),
            loud: self.loud_db,
            out: self.out_db,
        }
    }

    /// `level_db` a hop on, with a hop of `x`.
    fn heard_level(&self, level_db: f32, x: &[f32]) -> f32 {
        let now = db((x.iter().map(|x| x * x).sum::<f32>() / x.len().max(1) as f32).sqrt());
        // Up at once: a word's first hop already counts in full.
        // Down no faster than the bands fall, or a smeared word would be shut off.
        let ease = 1.0 - (-self.hop_s / (0.06 + self.who.smear_ms * 0.002)).exp();
        (level_db + ease * (now - level_db)).max(now)
    }

    /// The gain that brings the voice's loud level to [`LOUD_DBFS`], shut when it is far under it.
    fn follow(&mut self, voice: &[f32]) -> f32 {
        let ease = |tau: f32| 1.0 - (-self.hop_s / tau).exp();
        self.level_db = self.heard_level(self.level_db, voice);
        // Up to a loud word within its first tenth, down only over a long quiet.
        // It stays through a silence, or the room would be turned up to a voice's level.
        if self.level_db > self.loud_db - SPEECH_DB {
            self.loud_db += ease(if self.level_db > self.loud_db { 0.05 } else { 30.0 }) * (self.level_db.max(-50.0) - self.loud_db);
        }
        self.open = ((self.level_db - self.loud_db - GATE_DB[0]) / (GATE_DB[1] - GATE_DB[0])).clamp(0.0, 1.0);
        // The loud level is still being found on a first word, and that word is held under a ceiling.
        self.open * gain((LOUD_DBFS - self.loud_db).min(MOST_GAIN_DB).min(LOUD_DBFS + HEADROOM_DB - self.level_db))
    }

    /// How much of each band's power is in the output: its width, and over 3 kHz the voice's own sound as well.
    fn heard(&self) -> [f32; BANDS] {
        std::array::from_fn(|b| {
            let own = self.hiss[self.bands[b].first + self.bands[b].weights.len() / 2] * self.who.consonants * self.consonant_mix;
            self.widths[b] * (1.0 + own * own)
        })
    }

    /// Follow the voice's average tone, and move each band's gain toward the tone asked for. The
    /// average is kept with no tone asked for too, so one picked mid-run is right at once.
    fn tone(&mut self, levels: &[(f32, f32); BANDS]) {
        if self.level_db > self.loud_db - SPEECH_DB {
            self.own_s = (self.own_s + self.hop_s).min(TONE_MEMORY_S);
            let part = self.hop_s / self.own_s;
            for ((own, power), l) in self.own.iter_mut().zip(&mut self.own_power).zip(levels) {
                *own += part * (db(l.0) - *own);
                *power += part * (l.0 * l.0 - *power);
            }
        }
        self.next_fit_s -= self.hop_s;
        if self.next_fit_s <= 0.0 || self.who.like != self.fitted {
            self.next_fit_s = THROAT_EVERY_S;
            // A voice just met has an average of one vowel, which fits any throat.
            if self.who.like.is_none() || self.own_s > THROAT_AFTER_S {
                self.fitted = self.who.like;
                self.throat_to = self.who.like.map_or(0.0, |(tone, by)| self.throat_of(&tone).log2() * by);
            }
        }
        if self.throat != self.throat_to {
            self.throat += (1.0 - (-self.hop_s / THROAT_EASE_S).exp()) * (self.throat_to - self.throat);
            if (self.throat - self.throat_to).abs() < 1e-4 {
                self.throat = self.throat_to;
            }
            self.mouth = self.places(2f32.powf(self.throat));
        }
        let mut want = [0.0; BANDS];
        if let Some((tone, by)) = self.who.like.filter(|_| self.own_s > 0.0) {
            want = std::array::from_fn(|b| f32::from(tone[b]) - between(&self.own, self.mouth[b]));
            let mut sorted = want;
            sorted.sort_by(f32::total_cmp);
            let middle = sorted[BANDS / 2];
            let sure = by * self.own_s / (self.own_s + TONE_HALF_S);
            // As loud after as before: the recording gives the tone, not the level.
            want = want.map(|w| (w - middle).clamp(-MOST_TONE_DB, MOST_TONE_DB) * sure);
            let heard = self.heard();
            let before = heard.iter().zip(&self.own_power).map(|(h, p)| h * p).sum::<f32>();
            let after = (0..BANDS).map(|b| heard[b] * between(&self.own_power, self.mouth[b]) * 10f32.powf(want[b] / 10.0)).sum::<f32>();
            let louder = 10.0 * (after / before.max(1e-20)).max(1e-9).log10();
            want = want.map(|w| w - louder);
        }
        let ease = 1.0 - (-self.hop_s / TONE_EASE_S).exp();
        for (now, want) in self.toward.iter_mut().zip(want) {
            *now += ease * (want - *now);
        }
    }

    /// Take [`hop`](Self::hop) samples of each and write as many of the result to `out`. A sample no
    /// input gives reads as silence: the levels and the voice's average would keep it.
    pub fn process(&mut self, voice: &[f32], synth: &[f32], out: &mut [f32]) {
        let (n, hop) = (self.n, self.hop);
        let ((voice, _), (synth, _)) = (plausible_samples(voice), plausible_samples(synth));
        let (voice, synth) = (&*voice, &*synth);
        for (held, new) in [(&mut self.voice, voice), (&mut self.synth, synth)] {
            held.copy_within(hop.., 0);
            held[n - hop..].copy_from_slice(new);
        }
        let level = self.follow(voice);
        // Two real signals in one transform: the voice as the real part, the synth as the imaginary.
        for (z, ((v, s), w)) in self.spectrum.iter_mut().zip(self.voice.iter().zip(&self.synth).zip(&self.window)) {
            *z = Complex32::new(v * w, s * w);
        }
        self.forward.process_with_scratch(&mut self.spectrum, &mut self.scratch);
        let split = |z: &[Complex32], k: usize| {
            let (a, b) = (z[k], z[(n - k) % n].conj());
            ((a + b) * 0.5, (a - b) * Complex32::new(0.0, -0.5))
        };
        self.shape.fill(0.0);
        let mut peak = self.carrier_peak * (-self.hop_s).exp();
        let mut levels = [(0.0f32, 0.0f32); BANDS];
        for (b, l) in self.bands.iter().zip(&mut levels) {
            let (mut v, mut s, mut sum) = (0.0, 0.0, 0.0);
            for (k, w) in (b.first..).zip(&b.weights) {
                let (x, y) = split(&self.spectrum, k);
                v += w * x.norm_sqr();
                s += w * y.norm_sqr();
                sum += w;
            }
            *l = ((v / sum).sqrt(), (s / sum).sqrt());
            peak = peak.max(l.1);
        }
        self.carrier_peak = peak;
        let consonants = if self.blend == VoiceBlend::SynthOnly { 0. } else { 1. };
        let step = self.hop_s / 0.025;
        self.consonant_mix += (consonants - self.consonant_mix).clamp(-step, step);
        self.tone(&levels);
        let up = self.toward.map(gain);
        let heard = self.heard();
        let power = |levels: &[(f32, f32); BANDS]| heard.iter().zip(levels).map(|(h, l)| h * l.0 * l.0).sum::<f32>();
        let before = power(&levels);
        if self.throat != 0.0 {
            let own = levels.map(|l| l.0);
            for (l, &from) in levels.iter_mut().zip(&self.mouth) {
                l.0 = between_db(&own, from);
            }
        }
        for (l, up) in levels.iter_mut().zip(up) {
            l.0 *= up;
        }
        let after = power(&levels);
        // Held to a loud word's level and not over it: an "s" is noise, with higher peaks than a vowel.
        let rise = 10.0 * (after.max(1e-20) / before.max(1e-20)).log10();
        let over = (self.level_db + db(level) + rise - LOUD_DBFS).min(rise);
        self.over_db = over.max(self.over_db * (-self.hop_s / TONE_EASE_S).exp()).max(0.0);
        let level = level * gain(-self.over_db);
        self.said_db = self.level_db + rise + db(level) - LOUD_DBFS;
        let floor = (peak * gain(-CARRIER_FLOOR_DB)).max(1e-6 * n as f32);
        let fall = if self.who.smear_ms > 0.0 { (-self.hop_s * 1000.0 / self.who.smear_ms).exp() } else { 0.0 };
        let said = levels.map(|l| l.0);
        for (held, &from) in self.held.iter_mut().zip(&self.from) {
            *held = between_db(&said, from).max(*held * fall);
        }
        for ((b, v), (_, s)) in self.bands.iter().zip(&self.held).zip(&levels) {
            for (g, w) in self.shape[b.first..].iter_mut().zip(&b.weights) {
                *g += w * v / s.max(floor);
            }
        }
        // The voice's own sound takes the same gains, spread over the bins by the bands' weights.
        self.through.fill(0.0);
        for (b, up) in self.bands.iter().zip(up) {
            for (g, w) in self.through[b.first..].iter_mut().zip(&b.weights) {
                *g += w * up;
            }
        }
        // Ramp over 25 ms. Both paths share this FFT, window and limiter.
        // A packed FFT can leave a tiny voice residual in the carrier bins.
        let silent_carrier = self.consonant_mix == 0. && self.synth.iter().all(|&x| x == 0.);
        let target = if self.blend == VoiceBlend::Speech { 0.68 } else { 0. };
        let step = 0.68 * self.hop_s / 0.025;
        self.speech_mix += (target-self.speech_mix).clamp(-step,step);
        let color = if self.detail_target && self.blend == VoiceBlend::SynthOnly {
            self.color
        } else {
            VoiceColor::default()
        };
        // At the character end leave the spectral movement to the 48-band voice.
        let detail = if self.detail_target { 1. - f32::from(color.character)/100. } else { 0. };
        let step = self.hop_s / 0.025;
        for (current, db) in self.shelf_gain.iter_mut().zip([color.bass_db,color.treble_db]) {
            *current += (gain(f32::from(db)) - *current).clamp(-step,step);
        }
        self.detail_mix += (detail - self.detail_mix).clamp(-step, step);
        let puppet = if self.blend == VoiceBlend::SynthOnly { 1. } else { 0. };
        self.puppet_mix += (puppet - self.puppet_mix).clamp(-step, step);
        // Put the result back as a real signal: each bin and its mirror.
        for k in 0..=n / 2 {
            let (v, s) = split(&self.spectrum, k);
            let s = if silent_carrier { Complex32::default() } else { s };
            // Over the top band the voice goes through as it is.
            let own = if self.cover[k] > 1e-3 { self.through[k] / self.cover[k] } else { 1.0 };
            let y = s * (self.shape[k] / self.cover[k].max(1e-3)) + v * (self.hiss[k] * self.who.consonants * self.consonant_mix * own);
            // Keep the carrier phase and cap gain in weak bins. Crossfade back to
            // the character's ordinary bass and high consonants at the band edges.
            let band = self.speech_band[k] + self.puppet_mix * (self.puppet_band[k] - self.speech_band[k]);
            let amount = band * self.detail_mix;
            let y = if amount > 0. {
                let fine = s * (v.norm() / s.norm().max(floor * 0.1));
                y * (1. - amount) + fine * amount
            } else { y };
            let y = y * (1. + self.detail_mix * (self.presence[k] - 1.));
            let [lo,hi] = self.shelves[k];
            let y = y * (1. + lo*(self.shelf_gain[0]-1.) + hi*(self.shelf_gain[1]-1.));
            let blend = self.speech_band[k] * self.speech_mix;
            let y = if blend == 0. { y } else { y * (1.-blend) + v * blend };
            // Bins k and n-k are read together, so both are written together.
            self.spectrum[k] = y;
            if k > 0 && k < n / 2 {
                self.spectrum[n - k] = y.conj();
            }
        }
        self.inverse.process_with_scratch(&mut self.spectrum, &mut self.scratch);
        let scale = 2.0 / (n * OVERLAP) as f32;
        let short = self.back.len();
        for (t, (z, w)) in self.tail.iter_mut().zip(self.spectrum[n - short..].iter().zip(&self.back)) {
            *t += z.re * w * scale * level;
        }
        for (o, t) in out.iter_mut().zip(&self.tail) {
            *o = soft(*t);
        }
        self.out_db = self.heard_level(self.out_db + LOUD_DBFS, out) - LOUD_DBFS;
        self.tail.copy_within(hop.., 0);
        self.tail[short - hop..].fill(0.0);
    }
}

/// The live worker's initial state before its first hop.
fn live_carrier(sr: u32) -> Vocoder {
    // The normal crossfade would admit microphone consonants in the first
    // 25 ms. Start closed even before the first control sample arrives.
    let mut v = Vocoder::new(sr);
    v.set_voice_blend(VoiceBlend::SynthOnly);
    v.consonant_mix = 0.;
    v
}

/// Straight up to 0.7, then bent over so it never passes 0.98.
fn soft(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.7 { x } else { x.signum() * (0.7 + 0.28 * ((a - 0.7) / 0.28).tanh()) }
}

/// A whole take at once, as the live run would have made it, lined up with what went in.
pub fn vocode(voice: &[f32], synth: &[f32], sample_rate: u32) -> Vec<f32> {
    vocode_speech(voice, synth, sample_rate, false)
}

/// Process a recorded voice and recorded carrier with the live speech setting.
pub fn vocode_speech(voice: &[f32], synth: &[f32], sample_rate: u32, focus: bool) -> Vec<f32> {
    vocode_options(voice, synth, sample_rate, focus, false)
}

/// Same signal path as the two independent live controls, aligned to the input.
pub fn vocode_options(voice: &[f32], synth: &[f32], sample_rate: u32, focus: bool, detail: bool) -> Vec<f32> {
    let mut v = Vocoder::new(sample_rate);
    v.set_detail(detail);
    v.set_speech_focus(focus);
    render_aligned(v,voice,synth)
}

/// An offline performance starts with both direct microphone paths closed.
pub fn vocode_puppet(voice: &[f32], synth: &[f32], sample_rate: u32, color: VoiceColor) -> Vec<f32> {
    let mut v = Vocoder::new(sample_rate);
    let control = VoiceBlendControl::default();
    control.set_color(color);
    v.color = control.color();
    v.set_detail(true);
    v.set_voice_blend(VoiceBlend::SynthOnly);
    v.consonant_mix = 0.;
    render_aligned(v,voice,synth)
}

fn render_aligned(mut v: Vocoder, voice: &[f32], synth: &[f32]) -> Vec<f32> {
    let (hop, delay, len) = (v.hop(), v.delay(), voice.len().min(synth.len()));
    let mut out = Vec::with_capacity(len + delay + hop);
    let (mut a, mut b, mut y) = (vec![0.0; hop], vec![0.0; hop], vec![0.0; hop]);
    let mut from = 0;
    while out.len() < len + delay {
        for (to, x) in [(&mut a, voice), (&mut b, synth)] {
            for (i, t) in to.iter_mut().enumerate() {
                *t = x[..len].get(from + i).copied().unwrap_or(0.0);
            }
        }
        v.process(&a, &b, &mut y);
        out.extend_from_slice(&y);
        from += hop;
    }
    out.drain(..delay);
    out.truncate(len);
    out
}

/// Per-run maxima, measured on the processing thread, and its mic feed counters.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VocoderTiming {
    pub max_wait_us: u64,
    pub max_work_us: u64,
    pub max_backlog_us: u64,
    pub mic_underruns: u64,
    pub mic_resyncs: u64,
    pub paired_hops: u64,
}

#[derive(Default)]
struct Timing {
    wait: AtomicU64,
    work: AtomicU64,
    backlog: AtomicU64,
    mic: Counters,
    paired_lag: OnceLock<u64>,
    paired: AtomicU64,
    missing: AtomicU64,
}

/// The vocoder playing live.
pub struct VocoderRun {
    /// The loop bus can outlive this run, even when every setting matches.
    pub(crate) review_id: u64,
    synth: Arc<HubInput>,
    voice: Arc<HubInput>,
    output: Arc<HubInput>,
    /// The synth's sample less the output's, for one moment of the sound.
    shift: Arc<AtomicI64>,
    stop: Arc<AtomicBool>,
    speech: Arc<VoiceBlendControl>,
    detail: Arc<AtomicBool>,
    timing: Arc<Timing>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// What [`VocoderRun::output`] is called where a device name goes.
pub const OUTPUT_NAME: &str = "Vocoder";

/// Selected controls for an attached vocoder. Audio follows the selection
/// after the blend ramp and output buffering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct VocoderMix {
    #[serde(skip_serializing_if = "VoiceColor::neutral")]
    pub color: VoiceColor,
    pub blend: VoiceBlend,
    pub fine_articulation: bool,
}

impl VocoderRun {
    /// A run can keep reading its own saved voice after Mic changes back.
    pub(crate) fn replays_voice(&self) -> bool {
        self.voice.replay
    }

    pub(crate) fn mix(&self) -> VocoderMix {
        let blend = self.speech.get();
        let fine_articulation = self.detail.load(Ordering::Relaxed);
        let color = if blend == VoiceBlend::SynthOnly && fine_articulation { self.speech.color() } else { VoiceColor::default() };
        VocoderMix { blend, fine_articulation, color }
    }

    pub fn timing(&self) -> VocoderTiming {
        let (mic_underruns, mic_resyncs) = self.timing.mic.feed_counts();
        VocoderTiming {
            max_wait_us: self.timing.wait.load(Ordering::Relaxed),
            max_work_us: self.timing.work.load(Ordering::Relaxed),
            max_backlog_us: self.timing.backlog.load(Ordering::Relaxed),
            paired_hops: self.timing.paired.load(Ordering::Relaxed),
            mic_underruns: mic_underruns + self.timing.missing.load(Ordering::Relaxed),
            mic_resyncs,
        }
    }

    /// `who` is read at every hop, so another mouth is taken while it plays. What it does is told to
    /// `looks` until it ends.
    pub fn start(synth: Arc<HubInput>, voice: Arc<HubInput>, who: Arc<Mutex<Shape>>, looks: &Arc<LookCell<VocoderLook>>) -> Result<Arc<Self>, String> {
        let (output, writer) = HubInput::synthetic(OUTPUT_NAME, 0, synth.sample_rate);
        let stop = Arc::new(AtomicBool::new(false));
        let shift = Arc::new(AtomicI64::new(0));
        let timing = Arc::new(Timing::default());
        let detail = Arc::new(AtomicBool::new(false));
        let speech = Arc::new(VoiceBlendControl::default());
        let thread = {
            let (synth, voice, output, stop, shift) = (synth.clone(), voice.clone(), output.clone(), stop.clone(), shift.clone());
            // Read here, so what arrives while the thread starts is played too.
            let from = synth.written();
            let looks = looks.writer();
            let speech = speech.clone();
            let detail = detail.clone();
            let timing = timing.clone();
            std::thread::Builder::new()
                .name("ps3300-vocoder".into())
                .spawn(move || {
                    run(&synth, &voice, from, Out { writer, shift: &shift, looks, speech: &speech, detail: &detail, timing: &timing }, &stop, &who);
                    output.close();
                })
                .map_err(|e| format!("cannot start the vocoder: {e}"))?
        };
        static NEXT_RUN: AtomicU64 = AtomicU64::new(1);
        let review_id = NEXT_RUN.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(Self { review_id, synth, voice, output, shift, stop, speech, detail, timing, thread: Mutex::new(Some(thread)) }))
    }

    /// How far on the synth input's sample count is from the output's, for one moment of the sound.
    pub(crate) fn shift(&self) -> i64 {
        self.shift.load(Ordering::Acquire)
    }

    /// The synth's input it reads.
    pub fn synth(&self) -> &Arc<HubInput> {
        &self.synth
    }

    /// The result, read like any input.
    pub fn output(&self) -> &Arc<HubInput> {
        &self.output
    }

    /// Its sound over `stretch`, cut from this run's own synth input: as long as the synth's side of
    /// it, silent before the run began and after it ended. Laid by the count of samples and not by
    /// when they were made, so neither the vocoder's own delay nor a thread that ran late moves it.
    /// The voice in it lies as its feed gave it, some milliseconds off and moving, which nothing here
    /// takes off. A run that fell the whole ring behind left out what it missed, and what it made
    /// before that is laid too late; that is over a rewind old by then.
    pub fn beside(&self, stretch: &Stretch) -> Vec<f32> {
        let n = stretch.synth.len() as u64;
        self.output.padded(stretch.synth_to as i64 - self.shift() - n as i64, n)
    }

    /// Whether its thread still runs.
    pub fn runs(&self) -> bool {
        lock(&self.thread).as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Whether it runs, and on exactly these inputs.
    pub fn reads(&self, synth: &Arc<HubInput>, voice: &Arc<HubInput>) -> bool {
        self.runs() && Arc::ptr_eq(synth, &self.synth) && Arc::ptr_eq(voice, &self.voice)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            let _ = h.join();
        }
    }
}

impl Drop for VocoderRun {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where a run's sound goes, with its place beside the synth's, and what it tells of itself.
struct Out<'a> {
    writer: Writer,
    shift: &'a AtomicI64,
    speech: &'a VoiceBlendControl,
    detail: &'a AtomicBool,
    timing: &'a Timing,
    looks: LookWriter<VocoderLook>,
}

/// A late worker processes several synth blocks in a burst. Read the corresponding
/// microphone history, not the newest voice for each block. Leave two input
/// callbacks of headroom for the other channel to arrive on this interface.
fn paired_mic(synth: &HubInput, mic: &HubInput, first: u64, out: &mut Vec<f32>, timing: &Timing) -> bool {
    if synth.sample_rate != mic.sample_rate || synth.device != mic.device {
        return false;
    }
    let Some(index) = synth.stream_time_of(first).and_then(|t| mic.stream_index_at(t)) else {
        return false;
    };
    // Hold the delay for this run. Recomputing it from a moving average
    // repeats or skips samples whenever the callback size changes.
    let lag = *timing.paired_lag.get_or_init(|| {
        let stats = mic.stats();
        let block = stats.samples_written.checked_div(stats.callbacks).unwrap_or(0);
        (2 * block).min(u64::from(mic.sample_rate) / 50)
    });
    let n = out.len();
    out.clear();
    let from = index.saturating_sub_unsigned(lag);
    if from < 0 || mic.read_into(from as u64, from as u64 + n as u64, out).is_err() || out.len() != n {
        timing.missing.fetch_add(1, Ordering::Relaxed);
        out.resize(n, 0.);
    }
    timing.paired.fetch_add(1, Ordering::Relaxed);
    true
}

struct WakeVocoder(std::thread::Thread);

impl std::task::Wake for WakeVocoder {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn run(synth: &Arc<HubInput>, voice: &Arc<HubInput>, mut done: u64, to: Out<'_>, stop: &AtomicBool, who: &Mutex<Shape>) {
    let Out { mut writer, shift, looks, speech, detail, timing } = to;
    let mut vocoder = live_carrier(synth.sample_rate);
    let mut out_samples = 0;
    // Hops since it last told how it stands, and how many there are between.
    let (mut untold, tell) = (0, (LOOK_EVERY_S / vocoder.hop_s).round().max(1.0) as u32);
    let mut told = None;
    let hop = vocoder.hop();
    let wake = std::task::Waker::from(Arc::new(WakeVocoder(std::thread::current())));
    let mut mouth = RateFeed::for_vocoder(voice.clone(), synth.sample_rate);
    let (mut c, mut m, mut out) = (Vec::with_capacity(hop), vec![0.0; hop], vec![0.0; hop]);
    // The synth's input paces it: a hop out for every hop in.
    while !stop.load(Ordering::SeqCst) && synth.is_open() {
        let next = done + hop as u64;
        let written = synth.written();
        let start = std::time::Instant::now();
        if written < next {
            synth.wait_for_vocoder(next, &wake);
            timing.wait.fetch_max(start.elapsed().as_micros() as u64, Ordering::Relaxed);
            continue;
        }
        c.clear();
        timing.backlog.fetch_max((written - next).saturating_mul(1_000_000) / u64::from(synth.sample_rate.max(1)), Ordering::Relaxed);
        if synth.read_into(done, next, &mut c).is_err() {
            // A minute behind, as after the computer slept.
            done = synth.written();
            continue;
        }
        done = next;
        let now = *lock(who);
        if told != Some(now) {
            told = Some(now);
            vocoder.speak_as(now);
        }
        if !paired_mic(synth, voice, next - hop as u64, &mut m, timing) {
            mouth.pull(&mut m, &timing.mic);
        }
        vocoder.set_detail(detail.load(Ordering::Relaxed));
        vocoder.set_voice_blend(speech.get());
        vocoder.color = speech.color();
        vocoder.process(&m, &c, &mut out);
        out_samples += hop as i64;
        // Before the push, so a reader that finds the samples finds where they belong.
        shift.store(done as i64 - out_samples - vocoder.delay() as i64, Ordering::Release);
        writer.push(&out);
        timing.work.fetch_max(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        untold += 1;
        if untold >= tell {
            untold = 0;
            looks.write(|| Some(vocoder.look(voice.since_last_buffer().is_some_and(|since| since <= STALL_AFTER))));
        }
    }
}

/// Local playback observed by the Vocoder watcher, independent of Call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorState {
    #[default]
    Stopped,
    Starting,
    Off,
    Unavailable,
    Opening,
    Failed,
    Waiting,
    Stalled,
    Active,
    Fallback,
}

/// The last choice checked and the callback we can confirm now.
/// A fresh callback does not establish that the player heard anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct VocoderMonitor {
    pub state: MonitorState,
    /// None for the system default or when no local output was requested.
    pub requested: Option<String>,
    /// The resolved target, including an attempt that failed or is still opening.
    pub target: Option<String>,
    pub active: Option<String>,
    pub problem: Option<String>,
}

#[derive(Default)]
struct Monitor {
    output: Option<Arc<CallOutput>>,
    report: VocoderMonitor,
    /// A saved choice, even when a second save restores its previous value.
    revision: u64,
    /// Successful opens in order. Repeated opens of the same device count once.
    opened: Vec<String>,
}

impl Monitor {
    fn mute(&self) {
        if let Some(o) = &self.output { o.levels().set(0., 0.); }
    }

    fn read(&self) -> VocoderMonitor {
        let mut report = self.report.clone();
        // A muted stream may keep issuing callbacks until the watcher
        // closes it or confirms the new selection can use it.
        if matches!(report.state, MonitorState::Starting | MonitorState::Off) { return report; }
        if let Some(o) = &self.output {
            report.state = if o.is_live() {
                report.active = Some(o.device.clone());
                if report.requested.as_ref().is_some_and(|name| *name != o.device) {
                    MonitorState::Fallback
                } else {
                    MonitorState::Active
                }
            } else if o.since_last_callback().is_some() {
                MonitorState::Stalled
            } else {
                MonitorState::Waiting
            };
        }
        report
    }
}

/// The hub's vocoder while a mode that uses one runs.
#[derive(Default)]
pub(crate) struct VocoderSlot {
    /// The run, kept after it stops so the rewind still holds it.
    run: Mutex<Option<Arc<VocoderRun>>>,
    monitor: Mutex<Monitor>,
    /// The mouth the run is to have now.
    who: Arc<Mutex<Shape>>,
    /// What the run tells of itself, whichever run it is.
    looks: Arc<LookCell<VocoderLook>>,
    /// Raised by every start and stop, so the watcher of an older one ends.
    pub(crate) generation: Arc<AtomicU64>,
    /// What last kept it from sounding, logged once.
    problem: Mutex<Option<String>>,
    /// Whether a run that had made sound was replaced since the last start.
    began_again: AtomicBool,
}

/// Where the vocoder is heard on this computer, and whether it is. The watcher asks at every look.
pub struct Hear {
    pub devices: Arc<CallDevices>,
    pub on: Box<dyn Fn() -> bool + Send + Sync>,
    /// The output picked by name; `None`, or one that is not there, is the one macOS uses.
    pub output: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

impl Hear {
    /// On the output macOS uses.
    pub fn plain(devices: Arc<CallDevices>, on: bool) -> Self {
        Self { devices, on: Box::new(move || on), output: Box::new(|| None) }
    }

    /// The output to play on now: the one picked while it is there, else the one macOS uses; never
    /// PS-3300 Call.
    pub fn device(&self) -> Option<String> {
        self.resolve((self.output)())
    }

    /// Resolve this choice once against the device list, without opening it.
    pub fn resolve(&self, requested: Option<String>) -> Option<String> {
        let picked = requested.and_then(|want| (self.devices.list)().into_iter().map(|d| d.name).find(|n| *n == want));
        picked.or_else(|| (self.devices.default)()).filter(|d| !d.contains(DEFAULT_DEVICE))
    }

    fn monitor_route(&self) -> (bool, Option<String>, Option<String>) {
        let enabled = (self.on)();
        let requested = enabled.then(|| (self.output)()).flatten();
        let target = enabled.then(|| self.resolve(requested.clone())).flatten();
        (enabled, requested, target)
    }
}

/// The vocoder runs on the hub while this is held.
pub struct VocoderOn {
    hub: Arc<AudioHub>,
    generation: u64,
}

impl VocoderOn {
    /// The run it has now, or its last one, which holds its sound after it ends too; `None` when
    /// none started.
    pub fn run(&self) -> Option<Arc<VocoderRun>> {
        lock(&self.hub.vocoder.run).clone()
    }

    /// Whether [`run`](Self::run) took over from one that had made sound, which is gone with it:
    /// the synth's input changed, or the thread failed.
    pub fn began_again(&self) -> bool {
        self.hub.vocoder.began_again.load(Ordering::SeqCst)
    }

    /// The local outputs opened during this run, in turn.
    pub fn outputs(&self) -> Vec<String> {
        self.local_monitor().map(|(opened, _)| opened).unwrap_or_default()
    }

    /// Keep the history and last callback together. A superseded job
    /// cannot take credit for a later job's output.
    pub fn local_monitor(&self) -> Option<(Vec<String>, VocoderMonitor)> {
        let monitor = lock(&self.hub.vocoder.monitor);
        (self.generation == self.hub.vocoder.generation.load(Ordering::SeqCst))
            .then(|| (monitor.opened.clone(), monitor.read()))
    }

    /// Speak with another mouth from now on.
    pub fn speak_as(&self, who: Shape) {
        self.hub.vocoder_speaks_as(who);
    }
}

impl Drop for VocoderOn {
    fn drop(&mut self) {
        self.hub.stop_vocoder(self.generation);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AudioHub {
    /// Lay the hub's microphone on its synth input until the result is dropped. Refused with
    /// either of the two not open. The output that plays it opens on the watcher's thread.
    pub fn start_vocoder(self: &Arc<Self>, hear: Hear) -> Result<VocoderOn, String> {
        self.start_vocoder_on(hear, None)
    }

    /// As [`AudioHub::start_vocoder`], on `own` in place of the microphone when given: a replayed
    /// voice is read to its end whatever takes the microphone's role meanwhile.
    pub fn start_vocoder_on(self: &Arc<Self>, hear: Hear, own: Option<Arc<HubInput>>) -> Result<VocoderOn, String> {
        let (synth, voice) = self.vocoder_inputs(own.as_ref());
        for (input, what) in [(synth, "synth"), (voice, "microphone")] {
            if input.is_none() {
                let why = format!("the vocoder needs the {what}'s audio input, and it is not open");
                tracing::warn!("vocoder refused: {why}");
                return Err(why);
            }
        }
        let generation = {
            // Publish the generation and its initial report together. A device
            // operation from the previous watcher may still be in flight.
            let mut monitor = lock(&self.vocoder.monitor);
            let generation = self.vocoder.generation.fetch_add(1, Ordering::SeqCst) + 1;
            monitor.mute();
            monitor.report = VocoderMonitor { state: MonitorState::Starting, ..Default::default() };
            *lock(&self.vocoder.problem) = None;
            monitor.opened.clear();
            generation
        };
        let on = VocoderOn { hub: self.clone(), generation };
        on.speak_as(Shape::default());
        self.keep_vocoder_running(generation, own.as_ref());
        // After it, since it may have put away the run of the start before.
        self.vocoder.began_again.store(false, Ordering::SeqCst);
        if hear.devices.watch {
            let hub = Arc::downgrade(self);
            std::thread::Builder::new()
                .name("ps3300-vocoder-watch".into())
                .spawn(move || {
                    while hub.upgrade().is_some_and(|hub| hub.look_at_vocoder(&hear, own.as_ref(), generation)) {
                        std::thread::sleep(WATCH_EVERY);
                    }
                })
                .map_err(|e| format!("cannot start the vocoder's watcher: {e}"))?;
        }
        Ok(on)
    }

    fn stop_vocoder(&self, generation: u64) {
        let heard = {
            let mut monitor = lock(&self.vocoder.monitor);
            if self.vocoder.generation.compare_exchange(generation, generation + 1, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                return;
            }
            monitor.mute();
            monitor.report = VocoderMonitor::default();
            monitor.output.take()
        };
        if let Some(o) = heard {
            o.close();
        }
        let slot = lock(&self.vocoder.run);
        if self.vocoder.generation.load(Ordering::SeqCst) != generation + 1 { return; }
        if let Some(r) = slot.as_ref() {
            r.stop();
        }
        tracing::info!("vocoder off");
    }

    /// The running vocoder speaks with another mouth from now on; the next start sets its own.
    pub fn vocoder_speaks_as(&self, who: Shape) {
        *lock(&self.vocoder.who) = who;
    }

    /// The vocoder as it runs, for as long as the result is held: a hundred records a second, and
    /// nothing while it does not run or an input it reads has stopped.
    pub fn vocoder_look(&self) -> LookWatch<VocoderLook> {
        self.vocoder.looks.watch()
    }

    /// The vocoder's sound, while it runs.
    pub fn vocoded(&self) -> Option<Arc<HubInput>> {
        lock(&self.vocoder.run).as_ref().map(|r| r.output().clone()).filter(|o| o.is_open())
    }

    /// The carrier of this exact output when its run reads a saved voice.
    /// The mic slot may change without replacing the current run.
    pub fn vocoder_replay_carrier(&self, output: &Arc<HubInput>) -> Option<Arc<HubInput>> {
        self.vocoder_run().filter(|v| Arc::ptr_eq(v.output(), output) && v.replays_voice())
            .map(|v| v.synth().clone())
    }

    /// The vocoder runs, and on a live voice or a synth input that is a microphone's.
    pub fn vocodes_a_live_voice(&self) -> bool {
        self.vocoder_run().is_some_and(|r| !r.replays_voice() || r.synth().was_microphone())
    }

    pub fn vocoder_detail(&self) -> Option<Arc<AtomicBool>> {
        self.vocoder_run().map(|r| r.detail.clone())
    }

    /// Both controls belong to one running effect, even if an input changes
    /// while a Stage button is being handled.
    pub fn vocoder_controls(&self) -> Option<(Arc<VoiceBlendControl>, Arc<AtomicBool>)> {
        self.vocoder_run().map(|r| (r.speech.clone(), r.detail.clone()))
    }

    /// Effective control targets whether or not the effect feeds Call.
    /// Do not report the last run kept for rewind after it stops.
    pub fn vocoder_mix(&self) -> Option<VocoderMix> {
        self.vocoder_run().map(|r| r.mix())
    }

    /// Each replacement input or new effect starts with the default blend.
    pub fn voice_blend(&self) -> Option<Arc<VoiceBlendControl>> {
        self.vocoder_run().map(|r|r.speech.clone())
    }

    /// The run itself, while it runs.
    pub(crate) fn vocoder_run(&self) -> Option<Arc<VocoderRun>> {
        lock(&self.vocoder.run).clone().filter(|r| r.output().is_open())
    }

    /// Keep the run slot stable through Call approval, even if initially empty.
    pub(crate) fn with_call_vocoder<T>(&self, approve: impl FnOnce(Option<&Arc<VocoderRun>>) -> T) -> T {
        let slot = lock(&self.vocoder.run);
        approve(slot.as_ref().filter(|r| r.output().is_open()))
    }

    /// The vocoder's sound when any of it is under a rewind old.
    pub fn vocoded_lately(&self) -> Option<Arc<HubInput>> {
        let o = lock(&self.vocoder.run).as_ref().map(|r| r.output().clone())?;
        o.since_last_buffer().is_some_and(|d| d < Duration::from_secs(u64::from(REWIND_SECONDS))).then_some(o)
    }

    /// No device lookup, stream open or retry on the caller's thread.
    pub fn vocoder_monitor(&self) -> VocoderMonitor {
        lock(&self.vocoder.monitor).read()
    }

    /// A change to local monitoring has been published. Silence the current
    /// stream and invalidate pending opens without waiting for a device.
    /// The watcher retains the run's history and can reuse a matching stream.
    pub fn invalidate_vocoder_monitor(&self, enabled: bool) {
        let mut monitor = lock(&self.vocoder.monitor);
        if monitor.report.state == MonitorState::Stopped { return; }
        monitor.revision = monitor.revision.wrapping_add(1);
        monitor.mute();
        let state = if enabled { MonitorState::Starting } else { MonitorState::Off };
        monitor.report = VocoderMonitor { state, ..Default::default() };
    }

    /// The computer's output with a recent callback.
    pub fn vocoder_heard_on(&self) -> Option<String> {
        self.vocoder_monitor().active
    }

    fn vocoder_problem(&self, generation: u64, why: Option<String>) {
        let mut now = lock(&self.vocoder.problem);
        if self.vocoder.generation.load(Ordering::SeqCst) != generation { return; }
        if *now != why {
            if let Some(w) = &why {
                tracing::warn!("vocoder: {w}");
            }
            *now = why;
        }
    }

    /// The synth's input and the voice's to read now, each only while open. The voice is `own`, or
    /// the hub's microphone.
    fn vocoder_inputs(&self, own: Option<&Arc<HubInput>>) -> (Option<Arc<HubInput>>, Option<Arc<HubInput>>) {
        let voice = own.cloned().or_else(|| self.input(Role::Mic));
        (self.input(Role::Synth).filter(|i| i.is_open()), voice.filter(|i| i.is_open()))
    }

    /// Start the run, or another when the inputs to read are not the ones it reads.
    fn keep_vocoder_running(&self, generation: u64, own: Option<&Arc<HubInput>>) {
        let mut slot = lock(&self.vocoder.run);
        if self.vocoder.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        let (Some(synth), Some(voice)) = self.vocoder_inputs(own) else {
            drop(slot);
            return self.vocoder_problem(generation, Some("silent until the synth's and the microphone's inputs are both open".into()));
        };
        // A run whose inputs are the same and whose thread has ended is replaced too.
        if slot.as_ref().is_some_and(|r| r.output().is_open() && r.reads(&synth, &voice)) {
            return;
        }
        if let Some(old) = slot.take() {
            old.stop();
            if old.output().written() > 0 {
                self.vocoder.began_again.store(true, Ordering::SeqCst);
            }
        }
        match VocoderRun::start(synth.clone(), voice.clone(), self.vocoder.who.clone(), &self.vocoder.looks) {
            Ok(r) => {
                tracing::info!("vocoder on: {} shaped by {} at {} Hz", synth.device, voice.device, synth.sample_rate);
                *slot = Some(r);
            }
            Err(e) => {
                drop(slot);
                self.vocoder_problem(generation, Some(e));
            }
        }
    }

    /// One look: the run on its inputs, and its sound on the output macOS uses. False once
    /// another start or a stop has come.
    fn look_at_vocoder(&self, hear: &Hear, own: Option<&Arc<HubInput>>, generation: u64) -> bool {
        let current = || self.vocoder.generation.load(Ordering::SeqCst) == generation;
        self.keep_vocoder_running(generation, own);
        let revision = lock(&self.vocoder.monitor).revision;
        let route = hear.monitor_route();
        let (enabled, requested, target) = route.clone();
        let want = self.vocoded().zip(target.clone());
        let old = {
            let mut monitor = lock(&self.vocoder.monitor);
            if !current() { return false; }
            if monitor.revision != revision { return true; }
            let mut report = VocoderMonitor { requested, target, ..Default::default() };
            if let (Some(o), Some((sound, device))) = (&monitor.output, &want)
                && o.device == *device && o.is_live() && o.plays(Some(sound), None)
            {
                // Selecting the default and falling back to it can share a stream.
                o.levels().set(0., 1.);
                if monitor.opened.is_empty() { monitor.opened.push(device.clone()); }
                report.state = MonitorState::Active;
                monitor.report = report;
                return true;
            }
            report.state = if !enabled {
                MonitorState::Off
            } else if want.is_none() {
                MonitorState::Unavailable
            } else {
                MonitorState::Opening
            };
            // Keep a refusal readable through retries for the same destination.
            let retry = monitor.report.state == MonitorState::Failed && report.state == MonitorState::Opening
                && monitor.report.requested == report.requested && monitor.report.target == report.target;
            if !retry { monitor.report = report; }
            monitor.mute();
            monitor.output.take()
        };
        // Never hold up a read, stop or replacement on a device operation.
        if let Some(o) = old { o.close(); }
        let Some((sound, device)) = want else { return current() };
        if !current() { return false; }
        // The real opener waits for a callback before returning. Keep every
        // buffer silent until the owner, settings and system route still agree.
        let opened = (hear.devices.open)(&device, sound, None, Levels::new(0., 0.));
        let checked = current().then(|| hear.monitor_route());
        let mut monitor = lock(&self.vocoder.monitor);
        if !current() || monitor.revision != revision || checked.as_ref() != Some(&route) {
            if current() && monitor.revision == revision {
                let state = if matches!(checked, Some((false, ..))) { MonitorState::Off } else { MonitorState::Starting };
                monitor.report = VocoderMonitor { state, ..Default::default() };
            }
            drop(monitor);
            if let Ok(o) = opened { o.close(); }
            return current();
        }
        match opened {
            Ok(o) => {
                tracing::info!("vocoder monitor opened on {device}");
                if monitor.opened.last() != Some(&device) {
                    monitor.opened.push(device);
                }
                o.levels().set(0., 1.);
                monitor.output = Some(o);
                monitor.report.state = MonitorState::Waiting;
                monitor.report.problem = None;
                self.vocoder_problem(generation, None);
            }
            Err(e) => {
                monitor.report.state = MonitorState::Failed;
                monitor.report.problem = Some(e.clone());
                self.vocoder_problem(generation, Some(format!("not heard on this computer: {e}")));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const SR: u32 = 48_000;

    #[test]
    fn call_approval_excludes_a_new_vocoder_even_on_an_empty_slot() {
        let hub = AudioHub::new();
        hub.with_call_vocoder(|run| {
            assert!(run.is_none());
            assert!(hub.vocoder.run.try_lock().is_err(), "a replacement can enter before approval");
        });
        assert!(hub.vocoder.run.try_lock().is_ok());
    }

    /// A saw-like chord, bright and steady.
    fn chord(sr: u32, seconds: f32) -> Vec<f32> {
        (0..(sr as f32 * seconds) as usize)
            .map(|i| {
                let t = i as f64 / f64::from(sr);
                let saw = |f: f64| ((t * f).fract() * 2.0 - 1.0) as f32;
                0.08 * (saw(110.0) + saw(164.8) + saw(220.5))
            })
            .collect()
    }

    /// Noise through one resonance at `hz(t)`, loud and quiet by `loud(t)`.
    fn mouth(sr: u32, seconds: f32, hz: impl Fn(f32) -> f32, loud: impl Fn(f32) -> f32) -> Vec<f32> {
        let (mut a, mut b, mut seed) = (0.0f32, 0.0f32, 1u32);
        (0..(sr as f32 * seconds) as usize)
            .map(|i| {
                let t = i as f32 / sr as f32;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let x = seed as f32 / u32::MAX as f32 - 0.5;
                let r = (-std::f32::consts::PI * 120.0 / sr as f32).exp();
                let y = (1.0 - r) * x + 2.0 * r * (std::f32::consts::TAU * hz(t) / sr as f32).cos() * a - r * r * b;
                (b, a) = (a, y);
                y * loud(t)
            })
            .collect()
    }

    /// Level of `x` within 110 Hz of `hz`, dB, every partial of the chord there counted.
    fn level_at(x: &[f32], sr: u32, hz: f32) -> f32 {
        let n = x.len();
        let mut z: Vec<Complex32> = x.iter().enumerate().map(|(i, v)| Complex32::new(v * (std::f32::consts::PI * i as f32 / n as f32).sin(), 0.0)).collect();
        FftPlanner::new().plan_fft_forward(n).process(&mut z);
        let bin = |f: f32| (f * n as f32 / sr as f32) as usize;
        10.0 * z[bin(hz - 110.0)..bin(hz + 110.0)].iter().map(|c| c.norm_sqr()).sum::<f32>().max(1e-20).log10()
    }

    /// The synth's chord takes the voice's resonance: 800 Hz for a second, then 2 kHz, at 48 and at
    /// 192 kHz, and the notes are the synth's.
    #[test]
    fn speech_focus_preserves_delay_silence_and_limits() {
        for sr in [48000,192000] {
            let mut v=Vocoder::new(sr);
            let delay=v.delay();
            let silence=vec![0.;v.hop()];
            let mut out=silence.clone();
            v.set_speech_focus(true);
            for _ in 0..24 {
                v.process(&silence,&silence,&mut out);
                assert!(out.iter().all(|x| *x==0.));
            }
            assert_eq!(v.delay(),delay);
            assert!((v.speech_mix-0.68).abs()<0.001);
            let mut impulse=silence.clone();
            impulse[0]=2.;
            let mut active=false;
            for _ in 0..8{
                v.process(&impulse,&silence,&mut out);
                assert!(out.iter().all(|x|x.abs()<=0.981));
                active |= out.iter().any(|x|x.abs()>1e-5);
            }
            assert!(active);
            v.set_speech_focus(false);
            for _ in 0..32{v.process(&silence,&silence,&mut out);}
            assert_eq!(v.speech_mix,0.);
            assert!(out.iter().all(|x|x.abs()<1e-6));
        }
    }

    #[test]
    fn delayed_worker_reads_consecutive_mic_history_on_the_same_clock() {
        let (synth, mut sw) = HubInput::synthetic("interface", 0, 48000);
        let (mic, mut mw) = HubInput::synthetic("interface", 1, 48000);
        let (other, _) = HubInput::synthetic("other", 0, 48000);
        let timing = Timing::default();
        let mut out = vec![0.; 48];
        assert!(!paired_mic(&synth, &mic, 0, &mut out, &timing));
        // The microphone opened 5 ms earlier. Simulate a stalled worker by
        // delivering the whole burst before asking for the first hop.
        for k in 0..50 {
            mw.push_on_clock(&[k as f32 / 100.; 48], Duration::from_millis(k));
            if k >= 5 { sw.push_on_clock(&[0.; 48], Duration::from_millis(k)); }
        }
        for hop in 0..40 {
            assert!(paired_mic(&synth, &mic, hop * 48, &mut out, &timing));
            assert_eq!(out, [(hop + 3) as f32 / 100.; 48]);
        }
        assert!(!paired_mic(&synth, &other, 0, &mut out, &timing));
        assert_eq!(timing.missing.load(Ordering::Relaxed), 0);
        assert!(paired_mic(&synth, &mic, 50 * 48, &mut out, &timing));
        assert_eq!(out, [0.; 48]);
        assert_eq!(timing.missing.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn performance_tone_uses_only_the_carrier_and_preserves_delay() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice/paired_A.wav");
        let (voice,sr) = crate::wav::read_mono(&path,None).unwrap();
        let carrier = chord(sr,0.5);
        let render = |color:VoiceColor, signal:&[f32]| {
            let mut v=Vocoder::new(sr);
            let delay=v.delay();
            v.set_voice_blend(VoiceBlend::SynthOnly);
            v.set_detail(true);
            v.color=color;
            let mut out=vec![0.;signal.len()];
            for ((m,c),y) in voice[6*sr as usize..].chunks_exact(v.hop()).zip(signal.chunks_exact(v.hop())).zip(out.chunks_exact_mut(v.hop())) {
                v.process(m,c,y);
            }
            assert_eq!(delay,v.delay());
            assert!(out.iter().all(|x|x.is_finite()));
            out.split_off(signal.len()/2)
        };
        let control = VoiceBlendControl::default();
        control.set_color(VoiceColor{bass_db:99,treble_db:-99,character:255});
        assert_eq!(control.color(),VoiceColor{bass_db:6,treble_db:-6,character:100});
        let neutral=render(VoiceColor::default(),&carrier);
        let silent = vec![0.;carrier.len()];
        let start = 6*sr as usize;
        assert!(vocode_puppet(&voice[start..],&silent,sr,control.color()).iter().all(|&x|x==0.));
        for color in [VoiceColor{bass_db:6,..Default::default()},VoiceColor{treble_db:6,..Default::default()},control.color()] {
            assert!(render(color,&vec![0.;carrier.len()]).iter().all(|&x|x==0.));
            assert!(render(color,&carrier).iter().zip(&neutral).any(|(a,b)|(a-b).abs()>1e-5),"{color:?}");
        }
    }

    #[test]
    fn synth_only_removes_both_mic_paths_after_the_fade() {
        use VoiceBlend::*;
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice/paired_A.wav");
        let (voice, sr) = crate::wav::read_mono(&path, None).unwrap();
        let carrier = chord(sr, 0.25);
        let silent = vec![0.; carrier.len()];
        let mut v = Vocoder::new(sr);
        let hop = v.hop();
        let mut out = vec![0.; hop];
        // The fixture starts its first vowel at 6 s and sibilant at 7.2 s.
        let mut peak = |blend, detail, start_ms, synth: &[f32]| {
            v.set_voice_blend(blend);
            v.set_detail(detail);
            let start = start_ms * sr as usize / 1000;
            let mut peak = 0.0_f32;
            for (i, block) in synth.chunks_exact(hop).enumerate() {
                let from = start + i * hop;
                v.process(&voice[from..from + hop], block, &mut out);
                if i * hop > synth.len() / 2 {
                    for x in &out { peak = peak.max(x.abs()); }
                }
            }
            peak
        };
        for detail in [false, true] {
            assert!(peak(Speech, detail, 6400, &silent) > 0.01);
            assert_eq!(peak(SynthOnly, detail, 6400, &silent), 0.);
            assert!(peak(SynthOnly, detail, 6400, &carrier) > 0.01);
            assert_eq!(peak(SynthOnly, detail, 7500, &silent), 0.);
            assert!(peak(Consonants, detail, 7500, &silent) > 0.01);
            assert_eq!(peak(SynthOnly, detail, 7500, &silent), 0.);
        }
    }

    #[test]
    fn variable_callback_sizes_keep_the_same_mic_delay() {
        let (synth, mut sw) = HubInput::synthetic("interface", 0, 48000);
        let (mic, mut mw) = HubInput::synthetic("interface", 1, 48000);
        let timing = Timing::default();
        let mut out = vec![0.; 48];
        // Consecutive frame IDs expose even a one-sample repeat or skip.
        let frames: Vec<_> = (0..480).map(|i| i as f32 / 512.).collect();
        let mut end = 0;
        for n in [48, 48, 48, 96, 24, 24, 96, 96] {
            let t = Duration::from_secs(1) + Duration::from_micros(end as u64 * 1000 / 48);
            mw.push_on_clock(&frames[end..end + n], t);
            sw.push_on_clock(&frames[end..end + n], t);
            let mut first = end / 48 * 48;
            end += n;
            while first + 48 <= end {
                if first >= 96 {
                    assert!(paired_mic(&synth, &mic, first as u64, &mut out, &timing));
                    assert_eq!(out, frames[first - 96..first - 48]);
                }
                first += 48;
            }
        }
        assert_eq!(timing.missing.load(Ordering::Relaxed), 0);
        assert_eq!(timing.paired.load(Ordering::Relaxed), 8);
    }

    #[test]
    fn live_carrier_never_leaks_the_first_consonant() {
        for sr in [SR, 192_000] {
            let mut v = live_carrier(sr);
            v.set_voice_blend(VoiceBlend::SynthOnly);
            let silent = vec![0.; v.hop()];
            let mut out = silent.clone();
            let hiss = mouth(sr, 0.12, |_| 5800., |_| 1.);
            for chunk in hiss.chunks_exact(v.hop()) {
                v.process(chunk, &silent, &mut out);
                assert!(out.iter().all(|&x| x == 0.), "leaked at {sr} Hz");
            }
        }
    }

    #[test]
    fn puppet_resolves_a_narrow_sibilant_without_a_mic_bypass() {
        for sr in [SR, 192_000] {
            let voice = mouth(sr, 0.4, |_| 5800., |_| 1.);
            let carrier = chord(sr, 0.4);
            let muted = vec![0.; carrier.len()];
            assert!(vocode_puppet(&voice, &muted, sr, VoiceColor::default()).iter().all(|&v| v == 0.));
            let out = vocode_puppet(&voice, &carrier, sr, VoiceColor::default());
            let body = &out[out.len()/4..];
            let contrast = level_at(body, sr, 5800.) - level_at(body, sr, 5400.);
            assert!(contrast > 7., "{sr} Hz, {contrast} dB");
        }
    }

    #[test]
    fn fine_articulation_needs_a_carrier_for_vowels() {
        for sr in [SR, 192_000] {
            let voice = mouth(sr, 0.5, |_| 800., |_| 1.);
            let synth = chord(sr, 0.5);
            let silent = vec![0.; synth.len()];
            let detail = vocode_options(&voice, &synth, sr, false, true);
            let absent = vocode_options(&voice, &silent, sr, false, true);
            assert!(detail.iter().all(|v| v.is_finite() && v.abs() <= 0.981));
            assert!(level_at(&detail, sr, 800.) > level_at(&absent, sr, 800.) + 25.);
            assert!(vocode_options(&silent, &synth, sr, false, true).iter().all(|v| *v == 0.));
            assert_ne!(detail, vocode(&voice, &synth, sr));
        }
    }

    #[test]
    fn the_synth_speaks_with_the_mouths_resonance() {
        for sr in [SR, 192_000] {
            let voice = mouth(sr, 2.0, |t| if t < 1.0 { 800.0 } else { 2000.0 }, |_| 1.0);
            let y = vocode(&voice, &chord(sr, 2.0), sr);
            let part = |a: f32, b: f32| &y[(a * sr as f32) as usize..(b * sr as f32) as usize];
            let (first, second) = (part(0.4, 0.9), part(1.4, 1.9));
            let tilt = |x: &[f32]| level_at(x, sr, 800.0) - level_at(x, sr, 2000.0);
            assert!(tilt(first) > 10.0 && tilt(second) < -10.0, "{sr}: {} and {} dB", tilt(first), tilt(second));
        }
    }

    /// Silence in is silence out, whichever of the two is silent; a quiet voice is brought up to a
    /// loud one's level, and nothing passes full scale.
    #[test]
    fn it_is_quiet_without_a_voice_and_even_with_one() {
        let rms = |x: &[f32]| db((x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt());
        let c = chord(SR, 3.0);
        let voice = |g: f32| mouth(SR, 3.0, |_| 700.0, move |t| if t < 2.0 { g } else { 0.0 });
        let (loud, soft) = (vocode(&voice(1.0), &c, SR), vocode(&voice(0.05), &c, SR));
        let sounding = |y: &[f32]| rms(&y[SR as usize..2 * SR as usize]);
        // 26 dB quieter going in.
        assert!((sounding(&loud) - sounding(&soft)).abs() < 6.0, "{} and {}", sounding(&loud), sounding(&soft));
        assert!(rms(&loud[(2.5 * SR as f32) as usize..]) < -80.0, "the chord alone is not heard");
        // A first word 24 dB over the level it starts from.
        let shout = vocode(&mouth(SR, 1.0, |_| 700.0, |t| if t < 0.5 { 0.0 } else { 6.0 }), &c, SR);
        let top = shout.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!(top < 0.7, "the first word peaks at {top}");
        let no_synth = vocode(&voice(1.0), &vec![0.0; c.len()], SR);
        assert!(sounding(&no_synth) < sounding(&loud) - 25.0, "{} with no synth", sounding(&no_synth));
    }

    /// A bigger mouth puts the same vowel lower and a smaller one higher, and a smear keeps it going
    /// after the voice has left it.
    #[test]
    fn another_mouth_moves_the_vowel() {
        let voice = mouth(SR, 1.5, |_| 1000.0, |t| if t < 1.0 { 1.0 } else { 0.0 });
        let as_who = |who: Shape| {
            let (mut v, c) = (Vocoder::new(SR), chord(SR, 1.5));
            v.speak_as(who);
            let mut y = vec![0.0; c.len() / v.hop() * v.hop()];
            for ((o, a), b) in y.chunks_exact_mut(v.hop()).zip(voice.chunks_exact(v.hop())).zip(c.chunks_exact(v.hop())) {
                v.process(a, b, o);
            }
            y
        };
        let part = |y: &[f32], a: f32, b: f32| y[(a * SR as f32) as usize..(b * SR as f32) as usize].to_vec();
        let loudest = |y: &[f32]| [700.0f32, 1000.0, 1400.0].into_iter().max_by(|a, b| level_at(y, SR, *a).total_cmp(&level_at(y, SR, *b))).unwrap();
        for (formant, hz) in [(0.7, 700.0), (1.0, 1000.0), (1.4, 1400.0)] {
            let y = as_who(Shape { formant, consonants: 0.0, ..Shape::default() });
            assert_eq!(loudest(&part(&y, 0.4, 0.9)), hz, "a mouth of {formant}");
        }
        // How far it has fallen a tenth of a second after the voice stops.
        let fallen = |smear_ms: f32| {
            let y = as_who(Shape { smear_ms, ..Shape::default() });
            level_at(&part(&y, 0.5, 0.56), SR, 1000.0) - level_at(&part(&y, 1.07, 1.13), SR, 1000.0)
        };
        assert!(fallen(200.0) < 15.0 && fallen(0.0) > 30.0, "{} and {} dB", fallen(200.0), fallen(0.0));
    }

    /// A recording's tone is taken on: the words keep their level and come out with the other
    /// voice's balance, half of it at half, from a recording at another rate and level too. One too
    /// short or silent is refused.
    #[test]
    fn it_takes_on_the_tone_of_a_recording() {
        // Vowels that move, as speech does, dull from one voice and bright from the other.
        let says = |sr: u32, by: f32, secs: f32| mouth(sr, secs, move |t| by * (500.0 + 900.0 * (0.5 + 0.5 * (9.0 * t).sin())), |_| 1.0);
        let (mine, quiet) = (says(SR, 1.0, 14.0), says(44_100, 2.0, 12.0).iter().map(|x| x * 0.1).collect::<Vec<_>>());
        let tone = tone_of(&quiet, 44_100).unwrap();
        let speak = |like| {
            let (mut v, c) = (Vocoder::new(SR), chord(SR, 14.0));
            v.speak_as(Shape { like, ..Shape::default() });
            let mut y = vec![0.0; c.len() / v.hop() * v.hop()];
            for ((o, a), b) in y.chunks_exact_mut(v.hop()).zip(mine.chunks_exact(v.hop())).zip(c.chunks_exact(v.hop())) {
                v.process(a, b, o);
            }
            y.split_off(4 * SR as usize)
        };
        // Over the bands both voices reach and the chord fills.
        let off = |y: &[f32]| {
            let d: Vec<f32> = tone_of(y, SR).unwrap()[10..36].iter().zip(&tone[10..36]).map(|(a, b)| f32::from(*a) - f32::from(*b)).collect();
            let mid = d.iter().sum::<f32>() / d.len() as f32;
            (d.iter().map(|d| (d - mid).powi(2)).sum::<f32>() / d.len() as f32).sqrt()
        };
        let (plain, half, full) = (speak(None), speak(Some((tone, 0.5))), speak(Some((tone, 1.0))));
        assert!(off(&full) < 0.5 * off(&plain) && off(&half) < 0.85 * off(&plain) && 1.3 * off(&full) < off(&half), "{} {} {} dB", off(&plain), off(&half), off(&full));
        // Half of it is half the gain: every other band 6 dB down, which says nothing of the throat.
        let own = tone_of(&mine, SR).unwrap();
        let comb: [i8; BANDS] = std::array::from_fn(|b| own[b] - 6 * (b % 2) as i8);
        let swing = |by: f32| {
            let (mut v, c) = (Vocoder::new(SR), chord(SR, 14.0));
            v.speak_as(Shape { like: Some((comb, by)), ..Shape::default() });
            let mut o = vec![0.0; v.hop()];
            for (a, b) in mine.chunks_exact(v.hop()).zip(c.chunks_exact(v.hop())) {
                v.process(a, b, &mut o);
            }
            v.toward[10..36].chunks(2).map(|two| two[0] - two[1]).sum::<f32>() / 13.0
        };
        let (some, all) = (swing(0.5), swing(1.0));
        assert!(all > 4.0 && (some / all - 0.5).abs() < 0.05, "{some} and {all} dB");
        let rms = |x: &[f32]| db((x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt());
        assert!((rms(&full) - rms(&plain)).abs() < 3.0, "{} and {} dB", rms(&full), rms(&plain));
        // The same voice from a file at half the rate reads the same tone, and not one an octave up.
        let (slow, same) = (tone_of(&says(24_000, 2.0, 12.0), 24_000).unwrap(), tone_of(&says(SR, 2.0, 12.0), SR).unwrap());
        let apart = (10..36).map(|b| (f32::from(slow[b]) - f32::from(same[b])).abs()).sum::<f32>() / 26.0;
        assert!(apart < 1.5, "{apart} dB");
        assert!(tone_of(&quiet[..44_100], 44_100).unwrap_err().contains("needs 5 s"));
        assert!(tone_of(&vec![0.0; 480_000], SR).unwrap_err().contains("silent") && tone_of(&[], SR).is_err());
    }

    /// A recording of a longer throat makes the mouth longer, half as much at half, and one of the
    /// speaker's own leaves it; with no recording asked for any more it goes back.
    #[test]
    fn it_takes_on_the_throat_of_a_recording() {
        let says = |by: f32| mouth(SR, 9.0, move |t| by * (900.0 + 500.0 * (9.0 * t).sin()), |_| 1.0);
        let (mine, c) = (says(1.0), chord(SR, 9.0));
        let after = |like: Option<([i8; BANDS], f32)>, then: Option<([i8; BANDS], f32)>| {
            let mut v = Vocoder::new(SR);
            let mut o = vec![0.0; v.hop()];
            let whole = c.len() / v.hop();
            for (i, (a, b)) in mine.chunks_exact(v.hop()).zip(c.chunks_exact(v.hop())).enumerate() {
                v.speak_as(Shape { like: if i < whole / 2 { like } else { then }, ..Shape::default() });
                v.process(a, b, &mut o);
            }
            2f32.powf(v.throat)
        };
        let of = |by: f32, pct: f32| Some((tone_of(&says(by), SR).unwrap(), pct));
        let (long, half, same) = (after(of(0.82, 1.0), of(0.82, 1.0)), after(of(0.82, 0.5), of(0.82, 0.5)), after(of(1.0, 1.0), of(1.0, 1.0)));
        assert!((long - 0.82).abs() < 0.04 && (half - 0.82f32.sqrt()).abs() < 0.03 && (same - 1.0).abs() < 0.02, "{long} {half} {same}");
        assert_eq!(after(of(0.82, 1.0), None), 1.0);
        // And it is heard: while the vowel stands highest, the mouth stands where the other voice's
        // does. Averaged, for the voices here are noise and share it moment by moment.
        let said = |x: &[f32], like| {
            let mut v = Vocoder::new(SR);
            v.speak_as(Shape { like, ..Shape::default() });
            let (mut o, mut sum, mut n) = (vec![0.0; v.hop()], [0.0; BANDS], 0.0);
            for (i, (a, b)) in x.chunks_exact(v.hop()).zip(c.chunks_exact(v.hop())).enumerate() {
                v.process(a, b, &mut o);
                let t = i as f32 * v.hop_s;
                if t > 5.0 && (9.0 * t).sin() > 0.8 {
                    n += 1.0;
                    sum.iter_mut().zip(&v.held).for_each(|(s, h)| *s += db(*h));
                }
            }
            sum.map(|s| s / n)
        };
        let theirs = said(&says(0.82), None);
        let gap = |x: [f32; BANDS]| {
            let d: Vec<f32> = (10..36).map(|b| x[b] - theirs[b]).collect();
            let mean = d.iter().sum::<f32>() / d.len() as f32;
            (d.iter().map(|d| (d - mean).powi(2)).sum::<f32>() / d.len() as f32).sqrt()
        };
        let (near, far) = (gap(said(&mine, of(0.82, 1.0))), gap(said(&mine, None)));
        assert!(near < 0.4 * far, "{near} and {far} dB");
    }

    /// A mouth's size on top of a recording's tone moves the whole of what is said, tone and all,
    /// to that size and keeps its level: what a size of 1 says in one band, a size of 0.8 says where
    /// that band lands. Seen failing with the size left out while a tone is on: 2.7 dB off at
    /// a size of 0.8.
    #[test]
    fn a_mouths_size_moves_a_recordings_tone_with_it() {
        let says = |by: f32| mouth(SR, 9.0, move |t| by * (900.0 + 500.0 * (9.0 * t).sin()), |_| 1.0);
        let (mine, c) = (says(1.0), chord(SR, 9.0));
        let like = Some((tone_of(&says(1.3), SR).unwrap(), 1.0));
        let said = |formant: f32| {
            let mut v = Vocoder::new(SR);
            v.speak_as(Shape { formant, like, ..Shape::default() });
            let (mut o, mut sum, mut n, mut power) = (vec![0.0; v.hop()], [0.0; BANDS], 0.0, 0.0);
            for (i, (a, b)) in mine.chunks_exact(v.hop()).zip(c.chunks_exact(v.hop())).enumerate() {
                v.process(a, b, &mut o);
                if i as f32 * v.hop_s > 5.0 {
                    n += 1.0;
                    power += o.iter().map(|x| x * x).sum::<f32>() / o.len() as f32;
                    sum.iter_mut().zip(&v.held).for_each(|(s, h)| *s += db(*h));
                }
            }
            (sum.map(|s| s / n), db((power / n).sqrt()), v.places(formant))
        };
        let (own, own_level, _) = said(1.0);
        for size in [0.8, 1.25] {
            let (sized, level, from) = said(size);
            let off = (0..BANDS).map(|b| (sized[b] - between(&own, from[b])).abs()).sum::<f32>() / BANDS as f32;
            assert!(off < 0.1, "a size of {size}: {off} dB off what the same tone says at 1, moved");
            assert!((level - own_level).abs() < 3.0, "a size of {size}: {level} against {own_level} dBFS");
        }
    }

    /// One hop of the voice or the synth that is no sound (not a number, endless, or far over full
    /// scale) is silence to it, and a second later it speaks as if the hop had not come. Seen
    /// failing with the samples taken as they are: not a number to the end.
    #[test]
    fn one_faulty_hop_does_not_stay() {
        let says = |by: f32| mouth(SR, 7.0, move |t| by * (900.0 + 500.0 * (9.0 * t).sin()), |_| 1.0);
        let (mine, c) = (says(1.0), chord(SR, 7.0));
        let like = Some((tone_of(&says(1.3), SR).unwrap(), 1.0));
        let ends = |fault: Option<(f32, bool)>| {
            let mut v = Vocoder::new(SR);
            v.speak_as(Shape { like, ..Shape::default() });
            let (mut voice, mut synth) = (mine.clone(), c.clone());
            if let Some((x, in_voice)) = fault {
                (if in_voice { &mut voice } else { &mut synth })[4 * SR as usize..][..v.hop()].fill(x);
            }
            let mut y = vec![0.0; c.len() / v.hop() * v.hop()];
            for ((o, a), b) in y.chunks_exact_mut(v.hop()).zip(voice.chunks_exact(v.hop())).zip(synth.chunks_exact(v.hop())) {
                v.process(a, b, o);
            }
            assert!(y.iter().all(|x| x.abs() <= 1.0), "{fault:?}: a sample over full scale or not a number");
            let end = &y[y.len() - SR as usize..];
            db((end.iter().map(|x| x * x).sum::<f32>() / end.len() as f32).sqrt())
        };
        let clean = ends(None);
        for x in [f32::NAN, f32::INFINITY, 1e30] {
            for in_voice in [true, false] {
                let after = ends(Some((x, in_voice)));
                assert!((after - clean).abs() < 1.0, "{x} in the {}: {after} against {clean} dBFS", if in_voice { "voice" } else { "synth" });
            }
        }
    }

    /// What is shown of it: on a loud word the gate is open, the voice stands at its loud level and
    /// the sound at a loud word's, and the bands stand highest where the word is. A word 20 dB
    /// quieter is that much lower in voice, sound and bands. With no synth the voice stands and the
    /// sound does not, a silence shuts all of it, and a microphone that gives nothing has no level.
    #[test]
    fn it_shows_the_voice_the_words_and_what_came_out() {
        let after = |hz: f32, loud: fn(f32) -> f32, synth: f32| {
            let (mut v, c) = (Vocoder::new(SR), chord(SR, 2.0));
            let hop = v.hop();
            let mut out = vec![0.0; hop];
            for (a, b) in mouth(SR, 2.0, |_| hz, loud).chunks_exact(hop).zip(c.chunks_exact(hop)) {
                v.process(a, &b.iter().map(|x| x * synth).collect::<Vec<_>>(), &mut out);
            }
            v
        };
        let top = |l: &VocoderLook| (0..12).max_by(|a, b| l.bands[*a].total_cmp(&l.bands[*b])).unwrap();
        let word = after(800.0, |_| 1.0, 1.0).look(true);
        let voice = |l: &VocoderLook| l.level.unwrap() - l.loud;
        assert_eq!(word.gate, 1.0);
        assert!(voice(&word).abs() < 3.0 && word.out.abs() < 6.0, "{word:?}");
        assert!(word.bands[top(&word)] > 0.9 && word.bands.iter().all(|b| (0.0..=1.0).contains(b)), "{word:?}");
        let high = after(2500.0, |_| 1.0, 1.0).look(true);
        assert!(top(&high) > top(&word), "{word:?}\n{high:?}");
        let soft = after(800.0, |t| if t < 1.0 { 1.0 } else { 0.1 }, 1.0).look(true);
        let fell = [voice(&word) - voice(&soft), word.out - soft.out, (word.bands[top(&word)] - soft.bands[top(&word)]) * LOOK_DB];
        assert!(fell.iter().all(|f| (14.0..26.0).contains(f)), "voice, sound and bands fell {fell:?} dB");
        let alone = after(800.0, |_| 1.0, 0.0).look(true);
        assert!(voice(&alone).abs() < 3.0 && alone.out < -20.0, "no synth: {alone:?}");
        let mut quiet = after(800.0, |t| if t < 1.0 { 1.0 } else { 0.0 }, 1.0);
        let shut = quiet.look(true);
        assert_eq!((shut.gate, shut.bands), (0.0, [0.0; 12]));
        assert!(shut.out < -40.0 && shut.loud > -40.0, "{shut:?}");
        quiet.process(&vec![0.0; quiet.hop()], &vec![0.0; quiet.hop()], &mut vec![0.0; quiet.hop()]);
        assert_eq!(quiet.look(false).level, None);
    }

    /// A run tells how it stands to whoever watches, while it plays and no longer: with the
    /// microphone gone the synth still paces it and the voice has no level, and with the run over
    /// there is nothing.
    #[test]
    fn a_run_tells_how_it_stands_until_it_ends() {
        let ((synth, mut sw), (voice, mut vw)) = (HubInput::synthetic("synth", 0, SR), HubInput::synthetic("mic", 0, SR));
        let looks: Arc<LookCell<VocoderLook>> = Arc::default();
        let watch = looks.watch();
        let run = VocoderRun::start(synth, voice, Arc::default(), &looks).unwrap();
        let (c, m) = (chord(SR, 1.0), mouth(SR, 1.0, |_| 700.0, |_| 1.0));
        // Plays until a record is as asked, for ten seconds at most.
        let mut play = |hears: bool, ask: &dyn Fn(&VocoderLook) -> bool| {
            for k in 0..1000 {
                let part = k % 100 * 480..(k % 100 + 1) * 480;
                sw.push(&c[part.clone()]);
                if hears {
                    vw.push(&m[part]);
                }
                std::thread::sleep(Duration::from_millis(10));
                if watch.read().is_some_and(|l| ask(&l)) {
                    return true;
                }
            }
            false
        };
        assert!(play(true, &|l| l.level.is_some() && l.gate == 1.0 && l.out > -10.0), "a word");
        assert!(play(false, &|l| l.level.is_none()), "no microphone");
        run.stop();
        let end = Instant::now();
        while watch.read().is_some() && end.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(looks.watch().read(), None);
        assert_eq!(watch.read(), None);
    }

    /// Live, from two inputs at two rates: the same sound goes to an input of its own, hop by hop,
    /// and a stop ends it.
    #[test]
    fn a_run_writes_to_an_input_of_its_own_and_stops() {
        let ((synth, mut sw), (voice, mut vw)) = (HubInput::synthetic("synth", 0, SR), HubInput::synthetic("mic", 0, 44_100));
        let run = VocoderRun::start(synth.clone(), voice.clone(), Arc::default(), &Arc::default()).unwrap();
        let (c, m) = (chord(SR, 1.0), mouth(44_100, 1.0, |_| 700.0, |_| 1.0));
        let begin = Instant::now();
        for k in 0..100 {
            sw.push(&c[k * 480..(k + 1) * 480]);
            vw.push(&m[k * 441..(k + 1) * 441]);
            std::thread::sleep(Duration::from_millis(10 * (k as u64 + 1)).saturating_sub(begin.elapsed()));
        }
        assert!(run.output().wait_for_audio(40_000, Duration::from_secs(2)), "{} samples", run.output().written());
        assert!(run.output().level_dbfs(0.3) > -30.0, "{} dBFS", run.output().level_dbfs(0.3));
        assert!(run.reads(&synth, &voice) && !run.reads(&voice, &synth));
        run.stop();
        assert!(!run.output().is_open());
    }

    fn private_monitor_hub() -> (Arc<AudioHub>, [Writer; 2]) {
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let inputs = [(Role::Mic, "mic"), (Role::Synth, "synth")].map(|(role, name)| {
            let (input, mut writer) = HubInput::synthetic(name, 0, SR);
            writer.push(&[0.; 480]);
            hub.insert(role, input);
            writer
        });
        (hub, inputs)
    }

    /// A real opener waits for a callback. Give the fake a known nonzero
    /// return so the callback checks cannot pass on a silent vowel.
    #[test]
    fn private_monitor_plays_only_between_acceptance_and_stop() {
        use crate::call::{CallConfig, OutputDevice};
        let (hub, _inputs) = private_monitor_hub();
        let (signal, mut writer) = HubInput::synthetic("test words", 0, 1000);
        for _ in 0..40 { writer.push(&[0.375; 10]); }
        let (tx, rx) = std::sync::mpsc::channel();
        let devices = Arc::new(CallDevices {
            list: Box::new(|| vec![OutputDevice { name: DEFAULT_DEVICE.into(), channels: 2 }]),
            default: || Some("Phones".into()),
            installed: || false, watch: false,
            open: Box::new(move |name, _, voice, levels| {
                let out = CallOutput::synthetic(name, signal.clone(), voice, levels);
                let mut mixer = out.mixer();
                let first = mixer.next(10).to_vec();
                out.mark_callback();
                tx.send((first, mixer)).unwrap();
                Ok(out)
            }),
        });
        hub.start_call(&CallConfig { device: None, voice_mix: 0., level: 1. }, devices.clone()).unwrap();
        let (muted, mut call) = rx.try_recv().unwrap();
        assert_eq!(muted, [0.; 10]);
        let hear = || Hear::plain(devices.clone(), true);
        let owner = hub.start_vocoder(hear()).unwrap();
        assert!(hub.look_at_vocoder(&hear(), None, owner.generation));
        let (first, mut mixer) = rx.try_recv().unwrap();
        assert_eq!(hub.vocoder_monitor().state, MonitorState::Active);
        writer.push(&[0.375; 10]);
        assert_eq!(mixer.next(10), &[0.375; 10], "fresh private listening");
        assert_eq!(call.next(10), &[0.; 10]);
        assert!(hub.call_output().unwrap().status(None).mix_peak_dbfs > -10.);
        assert!(hub.call_private());
        drop(owner);
        writer.push(&[0.375; 10]);
        let last = mixer.next(10);
        assert_eq!(hub.vocoder_monitor(), VocoderMonitor::default());
        assert!(hub.call_private());
        assert_eq!(call.next(10), &[0.; 10]);
        assert!(first == [0.; 10] && last == [0.; 10], "while opening {first:?}, after stop {last:?}");
    }

    /// Change the route inside the opener, after the watcher's first look.
    /// Turning monitoring back on before it returns must not revive the attempt.
    #[test]
    fn private_monitor_recovery_rechecks_the_route_and_owner() {
        for change in ["off", "away and back", "fallback", "late refusal"] {
            let (hub, _inputs) = private_monitor_hub();
            let enabled = Arc::new(AtomicBool::new(true));
            let present = Arc::new(AtomicBool::new(true));
            let (toggle, listed, during) = (enabled.clone(), present.clone(), hub.clone());
            let first = AtomicBool::new(true);
            let (tx, rx) = std::sync::mpsc::channel();
            let devices = Arc::new(CallDevices {
                list: Box::new(move || if listed.load(Ordering::SeqCst) {
                    vec![crate::call::OutputDevice { name: "Phones".into(), channels: 2 }]
                } else { vec![] }),
                default: || Some("Speakers".into()), installed: || false, watch: false,
                open: Box::new(move |name, synth, voice, levels| {
                    let o = CallOutput::synthetic(name, synth, voice, levels);
                    o.mark_callback();
                    tx.send(o.clone()).unwrap();
                    if first.swap(false, Ordering::SeqCst) {
                        match change {
                            "off" => toggle.store(false, Ordering::SeqCst),
                            "away and back" => {
                                during.invalidate_vocoder_monitor(false);
                                during.invalidate_vocoder_monitor(true);
                            }
                            _ => present.store(false, Ordering::SeqCst),
                        }
                        if change == "late refusal" { return Err("old refusal".into()); }
                    }
                    Ok(o)
                }),
            });
            let hear = || {
                let enabled = enabled.clone();
                Hear { on: Box::new(move || enabled.load(Ordering::SeqCst)),
                    output: Box::new(|| Some("Phones".into())), devices: devices.clone() }
            };
            let owner = hub.start_vocoder(hear()).unwrap();
            let look = || hub.look_at_vocoder(&hear(), None, owner.generation);
            assert!(look());
            let late = rx.try_recv().unwrap();
            let report = hub.vocoder_monitor();
            assert!(report.active.is_none() && report.problem.is_none(), "{change}: {report:?}");
            assert!(owner.outputs().is_empty(), "{change}");
            assert_eq!(late.levels().get().1, 0., "{change}");
            if change != "late refusal" { assert!(!late.is_live(), "{change}"); }
            if change == "off" {
                assert_eq!(report.state, MonitorState::Off);
                enabled.store(true, Ordering::SeqCst);
            }
            assert!(look());
            let accepted = rx.try_recv().unwrap();
            let expected = if change == "fallback" || change == "late refusal" { "Speakers" } else { "Phones" };
            assert_eq!(hub.vocoder_heard_on().as_deref(), Some(expected));
            assert_eq!(accepted.levels().get().1, 1.);
            hub.invalidate_vocoder_monitor(false);
            assert_eq!(accepted.levels().get().1, 0.);
            assert_eq!(hub.vocoder_monitor().state, MonitorState::Off);
            assert!(hub.vocoder_heard_on().is_none());
            assert_eq!(owner.outputs(), [expected]);
            hub.invalidate_vocoder_monitor(true);
            assert_eq!(hub.vocoder_monitor().state, MonitorState::Starting);
            assert!(look());
            assert_eq!(hub.vocoder_heard_on().as_deref(), Some(expected));
            assert_eq!(accepted.levels().get().1, 1., "same stream reselected");
            assert!(rx.try_recv().is_err());
            drop(owner);
            hub.invalidate_vocoder_monitor(false);
            assert_eq!(hub.vocoder_monitor(), VocoderMonitor::default());
            assert!(hub.call_private());
        }
    }

    /// One watcher finishes opening after another Vocoder has the speaker.
    #[test]
    fn late_monitor_open_or_refusal_cannot_replace_the_next_run() {
        for refuse in [true, false] {
            let hub = Arc::new(AudioHub::new());
            let put = |role, name: &str| {
                let (input, mut w) = HubInput::synthetic(name, 0, SR);
                w.push(&[0.; 480]);
                hub.insert(role, input);
                w
            };
            let (_mic, _synth) = (put(Role::Mic, "mic"), put(Role::Synth, "synth"));
            let (entered, wait) = std::sync::mpsc::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let blocked = Mutex::new(blocked);
            let devices = Arc::new(CallDevices {
                list: Box::new(|| ["Old", "New"].map(|name| crate::call::OutputDevice { name: name.into(), channels: 2 }).into()),
                open: Box::new(move |name, synth, voice, levels| {
                    if name == "Old" {
                        entered.send(()).unwrap();
                        lock(&blocked).recv_timeout(Duration::from_secs(5)).unwrap();
                        if refuse { return Err("old failure".into()); }
                    }
                    let o = CallOutput::synthetic(name, synth, voice, levels);
                    Ok(o)
                }),
                watch: false, installed: || false, default: || None,
            });
            let hear = |name: &'static str| Hear {
                output: Box::new(move || Some(name.into())), ..Hear::plain(devices.clone(), true)
            };
            let old = hub.start_vocoder(hear("Old")).unwrap();
            let generation = old.generation;
            let (first, other) = (hear("Old"), hub.clone());
            let thread = std::thread::spawn(move || other.look_at_vocoder(&first, None, generation));
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            let opening = hub.vocoder_monitor();
            assert_eq!(opening.state, MonitorState::Opening);
            assert_eq!(opening.target.as_deref(), Some("Old"));
            assert!(opening.active.is_none());
            let new = hub.start_vocoder(hear("New")).unwrap();
            assert!(old.local_monitor().is_none());
            drop(old);
            assert_eq!(hub.vocoder_monitor().state, MonitorState::Starting);
            assert!(hub.look_at_vocoder(&hear("New"), None, new.generation));
            release.send(()).unwrap();
            assert!(!thread.join().unwrap());
            let output = lock(&hub.vocoder.monitor).output.clone().unwrap();
            assert_eq!(hub.vocoder_monitor().state, MonitorState::Waiting);
            assert!(hub.vocoder_heard_on().is_none(), "an open alone is no callback");
            output.mark_callback();
            assert_eq!(hub.vocoder_heard_on().as_deref(), Some("New"));
            assert_eq!(new.outputs(), ["New"]);
            assert_eq!(*lock(&hub.vocoder.problem), None);
            assert_eq!(hub.vocoder_monitor().state, MonitorState::Active);
            assert_eq!(hub.vocoder_monitor().problem, None);
            output.close();
            assert_eq!(hub.vocoder_monitor().state, MonitorState::Stalled);
            assert!(hub.vocoder_heard_on().is_none());
            drop(new);
            assert_eq!(hub.vocoder_monitor(), VocoderMonitor::default());
            assert!(hub.vocoder_heard_on().is_none());
        }
    }

    static NOW: Mutex<&str> = Mutex::new("Speakers");

    /// On the hub: it plays on the output macOS uses, follows that output and the hub's inputs
    /// when they change, is quiet here with the setting off, never plays into PS-3300 Call, and
    /// dropping it stops everything while the rewind keeps its sound.
    #[test]
    fn the_hub_keeps_it_on_the_inputs_and_the_output_of_now() {
        let hub = Arc::new(AudioHub::new());
        let put = |role, name: &str| {
            let (i, mut w) = HubInput::synthetic(name, 0, SR);
            w.push(&[0.0; 480]);
            hub.insert(role, i);
            w
        };
        let devices = Arc::new(CallDevices {
            list: Box::new(|| vec![crate::call::OutputDevice { name: "Interface".into(), channels: 2 }]),
            open: Box::new(|name, synth, voice, levels| {
                let o = CallOutput::synthetic(name, synth, voice, levels);
                o.mark_callback();
                Ok(o)
            }),
            watch: false,
            installed: || false,
            default: || Some(lock(&NOW).to_string()),
        });
        let on = Arc::new(AtomicBool::new(true));
        let picked = Arc::new(Mutex::new(None::<String>));
        let hear = || {
            let (on, picked) = (on.clone(), picked.clone());
            Hear { on: Box::new(move || on.load(Ordering::SeqCst)), output: Box::new(move || lock(&picked).clone()), ..Hear::plain(devices.clone(), true) }
        };
        let mut synth = put(Role::Synth, "synth");
        assert!(hub.start_vocoder(hear()).is_err(), "no microphone");
        let _mic = put(Role::Mic, "mic");
        let running = hub.start_vocoder(hear()).unwrap();
        let look = || hub.look_at_vocoder(&hear(), None, running.generation);
        assert!(look());
        assert_eq!(hub.vocoder_heard_on().as_deref(), Some("Speakers"));
        *lock(&NOW) = "Headphones";
        assert!(look());
        assert_eq!(hub.vocoder_heard_on().as_deref(), Some("Headphones"));
        for (pick, plays) in [("Interface", "Interface"), ("Unplugged", "Headphones")] {
            *lock(&picked) = Some(pick.into());
            assert!(look());
            assert_eq!(hub.vocoder_heard_on().as_deref(), Some(plays), "{pick} picked");
        }
        assert_eq!(hub.vocoder_monitor().state, MonitorState::Fallback);
        *lock(&picked) = None;
        assert!(look());
        assert_eq!(hub.vocoder_monitor().state, MonitorState::Active, "same callback, no longer a fallback");
        *lock(&NOW) = "PS-3300 Call";
        assert!(look());
        assert_eq!(hub.vocoder_monitor().state, MonitorState::Unavailable);
        assert_eq!(hub.vocoder_heard_on(), None);
        *lock(&NOW) = "Headphones";
        on.store(false, Ordering::SeqCst);
        assert!(look());
        assert_eq!(hub.vocoder_monitor().state, MonitorState::Off);
        assert_eq!(hub.vocoder_heard_on(), None);
        assert_eq!(running.outputs(), ["Speakers", "Headphones", "Interface", "Headphones"], "each it played on, in turn");
        on.store(true, Ordering::SeqCst);
        let first = hub.vocoded().unwrap();
        let (old_blend, old_detail) = hub.vocoder_controls().unwrap();
        let _other = put(Role::Mic, "another mic");
        assert!(look());
        // A late control edit from the first run must leave the
        // replacement's blend, tone and articulation alone.
        let untouched = hub.vocoder_mix().unwrap();
        old_blend.set(VoiceBlend::Speech);
        old_blend.set_color(VoiceColor { character: 37, ..Default::default() });
        old_detail.store(true, Ordering::Relaxed);
        assert_eq!(hub.vocoder_mix(), Some(untouched));
        assert_eq!(hub.voice_blend().unwrap().color(), VoiceColor::default());
        let second = hub.vocoded().unwrap();
        assert!(!Arc::ptr_eq(&first, &second) && !first.is_open(), "a new run on the new microphone");
        synth.push(&[0.1; 4800]);
        assert!(second.wait_for_audio(4000, Duration::from_secs(2)));
        let generation = running.generation;
        let giant = Shape { formant: 0.8, ..Shape::default() };
        let mouth = || *lock(&hub.vocoder.who);
        running.speak_as(giant);
        assert_eq!(mouth(), giant);
        drop(running);
        assert!(hub.vocoded().is_none() && hub.vocoder_heard_on().is_none() && !second.is_open());
        assert!(!hub.look_at_vocoder(&hear(), None, generation), "the watcher ends");
        assert!(hub.vocoded().is_none(), "and starts nothing");
        assert!(hub.vocoded_lately().is_some_and(|o| Arc::ptr_eq(&o, &second)), "the rewind keeps it");
        assert!(hub.vocoder_mix().is_none() && hub.vocoder_controls().is_none());
        let next = hub.start_vocoder(hear()).unwrap();
        assert_eq!(mouth(), Shape::default(), "a run starts with the voice's own mouth");
        assert_eq!(next.outputs(), [""; 0], "nor with the last one's outputs");
        drop(next);
        // On a voice of its own it stays on it, whatever takes the microphone's role, and goes
        // with the synth's input, saying so once that costs it sound.
        let (line, _feed) = HubInput::synthetic("a replayed line", 0, SR);
        let line = Some(line);
        let on = hub.start_vocoder_on(hear(), line.clone()).unwrap();
        let look = || hub.look_at_vocoder(&hear(), line.as_ref(), on.generation);
        let first = on.run().unwrap();
        let _third = put(Role::Mic, "a third mic");
        assert!(look());
        assert!(Arc::ptr_eq(&first, &on.run().unwrap()) && first.runs(), "the microphone's role is not its voice");
        synth.push(&[0.1; 4800]);
        assert!(first.output().wait_for_audio(4000, Duration::from_secs(10)) && !on.began_again());
        let _synth = put(Role::Synth, "another synth");
        assert!(look());
        let last = on.run().unwrap();
        assert!(!first.runs() && last.reads(&hub.input(Role::Synth).unwrap(), line.as_ref().unwrap()) && on.began_again());
        drop(on);
        assert!(!last.runs());
    }

    /// White noise, not the same for two seeds.
    fn noise(seed: u32, len: usize) -> Vec<f32> {
        let mut x = seed;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                0.4 * (x as f32 / u32::MAX as f32 - 0.5)
            })
            .collect()
    }

    /// Live, on a synth of noise: the vocoder's sound lies on the synth's to the sample when it is
    /// cut beside it, at the voice's own rate and at another, though its thread is behind and its
    /// last block is stamped long after the synth's.
    #[test]
    fn a_runs_sound_lies_on_the_synths_to_the_millisecond() {
        for (sr, vsr) in [(48_000, 48_000), (96_000, 44_100)] {
            let ((synth, mut sw), (voice, mut vw)) = (HubInput::synthetic("synth", 0, sr), HubInput::synthetic("mic", 0, vsr));
            let (c, m) = (noise(7, sr as usize), noise(11, vsr as usize));
            // Above 3 kHz the voice goes through as it is; without it only the synth is in the sound.
            let who = Shape { consonants: 0.0, ..Shape::default() };
            let run = VocoderRun::start(synth.clone(), voice.clone(), Arc::new(Mutex::new(who)), &Arc::default()).unwrap();
            let (cb, mb) = (sr as usize / 100, vsr as usize / 100);
            for k in 0..100 {
                sw.push(&c[k * cb..(k + 1) * cb]);
                vw.push(&m[k * mb..(k + 1) * mb]);
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(run.output().wait_for_audio(u64::from(sr) * 9 / 10, Duration::from_secs(10)), "{} samples", run.output().written());
            run.stop();
            let stretch = crate::hub::stretch_from(&synth, &voice, u64::from(vsr) / 5);
            let y = run.beside(&stretch);
            assert_eq!(y.len(), stretch.synth.len());
            // Where the two agree best over 170 ms, up to 30 ms either way.
            let (from, len, most) = (sr as usize * 3 / 10, sr as usize * 17 / 100, sr as i64 * 3 / 100);
            let at = |lag: i64| -> f32 { (from..from + len).map(|i| stretch.synth[i] * y[(i as i64 + lag) as usize]).sum() };
            let best = (-most..=most).max_by(|a, b| at(*a).total_cmp(&at(*b))).unwrap();
            assert!((best as f64 / f64::from(sr)).abs() < 0.001, "{:.2} ms after the synth at {sr} Hz", best as f64 * 1000.0 / f64::from(sr));
        }
    }

    /// Run by hand: reads PS3300_VOCODE_VOICE and PS3300_VOCODE_SYNTH, two WAVs at one rate, and
    /// writes what the vocoder makes of them to PS3300_VOCODE_OUT, with PS3300_VOCODE_FORMANT's mouth.
    #[test]
    #[ignore]
    fn vocode_two_files() {
        let path = |k: &str| std::path::PathBuf::from(std::env::var(k).unwrap());
        let ((voice, sr), (synth, also)) =
            (crate::wav::read_mono(&path("PS3300_VOCODE_VOICE"), None).unwrap(), crate::wav::read_mono(&path("PS3300_VOCODE_SYNTH"), None).unwrap());
        assert_eq!(sr, also);
        let t = Instant::now();
        let formant = std::env::var("PS3300_VOCODE_FORMANT").map_or(1.0, |f| f.parse().unwrap());
        // How loud speakers 45 ms away come back into the microphone, dB.
        let room = std::env::var("PS3300_VOCODE_ROOM").map_or(0.0, |d| gain(d.parse().unwrap()));
        let mut v = Vocoder::new(sr);
        // Another recording's tone to take on, and how much of it.
        let like = std::env::var("PS3300_VOCODE_LIKE").ok().map(|p| {
            let (x, sr) = crate::wav::read_mono(std::path::Path::new(&p), None).unwrap();
            (tone_of(&x, sr).unwrap(), std::env::var("PS3300_VOCODE_LIKE_BY").map_or(1.0, |b| b.parse().unwrap()))
        });
        v.speak_as(Shape { formant, like, ..Shape::default() });
        let (hop, late) = (v.hop(), sr as usize * 45 / 1000);
        let mut y = vec![0.0; voice.len().min(synth.len()) / hop * hop];
        for at in (0..y.len()).step_by(hop) {
            let mic: Vec<f32> = (at..at + hop).map(|i| voice[i] + if i >= late { room * y[i - late] } else { 0.0 }).collect();
            let mut out = vec![0.0; hop];
            v.process(&mic, &synth[at..at + hop], &mut out);
            y[at..at + hop].copy_from_slice(&out);
        }
        eprintln!("{:.1} s at {sr} Hz in {:.2} s, throat {:.2}", y.len() as f32 / sr as f32, t.elapsed().as_secs_f32(), 2f32.powf(v.throat));
        crate::wav::write_mono(&path("PS3300_VOCODE_OUT"), &y, sr).unwrap();
    }
}
