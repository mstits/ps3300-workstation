//! `--mcp-stdio`: an MCP server on stdin/stdout for clients that spawn a
//! subprocess. Each tool call goes to the GUI process on `127.0.0.1:<port>`
//! when it is running, so agent edits animate the live knobs; otherwise a
//! headless engine is started here and owns the USB-MIDI port.
//!
//! Every forwarded call carries an idempotency key in `_meta`, and a retry
//! after a failed connection resends the same key, so the GUI runs the call
//! once (see `crate::idempotency`). A call already sent to the GUI is never
//! rerun on the headless engine. Only a failed connection is retried: an
//! error the GUI sends back, such as a bad argument, goes to the client as
//! it came.
//!
//! A key the client supplies is remembered with the side it went to, so a
//! retry of it goes to the same side: a key that ran headless is not sent to
//! a GUI that has come up since, and a key sent to the GUI is not run
//! headless. A side is one run of a program: a GUI that was closed and opened
//! again (its `/health` gives another id) does not know the keys the first one
//! ran, nor does a headless engine started again, so a retry is refused there
//! too. Stops and reads ([`STOP_AND_READ`]) keep no side: a retried PANIC goes
//! to whatever holds the synth now. A key is remembered from before the call is sent until
//! [`idempotency::KEY_TTL`] after its last call ended. The headless engine is
//! not stopped for the GUI while a call on
//! it is still running, a job runs, or a session records: each needs the
//! engine, and the GUI knows none of them. That is asked again once the
//! handshake with the GUI is done, in one step with taking the engine
//! ([`StdioBridge::take_idle_local`]); when a call has started there
//! meanwhile, the connection is let go and the request runs here. Taking it also forbids a new
//! one until the connection is gone, so a request that found no GUI just before the handover
//! asks again instead of starting an engine beside the GUI's. Once nothing runs, the next
//! request moves to the GUI and the headless engine stops, so only one
//! process holds the MIDI port. A job that finished on it keeps its result in
//! the bridge, which runs every headless job on one job list of its own: a
//! get_job for one of those ids is answered here from that list (for the
//! 10 minutes a result is kept), never sent to the GUI. Headless job ids
//! start with "headless-job-", so none is taken for a GUI job's id.
//!
//! Resources, prompts and the live patch subscription go the same way: to the
//! GUI when a connection to it can be made, else to the headless engine. Once a
//! request has been sent to the GUI its answer is the GUI's, an error or a lost
//! connection included; it is never answered here instead, where the engine
//! and the recordings may be another's. A subscription is sent on to the GUI,
//! whose updates the bridge passes to its own client; with no GUI the bridge
//! watches the headless engine itself. A side that changes while a client
//! watches (the GUI coming up, or going away) is followed on the next request.
//!
//! The bridge never waits on the GUI for ever ([`Waits`]). The MCP handshake
//! gets `handshake`; a stop or a read ([`STOP_AND_READ`], PANIC among them)
//! gets `stop_call`; any other tool call gets `call`; a resource, prompt or
//! subscription request gets `request`. A tool's wait covers connection setup
//! and retries. Before the first send a timeout is a refusal. Once sent, a
//! call that times out may have run there, so it is not sent again or run
//! here. One handshake runs at a time, and the connection slot is
//! not held across it, so dropping a failed connection and the session's end
//! never wait on a GUI that does not answer. A GUI that answers `/health` but
//! does not finish the handshake is refused, not replaced by the headless
//! engine: it holds the synth.
//!
//! A GUI whose `/health` says its MIDI worker is not alive gets only the stops
//! and reads ([`STOP_AND_READ`], each of which says so in its answer); every
//! other tool call is refused with the worker's reason, and none runs here.
//!
//! Nor does a call other than a stop or a read run on an engine that another
//! process keeps from the synth (the MIDI lock): the GUI's, while its `/health`
//! names a MIDI refusal, or the headless engine's, while no GUI answers. It
//! waits at most [`MIDI_TAKE_WAIT`] for that engine to take the synth or, on
//! the headless side, for a GUI to answer, and is then refused naming the
//! holder.
//!
//! The headless engine owns three things that outlive a call: its MIDI worker,
//! its live patch watch, and the audio hub's inputs, which the settings home
//! ([`StdioOptions::inputs`]) opens for it and opens again when they come back,
//! so its play paths are watched by the level guard. Each ends on every way the
//! engine ends: the handover to the GUI (once nothing runs on it), and the
//! session's end when stdin closes or a signal comes ([`run`]; a second signal
//! is the binary's, `Engine::stop_all`, then exit). An input that opens only
//! after its engine stopped is closed at once. The worker's stop waits on a
//! blocking thread, never on the async runtime's.
//!
//! stdout carries JSON-RPC only. All diagnostics go through `tracing`, which
//! the binary routes to stderr.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{HeaderName, HeaderValue};
use ps3300_audio::hub::AudioHub;
use ps3300_core::preset::PresetLibrary;
use ps3300_midi::{Engine, EngineConfig};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock, GetPromptRequestParams, GetPromptResponse, Implementation, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse,
    ReadResourceResult, ResourceUpdatedNotificationParam, ServerConfig, SubscribeRequestParams, SubscriptionFilter, UnsubscribeRequestParams,
};
use rmcp::service::{NotificationContext, RequestContext, RunningService, ServiceError, SubscriptionContext, SubscriptionSink};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientHandler, ErrorData, Peer, RoleClient, RoleServer, ServerHandler, ServiceExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::http::SERVICE_ID;
use crate::idempotency;
use crate::jobs::{self, Jobs};
use crate::poison::lock;
use crate::resources;
use crate::server::{GetJobParams, PROFILE_META, Ps3300McpServer, ToolProfile};
use crate::settings_tools::SettingsHome;
use crate::settings_tools::inputs::{AtLaunch, Looking};

/// How long the bridge waits on the GUI before it answers without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waits {
    /// The MCP handshake, once `/health` has answered. On loopback it takes milliseconds.
    pub handshake: Duration,
    /// A stop or a read ([`STOP_AND_READ`]). The GUI's PANIC waits
    /// `ps3300_midi::engine::PANIC_ACK_WAIT` (1 s) for its worker before it answers.
    pub stop_call: Duration,
    /// Any other tool call, takes included. Each take is charged its planned sound when it starts
    /// and refused past the governor's `Limits::default().sound` (30 min in any hour), so no call
    /// sounds longer than that. The default adds 5 minutes for the gaps between keys, opening the
    /// input and the analysis: a margin, not measured. A call that runs past it (a calibration
    /// with long releases, say) is answered as possibly still running; `start_job` is the way to
    /// run one that long.
    pub call: Duration,
    /// A resource, prompt or subscription request. A take's audio is at most
    /// `resources::MAX_TAKE_AUDIO_BYTES` (64 MiB) on loopback.
    pub request: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(5),
            stop_call: Duration::from_secs(10),
            call: crate::governor::Limits::default().sound + Duration::from_secs(5 * 60),
            request: Duration::from_secs(30),
        }
    }
}

#[derive(Clone)]
pub struct StdioOptions {
    pub data_dir: Option<PathBuf>,
    pub port: u16,
    pub presets_dir: PathBuf,
    /// The preset library the headless engine's tools read, when the process shares one (the
    /// settings move it when the Presets folder changes); `None` opens one on `presets_dir`.
    pub library: Option<PresetLibrary>,
    pub engine: EngineConfig,
    /// The hub the headless engine's tools hear the synth through (the process's own).
    pub hub: Arc<AudioHub>,
    /// The settings home, on this hub, that opens the synth input when the headless engine starts
    /// and looks after it until that engine stops. `None` leaves the hub as it is, and the play
    /// paths then answer watching false until a take opens the input.
    pub inputs: Option<Arc<SettingsHome>>,
    pub waits: Waits,
    /// The tools this bridge lists and lets through, and so the prompts it lists. It holds for
    /// this bridge's client whatever the GUI's own profile is: the bridge refuses what it hides,
    /// and stamps it on every call and prompt request it forwards (`crate::server::PROFILE_META`),
    /// which the GUI then applies to that request.
    pub profile: ToolProfile,
}

impl StdioOptions {
    /// On the process's hub, opening no synth input, with the default waits and every tool.
    pub fn new(port: u16, presets_dir: PathBuf, engine: EngineConfig) -> Self {
        Self { data_dir: None, port, presets_dir, library: None, engine, hub: AudioHub::global(), inputs: None, waits: Waits::default(), profile: ToolProfile::All }
    }
}

/// Which window a connection or a key belongs to: the `window` its `/health` gave.
pub type WindowId = Option<Arc<str>>;

/// What `/health` on `127.0.0.1:<port>` said, when our own server answered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    /// Compiled version reported by this window, when available.
    pub version: Option<String>,
    /// The id of the window that answered, new each time one starts; `None` from a build that
    /// gives none.
    pub window: WindowId,
    /// Why the GUI's MIDI worker is not alive, when `/health` says it is not; `None` when it is
    /// alive, or when the answer has no worker field.
    pub worker_down: Option<String>,
    /// Why the GUI runs offline though it asked for MIDI (`/health`'s `midi_refusal`, naming the
    /// process that holds the lock); `None` while it may drive the synth, or when the answer has
    /// no such field.
    pub midi_refusal: Option<String>,
}

/// The longest [`health`] waits for an answer.
pub const HEALTH_WAIT: Duration = Duration::from_millis(800);

/// `/health` on `127.0.0.1:<port>`, within [`HEALTH_WAIT`]; `None` when nothing answers or what
/// answers is not this workstation.
pub async fn health(port: u16) -> Option<Health> {
    let attempt = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        s.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await.ok()?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.ok()?;
        let text = String::from_utf8_lossy(&buf).to_string();
        if !text.contains(SERVICE_ID) {
            return None;
        }
        let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        let answer = serde_json::from_str::<serde_json::Value>(body).unwrap_or_default();
        let worker = &answer["worker"];
        let worker_down = (worker["alive"].as_bool() == Some(false)).then(|| {
            let state = worker["state"].as_str().unwrap_or("not alive");
            match worker["reason"].as_str() {
                Some(why) => format!("{state}: {why}"),
                None => state.to_string(),
            }
        });
        let midi_refusal = answer["midi_refusal"]["reason"].as_str().map(str::to_string);
        let version = answer["version"].as_str().map(str::to_owned);
        Some(Health { window: answer["window"].as_str().map(Arc::from), worker_down, midi_refusal, version })
    };
    tokio::time::timeout(HEALTH_WAIT, attempt).await.ok().flatten()
}

/// True when our own server answers `/health` on `127.0.0.1:<port>`.
pub async fn probe(port: u16) -> bool {
    health(port).await.is_some()
}

/// The tool calls that stop the sound or read the state. They get [`Waits::stop_call`], and
/// they still go to a GUI whose MIDI worker is down: each says so in its own answer (PANIC
/// answers "not confirmed" with the worker's state), and they are how the person finds out.
pub const STOP_AND_READ: [&str; 5] = ["stop_trajectory_and_panic", "cancel_job", "get_job", "get_synth_status_and_patch", "release_control"];

/// The longest a tool call other than a stop or a read waits for an engine to take the synth
/// before it is refused naming the holder: the GUI's, while its `/health` reports a MIDI refusal
/// ([`StdioBridge::gui_worker_down`]), or this bridge's headless engine, while another process
/// holds the MIDI lock and no GUI answers ([`StdioBridge::local_may_play`]). An engine refused the
/// lock tries it again every `ps3300_midi::authority::RETRY_EVERY` (250 ms). At a handover the
/// headless engine has let go once `StdioBridge::stop_local` returns (it waits for the worker's
/// end), so the GUI holds the synth within one retry; four retries leave room for a slow `/health`.
/// Past that another process holds the lock, and the call is refused because an offline engine
/// cannot reach the synth.
///
/// The wait is counted from the first answer that names the refusal, and every `/health` asked
/// in it is cut at its end, so a call waits at most that first `/health` ([`HEALTH_WAIT`]) plus
/// this.
pub const MIDI_TAKE_WAIT: Duration = Duration::from_millis(ps3300_midi::authority::RETRY_EVERY.as_millis() as u64 * 4);
/// How often `/health` (or the headless engine's refusal) is read during [`MIDI_TAKE_WAIT`].
const MIDI_TAKE_POLL: Duration = Duration::from_millis(25);

/// Retries of a GUI call after the first try fails, each on a fresh connection.
const GUI_RETRIES: usize = 2;
const RETRY_PAUSE: Duration = Duration::from_millis(250);

/// `request`, or a [`ServiceError::Timeout`] once `wait` has passed, as rmcp's own request
/// timeout reports it. Dropping a tool call that has not answered sends the GUI
/// `notifications/cancelled` (rmcp's cancel-on-drop guard in `call_tool_once`); a keyed call
/// runs on in the GUI's own task regardless (`crate::idempotency`).
async fn within<T>(wait: Duration, request: impl std::future::Future<Output = Result<T, ServiceError>>) -> Result<T, ServiceError> {
    tokio::time::timeout(wait, request).await.unwrap_or(Err(ServiceError::Timeout { timeout: wait }))
}

/// Where a forwarded tool call ended up.
enum Forwarded {
    /// The GUI answered: its result, or the JSON-RPC error it sent back (a
    /// bad argument, an unknown tool). Either way it is the GUI's answer.
    Answered(Result<CallToolResponse, ErrorData>),
    /// No GUI was reached, so nothing was sent; the headless engine may run it.
    NoGui,
    /// Sent to the GUI, then the connection failed on every retry, or the GUI did not answer
    /// within its wait.
    Lost(String),
    /// Not sent: the GUI is there but cannot take it (its MIDI worker is down, or it did not
    /// finish the handshake). It is not run here either, since the GUI holds the synth.
    Refused(String),
    /// Not sent: a call under the same key has gone to another side since this one looked, so the
    /// key is looked up again.
    KeyMoved,
}

/// What a tool call finds on the headless engine ([`StdioBridge::local_may_play`]).
enum LocalMidi {
    /// It may run there.
    Ready,
    /// The engine is refused the MIDI lock, and a GUI answers now: the call goes there.
    GuiAnswers,
    /// Still refused at the end of the wait, with no GUI: why, naming the holder.
    Refused(String),
}

/// What a request finds when it looks for the GUI.
enum Link {
    /// A connection to the GUI, with the answer to the resources/subscribe a new connection sent
    /// when clients were watching (`None` when nothing was sent on it here).
    Gui(Gui, Option<Result<(), ErrorData>>),
    /// No GUI answered `/health`, so nothing can have been sent.
    NoGui,
    /// The GUI answered `/health` but cannot accept this request. Contains the reason.
    Unusable(String),
}

/// True for the errors that mean the connection to the GUI failed, which are
/// worth a retry on a fresh one. Anything else is the GUI's own answer.
fn connection_failed(e: &ServiceError) -> bool {
    matches!(e, ServiceError::TransportSend(_) | ServiceError::TransportClosed | ServiceError::Timeout { .. })
}

/// Put `profile` in a forwarded request's `_meta` (`crate::server::PROFILE_META`), replacing any
/// the client sent, so the GUI answers it under the bridge's profile rather than its own.
fn stamp_profile(meta: &mut Option<rmcp::model::RequestMetaObject>, profile: ToolProfile) {
    meta.get_or_insert_with(Default::default).insert(PROFILE_META.to_string(), serde_json::Value::String(profile.name().to_string()));
}

/// The side a client-supplied key was sent to. Each server forgets its keys when it ends, so the
/// side is that one run of it: a window opened again, or a headless engine started again, would
/// run the call a second time.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    Gui(WindowId),
    /// The headless engine of that number ([`Headless::number`]).
    Local(u64),
}

/// A client-supplied key as the bridge remembers it.
struct KeyRoute {
    route: Route,
    /// Calls under the key that have not ended. More than one when a retry overlaps the first.
    running: usize,
    /// When the last of them ended; [`idempotency::KEY_TTL`] counts from here.
    ended: Instant,
}

impl KeyRoute {
    fn expired(&self) -> bool {
        self.running == 0 && self.ended.elapsed() >= idempotency::KEY_TTL
    }
}

/// One call under a client-supplied key ([`StdioBridge::hold_route`]). The key's time starts when
/// the call ends, which is when this is dropped, however the call ends.
struct RouteHold {
    inner: Arc<Inner>,
    key: String,
}

impl Drop for RouteHold {
    fn drop(&mut self) {
        if let Some(r) = lock(&self.inner.routes, "bridge routes").get_mut(&self.key) {
            r.running = r.running.saturating_sub(1);
            r.ended = Instant::now();
        }
    }
}

/// A call on the headless engine ([`StdioBridge::begin_local`]). The engine is not handed over
/// while one lives.
struct LocalRun {
    inner: Arc<Inner>,
    /// The engine's [`Headless::number`].
    engine: u64,
}

impl Drop for LocalRun {
    fn drop(&mut self) {
        self.inner.local_runs.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The headless engine, and whether one may start. One lock holds both, so a request that found no
/// GUI cannot start an engine beside the connection another request has made since.
#[derive(Default)]
struct Headless {
    server: Option<Ps3300McpServer>,
    /// The looking after the engine's inputs, and the home that does it.
    inputs: Option<(Arc<SettingsHome>, Looking)>,
    /// Counts the engines started, so a key is not taken from one to the next.
    number: u64,
    /// The synth was handed to a GUI ([`StdioBridge::take_idle_local`]) and none starts, until a
    /// request that finds the connection gone says so ([`StdioBridge::connect`]).
    handed_over: bool,
}

/// The headless engine still runs something a client waits on, so it was not taken
/// ([`StdioBridge::take_idle_local`]).
struct StillRunning;

/// A headless engine and the looking after its inputs, taken out of the bridge and not stopped yet.
struct LocalStop {
    server: Option<Ps3300McpServer>,
    inputs: Option<(Arc<SettingsHome>, Looking)>,
}

/// How long an ending bridge waits for a recording on its engine to be closed, as the window does.
const RECORDING_CLOSE_WAIT: Duration = Duration::from_secs(5);

impl LocalStop {
    /// Stop the engine and close its inputs. It waits on the calling thread for the MIDI worker.
    ///
    /// A policy run still going has its own values on the synth, a saved sentence nearly a whole
    /// patch with every volume shut. PANIC puts the sound from before the run back first, so the
    /// stop's last flush sends that sound and leaves it for the process that drives the synth next.
    /// With no run it is left out: it would throw away the 10-bit return of a run that has just
    /// ended, which the flush can still send.
    fn stop(self) {
        if let Some(s) = self.server {
            if s.engine().read(|state| state.run_going()) {
                tracing::info!("the client went away during a policy run, so PANIC puts back the sound from before it");
                s.engine().stop_and_panic();
            }
            s.engine().shutdown();
        }
        if let Some((home, looking)) = self.inputs {
            home.stop_inputs(looking);
        }
    }
}

/// Where a forwarded request other than a tool call ended up.
enum Asked<T> {
    /// Sent to the GUI: its answer, its error, or the lost connection, as the answer to give.
    Sent(Result<T, ErrorData>),
    /// No connection to the GUI could be made, so nothing was sent.
    NoGui,
}

/// A client of the bridge that asked to hear when the live patch changes.
#[derive(Clone)]
enum Watcher {
    /// resources/subscribe: notified through its session's peer.
    Subscribed(Peer<RoleServer>),
    /// subscriptions/listen (protocol 2026-07-28): notified on its stream.
    Listening(SubscriptionSink),
}

/// Who hears live patch updates, each under an id of its own. Shared with the GUI connection's
/// handler, which passes the GUI's notifications on.
type Watchers = Arc<Mutex<Vec<(u64, Watcher)>>>;

/// Tell every watcher the live patch changed, and drop the ones that can no longer be told.
/// False once nobody is left.
async fn notify_watchers(watchers: &Watchers) -> bool {
    tell_each(watchers, |w| async move {
        match w {
            Watcher::Subscribed(peer) => peer.notify_resource_updated(ResourceUpdatedNotificationParam::new(resources::LIVE_PATCH_URI)).await.is_ok(),
            Watcher::Listening(sink) => sink.notify_resource_updated(resources::LIVE_PATCH_URI).await.is_ok(),
        }
    })
    .await
}

/// Call `send` for every entry of `list` and drop the entries it failed for. The list may change
/// while the sends are awaited (a stream closed, an unsubscribe), so an entry is dropped by its
/// id. False once the list is empty.
async fn tell_each<T, F, Fut>(list: &Mutex<Vec<(u64, T)>>, mut send: F) -> bool
where
    T: Clone,
    F: FnMut(T) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let now: Vec<(u64, T)> = lock(list, "bridge watchers").clone();
    let mut gone = Vec::new();
    for (id, w) in now {
        if !send(w).await {
            gone.push(id);
        }
    }
    let mut list = lock(list, "bridge watchers");
    list.retain(|(id, _)| !gone.contains(id));
    !list.is_empty()
}

/// The bridge's side of its connection to the GUI: it passes the GUI's live patch updates on to
/// the bridge's watchers.
#[derive(Clone)]
struct Relay {
    watchers: Watchers,
}

impl ClientHandler for Relay {
    async fn on_resource_updated(&self, params: ResourceUpdatedNotificationParam, _context: NotificationContext<RoleClient>) {
        if params.uri == resources::LIVE_PATCH_URI {
            notify_watchers(&self.watchers).await;
        }
    }

    fn get_info(&self) -> ClientConfig {
        ClientConfig::default()
    }
}

/// Whether a connection's GUI has been sent resources/subscribe and answered it. Held across the
/// subscribe and the unsubscribe, so they reach the GUI in the order they were decided.
type Subscribed = Arc<tokio::sync::Mutex<bool>>;

/// The open connection to the GUI.
struct Remote {
    service: RunningService<RoleClient, Relay>,
    /// The window it was made to, which it names on every request (`crate::http::WINDOW_HEADER`),
    /// so it opens no new session on another window that serves the port later.
    window: WindowId,
    /// Whether the GUI was sent resources/subscribe on this connection.
    subscribed: Subscribed,
}

impl Remote {
    fn is_closed(&self) -> bool {
        self.service.is_closed()
    }

