//! The Drive live-update websocket (`GET /graphql/v2`, `graphql-transport-ws`). Frames
//! follow docs/research/drive-sync-notes.md §4 (sync) and the frames the terminal was
//! seen to send (plan, Task 3 finding 6).
//!
//! Most tests use a real loopback listener. The tests on paused time use an in-memory
//! one: with a real socket the paused clock auto-advances to the next timer while a
//! frame already sent is still unread, so 25 s pings would arrive "at" 75 s.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};
use tokio::sync::mpsc;
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::{Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::WebSocketStream;
use warp_local_server::config::Config;
use warp_local_server::drive::hub::Hub;
use warp_local_server::drive::ws::message_json;
use warp_local_server::drive::{Change, DriveStore, NewObject, ObjectKind, Timestamp};
use warp_local_server::http::{router, AppState};
use warp_local_server::provider::Providers;

const TOKEN: &str = "ws-test-secret-token";
const PROTOCOL: &str = "graphql-transport-ws";

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

type Ws = WebSocketStream<Box<dyn Io>>;

enum Transport {
    Tcp,
    Memory(mpsc::UnboundedSender<DuplexStream>),
}

struct Server {
    addr: SocketAddr,
    transport: Transport,
    hub: Hub,
    drive: DriveStore,
}

/// Hands the server ends of in-memory connections to `axum::serve`.
struct MemoryListener(mpsc::UnboundedReceiver<DuplexStream>);

impl axum::serve::Listener for MemoryListener {
    type Io = DuplexStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (DuplexStream, SocketAddr) {
        match self.0.recv().await {
            Some(io) => (io, ([127, 0, 0, 1], 1).into()),
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(([127, 0, 0, 1], 8787).into())
    }
}

fn app(token: Option<&str>) -> (axum::Router, Hub, DriveStore) {
    let token_line = token.map(|t| format!("token = \"{t}\"\n")).unwrap_or_default();
    let text = format!(
        "{token_line}default_model = \"local/m\"\n[[providers]]\nname = \"local\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n"
    );
    let config = Config::from_toml(&text).unwrap();
    let providers = Providers::from_config(&config);
    let drive = DriveStore::open_in_memory().unwrap();
    let hub = Hub::new();
    let app = router(AppState {
        config: Arc::new(config),
        providers: Arc::new(providers),
        drive: drive.clone(),
        capture: None,
        hub: hub.clone(),
    });
    (app, hub, drive)
}

/// A server on a free loopback port.
async fn start(token: Option<&str>) -> Server {
    let (app, hub, drive) = app(token);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server { addr, transport: Transport::Tcp, hub, drive }
}

/// A server on in-memory connections, for paused time.
fn start_in_memory(token: Option<&str>) -> Server {
    let (app, hub, drive) = app(token);
    let (connections, accepted) = mpsc::unbounded_channel();
    tokio::spawn(async move { axum::serve(MemoryListener(accepted), app).await.unwrap() });
    Server { addr: ([127, 0, 0, 1], 8787).into(), transport: Transport::Memory(connections), hub, drive }
}

/// The upgrade request the terminal sends (finding 6): the subprotocol, no
/// `Authorization`, `Origin` or `User-Agent`.
fn upgrade_request(server: &Server) -> Request {
    let mut request = format!("ws://{}/graphql/v2", server.addr).into_client_request().unwrap();
    request.headers_mut().insert("sec-websocket-protocol", HeaderValue::from_static(PROTOCOL));
    request
}

async fn connect_with(server: &Server, request: Request) -> Result<(Ws, Response), WsError> {
    let io: Box<dyn Io> = match &server.transport {
        Transport::Tcp => Box::new(tokio::net::TcpStream::connect(server.addr).await.unwrap()),
        Transport::Memory(connections) => {
            let (client, server_end) = tokio::io::duplex(1 << 20);
            connections.send(server_end).unwrap();
            Box::new(client)
        }
    };
    tokio_tungstenite::client_async(request, io).await
}

async fn connect(server: &Server) -> Ws {
    connect_with(server, upgrade_request(server)).await.unwrap().0
}

/// The status of a refused upgrade.
async fn refused_status(server: &Server, request: Request) -> u16 {
    match connect_with(server, request).await {
        Err(WsError::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("expected an HTTP refusal, got {other}"),
        Ok((_, response)) => panic!("expected a refusal, got {}", response.status()),
    }
}

#[derive(Debug, PartialEq)]
enum Frame {
    Json(Value),
    Close(Option<u16>),
    End,
}

/// The next text or close frame; websocket Ping/Pong frames are skipped.
async fn next_frame(ws: &mut Ws) -> Frame {
    loop {
        match ws.next().await {
            None | Some(Err(_)) => return Frame::End,
            Some(Ok(Message::Text(text))) => return Frame::Json(serde_json::from_str(text.as_str()).unwrap()),
            Some(Ok(Message::Close(frame))) => return Frame::Close(frame.map(|frame| u16::from(frame.code))),
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => continue,
            Some(Ok(Message::Binary(_))) => panic!("unexpected binary frame"),
        }
    }
}

async fn next_json(ws: &mut Ws) -> Value {
    match next_frame(ws).await {
        Frame::Json(value) => value,
        other => panic!("expected a message, got {other:?}"),
    }
}

async fn send_json(ws: &mut Ws, value: Value) {
    ws.send(Message::text(value.to_string())).await.unwrap();
}

fn init_frame(token: Option<&str>) -> Value {
    match token {
        Some(token) => json!({"type": "connection_init", "payload": {"authorization": format!("Bearer {token}")}}),
        None => json!({"type": "connection_init", "payload": {}}),
    }
}

/// The `subscribe` the terminal sends (finding 6).
fn subscribe_frame(id: &str) -> Value {
    json!({
        "id": id,
        "type": "subscribe",
        "payload": {
            "query": "subscription GetWarpDriveUpdates { warpDriveUpdates { __typename } }",
            "variables": null,
            "operationName": "GetWarpDriveUpdates",
        },
    })
}

async fn init(ws: &mut Ws, token: Option<&str>) {
    send_json(ws, init_frame(token)).await;
    assert_eq!(next_json(ws).await, json!({"type": "connection_ack"}));
}

fn update_of(message: &Value) -> &Value {
    &message["payload"]["data"]["warpDriveUpdates"]
}

/// Subscribes with `id` and returns the reconnect nudge that follows.
async fn subscribe(ws: &mut Ws, id: &str) -> Value {
    send_json(ws, subscribe_frame(id)).await;
    let nudge = next_json(ws).await;
    assert_eq!(nudge["id"], json!(id), "{nudge}");
    assert_eq!(nudge["type"], json!("next"), "{nudge}");
    assert_eq!(update_of(&nudge)["__typename"], json!("TeamMembershipsChanged"), "{nudge}");
    nudge
}

/// A connected, acknowledged socket with subscription `"0"`, nudge consumed.
async fn subscribed(server: &Server, token: Option<&str>) -> Ws {
    let mut ws = connect(server).await;
    init(&mut ws, token).await;
    subscribe(&mut ws, "0").await;
    ws
}

fn is_wire_timestamp(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 27 && b[10] == b'T' && b[19] == b'.' && b[26] == b'Z' && Timestamp::parse_wire(text).is_some()
}

#[tokio::test]
async fn upgrade_answers_with_the_graphql_transport_ws_subprotocol() {
    let server = start(None).await;
    let (_ws, response) = connect_with(&server, upgrade_request(&server)).await.unwrap();
    assert_eq!(response.status().as_u16(), 101);
    assert_eq!(response.headers().get("sec-websocket-protocol").unwrap(), PROTOCOL);
}

#[tokio::test]
async fn upgrade_without_that_subprotocol_is_refused_with_400() {
    let server = start(None).await;
    let bare = format!("ws://{}/graphql/v2", server.addr).into_client_request().unwrap();
    assert_eq!(refused_status(&server, bare).await, 400);
    let mut legacy = upgrade_request(&server);
    legacy.headers_mut().insert("sec-websocket-protocol", HeaderValue::from_static("graphql-ws"));
    assert_eq!(refused_status(&server, legacy).await, 400);
}

#[tokio::test]
async fn upgrade_with_an_origin_header_is_refused_with_403() {
    let server = start(None).await;
    let mut request = upgrade_request(&server);
    request.headers_mut().insert("origin", HeaderValue::from_static("http://127.0.0.1:8787"));
    assert_eq!(refused_status(&server, request).await, 403);
    let mut request = upgrade_request(&server);
    request.headers_mut().insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
    assert_eq!(refused_status(&server, request).await, 403);
    let guarded = start(Some(TOKEN)).await;
    let mut request = upgrade_request(&guarded);
    request.headers_mut().insert("origin", HeaderValue::from_static("https://example.com"));
    assert_eq!(refused_status(&guarded, request).await, 403);
}

#[tokio::test]
async fn tokenless_server_refuses_a_non_loopback_host() {
    let server = start(None).await;
    let mut request = upgrade_request(&server);
    request.headers_mut().insert("host", HeaderValue::from_static("rebind.example:8787"));
    assert_eq!(refused_status(&server, request).await, 403);
}

#[tokio::test]
async fn upgrade_needs_no_authorization_header() {
    let server = start(Some(TOKEN)).await;
    let (_ws, response) = connect_with(&server, upgrade_request(&server)).await.unwrap();
    assert_eq!(response.status().as_u16(), 101);
}

#[tokio::test(start_paused = true)]
async fn nothing_is_sent_before_connection_init() {
    let server = start_in_memory(Some(TOKEN));
    let mut ws = connect(&server).await;
    // Neither a ping nor a subscribe gets an answer before `connection_init`, and no
    // change is delivered.
    send_json(&mut ws, json!({"type": "ping"})).await;
    send_json(&mut ws, subscribe_frame("0")).await;
    let (object, _) = created_notebook(&server).await;
    server.hub.publish(Change::Content(object));
    assert!(timeout(Duration::from_secs(9), ws.next()).await.is_err(), "the server spoke first");
}

#[tokio::test]
async fn valid_token_in_connection_init_gets_connection_ack() {
    let server = start(Some(TOKEN)).await;
    let mut ws = connect(&server).await;
    init(&mut ws, Some(TOKEN)).await;
    // The key is a header name, matched case-insensitively.
    let mut ws = connect(&server).await;
    send_json(&mut ws, json!({"type": "connection_init", "payload": {"Authorization": format!("Bearer {TOKEN}")}}))
        .await;
    assert_eq!(next_json(&mut ws).await, json!({"type": "connection_ack"}));
    subscribe(&mut ws, "0").await;
}

#[tokio::test]
async fn wrong_or_missing_token_closes_with_4403() {
    let server = start(Some(TOKEN)).await;
    let frames = [
        json!({"type": "connection_init", "payload": {"authorization": "Bearer wrong"}}),
        json!({"type": "connection_init", "payload": {"authorization": TOKEN}}),
        json!({"type": "connection_init", "payload": {"authorization": format!("Bearer {TOKEN}x")}}),
        json!({"type": "connection_init", "payload": {"authorization": 7}}),
        json!({"type": "connection_init", "payload": {}}),
        json!({"type": "connection_init", "payload": null}),
        json!({"type": "connection_init"}),
    ];
    for frame in frames {
        let mut ws = connect(&server).await;
        send_json(&mut ws, frame.clone()).await;
        assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(4403)), "{frame}");
    }
}

#[tokio::test]
async fn tokenless_server_acks_an_empty_payload() {
    let server = start(None).await;
    let mut ws = connect(&server).await;
    init(&mut ws, None).await;
    subscribe(&mut ws, "0").await;
}

#[tokio::test(start_paused = true)]
async fn no_connection_init_within_10_seconds_closes_with_4408() {
    let server = start_in_memory(None);
    let mut ws = connect(&server).await;
    let started = Instant::now();
    assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(4408)));
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(9_900) && waited <= Duration::from_secs(11), "{waited:?}");
}

