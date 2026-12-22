//! The agent endpoints: one request is one turn against a provider, streamed
//! back as server-sent events.

pub mod attachments;
pub mod budget;
pub mod compact;
pub mod context;
pub mod events;
pub mod history;
pub mod mcp;
pub mod rules;
pub mod tools;
pub mod usage;

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use prost::Message as _;
use tokio::sync::mpsc;
use warp_multi_agent_api::message::{self, AgentOutput, ToolCall};
use warp_multi_agent_api::{Message, Request, ResponseEvent};

use crate::config::{Config, ModelConfig, ProviderConfig};
use crate::helpers;
use crate::http::{log_field, AppState};
use crate::provider::{
    ChatMessage, ChatRequest, ProviderError, ProviderEvent, Providers, Role, ToolCallRequest,
    ToolSpec,
};
use crate::sse::sse_frame;
use events::FinishError;
use history::{Turn, TurnKind, UuidIds};
use tools::todos::{self, TodoLists};
use tools::{CallError, RepairKind};
use usage::{ConversationUsage, Tally, Totals};

/// Events buffered between the turn task and the response body.
const EVENT_BUFFER: usize = 16;
/// Provider rounds allowed after the first when the model's tool calls cannot be used.
const MAX_REPAIR_ROUNDS: usize = 2;
/// Rounds in one request whose calls the server answered itself (todo
/// updates only) before the turn is ended with a notice.
const MAX_SERVER_ROUNDS: usize = 8;
/// Longest conversation title, in characters.
const TITLE_CHARS: usize = 60;

