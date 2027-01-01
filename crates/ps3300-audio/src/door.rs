//! One call to the system's audio at a time, and none waited for without end.
//!
//! CoreAudio can stop answering: on 2026-12-23 listing the devices took about an hour, in this
//! program and in another beside it, and each caller hung with it. Every listing and every opening
//! of a device goes through one [`Door`]. It lets one call in at a time, on a thread the caller can
//! leave behind, and a caller waits at most [`Door::patience`] for its turn and as long again for
//! the answer. While a call that has overstayed is still inside, every other is refused at once and
//! starts no thread. So a hang costs one call's threads however often the program looks.
//!
//! What ends a turn: the call returns, whenever that is, or its thread panics ([`Turn`] is a drop
//! guard). A call that never returns keeps its turn until the program ends, which does not wait
//! for it. An answer that comes after its caller left is dropped, and a stream in it closes.
//!
//! Audio that answers, always late, is not hung. So the patience follows how long the last calls
//! took: after one that overstayed and did return, the next callers wait up to [`ROOM`] times as
//! long, [`MOST`] times the usual patience at most, and each quick call halves that again. Without
//! this no device of a Mac that takes 6 s to list them would ever open.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// How long a call to the system's audio may take before its caller goes on without it, when the
/// calls before it were quick. A listing takes about 50 ms, and a change of a device's sample rate
/// up to 1 s (cpal's own limit).
pub const PATIENCE: Duration = Duration::from_secs(5);
/// How many times as long as the last slow call the next may take: opening an input lists the
/// devices more than once.
const ROOM: u32 = 4;
/// The longest a caller waits, in times the usual patience: 30 s for [`PATIENCE`].
const MOST: u32 = 6;

/// The one way in to calls that can hang.
pub struct Door {
    /// The usual patience.
    patience: Duration,
    inside: Mutex<Inside>,
    left: Condvar,
}

struct Inside {
    /// The call inside: what it does, and since when.
    call: Option<(&'static str, Instant)>,
    /// How long the last calls took: the last one, or half of what this was before it.
    slow: Duration,
}

/// A call's turn, over when this is dropped.
pub struct Turn(Arc<Door>);

impl Drop for Turn {
    fn drop(&mut self) {
        let mut inside = self.0.look();
        let took = inside.call.take().map_or(Duration::ZERO, |(_, since)| since.elapsed());
        inside.slow = took.min(self.0.patience * MOST).max(inside.slow / 2);
        drop(inside);
        self.0.left.notify_all();
    }
}

impl Door {
    pub fn new(patience: Duration) -> Arc<Self> {
        Arc::new(Self { patience, inside: Mutex::new(Inside { call: None, slow: Duration::ZERO }), left: Condvar::new() })
    }

    /// The door to this machine's audio.
    pub fn system() -> Arc<Self> {
        static SYSTEM: OnceLock<Arc<Door>> = OnceLock::new();
        SYSTEM.get_or_init(|| Self::new(PATIENCE)).clone()
    }

    /// How long a caller waits now.
    pub fn patience(&self) -> Duration {
        self.allowed(&self.look())
    }

    fn allowed(&self, inside: &Inside) -> Duration {
        (inside.slow * ROOM).clamp(self.patience, self.patience * MOST)
    }

    fn look(&self) -> MutexGuard<'_, Inside> {
        self.inside.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn says(what: &str, since: Instant) -> String {
        let s = since.elapsed().as_secs();
        let long = if s < 120 { format!("{s} s") } else { format!("{} min", s / 60) };
        format!("macOS has not answered for {long} ({what})")
    }

    /// That the call inside has overstayed, in words, while it has.
    pub fn stuck(&self) -> Option<String> {
        let inside = self.look();
        let patience = self.allowed(&inside);
        inside.call.filter(|(_, since)| since.elapsed() >= patience).map(|(what, since)| Self::says(what, since))
    }

