use serde_json::json;

use super::*;

fn parser(offered: &[&str]) -> Parser {
    Parser::new("cc", offered.iter().map(|s| s.to_string()).collect(), Limits::default())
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
    assert!(message.contains("not logged in for the server's user"), "{message}");
    assert!(message.contains("claude auth login"), "{message}");
    assert_eq!(p.usage(), None);
}

/// A text answer streamed as partial events, then the assistant line and the result.
fn streamed_answer() -> Vec<Value> {
    vec![
        json!({"type": "system", "subtype": "init", "apiKeySource": "none", "mcp_servers": []}),
        event(json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant",
              "content": [], "usage": {"input_tokens": 10, "cache_read_input_tokens": 100,
              "cache_creation_input_tokens": 5, "output_tokens": 1}}})),
        event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}})),
        event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hmm"}})),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})),
        event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hel"}})),
        event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "lo"}})),
        event(json!({"type": "content_block_stop", "index": 1})),
        json!({"type": "assistant", "message": {"id": "msg_1", "model": "claude-sonnet", "role": "assistant",
               "content": [{"type": "text", "text": "Hello"}], "stop_reason": null}}),
        event(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 7}})),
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
        Some(ProviderEvent::Usage {
            prompt_tokens: 115,
            completion_tokens: 7
        })
    );
}

#[test]
fn text_only_in_assistant_lines_is_emitted_per_block_once() {
    let mut p = parser(&[]);
    let assistant = |content: Value| {
        json!({"type": "assistant", "message": {"id": "msg_2", "model": "claude-sonnet", "content": content}})
    };
    let steps = feed(
        &mut p,
        &[
            assistant(json!([{"type": "text", "text": "First."}])),
            // A message split over lines: the next block alone, then a repeat.
            assistant(json!([{"type": "text", "text": "Second."}])),
            assistant(json!([{"type": "text", "text": "First."}, {"type": "text", "text": "Second."}])),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "First.Second."}),
        ],
    );
    assert_eq!(steps, vec![text("First."), text("Second."), Step::Finished]);
}

#[test]
fn a_result_alone_gives_its_text() {
    let mut p = parser(&[]);
    let steps = feed(&mut p, &[json!({"type": "result", "subtype": "success", "is_error": false, "result": "Only here"})]);
    assert_eq!(steps, vec![text("Only here"), Step::Finished]);
}

fn tool_use_message(stop_in_assistant: bool) -> Vec<Value> {
    vec![
        event(json!({"type": "message_start", "message": {"id": "msg_3", "usage": {"input_tokens": 50, "output_tokens": 1}}})),
        event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})),
        event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Running."}})),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(json!({"type": "content_block_start", "index": 1, "content_block":
              {"type": "tool_use", "id": "toolu_A", "name": "mcp__zischt__run_shell_command", "input": {}}})),
        event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"comm"}})),
        event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "and\":\"ls\"}"}})),
        event(json!({"type": "content_block_stop", "index": 1})),
        event(json!({"type": "content_block_start", "index": 2, "content_block":
              {"type": "tool_use", "id": "toolu_B", "name": "mcp__zischt__grep", "input": {}}})),
        event(json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": ""}})),
        event(json!({"type": "content_block_stop", "index": 2})),
        json!({"type": "assistant", "message": {"id": "msg_3", "model": "claude-sonnet",
               "content": [{"type": "tool_use", "id": "toolu_B", "name": "mcp__zischt__grep", "input": {"queries": ["x"]}}],
               "stop_reason": if stop_in_assistant { json!("tool_use") } else { Value::Null }}}),
        event(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 30}})),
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
        Some(ProviderEvent::Usage {
            prompt_tokens: 50,
            completion_tokens: 30
        })
    );
}

