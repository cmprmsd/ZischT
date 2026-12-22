//! The tool catalogue: the functions offered to the model, the conversion of
//! the model's calls into the terminal's tool calls and back, and the text the
//! model sees for each tool result.

mod extra;
mod render;
mod results;
pub mod todos;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use warp_multi_agent_api::message::tool_call::apply_file_diffs::{DeleteFile, FileDiff, NewFile};
use warp_multi_agent_api::message::tool_call::read_shell_command_output::Delay;
use warp_multi_agent_api::message::tool_call::{
    read_files, ApplyFileDiffs, FileGlobV2, Grep, ReadFiles, ReadShellCommandOutput,
    RunShellCommand, Tool,
};
use warp_multi_agent_api::message::{self, ToolCall};
use warp_multi_agent_api::{FileContentLineRange, ToolType};

use super::events;
use super::mcp::McpCatalogue;
use crate::provider::{ToolCallRequest, ToolSpec};

pub use render::{render_result, render_result_offering, CANCELLED, INPUT_UNANSWERED};
pub use results::{input_result_name, rewrap_result};

/// The function that types into a running command.
pub const SEND_INPUT: &str = extra::SEND_INPUT;

/// The longest wait `wait_for_command` asks for; the terminal caps waits there too.
const MAX_WAIT_SECONDS: i64 = 120;

/// The catalogue in the order it is offered: function name and the
/// `supported_tools` entry that enables it.
const CATALOGUE: [(&str, ToolType); 6] = [
    ("run_shell_command", ToolType::RunShellCommand),
    ("wait_for_command", ToolType::ReadShellCommandOutput),
    ("read_files", ToolType::ReadFiles),
    ("edit_files", ToolType::ApplyFileDiffs),
    ("grep", ToolType::Grep),
    ("find_files", ToolType::FileGlobV2),
];

/// Whether the session offers `send_input_to_command`, which the text of
/// other results and of queries mentions only then.
pub fn offers_send_input(supported: &[ToolType]) -> bool {
    is_offered(ToolType::WriteToLongRunningShellCommand, supported)
}

/// An empty list means the terminal accepts every tool, except a question
/// to the user: the card is offered only to a terminal that lists it (and
/// the request's reader drops it when no user is there to answer).
fn is_offered(tool: ToolType, supported: &[ToolType]) -> bool {
    supported.contains(&tool) || (supported.is_empty() && tool != ToolType::AskUserQuestion)
}

/// Every function name with the `supported_tools` entry that enables it: the
/// core catalogue, then the extra tools.
fn all_tools() -> impl Iterator<Item = (&'static str, ToolType)> {
    CATALOGUE
        .into_iter()
        .chain(extra::EXTRAS.iter().map(|tool| (tool.name, tool.tool_type)))
}

/// Why a model call could not be used, as logged (`tool_call_repaired`,
/// `tool_call_unusable`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairKind {
    UnknownFunction,
    NotOffered,
    BadJson,
    MissingField,
    TooLarge,
    BadValue,
}

impl RepairKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RepairKind::UnknownFunction => "unknown_function",
            RepairKind::NotOffered => "not_offered",
            RepairKind::BadJson => "bad_json",
            RepairKind::MissingField => "missing_field",
            RepairKind::TooLarge => "too_large",
            RepairKind::BadValue => "bad_value",
        }
    }
}

/// A model call that cannot be used: the message is written for the model,
/// the kind is what the log says of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallError {
    pub kind: RepairKind,
    pub message: String,
}

impl CallError {
    pub fn new(kind: RepairKind, message: impl Into<String>) -> CallError {
        CallError {
            kind,
            message: message.into(),
        }
    }

    pub fn bad_json(error: serde_json::Error) -> CallError {
        CallError::new(
            RepairKind::BadJson,
            format!("Arguments were not valid JSON: {error}"),
        )
    }

