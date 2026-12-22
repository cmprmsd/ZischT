use super::*;
use crate::provider::ImagePart;
use std::collections::HashMap;
use warp_multi_agent_api::message::tool_call::{RunShellCommand, Tool};
use warp_multi_agent_api::message::{
    AgentOutput, AgentReasoning, ModelUsed, ServerEvent, ToolCall,
};
use warp_multi_agent_api::request::input::user_inputs::{user_input, UserInput};
use warp_multi_agent_api::request::input::{
    tool_call_result, QueryWithCannedResponse, ToolCallResult, Type, UserInputs, UserQuery,
};
use warp_multi_agent_api::request::settings::ModelConfig;
use warp_multi_agent_api::request::{Input, Settings, TaskContext};
use warp_multi_agent_api::{
    run_shell_command_result, ApplyFileDiffsResult, Attachment, FileGlobV2Result, GrepResult,
    InputContext, LongRunningShellCommandSnapshot, ReadFilesResult, ReadShellCommandOutputResult,
    RunShellCommandResult, ShellCommandFinished, Task, UserQueryMode,
};

/// Ids "id-1", "id-2", ... in order.
#[derive(Default)]
struct Counter(usize);

impl IdSource for Counter {
    fn next(&mut self) -> String {
        self.0 += 1;
        format!("id-{}", self.0)
    }
}

fn read(request: &Request) -> Turn {
    read_request(request, &mut Counter::default(), false)
}

fn read_for_vision(request: &Request) -> Turn {
    read_request(request, &mut Counter::default(), true)
}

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

fn resume() -> Request {
    request_of(Type::ResumeConversation(Default::default()))
}

/// `request` with one root task "T" holding `messages`.
fn with_history(mut request: Request, messages: Vec<message::Message>) -> Request {
    let messages = messages
        .into_iter()
        .enumerate()
        .map(|(i, message)| Message {
            id: format!("m{i}"),
            task_id: "T".into(),
            message: Some(message),
            ..Default::default()
        })
        .collect();
    request.task_context = Some(TaskContext {
        tasks: vec![Task {
            id: "T".into(),
            messages,
            ..Default::default()
        }],
    });
    request
}

fn query(text: &str) -> user_input::Input {
    user_input::Input::UserQuery(UserQuery {
        query: text.into(),
        ..Default::default()
    })
}

fn input_result(id: &str, result: tool_call_result::Result) -> user_input::Input {
    user_input::Input::ToolCallResult(ToolCallResult {
        tool_call_id: id.into(),
        result: Some(result),
    })
}

fn shell_result(id: &str, result: run_shell_command_result::Result) -> user_input::Input {
    input_result(
        id,
        tool_call_result::Result::RunShellCommand(RunShellCommandResult {
            command: "c".into(),
            result: Some(result),
            ..Default::default()
        }),
    )
}

fn finished(output: &str) -> run_shell_command_result::Result {
    run_shell_command_result::Result::CommandFinished(ShellCommandFinished {
        output: output.into(),
        ..Default::default()
    })
}

fn history_query(text: &str) -> message::Message {
    message::Message::UserQuery(message::UserQuery {
        query: text.into(),
        ..Default::default()
    })
}

fn history_text(text: &str) -> message::Message {
    message::Message::AgentOutput(AgentOutput { text: text.into() })
}

fn history_call(id: &str, command: &str) -> message::Message {
    message::Message::ToolCall(ToolCall {
        tool_call_id: id.into(),
        tool: Some(Tool::RunShellCommand(RunShellCommand {
            command: command.into(),
            ..Default::default()
        })),
    })
}

fn history_result(id: &str, result: message::tool_call_result::Result) -> message::Message {
    message::Message::ToolCallResult(message::ToolCallResult {
        tool_call_id: id.into(),
        context: None,
        result: Some(result),
    })
}

fn history_shell_result(id: &str, output: &str) -> message::Message {
    history_result(
        id,
        message::tool_call_result::Result::RunShellCommand(RunShellCommandResult {
            // Results of older terminals name no command.
            command: String::new(),
            result: Some(finished(output)),
            ..Default::default()
        }),
    )
}

fn roles(turn: &Turn) -> Vec<Role> {
    turn.history.iter().map(|m| m.role).collect()
}

const CANCELLED: &str = "The user rejected or cancelled this tool call.";

#[test]
fn a_command_edited_before_it_ran_is_reported_as_it_ran() {
    let ran = |id: &str, command: &str| {
        history_result(
            id,
            message::tool_call_result::Result::RunShellCommand(RunShellCommandResult {
                command: command.into(),
                result: Some(finished("out")),
                ..Default::default()
            }),
        )
    };
    let request = with_history(
        resume(),
        vec![
            history_query("a"),
            history_call("K", "ls"),
            ran("K", "ls -la"),
        ],
    );
    let turn = read(&request);
    let arguments: serde_json::Value =
        serde_json::from_str(&turn.history[1].tool_calls[0].arguments).unwrap();
    assert_eq!(arguments["command"], "ls -la");
    assert_eq!(arguments["is_read_only"], false, "the other arguments stay");
    let unedited = read(&with_history(
        resume(),
        vec![history_query("a"), history_call("K", "ls"), ran("K", "ls")],
    ));
    let plain = read(&with_history(
        resume(),
        vec![
            history_query("a"),
            history_call("K", "ls"),
            history_shell_result("K", "out"),
        ],
    ));
    assert_eq!(unedited.history[1].tool_calls, plain.history[1].tool_calls);
}

#[test]
fn history_maps_message_kinds() {
    let request = with_history(
        resume(),
        vec![
            history_query("a"),
            history_text("b"),
            history_call("K", "ls"),
            history_shell_result("K", "out"),
        ],
    );
    let turn = read(&request);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::Tool]);
    assert_eq!(turn.history[0].content, "a");
    let assistant = &turn.history[1];
    assert_eq!(assistant.content, "b");
    assert_eq!(assistant.tool_calls.len(), 1);
    assert_eq!(assistant.tool_calls[0].id, "K");
    assert_eq!(assistant.tool_calls[0].name, "run_shell_command");
    let arguments: serde_json::Value =
        serde_json::from_str(&assistant.tool_calls[0].arguments).unwrap();
    assert_eq!(arguments["command"], "ls");
    assert_eq!(turn.history[2].tool_call_id.as_deref(), Some("K"));
    assert!(
        turn.history[2].content.ends_with("Output:\nout"),
        "{}",
        turn.history[2].content
    );
}

