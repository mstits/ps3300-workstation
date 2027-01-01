//! How late a saved sentence was, counted for each saying by itself: the MIDI worker's late wakes, how
//! far the changes left behind the times the plan gave them, and the frames the run's own thread came
//! too late for.
//!
//! [`Watch`] lives on the run's thread, inside `run_blocking`, and makes no thread and no timer. A
//! saying is open from its first step until it plays no more, its three volumes have been seen to
//! shut, and the worker has begun one wake after that: a step that runs long sends at its own end, and
//! only the wake after it counts as late. What closes one sooner:
//! - it starts over while it plays, or another sentence takes its place.
//! - its volumes are not seen to shut within [`SHUT_LIMIT`].
//! - the loop ends, for whatever reason ([`Watch::finish`]): the run's length, a Stop, a second Stop,
//!   cancel_job, PANIC, the window taking control, a playback, another sound, the speaker saver turned
//!   off, a lost synth, Call opened.
//!
//! A panic on the run's thread and the app going away give no report, and so no figures.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use ps3300_core::cc::mixer;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::phrase::{LivePhrase, SayTiming};
use ps3300_midi::Engine;
use ps3300_midi::engine::TickLateness;
use serde_json::{Value, json};

/// A wake of the worker counts as late from here on: a whole tick, so that it passed over one.
const LATE_WAKE_MS: u64 = 10;
/// A change counts as late once it leaves this long after its time. With no late wake one can leave 25 ms
/// after it: it takes the nearest place, up to 5 ms before its step begins, just misses a wake, and the
/// next comes a little under 10 ms late. What the step takes to its write and the worker to its send comes
/// on top. In 248 sayings of the app's own sentences on the software synth with no late wake and no frame
/// passed over, none went over 22 ms.
const LATE_CHANGE: Duration = Duration::from_millis(30);
/// A change not seen to leave in this long is no longer waited for.
const GIVE_UP: Duration = Duration::from_secs(1);
/// How long shut volumes may take to reach the synth before nobody waits for them any more. Under the
/// second that cancel_job waits for a run to end.
pub(super) const SHUT_LIMIT: Duration = Duration::from_millis(500);
/// The worker's record holds its last eight late wakes, and three fit into this many ticks.
const LOOK_EVERY: u64 = 5;

/// The worker's wakes since it started.
#[derive(Debug, Clone, Default)]
pub(super) struct Wakes {
    begun: u64,
    /// Those that were late, by how late at the least, ms.
    late: Vec<(u64, u64)>,
    /// Places on its grid that it passed over.
    passed: u64,
}

impl Wakes {
    fn of(t: &TickLateness) -> Self {
        let from = std::iter::once(0).chain(t.bucket_edges_ms.iter().copied());
        let late = from.zip(t.ticks.iter().copied()).filter(|b| b.0 >= LATE_WAKE_MS).collect();
        Self { begun: t.ticks.iter().sum(), late, passed: t.ticks_skipped }
    }

    fn late(&self) -> u64 {
        self.late.iter().map(|b| b.1).sum()
    }

    /// The least that the worst wake since `before` was late.
    fn worst_at_least(&self, before: &Self) -> u64 {
        let was = |ms: u64| before.late.iter().find(|b| b.0 == ms).map_or(0, |b| b.1);
        self.late.iter().filter(|b| b.1 > was(b.0)).map(|b| b.0).max().unwrap_or(0)
    }
}

/// What a watch reads of the MIDI worker.
pub(super) trait Worker {
    fn wakes(&self) -> Wakes;
    /// The last late wakes: the places passed over up to each, and how late it was, ms.
    fn recent(&self, through: u64) -> Vec<(u64, f64)>;
    fn last_sent(&self, target: CcTarget, cc: u8) -> Option<(u8, Instant)>;
    /// The patch as it is asked of the synth.
    fn asked(&self) -> HardwarePatch;
    /// The value the synth holds, as far as the app knows.
    fn holds(&self, target: CcTarget, cc: u8) -> Option<u8>;
}

