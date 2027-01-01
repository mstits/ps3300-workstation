//! The governor: one budget of takes and of sound time for the synth, so an
//! agent left running cannot play it all night.
//!
//! A take is one call that plays notes: an audition, a measurement, a
//! trajectory, a MIDI file. Each is charged when it starts, with the time it
//! is planned to sound. Every MCP session together gets [`Limits::takes`]
//! takes in any [`Limits::take_window`] and [`Limits::sound`] of sound in
//! any [`Limits::sound_window`]. Past either, the call is refused before
//! anything plays, and the refusal says when the next one is allowed.
//! Patch edits without notes are not takes.
//!
//! The budget is the synth's, not a session's: a client that disconnects
//! and connects again gets a new session, and a per-session budget would
//! start over for it. The lease already lets one session play at a time.
//!
//! Times are passed in, so the budget is tested without waiting.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub takes: usize,
    pub take_window: Duration,
    pub sound: Duration,
    pub sound_window: Duration,
}

impl Default for Limits {
    /// 60 takes in any 10 minutes, 30 minutes of sound in any hour.
    fn default() -> Self {
        Self {
            takes: 60,
            take_window: Duration::from_secs(600),
            sound: Duration::from_secs(1800),
            sound_window: Duration::from_secs(3600),
        }
    }
}

/// The budget as status reports show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Budget {
    pub takes_used: usize,
    pub takes_limit: usize,
    pub take_window_s: u64,
    /// 0 when a take is allowed now.
    pub next_take_in_s: u64,
    pub sound_used_s: u64,
    pub sound_limit_s: u64,
    pub sound_window_s: u64,
}

#[derive(Debug, Default)]
pub struct Governor {
    limits: Limits,
    /// When each take started and how long it was to sound, oldest first.
    takes: VecDeque<(Instant, Duration)>,
}

fn ceil_s(d: Duration) -> u64 {
    d.as_millis().div_ceil(1000) as u64
}

fn minutes(d: Duration) -> String {
    let m = d.as_secs_f64() / 60.0;
    if m.fract() == 0.0 { format!("{m:.0} min") } else { format!("{m:.1} min") }
}

