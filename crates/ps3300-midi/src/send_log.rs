//! What the MIDI worker handed to the output port, and when.
//!
//! The worker writes one entry for each message at the one place bytes leave it (`Worker::wire`),
//! after the outbox and every spacing. A message held, dropped or merged before that place has no
//! entry. An entry says whether the port took the message ([`Outcome`]); it does not say the synth
//! acted on it, since CoreMIDI and the USB link come after.
//!
//! A second list says what never got that far. Each wake that served a timed control of a MIDI
//! file, or that lost a CC value, leaves a [`Wake`]: how many controls it took, when the last of
//! them was due, and how many values never left. Two toggles served by one late wake read there as
//! two controls, one replaced and one cancelled, with no message.
//!
//! The counts balance. A move is a timed step that changes a CC of the live patch, by a raw CC or
//! by a semantic patch, read at 7 bits after the speaker saver; a 10-bit pot move that leaves the
//! 7-bit reading where it was is none. Every move leaves by a CC or a 41h
//! dump, or [`Wake::merged`] counts it, on the wake that lost it. That holds across wakes: a value
//! that no flush has taken yet, because the CC is held for a dump (every TEMPERAMENT pot under the
//! pot law table, a pot or FINE whose dump already left in this 10 ms, a fine stream's fields), a
//! program change waits for its spacing or a connect's mode probe runs, is counted when the next
//! step sets another. A move still waiting when the log is read is in neither count.
//!
//! What a preset, a hand edit or an undo sets is no move. Its CC is a message like any other, and a
//! value of theirs that never left is in [`Wake::staged_untimed`], outside [`Wake::merged`]. So is a
//! move's value that a dump carried while it waited past the CC budget, when its own CC then never
//! left. When that CC does leave, it repeats a value the synth has: a count of messages finds such
//! a move twice, a count of changes at the synth once.
//!
//! How far back it reaches: [`MESSAGES`] messages, which at 3,500 a second (the CC budget,
//! [`crate::scheduler::MAX_PER_TICK`] every 10 ms) is 74.9 s. Notes and dumps come on top of that
//! budget and shorten it. [`WAKES`] wakes reach 119 s at 1,100 a second, the most a file timed in
//! whole milliseconds and the 10 ms grid can ask for.
//!
//! The worker never waits for it. Both lists are rings of fixed size, made before the worker's
//! thread starts, of atomics alone: a write is a handful of stores, with no lock, allocation or
//! file. Each slot carries the number of the entry in it, cleared before the slot is rewritten and
//! set after, so a reader that finds another number, before or after its copy, knows the entry was
//! overwritten and counts it as lost instead of returning a mix of two. One writer only:
//! [`SendLogWriter`] is not `Clone` and its methods take `&mut self`.
//!
//! Times are kept from the log's zero, the instant the engine made it, and [`Window`] pairs that
//! clock with the wall clock twice, at the zero and at the read, so another program's times can be
//! laid beside them and a step of the wall clock between the two shows.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering, fence};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::sysex::{KORG_ID, PS3300_MODEL_ID, SYSEX_START};

/// Messages kept, 32 bytes each: 8 MiB.
pub const MESSAGES: usize = 1 << 18;
/// Wakes kept, 48 bytes each: 6 MiB.
pub const WAKES: usize = 1 << 17;
/// Playback starts kept.
const PLAYBACKS: usize = 16;
/// Words a playback's name takes, 8 bytes each. A longer name is cut.
const NAME_WORDS: usize = 32;
/// Words a playback start takes: when, how long and of what kind, the next message's and the next
/// wake's number, and the name.
const PLAYBACK_WORDS: usize = 4 + NAME_WORDS;
/// A wake that took no control has no due time.
const NO_DUE: u64 = u64::MAX;

/// One entry's place: its number plus one, or 0 while it is being written, and its words.
struct Slot<const W: usize> {
    stamp: AtomicU64,
    words: [AtomicU64; W],
}

/// The newest entries of one kind, `W` words each.
struct Ring<const W: usize> {
    slots: Box<[Slot<W>]>,
    /// Entries ever written.
    head: AtomicU64,
}

