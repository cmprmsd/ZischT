use serde_json::{json, Value};

use super::*;
use crate::config::{MaxTokensField, ModelConfig, ProviderKind};
use crate::provider::{ChatMessage, ImagePart, Role, ToolCallRequest, ToolSpec};

/// The stand-in for `claude`.
fn fake() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/fakeclaude/fakeclaude.py")
}

/// A scratch directory removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let bytes: [u8; 8] = rand::random();
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("zischt-cc-test-{name}"));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A script for the stand-in, and a wrapper command that runs it with that
/// script: tests run in parallel, so the script is not given through the
/// test process's environment.
struct Fixture {
    _scratch: Scratch,
    capture: PathBuf,
    command: PathBuf,
}

impl Fixture {
    fn new(steps: Value) -> Fixture {
        let scratch = Scratch::new();
        let script = scratch.0.join("script.json");
        std::fs::write(&script, steps.to_string()).unwrap();
        let capture = scratch.0.join("capture.json");
        let command = scratch.0.join("claude");
        std::fs::write(
            &command,
            format!(
                "#!/bin/sh\nFAKECLAUDE_SCRIPT='{}' FAKECLAUDE_CAPTURE='{}' exec python3 '{}' \"$@\"\n",
                script.display(),
                capture.display(),
                fake().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
        Fixture {
            _scratch: scratch,
            capture,
            command,
        }
    }

    fn captured(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(&self.capture).expect("a capture file")).unwrap()
    }

    fn provider(&self) -> ClaudeCodeProvider {
        provider_for(self.command.to_str().unwrap(), &[], 4)
    }
}

fn provider_for(command: &str, env: &[&str], max_processes: usize) -> ClaudeCodeProvider {
    let config = ProviderConfig {
        name: "cc".into(),
        kind: ProviderKind::ClaudeCode,
        base_url: String::new(),
        api_key: None,
        api_key_env: None,
        models: vec![
            ModelConfig {
                id: "sonnet".into(),
                display_name: None,
                context_window: 100_000,
                vision: true,
                max_tokens_field: MaxTokensField::default(),
            },
            ModelConfig {
                id: "haiku".into(),
                display_name: None,
                context_window: 100_000,
                vision: false,
                max_tokens_field: MaxTokensField::default(),
            },
        ],
        idle_timeout: Duration::from_secs(20),
        command: command.into(),
        env: env.iter().map(|s| s.to_string()).collect(),
        max_processes,
    };
    ClaudeCodeProvider::new(&config, Arc::new(Bridge::new()))
}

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

fn request(model: &str, tools: Vec<ToolSpec>) -> ChatRequest {
    ChatRequest {
        model: model.into(),
        messages: vec![
            ChatMessage::text(Role::System, "SYSTEM-MARK be brief"),
            ChatMessage::text(Role::User, "USER-MARK list the files"),
        ],
        tools,
        max_tokens: None,
    }
}

async fn collect(provider: &ClaudeCodeProvider, request: ChatRequest) -> Result<Vec<Item>, ProviderError> {
    let stream = provider.stream(request).await?;
    Ok(tokio::time::timeout(Duration::from_secs(30), stream.collect::<Vec<_>>())
        .await
        .expect("the stream ends"))
}

fn without_usage(items: Vec<Item>) -> Vec<Item> {
    items
        .into_iter()
        .filter(|item| !matches!(item, Ok(ProviderEvent::Usage { .. })))
        .collect()
}

fn text(text: &str) -> Item {
    Ok(ProviderEvent::TextDelta(text.into()))
}

/// Whether process `pid` still runs (a zombie counts as gone).
fn alive(pid: u64) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            let state = stat.rsplit(')').next().unwrap_or("").trim_start().chars().next();
            !matches!(state, Some('Z' | 'X'))
        }
        Err(_) => false,
    }
}

async fn gone_within(pid: u64, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    !alive(pid)
}

