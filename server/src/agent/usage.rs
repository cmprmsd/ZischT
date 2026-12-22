//! Token usage: what each provider call cost, and the conversation's usage
//! as the terminal shows it (the context ring in the input footer and the
//! token rows of the usage footer, both from `StreamFinished`).
//!
//! The server keeps no state, so the conversation's running total rides in
//! the root task's `server_data`, which the terminal keeps and sends back.
//! A fork at an earlier point comes without it; its total is added up from
//! the `RequestMetadata` messages of the turns it kept. The terminal does not
//! send a closed CLI sub-task, so what that used rides in the
//! `server_message_data` of the message that closed it.
//! It counts the calls that answer the user and the summaries; the one-shot
//! helpers (titles, suggestions) are not part of it.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use warp_multi_agent_api::message::tool_call::{subagent, Tool};
use warp_multi_agent_api::message::tool_call_result::Result as ToolResult;
use warp_multi_agent_api::message::Message as Payload;
use warp_multi_agent_api::{inference_usage, InferenceUsage, Message, Request, Task};

use super::budget::{self, CHARS_PER_TOKEN};
use super::history::SERVER_NOTICE;
use crate::cost::{Cost, ModelPrices, TokenSplit};
pub use crate::provider::CallUsage;
use crate::provider::{specs_chars, ChatMessage, ChatRequest, ToolCallRequest};
/// Prefix of the root task's `server_data` holding the conversation's
/// totals; a [`StoredTotals`] in JSON follows.
pub const USAGE_DATA: &str = "zischt-server:usage2=";
/// The prefix up to version 0.6: the token total alone follows.
pub const TOKENS_DATA: &str = "zischt-server:tokens=";
/// Prefix of the `server_message_data` of the message that closes a CLI
/// sub-task, holding what the sub-task used; a [`StoredTotals`] in JSON follows.
pub const CLOSED_USAGE_DATA: &str = "zischt-server:closed_usage=";
/// The most models counted separately in a conversation; the tokens of
/// further ones go to the row [`OTHER_MODELS`].
pub const MAX_MODEL_ROWS: usize = 16;
/// The rows without a model of their own. A model id always has a "/".
pub const OTHER_MODELS: &str = "other models";
pub const EARLIER_USAGE: &str = "earlier usage";
/// The usage category the terminal labels as the agent's own.
pub const PRIMARY_AGENT: &str = "primary_agent";

/// What calls of one model added up to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelUsage {
    /// `<provider name>/<model id>`.
    pub model_id: String,
    pub tokens: TokenSplit,
    /// The estimated cost; `None` when the model had no prices (unknown,
    /// not zero).
    pub cost: Option<Cost>,
}

/// What a conversation has used so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Tokens of every call. More than the rows hold when a part was
    /// counted by an older server, which kept only this number.
    pub tokens: u64,
    /// One row per model, and one more for a model's calls made while it
    /// had no prices if it has them now (or the other way round).
    pub models: Vec<ModelUsage>,
}

/// [`Totals`] as `server_data` holds them.
#[derive(Serialize, Deserialize)]
struct StoredTotals {
    t: u64,
    m: Vec<StoredModel>,
}

/// Model id; input, output, cache read, cache write and one-hour cache
/// write tokens; the cost of input, output, cache reads and cache writes in
/// micro-dollars (null without prices).
#[derive(Serialize, Deserialize)]
struct StoredModel(String, [u64; 5], Option<[u64; 4]>);

impl Totals {
    /// Adds what a request used.
    pub fn add(&mut self, used: &ModelUsage) {
        if used.tokens.total() == 0 {
            return;
        }
        self.tokens = self.tokens.saturating_add(used.tokens.total());
        self.add_row(used);
    }

    fn add_row(&mut self, used: &ModelUsage) {
        let same = |row: &ModelUsage, id: &str| {
            row.model_id == id && row.cost.is_some() == used.cost.is_some()
        };
        let mut id = used.model_id.as_str();
        if !self.models.iter().any(|row| same(row, id)) && self.models.len() >= MAX_MODEL_ROWS {
            id = OTHER_MODELS;
        }
        match self.models.iter_mut().find(|row| same(row, id)) {
            Some(row) => {
                row.tokens.add(&used.tokens);
                if let (Some(sum), Some(cost)) = (&mut row.cost, &used.cost) {
                    sum.add(cost);
                }
            }
            None => self.models.push(ModelUsage {
                model_id: id.to_owned(),
                ..used.clone()
            }),
        }
    }

    /// Tokens an older server counted without saying what they were.
    pub fn earlier_tokens(&self) -> u64 {
        let known = self
            .models
            .iter()
            .fold(0u64, |sum, row| sum.saturating_add(row.tokens.total()));
        self.tokens.saturating_sub(known)
    }

    /// Adds what a part of the conversation used, its unsplit tokens included.
    fn add_totals(&mut self, part: &Totals) {
        self.tokens = self.tokens.saturating_add(part.tokens);
        for row in &part.models {
            self.add_row(row);
        }
    }

