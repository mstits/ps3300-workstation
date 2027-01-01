//! Say a recording: a part of a WAV, [`MOST_S`] at most, is planned as a sentence that the synth says
//! from a key, and kept in the phrases folder. The window's page of that name and voice_to_gesture's
//! `say_from_a_key` both come here. The crate `ps3300_plan` plans. Here a recording is chosen, read, cut
//! and brought to the planner's rate, and what comes back is checked, named and kept.
//!
//! Planning takes seconds. It runs on a thread of its own that lets the rest of the app go first
//! ([`behind_the_rest`]), one at a time whoever asked ([`Desk`]), and holds no lock while it works. It sounds
//! nothing and sends nothing, so PANIC, a run, a job, a lost synth and control changing hands leave it
//! alone. These end it, and then there is no file:
//! - Cancel in the window, and cancel_job;
//! - the drop of its [`Learning`]: the window closing, or the server going with the job that follows it;
//! - a clip that cannot be planned, a planner that breaks, and a name taken meanwhile.
//!
//! The planner asks all along whether to go on, so the work ends a moment after it is told to. A cancel
//! and the save cannot both win ([`Halt`]): there is a whole sentence or none.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use ps3300_audio::{voice, wav};
use ps3300_core::phrase::{self, NAME_MAX, Phrase, Store};
use rmcp::ErrorData;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::input_files::private_take;
use crate::poison::lock;
use crate::server::{Ps3300McpServer, fail, fail_json, ok};
use crate::voice_tools::{MAX_READ_S, VoiceTake, load_take};

/// The longest part that is learned, s.
pub const MOST_S: f64 = 4.0;
/// The most characters of what it says.
pub const SAYS_MAX: usize = 200;
/// The most recordings listed of the input folder, and of the app's own.
pub const MOST_LISTED: usize = 200;
/// How many folders deep recordings are looked for, and how many files and folders are looked at in each
/// of the two.
const DEPTH: usize = 4;
const MOST_LOOKED_AT: usize = 10_000;
/// How many channels of a recording are looked at one by one.
const MOST_CHANNELS: u16 = 8;
/// A channel whose peak is under this share of the loudest one's is next to nothing in what is learned.
/// An 8-bit channel with nothing on it goes one step up and back, and would read as cut flat.
const FAINT_CHANNEL: f32 = 0.1;
/// The rate the planner reads, samples a second.
const PLAN_RATE: u32 = 48_000;
/// What the player reads when the planner or its file is at fault and not the recording.
const BROKE: &str = "The app could not make a sentence of this: try another part of the recording.";
const NOT_SAVED: &str = "The app could not save this sentence: see whether the disk is full, then learn it again.";
const GONE: &str = "The app cannot find this recording any more: choose another.";

