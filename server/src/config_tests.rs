use super::*;

const MINIMAL: &str = r#"
default_model = "melious/glm-5.3"
[[providers]]
name = "melious"
base_url = "https://api.melious.ai/v1"
[[providers.models]]
id = "glm-5.3"
"#;

fn with_top(extra: &str) -> String {
    format!("{extra}\n{MINIMAL}")
}

#[test]
fn minimal_config_gets_defaults() {
    let config = Config::from_toml(MINIMAL).unwrap();
    assert_eq!(config.listen, "127.0.0.1:8787".parse().unwrap());
    assert_eq!(config.token, None);
    let provider = &config.providers[0];
    assert_eq!(provider.kind, ProviderKind::OpenAi);
    assert_eq!(provider.models[0].context_window, 128000);
    assert!(!provider.models[0].vision);
}

#[test]
fn non_loopback_listen_requires_a_token() {
    let err = Config::from_toml(&with_top(r#"listen = "0.0.0.0:8787""#)).unwrap_err();
    assert!(matches!(err, ConfigError::TokenRequired));
    Config::from_toml(&with_top("listen = \"0.0.0.0:8787\"\ntoken = \"x\"")).unwrap();
    Config::from_toml(&with_top(r#"listen = "[::1]:8787""#)).unwrap();
}

#[test]
fn an_empty_token_counts_as_missing() {
    let err = Config::from_toml(&with_top("listen = \"0.0.0.0:8787\"\ntoken = \"\"")).unwrap_err();
    assert!(matches!(err, ConfigError::TokenRequired));
}

#[test]
fn a_token_must_be_visible_ascii_without_surrounding_space() {
    for token in [
        "  ",
        " s3cr",
        "s3cr ",
        "s3cr\\t",
        "s3 cr",
        "s3cör",
        "s3cr\\u0007",
    ] {
        let text = with_top(&format!("token = \"{token}\""));
        let err = Config::from_toml(&text).map(|_| ()).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)), "{token:?}: {err}");
        // The message names the problem, not the token.
        assert!(err.to_string().contains("token"), "{err}");
        assert!(!err.to_string().contains("s3c"), "{err}");
    }
    let config = Config::from_toml(&with_top("token = \"Abc-123_~!\"")).unwrap();
    assert_eq!(config.token.as_deref(), Some("Abc-123_~!"));
}

#[test]
fn blank_api_key_settings_are_rejected() {
    for line in [
        "api_key = \"\"",
        "api_key = \"  \"",
        "api_key_env = \"\"",
        "api_key_env = \" \"",
    ] {
        let text = MINIMAL.replace(
            "[[providers.models]]",
            &format!("{line}\n[[providers.models]]"),
        );
        let err = Config::from_toml(&text).map(|_| ()).unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)), "{line}: {err}");
    }
}

#[test]
fn a_key_from_the_environment_is_trimmed_and_an_empty_one_is_missing() {
    let var = "ZISCHT_SERVER_TEST_PADDED_KEY";
    let text = MINIMAL.replace(
        "[[providers.models]]",
        &format!("api_key_env = \"{var}\"\n[[providers.models]]"),
    );
    let config = Config::from_toml(&text).unwrap();
    std::env::set_var(var, "  key-1\n");
    assert_eq!(
        config.providers[0].resolved_api_key().unwrap().as_deref(),
        Some("key-1")
    );
    std::env::set_var(var, " \n");
    let err = config.providers[0].resolved_api_key().unwrap_err();
    assert!(matches!(err, ConfigError::MissingEnv(_)), "{err}");
}

#[test]
fn a_parse_error_names_line_and_column_but_not_the_text() {
    let text = format!("{MINIMAL}api_key = \"sk-very-secret-123\n");
    let shown = Config::from_toml(&text)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(!shown.contains("sk-very-secret"), "{shown}");
    assert!(shown.contains("line 8"), "{shown}");
    assert!(shown.contains("column"), "{shown}");
    // A value of the wrong type is not quoted either.
    let text = MINIMAL.replace(
        "id = \"glm-5.3\"",
        "id = \"glm-5.3\"\ncontext_window = \"sk-very-secret-456\"",
    );
    let shown = Config::from_toml(&text)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(!shown.contains("sk-very-secret"), "{shown}");
    assert!(shown.contains("line 8"), "{shown}");
    assert!(shown.contains("expected u32"), "{shown}");
}

#[test]
fn the_idle_limit_defaults_to_120_seconds_and_is_at_least_5() {
    let config = Config::from_toml(MINIMAL).unwrap();
    assert_eq!(
        config.providers[0].idle_timeout,
        std::time::Duration::from_secs(120)
    );
    let with = |secs: &str| {
        MINIMAL.replace(
            "[[providers.models]]",
            &format!("idle_timeout_secs = {secs}\n[[providers.models]]"),
        )
    };
    let config = Config::from_toml(&with("600")).unwrap();
    assert_eq!(
        config.providers[0].idle_timeout,
        std::time::Duration::from_secs(600)
    );
    Config::from_toml(&with("5")).unwrap();
    let err = Config::from_toml(&with("4")).map(|_| ()).unwrap_err();
    assert!(err.to_string().contains("idle_timeout_secs"), "{err}");
}