async fn created_notebook(server: &Server) -> (warp_local_server::drive::StoredObject, Change) {
    let mut new = NewObject::new(ObjectKind::Notebook, "# Runbook\n\nsecret notebook text\n");
    new.title = Some("Runbook".to_owned());
    let mutation = server.drive.insert(new).await.unwrap();
    let change = mutation.changes.into_iter().next().unwrap();
    (mutation.result, change)
}

#[tokio::test]
async fn subscribe_then_publish_delivers_a_next_message_with_the_subscription_id() {
    let server = start(Some(TOKEN)).await;
    let mut ws = subscribed(&server, Some(TOKEN)).await;

    // Content: a created notebook.
    let (notebook, created) = created_notebook(&server).await;
    server.hub.publish(created.clone());
    let message = next_json(&mut ws).await;
    assert_eq!(message, message_json("0", &created));
    assert_eq!(message["id"], json!("0"));
    assert_eq!(message["type"], json!("next"));
    let update = update_of(&message);
    assert_eq!(update["__typename"], json!("ObjectContentUpdated"));
    assert_eq!(update["lastEditor"], Value::Null);
    assert_eq!(update["object"]["__typename"], json!("Notebook"));
    assert_eq!(update["object"]["title"], json!("Runbook"));
    assert_eq!(update["object"]["data"], json!(notebook.data));
    assert_eq!(update["object"]["aiDocumentId"], Value::Null);
    assert_eq!(update["object"]["metadata"]["uid"], json!(notebook.uid));
    assert_eq!(update["object"]["metadata"]["trashedTs"], Value::Null);
    assert_eq!(update["object"]["permissions"]["space"], json!({"uid": "test_user_uid", "type": "User"}));
    assert!(is_wire_timestamp(update["object"]["metadata"]["revisionTs"].as_str().unwrap()), "{update}");

    // Metadata: the notebook trashed.
    let trashed = server.drive.trash(&notebook.uid).await.unwrap().changes.remove(0);
    assert!(matches!(trashed, Change::Metadata(_)));
    server.hub.publish(trashed.clone());
    let message = next_json(&mut ws).await;
    assert_eq!(message, message_json("0", &trashed));
    let update = update_of(&message);
    assert_eq!(update["__typename"], json!("ObjectMetadataUpdated"));
    assert_eq!(update["metadata"]["uid"], json!(notebook.uid));
    assert!(is_wire_timestamp(update["metadata"]["trashedTs"].as_str().unwrap()), "{update}");
    let keys: Vec<&String> = update.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 2, "{update}");

    // Action: a workflow run recorded.
    let workflow = server.drive.insert(NewObject::new(ObjectKind::Workflow, "{\"name\":\"w\"}")).await.unwrap().result;
    let ran = Timestamp::parse_wire("2026-12-20T10:00:00.000000Z").unwrap();
    let action = server.drive.record_action(&workflow.uid, "EXECUTED".to_owned(), ran).await.unwrap().changes.remove(0);
    server.hub.publish(action.clone());
    let message = next_json(&mut ws).await;
    assert_eq!(message, message_json("0", &action));
    let update = update_of(&message);
    assert_eq!(update["__typename"], json!("ObjectActionOccurred"));
    assert_eq!(update["history"]["uid"], json!(workflow.uid));
    assert_eq!(update["history"]["objectType"], json!("Workflow"));
    assert_eq!(update["history"]["latestTimestamp"], json!("2026-12-20T10:00:00.000000Z"));
    assert_eq!(update["history"]["actions"][0]["__typename"], json!("SingleAction"));
    assert_eq!(update["history"]["actions"][0]["actionType"], json!("EXECUTED"));

    // Deleted: the exact envelope of sync §4.5.
    let deleted = Change::Deleted(notebook.uid.clone());
    server.hub.publish(deleted.clone());
    assert_eq!(
        next_json(&mut ws).await,
        json!({"id": "0", "type": "next", "payload": {"data": {"warpDriveUpdates": {
            "__typename": "ObjectDeleted", "objectUid": notebook.uid}}}})
    );
}

