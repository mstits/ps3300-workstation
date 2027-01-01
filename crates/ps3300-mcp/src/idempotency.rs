//! Idempotency keys, so a retried tool call never runs twice.
//!
//! The stdio bridge gives every tool call a key in the request's `_meta`
//! (`ps3300/idempotency_key`) and sends the same key on every retry of that
//! call. The server runs a keyed call once, in its own task so a dropped
//! connection cannot cancel it halfway, and keeps the result for
//! [`KEY_TTL`]. A call that arrives with a key already seen waits for the
//! first one and returns its result instead of running again. A call without
//! a key runs as it always did, in the caller's task, so a client that cancels
//! it drops it.
//!
//! A call that panics is answered with an error either way. rmcp runs each
//! request in a task of its own and sends nothing when that task panics, so
//! the client would wait for an answer that never comes: a keyed call's own
//! task ending without a result is that error, and an unkeyed call's panic is
//! caught where it runs and logged with the tool's name.
//!
//! A key belongs to one tool and one set of arguments. The same key sent
//! with another tool or other arguments is refused, not answered with the
//! first call's result: a changed call needs a new key. At most [`MAX_KEYS`]
//! keys are held; past that the oldest finished one is dropped, and a new
//! keyed call is refused while all of them are still running.

use std::collections::HashMap;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rmcp::model::{CallToolRequestParams, JsonObject, RequestMetaObject};
use serde_json::Value;
use tokio::sync::watch;

/// The `_meta` field carrying the key.
pub const META_KEY: &str = "ps3300/idempotency_key";
/// How long a key is remembered, counted from the call's end, so a call that
/// ran longer than this still answers a retry. One still running is remembered
/// however long it takes.
pub const KEY_TTL: Duration = Duration::from_secs(600);
/// Most keys held at once, finished or running. Each finished key holds its
/// whole result, so this bounds the memory the cache can take.
pub const MAX_KEYS: usize = 256;
/// Longest key kept as it was sent. A longer one is kept as its length and two
/// hashes of it, the same for the same key, so it still guards its call.
const MAX_KEY_LEN: usize = 128;

/// The key in a request's `_meta`, if it carries one: a string, or a number read
/// as its text. An empty string is no key, and neither is any other value; the
/// call then runs unkeyed, and a warning in the log says so.
pub fn key_of(meta: &RequestMetaObject) -> Option<String> {
    let key = match meta.get(META_KEY)? {
        Value::String(k) if k.len() > MAX_KEY_LEN => {
            let half = |salt: u64| {
                let mut h = std::hash::DefaultHasher::new();
                h.write_u64(salt);
                h.write(k.as_bytes());
                h.finish()
            };
            format!("long-{}-{:016x}{:016x}", k.len(), half(1), half(2))
        }
        Value::String(k) => k.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    if key.is_empty() {
        tracing::warn!("{META_KEY} is not a key (a string or a number, not empty), so the call runs without one and a retry runs again");
        return None;
    }
    Some(key)
}

/// Put `key` in `meta`, replacing any key already there.
pub fn set_key(meta: &mut RequestMetaObject, key: &str) {
    meta.insert(META_KEY.to_string(), Value::String(key.to_string()));
}

/// Put `key` in a tool call's `_meta`.
pub fn attach(request: &mut CallToolRequestParams, key: &str) {
    set_key(request.meta.get_or_insert_with(RequestMetaObject::new), key);
}

/// A fresh key: 32 hex digits from a randomly seeded hasher, the clock, the
/// process id and a counter.
pub fn new_key() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = crate::clock::unix_ns();
    let half = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        h.write_u64(n);
        h.finish()
    };
    format!("{:016x}{:016x}", half(1), half(2))
}

/// A fingerprint of a call's arguments, the same for the same JSON whatever
/// the order of object keys. Compared, never stored outside this process.
pub fn fingerprint(arguments: Option<&JsonObject>) -> u64 {
    fn string(s: &str, h: &mut impl Hasher) {
        h.write_usize(s.len());
        h.write(s.as_bytes());
    }
    fn value(v: &Value, h: &mut impl Hasher) {
        match v {
            Value::Null => h.write_u8(0),
            Value::Bool(b) => h.write_u8(if *b { 2 } else { 1 }),
            Value::Number(n) => {
                h.write_u8(3);
                string(&n.to_string(), h);
            }
            Value::String(s) => {
                h.write_u8(4);
                string(s, h);
            }
            Value::Array(items) => {
                h.write_u8(5);
                h.write_usize(items.len());
                items.iter().for_each(|x| value(x, h));
            }
            Value::Object(map) => {
                h.write_u8(6);
                object(map, h);
            }
        }
    }
    fn object(map: &JsonObject, h: &mut impl Hasher) {
        let mut fields: Vec<(&String, &Value)> = map.iter().collect();
        fields.sort_by_key(|(k, _)| *k);
        h.write_usize(fields.len());
        for (k, v) in fields {
            string(k, h);
            value(v, h);
        }
    }
    let mut h = std::hash::DefaultHasher::new();
    match arguments {
        None => h.write_u8(0),
        Some(map) => object(map, &mut h),
    }
    h.finish()
}

