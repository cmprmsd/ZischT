use serde_json::{json, Value};

use super::*;
use crate::config::{MaxTokensField, ModelConfig, ProviderKind};
use crate::provider::{CallUsage, ChatMessage, ImagePart, Role, ToolCallRequest, ToolSpec};

/// The stand-in for `claude`.
pub(super) fn fake() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/fakeclaude/fakeclaude.py")
}

/// A scratch directory removed when dropped.
pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new() -> Scratch {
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
        serde_json::from_str(&std::fs::read_to_string(&self.capture).expect("a capture file"))
            .unwrap()
    }

    fn provider(&self) -> ClaudeCodeProvider {
        provider_for(self.command.to_str().unwrap(), &[], 4)
    }
}

pub(super) fn provider_for(
    command: &str,
    env: &[&str],
    max_processes: usize,
) -> ClaudeCodeProvider {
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
                prices: None,
            },
            ModelConfig {
                id: "haiku".into(),
                display_name: None,
                context_window: 100_000,
                vision: false,
                max_tokens_field: MaxTokensField::default(),
                prices: None,
            },
        ],
        idle_timeout: Duration::from_secs(20),
        command: command.into(),
        env: env.iter().map(|s| s.to_string()).collect(),
        max_processes,
        config_dir: None,
        oauth_token: None,
        session_idle: test_session_idle(),
    };
    ClaudeCodeProvider::new(&config, Arc::new(Bridge::new()))
}

/// The live-session setting of the stage 1 tests: `ZISCHT_TEST_SESSION_IDLE_SECS`
/// (unset: 600, the default), so the whole set runs in both modes.
pub(crate) fn test_session_idle() -> Duration {
    Duration::from_secs(
        std::env::var("ZISCHT_TEST_SESSION_IDLE_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(600),
    )
}

pub(super) fn tools() -> Vec<ToolSpec> {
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
        continuity: Default::default(),
    }
}

pub(super) async fn collect(
    provider: &ClaudeCodeProvider,
    request: ChatRequest,
) -> Result<Vec<Item>, ProviderError> {
    let stream = provider.stream(request).await?;
    Ok(
        tokio::time::timeout(Duration::from_secs(30), stream.collect::<Vec<_>>())
            .await
            .expect("the stream ends"),
    )
}

pub(super) fn without_usage(items: Vec<Item>) -> Vec<Item> {
    items
        .into_iter()
        .filter(|item| !matches!(item, Ok(ProviderEvent::Usage(_))))
        .collect()
}

pub(super) fn text(text: &str) -> Item {
    Ok(ProviderEvent::TextDelta(text.into()))
}

/// Whether process `pid` still runs (a zombie counts as gone).
pub(super) fn alive(pid: u64) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            let state = stat
                .rsplit(')')
                .next()
                .unwrap_or("")
                .trim_start()
                .chars()
                .next();
            !matches!(state, Some('Z' | 'X'))
        }
        Err(_) => false,
    }
}

