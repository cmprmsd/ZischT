//! Reads a request into what the turn needs: the conversation so far as chat
//! messages, and the request's inputs re-wrapped as task messages to echo back.
//!
//! The terminal never writes inputs into the task history itself; only
//! messages the server sends end up there. So every input is echoed, and the
//! next request's history is converted back to chat messages from scratch.

use std::collections::HashSet;

use warp_multi_agent_api::message::tool_call::Tool;
use warp_multi_agent_api::message::{self, tool_call_result::Result as HistoryResult};
use warp_multi_agent_api::request::input::tool_call_result::Result as InputResult;
use warp_multi_agent_api::request::input::user_inputs::{user_input, UserInput};
use warp_multi_agent_api::request::input::{self, Type};
use warp_multi_agent_api::{
    run_shell_command_result, InputContext, Message, Request, Task, ToolType,
};

use super::events;
use crate::provider::{ChatMessage, Role, ToolCallRequest};

/// What the model is told for a tool call that has no result: the user
/// cancelled or rejected it, and the terminal sends nothing for those.
const CANCELLED: &str = "The user cancelled this tool call.";

/// Where new ids come from.
pub trait IdSource {
    fn next(&mut self) -> String;
}

/// Fresh UUID v4 ids.
pub struct UuidIds;

impl IdSource for UuidIds {
    fn next(&mut self) -> String {
        events::new_id()
    }
}

