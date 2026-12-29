//! The Drive live-update websocket: `GET /graphql/v2` speaking `graphql-transport-ws`
//! (docs/research/drive-sync-notes.md §4, "sync").
//!
//! A connection goes through two phases:
//! 1. [`await_init`]: unauthenticated. The server sends nothing and delivers no change
//!    until a `connection_init` with the right token arrives (the upgrade itself
//!    carries no `Authorization` header, sync §4.2); a wrong or missing token closes
//!    with 4403, no `connection_init` within 3 s with 4408 (the terminal sends it at
//!    once). At most `MAX_WAITING` sockets wait in this phase; they do not count as
//!    connections, neither for `MAX_CONNECTIONS` nor for clearing the edit holds.
//! 2. [`serve`]: acknowledged. Each `subscribe` is followed by a `TeamMembershipsChanged`
//!    nudge that makes the terminal re-poll (sync §4.9); then every change published to
//!    the hub goes to every subscription as a `next` message (sync §4.5). The server
//!    sends a protocol `ping` every 25 s and drops a peer that missed two.
//!
//! Every orderly end the server chooses (shutdown, a connection that fell behind the
//! hub, a silent peer) sends `complete` for each subscription and then a Close frame
//! with code 1000: the terminal treats that as a successful end and reconnects with
//! a fresh retry budget (sync §4.8).
//!
//! Nothing here logs the token, the `connection_init` payload or a change.

use std::time::Duration;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::time::{interval_at, sleep, timeout, Instant, MissedTickBehavior};

use super::hub::{Slot, Waiting};
use super::wire::{action_history_json, metadata_json, typed_object_json, typename};
use super::{Change, Timestamp};
use crate::http::{log_field, token_matches, AppState, Throttle, TOKEN_REJECTIONS};

/// The only subprotocol spoken (sync §4.2).
pub const PROTOCOL: &str = "graphql-transport-ws";
/// The one subscription the terminal opens (sync §4.4).
const OPERATION: &str = "GetWarpDriveUpdates";
/// How long an upgraded socket may stay without `connection_init`.
const INIT_TIMEOUT: Duration = Duration::from_secs(3);
/// How often the server sends a protocol `ping`.
const PING_INTERVAL: Duration = Duration::from_secs(25);
/// Pings that may go unanswered; the connection is dropped when one more is due.
const MISSED_PONGS: u32 = 2;
/// How long one frame may take to leave; a peer that stops reading is dropped.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to wait for the peer's Close after sending ours.
const CLOSE_GRACE: Duration = Duration::from_secs(1);
/// Largest message accepted from a client; `subscribe` is about 13 KB.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
/// Subscriptions one connection may hold; the terminal opens one.
const MAX_SUBSCRIPTIONS: usize = 8;

/// Refusals of connections over the connection limit.
static FULL_REJECTIONS: Throttle = Throttle::new(Duration::from_secs(60));
/// Refusals of upgrades: malformed, without the subprotocol, or over the waiting limit.
static UPGRADE_REFUSALS: Throttle = Throttle::new(Duration::from_secs(60));
/// Sockets that ended before they were acknowledged.
static ENDED_BEFORE_ACK: Throttle = Throttle::new(Duration::from_secs(60));

