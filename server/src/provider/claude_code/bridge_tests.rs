use std::time::Duration;

use super::*;

fn tools() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "run_shell_command".into(),
            description: "Runs a command.".into(),
            parameters: json!({"type": "object", "properties": {"command": {"type": "string"}}}),
        },
        ToolSpec {
            name: "grep".into(),
            description: "Searches.".into(),
            parameters: json!({"type": "object"}),
        },
    ]
}

/// reqwest is built without its `json` feature.
trait JsonBody {
    fn json_body(self, body: &Value) -> Self;
}

impl JsonBody for reqwest::RequestBuilder {
    fn json_body(self, body: &Value) -> Self {
        self.header("content-type", "application/json").body(body.to_string())
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// The session's secret, read back from its mcp-config.
fn secret(session: &Session) -> String {
    let config: Value = serde_json::from_str(&session.mcp_config()).unwrap();
    let header = config["mcpServers"]["zischt"]["headers"]["Authorization"].as_str().unwrap();
    header.strip_prefix("Bearer ").unwrap().to_owned()
}

async fn post(session: &Session, auth: Option<&str>, body: Value) -> reqwest::Response {
    let mut request = client().post(session.url()).json_body(&body);
    if let Some(auth) = auth {
        request = request.bearer_auth(auth);
    }
    request.send().await.unwrap()
}

async fn rpc(session: &Session, body: Value) -> (StatusCode, Value) {
    let response = post(session, Some(&secret(session)), body).await;
    let status = StatusCode::from_u16(response.status().as_u16()).unwrap();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_mcp_config_names_a_loopback_url_with_a_random_path_and_secret() {
    let bridge = Bridge::new();
    let a = bridge.session(&tools()).await.unwrap();
    let b = bridge.session(&tools()).await.unwrap();
    let config: Value = serde_json::from_str(&a.mcp_config()).unwrap();
    let server = &config["mcpServers"]["zischt"];
    assert_eq!(server["type"], "http");
    let url = server["url"].as_str().unwrap();
    let prefix = format!("http://127.0.0.1:{}/mcp/", a.port());
    let id = url.strip_prefix(&prefix).unwrap_or_else(|| panic!("{url}"));
    assert_eq!(id.len(), 64);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(secret(&a).len(), 64);
    // One listener for both, other ids and secrets.
    assert_eq!(a.port(), b.port());
    assert_ne!(a.url(), b.url());
    assert_ne!(secret(&a), secret(&b));
    assert_eq!(bridge.sessions(), 2);
    drop(a);
    assert_eq!(bridge.sessions(), 1);
}

#[tokio::test]
async fn the_listener_is_bound_to_127_0_0_1_only() {
    let bridge = Bridge::new();
    let session = bridge.session(&[]).await.unwrap();
    assert!(client().post(session.url()).send().await.is_ok());
    // A wildcard listener would accept on any loopback address; this one
    // refuses 127.0.0.2.
    let other = tokio::net::TcpStream::connect(("127.0.0.2", session.port())).await;
    assert!(other.is_err(), "the bridge accepts on 127.0.0.2");
}

#[tokio::test]
async fn an_unknown_session_is_404_and_a_wrong_or_missing_secret_401() {
    let bridge = Bridge::new();
    let session = bridge.session(&tools()).await.unwrap();
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let unknown = format!("http://127.0.0.1:{}/mcp/{}", session.port(), "0".repeat(64));
    let response = client().post(&unknown).bearer_auth(secret(&session)).json_body(&ping).send().await.unwrap();
    assert_eq!(response.status().as_u16(), 404);
    let other = client().post(format!("http://127.0.0.1:{}/elsewhere", session.port())).send().await.unwrap();
    assert_eq!(other.status().as_u16(), 404);
    assert_eq!(post(&session, None, ping.clone()).await.status().as_u16(), 401);
    assert_eq!(post(&session, Some("wrong"), ping.clone()).await.status().as_u16(), 401);
    let bare = client()
        .post(session.url())
        .header("authorization", secret(&session))
        .json_body(&ping)
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status().as_u16(), 401);
    assert_eq!(post(&session, Some(&secret(&session)), ping).await.status().as_u16(), 200);
}

#[tokio::test]
async fn browser_requests_are_refused() {
    let bridge = Bridge::new();
    let session = bridge.session(&tools()).await.unwrap();
    for (name, value) in [("origin", "http://evil.example"), ("origin", "null"), ("sec-fetch-site", "cross-site")] {
        let response = client()
            .post(session.url())
            .bearer_auth(secret(&session))
            .header(name, value)
            .json_body(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 403, "{name}");
        let elsewhere = client()
            .get(format!("http://127.0.0.1:{}/x", session.port()))
            .header(name, value)
            .send()
            .await
            .unwrap();
        assert_eq!(elsewhere.status().as_u16(), 403, "{name}");
    }
}

#[tokio::test]
async fn a_body_over_four_mebibytes_is_413() {
    let bridge = Bridge::new();
    let session = bridge.session(&tools()).await.unwrap();
    let pad = "x".repeat(MAX_BODY);
    let response = post(&session, Some(&secret(&session)), json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "pad": pad})).await;
    assert_eq!(response.status().as_u16(), 413);
    // Without a length announced (chunked) too.
    let chunks = futures::stream::iter(
        (0..5).map(|_| Ok::<Vec<u8>, std::io::Error>(vec![b' '; 1024 * 1024])),
    );
    let response = client()
        .post(session.url())
        .bearer_auth(secret(&session))
        .body(reqwest::Body::wrap_stream(chunks))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 413);
}