/// One request, read.
pub struct Turn {
    pub conversation_id: String,
    /// The id of this response, carried by every message it creates.
    pub request_id: String,
    /// The root task: the request's, or a new one on a first request.
    pub task_id: String,
    /// True when the request has no task yet, so the root task must be created.
    pub is_first: bool,
    pub wire_model: String,
    pub supported_tools: Vec<ToolType>,
    /// Root task messages, then the new inputs.
    pub history: Vec<ChatMessage>,
    /// The new inputs as task messages, to send back before any model output.
    pub echoes: Vec<Message>,
    pub kind: TurnKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnKind {
    /// New user queries or tool results.
    Inputs,
    /// Continue from the history after a broken stream.
    Resume,
    /// An input this server does not handle, by its protocol field name.
    Unsupported(&'static str),
}

pub fn read_request(request: &Request, ids: &mut dyn IdSource) -> Turn {
    let conversation_id = conversation_id(request).unwrap_or_else(|| ids.next());
    let request_id = ids.next();
    let root = root_task(request);
    let task_id = root.map_or_else(|| ids.next(), |task| task.id.clone());
    let settings = request.settings.as_ref();
    let wire_model = settings
        .and_then(|settings| settings.model_config.as_ref())
        .map(|model| model.base.clone())
        .unwrap_or_default();
    let supported_tools = settings.map_or_else(Vec::new, |settings| {
        settings
            .supported_tools
            .iter()
            .filter_map(|&tool| ToolType::try_from(tool).ok())
            .collect()
    });

    let (kind, inputs) = new_inputs(request);
    let echoes: Vec<Message> = inputs
        .into_iter()
        .map(|payload| {
            let mut message = events::message_with_id(ids.next(), &task_id, &request_id);
            message.message = Some(payload);
            message
        })
        .collect();

    let past = root.map_or(&[][..], |task| task.messages.as_slice());
    let mut history = Vec::new();
    for payload in past
        .iter()
        .chain(&echoes)
        .filter_map(|message| message.message.as_ref())
    {
        push_chat_message(&mut history, payload);
    }

    Turn {
        conversation_id,
        request_id,
        task_id,
        is_first: root.is_none(),
        wire_model,
        supported_tools,
        history: answer_dangling_calls(history),
        echoes,
        kind,
    }
}

/// The conversation id the request carries, if any.
pub fn conversation_id(request: &Request) -> Option<String> {
    request
        .metadata
        .as_ref()
        .map(|metadata| metadata.conversation_id.clone())
        .filter(|id| !id.is_empty())
}

/// The conversation's root task: the task without a parent (or, if every task
/// names one, the first). None on a first request, which has no tasks.
fn root_task(request: &Request) -> Option<&Task> {
    let tasks = &request.task_context.as_ref()?.tasks;
    tasks
        .iter()
        .find(|task| {
            task.dependencies
                .as_ref()
                .is_none_or(|dependencies| dependencies.parent_task_id.is_empty())
        })
        .or(tasks.first())
}

/// How the request continues the conversation, and its new inputs as task
/// message payloads.
fn new_inputs(request: &Request) -> (TurnKind, Vec<message::Message>) {
    let Some(input) = request.input.as_ref() else {
        return (TurnKind::Unsupported(input_kind(request)), Vec::new());
    };
    let context = input.context.as_ref();
    match &input.r#type {
        Some(Type::UserInputs(inputs)) => {
            let payloads: Vec<_> = inputs
                .inputs
                .iter()
                .filter_map(|input| echo_payload(input, context))
                .collect();
            if payloads.is_empty() {
                let name = inputs
                    .inputs
                    .iter()
                    .find_map(|input| input.input.as_ref().map(user_input_kind))
                    .unwrap_or("user_inputs");
                (TurnKind::Unsupported(name), Vec::new())
            } else {
                (TurnKind::Inputs, payloads)
            }
        }
        Some(Type::ResumeConversation(_)) => (TurnKind::Resume, Vec::new()),
        Some(Type::QueryWithCannedResponse(canned)) => {
            let query = input::UserQuery {
                query: canned.query.clone(),
                ..Default::default()
            };
            (TurnKind::Inputs, vec![user_query_payload(&query, context)])
        }
        _ => (TurnKind::Unsupported(input_kind(request)), Vec::new()),
    }
}

/// A user query or tool result re-wrapped as the task message the terminal
/// keeps in its history; None for inputs this server does not handle.
fn echo_payload(input: &UserInput, context: Option<&InputContext>) -> Option<message::Message> {
    match input.input.as_ref()? {
        user_input::Input::UserQuery(query) => Some(user_query_payload(query, context)),
        user_input::Input::ToolCallResult(result) => {
            Some(message::Message::ToolCallResult(message::ToolCallResult {
                tool_call_id: result.tool_call_id.clone(),
                context: context.cloned(),
                result: result.result.as_ref().map(rewrap_result),
            }))
        }
        _ => None,
    }
}

fn user_query_payload(
    query: &input::UserQuery,
    context: Option<&InputContext>,
) -> message::Message {
    message::Message::UserQuery(message::UserQuery {
        query: query.query.clone(),
        context: context.cloned(),
        referenced_attachments: query.referenced_attachments.clone(),
        mode: query.mode,
        intended_agent: query.intended_agent,
        origin: query.origin.clone(),
        author: query.author.clone(),
        source_message: query.source_message.clone(),
    })
}

/// Appends the chat form of one task message. A tool call joins the assistant
/// message before it, so text followed by calls, and consecutive calls, form
/// one assistant message. Reasoning and bookkeeping messages are skipped.
fn push_chat_message(chat: &mut Vec<ChatMessage>, payload: &message::Message) {
    let plain = |role, content: &str| ChatMessage {
        role,
        content: content.to_owned(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    };
    match payload {
        message::Message::UserQuery(query) => chat.push(plain(Role::User, &query.query)),
        message::Message::AgentOutput(output) => chat.push(plain(Role::Assistant, &output.text)),
        message::Message::ToolCall(call) => {
            let call = call_request(call);
            match chat.last_mut() {
                Some(last) if last.role == Role::Assistant => last.tool_calls.push(call),
                _ => chat.push(ChatMessage {
                    tool_calls: vec![call],
                    ..plain(Role::Assistant, "")
                }),
            }
        }
        message::Message::ToolCallResult(result) => chat.push(ChatMessage {
            tool_call_id: Some(result.tool_call_id.clone()),
            ..plain(Role::Tool, &render_result(result))
        }),
        _ => {}
    }
}

/// Adds a "cancelled" tool message, directly after the assistant message, for
/// every tool call not answered by the tool messages that follow it.
/// Providers reject a conversation with an unanswered call.
fn answer_dangling_calls(chat: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let missing: Vec<Vec<String>> = chat
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let answered: HashSet<&str> = chat[index + 1..]
                .iter()
                .take_while(|next| next.role == Role::Tool)
                .filter_map(|next| next.tool_call_id.as_deref())
                .collect();
            message
                .tool_calls
                .iter()
                .filter(|call| !answered.contains(call.id.as_str()))
                .map(|call| call.id.clone())
                .collect()
        })
        .collect();
    let mut answered = Vec::with_capacity(chat.len());
    for (message, missing) in chat.into_iter().zip(missing) {
        answered.push(message);
        answered.extend(missing.into_iter().map(|id| ChatMessage {
            role: Role::Tool,
            content: CANCELLED.to_owned(),
            tool_calls: Vec::new(),
            tool_call_id: Some(id),
        }));
    }
    answered
}

