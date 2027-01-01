//! One timer queue per live worker. Never change process-wide sleep or QoS.
//! macOS sys/event.h defines NOTE_CRITICAL as minimal timer coalescing.
//! The worker retains its original grid, even after a late or interrupted wait.
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use std::time::{Duration, Instant};

pub(super) struct Timer {
    pub(super) trace: std::cell::Cell<super::TimerTrace>,
    pub(super) single_call: std::cell::Cell<Option<(Instant, Instant)>>,
    queue: Kqueue,
    failed: std::cell::Cell<bool>,
}

impl Timer {
    pub(super) fn new() -> Option<Self> {
        let queue = Kqueue::new()
            .map_err(|e| tracing::warn!("MIDI timer unavailable, using thread sleep: {e}"))
            .ok()?;
        Some(Self {
            trace: Default::default(),
            single_call: Default::default(),
            queue,
            failed: false.into(),
        })
    }

    pub(super) fn wait(&self, until: Instant) {
        self.wait_with_clock(until, Instant::now);
    }

    fn wait_with_clock(&self, until: Instant, mut now: impl FnMut() -> Instant) {
        self.single_call.set(None);
        let mut stats = super::TimerTrace {
            fallback: self.failed.get(),
            ..Default::default()
        };
        self.trace.set(stats);
        if self.failed.get() {
            return;
        }
        loop {
            let calculated = now();
            let left = until.saturating_duration_since(calculated);
            if left.is_zero() {
                return;
            }
            // One identifier replaces an interrupted one-shot. Ignore early
            // events and recheck the original deadline before returning.
            let mut change = request(left);
            let mut ready = [change];
            let timeout = nix::libc::timespec {
                tv_sec: 0,
                tv_nsec: 20_000_000,
            };
            let entered = now();
            // Preemption during preparation can consume the entire interval.
            // A relative timer would still wait the old duration from here.
            // Retain only the trace of calls already made, if any.
            if entered >= until {
                return;
            }
            let refreshed = refresh_request(&mut change, calculated, entered, until);
            let result = self.queue.kevent(&[change], &mut ready, Some(timeout));
            let returned = now();
            stats.kernel_ms += (returned - entered).as_secs_f64() * 1000.;
            match result {
                Ok(1) if !ready[0].flags().contains(EvFlags::EV_ERROR) => stats.events += 1,
                // The watchdog can win a long wait. A timeout is not a
                // queue failure. Recheck the absolute deadline before rearming.
                Ok(0) => stats.timeouts += 1,
                Err(nix::errno::Errno::EINTR) => stats.interrupts += 1,
                other => {
                    self.failed.set(true);
                    stats.fallback = true;
                    self.trace.set(stats);
                    tracing::warn!(
                        "MIDI timer failed ({other:?}, event data {}), using thread sleep",
                        ready[0].data()
                    );
                    return;
                }
            }
            stats.host_wait = host_wait(&stats, calculated, entered, until, returned, uptime);
            if refreshed && let Some(stamp) = &mut stats.host_wait {
                stamp.refreshed_after_us = std::num::NonZeroU64::new(stamp.arm_delay_us);
                stamp.arm_delay_us = 0;
            }
            // Keep both monotonic edges, before rounding to host microseconds.
            // A second call or a failed call cannot count as a clean wait.
            if stats.events == 1 && stats.timeouts == 0 && stats.interrupts == 0 && returned >= until {
                self.single_call.set(Some((entered, returned)));
            }
            self.trace.set(stats);
        }
    }
}

// A pause can consume a significant part of a relative wait without
// expiring it. Use the same entry stamp once, without a retry or clock
// read. A pause after this stamp is still part of the observed call.
fn refresh_request(change: &mut KEvent, calculated: Instant, entered: Instant, due: Instant) -> bool {
    if entered.saturating_duration_since(calculated) < super::TRACE_LATE {
        return false;
    }
    *change = request(due - entered);
    true
}

fn uptime() -> Option<(Duration, Instant)> {
    let raw = nix::time::ClockId::from_raw(nix::libc::CLOCK_UPTIME_RAW).now().ok()?;
    Some((raw.into(), Instant::now()))
}

// No additional clock call on punctual wakes. Anchor the three instants
// to one uptime reading after the observed return. Include the entire
// call interval and one microsecond for truncation in the error bound.
fn host_wait(
    stats: &super::TimerTrace,
    calculated: Instant,
    entered: Instant,
    due: Instant,
    returned: Instant,
    sample: impl FnOnce() -> Option<(Duration, Instant)>,
) -> Option<super::HostWait> {
    // Only one clean event can identify both edges of an uninterrupted wait.
    if stats.events != 1 || stats.timeouts != 0 || stats.interrupts != 0 || stats.fallback
        || returned.saturating_duration_since(due) < super::TRACE_LATE
    {
        return None;
    }
    let (raw, after) = sample()?;
    let at = |when| u64::try_from(raw.checked_sub(returned.checked_duration_since(when)?)?.as_micros()).ok();
    Some(super::HostWait {
        entered_us: at(entered)?,
        due_us: at(due)?,
        returned_us: at(returned)?,
        uncertainty_us: u64::try_from(after.checked_duration_since(returned)?.as_micros()).ok()?.checked_add(1)?,
        refreshed_after_us: None,
        arm_delay_us: u64::try_from(entered.checked_duration_since(calculated)?.as_micros()).ok()?,
    })
}

