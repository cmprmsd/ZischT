//! HTTP router: authentication, path normalisation and endpoint dispatch.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use subtle::ConstantTimeEq;
use tower::ServiceExt;

use crate::config::Config;
use crate::provider::Providers;
use crate::{agent, graphql, helpers};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub providers: Arc<Providers>,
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

fn routes(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/graphql/v2", post(graphql_handler))
        .route("/ai/generate_input_suggestions", post(helpers::generate_input_suggestions))
        .route("/ai/generate_am_query_suggestions", post(helpers::generate_am_query_suggestions))
        .route("/ai/multi-agent", post(agent::multi_agent))
        .route("/ai/passive-suggestions", post(agent::passive_suggestions))
        .fallback(unhandled)
        // A known path with another method is as unknown as any other request.
        .method_not_allowed_fallback(unhandled)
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

async fn authenticate(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if request.uri().path() == "/healthz" {
        return next.run(request).await;
    }
    if let Some(expected) = &state.config.token {
        let presented = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or("");
        if !bool::from(presented.as_bytes().ct_eq(expected.as_bytes())) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    next.run(request).await
}

async fn graphql_handler(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let from_body = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value.get("operationName")?.as_str().map(str::to_owned));
    let operation = from_body.or_else(|| query.get("op").cloned()).unwrap_or_default();
    match graphql::graphql_answer(&state.config, &operation) {
        Some(answer) => Json(answer).into_response(),
        None => {
            let shown = if operation.is_empty() { "-" } else { operation.as_str() };
            tracing::warn!("unhandled method=POST path=/graphql/v2 operation={shown}");
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

async fn unhandled(request: Request) -> StatusCode {
    tracing::warn!(
        "unhandled method={} path={} operation=-",
        request.method(),
        request.uri().path()
    );
    StatusCode::NOT_FOUND
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
