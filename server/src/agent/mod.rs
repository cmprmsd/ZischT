//! The agent endpoints: one request is one turn against a provider, streamed
//! back as server-sent events.

pub mod budget;
pub mod context;
pub mod events;
pub mod history;
pub mod tools;

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use prost::Message as _;
use tokio::sync::mpsc;
use warp_multi_agent_api::message::{self, AgentOutput, ToolCall};
use warp_multi_agent_api::{Message, Request, ResponseEvent, ToolType};

use crate::config::{Config, ModelConfig, ProviderConfig};
use crate::http::AppState;
use crate::provider::{
    ChatMessage, ChatRequest, ProviderError, ProviderEvent, Providers, Role, ToolCallRequest,
};
use crate::sse::sse_frame;
use events::FinishError;
use history::{Turn, TurnKind, UuidIds};

/// Events buffered between the turn task and the response body.
const EVENT_BUFFER: usize = 16;
/// Provider rounds allowed after the first when the model's tool calls cannot be used.
const MAX_REPAIR_ROUNDS: usize = 2;
/// Longest conversation title, in characters.
const TITLE_CHARS: usize = 60;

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

/// The response body was dropped: the terminal has gone or the user stopped the turn.
struct Closed;

/// One response being written.
struct Output {
    sender: mpsc::Sender<Bytes>,
    request_id: String,
    task_id: String,
    /// The agent text message of this response, once its first chunk is sent.
    text_message_id: Option<String>,
    /// Set when a new provider round starts after text was sent, so the
    /// round's text starts a new paragraph of the same message.
    paragraph_break: bool,
    /// Sent with the first model output, so the block shows the model.
    model_used: Option<Message>,
    text_chars: usize,
    tool_names: Vec<&'static str>,
}

impl Output {
    async fn send(&self, event: ResponseEvent) -> Result<(), Closed> {
        self.sender
            .send(Bytes::from(sse_frame(&event)))
            .await
            .map_err(|_| Closed)
    }

    /// Adds `message`, preceded by the model announcement if it is still due.
    async fn add(&mut self, message: Message) -> Result<(), Closed> {
        let messages = self
            .model_used
            .take()
            .into_iter()
            .chain([message])
            .collect();
        self.send(events::add_messages(&self.task_id, messages))
            .await
    }

    /// A new provider round begins.
    fn start_round(&mut self) {
        self.paragraph_break = self.text_message_id.is_some();
    }

    /// The first chunk adds a text message; later chunks append to it.
    async fn text(&mut self, delta: &str) -> Result<(), Closed> {
        if delta.is_empty() {
            return Ok(());
        }
        let delta = if std::mem::take(&mut self.paragraph_break) {
            format!("\n\n{delta}")
        } else {
            delta.to_owned()
        };
        self.text_chars += delta.chars().count();
        match &self.text_message_id {
            Some(message_id) => {
                self.send(events::append_text(&self.task_id, message_id, &delta))
                    .await
            }
            None => {
                let message = self.agent_text(delta);
                self.text_message_id = Some(message.id.clone());
                self.add(message).await
            }
        }
    }

    /// A message from the server rather than the model, in its own text message.
    async fn notice(&mut self, text: String) -> Result<(), Closed> {
        let message = self.agent_text(text);
        self.send(events::add_messages(&self.task_id, vec![message]))
            .await
    }

    fn agent_text(&self, text: String) -> Message {
        let mut message = events::new_message(&self.task_id, &self.request_id);
        message.message = Some(message::Message::AgentOutput(AgentOutput { text }));
        message
    }

