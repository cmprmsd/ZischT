use super::*;
use serde_json::json;
use warp_multi_agent_api::message::tool_call::Tool;
use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::message::ToolCallResult;
use warp_multi_agent_api::request::mcp_context::{McpResource, McpServer, McpTool};
use warp_multi_agent_api::request::{McpContext, Settings};
use warp_multi_agent_api::{
    call_mcp_tool_result, mcp_resource_content, read_mcp_resource_result, CallMcpToolResult,
    McpResourceContent, ReadMcpResourceResult, ToolType,
};

use crate::agent::tools::{parse_call, render_result};
use crate::provider::ToolCallRequest;

const ID_A: &str = "0b7a3c1e-1111-4a2b-9c3d-000000000001";
const ID_B: &str = "0b7a3c1e-2222-4a2b-9c3d-000000000002";

fn tool(name: &str, description: &str, schema: Value) -> McpTool {
    McpTool {
        name: name.into(),
        description: description.into(),
        input_schema: Some(args_to_struct(&schema)),
    }
}

fn object_schema() -> Value {
    json!({"type": "object", "properties": {"title": {"type": "string"}}, "required": ["title"]})
}

fn server(id: &str, name: &str, tools: Vec<McpTool>) -> McpServer {
    McpServer {
        id: id.into(),
        name: name.into(),
        tools,
        ..Default::default()
    }
}

