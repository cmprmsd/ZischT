//! The one log test that needs a debug-level subscriber of its own.
//!
//! tracing caches per callsite whether any subscriber wants it. In a test
//! binary with many tests, other threads set and drop subscribers while this
//! test runs, and a cache rebuild racing with its registration can leave the
//! debug callsite cached as off: the line is then never written and the test
//! fails now and then. Alone in its own test binary (cargo runs each file in
//! tests/ as a separate process), it has no such neighbours.

use std::sync::{Arc, Mutex};

use axum::body::{to_bytes, Body};
use axum::http::{header, Request as HttpRequest, StatusCode};
use axum::Router;
use prost::Message as _;
use tower::ServiceExt;
use warp_multi_agent_api::message;
use warp_multi_agent_api::request::input::user_inputs::{user_input, UserInput};
use warp_multi_agent_api::request::input::{tool_call_result, ToolCallResult, Type, UserInputs};
use warp_multi_agent_api::request::{Input, Metadata, TaskContext};
use warp_multi_agent_api::{Message, Request, RunShellCommandResult, Task};
use zischt_server::config::Config;
use zischt_server::drive::DriveStore;
use zischt_server::http::{router, AppState};
use zischt_server::provider::Providers;

fn app() -> Router {
    let config = Config::from_toml(
        r#"
default_model = "local/m"
[helpers]
enabled = false
[[providers]]
name = "local"
kind = "scripted"
[[providers.models]]
id = "m"
"#,
    )
    .unwrap();
    let providers = Providers::from_config(&config);
    router(AppState {
        config: Arc::new(config),
        providers: Arc::new(providers),
        drive: DriveStore::open_in_memory().unwrap(),
        capture: None,
        hub: zischt_server::drive::hub::Hub::new(),
        helper_slots: zischt_server::helpers::Slots::new(),
    })
}

/// Posts a request to the agent route and checks that it streamed.
async fn post_agent(router: &Router, request: Request) {
    let request = HttpRequest::builder()
        .method("POST")
        .uri("/ai/multi-agent")
        .header(header::CONTENT_TYPE, "application/x-protobuf")
        .body(Body::from(request.encode_to_vec()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    to_bytes(response.into_body(), usize::MAX).await.unwrap();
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

fn history_user(task_id: &str, id: &str, text: &str) -> Message {
    Message {
        id: id.to_owned(),
        task_id: task_id.to_owned(),
        message: Some(message::Message::UserQuery(message::UserQuery {
            query: text.to_owned(),
            ..Default::default()
        })),
        ..Default::default()
    }
}

/// Collects formatted log output.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;
    fn make_writer(&'a self) -> LogBuffer {
        self.clone()
    }
}

#[tokio::test]
async fn a_result_id_cannot_forge_a_debug_line() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    // The only test in this process, so no other thread registers or drops
    // a subscriber while this one is in place (see the file comment).
    // A result for a call the history does not hold, with an id as a
    // provider could make it.
    let result = user_input::Input::ToolCallResult(ToolCallResult {
        tool_call_id: format!("K\nFORGED-LINE {}", "x".repeat(300)),
        result: Some(tool_call_result::Result::RunShellCommand(
            RunShellCommandResult::default(),
        )),
    });
    let task = Task {
        id: "T".to_owned(),
        messages: vec![history_user("T", "u1", "hi")],
        ..Default::default()
    };
    post_agent(&app(), request_with(vec![result], vec![task], "C")).await;
    let log = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    let line = log
        .lines()
        .find(|line| line.contains("answers no open tool call"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(line.contains("K\\nFORGED-LINE"), "{line}");
    assert!(!line.contains(&"x".repeat(101)), "{line}");
    assert!(
        !log.lines().any(|line| line.starts_with("FORGED-LINE")),
        "{log}"
    );
}
