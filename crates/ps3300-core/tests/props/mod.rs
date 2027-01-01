//! The proptest settings every parser property test in this workspace runs under, and a runner
//! that fails a case that hangs. `proptest` is a dev-dependency only.
//!
//! - Cases: `PS3300_PROP_CASES` when set, else the count the test names.
//! - Seed: `PS3300_PROP_SEED` when set (decimal, hex with `0x`, or `random` for a new seed each
//!   run), else the seed the test names, so the gate runs the same cases every time. A failure
//!   prints the seed it ran with. `scripts/props-overnight.sh` runs every property with a random
//!   seed and many cases.
//! - Failures: proptest shrinks a failing case to the smallest input it can find, and saves the
//!   case's seed in `tests/proptest-regressions/<test file>.txt` of the crate the test is in.
//!   Every later run replays the seeds in that file before it draws new cases. Commit the file.
//!
//! The SysEx and manifest tests in the other crates include this file by path, so their
//! regressions land in their own crate's `tests/proptest-regressions/`.

// Each test file uses a different part of this module.
#![allow(dead_code)]

use std::fmt::Debug;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, FileFailurePersistence, RngAlgorithm, RngSeed, TestCaseError, TestRunner};

/// One property: its name in failure messages, the test file it lives in (`file!()`), and the
/// cases and seed the gate runs.
#[derive(Debug, Clone, Copy)]
pub struct Prop {
    pub name: &'static str,
    pub file: &'static str,
    pub seed: u64,
    pub cases: u32,
}

impl Prop {
    /// `cases` and `seed` are the gate's; `PS3300_PROP_CASES` and `PS3300_PROP_SEED` override them.
    pub fn new(file: &'static str, name: &'static str, seed: u64, cases: u32) -> Self {
        Prop { name, file, seed: self::seed(seed), cases: self::cases(cases) }
    }

    /// The regressions file for this property's test file.
    pub fn regressions(&self) -> String {
        let stem = Path::new(self.file).file_stem().and_then(|s| s.to_str()).unwrap_or("props");
        format!("{}/tests/proptest-regressions/{stem}.txt", env!("CARGO_MANIFEST_DIR"))
    }

    /// The runner's settings: the cases, the seed and the regressions file; every other field
    /// is proptest's default (which reads the `PROPTEST_*` variables, such as
    /// `PROPTEST_MAX_SHRINK_ITERS`).
    pub fn config(&self) -> Config {
        // proptest keeps the path for the run's life; one small string per property run.
        let path: &'static str = Box::leak(self.regressions().into_boxed_str());
        Config {
            cases: self.cases,
            rng_algorithm: RngAlgorithm::XorShift,
            rng_seed: RngSeed::Fixed(self.seed),
            failure_persistence: Some(Box::new(FileFailurePersistence::Direct(path))),
            source_file: Some(self.file),
            ..Config::default()
        }
    }

    fn failed(&self, why: &str) -> String {
        self.report(why, &format!("the failing case's seed is saved in {}", self.regressions()))
    }

    /// [`Prop::failed`] for a run that never returned to proptest, so nothing was saved: a case
    /// that hangs, a draw that hangs, a runner thread that ended.
    fn unsaved(&self, why: &str) -> String {
        self.report(why, &format!("nothing is saved; a case that hangs here may be one {} replays first", self.regressions()))
    }

    fn report(&self, why: &str, kept: &str) -> String {
        format!("{}: {why}\nseed {:#x}, {} cases (PS3300_PROP_SEED={:#x} draws them again); {kept}", self.name, self.seed, self.cases, self.seed)
    }

    /// The first value `strategy` draws from this property's seed: a fixed input that is drawn,
    /// not written out, such as a random program image for an exhaustive test.
    pub fn draw<S: Strategy>(&self, strategy: &S) -> S::Value {
        let mut runner = TestRunner::new(self.config());
        strategy.new_tree(&mut runner).unwrap_or_else(|e| panic!("{}: the strategy drew nothing: {e}", self.name)).current()
    }
}

