//! Streaming client for OpenAI-compatible chat-completions APIs.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde_json::{json, Value};

use super::{
    CallUsage, ChatMessage, ChatRequest, Provider, ProviderError, ProviderEvent, ProviderStream,
    Role, ToolCallRequest,
};
use crate::config::{ConfigError, MaxTokensField, ProviderConfig};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const ERROR_BODY_CHARS: usize = 300;
/// Bytes of an error body that are read; enough for 300 characters of any width.
const ERROR_BODY_BYTES: usize = ERROR_BODY_CHARS * 4;

/// Bounds on what one provider response may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamLimits {
    /// Longest stream line, in bytes.
    pub line_bytes: usize,
    /// Longest arguments of one tool call, in bytes.
    pub argument_bytes: usize,
    /// Most tool calls in one response.
    pub tool_calls: usize,
}

impl Default for StreamLimits {
    fn default() -> Self {
        StreamLimits {
            line_bytes: 8 * 1024 * 1024,
            argument_bytes: 8 * 1024 * 1024,
            tool_calls: 64,
        }
    }
}

/// One configured OpenAI-compatible provider.
pub struct OpenAiProvider {
    name: String,
    /// The base URL without a trailing slash.
    base_url: String,
    /// Kept whole so a key from the environment is read when a request is made.
    config: ProviderConfig,
    client: reqwest::Client,
    idle_timeout: Duration,
    limits: StreamLimits,
    /// How many more requests go without asking for usage
    /// (`stream_options`): 0 asks; `u32::MAX` never asks again, after a
    /// rejection that named the option; [`USAGE_REPROBE_AFTER`] after a
    /// rejection that did not, which may have been about something else.
    usage_off: AtomicU32,
}

// The configuration holds the API key, so only the harmless fields are shown.
impl fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiProvider")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("idle_timeout", &self.idle_timeout)
            .finish_non_exhaustive()
    }
}

impl OpenAiProvider {
    pub fn new(config: &ProviderConfig) -> Result<Self, ConfigError> {
        Self::with_idle_timeout(config, config.idle_timeout)
    }

    /// Like `new`, with a custom limit for how long a response may stay silent.
    pub fn with_idle_timeout(
        config: &ProviderConfig,
        idle_timeout: Duration,
    ) -> Result<Self, ConfigError> {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            // A redirect or a proxy would send the request to a host that is
            // not a configured base URL.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|error| {
                ConfigError::Invalid(format!(
                    "provider {:?}: cannot build the HTTP client: {error}",
                    config.name
                ))
            })?;
        Ok(OpenAiProvider {
            name: config.name.clone(),
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            config: config.clone(),
            client,
            idle_timeout,
            limits: StreamLimits::default(),
            usage_off: AtomicU32::new(0),
        })
    }

    /// The same provider with other bounds on a response.
    pub fn with_limits(mut self, limits: StreamLimits) -> Self {
        self.limits = limits;
        self
    }

    fn idle_error(&self) -> ProviderError {
        idle_error(&self.name, self.idle_timeout)
    }

    /// The field model `model_id` takes for a limit on its answer.
    fn max_tokens_field(&self, model_id: &str) -> MaxTokensField {
        self.config
            .models
            .iter()
            .find(|model| model.id == model_id)
            .map_or_else(MaxTokensField::default, |model| model.max_tokens_field)
    }
}

/// Longest connection error text, in characters.
const CONNECTION_ERROR_CHARS: usize = 200;

/// A connection failure in the server's own words, for the user and the
/// log: reqwest's text ("error sending request") and its causes, which say
/// why (connection refused, a DNS failure, a timeout, a TLS error); never
/// the URL, which `without_url` removes and `base_url` scrubs from a cause
/// that would quote it; at most [`CONNECTION_ERROR_CHARS`] characters.
fn connection_error(error: reqwest::Error, base_url: &str) -> ProviderError {
    ProviderError::Unavailable(connection_cause(error, base_url))
}