#[tokio::test]
async fn a_reconnect_nudge_follows_each_subscribe() {
    let server = start(None).await;
    let mut ws = connect(&server).await;
    init(&mut ws, None).await;
    for id in ["0", "1"] {
        let nudge = subscribe(&mut ws, id).await;
        let update = update_of(&nudge);
        // A bare re-poll nudge: no team, workspace or other data.
        let keys: Vec<&String> = update.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 2, "{nudge}");
        assert!(is_wire_timestamp(update["teamMembershipsLastUpdatedTs"].as_str().unwrap()), "{nudge}");
        assert_eq!(nudge.as_object().unwrap().len(), 3, "{nudge}");
    }
}

#[tokio::test(start_paused = true)]
async fn server_pings_every_25_seconds_and_drops_a_silent_peer_after_two_missed_pongs() {
    let server = start_in_memory(None);

    let mut healthy = subscribed(&server, None).await;
    let mut silent = subscribed(&server, None).await;
    let started = Instant::now();
    let within = |at: Duration, secs: u64| {
        let expected = Duration::from_secs(secs);
        assert!(at >= expected && at < expected + Duration::from_millis(100), "{at:?} for {secs}");
    };
    tokio::join!(
        // A peer that answers keeps its connection.
        async {
            for round in 1..=4u64 {
                assert_eq!(next_json(&mut healthy).await, json!({"type": "ping"}));
                within(started.elapsed(), 25 * round);
                send_json(&mut healthy, json!({"type": "pong"})).await;
            }
        },
        // A silent one is pinged twice and dropped when the third ping would be due,
        // with `complete` first so that the terminal counts the end as a success.
        async {
            assert_eq!(next_json(&mut silent).await, json!({"type": "ping"}));
            within(started.elapsed(), 25);
            assert_eq!(next_json(&mut silent).await, json!({"type": "ping"}));
            within(started.elapsed(), 50);
            assert_eq!(next_json(&mut silent).await, json!({"id": "0", "type": "complete"}));
            assert_eq!(next_frame(&mut silent).await, Frame::Close(Some(1000)));
            within(started.elapsed(), 75);
        },
    );

    // The healthy one is still served.
    send_json(&mut healthy, json!({"type": "ping"})).await;
    assert_eq!(next_json(&mut healthy).await, json!({"type": "pong"}));
}