pub(super) async fn gone_within(pid: u64, limit: Duration) -> bool {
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
    let strings = |args: Vec<OsString>| {
        args.into_iter()
            .map(|a| a.into_string().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        strings(argv(
            "sonnet",
            Some(Path::new("/d/mcp.json")),
            Some(Path::new("/d/system.md"))
        )),
        vec![
            "-p",
            "--model",
            "sonnet",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "/d/mcp.json",
            "--allowedTools",
            "mcp__zischt",
            "--setting-sources",
            "",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--append-system-prompt-file",
            "/d/system.md",
        ]
    );
    assert_eq!(
        strings(argv("haiku", None, None)),
        vec![
            "-p",
            "--model",
            "haiku",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--disable-slash-commands",
            "--no-session-persistence",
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
    let env = child_env(
        &["CLAUDE_CODE_OAUTH_TOKEN".into(), "NOT_SET".into()],
        None,
        None,
        server,
    );
    let names: Vec<&str> = env.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        vec![
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "DISABLE_AUTOUPDATER",
            "DISABLE_ERROR_REPORTING",
            "DISABLE_TELEMETRY",
            "ENABLE_TOOL_SEARCH",
            "HOME",
            "LANG",
            "MAX_MCP_OUTPUT_TOKENS",
            "MCP_TOOL_TIMEOUT",
            "PATH",
        ]
    );
    assert_eq!(env["MCP_TOOL_TIMEOUT"], "86400000");
    assert_eq!(env["MAX_MCP_OUTPUT_TOKENS"], "1000000");
    assert_eq!(env["DISABLE_TELEMETRY"], "1");
    assert_eq!(env["ENABLE_TOOL_SEARCH"], "false");
    let with_dir = child_env(&[], Some(Path::new("/s/claude")), None, server);
    assert_eq!(with_dir["CLAUDE_CONFIG_DIR"], "/s/claude");
    assert!(!with_dir.contains_key("CLAUDE_CODE_OAUTH_TOKEN"));
    // A token of the configuration, which wins over one of the environment.
    let with_token = child_env(
        &["CLAUDE_CODE_OAUTH_TOKEN".into()],
        None,
        Some("from-the-file"),
        server,
    );
    assert_eq!(with_token["CLAUDE_CODE_OAUTH_TOKEN"], "from-the-file");
}

#[test]
fn private_directories_go_to_the_runtime_directory_first() {
    let lookup = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(*v))
        }
    };
    assert_eq!(
        private_base(lookup(&[
            ("RUNTIME_DIRECTORY", "/run/user/1/zischt-server:/x"),
            ("XDG_RUNTIME_DIR", "/run/user/1")
        ])),
        PathBuf::from("/run/user/1/zischt-server")
    );
    assert_eq!(
        private_base(lookup(&[("XDG_RUNTIME_DIR", "/run/user/1")])),
        PathBuf::from("/run/user/1")
    );
    assert_eq!(
        private_base(lookup(&[("XDG_RUNTIME_DIR", "")])),
        PathBuf::from("/tmp")
    );
    assert_eq!(
        private_base(lookup(&[("TMPDIR", "/var/tmp/x")])),
        PathBuf::from("/var/tmp/x")
    );
}

#[tokio::test]
async fn lines_are_split_and_blank_and_long_ones_handled() {
    let input: &[u8] = b"{\"a\":1}\n\n  \nxxxxxxxxxxxxxxxxxxxx\nshort\nyyyyyyyyyyyyyyyyyyyyyyyyy";
    let mut lines = Lines::new(input, 10);
    lines.chunk = vec![0; 3];
    assert_eq!(
        lines.next().await.unwrap(),
        Some(Line::Text(b"{\"a\":1}".to_vec()))
    );
    assert_eq!(lines.next().await.unwrap(), Some(Line::TooLong));
    assert_eq!(
        lines.next().await.unwrap(),
        Some(Line::Text(b"short".to_vec()))
    );
    assert_eq!(lines.next().await.unwrap(), Some(Line::TooLong));
    assert_eq!(lines.next().await.unwrap(), None);
    let mut last = Lines::new(&b"tail"[..], 10);
    assert_eq!(
        last.next().await.unwrap(),
        Some(Line::Text(b"tail".to_vec()))
    );
    assert_eq!(last.next().await.unwrap(), None);
}

