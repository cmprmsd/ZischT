//! Server-sent-event framing for agent response events.

use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use prost::Message;
use warp_multi_agent_api::ResponseEvent;

/// One SSE event carrying `event`: URL-safe padded base64 of its protobuf encoding.
pub fn sse_frame(event: &ResponseEvent) -> String {
    format!("data: {}\n\n", URL_SAFE.encode(event.encode_to_vec()))
}

#[cfg(test)]
#[path = "sse_tests.rs"]
mod tests;
