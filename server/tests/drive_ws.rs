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
use zischt_server::config::Config;
use zischt_server::drive::hub::Hub;
use zischt_server::drive::ws::message_json;
use zischt_server::drive::{Change, DriveStore, NewObject, ObjectKind, Timestamp};
use zischt_server::http::{router, AppState};
use zischt_server::provider::Providers;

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
    /// The same router, for HTTP requests sent with `oneshot`.
    app: axum::Router,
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
    let token_line = token
        .map(|t| format!("token = \"{t}\"\n"))
        .unwrap_or_default();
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
        helper_slots: zischt_server::helpers::Slots::new(),
    });
    (app, hub, drive)
}

/// A server on a free loopback port.
async fn start(token: Option<&str>) -> Server {
    let (app, hub, drive) = app(token);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    Server {
        addr,
        transport: Transport::Tcp,
        hub,
        drive,
        app,
    }
}

/// A server on in-memory connections, for paused time.
fn start_in_memory(token: Option<&str>) -> Server {
    let (app, hub, drive) = app(token);
    let (connections, accepted) = mpsc::unbounded_channel();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(MemoryListener(accepted), served).await.unwrap() });
    Server {
        addr: ([127, 0, 0, 1], 8787).into(),
        transport: Transport::Memory(connections),
        hub,
        drive,
        app,
    }
}

/// The upgrade request the terminal sends (finding 6): the subprotocol, no
/// `Authorization`, `Origin` or `User-Agent`.
fn upgrade_request(server: &Server) -> Request {
    let mut request = format!("ws://{}/graphql/v2", server.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("sec-websocket-protocol", HeaderValue::from_static(PROTOCOL));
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
    connect_with(server, upgrade_request(server))
        .await
        .unwrap()
        .0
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
            Some(Ok(Message::Text(text))) => {
                return Frame::Json(serde_json::from_str(text.as_str()).unwrap())
            }
            Some(Ok(Message::Close(frame))) => {
                return Frame::Close(frame.map(|frame| u16::from(frame.code)))
            }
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
        Some(token) => {
            json!({"type": "connection_init", "payload": {"authorization": format!("Bearer {token}")}})
        }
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
    assert_eq!(
        update_of(&nudge)["__typename"],
        json!("TeamMembershipsChanged"),
        "{nudge}"
    );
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
    b.len() == 27
        && b[10] == b'T'
        && b[19] == b'.'
        && b[26] == b'Z'
        && Timestamp::parse_wire(text).is_some()
}

#[tokio::test]
async fn upgrade_answers_with_the_graphql_transport_ws_subprotocol() {
    let server = start(None).await;
    let (_ws, response) = connect_with(&server, upgrade_request(&server))
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 101);
    assert_eq!(
        response.headers().get("sec-websocket-protocol").unwrap(),
        PROTOCOL
    );
}

#[tokio::test]
async fn upgrade_without_that_subprotocol_is_refused_with_400() {
    let server = start(None).await;
    let bare = format!("ws://{}/graphql/v2", server.addr)
        .into_client_request()
        .unwrap();
    assert_eq!(refused_status(&server, bare).await, 400);
    let mut legacy = upgrade_request(&server);
    legacy.headers_mut().insert(
        "sec-websocket-protocol",
        HeaderValue::from_static("graphql-ws"),
    );
    assert_eq!(refused_status(&server, legacy).await, 400);
}

#[tokio::test]
async fn upgrade_with_an_origin_header_is_refused_with_403() {
    let server = start(None).await;
    let mut request = upgrade_request(&server);
    request
        .headers_mut()
        .insert("origin", HeaderValue::from_static("http://127.0.0.1:8787"));
    assert_eq!(refused_status(&server, request).await, 403);
    let mut request = upgrade_request(&server);
    request
        .headers_mut()
        .insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
    assert_eq!(refused_status(&server, request).await, 403);
    let guarded = start(Some(TOKEN)).await;
    let mut request = upgrade_request(&guarded);
    request
        .headers_mut()
        .insert("origin", HeaderValue::from_static("https://example.com"));
    assert_eq!(refused_status(&guarded, request).await, 403);
}

#[tokio::test]
async fn tokenless_server_refuses_a_non_loopback_host() {
    let server = start(None).await;
    let mut request = upgrade_request(&server);
    request
        .headers_mut()
        .insert("host", HeaderValue::from_static("rebind.example:8787"));
    assert_eq!(refused_status(&server, request).await, 403);
}

#[tokio::test]
async fn upgrade_needs_no_authorization_header() {
    let server = start(Some(TOKEN)).await;
    let (_ws, response) = connect_with(&server, upgrade_request(&server))
        .await
        .unwrap();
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
    assert!(
        timeout(Duration::from_millis(2_900), ws.next())
            .await
            .is_err(),
        "the server spoke first"
    );
    // The next frame is the timeout's Close.
    assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(4408)));
}

#[tokio::test]
async fn valid_token_in_connection_init_gets_connection_ack() {
    let server = start(Some(TOKEN)).await;
    let mut ws = connect(&server).await;
    init(&mut ws, Some(TOKEN)).await;
    // The key is a header name, matched case-insensitively.
    let mut ws = connect(&server).await;
    send_json(
        &mut ws,
        json!({"type": "connection_init", "payload": {"Authorization": format!("Bearer {TOKEN}")}}),
    )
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
        assert_eq!(
            next_frame(&mut ws).await,
            Frame::Close(Some(4403)),
            "{frame}"
        );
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
async fn no_connection_init_within_3_seconds_closes_with_4408() {
    let server = start_in_memory(None);
    let mut ws = connect(&server).await;
    let started = Instant::now();
    assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(4408)));
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(2_900) && waited <= Duration::from_millis(3_500),
        "{waited:?}"
    );
}