/// Entries read from a ring, oldest first, each with its number.
struct Read<const W: usize> {
    entries: Vec<(u64, [u64; W])>,
    /// Entries asked for that were overwritten before the first one returned.
    lost_before: u64,
    /// Entries overwritten after the first one returned, while the read went on.
    lost_after: u64,
}

impl<const W: usize> Ring<W> {
    fn new(capacity: usize) -> Self {
        let empty = || Slot { stamp: AtomicU64::new(0), words: [const { AtomicU64::new(0) }; W] };
        Self { slots: (0..capacity.max(1)).map(|_| empty()).collect(), head: AtomicU64::new(0) }
    }

    fn slot(&self, n: u64) -> &Slot<W> {
        &self.slots[(n % self.slots.len() as u64) as usize]
    }

    /// Entries ever written, which is the number the next one takes.
    fn written(&self) -> u64 {
        self.head.load(Ordering::Acquire)
    }

    /// Add an entry over the oldest. For the one writer only.
    fn push(&self, words: [u64; W]) {
        let n = self.head.load(Ordering::Relaxed);
        let slot = self.slot(n);
        slot.stamp.store(0, Ordering::Relaxed);
        // A reader that sees a word stored below sees the cleared stamp too, after its own fence.
        fence(Ordering::Release);
        for (to, word) in slot.words.iter().zip(words) {
            to.store(word, Ordering::Relaxed);
        }
        slot.stamp.store(n + 1, Ordering::Release);
        self.head.store(n + 1, Ordering::Release);
    }

    /// Entry `n`, or `None` when it has been overwritten, wholly or in part.
    fn get(&self, n: u64) -> Option<[u64; W]> {
        let slot = self.slot(n);
        if slot.stamp.load(Ordering::Acquire) != n + 1 {
            return None;
        }
        let words = std::array::from_fn(|i| slot.words[i].load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        (slot.stamp.load(Ordering::Relaxed) == n + 1).then_some(words)
    }

    /// Every entry from number `from` on that is still there.
    fn read(&self, from: u64) -> Read<W> {
        let head = self.written();
        let first = from.max(head.saturating_sub(self.slots.len() as u64)).min(head);
        let mut out = Read { entries: Vec::with_capacity((head - first) as usize), lost_before: first.saturating_sub(from), lost_after: 0 };
        for n in first..head {
            match self.get(n) {
                Some(words) => out.entries.push((n, words)),
                None if out.entries.is_empty() => out.lost_before += 1,
                None => out.lost_after += 1,
            }
        }
        out
    }
}

/// What became of a message at the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The port took it.
    Accepted,
    /// The port answered with an error; the worker closes the port on it.
    Refused,
    /// No port was open and no stand-in was in its place, so it went nowhere.
    NoPort,
    /// Historical logs and test runs use this for a message handled by the demo synth.
    Demo,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Accepted => "accepted",
            Outcome::Refused => "refused",
            Outcome::NoPort => "no_port",
            Outcome::Demo => "demo",
        }
    }

    fn from_word(w: u64) -> Self {
        match w {
            0 => Outcome::Accepted,
            1 => Outcome::Refused,
            2 => Outcome::NoPort,
            _ => Outcome::Demo,
        }
    }
}

/// One message handed to the port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    /// Its number, from 0 at the engine's start: a jump between two is what was overwritten.
    pub number: u64,
    /// The instant just before the hand-off, from the log's zero.
    pub at: Duration,
    /// How long the hand-off took.
    pub took: Duration,
    /// Its whole length in bytes.
    pub len: u32,
    pub outcome: Outcome,
    /// Its first 8 bytes, zeros past its end.
    head: [u8; 8],
}

impl Message {
    fn from_entry((number, [at, meta, head]): (u64, [u64; 3])) -> Self {
        Self {
            number,
            at: Duration::from_nanos(at),
            took: Duration::from_nanos(meta & 0xFFFF_FFFF),
            len: (meta >> 32) as u32 & 0xFFFF,
            outcome: Outcome::from_word(meta >> 48),
            head: head.to_le_bytes(),
        }
    }

    fn is_sysex(&self) -> bool {
        self.head[0] == SYSEX_START
    }

    /// The bytes of a short message; `None` for a SysEx, which is known by kind and length.
    pub fn bytes(&self) -> Option<&[u8]> {
        (!self.is_sysex()).then(|| &self.head[..(self.len as usize).min(self.head.len())])
    }

