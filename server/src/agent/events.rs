//! Builders for the response events and client actions the terminal applies.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use prost_types::FieldMask;
use warp_multi_agent_api::client_action::{
    Action, AddMessagesToTask, AppendToMessageContent, CreateTask, UpdateTaskDescription,
    UpdateTaskServerData,
};
use warp_multi_agent_api::message::request_metadata::ContextWindow;
use warp_multi_agent_api::message::summarization::{ConversationSummary, SummaryType};
use warp_multi_agent_api::message::tool_call::{subagent, Subagent, Tool};
use warp_multi_agent_api::message::tool_call_result::{self, ServerResult};
use warp_multi_agent_api::message::update_todos::Operation;
use warp_multi_agent_api::message::{
    self, AgentOutput, ModelUsed, RequestMetadata, Summarization, ToolCall, ToolCallResult,
    UpdateTodos,
};
use warp_multi_agent_api::response_event::stream_finished::{
    ContextWindowExceeded, ConversationUsageMetadata, Done, InternalError, InvalidApiKey,
    LlmUnavailable, ModelTokenUsage, Reason,
};
use warp_multi_agent_api::response_event::{self, ClientActions, StreamFinished, StreamInit};
use warp_multi_agent_api::{
    inference_usage, task, ChargedUsage, ClientAction, InferenceUsage, LlmProvider, Message,
    RequestCharges, ResponseEvent, Task, TokenCost, TokenCount,
};

use super::usage::{ConversationUsage, ModelUsage, EARLIER_USAGE, PRIMARY_AGENT};
use crate::cost::Cost;

/// The usage category of a model's calls that cannot share its row of
/// [`PRIMARY_AGENT`]: some had prices, these had none.
const UNPRICED_CALLS: &str = "without_prices";

/// Field-mask path of a message's agent text, for appends.
const AGENT_OUTPUT_TEXT_PATH: &str = "agent_output.text";

/// Why a turn ended without success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinishError {
    Internal(String),
    /// `provider` is the configured provider name, `model` its model id.
    InvalidApiKey {
        provider: String,
        model: String,
    },
    LlmUnavailable,
    ContextWindowExceeded,
}

impl FinishError {
    /// The name used for this reason in log lines.
    pub fn log_name(&self) -> &'static str {
        match self {
            FinishError::Internal(_) => "internal_error",
            FinishError::InvalidApiKey { .. } => "invalid_api_key",
            FinishError::LlmUnavailable => "llm_unavailable",
            FinishError::ContextWindowExceeded => "context_window_exceeded",
        }
    }
}

/// A fresh globally unique id.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The first event of every response. `run_id` stays empty: a value there is
/// read as a cloud task id.
pub fn init(conversation_id: &str, request_id: &str) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Init(StreamInit {
            conversation_id: conversation_id.to_owned(),
            request_id: request_id.to_owned(),
            run_id: String::new(),
        })),
    }
}

fn actions(actions: Vec<Action>) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::ClientActions(ClientActions {
            actions: actions
                .into_iter()
                .map(|action| ClientAction {
                    action: Some(action),
                })
                .collect(),
        })),
    }
}

/// Creates the conversation's root task (a task without a parent).
pub fn create_task(task_id: &str) -> ResponseEvent {
    actions(vec![Action::CreateTask(CreateTask {
        task: Some(Task {
            id: task_id.to_owned(),
            ..Default::default()
        }),
    })])
}

/// Opens the CLI sub-task `task_id` under `parent_task_id` for the running
/// command `command_id` (tools §2.4, §3.5): the parent gets a `subagent`
/// call naming the sub-task with `Subagent{cli{command_id}}` metadata, then
/// the sub-task is created. The terminal looks that call up when it creates
/// the sub-task (`task.rs` `into_server_created_task`), which turns the CLI
/// sub-task it made for the typed query into this one, and takes the
/// command's block from the metadata. The call is the server's, never
/// answered: a sub-task without a result stays open, and the terminal lists
/// it in later requests.
pub fn create_cli_task(
    task_id: &str,
    parent_task_id: &str,
    command_id: &str,
    request_id: &str,
) -> ResponseEvent {
    let mut call = new_message(parent_task_id, request_id);
    call.message = Some(message::Message::ToolCall(ToolCall {
        tool_call_id: new_id(),
        tool: Some(Tool::Subagent(Subagent {
            task_id: task_id.to_owned(),
            payload: String::new(),
            metadata: Some(subagent::Metadata::Cli(subagent::CliSubagent {
                command_id: command_id.to_owned(),
            })),
        })),
    }));
    actions(vec![
        Action::AddMessagesToTask(AddMessagesToTask {
            task_id: parent_task_id.to_owned(),
            messages: vec![call],
        }),
        Action::CreateTask(CreateTask {
            task: Some(Task {
                id: task_id.to_owned(),
                dependencies: Some(task::Dependencies {
                    parent_task_id: parent_task_id.to_owned(),
                }),
                ..Default::default()
            }),
        }),
    ])
}

