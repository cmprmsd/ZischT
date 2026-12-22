use serde_json::json;

use super::*;

fn parser(offered: &[&str]) -> Parser {
    Parser::new(
        "cc",
        offered
            .iter()
            .map(|s| (s.to_string(), s.to_string()))
            .collect(),
        Limits::default(),
    )
}

fn feed(parser: &mut Parser, lines: &[Value]) -> Vec<Step> {
    lines
        .iter()
        .flat_map(|line| parser.line(line.to_string().as_bytes()))
        .collect()
}

fn event(event: Value) -> Value {
    json!({"type": "stream_event", "event": event, "session_id": "s", "uuid": "u"})
}

fn text(text: &str) -> Step {
    Step::Event(ProviderEvent::TextDelta(text.to_owned()))
}

/// The lines observed from claude-code 2.1.353, not logged in.
fn not_logged_in() -> Vec<Value> {
    vec![
        json!({"type": "system", "subtype": "init", "cwd": "/tmp/x", "session_id": "s",
               "tools": ["mcp__zischt__read_file", "mcp__zischt__run_shell_command"],
               "mcp_servers": [{"name": "zischt", "status": "connected"}],
               "model": "claude-sonnet", "permissionMode": "default", "apiKeySource": "none"}),
        json!({"type": "system", "subtype": "status", "status": "requesting"}),
        json!({"type": "assistant", "message": {"id": "m0", "model": "<synthetic>", "role": "assistant",
               "stop_reason": "stop_sequence", "type": "message",
               "content": [{"type": "text", "text": "Not logged in · Please run /login"}],
               "usage": {"input_tokens": 0, "output_tokens": 0}}}),
        json!({"type": "result", "subtype": "success", "is_error": true, "duration_ms": 12,
               "result": "Not logged in · Please run /login", "terminal_reason": "api_error",
               "usage": {"input_tokens": 0, "cache_creation_input_tokens": 0,
                         "cache_read_input_tokens": 0, "output_tokens": 0}}),
    ]
}

#[test]
fn the_observed_not_logged_in_stream_is_the_login_error_without_text() {
    let mut p = parser(&["read_file", "run_shell_command"]);
    let steps = feed(&mut p, &not_logged_in());
    assert_eq!(steps.len(), 1, "{steps:?}");
    let Step::Fail(ProviderError::Server(message)) = &steps[0] else {
        panic!("{steps:?}")
    };
    assert!(
        message.contains("not logged in for the server's user"),
        "{message}"
    );
    assert!(message.contains("claude auth login"), "{message}");
    assert_eq!(p.usage(), None);
}

/// A text answer streamed as partial events, then the assistant line and the result.
fn streamed_answer() -> Vec<Value> {
    vec![
        json!({"type": "system", "subtype": "init", "apiKeySource": "none", "mcp_servers": []}),
        event(
            json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant",
              "content": [], "usage": {"input_tokens": 10, "cache_read_input_tokens": 100,
              "cache_creation_input_tokens": 5, "output_tokens": 1}}}),
        ),
        event(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hmm"}}),
        ),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hel"}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "lo"}}),
        ),
        event(json!({"type": "content_block_stop", "index": 1})),
        json!({"type": "assistant", "message": {"id": "msg_1", "model": "claude-sonnet", "role": "assistant",
               "content": [{"type": "text", "text": "Hello"}], "stop_reason": null}}),
        event(
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 7}}),
        ),
        event(json!({"type": "message_stop"})),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "Hello",
               "usage": {"input_tokens": 10, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 5,
                         "output_tokens": 7}}),
    ]
}

#[test]
fn partial_text_streams_once_thinking_is_dropped_and_the_result_ends_the_call() {
    let mut p = parser(&[]);
    let steps = feed(&mut p, &streamed_answer());
    assert_eq!(steps, vec![text("Hel"), text("lo"), Step::Finished]);
    assert_eq!(
        p.usage(),
        Some(ProviderEvent::Usage(CallUsage {
            prompt_tokens: 115,
            completion_tokens: 7,
            cache_read_tokens: 100,
            cache_write_tokens: 5,
            ..Default::default()
        }))
    );
}

