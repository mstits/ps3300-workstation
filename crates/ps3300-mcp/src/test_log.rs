//! Log lines a test can read: a `tracing` subscriber for the calling thread only, which keeps
//! each event as one line, "LEVEL message field=value ...". Events on other threads (a blocking
//! task, the MIDI worker) are not kept.

use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::{DefaultGuard, Interest};
use tracing::{Event, Metadata, Subscriber};

/// The lines logged on this thread while the guard lives.
#[derive(Clone)]
pub struct Lines {
    kept: Arc<Mutex<Vec<String>>>,
    /// The second dispatch, held only to stay registered (see `capture`).
    _beside: tracing::Dispatch,
}

impl Lines {
    pub fn all(&self) -> Vec<String> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The lines that contain every one of `parts`.
    pub fn with(&self, parts: &[&str]) -> Vec<String> {
        self.all().into_iter().filter(|l| parts.iter().all(|p| l.contains(p))).collect()
    }
}

/// Keep this thread's log lines until the guard is dropped.
///
/// It holds a second dispatch registered beside its own. With one dispatch registered, tracing
/// (tracing-core 0.1.36, `Rebuilder::JustOne`) takes a new callsite's interest from the default of
/// whichever thread meets the callsite first, so a parallel test's thread with no subscriber turns
/// the callsite off for this thread too and the line is never built. With two registered, every
/// registered dispatch is asked, this one among them.
pub fn capture() -> (Lines, DefaultGuard) {
    let beside = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let lines = Lines { kept: Arc::default(), _beside: beside };
    let guard = tracing::subscriber::set_default(Keep(lines.clone()));
    (lines, guard)
}

struct Keep(Lines);

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.push_str(&format!(" {value:?}"));
        } else {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(&format!(" {value}"));
        } else {
            self.0.push_str(&format!(" {}={value}", field.name()));
        }
    }
}

impl Subscriber for Keep {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::always()
    }

    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut text = Text(event.metadata().level().to_string());
        event.record(&mut text);
        self.0.kept.lock().unwrap_or_else(|e| e.into_inner()).push(text.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

mod tests {
    /// A line whose callsite another thread met first, with no subscriber of its own, is still
    /// kept: the gap is between `capture` and this thread's first pass through the callsite, and
    /// the spawned thread is driven into it by hand. Seen failing, run alone, with the second
    /// dispatch left unregistered (`Dispatch::none`): 0 lines kept where 1 was expected. Beside
    /// other tests another capture may be registered at that moment, which hides the failure, so
    /// the switched-off run is the one of this test alone.
    #[test]
    fn a_line_another_thread_met_first_is_still_kept() {
        fn line() {
            tracing::warn!("met first on another thread");
        }
        let (lines, _guard) = super::capture();
        std::thread::spawn(line).join().unwrap();
        line();
        assert_eq!(lines.with(&["WARN", "met first on another thread"]).len(), 1, "{:?}", lines.all());
    }
}