/// The request's inputs for the log: kinds only, never contents.
pub fn input_summary(request: &Request) -> String {
    let names: Vec<String> = match request
        .input
        .as_ref()
        .and_then(|input| input.r#type.as_ref())
    {
        None => Vec::new(),
        Some(Type::UserInputs(inputs)) => inputs.inputs.iter().map(user_input_summary).collect(),
        Some(Type::ResumeConversation(_)) => vec!["resume".to_owned()],
        Some(_) => vec![format!("other:{}", input_kind(request))],
    };
    if names.is_empty() {
        "-".to_owned()
    } else {
        names.join(",")
    }
}

fn user_input_summary(input: &UserInput) -> String {
    match &input.input {
        None => "other:none".to_owned(),
        Some(user_input::Input::UserQuery(_)) => "user_query".to_owned(),
        Some(user_input::Input::ToolCallResult(result)) => format!(
            "tool_call_result:{}",
            result.result.as_ref().map_or("none", input_result_name)
        ),
        Some(other) => format!("other:{}", user_input_kind(other)),
    }
}

/// The protocol field name of the request's input type.
#[allow(deprecated)]
pub fn input_kind(request: &Request) -> &'static str {
    let Some(r#type) = request
        .input
        .as_ref()
        .and_then(|input| input.r#type.as_ref())
    else {
        return "no input";
    };
    match r#type {
        Type::UserInputs(_) => "user_inputs",
        Type::QueryWithCannedResponse(_) => "query_with_canned_response",
        Type::AutoCodeDiffQuery(_) => "auto_code_diff_query",
        Type::ResumeConversation(_) => "resume_conversation",
        Type::InitProjectRules(_) => "init_project_rules",
        Type::GeneratePassiveSuggestions(_) => "generate_passive_suggestions",
        Type::CreateNewProject(_) => "create_new_project",
        Type::CloneRepository(_) => "clone_repository",
        Type::CodeReview(_) => "code_review",
        Type::SummarizeConversation(_) => "summarize_conversation",
        Type::CreateEnvironment(_) => "create_environment",
        Type::FetchReviewComments(_) => "fetch_review_comments",
        Type::StartFromAmbientRunPrompt(_) => "start_from_ambient_run_prompt",
        Type::InvokeSkill(_) => "invoke_skill",
        Type::UserQuery(_) => "user_query",
        Type::ToolCallResult(_) => "tool_call_result",
    }
}

/// The protocol field name of one entry of `user_inputs`.
fn user_input_kind(input: &user_input::Input) -> &'static str {
    match input {
        user_input::Input::UserQuery(_) => "user_query",
        user_input::Input::ToolCallResult(_) => "tool_call_result",
        user_input::Input::CliAgentUserQuery(_) => "cli_agent_user_query",
        user_input::Input::MessagesReceivedFromAgents(_) => "messages_received_from_agents",
        user_input::Input::EventsFromAgents(_) => "events_from_agents",
        user_input::Input::PassiveSuggestionResult(_) => "passive_suggestion_result",
        user_input::Input::OrchestrationConfigUpdate(_) => "orchestration_config_update",
        user_input::Input::ConversationHandoff(_) => "conversation_handoff",
        user_input::Input::AgentWake(_) => "agent_wake",
    }
}

/// The request and history wrappers of a tool result share payload types but
/// not field numbers. This pairs each request-side variant with its history
/// variant and its name, and generates the re-wrap and the two name lookups.
macro_rules! result_variants {
    ($($input:ident => $history:ident, $name:literal;)*) => {
        /// The history-side form of a request-side tool result.
        #[allow(deprecated)]
        fn rewrap_result(result: &InputResult) -> HistoryResult {
            match result {
                $(InputResult::$input(payload) => HistoryResult::$history(payload.clone()),)*
            }
        }

        /// The protocol field name of a request-side tool result.
        #[allow(deprecated)]
        fn input_result_name(result: &InputResult) -> &'static str {
            match result {
                $(InputResult::$input(_) => $name,)*
            }
        }

        /// The name of a history-side tool result's tool.
        #[allow(deprecated)]
        fn result_name(result: &HistoryResult) -> &'static str {
            match result {
                $(HistoryResult::$history(_) => $name,)*
                HistoryResult::Server(_) => "server",
                HistoryResult::Cancel(_) => "cancel",
                HistoryResult::Subagent(_) => "subagent",
            }
        }
    };
}