#[tokio::test]
async fn a_text_answer_streams_with_usage_from_a_private_directory_that_is_removed() {
    let fixture = Fixture::new(json!([
        {"usage": {"input_tokens": 20, "cache_read_input_tokens": 5, "output_tokens": 9}},
        {"text": "Hello there"}, {"stop": "end_turn"}, {"result": "Hello there"}, {"sleep": 30}
    ]));
    let items = collect(&fixture.provider(), request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(
        items,
        vec![
            text("Hello"),
            text(" there"),
            Ok(ProviderEvent::Usage(CallUsage {
                prompt_tokens: 25,
                completion_tokens: 9,
                cache_read_tokens: 5,
                ..Default::default()
            }))
        ]
    );
    let captured = fixture.captured();
    let cwd = PathBuf::from(captured["cwd"].as_str().unwrap());
    assert!(cwd
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("zischt-claude-cwd-"));
    assert_eq!(captured["cwd_mode"], "700");
    assert_eq!(captured["files"], json!([]));
    let dir = PathBuf::from(captured["call_dir"].as_str().unwrap());
    let name = dir.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(
        call_dir_pid(&name),
        Some(std::process::id() as i32),
        "{name}"
    );
    assert_eq!(captured["call_dir_mode"], "700");
    // A helper-like call: no tools, so no MCP configuration.
    assert_eq!(captured["call_files"], json!([["system.md", "600"]]));
    assert_eq!(captured["append_text"], "SYSTEM-MARK be brief");
    let argv: Vec<String> = serde_json::from_value(captured["argv"].clone()).unwrap();
    let expected: Vec<String> =
        argv_strings(&super::argv("haiku", None, Some(&dir.join("system.md"))));
    assert_eq!(argv, expected);
    assert!(captured.get("mcp_config").is_none());
    assert_eq!(
        captured["stdin"],
        json!([{"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "USER-MARK list the files"}]}}])
    );
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(4)).await);
    assert!(
        removed_within(&dir, Duration::from_secs(2)).await,
        "the private directory is removed"
    );
}

pub(super) async fn removed_within(path: &Path, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while path.exists() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    !path.exists()
}

fn argv_strings(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|a| a.to_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn one_tool_call_ends_the_call_and_kills_claude() {
    let fixture = Fixture::new(json!([
        {"trap_term": true},
        {"text": "Listing."},
        {"tool": "run_shell_command", "input": {"command": "ls"}, "id": "toolu_1"},
        {"stop": "tool_use"},
        {"call_tool": "run_shell_command", "input": {"command": "ls"}, "id": "toolu_1"},
        {"sleep": 30}
    ]));
    let started = Instant::now();
    let items = collect(&fixture.provider(), request("sonnet", tools()))
        .await
        .unwrap();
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
    assert_eq!(
        captured["tools"][1]["inputSchema"],
        json!({"type": "object"})
    );
    assert_eq!(
        captured["handshake"],
        json!([
            ["server/discover", 200, -32601],
            ["initialize", 200],
            ["notifications/initialized", 202],
            ["GET", 405],
            ["tools/list", 200]
        ])
    );
    assert_eq!(
        captured["call_files"],
        json!([["mcp.json", "600"], ["system.md", "600"]])
    );
    assert_eq!(captured["files"], json!([]));
    let dir = PathBuf::from(captured["call_dir"].as_str().unwrap());
    let argv: Vec<String> = serde_json::from_value(captured["argv"].clone()).unwrap();
    assert_eq!(
        argv,
        argv_strings(&super::argv(
            "sonnet",
            Some(&dir.join("mcp.json")),
            Some(&dir.join("system.md"))
        ))
    );
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
    assert!(removed_within(&dir, Duration::from_secs(2)).await);
    // Ended with SIGTERM, which it handled.
    assert_eq!(fixture.captured()["terminated"], true);
}

#[tokio::test]
async fn two_tool_calls_in_one_message_come_in_order() {
    let fixture = Fixture::new(json!([
        {"tool": "grep", "input": {"queries": ["a"]}, "id": "toolu_A"},
        {"tool": "run_shell_command", "input": {"command": "pwd"}, "id": "toolu_B"},
        {"stop": "tool_use"},
        {"sleep": 30}
    ]));
    let items = collect(&fixture.provider(), request("sonnet", tools()))
        .await
        .unwrap();
    let names: Vec<(String, String)> = items
        .iter()
        .filter_map(|item| match item {
            Ok(ProviderEvent::ToolCall(call)) => Some((call.id.clone(), call.name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        names,
        vec![
            ("toolu_A".into(), "grep".into()),
            ("toolu_B".into(), "run_shell_command".into())
        ]
    );
}

#[tokio::test]
async fn a_tool_call_seen_only_by_the_bridge_ends_the_call_after_the_grace() {
    let fixture = Fixture::new(json!([
        {"call_tool": "grep", "input": {"queries": ["b"]}, "id": "toolu_M"},
        {"sleep": 30}
    ]));
    let started = Instant::now();
    let items = collect(&fixture.provider(), request("sonnet", tools()))
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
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

/// An environment for a call: `pairs`, PATH from the test process (the
/// stand-in needs python3), nothing else.
fn env_source(pairs: Vec<(&'static str, OsString)>) -> EnvSource {
    let path = std::env::var_os("PATH");
    Arc::new(move |name: &str| {
        if name == "PATH" {
            return path.clone();
        }
        pairs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.clone())
    })
}

#[tokio::test]
async fn the_environment_is_exactly_the_allowlist_listed_names_and_fixed_values() {
    let scratch = Scratch::new();
    let capture = scratch.0.join("capture.json");
    let script = scratch.0.join("script.json");
    std::fs::write(&script, r#"[{"result": "ok"}]"#).unwrap();
    let source = env_source(vec![
        ("HOME", scratch.0.clone().into()),
        ("LANG", "C.UTF-8".into()),
        ("RUNTIME_DIRECTORY", scratch.0.clone().into()),
        ("FAKECLAUDE_CAPTURE", capture.clone().into()),
        ("FAKECLAUDE_SCRIPT", script.clone().into()),
        ("ZISCHT_CC_TEST_LISTED", "listed".into()),
        ("ZISCHT_CC_TEST_UNLISTED", "must-not-pass".into()),
        ("ZISCHT_TOKEN", "must-not-pass".into()),
    ]);
    let listed = [
        "ZISCHT_CC_TEST_LISTED",
        "FAKECLAUDE_CAPTURE",
        "FAKECLAUDE_SCRIPT",
        "ZISCHT_CC_TEST_NOT_SET",
    ];
    let provider = provider_for(fake().to_str().unwrap(), &listed, 4).with_env_source(source);
    let items = collect(&provider, request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(without_usage(items), vec![text("ok")]);
    let captured: Value =
        serde_json::from_str(&std::fs::read_to_string(&capture).unwrap()).unwrap();
    let got: Vec<String> = serde_json::from_value(captured["env_names"].clone()).unwrap();
    assert_eq!(
        got,
        vec![
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "DISABLE_AUTOUPDATER",
            "DISABLE_ERROR_REPORTING",
            "DISABLE_TELEMETRY",
            "ENABLE_TOOL_SEARCH",
            "FAKECLAUDE_CAPTURE",
            "FAKECLAUDE_SCRIPT",
            "HOME",
            "LANG",
            "MAX_MCP_OUTPUT_TOKENS",
            "MCP_TOOL_TIMEOUT",
            "PATH",
            "ZISCHT_CC_TEST_LISTED",
        ]
    );
    // The private directories went to the source's RUNTIME_DIRECTORY.
    assert!(captured["cwd"]
        .as_str()
        .unwrap()
        .starts_with(scratch.0.to_str().unwrap()));
}

#[tokio::test]
async fn the_working_directory_is_one_per_provider_and_stays_empty() {
    let runtime = Scratch::new();
    let fixture = Fixture::new(json!([{"result": "ok"}]));
    let provider = fixture.provider().with_env_source(env_source(vec![(
        "RUNTIME_DIRECTORY",
        runtime.0.clone().into(),
    )]));
    let mut seen = Vec::new();
    for _ in 0..2 {
        collect(&provider, request("sonnet", tools()))
            .await
            .unwrap();
        let captured = fixture.captured();
        assert_eq!(captured["files"], json!([]));
        seen.push((
            captured["cwd"].as_str().unwrap().to_owned(),
            captured["call_dir"].as_str().unwrap().to_owned(),
        ));
    }
    assert_eq!(seen[0].0, seen[1].0, "the same working directory");
    assert_ne!(
        seen[0].1, seen[1].1,
        "a new directory for each call's files"
    );
    let cwd = PathBuf::from(&seen[0].0);
    assert_eq!(cwd.parent(), Some(runtime.0.as_path()));
    assert_eq!(cwd, work_dir(&runtime.0, "cc").unwrap());
    assert_eq!(
        std::fs::metadata(&cwd).unwrap().permissions().mode() & 0o777,
        0o700
    );
    // After the calls (and their live sessions, which end with the
    // provider) only the working directory is left, empty.
    drop(provider);
    for (_, dir) in &seen {
        assert!(removed_within(Path::new(dir), Duration::from_secs(4)).await);
    }
    assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0);
    let left: Vec<_> = std::fs::read_dir(&runtime.0)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left, vec![cwd.file_name().unwrap().to_owned()]);
}

#[tokio::test]
async fn config_dir_is_created_private_and_passed_as_claude_config_dir() {
    let scratch = Scratch::new();
    let dir = scratch.0.join("state/zischt-server/claude");
    let fixture = Fixture::new(json!([{"result": "ok"}]));
    let mut provider = fixture.provider();
    provider.config_dir = Some(dir.clone());
    collect(&provider, request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(fixture.captured()["config_dir"], dir.to_str().unwrap());
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    // Without it the variable is not set.
    let fixture = Fixture::new(json!([{"result": "ok"}]));
    collect(&fixture.provider(), request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(fixture.captured()["config_dir"], Value::Null);
}

#[test]
fn stale_call_directories_of_ended_servers_are_swept() {
    let base = Scratch::new();
    let before = std::time::SystemTime::now() - Duration::from_secs(5);
    let hex = "0123456789abcdef0123456789abcdef";
    // A pid that does not exist: above the kernel's limit.
    let dead = base.0.join(format!("zischt-claude-99999999-{hex}"));
    std::fs::create_dir(&dead).unwrap();
    std::fs::write(dead.join("mcp.json"), "{}").unwrap();
    let mine = base
        .0
        .join(format!("zischt-claude-{}-{hex}", std::process::id()));
    std::fs::create_dir(&mine).unwrap();
    let alive = base.0.join(format!("zischt-claude-1-{hex}"));
    std::fs::create_dir(&alive).unwrap();
    let work = work_dir(&base.0, "cc").unwrap();
    let other = base.0.join("zischt-claude-not-a-call");
    std::fs::create_dir(&other).unwrap();
    // A link with a stale name is not followed and not removed.
    let target = Scratch::new();
    std::fs::write(target.0.join("keep"), "x").unwrap();
    let link = base.0.join(format!("zischt-claude-99999998-{hex}"));
    std::os::unix::fs::symlink(&target.0, &link).unwrap();
    // Changed after this server started: a live server's, left alone.
    assert_eq!(sweep_stale(&base.0, before), 0);
    assert!(dead.exists());
    assert_eq!(
        sweep_stale(
            &base.0,
            std::time::SystemTime::now() + Duration::from_secs(5)
        ),
        1
    );
    assert!(!dead.exists());
    assert!(mine.exists() && alive.exists() && work.exists() && other.exists());
    assert!(std::fs::symlink_metadata(&link).is_ok() && target.0.join("keep").exists());
}

#[test]
fn sha256_is_the_standard_one() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// A shell in its own process group.
fn group_child(script: &str) -> (Child, Group) {
    let child = Command::new("sh")
        .arg("-c")
        .arg(script)
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let group = Group {
        pgid: child.id().map(|pid| pid as i32),
    };
    (child, group)
}

#[tokio::test]
async fn ending_a_process_terms_first_and_kills_only_what_ignores_it() {
    // Exits by itself within the wait.
    let (mut child, mut group) = group_child("sleep 0.2");
    assert_eq!(
        end_process(&mut child, &mut group, Duration::from_secs(2)).await,
        Ending::Exited
    );
    // Handles SIGTERM and exits cleanly: not killed.
    let (mut child, mut group) = group_child("trap 'exit 0' TERM; while :; do sleep 0.05; done");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    assert_eq!(
        end_process(&mut child, &mut group, Duration::ZERO).await,
        Ending::Terminated
    );
    assert_eq!(child.wait().await.unwrap().code(), Some(0));
    assert!(started.elapsed() < Duration::from_millis(900));
    // Ignores SIGTERM: killed after the grace.
    let (mut child, mut group) = group_child("trap '' TERM; while :; do sleep 0.05; done");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    assert_eq!(
        end_process(&mut child, &mut group, Duration::ZERO).await,
        Ending::Killed
    );
    assert!(started.elapsed() >= TERM_GRACE);
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&child.wait().await.unwrap()),
        Some(libc::SIGKILL)
    );
}

#[tokio::test]
async fn the_process_slot_is_freed_only_after_the_reap() {
    // Answers, then ignores SIGTERM: reaped only after the natural wait,
    // the term grace and the kill.
    let fixture =
        Fixture::new(json!([{"ignore_term": true}, {"result": "slow to go"}, {"sleep": 30}]));
    let provider = provider_for(fixture.command.to_str().unwrap(), &[], 1);
    let started = Instant::now();
    let items = collect(&provider, request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(without_usage(items), vec![text("slow to go")]);
    let answered = started.elapsed();
    let pid = fixture.captured()["pid"].as_u64().unwrap();
    // The stream did not wait for the process.
    assert!(alive(pid), "the stream waited for the reap");
    let quick = Fixture::new(json!([{"result": "ok"}]));
    let provider = ClaudeCodeProvider {
        command: quick.command.to_str().unwrap().into(),
        ..provider
    };
    let before = Instant::now();
    let items = collect(&provider, request("haiku", Vec::new()))
        .await
        .unwrap();
    let waited = before.elapsed();
    assert_eq!(without_usage(items), vec![text("ok")]);
    assert!(!alive(pid));
    assert!(
        waited + answered >= NATURAL_EXIT + TERM_GRACE - Duration::from_millis(300),
        "{waited:?} {answered:?}"
    );
}

#[test]
fn a_runtime_that_shuts_down_ends_a_running_call() {
    let fixture = Fixture::new(json!([{"spawn_child": true}, {"text": "first"}, {"sleep": 60}]));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let provider = fixture.provider();
    runtime.block_on(async {
        let mut stream = provider.stream(request("haiku", Vec::new())).await.unwrap();
        assert_eq!(stream.next().await, Some(text("fi")));
        // The stream stays alive: only the runtime goes.
        std::mem::forget(stream);
    });
    let captured = fixture.captured();
    runtime.shutdown_timeout(Duration::from_secs(1));
    let until = Instant::now() + Duration::from_secs(3);
    let (pid, child) = (
        captured["pid"].as_u64().unwrap(),
        captured["child_pid"].as_u64().unwrap(),
    );
    while (alive(pid) || alive(child)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(pid) && !alive(child));
}

#[tokio::test]
async fn output_keeps_the_bridge_grace_open_until_the_stream_shows_the_calls() {
    // The bridge gets a call first; the stream keeps printing for longer
    // than the grace, then shows both calls of the message.
    let mut steps =
        vec![json!({"call_tool": "grep", "input": {"queries": ["b"]}, "id": "toolu_M"})];
    for _ in 0..6 {
        steps.push(json!({"line": {"type": "keep_alive"}}));
        steps.push(json!({"sleep": 0.5}));
    }
    steps.push(json!({"tool": "grep", "input": {"queries": ["b"]}, "id": "toolu_M"}));
    steps.push(json!({"tool": "run_shell_command", "input": {"command": "pwd"}, "id": "toolu_N"}));
    steps.push(json!({"stop": "tool_use"}));
    steps.push(json!({"sleep": 30}));
    let fixture = Fixture::new(Value::Array(steps));
    let items = collect(&fixture.provider(), request("sonnet", tools()))
        .await
        .unwrap();
    let ids: Vec<String> = items
        .iter()
        .filter_map(|item| match item {
            Ok(ProviderEvent::ToolCall(call)) => Some(call.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, vec!["toolu_M", "toolu_N"]);
}

#[tokio::test]
async fn a_block_still_open_when_the_grace_ends_fails_the_call() {
    let event = |event: Value| json!({"line": {"type": "stream_event", "event": event}});
    let fixture = Fixture::new(json!([
        event(json!({"type": "message_start", "message": {"id": "m1"}})),
        event(json!({"type": "content_block_start", "index": 0, "content_block":
            {"type": "tool_use", "id": "toolu_open", "name": "mcp__zischt__grep", "input": {}}})),
        event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"quer"}})),
        {"call_tool": "run_shell_command", "input": {"command": "ls"}, "id": "toolu_other"},
        {"sleep": 30}
    ]));
    let items = collect(&fixture.provider(), request("sonnet", tools()))
        .await
        .unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    let error = only_error(items);
    assert!(
        matches!(&error, ProviderError::Server(m) if m.contains("never completed")),
        "{error:?}"
    );
}

#[tokio::test]
async fn tool_names_the_client_does_not_take_are_listed_as_aliases_and_mapped_back() {
    let odd = ToolSpec {
        name: "files.read now".into(),
        description: "Reads.".into(),
        parameters: json!({"type": "object"}),
    };
    let alias = bridge::tool_aliases(&["files.read now"]).remove(0);
    let fixture = Fixture::new(json!([
        {"tool": alias, "input": {"p": 1}, "id": "toolu_odd"}, {"stop": "tool_use"}, {"sleep": 30}
    ]));
    let items = collect(&fixture.provider(), request("sonnet", vec![odd]))
        .await
        .unwrap();
    assert_eq!(fixture.captured()["tools"][0]["name"], alias.as_str());
    let calls: Vec<&ToolCallRequest> = items
        .iter()
        .filter_map(|item| match item {
            Ok(ProviderEvent::ToolCall(call)) => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "files.read now");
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
    let error = provider
        .stream(request("haiku", Vec::new()))
        .await
        .map(|_| ())
        .unwrap_err();
    let ProviderError::Server(message) = &error else {
        panic!("{error:?}")
    };
    assert!(
        message.starts_with(
            "provider \"cc\": cannot start zischt-no-such-claude: No such file or directory"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn not_logged_in_names_the_fix() {
    let fixture = Fixture::new(json!([{"not_logged_in": true}]));
    let error = only_error(
        collect(&fixture.provider(), request("sonnet", tools()))
            .await
            .unwrap(),
    );
    let ProviderError::Server(message) = &error else {
        panic!("{error:?}")
    };
    assert!(
        message.contains(
            "Claude Code is not logged in for the server's user; run `claude auth login`"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn an_error_result_is_the_clis_text_cut_to_300_characters() {
    let long = format!("API Error: 529 overloaded {}", "z".repeat(400));
    let fixture = Fixture::new(json!([{"error_result": long}]));
    let items = collect(&fixture.provider(), request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(
        items,
        vec![Err(ProviderError::Other(long.chars().take(300).collect()))]
    );
}

#[tokio::test]
async fn an_exit_without_a_result_is_unavailable_and_a_survivor_is_killed() {
    let fixture = Fixture::new(
        json!([{"spawn_child": true}, {"text": "partial"}, {"stderr": "STDERR-MARK"}, {"exit": 3}]),
    );
    let items = collect(&fixture.provider(), request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(
        items.last(),
        Some(&Err(ProviderError::Unavailable(
            "claude exited with status 3".into()
        )))
    );
    let child = fixture.captured()["child_pid"].as_u64().unwrap();
    assert!(
        gone_within(child, Duration::from_secs(2)).await,
        "the child that outlived claude is killed"
    );
}

#[tokio::test]
async fn silence_past_the_idle_timeout_is_unavailable() {
    let fixture = Fixture::new(json!([{"spawn_child": true}, {"sleep": 30}]));
    let provider = fixture.provider().with_idle_timeout(Duration::from_secs(1));
    let started = Instant::now();
    let items = collect(&provider, request("haiku", Vec::new()))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(6));
    assert_eq!(
        items,
        vec![Err(ProviderError::Unavailable(
            "no output from claude for 1 s".into()
        ))]
    );
    let captured = fixture.captured();
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
    assert!(
        gone_within(
            captured["child_pid"].as_u64().unwrap(),
            Duration::from_secs(2)
        )
        .await
    );
}

#[tokio::test]
async fn lines_that_are_not_json_or_too_long_are_skipped_up_to_fifty() {
    let fixture = Fixture::new(json!([{"garbage": 10}, {"big_line": 5000}, {"result": "fine"}]));
    let limits = Limits {
        line_bytes: 1000,
        ..Limits::default()
    };
    let items = collect(
        &fixture.provider().with_limits(limits),
        request("haiku", Vec::new()),
    )
    .await
    .unwrap();
    assert_eq!(without_usage(items), vec![text("fine")]);
    let fixture = Fixture::new(json!([{"garbage": 51}, {"result": "late"}]));
    let error = only_error(
        collect(&fixture.provider(), request("haiku", Vec::new()))
            .await
            .unwrap(),
    );
    assert!(
        matches!(&error, ProviderError::Server(m) if m.contains("more than 50")),
        "{error:?}"
    );
}

#[tokio::test]
async fn dropping_the_stream_kills_the_process_group_and_cleans_up() {
    let fixture = Fixture::new(json!([{"spawn_child": true}, {"text": "first"}, {"sleep": 60}]));
    let provider = fixture.provider();
    let mut stream = provider.stream(request("sonnet", tools())).await.unwrap();
    assert_eq!(stream.next().await, Some(text("fi")));
    let captured = fixture.captured();
    let cwd = PathBuf::from(captured["call_dir"].as_str().unwrap());
    assert!(cwd.exists());
    assert_eq!(provider.bridge.sessions(), 1);
    drop(stream);
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(2)).await);
    assert!(
        gone_within(
            captured["child_pid"].as_u64().unwrap(),
            Duration::from_secs(2)
        )
        .await
    );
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
    let items = collect(&fixture.provider(), request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(without_usage(items), vec![text("done")]);
    let captured = fixture.captured();
    // Ended after the stream: a second to exit, then SIGTERM.
    assert!(gone_within(captured["pid"].as_u64().unwrap(), Duration::from_secs(4)).await);
    assert!(
        gone_within(
            captured["child_pid"].as_u64().unwrap(),
            Duration::from_secs(2)
        )
        .await
    );
}

#[tokio::test]
async fn calls_over_max_processes_wait_then_fail_as_unavailable() {
    let fixture = Fixture::new(json!([{"text": "busy"}, {"sleep": 60}]));
    let provider = provider_for(fixture.command.to_str().unwrap(), &[], 1)
        .with_idle_timeout(Duration::from_secs(1));
    let mut first = provider.stream(request("haiku", Vec::new())).await.unwrap();
    assert_eq!(first.next().await, Some(text("bu")));
    let error = provider
        .stream(request("haiku", Vec::new()))
        .await
        .map(|_| ())
        .unwrap_err();
    assert_eq!(
        error,
        ProviderError::Unavailable("all 1 claude processes of cc stayed busy for 1 s".into())
    );
    drop(first);
    // The slot is free again once the first call is gone.
    let quick = Fixture::new(json!([{"result": "ok"}]));
    let provider = ClaudeCodeProvider {
        command: quick.command.to_str().unwrap().into(),
        ..provider
    };
    let items = collect(&provider, request("haiku", Vec::new()))
        .await
        .unwrap();
    assert_eq!(without_usage(items), vec![text("ok")]);
}

#[tokio::test]
async fn a_working_directory_removed_between_calls_is_made_again() {
    let runtime = Scratch::new();
    let fixture = Fixture::new(json!([{"result": "ok"}]));
    let provider = fixture.provider().with_env_source(env_source(vec![(
        "RUNTIME_DIRECTORY",
        runtime.0.clone().into(),
    )]));
    collect(&provider, request("haiku", Vec::new()))
        .await
        .unwrap();
    let cwd = work_dir(&runtime.0, "cc").unwrap();
    // Something else empties the runtime directory between two calls.
    std::fs::remove_dir_all(&cwd).unwrap();
    let items = collect(&provider, request("sonnet", tools()))
        .await
        .unwrap();
    assert_eq!(without_usage(items), vec![text("ok")]);
    assert_eq!(fixture.captured()["cwd"], cwd.to_str().unwrap());
    // And a server starting now leaves it alone.
    assert_eq!(
        sweep_stale(
            &runtime.0,
            std::time::SystemTime::now() + Duration::from_secs(5)
        ),
        0
    );
    assert!(cwd.is_dir());
}

#[test]
fn a_start_that_finds_nothing_names_the_program_or_the_directory() {
    let provider = provider_for("claude", &[], 4);
    let scratch = Scratch::new();
    let enoent = || std::io::Error::from_raw_os_error(libc::ENOENT);
    let program = scratch.0.join("bin/claude.exe");
    let ProviderError::Server(gone) = provider.spawn_error(&program, &scratch.0, enoent()) else {
        panic!()
    };
    assert!(
        gone.contains(&format!("{} is gone", program.display())),
        "{gone}"
    );
    std::fs::write(scratch.0.join("claude"), "").unwrap();
    let missing = scratch.0.join("zischt-claude-cwd-x");
    let ProviderError::Server(dir) =
        provider.spawn_error(&scratch.0.join("claude"), &missing, enoent())
    else {
        panic!()
    };
    assert!(
        dir.contains(&format!(
            "working directory {} is missing",
            missing.display()
        )),
        "{dir}"
    );
    let ProviderError::Server(other) =
        provider.spawn_error(&scratch.0.join("claude"), &scratch.0, enoent())
    else {
        panic!()
    };
    assert!(
        other.starts_with("provider \"cc\": cannot start claude: No such file"),
        "{other}"
    );
}
