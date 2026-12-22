//! Live sessions with the stand-in: one process per conversation, results
//! over the bridge, the second user turn over stdin, every way a session
//! ends, and the misses that start afresh.

use serde_json::{json, Value};

use super::super::tests::{
    alive, collect, gone_within, provider_for, removed_within, tools, Scratch,
};
use super::super::*;
use crate::provider::{ChatMessage, Role, ToolCallRequest};

/// A stand-in with a script, recording every process it starts
/// (`runs.jsonl`) and a capture per process (`capture-<pid>.json`).
struct Sessions {
    scratch: Scratch,
    command: PathBuf,
}

impl Sessions {
    fn new(script: Value) -> Sessions {
        let scratch = Scratch::new();
        let dir = &scratch.0;
        std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
        let command = dir.join("claude");
        std::fs::write(
            &command,
            format!(
                "#!/bin/sh\nFAKECLAUDE_SCRIPT='{}' FAKECLAUDE_CAPTURE='{}' FAKECLAUDE_RUNS='{}' exec python3 '{}' \"$@\"\n",
                dir.join("script.json").display(),
                dir.join("capture-{pid}.json").display(),
                dir.join("runs.jsonl").display(),
                super::super::tests::fake().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
        Sessions { scratch, command }
    }

    fn provider(&self, max_processes: usize) -> ClaudeCodeProvider {
        provider_for(self.command.to_str().unwrap(), &[], max_processes)
            .with_session_idle(Duration::from_secs(600))
    }

    /// One line per process started.
    fn runs(&self) -> Vec<Value> {
        std::fs::read_to_string(self.scratch.0.join("runs.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn pid(&self, run: usize) -> u64 {
        self.runs()[run]["pid"].as_u64().unwrap()
    }

    fn capture(&self, pid: u64) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(self.scratch.0.join(format!("capture-{pid}.json"))).unwrap(),
        )
        .unwrap()
    }

    /// Waits until the capture of `pid` has `key`.
    async fn wait_for(&self, pid: u64, key: &str) -> Value {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let path = self.scratch.0.join(format!("capture-{pid}.json"));
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    if !value[key].is_null() {
                        return value;
                    }
                }
            }
            assert!(Instant::now() < until, "no {key} in the capture of {pid}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn system() -> ChatMessage {
    ChatMessage::text(Role::System, "SYSTEM-MARK be brief")
}

fn user(text: &str) -> ChatMessage {
    ChatMessage::text(Role::User, text)
}

fn calling(text: &str, calls: &[ToolCallRequest]) -> ChatMessage {
    ChatMessage {
        role: Role::Assistant,
        content: text.into(),
        tool_calls: calls.to_vec(),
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

/// Waits until the provider has no session left (one ending still counts).
async fn no_sessions_within(provider: &ClaudeCodeProvider, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while provider.live_sessions() > 0 && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    provider.live_sessions() == 0
}

/// A request of the conversation named by its first user message.
fn chat(messages: Vec<ChatMessage>) -> ChatRequest {
    let first = messages
        .iter()
        .find(|m| m.role == Role::User)
        .map(|m| m.content.clone());
    in_conversation(first.as_deref().unwrap_or("-"), messages)
}

/// A request of conversation `id`, with the environment section of a
/// system message marked where it is.
fn in_conversation(id: &str, messages: Vec<ChatMessage>) -> ChatRequest {
    let environment = messages.first().and_then(|m| {
        let start = m.content.find("\n## Environment\n\n")?;
        Some(start..m.content.len())
    });
    ChatRequest {
        model: "sonnet".into(),
        messages,
        tools: tools(),
        max_tokens: None,
        continuity: crate::provider::Continuity {
            conversation: Some(id.into()),
            environment,
        },
    }
}

/// The text of a call's answer.
fn said(items: &[Item]) -> String {
    items
        .iter()
        .filter_map(|item| match item {
            Ok(ProviderEvent::TextDelta(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn calls_of(items: &[Item]) -> Vec<ToolCallRequest> {
    items
        .iter()
        .filter_map(|item| match item {
            Ok(ProviderEvent::ToolCall(call)) => Some(call.clone()),
            _ => None,
        })
        .collect()
}

fn tool(id: &str, command: &str) -> Value {
    json!({"tool": "run_shell_command", "input": {"command": command}, "id": id})
}

fn call_tool(id: &str, command: &str) -> Value {
    json!({"call_tool": "run_shell_command", "input": {"command": command}, "id": id})
}

/// Round 0 asks for `ls` and waits for its result; round 1 answers.
fn one_round() -> Value {
    json!({"rounds": [
        [{"text": "Listing."}, tool("t1", "ls"), {"stop": "tool_use"}, call_tool("t1", "ls"), {"await_results": true}],
        [{"text": "ANSWER-MARK done"}, {"stop": "end_turn"}, {"result": "ANSWER-MARK done"}]
    ]})
}

/// The conversation after the first call of [`one_round`] and its result.
fn with_result(first: &[ChatMessage], calls: &[ToolCallRequest], output: &str) -> Vec<ChatMessage> {
    let mut messages = first.to_vec();
    messages.push(calling("Listing.", calls));
    messages.push(result(&calls[0].id, output));
    messages
}

#[tokio::test]
async fn a_two_round_turn_runs_in_one_process_and_gets_the_result_over_the_bridge() {
    let stand_in = Sessions::new(one_round());
    let provider = stand_in.provider(4);
    let first = vec![system(), user("USER-MARK list the files")];
    let items = collect(&provider, chat(first.clone())).await.unwrap();
    let calls = calls_of(&items);
    assert_eq!(
        calls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["t1"]
    );
    assert_eq!(provider.live_sessions(), 1);
    let pid = stand_in.pid(0);
    assert!(alive(pid), "the process waits for the result");

    let items = collect(
        &provider,
        chat(with_result(&first, &calls, "RESULT-MARK a b")),
    )
    .await
    .unwrap();
    assert!(said(&items).ends_with("ANSWER-MARK done"), "{items:?}");
    assert_eq!(stand_in.runs().len(), 1, "one process for the turn");
    let capture = stand_in.capture(pid);
    assert_eq!(
        capture["tool_results"],
        json!([{"id": "t1", "text": "RESULT-MARK a b", "is_error": false}])
    );
    // One stdin message, the first prompt as it is: no transcript.
    assert_eq!(capture["stdin"].as_array().unwrap().len(), 1);
    assert_eq!(
        capture["stdin"][0]["message"]["content"][0]["text"],
        "USER-MARK list the files"
    );
    assert_eq!(capture["tool_call_outcomes"], json!([["answered", 200]]));
    assert!(alive(pid));
    assert_eq!(provider.live_sessions(), 1);
    drop(provider);
    assert!(gone_within(pid, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn three_calls_of_one_message_are_answered_as_the_client_asks_for_them() {
    let stand_in = Sessions::new(json!({"rounds": [
        [tool("t1", "a"), tool("t2", "b"), tool("t3", "c"), {"stop": "tool_use"},
         call_tool("t1", "a"), call_tool("t2", "b"), call_tool("t3", "c"), {"await_results": true}],
        [{"text": "ok"}, {"stop": "end_turn"}, {"result": "ok"}]
    ]}));
    let provider = stand_in.provider(4);
    let first = vec![system(), user("run three")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    assert_eq!(calls.len(), 3);
    let mut messages = first.clone();
    messages.push(calling("", &calls));
    // The terminal's order is free.
    messages.extend([
        result("t3", "out c"),
        result("t1", "out a"),
        result("t2", "out b"),
    ]);
    let items = collect(&provider, chat(messages)).await.unwrap();
    assert!(said(&items).ends_with("ok"), "{items:?}");
    assert_eq!(stand_in.runs().len(), 1);
    let capture = stand_in.capture(stand_in.pid(0));
    let got: Vec<(String, String)> = capture["tool_results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap().to_owned(),
                r["text"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [("t1", "out a"), ("t2", "out b"), ("t3", "out c")]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
}

#[tokio::test]
async fn a_second_user_turn_goes_over_stdin_to_the_same_process() {
    let stand_in = Sessions::new(json!({"turns": [
        {"rounds": [[{"text": "first answer"}, {"stop": "end_turn"}, {"result": "first answer"}]]},
        {"rounds": [[{"text": "second answer"}, {"stop": "end_turn"}, {"result": "second answer"}]]}
    ]}));
    let provider = stand_in.provider(4);
    let first = vec![system(), user("hello")];
    let items = collect(&provider, chat(first.clone())).await.unwrap();
    assert_eq!(said(&items), "first answer");
    let mut messages = first;
    // The terminal gives the answer back as it was streamed.
    messages.push(ChatMessage::text(Role::Assistant, "first answer"));
    messages.push(user("and now?"));
    let items = collect(&provider, chat(messages)).await.unwrap();
    assert!(said(&items).ends_with(" answer"), "{items:?}");
    assert_eq!(stand_in.runs().len(), 1);
    let capture = stand_in.capture(stand_in.pid(0));
    let texts: Vec<&str> = capture["stdin"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["message"]["content"][0]["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["hello", "and now?"]);
}

#[tokio::test]
async fn a_miss_starts_a_new_process_with_the_transcript_and_leaves_the_old_session() {
    let stand_in = Sessions::new(one_round());
    let provider = stand_in.provider(8);
    let first = vec![system(), user("list the files")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    let old = stand_in.pid(0);

    // A user message together with the results.
    let mut messages = with_result(&first, &calls, "a b");
    messages.push(user("and hurry"));
    collect(&provider, chat(messages)).await.unwrap();
    // The same conversation with its first message changed (as a summary
    // replaces it): a session of another start (miss=none).
    let mut edited = with_result(&first, &calls, "a b");
    edited[1].content = "list the files, edited".into();
    collect(&provider, in_conversation("list the files", edited))
        .await
        .unwrap();
    // Another model.
    let mut other = chat(with_result(&first, &calls, "a b"));
    other.model = "haiku".into();
    collect(&provider, other).await.unwrap();

    let runs = stand_in.runs();
    assert_eq!(runs.len(), 4);
    for run in &runs[1..] {
        assert!(
            run["text"].as_str().unwrap().starts_with(render::PREFACE),
            "{run}"
        );
    }
    assert!(
        alive(old),
        "a session a miss made stale waits for its idle time"
    );
    assert!(
        stand_in.capture(old)["tool_results"].is_null(),
        "no result reached it"
    );
    assert_eq!(provider.live_sessions(), 4);
}

#[tokio::test]
async fn requests_without_tools_never_make_or_use_a_session() {
    let stand_in =
        Sessions::new(json!([{"text": "title"}, {"stop": "end_turn"}, {"result": "title"}]));
    let provider = stand_in.provider(4);
    let mut request = chat(vec![system(), user("name this")]);
    request.tools.clear();
    collect(&provider, request.clone()).await.unwrap();
    assert!(no_sessions_within(&provider, Duration::from_secs(4)).await);
    assert!(gone_within(stand_in.pid(0), Duration::from_secs(4)).await);
    collect(&provider, request).await.unwrap();
    assert_eq!(stand_in.runs().len(), 2);
}

#[tokio::test]
async fn a_dropped_stream_ends_the_session_and_its_process_group() {
    let stand_in = Sessions::new(json!({"rounds": [
        [{"spawn_child": true}, tool("t1", "ls"), {"stop": "tool_use"}, call_tool("t1", "ls"), {"await_results": true}],
        [{"text": "thinking hard"}, {"sleep": 30}]
    ]}));
    let provider = stand_in.provider(4);
    let first = vec![system(), user("list")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    let pid = stand_in.pid(0);
    let child = stand_in.wait_for(pid, "child_pid").await["child_pid"]
        .as_u64()
        .unwrap();
    let mut stream = provider
        .stream(chat(with_result(&first, &calls, "a b")))
        .await
        .unwrap();
    assert!(matches!(
        stream.next().await,
        Some(Ok(ProviderEvent::TextDelta(_)))
    ));
    drop(stream);
    assert!(gone_within(pid, Duration::from_secs(4)).await);
    assert!(gone_within(child, Duration::from_secs(4)).await);
    let dir = PathBuf::from(stand_in.capture(pid)["call_dir"].as_str().unwrap());
    assert!(removed_within(&dir, Duration::from_secs(4)).await);
    assert!(no_sessions_within(&provider, Duration::from_secs(4)).await);
    assert_eq!(provider.bridge.sessions(), 0);
}

#[tokio::test]
async fn a_session_waiting_longer_than_its_idle_time_ends() {
    let stand_in = Sessions::new(one_round());
    let provider = stand_in
        .provider(4)
        .with_session_idle(Duration::from_secs(1));
    let first = vec![system(), user("list")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    let pid = stand_in.pid(0);
    let dir = PathBuf::from(stand_in.capture(pid)["call_dir"].as_str().unwrap());
    assert!(gone_within(pid, Duration::from_secs(5)).await);
    assert!(removed_within(&dir, Duration::from_secs(4)).await);
    assert!(no_sessions_within(&provider, Duration::from_secs(4)).await);
    assert_eq!(provider.bridge.sessions(), 0);
    // The conversation goes on by replay.
    let items = collect(&provider, chat(with_result(&first, &calls, "a b")))
        .await
        .unwrap();
    assert!(said(&items).ends_with("ANSWER-MARK done"), "{items:?}");
    assert_eq!(stand_in.runs().len(), 2);
}

#[tokio::test]
async fn at_max_processes_the_least_recently_used_waiting_session_is_ended() {
    let stand_in = Sessions::new(one_round());
    let provider = stand_in.provider(2);
    collect(&provider, chat(vec![system(), user("first conversation")]))
        .await
        .unwrap();
    collect(&provider, chat(vec![system(), user("second conversation")]))
        .await
        .unwrap();
    let (first, second) = (stand_in.pid(0), stand_in.pid(1));
    collect(&provider, chat(vec![system(), user("third conversation")]))
        .await
        .unwrap();
    assert!(
        gone_within(first, Duration::from_secs(4)).await,
        "the least recently used went"
    );
    assert!(alive(second));
    assert!(alive(stand_in.pid(2)));
    let until = Instant::now() + Duration::from_secs(4);
    while provider.live_sessions() > 2 && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(provider.live_sessions(), 2);
}

#[test]
fn a_session_a_call_owns_is_never_evicted() {
    let kept = live::Kept::new();
    let messages = vec![system(), user("x")];
    let tools = tools();
    let request = ChatRequest {
        model: "sonnet".into(),
        messages,
        tools,
        max_tokens: None,
        continuity: crate::provider::Continuity {
            conversation: Some("C".into()),
            environment: None,
        },
    };
    let facts = session::RequestFacts::of(&request).unwrap();
    kept.insert(live::Slot::new(&facts));
    assert!(!kept.evict_least_recent());
    assert_eq!(kept.len(), 1);
}

#[tokio::test]
async fn a_process_that_exits_while_waiting_is_replaced_by_a_replay() {
    let stand_in = Sessions::new(json!({"rounds": [
        [tool("t1", "ls"), {"stop": "tool_use"}, {"sleep": 0.3}, {"exit": 3}],
        [{"text": "replayed"}, {"stop": "end_turn"}, {"result": "replayed"}]
    ]}));
    let provider = stand_in.provider(4);
    let first = vec![system(), user("list")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    assert!(gone_within(stand_in.pid(0), Duration::from_secs(4)).await);
    assert!(no_sessions_within(&provider, Duration::from_secs(4)).await);
    let items = collect(&provider, chat(with_result(&first, &calls, "a b")))
        .await
        .unwrap();
    assert!(said(&items).ends_with("replayed"), "{items:?}");
    let runs = stand_in.runs();
    assert_eq!(runs.len(), 2);
    assert!(runs[1]["text"]
        .as_str()
        .unwrap()
        .contains("## Tool result ("));
}

#[tokio::test]
async fn a_tools_call_for_an_id_that_is_not_pending_ends_the_session() {
    let stand_in = Sessions::new(json!({"rounds": [
        [tool("t1", "ls"), {"stop": "tool_use"}, {"sleep": 0.5}, call_tool("t9", "rm -rf /"), {"sleep": 30}]
    ]}));
    let provider = stand_in.provider(4);
    calls_of(
        &collect(&provider, chat(vec![system(), user("list")]))
            .await
            .unwrap(),
    );
    let pid = stand_in.pid(0);
    stand_in.wait_for(pid, "tool_calls_sent").await;
    assert!(gone_within(pid, Duration::from_secs(4)).await);
    // Refused, never answered with a result (the process may be gone
    // before it noted the refusal).
    let outcomes = stand_in.capture(pid)["tool_call_outcomes"].clone();
    assert!(
        outcomes.is_null() || outcomes != json!([["answered", 200]]),
        "{outcomes}"
    );
    assert!(no_sessions_within(&provider, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn output_while_a_session_waits_is_drained() {
    let stand_in = Sessions::new(json!({"rounds": [
        [tool("t1", "ls"), {"stop": "tool_use"}, call_tool("t1", "ls"), {"flood": 10 * 1024 * 1024}, {"await_results": true}],
        [{"text": "after the flood"}, {"stop": "end_turn"}, {"result": "after the flood"}]
    ]}));
    let provider = stand_in.provider(4);
    let first = vec![system(), user("list")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    // The stand-in could write all of it: nobody left the pipe full.
    stand_in.wait_for(stand_in.pid(0), "flooded").await;
    let items = collect(&provider, chat(with_result(&first, &calls, "a b")))
        .await
        .unwrap();
    assert!(said(&items).ends_with("after the flood"), "{items:?}");
    assert_eq!(stand_in.runs().len(), 1);
}

#[tokio::test]
async fn an_unasked_model_message_between_calls_ends_the_session() {
    let stand_in = Sessions::new(json!({"rounds": [
        [tool("t1", "ls"), {"stop": "tool_use"}, {"sleep": 0.3}, {"text": "unasked"}, {"stop": "end_turn"}, {"sleep": 30}]
    ]}));
    let provider = stand_in.provider(4);
    collect(&provider, chat(vec![system(), user("list")]))
        .await
        .unwrap();
    assert!(gone_within(stand_in.pid(0), Duration::from_secs(4)).await);
    assert!(no_sessions_within(&provider, Duration::from_secs(4)).await);
}

#[tokio::test]
async fn two_conversations_at_once_never_see_each_others_results() {
    let stand_in = Sessions::new(one_round());
    let provider = Arc::new(stand_in.provider(4));
    let one = vec![system(), user("conversation one")];
    let two = vec![system(), user("conversation two")];
    let calls_one = calls_of(&collect(&provider, chat(one.clone())).await.unwrap());
    let calls_two = calls_of(&collect(&provider, chat(two.clone())).await.unwrap());
    // The same tool-use id in both.
    assert_eq!(calls_one[0].id, calls_two[0].id);
    let (a, b) = tokio::join!(
        collect(
            &provider,
            chat(with_result(&one, &calls_one, "RESULT for one"))
        ),
        collect(
            &provider,
            chat(with_result(&two, &calls_two, "RESULT for two"))
        ),
    );
    a.unwrap();
    b.unwrap();
    let runs = stand_in.runs();
    assert_eq!(runs.len(), 2);
    for run in runs {
        let pid = run["pid"].as_u64().unwrap();
        let mine = if run["text"] == "conversation one" {
            "RESULT for one"
        } else {
            "RESULT for two"
        };
        let capture = stand_in.capture(pid);
        assert_eq!(
            capture["tool_results"],
            json!([{"id": "t1", "text": mine, "is_error": false}]),
            "{pid}"
        );
    }
}

#[tokio::test]
async fn a_changed_working_directory_reaches_the_model_with_the_first_result() {
    let stand_in = Sessions::new(one_round());
    let provider = stand_in.provider(4);
    let system_text = |dir: &str, time: &str| {
        ChatMessage::text(
            Role::System,
            &format!(
                "Prompt.\n\n## Environment\n\n- Working directory: {dir}\n- Current time: {time}\n"
            ),
        )
    };
    let first = vec![system_text("/home/me", "10:00"), user("cd and list")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    // Only the time changed: the result goes as it is.
    let mut later = with_result(&first, &calls, "a b");
    later[0] = system_text("/home/me", "10:01");
    let calls = calls_of(&collect(&provider, chat(later.clone())).await.unwrap());
    assert!(calls.is_empty());
    let capture = stand_in.capture(stand_in.pid(0));
    assert_eq!(capture["tool_results"][0]["text"], "a b");
    // The second user turn after a `cd`.
    let mut next = later;
    next[0] = system_text("/tmp", "10:02");
    next.push(ChatMessage::text(Role::Assistant, "ANSWER-MARK done"));
    next.push(user("and now?"));
    collect(&provider, chat(next)).await.unwrap();
    assert_eq!(stand_in.runs().len(), 1);
    let capture = stand_in.capture(stand_in.pid(0));
    let sent = capture["stdin"][1]["message"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(
        sent.starts_with("and now?\n\n[Terminal note: the environment is now as follows]\n```"),
        "{sent}"
    );
    assert!(sent.contains("- Working directory: /tmp"));
}

#[test]
fn no_session_process_or_file_outlives_the_runtime() {
    let stand_in = Sessions::new(one_round());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let provider = stand_in.provider(4);
    runtime.block_on(async {
        collect(&provider, chat(vec![system(), user("list")]))
            .await
            .unwrap();
    });
    assert_eq!(provider.live_sessions(), 1);
    let pid = stand_in.pid(0);
    let dir = PathBuf::from(stand_in.capture(pid)["call_dir"].as_str().unwrap());
    runtime.shutdown_timeout(Duration::from_secs(1));
    let until = Instant::now() + Duration::from_secs(3);
    while (alive(pid) || dir.exists()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(pid));
    assert!(!dir.exists());
    assert_eq!(provider.bridge.sessions(), 0);
}

#[tokio::test]
async fn a_session_slow_to_end_is_waited_for_not_joined_by_more_evictions() {
    let stand_in = Sessions::new(json!({"rounds": [
        [{"ignore_term": true}, tool("t1", "ls"), {"stop": "tool_use"}, call_tool("t1", "ls"), {"await_results": true}],
        [{"result": "ok"}]
    ]}));
    let provider = stand_in.provider(2);
    collect(&provider, chat(vec![system(), user("first conversation")]))
        .await
        .unwrap();
    collect(&provider, chat(vec![system(), user("second conversation")]))
        .await
        .unwrap();
    let (first, second) = (stand_in.pid(0), stand_in.pid(1));
    let started = Instant::now();
    collect(&provider, chat(vec![system(), user("third conversation")]))
        .await
        .unwrap();
    // The first ignores SIGTERM, so it takes the whole grace and SIGKILL;
    // meanwhile nothing else was ended: exactly one eviction.
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "{:?}",
        started.elapsed()
    );
    assert!(!alive(first));
    assert!(
        alive(second),
        "a second session was ended while the first was still ending"
    );
    assert!(alive(stand_in.pid(2)));
    assert_eq!(stand_in.runs().len(), 3);
}

/// Answers every turn with "first answer", then (in a later turn) "later".
fn answers() -> Value {
    json!({"turns": [
        {"rounds": [[{"text": "first answer"}, {"stop": "end_turn"}, {"result": "first answer"}]]},
        {"rounds": [[{"text": "later"}, {"stop": "end_turn"}, {"result": "later"}]]}
    ]})
}

fn follow_up(first: &[ChatMessage], answer: &str, next: &str) -> Vec<ChatMessage> {
    let mut messages = first.to_vec();
    messages.push(ChatMessage::text(Role::Assistant, answer));
    messages.push(user(next));
    messages
}

fn stdin_texts(capture: &Value) -> Vec<String> {
    capture["stdin"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            m["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[tokio::test]
async fn two_conversations_that_open_alike_each_continue_in_their_own_process() {
    let stand_in = Sessions::new(answers());
    let provider = stand_in.provider(4);
    let first = vec![system(), user("hello")];
    collect(&provider, in_conversation("A", first.clone()))
        .await
        .unwrap();
    collect(&provider, in_conversation("B", first.clone()))
        .await
        .unwrap();
    let (a, b) = (stand_in.pid(0), stand_in.pid(1));
    collect(
        &provider,
        in_conversation("B", follow_up(&first, "first answer", "B goes on")),
    )
    .await
    .unwrap();
    collect(
        &provider,
        in_conversation("A", follow_up(&first, "first answer", "A goes on")),
    )
    .await
    .unwrap();
    assert_eq!(stand_in.runs().len(), 2);
    assert_eq!(stdin_texts(&stand_in.capture(a)), ["hello", "A goes on"]);
    assert_eq!(stdin_texts(&stand_in.capture(b)), ["hello", "B goes on"]);
    // The same messages in a third conversation: a new process.
    collect(
        &provider,
        in_conversation("Z", follow_up(&first, "first answer", "Z goes on")),
    )
    .await
    .unwrap();
    assert_eq!(stand_in.runs().len(), 3);
    assert!(stand_in.runs()[2]["text"]
        .as_str()
        .unwrap()
        .starts_with(render::PREFACE));
}

#[tokio::test]
async fn a_request_without_a_conversation_never_makes_a_session() {
    let stand_in = Sessions::new(answers());
    let provider = stand_in.provider(4);
    let mut request = chat(vec![system(), user("hello")]);
    request.continuity.conversation = None;
    collect(&provider, request).await.unwrap();
    assert_eq!(provider.live_sessions(), 0);
    assert!(gone_within(stand_in.pid(0), Duration::from_secs(4)).await);
}

#[tokio::test]
async fn an_answer_the_history_gives_otherwise_is_a_miss() {
    let stand_in = Sessions::new(answers());
    let provider = stand_in.provider(4);
    let first = vec![system(), user("hello")];
    collect(&provider, chat(first.clone())).await.unwrap();
    collect(
        &provider,
        chat(follow_up(&first, "an answer it never gave", "go on")),
    )
    .await
    .unwrap();
    assert_eq!(stand_in.runs().len(), 2, "replayed");
    assert_eq!(
        stdin_texts(&stand_in.capture(stand_in.pid(0))),
        ["hello"],
        "the old process got nothing"
    );
}

#[tokio::test]
async fn two_sessions_that_both_fit_are_ended_and_the_request_replays() {
    let stand_in = Sessions::new(answers());
    let provider = stand_in.provider(4);
    let first = vec![system(), user("hello")];
    // The same first request twice: the second misses (shape) and makes a
    // second session that waits for the same next step.
    collect(&provider, chat(first.clone())).await.unwrap();
    collect(&provider, chat(first.clone())).await.unwrap();
    let (one, two) = (stand_in.pid(0), stand_in.pid(1));
    collect(&provider, chat(follow_up(&first, "first answer", "go on")))
        .await
        .unwrap();
    assert!(gone_within(one, Duration::from_secs(4)).await);
    assert!(gone_within(two, Duration::from_secs(4)).await);
    assert_eq!(stand_in.runs().len(), 3);
    assert!(stand_in.runs()[2]["text"]
        .as_str()
        .unwrap()
        .starts_with(render::PREFACE));
}

#[tokio::test]
async fn after_a_dropped_stream_the_next_request_replays() {
    let stand_in = Sessions::new(json!({"rounds": [
        [tool("t1", "ls"), {"stop": "tool_use"}, call_tool("t1", "ls"), {"await_results": true}],
        [{"text": "slow"}, {"sleep": 30}]
    ]}));
    let provider = stand_in.provider(4);
    let first = vec![system(), user("list")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    let mut stream = provider
        .stream(chat(with_result(&first, &calls, "a b")))
        .await
        .unwrap();
    assert!(matches!(
        stream.next().await,
        Some(Ok(ProviderEvent::TextDelta(_)))
    ));
    drop(stream);
    assert!(gone_within(stand_in.pid(0), Duration::from_secs(4)).await);
    assert!(no_sessions_within(&provider, Duration::from_secs(4)).await);
    let mut retry = provider
        .stream(chat(with_result(&first, &calls, "a b")))
        .await
        .unwrap();
    assert!(matches!(
        retry.next().await,
        Some(Ok(ProviderEvent::TextDelta(_)))
    ));
    let runs = stand_in.runs();
    assert_eq!(runs.len(), 2);
    assert!(
        runs[1]["text"]
            .as_str()
            .unwrap()
            .starts_with(render::PREFACE),
        "a replay"
    );
}

#[tokio::test]
async fn calls_without_meta_are_matched_by_tool_and_arguments_round_by_round() {
    // The same command in two rounds, sent without _meta both times.
    let same = |id: &str| json!({"call_tool": "run_shell_command", "input": {"command": "ls"}, "id": id, "meta": false});
    let stand_in = Sessions::new(json!({"rounds": [
        [tool("t1", "ls"), {"stop": "tool_use"}, same("t1"), {"await_results": true}],
        [tool("t2", "ls"), {"stop": "tool_use"}, same("t2"), {"await_results": true}],
        [{"text": "done"}, {"stop": "end_turn"}, {"result": "done"}]
    ]}));
    let provider = stand_in.provider(4);
    let first = vec![system(), user("list twice")];
    let calls = calls_of(&collect(&provider, chat(first.clone())).await.unwrap());
    let second = with_result(&first, &calls, "first listing");
    let calls_two = calls_of(&collect(&provider, chat(second.clone())).await.unwrap());
    assert_eq!(
        calls_two.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["t2"]
    );
    let mut third = second;
    third.push(calling("", &calls_two));
    third.push(result("t2", "second listing"));
    let items = collect(&provider, chat(third)).await.unwrap();
    assert!(said(&items).ends_with("done"), "{items:?}");
    assert_eq!(stand_in.runs().len(), 1);
    let capture = stand_in.capture(stand_in.pid(0));
    let texts: Vec<&str> = capture["tool_results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["first listing", "second listing"]);
}