#[test]
fn text_only_in_assistant_lines_is_emitted_per_block_once() {
    let mut p = parser(&[]);
    let assistant = |content: Value| json!({"type": "assistant", "message": {"id": "msg_2", "model": "claude-sonnet", "content": content}});
    let steps = feed(
        &mut p,
        &[
            assistant(json!([{"type": "text", "text": "First."}])),
            // A message split over lines: the next block alone, then a repeat.
            assistant(json!([{"type": "text", "text": "Second."}])),
            assistant(
                json!([{"type": "text", "text": "First."}, {"type": "text", "text": "Second."}]),
            ),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "First.Second."}),
        ],
    );
    assert_eq!(steps, vec![text("First."), text("Second."), Step::Finished]);
}

#[test]
fn a_result_alone_gives_its_text() {
    let mut p = parser(&[]);
    let steps = feed(
        &mut p,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Only here"}),
        ],
    );
    assert_eq!(steps, vec![text("Only here"), Step::Finished]);
}

fn tool_use_message(stop_in_assistant: bool) -> Vec<Value> {
    vec![
        event(
            json!({"type": "message_start", "message": {"id": "msg_3", "usage": {"input_tokens": 50, "output_tokens": 1}}}),
        ),
        event(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Running."}}),
        ),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(
            json!({"type": "content_block_start", "index": 1, "content_block":
              {"type": "tool_use", "id": "toolu_A", "name": "mcp__zischt__run_shell_command", "input": {}}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"comm"}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "and\":\"ls\"}"}}),
        ),
        event(json!({"type": "content_block_stop", "index": 1})),
        event(
            json!({"type": "content_block_start", "index": 2, "content_block":
              {"type": "tool_use", "id": "toolu_B", "name": "mcp__zischt__grep", "input": {}}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": ""}}),
        ),
        event(json!({"type": "content_block_stop", "index": 2})),
        json!({"type": "assistant", "message": {"id": "msg_3", "model": "claude-sonnet",
               "content": [{"type": "tool_use", "id": "toolu_B", "name": "mcp__zischt__grep", "input": {"queries": ["x"]}}],
               "stop_reason": if stop_in_assistant { json!("tool_use") } else { Value::Null }}}),
        event(
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 30}}),
        ),
        event(json!({"type": "message_stop"})),
    ]
}

#[test]
fn two_tool_calls_of_one_message_end_the_call_in_order_with_the_prefix_off() {
    let mut p = parser(&["run_shell_command", "grep"]);
    let steps = feed(&mut p, &tool_use_message(false));
    assert_eq!(steps, vec![text("Running."), Step::ToolUse]);
    let calls = p.tool_calls().unwrap();
    assert_eq!(
        calls,
        vec![
            ToolCallRequest {
                id: "toolu_A".into(),
                name: "run_shell_command".into(),
                arguments: "{\"command\":\"ls\"}".into()
            },
            // The assistant line's complete input wins over the fragments.
            ToolCallRequest {
                id: "toolu_B".into(),
                name: "grep".into(),
                arguments: "{\"queries\":[\"x\"]}".into()
            },
        ]
    );
    assert_eq!(
        p.usage(),
        Some(ProviderEvent::Usage(CallUsage {
            prompt_tokens: 50,
            completion_tokens: 30,
            ..Default::default()
        }))
    );
}

#[test]
fn a_tool_use_stop_in_an_assistant_line_ends_the_call_too() {
    let mut p = parser(&["grep"]);
    let lines = vec![
        json!({"type": "assistant", "message": {"id": "m", "model": "claude-sonnet", "stop_reason": "tool_use",
        "content": [{"type": "text", "text": "Looking."},
                    {"type": "tool_use", "id": "toolu_C", "name": "mcp__zischt__grep", "input": {"queries": ["y"]}}]}}),
    ];
    assert_eq!(feed(&mut p, &lines), vec![text("Looking."), Step::ToolUse]);
    assert_eq!(
        p.tool_calls().unwrap()[0].arguments,
        "{\"queries\":[\"y\"]}"
    );
}

