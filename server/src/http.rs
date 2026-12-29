//! HTTP router: authentication, path normalisation and endpoint dispatch.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::uri::Authority;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use subtle::ConstantTimeEq;
use tower::ServiceExt;

use crate::admin::{self, Live};
use crate::drive::hub::Hub;
use crate::drive::ops::OpError;
use crate::drive::Change;
use crate::drive::DriveStore;
use crate::{agent, drive, graphql, helpers};

#[derive(Clone)]
pub struct AppState {
    /// The configuration and its providers, replaced as one by a reload.
    pub live: Live,
    pub drive: DriveStore,
    /// The opt-in GraphQL capture (`ZISCHT_SERVER_CAPTURE_DIR`); `None` in
    /// normal operation.
    pub capture: Option<Capture>,
    /// Committed Drive changes for the live-update websocket.
    pub hub: Hub,
    /// The one-shot helper completions in flight (at most two).
    pub helper_slots: helpers::Slots,
}

/// Name of the environment variable that switches the capture on.
pub const CAPTURE_DIR_VAR: &str = "ZISCHT_SERVER_CAPTURE_DIR";

/// Debugging aid, off unless `ZISCHT_SERVER_CAPTURE_DIR` is set: appends one
/// JSON line per GraphQL request to `<dir>/graphql.jsonl` with the operation
/// name, the request variables, the status and the response body. This is the
/// one exception to "nothing but the Drive database is written to disk", and
/// the one place object content leaves the process. No request header is ever
/// written, so the token never reaches the file.
#[derive(Clone)]
pub struct Capture {
    file: Arc<Mutex<File>>,
}

impl Capture {
    /// Opens (creating it if needed) `<dir>/graphql.jsonl` for appending. The
    /// file holds Drive content, so a new directory is 0700 and the file is
    /// 0600 (also when it already existed), like the Drive database.
    pub fn open(dir: &Path) -> std::io::Result<Capture> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join("graphql.jsonl"))?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        Ok(Capture {
            file: Arc::new(Mutex::new(file)),
        })
    }

    /// Appends one line. A failed write is logged (without content) and
    /// otherwise ignored: the capture must never change an answer.
    fn record(
        &self,
        operation: &str,
        variables: &serde_json::Value,
        status: StatusCode,
        response: Option<&serde_json::Value>,
    ) {
        let line = serde_json::json!({
            "op": operation,
            "variables": variables,
            "status": status.as_u16(),
            "response": response,
        });
        let mut text = line.to_string();
        text.push('\n');
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(err) = file.write_all(text.as_bytes()) {
            tracing::warn!("capture write failed: {}", err.kind());
        }
    }
}

/// Builds the application router. Repeated slashes in the request path are
/// collapsed first, because the terminal appends its paths to the configured
/// address as is, so a trailing slash there yields `//ai/...`.
pub fn router(state: AppState) -> Router {
    let inner = routes(state);
    Router::new().fallback(move |mut request: Request| {
        let inner = inner.clone();
        async move {
            *request.uri_mut() = collapse_slashes(request.uri());
            inner.oneshot(request).await.into_response()
        }
    })
}

/// Largest agent request body. Every request carries the whole conversation,
/// tool results included, so a long session grows well past a few MiB.
const AGENT_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Largest GraphQL request body. A Drive create or update carries the whole
/// object, and a notebook can be several MiB.
const GRAPHQL_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Largest body of every other endpoint.
const OTHER_BODY_BYTES: usize = 1024 * 1024;
/// Largest body of the code review helper. The terminal cuts the diff to
/// 16 000 bytes but sends every commit subject of the branch, so a very
/// long branch can pass 1 MiB; a larger body still gets the neutral answer
/// (`helpers::commit_text::handler`).
const CODE_REVIEW_BODY_BYTES: usize = 8 * 1024 * 1024;
/// The body type of the agent endpoints.
const PROTOBUF: &str = "application/x-protobuf";
/// Paths whose body must be protobuf.
const AGENT_PATHS: [&str; 2] = ["/ai/multi-agent", "/ai/passive-suggestions"];

