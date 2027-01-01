//! A seeded random drive of the worker against a model of the synth.
//!
//! Each seed draws a short list of steps: edits, pots asked for at 10 bits, sounds loaded, runs that
//! sweep fields and detune a panel, their stops, PANIC, a trajectory, PULLs, program changes sent and
//! picked on the synth, slot writes, knobs turned on the synth, the cable out and in, a shutdown. The
//! worker's own wakes run on a test's clock, so its ticks and deadlines fall as they do live. Once all
//! is quiet the synth is compared with the live patch and with [`Book`], which keeps what each field
//! should read from the steps alone. A seed that fails is cut down to the steps it needs.
//!
//! `PS3300_DRIVE_SEEDS` sets how many seeds run, `PS3300_DRIVE_SEED` the first one, and
//! `PS3300_DRIVE_CASES` how many failing seeds of each invariant are cut down and printed (one).
//!
//! What the model takes for granted about the synth, not measured on the unit:
//!
//! - A reply comes up to 4 ticks after its request, and may be made as the request comes or as the
//!   reply leaves. Measured: 2.5 ms, and one reply to a request once they are 2 ms apart.
//! - Replies come in order. A program picked on the synth sends its program change after every reply
//!   made before it; a reply still to be made then holds the new program.
//! - A knob's CC can pass a reply made before the knob moved, and the knob lands on the CC's
//!   full-scale value. A real pot stops between two CCs, and its low bits show only in a dump.
//! - A 41h is always kept. After power-on the unit drops one until a program is selected.
//! - A 4Dh changes its stored slot alone, and a program change is done at once.
//! - The cable pulled out loses what was on its way and changes nothing on the synth.
//!
//! What the drive stays away from, as the engine says of itself that it cannot tell: a knob turned
//! within 40 ms of a CC sent to it (the echo guard), and the cable pulled or a tuning pot turned
//! while a connect's mode probe moves that pot. Where two things cross with no telling which came
//! first, [`Book`] takes either: an edit as a program changes, one not sent yet as the new
//! program's reply is read (the reply replaces it), a knob turned on the synth to the value a run has
//! just set, an edit made while a trajectory writes the whole sound. The synth and the live patch must
//! agree all the same. An edit from this side to the value a run holds there counts like any other.
//!
//! One thing it takes that the engine should do better: an edit before a program change's reply that
//! brings the speaker saver in lowers the old program's volume, and that lowered volume goes over the
//! new program's, also where the new one's is lower.
//!
//! About one seed in 100000 still fails: a run's pot, stopped with the cable out after a program change
//! that never left, comes back at the middle of its 7-bit step and not at its own 10 bits.
//!
//! What leaves in each tick is counted: at most 35 CC messages and one 41h. All Notes Off, All Sound
//! Off and a program change's bank select are left out of the count, as the engine sends them past
//! its budget.
//!
//! The shutdown's last flush sleeps for real, 10 ms a pass, so few seeds end with one.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;

use super::*;

mod late_policy;

type Field = (CcTarget, u8);

/// The fields the steps move: few, so that they meet. The pots among them a run writes by their
/// readings.
const FIELDS: [Field; 8] = [
    (CcTarget::Panel(0), panel::DLPF_CUTOFF),
    (CcTarget::Panel(1), panel::DLPF_CUTOFF),
    (CcTarget::Panel(2), panel::RESO_1),
    (CcTarget::Panel(0), panel::DLPF_PEAK),
    (CcTarget::Mixer, mixer::GEG_ATTACK),
    (CcTarget::Panel(0), panel::TEMPERAMENT[3]),
    (CcTarget::Panel(1), panel::TEMPERAMENT[0]),
    (CcTarget::Panel(0), panel::TEMPERAMENT[0]),
];
/// What the speaker saver holds down, and what it reads: with each of [`HOT`] at its value or over,
/// LEFT's volume is held to [`SAVED`].
const LEFT_VOLUME: Field = (CcTarget::Mixer, mixer::CH1_VOLUME);
const LEFT_PEAK: Field = (CcTarget::Panel(0), panel::DLPF_PEAK);
const HOT: [(Field, u8); 3] = [((CcTarget::Mixer, mixer::CH1_ON), 64), (LEFT_PEAK, 96), ((CcTarget::Panel(0), panel::RESO_INT), 96)];
const SAVED: u8 = 100;
/// The most CC messages, and 41h dumps, that may leave in one tick.
const MOST_IN_A_TICK: (usize, usize) = (35, 1);
/// Ticks a PANIC may wait for its answer, for each program change ahead of it if there are more than
/// one: each holds the commands back until its spacing ends.
const PANIC_WITHIN: u64 = 2;
/// Seeds the suite runs.
const SEEDS: u64 = 1000;
const PROGRAMS: usize = 3;
const SOUNDS: usize = 3;
/// Ticks after which nothing one step started is still on its way: a whole sound at one channel's 11
/// fields a tick, a reply asked for again, a connect's mode probe.
const SETTLES: u64 = 25;
/// Ticks a whole sound takes to leave, at 11 fields a tick.
const SOUND_LEAVES: u64 = 14;

const AGREE: &str = "the synth holds the live patch";
const LAST_EDIT: &str = "the last edit stands";
const RUN_GONE: &str = "a run that ended leaves nothing where it put it";
const RUN_ON_NEW_PROGRAM: &str = "after a program change a stop goes back to what the program stores";
const TOLD: &str = "whoever waits is told";
const TOLD_TRUE: &str = "whoever waits is told the truth";
const SILENT: &str = "nothing goes out after a shutdown";
const SOUND: &str = "the worker neither panics nor spins";
const BUDGET: &str = "a tick sends no more than its budget";
const REFUSED: &str = "pots are refused only where they cannot go";
const PULLED: &str = "a PULL reads the edit buffer";
const NOTES: &str = "a run that ended leaves no note sounding";
const PROMPT: &str = "a PANIC is not kept waiting";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    /// Let this many ticks pass.
    Wait(u64),
    /// Someone sets a field from this side.
    Edit(usize, u8),
    /// The same in the middle of the next tick's flush, which has read the live patch by then.
    EditInFlush(usize, u8),
    /// The person turns a knob on the synth.
    Knob(usize, u8),
    /// A caller asks for a panel's pots at 10 bits, the first at this value.
    Ask(usize, u16),
    /// A sound is loaded.
    Load(usize),
    /// A run starts and sweeps the fields whose bits are set, each tick. One already going is ended.
    Run(u8),
    /// The run sets a field once, a pot by its reading, and strikes a key it never lets go.
    RunSets(usize, u8),
    /// The run detunes a panel as it starts, and something may come around that.
    Detune(usize, u16, Amid),
    Stop,
    Panic,
    /// A trajectory moves a panel's cutoff to a value over this many ms.
    Trajectory(usize, u8, u64),
    Pull,
    /// The program is changed from here, or picked on the synth.
    Program(usize),
    Pick(usize),
    /// The live patch is written to a slot, the write lasting this many ticks.
    WriteSlot(usize, u64),
    Unplug,
    Plug,
}

/// What comes around a run's detune, between its start and its first tick.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Amid {
    Nothing,
    /// A PANIC before the pots are asked for, or after it.
    PanicFirst,
    PanicThen,
    Tick,
}

#[derive(Debug, Clone, PartialEq)]
struct Case {
    /// The curve, the synthetic table or the shipped one.
    law: usize,
    /// Multi-channel MIDI.
    multi: bool,
    /// The worker begins set to the other mode, and a connect puts it right.
    other_mode: bool,
    /// Ticks from each request to its reply, taken in turn.
    lags: [u64; 4],
    /// Each reply is made as it leaves, not as its request comes.
    made_late: bool,
    /// It ends with a shutdown on whatever is still going on.
    shutdown: bool,
    /// It begins on the sound the speaker saver may lower ([`loud_image`]).
    loud: bool,
    /// A run still going at the end rests before it is stopped, and what it set must be sounding.
    rests: bool,
    steps: Vec<Step>,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn index(&mut self, n: usize) -> usize {
        self.below(n as u64) as usize
    }

    fn cc(&mut self) -> u8 {
        self.below(128) as u8
    }
}