#[test]
fn a_tool_result_line_ends_the_call_after_a_tool_call() {
    let mut p = parser(&["grep"]);
    let lines = vec![
        json!({"type": "assistant", "message": {"id": "m", "model": "x",
            "content": [{"type": "tool_use", "id": "toolu_D", "name": "mcp__zischt__grep", "input": {}}]}}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_D", "content": "x"}]}}),
    ];
    assert_eq!(feed(&mut p, &lines), vec![Step::ToolUse]);
}

#[test]
fn a_tool_that_was_not_offered_or_lacks_the_prefix_fails_without_content() {
    for name in [
        "mcp__zischt__delete_everything",
        "run_shell_command",
        "mcp__other__grep",
    ] {
        let mut p = parser(&["run_shell_command"]);
        let line = json!({"type": "assistant", "message": {"id": "m", "model": "x", "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": "t", "name": name, "input": {"secret": "ARG-MARK"}}]}});
        assert_eq!(feed(&mut p, &[line]), vec![Step::ToolUse]);
        let error = p.tool_calls().unwrap_err();
        let ProviderError::Server(message) = &error else {
            panic!("{error:?}")
        };
        assert!(message.contains("not offered"), "{message}");
        assert!(
            !message.contains("ARG-MARK") && !message.contains("delete"),
            "{message}"
        );
    }
}

#[test]
fn a_bridge_call_counts_once_beside_its_stream_call() {
    let mut p = parser(&["grep", "run_shell_command"]);
    feed(&mut p, &tool_use_message(false)[..8]);
    p.bridge_call(
        Some("toolu_A"),
        "run_shell_command",
        json!({"command": "ls"}),
    )
    .unwrap();
    p.bridge_call(None, "grep", json!({"queries": ["z"]}))
        .unwrap();
    let calls = p.tool_calls().unwrap();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(
        (calls[0].id.as_str(), calls[1].name.as_str()),
        ("toolu_A", "grep")
    );
    assert_eq!(calls[1].arguments, "{\"queries\":[\"z\"]}");
    assert!(!calls[1].id.is_empty());
}

#[test]
fn unknown_lines_types_and_fields_are_ignored() {
    let mut p = parser(&[]);
    let steps = feed(
        &mut p,
        &[
            json!({"type": "rate_limit_event", "rate_limit_info": {}}),
            json!({"type": "system", "subtype": "compact_boundary"}),
            json!({"type": "stream_event", "event": {"type": "ping"}}),
            json!({"type": "assistant", "message": {"id": "m", "model": "x", "content": [{"type": "server_tool_use", "id": "s"}], "new_field": 1}}),
            json!({"no_type": true}),
        ],
    );
    assert!(steps.is_empty(), "{steps:?}");
    assert_eq!(p.bad_lines(), 0);
}

#[test]
fn lines_that_are_not_json_are_counted_and_fifty_one_fail_the_call() {
    let mut p = parser(&[]);
    for _ in 0..MAX_BAD_LINES {
        assert!(p.line(b"not json PRIVATE-MARK").is_empty());
    }
    assert_eq!(p.bad_lines(), 50);
    let steps = p.line(b"[1,2]");
    let [Step::Fail(ProviderError::Server(message))] = steps.as_slice() else {
        panic!("{steps:?}")
    };
    assert!(message.contains("more than 50"), "{message}");
    assert!(!message.contains("PRIVATE"), "{message}");
}

#[test]
fn a_bridge_that_did_not_connect_fails_a_call_with_tools() {
    let init = json!({"type": "system", "subtype": "init", "mcp_servers": [{"name": "zischt", "status": "failed"}]});
    let mut p = parser(&["grep"]);
    let steps = feed(&mut p, &[init.clone()]);
    let [Step::Fail(ProviderError::Server(message))] = steps.as_slice() else {
        panic!("{steps:?}")
    };
    assert!(message.contains("tool bridge (status failed)"), "{message}");
    // Without tools there is no bridge to miss.
    assert!(feed(&mut parser(&[]), &[init]).is_empty());
    let needs_auth = json!({"type": "system", "subtype": "init", "mcp_servers": [{"name": "zischt", "status": "needs-auth"}]});
    assert!(matches!(
        feed(&mut parser(&["grep"]), &[needs_auth]).as_slice(),
        [Step::Fail(_)]
    ));
    // Missing from the list while tools were offered.
    let missing = json!({"type": "system", "subtype": "init", "mcp_servers": [{"name": "other", "status": "connected"}]});
    let steps = feed(&mut parser(&["grep"]), &[missing]);
    assert!(
        matches!(steps.as_slice(), [Step::Fail(ProviderError::Server(m))] if m.contains("did not load")),
        "{steps:?}"
    );
}

