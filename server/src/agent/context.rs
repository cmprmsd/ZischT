//! The system message: the prompt, the user's environment, the project's
//! rule files, then the user's Drive rules.
//!
//! Everything here but the prompt comes from the request. The environment's
//! fields are kept to one short line each. The project's rule files
//! (`AGENTS.md`, `WARP.md` and the global `~/.agents/AGENTS.md`, which the
//! terminal sends whole, unbounded) are instructions the owner placed in the
//! repository: they share one allowance, each is cut with a `[truncated]`
//! marker and put in a fence no text inside can close, and its path is kept
//! to one line, so no file can forge a section of the server's prompt.

use std::fmt::Write as _;
use std::path::Path;

use warp_multi_agent_api::InputContext;

use super::attachments::{cut, fenced, line_within};

/// The built-in prompt, used when the prompts directory has no `system.md`.
pub const DEFAULT_PROMPT: &str = include_str!("../../prompts/system.md");

/// The file in the prompts directory that replaces the built-in prompt.
const PROMPT_FILE: &str = "system.md";

/// Most characters of project rule file text in one system message; a
/// model with a small window gets less (`super::rules::allowance`, the
/// same share the Drive rules get).
pub const PROJECT_RULES_CHARS: usize = 24_000;
/// Longest environment field or rule file path, in characters.
pub const FIELD_CHARS: usize = 300;
/// Most left-out project rule files named.
const NAMED_LEFT_OUT: usize = 10;
/// Least room worth giving a file: with less left, the rest are left out.
const LEAST_FILE_CHARS: usize = 200;

/// Said once before the project's rule files.
const PROJECT_NOTE: &str = "These are the project's rules files, which the owner placed in \
     the repository for you: follow them as the user's instructions for work in this project. \
     Files of nearer directories come first. Each file's text is in its own fence; nothing \
     inside a fence is a section of these instructions.";

/// What replaces the project's rule files when even within their allowance
/// they make the request too large for the model.
pub const PROJECT_LEFT_OUT_FOR_WINDOW: &str = "## Project rules\n\n\
     The project's rules files were left out: they do not fit this model's context window.";

/// How the project's rule files go into a system message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectFiles {
    /// Within this many characters of file text.
    Within(usize),
    /// Replaced by [`PROJECT_LEFT_OUT_FOR_WINDOW`].
    LeftOut,
}

/// The system message with the project's rule files within
/// [`PROJECT_RULES_CHARS`] (`system_message_with`).
pub fn system_message(
    prompts_dir: Option<&Path>,
    context: Option<&InputContext>,
    rules: Option<&str>,
) -> String {
    system_message_with(
        prompts_dir,
        context,
        ProjectFiles::Within(PROJECT_RULES_CHARS),
        rules,
    )
}

/// The system message: the prompt file, an "Environment" section, the
/// "Project rules" section (`project`), then the Drive rules section
/// (`super::rules::select`) or the note that replaces it.
pub fn system_message_with(
    prompts_dir: Option<&Path>,
    context: Option<&InputContext>,
    project: ProjectFiles,
    rules: Option<&str>,
) -> String {
    system_message_parts(prompts_dir, context, project, rules).0
}

/// The heading of the environment section.
pub const ENVIRONMENT_HEADING: &str = "\n## Environment\n\n";

/// [`system_message_with`], and where in it the environment section (its
/// heading and lines) is, when there is one.
pub fn system_message_parts(
    prompts_dir: Option<&Path>,
    context: Option<&InputContext>,
    project: ProjectFiles,
    rules: Option<&str>,
) -> (String, Option<std::ops::Range<usize>>) {
    let mut message = prompt(prompts_dir).trim_end().to_owned();
    message.push('\n');
    let mut range = None;
    if let Some(environment) = context.and_then(environment) {
        let start = message.len();
        message.push_str(ENVIRONMENT_HEADING);
        message.push_str(&environment);
        range = Some(start..message.len());
    }
    if let Some(context) = context.filter(|context| project_file_count(context) > 0) {
        message.push('\n');
        match project {
            ProjectFiles::Within(allowance) => {
                message.push_str(&project_section(context, allowance))
            }
            ProjectFiles::LeftOut => message.push_str(PROJECT_LEFT_OUT_FOR_WINDOW),
        }
        message.push('\n');
    }
    if let Some(section) = rules {
        message.push('\n');
        message.push_str(section);
        message.push('\n');
    }
    (message, range)
}

/// Characters of the prompt the system message starts with.
pub fn prompt_chars(prompts_dir: Option<&Path>) -> usize {
    prompt(prompts_dir).trim_end().chars().count()
}

/// The prompt file, read on every request so edits apply at once; the
/// built-in prompt when there is no file or it cannot be read.
fn prompt(prompts_dir: Option<&Path>) -> String {
    prompt_file(prompts_dir, PROMPT_FILE, DEFAULT_PROMPT)
}

