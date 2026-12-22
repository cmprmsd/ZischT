use super::*;
use crate::provider::{Role, ToolCallRequest};

fn plain(role: Role, content: &str) -> ChatMessage {
    ChatMessage {
        role,
        content: content.to_owned(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        images: Vec::new(),
    }
}

fn call(id: &str) -> ChatMessage {
    ChatMessage {
        tool_calls: vec![ToolCallRequest {
            id: id.to_owned(),
            name: "grep".to_owned(),
            arguments: "{}".to_owned(),
        }],
        ..plain(Role::Assistant, "")
    }
}

fn result(id: &str, content: &str) -> ChatMessage {
    ChatMessage {
        tool_call_id: Some(id.to_owned()),
        ..plain(Role::Tool, content)
    }
}

/// A string of `tokens` estimated tokens.
fn text(tokens: usize) -> String {
    "x".repeat(tokens * 3)
}

/// A context window whose budget (80 %) is `tokens`.
fn window(tokens: u32) -> u32 {
    tokens * 5 / 4
}

#[test]
fn under_budget_is_untouched() {
    let mut messages = vec![
        plain(Role::System, &text(100)),
        plain(Role::User, &text(100)),
        call("a"),
        result("a", &text(100)),
        plain(Role::Assistant, &text(100)),
    ];
    let before = messages.clone();
    assert_eq!(fit(&mut messages, window(1_000)), Ok(()));
    assert_eq!(messages, before);
}

#[test]
fn oldest_tool_outputs_go_first() {
    let mut messages = vec![
        plain(Role::System, "s"),
        plain(Role::User, "q1"),
        call("a"),
        result("a", &text(400)),
        call("b"),
        result("b", &text(400)),
        plain(Role::User, "q2"),
        call("c"),
        result("c", &text(400)),
        plain(Role::Assistant, "done"),
    ];
    // Removing one output is enough.
    assert_eq!(fit(&mut messages, window(1_000)), Ok(()));
    assert_eq!(messages.len(), 10, "no message is dropped");
    assert_eq!(messages[3].content, OUTPUT_REMOVED);
    assert_eq!(messages[3].tool_call_id.as_deref(), Some("a"));
    assert_eq!(messages[5].content, text(400));
    assert_eq!(messages[8].content, text(400));

    // Outputs among the last four messages are kept even when over budget,
    // and the conversation is shortened instead.
    let mut messages = vec![
        plain(Role::System, "s"),
        plain(Role::User, &text(100)),
        call("a"),
        result("a", &text(400)),
        plain(Role::User, "q2"),
        call("b"),
        result("b", &text(400)),
        plain(Role::Assistant, "done"),
    ];
    assert_eq!(fit(&mut messages, window(450)), Ok(()));
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[1].content, "q2");
    assert_eq!(messages[3].content, text(400));
}

#[test]
fn tool_calls_and_results_are_dropped_together() {
    let mut messages = vec![
        plain(Role::System, "s"),
        plain(Role::User, &text(300)),
        call("a"),
        result("a", "short"),
        plain(Role::Assistant, &text(300)),
        plain(Role::User, &text(300)),
        call("b"),
        result("b", "short"),
        plain(Role::User, "q3"),
        plain(Role::Assistant, "a3"),
    ];
    assert_eq!(fit(&mut messages, window(800)), Ok(()));
    // The first span (q1 and everything up to q2) goes as a whole.
    let roles: Vec<Role> = messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![
            Role::System,
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::User,
            Role::Assistant
        ]
    );
    assert_eq!(messages[2].tool_calls[0].id, "b");
    assert_eq!(messages[3].tool_call_id.as_deref(), Some("b"));
    // Every remaining call still has its result right after it.
    for (index, message) in messages.iter().enumerate() {
        for call in &message.tool_calls {
            assert_eq!(
                messages[index + 1].tool_call_id.as_deref(),
                Some(call.id.as_str())
            );
        }
    }
}

#[test]
fn too_large_when_the_last_turn_alone_exceeds_the_budget() {
    let mut messages = vec![
        plain(Role::System, "s"),
        plain(Role::User, "q1"),
        plain(Role::Assistant, "a1"),
        plain(Role::User, &text(2_000)),
    ];
    assert_eq!(fit(&mut messages, window(1_000)), Err(TooLarge));

    // The system message counts too.
    let mut messages = vec![
        plain(Role::System, &text(900)),
        plain(Role::User, &text(200)),
    ];
    assert_eq!(fit(&mut messages, window(1_000)), Err(TooLarge));
}

#[test]
fn system_message_is_never_removed() {
    let mut messages = vec![
        plain(Role::System, &text(500)),
        plain(Role::User, &text(400)),
        plain(Role::Assistant, &text(400)),
        plain(Role::User, "q2"),
    ];
    assert_eq!(fit(&mut messages, window(1_000)), Ok(()));
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, Role::System);
    assert_eq!(messages[0].content, text(500));
    assert_eq!(messages[1].content, "q2");
}