/// Plans a clip at 48000 samples a second. It is given the samples, what they say and who made the plan.
/// It tells what it is doing and how far it is, 0 to 1, and goes on for as long as the answer is true.
pub type Planner = dyn Fn(&[f64], &str, &str, &mut dyn FnMut(&'static str, f32) -> bool) -> Result<String, Unplanned> + Send + Sync;

/// Why there is no plan.
#[derive(Debug, Clone, PartialEq)]
pub enum Unplanned {
    /// It was told not to go on.
    Stopped,
    /// A sentence with what a person can do about it.
    Why(String),
}

fn planned(samples: &[f64], says: &str, made_by: &str, go_on: &mut dyn FnMut(&'static str, f32) -> bool) -> Result<String, Unplanned> {
    let clip = ps3300_plan::Clip { samples, sample_rate: PLAN_RATE as usize };
    let words = ps3300_plan::Words { says, made_by };
    ps3300_plan::phrase_of(clip, words, &mut |at: ps3300_plan::Progress| go_on(doing(at.stage), at.done)).map_err(|why| match why {
        ps3300_plan::Error::Stopped => Unplanned::Stopped,
        why => Unplanned::Why(why.to_string()),
    })
}

fn doing(stage: ps3300_plan::Stage) -> &'static str {
    match stage {
        ps3300_plan::Stage::Listening => "Listening to the recording",
        ps3300_plan::Stage::Voice => "Working out the voice",
        ps3300_plan::Stage::Noise => "Working out the breaths and consonants",
        ps3300_plan::Stage::Writing => "Writing the sentence",
    }
}

/// Whether a sentence can be kept in `store` as `name`, or what to do about it.
pub fn name_is_free(store: &Store, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Give it a name.".into());
    }
    if phrase::check_name(name).is_err() {
        return Err(format!("A name takes up to {NAME_MAX} letters, digits, spaces, hyphens and underscores."));
    }
    if store.has(name) {
        return Err(format!("There is a sentence called “{name}” already: choose another name."));
    }
    Ok(())
}

/// A recording that can be learned from.
#[derive(Debug, Clone, PartialEq)]
pub struct Offered {
    pub path: PathBuf,
    /// Where it lies in its folder, without `.wav`.
    pub name: String,
    /// The app recorded it from the synth. The others are in the input folder.
    pub own: bool,
    pub seconds: f64,
}

/// The first minute of `samples`, with nothing for what is no number.
fn first_minute(mut samples: Vec<f32>, rate: u32) -> Vec<f32> {
    samples.truncate((MAX_READ_S * rate as f32) as usize);
    samples.shrink_to_fit();
    samples.iter_mut().filter(|x| !x.is_finite()).for_each(|x| *x = 0.0);
    samples
}

/// A recording as one channel: all of it, or its first minute.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    samples: Arc<[f32]>,
    rate: u32,
    /// The channels it is the mean of, where there is more than one.
    channels: Arc<[Vec<f32>]>,
    /// Its file, for a performance that says the sentence (`crate::made_from`).
    path: Option<PathBuf>,
}

impl Recording {
    fn new(samples: Vec<f32>, rate: u32) -> Result<Self, String> {
        let samples = first_minute(samples, rate);
        if samples.is_empty() {
            return Err("There is nothing in this recording: choose another.".into());
        }
        Ok(Self { samples: samples.into(), rate, channels: Arc::default(), path: None })
    }

    /// With the channels it is the mean of. `read` gives one by its number, from 0, while there is one.
    fn mean_of(self, read: impl Fn(u16) -> Option<Vec<f32>>) -> Self {
        let read = |c| Some(first_minute(read(c)?, self.rate));
        // A file of one channel is told by its header, and is not read again.
        let others: Vec<Vec<f32>> = (1..MOST_CHANNELS).map_while(read).collect();
        let first = if others.is_empty() { None } else { read(0) };
        Self { channels: first.into_iter().chain(others).collect(), ..self }
    }

    fn of(self, path: PathBuf) -> Self {
        Self { path: Some(path), ..self }
    }

    /// How much of it was read, s.
    pub fn seconds(&self) -> f64 {
        self.samples.len() as f64 / f64::from(self.rate)
    }

    /// Whether it goes on past what was read.
    pub fn is_cut(&self) -> bool {
        self.seconds() >= f64::from(MAX_READ_S)
    }

    /// The power in every 10 ms.
    fn power(&self) -> (usize, Vec<f64>) {
        let hop = (self.rate as usize / 100).max(1);
        (hop, self.samples.chunks(hop).map(|c| c.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / c.len() as f64).collect())
    }

    /// Its level from start to end in at most `steps` even steps, 0 to 1 at the loudest.
    pub fn level(&self, steps: usize) -> Vec<f32> {
        let power = self.power().1;
        let level: Vec<f64> = power.chunks(power.len().div_ceil(steps.max(1)).max(1)).map(|c| (c.iter().sum::<f64>() / c.len() as f64).sqrt()).collect();
        let loudest = level.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
        level.iter().map(|v| (v / loudest) as f32).collect()
    }

