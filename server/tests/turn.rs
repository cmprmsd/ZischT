use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request as HttpRequest, StatusCode};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use futures::StreamExt;
use prost::Message as _;
use tower::ServiceExt;
use warp_local_server::config::Config;
use warp_local_server::http::{router, AppState};
use warp_local_server::provider::{
    ChatRequest, Provider, ProviderError, ProviderEvent, ProviderStream, Providers, ToolCallRequest,
};
use warp_multi_agent_api::client_action::Action;
use warp_multi_agent_api::message::tool_call::{RunShellCommand, Tool};
use warp_multi_agent_api::message::{self, ToolCall};
use warp_multi_agent_api::request::input::user_inputs::{user_input, UserInput};
use warp_multi_agent_api::request::input::{
    tool_call_result, ToolCallResult, Type, UserInputs, UserQuery,
};
use warp_multi_agent_api::request::{Input, Metadata, Settings, TaskContext};
use warp_multi_agent_api::response_event::{stream_finished, Type as EventType};
use warp_multi_agent_api::run_shell_command_result;
use warp_multi_agent_api::{
    ClientAction, Message, Request, ResponseEvent, RunShellCommandResult, ShellCommandFinished,
    Task, ToolType,
};

fn app_with(provider: Option<Arc<dyn Provider>>) -> Router {
    let text = "default_model = \"local/m\"\n[[providers]]\nname = \"local\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n";
    let config = Config::from_toml(text).unwrap();
    let mut providers = Providers::from_config(&config);
    if let Some(provider) = provider {
        providers.insert("local", provider);
    }
    router(AppState {
        config: Arc::new(config),
        providers: Arc::new(providers),
    })
}

fn app() -> Router {
    app_with(None)
}

/// Posts raw bytes and returns the status and the decoded events of the body.
async fn post_events(
    router: &Router,
    path: &str,
    body: Vec<u8>,
) -> (StatusCode, Option<String>, Vec<ResponseEvent>) {
    let request = HttpRequest::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/x-protobuf")
        .body(Body::from(body))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_owned());
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let events = if status == StatusCode::OK {
        text.split_terminator("\n\n")
            .map(|frame| {
                let data = frame
                    .strip_prefix("data: ")
                    .expect("frame starts with data:");
                assert!(!data.contains('\n'), "one data line per event");
                ResponseEvent::decode(URL_SAFE.decode(data).unwrap().as_slice()).unwrap()
            })
            .collect()
    } else {
        Vec::new()
    };
    (status, content_type, events)
}

async fn post_agent_to(router: &Router, path: &str, request: Request) -> Vec<ResponseEvent> {
    let (status, content_type, events) = post_events(router, path, request.encode_to_vec()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("text/event-stream"));
    events
}

async fn post_agent(router: &Router, request: Request) -> Vec<ResponseEvent> {
    post_agent_to(router, "/ai/multi-agent", request).await
}