    pub fn too_large(message: impl Into<String>) -> CallError {
        CallError::new(RepairKind::TooLarge, message)
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Any other refusal is a bad value.
impl From<String> for CallError {
    fn from(message: String) -> CallError {
        CallError::new(RepairKind::BadValue, message)
    }
}

/// The tool types of the MCP catalogue's functions (`mcp.rs`), offered for
/// the servers the terminal lists.
pub const MCP_TOOL_TYPES: [ToolType; 2] = [ToolType::CallMcpTool, ToolType::ReadMcpResource];

/// Every other tool type of the protocol, never offered to the model, with
/// the reason (docs/server.md, "Tools that stay unavailable", mirrors it).
/// A test checks that each protocol tool type is offered or listed here.
pub const NOT_OFFERED: [(ToolType, &str); 21] = [
    (
        ToolType::SearchCodebase,
        "needs Warp's codebase indexing service",
    ),
    (
        ToolType::SuggestPlan,
        "a suggestion card Warp's hosted agent makes; not built",
    ),
    (
        ToolType::SuggestCreatePlan,
        "a suggestion card Warp's hosted agent makes; not built",
    ),
    (ToolType::FileGlob, "replaced by FileGlobV2 (find_files)"),
    (
        ToolType::SuggestNewConversation,
        "a suggestion card Warp's hosted agent makes; not built",
    ),
    (
        ToolType::SuggestPrompt,
        "a suggestion card Warp's hosted agent makes; not built",
    ),
    (
        ToolType::OpenCodeReview,
        "opening the code review panel; not built",
    ),
    (
        ToolType::InitProject,
        "the stock terminal's project setup flow; not built",
    ),
    (
        ToolType::Subagent,
        "sub-agents are not built; the server opens CLI sub-tasks itself",
    ),
    (ToolType::UseComputer, "controls the desktop; left out"),
    (
        ToolType::InsertReviewComments,
        "code review comments; not built",
    ),
    (ToolType::ReadSkill, "skills are not built"),
    (
        ToolType::RequestComputerUse,
        "controls the desktop; left out",
    ),
    (
        ToolType::FetchConversation,
        "reads conversations from Warp's cloud",
    ),
    (
        ToolType::SendMessageToAgent,
        "agent-to-agent messages; orchestration is not built",
    ),
    (
        ToolType::TransferShellCommandControlToUser,
        "handing a running command to the user; the user takes over from the card instead",
    ),
    (
        ToolType::UploadFileArtifact,
        "uploads to Warp's cloud storage",
    ),
    (ToolType::RunAgents, "orchestration is not built"),
    (ToolType::WaitForEvents, "orchestration is not built"),
    (ToolType::StartRecording, "recording needs Warp's cloud"),
    (ToolType::StopRecording, "recording needs Warp's cloud"),
];

pub fn offered_names(supported: &[ToolType]) -> Vec<&'static str> {
    all_tools()
        .filter(|(_, tool)| is_offered(*tool, supported))
        .map(|(name, _)| name)
        .collect()
}

/// Specs for the tools the terminal listed in supported_tools, in the fixed order of the catalogue.
pub fn specs(supported: &[ToolType]) -> Vec<ToolSpec> {
    offered_names(supported).into_iter().map(spec).collect()
}

fn spec(name: &str) -> ToolSpec {
    if let Some(tool) = extra::find(name) {
        let (description, parameters) = (tool.spec)();
        return ToolSpec {
            name: name.to_owned(),
            description: description.to_owned(),
            parameters,
        };
    }
    let (description, parameters) = match name {
        "run_shell_command" => (
            "Run a shell command in the user's terminal session, in its current directory. \
             The user may be asked to approve it first. A command still running after about \
             two seconds returns the output so far and a command_id instead of a final \
             result; pass that command_id to wait_for_command to get the rest. Avoid \
             interactive programs and commands that wait for input.",
            object(
                json!({
                    "command": {"type": "string", "description": "The command line to run."},
                    "is_read_only": {
                        "type": "boolean",
                        "default": false,
                        "description": "true only if the command changes nothing: no file \
                                        writes, installs, or other side effects."
                    },
                    "is_risky": {
                        "type": "boolean",
                        "default": true,
                        "description": "true unless the command only reads state."
                    },
                    "uses_pager": {
                        "type": "boolean",
                        "default": false,
                        "description": "true if the command may open a pager (for example \
                                        git log or man); its output is then piped through cat."
                    }
                }),
                &["command"],
            ),
        ),
        "wait_for_command" => (
            "Wait for a command that run_shell_command reported as still running, and return \
             its output. With seconds, wait at most that long: the result is the output so far, \
             or the final result if the command finishes sooner. Without seconds, wait until \
             the command finishes (at most 120 seconds, after which the output so far is \
             returned).",
            object(
                json!({
                    "command_id": {
                        "type": "string",
                        "description": "The command_id from the still-running result."
                    },
                    "seconds": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_WAIT_SECONDS,
                        "description": "How long to wait. Omit to wait until the command finishes."
                    }
                }),
                &["command_id"],
            ),
        ),
        "read_files" => (
            "Read text files. Every line of the result starts with its line number and a bar, \
             as in `12|text`. Give start_line and end_line to read part of a large file; omit \
             both for the whole file. Very long results are cut in the middle, so read large \
             files in parts.",
            object(
                json!({
                    "files": {
                        "type": "array",
                        "minItems": 1,
                        "items": object(
                            json!({
                                "path": {
                                    "type": "string",
                                    "description": "Relative to the current directory, or absolute."
                                },
                                "start_line": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "description": "First line to read, 1-based."
                                },
                                "end_line": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "description": "Last line to read, 1-based and inclusive."
                                }
                            }),
                            &["path"],
                        )
                    }
                }),
                &["files"],
            ),
        ),
        "edit_files" => (
            "Change files in one step that the user reviews: replace text in existing files, \
             create new files, delete files. The user may edit or reject the change. Each \
             edit replaces a block of whole lines: copy `search` from the current file (read \
             it first) as complete lines. The terminal tries an exact match, then a match \
             ignoring indentation, then a close fuzzy match; where several places match it \
             takes the best one (the first of equally good ones), so include enough lines to \
             make the block unique. Search lines may keep the `N|` prefixes that read_files \
             shows, on every line or on none; they pin the match to those lines. Never put \
             such prefixes in `replace`. An edit whose search matches nothing makes the call \
             fail with an error. new_files is for files that do not exist yet. Give at least \
             one of edits, new_files and deleted_files.",
            object(
                json!({
                    "summary": {
                        "type": "string",
                        "description": "One line describing the change, shown to the user."
                    },
                    "edits": {
                        "type": "array",
                        "items": object(
                            json!({
                                "path": {"type": "string"},
                                "search": {
                                    "type": "string",
                                    "description": "Whole lines copied from the file."
                                },
                                "replace": {
                                    "type": "string",
                                    "description": "The lines that take their place."
                                }
                            }),
                            &["path", "search", "replace"],
                        )
                    },
                    "new_files": {
                        "type": "array",
                        "items": object(
                            json!({
                                "path": {"type": "string"},
                                "content": {"type": "string"}
                            }),
                            &["path", "content"],
                        )
                    },
                    "deleted_files": {"type": "array", "items": {"type": "string"}}
                }),
                &["summary"],
            ),
        ),
        "grep" => (
            "Search file contents, recursively under path (a directory or one file), for \
             lines matching any of the queries. Queries are regular expressions (extended \
             syntax, case-sensitive): escape characters such as . ( [ { * + ? to match them \
             literally. Results are file paths and line numbers only, without the matching \
             text; use read_files to see the lines. Hidden files and files ignored by git may \
             be skipped. The search engine differs between sessions, so stick to basic \
             extended syntax: no \\d, \\w or lookaround.",
            object(
                json!({
                    "queries": {
                        "type": "array",
                        "minItems": 1,
                        "items": {"type": "string"}
                    },
                    "path": {
                        "type": "string",
                        "default": ".",
                        "description": "Directory or file to search; defaults to the current directory."
                    }
                }),
                &["queries"],
            ),
        ),
        "find_files" => (
            "Find files by name under search_dir, recursively. Patterns are globs matched \
             against file names and support ?, * and [...], for example `*.rs` or \
             `Cargo.toml`. Returns the matching paths.",
            object(
                json!({
                    "patterns": {
                        "type": "array",
                        "minItems": 1,
                        "items": {"type": "string"}
                    },
                    "search_dir": {
                        "type": "string",
                        "default": ".",
                        "description": "Directory to search; defaults to the current directory."
                    }
                }),
                &["patterns"],
            ),
        ),
        other => unreachable!("catalogue entry {other} has no schema"),
    };
    ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        parameters,
    }
}