/// `POST /ai/multi-agent`: runs one turn and streams its events.
pub async fn multi_agent(State(state): State<AppState>, body: Bytes) -> Response {
    let request = match decode(&body, "/ai/multi-agent") {
        Ok(request) => request,
        Err(response) => return response,
    };
    let (sender, receiver) = mpsc::channel(EVENT_BUFFER);
    tokio::spawn(run_turn(state, request, sender));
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
    /// The start of the turn's text, for the title helper.
    answer_start: String,
    tool_names: Vec<&'static str>,
    /// The tokens of the turn's provider calls.
    tally: Tally,
    /// Set by a summary: what the conversation takes in the window after
    /// it, instead of the last call's tokens.
    context_after_summary: Option<u64>,
    /// The turn wrote a summary.
    summarized: bool,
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
        self.add_all(vec![message]).await
    }

    /// Adds `messages` in one action, preceded by the model announcement if
    /// it is still due.
    async fn add_all(&mut self, messages: Vec<Message>) -> Result<(), Closed> {
        let messages = self.model_used.take().into_iter().chain(messages).collect();
        self.send(events::add_messages(&self.task_id, messages))
            .await
    }

    /// A new provider round begins.
    fn start_round(&mut self) {
        self.paragraph_break = self.text_message_id.is_some();
    }

    /// The server answered the round's calls itself and asks the model
    /// again: the next text goes into a message of its own, after them, as
    /// it follows them in the conversation.
    fn after_server_round(&mut self) {
        self.text_message_id = None;
    }

    /// Writes the model's `update_todos` call `call_id`: the operations that
    /// lead to the list it asked for, then the server's answer, which is
    /// returned as the call's tool message for the provider.
    async fn todo_update(
        &mut self,
        lists: &mut TodoLists,
        call_id: &str,
        todos: Vec<todos::Todo>,
    ) -> Result<ChatMessage, Closed> {
        self.tool_names.push(todos::UPDATE_TODOS);
        let operations = lists.update(todos);
        tracing::debug!(
            "request={} update_todos written as {}",
            self.request_id,
            operations
                .iter()
                .map(todos::operation_name)
                .collect::<Vec<_>>()
                .join(",")
        );
        let text = lists.result_text();
        let mut messages: Vec<Message> = operations
            .into_iter()
            .map(|operation| {
                events::update_todos(&self.task_id, &self.request_id, call_id, operation)
            })
            .collect();
        messages.push(events::server_result(
            &self.task_id,
            &self.request_id,
            call_id,
            text.clone(),
        ));
        self.add_all(messages).await?;
        Ok(ChatMessage {
            role: Role::Tool,
            content: text,
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.to_owned()),
            images: Vec::new(),
        })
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
        if self.text_chars < helpers::title::INPUT_CHARS {
            self.answer_start.push_str(&delta);
        }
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

    /// A message from the server rather than the model, in its own text
    /// message, marked so that later requests leave it out of the chat.
    async fn notice(&mut self, text: String) -> Result<(), Closed> {
        let mut message = self.agent_text(text);
        message.server_message_data = history::SERVER_NOTICE.to_owned();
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

    /// Writes `summary` as a summarization message of the turn's task,
    /// with `server_message_data` (`history::SUMMARY_DATA`).
    async fn summary(
        &mut self,
        summary: &compact::Summary,
        took: std::time::Duration,
        server_message_data: String,
    ) -> Result<(), Closed> {
        let message = events::summarization(
            &self.task_id,
            &self.request_id,
            &summary.text,
            summary.usage.completion_tokens,
            took,
            server_message_data,
        );
        self.summarized = true;
        self.tally.summary(summary.usage);
        self.add(message).await
    }

    /// The conversation's usage after the turn.
    fn usage(&self, context_window: u32, totals: Totals) -> ConversationUsage {
        let last = self.tally.last.unwrap_or_default();
        ConversationUsage {
            context_window,
            context_tokens: self.context_after_summary.unwrap_or(last.total()),
            input_tokens: last.prompt_tokens,
            request: self.tally.usage.clone(),
            totals,
            summarized: self.summarized,
        }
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

async fn run_turn(state: AppState, request: Request, sender: mpsc::Sender<Bytes>) {
    let config = Arc::clone(&state.config);
    let providers = Arc::clone(&state.providers);
    let drive = state.drive.clone();
    let vision = config
        .resolve_model(&history::wire_model(&request))
        .1
        .vision;
    let mut turn = history::read_request(&request, &mut UuidIds, vision);
    let (provider_config, model) = config.resolve_model(&turn.wire_model);
    let window = budget::context_window(model.context_window, turn.window_limit);
    let offer = offer(&turn, window, least_window(config.prompts_dir.as_deref()));
    let mut totals = usage::previous_totals(&request, &turn.root_task_id);
    let model_id = format!("{}/{}", provider_config.name, model.id);
    // Read on every request, so a rule edited in Drive applies to the next one.
    let rules = if rules_enabled(&request) {
        let loaded = rules::load(&drive).await;
        Some(rules::select(
            &loaded,
            rules::allowance(offer.messages_window),
        ))
    } else {
        None
    };
    let tasks = request
        .task_context
        .as_ref()
        .map_or(&[][..], |context| context.tasks.as_slice());
    tracing::info!(
        "agent_request conversation={} model={} inputs={} attached={} tasks={} task_kind={} closed_subtasks={} messages={} mcp_tools={} rules={}",
        log_field(&turn.conversation_id),
        if turn.wire_model.is_empty() {
            "-".to_owned()
        } else {
            log_field(&turn.wire_model)
        },
        history::input_summary(&request),
        attached_summary(&turn.echoes),
        tasks.len(),
        match &turn.cli {
            None => "root",
            Some(cli) if cli.is_new => "new_cli",
            Some(_) => "cli",
        },
        turn.closing.len(),
        tasks.iter().map(|task| task.messages.len()).sum::<usize>(),
        turn.mcp.log_summary(),
        match &rules {
            None => "off".to_owned(),
            Some(rules) if rules.left_out > 0 =>
                format!("{} rules_left_out={}", rules.kept, rules.left_out),
            Some(rules) => rules.kept.to_string(),
        }
    );
    let rules = rules.unwrap_or_default();
    let echoes = std::mem::take(&mut turn.echoes);
    let closing = std::mem::take(&mut turn.closing);
    let title = title(&echoes);
    let first_query = first_query(&echoes);

    let mut output = Output {
        sender,
        request_id: turn.request_id.clone(),
        task_id: turn.task_id.clone(),
        text_message_id: None,
        paragraph_break: false,
        model_used: Some(events::model_used(
            &turn.task_id,
            &turn.request_id,
            &model_id,
            model.display_name.as_deref().unwrap_or(&model.id),
        )),
        text_chars: 0,
        answer_start: String::new(),
        tool_names: Vec::new(),
        tally: Tally::new(model_id, model.prices),
        context_after_summary: None,
        summarized: false,
    };
    let result = async {
        output
            .send(events::init(&turn.conversation_id, &output.request_id))
            .await?;
        // Exactly once per conversation: a second root task breaks the terminal's store.
        if turn.is_first {
            output.send(events::create_task(&turn.root_task_id)).await?;
        }
        // The terminal keeps only what the server sends, so the inputs go back
        // into their tasks before any model output, and before any error, so
        // the user's query stays in the conversation for a retry. Results of
        // calls made in another task go back there first: they come before
        // whatever the turn adds (a sub-task's call among them).
        // The CLI sub-tasks the turn leaves are closed first, so the
        // terminal no longer counts them as running (their transcripts are
        // user content: never logged).
        if !closing.is_empty() {
            output
                .send(events::add_messages(&turn.root_task_id, closing))
                .await?;
        }
        let (here, elsewhere): (Vec<Message>, Vec<Message>) = echoes
            .into_iter()
            .partition(|echo| echo.task_id == turn.task_id);
        for (task_id, messages) in by_task(elsewhere) {
            output.send(events::add_messages(&task_id, messages)).await?;
        }
        if let Some(cli) = turn.cli.as_ref().filter(|cli| cli.is_new) {
            output
                .send(events::create_cli_task(
                    &turn.task_id,
                    &turn.root_task_id,
                    &cli.command_id,
                    &output.request_id,
                ))
                .await?;
        }
        if !here.is_empty() {
            output
                .send(events::add_messages(&turn.task_id, here))
                .await?;
        }
        let outcome =
            respond(&config, &providers, &turn, &rules, window, &offer, &mut output).await?;
        // The title is the conversation's, so the root task's. After a
        // first answer the title helper may name the conversation; it is
        // waited for at most `helpers::title::WAIT`, since the stream (and
        // the terminal's spinner) ends with `finished`, and the first line
        // of the query stays when it is slower, fails or is turned off.
        if turn.is_first {
            if let Some(title) = title {
                let generated = match (&outcome, &first_query) {
                    (Ok(()), Some(query))
                        if turn.cli.is_none() && matches!(turn.kind, TurnKind::Inputs) =>
                    {
                        helpers::title::within(&state, query, &output.answer_start).await
                    }
                    _ => None,
                };
                let title = generated.unwrap_or(title);
                output
                    .send(events::update_task_description(&turn.root_task_id, &title))
                    .await?;
            }
        }
        // What the request used, for the terminal's per-turn and per-model
        // displays, and the conversation's running totals, kept by the
        // terminal for the next request (tokens spent on a failed turn
        // count too).
        totals.add(&output.tally.usage);
        let usage = output.usage(window, totals);
        if output.tally.usage.tokens.total() > 0 {
            output
                .send(events::add_messages(
                    &turn.task_id,
                    vec![events::request_metadata(&turn.task_id, &output.request_id, &usage)],
                ))
                .await?;
            output
                .send(events::update_task_server_data(&turn.root_task_id, usage.totals.server_data()))
                .await?;
        }
        // Usage goes with a successful finish only: the terminal keeps its
        // figures from the last one when a finish carries none.
        let (event, reason) = match outcome {
            Ok(()) => {
                let request = &usage.request;
                // Absent when the model has no prices.
                let cost = request
                    .cost
                    .map(|cost| format!(" cost_microusd={}", cost.total()))
                    .unwrap_or_default();
                tracing::info!(
                    "agent_usage request={} window={window} context_tokens={} turn_tokens={} total_tokens={} summarized={} \
                     cache_read_tokens={} cache_write_tokens={}{cost}",
                    output.request_id,
                    usage.context_tokens,
                    request.tokens.total(),
                    usage.totals.tokens,
                    usage.summarized,
                    request.tokens.cache_read,
                    request.tokens.cache_write + request.tokens.cache_write_1h,
                );
                (events::finished_done_with_usage(&usage), "done")
            }
            Err(failure) => {
                let reason = failure.finish.log_name();
                tracing::warn!(
                    "turn_failed request={} reason={reason} {}",
                    output.request_id,
                    failure.detail
                );
                (events::finished_error(failure.finish), reason)
            }
        };
        output.send(event).await?;
        Ok::<_, Closed>(reason)
    }
    .await;
    output.log_finished(result.unwrap_or("cancelled"));
}

/// Whether the request asks for the user's Drive rules. A request without
/// settings does not: `rules_enabled` is a proto3 bool, false when absent,
/// and the terminal always sends settings with it set from its own setting
/// (default true).
fn rules_enabled(request: &Request) -> bool {
    request
        .settings
        .as_ref()
        .is_some_and(|settings| settings.rules_enabled)
}

/// `messages` in runs of consecutive messages of one task, in order.
fn by_task(messages: Vec<Message>) -> Vec<(String, Vec<Message>)> {
    let mut runs: Vec<(String, Vec<Message>)> = Vec::new();
    for message in messages {
        match runs.last_mut() {
            Some((task_id, run)) if *task_id == message.task_id => run.push(message),
            _ => runs.push((message.task_id.clone(), vec![message])),
        }
    }
    runs
}

/// What the new user queries carry besides their text, for the log: kinds
/// and counts only (`blocks:1,selected:1`), or `-`.
fn attached_summary(echoes: &[Message]) -> String {
    let parts: Vec<String> = echoes
        .iter()
        .filter_map(|echo| match &echo.message {
            Some(message::Message::UserQuery(query)) => {
                Some(attachments::summary(query, query.context.as_ref()))
            }
            _ => None,
        })
        .filter(|summary| !summary.is_empty())
        .collect();
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join(";")
    }
}

/// The first user query as the user typed it.
fn first_query(echoes: &[Message]) -> Option<String> {
    echoes.iter().find_map(|echo| match &echo.message {
        Some(message::Message::UserQuery(query)) => Some(query.query.clone()),
        _ => None,
    })
}

/// The conversation title: the first line of the first user query as the
/// user typed it (not as rendered with its attachments), cut to
/// [`TITLE_CHARS`] characters.
fn title(echoes: &[Message]) -> Option<String> {
    let query = echoes.iter().find_map(|echo| match &echo.message {
        Some(message::Message::UserQuery(query)) => Some(query.query.as_str()),
        _ => None,
    })?;
    let line = query.trim().lines().next()?.trim_end();
    (!line.is_empty()).then(|| line.chars().take(TITLE_CHARS).collect())
}

/// Why a turn failed: what the terminal is told, and the log's account of it.
struct Failure {
    finish: FinishError,
    /// `kind=<kind> provider=<name>`, then `status=<code>`, `cause="<text>"`
    /// (the server's own words: a connection error) or `cause_chars=<n>` (a
    /// provider's own error text, which can quote the conversation) when
    /// there is one. Never message contents, keys or the token.
    detail: String,
}

/// Longest cause text in a log line, in characters.
const LOG_CAUSE_CHARS: usize = 300;

impl Failure {
    fn new(finish: FinishError, kind: &str, provider: &ProviderConfig) -> Failure {
        Failure {
            finish,
            detail: format!("kind={kind} provider={}", provider.name),
        }
    }

    fn status(mut self, status: u16) -> Failure {
        self.detail.push_str(&format!(" status={status}"));
        self
    }

    fn cause(mut self, cause: &str) -> Failure {
        let cause: String = cause.chars().take(LOG_CAUSE_CHARS).collect();
        self.detail.push_str(&format!(" cause={cause:?}"));
        self
    }

    /// The window and what the tool specs take of it, in estimated tokens.
    fn counts(mut self, window: u32, spec_tokens: u32) -> Failure {
        self.detail
            .push_str(&format!(" window={window} spec_tokens={spec_tokens}"));
        self
    }

    /// The length of a text that may quote the conversation, not the text.
    fn cause_chars(mut self, cause: &str) -> Failure {
        self.detail
            .push_str(&format!(" cause_chars={}", cause.chars().count()));
        self
    }
}

/// What a turn offers the model, and the window left for its messages.
struct Offer {
    /// Every tool spec the request carries: the built-in and extra tools,
    /// `update_todos`, the MCP tools and `read_mcp_resource` (none for a
    /// summary request).
    specs: Vec<ToolSpec>,
    /// The MCP listing within its share.
    mcp: mcp::McpCatalogue,
    /// Estimated tokens of the turn's tool specs, measured on their
    /// serialised form (also for a summary request, which sends none).
    spec_tokens: u32,
    /// The least `messages_window` the turn can be answered in
    /// (`least_window`).
    least: u32,
    /// The turn's window less `spec_tokens`: the one window every share of
    /// the messages is taken from (the budget, the rules allowance, the
    /// summary's size).
    messages_window: u32,
}

/// The tools turn `turn` offers within `window` (`budget::context_window`):
/// the built-in ones first, then the MCP tools within a fifth of what those
/// leave, and never so many that less than `least` would be left. A
/// summary request (`/compact`) sends none, but its window for messages is
/// the one the next turns will have, so its rules and summary are sized
/// for them.
fn offer(turn: &Turn, window: u32, least: u32) -> Offer {
    let mut specs = Vec::new();
    if turn.offers_tools {
        specs = tools::specs(&turn.supported_tools);
    }
    if turn.todos_ui {
        specs.push(todos::spec());
    }
    // MCP tool specs take at most a fifth of the window the built-in tools
    // leave, so a server with very many tools cannot make every request too
    // large, nor leave too little for the conversation.
    let left = window.saturating_sub(budget::spec_tokens(&specs));
    let above_least = (left.saturating_sub(least) as usize).saturating_mul(budget::CHARS_PER_TOKEN);
    let mcp = turn.mcp.within(mcp_share(left).min(above_least));
    specs.extend(mcp.specs());
    let spec_tokens = budget::spec_tokens(&specs);
    if matches!(turn.kind, TurnKind::Summarize { .. }) {
        specs.clear();
    }
    Offer {
        specs,
        mcp,
        spec_tokens,
        least,
        messages_window: window.saturating_sub(spec_tokens),
    }
}

/// Estimated tokens a conversation needs besides the system prompt: below
/// that, beside the tools, the model's window is too small for the agent.
const MIN_CONVERSATION_TOKENS: u32 = 1_000;

/// The least window, in estimated tokens, the messages of a turn need
/// beside its tools: the prompt the system message starts with and
/// [`MIN_CONVERSATION_TOKENS`].
fn least_window(prompts_dir: Option<&std::path::Path>) -> u32 {
    usage::saturate(usage::estimate_tokens(context::prompt_chars(prompts_dir)))
        .saturating_add(MIN_CONVERSATION_TOKENS)
}

/// Prepares the chat and runs the provider rounds. The outer error means the
/// response was dropped; the inner one is how the turn failed. `window` is
/// the turn's context window (`budget::context_window`), `offer` the tools
/// offered and what they leave of it.
async fn respond(
    config: &Config,
    providers: &Providers,
    turn: &Turn,
    rules: &rules::Selection,
    window: u32,
    offer: &Offer,
    output: &mut Output,
) -> Result<Result<(), Failure>, Closed> {
    let (provider_config, model) = config.resolve_model(&turn.wire_model);
    if let TurnKind::Unsupported(name) = &turn.kind {
        return Ok(Err(Failure::new(
            FinishError::Internal(format!(
                "This build's server does not support \"{name}\" yet."
            )),
            "unsupported_input",
            provider_config,
        )));
    }
    if turn.history.is_empty() {
        return Ok(Err(Failure::new(
            FinishError::Internal(
                "There is nothing to answer: the request holds no message the model can read."
                    .to_owned(),
            ),
            "nothing_to_answer",
            provider_config,
        )));
    }
    let mcp = &offer.mcp;
    // The project's rule files get the same share of the messages' window
    // as the Drive rules.
    let project_files = turn.context.as_ref().map_or(0, context::project_file_count);
    let project_within = context::ProjectFiles::Within(
        rules::allowance(offer.messages_window).min(context::PROJECT_RULES_CHARS),
    );
    // Where the newest system message holds its environment section.
    let environment_range = std::sync::Mutex::new(None);
    let chat_messages = |rules_section: Option<&str>, project: context::ProjectFiles| {
        let (mut system, range) = context::system_message_parts(
            config.prompts_dir.as_deref(),
            turn.context.as_ref(),
            project,
            rules_section,
        );
        *environment_range
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = range;
        if let Some(section) = mcp.system_section() {
            system.push('\n');
            system.push_str(&section);
        }
        if turn.cli.is_some() {
            system.push('\n');
            system.push_str(&command_view_section(turn));
        }
        let mut messages = Vec::with_capacity(turn.history.len() + 1);
        messages.push(ChatMessage {
            role: Role::System,
            content: system,
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        });
        messages.extend(turn.history.iter().cloned());
        messages
    };
    // The tool specs go with every request, so the messages are budgeted
    // against what they leave of the window. A window that leaves too
    // little beside them is reported rather than sent; so is a summary
    // request (`/compact`) whose next turns would get such a window, or
    // one whose window leaves no room for a summary of useful size.
    let summary_chars = compact::summary_chars(offer.messages_window);
    let summary_request = matches!(turn.kind, TurnKind::Summarize { .. });
    if offer.spec_tokens > 0 && offer.messages_window < offer.least {
        return Ok(Err(Failure::new(
            FinishError::Internal(format!(
                "This model's context window is too small for the agent's tools: the \
                 window is {window} tokens, the tool descriptions take about {} of them, and \
                 the prompt and a conversation need at least {} more. Use a model with \
                 a larger window, or set this model's context_window to its real size if it \
                 is larger.",
                offer.spec_tokens, offer.least
            )),
            "window_too_small",
            provider_config,
        )
        .counts(window, offer.spec_tokens)));
    }
    if summary_request && summary_chars.is_none() {
        return Ok(Err(Failure::new(
            FinishError::Internal(format!(
                "This model's context window is too small to summarise the conversation: \
                 the window is {window} tokens, which leaves no room for a summary of at \
                 least {} characters. Use a model with a larger window, or set this \
                 model's context_window to its real size if it is larger.",
                compact::MIN_SUMMARY_CHARS
            )),
            "window_too_small",
            provider_config,
        )
        .counts(window, offer.spec_tokens)));
    }
    // The summariser has the whole window (it is offered no tools); its
    // summary goes into the messages' window. None when that window has no
    // room for a summary: auto-compaction then leaves turns out instead.
    let summary_model = summary_chars.map(|summary_chars| compact::SummaryModel {
        id: &model.id,
        context_window: window,
        prompts_dir: config.prompts_dir.as_deref(),
        summary_chars,
    });
    if let (TurnKind::Summarize { prompt }, Some(summary_model)) = (&turn.kind, &summary_model) {
        let system = chat_messages(rules.section.as_deref(), project_within).swap_remove(0);
        return compact_conversation(
            providers,
            provider_config,
            model,
            summary_model,
            turn,
            prompt.as_deref(),
            &system,
            output,
        )
        .await;
    }
    let specs = offer.specs.clone();
    let window = offer.messages_window;
    let mut rules_section = rules.section.as_deref();
    let mut messages = chat_messages(rules_section, project_within);
    history::lead_into_new_messages(&mut messages);
    let mut dropped = budget::dropped(&messages, window);
    // The rules are within their allowance, but the rest of the request may
    // still leave no room for them: then once more without them, a note in
    // their place; the Drive rules first, then the project's rule files.
    if dropped.is_err() && rules.kept > 0 {
        tracing::info!(
            "rules_left_out_for_window request={} count={}",
            output.request_id,
            rules.kept
        );
        rules_section = Some(rules::LEFT_OUT_FOR_WINDOW);
        messages = chat_messages(rules_section, project_within);
        history::lead_into_new_messages(&mut messages);
        dropped = budget::dropped(&messages, window);
    }
    if dropped.is_err() && project_files > 0 {
        tracing::info!(
            "project_rules_left_out_for_window request={} count={project_files}",
            output.request_id
        );
        messages = chat_messages(rules_section, context::ProjectFiles::LeftOut);
        history::lead_into_new_messages(&mut messages);
        dropped = budget::dropped(&messages, window);
    }
    let Ok(dropped) = dropped else {
        return Ok(Err(Failure::new(
            FinishError::ContextWindowExceeded,
            "context_budget",
            provider_config,
        )));
    };
    // Whole turns would be left out: summarised first, when allowed. The
    // summarised part is sized so that the largest summary the summariser
    // may return, with the todo list after it, fits beside the kept part;
    // when no such cut exists, the cut `fit` would make.
    let auto_summary = summary_model.as_ref().filter(|_| config.agent.auto_compact);
    if dropped > 0 && config.agent.auto_compact && summary_model.is_none() {
        tracing::info!(
            "auto_compact_skipped request={} reason=window_too_small",
            output.request_id
        );
    }
    if let (true, Some(summary_model)) = (dropped > 0, auto_summary) {
        let reserve = summary_reserve(&turn.todos, summary_model.summary_chars);
        let summarised = budget::dropped(&messages, window.saturating_sub(reserve))
            .unwrap_or(dropped)
            .max(dropped);
        let compacted = auto_compact(
            providers,
            provider_config,
            summary_model,
            turn,
            &messages,
            summarised,
            output,
        )
        .await?;
        if let Some(compacted) = compacted {
            messages = compacted;
            history::lead_into_new_messages(&mut messages);
        }
    }
    // Shortens what is still too long (tool outputs, then whole turns:
    // without a summary, as before). A summary at the start stays while
    // it fits beside the newest turn: `fit` drops the kept turns after it
    // first. When it cannot stay, it goes before any of them, so no turn
    // that fits without it is lost to it. Either is left out of
    // this request only: the terminal keeps them, and the next request's
    // summary names the same first kept message, so they come back when
    // there is room. A summary is not summarised again on its own
    // (`auto_compact`), so a newest turn near the budget does not cost a
    // summary per request.
    if budget::fit(&mut messages, window).is_err() {
        return Ok(Err(Failure::new(
            FinishError::ContextWindowExceeded,
            "context_budget",
            provider_config,
        )));
    }
    history::lead_into_new_messages(&mut messages);
    // The section is passed by position, checked here, never searched for.
    let environment = environment_range
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .filter(|range| {
            messages.first().is_some_and(|first| {
                first.role == Role::System
                    && first
                        .content
                        .get(range.clone())
                        .is_some_and(|section| section.starts_with(context::ENVIRONMENT_HEADING))
            })
        });
    let conversation = (!turn.conversation_id.is_empty())
        .then(|| format!("{}\u{1f}{}", turn.conversation_id, turn.task_id));
    let mut chat = ChatRequest {
        model: model.id.clone(),
        messages,
        tools: specs,
        max_tokens: None,
        continuity: crate::provider::Continuity {
            conversation,
            environment,
        },
    };

    let mut todo_lists = turn.todos.clone();
    let mut repairs = 0;
    let mut server_rounds = 0;
    loop {
        // A repair round adds the failed round and its answers to the chat,
        // a server-answered round its calls and their answers.
        if (repairs > 0 || server_rounds > 0) && budget::fit(&mut chat.messages, window).is_err() {
            return Ok(Err(Failure::new(
                FinishError::ContextWindowExceeded,
                "context_budget",
                provider_config,
            )));
        }
        output.start_round();
        let mut round = match provider_round(providers, provider_config, &chat, output).await? {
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
        if round.text.is_empty() && round.calls.is_empty() {
            return Ok(Err(Failure::new(
                FinishError::Internal(format!(
                    "{} returned an empty response",
                    provider_config.name
                )),
                "empty_response",
                provider_config,
            )));
        }
        // Every call needs an id its answer can name.
        for call in &mut round.calls {
            if call.id.is_empty() {
                call.id = events::new_id();
            }
        }
        let steps = match round
            .calls
            .iter()
            .map(|call| read_call(call, turn, mcp))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(steps) => steps,
            Err(error) => {
                if repairs == MAX_REPAIR_ROUNDS {
                    for call in &round.calls {
                        if let Err(error) = read_call(call, turn, mcp) {
                            log_unusable("tool_call_unusable", call, &error, &output.request_id);
                        }
                    }
                    return Ok(Err(Failure::new(
                        FinishError::Internal(format!(
                            "The model kept producing invalid tool calls: {error}"
                        )),
                        "invalid_tool_calls",
                        provider_config,
                    )));
                }
                repairs += 1;
                ask_for_repair(&mut chat, round, turn, mcp, &output.request_id);
                continue;
            }
        };
        // Calls go out in the model's order. Todo updates are answered here;
        // other calls are the terminal's, whose results come with the next
        // request, so the turn ends with them.
        let runs_in_the_terminal = steps.iter().any(|step| matches!(step, Step::Client(_)));
        let mut answers = Vec::new();
        for step in steps {
            match step {
                Step::Client(call) => output.tool_call(call).await?,
                Step::Todos { id, todos } => {
                    answers.push(output.todo_update(&mut todo_lists, &id, todos).await?);
                }
            }
        }
        if runs_in_the_terminal || answers.is_empty() {
            return Ok(Ok(()));
        }
        server_rounds += 1;
        if server_rounds == MAX_SERVER_ROUNDS {
            tracing::info!(
                "server_rounds_limit request={} rounds={server_rounds}",
                output.request_id
            );
            output
                .notice(format!(
                    "Stopped: the model only updated its todo list {MAX_SERVER_ROUNDS} times \
                     in a row. Say \"continue\" to let it go on."
                ))
                .await?;
            return Ok(Ok(()));
        }
        chat.messages.push(ChatMessage {
            role: Role::Assistant,
            content: round.text,
            tool_calls: round.calls,
            tool_call_id: None,
            images: Vec::new(),
        });
        chat.messages.extend(answers);
        output.after_server_round();
    }
}

/// `/compact`: summarises the conversation (everything the model would be
/// given, from the newest earlier summary on) and writes the summary as one
/// summarization message, which later requests start from. A failure is
/// reported in-band like any provider failure, and nothing is written, so
/// the conversation stays whole. `system` is the turn's system message,
/// for the estimate of what the conversation takes after the summary.
#[allow(clippy::too_many_arguments)]
async fn compact_conversation(
    providers: &Providers,
    provider_config: &ProviderConfig,
    model: &ModelConfig,
    summary_model: &compact::SummaryModel<'_>,
    turn: &Turn,
    prompt: Option<&str>,
    system: &ChatMessage,
    output: &mut Output,
) -> Result<Result<(), Failure>, Closed> {
    let started = Instant::now();
    // The "continue" the server adds after an assistant message is not
    // part of the conversation.
    let messages = match (turn.history.split_last(), turn.user_sources.last()) {
        (Some((last, earlier)), Some(None))
            if last.role == Role::User && last.content == history::CONTINUE =>
        {
            earlier
        }
        _ => &turn.history[..],
    };
    let summary = summarize(
        providers,
        provider_config,
        summary_model,
        messages,
        prompt,
        output,
    )
    .await?;
    let summary = match summary {
        Ok(summary) => summary,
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
    tracing::info!(
        "conversation_compacted request={} kind=manual messages={} summary_chars={}",
        output.request_id,
        messages.len(),
        summary.text.chars().count()
    );
    let mut summary_message = history::summary_message(&summary.text);
    history::add_current_todos(&mut summary_message, &turn.todos);
    output.context_after_summary =
        Some(usage::estimate_message(system) + usage::estimate_message(&summary_message));
    output
        .summary(
            &summary,
            started.elapsed(),
            history::SUMMARY_DATA.to_owned(),
        )
        .await?;
    Ok(Ok(()))
}

/// Summarises the first `dropped` messages after the system message of
/// `messages`, which the budget would leave out, and writes the summary as
/// a summarization message naming the first message kept; returns the
/// messages with the summary in place of those. None when the turn falls
/// back to leaving them out: in a CLI sub-task (its messages follow the
/// root's in the conversation, so no summary placed there could stand
/// before them), when the kept part does not start at a message of the
/// history, or when the summary fails (one warn line, no content).
async fn auto_compact(
    providers: &Providers,
    provider_config: &ProviderConfig,
    summary_model: &compact::SummaryModel<'_>,
    turn: &Turn,
    messages: &[ChatMessage],
    dropped: usize,
    output: &mut Output,
) -> Result<Option<Vec<ChatMessage>>, Closed> {
    if turn.cli.is_some() {
        return Ok(None);
    }
    let (system, rest) = messages.split_first().expect("the system message");
    let (part, kept) = rest.split_at(dropped);
    // Only the newest summary would be summarised again: nothing was added
    // to what it covers, so it stays (and `fit` leaves it out if it must).
    if part.iter().all(history::is_summary_message) {
        tracing::info!(
            "auto_compact_skipped request={} reason=nothing_new",
            output.request_id
        );
        return Ok(None);
    }
    // The kept part starts at a user message (`budget::fit` drops whole
    // turns); its source is the one after the part's own user messages.
    let users = part
        .iter()
        .filter(|message| message.role == Role::User)
        .count();
    let Some(keep_from) = turn.user_sources.get(users).cloned().flatten() else {
        return Ok(None);
    };
    let started = Instant::now();
    let summary = summarize(
        providers,
        provider_config,
        summary_model,
        part,
        None,
        output,
    )
    .await?;
    let summary = match summary {
        Ok(summary) => summary,
        Err(error) => {
            tracing::warn!(
                "auto_compact_failed request={} kind={} provider={}; leaving {dropped} messages out instead",
                output.request_id,
                provider_error_kind(&error),
                provider_config.name
            );
            return Ok(None);
        }
    };
    tracing::info!(
        "conversation_compacted request={} kind=auto messages={dropped} summary_chars={}",
        output.request_id,
        summary.text.chars().count()
    );
    output
        .summary(
            &summary,
            started.elapsed(),
            format!(
                "{}{}{keep_from}",
                history::SUMMARY_DATA,
                history::SUMMARY_KEEP_FROM
            ),
        )
        .await?;
    let mut compacted = Vec::with_capacity(kept.len() + 2);
    compacted.push(system.clone());
    let mut summary_message = history::summary_message(&summary.text);
    history::add_current_todos(&mut summary_message, &turn.todos);
    compacted.push(summary_message);
    compacted.extend(kept.iter().cloned());
    Ok(Some(compacted))
}

/// Window tokens to keep free for a summary in place of the summarised
/// part: the longest summary the summariser returns, with its note and the
/// current todo list, by the budget's estimate, over the budget's 80 % share
/// of the window.
fn summary_reserve(todos: &TodoLists, summary_chars: usize) -> u32 {
    let mut largest = history::summary_message(&"s".repeat(summary_chars));
    history::add_current_todos(&mut largest, todos);
    let tokens = usage::estimate_message(&largest).saturating_mul(5) / 4;
    u32::try_from(tokens).unwrap_or(u32::MAX)
}

/// Asks the turn's provider for a summary of `messages`, giving up as soon
/// as the response is dropped.
async fn summarize(
    providers: &Providers,
    provider_config: &ProviderConfig,
    summary_model: &compact::SummaryModel<'_>,
    messages: &[ChatMessage],
    prompt: Option<&str>,
    output: &Output,
) -> Result<Result<compact::Summary, ProviderError>, Closed> {
    let provider = providers.get(&provider_config.name);
    tokio::select! {
        _ = output.sender.closed() => Err(Closed),
        summary = compact::summarize(provider.as_ref(), summary_model, messages, prompt) => Ok(summary),
    }
}

/// The kind of a provider failure, for a log line: never its text.
fn provider_error_kind(error: &ProviderError) -> &'static str {
    match error {
        ProviderError::InvalidApiKey => "invalid_api_key",
        ProviderError::Unavailable(_) => "unreachable",
        ProviderError::Status { .. } => "http_status",
        ProviderError::ContextWindowExceeded => "context_window",
        ProviderError::Other(_) => "provider_error",
        ProviderError::Server(_) => "server_error",
    }
}

/// One model call, read.
enum Step {
    /// A call the terminal runs.
    Client(ToolCall),
    /// An `update_todos` call, which the server answers itself.
    Todos { id: String, todos: Vec<todos::Todo> },
}

/// A model call -> what to do with it. Err text is for the model.
/// `update_todos` exists only when the terminal shows todos; otherwise it is
/// an unknown function like any other (logged as `not_offered`).
fn read_call(
    call: &ToolCallRequest,
    turn: &Turn,
    mcp: &mcp::McpCatalogue,
) -> Result<Step, CallError> {
    if turn.todos_ui && call.name == todos::UPDATE_TODOS {
        return Ok(Step::Todos {
            id: call.id.clone(),
            todos: todos::parse(&call.arguments)?,
        });
    }
    if !turn.offers_tools {
        return Err(CallError::new(
            RepairKind::NotOffered,
            format!("There is no tool named {:?} here.", call.name),
        ));
    }
    match turn.cli.as_ref().filter(|cli| !cli.command_id.is_empty()) {
        Some(cli) => tools::parse_call(
            &tools::for_command(call, &cli.command_id),
            &turn.supported_tools,
            mcp,
        ),
        None => tools::parse_call(call, &turn.supported_tools, mcp),
    }
    .map(Step::Client)
    // The model is told it does not exist; the log says it was not offered.
    .map_err(|error| {
        if call.name == todos::UPDATE_TODOS {
            CallError {
                kind: RepairKind::NotOffered,
                ..error
            }
        } else {
            error
        }
    })
}

/// The system message's note for a turn in a CLI sub-task: the user typed
/// in the view of a command that still runs, so only that view's tools exist.
fn command_view_section(turn: &Turn) -> String {
    let names = if turn.offers_tools {
        tools::offered_names(&turn.supported_tools)
    } else {
        Vec::new()
    };
    let tools = if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    };
    format!(
        "## Command view\n\nA command is running in the terminal and holds it; the user \
         wrote to you from that command's view. Only these tools exist here: {tools}. \
         Do not try to run other commands, make plans or todo lists, or ask questions \
         with a card: answer in text, or act on the running command with the tools listed.\n"
    )
}

