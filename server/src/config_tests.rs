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
fn blank_token_counts_as_missing() {
    let err = Config::from_toml(&with_top("listen = \"0.0.0.0:8787\"\ntoken = \"  \"")).unwrap_err();
    assert!(matches!(err, ConfigError::TokenRequired));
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
    assert_eq!((provider.name.as_str(), model.id.as_str()), ("a", "org/model"));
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
    let scripted = MINIMAL
        .replace("base_url = \"https://api.melious.ai/v1\"\n", "kind = \"scripted\"\n");
    let config = Config::from_toml(&scripted).unwrap();
    assert_eq!(config.providers[0].kind, ProviderKind::Scripted);
    assert_eq!(config.providers[0].base_url, "");
}

#[test]
fn resolve_model_falls_back_to_default() {
    let text = format!(
        "{MINIMAL}\n[[providers.models]]\nid = \"other\"\n"
    );
    let config = Config::from_toml(&text).unwrap();
    for wire in ["auto", "", "cli-agent-auto", "unknown/x"] {
        let (provider, model) = config.resolve_model(wire);
        assert_eq!((provider.name.as_str(), model.id.as_str()), ("melious", "glm-5.3"), "{wire}");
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
    let var = "WARP_LOCAL_SERVER_TEST_UNSET_KEY";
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
    assert_eq!(config.providers[0].resolved_api_key().unwrap().as_deref(), Some("k"));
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