async fn created_notebook(server: &Server) -> (zischt_server::drive::StoredObject, Change) {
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
    assert_eq!(
        update["object"]["permissions"]["space"],
        json!({"uid": "test_user_uid", "type": "User"})
    );
    assert!(
        is_wire_timestamp(update["object"]["metadata"]["revisionTs"].as_str().unwrap()),
        "{update}"
    );

    // Metadata: the notebook trashed.
    let trashed = server
        .drive
        .trash(&notebook.uid)
        .await
        .unwrap()
        .changes
        .remove(0);
    assert!(matches!(trashed, Change::Metadata(_)));
    server.hub.publish(trashed.clone());
    let message = next_json(&mut ws).await;
    assert_eq!(message, message_json("0", &trashed));
    let update = update_of(&message);
    assert_eq!(update["__typename"], json!("ObjectMetadataUpdated"));
    assert_eq!(update["metadata"]["uid"], json!(notebook.uid));
    assert!(
        is_wire_timestamp(update["metadata"]["trashedTs"].as_str().unwrap()),
        "{update}"
    );
    let keys: Vec<&String> = update.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 2, "{update}");

    // Action: a workflow run recorded.
    let workflow = server
        .drive
        .insert(NewObject::new(ObjectKind::Workflow, "{\"name\":\"w\"}"))
        .await
        .unwrap()
        .result;
    let ran = Timestamp::parse_wire("2026-12-20T10:00:00.000000Z").unwrap();
    let action = server
        .drive
        .record_action(&workflow.uid, "EXECUTED".to_owned(), ran)
        .await
        .unwrap()
        .changes
        .remove(0);
    server.hub.publish(action.clone());
    let message = next_json(&mut ws).await;
    assert_eq!(message, message_json("0", &action));
    let update = update_of(&message);
    assert_eq!(update["__typename"], json!("ObjectActionOccurred"));
    assert_eq!(update["history"]["uid"], json!(workflow.uid));
    assert_eq!(update["history"]["objectType"], json!("Workflow"));
    assert_eq!(
        update["history"]["latestTimestamp"],
        json!("2026-12-20T10:00:00.000000Z")
    );
    assert_eq!(
        update["history"]["actions"][0]["__typename"],
        json!("SingleAction")
    );
    assert_eq!(
        update["history"]["actions"][0]["actionType"],
        json!("EXECUTED")
    );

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
        assert!(
            is_wire_timestamp(update["teamMembershipsLastUpdatedTs"].as_str().unwrap()),
            "{nudge}"
        );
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
        assert!(
            at >= expected && at < expected + Duration::from_millis(100),
            "{at:?} for {secs}"
        );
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
            assert_eq!(
                next_json(&mut silent).await,
                json!({"id": "0", "type": "complete"})
            );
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
    server
        .hub
        .publish(Change::Deleted("nb00000000000000000001".to_owned()));
    send_json(&mut ws, json!({"type": "ping"})).await;
    assert_eq!(next_json(&mut ws).await, json!({"type": "pong"}));

    subscribe(&mut ws, "1").await;
    server
        .hub
        .publish(Change::Deleted("nb00000000000000000002".to_owned()));
    let message = next_json(&mut ws).await;
    assert_eq!(message["id"], json!("1"));
    assert_eq!(
        update_of(&message)["objectUid"],
        json!("nb00000000000000000002")
    );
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
    assert_eq!(
        completed,
        vec![
            json!({"id": "0", "type": "complete"}),
            json!({"id": "1", "type": "complete"})
        ]
    );
    assert_eq!(next_frame(&mut ws).await, Frame::Close(Some(1000)));
    assert_eq!(next_frame(&mut ws).await, Frame::End);
    let mut unsubscribed = unsubscribed;
    assert_eq!(
        next_frame(&mut unsubscribed).await,
        Frame::Close(Some(1000))
    );
    assert_eq!(next_frame(&mut unsubscribed).await, Frame::End);

    // `shutdown` returns once every connection has ended.
    timeout(Duration::from_secs(5), shutdown)
        .await
        .expect("shutdown did not finish")
        .unwrap();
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

/// Connects and sends a valid `connection_init`; the first frame that follows.
async fn try_init(server: &Server) -> (Ws, Frame) {
    let mut ws = connect(server).await;
    send_json(&mut ws, init_frame(None)).await;
    let frame = next_frame(&mut ws).await;
    (ws, frame)
}

#[tokio::test]
async fn at_most_32_acknowledged_connections() {
    let server = start(None).await;
    let mut open = Vec::new();
    for _ in 0..32 {
        let (ws, frame) = try_init(&server).await;
        assert_eq!(frame, Frame::Json(json!({"type": "connection_ack"})));
        open.push(ws);
    }
    // The 33rd is upgraded, then closed instead of acknowledged: 1013, "try again later".
    let (mut refused, frame) = try_init(&server).await;
    assert_eq!(frame, Frame::Close(Some(1013)));
    assert_eq!(next_frame(&mut refused).await, Frame::End);
    // A dropped socket frees its slot.
    drop(open.pop());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match try_init(&server).await {
            (ws, Frame::Json(ack)) => {
                assert_eq!(ack, json!({"type": "connection_ack"}));
                open.push(ws);
                break;
            }
            (_, Frame::Close(Some(1013))) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            (_, other) => panic!("{other:?}"),
        }
    }
    assert_eq!(try_init(&server).await.1, Frame::Close(Some(1013)));
}