pub fn add_messages(task_id: &str, messages: Vec<Message>) -> ResponseEvent {
    actions(vec![Action::AddMessagesToTask(AddMessagesToTask {
        task_id: task_id.to_owned(),
        messages,
    })])
}

/// Appends `delta` to the agent text of the existing message `message_id`.
pub fn append_text(task_id: &str, message_id: &str, delta: &str) -> ResponseEvent {
    let message = Message {
        id: message_id.to_owned(),
        task_id: task_id.to_owned(),
        message: Some(message::Message::AgentOutput(AgentOutput {
            text: delta.to_owned(),
        })),
        ..Default::default()
    };
    actions(vec![Action::AppendToMessageContent(
        AppendToMessageContent {
            task_id: task_id.to_owned(),
            message: Some(message),
            mask: Some(FieldMask {
                paths: vec![AGENT_OUTPUT_TEXT_PATH.to_owned()],
            }),
        },
    )])
}

/// Sets the task's description, which the terminal shows as the conversation title.
pub fn update_task_description(task_id: &str, description: &str) -> ResponseEvent {
    actions(vec![Action::UpdateTaskDescription(UpdateTaskDescription {
        task_id: task_id.to_owned(),
        description: description.to_owned(),
    })])
}

/// The message that tells the terminal which model answered.
pub fn model_used(task_id: &str, request_id: &str, model_id: &str, display_name: &str) -> Message {
    let mut message = new_message(task_id, request_id);
    message.message = Some(message::Message::ModelUsed(ModelUsed {
        model_id: model_id.to_owned(),
        model_display_name: display_name.to_owned(),
        ..Default::default()
    }));
    message
}

/// One todo operation for the model's `update_todos` call `call_id`. The
/// call id rides in `server_message_data`, which the terminal keeps, so the
/// next request's history turns the message back into that call.
pub fn update_todos(
    task_id: &str,
    request_id: &str,
    call_id: &str,
    operation: Operation,
) -> Message {
    let mut message = new_message(task_id, request_id);
    message.server_message_data = format!("{}{call_id}", super::history::TODO_CALL);
    message.message = Some(message::Message::UpdateTodos(UpdateTodos {
        operation: Some(operation),
    }));
    message
}

/// The server's answer to a call it resolved itself, as a history-side
/// result: the terminal keeps it and shows nothing for it (tools §6).
pub fn server_result(task_id: &str, request_id: &str, call_id: &str, text: String) -> Message {
    let mut message = new_message(task_id, request_id);
    message.message = Some(message::Message::ToolCallResult(ToolCallResult {
        tool_call_id: call_id.to_owned(),
        context: None,
        result: Some(tool_call_result::Result::Server(ServerResult {
            serialized_result: text,
        })),
    }));
    message
}

fn finished(reason: Reason) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(response_event::Type::Finished(StreamFinished {
            reason: Some(reason),
            should_refresh_model_config: false,
            ..Default::default()
        })),
    }
}

pub fn finished_done() -> ResponseEvent {
    finished(Reason::Done(Done {}))
}

/// `finished{done}` with the conversation's usage: the share of the window
/// it takes (the context ring), the last call's input tokens, the token
/// total per model as rows of the usage footer, and the tokens with their
/// estimated cost, of the conversation and of this request. The terminal
/// replaces its figures with these on every finish that carries them, so the
/// totals are the conversation's, not the turn's. The rows are the "own key"
/// ones (`byok_…`, keyed by model id): the terminal shows a key icon by
/// them, and needs no custom-endpoint registration to label them.
#[allow(deprecated)]
pub fn finished_done_with_usage(usage: &ConversationUsage) -> ResponseEvent {
    let mut event = finished_done();
    if let Some(response_event::Type::Finished(finished)) = &mut event.r#type {
        let earlier = earlier_usage(usage);
        let models = || usage.totals.models.iter().chain(&earlier);
        let mut rows: HashMap<String, ModelTokenUsage> = HashMap::new();
        for model in models() {
            let row = rows.entry(model.model_id.clone()).or_default();
            row.model_id = model.model_id.clone();
            row.total_tokens = row.total_tokens.saturating_add(model.tokens.total());
            row.token_usage_by_category =
                HashMap::from([(PRIMARY_AGENT.to_owned(), row.total_tokens)]);
        }
        finished.request_charges = charges([&usage.request]);
        finished.conversation_usage_metadata = Some(ConversationUsageMetadata {
            context_window_usage: usage.fraction(),
            total_input_tokens: usage.input_tokens,
            summarized: usage.summarized,
            byok_token_usage: rows,
            total_charges: charges(models()),
            ..Default::default()
        });
    }
    event
}

/// The part of the conversation's tokens an older server counted: a model of
/// its own without a cost. What kind of tokens they were is not known; they
/// stand as input, and the terminal shows only their number.
fn earlier_usage(usage: &ConversationUsage) -> Option<ModelUsage> {
    let mut earlier = ModelUsage {
        model_id: EARLIER_USAGE.to_owned(),
        ..Default::default()
    };
    earlier.tokens.input = usage.totals.earlier_tokens();
    (earlier.tokens.input > 0).then_some(earlier)
}

