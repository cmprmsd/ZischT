//! Live sessions: what the provider knows about a kept `claude` process,
//! and whether a request continues it. Pure functions over hashes of the
//! request, independent of how messages are rendered for `claude`.
//!
//! A false match is worse than a miss: it would hand one conversation's
//! next step to the process of another context. So a request continues a
//! session only when everything the session was given is, hash for hash,
//! the start of the request's conversation, and the rest is exactly the
//! one step the session waits for.

use aws_lc_rs::digest::{Context, SHA256};

use crate::provider::{ChatMessage, Role, ToolCallRequest, ToolSpec};

/// A SHA-256 digest.
pub type Hash = [u8; 32];

/// The marked line before the environment note (Decision 2).
pub const ENVIRONMENT_NOTE: &str = "[Terminal note: the environment is now as follows]";

use crate::agent::context::ENVIRONMENT_HEADING;

fn digest(parts: &[&[u8]]) -> Hash {
    let mut context = Context::new(&SHA256);
    for part in parts {
        // Length-prefixed, so no two different part lists hash alike.
        context.update(&(part.len() as u64).to_le_bytes());
        context.update(part);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(context.finish().as_ref());
    out
}

/// One link of the chain: the previous hash and every field of `message`.
pub fn link(previous: &Hash, message: &ChatMessage) -> Hash {
    let role: &[u8] = match message.role {
        Role::System => b"system",
        Role::User => b"user",
        Role::Assistant => b"assistant",
        Role::Tool => b"tool",
    };
    let mut parts: Vec<&[u8]> = vec![previous, role, message.content.as_bytes()];
    let calls = message.tool_calls.len().to_le_bytes();
    parts.push(&calls);
    for call in &message.tool_calls {
        parts.extend([
            call.id.as_bytes(),
            call.name.as_bytes(),
            call.arguments.as_bytes(),
        ]);
    }
    let answers: &[u8] = message.tool_call_id.as_deref().map_or(b"-", |_| b"+");
    parts.push(answers);
    parts.push(message.tool_call_id.as_deref().unwrap_or("").as_bytes());
    let images = message.images.len().to_le_bytes();
    parts.push(&images);
    for image in &message.images {
        parts.extend([image.mime.as_bytes(), image.base64.as_bytes()]);
    }
    digest(&parts)
}

/// The chain over `messages`: element `i` covers the first `i` messages
/// (element 0 is all zeros).
pub fn chain(messages: &[&ChatMessage]) -> Vec<Hash> {
    let mut out = Vec::with_capacity(messages.len() + 1);
    out.push([0u8; 32]);
    for message in messages {
        let next = link(out.last().expect("never empty"), message);
        out.push(next);
    }
    out
}

/// The tool list: names, descriptions and schemas, in order.
pub fn tools_hash(tools: &[ToolSpec]) -> Hash {
    let texts: Vec<String> = tools
        .iter()
        .flat_map(|tool| {
            [
                tool.name.clone(),
                tool.description.clone(),
                tool.parameters.to_string(),
            ]
        })
        .collect();
    let parts: Vec<&[u8]> = texts.iter().map(|text| text.as_bytes()).collect();
    digest(&parts)
}

/// The system text split: everything but the environment section (which
/// carries live facts such as the working directory and the time), and
/// that section's lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemParts {
    pub stable: Hash,
    pub environment: String,
}

/// The system messages' texts as [`SystemParts`]. The environment section
/// is where the agent says it is (`environment`, a byte range of the first
/// system message, heading included), never searched for: a heading of the
/// same name elsewhere (a rules file, an operator prompt) stays part of the
/// stable text. A range that does not fit is taken as none.
pub fn system_parts(
    messages: &[ChatMessage],
    environment: Option<&std::ops::Range<usize>>,
) -> SystemParts {
    let texts: Vec<&str> = messages
        .iter()
        .filter(|message| message.role == Role::System)
        .map(|message| message.content.as_str())
        .collect();
    let section = texts.first().zip(environment).and_then(|(first, range)| {
        first
            .get(range.clone())
            .and_then(|section| section.strip_prefix(ENVIRONMENT_HEADING))
            .map(|body| (range.clone(), body.to_owned()))
    });
    let mut parts: Vec<&[u8]> = Vec::with_capacity(texts.len() + 1);
    let mut environment_text = String::new();
    for (index, text) in texts.iter().enumerate() {
        match (&section, index) {
            (Some((range, body)), 0) => {
                parts.push(text[..range.start].as_bytes());
                parts.push(text[range.end..].as_bytes());
                environment_text = body.clone();
            }
            _ => parts.push(text.as_bytes()),
        }
    }
    SystemParts {
        stable: digest(&parts),
        environment: environment_text,
    }
}