/// Cases per property: `PS3300_PROP_CASES` when set, else `default`.
pub fn cases(default: u32) -> u32 {
    std::env::var("PS3300_PROP_CASES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// The seed: `PS3300_PROP_SEED` (decimal, hex with `0x`, or `random`) when set, else `default`.
pub fn seed(default: u64) -> u64 {
    let Ok(v) = std::env::var("PS3300_PROP_SEED") else { return default };
    let v = v.trim();
    if v == "random" {
        return std::collections::hash_map::RandomState::new().build_hasher().finish();
    }
    match v.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => v.parse().ok(),
    }
    .unwrap_or(default)
}

/// Run `prop` on `p.cases` inputs from `strategy`. A case that returns an error or panics is
/// shrunk and fails the test with the smallest input found, the seed and the regressions file.
pub fn check<S: Strategy>(p: Prop, strategy: S, prop: impl Fn(&S::Value) -> Result<(), String>) {
    let mut runner = TestRunner::new(p.config());
    if let Err(e) = runner.run(&strategy, |v| prop(&v).map_err(TestCaseError::fail)) {
        panic!("{}", p.failed(&e.to_string()));
    }
}

/// What the worker of [`check_in_time`] tells the test thread.
enum Event<T> {
    Started(T),
    Ended,
    Done(Result<(), String>),
}

/// [`check`], with every case, shrinking included, given `limit` to return. The runner works on a
/// thread of its own (the strategy is made there by `make`); a case still running at its limit
/// fails the test as a hang with its input, and is left spinning on that thread until the test
/// binary exits. A hang is not shrunk, and not saved to the regressions file (the runner never
/// returns to save it): the input shown is the one that hung. The printed seed draws it again,
/// unless the case came from a seed in the regressions file, which replays first at every seed.
pub fn check_in_time<S, M, P>(p: Prop, limit: Duration, make: M, prop: P)
where
    S: Strategy,
    S::Value: Clone + Send + 'static,
    M: FnOnce() -> S + Send + 'static,
    P: Fn(&S::Value) -> Result<(), String> + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<Event<S::Value>>();
    std::thread::spawn(move || {
        let strategy = make();
        let mut runner = TestRunner::new(p.config());
        let result = runner.run(&strategy, |v| {
            let _ = tx.send(Event::Started(v.clone()));
            let r = prop(&v);
            let _ = tx.send(Event::Ended);
            r.map_err(TestCaseError::fail)
        });
        let _ = tx.send(Event::Done(result.map_err(|e| e.to_string())));
    });
    let mut running = None;
    loop {
        match rx.recv_timeout(limit) {
            Ok(Event::Started(v)) => running = Some(v),
            Ok(Event::Ended) => running = None,
            Ok(Event::Done(Ok(()))) => return,
            Ok(Event::Done(Err(why))) => panic!("{}", p.failed(&why)),
            Err(RecvTimeoutError::Timeout) => match running {
                Some(v) => panic!("{}", p.unsaved(&format!("no answer in {limit:?}: it hangs\ninput: {v:?}"))),
                None => panic!("{}", p.unsaved(&format!("drawing a case took longer than {limit:?}"))),
            },
            Err(RecvTimeoutError::Disconnected) => panic!("{}", p.unsaved("the runner's thread ended without an answer")),
        }
    }
}

/// `f`'s answer when it comes within `limit`, else `None` (and `f` is left running).
pub fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).ok()
}

/// A value of a random bit length up to `max_bits` (at most 63), so small and huge values come
/// up alike. Shrinks toward fewer bits and smaller values.
pub fn wide(max_bits: u32) -> impl Strategy<Value = u64> + Clone {
    (0..=max_bits.min(63)).prop_flat_map(|bits| 0..(1u64 << bits))
}

/// Printable ASCII from `lo` to `0x7E`, up to `max` characters.
pub fn ascii(lo: u8, max: usize) -> impl Strategy<Value = String> + Clone {
    proptest::collection::vec(lo..=0x7Eu8, 0..=max).prop_map(|b| b.into_iter().map(char::from).collect())
}

/// A uniform draw in `[0, 1)`, which shrinks toward 0.
pub fn unit() -> std::ops::Range<f64> {
    0.0..1.0
}

/// Print a value the way a failure shows it; for tests that build their own messages.
pub fn shown<T: Debug>(v: &T) -> String {
    format!("{v:?}")
}
