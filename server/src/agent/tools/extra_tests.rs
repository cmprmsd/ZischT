use super::*;
use crate::agent::mcp::McpCatalogue;
use crate::agent::tools::{call_name, call_name_and_arguments, parse_call, render_result, specs};
use crate::provider::ToolCallRequest;
use warp_multi_agent_api::message::tool_call::write_to_long_running_shell_command::{mode, Mode};
use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::message::{self, ToolCall};
use warp_multi_agent_api::{
    shell_command_error, write_to_long_running_shell_command_result,
    LongRunningShellCommandSnapshot, ShellCommandError, ShellCommandFinished,
    WriteToLongRunningShellCommandResult,
};

fn call(name: &str, arguments: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "K".into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

fn send(arguments: &str) -> Result<ToolCall, String> {
    parse_call(
        &call("send_input_to_command", arguments),
        &[ToolType::WriteToLongRunningShellCommand],
        &McpCatalogue::default(),
    )
}

fn write(arguments: &str) -> WriteToLongRunningShellCommand {
    match send(arguments).unwrap().tool {
        Some(Tool::WriteToLongRunningShellCommand(write)) => write,
        other => panic!("not a write: {other:?}"),
    }
}

fn mode_of(write: &WriteToLongRunningShellCommand) -> Option<mode::Mode> {
    write.mode.as_ref().and_then(|mode| mode.mode)
}

#[test]
fn send_input_becomes_a_write_call_with_the_command_id() {
    let parsed = send(r#"{"command_id":"blk-9","input":"hello"}"#).unwrap();
    assert_eq!(parsed.tool_call_id, "K");
    let Some(Tool::WriteToLongRunningShellCommand(line)) = &parsed.tool else {
        panic!("{parsed:?}")
    };
    assert_eq!(line.command_id, "blk-9");
    assert_eq!(line.input, b"hello");
    // line is the default, and the mode is always sent: an unset mode is raw
    // for the terminal.
    assert_eq!(mode_of(line), Some(mode::Mode::Line(())));
    assert_eq!(call_name(&parsed), Some("send_input_to_command"));

    let block = write(r#"{"command_id":"c","input":"a\nb","mode":"block"}"#);
    assert_eq!(block.input, b"a\nb");
    assert_eq!(mode_of(&block), Some(mode::Mode::Block(())));

    // A missing or empty command id is repaired, not sent.
    let missing = send(r#"{"input":"hello"}"#).unwrap_err();
    assert!(missing.contains("command_id"), "{missing}");
    let empty = send(r#"{"command_id":" ","input":"hello"}"#).unwrap_err();
    assert!(empty.contains("command_id"), "{empty}");
    let bad_mode = send(r#"{"command_id":"c","input":"x","mode":"paste"}"#).unwrap_err();
    assert!(bad_mode.contains("line, raw or block"), "{bad_mode}");
}

#[test]
fn line_mode_appends_no_newline_itself() {
    // The terminal presses Enter after a line; the server adds nothing.
    assert_eq!(
        write(r#"{"command_id":"c","input":"hello"}"#).input,
        b"hello"
    );
    // One trailing line break from the model would be a second Enter.
    assert_eq!(
        write(r#"{"command_id":"c","input":"hello\n","mode":"line"}"#).input,
        b"hello"
    );
    // An empty line is just Enter.
    assert_eq!(write(r#"{"command_id":"c","input":""}"#).input, b"");
}

#[test]
fn ctrl_c_is_the_byte_03_in_raw_mode() {
    let raw = |input: &str| {
        let arguments = serde_json::json!({"command_id": "c", "input": input, "mode": "raw"});
        write(&arguments.to_string())
    };
    let ctrl_c = raw("ctrl-c");
    assert_eq!(ctrl_c.input, [0x03]);
    assert_eq!(mode_of(&ctrl_c), Some(mode::Mode::Raw(())));
    assert_eq!(raw("CTRL-C").input, [0x03]);
    assert_eq!(raw("ctrl-d").input, [0x04]);
    assert_eq!(raw("enter").input, b"\r");
    assert_eq!(raw("Esc").input, [0x1b]);
    assert_eq!(raw(r"\x1b[A").input, b"\x1b[A");
    assert_eq!(raw(r"y\x0d").input, b"y\r");
    assert_eq!(raw(r"a\\b").input, b"a\\b");
    // Key names count only as the whole input.
    assert_eq!(raw("say enter").input, b"say enter");
    // In line mode a key name is text.
    assert_eq!(
        write(r#"{"command_id":"c","input":"ctrl-c"}"#).input,
        b"ctrl-c"
    );

    // History gives back what the model recognises and parses to the same bytes.
    for input in [
        "ctrl-c",
        "ctrl-d",
        "enter",
        "esc",
        r"\x1b[A",
        r"a\\b",
        "plain",
        r"\x65nter",
    ] {
        let first =
            send(&serde_json::json!({"command_id":"c","input":input,"mode":"raw"}).to_string())
                .unwrap();
        let (name, arguments) = call_name_and_arguments(&first, &McpCatalogue::default()).unwrap();
        assert_eq!(name, "send_input_to_command");
        let value: serde_json::Value = serde_json::from_str(&arguments).unwrap();
        assert_eq!(value["mode"], "raw", "{arguments}");
        assert_eq!(value["command_id"], "c", "{arguments}");
        let again = send(&arguments).unwrap();
        assert_eq!(first, again, "{input} -> {arguments}");
    }
    let history = |bytes: &[u8]| {
        let call = ToolCall {
            tool_call_id: "K".into(),
            tool: Some(Tool::WriteToLongRunningShellCommand(
                WriteToLongRunningShellCommand {
                    input: bytes.to_vec(),
                    mode: Some(Mode {
                        mode: Some(mode::Mode::Raw(())),
                    }),
                    command_id: "c".into(),
                },
            )),
        };
        let (_, arguments) = call_name_and_arguments(&call, &McpCatalogue::default()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&arguments).unwrap();
        value["input"].as_str().unwrap().to_owned()
    };
    assert_eq!(history(&[0x03]), "ctrl-c");
    assert_eq!(history(b"\x1b[A"), r"\x1b[A");
    assert_eq!(history(b"q\n"), r"q\x0a");
    assert_eq!(history(&[0xff]), r"\xff");
    // Text that spells a key name is escaped so it stays text.
    assert_eq!(history(b"enter"), r"\x65nter");
    // A call written without a mode is raw for the terminal, and is shown so.
    let unset = ToolCall {
        tool_call_id: "K".into(),
        tool: Some(Tool::WriteToLongRunningShellCommand(
            WriteToLongRunningShellCommand {
                input: vec![0x04],
                mode: None,
                command_id: "c".into(),
            },
        )),
    };
    let (_, arguments) = call_name_and_arguments(&unset, &McpCatalogue::default()).unwrap();
    assert!(arguments.contains(r#""mode":"raw""#), "{arguments}");
    assert!(arguments.contains(r#""input":"ctrl-d""#), "{arguments}");
}

#[test]
fn an_unknown_key_name_is_repaired_not_sent() {
    let raw = |input: &str| {
        send(&serde_json::json!({"command_id": "c", "input": input, "mode": "raw"}).to_string())
    };
    let unknown = raw(r"\xZZ").unwrap_err();
    assert!(unknown.contains(r"\xNN"), "{unknown}");
    for bad in [r"\x1", r"\x", r"\q", "a\\"] {
        let error = raw(bad).unwrap_err();
        assert!(error.contains("ctrl-c"), "{bad}: {error}");
    }
    // A key name the server does not know is not typed as text.
    for name in ["ctrl-z", "CTRL+Z", "tab", "up", "escape", "alt-x"] {
        let error = raw(name).unwrap_err();
        assert!(error.contains("not a key name"), "{name}: {error}");
        assert!(error.contains(r"\xNN"), "{name}: {error}");
    }
    let empty = raw("").unwrap_err();
    assert!(empty.contains("empty"), "{empty}");

    // Too long after decoding.
    let long = "a".repeat(MAX_INPUT_BYTES + 1);
    let error =
        send(&serde_json::json!({"command_id": "c", "input": long}).to_string()).unwrap_err();
    assert!(error.contains("4096"), "{error}");
    let fits = r"\x41".repeat(MAX_INPUT_BYTES);
    assert_eq!(
        write(&serde_json::json!({"command_id": "c", "input": fits, "mode": "raw"}).to_string())
            .input
            .len(),
        MAX_INPUT_BYTES
    );
}

fn written(result: write_to_long_running_shell_command_result::Result) -> String {
    render_result(&message::ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: Some(HistoryResult::WriteToLongRunningShellCommand(
            WriteToLongRunningShellCommandResult {
                result: Some(result),
            },
        )),
    })
}

#[test]
fn the_snapshot_result_is_rendered_with_running_state() {
    use write_to_long_running_shell_command_result::Result as Written;
    let text = written(Written::LongRunningCommandSnapshot(
        LongRunningShellCommandSnapshot {
            output: "Name? ```".into(),
            command_id: "blk-9".into(),
            ..Default::default()
        },
    ));
    assert!(
        text.starts_with("Still running (command_id blk-9)"),
        "{text}"
    );
    assert!(text.contains("\n````\nName? ```\n````\n"), "fenced: {text}");
    assert!(text.contains("wait_for_command"), "{text}");
    assert!(text.contains("send_input_to_command"), "{text}");

    let done = written(Written::CommandFinished(ShellCommandFinished {
        output: "got-hello\n".into(),
        exit_code: 0,
        command_id: "blk-9".into(),
        ..Default::default()
    }));
    assert!(done.contains("finished with exit code 0"), "{done}");
    assert!(done.contains("```\ngot-hello\n```"), "{done}");

    let gone = written(Written::Error(ShellCommandError {
        r#type: Some(shell_command_error::Type::CommandNotFound(())),
    }));
    assert!(
        gone.contains("No running command has that command_id"),
        "{gone}"
    );
    assert!(gone.contains("nothing was sent"), "{gone}");

    // Output is bounded like other command output, with a marker.
    let huge = written(Written::LongRunningCommandSnapshot(
        LongRunningShellCommandSnapshot {
            output: "x".repeat(100_000),
            command_id: "c".into(),
            ..Default::default()
        },
    ));
    assert!(huge.chars().count() <= 20_000, "{}", huge.chars().count());
    assert!(huge.contains("[truncated]"));
}

#[test]
fn send_input_is_not_offered_without_its_tool_type() {
    let names = |supported: &[ToolType]| -> Vec<String> {
        specs(supported).into_iter().map(|spec| spec.name).collect()
    };
    assert!(
        !names(&[ToolType::RunShellCommand, ToolType::ReadShellCommandOutput])
            .contains(&"send_input_to_command".to_owned())
    );
    assert!(names(&[ToolType::WriteToLongRunningShellCommand])
        .contains(&"send_input_to_command".to_owned()));
    let refused = parse_call(
        &call("send_input_to_command", r#"{"command_id":"c","input":"x"}"#),
        &[ToolType::RunShellCommand],
        &McpCatalogue::default(),
    )
    .unwrap_err();
    assert!(
        refused.contains("not available in this session"),
        "{refused}"
    );

    let spec = specs(&[ToolType::WriteToLongRunningShellCommand])
        .into_iter()
        .find(|spec| spec.name == "send_input_to_command")
        .unwrap();
    assert_eq!(
        spec.parameters["required"],
        serde_json::json!(["command_id", "input"])
    );
    assert_eq!(
        spec.parameters["properties"]["mode"]["enum"],
        serde_json::json!(["line", "raw", "block"])
    );
    for needed in ["ctrl-c", r"\xNN", "command_id", "approve"] {
        assert!(
            spec.description.contains(needed) || spec.parameters.to_string().contains(needed),
            "{needed} missing from the spec"
        );
    }
}

// ---------------------------------------------------------------------------
// Plans
// ---------------------------------------------------------------------------

const PLAN_ID: &str = "0b9c3f9e-6a43-4c1e-9d55-2f1f3c8b7a10";

fn plan(name: &str, arguments: Value) -> Result<ToolCall, String> {
    parse_call(
        &call(name, &arguments.to_string()),
        &[
            ToolType::CreateDocuments,
            ToolType::EditDocuments,
            ToolType::ReadDocuments,
        ],
        &McpCatalogue::default(),
    )
}

#[test]
fn plan_bounds_are_repaired_not_cut() {
    let created = plan("create_plan", json!({"title": "T", "content": "body"})).unwrap();
    let Some(Tool::CreateDocuments(create)) = &created.tool else {
        panic!("{created:?}")
    };
    assert_eq!(create.new_documents[0].title, "T");
    assert_eq!(call_name(&created), Some("create_plan"));

    let long_title = plan("create_plan", json!({"title": "t".repeat(201), "content": "c"}));
    assert!(long_title.unwrap_err().contains("200"));
    assert!(plan("create_plan", json!({"title": "t".repeat(200), "content": "c"})).is_ok());
    let two_lines = plan("create_plan", json!({"title": "a\nb", "content": "c"}));
    assert!(two_lines.unwrap_err().contains("one line"));
    let huge = plan("create_plan", json!({"title": "T", "content": "x".repeat(64_001)}));
    assert!(huge.unwrap_err().contains("64000"));
    assert!(plan("create_plan", json!({"title": "T", "content": "x".repeat(64_000)})).is_ok());
    assert!(plan("create_plan", json!({"title": "T", "content": " "})).is_err());

    for bad in ["plan-1", "", "0b9c3f9e6a434c1e9d552f1f3c8b7a1"] {
        let edit = plan(
            "edit_plan",
            json!({"document_id": bad, "search": "a", "replace": "b"}),
        );
        assert!(edit.unwrap_err().contains("document_id"), "{bad}");
        let read = plan("read_plan", json!({"document_id": bad}));
        assert!(read.unwrap_err().contains("document_id"), "{bad}");
    }
    let empty_search = plan(
        "edit_plan",
        json!({"document_id": PLAN_ID, "search": "", "replace": "b"}),
    );
    assert!(empty_search.unwrap_err().contains("search"));
    let edit = plan(
        "edit_plan",
        json!({"document_id": PLAN_ID, "search": "a", "replace": "b"}),
    )
    .unwrap();
    let Some(Tool::EditDocuments(diffs)) = &edit.tool else {
        panic!("{edit:?}")
    };
    assert_eq!(diffs.diffs[0].document_id, PLAN_ID);
}

#[test]
fn plan_calls_convert_back_to_the_same_arguments() {
    let mcp = McpCatalogue::default();
    for (name, arguments) in [
        ("create_plan", json!({"title": "T", "content": "body"})),
        (
            "edit_plan",
            json!({"document_id": PLAN_ID, "search": "a", "replace": "b"}),
        ),
        ("read_plan", json!({"document_id": PLAN_ID})),
    ] {
        let parsed = plan(name, arguments.clone()).unwrap();
        let (back_name, back) = call_name_and_arguments(&parsed, &mcp).unwrap();
        assert_eq!(back_name, name);
        assert_eq!(serde_json::from_str::<Value>(&back).unwrap(), arguments);
    }
}

#[test]
fn plan_errors_and_edits_are_rendered_bounded() {
    use warp_multi_agent_api::{edit_documents_result, DocumentContent, EditDocumentsResult};
    let result = |result| message::ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: Some(HistoryResult::EditDocuments(EditDocumentsResult {
            result: Some(result),
        })),
    };
    let failed = render_result(&result(edit_documents_result::Result::Error(
        edit_documents_result::Error {
            message: format!("Could not apply diff to document {PLAN_ID}: content mismatch"),
        },
    )));
    assert!(failed.contains("content mismatch"), "{failed}");
    let updated = render_result(&result(edit_documents_result::Result::Success(
        edit_documents_result::Success {
            updated_documents: vec![DocumentContent {
                document_id: PLAN_ID.into(),
                content: "z".repeat(30_000),
                line_range: None,
            }],
        },
    )));
    assert!(updated.contains(PLAN_ID));
    assert!(updated.contains("[truncated]"));
    assert!(updated.chars().count() < 17_000);
}
