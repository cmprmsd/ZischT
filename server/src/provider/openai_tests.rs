use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use futures::StreamExt;
use serde_json::{json, Value};

use super::*;
use crate::config::{ModelConfig, ProviderKind};
use crate::provider::{ChatMessage, ToolSpec};

/// What the test server answers with.
#[derive(Clone)]
struct Reply {
    status: u16,
    chunks: Vec<Vec<u8>>,
    /// Keep the connection open without sending anything after the chunks.
    stall: bool,
    /// A `Location` header to send.
    location: Option<String>,
}

#[derive(Clone)]
struct Recorded {
    authorization: Option<String>,
    path: String,
    body: Value,
}

#[derive(Clone)]
struct ServerState {
    reply: Reply,
    recorded: Arc<Mutex<Vec<Recorded>>>,
}

struct TestServer {
    base_url: String,
    recorded: Arc<Mutex<Vec<Recorded>>>,
}

async fn handle(State(state): State<ServerState>, headers: HeaderMap, body: String) -> Response {
    state.recorded.lock().unwrap().push(Recorded {
        authorization: headers
            .get("authorization")
            .map(|v| v.to_str().unwrap().to_owned()),
        path: "/v1/chat/completions".into(),
        body: serde_json::from_str(&body).unwrap(),
    });
    let reply = state.reply;
    let chunks = futures::stream::iter(
        reply
            .chunks
            .into_iter()
            .map(|c| Ok::<_, std::io::Error>(axum::body::Bytes::from(c))),
    );
    let body = if reply.stall {
        Body::from_stream(chunks.chain(futures::stream::pending()))
    } else {
        Body::from_stream(chunks)
    };
    let mut response = Response::builder()
        .status(StatusCode::from_u16(reply.status).unwrap())
        .header("content-type", "text/event-stream");
    if let Some(location) = reply.location {
        response = response.header("location", location);
    }
    response.body(body).unwrap()
}

async fn serve(reply: Reply) -> TestServer {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let state = ServerState {
        reply,
        recorded: recorded.clone(),
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(handle))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    TestServer {
        base_url: format!("http://{addr}/v1"),
        recorded,
    }
}

