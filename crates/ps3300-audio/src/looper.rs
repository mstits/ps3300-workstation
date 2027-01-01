//! A looper on what the synth plays: the first press records, the second closes the loop and plays
//! it, and each press after that starts or ends a layer on top. While the vocoder runs, its sound is
//! what is recorded.
//!
//! The synth input's own sample count is the loop's clock. A sample that came in at `i` belongs at
//! `i` minus the loop's start, so what is played over the loop lands where it was played, to the
//! sample, for as long as the loop runs. What is played out is heard late, by the output's buffers
//! and the device's own delay, so the loop is read that much ahead ([`Looper::lead_ms`]): the first
//! part from the two streams' timestamps, the second from a measurement kept for the output
//! ([`OutputTiming::measure`]).
//!
//! [`Deck`] is the loop, with no thread and no device. [`Looper`] runs it on the hub: a thread reads
//! the synth input and writes three sounds of its own, which are read like any input:
//! [`Looper::heard`], read ahead, for this computer's output; [`Looper::track`], where it is heard,
//! for a recording; and [`Looper::with_synth`], that on top of the synth or the vocoder, for a call
//! and for the echo canceller.
//!
//! Once started it runs until the program ends, and plays nothing while there is no loop. The
//! events that end a loop, or that it survives:
//! - Stop, or a PANIC, which its owner passes on as a stop ([`Looper::stop`]): the loop is kept, and
//!   a layer being played ends there and is kept too;
//! - Clear: the loop goes;
//! - a Stage mode, a scene, a patch, a trajectory or a MIDI file starting or ending: it plays on.
//!   With the vocoder starting or stopping, a layer being recorded goes on with the other sound;
//! - [`MAX_S`] reached while the first layer records: it closes and plays;
//! - the synth input switched to another at the same rate: the loop is stopped and kept, and a layer
//!   being recorded is dropped. At another rate it cannot play and says so ([`LoopStatus::problem`])
//!   until that rate is back or it is cleared;
//! - the synth input stalled or closed: the loop waits where it was;
//! - the computer asleep, or the thread a minute behind: it goes on from now, and a layer being
//!   recorded has silence where the sound was lost;
//! - the output changed, unplugged or stopped: the watcher opens the one wanted now; with none, or
//!   with PS-3300 Call, the loop runs unheard here and says so.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::call::{CallOutput, Counters, Feed, Levels, WATCH_EVERY};
use crate::hub::{AudioHub, HubInput, Role, Writer};
use crate::vocoder::{Hear, VocoderRun};

/// The longest and shortest loop, seconds.
pub const MAX_S: f32 = 60.0;
pub const MIN_S: f32 = 0.25;
/// Layers a loop holds. At 192 kHz a layer of a minute is 46 MB.
pub const MAX_LAYERS: usize = 8;
/// How long the loop's end takes to become its start again, a layer to come in and go out, and the
/// sound to start and stop, seconds.
const FADE_S: f32 = 0.010;
/// A press this far ahead of the input's samples is for now, not for a beat to come.
const AT_ONCE_S: f32 = 0.05;
/// The loop's level, dB, and what it can be set to.
pub const LEVEL_DB: (f32, f32) = (-40.0, 12.0);
/// The longest delay of an output that is measured or set, ms.
pub const MAX_DELAY_MS: f32 = 250.0;
/// How far the reading place may be off before it is moved, seconds.
const LEAD_SLACK_S: f64 = 0.001;
/// Most samples taken in one go.
const BLOCK: u64 = 4096;
/// How far the vocoder's sound may be behind before what is missing of it is silence, seconds.
const SOURCE_WAIT_S: f64 = 0.25;
/// Past this the sum is bent so it stays under full scale.
const KNEE: f32 = 0.8;

