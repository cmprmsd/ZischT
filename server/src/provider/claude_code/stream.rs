//! Reading `claude`'s stdout: one JSON object per line
//! (`--output-format stream-json --verbose --include-partial-messages`).
//!
//! Line types: `system` (`init`, `status`, …), `stream_event` (a Messages
//! API streaming event: `message_start`, `content_block_start`,
//! `content_block_delta`, `content_block_stop`, `message_delta`,
//! `message_stop`), `assistant` (complete content blocks; one message may
//! come over several lines with the same id), `user` (tool results) and
//! `result` (the end of the run). Unknown line types and fields are
//! ignored, and text arrives through either granularity: partial events,
//! or only `assistant` lines.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::provider::{CallUsage, ProviderError, ProviderEvent, ToolCallRequest};

/// How the model's tool names start: the bridge is the MCP server `zischt`.
pub const TOOL_PREFIX: &str = "mcp__zischt__";
/// The most result text an error keeps, in characters.
pub const ERROR_CHARS: usize = 300;
/// The most lines that are not JSON (or too long) a call tolerates.
pub const MAX_BAD_LINES: usize = 50;

/// Bounds on what one call may produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Longest stdout line, in bytes; a longer one is skipped.
    pub line_bytes: usize,
    /// Longest arguments of one tool call, in bytes.
    pub argument_bytes: usize,
    /// Most tool calls in one call.
    pub tool_calls: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            line_bytes: 8 * 1024 * 1024,
            argument_bytes: 8 * 1024 * 1024,
            tool_calls: 64,
        }
    }
}

/// What a line means for the call.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// An event for the turn (text).
    Event(ProviderEvent),
    /// The model has asked for tools: the call ends with its tool calls.
    ToolUse,
    /// A final answer (`result`): the call ends.
    Finished,
    /// The call fails.
    Fail(ProviderError),
}

/// The token counts the stream reported; the last of each wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Usage {
    input: Option<u64>,
    cache_read: Option<u64>,
    cache_creation: Option<u64>,
    /// The part of `cache_creation` that went to the one-hour cache, where
    /// the client splits it.
    cache_creation_1h: Option<u64>,
    output: Option<u64>,
}

impl Usage {
    /// Takes the counts `value` (a `usage` object) holds, keeping the others.
    fn update(&mut self, value: &Value) {
        let count = |name: &str| value.get(name).and_then(Value::as_u64);
        if let Some(n) = count("input_tokens") {
            self.input = Some(n);
        }
        if let Some(n) = count("cache_read_input_tokens") {
            self.cache_read = Some(n);
        }
        if let Some(n) = count("cache_creation_input_tokens") {
            self.cache_creation = Some(n);
        }
        if let Some(n) = value
            .get("cache_creation")
            .and_then(|split| split.get("ephemeral_1h_input_tokens"))
            .and_then(Value::as_u64)
        {
            self.cache_creation_1h = Some(n);
        }
        if let Some(n) = count("output_tokens") {
            self.output = Some(n);
        }
    }

    fn event(&self) -> Option<ProviderEvent> {
        let prompt = self.input.unwrap_or(0)
            + self.cache_read.unwrap_or(0)
            + self.cache_creation.unwrap_or(0);
        let completion = self.output.unwrap_or(0);
        // Nothing counted: the turn estimates instead.
        if prompt == 0 && completion == 0 {
            return None;
        }
        let clamp = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        let written = self.cache_creation.unwrap_or(0);
        let written_1h = self.cache_creation_1h.unwrap_or(0).min(written);
        Some(ProviderEvent::Usage(CallUsage {
            prompt_tokens: clamp(prompt),
            completion_tokens: clamp(completion),
            cache_read_tokens: clamp(self.cache_read.unwrap_or(0)),
            cache_write_tokens: clamp(written - written_1h),
            cache_write_1h_tokens: clamp(written_1h),
        }))
    }
}

