use super::*;
use warp_multi_agent_api::input_context::{Directory, Git, OperatingSystem, ProjectRules, Shell};
use warp_multi_agent_api::FileContent;

/// The part of the system message after the prompt.
fn environment(context: &InputContext) -> String {
    let message = system_message(None, Some(context), None);
    let start = message.find("## Environment").expect("environment section");
    message[start..].to_owned()
}

#[test]
fn environment_lists_present_fields_only() {
    let context = InputContext {
        directory: Some(Directory {
            pwd: "/home/me/project".into(),
            home: "/home/me".into(),
            ..Default::default()
        }),
        operating_system: Some(OperatingSystem {
            platform: "Linux".into(),
            distribution: "Arch Linux".into(),
        }),
        shell: Some(Shell {
            name: "zsh".into(),
            version: "5.9".into(),
        }),
        current_time: Some(prost_types::Timestamp {
            seconds: 1_798_000_000,
            nanos: 0,
        }),
        git: Some(Git {
            head: "abc1234".into(),
            branch: "main".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let text = environment(&context);
    for expected in [
        "Working directory: /home/me/project",
        "Home directory: /home/me",
        "Operating system: Linux (Arch Linux)",
        "Shell: zsh 5.9",
        "Current time: 2026-12-23T",
        "Git branch: main",
        "Git head: abc1234",
    ] {
        assert!(text.contains(expected), "{expected:?} missing from\n{text}");
    }

    let partial = InputContext {
        directory: Some(Directory {
            pwd: "/srv".into(),
            ..Default::default()
        }),
        shell: Some(Shell {
            name: "bash".into(),
            version: String::new(),
        }),
        operating_system: Some(OperatingSystem {
            platform: "Linux".into(),
            distribution: String::new(),
        }),
        ..Default::default()
    };
    let text = environment(&partial);
    assert!(text.contains("Working directory: /srv"), "{text}");
    assert!(text.contains("Shell: bash\n"), "{text}");
    assert!(text.contains("Operating system: Linux\n"), "{text}");
    for absent in ["Home directory", "Current time", "Git", "Rules from"] {
        assert!(!text.contains(absent), "{absent:?} present in\n{text}");
    }

    let without = system_message(None, None, None);
    assert!(!without.contains("## Environment"), "{without}");
    assert_eq!(without.trim_end(), DEFAULT_PROMPT.trim_end());
}

#[test]
fn project_rules_are_included() {
    let context = InputContext {
        project_rules: vec![ProjectRules {
            root_path: "/repo".into(),
            active_rule_files: vec![
                FileContent {
                    file_path: "/repo/AGENTS.md".into(),
                    content: "Run the tests with make test.".into(),
                    ..Default::default()
                },
                FileContent {
                    file_path: "/repo/sub/WARP.md".into(),
                    content: "Use tabs.".into(),
                    ..Default::default()
                },
            ],
            additional_rule_file_paths: vec!["/repo/other/AGENTS.md".into()],
        }],
        ..Default::default()
    };
    let text = environment(&context);
    let first = text
        .find("### Rules from /repo/AGENTS.md\n\nRun the tests with make test.")
        .unwrap_or_else(|| panic!("first rule file missing from\n{text}"));
    let second = text
        .find("### Rules from /repo/sub/WARP.md\n\nUse tabs.")
        .unwrap_or_else(|| panic!("second rule file missing from\n{text}"));
    assert!(first < second);
    assert!(!text.contains("/repo/other/AGENTS.md"), "{text}");
}

#[test]
fn prompt_file_overrides_the_embedded_default() {
    let dir = std::env::temp_dir().join(format!("warp-local-prompts-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    // Without the file, the embedded default is used.
    assert!(system_message(Some(&dir), None, None).starts_with(DEFAULT_PROMPT.trim_end()));

    std::fs::write(dir.join("system.md"), "Custom prompt.\n").unwrap();
    let context = InputContext {
        directory: Some(Directory {
            pwd: "/x".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let message = system_message(Some(&dir), Some(&context), None);
    assert!(message.starts_with("Custom prompt.\n"), "{message}");
    assert!(!message.contains("## How to work"), "{message}");
    assert!(message.contains("Working directory: /x"), "{message}");

    // Edits apply to the next request without a restart.
    std::fs::write(dir.join("system.md"), "Edited prompt.").unwrap();
    assert!(system_message(Some(&dir), None, None).starts_with("Edited prompt."));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn default_prompt_mentions_every_tool_name() {
    for name in [
        "run_shell_command",
        "wait_for_command",
        "read_files",
        "edit_files",
        "grep",
        "find_files",
        "send_input_to_command",
    ] {
        assert!(
            DEFAULT_PROMPT.contains(&format!("`{name}`")),
            "{name} missing from the default prompt"
        );
    }
    // Compact: Task 10 grew it by a few lines of real-model tuning, and
    // keeps it within 4 000 characters (the tiny-model rules test in
    // tests/turn.rs needs room beside it).
    assert!(DEFAULT_PROMPT.lines().count() <= 66);
    assert!(DEFAULT_PROMPT.chars().count() <= 4_000);
}
