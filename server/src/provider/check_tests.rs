use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::config::Config;

fn provider(toml: &str) -> ProviderConfig {
    Config::from_toml(toml).unwrap().providers.remove(0)
}

fn openai(base_url: &str, key: Option<&str>, models: &[&str]) -> ProviderConfig {
    let key = key
        .map(|key| format!("api_key = \"{key}\"\n"))
        .unwrap_or_default();
    let models: String = models
        .iter()
        .map(|id| format!("[[providers.models]]\nid = \"{id}\"\n"))
        .collect();
    provider(&format!(
        "default_model = \"p/{}\"\n[[providers]]\nname = \"p\"\nbase_url = \"{base_url}\"\n{key}{models}",
        "a"
    ))
}

/// Serves one HTTP answer and returns the request it got.
async fn one_answer(status: &str, body: &str) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let answer = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let served = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = vec![0u8; 4096];
        let read = stream.read(&mut request).await.unwrap();
        stream.write_all(answer.as_bytes()).await.unwrap();
        stream.shutdown().await.ok();
        String::from_utf8_lossy(&request[..read]).into_owned()
    });
    (address, served)
}

fn no_env(_: &str) -> Option<OsString> {
    None
}

#[tokio::test]
async fn a_provider_that_offers_the_configured_models_is_ok() {
    let (address, served) =
        one_answer("200 OK", r#"{"data":[{"id":"a"},{"id":"b"},{"id":"c"}]}"#).await;
    let report = check(&openai(&address, Some("sk-secret"), &["a", "b"]), no_env).await;
    assert_eq!(report.state, State::Ok);
    assert_eq!(
        report.summary,
        "reachable; 3 models offered, all 2 configured ones among them"
    );
    assert_eq!(report.offered, ["a", "b", "c"]);
    let request = served.await.unwrap();
    assert!(
        request.starts_with("GET /v1/models HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(request
        .to_lowercase()
        .contains("authorization: bearer sk-secret\r\n"));
}

#[tokio::test]
async fn a_configured_model_the_provider_does_not_offer_is_a_warning() {
    let (address, _served) = one_answer("200 OK", r#"{"data":[{"id":"a"}]}"#).await;
    let report = check(&openai(&address, None, &["a", "gone"]), no_env).await;
    assert_eq!(report.state, State::Warning);
    assert_eq!(report.summary, "reachable; 1 model offered, but not gone");
}

#[tokio::test]
async fn a_rejected_key_is_an_error_that_does_not_quote_the_answer() {
    let (address, _served) =
        one_answer("401 Unauthorized", r#"{"error":"bad key sk-secret"}"#).await;
    let report = check(&openai(&address, Some("sk-secret"), &["a"]), no_env).await;
    assert_eq!(report.state, State::Error);
    assert_eq!(
        report.summary,
        "the provider rejected the API key (HTTP 401)"
    );
    let (address, _served) = one_answer("401 Unauthorized", "{}").await;
    let report = check(&openai(&address, None, &["a"]), no_env).await;
    assert_eq!(report.summary, "the provider wants an API key (HTTP 401)");
}

#[tokio::test]
async fn a_server_without_a_model_list_is_a_warning() {
    let (address, _served) = one_answer("404 Not Found", "{}").await;
    let report = check(&openai(&address, None, &["a"]), no_env).await;
    assert_eq!(report.state, State::Warning);
    assert!(report
        .summary
        .starts_with("reachable, but it has no model list (HTTP 404)"));
    let (address, _served) = one_answer("200 OK", "<html>hello</html>").await;
    let report = check(&openai(&address, None, &["a"]), no_env).await;
    assert_eq!(report.state, State::Warning);
    assert!(
        report.summary.contains("not in the OpenAI format"),
        "{}",
        report.summary
    );
}

#[tokio::test]
async fn an_address_nobody_listens_on_is_an_error_without_the_address() {
    // Bound and dropped: the port is free again and refuses.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    drop(listener);
    let report = check(&openai(&address, None, &["a"]), no_env).await;
    assert_eq!(report.state, State::Error);
    assert!(
        report.summary.starts_with("not reachable: "),
        "{}",
        report.summary
    );
    assert!(!report.summary.contains("127.0.0.1"), "{}", report.summary);
}

#[test]
fn a_connection_failure_is_told_without_the_http_clients_lead_in() {
    assert_eq!(
        short_cause(
            "error sending request: client error (Connect): tcp connect error: Connection refused (os error 111)"
        ),
        "tcp connect error: Connection refused (os error 111)"
    );
    assert_eq!(
        short_cause("error sending request"),
        "error sending request"
    );
    assert_eq!(short_cause("operation timed out"), "operation timed out");
}

#[tokio::test]
async fn a_key_variable_that_is_not_set_is_an_error() {
    let provider = provider(
        "default_model = \"p/a\"\n[[providers]]\nname = \"p\"\nbase_url = \"http://127.0.0.1:1/v1\"\n\
         api_key_env = \"ZISCHT_TEST_NO_SUCH_KEY_VARIABLE\"\n[[providers.models]]\nid = \"a\"\n",
    );
    let report = check(&provider, no_env).await;
    assert_eq!(report.state, State::Error);
    assert_eq!(
        report.summary,
        "environment variable ZISCHT_TEST_NO_SUCH_KEY_VARIABLE is not set or empty"
    );
}

#[test]
fn model_ids_are_read_from_both_list_forms_and_odd_ones_left_out() {
    assert_eq!(
        offered_models(
            br#"{"object":"list","data":[{"id":"a"},{"id":"b c"},{"id":""},{"x":1},{"id":"d"}]}"#
        ),
        Some(vec!["a".to_owned(), "d".to_owned()])
    );
    assert_eq!(
        offered_models(br#"[{"id":"a"}]"#),
        Some(vec!["a".to_owned()])
    );
    assert_eq!(offered_models(br#"{"models":[]}"#), None);
    assert_eq!(offered_models(b"not json"), None);
}

#[test]
fn the_version_is_the_first_word_when_it_looks_like_one() {
    assert_eq!(
        version_line(b"2.1.358 (Claude Code)\n"),
        Some("2.1.358".to_owned())
    );
    assert_eq!(version_line(b"usage: something\n"), None);
    assert_eq!(version_line(b""), None);
}

/// A stand-in for `claude` in a fresh directory: a shell script.
fn fake_claude(body: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "zischt-check-test-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("claude");
    std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, program)
}

fn claude(command: &std::path::Path, extra: &str) -> ProviderConfig {
    provider(&format!(
        "default_model = \"cc/sonnet\"\n[[providers]]\nname = \"cc\"\nkind = \"claude-code\"\n\
         command = \"{}\"\n{extra}[[providers.models]]\nid = \"sonnet\"\n",
        command.display()
    ))
}

const FAKE: &str = r#"case "$1" in
  --version) echo "2.1.358 (Claude Code)" ;;
  auth)
    if [ -n "$CLAUDE_CODE_OAUTH_TOKEN" ]; then
      echo '{"loggedIn": true, "authMethod": "oauth_token"}'
    elif [ -n "$FAKE_STORED_LOGIN" ]; then
      echo '{"loggedIn": true, "authMethod": "claude.ai"}'
    else
      echo '{"loggedIn": false, "authMethod": "none"}'; exit 1
    fi ;;
esac"#;

#[tokio::test]
async fn a_client_that_is_not_logged_in_is_an_error() {
    let (dir, program) = fake_claude(FAKE);
    let report = check(&claude(&program, ""), no_env).await;
    assert_eq!(report.state, State::Error);
    assert!(
        report
            .summary
            .starts_with("claude 2.1.358 is not logged in"),
        "{}",
        report.summary
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_configured_token_reaches_the_client_and_is_reported_as_set_not_as_valid() {
    let (dir, program) = fake_claude(FAKE);
    let report = check(
        &claude(&program, "oauth_token = \"sk-ant-oat01-secret\"\n"),
        no_env,
    )
    .await;
    assert_eq!(report.state, State::Ok);
    assert_eq!(
        report.summary,
        "claude 2.1.358; a token is set (whether it is valid shows with the first prompt)"
    );
    assert!(!report.summary.contains("secret"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_stored_login_is_reported_with_its_method() {
    let (dir, program) = fake_claude(FAKE);
    let lookup = |name: &str| (name == "FAKE_STORED_LOGIN").then(|| OsString::from("1"));
    let report = check(&claude(&program, "env = [\"FAKE_STORED_LOGIN\"]\n"), lookup).await;
    assert_eq!(report.state, State::Ok);
    assert_eq!(report.summary, "claude 2.1.358; logged in (claude.ai)");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_command_that_is_missing_or_not_the_client_is_an_error() {
    let report = check(
        &claude(std::path::Path::new("/nonexistent/zischt/claude"), ""),
        no_env,
    )
    .await;
    assert_eq!(report.state, State::Error);
    assert_eq!(
        report.summary,
        "cannot start /nonexistent/zischt/claude: it is not an executable file"
    );
    let (dir, program) = fake_claude("echo hello");
    let report = check(&claude(&program, ""), no_env).await;
    assert_eq!(report.state, State::Error);
    assert!(report
        .summary
        .ends_with("does not answer --version like the claude client"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_client_whose_login_state_is_unreadable_is_a_warning() {
    let (dir, program) = fake_claude(r#"[ "$1" = --version ] && echo "3.0.0" || echo "???""#);
    let report = check(&claude(&program, ""), no_env).await;
    assert_eq!(report.state, State::Warning);
    assert_eq!(
        report.summary,
        "claude 3.0.0 found; its login state could not be read"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
