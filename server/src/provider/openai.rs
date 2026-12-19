//! Streaming client for OpenAI-compatible chat-completions APIs.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde_json::{json, Value};

use super::{
    ChatMessage, ChatRequest, Provider, ProviderError, ProviderEvent, ProviderStream, Role,
    ToolCallRequest,
};
use crate::config::{ConfigError, ProviderConfig};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a response may stay silent before the stream is given up on.
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const ERROR_BODY_CHARS: usize = 300;
/// Bytes of an error body that are read; enough for 300 characters of any width.
const ERROR_BODY_BYTES: usize = ERROR_BODY_CHARS * 4;

/// One configured OpenAI-compatible provider.
pub struct OpenAiProvider {
    name: String,
    /// The base URL without a trailing slash.
    base_url: String,
    /// Kept whole so a key from the environment is read when a request is made.
    config: ProviderConfig,
    client: reqwest::Client,
    idle_timeout: Duration,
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
        Self::with_idle_timeout(config, DEFAULT_IDLE_TIMEOUT)
    }

    /// Like `new`, with a custom limit for how long a response may stay silent.
    pub fn with_idle_timeout(
        config: &ProviderConfig,
        idle_timeout: Duration,
    ) -> Result<Self, ConfigError> {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            // A redirect would send the request to a host that is not a configured base URL.
            .redirect(reqwest::redirect::Policy::none())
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
        })
    }

    fn idle_error(&self) -> ProviderError {
        idle_error(&self.name, self.idle_timeout)
    }
}

fn idle_error(name: &str, limit: Duration) -> ProviderError {
    ProviderError::Unavailable(format!("no data from {name} for {} s", limit.as_secs()))
}

fn request_body(request: &ChatRequest) -> Value {
    let mut body = json!({
        "model": request.model,
        "stream": true,
        "messages": request.messages.iter().map(message_json).collect::<Vec<_>>(),
    });
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    },
                })
            })
            .collect();
    }
    body
}

fn message_json(message: &ChatMessage) -> Value {
    let role = match message.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    let mut value = json!({"role": role, "content": message.content});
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
        401 | 403 => ProviderError::InvalidApiKey,
        429 | 500..=599 => ProviderError::Unavailable(status.to_string()),
        400 if mentions_context_limit(body) => ProviderError::ContextWindowExceeded,
        _ => ProviderError::Other(format!(
            "{status}: {}",
            body.chars().take(ERROR_BODY_CHARS).collect::<String>()
        )),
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

#[async_trait]
impl Provider for OpenAiProvider {
    async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        let key = self
            .config
            .resolved_api_key()
            .map_err(|error| ProviderError::Other(format!("provider {:?}: {error}", self.name)))?;
        let mut http = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(request_body(&request).to_string());
        if let Some(key) = key {
            http = http.bearer_auth(key);
        }
        let response = match tokio::time::timeout(self.idle_timeout, http.send()).await {
            Err(_) => return Err(self.idle_error()),
            Ok(Err(error)) => {
                return Err(ProviderError::Unavailable(error.without_url().to_string()))
            }
            Ok(Ok(response)) => response,
        };
        let status = response.status();
        if !status.is_success() {
            let body = read_error_body(response, self.idle_timeout).await;
            return Err(status_error(status, &body));
        }
        let state = StreamState {
            name: self.name.clone(),
            idle_timeout: self.idle_timeout,
            body: response.bytes_stream().boxed(),
            buffer: Vec::new(),
            pending: VecDeque::new(),
            tool_calls: BTreeMap::new(),
            finished: false,
        };
        Ok(futures::stream::unfold(state, StreamState::next_item).boxed())
    }
}

/// A tool call whose fragments are still arriving.
#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

struct StreamState {
    name: String,
    idle_timeout: Duration,
    body: BoxStream<'static, reqwest::Result<bytes::Bytes>>,
    /// Received bytes not yet forming a complete line.
    buffer: Vec<u8>,
    pending: VecDeque<Result<ProviderEvent, ProviderError>>,
    tool_calls: BTreeMap<u64, PartialToolCall>,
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
                    self.fail(ProviderError::Unavailable(error.without_url().to_string()))
                }
                Ok(Some(Ok(bytes))) => {
                    self.buffer.extend_from_slice(&bytes);
                    self.handle_buffered_lines();
                }
            }
        }
    }

    fn fail(&mut self, error: ProviderError) {
        self.pending.push_back(Err(error));
        self.finished = true;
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
                error_message(error).chars().take(ERROR_BODY_CHARS).collect(),
            ));
            return;
        }
        let Some(choice) = chunk.get("choices").and_then(|c| c.get(0)) else {
            return;
        };
        if let Some(delta) = choice.get("delta") {
            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    self.pending
                        .push_back(Ok(ProviderEvent::TextDelta(text.to_owned())));
                }
            }
            if let Some(fragments) = delta.get("tool_calls").and_then(Value::as_array) {
                for fragment in fragments {
                    self.add_tool_call_fragment(fragment);
                }
            }
        }
        if choice.get("finish_reason").is_some_and(Value::is_string) {
            self.flush_tool_calls();
        }
    }

    fn add_tool_call_fragment(&mut self, fragment: &Value) {
        let index = fragment.get("index").and_then(Value::as_u64).unwrap_or(0);
        let call = self.tool_calls.entry(index).or_default();
        if let Some(id) = fragment.get("id").and_then(Value::as_str) {
            if call.id.is_empty() {
                call.id = id.to_owned();
            }
        }
        let function = fragment.get("function");
        if let Some(name) = function.and_then(|f| f.get("name")).and_then(Value::as_str) {
            if call.name.is_empty() {
                call.name = name.to_owned();
            }
        }
        if let Some(arguments) = function
            .and_then(|f| f.get("arguments"))
            .and_then(Value::as_str)
        {
            call.arguments.push_str(arguments);
        }
    }

    fn flush_tool_calls(&mut self) {
        for (_, call) in std::mem::take(&mut self.tool_calls) {
            let id = if call.id.is_empty() {
                uuid::Uuid::new_v4().to_string()
            } else {
                call.id
            };
            self.pending.push_back(Ok(ProviderEvent::ToolCall(ToolCallRequest {
                id,
                name: call.name,
                arguments: call.arguments,
            })));
        }
    }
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
