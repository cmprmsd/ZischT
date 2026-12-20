//! The text the model sees for a tool result.

use std::borrow::Cow;

use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::message::ToolCallResult;
use warp_multi_agent_api::{
    any_file_content, apply_file_diffs_result, file_glob_v2_result, grep_result, read_files_result,
    read_shell_command_output_result, run_shell_command_result, shell_command_error, FileContent,
    LongRunningShellCommandSnapshot, ShellCommandFinished,
};

use super::extra;
use super::results::result_name;
use crate::agent::mcp;

/// What the model is told for a tool call the user cancelled or rejected.
pub const CANCELLED: &str = "The user rejected or cancelled this tool call.";

/// What the model is told for a `send_input_to_command` call that got no
/// result: the terminal sends none when the user rejects the input, and
/// none when it stops waiting because the command ended right after the
/// input (it then cancels the wait, `CommandFinishedDuringInlineAgentView`).
pub const INPUT_UNANSWERED: &str = "No result came back for this input. Either the user \
     rejected it, or it was sent and the command ended right after it (the terminal reports \
     nothing then). Do not assume it was not sent; check the command's output if it matters.";

/// Rendered results longer than this many characters are cut in the middle.
const MAX_CHARS: usize = 20_000;
/// Characters kept from each end of a result that is cut.
const KEPT_CHARS: usize = 9_000;
/// Longest command output in a result of the extra tools, in characters:
/// what `cut_in_the_middle` keeps of the output of other command results.
pub(super) const COMMAND_OUTPUT_CHARS: usize = 2 * KEPT_CHARS;

/// A tool result (history or request side, already re-wrapped) -> text for
/// the model, in a session that does not offer `send_input_to_command`: a
/// command still running points only to `wait_for_command`
/// (`render_result_offering` otherwise). The call's arguments are not known
/// here, so `ask_user` answers name their questions by id.
pub fn render_result(result: &ToolCallResult) -> String {
    render_result_offering(result, None, false)
}

/// `render_result`; a command still running also points to
/// `send_input_to_command` when the session offers it (`send_input`).
/// `call_arguments` is the arguments of the call the result answers, when
/// known.
pub fn render_result_offering(
    result: &ToolCallResult,
    call_arguments: Option<&str>,
    send_input: bool,
) -> String {
    let text = match &result.result {
        Some(HistoryResult::RunShellCommand(run)) => shell(run.result.as_ref(), send_input),
        Some(HistoryResult::ReadShellCommandOutput(read)) => wait(read.result.as_ref(), send_input),
        Some(HistoryResult::ReadFiles(read)) => read_files(read.result.as_ref()),
        Some(HistoryResult::ApplyFileDiffs(apply)) => edit_files(apply.result.as_ref()),
        Some(HistoryResult::Grep(found)) => grep(found.result.as_ref()),
        Some(HistoryResult::FileGlobV2(glob)) => find_files(glob.result.as_ref()),
        Some(HistoryResult::CallMcpTool(call)) => mcp::render_call(call),
        Some(HistoryResult::ReadMcpResource(read)) => mcp::render_read(read),
        Some(HistoryResult::Cancel(())) => CANCELLED.to_owned(),
        // The server's own answer to a call it resolved itself (update_todos),
        // written for the model when the call was made.
        Some(HistoryResult::Server(server)) => server.serialized_result.clone(),
        // Valid for any tool: a hook in the terminal refused the call.
        Some(HistoryResult::DeniedByHook(denied)) => denied_by_hook(&denied.reason),
        Some(other) => extra::render(other, call_arguments).unwrap_or_else(|| {
            format!(
                "The {} tool returned a result this server cannot read yet.",
                result_name(other)
            )
        }),
        None => NO_RESULT.to_owned(),
    };
    match cut_in_the_middle(&text) {
        Cow::Borrowed(_) => text,
        Cow::Owned(cut) => cut,
    }
}

const NO_RESULT: &str = "The tool returned no result.";