#[tokio::test]
async fn protocol_ping_is_answered_with_pong() {
    let server = start(None).await;
    let mut ws = connect(&server).await;
    init(&mut ws, None).await;
    send_json(&mut ws, json!({"type": "ping"})).await;
    assert_eq!(next_json(&mut ws).await, json!({"type": "pong"}));
    subscribe(&mut ws, "0").await;
    send_json(&mut ws, json!({"type": "ping", "payload": {"x": 1}})).await;
    assert_eq!(next_json(&mut ws).await, json!({"type": "pong"}));
}

#[tokio::test]
async fn client_complete_ends_the_subscription_but_keeps_the_socket() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    send_json(&mut ws, json!({"id": "0", "type": "complete"})).await;
    // The ping is answered after the complete was handled; a change published
    // before it reaches no subscription.
    send_json(&mut ws, json!({"type": "ping"})).await;
    assert_eq!(next_json(&mut ws).await, json!({"type": "pong"}));
    server.hub.publish(Change::Deleted("nb00000000000000000001".to_owned()));
    send_json(&mut ws, json!({"type": "ping"})).await;
    assert_eq!(next_json(&mut ws).await, json!({"type": "pong"}));

    subscribe(&mut ws, "1").await;
    server.hub.publish(Change::Deleted("nb00000000000000000002".to_owned()));
    let message = next_json(&mut ws).await;
    assert_eq!(message["id"], json!("1"));
    assert_eq!(update_of(&message)["objectUid"], json!("nb00000000000000000002"));
}