impl Case {
    fn drawn(seed: u64) -> Self {
        let mut g = Rng(seed);
        let (law, multi) = (g.index(3), g.below(4) > 0);
        let longest = 1 + g.below(4);
        let lags = std::array::from_fn(|_| g.below(longest + 1));
        let (made_late, shutdown) = (g.below(3) == 0, g.below(16) == 0);
        let mut steps = Vec::new();
        let mut asks = 0;
        for _ in 0..4 + g.below(20) {
            // Each its own, so a dump tells whose pots it carries.
            asks += 1;
            let pots = 60 + 31 * asks + g.below(20) as u16;
            let amid = [Amid::Nothing, Amid::Nothing, Amid::PanicFirst, Amid::PanicThen, Amid::Tick][g.index(5)];
            if matches!(steps.last(), Some(Step::Run(_) | Step::RunSets(..))) && g.below(2) == 0 {
                steps.push(Step::Detune(g.index(3), pots, amid));
                continue;
            }
            steps.push(match g.below(37) {
                0..=4 => Step::Edit(g.index(FIELDS.len()), g.cc()),
                5 => Step::EditInFlush(g.index(FIELDS.len()), g.cc()),
                6..=9 => Step::Knob(g.index(FIELDS.len()), g.cc()),
                10..=13 => Step::Ask(g.index(3), pots),
                14 => Step::Load(g.index(SOUNDS)),
                // Two draws, so that most sweep a few fields and leave some to be set once.
                15..=18 => Step::Run((g.below(1 << FIELDS.len()) & g.below(1 << FIELDS.len())) as u8),
                19 | 20 => Step::RunSets(g.index(FIELDS.len()), g.cc()),
                21..=23 => Step::Stop,
                24 | 25 => Step::Panic,
                26 => Step::Trajectory(g.index(3), g.cc(), 100 + g.below(80)),
                27..=29 => Step::Pull,
                30 | 31 => Step::Program(g.index(PROGRAMS)),
                32 | 33 => Step::Pick(g.index(PROGRAMS)),
                34 | 35 => Step::WriteSlot(g.index(PROGRAMS), 1 + g.below(9)),
                _ => [Step::Unplug, Step::Plug, Step::Plug][g.index(3)],
            });
            if g.below(3) > 0 {
                steps.push(Step::Wait(1 + g.below(4) * g.below(4)));
            }
        }
        let other_mode = g.below(16) == 0;
        let (loud, rests) = (g.below(3) == 0, g.below(2) == 0);
        Case { law, multi, other_mode, lags, made_late, shutdown, loud, rests, steps }
    }

    /// Smaller cases that may fail the same way, the boldest cuts first.
    fn smaller(&self) -> Vec<Case> {
        let mut out = Vec::new();
        let n = self.steps.len();
        let mut size = n.div_ceil(2);
        while size > 0 {
            for from in (0..n).step_by(size) {
                let mut c = self.clone();
                c.steps.drain(from..(from + size).min(n));
                out.push(c);
            }
            size = if size == 1 { 0 } else { size.div_ceil(2) };
        }
        for k in 0..n {
            let less = match self.steps[k] {
                Step::Wait(t) if t > 1 => vec![Step::Wait(1), Step::Wait(t / 2), Step::Wait(t - 1)],
                Step::Run(m) => (0..FIELDS.len()).filter(|b| m >> b & 1 == 1).map(|b| Step::Run(m & !(1 << b))).collect(),
                Step::Detune(p, x, amid) if amid != Amid::Nothing => vec![Step::Detune(p, x, Amid::Nothing)],
                Step::WriteSlot(s, t) if t > 1 => vec![Step::WriteSlot(s, t - 1)],
                _ => Vec::new(),
            };
            for step in less {
                let mut c = self.clone();
                c.steps[k] = step;
                out.push(c);
            }
        }
        let plain = Case { steps: self.steps.clone(), ..self.clone() };
        if self.shutdown {
            out.push(Case { shutdown: false, ..plain.clone() });
        }
        if self.loud {
            out.push(Case { loud: false, ..plain.clone() });
        }
        if self.rests {
            out.push(Case { rests: false, ..plain.clone() });
        }
        if self.other_mode {
            out.push(Case { other_mode: false, ..plain.clone() });
        }
        if self.made_late {
            out.push(Case { made_late: false, ..plain.clone() });
        }
        if !self.multi {
            out.push(Case { multi: true, ..plain.clone() });
        }
        for k in 0..self.lags.len() {
            if self.lags[k] != 1 {
                let mut c = plain.clone();
                c.lags[k] = 1;
                out.push(c);
            }
        }
        if self.law > 0 {
            out.push(Case { law: self.law - 1, ..plain });
        }
        out
    }
}

/// What a field may read once all is quiet.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reads {
    /// A pot at this 10-bit value.
    Ten(u16),
    /// The position a CC of this value sets, whatever the low bits.
    Cc(u8),
    Any,
}

impl Reads {
    fn cc(self) -> Option<u8> {
        match self {
            Reads::Ten(x) => Some(sysex::tenbit_to_cc(x)),
            Reads::Cc(v) => Some(v),
            Reads::Any => None,
        }
    }

    fn in_image(self, image: &ProgramImage, (target, cc): Field) -> bool {
        match self {
            Reads::Ten(x) => image.ten_bit(target, cc) == Some(x),
            Reads::Cc(v) => image.holds(target, cc, v),
            Reads::Any => true,
        }
    }
}

fn is_pot((target, cc): Field) -> bool {
    target != CcTarget::Mixer && panel::TEMPERAMENT.contains(&cc)
}

fn pot_field(p: usize, k: usize) -> Field {
    (CcTarget::Panel(p as u8), panel::TEMPERAMENT[k])
}

fn fields_of(patch: &HardwarePatch) -> Vec<(Field, u8)> {
    patch.implemented_ccs().map(|(ch, cc, v)| ((HardwarePatch::route_incoming(ch, cc).unwrap(), cc), v)).collect()
}

fn pots_from(first: u16) -> [u16; 12] {
    std::array::from_fn(|k| first + 11 * k as u16)
}

/// What a panel's pots read, for an edit that sets them.
fn readings(panel: usize, pots: &[u16; 12]) -> Vec<(CcTarget, u8, u8)> {
    (0..12).map(|k| (CcTarget::Panel(panel as u8), panel::TEMPERAMENT[k], sysex::tenbit_to_cc(pots[k]))).collect()
}

fn all_pots(image: &ProgramImage) -> [[u16; 12]; 3] {
    [0, 1, 2].map(|p| pots_of(image, p))
}

/// The run the steps have going: what it left in each field, and what the field read under that.
struct RunBook {
    ticket: RestoreTicket,
    sweeps: u8,
    /// It is still at its detune, before its first tick.
    starting: bool,
    /// Its ticks have begun, or its detune is done: it makes none from here on.
    goes: bool,
    left: HashMap<Field, u8>,
    under: HashMap<Field, Vec<Reads>>,
}

/// What the fields should read, kept from the steps and from what reached the synth, never from the
/// engine. A run's own writes are not in `want`: they are what must be gone.
struct Book {
    table: bool,
    tick: u64,
    want: HashMap<Field, Vec<Reads>>,
    run: Option<RunBook>,
    /// Every field a run ever moved.
    by_runs: Vec<Field>,
    /// What each field read before the last program change, shown until the reply.
    shown: HashMap<Field, Vec<Reads>>,
    /// What the last program change loaded, and its tick.
    loaded: HashMap<Field, Vec<Reads>>,
    changed: Option<u64>,
    /// Program changes asked for that have not reached the synth: how many edits came before each,
    /// and its tick.
    asked_changes: VecDeque<(usize, u64)>,
    /// Until this tick an edit may still count as made on the program before.
    crosses_until: u64,
    edits: Vec<Written>,
    /// Knobs turned on the synth, and what each field read before its last turn.
    turned: Vec<Written>,
    turned_from: HashMap<Field, Vec<Reads>>,
    /// When a sound was last loaded here.
    sound_at: Option<u64>,
    /// The trajectory going: its field, and the tick it is over for sure.
    trajectory: Option<(Field, u64)>,
    /// The last tick one was on.
    played_at: Option<u64>,
    /// When steps last moved a field, as they see it.
    touched: HashMap<Field, u64>,
    knobs: HashMap<Field, u64>,
    /// How often anything has moved each pot.
    pot_moves: HashMap<Field, u64>,
    /// When a synth was last linked.
    plugged: Option<u64>,
    /// When a run last moved a field or put it back.
    run_at: HashMap<Field, u64>,
    /// When the last run ended.
    ended: Option<u64>,
    /// The cable went, or the port opened again, before a program change's reply: no edit buffer is
    /// read until the connect reads one.
    reply_lost: bool,
}