#[tokio::test(start_paused = true)]
async fn at_most_8_sockets_wait_for_connection_init_and_they_do_not_hold_up_the_others() {
    let server = start_in_memory(Some(TOKEN));
    let mut client = subscribed(&server, Some(TOKEN)).await;
    let mut silent = Vec::new();
    for _ in 0..8 {
        silent.push(connect(&server).await);
    }
    // The pre-init pool is full: one more upgrade is refused.
    assert_eq!(refused_status(&server, upgrade_request(&server)).await, 503);
    // The acknowledged client still gets pushes.
    let (_, change) = created_notebook(&server).await;
    server.hub.publish(change.clone());
    assert_eq!(next_json(&mut client).await, message_json("0", &change));
    // Once the silent sockets time out, a new client is accepted.
    for ws in &mut silent {
        assert_eq!(next_frame(ws).await, Frame::Close(Some(4408)));
        assert_eq!(next_frame(ws).await, Frame::End);
    }
    let mut ws = connect(&server).await;
    init(&mut ws, Some(TOKEN)).await;
    subscribe(&mut ws, "0").await;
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
    for secret in [
        TOKEN,
        "not-the-token-xyz",
        "secret notebook text",
        "Runbook",
        "sec-websocket-key=",
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

// ---- Pushes of the HTTP mutations (sync §4.5, last table) ----

const OWNER: &str = "test_user_uid";

fn owner() -> Value {
    json!({"uid": OWNER, "type": "User"})
}

/// Posts the body the terminal sends; the status and the JSON answer (null if none).
async fn call_status(server: &Server, op: &str, input: Value) -> (u16, Value) {
    use tower::ServiceExt;
    let body = json!({
        "query": "query text is never parsed",
        "variables": {"input": input, "requestContext": {"clientContext": {"version": "v0"}, "osContext": {}}},
        "operationName": op,
    });
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(format!("/graphql/v2?op={op}"))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let response = server.app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn call(server: &Server, op: &str, input: Value) -> Value {
    let (status, answer) = call_status(server, op, input).await;
    assert_eq!(status, 200, "{op}: {answer}");
    answer
}

fn uid_of(object: &Value) -> String {
    object["metadata"]["uid"].as_str().unwrap().to_owned()
}

fn client_id(n: u32) -> String {
    format!("Client-6f1c0f5e-1a2b-4c3d-8e9f-{n:012}")
}

fn gso(client: &str, key: Option<&str>) -> Value {
    json!({"clientId": client, "entrypoint": "Unknown", "format": "JsonEnvVarCollection", "initialFolderId": null,
           "serializedModel": r#"{"title":"dev","description":null,"vars":[]}"#,
           "uniquenessKey": key.map(|k| json!({"key": k, "uniquePer": "User"}))})
}

async fn create(server: &Server, op: &str, input: Value) -> Value {
    let answer = call(server, op, input).await;
    let (root, field) = match op {
        "CreateNotebook" => ("createNotebook", "notebook"),
        "CreateWorkflow" => ("createWorkflow", "workflow"),
        "CreateFolder" => ("createFolder", "folder"),
        "CreateGenericStringObject" => ("createGenericStringObject", "genericStringObject"),
        other => panic!("{other}"),
    };
    let object = answer["data"][root][field].clone();
    assert!(object.is_object(), "{answer}");
    object
}

/// A notebook created in a terminal's notebook pane: held by its creator.
async fn create_notebook(server: &Server, title: &str, folder: Option<&str>) -> Value {
    create(
        server,
        "CreateNotebook",
        json!({"aiDocumentId": null, "conversationId": null, "data": "notebook text",
        "entrypoint": "Unknown", "initialFolderId": folder, "owner": owner(), "title": title}),
    )
    .await
}

/// A notebook whose creator has given it up again (no edit hold), as the
/// creating terminal leaves it when it closes the pane; its metadata is the
/// give-up's answer.
async fn create_released_notebook(server: &Server, title: &str) -> Value {
    let mut notebook = create_notebook(server, title, None).await;
    let answer = call(
        server,
        "GiveUpNotebookEditAccess",
        json!({"uid": uid_of(&notebook)}),
    )
    .await;
    notebook["metadata"] = answer["data"]["giveUpNotebookEditAccess"]["metadata"].clone();
    assert_eq!(
        notebook["metadata"]["currentEditorUid"],
        Value::Null,
        "{answer}"
    );
    notebook
}

async fn create_workflow(server: &Server, folder: Option<&str>) -> Value {
    create(
        server,
        "CreateWorkflow",
        json!({"data": r#"{"name":"w","command":"w"}"#, "entrypoint": "DriveIndex",
        "initialFolderId": folder, "owner": owner()}),
    )
    .await
}

async fn create_folder(server: &Server, name: &str, folder: Option<&str>) -> Value {
    create(
        server,
        "CreateFolder",
        json!({"initialFolderId": folder, "name": name, "owner": owner()}),
    )
    .await
}

/// The next message, which must be a `next` of subscription "0"; its update.
async fn next_update(ws: &mut Ws) -> Value {
    let message = next_json(ws).await;
    assert_eq!(message["id"], json!("0"), "{message}");
    assert_eq!(message["type"], json!("next"), "{message}");
    update_of(&message).clone()
}

/// Asserts the next push is the content update of `object` as answered over HTTP.
async fn expect_content(ws: &mut Ws, typename: &str, object: &Value) {
    let update = next_update(ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectContentUpdated"),
        "{update}"
    );
    assert_eq!(update["lastEditor"], Value::Null, "{update}");
    assert_eq!(update["object"]["__typename"], json!(typename), "{update}");
    // A notebook is answered as held by its creator; the push names no editor
    // (see `ops::create_notebook`). The rest of the metadata is the answer's.
    let mut answered = object["metadata"].clone();
    answered["currentEditorUid"] = Value::Null;
    assert_eq!(update["object"]["metadata"], answered, "{update}");
    assert_eq!(
        update["object"]["permissions"], object["permissions"],
        "{update}"
    );
}

/// Creates a folder named "sentinel" and asserts that its push is the next
/// message: nothing was pushed in between.
async fn expect_nothing_before_a_sentinel(server: &Server, ws: &mut Ws) {
    let sentinel = create_folder(server, "sentinel", None).await;
    let update = next_update(ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectContentUpdated"),
        "pushed before the sentinel: {update}"
    );
    assert_eq!(
        update["object"]["metadata"]["uid"], sentinel["metadata"]["uid"],
        "pushed before the sentinel: {update}"
    );
    assert_eq!(update["object"]["name"], json!("sentinel"));
}

/// Reads every push up to and including that of a new folder "settled": the
/// pushes of the setup requests (delayed, in order) are behind the socket.
async fn settle(server: &Server, sockets: &mut [&mut Ws]) {
    let marker = create_folder(server, "settled", None).await;
    for ws in sockets.iter_mut() {
        loop {
            let update = next_update(ws).await;
            if update["object"]["metadata"]["uid"] == marker["metadata"]["uid"] {
                break;
            }
        }
    }
}

#[tokio::test]
async fn create_is_pushed_as_object_content_updated() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;

    let notebook = create_notebook(&server, "Runbook", None).await;
    expect_content(&mut ws, "Notebook", &notebook).await;
    let workflow = create_workflow(&server, None).await;
    expect_content(&mut ws, "Workflow", &workflow).await;
    let folder = create_folder(&server, "F", None).await;
    expect_content(&mut ws, "Folder", &folder).await;
    let object = create(
        &server,
        "CreateGenericStringObject",
        json!({"genericStringObject": gso(&client_id(1), Some("dev")), "owner": owner()}),
    )
    .await;
    expect_content(&mut ws, "GenericStringObject", &object).await;

    // A bulk create pushes every object it created, in order.
    let answer = call(
        &server,
        "BulkCreateObjects",
        json!({"genericStringObjects": {
        "objects": [gso(&client_id(2), None), gso(&client_id(3), None)], "owner": owner()}}),
    )
    .await;
    let created = answer["data"]["bulkCreateObjects"]["genericStringObjects"]["objects"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(created.len(), 2, "{answer}");
    for entry in &created {
        expect_content(
            &mut ws,
            "GenericStringObject",
            &entry["genericStringObject"],
        )
        .await;
    }

    // A create repeated with a known client id returns the first object and pushes nothing.
    call(
        &server,
        "CreateGenericStringObject",
        json!({"genericStringObject": gso(&client_id(1), Some("dev")), "owner": owner()}),
    )
    .await;
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn update_is_pushed_as_object_content_updated() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let notebook = create_released_notebook(&server, "Runbook").await;
    let workflow = create_workflow(&server, None).await;
    let folder = create_folder(&server, "Old", None).await;
    let object = create(
        &server,
        "CreateGenericStringObject",
        json!({"genericStringObject": gso(&client_id(1), None), "owner": owner()}),
    )
    .await;
    settle(&server, &mut [&mut ws]).await;

    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "new text", "revisionTs": notebook["metadata"]["revisionTs"],
        "title": "Runbook 2", "uid": uid_of(&notebook)}),
    )
    .await;
    let revision = answer["data"]["updateNotebook"]["update"]["revisionTs"].clone();
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectContentUpdated"),
        "{update}"
    );
    assert_eq!(update["object"]["__typename"], json!("Notebook"));
    assert_eq!(
        update["object"]["metadata"]["uid"],
        json!(uid_of(&notebook))
    );
    // The push carries the same revision as the answer (sync §6, recommendation 2).
    assert_eq!(update["object"]["metadata"]["revisionTs"], revision);
    assert_eq!(
        (&update["object"]["title"], &update["object"]["data"]),
        (&json!("Runbook 2"), &json!("new text"))
    );

    let answer = call(
        &server,
        "UpdateWorkflow",
        json!({"data": r#"{"name":"b","command":"b"}"#,
        "revisionTs": workflow["metadata"]["revisionTs"], "uid": uid_of(&workflow)}),
    )
    .await;
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["object"]["__typename"],
        json!("Workflow"),
        "{update}"
    );
    assert_eq!(
        update["object"]["metadata"]["revisionTs"],
        answer["data"]["updateWorkflow"]["update"]["revisionTs"]
    );
    assert_eq!(
        update["object"]["data"],
        json!(r#"{"name":"b","command":"b"}"#)
    );

    let answer = call(
        &server,
        "UpdateGenericStringObject",
        json!({"revisionTs": object["metadata"]["revisionTs"],
        "serializedModel": "{}", "uid": uid_of(&object)}),
    )
    .await;
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["object"]["__typename"],
        json!("GenericStringObject"),
        "{update}"
    );
    assert_eq!(
        update["object"]["metadata"]["revisionTs"],
        answer["data"]["updateGenericStringObject"]["update"]["revisionTs"]
    );
    assert_eq!(update["object"]["serializedModel"], json!("{}"));

    let answer = call(
        &server,
        "UpdateFolder",
        json!({"name": "New", "uid": uid_of(&folder)}),
    )
    .await;
    let update = next_update(&mut ws).await;
    assert_eq!(update["object"]["__typename"], json!("Folder"), "{update}");
    assert_eq!(
        update["object"]["metadata"]["revisionTs"],
        answer["data"]["updateFolder"]["update"]["revisionTs"]
    );
    assert_eq!(update["object"]["name"], json!("New"));
}

