//! Long tool calls run as background jobs.
//!
//! `start_job` hands a tool call (a measurement, a comparison, a
//! calibration) to a task of its own and returns an id at once; `get_job`
//! reads its progress and, once it ends, its result; `cancel_job` stops it
//! through the panic, which every take already checks between notes. One
//! job runs at a time, since every one of them records the same audio
//! input. At most [`MAX_JOBS`] are kept, and a finished job is forgotten
//! [`JOB_TTL`] after it ends.
//!
//! A quiet job ([`Jobs::start_quiet`]) plays nothing and records nothing. It has an id, get_job and
//! cancel_job like any other, but it is not the one at a time: it starts beside a running job, and no
//! job, take or run waits for it ([`Jobs::running`] passes it over). cancel_job ends it through a token
//! of its own, with no panic.
//!
//! A job ends when its call returns or panics, or [`CANCEL_GRACE`] after it
//! was asked to stop: its call is then dropped where it waits, so its drop
//! guards run (code after the wait does not, so cleanup that must happen
//! belongs in a guard), and the job ends with that as its reason. Dropping a
//! call does not stop a thread it waits for, so a job starts its threads with
//! [`blocking`] and its tasks with [`Part`], which are counted; one started
//! any other way is not known of here. What has not
//! let go within [`DROP_WAIT`] may still be running, and the reason says so.
//! The job ends all the same and the next may start, or a call that hangs
//! would refuse every later job. The log says when the last of it ended.
//!
//! Progress is the time since the start over the time the call was planned
//! to take, held under 1 until the job ends, and is marked as an estimate. A
//! mode the person started in the window has no planned time: its
//! `expected_s` is null, and so is its progress while it runs.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ps3300_midi::operation::Operation;
use rmcp::ErrorData;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio_util::sync::CancellationToken;

/// Most jobs kept, finished or not.
pub const MAX_JOBS: usize = 4;
/// How long a finished job's result is kept.
pub const JOB_TTL: Duration = Duration::from_secs(600);
/// How long a job asked to stop, by cancel_job or in the window, may take to end on its own.
pub const CANCEL_GRACE: Duration = Duration::from_secs(30);
/// How long a job's dropped call may take to let go before the job ends without it.
const DROP_WAIT: Duration = Duration::from_secs(2);

pub type JobFuture = Pin<Box<dyn Future<Output = Result<CallToolResult, ErrorData>> + Send>>;

/// How many of a job's threads and parts are still running.
#[derive(Debug, Clone, Default)]
struct Work(watch::Sender<usize>);

/// One thread or part of a job, counted until it is dropped.
struct Counted(Work);

impl Work {
    fn count(&self) -> Counted {
        self.0.send_modify(|n| *n += 1);
        Counted(self.clone())
    }

    /// Wait until none is running.
    async fn ended(&self) {
        // The sender is held here, so the wait cannot end for want of one.
        let _ = self.0.subscribe().wait_for(|n| *n == 0).await;
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.0.send_modify(|n| *n -= 1);
    }
}

tokio::task_local! {
    /// The work of the job this task belongs to.
    static WORK: Work;
}

/// `tokio::task::spawn_blocking`, with the thread counted as the job's when a job calls it.
pub(crate) fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> JoinHandle<T> {
    let counted = WORK.try_with(Work::count).ok();
    let op = Operation::current();
    tokio::task::spawn_blocking(move || {
        let _counted = counted;
        Operation::enter(op, f)
    })
}

/// A task a job runs beside its call. Its threads count as the job's, and it is dropped with the
/// call, where a plain `tokio::spawn` would go on without it.
pub(crate) struct Part<T>(JoinHandle<T>);

impl<T: Send + 'static> Part<T> {
    pub(crate) fn spawn(call: impl Future<Output = T> + Send + 'static) -> Self {
        Self(match WORK.try_with(Clone::clone) {
            Ok(work) => {
                let counted = work.count();
                tokio::spawn(WORK.scope(work, Operation::scope(Operation::current(), async move {
                    let _counted = counted;
                    call.await
                })))
            }
            Err(_) => tokio::spawn(call),
        })
    }

    pub(crate) async fn ended(mut self) -> Result<T, JoinError> {
        (&mut self.0).await
    }
}

impl<T> Drop for Part<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    /// cancel_job was called; the take stops before its next note.
    Cancelling,
    Done,
    Failed,
    Cancelled,
    /// Ended before its length because the person asked for it in the window (the Stage switch
    /// turned off or moved to another mode); the result says why.
    Stopped,
}