result_variants! {
    RunShellCommand => RunShellCommand, "run_shell_command";
    ReadFiles => ReadFiles, "read_files";
    SearchCodebase => SearchCodebase, "search_codebase";
    ApplyFileDiffs => ApplyFileDiffs, "apply_file_diffs";
    SuggestPlan => SuggestPlan, "suggest_plan";
    SuggestCreatePlan => SuggestCreatePlan, "suggest_create_plan";
    Grep => Grep, "grep";
    FileGlob => FileGlob, "file_glob";
    ReadMcpResource => ReadMcpResource, "read_mcp_resource";
    CallMcpTool => CallMcpTool, "call_mcp_tool";
    WriteToLongRunningShellCommand => WriteToLongRunningShellCommand,
        "write_to_long_running_shell_command";
    SuggestNewConversation => SuggestNewConversation, "suggest_new_conversation";
    FileGlobV2 => FileGlobV2, "file_glob_v2";
    SuggestPrompt => SuggestPrompt, "suggest_prompt";
    OpenCodeReview => OpenCodeReview, "open_code_review";
    InitProject => InitProject, "init_project";
    ReadDocuments => ReadDocuments, "read_documents";
    EditDocuments => EditDocuments, "edit_documents";
    CreateDocuments => CreateDocuments, "create_documents";
    ReadShellCommandOutput => ReadShellCommandOutput, "read_shell_command_output";
    UseComputer => UseComputer, "use_computer";
    InsertReviewComments => InsertReviewComments, "insert_review_comments";
    RequestComputerUse => RequestComputerUseResult, "request_computer_use";
    ReadSkill => ReadSkill, "read_skill";
    FetchConversation => FetchConversation, "fetch_conversation";
    SendMessageToAgent => SendMessageToAgent, "send_message_to_agent";
    TransferShellCommandControlToUser => TransferShellCommandControlToUser,
        "transfer_shell_command_control_to_user";
    AskUserQuestion => AskUserQuestion, "ask_user_question";
    UploadFileArtifact => UploadFileArtifact, "upload_file_artifact";
    RunAgentsResult => RunAgentsResult, "run_agents_result";
    WaitForEvents => WaitForEvents, "wait_for_events";
    StartRecording => StartRecording, "start_recording";
    StopRecording => StopRecording, "stop_recording";
    DeniedByHook => DeniedByHook, "denied_by_hook";
}

// ---------------------------------------------------------------------------
// What the model sees of tool calls and tool results.
// ---------------------------------------------------------------------------

/// The chat form of a tool call from the history.
fn call_request(call: &message::ToolCall) -> ToolCallRequest {
    let (name, arguments) = match &call.tool {
        Some(Tool::RunShellCommand(run)) => (
            "run_shell_command",
            serde_json::json!({
                "command": run.command,
                "is_read_only": run.is_read_only,
                "is_risky": run.is_risky,
            })
            .to_string(),
        ),
        _ => ("unsupported_tool", "{}".to_owned()),
    };
    ToolCallRequest {
        id: call.tool_call_id.clone(),
        name: name.to_owned(),
        arguments,
    }
}

/// The text the model sees for a tool result.
pub fn render_result(result: &message::ToolCallResult) -> String {
    use run_shell_command_result::Result as Shell;
    match &result.result {
        Some(HistoryResult::RunShellCommand(run)) => match &run.result {
            Some(Shell::CommandFinished(finished)) => finished.output.clone(),
            Some(Shell::LongRunningCommandSnapshot(snapshot)) => snapshot.output.clone(),
            Some(Shell::PermissionDenied(_)) => {
                "The command was denied permission to run.".to_owned()
            }
            Some(Shell::TerminalBusy(_)) => "The terminal is busy with another command.".to_owned(),
            None => String::new(),
        },
        Some(HistoryResult::Cancel(())) => CANCELLED.to_owned(),
        Some(other) => format!(
            "The {} tool returned a result this server cannot read yet.",
            result_name(other)
        ),
        None => "The tool returned no result.".to_owned(),
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