#[test]
fn images_count_toward_the_budget() {
    let with_image = |content: &str| ChatMessage {
        images: vec![crate::provider::ImagePart {
            mime: "image/png".to_owned(),
            base64: "aW1n".to_owned(),
        }],
        ..plain(Role::User, content)
    };
    let mut messages = vec![
        plain(Role::System, "s"),
        with_image("q1"),
        plain(Role::Assistant, "a1"),
        with_image("q2"),
    ];
    // Two images do not fit 1 500 tokens; the older turn goes.
    assert_eq!(fit(&mut messages, window(1_500)), Ok(()));
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].content, "q2");
}

#[test]
fn the_request_limit_lowers_the_window_but_never_raises_it() {
    assert_eq!(context_window(128_000, 0), 128_000);
    assert_eq!(context_window(128_000, 32_000), 32_000);
    assert_eq!(context_window(32_000, 128_000), 32_000);
}

#[test]
fn dropped_counts_the_messages_fit_would_drop() {
    let messages = vec![
        plain(Role::System, "s"),
        plain(Role::User, &text(40)),
        plain(Role::Assistant, &text(40)),
        plain(Role::User, &text(10)),
    ];
    assert_eq!(dropped(&messages, window(100)), Ok(0));
    assert_eq!(dropped(&messages, window(60)), Ok(2));
    assert_eq!(dropped(&messages, window(5)), Err(TooLarge));
}

fn summary() -> ChatMessage {
    crate::agent::history::summary_message(&"s".repeat(600))
}

#[test]
fn fit_keeps_a_summary_and_drops_the_turns_after_it_first() {
    // Budget 800 tokens (2 400 characters).
    let mut messages = vec![
        ChatMessage::text(Role::System, "system"),
        summary(),
        ChatMessage::text(Role::User, format!("OLD {}", "a".repeat(900))),
        ChatMessage::text(Role::Assistant, "b".repeat(600)),
        ChatMessage::text(Role::User, format!("KEPT {}", "c".repeat(300))),
        ChatMessage::text(Role::User, "NEW"),
    ];
    assert_eq!(fit(&mut messages, 1_000), Ok(()));
    let contents: Vec<&str> = messages.iter().map(|m| &m.content[..3]).collect();
    assert_eq!(
        contents,
        vec!["sys", "The", "KEP", "NEW"],
        "the summary stays, the oldest turn goes"
    );
    // What a new summary would replace still counts from the start: here
    // the summary alone would do.
    let messages = vec![
        ChatMessage::text(Role::System, "system"),
        summary(),
        ChatMessage::text(Role::User, format!("OLD {}", "a".repeat(900))),
        ChatMessage::text(Role::Assistant, "b".repeat(600)),
        ChatMessage::text(Role::User, format!("KEPT {}", "c".repeat(300))),
        ChatMessage::text(Role::User, "NEW"),
    ];
    assert_eq!(dropped(&messages, 1_000), Ok(1));
}

#[test]
fn fit_drops_a_summary_only_when_only_the_last_turn_is_left_beside_it() {
    let mut messages = vec![
        ChatMessage::text(Role::System, "system"),
        summary(),
        ChatMessage::text(Role::User, format!("NEW {}", "n".repeat(2_000))),
    ];
    assert_eq!(fit(&mut messages, 1_000), Ok(()));
    assert_eq!(messages.len(), 2);
    assert!(messages[1].content.starts_with("NEW"));
}

#[test]
fn a_summary_that_has_to_go_goes_before_any_real_turn() {
    // [summary, T1, T2]: the newest turn T2 above three quarters of the
    // budget (800 tokens), T1 and T2 fitting without the summary, the
    // summary not fitting beside T2.
    let messages = vec![
        ChatMessage::text(Role::System, "system"),
        summary(),
        ChatMessage::text(Role::User, format!("T1Q {}", "a".repeat(150))),
        ChatMessage::text(Role::Assistant, format!("T1A {}", "b".repeat(150))),
        ChatMessage::text(Role::User, format!("T2Q {}", "n".repeat(1_950))),
    ];
    let tokens =
        |range: std::ops::Range<usize>| -> u64 { messages[range].iter().map(estimate).sum() };
    assert!(
        tokens(4..5) > 600,
        "T2 is above three quarters of the budget"
    );
    assert!(
        tokens(0..1) + tokens(2..5) <= 800,
        "T1 and T2 fit without the summary"
    );
    assert!(
        tokens(0..2) + tokens(4..5) > 800,
        "the summary does not fit beside T2"
    );
    let mut fitted = messages.clone();
    assert_eq!(fit(&mut fitted, 1_000), Ok(()));
    let contents: Vec<&str> = fitted.iter().map(|m| &m.content[..3]).collect();
    assert_eq!(
        contents,
        vec!["sys", "T1Q", "T1A", "T2Q"],
        "T1 is kept, the summary goes"
    );
}
