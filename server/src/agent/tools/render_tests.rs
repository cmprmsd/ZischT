use super::*;
use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::DeniedByHook;

fn denied(reason: &str) -> ToolCallResult {
    ToolCallResult {
        tool_call_id: "c1".into(),
        context: None,
        result: Some(HistoryResult::DeniedByHook(DeniedByHook {
            reason: reason.into(),
        })),
    }
}

#[test]
fn denied_by_hook_is_rendered_for_any_tool() {
    assert_eq!(
        render_result(&denied("no writes under /etc")),
        "The user's hook denied this call: no writes under /etc"
    );
    // Without a reason the model is still told the call did not run.
    let text = render_result(&denied(""));
    assert!(
        text.starts_with("The user's hook denied this call"),
        "{text}"
    );
    assert!(!text.contains("cannot read"), "{text}");
}