#[test]
fn argv_is_exact_with_and_without_tools() {
    let strings = |args: Vec<OsString>| args.into_iter().map(|a| a.into_string().unwrap()).collect::<Vec<_>>();
    assert_eq!(
        strings(argv("sonnet", Some(Path::new("/d/mcp.json")), Some(Path::new("/d/system.md")))),
        vec![
            "-p", "--model", "sonnet", "--input-format", "stream-json", "--output-format", "stream-json",
            "--verbose", "--include-partial-messages", "--tools", "", "--strict-mcp-config",
            "--mcp-config", "/d/mcp.json", "--allowedTools", "mcp__zischt",
            "--setting-sources", "", "--disable-slash-commands", "--no-session-persistence",
            "--append-system-prompt-file", "/d/system.md",
        ]
    );
    assert_eq!(
        strings(argv("haiku", None, None)),
        vec![
            "-p", "--model", "haiku", "--input-format", "stream-json", "--output-format", "stream-json",
            "--verbose", "--include-partial-messages", "--tools", "", "--strict-mcp-config",
            "--setting-sources", "", "--disable-slash-commands", "--no-session-persistence",
        ]
    );
}

#[test]
fn the_child_environment_is_the_allowlist_the_listed_names_and_the_fixed_values() {
    let server = |name: &str| -> Option<OsString> {
        match name {
            "HOME" => Some("/home/me".into()),
            "PATH" => Some("/usr/bin".into()),
            "CLAUDE_CODE_OAUTH_TOKEN" => Some("t".into()),
            "OTHER_PROVIDER_KEY" | "ZISCHT_TOKEN" | "LANG" => Some("x".into()),
            _ => None,
        }
    };
    let env = child_env(&["CLAUDE_CODE_OAUTH_TOKEN".into(), "NOT_SET".into()], server);
    let names: Vec<&str> = env.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        vec![
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "CLAUDE_CODE_OAUTH_TOKEN", "DISABLE_AUTOUPDATER",
            "DISABLE_ERROR_REPORTING", "DISABLE_TELEMETRY", "HOME", "LANG", "MCP_TOOL_TIMEOUT", "PATH",
        ]
    );
    assert_eq!(env["MCP_TOOL_TIMEOUT"], "86400000");
    assert_eq!(env["DISABLE_TELEMETRY"], "1");
}

#[test]
fn private_directories_go_to_the_runtime_directory_first() {
    let lookup = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| OsString::from(*v))
    };
    assert_eq!(
        private_base(lookup(&[("RUNTIME_DIRECTORY", "/run/user/1/zischt-server:/x"), ("XDG_RUNTIME_DIR", "/run/user/1")])),
        PathBuf::from("/run/user/1/zischt-server")
    );
    assert_eq!(private_base(lookup(&[("XDG_RUNTIME_DIR", "/run/user/1")])), PathBuf::from("/run/user/1"));
    assert_eq!(private_base(lookup(&[("XDG_RUNTIME_DIR", "")])), std::env::temp_dir());
}

#[tokio::test]
async fn lines_are_split_and_blank_and_long_ones_handled() {
    let input: &[u8] = b"{\"a\":1}\n\n  \nxxxxxxxxxxxxxxxxxxxx\nshort\nyyyyyyyyyyyyyyyyyyyyyyyyy";
    let mut lines = Lines::new(input, 10);
    lines.chunk = vec![0; 3];
    assert_eq!(lines.next().await.unwrap(), Some(Line::Text(b"{\"a\":1}".to_vec())));
    assert_eq!(lines.next().await.unwrap(), Some(Line::TooLong));
    assert_eq!(lines.next().await.unwrap(), Some(Line::Text(b"short".to_vec())));
    assert_eq!(lines.next().await.unwrap(), Some(Line::TooLong));
    assert_eq!(lines.next().await.unwrap(), None);
    let mut last = Lines::new(&b"tail"[..], 10);
    assert_eq!(last.next().await.unwrap(), Some(Line::Text(b"tail".to_vec())));
    assert_eq!(last.next().await.unwrap(), None);
}