/// `GET /graphql/v2`. Admission (Origin, `Sec-Fetch-Site`, Host) was checked by the
/// `authenticate` middleware, which lets the upgrade through without a bearer header.
pub async fn upgrade(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let upgrade = match upgrade {
        Ok(upgrade) => upgrade,
        Err(_) if !headers.contains_key(header::UPGRADE) => {
            // A plain GET is as unknown as any other request.
            tracing::warn!("unhandled method=GET path=/graphql/v2 operation=-");
            return StatusCode::NOT_FOUND.into_response();
        }
        Err(rejection) => {
            if UPGRADE_REFUSALS.due(std::time::Instant::now()) {
                tracing::warn!(
                    "drive_ws refused: {} (reported at most once a minute)",
                    log_field(&rejection.body_text())
                );
            }
            return rejection.into_response();
        }
    };
    let upgrade = upgrade
        .protocols([PROTOCOL])
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES);
    if upgrade.selected_protocol().is_none() {
        if UPGRADE_REFUSALS.due(std::time::Instant::now()) {
            tracing::warn!(
                "drive_ws refused: the {PROTOCOL} subprotocol was not offered (reported at most once a minute)"
            );
        }
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(waiting) = state.hub.try_connect() else {
        if state.hub.is_shutting_down() {
            tracing::info!("drive_ws refused: shutting down");
        } else if UPGRADE_REFUSALS.due(std::time::Instant::now()) {
            tracing::warn!(
                "drive_ws refused: too many sockets waiting for connection_init (reported at most once a minute)"
            );
        }
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade
        .on_failed_upgrade(|err| tracing::debug!("drive_ws upgrade failed: {err}"))
        .on_upgrade(move |socket| connection(socket, state, waiting))
}

/// The `next` message carrying `change` to subscription `subscription_id` (sync §4.5).
pub fn message_json(subscription_id: &str, change: &Change) -> Value {
    next_json(subscription_id, update_json(change))
}

fn update_json(change: &Change) -> Value {
    match change {
        Change::Content(object) => json!({
            "__typename": "ObjectContentUpdated",
            "lastEditor": null,
            "object": typed_object_json(object),
        }),
        Change::Metadata(object) => json!({
            "__typename": "ObjectMetadataUpdated",
            "metadata": metadata_json(object),
        }),
        Change::Deleted(uid) => json!({
            "__typename": "ObjectDeleted",
            "objectUid": uid,
        }),
        Change::Action { uid, history } => {
            // A recorded action always leaves a processed history; an empty one would
            // be dropped by the terminal with a warning, which is all it deserves.
            let history = action_history_json(history).unwrap_or_else(|| {
                json!({
                    "actions": [],
                    "latestProcessedAtTimestamp": null,
                    "latestTimestamp": null,
                    "objectType": typename(history.kind),
                    "uid": uid,
                })
            });
            json!({"__typename": "ObjectActionOccurred", "history": history})
        }
    }
}

/// The re-poll nudge: `TeamMembershipsChanged` makes the terminal send
/// `GetWorkspacesMetadataForUser` and `GetUpdatedCloudObjects` at once (sync §4.9).
/// It carries no team data; the terminal ignores the timestamp.
fn nudge_json(subscription_id: &str, ts: Timestamp) -> Value {
    next_json(
        subscription_id,
        json!({"__typename": "TeamMembershipsChanged", "teamMembershipsLastUpdatedTs": ts.to_wire()}),
    )
}

fn next_json(subscription_id: &str, update: Value) -> Value {
    json!({"id": subscription_id, "type": "next", "payload": {"data": {"warpDriveUpdates": update}}})
}

fn complete_json(subscription_id: &str) -> Value {
    json!({"id": subscription_id, "type": "complete"})
}

/// A message from the client. The payload is read, never logged.
#[derive(Deserialize)]
struct Incoming {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    payload: Option<Value>,
}

/// How the server ends a connection.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Closing {
    code: u16,
    reason: &'static str,
}

const SHUTTING_DOWN: Closing = Closing {
    code: 1000,
    reason: "server shutting down",
};
const FELL_BEHIND: Closing = Closing {
    code: 1000,
    reason: "fell behind, poll again",
};
const NO_PONG: Closing = Closing {
    code: 1000,
    reason: "no pong",
};
const INIT_TIMED_OUT: Closing = Closing {
    code: 4408,
    reason: "Connection initialisation timeout",
};
const FORBIDDEN: Closing = Closing {
    code: 4403,
    reason: "Forbidden",
};
const INVALID: Closing = Closing {
    code: 4400,
    reason: "Invalid message received",
};
const TOO_MANY_INITS: Closing = Closing {
    code: 4429,
    reason: "Too many initialisation requests",
};
/// The connection limit was reached when this socket's `connection_init` arrived:
/// 1013 "Try Again Later", the websocket counterpart of the upgrade's 503. The
/// terminal counts both as a failed attempt and retries after 25-40 s (sync §4.8).
const TOO_MANY_CONNECTIONS: Closing = Closing {
    code: 1013,
    reason: "Too many connections",
};
const DUPLICATE_ID: Closing = Closing {
    code: 4409,
    reason: "Subscriber already exists",
};
const TOO_MANY_SUBSCRIPTIONS: Closing = Closing {
    code: 4400,
    reason: "Too many subscriptions",
};

