//! Tools beyond the core catalogue. Each one is a [`ExtraTool`] entry (its
//! function name, the `supported_tools` entry that enables it, its schema
//! and its parser) plus an arm in [`history_call`], [`call_name`] and
//! [`render`], so a tool is added in one place and `tools.rs` only walks the
//! table.
//!
//! `send_input_to_command` writes to a command that is still running
//! (`write_to_long_running_shell_command`, tools §2.2). The protocol call has
//! no approval field: the terminal's profile decides whether the user is
//! asked (by default for every write). The function's `line` mode is sent
//! as protocol `raw`, the text and a carriage return: the terminal's own
//! line mode types Ctrl-A first, which a plain prompt reads as a character.
//!
//! `create_plan`, `edit_plan` and `read_plan` are the terminal's documents
//! (`create_documents`, `edit_documents`, `read_documents`, tools §3.1): a
//! plan opens in a pane, the user may edit it there, and it is addressed by
//! the UUID the terminal gave it. The terminal silently drops an id that is
//! not a UUID, so such a call is repaired here and never sent.
//!
//! `ask_user` is the terminal's question card (`ask_user_question`, tools
//! §3.4): one to four multiple-choice questions, answered with the chosen
//! labels or the user's own words. The terminal ignores an out-of-range
//! recommendation without a word, so every bound is checked here and a call
//! outside them is repaired, never sent.

use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::{json, Value};
use warp_multi_agent_api::ask_user_question::{self, question::QuestionType, MultipleChoice};
use warp_multi_agent_api::ask_user_question_result::{self, answer_item};
use warp_multi_agent_api::message::tool_call::create_documents::NewDocument;
use warp_multi_agent_api::message::tool_call::edit_documents::DocumentDiff;
use warp_multi_agent_api::message::tool_call::read_documents;
use warp_multi_agent_api::message::tool_call::write_to_long_running_shell_command::{mode, Mode};
use warp_multi_agent_api::message::tool_call::{CreateDocuments, EditDocuments, ReadDocuments};
use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::AskUserQuestion;
use warp_multi_agent_api::{
    create_documents_result, edit_documents_result, read_documents_result, shell_command_error,
    write_to_long_running_shell_command_result, DocumentContent, LongRunningShellCommandSnapshot,
    ShellCommandFinished,
};

use warp_multi_agent_api::message::tool_call::{Tool, WriteToLongRunningShellCommand};
use warp_multi_agent_api::ToolType;

use super::render::COMMAND_OUTPUT_CHARS;
use super::{object, read_arguments, require, require_given, CallError};
use crate::agent::attachments::{cut, fenced, line};

/// One tool of this module.
pub(super) struct ExtraTool {
    pub name: &'static str,
    /// The `supported_tools` entry without which the tool is not offered.
    pub tool_type: ToolType,
    /// Description and JSON schema of the parameters.
    pub spec: fn() -> (&'static str, Value),
    /// The model's arguments -> the protocol tool. Err text is for the model.
    pub parse: fn(Value) -> Result<Tool, CallError>,
}

pub(super) const SEND_INPUT: &str = "send_input_to_command";
pub(super) const CREATE_PLAN: &str = "create_plan";
pub(super) const EDIT_PLAN: &str = "edit_plan";
pub(super) const READ_PLAN: &str = "read_plan";
pub(super) const ASK_USER: &str = "ask_user";

/// Offered after the core catalogue, in this order.
pub(super) const EXTRAS: [ExtraTool; 5] = [
    ExtraTool {
        name: SEND_INPUT,
        tool_type: ToolType::WriteToLongRunningShellCommand,
        spec: send_input_spec,
        parse: send_input_call,
    },
    ExtraTool {
        name: CREATE_PLAN,
        tool_type: ToolType::CreateDocuments,
        spec: create_plan_spec,
        parse: create_plan_call,
    },
    ExtraTool {
        name: EDIT_PLAN,
        tool_type: ToolType::EditDocuments,
        spec: edit_plan_spec,
        parse: edit_plan_call,
    },
    ExtraTool {
        name: READ_PLAN,
        tool_type: ToolType::ReadDocuments,
        spec: read_plan_spec,
        parse: read_plan_call,
    },
    ExtraTool {
        name: ASK_USER,
        tool_type: ToolType::AskUserQuestion,
        spec: ask_user_spec,
        parse: ask_user_call,
    },
];

pub(super) fn find(name: &str) -> Option<&'static ExtraTool> {
    EXTRAS.iter().find(|tool| tool.name == name)
}