#[test]
fn other_bridge_states_pass() {
    for status in ["connected", "pending", "connecting", "some-new-state"] {
        let init = json!({"type": "system", "subtype": "init", "mcp_servers": [{"name": "zischt", "status": status}]});
        assert!(feed(&mut parser(&["grep"]), &[init]).is_empty(), "{status}");
    }
    // An init line without a server list is taken at its word.
    assert!(feed(
        &mut parser(&["grep"]),
        &[json!({"type": "system", "subtype": "init"})]
    )
    .is_empty());
}

#[test]
fn a_second_init_line_in_a_live_session_fails_only_on_a_definite_bridge_failure() {
    let init =
        |servers: Value| json!({"type": "system", "subtype": "init", "mcp_servers": servers});
    let ok = init(json!([{"name": "zischt", "status": "connected"}]));
    // A later turn of the same process: an init line again, with the bridge
    // connected, or (as a client may list it) without it.
    for again in [
        ok.clone(),
        init(json!([])),
        init(json!([{"name": "other", "status": "connected"}])),
    ] {
        let mut p = parser(&["grep"]).continuing();
        let steps = feed(
            &mut p,
            &[
                again.clone(),
                event(json!({"type": "message_start", "message": {"id": "m2"}})),
            ],
        );
        assert!(
            !steps.iter().any(|step| matches!(step, Step::Fail(_))),
            "{again}: {steps:?}"
        );
    }
    for status in ["failed", "needs-auth"] {
        let mut p = parser(&["grep"]).continuing();
        let steps = feed(
            &mut p,
            &[init(json!([{"name": "zischt", "status": status}]))],
        );
        assert!(
            matches!(steps.as_slice(), [Step::Fail(_)]),
            "{status}: {steps:?}"
        );
    }
    // Two init lines in one call are each taken like the first.
    let mut p = parser(&["grep"]);
    assert!(feed(&mut p, &[ok.clone(), ok]).is_empty());
}

fn tool_start(id: &str, index: u64) -> Value {
    event(
        json!({"type": "content_block_start", "index": index, "content_block":
        {"type": "tool_use", "id": id, "name": "mcp__zischt__grep", "input": {}}}),
    )
}

fn fragment(index: u64, json_text: &str) -> Value {
    event(
        json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": json_text}}),
    )
}

#[test]
fn a_block_that_never_completed_fails_the_call_with_no_tool_call() {
    let mut p = parser(&["grep"]);
    feed(
        &mut p,
        &[
            event(json!({"type": "message_start", "message": {"id": "m"}})),
            tool_start("toolu_done", 0),
            fragment(0, "{\"queries\":[\"a\"]}"),
            event(json!({"type": "content_block_stop", "index": 0})),
            tool_start("toolu_open", 1),
            fragment(1, "{\"queries\":[\"ARG-MARK"),
        ],
    );
    // The bridge's grace ran out here: the second block never completed.
    let error = p.tool_calls().unwrap_err();
    let ProviderError::Server(message) = &error else {
        panic!("{error:?}")
    };
    assert!(message.contains("never completed"), "{message}");
    assert!(!message.contains("ARG-MARK"), "{message}");
    // Completed blocks alone are given.
    let mut p = parser(&["grep"]);
    feed(
        &mut p,
        &[
            tool_start("toolu_done", 0),
            fragment(0, "{\"queries\":[\"a\"]}"),
            event(json!({"type": "content_block_stop", "index": 0})),
        ],
    );
    assert_eq!(
        p.tool_calls().unwrap()[0].arguments,
        "{\"queries\":[\"a\"]}"
    );
}

