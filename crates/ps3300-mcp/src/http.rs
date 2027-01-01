//! Streamable HTTP MCP endpoint on `127.0.0.1:<port>/mcp`, plus `/health`
//! so the stdio bridge can tell this server from anything else on the port.
//! `/health` also says whether the MIDI worker is alive (`worker`): a server
//! that answers while its worker is dead sends nothing to the synth.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, HOST, ORIGIN};
use axum::http::uri::Authority;
use axum::http::{HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use http_body::{Frame, SizeHint};
use rmcp::transport::streamable_http_server::session::SessionManager as _;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::poison::lock;
use crate::server::disconnect::Caller;
use crate::server::Ps3300McpServer;

pub const DEFAULT_PORT: u16 = 3300;
/// Marker the stdio bridge looks for in `/health`.
pub const SERVICE_ID: &str = "ps3300-workstation";
/// How long a session may send nothing before the server drops it and answers its id with 404.
/// rmcp 3.12.1's default (`SessionConfig::DEFAULT_KEEP_ALIVE`) is 300 s, and its session worker
/// resets the deadline only on a message, not while a call runs (`session/local.rs`). On 2026-12-10 that dropped the
/// "Thirty-Six Strings" runner's session in a 420 s wait between two calls. Jobs here run up to
/// 20 minutes (hold_beating_drone's cap) and are polled with get_job, so a client that starts one
/// and polls rarely keeps its session for 30 minutes. A longer life keeps nothing locked: the
/// control lease lapses on its own after 120 s idle (`ps3300_midi::control::LEASE_IDLE`).
pub const SESSION_KEEP_ALIVE: Duration = Duration::from_secs(30 * 60);

/// The session manager every HTTP session lives in.
fn session_manager() -> LocalSessionManager {
    let mut manager = LocalSessionManager::default();
    manager.session_config.keep_alive = Some(SESSION_KEEP_ALIVE);
    manager
}

pub async fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await
}

/// The Host names every route answers to. rmcp checks `/mcp` against the same list
/// (`StreamableHttpServerConfig::allowed_hosts`).
const ALLOWED_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];
/// The browser origins every route answers to, each on any port. A request with no Origin header
/// (every client that is not a browser) passes. rmcp checks `/mcp` against the same list.
const ALLOWED_ORIGINS: [&str; 2] = ["http://localhost", "http://127.0.0.1"];

/// Why a request is not from this machine's own programs or pages: its Host is another name (a web
/// page whose name was pointed at 127.0.0.1 sends its own), or a browser sent it from a page of
/// another site. `None` when it may be answered. The rules are rmcp 3.12.1's for `/mcp`
/// (`validate_dns_rebinding_headers`), which is private to it.
fn foreign(request: &Request) -> Option<(StatusCode, &'static str)> {
    let headers = request.headers();
    let named = match headers.get(HOST) {
        Some(host) => host.to_str().ok().and_then(|h| Authority::try_from(h).ok()),
        None => request.uri().authority().cloned(),
    };
    let Some(named) = named else { return Some((StatusCode::BAD_REQUEST, "Bad Request: missing or invalid Host header")) };
    let host = named.host().trim_matches(['[', ']']);
    if !ALLOWED_HOSTS.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        return Some((StatusCode::FORBIDDEN, "Forbidden: Host header is not allowed"));
    }
    let origin = headers.get(ORIGIN)?;
    let site = origin.to_str().ok().and_then(|o| Uri::try_from(o.trim()).ok()).and_then(|o| Some(format!("{}://{}", o.scheme_str()?, o.authority()?.host())));
    let ours = site.is_some_and(|s| ALLOWED_ORIGINS.iter().any(|a| a.eq_ignore_ascii_case(&s)));
    (!ours).then_some((StatusCode::FORBIDDEN, "Forbidden: Origin header is not allowed"))
}

/// The most a log line reads of a refused request's path, Host and Origin, bytes each. What is shown
/// can be a few times as long: a byte that is not UTF-8 is written as a mark of three, and some
/// characters are written as an escape such as `\u{300}`.
const REFUSED_SHOWN: usize = 120;
/// How long after a line on a refused request the next one may come.
const REFUSED_EVERY: Duration = Duration::from_secs(60);

/// The [`foreign`] requests one server has refused, as far as its log needs them.
#[derive(Default)]
struct Refusals {
    /// When the last line was written.
    logged: Option<Instant>,
    /// Refused since then.
    since: u64,
}

impl Refusals {
    /// Count a request refused at `now`. When a line is due, how many it stands for: this one and
    /// every one refused since the line before it.
    fn count(&mut self, now: Instant) -> Option<u64> {
        self.since += 1;
        if self.logged.is_some_and(|at| now.saturating_duration_since(at) < REFUSED_EVERY) {
            return None;
        }
        self.logged = Some(now);
        Some(std::mem::take(&mut self.since))
    }
}

/// Refuse a [`foreign`] request on every route, `/health` and any added later included: `/health`
/// names the process that holds the synth, with its command line.
///
/// A page left open on any site can send such requests without end, so the log is bounded: the
/// first refusal is written at once, then at most one line each [`REFUSED_EVERY`], with the count
/// since the line before and the latest request cut to [`REFUSED_SHOWN`]. The count belongs to this
/// server's router and ends with it: nothing is kept for the next server. A line comes only with a
/// refusal, so those counted after the last line stay unwritten when no other follows.
async fn refuse_foreign(refusals: Arc<Mutex<Refusals>>, request: Request, next: Next) -> Response {
    let Some((status, why)) = foreign(&request) else { return next.run(request).await };
    let due = lock(&refusals, "refused requests").count(Instant::now());
    if let Some(count) = due {
        let shown = |bytes: &[u8]| String::from_utf8_lossy(&bytes[..bytes.len().min(REFUSED_SHOWN)]).into_owned();
        let header = |name| request.headers().get(name).map(|v: &HeaderValue| shown(v.as_bytes()));
        let path = shown(request.uri().path().as_bytes());
        tracing::warn!(host = ?header(HOST), origin = ?header(ORIGIN), refused_since_last_line = count, "a request to {path} was refused: {why}");
    }
    (status, why).into_response()
}

/// The most HTTP sessions open at once. rmcp's session manager has no limit of its own, and one
/// whose client went away without ending it stays for [`SESSION_KEEP_ALIVE`], so a client that
/// connects over and over would fill the memory with them. Far more than the agents on one synth.
const MAX_SESSIONS: usize = 256;

/// The header a client names the window it means to reach in, by the id that window's `/health`
/// gave. The stdio bridge sends it, so a connection made to one window opens no session on the
/// next one that serves the port.
pub const WINDOW_HEADER: &str = "ps3300-window";

const SESSION_HEADER: &str = "mcp-session-id";

/// Holds the HTTP sessions to a limit. At the limit a new client takes the place of the session
/// that has gone longest without a request, so clients that vanished never keep a new one, or its
/// PANIC, out. A session with a request not over yet, its event stream included, is not closed for
/// room; when every one has such a request the new client is refused.
#[derive(Clone)]
struct SessionLimit {
    sessions: Arc<LocalSessionManager>,
    known: Arc<Mutex<Known>>,
    most: usize,
    /// This server's id, new each time one starts: `/health` gives it, and a request that means to
    /// reach another ([`WINDOW_HEADER`]) opens no session here.
    window: Arc<str>,
}

