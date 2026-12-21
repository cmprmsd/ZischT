//! Keeps a chat request within the model's context window.
//!
//! Token counts are estimated, not measured: one token per three characters,
//! against a budget of 80 % of the window, leaving room for the answer and for
//! the estimate's error.

use super::history::is_summary_message;
use crate::provider::{specs_chars, ChatMessage, Role, ToolSpec};

/// What replaces a tool output removed to save space.
pub const OUTPUT_REMOVED: &str = "[output removed to save space]";

/// Characters per estimated token; `usage` estimates with it too.
pub const CHARS_PER_TOKEN: usize = 3;
/// Share of the context window, in percent, a request may fill.
const BUDGET_PERCENT: u64 = 80;
/// Estimated tokens of one image. Providers count images by their size in
/// pixels, not their bytes; this is about a high-detail 1024x1024 image.
pub const IMAGE_TOKENS: u64 = 1_000;
/// Tool outputs among this many last messages are always kept.
const KEPT_RECENT: usize = 4;

/// The context window a request is budgeted against: the model's
/// configured window, lowered to the request's
/// `base_model_context_window_limit` when that is set (0 means the model's
/// own). Every share of the window (rules, MCP tools, the messages, the
/// usage the terminal shows) is taken from this one value.
pub fn context_window(configured: u32, request_limit: u32) -> u32 {
    if request_limit == 0 {
        configured
    } else {
        configured.min(request_limit)
    }
}

/// Estimated tokens of tool specs, measured on their serialised form.
pub fn spec_tokens(specs: &[ToolSpec]) -> u32 {
    u32::try_from(specs_chars(specs).div_ceil(CHARS_PER_TOKEN)).unwrap_or(u32::MAX)
}

/// How many messages from the start of `messages` would have to go for
/// the rest to fit (whole turns, a summary among them like any turn; tool
/// outputs only shortened do not count): what a new summary would replace.
/// Err when even the minimum does not fit.
pub fn dropped(messages: &[ChatMessage], context_window: u32) -> Result<usize, TooLarge> {
    let mut fitted = messages.to_vec();
    fit_turns(&mut fitted, context_window, false)?;
    Ok(messages.len() - fitted.len())
}

/// The budget of a model with `context_window` tokens, in characters by
/// the same estimate `fit` uses.
pub fn budget_chars(context_window: u32) -> usize {
    let tokens = u64::from(context_window) * BUDGET_PERCENT / 100;
    usize::try_from(tokens)
        .unwrap_or(usize::MAX)
        .saturating_mul(CHARS_PER_TOKEN)
}

/// Even the system message and the last user turn exceed the budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLarge;

/// Shrinks `messages` in place to fit; Err when even the minimum does not fit.
///
/// First the oldest tool outputs outside the last four messages are replaced
/// by a short note, then whole user turns (a user message and everything up
/// to the next one) are dropped from the start, so a tool call never loses its
/// result. The system message and the last user turn are never touched. A
/// summary at the start stays while it fits beside the newest turn: the
/// turns after it go first. When it cannot stay, it goes first, before any
/// real turn, so the request keeps every recent turn that fits without it.
pub fn fit(messages: &mut Vec<ChatMessage>, context_window: u32) -> Result<(), TooLarge> {
    let mut pinned = messages.clone();
    fit_turns(&mut pinned, context_window, true)?;
    if starts_with_summary(messages) && !starts_with_summary(&pinned) {
        return fit_turns(messages, context_window, false);
    }
    *messages = pinned;
    Ok(())
}

/// True when the first message after the system message is a summary.
fn starts_with_summary(messages: &[ChatMessage]) -> bool {
    messages
        .iter()
        .find(|message| message.role != Role::System)
        .is_some_and(is_summary_message)
}

/// `fit`, with the summary at the start kept while other turns can go
/// (`pin_summary`) or dropped like any turn.
fn fit_turns(
    messages: &mut Vec<ChatMessage>,
    context_window: u32,
    pin_summary: bool,
) -> Result<(), TooLarge> {
    let budget = u64::from(context_window) * BUDGET_PERCENT / 100;
    let mut total: u64 = messages.iter().map(estimate).sum();

    while total > budget {
        let Some(index) = oldest_removable_output(messages) else {
            break;
        };
        let message = &mut messages[index];
        total -= estimate(message);
        message.content = OUTPUT_REMOVED.to_owned();
        total += estimate(message);
    }

    // The start of the turn after `index`: the next user message.
    let next_turn = |messages: &[ChatMessage], index: usize| {
        messages[index + 1..]
            .iter()
            .position(|message| message.role == Role::User)
            .map(|offset| index + 1 + offset)
    };
    while total > budget {
        let mut start = messages
            .iter()
            .position(|message| message.role != Role::System)
            .ok_or(TooLarge)?;
        if pin_summary && is_summary_message(&messages[start]) {
            // The turn after the summary, unless it is the last one.
            if let Some(after) = next_turn(messages, start)
                .filter(|&after| next_turn(messages, after).is_some())
            {
                start = after;
            }
        }
        // The turn ends at the next user message; none means it is the last turn.
        let end = next_turn(messages, start).ok_or(TooLarge)?;
        total -= messages
            .drain(start..end)
            .map(|m| estimate(&m))
            .sum::<u64>();
    }
    Ok(())
}

/// The first tool message, outside the last few, whose content is longer
/// than the note that would replace it.
fn oldest_removable_output(messages: &[ChatMessage]) -> Option<usize> {
    let limit = messages.len().saturating_sub(KEPT_RECENT);
    messages[..limit].iter().position(|message| {
        message.role == Role::Tool && message.content.chars().count() > OUTPUT_REMOVED.len()
    })
}

/// Estimated tokens of one message: its text, its tool calls and its images.
pub fn estimate(message: &ChatMessage) -> u64 {
    let chars = message.content.chars().count()
        + message
            .tool_calls
            .iter()
            .map(|call| call.id.len() + call.name.len() + call.arguments.chars().count())
            .sum::<usize>();
    chars.div_ceil(CHARS_PER_TOKEN) as u64 + message.images.len() as u64 * IMAGE_TOKENS
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