#[test]
fn arguments_from_fragments_must_be_json() {
    let mut p = parser(&["grep"]);
    feed(
        &mut p,
        &[
            tool_start("t", 0),
            fragment(0, "{\"queries\": [ARG-MARK"),
            event(json!({"type": "content_block_stop", "index": 0})),
        ],
    );
    let error = p.tool_calls().unwrap_err();
    let ProviderError::Server(message) = &error else {
        panic!("{error:?}")
    };
    assert!(message.contains("not JSON"), "{message}");
    assert!(!message.contains("ARG-MARK"), "{message}");
}

#[test]
fn max_tokens_inside_a_tool_use_block_fails_with_the_stop_reason() {
    let mut p = parser(&["grep"]);
    let steps = feed(
        &mut p,
        &[
            event(json!({"type": "message_start", "message": {"id": "m"}})),
            tool_start("t", 0),
            fragment(0, "{\"queries\": [\"a"),
            event(
                json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}, "usage": {"output_tokens": 9}}),
            ),
        ],
    );
    let [Step::Fail(ProviderError::Server(message))] = steps.as_slice() else {
        panic!("{steps:?}")
    };
    assert!(
        message.contains("stopped (max_tokens)") && message.contains("not run"),
        "{message}"
    );
    // After a completed tool call the same stop fails nothing.
    let mut p = parser(&["grep"]);
    let steps = feed(
        &mut p,
        &[
            tool_start("t", 0),
            fragment(0, "{}"),
            event(json!({"type": "content_block_stop", "index": 0})),
            event(json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}})),
        ],
    );
    assert!(steps.is_empty(), "{steps:?}");
}

#[test]
fn an_alias_is_mapped_back_to_the_terminals_name() {
    let alias = "my_tool_name_abc123";
    let mut p = Parser::new(
        "cc",
        vec![(alias.into(), "my.tool name".into())],
        Limits::default(),
    );
    let line = json!({"type": "assistant", "message": {"id": "m", "model": "x", "stop_reason": "tool_use",
        "content": [{"type": "tool_use", "id": "t", "name": format!("mcp__zischt__{alias}"), "input": {}}]}});
    assert_eq!(feed(&mut p, &[line]), vec![Step::ToolUse]);
    assert_eq!(p.tool_calls().unwrap()[0].name, "my.tool name");
    // The terminal's own name is not a name the bridge listed.
    let mut p = Parser::new(
        "cc",
        vec![(alias.into(), "my.tool name".into())],
        Limits::default(),
    );
    p.bridge_call(Some("t2"), "my.tool name", json!({}))
        .unwrap();
    assert!(p.tool_calls().is_err());
}

#[test]
fn result_errors_map_to_the_server_or_the_clis_words() {
    let error = |text: &str| result_error("cc", text, "success");
    // An expired subscription login names /login.
    assert!(
        matches!(error("OAuth token has expired. Please obtain a new token or run /login."),
        ProviderError::Server(m) if m.contains("not logged in"))
    );
    assert!(matches!(
        error("Invalid API key · Fix external API key"),
        ProviderError::InvalidApiKey
    ));
    // A 401 without those words is the CLI's own text.
    assert!(matches!(
        error("API Error: 401 something"),
        ProviderError::Other(_)
    ));
    assert_eq!(
        error("Prompt is too long"),
        ProviderError::ContextWindowExceeded
    );
    // A usage limit keeps its words: it says when it resets.
    let limit = "Claude usage limit reached. Your limit will reset at 5pm (Europe/Berlin).";
    assert_eq!(error(limit), ProviderError::Other(limit.to_owned()));
    let long = "x".repeat(400);
    assert_eq!(error(&long), ProviderError::Other("x".repeat(300)));
    let empty = result_error("cc", "", "error_during_execution");
    assert!(
        matches!(&empty, ProviderError::Server(m) if m.contains("(error_during_execution)")),
        "{empty:?}"
    );
}

