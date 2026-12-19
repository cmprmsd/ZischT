//! The agent endpoints: one request is one turn against a provider, streamed
//! back as server-sent events.

pub mod events;

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use prost::Message as _;
use prost_reflect::ReflectMessage;
use serde::Deserialize;
use tokio::sync::mpsc;
use warp_multi_agent_api::message::tool_call::{RunShellCommand, Tool};
use warp_multi_agent_api::message::{self, AgentOutput, ToolCall};
use warp_multi_agent_api::request::input::tool_call_result;
use warp_multi_agent_api::request::input::user_inputs::{user_input, UserInput};
use warp_multi_agent_api::request::input::{ToolCallResult, Type};
use warp_multi_agent_api::run_shell_command_result;
use warp_multi_agent_api::{Request, ResponseEvent, Task};

use crate::config::Config;
use crate::http::AppState;
use crate::provider::{
    ChatMessage, ChatRequest, ProviderError, ProviderEvent, Providers, Role, ToolCallRequest,
};
use crate::sse::sse_frame;
use events::FinishError;

/// Events buffered between the turn task and the response body.
const EVENT_BUFFER: usize = 16;

/// `POST /ai/multi-agent`: runs one turn and streams its events.
pub async fn multi_agent(State(state): State<AppState>, body: Bytes) -> Response {
    let request = match decode(&body, "/ai/multi-agent") {
        Ok(request) => request,
        Err(response) => return response,
    };
    let (sender, receiver) = mpsc::channel(EVENT_BUFFER);
    tokio::spawn(run_turn(
        Arc::clone(&state.config),
        Arc::clone(&state.providers),
        request,
        sender,
    ));
    let frames = futures::stream::unfold(receiver, |mut receiver| async move {
        let frame = receiver.recv().await?;
        Some((Ok::<Bytes, Infallible>(frame), receiver))
    });
    event_stream_response(Body::from_stream(frames))
}

/// `POST /ai/passive-suggestions`: never suggests anything, which the terminal
/// reads as "no suggestion".
pub async fn passive_suggestions(body: Bytes) -> Response {
    let request = match decode(&body, "/ai/passive-suggestions") {
        Ok(request) => request,
        Err(response) => return response,
    };
    let conversation_id = conversation_id(&request);
    let frames = [
        events::init(&conversation_id, &events::new_id()),
        events::finished_done(),
    ]
    .iter()
    .map(sse_frame)
    .collect::<String>();
    event_stream_response(Body::from(frames))
}

/// An undecodable body is a 400, which the terminal does not retry.
fn decode(body: &[u8], path: &str) -> Result<Request, Response> {
    Request::decode(body).map_err(|err| {
        tracing::warn!(
            "undecodable request path={path} bytes={}: {err}",
            body.len()
        );
        StatusCode::BAD_REQUEST.into_response()
    })
}

fn event_stream_response(body: Body) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

/// The conversation id from the request, or a new one on a first request.
fn conversation_id(request: &Request) -> String {
    request
        .metadata
        .as_ref()
        .map(|metadata| metadata.conversation_id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(events::new_id)
}

fn is_root(task: &Task) -> bool {
    task.dependencies
        .as_ref()
        .is_none_or(|dependencies| dependencies.parent_task_id.is_empty())
}

/// The id of the conversation's root task: the task without a parent (or, if
/// every task names one, the first). None on a first request, which has no tasks.
fn root_task_id(request: &Request) -> Option<&str> {
    let tasks = &request.task_context.as_ref()?.tasks;
    tasks
        .iter()
        .find(|task| is_root(task))
        .or(tasks.first())
        .map(|task| task.id.as_str())
}

/// The name of the field set in `message`'s oneof `oneof`, read from the
/// protocol descriptors.
fn oneof_field_name<M: ReflectMessage>(message: &M, oneof: &str) -> Option<String> {
    let dynamic = message.transcode_to_dynamic();
    let descriptor = dynamic.descriptor();
    let oneof = descriptor.oneofs().find(|o| o.name() == oneof)?;
    let field = oneof.fields().find(|field| dynamic.has_field(field))?;
    Some(field.name().to_owned())
}

/// The kind of input of the request, as its protocol field name.
fn input_kind(request: &Request) -> String {
    let Some(input) = request.input.as_ref() else {
        return "no input".to_owned();
    };
    match &input.r#type {
        None => "no input".to_owned(),
        Some(Type::UserInputs(_)) => "user_inputs".to_owned(),
        Some(Type::ResumeConversation(_)) => "resume_conversation".to_owned(),
        Some(_) => oneof_field_name(input, "type").unwrap_or_else(|| "unknown".to_owned()),
    }
}

fn result_tool_name(result: &ToolCallResult) -> String {
    match &result.result {
        None => "none".to_owned(),
        Some(tool_call_result::Result::RunShellCommand(_)) => "run_shell_command".to_owned(),
        Some(_) => oneof_field_name(result, "result").unwrap_or_else(|| "unknown".to_owned()),
    }
}