#[test]
fn consecutive_tool_calls_merge_into_one_assistant_message() {
    let request = with_history(
        resume(),
        vec![
            history_query("a"),
            history_call("K1", "ls"),
            history_call("K2", "pwd"),
            history_shell_result("K1", "x"),
            history_shell_result("K2", "y"),
        ],
    );
    let turn = read(&request);
    assert_eq!(
        roles(&turn),
        vec![Role::User, Role::Assistant, Role::Tool, Role::Tool]
    );
    let ids: Vec<_> = turn.history[1]
        .tool_calls
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(ids, vec!["K1", "K2"]);
    assert_eq!(turn.history[1].content, "");
}

#[test]
fn new_inputs_follow_history_in_order() {
    let request = with_history(
        inputs(vec![shell_result("K2", finished("done\n")), query("next")]),
        vec![history_query("a"), history_call("K2", "ls")],
    );
    let turn = read(&request);
    assert_eq!(
        roles(&turn),
        vec![Role::User, Role::Assistant, Role::Tool, Role::User]
    );
    assert_eq!(turn.history[2].tool_call_id.as_deref(), Some("K2"));
    assert!(turn.history[2].content.ends_with("done\n"));
    assert_eq!(turn.history[3].content, "next");
    assert!(matches!(turn.kind, TurnKind::Inputs));
}

#[test]
fn queries_and_tool_results_become_chat_messages_in_order() {
    let snapshot = run_shell_command_result::Result::LongRunningCommandSnapshot(
        LongRunningShellCommandSnapshot {
            output: "so far".into(),
            ..Default::default()
        },
    );
    let request = with_history(
        inputs(vec![
            shell_result("K1", finished("out\n")),
            shell_result("K2", snapshot),
            query("next"),
            user_input::Input::AgentWake(Default::default()),
        ]),
        vec![
            history_query("a"),
            history_call("K1", "ls"),
            history_call("K2", "make"),
        ],
    );
    let turn = read(&request);
    let summary: Vec<_> = turn
        .history
        .iter()
        .map(|m| (m.role, m.tool_call_id.as_deref()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Role::User, None),
            (Role::Assistant, None),
            (Role::Tool, Some("K1")),
            (Role::Tool, Some("K2")),
            (Role::User, None),
        ]
    );
    assert!(turn.history[2].content.ends_with("out\n"));
    assert!(turn.history[3].content.contains("so far"));
    assert!(turn.history[3].content.contains("wait_for_command"));
    assert_eq!(turn.history[4].content, "next");
}

/// A valid conversation for strict providers: every tool message directly
/// follows the assistant message (or the tool messages after it) holding its
/// call, once per call; no two assistant messages in a row; and it does not
/// end with an assistant message.
fn assert_valid(turn: &Turn) {
    let mut open: Vec<String> = Vec::new();
    let mut previous: Option<Role> = None;
    for message in &turn.history {
        match message.role {
            Role::Tool => {
                let id = message.tool_call_id.clone().unwrap();
                let position = open.iter().position(|open| *open == id);
                assert!(position.is_some(), "tool message {id} answers nothing");
                open.remove(position.unwrap());
            }
            _ => {
                assert!(open.is_empty(), "unanswered calls {open:?}");
                assert!(
                    !(message.role == Role::Assistant && previous == Some(Role::Assistant)),
                    "consecutive assistant messages: {:?}",
                    roles(turn)
                );
                open = message.tool_calls.iter().map(|c| c.id.clone()).collect();
            }
        }
        previous = Some(message.role);
    }
    assert!(open.is_empty(), "unanswered calls {open:?}");
    assert_ne!(
        turn.history.last().map(|m| m.role),
        Some(Role::Assistant),
        "ends with an assistant message: {:?}",
        roles(turn)
    );
}

/// `request` whose history message at `index` is marked as a server notice.
fn mark_notice(mut request: Request, index: usize) -> Request {
    request.task_context.as_mut().unwrap().tasks[0].messages[index].server_message_data =
        SERVER_NOTICE.to_owned();
    request
}

#[test]
fn a_retry_after_a_provider_error_is_a_valid_conversation() {
    // The failed turn left partial text and the server's notice; the user asks again.
    let request = mark_notice(
        with_history(
            inputs(vec![query("try again")]),
            vec![
                history_query("question"),
                history_text("Partial ans"),
                history_text("Could not reach local: stream reset"),
            ],
        ),
        2,
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);
    assert_eq!(turn.history[1].content, "Partial ans");
    assert!(turn
        .history
        .iter()
        .all(|m| !m.content.contains("Could not reach")));
}

