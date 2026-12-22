use super::*;
use warp_multi_agent_api::message::AgentOutput;
use warp_multi_agent_api::LlmProvider;

fn only_action(event: &ResponseEvent) -> &Action {
    let Some(response_event::Type::ClientActions(batch)) = &event.r#type else {
        panic!("not client_actions: {event:?}")
    };
    assert_eq!(batch.actions.len(), 1);
    batch.actions[0].action.as_ref().expect("action set")
}

fn reason(event: &ResponseEvent) -> &Reason {
    let Some(response_event::Type::Finished(finished)) = &event.r#type else {
        panic!("not finished: {event:?}")
    };
    assert!(!finished.should_refresh_model_config);
    finished.reason.as_ref().expect("reason set")
}

#[test]
fn init_carries_ids_and_an_empty_run_id() {
    let Some(response_event::Type::Init(init)) = init("C", "R").r#type else {
        panic!("not init")
    };
    assert_eq!(
        (
            init.conversation_id.as_str(),
            init.request_id.as_str(),
            init.run_id.as_str()
        ),
        ("C", "R", "")
    );
}

#[test]
fn create_cli_task_adds_the_subagent_call_to_the_parent_then_creates_the_sub_task() {
    let event = create_cli_task("S", "R", "precmd-1-1", "Q");
    let Some(response_event::Type::ClientActions(batch)) = &event.r#type else {
        panic!("not client_actions: {event:?}")
    };
    let actions: Vec<&Action> = batch
        .actions
        .iter()
        .filter_map(|a| a.action.as_ref())
        .collect();
    assert_eq!(actions.len(), 2);
    let Action::AddMessagesToTask(add) = actions[0] else {
        panic!("first is not add_messages_to_task: {actions:?}")
    };
    assert_eq!(add.task_id, "R");
    assert_eq!(add.messages.len(), 1);
    let call = &add.messages[0];
    assert_eq!(
        (call.task_id.as_str(), call.request_id.as_str()),
        ("R", "Q")
    );
    let Some(message::Message::ToolCall(ToolCall {
        tool_call_id,
        tool: Some(Tool::Subagent(subagent)),
    })) = &call.message
    else {
        panic!("not a subagent call: {call:?}")
    };
    assert!(!tool_call_id.is_empty());
    assert_eq!(subagent.task_id, "S");
    assert_eq!(
        subagent.metadata,
        Some(subagent::Metadata::Cli(subagent::CliSubagent {
            command_id: "precmd-1-1".to_owned()
        }))
    );
    let Action::CreateTask(create) = actions[1] else {
        panic!("second is not create_task: {actions:?}")
    };
    let task = create.task.as_ref().unwrap();
    assert_eq!(task.id, "S");
    assert_eq!(task.dependencies.as_ref().unwrap().parent_task_id, "R");
    assert!(task.messages.is_empty());
}

#[test]
fn create_task_makes_a_root_task() {
    let event = create_task("T");
    let Action::CreateTask(create) = only_action(&event) else {
        panic!("not create_task")
    };
    let task = create.task.as_ref().unwrap();
    assert_eq!(task.id, "T");
    assert!(task.dependencies.is_none());
}

#[test]
fn new_message_fills_ids_and_timestamp() {
    let a = new_message("T", "R");
    let b = new_message("T", "R");
    assert!(!a.id.is_empty());
    assert_ne!(a.id, b.id);
    assert_eq!((a.task_id.as_str(), a.request_id.as_str()), ("T", "R"));
    assert!(a.timestamp.is_some_and(|t| t.seconds > 0));
}

#[test]
fn add_messages_names_the_task() {
    let mut message = new_message("T", "R");
    message.message = Some(message::Message::AgentOutput(AgentOutput {
        text: "x".into(),
    }));
    let event = add_messages("T", vec![message.clone()]);
    let Action::AddMessagesToTask(add) = only_action(&event) else {
        panic!("not add_messages_to_task")
    };
    assert_eq!(add.task_id, "T");
    assert_eq!(add.messages, vec![message]);
}

#[test]
fn append_text_sets_message_and_mask() {
    let event = append_text("T", "M", "delta");
    let Action::AppendToMessageContent(append) = only_action(&event) else {
        panic!("not append")
    };
    assert_eq!(append.task_id, "T");
    let message = append.message.as_ref().unwrap();
    assert_eq!((message.id.as_str(), message.task_id.as_str()), ("M", "T"));
    assert_eq!(
        message.message,
        Some(message::Message::AgentOutput(AgentOutput {
            text: "delta".into()
        }))
    );
    assert_eq!(
        append.mask.as_ref().unwrap().paths,
        vec!["agent_output.text".to_owned()]
    );
}

#[test]
fn finished_events_carry_their_reason() {
    assert!(matches!(reason(&finished_done()), Reason::Done(_)));
    let internal = finished_error(FinishError::Internal("boom".into()));
    let Reason::InternalError(error) = reason(&internal) else {
        panic!("not internal_error")
    };
    assert_eq!(error.message, "boom");
    let invalid = finished_error(FinishError::InvalidApiKey {
        provider: "melious".into(),
        model: "m1".into(),
    });
    let Reason::InvalidApiKey(details) = reason(&invalid) else {
        panic!("not invalid_api_key")
    };
    assert_eq!(details.provider, LlmProvider::Unknown as i32);
    assert_eq!(details.model_name, "melious/m1");
    assert!(matches!(
        reason(&finished_error(FinishError::LlmUnavailable)),
        Reason::LlmUnavailable(_)
    ));
    assert!(matches!(
        reason(&finished_error(FinishError::ContextWindowExceeded)),
        Reason::ContextWindowExceeded(_)
    ));
}

#[test]
fn finish_reasons_have_log_names() {
    assert_eq!(
        FinishError::Internal(String::new()).log_name(),
        "internal_error"
    );
    assert_eq!(
        FinishError::InvalidApiKey {
            provider: String::new(),
            model: String::new()
        }
        .log_name(),
        "invalid_api_key"
    );
    assert_eq!(FinishError::LlmUnavailable.log_name(), "llm_unavailable");
    assert_eq!(
        FinishError::ContextWindowExceeded.log_name(),
        "context_window_exceeded"
    );
}
