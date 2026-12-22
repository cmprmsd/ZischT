use super::*;
use warp_multi_agent_api::message::tool_call::apply_file_diffs::{DeleteFile, FileDiff, NewFile};
use warp_multi_agent_api::message::tool_call::read_files::File;
use warp_multi_agent_api::message::tool_call::read_shell_command_output::Delay;
use warp_multi_agent_api::message::tool_call::{
    ApplyFileDiffs, FileGlobV2, Grep, ReadShellCommandOutput, RunShellCommand, Tool,
};
use warp_multi_agent_api::message::tool_call_result::Result as HistoryResult;
use warp_multi_agent_api::{
    any_file_content, apply_file_diffs_result, file_glob_v2_result, grep_result, permission_denied,
    read_files_result, read_shell_command_output_result, run_shell_command_result, AnyFileContent,
    ApplyFileDiffsResult, BinaryFileContent, FileContent, FileContentLineRange, FileGlobV2Result,
    GrepResult, LongRunningShellCommandSnapshot, PermissionDenied, ReadFilesResult,
    ReadShellCommandOutputResult, RunShellCommandResult, ShellCommandFinished,
};

const ALL: [&str; 10] = [
    "run_shell_command",
    "wait_for_command",
    "read_files",
    "edit_files",
    "grep",
    "find_files",
    "send_input_to_command",
    "create_plan",
    "edit_plan",
    "read_plan",
];