/// One upgraded socket, from upgrade to close. `waiting` holds its place among the
/// sockets waiting for `connection_init` until it is acknowledged or ends.
async fn connection(mut socket: WebSocket, state: AppState, waiting: Waiting) {
    tracing::debug!("drive_ws connected");
    let slot = match await_init(&mut socket, &state).await {
        Ok(slot) => slot,
        Err(ending) => {
            if let Some(closing) = ending {
                close(&mut socket, closing).await;
            }
            drop(waiting);
            log_end_before_ack(ending);
            return;
        }
    };
    drop(waiting);
    match serve(&mut socket, &state).await {
        Some(closing) => {
            close(&mut socket, closing).await;
            tracing::info!(
                "drive_ws closed code={} reason={}",
                closing.code,
                closing.reason
            );
        }
        None => tracing::info!("drive_ws closed by the client"),
    }
    release(slot, &state).await;
}

/// A peer without the token can end sockets as fast as it opens them, so these
/// lines are throttled; the shutdown's are not.
fn log_end_before_ack(ending: Option<Closing>) {
    match ending {
        Some(closing) if closing == SHUTTING_DOWN => {
            tracing::info!(
                "drive_ws closed code={} reason={}",
                closing.code,
                closing.reason
            );
        }
        _ if !ENDED_BEFORE_ACK.due(std::time::Instant::now()) => {}
        Some(closing) => tracing::info!(
            "drive_ws closed code={} reason={} (reported at most once a minute)",
            closing.code,
            closing.reason
        ),
        None => tracing::info!(
            "drive_ws closed by the client before connection_init (reported at most once a minute)"
        ),
    }
}

/// Gives an acknowledged connection's slot back.
async fn release(slot: Slot, state: &AppState) {
    drop(slot);
    // Nobody left to receive a push: forget the edit holds, including those of
    // terminals that were killed while editing (plan, Task 6 finding 22).
    // Checked again with the store locked, so that a connection and grab that
    // arrive in between keep their hold.
    if state.hub.open_connections() == 0 {
        let hub = state.hub.clone();
        match state
            .drive
            .clear_holds_if(move || hub.open_connections() == 0)
            .await
        {
            Ok(None | Some(0)) => {}
            Ok(Some(cleared)) => {
                tracing::info!("drive_ws last connection closed; cleared {cleared} edit holds")
            }
            Err(_) => tracing::warn!("drive_ws could not clear the edit holds"),
        }
    }
}

/// Phase 1: wait for a valid `connection_init`, take a connection slot and answer
/// with `connection_ack`. Nothing is sent before that. `Err(None)` means the peer
/// went away.
async fn await_init(socket: &mut WebSocket, state: &AppState) -> Result<Slot, Option<Closing>> {
    let deadline = sleep(INIT_TIMEOUT);
    tokio::pin!(deadline);
    let shutdown = state.hub.shutting_down();
    tokio::pin!(shutdown);
    loop {
        let message = tokio::select! {
            () = &mut shutdown => return Err(Some(SHUTTING_DOWN)),
            () = &mut deadline => return Err(Some(INIT_TIMED_OUT)),
            message = socket.recv() => message,
        };
        let text = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Err(None),
            // Ping frames are answered by the websocket layer; anything else waits.
            Some(Ok(_)) => continue,
        };
        // Before `connection_init` every other message is ignored, unanswered.
        let Ok(incoming) = serde_json::from_str::<Incoming>(text.as_str()) else {
            continue;
        };
        if incoming.kind != "connection_init" {
            continue;
        }
        if !authorized(state, incoming.payload.as_ref()) {
            if TOKEN_REJECTIONS.due(std::time::Instant::now()) {
                tracing::warn!(
                    "drive_ws rejected: bad or missing token (reported at most once a minute)"
                );
            }
            return Err(Some(FORBIDDEN));
        }
        let Some(slot) = state.hub.try_acknowledge() else {
            if state.hub.is_shutting_down() {
                return Err(Some(SHUTTING_DOWN));
            }
            if FULL_REJECTIONS.due(std::time::Instant::now()) {
                tracing::warn!(
                    "drive_ws refused: too many connections (reported at most once a minute)"
                );
            }
            return Err(Some(TOO_MANY_CONNECTIONS));
        };
        if send_json(socket, &json!({"type": "connection_ack"}))
            .await
            .is_err()
        {
            release(slot, state).await;
            return Err(None);
        }
        tracing::debug!("drive_ws acknowledged");
        return Ok(slot);
    }
}