/// The hash of an answer's text, as the session streamed it or as the
/// history gives it back (surrounding white space left out).
pub fn answer_hash(text: &str) -> Hash {
    digest(&[text.trim().as_bytes()])
}

/// What a session waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// A call owns it.
    Streaming,
    /// The model asked for these tool calls (in order); the next request
    /// must bring their results.
    Pending(Vec<ToolCallRequest>),
    /// The turn ended with a `result` line after the answer of this hash
    /// ([`answer_hash`]); the next request must bring that answer and one
    /// new user message.
    Idle(Hash),
}

/// What the provider knows about a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The conversation and task (`Continuity::conversation`).
    pub conversation: String,
    /// The chain hash of the conversation's first message: which
    /// conversation the session is.
    pub first: Hash,
    pub model: String,
    pub tools: Hash,
    pub system: Hash,
    /// How many conversation messages (system messages left out) it was given.
    pub seen_count: usize,
    /// The chain hash over those.
    pub seen: Hash,
    pub state: State,
}

/// What matching needs of a request.
pub struct RequestFacts<'a> {
    pub conversation_id: &'a str,
    pub model: &'a str,
    pub tools: Hash,
    pub system: SystemParts,
    /// The messages that are not system messages.
    pub conversation: Vec<&'a ChatMessage>,
    pub chain: Vec<Hash>,
}

impl<'a> RequestFacts<'a> {
    /// The facts of `request`; `None` without a conversation (no session).
    pub fn of(request: &'a crate::provider::ChatRequest) -> Option<RequestFacts<'a>> {
        let id = request.continuity.conversation.as_deref()?;
        let conversation: Vec<&ChatMessage> = request
            .messages
            .iter()
            .filter(|m| m.role != Role::System)
            .collect();
        let chain = chain(&conversation);
        Some(RequestFacts {
            conversation_id: id,
            model: &request.model,
            tools: tools_hash(&request.tools),
            system: system_parts(&request.messages, request.continuity.environment.as_ref()),
            conversation,
            chain,
        })
    }

    /// The facts of a session that has been given this whole request.
    pub fn seen(&self) -> (usize, Hash) {
        (
            self.conversation.len(),
            *self.chain.last().expect("never empty"),
        )
    }

    /// The facts of a session given this whole request, in `state`.
    pub fn facts(&self, state: State) -> Facts {
        let (seen_count, seen) = self.seen();
        Facts {
            conversation: self.conversation_id.to_owned(),
            first: self.chain.get(1).copied().unwrap_or_default(),
            model: self.model.to_owned(),
            tools: self.tools,
            system: self.system.stable,
            seen_count,
            seen,
            state,
        }
    }
}

/// How a request continues a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continue {
    /// The results of the pending tool calls.
    ToolResults,
    /// One new user message after a final answer.
    UserTurn,
}

/// Why a request does not continue a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Miss {
    // Ordered from the least to the most alike, for the report.
    /// There is no session of this conversation (none whose first message
    /// is this conversation's).
    None,
    Model,
    Tools,
    System,
    /// The conversation the session was given is not the start of this one.
    History,
    /// The same history, but the rest is not the step the session waits for.
    Shape,
    /// The same history, but a call owns the session.
    Busy,
    /// More than one session fitted (they all end).
    Tie,
}

impl Miss {
    pub fn word(self) -> &'static str {
        match self {
            Miss::None => "none",
            Miss::Model => "model",
            Miss::Tools => "tools",
            Miss::System => "system",
            Miss::History => "history",
            Miss::Shape => "shape",
            Miss::Busy => "busy",
            Miss::Tie => "tie",
        }
    }
}