    /// A turn for a call that does `what`. Err at once while the call inside has overstayed, and
    /// after [`Door::patience`] at the latest.
    pub fn enter(self: &Arc<Self>, what: &'static str) -> Result<Turn, String> {
        let asked = Instant::now();
        let mut inside = self.look();
        loop {
            let Some((other, since)) = inside.call else {
                inside.call = Some((what, Instant::now()));
                return Ok(Turn(self.clone()));
            };
            let patience = self.allowed(&inside);
            let left = patience.saturating_sub(since.elapsed()).min(patience.saturating_sub(asked.elapsed()));
            if left.is_zero() {
                return Err(Self::says(other, since));
            }
            inside = self.left.wait_timeout(inside, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// `call`'s answer, from a thread of its own, or why there is none in time.
    pub fn ask<T: Send + 'static>(self: &Arc<Self>, what: &'static str, call: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
        let turn = self.enter(what)?;
        let (asked, patience) = (Instant::now(), self.patience());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("ps3300-audio-ask".into())
            .spawn(move || {
                let answer = call();
                drop(turn);
                let _ = tx.send(answer);
            })
            .map_err(|e| format!("no thread to ask macOS on ({e})"))?;
        rx.recv_timeout(patience).map_err(|_| Self::says(what, asked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    /// A call that hangs costs one thread: its caller goes on after the patience, every later one is
    /// refused at once with the hung call's name and starts nothing, and the first call after it
    /// returns is answered. Seen failing with `ask` taking no turn: nothing said the call hung.
    #[test]
    fn a_hung_call_holds_up_one_thread_and_no_later_caller() {
        let door = Door::new(Duration::from_millis(50));
        let started = Arc::new(AtomicUsize::new(0));
        let (release, held) = mpsc::channel::<()>();
        let n = started.clone();
        let hung = door.ask("listing the inputs", move || {
            n.fetch_add(1, Ordering::SeqCst);
            let _ = held.recv();
        });
        assert!(hung.unwrap_err().contains("listing the inputs"));
        assert!(door.stuck().is_some_and(|w| w.contains("has not answered")));
        for _ in 0..50 {
            let n = started.clone();
            let why = door.ask("opening an input", move || n.fetch_add(1, Ordering::SeqCst)).unwrap_err();
            assert!(why.contains("listing the inputs"), "the refusal names the call that hangs: {why}");
        }
        assert_eq!(started.load(Ordering::SeqCst), 1, "no later call was started");
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while door.stuck().is_some() {
            assert!(Instant::now() < until, "the turn ends when the call returns");
            std::thread::sleep(Duration::from_millis(1));
        }
        let roomy = Door::new(Duration::from_secs(20));
        assert_eq!(roomy.ask("listing the inputs", || 7), Ok(7));
        assert_eq!(roomy.ask("listing the inputs", || 8), Ok(8), "the turn is over before the answer is given");
    }

    /// Calls that always answer, later than the usual patience, are waited for once one of them has
    /// come back, up to the most; quick calls bring the usual patience back. Seen failing with the
    /// patience fixed: no call was ever answered.
    #[test]
    fn calls_that_always_answer_late_are_waited_for() {
        let door = Door::new(Duration::from_millis(50));
        let slow = || std::thread::sleep(Duration::from_millis(80));
        let until = Instant::now() + Duration::from_secs(20);
        while door.ask("listing the inputs", slow).is_err() {
            assert!(Instant::now() < until, "a later one is answered");
        }
        assert_eq!(door.patience(), Duration::from_millis(300), "80 ms and room, up to the most");
        while door.patience() > Duration::from_millis(50) {
            assert!(Instant::now() < until, "quick calls bring the usual patience back");
            drop(door.enter("listing the inputs").unwrap());
        }
    }

    /// A call whose thread panics gives its turn back. Seen failing with the turn given back only
    /// after an answer: the next call was refused.
    #[test]
    fn a_call_that_panics_ends_its_turn() {
        let door = Door::new(Duration::from_secs(20));
        assert!(door.ask("listing the inputs", || -> u8 { panic!("planted") }).is_err());
        assert_eq!(door.ask("listing the inputs", || 3), Ok(3));
    }
}