/// The names the looper's own sounds go by, where an input has its device.
pub const HEARD_NAME: &str = "Loop";
pub const TRACK_NAME: &str = "Loop as heard";
pub const MIX_NAME: &str = "Synth and loop";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn bend(x: f32) -> f32 {
    let over = x.abs() - KNEE;
    if over <= 0.0 { x } else { x.signum() * (KNEE + (1.0 - KNEE) * (over / (1.0 - KNEE)).tanh()) }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopState {
    /// There is no loop.
    #[default]
    Empty,
    /// The first layer is being recorded.
    Recording,
    Playing,
    /// A layer is being recorded over it.
    Overdubbing,
    /// There is a loop and it is silent.
    Stopped,
}

/// Where a layer sounds, for a picture of it: it is looked at in steps this long, seconds, and
/// sounds in a step that comes within [`HEARD_DB`] of its own peak and over [`HEARD_LEAST`]. Two
/// sounds closer than [`HEARD_GAP_S`] are one. Design choices, not measured.
const HEARD_STEP_S: f32 = 0.02;
const HEARD_GAP_S: f32 = 0.06;
const HEARD_DB: f32 = -40.0;
const HEARD_LEAST: f32 = 0.001;

/// Where a layer sounds: (from, to) as shares of the loop, in order.
pub type Sounding = Arc<[(f32, f32)]>;

fn sounding(sound: &[f32], sample_rate: u32) -> Sounding {
    let step = ((HEARD_STEP_S * sample_rate as f32) as usize).max(1);
    let gap = (HEARD_GAP_S * sample_rate as f32) as usize;
    let peaks: Vec<f32> = sound.chunks(step).map(|c| c.iter().fold(0.0, |most: f32, x| most.max(x.abs()))).collect();
    let line = (peaks.iter().copied().fold(0.0, f32::max) * 10f32.powf(HEARD_DB / 20.0)).max(HEARD_LEAST);
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (i, _) in peaks.iter().enumerate().filter(|(_, p)| **p >= line) {
        let (from, to) = (i * step, ((i + 1) * step).min(sound.len()));
        match spans.last_mut() {
            Some(last) if from - last.1 < gap => last.1 = to,
            _ => spans.push((from, to)),
        }
    }
    let share = |i: usize| i as f32 / sound.len() as f32;
    spans.into_iter().map(|(from, to)| (share(from), share(to))).collect()
}

/// One layer, as long as the loop, and how far in it is, 0 to 1.
struct Layer {
    sound: Vec<f32>,
    gain: f32,
    /// Worked out once, as the layer is laid down.
    sounding: Sounding,
}

impl Layer {
    fn new(sound: Vec<f32>, sample_rate: u32) -> Self {
        Self { sounding: sounding(&sound, sample_rate), sound, gain: 1.0 }
    }
}

/// What is being recorded, from input sample `from` until `until`.
struct Take {
    from: u64,
    until: Option<u64>,
    /// The first layer: what came in from `before` samples ahead of `from`. A later one: a whole
    /// loop, added to.
    sound: Vec<f32>,
    before: usize,
    /// What to do once it is whole.
    then: Option<Then>,
}

#[derive(Clone, Copy, PartialEq)]
enum Then {
    Stop,
    Undo,
}

/// A loop and its layers, in samples of one input.
pub struct Deck {
    sample_rate: u32,
    fade: usize,
    state: LoopState,
    /// The input sample the loop starts on.
    origin: i64,
    len: usize,
    layers: Vec<Layer>,
    // Undo keeps layers for redo. Only dropping the whole deck forgets their origin.
    private: bool,
    /// The layers that sound; those after them are undone and can come back.
    live: usize,
    take: Option<Take>,
    /// The next input sample [`Deck::record`] wants while a take runs.
    next: u64,
    /// How far ahead it is read now, and where it was before and how far the change has got.
    lead: i64,
    from_lead: Option<(i64, f32)>,
    /// 0 silent to 1 playing.
    open: f32,
    volume: f32,
    /// The loop goes as soon as it is silent.
    clearing: bool,
}

impl Deck {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            fade: ((FADE_S * sample_rate as f32) as usize).max(1),
            state: LoopState::Empty,
            origin: 0,
            len: 0,
            layers: Vec::new(),
            private: false,
            live: 0,
            take: None,
            next: 0,
            lead: 0,
            from_lead: None,
            open: 0.0,
            volume: 1.0,
            clearing: false,
        }
    }

    pub fn state(&self) -> LoopState {
        self.state
    }

    /// The loop's length, samples.
    pub fn length(&self) -> usize {
        self.len
    }

    /// The layers that sound, and how many are undone.
    pub fn layers(&self) -> (usize, usize) {
        (self.live, self.layers.len() - self.live)
    }

    /// Where each layer that sounds has its sound, oldest first.
    pub fn sounding(&self) -> Vec<Sounding> {
        self.layers[..self.live].iter().map(|l| l.sounding.clone()).collect()
    }

    /// When the first layer's recording began.
    pub fn began(&self) -> Option<u64> {
        self.take.as_ref().filter(|_| self.state == LoopState::Recording).map(|t| t.from)
    }

    /// The first layer starts or closes on a beat still to come. A press for now is a moment ahead
    /// of the samples that have come in too, and is no wait.
    pub fn waits(&self) -> bool {
        let soon = self.next + self.samples(AT_ONCE_S);
        self.state == LoopState::Recording && self.take.as_ref().is_some_and(|t| t.until.unwrap_or(t.from) > soon)
    }

    fn samples(&self, seconds: f32) -> u64 {
        (seconds * self.sample_rate as f32) as u64
    }

    fn drop_all(&mut self) {
        *self = Self { lead: self.lead, volume: self.volume, ..Self::new(self.sample_rate) };
    }

    /// The one button, pressed at input sample `at`, which may be a little past or to come.
    pub fn press(&mut self, at: u64) -> Result<(), String> {
        if self.clearing {
            self.drop_all();
        }
        match self.state {
            LoopState::Empty => {
                let before = (self.fade as u64).min(at) as usize;
                // The room is asked for now: growing a long take would copy it.
                let sound = Vec::with_capacity(before + self.samples(MAX_S) as usize + BLOCK as usize);
                self.take = Some(Take { from: at, until: None, sound, before, then: None });
                self.next = at - before as u64;
                self.state = LoopState::Recording;
            }
            LoopState::Recording => {
                let least = self.samples(MIN_S);
                let Some(take) = self.take.as_mut() else { return Ok(()) };
                if at < take.from + least {
                    return Err(format!("a loop is at least {MIN_S} s long, so it is still recording"));
                }
                take.until = Some(at);
            }
            LoopState::Playing => {
                if self.live >= MAX_LAYERS {
                    return Err(format!("the loop has its {MAX_LAYERS} layers: undo one first"));
                }
                self.layers.truncate(self.live);
                self.take = Some(Take { from: at, until: None, sound: vec![0.0; self.len], before: 0, then: None });
                self.next = at;
                self.state = LoopState::Overdubbing;
            }
            LoopState::Overdubbing => self.end_layer(at, None),
            LoopState::Stopped => {
                self.origin = at as i64;
                self.state = LoopState::Playing;
            }
        }
        Ok(())
    }

    fn end_layer(&mut self, at: u64, then: Option<Then>) {
        let next = self.next;
        if let Some(t) = self.take.as_mut() {
            // What is already laid down stays.
            t.until.get_or_insert(at.max(next).max(t.from));
            t.then = then.or(t.then);
        }
    }

    /// Fall silent and keep the loop.
    pub fn stop(&mut self, at: u64) {
        match self.state {
            LoopState::Empty | LoopState::Stopped => {}
            LoopState::Recording => {
                let least = self.samples(MIN_S);
                match self.take.as_mut() {
                    Some(t) if at >= t.from + least => {
                        t.until = Some(at);
                        t.then = Some(Then::Stop);
                    }
                    _ => self.drop_all(),
                }
            }
            LoopState::Playing => self.state = LoopState::Stopped,
            LoopState::Overdubbing => self.end_layer(at, Some(Then::Stop)),
        }
    }

    /// Take the newest layer away; the one being played if there is one.
    pub fn undo(&mut self) -> Result<(), String> {
        match self.state {
            LoopState::Empty => Err("there is no loop".into()),
            LoopState::Recording => {
                self.drop_all();
                Ok(())
            }
            LoopState::Overdubbing => {
                self.end_layer(self.next, Some(Then::Undo));
                Ok(())
            }
            _ if self.live > 1 => {
                self.live -= 1;
                Ok(())
            }
            _ => Err("only the first layer is left: Clear takes the loop away".into()),
        }
    }

    /// Put back the layer last undone.
    pub fn redo(&mut self) -> Result<(), String> {
        if self.state == LoopState::Overdubbing || self.live >= self.layers.len() {
            return Err("no layer is undone".into());
        }
        self.live += 1;
        Ok(())
    }

    pub fn clear(&mut self) {
        if self.open <= 0.0 {
            return self.drop_all();
        }
        self.take = None;
        self.state = LoopState::Empty;
        self.clearing = true;
    }

    /// The input's samples start again from another number: what was being recorded is lost, and the
    /// loop waits for a press.
    pub fn cut(&mut self) {
        self.take = None;
        if self.layers.is_empty() || self.clearing {
            return self.drop_all();
        }
        self.state = LoopState::Stopped;
        self.open = 0.0;
        self.from_lead = None;
    }

    /// The input sample [`Deck::record`] wants next, while something is being recorded.
    pub fn wants(&self) -> Option<u64> {
        self.take.is_some().then_some(self.next)
    }

    /// The next samples to record, from [`Deck::wants`] on. The first layer is recorded up to a
    /// moment before that moment is played, so it plays on from its end at once; a later layer after
    /// it, or what is being played now would sound twice. Samples from another place than the one
    /// wanted belong to a recording that has ended since they were read, and are left out.
    pub fn record(&mut self, from: u64, x: &[f32]) {
        match self.state {
            _ if from != self.next => {}
            LoopState::Recording => self.record_first(x),
            LoopState::Overdubbing => self.record_over(x),
            _ => {}
        }
    }

    fn record_first(&mut self, x: &[f32]) {
        let longest = self.samples(MAX_S);
        let Some(take) = self.take.as_mut() else { return };
        take.sound.extend_from_slice(x);
        self.next += x.len() as u64;
        let end = take.from + longest;
        if take.until.is_none() && self.next >= end {
            take.until = Some(end);
        }
        let Some(until) = take.until.filter(|u| self.next >= *u) else { return };
        let Some(take) = self.take.take() else { return };
        let len = (until - take.from) as usize;
        let (before, all) = take.sound.split_at(take.before);
        let mut sound = all[..len].to_vec();
        // The end turns into what came just before the start, so the start follows it with no step.
        let n = before.len().min(len / 2);
        for k in 0..n {
            let t = (k as f32 + 0.5) / n as f32 * std::f32::consts::FRAC_PI_2;
            let x = &mut sound[len - n + k];
            *x = *x * t.cos() + before[before.len() - n + k] * t.sin();
        }
        // It sounds from its second time round on: the first was the playing itself.
        self.origin = until as i64;
        self.len = len;
        self.layers = vec![Layer::new(sound, self.sample_rate)];
        self.live = 1;
        self.state = if take.then == Some(Then::Stop) { LoopState::Stopped } else { LoopState::Playing };
    }

    fn record_over(&mut self, x: &[f32]) {
        let fade = self.fade as u64;
        let Some(take) = self.take.as_mut() else { return };
        let mut whole = false;
        for &s in x {
            let i = self.next;
            let gone = take.until.map_or(0, |u| i.saturating_sub(u));
            if gone >= fade {
                whole = true;
                break;
            }
            let g = ((i - take.from + 1) as f32 / fade as f32).min(1.0) * (1.0 - gone as f32 / fade as f32);
            take.sound[(i as i64 - self.origin).rem_euclid(self.len as i64) as usize] += s * g;
            self.next += 1;
        }
        if !whole {
            return;
        }
        let Some(take) = self.take.take() else { return };
        self.layers.push(Layer::new(take.sound, self.sample_rate));
        self.live = self.layers.len();
        self.state = if take.then == Some(Then::Stop) { LoopState::Stopped } else { LoopState::Playing };
        if take.then == Some(Then::Undo) {
            self.live -= 1;
        }
    }

    /// The loop from input sample `from` on: `heard` read `lead` samples ahead, for an output that
    /// is heard that much late, and `track` in its own time. `volume` is a plain gain.
    pub fn play(&mut self, from: u64, lead: i64, volume: f32, heard: &mut [f32], track: &mut [f32]) {
        heard.fill(0.0);
        track.fill(0.0);
        let want = matches!(self.state, LoopState::Playing | LoopState::Overdubbing);
        if self.layers.is_empty() || (!want && self.open <= 0.0) {
            self.lead = lead;
            self.volume = volume;
            return self.settle();
        }
        let slack = (LEAD_SLACK_S * f64::from(self.sample_rate)) as i64;
        if self.from_lead.is_none() && (lead - self.lead).abs() > slack {
            self.from_lead = (self.open > 0.0).then_some((self.lead, 0.0));
            self.lead = lead;
        }
        let (step, len, live) = (1.0 / self.fade as f32, self.len as i64, self.live);
        let over = self.take.as_ref().filter(|_| self.state == LoopState::Overdubbing).map(|t| t.sound.as_slice());
        for (k, (h, t)) in heard.iter_mut().zip(track.iter_mut()).enumerate() {
            let at = from as i64 + k as i64 - self.origin;
            self.open = (self.open + if want { step } else { -step }).clamp(0.0, 1.0);
            self.volume += (volume - self.volume) * step;
            for (i, l) in self.layers.iter_mut().enumerate() {
                l.gain = (l.gain + if i < live { step } else { -step }).clamp(0.0, 1.0);
            }
            let sum = |at: i64| -> f32 {
                // Before its start, a loop that waits for a beat is silent.
                if at < 0 {
                    return 0.0;
                }
                let p = (at % len) as usize;
                self.layers.iter().map(|l| l.sound[p] * l.gain).sum::<f32>() + over.map_or(0.0, |o| o[p])
            };
            let mut ahead = sum(at + self.lead);
            if let Some((was, done)) = &mut self.from_lead {
                *done += step;
                ahead = ahead * done.min(1.0) + sum(at + *was) * (1.0 - done.min(1.0));
            }
            if self.from_lead.is_some_and(|(_, done)| done >= 1.0) {
                self.from_lead = None;
            }
            let g = self.open * self.volume;
            (*h, *t) = (bend(ahead * g), bend(sum(at) * g));
        }
        self.settle();
    }

    fn settle(&mut self) {
        if self.clearing && self.open <= 0.0 {
            self.drop_all();
        }
    }

    /// Where the loop is at input sample `i`, seconds from its start.
    pub fn position_s(&self, i: u64) -> f32 {
        if self.len == 0 || self.state == LoopState::Stopped {
            return 0.0;
        }
        (i as i64 - self.origin).max(0).rem_euclid(self.len as i64) as f32 / self.sample_rate as f32
    }

    /// The layer being recorded, at input sample `i`: where in the loop it began and how long it has
    /// run, seconds. None while nothing is recorded, a layer still to begin on a beat included. One
    /// that has ended and is being laid down runs no further.
    pub fn take_s(&self, i: u64) -> Option<(f32, f32)> {
        let take = self.take.as_ref()?;
        let ran = take.until.map_or(i, |until| until.min(i)).checked_sub(take.from).filter(|ran| *ran > 0)?;
        // The first layer makes the loop, which begins where it does.
        let from = if self.len == 0 { 0 } else { (take.from as i64 - self.origin).rem_euclid(self.len as i64) };
        Some((from as f32 / self.sample_rate as f32, ran as f32 / self.sample_rate as f32))
    }

    /// Each layer that sounds, and all of them together, at their own level.
    pub fn sounds(&self) -> (Vec<Vec<f32>>, Vec<f32>) {
        let layers: Vec<Vec<f32>> = self.layers[..self.live].iter().map(|l| l.sound.clone()).collect();
        let mut sum = vec![0.0; self.len];
        for l in &layers {
            for (s, x) in sum.iter_mut().zip(l) {
                *s += x;
            }
        }
        (layers, sum)
    }
}

