//! What a user query carries besides its text: selected text, attached
//! command blocks, things referenced in the query (`<block:N>`, Drive objects,
//! files) and images. All of it is rendered into the user message of the turn
//! it came with, every item cut to a fixed limit.
//!
//! The terminal sends this context with the current input only, but the
//! server echoes each query with its context into the task, so a replayed
//! turn renders its own attachments again from the stored message.

use std::fmt::Write as _;

use warp_multi_agent_api::attachment::Value;
use warp_multi_agent_api::drive_object::ObjectPayload;
use warp_multi_agent_api::message::UserQuery;
use warp_multi_agent_api::{DriveObject, ExecutedShellCommand, InputContext};

pub use crate::provider::ImagePart;

/// Put where text was cut.
pub const TRUNCATED: &str = "[truncated]";
/// Longest output of one command block, in characters.
pub const BLOCK_OUTPUT_CHARS: usize = 16_000;
/// Most attached command blocks; the last ones are kept.
pub const MAX_BLOCKS: usize = 8;
/// Longest selected text, in characters.
pub const SELECTED_TEXT_CHARS: usize = 8_000;
/// Longest payload of one referenced Drive object (or other referenced text), in characters.
pub const DRIVE_OBJECT_CHARS: usize = 16_000;
/// Most images sent to a vision model.
pub const MAX_IMAGES: usize = 4;
/// Largest image sent to a vision model, in bytes (decoded).
pub const IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Most referenced attachments rendered; the brief sets no number, so this
/// bounds a query with very many tokens the same way blocks are bounded.
pub const MAX_REFERENCES: usize = 16;
/// Longest command line or title, in characters.
const LINE_CHARS: usize = 1_000;

/// The user message of one query: its text with everything attached, and
/// the images for a model that can see them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserContent {
    pub text: String,
    pub images: Vec<ImagePart>,
}

/// The query text followed by a section for each kind of context it carries.
/// Nothing attached gives the query text unchanged.
// `executed_shell_commands` is deprecated in the protocol, but it is where
// the terminal sends attached blocks.
#[allow(deprecated)]
pub fn render_user_query(
    query: &UserQuery,
    context: Option<&InputContext>,
    vision: bool,
) -> UserContent {
    let mut sections = Vec::new();
    let mut images = Vec::new();
    if let Some(context) = context {
        if let Some(section) = selected_text(context) {
            sections.push(section);
        }
        if let Some(section) = blocks(&context.executed_shell_commands) {
            sections.push(section);
        }
        let (kept, note) = pick_images(context, vision);
        images = kept;
        if let Some(note) = note {
            sections.push(note);
        }
    }
    if let Some(section) = references(query) {
        sections.push(section);
    }
    let mut text = query.query.clone();
    for section in sections {
        text.push_str("\n\n");
        text.push_str(&section);
    }
    UserContent { text, images }
}

/// Counts of what `render_user_query` would add, for the log: kinds and
/// numbers only, never contents. Empty when nothing is attached.
#[allow(deprecated)]
pub fn summary(query: &UserQuery, context: Option<&InputContext>) -> String {
    let mut parts = Vec::new();
    if let Some(context) = context {
        for (name, count) in [
            ("selected", context.selected_text.len()),
            ("blocks", context.executed_shell_commands.len()),
            ("images", context.images.len()),
        ] {
            if count > 0 {
                parts.push(format!("{name}:{count}"));
            }
        }
    }
    if !query.referenced_attachments.is_empty() {
        parts.push(format!("references:{}", query.referenced_attachments.len()));
    }
    parts.join(",")
}

fn selected_text(context: &InputContext) -> Option<String> {
    let texts: Vec<String> = context
        .selected_text
        .iter()
        .filter(|selected| !selected.text.trim().is_empty())
        .map(|selected| cut(&selected.text, SELECTED_TEXT_CHARS))
        .collect();
    if texts.is_empty() {
        return None;
    }
    Some(format!(
        "## Selected text\n\nThe user selected this text in the terminal:\n\n{}",
        texts.join("\n\n---\n\n")
    ))
}