#[tokio::test]
async fn initialize_echoes_the_protocol_and_gives_a_session_header() {
    let bridge = Bridge::new();
    let session = bridge.session(&tools()).await.unwrap();
    let response = post(
        &session,
        Some(&secret(&session)),
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "claude-code", "version": "2.1.353"}}}),
    )
    .await;
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["content-type"], "application/json");
    assert_eq!(response.headers()["mcp-session-id"].len(), 64);
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"jsonrpc": "2.0", "id": 0, "result": {
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "zischt", "version": env!("CARGO_PKG_VERSION")},
        }})
    );
}

#[tokio::test]
async fn tools_list_gives_the_calls_tools() {
    let bridge = Bridge::new();
    let session = bridge.session(&tools()).await.unwrap();
    let (status, body) = rpc(&session, json!({"jsonrpc": "2.0", "id": "a", "method": "tools/list", "params": {}})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "a");
    assert_eq!(
        body["result"]["tools"][0],
        json!({"name": "run_shell_command", "description": "Runs a command.",
               "inputSchema": {"type": "object", "properties": {"command": {"type": "string"}}}})
    );
    assert_eq!(body["result"]["tools"].as_array().unwrap().len(), 2);
    assert!(body["result"].get("nextCursor").is_none());
}

#[tokio::test]
async fn other_methods_notifications_get_delete_and_bad_json() {
    let bridge = Bridge::new();
    let session = bridge.session(&tools()).await.unwrap();
    let (status, body) = rpc(&session, json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})).await;
    assert_eq!((status, &body["result"]), (StatusCode::OK, &json!({})));
    for method in ["server/discover", "resources/list", "prompts/list"] {
        let (status, body) = rpc(&session, json!({"jsonrpc": "2.0", "id": 2, "method": method})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], -32601, "{method}");
        assert_eq!(body["id"], 2);
    }
    let note = post(&session, Some(&secret(&session)), json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
    assert_eq!(note.status().as_u16(), 202);
    let get = client().get(session.url()).bearer_auth(secret(&session)).header("accept", "text/event-stream").send().await.unwrap();
    assert_eq!(get.status().as_u16(), 405);
    let delete = client().delete(session.url()).bearer_auth(secret(&session)).send().await.unwrap();
    assert_eq!(delete.status().as_u16(), 200);
    let bad = client().post(session.url()).bearer_auth(secret(&session)).body("{not json").send().await.unwrap();
    assert_eq!(bad.status().as_u16(), 400);
    let (status, body) = rpc(&session, json!([{"jsonrpc": "2.0", "id": 1, "method": "ping"}])).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::BAD_REQUEST, &json!(-32600)));
}

#[tokio::test]
async fn a_tool_call_is_handed_over_and_held_until_the_session_ends() {
    let bridge = Bridge::new();
    let mut session = bridge.session(&tools()).await.unwrap();
    let request = client()
        .post(session.url())
        .bearer_auth(secret(&session))
        .json_body(&json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
            "name": "run_shell_command", "arguments": {"command": "ls"},
            "_meta": {"claudecode/toolUseId": "toolu_9"}}}))
        .send();
    let answer = tokio::spawn(async move {
        match request.await {
            Ok(response) => response.bytes().await.map(|_| ()).map_err(|_| ()),
            Err(_) => Err(()),
        }
    });
    let call = tokio::time::timeout(Duration::from_secs(5), session.calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        call,
        BridgeCall {
            name: "run_shell_command".into(),
            arguments: json!({"command": "ls"}),
            rpc_id: json!(7),
            tool_use_id: Some("toolu_9".into()),
        }
    );
    // Held: no answer while the session lives.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!answer.is_finished());
    let port = session.port();
    let url = session.url();
    drop(session);
    let outcome = tokio::time::timeout(Duration::from_secs(5), answer).await.unwrap().unwrap();
    assert!(outcome.is_err(), "the held call got an answer instead of a dropped connection");
    assert_eq!(bridge.sessions(), 0);
    // The session is gone: its URL is unknown now.
    let after = client().post(url).json_body(&json!({})).send().await.unwrap();
    assert_eq!((after.status().as_u16(), bridge.port()), (404, Some(port)));
}

/// A handshake probe for the real client, run by hand (it waits for one):
/// `ZISCHT_BRIDGE_PROBE_DIR=<dir> cargo test --lib bridge_probe -- --ignored`.
/// Writes `<dir>/mcp.json` for `claude --mcp-config` and the bridge's
/// debug lines to `<dir>/bridge.log`; ends when `<dir>/done` appears or
/// after two minutes.
#[tokio::test]
#[ignore]
async fn bridge_probe() {
    let dir = std::path::PathBuf::from(std::env::var_os("ZISCHT_BRIDGE_PROBE_DIR").expect("ZISCHT_BRIDGE_PROBE_DIR"));
    let log = std::fs::File::create(dir.join("bridge.log")).unwrap();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(Mutex::new(log))
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let bridge = Bridge::new();
    let mut session = bridge.session(&tools()).await.unwrap();
    std::fs::write(dir.join("mcp.json"), session.mcp_config()).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(120);
    while !dir.join("done").exists() && std::time::Instant::now() < until {
        if let Ok(call) = session.calls.try_recv() {
            tracing::debug!("probe: tools/call name={} tool_use_id={:?}", call.name, call.tool_use_id);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