/// The function name and arguments of a history call of one of these tools.
pub(super) fn history_call(tool: &Tool) -> Option<(&'static str, Value)> {
    match tool {
        Tool::WriteToLongRunningShellCommand(write) => {
            Some((SEND_INPUT, send_input_arguments(write)))
        }
        Tool::CreateDocuments(create) => Some((CREATE_PLAN, create_plan_arguments(create))),
        Tool::EditDocuments(edit) => Some((EDIT_PLAN, edit_plan_arguments(edit))),
        Tool::ReadDocuments(read) => Some((READ_PLAN, read_plan_arguments(read))),
        Tool::AskUserQuestion(ask) => Some((ASK_USER, ask_user_arguments(ask))),
        _ => None,
    }
}

/// The function name of a call of one of these tools.
pub(super) fn call_name(tool: &Tool) -> Option<&'static str> {
    match tool {
        Tool::WriteToLongRunningShellCommand(_) => Some(SEND_INPUT),
        Tool::CreateDocuments(_) => Some(CREATE_PLAN),
        Tool::EditDocuments(_) => Some(EDIT_PLAN),
        Tool::ReadDocuments(_) => Some(READ_PLAN),
        Tool::AskUserQuestion(_) => Some(ASK_USER),
        _ => None,
    }
}