/// True when the server has no token, or the payload's `authorization` (key in any
/// case) is `Bearer <token>`, compared in constant time like the HTTP header.
fn authorized(state: &AppState, payload: Option<&Value>) -> bool {
    let config = state.live.config();
    let Some(expected) = &config.token else {
        return true;
    };
    let presented = payload
        .and_then(Value::as_object)
        .and_then(|map| {
            map.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case("authorization"))
        })
        .and_then(|(_, value)| value.as_str())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    token_matches(presented, expected)
}

/// What woke the acknowledged connection up. Lives for one loop turn, so its size
/// does not matter.
#[allow(clippy::large_enum_variant)]
enum Event {
    Shutdown,
    Change(Result<Change, RecvError>),
    PingDue,
    Message(Option<Result<Message, axum::Error>>),
}

/// The acknowledged connection's subscriptions.
#[derive(Default)]
struct Subscriptions {
    ids: Vec<String>,
    /// Subscribed to the hub while at least one subscription is open.
    changes: Option<broadcast::Receiver<Change>>,
}

/// What to do after a client message.
enum Flow {
    Continue,
    End(Option<Closing>),
}

/// Phase 2: serve subscriptions until the server or the client ends the connection.
/// Returns how to close it, `None` when the peer went away.
async fn serve(socket: &mut WebSocket, state: &AppState) -> Option<Closing> {
    let mut subscriptions = Subscriptions::default();
    let mut pings = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut awaiting_pong = false;
    let mut missed = 0;
    let shutdown = state.hub.shutting_down();
    tokio::pin!(shutdown);
    loop {
        let event = tokio::select! {
            () = &mut shutdown => Event::Shutdown,
            change = next_change(&mut subscriptions.changes) => Event::Change(change),
            _ = pings.tick() => Event::PingDue,
            message = socket.recv() => Event::Message(message),
        };
        match event {
            Event::Shutdown => {
                return end_subscriptions(socket, &subscriptions, SHUTTING_DOWN).await
            }
            Event::Change(Ok(change)) => {
                for id in &subscriptions.ids {
                    send_json(socket, &message_json(id, &change)).await.ok()?;
                }
            }
            Event::Change(Err(RecvError::Lagged(skipped))) => {
                tracing::warn!("drive_ws fell behind by {skipped} changes; closing so that the terminal polls again");
                return end_subscriptions(socket, &subscriptions, FELL_BEHIND).await;
            }
            Event::Change(Err(RecvError::Closed)) => {
                return end_subscriptions(socket, &subscriptions, SHUTTING_DOWN).await;
            }
            Event::PingDue => {
                if awaiting_pong {
                    missed += 1;
                }
                if missed >= MISSED_PONGS {
                    tracing::info!("drive_ws peer missed {missed} pongs");
                    return end_subscriptions(socket, &subscriptions, NO_PONG).await;
                }
                send_json(socket, &json!({"type": "ping"})).await.ok()?;
                awaiting_pong = true;
            }
            Event::Message(None | Some(Err(_)) | Some(Ok(Message::Close(_)))) => return None,
            Event::Message(Some(Ok(message))) => {
                // Any frame shows that the peer is alive.
                awaiting_pong = false;
                missed = 0;
                let flow = match message {
                    Message::Text(text) => {
                        on_text(socket, state, &mut subscriptions, text.as_str()).await
                    }
                    Message::Binary(_) => Flow::End(Some(INVALID)),
                    _ => Flow::Continue,
                };
                if let Flow::End(ending) = flow {
                    return ending;
                }
            }
        }
    }
}

