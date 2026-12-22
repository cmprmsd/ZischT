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

// ---------------------------------------------------------------------------
// ask_user results
// ---------------------------------------------------------------------------

use warp_multi_agent_api::ask_user_question_result::answer_item::{Answer, MultipleChoiceAnswer};
use warp_multi_agent_api::ask_user_question_result::{self as answers, AnswerItem};
use warp_multi_agent_api::AskUserQuestionResult;

const TWO_QUESTIONS: &str = r#"{"questions":[
    {"question":"Which database?","options":["Postgres","SQLite"]},
    {"question":"Which checks?","options":["lint","unit"]}
]}"#;

fn asked(result: answers::Result) -> String {
    render_result_offering(
        &ToolCallResult {
            tool_call_id: "A".into(),
            context: None,
            result: Some(HistoryResult::AskUserQuestion(AskUserQuestionResult {
                result: Some(result),
            })),
        },
        Some(TWO_QUESTIONS),
        false,
    )
}

fn chose(id: &str, label: &str) -> AnswerItem {
    AnswerItem {
        question_id: id.into(),
        answer: Some(Answer::MultipleChoice(MultipleChoiceAnswer {
            selected_options: vec![label.into()],
            other_text: String::new(),
        })),
    }
}

#[test]
fn a_question_the_terminal_returned_no_answer_for_reads_no_answer() {
    let text = asked(answers::Result::Success(answers::Success {
        answers: vec![chose("q1", "SQLite")],
    }));
    assert!(
        text.contains("Question: Which database?\nAnswer: SQLite"),
        "{text}"
    );
    assert!(
        text.contains("Question: Which checks?\nAnswer: no answer."),
        "{text}"
    );
    // An item without an answer reads the same; a skipped one says so.
    let text = asked(answers::Result::Success(answers::Success {
        answers: vec![
            chose("q1", "SQLite"),
            AnswerItem {
                question_id: "q2".into(),
                answer: None,
            },
        ],
    }));
    assert!(
        text.contains("Question: Which checks?\nAnswer: no answer."),
        "{text}"
    );
    let text = asked(answers::Result::Success(answers::Success {
        answers: vec![
            chose("q1", "SQLite"),
            AnswerItem {
                question_id: "q2".into(),
                answer: Some(Answer::Skipped(())),
            },
        ],
    }));
    assert!(
        text.contains("Question: Which checks?\nAnswer: skipped, no answer."),
        "{text}"
    );
}

#[test]
fn an_unknown_question_id_is_matched_by_position_or_named() {
    // Not a known id: the answer's position names its question.
    let text = asked(answers::Result::Success(answers::Success {
        answers: vec![chose("zz", "SQLite"), chose("q2", "lint")],
    }));
    assert!(
        text.contains("Question: Which database?\nAnswer: SQLite"),
        "{text}"
    );
    assert!(
        text.contains("Question: Which checks?\nAnswer: lint"),
        "{text}"
    );
    // More answers than questions: the extra one is named by its id, cut to
    // one line.
    let text = asked(answers::Result::Success(answers::Success {
        answers: vec![
            chose("q1", "SQLite"),
            chose("q2", "lint"),
            chose("q7\nforged", "unit"),
        ],
    }));
    assert!(
        text.contains("Question: (question q7 forged)\nAnswer: unit"),
        "{text}"
    );
    assert!(!text.contains("no answer"), "{text}");
}

#[test]
fn an_error_other_than_a_dismissal_is_reported_bounded() {
    let text = asked(answers::Result::Error(answers::Error {
        message: format!("card failed\n{}", "e".repeat(3_000)),
    }));
    assert!(
        text.starts_with("The questions could not be asked: card failed"),
        "{text}"
    );
    assert!(!text.contains("dismissed"), "{text}");
    assert!(text.contains("best judgement"), "{text}");
    assert!(text.contains("[truncated]"), "{text}");
    assert!(text.chars().count() < 1_400, "{}", text.chars().count());
}