/// Characters of MCP tool specs a model with `context_window` tokens is
/// offered: a fifth of the window at three characters per token.
fn mcp_share(context_window: u32) -> usize {
    (context_window as usize).saturating_mul(budget::CHARS_PER_TOKEN) / 5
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
    let mut reported = None;
    loop {
        let item = tokio::select! {
            _ = output.sender.closed() => return Err(Closed),
            item = stream.next() => item,
        };
        match item {
            None => {
                output.tally.answer(
                    reported
                        .unwrap_or_else(|| usage::estimate_call(chat, &round.text, &round.calls)),
                );
                return Ok(Ok(round));
            }
            Some(Err(error)) => return Ok(Err(error)),
            Some(Ok(ProviderEvent::Usage(usage))) => reported = Some(usage),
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
/// Each unusable call is logged as `tool_call_repaired` (`log_unusable`).
fn ask_for_repair(
    chat: &mut ChatRequest,
    round: Round,
    turn: &Turn,
    mcp: &mcp::McpCatalogue,
    request_id: &str,
) {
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
            content: match read_call(call, turn, mcp) {
                Err(error) => {
                    log_unusable("tool_call_repaired", call, &error, request_id);
                    error.message
                }
                Ok(_) => "Not run, because another tool call in the same response was \
                          invalid. Call it again if it is still needed."
                    .to_owned(),
            },
            tool_calls: Vec::new(),
            tool_call_id: Some(call.id.clone()),
            images: Vec::new(),
        })
        .collect();
    chat.messages.push(ChatMessage {
        role: Role::Assistant,
        content: round.text,
        tool_calls: calls,
        tool_call_id: None,
        images: Vec::new(),
    });
    chat.messages.extend(answers);
}

/// Logs an unusable model call as `<event> request=<id> kind=<kind>
/// tool=<function>`: kinds only, never the arguments, an MCP tool's name or
/// the model's text. `tool_call_repaired` when the model is asked again,
/// `tool_call_unusable` when the last repair round ends the turn.
fn log_unusable(event: &str, call: &ToolCallRequest, error: &CallError, request_id: &str) {
    let kind = error.kind.as_str();
    let tool = tools::repair_tool(call);
    tracing::info!("{event} request={request_id} kind={kind} tool={tool}");
}

/// How a provider failure ends the turn, after telling the user what the
/// provider did when the finish reason alone would not say it.
async fn report_provider_error(
    error: ProviderError,
    provider_config: &ProviderConfig,
    model: &ModelConfig,
    output: &mut Output,
) -> Result<Failure, Closed> {
    let name = &provider_config.name;
    Ok(match error {
        ProviderError::InvalidApiKey => Failure::new(
            FinishError::InvalidApiKey {
                provider: name.clone(),
                model: model.id.clone(),
            },
            "invalid_api_key",
            provider_config,
        )
        .status(401),
        ProviderError::Unavailable(cause) => {
            output
                .notice(format!("Could not reach {name}: {cause}"))
                .await?;
            Failure::new(FinishError::LlmUnavailable, "unreachable", provider_config).cause(&cause)
        }
        ProviderError::Status { status, message } if status == 429 || status >= 500 => {
            output.notice(format!("{name} answered {message}")).await?;
            Failure::new(FinishError::LlmUnavailable, "http_status", provider_config).status(status)
        }
        ProviderError::Status { status, message } => Failure::new(
            FinishError::Internal(message),
            "http_status",
            provider_config,
        )
        .status(status),
        ProviderError::ContextWindowExceeded => Failure::new(
            FinishError::ContextWindowExceeded,
            "context_window",
            provider_config,
        ),
        // An error the provider sent inside its stream, in its own words:
        // the user is shown it, the log gets its length only.
        ProviderError::Other(message) => Failure::new(
            FinishError::Internal(message.clone()),
            "provider_error",
            provider_config,
        )
        .cause_chars(&message),
        // The server's own words (a key variable's name, a limit): logged.
        ProviderError::Server(message) => Failure::new(
            FinishError::Internal(message.clone()),
            "server_error",
            provider_config,
        )
        .cause(&message),
    })
}