struct Entry<T> {
    tool: String,
    arguments: u64,
    started: Instant,
    /// When its call returned, set before the result is there to read.
    returned: Arc<OnceLock<Instant>>,
    result: watch::Receiver<Option<T>>,
}

impl<T> Entry<T> {
    /// When its key's time to live is counted from: the call's end, or its start for one that
    /// panicked and so never returned.
    fn counted_from(&self) -> Instant {
        self.returned.get().copied().unwrap_or(self.started)
    }

    fn running(&self) -> bool {
        self.result.borrow().is_none() && self.result.has_changed().is_ok()
    }
}

/// Keyed calls in flight or finished, shared by every session of a server.
pub struct IdempotencyCache<T> {
    entries: Mutex<HashMap<String, Entry<T>>>,
    ttl: Duration,
    max_keys: usize,
}

impl<T: Clone + Send + Sync + 'static> IdempotencyCache<T> {
    pub fn new(ttl: Duration) -> Self {
        Self::with_limit(ttl, MAX_KEYS)
    }

    /// A cache holding at most `max_keys` keys (tests use a small one).
    pub fn with_limit(ttl: Duration, max_keys: usize) -> Self {
        Self { entries: Mutex::new(HashMap::new()), ttl, max_keys: max_keys.max(1) }
    }

    /// Run `call` once per key. With no key it runs here and now, every
    /// time. With a key seen before, `call` is dropped unpolled and the first
    /// call's result comes back, after waiting for it if it is still running.
    /// The same key for a different tool, or for the same tool with other
    /// arguments (`arguments` is their [`fingerprint`]), is refused.
    pub async fn run<F>(&self, key: Option<&str>, tool: &str, arguments: u64, call: F) -> Result<T, String>
    where
        F: Future<Output = T> + Send + 'static,
    {
        let Some(key) = key else { return caught(tool, call).await };
        let mut result = {
            let mut entries = crate::poison::lock(&self.entries, "idempotency keys");
            let ttl = self.ttl;
            // Finished entries expire; one still running is kept however old.
            entries.retain(|_, e| e.running() || e.counted_from().elapsed() < ttl);
            match entries.get(key) {
                Some(e) if e.tool != tool => {
                    return Err(format!(
                        "idempotency key {key} already belongs to a {} call; a {tool} call needs its own key",
                        e.tool
                    ));
                }
                Some(e) if e.arguments != arguments => {
                    return Err(format!(
                        "idempotency key {key} was already used for a {tool} call with other arguments, so this call was \
                         not run; a changed call needs a new key"
                    ));
                }
                Some(e) => e.result.clone(),
                None => {
                    if entries.len() >= self.max_keys {
                        let oldest_finished =
                            entries.iter().filter(|(_, e)| !e.running()).min_by_key(|(_, e)| e.counted_from()).map(|(k, _)| k.clone());
                        match oldest_finished {
                            Some(k) => {
                                entries.remove(&k);
                            }
                            None => {
                                return Err(format!(
                                    "{} keyed calls are still running, the most this server holds; {tool} was not run. \
                                     Call again once one has finished",
                                    entries.len()
                                ));
                            }
                        }
                    }
                    let (tx, rx) = watch::channel(None);
                    let returned = Arc::new(OnceLock::new());
                    entries.insert(
                        key.to_string(),
                        Entry { tool: tool.to_string(), arguments, started: Instant::now(), returned: returned.clone(), result: rx.clone() },
                    );
                    tokio::spawn(async move {
                        let result = call.await;
                        let _ = returned.set(Instant::now());
                        let _ = tx.send(Some(result));
                    });
                    rx
                }
            }
        };
        let done = result.wait_for(Option::is_some).await;
        match done {
            Ok(v) => v.clone().ok_or_else(|| "the call finished without a result".to_string()),
            Err(_) => Err(format!("the first {tool} call with key {key} stopped without a result; call again with a new key")),
        }
    }

    /// Keys held, finished or not (tests and diagnostics).
    pub fn len(&self) -> usize {
        crate::poison::lock(&self.entries, "idempotency keys").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Keyed calls still running. Each runs in its own task, so this counts
    /// calls whose callers have gone away as well.
    pub fn running(&self) -> usize {
        crate::poison::lock(&self.entries, "idempotency keys").values().filter(|e| e.running()).count()
    }
}