/// What the model is told for a call a hook of the user's denied.
fn denied_by_hook(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        "The user's hook denied this call; it did not run. No reason was given.".to_owned()
    } else {
        format!("The user's hook denied this call: {reason}")
    }
}

fn error(message: &str) -> String {
    format!("Error: {message}")
}

fn shell(result: Option<&run_shell_command_result::Result>, send_input: bool) -> String {
    use run_shell_command_result::Result as Shell;
    match result {
        Some(Shell::CommandFinished(finished)) => command_finished(finished),
        Some(Shell::LongRunningCommandSnapshot(snapshot)) => still_running(snapshot, send_input),
        Some(Shell::PermissionDenied(_)) => {
            "The command was not run: it matches the user's denylist of commands that the \
             agent may not run."
                .to_owned()
        }
        Some(Shell::TerminalBusy(busy)) => format!(
            "The command was not run: the terminal is busy with another command \
             (command_id {}). Wait for it with wait_for_command, or try again later.",
            busy.running_command_id
        ),
        None => NO_RESULT.to_owned(),
    }
}

fn wait(result: Option<&read_shell_command_output_result::Result>, send_input: bool) -> String {
    use read_shell_command_output_result::Result as Wait;
    match result {
        Some(Wait::CommandFinished(finished)) => command_finished(finished),
        Some(Wait::LongRunningCommandSnapshot(snapshot)) => still_running(snapshot, send_input),
        Some(Wait::Error(failure)) => match failure.r#type {
            Some(shell_command_error::Type::CommandNotFound(())) | None => {
                "No running command has that command_id.".to_owned()
            }
        },
        None => NO_RESULT.to_owned(),
    }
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
            cut_in_the_middle(&finished.output)
        )
    }
}

fn still_running(snapshot: &LongRunningShellCommandSnapshot, send_input: bool) -> String {
    let mut text = format!(
        "Still running (command_id {}). Output so far:\n{}\nCall wait_for_command to wait for it to finish.",
        snapshot.command_id,
        cut_in_the_middle(&snapshot.output)
    );
    if send_input {
        text.push_str(
            " If it waits for input, answer it with send_input_to_command; stop it with ctrl-c \
             in raw mode.",
        );
    }
    text
}

fn read_files(result: Option<&read_files_result::Result>) -> String {
    use read_files_result::Result as Read;
    let (files, failed): (Vec<String>, _) = match result {
        Some(Read::AnyFilesSuccess(success)) => (
            success
                .files
                .iter()
                .filter_map(|file| file.content.as_ref())
                .map(|content| match content {
                    any_file_content::Content::TextContent(text) => text_file(text),
                    any_file_content::Content::BinaryContent(binary) => format!(
                        "{}\n<binary file, {} bytes>",
                        binary.file_path,
                        binary.data.len()
                    ),
                })
                .collect(),
            &success.failed_reads,
        ),
        Some(Read::TextFilesSuccess(success)) => (
            success.files.iter().map(text_file).collect(),
            &success.failed_reads,
        ),
        Some(Read::Error(failure)) => return error(&failure.message),
        None => return NO_RESULT.to_owned(),
    };
    let failures = failed
        .iter()
        .map(|failure| format!("Could not read {}: {}", failure.path, failure.message));
    let parts: Vec<String> = files.into_iter().chain(failures).collect();
    if parts.is_empty() {
        "No files were read.".to_owned()
    } else {
        parts.join("\n\n")
    }
}

/// The path, the line range when the file was read in part, and every line
/// prefixed with its number as `N|`, the form edit_files accepts in `search`.
/// The terminal's range end is not consistently inclusive, so the range shown
/// is computed from the lines received.
fn text_file(file: &FileContent) -> String {
    let first = file.line_range.map_or(1, |range| range.start.max(1)) as usize;
    let lines: Vec<&str> = file.content.lines().collect();
    let header = match (file.line_range, lines.len()) {
        (None, _) => file.file_path.clone(),
        (Some(_), 0) => format!("{} (no lines in the requested range)", file.file_path),
        (Some(_), count) => format!("{} (lines {}-{})", file.file_path, first, first + count - 1),
    };
    if lines.is_empty() {
        return if file.line_range.is_none() {
            format!("{header}\n(empty file)")
        } else {
            header
        };
    }
    let numbered: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| format!("{}|{line}", first + index))
        .collect();
    format!("{header}\n{}", numbered.join("\n"))
}

