//! The MCP bridge: how `claude` learns the terminal's tools. A small MCP
//! server (streamable HTTP, answered as plain JSON) on its own loopback
//! listener, never the main one. Each model call registers a session with
//! a random path id and a random bearer secret; the session lists the
//! call's tools and receives the model's `tools/call`s, which it holds
//! open (the terminal runs the tools, not this server) until the provider
//! answers one (a live session got its result) or the session ends.
//!
//! Observed client: claude-code 2.1.353. It probes `server/discover`, falls
//! back to `initialize`, sends `notifications/initialized`, opens a `GET`
//! for server events, and calls `tools/list`.
//!
//! The listener takes at most [`MAX_CONNECTIONS`] connections at once; a
//! connection that is not in a request must send a complete request head
//! within [`READ_TIMEOUT`] and a request's body must arrive within it too
//! (a held `tools/call` is a request in progress, so it is not cut).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::serve::{IncomingStream, Listener};
use axum::Router;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;

use crate::http::{log_field, token_matches};
use crate::provider::{ProviderError, ToolSpec};

/// The largest request body the bridge reads.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Connections the bridge serves at once; more wait to be accepted.
pub const MAX_CONNECTIONS: usize = 128;
/// How long a request head, or a request body, may take to arrive.
pub const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest tool name the client takes as it is: 64 characters with
/// the `mcp__zischt__` prefix.
const MAX_LISTED_NAME: usize = 51;
/// Hex digits of the hash in an alias, at least.
const ALIAS_HASH: usize = 6;
/// The most `tools/call`s one session holds.
const MAX_HELD_CALLS: usize = 64;
/// The protocol version answered when the client names none.
const DEFAULT_PROTOCOL: &str = "2025-11-25";

/// The names the bridge lists for `names`, in the same order: a name of
/// 1 to 51 characters of `[A-Za-z0-9_-]` as it is; any other as
/// `<name with other characters as _, cut to 44>_<6 hex of its SHA-256>`,
/// the hash longer where two aliases would clash. Unique within a call.
pub fn tool_aliases(names: &[&str]) -> Vec<String> {
    let plain = |name: &str| {
        (1..=MAX_LISTED_NAME).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let mut used: HashSet<String> = names
        .iter()
        .filter(|n| plain(n))
        .map(|n| n.to_string())
        .collect();
    names
        .iter()
        .map(|name| {
            if plain(name) {
                return name.to_string();
            }
            let sanitised: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let hash = super::sha256_hex(name.as_bytes());
            let mut length = ALIAS_HASH;
            loop {
                let keep = MAX_LISTED_NAME - 1 - length.min(MAX_LISTED_NAME - 1);
                let head: String = sanitised.chars().take(keep).collect();
                let alias = format!("{head}_{}", &hash[..length]);
                if used.insert(alias.clone()) || length >= hash.len() {
                    return alias;
                }
                length += 1;
            }
        })
        .collect()
}

/// A `tools/call` the model made through the bridge. Its request is held
/// until [`BridgeCall::answer`] or [`BridgeCall::refuse`]; dropped without
/// either, it stays held until its session ends (and then fails).
#[derive(Debug)]
pub struct BridgeCall {
    /// The tool name as the bridge listed it (no `mcp__zischt__` prefix):
    /// an alias where the terminal's name is not one the client takes.
    pub name: String,
    pub arguments: Value,
    /// The JSON-RPC id of the request.
    pub rpc_id: Value,
    /// The model's tool-use id, when the client sends it in `_meta`.
    pub tool_use_id: Option<String>,
    reply: Option<oneshot::Sender<Reply>>,
}

/// How a held `tools/call` is answered.
#[derive(Debug)]
enum Reply {
    /// The tool's result text.
    Result(String),
    /// A JSON-RPC error.
    Error(i64, &'static str),
}

impl BridgeCall {
    /// Answers the call with the tool's result; false when its request is
    /// gone (the client closed it).
    pub fn answer(mut self, text: String) -> bool {
        self.reply
            .take()
            .is_some_and(|reply| reply.send(Reply::Result(text)).is_ok())
    }

    /// Answers the call with a JSON-RPC error.
    pub fn refuse(mut self, message: &'static str) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Reply::Error(-32602, message));
        }
    }
}

/// One registered session.
struct Entry {
    secret: String,
    /// `tools/list`'s answer.
    tools: Value,
    calls: mpsc::UnboundedSender<BridgeCall>,
    held: usize,
    /// Changes (closes) when the session ends: held calls are released.
    ended: watch::Receiver<()>,
}

type Sessions = Arc<Mutex<HashMap<String, Entry>>>;

/// The bridge of a server: started with the first session, shared by all;
/// started again by the next session if its listener has ended.
pub struct Bridge {
    sessions: Sessions,
    listener: tokio::sync::Mutex<Option<Running>>,
    max_connections: usize,
    read_timeout: Duration,
}

/// A started listener.
struct Running {
    port: u16,
    task: JoinHandle<()>,
}

impl Default for Bridge {
    fn default() -> Bridge {
        Bridge::with_limits(MAX_CONNECTIONS, READ_TIMEOUT)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(running) = self.listener.get_mut().take() {
            running.task.abort();
        }
    }
}

/// A registered session; dropping it unregisters it and releases its held calls.
pub struct Session {
    id: String,
    secret: String,
    port: u16,
    sessions: Sessions,
    /// The listed name (alias) of each tool, and the terminal's name.
    aliases: Vec<(String, String)>,
    /// Dropped with the session, which ends every held call.
    _ended: watch::Sender<()>,
    pub calls: mpsc::UnboundedReceiver<BridgeCall>,
}

impl Session {
    /// Each tool's listed name and the terminal's name for it.
    pub fn aliases(&self) -> &[(String, String)] {
        &self.aliases
    }

    /// The `--mcp-config` document for this session. Holds the secret.
    pub fn mcp_config(&self) -> String {
        json!({"mcpServers": {"zischt": {
            "type": "http",
            "url": self.url(),
            "headers": {"Authorization": format!("Bearer {}", self.secret)},
        }}})
        .to_string()
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp/{}", self.port, self.id)
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.remove(&self.id);
        }
    }
}