fn timer_flags() -> FilterFlag {
    FilterFlag::NOTE_NSECONDS | FilterFlag::from_bits_retain(nix::libc::NOTE_CRITICAL)
}

fn request(left: Duration) -> KEvent {
    KEvent::new(
        1,
        EventFilter::EVFILT_TIMER,
        EvFlags::EV_ADD | EvFlags::EV_ONESHOT,
        timer_flags(),
        left.as_nanos().min(isize::MAX as u128) as isize,
        0,
    )
}

#[cfg(test)]
pub(super) fn simulated_trace(
    calculated: Instant,
    entered: Instant,
    due: Instant,
    returned: Instant,
) -> super::TimerTrace {
    let mut trace = super::TimerTrace {
        events: 1,
        kernel_ms: (returned - entered).as_secs_f64() * 1000.,
        ..Default::default()
    };
    trace.host_wait = host_wait(&trace, calculated, entered, due, returned, || {
        Some((Duration::from_secs(3) + (returned - due), returned))
    });
    trace
}

#[cfg(test)]
mod tests {
    use super::super::{Clock, RealClock, TimerTrace};
    use super::*;

    #[test]
    fn one_shot_uses_nanoseconds_and_minimal_coalescing() {
        let e = request(Duration::from_micros(275));
        assert_eq!(e.data(), 275_000);
        assert_eq!(e.filter().unwrap(), EventFilter::EVFILT_TIMER);
        assert!(e.flags().contains(EvFlags::EV_ADD | EvFlags::EV_ONESHOT));
        assert_eq!(
            timer_flags().bits(),
            nix::libc::NOTE_NSECONDS | nix::libc::NOTE_CRITICAL
        );
        assert!(e.fflags().contains(FilterFlag::NOTE_NSECONDS));
    }

    #[test]
    fn equally_late_waits_report_different_delays_before_entry() {
        let t = Instant::now();
        let entered = t + Duration::from_millis(6);
        let due = t + Duration::from_millis(10);
        let returned = t + Duration::from_millis(16);
        let stats = TimerTrace { events: 1, ..Default::default() };
        // Identical entry, deadline and return, but the relative interval
        // was calculated either 6 ms before entry or right at entry.
        let delays = [t, entered].map(|calculated| {
            assert!(calculated < due);
            let wait = host_wait(&stats, calculated, entered, due, returned, || {
                Some((Duration::from_secs(3), returned))
            }).expect("single late event");
            assert_eq!(wait.returned_us - wait.due_us, 6_000);
            assert_eq!(wait.returned_us - wait.entered_us, 10_000);
            serde_json::to_value(wait).unwrap()["arm_delay_us"].as_u64()
        });
        assert_eq!(delays, [Some(6_000), Some(0)]);
    }

    #[test]
    fn early_returns_and_retries_never_sample_uptime() {
        let t = Instant::now();
        let due = t + Duration::from_millis(10);
        let late = due + Duration::from_millis(6);
        let clean = TimerTrace { events: 1, ..Default::default() };
        let watchdog = TimerTrace { timeouts: 1, ..Default::default() };
        for (stats, returned) in [
            (clean, due - Duration::from_micros(1)),
            (watchdog, late),
            (TimerTrace { events: 1, ..watchdog }, late),
            (TimerTrace { interrupts: 1, ..clean }, late),
            (TimerTrace { events: 2, ..clean }, late),
            (TimerTrace { fallback: true, ..clean }, late),
        ] {
            assert!(host_wait(&stats, t, t, due, returned, || panic!("unnecessary clock call")).is_none());
        }
    }

    #[test]
    fn a_wait_report_keeps_entry_deadline_and_return_on_the_same_clock() {
        let t = Instant::now();
        let stats = TimerTrace { events: 1, ..Default::default() };
        let at = |us| t + Duration::from_micros(us);
        let record = |entered: u64, due: u64, end: u64| {
            host_wait(&stats, t, at(entered), at(due), at(end), || Some((Duration::from_secs(3), at(end + 6))))
        };
        assert!(host_wait(&stats, t, t, at(10000), at(10999), || panic!("unnecessary clock call")).is_none());
        assert!(host_wait(&stats, t, t, at(10000), at(11000), || None).is_none());
        let wait = record(0, 10000, 15208).expect("the delayed timer must have a clock reference");
        assert_eq!(wait.returned_us - wait.entered_us, 15208);
        assert_eq!(wait.returned_us - wait.due_us, 5208);
        assert_eq!((wait.returned_us, wait.uncertainty_us), (3_000_000, 7));
        let late_entry = record(10400, 10000, 18000).unwrap();
        assert_eq!(late_entry.entered_us - late_entry.due_us, 400);
        let start = uptime().unwrap().0;
        let end = Instant::now();
        let entered = end - Duration::from_millis(2);
        let stamp = host_wait(&stats, entered, entered, end - Duration::from_millis(1), end, uptime).unwrap();
        assert!((start.as_micros()..=uptime().unwrap().0.as_micros()).contains(&u128::from(stamp.returned_us)));
    }