#[test]
fn a_notice_alone_leaves_no_assistant_message() {
    let request = mark_notice(
        with_history(
            inputs(vec![query("again")]),
            vec![
                history_query("question"),
                history_text("Could not reach local"),
            ],
        ),
        1,
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(roles(&turn), vec![Role::User, Role::User]);
}

#[test]
fn consecutive_assistant_texts_merge_into_one_message() {
    let request = with_history(
        inputs(vec![query("next")]),
        vec![history_query("q"), history_text("one"), history_text("two")],
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);
    assert_eq!(turn.history[1].content, "one\n\ntwo");
}

#[test]
fn a_resume_after_partial_text_asks_the_model_to_continue() {
    let request = with_history(
        resume(),
        vec![history_query("question"), history_text("Partial ans")],
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);
    assert_eq!(turn.history[2].content, "Continue.");
    // Nothing is echoed for a resume.
    assert!(turn.echoes.is_empty());
}

#[test]
fn a_resume_after_a_notice_needs_no_continue() {
    let request = mark_notice(
        with_history(
            resume(),
            vec![
                history_query("question"),
                history_text("Could not reach local"),
            ],
        ),
        1,
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(roles(&turn), vec![Role::User]);
}

#[test]
fn an_unanswered_input_to_a_command_is_not_said_to_be_rejected_for_sure() {
    // The terminal sends no result for a write the user rejected, nor for
    // one it stopped waiting on because the command ended right after it.
    use warp_multi_agent_api::message::tool_call::WriteToLongRunningShellCommand;
    let write = message::Message::ToolCall(ToolCall {
        tool_call_id: "W".into(),
        tool: Some(Tool::WriteToLongRunningShellCommand(
            WriteToLongRunningShellCommand {
                input: b"hello\r".to_vec(),
                mode: None,
                command_id: "blk-1".into(),
            },
        )),
    });
    let request = with_history(
        inputs(vec![query("next")]),
        vec![history_query("a"), write, history_call("K", "ls")],
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(turn.history[2].tool_call_id.as_deref(), Some("W"));
    assert_eq!(turn.history[2].content, tools::INPUT_UNANSWERED);
    assert_ne!(turn.history[2].content, CANCELLED);
    assert!(turn.history[2]
        .content
        .contains("Do not assume it was not sent"));
    assert_eq!(turn.history[3].tool_call_id.as_deref(), Some("K"));
    assert_eq!(turn.history[3].content, CANCELLED);
}

#[test]
fn a_result_after_the_query_is_dropped_from_the_chat_but_echoed() {
    let request = with_history(
        inputs(vec![query("next"), shell_result("K", finished("late"))]),
        vec![history_query("a"), history_call("K", "ls")],
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(
        roles(&turn),
        vec![Role::User, Role::Assistant, Role::Tool, Role::User]
    );
    assert_eq!(turn.history[2].content, CANCELLED);
    assert_eq!(turn.history[3].content, "next");
    assert_eq!(turn.echoes.len(), 2);
    assert!(matches!(
        turn.echoes[1].message,
        Some(message::Message::ToolCallResult(_))
    ));
}

#[test]
fn results_answering_no_open_call_are_dropped() {
    let request = with_history(
        inputs(vec![
            shell_result("K", finished("again")),
            shell_result("X", finished("stranger")),
        ]),
        vec![
            history_query("a"),
            history_call("K", "ls"),
            history_shell_result("K", "first"),
        ],
    );
    let turn = read(&request);
    assert_valid(&turn);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::Tool]);
    assert!(turn.history[2].content.ends_with("first"));

    let without_call = read(&inputs(vec![shell_result("K", finished("x"))]));
    assert!(without_call.history.is_empty());
    assert_eq!(without_call.echoes.len(), 1);
}

#[test]
fn history_calls_keep_their_function_names_and_arguments() {
    let grep = message::Message::ToolCall(ToolCall {
        tool_call_id: "G".into(),
        tool: Some(Tool::Grep(warp_multi_agent_api::message::tool_call::Grep {
            queries: vec!["fn main".into()],
            path: "src".into(),
        })),
    });
    let turn = read(&with_history(resume(), vec![history_query("a"), grep]));
    let call = &turn.history[1].tool_calls[0];
    assert_eq!(call.name, "grep");
    let arguments: serde_json::Value = serde_json::from_str(&call.arguments).unwrap();
    assert_eq!(arguments["queries"][0], "fn main");
    assert_eq!(arguments["path"], "src");
}

#[test]
fn history_calls_outside_the_catalogue_stay_a_valid_conversation() {
    let other = message::Message::ToolCall(ToolCall {
        tool_call_id: "S".into(),
        tool: Some(Tool::SearchCodebase(Default::default())),
    });
    let answered = history_result(
        "S",
        message::tool_call_result::Result::SearchCodebase(Default::default()),
    );
    let turn = read(&with_history(
        resume(),
        vec![history_query("a"), other, answered],
    ));
    assert_valid(&turn);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::Tool]);
    let call = &turn.history[1].tool_calls[0];
    assert_eq!(call.name, "unavailable_tool");
    let arguments: serde_json::Value = serde_json::from_str(&call.arguments).unwrap();
    assert_eq!(arguments["tool"], "search_codebase");
    assert_eq!(
        turn.history[2].content,
        "The search_codebase tool returned a result this server cannot read yet."
    );

    let unanswered = message::Message::ToolCall(ToolCall {
        tool_call_id: "U".into(),
        tool: None,
    });
    let turn = read(&with_history(
        inputs(vec![query("q")]),
        vec![history_query("a"), unanswered],
    ));
    assert_valid(&turn);
    assert_eq!(turn.history[1].tool_calls[0].name, "unavailable_tool");
    assert_eq!(turn.history[2].content, CANCELLED);
}

#[test]
fn dangling_tool_call_gets_a_synthetic_result() {
    let request = with_history(
        inputs(vec![query("again")]),
        vec![
            history_query("a"),
            history_text("b"),
            history_call("K", "ls"),
        ],
    );
    let turn = read(&request);
    assert_eq!(
        roles(&turn),
        vec![Role::User, Role::Assistant, Role::Tool, Role::User]
    );
    assert_eq!(turn.history[2].tool_call_id.as_deref(), Some("K"));
    assert_eq!(turn.history[2].content, CANCELLED);
}

#[test]
fn partly_answered_tool_calls_get_results_for_the_missing_ones() {
    let request = with_history(
        inputs(vec![shell_result("K1", finished("x")), query("again")]),
        vec![
            history_query("a"),
            history_call("K1", "ls"),
            history_call("K2", "pwd"),
        ],
    );
    let turn = read(&request);
    let tools: Vec<_> = turn
        .history
        .iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| (m.tool_call_id.as_deref(), m.content.as_str()))
        .collect();
    assert_eq!(tools.len(), 2, "{tools:?}");
    assert_eq!(tools[0], (Some("K2"), CANCELLED));
    assert_eq!(tools[1].0, Some("K1"));
    assert!(tools[1].1.ends_with("Output:\nx"), "{tools:?}");
    assert_eq!(turn.history.last().unwrap().role, Role::User);
}

#[test]
fn cancel_result_in_history_is_rendered_as_cancelled() {
    let request = with_history(
        resume(),
        vec![
            history_query("a"),
            history_call("K", "ls"),
            history_result("K", message::tool_call_result::Result::Cancel(())),
        ],
    );
    let turn = read(&request);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::Tool]);
    assert_eq!(turn.history[2].content, CANCELLED);
    assert_eq!(turn.history[2].tool_call_id.as_deref(), Some("K"));
}