/// Asserts the next push is `ObjectMetadataUpdated` for `uid`; returns its metadata.
async fn expect_metadata(ws: &mut Ws, uid: &str) -> Value {
    let update = next_update(ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectMetadataUpdated"),
        "{update}"
    );
    assert_eq!(update["metadata"]["uid"], json!(uid), "{update}");
    assert_eq!(update.as_object().unwrap().len(), 2, "{update}");
    update["metadata"].clone()
}

#[tokio::test]
async fn trash_untrash_move_and_releasing_edit_access_are_pushed_as_object_metadata_updated() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let folder = create_folder(&server, "F", None).await;
    let notebook = create_released_notebook(&server, "N").await;
    let uid = uid_of(&notebook);
    settle(&server, &mut [&mut ws]).await;
    let mut last = notebook["metadata"]["metadataLastUpdatedTs"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut newer = |metadata: &Value| {
        let ts = metadata["metadataLastUpdatedTs"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            Timestamp::parse_wire(&ts) > Timestamp::parse_wire(&last),
            "{ts} after {last}"
        );
        // Metadata events keep the revision (sync §6, recommendation 3).
        assert_eq!(metadata["revisionTs"], notebook["metadata"]["revisionTs"]);
        last = ts;
    };

    call(&server, "TrashObject", json!({"uid": uid})).await;
    let metadata = expect_metadata(&mut ws, &uid).await;
    assert!(
        is_wire_timestamp(metadata["trashedTs"].as_str().unwrap()),
        "{metadata}"
    );
    newer(&metadata);

    let answer = call(&server, "UntrashObject", json!({"uid": uid})).await;
    let metadata = expect_metadata(&mut ws, &uid).await;
    assert_eq!(metadata["trashedTs"], Value::Null);
    assert_eq!(metadata, answer["data"]["untrashObject"]["metadata"]);
    newer(&metadata);

    let answer = call(
        &server,
        "MoveObject",
        json!({"newFolderUid": uid_of(&folder), "newOwner": owner(),
        "objectType": "Notebook", "uid": uid}),
    )
    .await;
    let metadata = expect_metadata(&mut ws, &uid).await;
    assert_eq!(
        metadata["parent"],
        json!({"__typename": "FolderContainer", "folderUid": uid_of(&folder)})
    );
    assert_eq!(metadata, answer["data"]["moveObject"]["metadata"]);
    newer(&metadata);

    // A grab is answered but not pushed (see `ops::edit_access`).
    let answer = call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    let grabbed = answer["data"]["grabNotebookEditAccess"]["metadata"].clone();
    assert_eq!(grabbed["currentEditorUid"], json!(OWNER));
    newer(&grabbed);

    let answer = call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    // Releasing a notebook pushes its content first (see the next test).
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectContentUpdated"),
        "{update}"
    );
    assert_eq!(
        update["object"]["metadata"],
        answer["data"]["giveUpNotebookEditAccess"]["metadata"]
    );
    let metadata = expect_metadata(&mut ws, &uid).await;
    assert_eq!(metadata["currentEditorUid"], Value::Null);
    assert_eq!(
        metadata,
        answer["data"]["giveUpNotebookEditAccess"]["metadata"]
    );
    newer(&metadata);

    // Changing nothing (a second give-up, a move to the same folder) pushes nothing.
    call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    call(
        &server,
        "MoveObject",
        json!({"newFolderUid": uid_of(&folder), "newOwner": owner(),
        "objectType": "Notebook", "uid": uid}),
    )
    .await;
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn record_action_is_pushed_as_object_action_occurred() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let workflow = create_workflow(&server, None).await;
    let uid = uid_of(&workflow);
    settle(&server, &mut [&mut ws]).await;
    let answer = call(&server, "RecordObjectAction",
        json!({"action": "EXECUTED", "jsonData": null, "timestamp": "2026-12-20T10:00:00.000000Z", "uid": uid})).await;
    let history = &answer["data"]["recordObjectAction"]["history"];
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectActionOccurred"),
        "{update}"
    );
    assert_eq!(&update["history"], history);
    assert_eq!(update["history"]["uid"], json!(uid));
    assert!(
        is_wire_timestamp(
            update["history"]["latestProcessedAtTimestamp"]
                .as_str()
                .unwrap()
        ),
        "{update}"
    );
}