/// The model's text for a result of one of these tools; None for others.
/// `call` is the arguments of the call the result answers, when the history
/// holds it: the answers to `ask_user` name the questions from there.
pub(super) fn render(result: &HistoryResult, call: Option<&str>) -> Option<String> {
    match result {
        HistoryResult::WriteToLongRunningShellCommand(written) => {
            Some(send_input_result(written.result.as_ref()))
        }
        HistoryResult::CreateDocuments(created) => Some(created_result(created.result.as_ref())),
        HistoryResult::EditDocuments(edited) => Some(edited_result(edited.result.as_ref())),
        HistoryResult::ReadDocuments(read) => Some(read_result(read.result.as_ref())),
        HistoryResult::AskUserQuestion(asked) => Some(answers(asked.result.as_ref(), call)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// send_input_to_command
// ---------------------------------------------------------------------------

/// Most bytes one call sends, after decoding (a line's carriage return
/// included): enough for a prompt's answer or a short paste, small enough
/// that the approval card showing the input rarely outgrows the window.
pub const MAX_INPUT_BYTES: usize = 1024;

/// Key names accepted as the whole of a raw input, and their bytes.
const KEYS: [(&str, &[u8]); 4] = [
    ("ctrl-c", &[0x03]),
    ("ctrl-d", &[0x04]),
    ("enter", b"\r"),
    ("esc", &[0x1b]),
];

/// Whole inputs that look like a key the server has no name for.
const OTHER_KEYS: [&str; 18] = [
    "tab",
    "up",
    "down",
    "left",
    "right",
    "escape",
    "return",
    "backspace",
    "space",
    "delete",
    "del",
    "home",
    "end",
    "pageup",
    "pagedown",
    "page-up",
    "page-down",
    "insert",
];
const MODIFIERS: [&str; 5] = ["ctrl", "alt", "shift", "meta", "cmd"];

const RAW_SYNTAX: &str = "In raw mode the input is sent as bytes: \\xNN (a backslash, x and two \
                          hex digits) is one byte and \\\\ is a backslash; any other backslash \
                          is an error. Or the whole input is one key name: ctrl-c, ctrl-d, enter \
                          or esc.";

fn send_input_spec() -> (&'static str, Value) {
    (
        "Send input to a command that is still running, by the command_id that \
         run_shell_command or wait_for_command gave for it: answer a prompt, type into a \
         REPL, or stop the command. The user may be asked to approve each input. Modes: \
         line (default) types one line of text and presses Enter, so do not end it with a \
         newline; block pastes multi-line text as it is; raw sends bytes, with \\xNN for one byte \
         (\\x1b[A is the Up key) and \\\\ for a backslash, or the whole input one of the key \
         names ctrl-c (interrupt), ctrl-d (end of input), enter and esc. At most 1024 bytes \
         per call. The result is the command's output shortly after the input, or its final \
         result if it finished.",
        object(
            json!({
                "command_id": {
                    "type": "string",
                    "description": "The command_id from the still-running result."
                },
                "input": {
                    "type": "string",
                    "description": "The text to send; in raw mode \\xNN escapes or a key name."
                },
                "mode": {
                    "type": "string",
                    "enum": ["line", "raw", "block"],
                    "default": "line"
                }
            }),
            &["command_id", "input"],
        ),
    )
}

#[derive(Deserialize)]
struct SendInputArguments {
    command_id: String,
    input: String,
    mode: Option<String>,
}

fn send_input_call(arguments: Value) -> Result<Tool, CallError> {
    let arguments: SendInputArguments = read_arguments(SEND_INPUT, arguments)?;
    require_given(
        !arguments.command_id.trim().is_empty(),
        "command_id is empty: give the command_id of the still-running command.",
    )?;
    let (input, mode) = match arguments.mode.as_deref().unwrap_or("line") {
        "line" => (line_input(&arguments.input)?, mode::Mode::Raw(())),
        "block" => {
            require_given(
                !arguments.input.is_empty(),
                "input is empty: give the text to paste.",
            )?;
            // The approval card draws a block paste as plain text, so a
            // control character in it would go out unseen.
            require(
                !arguments
                    .input
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t'),
                "input holds a control character: block mode is for pasting plain text \
                 (line breaks and tabs only). Use raw mode for control keys such as Enter, \
                 Esc or ctrl-c.",
            )?;
            (arguments.input.into_bytes(), mode::Mode::Block(()))
        }
        "raw" => (decode_raw(&arguments.input)?, mode::Mode::Raw(())),
        other => {
            return Err(format!(
                "mode {other:?} is not known: use line, raw or block."
            ).into())
        }
    };
    if input.len() > MAX_INPUT_BYTES {
        return Err(CallError::too_large(format!(
            "input is {} bytes; at most {MAX_INPUT_BYTES} bytes are sent in one call. Send it \
             in parts.",
            input.len()
        )));
    }
    Ok(Tool::WriteToLongRunningShellCommand(
        WriteToLongRunningShellCommand {
            input,
            // Always set: the terminal reads an unset mode as raw.
            mode: Some(Mode { mode: Some(mode) }),
            command_id: arguments.command_id,
        },
    ))
}

/// The text and a carriage return (Enter), sent raw. One line break the
/// model put at the end is dropped rather than sent as a second Enter; one
/// left inside is repaired, since it would press Enter in the middle.
fn line_input(input: &str) -> Result<Vec<u8>, CallError> {
    let input = input
        .strip_suffix("\r\n")
        .or_else(|| input.strip_suffix('\n'))
        .or_else(|| input.strip_suffix('\r'))
        .unwrap_or(input);
    require(
        !input.contains(['\n', '\r']),
        "input holds a line break: line mode types one line and presses Enter. For \
         multi-line text use block mode, or send each line in separate calls.",
    )?;
    let mut bytes = Vec::with_capacity(input.len() + 1);
    bytes.extend_from_slice(input.as_bytes());
    bytes.push(b'\r');
    Ok(bytes)
}

/// The whole input as a key name is matched without surrounding spaces and
/// case.
fn key_name(input: &str) -> &str {
    input.trim_matches(|c: char| c.is_ascii_whitespace())
}

fn decode_raw(input: &str) -> Result<Vec<u8>, CallError> {
    let name = key_name(input);
    if let Some((_, bytes)) = KEYS.iter().find(|(key, _)| name.eq_ignore_ascii_case(key)) {
        return Ok(bytes.to_vec());
    }
    if looks_like_a_key(name) {
        let first = name.as_bytes()[0];
        return Err(format!(
            "{name:?} is not a key name this tool knows. {RAW_SYNTAX} Write other keys as \
             bytes, for example \\x09 for Tab, \\x1a for ctrl-z, \\x1b[A for Up. To send \
             the word {name:?} itself, use line mode, or in raw mode escape its first letter: \
             \\x{first:02x}{}.",
            &name[1..]
        ).into());
    }
    require_given(!input.is_empty(), "input is empty: give the bytes to send.")?;
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'\\' {
            decoded.push(bytes[index]);
            index += 1;
            continue;
        }
        match bytes.get(index + 1) {
            Some(b'\\') => {
                decoded.push(b'\\');
                index += 2;
            }
            Some(b'x') => {
                let byte = bytes
                    .get(index + 2..index + 4)
                    .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
                    .and_then(|hex| std::str::from_utf8(hex).ok())
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                    .ok_or_else(|| format!("Invalid escape in input. {RAW_SYNTAX}"))?;
                decoded.push(byte);
                index += 4;
            }
            _ => return Err(format!("Invalid escape in input. {RAW_SYNTAX}").into()),
        }
    }
    Ok(decoded)
}

/// True for `ctrl-z`, `alt+x`, `tab`, `up` and the like.
fn looks_like_a_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if OTHER_KEYS.contains(&lower.as_str()) {
        return true;
    }
    lower.split_once(['-', '+']).is_some_and(|(modifier, key)| {
        MODIFIERS.contains(&modifier) && !key.is_empty() && !key.contains(char::is_whitespace)
    })
}

/// The arguments the model would have written for `write`; parsing them
/// gives the same call back.
fn send_input_arguments(write: &WriteToLongRunningShellCommand) -> Value {
    let (mode, input) = match write.mode.as_ref().and_then(|mode| mode.mode) {
        // The terminal's own line mode, from history written before the
        // server sent lines raw.
        Some(mode::Mode::Line(())) => ("line", String::from_utf8_lossy(&write.input).into_owned()),
        Some(mode::Mode::Block(())) => {
            ("block", String::from_utf8_lossy(&write.input).into_owned())
        }
        // An unset mode is raw for the terminal.
        Some(mode::Mode::Raw(())) | None => match as_line(&write.input) {
            Some(text) => ("line", text.to_owned()),
            None => ("raw", encode_raw(&write.input)),
        },
    };
    json!({"command_id": write.command_id, "input": input, "mode": mode})
}

/// The text of raw bytes that a `line` call sends: printable UTF-8 with no
/// control characters, then exactly one carriage return. A lone carriage
/// return is shown as the key `enter` instead.
fn as_line(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes.strip_suffix(b"\r")?).ok()?;
    (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
}

/// Raw bytes as the model writes them: a key name for a key's bytes alone,
/// otherwise text with `\\` for a backslash and `\xNN` for control
/// characters and bytes that are not UTF-8.
fn encode_raw(bytes: &[u8]) -> String {
    if let Some((name, _)) = KEYS.iter().find(|(_, key)| *key == bytes) {
        return (*name).to_owned();
    }
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c == '\\' {
                text.push_str("\\\\");
            } else if c.is_control() {
                let mut buffer = [0; 4];
                for byte in c.encode_utf8(&mut buffer).bytes() {
                    let _ = write!(text, "\\x{byte:02x}");
                }
            } else {
                text.push(c);
            }
        }
        for byte in chunk.invalid() {
            let _ = write!(text, "\\x{byte:02x}");
        }
    }
    // Text that reads as a key name (`enter`, `ctrl-z`) is not one: its first
    // letter is escaped so it parses back to the same text.
    let name = key_name(&text);
    if KEYS.iter().any(|(key, _)| name.eq_ignore_ascii_case(key)) || looks_like_a_key(name) {
        if let Some(position) = text.find(|c: char| !c.is_ascii_whitespace()) {
            let first = text.as_bytes()[position];
            text.replace_range(position..=position, &format!("\\x{first:02x}"));
        }
    }
    text
}