fn request_with(
    inputs: Vec<user_input::Input>,
    tasks: Vec<Task>,
    conversation_id: &str,
) -> Request {
    Request {
        task_context: Some(TaskContext { tasks }),
        input: Some(Input {
            context: None,
            r#type: Some(Type::UserInputs(UserInputs {
                inputs: inputs
                    .into_iter()
                    .map(|input| UserInput { input: Some(input) })
                    .collect(),
            })),
        }),
        metadata: Some(Metadata {
            conversation_id: conversation_id.to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn user_query(text: &str) -> user_input::Input {
    user_input::Input::UserQuery(UserQuery {
        query: text.to_owned(),
        ..Default::default()
    })
}

fn actions(events: &[ResponseEvent]) -> Vec<&Action> {
    events
        .iter()
        .filter_map(|event| match &event.r#type {
            Some(EventType::ClientActions(batch)) => Some(batch.actions.iter()),
            _ => None,
        })
        .flatten()
        .filter_map(|action: &ClientAction| action.action.as_ref())
        .collect()
}

fn added_messages(events: &[ResponseEvent]) -> Vec<&Message> {
    actions(events)
        .into_iter()
        .filter_map(|action| match action {
            Action::AddMessagesToTask(add) => Some(add.messages.iter()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn tool_calls(events: &[ResponseEvent]) -> Vec<&ToolCall> {
    added_messages(events)
        .into_iter()
        .filter_map(|m| match &m.message {
            Some(message::Message::ToolCall(call)) => Some(call),
            _ => None,
        })
        .collect()
}

/// All agent text in the response: first chunks and appended deltas, in order.
fn streamed_text(events: &[ResponseEvent]) -> String {
    let mut text = String::new();
    for action in actions(events) {
        let message = match action {
            Action::AddMessagesToTask(add) => add.messages.iter().collect::<Vec<_>>(),
            Action::AppendToMessageContent(append) => append.message.iter().collect(),
            _ => Vec::new(),
        };
        for m in message {
            if let Some(message::Message::AgentOutput(output)) = &m.message {
                text.push_str(&output.text);
            }
        }
    }
    text
}

fn is_done(event: &ResponseEvent) -> bool {
    matches!(
        &event.r#type,
        Some(EventType::Finished(finished)) if matches!(finished.reason, Some(stream_finished::Reason::Done(_)))
    )
}

#[tokio::test]
async fn first_request_creates_the_task_and_streams_text() {
    let events = post_agent(&app(), request_with(vec![user_query("hi")], vec![], "")).await;

    let Some(EventType::Init(init)) = &events[0].r#type else {
        panic!("first event is not init: {:?}", events[0])
    };
    assert!(!init.conversation_id.is_empty());
    assert!(!init.request_id.is_empty());
    assert!(init.run_id.is_empty());

    let all = actions(&events);
    let task_id = all
        .iter()
        .find_map(|a| match a {
            Action::CreateTask(create) => create.task.as_ref().map(|t| t.id.clone()),
            _ => None,
        })
        .expect("create_task");
    assert!(!task_id.is_empty());

    let text_message = added_messages(&events)
        .into_iter()
        .find(|m| matches!(m.message, Some(message::Message::AgentOutput(_))))
        .expect("text message");
    let Some(message::Message::AgentOutput(output)) = &text_message.message else {
        unreachable!()
    };
    assert_eq!(output.text, "Scripted ");
    let append = all
        .iter()
        .find_map(|a| match a {
            Action::AppendToMessageContent(append) => Some(append),
            _ => None,
        })
        .expect("append_to_message_content");
    assert_eq!(append.task_id, task_id);
    let appended = append.message.as_ref().unwrap();
    assert_eq!(appended.id, text_message.id);
    let Some(message::Message::AgentOutput(delta)) = &appended.message else {
        panic!("append is not text")
    };
    assert_eq!(delta.text, "reply.");
    assert_eq!(
        append.mask.as_ref().unwrap().paths,
        vec!["agent_output.text".to_owned()]
    );

    let calls = tool_calls(&events);
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].tool_call_id.is_empty());
    let Some(Tool::RunShellCommand(run)) = &calls[0].tool else {
        panic!("not run_shell_command")
    };
    assert_eq!(run.command, "echo warp-local-proof");
    assert!(run.is_read_only);
    assert!(!run.is_risky);

    // Each step is its own client_actions event and the stream ends with done.
    let batches = events
        .iter()
        .filter(|e| matches!(e.r#type, Some(EventType::ClientActions(_))))
        .count();
    assert_eq!(
        batches, 5,
        "create_task, input echo, first text, append, tool call"
    );
    assert!(is_done(events.last().unwrap()));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.r#type, Some(EventType::Finished(_))))
            .count(),
        1
    );
}

#[tokio::test]
async fn every_message_carries_id_task_request_and_timestamp() {
    let events = post_agent(&app(), request_with(vec![user_query("hi")], vec![], "")).await;
    let Some(EventType::Init(init)) = &events[0].r#type else {
        panic!("no init")
    };
    let messages = added_messages(&events);
    assert!(messages.len() >= 2);
    let mut ids = std::collections::HashSet::new();
    for m in messages {
        assert!(!m.id.is_empty(), "{m:?}");
        assert!(ids.insert(m.id.clone()), "message ids are unique");
        assert!(!m.task_id.is_empty(), "{m:?}");
        assert_eq!(m.request_id, init.request_id);
        assert!(m.timestamp.is_some(), "{m:?}");
    }
}

#[tokio::test]
async fn later_request_does_not_create_a_task() {
    let task = Task {
        id: "T".to_owned(),
        ..Default::default()
    };
    let events = post_agent(
        &app(),
        request_with(vec![user_query("again")], vec![task], "C"),
    )
    .await;
    let Some(EventType::Init(init)) = &events[0].r#type else {
        panic!("no init")
    };
    assert_eq!(init.conversation_id, "C");
    let all = actions(&events);
    assert!(!all.is_empty());
    for action in all {
        match action {
            Action::CreateTask(_) => panic!("create_task on a later request"),
            Action::AddMessagesToTask(add) => {
                assert_eq!(add.task_id, "T");
                assert!(add.messages.iter().all(|m| m.task_id == "T"));
            }
            Action::AppendToMessageContent(append) => assert_eq!(append.task_id, "T"),
            other => panic!("unexpected action {other:?}"),
        }
    }
    assert!(is_done(events.last().unwrap()));
}

#[tokio::test]
async fn later_request_uses_the_root_task_among_several() {
    let child = Task {
        id: "child".to_owned(),
        dependencies: Some(warp_multi_agent_api::task::Dependencies {
            parent_task_id: "T".to_owned(),
        }),
        ..Default::default()
    };
    let root = Task {
        id: "T".to_owned(),
        ..Default::default()
    };
    let events = post_agent(
        &app(),
        request_with(vec![user_query("again")], vec![child, root], "C"),
    )
    .await;
    assert!(added_messages(&events).iter().all(|m| m.task_id == "T"));
}

#[tokio::test]
async fn tool_result_request_gets_the_follow_up_text() {
    let result = user_input::Input::ToolCallResult(ToolCallResult {
        tool_call_id: "K".to_owned(),
        result: Some(tool_call_result::Result::RunShellCommand(
            RunShellCommandResult {
                command: "echo warp-local-proof".to_owned(),
                result: Some(run_shell_command_result::Result::CommandFinished(
                    ShellCommandFinished {
                        output: "warp-local-proof\n".to_owned(),
                        ..Default::default()
                    },
                )),
                ..Default::default()
            },
        )),
    });
    let call = Message {
        id: "m1".to_owned(),
        task_id: "T".to_owned(),
        message: Some(message::Message::ToolCall(ToolCall {
            tool_call_id: "K".to_owned(),
            tool: Some(Tool::RunShellCommand(RunShellCommand {
                command: "echo warp-local-proof".to_owned(),
                ..Default::default()
            })),
        })),
        ..Default::default()
    };
    let task = Task {
        id: "T".to_owned(),
        messages: vec![call],
        ..Default::default()
    };
    let events = post_agent(&app(), request_with(vec![result], vec![task], "C")).await;
    assert!(
        streamed_text(&events).contains("warp-local-proof"),
        "{}",
        streamed_text(&events)
    );
    assert!(tool_calls(&events).is_empty());
    assert!(is_done(events.last().unwrap()));
}

#[tokio::test]
async fn passive_suggestions_get_init_and_done_only() {
    let request = Request {
        input: Some(Input {
            context: None,
            r#type: Some(Type::GeneratePassiveSuggestions(Default::default())),
        }),
        ..Default::default()
    };
    let events = post_agent_to(&app(), "/ai/passive-suggestions", request).await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(matches!(&events[0].r#type, Some(EventType::Init(init)) if init.run_id.is_empty()));
    assert!(is_done(&events[1]));
}

/// Position of the first event that satisfies `test`.
fn position(events: &[ResponseEvent], test: impl Fn(&Action) -> bool) -> Option<usize> {
    events.iter().position(|event| match &event.r#type {
        Some(EventType::ClientActions(batch)) => batch
            .actions
            .iter()
            .filter_map(|a| a.action.as_ref())
            .any(&test),
        _ => false,
    })
}

fn adds(action: &Action, test: impl Fn(&message::Message) -> bool) -> bool {
    matches!(action, Action::AddMessagesToTask(add)
        if add.messages.iter().any(|m| m.message.as_ref().is_some_and(&test)))
}

#[tokio::test]
async fn inputs_are_echoed_before_model_output() {
    let events = post_agent(&app(), request_with(vec![user_query("hi")], vec![], "")).await;
    let create = position(&events, |a| matches!(a, Action::CreateTask(_))).expect("create_task");
    let echo = position(&events, |a| {
        adds(
            a,
            |m| matches!(m, message::Message::UserQuery(q) if q.query == "hi"),
        )
    })
    .expect("user query echo");
    let output = position(&events, |a| {
        adds(a, |m| matches!(m, message::Message::AgentOutput(_)))
    })
    .expect("agent output");
    assert!(create < echo && echo < output, "{create} {echo} {output}");

    let result = user_input::Input::ToolCallResult(ToolCallResult {
        tool_call_id: "K".to_owned(),
        result: Some(tool_call_result::Result::RunShellCommand(
            RunShellCommandResult::default(),
        )),
    });
    let task = Task {
        id: "T".to_owned(),
        ..Default::default()
    };
    let events = post_agent(&app(), request_with(vec![result], vec![task], "C")).await;
    let echo = position(&events, |a| {
        adds(
            a,
            |m| matches!(m, message::Message::ToolCallResult(r) if r.tool_call_id == "K"),
        )
    })
    .expect("tool result echo");
    let output = position(&events, |a| {
        adds(a, |m| matches!(m, message::Message::AgentOutput(_)))
    })
    .expect("agent output");
    assert!(echo < output, "{echo} {output}");
}

#[tokio::test]
async fn unsupported_input_finishes_with_a_message() {
    let request = Request {
        input: Some(Input {
            context: None,
            r#type: Some(Type::InitProjectRules(Default::default())),
        }),
        ..Default::default()
    };
    let events = post_agent(&app(), request).await;
    assert!(matches!(events[0].r#type, Some(EventType::Init(_))));
    assert!(added_messages(&events).is_empty());
    let Some(EventType::Finished(finished)) = &events.last().unwrap().r#type else {
        panic!("no finished")
    };
    let Some(stream_finished::Reason::InternalError(error)) = &finished.reason else {
        panic!("{finished:?}")
    };
    assert_eq!(
        error.message,
        "This build's server does not support \"init_project_rules\" yet."
    );
}

#[tokio::test]
async fn undecodable_body_is_400() {
    let (status, _, _) = post_events(&app(), "/ai/multi-agent", vec![0xff, 0xff, 0xff, 0xff]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = post_events(
        &app(),
        "/ai/passive-suggestions",
        vec![0xff, 0xff, 0xff, 0xff],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn doubled_slash_agent_path_is_served() {
    let request = request_with(vec![user_query("hi")], vec![], "");
    let events = post_agent_to(&app(), "//ai/multi-agent", request).await;
    assert!(is_done(events.last().unwrap()));
}

/// Sets its flag when the stream it handed out is dropped.
struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Streams one text chunk, then never finishes.
struct Hanging(Arc<AtomicBool>);

#[async_trait::async_trait]
impl Provider for Hanging {
    async fn stream(&self, _request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        let flag = DropFlag(Arc::clone(&self.0));
        let first = futures::stream::iter(vec![Ok(ProviderEvent::TextDelta("partial".to_owned()))]);
        let rest = futures::stream::pending().map(move |item| {
            let _keep = &flag;
            item
        });
        Ok(first.chain(rest).boxed())
    }
}

#[tokio::test]
async fn dropping_the_response_stops_the_turn() {
    let dropped = Arc::new(AtomicBool::new(false));
    let app = app_with(Some(Arc::new(Hanging(Arc::clone(&dropped)))));
    let request = HttpRequest::builder()
        .method("POST")
        .uri("/ai/multi-agent")
        .body(Body::from(
            request_with(vec![user_query("hi")], vec![], "").encode_to_vec(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let mut body = response.into_body().into_data_stream();
    assert!(body.next().await.is_some(), "init arrives");
    drop(body);
    tokio::time::timeout(Duration::from_secs(1), async {
        while !dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the provider stream is dropped within a second");
}

/// Answers every request with fixed events and records the requests.
struct Recording {
    events: Vec<ProviderEvent>,
    seen: Arc<Mutex<Vec<ChatRequest>>>,
}

#[async_trait::async_trait]
impl Provider for Recording {
    async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        self.seen.lock().unwrap().push(request);
        Ok(futures::stream::iter(self.events.clone().into_iter().map(Ok)).boxed())
    }
}

fn recording(events: Vec<ProviderEvent>) -> (Router, Arc<Mutex<Vec<ChatRequest>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = Recording {
        events,
        seen: Arc::clone(&seen),
    };
    (app_with(Some(Arc::new(provider))), seen)
}

fn provider_call(name: &str, arguments: &str) -> ProviderEvent {
    ProviderEvent::ToolCall(ToolCallRequest {
        id: "call_1".to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_owned(),
    })
}

#[tokio::test]
async fn supported_tools_are_offered_and_calls_reach_the_terminal() {
    let (app, seen) = recording(vec![provider_call("grep", r#"{"queries":["fn main"]}"#)]);
    let mut request = request_with(vec![user_query("find main")], vec![], "");
    request.settings = Some(Settings {
        supported_tools: vec![ToolType::Grep as i32, ToolType::RunShellCommand as i32],
        ..Default::default()
    });
    let events = post_agent(&app, request).await;

    let seen = seen.lock().unwrap();
    let names: Vec<&str> = seen[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(names, vec!["run_shell_command", "grep"]);
    let calls = tool_calls(&events);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_call_id, "call_1");
    let Some(Tool::Grep(grep)) = &calls[0].tool else {
        panic!("{:?}", calls[0])
    };
    assert_eq!(grep.queries, vec!["fn main"]);
    assert_eq!(grep.path, ".");
    assert!(is_done(events.last().unwrap()));
}

#[tokio::test]
async fn an_unusable_tool_call_finishes_with_an_internal_error() {
    let (app, _) = recording(vec![
        ProviderEvent::TextDelta("Looking.".to_owned()),
        provider_call("grep", "{not json"),
    ]);
    let events = post_agent(&app, request_with(vec![user_query("q")], vec![], "")).await;
    assert_eq!(streamed_text(&events), "Looking.");
    assert!(tool_calls(&events).is_empty());
    let Some(EventType::Finished(finished)) = &events.last().unwrap().r#type else {
        panic!("no finished")
    };
    let Some(stream_finished::Reason::InternalError(error)) = &finished.reason else {
        panic!("{finished:?}")
    };
    assert!(
        error.message.contains("Arguments were not valid JSON"),
        "{}",
        error.message
    );
}