#[tokio::test]
async fn delete_pushes_one_object_deleted_per_descendant() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let top = create_folder(&server, "Top", None).await;
    let middle = create_folder(&server, "Middle", Some(&uid_of(&top))).await;
    let notebook = create_notebook(&server, "Deep", Some(&uid_of(&middle))).await;
    let workflow = create_workflow(&server, Some(&uid_of(&top))).await;
    let kept = create_notebook(&server, "Kept", None).await;
    settle(&server, &mut [&mut ws]).await;

    let answer = call(&server, "DeleteObject", json!({"uid": uid_of(&top)})).await;
    let mut listed: Vec<String> = answer["data"]["deleteObject"]["deletedUids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|uid| uid.as_str().unwrap().to_owned())
        .collect();
    listed.sort();
    let mut expected: Vec<String> = [&top, &middle, &notebook, &workflow]
        .into_iter()
        .map(uid_of)
        .collect();
    expected.sort();
    assert_eq!(listed, expected);
    let mut pushed = Vec::new();
    for _ in 0..expected.len() {
        let update = next_update(&mut ws).await;
        assert_eq!(update["__typename"], json!("ObjectDeleted"), "{update}");
        assert_eq!(update.as_object().unwrap().len(), 2, "{update}");
        pushed.push(update["objectUid"].as_str().unwrap().to_owned());
    }
    pushed.sort();
    assert_eq!(pushed, expected);
    expect_nothing_before_a_sentinel(&server, &mut ws).await;

    // Emptying the trash: the trashed folder and its child, not the kept notebook.
    let trashed = create_folder(&server, "Trashed", None).await;
    expect_content(&mut ws, "Folder", &trashed).await;
    let child = create_notebook(&server, "Child", Some(&uid_of(&trashed))).await;
    expect_content(&mut ws, "Notebook", &child).await;
    call(&server, "TrashObject", json!({"uid": uid_of(&trashed)})).await;
    expect_metadata(&mut ws, &uid_of(&trashed)).await;
    call(&server, "EmptyTrash", json!({"owner": owner()})).await;
    let mut pushed = Vec::new();
    for _ in 0..2 {
        let update = next_update(&mut ws).await;
        assert_eq!(update["__typename"], json!("ObjectDeleted"), "{update}");
        pushed.push(update["objectUid"].as_str().unwrap().to_owned());
    }
    pushed.sort();
    let mut expected = vec![uid_of(&trashed), uid_of(&child)];
    expected.sort();
    assert_eq!(pushed, expected);
    assert!(!pushed.contains(&uid_of(&kept)));
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn rejected_update_pushes_nothing() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let notebook = create_notebook(&server, "Runbook", None).await;
    let workflow = create_workflow(&server, None).await;
    settle(&server, &mut [&mut ws]).await;
    let stale = "2001-01-01T00:00:00.000000Z";

    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "lost text", "revisionTs": stale, "title": "T", "uid": uid_of(&notebook)}),
    )
    .await;
    assert_eq!(
        answer["data"]["updateNotebook"]["update"]["__typename"],
        json!("NotebookUpdateRejected"),
        "{answer}"
    );
    let answer = call(
        &server,
        "UpdateWorkflow",
        json!({"data": "{}", "revisionTs": stale, "uid": uid_of(&workflow)}),
    )
    .await;
    assert_eq!(
        answer["data"]["updateWorkflow"]["update"]["__typename"],
        json!("WorkflowUpdateRejected"),
        "{answer}"
    );
    // An update of a missing object is refused too.
    call(
        &server,
        "UpdateNotebook",
        json!({"data": "x", "revisionTs": null, "title": "T",
        "uid": "nb00000000000000000009"}),
    )
    .await;
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn reads_and_failed_operations_push_nothing() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let notebook = create_notebook(&server, "Runbook", None).await;
    settle(&server, &mut [&mut ws]).await;
    call(
        &server,
        "GetUpdatedCloudObjects",
        json!({"folders": [], "forceRefresh": true,
        "genericStringObjects": [], "notebooks": [], "workflows": []}),
    )
    .await;
    call(&server, "GetCloudObject", json!({"uid": uid_of(&notebook)})).await;
    // Bad variables: 400 and no change.
    let (status, _) = call_status(&server, "RecordObjectAction",
        json!({"action": "EXECUTED", "jsonData": null, "timestamp": "not a time", "uid": uid_of(&notebook)})).await;
    assert_eq!(status, 400);
    let (status, _) = call_status(&server, "TrashObject", json!({})).await;
    assert_eq!(status, 400);
    // Refused mutations: a move into a missing folder, a trash of a missing object.
    call(
        &server,
        "MoveObject",
        json!({"newFolderUid": "fo00000000000000000009", "newOwner": owner(),
        "objectType": "Notebook", "uid": uid_of(&notebook)}),
    )
    .await;
    call(
        &server,
        "TrashObject",
        json!({"uid": "nb00000000000000000009"}),
    )
    .await;
    // Trashing twice pushes once.
    call(&server, "TrashObject", json!({"uid": uid_of(&notebook)})).await;
    expect_metadata(&mut ws, &uid_of(&notebook)).await;
    call(&server, "TrashObject", json!({"uid": uid_of(&notebook)})).await;
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn sharing_refusal_pushes_nothing() {
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let notebook = create_notebook(&server, "Runbook", None).await;
    let workflow = create_workflow(&server, None).await;
    call(&server, "TrashObject", json!({"uid": uid_of(&workflow)})).await;
    settle(&server, &mut [&mut ws]).await;
    let (nb, wf) = (uid_of(&notebook), uid_of(&workflow));
    let team = json!({"uid": "team_uid", "type": "Team"});
    let cases = [
        (
            "AddObjectGuests",
            json!({"accessLevel": "Editor", "objectUid": nb, "userEmails": ["someone@example.com"]}),
        ),
        (
            "UpdateObjectGuests",
            json!({"accessLevel": "Viewer", "emails": ["someone@example.com"], "objectUid": nb}),
        ),
        (
            "RemoveObjectGuest",
            json!({"email": "someone@example.com", "objectUid": nb, "teamUid": null}),
        ),
        (
            "SetObjectLinkPermissions",
            json!({"accessLevel": "Viewer", "uid": nb}),
        ),
        ("RemoveObjectLinkPermissions", json!({"uid": nb})),
        ("LeaveObject", json!({"objectUid": nb})),
        ("TransferNotebookOwner", json!({"owner": team, "uid": nb})),
        ("TransferWorkflowOwner", json!({"owner": team, "uid": wf})),
        (
            "MoveObject",
            json!({"newFolderUid": null, "newOwner": team, "objectType": "Notebook", "uid": nb}),
        ),
        ("EmptyTrash", json!({"owner": team})),
    ];
    for (op, input) in cases {
        let answer = call(&server, op, input).await;
        let output = answer["data"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .clone();
        assert_eq!(
            output["error"]["message"],
            json!("Not available on this server."),
            "{op}: {answer}"
        );
    }
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn metadata_changes_reach_the_terminal_that_made_them() {
    // There is no connection id (sync §6): every subscriber gets every change,
    // the terminal that sent the mutation included. Finding 14: a notebook in
    // editing mode is trashed with GiveUpNotebookEditAccess and TrashObject at
    // once; whichever answer arrives last, the push with the newest metadata
    // timestamp carries the final state, trashed and without an editor.
    let server = start(None).await;
    let mut sender = subscribed(&server, None).await;
    let mut other = subscribed(&server, None).await;
    let notebook = create_released_notebook(&server, "Runbook").await;
    let uid = uid_of(&notebook);
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    settle(&server, &mut [&mut sender, &mut other]).await;

    let (give_up, trash) = tokio::join!(
        call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})),
        call(&server, "TrashObject", json!({"uid": uid})),
    );
    assert_eq!(
        give_up["data"]["giveUpNotebookEditAccess"]["__typename"],
        json!("UpdateNotebookEditAccessOutput")
    );
    assert_eq!(trash["data"]["trashObject"]["success"], json!(true));

    for ws in [&mut sender, &mut other] {
        // The give-up also pushes the released notebook's content; skip it.
        let mut metadata = Vec::new();
        while metadata.len() < 2 {
            let update = next_update(ws).await;
            if update["__typename"] == json!("ObjectContentUpdated") {
                assert_eq!(update["object"]["metadata"]["uid"], json!(uid), "{update}");
                continue;
            }
            assert_eq!(
                update["__typename"],
                json!("ObjectMetadataUpdated"),
                "{update}"
            );
            assert_eq!(update["metadata"]["uid"], json!(uid), "{update}");
            metadata.push(update["metadata"].clone());
        }
        // Concurrent requests may be pushed in either order; the terminal applies
        // only a newer metadata timestamp, so the newest push decides.
        let ts = |m: &Value| {
            Timestamp::parse_wire(m["metadataLastUpdatedTs"].as_str().unwrap()).unwrap()
        };
        assert_ne!(ts(&metadata[0]), ts(&metadata[1]));
        let newest = metadata.iter().max_by_key(|m| ts(m)).unwrap();
        assert!(
            is_wire_timestamp(newest["trashedTs"].as_str().unwrap()),
            "{newest}"
        );
        assert_eq!(newest["currentEditorUid"], Value::Null, "{newest}");
    }
    // The give-up answer may say "not trashed"; the newest push repairs that.
    let stored = server.drive.get(&uid).await.unwrap().unwrap();
    assert!(stored.trashed_ts.is_some());
}