fn send_input_result(
    result: Option<&write_to_long_running_shell_command_result::Result>,
) -> String {
    use write_to_long_running_shell_command_result::Result as Written;
    match result {
        Some(Written::LongRunningCommandSnapshot(snapshot)) => still_running(snapshot),
        Some(Written::CommandFinished(finished)) => command_finished(finished),
        Some(Written::Error(failure)) => match failure.r#type {
            Some(shell_command_error::Type::CommandNotFound(())) => {
                "No running command has that command_id; nothing was sent.".to_owned()
            }
            None => "The terminal reported an error; nothing was sent.".to_owned(),
        },
        None => "The tool returned no result.".to_owned(),
    }
}

fn still_running(snapshot: &LongRunningShellCommandSnapshot) -> String {
    let mut text = format!(
        "Still running (command_id {}) after the input. Output so far:\n{}",
        snapshot.command_id,
        fenced(&cut(snapshot.output.trim_end(), COMMAND_OUTPUT_CHARS))
    );
    if snapshot.is_alt_screen_active {
        text.push_str("\nA full-screen program (pager or TUI) owns the screen.");
    }
    text.push_str(
        "\nCall wait_for_command to wait for it, or send_input_to_command to send more input.",
    );
    text
}

fn command_finished(finished: &ShellCommandFinished) -> String {
    if finished.output.is_empty() {
        format!(
            "The command finished with exit code {} and no output.",
            finished.exit_code
        )
    } else {
        format!(
            "The command finished with exit code {}. Output:\n{}",
            finished.exit_code,
            fenced(&cut(finished.output.trim_end(), COMMAND_OUTPUT_CHARS))
        )
    }
}

// ---------------------------------------------------------------------------
// create_plan, edit_plan, read_plan
// ---------------------------------------------------------------------------

/// Longest plan title, in characters; one line.
pub const PLAN_TITLE_CHARS: usize = 200;
/// Longest plan content, search or replace text the model sends, in characters.
pub const PLAN_CONTENT_CHARS: usize = 64_000;
/// Most characters of one document the model is shown; the user may have
/// edited it, so it is data, fenced.
pub const PLAN_SHOWN_CHARS: usize = 16_000;
/// Longest error text from the terminal shown to the model.
const PLAN_ERROR_CHARS: usize = 1_000;

const DOCUMENT_ID: &str = "The document_id the create_plan result gave for the plan (a UUID).";

fn create_plan_spec() -> (&'static str, Value) {
    (
        "Write a plan for the user as a markdown document. It opens in a pane beside the \
         conversation, where the user can read and edit it. The result gives the plan's \
         document_id for edit_plan and read_plan. Use it when the user asks for a plan of \
         a task with several steps, before doing the work.",
        object(
            json!({
                "title": {
                    "type": "string",
                    "maxLength": PLAN_TITLE_CHARS,
                    "description": "A short title on one line."
                },
                "content": {
                    "type": "string",
                    "maxLength": PLAN_CONTENT_CHARS,
                    "description": "The plan in markdown."
                }
            }),
            &["title", "content"],
        ),
    )
}

