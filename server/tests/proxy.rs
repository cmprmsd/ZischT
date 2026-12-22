//! Proxy settings in the environment are ignored. This file is its own test
//! binary, so setting the variables here cannot affect any other test.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Router;
use futures::StreamExt;
use zischt_server::config::Config;
use zischt_server::provider::openai::OpenAiProvider;
use zischt_server::provider::{ChatMessage, ChatRequest, Provider, ProviderEvent, Role};

/// Serves `reply` to every request and records each request's URI.
async fn recording_server(reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .fallback(
            move |State(seen): State<Arc<Mutex<Vec<String>>>>, request: Request| async move {
                seen.lock().unwrap().push(request.uri().to_string());
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(reply))
                    .unwrap()
            },
        )
        .with_state(Arc::clone(&seen));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (address.to_string(), seen)
}

#[tokio::test]
async fn proxy_variables_are_ignored() {
    let (provider_address, provider_seen) = recording_server(
        "data: {\"choices\":[{\"delta\":{\"content\":\"direct\"}}]}\n\ndata: [DONE]\n\n",
    )
    .await;
    let (proxy_address, proxy_seen) = recording_server(
        "data: {\"choices\":[{\"delta\":{\"content\":\"proxied\"}}]}\n\ndata: [DONE]\n\n",
    )
    .await;
    let proxy = format!("http://{proxy_address}");
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        std::env::set_var(name, &proxy);
    }
    for name in ["NO_PROXY", "no_proxy"] {
        std::env::remove_var(name);
    }

    let config = Config::from_toml(&format!(
        "default_model = \"p/m\"\n[[providers]]\nname = \"p\"\nbase_url = \"http://{provider_address}/v1\"\n[[providers.models]]\nid = \"m\"\n"
    ))
    .unwrap();
    let provider = OpenAiProvider::new(&config.providers[0]).unwrap();
    let request = ChatRequest {
        model: "m".to_owned(),
        messages: vec![ChatMessage {
            role: Role::User,
            content: "hi".to_owned(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        }],
        tools: Vec::new(),
        max_tokens: None,
        continuity: Default::default(),
    };
    let events: Vec<_> = provider.stream(request).await.unwrap().collect().await;

    assert_eq!(
        events,
        vec![Ok(ProviderEvent::TextDelta("direct".to_owned()))]
    );
    assert_eq!(provider_seen.lock().unwrap().len(), 1);
    assert!(
        proxy_seen.lock().unwrap().is_empty(),
        "{:?}",
        proxy_seen.lock().unwrap()
    );
}
