use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;
use warp_local_server::config::Config;
use warp_local_server::http::{router, AppState};
use warp_local_server::provider::Providers;

fn app(token: Option<&str>) -> Router {
    let token_line = token.map(|t| format!("token = \"{t}\"\n")).unwrap_or_default();
    let text = format!(
        "{token_line}default_model = \"local/m\"\n[[providers]]\nname = \"local\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n"
    );
    let config = Config::from_toml(&text).unwrap();
    let providers = Providers::from_config(&config);
    router(AppState { config: Arc::new(config), providers: Arc::new(providers) })
}

async fn send(app: &Router, method: &str, uri: &str, auth: Option<&str>, body: &str) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(auth) = auth {
        builder = builder.header("authorization", auth);
    }
    let response = app.clone().oneshot(builder.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
    let status = response.status();
    (status, to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec())
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[tokio::test]
async fn graphql_dispatches_on_operation_name_in_body_or_query() {
    let app = app(None);
    let (status, body) = send(&app, "POST", "/graphql/v2?op=GetReferralInfo", None, r#"{"query":"q"}"#).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body)["data"]["user"]["user"]["referrals"]["numberClaimed"], json!(0));
    let (status, body) = send(&app, "POST", "/graphql/v2", None, r#"{"operationName":"GetReferralInfo"}"#).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body)["data"]["user"]["__typename"], json!("UserOutput"));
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
    assert_eq!(send(&app, "GET", "/graphql/v2", None, "").await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&app, "GET", "/ai/multi-agent", None, "").await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&app, "POST", "/healthz", None, "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn token_is_enforced_when_configured() {
    let guarded = app(Some("secret"));
    let uri = "/graphql/v2?op=GetReferralInfo";
    assert_eq!(send(&guarded, "POST", uri, None, "{}").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&guarded, "POST", uri, Some("Bearer wrong"), "{}").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&guarded, "POST", uri, Some("secret"), "{}").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&guarded, "POST", uri, Some("Bearer secret"), "{}").await.0, StatusCode::OK);
    let (status, body) = send(&guarded, "GET", "/healthz", None, "").await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, b"ok".as_slice()));
    assert_eq!(send(&app(None), "POST", uri, None, "{}").await.0, StatusCode::OK);
}

#[tokio::test]
async fn doubled_slash_paths_are_served() {
    let (status, _) = send(&app(None), "POST", "//graphql/v2?op=GetReferralInfo", None, "{}").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn helper_endpoints_return_neutral_bodies() {
    let app = app(None);
    let (status, body) = send(&app, "POST", "/ai/generate_input_suggestions", None, "{}").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body), json!({"commands":[],"ai_queries":[],"most_likely_action":""}));
    let (status, body) = send(&app, "POST", "/ai/generate_am_query_suggestions", None, "{}").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body), json!({"id":"","suggestion":null}));
}