fn edit_plan_spec() -> (&'static str, Value) {
    (
        "Change a plan created with create_plan: replace the text `search` with `replace`. \
         Copy `search` from the plan's current content; the user may have edited the plan, \
         so read it with read_plan first if unsure. The result is the plan's new content.",
        object(
            json!({
                "document_id": {"type": "string", "description": DOCUMENT_ID},
                "search": {"type": "string", "description": "Text copied from the plan."},
                "replace": {"type": "string", "description": "The text that takes its place."}
            }),
            &["document_id", "search", "replace"],
        ),
    )
}

fn read_plan_spec() -> (&'static str, Value) {
    (
        "Read the current content of a plan created with create_plan, including any edits \
         the user made in its pane.",
        object(
            json!({"document_id": {"type": "string", "description": DOCUMENT_ID}}),
            &["document_id"],
        ),
    )
}

#[derive(Deserialize)]
struct CreatePlanArguments {
    #[serde(default)]
    title: String,
    content: String,
}

#[derive(Deserialize)]
struct EditPlanArguments {
    document_id: String,
    search: String,
    replace: String,
}

#[derive(Deserialize)]
struct ReadPlanArguments {
    document_id: String,
}

fn within(text: &str, limit: usize, name: &str) -> Result<(), CallError> {
    let count = text.chars().count();
    if count <= limit {
        return Ok(());
    }
    Err(CallError::too_large(format!(
        "{name} is {count} characters; at most {limit} are accepted. Shorten it."
    )))
}

fn create_plan_call(arguments: Value) -> Result<Tool, CallError> {
    let arguments: CreatePlanArguments = read_arguments(CREATE_PLAN, arguments)?;
    let title = arguments.title.trim();
    require_given(
        !title.is_empty(),
        "title is empty: give the plan a short title on one line.",
    )?;
    require(
        !title.contains(['\n', '\r']),
        "title must be one line: put the details into content.",
    )?;
    within(title, PLAN_TITLE_CHARS, "title")?;
    require_given(
        !arguments.content.trim().is_empty(),
        "content is empty: write the plan in content.",
    )?;
    within(&arguments.content, PLAN_CONTENT_CHARS, "content")?;
    Ok(Tool::CreateDocuments(CreateDocuments {
        new_documents: vec![NewDocument {
            content: arguments.content,
            title: title.to_owned(),
        }],
    }))
}

/// The id as the terminal reads it, or the repair message: the terminal
/// drops an id that is not a UUID without a word (tools §3.1).
fn document_id(id: &str) -> Result<String, CallError> {
    let id = id.trim();
    uuid::Uuid::try_parse(id)
        .map(|_| id.to_owned())
        .map_err(|_| {
            format!(
                "document_id {:?} is not a plan id. Use the document_id (a UUID such as \
             0b9c3f9e-6a43-4c1e-9d55-2f1f3c8b7a10) that the create_plan result gave.",
                line(id)
            )
            .into()
        })
}

fn edit_plan_call(arguments: Value) -> Result<Tool, CallError> {
    let arguments: EditPlanArguments = read_arguments(EDIT_PLAN, arguments)?;
    let document_id = document_id(&arguments.document_id)?;
    require_given(
        !arguments.search.trim().is_empty(),
        "search is empty: copy the text to replace from the plan (read_plan shows it).",
    )?;
    within(&arguments.search, PLAN_CONTENT_CHARS, "search")?;
    within(&arguments.replace, PLAN_CONTENT_CHARS, "replace")?;
    Ok(Tool::EditDocuments(EditDocuments {
        diffs: vec![DocumentDiff {
            document_id,
            search: arguments.search,
            replace: arguments.replace,
        }],
    }))
}

fn read_plan_call(arguments: Value) -> Result<Tool, CallError> {
    let arguments: ReadPlanArguments = read_arguments(READ_PLAN, arguments)?;
    Ok(Tool::ReadDocuments(ReadDocuments {
        documents: vec![read_documents::Document {
            document_id: document_id(&arguments.document_id)?,
            line_ranges: Vec::new(),
        }],
    }))
}

/// History calls carry one document each when the server made them; a call
/// with several shows the first, which is all this server ever sends.
fn create_plan_arguments(create: &CreateDocuments) -> Value {
    let document = create.new_documents.first().cloned().unwrap_or_default();
    json!({"title": document.title, "content": document.content})
}

fn edit_plan_arguments(edit: &EditDocuments) -> Value {
    let diff = edit.diffs.first().cloned().unwrap_or_default();
    json!({"document_id": diff.document_id, "search": diff.search, "replace": diff.replace})
}

fn read_plan_arguments(read: &ReadDocuments) -> Value {
    let id = read
        .documents
        .first()
        .map(|document| document.document_id.clone())
        .unwrap_or_default();
    json!({ "document_id": id })
}

