//! The measured level guard.
//!
//! The speaker saver in `ps3300-core` judges a patch by its knobs, so it
//! cannot see a patch cord or audio-rate modulation. The guard judges what
//! the hub's input actually hears, and it fails safe: it calls the stop it
//! was given (the engine's panic) once, and reports why, when
//! - the peak level is over the ceiling for the hold (a trip), or
//! - the input is blind: non-finite samples, closed, unplugged or stalled past `STALL_AFTER`,
//!   when it is armed or at any time after, so nothing hears the synth, or
//! - the watch itself fails, so nothing would go on watching.
//!
//! There is no off switch: a policy is a ceiling and a hold. Play and
//! exploration paths run under `EXPLORATION`; measurement takes run under
//! `MEASUREMENT`, whose ceiling is the clip level, so a loud note that is
//! still a valid measurement is measured rather than cut. Nor can a policy
//! turn the guard off by its numbers: a guard runs under
//! `GuardPolicy::bounded`, whose ceiling is `MIN_CEILING_DBFS` to
//! `MAX_CEILING_DBFS` and whose hold is at most `MAX_HOLD_MS`. A full-scale input reads 0 dBFS
//! (`hub::peak_dbfs`), so a ceiling of 0 could never be crossed.
//!
//! The hold cannot be put off for ever. It counts the time the level is over
//! the ceiling; time at or under it counts back down at `DRAIN` (half speed),
//! and a buffer later than `FRESH`, or a window the ring wrote over while it
//! was read (`HubInput::level_reading`), gives no reading, so that time counts
//! neither way and the hold keeps what it has. A level over the ceiling a
//! share p of the time adds p and takes back (1 - p) / 2 for each unit of
//! time, so the count grows at (3p - 1) / 2: over a third of the time it trips
//! after hold / ((3p - 1) / 2), four holds at p = 1/2 (1200 ms for a 300 ms
//! hold); a third of the time or less never trips, however its dips fall.
//!
//! `DRAIN` stays at 1/2, decided 2026-12-13 (`drain_decision_arithmetic`
//! computes every figure here). A level at the ceiling may be held for ever,
//! so what a level that never trips can add is its excess over the ceiling c:
//! at worst full scale a third of the time and c the rest, a mean power of
//! 1/3 + 2/3 x 10^(c/10). That is 1.24 dB over a steady level at the -3 dBFS
//! play ceiling, and 0.17 dB over the -0.5 dBFS clip line. A slower drain lets
//! less through (1/4: a fifth of the time, 0.79 dB) but trips on sparse
//! transients a peak ceiling should pass (0: any share trips, a 1% share after
//! 100 holds); a faster one lets more through (1: half the time, 1.75 dB).
//!
//! The hold belongs to the input, not to a watch: every watch on one input
//! counts into one hold (`hold_for`), so a new call cannot start the count
//! again from zero by arming a new watch while its sound plays on. Time while
//! no watch is armed on the input counts as under the ceiling, since nothing
//! guarded plays then. A stop (a trip, or a blind input) spends the hold: its
//! PANIC ended the sound the hold had counted.
//!
//! A watch thread ends on each of these, once:
//! - a trip, or a blind input: after its stop, whose outcome the trip carries
//!   (`Trip::panic`), so its message says PANIC sent only once it was;
//! - a panic in the watch or in `keep_going`: after its stop, as for a blind input, with what
//!   the panic said;
//! - `keep_going` returning false: the caller's sound is over (its own end, a
//!   panic, another playback);
//! - `GuardWatch::disarm`.
//!
//! The hold outlives each watch and ends with its input: the registry keeps
//! it while the input lives, and drops it at the next arm after.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::hub::{FLOOR_DBFS, HubInput};

/// Ceiling a play or exploration path runs under unless told otherwise, dBFS peak.
pub const DEFAULT_CEILING_DBFS: f32 = -3.0;
/// How long the hold counts over the ceiling before the guard trips.
pub const DEFAULT_HOLD_MS: u64 = 300;
/// Ceiling for measurement takes, dBFS peak: the clip level, where a take stops being a
/// measurement. It is the line a take is refused at as clipped (`analysis::CLIP_DBFS`), read from
/// there so the guard and the refusal cannot drift apart.
pub const MEASUREMENT_CEILING_DBFS: f32 = crate::analysis::CLIP_DBFS;
/// The highest ceiling a guard runs under, dBFS peak: the clip level. Over it the input is
/// clipping, and a ceiling at full scale (0 dBFS, where a full-scale input reads) is never crossed.
pub const MAX_CEILING_DBFS: f32 = MEASUREMENT_CEILING_DBFS;
/// The lowest ceiling a call may ask for, dBFS peak.
pub const MIN_CEILING_DBFS: f32 = -60.0;
/// The longest hold a guard counts before it trips, ms.
pub const MAX_HOLD_MS: u64 = 5000;
/// The shortest hold a call may ask for, ms.
pub const MIN_HOLD_MS: u64 = 20;
/// Time under the ceiling counts back down at this share of its length (the module doc says why
/// it is a half).
const DRAIN: f64 = 0.5;
/// How often the watch reads the level, and the window it reads.
const TICK: Duration = Duration::from_millis(20);
const WINDOW_S: f32 = 0.05;
/// A level is read only while the input's newest buffer is younger than this; older, the window
/// is the past, and the hold neither counts nor lets go.
const FRESH: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GuardPolicy {
    /// Peak level, dBFS at the input, that must not be held.
    pub ceiling_dbfs: f32,
    /// How long the hold counts over the ceiling before the guard trips, ms.
    pub hold_ms: u64,
}

impl GuardPolicy {
    /// Measurement takes: the clip level, so only a take that is no measurement is cut.
    pub const MEASUREMENT: GuardPolicy = GuardPolicy { ceiling_dbfs: MEASUREMENT_CEILING_DBFS, hold_ms: DEFAULT_HOLD_MS };
    /// Play and exploration paths.
    pub const EXPLORATION: GuardPolicy = GuardPolicy { ceiling_dbfs: DEFAULT_CEILING_DBFS, hold_ms: DEFAULT_HOLD_MS };