#[test]
fn default_model_must_exist() {
    let text = MINIMAL.replace("melious/glm-5.3", "melious/nope");
    assert!(matches!(
        Config::from_toml(&text).unwrap_err(),
        ConfigError::UnknownDefaultModel(_)
    ));
}

#[test]
fn duplicate_ids_are_rejected() {
    let two_providers = format!(
        "{MINIMAL}\n[[providers]]\nname = \"melious\"\nbase_url = \"http://x\"\n[[providers.models]]\nid = \"m\"\n"
    );
    assert!(matches!(
        Config::from_toml(&two_providers).unwrap_err(),
        ConfigError::Duplicate(_)
    ));
    let two_models = format!("{MINIMAL}\n[[providers.models]]\nid = \"glm-5.3\"\n");
    assert!(matches!(
        Config::from_toml(&two_models).unwrap_err(),
        ConfigError::Duplicate(_)
    ));
}

#[test]
fn names_must_not_contain_a_slash_in_the_provider() {
    let bad = MINIMAL.replace("name = \"melious\"", "name = \"a/b\"");
    assert!(Config::from_toml(&bad).is_err());

    let text = r#"
default_model = "a/org/model"
[[providers]]
name = "a"
base_url = "http://x"
[[providers.models]]
id = "org/model"
"#;
    let config = Config::from_toml(text).unwrap();
    let (provider, model) = config.resolve_model("a/org/model");
    assert_eq!(
        (provider.name.as_str(), model.id.as_str()),
        ("a", "org/model")
    );
}

#[test]
fn no_providers_is_an_error() {
    assert!(Config::from_toml("default_model = \"a/b\"").is_err());
}

#[test]
fn base_url_must_be_http_or_https() {
    let bad = MINIMAL.replace("https://api.melious.ai/v1", "ftp://x");
    assert!(Config::from_toml(&bad).is_err());
    let missing = MINIMAL.replace("base_url = \"https://api.melious.ai/v1\"\n", "");
    assert!(Config::from_toml(&missing).is_err());
    // Scripted providers make no HTTP calls, so they need no base_url.
    let scripted = MINIMAL.replace(
        "base_url = \"https://api.melious.ai/v1\"\n",
        "kind = \"scripted\"\n",
    );
    let config = Config::from_toml(&scripted).unwrap();
    assert_eq!(config.providers[0].kind, ProviderKind::Scripted);
    assert_eq!(config.providers[0].base_url, "");
}

#[test]
fn resolve_model_falls_back_to_default() {
    let text = format!("{MINIMAL}\n[[providers.models]]\nid = \"other\"\n");
    let config = Config::from_toml(&text).unwrap();
    for wire in ["auto", "", "cli-agent-auto", "unknown/x"] {
        let (provider, model) = config.resolve_model(wire);
        assert_eq!(
            (provider.name.as_str(), model.id.as_str()),
            ("melious", "glm-5.3"),
            "{wire}"
        );
    }
    let (_, model) = config.resolve_model("melious/other");
    assert_eq!(model.id, "other");
}

#[test]
fn api_key_and_api_key_env_together_are_rejected() {
    let both = MINIMAL.replace(
        "[[providers.models]]",
        "api_key = \"k\"\napi_key_env = \"E\"\n[[providers.models]]",
    );
    assert!(Config::from_toml(&both).is_err());
}

#[test]
fn unset_api_key_env_is_an_error_at_resolution_not_load() {
    let var = "ZISCHT_SERVER_TEST_UNSET_KEY";
    let text = MINIMAL.replace(
        "[[providers.models]]",
        &format!("api_key_env = \"{var}\"\n[[providers.models]]"),
    );
    let config = Config::from_toml(&text).unwrap();
    let err = config.providers[0].resolved_api_key().unwrap_err();
    assert!(err.to_string().contains(var), "{err}");
}

#[test]
fn literal_api_key_resolves_and_none_is_none() {
    let text = MINIMAL.replace(
        "[[providers.models]]",
        "api_key = \"k\"\n[[providers.models]]",
    );
    let config = Config::from_toml(&text).unwrap();
    assert_eq!(
        config.providers[0].resolved_api_key().unwrap().as_deref(),
        Some("k")
    );
    let config = Config::from_toml(MINIMAL).unwrap();
    assert_eq!(config.providers[0].resolved_api_key().unwrap(), None);
}

#[test]
fn debug_output_hides_secrets() {
    let text = MINIMAL.replace(
        "[[providers.models]]",
        "api_key = \"sk-very-secret\"\n[[providers.models]]",
    );
    let config = Config::from_toml(&format!("token = \"tok-very-secret\"\n{text}")).unwrap();
    let shown = format!("{config:?}");
    assert!(!shown.contains("tok-very-secret"));
    assert!(!shown.contains("sk-very-secret"));
}

#[test]
fn example_config_parses() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let config = Config::load(&path).unwrap();
    assert_eq!(config.providers.len(), 1);
    assert_eq!(config.model_ids().len(), 2);
}