#[tokio::test]
async fn notebook_content_is_not_pushed_while_it_is_held_for_editing() {
    // A terminal resets an open notebook's editor to every pushed content update,
    // dropping what was typed since its last save (at most 2 s, notebook.rs
    // SAVE_PERIOD). All terminals are the same user, so the edit lock does not
    // keep a second writer out. While a notebook is held, its content is
    // therefore not pushed: the editing terminal's next save is rejected as stale
    // and it shows its conflict banner with its text intact. The release pushes
    // the content then.
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let notebook = create_released_notebook(&server, "Runbook").await;
    let workflow = create_workflow(&server, None).await;
    let uid = uid_of(&notebook);
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    settle(&server, &mut [&mut ws]).await;

    // Held: an accepted update of the notebook is not pushed; other objects are.
    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "other writer", "revisionTs": notebook["metadata"]["revisionTs"],
        "title": "Runbook", "uid": uid}),
    )
    .await;
    let revision = answer["data"]["updateNotebook"]["update"]["revisionTs"].clone();
    assert!(revision.is_string(), "{answer}");
    call(
        &server,
        "UpdateWorkflow",
        json!({"data": r#"{"name":"b","command":"b"}"#,
        "revisionTs": workflow["metadata"]["revisionTs"], "uid": uid_of(&workflow)}),
    )
    .await;
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["object"]["__typename"],
        json!("Workflow"),
        "{update}"
    );
    // The editing terminal's save, based on the old revision, is rejected with the stored copy.
    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "editor text", "revisionTs": notebook["metadata"]["revisionTs"],
        "title": "Runbook", "uid": uid}),
    )
    .await;
    let rejected = &answer["data"]["updateNotebook"]["update"];
    assert_eq!(
        rejected["__typename"],
        json!("NotebookUpdateRejected"),
        "{answer}"
    );
    assert_eq!(
        rejected["conflictingNotebook"]["data"],
        json!("other writer")
    );
    expect_nothing_before_a_sentinel(&server, &mut ws).await;

    // Released: the current content, then the metadata.
    call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectContentUpdated"),
        "{update}"
    );
    assert_eq!(update["object"]["data"], json!("other writer"));
    assert_eq!(update["object"]["metadata"]["revisionTs"], revision);
    assert_eq!(
        update["object"]["metadata"]["currentEditorUid"],
        Value::Null
    );
    let metadata = expect_metadata(&mut ws, &uid).await;
    assert_eq!(metadata["currentEditorUid"], Value::Null);

    // Not held: pushed at once.
    call(
        &server,
        "UpdateNotebook",
        json!({"data": "third", "revisionTs": revision, "title": "Runbook", "uid": uid}),
    )
    .await;
    let update = next_update(&mut ws).await;
    assert_eq!(update["object"]["data"], json!("third"), "{update}");
}