/// One field written from this side.
#[derive(Clone, Copy)]
struct Written {
    at: u64,
    field: Field,
    reads: Reads,
}

impl Book {
    fn new(table: bool, image: &ProgramImage) -> Self {
        let mut b = Book {
            table,
            tick: 0,
            want: HashMap::new(),
            run: None,
            by_runs: Vec::new(),
            shown: HashMap::new(),
            loaded: HashMap::new(),
            changed: None,
            asked_changes: VecDeque::new(),
            crosses_until: 0,
            edits: Vec::new(),
            turned: Vec::new(),
            turned_from: HashMap::new(),
            sound_at: None,
            trajectory: None,
            played_at: None,
            touched: HashMap::new(),
            knobs: HashMap::new(),
            pot_moves: HashMap::new(),
            plugged: None,
            run_at: HashMap::new(),
            ended: None,
            reply_lost: false,
        };
        b.want = b.stored(image);
        b
    }

    fn stored(&self, image: &ProgramImage) -> HashMap<Field, Vec<Reads>> {
        let reads = |f: Field, v: u8| if self.table && is_pot(f) { Reads::Ten(image.ten_bit(f.0, f.1).unwrap()) } else { Reads::Cc(v) };
        fields_of(&image.patch()).into_iter().map(|(f, v)| (f, vec![reads(f, v)])).collect()
    }

    fn since(&self, at: Option<u64>) -> u64 {
        at.map_or(u64::MAX, |t| self.tick - t)
    }

    /// A program change has reached the synth and its reply may not have been read.
    fn reply_due(&self) -> bool {
        self.since(self.changed) < SETTLES
    }

    /// A program change is asked for, or its reply may not have been read.
    fn changing(&self) -> bool {
        !self.asked_changes.is_empty() || self.tick < self.crosses_until || self.reply_due()
    }

    fn probing(&self) -> bool {
        self.since(self.plugged) < SETTLES
    }

    fn moved(&mut self, f: Field) {
        self.touched.insert(f, self.tick);
        *self.pot_moves.entry(f).or_default() += 1;
    }

    fn add(&mut self, f: Field, more: &[Reads]) {
        let want = self.want.entry(f).or_default();
        for r in more {
            if !want.contains(r) {
                want.push(*r);
            }
        }
    }

    /// Someone set `f` from this side, alone or with a whole sound.
    fn edited(&mut self, f: Field, reads: Reads, sound: bool) {
        let mut before = self.want.insert(f, vec![reads]).unwrap_or_default();
        if self.trajectory.is_some() {
            before.iter_mut().for_each(|r| *r = r.cc().map_or(*r, Reads::Cc));
        }
        let same = |rs: Option<&Vec<Reads>>| rs.is_some_and(|rs| rs.iter().any(|r| r.cc() == reads.cc()));
        let crosses = self.tick < self.crosses_until || !self.asked_changes.is_empty() || self.trajectory.is_some();
        // A sound loaded during a connect is one whole, where it reads as before too.
        let unseen = (self.reply_due() || (self.probing() && !sound)) && same(self.shown.get(&f));
        if crosses || unseen {
            self.add(f, &before);
            if self.probing() && !sound {
                self.add(f, &self.shown[&f].clone());
            }
        }
        if sound && let Some(run) = self.run.as_mut() {
            run.left.remove(&f);
        }
        self.edits.push(Written { at: self.tick, field: f, reads });
        self.moved(f);
        if !sound {
            self.saver_lowers();
            self.saver_lowers_the_old_program(f, reads);
        }
    }

    /// Someone set `f` before the reply to a program change: the live patch still has the old
    /// program's volume, and what the saver holds that to goes to the new program with the edit.
    fn saver_lowers_the_old_program(&mut self, f: Field, reads: Reads) {
        let brings_it_in = f == LEFT_PEAK && reads.cc() >= Some(HOT[1].1);
        if brings_it_in && self.reply_due() && self.shown[&LEFT_VOLUME].iter().any(|r| r.cc() > Some(SAVED)) {
            self.add(LEFT_VOLUME, &[Reads::Cc(SAVED)]);
            self.edits.push(Written { at: self.tick, field: LEFT_VOLUME, reads: Reads::Cc(SAVED) });
        }
    }

    /// What someone set may have brought the speaker saver in: LEFT's volume then stays where it is
    /// held to, as part of their edit. Where a run held it there already, or it is not sure that it
    /// came in, the volume may be either.
    fn saver_lowers(&mut self) {
        let may = HOT.iter().all(|(f, from)| self.want[f].iter().any(|r| r.cc().is_none_or(|v| v >= *from)));
        let sure = HOT.iter().all(|(f, from)| self.want[f].iter().all(|r| r.cc().is_some_and(|v| v >= *from)));
        let over = |r: &Reads| r.cc().is_some_and(|v| v > SAVED);
        if !may || !self.want[&LEFT_VOLUME].iter().any(over) {
            return;
        }
        if sure && self.run.as_ref().is_none_or(|r| !r.left.contains_key(&LEFT_VOLUME)) {
            self.want.get_mut(&LEFT_VOLUME).unwrap().iter_mut().filter(|r| over(r)).for_each(|r| *r = Reads::Cc(SAVED));
        } else {
            self.add(LEFT_VOLUME, &[Reads::Cc(SAVED)]);
        }
        self.edits.push(Written { at: self.tick, field: LEFT_VOLUME, reads: Reads::Cc(SAVED) });
    }

    /// The same under a run's write: the volume is the run's doing, and goes back with its stop.
    fn saver_lowers_under_run(&mut self) {
        let Some(run) = self.run.as_ref() else { return };
        let reads = |f: Field| run.left.get(&f).map_or_else(|| self.want[&f].clone(), |&v| vec![Reads::Cc(v)]);
        let may = HOT.iter().all(|&(f, from)| reads(f).iter().any(|r| r.cc().is_none_or(|v| v >= from)));
        if may && reads(LEFT_VOLUME).iter().any(|r| r.cc().is_some_and(|v| v > SAVED)) {
            self.run_moved(LEFT_VOLUME, SAVED);
        }
    }

    fn run_moved(&mut self, f: Field, left: u8) {
        // A knob the worker has not read yet, turned to the very value the run now writes, does not
        // show as a hand's.
        let to = self.turned.iter().rev().find(|w| w.field == f && self.since(Some(w.at)) < 2).map(|w| w.reads);
        if to.is_some_and(|r| r.cc() == Some(left)) {
            self.add(f, &self.turned_from[&f].clone());
        }
        if self.reply_due() {
            // An edit back to it before the reply does not show.
            self.shown.entry(f).or_default().push(Reads::Cc(left));
        }
        let under = self.want[&f].clone();
        if !self.by_runs.contains(&f) {
            self.by_runs.push(f);
        }
        self.run_touches(f);
        if let Some(run) = self.run.as_mut() {
            run.left.insert(f, left);
            run.under.insert(f, under);
        }
    }

    fn run_ended(&mut self) {
        let Some(run) = self.run.take() else { return };
        run.left.keys().for_each(|&f| self.run_touches(f));
        self.ended = Some(self.tick);
    }

    fn run_touches(&mut self, f: Field) {
        self.moved(f);
        self.run_at.insert(f, self.tick);
    }

    /// `image` is in the synth's edit buffer from a program change that counts from edit `from` on.
    fn program_loaded(&mut self, image: &ProgramImage, from: usize) {
        let stored = self.stored(image);
        let before = std::mem::replace(&mut self.want, stored);
        self.loaded = self.want.clone();
        if self.probing() {
            // The probe begins again on the new edit buffer.
            self.plugged = Some(self.tick);
        }
        // Changed again before the reply, it still shows the program before both.
        let still_shown = if self.reply_due() { std::mem::take(&mut self.shown) } else { HashMap::new() };
        self.changed = Some(self.tick);
        for k in from..self.edits.len() {
            let w = self.edits[k];
            self.add(w.field, &[w.reads]);
        }
        if self.trajectory.is_some() || self.since(self.played_at) < 4 {
            // It goes on writing the sound it began on over the new one, to its last tick.
            self.want.values_mut().chain(self.loaded.values_mut()).for_each(|w| w.push(Reads::Any));
        }
        self.shown = before;
        for (f, reads) in still_shown {
            self.shown.entry(f).or_default().extend(reads);
        }
        if let Some(run) = self.run.as_mut() {
            for (f, under) in &mut run.under {
                *under = self.want[f].clone();
            }
        }
        self.pots_moved();
    }