#[tokio::test]
async fn shutdown_sends_complete_then_close() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    subscribe(&mut ws, "1").await;
    let unsubscribed = {
        let mut ws = connect(&server).await;
        init(&mut ws, None).await;
        ws
    };
    let hub = server.hub.clone();
    let shutdown = tokio::spawn(async move { hub.shutdown().await });

    let mut completed = vec![next_json(&mut ws).await, next_json(&mut ws).await];
    completed.sort_by_key(|frame| frame["id"].as_str().unwrap().to_owned());
    assert_eq!(completed, vec![json!({"id": "0", "type": "complete"}), json!({"id": "1", "type": "complete"})]);
    assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(1000)));
    assert_eq!(next_frame(&mut ws).await, Frame::End);
    let mut unsubscribed = unsubscribed;
    assert_eq!(next_frame(&mut unsubscribed).await, Frame::Close(Some(1000)));
    assert_eq!(next_frame(&mut unsubscribed).await, Frame::End);

    // `shutdown` returns once every connection has ended.
    timeout(Duration::from_secs(5), shutdown).await.expect("shutdown did not finish").unwrap();
    // Later upgrades are refused.
    assert_eq!(refused_status(&server, upgrade_request(&server)).await, 503);
}

#[tokio::test]
async fn a_slow_client_that_lags_the_hub_is_closed_with_complete() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    // Published without yielding, so the connection cannot keep up with the
    // hub's 1024 buffered changes.
    for n in 0..1100 {
        server.hub.publish(Change::Deleted(format!("nb{n:020}")));
    }
    loop {
        let message = next_json(&mut ws).await;
        if message["type"] == json!("next") {
            continue;
        }
        assert_eq!(message, json!({"id": "0", "type": "complete"}));
        break;
    }
    assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(1000)));
}