#[test]
fn a_tool_use_stop_in_an_assistant_line_ends_the_call_too() {
    let mut p = parser(&["grep"]);
    let lines = vec![json!({"type": "assistant", "message": {"id": "m", "model": "claude-sonnet", "stop_reason": "tool_use",
        "content": [{"type": "text", "text": "Looking."},
                    {"type": "tool_use", "id": "toolu_C", "name": "mcp__zischt__grep", "input": {"queries": ["y"]}}]}})];
    assert_eq!(feed(&mut p, &lines), vec![text("Looking."), Step::ToolUse]);
    assert_eq!(p.tool_calls().unwrap()[0].arguments, "{\"queries\":[\"y\"]}");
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
    for name in ["mcp__zischt__delete_everything", "run_shell_command", "mcp__other__grep"] {
        let mut p = parser(&["run_shell_command"]);
        let line = json!({"type": "assistant", "message": {"id": "m", "model": "x", "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": "t", "name": name, "input": {"secret": "ARG-MARK"}}]}});
        assert_eq!(feed(&mut p, &[line]), vec![Step::ToolUse]);
        let error = p.tool_calls().unwrap_err();
        let ProviderError::Server(message) = &error else { panic!("{error:?}") };
        assert!(message.contains("not offered"), "{message}");
        assert!(!message.contains("ARG-MARK") && !message.contains("delete"), "{message}");
    }
}

#[test]
fn a_bridge_call_counts_once_beside_its_stream_call() {
    let mut p = parser(&["grep", "run_shell_command"]);
    feed(&mut p, &tool_use_message(false)[..8]);
    p.bridge_call(Some("toolu_A"), "run_shell_command", json!({"command": "ls"})).unwrap();
    p.bridge_call(None, "grep", json!({"queries": ["z"]})).unwrap();
    let calls = p.tool_calls().unwrap();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!((calls[0].id.as_str(), calls[1].name.as_str()), ("toolu_A", "grep"));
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
    let [Step::Fail(ProviderError::Server(message))] = steps.as_slice() else { panic!("{steps:?}") };
    assert!(message.contains("more than 50"), "{message}");
    assert!(!message.contains("PRIVATE"), "{message}");
}

#[test]
fn a_bridge_that_did_not_connect_fails_a_call_with_tools() {
    let init = json!({"type": "system", "subtype": "init", "mcp_servers": [{"name": "zischt", "status": "failed"}]});
    let mut p = parser(&["grep"]);
    let steps = feed(&mut p, &[init.clone()]);
    let [Step::Fail(ProviderError::Server(message))] = steps.as_slice() else { panic!("{steps:?}") };
    assert!(message.contains("tool bridge (status failed)"), "{message}");
    // Without tools there is no bridge to miss.
    assert!(feed(&mut parser(&[]), &[init]).is_empty());
}

#[test]
fn result_errors_map_to_the_server_or_the_clis_words() {
    let error = |text: &str| result_error("cc", text, "success");
    // An expired subscription login names /login.
    assert!(matches!(error("OAuth token has expired. Please obtain a new token or run /login."),
        ProviderError::Server(m) if m.contains("not logged in")));
    assert!(matches!(error("Invalid API key · Fix external API key"), ProviderError::InvalidApiKey));
    // A 401 without those words is the CLI's own text.
    assert!(matches!(error("API Error: 401 something"), ProviderError::Other(_)));
    assert_eq!(error("Prompt is too long"), ProviderError::ContextWindowExceeded);
    // A usage limit keeps its words: it says when it resets.
    let limit = "Claude usage limit reached. Your limit will reset at 5pm (Europe/Berlin).";
    assert_eq!(error(limit), ProviderError::Other(limit.to_owned()));
    let long = "x".repeat(400);
    assert_eq!(error(&long), ProviderError::Other("x".repeat(300)));
    let empty = result_error("cc", "", "error_during_execution");
    assert!(matches!(&empty, ProviderError::Server(m) if m.contains("(error_during_execution)")), "{empty:?}");
}

#[test]
fn too_many_tool_calls_or_too_long_arguments_fail_the_call() {
    let limits = Limits { line_bytes: 1024, argument_bytes: 10, tool_calls: 1 };
    let mut p = Parser::new("cc", vec!["grep".into()], limits);
    let start = |id: &str, index: u64| {
        event(json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": id, "name": "mcp__zischt__grep"}}))
    };
    assert!(feed(&mut p, &[start("a", 0)]).is_empty());
    let steps = feed(&mut p, &[start("b", 1)]);
    assert!(matches!(steps.as_slice(), [Step::Fail(ProviderError::Server(m))] if m.contains("more than 1 tool calls")), "{steps:?}");
    let mut p = Parser::new("cc", vec!["grep".into()], limits);
    feed(&mut p, &[start("a", 0)]);
    let delta = event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"queries\": [1]}"}}));
    let steps = feed(&mut p, &[delta]);
    assert!(matches!(steps.as_slice(), [Step::Fail(ProviderError::Server(m))] if m.contains("longer than 10 bytes")), "{steps:?}");
}