/// The sessions as [`SessionLimit`] counts them. When rmcp's own map is read too, its lock is
/// taken first.
#[derive(Default)]
struct Known {
    /// Requests that may still add a session.
    opening: usize,
    /// Every session that has been answered, by its id.
    sessions: HashMap<String, Session>,
}

struct Session {
    /// Its requests whose answer is not over: an event stream is one until it is closed.
    open: usize,
    /// A call's event stream was left before its end, so the call may still run.
    left: bool,
    /// Picked to make room: it counts no more, and its later requests are answered 404.
    closing: bool,
    last: Instant,
}

/// One request counted in [`Known::opening`], until it is answered or dropped.
struct Opening {
    known: Arc<Mutex<Known>>,
    counted: bool,
}

impl Opening {
    /// The request opened the session `id`: from here it counts as that, in one step.
    fn opened(mut self, id: String) -> Busy {
        let mut known = lock(&self.known, "HTTP sessions");
        known.opening = known.opening.saturating_sub(1);
        known.sessions.insert(id.clone(), Session { open: 1, left: false, closing: false, last: Instant::now() });
        drop(known);
        self.counted = false;
        Busy { known: self.known.clone(), id, over: true, _caller: None }
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        if self.counted {
            let mut known = lock(&self.known, "HTTP sessions");
            known.opening = known.opening.saturating_sub(1);
        }
    }
}

/// One request of a session, until its answer is over or its client has left.
struct Busy {
    known: Arc<Mutex<Known>>,
    id: String,
    /// A POST owns its timing request until the response ends, even on disconnect.
    _caller: Option<Caller>,
    /// Dropped now, nothing it started is still running.
    over: bool,
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(s) = lock(&self.known, "HTTP sessions").sessions.get_mut(&self.id) {
            s.open = s.open.saturating_sub(1);
            s.left |= !self.over;
            s.last = Instant::now();
        }
    }
}

/// An event stream that keeps its session's request open until it ends or its client leaves.
struct HeldStream {
    body: Body,
    busy: Busy,
}

impl HttpBody for HeldStream {
    type Data = <Body as HttpBody>::Data;
    type Error = <Body as HttpBody>::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let frame = Pin::new(&mut self.body).poll_frame(cx);
        if matches!(frame, Poll::Ready(None)) {
            self.busy.over = true;
        }
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// `answer`, with `busy` held until it is over when it is an event stream. Any other answer is
/// whole already.
fn hold_open(answer: Response, mut busy: Busy) -> Response {
    let streams = answer.headers().get(CONTENT_TYPE).is_some_and(|t| t.as_bytes().starts_with(b"text/event-stream"));
    if !streams {
        busy.over = true;
        return answer;
    }
    answer.map(|body| Body::new(HeldStream { body, busy }))
}

/// A refusal of a request that would open a session, as the JSON-RPC error an MCP client passes on
/// to its user; of a plain text one rmcp's client keeps the status alone.
fn refuse_opening(status: StatusCode, why: &str) -> Response {
    tracing::warn!("an HTTP client was refused: {why}");
    (status, Json(json!({ "jsonrpc": "2.0", "error": { "code": -32000, "message": why } }))).into_response()
}

impl Known {
    /// Room for one more session, counted as opening. At the limit the one to close for it is
    /// marked and named: of those with no request open, one with no call left running first, then
    /// the one longest without a request. `Err` with how many are open when there is none.
    fn make_room(&mut self, most: usize) -> Result<Option<String>, usize> {
        let open = self.sessions.values().filter(|s| !s.closing).count() + self.opening;
        let mut closed = None;
        if open >= most {
            let idle = self.sessions.iter_mut().filter(|(_, s)| s.open == 0 && !s.closing);
            let (id, session) = idle.min_by_key(|(_, s)| (s.left, s.last)).ok_or(open)?;
            session.closing = true;
            closed = Some(id.clone());
        }
        self.opening += 1;
        Ok(closed)
    }
}

impl SessionLimit {
    fn new(most: usize) -> Self {
        Self { sessions: Arc::new(session_manager()), known: Arc::default(), most, window: crate::idempotency::new_key().into() }
    }

