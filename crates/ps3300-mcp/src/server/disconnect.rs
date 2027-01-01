//! Output timing and pending voice replay admission belong to their caller. rmcp 3.12.1
//! drains in-flight responses for up to five seconds after EOF before cancelling their
//! tokens. Revoke these requests when the stream ends or their HTTP response is dropped.
//! Other tools keep the usual drain. A launched replay has its own independent job.

use std::sync::{Arc, Mutex, Weak};

use rmcp::model::{CallToolRequestParams, ClientJsonRpcMessage, ClientRequest, ServerJsonRpcMessage};
use rmcp::service::{RequestContext, RunningService, ServerInitializeError};
use rmcp::transport::{IntoTransport, Transport};
use rmcp::{RoleServer, ServiceExt};
use tokio_util::sync::CancellationToken;

use super::Ps3300McpServer;
use crate::poison::lock;
use crate::stdio::StdioBridge;

#[derive(Default)]
struct Calls {
    closed: bool,
    watched: Vec<Weak<CancellationToken>>,
}

/// Owned by one input stream, or by one POST through the end of its response body.
#[derive(Default)]
pub(crate) struct Caller(Arc<Mutex<Calls>>);

impl Caller {
    pub(crate) fn attach(&self, request: &mut axum::extract::Request) {
        request.extensions_mut().insert(self.0.clone());
    }

    fn close(&self) {
        let tokens = {
            let mut calls = lock(&self.0, "caller-bound requests");
            calls.closed = true;
            std::mem::take(&mut calls.watched)
        };
        for token in tokens.into_iter().filter_map(|t| t.upgrade()) {
            token.cancel();
        }
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        self.close();
    }
}

fn tracks_caller(request: &CallToolRequestParams) -> bool {
    request.name == "replay_voice"
        || (request.name == "looper" && request.arguments.as_ref().and_then(|a| a.get("action")).is_some_and(|a| a == "time_output"))
}

/// Keep the returned handle for the duration of the call. An EOF that beat the handler
/// cancels it here, before dispatch. An explicit MCP cancellation targets the same token.
pub(crate) fn watch(request: &CallToolRequestParams, context: &RequestContext<RoleServer>) -> Option<Arc<CancellationToken>> {
    if !tracks_caller(request) {
        return None;
    }
    let token = Arc::new(context.ct.clone());
    let caller = context.extensions.get::<Arc<Mutex<Calls>>>().or_else(|| {
        context.extensions.get::<axum::http::request::Parts>()?.extensions.get::<Arc<Mutex<Calls>>>()
    });
    if let Some(caller) = caller {
        let mut calls = lock(caller, "caller-bound requests");
        if calls.closed {
            drop(calls);
            token.cancel();
        } else {
            calls.watched.retain(|t| t.strong_count() > 0);
            calls.watched.push(Arc::downgrade(&token));
        }
    }
    Some(token)
}

struct Stream<T> {
    inner: T,
    caller: Caller,
}

impl<T: Transport<RoleServer>> Transport<RoleServer> for Stream<T> {
    type Error = T::Error;

    fn send(&mut self, item: ServerJsonRpcMessage) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.inner.send(item)
    }

    async fn receive(&mut self) -> Option<ClientJsonRpcMessage> {
        let Some(mut message) = self.inner.receive().await else {
            self.caller.close();
            return None;
        };
        if let ClientJsonRpcMessage::Request(r) = &mut message
            && let ClientRequest::CallToolRequest(call) = &mut r.request
            && tracks_caller(&call.params)
        {
            call.extensions.insert(self.caller.0.clone());
        }
        Some(message)
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.inner.close().await
    }
}

impl Ps3300McpServer {
    /// Like [`ServiceExt::serve`], with early EOF detection for output timing.
    pub async fn serve<T, E, A>(self, transport: T) -> Result<RunningService<RoleServer, Self>, ServerInitializeError>
    where
        T: IntoTransport<RoleServer, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        ServiceExt::serve(self, Stream { inner: transport.into_transport(), caller: Caller::default() }).await
    }
}