/// Lines in the order claude-code 2.1.353 printed them for a message with
/// three tool calls (ids and text invented): each tool_use block's
/// `assistant` line comes before its `content_block_stop`, the first
/// argument fragment is empty, and `message_delta` carries the stop.
fn observed_three_calls() -> Vec<Value> {
    let call = |index: u64, id: &str, name: &str, fragments: &[&str], input: Value| {
        let mut lines = vec![event(json!({"type": "content_block_start", "index": index, "content_block":
            {"type": "tool_use", "id": id, "name": format!("mcp__zischt__{name}"), "input": {}, "caller": {"type": "direct"}}}))];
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
        event(json!({"type": "message_start", "message": {"id": "msg_obs", "type": "message", "role": "assistant", "content": [],
              "usage": {"input_tokens": 2, "cache_creation_input_tokens": 4000, "cache_read_input_tokens": 0, "output_tokens": 1}}})),
    ];
    lines.extend(call(0, "toolu_x1", "run_shell_command", &["", "{\"comma", "nd\": \"date\"}"], json!({"command": "date"})));
    lines.extend(call(1, "toolu_x2", "run_shell_command", &["", "{\"command\": \"pwd\"}"], json!({"command": "pwd"})));
    lines.extend(call(2, "toolu_x3", "read_files", &["", "{\"files\": [{\"name\": \"a\"}]}"], json!({"files": [{"name": "a"}]})));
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
    let got: Vec<(&str, &str, &str)> =
        calls.iter().map(|c| (c.id.as_str(), c.name.as_str(), c.arguments.as_str())).collect();
    assert_eq!(
        got,
        vec![
            ("toolu_x1", "run_shell_command", "{\"command\":\"date\"}"),
            ("toolu_x2", "run_shell_command", "{\"command\":\"pwd\"}"),
            ("toolu_x3", "read_files", "{\"files\":[{\"name\":\"a\"}]}"),
        ]
    );
    assert_eq!(p.usage(), Some(ProviderEvent::Usage { prompt_tokens: 4002, completion_tokens: 120 }));
}

#[test]
fn the_observed_final_answer_with_thinking_streams_only_its_text() {
    let lines = vec![
        event(json!({"type": "message_start", "message": {"id": "msg_fin", "usage":
            {"input_tokens": 2, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 4000, "output_tokens": 1}}})),
        event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}})),
        json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 50, "estimated_tokens_delta": 50}),
        event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "", "estimated_tokens": 50}})),
        event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "c2ln"}})),
        json!({"type": "assistant", "message": {"id": "msg_fin", "model": "claude-haiku", "stop_reason": null,
            "content": [{"type": "thinking", "thinking": "", "signature": "c2ln"}]}}),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})),
        event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "It is "}})),
        event(json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Monday."}})),
        json!({"type": "assistant", "message": {"id": "msg_fin", "model": "claude-haiku", "stop_reason": null,
            "content": [{"type": "text", "text": "It is Monday."}]}}),
        event(json!({"type": "content_block_stop", "index": 1})),
        event(json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage":
            {"input_tokens": 2, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 4000, "output_tokens": 80}})),
        event(json!({"type": "message_stop"})),
        json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "resetsAt": 1}}),
        // Summed over every model call of the process: not this call's.
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "It is Monday.",
            "terminal_reason": "completed", "num_turns": 2,
            "usage": {"input_tokens": 4, "cache_creation_input_tokens": 4100, "cache_read_input_tokens": 4000, "output_tokens": 200}}),
    ];
    let mut p = parser(&[]);
    assert_eq!(feed(&mut p, &lines), vec![text("It is "), text("Monday."), Step::Finished]);
    assert_eq!(p.usage(), Some(ProviderEvent::Usage { prompt_tokens: 4102, completion_tokens: 80 }));
}