fn routes(state: AppState) -> Router {
    let agent_limit = DefaultBodyLimit::max(AGENT_BODY_BYTES);
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/zischt/v1/status", get(admin::status))
        .route("/zischt/v1/reload", post(admin::reload))
        .route("/zischt/v1/check", post(admin::check))
        .route(
            "/graphql/v2",
            post(graphql_handler)
                .layer(DefaultBodyLimit::max(GRAPHQL_BODY_BYTES))
                .get(drive::ws::upgrade),
        )
        .route(
            "/ai/generate_input_suggestions",
            post(helpers::next_command::handler),
        )
        .route(
            "/ai/generate_am_query_suggestions",
            post(helpers::prompt_suggestion::handler),
        )
        .route(
            "/ai/generate_code_review_content",
            post(helpers::commit_text::handler)
                .layer(DefaultBodyLimit::max(CODE_REVIEW_BODY_BYTES)),
        )
        .route(
            "/api/v1/agent/conversations/{id}/rename",
            post(helpers::rename::handler),
        )
        .route(
            "/ai/multi-agent",
            post(agent::multi_agent).layer(agent_limit),
        )
        .route(
            "/ai/passive-suggestions",
            post(agent::passive_suggestions).layer(agent_limit),
        )
        .fallback(unhandled)
        // A known path with another method is as unknown as any other request.
        .method_not_allowed_fallback(unhandled)
        .layer(DefaultBodyLimit::max(OTHER_BODY_BYTES))
        .layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .with_state(state)
}

/// The URI with every run of `/` in the path reduced to one.
fn collapse_slashes(uri: &Uri) -> Uri {
    let path = uri.path();
    if !path.contains("//") {
        return uri.clone();
    }
    let mut collapsed = String::with_capacity(path.len());
    let mut previous_slash = false;
    for c in path.chars() {
        if c != '/' || !previous_slash {
            collapsed.push(c);
        }
        previous_slash = c == '/';
    }
    let target = match uri.query() {
        Some(query) => format!("{collapsed}?{query}"),
        None => collapsed,
    };
    target.parse().unwrap_or_else(|_| uri.clone())
}