    /// What kind of message it is. A PS-3300 SysEx is named by its function byte, as `sysex_41h`.
    pub fn kind(&self) -> String {
        if self.is_sysex() {
            let model = 3..3 + PS3300_MODEL_ID.len();
            return if self.head[1] == KORG_ID && self.head[model.clone()] == PS3300_MODEL_ID {
                format!("sysex_{:02x}h", self.head[model.end])
            } else if self.head[1] == 0x7E {
                "sysex_universal".into()
            } else {
                "sysex_other".into()
            };
        }
        match self.head[0] & 0xF0 {
            0x90 => "note_on",
            0x80 => "note_off",
            0xB0 => "cc",
            0xC0 => "program_change",
            _ => "other",
        }
        .into()
    }
}

/// What one wake of the worker did with timed controls and staged CC values. Only a wake that took
/// a control or lost a value leaves one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Wake {
    /// When the wake began, from the log's zero.
    pub at: Duration,
    /// How long after its due time the first control it took was reached; 0 when it took none.
    pub late: Duration,
    /// When the last control it took was due, from the log's zero: this wake served every control
    /// due by then and none due later. `None` when it took none.
    pub last_due: Option<Duration>,
    /// A grid tick, not a wake between ticks.
    pub grid: bool,
    /// Timed controls taken: steps of the file, each with every CC it sets at that millisecond.
    pub controls: u32,
    /// Raw CC values those steps set; a semantic patch's are not among them.
    pub ccs: u32,
    /// Values a timed step set, in this wake or an earlier one, that another value for the same CC
    /// took the place of before the scheduler or a dump took them.
    pub replaced: u32,
    /// Moves that brought a CC back to where it was before those values, or to what the synth
    /// holds, so nothing is left to send.
    pub cancelled: u32,
    /// Timed steps' values waiting in the scheduler that a newer value for the same CC replaced.
    pub staged_replaced: u32,
    /// Timed steps' values waiting in the scheduler that a later step took back to the value last
    /// sent. Each stands for two moves: the one that waited and the one that undid it.
    pub staged_cancelled: u32,
    /// Timed steps' values waiting in the scheduler, dropped because a dump or the synth itself set
    /// the CC to something else.
    pub staged_dropped: u32,
    /// Values waiting in the scheduler that never left and are no move lost: what a preset, a hand
    /// edit or an undo set, or a step's value that a dump had carried. [`Wake::merged`] leaves them
    /// out.
    pub staged_untimed: u32,
}

impl Wake {
    /// Whether there is anything to log.
    pub(crate) fn is_empty(&self) -> bool {
        self.controls + self.merged() + self.staged_untimed == 0
    }

    /// The moves of timed steps this wake counts as never sent.
    pub fn merged(&self) -> u32 {
        self.replaced + self.cancelled + self.staged_replaced + 2 * self.staged_cancelled + self.staged_dropped
    }
}

/// What started playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackKind {
    MidiFile,
    Trajectory,
}

impl PlaybackKind {
    pub fn name(self) -> &'static str {
        match self {
            PlaybackKind::MidiFile => "midi_file",
            PlaybackKind::Trajectory => "trajectory",
        }
    }
}

/// A playback the worker took up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playback {
    pub kind: PlaybackKind,
    /// What the piece is called, to its first 256 bytes.
    pub name: String,
    /// The instant its own time counts from, after any lead-in, from the log's zero.
    pub started: Duration,
    pub length: Duration,
    /// The numbers the next message and the next wake took when the worker took it up.
    first_message: u64,
    first_wake: u64,
}

/// Which part of the log to read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Since {
    /// From where the worker took up the last playback, its lead-in included.
    LastPlayback,
    /// The time just gone.
    Ago(Duration),
}

/// How much of what was asked for is missing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lost {
    pub entries: u64,
    /// False when the entries were gone before the read and the window is a length of time: their
    /// times went with them, so `entries` is the most that can be missing.
    pub exact: bool,
}

/// One reading of two clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    pub log: Duration,
    /// Since the Unix epoch.
    pub unix: Duration,
}