    /// The part to offer first, from and to, s: all of it, or the loudest [`MOST_S`] of a longer one.
    pub fn loudest(&self) -> [f64; 2] {
        if self.seconds() <= MOST_S {
            return [0.0, self.seconds()];
        }
        let (hop, power) = self.power();
        let span = (MOST_S * f64::from(self.rate) / hop as f64) as usize;
        let mut sum: f64 = power.iter().take(span).sum();
        let (mut most, mut from) = (sum, 0);
        for end in span..power.len() {
            sum += power[end] - power[end - span];
            if sum > most {
                (most, from) = (sum, end + 1 - span);
            }
        }
        let from = ((from * hop) as f64 / f64::from(self.rate)).min(self.seconds() - MOST_S);
        [from, from + MOST_S]
    }

    /// Which samples lie between two times, s.
    fn part(&self, [from, to]: [f64; 2]) -> Result<Range<usize>, String> {
        let at = |s: f64| ((s * f64::from(self.rate)).round() as usize).min(self.samples.len());
        let part = at(from)..at(to);
        if part.is_empty() {
            return Err("Mark a part of the recording first.".into());
        }
        let seconds = part.len() as f64 / f64::from(self.rate);
        if seconds > MOST_S + 0.01 {
            return Err(format!("The part is {seconds:.1} s long: choose {MOST_S} s of it or less."));
        }
        Ok(part)
    }
}

/// A sentence that was learned.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub name: String,
    pub seconds: f64,
    /// The key that says it at the recording's pitch.
    pub key: u8,
}

/// Where the work is.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// What it does now, in words, and how much of the whole is done, 0 to 1.
    Works { doing: &'static str, done: f32 },
    Kept(Kept),
    /// It was cancelled before anything was kept.
    Stopped,
    /// Why nothing was kept, and what to do about it.
    Failed(String),
}

const WORKS: u8 = 0;
const HALTED: u8 = 1;
const KEEPS: u8 = 2;

/// Who came first, the cancel or the save. The other then does nothing.
#[derive(Debug, Default)]
struct Halt(AtomicU8);

impl Halt {
    /// Nothing is kept from here on. False if it is being kept already.
    fn now(&self) -> bool {
        self.0.compare_exchange(WORKS, HALTED, Ordering::AcqRel, Ordering::Acquire).is_ok() || self.asked()
    }

    fn asked(&self) -> bool {
        self.0.load(Ordering::Acquire) == HALTED
    }

    /// It is kept from here on, unless it was halted.
    fn keeps(&self) -> bool {
        self.0.compare_exchange(WORKS, KEEPS, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
}

/// A sentence being learned. Dropping it ends the work.
#[derive(Debug)]
pub struct Learning {
    name: String,
    halt: Arc<Halt>,
    step: watch::Receiver<Step>,
}

impl Learning {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn now(&self) -> Step {
        self.step.borrow().clone()
    }

    /// End it, so that nothing is kept. False if it was kept before this came. It is over once
    /// [`Learning::now`] says so, a step of the planner later.
    pub fn halt(&self) -> bool {
        self.halt.now()
    }

    /// Whether it was told to end.
    pub fn is_halted(&self) -> bool {
        self.halt.asked()
    }

    /// Where it is at its next move.
    async fn next(&mut self) -> Step {
        // An error says the thread is gone, and it told how it ended before it went.
        let _ = self.step.changed().await;
        self.step.borrow_and_update().clone()
    }
}

impl Drop for Learning {
    fn drop(&mut self) {
        self.halt.now();
    }
}

/// The one planner's desk, shared by every clone of a server: the window and every session wait for the
/// same one.
#[derive(Clone)]
pub(crate) struct Desk {
    /// The sentence being learned, if any.
    learning: Arc<Mutex<Option<String>>>,
    planner: Arc<Planner>,
}

impl Default for Desk {
    fn default() -> Self {
        Self { learning: Arc::default(), planner: Arc::new(planned) }
    }
}

/// What the planner's thread holds. When it goes, by whatever way, the desk is free and `end` is told.
struct AtDesk {
    learning: Arc<Mutex<Option<String>>>,
    tell: watch::Sender<Step>,
    end: Step,
}

impl Drop for AtDesk {
    fn drop(&mut self) {
        let name = lock(&self.learning, "the sentence being learned").take().unwrap_or_default();
        let end = std::mem::replace(&mut self.end, Step::Stopped);
        match &end {
            Step::Kept(kept) => tracing::info!("learned the sentence {name:?}, {:.2} s, home key {}", kept.seconds, kept.key),
            Step::Failed(why) if std::thread::panicking() => tracing::warn!("learning the sentence {name:?} broke off: {why}"),
            Step::Failed(why) => tracing::warn!("the sentence {name:?} was not learned: {why}"),
            _ => tracing::info!("learning the sentence {name:?} was stopped, and nothing was kept"),
        }
        self.tell.send_replace(end);
    }
}

/// Run `work` on a thread of its own that lets the window, the audio and the 10 ms ticks go first. On
/// macOS that is the utility class, for work whose progress a person watches: it gives way to the rest
/// and still moves on a busy machine, where a thread with a low priority of its own came to a stop
/// (2026-12-30, 16 cores under a load of 110). A thread that `work` starts does not inherit it.
fn behind_the_rest(work: impl FnOnce() + Send + 'static) {
    // A panic that reached the system's own frames would end the app.
    let work = move || drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)));
    #[cfg(target_os = "macos")]
    {
        use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
        DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(DispatchQoS::Utility)).exec_async(work);
    }
    #[cfg(not(target_os = "macos"))]
    if let Err(e) = std::thread::Builder::new().spawn(work) {
        tracing::warn!("no thread to learn a sentence on: {e}");
    }
}