    /// The policy a guard runs under: the ceiling no higher than `MAX_CEILING_DBFS` (a ceiling
    /// that is not a number reads as that) and the hold no longer than `MAX_HOLD_MS`, so however
    /// a policy was built, a held full-scale input trips it. The ceiling is no lower than
    /// `MIN_CEILING_DBFS` either: under it an input's own noise would stop every sound. The hold
    /// has no lower bound here, since a short one only stops sooner.
    pub fn bounded(self) -> GuardPolicy {
        // clamp would hand back a ceiling that is not a number as it came.
        let ceiling = if self.ceiling_dbfs.is_nan() { MAX_CEILING_DBFS } else { self.ceiling_dbfs };
        GuardPolicy { ceiling_dbfs: ceiling.clamp(MIN_CEILING_DBFS, MAX_CEILING_DBFS), hold_ms: self.hold_ms.min(MAX_HOLD_MS) }
    }
}

/// A stop: what the guard heard, or that it could hear nothing, and what it stopped.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trip {
    /// The job it stopped.
    pub job: String,
    pub device: String,
    /// 1-based.
    pub input_channel: u16,
    /// Peak level when it tripped, dBFS. For a blind stop, the peak of the newest audio the
    /// input delivered before it went blind.
    pub level_dbfs: f32,
    pub ceiling_dbfs: f32,
    /// Time over the ceiling the hold had counted, ms.
    pub over_ms: u64,
    pub at_unix_ms: u64,
    /// Set for a stop because nothing was hearing the synth any more: why the input went blind,
    /// or that the watch itself failed. `None` for a level trip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blind: Option<String>,
    /// What became of the PANIC the stop sent: pending until its answer comes, then sent or not
    /// confirmed, with why.
    pub panic: StopOutcome,
}

/// What became of a guard's stop, as its `on_stop` says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopOutcome {
    /// Asked for; its answer has not come yet.
    Pending,
    /// The worker released everything and sent All Notes Off to the port.
    Sent,
    /// The worker cleared its notes with no synth port open.
    NoSynth,
    /// Not confirmed, with why: the synth may still sound.
    NotConfirmed(String),
}

impl StopOutcome {
    /// One sentence on the PANIC, for a message that reports the stop.
    pub fn said(&self) -> String {
        match self {
            StopOutcome::Sent => "PANIC sent.".into(),
            StopOutcome::NoSynth => "No synth connected. All Notes Off was not sent.".into(),
            StopOutcome::Pending => "PANIC asked for; its delivery is not confirmed yet.".into(),
            StopOutcome::NotConfirmed(why) => format!("PANIC not confirmed: {why}. If the synth still sounds, turn its volume down."),
        }
    }
}

/// How `Trip::blind` begins when it was the watch that failed, not the input.
const WATCH_FAILED: &str = "its watch failed";

/// How to hear the synth again after a blind stop.
pub const BLIND_RECOVERY: &str = "Check the audio interface is plugged in, then play again: the next play opens the synth \
     input again, and a measurement take on the microAUDIO opens it again too. If the interface is gone, the sound stays stopped.";

impl Trip {
    /// One line for the GUI banner and the log. It says PANIC sent only when the stop's PANIC was
    /// confirmed (`Trip::panic`).
    pub fn message(&self) -> String {
        let panic = self.panic.said();
        match &self.blind {
            None => format!(
                "Level guard stopped {}: {} input {} reached {:.1} dBFS. Accumulated {} ms above the {:.1} dBFS ceiling. {panic}",
                self.job, self.device, self.input_channel, self.level_dbfs, self.over_ms, self.ceiling_dbfs
            ),
            Some(why) if why.starts_with(WATCH_FAILED) => format!(
                "Level guard stopped {}: {why}, so nothing watched the level on {} input {}. {panic} The next play starts a new watch.",
                self.job, self.device, self.input_channel
            ),
            Some(why) => format!(
                "Level guard stopped {}: {why}, so nothing hears the synth on {} input {}. {panic} {BLIND_RECOVERY}",
                self.job, self.device, self.input_channel
            ),
        }
    }
}

/// Time over the ceiling counted for one input, by every guard on it.
#[derive(Debug, Default)]
struct Hold {
    /// Time over the ceiling counted, ms.
    over_ms: f64,
    /// When the reading before was taken; `None` at the start, after a pause and after a stop.
    last: Option<Instant>,
    /// Guards counting into it now.
    guards: usize,
    /// When the last guard on it ended; the time since, with no guard armed, counts as under.
    idle_since: Option<Instant>,
}

type SharedHold = Arc<Mutex<Hold>>;

fn lock(hold: &SharedHold) -> MutexGuard<'_, Hold> {
    hold.lock().unwrap_or_else(|e| e.into_inner())
}

/// One hold per input for as long as the input lives, found by the input's identity: an input
/// opened again after an unplug is a new input with a new hold. A test's own synthetic input is
/// its own, so parallel tests never share a hold.
fn hold_for(input: &Arc<HubInput>) -> SharedHold {
    static HOLDS: Mutex<Vec<(Weak<HubInput>, SharedHold)>> = Mutex::new(Vec::new());
    let mut holds = HOLDS.lock().unwrap_or_else(|e| e.into_inner());
    holds.retain(|(i, _)| i.strong_count() > 0);
    // A live Weak points at a live input, so its address is this input's only while it lives.
    if let Some((_, h)) = holds.iter().find(|(i, _)| std::ptr::eq(i.as_ptr(), Arc::as_ptr(input))) {
        return h.clone();
    }
    let h = SharedHold::default();
    holds.push((Arc::downgrade(input), h.clone()));
    h
}

/// The guard's decision, fed one level reading at a time.
#[derive(Debug)]
pub struct LevelGuard {
    policy: GuardPolicy,
    hold: SharedHold,
    tripped: bool,
}

impl LevelGuard {
    /// A guard under `policy`, bounded (`GuardPolicy::bounded`), with a hold of its own.
    pub fn new(policy: GuardPolicy) -> Self {
        Self::counting_into(policy, SharedHold::default(), Instant::now())
    }

    /// A guard under `policy` that counts into `input`'s hold, shared with every other guard on
    /// that input (`hold_for`), so the count goes on where the guard before left it.
    pub fn on_input(policy: GuardPolicy, input: &Arc<HubInput>) -> Self {
        Self::counting_into(policy, hold_for(input), Instant::now())
    }