#[derive(Debug)]
struct Job {
    operation: Operation,
    id: String,
    tool: String,
    owner: String,
    started: Instant,
    started_unix_s: u64,
    /// How long it was planned to take; `None` for one that runs until it is stopped.
    expected: Option<Duration>,
    ended: Option<Instant>,
    state: JobState,
    /// The person asked in the window for it to stop (`Jobs::ask_stop`): an early end reads as
    /// stopped, not failed.
    stop_asked: bool,
    /// Why it ended early, from its result (`reason_of`): kept beside the result, so the jobs
    /// list, which leaves results out, still says why.
    reason: Option<String>,
    result: Option<Value>,
    /// What the job reports while it runs (a search's incumbent and noise), if anything.
    live: Option<Arc<Mutex<Value>>>,
    /// Image blocks of the result, returned by get_job only when asked.
    images: Vec<ContentBlock>,
    /// Told once when the job is asked to stop, which starts [`CANCEL_GRACE`].
    asked: Arc<Notify>,
    /// Set for a quiet job only: cancel_job trips it, and the call then ends itself.
    quiet: Option<CancellationToken>,
}

impl Job {
    fn new(tool: &str, owner: &str, expected: Option<Duration>, live: Option<Arc<Mutex<Value>>>, operation: Operation) -> Self {
        Self {
            operation,
            id: String::new(),
            tool: tool.to_string(),
            owner: owner.to_string(),
            started: Instant::now(),
            started_unix_s: crate::clock::unix_s(),
            expected,
            ended: None,
            state: JobState::Running,
            stop_asked: false,
            reason: None,
            result: None,
            live,
            images: Vec::new(),
            asked: Arc::default(),
            quiet: None,
        }
    }

    fn running(&self) -> bool {
        matches!(self.state, JobState::Running | JobState::Cancelling)
    }

    /// It runs and has the synth or its input: the one job there is room for.
    fn has_the_synth(&self) -> bool {
        self.running() && self.quiet.is_none()
    }

    fn json(&self, now: Instant) -> Value {
        let elapsed = self.ended.unwrap_or(now).saturating_duration_since(self.started);
        let progress = if self.running() {
            self.expected.map(|e| {
                let f = elapsed.as_secs_f64() / e.as_secs_f64().max(0.001);
                (f.min(0.99) * 100.0).round() / 100.0
            })
        } else {
            Some(1.0)
        };
        let mut v = json!({
            "job_id": self.id,
            "tool": self.tool,
            "owner": self.owner,
            "state": self.state,
            "started_unix_s": self.started_unix_s,
            "elapsed_s": (elapsed.as_secs_f64() * 10.0).round() / 10.0,
            "expected_s": self.expected.map(|e| (e.as_secs_f64() * 10.0).round() / 10.0),
            "progress": progress,
            "progress_is_estimate": true,
        });
        if let Some(why) = &self.reason {
            v["reason"] = json!(why);
        }
        if let Some(cell) = &self.live {
            v["live"] = cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
            // Keep the last timing and input evidence. A phrase can only be
            // current while its job runs. Check here under the jobs lock so
            // even a final publish racing cancellation cannot bring it back.
            if self.tool == "run_policy" && (self.state != JobState::Running || self.stop_asked)
                && let Some(report) = v["live"].as_object_mut()
            {
                report.remove("character");
                report.remove("voice_spread");
                report.remove("phrase");
            }
        }
        if !self.images.is_empty() {
            v["images_kept"] = json!(self.images.len());
        }
        if let Some(r) = &self.result {
            v["result"] = r.clone();
        }
        v
    }
}

#[derive(Debug, Default)]
struct Inner {
    jobs: Vec<Job>,
    next: u64,
    /// What every id starts with: "job-" unless [`Jobs::with_prefix`] set another.
    prefix: Option<&'static str>,
    /// [`CANCEL_GRACE`] unless a test set another.
    grace: Option<Duration>,
}

/// Shared by every clone, so every session sees the same jobs.
#[derive(Debug, Clone, Default)]
pub struct Jobs {
    inner: Arc<Mutex<Inner>>,
}

/// The id prefix of the jobs the stdio bridge's headless engine runs, so none can be taken for a
/// GUI job's id ("job-3") once the bridge has moved to the GUI and answers for them itself.
pub const HEADLESS_PREFIX: &str = "headless-job-";

/// Why a job ended early, read from its kept result: a policy run's `stopped` or a search's
/// `stop_reason`. `None` for a run that reached its end, whose `stopped` is null.
fn reason_of(value: &Value) -> Option<String> {
    let content = &value["content"];
    ["stopped", "stop_reason"].iter().find_map(|k| content[k].as_str()).map(str::to_string)
}

/// `job` as [`Jobs::get_for`] gives it to `reader`.
fn shown_to(reader: Option<&str>, mut job: Value) -> Value {
    if reader.is_some() {
        crate::policy_tools::without_the_voice(&mut job);
    }
    if reader.is_some_and(|r| job["owner"] != r) {
        crate::shown::names_only_in(&mut job);
    }
    job
}

