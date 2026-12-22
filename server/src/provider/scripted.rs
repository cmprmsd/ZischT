//! A provider with a fixed script, for tests and the first end-to-end check.
//! It contacts nothing.

use async_trait::async_trait;
use futures::StreamExt;

use super::{
    ChatRequest, Provider, ProviderError, ProviderEvent, ProviderStream, Role, ToolCallRequest,
};

/// Answers a tool result with a sentence quoting the result, and anything else
/// with a short text and one `run_shell_command` call.
pub struct ScriptedProvider;

#[async_trait]
impl Provider for ScriptedProvider {
    async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError> {
        let events = match request.messages.last() {
            Some(last) if last.role == Role::Tool => {
                vec![ProviderEvent::TextDelta(format!(
                    "Scripted: the command printed {}",
                    last.content
                ))]
            }
            _ => vec![
                ProviderEvent::TextDelta("Scripted ".to_owned()),
                ProviderEvent::TextDelta("reply.".to_owned()),
                ProviderEvent::ToolCall(ToolCallRequest {
                    id: format!("call_{}", uuid::Uuid::new_v4().simple()),
                    name: "run_shell_command".to_owned(),
                    arguments:
                        r#"{"command":"echo zischt-proof","is_read_only":true,"is_risky":false}"#
                            .to_owned(),
                }),
            ],
        };
        Ok(futures::stream::iter(events.into_iter().map(Ok)).boxed())
    }
}

#[cfg(test)]
#[path = "scripted_tests.rs"]
mod tests;
