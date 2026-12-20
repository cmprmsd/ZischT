//! Token usage: what each provider call cost, and the conversation's usage
//! as the terminal shows it (the context ring in the input footer and the
//! token rows of the usage footer, both from `StreamFinished`).
//!
//! The server keeps no state, so the conversation's running total rides in
//! the root task's `server_data`, which the terminal keeps and sends back.

use warp_multi_agent_api::Request;

use crate::provider::{ChatMessage, ChatRequest, ToolCallRequest};

/// Characters per token when the provider reports no usage.
pub const CHARS_PER_TOKEN: usize = 4;
/// Estimated tokens of one image (as `budget` counts it).
const IMAGE_TOKENS: u64 = 1_000;
/// Prefix of the root task's `server_data` holding the conversation's token
/// total so far; the number follows.
pub const TOKENS_DATA: &str = "warp-local-server:tokens=";
/// The usage category the terminal labels as the agent's own.
pub const PRIMARY_AGENT: &str = "primary_agent";

/// The tokens of one provider call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

impl CallUsage {
    pub fn total(&self) -> u64 {
        u64::from(self.prompt_tokens) + u64::from(self.completion_tokens)
    }
}

/// The usage of one conversation after a turn, for `finished`.
#[derive(Clone, Debug, PartialEq)]
pub struct ConversationUsage {
    /// `<provider name>/<model id>`, the key of the token rows.
    pub model_id: String,
    /// The window the turn was budgeted against (`budget::context_window`).
    pub context_window: u32,
    /// Tokens the conversation now takes in the window: the last call's
    /// prompt and answer, or after a summary the estimate of what is left.
    pub context_tokens: u64,
    /// Prompt tokens of the turn's last call.
    pub input_tokens: u32,
    /// Tokens of every call of the conversation so far.
    pub total_tokens: u64,
    /// The turn summarised the conversation.
    pub summarized: bool,
}

impl ConversationUsage {
    /// The used share of the window, 0 to 1, as the terminal's
    /// `context_window_usage` wants it.
    pub fn fraction(&self) -> f32 {
        if self.context_window == 0 {
            return 0.0;
        }
        (self.context_tokens as f64 / f64::from(self.context_window)).clamp(0.0, 1.0) as f32
    }
}

/// Estimated tokens of `chars` characters.
pub fn estimate_tokens(chars: usize) -> u64 {
    chars.div_ceil(CHARS_PER_TOKEN) as u64
}

/// Estimated tokens of one chat message: its text, its calls, its images.
pub fn estimate_message(message: &ChatMessage) -> u64 {
    estimate_tokens(message.content.chars().count() + calls_chars(&message.tool_calls))
        + message.images.len() as u64 * IMAGE_TOKENS
}

/// Estimated prompt tokens of `request`: its messages and its tool specs.
pub fn estimate_prompt(request: &ChatRequest) -> u64 {
    let specs: usize = request
        .tools
        .iter()
        .map(|tool| {
            tool.name.len() + tool.description.chars().count() + tool.parameters.to_string().len()
        })
        .sum();
    request.messages.iter().map(estimate_message).sum::<u64>() + estimate_tokens(specs)
}

/// Estimated usage of a call whose provider reported none.
pub fn estimate_call(request: &ChatRequest, text: &str, calls: &[ToolCallRequest]) -> CallUsage {
    CallUsage {
        prompt_tokens: saturate(estimate_prompt(request)),
        completion_tokens: saturate(estimate_tokens(text.chars().count() + calls_chars(calls))),
    }
}

fn calls_chars(calls: &[ToolCallRequest]) -> usize {
    calls
        .iter()
        .map(|call| call.id.len() + call.name.len() + call.arguments.chars().count())
        .sum()
}

pub fn saturate(tokens: u64) -> u32 {
    u32::try_from(tokens).unwrap_or(u32::MAX)
}

/// The conversation's token total before this request, from the root
/// task's `server_data`; 0 when there is none.
pub fn previous_total(request: &Request, root_task_id: &str) -> u64 {
    request
        .task_context
        .as_ref()
        .and_then(|context| context.tasks.iter().find(|task| task.id == root_task_id))
        .and_then(|task| task.server_data.strip_prefix(TOKENS_DATA))
        .and_then(|number| number.trim().parse().ok())
        .unwrap_or(0)
}

/// The root task's `server_data` for a conversation total of `total` tokens.
pub fn server_data(total: u64) -> String {
    format!("{TOKENS_DATA}{total}")
}

/// What a turn's provider calls added up to.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    /// Tokens of every call of the turn.
    pub tokens: u64,
    /// The last main-model call (not a summary).
    pub last: Option<CallUsage>,
}

impl Tally {
    /// Records a call of the model answering the turn.
    pub fn answer(&mut self, call: CallUsage) {
        self.tokens += call.total();
        self.last = Some(call);
    }

    /// Records a summarisation call: it counts toward the total but says
    /// nothing about what the conversation takes in the window.
    pub fn summary(&mut self, call: CallUsage) {
        self.tokens += call.total();
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