impl Worker for Engine {
    fn wakes(&self) -> Wakes {
        Wakes::of(&self.tick_lateness())
    }

    fn recent(&self, through: u64) -> Vec<(u64, f64)> {
        self.recent_tick_skips(through).iter().map(|s| (s.through, s.event.late_ms)).collect()
    }

    fn last_sent(&self, target: CcTarget, cc: u8) -> Option<(u8, Instant)> {
        self.cc_last_sent(target, cc)
    }

    fn asked(&self) -> HardwarePatch {
        self.live_patch()
    }

    fn holds(&self, target: CcTarget, cc: u8) -> Option<u8> {
        self.image_on_synth().and_then(|image| image.cc(target, cc))
    }
}

/// When the three volumes had all left as they are asked for now, `since` at the earliest. None while one
/// is still on its way. A volume the person keeps stands where they have it, and that is what is asked.
pub(super) fn volumes_left(worker: &impl Worker, since: Instant) -> Option<Instant> {
    let asked = worker.asked();
    mixer::CH_VOLUME.into_iter().try_fold(since, |last, cc| {
        let value = asked.get(CcTarget::Mixer, cc);
        match worker.last_sent(CcTarget::Mixer, cc) {
            Some((sent, left)) if sent == value => Some(last.max(left)),
            // No message of its own brought it there: a dump did, or it stood there all along.
            _ => (worker.holds(CcTarget::Mixer, cc) == Some(value)).then_some(last),
        }
    })
}

/// Whether the synth has what is asked of a control, so that nothing waits to leave: a change came back
/// before it left, or the person holds the control. `sent` is its last message. With none, a dump brought
/// the control to where it stands.
fn stands_as_asked(worker: &impl Worker, asked: &HardwarePatch, sent: Option<(u8, Instant)>, target: CcTarget, cc: u8) -> bool {
    sent.map(|s| s.0).or_else(|| worker.holds(target, cc)) == Some(asked.get(target, cc))
}

/// One tick of the run, after its write.
pub(super) struct Step<'a> {
    pub now: Instant,
    /// When the plan had it.
    pub due: Instant,
    /// Just before the write.
    pub wrote: Instant,
    pub phrase: &'a LivePhrase,
    pub writes: &'a [(CcTarget, u8)],
}

/// A change that has not been seen to leave: the oldest time it was due, and when that was written.
#[derive(Debug, Clone, Copy)]
struct Waits {
    due: Instant,
    wrote: Instant,
}

/// The saying that goes on.
struct Open {
    first: Instant,
    before: Wakes,
    frames_before: u64,
    timing: SayTiming,
    /// When it played no more.
    stopped: Option<Instant>,
    /// The wakes begun as its volumes were seen shut.
    shut: Option<u64>,
}

pub(super) struct Watch {
    run_before: Wakes,
    name: Option<String>,
    phrases: u64,
    ticks: u64,
    open: Option<Open>,
    waits: BTreeMap<(u8, u8), (CcTarget, Waits)>,
    last: SayTiming,
    all: SayTiming,
    sayings: u64,
}

impl Watch {
    pub(super) fn new(worker: &impl Worker) -> Self {
        Self {
            run_before: worker.wakes(),
            name: None,
            phrases: 0,
            ticks: 0,
            open: None,
            waits: BTreeMap::new(),
            last: SayTiming::default(),
            all: SayTiming::default(),
            sayings: 0,
        }
    }

    /// The saying that sounds, or the one that sounded last.
    pub(super) fn timing(&self) -> SayTiming {
        self.open.as_ref().map_or(self.last, |o| o.timing)
    }