/// Run `call` here, in the caller's task, and turn a panic in it into an error that names `tool`,
/// logged as one. The call is polled where it was before, so dropping this future (a client that
/// cancelled) still drops the call. Once it has panicked it is not polled again.
async fn caught<F: Future>(tool: &str, call: F) -> Result<F::Output, String> {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::task::Poll;
    let mut call = std::pin::pin!(call);
    let outcome = std::future::poll_fn(|cx| match catch_unwind(AssertUnwindSafe(|| call.as_mut().poll(cx))) {
        Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
        Ok(Poll::Pending) => Poll::Pending,
        Err(payload) => Poll::Ready(Err(payload)),
    })
    .await;
    outcome.map_err(|payload| {
        let what = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".into());
        tracing::error!("{tool} panicked ({what}); the caller gets an error");
        format!(
            "{tool} failed inside the server ({what}). What it had changed by then stays as it was; read \
             get_synth_status_and_patch before calling it again"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    /// A fake take: counts its runs and takes 50 ms.
    async fn slow_take(runs: Arc<AtomicUsize>) -> usize {
        let n = runs.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::time::sleep(Duration::from_millis(50)).await;
        n
    }

    #[tokio::test]
    async fn a_retried_key_plays_the_take_exactly_once_ten_times_out_of_ten() {
        let cache = Arc::new(IdempotencyCache::new(KEY_TTL));
        for attempt in 0..10 {
            let runs = Arc::new(AtomicUsize::new(0));
            let key = new_key();
            // The original call and a retry sent while it is still running.
            let (a, b) = tokio::join!(
                cache.run(Some(&key), "measure_notes", 0, slow_take(runs.clone())),
                cache.run(Some(&key), "measure_notes", 0, slow_take(runs.clone())),
            );
            // A retry after it finished.
            let c = cache.run(Some(&key), "measure_notes", 0, slow_take(runs.clone())).await;
            assert_eq!(runs.load(Ordering::SeqCst), 1, "attempt {attempt}: the take ran more than once");
            assert_eq!((a, b, c), (Ok(1), Ok(1), Ok(1)), "attempt {attempt}: every caller gets the one result");
        }
        assert_eq!(cache.len(), 10);
    }

    #[tokio::test]
    async fn the_first_call_finishes_even_when_its_caller_goes_away() {
        let cache = Arc::new(IdempotencyCache::new(KEY_TTL));
        let runs = Arc::new(AtomicUsize::new(0));
        let key = new_key();
        // The caller gives up (a dropped connection) 10 ms into the take.
        let first = cache.run(Some(&key), "compare_gesture", 0, slow_take(runs.clone()));
        assert!(tokio::time::timeout(Duration::from_millis(10), first).await.is_err());
        let retry = cache.run(Some(&key), "compare_gesture", 0, slow_take(runs.clone())).await;
        assert_eq!(retry, Ok(1));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn calls_without_a_key_run_every_time() {
        let cache = IdempotencyCache::new(KEY_TTL);
        let runs = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            cache.run(None, "audition_chord", 0, slow_take(runs.clone())).await.unwrap();
        }
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert!(cache.is_empty());
    }

    #[tokio::test]
    async fn a_key_is_bound_to_its_tool_and_expires() {
        let cache = IdempotencyCache::new(Duration::from_millis(100));
        let runs = Arc::new(AtomicUsize::new(0));
        cache.run(Some("k1"), "measure_notes", 0, slow_take(runs.clone())).await.unwrap();
        let err = cache.run(Some("k1"), "audition_chord", 0, slow_take(runs.clone())).await.unwrap_err();
        assert!(err.contains("already belongs to a measure_notes call"), "{err}");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        tokio::time::sleep(Duration::from_millis(120)).await;
        cache.run(Some("k1"), "measure_notes", 0, slow_take(runs.clone())).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 2, "an expired key is a new call");
    }

    fn args(v: Value) -> u64 {
        fingerprint(Some(v.as_object().unwrap()))
    }

    /// A key reused with other arguments is refused and the new call never
    /// runs; the same arguments in another key order still count as a retry.
    #[tokio::test]
    async fn a_key_is_bound_to_its_arguments() {
        let cache = IdempotencyCache::new(KEY_TTL);
        let runs = Arc::new(AtomicUsize::new(0));
        let patch_a = args(serde_json::json!({"patch_name": "A", "patch": {"panel_1": {"cutoff": 0.2, "peak": 0.1}}}));
        let patch_a_reordered = args(serde_json::json!({"patch": {"panel_1": {"peak": 0.1, "cutoff": 0.2}}, "patch_name": "A"}));
        let patch_b = args(serde_json::json!({"patch_name": "A", "patch": {"panel_1": {"cutoff": 0.3, "peak": 0.1}}}));
        assert_eq!(patch_a, patch_a_reordered);
        assert_ne!(patch_a, patch_b);
        assert_ne!(fingerprint(None), args(serde_json::json!({})), "no arguments is not an empty object");

        assert_eq!(cache.run(Some("K"), "apply_semantic_patch", patch_a, slow_take(runs.clone())).await, Ok(1));
        assert_eq!(cache.run(Some("K"), "apply_semantic_patch", patch_a_reordered, slow_take(runs.clone())).await, Ok(1));
        let err = cache.run(Some("K"), "apply_semantic_patch", patch_b, slow_take(runs.clone())).await.unwrap_err();
        assert!(err.contains("other arguments") && err.contains("not run"), "{err}");
        assert_eq!(runs.load(Ordering::SeqCst), 1, "patch B never ran under patch A's key");
    }

    /// The cache never holds more than its limit: the oldest finished key
    /// goes first, recent keys still answer from the cache, and when every
    /// held key is still running a new keyed call is refused without running.
    #[tokio::test]
    async fn the_cache_holds_at_most_its_limit() {
        let cache = Arc::new(IdempotencyCache::with_limit(KEY_TTL, 4));
        let runs = Arc::new(AtomicUsize::new(0));
        for i in 0..20 {
            cache.run(Some(&format!("k{i}")), "measure_notes", 0, slow_take(runs.clone())).await.unwrap();
            assert!(cache.len() <= 4, "after key {i}: {} held", cache.len());
        }
        assert_eq!(runs.load(Ordering::SeqCst), 20);
        cache.run(Some("k19"), "measure_notes", 0, slow_take(runs.clone())).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 20, "a recent key still answers from the cache");
        cache.run(Some("k0"), "measure_notes", 0, slow_take(runs.clone())).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 21, "the oldest key was dropped");

        // Fill it with calls that are still running.
        let (release, gate) = watch::channel(false);
        let started = Arc::new(AtomicUsize::new(0));
        let held = |started: Arc<AtomicUsize>, mut gate: watch::Receiver<bool>| async move {
            started.fetch_add(1, Ordering::SeqCst);
            let _ = gate.wait_for(|open| *open).await;
            0usize
        };
        let mut waiting = Vec::new();
        for i in 0..4 {
            let (c, s, g) = (cache.clone(), started.clone(), gate.clone());
            waiting.push(tokio::spawn(async move { c.run(Some(&format!("slow{i}")), "measure_notes", 0, held(s, g)).await }));
        }
        while started.load(Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(cache.running(), 4);
        let err = cache.run(Some("one-more"), "measure_notes", 0, slow_take(runs.clone())).await.unwrap_err();
        assert!(err.contains("still running") && err.contains("not run"), "{err}");
        assert_eq!(runs.load(Ordering::SeqCst), 21);
        release.send(true).unwrap();
        for w in waiting {
            assert_eq!(w.await.unwrap(), Ok(0));
        }
        assert_eq!(cache.running(), 0);
        assert!(cache.run(Some("one-more"), "measure_notes", 0, slow_take(runs.clone())).await.is_ok());
        assert_eq!(cache.len(), 4);
    }

    /// A call without a key that panics (as an HTTP client's call does, with no key) is answered
    /// with an error naming the tool, and the panic is logged; a keyed one is answered with an
    /// error too. An unkeyed call a client cancels is still dropped where it runs. Seen failing
    /// with the unkeyed call awaited bare: the panic came through to the caller ("half way").
    #[tokio::test]
    async fn a_call_that_panics_is_answered_with_an_error() {
        let cache: IdempotencyCache<usize> = IdempotencyCache::new(KEY_TTL);
        let (lines, _guard) = crate::test_log::capture();
        let panics = || async {
            tokio::task::yield_now().await;
            if std::hint::black_box(true) {
                panic!("half way");
            }
            7
        };
        let err = cache.run(None, "measure_notes", 0, panics()).await.unwrap_err();
        assert!(err.contains("measure_notes") && err.contains("half way"), "{err}");
        assert_eq!(lines.with(&["ERROR", "measure_notes panicked", "half way"]).len(), 1, "{:?}", lines.all());
        let err = cache.run(Some("k"), "measure_notes", 0, panics()).await.unwrap_err();
        assert!(err.contains("stopped without a result"), "{err}");

        struct Dropped(Arc<AtomicUsize>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let drops = Arc::new(AtomicUsize::new(0));
        let held = Dropped(drops.clone());
        let pending = async move {
            let _held = held;
            std::future::pending::<usize>().await
        };
        assert!(tokio::time::timeout(Duration::from_millis(50), cache.run(None, "audition_chord", 0, pending)).await.is_err());
        assert_eq!(drops.load(Ordering::SeqCst), 1, "the cancelled call was dropped, not left running");
    }

    #[test]
    fn keys_ride_in_meta_and_are_unique() {
        let mut req = CallToolRequestParams::new("measure_notes");
        let key = new_key();
        assert_eq!(key.len(), 32);
        assert_ne!(key, new_key());
        attach(&mut req, &key);
        assert_eq!(key_of(req.meta.as_ref().unwrap()).as_deref(), Some(key.as_str()));
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["_meta"][META_KEY], key.as_str(), "sent as _meta on the wire");
        let mut meta = RequestMetaObject::new();
        assert_eq!(key_of(&meta), None);
        set_key(&mut meta, "");
        assert_eq!(key_of(&meta), None, "an empty key is no key");
        set_key(&mut meta, &"x".repeat(MAX_KEY_LEN));
        assert_eq!(key_of(&meta), Some("x".repeat(MAX_KEY_LEN)));
        meta.insert(META_KEY.to_string(), serde_json::json!(41));
        assert_eq!(key_of(&meta).as_deref(), Some("41"), "a number is a key");
    }

    /// A key too long to keep still guards its call: the same one reads the same each time, as
    /// short as any other and past a second reading too (the bridge reads it and sends on what it
    /// read), and another one reads otherwise. A value that is no key is logged. Seen failing with
    /// a long key read as none.
    #[test]
    fn a_long_key_still_guards_its_call() {
        let (lines, _guard) = crate::test_log::capture();
        let read = |k: &str| {
            let mut meta = RequestMetaObject::new();
            set_key(&mut meta, k);
            key_of(&meta)
        };
        let long = "x".repeat(10_000);
        let kept = read(&long).expect("a long key is a key");
        assert!(kept.len() <= MAX_KEY_LEN, "{kept}");
        assert_eq!(read(&long).as_deref(), Some(kept.as_str()));
        assert_eq!(read(&kept).as_deref(), Some(kept.as_str()));
        assert_ne!(read(&format!("{}y", "x".repeat(9_999))), Some(kept));
        assert!(lines.all().is_empty(), "{:?}", lines.all());
        assert_eq!(read(""), None);
        assert_eq!(lines.with(&["WARN", META_KEY]).len(), 1, "{:?}", lines.all());
    }

    /// A call that ran longer than a key is remembered still answers the retry that comes after
    /// it, for as long again. Seen failing with the time counted from the call's start: the retry
    /// ran the take a second time.
    #[tokio::test]
    async fn a_call_longer_than_the_time_to_live_still_answers_its_retry() {
        let cache = IdempotencyCache::new(Duration::from_millis(400));
        let runs = Arc::new(AtomicUsize::new(0));
        let long = |runs: Arc<AtomicUsize>| async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            runs.fetch_add(1, Ordering::SeqCst) + 1
        };
        assert_eq!(cache.run(Some("k"), "calibrate_tuning", 0, long(runs.clone())).await, Ok(1));
        assert_eq!(cache.run(Some("k"), "calibrate_tuning", 0, long(runs.clone())).await, Ok(1));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        tokio::time::sleep(Duration::from_millis(420)).await;
        assert_eq!(cache.run(Some("k"), "calibrate_tuning", 0, long(runs.clone())).await, Ok(2), "and is forgotten after that");
    }
}