/// Where the loop is heard, how loud, and how late each output is heard: read at every look.
pub struct LoopHear {
    pub hear: Hear,
    pub level_db: Box<dyn Fn() -> f32 + Send + Sync>,
    /// The delay kept for an output of this name, ms.
    pub delay_ms: Box<dyn Fn(&str) -> f32 + Send + Sync>,
}

/// The looper as a person or an agent sees it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LoopStatus {
    pub state: LoopState,
    pub length_s: f32,
    /// Where it is, or how long the first layer has been recording.
    pub position_s: f32,
    pub layers: usize,
    pub undone: usize,
    /// Where each of the `layers` has its sound, for the window's picture of the loop.
    #[serde(skip)]
    pub sounding: Vec<Sounding>,
    /// While a layer is recorded: where in the loop it began, and how long it has run up to
    /// `position_s`, which can be more than once round. Both or neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub take_from_s: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub take_s: Option<f32>,
    /// It starts or closes on a beat still to come.
    pub waiting: bool,
    /// The output it plays on.
    pub heard_on: Option<String>,
    /// How far ahead it is read, so it is heard in time.
    pub lead_ms: f32,
    /// The part of that measured or set for this output.
    pub delay_ms: f32,
    pub problem: Option<String>,
}

mod timing;
pub use timing::{OutputTiming, TimingReading};

/// The looper playing on the hub.
pub struct Looper {
    pub sample_rate: u32,
    deck: Mutex<Deck>,
    synth: Mutex<Arc<HubInput>>,
    heard: Arc<HubInput>,
    track: Arc<HubInput>,
    with_synth: Arc<HubInput>,
    /// The synth sample that the first sample of the three stands beside.
    base: AtomicI64,
    lead: AtomicI64,
    level: AtomicU32,
    delay: AtomicU32,
    output: Mutex<Option<Arc<CallOutput>>>,
    problem: Mutex<Option<String>>,
    /// The synth input runs at another rate than the loop's.
    wrong_rate: AtomicBool,
    timing: timing::Slot,
    /// Something was looped since it started.
    used: AtomicBool,
    /// The track's last sample that was not silence, plus one.
    sounded: AtomicU64,
    stop: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// Who set the loop going, when it was not the person at the window. The callers of
    /// [`Looper::press`] keep it, and hold it across a press or a stop that depends on it.
    pub started_by: Mutex<Option<StartedBy>>,
}

/// The layers and their sum, copied from the same revision of the deck.
pub type LoopSounds = (Vec<Vec<f32>>, Vec<f32>);

