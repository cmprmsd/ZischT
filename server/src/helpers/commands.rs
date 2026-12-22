//! GraphQL `GenerateCommands`: `#` command search. The commands become
//! rows of the search; choosing one (Enter, or the "execute" key, which
//! falls back to the same) puts it in the input with the workflow box, for
//! the user to run (`app/src/search/command_search/workflows/workflow_search_item.rs`).
//!
//! Variables `{input: {prompt}, requestContext}`; answer
//! (`crates/graphql/src/api/mutations/generate_commands.rs`):
//! `generateCommands` as `GenerateCommandsOutput` with `status`
//! `GenerateCommandsSuccess {commands: [{command, description, parameters:
//! [{description, id}]}]}` and `responseContext {serverVersion}`. An empty
//! list shows no AI row and no error, so it is the neutral answer.

use serde_json::{json, Value};

use super::{command, complete, data, dropped, head, json_answer, one_line, prompt};
use crate::http::AppState;

const KIND: &str = "commands";
const DEFAULT_PROMPT: &str = include_str!("../../prompts/helpers/commands.md");
/// The longest description of the wanted command sent to the model.
pub const PROMPT_CHARS: usize = 2_000;
/// The most commands returned (the prompt asks for up to three; the
/// terminal shows every one it gets).
pub const MAX_COMMANDS: usize = 3;
/// The longest description of a command, in characters.
pub const DESCRIPTION_CHARS: usize = 120;
/// The longest the answer may be, in tokens.
const MAX_TOKENS: u32 = 400;

fn commands_answer(commands: Vec<Value>) -> Value {
    json!({"data": {"generateCommands": {
        "__typename": "GenerateCommandsOutput",
        "status": {"__typename": "GenerateCommandsSuccess", "commands": commands},
        "responseContext": {"serverVersion": null},
    }}})
}

/// The answer to `GenerateCommands` with these variables.
pub async fn answer(state: &AppState, variables: &Value) -> Value {
    if !super::enabled(state) {
        return commands_answer(Vec::new());
    }
    let Some(request) = variables["input"]["prompt"]
        .as_str()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        super::bad_request(KIND);
        return commands_answer(Vec::new());
    };
    let user = format!(
        "{}\nAnswer with the JSON array only.",
        data(
            "What the user wants a shell command for.",
            &head(request, PROMPT_CHARS)
        )
    );
    let system = prompt(state, KIND, DEFAULT_PROMPT);
    let Some(text) = complete(state, KIND, &system, &user, MAX_TOKENS).await else {
        return commands_answer(Vec::new());
    };
    let Some(Value::Array(items)) = json_answer(&text) else {
        dropped(KIND, "not_a_list");
        return commands_answer(Vec::new());
    };
    let commands: Vec<Value> = items
        .iter()
        .filter_map(|item| {
            let command = command(item["command"].as_str()?)?;
            let description = one_line(
                item["description"].as_str().unwrap_or(""),
                DESCRIPTION_CHARS,
            );
            Some(json!({"command": command, "description": description, "parameters": []}))
        })
        .take(MAX_COMMANDS)
        .collect();
    if commands.len() < items.len().min(MAX_COMMANDS) {
        dropped(KIND, "bad_command");
    }
    commands_answer(commands)
}