    /// The root task's `server_data` for these totals.
    pub fn server_data(&self) -> String {
        format!("{USAGE_DATA}{}", self.json())
    }

    fn json(&self) -> String {
        let stored = StoredTotals {
            t: self.tokens,
            m: self
                .models
                .iter()
                .map(|row| {
                    let t = &row.tokens;
                    StoredModel(
                        row.model_id.clone(),
                        [
                            t.input,
                            t.output,
                            t.cache_read,
                            t.cache_write,
                            t.cache_write_1h,
                        ],
                        row.cost
                            .map(|c| [c.input, c.output, c.cache_read, c.cache_write]),
                    )
                })
                .collect(),
        };
        serde_json::to_string(&stored).expect("numbers and strings")
    }

    fn from_server_data(data: &str) -> Option<Totals> {
        if let Some(number) = data.strip_prefix(TOKENS_DATA) {
            return Some(Totals {
                tokens: number.trim().parse().ok()?,
                models: Vec::new(),
            });
        }
        Totals::from_json(data.strip_prefix(USAGE_DATA)?)
    }

    fn from_json(json: &str) -> Option<Totals> {
        let stored: StoredTotals = serde_json::from_str(json).ok()?;
        let mut totals = Totals {
            tokens: stored.t,
            models: Vec::new(),
        };
        // Through `add_row`, so the rows stay within their bound.
        for StoredModel(model_id, tokens, cost) in stored.m {
            let [input, output, cache_read, cache_write, cache_write_1h] = tokens;
            totals.add_row(&ModelUsage {
                model_id,
                tokens: TokenSplit {
                    input,
                    output,
                    cache_read,
                    cache_write,
                    cache_write_1h,
                },
                cost: cost.map(|[input, output, cache_read, cache_write]| Cost {
                    input,
                    output,
                    cache_read,
                    cache_write,
                }),
            });
        }
        Some(totals)
    }
}