fn edit_files(result: Option<&apply_file_diffs_result::Result>) -> String {
    use apply_file_diffs_result::Result as Apply;
    let success = match result {
        Some(Apply::Success(success)) => success,
        Some(Apply::Error(failure)) => return error(&failure.message),
        None => return NO_RESULT.to_owned(),
    };
    let mut parts = Vec::new();
    if !success.updated_files_v2.is_empty() {
        let lines: Vec<String> = success
            .updated_files_v2
            .iter()
            .map(|updated| {
                let path = updated
                    .file
                    .as_ref()
                    .map_or("(unnamed file)", |file| file.file_path.as_str());
                if updated.was_edited_by_user {
                    format!(
                        "- {path} (the user changed the edit before applying it; read the \
                         file to see its content)"
                    )
                } else {
                    format!("- {path}")
                }
            })
            .collect();
        parts.push(format!("Updated files:\n{}", lines.join("\n")));
    }
    if !success.deleted_files.is_empty() {
        let lines: Vec<String> = success
            .deleted_files
            .iter()
            .map(|deleted| format!("- {}", deleted.file_path))
            .collect();
        parts.push(format!("Deleted files:\n{}", lines.join("\n")));
    }
    if parts.is_empty() {
        "No files were changed.".to_owned()
    } else {
        parts.join("\n")
    }
}

/// One line per file, `path: 3, 12`, sorted by path; the terminal sends
/// files in no particular order.
fn grep(result: Option<&grep_result::Result>) -> String {
    let success = match result {
        Some(grep_result::Result::Success(success)) => success,
        Some(grep_result::Result::Error(failure)) => return error(&failure.message),
        None => return NO_RESULT.to_owned(),
    };
    let mut lines: Vec<(&str, String)> = success
        .matched_files
        .iter()
        .map(|file| {
            let mut numbers: Vec<u32> = file
                .matched_lines
                .iter()
                .map(|line| line.line_number)
                .collect();
            numbers.sort_unstable();
            let numbers: Vec<String> = numbers.iter().map(u32::to_string).collect();
            (file.file_path.as_str(), numbers.join(", "))
        })
        .collect();
    if lines.is_empty() {
        return "No matches.".to_owned();
    }
    lines.sort();
    lines
        .iter()
        .map(|(path, numbers)| format!("{path}: {numbers}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn find_files(result: Option<&file_glob_v2_result::Result>) -> String {
    let success = match result {
        Some(file_glob_v2_result::Result::Success(success)) => success,
        Some(file_glob_v2_result::Result::Error(failure)) => return error(&failure.message),
        None => return NO_RESULT.to_owned(),
    };
    let mut paths: Vec<&str> = success
        .matched_files
        .iter()
        .map(|file| file.file_path.as_str())
        .collect();
    paths.sort_unstable();
    let mut text = if paths.is_empty() {
        "No matches.".to_owned()
    } else {
        paths.join("\n")
    };
    if !success.warnings.is_empty() {
        text.push_str("\nWarnings: ");
        text.push_str(&success.warnings);
    }
    text
}

/// Keeps the first and last `KEPT_CHARS` characters of a long text, with a
/// line saying how many were left out. Command output is cut on its own, so
/// the sentences around it survive; the whole rendering is cut again in case
/// anything else is long.
fn cut_in_the_middle(text: &str) -> Cow<'_, str> {
    let total = text.chars().count();
    if total <= MAX_CHARS {
        return Cow::Borrowed(text);
    }
    let head: String = text.chars().take(KEPT_CHARS).collect();
    let tail: String = text.chars().skip(total - KEPT_CHARS).collect();
    Cow::Owned(format!(
        "{head}\n[... {} characters omitted ...]\n{tail}",
        total - 2 * KEPT_CHARS
    ))
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
