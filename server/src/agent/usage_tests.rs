use std::sync::{Arc, Mutex};

use super::*;
use crate::provider::Role;
use warp_multi_agent_api::message;
use warp_multi_agent_api::request::TaskContext;
use warp_multi_agent_api::Task;

/// Collects formatted log output.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogBuffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// Captures log lines of this thread only.
fn capture(level: tracing::Level) -> (LogBuffer, tracing::subscriber::DefaultGuard) {
    let buffer = LogBuffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(level)
        .finish();
    (buffer, tracing::subscriber::set_default(subscriber))
}

#[test]
fn the_fraction_is_of_the_window_and_bounded() {
    let mut usage = ConversationUsage {
        context_window: 1000,
        context_tokens: 250,
        input_tokens: 200,
        request: ModelUsage::default(),
        totals: Totals::default(),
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

/// Prices of 1, 2, 0.5, 3 and 4 dollars per million tokens (input, output,
/// cache read, write, one-hour write).
fn prices() -> ModelPrices {
    ModelPrices {
        base: crate::cost::PriceTable {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: 500_000,
            cache_write: 3_000_000,
            cache_write_1h: 4_000_000,
        },
        long: None,
        usd_rate: 1_000_000,
    }
}

fn used(
    model: &str,
    prices: Option<ModelPrices>,
    prompt_tokens: u32,
    cache_read_tokens: u32,
) -> ModelUsage {
    let mut tally = Tally::new(model.into(), prices);
    tally.answer(CallUsage {
        prompt_tokens,
        completion_tokens: 10,
        cache_read_tokens,
        ..Default::default()
    });
    tally.usage
}

fn stored(data: &str) -> Totals {
    let request = Request {
        task_context: Some(TaskContext {
            tasks: vec![Task {
                id: "R".into(),
                server_data: data.into(),
                ..Default::default()
            }],
        }),
        ..Default::default()
    };
    previous_totals(&request, "R")
}

#[test]
fn totals_add_up_across_calls_and_models_and_survive_the_way_through_the_terminal() {
    let mut totals = Totals::default();
    totals.add(&used("p/a", Some(prices()), 100, 40));
    totals.add(&used("p/b", None, 50, 0));
    totals = stored(&totals.server_data());
    totals.add(&used("p/a", Some(prices()), 1000, 0));
    assert_eq!(totals.tokens, 110 + 60 + 1010);
    assert_eq!(totals.earlier_tokens(), 0);
    assert_eq!(totals.models.len(), 2);
    let a = &totals.models[0];
    assert_eq!(
        (a.tokens.input, a.tokens.output, a.tokens.cache_read),
        (1060, 20, 40)
    );
    // 1060 * 1 + 20 * 2 + 40 * 0.5
    assert_eq!(a.cost.unwrap().total(), 1120);
    // Not known is not zero.
    assert_eq!(totals.models[1].cost, None);
    assert_eq!(stored(&totals.server_data()), totals);
    assert_eq!(
        totals.server_data(),
        r#"zischt-server:usage2={"t":1180,"m":[["p/a",[1060,20,40,0,0],[1060,40,20,0]],["p/b",[50,10,0,0,0],null]]}"#
    );
}

#[test]
fn the_total_of_an_older_server_is_kept_without_a_split() {
    let mut totals = stored("zischt-server:tokens=1234");
    assert_eq!((totals.tokens, totals.earlier_tokens()), (1234, 1234));
    totals.add(&used("p/a", Some(prices()), 90, 0));
    let totals = stored(&totals.server_data());
    assert_eq!(
        (totals.tokens, totals.earlier_tokens(), totals.models.len()),
        (1334, 1234, 1)
    );
}

#[test]
fn unreadable_server_data_counts_as_none() {
    for data in [
        "",
        "something",
        "zischt-server:tokens=x",
        "zischt-server:usage2=",
        "zischt-server:usage2={\"t\":1}",
    ] {
        assert_eq!(stored(data), Totals::default(), "{data}");
    }
}

#[test]
fn unreadable_server_data_is_logged_by_kind_and_length_only() {
    for (data, line) in [
        ("SECRET", "usage_data_unreadable kind=unknown length=6"),
        (
            "zischt-server:tokens=SECRET",
            "usage_data_unreadable kind=tokens length=27",
        ),
        (
            r#"zischt-server:usage2={"t":1,"m":[["p/a","SECRET",null]]}"#,
            "usage_data_unreadable kind=usage2 length=56",
        ),
    ] {
        let (logs, _guard) = capture(tracing::Level::TRACE);
        assert_eq!(stored(data), Totals::default());
        let text = logs.text();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(
            text.contains("WARN") && text.trim_end().ends_with(line),
            "{text}"
        );
        assert!(!text.contains("SECRET") && !text.contains("p/a"), "{text}");
    }
    let (logs, _guard) = capture(tracing::Level::TRACE);
    for data in [
        "",
        "zischt-server:tokens=1234",
        r#"zischt-server:usage2={"t":0,"m":[]}"#,
    ] {
        stored(data);
    }
    assert_eq!(logs.text(), "");
}

#[test]
fn a_model_priced_only_later_keeps_both_parts() {
    let mut totals = Totals::default();
    totals.add(&used("p/a", None, 100, 0));
    totals.add(&used("p/a", Some(prices()), 100, 0));
    totals.add(&used("p/a", Some(prices()), 100, 0));
    assert_eq!(totals.models.len(), 2);
    assert_eq!(totals.models[0].cost, None);
    assert_eq!(totals.models[1].cost.unwrap().total(), 240);
}

#[test]
fn further_models_share_a_row() {
    let mut totals = Totals::default();
    for index in 0..40 {
        totals.add(&used(
            &format!("p/{index}"),
            (index % 2 == 0).then(prices),
            90,
            0,
        ));
    }
    let totals = stored(&totals.server_data());
    // One row for those with prices and one for those without.
    assert_eq!(totals.models.len(), MAX_MODEL_ROWS + 2);
    assert_eq!((totals.tokens, totals.earlier_tokens()), (4000, 0));
    let others: Vec<_> = totals
        .models
        .iter()
        .filter(|row| row.model_id == OTHER_MODELS)
        .collect();
    assert_eq!(
        others
            .iter()
            .map(|row| row.tokens.total())
            .collect::<Vec<_>>(),
        [1200, 1200]
    );
    let cost: u64 = totals
        .models
        .iter()
        .filter_map(|row| row.cost)
        .map(|cost| cost.total())
        .sum();
    assert_eq!(cost, 20 * 110);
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
            tasks: vec![
                task("S", "zischt-server:tokens=7"),
                task("R", "zischt-server:tokens=1234"),
            ],
        }),
        ..Default::default()
    };
    assert_eq!(previous_totals(&request, "R").tokens, 1234);
    assert_eq!(previous_totals(&request, "X"), Totals::default());
    let other = Request {
        task_context: Some(TaskContext {
            tasks: vec![task("R", "something else")],
        }),
        ..Default::default()
    };
    assert_eq!(previous_totals(&other, "R"), Totals::default());
}