/// The next change for this connection; never resolves without a subscription.
async fn next_change(
    changes: &mut Option<broadcast::Receiver<Change>>,
) -> Result<Change, RecvError> {
    match changes {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// A text message from an acknowledged client.
async fn on_text(
    socket: &mut WebSocket,
    state: &AppState,
    subscriptions: &mut Subscriptions,
    text: &str,
) -> Flow {
    let Ok(incoming) = serde_json::from_str::<Incoming>(text) else {
        return Flow::End(Some(INVALID));
    };
    let sent = match incoming.kind.as_str() {
        "ping" => send_json(socket, &json!({"type": "pong"})).await,
        "pong" => Ok(()),
        "connection_init" => return Flow::End(Some(TOO_MANY_INITS)),
        "subscribe" => return on_subscribe(socket, state, subscriptions, incoming).await,
        "complete" => {
            if let Some(Value::String(id)) = &incoming.id {
                subscriptions.ids.retain(|open| open != id);
                if subscriptions.ids.is_empty() {
                    subscriptions.changes = None;
                }
            }
            Ok(())
        }
        _ => return Flow::End(Some(INVALID)),
    };
    match sent {
        Ok(()) => Flow::Continue,
        Err(()) => Flow::End(None),
    }
}

/// `subscribe`: open the subscription, then nudge the terminal to poll, so that
/// nothing committed before the hub subscription is missed.
async fn on_subscribe(
    socket: &mut WebSocket,
    state: &AppState,
    subscriptions: &mut Subscriptions,
    incoming: Incoming,
) -> Flow {
    let Some(Value::String(id)) = incoming.id else {
        return Flow::End(Some(INVALID));
    };
    if subscriptions.ids.contains(&id) {
        return Flow::End(Some(DUPLICATE_ID));
    }
    if subscriptions.ids.len() >= MAX_SUBSCRIPTIONS {
        return Flow::End(Some(TOO_MANY_SUBSCRIPTIONS));
    }
    let operation = incoming
        .payload
        .as_ref()
        .and_then(|payload| payload.get("operationName"));
    match operation {
        None | Some(Value::Null) => {}
        Some(Value::String(name)) if name == OPERATION => {}
        Some(other) => {
            let shown = other
                .as_str()
                .map(log_field)
                .unwrap_or_else(|| "-".to_owned());
            tracing::warn!("unhandled method=WS path=/graphql/v2 operation={shown}");
            let error = json!({"id": id, "type": "error", "payload": [{"message": "Unknown subscription."}]});
            return match send_json(socket, &error).await {
                Ok(()) => Flow::Continue,
                Err(()) => Flow::End(None),
            };
        }
    }
    if subscriptions.changes.is_none() {
        subscriptions.changes = Some(state.hub.subscribe());
    }
    let nudge = nudge_json(&id, state.drive.now());
    subscriptions.ids.push(id);
    match send_json(socket, &nudge).await {
        Ok(()) => Flow::Continue,
        Err(()) => Flow::End(None),
    }
}

/// `complete` for every open subscription, then `closing`; `None` if the peer is gone.
async fn end_subscriptions(
    socket: &mut WebSocket,
    subscriptions: &Subscriptions,
    closing: Closing,
) -> Option<Closing> {
    for id in &subscriptions.ids {
        send_json(socket, &complete_json(id)).await.ok()?;
    }
    Some(closing)
}

/// Sends a Close frame, then waits briefly for the peer's, so that unread data
/// on our side does not turn the close into a reset that loses our last frames.
async fn close(socket: &mut WebSocket, closing: Closing) {
    let frame = CloseFrame {
        code: closing.code,
        reason: closing.reason.into(),
    };
    if send(socket, Message::Close(Some(frame))).await.is_err() {
        return;
    }
    let _ = timeout(CLOSE_GRACE, async {
        while let Some(Ok(_)) = socket.recv().await {}
    })
    .await;
}

async fn send_json(socket: &mut WebSocket, value: &Value) -> Result<(), ()> {
    send(socket, Message::text(value.to_string())).await
}

/// Sends one frame; a peer that does not take it within `SEND_TIMEOUT` is gone.
async fn send(socket: &mut WebSocket, message: Message) -> Result<(), ()> {
    match timeout(SEND_TIMEOUT, socket.send(message)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) | Err(_) => Err(()),
    }
}