    #[test]
    fn stale_request_submits_only_the_remaining_nanoseconds() {
        let t = Instant::now();
        let left = Duration::from_nanos(7_081_708);
        for (delay_ns, requested_ns) in [
            (999_999, 7_081_708),
            (1_000_000, 6_081_708),
            (1_213_416, 5_868_292),
            (7_081_707, 1),
        ] {
            let mut change = request(left);
            let entered = t + Duration::from_nanos(delay_ns);
            assert_eq!(refresh_request(&mut change, t, entered, t + left), delay_ns >= 1_000_000);
            assert_eq!(change.data(), requested_ns);
        }
    }

    #[test]
    fn a_partial_preemption_does_not_lengthen_the_relative_request() {
        let timer = Timer::new().expect("test requires a macOS timer queue");
        // Keep synthetic stamps in the past so the uptime anchor follows
        // the simulated return. The test does not time the system call.
        let due = Instant::now() - Duration::from_millis(2);
        let returned = due + super::super::TRACE_LATE;
        let calculated = due - Duration::from_millis(9);
        for delay_ns in [999_999, 1_000_000, 6_000_999] {
            let entered = calculated + Duration::from_nanos(delay_ns);
            let mut stamps = [calculated, entered, returned, returned].into_iter();
            timer.wait_with_clock(due, || stamps.next().expect("extra clock read"));
            assert_eq!(stamps.len(), 0);
            assert_eq!(timer.single_call.get(), Some((entered, returned)));
            let wait = serde_json::to_value(timer.trace.get().host_wait).unwrap();
            let delay = delay_ns / 1000;
            let refreshed = delay >= 1000;
            assert_eq!(wait["arm_delay_us"].as_u64(), Some(if refreshed { 0 } else { delay }));
            assert_eq!(wait.get("refreshed_after_us").and_then(|v| v.as_u64()), refreshed.then_some(delay));
            assert_eq!(wait["returned_us"].as_u64().unwrap() - wait["due_us"].as_u64().unwrap(), 1000);
        }
    }

    #[test]
    fn expired_before_submission_never_arms_a_stale_relative_wait() {
        let timer = Timer::new().expect("test requires a macOS timer queue");
        let t = Instant::now();
        let due = t + Duration::from_micros(5123);
        for entered in [due, t + Duration::from_micros(6282)] {
            timer.single_call.set(Some((t, due)));
            timer.trace.set(simulated_trace(t, t, due, due + Duration::from_millis(1)));
            let mut stamps = [t, entered].into_iter();
            timer.wait_with_clock(due, || stamps.next().expect("stale timer submitted"));
            assert_eq!(stamps.len(), 0);
            assert_eq!(timer.trace.get(), TimerTrace::default());
            assert_eq!(timer.single_call.get(), None);
            assert!(!timer.failed.get());
        }
        // Still one nanosecond left on entry. A wait must be attempted.
        let before = due - Duration::from_nanos(1);
        let mut stamps = [before, before, due, due].into_iter();
        timer.wait_with_clock(due, || stamps.next().unwrap());
        let trace = timer.trace.get();
        assert_eq!(trace.events + trace.interrupts + trace.timeouts, 1);
        assert!(!trace.fallback);

        // An early return followed by an expired retry keeps the first call
        // in the trace without claiming a clean wait through the deadline.
        let mut stamps = [before, before, before, before, due].into_iter();
        timer.wait_with_clock(due, || stamps.next().unwrap());
        let trace = timer.trace.get();
        assert_eq!(stamps.len(), 0);
        assert_eq!(trace.events + trace.interrupts + trace.timeouts, 1);
        assert_eq!(timer.single_call.get(), None);
        assert!(trace.host_wait.is_none());
        assert!(!trace.fallback);
    }

    #[test]
    fn a_deadline_is_never_early_including_after_timer_failure() {
        let clock = RealClock::new(true);
        let timer = clock
            .timer
            .as_ref()
            .expect("test requires a macOS timer queue");
        // A short deadline may expire before submission. Check for a real
        // event across the sequence, including the deliberately long wait.
        let mut saw_wait = false;
        for delay in [0, 750, 2500, 10000, 35000, 750, 0] {
            let due = Instant::now() + Duration::from_micros(delay);
            clock.sleep_until(due);
            assert!(Instant::now() >= due);
            assert!(!timer.failed.get());
            let trace = timer.trace.get();
            saw_wait |= trace.events > 0 || trace.timeouts > 0;
        }
        assert!(saw_wait);
        assert_eq!(timer.trace.get(), TimerTrace::default());
        timer.failed.set(true);
        let due = Instant::now() + Duration::from_millis(1);
        clock.sleep_until(due);
        assert!(timer.trace.get().fallback);
        assert!(Instant::now() >= due);
        assert!(RealClock::new(false).timer.is_none());
    }
}