    async fn tool_call(&mut self, call: ToolCall) -> Result<(), Closed> {
        self.tool_names
            .push(tools::call_name(&call).unwrap_or_else(|| tools::protocol_name(&call)));
        let mut message = events::new_message(&self.task_id, &self.request_id);
        message.message = Some(message::Message::ToolCall(call));
        self.add(message).await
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
    let (provider_config, model) = config.resolve_model(&turn.wire_model);

    let mut output = Output {
        sender,
        request_id: turn.request_id.clone(),
        task_id: turn.task_id.clone(),
        text_message_id: None,
        paragraph_break: false,
        model_used: Some(events::model_used(
            &turn.task_id,
            &turn.request_id,
            &format!("{}/{}", provider_config.name, model.id),
            model.display_name.as_deref().unwrap_or(&model.id),
        )),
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
        // into the task before any model output, and before any error, so the
        // user's query stays in the conversation for a retry.
        if !echoes.is_empty() {
            output
                .send(events::add_messages(&output.task_id, echoes))
                .await?;
        }
        let outcome = respond(&config, &providers, &turn, &mut output).await?;
        if turn.is_first {
            if let Some(title) = title(&turn.history) {
                output
                    .send(events::update_task_description(&output.task_id, &title))
                    .await?;
            }
        }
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

/// The conversation title: the first line of the first user message, cut to
/// [`TITLE_CHARS`] characters.
fn title(history: &[ChatMessage]) -> Option<String> {
    let query = history.iter().find(|message| message.role == Role::User)?;
    let line = query.content.trim().lines().next()?.trim_end();
    (!line.is_empty()).then(|| line.chars().take(TITLE_CHARS).collect())
}

/// Prepares the chat and runs the provider rounds. The outer error means the
/// response was dropped; the inner one is how the turn failed.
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
    if turn.history.is_empty() {
        return Ok(Err(FinishError::Internal(
            "There is nothing to answer: the request holds no message the model can read."
                .to_owned(),
        )));
    }
    let (provider_config, model) = config.resolve_model(&turn.wire_model);
    let mut messages = Vec::with_capacity(turn.history.len() + 1);
    messages.push(ChatMessage {
        role: Role::System,
        content: context::system_message(config.prompts_dir.as_deref(), turn.context.as_ref()),
        tool_calls: Vec::new(),
        tool_call_id: None,
    });
    messages.extend(turn.history.iter().cloned());
    if budget::fit(&mut messages, model.context_window).is_err() {
        return Ok(Err(FinishError::ContextWindowExceeded));
    }
    let mut chat = ChatRequest {
        model: model.id.clone(),
        messages,
        tools: tools::specs(&turn.supported_tools),
    };

    let mut last_error = String::new();
    for _ in 0..=MAX_REPAIR_ROUNDS {
        output.start_round();
        let round = match provider_round(providers, provider_config, &chat, output).await? {
            Ok(round) => round,
            Err(error) => {
                return Ok(Err(report_provider_error(
                    error,
                    provider_config,
                    model,
                    output,
                )
                .await?))
            }
        };
        match round
            .calls
            .iter()
            .map(|call| tools::parse_call(call, &turn.supported_tools))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(converted) => {
                for call in converted {
                    output.tool_call(call).await?;
                }
                return Ok(Ok(()));
            }
            Err(error) => {
                tracing::debug!(
                    "request={} unusable tool call; asking the model again",
                    output.request_id
                );
                ask_for_repair(&mut chat, round, &turn.supported_tools);
                last_error = error;
            }
        }
    }
    Ok(Err(FinishError::Internal(format!(
        "The model kept producing invalid tool calls: {last_error}"
    ))))
}

/// What one provider round produced. Its text has already been streamed.
struct Round {
    text: String,
    calls: Vec<ToolCallRequest>,
}

/// Calls the provider once, streaming its text as it arrives and collecting
/// its tool calls. Gives up as soon as the response is dropped, which drops
/// the provider stream.
async fn provider_round(
    providers: &Providers,
    provider_config: &ProviderConfig,
    chat: &ChatRequest,
    output: &mut Output,
) -> Result<Result<Round, ProviderError>, Closed> {
    let provider = providers.get(&provider_config.name);
    let started = tokio::select! {
        _ = output.sender.closed() => return Err(Closed),
        started = provider.stream(chat.clone()) => started,
    };
    let mut stream = match started {
        Ok(stream) => stream,
        Err(error) => return Ok(Err(error)),
    };
    let mut round = Round {
        text: String::new(),
        calls: Vec::new(),
    };
    loop {
        let item = tokio::select! {
            _ = output.sender.closed() => return Err(Closed),
            item = stream.next() => item,
        };
        match item {
            None => return Ok(Ok(round)),
            Some(Err(error)) => return Ok(Err(error)),
            Some(Ok(ProviderEvent::TextDelta(delta))) => {
                output.text(&delta).await?;
                round.text.push_str(&delta);
            }
            Some(Ok(ProviderEvent::ToolCall(call))) => round.calls.push(call),
        }
    }
}

/// Appends a failed round to the chat: the assistant message with its calls,
/// and for each call a tool message, the error for an unusable one.
fn ask_for_repair(chat: &mut ChatRequest, round: Round, supported: &[ToolType]) {
    let mut calls = round.calls;
    for call in &mut calls {
        if call.id.is_empty() {
            call.id = events::new_id();
        }
    }
    let answers: Vec<ChatMessage> = calls
        .iter()
        .map(|call| ChatMessage {
            role: Role::Tool,
            content: match tools::parse_call(call, supported) {
                Err(error) => error,
                Ok(_) => "Not run, because another tool call in the same response was \
                          invalid. Call it again if it is still needed."
                    .to_owned(),
            },
            tool_calls: Vec::new(),
            tool_call_id: Some(call.id.clone()),
        })
        .collect();
    chat.messages.push(ChatMessage {
        role: Role::Assistant,
        content: round.text,
        tool_calls: calls,
        tool_call_id: None,
    });
    chat.messages.extend(answers);
}

/// The finish reason for a provider failure, after telling the user which
/// provider could not be reached when that is the cause.
async fn report_provider_error(
    error: ProviderError,
    provider_config: &ProviderConfig,
    model: &ModelConfig,
    output: &mut Output,
) -> Result<FinishError, Closed> {
    Ok(match error {
        ProviderError::InvalidApiKey => FinishError::InvalidApiKey {
            provider: provider_config.name.clone(),
            model: model.id.clone(),
        },
        ProviderError::Unavailable(cause) => {
            output
                .notice(format!("Could not reach {}: {cause}", provider_config.name))
                .await?;
            FinishError::LlmUnavailable
        }
        ProviderError::ContextWindowExceeded => FinishError::ContextWindowExceeded,
        ProviderError::Other(message) => FinishError::Internal(message),
    })
}