    async fn cancel(self) -> Result<rmcp::service::QuitReason, tokio::task::JoinError> {
        self.service.cancel().await
    }
}

/// A usable connection to the GUI, as handed out for one request.
#[derive(Clone)]
struct Gui {
    peer: Peer<RoleClient>,
    window: WindowId,
    subscribed: Subscribed,
}

struct Inner {
    opts: StdioOptions,
    remote: tokio::sync::Mutex<Option<Remote>>,
    /// One handshake with the GUI at a time. `remote` is not held across it.
    connecting: tokio::sync::Mutex<()>,
    local: Mutex<Headless>,
    /// The gap between a request being told there is no GUI and its asking for the headless
    /// engine, for a test to hold open.
    #[cfg(test)]
    gap: tests::Gap,
    /// Calls on the headless engine now ([`LocalRun`]). Raised only under `local`'s lock, where the
    /// handover reads it, so a call either starts before the engine is taken or finds it gone.
    local_runs: AtomicUsize,
    /// Client-supplied keys and the side each went to, until [`idempotency::KEY_TTL`] after the
    /// key's last call ended, and at most [`idempotency::MAX_KEYS`] of those that have ended.
    routes: Mutex<HashMap<String, KeyRoute>>,
    /// The bridge's clients that watch the live patch.
    watchers: Watchers,
    /// Ids for watchers.
    next_watcher: AtomicU64,
    /// Stops the watch of the headless engine's live patch, if one runs.
    live_watch: Mutex<Option<CancellationToken>>,
    /// The jobs every headless engine runs, kept here so a finished job's result outlives the
    /// engine that ran it.
    jobs: Jobs,
}

#[derive(Clone)]
pub struct StdioBridge {
    inner: Arc<Inner>,
}

impl StdioBridge {
    pub fn new(opts: StdioOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                opts,
                remote: tokio::sync::Mutex::new(None),
                connecting: tokio::sync::Mutex::new(()),
                local: Mutex::default(),
                #[cfg(test)]
                gap: tests::Gap::default(),
                local_runs: AtomicUsize::new(0),
                routes: Mutex::new(HashMap::new()),
                watchers: Arc::new(Mutex::new(Vec::new())),
                next_watcher: AtomicU64::new(1),
                live_watch: Mutex::new(None),
                jobs: Jobs::with_prefix(jobs::HEADLESS_PREFIX),
            }),
        }
    }

    /// get_job's answer for a job the headless engine ran, from the bridge's own list, whether
    /// or not that engine still runs. `None` for any other call, which goes the usual way.
    fn held_job(&self, request: &CallToolRequestParams) -> Option<Result<CallToolResponse, ErrorData>> {
        if request.name != "get_job" {
            return None;
        }
        let args = serde_json::Value::Object(request.arguments.clone().unwrap_or_default());
        let params: GetJobParams = serde_json::from_value(args).ok()?;
        let id = params.job_id.as_deref().map(str::trim).filter(|id| !id.is_empty())?;
        self.inner.jobs.get(id)?;
        Some(crate::server::job_answer(&self.inner.jobs, None, &params).map(Into::into))
    }

    fn watched(&self) -> bool {
        !lock(&self.inner.watchers, "bridge watchers").is_empty()
    }

    fn drop_watcher(&self, id: u64) {
        lock(&self.inner.watchers, "bridge watchers").retain(|(i, _)| *i != id);
    }

    fn route_of(&self, key: &str) -> Option<Route> {
        let routes = lock(&self.inner.routes, "bridge routes");
        routes.get(key).filter(|r| !r.expired()).map(|r| r.route.clone())
    }

    /// Remember the side `key` goes to, from before its call is sent there, and hold it until the
    /// call ends. A key keeps its first side: asked for another, this holds nothing and gives that
    /// one, so of two calls that both found the key new only one side is used. Past the limit the
    /// one that ended first is dropped; one still running never is.
    fn hold_route(&self, key: &str, route: Route) -> Result<RouteHold, Route> {
        let mut routes = lock(&self.inner.routes, "bridge routes");
        routes.retain(|_, r| !r.expired());
        if let Some(first) = routes.get(key).filter(|r| r.route != route) {
            return Err(first.route.clone());
        }
        if !routes.contains_key(key) && routes.len() >= idempotency::MAX_KEYS {
            let oldest = routes.iter().filter(|(_, r)| r.running == 0).min_by_key(|(_, r)| r.ended).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                routes.remove(&k);
            }
        }
        routes.entry(key.to_string()).or_insert(KeyRoute { route, running: 0, ended: Instant::now() }).running += 1;
        Ok(RouteHold { inner: self.inner.clone(), key: key.to_string() })
    }

    /// Count a call on the headless engine `server`, so no handover stops it until the call ends.
    /// `None` when that engine has been handed over or stopped since `server` was read.
    fn begin_local(&self, server: &Ps3300McpServer) -> Option<LocalRun> {
        let local = lock(&self.inner.local, "bridge headless engine");
        local.server.as_ref().filter(|l| Arc::ptr_eq(l.engine(), server.engine()))?;
        self.inner.local_runs.fetch_add(1, Ordering::SeqCst);
        Some(LocalRun { inner: self.inner.clone(), engine: local.number })
    }

    /// Run a tool call on the headless engine. It runs in a task of its own, so the engine and the
    /// key (`held`) are held until it ends though its client has gone.
    async fn call_local(
        local: Ps3300McpServer,
        held: (LocalRun, Option<RouteHold>),
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.clone();
        let task = tokio::spawn(async move {
            let answer = local.call_tool(request, context).await;
            drop(held);
            answer
        });
        task.await.unwrap_or_else(|e| Err(ErrorData::internal_error(format!("{name} ended without an answer: {e}"), None)))
    }

    /// The headless engine's server, if it is running.
    fn running_local(&self) -> Option<Ps3300McpServer> {
        lock(&self.inner.local, "bridge headless engine").server.clone()
    }

    /// The open connection to the GUI, if there is one that has not closed.
    async fn open_gui(&self) -> Option<Gui> {
        let guard = self.inner.remote.lock().await;
        let open = guard.as_ref().filter(|r| !r.is_closed())?;
        Some(Gui { peer: open.service.peer().clone(), window: open.window.clone(), subscribed: open.subscribed.clone() })
    }

    /// Drop the open connection when another window than the one it was made to answers now, so the
    /// request that asks makes a new one. With no answer it stays: the window may only be busy. The
    /// window can still change after this look; the connection then opens nothing on the new one.
    async fn drop_replaced(&self) {
        let Some(gui) = self.open_gui().await else { return };
        let port = self.inner.opts.port;
        let Some(now) = health(port).await.filter(|h| h.window != gui.window) else { return };
        let gone = self.inner.remote.lock().await.take_if(|r| r.window != now.window);
        if gone.is_some() {
            tracing::info!("another PS-3300 GUI answers on port {port} than the one the bridge was connected to; connecting to it");
        }
    }

    /// The connection to the GUI: the open one, else a new one when the GUI answers `/health` and
    /// finishes the handshake within [`Waits::handshake`]. A new connection takes over the live
    /// patch watch from the headless engine, which it stops.
    ///
    /// One handshake runs at a time (`connecting`); `remote` is taken only to read the open
    /// connection and to store the new one, never across the handshake, so a request that drops a
    /// failed connection, and the session's end, do not wait on a GUI that does not answer. A
    /// caller that waited for another's handshake uses the connection it made.
    async fn connect(&self) -> Link {
        if let Some(gui) = self.open_gui().await {
            return Link::Gui(gui, None);
        }
        let _one = self.inner.connecting.lock().await;
        if let Some(gui) = self.open_gui().await {
            return Link::Gui(gui, None);
        }
        // No connection is open and, with `connecting` held, none is being made, so a headless
        // engine may start again. One made before the caller asks for it forbids that anew.
        lock(&self.inner.local, "bridge headless engine").handed_over = false;
        // Switching to the GUI stops the headless engine; not while it is still running a call
        // (a take, say), a job or a session recording, which would end without a report. A
        // finished job's result stays in the bridge's job list, so it does not hold the switch.
        if self.running_local().is_some_and(|l| l.still_running()) {
            return Link::NoGui;
        }
        let port = self.inner.opts.port;
        let Some(Health { window, version, .. }) = health(port).await else { return Link::NoGui };
        let mismatch = |version: &str| self.unusable(format!(
            "Window build {version} differs from bridge build {}. Use the bridge from the same installation", crate::BUILD_VERSION
        ));
        if let Some(version) = version.as_deref()
            && version != crate::BUILD_VERSION
        {
            return mismatch(version);
        }
        let mut config = StreamableHttpClientTransportConfig::with_uri(format!("http://127.0.0.1:{port}/mcp"));
        if let Some(id) = window.as_deref().and_then(|w| HeaderValue::from_str(w).ok()) {
            config.custom_headers.insert(HeaderName::from_static(crate::http::WINDOW_HEADER), id);
        }
        let transport = StreamableHttpClientTransport::from_config(config);
        let wait = self.inner.opts.waits.handshake;
        // Dropped at the wait, the handshake drops its transport, whose worker stops with it.
        let service = match tokio::time::timeout(wait, (Relay { watchers: self.inner.watchers.clone() }).serve(transport)).await {
            Ok(Ok(service)) => service,
            Ok(Err(e)) => return self.unusable(format!("the PS-3300 GUI on port {port} answered /health, then the MCP handshake failed ({e})")),
            Err(_) => {
                return self.unusable(format!(
                    "the PS-3300 GUI on port {port} answered /health, then did not finish the MCP handshake within {} s",
                    wait.as_secs_f32()
                ));
            }
        };
        // Check the peer that actually answered initialization as well as the earlier probe.
        // A mismatch is a refusal, never permission to open another MIDI worker.
        let peer = service.peer_info();
        let remote = peer.as_ref().and_then(|p| p.server_info.as_ref()).map(|s| s.version.as_str());
        if remote != Some(crate::BUILD_VERSION) {
            service.cancellation_token().cancel();
            return mismatch(remote.unwrap_or("unknown"));
        }
        // Take the slot before the engine. A tool whose wait ends can drop connect at any await,
        // so nothing may suspend between taking that engine and arranging for it to stop.
        let mut slot = self.inner.remote.lock().await;
        // Asked again, in one step with the taking: a call may have started on the headless engine
        // during the probe and the handshake. The GUI then waits for the next request.
        let stop = match self.take_idle_local() {
            Ok(stop) => stop,
            Err(StillRunning) => {
                tracing::info!("the PS-3300 GUI on port {port} is up, but a call started on the headless engine meanwhile; the synth stays here until it ends");
                tokio::spawn(async move { service.cancel().await });
                return Link::NoGui;
            }
        };
        tracing::info!("forwarding tool calls to the running PS-3300 GUI on port {port}");
        let gui = Gui { peer: service.peer().clone(), window: window.clone(), subscribed: Subscribed::default() };
        *slot = Some(Remote { service, window, subscribed: gui.subscribed.clone() });
        drop(slot);
        // Once published, the handover belongs to the bridge even if this caller times out.
        tokio::spawn(self.clone().finish_handover(stop, gui)).await.unwrap_or_else(|e| self.unusable(format!("GUI handover failed ({e})")))
    }

    async fn finish_handover(self, stop: LocalStop, gui: Gui) -> Link {
        self.finish_stop(stop).await;
        let moved = if self.watched() {
            // The watchers followed the headless engine until now; the GUI tells them from here on.
            let moved = self.subscribe_gui(&gui).await;
            if let Err(e) = &moved {
                tracing::warn!("the live patch watch did not move to the GUI: {}", e.message);
            }
            Some(moved)
        } else {
            None
        };
        Link::Gui(gui, moved)
    }

    /// [`Link::Unusable`] for `why`, logged as a refusal.
    fn unusable(&self, why: String) -> Link {
        tracing::warn!("{why}; refused, not run here, since the GUI holds the synth");
        Link::Unusable(format!(
            "{why}. Nothing was sent, and it is not run here instead, because the GUI holds the synth. Ask again, or restart the GUI"
        ))
    }

    /// Send `request` to the GUI when a connection to it can be made, and wait for its answer at
    /// most [`Waits::request`]. What comes back once it was sent is the answer: an error the GUI
    /// sends as it came, a failed connection or a GUI that did not answer in time as an error that
    /// says it may have reached the GUI. A failed connection is dropped, so the next request
    /// connects again.
    async fn ask_gui<T, F, Fut>(&self, what: &str, send: F) -> Asked<T>
    where
        F: FnOnce(Peer<RoleClient>) -> Fut,
        Fut: std::future::Future<Output = Result<T, ServiceError>>,
    {
        self.drop_replaced().await;
        let gui = match self.connect().await {
            Link::Gui(gui, _) => gui,
            Link::NoGui => return Asked::NoGui,
            Link::Unusable(why) => return Asked::Sent(Err(ErrorData::internal_error(why, None))),
        };
        Asked::Sent(match within(self.inner.opts.waits.request, send(gui.peer)).await {
            Ok(r) => Ok(r),
            Err(e) => Err(self.after_send(what, e).await),
        })
    }

    /// The error to give for `e`, which came back after `what` was sent to the GUI.
    async fn after_send(&self, what: &str, e: ServiceError) -> ErrorData {
        if let ServiceError::McpError(e) = e {
            return e;
        }
        if connection_failed(&e) {
            self.inner.remote.lock().await.take();
        }
        ErrorData::internal_error(
            format!(
                "{what} was sent to the PS-3300 GUI on port {}, which did not answer ({e}). It is not answered here \
                 instead, because the GUI owns the synth; ask again.",
                self.inner.opts.port
            ),
            None,
        )
    }

    /// The headless engine for a request that was told there is no GUI, started if none runs.
    /// `None` when another request has handed the synth to a GUI since: ask for the GUI again.
    async fn local(&self) -> Option<Ps3300McpServer> {
        #[cfg(test)]
        self.inner.gap.pass().await;
        let (server, started) = {
            let mut guard = lock(&self.inner.local, "bridge headless engine");
            if guard.handed_over {
                return None;
            }
            let started = guard.server.is_none();
            guard.number += u64::from(started);
            let server = guard
                .server
                .get_or_insert_with(|| {
                    tracing::info!("no GUI on port {}; starting headless engine", self.inner.opts.port);
                    Ps3300McpServer::with_hub(
                        self.inner.opts.data_dir.as_deref(),
                        Engine::start(self.inner.opts.engine.clone()),
                        self.inner.opts.library.clone().unwrap_or_else(|| PresetLibrary::new(self.inner.opts.presets_dir.clone())),
                        self.inner.opts.hub.clone(),
                    )
                    .with_jobs(self.inner.jobs.clone())
                    .with_profile(self.inner.opts.profile)
                })
                .clone();
            if started {
                // Under the engine's lock, so a stop that comes before the input opens ends it too.
                guard.inputs = self.inner.opts.inputs.clone().map(|home| {
                    let looking = home.start_inputs(AtLaunch::default());
                    (home, looking)
                });
            }
            (server, started)
        };
        if started && self.watched() {
            // The GUI watched the live patch for the watchers; now the headless engine owns it.
            self.watch_local(&server);
        }
        Some(server)
    }

    /// Watch the headless engine's live patch for the watchers, unless a watch runs already.
    fn watch_local(&self, local: &Ps3300McpServer) {
        let mut slot = lock(&self.inner.live_watch, "bridge live patch watch");
        if slot.as_ref().is_some_and(|t| !t.is_cancelled()) {
            return;
        }
        // Handed over since the caller read it: the new connection to the GUI took the watchers. A
        // watch left on a stopped engine would keep the next one from getting its own.
        if !self.running_local().is_some_and(|l| Arc::ptr_eq(l.engine(), local.engine())) {
            return;
        }
        let stop = CancellationToken::new();
        *slot = Some(stop.clone());
        let engine = local.engine().clone();
        let (watchers, inner, watch) = (self.inner.watchers.clone(), Arc::downgrade(&self.inner), stop.clone());
        tokio::spawn(resources::watch(
            move || std::future::ready(Some(resources::live_patch_text(&engine))),
            move || {
                let (watchers, bridge, watch) = (watchers.clone(), inner.upgrade().map(|inner| StdioBridge { inner }), watch.clone());
                async move { notify_watchers(&watchers).await || bridge.is_some_and(|b| b.keep_local_watch(&watch)) }
            },
            stop,
        ));
    }

    /// Whether the headless watch `stop` goes on once it has found nobody to tell: when a client has
    /// begun to watch since, yes. Else it is over, and says so on its token before this lets go of
    /// the slot. A client is put in the list before it asks for a watch ([`Self::watch_local`]), so
    /// it is seen here or finds the token cancelled and starts a watch of its own.
    fn keep_local_watch(&self, stop: &CancellationToken) -> bool {
        let _slot = lock(&self.inner.live_watch, "bridge live patch watch");
        if self.watched() {
            return true;
        }
        stop.cancel();
        false
    }

    fn stop_local_watch(&self) {
        if let Some(stop) = lock(&self.inner.live_watch, "bridge live patch watch").take() {
            stop.cancel();
        }
    }

    /// Stop the headless watch if nobody watches, looked at under the slot's lock for the reason
    /// [`Self::keep_local_watch`] gives. False when a client watches.
    fn stop_unwatched_local(&self) -> bool {
        let mut slot = lock(&self.inner.live_watch, "bridge live patch watch");
        if self.watched() {
            return false;
        }
        if let Some(stop) = slot.take() {
            stop.cancel();
        }
        true
    }

    /// Send resources/subscribe for the live patch on `gui`'s connection, once per connection,
    /// waiting at most [`Waits::request`]. A client that asks while another's subscribe is on its
    /// way waits for that answer.
    #[allow(deprecated)]
    async fn subscribe_gui(&self, gui: &Gui) -> Result<(), ErrorData> {
        let mut subscribed = gui.subscribed.lock().await;
        if *subscribed {
            return Ok(());
        }
        match within(self.inner.opts.waits.request, gui.peer.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI))).await {
            Ok(()) => {
                *subscribed = true;
                Ok(())
            }
            Err(e) => Err(self.after_send("resources/subscribe", e).await),
        }
    }

    /// Make the side that owns the synth tell the watchers when the live patch changes: the GUI
    /// through its own subscription, else the headless engine through a watch here. A new
    /// connection that already sent resources/subscribe gives that answer; it is not sent again.
    async fn feed_watchers(&self) -> Result<(), ErrorData> {
        self.drop_replaced().await;
        loop {
            match self.connect().await {
                Link::Gui(_, Some(moved)) => return moved,
                Link::Gui(gui, None) => return self.subscribe_gui(&gui).await,
                Link::Unusable(why) => return Err(ErrorData::internal_error(why, None)),
                Link::NoGui => {
                    if let Some(local) = self.local().await {
                        self.watch_local(&local);
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Once nobody watches: stop the headless watch, and unsubscribe from the GUI on the
    /// connection that subscribed, if it is still open. A client may begin to watch at any point of
    /// this. It is put in the list before it asks to be fed, so with the connection's subscription
    /// held it is either seen here, and the GUI is not unsubscribed, or waits and subscribes again.
    #[allow(deprecated)]
    async fn stop_feeding(&self) -> Result<(), ErrorData> {
        if !self.stop_unwatched_local() {
            return Ok(());
        }
        self.drop_replaced().await;
        let Some(gui) = self.open_gui().await else { return Ok(()) };
        let mut subscribed = gui.subscribed.lock().await;
        if !*subscribed || self.watched() {
            return Ok(());
        }
        *subscribed = false;
        match within(self.inner.opts.waits.request, gui.peer.unsubscribe(UnsubscribeRequestParams::new(resources::LIVE_PATCH_URI))).await {
            Ok(()) => Ok(()),
            Err(e) => Err(self.after_send("resources/unsubscribe", e).await),
        }
    }

    /// How long the bridge waits for the GUI's answer to the tool `name`.
    fn call_wait(&self, name: &str) -> Duration {
        let waits = self.inner.opts.waits;
        if STOP_AND_READ.contains(&name) { waits.stop_call } else { waits.call }
    }

    /// Why a tool call other than a stop or a read is not sent to the GUI now: its `/health` says
    /// its MIDI worker is not alive. `None` when it is alive, or `/health` did not answer (the
    /// call's own wait covers a GUI that is not answering). The worker can still die between this
    /// check and the call; the GUI's own tools say so from there (PANIC answers "not confirmed").
    ///
    /// Nor while the GUI's `/health` reports a MIDI refusal: its engine runs offline
    /// because another process holds the MIDI lock. At a handover that is this bridge's own
    /// headless engine for up to one `RETRY_EVERY` after `stop_local`, so the call waits for the
    /// refusal to clear, at most [`MIDI_TAKE_WAIT`] from the first answer that named it, asking
    /// `/health` every [`MIDI_TAKE_POLL`]; still refused, it is not sent, and the answer names the
    /// holder last seen. A `/health` in the wait that does not answer, or not before the wait's
    /// end, says nothing about the lock: the GUI was last seen refused, so the wait goes on and the
    /// call is not sent on it. The GUI can lose the lock again between this check and the call;
    /// its own status then names the holder.
    async fn gui_worker_down(&self, name: &str) -> Option<String> {
        if STOP_AND_READ.contains(&name) {
            return None;
        }
        let port = self.inner.opts.port;
        let mut seen = health(port).await?;
        let mut deadline = None;
        loop {
            if let Some(down) = seen.worker_down.take() {
                let why = format!(
                    "{name} was not sent: the PS-3300 GUI on port {port} answers, but its MIDI worker is not alive ({down}), so \
                     nothing it is sent reaches the synth. It is not run here either, because the GUI holds the synth. Restart the \
                     GUI; stop_trajectory_and_panic and get_synth_status_and_patch still go through"
                );
                tracing::warn!("{why}");
                return Some(why);
            }
            let Some(refused) = seen.midi_refusal.clone() else {
                if deadline.is_some() {
                    tracing::info!("the PS-3300 GUI took the synth while {name} waited; sending it");
                }
                return None;
            };
            let until = *deadline.get_or_insert_with(|| tokio::time::Instant::now() + MIDI_TAKE_WAIT);
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                let why = format!(
                    "{name} was not sent: the PS-3300 GUI on port {port} answers, but runs offline because it cannot take the \
                     synth ({refused}), so nothing it is sent reaches the synth. The bridge waited {} ms for the GUI to take it. \
                     It is not run here either, because this bridge sends its calls to the GUI while one answers. Stop the \
                     process that holds the synth, then ask again; stop_trajectory_and_panic and get_synth_status_and_patch \
                     still go through",
                    MIDI_TAKE_WAIT.as_millis()
                );
                tracing::warn!("{why}");
                return Some(why);
            }
            tokio::time::sleep(MIDI_TAKE_POLL.min(left)).await;
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            // No answer, or none before the wait's end: the refusal last seen stands, and the wait
            // goes on to its end.
            if let Ok(Some(h)) = tokio::time::timeout(left, health(port)).await {
                seen = h;
            }
        }
    }

    /// Whether the tool `name` may run on the headless engine `local` now. A stop or a read may, and
    /// so may anything while that engine may drive the synth (MIDI not asked for, or the lock held).
    ///
    /// While another process holds the MIDI lock, the engine runs offline. Nothing it
    /// plays or changes reaches the synth, and an edit made there is dropped when it stops. That
    /// happens when the window takes the lock as it starts, before its HTTP server answers or when
    /// it cannot bind the port (no GUI answers, so the call lands here), and when a spike or a
    /// second workstation holds the synth. So the call waits at most [`MIDI_TAKE_WAIT`], reading
    /// the engine's refusal and asking for a GUI every [`MIDI_TAKE_POLL`] (each ask cut at the
    /// wait's end): the engine takes the lock, and the call runs here; a GUI answers, and the call
    /// goes there; neither, and it is refused naming the holder. A refused call ran nowhere, so the
    /// next stop of this engine drops nothing it was asked to do.
    async fn local_may_play(&self, name: &str, local: &Ps3300McpServer) -> LocalMidi {
        if STOP_AND_READ.contains(&name) {
            return LocalMidi::Ready;
        }
        let engine = local.engine();
        let Some(mut refused) = engine.midi_refusal() else { return LocalMidi::Ready };
        let port = self.inner.opts.port;
        let until = tokio::time::Instant::now() + MIDI_TAKE_WAIT;
        loop {
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                let why = format!(
                    "{name} was not run: this bridge's headless engine cannot take the synth ({refused}), so nothing it plays or \
                     changes reaches the synth, and an edit made there would be dropped when it stops. No PS-3300 GUI answered \
                     on port {port} in the {} ms the bridge waited. If the PS-3300 window is starting, ask again once it serves \
                     MCP; otherwise stop the process that holds the synth. stop_trajectory_and_panic and \
                     get_synth_status_and_patch still go through",
                    MIDI_TAKE_WAIT.as_millis()
                );
                tracing::warn!("{why}");
                return LocalMidi::Refused(why);
            }
            tokio::time::sleep(MIDI_TAKE_POLL.min(left)).await;
            match engine.midi_refusal() {
                None => {
                    tracing::info!("the headless engine took the synth while {name} waited; running it");
                    return LocalMidi::Ready;
                }
                Some(r) => refused = r,
            }
            let left = until.saturating_duration_since(tokio::time::Instant::now());
            if tokio::time::timeout(left, probe(port)).await.unwrap_or(false) {
                tracing::info!("a PS-3300 GUI answers on port {port} while {name} waited on the headless engine's MIDI refusal; sending it there");
                return LocalMidi::GuiAnswers;
            }
        }
    }

    fn unsent_tool(name: &str, why: String) -> Forwarded {
        if name == "stop_trajectory_and_panic" {
            return Forwarded::Refused(format!("PANIC was not sent. If the synth still sounds, turn its volume down. {why}"));
        }
        Forwarded::Refused(why)
    }

    #[cfg(test)]
    async fn forward(&self, request: &CallToolRequestParams, client_key: Option<&str>, context: Option<&RequestContext<RoleServer>>) -> Forwarded {
        let deadline = tokio::time::Instant::now() + self.call_wait(&request.name);
        self.forward_until(request, client_key, context, deadline).await
    }

    /// Send a keyed tool call to the GUI, retrying on a failed connection
    /// with the same request and so the same key. Once a call has been sent
    /// it is never handed to the headless engine: the GUI may have run it, and
    /// running it here too would play a take twice. An error the GUI sends
    /// back is its answer: it is returned as is, and the connection is kept.
    /// A GUI that has not answered within the call's wait ([`Self::call_wait`])
    /// is not asked again: the call may still be running there. The client's own key, if it gave
    /// one, is remembered as the GUI's from before the first send until the last answer.
    ///
    /// The window that got the first send gets the retries: one opened since does not know the
    /// key, and would run the call again. A stop or a read ([`STOP_AND_READ`]) goes to whichever
    /// window answers, as running it twice does no harm, and its first retry does not pause.
    async fn forward_until(
        &self,
        request: &CallToolRequestParams,
        client_key: Option<&str>,
        context: Option<&RequestContext<RoleServer>>,
        deadline: tokio::time::Instant,
    ) -> Forwarded {
        let mut last_error = None;
        let mut held = None;
        let mut sent_to: Option<WindowId> = None;
        let wait = self.call_wait(&request.name);
        let stop_or_read = STOP_AND_READ.contains(&&*request.name);
        for attempt in 0..=GUI_RETRIES {
            let ready = async {
                if attempt == 0 && !stop_or_read {
                    self.drop_replaced().await;
                }
                let link = self.connect().await;
                if attempt == 0 && matches!(link, Link::Gui(..))
                    && let Some(why) = self.gui_worker_down(&request.name).await
                {
                    return Link::Unusable(why);
                }
                link
            };
            // timeout_at can poll a ready future at an expired deadline. Never send a late call.
            let link = match tokio::time::timeout_at(deadline, ready).await {
                Ok(link) if tokio::time::Instant::now() < deadline => link,
                _ if attempt > 0 => break, // A previous send may have run.
                _ => {
                    let why = format!(
                        "The bridge could not reach the PS-3300 GUI within {} s. Nothing was sent or run here. Check the GUI before trying again.",
                        wait.as_secs_f32()
                    );
                    tracing::warn!("{} refused: {why}", request.name);
                    return Self::unsent_tool(&request.name, why);
                }
            };
            let Gui { peer, window, .. } = match link {
                Link::Gui(gui, _) => gui,
                Link::Unusable(why) if attempt == 0 => return Self::unsent_tool(&request.name, why),
                Link::Unusable(_) | Link::NoGui => break,
            };
            if !stop_or_read && sent_to.as_ref().is_some_and(|first| *first != window) {
                last_error = last_error.map(|e| format!("{e}; another window answers now"));
                break;
            }
            // Taken as late as this: a call under the same key may have run on the headless engine
            // while this one waited to connect.
            if held.is_none()
                && let Some(key) = client_key
            {
                match self.hold_route(key, Route::Gui(window.clone())) {
                    Ok(hold) => held = Some(hold),
                    Err(_) => return Forwarded::KeyMoved,
                }
            }
            sent_to = Some(window);
            // Drop only this request on cancellation. rmcp's call_tool_once then sends
            // notifications/cancelled. Leave connection setup and any handover to finish.
            let call = within(deadline.saturating_duration_since(tokio::time::Instant::now()), peer.call_tool_once(request.clone()));
            let result = if let Some(stop) = context.and_then(|c| crate::server::disconnect::watch(request, c)) {
                tokio::select! {
                    biased;
                    () = stop.cancelled() => {
                        let what = if request.name == "replay_voice" { "voice replay request" } else { "output timing" };
                        tracing::warn!("the caller left or cancelled {what}, dropping the GUI request");
                        return Forwarded::Lost(format!("{what} cancelled"));
                    }
                    reply = call => reply,
                }
            } else {
                call.await
            };
            match result {
                Ok(r) => return Forwarded::Answered(Ok(r)),
                Err(ServiceError::McpError(e)) => return Forwarded::Answered(Err(e)),
                Err(ServiceError::Timeout { .. }) => {
                    self.inner.remote.lock().await.take();
                    return Forwarded::Lost(self.no_answer_within(&request.name, wait));
                }
                Err(e) if !connection_failed(&e) => {
                    let why = format!("the PS-3300 GUI answered {} with an error: {e}", request.name);
                    return Forwarded::Answered(Err(ErrorData::internal_error(why, None)));
                }
                Err(e) => {
                    tracing::warn!(attempt, "GUI call {} failed ({e}); retrying with the same idempotency key", request.name);
                    self.inner.remote.lock().await.take();
                    last_error = Some(e.to_string());
                    if attempt < GUI_RETRIES && !(stop_or_read && attempt == 0) {
                        if tokio::time::Instant::now() + RETRY_PAUSE >= deadline {
                            break;
                        }
                        tokio::time::sleep(RETRY_PAUSE).await;
                    }
                }
            }
        }
        match last_error {
            None => Forwarded::NoGui,
            Some(e) if request.name == "stop_trajectory_and_panic" => Forwarded::Lost(format!(
                "PANIC was sent to the PS-3300 GUI but no answer came back ({e}). The synth may still sound, so turn its volume down."
            )),
            Some(e) => Forwarded::Lost(format!(
                "{} was sent to the PS-3300 GUI on port {}, which stopped answering ({e}). It may have run there, so it is \
                 not run again here. Read get_synth_status_and_patch before calling it again.",
                request.name, self.inner.opts.port
            )),
        }
    }

    /// The answer for a tool call the GUI did not answer within `wait`, logged as a warning.
    fn no_answer_within(&self, name: &str, wait: Duration) -> String {
        let (port, s) = (self.inner.opts.port, wait.as_secs_f32());
        let why = if name == "stop_trajectory_and_panic" {
            format!(
                "PANIC was sent to the PS-3300 GUI on port {port}, which did not answer within {s} s, so it is not known to have \
                 gone out. The synth may still sound: turn its volume down. The GUI is not answering; restart it"
            )
        } else {
            format!(
                "{name} was sent to the PS-3300 GUI on port {port}, which did not answer within {s} s. It may still be running \
                 there, so it is not sent again or run here. Read get_synth_status_and_patch before calling it again"
            )
        };
        tracing::warn!("{why}");
        why
    }

    /// Stop the headless engine, if it runs: its live patch watch, its MIDI worker (which
    /// releases what it holds on the synth first) and the synth input opened for it, and make an
    /// opener still at work close its input when it finishes. The worker's stop waits up to
    /// `ps3300_midi::engine::WORKER_STOP_WAIT`, so it waits on a blocking thread, never on the
    /// async runtime's: a current-thread runtime would stop every other request meanwhile. The
    /// closed input stays in the hub's slot: the hub has no remove-if-this-one, and the next
    /// engine's input replaces a closed one (`AudioHub::adopt`).
    ///
    /// What it hands on: the worker's shutdown sends every edit the synth lacks, then,
    /// with a synth linked, leaves the live patch (name, virtual cables, program slot) beside the
    /// MIDI lock (`ps3300_midi::engine::handover_path`) for the process that drives the synth next,
    /// which takes them at its connect if the synth still holds that sound. The ways this engine
    /// ends, each through the same shutdown: the window taking the synth (`connect`, through
    /// [`Self::take_idle_local`]), the session's
    /// end (`end_session`, a first signal's included), and a second signal (`Engine::stop_all`
    /// sends the same shutdown). A panic on the
    /// worker ends it through its drop guard with no record; the next process then keeps its own
    /// name, cables and slot. A headless engine another process kept from the synth leaves no
    /// record and ran no call that plays ([`Self::local_may_play`]), so nothing it was asked is
    /// dropped here.
    async fn stop_local(&self) {
        let stop = self.take_local();
        self.finish_stop(stop).await;
    }

    /// The second half of [`Self::stop_local`], off the async runtime's threads.
    async fn finish_stop(&self, stop: LocalStop) {
        if let Err(e) = tokio::task::spawn_blocking(move || stop.stop()).await {
            tracing::warn!("stopping the headless engine failed ({e}); its MIDI worker may still run");
        }
    }

    /// [`Self::stop_local`] waiting on the calling thread, for a drop guard, which may run where
    /// no runtime is left to wait on.
    fn stop_local_now(&self) {
        self.take_local().stop();
    }

    /// The first half of [`Self::stop_local`]: take the headless engine and its synth input out of
    /// the bridge, make an opener still at work close its input, and stop the live patch watch.
    fn take_local(&self) -> LocalStop {
        let taken = self.take_from(&mut lock(&self.inner.local, "bridge headless engine"));
        self.stop_local_watch();
        taken
    }

    /// [`Self::take_local`] for the handover to the GUI: refused while the engine runs something a
    /// client waits on. That is read under the lock a call takes to start there
    /// ([`Self::begin_local`]), so none starts between the look and the taking. A call is counted
    /// from before it runs, and the job or recording it starts before it ends. Under the same lock no
    /// other engine starts from here on, whether or not one ran ([`Headless::handed_over`]).
    fn take_idle_local(&self) -> Result<LocalStop, StillRunning> {
        let taken = {
            let mut local = lock(&self.inner.local, "bridge headless engine");
            if self.inner.local_runs.load(Ordering::SeqCst) > 0 || local.server.as_ref().is_some_and(Ps3300McpServer::still_running) {
                return Err(StillRunning);
            }
            local.handed_over = true;
            self.take_from(&mut local)
        };
        self.stop_local_watch();
        Ok(taken)
    }

    fn take_from(&self, local: &mut Headless) -> LocalStop {
        LocalStop { server: local.server.take(), inputs: local.inputs.take() }
    }
}

impl ServerHandler for StdioBridge {
    fn get_info(&self) -> ServerConfig {
        Ps3300McpServer::server_info_for(self.inner.opts.profile)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.inner.opts.profile.filter(Ps3300McpServer::tool_definitions())))
    }

    /// Forward to the GUI when it is running, else run on the headless
    /// engine. Every call carries an idempotency key (the client's, or a new
    /// one) and every retry reuses it, so the GUI runs it at most once. A
    /// client's key goes back to the side it went to the first time. A call
    /// this bridge's profile hides (a start_job of a hidden tool included), or
    /// to a retired name, is refused here; every other call carries the
    /// bridge's profile in `_meta`, so the GUI runs it under the bridge's
    /// profile, not its own.
    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        mut context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let deadline = tokio::time::Instant::now() + self.call_wait(&request.name);
        let refuse = |why: String| Ok(CallToolResult::error(vec![ContentBlock::text(why)]).into());
        let profile = self.inner.opts.profile;
        if let Some(why) = profile.refusal(&request.name, request.arguments.as_ref()) {
            tracing::warn!("{} refused by the bridge: {why}", request.name);
            return refuse(why);
        }
        let client_key = idempotency::key_of(&context.meta);
        let key = client_key.clone().unwrap_or_else(idempotency::new_key);
        idempotency::attach(&mut request, &key);
        idempotency::set_key(&mut context.meta, &key);
        let stamp = serde_json::Value::String(profile.name().to_string());
        request.meta.get_or_insert_with(Default::default).insert(PROFILE_META.to_string(), stamp.clone());
        context.meta.insert(PROFILE_META.to_string(), stamp);
        if let Some(answer) = self.held_job(&request) {
            return answer;
        }
        // A stop or a read keeps no side. Running one twice does no harm, and a PANIC goes to
        // whatever holds the synth now, though its key went to a window that has closed.
        let client_key = client_key.as_deref().filter(|_| !STOP_AND_READ.contains(&&*request.name));
        let hold = |side| client_key.map(|k| self.hold_route(k, side)).transpose();
        let mut gui_answered = false;
        // Each turn looks the sides up anew: a turn that ends without an answer found that another
        // request had moved the synth, or the key, since it looked.
        loop {
            let went_to = client_key.and_then(|k| self.route_of(k));
            if let Some(Route::Local(ran_on)) = went_to {
                let run = self.running_local().and_then(|local| Some((self.begin_local(&local)?, local)));
                let Some((run, local)) = run.filter(|(run, _)| run.engine == ran_on) else {
                    return refuse(format!(
                        "idempotency key {key} ran {} on the headless engine, which has stopped since, so its result is gone and \
                         it is not run again. Read get_synth_status_and_patch, then call with a new key if it is still needed.",
                        request.name
                    ));
                };
                let Ok(held) = hold(Route::Local(ran_on)) else { continue };
                return Self::call_local(local, (run, held), request, context).await;
            }
            match self.forward_until(&request, client_key, Some(&context), deadline).await {
                Forwarded::Answered(r) => return r,
                // Nothing was sent anywhere when it was refused, so the key goes on to whichever
                // side takes it next.
                Forwarded::Lost(why) | Forwarded::Refused(why) => return refuse(why),
                Forwarded::KeyMoved => {
                    if matches!(client_key.and_then(|k| self.route_of(k)), Some(Route::Gui(_))) {
                        let why = format!(
                            "idempotency key {key} was sent to a PS-3300 GUI on port {} that has closed since; another one answers \
                             there now. It may have run there, so it is not run again. Read get_synth_status_and_patch, then call \
                             with a new key if it is still needed.",
                            self.inner.opts.port
                        );
                        tracing::warn!("{} was not sent: {why}", request.name);
                        return refuse(why);
                    }
                    continue;
                }
                Forwarded::NoGui => {}
            }
            if matches!(client_key.and_then(|k| self.route_of(k)), Some(Route::Gui(_))) {
                return refuse(format!(
                    "idempotency key {key} was sent to the PS-3300 GUI on port {}, which is not answering now. It may have run \
                     there, so it is not run here. Read get_synth_status_and_patch, then call with a new key if it is still needed.",
                    self.inner.opts.port
                ));
            }
            if gui_answered {
                let why = format!(
                    "{} was not run: this bridge's headless engine cannot take the synth, and the PS-3300 GUI that answered on \
                     port {} while it waited did not take the call. Nothing was sent; ask again",
                    request.name, self.inner.opts.port
                );
                tracing::warn!("{why}");
                return refuse(why);
            }
            // Another request handed the synth over meanwhile, so the GUI is up.
            let Some(local) = self.local().await else { continue };
            match self.local_may_play(&request.name, &local).await {
                LocalMidi::Ready => {
                    let Some(run) = self.begin_local(&local) else { continue };
                    let Ok(held) = hold(Route::Local(run.engine)) else { continue };
                    return Self::call_local(local, (run, held), request, context).await;
                }
                // Nothing was run, so the key goes on to whichever side takes it next.
                LocalMidi::Refused(why) => return refuse(why),
                // The forward connects, and the new connection stops the refused headless engine.
                LocalMidi::GuiAnswers => gui_answered = true,
            }
        }
    }

    /// From the GUI when it answers, else the headless side's list (the same binary's).
    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        match self.ask_gui("resources/list", |p| async move { p.list_resources(request).await }).await {
            Asked::Sent(r) => r,
            Asked::NoGui => Ok(Ps3300McpServer::resources()),
        }
    }

    /// Every resource read goes to the GUI when it answers: the live ones describe its engine
    /// and its disk. With no GUI they come from the headless engine.
    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.read_uri(request).await.map(Into::into)
    }

    async fn list_resource_templates(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        match self.ask_gui("resources/templates/list", |p| async move { p.list_resource_templates(request).await }).await {
            Asked::Sent(r) => r,
            Asked::NoGui => Ok(Ps3300McpServer::resource_templates()),
        }
    }

    /// The prompts this bridge's profile lists: the GUI's answer to a request stamped with that
    /// profile, as a call is, or with no GUI the same list made here.
    async fn list_prompts(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        let profile = self.inner.opts.profile;
        let mut request = request.unwrap_or_default();
        stamp_profile(&mut request.meta, profile);
        match self.ask_gui("prompts/list", |p| async move { p.list_prompts(Some(request)).await }).await {
            Asked::Sent(r) => r,
            Asked::NoGui => Ok(ListPromptsResult::with_all_items(crate::prompts::list_for(profile))),
        }
    }

    /// A prompt under this bridge's profile, which refuses one whose script names a tool the
    /// profile hides, whichever side answers.
    async fn get_prompt(&self, mut request: GetPromptRequestParams, _context: RequestContext<RoleServer>) -> Result<GetPromptResponse, ErrorData> {
        let profile = self.inner.opts.profile;
        stamp_profile(&mut request.meta, profile);
        let asked = request.clone();
        match self.ask_gui("prompts/get", |p| async move { p.get_prompt(asked).await }).await {
            Asked::Sent(r) => r.map(Into::into),
            Asked::NoGui => crate::prompts::get_for(profile, &request.name, request.arguments.as_ref()).map(Into::into),
        }
    }

    /// resources/subscribe on the live patch: sent on to the GUI, whose updates reach this
    /// client through the bridge; with no GUI the bridge watches the headless engine. The bridge
    /// serves one stdio client, so a second subscribe replaces the first watcher, as the GUI's
    /// server keeps one watch per session. A refused subscribe leaves no watcher.
    async fn subscribe(&self, request: SubscribeRequestParams, context: RequestContext<RoleServer>) -> Result<(), ErrorData> {
        crate::server::check_subscribable(&request.uri)?;
        let id = self.inner.next_watcher.fetch_add(1, Ordering::Relaxed);
        {
            let mut list = lock(&self.inner.watchers, "bridge watchers");
            list.retain(|(_, w)| !matches!(w, Watcher::Subscribed(_)));
            list.push((id, Watcher::Subscribed(context.peer)));
        }
        let fed = self.feed_watchers().await;
        if fed.is_err() {
            self.drop_watcher(id);
        }
        fed
    }

    /// Ends this bridge's resources/subscribe watch, and the GUI's once nobody watches. The bridge
    /// serves one stdio client, so every subscribed watcher is that client.
    async fn unsubscribe(&self, request: UnsubscribeRequestParams, _context: RequestContext<RoleServer>) -> Result<(), ErrorData> {
        crate::server::check_subscribable(&request.uri)?;
        lock(&self.inner.watchers, "bridge watchers").retain(|(_, w)| !matches!(w, Watcher::Subscribed(_)));
        self.stop_feeding().await
    }

    fn accepted_subscription_filter(&self, requested: &SubscriptionFilter) -> Option<SubscriptionFilter> {
        Some(crate::server::live_patch_filter(requested))
    }

    /// subscriptions/listen: a watcher like a resources/subscribe one, for as long as the stream
    /// is open.
    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        let watching = context.accepted().resource_subscriptions.as_ref().is_some_and(|u| u.iter().any(|u| u == resources::LIVE_PATCH_URI));
        if !watching {
            context.cancelled().await;
            return Ok(());
        }
        let id = self.inner.next_watcher.fetch_add(1, Ordering::Relaxed);
        lock(&self.inner.watchers, "bridge watchers").push((id, Watcher::Listening(context.sink().clone())));
        let fed = self.feed_watchers().await;
        if fed.is_ok() {
            context.cancelled().await;
        }
        self.drop_watcher(id);
        let stopped = self.stop_feeding().await;
        fed.and(stopped)
    }
}