    fn pots_moved(&mut self) {
        (0..36).for_each(|k| *self.pot_moves.entry(pot_field(k / 12, k % 12)).or_default() += 1);
    }

    /// The synth's edit buffer is about to be read. After a program change it replaces what has not
    /// been sent: this tick's edits, one a run has covered, what is left of a whole sound, and under
    /// a table every pot, as no dump goes before it.
    fn reply_comes(&mut self) {
        if !self.reply_due() {
            return;
        }
        let since = self.changed.unwrap_or(0);
        let busy = self.since(self.sound_at.max(self.played_at)) < SOUND_LEAVES || self.probing();
        let edits: Vec<Written> = self.edits.iter().filter(|w| w.at >= since).copied().collect();
        for w in &edits {
            let covered = self.run_at.get(&w.field).is_some_and(|&t| t >= w.at);
            if w.at == self.tick || busy || covered || (self.table && is_pot(w.field)) {
                // Or an edit before it that had been sent, behind the change if it was asked for just
                // before it left, or a knob turned before it.
                let mut stored = self.loaded[&w.field].clone();
                stored.extend(self.edits.iter().filter(|e| e.field == w.field && e.at + 4 > since).map(|e| e.reads));
                stored.extend(self.turned.iter().filter(|e| e.field == w.field && e.at >= since).map(|e| e.reads));
                self.add(w.field, &stored);
                if HOT.iter().any(|h| h.0 == w.field) {
                    // Nor may it have brought the saver in.
                    self.add(LEFT_VOLUME, &self.loaded[&LEFT_VOLUME].clone());
                }
                if let Some(under) = self.run.as_mut().and_then(|r| r.under.get_mut(&w.field)) {
                    under.extend(stored);
                }
            }
        }
        // An edited volume can meet the program's own PEAK.
        self.saver_lowers();
    }

    /// The synth is linked again and its edit buffer becomes the live patch: an edit that may not
    /// have left before is lost with it.
    fn connected(&mut self, image: &ProgramImage, out: Option<u64>) {
        let from = out.unwrap_or(self.tick).saturating_sub(SOUND_LEAVES);
        let held = self.stored(image);
        for w in self.edits.clone().iter().filter(|w| w.at >= from) {
            let held = held[&w.field].clone();
            self.add(w.field, &held);
        }
        if self.trajectory.is_some() {
            self.want.values_mut().for_each(|w| w.push(Reads::Any));
        }
        self.saver_lowers();
        // An edit during the connect to what the live patch read as it began does not show.
        for (f, want) in &self.want {
            self.shown.entry(*f).or_default().extend(want);
        }
        self.reply_lost |= self.changing();
        self.asked_changes.retain(|c| c.1 == self.tick);
        self.plugged = Some(self.tick);
    }

    /// The trajectory going was cut off: its field stays anywhere on the way.
    fn trajectory_cut(&mut self) {
        if let Some((f, _)) = self.trajectory.take() {
            self.want.insert(f, vec![Reads::Any]);
        }
    }

    /// The broken invariant a field that reads something else stands for.
    fn blame(&self, f: Field) -> &'static str {
        match (self.by_runs.contains(&f), self.changed) {
            (true, Some(_)) => RUN_ON_NEW_PROGRAM,
            (true, None) => RUN_GONE,
            _ => LAST_EDIT,
        }
    }
}

/// The synth's end.
struct Synth {
    image: ProgramImage,
    programs: Vec<ProgramImage>,
    layout: WireLayout,
    decoder: WireDecoder,
    lags: [u64; 4],
    made_late: bool,
    requests: usize,
    /// Each reply's tick, and the reply where it is made already.
    replies: VecDeque<(u64, Option<Vec<u8>>)>,
    /// The pots of each 41h taken.
    dumps: Vec<[[u16; 12]; 3]>,
    last_dump: Option<u64>,
    last_cc: HashMap<Field, u64>,
    all_off: usize,
    writes: usize,
    /// The CC messages and 41h dumps that came in this tick, but for those sent past the budget.
    in_tick: (usize, usize),
    /// The keys sounding, as (channel, note).
    sounding: HashSet<(u8, u8)>,
}

/// Someone who waits for an answer from the worker.
enum Waits {
    /// For pots, a (panel, its 12) with each pot's count of moves, and the dumps taken before.
    Pots { rx: Receiver<SentAt>, panel: usize, pots: [u16; 12], moves: [u64; 12], dumps: usize },
    /// For a PANIC sent at a tick, and how many it may take.
    Panic { rx: Receiver<Result<PanicSent, PanicFailed>>, all_off: usize, at: u64, within: u64 },
    Slot { rx: Receiver<SentAt>, writes: usize },
    /// A PULL, which no one answers: a request leaves for it, and an edit buffer is read since.
    Pull { requests: usize, asked: Instant, at: u64 },
}