fn user_input_name(input: &UserInput) -> String {
    match &input.input {
        None => "other:none".to_owned(),
        Some(user_input::Input::UserQuery(_)) => "user_query".to_owned(),
        Some(user_input::Input::ToolCallResult(result)) => {
            format!("tool_call_result:{}", result_tool_name(result))
        }
        Some(_) => format!(
            "other:{}",
            oneof_field_name(input, "input").unwrap_or_else(|| "unknown".to_owned())
        ),
    }
}

/// The request's inputs for the log: kinds only, never contents.
fn input_summary(request: &Request) -> String {
    let names: Vec<String> = match request
        .input
        .as_ref()
        .and_then(|input| input.r#type.as_ref())
    {
        None => Vec::new(),
        Some(Type::UserInputs(inputs)) => inputs.inputs.iter().map(user_input_name).collect(),
        Some(Type::ResumeConversation(_)) => vec!["resume".to_owned()],
        Some(_) => vec![format!("other:{}", input_kind(request))],
    };
    if names.is_empty() {
        "-".to_owned()
    } else {
        names.join(",")
    }
}

/// The text the model sees for a tool result.
fn render_result(result: &ToolCallResult) -> String {
    use run_shell_command_result::Result as Shell;
    match &result.result {
        Some(tool_call_result::Result::RunShellCommand(run)) => match &run.result {
            Some(Shell::CommandFinished(finished)) => finished.output.clone(),
            Some(Shell::LongRunningCommandSnapshot(snapshot)) => snapshot.output.clone(),
            Some(Shell::PermissionDenied(_)) => {
                "The command was denied permission to run.".to_owned()
            }
            Some(Shell::TerminalBusy(_)) => "The terminal is busy with another command.".to_owned(),
            None => String::new(),
        },
        _ => format!(
            "The {} tool returned a result this server cannot read yet.",
            result_tool_name(result)
        ),
    }
}

/// Chat messages for the request's new inputs: a user message per query and a
/// tool message per tool result, in order.
fn chat_messages(request: &Request) -> Vec<ChatMessage> {
    let Some(Type::UserInputs(inputs)) = request
        .input
        .as_ref()
        .and_then(|input| input.r#type.as_ref())
    else {
        return Vec::new();
    };
    inputs
        .inputs
        .iter()
        .filter_map(|input| match &input.input {
            Some(user_input::Input::UserQuery(query)) => Some(ChatMessage {
                role: Role::User,
                content: query.query.clone(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            }),
            Some(user_input::Input::ToolCallResult(result)) => Some(ChatMessage {
                role: Role::Tool,
                content: render_result(result),
                tool_calls: Vec::new(),
                tool_call_id: Some(result.tool_call_id.clone()),
            }),
            _ => None,
        })
        .collect()
}

#[derive(Deserialize)]
struct ShellArguments {
    command: String,
    is_read_only: Option<bool>,
    is_risky: Option<bool>,
}

/// Converts a provider tool call into the terminal's tool call. A command is
/// risky and not read-only unless the model says otherwise, so the terminal's
/// "agent decides" setting does not run it unasked.
fn shell_call(call: &ToolCallRequest) -> Result<ToolCall, String> {
    if call.name != "run_shell_command" {
        return Err(format!("The model called an unknown tool {:?}.", call.name));
    }
    let arguments: ShellArguments = serde_json::from_str(&call.arguments).map_err(|err| {
        format!("The model's arguments for run_shell_command are not valid: {err}")
    })?;
    if arguments.command.trim().is_empty() {
        return Err("The model asked to run an empty command.".to_owned());
    }
    let tool_call_id = if call.id.is_empty() {
        events::new_id()
    } else {
        call.id.clone()
    };
    Ok(ToolCall {
        tool_call_id,
        tool: Some(Tool::RunShellCommand(RunShellCommand {
            command: arguments.command,
            is_read_only: arguments.is_read_only.unwrap_or(false),
            is_risky: arguments.is_risky.unwrap_or(true),
            ..Default::default()
        })),
    })
}

/// The response body was dropped: the terminal has gone or the user stopped the turn.
struct Closed;

/// One response being written.
struct Output {
    sender: mpsc::Sender<Bytes>,
    request_id: String,
    task_id: String,
    /// The agent text message of this response, once its first chunk is sent.
    text_message_id: Option<String>,
    text_chars: usize,
    tool_names: Vec<String>,
}

impl Output {
    async fn send(&self, event: ResponseEvent) -> Result<(), Closed> {
        self.sender
            .send(Bytes::from(sse_frame(&event)))
            .await
            .map_err(|_| Closed)
    }

    /// The first chunk adds a text message; later chunks append to it.
    async fn text(&mut self, delta: &str) -> Result<(), Closed> {
        if delta.is_empty() {
            return Ok(());
        }
        self.text_chars += delta.chars().count();
        let event = match &self.text_message_id {
            Some(message_id) => events::append_text(&self.task_id, message_id, delta),
            None => {
                let mut message = events::new_message(&self.task_id, &self.request_id);
                message.message = Some(message::Message::AgentOutput(AgentOutput {
                    text: delta.to_owned(),
                }));
                self.text_message_id = Some(message.id.clone());
                events::add_messages(&self.task_id, vec![message])
            }
        };
        self.send(event).await
    }

    async fn tool_call(&mut self, call: ToolCall) -> Result<(), Closed> {
        let name = match &call.tool {
            Some(Tool::RunShellCommand(_)) => "run_shell_command",
            _ => "other",
        };
        self.tool_names.push(name.to_owned());
        let mut message = events::new_message(&self.task_id, &self.request_id);
        message.message = Some(message::Message::ToolCall(call));
        self.send(events::add_messages(&self.task_id, vec![message]))
            .await
    }

    fn log_finished(&self, reason: &str) {
        let tool_calls = if self.tool_names.is_empty() {
            "-".to_owned()
        } else {
            self.tool_names.join(",")
        };
        tracing::info!(
            "agent_finished request={} reason={reason} text_chars={} tool_calls={tool_calls}",
            self.request_id,
            self.text_chars
        );
    }
}

async fn run_turn(
    config: Arc<Config>,
    providers: Arc<Providers>,
    request: Request,
    sender: mpsc::Sender<Bytes>,
) {
    let conversation_id = conversation_id(&request);
    let wire_model = request
        .settings
        .as_ref()
        .and_then(|settings| settings.model_config.as_ref())
        .map(|model| model.base.as_str())
        .unwrap_or("");
    let tasks = request
        .task_context
        .as_ref()
        .map_or(&[][..], |context| context.tasks.as_slice());
    tracing::info!(
        "agent_request conversation={conversation_id} model={} inputs={} tasks={} messages={}",
        if wire_model.is_empty() {
            "-"
        } else {
            wire_model
        },
        input_summary(&request),
        tasks.len(),
        tasks.iter().map(|task| task.messages.len()).sum::<usize>()
    );

    let existing_task = root_task_id(&request).map(str::to_owned);
    let mut output = Output {
        sender,
        request_id: events::new_id(),
        task_id: existing_task.clone().unwrap_or_else(events::new_id),
        text_message_id: None,
        text_chars: 0,
        tool_names: Vec::new(),
    };
    let result = async {
        output
            .send(events::init(&conversation_id, &output.request_id))
            .await?;
        // Exactly once per conversation: a second root task breaks the terminal's store.
        if existing_task.is_none() {
            output.send(events::create_task(&output.task_id)).await?;
        }
        let outcome = respond(&config, &providers, &request, wire_model, &mut output).await?;
        let (event, reason) = match outcome {
            Ok(()) => (events::finished_done(), "done"),
            Err(error) => {
                let reason = error.log_name();
                (events::finished_error(error), reason)
            }
        };
        output.send(event).await?;
        Ok::<_, Closed>(reason)
    }
    .await;
    output.log_finished(result.unwrap_or("cancelled"));
}

/// Calls the provider and streams its text and tool calls. The outer error
/// means the response was dropped; the inner one is how the turn failed.
async fn respond(
    config: &Config,
    providers: &Providers,
    request: &Request,
    wire_model: &str,
    output: &mut Output,
) -> Result<Result<(), FinishError>, Closed> {
    let messages = chat_messages(request);
    if messages.is_empty() {
        return Ok(Err(FinishError::Internal(format!(
            "This build's server does not support \"{}\" yet.",
            input_kind(request)
        ))));
    }
    let (provider_config, model) = config.resolve_model(wire_model);
    let provider = providers.get(&provider_config.name);
    let chat = ChatRequest {
        model: model.id.clone(),
        messages,
        tools: Vec::new(),
    };
    let map_error = |error: ProviderError| match error {
        ProviderError::InvalidApiKey => FinishError::InvalidApiKey {
            provider: provider_config.name.clone(),
            model: model.id.clone(),
        },
        ProviderError::Unavailable(_) => FinishError::LlmUnavailable,
        ProviderError::ContextWindowExceeded => FinishError::ContextWindowExceeded,
        ProviderError::Other(message) => FinishError::Internal(message),
    };

    let started = tokio::select! {
        _ = output.sender.closed() => return Err(Closed),
        started = provider.stream(chat) => started,
    };
    let mut stream = match started {
        Ok(stream) => stream,
        Err(error) => return Ok(Err(map_error(error))),
    };
    // Tool calls are sent after the text, each as one complete message.
    let mut calls = Vec::new();
    loop {
        let item = tokio::select! {
            _ = output.sender.closed() => return Err(Closed),
            item = stream.next() => item,
        };
        match item {
            None => break,
            Some(Err(error)) => return Ok(Err(map_error(error))),
            Some(Ok(ProviderEvent::TextDelta(delta))) => output.text(&delta).await?,
            Some(Ok(ProviderEvent::ToolCall(call))) => calls.push(call),
        }
    }
    let converted = match calls.iter().map(shell_call).collect::<Result<Vec<_>, _>>() {
        Ok(converted) => converted,
        Err(message) => return Ok(Err(FinishError::Internal(message))),
    };
    for call in converted {
        output.tool_call(call).await?;
    }
    Ok(Ok(()))
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