// The secret and the id are not shown.
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// 256 random bits as hex.
fn random_hex() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Bridge {
    pub fn new() -> Bridge {
        Bridge::default()
    }

    /// A bridge with other limits (tests).
    pub fn with_limits(max_connections: usize, read_timeout: Duration) -> Bridge {
        Bridge {
            sessions: Sessions::default(),
            listener: tokio::sync::Mutex::new(None),
            max_connections,
            read_timeout,
        }
    }

    /// The listener's port, started now if there is none or it has ended.
    async fn running_port(&self) -> std::io::Result<u16> {
        let mut listener = self.listener.lock().await;
        if let Some(running) = listener.as_ref() {
            if !running.task.is_finished() {
                return Ok(running.port);
            }
            tracing::warn!("the tool bridge for claude had stopped; starting it again");
        }
        let running = start(
            Arc::clone(&self.sessions),
            self.max_connections,
            self.read_timeout,
        )
        .await?;
        let port = running.port;
        *listener = Some(running);
        Ok(port)
    }

    /// Ends the listener (tests: a listener that stopped).
    #[cfg(test)]
    pub async fn stop_listener(&self) {
        if let Some(running) = self.listener.lock().await.as_ref() {
            running.task.abort();
            while !running.task.is_finished() {
                tokio::task::yield_now().await;
            }
        }
    }

    /// Registers a session offering `tools`, starting the listener first if
    /// there is none.
    pub async fn session(&self, tools: &[ToolSpec]) -> Result<Session, ProviderError> {
        let port = self.running_port().await.map_err(|error| {
            ProviderError::Server(format!("cannot open the tool bridge for claude: {error}"))
        })?;
        let (calls_tx, calls) = mpsc::unbounded_channel();
        let (ended_tx, ended) = watch::channel(());
        let id = random_hex();
        let secret = random_hex();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        let aliases: Vec<(String, String)> = tool_aliases(&names)
            .into_iter()
            .zip(names.iter().map(|name| name.to_string()))
            .collect();
        let listed: Vec<Value> = tools
            .iter()
            .zip(&aliases)
            .map(|(tool, (alias, _))| {
                json!({"name": alias, "description": tool.description, "inputSchema": tool.parameters})
            })
            .collect();
        self.sessions.lock().expect("bridge sessions").insert(
            id.clone(),
            Entry {
                secret: secret.clone(),
                tools: json!({"tools": listed}),
                calls: calls_tx,
                held: 0,
                ended,
            },
        );
        Ok(Session {
            id,
            secret,
            port,
            sessions: Arc::clone(&self.sessions),
            aliases,
            _ended: ended_tx,
            calls,
        })
    }

    /// Sessions registered now.
    pub fn sessions(&self) -> usize {
        self.sessions.lock().map(|s| s.len()).unwrap_or(0)
    }

    /// The listener's port, once started (`None` while it is starting).
    pub fn port(&self) -> Option<u16> {
        self.listener
            .try_lock()
            .ok()
            .and_then(|running| running.as_ref().map(|r| r.port))
    }
}

