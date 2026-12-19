use super::*;
use warp_multi_agent_api::response_event::{StreamInit, Type};

fn init_event(conversation_id: &str, request_id: &str) -> ResponseEvent {
    ResponseEvent {
        r#type: Some(Type::Init(StreamInit {
            conversation_id: conversation_id.to_string(),
            request_id: request_id.to_string(),
            ..Default::default()
        })),
    }
}

fn payload(frame: &str) -> &str {
    frame
        .strip_prefix("data: ")
        .and_then(|rest| rest.strip_suffix("\n\n"))
        .expect("frame has data prefix and blank-line terminator")
}

#[test]
fn frame_is_url_safe_padded_base64_of_the_event() {
    let event = init_event("c", "r");
    let frame = sse_frame(&event);
    let bytes = URL_SAFE.decode(payload(&frame)).unwrap();
    assert_eq!(ResponseEvent::decode(bytes.as_slice()).unwrap(), event);
}

#[test]
fn frame_never_uses_the_standard_alphabet() {
    // '~' and '?' encode to '+' and '/' in the standard alphabet.
    let event = init_event("~~~~~~~~~~~?????????", "~~?>>");
    let frame = sse_frame(&event);
    let text = payload(&frame);
    assert!(!text.contains('+') && !text.contains('/'), "{text}");
    assert!(text.contains('-') || text.contains('_'), "{text}");
    assert!(text.ends_with('='), "{text}");
    let bytes = URL_SAFE.decode(text).unwrap();
    assert_eq!(ResponseEvent::decode(bytes.as_slice()).unwrap(), event);
}
