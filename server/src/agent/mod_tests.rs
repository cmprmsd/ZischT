use super::*;
use warp_multi_agent_api::request::input::user_inputs::{user_input, UserInput};
use warp_multi_agent_api::request::input::{tool_call_result, Type, UserInputs, UserQuery};
use warp_multi_agent_api::request::{Input, TaskContext};
use warp_multi_agent_api::{
    run_shell_command_result, GrepResult, LongRunningShellCommandSnapshot, RunShellCommandResult,
    ShellCommandFinished,
};

fn request_of(r#type: Type) -> Request {
    Request {
        input: Some(Input {
            context: None,
            r#type: Some(r#type),
        }),
        ..Default::default()
    }
}

fn inputs(list: Vec<user_input::Input>) -> Request {
    request_of(Type::UserInputs(UserInputs {
        inputs: list
            .into_iter()
            .map(|input| UserInput { input: Some(input) })
            .collect(),
    }))
}

fn query(text: &str) -> user_input::Input {
    user_input::Input::UserQuery(UserQuery {
        query: text.into(),
        ..Default::default()
    })
}

fn shell_result(id: &str, result: run_shell_command_result::Result) -> user_input::Input {
    user_input::Input::ToolCallResult(ToolCallResult {
        tool_call_id: id.into(),
        result: Some(tool_call_result::Result::RunShellCommand(
            RunShellCommandResult {
                command: "c".into(),
                result: Some(result),
                ..Default::default()
            },
        )),
    })
}

fn finished(output: &str) -> run_shell_command_result::Result {
    run_shell_command_result::Result::CommandFinished(ShellCommandFinished {
        output: output.into(),
        ..Default::default()
    })
}

#[test]
fn inputs_are_summarised_by_kind() {
    let grep = user_input::Input::ToolCallResult(ToolCallResult {
        tool_call_id: "G".into(),
        result: Some(tool_call_result::Result::Grep(GrepResult::default())),
    });
    let cli = user_input::Input::CliAgentUserQuery(Default::default());
    let request = inputs(vec![
        query("secret words"),
        shell_result("K", finished("x")),
        grep,
        cli,
    ]);
    assert_eq!(
        input_summary(&request),
        "user_query,tool_call_result:run_shell_command,tool_call_result:grep,other:cli_agent_user_query"
    );
    assert_eq!(
        input_summary(&request_of(Type::ResumeConversation(Default::default()))),
        "resume"
    );
    assert_eq!(
        input_summary(&request_of(Type::InitProjectRules(Default::default()))),
        "other:init_project_rules"
    );
    assert_eq!(input_summary(&Request::default()), "-");
}

#[test]
fn queries_and_tool_results_become_chat_messages_in_order() {
    let snapshot = run_shell_command_result::Result::LongRunningCommandSnapshot(
        LongRunningShellCommandSnapshot {
            output: "so far".into(),
            ..Default::default()
        },
    );
    let request = inputs(vec![
        shell_result("K1", finished("out\n")),
        shell_result("K2", snapshot),
        query("next"),
        user_input::Input::CliAgentUserQuery(Default::default()),
    ]);
    let messages = chat_messages(&request);
    let summary: Vec<_> = messages
        .iter()
        .map(|m| (m.role, m.content.as_str(), m.tool_call_id.as_deref()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Role::Tool, "out\n", Some("K1")),
            (Role::Tool, "so far", Some("K2")),
            (Role::User, "next", None),
        ]
    );
    assert!(chat_messages(&request_of(Type::ResumeConversation(Default::default()))).is_empty());
}

#[test]
fn input_kind_names_the_input_type() {
    assert_eq!(
        input_kind(&request_of(Type::InitProjectRules(Default::default()))),
        "init_project_rules"
    );
    assert_eq!(input_kind(&inputs(vec![])), "user_inputs");
    assert_eq!(input_kind(&Request::default()), "no input");
}

#[test]
fn the_root_task_is_the_one_without_a_parent() {
    let child = Task {
        id: "child".into(),
        dependencies: Some(warp_multi_agent_api::task::Dependencies {
            parent_task_id: "root".into(),
        }),
        ..Default::default()
    };
    let root = Task {
        id: "root".into(),
        ..Default::default()
    };
    let request = Request {
        task_context: Some(TaskContext {
            tasks: vec![child, root],
        }),
        ..Default::default()
    };
    assert_eq!(root_task_id(&request), Some("root"));
    assert_eq!(root_task_id(&Request::default()), None);
}

fn call(name: &str, arguments: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "K".into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

#[test]
fn shell_calls_default_to_risky_and_not_read_only() {
    let converted = shell_call(&call("run_shell_command", r#"{"command":"ls"}"#)).unwrap();
    assert_eq!(converted.tool_call_id, "K");
    let Some(Tool::RunShellCommand(run)) = converted.tool else {
        panic!("not run_shell_command")
    };
    assert_eq!(run.command, "ls");
    assert!(run.is_risky);
    assert!(!run.is_read_only);

    let explicit = r#"{"command":"ls","is_read_only":true,"is_risky":false}"#;
    let Some(Tool::RunShellCommand(run)) = shell_call(&call("run_shell_command", explicit))
        .unwrap()
        .tool
    else {
        panic!("not run_shell_command")
    };
    assert!(run.is_read_only);
    assert!(!run.is_risky);
}

#[test]
fn unusable_tool_calls_are_errors() {
    assert!(shell_call(&call("read_files", r#"{"command":"ls"}"#)).is_err());
    assert!(shell_call(&call("run_shell_command", "{not json")).is_err());
    assert!(shell_call(&call("run_shell_command", r#"{"command":""}"#)).is_err());
}

#[test]
fn a_missing_tool_call_id_is_generated() {
    let converted = shell_call(&ToolCallRequest {
        id: String::new(),
        name: "run_shell_command".into(),
        arguments: r#"{"command":"ls"}"#.into(),
    })
    .unwrap();
    assert!(!converted.tool_call_id.is_empty());
}