/// The text of [`connection_error`].
pub(crate) fn connection_cause(error: reqwest::Error, base_url: &str) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        let part = cause.to_string();
        if !part.is_empty() && !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = cause.source();
    }
    if !base_url.is_empty() {
        text = text.replace(base_url, "the provider's address");
    }
    text.chars().take(CONNECTION_ERROR_CHARS).collect()
}

fn idle_error(name: &str, limit: Duration) -> ProviderError {
    ProviderError::Unavailable(format!("no data from {name} for {} s", limit.as_secs()))
}

/// The request's JSON body. With `usage`, the stream is asked to end with
/// the call's token counts (`stream_options.include_usage`). A limit on the
/// answer goes in `max_tokens_field`, the field the model takes.
fn request_body(request: &ChatRequest, usage: bool, max_tokens_field: MaxTokensField) -> Value {
    let mut body = json!({
        "model": request.model,
        "stream": true,
        "messages": merge_user_turns(&request.messages)
            .iter()
            .map(message_json)
            .collect::<Vec<_>>(),
    });
    if usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    if let Some(max_tokens) = request.max_tokens {
        body[max_tokens_field.name()] = json!(max_tokens);
    }
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(super::ToolSpec::wire_json)
            .collect();
    }
    body
}

/// `messages` with every run of adjacent user messages made one: their
/// texts joined by a blank line, their images in order. Chat templates of
/// some local models (Mistral-Instruct, Gemma, Llama-2-chat on vLLM,
/// llama.cpp or TGI) reject two user messages in a row, which the history
/// holds after a closed CLI sub-task's transcript or after a summary.
/// Done here, as the request is serialised, because the turn keeps one
/// entry per history user message (`Turn::user_sources`) until then.
fn merge_user_turns(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut merged: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    for message in messages {
        match merged.last_mut() {
            Some(last) if last.role == Role::User && message.role == Role::User => {
                last.content.push_str("\n\n");
                last.content.push_str(&message.content);
                last.images.extend(message.images.iter().cloned());
            }
            _ => merged.push(message.clone()),
        }
    }
    merged
}

fn message_json(message: &ChatMessage) -> Value {
    let role = match message.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    // Strict providers want no text as null, not "", beside tool calls.
    let content = if !message.images.is_empty() {
        // Images go as content parts after the text, as data URLs.
        let mut parts = vec![json!({"type": "text", "text": message.content})];
        parts.extend(message.images.iter().map(|image| {
            json!({
                "type": "image_url",
                "image_url": {"url": format!("data:{};base64,{}", image.mime, image.base64)},
            })
        }));
        Value::Array(parts)
    } else if message.content.is_empty() && !message.tool_calls.is_empty() {
        Value::Null
    } else {
        json!(message.content)
    };
    let mut value = json!({"role": role, "content": content});
    if !message.tool_calls.is_empty() {
        value["tool_calls"] = message
            .tool_calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {"name": call.name, "arguments": call.arguments},
                })
            })
            .collect();
    }
    if let Some(id) = &message.tool_call_id {
        value["tool_call_id"] = json!(id);
    }
    value
}

/// Maps a non-success status and its body to the error the turn reports.
fn status_error(status: reqwest::StatusCode, body: &str) -> ProviderError {
    match status.as_u16() {
        401 => ProviderError::InvalidApiKey,
        400 if mentions_context_limit(body) => ProviderError::ContextWindowExceeded,
        code => ProviderError::Status {
            status: code,
            message: format!(
                "{status}: {}",
                body.chars().take(ERROR_BODY_CHARS).collect::<String>()
            ),
        },
    }
}

fn mentions_context_limit(body: &str) -> bool {
    let body = body.to_lowercase();
    body.contains("context")
        && (body.contains("length") || body.contains("window") || body.contains("token"))
}

/// The start of an error response body. Reading stops at a size cap, at the end of the
/// body or when `limit` has passed, whichever comes first.
async fn read_error_body(response: reqwest::Response, limit: Duration) -> String {
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    let read = async {
        while body.len() < ERROR_BODY_BYTES {
            match stream.next().await {
                Some(Ok(bytes)) => body.extend_from_slice(&bytes),
                _ => break,
            }
        }
    };
    // A timeout just means the body is used as far as it arrived.
    let _ = tokio::time::timeout(limit, read).await;
    String::from_utf8_lossy(&body).into_owned()
}