/// An agent that set the loop going.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedBy {
    /// Its session's number and name.
    pub id: u64,
    pub name: String,
    /// The person has been told that the loop is this agent's.
    pub told: bool,
}

/// The hub's looper, once one was started.
#[derive(Default)]
pub(crate) struct LooperSlot(Mutex<Option<Arc<Looper>>>, timing::Slot);

impl Looper {
    fn start(hub: &Arc<AudioHub>, synth: Arc<HubInput>) -> Result<Arc<Self>, String> {
        let sr = synth.sample_rate;
        // Only the track is read back over a minute.
        let (heard, heard_w) = HubInput::synthetic_for(HEARD_NAME, sr, 2);
        let (track, track_w) = HubInput::synthetic(TRACK_NAME, 0, sr);
        let (with_synth, mix_w) = HubInput::synthetic_for(MIX_NAME, sr, 4);
        let from = synth.written();
        let me = Arc::new(Self {
            sample_rate: sr,
            deck: Mutex::new(Deck::new(sr)),
            synth: Mutex::new(synth),
            heard,
            track,
            with_synth,
            base: AtomicI64::new(from as i64),
            lead: AtomicI64::new(0),
            level: AtomicU32::new(1.0f32.to_bits()),
            delay: AtomicU32::new(0),
            output: Mutex::default(),
            problem: Mutex::default(),
            wrong_rate: AtomicBool::new(false),
            timing: hub.looper.1.clone(),
            used: AtomicBool::new(false),
            sounded: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            thread: Mutex::default(),
            started_by: Mutex::default(),
        });
        let (weak, hub) = (Arc::downgrade(&me), Arc::downgrade(hub));
        let handle = std::thread::Builder::new()
            .name("ps3300-looper".into())
            .spawn(move || run(&weak, &hub, from, Outs { heard: heard_w, track: track_w, mix: mix_w }))
            .map_err(|e| format!("cannot start the looper: {e}"))?;
        *lock(&me.thread) = Some(handle);
        Ok(me)
    }

    /// The loop, read ahead so that it is heard in time.
    pub fn heard(&self) -> &Arc<HubInput> {
        &self.heard
    }

    /// The loop where it is heard, beside the synth input.
    pub fn track(&self) -> &Arc<HubInput> {
        &self.track
    }

    /// [`Looper::track`] on top of the synth input, or of the vocoder while it runs.
    pub fn with_synth(&self) -> &Arc<HubInput> {
        &self.with_synth
    }

    /// Whether the loop has sounded since `at`.
    pub fn sounded_since(&self, at: Instant) -> bool {
        self.track.index_at(at).is_some_and(|i| self.sounded.load(Ordering::SeqCst) > i)
    }

    /// The synth sample at `at`.
    fn index_at(&self, at: Instant) -> Result<u64, String> {
        if self.wrong_rate.load(Ordering::SeqCst) {
            return Err(self.status().problem.unwrap_or_else(|| "the synth input runs at another rate".into()));
        }
        let synth = lock(&self.synth).clone();
        if let Some(why) = synth.not_live_reason() {
            return Err(format!("the looper records the synth input, and {why}"));
        }
        synth.index_at(at).ok_or_else(|| "the synth input has delivered nothing yet".into())
    }

    /// The button, pressed at `at`: now, a beat just past, or one to come.
    pub fn press(&self, at: Instant) -> Result<LoopState, String> {
        self.timing.stop();
        let i = self.index_at(at)?;
        let mut deck = lock(&self.deck);
        deck.press(i)?;
        // Also stop a reservation which saw Empty while index_at ran.
        self.timing.stop();
        self.used.store(true, Ordering::SeqCst);
        Ok(deck.state())
    }

    /// When the first layer's recording began, while it records.
    pub fn began(&self) -> Option<Instant> {
        let from = lock(&self.deck).began()?;
        lock(&self.synth).instant_of(from)
    }

    pub fn stop(&self, at: Instant) {
        self.timing.stop();
        let i = lock(&self.synth).index_at(at).unwrap_or(0);
        lock(&self.deck).stop(i);
    }

    pub fn undo(&self) -> Result<(), String> {
        lock(&self.deck).undo()
    }

    pub fn redo(&self) -> Result<(), String> {
        lock(&self.deck).redo()
    }

    pub fn clear(&self) {
        self.timing.stop();
        lock(&self.deck).clear();
    }

    pub fn set_level_db(&self, db: f32) {
        let db = db.clamp(LEVEL_DB.0, LEVEL_DB.1);
        let gain = if db <= LEVEL_DB.0 { 0.0 } else { 10f32.powf(db / 20.0) };
        self.level.store(gain.to_bits(), Ordering::Relaxed);
    }

    fn set_delay_ms(&self, ms: f32) {
        self.delay.store(ms.clamp(0.0, MAX_DELAY_MS).to_bits(), Ordering::Relaxed);
    }

    /// Each layer that sounds and all of them together, to keep as files.
    pub fn sounds(&self) -> Result<LoopSounds, String> {
        self.sounds_for_export(true)
    }

    pub fn has_private_audio(&self) -> bool {
        lock(&self.deck).private
    }

    /// Recheck under the deck lock before copying or summing any layers.
    /// An overdub can turn private after the caller checked permission.
    pub fn sounds_for_export(&self, allow_private: bool) -> Result<LoopSounds, String> {
        let deck = lock(&self.deck);
        if deck.private && !allow_private {
            return Err("The loop now includes microphone audio. Check permission and save again.".into());
        }
        if deck.length() == 0 {
            return Err("there is no loop to keep".into());
        }
        Ok(deck.sounds())
    }

    pub fn status(&self) -> LoopStatus {
        let synth = lock(&self.synth).clone();
        let now = synth.written();
        let output = lock(&self.output).as_ref().filter(|o| o.is_live()).map(|o| o.device.clone());
        let mut problem = lock(&self.problem).clone();
        if self.wrong_rate.load(Ordering::SeqCst) {
            problem = Some(format!("the loop was recorded at {} Hz and the synth input now runs at another rate. Put it back, or clear the loop", self.sample_rate));
        }
        let deck = lock(&self.deck);
        let (layers, undone) = deck.layers();
        // At the moment the position is read for, so the two meet.
        let (take_from_s, take_s) = deck.take_s(now).unzip();
        let sr = self.sample_rate as f32;
        LoopStatus {
            state: deck.state(),
            length_s: deck.length() as f32 / sr,
            position_s: match deck.began() {
                Some(from) => now.saturating_sub(from) as f32 / sr,
                None => deck.position_s(now),
            },
            layers,
            undone,
            sounding: deck.sounding(),
            take_from_s,
            take_s,
            waiting: deck.waits(),
            heard_on: output,
            lead_ms: self.lead.load(Ordering::Relaxed) as f32 * 1000.0 / sr,
            delay_ms: f32::from_bits(self.delay.load(Ordering::Relaxed)),
            problem,
        }
    }

    /// Whether the output has something to play.
    fn sounding(&self) -> bool {
        lock(&self.deck).state() != LoopState::Empty
    }

    fn say(&self, why: Option<String>) {
        let mut now = lock(&self.problem);
        if *now != why {
            if let Some(w) = &why {
                tracing::warn!("looper: {w}");
            }
            *now = why;
        }
    }