    fn counting_into(policy: GuardPolicy, hold: SharedHold, now: Instant) -> Self {
        {
            let mut h = lock(&hold);
            if h.guards == 0 {
                // Nothing guarded played while no guard was armed: that time counts as under.
                if let Some(idle) = h.idle_since.take() {
                    let span_ms = now.saturating_duration_since(idle).as_secs_f64() * 1000.0;
                    h.over_ms = (h.over_ms - span_ms * DRAIN).max(0.0);
                }
                h.last = None;
            }
            h.guards += 1;
        }
        Self { policy: policy.bounded(), hold, tripped: false }
    }

    /// Read a level taken at `now`. The time since the reading before (by this guard or another
    /// on the same hold) counts as over the ceiling when this reading is over it (a level that is
    /// not a number counts as over), and takes back half its length when it is not. Returns the
    /// time counted, ms, the first time it reaches the hold, which the trip spends; afterwards
    /// `None`.
    pub fn observe(&mut self, level_dbfs: f32, now: Instant) -> Option<u64> {
        if self.tripped {
            return None;
        }
        let over_ceiling = level_dbfs.is_nan() || level_dbfs > self.policy.ceiling_dbfs;
        let mut h = lock(&self.hold);
        let span_ms = h.last.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64() * 1000.0);
        h.last = Some(now);
        h.over_ms = if over_ceiling { h.over_ms + span_ms } else { (h.over_ms - span_ms * DRAIN).max(0.0) };
        if over_ceiling && h.over_ms >= self.policy.hold_ms as f64 {
            self.tripped = true;
            let counted = h.over_ms.round() as u64;
            h.over_ms = 0.0;
            h.last = None;
            return Some(counted);
        }
        None
    }

    /// No level to read now: the time until the next reading counts neither way, and the hold
    /// keeps what it has counted.
    pub fn pause(&mut self) {
        lock(&self.hold).last = None;
    }

    /// The guard stopped the sound for a blind input: its PANIC ended what the hold counted.
    fn spend(&mut self) {
        self.tripped = true;
        let mut h = lock(&self.hold);
        h.over_ms = 0.0;
        h.last = None;
    }

    /// Time over the ceiling the hold has counted so far, ms.
    pub fn over_ms(&self) -> u64 {
        lock(&self.hold).over_ms.round() as u64
    }
}

impl Drop for LevelGuard {
    fn drop(&mut self) {
        let mut h = lock(&self.hold);
        h.guards = h.guards.saturating_sub(1);
        if h.guards == 0 {
            h.idle_since = Some(Instant::now());
        }
    }
}

/// What a panic said, or that it said nothing readable.
fn panic_text(panicked: &(dyn std::any::Any + Send)) -> &str {
    panicked.downcast_ref::<&str>().copied().or_else(|| panicked.downcast_ref::<String>().map(String::as_str)).unwrap_or("no message")
}

/// A guard watching one hub input from its own thread.
pub struct GuardWatch {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Option<Trip>>,
}

