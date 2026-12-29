//! `POST /ai/generate_input_suggestions`: the next command, shown by the
//! terminal as grey ghost text in the empty input, which the user accepts
//! with the autosuggestion key (it is never run by itself).
//!
//! Request (`app/src/ai/predict/generate_ai_input_suggestions/api/request.rs`):
//! `context_messages` (JSON strings of `{input, output, context: {pwd,
//! git_branch, exit_code}}`, the last finished blocks, oldest first),
//! `history_context`, `system_context` (JSON string `{os: {category,
//! distribution}, shell_name}`), `rejected_suggestions`, `prefix`,
//! `block_context`, `previous_result`. Response (`.../api/response.rs`):
//! `{commands, ai_queries, most_likely_action}`, all required; only
//! `most_likely_action` is read.

use axum::body::Bytes;
use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{command, complete, data, dropped, enabled, one_line, prompt, tail};
use crate::http::AppState;

const KIND: &str = "next_command";
const DEFAULT_PROMPT: &str = include_str!("../../prompts/helpers/next_command.md");
/// The newest blocks sent to the model.
pub const BLOCKS: usize = 5;
/// The end of each block's output sent to the model, in characters.
pub const OUTPUT_CHARS: usize = 2_000;
/// The longest command line of a block sent to the model, in characters.
pub const INPUT_CHARS: usize = 1_000;
/// The longest the answer may be, in tokens.
const MAX_TOKENS: u32 = 100;

#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    context_messages: Vec<String>,
    #[serde(default)]
    system_context: Option<String>,
    #[serde(default)]
    prefix: Option<String>,
}

#[derive(Deserialize)]
struct Block {
    #[serde(default)]
    input: String,
    #[serde(default)]
    output: String,
    #[serde(default)]
    context: Option<BlockContext>,
}

#[derive(Deserialize)]
struct BlockContext {
    #[serde(default)]
    exit_code: Option<i64>,
}

#[derive(Deserialize)]
struct SystemContext {
    #[serde(default)]
    shell_name: Option<String>,
    #[serde(default)]
    os: Option<OsContext>,
}

#[derive(Deserialize)]
struct OsContext {
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    distribution: Option<String>,
}

fn answer(command: &str) -> Json<Value> {
    Json(json!({"commands": [], "ai_queries": [], "most_likely_action": command}))
}

pub async fn handler(State(state): State<AppState>, body: Bytes) -> Json<Value> {
    // Sent after every command, unasked: only with `[helpers] automatic`.
    if !enabled(&state) || !state.live.config().helpers.automatic {
        return answer("");
    }
    let Ok(body) = serde_json::from_slice::<Body>(&body) else {
        super::bad_request(KIND);
        return answer("");
    };
    let Some(user) = user_message(&body) else {
        return answer("");
    };
    let system = prompt(&state, KIND, DEFAULT_PROMPT);
    let Some(text) = complete(&state, KIND, &system, &user, MAX_TOKENS).await else {
        return answer("");
    };
    let Some(command) = command(&text) else {
        dropped(KIND, "not_one_command");
        return answer("");
    };
    // With a prefix (typed text) the suggestion must continue it; the
    // terminal drops it otherwise.
    if let Some(prefix) = body.prefix.as_deref().filter(|p| !p.is_empty()) {
        if !command.starts_with(prefix) {
            dropped(KIND, "prefix");
            return answer("");
        }
    }
    answer(&command)
}

/// The material for the model: the shell, then the newest [`BLOCKS`]
/// blocks, each with its command, exit code and the end of its output;
/// `None` when there is no block.
fn user_message(body: &Body) -> Option<String> {
    let blocks: Vec<Block> = body
        .context_messages
        .iter()
        .filter_map(|message| serde_json::from_str::<Block>(message).ok())
        .filter(|block| !super::not_a_user_command(&block.input))
        .collect();
    let newest = &blocks[blocks.len().saturating_sub(BLOCKS)..];
    if newest.is_empty() {
        return None;
    }
    let material = newest
        .iter()
        .map(|block| {
            let exit = block
                .context
                .as_ref()
                .and_then(|context| context.exit_code)
                .map_or_else(String::new, |code| format!(" (exit code {code})"));
            format!(
                "$ {}{exit}\n{}",
                one_line(&block.input, INPUT_CHARS),
                tail(block.output.trim_end(), OUTPUT_CHARS)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut message = String::new();
    if let Some(shell) = body
        .system_context
        .as_deref()
        .and_then(|text| serde_json::from_str::<SystemContext>(text).ok())
    {
        let name = shell.shell_name.as_deref().map(|name| one_line(name, 40));
        let os = shell
            .os
            .and_then(|os| os.distribution.or(os.category))
            .map(|os| one_line(&os, 40));
        match (name, os) {
            (Some(name), Some(os)) => message.push_str(&format!("Shell: {name} on {os}.\n")),
            (Some(name), None) => message.push_str(&format!("Shell: {name}.\n")),
            (None, Some(os)) => message.push_str(&format!("System: {os}.\n")),
            (None, None) => {}
        }
    }
    message.push_str(&data("The user's last commands, oldest first.", &material));
    message.push_str("\nAnswer with the next command only, or NONE.");
    Some(message)
}
