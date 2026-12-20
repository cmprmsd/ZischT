//! HTTP router: authentication, path normalisation and endpoint dispatch.

use std::collections::HashMap;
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

use crate::config::Config;
use crate::drive::ops::OpError;
use crate::drive::DriveStore;
use crate::provider::Providers;
use crate::{agent, drive, graphql, helpers};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub providers: Arc<Providers>,
    pub drive: DriveStore,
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
/// The body type of the agent endpoints.
const PROTOBUF: &str = "application/x-protobuf";
/// Paths whose body must be protobuf.
const AGENT_PATHS: [&str; 2] = ["/ai/multi-agent", "/ai/passive-suggestions"];

fn routes(state: AppState) -> Router {
    let agent_limit = DefaultBodyLimit::max(AGENT_BODY_BYTES);
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/graphql/v2", post(graphql_handler).layer(DefaultBodyLimit::max(GRAPHQL_BODY_BYTES)))
        .route("/ai/generate_input_suggestions", post(helpers::generate_input_suggestions))
        .route("/ai/generate_am_query_suggestions", post(helpers::generate_am_query_suggestions))
        .route("/ai/multi-agent", post(agent::multi_agent).layer(agent_limit))
        .route("/ai/passive-suggestions", post(agent::passive_suggestions).layer(agent_limit))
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
async fn authenticate(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path == "/healthz" {
        return next.run(request).await;
    }
    let headers = request.headers();
    if headers.contains_key(header::ORIGIN) || headers.contains_key("sec-fetch-site") {
        tracing::warn!("rejected: browser request path={}", log_field(path));
        return StatusCode::FORBIDDEN.into_response();
    }
    match &state.config.token {
        None => {
            if !host_is_loopback(headers) {
                tracing::warn!("rejected: Host is not a loopback name path={}", log_field(path));
                return StatusCode::FORBIDDEN.into_response();
            }
        }
        Some(expected) => {
            let presented = headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .unwrap_or("");
            if !bool::from(presented.as_bytes().ct_eq(expected.as_bytes())) {
                if TOKEN_REJECTIONS.due(Instant::now()) {
                    tracing::warn!("rejected: bad or missing token (reported at most once a minute)");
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
        let mut last = self.last.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
static TOKEN_REJECTIONS: Throttle = Throttle::new(Duration::from_secs(60));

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

/// Drive operations first, then the canned answers, else 404. The variables are
/// handed to the Drive module unread; they are never logged.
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
    let operation = from_body.or_else(|| query.get("op").cloned()).unwrap_or_default();
    let variables = parsed
        .as_mut()
        .and_then(|value| value.get_mut("variables"))
        .map(serde_json::Value::take)
        .unwrap_or(serde_json::Value::Null);
    if let Some(result) = drive::ops::handle(&state.drive, &operation, &variables).await {
        return match result {
            Ok(answer) => Json(answer).into_response(),
            Err(OpError::BadVariables(reason)) => {
                tracing::warn!("drive_bad_request op={} reason={}", log_field(&operation), log_field(&reason));
                StatusCode::BAD_REQUEST.into_response()
            }
            Err(OpError::Storage(_)) => {
                tracing::warn!("drive_failed op={}", log_field(&operation));
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        };
    }
    match graphql::graphql_answer(&state.config, &operation) {
        Some(answer) => Json(answer).into_response(),
        None => {
            let shown = if operation.is_empty() { "-".to_owned() } else { log_field(&operation) };
            tracing::warn!("unhandled method=POST path=/graphql/v2 operation={shown}");
            StatusCode::NOT_FOUND.into_response()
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