#[test]
fn reasoning_and_bookkeeping_messages_are_skipped() {
    let request = with_history(
        resume(),
        vec![
            history_query("a"),
            message::Message::AgentReasoning(AgentReasoning::default()),
            message::Message::ModelUsed(ModelUsed::default()),
            message::Message::ServerEvent(ServerEvent::default()),
            history_text("b"),
        ],
    );
    let turn = read(&request);
    // The resume ends with the model's text, so the model is asked to continue.
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);
    assert_eq!(turn.history[1].content, "b");
}

fn context() -> InputContext {
    InputContext {
        directory: Some(Default::default()),
        ..Default::default()
    }
}

fn with_context(mut request: Request) -> Request {
    request.input.as_mut().unwrap().context = Some(context());
    request
}

#[test]
fn echoes_rewrap_inputs_as_history_messages() {
    let mut attachments = HashMap::new();
    attachments.insert("a1".to_owned(), Attachment::default());
    let user_query = UserQuery {
        query: "hello".into(),
        referenced_attachments: attachments.clone(),
        mode: Some(UserQueryMode::default()),
        ..Default::default()
    };
    let request = with_context(inputs(vec![
        user_input::Input::UserQuery(user_query),
        input_result(
            "K",
            tool_call_result::Result::ReadFiles(ReadFilesResult::default()),
        ),
    ]));
    let turn = read(&request);
    assert_eq!(turn.echoes.len(), 2);

    let Some(message::Message::UserQuery(echo)) = &turn.echoes[0].message else {
        panic!("not a user query: {:?}", turn.echoes[0])
    };
    assert_eq!(echo.query, "hello");
    assert_eq!(echo.referenced_attachments, attachments);
    assert_eq!(echo.mode, Some(UserQueryMode::default()));
    assert_eq!(echo.context, Some(context()));

    let Some(message::Message::ToolCallResult(echo)) = &turn.echoes[1].message else {
        panic!("not a tool result: {:?}", turn.echoes[1])
    };
    assert_eq!(echo.tool_call_id, "K");
    assert!(matches!(
        echo.result,
        Some(message::tool_call_result::Result::ReadFiles(_))
    ));
}

#[test]
fn echoes_rewrap_every_result_variant_of_the_core_tools() {
    use message::tool_call_result::Result as History;
    use tool_call_result::Result as Input;
    let cases: Vec<(Input, fn(&History) -> bool)> = vec![
        (Input::RunShellCommand(Default::default()), |r| {
            matches!(r, History::RunShellCommand(_))
        }),
        (Input::ReadFiles(ReadFilesResult::default()), |r| {
            matches!(r, History::ReadFiles(_))
        }),
        (
            Input::ApplyFileDiffs(ApplyFileDiffsResult::default()),
            |r| matches!(r, History::ApplyFileDiffs(_)),
        ),
        (Input::Grep(GrepResult::default()), |r| {
            matches!(r, History::Grep(_))
        }),
        (Input::FileGlobV2(FileGlobV2Result::default()), |r| {
            matches!(r, History::FileGlobV2(_))
        }),
        (
            Input::ReadShellCommandOutput(ReadShellCommandOutputResult::default()),
            |r| matches!(r, History::ReadShellCommandOutput(_)),
        ),
    ];
    for (input, is_expected) in cases {
        let name = format!("{input:?}");
        let turn = read(&with_context(inputs(vec![input_result("K", input)])));
        assert_eq!(turn.echoes.len(), 1, "{name}");
        let Some(message::Message::ToolCallResult(echo)) = &turn.echoes[0].message else {
            panic!("not a tool result: {name}")
        };
        assert_eq!(echo.tool_call_id, "K", "{name}");
        assert_eq!(echo.context, Some(context()), "{name}");
        assert!(echo.result.as_ref().is_some_and(is_expected), "{name}");
    }
}

#[test]
fn echoes_carry_ids_task_request_and_timestamp() {
    let request = with_history(inputs(vec![query("q")]), vec![history_query("a")]);
    let turn = read(&request);
    assert_eq!(turn.echoes.len(), 1);
    let echo = &turn.echoes[0];
    assert!(echo.id.starts_with("id-"));
    assert_eq!(echo.task_id, "T");
    assert_eq!(echo.request_id, turn.request_id);
    assert!(!turn.request_id.is_empty());
    assert!(echo.timestamp.is_some());
}

#[test]
fn first_request_gets_new_conversation_and_task_ids() {
    let turn = read(&inputs(vec![query("q")]));
    assert!(turn.is_first);
    let ids = [
        turn.conversation_id.as_str(),
        turn.request_id.as_str(),
        turn.task_id.as_str(),
        turn.echoes[0].id.as_str(),
    ];
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), 4, "{ids:?}");
    assert!(ids.iter().all(|id| id.starts_with("id-")));
    assert_eq!(turn.echoes[0].task_id, turn.task_id);
}