/// The message a request that used this leaves in its task.
fn record(task_id: &str, used: &ModelUsage) -> Message {
    record_of("request", task_id, used)
}

fn record_of(request_id: &str, task_id: &str, used: &ModelUsage) -> Message {
    let usage = ConversationUsage {
        context_window: 1000,
        context_tokens: 0,
        input_tokens: 0,
        request: used.clone(),
        totals: Totals::default(),
        summarized: false,
    };
    crate::agent::events::request_metadata(task_id, request_id, &usage)
}

/// A fork at an earlier point: the terminal drops the stored total and keeps
/// the messages of the turns before that point, in every task.
#[test]
fn without_a_stored_total_the_kept_requests_are_added_up() {
    // 1234567 + 20 + 28 = $1.234615: the cents on the wire are exact enough.
    let first = used("p/a", Some(prices()), 1_234_623, 56);
    let (second, unpriced) = (
        used("p/a", Some(prices()), 100, 0),
        used("p/b", None, 50, 0),
    );
    let mut request = Request {
        task_context: Some(TaskContext {
            tasks: vec![
                Task {
                    id: "R".into(),
                    messages: vec![
                        record("R", &first),
                        Default::default(),
                        record("R", &unpriced),
                    ],
                    ..Default::default()
                },
                Task {
                    id: "S".into(),
                    messages: vec![record("S", &second)],
                    ..Default::default()
                },
            ],
        }),
        ..Default::default()
    };
    let mut expected = Totals::default();
    for used in [&first, &unpriced, &second] {
        expected.add(used);
    }
    assert_eq!(first.cost.unwrap().total(), 1_234_615);
    assert_eq!(previous_totals(&request, "R"), expected);
    assert_eq!(expected.models[1].cost, None);

    // A stored total stands: after a rewind it is more than what is left.
    request.task_context.as_mut().unwrap().tasks[0].server_data =
        "zischt-server:tokens=9999999".into();
    assert_eq!(previous_totals(&request, "R").tokens, 9_999_999);
}