impl StdioBridge {
    /// A resource read: from the GUI when a connection to it can be made, else from the headless
    /// engine. Off the async runtime there, whichever it is: a take's audio and the whole atlas are
    /// read from their files.
    async fn read_uri(&self, request: ReadResourceRequestParams) -> Result<ReadResourceResult, ErrorData> {
        let local = loop {
            let asked = request.clone();
            if let Asked::Sent(r) = self.ask_gui("resources/read", |p| async move { p.read_resource(asked).await }).await {
                return r;
            }
            if let Some(local) = self.local().await {
                break local;
            }
        };
        let uri = request.uri.clone();
        tokio::task::spawn_blocking(move || local.read_resource_uri(&request.uri))
            .await
            .map_err(|e| ErrorData::internal_error(format!("reading {uri} failed: {e}"), None))?
    }
}

/// Serve MCP on stdin/stdout until the client disconnects or `stop` is ready (the binary's first
/// signal), then end the session: close a recording the headless engine makes, stop that engine,
/// and close the connection to the GUI, waiting at most [`Waits::handshake`] for the GUI to see it
/// close. A stop sends the headless engine's PANIC first, and one that comes while the session
/// already ends does not cut that short. Gives what `stop` gave, if it came.
pub async fn run<S>(opts: StdioOptions, stop: impl Future<Output = S>) -> anyhow::Result<Option<S>> {
    StdioBridge::new(opts).serve_until(rmcp::transport::stdio(), stop).await
}

impl StdioBridge {
    /// [`run`] on `transport`.
    async fn serve_until<T, E, A, S>(&self, transport: T, stop: impl Future<Output = S>) -> anyhow::Result<Option<S>>
    where
        T: rmcp::transport::IntoTransport<RoleServer, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let mut stop = std::pin::pin!(stop);
        let service = tokio::select! {
            biased;
            told = &mut stop => return Ok(Some(told)),
            service = self.clone().serve(transport) => service?,
        };
        let serving = service.cancellation_token();
        let told = tokio::select! {
            biased;
            told = &mut stop => Some(told),
            reason = service.waiting() => {
                tracing::info!("stdio session ended: {:?}", reason?);
                None
            }
        };
        if told.is_some() {
            // No request is taken from here on, so none starts to sound after the PANIC.
            serving.cancel();
            self.quiet_local();
            self.end_session().await;
            return Ok(told);
        }
        let mut ending = std::pin::pin!(self.end_session());
        tokio::select! {
            biased;
            told = &mut stop => {
                self.quiet_local();
                ending.await;
                Ok(Some(told))
            }
            () = &mut ending => Ok(None),
        }
    }

    /// PANIC on the headless engine, if one runs.
    fn quiet_local(&self) {
        if let Some(local) = self.running_local() {
            local.engine().stop_and_panic();
        }
    }

    /// The end of the session: close a recording the headless engine still makes, so its files are
    /// closed and its manifest written, and stop that engine and its synth input. Then close the
    /// connection to the GUI within [`Waits::handshake`]; past it the connection is dropped. The
    /// synth goes quiet before the recording is waited for, as when `--headless` ends.
    async fn end_session(&self) {
        if let Some(local) = self.running_local().filter(|l| l.sessions().recording().is_some()) {
            local.engine().stop_and_panic();
            local.close_recorder(RECORDING_CLOSE_WAIT).await;
        }
        self.stop_local().await;
        let remote = self.inner.remote.lock().await.take();
        if let Some(r) = remote {
            let wait = self.inner.opts.waits.handshake;
            if tokio::time::timeout(wait, r.cancel()).await.is_err() {
                tracing::warn!("the connection to the PS-3300 GUI did not close within {} s; dropped it", wait.as_secs_f32());
            }
        }
    }
}

/// Bytes the in-memory pipe between a [`BridgeClient`] and its bridge buffers each way.
const PIPE_BYTES: usize = 1 << 16;

/// A client of a bridge served in this process over an in-memory pipe: what the command line
/// (`ps3300 call` and its kin) talks to. Each request goes the bridge's way, as an MCP client's
/// through `--mcp-stdio` does: to a window answering on the port, else to the bridge's own
/// headless engine, which drives the synth only once it holds the MIDI lock.
///
/// The headless engine, its synth input and the connection to a window outlive each request.
/// The ways they end, the engine's MIDI worker releasing what it holds on the synth each time:
/// - [`BridgeClient::end_session`], the end of every path a caller takes on purpose, a signal's
///   included (the command line sends its stops through the client first, then closes it);
/// - the drop of a client not closed (a panic, an early return): its drop guard stops the
///   headless engine on the dropping thread, waiting at most
///   `ps3300_midi::engine::WORKER_STOP_WAIT` for the worker, since no runtime may be left to wait
///   on;
/// - a window coming up between requests: the bridge hands the synth to it, as for `--mcp-stdio`.
///
/// What a call starts on the headless engine can play on after its answer: a chord, a
/// trajectory, a MIDI file. The close stops it, so a caller that wants it heard to its end waits
/// on [`BridgeClient::until_quiet`] first, as [`call_once`] and the command line do.
pub struct BridgeClient {
    bridge: StdioBridge,
    client: RunningService<RoleClient, ClientConfig>,
    /// The bridge's side of the pipe, which ends when the client closes it.
    serving: tokio::task::JoinHandle<()>,
}

impl BridgeClient {
    /// Serve a bridge with `opts` and connect to it as the MCP client `name`. The headless engine
    /// names that client as the holder of the synth's control. A window does not see `name`: the
    /// bridge forwards to it on a connection of its own (`Relay`), which gives rmcp's default
    /// client name, `rmcp`.
    pub async fn open(opts: StdioOptions, name: &str) -> anyhow::Result<Self> {
        let bridge = StdioBridge::new(opts);
        let (server_end, client_end) = tokio::io::duplex(PIPE_BYTES);
        let served = bridge.clone();
        let serving = tokio::spawn(async move {
            match served.serve(server_end).await {
                Ok(service) => {
                    let _ = service.waiting().await;
                }
                Err(e) => tracing::warn!("the in-process bridge did not start ({e})"),
            }
        });
        let info = ClientConfig::new(ClientCapabilities::default(), Implementation::new(name, crate::BUILD_VERSION));
        let client = info.serve(client_end).await.map_err(|e| anyhow::anyhow!("the in-process bridge did not finish the MCP handshake ({e})"))?;
        Ok(Self { bridge, client, serving })
    }

    /// Call `tool` with `arguments`: the result as MCP sends it (`content`, `isError`), or why
    /// there is none (the server refused the request, or the pipe closed). The command line prints
    /// JSON, so the client hands it JSON.
    pub async fn call(&self, tool: &str, arguments: serde_json::Map<String, serde_json::Value>) -> Result<serde_json::Value, String> {
        let request = CallToolRequestParams::new(tool.to_string()).with_arguments(arguments);
        let result = self.client.call_tool(request).await.map_err(service_error)?;
        serde_json::to_value(result).map_err(|e| format!("the answer could not be read ({e})"))
    }

    /// Read the resource at `uri`: its `contents` as MCP sends them, or why there are none.
    pub async fn read(&self, uri: &str) -> Result<serde_json::Value, String> {
        let result = self.client.read_resource(ReadResourceRequestParams::new(uri)).await.map_err(service_error)?;
        serde_json::to_value(result).map_err(|e| format!("the answer could not be read ({e})"))
    }

    /// Every tool the bridge lists under its profile, as its name and description.
    pub async fn tools(&self) -> Result<Vec<(String, String)>, String> {
        let tools = self.client.list_all_tools().await.map_err(service_error)?;
        Ok(tools.into_iter().map(|t| (t.name.to_string(), t.description.map(|d| d.to_string()).unwrap_or_default())).collect())
    }

    /// The job the bridge's headless engine runs now, if any. Each job on that list is this
    /// client's, since the bridge serves no other client.
    pub fn headless_job(&self) -> Option<String> {
        self.bridge.inner.jobs.at_work().map(|(id, _)| id)
    }

    /// What the headless engine still plays from this client's calls, read from its status; `None`
    /// when it plays nothing or does not run. A window plays on after the client closes, so what it
    /// plays is not counted.
    pub fn still_playing(&self) -> Option<StillPlaying> {
        let local = self.bridge.running_local()?;
        playing_in(&local.engine().status(), crate::clock::unix_ms())
    }