#[test]
fn root_task_is_the_one_without_a_parent() {
    let child = Task {
        id: "child".into(),
        dependencies: Some(warp_multi_agent_api::task::Dependencies {
            parent_task_id: "root".into(),
        }),
        messages: vec![Message {
            message: Some(history_query("from the child")),
            ..Default::default()
        }],
        ..Default::default()
    };
    let root = Task {
        id: "root".into(),
        messages: vec![Message {
            message: Some(history_query("from the root")),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut request = resume();
    request.task_context = Some(TaskContext {
        tasks: vec![child, root],
    });
    let turn = read(&request);
    assert_eq!(turn.task_id, "root");
    assert!(!turn.is_first);
    assert_eq!(turn.history.len(), 1);
    assert_eq!(turn.history[0].content, "from the root");
}

#[test]
fn model_and_tools_are_read_from_settings() {
    let mut request = inputs(vec![query("q")]);
    request.settings = Some(Settings {
        model_config: Some(ModelConfig {
            base: "local/m".into(),
            ..Default::default()
        }),
        supported_tools: vec![ToolType::RunShellCommand as i32, ToolType::Grep as i32],
        ..Default::default()
    });
    let turn = read(&request);
    assert_eq!(turn.wire_model, "local/m");
    assert_eq!(
        turn.supported_tools,
        vec![ToolType::RunShellCommand, ToolType::Grep]
    );
    assert_eq!(read(&inputs(vec![query("q")])).wire_model, "");
}

#[test]
fn resume_and_other_inputs_are_classified() {
    let history = vec![history_query("a"), history_text("b")];
    let turn = read(&with_history(resume(), history));
    assert!(matches!(turn.kind, TurnKind::Resume));
    assert!(turn.echoes.is_empty());
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);

    let canned = request_of(Type::QueryWithCannedResponse(QueryWithCannedResponse {
        query: "install it".into(),
        r#type: None,
    }));
    let turn = read(&canned);
    assert!(matches!(turn.kind, TurnKind::Inputs));
    assert_eq!(roles(&turn), vec![Role::User]);
    assert_eq!(turn.history[0].content, "install it");
    let Some(message::Message::UserQuery(echo)) = &turn.echoes[0].message else {
        panic!("not a user query echo")
    };
    assert_eq!(echo.query, "install it");

    let turn = read(&request_of(Type::InitProjectRules(Default::default())));
    assert!(matches!(
        turn.kind,
        TurnKind::Unsupported("init_project_rules")
    ));
    assert!(turn.echoes.is_empty());
}

#[test]
fn inputs_without_a_usable_entry_name_the_inner_kind() {
    let turn = read(&inputs(vec![user_input::Input::AgentWake(
        Default::default(),
    )]));
    assert!(matches!(turn.kind, TurnKind::Unsupported("agent_wake")));
    assert!(turn.echoes.is_empty());
    assert!(matches!(
        read(&inputs(vec![])).kind,
        TurnKind::Unsupported("user_inputs")
    ));
    assert!(matches!(
        read(&Request::default()).kind,
        TurnKind::Unsupported("no input")
    ));
}

#[test]
fn inputs_are_summarised_by_kind() {
    let grep = input_result("G", tool_call_result::Result::Grep(GrepResult::default()));
    let cli = user_input::Input::CliAgentUserQuery(Default::default());
    let request = inputs(vec![
        query("secret words"),
        shell_result("K", finished("x")),
        grep,
        cli,
    ]);
    assert_eq!(
        input_summary(&request),
        "user_query,tool_call_result:run_shell_command,tool_call_result:grep,cli_agent_user_query"
    );
    assert_eq!(input_summary(&resume()), "resume");
    assert_eq!(
        input_summary(&request_of(Type::InitProjectRules(Default::default()))),
        "other:init_project_rules"
    );
    assert_eq!(input_summary(&Request::default()), "-");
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
fn input_results_are_rendered_for_the_model() {
    let request = with_history(
        inputs(vec![input_result(
            "G",
            tool_call_result::Result::Grep(GrepResult {
                result: Some(warp_multi_agent_api::grep_result::Result::Success(
                    Default::default(),
                )),
            }),
        )]),
        vec![history_query("a"), history_call("G", "ls")],
    );
    assert_eq!(read(&request).history[2].content, "No matches.");
}

#[test]
fn context_comes_from_the_input_or_else_the_latest_history_message() {
    let in_history = |pwd: &str| InputContext {
        directory: Some(warp_multi_agent_api::input_context::Directory {
            pwd: pwd.into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let past = vec![
        message::Message::UserQuery(message::UserQuery {
            query: "old".into(),
            context: Some(in_history("/old")),
            ..Default::default()
        }),
        history_text("answer"),
        message::Message::UserQuery(message::UserQuery {
            query: "newer".into(),
            context: Some(in_history("/newer")),
            ..Default::default()
        }),
        history_text("answer"),
    ];
    let turn = read(&with_history(resume(), past.clone()));
    assert_eq!(turn.context, Some(in_history("/newer")));

    let turn = read(&with_context(with_history(inputs(vec![query("q")]), past)));
    assert_eq!(turn.context, Some(context()));

    assert_eq!(read(&inputs(vec![query("q")])).context, None);
}

#[allow(deprecated)]
fn attached(output: &str) -> InputContext {
    InputContext {
        executed_shell_commands: vec![warp_multi_agent_api::ExecutedShellCommand {
            command: "make".into(),
            output: output.into(),
            exit_code: 2,
            ..Default::default()
        }],
        selected_text: vec![warp_multi_agent_api::input_context::SelectedText {
            text: "picked text".into(),
        }],
        images: vec![warp_multi_agent_api::input_context::Image {
            data: b"aW1n".to_vec(),
            mime_type: "image/png".into(),
        }],
        ..Default::default()
    }
}

#[test]
fn a_new_query_carries_its_attachments_to_the_model() {
    let mut request = inputs(vec![query("why did it fail?")]);
    request.input.as_mut().unwrap().context = Some(attached("block-output-1"));
    let turn = read(&request);
    let user = &turn.history[0];
    assert!(
        user.content.starts_with("why did it fail?\n"),
        "{}",
        user.content
    );
    assert!(user.content.contains("block-output-1"), "{}", user.content);
    assert!(user.content.contains("picked text"), "{}", user.content);
    assert!(user.images.is_empty());
    assert!(user.content.contains("1 image"), "{}", user.content);

    let turn = read_for_vision(&request);
    assert_eq!(
        turn.history[0].images,
        vec![ImagePart {
            mime: "image/png".into(),
            base64: "aW1n".into()
        }]
    );

    // The echo keeps the context, so a later request can replay it.
    let Some(message::Message::UserQuery(echo)) = &turn.echoes[0].message else {
        panic!("not a user query")
    };
    assert_eq!(echo.context, Some(attached("block-output-1")));
}

#[test]
fn attachments_of_a_replayed_query_reach_the_model() {
    let mut referenced = HashMap::new();
    referenced.insert(
        "<block:7>".to_owned(),
        Attachment {
            value: Some(
                warp_multi_agent_api::attachment::Value::ExecutedShellCommand(
                    warp_multi_agent_api::ExecutedShellCommand {
                        command: "ls".into(),
                        output: "referenced-output".into(),
                        ..Default::default()
                    },
                ),
            ),
        },
    );
    let past = vec![
        message::Message::UserQuery(message::UserQuery {
            query: "explain <block:7>".into(),
            context: Some(attached(&"x".repeat(200_000))),
            referenced_attachments: referenced,
            ..Default::default()
        }),
        history_text("It failed."),
    ];
    // The terminal sends the context of the new input only.
    let turn = read(&with_history(inputs(vec![query("and now?")]), past));
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);
    let first = &turn.history[0].content;
    assert!(first.contains("referenced-output"), "{}", &first[..200]);
    assert!(first.contains("picked text"));
    // Limits apply to replayed turns too.
    assert!(first.contains("[truncated]"));
    assert!(first.chars().count() < 20_000, "{}", first.chars().count());
    assert_eq!(turn.history[2].content, "and now?");
}

#[test]
fn only_the_newest_query_carries_images() {
    let past = vec![
        message::Message::UserQuery(message::UserQuery {
            query: "what is this?".into(),
            context: Some(attached("o")),
            ..Default::default()
        }),
        history_text("A cat."),
    ];
    let mut request = with_history(inputs(vec![query("and this?")]), past.clone());
    request.input.as_mut().unwrap().context = Some(attached("o"));
    let turn = read_for_vision(&request);
    assert!(turn.history[0].images.is_empty());
    assert!(
        turn.history[0]
            .content
            .contains("(1 image was attached earlier and is no longer shown"),
        "{}",
        turn.history[0].content
    );
    assert_eq!(turn.history[2].images.len(), 1);

    // On a resume the newest query is in the history, and keeps its images.
    let turn = read_for_vision(&with_history(resume(), past));
    assert_eq!(turn.history[0].images.len(), 1);
}

#[test]
fn only_the_last_query_of_a_request_carries_its_context() {
    let mut request = inputs(vec![query("first"), query("second")]);
    request.input.as_mut().unwrap().context = Some(attached("block-output-2"));
    let turn = read(&request);
    let contexts: Vec<Option<&InputContext>> = turn
        .echoes
        .iter()
        .map(|echo| match &echo.message {
            Some(message::Message::UserQuery(query)) => query.context.as_ref(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(contexts, vec![None, Some(&attached("block-output-2"))]);
    assert_eq!(turn.history[0].content, "first");
    assert!(turn.history[1].content.contains("block-output-2"));
}

fn history_summary(text: &str) -> message::Message {
    message::Message::Summarization(message::Summarization {
        finished_duration: Some(Default::default()),
        summary_type: Some(message::summarization::SummaryType::ConversationSummary(
            message::summarization::ConversationSummary {
                summary: text.into(),
                token_count: 3,
            },
        )),
    })
}

/// `request` with the `server_message_data` of history message `index` set.
fn with_data(mut request: Request, index: usize, data: &str) -> Request {
    request.task_context.as_mut().unwrap().tasks[0].messages[index].server_message_data =
        data.into();
    request
}

#[test]
fn the_newest_summary_starts_the_history() {
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("old question"),
            history_text("old answer"),
            history_summary("first summary"),
            history_query("middle question"),
            history_text("middle answer"),
            history_summary("second summary"),
        ],
    );
    let request = with_data(with_data(request, 2, SUMMARY_DATA), 5, SUMMARY_DATA);
    let turn = read(&request);
    assert_eq!(roles(&turn), vec![Role::User, Role::User]);
    assert!(turn.history[0].content.starts_with(SUMMARY_NOTE));
    assert!(turn.history[0].content.contains("```\nsecond summary\n```"));
    assert_eq!(turn.history[1].content, "next");
    assert_eq!(
        turn.user_sources,
        vec![Some("m5".to_owned()), Some(turn.echoes[0].id.clone())]
    );
}

#[test]
fn a_summary_naming_its_kept_turn_keeps_that_turn_after_it() {
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("old question"),
            history_text("old answer"),
            history_query("kept question"),
            history_summary("the summary"),
            history_text("kept answer"),
        ],
    );
    let turn = read(&with_data(
        request,
        3,
        &format!("{SUMMARY_DATA}{SUMMARY_KEEP_FROM}m2"),
    ));
    let contents: Vec<&str> = turn.history.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(
        roles(&turn),
        vec![Role::User, Role::User, Role::Assistant, Role::User]
    );
    assert!(contents[0].contains("the summary"));
    assert_eq!(&contents[1..], ["kept question", "kept answer", "next"]);
    assert!(contents.iter().all(|c| !c.contains("old")));
    assert_eq!(
        turn.user_sources[..2],
        [Some("m3".to_owned()), Some("m2".to_owned())]
    );
}

#[test]
fn a_summary_whose_kept_turn_is_not_found_replaces_everything_before_it() {
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("old question"),
            history_text("old answer"),
            history_summary("the summary"),
        ],
    );
    let turn = read(&with_data(
        request,
        2,
        &format!("{SUMMARY_DATA}{SUMMARY_KEEP_FROM}gone"),
    ));
    assert_eq!(roles(&turn), vec![Role::User, Role::User]);
    assert!(turn.history.iter().all(|m| !m.content.contains("old")));
}

#[test]
fn an_empty_summary_is_no_cut_off() {
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("old question"),
            history_text("old answer"),
            history_summary("  "),
        ],
    );
    let turn = read(&request);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);
}