impl OpenAiProvider {
    /// Posts `request`: the response when its status is a success, else
    /// the status with the start of the body.
    async fn post(
        &self,
        request: &ChatRequest,
        key: Option<&str>,
        usage: bool,
    ) -> Result<Result<reqwest::Response, (reqwest::StatusCode, String)>, ProviderError> {
        let mut http = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(request_body(request, usage, self.max_tokens_field(&request.model)).to_string());
        if let Some(key) = key {
            http = http.bearer_auth(key);
        }
        let response = match tokio::time::timeout(self.idle_timeout, http.send()).await {
            Err(_) => return Err(self.idle_error()),
            Ok(Err(error)) => return Err(connection_error(error, &self.base_url)),
            Ok(Ok(response)) => response,
        };
        let status = response.status();
        if status.is_success() {
            return Ok(Ok(response));
        }
        let body = read_error_body(response, self.idle_timeout).await;
        // The body may quote the conversation (attached content, an
        // image's data URL), so only its size is logged, at any level.
        tracing::debug!(
            "provider {} answered {status} with a {} bytes body",
            self.name,
            body.len()
        );
        Ok(Err((status, body)))
    }
}

/// A rejection that may be the provider refusing `stream_options`, an
/// unknown field to some OpenAI-compatible servers: a 400 or 422 that is
/// not about the context window.
fn may_reject_usage(status: reqwest::StatusCode, body: &str) -> bool {
    matches!(status.as_u16(), 400 | 422) && !mentions_context_limit(body)
}

/// Whether a rejection's text names the usage option.
fn names_usage_option(body: &str) -> bool {
    body.contains("stream_options") || body.contains("include_usage")
}

/// Requests made without asking for usage after a rejection that did not
/// name the option, before it is asked for again.
const USAGE_REPROBE_AFTER: u32 = 20;

#[async_trait]
impl Provider for OpenAiProvider {
    async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        let key = self
            .config
            .resolved_api_key()
            .map_err(|error| ProviderError::Server(format!("provider {:?}: {error}", self.name)))?;
        // One fewer request to go without asking (never below 0, and
        // "never again" stays).
        let off = self
            .usage_off
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |off| match off {
                0 | u32::MAX => None,
                n => Some(n - 1),
            })
            .unwrap_or_else(|off| off);
        let usage = off == 0;
        let mut answer = self.post(&request, key.as_deref(), usage).await?;
        // Asked once more without usage; if that is taken, usage is not
        // asked for again (the turn estimates it instead): for good when
        // the rejection named the option, else for the next
        // `USAGE_REPROBE_AFTER` requests, as it may have been about
        // something else.
        if let Err((status, body)) = &answer {
            if usage && may_reject_usage(*status, body) {
                let named = names_usage_option(body);
                answer = self.post(&request, key.as_deref(), false).await?;
                if answer.is_ok() && named {
                    self.usage_off.store(u32::MAX, Ordering::Relaxed);
                    tracing::info!(
                        "provider {} does not take stream_options; usage is estimated from now on",
                        self.name
                    );
                } else if answer.is_ok() {
                    self.usage_off.store(USAGE_REPROBE_AFTER, Ordering::Relaxed);
                    tracing::info!(
                        "provider {} took a request only without stream_options; usage is \
                         estimated for the next {USAGE_REPROBE_AFTER} requests",
                        self.name
                    );
                }
            }
        }
        let response = answer.map_err(|(status, body)| status_error(status, &body))?;
        let state = StreamState {
            name: self.name.clone(),
            base_url: self.base_url.clone(),
            idle_timeout: self.idle_timeout,
            body: response.bytes_stream().boxed(),
            buffer: Vec::new(),
            pending: VecDeque::new(),
            tool_calls: Vec::new(),
            limits: self.limits,
            finished: false,
        };
        Ok(futures::stream::unfold(state, StreamState::next_item).boxed())
    }
}

