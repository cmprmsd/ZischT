//! The MCP bridge: how `claude` learns the terminal's tools. A small MCP
//! server (streamable HTTP, answered as plain JSON) on its own loopback
//! listener, never the main one. Each model call registers a session with
//! a random path id and a random bearer secret; the session lists the
//! call's tools and receives the model's `tools/call`s, which it holds
//! open (the terminal runs the tools, not this server) until the session
//! ends.
//!
//! Observed client: claude-code 2.1.353. It probes `server/discover`, falls
//! back to `initialize`, sends `notifications/initialized`, opens a `GET`
//! for server events, and calls `tools/list`.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch, OnceCell};

use crate::http::{log_field, token_matches};
use crate::provider::{ProviderError, ToolSpec};

/// The largest request body the bridge reads.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// The most `tools/call`s one session holds.
const MAX_HELD_CALLS: usize = 64;
/// The protocol version answered when the client names none.
const DEFAULT_PROTOCOL: &str = "2025-11-25";

/// A `tools/call` the model made through the bridge.
#[derive(Clone, Debug, PartialEq)]
pub struct BridgeCall {
    /// The tool name as the bridge listed it (no `mcp__zischt__` prefix).
    pub name: String,
    pub arguments: Value,
    /// The JSON-RPC id of the request (stage 2 answers it).
    pub rpc_id: Value,
    /// The model's tool-use id, when the client sends it in `_meta`.
    pub tool_use_id: Option<String>,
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

/// The bridge of a server: started with the first session, shared by all.
#[derive(Default)]
pub struct Bridge {
    sessions: Sessions,
    port: OnceCell<u16>,
}

/// A registered session; dropping it unregisters it and releases its held calls.
pub struct Session {
    id: String,
    secret: String,
    port: u16,
    sessions: Sessions,
    /// Dropped with the session, which ends every held call.
    _ended: watch::Sender<()>,
    pub calls: mpsc::UnboundedReceiver<BridgeCall>,
}

impl Session {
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
        f.debug_struct("Session").field("port", &self.port).finish_non_exhaustive()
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

    /// Registers a session offering `tools`, starting the listener first if
    /// this is the first one.
    pub async fn session(&self, tools: &[ToolSpec]) -> Result<Session, ProviderError> {
        let port = *self
            .port
            .get_or_try_init(|| start(Arc::clone(&self.sessions)))
            .await
            .map_err(|error| ProviderError::Server(format!("cannot open the tool bridge for claude: {error}")))?;
        let (calls_tx, calls) = mpsc::unbounded_channel();
        let (ended_tx, ended) = watch::channel(());
        let id = random_hex();
        let secret = random_hex();
        let listed: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({"name": tool.name, "description": tool.description, "inputSchema": tool.parameters})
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
            _ended: ended_tx,
            calls,
        })
    }

    /// Sessions registered now.
    pub fn sessions(&self) -> usize {
        self.sessions.lock().map(|s| s.len()).unwrap_or(0)
    }

    /// The listener's port, once started.
    pub fn port(&self) -> Option<u16> {
        self.port.get().copied()
    }
}

/// Binds `127.0.0.1:0` and serves the bridge there.
async fn start(sessions: Sessions) -> std::io::Result<u16> {
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let port = listener.local_addr()?.port();
    let app = Router::new()
        .route("/mcp/{id}", any(handle))
        .fallback(fallback)
        .with_state(sessions);
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            tracing::warn!("the tool bridge for claude stopped: {error}");
        }
    });
    tracing::debug!("tool bridge for claude listening on 127.0.0.1:{port}");
    Ok(port)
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
    State(sessions): State<Sessions>,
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
            tracing::debug!("mcp_bridge method={} status=405", log_field(method.as_str()));
            return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST, DELETE")]).into_response();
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
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(request) = serde_json::from_slice::<Value>(&bytes) else {
        return rpc_error(StatusCode::BAD_REQUEST, Value::Null, -32700, "parse error");
    };
    let Some(object) = request.as_object() else {
        return rpc_error(StatusCode::BAD_REQUEST, Value::Null, -32600, "invalid request");
    };
    let rpc_method = object.get("method").and_then(Value::as_str);
    let Some(rpc_id) = object.get("id").cloned() else {
        // A notification, or a response to a request the bridge never makes.
        tracing::debug!("mcp_bridge notification={}", log_field(rpc_method.unwrap_or("-")));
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
            let client = params.pointer("/clientInfo/name").and_then(Value::as_str).unwrap_or("-");
            let agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("-");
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
        "tools/call" => hold_call(&sessions, &id, found, rpc_id, &params).await,
        "ping" => rpc_result(rpc_id, json!({})),
        other => {
            tracing::debug!("mcp_bridge method={} status=-32601", log_field(other));
            rpc_error(StatusCode::OK, rpc_id, -32601, "method not found")
        }
    }
}

/// Hands the call to the session and holds the request until the session
/// ends; then the connection is dropped without an answer.
async fn hold_call(sessions: &Sessions, id: &str, found: Found, rpc_id: Value, params: &Value) -> Response {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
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
    let _ = found.calls.send(BridgeCall {
        name,
        arguments,
        rpc_id,
        tool_use_id,
    });
    let mut ended = found.ended;
    // Err once the session's sender is dropped.
    while ended.changed().await.is_ok() {}
    let failing = futures::stream::once(async {
        Err::<Bytes, std::io::Error>(std::io::Error::other("the call ended"))
    });
    Response::new(Body::from_stream(failing))
}

fn rpc_result(id: Value, result: Value) -> Response {
    json_response(StatusCode::OK, json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn rpc_error(status: StatusCode, id: Value, code: i64, message: &str) -> Response {
    json_response(
        status,
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    )
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