/// A tool call of the model, as far as it has arrived.
#[derive(Debug)]
struct Call {
    id: String,
    /// The name the model used, with the prefix.
    name: String,
    /// `input_json_delta` fragments.
    partial: String,
    /// The complete input of an `assistant` line, which wins.
    input: Option<Value>,
    /// Whether the block is complete: its `assistant` line or its
    /// `content_block_stop` was seen, or the bridge got the call whole.
    complete: bool,
}

/// The state of one call's output.
pub struct Parser {
    provider: String,
    /// The tools offered: the name the bridge listed (an alias where the
    /// terminal's name is not one the client takes) and the terminal's name.
    offered: Vec<(String, String)>,
    limits: Limits,
    calls: Vec<Call>,
    /// Content block index -> position in `calls`, for the current message.
    blocks: HashMap<u64, usize>,
    /// Messages whose text came as partial events.
    partial_text: HashSet<String>,
    /// Text blocks of `assistant` lines already emitted, by message id.
    assistant_text: HashSet<(String, String)>,
    current_message: String,
    /// Whether any text was emitted.
    emitted_text: bool,
    usage: Usage,
    /// `total_cost_usd` of the `result` line, in micro-dollars.
    client_cost: Option<u64>,
    bad_lines: usize,
    /// A call that continues a live session: a later `system/init` line
    /// fails it only for a definite bridge failure.
    continuing: bool,
}

impl Parser {
    pub fn new(provider: &str, offered: Vec<(String, String)>, limits: Limits) -> Parser {
        Parser {
            provider: provider.to_owned(),
            offered,
            limits,
            calls: Vec::new(),
            blocks: HashMap::new(),
            partial_text: HashSet::new(),
            assistant_text: HashSet::new(),
            current_message: String::new(),
            emitted_text: false,
            usage: Usage::default(),
            client_cost: None,
            bad_lines: 0,
            continuing: false,
        }
    }

    /// The parser of a call that continues a live session.
    pub fn continuing(mut self) -> Parser {
        self.continuing = true;
        self
    }

    /// Lines skipped so far (not JSON, or too long).
    pub fn bad_lines(&self) -> usize {
        self.bad_lines
    }

    /// Counts a line that is not used (too long, or not JSON); past
    /// [`MAX_BAD_LINES`] the call fails.
    pub fn skip_line(&mut self) -> Option<Step> {
        self.bad_lines += 1;
        (self.bad_lines > MAX_BAD_LINES).then(|| {
            Step::Fail(ProviderError::Server(format!(
                "provider {:?}: claude sent more than {MAX_BAD_LINES} output lines that are not JSON",
                self.provider
            )))
        })
    }