    /// One look: the output there is to be, its delay and the level.
    fn look(&self, hear: &LoopHear) {
        self.set_level_db((hear.level_db)());
        let device = self.sounding().then(|| hear.hear.device()).flatten();
        if self.sounding() && device.is_none() {
            self.say(Some("not heard here: this computer has no output to play on".into()));
        }
        if let Some(d) = &device {
            self.set_delay_ms((hear.delay_ms)(d));
        }
        let playing = lock(&self.output).clone();
        let right = match (&playing, &device) {
            (None, None) => true,
            (Some(o), Some(d)) => o.device == *d && o.is_live() && o.plays(Some(&self.heard), None),
            _ => false,
        };
        if right {
            return;
        }
        if let Some(o) = playing {
            o.close();
            *lock(&self.output) = None;
        }
        let Some(device) = device else { return };
        match (hear.hear.devices.open)(&device, self.heard.clone(), None, Levels::new(0.0, 1.0)) {
            Ok(o) => {
                tracing::info!("looper heard on {device}");
                *lock(&self.output) = Some(o);
                self.say(None);
            }
            Err(e) => self.say(Some(format!("not heard on this computer: {e}"))),
        }
    }

    /// How far ahead of the synth input the output's sound is, samples: where the synth input is
    /// when a sample of the loop goes out, less where that sample stands.
    fn measured_lead(&self, synth: &HubInput) -> Option<i64> {
        let output = lock(&self.output).clone()?;
        let lead = stream_lead(&output, synth, self.base.load(Ordering::Relaxed))?;
        let delay = f64::from(f32::from_bits(self.delay.load(Ordering::Relaxed)));
        Some(lead + (delay / 1000.0 * f64::from(self.sample_rate)) as i64)
    }


    /// Record what is wanted up to synth sample `to`, as far as its source has got: the vocoder of
    /// `run`, or the synth.
    fn record_to(&self, to: u64, synth: &HubInput, run: Option<&VocoderRun>, src: &mut Vec<f32>) {
        loop {
            let Some(from) = lock(&self.deck).wants().filter(|f| *f < to) else { return };
            let end = to.min(from + BLOCK);
            src.clear();
            match run {
                Some(v) => {
                    let (sound, shift) = (v.output(), v.shift());
                    let ready = (sound.written() as i64 + shift).clamp(0, to as i64) as u64;
                    let late = to - ready.min(to) > (SOURCE_WAIT_S * f64::from(self.sample_rate)) as u64;
                    let end = if late { end } else { end.min(ready) };
                    if end <= from {
                        return;
                    }
                    let (a, b) = (from as i64 - shift, end.min(ready.max(from)) as i64 - shift);
                    src.resize((-a).clamp(0, (end - from) as i64) as usize, 0.0);
                    if b > a.max(0) && sound.read_into(a.max(0) as u64, b as u64, src).is_err() {
                        src.clear();
                    }
                    src.resize((end - from) as usize, 0.0);
                }
                None => {
                    if synth.read_into(from, end, src).is_err() {
                        src.clear();
                        src.resize((end - from) as usize, 0.0);
                    }
                }
            }
            let private = match run {
                Some(v) => !v.replays_voice() || v.synth().was_microphone(),
                None => synth.was_microphone(),
            };
            let mut deck = lock(&self.deck);
            if private && deck.wants() == Some(from) {
                deck.private = true;
                // The track also holds a rewind, even after the deck is cleared.
                // Mark it before any of this block can reach a session writer.
                self.track.mark_private();
            }
            deck.record(from, src);
        }
    }

    fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(o) = lock(&self.output).take() {
            o.close();
        }
        let handle = lock(&self.thread).take();
        if let Some(h) = handle.filter(|h| h.thread().id() != std::thread::current().id()) {
            let _ = h.join();
        }
    }
}

impl Drop for Looper {
    fn drop(&mut self) {
        self.close();
    }
}

fn stream_lead(output: &CallOutput, synth: &HubInput, base: i64) -> Option<i64> {
    let (first, on_stream, at) = output.played()?;
    let then = on_stream.and_then(|t| synth.stream_index_at(t)).or_else(|| synth.index_at(at).map(|i| i as i64))?;
    Some(then - (first as i64 + base))
}

const CLICKS: u64 = 6;
/// One click: a short 3 kHz tone that dies away, at a level that is heard and startles nobody.
const CLICK_S: f32 = 0.004;
const CLICK_HZ: f32 = 3000.0;
const CLICK_LEVEL: f32 = 0.15;
/// How far over the rest of what the microphone hears a click has to stand, as a ratio.
const CLICK_CLEAR: f32 = 12.0;

fn click(t: f32) -> f32 {
    if (0.0..CLICK_S).contains(&t) { (t * CLICK_HZ * std::f32::consts::TAU).sin() * (1.0 - t / CLICK_S) } else { 0.0 }
}

/// Where in `x` a click begins.
fn find_click(x: &[f32], sample_rate: u32) -> Option<usize> {
    let shape: Vec<f32> = (0..(CLICK_S * sample_rate as f32) as usize).map(|k| click(k as f32 / sample_rate as f32)).collect();
    // A place in 24 of a cycle is fine enough, and at 192 kHz saves most of the work.
    let step = (sample_rate as usize / (CLICK_HZ as usize * 24)).max(1);
    let places = 0..x.len().checked_sub(shape.len())? / step;
    let e: Vec<f32> = places.map(|p| x[p * step..].iter().step_by(step).zip(shape.iter().step_by(step)).map(|(a, b)| a * b).sum::<f32>().abs()).collect();
    let best = e.iter().copied().fold(0.0, f32::max);
    let mut sorted = e.clone();
    sorted.sort_by(f32::total_cmp);
    let usual = sorted.get(sorted.len() / 2).copied()?;
    if best <= 0.0 || best < CLICK_CLEAR * usual {
        return None;
    }
    // The first strong place, and the best within a click of it: a room gives the click back again,
    // later, and a tone also matches a few cycles off.
    let near = e.iter().position(|v| *v > 0.6 * best)?;
    let within = &e[near..e.len().min(near + shape.len() / step + 1)];
    within.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(p, _)| (near + p) * step)
}

/// The writing ends of the looper's three sounds.
struct Outs {
    heard: Writer,
    track: Writer,
    mix: Writer,
}