/// The example with every commented-out setting ("# name = value") and
/// section header ("# [name]") uncommented.
fn example_with_every_setting() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let text = std::fs::read_to_string(path).unwrap();
    text.lines()
        .map(|line| match line.strip_prefix("# ") {
            Some(rest)
                if rest.starts_with('[')
                    || rest.split_once(" = ").is_some_and(|(name, _)| {
                        !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                    }) =>
            {
                rest
            }
            _ => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn every_setting_of_the_example_is_one_the_loader_takes() {
    // Unknown settings are refused (deny_unknown_fields), so this fails when
    // the example names a setting the server no longer has.
    let config = Config::from_toml(&example_with_every_setting()).unwrap();
    assert_eq!(config.providers.len(), 3);
    let claude = &config.providers[2];
    assert_eq!(claude.kind, ProviderKind::ClaudeCode);
    assert_eq!((claude.env.len(), claude.max_processes), (1, 4));
    assert_eq!(
        claude.config_dir.as_deref(),
        Some(Path::new("/home/me/.local/state/zischt-server/claude"))
    );
    assert_eq!(config.token.as_deref(), Some("change-me"));
    assert!(config.prompts_dir.is_some());
    assert!(config.drive.database.is_some());
    assert!(config.agent.auto_compact);
    assert_eq!(
        config.helpers,
        HelpersConfig {
            model: Some("melious/model-two".into()),
            ..HelpersConfig::default()
        }
    );
    // The defaults the example states are the loader's.
    let plain = Config::from_toml(MINIMAL).unwrap();
    assert_eq!(plain.helpers, HelpersConfig::default());
    assert!(plain.helpers.enabled && !plain.helpers.automatic && !plain.helpers.pr_text);
    assert_eq!(plain.listen.to_string(), "127.0.0.1:8787");
    let model = &plain.providers[0].models[0];
    assert_eq!(model.context_window, 128_000);
    assert!(!model.vision);
    assert_eq!(model.max_tokens_field, MaxTokensField::MaxTokens);
    assert_eq!(plain.providers[0].idle_timeout, Duration::from_secs(120));
}

/// The settings a section of the config takes, as serde names them when it
/// refuses an unknown one (every config struct denies unknown fields), so
/// a setting added to a struct is found here without a list to update.
fn settings_of(document: &str) -> Vec<String> {
    let error = match toml::from_str::<RawConfig>(document) {
        Ok(_) => panic!("an unknown setting was accepted:\n{document}"),
        Err(error) => error.to_string(),
    };
    // "unknown field `x`, expected `a`", "… expected `a` or `b`" or
    // "… expected one of `a`, `b`, `c`".
    let expected = error
        .split("`, expected ")
        .nth(1)
        .unwrap_or_else(|| panic!("no field list in: {error}"));
    let expected = expected.lines().next().unwrap_or("");
    expected
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_example_names_every_setting() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let text = std::fs::read_to_string(path).unwrap();
    const UNKNOWN: &str = "not_a_setting_of_zischt = 1";
    let sections = [
        format!("{UNKNOWN}\n{MINIMAL}"),
        format!("{MINIMAL}\n[drive]\n{UNKNOWN}\n"),
        format!("{MINIMAL}\n[agent]\n{UNKNOWN}\n"),
        format!("{MINIMAL}\n[helpers]\n{UNKNOWN}\n"),
        format!("default_model = \"a/b\"\n[[providers]]\nname = \"a\"\n{UNKNOWN}\n"),
        format!("{MINIMAL}{UNKNOWN}\n"),
        format!("{MINIMAL}[providers.models.price]\n{UNKNOWN}\n"),
        format!("{MINIMAL}[providers.models.price_long]\n{UNKNOWN}\n"),
    ];
    let tables = [
        "drive",
        "agent",
        "helpers",
        "providers",
        "models",
        "price",
        "price_long",
    ];
    let mut names: Vec<String> = sections
        .iter()
        .flat_map(|document| settings_of(document))
        .collect();
    names.retain(|name| !tables.contains(&name.as_str()));
    names.sort();
    names.dedup();
    // Fewer would mean the field lists were not read.
    assert!(names.len() >= 28, "{names:?}");
    for name in &names {
        assert!(
            text.contains(&format!("{name} = ")),
            "{name} is not in the example"
        );
    }
}

#[test]
fn drive_database_defaults_to_the_state_directory() {
    let drive = DriveConfig::default();
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| std::ffi::OsString::from(v))
        }
    };
    assert_eq!(
        drive.resolved_database_with(env(&[
            ("STATE_DIRECTORY", "/var/lib/x"),
            ("XDG_STATE_HOME", "/s"),
            ("HOME", "/h")
        ])),
        PathBuf::from("/var/lib/x/drive.sqlite")
    );
    assert_eq!(
        drive.resolved_database_with(env(&[("XDG_STATE_HOME", "/s"), ("HOME", "/h")])),
        PathBuf::from("/s/zischt-server/drive.sqlite")
    );
    assert_eq!(
        drive.resolved_database_with(env(&[("HOME", "/h")])),
        PathBuf::from("/h/.local/state/zischt-server/drive.sqlite")
    );
    let config = Config::from_toml(MINIMAL).unwrap();
    assert_eq!(config.drive, DriveConfig::default());
}

