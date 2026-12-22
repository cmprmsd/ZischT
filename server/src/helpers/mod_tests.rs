use super::*;

#[test]
fn answers_are_unwrapped_from_fences_and_quotes() {
    assert_eq!(unwrap_answer("```bash\nls -la\n```"), "ls -la");
    assert_eq!(unwrap_answer("```\nls\n"), "ls");
    assert_eq!(unwrap_answer("  \"git status\" "), "git status");
    assert_eq!(unwrap_answer("'a' 'b'"), "'a' 'b'");
    assert_eq!(
        unwrap_answer("`cargo build` failed"),
        "`cargo build` failed"
    );
    assert_eq!(unwrap_answer("\u{201c}Fix it\u{201d}"), "Fix it");
}

#[test]
fn a_command_is_one_short_line() {
    assert_eq!(command("$ ls").as_deref(), Some("ls"));
    assert_eq!(command("none"), None);
    assert_eq!(command("NONE."), None);
    assert_eq!(command("ls\nrm"), None);
    assert_eq!(command("ls\u{2028}rm"), None);
    assert_eq!(
        command(&"x".repeat(COMMAND_CHARS)).map(|c| c.len()),
        Some(COMMAND_CHARS)
    );
    assert_eq!(command(&"x".repeat(COMMAND_CHARS + 1)), None);
    assert_eq!(command("{\"a\":1}"), None);
}

#[test]
fn a_title_is_its_first_line_without_decoration() {
    assert_eq!(
        title_line("## Title: \"Build fix\".\nmore", 60).as_deref(),
        Some("Build fix")
    );
    assert_eq!(
        title_line("\n\n  Rust question  ", 60).as_deref(),
        Some("Rust question")
    );
    assert_eq!(title_line(&"a".repeat(61), 60), None);
    assert_eq!(title_line("   ", 60), None);
}

#[test]
fn material_is_cut_with_a_marker() {
    assert_eq!(tail("abcdef", 10), "abcdef");
    assert_eq!(tail("abcdef", 2), "[truncated] 4 characters left out\nef");
    assert_eq!(head("abcdef", 2), "ab\n[truncated] 4 characters left out");
    assert_eq!(one_line("a\nb\tc", 10), "a b c");
    assert_eq!(one_line("abcdef", 3), "abc");
    let fenced = data("Label.", "x ``` y");
    assert!(fenced.starts_with("Label. Everything between the fence lines"));
    assert!(fenced.contains("\n````\nx ``` y\n````"), "{fenced}");
}

#[test]
fn json_is_found_in_the_answer() {
    assert_eq!(
        json_answer("```json\n[1]\n```"),
        Some(serde_json::json!([1]))
    );
    assert_eq!(
        json_answer("Here you go: [{\"a\": 1}] Enjoy."),
        Some(serde_json::json!([{"a": 1}]))
    );
    assert_eq!(json_answer("no json"), None);
}

#[test]
fn hidden_format_characters_are_recognised_and_ordinary_text_is_not() {
    for c in [
        '\u{00AD}',
        '\u{061C}',
        '\u{180E}',
        '\u{200B}',
        '\u{200F}',
        '\u{2028}',
        '\u{2029}',
        '\u{202A}',
        '\u{202E}',
        '\u{2060}',
        '\u{2066}',
        '\u{2069}',
        '\u{206F}',
        '\u{FEFF}',
        '\u{FFF9}',
        '\u{E0000}',
        '\u{E007F}',
        '\u{034F}',
        '\u{115F}',
        '\u{1160}',
        '\u{3164}',
        '\u{17B4}',
        '\u{17B5}',
        '\u{FE00}',
        '\u{FE0F}',
        '\u{FFA0}',
    ] {
        assert!(is_hidden_format(c), "U+{:04X}", c as u32);
    }
    for c in [
        'a',
        'é',
        ' ',
        '-',
        '\u{2010}',
        '\u{2030}',
        '\u{20AC}',
        '\u{1F600}',
        '\u{E0080}',
        'ש',
        '\u{034E}',
        '\u{1161}',
        '\u{17B6}',
        '\u{FE10}',
        '\u{FFA1}',
        '\u{3165}',
        '\u{115E}',
    ] {
        assert!(!is_hidden_format(c), "U+{:04X}", c as u32);
    }
    assert_eq!(command("ls \u{202E}-la"), None);
    assert_eq!(
        title_line("Fix\u{200B} the build", 60).as_deref(),
        Some("Fix the build")
    );
}

#[test]
fn the_shells_bootstrap_scripts_are_not_user_commands() {
    // The start of fish.sh's body, as pasted (`begin` ... `end`).
    let fish = "begin\nfunction warp_original_fish_should_add_to_history\nend\nend";
    assert!(not_a_user_command(fish));
    assert!(not_a_user_command("  \n"));
    assert!(!not_a_user_command("fish -c 'echo hi'"));
}