    /// Reads one stdout line (without its newline).
    pub fn line(&mut self, line: &[u8]) -> Vec<Step> {
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            return self.skip_line().into_iter().collect();
        };
        if !value.is_object() {
            return self.skip_line().into_iter().collect();
        }
        match value.get("type").and_then(Value::as_str) {
            Some("system") => self.system(&value),
            Some("stream_event") => match value.get("event") {
                Some(event) => self.stream_event(event),
                None => Vec::new(),
            },
            Some("assistant") => self.assistant(&value),
            Some("user") => self.user(&value),
            Some("result") => self.result(&value),
            _ => Vec::new(),
        }
    }

    fn system(&mut self, value: &Value) -> Vec<Step> {
        if value.get("subtype").and_then(Value::as_str) != Some("init") {
            return Vec::new();
        }
        if self.offered.is_empty() {
            return Vec::new();
        }
        // A client that does not list its servers is taken at its word.
        let Some(servers) = value.get("mcp_servers").and_then(Value::as_array) else {
            return Vec::new();
        };
        let zischt = servers
            .iter()
            .find(|server| server.get("name").and_then(Value::as_str) == Some("zischt"));
        let Some(zischt) = zischt else {
            if self.continuing {
                return Vec::new();
            }
            return vec![Step::Fail(ProviderError::Server(format!(
                "provider {:?}: claude did not load the server's tool bridge",
                self.provider
            )))];
        };
        // Only a definite failure fails the call; "pending" and other
        // states may still connect.
        match zischt.get("status").and_then(Value::as_str) {
            Some(status @ ("failed" | "needs-auth")) => {
                vec![Step::Fail(ProviderError::Server(format!(
                "provider {:?}: claude could not connect to the server's tool bridge (status {})",
                self.provider,
                safe_word(status)
            )))]
            }
            _ => Vec::new(),
        }
    }

    fn stream_event(&mut self, event: &Value) -> Vec<Step> {
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let message = event.get("message");
                self.current_message = message
                    .and_then(|m| m.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                self.blocks.clear();
                if let Some(usage) = message.and_then(|m| m.get("usage")) {
                    self.usage.update(usage);
                }
                Vec::new()
            }
            Some("content_block_start") => {
                let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                let block = event.get("content_block");
                if block.and_then(|b| b.get("type")).and_then(Value::as_str) != Some("tool_use") {
                    return Vec::new();
                }
                let field = |name: &str| {
                    block
                        .and_then(|b| b.get(name))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned()
                };
                match self.add_call(field("id"), field("name"), None) {
                    Ok(position) => {
                        self.blocks.insert(index, position);
                        Vec::new()
                    }
                    Err(error) => vec![Step::Fail(error)],
                }
            }
            Some("content_block_delta") => {
                let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                let Some(delta) = event.get("delta") else {
                    return Vec::new();
                };
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        let text = delta.get("text").and_then(Value::as_str).unwrap_or("");
                        self.partial_text.insert(self.current_message.clone());
                        if text.is_empty() {
                            return Vec::new();
                        }
                        self.emitted_text = true;
                        vec![Step::Event(ProviderEvent::TextDelta(text.to_owned()))]
                    }
                    Some("input_json_delta") => {
                        let fragment = delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let Some(&position) = self.blocks.get(&index) else {
                            return Vec::new();
                        };
                        let call = &mut self.calls[position];
                        if call.partial.len() + fragment.len() > self.limits.argument_bytes {
                            return vec![Step::Fail(self.limit_error(format!(
                                "tool call arguments longer than {} bytes",
                                self.limits.argument_bytes
                            )))];
                        }
                        call.partial.push_str(fragment);
                        Vec::new()
                    }
                    // Thinking and anything else is not shown.
                    _ => Vec::new(),
                }
            }
            Some("content_block_stop") => {
                let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
                if let Some(&position) = self.blocks.get(&index) {
                    self.calls[position].complete = true;
                }
                Vec::new()
            }
            Some("message_delta") => {
                if let Some(usage) = event.get("usage") {
                    self.usage.update(usage);
                }
                let stop = event
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str);
                match stop {
                    Some("tool_use") => vec![Step::ToolUse],
                    // Stopped inside a tool call (`max_tokens`): what came of
                    // it is cut off and must not run.
                    Some(other) if self.calls.iter().any(|call| !call.complete) => {
                        vec![Step::Fail(ProviderError::Server(format!(
                            "provider {:?}: the model stopped ({}) in the middle of a tool call; \
                             the cut-off call was not run",
                            self.provider,
                            safe_word(other)
                        )))]
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn assistant(&mut self, value: &Value) -> Vec<Step> {
        let Some(message) = value.get("message") else {
            return Vec::new();
        };
        let id = message
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        // The client's own messages ("Not logged in") come with the model
        // "<synthetic>": the `result` line reports them.
        let synthetic = message.get("model").and_then(Value::as_str) == Some("<synthetic>");
        let mut steps = Vec::new();
        let blocks = message
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") if !synthetic && !self.partial_text.contains(&id) => {
                    let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                    if !text.is_empty() && self.assistant_text.insert((id.clone(), text.to_owned()))
                    {
                        self.emitted_text = true;
                        steps.push(Step::Event(ProviderEvent::TextDelta(text.to_owned())));
                    }
                }
                Some("tool_use") => {
                    let field = |name: &str| {
                        block
                            .get(name)
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned()
                    };
                    let input = block
                        .get("input")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(Default::default()));
                    if let Err(error) = self.add_call(field("id"), field("name"), Some(input)) {
                        steps.push(Step::Fail(error));
                        return steps;
                    }
                }
                _ => {}
            }
        }
        if message.get("stop_reason").and_then(Value::as_str) == Some("tool_use") {
            steps.push(Step::ToolUse);
        }
        steps
    }

    /// A `user` line carries tool results: the client went on past a tool
    /// call without the terminal (it gave up on the bridge). The call ends
    /// with the tool calls so far.
    fn user(&mut self, value: &Value) -> Vec<Step> {
        let has_result = value
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
            .is_some_and(|blocks| {
                blocks
                    .iter()
                    .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
            });
        if has_result && !self.calls.is_empty() {
            vec![Step::ToolUse]
        } else {
            Vec::new()
        }
    }

    fn result(&mut self, value: &Value) -> Vec<Step> {
        // The result's usage is summed over every model call of the
        // process; a message's own counts are better when there are any.
        if self.usage == Usage::default() {
            if let Some(usage) = value.get("usage") {
                self.usage.update(usage);
            }
        }
        self.client_cost = value
            .get("total_cost_usd")
            .and_then(Value::as_f64)
            .filter(|usd| *usd >= 0.0)
            .map(|usd| (usd * 1e6).round() as u64);
        let text = value.get("result").and_then(Value::as_str).unwrap_or("");
        if value
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let subtype = value.get("subtype").and_then(Value::as_str).unwrap_or("");
            return vec![Step::Fail(result_error(&self.provider, text, subtype))];
        }
        let mut steps = Vec::new();
        // Text that came neither as partial events nor in assistant lines.
        if !self.emitted_text && !text.is_empty() && self.calls.is_empty() {
            self.emitted_text = true;
            steps.push(Step::Event(ProviderEvent::TextDelta(text.to_owned())));
        }
        steps.push(Step::Finished);
        steps
    }

    /// Adds a tool call the bridge received (`tools/call`), unless the
    /// stream already has it. `name` is the bridge's, without the prefix.
    pub fn bridge_call(
        &mut self,
        tool_use_id: Option<&str>,
        name: &str,
        arguments: Value,
    ) -> Result<(), ProviderError> {
        if let Some(id) = tool_use_id {
            if self.calls.iter().any(|call| call.id == id) {
                return Ok(());
            }
        }
        // Without an id, a stream call of that name stands for it.
        let full = format!("{TOOL_PREFIX}{name}");
        if tool_use_id.is_none() && self.calls.iter().any(|call| call.name == full) {
            return Ok(());
        }
        self.add_call(tool_use_id.unwrap_or("").to_owned(), full, Some(arguments))
            .map(|_| ())
    }

    /// The position of the call `id`, added if new; an `input` replaces
    /// the fragments.
    fn add_call(
        &mut self,
        id: String,
        name: String,
        input: Option<Value>,
    ) -> Result<usize, ProviderError> {
        if !id.is_empty() {
            if let Some(position) = self.calls.iter().position(|call| call.id == id) {
                let call = &mut self.calls[position];
                if call.name.is_empty() {
                    call.name = name;
                }
                if input.is_some() {
                    call.input = input;
                    call.complete = true;
                }
                return Ok(position);
            }
        }
        if self.calls.len() >= self.limits.tool_calls {
            return Err(
                self.limit_error(format!("more than {} tool calls", self.limits.tool_calls))
            );
        }
        let complete = input.is_some();
        self.calls.push(Call {
            id,
            name,
            partial: String::new(),
            input,
            complete,
        });
        Ok(self.calls.len() - 1)
    }

    fn limit_error(&self, what: String) -> ProviderError {
        ProviderError::Server(format!(
            "provider {:?}: claude sent {what}; the response was cut off there.",
            self.provider
        ))
    }

    pub fn has_tool_calls(&self) -> bool {
        !self.calls.is_empty()
    }

    /// The tool calls, in the model's order, under the terminal's names.
    /// The call fails, and none is given, when a block never completed,
    /// when arguments are not JSON, or when a name is not an offered tool.
    pub fn tool_calls(&mut self) -> Result<Vec<ToolCallRequest>, ProviderError> {
        let calls = std::mem::take(&mut self.calls);
        if calls.iter().any(|call| !call.complete) {
            return Err(ProviderError::Server(format!(
                "provider {:?}: claude started a tool call it never completed; no tool was run",
                self.provider
            )));
        }
        let mut out = Vec::with_capacity(calls.len());
        for call in calls {
            let name = call
                .name
                .strip_prefix(TOOL_PREFIX)
                .and_then(|listed| {
                    self.offered
                        .iter()
                        .find(|(alias, _)| alias == listed)
                        .map(|(_, original)| original.clone())
                })
                .ok_or_else(|| {
                    ProviderError::Server(format!(
                        "provider {:?}: claude called a tool that was not offered",
                        self.provider
                    ))
                })?;
            let arguments = match call.input {
                Some(input) => input.to_string(),
                None if call.partial.trim().is_empty() => "{}".to_owned(),
                None => {
                    if serde_json::from_str::<Value>(&call.partial).is_err() {
                        return Err(ProviderError::Server(format!(
                            "provider {:?}: claude sent tool call arguments that are not JSON; \
                             no tool was run",
                            self.provider
                        )));
                    }
                    call.partial
                }
            };
            if arguments.len() > self.limits.argument_bytes {
                return Err(self.limit_error(format!(
                    "tool call arguments longer than {} bytes",
                    self.limits.argument_bytes
                )));
            }
            let id = if call.id.is_empty() {
                uuid::Uuid::new_v4().to_string()
            } else {
                call.id
            };
            out.push(ToolCallRequest {
                id,
                name,
                arguments,
            });
        }
        Ok(out)
    }

    /// The usage counted so far, when there is any.
    pub fn usage(&self) -> Option<ProviderEvent> {
        self.usage.event()
    }

    /// The cache counts of the usage so far: tokens read from the prompt
    /// cache, tokens written to it.
    pub fn cache_tokens(&self) -> (Option<u64>, Option<u64>) {
        (self.usage.cache_read, self.usage.cache_creation)
    }

    /// What the client says its process has cost so far at list prices, in
    /// micro-dollars, when the call ended with a `result` line.
    pub fn client_cost_microusd(&self) -> Option<u64> {
        self.client_cost
    }

    /// The id of the model message read last ("" before the first).
    pub fn message_id(&self) -> &str {
        &self.current_message
    }
}

