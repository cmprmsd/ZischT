//! The agent endpoints: one request is one turn against a provider, streamed
//! back as server-sent events.

pub mod events;
pub mod history;

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use prost::Message as _;
use serde::Deserialize;
use tokio::sync::mpsc;
use warp_multi_agent_api::message::tool_call::{RunShellCommand, Tool};
use warp_multi_agent_api::message::{self, AgentOutput, ToolCall};
use warp_multi_agent_api::{Request, ResponseEvent};

use crate::config::Config;
use crate::http::AppState;
use crate::provider::{ChatRequest, ProviderError, ProviderEvent, Providers, ToolCallRequest};
use crate::sse::sse_frame;
use events::FinishError;
use history::{Turn, TurnKind, UuidIds};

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
    let conversation_id = history::conversation_id(&request).unwrap_or_else(events::new_id);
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
    let mut turn = history::read_request(&request, &mut UuidIds);
    let tasks = request
        .task_context
        .as_ref()
        .map_or(&[][..], |context| context.tasks.as_slice());
    tracing::info!(
        "agent_request conversation={} model={} inputs={} tasks={} messages={}",
        turn.conversation_id,
        if turn.wire_model.is_empty() {
            "-"
        } else {
            &turn.wire_model
        },
        history::input_summary(&request),
        tasks.len(),
        tasks.iter().map(|task| task.messages.len()).sum::<usize>()
    );
    let echoes = std::mem::take(&mut turn.echoes);

    let mut output = Output {
        sender,
        request_id: turn.request_id.clone(),
        task_id: turn.task_id.clone(),
        text_message_id: None,
        text_chars: 0,
        tool_names: Vec::new(),
    };
    let result = async {
        output
            .send(events::init(&turn.conversation_id, &output.request_id))
            .await?;
        // Exactly once per conversation: a second root task breaks the terminal's store.
        if turn.is_first {
            output.send(events::create_task(&output.task_id)).await?;
        }
        // The terminal keeps only what the server sends, so the inputs go back
        // into the task before any model output.
        if !echoes.is_empty() {
            output
                .send(events::add_messages(&output.task_id, echoes))
                .await?;
        }
        let outcome = respond(&config, &providers, &turn, &mut output).await?;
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
    turn: &Turn,
    output: &mut Output,
) -> Result<Result<(), FinishError>, Closed> {
    if let TurnKind::Unsupported(name) = turn.kind {
        return Ok(Err(FinishError::Internal(format!(
            "This build's server does not support \"{name}\" yet."
        ))));
    }
    let (provider_config, model) = config.resolve_model(&turn.wire_model);
    let provider = providers.get(&provider_config.name);
    let chat = ChatRequest {
        model: model.id.clone(),
        messages: turn.history.clone(),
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