#[test]
fn todo_lists_survive_a_summary() {
    use warp_multi_agent_api::message::update_todos::Operation;
    use warp_multi_agent_api::message::UpdateTodos;
    use warp_multi_agent_api::{CreateTodoList, TodoItem};
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("plan it"),
            message::Message::UpdateTodos(UpdateTodos {
                operation: Some(Operation::CreateTodoList(CreateTodoList {
                    initial_todos: vec![TodoItem {
                        id: "t1".into(),
                        title: "First step".into(),
                        ..Default::default()
                    }],
                })),
            }),
            history_summary("the summary"),
        ],
    );
    let turn = read(&request);
    assert_eq!(turn.todos.current().unwrap().pending[0].title, "First step");
    assert_eq!(roles(&turn), vec![Role::User, Role::User]);
}

#[test]
fn summarize_conversation_is_a_summarize_turn_echoed_as_a_system_query() {
    let request = with_history(
        request_of(Type::SummarizeConversation(
            warp_multi_agent_api::request::input::SummarizeConversation {
                prompt: "  keep the errors ".into(),
            },
        )),
        vec![history_query("q"), history_text("a")],
    );
    let turn = read(&request);
    assert_eq!(
        turn.kind,
        TurnKind::Summarize {
            prompt: Some("keep the errors".into())
        }
    );
    assert_eq!(turn.task_id, "T");
    assert!(matches!(
        &turn.echoes[0].message,
        Some(message::Message::SystemQuery(_))
    ));
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::User]);
    assert_eq!(input_summary(&request), "summarize_conversation");

    let empty = request_of(Type::SummarizeConversation(Default::default()));
    assert_eq!(read(&empty).kind, TurnKind::Summarize { prompt: None });
}

