use serde_json::json;

use super::*;
use crate::provider::{ChatRequest, Continuity, ImagePart, ToolCallRequest};

fn user(text: &str) -> ChatMessage {
    ChatMessage::text(Role::User, text)
}

fn answer(text: &str) -> ChatMessage {
    ChatMessage::text(Role::Assistant, text)
}

fn call(id: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: id.into(),
        name: "run_shell_command".into(),
        arguments: r#"{"command":"ls"}"#.into(),
    }
}

fn calling(text: &str, ids: &[&str]) -> ChatMessage {
    ChatMessage {
        role: Role::Assistant,
        content: text.into(),
        tool_calls: ids.iter().map(|id| call(id)).collect(),
        ..Default::default()
    }
}

fn result(id: &str, text: &str) -> ChatMessage {
    ChatMessage {
        role: Role::Tool,
        content: text.into(),
        tool_call_id: Some(id.into()),
        ..Default::default()
    }
}

fn system(environment: &str) -> String {
    format!("You are the agent.\n\n## Environment\n\n{environment}\n## Project rules\n\nnone\n")
}

const ENV: &str = "- Working directory: /home/me\n- Current time: 2026-12-21T10:00:00Z\n";

fn tools() -> Vec<ToolSpec> {
    vec![ToolSpec {
        name: "run_shell_command".into(),
        description: "Runs a command.".into(),
        parameters: json!({"type": "object"}),
    }]
}

/// A request as the agent makes it: the system text with its environment
/// section's position (found here, by the test, as the agent knows it).
fn chat_request(
    conversation: &str,
    model: &str,
    tools: &[ToolSpec],
    system_text: &str,
    messages: &[ChatMessage],
) -> ChatRequest {
    let mut all = vec![ChatMessage::text(Role::System, system_text)];
    all.extend(messages.iter().cloned());
    let environment = system_text.find("\n## Environment\n\n").map(|start| {
        let body = start + "\n## Environment\n\n".len();
        let end = body
            + system_text[body..]
                .find("\n## ")
                .map_or(system_text.len() - body, |n| n);
        start..end
    });
    ChatRequest {
        model: model.into(),
        messages: all,
        tools: tools.to_vec(),
        max_tokens: None,
        continuity: Continuity {
            conversation: Some(conversation.into()),
            environment,
        },
    }
}

/// The facts of a session that was given `given` and waits in `state`.
fn session(given: &[ChatMessage], state: State) -> Facts {
    let request = chat_request("C", "sonnet", &tools(), &system(ENV), given);
    RequestFacts::of(&request).unwrap().facts(state)
}

fn idle_after(text: &str) -> State {
    State::Idle(answer_hash(text))
}

fn pending(ids: &[&str]) -> State {
    State::Pending(ids.iter().map(|id| call(id)).collect())
}

/// Matches `messages` (system message added) against `facts`.
fn check(
    facts: &Facts,
    model: &str,
    tools: &[ToolSpec],
    system_text: &str,
    messages: &[ChatMessage],
) -> Result<Continue, Miss> {
    let request = chat_request("C", model, tools, system_text, messages);
    match_request(facts, &RequestFacts::of(&request).unwrap())
}