fn call(name: &str, arguments: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "K".into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

/// Parses with every tool supported.
fn parse(name: &str, arguments: &str) -> Tool {
    let parsed = parse_call(&call(name, arguments), &[], &McpCatalogue::default()).unwrap();
    assert_eq!(parsed.tool_call_id, "K");
    parsed.tool.unwrap()
}

fn parse_err(name: &str, arguments: &str) -> String {
    parse_call(&call(name, arguments), &[], &McpCatalogue::default())
        .unwrap_err()
        .message
}

fn names(specs: &[ToolSpec]) -> Vec<&str> {
    specs.iter().map(|spec| spec.name.as_str()).collect()
}

#[test]
fn specs_follow_supported_tools() {
    let some = specs(&[ToolType::RunShellCommand, ToolType::Grep]);
    assert_eq!(names(&some), vec!["run_shell_command", "grep"]);
    // Order is the catalogue's, not the request's.
    let reversed = specs(&[ToolType::Grep, ToolType::RunShellCommand]);
    assert_eq!(names(&reversed), vec!["run_shell_command", "grep"]);
    // Tools outside the catalogue are ignored.
    assert!(specs(&[ToolType::SearchCodebase]).is_empty());

    let all = specs(&[]);
    assert_eq!(names(&all), ALL.to_vec());
    let required: [&[&str]; 10] = [
        &["command"],
        &["command_id"],
        &["files"],
        &["summary"],
        &["queries"],
        &["patterns"],
        &["command_id", "input"],
        &["title", "content"],
        &["document_id", "search", "replace"],
        &["document_id"],
    ];
    for (spec, required) in all.iter().zip(required) {
        assert_eq!(spec.parameters["type"], "object", "{}", spec.name);
        assert!(spec.parameters["properties"].is_object(), "{}", spec.name);
        let listed: Vec<&str> = spec.parameters["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|key| key.as_str().unwrap())
            .collect();
        assert_eq!(listed, required.to_vec(), "{}", spec.name);
        for key in required {
            assert!(
                spec.parameters["properties"].get(key).is_some(),
                "{} {key}",
                spec.name
            );
        }
        assert!(!spec.description.is_empty());
    }
}

#[test]
fn descriptions_say_what_the_model_must_know() {
    let all = specs(&[]);
    let description = |name: &str| {
        all.iter()
            .find(|spec| spec.name == name)
            .unwrap()
            .description
            .clone()
    };
    let grep = description("grep");
    assert!(grep.contains("file paths and line numbers only"), "{grep}");
    assert!(grep.contains("read_files"), "{grep}");
    assert!(grep.contains("regular expressions"), "{grep}");
    let shell = description("run_shell_command");
    assert!(shell.contains("two seconds"), "{shell}");
    assert!(shell.contains("command_id"), "{shell}");
    assert!(shell.contains("wait_for_command"), "{shell}");
    let shell_parameters = &all[0].parameters["properties"];
    let risky = shell_parameters["is_risky"]["description"]
        .as_str()
        .unwrap();
    assert!(
        risky.contains("true unless the command only reads state"),
        "{risky}"
    );
    let edit = description("edit_files");
    assert!(edit.contains("whole lines"), "{edit}");
}

#[test]
fn shell_command_defaults_to_risky() {
    let Tool::RunShellCommand(run) = parse("run_shell_command", r#"{"command":"rm -rf x"}"#) else {
        panic!("not run_shell_command")
    };
    assert_eq!(run.command, "rm -rf x");
    assert!(run.is_risky);
    assert!(!run.is_read_only);
    assert!(!run.uses_pager);

    let explicit = r#"{"command":"ls","is_read_only":true,"is_risky":false,"uses_pager":true}"#;
    let Tool::RunShellCommand(run) = parse("run_shell_command", explicit) else {
        panic!("not run_shell_command")
    };
    assert!(run.is_read_only);
    assert!(!run.is_risky);
    assert!(run.uses_pager);
}

#[test]
fn a_missing_tool_call_id_is_generated() {
    let parsed = parse_call(
        &ToolCallRequest {
            id: String::new(),
            name: "run_shell_command".into(),
            arguments: r#"{"command":"ls"}"#.into(),
        },
        &[],
        &McpCatalogue::default(),
    )
    .unwrap();
    assert!(!parsed.tool_call_id.is_empty());
}

#[test]
fn wait_for_command_maps_seconds_and_completion() {
    let Tool::ReadShellCommandOutput(read) =
        parse("wait_for_command", r#"{"command_id":"c","seconds":30}"#)
    else {
        panic!("not read_shell_command_output")
    };
    assert_eq!(read.command_id, "c");
    let Some(Delay::Duration(duration)) = read.delay else {
        panic!("{:?}", read.delay)
    };
    assert_eq!((duration.seconds, duration.nanos), (30, 0));

    let Tool::ReadShellCommandOutput(read) = parse("wait_for_command", r#"{"command_id":"c"}"#)
    else {
        panic!("not read_shell_command_output")
    };
    assert_eq!(read.delay, Some(Delay::OnCompletion(())));

    let clamped = |arguments: &str| match parse("wait_for_command", arguments) {
        Tool::ReadShellCommandOutput(ReadShellCommandOutput {
            delay: Some(Delay::Duration(duration)),
            ..
        }) => duration.seconds,
        other => panic!("{other:?}"),
    };
    assert_eq!(clamped(r#"{"command_id":"c","seconds":500}"#), 120);
    assert_eq!(clamped(r#"{"command_id":"c","seconds":0}"#), 1);
}

#[test]
fn read_files_maps_line_ranges() {
    let arguments = r#"{"files":[
        {"path":"a.rs"},
        {"path":"b.rs","start_line":5,"end_line":10},
        {"path":"c.rs","start_line":7},
        {"path":"d.rs","end_line":3}
    ]}"#;
    let Tool::ReadFiles(read) = parse("read_files", arguments) else {
        panic!("not read_files")
    };
    let range = |start, end| FileContentLineRange { start, end };
    // The terminal reads `start..end` with an exclusive end.
    assert_eq!(
        read.files,
        vec![
            File {
                name: "a.rs".into(),
                line_ranges: vec![],
            },
            File {
                name: "b.rs".into(),
                line_ranges: vec![range(5, 11)],
            },
            File {
                name: "c.rs".into(),
                line_ranges: vec![range(7, u32::MAX)],
            },
            File {
                name: "d.rs".into(),
                line_ranges: vec![range(1, 4)],
            },
        ]
    );
    let error = parse_err(
        "read_files",
        r#"{"files":[{"path":"a","start_line":9,"end_line":3}]}"#,
    );
    assert!(error.contains("end_line"), "{error}");
    assert!(parse_err("read_files", r#"{"files":[]}"#).contains("files"));
}

#[test]
fn edit_files_maps_edits_new_and_deleted_files() {
    let arguments = r#"{
        "summary":"Rename x",
        "edits":[{"path":"a.rs","search":"let x = 1;","replace":"let y = 1;"}],
        "new_files":[{"path":"b.rs","content":"fn b() {}\n"}],
        "deleted_files":["c.rs"]
    }"#;
    let Tool::ApplyFileDiffs(apply) = parse("edit_files", arguments) else {
        panic!("not apply_file_diffs")
    };
    assert_eq!(
        apply,
        ApplyFileDiffs {
            summary: "Rename x".into(),
            diffs: vec![FileDiff {
                file_path: "a.rs".into(),
                search: "let x = 1;".into(),
                replace: "let y = 1;".into(),
            }],
            new_files: vec![NewFile {
                file_path: "b.rs".into(),
                content: "fn b() {}\n".into(),
                allow_overwrite: false,
            }],
            deleted_files: vec![DeleteFile {
                file_path: "c.rs".into(),
            }],
            v4a_updates: vec![],
        }
    );

    let Tool::ApplyFileDiffs(apply) = parse(
        "edit_files",
        r#"{"summary":"Remove","deleted_files":["c.rs"]}"#,
    ) else {
        panic!("not apply_file_diffs")
    };
    assert!(apply.diffs.is_empty() && apply.new_files.is_empty());
}

#[test]
fn grep_and_find_files_default_to_the_current_directory() {
    let Tool::Grep(grep) = parse("grep", r#"{"queries":["fn main"]}"#) else {
        panic!("not grep")
    };
    assert_eq!(
        grep,
        Grep {
            queries: vec!["fn main".into()],
            path: ".".into(),
        }
    );
    let Tool::Grep(grep) = parse("grep", r#"{"queries":["a","b"],"path":"src"}"#) else {
        panic!("not grep")
    };
    assert_eq!(grep.path, "src");
    assert_eq!(grep.queries, vec!["a", "b"]);

    let Tool::FileGlobV2(glob) = parse("find_files", r#"{"patterns":["*.rs"]}"#) else {
        panic!("not file_glob_v2")
    };
    assert_eq!(
        glob,
        FileGlobV2 {
            patterns: vec!["*.rs".into()],
            search_dir: ".".into(),
            ..Default::default()
        }
    );
    let Tool::FileGlobV2(glob) = parse(
        "find_files",
        r#"{"patterns":["*.rs"],"search_dir":"server"}"#,
    ) else {
        panic!("not file_glob_v2")
    };
    assert_eq!(glob.search_dir, "server");

    assert!(parse_err("grep", r#"{"queries":[]}"#).contains("queries"));
    assert!(parse_err("find_files", r#"{"patterns":[]}"#).contains("patterns"));
}

#[test]
fn bad_calls_are_explained() {
    let unknown = parse_err("delete_everything", "{}");
    assert!(unknown.contains("delete_everything"), "{unknown}");
    for name in ALL {
        assert!(unknown.contains(name), "{unknown}");
    }

    let invalid = parse_err("run_shell_command", "{not json");
    assert!(
        invalid.starts_with("Arguments were not valid JSON"),
        "{invalid}"
    );

    let missing = parse_err("run_shell_command", r#"{"is_risky":true}"#);
    assert!(missing.contains("missing field `command`"), "{missing}");
    let blank = parse_err("run_shell_command", r#"{"command":"  "}"#);
    assert!(blank.starts_with("The command is empty"), "{blank}");

    let nothing = parse_err("edit_files", r#"{"summary":"Nothing"}"#);
    assert!(nothing.starts_with("Nothing to do"), "{nothing}");
    let empty = parse_err("edit_files", r#"{"summary":"s","edits":[],"new_files":[]}"#);
    assert!(empty.starts_with("Nothing to do"), "{empty}");

    let unavailable = parse_call(
        &call("read_files", r#"{"files":[{"path":"a"}]}"#),
        &[ToolType::RunShellCommand, ToolType::Grep],
        &McpCatalogue::default(),
    )
    .unwrap_err()
    .message;
    assert!(
        unavailable.contains("not available in this session"),
        "{unavailable}"
    );
    assert!(unavailable.contains("run_shell_command"), "{unavailable}");
    assert!(unavailable.contains("grep"), "{unavailable}");
    assert!(!unavailable.contains("edit_files"), "{unavailable}");
}

#[test]
fn call_name_and_arguments_round_trips() {
    let calls = [
        (
            "run_shell_command",
            r#"{"command":"ls","is_read_only":true,"is_risky":false,"uses_pager":true}"#,
        ),
        ("wait_for_command", r#"{"command_id":"c","seconds":30}"#),
        ("wait_for_command", r#"{"command_id":"c"}"#),
        (
            "read_files",
            r#"{"files":[{"path":"a"},{"path":"b","start_line":2,"end_line":4},{"path":"c","start_line":3}]}"#,
        ),
        (
            "edit_files",
            r#"{"summary":"s","edits":[{"path":"a","search":"x","replace":"y"}],"new_files":[{"path":"b","content":"c"}],"deleted_files":["d"]}"#,
        ),
        ("grep", r#"{"queries":["a.*b"],"path":"src"}"#),
        (
            "find_files",
            r#"{"patterns":["*.rs"],"search_dir":"server"}"#,
        ),
    ];
    for (name, arguments) in calls {
        let first = parse_call(&call(name, arguments), &[], &McpCatalogue::default()).unwrap();
        let (round_name, round_arguments) =
            call_name_and_arguments(&first, &McpCatalogue::default()).unwrap();
        assert_eq!(round_name, name);
        assert_eq!(call_name(&first), Some(name));
        let second = parse_call(
            &call(&round_name, &round_arguments),
            &[],
            &McpCatalogue::default(),
        )
        .unwrap();
        assert_eq!(first, second, "{name} {round_arguments}");
    }

    let other = ToolCall {
        tool_call_id: "K".into(),
        tool: Some(Tool::SearchCodebase(Default::default())),
    };
    assert_eq!(
        call_name_and_arguments(&other, &McpCatalogue::default()),
        None
    );
    assert_eq!(call_name(&other), None);
}

#[test]
fn protocol_names_cover_calls_outside_the_catalogue() {
    let named = |tool| {
        protocol_name(&ToolCall {
            tool_call_id: "K".into(),
            tool,
        })
    };
    assert_eq!(
        named(Some(Tool::SearchCodebase(Default::default()))),
        "search_codebase"
    );
    assert_eq!(
        named(Some(Tool::RunShellCommand(RunShellCommand::default()))),
        "run_shell_command"
    );
    assert_eq!(named(None), "unknown");
}

// ---------------------------------------------------------------------------
// Result rendering
// ---------------------------------------------------------------------------

fn result(payload: HistoryResult) -> message::ToolCallResult {
    message::ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: Some(payload),
    }
}

fn shell(payload: run_shell_command_result::Result) -> String {
    render_result(&result(HistoryResult::RunShellCommand(
        RunShellCommandResult {
            command: "c".into(),
            result: Some(payload),
            ..Default::default()
        },
    )))
}

fn finished(output: &str, exit_code: i32) -> ShellCommandFinished {
    ShellCommandFinished {
        output: output.into(),
        exit_code,
        command_id: "id1".into(),
        ..Default::default()
    }
}

fn snapshot(output: &str) -> LongRunningShellCommandSnapshot {
    LongRunningShellCommandSnapshot {
        output: output.into(),
        command_id: "id7".into(),
        ..Default::default()
    }
}

#[test]
fn finished_command_shows_exit_code_and_output() {
    let text = shell(run_shell_command_result::Result::CommandFinished(finished(
        "hello\n", 0,
    )));
    assert!(text.contains("exit code 0"), "{text}");
    assert!(text.contains("hello\n"), "{text}");
    let failed = shell(run_shell_command_result::Result::CommandFinished(finished(
        "", 2,
    )));
    assert!(failed.contains("exit code 2"), "{failed}");
    assert!(failed.contains("no output"), "{failed}");

    let waited = render_result(&result(HistoryResult::ReadShellCommandOutput(
        ReadShellCommandOutputResult {
            command: "c".into(),
            result: Some(read_shell_command_output_result::Result::CommandFinished(
                finished("done\n", 0),
            )),
        },
    )));
    assert!(waited.contains("exit code 0"), "{waited}");
    assert!(waited.contains("done\n"), "{waited}");
}

#[test]
fn snapshot_result_tells_the_model_how_to_wait() {
    let expected = "Still running (command_id id7). Output so far:\nso far\nCall wait_for_command to wait for it to finish.";
    let text =
        shell(run_shell_command_result::Result::LongRunningCommandSnapshot(snapshot("so far")));
    assert_eq!(text, expected);
    let waited = render_result(&result(HistoryResult::ReadShellCommandOutput(
        ReadShellCommandOutputResult {
            command: "c".into(),
            result: Some(
                read_shell_command_output_result::Result::LongRunningCommandSnapshot(snapshot(
                    "so far",
                )),
            ),
        },
    )));
    assert_eq!(waited, expected);
}

#[test]
fn denied_and_busy_are_explained() {
    let denied = shell(run_shell_command_result::Result::PermissionDenied(
        PermissionDenied {
            reason: Some(permission_denied::Reason::DenylistedCommand(())),
        },
    ));
    assert!(denied.contains("denylist"), "{denied}");
    let busy = shell(run_shell_command_result::Result::TerminalBusy(
        run_shell_command_result::TerminalBusy {
            running_command_id: "id3".into(),
        },
    ));
    assert!(busy.contains("busy"), "{busy}");
    assert!(busy.contains("id3"), "{busy}");

    let not_found = render_result(&result(HistoryResult::ReadShellCommandOutput(
        ReadShellCommandOutputResult {
            command: String::new(),
            result: Some(read_shell_command_output_result::Result::Error(
                Default::default(),
            )),
        },
    )));
    assert!(not_found.contains("command_id"), "{not_found}");
}

fn text_file(path: &str, content: &str, range: Option<(u32, u32)>) -> AnyFileContent {
    AnyFileContent {
        content: Some(any_file_content::Content::TextContent(FileContent {
            file_path: path.into(),
            content: content.into(),
            line_range: range.map(|(start, end)| FileContentLineRange { start, end }),
        })),
    }
}

#[test]
fn read_files_shows_each_file_with_line_numbers_range_and_failures() {
    let text = render_result(&result(HistoryResult::ReadFiles(ReadFilesResult {
        result: Some(read_files_result::Result::AnyFilesSuccess(
            read_files_result::AnyFilesSuccess {
                files: vec![
                    text_file("a.rs", "fn a() {}\n", None),
                    text_file("b.rs", "five\nsix", Some((5, 7))),
                    AnyFileContent {
                        content: Some(any_file_content::Content::BinaryContent(
                            BinaryFileContent {
                                file_path: "c.png".into(),
                                data: vec![0; 12],
                            },
                        )),
                    },
                ],
                failed_reads: vec![read_files_result::FailedRead {
                    path: "d.rs".into(),
                    message: "No such file".into(),
                }],
            },
        )),
    })));
    assert!(text.contains("a.rs\n1|fn a() {}"), "{text}");
    assert!(text.contains("b.rs (lines 5-6)\n5|five\n6|six"), "{text}");
    assert!(text.contains("c.png\n<binary file, 12 bytes>"), "{text}");
    assert!(text.contains("d.rs"), "{text}");
    assert!(text.contains("No such file"), "{text}");

    let error = render_result(&result(HistoryResult::ReadFiles(ReadFilesResult {
        result: Some(read_files_result::Result::Error(read_files_result::Error {
            message: "nothing readable".into(),
        })),
    })));
    assert_eq!(error, "Error: nothing readable");
}

#[test]
fn edit_result_lists_updated_and_deleted_files_and_flags_user_edits() {
    use apply_file_diffs_result::success::{DeletedFile, UpdatedFileContent};
    let updated = |path: &str, was_edited_by_user| UpdatedFileContent {
        file: Some(FileContent {
            file_path: path.into(),
            ..Default::default()
        }),
        was_edited_by_user,
    };
    #[allow(deprecated)]
    let success = apply_file_diffs_result::Success {
        updated_files: vec![],
        updated_files_v2: vec![updated("a.rs", false), updated("b.rs", true)],
        deleted_files: vec![DeletedFile {
            file_path: "c.rs".into(),
        }],
    };
    let text = render_result(&result(HistoryResult::ApplyFileDiffs(
        ApplyFileDiffsResult {
            result: Some(apply_file_diffs_result::Result::Success(success)),
        },
    )));
    assert!(text.contains("a.rs"), "{text}");
    let flagged = text.lines().find(|line| line.contains("b.rs")).unwrap();
    assert!(flagged.contains("user"), "{text}");
    let plain = text.lines().find(|line| line.contains("a.rs")).unwrap();
    assert!(!plain.contains("user"), "{text}");
    assert!(text.contains("Deleted"), "{text}");
    assert!(text.contains("c.rs"), "{text}");

    let error = render_result(&result(HistoryResult::ApplyFileDiffs(
        ApplyFileDiffsResult {
            result: Some(apply_file_diffs_result::Result::Error(
                apply_file_diffs_result::Error {
                    message: "search not found".into(),
                },
            )),
        },
    )));
    assert_eq!(error, "Error: search not found");
}

#[test]
fn grep_result_lists_paths_and_line_numbers() {
    use grep_result::success::grep_file_match::GrepLineMatch;
    use grep_result::success::GrepFileMatch;
    let matched = |path: &str, lines: &[u32]| GrepFileMatch {
        file_path: path.into(),
        matched_lines: lines
            .iter()
            .map(|&line_number| GrepLineMatch { line_number })
            .collect(),
    };
    let text = render_result(&result(HistoryResult::Grep(GrepResult {
        result: Some(grep_result::Result::Success(grep_result::Success {
            matched_files: vec![matched("src/b.rs", &[12, 3]), matched("src/a.rs", &[7])],
        })),
    })));
    assert_eq!(text, "src/a.rs: 7\nsrc/b.rs: 3, 12");

    let empty = render_result(&result(HistoryResult::Grep(GrepResult {
        result: Some(grep_result::Result::Success(Default::default())),
    })));
    assert_eq!(empty, "No matches.");
    let error = render_result(&result(HistoryResult::Grep(GrepResult {
        result: Some(grep_result::Result::Error(grep_result::Error {
            message: "bad regex".into(),
        })),
    })));
    assert_eq!(error, "Error: bad regex");
}

#[test]
fn find_files_result_lists_paths() {
    use file_glob_v2_result::success::FileGlobMatch;
    let text = render_result(&result(HistoryResult::FileGlobV2(FileGlobV2Result {
        result: Some(file_glob_v2_result::Result::Success(
            file_glob_v2_result::Success {
                matched_files: vec![
                    FileGlobMatch {
                        file_path: "/w/b.rs".into(),
                    },
                    FileGlobMatch {
                        file_path: "/w/a.rs".into(),
                    },
                ],
                warnings: String::new(),
            },
        )),
    })));
    assert_eq!(text, "/w/a.rs\n/w/b.rs");

    let empty = render_result(&result(HistoryResult::FileGlobV2(FileGlobV2Result {
        result: Some(file_glob_v2_result::Result::Success(Default::default())),
    })));
    assert_eq!(empty, "No matches.");
    let error = render_result(&result(HistoryResult::FileGlobV2(FileGlobV2Result {
        result: Some(file_glob_v2_result::Result::Error(
            file_glob_v2_result::Error {
                message: "no dir".into(),
            },
        )),
    })));
    assert_eq!(error, "Error: no dir");
}

#[test]
fn cancelled_missing_and_unreadable_results_are_named() {
    assert_eq!(render_result(&result(HistoryResult::Cancel(()))), CANCELLED);
    let missing = message::ToolCallResult {
        tool_call_id: "K".into(),
        context: None,
        result: None,
    };
    assert_eq!(render_result(&missing), "The tool returned no result.");
    assert_eq!(
        render_result(&result(HistoryResult::SearchCodebase(Default::default()))),
        "The search_codebase tool returned a result this server cannot read yet."
    );
}

#[test]
fn long_output_is_cut_in_the_middle() {
    let output: String = (0..100_000)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let text = shell(run_shell_command_result::Result::CommandFinished(finished(
        &output, 0,
    )));
    assert!(text.chars().count() <= 20_000, "{}", text.chars().count());
    let first: String = output.chars().take(9_000).collect();
    let last: String = output.chars().skip(100_000 - 9_000).collect();
    assert!(text.contains(&first));
    assert!(text.ends_with(&last));
    let omitted = text.lines().find(|line| line.starts_with("[... ")).unwrap();
    let count: usize = omitted
        .trim_start_matches("[... ")
        .trim_end_matches(" characters omitted ...]")
        .parse()
        .unwrap();
    assert_eq!(
        text.chars().count() - omitted.chars().count() - 2 + count,
        {
            // Everything that was cut plus everything kept is the full rendering.
            let full_prefix = text.find(&first).unwrap();
            full_prefix + 100_000
        }
    );

    let short = shell(run_shell_command_result::Result::CommandFinished(finished(
        "short", 0,
    )));
    assert!(!short.contains("omitted"));
}

#[test]
fn every_catalogue_entry_has_its_own_schema_and_parser() {
    let minimal = |name: &str| match name {
        "run_shell_command" => r#"{"command":"ls"}"#,
        "wait_for_command" => r#"{"command_id":"c"}"#,
        "read_files" => r#"{"files":[{"path":"a"}]}"#,
        "edit_files" => r#"{"summary":"s","deleted_files":["a"]}"#,
        "grep" => r#"{"queries":["q"]}"#,
        "find_files" => r#"{"patterns":["*"]}"#,
        other => panic!("no minimal arguments for {other}"),
    };
    let mut schemas = Vec::new();
    for (name, tool_type) in CATALOGUE {
        let spec = spec(name);
        assert!(
            !schemas.contains(&spec.parameters),
            "{name} shares a schema"
        );
        schemas.push(spec.parameters);
        let tool = parse(name, minimal(name));
        let parsed_type = match tool {
            Tool::RunShellCommand(_) => ToolType::RunShellCommand,
            Tool::ReadShellCommandOutput(_) => ToolType::ReadShellCommandOutput,
            Tool::ReadFiles(_) => ToolType::ReadFiles,
            Tool::ApplyFileDiffs(_) => ToolType::ApplyFileDiffs,
            Tool::Grep(_) => ToolType::Grep,
            Tool::FileGlobV2(_) => ToolType::FileGlobV2,
            other => panic!("{name} parsed as {other:?}"),
        };
        assert_eq!(parsed_type, tool_type, "{name}");
    }
}

#[test]
fn repair_reasons_name_kinds_and_server_functions_only() {
    let mcp = McpCatalogue::default();
    // The kind comes with the error (`CallError`); `update_todos` outside a
    // todo-showing terminal is refused before parsing (`agent::read_call`,
    // covered by the turn tests).
    let reason = |name: &str, arguments: &str, supported: &[ToolType], todos_ui: bool| {
        let call = call(name, arguments);
        let error = if name == todos::UPDATE_TODOS && todos_ui {
            todos::parse(arguments).unwrap_err()
        } else {
            parse_call(&call, supported, &mcp).unwrap_err()
        };
        (error.kind.as_str(), repair_tool(&call))
    };
    let all: &[ToolType] = &[];
    assert_eq!(reason("grep", "{not json", all, true), ("bad_json", "grep"));
    assert_eq!(
        reason("grep", r#"{}"#, all, true),
        ("missing_field", "grep")
    );
    assert_eq!(
        reason("grep", r#"{"queries": []}"#, all, true),
        ("missing_field", "grep")
    );
    assert_eq!(
        reason("grep", r#"{"queries": "x"}"#, all, true),
        ("bad_value", "grep")
    );
    assert_eq!(
        reason("nope", "{}", all, true),
        ("unknown_function", "unknown")
    );
    assert_eq!(
        reason("mcp__a__b", "{}", all, true),
        ("unknown_function", "mcp")
    );
    assert_eq!(
        reason(
            "grep",
            r#"{"queries": ["x"]}"#,
            &[ToolType::ReadFiles],
            true
        ),
        ("not_offered", "grep")
    );
    assert_eq!(
        reason("update_todos", "{}", all, true),
        ("missing_field", "update_todos")
    );
    assert_eq!(
        reason("update_todos", r#"{"todos": [{"title": " "}]}"#, all, true),
        ("missing_field", "update_todos")
    );
    assert_eq!(
        reason(
            "ask_user",
            r#"{"questions": [{"question": "q", "options": ["a", ""]}]}"#,
            &[ToolType::AskUserQuestion],
            true
        ),
        ("missing_field", "ask_user")
    );
    assert_eq!(
        reason(
            "create_plan",
            &format!(r#"{{"title": "{}", "content": "c"}}"#, "t".repeat(500)),
            all,
            true
        ),
        ("too_large", "create_plan")
    );
    let many: Vec<String> = (0..60)
        .map(|i| format!(r#"{{"title": "t{i}", "status": "pending"}}"#))
        .collect();
    assert_eq!(
        reason(
            "update_todos",
            &format!(r#"{{"todos": [{}]}}"#, many.join(",")),
            all,
            true
        ),
        ("too_large", "update_todos")
    );
    let input = "y".repeat(2000);
    assert_eq!(
        reason(
            "send_input_to_command",
            &format!(r#"{{"command_id": "c", "input": "{input}"}}"#),
            all,
            true
        ),
        ("too_large", "send_input_to_command")
    );
}

#[test]
fn every_protocol_tool_type_is_offered_or_listed_as_not_offered() {
    // The proto's values run from 0 to 35 with gaps; a newer proto adds
    // values above them, so a margin is checked too.
    let mut seen = 0;
    for value in 0..256 {
        let Ok(tool_type) = ToolType::try_from(value) else {
            continue;
        };
        seen += 1;
        let offered = all_tools().any(|(_, offered)| offered == tool_type)
            || MCP_TOOL_TYPES.contains(&tool_type);
        let listed = NOT_OFFERED
            .iter()
            .filter(|(listed, _)| *listed == tool_type)
            .count();
        assert!(
            offered ^ (listed == 1),
            "{} is {} and listed as not offered {listed} times",
            tool_type.as_str_name(),
            if offered { "offered" } else { "not offered" },
        );
    }
    assert_eq!(
        seen,
        CATALOGUE.len() + extra::EXTRAS.len() + MCP_TOOL_TYPES.len() + NOT_OFFERED.len()
    );
}

/// The guide's "smallest practical window" rests on this size: every
/// built-in tool, `ask_user_question` and `update_todos`, as sent.
#[test]
fn the_largest_built_in_tool_set_takes_about_3_500_tokens() {
    let mut all = specs(&[]);
    all.extend(specs(&[ToolType::AskUserQuestion]));
    all.push(super::todos::spec());
    let tokens = crate::agent::budget::spec_tokens(&all);
    assert!((3_000..=3_700).contains(&tokens), "{tokens}");
}