/// A JSON schema object with these properties and required keys.
fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

// ---------------------------------------------------------------------------
// Model calls -> protocol calls
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ShellArguments {
    command: String,
    is_read_only: Option<bool>,
    is_risky: Option<bool>,
    uses_pager: Option<bool>,
}

#[derive(Deserialize)]
struct WaitArguments {
    command_id: String,
    seconds: Option<i64>,
}

#[derive(Deserialize)]
struct ReadArguments {
    files: Vec<FileArgument>,
}

#[derive(Deserialize)]
struct FileArgument {
    path: String,
    start_line: Option<u32>,
    end_line: Option<u32>,
}

#[derive(Deserialize)]
struct EditArguments {
    summary: String,
    #[serde(default)]
    edits: Vec<EditArgument>,
    #[serde(default)]
    new_files: Vec<NewFileArgument>,
    #[serde(default)]
    deleted_files: Vec<String>,
}

#[derive(Deserialize)]
struct EditArgument {
    path: String,
    search: String,
    replace: String,
}

#[derive(Deserialize)]
struct NewFileArgument {
    path: String,
    content: String,
}

#[derive(Deserialize)]
struct GrepArguments {
    queries: Vec<String>,
    path: Option<String>,
}

#[derive(Deserialize)]
struct FindArguments {
    patterns: Vec<String>,
    search_dir: Option<String>,
}

