//! `POST /ai/generate_code_review_content`: a commit message, or a pull
//! request's title or description, from a diff.
//!
//! Request (`app/src/ai/generate_code_review_content/api.rs`):
//! `{output_type: "commit_message" | "pr_title" | "pr_description", diff,
//! branch_name?, commit_messages?}`; response `{content}`. The commit
//! message goes into the commit dialog's editor for the user to edit and
//! confirm (`app/src/code_review/git_dialog/commit.rs`); the PR title and
//! description go to `gh pr create` when the user creates the PR
//! (`app/src/code_review/git_actions.rs`). An empty `content` makes the
//! terminal fall back to manual entry (commit) or `gh pr create --fill`
//! (PR) with a log line and no error shown, so it is the neutral answer.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    complete, data, dropped, enabled, head, one_line, printable, title_line, unwrap_answer,
};
use crate::http::AppState;

/// The longest diff sent to the model (the terminal already cuts it to
/// 16 000 characters, `app/src/util/git.rs`).
pub const DIFF_CHARS: usize = 24_000;
/// The newest commit messages sent for a PR.
pub const COMMIT_MESSAGES: usize = 20;
/// The longest commit message line sent for a PR, in characters.
pub const COMMIT_MESSAGE_CHARS: usize = 200;
/// The longest branch name sent, in characters.
pub const BRANCH_CHARS: usize = 200;
/// The longest commit message returned, in characters.
pub const MESSAGE_RESULT_CHARS: usize = 4_000;
/// The longest PR title returned, in characters.
pub const TITLE_RESULT_CHARS: usize = 200;
/// The longest PR description returned, in characters.
pub const DESCRIPTION_RESULT_CHARS: usize = 8_000;

#[derive(Clone, Copy)]
enum Output {
    CommitMessage,
    PrTitle,
    PrDescription,
}

impl Output {
    fn parse(name: &str) -> Option<Output> {
        match name {
            "commit_message" => Some(Output::CommitMessage),
            "pr_title" => Some(Output::PrTitle),
            "pr_description" => Some(Output::PrDescription),
            _ => None,
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Output::CommitMessage => "commit_message",
            Output::PrTitle => "pr_title",
            Output::PrDescription => "pr_description",
        }
    }

    fn default_prompt(self) -> &'static str {
        match self {
            Output::CommitMessage => include_str!("../../prompts/helpers/commit_message.md"),
            Output::PrTitle => include_str!("../../prompts/helpers/pr_title.md"),
            Output::PrDescription => include_str!("../../prompts/helpers/pr_description.md"),
        }
    }

    fn max_tokens(self) -> u32 {
        match self {
            Output::CommitMessage => 400,
            Output::PrTitle => 60,
            Output::PrDescription => 1_200,
        }
    }
}

#[derive(Deserialize)]
struct Body {
    output_type: String,
    #[serde(default)]
    diff: String,
    #[serde(default)]
    branch_name: String,
    #[serde(default)]
    commit_messages: Vec<String>,
}

fn content(text: &str) -> Json<Value> {
    Json(json!({"content": text}))
}

pub async fn handler(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Json<Value> {
    // A body over the route's limit gets the neutral answer, not a 413
    // the terminal would show as an error; the log says so, by kind only.
    let body = match body {
        Ok(body) => body,
        Err(rejection) => {
            tracing::warn!(
                "helper_failed kind=code_review reason=body_too_large status={}",
                rejection.status().as_u16()
            );
            return content("");
        }
    };
    if !enabled(&state) {
        return content("");
    }
    let Some((body, output)) = serde_json::from_slice::<Body>(&body)
        .ok()
        .and_then(|body| Output::parse(&body.output_type).map(|output| (body, output)))
    else {
        super::bad_request("code_review");
        return content("");
    };
    let kind = output.kind();
    // The terminal publishes PR text with `gh pr create` without showing
    // it: only with `[helpers] pr_text`.
    if matches!(output, Output::PrTitle | Output::PrDescription)
        && !state.live.config().helpers.pr_text
    {
        return content("");
    }
    if body.diff.trim().is_empty() {
        return content("");
    }
    let mut user = String::new();
    let branch = one_line(&body.branch_name, BRANCH_CHARS);
    if !branch.is_empty() {
        user.push_str(&data("The branch.", &branch));
        user.push('\n');
    }
    if !body.commit_messages.is_empty() {
        let newest =
            &body.commit_messages[body.commit_messages.len().saturating_sub(COMMIT_MESSAGES)..];
        let lines: Vec<String> = newest
            .iter()
            .map(|m| one_line(m, COMMIT_MESSAGE_CHARS))
            .collect();
        user.push_str(&data("The branch's commit messages.", &lines.join("\n")));
        user.push('\n');
    }
    let diff_chars = body.diff.chars().count();
    if diff_chars > DIFF_CHARS || body.commit_messages.len() > COMMIT_MESSAGES {
        tracing::info!(
            "helper_input_cut kind={kind} diff_chars={diff_chars} commit_messages={}",
            body.commit_messages.len()
        );
    }
    user.push_str(&data("The diff.", &head(&body.diff, DIFF_CHARS)));
    let system = super::prompt(&state, kind, output.default_prompt());
    let Some(text) = complete(&state, kind, &system, &user, output.max_tokens()).await else {
        return content("");
    };
    let result = match output {
        Output::PrTitle => title_line(&text, TITLE_RESULT_CHARS),
        Output::CommitMessage => multi_line(&text, MESSAGE_RESULT_CHARS),
        Output::PrDescription => multi_line(&text, DESCRIPTION_RESULT_CHARS),
    };
    match result {
        Some(result) => content(&result),
        None => {
            dropped(kind, "empty_or_too_long");
            content("")
        }
    }
}

/// A multi-line answer: unwrapped, without control characters other than
/// line breaks and tabs, at most `limit` characters; `None` when empty or
/// longer.
fn multi_line(text: &str, limit: usize) -> Option<String> {
    let text = printable(&unwrap_answer(text)).trim().to_owned();
    (!text.is_empty() && text.chars().count() <= limit).then_some(text)
}