    /// Wait while the headless engine plays ([`BridgeClient::still_playing`], read every
    /// [`QUIET_POLL`]), then for the release of what it played last: the live patch's longest
    /// release ([`release_of`]), counted from when it was first seen quiet, or from the last
    /// audition's planned end when nothing played at the first look. The close that follows stops
    /// the engine with All Notes Off and All Sound Off, which would cut short anything still
    /// sounding. Returns at once when no headless engine runs.
    ///
    /// It reads the engine itself and sends the bridge nothing, so a window that comes up meanwhile
    /// is not handed the synth mid-sound: a request through the bridge would connect to it and stop
    /// the headless engine.
    ///
    /// An audition's planned end (`until_ms`) is set as its command goes to the MIDI worker, which
    /// counts the hold from when it takes the command, a moment later. The release waited after it
    /// is at least 20 ms (the shortest measured), so in the usual case the worker's own note-off
    /// has gone out before the close; when the worker is later than that, the close's All Notes
    /// Off ends the notes instead, at most that lateness early.
    pub async fn until_quiet(&self) {
        let Some(local) = self.bridge.running_local() else { return };
        let engine = local.engine().clone();
        let mut heard = false;
        let ended_ms = loop {
            let status = engine.status();
            let now = crate::clock::unix_ms();
            if playing_in(&status, now).is_some() {
                heard = true;
                tokio::time::sleep(QUIET_POLL).await;
                continue;
            }
            break if heard { Some(now) } else { status.audition.map(|a| a.until_ms) };
        };
        let Some(ended_ms) = ended_ms else { return };
        let rung_out = ended_ms.saturating_add(u64::try_from(release_of(&engine).as_millis()).unwrap_or(u64::MAX));
        let left = rung_out.saturating_sub(crate::clock::unix_ms());
        if left > 0 {
            tokio::time::sleep(Duration::from_millis(left)).await;
        }
    }

    /// Close the pipe, then stop the headless engine and close the connection to a window
    /// (`StdioBridge::end_session`). Each wait on the pipe is at most [`Waits::handshake`].
    pub async fn end_session(mut self) {
        let wait = self.bridge.inner.opts.waits.handshake;
        if !matches!(self.client.close_with_timeout(wait).await, Ok(Some(_))) {
            tracing::warn!("the in-process bridge's client did not close within {} s; dropped it", wait.as_secs_f32());
        }
        if tokio::time::timeout(wait, &mut self.serving).await.is_err() {
            tracing::warn!("the in-process bridge did not end within {} s of its client; stopped it", wait.as_secs_f32());
            self.serving.abort();
        }
        self.bridge.end_session().await;
    }
}

impl Drop for BridgeClient {
    /// After [`BridgeClient::end_session`] nothing is left to stop. On any other way out the
    /// bridge's task is ended and the headless engine stopped here. A recording is not waited for:
    /// its files stay as a kill leaves them, and the next window gives them their names.
    fn drop(&mut self) {
        self.serving.abort();
        self.bridge.stop_local_now();
    }
}

/// Why a request through the pipe got no answer: the server's own message when it refused the
/// request (an unknown tool, arguments its schema rejects), else what failed.
fn service_error(e: ServiceError) -> String {
    match e {
        ServiceError::McpError(e) => e.message.to_string(),
        other => other.to_string(),
    }
}

/// One tool call through a bridge served in this process: serve the bridge
/// ([`BridgeClient::open`]), call `tool` with `arguments`, wait while the headless engine plays
/// what the call started ([`BridgeClient::until_quiet`]), close the bridge. A job the call starts
/// on the headless engine ends with the bridge; to follow one to its end, keep a
/// [`BridgeClient`] open.
pub async fn call_once(
    opts: StdioOptions,
    name: &str,
    tool: &str,
    arguments: serde_json::Map<String, serde_json::Value>,
) -> anyhow::Result<serde_json::Value> {
    let client = BridgeClient::open(opts, name).await?;
    let answer = client.call(tool, arguments).await;
    client.until_quiet().await;
    client.end_session().await;
    answer.map_err(anyhow::Error::msg)
}

/// How often [`BridgeClient::until_quiet`] reads the headless engine's status.
pub const QUIET_POLL: Duration = Duration::from_millis(20);

/// What a bridge's headless engine still plays once the call that started it has answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StillPlaying {
    /// What plays, in words: "the notes 60, 64, 67", "the trajectory Open", "the MIDI file Bach".
    pub what: String,
    /// How long it plays on, as the engine's status planned it when read. A MIDI file's count
    /// leaves out a lead-in not yet played.
    pub left: Duration,
}

/// What `status` shows playing at `now_ms` (`crate::clock::unix_ms`, the clock the engine's
/// status times are kept on): a MIDI file, a trajectory, or an audition before its planned end.
/// The window's activity strip reads playing the same way.
fn playing_in(status: &ps3300_midi::engine::EngineStatus, now_ms: u64) -> Option<StillPlaying> {
    let left = |p: &ps3300_midi::engine::TrajectoryProgress| Duration::from_millis(p.duration_ms.saturating_sub(p.elapsed_ms));
    if let Some(p) = &status.midi_playback {
        return Some(StillPlaying { what: format!("the MIDI file {}", p.name), left: left(p) });
    }
    if let Some(t) = &status.trajectory {
        return Some(StillPlaying { what: format!("the trajectory {}", t.name), left: left(t) });
    }
    let audition = status.audition.as_ref().filter(|a| now_ms < a.until_ms)?;
    let notes: Vec<String> = audition.notes.iter().map(u8::to_string).collect();
    Some(StillPlaying { what: format!("the notes {}", notes.join(", ")), left: Duration::from_millis(audition.until_ms - now_ms) })
}