fn answer(request_id: &str, task_id: &str, text: &str) -> Message {
    Message {
        request_id: request_id.into(),
        task_id: task_id.into(),
        message: Some(Payload::AgentOutput(message::AgentOutput {
            text: text.into(),
        })),
        ..Default::default()
    }
}

/// The root's call that opened the CLI sub-task "S" on a command.
fn subagent_call() -> Message {
    Message {
        request_id: "opened".into(),
        task_id: "R".into(),
        message: Some(Payload::ToolCall(message::ToolCall {
            tool_call_id: "SUB".into(),
            tool: Some(Tool::Subagent(message::tool_call::Subagent {
                task_id: "S".into(),
                payload: String::new(),
                metadata: Some(subagent::Metadata::Cli(subagent::CliSubagent {
                    command_id: "blk".into(),
                })),
            })),
        })),
        ..Default::default()
    }
}

fn task(id: &str, messages: Vec<Message>) -> Task {
    Task {
        id: id.into(),
        messages,
        ..Default::default()
    }
}

fn with_tasks(tasks: Vec<Task>) -> Request {
    Request {
        task_context: Some(TaskContext { tasks }),
        ..Default::default()
    }
}

/// The terminal sends a sub-task only until the server has closed it. From
/// then on its usage comes with the message that closed it.
#[test]
fn a_closed_subtask_stays_in_the_rebuilt_total() {
    use crate::agent::history::{read_request, UuidIds};
    let priced = used("p/a", Some(prices()), 100, 0);
    let (typed, unpriced) = (
        used("p/a", Some(prices()), 1000, 40),
        used("p/b", None, 50, 0),
    );
    let root = vec![
        record_of("first", "R", &priced),
        answer("first", "R", "one"),
        subagent_call(),
    ];
    let subtask = task(
        "S",
        vec![
            answer("opened", "S", "SECRET"),
            record_of("opened", "S", &typed),
            record_of("next", "S", &unpriced),
        ],
    );
    let mut expected = Totals::default();
    for used in [&priced, &typed, &unpriced] {
        expected.add(used);
    }
    let open = with_tasks(vec![task("R", root.clone()), subtask.clone()]);
    assert_eq!(previous_totals(&open, "R"), expected);

    // This request closes the sub-task, as one without a query for it does.
    let turn = read_request(&open, &mut UuidIds, false);
    let [closing] = &turn.closing[..] else {
        panic!("one closed sub-task expected");
    };
    assert_eq!(
        closing.server_message_data,
        r#"zischt-server:closed_usage={"t":1070,"m":[["p/a",[960,10,40,0,0],[960,20,20,0]],["p/b",[50,10,0,0,0],null]]}"#
    );

    let mut closed_root = root;
    closed_root.push(closing.clone());
    let closed = with_tasks(vec![task("R", closed_root.clone())]);
    assert_eq!(previous_totals(&closed, "R"), expected);
    // Were the sub-task sent all the same, it would not count twice.
    let both = with_tasks(vec![task("R", closed_root.clone()), subtask]);
    assert_eq!(previous_totals(&both, "R"), expected);

    // Closed by an older server: something is missing, and it shows.
    closed_root.last_mut().unwrap().server_message_data.clear();
    let totals = previous_totals(&with_tasks(vec![task("R", closed_root)]), "R");
    assert_eq!(
        (totals.tokens, totals.earlier_tokens()),
        (priced.tokens.total() + 1, 1)
    );
}