#[test]
fn too_many_tool_calls_or_too_long_arguments_fail_the_call() {
    let limits = Limits {
        line_bytes: 1024,
        argument_bytes: 10,
        tool_calls: 1,
    };
    let mut p = Parser::new("cc", vec![("grep".into(), "grep".into())], limits);
    let start = |id: &str, index: u64| {
        event(
            json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": id, "name": "mcp__zischt__grep"}}),
        )
    };
    assert!(feed(&mut p, &[start("a", 0)]).is_empty());
    let steps = feed(&mut p, &[start("b", 1)]);
    assert!(
        matches!(steps.as_slice(), [Step::Fail(ProviderError::Server(m))] if m.contains("more than 1 tool calls")),
        "{steps:?}"
    );
    let mut p = Parser::new("cc", vec![("grep".into(), "grep".into())], limits);
    feed(&mut p, &[start("a", 0)]);
    let delta = event(
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"queries\": [1]}"}}),
    );
    let steps = feed(&mut p, &[delta]);
    assert!(
        matches!(steps.as_slice(), [Step::Fail(ProviderError::Server(m))] if m.contains("longer than 10 bytes")),
        "{steps:?}"
    );
}

/// Lines in the order claude-code 2.1.353 printed them for a message with
/// three tool calls (ids and text invented): each tool_use block's
/// `assistant` line comes before its `content_block_stop`, the first
/// argument fragment is empty, and `message_delta` carries the stop.
fn observed_three_calls() -> Vec<Value> {
    let call = |index: u64, id: &str, name: &str, fragments: &[&str], input: Value| {
        let mut lines = vec![event(
            json!({"type": "content_block_start", "index": index, "content_block":
            {"type": "tool_use", "id": id, "name": format!("mcp__zischt__{name}"), "input": {}, "caller": {"type": "direct"}}}),
        )];
        for fragment in fragments {
            lines.push(event(json!({"type": "content_block_delta", "index": index,
                "delta": {"type": "input_json_delta", "partial_json": fragment}})));
        }
        lines.push(json!({"type": "assistant", "parent_tool_use_id": null, "message": {"model": "claude-haiku", "id": "msg_obs",
            "type": "message", "role": "assistant", "stop_reason": null,
            "content": [{"type": "tool_use", "id": id, "name": format!("mcp__zischt__{name}"), "input": input, "caller": {"type": "direct"}}]}}));
        lines.push(event(json!({"type": "content_block_stop", "index": index})));
        lines
    };
    let mut lines = vec![
        json!({"type": "system", "subtype": "init", "tools": ["mcp__zischt__read_files", "mcp__zischt__run_shell_command"],
               "mcp_servers": [{"name": "zischt", "status": "connected", "source": "dynamic"}], "apiKeySource": "none"}),
        json!({"type": "system", "subtype": "status", "status": "requesting"}),
        event(
            json!({"type": "message_start", "message": {"id": "msg_obs", "type": "message", "role": "assistant", "content": [],
              "usage": {"input_tokens": 2, "cache_creation_input_tokens": 4000, "cache_read_input_tokens": 0, "output_tokens": 1}}}),
        ),
    ];
    lines.extend(call(
        0,
        "toolu_x1",
        "run_shell_command",
        &["", "{\"comma", "nd\": \"date\"}"],
        json!({"command": "date"}),
    ));
    lines.extend(call(
        1,
        "toolu_x2",
        "run_shell_command",
        &["", "{\"command\": \"pwd\"}"],
        json!({"command": "pwd"}),
    ));
    lines.extend(call(
        2,
        "toolu_x3",
        "read_files",
        &["", "{\"files\": [{\"name\": \"a\"}]}"],
        json!({"files": [{"name": "a"}]}),
    ));
    lines.push(event(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": null},
        "usage": {"input_tokens": 2, "cache_creation_input_tokens": 4000, "cache_read_input_tokens": 0, "output_tokens": 120,
                  "output_tokens_details": {"thinking_tokens": 0}}})));
    lines.push(event(json!({"type": "message_stop"})));
    lines
}

#[test]
fn the_observed_three_call_message_ends_at_its_message_delta_with_every_call() {
    let lines = observed_three_calls();
    let mut p = parser(&["run_shell_command", "read_files"]);
    let mut steps = Vec::new();
    let mut ended_at = None;
    for (i, line) in lines.iter().enumerate() {
        steps.extend(p.line(line.to_string().as_bytes()));
        if steps.contains(&Step::ToolUse) {
            ended_at = Some(i);
            break;
        }
    }
    // The call ends at the message_delta, not at the first complete block.
    assert_eq!(ended_at, Some(lines.len() - 2));
    assert_eq!(steps, vec![Step::ToolUse]);
    let calls = p.tool_calls().unwrap();
    let got: Vec<(&str, &str, &str)> = calls
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str(), c.arguments.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("toolu_x1", "run_shell_command", "{\"command\":\"date\"}"),
            ("toolu_x2", "run_shell_command", "{\"command\":\"pwd\"}"),
            ("toolu_x3", "read_files", "{\"files\":[{\"name\":\"a\"}]}"),
        ]
    );
    assert_eq!(
        p.usage(),
        Some(ProviderEvent::Usage(CallUsage {
            prompt_tokens: 4002,
            completion_tokens: 120,
            cache_write_tokens: 4000,
            ..Default::default()
        }))
    );
}

