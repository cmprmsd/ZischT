//! Tools beyond the core catalogue. Each one is a [`ExtraTool`] entry (its
//! function name, the `supported_tools` entry that enables it, its schema
//! and its parser) plus an arm in [`history_call`], [`call_name`] and
//! [`render`], so a tool is added in one place and `tools.rs` only walks the
//! table.
//!
//! `send_input_to_command` writes to a command that is still running
//! (`write_to_long_running_shell_command`, tools §2.2). The protocol call has
//! no approval field: the terminal's profile decides whether the user is
//! asked (by default for every write).

use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::{json, Value};
use warp_multi_agent_api::message::tool_call::write_to_long_running_shell_command::{mode, Mode};
use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::{
    shell_command_error, write_to_long_running_shell_command_result,
    LongRunningShellCommandSnapshot, ShellCommandFinished,
};

pub use warp_multi_agent_api::message::tool_call::{Tool, WriteToLongRunningShellCommand};
pub use warp_multi_agent_api::ToolType;

use super::render::COMMAND_OUTPUT_CHARS;
use super::{object, read_arguments, require};
use crate::agent::attachments::{cut, fenced};

/// One tool of this module.
pub(super) struct ExtraTool {
    pub name: &'static str,
    /// The `supported_tools` entry without which the tool is not offered.
    pub tool_type: ToolType,
    /// Description and JSON schema of the parameters.
    pub spec: fn() -> (&'static str, Value),
    /// The model's arguments -> the protocol tool. Err text is for the model.
    pub parse: fn(Value) -> Result<Tool, String>,
}

pub(super) const SEND_INPUT: &str = "send_input_to_command";

/// Offered after the core catalogue, in this order.
pub(super) const EXTRAS: [ExtraTool; 1] = [ExtraTool {
    name: SEND_INPUT,
    tool_type: ToolType::WriteToLongRunningShellCommand,
    spec: send_input_spec,
    parse: send_input_call,
}];

pub(super) fn find(name: &str) -> Option<&'static ExtraTool> {
    EXTRAS.iter().find(|tool| tool.name == name)
}

/// The function name and arguments of a history call of one of these tools.
pub(super) fn history_call(tool: &Tool) -> Option<(&'static str, Value)> {
    match tool {
        Tool::WriteToLongRunningShellCommand(write) => {
            Some((SEND_INPUT, send_input_arguments(write)))
        }
        _ => None,
    }
}

/// The function name of a call of one of these tools.
pub(super) fn call_name(tool: &Tool) -> Option<&'static str> {
    match tool {
        Tool::WriteToLongRunningShellCommand(_) => Some(SEND_INPUT),
        _ => None,
    }
}

/// The model's text for a result of one of these tools; None for others.
pub(super) fn render(result: &HistoryResult) -> Option<String> {
    match result {
        HistoryResult::WriteToLongRunningShellCommand(written) => {
            Some(send_input_result(written.result.as_ref()))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// send_input_to_command
// ---------------------------------------------------------------------------

/// Most bytes one call sends, after decoding.
pub const MAX_INPUT_BYTES: usize = 4096;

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
         line (default) types the text and presses Enter, so do not end it with a newline \
         (it first sends ctrl-a, start of line, which a plain prompt such as the shell's \
         read takes as a character: there send raw text ending in \\x0d); block pastes \
         multi-line text as it is; raw sends bytes, with \\xNN for one byte \
         (\\x1b[A is the Up key) and \\\\ for a backslash, or the whole input one of the key \
         names ctrl-c (interrupt), ctrl-d (end of input), enter and esc. At most 4096 bytes \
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

fn send_input_call(arguments: Value) -> Result<Tool, String> {
    let arguments: SendInputArguments = read_arguments(SEND_INPUT, arguments)?;
    require(
        !arguments.command_id.trim().is_empty(),
        "command_id is empty: give the command_id of the still-running command.",
    )?;
    let (input, mode) = match arguments.mode.as_deref().unwrap_or("line") {
        "line" => (line_input(&arguments.input), mode::Mode::Line(())),
        "block" => {
            require(
                !arguments.input.is_empty(),
                "input is empty: give the text to paste.",
            )?;
            (arguments.input.into_bytes(), mode::Mode::Block(()))
        }
        "raw" => (decode_raw(&arguments.input)?, mode::Mode::Raw(())),
        other => {
            return Err(format!(
                "mode {other:?} is not known: use line, raw or block."
            ))
        }
    };
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "input is {} bytes; at most {MAX_INPUT_BYTES} bytes are sent in one call. Send it \
             in parts.",
            input.len()
        ));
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

/// The terminal presses Enter after a line itself (tools §2.2), so one line
/// break the model put at the end is dropped rather than sent as a second
/// Enter.
fn line_input(input: &str) -> Vec<u8> {
    let input = input
        .strip_suffix("\r\n")
        .or_else(|| input.strip_suffix('\n'))
        .or_else(|| input.strip_suffix('\r'))
        .unwrap_or(input);
    input.as_bytes().to_vec()
}

/// The whole input as a key name is matched without surrounding spaces and
/// case.
fn key_name(input: &str) -> &str {
    input.trim_matches(|c: char| c.is_ascii_whitespace())
}

fn decode_raw(input: &str) -> Result<Vec<u8>, String> {
    let name = key_name(input);
    if let Some((_, bytes)) = KEYS.iter().find(|(key, _)| name.eq_ignore_ascii_case(key)) {
        return Ok(bytes.to_vec());
    }
    if looks_like_a_key(name) {
        return Err(format!(
            "{name:?} is not a key name this tool knows. {RAW_SYNTAX} Write other keys as \
             bytes, for example \\x09 for Tab, \\x1a for ctrl-z, \\x1b[A for Up."
        ));
    }
    require(!input.is_empty(), "input is empty: give the bytes to send.")?;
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
            _ => return Err(format!("Invalid escape in input. {RAW_SYNTAX}")),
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
        Some(mode::Mode::Line(())) => ("line", String::from_utf8_lossy(&write.input).into_owned()),
        Some(mode::Mode::Block(())) => {
            ("block", String::from_utf8_lossy(&write.input).into_owned())
        }
        // An unset mode is raw for the terminal.
        Some(mode::Mode::Raw(())) | None => ("raw", encode_raw(&write.input)),
    };
    json!({"command_id": write.command_id, "input": input, "mode": mode})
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
            Some(shell_command_error::Type::CommandNotFound(())) | None => {
                "No running command has that command_id; nothing was sent.".to_owned()
            }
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

#[cfg(test)]
#[path = "extra_tests.rs"]
mod tests;