/// `call` aimed at the running command `command_id`: in a CLI sub-task that
/// command is the only one to type into or wait for (the terminal runs one
/// command at a time), so a `send_input_to_command` or `wait_for_command`
/// call names it whatever id, or none, the model gave. Other calls, and
/// arguments that are not an object, are left as they are.
pub fn for_command(call: &ToolCallRequest, command_id: &str) -> ToolCallRequest {
    let mut call = call.clone();
    if call.name != SEND_INPUT && call.name != "wait_for_command" {
        return call;
    }
    if let Ok(Value::Object(mut arguments)) = serde_json::from_str::<Value>(&call.arguments) {
        arguments.insert(
            "command_id".to_owned(),
            Value::String(command_id.to_owned()),
        );
        call.arguments = Value::Object(arguments).to_string();
    }
    call
}

/// A model function call -> the protocol tool call. Err text is written for the model.
pub fn parse_call(
    call: &ToolCallRequest,
    supported: &[ToolType],
    mcp: &McpCatalogue,
) -> Result<ToolCall, CallError> {
    let mut offered = offered_names(supported);
    let mcp_names = mcp.names();
    offered.extend(mcp_names.iter().copied());
    let available = offered.join(", ");
    let tool = if McpCatalogue::owns(&call.name) {
        if !mcp_names.contains(&call.name.as_str()) {
            return Err(CallError::new(
                RepairKind::UnknownFunction,
                format!(
                    "There is no tool named {:?}. Available tools: {available}.",
                    call.name
                ),
            ));
        }
        mcp.parse(&call.name, &call.arguments)?
    } else {
        builtin_call(call, supported, &available)?
    };
    let tool_call_id = if call.id.is_empty() {
        events::new_id()
    } else {
        call.id.clone()
    };
    Ok(ToolCall {
        tool_call_id,
        tool: Some(tool),
    })
}

/// The function a model call names, as logged: `mcp` for any MCP function
/// (its name holds a server's and a tool's name), `unknown` for a name the
/// server never offers.
pub fn repair_tool(call: &ToolCallRequest) -> &'static str {
    if McpCatalogue::owns(&call.name) {
        "mcp"
    } else if call.name == todos::UPDATE_TODOS {
        todos::UPDATE_TODOS
    } else {
        all_tools()
            .find(|(name, _)| *name == call.name)
            .map_or("unknown", |(name, _)| name)
    }
}