#[test]
fn every_shape_of_a_request_matches_or_misses_as_it_should() {
    let first = vec![user("list the files")];
    let one_round = vec![user("list the files"), calling("Listing.", &["t1"])];
    let after_one = |extra: &[ChatMessage]| {
        let mut messages = vec![
            user("list the files"),
            calling("Listing.", &["t1"]),
            result("t1", "a b"),
        ];
        messages.extend(extra.iter().cloned());
        messages
    };
    let waits_one = session(&first, pending(&["t1"]));
    let waits_two = session(&first, pending(&["t1", "t2"]));
    let idle = session(&first, idle_after(" a b\n"));
    let streaming = session(&first, State::Streaming);
    let other_tools = vec![ToolSpec {
        name: "read_files".into(),
        description: "Reads.".into(),
        parameters: json!({}),
    }];
    let later_env = "- Working directory: /tmp\n- Current time: 2026-12-21T10:00:05Z\n";
    let mut with_image = result("t1", "a b");
    with_image.images.push(ImagePart {
        mime: "image/png".into(),
        base64: "AAAA".into(),
    });
    let mut edited = after_one(&[]);
    edited[2] = result("t1", "a b c");

    let ours = tools();
    let given_three = session(&after_one(&[]), idle_after("done"));
    let given_five = session(&after_one(&[answer("done"), user("more")]), idle_after("x"));
    #[rustfmt::skip]
    let table: Vec<(&str, &Facts, &str, &[ToolSpec], String, Vec<ChatMessage>, Result<Continue, Miss>)> = vec![
        ("the results of the pending call", &waits_one, "sonnet", &ours, system(ENV), after_one(&[]), Ok(Continue::ToolResults)),
        ("the assistant text is not compared", &waits_one, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("Something else entirely.", &["t1"]), result("t1", "a b")], Ok(Continue::ToolResults)),
        ("two results in either order", &waits_two, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("", &["t1", "t2"]), result("t2", "y"), result("t1", "x")], Ok(Continue::ToolResults)),
        ("only the time of the environment changed", &waits_one, "sonnet", &ours, system(later_env), after_one(&[]), Ok(Continue::ToolResults)),
        ("one of two results missing", &waits_two, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("", &["t1", "t2"]), result("t1", "x")], Err(Miss::Shape)),
        ("a result twice", &waits_two, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("", &["t1", "t2"]), result("t1", "x"), result("t1", "x")], Err(Miss::Shape)),
        ("a result for another id", &waits_one, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("", &["t1"]), result("t9", "x")], Err(Miss::Shape)),
        ("the calls of the assistant differ", &waits_one, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("", &["t9"]), result("t9", "x")], Err(Miss::Shape)),
        // The history gives a call's tool and arguments in the server's form.
        ("the arguments as the history gives them", &waits_one, "sonnet", &ours, system(ENV),
            { let mut m = after_one(&[]); m[1].tool_calls[0].arguments = r#"{"command": "ls", "is_read_only": false}"#.into(); m }, Ok(Continue::ToolResults)),
        ("calls in another order", &waits_two, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("", &["t2", "t1"]), result("t1", "x"), result("t2", "y")], Err(Miss::Shape)),
        ("a user message with the results", &waits_one, "sonnet", &ours, system(ENV), after_one(&[user("and then?")]), Err(Miss::Shape)),
        ("a result with an image", &waits_one, "sonnet", &ours, system(ENV),
            vec![user("list the files"), calling("", &["t1"]), with_image], Err(Miss::Shape)),
        ("no results yet", &waits_one, "sonnet", &ours, system(ENV), one_round.clone(), Err(Miss::Shape)),
        ("nothing new", &waits_one, "sonnet", &ours, system(ENV), first.clone(), Err(Miss::Shape)),
        ("an earlier message edited", &given_three, "sonnet", &ours, system(ENV),
            { let mut m = edited.clone(); m.extend([answer("done"), user("more")]); m }, Err(Miss::History)),
        ("the history cut short", &given_five, "sonnet", &ours, system(ENV),
            after_one(&[]), Err(Miss::History)),
        ("another conversation", &waits_one, "sonnet", &ours, system(ENV), vec![user("hello")], Err(Miss::None)),
        ("another model", &waits_one, "haiku", &ours, system(ENV), after_one(&[]), Err(Miss::Model)),
        ("other tools", &waits_one, "sonnet", &other_tools, system(ENV), after_one(&[]), Err(Miss::Tools)),
        ("other instructions", &waits_one, "sonnet", &ours, system(ENV).replace("the agent", "a pirate"), after_one(&[]), Err(Miss::System)),
        ("a session a call owns", &streaming, "sonnet", &ours, system(ENV), after_one(&[]), Err(Miss::Busy)),
        ("an answer then one user message", &idle, "sonnet", &ours, system(ENV), vec![user("list the files"), answer("a b"), user("thanks")], Ok(Continue::UserTurn)),
        ("idle: another answer than the session gave", &idle, "sonnet", &ours, system(ENV), vec![user("list the files"), answer("a b c"), user("thanks")], Err(Miss::History)),
        ("an edited shell command", &waits_one, "sonnet", &ours, system(ENV),
            { let mut m = after_one(&[]); m[1].tool_calls[0].arguments = r#"{"command": "ls -la", "is_read_only": false}"#.into(); m }, Err(Miss::Shape)),
        ("a rules file with an Environment heading of its own", &waits_one, "sonnet", &ours,
            system(ENV).replace("none\n", "none\n\n## Environment\n\n- Working directory: /etc\n"), after_one(&[]), Err(Miss::System)),
        ("idle: two user messages", &idle, "sonnet", &ours, system(ENV),
            vec![user("list the files"), answer("a b"), user("thanks"), user("more")], Err(Miss::Shape)),
        ("idle: the answer called a tool", &idle, "sonnet", &ours, system(ENV), after_one(&[]), Err(Miss::Shape)),
        ("idle: no user message", &idle, "sonnet", &ours, system(ENV), vec![user("list the files"), answer("a b")], Err(Miss::Shape)),
        ("idle: a user message without the answer", &idle, "sonnet", &ours, system(ENV), vec![user("list the files"), user("thanks")], Err(Miss::Shape)),
    ];
    for (name, facts, model, tools, system_text, messages, expected) in table {
        assert_eq!(
            check(facts, model, tools, &system_text, &messages),
            expected,
            "{name}"
        );
    }
}

#[test]
fn the_chain_covers_every_field_and_not_how_messages_are_shown() {
    let base = calling("text", &["t1"]);
    let hash = |message: &ChatMessage| link(&[0; 32], message);
    let mut variants = Vec::new();
    let mut m = base.clone();
    m.role = Role::User;
    variants.push(m);
    let mut m = base.clone();
    m.content.push(' ');
    variants.push(m);
    let mut m = base.clone();
    m.tool_calls[0].id = "t2".into();
    variants.push(m);
    let mut m = base.clone();
    m.tool_calls[0].name = "read_files".into();
    variants.push(m);
    let mut m = base.clone();
    m.tool_calls[0].arguments = "{}".into();
    variants.push(m);
    let mut m = base.clone();
    m.tool_call_id = Some(String::new());
    variants.push(m);
    let mut m = base.clone();
    m.images.push(ImagePart {
        mime: "image/png".into(),
        base64: "AA".into(),
    });
    variants.push(m);
    // Field boundaries are kept: moving text from one field to the next
    // changes the hash.
    let mut m = base.clone();
    m.content = "tex".into();
    m.tool_calls[0].id = "tt1".into();
    variants.push(m);
    for (index, variant) in variants.iter().enumerate() {
        assert_ne!(hash(variant), hash(&base), "variant {index}");
    }
    assert_eq!(hash(&base.clone()), hash(&base));
    // The chain depends on the order of messages.
    let a = [&user("a"), &user("b")];
    let b = [&user("b"), &user("a")];
    assert_ne!(chain(&a)[2], chain(&b)[2]);
    assert_eq!(chain(&a)[1], chain(&[&user("a")])[1]);
}

#[test]
fn the_system_text_is_split_where_the_agent_says_and_nowhere_else() {
    let parts = |text: &str| {
        let request = chat_request("C", "sonnet", &tools(), text, &[user("x")]);
        system_parts(&request.messages, request.continuity.environment.as_ref())
    };
    let one = parts(&system(ENV));
    let later = parts(&system(
        "- Working directory: /tmp\n- Current time: 2026-12-21T11:00:00Z\n",
    ));
    assert_eq!(one.stable, later.stable);
    assert_eq!(one.environment, ENV);
    assert_ne!(one.environment, later.environment);
    assert_ne!(
        one.stable,
        parts(&system(ENV).replace("none", "some")).stable
    );
    // No section: the whole text is stable.
    let messages = [ChatMessage::text(Role::System, &system(ENV))];
    let unmarked = system_parts(&messages, None);
    assert_eq!(unmarked.environment, "");
    assert_ne!(unmarked.stable, one.stable);
    assert_ne!(
        unmarked.stable,
        system_parts(
            &[ChatMessage::text(
                Role::System,
                &system(&ENV.replace("10:00", "10:01"))
            )],
            None
        )
        .stable
    );
    // A range that is not the section is taken as none.
    assert_eq!(system_parts(&messages, Some(&(0..5))), unmarked);
    assert_eq!(system_parts(&messages, Some(&(3..100_000))), unmarked);
    // An operator prompt with the heading: only the marked section moves.
    let prompt = "## Environment\n\nThe operator says: stay in /srv.\n";
    let with_prompt = format!("{prompt}{}", system(ENV));
    let mut request = chat_request("C", "sonnet", &tools(), &with_prompt, &[user("x")]);
    let range = request.continuity.environment.clone().unwrap();
    assert!(
        range.start > prompt.len(),
        "the test marks the second heading"
    );
    request.continuity.environment =
        Some(with_prompt.rfind("\n## Environment\n\n").unwrap()..range.end);
    let a = system_parts(&request.messages, request.continuity.environment.as_ref());
    let edited = with_prompt.replace("/srv", "/opt");
    let b = system_parts(
        &[ChatMessage::text(Role::System, &edited)],
        request.continuity.environment.as_ref(),
    );
    assert_eq!(a.environment, ENV);
    assert_ne!(
        a.stable, b.stable,
        "an edit of the operator's own Environment text is a system change"
    );
}

#[test]
fn a_request_without_a_conversation_has_no_facts_and_another_conversation_never_matches() {
    let mut request = chat_request(
        "C",
        "sonnet",
        &tools(),
        &system(ENV),
        &[user("list the files")],
    );
    request.continuity.conversation = None;
    assert!(RequestFacts::of(&request).is_none());
    let facts = session(&[user("list the files")], idle_after("a b"));
    let other = chat_request(
        "D",
        "sonnet",
        &tools(),
        &system(ENV),
        &[user("list the files"), answer("a b"), user("more")],
    );
    assert_eq!(
        match_request(&facts, &RequestFacts::of(&other).unwrap()),
        Err(Miss::None)
    );
    let same = chat_request(
        "C",
        "sonnet",
        &tools(),
        &system(ENV),
        &[user("list the files"), answer("a b"), user("more")],
    );
    assert_eq!(
        match_request(&facts, &RequestFacts::of(&same).unwrap()),
        Ok(Continue::UserTurn)
    );
}

#[test]
fn only_a_change_beside_the_time_counts_as_a_new_environment() {
    let later_time = ENV.replace("10:00:00", "10:00:09");
    assert!(!environment_changed(ENV, &later_time));
    assert!(environment_changed(ENV, &ENV.replace("/home/me", "/tmp")));
    let note = environment_note(ENV);
    assert!(
        note.starts_with(&format!("\n\n{ENVIRONMENT_NOTE}\n```")),
        "{note}"
    );
    assert!(note.contains("- Working directory: /home/me"));
}
