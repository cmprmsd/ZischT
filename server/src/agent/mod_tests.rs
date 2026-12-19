use super::*;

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