/// Tokens and estimated cost per model, as the terminal's cost displays read
/// them: list-price estimates, not charges, in the rows for the user's own
/// keys. A model without prices has its tokens and no cost.
fn charges<'a>(models: impl IntoIterator<Item = &'a ModelUsage>) -> Option<RequestCharges> {
    let mut usage_by_category: HashMap<String, ChargedUsage> = HashMap::new();
    for model in models {
        if model.tokens.total() == 0 {
            continue;
        }
        let taken = usage_by_category
            .get(PRIMARY_AGENT)
            .is_some_and(|usage| usage.byok_inference_usage.contains_key(&model.model_id));
        let category = if taken { UNPRICED_CALLS } else { PRIMARY_AGENT };
        let tokens = &model.tokens;
        let inference = InferenceUsage {
            token_count: Some(TokenCount {
                input: tokens.input,
                output: tokens.output,
                input_cache_read: tokens.cache_read,
                input_cache_write: tokens.cache_write.saturating_add(tokens.cache_write_1h),
            }),
            cost: model.cost.as_ref().map(token_cost),
            ..Default::default()
        };
        usage_by_category
            .entry(category.to_owned())
            .or_default()
            .byok_inference_usage
            .insert(model.model_id.clone(), inference);
    }
    (!usage_by_category.is_empty()).then_some(RequestCharges { usage_by_category })
}

/// `cost` on the wire: an estimate, in cents.
fn token_cost(cost: &Cost) -> inference_usage::Cost {
    let cents = |micro_dollars: u64| (micro_dollars as f64 / 10_000.0) as f32;
    inference_usage::Cost::EstimatedTokenCost(TokenCost {
        input_cost_in_cents: cents(cost.input),
        output_cost_in_cents: cents(cost.output),
        input_cache_read_cost_in_cents: cents(cost.cache_read),
        input_cache_write_cost_in_cents: cents(cost.cache_write),
        ..Default::default()
    })
}

/// What one request used, as a message of its task: the terminal keeps these
/// and builds the per-turn panel and the per-model rows from them. They come
/// back with the conversation, where the server's history skips them.
pub fn request_metadata(task_id: &str, request_id: &str, usage: &ConversationUsage) -> Message {
    let mut message = new_message(task_id, request_id);
    message.message = Some(message::Message::RequestMetadata(RequestMetadata {
        charges: charges([&usage.request]),
        context_window: Some(ContextWindow {
            usage: usage.fraction(),
        }),
        ..Default::default()
    }));
    message
}

/// Sets the task's `server_data`, which the terminal keeps and sends back.
pub fn update_task_server_data(task_id: &str, server_data: String) -> ResponseEvent {
    actions(vec![Action::UpdateTaskServerData(UpdateTaskServerData {
        task_id: task_id.to_owned(),
        server_data,
    })])
}

/// A finished conversation summary, which the terminal shows as
/// "Conversation summarized" (collapsible, the summary as markdown). Its
/// `server_message_data` says where the summarised part ends
/// (`super::history::SUMMARY_DATA`).
pub fn summarization(
    task_id: &str,
    request_id: &str,
    summary: &str,
    token_count: u32,
    took: Duration,
    server_message_data: String,
) -> Message {
    let mut message = new_message(task_id, request_id);
    message.server_message_data = server_message_data;
    message.message = Some(message::Message::Summarization(Summarization {
        // Set, so the terminal shows the summary as finished.
        finished_duration: Some(prost_types::Duration {
            seconds: i64::try_from(took.as_secs()).unwrap_or(i64::MAX),
            nanos: i32::try_from(took.subsec_nanos()).unwrap_or(0),
        }),
        summary_type: Some(SummaryType::ConversationSummary(ConversationSummary {
            summary: summary.to_owned(),
            token_count: i32::try_from(token_count).unwrap_or(i32::MAX),
        })),
    }));
    message
}

pub fn finished_error(error: FinishError) -> ResponseEvent {
    finished(match error {
        FinishError::Internal(message) => Reason::InternalError(InternalError { message }),
        // The wire names providers by a fixed enum that has no entry for a
        // configured provider, so its name goes into the model name.
        FinishError::InvalidApiKey { provider, model } => Reason::InvalidApiKey(InvalidApiKey {
            provider: LlmProvider::Unknown as i32,
            model_name: format!("{provider}/{model}"),
        }),
        FinishError::LlmUnavailable => Reason::LlmUnavailable(LlmUnavailable {}),
        FinishError::ContextWindowExceeded => {
            Reason::ContextWindowExceeded(ContextWindowExceeded {})
        }
    })
}

/// An empty message with a new id, its task, its request and the current time.
pub fn new_message(task_id: &str, request_id: &str) -> Message {
    message_with_id(new_id(), task_id, request_id)
}

/// An empty message with the given id, its task, its request and the current time.
pub fn message_with_id(id: String, task_id: &str, request_id: &str) -> Message {
    Message {
        id,
        task_id: task_id.to_owned(),
        request_id: request_id.to_owned(),
        timestamp: Some(prost_types::Timestamp::from(SystemTime::now())),
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
