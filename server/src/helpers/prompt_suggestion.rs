//! `POST /ai/generate_am_query_suggestions`: after a failed command, a
//! prompt the terminal offers in a banner under the block; the user sends it
//! to the agent with the banner's button or key (it is never sent by
//! itself). Only a `simple` suggestion is ever given: a `coding` one would
//! start the passive code diff, which this server does not do.
//!
//! Request (`app/src/ai/predict/generate_am_query_suggestions/api/request.rs`):
//! `{context_messages: [JSON string {command, output, exit_code, pwd}],
//! system_context?, exit_code}`. Response (`.../api/response.rs`):
//! `{id, suggestion: null | {"simple": {query, should_plan_task}}}`.
//!
//! The terminal asks after every command, successful or not; to keep the
//! cost down only a failed command (exit code not 0) goes to the model.

use axum::body::Bytes;
use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    complete, data, dropped, enabled, is_none_answer, one_line, prompt, tail, unwrap_answer,
};
use crate::http::AppState;

const KIND: &str = "prompt_suggestion";
const DEFAULT_PROMPT: &str = include_str!("../../prompts/helpers/prompt_suggestion.md");
/// The end of the command's output sent to the model, in characters.
pub const OUTPUT_CHARS: usize = 2_000;
/// The longest command line sent to the model, in characters.
pub const INPUT_CHARS: usize = 1_000;
/// The longest suggested prompt, in characters.
pub const QUERY_CHARS: usize = 200;
/// The longest the answer may be, in tokens.
const MAX_TOKENS: u32 = 80;

#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    context_messages: Vec<String>,
    #[serde(default)]
    exit_code: i32,
}

#[derive(Deserialize)]
struct Block {
    #[serde(default)]
    command: String,
    #[serde(default)]
    output: String,
}

fn none() -> Json<Value> {
    Json(json!({"id": "", "suggestion": null}))
}

pub async fn handler(State(state): State<AppState>, body: Bytes) -> Json<Value> {
    // Sent after every command, unasked: only with `[helpers] automatic`.
    if !enabled(&state) || !state.live.config().helpers.automatic {
        return none();
    }
    let Ok(body) = serde_json::from_slice::<Body>(&body) else {
        super::bad_request(KIND);
        return none();
    };
    if body.exit_code == 0 {
        return none();
    }
    let Some(block) = body
        .context_messages
        .last()
        .and_then(|message| serde_json::from_str::<Block>(message).ok())
        .filter(|block| !super::not_a_user_command(&block.command))
    else {
        return none();
    };
    let material = format!(
        "$ {} (exit code {})\n{}",
        one_line(&block.command, INPUT_CHARS),
        body.exit_code,
        tail(block.output.trim_end(), OUTPUT_CHARS)
    );
    let user = format!(
        "{}\nAnswer with the request only, or NONE.",
        data(
            "The command that failed and the end of its output.",
            &material
        )
    );
    let system = prompt(&state, KIND, DEFAULT_PROMPT);
    let Some(text) = complete(&state, KIND, &system, &user, MAX_TOKENS).await else {
        return none();
    };
    let query = unwrap_answer(&text);
    if is_none_answer(&query) {
        return none();
    }
    if query.chars().any(super::is_unsafe) || query.chars().count() > QUERY_CHARS {
        dropped(KIND, "not_one_line");
        return none();
    }
    Json(json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "suggestion": {"simple": {"query": query, "should_plan_task": false}},
    }))
}