/// A call of one of the server's own functions -> the protocol tool.
fn builtin_call(
    call: &ToolCallRequest,
    supported: &[ToolType],
    available: &str,
) -> Result<Tool, CallError> {
    let Some((name, tool_type)) = all_tools().find(|(name, _)| *name == call.name) else {
        return Err(CallError::new(
            RepairKind::UnknownFunction,
            format!(
                "There is no tool named {:?}. Available tools: {available}.",
                call.name
            ),
        ));
    };
    if !is_offered(tool_type, supported) {
        return Err(CallError::new(
            RepairKind::NotOffered,
            format!(
                "The tool {name} is not available in this session. Available tools: {available}."
            ),
        ));
    }
    let arguments: Value = serde_json::from_str(&call.arguments).map_err(CallError::bad_json)?;
    if let Some(tool) = extra::find(name) {
        return (tool.parse)(arguments);
    }
    let tool = match name {
        "run_shell_command" => shell_call(read_arguments(name, arguments)?)?,
        "wait_for_command" => wait_call(read_arguments(name, arguments)?)?,
        "read_files" => read_call(read_arguments(name, arguments)?)?,
        "edit_files" => edit_call(read_arguments(name, arguments)?)?,
        "grep" => grep_call(read_arguments(name, arguments)?)?,
        "find_files" => find_call(read_arguments(name, arguments)?)?,
        other => {
            return Err(CallError::new(
                RepairKind::UnknownFunction,
                format!("The tool {other} cannot be used in this build."),
            ))
        }
    };
    Ok(tool)
}

fn read_arguments<T: DeserializeOwned>(name: &str, arguments: Value) -> Result<T, CallError> {
    serde_json::from_value(arguments).map_err(|err| {
        // serde_json has no error kind for a missing field; its message is the
        // only place that says so.
        let kind = if err.to_string().starts_with("missing field") {
            RepairKind::MissingField
        } else {
            RepairKind::BadValue
        };
        CallError::new(kind, format!("Invalid arguments for {name}: {err}"))
    })
}

fn require(present: bool, message: &str) -> Result<(), CallError> {
    require_as(RepairKind::BadValue, present, message)
}

/// `require` for an argument that is there but empty.
fn require_given(present: bool, message: &str) -> Result<(), CallError> {
    require_as(RepairKind::MissingField, present, message)
}

fn require_as(kind: RepairKind, present: bool, message: &str) -> Result<(), CallError> {
    if present {
        Ok(())
    } else {
        Err(CallError::new(kind, message))
    }
}

/// A command is risky and not read-only unless the model says otherwise, so
/// the terminal's "agent decides" setting does not run it unasked.
fn shell_call(arguments: ShellArguments) -> Result<Tool, CallError> {
    require_given(
        !arguments.command.trim().is_empty(),
        "The command is empty: give the command line in command.",
    )?;
    Ok(Tool::RunShellCommand(RunShellCommand {
        command: arguments.command,
        is_read_only: arguments.is_read_only.unwrap_or(false),
        is_risky: arguments.is_risky.unwrap_or(true),
        uses_pager: arguments.uses_pager.unwrap_or(false),
        ..Default::default()
    }))
}

fn wait_call(arguments: WaitArguments) -> Result<Tool, CallError> {
    require_given(
        !arguments.command_id.trim().is_empty(),
        "command_id is empty: give the command_id of the still-running command.",
    )?;
    let delay = match arguments.seconds {
        Some(seconds) => Delay::Duration(prost_types::Duration {
            seconds: seconds.clamp(1, MAX_WAIT_SECONDS),
            nanos: 0,
        }),
        None => Delay::OnCompletion(()),
    };
    Ok(Tool::ReadShellCommandOutput(ReadShellCommandOutput {
        command_id: arguments.command_id,
        delay: Some(delay),
    }))
}

/// The terminal reads `start..end` with an exclusive end, while the model gives
/// an inclusive end_line.
fn read_call(arguments: ReadArguments) -> Result<Tool, CallError> {
    require_given(
        !arguments.files.is_empty(),
        "files is empty: list at least one file to read.",
    )?;
    let mut files = Vec::with_capacity(arguments.files.len());
    for file in arguments.files {
        require_given(
            !file.path.trim().is_empty(),
            "A file path in files is empty.",
        )?;
        let line_ranges = match (file.start_line, file.end_line) {
            (None, None) => Vec::new(),
            (start, end) => {
                let start = start.unwrap_or(1).max(1);
                let end = match end {
                    Some(end) if end < start => {
                        return Err(format!(
                            "For {}, end_line {end} is before start_line {start}.",
                            file.path
                        )
                        .into())
                    }
                    Some(end) => end.saturating_add(1),
                    None => u32::MAX,
                };
                vec![FileContentLineRange { start, end }]
            }
        };
        files.push(read_files::File {
            name: file.path,
            line_ranges,
        });
    }
    Ok(Tool::ReadFiles(ReadFiles { files }))
}