#[tokio::test]
async fn two_holders_one_give_up_keeps_content_withheld() {
    // Every terminal is the same user: two terminals editing one notebook both
    // grab it. The first give-up must not release it for the other.
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let notebook = create_released_notebook(&server, "Runbook").await;
    let uid = uid_of(&notebook);
    settle(&server, &mut [&mut ws]).await;
    let held = call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    let held = held["data"]["grabNotebookEditAccess"]["metadata"].clone();
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;

    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "first", "revisionTs": notebook["metadata"]["revisionTs"],
        "title": "Runbook", "uid": uid}),
    )
    .await;
    let revision = answer["data"]["updateNotebook"]["update"]["revisionTs"].clone();
    // One terminal leaves: it is told it no longer edits; the store stays held.
    let answer = call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    let metadata = &answer["data"]["giveUpNotebookEditAccess"]["metadata"];
    assert_eq!(metadata["currentEditorUid"], Value::Null, "{answer}");
    assert_eq!(
        metadata["metadataLastUpdatedTs"],
        held["metadataLastUpdatedTs"]
    );
    assert!(
        server
            .drive
            .get(&uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );
    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "second", "revisionTs": revision,
        "title": "Runbook", "uid": uid}),
    )
    .await;
    let revision = answer["data"]["updateNotebook"]["update"]["revisionTs"].clone();
    expect_nothing_before_a_sentinel(&server, &mut ws).await;

    // The other leaves too: the content is pushed once, then the metadata.
    call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    let update = next_update(&mut ws).await;
    assert_eq!(
        update["__typename"],
        json!("ObjectContentUpdated"),
        "{update}"
    );
    assert_eq!(update["object"]["data"], json!("second"));
    assert_eq!(update["object"]["metadata"]["revisionTs"], revision);
    let metadata = expect_metadata(&mut ws, &uid).await;
    assert_eq!(metadata["currentEditorUid"], Value::Null);
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn creator_give_up_does_not_release_another_holder() {
    // The creating terminal marks itself as the editor without a grab and gives
    // the notebook up when its pane closes; the create counts that hold.
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    // A creates N: pushed, so that other terminals list it, naming no editor.
    let notebook = create_notebook(&server, "Runbook", None).await;
    let uid = uid_of(&notebook);
    expect_content(&mut ws, "Notebook", &notebook).await;
    // A keeps editing; its saves are not pushed.
    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "a1", "revisionTs": notebook["metadata"]["revisionTs"],
        "title": "Runbook", "uid": uid}),
    )
    .await;
    let revision = answer["data"]["updateNotebook"]["update"]["revisionTs"].clone();
    // B opens N from its panel, which grabs.
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "a2", "revisionTs": revision,
        "title": "Runbook", "uid": uid}),
    )
    .await;
    let revision = answer["data"]["updateNotebook"]["update"]["revisionTs"].clone();
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
    // A closes its pane: its give-up must not release B's hold.
    let answer = call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    assert_eq!(
        answer["data"]["giveUpNotebookEditAccess"]["metadata"]["currentEditorUid"],
        Value::Null
    );
    assert!(
        server
            .drive
            .get(&uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );
    // Another save (drivecheck, or A's last one) is still not pushed into B's editor.
    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "a3", "revisionTs": revision,
        "title": "Runbook", "uid": uid}),
    )
    .await;
    let revision = answer["data"]["updateNotebook"]["update"]["revisionTs"].clone();
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
    // B leaves: the content is pushed once, then the metadata.
    call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    let update = next_update(&mut ws).await;
    assert_eq!(update["object"]["data"], json!("a3"), "{update}");
    assert_eq!(update["object"]["metadata"]["revisionTs"], revision);
    assert_eq!(
        expect_metadata(&mut ws, &uid).await["currentEditorUid"],
        Value::Null
    );
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn ai_document_and_imported_notebooks_are_not_held_by_their_creator() {
    // Created without a pane that would give them up: an agent's plan document,
    // an imported notebook, and one from a tool such as drivecheck.
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let inputs = [
        json!({"aiDocumentId": "AIDocument-1", "conversationId": null, "entrypoint": "Unknown"}),
        json!({"aiDocumentId": null, "conversationId": null, "entrypoint": "ImportModal"}),
        json!({"aiDocumentId": null, "conversationId": null, "entrypoint": "DriveIndex"}),
    ];
    for (n, mut input) in inputs.into_iter().enumerate() {
        input["data"] = json!("v1");
        input["initialFolderId"] = Value::Null;
        input["owner"] = owner();
        input["title"] = json!(format!("plan {n}"));
        let notebook = create(&server, "CreateNotebook", input).await;
        let uid = uid_of(&notebook);
        assert_eq!(
            notebook["metadata"]["currentEditorUid"],
            Value::Null,
            "{notebook}"
        );
        expect_content(&mut ws, "Notebook", &notebook).await;
        assert!(
            !server
                .drive
                .get(&uid)
                .await
                .unwrap()
                .unwrap()
                .current_editor
        );
        // Its later updates are pushed.
        let answer = call(
            &server,
            "UpdateNotebook",
            json!({"data": "v2", "revisionTs": notebook["metadata"]["revisionTs"],
            "title": format!("plan {n}"), "uid": uid}),
        )
        .await;
        assert_eq!(
            answer["data"]["updateNotebook"]["update"]["__typename"],
            json!("ObjectUpdateSuccess"),
            "{answer}"
        );
        let update = next_update(&mut ws).await;
        assert_eq!(update["object"]["metadata"]["uid"], json!(uid), "{update}");
        assert_eq!(update["object"]["data"], json!("v2"), "{update}");
    }
    expect_nothing_before_a_sentinel(&server, &mut ws).await;
}

