//! `POST /api/v1/agent/conversations/{id}/rename`: the terminal renames a
//! conversation (`/rename-conversation`, or the conversation list) and
//! shows the title it gets back (`app/src/ai/conversation_rename.rs`); an
//! error shows a toast and reverts the title. Request and response are
//! `{"title"}` (`app/src/server/server_api/ai.rs`,
//! `RenameConversationRequest` / `RenameConversationResponse`). The
//! terminal keeps the title; the server stores nothing and calls no model.

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

/// The longest title taken, in characters.
pub const TITLE_CHARS: usize = 200;

#[derive(Deserialize)]
struct Body {
    title: String,
}

pub async fn handler(body: Bytes) -> Response {
    let Ok(body) = serde_json::from_slice::<Body>(&body) else {
        tracing::warn!("rename_refused reason=bad_request");
        return StatusCode::BAD_REQUEST.into_response();
    };
    match title(&body.title) {
        Some(title) => {
            tracing::info!("conversation_renamed title_chars={}", title.chars().count());
            Json(json!({"title": title})).into_response()
        }
        None => {
            tracing::warn!("rename_refused reason=empty_or_too_long");
            StatusCode::BAD_REQUEST.into_response()
        }
    }
}

/// The first non-empty line, trimmed, without control characters; `None`
/// when there is none or it is longer than [`TITLE_CHARS`] characters.
fn title(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line: String = line
        .chars()
        .filter(|c| !c.is_control() && !super::is_hidden_format(*c))
        .collect();
    let line = line.trim();
    (!line.is_empty() && line.chars().count() <= TITLE_CHARS).then(|| line.to_owned())
}