    pub(super) fn step(&mut self, worker: &impl Worker, step: &Step) {
        // First, so that a change which left since the last tick is not taken for this one's.
        self.settle(worker, step.now);
        let p = step.phrase;
        self.ticks += 1;
        if self.name.as_ref() != Some(&p.name) {
            self.close(worker, step.now);
            self.last = SayTiming::default();
            self.name = Some(p.name.clone());
        }
        if let Some(open) = &mut self.open {
            open.timing.frames_passed_over = p.frames_passed_over - open.frames_before;
        }
        if p.phrases > self.phrases || (p.playing && self.open.is_none()) {
            self.close(worker, step.now);
            self.phrases = p.phrases;
            self.open = Some(Open {
                first: step.due,
                before: worker.wakes(),
                frames_before: p.frames_passed_over,
                timing: SayTiming::default(),
                stopped: None,
                shut: None,
            });
        }
        let Some(open) = &mut self.open else { return };
        if open.shut.is_none() {
            for &(target, cc) in step.writes {
                let waits = Waits { due: step.due, wrote: step.wrote };
                self.waits.entry((target.channel(), cc)).or_insert((target, waits));
            }
            // Before the next step's writes: with those asked for, one that came back can no longer be told
            // from one that waits, and the next change of its control would be counted from its time.
            let asked = worker.asked();
            self.waits.retain(|&(_, cc), &mut (target, w)| {
                let sent = worker.last_sent(target, cc);
                sent.is_some_and(|s| s.1 >= w.wrote) || !stands_as_asked(worker, &asked, sent, target, cc)
            });
        }
        if p.playing {
            (open.stopped, open.shut) = (None, None);
        } else {
            open.stopped.get_or_insert(step.now);
        }
        let Some(stopped) = open.stopped else {
            if self.ticks.is_multiple_of(LOOK_EVERY) {
                open.look(worker);
            }
            return;
        };
        let begun = open.look(worker);
        let over = match open.shut {
            Some(at) => begun > at,
            None => {
                if let Some(left) = volumes_left(worker, open.first) {
                    open.timing.said_s = (left - open.first).as_secs_f64();
                    // Read again: a wake can have begun since the look above.
                    open.shut = Some(worker.wakes().begun);
                }
                false
            }
        };
        if over || step.now.saturating_duration_since(stopped) >= SHUT_LIMIT {
            self.close(worker, step.now);
        }
    }

    /// Take off the list what has left, and count what left late.
    fn settle(&mut self, worker: &impl Worker, now: Instant) {
        let Some(open) = self.open.as_mut().filter(|_| !self.waits.is_empty()) else { return };
        let asked = worker.asked();
        self.waits.retain(|&(_, cc), &mut (target, w)| {
            let sent = worker.last_sent(target, cc);
            if let Some((_, left)) = sent.filter(|s| s.1 >= w.wrote) {
                let late = left.saturating_duration_since(w.due);
                if late > LATE_CHANGE {
                    open.timing.changes_late += 1;
                    open.timing.worst_change_ms = open.timing.worst_change_ms.max(tenth(late));
                }
                return false;
            }
            !stands_as_asked(worker, &asked, sent, target, cc) && now.saturating_duration_since(w.wrote) < GIVE_UP
        });
    }

    fn close(&mut self, worker: &impl Worker, now: Instant) {
        self.settle(worker, now);
        self.waits.clear();
        let Some(mut open) = self.open.take() else { return };
        open.look(worker);
        if open.shut.is_none() {
            open.timing.said_s = now.saturating_duration_since(open.first).as_secs_f64();
        }
        let (t, all) = (open.timing, &mut self.all);
        all.late_wakes += t.late_wakes;
        all.worst_wake_ms = all.worst_wake_ms.max(t.worst_wake_ms);
        all.changes_late += t.changes_late;
        all.worst_change_ms = all.worst_change_ms.max(t.worst_change_ms);
        all.frames_passed_over += t.frames_passed_over;
        all.said_s += t.said_s;
        self.sayings += 1;
        self.last = t;
        if t.was_late() {
            tracing::warn!(
                "the sentence was late: {} late wakes, the worst {} ms; {} changes late, the worst {} ms; {} frames passed over",
                t.late_wakes, t.worst_wake_ms, t.changes_late, t.worst_change_ms, t.frames_passed_over
            );
        }
    }