impl Governor {
    pub fn new(limits: Limits) -> Self {
        Self { limits, takes: VecDeque::new() }
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Forget takes older than both windows.
    fn prune(&mut self, now: Instant) {
        let keep = self.limits.take_window.max(self.limits.sound_window);
        while self.takes.front().is_some_and(|(at, _)| now.saturating_duration_since(*at) >= keep) {
            self.takes.pop_front();
        }
    }

    fn in_window(&self, window: Duration, now: Instant) -> Vec<(Instant, Duration)> {
        self.takes.iter().filter(|(at, _)| now.saturating_duration_since(*at) < window).copied().collect()
    }

    /// Whether a take that sounds for `sound` may start; records nothing.
    pub fn check(&self, sound: Duration, now: Instant) -> Result<(), String> {
        let l = self.limits;
        let recent = self.in_window(l.take_window, now);
        if recent.len() >= l.takes {
            let frees = recent[recent.len() - l.takes].0 + l.take_window;
            return Err(format!(
                "the governor allows {} takes in any {} for all MCP sessions together, and {} were played in the last {}. \
                 Nothing was played. The next take is allowed in {} s.",
                l.takes,
                minutes(l.take_window),
                recent.len(),
                minutes(l.take_window),
                ceil_s(frees.saturating_duration_since(now)).max(1)
            ));
        }
        if sound > l.sound {
            return Err(format!(
                "this take would sound for {} s, longer than the {} of sound the governor allows in any {}. \
                 Nothing was played. Split it into shorter takes.",
                ceil_s(sound),
                minutes(l.sound),
                minutes(l.sound_window)
            ));
        }
        let hour = self.in_window(l.sound_window, now);
        let used: Duration = hour.iter().map(|(_, d)| *d).sum();
        if used + sound > l.sound {
            // The oldest takes leave the window first; wait until enough have.
            let mut freed = Duration::ZERO;
            let mut wait = Duration::ZERO;
            for (at, d) in &hour {
                freed += *d;
                wait = (*at + l.sound_window).saturating_duration_since(now);
                if used - freed + sound <= l.sound {
                    break;
                }
            }
            return Err(format!(
                "this take would sound for {} s, and MCP sessions have sounded for {} s of the {} the governor allows in any \
                 {}. Nothing was played. Room for it opens in {} s.",
                ceil_s(sound),
                ceil_s(used),
                minutes(l.sound),
                minutes(l.sound_window),
                ceil_s(wait).max(1)
            ));
        }
        Ok(())
    }

    /// How many takes of `sound` each fit now under both budgets: the takes left in the take
    /// window and the sound left in the sound window, whichever binds first. Old takes leave the
    /// windows as they slide and other sessions spend from them too, so this is an estimate;
    /// [`Governor::check`] still decides each take.
    pub fn takes_left(&self, sound: Duration, now: Instant) -> usize {
        let l = self.limits;
        let by_takes = l.takes.saturating_sub(self.in_window(l.take_window, now).len());
        let used: Duration = self.in_window(l.sound_window, now).iter().map(|(_, d)| *d).sum();
        let left = l.sound.saturating_sub(used);
        let by_sound = if sound.is_zero() { usize::MAX } else { (left.as_nanos() / sound.as_nanos()) as usize };
        by_takes.min(by_sound)
    }

    /// Charge a take. Call after [`Governor::check`] passed.
    pub fn record(&mut self, sound: Duration, now: Instant) {
        self.prune(now);
        self.takes.push_back((now, sound));
    }

    /// Take back a charge [`Governor::record`] made at `at` for `sound`, for a take that never
    /// started. Nothing happens if no such charge is on record.
    pub fn refund(&mut self, at: Instant, sound: Duration) {
        if let Some(i) = self.takes.iter().position(|&t| t == (at, sound)) {
            self.takes.remove(i);
        }
    }

    pub fn budget(&self, now: Instant) -> Budget {
        let l = self.limits;
        let recent = self.in_window(l.take_window, now);
        let next = if recent.len() >= l.takes {
            ceil_s((recent[recent.len() - l.takes].0 + l.take_window).saturating_duration_since(now)).max(1)
        } else {
            0
        };
        let used: Duration = self.in_window(l.sound_window, now).iter().map(|(_, d)| *d).sum();
        Budget {
            takes_used: recent.len(),
            takes_limit: l.takes,
            take_window_s: l.take_window.as_secs(),
            next_take_in_s: next,
            sound_used_s: ceil_s(used),
            sound_limit_s: l.sound.as_secs(),
            sound_window_s: l.sound_window.as_secs(),
        }
    }

    /// Takes on record, for tests of the memory bound.
    #[cfg(test)]
    fn kept(&self) -> usize {
        self.takes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn small() -> Governor {
        Governor::new(Limits { takes: 3, take_window: 60 * S, sound: 100 * S, sound_window: 600 * S })
    }

    fn take(g: &mut Governor, sound: Duration, now: Instant) -> Result<(), String> {
        g.check(sound, now)?;
        g.record(sound, now);
        Ok(())
    }

    #[test]
    fn the_take_count_is_refused_past_the_limit_and_frees_as_the_window_moves() {
        let t0 = Instant::now();
        let mut g = small();
        for i in 0..3 {
            take(&mut g, S, t0 + i * S).unwrap();
        }
        let why = take(&mut g, S, t0 + 10 * S).unwrap_err();
        assert!(why.contains("3 takes in any 1 min") && why.contains("allowed in 50 s"), "{why}");
        assert_eq!(g.budget(t0 + 10 * S).next_take_in_s, 50);
        take(&mut g, S, t0 + 60 * S).expect("the first take has left the window");
    }

    #[test]
    fn sound_time_is_refused_when_this_take_would_pass_the_hourly_budget() {
        let t0 = Instant::now();
        let mut g = small();
        take(&mut g, 40 * S, t0).unwrap();
        take(&mut g, 40 * S, t0 + 100 * S).unwrap();
        let why = take(&mut g, 30 * S, t0 + 200 * S).unwrap_err();
        assert!(why.contains("sounded for 80 s") && why.contains("opens in 400 s"), "{why}");
        take(&mut g, 20 * S, t0 + 200 * S).expect("a take that fits is allowed");
        let why = take(&mut g, 101 * S, t0 + 200 * S).unwrap_err();
        assert!(why.contains("longer than"), "{why}");
        let b = g.budget(t0 + 200 * S);
        assert_eq!((b.takes_used, b.sound_used_s, b.sound_limit_s), (1, 100, 100), "one take in the last minute, 100 s this hour");
    }

    #[test]
    fn old_takes_are_forgotten() {
        let t0 = Instant::now();
        let mut g = small();
        for i in 0..3 {
            take(&mut g, S, t0 + i * S).unwrap();
        }
        assert_eq!(g.kept(), 3);
        take(&mut g, S, t0 + 603 * S).unwrap();
        assert_eq!(g.kept(), 1, "only the take inside the windows is kept");
    }
}