/// What the handlers share.
#[derive(Clone)]
struct Shared {
    sessions: Sessions,
    port: u16,
    read_timeout: Duration,
}

/// Binds `127.0.0.1:0` and serves the bridge there.
async fn start(
    sessions: Sessions,
    max_connections: usize,
    read_timeout: Duration,
) -> std::io::Result<Running> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let port = listener.local_addr()?.port();
    let shared = Shared {
        sessions,
        port,
        read_timeout,
    };
    let app = Router::new()
        .route("/mcp/{id}", any(handle))
        .fallback(fallback)
        .layer(axum::middleware::from_fn_with_state(shared.clone(), guard))
        .with_state(shared);
    let limited = Limited {
        inner: listener,
        slots: Arc::new(Semaphore::new(max_connections)),
        read_timeout,
    };
    let task = tokio::spawn(async move {
        let service = app.into_make_service_with_connect_info::<ConnInfo>();
        if let Err(error) = axum::serve(limited, service).await {
            tracing::warn!("the tool bridge for claude stopped: {error}");
        }
    });
    tracing::debug!("tool bridge for claude listening on 127.0.0.1:{port}");
    Ok(Running { port, task })
}

/// The listener: a connection is accepted only while fewer than the limit
/// are open.
struct Limited {
    inner: TcpListener,
    slots: Arc<Semaphore>,
    read_timeout: Duration,
}

impl Listener for Limited {
    type Io = Conn;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Conn, SocketAddr) {
        let permit = Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .expect("the semaphore is never closed");
        loop {
            match self.inner.accept().await {
                Ok((stream, addr)) => {
                    let conn = Conn {
                        stream,
                        state: Arc::new(ConnState::default()),
                        read_timeout: self.read_timeout,
                        deadline: None,
                        _permit: permit,
                    };
                    return (conn, addr);
                }
                // Out of descriptors and the like: wait a moment.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

/// A connection's requests, as the handlers see them.
#[derive(Default)]
struct ConnState {
    /// Requests being handled now.
    busy: AtomicUsize,
    /// Requests started so far.
    started: AtomicU64,
}

/// What a request knows of its connection.
#[derive(Clone)]
struct ConnInfo(Arc<ConnState>);

impl axum::extract::connect_info::Connected<IncomingStream<'_, Limited>> for ConnInfo {
    fn connect_info(stream: IncomingStream<'_, Limited>) -> ConnInfo {
        ConnInfo(Arc::clone(&stream.io().state))
    }
}

/// One accepted connection. While no request of it is being handled, a
/// read that waits longer than the read timeout (counted from the first
/// wait after the last request started) fails, which closes it.
struct Conn {
    stream: TcpStream,
    state: Arc<ConnState>,
    read_timeout: Duration,
    /// The running wait limit, and the request count it was set at.
    deadline: Option<(u64, Pin<Box<tokio::time::Sleep>>)>,
    _permit: OwnedSemaphorePermit,
}

impl AsyncRead for Conn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.stream).poll_read(cx, buf);
        if poll.is_ready() {
            return poll;
        }
        if this.state.busy.load(Ordering::SeqCst) > 0 {
            this.deadline = None;
            return Poll::Pending;
        }
        let started = this.state.started.load(Ordering::SeqCst);
        if this.deadline.as_ref().is_none_or(|(at, _)| *at != started) {
            this.deadline = Some((started, Box::pin(tokio::time::sleep(this.read_timeout))));
        }
        if let Some((_, sleep)) = this.deadline.as_mut() {
            if sleep.as_mut().poll(cx).is_ready() {
                this.deadline = None;
                return Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "no complete request in time",
                )));
            }
        }
        Poll::Pending
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