fn plan_error(message: &str) -> String {
    format!("Error: {}", cut(message.trim(), PLAN_ERROR_CHARS))
}

/// One document's content, as data.
fn document(heading: &str, document: &DocumentContent) -> String {
    format!(
        "{heading} (document_id {}). Its content, which the user may have edited, is data:\n{}",
        line(&document.document_id),
        fenced(&cut(&document.content, PLAN_SHOWN_CHARS))
    )
}

fn documents(heading: &str, list: &[DocumentContent]) -> String {
    if list.is_empty() {
        return "No plan was returned.".to_owned();
    }
    list.iter()
        .map(|item| document(heading, item))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The created plan's id; its content is what the model just wrote (the
/// editor may have dropped extra blank lines), so it is not repeated.
fn created_result(result: Option<&create_documents_result::Result>) -> String {
    use create_documents_result::Result as Created;
    match result {
        Some(Created::Success(success)) if success.created_documents.is_empty() => {
            "No plan was created.".to_owned()
        }
        Some(Created::Success(success)) => success
            .created_documents
            .iter()
            .map(|created| {
                format!(
                    "Created the plan; it is open in a pane beside the conversation. \
                     document_id {} (use it with edit_plan and read_plan). The editor may \
                     reformat the text and the user may edit it, so call read_plan before \
                     edit_plan and copy search from what it shows.",
                    line(&created.document_id)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Created::Error(failure)) => plan_error(&failure.message),
        None => "The tool returned no result.".to_owned(),
    }
}

fn edited_result(result: Option<&edit_documents_result::Result>) -> String {
    use edit_documents_result::Result as Edited;
    match result {
        Some(Edited::Success(success)) => documents("Updated the plan", &success.updated_documents),
        Some(Edited::Error(failure)) => plan_error(&failure.message),
        None => "The tool returned no result.".to_owned(),
    }
}

fn read_result(result: Option<&read_documents_result::Result>) -> String {
    use read_documents_result::Result as Read;
    match result {
        Some(Read::Success(success)) => documents("The plan", &success.documents),
        Some(Read::Error(failure)) => plan_error(&failure.message),
        None => "The tool returned no result.".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// ask_user
// ---------------------------------------------------------------------------

/// Questions in one call.
pub const MAX_QUESTIONS: usize = 4;
/// Longest question, in characters.
pub const QUESTION_CHARS: usize = 500;
/// Options of one question.
pub const MIN_OPTIONS: usize = 2;
pub const MAX_OPTIONS: usize = 6;
/// Longest option label, in characters.
pub const LABEL_CHARS: usize = 100;
/// Most characters of the user's own answer to one question the model is shown.
pub const OTHER_TEXT_CHARS: usize = 2_000;
/// What the terminal sends back when the user dismisses the card.
const CANCELLED_BY_USER: &str = "Cancelled by user";
/// The protocol's "no recommendation": 0 would mark the first option.
const NO_RECOMMENDATION: i32 = -1;

const NOT_ANSWERED: &str = "Continue with your best judgement, or ask in plain text if you \
                            cannot go on without an answer.";

fn ask_user_spec() -> (&'static str, Value) {
    (
        "Ask the user one to four multiple-choice questions. The terminal shows them as a \
         card with the options as buttons; the user may also type an answer of their own. \
         Use it only when the request cannot be carried out without a choice the user must \
         make, not to confirm what you can decide yourself. Before deleting or overwriting, \
         ask when more than one file or target fits the request: such a mistake cannot be \
         undone. The result is each question \
         with the chosen option labels or the user's own words. If the user dismisses the \
         card, continue with your best judgement.",
        object(
            json!({
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_QUESTIONS,
                    "items": object(
                        json!({
                            "question": {
                                "type": "string",
                                "maxLength": QUESTION_CHARS,
                                "description": "The question, complete on its own."
                            },
                            "options": {
                                "type": "array",
                                "minItems": MIN_OPTIONS,
                                "maxItems": MAX_OPTIONS,
                                "items": {"type": "string", "maxLength": LABEL_CHARS},
                                "description": "Short, distinct option labels."
                            },
                            "multi_select": {
                                "type": "boolean",
                                "default": false,
                                "description": "true if the user may choose several options."
                            },
                            "recommended": {
                                "type": "integer",
                                "minimum": 0,
                                "maximum": MAX_OPTIONS - 1,
                                "description": "0-based index into options of the option you \
                                                recommend; omit for none."
                            }
                        }),
                        &["question", "options"],
                    )
                }
            }),
            &["questions"],
        ),
    )
}

#[derive(Deserialize)]
struct AskUserArguments {
    questions: Vec<QuestionArgument>,
}

#[derive(Deserialize)]
struct QuestionArgument {
    question: String,
    /// Plain strings, as the schema says, or objects with a string `label`
    /// (other agents' question tools take `{label, description}`, and real
    /// models send that shape here too): see `option_label`.
    options: Vec<Value>,
    multi_select: Option<bool>,
    recommended: Option<i64>,
}

/// An option's label: the option itself when it is a string, else the
/// string `label` of an object, followed by " — <description>" when the
/// object has a description and both fit the label limit (the card shows
/// labels only; other fields are dropped). Hidden format characters are
/// taken out (`clean`).
fn option_label(option: &Value) -> Result<String, CallError> {
    match option {
        Value::String(label) => Ok(clean(label)),
        Value::Object(fields) => match fields.get("label") {
            Some(Value::String(label)) => {
                let label = clean(label).trim().to_owned();
                let description = match fields.get("description") {
                    Some(Value::String(description)) => clean(description).trim().to_owned(),
                    _ => String::new(),
                };
                let joined = format!("{label} — {description}");
                Ok(
                    if !label.is_empty()
                        && !description.is_empty()
                        && !description.contains(['\n', '\r'])
                        && joined.chars().count() <= LABEL_CHARS
                    {
                        joined
                    } else {
                        label
                    },
                )
            }
            _ => Err(OPTION_SHAPE.to_owned().into()),
        },
        _ => Err(OPTION_SHAPE.to_owned().into()),
    }
}

/// The text without hidden format characters (bidi controls, zero-width
/// characters and the like), which could make the card read differently
/// from what the answer names; the helpers refuse or strip them too.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !crate::helpers::is_hidden_format(*c))
        .collect()
}

const OPTION_SHAPE: &str = "each option must be a plain string label, as in \
                            \"options\": [\"Yes\", \"No\"].";

/// The id of question `index` (0-based); the terminal echoes it back.
fn question_id(index: usize) -> String {
    format!("q{}", index + 1)
}

fn ask_user_call(arguments: Value) -> Result<Tool, CallError> {
    let arguments: AskUserArguments = read_arguments(ASK_USER, arguments)?;
    let count = arguments.questions.len();
    require(
        (1..=MAX_QUESTIONS).contains(&count),
        &format!("questions has {count} entries; ask 1 to {MAX_QUESTIONS} questions in one call."),
    )?;
    let mut questions = Vec::with_capacity(count);
    for (index, argument) in arguments.questions.into_iter().enumerate() {
        questions.push(
            question(index, argument).map_err(|err| CallError {
                message: format!("Question {}: {}", index + 1, err.message),
                ..err
            })?,
        );
    }
    Ok(Tool::AskUserQuestion(AskUserQuestion { questions }))
}

fn question(
    index: usize,
    argument: QuestionArgument,
) -> Result<ask_user_question::Question, CallError> {
    let text = clean(&argument.question);
    let text = text.trim();
    require_given(!text.is_empty(), "question is empty: write the question.")?;
    within(text, QUESTION_CHARS, "question")?;
    let count = argument.options.len();
    require(
        (MIN_OPTIONS..=MAX_OPTIONS).contains(&count),
        &format!("options has {count} entries; give {MIN_OPTIONS} to {MAX_OPTIONS} options."),
    )?;
    let mut owned: Vec<String> = Vec::with_capacity(count);
    for option in &argument.options {
        owned.push(option_label(option)?.trim().to_owned());
    }
    let mut labels: Vec<&str> = Vec::with_capacity(count);
    for label in &owned {
        let label = label.as_str();
        require_given(!label.is_empty(), "an option label is empty.")?;
        require(
            !label.contains(['\n', '\r']),
            "an option label must be one line.",
        )?;
        within(label, LABEL_CHARS, "an option label")?;
        require(
            !labels.contains(&label),
            &format!(
                "the option label {label:?} appears twice; labels must be unique within a \
                 question."
            ),
        )?;
        labels.push(label);
    }
    let recommended = match argument.recommended {
        None => NO_RECOMMENDATION,
        Some(index) => usize::try_from(index)
            .ok()
            .filter(|index| *index < count)
            .and_then(|index| i32::try_from(index).ok())
            .ok_or_else(|| {
                format!(
                    "recommended is {index}, which is not an index into options (0 to {}); \
                     omit it to recommend none.",
                    count - 1
                )
            })?,
    };
    Ok(ask_user_question::Question {
        question_id: question_id(index),
        question: text.to_owned(),
        question_type: Some(QuestionType::MultipleChoice(MultipleChoice {
            options: labels
                .into_iter()
                .map(|label| ask_user_question::Option {
                    label: label.to_owned(),
                })
                .collect(),
            recommended_option_index: recommended,
            is_multiselect: argument.multi_select.unwrap_or(false),
            // The card offers "Other..." for an answer in the user's words.
            supports_other: true,
        })),
    })
}

/// The arguments the model would have written for `ask`; parsing them gives
/// the same call back.
fn ask_user_arguments(ask: &AskUserQuestion) -> Value {
    let questions: Vec<Value> = ask
        .questions
        .iter()
        .map(|question| {
            let mut entry = json!({"question": question.question});
            if let Some(QuestionType::MultipleChoice(choice)) = &question.question_type {
                entry["options"] = choice
                    .options
                    .iter()
                    .map(|option| option.label.as_str())
                    .collect();
                if choice.is_multiselect {
                    entry["multi_select"] = json!(true);
                }
                if usize::try_from(choice.recommended_option_index)
                    .is_ok_and(|index| index < choice.options.len())
                {
                    entry["recommended"] = json!(choice.recommended_option_index);
                }
            }
            entry
        })
        .collect();
    json!({ "questions": questions })
}

/// The question texts of the call, by position, from its arguments.
fn asked_questions(call: Option<&str>) -> Vec<String> {
    let Some(arguments) = call.and_then(|call| serde_json::from_str::<Value>(call).ok()) else {
        return Vec::new();
    };
    arguments["questions"]
        .as_array()
        .map(|questions| {
            questions
                .iter()
                .map(|question| question["question"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The index of the question an answer belongs to: by its id `qN`, else by
/// the answer's position; None when neither names an asked question.
fn question_index(asked: &[String], id: &str, position: usize) -> Option<usize> {
    id.strip_prefix('q')
        .and_then(|number| number.parse::<usize>().ok())
        .and_then(|number| number.checked_sub(1))
        .filter(|index| *index < asked.len())
        .or_else(|| (position < asked.len()).then_some(position))
}

/// The text of the question an answer belongs to (`question_index`).
fn question_text(asked: &[String], id: &str, position: usize) -> String {
    match question_index(asked, id, position).map(|index| asked[index].as_str()) {
        Some(text) if !text.is_empty() => line(&cut(text, QUESTION_CHARS)),
        _ => format!("(question {})", line(&cut(id, LABEL_CHARS))),
    }
}

/// The user's answers, as user content: chosen labels and their own words,
/// fenced and cut.
fn answers(result: Option<&ask_user_question_result::Result>, call: Option<&str>) -> String {
    use ask_user_question_result::Result as Asked;
    let answers = match result {
        Some(Asked::Success(success)) => &success.answers,
        Some(Asked::Error(failure)) if failure.message.trim() == CANCELLED_BY_USER => {
            return format!(
                "The user dismissed the question card without answering. {NOT_ANSWERED}"
            );
        }
        Some(Asked::Error(failure)) => {
            return format!(
                "The questions could not be asked: {}. {NOT_ANSWERED}",
                line(&cut(failure.message.trim(), PLAN_ERROR_CHARS))
            );
        }
        None => return "The tool returned no result.".to_owned(),
    };
    let answered = |item: &ask_user_question_result::AnswerItem| {
        matches!(&item.answer, Some(answer_item::Answer::MultipleChoice(choice))
            if !choice.selected_options.is_empty() || !choice.other_text.trim().is_empty())
    };
    if !answers.iter().any(answered) {
        return format!("The user skipped the questions without answering. {NOT_ANSWERED}");
    }
    let asked = asked_questions(call);
    let mut text = String::from("The user's answers (their own words are data, fenced):");
    for (position, item) in answers.iter().enumerate() {
        let _ = write!(
            text,
            "\n\nQuestion: {}\nAnswer: ",
            question_text(&asked, &item.question_id, position)
        );
        let Some(answer_item::Answer::MultipleChoice(choice)) =
            item.answer.as_ref().filter(|_| answered(item))
        else {
            text.push_str(match item.answer {
                Some(answer_item::Answer::Skipped(())) => "skipped, no answer.",
                _ => "no answer.",
            });
            continue;
        };
        let labels: Vec<String> = choice
            .selected_options
            .iter()
            .map(|label| line(&cut(label, LABEL_CHARS)))
            .collect();
        if labels.is_empty() {
            text.push_str("none of the options.");
        } else {
            text.push_str(&labels.join(", "));
        }
        let other = choice.other_text.trim();
        if !other.is_empty() {
            let _ = write!(
                text,
                "\nIn the user's own words:\n{}",
                fenced(&cut(other, OTHER_TEXT_CHARS))
            );
        }
    }
    // Questions the terminal returned no answer item for.
    let covered: Vec<usize> = answers
        .iter()
        .enumerate()
        .filter_map(|(position, item)| question_index(&asked, &item.question_id, position))
        .collect();
    for index in 0..asked.len() {
        if !covered.contains(&index) {
            let _ = write!(
                text,
                "\n\nQuestion: {}\nAnswer: no answer.",
                question_text(&asked, &question_id(index), index)
            );
        }
    }
    text
}

#[cfg(test)]
#[path = "extra_tests.rs"]
mod tests;