/// A tool result as a job keeps it: the JSON text parsed when it is JSON.
fn result_json(r: &Result<CallToolResult, ErrorData>) -> (bool, Value) {
    match r {
        Ok(r) => {
            let text = r.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.as_str()).collect::<Vec<_>>().join("\n");
            let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
            (r.is_error != Some(true), json!({ "is_error": r.is_error == Some(true), "content": body }))
        }
        Err(e) => (false, json!({ "is_error": true, "content": e.message })),
    }
}

impl Jobs {
    /// No jobs yet, with ids that start with `prefix` instead of "job-".
    pub fn with_prefix(prefix: &'static str) -> Self {
        let jobs = Self::default();
        jobs.lock().prefix = Some(prefix);
        jobs
    }

    /// Drop a job's call `grace` after it is asked to stop, in place of [`CANCEL_GRACE`].
    #[cfg(test)]
    pub(crate) fn set_grace(&self, grace: Duration) {
        self.lock().grace = Some(grace);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn prune(inner: &mut Inner, now: Instant) {
        inner.jobs.retain(|j| j.ended.is_none_or(|e| now.saturating_duration_since(e) < JOB_TTL));
    }

    /// The running job, if any: its id and tool. A quiet one is in nobody's way and is not named here.
    pub fn running(&self) -> Option<(String, String)> {
        self.lock().jobs.iter().find(|j| j.has_the_synth()).map(|j| (j.id.clone(), j.tool.clone()))
    }

    /// Any job at work, a quiet one too: what the process cannot be stopped under.
    pub fn at_work(&self) -> Option<(String, String)> {
        self.lock().jobs.iter().find(|j| j.running()).map(|j| (j.id.clone(), j.tool.clone()))
    }

    /// Whether job `id` is a quiet one, running or not.
    pub(crate) fn is_quiet(&self, id: &str) -> bool {
        self.lock().jobs.iter().any(|j| j.id == id && j.quiet.is_some())
    }

    /// The running job's id and tool when `owner` started it.
    pub(crate) fn active_summary(&self) -> Option<(String, String, bool)> {
        let inner = self.lock();
        inner.jobs.iter().find(|j| j.has_the_synth()).map(|j|
            (j.tool.clone(), j.owner.clone(), j.state == JobState::Cancelling || j.stop_asked))
    }

    pub fn running_owned_by(&self, owner: &str) -> Option<(String, String)> {
        self.lock().jobs.iter().find(|j| j.has_the_synth() && j.owner == owner).map(|j| (j.id.clone(), j.tool.clone()))
    }

    /// Start `call` in a task of its own. Refused while another job runs.
    pub fn start(&self, tool: &str, owner: &str, expected: Duration, call: JobFuture) -> Result<String, String> {
        self.start_with_live(tool, owner, expected, call, None)
    }

    /// `start`, with `live` shown in get_job while the job runs and after it ends. `expected` is
    /// `None` for a job that runs until it is stopped.
    pub fn start_with_live(
        &self,
        tool: &str,
        owner: &str,
        expected: impl Into<Option<Duration>>,
        call: JobFuture,
        live: Option<Arc<Mutex<Value>>>,
    ) -> Result<String, String> {
        self.start_scoped(tool, owner, expected, call, live, Operation::new(0))
    }

    pub(crate) fn start_scoped(
        &self, tool: &str, owner: &str, expected: impl Into<Option<Duration>>,
        call: JobFuture, live: Option<Arc<Mutex<Value>>>, operation: Operation,
    ) -> Result<String, String> {
        self.begin(Job::new(tool, owner, expected.into(), live, operation), call)
    }

    /// Start a quiet job: `call` plays nothing and records nothing. cancel_job trips `stop`, on which
    /// the call ends itself. It has no planned length, and `live` says how far it is.
    pub(crate) fn start_quiet(&self, tool: &str, owner: &str, call: JobFuture, live: Arc<Mutex<Value>>, stop: CancellationToken) -> Result<String, String> {
        self.begin(Job { quiet: Some(stop), ..Job::new(tool, owner, None, Some(live), Operation::new(0)) }, call)
    }

    fn begin(&self, mut job: Job, call: JobFuture) -> Result<String, String> {
        let (asked, operation, tool) = (job.asked.clone(), job.operation.clone(), job.tool.clone());
        let (id, grace) = {
            let mut inner = self.lock();
            Self::prune(&mut inner, job.started);
            if let Some(j) = inner.jobs.iter().find(|j| job.quiet.is_none() && j.has_the_synth()) {
                return Err(format!(
                    "job {} ({}) is still running, and one job runs at a time. Read it with get_job, or stop it with cancel_job.",
                    j.id, j.tool
                ));
            }
            // A job that runs stays, so that it can still be read and cancelled.
            if inner.jobs.len() >= MAX_JOBS
                && let Some(oldest) = inner.jobs.iter().position(|j| !j.running())
            {
                inner.jobs.remove(oldest);
            }
            inner.next += 1;
            job.id = format!("{}{}", inner.prefix.unwrap_or("job-"), inner.next);
            let id = job.id.clone();
            inner.jobs.push(job);
            (id, inner.grace.unwrap_or(CANCEL_GRACE))
        };
        let jobs = self.clone();
        let job_id = id.clone();
        tokio::spawn(async move {
            let work = Work::default();
            let mut call = tokio::spawn(WORK.scope(work.clone(), Operation::scope(Some(operation), call)));
            let overdue = async {
                asked.notified().await;
                tokio::time::sleep(grace).await;
            };
            let outcome = tokio::select! {
                biased;
                r = &mut call => r.unwrap_or_else(|e| Err(ErrorData::internal_error(format!("the job stopped unexpectedly: {e}"), None))),
                () = overdue => {
                    call.abort();
                    let mut gone = Box::pin(async move {
                        let _ = call.await;
                        work.ended().await;
                    });
                    let let_go = tokio::time::timeout(DROP_WAIT, &mut gone).await.is_ok();
                    let mut why = format!("it had not ended {} s after it was asked to stop, so its call was dropped", grace.as_secs_f64().round());
                    if !let_go {
                        why.push_str(", and work it had begun may still be running");
                    }
                    tracing::warn!("job {job_id} ({tool}): {why}");
                    if !let_go {
                        let (id, tool) = (job_id.clone(), tool.clone());
                        tokio::spawn(async move {
                            gone.await;
                            tracing::info!("job {id} ({tool}): the work it had left running has ended");
                        });
                    }
                    Ok(CallToolResult::error(vec![ContentBlock::text(json!({ "stopped": why }).to_string())]))
                }
            };
            jobs.finish(&job_id, &outcome);
        });
        Ok(id)
    }

    fn finish(&self, id: &str, outcome: &Result<CallToolResult, ErrorData>) {
        let (ok, value) = result_json(outcome);
        let images = match outcome {
            Ok(r) => r.content.iter().filter(|c| c.as_image().is_some()).cloned().collect(),
            Err(_) => Vec::new(),
        };
        let mut inner = self.lock();
        if let Some(j) = inner.jobs.iter_mut().find(|j| j.id == id) {
            if !ok { j.operation.revoke(); }
            j.state = match (ok, j.state) {
                // A quiet job that still got there was done before the cancel reached it.
                (true, _) if j.quiet.is_some() => JobState::Done,
                (_, JobState::Cancelling) => JobState::Cancelled,
                (true, _) => JobState::Done,
                (false, _) if j.stop_asked => JobState::Stopped,
                (false, _) => JobState::Failed,
            };
            j.ended = Some(Instant::now());
            j.reason = reason_of(&value);
            j.result = Some(value);
            j.images = images;
        }
    }

    /// The image blocks a finished job's result carried; empty while it runs.
    pub fn images(&self, id: &str) -> Vec<ContentBlock> {
        self.lock().jobs.iter().find(|j| j.id == id).map(|j| j.images.clone()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::prune(&mut inner, now);
        inner.jobs.iter().find(|j| j.id == id).map(|j| j.json(now))
    }

    /// [`Self::get`] as `reader` is shown it: whole for the session that started the job, and for any
    /// other with each path in it cut down to its file's name. Every session can ask for every job, and
    /// a path holds the person's user name and folders. No `reader` is the person at the window, or the
    /// one client of a bridge.
    pub(crate) fn get_for(&self, reader: Option<&str>, id: &str) -> Option<Value> {
        self.get(id).map(|v| shown_to(reader, v))
    }

    /// [`Self::list`] as `reader` is shown it ([`Self::get_for`]).
    pub(crate) fn list_for(&self, reader: Option<&str>) -> Vec<Value> {
        self.list().into_iter().map(|v| shown_to(reader, v)).collect()
    }

    /// Mark a running job as cancelling. The caller then sends the panic, and the job ends within
    /// [`CANCEL_GRACE`] whether or not its call does. Returns its state after the call, or `None`
    /// for an unknown id. It counts too for a job that [`Self::expect_cancel`] left to end by itself.
    pub fn cancel(&self, id: &str) -> Option<JobState> {
        let mut inner = self.lock();
        let j = inner.jobs.iter_mut().find(|j| j.id == id)?;
        if j.running() {
            j.operation.revoke();
            j.state = JobState::Cancelling;
            j.asked.notify_one();
            if let Some(stop) = &j.quiet {
                // No panic comes for this one.
                stop.cancel();
            }
        }
        Some(j.state)
    }

    /// Mark a running job as cancelling and leave the rest to the job, which ends in its own time: it
    /// may still write, and no grace runs. It reads as cancelled once it has ended. False for an
    /// unknown id, and for a job that has ended or was cancelled before.
    pub(crate) fn expect_cancel(&self, id: &str) -> bool {
        let mut inner = self.lock();
        let Some(j) = inner.jobs.iter_mut().find(|j| j.id == id && j.state == JobState::Running) else { return false };
        j.state = JobState::Cancelling;
        true
    }

    /// Note that the person asked in the window for running job `id` to stop, so an early end
    /// reads as stopped, and it ends within [`CANCEL_GRACE`]. False for an unknown id or a job that
    /// has ended.
    pub fn ask_stop(&self, id: &str) -> bool {
        self.ask_stop_for(id, "Stopped in the window")
    }

    /// Note that the person asked in the window for running job `id` to stop, and leave the rest to
    /// the job, which ends in its own time: it may still write, and no grace runs. Its early end
    /// reads as stopped. False for an unknown id or a job that has ended.
    pub(crate) fn expect_stop(&self, id: &str) -> bool {
        let mut inner = self.lock();
        let Some(j) = inner.jobs.iter_mut().find(|j| j.id == id && j.running()) else { return false };
        j.stop_asked = true;
        true
    }

    pub(crate) fn ask_stop_for(&self, id: &str, why: &str) -> bool {
        let mut inner = self.lock();
        let Some(j) = inner.jobs.iter_mut().find(|j| j.id == id && j.running()) else { return false };
        j.operation.stop_with_reason(why);
        j.stop_asked = true;
        j.asked.notify_one();
        true
    }

    /// Every job kept, without results.
    pub fn list(&self) -> Vec<Value> {
        let now = Instant::now();
        let mut inner = self.lock();
        Self::prune(&mut inner, now);
        inner
            .jobs
            .iter()
            .map(|j| {
                let mut v = j.json(now);
                if let Some(o) = v.as_object_mut() {
                    o.remove("result");
                }
                v
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::ContentBlock;
    use tokio::sync::watch;

    /// A job that ends when `gate` opens, with `ok` deciding its result.
    fn gated(mut gate: watch::Receiver<Option<bool>>) -> JobFuture {
        Box::pin(async move {
            let _ = gate.wait_for(Option::is_some).await;
            let ok = gate.borrow().unwrap_or(false);
            Ok(if ok {
                CallToolResult::success(vec![ContentBlock::text(r#"{"notes": [1, 2]}"#)])
            } else {
                CallToolResult::error(vec![ContentBlock::text("stopped by PANIC before the next note")])
            })
        })
    }

    async fn until_state(jobs: &Jobs, id: &str, state: JobState) -> Value {
        for _ in 0..500 {
            let v = jobs.get(id).unwrap();
            if v["state"] == json!(state) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("{id} never reached {state:?}: {}", jobs.get(id).unwrap());
    }

    #[tokio::test]
    async fn live_character_retires_when_asked_even_if_the_writer_keeps_running() {
        for state in [JobState::Stopped, JobState::Cancelled, JobState::Done, JobState::Failed] {
            let jobs = Jobs::default();
            let (open, gate) = watch::channel(None);
            let live = Arc::new(Mutex::new(json!({"ticks": 1, "character": {"playing": true}})));
            let id = jobs.start_with_live("run_policy", "test", None::<Duration>, gated(gate), Some(live.clone())).unwrap();
            assert_eq!(jobs.list()[0]["live"]["character"]["playing"], true);
            if state == JobState::Stopped {
                assert!(jobs.ask_stop(&id));
            } else if state == JobState::Cancelled {
                assert_eq!(jobs.cancel(&id), Some(JobState::Cancelling));
            }
            // A writer in the middle of publishing its last tick.
            *live.lock().unwrap() = json!({"ticks": 26, "character": {"playing": true}, "voice_spread": {"phase": "open"}});
            if matches!(state, JobState::Stopped | JobState::Cancelled) {
                assert!(jobs.get(&id).unwrap()["live"].get("character").is_none(), "{state:?}");
                assert!(jobs.get(&id).unwrap()["live"].get("voice_spread").is_none(), "{state:?}");
            }
            open.send(Some(state == JobState::Done)).unwrap();
            let v = until_state(&jobs, &id, state).await;
            assert_eq!(v["live"]["ticks"], 26);
            assert!(v["live"].get("character").is_none(), "{state:?}");
            assert!(jobs.list()[0]["live"].get("character").is_none());
            assert!(v["live"].get("voice_spread").is_none(), "{state:?}");
            assert!(jobs.list()[0]["live"].get("voice_spread").is_none());
        }
    }

    #[tokio::test]
    async fn a_job_reports_progress_then_its_parsed_result() {
        let jobs = Jobs::default();
        let (open, gate) = watch::channel(None);
        let id = jobs.start("measure_notes", "MCP session 1", Duration::from_secs(10), gated(gate)).unwrap();
        let v = jobs.get(&id).unwrap();
        assert_eq!(v["state"], "running");
        assert!(v["progress"].as_f64().unwrap() < 0.99 && v["result"].is_null(), "{v}");
        let why = jobs.start("calibrate_tuning", "MCP session 2", Duration::from_secs(1), gated(watch::channel(None).1)).unwrap_err();
        assert!(why.contains(&id) && why.contains("one job runs at a time"), "{why}");
        open.send(Some(true)).unwrap();
        let v = until_state(&jobs, &id, JobState::Done).await;
        assert_eq!(v["progress"], 1.0);
        assert_eq!(v["result"]["content"]["notes"], json!([1, 2]));
        assert_eq!(v["result"]["is_error"], false);
    }

    /// A job with no length says so, and never reads as nearly done. Seen failing with the job
    /// given 600 s in its place: `expected_s` read 600.0.
    #[tokio::test]
    async fn a_job_that_runs_until_it_is_stopped_gives_no_length_and_no_progress() {
        let jobs = Jobs::default();
        let (open, gate) = watch::channel(None);
        let id = jobs.start_with_live("run_policy", "the window", None::<Duration>, gated(gate), None).unwrap();
        let v = jobs.get(&id).unwrap();
        assert_eq!((v["state"].as_str(), &v["expected_s"], &v["progress"]), (Some("running"), &Value::Null, &Value::Null), "{v}");
        open.send(Some(true)).unwrap();
        assert_eq!(until_state(&jobs, &id, JobState::Done).await["progress"], 1.0);
    }

    #[tokio::test]
    async fn instrument_late_success_cannot_undo_cancellation() {
        let jobs = Jobs::default();
        let (open, gate) = watch::channel(None);
        let id = jobs.start("measure", "s", Duration::from_secs(1), gated(gate)).unwrap();
        assert_eq!(jobs.cancel(&id), Some(JobState::Cancelling));
        open.send(Some(true)).unwrap();
        until_state(&jobs, &id, JobState::Cancelled).await;
    }

    #[tokio::test]
    async fn a_cancelled_job_ends_as_cancelled_and_an_unasked_failure_as_failed() {
        let jobs = Jobs::default();
        let (open, gate) = watch::channel(None);
        let id = jobs.start("measure_notes", "s", Duration::from_secs(10), gated(gate)).unwrap();
        assert_eq!(jobs.cancel(&id), Some(JobState::Cancelling));
        assert_eq!(jobs.cancel("job-99"), None);
        open.send(Some(false)).unwrap();
        let v = until_state(&jobs, &id, JobState::Cancelled).await;
        assert!(v["result"]["content"].as_str().unwrap().contains("PANIC"), "{v}");
        assert_eq!(jobs.cancel(&id), Some(JobState::Cancelled), "cancelling a finished job changes nothing");

        let (open, gate) = watch::channel(None);
        let id = jobs.start("measure_notes", "s", Duration::from_secs(10), gated(gate)).unwrap();
        open.send(Some(false)).unwrap();
        until_state(&jobs, &id, JobState::Failed).await;
    }

    #[tokio::test]
    async fn at_most_max_jobs_are_kept_oldest_finished_first() {
        let jobs = Jobs::default();
        let mut ids = Vec::new();
        for _ in 0..MAX_JOBS + 2 {
            let (open, gate) = watch::channel(Some(true));
            let id = jobs.start("measure_notes", "s", Duration::from_secs(1), gated(gate)).unwrap();
            until_state(&jobs, &id, JobState::Done).await;
            drop(open);
            ids.push(id);
        }
        assert_eq!(jobs.list().len(), MAX_JOBS);
        assert!(jobs.get(&ids[0]).is_none() && jobs.get(&ids[1]).is_none(), "the two oldest went");
        assert!(jobs.get(&ids[MAX_JOBS + 1]).is_some());
        assert!(jobs.list().iter().all(|j| j["result"].is_null()), "the list leaves results out");
    }

    /// A job the window asked to stop reads as stopped with its reason, in get_job and in the
    /// jobs list, which leaves results out; a job that reached its end carries no reason. On
    /// 2026-12-11 three stopped voice jobs were listed with no reason. Seen failing with the
    /// reason not kept from the result: the list's entry had no reason field.
    #[tokio::test]
    async fn a_stopped_job_keeps_its_reason_in_the_list() {
        let jobs = Jobs::default();
        let (open, gate) = watch::channel(None);
        let call: JobFuture = Box::pin(async move {
            let mut gate = gate;
            let _ = gate.wait_for(Option::<()>::is_some).await;
            Ok(CallToolResult::error(vec![ContentBlock::text(r#"{"stopped": "the policy stopped: the window's Stage switch turned Off"}"#)]))
        });
        let id = jobs.start("run_policy", "the window", Duration::from_secs(600), call).unwrap();
        assert!(jobs.ask_stop(&id));
        open.send(Some(())).unwrap();
        let v = until_state(&jobs, &id, JobState::Stopped).await;
        let why = "the policy stopped: the window's Stage switch turned Off";
        assert_eq!(v["reason"], why, "{v}");
        let listed = jobs.list().into_iter().find(|j| j["job_id"] == json!(id)).unwrap();
        assert_eq!(listed["reason"], why, "{listed}");

        let call: JobFuture = Box::pin(async { Ok(CallToolResult::success(vec![ContentBlock::text(r#"{"stopped": null}"#)])) });
        let id = jobs.start("run_policy", "the window", Duration::from_secs(1), call).unwrap();
        let v = until_state(&jobs, &id, JobState::Done).await;
        assert!(v.get("reason").is_none(), "a run that reached its length has no reason: {v}");
    }

    /// A job whose call never ends is dropped after the grace once cancel_job or the window asked
    /// it to stop, its drop guards run, it says why, and the next job starts. One nobody asked to
    /// stop is left alone past the grace, and so is the end of a call that stops in time. Seen
    /// failing with the wait for the grace taken out: it stayed cancelling.
    #[tokio::test]
    async fn a_job_that_does_not_stop_is_dropped_and_frees_its_place() {
        struct Dropped(Arc<Mutex<u32>>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                *self.0.lock().unwrap() += 1;
            }
        }
        let jobs = Jobs::default();
        jobs.lock().grace = Some(Duration::from_millis(100));
        let dropped = Arc::new(Mutex::new(0));
        let hung = || -> JobFuture {
            let guard = Dropped(dropped.clone());
            Box::pin(async move {
                let _guard = guard;
                std::future::pending().await
            })
        };
        let id = jobs.start("measure_notes", "s", Duration::from_secs(1), hung()).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!((jobs.get(&id).unwrap()["state"].clone(), *dropped.lock().unwrap()), (json!("running"), 0), "nobody asked it to stop");
        assert_eq!(jobs.cancel(&id), Some(JobState::Cancelling));
        let v = until_state(&jobs, &id, JobState::Cancelled).await;
        assert!(v["reason"].as_str().is_some_and(|r| r.contains("its call was dropped") && !r.contains("still be running")), "{v}");
        assert_eq!(*dropped.lock().unwrap(), 1, "its drop guards ran");

        let id = jobs.start("run_policy", "the window", Duration::from_secs(1), hung()).expect("the place is free");
        assert!(jobs.ask_stop(&id));
        until_state(&jobs, &id, JobState::Stopped).await;

        let (open, gate) = watch::channel(None);
        let id = jobs.start("measure_notes", "s", Duration::from_secs(1), gated(gate)).unwrap();
        jobs.cancel(&id);
        open.send(Some(false)).unwrap();
        let v = until_state(&jobs, &id, JobState::Cancelled).await;
        assert!(v.get("reason").is_none(), "it stopped on its own: {v}");
    }

    /// A thread cannot be dropped with the call that waits for it, so a job that ends while one
    /// runs says it may still be running, whether the call or a part of it began the thread. A
    /// part that waits is dropped with the call. The next job starts meanwhile. Seen failing with
    /// neither counted (the reason did not say so) and with a part not aborted (it said so of a
    /// part that only waited).
    #[tokio::test]
    async fn a_job_says_when_a_thread_of_its_own_may_still_be_running() {
        let jobs = Jobs::default();
        jobs.lock().grace = Some(Duration::from_millis(100));
        let done = || Ok(CallToolResult::success(vec![]));
        let end = |id: String| {
            let jobs = jobs.clone();
            async move {
                jobs.cancel(&id);
                until_state(&jobs, &id, JobState::Cancelled).await["reason"].as_str().unwrap_or_default().to_string()
            }
        };
        for in_part in [false, true] {
            let (let_go, held) = std::sync::mpsc::channel::<()>();
            let ended = Arc::new(Notify::new());
            let told = ended.clone();
            let thread = move || {
                let _ = held.recv();
                told.notify_one();
            };
            let call: JobFuture = Box::pin(async move {
                if in_part {
                    let _ = Part::spawn(async move { blocking(thread).await }).ended().await;
                } else {
                    let _ = blocking(thread).await;
                }
                done()
            });
            let id = jobs.start("explore_region", "s", Duration::from_secs(1), call).unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            let why = end(id).await;
            assert!(why.contains("its call was dropped") && why.contains("may still be running"), "in a part {in_part}: {why}");
            let next = jobs.start("measure", "s", Duration::from_secs(1), Box::pin(async move { done() })).expect("the place is free");
            until_state(&jobs, &next, JobState::Done).await;
            let_go.send(()).expect("the thread was still there");
            tokio::time::timeout(Duration::from_secs(5), ended.notified()).await.expect("the thread ended");
        }
        let call: JobFuture = Box::pin(async move {
            let _ = Part::spawn(std::future::pending::<()>()).ended().await;
            done()
        });
        let id = jobs.start("replay_session", "s", Duration::from_secs(1), call).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let why = end(id).await;
        assert!(why.contains("its call was dropped") && !why.contains("still be running"), "{why}");
    }

    /// A quiet job starts beside any other, and the synth's one place stays free under it. It is still
    /// a job: it is read, kept and cancelled as one, through its own token.
    #[tokio::test]
    async fn a_quiet_job_is_in_nobodys_way_and_is_not_forgotten_while_it_runs() {
        let jobs = Jobs::default();
        let quiet = |stop: &CancellationToken| {
            let told = stop.clone();
            let call = Box::pin(async move {
                told.cancelled().await;
                Ok(CallToolResult::error(vec![ContentBlock::text(r#"{"stopped": "it was cancelled"}"#)]))
            });
            jobs.start_quiet("voice_to_gesture", "s", call, Arc::default(), stop.clone())
        };
        let stop = CancellationToken::new();
        let id = quiet(&stop).unwrap();
        assert_eq!((jobs.running(), jobs.running_owned_by("s"), jobs.active_summary()), (None, None, None));
        assert_eq!(jobs.at_work(), Some((id.clone(), "voice_to_gesture".into())));
        // More than are kept come and go beside it, and each has the place to itself.
        for _ in 0..MAX_JOBS + 2 {
            let (open, gate) = watch::channel(None);
            let other = jobs.start("measure", "s", Duration::from_secs(1), gated(gate)).unwrap();
            assert_eq!(jobs.running(), Some((other.clone(), "measure".into())));
            assert!(jobs.start("measure", "s", Duration::from_secs(1), gated(watch::channel(None).1)).unwrap_err().contains(&other));
            open.send(Some(true)).unwrap();
            until_state(&jobs, &other, JobState::Done).await;
        }
        assert_eq!(jobs.list().len(), MAX_JOBS);
        assert_eq!(jobs.get(&id).expect("a job that runs was forgotten")["state"], "running");
        assert!(jobs.is_quiet(&id) && !stop.is_cancelled());
        assert_eq!(jobs.cancel(&id), Some(JobState::Cancelling));
        assert!(stop.is_cancelled());
        assert_eq!(until_state(&jobs, &id, JobState::Cancelled).await["reason"], "it was cancelled");
        assert_eq!(jobs.at_work(), None);

        // One that was done before the cancel reached it says what it made.
        let (open, gate) = watch::channel(None);
        let id = jobs.start_quiet("voice_to_gesture", "s", gated(gate), Arc::default(), CancellationToken::new()).unwrap();
        jobs.cancel(&id);
        open.send(Some(true)).unwrap();
        until_state(&jobs, &id, JobState::Done).await;
    }

    /// The files whose jobs count their threads start none past the count.
    #[test]
    fn job_files_count_their_threads() {
        let files = [
            ("beat_tools", include_str!("beat_tools.rs")),
            ("cord_tools", include_str!("cord_tools.rs")),
            ("heard", include_str!("heard.rs")),
            ("measure",include_str!("measure.rs")),
            ("modulation_tools", include_str!("modulation_tools.rs")),
            ("plan_tools", include_str!("plan_tools.rs")),
            ("policy_tools", include_str!("policy_tools.rs")),
            ("region_tools", include_str!("region_tools.rs")),
            ("search_tools", include_str!("search_tools.rs")),
            ("server", include_str!("server.rs")),
            ("session_tools", include_str!("session_tools.rs")),
            ("swarm_tools", include_str!("swarm_tools.rs")),
        ];
        let past: Vec<&str> = files.iter().filter(|(_, src)| src.contains("task::spawn_blocking(")).map(|(name, _)| *name).collect();
        assert!(past.is_empty(), "{past:?} start threads with spawn_blocking; use jobs::blocking");
    }

    fn boom() ->Result<CallToolResult, ErrorData> {
        panic!("boom")
    }

    #[tokio::test]
    async fn a_panicking_job_is_failed_not_lost() {
        let jobs = Jobs::default();
        let id = jobs.start("measure_notes", "s", Duration::from_secs(1), Box::pin(async { boom() })).unwrap();
        let v = until_state(&jobs, &id, JobState::Failed).await;
        assert!(v["result"]["content"].as_str().unwrap().contains("stopped unexpectedly"), "{v}");
    }
}
