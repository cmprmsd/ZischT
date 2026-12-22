//! Provider interface: chat-completion types and the registry of configured providers.

pub mod claude_code;
pub mod openai;
pub mod scripted;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::config::{Config, ProviderKind};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    System,
    #[default]
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    /// The arguments as JSON text, exactly as the model produced them.
    pub arguments: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    pub tool_calls: Vec<ToolCallRequest>,
    pub tool_call_id: Option<String>,
    /// Images sent with a user message; only for models with `vision`.
    pub images: Vec<ImagePart>,
}

impl ChatMessage {
    /// A message of `role` with text only.
    pub fn text(role: Role, content: impl Into<String>) -> ChatMessage {
        ChatMessage {
            role,
            content: content.into(),
            ..Default::default()
        }
    }
}

/// One image of a user message, as the terminal sent it.
#[derive(Clone, PartialEq, Eq)]
pub struct ImagePart {
    /// The MIME type, such as `image/png`.
    pub mime: String,
    /// The image data, base64-encoded.
    pub base64: String,
}

// The data is what the user attached: never shown, only its size.
impl std::fmt::Debug for ImagePart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImagePart")
            .field("mime", &self.mime)
            .field("base64_len", &self.base64.len())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON schema of the arguments.
    pub parameters: serde_json::Value,
}

impl ToolSpec {
    /// The spec as a request carries it: one entry of the OpenAI `tools`
    /// array.
    pub fn wire_json(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            },
        })
    }
}

/// Characters `specs` add to a request body, measured on their serialised
/// form (with the comma between two entries).
pub fn specs_chars(specs: &[ToolSpec]) -> usize {
    specs
        .iter()
        .map(|spec| spec.wire_json().to_string().chars().count() + 1)
        .sum()
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatRequest {
    /// The model id as the provider knows it.
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSpec>,
    /// The longest answer wanted, in tokens; `None` leaves it to the
    /// provider (agent turns). The one-shot helpers set it.
    pub max_tokens: Option<u32>,
    /// For a provider that keeps state per conversation (`claude-code`'s
    /// live sessions); the others ignore it. Never sent anywhere.
    pub continuity: Continuity,
}

/// What ties a request to the conversation it continues.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Continuity {
    /// The conversation and task of an agent turn; `None` for the one-shot
    /// helpers and summaries, which never continue anything.
    pub conversation: Option<String>,
    /// Where the first system message holds its environment section (the
    /// heading and its lines), which carries live facts such as the working
    /// directory and the time.
    pub environment: Option<std::ops::Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderEvent {
    TextDelta(String),
    /// A complete tool call, emitted once its arguments have finished streaming.
    ToolCall(ToolCallRequest),
    /// The tokens the provider counted for this call, when it reports them
    /// (OpenAI: `stream_options.include_usage`). The last one counts.
    Usage(CallUsage),
}

/// The tokens of one provider call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallUsage {
    /// The whole prompt, cached tokens included.
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// Prompt tokens read from the provider's cache.
    pub cache_read_tokens: u32,
    /// Prompt tokens written to the cache, except those counted in
    /// `cache_write_1h_tokens`.
    pub cache_write_tokens: u32,
    /// Prompt tokens written to the one-hour cache (Anthropic).
    pub cache_write_1h_tokens: u32,
}

impl CallUsage {
    pub fn total(&self) -> u64 {
        u64::from(self.prompt_tokens) + u64::from(self.completion_tokens)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("the provider rejected the API key")]
    InvalidApiKey,
    /// No answer: the connection failed or the provider stayed silent too long.
    #[error("the provider is unavailable: {0}")]
    Unavailable(String),
    /// The provider answered with an error status other than 401 and a
    /// context-window 400. `message` is the status line and the start of the body.
    #[error("{message}")]
    Status { status: u16, message: String },
    #[error("the request exceeds the model's context window")]
    ContextWindowExceeded,
    /// An error the provider sent, in its own words: it may quote the
    /// conversation, so only its length is logged.
    #[error("{0}")]
    Other(String),
    /// A failure the server describes in its own words: its configuration
    /// (a key variable's name, never its value; a provider that cannot be
    /// built or is not configured) or a limit it enforces on a response.
    /// Holds no user or provider content, so it is logged with its text.
    #[error("{0}")]
    Server(String),
}

pub type ProviderStream = futures::stream::BoxStream<'static, Result<ProviderEvent, ProviderError>>;

#[async_trait]
pub trait Provider: Send + Sync {
    async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError>;
}

/// A provider that fails every request with a fixed message.
struct Failing(String);

#[async_trait]
impl Provider for Failing {
    async fn stream(&self, _request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        Err(ProviderError::Server(self.0.clone()))
    }
}

/// The providers of the configuration, by provider name.
#[derive(Default)]
pub struct Providers {
    by_name: HashMap<String, Arc<dyn Provider>>,
}

impl Providers {
    pub fn from_config(config: &Config) -> Providers {
        let mut providers = Providers::default();
        // One tool bridge for every claude-code provider, opened with the first call.
        let bridge = Arc::new(claude_code::bridge::Bridge::new());
        for provider in &config.providers {
            let implementation: Arc<dyn Provider> = match provider.kind {
                ProviderKind::Scripted => Arc::new(scripted::ScriptedProvider),
                ProviderKind::OpenAi => match openai::OpenAiProvider::new(provider) {
                    Ok(openai) => Arc::new(openai),
                    Err(error) => {
                        Arc::new(Failing(format!("provider {:?}: {error}", provider.name)))
                    }
                },
                ProviderKind::ClaudeCode => Arc::new(claude_code::ClaudeCodeProvider::new(
                    provider,
                    Arc::clone(&bridge),
                )),
            };
            providers.insert(&provider.name, implementation);
        }
        providers
    }

    /// Sets the provider used for `name`, replacing any configured one.
    pub fn insert(&mut self, name: &str, provider: Arc<dyn Provider>) {
        self.by_name.insert(name.to_owned(), provider);
    }

    /// The provider named `name`; an unknown name gives one that fails every request.
    pub fn get(&self, name: &str) -> Arc<dyn Provider> {
        match self.by_name.get(name) {
            Some(provider) => Arc::clone(provider),
            None => Arc::new(Failing(format!("no provider named {name:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
