//! A revocable capability for sound-producing calls. Installed only while polling
//! a job, so a task migrating to a different executor thread keeps its owner.
use crate::Engine;
use std::{
    cell::RefCell,
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// What [`Operation::check`] says of a call whose connection has been replaced.
pub const CONNECTION_CHANGED: &str = "The connection changed. Start a new run.";

#[derive(Debug, Clone)]
pub struct Operation(Arc<State>);
#[derive(Debug)]
struct State {
    revoked: AtomicBool,
    reason: std::sync::OnceLock<String>,
    route: std::sync::OnceLock<u64>,
    panics: AtomicU64,
}
thread_local! {
    static CURRENT: RefCell<Option<Operation>> = const { RefCell::new(None) };
}

impl Operation {
    pub fn new(panics: u64) -> Self {
        Self(Arc::new(State {
            revoked: AtomicBool::new(false),
            reason: Default::default(),
            route: Default::default(),
            panics: AtomicU64::new(panics),
        }))
    }

    /// Pin this operation once. The worker checks it again on dequeue.
    pub fn bind_route(&self, route: u64) {
        if *self.0.route.get_or_init(|| route) != route {
            self.stop_with_reason("The connection changed.");
        }
    }
    pub fn revoke(&self) {
        self.0.revoked.store(true, Ordering::Release);
    }
    /// Publish the window's reason before another thread can observe revocation.
    pub fn stop_with_reason(&self, why: &str) {
        let _ = self.0.reason.set(why.to_owned());
        self.revoke();
    }
    pub fn current() -> Option<Self> {
        CURRENT.with(|op| op.borrow().clone())
    }
    pub fn check(engine: &Engine) -> Result<(), String> {
        if let Some(op) = Self::current().filter(|op| !op.valid(engine)) {
            if op
                .0
                .route
                .get()
                .is_some_and(|r| *r != engine.route_generation())
            {
                return Err(CONNECTION_CHANGED.into());
            }
            Err(op.0.reason.get().cloned().unwrap_or_else(|| {
                "Stopped by PANIC or cancellation. No new action was started.".into()
            }))
        } else {
            Ok(())
        }
    }

    /// Lock-free check for worker and audio gates. A cancelled job must
    /// lose its output even before its next controller tick.
    pub fn valid(&self, engine: &Engine) -> bool {
        self.0.panics.load(Ordering::Acquire) == engine.panic_count()
            && self
                .0
                .route
                .get()
                .is_none_or(|r| *r == engine.route_generation())
            && !self.0.revoked.load(Ordering::Acquire)
    }

    /// Only for a verified, operation-owned stop (clipping guard or replay).
    /// A second PANIC or explicit cancellation cannot be absorbed.
    pub fn resume_after_own_stop(engine: &Engine, before: u64) -> bool {
        let Some(op) = Self::current() else {
            return true;
        };
        let after = before + 1;
        engine.panic_count() == after
            && op
                .0
                .panics
                .compare_exchange(before, after, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            && op.valid(engine)
    }

    pub fn enter<T>(op: Option<Self>, f: impl FnOnce() -> T) -> T {
        struct Restore(Option<Operation>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.set(self.0.take());
            }
        }
        let _restore = Restore(CURRENT.replace(op));
        f()
    }

    pub async fn scope<T>(op: Option<Self>, future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        std::future::poll_fn(|cx| Self::enter(op.clone(), || future.as_mut().poll(cx))).await
    }
}