#[tokio::test]
async fn a_text_answer_streams_with_usage_from_a_private_directory_that_is_removed() {
    let fixture = Fixture::new(json!([
        {"usage": {"input_tokens": 20, "cache_read_input_tokens": 5, "output_tokens": 9}},
        {"text": "Hello there"}, {"stop": "end_turn"}, {"result": "Hello there"}, {"sleep": 30}
    ]));
    let items = collect(&fixture.provider(), request("haiku", Vec::new())).await.unwrap();
    assert_eq!(
        items,
        vec![
            text("Hello"),
            text(" there"),
            Ok(ProviderEvent::Usage { prompt_tokens: 25, completion_tokens: 9 })
        ]
    );
    let captured = fixture.captured();
    let cwd = PathBuf::from(captured["cwd"].as_str().unwrap());
    assert!(cwd.file_name().unwrap().to_str().unwrap().starts_with("zischt-claude-"));
    assert_eq!(captured["cwd_mode"], "700");
    // A helper-like call: no tools, so no MCP configuration.
    assert_eq!(captured["files"], json!([["system.md", "600"]]));
    assert_eq!(captured["append_text"], "SYSTEM-MARK be brief");
    let argv: Vec<String> = serde_json::from_value(captured["argv"].clone()).unwrap();
    let expected: Vec<String> = argv_strings(&super::argv("haiku", None, Some(&cwd.join("system.md"))));
    assert_eq!(argv, expected);
    assert!(captured.get("mcp_config").is_none());
    assert_eq!(
        captured["stdin"],
        json!([{"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "USER-MARK list the files"}]}}])
    );
    assert!(!cwd.exists(), "the private directory is removed");
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
}

fn argv_strings(args: &[OsString]) -> Vec<String> {
    args.iter().map(|a| a.to_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn one_tool_call_ends_the_call_and_kills_claude() {
    let fixture = Fixture::new(json!([
        {"text": "Listing."},
        {"tool": "run_shell_command", "input": {"command": "ls"}, "id": "toolu_1"},
        {"stop": "tool_use"},
        {"call_tool": "run_shell_command", "input": {"command": "ls"}, "id": "toolu_1"},
        {"sleep": 30}
    ]));
    let started = Instant::now();
    let items = collect(&fixture.provider(), request("sonnet", tools())).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    let calls: Vec<&ToolCallRequest> = items
        .iter()
        .filter_map(|item| match item {
            Ok(ProviderEvent::ToolCall(call)) => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        vec![&ToolCallRequest {
            id: "toolu_1".into(),
            name: "run_shell_command".into(),
            arguments: "{\"command\":\"ls\"}".into()
        }]
    );
    assert_eq!(items[..2], [text("List"), text("ing.")]);
    let captured = fixture.captured();
    // The tools the bridge listed are the request's.
    assert_eq!(captured["tools"][0]["name"], "run_shell_command");
    assert_eq!(captured["tools"][1]["inputSchema"], json!({"type": "object"}));
    assert_eq!(
        captured["handshake"],
        json!([["server/discover", 200, -32601], ["initialize", 200], ["notifications/initialized", 202], ["GET", 405], ["tools/list", 200]])
    );
    let mut files = captured["files"].as_array().unwrap().clone();
    files.sort_by_key(|f| f[0].as_str().unwrap().to_owned());
    assert_eq!(json!(files), json!([["mcp.json", "600"], ["system.md", "600"]]));
    let cwd = PathBuf::from(captured["cwd"].as_str().unwrap());
    let argv: Vec<String> = serde_json::from_value(captured["argv"].clone()).unwrap();
    assert_eq!(argv, argv_strings(&super::argv("sonnet", Some(&cwd.join("mcp.json")), Some(&cwd.join("system.md")))));
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
    assert!(!cwd.exists());
}

#[tokio::test]
async fn two_tool_calls_in_one_message_come_in_order() {
    let fixture = Fixture::new(json!([
        {"tool": "grep", "input": {"queries": ["a"]}, "id": "toolu_A"},
        {"tool": "run_shell_command", "input": {"command": "pwd"}, "id": "toolu_B"},
        {"stop": "tool_use"},
        {"sleep": 30}
    ]));
    let items = collect(&fixture.provider(), request("sonnet", tools())).await.unwrap();
    let names: Vec<(String, String)> = items
        .iter()
        .filter_map(|item| match item {
            Ok(ProviderEvent::ToolCall(call)) => Some((call.id.clone(), call.name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(names, vec![("toolu_A".into(), "grep".into()), ("toolu_B".into(), "run_shell_command".into())]);
}

#[tokio::test]
async fn a_tool_call_seen_only_by_the_bridge_ends_the_call_after_the_grace() {
    let fixture = Fixture::new(json!([
        {"call_tool": "grep", "input": {"queries": ["b"]}, "id": "toolu_M"},
        {"sleep": 30}
    ]));
    let started = Instant::now();
    let items = collect(&fixture.provider(), request("sonnet", tools())).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    assert_eq!(
        items,
        vec![Ok(ProviderEvent::ToolCall(ToolCallRequest {
            id: "toolu_M".into(),
            name: "grep".into(),
            arguments: "{\"queries\":[\"b\"]}".into()
        }))]
    );
}

#[tokio::test]
async fn images_go_to_a_vision_model_only() {
    let image = ImagePart {
        mime: "image/png".into(),
        base64: "iVBORw0KGgo=".into(),
    };
    for (model, blocks) in [("sonnet", 2), ("haiku", 1)] {
        let fixture = Fixture::new(json!([{"result": "seen"}]));
        let mut request = request(model, Vec::new());
        request.messages[1].images = vec![image.clone()];
        let items = collect(&fixture.provider(), request).await.unwrap();
        assert_eq!(without_usage(items), vec![text("seen")]);
        let content = &fixture.captured()["stdin"][0]["message"]["content"];
        assert_eq!(content.as_array().unwrap().len(), blocks, "{model}");
        if blocks == 2 {
            assert_eq!(
                content[1],
                json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}})
            );
        }
    }
}

#[tokio::test]
async fn the_environment_is_exactly_the_allowlist_listed_names_and_fixed_values() {
    // Unique names: tests run in parallel in this process.
    std::env::set_var("ZISCHT_CC_TEST_LISTED", "listed");
    std::env::set_var("ZISCHT_CC_TEST_UNLISTED", "must-not-pass");
    let scratch = Scratch::new();
    let capture = scratch.0.join("capture.json");
    let script = scratch.0.join("script.json");
    std::fs::write(&script, r#"[{"result": "ok"}]"#).unwrap();
    std::env::set_var("FAKECLAUDE_CAPTURE", &capture);
    std::env::set_var("FAKECLAUDE_SCRIPT", &script);
    let listed = ["ZISCHT_CC_TEST_LISTED", "FAKECLAUDE_CAPTURE", "FAKECLAUDE_SCRIPT", "ZISCHT_CC_TEST_NOT_SET"];
    let provider = provider_for(fake().to_str().unwrap(), &listed, 4);
    let items = collect(&provider, request("haiku", Vec::new())).await.unwrap();
    assert_eq!(without_usage(items), vec![text("ok")]);
    let captured: Value = serde_json::from_str(&std::fs::read_to_string(&capture).unwrap()).unwrap();
    let got: Vec<String> = serde_json::from_value(captured["env_names"].clone()).unwrap();
    let expected: Vec<String> = child_env(
        &listed.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        |name| std::env::var_os(name),
    )
    .into_keys()
    .collect();
    assert_eq!(got, expected);
    assert!(got.contains(&"ZISCHT_CC_TEST_LISTED".to_owned()));
    assert!(!got.contains(&"ZISCHT_CC_TEST_UNLISTED".to_owned()));
    assert!(got.contains(&"MCP_TOOL_TIMEOUT".to_owned()));
}

fn only_error(items: Vec<Item>) -> ProviderError {
    match items.last() {
        Some(Err(error)) => error.clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_missing_command_cannot_start() {
    let provider = provider_for("zischt-no-such-claude", &[], 4);
    let error = provider.stream(request("haiku", Vec::new())).await.map(|_| ()).unwrap_err();
    let ProviderError::Server(message) = &error else { panic!("{error:?}") };
    assert!(message.starts_with("provider \"cc\": cannot start zischt-no-such-claude: No such file or directory"), "{message}");
}

#[tokio::test]
async fn not_logged_in_names_the_fix() {
    let fixture = Fixture::new(json!([{"not_logged_in": true}]));
    let error = only_error(collect(&fixture.provider(), request("sonnet", tools())).await.unwrap());
    let ProviderError::Server(message) = &error else { panic!("{error:?}") };
    assert!(message.contains("Claude Code is not logged in for the server's user; run `claude auth login`"), "{message}");
}

#[tokio::test]
async fn an_error_result_is_the_clis_text_cut_to_300_characters() {
    let long = format!("API Error: 529 overloaded {}", "z".repeat(400));
    let fixture = Fixture::new(json!([{"error_result": long}]));
    let items = collect(&fixture.provider(), request("haiku", Vec::new())).await.unwrap();
    assert_eq!(items, vec![Err(ProviderError::Other(long.chars().take(300).collect()))]);
}

#[tokio::test]
async fn an_exit_without_a_result_is_unavailable_and_a_survivor_is_killed() {
    let fixture = Fixture::new(json!([{"spawn_child": true}, {"text": "partial"}, {"stderr": "STDERR-MARK"}, {"exit": 3}]));
    let items = collect(&fixture.provider(), request("haiku", Vec::new())).await.unwrap();
    assert_eq!(items.last(), Some(&Err(ProviderError::Unavailable("claude exited with status 3".into()))));
    let child = fixture.captured()["child_pid"].as_u64().unwrap();
    assert!(gone_within(child, Duration::from_secs(2)).await, "the child that outlived claude is killed");
}

#[tokio::test]
async fn silence_past_the_idle_timeout_is_unavailable() {
    let fixture = Fixture::new(json!([{"spawn_child": true}, {"sleep": 30}]));
    let provider = fixture.provider().with_idle_timeout(Duration::from_secs(1));
    let started = Instant::now();
    let items = collect(&provider, request("haiku", Vec::new())).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(6));
    assert_eq!(items, vec![Err(ProviderError::Unavailable("no output from claude for 1 s".into()))]);
    let captured = fixture.captured();
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
    assert!(gone_within(captured["child_pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
}

#[tokio::test]
async fn lines_that_are_not_json_or_too_long_are_skipped_up_to_fifty() {
    let fixture = Fixture::new(json!([{"garbage": 10}, {"big_line": 5000}, {"result": "fine"}]));
    let limits = Limits {
        line_bytes: 1000,
        ..Limits::default()
    };
    let items = collect(&fixture.provider().with_limits(limits), request("haiku", Vec::new())).await.unwrap();
    assert_eq!(without_usage(items), vec![text("fine")]);
    let fixture = Fixture::new(json!([{"garbage": 51}, {"result": "late"}]));
    let error = only_error(collect(&fixture.provider(), request("haiku", Vec::new())).await.unwrap());
    assert!(matches!(&error, ProviderError::Server(m) if m.contains("more than 50")), "{error:?}");
}

#[tokio::test]
async fn dropping_the_stream_kills_the_process_group_and_cleans_up() {
    let fixture = Fixture::new(json!([{"spawn_child": true}, {"text": "first"}, {"sleep": 60}]));
    let provider = fixture.provider();
    let mut stream = provider.stream(request("sonnet", tools())).await.unwrap();
    assert_eq!(stream.next().await, Some(text("fi")));
    let captured = fixture.captured();
    let cwd = PathBuf::from(captured["cwd"].as_str().unwrap());
    assert!(cwd.exists());
    assert_eq!(provider.bridge.sessions(), 1);
    drop(stream);
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
    assert!(gone_within(captured["child_pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
    let until = Instant::now() + Duration::from_secs(2);
    while (cwd.exists() || provider.bridge.sessions() > 0) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!cwd.exists());
    assert_eq!(provider.bridge.sessions(), 0);
}

#[tokio::test]
async fn the_process_group_is_killed_after_a_final_answer_too() {
    let fixture = Fixture::new(json!([{"spawn_child": true}, {"result": "done"}, {"sleep": 60}]));
    let items = collect(&fixture.provider(), request("haiku", Vec::new())).await.unwrap();
    assert_eq!(without_usage(items), vec![text("done")]);
    let captured = fixture.captured();
    // Killed before the stream ended: nothing is left to wait for.
    assert!(!alive(captured["pid"].as_u64().unwrap()));
    assert!(gone_within(captured["child_pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
}

#[tokio::test]
async fn calls_over_max_processes_wait_then_fail_as_unavailable() {
    let fixture = Fixture::new(json!([{"text": "busy"}, {"sleep": 60}]));
    let provider = provider_for(fixture.command.to_str().unwrap(), &[], 1).with_idle_timeout(Duration::from_secs(1));
    let mut first = provider.stream(request("haiku", Vec::new())).await.unwrap();
    assert_eq!(first.next().await, Some(text("bu")));
    let error = provider.stream(request("haiku", Vec::new())).await.map(|_| ()).unwrap_err();
    assert_eq!(error, ProviderError::Unavailable("all 1 claude processes of cc stayed busy for 1 s".into()));
    drop(first);
    // The slot is free again once the first call is gone.
    let quick = Fixture::new(json!([{"result": "ok"}]));
    let provider = ClaudeCodeProvider {
        command: quick.command.to_str().unwrap().into(),
        ..provider
    };
    let items = collect(&provider, request("haiku", Vec::new())).await.unwrap();
    assert_eq!(without_usage(items), vec![text("ok")]);
}
