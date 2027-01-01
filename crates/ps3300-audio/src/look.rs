//! What a running mode shows of itself, handed from its thread to the window.
//!
//! A [`LookCell`] holds the newest record of one kind. The thread that makes the sound writes it
//! ([`LookWriter`]) and the window reads it ([`LookWatch`]). Nothing is written while no watch is
//! open. A write takes no memory and never waits: one that meets a reader is left out, and the next
//! is a hundredth of a second away.
//!
//! A record goes with whatever made it. It is dropped when its writer is, however the run ended, and
//! one older than [`STALE_AFTER`] is not given, so a run that waits for an input shows nothing rather
//! than its last moment. A watch opened later starts with nothing.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A record this old is of a moment that has passed.
pub const STALE_AFTER: Duration = Duration::from_millis(250);

/// The newest record of one kind, or none.
#[derive(Debug)]
pub struct LookCell<T> {
    watches: AtomicUsize,
    newest: Mutex<Option<(T, Instant)>>,
}

impl<T: Copy> Default for LookCell<T> {
    fn default() -> Self {
        let cell = Self { watches: AtomicUsize::new(0), newest: Mutex::new(None) };
        // Some systems' locks take their memory at the first use, which is not to be the writer's.
        cell.set(None);
        cell
    }
}

impl<T: Copy> LookCell<T> {
    fn lock(&self) -> MutexGuard<'_, Option<(T, Instant)>> {
        self.newest.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, to: Option<(T, Instant)>) {
        *self.lock() = to;
    }

    /// Read the records from now until the result is dropped.
    pub fn watch(self: &Arc<Self>) -> LookWatch<T> {
        if self.watches.fetch_add(1, Ordering::SeqCst) == 0 {
            self.set(None);
        }
        LookWatch(self.clone())
    }

    /// Write the records of one run.
    pub fn writer(self: &Arc<Self>) -> LookWriter<T> {
        LookWriter(self.clone())
    }
}

/// The reading end.
#[derive(Debug)]
pub struct LookWatch<T: Copy>(Arc<LookCell<T>>);

impl<T: Copy> LookWatch<T> {
    /// The newest record; none before the first, after its run or once it is stale.
    pub fn read(&self) -> Option<T> {
        self.read_at(Instant::now())
    }

    fn read_at(&self, now: Instant) -> Option<T> {
        let newest = *self.0.lock();
        newest.filter(|(_, at)| now.saturating_duration_since(*at) < STALE_AFTER).map(|(look, _)| look)
    }
}

impl<T: Copy> Drop for LookWatch<T> {
    fn drop(&mut self) {
        self.0.watches.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The writing end, held for as long as the run it tells of.
#[derive(Debug)]
pub struct LookWriter<T: Copy>(Arc<LookCell<T>>);

impl<T: Copy> LookWriter<T> {
    /// Put what `look` makes in place of the record before. `look` is not called while no watch is
    /// open; none from it means there is nothing to show now.
    pub fn write(&self, look: impl FnOnce() -> Option<T>) {
        if self.0.watches.load(Ordering::SeqCst) == 0 {
            return;
        }
        let new = look().map(|look| (look, Instant::now()));
        if let Ok(mut newest) = self.0.newest.try_lock() {
            *newest = new;
        }
    }
}

impl<T: Copy> Drop for LookWriter<T> {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record is made only while someone watches, and a watch opened later does not find the last
    /// one's.
    #[test]
    fn nothing_is_made_while_no_one_watches() {
        let cell = Arc::new(LookCell::default());
        let writer = cell.writer();
        let made = std::cell::Cell::new(0);
        let write = |x: i32| {
            writer.write(|| {
                made.set(made.get() + 1);
                Some(x)
            })
        };
        write(1);
        let (one, two) = (cell.watch(), cell.watch());
        assert_eq!((made.get(), one.read()), (0, None));
        write(2);
        assert_eq!((one.read(), two.read()), (Some(2), Some(2)));
        drop(one);
        write(3);
        assert_eq!((made.get(), two.read()), (2, Some(3)));
        drop(two);
        write(4);
        assert_eq!((made.get(), cell.watch().read()), (2, None));
    }

    /// A writer that meets a reader goes on at once, and what stood there stands.
    #[test]
    fn a_write_does_not_wait_for_a_reader() {
        let cell = Arc::new(LookCell::default());
        let (watch, writer) = (cell.watch(), cell.writer());
        writer.write(|| Some(1));
        let (done, wait) = std::sync::mpsc::channel();
        let reading = cell.lock();
        std::thread::scope(|s| {
            s.spawn(|| {
                writer.write(|| Some(2));
                done.send(()).unwrap();
            });
            let went_on = wait.recv_timeout(Duration::from_secs(10)).is_ok();
            drop(reading);
            assert!(went_on, "the writer waits for the reader");
        });
        assert_eq!(watch.read(), Some(1));
        writer.write(|| Some(3));
        assert_eq!(watch.read(), Some(3));
    }

    /// A record is gone with its run, a panic in it included, when there is nothing to show, and
    /// when it is stale.
    #[test]
    fn a_record_does_not_outlive_its_moment() {
        let cell = Arc::new(LookCell::default());
        let watch = cell.watch();
        let writer = cell.writer();
        writer.write(|| Some(1));
        assert_eq!(watch.read_at(Instant::now() + STALE_AFTER), None, "stale");
        writer.write(|| Some(2));
        writer.write(|| None);
        assert_eq!(watch.read(), None, "nothing to show");
        writer.write(|| Some(3));
        assert_eq!(watch.read(), Some(3));
        let run = std::thread::spawn(move || {
            let _writer = writer;
            panic!("a run that fails, as the test asks");
        });
        assert!(run.join().is_err());
        assert_eq!(watch.read(), None, "its run is over");
    }
}