#[test]
fn drive_database_can_be_set() {
    let config = Config::from_toml(&format!(
        "{MINIMAL}\n[drive]\ndatabase = \"/data/d.sqlite\"\n"
    ))
    .unwrap();
    assert_eq!(
        config.drive.resolved_database(),
        PathBuf::from("/data/d.sqlite")
    );
    let err = Config::from_toml(&format!("{MINIMAL}\n[drive]\nbogus = 1\n"))
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(err, ConfigError::Parse(_)), "{err}");
}

#[test]
fn auto_compaction_is_on_unless_the_agent_section_turns_it_off() {
    assert!(Config::from_toml(MINIMAL).unwrap().agent.auto_compact);
    let off = format!("{MINIMAL}\n[agent]\nauto_compact = false\n");
    assert!(!Config::from_toml(&off).unwrap().agent.auto_compact);
    let empty = format!("{MINIMAL}\n[agent]\n");
    assert!(Config::from_toml(&empty).unwrap().agent.auto_compact);
    let unknown = format!("{MINIMAL}\n[agent]\nauto_compact_typo = true\n");
    assert!(Config::from_toml(&unknown).is_err());
}

#[test]
fn helpers_are_on_with_the_default_model_unless_configured() {
    let config = Config::from_toml(MINIMAL).unwrap();
    assert!(config.helpers.enabled);
    assert_eq!(config.helpers.model, None);
    let (provider, model) = config.helper_model();
    assert_eq!(
        (provider.name.as_str(), model.id.as_str()),
        ("melious", "glm-5.3")
    );

    assert!(!config.helpers.automatic && !config.helpers.pr_text);
    let on = format!("{MINIMAL}\n[helpers]\nautomatic = true\npr_text = true\n");
    let on = Config::from_toml(&on).unwrap();
    assert!(on.helpers.automatic && on.helpers.pr_text);

    let off = format!("{MINIMAL}\n[helpers]\nenabled = false\n");
    assert!(!Config::from_toml(&off).unwrap().helpers.enabled);

    let two = format!(
        "{MINIMAL}[[providers.models]]\nid = \"small\"\n[helpers]\nmodel = \"melious/small\"\n"
    );
    let config = Config::from_toml(&two).unwrap();
    assert_eq!(config.helper_model().1.id, "small");

    let unknown = format!("{MINIMAL}\n[helpers]\nmodel = \"melious/nope\"\n");
    assert!(matches!(
        Config::from_toml(&unknown),
        Err(ConfigError::Invalid(_))
    ));
    let typo = format!("{MINIMAL}\n[helpers]\nenable = false\n");
    assert!(matches!(
        Config::from_toml(&typo),
        Err(ConfigError::Parse(_))
    ));
}

#[test]
fn idle_timeout_above_an_hour_is_a_config_error() {
    let with = |secs: &str| {
        MINIMAL.replace(
            "[[providers.models]]",
            &format!("idle_timeout_secs = {secs}\n[[providers.models]]"),
        )
    };
    Config::from_toml(&with("3600")).unwrap();
    let err = Config::from_toml(&with("3601")).map(|_| ()).unwrap_err();
    assert!(err.to_string().contains("idle_timeout_secs"), "{err}");
    assert!(err.to_string().contains("3600"), "{err}");
}

#[test]
fn max_tokens_field_is_one_of_two_names() {
    let with = |line: &str| format!("{MINIMAL}{line}\n");
    Config::from_toml(&with("max_tokens_field = \"max_tokens\"")).unwrap();
    Config::from_toml(&with("max_tokens_field = \"max_completion_tokens\"")).unwrap();
    Config::from_toml(MINIMAL).unwrap();
    assert!(Config::from_toml(&with("max_tokens_field = \"max_output_tokens\"")).is_err());
}

#[test]
fn a_context_window_below_the_minimum_is_a_startup_error_naming_the_model() {
    let with = |window: u32| {
        MINIMAL.replace(
            "id = \"glm-5.3\"",
            &format!("id = \"glm-5.3\"\ncontext_window = {window}"),
        )
    };
    let error = Config::from_toml(&with(2_047))
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(error.contains("\"glm-5.3\""), "{error}");
    assert!(
        error.contains("context_window must be at least 2048"),
        "{error}"
    );
    let config = Config::from_toml(&with(2_048)).unwrap();
    assert_eq!(config.providers[0].models[0].context_window, 2_048);
}

const CLAUDE: &str = r#"
default_model = "cc/sonnet"
[[providers]]
name = "cc"
kind = "claude-code"
[[providers.models]]
id = "sonnet"
"#;

/// `CLAUDE` with `lines` added to the provider table.
fn claude_with(lines: &str) -> String {
    CLAUDE.replace(
        "[[providers.models]]",
        &format!("{lines}\n[[providers.models]]"),
    )
}