type Broken = (&'static str, String);

/// The readings each field may have.
type ShouldRead = HashMap<Field, Vec<Reads>>;

struct Drive {
    e: Arc<Engine>,
    life: Arc<WorkerLife>,
    /// What the engine sent the worker, passed on as each tick begins.
    commands: Receiver<Command>,
    to_worker: Sender<Command>,
    w: Option<Worker>,
    port: FakeSynth,
    read: usize,
    clock: TestClock,
    synth: Synth,
    book: Book,
    sounds: Vec<HardwarePatch>,
    linked: bool,
    out_since: Option<u64>,
    /// What the synth held then, and what the fields should have read before each pick since.
    out_image: Option<(ProgramImage, Vec<ShouldRead>)>,
    /// A slot write under way: its lock, the slot, the patch until it is sent, when it ends.
    slot_write: Option<(SlotWriteLock, usize, Option<HardwarePatch>, u64)>,
    /// Trajectories started that the worker has not been passed.
    played: VecDeque<ps3300_core::trajectory::ResolvedTrajectory>,
    waits: Vec<Waits>,
    /// The run going sweeps nothing for now.
    resting: bool,
    /// The steps that did something.
    did: Vec<Step>,
}

impl Drop for Drive {
    /// The engine's drop waits for its worker's end, which a drive cut short never reaches.
    fn drop(&mut self) {
        self.life.ended(WorkerState::Stopped, "the drive is over".into());
    }
}

/// A sound whose volumes the speaker saver, left on, has no call to lower.
fn quiet_image(seed: u32, name: &str) -> ProgramImage {
    let mut image = open_image(seed, name);
    mixer::CH_VOLUME.iter().zip([70, 75, 80]).for_each(|(&cc, v)| assert!(image.set_cc(CcTarget::Mixer, cc, v)));
    image
}

/// A sound that is loud on LEFT alone: its PEAK, turned up, brings the speaker saver in.
fn loud_image(seed: u32, name: &str) -> ProgramImage {
    let mut image = quiet_image(seed, name);
    HOT.iter().for_each(|&((target, cc), from)| assert!(image.set_cc(target, cc, from + 4)));
    assert!(image.set_cc(LEFT_PEAK.0, LEFT_PEAK.1, 40) && image.set_cc(LEFT_VOLUME.0, LEFT_VOLUME.1, 120));
    image
}

impl Drive {
    fn new(case: &Case, laws: &[ps3300_core::pot_law::InUse; 3]) -> Self {
        let law = laws[case.law];
        let image = if case.loud { loud_image(12, "Pad") } else { quiet_image(12, "Pad") };
        let mut e = Engine::start(EngineConfig { midi_enabled: false, pot_law: law, ..Default::default() });
        assert!(e.shutdown());
        ENGINES.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| !std::ptr::eq(r.engine.as_ptr(), Arc::as_ptr(&e)));
        // The engine's commands come here, and its worker counts as running again.
        let (tx, commands) = mpsc::channel();
        let life = Arc::new(WorkerLife::new());
        {
            let e = Arc::get_mut(&mut e).expect("the first worker is gone and the list let go");
            (e.tx, e.life) = (tx, life.clone());
        }
        e.write(|s| s.live_patch = image.patch());
        let layout = WireLayout { global_channel: 0, multi_channel: case.multi };
        let (to_worker, mut w) = worker(&e, WireLayout { multi_channel: case.multi != case.other_mode, ..layout });
        let port = FakeSynth::new();
        port.set_answer_reads(false);
        port.set_status_reply(None);
        w.config.fake_synth = Some(port.clone());
        w.config.adopt_edit_buffer = true;
        // Long before now, so that what still reads the real clock finds itself far ahead: the mode
        // probe then never gives up on a synth that answers.
        let clock = TestClock(Arc::new(Mutex::new(Instant::now() - Duration::from_secs(600))));
        w.clock = Box::new(clock.clone());
        let programs = [(44, "Strings"), (31, "Brass"), (57, "Organ")].map(|(seed, name)| quiet_image(seed, name)).to_vec();
        let sounds: [_; SOUNDS] = [quiet_image(71, "Bells"), quiet_image(83, "Choir"), loud_image(95, "Lead")];
        let sounds = sounds.iter().map(ProgramImage::patch).collect();
        let book = Book::new(law.table(), &image);
        let synth = Synth {
            image: image.clone(),
            programs,
            layout,
            decoder: WireDecoder::default(),
            lags: case.lags,
            made_late: case.made_late,
            requests: 0,
            replies: VecDeque::new(),
            dumps: Vec::new(),
            last_dump: None,
            last_cc: HashMap::new(),
            all_off: 0,
            writes: 0,
            in_tick: (0, 0),
            sounding: HashSet::new(),
        };
        w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &image))).unwrap();
        Drive {
            e,
            life,
            commands,
            to_worker,
            w: Some(w),
            port,
            read: 0,
            clock,
            synth,
            book,
            sounds,
            linked: true,
            out_since: None,
            out_image: None,
            slot_write: None,
            played: VecDeque::new(),
            waits: Vec::new(),
            resting: false,
            did: Vec::new(),
        }
    }

    fn worker(&mut self) -> &mut Worker {
        self.w.as_mut().expect("the worker runs until the shutdown")
    }

    fn arrives(&mut self, message: Vec<u8>) {
        let at = self.clock.now();
        self.worker().incoming_tx.send((at, message)).unwrap();
    }

    fn probing(&self) -> bool {
        self.book.probing()
    }

    /// The synth takes what has come down the cable.
    fn synth_reads(&mut self) {
        let tick = self.book.tick;
        for m in self.port.received_since(self.read) {
            self.read += 1;
            if let Some((slot, image)) = sysex::dump_image(&m) {
                match slot {
                    None => {
                        self.synth.dumps.push(all_pots(&image));
                        self.synth.last_dump = Some(tick);
                        self.synth.in_tick.1 += 1;
                        self.synth.image = image;
                    }
                    Some(slot) => {
                        self.synth.writes += 1;
                        self.synth.programs[usize::from(slot.program)] = image;
                    }
                }
            } else if sysex::is_current_dump_request(&m) {
                let due = tick + self.synth.lags[self.synth.requests % 4];
                let due = self.synth.replies.back().map_or(due, |r| r.0.max(due));
                self.synth.requests += 1;
                let made = (!self.synth.made_late).then(|| sysex::current_dump_image(0, &self.synth.image));
                self.synth.replies.push_back((due, made));
            } else if is_program_change(&m) {
                self.synth.image = self.synth.programs[usize::from(m[1])].clone();
                let from = self.book.asked_changes.pop_front().map_or(self.book.edits.len(), |c| c.0);
                self.book.program_loaded(&self.synth.image, from);
            } else if let [status, num, value] = m[..]
                && status & 0xF0 == 0xB0
            {
                let silences = [ps3300_core::cc::CC_ALL_NOTES_OFF, ps3300_core::cc::CC_ALL_SOUND_OFF].contains(&num);
                if silences {
                    self.synth.sounding.retain(|k| k.0 != status & 0x0F);
                }
                let bank = [ps3300_core::cc::CC_BANK_SELECT_MSB, ps3300_core::cc::CC_BANK_SELECT_LSB].contains(&num);
                self.synth.in_tick.0 += usize::from(!silences && !bank);
                self.synth.all_off += usize::from(num == ps3300_core::cc::CC_ALL_NOTES_OFF);
                if let Some((ch, cc, v)) = self.synth.decoder.decode(&self.synth.layout, status & 0x0F, num, value) {
                    let target = HardwarePatch::route_incoming(ch, cc).unwrap();
                    self.synth.image.set_cc(target, cc, v);
                    self.synth.last_cc.insert((target, cc), tick);
                }
            } else if let [status, note, velocity] = m[..]
                && is_note_message(&m)
            {
                let key = (status & 0x0F, note);
                if status & 0xF0 == 0x90 && velocity > 0 {
                    self.synth.sounding.insert(key);
                } else {
                    self.synth.sounding.remove(&key);
                }
            }
        }
    }

    /// The gap before a grid tick ends: replies due, the run's writes, the slot write's next step, the
    /// commands. Then the tick, and every wake before the next.
    fn tick(&mut self) -> Result<(), Broken> {
        while self.synth.replies.front().is_some_and(|r| r.0 <= self.book.tick) {
            let made = self.synth.replies.pop_front().unwrap().1;
            let reply = made.unwrap_or_else(|| sysex::current_dump_image(0, &self.synth.image));
            self.book.reply_comes();
            self.arrives(reply);
        }
        self.run_sweeps();
        self.slot_write_goes_on();
        self.pass_commands();
        self.worker().wait();
        self.synth.in_tick = (0, 0);
        for wakes in 0.. {
            if wakes > 50 {
                return Err((SOUND, "the worker woke 50 times in one tick".into()));
            }
            let life = self.life.clone();
            if let Some((_, why)) = self.worker().wake(&life) {
                return Err((SOUND, format!("the worker ended: {why}")));
            }
            self.synth_reads();
            let w = self.worker();
            if w.next_wake() >= w.grid.expect("a tick has run") {
                break;
            }
            w.wait();
        }
        let (ccs, dumps) = self.synth.in_tick;
        if ccs > MOST_IN_A_TICK.0 || dumps > MOST_IN_A_TICK.1 {
            return Err((BUDGET, format!("{ccs} CC messages and {dumps} dumps left in one tick")));
        }
        // By then a connect has let the notes it held back go.
        let over = self.linked && self.book.run.is_none() && self.book.since(self.book.ended) > SETTLES && !self.probing();
        if over && self.book.ended.is_some() && !self.synth.sounding.is_empty() {
            return Err((NOTES, format!("(channel, note) {:?}", self.synth.sounding)));
        }
        self.book.reply_lost &= !self.linked || self.probing();
        self.book.tick += 1;
        if self.book.trajectory.is_some() {
            // It writes every pot's reading each tick.
            self.book.pots_moved();
            self.book.played_at = Some(self.book.tick);
        }
        if let Some((f, _)) = self.book.trajectory.take_if(|t| t.1 <= self.book.tick) {
            let reads = self.book.want[&f][0];
            self.book.edits.push(Written { at: self.book.tick, field: f, reads });
        }
        self.hear_answers()
    }

    fn pass_commands(&mut self) {
        while let Ok(c) = self.commands.try_recv() {
            let c = match c {
                // Started on the real clock, which this worker does not go by.
                Command::Play(_, epoch, fine) => {
                    let traj = self.played.pop_front().expect("resolved as it was played");
                    Command::Play(Box::new(TrajectoryRunner::new(traj, self.clock.now())), epoch, fine)
                }
                c => c,
            };
            self.to_worker.send(c).unwrap();
        }
    }

    fn run_sweeps(&mut self) {
        let resting = self.resting;
        let Some(run) = self.book.run.as_mut().filter(|r| !r.starting && !resting) else { return };
        run.goes = true;
        let (ticket, sweeps, tick) = (run.ticket, run.sweeps, self.book.tick);
        let ccs: Vec<(CcTarget, u8, u8)> =
            (0..FIELDS.len()).filter(|k| sweeps >> k & 1 == 1).map(|k| (FIELDS[k].0, FIELDS[k].1, ((tick * 7 + k as u64 * 29) % 125) as u8)).collect();
        if !ccs.is_empty() && self.e.write_restorable(ticket, &ccs, &[]).is_some() {
            ccs.iter().for_each(|c| self.book.run_moved((c.0, c.1), c.2));
            self.book.saver_lowers_under_run();
        }
    }

    fn slot_write_goes_on(&mut self) {
        let tick = self.book.tick;
        let Some((_, slot, patch, ends)) = &mut self.slot_write else { return };
        if let Some(patch) = patch.take() {
            let image = self.synth.programs[*slot].with_patch(&patch);
            let sent = self.e.send_timed(vec![sysex::program_dump(0, ProgramSlot::new(0, *slot as u8), &image)]);
            self.waits.push(Waits::Slot { rx: sent.expect("the worker runs"), writes: self.synth.writes });
        } else if *ends <= tick {
            self.slot_write = None;
        }
    }

    /// Whoever has an answer by now is off the list, once it is checked against what the synth got.
    fn hear_answers(&mut self) -> Result<(), Broken> {
        for w in std::mem::take(&mut self.waits) {
            let lie = |what: String| Err((TOLD_TRUE, what));
            match w {
                Waits::Pots { rx, panel, pots, moves, dumps } => match rx.try_recv() {
                    Err(mpsc::TryRecvError::Empty) => self.waits.push(Waits::Pots { rx, panel, pots, moves, dumps }),
                    Err(e) => return Err((TOLD, format!("pots for panel {panel} from {}: {e}", pots[0]))),
                    Ok(told) => {
                        let since = &self.synth.dumps[dumps..];
                        let moved: [bool; 12] = std::array::from_fn(|k| self.book.pot_moves.get(&pot_field(panel, k)).copied().unwrap_or(0) != moves[k]);
                        let whole = since.iter().any(|d| d[panel] == pots);
                        let went = since.iter().any(|d| (0..12).all(|k| moved[k] || d[panel][k] == pots[k]));
                        if told.is_ok() != went && (told.is_ok() || whole) {
                            return lie(format!("pots for panel {panel} from {}: told {:?}, in a dump {went}", pots[0], told.map(|_| "they left")));
                        }
                    }
                },
                Waits::Pull { requests, asked, at } => {
                    let read = self.e.last_edit_buffer_dump().is_some_and(|d| d.received_at > asked);
                    if self.synth.requests == requests || !read {
                        if self.book.tick - at > SETTLES {
                            return Err((PULLED, format!("{} requests since, an edit buffer read {read}", self.synth.requests - requests)));
                        }
                        self.waits.push(Waits::Pull { requests, asked, at });
                    }
                }
                Waits::Panic { rx, all_off, at, within } => match rx.try_recv() {
                    Err(mpsc::TryRecvError::Empty) if self.book.tick - at > within => {
                        return Err((PROMPT, format!("no answer {} ticks after it", self.book.tick - at)));
                    }
                    Err(mpsc::TryRecvError::Empty) => self.waits.push(Waits::Panic { rx, all_off, at, within }),
                    Err(e) => return Err((TOLD, format!("a PANIC: {e}"))),
                    Ok(told) => {
                        let went = self.synth.all_off > all_off;
                        if told != Ok(if went { PanicSent::ToSynth } else { PanicSent::NoSynth }) {
                            return lie(format!("a PANIC: told {told:?}, on the synth {went}"));
                        }
                    }
                },
                Waits::Slot { rx, writes } => match rx.try_recv() {
                    Err(mpsc::TryRecvError::Empty) => self.waits.push(Waits::Slot { rx, writes }),
                    Err(e) => return Err((TOLD, format!("a slot write: {e}"))),
                    Ok(told) => {
                        let went = self.synth.writes > writes;
                        if told.is_ok() != went {
                            return lie(format!("a slot write: told {told:?}, on the synth {went}"));
                        }
                    }
                },
            }
        }
        Ok(())
    }

    /// Ask for a panel's pots with their readings in the live patch, as a tool does, for whoever.
    fn asks(&mut self, panel: usize, pots: [u16; 12]) -> Result<(), String> {
        let (_, rx) = self.e.write_pots(&[(panel, pots)], |s| s.set_ccs_live(&readings(panel, &pots)))?;
        self.waits_for(rx, panel, pots);
        Ok(())
    }

    /// Pots were refused: they may be under the curve, while a program change waits, which has taken
    /// the edit buffer away, and with none read since, its reply lost with the cable.
    fn refused(&self, why: &str) -> Result<(), Broken> {
        if self.book.table && !self.book.changing() && !self.book.reply_lost { Err((REFUSED, why.to_string())) } else { Ok(()) }
    }

    fn waits_for(&mut self, rx: Receiver<SentAt>, panel: usize, pots: [u16; 12]) {
        // Counted after the ask's own move, which the caller notes next.
        let moves = std::array::from_fn(|k| self.book.pot_moves.get(&pot_field(panel, k)).copied().unwrap_or(0) + 1);
        self.waits.push(Waits::Pots { rx, panel, pots, moves, dumps: self.synth.dumps.len() });
    }

    /// The cable went or came back: a PANIC that waits is counted from here again, as a change ahead
    /// of it may now wait behind the connect's own request.
    fn panics_wait_from_here(&mut self) {
        for w in &mut self.waits {
            if let Waits::Panic { at, .. } = w {
                *at = self.book.tick;
            }
        }
    }

    fn panic(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.e.panic_with(Some(tx)).expect("the worker runs");
        let within = PANIC_WITHIN * self.book.asked_changes.len().max(1) as u64;
        self.waits.push(Waits::Panic { rx, all_off: self.synth.all_off, at: self.book.tick, within });
        self.book.run_ended();
        self.book.trajectory_cut();
    }

    /// A run's detune, as the policy tools make it.
    fn detune(&mut self, panel: usize, first: u16, amid: Amid) -> Result<(), Broken> {
        let run = self.book.run.as_mut().unwrap();
        run.starting = true;
        let ticket = run.ticket;
        let pots = pots_from(first);
        if amid == Amid::PanicFirst {
            self.panic();
        }
        if let Some((_, sent)) = self.e.for_run(ticket).write_pots(&[(panel, pots)], &readings(panel, &pots)) {
            if self.book.run.is_none() {
                return Err((RUN_GONE, "a run stopped wrote its pots".into()));
            }
            match sent {
                Ok(rx) => self.waits_for(rx, panel, pots),
                Err(why) => self.refused(&why)?,
            }
            (0..12).for_each(|k| self.book.run_moved(pot_field(panel, k), sysex::tenbit_to_cc(pots[k])));
        }
        match amid {
            Amid::PanicThen => self.panic(),
            Amid::Tick => self.tick()?,
            Amid::Nothing | Amid::PanicFirst => {}
        }
        if let Some(run) = self.book.run.as_mut() {
            (run.starting, run.goes) = (false, true);
        }
        Ok(())
    }

    /// Whether a knob was turned in the last two ticks, which the worker may not have read yet.
    fn knob_unread(&self, f: Option<Field>) -> bool {
        self.book.knobs.iter().any(|(&k, &at)| f.is_none_or(|f| f == k) && self.book.tick - at < 2)
    }

    /// Do `step`, or nothing where it does not apply now.
    fn step(&mut self, step: Step) -> Result<(), Broken> {
        let tick = self.book.tick;
        let changing = self.book.changing();
        let applies = match step {
            Step::Edit(k, _) | Step::EditInFlush(k, _) => !self.knob_unread(Some(FIELDS[k])),
            Step::Ask(..) | Step::Detune(..) | Step::Load(_) => !self.knob_unread(None),
            // One turned to what it reads already sends nothing.
            Step::Knob(k, v) if self.synth.image.patch().get(FIELDS[k].0, FIELDS[k].1) == v => false,
            Step::Knob(k, _) => {
                let f = FIELDS[k];
                let long_ago = |t: Option<&u64>| t.is_none_or(|t| tick - t > 5);
                let sound_out = self.book.since(self.book.sound_at) > SOUND_LEAVES;
                let dump_out = !is_pot(f) || long_ago(self.synth.last_dump.as_ref());
                long_ago(self.book.touched.get(&f)) && long_ago(self.synth.last_cc.get(&f)) && sound_out && dump_out && !(self.probing() && is_pot(f))
            }
            Step::Trajectory(..) => self.linked && !changing && !self.probing() && !self.knob_unread(None),
            Step::WriteSlot(..) => self.linked && self.slot_write.is_none() && self.e.program_change_pending().is_none(),
            Step::Pick(_) => true,
            Step::Unplug => self.linked && !self.probing(),
            Step::Plug => !self.probing(),
            Step::Run(_) => self.book.trajectory.is_none(),
            Step::RunSets(..) | Step::Stop => self.book.run.is_some(),
            _ => true,
        };
        let applies = applies && !matches!(step, Step::Detune(..) if self.book.run.as_ref().is_none_or(|r| r.goes));
        if !applies {
            return Ok(());
        }
        self.did.push(step);
        match step {
            Step::Wait(ticks) => (0..ticks).try_for_each(|_| self.tick())?,
            Step::Edit(k, v) => {
                let f = FIELDS[k];
                // Set to what the live patch shows of the program before, it changes nothing there.
                let nothing = self.book.reply_due() && self.e.live_patch().get(f.0, f.1) == v;
                let before = self.book.want.get(&f).cloned().unwrap_or_default();
                self.e.write(|s| s.set_cc_live(f.0, f.1, v));
                self.book.edited(f, Reads::Cc(v), false);
                if nothing {
                    self.book.add(f, &before);
                }
            }
            Step::EditInFlush(k, v) => {
                let set = move |e: &Engine| _ = e.write(|s| s.set_cc_live(FIELDS[k].0, FIELDS[k].1, v));
                let done = Arc::new(AtomicBool::new(false));
                let once = done.clone();
                self.worker().in_flush = Some(Box::new(move |e| {
                    if !once.swap(true, Ordering::SeqCst) {
                        set(e);
                    }
                }));
                self.tick()?;
                self.worker().in_flush = None;
                if !done.load(Ordering::SeqCst) {
                    // No flush in a connect.
                    set(&self.e);
                }
                self.book.edited(FIELDS[k], Reads::Cc(v), false);
            }
            Step::Knob(k, v) => {
                let f = FIELDS[k];
                self.synth.image.set_cc(f.0, f.1, v);
                let before = self.book.want.insert(f, vec![Reads::Cc(v)]).unwrap();
                self.book.turned_from.insert(f, before.clone());
                if self.book.trajectory.is_some() {
                    // It may write the old reading again, without a pot's low bits.
                    self.book.add(f, &before.into_iter().map(|r| r.cc().map_or(r, Reads::Cc)).collect::<Vec<_>>());
                }
                // To the very value the run holds there it reads as the synth's echo of the run.
                let under = self.book.run.as_ref().filter(|r| r.left.get(&f) == Some(&v)).map(|r| r.under[&f].clone());
                self.book.add(f, &under.unwrap_or_default());
                self.book.moved(f);
                self.book.knobs.insert(f, tick);
                self.book.turned.push(Written { at: tick, field: f, reads: Reads::Cc(v) });
                self.book.saver_lowers();
                self.book.saver_lowers_the_old_program(f, Reads::Cc(v));
                if self.linked {
                    let channel = if self.synth.layout.multi_channel { f.0.channel() } else { 0 };
                    let wire = self.synth.layout.encode([0xB0 | f.0.channel(), f.1, v]);
                    assert!(wire.iter().all(|m| m[0] & 0x0F == channel));
                    wire.into_iter().for_each(|m| self.arrives(m.to_vec()));
                }
            }
            Step::Ask(p, first) => {
                let pots = pots_from(first);
                match self.asks(p, pots) {
                    Ok(()) => (0..12).for_each(|k| self.book.edited(pot_field(p, k), Reads::Ten(pots[k]), false)),
                    Err(why) => {
                        self.refused(&why)?;
                        self.did.pop();
                    }
                }
            }
            Step::Load(n) => {
                let sound = self.sounds[n].clone();
                self.e.write(|s| s.load_patch("Load: a sound", sound.clone()));
                fields_of(&sound).into_iter().for_each(|(f, v)| self.book.edited(f, Reads::Cc(v), true));
                self.book.saver_lowers();
                self.book.sound_at = Some(tick);
            }
            Step::Run(sweeps) => {
                self.book.run_ended();
                let ticket = self.e.arm_restore();
                self.book.run = Some(RunBook { ticket, sweeps, starting: false, goes: false, left: HashMap::new(), under: HashMap::new() });
            }
            Step::RunSets(k, v) => {
                let ticket = self.book.run.as_ref().unwrap().ticket;
                let key = NoteEvent { panel: (k % 3) as u8, note: 48 + k as u8, velocity: 100 };
                self.e.write_restorable(ticket, &[(FIELDS[k].0, FIELDS[k].1, v)], &[key]).expect("no stop has come");
                self.book.run_moved(FIELDS[k], v);
                self.book.saver_lowers_under_run();
            }
            Step::Detune(p, first, amid) => self.detune(p, first, amid)?,
            Step::Stop => {
                let ticket = self.book.run.as_ref().unwrap().ticket;
                self.e.finish_restore(ticket).expect("no stop has come");
                self.book.run_ended();
            }
            Step::Panic => self.panic(),
            Step::Trajectory(p, v, ms) => {
                let mut spec = sweep(ms);
                spec.keyframes[0].note_events.clear();
                let mut target = PartialSemanticPatch::default();
                target.panel_mut(p).cutoff = Some(f32::from(v) / 127.0);
                spec.keyframes[0].patch_target = target;
                self.book.run_ended();
                self.book.trajectory_cut();
                self.e.play_trajectory(&spec).expect("the worker runs");
                let resolved = self.e.read(|s| spec.resolve(&s.semantic())).unwrap();
                let f = (CcTarget::Panel(p as u8), panel::DLPF_CUTOFF);
                self.book.want.insert(f, vec![Reads::Cc(v)]);
                self.book.moved(f);
                self.book.trajectory = Some((f, tick + resolved.duration_ms / 10 + 4));
                self.played.push_back(resolved);
            }
            Step::Pull => {
                self.e.try_request_current_dump().expect("the worker runs");
                if self.linked {
                    self.waits.push(Waits::Pull { requests: self.synth.requests, asked: self.clock.now(), at: tick });
                } else {
                    // It goes to no port.
                    self.did.pop();
                }
            }
            Step::Program(n) => {
                self.e.program_change(ProgramSlot::new(0, n as u8)).expect("the worker runs");
                self.book.asked_changes.push_back((self.book.edits.len(), tick));
            }
            Step::Pick(n) => {
                // Replies made already go out ahead of the change.
                while let Some((_, Some(made))) = self.synth.replies.front().cloned() {
                    self.synth.replies.pop_front();
                    self.book.reply_comes();
                    self.arrives(made);
                }
                self.synth.image = self.synth.programs[n].clone();
                let before = self.book.want.clone();
                self.book.program_loaded(&self.synth.image, self.book.edits.len());
                if let Some((went, wants)) = &mut self.out_image {
                    // The program it held as the cable went out, picked again: nothing tells the
                    // connect so where the field reads the same, and a run's stays as set here.
                    wants.push(before);
                    let (now, then) = (self.synth.image.patch(), went.patch());
                    if went.name() == self.synth.image.name() {
                        for (&f, held) in wants.iter().flatten().filter(|(f, _)| then.get(f.0, f.1) == now.get(f.0, f.1)) {
                            self.book.add(f, held);
                        }
                    }
                }
                self.book.crosses_until = tick + 2;
                if self.linked {
                    self.arrives(vec![0xC0, n as u8]);
                }
            }
            Step::WriteSlot(n, ticks) => {
                let lock = self.e.try_lock_slot_write().expect("no other write runs");
                self.slot_write = Some((lock, n, Some(self.e.live_patch()), tick + ticks));
            }
            Step::Unplug => {
                self.linked = false;
                self.book.reply_lost |= changing;
                self.out_since = Some(tick);
                self.out_image = Some((self.synth.image.clone(), Vec::new()));
                self.synth.replies.clear();
                // No reply comes to a PULL now.
                self.waits.retain(|w| !matches!(w, Waits::Pull { .. }));
                self.panics_wait_from_here();
                self.worker().config.fake_synth = None;
            }
            Step::Plug => {
                self.synth.replies.clear();
                self.synth.decoder = WireDecoder::default();
                self.out_image = None;
                self.book.connected(&self.synth.image, self.out_since.take());
                self.linked = true;
                self.panics_wait_from_here();
                let (e, port, now) = (self.e.clone(), self.port.clone(), self.clock.now());
                let w = self.worker();
                w.config.fake_synth = Some(port);
                w.connect_baseline = Some(e.read(Baseline::of));
                w.on_connected(&e, now);
                self.synth_reads();
            }
        }
        Ok(())
    }

    fn check(&self) -> Result<(), Broken> {
        for (f, want) in FIELDS.iter().copied().chain(fields_of(&self.synth.image.patch()).into_iter().map(|f| f.0)).map(|f| (f, &self.book.want[&f])) {
            if !want.iter().any(|r| r.in_image(&self.synth.image, f)) {
                let reads = self.synth.image.ten_bit(f.0, f.1).map_or_else(String::new, |x| format!(" ({x} at 10 bits)"));
                let name = ps3300_core::policy::field_name(f.0, f.1);
                let programs: Vec<u8> = self.synth.programs.iter().map(|p| p.patch().get(f.0, f.1)).collect();
                let cc = self.synth.image.patch().get(f.0, f.1);
                return Err((self.book.blame(f), format!("{name} reads {cc}{reads}, not {want:?}; the programs store {programs:?}")));
            }
        }
        self.agrees()
    }

    /// The synth and the worker's copy hold the live patch.
    fn agrees(&self) -> Result<(), Broken> {
        let live = self.e.live_patch();
        for (f, v) in fields_of(&live) {
            // The worker's copy of the pots ends with the worker.
            let pot = panel::TEMPERAMENT.iter().position(|&cc| is_pot(f) && cc == f.1).filter(|_| self.w.is_some());
            let copy = pot.map(|k| self.e.pots_on_synth(usize::from(f.0.channel())).map(|p| p[k]));
            let synth = self.synth.image.ten_bit(f.0, f.1);
            if !self.synth.image.holds(f.0, f.1, v) || copy.is_some_and(|c| c != synth) {
                let name = ps3300_core::policy::field_name(f.0, f.1);
                return Err((AGREE, format!("{name} live {v}, copy {copy:?}, synth {} ({synth:?} at 10 bits)", self.synth.image.patch().get(f.0, f.1))));
            }
        }
        Ok(())
    }

    /// Let everything end, and check it all.
    fn settle(&mut self, rests: bool) -> Result<(), Broken> {
        if !self.linked {
            self.step(Step::Plug)?;
        }
        if rests && self.book.run.is_some() {
            self.resting = true;
            self.step(Step::Wait(2 * SETTLES + 10))?;
            self.agrees()?;
        }
        self.step(Step::Stop)?;
        self.step(Step::Wait(2 * SETTLES + 10))?;
        if self.slot_write.is_some() || !self.waits.is_empty() {
            return Err((TOLD, format!("{} still wait", self.waits.len())));
        }
        self.check()
    }

    /// Shut down on whatever is still going on, but for the run, which its owner stops first. What
    /// was asked for after the shutdown must not go out, and whoever asked must hear.
    fn shut_down(&mut self) -> Result<(), Broken> {
        self.step(Step::Stop)?;
        let quiet = self.linked && !self.probing() && !self.book.reply_due() && self.book.asked_changes.is_empty() && self.book.trajectory.is_none();
        let quiet = quiet && self.book.crosses_until < self.book.tick && !self.knob_unread(None);
        if let Some((lock, ..)) = self.slot_write.take() {
            // The write ends within the last flush.
            let mut lock = Some(lock);
            let mut passes = 0;
            self.worker().in_flush = Some(Box::new(move |_| {
                passes += 1;
                if passes == 2 {
                    drop(lock.take());
                }
            }));
        }
        self.e.command(Command::Shutdown).unwrap();
        // Each like nothing asked for before it.
        let barred = [sysex::program_dump(0, ProgramSlot::new(15, 15), &self.synth.image), sysex::current_dump_request(5), vec![0xC0, 15]];
        let late = self.e.send_timed(vec![barred[0].clone()]).unwrap();
        self.e.request_current_dump_on(5).unwrap();
        self.e.command(Command::Program(ProgramSlot::new(15, 15))).unwrap();
        self.pass_commands();
        let mut w = self.w.take().unwrap();
        w.wait();
        WorkerExit::run(w, self.life.clone());
        if let Some(m) = self.port.received_since(self.read).iter().find(|m| barred.contains(m)) {
            return Err((SILENT, format!("asked for after it: {:02X?}", &m[..m.len().min(12)])));
        }
        if !matches!(late.try_recv(), Err(mpsc::TryRecvError::Disconnected) | Ok(Err(_))) {
            return Err((TOLD, "a timed send behind the shutdown".into()));
        }
        self.synth_reads();
        // The last flush reads no reply.
        self.waits.retain(|w| !matches!(w, Waits::Pull { .. }));
        self.hear_answers()?;
        if self.linked && !self.synth.sounding.is_empty() {
            return Err((NOTES, format!("(channel, note) {:?} after the shutdown", self.synth.sounding)));
        }
        if !self.waits.is_empty() {
            return Err((TOLD, format!("{} still wait after the shutdown", self.waits.len())));
        }
        if quiet {
            self.check()?;
        }
        if self.asks(0, [500; 12]).is_ok() {
            return Err((TOLD, "pots were taken after the shutdown".into()));
        }
        let sent = self.port.received().len();
        self.e.write(|s| s.set_cc_live(FIELDS[0].0, FIELDS[0].1, 1));
        self.e.stop_and_panic();
        let refused = self.e.program_change(ProgramSlot::new(0, 2)).is_err() && self.e.try_request_current_dump().is_err();
        if !refused || self.port.received().len() != sent {
            return Err((SILENT, format!("refused {refused}, {} messages more", self.port.received().len() - sent)));
        }
        Ok(())
    }
}