    /// The loop is over, whatever ended it.
    pub(super) fn finish(&mut self, worker: &impl Worker, now: Instant) {
        self.close(worker, now);
    }

    /// The report's `timing`, once finished. None for a run that had no sentence.
    pub(super) fn report(&self, worker: &impl Worker) -> Option<Value> {
        self.name.as_ref()?;
        let mut report = json!(self.all);
        report["sayings"] = json!(self.sayings);
        report["run_late_wakes"] = json!(worker.wakes().late() - self.run_before.late());
        report["last"] = json!(self.last);
        Some(report)
    }
}

impl Open {
    /// Read the worker's wakes since the saying began. Gives how many it has begun in all.
    fn look(&mut self, worker: &impl Worker) -> u64 {
        let wakes = worker.wakes();
        let late = wakes.late() - self.before.late();
        if late > self.timing.late_wakes {
            let worst = worker.recent(wakes.passed).into_iter().filter(|s| s.0 > self.before.passed).map(|s| s.1).fold(0.0, f64::max);
            // The record can miss one. The count by size does not.
            let worst = worst.max(wakes.worst_at_least(&self.before) as f64);
            self.timing.worst_wake_ms = self.timing.worst_wake_ms.max((worst * 10.0).round() / 10.0);
            self.timing.late_wakes = late;
        }
        wakes.begun
    }
}