#[tokio::test]
async fn at_most_32_connections() {
    let server = start(None).await;
    let mut open = Vec::new();
    for _ in 0..32 {
        open.push(connect(&server).await);
    }
    assert_eq!(refused_status(&server, upgrade_request(&server)).await, 503);
    // A dropped socket frees its slot.
    drop(open.pop());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match connect_with(&server, upgrade_request(&server)).await {
            Ok((ws, _)) => {
                open.push(ws);
                break;
            }
            Err(WsError::Http(response)) if response.status().as_u16() == 503 && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(other) => panic!("{other}"),
        }
    }
    assert_eq!(refused_status(&server, upgrade_request(&server)).await, 503);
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
async fn token_payload_and_content_never_reach_the_log() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    // Thread-local; the server runs on this test's single thread.
    let _guard = tracing::subscriber::set_default(subscriber);
    let server = start(Some(TOKEN)).await;
    let mut ws = connect(&server).await;
    send_json(&mut ws, json!({"type": "connection_init", "payload": {"authorization": "Bearer not-the-token-xyz"}}))
        .await;
    assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(4403)));
    let mut ws = subscribed(&server, Some(TOKEN)).await;
    let (_, created) = created_notebook(&server).await;
    server.hub.publish(created);
    next_json(&mut ws).await;
    ws.close(None).await.unwrap();
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("drive_ws"), "nothing logged: {text}");
    for secret in [TOKEN, "not-the-token-xyz", "secret notebook text", "Runbook", "sec-websocket-key="] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}