/// Part of the log, oldest first.
#[derive(Debug, Clone)]
pub struct Window {
    pub from: Duration,
    pub to: Duration,
    pub messages: Vec<Message>,
    pub messages_lost: Lost,
    pub wakes: Vec<Wake>,
    pub wakes_lost: Lost,
    /// The last playback taken up before the read, if any.
    pub playback: Option<Playback>,
    /// The two clocks at the log's zero and at this read.
    pub anchors: [Anchor; 2],
}

/// The reader's end. The engine keeps it.
pub struct SendLog {
    zero: Instant,
    zero_unix: Duration,
    messages: Ring<3>,
    wakes: Ring<5>,
    playbacks: Ring<PLAYBACK_WORDS>,
    /// Playbacks handed to the worker, which takes them up at its next grid tick.
    asked: AtomicU64,
}

impl std::fmt::Debug for SendLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendLog").field("messages", &self.messages.written()).field("wakes", &self.wakes.written()).finish_non_exhaustive()
    }
}

/// The worker's end: the only one that writes.
#[derive(Debug)]
pub struct SendLogWriter(Arc<SendLog>);

fn unix_now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// Four counts in one word, each held to 65,535.
fn pack(counts: [u32; 4]) -> u64 {
    counts.iter().rev().fold(0, |w, &c| w << 16 | u64::from(c.min(0xFFFF)))
}

fn unpack(word: u64) -> [u32; 4] {
    std::array::from_fn(|i| (word >> (16 * i)) as u32 & 0xFFFF)
}

/// `name` as words, zeros past its end, cut between characters when it does not fit.
fn name_words(name: &str) -> [u64; NAME_WORDS] {
    let mut end = name.len().min(NAME_WORDS * 8);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let mut words = [0; NAME_WORDS];
    for (word, bytes) in words.iter_mut().zip(name.as_bytes()[..end].chunks(8)) {
        let mut eight = [0; 8];
        eight[..bytes.len()].copy_from_slice(bytes);
        *word = u64::from_le_bytes(eight);
    }
    words
}

fn name_from(words: &[u64]) -> String {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_string()
}

/// A log that keeps `messages` messages and `wakes` wakes: the end that writes and the end that
/// reads.
pub fn send_log(messages: usize, wakes: usize) -> (SendLogWriter, Arc<SendLog>) {
    let log = Arc::new(SendLog {
        zero: Instant::now(),
        zero_unix: unix_now(),
        messages: Ring::new(messages),
        wakes: Ring::new(wakes),
        playbacks: Ring::new(PLAYBACKS),
        asked: AtomicU64::new(0),
    });
    (SendLogWriter(log.clone()), log)
}

impl SendLogWriter {
    /// The one writer can bracket a single send without guessing its
    /// identity from a timestamp or searching other owners' messages.
    pub(crate) fn next_message(&self) -> u64 {
        self.0.messages.written()
    }

    pub(crate) fn single_message_since(&self, start: u64, bytes: &[u8]) -> Option<Message> {
        if self.next_message() != start + 1 {
            return None;
        }
        let entry = Message::from_entry((start, self.0.messages.get(start)?));
        (entry.bytes() == Some(bytes)).then_some(entry)
    }

    fn since_zero(&self, at: Instant) -> u64 {
        nanos(at.saturating_duration_since(self.0.zero))
    }

    /// `bytes` went to the port at `at` and came back after `took`.
    pub(crate) fn message(&mut self, at: Instant, took: Duration, bytes: &[u8], outcome: Outcome) {
        let mut head = [0u8; 8];
        let n = bytes.len().min(head.len());
        head[..n].copy_from_slice(&bytes[..n]);
        // How long it took, held to 4.29 s; the length, held to 65,535; the outcome.
        let meta = nanos(took).min(0xFFFF_FFFF) | (bytes.len().min(0xFFFF) as u64) << 32 | (outcome as u64) << 48;
        self.0.messages.push([self.since_zero(at), meta, u64::from_le_bytes(head)]);
    }