    /// Pass a request on, unless it would open a session where there is no room for one, or means
    /// to reach another window. Only a POST with no session id opens one.
    async fn admit(self, request: Request, next: Next) -> Response {
        if let Some(id) = request.headers().get(SESSION_HEADER) {
            let id = String::from_utf8_lossy(id.as_bytes()).into_owned();
            return self.within_session(id, request, next).await;
        }
        if request.method() != Method::POST {
            return next.run(request).await;
        }
        if request.headers().get(WINDOW_HEADER).is_some_and(|w| w.as_bytes() != self.window.as_bytes()) {
            return refuse_opening(StatusCode::CONFLICT, "the window this connection was made for has closed and another one answers on its port now, so nothing was run");
        }
        let room = {
            let open = self.sessions.sessions.read().await;
            let mut known = lock(&self.known, "HTTP sessions");
            // A session is in rmcp's map before it is known here, so one missing there has ended.
            known.sessions.retain(|id, _| open.contains_key(id.as_str()));
            known.make_room(self.most)
        };
        match room {
            Ok(None) => {}
            Ok(Some(id)) => {
                tracing::warn!("the HTTP session {id} was closed to make room for a new client: {} were open, and it had gone longest without a request", self.most);
                let sessions = self.sessions.clone();
                tokio::spawn(async move {
                    if let Err(e) = sessions.close_session(&id.as_str().into()).await {
                        tracing::warn!("the HTTP session {id} did not close: {e}");
                    }
                });
            }
            Err(open) => {
                let why = format!(
                    "this server keeps at most {} MCP sessions, and {open} are open and in use, so no new one was opened and nothing was \
                     run. A client ends its session with a DELETE, or by closing its connection",
                    self.most
                );
                return refuse_opening(StatusCode::SERVICE_UNAVAILABLE, &why);
            }
        }
        let opening = Opening { known: self.known.clone(), counted: true };
        // In a task of its own, so a client that leaves meanwhile leaves no session unknown here.
        let answered = tokio::spawn(async move {
            let answer = next.run(request).await;
            let id = answer.headers().get(SESSION_HEADER).map(|id| String::from_utf8_lossy(id.as_bytes()).into_owned());
            match id {
                Some(id) => hold_open(answer, opening.opened(id)),
                None => answer,
            }
        });
        answered.await.unwrap_or_else(|e| {
            tracing::warn!("opening an HTTP session ended without an answer: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        })
    }

    /// Pass on a request of the session `id`, which is in use until the answer is over.
    async fn within_session(self, id: String, mut request: Request, next: Next) -> Response {
        let busy = match lock(&self.known, "HTTP sessions").sessions.get_mut(&id) {
            Some(s) if s.closing => return (StatusCode::NOT_FOUND, "Not Found: this session was closed to make room for another").into_response(),
            Some(s) => {
                s.open += 1;
                s.last = Instant::now();
                // Only a POST can start a call.
                let caller = (request.method() == Method::POST).then(Caller::default);
                if let Some(c) = &caller {
                    c.attach(&mut request);
                }
                Some(Busy { known: self.known.clone(), id, over: caller.is_none(), _caller: caller })
            }
            // Not one of this server's: rmcp answers 404.
            None => None,
        };
        let answer = next.run(request).await;
        match busy {
            Some(busy) => hold_open(answer, busy),
            None => answer,
        }
    }
}

/// Log a request whose protocol keeps no session. rmcp refuses it with the versions served here
/// (`Ps3300McpServer::session_protocols`), before any handler of ours runs. A client that knows
/// one of them goes on to `initialize`, so this line at the start of a connection is usual.
async fn log_refused_protocol(request: Request, next: Next) -> Response {
    let asked = request.headers().get("mcp-protocol-version").and_then(|v| v.to_str().ok()).map(str::to_string);
    let answer = next.run(request).await;
    let served = Ps3300McpServer::session_protocols();
    if answer.status() == StatusCode::BAD_REQUEST
        && let (Some(asked), Some(newest)) = (asked, served.last())
        && !served.iter().any(|v| v.as_str() == asked)
    {
        tracing::warn!(
            "an HTTP request on MCP protocol {asked:?} was refused and nothing was run: this server keeps a session for each client, \
             up to protocol {newest}. The client can call initialize with that one, or connect through --mcp-stdio"
        );
    }
    answer
}

fn router(server: Ps3300McpServer, ct: &CancellationToken) -> axum::Router {
    router_keeping(SessionLimit::new(MAX_SESSIONS), server, ct)
}

/// [`router`] holding its sessions to `limit` (a test uses a small one).
fn router_keeping(limit: SessionLimit, server: Ps3300McpServer, ct: &CancellationToken) -> axum::Router {
    let mut config = StreamableHttpServerConfig::default();
    config.cancellation_token = ct.child_token();
    // The lists `refuse_foreign` checks on every route, so a web page cannot drive the synth.
    config.allowed_hosts = ALLOWED_HOSTS.map(String::from).to_vec();
    config.allowed_origins = ALLOWED_ORIGINS.map(|o| format!("{o}:*")).to_vec();
    let engine = server.engine().clone();
    let factory = server.clone().keeping_sessions();
    let (sessions, window) = (limit.sessions.clone(), limit.window.clone());
    // Each HTTP session is a session of its own for the lease and the governor.
    let mcp = StreamableHttpService::new(move || Ok(factory.new_session()), sessions, config);
    let mcp = axum::Router::new()
        .route_service("/mcp", mcp)
        .layer(axum::middleware::from_fn(log_refused_protocol))
        .layer(axum::middleware::from_fn(move |request, next| limit.clone().admit(request, next)));
    let routes = mcp.route(
        "/health",
        get(move || {
            let (engine, window) = (engine.clone(), window.clone());
            async move {
                let status = engine.status();
                Json::<Value>(json!({
                    "service": SERVICE_ID,
                    // Which run of the server answers: the stdio bridge keeps it with a call's key,
                    // since the keys a window ran are forgotten with it.
                    "window": *window,
                    "version": crate::BUILD_VERSION,
                    "mcp": "/mcp",
                    "connection": status.connection,
                    "worker": engine.worker_status(),
                    // Why this server runs offline though MIDI was asked for, naming the holder:
                    // the stdio bridge waits on it before it forwards a call that plays.
                    "midi_refusal": midi_refusal_json(&engine),
                }))
            }
        }),
    );
    // Last, so it is outside every route above.
    let refusals = Arc::<Mutex<Refusals>>::default();
    routes.layer(axum::middleware::from_fn(move |request, next| refuse_foreign(refusals.clone(), request, next)))
}

/// The engine's MIDI refusal ([`ps3300_midi::Engine::midi_refusal`]) as `/health` and
/// `get_synth_status_and_patch` give it: null while the engine may drive the synth (MIDI not asked
/// for, or the lock held), else `reason`, the lock's path, and for a lock another process holds,
/// what it wrote about itself (`held_by`) split into its `pid` and `command` when it has the form
/// the lock writes ("pid 4242 (ps3300 --mcp-stdio)"). Without it a refused engine read only as
/// MIDI off and disconnected, like an unplugged synth.
///
/// Every session reads it, and a command line can name the person's folders, so it names files only.
/// The app's log has the lock's whole path.
pub fn midi_refusal_json(engine: &ps3300_midi::Engine) -> Value {
    use ps3300_midi::authority::Refused;
    let Some(refused) = engine.midi_refusal() else { return Value::Null };
    let reason = refused.to_string();
    let mut said = match refused {
        Refused::Held { path, holder } => {
            let (pid, command) = holder.as_deref().and_then(holder_parts).unzip();
            json!({ "reason": reason, "lock": path, "held_by": holder, "pid": pid, "command": command })
        }
        Refused::Failed { path, error } => json!({ "reason": reason, "lock": path, "error": error }),
    };
    crate::shown::names_only_in(&mut said);
    said
}

/// The pid and the command line in a lock holder's text, "pid 4242 (ps3300 --mcp-stdio)".
fn holder_parts(holder: &str) -> Option<(u32, String)> {
    let (pid, command) = holder.strip_prefix("pid ")?.split_once(" (")?;
    Some((pid.parse().ok()?, command.strip_suffix(')').unwrap_or(command).to_string()))
}

/// Serve until `ct` is cancelled.
pub async fn serve(server: Ps3300McpServer, listener: TcpListener, ct: CancellationToken) -> std::io::Result<()> {
    let addr = listener.local_addr()?;
    tracing::info!("MCP Streamable HTTP listening on http://{addr}/mcp");
    let app = router(server, &ct);
    axum::serve(listener, app).with_graceful_shutdown(async move { ct.cancelled_owned().await }).await
}

#[cfg(test)]
pub(crate) use tests::open_and_vanish;

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};
    use rmcp::ServiceExt;
    use rmcp::model::{CallToolRequestParams, ClientConfig, ReadResourceRequestParams};
    use rmcp::transport::StreamableHttpClientTransport;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn http_round_trip_on_an_ephemeral_port() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-test")));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));

        assert!(crate::stdio::probe(port).await, "health probe recognises the server");

        let transport = StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{port}/mcp"));
        let client = ClientConfig::default().serve(transport).await.unwrap();
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(tools.len(), Ps3300McpServer::tool_names().len(), "every tool is served over HTTP");
        let args = serde_json::json!({"patch_name": "Remote", "patch": {"panel_2": {"cutoff": 0.1}}});
        let r = client
            .call_tool(CallToolRequestParams::new("apply_semantic_patch").with_arguments(args.as_object().unwrap().clone()))
            .await
            .unwrap();
        assert_ne!(r.is_error, Some(true));
        assert_eq!(engine.live_patch().metadata.name, "Remote");
        let guide = client.read_resource(ReadResourceRequestParams::new(crate::knowledge::GUIDE_URI)).await.unwrap();
        assert!(serde_json::to_string(&guide).unwrap().contains("Cluster to Chord"));
        let listed = client.list_all_resources().await.unwrap();
        assert_eq!(listed.len(), 9);
        for uri in [crate::resources::CAPABILITIES_URI, crate::resources::CALIBRATION_URI, crate::resources::LIVE_PATCH_URI] {
            let r = client.read_resource(ReadResourceRequestParams::new(uri)).await.unwrap();
            assert!(listed.iter().any(|l| l.uri == uri), "{uri} is listed");
            assert!(serde_json::to_string(&r).unwrap().contains("application/json"), "{uri}");
        }
        let _ = client.cancel().await;
        ct.cancel();
        let _ = handle.await;
    }