impl StdioBridge {
    /// Like [`ServiceExt::serve`], with early EOF detection for local and forwarded timing.
    pub async fn serve<T, E, A>(self, transport: T) -> Result<RunningService<RoleServer, Self>, ServerInitializeError>
    where
        T: IntoTransport<RoleServer, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        ServiceExt::serve(self, Stream { inner: transport.into_transport(), caller: Caller::default() }).await
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};
    use rmcp::model::{CallToolRequestParams, CallToolResult, ClientRequest, Request};
    use rmcp::service::PeerRequestOptions;
    use rmcp::{Peer, RoleClient, ServiceExt};
    use tokio::sync::mpsc;
    use tokio::time::timeout;
    use tokio_util::sync::CancellationToken;

    use crate::http;
    use crate::server::Ps3300McpServer;
    use crate::stdio::{StdioBridge, StdioOptions};

    // Hold the actual router open past disconnect. A completed handler's token would
    // already be cancelled by rmcp, even without any cancellation from the caller.
    fn held() -> (Ps3300McpServer, mpsc::UnboundedReceiver<CancellationToken>, CancellationToken) {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut server = Ps3300McpServer::new(None, engine, PresetLibrary::new(std::env::temp_dir()));
        let (tx, rx) = mpsc::unbounded_channel();
        let release = CancellationToken::new();
        let gate = release.clone();
        server.tool_router.map.get_mut("looper").unwrap().call = Arc::new(move |call| {
            tx.send(call.request_context.ct).unwrap();
            let gate = gate.clone();
            Box::pin(async move {
                gate.cancelled().await;
                Ok(CallToolResult::success(Vec::new()).into())
            })
        });
        (server, rx, release)
    }

    fn looper(action: &str) -> CallToolRequestParams {
        let mut args = rmcp::model::JsonObject::new();
        args.insert("action".into(), action.into());
        CallToolRequestParams::new("looper").with_arguments(args)
    }

    async fn start(client: &Peer<RoleClient>, action: &str) -> rmcp::service::RequestHandle<RoleClient> {
        let call = ClientRequest::CallToolRequest(Request::new(looper(action)));
        client.send_cancellable_request(call, PeerRequestOptions::no_options()).await.unwrap()
    }

    async fn entered(rx: &mut mpsc::UnboundedReceiver<CancellationToken>) -> CancellationToken {
        let token = timeout(Duration::from_secs(10), rx.recv()).await.unwrap().unwrap();
        assert!(!token.is_cancelled());
        token
    }

    async fn disconnected(token: &CancellationToken) {
        timeout(Duration::from_secs(2), token.cancelled()).await.expect("timing must stop before rmcp drains the response");
    }

    // A keyed call can be queued until after the POST has already ended.
    #[tokio::test]
    async fn a_call_dispatched_after_disconnect_arrives_cancelled() {
        use rmcp::ServerHandler;
        let (server, mut rx, release) = held();
        let (s, c) = tokio::io::duplex(1 << 16);
        let (running, client) = tokio::join!(server.clone().serve(s), ().serve(c));
        let running = running.unwrap();
        let mut context = rmcp::service::RequestContext::new(rmcp::model::RequestId::Number(2), running.peer().clone());
        let mut post = axum::extract::Request::default();
        let caller = super::Caller::default();
        caller.attach(&mut post);
        context.extensions.insert(post.into_parts().0);
        drop(caller);
        crate::idempotency::set_key(&mut context.meta, "queued");
        release.cancel();
        server.call_tool(looper("time_output"), context).await.unwrap();
        assert!(rx.try_recv().unwrap().is_cancelled());
        client.unwrap().cancel().await.unwrap();
        running.waiting().await.unwrap();
        server.engine().shutdown();
    }

    #[tokio::test]
    async fn eof_stops_only_output_timing_before_drain() {
        let (server, mut rx, release) = held();
        let engine = server.engine().clone();
        let (s, c) = tokio::io::duplex(1 << 16);
        let serving = tokio::spawn(async move { server.serve(s).await.unwrap().waiting().await });
        let client = ().serve(c).await.unwrap();
        let _read = start(&client, "status").await;
        let read = entered(&mut rx).await;
        let _timing = start(&client, "time_output").await;
        let timing = entered(&mut rx).await;
        client.cancel().await.unwrap();
        disconnected(&timing).await;
        assert!(!read.is_cancelled());
        release.cancel();
        serving.await.unwrap().unwrap();
        engine.shutdown();
    }

    #[tokio::test]
    async fn an_abandoned_http_post_stops_its_own_timing_only() {
        use tokio::io::AsyncWriteExt;
        let (server, mut rx, release) = held();
        let engine = server.engine().clone();
        let listener = http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = CancellationToken::new();
        let gui = tokio::spawn(http::serve(server, listener, stop.clone()));
        let (_, id, _) = http::open_and_vanish(port, "").await;
        let id = id.unwrap();
        let post = async |n: u32| {
            let body = serde_json::json!({"jsonrpc":"2.0", "id":n, "method":"tools/call", "params":{
                "name":"looper", "arguments":{"action":"time_output"}
            }}).to_string();
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let head = format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\n\
                 Mcp-Session-Id: {id}\r\nContent-Length: {}\r\n\r\n", body.len()
            );
            s.write_all((head + &body).as_bytes()).await.unwrap();
            s
        };
        let first = post(2).await;
        let timing = entered(&mut rx).await;
        let second = post(3).await;
        let other = entered(&mut rx).await;
        drop(first);
        disconnected(&timing).await;
        assert!(!other.is_cancelled());
        drop(second);
        disconnected(&other).await;
        release.cancel();
        stop.cancel();
        gui.await.unwrap().unwrap();
        engine.shutdown();
    }

    async fn stop_forwarded_timing(explicit: bool) {
        let (server, mut rx, release) = held();
        let engine = server.engine().clone();
        let listener = http::bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = CancellationToken::new();
        let gui = tokio::spawn(http::serve(server, listener, stop.clone()));
        let config = EngineConfig { midi_enabled: false, ..Default::default() };
        let bridge = StdioBridge::new(StdioOptions::new(port, std::env::temp_dir(), config));
        let (s, c) = tokio::io::duplex(1 << 16);
        let served = bridge.clone();
        let serving = tokio::spawn(async move { served.serve(s).await.unwrap().waiting().await });
        let client = ().serve(c).await.unwrap();
        let request = start(&client, "time_output").await;
        let timing = entered(&mut rx).await;
        if explicit {
            request.cancel(None).await.unwrap();
            disconnected(&timing).await;
            client.cancel().await.unwrap();
        } else {
            client.cancel().await.unwrap();
            disconnected(&timing).await;
        }
        release.cancel();
        serving.await.unwrap().unwrap();
        drop(bridge);
        stop.cancel();
        gui.await.unwrap().unwrap();
        engine.shutdown();
    }

    #[tokio::test]
    async fn stdio_forwards_timing_cancellation_to_the_window() {
        stop_forwarded_timing(true).await;
    }

    #[tokio::test]
    async fn stdio_forwards_eof_to_the_window_during_timing() {
        stop_forwarded_timing(false).await;
    }
}