#[test]
fn the_observed_final_answer_with_thinking_streams_only_its_text() {
    let lines = vec![
        event(
            json!({"type": "message_start", "message": {"id": "msg_fin", "usage":
            {"input_tokens": 2, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 4000, "output_tokens": 1}}}),
        ),
        event(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        ),
        json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50, "estimated_tokens_delta": 50}),
        event(
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "", "estimated_tokens": 50}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "c2ln"}}),
        ),
        json!({"type": "assistant", "message": {"id": "msg_fin", "model": "claude-haiku", "stop_reason": null,
            "content": [{"type": "thinking", "thinking": "", "signature": "c2ln"}]}}),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "It is "}}),
        ),
        event(
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Monday."}}),
        ),
        json!({"type": "assistant", "message": {"id": "msg_fin", "model": "claude-haiku", "stop_reason": null,
            "content": [{"type": "text", "text": "It is Monday."}]}}),
        event(json!({"type": "content_block_stop", "index": 1})),
        event(
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage":
            {"input_tokens": 2, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 4000, "output_tokens": 80}}),
        ),
        event(json!({"type": "message_stop"})),
        json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "resetsAt": 1}}),
        // Summed over every model call of the process: not this call's.
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "It is Monday.",
            "terminal_reason": "completed", "num_turns": 2,
            "usage": {"input_tokens": 4, "cache_creation_input_tokens": 4100, "cache_read_input_tokens": 4000, "output_tokens": 200}}),
    ];
    let mut p = parser(&[]);
    assert_eq!(
        feed(&mut p, &lines),
        vec![text("It is "), text("Monday."), Step::Finished]
    );
    assert_eq!(
        p.usage(),
        Some(ProviderEvent::Usage(CallUsage {
            prompt_tokens: 4102,
            completion_tokens: 80,
            cache_read_tokens: 4000,
            cache_write_tokens: 100,
            ..Default::default()
        }))
    );
}

/// A recording of claude-code 2.1.353 (ids, signatures and texts replaced
/// by invented ones of the same shape) as stdout lines.
fn recording(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Feeds `lines` until the call would end; returns the steps and how many
/// lines were read.
fn until_end(p: &mut Parser, lines: &[Value]) -> (Vec<Step>, usize) {
    let mut steps = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let got = p.line(line.to_string().as_bytes());
        let end = got
            .iter()
            .any(|s| matches!(s, Step::ToolUse | Step::Finished | Step::Fail(_)));
        steps.extend(got);
        if end {
            return (steps, n + 1);
        }
    }
    (steps, lines.len())
}

/// The complete input of each tool_use block of the recording's `assistant` lines.
fn recorded_inputs(lines: &[Value]) -> Vec<(String, String, String)> {
    lines
        .iter()
        .filter(|l| l["type"] == "assistant")
        .flat_map(|l| l["message"]["content"].as_array().unwrap().clone())
        .filter(|b| b["type"] == "tool_use")
        .map(|b| {
            let name = b["name"]
                .as_str()
                .unwrap()
                .trim_start_matches(TOOL_PREFIX)
                .to_owned();
            (
                b["id"].as_str().unwrap().to_owned(),
                name,
                b["input"].to_string(),
            )
        })
        .collect()
}