/// The error of a `result` line with `is_error`. Its text is the CLI's or
/// the API's own message; it is shown to the user and logged by length only
/// (`Other`), except where the server says it in its own words.
pub fn result_error(provider: &str, text: &str, subtype: &str) -> ProviderError {
    // Observed with 2.1.353: "Not logged in · Please run /login". The init
    // line's `apiKeySource` says "none" for a token login as well, so it
    // cannot tell a missing login; the text does.
    let lower = text.to_lowercase();
    if lower.contains("not logged in") || lower.contains("/login") {
        return ProviderError::Server(format!(
            "provider {provider:?}: Claude Code is not logged in for the server's user; run \
             `claude auth login` (or set a token variable and name it in `env`)"
        ));
    }
    let names_auth = lower.contains("authenticat") || lower.contains("invalid api key");
    if names_auth && lower.contains("api key") {
        return ProviderError::InvalidApiKey;
    }
    if lower.contains("prompt is too long") {
        return ProviderError::ContextWindowExceeded;
    }
    if text.trim().is_empty() {
        return ProviderError::Server(format!(
            "provider {provider:?}: claude ended with an error ({})",
            safe_word(if subtype.is_empty() {
                "no text"
            } else {
                subtype
            })
        ));
    }
    // A rate or usage limit is kept as it is: it says when it resets.
    ProviderError::Other(text.chars().take(ERROR_CHARS).collect())
}

/// A short word from the client (a status, a subtype) for the server's own
/// messages: letters, digits, `_` and `-` only, at most 40 characters.
fn safe_word(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(40)
        .collect()
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