/// Admission checks, before any body is read. `/healthz` is open to all.
///
/// A browser page can send a simple POST to a loopback address without a
/// preflight, so requests a browser marks as such (`Origin`,
/// `Sec-Fetch-Site`) are refused, agent requests must have the protobuf body
/// type that a page cannot send without a preflight, and without a token the
/// `Host` must be a loopback name, which defeats DNS rebinding.
///
/// The Drive websocket upgrade carries no `Authorization` header (sync §4.2); it
/// passes without one and is authenticated by its `connection_init` instead
/// (`drive::ws`). The browser and `Host` checks apply to it as to every request.
async fn authenticate(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path == "/healthz" {
        return next.run(request).await;
    }
    let headers = request.headers();
    if headers.contains_key(header::UPGRADE) {
        log_upgrade_attempt(request.method(), path, headers);
    }
    if headers.contains_key(header::ORIGIN) || headers.contains_key("sec-fetch-site") {
        tracing::warn!("rejected: browser request path={}", log_field(path));
        return StatusCode::FORBIDDEN.into_response();
    }
    let config = state.live.config();
    match &config.token {
        None => {
            if !host_is_loopback(headers) {
                tracing::warn!(
                    "rejected: Host is not a loopback name path={}",
                    log_field(path)
                );
                return StatusCode::FORBIDDEN.into_response();
            }
        }
        Some(_) if is_websocket_upgrade(&request) => {}
        Some(expected) => {
            let presented = headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .unwrap_or("");
            if !token_matches(presented, expected) {
                if TOKEN_REJECTIONS.due(Instant::now()) {
                    tracing::warn!(
                        "rejected: bad or missing token (reported at most once a minute)"
                    );
                }
                return StatusCode::UNAUTHORIZED.into_response();
            }
        }
    }
    if request.method() == Method::POST && AGENT_PATHS.contains(&path) && !is_protobuf(headers) {
        tracing::warn!("rejected: body is not protobuf path={}", log_field(path));
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    next.run(request).await
}

/// A websocket upgrade of the Drive subscription endpoint.
fn is_websocket_upgrade(request: &Request) -> bool {
    request.method() == Method::GET
        && request.uri().path() == "/graphql/v2"
        && request
            .headers()
            .get(header::UPGRADE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("websocket"))
}

/// The presented token equals the configured one; constant time in the
/// presented bytes.
pub(crate) fn token_matches(presented: &str, expected: &str) -> bool {
    bool::from(presented.as_bytes().ct_eq(expected.as_bytes()))
}

/// Headers whose values may be logged for an upgrade attempt. Every other
/// header (`Authorization`, `Sec-WebSocket-Key`, cookies ...) is logged by name only.
const LOGGED_UPGRADE_HEADERS: [&str; 7] = [
    "upgrade",
    "connection",
    "sec-websocket-protocol",
    "sec-websocket-version",
    "origin",
    "host",
    "user-agent",
];

/// Debug line describing a protocol upgrade request (the Drive websocket),
/// so its handshake can be studied without a packet capture.
fn log_upgrade_attempt(method: &Method, path: &str, headers: &HeaderMap) {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let mut names: Vec<&str> = headers.keys().map(|name| name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let values: Vec<String> = LOGGED_UPGRADE_HEADERS
        .iter()
        .filter_map(|name| {
            let value = headers.get(*name)?;
            Some(format!(
                "{name}={:?}",
                log_field(&String::from_utf8_lossy(value.as_bytes()))
            ))
        })
        .collect();
    tracing::debug!(
        "upgrade_attempt method={} path={} headers=[{}] values=[{}]",
        log_field(method.as_str()),
        log_field(path),
        names.join(","),
        values.join(" ")
    );
}

/// True when the `Content-Type` is protobuf, parameters aside.
fn is_protobuf(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case(PROTOBUF))
}

/// True when the `Host` header names a loopback host, with or without a port,
/// or is absent (a browser always sends one).
fn host_is_loopback(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::HOST) else {
        return true;
    };
    let Some(authority) = value
        .to_str()
        .ok()
        .filter(|host| !host.contains('@'))
        .and_then(|host| host.parse::<Authority>().ok())
    else {
        return false;
    };
    let name = authority.host();
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "[::1]"
}

/// Lets an event through at most once per period.
pub(crate) struct Throttle {
    period: Duration,
    last: Mutex<Option<Instant>>,
}

impl Throttle {
    pub(crate) const fn new(period: Duration) -> Throttle {
        Throttle {
            period,
            last: Mutex::new(None),
        }
    }

    /// True when the event at `now` should be reported.
    pub(crate) fn due(&self, now: Instant) -> bool {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match *last {
            Some(previous) if now.saturating_duration_since(previous) < self.period => false,
            _ => {
                *last = Some(now);
                true
            }
        }
    }
}

/// Reports of rejected tokens; a client retrying with a wrong token would
/// otherwise fill the log.
pub(crate) static TOKEN_REJECTIONS: Throttle = Throttle::new(Duration::from_secs(60));

/// A client-supplied string made safe for a log line: control characters
/// (newlines included) escaped, and cut to 100 characters.
pub(crate) fn log_field(text: &str) -> String {
    const MAX_CHARS: usize = 100;
    let mut shown = String::new();
    let mut count = 0;
    for c in text.chars() {
        let piece: String = if c.is_control() {
            c.escape_default().collect()
        } else {
            c.to_string()
        };
        let width = piece.chars().count();
        if count + width > MAX_CHARS {
            shown.push('…');
            break;
        }
        shown.push_str(&piece);
        count += width;
    }
    shown
}