/// Counts a request as being handled while it lives.
struct Busy(Arc<ConnState>);

impl Busy {
    fn new(state: &Arc<ConnState>) -> Busy {
        state.started.fetch_add(1, Ordering::SeqCst);
        state.busy.fetch_add(1, Ordering::SeqCst);
        Busy(Arc::clone(state))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Every request: refused unless its `Host` is the bridge's own address
/// (a DNS-rebinding page names another); counted as busy while handled.
async fn guard(
    State(shared): State<Shared>,
    ConnectInfo(conn): ConnectInfo<ConnInfo>,
    request: Request,
    next: Next,
) -> Response {
    let _busy = Busy::new(&conn.0);
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let expected = [
        format!("127.0.0.1:{}", shared.port),
        format!("localhost:{}", shared.port),
    ];
    if !host.is_some_and(|host| expected.iter().any(|e| e == host)) {
        tracing::debug!("mcp_bridge status=403 reason=host");
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

/// A browser marks its requests; the client never sends these.
fn from_browser(headers: &HeaderMap) -> bool {
    headers.contains_key(header::ORIGIN) || headers.contains_key("sec-fetch-site")
}

async fn fallback(headers: HeaderMap) -> StatusCode {
    if from_browser(&headers) {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::NOT_FOUND
    }
}

/// What an authorised request for a session needs.
struct Found {
    secret_ok: bool,
    tools: Value,
    calls: mpsc::UnboundedSender<BridgeCall>,
    ended: watch::Receiver<()>,
}

async fn handle(
    State(shared): State<Shared>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if from_browser(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    let sessions = &shared.sessions;
    let found = {
        let sessions = sessions.lock().expect("bridge sessions");
        sessions.get(&id).map(|entry| Found {
            secret_ok: token_matches(presented, &entry.secret),
            tools: entry.tools.clone(),
            calls: entry.calls.clone(),
            ended: entry.ended.clone(),
        })
    };
    let Some(found) = found else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !found.secret_ok {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match method {
        Method::POST => {}
        Method::DELETE => return StatusCode::OK.into_response(),
        _ => {
            tracing::debug!(
                "mcp_bridge method={} status=405",
                log_field(method.as_str())
            );
            return (
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::ALLOW, "POST, DELETE")],
            )
                .into_response();
        }
    }
    let too_large = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|length| length > MAX_BODY);
    if too_large {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let bytes =
        match tokio::time::timeout(shared.read_timeout, axum::body::to_bytes(body, MAX_BODY)).await
        {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
        };
    let Ok(request) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(StatusCode::BAD_REQUEST, Value::Null, -32700, "parse error");
    };
    let Some(object) = request.as_object() else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            Value::Null,
            -32600,
            "invalid request",
        );
    };
    let rpc_method = object.get("method").and_then(Value::as_str);
    let Some(rpc_id) = object.get("id").cloned() else {
        // A notification, or a response to a request the bridge never makes.
        tracing::debug!(
            "mcp_bridge notification={}",
            log_field(rpc_method.unwrap_or("-"))
        );
        return StatusCode::ACCEPTED.into_response();
    };
    let Some(rpc_method) = rpc_method else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match rpc_method {
        "initialize" => {
            let protocol = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL)
                .to_owned();
            let client = params
                .pointer("/clientInfo/name")
                .and_then(Value::as_str)
                .unwrap_or("-");
            let agent = headers
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("-");
            tracing::debug!(
                "mcp_bridge method=initialize protocol={} client={} user_agent={}",
                log_field(&protocol),
                log_field(client),
                log_field(agent),
            );
            let mut response = rpc_result(
                rpc_id,
                json!({
                    "protocolVersion": protocol,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "zischt", "version": env!("CARGO_PKG_VERSION")},
                }),
            );
            if let Ok(value) = HeaderValue::from_str(&random_hex()) {
                response.headers_mut().insert("mcp-session-id", value);
            }
            response
        }
        "tools/list" => {
            tracing::debug!("mcp_bridge method=tools/list");
            rpc_result(rpc_id, found.tools)
        }
        "tools/call" => hold_call(sessions, &id, found, rpc_id, &params).await,
        "ping" => rpc_result(rpc_id, json!({})),
        other => {
            tracing::debug!("mcp_bridge method={} status=-32601", log_field(other));
            rpc_error(StatusCode::OK, rpc_id, -32601, "method not found")
        }
    }
}