fn tenth(d: Duration) -> f64 {
    (d.as_secs_f64() * 10_000.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use ps3300_core::cc::panel;
    use ps3300_core::policy::{Policy, Runner};

    const CUTOFF: (CcTarget, u8) = (CcTarget::Panel(0), panel::DLPF_CUTOFF);

    /// A worker that did what the test says.
    #[derive(Default)]
    struct ByHand {
        begun: u64,
        late_ms: Vec<f64>,
        sent: BTreeMap<(u8, u8), (u8, Instant)>,
        asked: HardwarePatch,
        /// What the synth has on every control by a dump.
        dumped: Option<u8>,
    }

    impl Worker for RefCell<ByHand> {
        fn wakes(&self) -> Wakes {
            let w = self.borrow();
            let in_bucket = |from: f64, to: f64| w.late_ms.iter().filter(|&&ms| ms >= from && ms < to).count() as u64;
            let late = vec![(10, in_bucket(10.0, 20.0)), (20, in_bucket(20.0, 50.0)), (50, in_bucket(50.0, 1e9))];
            Wakes { begun: w.begun, late, passed: w.late_ms.len() as u64 }
        }

        fn recent(&self, _: u64) -> Vec<(u64, f64)> {
            self.borrow().late_ms.iter().enumerate().map(|(i, &ms)| (i as u64 + 1, ms)).collect()
        }

        fn last_sent(&self, target: CcTarget, cc: u8) -> Option<(u8, Instant)> {
            self.borrow().sent.get(&(target.channel(), cc)).copied()
        }

        fn asked(&self) -> HardwarePatch {
            self.borrow().asked.clone()
        }

        fn holds(&self, _: CcTarget, _: u8) -> Option<u8> {
            self.borrow().dumped
        }
    }

    struct Hand {
        worker: RefCell<ByHand>,
        watch: Watch,
        live: LivePhrase,
        t0: Instant,
    }

    impl Hand {
        fn new() -> Self {
            let policy = Policy::from_json(&json!({ "name": "said", "phrase": { "name": "Black cat" } })).unwrap();
            let t0 = Instant::now();
            let worker = RefCell::new(ByHand::default());
            let hand = Self { watch: Watch::new(&worker), worker, live: Runner::new(policy).live_phrase().unwrap(), t0 };
            for cc in mixer::CH_VOLUME {
                hand.asks((CcTarget::Mixer, cc), 90);
                hand.sends((CcTarget::Mixer, cc), 90, 0);
            }
            hand
        }

        fn ms(&self, ms: u64) -> Instant {
            self.t0 + Duration::from_millis(ms)
        }

        fn asks(&self, (target, cc): (CcTarget, u8), value: u8) {
            self.worker.borrow_mut().asked.set(target, cc, value);
        }

        /// `value` leaves at `ms`.
        fn sends(&self, (target, cc): (CcTarget, u8), value: u8, ms: u64) {
            let at = self.ms(ms);
            self.worker.borrow_mut().sent.insert((target.channel(), cc), (value, at));
        }

        /// The worker begins a wake, `ms` late.
        fn wakes(&self, ms: f64) {
            let mut w = self.worker.borrow_mut();
            w.begun += 1;
            if ms >= 10.0 {
                w.late_ms.push(ms);
            }
        }

        fn volumes(&self, value: u8) {
            mixer::CH_VOLUME.into_iter().for_each(|cc| self.asks((CcTarget::Mixer, cc), value));
        }

        fn volumes_leave(&self, value: u8, ms: u64) {
            mixer::CH_VOLUME.into_iter().for_each(|cc| self.sends((CcTarget::Mixer, cc), value, ms));
        }

        /// A tick of the run at `ms`, on its time.
        fn tick(&mut self, ms: u64, writes: &[(CcTarget, u8)]) {
            let now = self.ms(ms);
            self.watch.step(&self.worker, &Step { now, due: now, wrote: now, phrase: &self.live, writes });
        }

        fn starts(&mut self, ms: u64) {
            (self.live.phrases, self.live.playing) = (self.live.phrases + 1, true);
            self.tick(ms, &[]);
        }

        fn closes(&mut self, ms: u64) {
            self.live.playing = false;
            self.volumes(0);
            self.tick(ms, &[]);
        }
    }

    #[test]
    fn a_saying_counts_its_own_span_only() {
        let mut h = Hand::new();
        h.wakes(90.0);
        h.starts(0);
        h.wakes(12.0);
        h.wakes(34.0);
        h.closes(10);
        h.volumes_leave(0, 12);
        h.tick(20, &[]);
        h.wakes(0.0);
        h.tick(30, &[]);
        h.wakes(70.0);
        h.tick(40, &[]);
        h.watch.finish(&h.worker, h.ms(50));
        let report = h.watch.report(&h.worker).unwrap();
        assert_eq!((h.watch.timing().late_wakes, h.watch.timing().worst_wake_ms), (2, 34.0));
        assert_eq!((&report["sayings"], &report["late_wakes"], &report["run_late_wakes"]), (&json!(1), &json!(2), &json!(4)), "{report:#}");
    }

    #[test]
    fn a_saying_stays_open_until_its_shut_has_left() {
        let mut h = Hand::new();
        h.starts(0);
        h.closes(10);
        h.tick(20, &[]);
        // The step that ran long sends at its end, and the wake after it is the late one.
        h.volumes_leave(0, 80);
        h.tick(80, &[]);
        h.wakes(60.0);
        h.tick(90, &[]);
        let t = h.watch.timing();
        assert_eq!((t.late_wakes, t.worst_wake_ms, t.said_s), (1, 60.0, 0.08));
        assert!(h.watch.open.is_none());
        // Started over while it plays, the one before is closed there.
        h.volumes(90);
        h.starts(100);
        h.wakes(20.0);
        h.starts(110);
        assert_eq!((h.watch.last.late_wakes, h.watch.timing().late_wakes, h.watch.sayings), (1, 0, 2));
        // One whose shut never leaves is closed all the same.
        h.volumes_leave(90, 110);
        h.closes(120);
        h.tick(610, &[]);
        assert!(h.watch.open.is_some());
        h.tick(620, &[]);
        assert!(h.watch.open.is_none() && h.watch.sayings == 3);
    }

    #[test]
    fn a_change_is_late_from_when_it_was_due() {
        let mut h = Hand::new();
        h.starts(0);
        for (ms, value) in [(0, 40), (10, 41), (20, 42)] {
            h.asks(CUTOFF, value);
            h.tick(ms, &[CUTOFF]);
        }
        h.sends(CUTOFF, 42, 45);
        h.tick(50, &[]);
        let t = h.watch.timing();
        assert_eq!((t.changes_late, t.worst_change_ms), (1, 45.0));
        h.asks(CUTOFF, 50);
        h.tick(60, &[CUTOFF]);
        h.sends(CUTOFF, 50, 85);
        h.tick(90, &[]);
        assert_eq!(h.watch.timing().changes_late, 1, "25 ms is on time");
        // The run itself came late with this one, and the worker sent it at once.
        h.asks(CUTOFF, 60);
        let (due, now) = (h.ms(100), h.ms(131));
        h.watch.step(&h.worker, &Step { now, due, wrote: now, phrase: &h.live, writes: &[CUTOFF] });
        h.sends(CUTOFF, 60, 132);
        h.tick(140, &[]);
        assert_eq!(h.watch.timing().changes_late, 2);
    }

    #[test]
    fn a_change_that_was_cancelled_makes_no_later_one_late() {
        let mut h = Hand::new();
        h.asks(CUTOFF, 40);
        h.sends(CUTOFF, 40, 0);
        h.starts(10);
        // It goes and comes back before it left. For a control the person keeps, what is asked never moves.
        for value in [41, 40] {
            h.asks(CUTOFF, value);
            h.tick(20, &[CUTOFF]);
        }
        h.tick(30, &[]);
        h.asks(CUTOFF, 60);
        h.tick(320, &[CUTOFF]);
        h.sends(CUTOFF, 60, 325);
        h.tick(330, &[]);
        let t = h.watch.timing();
        assert_eq!((t.changes_late, t.worst_change_ms), (0, 0.0));
    }

    /// The change at 20 ms goes back at 30, before any of it left, and the control moves again at 40. That
    /// one leaves 24 ms after its time. Seen failing with the one that went back left on the list: 34 ms.
    #[test]
    fn a_change_on_the_step_after_a_cancelled_one_is_counted_from_its_own_time() {
        for by_a_dump in [false, true] {
            let mut h = Hand::new();
            h.asks(CUTOFF, 40);
            if by_a_dump {
                h.worker.borrow_mut().dumped = Some(40);
            } else {
                h.sends(CUTOFF, 40, 0);
            }
            h.starts(10);
            for (ms, value) in [(20, 41), (30, 40), (40, 42)] {
                h.asks(CUTOFF, value);
                h.tick(ms, &[CUTOFF]);
            }
            h.sends(CUTOFF, 42, 64);
            h.tick(70, &[]);
            let t = h.watch.timing();
            assert_eq!((t.changes_late, t.worst_change_ms), (0, 0.0), "by a dump: {by_a_dump}");
            // One that waits over the same steps and does not go back is late from its own time.
            for (ms, value) in [(80, 43), (90, 44), (100, 45)] {
                h.asks(CUTOFF, value);
                h.tick(ms, &[CUTOFF]);
            }
            h.sends(CUTOFF, 45, 114);
            h.tick(120, &[]);
            let t = h.watch.timing();
            assert_eq!((t.changes_late, t.worst_change_ms), (1, 34.0), "by a dump: {by_a_dump}");
        }
    }

    /// The worker can send a change before the step that wrote it is looked at. It left, and did not come
    /// back. Seen failing with every control taken off the list that stands as asked.
    #[test]
    fn a_late_change_that_left_at_once_is_counted() {
        let mut h = Hand::new();
        h.starts(0);
        h.asks(CUTOFF, 41);
        h.sends(CUTOFF, 41, 42);
        let (due, now, wrote) = (h.ms(10), h.ms(13), h.ms(41));
        h.watch.step(&h.worker, &Step { now, due, wrote, phrase: &h.live, writes: &[CUTOFF] });
        h.tick(50, &[]);
        assert_eq!((h.watch.timing().changes_late, h.watch.timing().worst_change_ms), (1, 32.0));
    }
}