fn blocks(commands: &[ExecutedShellCommand]) -> Option<String> {
    if commands.is_empty() {
        return None;
    }
    let left_out = commands.len().saturating_sub(MAX_BLOCKS);
    let mut text = "## Attached command blocks\n".to_owned();
    if left_out > 0 {
        let _ = write!(
            text,
            "\n{left_out} earlier blocks were left out; only the last {MAX_BLOCKS} are shown.\n"
        );
    }
    for command in &commands[left_out..] {
        text.push('\n');
        text.push_str(&block(command));
        text.push('\n');
    }
    Some(text.trim_end().to_owned())
}

/// One command block: the command, its exit code and its output.
fn block(command: &ExecutedShellCommand) -> String {
    let mut text = format!(
        "Command: {}\nExit code: {}\n",
        cut(command.command.trim(), LINE_CHARS),
        command.exit_code
    );
    if command.output.trim().is_empty() {
        text.push_str("Output: (none)");
    } else {
        let _ = write!(
            text,
            "Output:\n{}",
            cut(command.output.trim_end(), BLOCK_OUTPUT_CHARS)
        );
    }
    text
}

/// The images a vision model gets, and a note for those left out.
fn pick_images(context: &InputContext, vision: bool) -> (Vec<ImagePart>, Option<String>) {
    let total = context.images.len();
    if total == 0 {
        return (Vec::new(), None);
    }
    if !vision {
        return (
            Vec::new(),
            Some(format!(
                "({} left out: this model cannot see images.)",
                images_attached(total)
            )),
        );
    }
    let kept: Vec<ImagePart> = context
        .images
        .iter()
        .filter(|image| decoded_size(&image.data) <= IMAGE_BYTES)
        .take(MAX_IMAGES)
        .map(|image| ImagePart {
            mime: image.mime_type.clone(),
            base64: as_base64(&image.data),
        })
        .collect();
    let left_out = total - kept.len();
    let note = (left_out > 0).then(|| {
        format!(
            "({} left out: at most {MAX_IMAGES} images of up to {} MiB each are sent.)",
            images_attached(left_out),
            IMAGE_BYTES / (1024 * 1024)
        )
    });
    (kept, note)
}

fn images_attached(count: usize) -> String {
    if count == 1 {
        "The user attached 1 image, which was".to_owned()
    } else {
        format!("The user attached {count} images, which were")
    }
}

/// The terminal sends images base64-encoded already (its `ImageContext.data`
/// is base64 text); anything else is encoded here.
fn as_base64(data: &[u8]) -> String {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    if is_base64_text(data) {
        data.iter()
            .filter(|byte| !byte.is_ascii_whitespace())
            .map(|&byte| char::from(byte))
            .collect()
    } else {
        STANDARD.encode(data)
    }
}

/// The size of the image the data holds: three bytes per four base64
/// characters, or the data itself when it is not base64 text.
fn decoded_size(data: &[u8]) -> usize {
    if is_base64_text(data) {
        data.len() / 4 * 3
    } else {
        data.len()
    }
}

fn is_base64_text(data: &[u8]) -> bool {
    !data.is_empty()
        && data
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+/=\r\n".contains(byte))
}

/// The attachments referenced in the query, by the token that stays in the
/// query text, sorted so the rendering does not depend on map order.
fn references(query: &UserQuery) -> Option<String> {
    let mut keys: Vec<&String> = query.referenced_attachments.keys().collect();
    if keys.is_empty() {
        return None;
    }
    keys.sort();
    let left_out = keys.len().saturating_sub(MAX_REFERENCES);
    let mut text = "## Referenced in the query\n".to_owned();
    for key in keys.iter().take(MAX_REFERENCES) {
        let rendered = query.referenced_attachments[*key]
            .value
            .as_ref()
            .map_or_else(|| "(empty attachment)".to_owned(), reference);
        let _ = write!(text, "\n### {}\n\n{rendered}\n", cut(key, LINE_CHARS));
    }
    if left_out > 0 {
        let _ = write!(text, "\n{left_out} more references were left out.\n");
    }
    Some(text.trim_end().to_owned())
}