/// Hands the call to the session and holds the request until the session
/// ends; then the connection is dropped without an answer.
async fn hold_call(
    sessions: &Sessions,
    id: &str,
    found: Found,
    rpc_id: Value,
    params: &Value,
) -> Response {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let arguments = params
        .get("arguments")
        .cloned()
        .filter(|a| !a.is_null())
        .unwrap_or_else(|| json!({}));
    let tool_use_id = params
        .get("_meta")
        .and_then(Value::as_object)
        .and_then(|meta| {
            meta.iter()
                .find(|(key, _)| key.to_ascii_lowercase().contains("tooluseid"))
                .and_then(|(_, value)| value.as_str())
        })
        .map(str::to_owned);
    let admitted = {
        let mut sessions = sessions.lock().expect("bridge sessions");
        match sessions.get_mut(id) {
            Some(entry) if entry.held < MAX_HELD_CALLS => {
                entry.held += 1;
                true
            }
            _ => false,
        }
    };
    if !admitted {
        return rpc_error(StatusCode::OK, rpc_id, -32000, "too many tool calls");
    }
    tracing::debug!("mcp_bridge method=tools/call held");
    let (reply, mut replied) = oneshot::channel();
    let _ = found.calls.send(BridgeCall {
        name,
        arguments,
        rpc_id: rpc_id.clone(),
        tool_use_id,
        reply: Some(reply),
    });
    let mut ended = found.ended;
    let mut waiting = true;
    loop {
        tokio::select! {
            answer = &mut replied, if waiting => match answer {
                Ok(answer) => {
                    if let Some(entry) = sessions.lock().expect("bridge sessions").get_mut(id) {
                        entry.held = entry.held.saturating_sub(1);
                    }
                    return match answer {
                        Reply::Result(text) => {
                            tracing::debug!("mcp_bridge method=tools/call answered");
                            rpc_result(rpc_id, json!({"content": [{"type": "text", "text": text}], "isError": false}))
                        }
                        Reply::Error(code, message) => {
                            tracing::debug!("mcp_bridge method=tools/call refused");
                            rpc_error(StatusCode::OK, rpc_id, code, message)
                        }
                    };
                }
                // Dropped unanswered: held until the session ends.
                Err(_) => waiting = false,
            },
            // Err once the session's sender is dropped.
            changed = ended.changed() => if changed.is_err() { break },
        }
    }
    let failing = futures::stream::once(async {
        Err::<Bytes, std::io::Error>(std::io::Error::other("the call ended"))
    });
    Response::new(Body::from_stream(failing))
}

fn rpc_result(id: Value, result: Value) -> Response {
    json_response(
        StatusCode::OK,
        json!({"jsonrpc": "2.0", "id": id, "result": result}),
    )
}

fn rpc_error(status: StatusCode, id: Value, code: i64, message: &str) -> Response {
    json_response(
        status,
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    )
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