/// Drive operations first, then the helpers' operations, then the canned
/// answers, else 404. The variables are
/// handed to the Drive module unread; they are never logged (the opt-in capture
/// file is the one place they are written).
async fn graphql_handler(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let mut parsed = serde_json::from_slice::<serde_json::Value>(&body).ok();
    drop(body);
    let from_body = parsed
        .as_ref()
        .and_then(|value| value.get("operationName")?.as_str().map(str::to_owned));
    let operation = from_body
        .or_else(|| query.get("op").cloned())
        .unwrap_or_default();
    let variables = parsed
        .as_mut()
        .and_then(|value| value.get_mut("variables"))
        .map(serde_json::Value::take)
        .unwrap_or(serde_json::Value::Null);
    let (status, answer, changes) = graphql_answer(&state, &operation, &variables).await;
    if let Some(capture) = &state.capture {
        capture.record(&operation, &variables, status, answer.as_ref());
    }
    let response = match answer {
        Some(answer) => (status, Json(answer)).into_response(),
        None => status.into_response(),
    };
    // The store committed these before the answer was built. They go to every
    // live-update subscriber, the terminal that sent the mutation included (there
    // is no connection id, sync §6), PUSH_DELAY after the answer was built.
    let pushed: Vec<Change> = changes.into_iter().filter(is_pushed).collect();
    if !pushed.is_empty() {
        tracing::debug!(
            "drive_push op={} changes={}",
            log_field(&operation),
            pushed.len()
        );
        state.hub.publish_after(PUSH_DELAY, pushed);
    }
    response
}

/// How long a mutation's changes wait before they are pushed, so that the push
/// does not overtake the answer (sync §6, UNKNOWN 12). Published at once, one
/// echo of four reached the terminal that sent the update before its answer
/// (plan, Task 6 finding 21); a create's echo that does so may be shown twice.
pub const PUSH_DELAY: Duration = Duration::from_millis(200);

/// Whether a committed change is pushed. Not pushed: the content of a notebook
/// held for editing. A terminal resets an open notebook's editor to each pushed
/// content update and so drops what was typed since its last save (up to 2 s);
/// every terminal is the same user, so the edit lock does not keep another
/// writer out. Unpushed, the editing terminal's next save is rejected as stale
/// and it shows its conflict banner with its text intact. Releasing the notebook
/// pushes its content (`GiveUpNotebookEditAccess`); polls return it as usual.
/// A create is pushed: `ops::create_notebook` hands over the new notebook as not
/// held, which is also what the push says.
fn is_pushed(change: &Change) -> bool {
    !matches!(change, Change::Content(object) if object.kind == drive::ObjectKind::Notebook && object.current_editor)
}

/// The status and JSON body of a GraphQL request (no body for errors), and the
/// committed Drive changes to push. Only a successful Drive operation has any;
/// reads, refusals, rejected updates and failures have none.
async fn graphql_answer(
    state: &AppState,
    operation: &str,
    variables: &serde_json::Value,
) -> (StatusCode, Option<serde_json::Value>, Vec<Change>) {
    if let Some(result) = drive::ops::handle(&state.drive, operation, variables).await {
        return match result {
            Ok(answer) => (StatusCode::OK, Some(answer.body), answer.changes),
            Err(OpError::BadVariables(reason)) => {
                tracing::warn!(
                    "drive_bad_request op={} reason={}",
                    log_field(operation),
                    log_field(&reason)
                );
                (StatusCode::BAD_REQUEST, None, Vec::new())
            }
            // Every storage error is SQLite's own message, a path or a fixed text;
            // none carries object content.
            Err(OpError::Storage(err)) => {
                tracing::warn!(
                    "drive_failed op={} error={}",
                    log_field(operation),
                    log_field(&err.to_string())
                );
                (StatusCode::INTERNAL_SERVER_ERROR, None, Vec::new())
            }
        };
    }
    if let Some(answer) = helpers::graphql(state, operation, variables).await {
        return (StatusCode::OK, Some(answer), Vec::new());
    }
    match graphql::graphql_answer(&state.live.config(), operation) {
        Some(answer) => (StatusCode::OK, Some(answer), Vec::new()),
        None => {
            let shown = if operation.is_empty() {
                "-".to_owned()
            } else {
                log_field(operation)
            };
            tracing::warn!("unhandled method=POST path=/graphql/v2 operation={shown}");
            (StatusCode::NOT_FOUND, None, Vec::new())
        }
    }
}

async fn unhandled(request: Request) -> StatusCode {
    tracing::warn!(
        "unhandled method={} path={} operation=-",
        log_field(request.method().as_str()),
        log_field(request.uri().path())
    );
    StatusCode::NOT_FOUND
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
