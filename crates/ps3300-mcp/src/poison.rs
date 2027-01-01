//! Locks that a panicking thread left poisoned.
//!
//! A `Mutex` whose holder panicked is poisoned: what it guards may be half changed (a list half
//! edited, a session half set up). This crate goes on with the data rather than fail every later
//! call, and [`lock`] says so in the log the first time each lock is found poisoned, naming it,
//! so the half-applied change leaves a record. Later recoveries of the same lock are quiet: one
//! panic poisons a lock for good, and every later call would repeat the line.

use std::sync::{LockResult, Mutex, MutexGuard};

/// Lock names already reported, so each is reported once per process.
static REPORTED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// The guard of `mutex`, poisoned or not. `what` names the lock in the warning.
pub fn lock<'a, T>(mutex: &'a Mutex<T>, what: &'static str) -> MutexGuard<'a, T> {
    recover(mutex.lock(), what)
}

/// The guard inside `result`, poisoned or not. The first time `what` is found poisoned the log
/// says so.
pub fn recover<G>(result: LockResult<G>, what: &'static str) -> G {
    match result {
        Ok(guard) => guard,
        Err(poisoned) => {
            if first_report(what) {
                tracing::warn!(
                    "the {what} lock was poisoned: a thread panicked while it held it, so what it guards may be half \
                     changed. Going on with it; this is said once per lock"
                );
            }
            poisoned.into_inner()
        }
    }
}

/// True the first time `what` is reported. `REPORTED` is held only to push a name, never across
/// a call that could panic, so it is never poisoned itself; if it were, the report still goes out.
fn first_report(what: &'static str) -> bool {
    let mut reported = REPORTED.lock().unwrap_or_else(|e| e.into_inner());
    if reported.contains(&what) {
        return false;
    }
    reported.push(what);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A poisoned lock is recovered with its data, and the first recovery logs a warning that
    /// names the lock; the second is quiet. Seen failing with the warning switched off: no line
    /// named the lock.
    #[test]
    fn a_poisoned_lock_is_recovered_with_one_warning_naming_it() {
        let m = Arc::new(Mutex::new(vec![1, 2]));
        let held = m.clone();
        let _ = std::thread::spawn(move || {
            let mut v = held.lock().unwrap();
            v.push(3);
            panic!("half way through an edit");
        })
        .join();
        assert!(m.is_poisoned());
        let (lines, _guard) = crate::test_log::capture();
        assert_eq!(*lock(&m, "poison test list"), [1, 2, 3], "the data comes back as the panic left it");
        assert_eq!(lock(&m, "poison test list").len(), 3);
        let warned = lines.with(&["WARN", "poison test list", "poisoned"]);
        assert_eq!(warned.len(), 1, "one warning for two recoveries: {:?}", lines.all());
        let clean = Mutex::new(0);
        assert_eq!(*lock(&clean, "poison test clean lock"), 0);
        assert!(lines.with(&["poison test clean lock"]).is_empty(), "a lock that is not poisoned logs nothing");
    }
}