/// What is to be learned.
struct Task {
    clip: Vec<f32>,
    /// The same part of each channel, where there is more than one.
    channels: Vec<Vec<f32>>,
    rate: u32,
    name: String,
    says: String,
}

impl Task {
    fn seconds(&self) -> f64 {
        self.clip.len() as f64 / f64::from(self.rate)
    }

    /// Whether the peaks are cut off flat, in what is learned or in a channel that is heard in it. The
    /// planner looks for this too, but at its own rate, and in the mean of two channels, they are no
    /// longer flat.
    fn is_distorted(&self) -> bool {
        let peak = |x: &[f32]| x.iter().fold(0.0, |most: f32, v| most.max(v.abs()));
        let faint = FAINT_CHANNEL * self.channels.iter().map(|x| peak(x)).fold(0.0, f32::max);
        std::iter::once(&self.clip).chain(self.channels.iter().filter(|x| peak(x) >= faint)).any(|x| {
            let recorded: Vec<f64> = x.iter().copied().map(f64::from).collect();
            ps3300_plan::is_clipped(&ps3300_plan::Clip { samples: &recorded, sample_rate: self.rate as usize })
        })
    }

    fn made_by(&self) -> String {
        format!("the app, from {:.2} s of a recording (crc32 {:08x})", self.seconds(), wav::samples_crc32(&self.clip))
    }
}

impl Desk {
    /// Start on `task`, unless another is being learned.
    fn start(&self, store: Store, task: Task) -> Result<Learning, String> {
        let name = task.name.clone();
        {
            let mut learning = lock(&self.learning, "the sentence being learned");
            if let Some(other) = learning.as_ref() {
                return Err(format!("The app is learning “{other}” now: try again when that has ended."));
            }
            *learning = Some(name.clone());
        }
        tracing::info!("learning the sentence {name:?} from {:.2} s of a recording", task.seconds());
        let halt = Arc::new(Halt::default());
        let (tell, step) = watch::channel(Step::Works { doing: doing(ps3300_plan::Stage::Listening), done: 0.0 });
        let at_desk = AtDesk { learning: self.learning.clone(), tell, end: Step::Failed(BROKE.into()) };
        let (planner, halted) = (self.planner.clone(), halt.clone());
        behind_the_rest(move || {
            let mut at_desk = at_desk;
            at_desk.end = match learn(&task, &*planner, &store, &halted, &at_desk.tell) {
                Ok(kept) => Step::Kept(kept),
                Err(Unplanned::Stopped) => Step::Stopped,
                Err(Unplanned::Why(why)) => Step::Failed(why),
            };
        });
        Ok(Learning { name, halt, step })
    }
}