#[allow(deprecated)]
fn reference(value: &Value) -> String {
    match value {
        Value::PlainText(text) => cut(text, DRIVE_OBJECT_CHARS),
        Value::ExecutedShellCommand(command) => block(command),
        Value::RunningShellCommand(running) => {
            let output = running
                .snapshot
                .as_ref()
                .map_or("", |snapshot| snapshot.output.as_str());
            format!(
                "Command (still running): {}\nOutput so far:\n{}",
                cut(running.command.trim(), LINE_CHARS),
                cut(output.trim_end(), BLOCK_OUTPUT_CHARS)
            )
        }
        Value::DriveObject(object) => drive_object(object),
        Value::DiffHunk(hunk) => format!(
            "Changes in {}:\n{}",
            hunk.file_path,
            cut(&hunk.diff_content, DRIVE_OBJECT_CHARS)
        ),
        Value::DiffSet(set) => {
            let diff: String = set
                .hunks
                .iter()
                .map(|hunk| format!("Changes in {}:\n{}\n", hunk.file_path, hunk.diff_content))
                .collect();
            cut(diff.trim_end(), DRIVE_OBJECT_CHARS)
        }
        Value::DocumentContent(document) => format!(
            "Document {}:\n{}",
            document.document_id,
            cut(&document.content, DRIVE_OBJECT_CHARS)
        ),
        Value::FilePathReference(file) => format!(
            "The user attached the file {}. Its content is not included: call read_files \
             with this path to read it.",
            file.file_path
        ),
    }
}

/// A Warp Drive object: its kind, its title and its content.
fn drive_object(object: &DriveObject) -> String {
    match &object.object_payload {
        Some(ObjectPayload::Notebook(notebook)) => format!(
            "Notebook \"{}\" from Warp Drive:\n{}",
            cut(&notebook.title, LINE_CHARS),
            cut(&notebook.content, DRIVE_OBJECT_CHARS)
        ),
        Some(ObjectPayload::Workflow(workflow)) => {
            let mut text = format!(
                "Workflow \"{}\" from Warp Drive",
                cut(&workflow.name, LINE_CHARS)
            );
            if !workflow.description.trim().is_empty() {
                let _ = write!(text, ": {}", cut(workflow.description.trim(), LINE_CHARS));
            }
            let _ = write!(
                text,
                "\nCommand:\n{}",
                cut(&workflow.command, DRIVE_OBJECT_CHARS)
            );
            text
        }
        Some(ObjectPayload::GenericStringObject(generic)) => {
            if let Some((name, content)) = rule(&generic.payload) {
                format!(
                    "Rule \"{}\" from Warp Drive:\n{}",
                    cut(&name, LINE_CHARS),
                    cut(&content, DRIVE_OBJECT_CHARS)
                )
            } else {
                format!(
                    "Warp Drive object of type {}:\n{}",
                    cut(&generic.object_type, LINE_CHARS),
                    cut(&generic.payload, DRIVE_OBJECT_CHARS)
                )
            }
        }
        None => format!(
            "Warp Drive object {}; the terminal did not send its content.",
            cut(&object.uid, LINE_CHARS)
        ),
    }
}

/// The name and content of a `JsonAIFact` payload
/// (`{"memory":{"name":..,"content":..}}`).
fn rule(payload: &str) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    let memory = value.get("memory")?;
    let content = memory.get("content")?.as_str()?.to_owned();
    let name = memory
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some((name, content))
}

/// `text` cut to at most `limit` characters plus a marker line: the start
/// and the end are kept, since a command's errors are usually at its end.
pub fn cut(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_owned();
    }
    let head_chars = limit / 2;
    let tail_chars = limit - head_chars;
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text.chars().skip(total - tail_chars).collect();
    format!(
        "{head}\n{TRUNCATED} {} characters left out\n{tail}",
        total - limit
    )
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
mod tests;