/// The longest release among the live patch's three panels, read through this unit's measured
/// EM RELEASE curve: note-off to -40 dB, measured from 20 ms at knob 0 to 1.85 s at knob 0.8, and
/// extended past that point above 0.8.
fn release_of(engine: &Engine) -> Duration {
    let patch = engine.read(|s| s.semantic());
    let ms = patch.panels.iter().map(|p| ps3300_core::curves::EM_RELEASE.forward(f64::from(p.em_release)).value).fold(0.0, f64::max);
    Duration::from_secs_f64(ms.max(0.0) / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Holds requests in the gap before [`StdioBridge::local`] looks at the engine: shut while a
    /// test keeps `shut` locked.
    #[derive(Default)]
    pub(super) struct Gap {
        shut: tokio::sync::Mutex<()>,
        reached: AtomicUsize,
    }

    impl Gap {
        pub(super) async fn pass(&self) {
            self.reached.fetch_add(1, Ordering::SeqCst);
            drop(self.shut.lock().await);
        }
    }

    #[tokio::test]
    async fn probe_rejects_closed_and_foreign_ports() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 256];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nhi").await;
            }
        });
        assert!(!probe(port).await, "some other web server is not the GUI");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        assert!(!probe(closed).await);
    }

    /// The bridge resending one keyed call to a real GUI server (offline
    /// engine, ephemeral port) runs it once, whether the resend overlaps the
    /// first or follows it; a new key runs again.
    #[tokio::test]
    async fn a_resent_call_reaches_the_gui_with_its_key_and_runs_once() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let dir = std::env::temp_dir().join(format!("ps3300-stdio-key-{}", std::process::id()));
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(dir.clone()));
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(crate::http::serve(server, listener, ct.clone()));
        let bridge = StdioBridge::new(StdioOptions::new(port, dir, EngineConfig { midi_enabled: false, ..Default::default() }));
        let undo_steps = || engine.read(|s| s.history.len().0);
        let keyed = |name: &'static str, args: serde_json::Value, key: &str| {
            let mut req = CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone());
            idempotency::attach(&mut req, key);
            req
        };
        let answered = |f: Forwarded| match f {
            Forwarded::Answered(Ok(CallToolResponse::Complete(r))) => assert_ne!(r.is_error, Some(true), "{r:?}"),
            Forwarded::Answered(Ok(_)) => panic!("unexpected response kind"),
            Forwarded::Answered(Err(e)) => panic!("{e:?}"),
            Forwarded::NoGui => panic!("the GUI was not reached"),
            Forwarded::KeyMoved => panic!("no key was given"),
            Forwarded::Lost(why) | Forwarded::Refused(why) => panic!("{why}"),
        };

        // 30 distinct edits, each with its own key: 30 undo steps.
        for i in 0..30 {
            let args = serde_json::json!({"patch_name": format!("Edit {i}"), "patch": {"panel_1": {"cutoff": 0.01 * (i + 1) as f32}}});
            answered(bridge.forward(&keyed("apply_semantic_patch", args, &idempotency::new_key()), None, None).await);
        }
        assert_eq!(undo_steps(), 30);

        // Each undo goes out three times under one key: twice at once, then
        // again after it finished. Run more than once, it would pop more steps.
        for attempt in 1..=10 {
            let req = keyed("undo_or_redo", serde_json::json!({"direction": "undo"}), &idempotency::new_key());
            let (a, b) = tokio::join!(bridge.forward(&req, None, None), bridge.forward(&req, None, None));
            answered(a);
            answered(b);
            answered(bridge.forward(&req, None, None).await);
            assert_eq!(undo_steps(), 30 - attempt, "attempt {attempt}: the undo ran exactly once");
        }

        // Without a key every send runs, as before.
        let mut bare = CallToolRequestParams::new("undo_or_redo").with_arguments(serde_json::json!({"direction": "undo"}).as_object().unwrap().clone());
        bare.meta = None;
        answered(bridge.forward(&bare, None, None).await);
        answered(bridge.forward(&bare, None, None).await);
        assert_eq!(undo_steps(), 18);
        assert!(bridge.running_local().is_none(), "the headless engine never started");

        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        ct.cancel();
        let _ = handle.await;
        engine.shutdown();
    }

    use std::sync::atomic::AtomicBool;

    use rmcp::model::{ErrorCode, RequestMetaObject, ResourceContents};
    use tokio::net::{TcpListener, TcpStream};

    /// A GUI server (offline engine) serving on `listener`.
    struct Gui {
        server: Ps3300McpServer,
        ct: tokio_util::sync::CancellationToken,
        handle: tokio::task::JoinHandle<std::io::Result<()>>,
    }

    /// A MIDI port name no device has: an engine with MIDI on that takes its lock lists the ports
    /// and opens none.
    const NO_PORT: &str = "ps3300-stdio-test-no-such-port";

    /// MIDI on, on a lock of the test's own (`own_lock`), opening no port.
    fn midi_on(lock: &std::path::Path) -> EngineConfig {
        EngineConfig { midi_enabled: true, midi_lock: lock.to_path_buf(), port_override: Some(NO_PORT.into()), ..Default::default() }
    }

    /// A MIDI lock path in a fresh folder of the test's own.
    fn own_lock(tag: &str) -> std::path::PathBuf {
        ps3300_core::test_dir::fresh(&format!("stdio-lock-{tag}")).join("midi.lock")
    }

    impl Gui {
        fn serve(listener: TcpListener, tag: &str) -> Self {
            Self::serve_with(listener, tag, EngineConfig { midi_enabled: false, ..Default::default() })
        }

        fn serve_with(listener: TcpListener, tag: &str, config: EngineConfig) -> Self {
            Self::serve_engine(listener, tag, Engine::start(config))
        }

        /// Serve an engine already started, as the window does once its HTTP server is up.
        fn serve_engine(listener: TcpListener, tag: &str, engine: Arc<Engine>) -> Self {
            Self::serve_profile(listener, tag, engine, ToolProfile::All)
        }

        /// As [`Self::serve_engine`], listing and running the tools of `profile`.
        fn serve_profile(listener: TcpListener, tag: &str, engine: Arc<Engine>, profile: ToolProfile) -> Self {
            let dir = ps3300_core::test_dir::fresh(&format!("stdio-{tag}"));
            let jail = ps3300_core::save_jail::SaveJail::new("capture_last", Some(dir.join("recordings")), vec![]).require_extension("wav");
            let server = Ps3300McpServer::new(None, engine, PresetLibrary::new(dir)).with_capture_jail(jail).with_profile(profile);
            let ct = tokio_util::sync::CancellationToken::new();
            let handle = tokio::spawn(crate::http::serve(server.clone(), listener, ct.clone()));
            Self { server, ct, handle }
        }

        fn undo_steps(&self) -> usize {
            self.server.engine().read(|s| s.history.len().0)
        }

        async fn stop(self) {
            self.ct.cancel();
            let _ = self.handle.await;
            self.server.engine().shutdown();
        }
    }

    fn options(port: u16, tag: &str) -> StdioOptions {
        let mut opts = StdioOptions::new(
            port,
            ps3300_core::test_dir::fresh(&format!("stdio-{tag}-headless")),
            EngineConfig { midi_enabled: false, ..Default::default() },
        );
        // A hub of the test's own, so no test opens a device or shares the process's hub.
        opts.hub = Arc::new(AudioHub::new());
        // A sentence starts only with Call muted.
        opts.hub.set_call_private(true);
        opts
    }

    fn bridge_on(port: u16, tag: &str) -> StdioBridge {
        StdioBridge::new(options(port, tag))
    }

    /// An MCP client talking to `bridge` the way a stdio client does, over an
    /// in-memory pipe, so every call goes through `StdioBridge::call_tool`.
    async fn client_of(bridge: StdioBridge) -> RunningService<RoleClient, ClientConfig> {
        let (server_end, client_end) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            if let Ok(s) = bridge.serve(server_end).await {
                let _ = s.waiting().await;
            }
        });
        ClientConfig::default().serve(client_end).await.unwrap()
    }

    fn call(name: &'static str, args: serde_json::Value, key: Option<&str>) -> CallToolRequestParams {
        let mut req = CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone());
        if let Some(k) = key {
            let mut meta = RequestMetaObject::new();
            idempotency::set_key(&mut meta, k);
            req.meta = Some(meta);
        }
        req
    }

    fn edit(i: usize) -> serde_json::Value {
        serde_json::json!({"patch_name": format!("Edit {i}"), "patch": {"panel_1": {"cutoff": 0.05 * (i + 1) as f32}}})
    }

    fn undo() -> serde_json::Value {
        serde_json::json!({"direction": "undo"})
    }

    fn text_of(r: &CallToolResult) -> String {
        serde_json::to_string(&r.content).unwrap()
    }

    async fn ok(client: &RunningService<RoleClient, ClientConfig>, req: CallToolRequestParams) -> CallToolResult {
        let r = client.call_tool(req).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
        r
    }

    async fn refused(client: &RunningService<RoleClient, ClientConfig>, req: CallToolRequestParams) -> String {
        let r = client.call_tool(req).await.unwrap();
        assert_eq!(r.is_error, Some(true), "expected a refusal, got {}", text_of(&r));
        text_of(&r)
    }

    /// A bridge and a GUI on different tool profiles. The bridge's profile wins for its
    /// own client both ways: on core it lists fifteen tools and refuses a hidden one itself,
    /// naming the flag, before the GUI hears of it, and so a start_job of a hidden job tool; on
    /// all, in front of a core GUI, it lists every tool and a hidden one runs, since the bridge
    /// stamps its profile on what it forwards. A client talking to the core GUI directly is still
    /// refused. Seen failing with the stamp taken out of call_tool: the core GUI refused
    /// set_microtuning sent through the all bridge; and with the start_job check taken out of
    /// `ToolProfile::refusal`: the core bridge forwarded start_job's calibrate_tuning, and the GUI
    /// started it as job-1.
    #[tokio::test]
    async fn the_bridge_s_tool_profile_wins_over_the_gui_s() {
        let dry_tuning = || serde_json::json!({"mode": "just_intonation", "dry_run": true});
        for (bridge_profile, gui_profile) in [(ToolProfile::Core, ToolProfile::All), (ToolProfile::All, ToolProfile::Core)] {
            let tag = format!("profile-{}", bridge_profile.name());
            let listener = crate::http::bind(0).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let gui = Gui::serve_profile(listener, &tag, engine, gui_profile);
            let mut opts = options(port, &tag);
            opts.profile = bridge_profile;
            let bridge = StdioBridge::new(opts);
            let client = client_of(bridge.clone()).await;
            let listed = client.list_all_tools().await.unwrap().len();
            let info = client.peer_info().and_then(|i| i.instructions.clone()).unwrap_or_default();
            match bridge_profile {
                ToolProfile::Core => {
                    assert_eq!(listed, crate::server::CORE_TOOLS.len());
                    assert!(info.contains("\n- set_microtuning: "), "the core bridge names what it hides");
                    let why = refused(&client, call("set_microtuning", dry_tuning(), None)).await;
                    assert!(why.contains("hidden by the core tool profile") && why.contains("--tools all"), "{why}");
                    let job = serde_json::json!({"tool": "calibrate_tuning", "arguments": {"panels": [1]}});
                    let why = refused(&client, call("start_job", job, None)).await;
                    assert!(why.contains("start_job's tool calibrate_tuning is hidden by the core tool profile") && why.contains("Nothing was started"), "{why}");
                    assert_eq!(gui.server.keys_held(), 0, "the GUI never heard of the hidden calls");
                    ok(&client, call("apply_semantic_patch", edit(0), None)).await;
                    assert_eq!(gui.undo_steps(), 1, "a core tool goes through");
                }
                ToolProfile::All => {
                    assert_eq!(listed, Ps3300McpServer::tool_definitions().len());
                    assert!(!info.contains("hidden"), "{info}");
                    ok(&client, call("set_microtuning", dry_tuning(), None)).await;
                    let direct = {
                        let (server_end, client_end) = tokio::io::duplex(1 << 16);
                        let served = gui.server.clone();
                        tokio::spawn(async move {
                            if let Ok(s) = served.serve(server_end).await {
                                let _ = s.waiting().await;
                            }
                        });
                        ClientConfig::default().serve(client_end).await.unwrap()
                    };
                    let why = refused(&direct, call("set_microtuning", dry_tuning(), None)).await;
                    assert!(why.contains("hidden by the core tool profile"), "{why}");
                    let _ = direct.cancel().await;
                }
            }
            for retired in ["measure_notes", "calibrate_unit"] {
                let why = refused(&client, call(retired, serde_json::json!({}), None)).await;
                assert!(why.contains(&format!("{retired} was")), "{why}");
            }
            assert!(bridge.running_local().is_none(), "the headless engine never started");
            let _ = client.cancel().await;
            gui.stop().await;
        }
    }

    /// The prompt names a client of the bridge is listed, and its prompts/get of hum.
    async fn prompts_seen(client: &RunningService<RoleClient, ClientConfig>) -> (Vec<String>, Result<(), String>) {
        let listed = client.list_all_prompts().await.unwrap().into_iter().map(|p| p.name.to_string()).collect();
        let hum = client.get_prompt(GetPromptRequestParams::new("hum")).await.map(|_| ()).map_err(|e| e.to_string());
        (listed, hum)
    }

    /// A bridge lists and serves the prompts of its own profile whichever side answers: with no
    /// GUI, and in front of a GUI on the other profile, both ways. Under core it lists only the
    /// prompts whose every tool core lists (none of the five today) and refuses hum, naming the
    /// flag; under all it lists all five and serves hum, from a core GUI too. Seen failing with
    /// the bridge's prompt requests unstamped and answered by `prompts::list` and `prompts::get`:
    /// the core bridge with no GUI listed all five; and with only the stamp taken out: the core
    /// bridge in front of an all GUI listed all five.
    #[tokio::test]
    async fn the_bridge_lists_the_prompts_of_its_own_profile() {
        let names = |profile: ToolProfile| crate::prompts::list_for(profile).into_iter().map(|p| p.name.to_string()).collect::<Vec<_>>();
        assert_eq!(names(ToolProfile::All).len(), 5);
        for (bridge_profile, gui_profile) in [(ToolProfile::Core, None), (ToolProfile::All, None), (ToolProfile::Core, Some(ToolProfile::All)), (ToolProfile::All, Some(ToolProfile::Core))] {
            let case = format!("{} bridge, GUI {:?}", bridge_profile.name(), gui_profile.map(ToolProfile::name));
            let tag = format!("prompts-{}-{}", bridge_profile.name(), gui_profile.map_or("none", ToolProfile::name));
            let listener = crate::http::bind(0).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let gui = match gui_profile {
                Some(p) => Some(Gui::serve_profile(listener, &tag, Engine::start(EngineConfig { midi_enabled: false, ..Default::default() }), p)),
                None => {
                    drop(listener);
                    None
                }
            };
            let mut opts = options(port, &tag);
            opts.profile = bridge_profile;
            let bridge = StdioBridge::new(opts);
            let client = client_of(bridge.clone()).await;
            let (listed, hum) = prompts_seen(&client).await;
            assert_eq!(listed, names(bridge_profile), "{case}");
            match bridge_profile {
                ToolProfile::Core => {
                    let e = hum.expect_err(&case);
                    assert!(e.contains("hum calls capture_voice") && e.contains("--tools all"), "{case}: {e}");
                }
                ToolProfile::All => assert_eq!(hum, Ok(()), "{case}"),
            }
            assert!(bridge.running_local().is_none(), "{case}: a prompt starts no headless engine");
            let _ = client.cancel().await;
            if let Some(gui) = gui {
                gui.stop().await;
            }
        }
    }

    /// A JSON-RPC error from the GUI (an unknown tool) is its answer: it
    /// reaches the client as sent, with no retry and with the GUI connection
    /// kept. A bad argument comes back from rmcp 3.12 as a tool result
    /// marked as an error, and passes through the same way.
    #[tokio::test]
    async fn an_error_the_gui_sends_back_reaches_the_client_as_is() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gui = Gui::serve(listener, "mcperr");
        let bridge = bridge_on(port, "mcperr");

        for req in [
            call("no_such_tool", serde_json::json!({}), Some(&idempotency::new_key())),
            call("undo_or_redo", serde_json::json!({"direction": "sideways"}), Some(&idempotency::new_key())),
        ] {
            let started = Instant::now();
            match bridge.forward(&req, None, None).await {
                Forwarded::Answered(Err(e)) if req.name == "no_such_tool" => {
                    assert_eq!(e.code, ErrorCode::INVALID_PARAMS, "{e:?}");
                    assert!(e.message.contains("tool not found"), "{e:?}");
                }
                Forwarded::Answered(Ok(CallToolResponse::Complete(r))) if req.name == "undo_or_redo" => {
                    assert_eq!(r.is_error, Some(true));
                    assert!(text_of(&r).contains("failed to deserialize parameters"), "{}", text_of(&r));
                }
                Forwarded::Lost(why) => panic!("{}: reported as lost: {why}", req.name),
                _ => panic!("{}: not answered as the GUI sent it", req.name),
            }
            assert!(started.elapsed() < RETRY_PAUSE, "{}: retried ({:?})", req.name, started.elapsed());
            let remote = bridge.inner.remote.lock().await;
            assert!(remote.as_ref().is_some_and(|rs| !rs.is_closed()), "{}: the GUI connection was dropped", req.name);
        }

        // End to end, the stdio client gets the same JSON-RPC error.
        let client = client_of(bridge.clone()).await;
        let err = client.call_tool(call("no_such_tool", serde_json::json!({}), None)).await.unwrap_err();
        let ServiceError::McpError(e) = err else { panic!("expected the GUI's error, got {err:?}") };
        assert_eq!(e.code, ErrorCode::INVALID_PARAMS, "{e:?}");
        assert!(!e.message.contains("stopped answering"), "{e:?}");
        assert!(bridge.running_local().is_none(), "the headless engine never started");
        let _ = client.cancel().await;
        bridge.stop_local().await;
        gui.stop().await;
    }

    /// The live resources describe the GUI's engine when the GUI runs, and the
    /// headless engine when it does not; the guide is read in the bridge.
    #[tokio::test]
    async fn live_resources_come_from_the_side_that_owns_the_synth() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gui = Gui::serve(listener, "res");
        gui.server.engine().write(|s| s.live_patch.metadata.name = "On The GUI".into());
        let bridge = bridge_on(port, "res");
        let client = client_of(bridge.clone()).await;
        let read = |uri: &'static str| client.read_resource(ReadResourceRequestParams::new(uri));
        let live = read(crate::resources::LIVE_PATCH_URI).await.unwrap();
        assert!(serde_json::to_string(&live).unwrap().contains("On The GUI"), "{live:?}");
        assert!(read(crate::knowledge::GUIDE_URI).await.is_ok());
        assert!(read("ps3300://nope").await.is_err());
        assert!(bridge.running_local().is_none(), "the headless engine never started");
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;

        let closed = crate::http::bind(0).await.unwrap().local_addr().unwrap().port();
        let headless = bridge_on(closed, "res-headless");
        let client = client_of(headless.clone()).await;
        let live = client.read_resource(ReadResourceRequestParams::new(crate::resources::LIVE_PATCH_URI)).await.unwrap();
        assert!(!serde_json::to_string(&live).unwrap().contains("On The GUI"));
        assert!(headless.running_local().is_some(), "no GUI, so the headless engine answered");
        let _ = client.cancel().await;
        headless.stop_local().await;
    }

    /// Against a real GUI server, the prompts and the templates come back through the bridge, a
    /// take read goes to the GUI (whose recordings it names), and a live patch subscription
    /// through it sees the GUI's edits.
    #[tokio::test]
    #[allow(deprecated)]
    async fn prompts_takes_and_the_subscription_go_through_the_bridge() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gui = Gui::serve(listener, "surface");
        let bridge = bridge_on(port, "surface");
        let client = client_of(bridge.clone()).await;
        let prompts = client.list_all_prompts().await.unwrap();
        assert_eq!(prompts.len(), 5);
        let p = client.get_prompt(rmcp::model::GetPromptRequestParams::new("hum")).await.unwrap();
        assert!(serde_json::to_string(&p).unwrap().contains("capture_voice"));
        assert_eq!(client.list_all_resource_templates().await.unwrap().len(), 3);
        assert!(client.read_resource(ReadResourceRequestParams::new(resources::CONTROL_CURVES_URI)).await.is_ok());

        let root = gui.server.capture_jail_for("take id").default_root().unwrap().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("gui-take.wav"), std::fs::read(ps3300_audio::fixtures::path("saw_c3.wav")).unwrap()).unwrap();
        // A legacy take carries no trustworthy source. The bridge must respect
        // the window's grant on each request, even in the same session.
        let take = || ReadResourceRequestParams::new("ps3300://takes/gui-take/audio.wav");
        let blocked = client.read_resource(take()).await.unwrap_err();
        assert!(blocked.to_string().contains("microphone"), "{blocked}");
        gui.server.hub().agent_read_mic.set_from_window(true);
        let r = client.read_resource(take()).await.unwrap();
        assert!(matches!(&r.contents[0], ResourceContents::BlobResourceContents { .. }), "{r:?}");
        gui.server.hub().agent_read_mic.set_from_window(false);
        assert!(client.read_resource(take()).await.is_err());
        let refused = client.read_resource(ReadResourceRequestParams::new("ps3300://takes/..%2Fx/audio.wav")).await.unwrap_err();
        assert!(refused.to_string().contains("refused"), "the GUI's refusal comes back: {refused}");

        let updates = Arc::new(Mutex::new(0usize));
        #[derive(Clone)]
        struct Count(Arc<Mutex<usize>>);
        impl rmcp::ClientHandler for Count {
            async fn on_resource_updated(&self, _: ResourceUpdatedNotificationParam, _: rmcp::service::NotificationContext<RoleClient>) {
                *self.0.lock().unwrap() += 1;
            }
        }
        let (server_end, client_end) = tokio::io::duplex(1 << 16);
        let b = bridge.clone();
        tokio::spawn(async move {
            if let Ok(s) = b.serve(server_end).await {
                let _ = s.waiting().await;
            }
        });
        let watcher = Count(updates.clone()).serve(client_end).await.unwrap();
        watcher.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        tokio::time::sleep(resources::WATCH_PERIOD * 3).await;
        gui.server.engine().write(|s| s.live_patch.metadata.name = "Edited On The GUI".into());
        let until = Instant::now() + Duration::from_secs(3);
        while *updates.lock().unwrap() == 0 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(*updates.lock().unwrap() > 0, "the GUI's edit reached the stdio client");
        assert!(bridge.running_local().is_none(), "the headless engine never started");
        let _ = watcher.cancel().await;
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;
    }

    /// Through `call_tool`: a client's key in `_meta` reaches the GUI and
    /// dedupes, a call without one gets a key of its own, and the client's key
    /// reused with other arguments is refused without running.
    #[tokio::test]
    async fn call_tool_sends_the_clients_key_or_a_new_one() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gui = Gui::serve(listener, "callkey");
        let client = client_of(bridge_on(port, "callkey")).await;

        for i in 0..5 {
            ok(&client, call("apply_semantic_patch", edit(i), None)).await;
        }
        assert_eq!(gui.undo_steps(), 5);
        assert_eq!(gui.server.keys_held(), 5, "each unkeyed call got a key of its own");

        let key = idempotency::new_key();
        for _ in 0..3 {
            ok(&client, call("undo_or_redo", undo(), Some(&key))).await;
        }
        assert_eq!(gui.undo_steps(), 4, "the client's key ran once");
        assert_eq!(gui.server.keys_held(), 6);

        let why = refused(&client, call("undo_or_redo", serde_json::json!({"direction": "redo"}), Some(&key))).await;
        assert!(why.contains("other arguments"), "{why}");
        assert_eq!(gui.undo_steps(), 4);
        let _ = client.cancel().await;
        gui.stop().await;
    }

    /// No GUI: a keyed call runs once on the headless engine. A GUI that comes
    /// up later (or answered /health too slowly the first time) does not get
    /// that key: its retry is answered by the headless engine, and once the
    /// bridge has moved to the GUI the key is refused, not run a second time.
    #[tokio::test]
    async fn a_key_that_ran_headless_is_never_run_by_the_gui() {
        // Bound but not yet answering: the /health probe times out.
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let bridge = bridge_on(port, "split");
        let client = client_of(bridge.clone()).await;
        let local_steps = || bridge.running_local().map(|l| l.engine().read(|s| s.history.len().0));

        for i in 0..3 {
            ok(&client, call("apply_semantic_patch", edit(i), None)).await;
        }
        assert_eq!(local_steps(), Some(3), "no GUI answered, so the headless engine ran the edits");
        let key = idempotency::new_key();
        ok(&client, call("undo_or_redo", undo(), Some(&key))).await;
        ok(&client, call("undo_or_redo", undo(), Some(&key))).await;
        assert_eq!(local_steps(), Some(2), "the key ran once on the headless engine");

        let gui = Gui::serve(listener, "split");
        assert!(probe(port).await, "the GUI is up now");
        ok(&client, call("undo_or_redo", undo(), Some(&key))).await;
        assert_eq!(local_steps(), Some(2), "the retry was answered from the headless engine's cache");
        assert_eq!(gui.undo_steps(), 0);

        // A new call moves the bridge to the GUI and stops the headless engine.
        ok(&client, call("apply_semantic_patch", edit(9), None)).await;
        assert_eq!(gui.undo_steps(), 1);
        assert!(bridge.running_local().is_none(), "the headless engine stopped once idle");
        let why = refused(&client, call("undo_or_redo", undo(), Some(&key))).await;
        assert!(why.contains("headless engine") && why.contains("not run again"), "{why}");
        assert_eq!(gui.undo_steps(), 1, "the GUI never ran the key");

        // A key first sent to the GUI is not run headless once the GUI is gone.
        let gui_key = idempotency::new_key();
        ok(&client, call("undo_or_redo", undo(), Some(&gui_key))).await;
        assert_eq!(gui.undo_steps(), 0);
        gui.stop().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        let why = refused(&client, call("undo_or_redo", undo(), Some(&gui_key))).await;
        assert!(why.contains("not run here"), "{why}");
        assert!(bridge.running_local().is_none(), "the headless engine did not start for it");
        let _ = client.cancel().await;
        bridge.stop_local().await;
    }

    /// The bridge does not move to a GUI that has come up while the headless
    /// engine is still running a call (a take, say, whose caller may be gone):
    /// stopping the engine then would cut the call short. Once it finishes,
    /// the next call moves.
    #[tokio::test]
    async fn the_headless_engine_is_not_stopped_mid_call() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let bridge = bridge_on(port, "busy");
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        let local = bridge.running_local().expect("the headless engine ran the edit");

        // A long call on the headless engine, as a take would be.
        let (release, mut gate) = tokio::sync::watch::channel(false);
        let held_local = local.clone();
        let take = tokio::spawn(async move {
            let long_call = async move {
                let _ = gate.wait_for(|open| *open).await;
                Ok(CallToolResult::success(vec![]).into())
            };
            held_local.idempotency_cache().run(Some("take"), "measure_notes", 0, long_call).await
        });
        while local.calls_running() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let gui = Gui::serve(listener, "busy");
        assert!(probe(port).await, "the GUI is up now");
        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(bridge.running_local().is_some(), "the headless engine kept running");
        assert_eq!(local.engine().read(|s| s.history.len().0), 2, "the call stayed on the headless engine");
        assert_eq!(gui.undo_steps(), 0);

        release.send(true).unwrap();
        assert!(take.await.unwrap().is_ok());
        ok(&client, call("apply_semantic_patch", edit(2), None)).await;
        assert!(bridge.running_local().is_none(), "idle, it gave way to the GUI");
        assert_eq!(gui.undo_steps(), 1);
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;
    }

    /// A call that starts on the headless engine while the bridge is shaking hands with a GUI keeps
    /// that engine: it is not stopped under the call, the request that was moving runs here too, and
    /// the first request after the call ends moves to the GUI. The handshake is held open by hand
    /// while the call starts. A call that found no GUI and has not started when the engine is handed
    /// over does not start on the stopped one. Seen failing with the second look left out of
    /// `take_idle_local`: the GUI got the edit and the engine was taken from under the call.
    #[tokio::test]
    async fn a_call_that_starts_during_the_handshake_keeps_the_headless_engine() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut opts = options(port, "handshake-race");
        opts.waits.handshake = Duration::from_secs(60);
        let bridge = StdioBridge::new(opts);
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), Some("take"))).await;
        let local = bridge.running_local().expect("the headless engine ran the edit");

        let fake = FakeGui::default();
        fake.hang.lock().unwrap().push("initialize".into());
        let (_, stop) = fake.serve_on(listener);
        assert!(probe(port).await, "the GUI is up now");
        let (peer, taking) = (client.peer().clone(), client.peer().clone());
        let moving = tokio::spawn(async move { peer.call_tool(call("apply_semantic_patch", edit(1), None)).await.unwrap() });
        assert!(until(|| fake.count("initialize") == 1).await, "the handshake reached the GUI");

        // A long call under a key that went to the headless engine, so it asks no GUI: the engine's
        // key cache holds a call of its own under "long", and the client's waits for that one.
        let (release, mut gate) = tokio::sync::watch::channel(false);
        let held = local.clone();
        let long_args = idempotency::fingerprint(undo().as_object());
        let take = tokio::spawn(async move {
            let long_call = async move {
                let _ = gate.wait_for(|open| *open).await;
                Ok(CallToolResult::success(vec![ContentBlock::text("the take ended")]).into())
            };
            held.idempotency_cache().run(Some("long"), "undo_or_redo", long_args, long_call).await
        });
        assert!(until(|| local.calls_running() == 1).await);
        let first_engine = bridge.inner.local.lock().unwrap().number;
        drop(bridge.hold_route("long", Route::Local(first_engine)).ok().unwrap());
        let long = tokio::spawn(async move { taking.call_tool(call("undo_or_redo", undo(), Some("long"))).await.unwrap() });
        assert!(until(|| bridge.inner.local_runs.load(Ordering::SeqCst) == 1).await, "the call started on the headless engine");

        fake.hang.lock().unwrap().clear();
        let moved = moving.await.unwrap();
        assert!(!text_of(&moved).contains(FAKE_TEXT) && moved.is_error != Some(true), "it ran here: {}", text_of(&moved));
        assert!(bridge.running_local().is_some_and(|l| Arc::ptr_eq(l.engine(), local.engine())), "the headless engine stayed");
        assert!(local.engine().worker_status().alive, "its worker was not stopped under the call");
        assert_eq!(fake.count("tools/call apply_semantic_patch"), 0);

        release.send(true).unwrap();
        assert!(take.await.unwrap().is_ok());
        let ended = long.await.unwrap();
        assert!(text_of(&ended).contains("the take ended"), "{}", text_of(&ended));
        let late = bridge.running_local().unwrap();
        let next = ok(&client, call("apply_semantic_patch", edit(2), None)).await;
        assert!(text_of(&next).contains(FAKE_TEXT), "with the call over the next one moved: {}", text_of(&next));
        assert!(bridge.running_local().is_none());
        assert!(bridge.begin_local(&late).is_none(), "a call that read the engine before the handover does not start on it");
        assert_eq!(bridge.inner.local_runs.load(Ordering::SeqCst), 0, "every call was let go");
        let _ = client.cancel().await;
        bridge.end_session().await;
        stop.cancel();
    }

    /// A client's key keeps its side from before the call is sent until `KEY_TTL` after it ended,
    /// so a retry of a call that ran longer than that goes where the call went. A full table drops
    /// the key that ended first, never one still running. Seen failing with the time counted from
    /// the call's start (the key had expired while its call ran), and with a running key dropped
    /// like any other.
    #[tokio::test]
    async fn a_key_is_remembered_from_its_call_s_end() {
        let closed = crate::http::bind(0).await.unwrap().local_addr().unwrap().port();
        let bridge = bridge_on(closed, "route-time");
        let long_ago = Instant::now().checked_sub(idempotency::KEY_TTL + Duration::from_secs(1)).expect("the clock goes back that far");
        let age = |key: &str| bridge.inner.routes.lock().unwrap().get_mut(key).unwrap().ended = long_ago;

        let running = bridge.hold_route("long", Route::Local(1)).ok().unwrap();
        age("long");
        assert_eq!(bridge.route_of("long"), Some(Route::Local(1)), "remembered while its call runs, however long");
        for i in 0..idempotency::MAX_KEYS + 5 {
            drop(bridge.hold_route(&format!("short {i}"), Route::Gui(None)).ok().unwrap());
        }
        assert_eq!(bridge.route_of("long"), Some(Route::Local(1)), "a running key is not dropped for room");
        assert_eq!(bridge.route_of("short 0"), None, "the one that ended first was");
        assert_eq!(bridge.inner.routes.lock().unwrap().len(), idempotency::MAX_KEYS);
        drop(running);
        assert_eq!(bridge.route_of("long"), Some(Route::Local(1)), "its time starts at the call's end");
        age("long");
        assert_eq!(bridge.route_of("long"), None, "and runs out");
    }

    /// The key of a call the GUI has not answered yet is already the GUI's, so a retry made when the
    /// GUI has gone away meanwhile is not run here too. Seen failing with the key not held in
    /// `forward`: the bridge knew no side for it while the GUI ran the call.
    #[tokio::test]
    async fn a_retry_of_a_call_the_gui_still_runs_is_not_run_here() {
        let fake = FakeGui::default();
        fake.hang.lock().unwrap().push("tools/call apply_semantic_patch".into());
        let (port, stop) = fake.listen_http().await;
        let bridge = bridge_on(port, "route-sent");
        let client = client_of(bridge.clone()).await;
        let peer = client.peer().clone();
        let first = tokio::spawn(async move { peer.call_tool(call("apply_semantic_patch", edit(0), Some("sent"))).await });
        assert!(until(|| fake.count("tools/call apply_semantic_patch") == 1).await, "the call reached the GUI");
        assert_eq!(bridge.route_of("sent"), Some(Route::Gui(None)));

        // The GUI goes away: nothing answers on its port, and the open connection is dropped.
        stop.cancel();
        drop(bridge.inner.remote.lock().await.take());
        no_answer(port).await;
        let why = refused(&client, call("apply_semantic_patch", edit(0), Some("sent"))).await;
        assert!(why.contains("not run"), "{why}");
        assert!(bridge.running_local().is_none(), "the headless engine did not start for it");
        first.abort();
        let _ = client.cancel().await;
    }

    /// A GUI held offline by another holder of the MIDI lock (this test's own take of a
    /// lock of its own) answers, but nothing it is sent reaches the synth. A call that plays waits
    /// up to `MIDI_TAKE_WAIT` for the GUI to take the synth, then is refused naming the holder's
    /// pid, and runs neither on the GUI nor here. A call made while the holder lets go waits, and
    /// goes through once the GUI holds the synth. Seen failing with the bridge reading no refusal
    /// from `/health` (`Health::midi_refusal` dropped): the edit went to the GUI's offline engine.
    #[tokio::test]
    async fn a_gui_another_process_keeps_offline_is_waited_for_then_refused_by_name() {
        let lock = own_lock("held");
        let holder = ps3300_midi::authority::MidiLock::take(&lock).expect("the test holds the lock");
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gui = Gui::serve_with(listener, "held", midi_on(&lock));
        let bridge = bridge_on(port, "held");
        let client = client_of(bridge.clone()).await;

        let asked = std::time::Instant::now();
        let why = refused(&client, call("apply_semantic_patch", edit(0), None)).await;
        assert!(asked.elapsed() >= MIDI_TAKE_WAIT, "waited {:?} first", asked.elapsed());
        assert!(why.contains("cannot take the synth") && why.contains(&format!("pid {}", std::process::id())), "{why}");
        assert_eq!(gui.undo_steps(), 0, "not run on the GUI's offline engine");
        assert!(bridge.running_local().is_none(), "nor here");
        let r = ok(&client, call("get_synth_status_and_patch", serde_json::json!({}), None)).await;
        assert!(json_of(&r)["midi_refusal"]["pid"].is_u64(), "a read still goes through and names the holder");

        let letting_go = tokio::spawn(async move {
            tokio::time::sleep(MIDI_TAKE_WAIT / 4).await;
            drop(holder);
        });
        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(gui.server.engine().midi_refusal().is_none(), "sent once the GUI held the synth");
        assert_eq!(gui.undo_steps(), 1);
        letting_go.await.unwrap();
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;
    }

    /// The same at the handover: the bridge's headless engine holds the MIDI lock, so the GUI that
    /// comes up runs offline until `stop_local` has stopped that engine and the GUI's next try
    /// (every 250 ms) takes the lock. The first call that moves to the GUI waits for that, so it
    /// does not run while the GUI is offline. Seen failing with the wait switched off
    /// (`gui_worker_down` not reading the refusal): the call was answered while the GUI was still
    /// refused.
    #[tokio::test]
    async fn the_first_call_after_the_handover_waits_for_the_gui_to_take_the_synth() {
        let lock = own_lock("handover");
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut opts = options(port, "handover");
        opts.engine = midi_on(&lock);
        let bridge = StdioBridge::new(opts);
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        let local = bridge.running_local().expect("the headless engine ran the edit");
        assert!(local.engine().midi_refusal().is_none(), "and holds the synth");

        let gui = Gui::serve_with(listener, "handover", midi_on(&lock));
        let held_by_us = |g: &Gui| g.server.engine().midi_refusal().is_some();
        let started = std::time::Instant::now();
        while !held_by_us(&gui) && started.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(held_by_us(&gui), "the GUI is refused while the headless engine holds the synth");
        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(bridge.running_local().is_none(), "the headless engine stopped for the GUI");
        assert!(!held_by_us(&gui), "the call reached the GUI once it held the synth");
        assert_eq!(gui.undo_steps(), 1);
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;
    }

    /// Waits until no GUI answers on `port` any more.
    async fn no_answer(port: u16) {
        let end = Instant::now() + Duration::from_secs(30);
        while probe(port).await {
            assert!(Instant::now() < end, "a GUI still answers");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// A request told there is no GUI, held up before it asks for the headless engine while another
    /// request connects to a GUI that has come up, starts no engine beside that connection: it goes
    /// to the GUI. So for a call, a read and a subscription. The gap is held by hand. Once the GUI
    /// has gone the next call runs here. Seen failing with `handed_over` never set: the held call
    /// was answered by an engine of its own.
    #[tokio::test]
    #[allow(deprecated)]
    async fn a_request_told_there_is_no_gui_starts_no_engine_beside_one() {
        for kind in ["call", "read", "subscribe"] {
            let listener = crate::http::bind(0).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let bridge = bridge_on(port, "no-gui-gap");
            let client = client_of(bridge.clone()).await;
            let shut = bridge.inner.gap.shut.lock().await;
            let peer = client.peer().clone();
            let late = tokio::spawn(async move {
                match kind {
                    "call" => text_of(&peer.call_tool(call("apply_semantic_patch", edit(0), None)).await.unwrap()),
                    "read" => serde_json::to_string(&peer.read_resource(ReadResourceRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap()).unwrap(),
                    _ => format!("{:?}", peer.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await),
                }
            });
            assert!(until(|| bridge.inner.gap.reached.load(Ordering::SeqCst) == 1).await, "{kind}: told there is no GUI");
            let fake = FakeGui::default();
            let (_, stop) = fake.serve_on(listener);
            assert!(probe(port).await, "the GUI is up now");
            assert!(matches!(bridge.connect().await, Link::Gui(..)), "{kind}: another request connects");
            drop(shut);
            let answer = late.await.unwrap();
            assert!(bridge.running_local().is_none(), "{kind}: an engine started beside the GUI's");
            let method = match kind {
                "call" => "tools/call apply_semantic_patch",
                "read" => "resources/read",
                _ => "resources/subscribe",
            };
            assert_eq!(fake.count(method), 1, "{kind}: {answer}");
            assert!(kind == "subscribe" || answer.contains(FAKE_TEXT), "{kind}: {answer}");

            stop.cancel();
            drop(bridge.inner.remote.lock().await.take());
            no_answer(port).await;
            ok(&client, call("apply_semantic_patch", edit(1), None)).await;
            assert!(bridge.running_local().is_some(), "{kind}: with the GUI gone the call ran here");
            let _ = client.cancel().await;
            bridge.end_session().await;
        }
    }

    /// Two calls under one new key that see different sides run once. The first finds no GUI, since
    /// its `/health` is taken and not answered, and runs headless; the second waits meanwhile and
    /// then finds the GUI up. And the other way round: a call held up before the headless engine,
    /// whose key has gone to a GUI since, does not run here. Seen failing with `hold_route` taking
    /// any side for a key it has: the GUI ran the edit too, and so did the engine.
    #[tokio::test]
    async fn two_calls_under_one_new_key_run_on_one_side() {
        let inside = crate::http::bind(0).await.unwrap();
        let up = inside.local_addr().unwrap().port();
        let gui = Gui::serve(inside, "one-side");
        let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = front.local_addr().unwrap().port();
        let taken = Arc::new(AtomicUsize::new(0));
        let (open, gate) = tokio::sync::watch::channel(false);
        let counted = taken.clone();
        let proxy = tokio::spawn(async move {
            let mut silent = Vec::new();
            while let Ok((mut s, _)) = front.accept().await {
                if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                    silent.push(s);
                    continue;
                }
                let mut gate = gate.clone();
                tokio::spawn(async move {
                    let _ = gate.wait_for(|open| *open).await;
                    let mut u = TcpStream::connect(("127.0.0.1", up)).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut u).await;
                });
            }
        });
        let bridge = bridge_on(port, "one-side");
        let client = client_of(bridge.clone()).await;
        let same = || {
            let peer = client.peer().clone();
            tokio::spawn(async move { peer.call_tool(call("apply_semantic_patch", edit(0), Some("same"))).await.unwrap() })
        };
        let first = same();
        assert!(until(|| taken.load(Ordering::SeqCst) == 1).await, "the first asks for the GUI");
        let second = same();
        assert_ne!(first.await.unwrap().is_error, Some(true), "the first ran headless");
        open.send(true).unwrap();
        let second = text_of(&second.await.unwrap());
        assert_eq!(gui.undo_steps(), 0, "the GUI ran it too: {second}");
        proxy.abort();
        let _ = client.cancel().await;
        bridge.end_session().await;
        gui.stop().await;

        let bridge = bridge_on(unused_port(), "one-side-back");
        let client = client_of(bridge.clone()).await;
        let shut = bridge.inner.gap.shut.lock().await;
        let peer = client.peer().clone();
        let late = tokio::spawn(async move { peer.call_tool(call("apply_semantic_patch", edit(0), Some("back"))).await.unwrap() });
        assert!(until(|| bridge.inner.gap.reached.load(Ordering::SeqCst) == 1).await);
        let sent = bridge.hold_route("back", Route::Gui(Some("a window".into()))).ok().unwrap();
        drop(shut);
        let why = text_of(&late.await.unwrap());
        assert!(why.contains("not run here"), "{why}");
        let steps = bridge.running_local().map_or(0, |l| l.engine().read(|s| s.history.len().0));
        assert_eq!(steps, 0, "the key was the GUI's by then");
        drop(sent);
        let _ = client.cancel().await;
        bridge.end_session().await;
    }

    /// A window that was closed and opened again on the same port does not know the keys the first
    /// one ran, so a retry of one is refused there. Every other request goes to the new window at
    /// once, a keyed PANIC included. Seen failing with the window's id left out of `Route::Gui`:
    /// the second window ran the edit again; and with the stops keeping a side: the PANIC was
    /// refused.
    #[tokio::test]
    async fn a_key_sent_to_a_window_that_closed_is_not_run_by_the_next() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let one = Gui::serve(listener, "reopened-1");
        let bridge = bridge_on(port, "reopened");
        let client = client_of(bridge.clone()).await;
        let panic = || call("stop_trajectory_and_panic", serde_json::json!({}), Some("stop"));
        ok(&client, call("apply_semantic_patch", edit(0), Some("k"))).await;
        ok(&client, panic()).await;
        assert_eq!(one.undo_steps(), 1);
        one.stop().await;
        let two = Gui::serve(crate::http::bind(port).await.unwrap(), "reopened-2");
        assert!(probe(port).await, "the second window is up");

        // First, on the connection made to the window that has gone.
        ok(&client, panic()).await;
        let why = refused(&client, call("apply_semantic_patch", edit(0), Some("k"))).await;
        assert!(why.contains("closed since") && why.contains("not run again"), "{why}");
        assert_eq!(two.undo_steps(), 0, "the second window did not run it");
        ok(&client, call("apply_semantic_patch", edit(1), Some("new"))).await;
        ok(&client, call("apply_semantic_patch", edit(2), None)).await;
        ok(&client, panic()).await;
        assert_eq!(two.undo_steps(), 2);
        assert!(bridge.running_local().is_none());

        // A third window: a call and a read made on the old connection go to it as well.
        two.stop().await;
        let three = Gui::serve(crate::http::bind(port).await.unwrap(), "reopened-3");
        assert!(probe(port).await);
        client.read_resource(ReadResourceRequestParams::new(resources::LIVE_PATCH_URI)).await.expect("read from the third");
        ok(&client, call("apply_semantic_patch", edit(3), None)).await;
        assert_eq!(three.undo_steps(), 1);
        let _ = client.cancel().await;
        bridge.end_session().await;
        three.stop().await;
    }

    /// A headless engine started again does not know the keys the one before it ran either. Seen
    /// failing with the engine's number not compared: the second engine ran the edit again.
    #[tokio::test]
    async fn a_key_that_ran_on_a_headless_engine_is_not_run_by_the_next() {
        let bridge = bridge_on(unused_port(), "next-engine");
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), Some("k"))).await;
        bridge.stop_local().await;
        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        let why = refused(&client, call("apply_semantic_patch", edit(0), Some("k"))).await;
        assert!(why.contains("stopped since") && why.contains("not run again"), "{why}");
        assert_eq!(bridge.running_local().unwrap().engine().read(|s| s.history.len().0), 1);
        let _ = client.cancel().await;
        bridge.end_session().await;
    }

    /// The bridge's own retry of a call whose window went away mid-call is not sent to a window
    /// opened since: the first may have run it. The connection to the first is cut with the call
    /// run and unanswered, and the port leads to the second from then on. Seen failing with the
    /// retry sent to whichever window answers: both ran the edit.
    #[tokio::test]
    async fn a_retry_is_not_sent_to_a_window_opened_since() {
        let (l1, l2) = (crate::http::bind(0).await.unwrap(), crate::http::bind(0).await.unwrap());
        let ports = [&l1, &l2].map(|l| l.local_addr().unwrap().port());
        let (one, two) = (Gui::serve(l1, "retry-1"), Gui::serve(l2, "retry-2"));
        let (port, cuts) = cutting_proxy_to(ports, "tools/call").await;
        let bridge = bridge_on(port, "retry");
        let client = client_of(bridge.clone()).await;
        let why = refused(&client, call("apply_semantic_patch", edit(0), None)).await;
        assert!(why.contains("another window answers now") && why.contains("may have run there"), "{why}");
        assert_eq!((one.undo_steps(), two.undo_steps(), cuts.load(Ordering::SeqCst)), (1, 0, 1));
        assert!(bridge.running_local().is_none());
        let _ = client.cancel().await;
        bridge.end_session().await;
        one.stop().await;
        two.stop().await;
    }

    /// The headless side reads the atlas, a file that grows, off the runtime's threads. The file is
    /// a FIFO: its writer opens once the read has begun, and closes only when other work on the
    /// runtime's one thread has run since. Seen failing with only takes moved to a blocking thread:
    /// nothing else ran in the 20 s the writer gives it.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_headless_side_reads_the_atlas_off_the_runtime() {
        use std::sync::mpsc::RecvTimeoutError;
        let dir = std::env::temp_dir().join(format!("ps3300-stdio-taste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("atlas")).unwrap();
        let fifo = dir.join("atlas").join("atlas.jsonl");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().expect("run mkfifo").success());
        let bridge = bridge_on(unused_port(), "taste");
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let local = Ps3300McpServer::new(Some(&dir), engine, PresetLibrary::new(dir.join("presets")));
        bridge.inner.local.lock().unwrap().server = Some(local);
        let client = client_of(bridge.clone()).await;

        let reading = Arc::new(AtomicBool::new(false));
        let (tick, ticked) = std::sync::mpsc::channel();
        let (answered, over) = std::sync::mpsc::channel::<()>();
        let told = reading.clone();
        let writer = std::thread::spawn(move || {
            // Returns once the read has opened the file.
            let held = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
            told.store(true, Ordering::SeqCst);
            let ran = ticked.recv_timeout(Duration::from_secs(20)).is_ok();
            drop(held);
            // Any further read of the file finds a writer that closes.
            while over.recv_timeout(Duration::from_millis(5)) == Err(RecvTimeoutError::Timeout) {
                drop(std::fs::OpenOptions::new().read(true).write(true).open(&fifo));
            }
            ran
        });
        let other_work = tokio::spawn(async move {
            while !reading.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let _ = tick.send(());
        });
        let read = client.read_resource(ReadResourceRequestParams::new(resources::TASTE_URI)).await;
        drop(answered);
        assert!(writer.join().unwrap(), "the read held the runtime's thread");
        other_work.await.unwrap();
        assert!(serde_json::to_string(&read.unwrap()).unwrap().contains("ratings_in_atlas"));
        let _ = client.cancel().await;
        bridge.end_session().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A port nothing listens on (bound once to find it, then let go).
    fn unused_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    /// A `/health` of the test's own on `listener`: the first ask is answered naming a MIDI refusal
    /// held by pid 4242; every later one is held open and never answered, as a GUI too busy to
    /// answer leaves it. Abort the task to close them.
    fn health_that_stops_answering(listener: TcpListener) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut held = Vec::new();
            let mut answered = false;
            while let Ok((mut s, _)) = listener.accept().await {
                if answered {
                    held.push(s);
                    continue;
                }
                answered = true;
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let body = serde_json::json!({
                    "service": SERVICE_ID,
                    "worker": {"alive": true, "state": "running"},
                    "midi_refusal": {"reason": "another process drives the synth: pid 4242 (ps3300 --spike latency) holds the MIDI lock", "pid": 4242},
                })
                .to_string();
                let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                let _ = s.write_all(reply.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        })
    }

    /// Once the GUI's `/health` has named a MIDI refusal, a `/health` that then does not
    /// answer says nothing about the lock, so the call is not sent on it: the wait goes on to its
    /// end and the call is refused naming the holder last seen. Every `/health` in the wait is cut
    /// at its end, so the call waits `MIDI_TAKE_WAIT` and not a whole `/health` (800 ms) past it.
    /// Seen failing with the wait ending on the first unanswered `/health` (`Ok(None) | Err(_)`
    /// returning `None`): the call was let through after 831 ms; and with the polls not cut at the
    /// wait's end (`health(port).await` without the timeout): the refusal came after 1.66 s.
    #[tokio::test]
    async fn a_gui_last_seen_refused_gets_no_call_when_its_health_stops_answering() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = health_that_stops_answering(listener);
        let bridge = bridge_on(port, "health-gap");
        let asked = std::time::Instant::now();
        let why = bridge.gui_worker_down("apply_semantic_patch").await;
        let took = asked.elapsed();
        fake.abort();
        let why = why.unwrap_or_else(|| panic!("sent to a GUI last seen refused, after {took:?}"));
        assert!(why.contains("cannot take the synth") && why.contains("pid 4242"), "{why}");
        assert!(took >= MIDI_TAKE_WAIT, "waited the whole wait: {took:?}");
        // Not cut, the second /health in the wait ends at 1.65 s (two of 800 ms each, after 25 ms
        // sleeps); cut, the wait ends at 1 s.
        assert!(took < MIDI_TAKE_WAIT + Duration::from_millis(400), "and no unanswered /health past it: {took:?}");
    }

    /// A headless engine another process keeps from the synth (here this test's own take
    /// of a lock of its own, as the window holds it before its MCP answers, or a spike does) runs
    /// no call that plays: an edit there would reach nothing and be dropped when the engine stops.
    /// The call waits `MIDI_TAKE_WAIT`, then is refused naming the holder; a read still runs and
    /// names it too. A call made while the holder lets go runs once the engine has the synth. Seen
    /// failing with the wait left out (`local_may_play` answering `Ready` at once): the edit ran on
    /// the refused engine and was answered as done.
    #[tokio::test]
    async fn a_headless_engine_kept_from_the_synth_runs_no_call_that_plays() {
        let lock = own_lock("local-held");
        let holder = ps3300_midi::authority::MidiLock::take(&lock).expect("the test holds the lock");
        let mut opts = options(unused_port(), "local-held");
        opts.engine = midi_on(&lock);
        let bridge = StdioBridge::new(opts);
        let client = client_of(bridge.clone()).await;

        let asked = std::time::Instant::now();
        let why = refused(&client, call("apply_semantic_patch", edit(0), None)).await;
        assert!(asked.elapsed() >= MIDI_TAKE_WAIT, "waited {:?} first", asked.elapsed());
        assert!(why.contains("cannot take the synth") && why.contains(&format!("pid {}", std::process::id())), "{why}");
        let local = bridge.running_local().expect("the headless engine started");
        let steps = |l: &Ps3300McpServer| l.engine().read(|s| s.history.len().0);
        assert_eq!(steps(&local), 0, "the edit ran nowhere");
        let r = ok(&client, call("get_synth_status_and_patch", serde_json::json!({}), None)).await;
        assert!(json_of(&r)["midi_refusal"]["pid"].is_u64(), "a read still runs and names the holder");

        let letting_go = tokio::spawn(async move {
            tokio::time::sleep(MIDI_TAKE_WAIT / 4).await;
            drop(holder);
        });
        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(local.engine().midi_refusal().is_none(), "run once the engine held the synth");
        assert_eq!(steps(&local), 1);
        letting_go.await.unwrap();
        let _ = client.cancel().await;
        bridge.end_session().await;
    }

    /// The window takes the MIDI lock as its engine starts and answers MCP only once its
    /// HTTP server is up. A call made in that gap finds no GUI, and the headless engine it would
    /// run on is refused the lock: it waits, and once the window answers it goes there, so the edit
    /// is the window's and reaches the synth. Seen failing with the wait left out (`local_may_play`
    /// answering `Ready` at once): the edit ran on the refused headless engine, and the window
    /// never had it.
    #[tokio::test]
    async fn a_call_made_before_the_windows_mcp_answers_goes_to_the_window() {
        let lock = own_lock("early");
        let port = unused_port();
        let window = Engine::start(midi_on(&lock));
        assert!(window.midi_refusal().is_none(), "the window holds the synth");
        let mut opts = options(port, "early");
        opts.engine = midi_on(&lock);
        let bridge = StdioBridge::new(opts);
        let client = client_of(bridge.clone()).await;
        let serving = tokio::spawn(async move {
            tokio::time::sleep(MIDI_TAKE_WAIT / 4).await;
            Gui::serve_engine(crate::http::bind(port).await.expect("the port is still free"), "early", window)
        });
        let answered = client.call_tool(call("apply_semantic_patch", edit(0), None)).await.unwrap();
        let gui = serving.await.unwrap();
        let (steps, local) = (gui.undo_steps(), bridge.running_local().is_some());
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        bridge.end_session().await;
        gui.stop().await;
        assert_ne!(answered.is_error, Some(true), "{}", text_of(&answered));
        assert_eq!(steps, 1, "the edit ran on the window, which drives the synth");
        assert!(!local, "the refused headless engine stopped");
    }

    /// The handover through `stop_local`: the bridge's headless engine drives a synth (the stand-in,
    /// linked) on a lock of the test's own; a GUI comes up, and the next call stops the headless
    /// engine for it. The live patch, with the program slot and the virtual cable the synth does
    /// not hold, is left beside the lock for the GUI's connect. The session's end, the other way
    /// `stop_local` runs, leaves it the same way. The connect that takes the record is the other
    /// half, in `ps3300_midi::engine`'s tests (`the_window_takes_the_headless_engines_name_cables_and_slot_at_handover`):
    /// the stand-in applies no CC, so no probe here detects a mode. Seen failing with
    /// `leave_handover` returning at once: no record beside the lock.
    #[tokio::test]
    async fn stopping_the_headless_engine_leaves_its_patch_for_the_next_process() {
        let lock = own_lock("record");
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut opts = options(port, "record");
        opts.engine = EngineConfig { fake_synth: Some(ps3300_midi::FakeSynth::new()), ..midi_on(&lock) };
        let bridge = StdioBridge::new(opts);
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        let local = bridge.running_local().expect("the headless engine ran the edit");
        let cable = ps3300_core::cables::VirtualCable::new(ps3300_core::cables::JackId::Mg1Out(1), ps3300_core::cables::JackId::ExtFreqControl(2), "vibrato");
        local.engine().write(|s| {
            s.live_patch.metadata.program_slot = Some(ps3300_core::hardware::ProgramSlot::new(2, 3));
            s.live_patch.virtual_cables.push(cable);
        });
        let agent = local.engine().live_patch();
        let record = ps3300_midi::engine::handover_path(&lock);
        let left = || -> Option<ps3300_core::hardware::HardwarePatch> { serde_json::from_slice(&std::fs::read(&record).ok()?).ok() };
        assert!(left().is_none(), "no record while the engine runs");

        let gui = Gui::serve_with(listener, "record", midi_on(&lock));
        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(bridge.running_local().is_none(), "the headless engine stopped for the GUI");
        let handed = left().expect("the headless engine left its patch beside the lock");
        assert_eq!((handed.metadata.name.as_str(), handed.metadata.program_slot), (agent.metadata.name.as_str(), agent.metadata.program_slot));
        assert_eq!(handed.virtual_cables.len(), 1, "with its cable");
        assert!(handed.same_sound(&agent), "and its sound");
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;

        // The session's end: a second bridge's headless engine, stopped by `end_session`.
        std::fs::remove_file(&record).unwrap();
        let mut opts = options(unused_port(), "record-close");
        opts.engine = EngineConfig { fake_synth: Some(ps3300_midi::FakeSynth::new()), ..midi_on(&lock) };
        let bridge = StdioBridge::new(opts);
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(2), None)).await;
        let _ = client.cancel().await;
        bridge.end_session().await;
        assert_eq!(left().map(|p| p.metadata.name), Some("Edit 2".to_string()), "the session's end leaves it too");
    }

    /// The JSON a tool answered with.
    fn json_of(r: &CallToolResult) -> serde_json::Value {
        let text = r.content.iter().find_map(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
    }

    /// A job (explore_region, replay_session) returns its id at once, so no keyed call is running
    /// while it plays. The bridge still does not move to a GUI that has come up under it while
    /// the job runs: calls stay on the headless engine that runs it. Once it ends the next call
    /// moves, and the job's result is still read through the bridge.
    #[tokio::test]
    async fn the_headless_engine_is_not_stopped_under_a_running_job() {
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let bridge = bridge_on(port, "job");
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        let local = bridge.running_local().expect("the headless engine ran the edit");

        let (release, mut gate) = tokio::sync::watch::channel(false);
        let job: crate::jobs::JobFuture = Box::pin(async move {
            let _ = gate.wait_for(|open| *open).await;
            Ok(CallToolResult::success(vec![ContentBlock::text("{\"points\": 3}")]))
        });
        let id = local.jobs().start("explore_region", "test", Duration::from_secs(60), job).unwrap();
        assert_eq!(local.calls_running(), 0, "the call that started the job has returned");

        let gui = Gui::serve(listener, "job");
        assert!(probe(port).await, "the GUI is up now");
        let read = json_of(&ok(&client, call("get_job", serde_json::json!({"job_id": id}), None)).await);
        assert_eq!(read["state"], "running", "the headless engine answered for its job: {read}");
        assert!(bridge.running_local().is_some(), "the headless engine kept running under its job");

        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(bridge.running_local().is_some(), "the job still runs");
        assert_eq!(local.engine().read(|s| s.history.len().0), 2, "the edit stayed on the engine the job runs on");
        assert_eq!(gui.undo_steps(), 0);

        release.send(true).unwrap();
        while local.jobs().running().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        ok(&client, call("apply_semantic_patch", edit(2), None)).await;
        assert!(bridge.running_local().is_none(), "with the job over it gave way to the GUI");
        assert_eq!(gui.undo_steps(), 1);
        let read = json_of(&ok(&client, call("get_job", serde_json::json!({"job_id": id}), None)).await);
        assert_eq!(read["state"], "done", "{read}");
        assert_eq!(read["result"]["content"]["points"], 3, "the result reached the client: {read}");
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;
    }

    /// A session recording runs after record_session start has returned. A GUI that comes up
    /// meanwhile waits: the stop is answered by the headless engine that holds the stems, and
    /// the call after it moves.
    #[tokio::test]
    async fn the_headless_engine_is_not_stopped_under_a_session_recording() {
        use ps3300_audio::{AudioHub, HubInput, Role};
        const SR: u32 = 48_000;
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let root = std::env::temp_dir().join(format!("ps3300-stdio-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bridge = bridge_on(port, "session");

        // The headless engine as local() would start it, with a synthetic synth input fed in
        // real time and sessions kept under a temp directory.
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(ps3300_midi::FakeSynth::new()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("Test Synth", 0, SR);
        hub.insert(Role::Synth, input);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let feeder = std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 0usize;
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as usize + 160;
                while pushed < due {
                    let block: Vec<f32> = (pushed..pushed + 160).map(|i| 0.05 * (std::f32::consts::TAU * 220.0 * i as f32 / SR as f32).sin()).collect();
                    w.push(&block);
                    pushed += 160;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let local = Ps3300McpServer::with_hub(Some(&root), engine, PresetLibrary::new(root.join("presets")), hub);
        let until = Instant::now() + Duration::from_secs(3);
        while !local.engine().status().connection.is_connected() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        bridge.inner.local.lock().unwrap().server = Some(local.clone());
        let client = client_of(bridge.clone()).await;

        ok(&client, call("record_session", serde_json::json!({"action": "start", "name": "held", "include_mic": false}), None)).await;
        assert_eq!(local.sessions().recording().as_deref(), Some("held"));
        assert_eq!(local.calls_running(), 0, "the start has returned");

        let gui = Gui::serve(listener, "session");
        assert!(probe(port).await, "the GUI is up now");
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        assert!(bridge.running_local().is_some(), "the headless engine kept running under the session");
        assert_eq!(gui.undo_steps(), 0, "the edit went to the engine the session records");
        let stopped = json_of(&ok(&client, call("record_session", serde_json::json!({"action": "stop"}), None)).await);
        assert!(stopped["manifest"].as_str().is_some_and(|m| m.ends_with(".json")), "the stop came from the recorder: {stopped}");

        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(bridge.running_local().is_none(), "with the session stopped it gave way to the GUI");
        assert_eq!(gui.undo_steps(), 1);
        stop.store(true, Ordering::SeqCst);
        let _ = feeder.join();
        let _ = client.cancel().await;
        if let Some(rs) = bridge.inner.remote.lock().await.take() {
            let _ = rs.cancel().await;
        }
        gui.stop().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A recording still running when the session ends is stopped and its manifest written before
    /// the engine that makes it stops. Seen failing with the closing left out of `end_session`: the
    /// manifest said "recording".
    #[tokio::test]
    async fn a_session_recording_is_closed_with_the_bridge() {
        use ps3300_audio::{AudioHub, HubInput, Role};
        let closed_port = crate::http::bind(0).await.unwrap().local_addr().unwrap().port();
        let root = std::env::temp_dir().join(format!("ps3300-stdio-session-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bridge = bridge_on(closed_port, "session-end");
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(ps3300_midi::FakeSynth::new()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("Test Synth", 0, 48_000);
        hub.insert(Role::Synth, input);
        let (over, ended) = std::sync::mpsc::channel::<()>();
        let feeder = std::thread::spawn(move || {
            // Stamped ahead, so the input stays live however late the next block comes.
            while ended.recv_timeout(Duration::from_millis(5)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                w.push_block(std::iter::repeat_n(0.05, 480), None, Instant::now() + Duration::from_secs(3600));
            }
        });
        let local = Ps3300McpServer::with_hub(Some(&root), engine, PresetLibrary::new(root.join("presets")), hub);
        bridge.inner.local.lock().unwrap().server = Some(local.clone());
        let client = client_of(bridge.clone()).await;
        ok(&client, call("record_session", serde_json::json!({"action": "start", "name": "left", "include_mic": false}), None)).await;
        let state = || local.sessions().read_manifest("left").unwrap().0.state;
        assert_eq!(state(), "recording");
        bridge.end_session().await;
        assert_eq!(state(), "stopped", "the manifest is written before the bridge has ended");
        assert!(local.sessions().recording().is_none());
        assert!(!local.engine().worker_status().alive, "and the engine stopped");
        drop(over);
        feeder.join().unwrap();
        let _ = client.cancel().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A stop, the binary's first signal, ends the session as the client's leaving does: PANIC, then
    /// the recording closed and its manifest written, then the engine stopped. One that comes while
    /// the session already ends waits for that. Seen failing with a stop that returns at once, in
    /// each of the two places: the manifest said "recording".
    #[tokio::test]
    async fn a_stop_closes_the_recording_before_the_session_ends() {
        use ps3300_audio::{AudioHub, HubInput, Role};
        for leaves_first in [false, true] {
            let root = std::env::temp_dir().join(format!("ps3300-stdio-stopped-{leaves_first}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let bridge = bridge_on(unused_port(), "stopped");
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(ps3300_midi::FakeSynth::new()), ..Default::default() });
            let hub = Arc::new(AudioHub::new());
            let (input, mut w) = HubInput::synthetic("Test Synth", 0, 48_000);
            hub.insert(Role::Synth, input);
            let (over, ended) = std::sync::mpsc::channel::<()>();
            let feeder = std::thread::spawn(move || {
                // Stamped ahead, so the input stays live however late the next block comes.
                while ended.recv_timeout(Duration::from_millis(5)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                    w.push_block(std::iter::repeat_n(0.05, 480), None, Instant::now() + Duration::from_secs(3600));
                }
            });
            let local = Ps3300McpServer::with_hub(Some(&root), engine.clone(), PresetLibrary::new(root.join("presets")), hub);
            bridge.inner.local.lock().unwrap().server = Some(local.clone());

            let (server_end, client_end) = tokio::io::duplex(PIPE_BYTES);
            let (signal, told) = tokio::sync::oneshot::channel::<()>();
            let ending = engine.clone();
            let stop = async move {
                if told.await.is_err() {
                    // The session's end starts with a PANIC: from then on it is under way.
                    while ending.panic_count() == 0 {
                        tokio::task::yield_now().await;
                    }
                }
                "SIGTERM"
            };
            let serving = tokio::spawn(async move { bridge.serve_until(server_end, stop).await });
            let client = ClientConfig::default().serve(client_end).await.unwrap();
            ok(&client, call("record_session", serde_json::json!({"action": "start", "name": "cut", "include_mic": false}), None)).await;
            let state = || local.sessions().read_manifest("cut").unwrap().0.state;
            assert_eq!((state().as_str(), engine.panic_count()), ("recording", 0));
            if leaves_first {
                drop(signal);
                let _ = client.cancel().await;
            } else {
                signal.send(()).unwrap();
            }
            assert_eq!(serving.await.unwrap().unwrap(), Some("SIGTERM"), "leaves first: {leaves_first}");
            assert_eq!(state(), "stopped", "leaves first: {leaves_first}");
            assert!(engine.panic_count() > 0 && !engine.worker_status().alive, "leaves first: {leaves_first}");
            drop(over);
            feeder.join().unwrap();
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// A loopback proxy in front of a GUI. Every request of `method` (a
    /// JSON-RPC method such as "tools/call") goes through to the GUI, which
    /// answers in full; the proxy then drops the client's connection without
    /// passing the answer on, which is how a GUI that dies mid-call looks from
    /// the bridge. Returns the proxy's port and how many requests it cut.
    async fn cutting_proxy(upstream: u16, method: &'static str) -> (u16, Arc<AtomicUsize>) {
        cutting_proxy_to([upstream; 2], method).await
    }

    /// [`cutting_proxy`] whose connections go to `upstream[1]` from the first cut on, as when that
    /// GUI has closed and another was opened on its port.
    async fn cutting_proxy_to(upstream: [u16; 2], method: &'static str) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cuts = Arc::new(AtomicUsize::new(0));
        let counter = cuts.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let to = upstream[counter.load(Ordering::SeqCst).min(1)];
                tokio::spawn(relay(client, to, method, counter.clone()));
            }
        });
        (port, cuts)
    }

    /// Relay one HTTP request (the proxy asks for `Connection: close`, so
    /// there is one per connection) and its answer, unless it is a `method` request.
    async fn relay(mut client: TcpStream, upstream: u16, method: &str, cuts: Arc<AtomicUsize>) -> std::io::Result<()> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            let n = client.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let length = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while buf.len() < head_end + length {
            let n = client.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let body = &buf[head_end..];
        let lines: Vec<&str> = head.trim_end().split("\r\n").filter(|l| !l.to_ascii_lowercase().starts_with("connection:")).collect();
        let mut up = TcpStream::connect(("127.0.0.1", upstream)).await?;
        up.write_all(format!("{}\r\nConnection: close\r\n\r\n", lines.join("\r\n")).as_bytes()).await?;
        up.write_all(body).await?;
        if String::from_utf8_lossy(body).contains(&format!("\"{method}\"")) {
            let mut answer = Vec::new();
            up.read_to_end(&mut answer).await?;
            cuts.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        tokio::io::copy(&mut up, &mut client).await?;
        Ok(())
    }

    /// The GUI runs a call and the connection drops before its answer
    /// arrives, on every retry: the client gets an error saying so, the call
    /// ran on the GUI once, and the headless engine never runs it.
    #[tokio::test]
    async fn a_gui_lost_mid_call_is_reported_and_not_rerun_headless() {
        let test = async {
            let listener = crate::http::bind(0).await.unwrap();
            let gui_port = listener.local_addr().unwrap().port();
            let gui = Gui::serve(listener, "lost");
            let (proxy_port, cuts) = cutting_proxy(gui_port, "tools/call").await;
            let bridge = bridge_on(proxy_port, "lost");
            let client = client_of(bridge.clone()).await;
            let gui_client = client_of(bridge_on(gui_port, "lost-direct")).await;
            for i in 0..3 {
                ok(&gui_client, call("apply_semantic_patch", edit(i), None)).await;
            }
            // Another bridge is another session: hand control over rather than wait for the disconnect.
            ok(&gui_client, call("release_control", serde_json::json!({}), None)).await;
            let _ = gui_client.cancel().await;
            assert_eq!(gui.undo_steps(), 3);

            let why = refused(&client, call("undo_or_redo", undo(), None)).await;
            assert!(why.contains("stopped answering") && why.contains("not run again here"), "{why}");
            assert_eq!(cuts.load(Ordering::SeqCst), 1 + GUI_RETRIES, "sent once and retried");
            assert_eq!(gui.undo_steps(), 2, "every retry carried the same key, so the GUI ran it once");
            assert!(bridge.running_local().is_none(), "the headless engine never ran it");
            let _ = client.cancel().await;
            gui.stop().await;
        };
        tokio::time::timeout(Duration::from_secs(60), test).await.expect("the test finished in time");
    }

    use rmcp::model::{GetPromptResult, Prompt, PromptMessage, Resource, ResourceTemplate, Role};
    use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
    use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

    const FAKE_URI: &str = "ps3300://only-on-the-fake-gui";
    const FAKE_TEXT: &str = "answered by the fake GUI";

    /// A stand-in for the GUI on HTTP: `/health` answers as the workstation's does, and every
    /// resource, prompt and subscription request is noted, then answered with something only it
    /// gives, or refused when `refuse` is set. A subscription gets one update 100 ms later.
    /// What is named in `hang` ("initialize", or "tools/call <name>") is taken and not answered
    /// until it is taken out of there; `worker`, when not null, is the worker field its `/health` gives.
    #[derive(Clone, Default)]
    struct FakeGui {
        health_version: Option<&'static str>,
        handshake_version: Option<&'static str>,
        seen: Arc<Mutex<Vec<String>>>,
        refuse: bool,
        hang: Arc<Mutex<Vec<String>>>,
        worker: Arc<Mutex<serde_json::Value>>,
    }

    impl FakeGui {
        fn saw(&self, method: &str) -> Result<(), ErrorData> {
            self.seen.lock().unwrap().push(method.to_string());
            if self.refuse { Err(ErrorData::invalid_params(format!("the fake GUI refuses {method}"), None)) } else { Ok(()) }
        }

        /// Does not return while `method` is in `hang`.
        async fn hold(&self, method: &str) {
            while self.hang.lock().unwrap().iter().any(|m| m == method) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        fn count(&self, method: &str) -> usize {
            self.seen.lock().unwrap().iter().filter(|m| *m == method).count()
        }

        /// Serve on an ephemeral port; cancel the token to stop.
        async fn listen_http(&self) -> (u16, CancellationToken) {
            self.serve_on(crate::http::bind(0).await.unwrap())
        }

        /// Serve on `listener`, bound earlier; cancel the token to stop.
        fn serve_on(&self, listener: TcpListener) -> (u16, CancellationToken) {
            let port = listener.local_addr().unwrap().port();
            let ct = CancellationToken::new();
            let mut config = StreamableHttpServerConfig::default();
            config.cancellation_token = ct.child_token();
            let fake = self.clone();
            let mcp = StreamableHttpService::new(move || Ok(fake.clone()), Arc::new(LocalSessionManager::default()), config);
            let worker = self.worker.clone();
            let health_version = self.health_version;
            let health = axum::routing::get(move || {
                let worker = worker.lock().unwrap().clone();
                async move {
                    let mut body = serde_json::json!({ "service": SERVICE_ID });
                    if let Some(version) = health_version {
                        body["version"] = serde_json::json!(version);
                    }
                    if !worker.is_null() {
                        body["worker"] = worker;
                    }
                    axum::Json(body)
                }
            });
            let app = axum::Router::new().route_service("/mcp", mcp).route("/health", health);
            let stop = ct.clone();
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).with_graceful_shutdown(async move { stop.cancelled_owned().await }).await;
            });
            (port, ct)
        }
    }

    #[tokio::test]
    async fn the_bridge_rejects_a_different_build_before_forwarding_or_opening_midi() {
        for during_handshake in [false, true] {
            let other = "0.1.0+golder";
            let fake = FakeGui {
                health_version: (!during_handshake).then_some(other),
                handshake_version: during_handshake.then_some(other),
                ..Default::default()
            };
            let (port, stop) = fake.listen_http().await;
            let bridge = bridge_on(port, "version-check");
            let result = bridge.forward(&call("apply_semantic_patch", edit(0), None), None, None).await;
            stop.cancel();
            assert!(matches!(result, Forwarded::Refused(ref why) if why.contains(other) && why.contains("build")));
            assert_eq!(fake.count("initialize"), usize::from(during_handshake));
            assert_eq!(fake.count("tools/call apply_semantic_patch"), 0);
            assert!(bridge.running_local().is_none());
        }
    }

    impl ServerHandler for FakeGui {
        fn get_info(&self) -> ServerConfig {
            let mut info = Ps3300McpServer::server_info();
            if let Some(version) = self.handshake_version {
                info.server_info.version = version.to_owned();
            }
            info
        }

        async fn initialize(
            &self,
            request: rmcp::model::InitializeRequestParams,
            context: RequestContext<RoleServer>,
        ) -> Result<rmcp::model::InitializeResult, ErrorData> {
            self.seen.lock().unwrap().push("initialize".into());
            self.hold("initialize").await;
            context.peer.set_peer_info(request.clone());
            self.negotiate_initialize(&request)
        }

        async fn list_resources(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListResourcesResult, ErrorData> {
            self.saw("resources/list")?;
            Ok(ListResourcesResult::with_all_items(vec![Resource::new(FAKE_URI, FAKE_TEXT)]))
        }

        async fn list_resource_templates(
            &self,
            _: Option<PaginatedRequestParams>,
            _: RequestContext<RoleServer>,
        ) -> Result<ListResourceTemplatesResult, ErrorData> {
            self.saw("resources/templates/list")?;
            Ok(ListResourceTemplatesResult::with_all_items(vec![ResourceTemplate::new(format!("{FAKE_URI}/{{id}}"), FAKE_TEXT)]))
        }

        async fn read_resource(&self, request: ReadResourceRequestParams, _: RequestContext<RoleServer>) -> Result<ReadResourceResponse, ErrorData> {
            self.saw("resources/read")?;
            Ok(ReadResourceResult::new(vec![ResourceContents::text(FAKE_TEXT, request.uri)]).into())
        }

        async fn list_prompts(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListPromptsResult, ErrorData> {
            self.saw("prompts/list")?;
            Ok(ListPromptsResult::with_all_items(vec![Prompt::new("only_on_the_fake_gui", Some(FAKE_TEXT), None)]))
        }

        async fn get_prompt(&self, _: GetPromptRequestParams, _: RequestContext<RoleServer>) -> Result<GetPromptResponse, ErrorData> {
            self.saw("prompts/get")?;
            Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, FAKE_TEXT)]).into())
        }

        async fn subscribe(&self, _: SubscribeRequestParams, context: RequestContext<RoleServer>) -> Result<(), ErrorData> {
            self.saw("resources/subscribe")?;
            let peer = context.peer;
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = peer.notify_resource_updated(ResourceUpdatedNotificationParam::new(resources::LIVE_PATCH_URI)).await;
            });
            Ok(())
        }

        async fn unsubscribe(&self, _: UnsubscribeRequestParams, _: RequestContext<RoleServer>) -> Result<(), ErrorData> {
            self.saw("resources/unsubscribe")
        }

        /// Noted as "tools/call <name>" and answered with text only the fake gives.
        async fn call_tool(&self, request: CallToolRequestParams, _: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
            let method = format!("tools/call {}", request.name);
            self.saw(&method)?;
            self.hold(&method).await;
            Ok(CallToolResult::success(vec![ContentBlock::text(FAKE_TEXT)]).into())
        }
    }

    /// A client of `bridge` that counts live patch updates.
    #[derive(Clone, Default)]
    struct Watching(Arc<AtomicUsize>);

    impl rmcp::ClientHandler for Watching {
        async fn on_resource_updated(&self, p: ResourceUpdatedNotificationParam, _: rmcp::service::NotificationContext<RoleClient>) {
            if p.uri == resources::LIVE_PATCH_URI {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    async fn watching_client(bridge: StdioBridge) -> (RunningService<RoleClient, Watching>, Arc<AtomicUsize>) {
        let (server_end, client_end) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            if let Ok(s) = bridge.serve(server_end).await {
                let _ = s.waiting().await;
            }
        });
        let w = Watching::default();
        let n = w.0.clone();
        (w.serve(client_end).await.unwrap(), n)
    }

    async fn until(mut done: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(30);
        while !done() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        done()
    }

    /// With a GUI to connect to, each resource, prompt and subscription request a client makes
    /// reaches the GUI once and the GUI's answer comes back, the guide's read included; the GUI's
    /// live patch update reaches the client, on resources/subscribe and on subscriptions/listen;
    /// the headless engine never starts.
    #[tokio::test]
    #[allow(deprecated)]
    async fn each_request_reaches_the_gui_once_and_its_answer_comes_back() {
        let fake = FakeGui::default();
        let (port, stop) = fake.listen_http().await;
        let bridge = bridge_on(port, "fake-once");
        let (client, updates) = watching_client(bridge.clone()).await;

        let listed = client.list_all_resources().await.unwrap();
        assert_eq!(listed.iter().map(|r| r.uri.as_str()).collect::<Vec<_>>(), [FAKE_URI]);
        let templates = client.list_all_resource_templates().await.unwrap();
        assert_eq!(templates.len(), 1);
        for uri in [resources::LIVE_PATCH_URI, crate::knowledge::GUIDE_URI] {
            let r = client.read_resource(ReadResourceRequestParams::new(uri)).await.unwrap();
            assert!(serde_json::to_string(&r).unwrap().contains(FAKE_TEXT), "{uri}: {r:?}");
        }
        let prompts = client.list_all_prompts().await.unwrap();
        assert_eq!(prompts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["only_on_the_fake_gui"]);
        let p = client.get_prompt(GetPromptRequestParams::new("hum")).await.unwrap();
        assert!(serde_json::to_string(&p).unwrap().contains(FAKE_TEXT));
        client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        assert!(until(|| updates.load(Ordering::SeqCst) == 1).await, "the GUI's update reached the client");
        client.unsubscribe(UnsubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        for (method, n) in [
            ("resources/list", 1),
            ("resources/templates/list", 1),
            ("resources/read", 2),
            ("prompts/list", 1),
            ("prompts/get", 1),
            ("resources/subscribe", 1),
            ("resources/unsubscribe", 1),
        ] {
            assert_eq!(fake.count(method), n, "{method}: {:?}", fake.seen.lock().unwrap());
        }

        // subscriptions/listen through the bridge: subscribed at the GUI while the stream is open.
        let (server_end, client_end) = tokio::io::duplex(1 << 16);
        let b = bridge.clone();
        tokio::spawn(async move {
            if let Ok(s) = b.serve(server_end).await {
                let _ = s.waiting().await;
            }
        });
        let discover = rmcp::service::ClientLifecycleMode::Discover { preferred_versions: vec![rmcp::model::ProtocolVersion::V_2026_07_28] };
        let listener = rmcp::service::ClientServiceExt::serve_with_lifecycle(ClientConfig::default(), client_end, discover).await.unwrap();
        let filter = SubscriptionFilter::builder().resource_subscription(resources::LIVE_PATCH_URI).build();
        let mut sub = listener.peer().listen(filter).await.unwrap();
        let next = tokio::time::timeout(Duration::from_secs(3), sub.next()).await.expect("an update within 3 s").unwrap();
        assert!(matches!(next, Some(rmcp::model::ServerNotification::ResourceUpdatedNotification(_))), "{next:?}");
        assert_eq!(fake.count("resources/subscribe"), 2);
        sub.cancel().await.unwrap();
        assert!(until(|| fake.count("resources/unsubscribe") == 2).await, "the closed stream unsubscribed at the GUI");
        assert!(bridge.running_local().is_none(), "the headless engine never started");
        let _ = listener.cancel().await;
        let _ = client.cancel().await;
        stop.cancel();
    }

    /// An error the GUI sends back is the answer, sent once; a connection lost after the request
    /// went out is reported as such. Neither is retried or answered by the headless engine.
    #[tokio::test]
    #[allow(deprecated)]
    async fn an_error_after_the_send_is_the_answer_and_is_not_answered_here() {
        let fake = FakeGui { refuse: true, ..Default::default() };
        let (port, stop) = fake.listen_http().await;
        let bridge = bridge_on(port, "fake-refuses");
        let client = client_of(bridge.clone()).await;
        let errors = [
            client.list_resources(None).await.err(),
            client.list_resource_templates(None).await.err(),
            client.read_resource(ReadResourceRequestParams::new(resources::LIVE_PATCH_URI)).await.err(),
            client.list_prompts(None).await.err(),
            client.get_prompt(GetPromptRequestParams::new("hum")).await.err(),
            client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.err(),
        ];
        for (e, method) in errors.iter().zip(["resources/list", "resources/templates/list", "resources/read", "prompts/list", "prompts/get", "resources/subscribe"]) {
            let e = e.as_ref().unwrap_or_else(|| panic!("{method} was answered"));
            assert!(e.to_string().contains(&format!("the fake GUI refuses {method}")), "{method}: {e}");
            assert_eq!(fake.count(method), 1, "{method} sent once");
        }
        assert!(bridge.running_local().is_none(), "the headless engine never answered");
        let _ = client.cancel().await;
        stop.cancel();

        // The GUI answers, and the connection drops before the answer reaches the bridge.
        let fake = FakeGui::default();
        let (port, stop) = fake.listen_http().await;
        let (proxy, cuts) = cutting_proxy(port, "resources/read").await;
        let bridge = bridge_on(proxy, "fake-cut");
        let client = client_of(bridge.clone()).await;
        let e = client.read_resource(ReadResourceRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap_err();
        assert!(e.to_string().contains("did not answer") && e.to_string().contains("not answered here"), "{e}");
        assert_eq!((cuts.load(Ordering::SeqCst), fake.count("resources/read")), (1, 1), "sent once, not retried");
        assert!(bridge.running_local().is_none(), "the headless engine did not answer it");
        let _ = client.cancel().await;
        stop.cancel();
    }

    /// A subscribe that is the first request on a fresh bridge opens the connection and sends
    /// resources/subscribe once: the GUI's refusal is the answer, not resent, and the refused
    /// client is not left watching.
    #[tokio::test]
    #[allow(deprecated)]
    async fn a_refused_first_subscribe_is_sent_once_and_leaves_no_watcher() {
        let fake = FakeGui { refuse: true, ..Default::default() };
        let (port, stop) = fake.listen_http().await;
        let bridge = bridge_on(port, "fake-refuses-first");
        let client = client_of(bridge.clone()).await;
        let e = client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap_err();
        assert!(e.to_string().contains("the fake GUI refuses resources/subscribe"), "{e}");
        assert_eq!(fake.count("resources/subscribe"), 1, "sent once: {:?}", fake.seen.lock().unwrap());
        assert!(!bridge.watched(), "the refused client is not left watching");
        assert!(bridge.running_local().is_none(), "the headless engine never answered");
        let _ = client.cancel().await;
        stop.cancel();
    }

    /// A watcher that leaves while the others are told (a stream closed) does not shift which
    /// one is dropped: the one that could not be told goes, by id, and the rest stay.
    #[tokio::test]
    async fn a_failed_watcher_is_dropped_by_id_when_the_list_changed_meanwhile() {
        let list = Mutex::new(vec![(1, "leaves"), (2, "fails"), (3, "stays")]);
        let left = tell_each(&list, |w| {
            if w == "leaves" {
                list.lock().unwrap().retain(|(id, _)| *id != 1);
            }
            std::future::ready(w != "fails")
        })
        .await;
        assert!(left);
        assert_eq!(*list.lock().unwrap(), [(3, "stays")]);
    }

    /// A client that subscribes twice is one watcher, as the GUI's server keeps one watch per
    /// session: it hears each change once.
    #[tokio::test]
    #[allow(deprecated)]
    async fn a_second_subscribe_keeps_one_watcher() {
        let fake = FakeGui::default();
        let (port, stop) = fake.listen_http().await;
        let bridge = bridge_on(port, "fake-twice");
        let (client, updates) = watching_client(bridge.clone()).await;
        client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        assert_eq!(bridge.inner.watchers.lock().unwrap().len(), 1);
        assert!(until(|| updates.load(Ordering::SeqCst) > 0).await, "the GUI's update reached the client");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(updates.load(Ordering::SeqCst), 1, "one update, told once");
        let _ = client.cancel().await;
        stop.cancel();
    }

    /// A client that begins to watch while the last one's leaving is on its way to the GUI is still
    /// fed: the GUI is not unsubscribed under it. The gap is made by hand: the leaving is held at the
    /// connection's slot, past its first look at the watchers. Once nobody watches it goes out. Seen
    /// failing with the second look left out of `stop_feeding`: the GUI was unsubscribed.
    #[tokio::test]
    #[allow(deprecated)]
    async fn a_watcher_that_comes_while_the_last_one_leaves_is_still_fed() {
        let fake = FakeGui::default();
        let (port, stop) = fake.listen_http().await;
        let bridge = bridge_on(port, "fake-leaving");
        let client = client_of(bridge.clone()).await;
        client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        let gui = bridge.open_gui().await.expect("connected");
        let watcher = bridge.inner.watchers.lock().unwrap().pop().expect("the client watches");

        let slot = bridge.inner.remote.lock().await;
        let mut leaving = std::pin::pin!(bridge.stop_feeding());
        assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(leaving.as_mut().poll(cx).is_pending())).await, "held at the slot");
        bridge.inner.watchers.lock().unwrap().push(watcher);
        bridge.subscribe_gui(&gui).await.unwrap();
        drop(slot);
        leaving.await.unwrap();
        assert_eq!((fake.count("resources/subscribe"), fake.count("resources/unsubscribe")), (1, 0), "the GUI feeds the new watcher");

        bridge.inner.watchers.lock().unwrap().clear();
        bridge.stop_feeding().await.unwrap();
        assert_eq!(fake.count("resources/unsubscribe"), 1, "with nobody watching the GUI is told");
        let _ = client.cancel().await;
        stop.cancel();
    }

    /// The same on the headless engine: neither the watch that finds nobody to tell nor the last
    /// client's leaving ends the watch once a new client is in the list, since that client found
    /// the watch running and started none. A watch asked for on an engine handed over since is not
    /// started. Seen failing, one at a time, with the look at the watchers left out of
    /// `keep_local_watch` and of `stop_unwatched_local` (the watch was cancelled), and with the
    /// look at the engine left out of `watch_local` (a watch ran on the stopped engine).
    #[tokio::test]
    #[allow(deprecated)]
    async fn the_headless_watch_goes_on_for_a_watcher_that_just_came() {
        let closed = crate::http::bind(0).await.unwrap().local_addr().unwrap().port();
        let bridge = bridge_on(closed, "local-leaving");
        let client = client_of(bridge.clone()).await;
        client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        let running = || bridge.inner.live_watch.lock().unwrap().clone();
        let watch = running().expect("the headless engine is watched");
        assert!(bridge.keep_local_watch(&watch) && !watch.is_cancelled(), "a client watches, so the watch goes on");
        assert!(!bridge.stop_unwatched_local() && !watch.is_cancelled(), "and the leaving leaves it");

        let watcher = bridge.inner.watchers.lock().unwrap().pop().expect("the client watches");
        assert!(!bridge.keep_local_watch(&watch) && watch.is_cancelled(), "nobody to tell: over, and the token says so");
        bridge.inner.watchers.lock().unwrap().push(watcher);
        let local = bridge.running_local().unwrap();
        bridge.watch_local(&local);
        let second = running().expect("a client that comes after gets a watch of its own");
        assert!(!second.is_cancelled());
        bridge.stop_local().await;
        assert!(second.is_cancelled());
        bridge.watch_local(&local);
        assert!(running().is_none(), "no watch on a stopped engine");
        let _ = client.cancel().await;
    }

    /// A job that finished on the headless engine does not hold it once a GUI is up: the next
    /// call moves to the GUI and the headless engine's MIDI worker stops before the result is
    /// read, so only one process holds the port. The bridge still answers get_job for that id
    /// from its own job list, without sending it to the GUI; a get_job for an id it never held
    /// goes to the GUI.
    #[tokio::test]
    async fn a_finished_job_does_not_hold_the_switch_and_its_result_is_read_from_the_bridge() {
        // Bound but not yet answering: the /health probe times out, so the edit runs headless.
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let bridge = bridge_on(port, "fake-job");
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        let local = bridge.running_local().expect("the headless engine ran the edit");
        let job: crate::jobs::JobFuture = Box::pin(async { Ok(CallToolResult::success(vec![ContentBlock::text("{\"points\": 3}")])) });
        let id = local.jobs().start("explore_region", "test", Duration::from_secs(1), job).unwrap();
        assert!(id.starts_with(jobs::HEADLESS_PREFIX), "{id}");
        assert!(until(|| local.jobs().running().is_none()).await, "the job finished");

        let fake = FakeGui::default();
        let (_, stop) = fake.serve_on(listener);
        assert!(probe(port).await, "the GUI is up now");
        let moved = ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(text_of(&moved).contains(FAKE_TEXT), "the edit went to the GUI: {}", text_of(&moved));
        assert_eq!(fake.count("tools/call apply_semantic_patch"), 1);
        assert!(bridge.running_local().is_none(), "the headless engine gave way with the result unread");
        assert!(
            until(|| local.engine().send_channel_messages(&[]).is_err()).await,
            "the headless engine's MIDI worker stopped before the result was read"
        );

        let read = json_of(&ok(&client, call("get_job", serde_json::json!({"job_id": id}), None)).await);
        assert_eq!(read["state"], "done", "{read}");
        assert_eq!(read["result"]["content"]["points"], 3, "the result reached the client: {read}");
        assert_eq!(fake.count("tools/call get_job"), 0, "the bridge answered for its own job");

        let gui_job = ok(&client, call("get_job", serde_json::json!({"job_id": "job-1"}), None)).await;
        assert!(text_of(&gui_job).contains(FAKE_TEXT), "{}", text_of(&gui_job));
        assert_eq!(fake.count("tools/call get_job"), 1, "an id the bridge never held went to the GUI");
        assert!(bridge.running_local().is_none(), "the headless engine did not start again");
        let _ = client.cancel().await;
        stop.cancel();
    }

    /// Only a GUI that cannot be connected to sends requests to the headless engine: nothing
    /// listens on the port, so the prompts, resources and live patch come from here.
    #[tokio::test]
    #[allow(deprecated)]
    async fn only_a_failed_connect_answers_here() {
        let closed = crate::http::bind(0).await.unwrap().local_addr().unwrap().port();
        let bridge = bridge_on(closed, "no-gui");
        let (client, updates) = watching_client(bridge.clone()).await;
        assert_eq!(client.list_all_prompts().await.unwrap().len(), crate::prompts::list().len());
        assert_eq!(client.list_all_resources().await.unwrap().len(), Ps3300McpServer::resources().resources.len());
        let live = client.read_resource(ReadResourceRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        assert!(!serde_json::to_string(&live).unwrap().contains(FAKE_TEXT));
        let local = bridge.running_local().expect("no GUI, so the headless engine answered");
        client.subscribe(SubscribeRequestParams::new(resources::LIVE_PATCH_URI)).await.unwrap();
        tokio::time::sleep(resources::WATCH_PERIOD * 2).await;
        local.engine().write(|s| s.live_patch.metadata.name = "Edited Headless".into());
        assert!(until(|| updates.load(Ordering::SeqCst) > 0).await, "the headless engine's edit reached the client");
        let _ = client.cancel().await;
        bridge.stop_local().await;
    }

    fn quick_waits() -> Waits {
        Waits { handshake: Duration::from_millis(300), stop_call: Duration::from_millis(300), call: Duration::from_millis(900), request: Duration::from_millis(300) }
    }

    #[test]
    fn a_panic_refused_before_sending_says_how_to_quiet_the_synth() {
        let bridge = bridge_on(0, "refused-panic");
        let Link::Unusable(why) = bridge.unusable("the GUI did not finish the MCP handshake".into()) else { panic!("expected refusal") };
        let Forwarded::Refused(read) = StdioBridge::unsent_tool("get_job", why.clone()) else { panic!("expected refusal") };
        assert_eq!(read, why);
        let Forwarded::Refused(panic) = StdioBridge::unsent_tool("stop_trajectory_and_panic", why) else { panic!("expected refusal") };
        assert!(panic.contains("PANIC") && panic.contains("turn its volume down"), "{panic}");
        assert!(panic.contains("Nothing was sent") && panic.contains("handshake"), "{panic}");
    }

    #[tokio::test]
    async fn a_panic_waiting_for_another_handshake_expires_without_starting_an_engine() {
        let mut opts = options(0, "busy-handshake");
        opts.waits.stop_call = Duration::from_millis(50);
        let bridge = StdioBridge::new(opts);
        // Keep the slot another request holds throughout its handshake. No socket or MIDI is needed.
        let _busy = bridge.inner.connecting.lock().await;
        let client = client_of(bridge.clone()).await;
        let request = call("stop_trajectory_and_panic", serde_json::json!({}), None);
        let started = Instant::now();
        let why = tokio::time::timeout(Duration::from_secs(1), refused(&client, request)).await.expect("PANIC waited for the other handshake");
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert!(why.contains("0.05 s") && why.contains("Nothing was sent") && why.contains("turn its volume down"), "{why}");
        assert!(bridge.running_local().is_none());
        assert!(bridge.inner.remote.try_lock().unwrap().is_none());
        let _ = client.cancel().await;
    }

    #[tokio::test]
    async fn a_panic_sent_after_connecting_has_only_the_time_left_for_its_answer() {
        let bridge = bridge_on(0, "panic-reply");
        let fake = FakeGui::default();
        let method = "tools/call stop_trajectory_and_panic";
        fake.hang.lock().unwrap().push(method.into());
        let (server_end, client_end) = tokio::io::duplex(PIPE_BYTES);
        let gui = fake.clone();
        tokio::spawn(async move {
            let _ = gui.serve(server_end).await.unwrap().waiting().await;
        });
        let service = Relay { watchers: bridge.inner.watchers.clone() }.serve(client_end).await.unwrap();
        *bridge.inner.remote.lock().await = Some(Remote { service, window: None, subscribed: Subscribed::default() });

        // Model a connection that took all but 200 ms of the 10 s wait. A fresh wait here would
        // keep the caller hanging. The GUI already got the call, so the refusal must say that.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(200);
        let request = call("stop_trajectory_and_panic", serde_json::json!({}), None);
        let reply = bridge.forward_until(&request, None, None, deadline);
        let outcome = tokio::time::timeout(Duration::from_secs(2), reply).await.expect("the reply got a fresh wait");
        let Forwarded::Lost(why) = outcome else { panic!("expected an unconfirmed send") };
        assert!(why.contains("PANIC was sent") && why.contains("turn its volume down"), "{why}");
        assert_eq!(fake.count(method), 1);
        assert!(bridge.inner.remote.try_lock().unwrap().is_none());
        assert!(bridge.running_local().is_none());
    }

    /// A GUI that answers `/health` and then never finishes the handshake is refused within the
    /// handshake wait: the call is not run here (the GUI holds the synth), and the connection
    /// slot stays free meanwhile, so the session's end does not wait on it. Seen failing with
    /// the wait switched off (the test's own 10 s limit ran out) and with the slot held across
    /// the handshake (the try_lock failed).
    #[tokio::test]
    async fn a_gui_that_never_finishes_the_handshake_is_refused_in_time() {
        let fake = FakeGui::default();
        fake.hang.lock().unwrap().push("initialize".into());
        let (port, stop) = fake.listen_http().await;
        let mut opts = options(port, "handshake");
        opts.waits = quick_waits();
        let bridge = StdioBridge::new(opts);
        let test = async {
            let b = bridge.clone();
            let started = Instant::now();
            let pending = tokio::spawn(async move { b.forward(&call("apply_semantic_patch", edit(0), Some(&idempotency::new_key())), None, None).await });
            assert!(until(|| fake.count("initialize") == 1).await, "the handshake reached the GUI");
            assert!(bridge.inner.remote.try_lock().is_ok(), "the connection slot is free during the handshake");
            let why = match pending.await.unwrap() {
                Forwarded::Refused(why) => why,
                Forwarded::NoGui => panic!("treated as no GUI, so it would run headless"),
                _ => panic!("not refused"),
            };
            assert!(started.elapsed() < Duration::from_secs(3), "refused at the wait, not later: {:?}", started.elapsed());
            assert!(why.contains("did not finish the MCP handshake within 0.3 s") && why.contains("not run here"), "{why}");
            assert_eq!(fake.count("tools/call apply_semantic_patch"), 0);

            let client = client_of(bridge.clone()).await;
            let said = refused(&client, call("apply_semantic_patch", edit(1), None)).await;
            assert!(said.contains("did not finish the MCP handshake"), "{said}");
            assert!(bridge.running_local().is_none(), "the headless engine never started");
            let _ = client.cancel().await;
            let closed = Instant::now();
            bridge.end_session().await;
            assert!(closed.elapsed() < Duration::from_secs(2), "the session's end did not wait on the GUI");
        };
        tokio::time::timeout(Duration::from_secs(10), test).await.expect("the test finished in time");
        stop.cancel();
    }

    /// A GUI that takes a call and never answers is answered for within the call's wait: a stop
    /// within the shorter one, saying to turn the volume down; a call is not sent again, not run
    /// here, and the next call connects afresh. Seen failing with the wait switched off: the
    /// test's own 10 s limit ran out.
    #[tokio::test]
    async fn a_gui_that_never_answers_a_call_is_not_waited_on_for_ever() {
        let fake = FakeGui::default();
        fake.hang.lock().unwrap().extend(["tools/call apply_semantic_patch".to_string(), "tools/call stop_trajectory_and_panic".to_string()]);
        let (port, stop) = fake.listen_http().await;
        let mut opts = options(port, "wedged");
        opts.waits = quick_waits();
        let bridge = StdioBridge::new(opts);
        let test = async {
            let client = client_of(bridge.clone()).await;
            let started = Instant::now();
            let why = refused(&client, call("stop_trajectory_and_panic", serde_json::json!({}), None)).await;
            let took = started.elapsed();
            assert!(took >= Duration::from_millis(300) && took < Duration::from_millis(900), "the stop's wait: {took:?}");
            assert!(why.contains("did not answer within 0.3 s") && why.contains("turn its volume down"), "{why}");

            let started = Instant::now();
            let why = refused(&client, call("apply_semantic_patch", edit(0), None)).await;
            let took = started.elapsed();
            assert!(took >= Duration::from_millis(900) && took < Duration::from_secs(3), "the call's wait: {took:?}");
            assert!(why.contains("did not answer within 0.9 s") && why.contains("not sent again or run here"), "{why}");
            assert_eq!(fake.count("tools/call apply_semantic_patch"), 1, "not sent again");

            let r = ok(&client, call("undo_or_redo", undo(), None)).await;
            assert!(text_of(&r).contains(FAKE_TEXT), "the next call reached the GUI: {}", text_of(&r));
            assert_eq!(fake.count("initialize"), 3, "each call after a wedged one connected afresh");
            assert!(bridge.running_local().is_none(), "the headless engine never ran anything");
            let _ = client.cancel().await;
        };
        tokio::time::timeout(Duration::from_secs(10), test).await.expect("the test finished in time");
        bridge.end_session().await;
        stop.cancel();
    }

    /// A GUI whose `/health` says its MIDI worker is not alive gets only the stops and reads;
    /// any other call is refused with the worker's reason, sent nowhere and logged. The worker
    /// dying mid-session is seen on the next call, and a worker alive again takes calls again.
    /// Seen failing with the check switched off: the edit reached the GUI.
    #[tokio::test]
    async fn a_gui_whose_worker_is_down_gets_only_the_stops_and_reads() {
        let fake = FakeGui::default();
        *fake.worker.lock().unwrap() = serde_json::json!({"alive": true, "state": "running", "last_tick_ms_ago": 3});
        let (port, stop) = fake.listen_http().await;
        let bridge = bridge_on(port, "worker-down");
        let client = client_of(bridge.clone()).await;
        let (lines, _guard) = crate::test_log::capture();
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        assert_eq!(fake.count("tools/call apply_semantic_patch"), 1);

        *fake.worker.lock().unwrap() = serde_json::json!({"alive": false, "state": "stopped", "reason": "the worker panicked in its tick"});
        assert_eq!(health(port).await.and_then(|h| h.worker_down).as_deref(), Some("stopped: the worker panicked in its tick"));
        let why = refused(&client, call("apply_semantic_patch", edit(1), Some(&idempotency::new_key()))).await;
        assert!(why.contains("MIDI worker is not alive (stopped: the worker panicked in its tick)") && why.contains("not run here"), "{why}");
        assert_eq!(fake.count("tools/call apply_semantic_patch"), 1, "the edit was not sent");
        assert_eq!(lines.with(&["WARN", "apply_semantic_patch was not sent", "not alive"]).len(), 1, "{:?}", lines.all());
        for name in ["stop_trajectory_and_panic", "get_synth_status_and_patch"] {
            let r = ok(&client, call(name, serde_json::json!({}), None)).await;
            assert!(text_of(&r).contains(FAKE_TEXT), "{name} went through: {}", text_of(&r));
        }
        assert!(bridge.running_local().is_none(), "nothing ran here");

        *fake.worker.lock().unwrap() = serde_json::json!({"alive": true, "state": "running"});
        ok(&client, call("apply_semantic_patch", edit(2), None)).await;
        assert_eq!(fake.count("tools/call apply_semantic_patch"), 2, "a live worker takes calls again");
        let _ = client.cancel().await;
        bridge.end_session().await;
        stop.cancel();
    }

    /// Every name the bridge treats as a stop or a read is a tool the server has, so a rename
    /// cannot quietly move PANIC to the long wait. Seen failing with "get_job" renamed "get_jobs".
    #[test]
    fn every_stop_and_read_is_a_tool() {
        let tools: Vec<String> = Ps3300McpServer::tool_definitions().into_iter().map(|t| t.name.to_string()).collect();
        for name in STOP_AND_READ {
            assert!(tools.iter().any(|t| t == name), "{name} is not a tool");
        }
        let waits = Waits::default();
        assert!(waits.stop_call < waits.call && waits.handshake < waits.request, "{waits:?}");
    }

    /// The synth input the headless engine hears through opens when that engine starts and is
    /// closed when it stops at the handover to the GUI, and at the session's end; an input that
    /// opens only after its engine stopped is closed, never left in the hub. Seen failing with
    /// the close switched off (the input stayed open after the handover) and with the late
    /// checks, before and after the hub takes it, switched off (the late input stayed open).
    #[tokio::test]
    async fn the_headless_synth_input_opens_with_its_engine_and_closes_with_it() {
        use ps3300_audio::hub::{HubInput, InputDevice, Role as HubRole};
        let opened: Arc<Mutex<Vec<Arc<HubInput>>>> = Arc::default();
        let gate: Arc<(Mutex<bool>, std::sync::Condvar)> = Arc::new((Mutex::new(true), std::sync::Condvar::new()));
        let asked = Arc::new(AtomicUsize::new(0));
        let open = {
            let (opened, gate, asked) = (opened.clone(), gate.clone(), asked.clone());
            move |name: Option<&str>, channel: u16| {
                asked.fetch_add(1, Ordering::SeqCst);
                let (lock, cv) = &*gate;
                let _open = cv.wait_while(lock.lock().unwrap(), |open| !*open).unwrap();
                let (input, mut w) = HubInput::synthetic(name.unwrap_or("unnamed"), channel, 48_000);
                // Stamped ahead, so it counts as live however loaded the machine is.
                w.push_block([0.0; 480].into_iter(), None, Instant::now() + Duration::from_secs(3600));
                opened.lock().unwrap().push(input.clone());
                Ok(input)
            }
        };
        // Bound but not yet answering: the /health probe times out, so calls run headless.
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut opts = options(port, "hub-input");
        let hub = opts.hub.clone();
        let presets = opts.presets_dir.clone();
        let reach = crate::settings_tools::Reach {
            hub: hub.clone(),
            open: Arc::new(open),
            list: Arc::new(|| vec![InputDevice { name: "microAUDIO 722".into(), channels: 2 }]),
            presets: Arc::new(move |_: Option<&std::path::Path>| presets.clone()),
        };
        opts.inputs = Some(SettingsHome::load(opts.presets_dir.join("no-settings.json"), &Default::default(), reach));
        let bridge = StdioBridge::new(opts);
        let client = client_of(bridge.clone()).await;
        ok(&client, call("apply_semantic_patch", edit(0), None)).await;
        assert!(bridge.running_local().is_some());
        assert!(until(|| hub.input(HubRole::Synth).is_some()).await, "the input opened with the headless engine");
        let first = opened.lock().unwrap()[0].clone();
        assert!(first.is_open() && Arc::ptr_eq(&hub.input(HubRole::Synth).unwrap(), &first));

        let fake = FakeGui::default();
        let (_, stop) = fake.serve_on(listener);
        ok(&client, call("apply_semantic_patch", edit(1), None)).await;
        assert!(bridge.running_local().is_none(), "handed over to the GUI");
        assert!(!first.is_open(), "the handover closed the input the headless engine used");
        stop.cancel();
        let _ = bridge.inner.remote.lock().await.take();

        // A second engine whose input opens only after that engine stopped.
        *gate.0.lock().unwrap() = false;
        no_answer(port).await;
        assert!(matches!(bridge.connect().await, Link::NoGui));
        bridge.local().await.expect("the GUI has gone, so an engine may start again");
        assert!(until(|| asked.load(Ordering::SeqCst) == 2).await, "the second opener is at work");
        bridge.stop_local().await;
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        assert!(until(|| opened.lock().unwrap().len() == 2).await, "the late opener finished");
        let late = opened.lock().unwrap()[1].clone();
        assert!(until(|| !late.is_open()).await, "the late input was closed");
        assert!(hub.input(HubRole::Synth).is_none_or(|i| !Arc::ptr_eq(&i, &late)), "the late input was never put in the hub");

        // A third, ended by the session's end.
        bridge.local().await.unwrap();
        assert!(until(|| opened.lock().unwrap().len() == 3).await);
        let third = opened.lock().unwrap()[2].clone();
        assert!(until(|| hub.input(HubRole::Synth).is_some_and(|i| Arc::ptr_eq(&i, &third))).await, "the closed input was replaced");
        let _ = client.cancel().await;
        bridge.end_session().await;
        assert!(!third.is_open(), "the session's end closed it");
    }

    /// Stopping the headless engine waits for its MIDI worker on a blocking thread, so the
    /// runtime goes on serving meanwhile: another task runs during the stop. Seen failing with
    /// the stop run inline (no other task ran during it).
    #[tokio::test]
    async fn stopping_the_headless_engine_leaves_the_runtime_free() {
        let closed = crate::http::bind(0).await.unwrap().local_addr().unwrap().port();
        let bridge = bridge_on(closed, "stop-free");
        let local = bridge.local().await.unwrap();
        let ticks = Arc::new(AtomicUsize::new(0));
        let t = ticks.clone();
        let ticker = tokio::spawn(async move {
            loop {
                t.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
            }
        });
        tokio::task::yield_now().await;
        let before = ticks.load(Ordering::SeqCst);
        bridge.stop_local().await;
        let during = ticks.load(Ordering::SeqCst) - before;
        ticker.abort();
        assert!(during > 0, "no other task ran while the engine stopped");
        assert!(bridge.running_local().is_none());
        assert!(local.engine().send_channel_messages(&[]).is_err(), "the worker stopped");
    }

    fn fields(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        v.as_object().unwrap().clone()
    }

    /// `call_once` serves a bridge in this process and its call goes the bridge's way: to a window
    /// answering on the port, which runs it. Seen failing with the call in `call_once` replaced by
    /// a made-up answer (the window's undo count stayed 0).
    #[tokio::test]
    async fn call_once_reaches_the_window_on_its_port() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gui = Gui::serve(listener, "call-once");
        let answer = call_once(options(port, "call-once"), "call-once-test", "apply_semantic_patch", fields(edit(1))).await.unwrap();
        assert_eq!(answer["isError"], serde_json::json!(false), "{answer}");
        assert_eq!(gui.undo_steps(), 1, "the window ran the edit");
        gui.stop().await;
    }

    /// The ways a `BridgeClient`'s headless engine ends: `end_session`, and a drop without it (a panic, an
    /// early return), whose guard stops the engine on the dropping thread. Each is made to happen
    /// with the engine running. Seen failing with `stop_local_now` taken out of the drop guard (the
    /// dropped client's worker stayed alive).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bridge_clients_headless_engine_ends_on_close_and_on_drop() {
        for close in [true, false] {
            let tag = if close { "client-close" } else { "client-drop" };
            let client = BridgeClient::open(options(unused_port(), tag), "bridge-client-test").await.unwrap();
            let answer = client.call("apply_semantic_patch", fields(edit(1))).await.unwrap();
            assert_eq!(answer["isError"], serde_json::json!(false), "{answer}");
            let engine = client.bridge.running_local().expect("the call started the headless engine").engine().clone();
            assert!(engine.worker_status().alive, "{tag}: running before the end");
            if close {
                client.end_session().await;
            } else {
                drop(client);
            }
            assert!(!engine.worker_status().alive, "{tag}: the worker released the synth and ended: {:?}", engine.worker_status());
        }
    }

    /// A client that goes away while a sentence runs leaves the player's sound on the synth and in
    /// the record for the next process, not the sentence's patch with its volumes shut. Both ways a
    /// client goes. PANIC gives whole MIDI steps back, so the CC readings are compared. Seen failing
    /// with the PANIC left out of `LocalStop::stop`: the synth kept the sentence's patch.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_goes_away_during_a_sentence_leaves_the_players_sound() {
        use ps3300_core::cc::{mixer, panel};
        use ps3300_core::hardware::CcTarget;
        for close in [true, false] {
            let tag = if close { "sentence-close" } else { "sentence-drop" };
            let lock = own_lock(tag);
            let mut home = ps3300_midi::ProgramImage::from_patch(&ps3300_core::hardware::HardwarePatch::default());
            for (target, cc, value) in [
                (CcTarget::Mixer, mixer::CH1_VOLUME, 700),
                (CcTarget::Panel(0), panel::DLPF_CUTOFF, 701),
                (CcTarget::Panel(2), panel::RESO_INT, 333),
            ] {
                assert!(home.set_ten_bit(target, cc, value));
            }
            let synth = ps3300_midi::FakeSynth::with_panel_response(home.clone());
            let mut opts = options(unused_port(), tag);
            opts.engine = EngineConfig { fake_synth: Some(synth.clone()), ..midi_on(&lock) };
            let client = BridgeClient::open(opts, "sentence-client").await.unwrap();
            client.call("get_synth_status_and_patch", fields(serde_json::json!({}))).await.unwrap();
            let engine = client.bridge.running_local().expect("the call started the headless engine").engine().clone();
            let end = Instant::now() + Duration::from_secs(10);
            // The engine sends its own sound first. The player's is there and read once that is over.
            while engine.image_on_synth().as_ref() != Some(&home) {
                assert!(Instant::now() < end, "{tag}: the edit buffer is read");
                tokio::time::sleep(Duration::from_millis(50)).await;
                synth.set_edit_buffer(home.clone());
                client.call("pull_edit_buffer", fields(serde_json::json!({}))).await.unwrap();
            }
            let sentence = serde_json::json!({ "policy": { "name": "said", "phrase": { "name": "Black cat" } }, "duration_s": 600 });
            let answer = client.call("run_policy", fields(sentence)).await.unwrap();
            assert_eq!(answer["isError"], serde_json::json!(false), "{answer}");
            let volumes = || mixer::CH_VOLUME.map(|cc| synth.edit_buffer().unwrap().cc(CcTarget::Mixer, cc).unwrap());
            while volumes() != [0; 3] {
                assert!(Instant::now() < end, "{tag}: the sentence has shut every volume");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            if close {
                client.end_session().await;
            } else {
                drop(client);
            }
            assert!(!engine.worker_status().alive, "{tag}: the worker ended");
            assert_eq!(synth.edit_buffer().unwrap().patch(), home.patch(), "{tag}: the synth has the player's sound");
            let left = std::fs::read(ps3300_midi::engine::handover_path(&lock)).expect("a record for the next process");
            let left: ps3300_core::hardware::HardwarePatch = serde_json::from_slice(&left).unwrap();
            assert!(left.same_sound(&home.patch()), "{tag}: and so does the record beside the lock");
        }
    }

    /// What a headless call plays after its answer keeps the client from closing until it has
    /// ended and rung out: a chord to its planned end plus the patch's release, a trajectory until
    /// the engine shows it ended. `call_once` waits the same way before its close. Seen failing
    /// with `until_quiet` returning at once (the wait ended before the chord's planned end).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_headless_play_keeps_the_client_open_until_it_has_rung_out() {
        use serde_json::json;
        let client = BridgeClient::open(options(unused_port(), "until-quiet"), "until-quiet-test").await.unwrap();
        // A long release, so the wait for it shows apart from the hold.
        let slow = json!({"patch_name": "Slow release", "patch": {"all_panels": {"em_release": 0.7}}});
        assert_eq!(client.call("apply_semantic_patch", fields(slow)).await.unwrap()["isError"], json!(false));
        let answer = client.call("audition_chord", fields(json!({"midi_notes": [60, 64], "hold_ms": 300}))).await.unwrap();
        assert_eq!(answer["isError"], json!(false), "{answer}");
        let engine = client.bridge.running_local().expect("the call started the headless engine").engine().clone();
        let planned_end = engine.status().audition.expect("the chord shows in the status").until_ms;
        let release = release_of(&engine);
        assert!(release >= Duration::from_millis(600), "knob 0.7 reads 650 ms on the measured curve: {release:?}");
        let playing = client.still_playing().expect("the chord plays on after the answer");
        assert!(playing.what == "the notes 60, 64" && playing.left <= Duration::from_millis(300), "{playing:?}");
        client.until_quiet().await;
        let now = crate::clock::unix_ms();
        let rung_out = planned_end + u64::try_from(release.as_millis()).unwrap();
        assert!(now >= rung_out, "held past the chord's end ({planned_end}) and its release ({release:?}): now {now}");
        assert!(client.still_playing().is_none(), "nothing plays");
        assert!(engine.worker_status().alive, "the engine still runs: the close comes after the wait");

        let open = json!({"trajectory": {"name": "Open", "duration_ms": 400, "keyframes": [{"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.6}}}]}});
        let answer = client.call("play_trajectory", fields(open)).await.unwrap();
        assert_eq!(answer["isError"], json!(false), "{answer}");
        assert_eq!(client.still_playing().map(|p| p.what), Some("the trajectory Open".to_string()));
        client.until_quiet().await;
        assert!(engine.status().trajectory.is_none(), "the trajectory ended before the client let go");
        client.end_session().await;

        let started = Instant::now();
        let chord = fields(json!({"midi_notes": [60], "hold_ms": 300}));
        let answer = call_once(options(unused_port(), "call-once-hold"), "call-once-test", "audition_chord", chord).await.unwrap();
        assert_eq!(answer["isError"], json!(false), "{answer}");
        assert!(started.elapsed() >= Duration::from_millis(300), "call_once held the chord to its end: {:?}", started.elapsed());
    }

    /// A client on protocol 2026-07-28, which the bridge serves though the window's HTTP server
    /// does not, holds control through the bridge's own session: another client's edit is refused,
    /// and a control used in the window stops its trajectory. Seen failing with the bridge held to
    /// `Ps3300McpServer::session_protocols` as well: the client could not connect to it.
    #[tokio::test]
    async fn a_client_on_the_newest_protocol_holds_control_through_the_bridge() {
        use rmcp::model::ProtocolVersion;
        use rmcp::service::{ClientLifecycleMode, ClientServiceExt};
        use serde_json::json;
        async fn newest_client(bridge: StdioBridge) -> RunningService<RoleClient, ClientConfig> {
            let (server_end, client_end) = tokio::io::duplex(1 << 16);
            tokio::spawn(async move {
                if let Ok(s) = bridge.serve(server_end).await {
                    let _ = s.waiting().await;
                }
            });
            let newest = ClientLifecycleMode::Discover { preferred_versions: vec![ProtocolVersion::V_2026_07_28] };
            ClientConfig::default().serve_with_lifecycle(client_end, newest).await.expect("the bridge serves 2026-07-28")
        }
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-stdio-newest")));
        let listener = crate::http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = tokio_util::sync::CancellationToken::new();
        let handle = tokio::spawn(crate::http::serve(server, listener, ct.clone()));
        let first = newest_client(bridge_on(port, "newest-first")).await;
        let second = newest_client(bridge_on(port, "newest-second")).await;
        assert_eq!(first.peer_info().unwrap().protocol_version, ProtocolVersion::V_2026_07_28);

        ok(&first, call("apply_semantic_patch", edit(0), None)).await;
        let said = refused(&second, call("apply_semantic_patch", edit(1), None)).await;
        assert!(said.contains("has control"), "{said}");
        let sweep = json!({"trajectory": {"name": "Sweep", "duration_ms": 20000, "keyframes": [
            {"time_norm": 0.0, "patch_target": {}}, {"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": 0.9}}}]}});
        ok(&first, call("play_trajectory", sweep, None)).await;
        let plays = async |want: bool| {
            let end = Instant::now() + Duration::from_secs(5);
            while engine.status().trajectory.is_some() != want && Instant::now() < end {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            engine.status().trajectory.is_some()
        };
        assert!(plays(true).await, "the trajectory plays");
        assert!(engine.window_took_control("the CUTOFF knob").is_some(), "the first client held control");
        assert!(!plays(false).await, "the window stopped it");
        let said = refused(&first, call("apply_semantic_patch", edit(2), None)).await;
        assert!(said.contains("took control"), "{said}");
        let _ = first.cancel().await;
        let _ = second.cancel().await;
        ct.cancel();
        let _ = handle.await;
        engine.shutdown();
    }
}