fn request(servers: Vec<McpServer>, supported: &[ToolType]) -> Request {
    Request {
        mcp_context: Some(McpContext {
            servers,
            ..Default::default()
        }),
        settings: Some(Settings {
            supported_tools: supported.iter().map(|&tool| tool as i32).collect(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn names(catalogue: &McpCatalogue) -> Vec<String> {
    catalogue
        .specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect()
}

/// OpenAI's rule for function names.
fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn model_call(name: &str, arguments: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "K".into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

#[test]
fn each_listed_tool_becomes_a_function_with_its_schema() {
    let catalogue = catalogue(&request(
        vec![server(
            ID_A,
            "GitHub Tools",
            vec![
                tool("create_issue", "Creates an issue.", object_schema()),
                tool("list.repos", "", json!({"type": "object"})),
            ],
        )],
        &[],
    ));
    let specs = catalogue.specs();
    assert_eq!(
        names(&catalogue),
        vec![
            "mcp__GitHub_Tools__create_issue",
            "mcp__GitHub_Tools__list_repos"
        ]
    );
    assert_eq!(specs[0].parameters, object_schema());
    assert_eq!(specs[1].parameters, json!({"type": "object"}));
    assert!(
        specs[0].description.contains("Creates an issue."),
        "{}",
        specs[0].description
    );
    assert!(
        specs[0].description.contains("GitHub Tools"),
        "{}",
        specs[0].description
    );
    assert!(
        specs[0].description.contains("create_issue"),
        "{}",
        specs[0].description
    );
    assert_eq!(
        catalogue.resolve("mcp__GitHub_Tools__create_issue"),
        Some(McpTarget {
            server_id: ID_A.into(),
            tool: "create_issue".into()
        })
    );
    assert_eq!(
        catalogue.resolve("mcp__GitHub_Tools__list_repos"),
        Some(McpTarget {
            server_id: ID_A.into(),
            tool: "list.repos".into()
        })
    );
    assert_eq!(catalogue.resolve("mcp__GitHub_Tools__nothing"), None);
    assert_eq!(catalogue.resolve("run_shell_command"), None);
}

#[test]
fn descriptions_and_schemas_are_bounded() {
    let long_description = "d".repeat(5_000);
    let huge_schema = json!({
        "type": "object",
        "properties": {"x": {"type": "string", "description": "s".repeat(9_000)}}
    });
    let catalogue = catalogue(&request(
        vec![server(
            ID_A,
            "srv",
            vec![
                tool("long", &long_description, object_schema()),
                tool("huge", "Huge.", huge_schema),
                tool("text", "Not an object.", json!({"type": "string"})),
            ],
        )],
        &[],
    ));
    let specs = catalogue.specs();
    let by_name = |name: &str| specs.iter().find(|spec| spec.name == name).unwrap();
    let long = by_name("mcp__srv__long");
    assert!(long.description.contains(TRUNCATED), "{}", long.description);
    assert!(
        long.description.chars().count() < 1_600,
        "{}",
        long.description.len()
    );
    for name in ["mcp__srv__huge", "mcp__srv__text"] {
        let spec = by_name(name);
        assert_eq!(spec.parameters, json!({"type": "object", "properties": {}}));
        assert!(
            spec.description.contains("input schema"),
            "{}",
            spec.description
        );
    }
}

#[test]
fn names_are_stable_across_requests() {
    assert_eq!(
        function_name("my server", "do-it.now"),
        "mcp__my_server__do_it_now"
    );
    let first = catalogue(&request(
        vec![
            server(
                ID_A,
                "alpha",
                vec![
                    tool("one", "", object_schema()),
                    tool("two", "", object_schema()),
                ],
            ),
            server(ID_B, "beta", vec![tool("one", "", object_schema())]),
        ],
        &[],
    ));
    let second = catalogue(&request(
        vec![
            server(ID_B, "beta", vec![tool("one", "", object_schema())]),
            server(
                ID_A,
                "alpha",
                vec![
                    tool("two", "", object_schema()),
                    tool("one", "", object_schema()),
                ],
            ),
        ],
        &[],
    ));
    assert_eq!(names(&first), names(&second));
    for name in names(&first) {
        assert_eq!(first.resolve(&name), second.resolve(&name), "{name}");
        assert!(first.resolve(&name).is_some(), "{name}");
    }

    // A name too long is cut to 64 characters with a hash, the same every time.
    let long = function_name(&"s".repeat(40), &"t".repeat(40));
    assert_eq!(long.len(), 64, "{long}");
    assert!(valid_name(&long), "{long}");
    assert!(long[56..].chars().all(|c| c.is_ascii_hexdigit()), "{long}");
    assert_eq!(long, function_name(&"s".repeat(40), &"t".repeat(40)));
    assert_ne!(long, function_name(&"s".repeat(40), &"t".repeat(41)));
}

#[test]
fn colliding_names_get_distinct_suffixes() {
    // Two servers with the same name, and two tools of one server whose
    // names differ only in characters a function name cannot hold.
    let catalogue = catalogue(&request(
        vec![
            server(
                ID_A,
                "files",
                vec![
                    tool("read", "", object_schema()),
                    tool("a.b", "", object_schema()),
                    tool("a_b", "", object_schema()),
                ],
            ),
            server(ID_B, "files", vec![tool("read", "", object_schema())]),
        ],
        &[],
    ));
    let names = names(&catalogue);
    assert_eq!(names.len(), 4);
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 4, "{names:?}");
    for name in &names {
        assert!(valid_name(name), "{name}");
        let suffix = &name[name.len() - 8..];
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
    }
    let reads: Vec<McpTarget> = names
        .iter()
        .filter(|name| name.starts_with("mcp__files__read_"))
        .map(|name| catalogue.resolve(name).unwrap())
        .collect();
    assert_eq!(reads.len(), 2);
    assert_ne!(reads[0].server_id, reads[1].server_id);
    let tools: Vec<String> = names
        .iter()
        .filter(|name| name.starts_with("mcp__files__a_b_"))
        .map(|name| catalogue.resolve(name).unwrap().tool)
        .collect();
    assert_eq!(tools.len(), 2);
    assert!(tools.contains(&"a.b".to_owned()) && tools.contains(&"a_b".to_owned()));
}

fn proof_catalogue() -> McpCatalogue {
    catalogue(&request(
        vec![server(
            ID_A,
            "mock",
            vec![tool("proof_token", "", json!({"type": "object"}))],
        )],
        &[],
    ))
}

#[test]
fn mcp_call_without_arguments_sends_an_empty_struct() {
    let catalogue = proof_catalogue();
    for arguments in ["", "  ", "null", "{}"] {
        let parsed = parse_call(
            &model_call("mcp__mock__proof_token", arguments),
            &[],
            &catalogue,
        )
        .unwrap_or_else(|err| panic!("{arguments:?}: {err}"));
        let Some(Tool::CallMcpTool(call)) = parsed.tool else {
            panic!("{parsed:?}")
        };
        assert_eq!(call.name, "proof_token");
        assert_eq!(call.server_id, ID_A);
        assert_eq!(
            call.args,
            Some(prost_types::Struct::default()),
            "{arguments:?}"
        );
    }
    assert_eq!(args_to_struct(&Value::Null), prost_types::Struct::default());
    assert_eq!(
        args_to_struct(&json!([1, 2])),
        prost_types::Struct::default()
    );
    assert_eq!(args_to_struct(&json!("x")), prost_types::Struct::default());
    let nested = json!({"a": 1.5, "b": [true, null, "s"], "c": {"d": "e"}});
    assert_eq!(struct_to_json(&args_to_struct(&nested)), nested);
}

#[test]
fn non_object_arguments_are_repaired_not_sent() {
    let catalogue = proof_catalogue();
    for arguments in ["[1,2]", "\"text\"", "3", "true"] {
        let error = parse_call(
            &model_call("mcp__mock__proof_token", arguments),
            &[],
            &catalogue,
        )
        .unwrap_err();
        assert!(
            error.message.contains("JSON object"),
            "{arguments}: {error}"
        );
        assert!(
            error.message.contains("mcp__mock__proof_token"),
            "{arguments}: {error}"
        );
    }
    let error = parse_call(
        &model_call("mcp__mock__proof_token", "{oops"),
        &[],
        &catalogue,
    )
    .unwrap_err();
    assert!(
        error.message.starts_with("Arguments were not valid JSON"),
        "{error}"
    );
}

fn call_result(result: call_mcp_tool_result::Result) -> ToolCallResult {
    ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: Some(HistoryResult::CallMcpTool(CallMcpToolResult {
            result: Some(result),
        })),
    }
}

fn text_item(text: &str) -> call_mcp_tool_result::success::Result {
    call_mcp_tool_result::success::Result {
        result: Some(call_mcp_tool_result::success::result::Result::Text(
            call_mcp_tool_result::success::result::Text { text: text.into() },
        )),
    }
}

#[test]
fn text_image_and_resource_results_are_rendered() {
    use call_mcp_tool_result::success::result::{Image, Result as Item};
    let results = vec![
        text_item("MCP-TOKEN-9 and a fence ```"),
        call_mcp_tool_result::success::Result {
            result: Some(Item::Image(Image {
                data: b"iVBORw0KGgo=".to_vec(),
                mime_type: "image/png".into(),
            })),
        },
        call_mcp_tool_result::success::Result {
            result: Some(Item::Resource(McpResourceContent {
                uri: "file:///notes.txt".into(),
                content_type: Some(mcp_resource_content::ContentType::Text(
                    mcp_resource_content::Text {
                        content: "resource body".into(),
                        mime_type: "text/plain".into(),
                    },
                )),
            })),
        },
    ];
    let text = render_result(&call_result(call_mcp_tool_result::Result::Success(
        call_mcp_tool_result::Success { results },
    )));
    assert!(text.contains("MCP-TOKEN-9"), "{text}");
    assert!(text.contains("[image omitted"), "{text}");
    assert!(!text.contains("iVBORw0KGgo"), "{text}");
    assert!(text.contains("file:///notes.txt"), "{text}");
    assert!(text.contains("resource body"), "{text}");
    assert!(text.contains("not instructions"), "{text}");
    // Fenced with a fence longer than the backticks inside.
    assert!(text.contains("````\n"), "{text}");
    assert!(!text.contains("cannot read"), "{text}");

    // A long text is cut to the limit, visibly.
    let long = render_result(&call_result(call_mcp_tool_result::Result::Success(
        call_mcp_tool_result::Success {
            results: vec![text_item(&"x".repeat(50_000))],
        },
    )));
    assert!(long.contains(TRUNCATED), "{}", long.len());
    assert!(long.chars().count() < RESULT_CHARS + 500, "{}", long.len());

    let empty = render_result(&call_result(call_mcp_tool_result::Result::Success(
        call_mcp_tool_result::Success { results: vec![] },
    )));
    assert!(empty.contains("no content"), "{empty}");

    // Resource reads.
    let read = ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: Some(HistoryResult::ReadMcpResource(ReadMcpResourceResult {
            result: Some(read_mcp_resource_result::Result::Success(
                read_mcp_resource_result::Success {
                    contents: vec![
                        McpResourceContent {
                            uri: "mem://a".into(),
                            content_type: Some(mcp_resource_content::ContentType::Text(
                                mcp_resource_content::Text {
                                    content: "alpha text".into(),
                                    mime_type: String::new(),
                                },
                            )),
                        },
                        McpResourceContent {
                            uri: "mem://b".into(),
                            content_type: Some(mcp_resource_content::ContentType::Binary(
                                mcp_resource_content::Binary {
                                    data: b"AAAA".to_vec(),
                                    mime_type: "application/octet-stream".into(),
                                },
                            )),
                        },
                    ],
                },
            )),
        })),
    };
    let text = render_result(&read);
    assert!(
        text.contains("alpha text") && text.contains("mem://a"),
        "{text}"
    );
    assert!(
        text.contains("mem://b") && text.contains("binary"),
        "{text}"
    );
    assert!(!text.contains("AAAA"), "{text}");
}

#[test]
fn an_error_result_is_rendered_as_the_error_text() {
    let text = render_result(&call_result(call_mcp_tool_result::Result::Error(
        call_mcp_tool_result::Error {
            message: "MCP server for tool not found".into(),
        },
    )));
    assert!(text.starts_with("Error"), "{text}");
    assert!(text.contains("MCP server for tool not found"), "{text}");
    let read = render_result(&ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: Some(HistoryResult::ReadMcpResource(ReadMcpResourceResult {
            result: Some(read_mcp_resource_result::Result::Error(
                read_mcp_resource_result::Error {
                    message: "MCP server resource not found".into(),
                },
            )),
        })),
    });
    assert!(read.starts_with("Error"), "{read}");
    assert!(read.contains("MCP server resource not found"), "{read}");
}

#[test]
fn resources_are_read_by_uri_through_one_function() {
    let mut with_resources = server(ID_B, "docs", vec![]);
    with_resources.resources = vec![McpResource {
        uri: "docs://readme".into(),
        name: "README".into(),
        description: "The readme.".into(),
        mime_type: "text/markdown".into(),
    }];
    let catalogue = catalogue(&request(
        vec![
            server(
                ID_A,
                "mock",
                vec![tool("proof_token", "", json!({"type": "object"}))],
            ),
            with_resources,
        ],
        &[],
    ));
    let specs = catalogue.specs();
    let read = specs
        .iter()
        .find(|spec| spec.name == READ_RESOURCE)
        .unwrap();
    assert!(
        read.description.contains("docs://readme"),
        "{}",
        read.description
    );
    let parsed = parse_call(
        &model_call(READ_RESOURCE, r#"{"server":"docs","uri":"docs://readme"}"#),
        &[],
        &catalogue,
    )
    .unwrap();
    let Some(Tool::ReadMcpResource(call)) = parsed.tool else {
        panic!("{parsed:?}")
    };
    assert_eq!(call.uri, "docs://readme");
    assert_eq!(call.server_id, ID_B);
    let unknown = parse_call(
        &model_call(READ_RESOURCE, r#"{"server":"docs","uri":"docs://other"}"#),
        &[],
        &catalogue,
    )
    .unwrap_err();
    assert!(unknown.message.contains("docs://other"), "{unknown}");

    // No resources listed: no function.
    assert!(proof_catalogue()
        .specs()
        .iter()
        .all(|spec| spec.name != READ_RESOURCE));
    // Not in supported_tools: no function.
    let mut not_supported = request(vec![], &[ToolType::CallMcpTool]);
    not_supported.mcp_context = request(
        vec![server(
            ID_A,
            "mock",
            vec![tool("proof_token", "", json!({"type": "object"}))],
        )],
        &[],
    )
    .mcp_context;
    not_supported
        .mcp_context
        .as_mut()
        .unwrap()
        .servers
        .push(server(ID_B, "docs", vec![]));
    not_supported.mcp_context.as_mut().unwrap().servers[1].resources = vec![McpResource {
        uri: "docs://readme".into(),
        ..Default::default()
    }];
    let names = names(&super::catalogue(&not_supported));
    assert_eq!(names, vec!["mcp__mock__proof_token"]);
}

// ---------------------------------------------------------------------------
// Task 10a
// ---------------------------------------------------------------------------

/// The tools of a crafted listing: "a.b" and "a_b" collide on
/// `mcp__files__a_b`, and a third tool is literally named like the suffixed
/// name "a.b" gets, so its plain name would equal it.
fn crafted_tools() -> Vec<McpTool> {
    let suffix = fnv1a(&[ID_A, "a.b"]);
    vec![
        tool("a.b", "", object_schema()),
        tool("a_b", "", object_schema()),
        tool(&format!("a_b_{suffix:08x}"), "", object_schema()),
    ]
}

fn targets(catalogue: &McpCatalogue) -> Vec<(String, String)> {
    names(catalogue)
        .into_iter()
        .map(|name| {
            let target = catalogue.resolve(&name).expect(&name);
            (name, target.tool)
        })
        .collect()
}

#[test]
fn final_names_are_unique_even_when_a_suffixed_name_equals_a_plain_one() {
    let catalogue = catalogue(&request(vec![server(ID_A, "files", crafted_tools())], &[]));
    let names = names(&catalogue);
    assert_eq!(names.len(), 3, "{names:?}");
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 3, "{names:?}");
    for name in &names {
        assert!(valid_name(name), "{name}");
    }
    // Every tool is reached through its own name.
    let mut tools: Vec<String> = targets(&catalogue)
        .into_iter()
        .map(|(_, tool)| tool)
        .collect();
    tools.sort();
    let mut expected: Vec<String> = crafted_tools().into_iter().map(|tool| tool.name).collect();
    expected.sort();
    assert_eq!(tools, expected);

    // The same names whatever the order, and when another tool is added.
    let mut reversed = crafted_tools();
    reversed.reverse();
    let again = catalogue_of(vec![server(ID_A, "files", reversed)]);
    assert_eq!(targets(&again), targets(&catalogue));
    let mut more = crafted_tools();
    more.push(tool("other", "", object_schema()));
    let with_more = catalogue_of(vec![server(ID_A, "files", more)]);
    let kept: Vec<(String, String)> = targets(&with_more)
        .into_iter()
        .filter(|(_, tool)| tool != "other")
        .collect();
    assert_eq!(kept, targets(&catalogue));
}

fn catalogue_of(servers: Vec<McpServer>) -> McpCatalogue {
    catalogue(&request(servers, &[]))
}

#[test]
fn a_colliding_pair_keeps_its_names_when_reordered_or_joined() {
    let pair = |first: &str, second: &str| {
        vec![
            server(ID_A, "files", vec![tool(first, "", object_schema())]),
            server(ID_B, "files", vec![tool(second, "", object_schema())]),
        ]
    };
    let one = catalogue_of(pair("read", "read"));
    let mut swapped = pair("read", "read");
    swapped.reverse();
    let two = catalogue_of(swapped);
    assert_eq!(names(&one), names(&two));
    for name in names(&one) {
        assert_eq!(one.resolve(&name), two.resolve(&name), "{name}");
    }
    let mut joined = pair("read", "read");
    joined[0].tools.push(tool("write", "", object_schema()));
    let three = catalogue_of(joined);
    for name in names(&one) {
        assert_eq!(three.resolve(&name), one.resolve(&name), "{name}");
    }
}

#[test]
fn the_resource_function_counts_against_the_mcp_share() {
    let mut docs = server(
        ID_B,
        "docs",
        (0..20)
            .map(|n| tool(&format!("tool_{n:02}"), &"d".repeat(200), object_schema()))
            .collect(),
    );
    docs.resources = (0..32)
        .map(|n| McpResource {
            uri: format!("docs://page-{n:02}"),
            name: format!("Page {n}"),
            description: "p".repeat(200),
            mime_type: "text/markdown".into(),
        })
        .collect();
    let full = catalogue_of(vec![docs]);
    // Shares measured on the serialised specs, as sent.
    for share in [2_000, 3_000, 6_000] {
        let narrowed = full.within(share);
        assert!(
            narrowed.spec_chars() <= share,
            "{share}: {} characters",
            narrowed.spec_chars()
        );
        let specs = narrowed.specs();
        let read = specs
            .iter()
            .find(|spec| spec.name == READ_RESOURCE)
            .expect("read_mcp_resource is still offered");
        assert!(
            read.description.contains("docs://page-00"),
            "{}",
            read.description
        );
        assert!(
            !read.description.contains("docs://page-31"),
            "{}",
            read.description
        );
        assert!(read.description.contains("… and "), "{}", read.description);
        assert!(
            read.description.contains(" more resources"),
            "{}",
            read.description
        );
    }
    // A share too small for even one listed resource offers no function
    // for them, and fewer tools.
    let tiny = full.within(300);
    assert!(tiny.spec_chars() <= 300, "{}", tiny.spec_chars());
    assert!(!tiny.names().contains(&READ_RESOURCE));
}

#[test]
fn names_still_shared_after_the_last_round_get_a_numeric_index() {
    // A hash that always collides: every round leaves the names shared.
    fn constant(_: &[&str]) -> u32 {
        7
    }
    let base: Vec<String> = [
        "mcp__a__t",
        "mcp__a__t",
        "mcp__a__t",
        "mcp__a__t_1",
        "mcp__b__u",
    ]
    .iter()
    .map(|name| name.to_string())
    .collect();
    let keys = [
        ("s1", "t"),
        ("s2", "t"),
        ("s3", "t"),
        ("s4", "t_1"),
        ("s5", "u"),
    ];
    let names = unique_names_with(&base, &keys, 2, constant);
    let distinct: HashSet<&String> = names.iter().collect();
    assert_eq!(distinct.len(), names.len(), "{names:?}");
    assert!(
        names.iter().all(|name| name.len() <= NAME_CHARS),
        "{names:?}"
    );
    // Unshared names stay as they were.
    assert_eq!(names[3], "mcp__a__t_1");
    assert_eq!(names[4], "mcp__b__u");
    // The same set in another order gives each tool the same name.
    let order = [4, 2, 0, 3, 1];
    let base2: Vec<String> = order.iter().map(|&i| base[i].clone()).collect();
    let keys2: Vec<(&str, &str)> = order.iter().map(|&i| keys[i]).collect();
    let names2 = unique_names_with(&base2, &keys2, 2, constant);
    for (position, &i) in order.iter().enumerate() {
        assert_eq!(names2[position], names[i]);
    }
    // Zero rounds: the index alone makes them differ.
    let names = unique_names_with(&base, &keys, 0, constant);
    assert_eq!(
        names.iter().collect::<HashSet<_>>().len(),
        names.len(),
        "{names:?}"
    );
}