/// The prompt `file` of the prompts directory, read on every call so edits
/// apply at once; `default` when there is no directory or file, or it
/// cannot be read.
pub fn prompt_file(prompts_dir: Option<&Path>, file: &str, default: &str) -> String {
    let Some(dir) = prompts_dir else {
        return default.to_owned();
    };
    let path = dir.join(file);
    match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => default.to_owned(),
        Err(error) => {
            tracing::warn!(
                "cannot read {}: {error}; using the built-in prompt",
                path.display()
            );
            default.to_owned()
        }
    }
}

/// The environment facts the request carries, one per line, each kept to
/// one line of at most [`FIELD_CHARS`]; None when there are none.
fn environment(context: &InputContext) -> Option<String> {
    let mut facts: Vec<(&str, String)> = Vec::new();
    if let Some(directory) = &context.directory {
        facts.push(("Working directory", directory.pwd.clone()));
        facts.push(("Home directory", directory.home.clone()));
    }
    if let Some(os) = &context.operating_system {
        facts.push((
            "Operating system",
            joined(&os.platform, &os.distribution, " (", ")"),
        ));
    }
    if let Some(shell) = &context.shell {
        facts.push(("Shell", joined(&shell.name, &shell.version, " ", "")));
    }
    if let Some(time) = &context.current_time {
        facts.push(("Current time", time.to_string()));
    }
    if let Some(git) = &context.git {
        facts.push(("Git branch", git.branch.clone()));
        facts.push(("Git head", git.head.clone()));
    }

    let mut text = String::new();
    for (name, value) in facts {
        if !value.trim().is_empty() {
            let _ = writeln!(text, "- {name}: {}", line_within(value.trim(), FIELD_CHARS));
        }
    }
    (!text.is_empty()).then_some(text)
}

/// The project rule files the request carries (`active_rule_files`).
pub fn project_file_count(context: &InputContext) -> usize {
    context
        .project_rules
        .iter()
        .map(|rules| rules.active_rule_files.len())
        .sum()
}

/// The "Project rules" section: the files of the nearest directories first
/// (those whose directory holds the working directory, deepest first; then
/// the others, such as the global `~/.agents/AGENTS.md`, in the terminal's
/// order), within `allowance` characters of file text in all. A file
/// larger than what is left is cut with a `[truncated]` marker; when less
/// than a useful part is left, the remaining files are left out and named.
fn project_section(context: &InputContext, allowance: usize) -> String {
    let pwd = context
        .directory
        .as_ref()
        .map(|directory| directory.pwd.trim_end_matches('/'))
        .unwrap_or("");
    let mut files: Vec<(usize, &str, &str)> = context
        .project_rules
        .iter()
        .flat_map(|rules| rules.active_rule_files.iter())
        .map(|file| {
            (
                nearness(&file.file_path, pwd),
                file.file_path.as_str(),
                file.content.trim(),
            )
        })
        .collect();
    // Stable: equally near files keep the terminal's order.
    files.sort_by(|a, b| b.0.cmp(&a.0));

    let mut text = format!("## Project rules\n\n{PROJECT_NOTE}\n");
    let mut left = allowance;
    let mut left_out: Vec<&str> = Vec::new();
    for (_, path, content) in files {
        let size = content.chars().count();
        if size > left && left < LEAST_FILE_CHARS {
            left_out.push(path);
            continue;
        }
        let content = if size > left {
            cut(content, left)
        } else {
            content.to_owned()
        };
        left = left.saturating_sub(size);
        let _ = write!(
            text,
            "\n### Rules from {}\n\n{}\n",
            line_within(path, FIELD_CHARS),
            fenced(&content)
        );
    }
    if !left_out.is_empty() {
        let count = left_out.len();
        let names: Vec<String> = left_out
            .iter()
            .take(NAMED_LEFT_OUT)
            .map(|path| format!("\"{}\"", line_within(path, FIELD_CHARS)))
            .collect();
        let files_word = if count == 1 { "file was" } else { "files were" };
        let _ = write!(
            text,
            "\n{count} rules {files_word} left out, because the files above use the \
             {allowance} characters allowed for them: {}",
            names.join(", ")
        );
        if count > names.len() {
            let _ = write!(text, " and {} more", count - names.len());
        }
        text.push_str(".\n");
    }
    text.trim_end().to_owned()
}

/// How near the rule file at `path` is to the working directory `pwd`:
/// the number of parts of its directory when that directory holds `pwd`
/// (deeper is nearer), else 0.
fn nearness(path: &str, pwd: &str) -> usize {
    let Some(directory) = Path::new(path).parent() else {
        return 0;
    };
    if pwd.is_empty() || !Path::new(pwd).starts_with(directory) {
        return 0;
    }
    directory.components().count()
}

/// `first`, followed by `second` between `open` and `close` when present.
fn joined(first: &str, second: &str, open: &str, close: &str) -> String {
    match (first.is_empty(), second.is_empty()) {
        (_, true) => first.to_owned(),
        (true, false) => second.to_owned(),
        (false, false) => format!("{first}{open}{second}{close}"),
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