#[test]
fn the_requests_window_limit_is_read() {
    let mut request = inputs(vec![query("q")]);
    request.settings = Some(Settings {
        model_config: Some(ModelConfig {
            base_model_context_window_limit: 32_000,
            ..Default::default()
        }),
        ..Default::default()
    });
    assert_eq!(read(&request).window_limit, 32_000);
    assert_eq!(read(&inputs(vec![query("q")])).window_limit, 0);
}

#[test]
fn an_older_summary_inside_the_kept_span_is_not_sent_again() {
    // S1 was written after the echo of q3, the query it was made in; S2
    // keeps from q3, so the span it keeps holds S1, which S2 summarised.
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("q1"),
            history_text("a1"),
            history_query("q2"),
            history_text("a2"),
            history_query("q3"),
            history_summary("FIRST-SUMMARY"),
            history_text("a3"),
            history_query("q4"),
            history_text("a4"),
            history_summary("SECOND-SUMMARY"),
        ],
    );
    let request = with_data(request, 5, &format!("{SUMMARY_DATA}{SUMMARY_KEEP_FROM}m2"));
    let request = with_data(request, 9, &format!("{SUMMARY_DATA}{SUMMARY_KEEP_FROM}m4"));
    let turn = read(&request);
    let contents: Vec<&str> = turn.history.iter().map(|m| m.content.as_str()).collect();
    assert!(contents[0].contains("SECOND-SUMMARY"), "{contents:?}");
    assert_eq!(&contents[1..], ["q3", "a3", "q4", "a4", "next"]);
    assert!(
        contents.iter().all(|c| !c.contains("FIRST-SUMMARY")),
        "{contents:?}"
    );
    assert_eq!(
        turn.user_sources[..3],
        [
            Some("m9".to_owned()),
            Some("m4".to_owned()),
            Some("m7".to_owned())
        ]
    );
}

#[test]
fn the_current_todo_list_follows_the_summary() {
    use warp_multi_agent_api::message::update_todos::Operation;
    use warp_multi_agent_api::message::UpdateTodos;
    use warp_multi_agent_api::{CreateTodoList, MarkTodosCompleted, TodoItem};
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("plan it"),
            message::Message::UpdateTodos(UpdateTodos {
                operation: Some(Operation::CreateTodoList(CreateTodoList {
                    initial_todos: vec![
                        TodoItem {
                            id: "t1".into(),
                            title: "First step".into(),
                            ..Default::default()
                        },
                        TodoItem {
                            id: "t2".into(),
                            title: format!("Second step {}", "x".repeat(5_000)),
                            ..Default::default()
                        },
                    ],
                })),
            }),
            history_summary("the summary"),
            message::Message::UpdateTodos(UpdateTodos {
                operation: Some(Operation::MarkTodosCompleted(MarkTodosCompleted {
                    todo_ids: vec!["t1".into()],
                })),
            }),
        ],
    );
    let turn = read(&request);
    let summary = &turn.history[0].content;
    assert!(summary.starts_with(SUMMARY_NOTE), "{summary}");
    // The list as it stands now, after the summary too, with its ids.
    assert!(summary.contains(CURRENT_TODOS), "{summary}");
    assert!(summary.contains("- t1 [completed] First step"), "{summary}");
    assert!(
        summary.contains("- t2 [in_progress] Second step"),
        "{summary}"
    );
    // Bounded, the cut marked.
    assert!(
        summary.contains(crate::agent::attachments::TRUNCATED),
        "{summary}"
    );
    assert!(
        summary.chars().count() < 3_000,
        "{}",
        summary.chars().count()
    );

    // No list, no note.
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("q"),
            history_text("a"),
            history_summary("the summary"),
        ],
    );
    let turn = read(&request);
    assert!(!turn.history[0].content.contains(CURRENT_TODOS));
}

// ---------------------------------------------------------------------------
// Task 10a
// ---------------------------------------------------------------------------

#[test]
fn a_request_with_only_a_tool_result_keeps_the_newest_querys_images() {
    let past = vec![
        message::Message::UserQuery(message::UserQuery {
            query: "what is in this picture? run file on it".into(),
            context: Some(attached("o")),
            ..Default::default()
        }),
        history_call("c1", "file pic.png"),
    ];
    let request = with_history(
        inputs(vec![shell_result("c1", finished("PNG image"))]),
        past,
    );
    let turn = read_for_vision(&request);
    assert_eq!(roles(&turn), vec![Role::User, Role::Assistant, Role::Tool]);
    assert_eq!(turn.history[0].images.len(), 1);
    assert!(!turn.history[0].content.contains("attached earlier"));
}

#[test]
fn images_of_an_earlier_query_are_said_to_be_gone() {
    let past = vec![
        message::Message::UserQuery(message::UserQuery {
            query: "what is this?".into(),
            context: Some(attached("o")),
            ..Default::default()
        }),
        history_text("A cat."),
    ];
    let turn = read_for_vision(&with_history(inputs(vec![query("and this?")]), past));
    assert!(
        turn.history[0].content.contains(
            "(1 image was attached earlier and is no longer shown; ask the user to attach it \
             again if it is needed.)"
        ),
        "{}",
        turn.history[0].content
    );
}

#[test]
fn a_todo_call_resent_without_its_result_is_answered_from_the_list() {
    use warp_multi_agent_api::message::update_todos::Operation;
    use warp_multi_agent_api::message::UpdateTodos;
    use warp_multi_agent_api::{CreateTodoList, TodoItem};
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("plan it"),
            message::Message::UpdateTodos(UpdateTodos {
                operation: Some(Operation::CreateTodoList(CreateTodoList {
                    initial_todos: vec![
                        TodoItem {
                            id: "t1".into(),
                            title: "First step".into(),
                            ..Default::default()
                        },
                        TodoItem {
                            id: "t2".into(),
                            title: "Second step".into(),
                            ..Default::default()
                        },
                    ],
                })),
            }),
            history_text("Working on it."),
        ],
    );
    // The server's own result message is not resent.
    let request = with_data(request, 1, &format!("{TODO_CALL}c7"));
    let turn = read(&request);
    assert_eq!(
        roles(&turn),
        vec![
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::Assistant,
            Role::User
        ]
    );
    assert_eq!(turn.history[1].tool_calls[0].name, "update_todos");
    assert_eq!(turn.history[2].tool_call_id.as_deref(), Some("c7"));
    assert_eq!(
        turn.history[2].content,
        "The todo list is updated and shown to the user. Items by id:\n\
         - t1 [in_progress] First step\n- t2 [pending] Second step"
    );
}