/// Drive `case` to its end; the steps that did something, or the invariant it broke and how.
fn drive(case: &Case, laws: &[ps3300_core::pot_law::InUse; 3]) -> Result<Vec<Step>, Broken> {
    let ran = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let mut d = Drive::new(case, laws);
        d.step(Step::Wait(8))?;
        if case.other_mode {
            // The worker takes the synth to be in the other mode until a connect.
            d.step(Step::Plug)?;
            d.step(Step::Wait(SETTLES))?;
        }
        case.steps.iter().try_for_each(|&s| d.step(s))?;
        if case.shutdown { d.shut_down()? } else { d.settle(case.rests)? }
        Ok(std::mem::take(&mut d.did))
    }));
    ran.unwrap_or_else(|p| Err((SOUND, format!("a panic: {}", panic_text(p.as_ref())))))
}

/// The smallest case found from `case` on that breaks the same invariant, and how it does.
fn shrunk(mut case: Case, broken: Broken, laws: &[ps3300_core::pot_law::InUse; 3]) -> (Case, Broken) {
    let mut broken = broken;
    while let Some((c, b)) = case.smaller().into_iter().find_map(|c| drive(&c, laws).err().filter(|b| b.0 == broken.0).map(|b| (c, b))) {
        (case, broken) = (c, b);
    }
    (case, broken)
}