fn edit_call(arguments: EditArguments) -> Result<Tool, CallError> {
    require(
        !(arguments.edits.is_empty()
            && arguments.new_files.is_empty()
            && arguments.deleted_files.is_empty()),
        "Nothing to do: give at least one of edits, new_files and deleted_files.",
    )?;
    for edit in &arguments.edits {
        require_given(
            !edit.search.is_empty(),
            "An edit has an empty search: copy the lines to replace from the file, or use new_files to create a file.",
        )?;
    }
    Ok(Tool::ApplyFileDiffs(ApplyFileDiffs {
        summary: arguments.summary,
        diffs: arguments
            .edits
            .into_iter()
            .map(|edit| FileDiff {
                file_path: edit.path,
                search: edit.search,
                replace: edit.replace,
            })
            .collect(),
        new_files: arguments
            .new_files
            .into_iter()
            .map(|file| NewFile {
                file_path: file.path,
                content: file.content,
                allow_overwrite: false,
            })
            .collect(),
        deleted_files: arguments
            .deleted_files
            .into_iter()
            .map(|file_path| DeleteFile { file_path })
            .collect(),
        v4a_updates: Vec::new(),
    }))
}

/// An absent or empty directory means the session's current directory.
fn directory_or_current(directory: Option<String>) -> String {
    directory
        .filter(|directory| !directory.trim().is_empty())
        .unwrap_or_else(|| ".".to_owned())
}

fn grep_call(arguments: GrepArguments) -> Result<Tool, CallError> {
    require_given(
        !arguments.queries.is_empty(),
        "queries is empty: give at least one regular expression.",
    )?;
    Ok(Tool::Grep(Grep {
        queries: arguments.queries,
        path: directory_or_current(arguments.path),
    }))
}

fn find_call(arguments: FindArguments) -> Result<Tool, CallError> {
    require_given(
        !arguments.patterns.is_empty(),
        "patterns is empty: give at least one file name pattern.",
    )?;
    Ok(Tool::FileGlobV2(FileGlobV2 {
        patterns: arguments.patterns,
        search_dir: directory_or_current(arguments.search_dir),
        ..Default::default()
    }))
}

// ---------------------------------------------------------------------------
// Protocol calls -> model calls
// ---------------------------------------------------------------------------

/// The function name and JSON arguments for a tool call in history, for chat
/// conversion; None for a tool outside the catalogue. MCP calls are named
/// from `mcp`, the request's listing, even when their server is gone.
pub fn call_name_and_arguments(
    call: &message::ToolCall,
    mcp: &McpCatalogue,
) -> Option<(String, String)> {
    let tool = call.tool.as_ref()?;
    if let Some(named) = mcp.history_call(tool) {
        return Some(named);
    }
    if let Some((name, arguments)) = extra::history_call(tool) {
        return Some((name.to_owned(), arguments.to_string()));
    }
    let (name, arguments) = match tool {
        Tool::RunShellCommand(run) => (
            "run_shell_command",
            json!({
                "command": run.command,
                "is_read_only": run.is_read_only,
                "is_risky": run.is_risky,
                "uses_pager": run.uses_pager,
            }),
        ),
        Tool::ReadShellCommandOutput(read) => {
            let mut arguments = json!({"command_id": read.command_id});
            if let Some(Delay::Duration(duration)) = &read.delay {
                arguments["seconds"] = json!(duration.seconds);
            }
            ("wait_for_command", arguments)
        }
        Tool::ReadFiles(read) => {
            let files: Vec<Value> = read
                .files
                .iter()
                .flat_map(|file| {
                    if file.line_ranges.is_empty() {
                        return vec![json!({"path": file.name})];
                    }
                    file.line_ranges
                        .iter()
                        .map(|range| {
                            let mut entry = json!({"path": file.name, "start_line": range.start});
                            if range.end != u32::MAX {
                                entry["end_line"] = json!(range.end.saturating_sub(1));
                            }
                            entry
                        })
                        .collect()
                })
                .collect();
            ("read_files", json!({ "files": files }))
        }
        Tool::ApplyFileDiffs(apply) => (
            "edit_files",
            json!({
                "summary": apply.summary,
                "edits": apply.diffs.iter().map(|diff| json!({
                    "path": diff.file_path,
                    "search": diff.search,
                    "replace": diff.replace,
                })).collect::<Vec<_>>(),
                "new_files": apply.new_files.iter().map(|file| json!({
                    "path": file.file_path,
                    "content": file.content,
                })).collect::<Vec<_>>(),
                "deleted_files": apply.deleted_files.iter()
                    .map(|file| file.file_path.as_str())
                    .collect::<Vec<_>>(),
            }),
        ),
        Tool::Grep(grep) => ("grep", json!({"queries": grep.queries, "path": grep.path})),
        Tool::FileGlobV2(glob) => (
            "find_files",
            json!({"patterns": glob.patterns, "search_dir": glob.search_dir}),
        ),
        _ => return None,
    };
    Some((name.to_owned(), arguments.to_string()))
}

