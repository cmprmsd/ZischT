//! GraphQL `GenerateMetadataForCommand`: "autofill" in the workflow editor.
//! The answer fills the editor's empty title and description fields and,
//! when the command has no arguments yet, replaces the command with its
//! parameterised form (`app/src/drive/workflows/ai_assist.rs`,
//! `populate_missing_field_with_suggestion`); nothing is run.
//!
//! Variables `{input: {command}, requestContext}`; answer
//! (`crates/graphql/src/api/mutations/generate_metadata_for_command.rs`):
//! `GenerateMetadataForCommandOutput` with `status`
//! `GenerateMetadataForCommandSuccess {title, description,
//! parameterizedCommand, parameters: [{name, description, value}]}`.
//!
//! Every failure type shows an error in the editor, so the neutral answer is
//! a success that changes nothing: empty title and description, the command
//! as sent, no parameters. A parameterised command is only used when putting
//! each value back for its `{{name}}` gives the user's command exactly.

use serde_json::{json, Value};

use super::{complete, data, dropped, json_answer, one_line, prompt};
use crate::http::AppState;

const KIND: &str = "workflow_metadata";
const DEFAULT_PROMPT: &str = include_str!("../../prompts/helpers/workflow_metadata.md");
/// The longest command sent to the model; a longer one gets the neutral answer.
pub const COMMAND_CHARS: usize = 4_000;
/// The longest title, in characters.
pub const TITLE_CHARS: usize = 100;
/// The longest description, in characters.
pub const DESCRIPTION_CHARS: usize = 500;
/// The most parameters.
pub const MAX_PARAMETERS: usize = 10;
/// The longest parameter name, in characters.
pub const NAME_CHARS: usize = 40;
/// The longest parameter description, in characters.
pub const PARAMETER_DESCRIPTION_CHARS: usize = 200;
/// The longest the answer may be, in tokens.
const MAX_TOKENS: u32 = 600;

fn metadata_answer(title: &str, description: &str, command: &str, parameters: Vec<Value>) -> Value {
    json!({"data": {"generateMetadataForCommand": {
        "__typename": "GenerateMetadataForCommandOutput",
        "responseContext": {"serverVersion": null},
        "status": {
            "__typename": "GenerateMetadataForCommandSuccess",
            "title": title,
            "description": description,
            "parameterizedCommand": command,
            "parameters": parameters,
        },
    }}})
}

/// The answer to `GenerateMetadataForCommand` with these variables.
pub async fn answer(state: &AppState, variables: &Value) -> Value {
    // The terminal sends the editor's text trimmed.
    let command = variables["input"]["command"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_owned();
    let neutral = || metadata_answer("", "", &command, Vec::new());
    if !super::enabled(state) {
        return neutral();
    }
    if command.is_empty() {
        super::bad_request(KIND);
        return neutral();
    }
    if command.chars().count() > COMMAND_CHARS {
        dropped(KIND, "command_too_long");
        return neutral();
    }
    let user = format!(
        "{}\nAnswer with the JSON object only.",
        data("The command the user saves as a workflow.", &command)
    );
    let system = prompt(state, KIND, DEFAULT_PROMPT);
    let Some(text) = complete(state, KIND, &system, &user, MAX_TOKENS).await else {
        return neutral();
    };
    let Some(answer) = json_answer(&text).filter(Value::is_object) else {
        dropped(KIND, "not_an_object");
        return neutral();
    };
    let title = one_line(answer["title"].as_str().unwrap_or(""), TITLE_CHARS);
    let description = one_line(
        answer["description"].as_str().unwrap_or(""),
        DESCRIPTION_CHARS,
    );
    let (parameterized, parameters) = match parameters(&command, &answer) {
        Some(found) => found,
        None => {
            dropped(KIND, "parameters");
            (command.clone(), Vec::new())
        }
    };
    metadata_answer(&title, &description, &parameterized, parameters)
}

/// The parameterised command and its parameters, when they are sound: at
/// most [`MAX_PARAMETERS`] distinct names of word characters, each used in
/// the command, and the values put back give `command` exactly.
fn parameters(command: &str, answer: &Value) -> Option<(String, Vec<Value>)> {
    let parameterized = answer["parameterized_command"]
        .as_str()
        .or_else(|| answer["parameterizedCommand"].as_str())?
        .trim();
    // What the editor would show must be what it holds.
    if parameterized
        .chars()
        .any(|c| super::is_hidden_format(c) || (c.is_control() && c != '\n' && c != '\t'))
    {
        return None;
    }
    let items = match &answer["parameters"] {
        Value::Array(items) => items.as_slice(),
        Value::Null => &[],
        _ => return None,
    };
    if items.len() > MAX_PARAMETERS {
        return None;
    }
    let mut restored = parameterized.to_owned();
    let mut names: Vec<&str> = Vec::new();
    let mut parameters = Vec::new();
    for item in items {
        let name = item["name"].as_str()?;
        let value = item["value"].as_str()?;
        let valid = !name.is_empty()
            && name.chars().count() <= NAME_CHARS
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            && !names.contains(&name);
        let placeholder = format!("{{{{{name}}}}}");
        if !valid
            || !parameterized.contains(&placeholder)
            || value.contains("{{")
            || value.chars().any(super::is_hidden_format)
        {
            return None;
        }
        names.push(name);
        restored = restored.replace(&placeholder, value);
        parameters.push(json!({
            "name": name,
            "description": one_line(item["description"].as_str().unwrap_or(""), PARAMETER_DESCRIPTION_CHARS),
            "value": value,
        }));
    }
    (restored == command).then(|| (parameterized.to_owned(), parameters))
}