fn learn(task: &Task, planner: &Planner, store: &Store, halt: &Halt, tell: &watch::Sender<Step>) -> Result<Kept, Unplanned> {
    let broke = |why: String| {
        tracing::warn!("the plan of {:?} cannot be used: {why}", task.name);
        Unplanned::Why(BROKE.into())
    };
    if task.is_distorted() {
        return Err(Unplanned::Why(ps3300_plan::Error::Clipped.to_string()));
    }
    let samples: Vec<f64> = voice::resample(&task.clip, task.rate, PLAN_RATE).into_iter().map(f64::from).collect();
    let text = planner(&samples, &task.says, &task.made_by(), &mut |doing, done| {
        let goes_on = !halt.asked();
        if goes_on {
            let now = Step::Works { doing, done: done.clamp(0.0, 1.0) };
            // It is asked thousands of times. Only a place that is new wakes who follows it.
            tell.send_if_modified(|step| {
                let moved = *step != now;
                *step = now;
                moved
            });
        }
        goes_on
    })?;
    let phrase = Phrase::from_json(&task.name, &text).map_err(broke)?;
    if !halt.keeps() {
        return Err(Unplanned::Stopped);
    }
    store.save_new(&task.name, phrase.file()).map_err(|why| match name_is_free(store, &task.name) {
        // Another took the name while this was at work.
        Err(taken) => Unplanned::Why(taken),
        Ok(()) => {
            tracing::warn!("the sentence {:?} was not saved: {why}", task.name);
            Unplanned::Why(NOT_SAVED.into())
        }
    })?;
    Ok(Kept { name: task.name.clone(), seconds: phrase.seconds(), key: phrase.home_key() })
}

/// When a WAV was last changed, its path, its name in its folder, and whether that folder is the app's own.
type Found = (Option<SystemTime>, PathBuf, String, bool);

/// Add the WAVs under `root` to `found`, but none that a dot hides. A link is neither a folder nor a file
/// here, so what is found does lie under `root`.
fn look_for(root: &Path, dir: &Path, own: bool, depth: usize, left: &mut usize, found: &mut Vec<Found>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if *left == 0 {
            return;
        }
        *left -= 1;
        let (path, Ok(kind)) = (e.path(), e.file_type()) else { continue };
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if kind.is_dir() && depth > 0 {
            look_for(root, &path, own, depth - 1, left, found);
        } else if kind.is_file() && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
            let name = path.strip_prefix(root).unwrap_or(&path).with_extension("").to_string_lossy().into_owned();
            found.push((e.metadata().and_then(|m| m.modified()).ok(), path, name, own));
        }
    }
}

/// What the person reads of a recording that was not read, and `why` in the log.
fn not_read(path: &Path, why: &str, says: &str) -> Result<Recording, String> {
    tracing::warn!("Say a recording did not read {}: {why}", path.display());
    Err(says.into())
}

impl Ps3300McpServer {
    /// Plan with `planner` in place of the crate (tests, which want an answer at once).
    pub fn with_planner(mut self, planner: Arc<Planner>) -> Self {
        self.learns.planner = planner;
        self
    }

    /// The folders a recording may be taken from: the app's own recordings, and the input folder the
    /// person allowed.
    fn recording_folders(&self) -> [Option<PathBuf>; 2] {
        let own = self.capture_jail_for("say_a_recording").default_root().map(Path::to_path_buf);
        [own, self.hub().agent_input_folder()].map(|dir| dir?.canonicalize().ok())
    }

