//! The system message: the prompt, the user's environment, then the user's
//! Warp Drive rules.

use std::fmt::Write as _;
use std::path::Path;

use warp_multi_agent_api::InputContext;

/// The built-in prompt, used when the prompts directory has no `system.md`.
pub const DEFAULT_PROMPT: &str = include_str!("../../prompts/system.md");

/// The file in the prompts directory that replaces the built-in prompt.
const PROMPT_FILE: &str = "system.md";

/// The system message: the prompt file, an "Environment" section (ending
/// with the rule files the request carries), then the Drive rules section
/// (`super::rules::select`) or the note that replaces it.
pub fn system_message(
    prompts_dir: Option<&Path>,
    context: Option<&InputContext>,
    rules: Option<&str>,
) -> String {
    let mut message = prompt(prompts_dir).trim_end().to_owned();
    message.push('\n');
    if let Some(environment) = context.and_then(environment) {
        message.push_str("\n## Environment\n\n");
        message.push_str(&environment);
    }
    if let Some(section) = rules {
        message.push('\n');
        message.push_str(section);
        message.push('\n');
    }
    message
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

/// The environment facts the request carries, one per line, then the
/// project's active rule files; None when there are none.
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
            let _ = writeln!(text, "- {name}: {value}");
        }
    }
    for rules in &context.project_rules {
        for file in &rules.active_rule_files {
            let _ = write!(
                text,
                "\n### Rules from {}\n\n{}\n",
                file.file_path,
                file.content.trim_end()
            );
        }
    }
    (!text.is_empty()).then_some(text)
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