fn sse(events: &[Value]) -> Vec<u8> {
    let mut out = String::new();
    for event in events {
        out.push_str(&format!("data: {event}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out.into_bytes()
}

fn ok(chunks: Vec<Vec<u8>>) -> Reply {
    Reply {
        status: 200,
        chunks,
        stall: false,
        location: None,
    }
}

fn text_chunk(text: &str) -> Value {
    json!({"choices": [{"index": 0, "delta": {"content": text}}]})
}

fn config(base_url: &str, key: Option<&str>) -> ProviderConfig {
    ProviderConfig {
        name: "melious".into(),
        kind: ProviderKind::OpenAi,
        base_url: base_url.into(),
        api_key: key.map(str::to_owned),
        api_key_env: None,
        models: vec![ModelConfig {
            id: "glm-5.3".into(),
            display_name: None,
            context_window: 1000,
            vision: false,
            max_tokens_field: Default::default(),
            prices: None,
        }],
        idle_timeout: Duration::from_secs(120),
        command: String::new(),
        env: Vec::new(),
        max_processes: 4,
        config_dir: None,
        oauth_token: None,
        session_idle: Duration::ZERO,
    }
}

fn user(text: &str) -> ChatMessage {
    ChatMessage {
        role: Role::User,
        content: text.into(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        images: Vec::new(),
    }
}

fn request() -> ChatRequest {
    ChatRequest {
        model: "glm-5.3".into(),
        messages: vec![user("hi")],
        tools: Vec::new(),
        max_tokens: None,
        continuity: Default::default(),
    }
}

async fn collect(
    provider: &OpenAiProvider,
    request: ChatRequest,
) -> Result<Vec<Result<ProviderEvent, ProviderError>>, ProviderError> {
    Ok(provider.stream(request).await?.collect().await)
}

async fn events(reply: Reply) -> Vec<Result<ProviderEvent, ProviderError>> {
    let server = serve(reply).await;
    let provider = OpenAiProvider::new(&config(&server.base_url, Some("k"))).unwrap();
    collect(&provider, request()).await.unwrap()
}

fn text(s: &str) -> Result<ProviderEvent, ProviderError> {
    Ok(ProviderEvent::TextDelta(s.into()))
}

fn call(id: &str, name: &str, arguments: &str) -> Result<ProviderEvent, ProviderError> {
    Ok(ProviderEvent::ToolCall(ToolCallRequest {
        id: id.into(),
        name: name.into(),
        arguments: arguments.into(),
    }))
}

#[tokio::test]
async fn text_deltas_are_streamed_in_order() {
    let got = events(ok(vec![sse(&[
        text_chunk("Hel"),
        text_chunk("lo"),
        text_chunk(" there"),
    ])]))
    .await;
    assert_eq!(got, vec![text("Hel"), text("lo"), text(" there")]);
}

#[tokio::test]
async fn tool_call_fragments_are_assembled() {
    let chunks = [
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "c0", "type": "function", "function": {"name": "run_shell_command", "arguments": ""}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "function": {"arguments": "{\"command\":"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 1, "id": "c1", "function": {"name": "read_files", "arguments": "{\"files\":"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "function": {"arguments": "\"ls\"}"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 1, "function": {"arguments": "[]}"}}]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ];
    let got = events(ok(vec![sse(&chunks)])).await;
    assert_eq!(
        got,
        vec![
            call("c0", "run_shell_command", "{\"command\":\"ls\"}"),
            call("c1", "read_files", "{\"files\":[]}"),
        ]
    );
}

#[tokio::test]
async fn tool_calls_are_emitted_at_stream_end_without_finish_reason() {
    let chunks = [json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": "c0", "function": {"name": "f", "arguments": "{}"}}]}}]})];
    // No [DONE] and no finish_reason: the body just ends.
    let body = format!("data: {}\n\n", chunks[0]).into_bytes();
    let got = events(ok(vec![body])).await;
    assert_eq!(got, vec![call("c0", "f", "{}")]);
}

#[tokio::test]
async fn a_tool_call_without_an_id_gets_a_generated_one() {
    let chunks = [json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": "", "function": {"name": "f", "arguments": "{}"}}]}}]})];
    let got = events(ok(vec![sse(&chunks)])).await;
    assert_eq!(got.len(), 1);
    match &got[0] {
        Ok(ProviderEvent::ToolCall(call)) => {
            assert!(!call.id.is_empty());
            assert!(uuid::Uuid::parse_str(&call.id).is_ok(), "{}", call.id);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn request_carries_model_messages_tools_and_key() {
    let server = serve(ok(vec![sse(&[text_chunk("x")])])).await;
    let provider = OpenAiProvider::new(&config(
        &format!("{}/", server.base_url),
        Some("secret-key"),
    ))
    .unwrap();
    let request = ChatRequest {
        model: "glm-5.3".into(),
        messages: vec![
            ChatMessage {
                role: Role::System,
                content: "be brief".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                images: Vec::new(),
            },
            user("list files"),
            ChatMessage {
                role: Role::Assistant,
                content: String::new(),
                tool_calls: vec![ToolCallRequest {
                    id: "c0".into(),
                    name: "run_shell_command".into(),
                    arguments: "{\"command\":\"ls\"}".into(),
                }],
                tool_call_id: None,
                images: Vec::new(),
            },
            ChatMessage {
                role: Role::Tool,
                content: "a.txt".into(),
                tool_calls: Vec::new(),
                tool_call_id: Some("c0".into()),
                images: Vec::new(),
            },
        ],
        tools: vec![ToolSpec {
            name: "run_shell_command".into(),
            description: "Runs a command".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }],
        max_tokens: Some(64),
        continuity: Default::default(),
    };
    collect(&provider, request).await.unwrap();

    let recorded = server.recorded.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    let sent = &recorded[0];
    assert_eq!(sent.path, "/v1/chat/completions");
    assert_eq!(sent.authorization.as_deref(), Some("Bearer secret-key"));
    let body = &sent.body;
    assert_eq!(body["model"], "glm-5.3");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 64);
    let messages = body["messages"].as_array().unwrap();
    let roles: Vec<&str> = messages
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool"]);
    assert_eq!(messages[0]["content"], "be brief");
    let tool_call = &messages[2]["tool_calls"][0];
    assert_eq!(tool_call["id"], "c0");
    assert_eq!(tool_call["type"], "function");
    assert_eq!(tool_call["function"]["name"], "run_shell_command");
    assert_eq!(
        tool_call["function"]["arguments"],
        Value::String("{\"command\":\"ls\"}".into())
    );
    assert_eq!(messages[3]["tool_call_id"], "c0");
    assert_eq!(messages[3]["content"], "a.txt");
    assert!(messages[1].get("tool_calls").is_none());
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "run_shell_command");
    assert_eq!(
        body["tools"][0]["function"]["description"],
        "Runs a command"
    );
    assert_eq!(
        body["tools"][0]["function"]["parameters"],
        json!({"type": "object", "properties": {}})
    );
}

#[tokio::test]
async fn no_key_means_no_authorization_header_and_no_tools_means_no_tools_key() {
    let server = serve(ok(vec![sse(&[text_chunk("x")])])).await;
    let provider = OpenAiProvider::new(&config(&server.base_url, None)).unwrap();
    collect(&provider, request()).await.unwrap();
    let recorded = server.recorded.lock().unwrap().clone();
    assert_eq!(recorded[0].authorization, None);
    assert!(recorded[0].body.get("tools").is_none());
}

#[tokio::test]
async fn a_key_from_the_environment_is_sent() {
    std::env::set_var("ZISCHT_TEST_OPENAI_KEY_SET", "env-key");
    let server = serve(ok(vec![sse(&[text_chunk("x")])])).await;
    let mut cfg = config(&server.base_url, None);
    cfg.api_key_env = Some("ZISCHT_TEST_OPENAI_KEY_SET".into());
    let provider = OpenAiProvider::new(&cfg).unwrap();
    collect(&provider, request()).await.unwrap();
    let recorded = server.recorded.lock().unwrap().clone();
    assert_eq!(recorded[0].authorization.as_deref(), Some("Bearer env-key"));
}

#[tokio::test]
async fn a_missing_key_variable_fails_the_request_not_the_constructor() {
    let mut cfg = config("http://127.0.0.1:1/v1", None);
    cfg.api_key_env = Some("ZISCHT_TEST_OPENAI_KEY_UNSET".into());
    let provider = OpenAiProvider::new(&cfg).unwrap();
    match provider.stream(request()).await {
        Err(ProviderError::Server(message)) => {
            assert!(
                message.contains("ZISCHT_TEST_OPENAI_KEY_UNSET"),
                "{message}"
            )
        }
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn debug_output_does_not_contain_the_key() {
    let provider =
        OpenAiProvider::new(&config("http://127.0.0.1:1/v1", Some("secret-key"))).unwrap();
    assert!(!format!("{provider:?}").contains("secret-key"));
}

async fn status_error(status: u16, body: &str) -> ProviderError {
    let server = serve(Reply {
        status,
        chunks: vec![body.as_bytes().to_vec()],
        stall: false,
        location: None,
    })
    .await;
    let provider = OpenAiProvider::new(&config(&server.base_url, Some("k"))).unwrap();
    match provider.stream(request()).await {
        Err(error) => error,
        Ok(_) => panic!("status {status} should fail"),
    }
}

fn status(status: u16, message: &str) -> ProviderError {
    ProviderError::Status {
        status,
        message: message.to_owned(),
    }
}

#[tokio::test]
async fn statuses_map_to_errors() {
    assert_eq!(status_error(401, "no").await, ProviderError::InvalidApiKey);
    // A 403 is not necessarily a bad key, so the provider's words are kept.
    assert_eq!(
        status_error(403, "model not enabled for this key").await,
        status(403, "403 Forbidden: model not enabled for this key")
    );
    assert_eq!(
        status_error(429, "slow down").await,
        status(429, "429 Too Many Requests: slow down")
    );
    assert_eq!(
        status_error(500, "boom").await,
        status(500, "500 Internal Server Error: boom")
    );
    assert_eq!(
        status_error(
            400,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#
        )
        .await,
        ProviderError::ContextWindowExceeded
    );
    assert_eq!(
        status_error(404, "model not found").await,
        status(404, "404 Not Found: model not found")
    );
}

#[tokio::test]
async fn other_status_bodies_are_cut_to_300_characters() {
    let body = "é".repeat(500);
    for code in [418, 429, 503] {
        match status_error(code, &body).await {
            ProviderError::Status { status, message } => {
                assert_eq!(status, code);
                let (line, rest) = message.split_once(": ").unwrap();
                assert!(line.starts_with(&code.to_string()), "{line}");
                assert_eq!(rest.chars().count(), 300);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_400_without_context_words_is_a_status_error() {
    assert!(matches!(
        status_error(400, "bad temperature").await,
        ProviderError::Status { status: 400, message } if message == "400 Bad Request: bad temperature"
    ));
}

#[tokio::test]
async fn connection_refused_is_unavailable() {
    // Bind and drop a listener to get a port nothing listens on.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let provider = OpenAiProvider::new(&config(
        &format!("http://127.0.0.1:{port}/v1-URL-MARKER"),
        Some("sk-KEY-MARKER"),
    ))
    .unwrap();
    let message = match provider.stream(request()).await {
        Err(ProviderError::Unavailable(message)) => message,
        other => panic!("{:?}", other.map(|_| ())),
    };
    // Why, not only "error sending request".
    assert!(message.to_lowercase().contains("refused"), "{message}");
    assert!(message.chars().count() <= 200, "{message}");
    for marker in ["URL-MARKER", "KEY-MARKER", "/v1"] {
        assert!(!message.contains(marker), "{marker} in {message}");
    }
}

#[tokio::test]
async fn error_object_in_stream_is_reported() {
    let body = format!(
        "data: {}\n\ndata: {}\n\n",
        text_chunk("partial"),
        json!({"error": {"message": "upstream exploded", "code": 500}})
    );
    let got = events(ok(vec![body.into_bytes()])).await;
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], text("partial"));
    assert!(matches!(&got[1], Err(ProviderError::Other(m)) if m.contains("upstream exploded")));
}

#[tokio::test]
async fn ignores_reasoning_and_usage_chunks() {
    let got = events(ok(vec![sse(&[
        json!({"choices": [{"delta": {"reasoning_content": "thinking..."}}]}),
        json!({"choices": [{"delta": {"role": "assistant", "content": "answer", "unknown": 1}}], "extra": true}),
        json!({"choices": [], "usage": {"total_tokens": 3}}),
    ])]))
    .await;
    assert_eq!(got, vec![text("answer")]);
}

#[tokio::test]
async fn a_data_line_split_across_chunks_is_reassembled() {
    let whole = format!("data: {}\n\ndata: [DONE]\n\n", text_chunk("split"));
    let (a, b) = whole.split_at(17);
    let got = events(ok(vec![a.as_bytes().to_vec(), b.as_bytes().to_vec()])).await;
    assert_eq!(got, vec![text("split")]);
}

#[tokio::test]
async fn crlf_line_endings_are_accepted() {
    let body = format!("data: {}\r\n\r\ndata: [DONE]\r\n\r\n", text_chunk("crlf"));
    assert_eq!(
        events(ok(vec![body.into_bytes()])).await,
        vec![text("crlf")]
    );
}

#[tokio::test]
async fn a_multibyte_character_split_across_chunks_is_intact() {
    let whole = format!("data: {}\n\ndata: [DONE]\n\n", text_chunk("a€b"));
    let bytes = whole.into_bytes();
    let euro = bytes.windows(3).position(|w| w == "€".as_bytes()).unwrap();
    let (a, b) = bytes.split_at(euro + 1);
    let got = events(ok(vec![a.to_vec(), b.to_vec()])).await;
    assert_eq!(got, vec![text("a€b")]);
}

#[tokio::test]
async fn comments_and_other_fields_are_ignored() {
    let body = format!(
        ": keep-alive\n\nevent: message\nid: 7\ndata: {}\n\n: another\ndata: [DONE]\n\n",
        text_chunk("kept")
    );
    assert_eq!(
        events(ok(vec![body.into_bytes()])).await,
        vec![text("kept")]
    );
}

#[tokio::test]
async fn data_after_done_is_not_read() {
    let body = format!("data: [DONE]\n\ndata: {}\n\n", text_chunk("late"));
    assert_eq!(events(ok(vec![body.into_bytes()])).await, vec![]);
}

#[tokio::test]
async fn stalled_stream_ends_with_unavailable() {
    let server = serve(Reply {
        status: 200,
        chunks: vec![format!("data: {}\n\n", text_chunk("first")).into_bytes()],
        stall: true,
        location: None,
    })
    .await;
    // After the first event the server goes quiet without closing the connection.
    let provider = OpenAiProvider::with_idle_timeout(
        &config(&server.base_url, None),
        Duration::from_millis(200),
    )
    .unwrap();
    let got: Vec<_> = collect(&provider, request()).await.unwrap();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], text("first"));
    assert!(
        matches!(&got[1], Err(ProviderError::Unavailable(m)) if m.starts_with("no data from melious for ")),
        "{got:?}"
    );
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let target = serve(ok(vec![sse(&[text_chunk("elsewhere")])])).await;
    let origin = serve(Reply {
        status: 307,
        chunks: Vec::new(),
        stall: false,
        location: Some(format!("{}/chat/completions", target.base_url)),
    })
    .await;
    let provider = OpenAiProvider::new(&config(&origin.base_url, Some("k"))).unwrap();
    match provider.stream(request()).await {
        Err(ProviderError::Status {
            status: 307,
            message,
        }) => {
            assert!(message.starts_with("307"), "{message}")
        }
        other => panic!("{:?}", other.map(|_| ())),
    }
    assert!(target.recorded.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_stalled_error_body_does_not_hang_the_request() {
    let server = serve(Reply {
        status: 500,
        chunks: vec![b"partial".to_vec()],
        stall: true,
        location: None,
    })
    .await;
    let provider = OpenAiProvider::with_idle_timeout(
        &config(&server.base_url, None),
        Duration::from_millis(200),
    )
    .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), provider.stream(request()))
        .await
        .expect("the request must give up on its own");
    assert!(
        matches!(result, Err(ProviderError::Status { status: 500, message }) if message == "500 Internal Server Error: partial")
    );
}

#[tokio::test]
async fn a_huge_error_body_is_read_only_in_part() {
    let server = serve(Reply {
        status: 418,
        chunks: (0..64).map(|_| vec![b'x'; 64 * 1024]).collect(),
        stall: false,
        location: None,
    })
    .await;
    let provider = OpenAiProvider::new(&config(&server.base_url, None)).unwrap();
    match provider.stream(request()).await {
        Err(ProviderError::Status { message, .. }) => {
            assert_eq!(message.len(), "418 I'm a teapot: ".len() + 300)
        }
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn error_object_messages_are_cut_to_300_characters() {
    let body = format!(
        "data: {}\n\n",
        json!({"error": {"message": "é".repeat(1000)}})
    );
    let got = events(ok(vec![body.into_bytes()])).await;
    match &got[0] {
        Err(ProviderError::Other(message)) => assert_eq!(message.chars().count(), 300),
        other => panic!("{other:?}"),
    }
}

fn fragment(index: Option<u64>, id: Option<&str>, name: Option<&str>, arguments: &str) -> Value {
    let mut fragment = json!({"function": {"arguments": arguments}});
    if let Some(index) = index {
        fragment["index"] = json!(index);
    }
    if let Some(id) = id {
        fragment["id"] = json!(id);
        fragment["type"] = json!("function");
    }
    if let Some(name) = name {
        fragment["function"]["name"] = json!(name);
    }
    json!({"choices": [{"delta": {"tool_calls": [fragment]}}]})
}

#[tokio::test]
async fn calls_sharing_index_zero_are_told_apart_by_their_ids() {
    let chunks = [
        fragment(Some(0), Some("a"), Some("grep"), "{\"queries\":"),
        fragment(Some(0), None, None, "[\"x\"]}"),
        fragment(Some(0), Some("b"), Some("find_files"), "{\"patterns\":"),
        fragment(Some(0), None, None, "[\"*.rs\"]}"),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ];
    assert_eq!(
        events(ok(vec![sse(&chunks)])).await,
        vec![
            call("a", "grep", "{\"queries\":[\"x\"]}"),
            call("b", "find_files", "{\"patterns\":[\"*.rs\"]}"),
        ]
    );
}

#[tokio::test]
async fn calls_without_an_index_are_told_apart() {
    // By their ids.
    let chunks = [
        fragment(None, Some("a"), Some("grep"), "{\"queries\":[\"x\"]}"),
        fragment(
            None,
            Some("b"),
            Some("find_files"),
            "{\"patterns\":[\"*\"]}",
        ),
    ];
    assert_eq!(
        events(ok(vec![sse(&chunks)])).await,
        vec![
            call("a", "grep", "{\"queries\":[\"x\"]}"),
            call("b", "find_files", "{\"patterns\":[\"*\"]}"),
        ]
    );
    // Without ids, by a new name after arguments.
    let chunks = [
        fragment(None, None, Some("grep"), "{\"queries\":"),
        fragment(None, None, None, "[\"x\"]}"),
        fragment(None, None, Some("find_files"), "{\"patterns\":[\"*\"]}"),
    ];
    let got = events(ok(vec![sse(&chunks)])).await;
    let calls: Vec<(String, String)> = got
        .into_iter()
        .map(|event| match event {
            Ok(ProviderEvent::ToolCall(call)) => (call.name, call.arguments),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        calls,
        vec![
            ("grep".to_owned(), "{\"queries\":[\"x\"]}".to_owned()),
            ("find_files".to_owned(), "{\"patterns\":[\"*\"]}".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_name_repeated_in_every_fragment_does_not_split_a_call() {
    let chunks = [
        fragment(Some(0), None, Some("grep"), "{\"queries\":"),
        fragment(Some(0), None, Some("grep"), "[\"x\"]}"),
        fragment(Some(1), None, Some("grep"), "{\"queries\":"),
        fragment(Some(1), None, Some("grep"), "[\"y\"]}"),
    ];
    let got = events(ok(vec![sse(&chunks)])).await;
    let arguments: Vec<String> = got
        .into_iter()
        .map(|event| match event {
            Ok(ProviderEvent::ToolCall(call)) => call.arguments,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        arguments,
        ["{\"queries\":[\"x\"]}", "{\"queries\":[\"y\"]}"]
    );
}

#[tokio::test]
async fn an_early_empty_finish_reason_does_not_split_a_call() {
    let chunks = [
        fragment(Some(0), Some("a"), Some("grep"), "{\"queries\":"),
        json!({"choices": [{"delta": {}, "finish_reason": ""}]}),
        fragment(Some(0), None, None, "[\"x\"]}"),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ];
    assert_eq!(
        events(ok(vec![sse(&chunks)])).await,
        vec![call("a", "grep", "{\"queries\":[\"x\"]}")]
    );
}

/// Events from a provider with small stream limits.
async fn limited_events(
    limits: StreamLimits,
    chunks: Vec<Vec<u8>>,
) -> Vec<Result<ProviderEvent, ProviderError>> {
    let server = serve(ok(chunks)).await;
    let provider = OpenAiProvider::new(&config(&server.base_url, None))
        .unwrap()
        .with_limits(limits);
    collect(&provider, request()).await.unwrap()
}

const SMALL: StreamLimits = StreamLimits {
    line_bytes: 200,
    argument_bytes: 40,
    tool_calls: 2,
};

#[tokio::test]
async fn an_overlong_line_ends_the_stream() {
    let long = format!("data: {}\n\n", text_chunk(&"x".repeat(300)));
    let got = limited_events(
        SMALL,
        vec![
            format!("data: {}\n\n", text_chunk("ok")).into_bytes(),
            long.into_bytes(),
        ],
    )
    .await;
    assert_eq!(got[0], text("ok"));
    assert!(
        matches!(got.last(), Some(Err(ProviderError::Server(m))) if m.contains("longer than 200 bytes")),
        "{got:?}"
    );
    // A line without a newline counts too, before the end of the body.
    let endless = vec![b"data: ".to_vec(), vec![b'x'; 300]];
    let got = limited_events(SMALL, endless).await;
    assert!(
        matches!(got.as_slice(), [Err(ProviderError::Server(m))] if m.contains("longer than 200 bytes")),
        "{got:?}"
    );
}

#[tokio::test]
async fn overlong_tool_arguments_end_the_stream() {
    let chunks = [
        fragment(Some(0), Some("a"), Some("grep"), &"y".repeat(30)),
        fragment(Some(0), None, None, &"y".repeat(30)),
    ];
    let got = limited_events(SMALL, vec![sse(&chunks)]).await;
    assert!(
        matches!(got.as_slice(), [Err(ProviderError::Server(m))] if m.contains("longer than 40 bytes")),
        "{got:?}"
    );
}

#[tokio::test]
async fn too_many_tool_calls_end_the_stream() {
    let chunks: Vec<Value> = (0..3)
        .map(|i| fragment(Some(i), Some(&format!("c{i}")), Some("grep"), "{}"))
        .collect();
    let got = limited_events(SMALL, vec![sse(&chunks)]).await;
    assert!(
        matches!(got.as_slice(), [Err(ProviderError::Server(m))] if m.contains("more than 2 tool calls")),
        "{got:?}"
    );
}

#[test]
fn the_default_stream_limits() {
    let limits = StreamLimits::default();
    assert_eq!(limits.line_bytes, 8 * 1024 * 1024);
    assert_eq!(limits.argument_bytes, 8 * 1024 * 1024);
    assert_eq!(limits.tool_calls, 64);
}

#[test]
fn an_assistant_message_with_only_tool_calls_has_null_content() {
    let message = ChatMessage {
        role: Role::Assistant,
        content: String::new(),
        tool_calls: vec![ToolCallRequest {
            id: "c".into(),
            name: "grep".into(),
            arguments: "{}".into(),
        }],
        tool_call_id: None,
        images: Vec::new(),
    };
    assert_eq!(message_json(&message)["content"], Value::Null);
    let with_text = ChatMessage {
        content: "Looking.".into(),
        ..message.clone()
    };
    assert_eq!(message_json(&with_text)["content"], "Looking.");
    // Other messages keep an empty string.
    assert_eq!(message_json(&user(""))["content"], "");
}

#[test]
fn the_idle_limit_comes_from_the_config() {
    let mut cfg = config("http://127.0.0.1:1/v1", None);
    cfg.idle_timeout = Duration::from_secs(300);
    let provider = OpenAiProvider::new(&cfg).unwrap();
    assert_eq!(provider.idle_timeout, Duration::from_secs(300));
}

#[test]
fn images_are_sent_as_image_url_data_parts() {
    let message = ChatMessage {
        images: vec![crate::provider::ImagePart {
            mime: "image/png".into(),
            base64: "aW1n".into(),
        }],
        ..user("what is this?")
    };
    assert_eq!(
        message_json(&message),
        json!({"role": "user", "content": [
            {"type": "text", "text": "what is this?"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,aW1n"}},
        ]})
    );
    // Without images the content stays a string.
    assert_eq!(message_json(&user("hi"))["content"], "hi");
}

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
async fn an_error_body_is_not_logged_even_at_debug() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let body = r#"{"error":"bad image: data:image/png;base64,c2VjcmV0 in 'my attached secret'"}"#;
    let error = status_error(400, body).await;
    let log = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("400"), "{log}");
    assert!(log.contains(&format!("{} bytes", body.len())), "{log}");
    assert!(!log.contains("secret"), "{log}");
    assert!(!log.contains("c2VjcmV0"), "{log}");
    // The user is still told what the provider said, in band.
    assert!(
        matches!(error, ProviderError::Status { status: 400, message } if message.contains("bad image"))
    );
}

#[tokio::test]
async fn usage_is_asked_for_and_reported() {
    let server = serve(ok(vec![sse(&[
        text_chunk("hi"),
        json!({"choices": [], "usage": {"prompt_tokens": 120, "completion_tokens": 7, "total_tokens": 127}}),
    ])]))
    .await;
    let provider = OpenAiProvider::new(&config(&server.base_url, None)).unwrap();
    let got = collect(&provider, request()).await.unwrap();
    assert_eq!(
        got,
        vec![
            text("hi"),
            Ok(ProviderEvent::Usage(CallUsage {
                prompt_tokens: 120,
                completion_tokens: 7,
                ..Default::default()
            }))
        ]
    );
    let recorded = server.recorded.lock().unwrap().clone();
    assert_eq!(
        recorded[0].body["stream_options"],
        json!({"include_usage": true})
    );
}

#[test]
fn the_cached_part_of_the_prompt_is_read_in_both_spellings() {
    let cached = |usage: Value| match usage_event(&usage) {
        Some(ProviderEvent::Usage(usage)) => (usage.prompt_tokens, usage.cache_read_tokens),
        other => panic!("{other:?}"),
    };
    for (extra, read) in [
        (json!({"prompt_tokens_details": {"cached_tokens": 96}}), 96),
        (
            json!({"prompt_cache_hit_tokens": 64, "prompt_cache_miss_tokens": 56}),
            64,
        ),
        (
            json!({"prompt_tokens_details": {"cached_tokens": 96}, "prompt_cache_hit_tokens": 64}),
            96,
        ),
        (
            json!({"prompt_tokens_details": null, "prompt_cache_hit_tokens": 64}),
            64,
        ),
        (json!({"prompt_tokens_details": {"cached_tokens": null}}), 0),
        (json!({}), 0),
    ] {
        let mut usage = json!({"prompt_tokens": 120, "completion_tokens": 7});
        usage
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_eq!(cached(usage), (120, read), "{extra}");
    }
}

#[tokio::test]
async fn a_null_usage_on_ordinary_chunks_is_no_usage() {
    let got = events(ok(vec![sse(&[
        json!({"choices": [{"delta": {"content": "a"}}], "usage": null}),
    ])]))
    .await;
    assert_eq!(got, vec![text("a")]);
}

/// A server that refuses any request carrying `stream_options` with a 400
/// and answers the others; records every request body.
async fn serve_refusing_stream_options() -> (String, Arc<Mutex<Vec<Value>>>) {
    async fn handle(State(seen): State<Arc<Mutex<Vec<Value>>>>, body: String) -> Response {
        let body: Value = serde_json::from_str(&body).unwrap();
        let refuse = body.get("stream_options").is_some();
        seen.lock().unwrap().push(body);
        if refuse {
            return Response::builder()
                .status(400)
                .body(Body::from(r#"{"error":{"message":"Unrecognized request argument supplied: stream_options"}}"#))
                .unwrap();
        }
        Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(Body::from(sse(&[text_chunk("ok")])))
            .unwrap()
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(handle))
        .with_state(Arc::clone(&seen));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}/v1"), seen)
}

#[tokio::test]
async fn a_provider_refusing_stream_options_is_asked_again_without_and_never_again_with() {
    let (base_url, seen) = serve_refusing_stream_options().await;
    let provider = OpenAiProvider::new(&config(&base_url, None)).unwrap();
    assert_eq!(
        collect(&provider, request()).await.unwrap(),
        vec![text("ok")]
    );
    assert_eq!(
        collect(&provider, request()).await.unwrap(),
        vec![text("ok")]
    );
    let seen = seen.lock().unwrap();
    let asked: Vec<bool> = seen
        .iter()
        .map(|body| body.get("stream_options").is_some())
        .collect();
    assert_eq!(asked, vec![true, false, false]);
}

#[tokio::test]
async fn a_rejection_that_does_not_name_the_option_stops_asking_for_a_while_only() {
    // The first request gets a 400 about something else; every later one
    // is answered.
    async fn handle(State(seen): State<Arc<Mutex<Vec<Value>>>>, body: String) -> Response {
        let body: Value = serde_json::from_str(&body).unwrap();
        let first = {
            let mut seen = seen.lock().unwrap();
            seen.push(body);
            seen.len() == 1
        };
        if first {
            return Response::builder()
                .status(400)
                .body(Body::from(r#"{"error":{"message":"temporarily invalid"}}"#))
                .unwrap();
        }
        Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(Body::from(sse(&[text_chunk("ok")])))
            .unwrap()
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/chat/completions", post(handle))
        .with_state(Arc::clone(&seen));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    // A subscriber of its own: logging tests run beside it.
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let provider = OpenAiProvider::new(&config(&format!("http://{addr}/v1"), None)).unwrap();
    for _ in 0..USAGE_REPROBE_AFTER + 2 {
        assert_eq!(
            collect(&provider, request()).await.unwrap(),
            vec![text("ok")]
        );
    }
    let seen = seen.lock().unwrap();
    let asked: Vec<bool> = seen
        .iter()
        .map(|body| body.get("stream_options").is_some())
        .collect();
    let mut expected = vec![true, false];
    expected.extend(std::iter::repeat_n(false, USAGE_REPROBE_AFTER as usize));
    expected.push(true);
    assert_eq!(asked, expected);
    let log = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("usage is estimated for the next 20 requests"),
        "{log}"
    );
    assert!(!log.contains("from now on"), "{log}");
}

#[tokio::test]
async fn a_400_that_is_not_about_usage_is_still_reported() {
    // Asked again without stream_options, the same 400 is the answer, and
    // usage is still asked for next time.
    let server = serve(Reply {
        status: 400,
        chunks: vec![b"bad temperature".to_vec()],
        stall: false,
        location: None,
    })
    .await;
    let provider = OpenAiProvider::new(&config(&server.base_url, None)).unwrap();
    let error = match provider.stream(request()).await {
        Err(error) => error,
        Ok(_) => panic!("should fail"),
    };
    assert_eq!(error, status(400, "400 Bad Request: bad temperature"));
    let _ = provider.stream(request()).await;
    let recorded = server.recorded.lock().unwrap().clone();
    let asked: Vec<bool> = recorded
        .iter()
        .map(|r| r.body.get("stream_options").is_some())
        .collect();
    assert_eq!(asked, vec![true, false, true, false]);
}

// ---------------------------------------------------------------------------
// Task 10a
// ---------------------------------------------------------------------------

fn message(role: Role, content: &str) -> ChatMessage {
    ChatMessage {
        role,
        content: content.into(),
        ..Default::default()
    }
}

fn image(mime: &str, data: &str) -> crate::provider::ImagePart {
    crate::provider::ImagePart {
        mime: mime.into(),
        base64: data.into(),
    }
}

/// The body's messages for `messages`, as sent.
async fn sent_messages(messages: Vec<ChatMessage>) -> Vec<Value> {
    let server = serve(ok(vec![sse(&[text_chunk("x")])])).await;
    let provider = OpenAiProvider::new(&config(&server.base_url, None)).unwrap();
    let mut chat = request();
    chat.messages = messages;
    collect(&provider, chat).await.unwrap();
    let recorded = server.recorded.lock().unwrap().clone();
    recorded[0].body["messages"].as_array().unwrap().clone()
}

#[tokio::test]
async fn consecutive_user_messages_are_merged_for_the_provider() {
    // A closed CLI sub-task's transcript note and the query after it.
    let sent = sent_messages(vec![
        message(Role::System, "rules"),
        message(Role::User, "first question"),
        message(Role::Assistant, "first answer"),
        message(Role::User, "TRANSCRIPT-NOTE"),
        message(Role::User, "thanks"),
    ])
    .await;
    let roles: Vec<&str> = sent.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["system", "user", "assistant", "user"]);
    assert_eq!(sent[3]["content"], "TRANSCRIPT-NOTE\n\nthanks");

    // A summary, then the query, the query's images kept in order (and
    // those of a third user message after them).
    let summary = crate::agent::history::summary_message("SUMMARY-TEXT");
    let mut query = message(Role::User, "the query");
    query.images = vec![image("image/png", "AAAA"), image("image/jpeg", "BBBB")];
    let mut more = message(Role::User, "and this");
    more.images = vec![image("image/gif", "CCCC")];
    let sent = sent_messages(vec![
        message(Role::System, "rules"),
        summary.clone(),
        query,
        more,
    ])
    .await;
    assert_eq!(sent.len(), 2, "{sent:?}");
    let parts = sent[1]["content"].as_array().expect("content parts");
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(
        parts[0]["text"],
        format!("{}\n\nthe query\n\nand this", summary.content)
    );
    let urls: Vec<&str> = parts[1..]
        .iter()
        .map(|part| part["image_url"]["url"].as_str().unwrap())
        .collect();
    assert_eq!(
        urls,
        [
            "data:image/png;base64,AAAA",
            "data:image/jpeg;base64,BBBB",
            "data:image/gif;base64,CCCC"
        ]
    );
}

#[tokio::test]
async fn system_assistant_and_tool_messages_are_not_merged() {
    let mut call = message(Role::Assistant, "");
    call.tool_calls = vec![
        ToolCallRequest {
            id: "c1".into(),
            name: "grep".into(),
            arguments: "{}".into(),
        },
        ToolCallRequest {
            id: "c2".into(),
            name: "grep".into(),
            arguments: "{}".into(),
        },
    ];
    let mut first = message(Role::Tool, "one");
    first.tool_call_id = Some("c1".into());
    let mut second = message(Role::Tool, "two");
    second.tool_call_id = Some("c2".into());
    let sent = sent_messages(vec![
        message(Role::System, "rules"),
        message(Role::System, "more rules"),
        message(Role::User, "q"),
        call,
        first,
        second,
        message(Role::Assistant, "a"),
        message(Role::Assistant, "b"),
        message(Role::User, "next"),
    ])
    .await;
    let roles: Vec<&str> = sent.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(
        roles,
        [
            "system",
            "system",
            "user",
            "assistant",
            "tool",
            "tool",
            "assistant",
            "assistant",
            "user"
        ]
    );
    assert_eq!(sent[4]["tool_call_id"], "c1");
    assert_eq!(sent[5]["tool_call_id"], "c2");
    assert_eq!(sent[8]["content"], "next");
}

#[tokio::test]
async fn tool_calls_without_ids_get_ids() {
    // Two calls, neither with an id (one with an empty one, one with none).
    let chunks = [
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "", "function": {"name": "f", "arguments": "{}"}}]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 1, "function": {"name": "g", "arguments": "{}"}}]}}]}),
    ];
    let got = events(ok(vec![sse(&chunks)])).await;
    let ids: Vec<String> = got
        .iter()
        .map(|event| match event {
            Ok(ProviderEvent::ToolCall(call)) => call.id.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ids.len(), 2);
    for id in &ids {
        assert!(uuid::Uuid::parse_str(id).is_ok(), "{id}");
    }
    assert_ne!(ids[0], ids[1]);
}

/// The provider of a config whose one model has `field` as its
/// `max_tokens_field` line (or none).
fn provider_with_field(base_url: &str, field: Option<&str>) -> OpenAiProvider {
    let text = format!(
        "default_model = \"p/m\"\n[[providers]]\nname = \"p\"\nbase_url = \"{base_url}\"\n\
         [[providers.models]]\nid = \"m\"\n{}",
        field.map_or(String::new(), |field| format!(
            "max_tokens_field = \"{field}\"\n"
        ))
    );
    let config = crate::config::Config::from_toml(&text).unwrap();
    OpenAiProvider::new(&config.providers[0]).unwrap()
}

#[tokio::test]
async fn max_tokens_goes_in_the_field_the_model_takes() {
    for (field, expected) in [
        (None, "max_tokens"),
        (Some("max_tokens"), "max_tokens"),
        (Some("max_completion_tokens"), "max_completion_tokens"),
    ] {
        let server = serve(ok(vec![sse(&[text_chunk("x")])])).await;
        let provider = provider_with_field(&server.base_url, field);
        let mut chat = request();
        chat.model = "m".into();
        chat.max_tokens = Some(77);
        collect(&provider, chat).await.unwrap();
        let body = server.recorded.lock().unwrap()[0].body.clone();
        assert_eq!(body[expected], 77, "{field:?}: {body}");
        let other = if expected == "max_tokens" {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        assert!(body.get(other).is_none(), "{field:?}: {body}");
    }
    // Without a limit neither field is sent.
    let server = serve(ok(vec![sse(&[text_chunk("x")])])).await;
    let provider = provider_with_field(&server.base_url, Some("max_completion_tokens"));
    let mut chat = request();
    chat.model = "m".into();
    collect(&provider, chat).await.unwrap();
    let body = server.recorded.lock().unwrap()[0].body.clone();
    assert!(body.get("max_tokens").is_none() && body.get("max_completion_tokens").is_none());
}

#[test]
fn what_ties_a_request_to_its_conversation_never_reaches_the_body() {
    let mut system = user("You help.\n\n## Environment\n\n- Working directory: /tmp\n");
    system.role = Role::System;
    let plain = ChatRequest {
        messages: vec![system, user("hi")],
        ..request()
    };
    let tied = ChatRequest {
        continuity: crate::provider::Continuity {
            conversation: Some("conversation-and-task".into()),
            environment: Some(9..48),
        },
        ..plain.clone()
    };
    let body =
        |request: &ChatRequest| request_body(request, true, MaxTokensField::default()).to_string();
    assert_eq!(body(&plain), body(&tied));
    assert!(!body(&tied).contains("conversation-and-task"));
}