#[tokio::test]
async fn holds_are_cleared_when_the_last_socket_closes() {
    let server = start(None).await;
    let mut first = subscribed(&server, None).await;
    let notebook = create_notebook(&server, "Runbook", None).await;
    let uid = uid_of(&notebook);
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    // A second socket closing leaves a connection open: the hold stays.
    let mut second = subscribed(&server, None).await;
    second.close(None).await.unwrap();
    while next_frame(&mut second).await != Frame::End {}
    settle(&server, &mut [&mut first]).await;
    assert!(
        server
            .drive
            .get(&uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );

    // The last one closing clears it (a terminal killed while editing never gives up).
    first.close(None).await.unwrap();
    while next_frame(&mut first).await != Frame::End {}
    let deadline = Instant::now() + Duration::from_secs(5);
    while server
        .drive
        .get(&uid)
        .await
        .unwrap()
        .unwrap()
        .current_editor
    {
        assert!(Instant::now() < deadline, "the hold was not cleared");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Content is pushed again, and one grab and one give-up release it.
    let mut ws = subscribed(&server, None).await;
    let answer = call(
        &server,
        "UpdateNotebook",
        json!({"data": "pushed", "revisionTs": null, "title": "Runbook", "uid": uid}),
    )
    .await;
    assert_eq!(
        answer["data"]["updateNotebook"]["update"]["__typename"],
        json!("ObjectUpdateSuccess")
    );
    let update = next_update(&mut ws).await;
    assert_eq!(update["object"]["data"], json!("pushed"), "{update}");
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    call(&server, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    assert_eq!(
        next_update(&mut ws).await["__typename"],
        json!("ObjectContentUpdated")
    );
    expect_metadata(&mut ws, &uid).await;
}

#[tokio::test]
async fn sockets_without_connection_init_do_not_count_for_the_holds() {
    let server = start(None).await;
    let mut first = subscribed(&server, None).await;
    let notebook = create_notebook(&server, "Runbook", None).await;
    let uid = uid_of(&notebook);
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    // A silent socket opening and closing beside an acknowledged one keeps the hold.
    let mut passing = connect(&server).await;
    passing.close(None).await.unwrap();
    while next_frame(&mut passing).await != Frame::End {}
    settle(&server, &mut [&mut first]).await;
    assert!(
        server
            .drive
            .get(&uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );

    // The last acknowledged one leaving clears the holds although a silent socket is open.
    let mut silent = connect(&server).await;
    first.close(None).await.unwrap();
    while next_frame(&mut first).await != Frame::End {}
    let deadline = Instant::now() + Duration::from_secs(2);
    while server
        .drive
        .get(&uid)
        .await
        .unwrap()
        .unwrap()
        .current_editor
    {
        assert!(Instant::now() < deadline, "the hold was not cleared");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        timeout(Duration::from_millis(10), silent.next())
            .await
            .is_err(),
        "the silent socket was closed already"
    );
}

#[tokio::test]
async fn a_socket_without_connection_init_does_not_clear_holds_taken_over_http() {
    // No acknowledged terminal is connected; the hold was taken over HTTP alone.
    let server = start(None).await;
    let notebook = create_notebook(&server, "Runbook", None).await;
    let uid = uid_of(&notebook);
    call(&server, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    // A peer that never sends connection_init connects and drops.
    let mut silent = connect(&server).await;
    silent.close(None).await.unwrap();
    while next_frame(&mut silent).await != Frame::End {}
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        assert!(
            server
                .drive
                .get(&uid)
                .await
                .unwrap()
                .unwrap()
                .current_editor,
            "the hold was cleared"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn push_is_not_sent_before_the_http_answer_is_ready() {
    // The push waits PUSH_DELAY (200 ms) after the answer was built, so that it
    // does not reach the terminal that sent the mutation before its answer
    // (sync §6, UNKNOWN 12; plan, Task 6 findings).
    let server = start(None).await;
    let mut ws = subscribed(&server, None).await;
    let started = Instant::now();
    let notebook = create_notebook(&server, "Runbook", None).await;
    let answered = started.elapsed();
    // The answer is complete, and nothing has been pushed yet.
    assert!(
        timeout(Duration::from_millis(50), next_frame(&mut ws))
            .await
            .is_err(),
        "pushed before the answer"
    );
    expect_content(&mut ws, "Notebook", &notebook).await;
    let pushed = started.elapsed();
    assert!(
        pushed >= Duration::from_millis(200),
        "pushed after {pushed:?} (answered after {answered:?})"
    );
    // Committed by the time it is pushed.
    let stored = server
        .drive
        .get(&uid_of(&notebook))
        .await
        .unwrap()
        .expect("pushed before commit");
    assert_eq!(
        notebook["metadata"]["revisionTs"],
        json!(stored.revision.to_wire())
    );
}