fn from_env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

#[test]
fn the_synth_ends_where_the_steps_say() {
    let laws = [ps3300_core::pot_law::InUse::CURVE, synthetic_table(), shipped_table()];
    let (first, seeds) = (from_env("PS3300_DRIVE_SEED", 1), from_env("PS3300_DRIVE_SEEDS", SEEDS));
    const LANES: u64 = 4;
    let run = |lane: u64| (first + lane..first + seeds).step_by(LANES as usize).map(|seed| (seed, drive(&Case::drawn(seed), &laws))).collect::<Vec<_>>();
    let mut ran = std::thread::scope(|s| {
        let lanes: Vec<_> = (0..LANES).map(|lane| s.spawn(move || run(lane))).collect();
        lanes.into_iter().flat_map(|l| l.join().unwrap()).collect::<Vec<_>>()
    });
    ran.sort_by_key(|r| r.0);
    let mut kinds: HashMap<std::mem::Discriminant<Step>, usize> = HashMap::new();
    ran.iter().filter_map(|r| r.1.as_ref().ok()).flatten().for_each(|s| *kinds.entry(std::mem::discriminant(s)).or_default() += 1);
    // The first few seeds of each invariant that broke, cut down.
    let mut found: Vec<(&'static str, usize, String)> = Vec::new();
    for (seed, broken) in ran.into_iter().filter_map(|(seed, r)| r.err().map(|b| (seed, b))) {
        let k = found.iter().position(|f| f.0 == broken.0).unwrap_or_else(|| {
            found.push((broken.0, 0, String::new()));
            found.len() - 1
        });
        found[k].1 += 1;
        if found[k].1 <= from_env("PS3300_DRIVE_CASES", 1) as usize {
            let (case, (_, how)) = shrunk(Case::drawn(seed), broken, &laws);
            found[k].2 += &format!("  seed {seed}: {how}\n    {case:?}\n");
        }
    }
    let said: String = found.iter().map(|(what, n, cases)| format!("\"{what}\" broke in {n} of {seeds} seeds:\n{cases}")).collect();
    assert!(found.is_empty(), "{said}Run one again with PS3300_DRIVE_SEEDS=1 PS3300_DRIVE_SEED=<its seed>.");
    // Every kind of step did something, and none by luck.
    let all_applied = kinds.len() == 18 && kinds.values().all(|&n| n >= 20);
    assert!(seeds < SEEDS || all_applied, "a kind of step hardly ever applied: {:?}", kinds.values());
}
