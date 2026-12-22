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
    .map_err(|error| error.message)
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
    assert_eq!(line.input, b"hello\r");
    // line is the default; it goes out as raw bytes, and the mode is always
    // sent.
    assert_eq!(mode_of(line), Some(mode::Mode::Raw(())));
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
fn line_mode_sends_the_text_and_a_carriage_return_as_raw_bytes() {
    // The terminal's own line mode types Ctrl-A first, which a plain prompt
    // (sh read, a password prompt) reads as a character: line goes out raw,
    // the text and Enter.
    let line = write(r#"{"command_id":"c","input":"hello"}"#);
    assert_eq!(line.input, b"hello\r");
    assert_eq!(mode_of(&line), Some(mode::Mode::Raw(())));
    assert!(!line.input.contains(&0x01));
    // One trailing line break from the model is not a second Enter.
    for ending in ["hello\n", "hello\r\n", "hello\r"] {
        let arguments = serde_json::json!({"command_id": "c", "input": ending, "mode": "line"});
        assert_eq!(
            write(&arguments.to_string()).input,
            b"hello\r",
            "{ending:?}"
        );
    }
    // An empty line is just Enter.
    assert_eq!(write(r#"{"command_id":"c","input":""}"#).input, b"\r");
    // The limit counts the carriage return.
    let fits = "a".repeat(MAX_INPUT_BYTES - 1);
    let arguments = serde_json::json!({"command_id": "c", "input": fits});
    assert_eq!(write(&arguments.to_string()).input.len(), MAX_INPUT_BYTES);
    let over = "a".repeat(MAX_INPUT_BYTES);
    let arguments = serde_json::json!({"command_id": "c", "input": over});
    assert!(send(&arguments.to_string()).unwrap_err().contains("1024"));

    // History shows it as line again, and a call in the terminal's own line
    // mode (older history) as line too.
    let (_, arguments) = call_name_and_arguments(
        &send(r#"{"command_id":"c","input":"hello"}"#).unwrap(),
        &McpCatalogue::default(),
    )
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&arguments).unwrap();
    assert_eq!(value["mode"], "line", "{arguments}");
    assert_eq!(value["input"], "hello", "{arguments}");
    let protocol_line = ToolCall {
        tool_call_id: "K".into(),
        tool: Some(Tool::WriteToLongRunningShellCommand(
            WriteToLongRunningShellCommand {
                input: b"print(1)".to_vec(),
                mode: Some(Mode {
                    mode: Some(mode::Mode::Line(())),
                }),
                command_id: "c".into(),
            },
        )),
    };
    let (_, arguments) = call_name_and_arguments(&protocol_line, &McpCatalogue::default()).unwrap();
    let value: serde_json::Value = serde_json::from_str(&arguments).unwrap();
    assert_eq!(value["mode"], "line", "{arguments}");
    assert_eq!(value["input"], "print(1)", "{arguments}");

    let description = specs(&[ToolType::WriteToLongRunningShellCommand])
        .into_iter()
        .find(|spec| spec.name == "send_input_to_command")
        .unwrap()
        .description;
    assert!(!description.contains("ctrl-a"), "{description}");
}

fn raw_write(bytes: &[u8]) -> ToolCall {
    ToolCall {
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
    }
}

#[test]
fn raw_bytes_survive_the_round_trip_through_history() {
    let cases: [&[u8]; 14] = [
        "grüße 你好".as_bytes(),
        &[0xff],
        &[b'a', 0xff, 0xfe, b'z'],
        b" enter",
        b"  ctrl-c ",
        b"\r",
        b"yes\r",
        b"two\r\r",
        b"a\tb\r",
        b"\r\n",
        b"back\\slash\r",
        b"tab",
        &[0x03, 0x03],
        b"\x1b[A",
    ];
    for bytes in cases {
        let (_, arguments) =
            call_name_and_arguments(&raw_write(bytes), &McpCatalogue::default()).unwrap();
        let again = match send(&arguments).unwrap().tool {
            Some(Tool::WriteToLongRunningShellCommand(write)) => write,
            other => panic!("{other:?}"),
        };
        assert_eq!(again.input, bytes, "{bytes:?} -> {arguments}");
        assert_eq!(mode_of(&again), Some(mode::Mode::Raw(())), "{arguments}");
    }
    // Text and one carriage return reads as a line; a lone one as enter.
    let shown = |bytes: &[u8]| -> serde_json::Value {
        let (_, arguments) =
            call_name_and_arguments(&raw_write(bytes), &McpCatalogue::default()).unwrap();
        serde_json::from_str(&arguments).unwrap()
    };
    assert_eq!(shown(b"yes\r")["mode"], "line");
    assert_eq!(shown(b"yes\r")["input"], "yes");
    assert_eq!(shown(b"\r")["input"], "enter");
    assert_eq!(shown(b"a\tb\r")["mode"], "raw");
    assert_eq!(shown(b"two\r\r")["mode"], "raw");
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
        b"ctrl-c\r"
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
        // and the model is told how to send the word itself.
        assert!(error.contains("line mode"), "{name}: {error}");
        let escaped = format!(r"\x{:02x}", name.as_bytes()[0]);
        assert!(error.contains(&escaped), "{name}: {error}");
    }
    let empty = raw("").unwrap_err();
    assert!(empty.contains("empty"), "{empty}");

    // Too long after decoding.
    let long = "a".repeat(MAX_INPUT_BYTES + 1);
    let error =
        send(&serde_json::json!({"command_id": "c", "input": long}).to_string()).unwrap_err();
    assert!(error.contains("1024"), "{error}");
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
    let unknown = written(Written::Error(ShellCommandError { r#type: None }));
    assert_eq!(unknown, "The terminal reported an error; nothing was sent.");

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
        refused.message.contains("not available in this session"),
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
    .map_err(|error| error.message)
}

#[test]
fn plan_bounds_are_repaired_not_cut() {
    let created = plan("create_plan", json!({"title": "T", "content": "body"})).unwrap();
    let Some(Tool::CreateDocuments(create)) = &created.tool else {
        panic!("{created:?}")
    };
    assert_eq!(create.new_documents[0].title, "T");
    assert_eq!(call_name(&created), Some("create_plan"));

    let long_title = plan(
        "create_plan",
        json!({"title": "t".repeat(201), "content": "c"}),
    );
    assert!(long_title.unwrap_err().contains("200"));
    assert!(plan(
        "create_plan",
        json!({"title": "t".repeat(200), "content": "c"})
    )
    .is_ok());
    let two_lines = plan("create_plan", json!({"title": "a\nb", "content": "c"}));
    assert!(two_lines.unwrap_err().contains("one line"));
    let huge = plan(
        "create_plan",
        json!({"title": "T", "content": "x".repeat(64_001)}),
    );
    assert!(huge.unwrap_err().contains("64000"));
    assert!(plan(
        "create_plan",
        json!({"title": "T", "content": "x".repeat(64_000)})
    )
    .is_ok());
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

// ---------------------------------------------------------------------------
// Questions to the user
// ---------------------------------------------------------------------------

fn ask(arguments: Value) -> Result<ToolCall, String> {
    parse_call(
        &call("ask_user", &arguments.to_string()),
        &[ToolType::AskUserQuestion],
        &McpCatalogue::default(),
    )
    .map_err(|error| error.message)
}

fn questions_of(parsed: &ToolCall) -> &[warp_multi_agent_api::ask_user_question::Question] {
    match &parsed.tool {
        Some(Tool::AskUserQuestion(ask)) => &ask.questions,
        other => panic!("not ask_user_question: {other:?}"),
    }
}

fn choice(
    question: &warp_multi_agent_api::ask_user_question::Question,
) -> &warp_multi_agent_api::ask_user_question::MultipleChoice {
    use warp_multi_agent_api::ask_user_question::question::QuestionType;
    match &question.question_type {
        Some(QuestionType::MultipleChoice(choice)) => choice,
        None => panic!("no multiple_choice: {question:?}"),
    }
}

#[test]
fn a_question_without_a_recommendation_sends_minus_one() {
    let parsed = ask(json!({"questions": [
        {"question": "Which database?", "options": ["Postgres", "SQLite"]},
        {"question": "Which tests?", "options": ["unit", "e2e", "both"],
         "multi_select": true, "recommended": 2}
    ]}))
    .unwrap();
    assert_eq!(call_name(&parsed), Some("ask_user"));
    let questions = questions_of(&parsed);
    assert_eq!(questions.len(), 2);
    // 0 would mark the first option as recommended (tools §3.4).
    assert_eq!(choice(&questions[0]).recommended_option_index, -1);
    assert_eq!(choice(&questions[1]).recommended_option_index, 2);
    assert_eq!(questions[0].question, "Which database?");
    let labels: Vec<&str> = choice(&questions[0])
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(labels, ["Postgres", "SQLite"]);
    assert!(!choice(&questions[0]).is_multiselect);
    assert!(choice(&questions[1]).is_multiselect);
    // Ids are unique within the call; the terminal echoes them back.
    assert_ne!(questions[0].question_id, questions[1].question_id);
    assert!(questions.iter().all(|q| !q.question_id.is_empty()));

    // The call converts back to the same arguments.
    let (name, back) = call_name_and_arguments(&parsed, &McpCatalogue::default()).unwrap();
    assert_eq!(name, "ask_user");
    let reparsed = ask(serde_json::from_str(&back).unwrap()).unwrap();
    assert_eq!(reparsed.tool, parsed.tool);
}

#[test]
fn too_many_options_are_repaired_not_sent() {
    let options = |count: usize| -> Vec<String> { (1..=count).map(|n| format!("o{n}")).collect() };
    let one = |question: Value| ask(json!({ "questions": [question] }));
    let seven = one(json!({"question": "Q?", "options": options(7)})).unwrap_err();
    assert!(seven.contains("6"), "{seven}");
    assert!(one(json!({"question": "Q?", "options": options(6)})).is_ok());
    let single = one(json!({"question": "Q?", "options": options(1)})).unwrap_err();
    assert!(single.contains("2"), "{single}");
    assert!(one(json!({"question": "Q?", "options": options(2)})).is_ok());

    // Questions: 1 to 4.
    let q = json!({"question": "Q?", "options": ["a", "b"]});
    assert!(ask(json!({"questions": []}))
        .unwrap_err()
        .contains("1 to 4"));
    let five = ask(json!({ "questions": vec![q.clone(); 5] })).unwrap_err();
    assert!(five.contains("1 to 4"), "{five}");
    assert!(ask(json!({ "questions": vec![q.clone(); 4] })).is_ok());

    // Question text: 1 to 500 characters, never cut.
    let empty = one(json!({"question": " ", "options": ["a", "b"]})).unwrap_err();
    assert!(empty.contains("question"), "{empty}");
    let long = one(json!({"question": "q".repeat(501), "options": ["a", "b"]})).unwrap_err();
    assert!(long.contains("500"), "{long}");
    assert!(one(json!({"question": "q".repeat(500), "options": ["a", "b"]})).is_ok());

    // Labels: 1 to 100 characters, unique within a question.
    let long_label = one(json!({"question": "Q?", "options": ["a", "b".repeat(101)]})).unwrap_err();
    assert!(long_label.contains("100"), "{long_label}");
    assert!(one(json!({"question": "Q?", "options": ["a", "b".repeat(100)]})).is_ok());
    let empty_label = one(json!({"question": "Q?", "options": ["a", ""]})).unwrap_err();
    assert!(empty_label.contains("label"), "{empty_label}");
    let twice = one(json!({"question": "Q?", "options": ["Yes", "Yes"]})).unwrap_err();
    assert!(twice.contains("Yes"), "{twice}");
    assert!(twice.contains("unique"), "{twice}");

    // recommended is an index into options.
    for bad in [json!(2), json!(-1), json!(7)] {
        let wrong =
            one(json!({"question": "Q?", "options": ["a", "b"], "recommended": bad})).unwrap_err();
        assert!(wrong.contains("recommended"), "{wrong}");
    }
    assert!(one(json!({"question": "Q?", "options": ["a", "b"], "recommended": 1})).is_ok());
    assert!(one(json!({"question": "Q?", "options": ["a", "b"], "recommended": null})).is_ok());
}

/// Real models (glm-5.3 in Task 10) send options as objects with a label and
/// a description, as other agents' question tools take them; the label is
/// the option. Anything else is repaired with a hint.
#[test]
fn option_objects_are_taken_by_their_label() {
    let parsed = ask(json!({"questions": [{
        "question": "Which file should I delete?",
        "options": [
            {"label": "report-old.txt", "description": "Old draft", "recommended": true},
            "report-2023.txt",
            {"label": "Both", "description": "Delete both files"}
        ],
        "recommended": 0
    }]}))
    .unwrap();
    let labels: Vec<&str> = choice(&questions_of(&parsed)[0])
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    // (A description that fits follows the label: see the next test.)
    assert_eq!(
        labels,
        [
            "report-old.txt — Old draft",
            "report-2023.txt",
            "Both — Delete both files"
        ]
    );
    // The label's own checks still apply.
    let one = |options: Value| ask(json!({"questions": [{"question": "Q?", "options": options}]}));
    let twice = one(json!([{"label": "Yes"}, "Yes"])).unwrap_err();
    assert!(twice.contains("unique"), "{twice}");
    for bad in [
        json!([{"labeled": "a"}, "b"]),
        json!([{"label": 1}, "b"]),
        json!([["a"], "b"]),
        json!([null, "b"]),
    ] {
        let wrong = one(bad.clone()).unwrap_err();
        assert!(wrong.contains("plain string"), "{bad}: {wrong}");
    }
}

/// An object's description goes after its label when both fit the label
/// limit; otherwise the label alone.
#[test]
fn an_option_objects_description_follows_its_label_when_it_fits() {
    let parsed = ask(json!({"questions": [{
        "question": "Which file?",
        "options": [
            {"label": "report-old.txt", "description": "Old draft"},
            {"label": "report-2023.txt", "description": "d".repeat(90)},
            {"label": "Neither", "description": "  "}
        ]
    }]}))
    .unwrap();
    let labels: Vec<&str> = choice(&questions_of(&parsed)[0])
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(
        labels,
        ["report-old.txt — Old draft", "report-2023.txt", "Neither"]
    );
}

/// Hidden format characters (bidi controls, zero-width characters…) are
/// taken out of the question and the labels, as the helpers do.
#[test]
fn hidden_format_characters_are_stripped_from_questions_and_labels() {
    let parsed = ask(json!({"questions": [{
        "question": "Delete\u{202e}txt.dlo\u{202c} which?",
        "options": ["ke\u{200b}ep", {"label": "del\u{2066}ete", "description": "now\u{feff}"}]
    }]}))
    .unwrap();
    let question = &questions_of(&parsed)[0];
    assert_eq!(question.question, "Deletetxt.dlo which?");
    let labels: Vec<&str> = choice(question)
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(labels, ["keep", "delete — now"]);
}

/// Labels are compared after hidden format characters are taken out, so two
/// that differ only by one are duplicates.
#[test]
fn labels_differing_only_by_a_hidden_character_are_duplicates() {
    let twice = ask(json!({"questions": [{
        "question": "Q?",
        "options": ["Yes", "Y\u{200b}es"]
    }]}))
    .unwrap_err();
    assert!(twice.contains("unique"), "{twice}");
    let object = ask(json!({"questions": [{
        "question": "Q?",
        "options": ["Keep", {"label": "Ke\u{2066}ep"}]
    }]}))
    .unwrap_err();
    assert!(object.contains("unique"), "{object}");
}

#[test]
fn ask_user_spec_names_its_bounds() {
    let spec = specs(&[ToolType::AskUserQuestion])
        .into_iter()
        .find(|spec| spec.name == "ask_user")
        .unwrap();
    assert_eq!(spec.parameters["required"], json!(["questions"]));
    let questions = &spec.parameters["properties"]["questions"];
    assert_eq!(questions["minItems"], 1);
    assert_eq!(questions["maxItems"], 4);
    let item = &questions["items"];
    assert_eq!(item["required"], json!(["question", "options"]));
    assert_eq!(item["properties"]["options"]["minItems"], 2);
    assert_eq!(item["properties"]["options"]["maxItems"], 6);
    // An empty supported_tools list does not offer it: the card needs a
    // terminal that says it can show one.
    assert!(!specs(&[]).iter().any(|spec| spec.name == "ask_user"));
}

#[test]
fn block_mode_with_control_bytes_is_repaired_not_sent() {
    // A block paste is drawn as plain text on the approval card, so a control
    // byte in it would be sent without the user seeing it.
    for input in [
        "a\u{1b}[2Jb",
        "stop\u{3}",
        "one\rtwo",
        "del\u{7f}",
        "c1\u{9b}31m",
    ] {
        let arguments = serde_json::json!({"command_id": "c", "input": input, "mode": "block"});
        let error = send(&arguments.to_string()).unwrap_err();
        assert!(
            error.contains("block mode is for pasting plain text"),
            "{input:?}: {error}"
        );
        assert!(error.contains("raw mode"), "{input:?}: {error}");
    }
    let plain = write(r#"{"command_id":"c","input":"a\n\tb","mode":"block"}"#);
    assert_eq!(plain.input, b"a\n\tb");
    assert_eq!(mode_of(&plain), Some(mode::Mode::Block(())));
}

// ---------------------------------------------------------------------------
// Task 10a
// ---------------------------------------------------------------------------

#[test]
fn input_is_at_most_1024_bytes_after_decoding() {
    assert_eq!(MAX_INPUT_BYTES, 1024);
    // Block mode counts the text; raw mode the decoded bytes.
    let fits = "a\n".repeat(512);
    assert_eq!(
        write(&json!({"command_id": "c", "input": fits, "mode": "block"}).to_string())
            .input
            .len(),
        1024
    );
    let over = format!("{fits}a");
    let error =
        send(&json!({"command_id": "c", "input": over, "mode": "block"}).to_string()).unwrap_err();
    assert!(
        error.contains("1025 bytes") && error.contains("1024"),
        "{error}"
    );
    // The description says so.
    let spec = send_input_spec().0;
    assert!(spec.contains("At most 1024 bytes"), "{spec}");
    assert!(!spec.contains("4096"), "{spec}");
}

#[test]
fn line_mode_with_a_line_break_inside_is_repaired_not_sent() {
    for input in ["one\ntwo", "one\r\ntwo\n", "one\rtwo", "\nhello"] {
        let error = send(&json!({"command_id": "c", "input": input}).to_string()).unwrap_err();
        assert!(error.contains("line break"), "{input:?}: {error}");
        assert!(error.contains("block mode"), "{input:?}: {error}");
        assert!(error.contains("separate calls"), "{input:?}: {error}");
    }
    // One trailing break is still dropped, and block mode takes the lines.
    assert_eq!(
        write(r#"{"command_id":"c","input":"hello\n"}"#).input,
        b"hello\r"
    );
    assert_eq!(
        write(r#"{"command_id":"c","input":"one\ntwo","mode":"block"}"#).input,
        b"one\ntwo"
    );
}

#[test]
fn create_plan_needs_a_title_and_edit_plan_a_search_with_text() {
    for title in ["", "   "] {
        let error = plan("create_plan", json!({"title": title, "content": "body"})).unwrap_err();
        assert!(error.contains("title"), "{title:?}: {error}");
    }
    let error = plan("create_plan", json!({"content": "body"})).unwrap_err();
    assert!(error.contains("title"), "{error}");
    for search in [" ", "\n\t "] {
        let error = plan(
            "edit_plan",
            json!({"document_id": PLAN_ID, "search": search, "replace": "b"}),
        )
        .unwrap_err();
        assert!(error.contains("search is empty"), "{search:?}: {error}");
    }
}

#[test]
fn the_created_plan_result_says_to_read_before_editing() {
    use warp_multi_agent_api::{create_documents_result, CreateDocumentsResult, DocumentContent};
    let text = render_result(&message::ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: Some(HistoryResult::CreateDocuments(CreateDocumentsResult {
            result: Some(create_documents_result::Result::Success(
                create_documents_result::Success {
                    created_documents: vec![DocumentContent {
                        document_id: PLAN_ID.into(),
                        ..Default::default()
                    }],
                },
            )),
        })),
    });
    assert!(text.contains(PLAN_ID), "{text}");
    assert!(text.contains("may reformat"), "{text}");
    assert!(text.contains("read_plan before edit_plan"), "{text}");
}