    /// The recordings the window may offer: those of the input folder, which are the player's, and then
    /// the app's own, each with the newest first. No private take is among them, whatever Settings allow:
    /// it is the rule that agents are held to (`input_files::private_take`). It reads the disk.
    pub fn recordings_to_say(&self) -> Vec<Offered> {
        let [own, input] = self.recording_folders();
        let offer = |(_, path, name, own_take): Found| {
            let file = std::fs::File::open(&path).ok()?;
            if private_take(wav::source(&file), &path, own.as_deref()) {
                return None;
            }
            let seconds = wav::seconds(&file).filter(|s| *s > 0.0)?;
            Some(Offered { path, name, own: own_take, seconds })
        };
        let listed = |dir: &Option<PathBuf>, own_takes: bool| {
            let (mut found, mut left) = (Vec::new(), MOST_LOOKED_AT);
            if let Some(dir) = dir {
                look_for(dir, dir, own_takes, DEPTH, &mut left, &mut found);
            }
            // An input folder around the app's own has its takes in it too.
            found.retain(|(_, path, ..)| own_takes || own.as_ref().is_none_or(|own| !path.starts_with(own)));
            found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            found.into_iter().filter_map(offer).take(MOST_LISTED).collect::<Vec<_>>()
        };
        [listed(&input, false), listed(&own, true)].concat()
    }

    /// Read one of [`Self::recordings_to_say`]. Where it lies and whose voice it holds are looked at
    /// again, the mark in the very file that is then read.
    pub fn recording_to_say(&self, path: &Path) -> Result<Recording, String> {
        match path.canonicalize() {
            Ok(real) if self.recording_folders().iter().flatten().any(|dir| real.starts_with(dir)) => self.read_to_say(&real),
            Ok(_) => not_read(path, "it lies outside the folders", GONE),
            Err(e) => not_read(path, &e.to_string(), GONE),
        }
    }

    /// Read the WAV that the person chose in the system's own dialog, wherever it lies. A private take is
    /// refused here too. It is for the window: an agent names a file through `approve_input_paths`.
    pub fn recording_picked(&self, path: &Path) -> Result<Recording, String> {
        path.canonicalize().map_or_else(|e| not_read(path, &e.to_string(), GONE), |real| self.read_to_say(&real))
    }

    fn read_to_say(&self, path: &Path) -> Result<Recording, String> {
        if let Err(why) = crate::server::reference_wav(path) {
            return not_read(path, &why, "This file is too large for the app to read: save the part you want as a WAV of its own.");
        }
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) => return not_read(path, &e.to_string(), GONE),
        };
        let [own, _] = self.recording_folders();
        if private_take(wav::source(&file), path, own.as_deref()) {
            return not_read(path, "it is a private take", "This is a private recording from the microphone: choose another.");
        }
        let read = |channel| wav::read_mono_file(path, file.try_clone().map_err(|e| e.to_string())?, channel);
        match read(None) {
            Ok((samples, rate)) => Ok(Recording::new(samples, rate)?.mean_of(|c| Some(read(Some(c)).ok()?.0)).of(path.to_owned())),
            Err(why) => not_read(path, &why, "The app cannot read this file: save it again as a WAV of 16, 24 or 32 bits."),
        }
    }

    /// Learn the part of `from` between two times, s, as the sentence `name`, which says `says`. It starts
    /// at once and goes on by itself; what cannot start is refused in a sentence.
    pub fn learn_sentence(&self, from: &Recording, part: [f64; 2], name: &str, says: &str) -> Result<Learning, String> {
        self.start_to_learn(from, part, name, says).inspect_err(|why| tracing::warn!("no sentence is learned from the recording: {why}"))
    }

    fn start_to_learn(&self, from: &Recording, part: [f64; 2], name: &str, says: &str) -> Result<Learning, String> {
        let store = self.phrases().ok_or("The app has no folder to keep sentences in, so it cannot learn one.")?;
        let (name, says) = (name.trim(), says.trim());
        name_is_free(store, name)?;
        if says.chars().count() > SAYS_MAX || says.chars().any(char::is_control) {
            return Err(format!("What it says takes up to {SAYS_MAX} characters on one line."));
        }
        let part = from.part(part)?;
        // A file that is still written to can give a channel of another length than the mean.
        let channels = from.channels.iter().filter_map(|x| Some(x.get(part.clone())?.to_vec())).collect();
        // The page shows what a sentence says in quotes, and a name is better there than nothing.
        let says = if says.is_empty() { name } else { says };
        let task = Task { clip: from.samples[part].to_vec(), channels, rate: from.rate, name: name.into(), says: says.into() };
        if let Some(path) = &from.path {
            self.sentences_came_from(&[task.made_by()], path);
        }
        self.learns.start(store.clone(), task)
    }
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeySentence {
    /// What to call it: up to 40 letters, digits, spaces, hyphens or underscores. A name in use is refused.
    pub name: String,
    /// What it says, for the person choosing one. Default its name.
    #[serde(default)]
    pub says: Option<String>,
}