fn run(me: &Weak<Looper>, hub: &Weak<AudioHub>, mut done: u64, mut outs: Outs) {
    let (mut x, mut src, mut heard, mut track, mut mix) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let counters = Counters::default();
    let mut vocoded: Option<Feed> = None;
    loop {
        let (Some(l), Some(hub)) = (me.upgrade(), hub.upgrade()) else { return };
        if l.stop.load(Ordering::SeqCst) {
            return;
        }
        let mut synth = lock(&l.synth).clone();
        let was_wrong = l.wrong_rate.load(Ordering::SeqCst);
        if let Some(now) = hub.input(Role::Synth).filter(|i| i.is_open() && (was_wrong || !Arc::ptr_eq(i, &synth))) {
            let wrong = now.sample_rate != l.sample_rate;
            if wrong != l.wrong_rate.swap(wrong, Ordering::SeqCst) && wrong {
                tracing::warn!("looper: the synth input runs at {} Hz now and the loop at {}", now.sample_rate, l.sample_rate);
            }
            if !wrong {
                lock(&l.deck).cut();
                tracing::info!("looper follows the synth input to {}", now.device);
                done = now.written();
                l.base.store(done as i64 - l.heard.written() as i64, Ordering::Relaxed);
                *lock(&l.synth) = now.clone();
                synth = now;
            }
        }
        if synth.written() <= done {
            drop((l, hub));
            synth.wait_for_audio(done, Duration::from_millis(50));
            continue;
        }
        let to = synth.written().min(done + BLOCK);
        x.clear();
        if synth.read_into(done, to, &mut x).is_err() {
            done = synth.written();
            l.base.store(done as i64 - l.heard.written() as i64, Ordering::Relaxed);
            continue;
        }
        let n = x.len();
        let run = hub.vocoder_run();
        for b in [&mut heard, &mut track, &mut mix] {
            b.resize(n, 0.0);
        }
        let first = lock(&l.deck).state() == LoopState::Recording;
        if first {
            l.record_to(to, &synth, run.as_deref(), &mut src);
        }
        let lead = l.measured_lead(&synth).unwrap_or_else(|| l.lead.load(Ordering::Relaxed));
        let volume = f32::from_bits(l.level.load(Ordering::Relaxed));
        lock(&l.deck).play(done, lead, volume, &mut heard, &mut track);
        if !first {
            l.record_to(to, &synth, run.as_deref(), &mut src);
        }
        l.lead.store(lead, Ordering::Relaxed);
        match run {
            Some(v) => {
                if vocoded.as_ref().is_none_or(|f| !Arc::ptr_eq(f.input(), v.output())) {
                    vocoded = Some(Feed::new(v.output().clone()));
                }
                if let Some(f) = vocoded.as_mut() {
                    f.pull(&mut mix, &counters);
                }
            }
            None => {
                vocoded = None;
                mix.copy_from_slice(&x);
            }
        }
        for (m, t) in mix.iter_mut().zip(&track) {
            *m += t;
        }
        if let Some(k) = track.iter().rposition(|t| *t != 0.0) {
            l.sounded.store(l.track.written() + k as u64 + 1, Ordering::SeqCst);
        }
        // Stamped with when the synth's own samples came in, so a recording and the echo canceller
        // find the same moment in both.
        let at = synth.instant_of(to).unwrap_or_else(Instant::now);
        for (out, x) in [(&mut outs.heard, &heard), (&mut outs.track, &track), (&mut outs.mix, &mix)] {
            out.push_block(x.iter().copied(), None, at);
        }
        done = to;
    }
}

impl AudioHub {
    /// The looper, once something started one.
    pub fn looper(&self) -> Option<Arc<Looper>> {
        lock(&self.looper.0).clone()
    }

    /// The looper, started on the synth input when there is none. Refused with no synth input open.
    /// A looper with no loop gives way to a new one when the synth input's rate has changed.
    pub fn start_looper(self: &Arc<Self>, hear: LoopHear) -> Result<Arc<Looper>, String> {
        let mut slot = lock(&self.looper.0);
        let synth = self.input(Role::Synth).filter(|i| i.is_open());
        if let Some(l) = slot.as_ref() {
            let moved = synth.as_ref().is_some_and(|s| s.sample_rate != l.sample_rate);
            if !(moved && lock(&l.deck).state() == LoopState::Empty) {
                return Ok(l.clone());
            }
        }
        let Some(synth) = synth else {
            let why = "the looper records the synth's audio input, and it is not open";
            tracing::warn!("looper refused: {why}");
            return Err(why.into());
        };
        let looper = Looper::start(self, synth.clone())?;
        tracing::info!("looper ready on {} at {} Hz", synth.device, synth.sample_rate);
        *slot = Some(looper.clone());
        drop(slot);
        if hear.hear.devices.watch {
            let weak = Arc::downgrade(&looper);
            std::thread::Builder::new()
                .name("ps3300-looper-watch".into())
                .spawn(move || {
                    while let Some(l) = weak.upgrade().filter(|l| !l.stop.load(Ordering::SeqCst)) {
                        l.look(&hear);
                        drop(l);
                        std::thread::sleep(WATCH_EVERY / 5);
                    }
                })
                .map_err(|e| format!("cannot start the looper's watcher: {e}"))?;
        }
        Ok(looper)
    }

    /// The synth, or the vocoder while it runs, with the loop on top: what a call hears once
    /// something was looped.
    pub(crate) fn looped(&self) -> Option<Arc<HubInput>> {
        let synth = self.input(Role::Synth).filter(|i| i.is_live())?;
        let looper = self.looper().filter(|l| l.used.load(Ordering::SeqCst) && l.sample_rate == synth.sample_rate)?;
        Some(looper.with_synth.clone())
    }