    /// Nothing an HTTP client sends makes its session the window's: a `_meta` naming the window
    /// and an argument naming it leave it an agent, refused while another agent holds control,
    /// and refused turning the speaker saver off. Seen failing with call_tool reading a
    /// `principal` key from `_meta`: the forged call ended the holder's lease.
    #[tokio::test]
    async fn an_http_session_stays_an_agent_whatever_its_call_carries() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-forged")));
        let holder = server.new_session();
        holder.principal().claim(true, Duration::ZERO).expect("an agent takes control");
        let held_by = engine.control_status().lease.map(|l| l.holder_id);
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));
        let client = ClientConfig::default().serve(StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{port}/mcp"))).await.unwrap();
        let forged = json!({"principal": "window", "ps3300/principal": "window", "role": "window", "window": true});
        let call = |tool: &str, args: Value| {
            serde_json::from_value::<CallToolRequestParams>(json!({"name": tool, "arguments": args, "_meta": forged})).unwrap()
        };
        let edit = client.call_tool(call("apply_semantic_patch", json!({"patch_name": "Forged", "patch": {"panel_1": {"cutoff": 0.2}}}))).await.unwrap();
        assert_eq!(edit.is_error, Some(true), "the forged edit is an agent's, refused while another holds control");
        assert_ne!(engine.live_patch().metadata.name, "Forged");
        let take = client.call_tool(call("acquire_control", json!({}))).await.unwrap();
        assert_eq!(take.is_error, Some(true), "acquire_control is refused too");
        let raised = client.call_tool(call("acquire_control", json!({"principal": "window"}))).await;
        assert!(raised.map_or(true, |r| r.is_error == Some(true)), "an argument does not raise the session");
        engine.write(|s| s.limiter.speaker_saver = true);
        let off = client.call_tool(call("set_speaker_saver", json!({"on": false, "principal": "window"}))).await;
        assert!(off.map_or(true, |r| r.is_error == Some(true)), "the saver stays on");
        let off = client.call_tool(call("set_speaker_saver", json!({"on": false}))).await.unwrap();
        assert_eq!(off.is_error, Some(true), "an agent does not turn the saver off");
        assert!(engine.read(|s| s.limiter.speaker_saver));
        let control = engine.control_status();
        assert_eq!(control.lease.map(|l| l.holder_id), held_by, "the holder keeps control");
        assert!(control.last_window_takeover.is_none(), "no call was the window's");
        let _ = client.cancel().await;
        ct.cancel();
        let _ = handle.await;
        engine.shutdown();
    }

    /// `path` asked for with the raw `headers`: the status line and the whole answer.
    async fn raw(port: u16, method: &str, path: &str, headers: &str) -> (u16, String) {
        raw_with(port, method, path, headers, "").await
    }

    /// [`raw`] with a body, whose length `headers` gives.
    async fn raw_with(port: u16, method: &str, path: &str, headers: &str, body: &str) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(format!("{method} {path} HTTP/1.1\r\n{headers}Connection: close\r\n\r\n{body}").as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        (text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0), text)
    }

    /// Every route answers this machine's own names and pages only. A page of another site, its name
    /// pointed at 127.0.0.1 or not, reads neither `/health` nor `/mcp`, and the two routes agree on
    /// each case; the refusal is logged and says nothing of the synth. Seen failing with
    /// `refuse_foreign` left out of the router: `/health` answered 200 to a forged Host.
    #[tokio::test]
    async fn every_route_refuses_a_request_from_another_site() {
        let (lines, _guard) = crate::test_log::capture();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-foreign")));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));

        for (headers, refused) in [
            ("Host: attacker.example\r\n", 403),
            ("Host: attacker.example:3300\r\n", 403),
            ("Host: 127.0.0.1.attacker.example\r\n", 403),
            ("Host: 127.0.0.1\r\nOrigin: http://attacker.example\r\n", 403),
            ("Host: 127.0.0.1\r\nOrigin: https://localhost\r\n", 403),
            ("Host: 127.0.0.1\r\nOrigin: null\r\n", 403),
            ("Host: \r\n", 400),
            ("", 400),
        ] {
            for path in ["/health", "/mcp", "/no-such-route"] {
                let (status, text) = raw(port, "GET", path, headers).await;
                assert_eq!(status, refused, "{path} with {headers:?}: {text}");
                assert!(!text.contains(SERVICE_ID) && !text.contains("midi_refusal"), "{path} with {headers:?}: {text}");
            }
        }
        assert!(!lines.with(&["WARN", "/health was refused", "attacker.example"]).is_empty(), "{:?}", lines.all());
        for headers in [
            "Host: 127.0.0.1\r\n",
            "Host: LOCALHOST:3300\r\n",
            "Host: [::1]:3300\r\n",
            "Host: localhost\r\nOrigin: http://localhost:5173\r\n",
            "Host: 127.0.0.1\r\nOrigin: http://127.0.0.1\r\n",
        ] {
            let (status, text) = raw(port, "GET", "/health", headers).await;
            assert!(status == 200 && text.contains(SERVICE_ID), "{headers:?}: {text}");
            // rmcp's own answer to a GET that accepts no event stream: past both checks.
            assert_eq!(raw(port, "GET", "/mcp", headers).await.0, 406, "{headers:?}");
        }
        ct.cancel();
        let _ = handle.await;
        engine.shutdown();
    }

    /// A web page cannot open a session. This server's own check refuses an `initialize` with a
    /// foreign Host or Origin, before rmcp's check of the same rule. A page on this machine passes
    /// that check, and a browser still keeps it out: it asks with OPTIONS first and gets no leave to
    /// read or send JSON, and the kind of POST it may send without asking opens nothing. That second
    /// half rests on rmcp 3.12.1 (`tower.rs`: 405 to OPTIONS, 415 to a body that is not JSON), so an
    /// upgrade that changes it fails here. Seen failing with `refuse_foreign` passing everything on:
    /// rmcp refused the first request and no line of ours was logged; with OPTIONS answered by a
    /// route that lets any page in; and with the text/plain body passed on as JSON, which opened a
    /// session.
    #[tokio::test]
    async fn a_web_page_cannot_open_a_session() {
        let (lines, _guard) = crate::test_log::capture();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-page")));
        let ct = CancellationToken::new();
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "page", "version": "0"}}})
        .to_string();
        let ask = |from: &str, kind: &str| {
            format!("{from}Accept: application/json, text/event-stream\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n", body.len())
        };
        let (own, json_type) = ("Host: 127.0.0.1\r\n", "application/json");
        let local_page = "Host: 127.0.0.1\r\nOrigin: http://localhost:5173\r\n";

        for (from, named) in [
            ("Host: 127.0.0.1\r\nOrigin: https://attacker.example\r\n", "Origin header is not allowed"),
            ("Host: attacker.example\r\n", "Host header is not allowed"),
        ] {
            // A server for each, so each has the first line of its log.
            let (port, handle) = serve_on(server.clone(), &ct).await;
            let (status, text) = raw_with(port, "POST", "/mcp", &ask(from, json_type), &body).await;
            assert!(status == 403 && !text.contains("mcp-session-id"), "{from:?}: {text}");
            assert_eq!(lines.with(&["WARN", "a request to /mcp was refused", named]).len(), 1, "{from:?}: {:?}", lines.all());
            handle.abort();
        }

        let (port, handle) = serve_on(server, &ct).await;
        let (status, text) = raw_with(port, "POST", "/mcp", &ask(own, json_type), &body).await;
        assert!(status == 200 && text.contains("mcp-session-id"), "the same request from a program opens one: {text}");
        let asks_first = format!("{local_page}Access-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: content-type\r\n");
        let (status, text) = raw(port, "OPTIONS", "/mcp", &asks_first).await;
        assert!(status == 405 && !text.to_ascii_lowercase().contains("access-control-"), "{text}");
        let (status, text) = raw_with(port, "POST", "/mcp", &ask(local_page, "text/plain"), &body).await;
        assert!(status == 415 && !text.contains("mcp-session-id"), "{text}");
        ct.cancel();
        handle.abort();
        engine.shutdown();
    }

    /// `server` on a port of its own, until the task is stopped.
    async fn serve_on(server: Ps3300McpServer, ct: &CancellationToken) -> (u16, tokio::task::JoinHandle<std::io::Result<()>>) {
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (port, tokio::spawn(serve(server, listener, ct.clone())))
    }

    /// Any number of refused requests, each as long as it likes, leaves one short line. Every one is
    /// still refused. Seen failing with every refusal due a line: 200 lines; and with nothing cut:
    /// one line of over 8000 bytes.
    #[tokio::test]
    async fn a_flood_of_refused_requests_leaves_one_short_line() {
        let (lines, _guard) = crate::test_log::capture();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-flood")));
        let ct = CancellationToken::new();
        let (port, handle) = serve_on(server, &ct).await;
        let long = "x".repeat(4000);
        let headers = format!("Host: 127.0.0.1\r\nOrigin: http://{long}.example\r\n");
        for _ in 0..200 {
            assert_eq!(raw(port, "GET", &format!("/{long}"), &headers).await.0, 403);
        }
        let said = lines.with(&["was refused"]);
        assert_eq!(said.len(), 1, "one line in the first minute");
        assert!(said[0].len() < 3 * REFUSED_SHOWN + 200, "{} bytes: {}", said[0].len(), said[0]);
        ct.cancel();
        handle.abort();
        engine.shutdown();
    }

    /// The first refusal is due a line at once and the next not before a minute has passed; that one
    /// stands for every refusal since. Seen failing with every refusal due a line.
    #[test]
    fn refusals_are_counted_between_two_lines() {
        let (start, mut refusals) = (Instant::now(), Refusals::default());
        assert_eq!(refusals.count(start), Some(1));
        for ms in 1..60_000 {
            assert_eq!(refusals.count(start + Duration::from_millis(ms)), None, "{ms} ms");
        }
        assert_eq!(refusals.count(start + REFUSED_EVERY), Some(60_000));
        assert_eq!(refusals.count(start + REFUSED_EVERY), None);
        assert_eq!(refusals.count(start + 2 * REFUSED_EVERY), Some(2));
    }

    /// A request that may open a session counts from before the open ones are read until it is
    /// answered, so two at once cannot both take the last place; one of an open session is not held
    /// back. The first request is held in that gap by hand. Seen failing with only the open sessions
    /// counted: the second got through.
    #[tokio::test]
    async fn a_session_still_opening_counts_against_the_limit() {
        let limit = SessionLimit::new(1);
        let counted = limit.known.clone();
        let (reached, mut arrived) = tokio::sync::mpsc::unbounded_channel();
        let (release, gate) = tokio::sync::watch::channel(false);
        let held = move || {
            let (reached, mut gate) = (reached.clone(), gate.clone());
            async move {
                let _ = reached.send(());
                let _ = gate.wait_for(|open| *open).await;
                "through"
            }
        };
        let app = axum::Router::new()
            .route("/mcp", axum::routing::post(held))
            .layer(axum::middleware::from_fn(move |request, next| limit.clone().admit(request, next)));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let served = tokio::spawn(async move { axum::serve(listener, app).await });

        let first = tokio::spawn(async move { raw(port, "POST", "/mcp", "Host: x\r\n").await });
        arrived.recv().await.expect("the first is let through");
        tokio::select! {
            (status, text) = raw(port, "POST", "/mcp", "Host: x\r\n") => assert_eq!(status, 503, "the first may still open the only one: {text}"),
            _ = arrived.recv() => panic!("the second got through while the first may still open the only one"),
        }
        let known = tokio::spawn(async move { raw(port, "POST", "/mcp", "Host: x\r\nMcp-Session-Id: a\r\n").await });
        arrived.recv().await.expect("a request of an open session is let through");
        release.send(true).unwrap();
        assert_eq!((first.await.unwrap().0, known.await.unwrap().0), (200, 200));
        assert_eq!(counted.lock().unwrap().opening, 0, "each answered request is let go");
        served.abort();
    }

    /// `router_keeping` with `most` sessions, and the count of event streams clients have opened:
    /// a session whose stream is open is never closed for room.
    fn small_router(most: usize, server: Ps3300McpServer, ct: &CancellationToken) -> (axum::Router, Arc<AtomicUsize>) {
        let streams = Arc::new(AtomicUsize::new(0));
        let counted = streams.clone();
        let app = router_keeping(SessionLimit::new(most), server, ct).layer(axum::middleware::from_fn(move |request: Request, next: Next| {
            let counted = counted.clone();
            async move {
                let asks = request.method() == Method::GET && request.uri().path() == "/mcp";
                let answer = next.run(request).await;
                if asks && answer.status() == StatusCode::OK {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
                answer
            }
        }));
        (app, streams)
    }

    /// Waits until `streams` has reached `n`.
    async fn opened(streams: &AtomicUsize, n: usize) {
        let end = Instant::now() + Duration::from_secs(30);
        while streams.load(Ordering::SeqCst) < n {
            assert!(Instant::now() < end, "{} of {n} event streams opened", streams.load(Ordering::SeqCst));
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// Open a session as a client that then vanishes: `initialize` with `headers` and nothing more.
    /// The status, the session's id and the whole answer.
    pub(crate) async fn open_and_vanish(port: u16, headers: &str) -> (u16, Option<String>, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "vanishes", "version": "0"}}})
        .to_string();
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let head = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n{headers}Connection: close\r\n\r\n",
            body.len()
        );
        s.write_all((head + &body).as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let id = text.lines().find_map(|l| l.strip_prefix("mcp-session-id: ")).map(|id| id.trim().to_string());
        (status, id, text)
    }

    /// A bridge of its own on `port`, whose headless engine opens no MIDI.
    async fn bridge(port: u16) -> crate::stdio::BridgeClient {
        let config = EngineConfig { midi_enabled: false, ..Default::default() };
        let opts = crate::stdio::StdioOptions::new(port, std::env::temp_dir().join(format!("ps3300-http-bridge-{}", std::process::id())), config);
        crate::stdio::BridgeClient::open(opts, "http-test").await.unwrap()
    }

    /// Clients that opened every session and vanished do not keep a new one's PANIC out: the
    /// longest idle session is closed for it, never the older one whose client still listens. With
    /// every session listened to, the bridge gives its client the server's reason. Seen failing with
    /// a new client refused at the limit: the PANIC was answered with that refusal; and with an open
    /// stream not counted as in use: the oldest client's session was the one closed.
    #[tokio::test]
    async fn a_panic_gets_in_when_every_session_was_left_behind() {
        let (lines, _guard) = crate::test_log::capture();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-left")));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let (app, streams) = small_router(3, server, &ct);
        let handle = tokio::spawn(async move { axum::serve(listener, app).await });
        let connect = || {
            let config = rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig::with_uri(format!("http://127.0.0.1:{port}/mcp"))
                .reinit_on_expired_session(false);
            ClientConfig::default().serve(StreamableHttpClientTransport::from_config(config))
        };
        let oldest = connect().await.unwrap();
        opened(&streams, 1).await;
        let mut left = Vec::new();
        for _ in 0..2 {
            let (status, id, text) = open_and_vanish(port, "").await;
            assert_eq!(status, 200, "{text}");
            left.push(id.expect("a session id"));
        }

        let person = bridge(port).await;
        let r = person.call("stop_trajectory_and_panic", serde_json::Map::new()).await.unwrap();
        assert_ne!(r["isError"], json!(true), "{r}");
        assert_eq!(engine.panic_count(), 1, "the PANIC reached this server");
        assert!(!lines.with(&["WARN", &left[0], "closed to make room"]).is_empty(), "{:?}", lines.all());
        let asked = |id: &str| format!("Host: 127.0.0.1\r\nAccept: text/event-stream\r\nMcp-Session-Id: {id}\r\n");
        assert_eq!(raw(port, "GET", "/mcp", &asked(&left[0])).await.0, 404, "the one closed is gone");
        let r = oldest.call_tool(call("get_synth_status_and_patch", json!({}))).await.expect("the oldest client is still served");
        assert_ne!(r.is_error, Some(true));

        opened(&streams, 2).await;
        let third = connect().await.expect("in place of the other one left");
        opened(&streams, 3).await;
        let late = bridge(port).await;
        let r = late.call("stop_trajectory_and_panic", serde_json::Map::new()).await;
        assert!(format!("{r:?}").contains("at most 3 MCP sessions"), "{r:?}");
        assert_eq!(engine.panic_count(), 1);

        late.end_session().await;
        person.end_session().await;
        for c in [oldest, third] {
            let _ = c.cancel().await;
        }
        ct.cancel();
        handle.abort();
        engine.shutdown();
    }

    /// Which session is closed for room: none with a request open or already being closed, one with
    /// a call left running last, else the longest idle.
    #[test]
    fn room_is_made_by_the_longest_idle_session() {
        let start = Instant::now();
        let session = |open, left, closing, age: u64| Session { open, left, closing, last: start + Duration::from_secs(100 - age) };
        let mut known = Known::default();
        for (id, s) in [
            ("busy", session(1, false, false, 90)),
            ("closing", session(0, false, true, 80)),
            ("left a call", session(0, true, false, 70)),
            ("idle", session(0, false, false, 60)),
            ("lately", session(0, false, false, 5)),
        ] {
            known.sessions.insert(id.into(), s);
        }
        let mut next = || {
            let room = known.make_room(4);
            known.opening = 0;
            // The new client's session, in use from its start.
            if let Ok(Some(id)) = &room {
                known.sessions.insert(format!("after {id}"), session(1, false, false, 0));
            }
            room
        };
        assert_eq!(next(), Ok(Some("idle".into())));
        assert_eq!(next(), Ok(Some("lately".into())));
        assert_eq!(next(), Ok(Some("left a call".into())));
        assert_eq!(next(), Err(4), "every one is in use");
    }

    /// `/health` gives an id that is new each time the server starts, and a client that names
    /// another one opens no session. Seen failing with the header not looked at: it was answered 200.
    #[tokio::test]
    async fn a_client_of_another_window_opens_no_session() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-window")));
        let ct = CancellationToken::new();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let listener = bind(0).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let served = tokio::spawn(serve(server.clone(), listener, ct.clone()));
            let id = health(port).await["window"].as_str().expect("an id").to_string();
            let named = |id: &str| format!("{WINDOW_HEADER}: {id}\r\n");
            assert_eq!(open_and_vanish(port, &named(&id)).await.0, 200);
            let (status, session, text) = open_and_vanish(port, &named("another")).await;
            assert_eq!((status, session), (409, None), "{text}");
            assert!(text.contains("another one answers"), "{text}");
            served.abort();
            ids.push(id);
        }
        assert_ne!(ids[0], ids[1]);
        ct.cancel();
        engine.shutdown();
    }

    /// The server holds at most its limit of sessions: with each one in use the next client is
    /// refused, with a line in the log, and the open ones go on working. A session its client ends
    /// makes room for another. Seen failing with the limit left out of the router: one more than the
    /// limit connected.
    #[tokio::test]
    async fn the_sessions_open_at_once_are_held_to_a_limit() {
        const MOST: usize = 3;
        let (lines, _guard) = crate::test_log::capture();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-many")));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let (app, streams) = small_router(MOST, server, &ct);
        let stop = ct.clone();
        let handle = tokio::spawn(async move { axum::serve(listener, app).with_graceful_shutdown(async move { stop.cancelled_owned().await }).await });
        let connect = || ClientConfig::default().serve(StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{port}/mcp")));

        let mut open = Vec::new();
        for _ in 0..MOST {
            open.push(connect().await.expect("room for this one"));
        }
        opened(&streams, MOST).await;
        assert!(connect().await.is_err(), "one more than the limit");
        assert!(!lines.with(&["WARN", "at most 3 MCP sessions", "nothing was run"]).is_empty(), "{:?}", lines.all());
        for c in &open {
            let r = c.call_tool(call("stop_trajectory_and_panic", json!({}))).await.unwrap();
            assert_ne!(r.is_error, Some(true), "an open session goes on: {}", text_of(&r));
        }
        let _ = open.pop().unwrap().cancel().await;
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while open.len() < MOST && std::time::Instant::now() < end {
            open.extend(connect().await);
        }
        assert_eq!(open.len(), MOST, "the one that ended made room");
        for c in open {
            let _ = c.cancel().await;
        }
        ct.cancel();
        let _ = handle.await;
        engine.shutdown();
    }

    /// A session outlives the longest job by a margin, so a client polling it rarely keeps its
    /// session. With rmcp's default the server dropped one after 300 s.
    #[test]
    fn a_session_outlives_the_longest_job() {
        let keep = session_manager().session_config.keep_alive.expect("sessions do expire");
        let longest_job = Duration::from_secs_f64(crate::beat_tools::MAX_MINUTES * 60.0);
        assert!(keep >= longest_job + Duration::from_secs(5 * 60), "{keep:?} against a {longest_job:?} job");
    }

    /// `/health`'s JSON body, read over a bare connection as the stdio bridge's probe reads it.
    async fn health(port: u16) -> Value {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).to_string();
        let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
        serde_json::from_str(body).unwrap_or_else(|e| panic!("health body is not JSON ({e}): {text}"))
    }

    /// `/health` says whether the MIDI worker is alive, and once it has stopped the PANIC tool
    /// says it sent nothing instead of "stopped". The worker is ended mid-run by a shutdown, the
    /// way the stdio bridge's handover ends its headless engine. Seen failing without the
    /// worker in `/health` (no `worker` field) and with the tool body that ignored the send
    /// (it answered `stopped: true`).
    #[tokio::test]
    async fn health_and_panic_tell_when_the_midi_worker_has_stopped() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-worker")));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));
        let client = ClientConfig::default().serve(StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{port}/mcp"))).await.unwrap();

        let h = health(port).await;
        assert_eq!((h["service"].as_str(), h["worker"]["alive"].as_bool(), h["worker"]["state"].as_str()), (Some(SERVICE_ID), Some(true), Some("running")), "{h}");
        let version = h["version"].as_str().unwrap();
        assert_ne!(version, env!("CARGO_PKG_VERSION"), "a package version alone cannot identify the running source");
        assert_eq!(client.peer_info().unwrap().server_info.as_ref().unwrap().version, version);
        assert_eq!(crate::server::status_json(&engine, false)["version"], version);
        let r = client.call_tool(call("stop_trajectory_and_panic", json!({}))).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
        let v: Value = serde_json::from_str(r.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!((v["stopped"].as_bool(), v["sent_to_synth"].as_bool()), (Some(true), Some(false)), "offline: stopped, nothing to send to: {v}");

        assert!(tokio::task::spawn_blocking({
            let engine = engine.clone();
            move || engine.shutdown()
        })
        .await
        .unwrap());
        let h = health(port).await;
        assert_eq!((h["worker"]["alive"].as_bool(), h["worker"]["state"].as_str()), (Some(false), Some("stopped")), "{h}");
        assert!(h["worker"]["reason"].as_str().is_some_and(|r| r.starts_with("shut down")), "{h}");
        let r = client.call_tool(call("stop_trajectory_and_panic", json!({}))).await.unwrap();
        assert_eq!(r.is_error, Some(true), "a PANIC that cannot go out is an error: {}", text_of(&r));
        assert!(text_of(&r).contains("PANIC not confirmed") && text_of(&r).contains("shut down"), "{}", text_of(&r));

        let _ = client.cancel().await;
        ct.cancel();
        let _ = handle.await;
    }

    /// A server whose engine another holder of the MIDI lock keeps offline says so in
    /// `/health` and in `get_synth_status_and_patch`, naming the holder's pid and command; on the
    /// synth a refused second app read only as MIDI off and disconnected. The holder is this test
    /// process's own take of a lock of the test's own, and the engine is stopped before it lets go,
    /// so no port is ever listed. An engine with MIDI not asked for reads null. Seen failing with
    /// the field left out of `/health` (`midi_refusal` read null, no pid), and with it left out of
    /// `status_json` (the status read null where `/health` named the holder). The capabilities
    /// resource, which says whether the worker runs, names the same holder beside the same worker.
    /// The holder's command line and the lock's path name folders of the person, and no session reads
    /// them. Seen failing with `midi_refusal_json` giving both whole: /health said /Users/ann.marlowe.
    #[tokio::test]
    async fn health_and_status_name_the_process_that_holds_the_synth() {
        let dir = std::env::temp_dir().join(format!("ps3300-http-refusal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lock = dir.join("midi.lock");
        let holder = ps3300_midi::authority::MidiLock::take(&lock).expect("the test takes the lock first");
        std::fs::write(&lock, format!("pid {} (ps3300 --presets-dir /Users/ann.marlowe/Songs for Dr Vo --port 3300)", std::process::id())).unwrap();
        let config = EngineConfig { midi_enabled: true, midi_lock: lock, port_override: Some("ps3300-http-test-no-such-port".into()), ..Default::default() };
        let engine = Engine::start(config);
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(dir.join("presets")));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));
        let client = ClientConfig::default().serve(StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{port}/mcp"))).await.unwrap();

        let h = health(port).await;
        let refusal = &h["midi_refusal"];
        assert_eq!(refusal["pid"].as_u64(), Some(u64::from(std::process::id())), "{h}");
        for private in ["/Users", "marlowe", "Songs", "ps3300-http-refusal"] {
            assert!(!h.to_string().contains(private), "{private} is told: {h}");
        }
        assert_eq!(refusal["command"], "ps3300 --presets-dir a folder", "{h}");
        assert_eq!(refusal["lock"], "midi.lock", "{h}");
        assert!(refusal["reason"].as_str().is_some_and(|r| r.contains("holds the MIDI lock midi.lock")), "{h}");
        let st = client.call_tool(call("get_synth_status_and_patch", json!({}))).await.unwrap();
        let v: Value = serde_json::from_str(st.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!(v["midi_refusal"], h["midi_refusal"], "the status names the same holder");
        assert_eq!(v["midi_enabled"], json!(false));
        // The capabilities resource gives the same refusal beside the same worker, so the three
        // places a refused engine shows cannot disagree.
        let read = client.read_resource(ReadResourceRequestParams::new(crate::resources::CAPABILITIES_URI)).await.unwrap();
        let caps: Value = match &read.contents[..] {
            [rmcp::model::ResourceContents::TextResourceContents { text, .. }] => serde_json::from_str(text).unwrap(),
            other => panic!("one text content: {other:?}"),
        };
        assert_eq!(caps["midi_refusal"], h["midi_refusal"], "the capabilities name the same holder: {caps:#}");
        assert_eq!((&caps["worker"]["alive"], &caps["worker"]["state"]), (&h["worker"]["alive"], &h["worker"]["state"]), "{caps:#}");

        let _ = client.cancel().await;
        ct.cancel();
        let _ = handle.await;
        assert!(tokio::task::spawn_blocking(move || engine.shutdown()).await.unwrap());
        drop(holder);
        let plain = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        assert!(midi_refusal_json(&plain).is_null());
        tokio::task::spawn_blocking(move || plain.shutdown()).await.unwrap();
    }

    #[test]
    fn a_holders_text_splits_into_pid_and_command() {
        assert_eq!(holder_parts("pid 4242 (ps3300 --mcp-stdio)"), Some((4242, "ps3300 --mcp-stdio".to_string())));
        assert_eq!(holder_parts("something else"), None);
    }

    /// With a synth on the line (the test stand-in), the PANIC tool says `sent_to_synth` only
    /// after the All Notes Off is out: by the time the answer comes, the synth has it. Seen failing
    /// with the tool answering before the worker's confirmation (`send_panic` without the wait):
    /// the answer came back with the All Notes Off not yet sent.
    #[tokio::test]
    async fn the_panic_tool_says_sent_only_once_the_synth_has_it() {
        let fake = ps3300_midi::FakeSynth::new();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-panic")));
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));
        let client = ClientConfig::default().serve(StreamableHttpClientTransport::from_uri(format!("http://127.0.0.1:{port}/mcp"))).await.unwrap();

        let all_notes_off = |from: usize| fake.received_since(from).iter().any(|m| m[..] == [0xB0, 123, 0]);
        for _ in 0..3 {
            let from = fake.received().len();
            let r = client.call_tool(call("stop_trajectory_and_panic", json!({}))).await.unwrap();
            assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
            let v: Value = serde_json::from_str(r.content[0].as_text().unwrap().text.as_str()).unwrap();
            assert_eq!((v["stopped"].as_bool(), v["sent_to_synth"].as_bool()), (Some(true), Some(true)), "{v}");
            assert!(all_notes_off(from), "the synth had All Notes Off before the answer: {:?}", fake.received_since(from));
        }

        let _ = client.cancel().await;
        ct.cancel();
        let _ = handle.await;
        tokio::task::spawn_blocking(move || engine.shutdown()).await.unwrap();
    }

    fn text_of(r: &rmcp::model::CallToolResult) -> String {
        serde_json::to_string(&r.content).unwrap()
    }

    fn call(name: &'static str, args: Value) -> CallToolRequestParams {
        CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone())
    }

    /// Two HTTP sessions on one window: the second is refused by the first's
    /// name while the first holds control, can still read and panic, and gets
    /// control once the first disconnects.
    #[tokio::test]
    async fn a_second_session_is_refused_by_name_until_the_first_disconnects() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-lease")));
        let listener = bind(0).await.unwrap();
        let uri = format!("http://127.0.0.1:{}/mcp", listener.local_addr().unwrap().port());
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));
        let first = ClientConfig::default().serve(StreamableHttpClientTransport::from_uri(uri.clone())).await.unwrap();
        let second = ClientConfig::default().serve(StreamableHttpClientTransport::from_uri(uri)).await.unwrap();
        let edit = |name: &str| call("apply_semantic_patch", json!({"patch_name": name, "patch": {"panel_1": {"cutoff": 0.2}}}));

        let r = first.call_tool(edit("First")).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
        let holder = engine.control_status().lease.expect("the first edit took control").holder;
        assert!(holder.starts_with("MCP session "), "{holder}");

        let r = second.call_tool(edit("Second")).await.unwrap();
        assert_eq!(r.is_error, Some(true), "{}", text_of(&r));
        assert!(text_of(&r).contains(&format!("{holder} has control")), "{}", text_of(&r));
        assert_eq!(engine.live_patch().metadata.name, "First", "the refused edit changed nothing");

        let st = second.call_tool(call("get_synth_status_and_patch", json!({}))).await.unwrap();
        let v: Value = serde_json::from_str(st.content[0].as_text().unwrap().text.as_str()).unwrap();
        assert_eq!(v["control"]["lease"]["holder"], json!(holder));
        assert_eq!(v["control"]["you_hold_it"], false);
        let r = second.call_tool(call("stop_trajectory_and_panic", json!({}))).await.unwrap();
        assert_ne!(r.is_error, Some(true), "the panic is never refused");
        let live = second.read_resource(ReadResourceRequestParams::new(crate::resources::LIVE_PATCH_URI)).await.unwrap();
        assert!(serde_json::to_string(&live).unwrap().contains("First"), "reading is never refused");

        let _ = first.cancel().await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while engine.control_status().lease.is_some() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(engine.control_status().lease.is_none(), "the first session's control ended with its connection");
        let r = second.call_tool(edit("Second")).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
        assert_eq!(engine.live_patch().metadata.name, "Second");
        let _ = second.cancel().await;
        ct.cancel();
        let _ = handle.await;
        engine.shutdown();
    }

    /// Two clients that ask for protocol 2026-07-28 first, on one window. Each is refused it, the
    /// log says so, and each goes on with a session: the second cannot edit while the first has
    /// control, and a control used in the window stops the first one's trajectory. A client that
    /// knows no older protocol gets no connection. Seen failing with `keeping_sessions` left out
    /// of `router`: the client was served 2026-07-28, with no session.
    #[tokio::test]
    #[allow(deprecated)]
    async fn a_client_on_the_newest_protocol_gets_a_session_the_window_can_end() {
        use rmcp::model::ProtocolVersion;
        use rmcp::service::{ClientLifecycleMode, ClientServiceExt};
        let (lines, _guard) = crate::test_log::capture();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-http-newest")));
        let listener = bind(0).await.unwrap();
        let uri = format!("http://127.0.0.1:{}/mcp", listener.local_addr().unwrap().port());
        let ct = CancellationToken::new();
        let handle = tokio::spawn(serve(server, listener, ct.clone()));
        let connect = async |mode| ClientConfig::default().serve_with_lifecycle(StreamableHttpClientTransport::from_uri(uri.clone()), mode).await;
        let newest = || ClientLifecycleMode::Discover { preferred_versions: vec![ProtocolVersion::V_2026_07_28] };
        let served = connect(newest()).await.ok().and_then(|c| c.peer_info()).map(|i| i.protocol_version.clone());
        assert_eq!(served, None, "protocol 2026-07-28 is refused over HTTP");
        assert_eq!(lines.with(&["WARN", "2026-07-28", "was refused", "2025-11-25"]).len(), 1, "{:?}", lines.all());
        let first = connect(ClientLifecycleMode::Initialize).await.unwrap();
        assert!(connect(newest()).await.is_err());
        let second = connect(ClientLifecycleMode::Initialize).await.unwrap();
        for client in [&first, &second] {
            assert_eq!(client.peer_info().unwrap().protocol_version, ProtocolVersion::V_2025_11_25);
        }

        let edit = |name: &str| call("apply_semantic_patch", json!({"patch_name": name, "patch": {"panel_1": {"cutoff": 0.2}}}));
        let r = first.call_tool(edit("First")).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
        let r = second.call_tool(edit("Second")).await.unwrap();
        assert!(r.is_error == Some(true) && text_of(&r).contains("has control"), "{}", text_of(&r));
        assert_eq!(engine.live_patch().metadata.name, "First");

        let sweep = json!({"trajectory": {"name": "Sweep", "duration_ms": 20000, "keyframes": [
            {"time_norm": 0.0, "patch_target": {}}, {"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": 0.9}}}]}});
        let r = first.call_tool(call("play_trajectory", sweep)).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
        let plays = async |want: bool| {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while engine.status().trajectory.is_some() != want && std::time::Instant::now() < end {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            engine.status().trajectory.is_some()
        };
        assert!(plays(true).await, "the trajectory plays");
        assert!(engine.window_took_control("the CUTOFF knob").is_some(), "the first session held control");
        assert!(!plays(false).await, "the window stopped it");

        first.subscribe(rmcp::model::SubscribeRequestParams::new(crate::resources::LIVE_PATCH_URI)).await.expect("the live patch can be followed");
        let _ = first.cancel().await;
        let _ = second.cancel().await;
        ct.cancel();
        let _ = handle.await;
        engine.shutdown();
    }
}