/// The usage of one conversation after a turn, for `finished`.
#[derive(Clone, Debug, PartialEq)]
pub struct ConversationUsage {
    /// The window the turn was budgeted against (`budget::context_window`).
    pub context_window: u32,
    /// Tokens the conversation now takes in the window: the last call's
    /// prompt and answer, or after a summary the estimate of what is left.
    pub context_tokens: u64,
    /// Prompt tokens of the turn's last call.
    pub input_tokens: u32,
    /// What this request used.
    pub request: ModelUsage,
    /// What the conversation has used, this request included.
    pub totals: Totals,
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

/// Estimated tokens of one chat message: its text, its calls, its images
/// (the budget's estimate).
pub fn estimate_message(message: &ChatMessage) -> u64 {
    budget::estimate(message)
}

/// Estimated prompt tokens of `request`: its messages and its tool specs.
pub fn estimate_prompt(request: &ChatRequest) -> u64 {
    request.messages.iter().map(estimate_message).sum::<u64>()
        + estimate_tokens(specs_chars(&request.tools))
}

/// Estimated usage of a call whose provider reported none.
pub fn estimate_call(request: &ChatRequest, text: &str, calls: &[ToolCallRequest]) -> CallUsage {
    CallUsage {
        prompt_tokens: saturate(estimate_prompt(request)),
        completion_tokens: saturate(estimate_tokens(text.chars().count() + calls_chars(calls))),
        ..Default::default()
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

/// The conversation's totals before this request, from the root task's
/// `server_data`; without any, what the kept requests add up to
/// ([`recorded_totals`]); empty when they cannot be read. The data comes back
/// from the terminal, so the log says only what kind it was and how long.
pub fn previous_totals(request: &Request, root_task_id: &str) -> Totals {
    let Some(context) = &request.task_context else {
        return Totals::default();
    };
    context
        .tasks
        .iter()
        .find(|task| task.id == root_task_id)
        .map(|task| task.server_data.as_str())
        .filter(|data| !data.is_empty())
        .map(|data| {
            Totals::from_server_data(data).unwrap_or_else(|| {
                let kind = if data.starts_with(USAGE_DATA) {
                    "usage2"
                } else if data.starts_with(TOKENS_DATA) {
                    "tokens"
                } else {
                    "unknown"
                };
                tracing::warn!("usage_data_unreadable kind={kind} length={}", data.len());
                Totals::default()
            })
        })
        .unwrap_or_else(|| recorded_totals(&context.tasks))
}

/// What the requests of these tasks used, by their `RequestMetadata`
/// messages (`events::request_metadata`), and by the closing messages of the
/// CLI sub-tasks that are no longer sent ([`closed_usage_data`]).
///
/// An answer without a record (from a server of version 0.6 or older, or
/// stopped by the user) used an unknown amount. So that the total does not
/// pass for complete, the tokens of its text are counted as
/// [`Totals::earlier_tokens`], at least one: tokens without a price.
fn recorded_totals(tasks: &[Task]) -> Totals {
    let mut totals = Totals::default();
    let mut recorded: HashSet<&str> = HashSet::new();
    let mut answered: BTreeMap<&str, u64> = BTreeMap::new();
    let sent: HashSet<&str> = tasks.iter().map(|task| task.id.as_str()).collect();
    // The CLI sub-task each subagent call opened.
    let mut opened: HashMap<&str, &str> = HashMap::new();
    let messages = || tasks.iter().flat_map(|task| &task.messages);
    for message in messages() {
        match &message.message {
            Some(Payload::RequestMetadata(metadata)) => {
                recorded.insert(&message.request_id);
                let categories = metadata
                    .charges
                    .iter()
                    .flat_map(|charges| charges.usage_by_category.values());
                for (model_id, usage) in categories.flat_map(|usage| &usage.byok_inference_usage) {
                    if let Some(used) = recorded_usage(model_id, usage) {
                        totals.add(&used);
                    }
                }
            }
            Some(Payload::AgentOutput(output)) if message.server_message_data != SERVER_NOTICE => {
                *answered.entry(&message.request_id).or_default() +=
                    estimate_tokens(output.text.chars().count());
            }
            Some(Payload::ToolCall(call)) => match &call.tool {
                Some(Tool::Subagent(subagent)) => {
                    if matches!(subagent.metadata, Some(subagent::Metadata::Cli(_))) {
                        opened.insert(&call.tool_call_id, &subagent.task_id);
                    }
                }
                _ => {
                    answered.entry(&message.request_id).or_default();
                }
            },
            _ => {}
        }
    }
    for (request_id, tokens) in answered {
        if !recorded.contains(request_id) {
            totals.tokens = totals.tokens.saturating_add(tokens.max(1));
        }
    }
    for message in messages() {
        // A sub-task that is still sent was counted by its own messages.
        let Some(task_id) = closed_call(message).and_then(|call_id| opened.get(call_id)) else {
            continue;
        };
        if sent.contains(task_id) {
            continue;
        }
        let used = message
            .server_message_data
            .strip_prefix(CLOSED_USAGE_DATA)
            .and_then(Totals::from_json);
        match used {
            Some(used) => totals.add_totals(&used),
            // Closed by a server that did not say.
            None => totals.tokens = totals.tokens.saturating_add(1),
        }
    }
    totals
}

/// The subagent call a message closes, if it closes one.
fn closed_call(message: &Message) -> Option<&str> {
    match &message.message {
        Some(Payload::ToolCallResult(result))
            if matches!(result.result, Some(ToolResult::Subagent(_))) =>
        {
            Some(&result.tool_call_id)
        }
        _ => None,
    }
}

/// The `server_message_data` of the message that closes the CLI sub-task
/// `task`: what its requests used. Models and numbers only, no content.
pub fn closed_usage_data(task: &Task) -> String {
    let totals = recorded_totals(std::slice::from_ref(task));
    format!("{CLOSED_USAGE_DATA}{}", totals.json())
}

fn recorded_usage(model_id: &str, usage: &InferenceUsage) -> Option<ModelUsage> {
    let count = usage.token_count.as_ref()?;
    // The wire has cents; `as` keeps a senseless amount within range.
    let micro_dollars = |cents: f32| (f64::from(cents) * 10_000.0).round() as u64;
    Some(ModelUsage {
        model_id: model_id.to_owned(),
        tokens: TokenSplit {
            input: count.input,
            output: count.output,
            cache_read: count.input_cache_read,
            // Both kinds of cache write.
            cache_write: count.input_cache_write,
            cache_write_1h: 0,
        },
        cost: match &usage.cost {
            Some(inference_usage::Cost::EstimatedTokenCost(cost)) => Some(Cost {
                input: micro_dollars(cost.input_cost_in_cents),
                output: micro_dollars(cost.output_cost_in_cents),
                cache_read: micro_dollars(cost.input_cache_read_cost_in_cents),
                cache_write: micro_dollars(cost.input_cache_write_cost_in_cents),
            }),
            _ => None,
        },
    })
}

/// What a turn's provider calls added up to.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    /// Every call of the turn; they all go to one model.
    pub usage: ModelUsage,
    prices: Option<ModelPrices>,
    /// The last main-model call (not a summary).
    pub last: Option<CallUsage>,
}

impl Tally {
    /// Nothing used yet, of a model with these prices.
    pub fn new(model_id: String, prices: Option<ModelPrices>) -> Tally {
        Tally {
            usage: ModelUsage {
                model_id,
                tokens: TokenSplit::default(),
                cost: prices.map(|_| Cost::default()),
            },
            prices,
            last: None,
        }
    }

    fn count(&mut self, call: &CallUsage) {
        self.usage.tokens.add(&TokenSplit::of(call));
        if let (Some(sum), Some(prices)) = (&mut self.usage.cost, &self.prices) {
            sum.add(&prices.cost(call));
        }
    }

    /// Records a call of the model answering the turn.
    pub fn answer(&mut self, call: CallUsage) {
        self.count(&call);
        self.last = Some(call);
    }

    /// Records a summarisation call: it counts toward the total but says
    /// nothing about what the conversation takes in the window.
    pub fn summary(&mut self, call: CallUsage) {
        self.count(&call);
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