    /// What the synth's speakers and the loop's play together, to be taken out of a microphone:
    /// the synth input, with the loop on it once something was looped. While the vocoder runs it
    /// is the synth alone, which the loop's sound then has no place beside.
    pub fn synth_and_loop(&self) -> Option<Arc<HubInput>> {
        match self.vocoder_run() {
            Some(_) => None,
            None => self.looped(),
        }
        .or_else(|| self.input(Role::Synth))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::CallDevices;

    const SR: u32 = 8000;
    const FADE: usize = 80;

    /// A deck and the input it is played from: every step is a block in, a block out.
    struct Rig {
        deck: Deck,
        input: Vec<f32>,
        at: usize,
        heard: Vec<f32>,
        track: Vec<f32>,
        lead: i64,
    }

    impl Rig {
        fn new(input: Vec<f32>) -> Self {
            Self { deck: Deck::new(SR), input, at: 0, heard: Vec::new(), track: Vec::new(), lead: 0 }
        }

        fn record(&mut self, to: usize) {
            while let Some(from) = self.deck.wants().filter(|f| *f < to as u64) {
                self.deck.record(from, &self.input[from as usize..to]);
            }
        }

        fn to(&mut self, end: usize) {
            while self.at < end {
                let n = 64.min(end - self.at);
                let first = self.deck.state() == LoopState::Recording;
                if first {
                    self.record(self.at + n);
                }
                let (mut h, mut t) = (vec![0.0; n], vec![0.0; n]);
                self.deck.play(self.at as u64, self.lead, 1.0, &mut h, &mut t);
                if !first {
                    self.record(self.at + n);
                }
                self.heard.extend(h);
                self.track.extend(t);
                self.at += n;
            }
        }

        fn press(&mut self, at: usize) {
            self.to(at);
            self.deck.press(at as u64).unwrap();
        }
    }

    /// One click at each of `at`.
    fn clicks(n: usize, at: &[usize]) -> Vec<f32> {
        let mut x = vec![0.0; n];
        for i in at {
            x[*i] = 0.5;
        }
        x
    }

    fn found(x: &[f32]) -> Vec<usize> {
        x.iter().enumerate().filter(|(_, v)| v.abs() > 0.2).map(|(i, _)| i).collect()
    }

    /// The loop comes round to the sample, and what is played over it lands where it was played,
    /// every time round. Seen failing with the layer laid down one sample late.
    #[test]
    fn a_loop_comes_round_to_the_sample_and_a_layer_lands_where_it_was_played() {
        let mut r = Rig::new(clicks(40_000, &[2500, 10_000 + 3000]));
        r.press(2000);
        r.press(6000);
        r.press(12_000);
        r.press(14_500);
        r.to(26_000);
        assert_eq!(r.deck.layers(), (2, 0));
        // The first layer 500 in, the second at 13,000, which is 3000 in.
        assert_eq!(found(&r.track), [6500, 10_500, 14_500, 17_000, 18_500, 21_000, 22_500, 25_000]);
    }

    /// Read ahead by what the output delays it, the loop is heard where it belongs. Seen failing
    /// with the lead left out.
    #[test]
    fn it_is_read_ahead_by_the_outputs_delay() {
        let mut r = Rig::new(clicks(30_000, &[2500]));
        r.lead = 300;
        r.press(2000);
        r.press(6000);
        r.to(20_000);
        assert_eq!(found(&r.heard), [6200, 10_200, 14_200, 18_200], "each 300 before 6500 and on");
        assert_eq!(found(&r.track), [6500, 10_500, 14_500, 18_500], "a recording has it where it is heard");
    }

    /// No step where the end meets the start, whatever was sounding there. Seen failing with the
    /// end left as it was played.
    #[test]
    fn the_seam_has_no_step() {
        let input: Vec<f32> = (0..30_000).map(|i| 0.5 * (i as f32 * 0.0917).sin()).collect();
        let most = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        let plain = most(&input);
        let mut r = Rig::new(input);
        // 57 and a half waves, so the end is the start upside down.
        r.press(2000);
        r.press(5940);
        r.to(20_000);
        let step = most(&r.track[6100..]);
        assert!(step < 1.6 * plain, "{step} against {plain} in the sound itself");
    }

    /// A layer undone is silent and comes back as it was; a new layer takes its place; the first is
    /// Clear's to take. Seen failing with undo left to the last layer alone.
    #[test]
    fn layers_are_undone_and_put_back() {
        let mut r = Rig::new(clicks(80_000, &[2500, 7000, 11_500]));
        r.press(2000);
        r.press(6000);
        for (a, b) in [(6500, 9000), (11_000, 13_000)] {
            r.press(a);
            r.press(b);
        }
        r.to(14_000);
        let round = |r: &mut Rig| {
            let from = r.at.next_multiple_of(4000) + 2000;
            r.to(from + 4000);
            found(&r.track[from..from + 4000])
        };
        assert_eq!(round(&mut r), [500, 1000, 1500]);
        r.deck.undo().unwrap();
        assert_eq!(round(&mut r), [500, 1000]);
        r.deck.undo().unwrap();
        assert_eq!(round(&mut r), [500]);
        assert!(r.deck.undo().unwrap_err().contains("Clear"));
        r.deck.redo().unwrap();
        assert_eq!(round(&mut r), [500, 1000]);
        assert_eq!(r.deck.layers(), (2, 1));
        // A layer played now takes the place of the one undone.
        let at = r.at;
        r.input[at + 700] = 0.5;
        r.press(at);
        r.press(at + 1000);
        assert_eq!(round(&mut r).len(), 3);
        assert_eq!(r.deck.layers(), (3, 0));
        assert!(r.deck.redo().is_err());
        // Undone while it is being played, it is the one that goes.
        r.press(r.at);
        r.to(r.at + 500);
        r.deck.undo().unwrap();
        r.to(r.at + 500);
        assert_eq!((r.deck.layers(), r.deck.state()), ((3, 1), LoopState::Playing));
    }

    /// Stop keeps the loop and a press starts it from its beginning; Clear leaves nothing, and both
    /// fall silent without a step. Seen failing with the sound cut at once.
    #[test]
    fn stop_keeps_it_and_clear_takes_it() {
        let mut r = Rig::new(vec![0.5; 60_000]);
        r.press(2000);
        r.press(6000);
        r.to(8000);
        r.deck.stop(8000);
        r.to(9000);
        assert_eq!(r.deck.state(), LoopState::Stopped);
        assert!(r.track[8000 + FADE + 1..].iter().all(|x| *x == 0.0));
        let step = r.track[7000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(step < 0.02, "{step}");
        r.press(9500);
        r.to(10_000);
        assert!((r.deck.position_s(10_000) - 0.0625).abs() < 1e-6, "from its beginning: {}", r.deck.position_s(10_000));
        r.deck.clear();
        assert_eq!(r.deck.state(), LoopState::Empty);
        r.to(11_000);
        assert_eq!((r.deck.length(), r.deck.layers()), (0, (0, 0)));
        assert!(r.track[10_000 + FADE + 1..].iter().all(|x| *x == 0.0));
        // Stop while the first layer records closes it and stays silent.
        r.press(12_000);
        r.to(16_000);
        r.deck.stop(16_000);
        r.to(18_000);
        assert_eq!((r.deck.state(), r.deck.length()), (LoopState::Stopped, 4000));
        assert!(r.track[12_000..].iter().all(|x| *x == 0.0));
    }

    /// A press for a beat just gone cuts the loop there, and one for a beat to come waits for it:
    /// the length is the beats' either way. Seen failing with the close put where the press came.
    #[test]
    fn it_starts_and_closes_on_a_beat_gone_or_to_come() {
        for (pressed, beat) in [(6200, 6000), (5400, 6000)] {
            let mut r = Rig::new(clicks(30_000, &[2500, 6100]));
            // Pressed at 2150 for the beat at 2000.
            r.to(2150);
            r.deck.press(2000).unwrap();
            r.to(pressed);
            r.deck.press(beat).unwrap();
            assert_eq!(r.deck.waits(), beat > pressed as u64);
            r.to(15_000);
            assert_eq!(r.deck.length(), 4000, "pressed at {pressed}");
            assert_eq!(found(&r.track), [6500, 10_500, 14_500]);
        }
    }

    /// The layer being recorded begins where it was pressed and ends where the loop is, more than once
    /// round too, and the first one begins with the loop. Nothing is given for a press on a beat to
    /// come, for a layer that has closed, or when none is recorded.
    #[test]
    fn a_layer_being_recorded_tells_where_it_began_and_how_long_it_ran() {
        let mut r = Rig::new(vec![0.1; 40_000]);
        let s = |samples: usize| samples as f32 / SR as f32;
        assert_eq!(r.deck.take_s(0), None);
        r.to(1000);
        r.deck.press(2000).unwrap();
        assert_eq!(r.deck.take_s(1500), None, "its beat is still to come");
        r.to(5000);
        assert_eq!(r.deck.take_s(5000), Some((0.0, s(3000))));
        r.press(6000);
        r.to(9000);
        assert_eq!(r.deck.take_s(9000), None, "it plays");
        r.press(9000);
        // The loop came round at 6000 and at 10,000.
        for at in [9500, 12_000, 14_600] {
            r.to(at);
            let (from, ran) = r.deck.take_s(at as u64).unwrap();
            assert_eq!((from, ran), (s(3000), s(at - 9000)));
            assert!(((from + ran) % s(4000) - r.deck.position_s(at as u64)).abs() < 1e-5, "at {at} it ends where the loop is");
        }
        r.deck.press(14_600).unwrap();
        assert_eq!(r.deck.take_s(14_640), Some((s(3000), s(5600))), "over, and still being laid down");
        r.to(15_000);
        assert_eq!((r.deck.layers(), r.deck.take_s(15_000)), ((2, 0), None));
    }

    /// Each layer tells where in the loop it sounds: at its notes and not between them, a note over
    /// the seam at both ends, and the one undone no more. A layer of silence sounds nowhere.
    #[test]
    fn a_layer_tells_where_it_sounds() {
        let mut x = vec![0.0; 60_000];
        for (from, to) in [(3000, 4000), (13_600, 14_400), (22_000, 23_000)] {
            for (i, s) in x[from..to].iter_mut().enumerate() {
                *s = if i % 2 == 0 { 0.3 } else { -0.3 };
            }
        }
        // Far under the note, as an input's own noise is.
        x.iter_mut().step_by(3).for_each(|s| *s += 0.0002);
        let mut r = Rig::new(x);
        r.press(2000);
        r.press(6000);
        // The loop came round at 14,000.
        r.press(13_000);
        r.press(15_000);
        r.press(30_000);
        r.press(33_000);
        r.to(35_000);
        let near = |got: &Sounding, want: &[(f32, f32)]| {
            assert_eq!(got.len(), want.len(), "{got:?} for {want:?}");
            for (g, w) in got.iter().zip(want) {
                assert!((g.0 - w.0).abs() < 0.05 && (g.1 - w.1).abs() < 0.05, "{got:?} for {want:?}");
            }
        };
        let all = r.deck.sounding();
        assert_eq!(all.len(), 3);
        near(&all[0], &[(0.25, 0.5)]);
        near(&all[1], &[(0.0, 0.1), (0.9, 1.0)]);
        near(&all[2], &[]);
        r.deck.undo().unwrap();
        assert_eq!(r.deck.sounding().len(), 2);
    }

    /// A press for now lands a moment ahead of the samples that have come in, and is not shown as
    /// waiting for a beat. Seen failing with any press ahead of them called a wait.
    #[test]
    fn a_press_for_now_waits_for_no_beat() {
        let mut r = Rig::new(clicks(30_000, &[2500]));
        r.to(2000);
        r.deck.press(2100).unwrap();
        assert!(!r.deck.waits(), "starting now");
        r.to(6000);
        r.deck.press(6100).unwrap();
        assert!(!r.deck.waits(), "closing now");
        r.to(8000);
        assert_eq!((r.deck.state(), r.deck.length()), (LoopState::Playing, 4000));
    }

    /// Samples read before a Clear are no part of a loop begun after it. Seen failing with any
    /// samples taken for the ones wanted.
    #[test]
    fn samples_of_a_take_that_ended_are_left_out() {
        let mut d = Deck::new(16_000);
        d.press(2000).unwrap();
        let was = d.wants().unwrap();
        d.clear();
        d.press(5000).unwrap();
        let wants = d.wants().unwrap();
        d.record(was, &[0.9; 100]);
        assert_eq!(d.wants(), Some(wants));
        d.record(wants, &[0.1; 100]);
        assert_eq!(d.wants(), Some(wants + 100));
    }

    /// The shortest and the longest loop, and the most layers. Seen failing with the longest let
    /// run on.
    #[test]
    fn it_keeps_to_its_limits() {
        let longest = (MAX_S * SR as f32) as usize;
        let mut r = Rig::new(vec![0.0; longest + 60_000]);
        r.press(1000);
        r.to(1500);
        assert!(r.deck.press(1500).unwrap_err().contains("still recording"));
        r.to(1000 + longest + 200);
        assert_eq!((r.deck.state(), r.deck.length()), (LoopState::Playing, longest));
        r.deck.clear();
        r.to(r.at + 200);
        let at = r.at;
        r.press(at);
        r.press(at + 4000);
        for _ in 1..MAX_LAYERS {
            let at = r.at + 200;
            r.press(at);
            r.press(at + 200);
            r.to(at + 600);
        }
        assert_eq!(r.deck.layers().0, MAX_LAYERS);
        assert!(r.deck.press(r.at as u64).unwrap_err().contains("undo one"));
    }

    /// Layers that add up past full scale are bent, not clipped, and quiet ones are untouched.
    #[test]
    fn a_tall_stack_stays_under_full_scale() {
        assert_eq!(bend(0.5), 0.5);
        let mut last = 0.0;
        for k in 0..400 {
            let y = bend(k as f32 * 0.01);
            assert!(y <= 1.0 && y >= last, "{k}: {y} after {last}");
            last = y;
        }
    }

    #[test]
    fn a_click_is_found_under_a_room() {
        let sr = 48_000;
        let mut x: Vec<f32> = (0..9000).map(|i| 0.002 * ((i * 7919 % 1000) as f32 / 500.0 - 1.0)).collect();
        for (at, g) in [(3000, 0.05), (3900, 0.03)] {
            for k in 0..192 {
                x[at + k] -= g * click(k as f32 / sr as f32);
            }
        }
        let k = find_click(&x, sr).unwrap();
        assert!(k.abs_diff(3000) <= 2, "{k}");
        assert_eq!(find_click(&x[4200..], sr), None, "noise alone is no click");
    }

    /// On the hub: pressed twice it plays on an output read ahead by that output's delay, its track
    /// and the call have it beside the synth, and an input at another rate is said. Seen failing
    /// with the kept delay left out of the reading place.
    #[test]
    fn it_runs_on_the_hub() {
        use std::sync::atomic::AtomicBool;
        let hub = Arc::new(AudioHub::new());
        let (synth, mut w) = HubInput::synthetic("Synth", 0, SR);
        hub.insert(Role::Synth, synth.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let feeder = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let (begin, mut sent) = (Instant::now(), 0usize);
                while !stop.load(Ordering::SeqCst) {
                    let due = (begin.elapsed().as_secs_f64() * f64::from(SR)) as usize;
                    while sent + 40 <= due {
                        w.push(&(0..40).map(|k| if (sent + k) % 4000 == 0 { 0.5 } else { 0.01 }).collect::<Vec<_>>());
                        sent += 40;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };
        assert!(synth.wait_for_audio(400, Duration::from_secs(2)));
        let devices = Arc::new(CallDevices {
            list: Box::new(Vec::new),
            open: Box::new(|name, synth, voice, levels| {
                let o = CallOutput::synthetic(name, synth, voice, levels);
                let (mut m, weak) = (o.mixer(), Arc::downgrade(&o));
                std::thread::spawn(move || {
                    // Pace both fake devices by sample count. Sleeping a full
                    // block after each pull adds callback work and every late
                    // wake to the output's lead, even when the input keeps up.
                    let period = Duration::from_secs_f64(40.0 / f64::from(SR));
                    let mut due = Instant::now();
                    while let Some(o) = weak.upgrade() {
                        m.next(40);
                        o.mark_played(&m, 40);
                        drop(o);
                        due += period;
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                });
                Ok(o)
            }),
            default: || Some("Phones".into()),
            installed: || false,
            watch: true,
        });
        let hear = LoopHear { hear: Hear::plain(devices, true), level_db: Box::new(|| 0.0), delay_ms: Box::new(|d| if d == "Phones" { 100.0 } else { 0.0 }) };
        let l = hub.start_looper(hear).unwrap();
        assert_eq!(l.status(), LoopStatus { lead_ms: l.status().lead_ms, delay_ms: l.status().delay_ms, ..LoopStatus::default() });
        l.press(Instant::now()).unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        l.press(Instant::now()).unwrap();
        std::thread::sleep(Duration::from_millis(1200));
        let s = l.status();
        assert_eq!((s.state, s.layers, s.heard_on.as_deref(), s.problem.clone()), (LoopState::Playing, 1, Some("Phones"), None));
        assert!((0.9..1.2).contains(&s.length_s), "{s:?}");
        // The output's own buffers on top of the 100 ms kept for it.
        assert!((100.0..180.0).contains(&s.lead_ms), "{s:?}");
        assert!(l.track().last_seconds(1.0).iter().any(|x| *x > 0.2), "its track has the loop");
        let both = hub.synth_and_loop().unwrap();
        assert_eq!(both.device, MIX_NAME);
        assert!(both.last_seconds(1.0).iter().filter(|x| **x > 0.2).count() >= 2, "the synth's click and the loop's");
        l.stop(Instant::now());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(l.status().state, LoopState::Stopped);
        let (other, mut ow) = HubInput::synthetic("Other", 0, 2 * SR);
        ow.push(&[0.0; 80]);
        hub.insert(Role::Synth, other);
        std::thread::sleep(Duration::from_millis(200));
        assert!(l.press(Instant::now()).unwrap_err().contains("another rate"));
        assert_eq!(l.status().layers, 1, "the loop is kept");
        stop.store(true, Ordering::SeqCst);
        feeder.join().unwrap();
    }
}