    /// The wake that began at `at`, whose first and last control were due at `due`. `wake`'s own
    /// times are not read.
    pub(crate) fn wake(&mut self, at: Instant, due: Option<(Instant, Instant)>, wake: Wake) {
        let late = due.map_or(0, |(first, _)| nanos(at.saturating_duration_since(first)));
        let last_due = due.map_or(NO_DUE, |(_, last)| self.since_zero(last));
        let taken = pack([wake.controls, wake.ccs, wake.replaced, wake.cancelled]);
        let staged = pack([wake.staged_replaced, wake.staged_cancelled, wake.staged_dropped, wake.staged_untimed]);
        // The lateness and the kind of wake in one word: the kind is its lowest bit.
        let late = late.min(u64::MAX >> 1) << 1 | u64::from(wake.grid);
        self.0.wakes.push([self.since_zero(at), late, last_due, taken, staged]);
    }

    /// The worker took up the playback called `name`, whose time counts from `started`.
    pub(crate) fn playback(&mut self, kind: PlaybackKind, name: &str, started: Instant, length: Duration) {
        // The length and the kind in one word: the kind is its lowest bit.
        let what = nanos(length).min(u64::MAX >> 1) << 1 | u64::from(kind == PlaybackKind::Trajectory);
        let mut words = [0; PLAYBACK_WORDS];
        words[..4].copy_from_slice(&[self.since_zero(started), what, self.0.messages.written(), self.0.wakes.written()]);
        words[4..].copy_from_slice(&name_words(name));
        self.0.playbacks.push(words);
    }
}

impl SendLog {
    /// Start of the next unread range for a new observer. Pair it with
    /// `messages_from` after the job, without copying the ring on a timed tick.
    pub fn next_message_number(&self) -> u64 {
        self.messages.written()
    }

    /// The instant a time in this log names.
    pub fn instant(&self, at: Duration) -> Instant {
        self.zero + at
    }

    /// The last playback the worker took up.
    fn last_playback(&self) -> Option<Playback> {
        // Overwritten while it was read means a later one is there.
        loop {
            let last = self.playbacks.written().checked_sub(1)?;
            if let Some(words) = self.playbacks.get(last) {
                let [started, what, first_message, first_wake] = std::array::from_fn(|i| words[i]);
                let kind = if what & 1 == 1 { PlaybackKind::Trajectory } else { PlaybackKind::MidiFile };
                let name = name_from(&words[4..]);
                return Some(Playback { kind, name, started: Duration::from_nanos(started), length: Duration::from_nanos(what >> 1), first_message, first_wake });
            }
        }
    }

    /// A playback is about to be handed to the worker. Called before the hand-over, so a caller
    /// told it has started finds it here.
    pub(crate) fn playback_asked(&self) {
        self.asked.fetch_add(1, Ordering::SeqCst);
    }

    /// The hand-over failed: the worker will never take that playback up.
    pub(crate) fn playback_withdrawn(&self) {
        self.asked.fetch_sub(1, Ordering::SeqCst);
    }

    /// True while a playback already started waits for the worker to take it up, at its next grid
    /// tick or after a program change's spacing. Until then [`Since::LastPlayback`] is the one
    /// before it.
    pub fn playback_waits(&self) -> bool {
        self.asked.load(Ordering::SeqCst) > self.playbacks.written()
    }

    /// Every message from number `number` on, oldest first, and how many of those asked for were
    /// overwritten. A reader that follows the log asks next for `number` plus both counts. It
    /// copies only what is new, so it can run every frame; [`SendLog::window`] over a length of
    /// time copies the whole log first.
    pub fn messages_from(&self, number: u64) -> (Vec<Message>, u64) {
        let read = self.messages.read(number);
        (read.entries.into_iter().map(Message::from_entry).collect(), read.lost_before + read.lost_after)
    }