/// A tool call whose fragments are still arriving.
struct PartialToolCall {
    /// The stream's `index` for the call, when it gives one.
    index: Option<u64>,
    id: String,
    name: String,
    arguments: String,
}

struct StreamState {
    name: String,
    /// For scrubbing from a connection error (`connection_error`).
    base_url: String,
    idle_timeout: Duration,
    body: BoxStream<'static, reqwest::Result<bytes::Bytes>>,
    /// Received bytes not yet forming a complete line.
    buffer: Vec<u8>,
    pending: VecDeque<Result<ProviderEvent, ProviderError>>,
    /// Tool calls in the order they started.
    tool_calls: Vec<PartialToolCall>,
    limits: StreamLimits,
    finished: bool,
}

impl StreamState {
    async fn next_item(mut self) -> Option<(Result<ProviderEvent, ProviderError>, Self)> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Some((item, self));
            }
            if self.finished {
                return None;
            }
            match tokio::time::timeout(self.idle_timeout, self.body.next()).await {
                Err(_) => self.fail(idle_error(&self.name, self.idle_timeout)),
                Ok(None) => {
                    // A last line may lack its newline.
                    if !self.buffer.is_empty() {
                        let line = std::mem::take(&mut self.buffer);
                        self.handle_line(&line);
                    }
                    self.finish();
                }
                Ok(Some(Err(error))) => {
                    let error = connection_error(error, &self.base_url);
                    self.fail(error)
                }
                Ok(Some(Ok(bytes))) => {
                    self.buffer.extend_from_slice(&bytes);
                    self.handle_buffered_lines();
                    if !self.finished && self.buffer.len() > self.limits.line_bytes {
                        self.fail_limit(format!(
                            "a line longer than {} bytes",
                            self.limits.line_bytes
                        ));
                    }
                }
            }
        }
    }

    fn fail(&mut self, error: ProviderError) {
        self.pending.push_back(Err(error));
        self.finished = true;
    }

    /// Ends the stream because the response broke one of the limits; what
    /// it streamed so far stays, its unfinished tool calls are dropped.
    fn fail_limit(&mut self, what: String) {
        self.tool_calls.clear();
        self.fail(ProviderError::Server(format!(
            "{} sent {what}; the response was cut off there.",
            self.name
        )));
    }

    /// Ends the stream normally, emitting the tool calls still being assembled.
    fn finish(&mut self) {
        self.flush_tool_calls();
        self.finished = true;
    }

    fn handle_buffered_lines(&mut self) {
        while !self.finished {
            let Some(end) = self.buffer.iter().position(|b| *b == b'\n') else {
                return;
            };
            if end > self.limits.line_bytes {
                self.fail_limit(format!(
                    "a line longer than {} bytes",
                    self.limits.line_bytes
                ));
                return;
            }
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            self.handle_line(&line);
        }
    }

    /// Handles one SSE line; only `data:` lines carry anything.
    fn handle_line(&mut self, line: &[u8]) {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches(['\n', '\r']);
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let data = data.trim();
        if data == "[DONE]" {
            self.finish();
            return;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            return;
        };
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            self.fail(ProviderError::Other(
                error_message(error)
                    .chars()
                    .take(ERROR_BODY_CHARS)
                    .collect(),
            ));
            return;
        }
        // With `include_usage` the counts come in a last chunk whose
        // `choices` is empty; some servers put them on other chunks too.
        let usage = chunk.get("usage").and_then(usage_event);
        if let Some(delta) = chunk
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|choice| choice.get("delta"))
        {
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    self.pending
                        .push_back(Ok(ProviderEvent::TextDelta(text.to_owned())));
                }
            }
            if let Some(fragments) = delta.get("tool_calls").and_then(Value::as_array) {
                for fragment in fragments {
                    if self.finished {
                        return;
                    }
                    self.add_tool_call_fragment(fragment);
                }
            }
        }
        if let Some(usage) = usage {
            self.pending.push_back(Ok(usage));
        }
        // `finish_reason` is not a reliable end of the tool calls (some
        // providers send an early or empty one), so they are emitted at
        // `[DONE]` or the end of the body.
    }

    /// Adds one fragment to the call it continues, or starts a new call.
    ///
    /// A fragment continues the latest call with the same `index` (any latest
    /// call when the stream gives no index), unless it brings an id other
    /// than that call's, or, without ids to compare, a name after that call's
    /// arguments already form a complete JSON value. Providers that number
    /// every call 0, or not at all, are told apart that way, while providers
    /// that repeat the name in every fragment of one call are not split.
    fn add_tool_call_fragment(&mut self, fragment: &Value) {
        let index = fragment.get("index").and_then(Value::as_u64);
        let id = fragment
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let function = fragment.get("function");
        let name = function
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let arguments = function
            .and_then(|f| f.get("arguments"))
            .and_then(Value::as_str)
            .unwrap_or("");

        let current = self
            .tool_calls
            .iter()
            .rposition(|call| index.is_none() || call.index == index);
        let continues = current.filter(|&position| {
            let call = &self.tool_calls[position];
            match id {
                Some(id) if !call.id.is_empty() => call.id == id,
                _ => name.is_none() || !is_complete_json(&call.arguments),
            }
        });
        let position = match continues {
            Some(position) => position,
            None => {
                if self.tool_calls.len() >= self.limits.tool_calls {
                    self.fail_limit(format!("more than {} tool calls", self.limits.tool_calls));
                    return;
                }
                self.tool_calls.push(PartialToolCall {
                    index,
                    id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                });
                self.tool_calls.len() - 1
            }
        };
        let call = &mut self.tool_calls[position];
        if call.id.is_empty() {
            if let Some(id) = id {
                call.id = id.to_owned();
            }
        }
        if call.name.is_empty() {
            if let Some(name) = name {
                call.name = name.to_owned();
            }
        }
        if call.arguments.len() + arguments.len() > self.limits.argument_bytes {
            self.fail_limit(format!(
                "tool call arguments longer than {} bytes",
                self.limits.argument_bytes
            ));
            return;
        }
        call.arguments.push_str(arguments);
    }

    fn flush_tool_calls(&mut self) {
        for call in std::mem::take(&mut self.tool_calls) {
            let id = if call.id.is_empty() {
                uuid::Uuid::new_v4().to_string()
            } else {
                call.id
            };
            self.pending
                .push_back(Ok(ProviderEvent::ToolCall(ToolCallRequest {
                    id,
                    name: call.name,
                    arguments: call.arguments,
                })));
        }
    }
}