/// An answer without a record cannot be priced; the total says so with
/// tokens that have no model, which the terminal shows as "~$x+".
#[test]
fn an_answer_without_a_record_makes_the_rebuilt_total_incomplete() {
    let priced = used("p/a", Some(prices()), 100, 0);
    let mut notice = answer("failed", "R", "The provider failed.");
    notice.server_message_data = SERVER_NOTICE.into();
    let mut messages = vec![
        record_of("new", "R", &priced),
        answer("new", "R", "text"),
        notice,
    ];
    let complete = previous_totals(&with_tasks(vec![task("R", messages.clone())]), "R");
    assert_eq!((complete.tokens, complete.earlier_tokens()), (110, 0));

    messages.push(answer("old", "R", "123456789"));
    messages.push(answer("old", "R", "123"));
    let totals = previous_totals(&with_tasks(vec![task("R", messages.clone())]), "R");
    assert_eq!((totals.tokens, totals.earlier_tokens()), (114, 4));
    assert_eq!(totals.models, complete.models);

    // It is still incomplete when a sub-task with such an answer is closed.
    let data = closed_usage_data(&task("S", messages));
    assert_eq!(
        Totals::from_json(data.strip_prefix(CLOSED_USAGE_DATA).unwrap()),
        Some(totals.clone())
    );

    let usage = ConversationUsage {
        context_window: 1000,
        context_tokens: 0,
        input_tokens: 0,
        request: ModelUsage::default(),
        totals,
        summarized: false,
    };
    let event = format!(
        "{:?}",
        crate::agent::events::finished_done_with_usage(&usage)
    );
    assert!(event.contains(EARLIER_USAGE), "{event}");
}

#[test]
fn a_senseless_record_does_no_harm() {
    let mut message = record("R", &used("p/a", Some(prices()), 100, 0));
    let Some(Payload::RequestMetadata(metadata)) = &mut message.message else {
        panic!("not a record");
    };
    let charges = metadata.charges.as_mut().unwrap();
    let usage = charges.usage_by_category.get_mut(PRIMARY_AGENT).unwrap();
    let inference = usage.byok_inference_usage.get_mut("p/a").unwrap();
    inference.token_count.as_mut().unwrap().input = u64::MAX;
    let Some(inference_usage::Cost::EstimatedTokenCost(cost)) = &mut inference.cost else {
        panic!("no cost");
    };
    cost.input_cost_in_cents = f32::NAN;
    cost.output_cost_in_cents = -1.0;
    cost.input_cache_read_cost_in_cents = f32::INFINITY;
    let totals = recorded_totals(&[Task {
        messages: vec![message.clone(), message],
        ..Default::default()
    }]);
    let cost = totals.models[0].cost.unwrap();
    assert_eq!(
        (totals.tokens, cost.input, cost.output, cost.cache_read),
        (u64::MAX, 0, 0, u64::MAX)
    );
}

#[test]
fn a_summary_call_counts_toward_the_total_only() {
    let mut tally = Tally::new("p/m".into(), Some(prices()));
    tally.answer(CallUsage {
        prompt_tokens: 100,
        completion_tokens: 5,
        ..Default::default()
    });
    tally.summary(CallUsage {
        prompt_tokens: 50,
        completion_tokens: 20,
        ..Default::default()
    });
    assert_eq!(tally.usage.tokens.total(), 175);
    assert_eq!(tally.usage.cost.unwrap().total(), 150 + 50);
    assert_eq!(tally.last.unwrap().total(), 105);
}