    /// Copy part of the log out, up to now. The worker goes on writing meanwhile and never waits
    /// for this. `None` when the last playback is asked for and none has started.
    pub fn window(&self, since: Since) -> Option<Window> {
        let playback = self.last_playback();
        let to = self.zero.elapsed();
        let anchors = [Anchor { log: Duration::ZERO, unix: self.zero_unix }, Anchor { log: to, unix: unix_now() }];
        let (cut, first_message, first_wake) = match since {
            Since::LastPlayback => playback.as_ref().map(|p| (None, p.first_message, p.first_wake))?,
            Since::Ago(back) => (Some(to.saturating_sub(back)), 0, 0),
        };
        let (messages, messages_lost) = keep(self.messages.read(first_message), cut);
        let (wakes, wakes_lost) = keep(self.wakes.read(first_wake), cut);
        let messages: Vec<Message> = messages.into_iter().map(Message::from_entry).collect();
        let wakes: Vec<Wake> = wakes
            .into_iter()
            .map(|(_, [at, late, last_due, taken, staged])| {
                let [controls, ccs, replaced, cancelled] = unpack(taken);
                let [staged_replaced, staged_cancelled, staged_dropped, staged_untimed] = unpack(staged);
                Wake {
                    at: Duration::from_nanos(at),
                    late: Duration::from_nanos(late >> 1),
                    last_due: (last_due != NO_DUE).then(|| Duration::from_nanos(last_due)),
                    grid: late & 1 == 1,
                    controls,
                    ccs,
                    replaced,
                    cancelled,
                    staged_replaced,
                    staged_cancelled,
                    staged_dropped,
                    staged_untimed,
                }
            })
            .collect();
        // A playback's window opens at its first entry, which its lead-in puts ahead of its start.
        let first = messages.first().map(|m| m.at).into_iter().chain(wakes.first().map(|w| w.at)).min();
        let from = cut.unwrap_or_else(|| playback.as_ref().map(|p| p.started).into_iter().chain(first).min().unwrap_or(to));
        Some(Window { from, to, messages, messages_lost, wakes, wakes_lost, playback, anchors })
    }
}