/// Follow `learning` to its end for a job: `live` says how far it is, and `stop` ends it.
async fn follow(mut learning: Learning, stop: CancellationToken, live: Arc<Mutex<Value>>) -> Result<CallToolResult, ErrorData> {
    loop {
        let step = tokio::select! {
            () = stop.cancelled(), if !learning.is_halted() => {
                if learning.halt() {
                    continue;
                }
                // It is being kept, and that is told next.
                learning.next().await
            }
            step = learning.next() => step,
        };
        match step {
            Step::Works { doing, done } => *lock(&live, "a sentence's progress") = json!({ "doing": doing, "done": (f64::from(done) * 100.0).round() / 100.0 }),
            Step::Stopped => return fail_json(json!({ "stopped": "it was cancelled, and nothing was kept" })),
            Step::Failed(why) => return fail(why),
            Step::Kept(Kept { name, seconds, key }) => {
                return ok(json!({
                    "kept": name,
                    "seconds": (seconds * 100.0).round() / 100.0,
                    "home_key": key,
                    "run_policy": { "policy": { "name": name, "phrase": { "name": name } } },
                    "next": "Call run_policy with run_policy as it stands and play the keys. home_key says it at the recording's pitch. Add \"set\": {\"say\": true} to its phrase to hear it once with no key.",
                }));
            }
        }
    }
}

impl Ps3300McpServer {
    pub(crate) async fn learn_from_wav(&self, take: &VoiceTake, want: &KeySentence) -> Result<CallToolResult, ErrorData> {
        self.learning_job(take, want).await.map_or_else(fail, ok)
    }

    async fn learning_job(&self, take: &VoiceTake, want: &KeySentence) -> Result<Value, String> {
        let (take, path) = (VoiceTake { wav: take.wav.clone(), render: None, ..*take }, PathBuf::from(&take.wav));
        let read = crate::jobs::blocking(move || {
            let (samples, rate, _) = load_take(&take).inspect_err(|why| tracing::warn!("the recording to learn from was not read: {why}"))?;
            let channel = |c| Some(load_take(&VoiceTake { wav: take.wav.clone(), render: None, wav_channel: Some(c + 1), ..take }).ok()?.0);
            // One channel that was asked for is learned by itself.
            Recording::new(samples, rate).map(|r| if take.wav_channel.is_none() { r.mean_of(channel) } else { r })
        });
        let recording = read.await.map_err(|e| format!("the read stopped: {e}"))??.of(path);
        let whole = [0.0, recording.seconds()];
        let learning = self.learn_sentence(&recording, whole, &want.name, want.says.as_deref().unwrap_or_default())?;
        let (name, live, stop) = (learning.name().to_owned(), Arc::new(Mutex::new(json!({}))), CancellationToken::new());
        let call = Box::pin(follow(learning, stop.clone(), live.clone()));
        let id = self.jobs().start_quiet("voice_to_gesture", &self.claimant().label, call, live, stop)?;
        Ok(json!({
            "job_id": id,
            "learning": name,
            "note": "The app works on it in the background for some seconds, and nothing sounds. Poll get_job with this id: live says what it does and how far it is, and the result how to play it. cancel_job ends it and keeps nothing.",
        }))
    }
}

#[cfg(test)]
mod tests;