/// Whether `request` continues the session of `facts`.
pub fn match_request(facts: &Facts, request: &RequestFacts) -> Result<Continue, Miss> {
    if facts.conversation != request.conversation_id || request.chain.get(1) != Some(&facts.first) {
        return Err(Miss::None);
    }
    if facts.model != request.model {
        return Err(Miss::Model);
    }
    if facts.tools != request.tools {
        return Err(Miss::Tools);
    }
    if facts.system != request.system.stable {
        return Err(Miss::System);
    }
    if facts.seen_count > request.conversation.len()
        || request.chain[facts.seen_count] != facts.seen
    {
        return Err(Miss::History);
    }
    let rest = &request.conversation[facts.seen_count..];
    match &facts.state {
        State::Streaming => Err(Miss::Busy),
        State::Pending(calls) => pending_rest(calls, rest)
            .then_some(Continue::ToolResults)
            .ok_or(Miss::Shape),
        State::Idle(answer) => match idle_rest(rest) {
            Some(given) if answer_hash(given) == *answer => Ok(Continue::UserTurn),
            // The history's answer is not the one this process gave.
            Some(_) => Err(Miss::History),
            None => Err(Miss::Shape),
        },
    }
}

/// One assistant message with exactly the calls the session made (their
/// ids, in order; the assistant text is not compared), then one tool
/// message per call (any order), nothing else. Of the arguments, which the
/// history gives in the server's own form, the command of a shell call is
/// compared: the terminal lets the user edit it before it runs, and the
/// history then gives the command that ran.
fn pending_rest(calls: &[ToolCallRequest], rest: &[&ChatMessage]) -> bool {
    let Some((assistant, results)) = rest.split_first() else {
        return false;
    };
    if assistant.role != Role::Assistant
        || !assistant.images.is_empty()
        || assistant.tool_call_id.is_some()
        || calls.is_empty()
        || assistant.tool_calls.len() != calls.len()
        || assistant.tool_calls.iter().zip(calls).any(|(made, asked)| {
            made.id != asked.id
                || (asked.name == SHELL_TOOL
                    && (made.name != SHELL_TOOL
                        || shell_command(&made.arguments) != shell_command(&asked.arguments)))
        })
        || results.len() != calls.len()
    {
        return false;
    }
    let ids: Vec<&str> = calls.iter().map(|call| call.id.as_str()).collect();
    let mut answered: Vec<&str> = Vec::with_capacity(ids.len());
    for result in results {
        let Some(id) = result.tool_call_id.as_deref() else {
            return false;
        };
        if result.role != Role::Tool
            || !result.images.is_empty()
            || !result.tool_calls.is_empty()
            || !ids.contains(&id)
            || answered.contains(&id)
        {
            return false;
        }
        answered.push(id);
    }
    true
}

/// One assistant message without tool calls, then one user message: the
/// assistant's text.
fn idle_rest<'m>(rest: &[&'m ChatMessage]) -> Option<&'m str> {
    match rest {
        [assistant, user]
            if assistant.role == Role::Assistant
                && assistant.tool_calls.is_empty()
                && assistant.tool_call_id.is_none()
                && user.role == Role::User
                && user.tool_calls.is_empty()
                && user.tool_call_id.is_none() =>
        {
            Some(assistant.content.as_str())
        }
        _ => None,
    }
}

/// The function whose command the terminal lets the user edit before it
/// runs; the history then gives the command that ran.
const SHELL_TOOL: &str = "run_shell_command";

/// The `command` argument of a call's JSON arguments.
fn shell_command(arguments: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()?
        .get("command")?
        .as_str()
        .map(str::to_owned)
}

/// Whether two environment sections differ in more than the time.
pub fn environment_changed(before: &str, now: &str) -> bool {
    let facts = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|line| !line.starts_with("- Current time:"))
            .map(str::to_owned)
            .collect()
    };
    facts(before) != facts(now)
}

/// The note appended to the first thing delivered when the environment
/// section changed since the session last saw it.
pub fn environment_note(environment: &str) -> String {
    format!(
        "\n\n{ENVIRONMENT_NOTE}\n{}",
        crate::agent::attachments::fenced(environment.trim_end())
    )
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