/// The function name of a tool call in the catalogue, `mcp` / `mcp_resource`
/// for MCP calls (their names are the user's configuration and are not
/// logged); None for other tools.
pub fn call_name(call: &message::ToolCall) -> Option<&'static str> {
    let tool = call.tool.as_ref()?;
    if let Some(name) = extra::call_name(tool) {
        return Some(name);
    }
    Some(match tool {
        Tool::CallMcpTool(_) => "mcp",
        Tool::ReadMcpResource(_) => "mcp_resource",
        Tool::RunShellCommand(_) => "run_shell_command",
        Tool::ReadShellCommandOutput(_) => "wait_for_command",
        Tool::ReadFiles(_) => "read_files",
        Tool::ApplyFileDiffs(_) => "edit_files",
        Tool::Grep(_) => "grep",
        Tool::FileGlobV2(_) => "find_files",
        _ => return None,
    })
}

/// The protocol field name of a tool call's tool, "unknown" when unset.
#[allow(deprecated)]
pub fn protocol_name(call: &message::ToolCall) -> &'static str {
    let Some(tool) = &call.tool else {
        return "unknown";
    };
    match tool {
        Tool::RunShellCommand(_) => "run_shell_command",
        Tool::SearchCodebase(_) => "search_codebase",
        Tool::Server(_) => "server",
        Tool::ReadFiles(_) => "read_files",
        Tool::ApplyFileDiffs(_) => "apply_file_diffs",
        Tool::SuggestPlan(_) => "suggest_plan",
        Tool::SuggestCreatePlan(_) => "suggest_create_plan",
        Tool::Grep(_) => "grep",
        Tool::FileGlob(_) => "file_glob",
        Tool::ReadMcpResource(_) => "read_mcp_resource",
        Tool::CallMcpTool(_) => "call_mcp_tool",
        Tool::WriteToLongRunningShellCommand(_) => "write_to_long_running_shell_command",
        Tool::SuggestNewConversation(_) => "suggest_new_conversation",
        Tool::FileGlobV2(_) => "file_glob_v2",
        Tool::SuggestPrompt(_) => "suggest_prompt",
        Tool::OpenCodeReview(_) => "open_code_review",
        Tool::InitProject(_) => "init_project",
        Tool::Subagent(_) => "subagent",
        Tool::ReadDocuments(_) => "read_documents",
        Tool::EditDocuments(_) => "edit_documents",
        Tool::CreateDocuments(_) => "create_documents",
        Tool::ReadShellCommandOutput(_) => "read_shell_command_output",
        Tool::UseComputer(_) => "use_computer",
        Tool::InsertReviewComments(_) => "insert_review_comments",
        Tool::ReadSkill(_) => "read_skill",
        Tool::RequestComputerUse(_) => "request_computer_use",
        Tool::FetchConversation(_) => "fetch_conversation",
        Tool::SendMessageToAgent(_) => "send_message_to_agent",
        Tool::TransferShellCommandControlToUser(_) => "transfer_shell_command_control_to_user",
        Tool::AskUserQuestion(_) => "ask_user_question",
        Tool::UploadFileArtifact(_) => "upload_file_artifact",
        Tool::RunAgents(_) => "run_agents",
        Tool::WaitForEvents(_) => "wait_for_events",
        Tool::StartRecording(_) => "start_recording",
        Tool::StopRecording(_) => "stop_recording",
    }
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