#[test]
fn a_claude_code_provider_gets_its_defaults() {
    let config = Config::from_toml(CLAUDE).unwrap();
    let provider = &config.providers[0];
    assert_eq!(provider.kind, ProviderKind::ClaudeCode);
    assert_eq!(provider.command, "claude");
    assert!(provider.env.is_empty());
    assert_eq!(provider.max_processes, 4);
    assert_eq!(provider.config_dir, None);
    assert_eq!(provider.session_idle, Duration::from_secs(600));
    assert_eq!(provider.idle_timeout, Duration::from_secs(120));
    assert_eq!(provider.base_url, "");
}

#[test]
fn a_claude_code_provider_takes_command_env_and_max_processes() {
    let text = claude_with(
        "command = \"/usr/bin/claude\"\nenv = [\"CLAUDE_CODE_OAUTH_TOKEN\", \"HTTPS_PROXY\"]\n\
         max_processes = 32\nidle_timeout_secs = 600\n\
         config_dir = \"/home/me/.local/state/zischt-server/claude\"",
    );
    let config = Config::from_toml(&text).unwrap();
    let provider = &config.providers[0];
    assert_eq!(provider.command, "/usr/bin/claude");
    assert_eq!(provider.env, vec!["CLAUDE_CODE_OAUTH_TOKEN", "HTTPS_PROXY"]);
    assert_eq!(provider.max_processes, 32);
    assert_eq!(provider.idle_timeout, Duration::from_secs(600));
    assert_eq!(
        provider.config_dir.as_deref(),
        Some(Path::new("/home/me/.local/state/zischt-server/claude"))
    );
    let text = CLAUDE.replace(
        "id = \"sonnet\"",
        "id = \"sonnet\"\nvision = true\ncontext_window = 150000",
    );
    let model = &Config::from_toml(&text).unwrap().providers[0].models[0];
    assert!(model.vision);
    assert_eq!(model.context_window, 150_000);
}

#[test]
fn settings_of_an_http_provider_are_errors_for_claude_code() {
    for (line, setting) in [
        ("base_url = \"https://api.example/v1\"", "base_url"),
        ("api_key = \"sk-not-shown-123\"", "api_key"),
        ("api_key_env = \"SOME_KEY\"", "api_key_env"),
    ] {
        let err = Config::from_toml(&claude_with(line))
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(setting) && err.contains("claude-code"),
            "{line}: {err}"
        );
        assert!(!err.contains("sk-not-shown"), "{err}");
    }
    let text = CLAUDE.replace(
        "id = \"sonnet\"",
        "id = \"sonnet\"\nmax_tokens_field = \"max_tokens\"",
    );
    let err = Config::from_toml(&text)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(err.contains("max_tokens_field"), "{err}");
}

#[test]
fn claude_code_settings_are_errors_for_other_kinds() {
    for (line, setting) in [
        ("command = \"claude\"", "command"),
        ("env = []", "env"),
        ("max_processes = 2", "max_processes"),
        ("config_dir = \"/tmp/c\"", "config_dir"),
        ("session_idle_secs = 5", "session_idle_secs"),
    ] {
        let text = MINIMAL.replace(
            "[[providers.models]]",
            &format!("{line}\n[[providers.models]]"),
        );
        let err = Config::from_toml(&text)
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(setting) && err.contains("claude-code"),
            "{line}: {err}"
        );
    }
}

#[test]
fn env_entries_must_be_variable_names_and_not_repeat() {
    for bad in [
        "\"\"",
        "\" \"",
        "\"1ABC\"",
        "\"A-B\"",
        "\"A=B\"",
        "\"KEY=sk-secret-9\"",
    ] {
        let err = Config::from_toml(&claude_with(&format!("env = [{bad}]")))
            .map(|_| ())
            .unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)), "{bad}: {err}");
        assert!(err.to_string().contains("env"), "{err}");
    }
    let err = Config::from_toml(&claude_with("env = [\"A_1\", \"A_1\"]"))
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(err, ConfigError::Duplicate(_)), "{err}");
    Config::from_toml(&claude_with(
        "env = [\"_A1\", \"a_b\", \"ANTHROPIC_API_KEY\"]",
    ))
    .unwrap();
}

#[test]
fn env_must_not_name_a_variable_the_server_sets() {
    for (fixed, _) in CLAUDE_FIXED_ENV {
        let err = Config::from_toml(&claude_with(&format!("env = [\"{fixed}\"]")))
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(err.contains(fixed) && err.contains("server"), "{err}");
    }
}

#[test]
fn max_processes_is_between_1_and_32() {
    for bad in ["0", "33"] {
        let err = Config::from_toml(&claude_with(&format!("max_processes = {bad}")))
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(err.contains("max_processes") && err.contains("32"), "{err}");
    }
    Config::from_toml(&claude_with("max_processes = 1")).unwrap();
    assert!(Config::from_toml(&claude_with("max_processes = -1")).is_err());
}

#[test]
fn a_blank_or_padded_command_is_rejected() {
    for bad in [
        "\"\"",
        "\"  \"",
        "\" claude\"",
        "\"claude \"",
        "\"bin/claude\"",
        "\"./claude\"",
    ] {
        let err = Config::from_toml(&claude_with(&format!("command = {bad}")))
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(err.contains("command"), "{bad}: {err}");
    }
}