/// The text the recording's last message answered.
fn recorded_answer(lines: &[Value]) -> String {
    lines.iter().rev().find(|l| l["type"] == "result").unwrap()["result"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn the_recording_plays_through(text: &str, calls: usize) {
    let lines = recording(text);
    // First process: the call ends at the message_delta with every call.
    let mut p = parser(&["read_file", "run_shell_command"]);
    let (steps, read) = until_end(&mut p, &lines);
    assert_eq!(steps, vec![Step::ToolUse]);
    let at = &lines[read - 1]["event"];
    assert_eq!(
        (at["type"].as_str(), at["delta"]["stop_reason"].as_str()),
        (Some("message_delta"), Some("tool_use"))
    );
    let got: Vec<(String, String, String)> = p
        .tool_calls()
        .unwrap()
        .into_iter()
        .map(|c| {
            // Fragments and the assistant line's input give the same JSON.
            let arguments: Value = serde_json::from_str(&c.arguments).unwrap();
            (c.id, c.name, arguments.to_string())
        })
        .collect();
    assert_eq!(got, recorded_inputs(&lines));
    assert_eq!(got.len(), calls);
    // Usage of that message: its message_start and message_delta.
    let start = &lines
        .iter()
        .find(|l| l["event"]["type"] == "message_start")
        .unwrap()["event"]["message"]["usage"];
    let delta = &lines[read - 1]["event"]["usage"];
    let prompt = delta["input_tokens"].as_u64().unwrap()
        + delta["cache_read_input_tokens"].as_u64().unwrap()
        + delta["cache_creation_input_tokens"].as_u64().unwrap();
    assert!(start["input_tokens"].is_u64());
    assert_eq!(
        p.usage(),
        Some(ProviderEvent::Usage(CallUsage {
            prompt_tokens: prompt as u32,
            completion_tokens: delta["output_tokens"].as_u64().unwrap() as u32,
            cache_read_tokens: delta["cache_read_input_tokens"].as_u64().unwrap() as u32,
            // The client writes to the one-hour cache only (its message_start
            // says so).
            cache_write_tokens: 0,
            cache_write_1h_tokens: start["cache_creation"]["ephemeral_1h_input_tokens"]
                .as_u64()
                .unwrap() as u32,
        }))
    );
    // Second process (the answer): from the next message on, the text
    // streams once, thinking stays out, the result ends the call.
    let next = read
        + lines[read..]
            .iter()
            .position(|l| l["event"]["type"] == "message_start")
            .unwrap();
    let mut p = parser(&["read_file", "run_shell_command"]);
    let (steps, _) = until_end(&mut p, &lines[next..]);
    assert_eq!(steps.last(), Some(&Step::Finished));
    let streamed: String = steps
        .iter()
        .filter_map(|s| match s {
            Step::Event(ProviderEvent::TextDelta(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(streamed, recorded_answer(&lines));
    assert!(!p.has_tool_calls());
}

#[test]
fn the_recorded_one_call_run_plays_through_the_parser() {
    the_recording_plays_through(
        include_str!("../../../tests/fixtures/claude_code/one-call-then-answer.jsonl"),
        1,
    );
}

#[test]
fn the_recorded_three_call_run_plays_through_the_parser() {
    the_recording_plays_through(
        include_str!("../../../tests/fixtures/claude_code/three-calls-then-answer.jsonl"),
        3,
    );
}

#[test]
fn cache_writes_are_split_by_lifetime_and_the_clients_cost_is_kept() {
    let usage = json!({"input_tokens": 4, "cache_read_input_tokens": 7541, "cache_creation_input_tokens": 900,
        "cache_creation": {"ephemeral_5m_input_tokens": 36, "ephemeral_1h_input_tokens": 864}, "output_tokens": 360});
    let lines = [
        event(
            json!({"type": "message_start", "message": {"id": "msg_c", "content": [], "usage": usage}}),
        ),
        event(
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": usage}),
        ),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "", "total_cost_usd": 0.00042861}),
    ];
    let mut p = parser(&[]);
    assert_eq!(p.client_cost_microusd(), None);
    feed(&mut p, &lines);
    assert_eq!(
        p.usage(),
        Some(ProviderEvent::Usage(CallUsage {
            prompt_tokens: 8445,
            completion_tokens: 360,
            cache_read_tokens: 7541,
            cache_write_tokens: 36,
            cache_write_1h_tokens: 864,
        }))
    );
    assert_eq!(p.client_cost_microusd(), Some(429));
}