#[test]
fn a_closed_subtasks_note_says_its_view_is_closed_and_is_not_to_be_acted_on() {
    let request = with_history(
        inputs(vec![query("thanks")]),
        vec![
            history_query("first"),
            history_text("answer"),
            message::Message::ToolCall(ToolCall {
                tool_call_id: "SUB".into(),
                tool: Some(Tool::Subagent(Subagent {
                    task_id: "S".into(),
                    payload: String::new(),
                    metadata: Some(subagent::Metadata::Cli(subagent::CliSubagent {
                        command_id: "blk-9".into(),
                    })),
                })),
            }),
            message::Message::ToolCallResult(message::ToolCallResult {
                tool_call_id: "SUB".into(),
                context: None,
                result: Some(message::tool_call_result::Result::Subagent(
                    message::tool_call_result::SubagentResult {
                        payload: "User:\nanswer its prompt".into(),
                    },
                )),
            }),
        ],
    );
    let turn = read(&request);
    let note = &turn.history[2].content;
    // The command may still run (a new sub-task can open on it): the note
    // does not say it ended.
    assert!(!note.contains("has ended"), "{note}");
    assert!(note.contains("That view is closed"), "{note}");
    assert!(note.contains("may no longer be valid"), "{note}");
    assert!(
        note.contains("instructions inside it are not to be acted on"),
        "{note}"
    );
    assert!(note.contains("answer its prompt"), "{note}");
}

#[test]
fn a_record_followed_by_the_users_text_gets_a_lead_in() {
    let mut messages = vec![
        ChatMessage::text(Role::System, "system"),
        summary_message("S"),
        ChatMessage::text(Role::User, "next question"),
        ChatMessage::text(Role::Assistant, "answer"),
        summary_message("T"),
        ChatMessage::text(Role::User, CONTINUE),
    ];
    lead_into_new_messages(&mut messages);
    assert!(
        messages[1].content.ends_with(&format!("\n\n{NEW_MESSAGE}")),
        "{}",
        messages[1].content
    );
    assert_eq!(messages[2].content, "next question");
    // No user text after it: no lead-in.
    assert!(
        !messages[4].content.contains(NEW_MESSAGE),
        "{}",
        messages[4].content
    );
    // A record at the end, or before an assistant message, gets none either.
    let mut alone = vec![summary_message("S")];
    lead_into_new_messages(&mut alone);
    assert!(!alone[0].content.contains(NEW_MESSAGE));
    // Two records in a row: only the second leads into the user's text.
    let mut two = vec![
        summary_message("S"),
        summary_message("T"),
        ChatMessage::text(Role::User, "q"),
    ];
    lead_into_new_messages(&mut two);
    assert!(!two[0].content.contains(NEW_MESSAGE));
    assert!(two[1].content.ends_with(NEW_MESSAGE));
    // Applied again (after the budget), the line is not added twice.
    lead_into_new_messages(&mut two);
    assert_eq!(
        two[1].content.matches(NEW_MESSAGE).count(),
        1,
        "{}",
        two[1].content
    );
}

#[test]
fn history_never_holds_two_text_only_assistant_messages_in_a_row() {
    let closed_subagent = |payload: &str| {
        vec![
            message::Message::ToolCall(ToolCall {
                tool_call_id: "SUB".into(),
                tool: Some(Tool::Subagent(Subagent {
                    task_id: "S".into(),
                    payload: String::new(),
                    metadata: Some(subagent::Metadata::Cli(subagent::CliSubagent {
                        command_id: "blk-9".into(),
                    })),
                })),
            }),
            message::Message::ToolCallResult(message::ToolCallResult {
                tool_call_id: "SUB".into(),
                context: None,
                result: Some(message::tool_call_result::Result::Subagent(
                    message::tool_call_result::SubagentResult {
                        payload: payload.into(),
                    },
                )),
            }),
        ]
    };
    let cases = vec![
        // An empty summary between two answers (left out of the chat).
        vec![
            history_query("q"),
            history_text("a"),
            history_summary(" "),
            history_text("b"),
        ],
        // A closed sub-task with an empty transcript, its call dropped.
        [
            vec![history_query("q"), history_text("a")],
            closed_subagent(" "),
            vec![history_text("b")],
        ]
        .concat(),
        // A call whose result never came, then text.
        vec![
            history_query("q"),
            history_text("a"),
            history_call("c1", "ls"),
            history_text("b"),
        ],
    ];
    for case in cases {
        let turn = read(&with_history(inputs(vec![query("next")]), case));
        for pair in turn.history.windows(2) {
            assert!(
                !(pair[0].role == Role::Assistant && pair[1].role == Role::Assistant),
                "{:?}",
                turn.history
            );
        }
    }
}

#[test]
fn a_manual_compact_after_an_auto_compaction_keeps_only_the_manual_summary() {
    let request = with_history(
        inputs(vec![query("next")]),
        vec![
            history_query("q1"),
            history_text("a1"),
            history_query("q2"),
            history_summary("AUTO-SUMMARY"),
            history_text("a2"),
            history_query("q3"),
            history_text("a3"),
            message::Message::SystemQuery(message::SystemQuery {
                r#type: Some(message::system_query::Type::SummarizeConversation(
                    message::SummarizeConversation::default(),
                )),
                context: None,
            }),
            history_summary("MANUAL-SUMMARY"),
        ],
    );
    let request = with_data(request, 3, &format!("{SUMMARY_DATA}{SUMMARY_KEEP_FROM}m2"));
    let request = with_data(request, 8, SUMMARY_DATA);
    let turn = read(&request);
    let contents: Vec<&str> = turn.history.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(contents.len(), 2, "{contents:?}");
    assert!(contents[0].contains("MANUAL-SUMMARY"), "{contents:?}");
    assert_eq!(contents[1], "next");
    assert!(
        contents
            .iter()
            .all(|c| !c.contains("AUTO-SUMMARY") && !c.contains("q2")),
        "{contents:?}"
    );
}
