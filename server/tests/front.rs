use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;
use zischt_server::config::Config;
use zischt_server::drive::DriveStore;
use zischt_server::http::{router, AppState};
use zischt_server::provider::Providers;

fn app(token: Option<&str>) -> Router {
    let token_line = token
        .map(|t| format!("token = \"{t}\"\n"))
        .unwrap_or_default();
    let text = format!(
        "{token_line}default_model = \"local/m\"\n[[providers]]\nname = \"local\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n"
    );
    let config = Config::from_toml(&text).unwrap();
    let providers = Providers::from_config(&config);
    router(AppState {
        live: zischt_server::admin::Live::new(config, providers),
        drive: DriveStore::open_in_memory().unwrap(),
        capture: None,
        hub: zischt_server::drive::hub::Hub::new(),
        helper_slots: zischt_server::helpers::Slots::new(),
    })
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    auth: Option<&str>,
    body: &str,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(auth) = auth {
        builder = builder.header("authorization", auth);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    (
        status,
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[tokio::test]
async fn graphql_dispatches_on_operation_name_in_body_or_query() {
    let app = app(None);
    let (status, body) = send(
        &app,
        "POST",
        "/graphql/v2?op=GetReferralInfo",
        None,
        r#"{"query":"q"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_of(&body)["data"]["user"]["user"]["referrals"]["numberClaimed"],
        json!(0)
    );
    let (status, body) = send(
        &app,
        "POST",
        "/graphql/v2",
        None,
        r#"{"operationName":"GetReferralInfo"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_of(&body)["data"]["user"]["__typename"],
        json!("UserOutput")
    );
}

#[tokio::test]
async fn unknown_operation_is_404() {
    let app = app(None);
    let (status, _) = send(&app, "POST", "/graphql/v2?op=Nope", None, "{}").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&app, "POST", "/graphql/v2", None, "not json").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unknown_path_is_404() {
    let (status, _) = send(&app(None), "GET", "/nope", None, "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn wrong_method_on_a_known_route_is_404() {
    let app = app(None);
    assert_eq!(
        send(&app, "GET", "/graphql/v2", None, "").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&app, "GET", "/ai/multi-agent", None, "").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&app, "POST", "/healthz", None, "").await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn token_is_enforced_when_configured() {
    let guarded = app(Some("secret"));
    let uri = "/graphql/v2?op=GetReferralInfo";
    assert_eq!(
        send(&guarded, "POST", uri, None, "{}").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&guarded, "POST", uri, Some("Bearer wrong"), "{}")
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&guarded, "POST", uri, Some("secret"), "{}").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&guarded, "POST", uri, Some("Bearer secret"), "{}")
            .await
            .0,
        StatusCode::OK
    );
    let (status, body) = send(&guarded, "GET", "/healthz", None, "").await;
    assert_eq!(
        (status, body.as_slice()),
        (StatusCode::OK, b"ok".as_slice())
    );
    assert_eq!(
        send(&app(None), "POST", uri, None, "{}").await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn only_a_websocket_get_of_the_drive_endpoint_skips_the_token() {
    let guarded = app(Some("secret"));
    let websocket = [("upgrade", "websocket"), ("connection", "Upgrade")];
    let h2c = [("upgrade", "h2c"), ("connection", "Upgrade")];
    let cases: [(&str, &str, &[(&str, &str)]); 3] = [
        ("POST", "/graphql/v2?op=GetReferralInfo", &websocket),
        ("GET", "/ai/multi-agent", &websocket),
        ("GET", "/graphql/v2", &h2c),
    ];
    for (method, uri, headers) in cases {
        let status = send_with(&guarded, method, uri, headers, b"{}".to_vec()).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {uri} {headers:?}"
        );
    }
}

#[tokio::test]
async fn doubled_slash_paths_are_served() {
    let (status, _) = send(
        &app(None),
        "POST",
        "//graphql/v2?op=GetReferralInfo",
        None,
        "{}",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

/// Sends a request with the given extra headers and body; returns the status.
async fn send_with(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> StatusCode {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    app.clone()
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap()
        .status()
}

const PROTOBUF: (&str, &str) = ("content-type", "application/x-protobuf");

#[tokio::test]
async fn a_graphql_body_over_sixteen_mebibytes_is_rejected() {
    let app = app(None);
    let mut body = br#"{"operationName":"GetReferralInfo","pad":""#.to_vec();
    body.extend(std::iter::repeat_n(b'x', 16 * 1024 * 1024));
    body.extend(br#""}"#);
    assert_eq!(
        send_with(&app, "POST", "/graphql/v2", &[], body).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let small = br#"{"operationName":"GetReferralInfo"}"#.to_vec();
    assert_eq!(
        send_with(&app, "POST", "/graphql/v2", &[], small).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn browser_requests_are_refused_before_anything_else() {
    let uri = "/graphql/v2?op=GetReferralInfo";
    for app in [app(None), app(Some("secret"))] {
        for header in [
            ("origin", "http://evil.example"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "none"),
        ] {
            let status = send_with(
                &app,
                "POST",
                uri,
                &[header, ("authorization", "Bearer secret")],
                b"{}".to_vec(),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{header:?}");
            let status = send_with(
                &app,
                "POST",
                "/ai/multi-agent",
                &[header, PROTOBUF, ("authorization", "Bearer secret")],
                Vec::new(),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{header:?}");
        }
        // The health check stays open to anything.
        let status = send_with(
            &app,
            "GET",
            "/healthz",
            &[("origin", "http://evil.example")],
            Vec::new(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
}

#[tokio::test]
async fn agent_endpoints_require_a_protobuf_body() {
    let app = app(None);
    for path in ["/ai/multi-agent", "/ai/passive-suggestions"] {
        for content_type in [
            None,
            Some("text/plain"),
            Some("application/json"),
            Some("application/x-www-form-urlencoded"),
        ] {
            let headers: Vec<(&str, &str)> = content_type
                .map(|value| ("content-type", value))
                .into_iter()
                .collect();
            let status = send_with(&app, "POST", path, &headers, Vec::new()).await;
            assert_eq!(
                status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{path} {content_type:?}"
            );
        }
        // An empty protobuf body is a valid (empty) request.
        assert_eq!(
            send_with(&app, "POST", path, &[PROTOBUF], Vec::new()).await,
            StatusCode::OK,
            "{path}"
        );
        let status = send_with(
            &app,
            "POST",
            path,
            &[("content-type", "Application/X-Protobuf; charset=binary")],
            Vec::new(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    // Other endpoints do not care.
    assert_eq!(
        send_with(
            &app,
            "POST",
            "/graphql/v2?op=GetReferralInfo",
            &[("content-type", "text/plain")],
            b"{}".to_vec()
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn without_a_token_the_host_must_be_a_loopback_name() {
    let app = app(None);
    let uri = "/graphql/v2?op=GetReferralInfo";
    for host in [
        "localhost",
        "localhost:8787",
        "127.0.0.1",
        "127.0.0.1:8787",
        "[::1]",
        "[::1]:8787",
        "LocalHost:8787",
    ] {
        assert_eq!(
            send_with(&app, "POST", uri, &[("host", host)], b"{}".to_vec()).await,
            StatusCode::OK,
            "{host}"
        );
    }
    for host in [
        "evil.example",
        "evil.example:8787",
        "127.0.0.1.evil.example",
        "localhost.evil.example:8787",
        "192.168.1.10:8787",
        "127.0.0.2:8787",
        "",
    ] {
        assert_eq!(
            send_with(&app, "POST", uri, &[("host", host)], b"{}".to_vec()).await,
            StatusCode::FORBIDDEN,
            "{host}"
        );
    }
    // With a token, any host name is fine: LAN names vary.
    let guarded = app_with_token("secret");
    let status = send_with(
        &guarded,
        "POST",
        uri,
        &[
            ("host", "server.lan:8787"),
            ("authorization", "Bearer secret"),
        ],
        b"{}".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

fn app_with_token(token: &str) -> Router {
    app(Some(token))
}

/// The headers the terminal sends with an agent request.
#[tokio::test]
async fn a_terminal_shaped_agent_request_passes() {
    let headers = [
        ("host", "127.0.0.1:8787"),
        PROTOBUF,
        ("accept", "text/event-stream"),
        ("user-agent", "warp"),
        ("x-warp-client-version", "local"),
    ];
    assert_eq!(
        send_with(&app(None), "POST", "/ai/multi-agent", &headers, Vec::new()).await,
        StatusCode::OK
    );
    let mut with_token = headers.to_vec();
    with_token[0] = ("host", "192.168.1.10:8787");
    with_token.push(("authorization", "Bearer secret"));
    assert_eq!(
        send_with(
            &app(Some("secret")),
            "POST",
            "/ai/multi-agent",
            &with_token,
            Vec::new()
        )
        .await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn helper_endpoints_return_neutral_bodies() {
    let app = app(None);
    let (status, body) = send(&app, "POST", "/ai/generate_input_suggestions", None, "{}").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json_of(&body),
        json!({"commands":[],"ai_queries":[],"most_likely_action":""})
    );
    let (status, body) = send(
        &app,
        "POST",
        "/ai/generate_am_query_suggestions",
        None,
        "{}",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body), json!({"id":"","suggestion":null}));
}

#[tokio::test]
async fn the_settings_endpoints_answer_behind_the_token() {
    let app = app(Some("tok-4711"));
    for (method, uri) in [
        ("GET", "/zischt/v1/status"),
        ("POST", "/zischt/v1/reload"),
        ("POST", "/zischt/v1/check"),
    ] {
        let (status, _) = send(&app, method, uri, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    let (status, body) = send(
        &app,
        "GET",
        "/zischt/v1/status",
        Some("Bearer tok-4711"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = json_of(&body);
    assert_eq!(body["configured"], true);
    assert_eq!(body["default_model"], "local/m");
    assert_eq!(body["providers"][0]["kind"], "scripted");
    assert!(!body.to_string().contains("tok-4711"));

    // This server was not started from a file: nothing to read again.
    let (status, body) = send(
        &app,
        "POST",
        "/zischt/v1/reload",
        Some("Bearer tok-4711"),
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = json_of(&body);
    assert_eq!(body["reloaded"], false);
    assert_eq!(body["default_model"], "local/m");
}

#[tokio::test]
async fn a_provider_check_names_the_provider_and_unknown_names_are_not_found() {
    let app = app(None);
    let request = |body: &str| {
        Request::builder()
            .method("POST")
            .uri("/zischt/v1/check")
            .header("host", "127.0.0.1:8787")
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap()
    };
    let response = app
        .clone()
        .oneshot(request(r#"{"provider":"local"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = json_of(&to_bytes(response.into_body(), usize::MAX).await.unwrap());
    assert_eq!(
        body,
        json!({"provider": "local", "state": "ok", "summary": "the scripted test provider"})
    );
    let response = app
        .clone()
        .oneshot(request(r#"{"provider":"other"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