/// The usage event of a chunk's `usage` object; None when it has no
/// prompt token count (null, or a server that counts only a total).
fn usage_event(usage: &Value) -> Option<ProviderEvent> {
    let count = |name: &str| {
        usage
            .get(name)
            .and_then(Value::as_u64)
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
    };
    // The cached part of the prompt: OpenAI's field, or the one some servers
    // (DeepSeek's) report instead.
    let cached = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .and_then(Value::as_u64)
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
        .or_else(|| count("prompt_cache_hit_tokens"));
    Some(ProviderEvent::Usage(CallUsage {
        prompt_tokens: count("prompt_tokens")?,
        completion_tokens: count("completion_tokens").unwrap_or(0),
        cache_read_tokens: cached.unwrap_or(0),
        ..Default::default()
    }))
}

/// True when `text` is one whole JSON value, so further fragments cannot
/// belong to it.
fn is_complete_json(text: &str) -> bool {
    let text = text.trim_end();
    (text.ends_with('}') || text.ends_with(']')) && serde_json::from_str::<Value>(text).is_ok()
}

/// The human-readable text of an `error` object (or bare string) from a stream.
fn error_message(error: &Value) -> String {
    match error {
        Value::String(message) => message.clone(),
        other => other
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| other.to_string(), str::to_owned),
    }
}

#[cfg(test)]
#[path = "openai_tests.rs"]
mod tests;
