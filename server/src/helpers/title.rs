//! The conversation title. After the first answer of a conversation, the
//! turn asks the model for a short title and sends it as the turn's
//! `update_task_description` (`response.proto` `UpdateTaskDescription`;
//! the terminal shows the task description before the first query,
//! `app/src/ai/agent/conversation.rs`). It waits at most [`WAIT`]: the
//! stream ends with `finished`, so a later title could not be sent.

use std::time::Duration;

use super::{complete, data, head, title_line};
use crate::http::AppState;

const KIND: &str = "title";
const DEFAULT_PROMPT: &str = include_str!("../../prompts/helpers/title.md");
/// The start of the first query and of the first answer sent, in characters.
pub const INPUT_CHARS: usize = 2_000;
/// The longest title, in characters.
pub const TITLE_CHARS: usize = 60;
/// The longest the turn waits for the title before `finished`.
pub const WAIT: Duration = Duration::from_secs(2);
/// The longest the answer may be, in tokens.
const MAX_TOKENS: u32 = 30;

/// A title for the conversation of `query` and the start of its `answer`,
/// if the helper gives a valid one within [`WAIT`].
pub async fn within(state: &AppState, query: &str, answer: &str) -> Option<String> {
    // An empty answer is a first turn that ended in a tool call: the
    // terminal acts on it after `finished`, which is not held for a title.
    if !super::enabled(state) || query.trim().is_empty() || answer.trim().is_empty() {
        return None;
    }
    let user = format!(
        "{}\n{}\nAnswer with the title only.",
        data(
            "The user's first message.",
            &head(query.trim(), INPUT_CHARS)
        ),
        data(
            "The start of the agent's answer.",
            &head(answer.trim(), INPUT_CHARS)
        ),
    );
    let system = super::prompt(state, KIND, DEFAULT_PROMPT);
    let call = complete(state, KIND, &system, &user, MAX_TOKENS);
    let Ok(text) = tokio::time::timeout(WAIT, call).await else {
        tracing::debug!("helper_late kind={KIND}");
        return None;
    };
    let title = title_line(&text?, TITLE_CHARS);
    if title.is_none() {
        super::dropped(KIND, "empty_or_too_long");
    }
    title
}