#[test]
fn the_idle_limit_of_claude_code_has_the_same_bounds() {
    for bad in ["4", "3601"] {
        let err = Config::from_toml(&claude_with(&format!("idle_timeout_secs = {bad}")))
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("idle_timeout_secs"), "{err}");
    }
}

#[test]
fn a_command_is_located_in_path_or_taken_as_a_path() {
    let dir = std::env::temp_dir().join(format!("zischt-locate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("fake-claude");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    let plain = dir.join("not-executable");
    std::fs::write(&plain, "").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(["/nonexistent-dir", dir.to_str().unwrap()]).unwrap();
    assert_eq!(
        locate_command("fake-claude", Some(&path)),
        Some(program.clone())
    );
    assert_eq!(locate_command("not-executable", Some(&path)), None);
    assert_eq!(locate_command("missing", Some(&path)), None);
    assert_eq!(locate_command("fake-claude", None), None);
    assert_eq!(
        locate_command(program.to_str().unwrap(), None),
        Some(program.clone())
    );
    assert_eq!(locate_command(plain.to_str().unwrap(), Some(&path)), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_claude_code_model_id_must_be_one_plain_argument() {
    for bad in ["-p", "--model", "son net", "sonnet\\n"] {
        let text = CLAUDE.replace("id = \"sonnet\"", &format!("id = \"{bad}\""));
        let err = Config::from_toml(&text)
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(err.contains("must not start with '-'"), "{bad}: {err}");
    }
    let text = CLAUDE
        .replace("cc/sonnet", "cc/claude-sonnet-4-5[1m]")
        .replace("id = \"sonnet\"", "id = \"claude-sonnet-4-5[1m]\"");
    Config::from_toml(&text).unwrap();
    // Other kinds keep any id.
    let text = MINIMAL.replace("glm-5.3", "-odd id");
    Config::from_toml(&text).unwrap();
}

#[test]
fn config_dir_is_absolute_not_the_root_and_not_also_in_env() {
    for bad in ["\"relative/dir\"", "\"/\"", "\"\""] {
        let err = Config::from_toml(&claude_with(&format!("config_dir = {bad}")))
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("config_dir must be an absolute path"),
            "{bad}: {err}"
        );
    }
    let err = Config::from_toml(&claude_with(
        "config_dir = \"/x/c\"\nenv = [\"CLAUDE_CONFIG_DIR\"]",
    ))
    .map(|_| ())
    .unwrap_err()
    .to_string();
    assert!(err.contains("CLAUDE_CONFIG_DIR"), "{err}");
    // Without config_dir, env may pass the variable through.
    Config::from_toml(&claude_with("env = [\"CLAUDE_CONFIG_DIR\"]")).unwrap();
}

#[test]
fn helpers_on_a_claude_code_model_are_named_for_the_warning() {
    let config = Config::from_toml(CLAUDE).unwrap();
    assert_eq!(config.claude_code_helpers().as_deref(), Some("cc/sonnet"));
    // Nobody named it for the helpers: they are skipped, not run on it.
    assert!(config.helpers_skipped());
    let named = format!("{CLAUDE}\n[helpers]\nmodel = \"cc/sonnet\"\n");
    assert!(!Config::from_toml(&named).unwrap().helpers_skipped());
    assert!(!Config::from_toml(MINIMAL).unwrap().helpers_skipped());
    let off = format!("{CLAUDE}\n[helpers]\nenabled = false\n");
    assert_eq!(Config::from_toml(&off).unwrap().claude_code_helpers(), None);
    assert_eq!(
        Config::from_toml(MINIMAL).unwrap().claude_code_helpers(),
        None
    );
}

#[test]
fn session_idle_secs_is_0_to_86400_and_0_switches_sessions_off() {
    for (value, secs) in [("0", 0), ("1", 1), ("86400", 86_400)] {
        let config =
            Config::from_toml(&claude_with(&format!("session_idle_secs = {value}"))).unwrap();
        assert_eq!(config.providers[0].session_idle, Duration::from_secs(secs));
    }
    let err = Config::from_toml(&claude_with("session_idle_secs = 86401"))
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("session_idle_secs must be at most 86400"),
        "{err}"
    );
    assert_eq!(
        Config::from_toml(MINIMAL).unwrap().providers[0].session_idle,
        Duration::ZERO
    );
}

// ---- Prices ----

fn priced(model: &str) -> Result<Config, ConfigError> {
    Config::from_toml(&format!("{MINIMAL}{model}"))
}

fn error_of(result: Result<Config, ConfigError>) -> String {
    result.map(|_| ()).unwrap_err().to_string()
}

#[test]
fn a_model_has_no_prices_by_default_and_cache_prices_default_to_input() {
    assert_eq!(
        Config::from_toml(MINIMAL).unwrap().providers[0].models[0].prices,
        None
    );
    let config = priced("[providers.models.price]\ninput = 1\noutput = 3.5\n").unwrap();
    let prices = config.providers[0].models[0].prices.unwrap();
    assert_eq!(
        prices,
        ModelPrices {
            base: PriceTable {
                input: 1_000_000,
                output: 3_500_000,
                cache_read: 1_000_000,
                cache_write: 1_000_000,
                cache_write_1h: 1_000_000,
            },
            long: None,
            usd_rate: 1_000_000,
        }
    );
    // A one-hour write defaults to a write.
    let config =
        priced("price = { input = 1.0, output = 2.0, cache_read = 0.0, cache_write = 1.25 }\n")
            .unwrap();
    let base = config.providers[0].models[0].prices.unwrap().base;
    assert_eq!(
        (base.cache_read, base.cache_write, base.cache_write_1h),
        (0, 1_250_000, 1_250_000)
    );
}

#[test]
fn long_prompt_prices_and_the_rate_are_read() {
    let text = MINIMAL.replace("[[providers.models]]", "price_usd_rate = 1.07\n[[providers.models]]")
        + "[providers.models.price]\ninput = 0.1\noutput = 0.5\n\
           [providers.models.price_long]\nabove_prompt_tokens = 100000\ninput = 0.5\noutput = 2.5\ncache_read = 0.05\n";
    let prices = Config::from_toml(&text).unwrap().providers[0].models[0]
        .prices
        .unwrap();
    assert_eq!(prices.usd_rate, 1_070_000);
    let (above, long) = prices.long.unwrap();
    assert_eq!(above, 100_000);
    // Its defaults come from its own table.
    assert_eq!(
        (long.input, long.cache_read, long.cache_write),
        (500_000, 50_000, 500_000)
    );
}

#[test]
fn unusable_prices_are_refused_by_name() {
    for (extra, part) in [
        ("price = { input = -1.0, output = 1.0 }\n", "input must be a number"),
        ("price = { input = 1.0, output = nan }\n", "output must be a number"),
        ("price = { input = 1.0, output = inf }\n", "output must be a number"),
        ("price = { input = 1.0, output = 1.0, cache_write_1h = -0.1 }\n", "cache_write_1h must be a number"),
        ("price = { input = 1.0 }\n", "missing field `output`"),
        ("price = { input = 1.0, output = 1.0, cached = 1.0 }\n", "unknown field `cached`"),
        ("price_long = { above_prompt_tokens = 1, input = 1.0, output = 1.0 }\n", "price_long needs a price table"),
        (
            "price = { input = 1.0, output = 1.0 }\nprice_long = { input = 1.0, output = 1.0 }\n",
            "missing field `above_prompt_tokens`",
        ),
        (
            "price = { input = 1.0, output = 1.0 }\nprice_long = { above_prompt_tokens = 1, input = -1.0, output = 1.0 }\n",
            "price_long: input must be a number",
        ),
    ] {
        let error = error_of(priced(extra));
        assert!(error.contains(part), "{extra}: {error}");
    }
    for rate in ["0", "0.0", "-1.0", "nan", "inf", "0.0000001"] {
        let text = MINIMAL.replace(
            "[[providers.models]]",
            &format!("price_usd_rate = {rate}\n[[providers.models]]"),
        );
        assert!(
            error_of(Config::from_toml(&text)).contains("price_usd_rate must be"),
            "{rate}"
        );
    }
}

/// `(input, output, cache_read, cache_write, cache_write_1h)` as written.
type Row = (f64, f64, f64, f64, f64);

#[test]
fn the_sample_configuration_loads_with_the_researched_prices() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/melious-and-claude.toml");
    let config = Config::load(&path).unwrap();
    assert_eq!(config.token, None);
    // No key is in the file, only the name of the variable.
    assert_eq!(config.providers[0].api_key, None);
    assert_eq!(
        config.providers[0].api_key_env.as_deref(),
        Some("MELIOUS_API_KEY")
    );
    assert_eq!(config.providers[1].kind, ProviderKind::ClaudeCode);

    let table = |row: Row| PriceTable {
        input: millionths(row.0),
        output: millionths(row.1),
        cache_read: millionths(row.2),
        cache_write: millionths(row.3),
        cache_write_1h: millionths(row.4),
    };
    let haiku_long = Some((100_000, (0.50, 2.50, 0.05, 0.625, 1.0)));
    let expected: [(&str, u64, Row, Option<(u32, Row)>); 8] = [
        // Melious lists no price for cache writes: they cost what input does.
        (
            "melious/deepseek-v4.1-flash-1214",
            1_070_000,
            (0.30, 1.20, 0.03, 0.30, 0.30),
            None,
        ),
        (
            "melious/glm-5.3",
            1_070_000,
            (1.00, 3.00, 0.20, 1.00, 1.00),
            None,
        ),
        (
            "melious/glm-5.3-flash",
            1_070_000,
            (0.15, 0.40, 0.05, 0.15, 0.15),
            None,
        ),
        (
            "melious/deepseek-v4.1-flash",
            1_070_000,
            (0.20, 1.00, 0.01, 0.20, 0.20),
            None,
        ),
        (
            "claude/claude-opus-5-6",
            1_000_000,
            (4.0, 20.0, 0.20, 5.0, 8.0),
            None,
        ),
        (
            "claude/claude-sonnet-5-6",
            1_000_000,
            (2.0, 10.0, 0.10, 2.50, 4.0),
            None,
        ),
        (
            "claude/claude-haiku-5-5",
            1_000_000,
            (0.10, 0.50, 0.01, 0.125, 0.20),
            haiku_long,
        ),
        (
            "claude/claude-fable-5-2",
            1_000_000,
            (8.0, 40.0, 0.20, 10.0, 16.0),
            None,
        ),
    ];
    assert_eq!(config.model_ids(), expected.map(|(id, ..)| id.to_owned()));
    for (id, usd_rate, base, long) in expected {
        let (_, model) = config.resolve_model(id);
        assert_eq!(
            model.prices,
            Some(ModelPrices {
                base: table(base),
                long: long.map(|(above, row)| (above, table(row))),
                usd_rate,
            }),
            "{id}"
        );
    }
}

#[test]
fn a_file_without_providers_and_default_model_is_the_unconfigured_server() {
    for text in [
        "",
        "listen = \"127.0.0.1:9000\"\n[helpers]\nautomatic = true\n",
    ] {
        let config = Config::from_toml(text).unwrap();
        assert!(!config.is_configured());
        assert_eq!(config.default_model, "zischt/unconfigured");
        assert_eq!(config.model_ids(), ["zischt/unconfigured"]);
        assert_eq!(config.claude_code_helpers(), None);
    }
    assert_eq!(
        Config::from_toml("listen = \"127.0.0.1:9000\"")
            .unwrap()
            .listen,
        "127.0.0.1:9000".parse().unwrap()
    );
    // The rules for the address hold without providers too.
    assert!(matches!(
        Config::from_toml("listen = \"0.0.0.0:8787\"").unwrap_err(),
        ConfigError::TokenRequired
    ));
    assert!(Config::from_toml(MINIMAL).unwrap().is_configured());
}

#[test]
fn providers_need_a_default_model_and_a_default_model_needs_providers() {
    let without_default = MINIMAL.replace("default_model = \"melious/glm-5.3\"\n", "");
    let error = Config::from_toml(&without_default).unwrap_err().to_string();
    assert!(error.starts_with("default_model is required"), "{error}");
    let error = Config::from_toml("default_model = \"a/b\"")
        .unwrap_err()
        .to_string();
    assert_eq!(error, "at least one [[providers]] entry is required");
}

#[test]
fn the_unconfigured_kind_cannot_be_named_in_a_file() {
    let text = "default_model = \"a/b\"\n[[providers]]\nname = \"a\"\nkind = \"unconfigured\"\n[[providers.models]]\nid = \"b\"\n";
    assert!(matches!(
        Config::from_toml(text).unwrap_err(),
        ConfigError::Parse(_)
    ));
}

#[test]
fn a_missing_file_is_the_unconfigured_server_and_an_unreadable_one_an_error() {
    let dir = std::env::temp_dir().join(format!("zischt-config-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!Config::load_or_unconfigured(&dir.join("none.toml"))
        .unwrap()
        .is_configured());
    assert!(matches!(
        Config::load(&dir.join("none.toml")).unwrap_err(),
        ConfigError::Read { .. }
    ));
    // A directory is not a file that does not exist.
    assert!(matches!(
        Config::load_or_unconfigured(&dir).unwrap_err(),
        ConfigError::Read { .. }
    ));
    std::fs::write(dir.join("bad.toml"), "default_model = ").unwrap();
    assert!(matches!(
        Config::load_or_unconfigured(&dir.join("bad.toml")).unwrap_err(),
        ConfigError::Parse(_)
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

fn claude_token(extra: &str) -> Result<Config, ConfigError> {
    Config::from_toml(&format!(
        "default_model = \"cc/sonnet\"\n[[providers]]\nname = \"cc\"\nkind = \"claude-code\"\n{extra}\n[[providers.models]]\nid = \"sonnet\"\n"
    ))
}

#[test]
fn a_claude_code_token_is_kept_out_of_debug_output_and_checked() {
    let config = claude_token("oauth_token = \"sk-ant-oat01-secret\"").unwrap();
    assert_eq!(
        config.providers[0].oauth_token.as_deref(),
        Some("sk-ant-oat01-secret")
    );
    assert!(!format!("{config:?}").contains("secret"));
    for bad in [
        "oauth_token = \"\"",
        "oauth_token = \"two words\"",
        "oauth_token = \"line\\nbreak\"",
    ] {
        let error = claude_token(bad).unwrap_err().to_string();
        assert!(
            error.contains("oauth_token must be visible ASCII"),
            "{error}"
        );
        assert!(!error.contains("two words"), "{error}");
    }
    let error = claude_token("oauth_token = \"x\"\nenv = [\"CLAUDE_CODE_OAUTH_TOKEN\"]")
        .unwrap_err()
        .to_string();
    assert!(error.contains("use one of them"), "{error}");
    let error = Config::from_toml(&with_top("").replace(
        "base_url = \"https://api.melious.ai/v1\"",
        "base_url = \"https://api.melious.ai/v1\"\noauth_token = \"x\"",
    ))
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("oauth_token is only a setting of kind"),
        "{error}"
    );
}
