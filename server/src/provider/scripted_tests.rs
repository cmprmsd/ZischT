use futures::StreamExt;

use super::*;
use crate::provider::ChatMessage;

fn message(role: Role, content: &str) -> ChatMessage {
    ChatMessage {
        role,
        content: content.into(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        images: Vec::new(),
    }
}

async fn events_for(messages: Vec<ChatMessage>) -> Vec<ProviderEvent> {
    let request = ChatRequest {
        model: "m".into(),
        messages,
        tools: Vec::new(),
        max_tokens: None,
        continuity: Default::default(),
    };
    let stream = ScriptedProvider.stream(request).await.unwrap();
    stream.map(|item| item.unwrap()).collect().await
}

#[tokio::test]
async fn a_user_message_gets_text_then_a_shell_call() {
    let events = events_for(vec![message(Role::User, "hi")]).await;
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0], ProviderEvent::TextDelta("Scripted ".into()));
    assert_eq!(events[1], ProviderEvent::TextDelta("reply.".into()));
    let ProviderEvent::ToolCall(call) = &events[2] else {
        panic!("not a tool call")
    };
    assert!(!call.id.is_empty());
    assert_eq!(call.name, "run_shell_command");
    let arguments: serde_json::Value = serde_json::from_str(&call.arguments).unwrap();
    assert_eq!(
        arguments,
        serde_json::json!({"command": "echo zischt-proof", "is_read_only": true, "is_risky": false})
    );
}

#[tokio::test]
async fn a_tool_result_gets_its_content_echoed() {
    let mut result = message(Role::Tool, "zischt-proof\n");
    result.tool_call_id = Some("K".into());
    let events = events_for(vec![message(Role::User, "hi"), result]).await;
    assert_eq!(
        events,
        vec![ProviderEvent::TextDelta(
            "Scripted: the command printed zischt-proof\n".into()
        )]
    );
}