/// The entries at or after `cut` (all of them with none), and how many are missing. Entries
/// overwritten before the read are in the window only if the oldest one left is: their numbers are
/// lower, so their times are earlier.
fn keep<const W: usize>(read: Read<W>, cut: Option<Duration>) -> (Vec<(u64, [u64; W])>, Lost) {
    let Read { mut entries, lost_before, lost_after } = read;
    let Some(cut) = cut.map(nanos) else {
        return (entries, Lost { entries: lost_before + lost_after, exact: true });
    };
    let reaches_back = lost_before == 0 || entries.first().is_some_and(|(_, w)| w[0] <= cut);
    entries.retain(|(_, w)| w[0] >= cut);
    let missing = if reaches_back { lost_after } else { lost_before + lost_after };
    (entries, Lost { entries: missing, exact: reaches_back })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Since = Since::Ago(Duration::from_secs(3600));

    fn cc(value: u8) -> [u8; 3] {
        [0xB0, 34, value]
    }

    /// The reach and the sizes the module doc states, from the constants they come from.
    #[test]
    fn the_log_reaches_back_as_far_as_its_doc_says() {
        let ccs_a_second = crate::scheduler::MAX_PER_TICK as f64 / crate::engine::TICK.as_secs_f64();
        assert_eq!(ccs_a_second.round(), 3500.0);
        assert_eq!((MESSAGES as f64 / ccs_a_second * 10.0).round() / 10.0, 74.9);
        assert_eq!((WAKES as f64 / 1100.0).round(), 119.0);
        assert_eq!((size_of::<Slot<3>>() * MESSAGES, size_of::<Slot<5>>() * WAKES), (8 << 20, 6 << 20));
    }

    /// Each kind of message comes back as it went in: a short one by its bytes, a SysEx by kind and
    /// length, each with its time, its hand-off and its outcome.
    #[test]
    fn a_message_comes_back_as_it_was_logged() {
        let (mut w, log) = send_log(16, 4);
        let at = log.zero + Duration::from_micros(1500);
        let dump = [&[0xF0, 0x42, 0x30, 0x00, 0x01, 0x6E, 0x41][..], &[7; 700], &[0xF7]].concat();
        let sent: [(&[u8], Outcome, &str); 7] = [
            (&[0xB1, 34, 102], Outcome::Accepted, "cc"),
            (&[0x92, 60, 100], Outcome::Refused, "note_on"),
            (&[0x82, 60, 0], Outcome::Accepted, "note_off"),
            (&[0xC0, 5], Outcome::NoPort, "program_change"),
            (&dump, Outcome::Accepted, "sysex_41h"),
            (&crate::sysex::DEVICE_INQUIRY, Outcome::Demo, "sysex_universal"),
            (&[0xF0, 0x41, 1, 0xF7], Outcome::Accepted, "sysex_other"),
        ];
        for (bytes, outcome, _) in sent {
            w.message(at, Duration::from_micros(7), bytes, outcome);
        }
        let read = log.window(ALL).unwrap();
        assert_eq!(read.messages.len(), sent.len());
        assert_eq!(read.messages_lost, Lost { entries: 0, exact: true });
        for (i, (m, (bytes, outcome, kind))) in read.messages.iter().zip(sent).enumerate() {
            assert_eq!((m.number, m.at, m.took), (i as u64, Duration::from_micros(1500), Duration::from_micros(7)));
            assert_eq!((m.kind().as_str(), m.outcome, m.len as usize), (kind, outcome, bytes.len()));
            assert_eq!(m.bytes(), (bytes[0] != 0xF0).then_some(bytes), "{kind}");
        }
    }

    /// Ten messages into room for four: the newest four come back and six are counted lost. Counted
    /// from a playback's start the count is exact; over a length of time it is the most it can be,
    /// and none once the oldest message left is older than the window. Seen failing with
    /// `lost_before` left at 0 in `Ring::read`: "left: Lost { entries: 0, exact: true }".
    #[test]
    fn overflow_reports_what_was_lost() {
        let (mut w, log) = send_log(4, 4);
        let zero = log.zero;
        w.playback(PlaybackKind::MidiFile, "lane", zero, Duration::from_millis(10));
        for v in 0..10u8 {
            w.message(zero + Duration::from_nanos(u64::from(v) + 1), Duration::ZERO, &cc(v), Outcome::Accepted);
        }
        let played = log.window(Since::LastPlayback).unwrap();
        assert_eq!(played.messages_lost, Lost { entries: 6, exact: true });
        assert_eq!(played.messages.iter().map(|m| m.number).collect::<Vec<_>>(), [6, 7, 8, 9]);
        assert_eq!(played.messages.iter().map(|m| m.bytes().unwrap()[2]).collect::<Vec<_>>(), [6, 7, 8, 9]);
        assert_eq!(log.window(ALL).unwrap().messages_lost, Lost { entries: 6, exact: false });
        std::thread::sleep(Duration::from_millis(2));
        let recent = log.window(Since::Ago(Duration::from_millis(1))).unwrap();
        assert_eq!((recent.messages.len(), recent.messages_lost), (0, Lost { entries: 0, exact: true }), "all four left are older than the window");
    }

    /// A reader that follows the log gets each message once, and after it was lapped it is told how
    /// many it missed. Seen failing with the count left out (0 lost, not 3) and with each read begun
    /// at the start of the log (the first three came again).
    #[test]
    fn following_the_log_gives_each_message_once_and_counts_the_missed() {
        let (mut w, log) = send_log(4, 4);
        let zero = log.zero;
        let mut send = |values: std::ops::Range<u8>| values.for_each(|v| w.message(zero, Duration::ZERO, &cc(v), Outcome::Accepted));
        let mut next = 0;
        let mut follow = || {
            let (messages, lost) = log.messages_from(next);
            next += messages.len() as u64 + lost;
            (messages.iter().map(|m| m.bytes().unwrap()[2]).collect::<Vec<_>>(), lost)
        };
        assert_eq!(follow(), (vec![], 0));
        send(0..3);
        assert_eq!(follow(), (vec![0, 1, 2], 0));
        assert_eq!(follow(), (vec![], 0), "nothing new");
        send(3..10);
        assert_eq!(follow(), (vec![6, 7, 8, 9], 3), "seven sent into room for four");
        send(10..11);
        assert_eq!(follow(), (vec![10], 0));
    }

    /// A reader beside a writer that laps it many times gets whole entries only, in order, and every
    /// one it did not get is counted. Each entry's words all name its number. Seen failing with
    /// `Ring::get` not reading the stamp again after its copy: "entry 0 is torn: [176, 176, 176, 176,
    /// 176, 176, 176, 176]" (the numbers differ from run to run).
    #[test]
    fn a_reader_that_is_lapped_never_gets_a_torn_entry() {
        let ring = Arc::new(Ring::<8>::new(8));
        const WRITES: u64 = 2_000_000;
        let writer = std::thread::spawn({
            let ring = ring.clone();
            move || (0..WRITES).for_each(|n| ring.push([n; 8]))
        });
        let (mut next, mut got, mut lost) = (0, 0, 0);
        while next < WRITES {
            let head = ring.written();
            for n in next..head {
                match ring.get(n) {
                    Some(words) => {
                        assert!(words.iter().all(|&w| w == n), "entry {n} is torn: {words:?}");
                        got += 1;
                    }
                    None => lost += 1,
                }
            }
            next = head;
        }
        writer.join().unwrap();
        assert_eq!(got + lost, WRITES);
        assert!(got > 0 && lost > 0, "the reader was lapped and still read some: {got} read, {lost} lost");
    }

    /// A wake's counts, its lateness and the due time of its last control come back whole, and the
    /// last playback's own clock and name are there to lay them against. With no playback the last
    /// playback's window is refused.
    #[test]
    fn a_wake_and_a_playback_come_back_as_they_were_logged() {
        let (mut w, log) = send_log(4, 4);
        assert!(log.window(Since::LastPlayback).is_none());
        let zero = log.zero;
        w.wake(zero, None, Wake { staged_dropped: 1, ..Default::default() });
        w.playback(PlaybackKind::Trajectory, "sweep", zero + Duration::from_millis(1), Duration::from_secs(2));
        w.playback(PlaybackKind::MidiFile, "Für Elise.mid", zero + Duration::from_millis(5), Duration::from_secs(3));
        let wake = Wake { grid: true, controls: 2, ccs: 3, replaced: 4, cancelled: 5, staged_replaced: 6, staged_cancelled: 7, staged_dropped: 90_000, staged_untimed: 8, ..Default::default() };
        w.wake(zero + Duration::from_millis(9), Some((zero + Duration::from_millis(7), zero + Duration::from_millis(8))), wake);
        w.wake(zero + Duration::from_millis(10), None, Wake { replaced: 1, ..Default::default() });
        let read = log.window(Since::LastPlayback).unwrap();
        let p = read.playback.unwrap();
        assert_eq!((p.kind, p.name.as_str(), p.started, p.length), (PlaybackKind::MidiFile, "Für Elise.mid", Duration::from_millis(5), Duration::from_secs(3)));
        let ms = Duration::from_millis;
        let want = Wake { at: ms(9), late: ms(2), last_due: Some(ms(8)), staged_dropped: 0xFFFF, ..wake };
        let without_control = Wake { at: ms(10), replaced: 1, ..Default::default() };
        assert_eq!(read.wakes, [want, without_control], "the wake before the playback is left out");
    }

    /// A name that does not fit is cut between two characters, and an empty one stays empty.
    #[test]
    fn a_long_name_is_cut_between_characters() {
        let long = format!("{}\u{e9}\u{e9}", "a".repeat(255));
        assert_eq!(name_from(&name_words(&long)), "a".repeat(255));
        assert_eq!(name_from(&name_words(&long[1..])), format!("{}\u{e9}", "a".repeat(254)));
        assert_eq!(name_from(&name_words("")), "");
    }

    /// A playback handed over and not yet taken up reads as waiting, so the last playback is not
    /// taken for the one before it; taken up, or its hand-over failed, it does not.
    #[test]
    fn a_playback_waits_from_its_hand_over_until_it_is_taken_up() {
        let (mut w, log) = send_log(4, 4);
        assert!(!log.playback_waits());
        log.playback_asked();
        assert!(log.playback_waits());
        w.playback(PlaybackKind::MidiFile, "a", log.zero, Duration::ZERO);
        assert!(!log.playback_waits());
        log.playback_asked();
        log.playback_withdrawn();
        assert!(!log.playback_waits());
    }

    /// The two anchors name the same moments on both clocks: the read's lies between two readings
    /// of the wall clock taken around it, and the zero's as far before it as the log has run, to
    /// within 50 ms of clock adjustment.
    #[test]
    fn the_anchors_tie_the_log_to_the_wall_clock() {
        let (_w, log) = send_log(1, 1);
        std::thread::sleep(Duration::from_millis(5));
        let before = unix_now();
        let [zero, read] = log.window(ALL).unwrap().anchors;
        assert!(before <= read.unix && read.unix <= unix_now());
        assert!(zero.log.is_zero() && read.log >= Duration::from_millis(5));
        assert!((read.unix - zero.unix).abs_diff(read.log) < Duration::from_millis(50));
    }
}