impl GuardWatch {
    /// Watch `input` while `keep_going` says the sound still plays, counting into the input's
    /// one hold (`LevelGuard::on_input`), taken here so a watch armed for a new call holds the
    /// count before the watch it replaces lets go. `on_stop` must stop the sound and say how that
    /// went; it gets the trip with its PANIC pending, and the watch ends after it, when
    /// - the level trips the hold, or
    /// - the input is blind, now or later (`HubInput::not_live_reason`). Its ring then holds
    ///   only the past, so no level is read from it: a stale loud tail neither trips the guard
    ///   nor passes for a watched sound, and the sound stops because nothing hears it, or
    /// - the watch itself fails (it panicked, in `keep_going` or in its own code): nothing would
    ///   watch the sound after that, so it stops.
    ///
    /// `on_stop` runs once, and a second time only when it panicked the first.
    ///
    /// The trip the watch returns, and the warn line it logs, carry what `on_stop` said.
    ///
    /// `None` only when the watch's thread could not start: there is then no guard, and the
    /// caller must stop the sound itself. Dropping the watch leaves it running until
    /// `keep_going` returns false.
    pub fn arm(
        input: Arc<HubInput>,
        policy: GuardPolicy,
        job: &str,
        mut keep_going: impl FnMut() -> bool + Send + 'static,
        mut on_stop: impl FnMut(&Trip) -> StopOutcome + Send + 'static,
    ) -> Option<GuardWatch> {
        // A trip reports the ceiling the guard ran under.
        let policy = policy.bounded();
        let stop = Arc::new(AtomicBool::new(false));
        let job = job.to_string();
        let flag = stop.clone();
        let mut guard = LevelGuard::on_input(policy, &input);
        let handle = std::thread::Builder::new()
            .name("ps3300-level-guard".into())
            .spawn(move || {
                let stopped = |level: f32, over_ms: u64, blind: Option<String>| Trip {
                    job: job.clone(),
                    device: input.device.clone(),
                    input_channel: input.channel + 1,
                    level_dbfs: (level * 10.0).round() / 10.0,
                    ceiling_dbfs: policy.ceiling_dbfs,
                    over_ms,
                    at_unix_ms: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64),
                    blind,
                    panic: StopOutcome::Pending,
                };
                let mut heard = FLOOR_DBFS;
                let mut stop_with = |mut trip: Trip| {
                    trip.panic = on_stop(&trip);
                    tracing::warn!("{}", trip.message());
                    trip
                };
                let watched = catch_unwind(AssertUnwindSafe(|| {
                    while !flag.load(Ordering::SeqCst) && keep_going() {
                        if let Some(why) = input.not_live_reason() {
                            let trip = stopped(input.guard_peak(WINDOW_S).ok().flatten().unwrap_or(heard), guard.over_ms(), Some(why));
                            guard.spend();
                            return Some(stop_with(trip));
                        }
                        // No level to go by: the newest window is older than a buffer should be, or
                        // the ring wrote over it while it was read.
                        let fresh = input.since_last_buffer().is_some_and(|d| d <= FRESH);
                        let peak = match input.guard_peak(WINDOW_S) {
                            Ok(reading) => reading,
                            Err(why) => {
                                let trip = stopped(heard, guard.over_ms(), Some(why.into()));
                                guard.spend();
                                return Some(stop_with(trip));
                            }
                        };
                        let Some(level) = peak.filter(|_| fresh) else {
                            guard.pause();
                            std::thread::sleep(TICK);
                            continue;
                        };
                        heard = level;
                        if let Some(over_ms) = guard.observe(level, Instant::now()) {
                            return Some(stop_with(stopped(level, over_ms, None)));
                        }
                        std::thread::sleep(TICK);
                    }
                    None
                }));
                watched.unwrap_or_else(|panicked| {
                    let why = format!("{WATCH_FAILED} ({})", panic_text(&*panicked));
                    let trip = stopped(heard, guard.over_ms(), Some(why));
                    guard.spend();
                    // The stop itself may be what failed, so a second failure is caught too.
                    Some(catch_unwind(AssertUnwindSafe(|| stop_with(trip.clone()))).unwrap_or_else(|_| {
                        let trip = Trip { panic: StopOutcome::NotConfirmed("the stop failed too".into()), ..trip };
                        tracing::error!("{}", trip.message());
                        trip
                    }))
                })
            })
            .ok()?;
        Some(GuardWatch { stop, handle })
    }

    /// Stop watching. Returns the trip, if there was one.
    pub fn disarm(self) -> Option<Trip> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::tests::feed;
    use std::sync::atomic::AtomicU32;

    const SR: u32 = 8000;

    fn policy(ceiling_dbfs: f32, hold_ms: u64) -> GuardPolicy {
        GuardPolicy { ceiling_dbfs, hold_ms }
    }

    #[test]
    fn the_level_must_be_over_the_ceiling_for_the_hold() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut g = LevelGuard::new(policy(-6.0, 100));
        assert_eq!(g.observe(-3.0, at(0)), None, "the first reading has no time before it");
        assert_eq!(g.observe(-3.0, at(60)), None, "60 ms over");
        assert_eq!(g.observe(-6.0, at(80)), None, "at the ceiling is not over it: 20 ms under takes back 10");
        assert_eq!(g.observe(-3.0, at(100)), None, "70 ms");
        assert_eq!(g.observe(-3.0, at(129)), None, "99 ms");
        assert_eq!(g.observe(-3.0, at(130)), Some(100));
        assert_eq!(g.observe(-3.0, at(400)), None, "one trip only");

        let mut g = LevelGuard::new(policy(-6.0, 100));
        assert_eq!(g.observe(f32::NAN, at(0)), None);
        assert_eq!(g.observe(f32::NAN, at(100)), Some(100), "a level that is not a number counts as over");

        // Measurement takes are cut only at the clip level.
        let mut m = LevelGuard::new(GuardPolicy::MEASUREMENT);
        for ms in (0..=10_000).step_by(20) {
            assert_eq!(m.observe(-1.0, at(ms)), None, "a loud note under the clip level is measured, not cut");
        }
        let mut m = LevelGuard::new(GuardPolicy::MEASUREMENT);
        assert_eq!(m.observe(-0.2, at(0)), None);
        assert_eq!(m.observe(-0.2, at(300)), Some(300));
    }

    /// A level over the ceiling most of the time, with a short dip before each hold runs out,
    /// used to start the hold again at every dip and so was never stopped.
    #[test]
    fn a_dip_under_the_ceiling_cannot_put_the_hold_off_for_ever() {
        let t0 = Instant::now();
        let mut g = LevelGuard::new(policy(-3.0, 300));
        let mut tripped = None;
        // 240 ms over, then one 20 ms reading under, again and again, for 10 s.
        for i in 0..500u64 {
            let level = if i % 13 == 12 { -40.0 } else { -1.0 };
            if let Some(over) = g.observe(level, t0 + Duration::from_millis(i * 20)) {
                tripped = Some((i * 20, over));
                break;
            }
        }
        let (at_ms, over) = tripped.expect("a level over the ceiling 92% of the time trips");
        assert!(over >= 300 && at_ms < 1000, "tripped at {at_ms} ms with {over} ms counted");

        // Over a third of the time or less, in short bursts, never trips: each dip takes back
        // what the burst before it added.
        let mut g = LevelGuard::new(policy(-3.0, 300));
        for i in 0..5000u64 {
            let level = if i % 3 == 0 { -1.0 } else { -40.0 };
            assert_eq!(g.observe(level, t0 + Duration::from_millis(i * 20)), None, "reading {i}");
        }
    }

    /// A ceiling at full scale is never crossed, since a full-scale input reads 0 dBFS, and an
    /// endless hold never runs out: either was an off switch by numbers. A guard runs under the
    /// bounded policy, so a held full-scale input trips it by `MAX_HOLD_MS`. Seen failing with
    /// `LevelGuard::new` taking the policy as given: no trip in 60 s of full-scale readings.
    #[test]
    fn no_ceiling_or_hold_turns_the_guard_off() {
        let t0 = Instant::now();
        assert_eq!(crate::hub::peak_dbfs(&[1.0, -1.0]), 0.0, "full scale reads 0 dBFS");
        for p in [policy(0.0, DEFAULT_HOLD_MS), policy(3.0, DEFAULT_HOLD_MS), policy(f32::NAN, 300), policy(-3.0, u64::MAX), policy(0.0, u64::MAX)] {
            let mut g = LevelGuard::new(p);
            let tripped = (0..=3000u64).find_map(|i| g.observe(0.0, t0 + Duration::from_millis(i * 20)).map(|over| (i * 20, over)));
            let (at_ms, over) = tripped.unwrap_or_else(|| panic!("{p:?}: no trip in 60 s of full-scale readings"));
            assert!(at_ms <= MAX_HOLD_MS && over <= MAX_HOLD_MS, "{p:?}: tripped at {at_ms} ms with {over} ms counted");
        }
        assert_eq!(policy(0.0, u64::MAX).bounded(), policy(MAX_CEILING_DBFS, MAX_HOLD_MS));
        assert_eq!(GuardPolicy::EXPLORATION.bounded(), GuardPolicy::EXPLORATION, "a policy in range is unchanged");
        assert_eq!(GuardPolicy::MEASUREMENT.bounded(), GuardPolicy::MEASUREMENT);
    }

    /// An input whose buffers come late, but never late enough to count as stalled, used to
    /// start the hold again at every late buffer.
    #[test]
    fn a_late_buffer_cannot_put_the_hold_off_for_ever() {
        let t0 = Instant::now();
        let mut g = LevelGuard::new(policy(-3.0, 300));
        let mut tripped = None;
        // Fresh for 100 ms (six readings over), then 300 ms with no fresh buffer.
        'runs: for run in 0..20u64 {
            for k in 0..6u64 {
                let ms = run * 400 + k * 20;
                if let Some(over) = g.observe(-1.0, t0 + Duration::from_millis(ms)) {
                    tripped = Some((ms, over));
                    break 'runs;
                }
            }
            g.pause();
        }
        let (at_ms, over) = tripped.expect("loud audio heard between late buffers trips in the end");
        assert!(over >= 300 && at_ms < 2000, "tripped at {at_ms} ms with {over} ms counted");
    }

    /// Run a watch over synthetic input at `level` (linear peak) for `ms`.
    /// Returns the trip and how many times the stop was called.
    fn watch(level: f32, p: GuardPolicy, ms: u64) -> (Option<Trip>, u32) {
        let (input, w) = HubInput::synthetic("synthetic", 0, SR);
        let stop = Arc::new(AtomicBool::new(false));
        let feeder = feed(w, SR, level, stop.clone());
        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        let until = Instant::now() + Duration::from_millis(ms);
        // Let the feeder deliver its first buffer, as a device does before it is opened.
        while !input.is_live() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let w = GuardWatch::arm(input, p, "test job", move || Instant::now() < until, move |_| {
            c.fetch_add(1, Ordering::SeqCst);
            StopOutcome::Sent
        });
        let trip = w.and_then(|w| {
            std::thread::sleep(Duration::from_millis(ms + 50));
            w.disarm()
        });
        stop.store(true, Ordering::SeqCst);
        feeder.join().unwrap();
        (trip, calls.load(Ordering::SeqCst))
    }

    #[test]
    fn a_held_loud_input_calls_the_stop_once_and_reports_it() {
        let (trip, calls) = watch(0.9, policy(-3.0, 150), 800);
        let trip = trip.expect("tripped");
        assert_eq!(calls, 1);
        assert!(trip.level_dbfs > -1.0 && trip.over_ms >= 150, "{trip:?}");
        assert_eq!((trip.job.as_str(), trip.input_channel, trip.ceiling_dbfs, trip.blind.as_deref()), ("test job", 1, -3.0, None));
        assert!(trip.message().contains("PANIC"));
    }

    /// A watch armed with a ceiling at full scale still stops a full-scale input, and its trip
    /// reports the ceiling it ran under. Seen failing with `GuardWatch::arm` taking the policy as
    /// given: it tripped (its `LevelGuard` is bounded too), but the trip said a ceiling of 0.0
    /// dBFS, one no full-scale input crosses.
    #[test]
    fn a_watch_with_a_full_scale_ceiling_still_stops_a_full_scale_input() {
        let (trip, calls) = watch(1.0, policy(0.0, 100), 800);
        let trip = trip.expect("tripped");
        assert_eq!(calls, 1);
        assert_eq!((trip.level_dbfs, trip.ceiling_dbfs), (0.0, MAX_CEILING_DBFS), "{trip:?}");
    }

    /// Arm a watch that counts its stops, returning the watch and the stops it made, each as
    /// `on_stop` got it (its PANIC pending).
    type Stops = Arc<std::sync::Mutex<Vec<Trip>>>;
    fn counted(input: Arc<HubInput>, p: GuardPolicy, ms: u64) -> (GuardWatch, Stops) {
        counted_saying(input, p, ms, StopOutcome::Sent)
    }

    /// `counted`, with `on_stop` saying `outcome`.
    fn counted_saying(input: Arc<HubInput>, p: GuardPolicy, ms: u64, outcome: StopOutcome) -> (GuardWatch, Stops) {
        let stops: Stops = Arc::default();
        let s = stops.clone();
        let until = Instant::now() + Duration::from_millis(ms);
        let on_stop = move |t: &Trip| {
            s.lock().unwrap().push(t.clone());
            outcome.clone()
        };
        let watch = GuardWatch::arm(input, p, "test job", move || Instant::now() < until, on_stop).expect("the watch thread starts");
        (watch, stops)
    }

    #[test]
    fn invalid_sample_among_quiet_samples_stops_the_watch() {
        for sample in [f32::NAN, f32::INFINITY, -f32::INFINITY, 101.0] {
            let (input, mut writer) = HubInput::synthetic("broken", 0, SR);
            writer.push(&[0.01, sample, -0.01]);
            let (watch, stops) = counted(input, policy(-3.0, 150), 1000);
            let until = Instant::now() + Duration::from_millis(300);
            while stops.lock().unwrap().is_empty() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            let trip = watch.disarm().expect("a corrupt buffer must not count as a quiet one");
            assert!(trip.blind.unwrap().contains("invalid sample"));
            assert!(trip.level_dbfs.is_finite());
            assert_eq!(stops.lock().unwrap().len(), 1);
        }
    }

    /// A device that stalls after loud audio leaves that audio as the ring's newest window. The
    /// guard must not take it for a level held now, and must stop the sound once nothing hears it.
    #[test]
    fn a_stalled_input_stops_the_sound_once_without_tripping_on_its_old_audio() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        w.push(&[0.9; 800]);
        let (watch, stops) = counted(input.clone(), policy(-3.0, 150), 1200);
        std::thread::sleep(Duration::from_millis(900));
        let stop = watch.disarm().expect("the watch stopped the sound when the input went blind");
        let pending = Trip { panic: StopOutcome::Pending, ..stop.clone() };
        assert_eq!(*stops.lock().unwrap(), vec![pending], "the stop ran once, given the trip with its PANIC pending");
        assert_eq!(stop.panic, StopOutcome::Sent, "the trip returned carries what the stop said");
        let why = stop.blind.clone().expect("a blind stop, not a level trip");
        assert!(why.contains("no audio for"), "{why}");
        assert!(stop.over_ms < 150, "the stale window was not counted as a held level: {stop:?}");
        assert!(stop.message().contains("nothing hears the synth") && stop.message().contains("PANIC"), "{}", stop.message());
    }

    /// Arming on an input that is already blind, closed or never delivered, stops the sound at
    /// once instead of letting it play unwatched.
    #[test]
    fn arming_on_a_blind_input_stops_the_sound_at_once() {
        let (stalled, mut w) = HubInput::synthetic("stalled", 0, SR);
        w.push(&[0.1; 80]);
        std::thread::sleep(crate::hub::STALL_AFTER + Duration::from_millis(50));
        let (silent, _w) = HubInput::synthetic("silent", 0, SR);
        let (closed, mut w) = HubInput::synthetic("closed", 0, SR);
        w.push(&[0.1; 80]);
        closed.close();
        for (input, said) in [(stalled, "no audio for"), (silent, "no audio yet"), (closed, "is closed")] {
            let (watch, stops) = counted(input, policy(-3.0, 150), 2000);
            let started = Instant::now();
            while stops.lock().unwrap().is_empty() && started.elapsed() < Duration::from_millis(500) {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(stops.lock().unwrap().len(), 1, "{said}: stopped at once, not at the watch's end");
            let stop = watch.disarm().expect("stopped");
            assert!(stop.blind.as_deref().is_some_and(|w| w.contains(said)), "{stop:?}");
        }
    }

    /// A watch that dies stops the sound and says so: a quiet input whose `keep_going` panics is
    /// stopped once, with what the panic said, and is not told to check the audio interface. When
    /// that stop panics too, the trip says the PANIC is not confirmed. A stop that panics on a
    /// blind input runs again. Seen failing with the caught panic passed on
    /// (`resume_unwind`): no trip came back.
    #[test]
    fn a_watch_that_dies_stops_the_sound_and_says_so() {
        // A watch disarmed before its first look never runs `keep_going`, so wait for the stop.
        let called = |calls: &AtomicU32, times: u32| {
            let until = Instant::now() + Duration::from_secs(5);
            while calls.load(Ordering::SeqCst) < times && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        for stop_dies in [false, true] {
            let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
            w.push(&[0.1; 80]);
            let calls = Arc::new(AtomicU32::new(0));
            let c = calls.clone();
            let on_stop = move |t: &Trip| {
                assert_eq!(t.panic, StopOutcome::Pending);
                let before = c.fetch_add(1, Ordering::SeqCst);
                assert!(!stop_dies, "stop {before}");
                StopOutcome::Sent
            };
            let watch = GuardWatch::arm(input, policy(-3.0, 300), "test job", || panic!("the playback list broke"), on_stop).expect("the watch thread starts");
            called(&calls, 1);
            let trip = watch.disarm().expect("a dead watch reports its stop");
            assert_eq!(calls.load(Ordering::SeqCst), 1, "{trip:?}");
            assert_eq!(trip.panic == StopOutcome::Sent, !stop_dies, "{trip:?}");
            let said = trip.message();
            assert!(said.contains("its watch failed (the playback list broke)") && !said.contains(BLIND_RECOVERY), "{said}");
        }
        // A panic in the stop of a level trip or a blind input: the stop runs again.
        let (closed, mut w) = HubInput::synthetic("closed", 0, SR);
        w.push(&[0.1; 80]);
        closed.close();
        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        let watch = GuardWatch::arm(closed, policy(-3.0, 300), "test job", || true, move |_| {
            assert!(c.fetch_add(1, Ordering::SeqCst) > 0, "the first stop fails");
            StopOutcome::Sent
        });
        called(&calls, 2);
        let trip = watch.expect("the watch thread starts").disarm().expect("stopped");
        assert_eq!((calls.load(Ordering::SeqCst), &trip.panic), (2, &StopOutcome::Sent), "{trip:?}");
    }

    /// A ceiling under the lowest a call may ask for would trip on an input's own noise. Seen
    /// failing without the lower bound: a -200 dBFS ceiling stopped a -70 dBFS input.
    #[test]
    fn a_ceiling_under_the_lowest_does_not_stop_a_quiet_input() {
        for asked in [-200.0, f32::NEG_INFINITY] {
            let p = policy(asked, 100);
            assert_eq!(p.bounded().ceiling_dbfs, MIN_CEILING_DBFS);
            let mut g = LevelGuard::new(p);
            let t0 = Instant::now();
            assert!((0..100u64).all(|i| g.observe(-70.0, t0 + Duration::from_millis(i * 20)).is_none()), "{asked}: a -70 dBFS input was stopped");
        }
        assert_eq!(policy(f32::NAN, 100).bounded().ceiling_dbfs, MAX_CEILING_DBFS, "not a number reads as the highest");
    }

    #[test]
    fn a_quiet_input_or_a_measurement_note_under_the_clip_level_never_stops_anything() {
        assert_eq!(watch(0.5, policy(-3.0, 100), 400), (None, 0), "-6 dBFS is under a -3 dBFS ceiling");
        assert_eq!(watch(0.9, GuardPolicy::MEASUREMENT, 400), (None, 0), "-0.9 dBFS is under the clip level");
    }

    /// A trip's message says PANIC sent only when its stop said the PANIC was confirmed; a stop
    /// that could not confirm it says so and why, for a level trip and for a blind stop. Seen
    /// failing with `Trip::message` ending in a fixed "PANIC sent.": the unconfirmed trip said
    /// PANIC sent.
    #[test]
    fn a_stop_says_panic_sent_only_when_it_was_confirmed() {
        let refused = StopOutcome::NotConfirmed("the MIDI worker has stopped".into());
        let (input, w) = HubInput::synthetic("synthetic", 0, SR);
        let fed = Arc::new(AtomicBool::new(false));
        let feeder = feed(w, SR, 0.9, fed.clone());
        while !input.is_live() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let (watch, _) = counted_saying(input, policy(-3.0, 100), 1000, refused.clone());
        std::thread::sleep(Duration::from_millis(600));
        let loud = watch.disarm().expect("tripped");
        fed.store(true, Ordering::SeqCst);
        feeder.join().unwrap();
        let (stalled, mut w) = HubInput::synthetic("stalled", 0, SR);
        w.push(&[0.1; 80]);
        let (watch, _) = counted_saying(stalled, policy(-3.0, 100), 1000, refused.clone());
        std::thread::sleep(crate::hub::STALL_AFTER + Duration::from_millis(200));
        let blind = watch.disarm().expect("stopped as blind");
        for trip in [&loud, &blind] {
            let said = trip.message();
            assert_eq!(trip.panic, refused, "{trip:?}");
            assert!(!said.contains("PANIC sent"), "{said}");
            assert!(said.contains("PANIC not confirmed: the MIDI worker has stopped"), "{said}");
        }
        assert!(blind.message().contains(BLIND_RECOVERY), "a blind stop says how to hear the synth again: {}", blind.message());
        let sent = Trip { panic: StopOutcome::Sent, ..loud.clone() };
        assert!(sent.message().ends_with("PANIC sent."), "{}", sent.message());
        let pending = Trip { panic: StopOutcome::Pending, ..loud };
        assert!(!pending.message().contains("PANIC sent"), "{}", pending.message());
    }

    /// A call that arms a new watch every 200 ms while its loud sound plays on, each watch
    /// replacing the one before (as a new play_trajectory call does), used to start the hold at
    /// zero each time and so was never stopped. The watches on one input count into one hold,
    /// which trips by the third call. The hold is 500 ms, so no single watch reaches it unless
    /// its 200 ms sleep runs 300 ms over. Seen failing with `GuardWatch::arm` taking
    /// `LevelGuard::new(policy)` (a hold of its own): no trip in 15 calls 200 ms apart.
    #[test]
    fn a_new_watch_on_the_same_input_takes_the_hold_on() {
        let (input, w) = HubInput::synthetic("synthetic", 0, SR);
        let fed = Arc::new(AtomicBool::new(false));
        let feeder = feed(w, SR, 0.9, fed.clone());
        while !input.is_live() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let stops: Stops = Arc::default();
        let started = Instant::now();
        let mut previous: Option<(GuardWatch, Arc<AtomicBool>)> = None;
        let mut tripped = None;
        for call in 1..=15 {
            let playing = Arc::new(AtomicBool::new(true));
            let (p, s) = (playing.clone(), stops.clone());
            let on_stop = move |t: &Trip| {
                s.lock().unwrap().push(t.clone());
                StopOutcome::Sent
            };
            let watch = GuardWatch::arm(input.clone(), policy(-3.0, 500), "test job", move || p.load(Ordering::SeqCst), on_stop)
                .expect("the watch thread starts");
            // The call before stands down after the new one is armed, as a trajectory's watch
            // does when the next call's trajectory starts.
            if let Some((w, flag)) = previous.replace((watch, playing)) {
                flag.store(false, Ordering::SeqCst);
                let _ = w.disarm();
            }
            std::thread::sleep(Duration::from_millis(200));
            if let Some(t) = stops.lock().unwrap().first().cloned() {
                tripped = Some((call, started.elapsed(), t));
                break;
            }
        }
        if let Some((w, flag)) = previous.take() {
            flag.store(false, Ordering::SeqCst);
            let _ = w.disarm();
        }
        fed.store(true, Ordering::SeqCst);
        feeder.join().unwrap();
        let (call, after, trip) = tripped.expect("no trip in 15 calls 200 ms apart");
        assert!(call <= 4 && trip.over_ms >= 500, "tripped at call {call}, {after:?} in, with {} ms counted", trip.over_ms);
        assert_eq!(stops.lock().unwrap().len(), 1, "one stop");
    }

    /// Time with no watch armed counts as under the ceiling; a watch armed while another still
    /// counts takes the hold as it is. Seen failing with `counting_into` taking nothing
    /// back for the idle span: the third guard read 200 ms.
    #[test]
    fn time_with_no_watch_armed_counts_as_under() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let hold = SharedHold::default();
        let mut first = LevelGuard::counting_into(policy(-3.0, 300), hold.clone(), at(0));
        assert_eq!(first.observe(-1.0, at(0)), None);
        assert_eq!(first.observe(-1.0, at(200)), None);
        let second = LevelGuard::counting_into(policy(-3.0, 300), hold.clone(), at(1000));
        assert_eq!(second.over_ms(), 200, "armed while another counts: no time went unwatched");
        drop((first, second));
        let third = LevelGuard::counting_into(policy(-3.0, 300), hold, at(1000));
        assert_eq!(third.over_ms(), 0, "a second with no watch armed takes back half of it, more than the 200 ms counted");
    }

    /// A hold lives as long as its input. Mid-run, while a watch counts into the hold, the caller
    /// lets go of the input (the hub swaps it out): the watch still holds the input, so the hold
    /// is kept and goes on counting. Once the sound ends the watch lets go too, the input is gone,
    /// and the next arm on any input drops the hold from the registry. Seen failing with the
    /// sweep (`holds.retain`) taken out of `hold_for`: the dropped input's hold was still there.
    #[test]
    fn a_hold_ends_with_its_input() {
        let (input, w) = HubInput::synthetic("synthetic", 0, SR);
        let fed = Arc::new(AtomicBool::new(false));
        let feeder = feed(w, SR, 0.9, fed.clone());
        while !input.is_live() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let held = Arc::downgrade(&hold_for(&input));
        let playing = Arc::new(AtomicBool::new(true));
        let p = playing.clone();
        let watch = GuardWatch::arm(input.clone(), policy(-3.0, MAX_HOLD_MS), "test job", move || p.load(Ordering::SeqCst), |_| StopOutcome::Sent)
            .expect("the watch thread starts");
        std::thread::sleep(Duration::from_millis(200));
        drop(input);
        let (other, _other_writer) = HubInput::synthetic("another input", 0, SR);
        drop(hold_for(&other));
        let kept = held.upgrade().map(|h| lock(&h).over_ms);
        std::thread::sleep(Duration::from_millis(100));
        let still = held.upgrade().map(|h| lock(&h).over_ms);
        playing.store(false, Ordering::SeqCst);
        let trip = watch.disarm();
        fed.store(true, Ordering::SeqCst);
        drop(feeder.join().unwrap());
        drop(hold_for(&other));
        let gone = held.upgrade().is_none();
        assert!(trip.is_none(), "no trip at a 5 s hold: {trip:?}");
        assert!(kept.is_some_and(|ms| ms >= 100.0), "the hold is kept while a watch holds its input: {kept:?}");
        assert!(still.zip(kept).is_some_and(|(s, k)| s > k), "and goes on counting: {kept:?} then {still:?}");
        assert!(gone, "the hold went with its input");
    }

    /// A trip spends the hold: its PANIC ended the sound the hold had counted. Two watches count
    /// into one loud input's hold, as a take and a play on one input do; the first to reach the
    /// hold trips, and the other, still running, counts again from zero, so its own trip comes a
    /// hold later. Seen failing with the count kept at the trip (`h.over_ms = 0.0` taken out of
    /// `LevelGuard::observe`): the second watch tripped on its next reading.
    #[test]
    fn a_trip_spends_the_hold_for_every_watch_on_the_input() {
        let (input, w) = HubInput::synthetic("synthetic", 0, SR);
        let fed = Arc::new(AtomicBool::new(false));
        let feeder = feed(w, SR, 0.9, fed.clone());
        while !input.is_live() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let stops: Arc<Mutex<Vec<Instant>>> = Arc::default();
        let arm = |job: &str| {
            let s = stops.clone();
            let until = Instant::now() + Duration::from_millis(2000);
            let on_stop = move |_: &Trip| {
                s.lock().unwrap().push(Instant::now());
                StopOutcome::Sent
            };
            GuardWatch::arm(input.clone(), policy(-3.0, 300), job, move || Instant::now() < until, on_stop).expect("the watch thread starts")
        };
        let first = arm("first");
        std::thread::sleep(Duration::from_millis(100));
        let second = arm("second");
        let until = Instant::now() + Duration::from_millis(1500);
        while stops.lock().unwrap().len() < 2 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (a, b) = (first.disarm(), second.disarm());
        fed.store(true, Ordering::SeqCst);
        drop(feeder.join().unwrap());
        let at = stops.lock().unwrap().clone();
        assert_eq!(at.len(), 2, "each watch tripped once: {a:?} {b:?}");
        let gap = at[1].saturating_duration_since(at[0]);
        assert!(gap >= Duration::from_millis(200), "the second trip came {gap:?} after the first, on the count the first had spent");
    }

    /// A blind stop spends the hold too. Mid-run, while the hold counts a loud input, the input
    /// stalls; the watch stops the sound as blind, and the next watch on that input starts from
    /// zero. Seen failing with `guard.spend()` taken out of the watch's blind arm: the next watch
    /// took on the time the stopped sound had counted.
    #[test]
    fn a_blind_stop_spends_the_hold() {
        let (input, w) = HubInput::synthetic("synthetic", 0, SR);
        let fed = Arc::new(AtomicBool::new(false));
        let feeder = feed(w, SR, 0.9, fed.clone());
        while !input.is_live() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let (watch, stops) = counted(input.clone(), policy(-3.0, 1000), 3000);
        std::thread::sleep(Duration::from_millis(250));
        // The device stalls: no more buffers, the stream still open.
        fed.store(true, Ordering::SeqCst);
        let writer = feeder.join().unwrap();
        let until = Instant::now() + Duration::from_millis(2000);
        while stops.lock().unwrap().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let stop = watch.disarm();
        let next = LevelGuard::on_input(policy(-3.0, 1000), &input).over_ms();
        drop(writer);
        let stop = stop.expect("the stalled input stopped the sound");
        assert!(stop.blind.as_deref().is_some_and(|b| b.contains("no audio for")), "{stop:?}");
        assert!(stop.over_ms >= 100, "the hold had counted the loud input before it stalled: {stop:?}");
        assert_eq!(next, 0, "the next watch on the input starts from zero");
    }

    /// Every figure in the module doc's drain decision, from the hold itself where it can run and
    /// from the doc's formula where it is arithmetic. Seen failing with `DRAIN` at 1/4:
    /// the threshold was no longer a third.
    #[test]
    fn drain_decision_arithmetic() {
        let threshold = |drain: f64| drain / (1.0 + drain);
        assert!((threshold(DRAIN) - 1.0 / 3.0).abs() < 1e-12, "a third of the time at DRAIN 1/2");
        assert!((threshold(0.25) - 0.2).abs() < 1e-12 && (threshold(1.0) - 0.5).abs() < 1e-12);
        // Over the ceiling half the time, in 20 ms readings: four holds, 1200 ms at a 300 ms hold.
        let t0 = Instant::now();
        let mut g = LevelGuard::new(policy(-3.0, 300));
        let at_ms = (0..1000u64).find(|&i| g.observe(if i % 2 == 0 { -1.0 } else { -40.0 }, t0 + Duration::from_millis(i * 20)).is_some()).map(|i| i * 20);
        let at_ms = at_ms.expect("half the time over trips");
        assert!((1100..=1300).contains(&at_ms), "tripped at {at_ms} ms; the doc says about 1200");
        // The most a level that never trips adds over a steady level at the ceiling c, dB.
        let excess = |c: f64, drain: f64| {
            let p = threshold(drain);
            10.0 * (p + (1.0 - p) * 10f64.powf(c / 10.0)).log10() - c
        };
        for (c, drain, doc) in [(-3.0, DRAIN, 1.24), (-0.5, DRAIN, 0.17), (-3.0, 0.25, 0.79), (-3.0, 1.0, 1.75)] {
            let x = excess(c, drain);
            assert!((x - doc).abs() < 0.006, "ceiling {c}, drain {drain}: {x:.3} dB, the doc says {doc}");
        }
        assert_eq!(f64::from(MEASUREMENT_CEILING_DBFS), -0.5, "the clip line the doc names");
        assert_eq!(f64::from(DEFAULT_CEILING_DBFS), -3.0, "the play ceiling the doc names");
        // The count grows at p - (1 - p) x drain; with no drain, at p: a 1% share trips after
        // hold / 0.01, 100 holds.
        let growth = |p: f64, drain: f64| p - (1.0 - p) * drain;
        assert!((300.0 / growth(0.5, DRAIN) - 1200.0).abs() < 1e-9 && (1.0 / growth(0.01, 0.0) - 100.0).abs() < 1e-9);
    }
}
