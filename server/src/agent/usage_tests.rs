use super::*;
use crate::provider::Role;
use warp_multi_agent_api::request::TaskContext;
use warp_multi_agent_api::Task;

#[test]
fn the_fraction_is_of_the_window_and_bounded() {
    let mut usage = ConversationUsage {
        model_id: "p/m".into(),
        context_window: 1000,
        context_tokens: 250,
        input_tokens: 200,
        total_tokens: 250,
        summarized: false,
    };
    assert!((usage.fraction() - 0.25).abs() < 1e-6);
    usage.context_tokens = 5000;
    assert_eq!(usage.fraction(), 1.0);
    usage.context_window = 0;
    assert_eq!(usage.fraction(), 0.0);
}

#[test]
fn a_call_without_reported_usage_is_estimated_as_the_budget_estimates() {
    let message = ChatMessage::text(Role::User, "x".repeat(300));
    let request = ChatRequest {
        model: "m".into(),
        messages: vec![message.clone()],
        tools: Vec::new(),
        max_tokens: None,
        continuity: Default::default(),
    };
    let call = estimate_call(&request, &"y".repeat(30), &[]);
    // Three characters per token, the budget's constant.
    assert_eq!(budget::CHARS_PER_TOKEN, 3);
    assert_eq!(call.prompt_tokens, 100);
    assert_eq!(call.completion_tokens, 10);
    assert_eq!(estimate_message(&message), budget::estimate(&message));
}

#[test]
fn the_running_total_comes_from_the_root_tasks_server_data() {
    let task = |id: &str, data: &str| Task {
        id: id.into(),
        server_data: data.into(),
        ..Default::default()
    };
    let request = Request {
        task_context: Some(TaskContext {
            tasks: vec![task("S", &server_data(7)), task("R", &server_data(1234))],
        }),
        ..Default::default()
    };
    assert_eq!(previous_total(&request, "R"), 1234);
    assert_eq!(previous_total(&request, "X"), 0);
    let other = Request {
        task_context: Some(TaskContext {
            tasks: vec![task("R", "something else")],
        }),
        ..Default::default()
    };
    assert_eq!(previous_total(&other, "R"), 0);
}

#[test]
fn a_summary_call_counts_toward_the_total_only() {
    let mut tally = Tally::default();
    tally.answer(CallUsage {
        prompt_tokens: 100,
        completion_tokens: 5,
    });
    tally.summary(CallUsage {
        prompt_tokens: 50,
        completion_tokens: 20,
    });
    assert_eq!(tally.tokens, 175);
    assert_eq!(tally.last.unwrap().total(), 105);
}
