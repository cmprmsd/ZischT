use super::*;

const ONE: &str = "default_model = \"s/m\"\n[helpers]\nenabled = false\n\
     [[providers]]\nname = \"s\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n";

fn file(text: Option<&str>) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "zischt-admin-test-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    if let Some(text) = text {
        std::fs::write(&path, text).unwrap();
    }
    (dir, path)
}

fn live(path: &Path) -> Live {
    let config = Config::load_or_unconfigured(path).unwrap();
    let providers = Providers::from_config(&config);
    Live::from_file(path, config, providers)
}

#[test]
fn a_server_without_a_file_is_unconfigured_and_takes_the_file_when_it_appears() {
    let (dir, path) = file(None);
    let live = live(&path);
    let status = live.status();
    assert_eq!(status["configured"], false);
    assert_eq!(status["config_file"], false);
    assert_eq!(status["default_model"], Value::Null);
    assert_eq!(status["providers"], json!([]));
    assert_eq!(status["config_path"], path.display().to_string());

    std::fs::write(&path, ONE).unwrap();
    live.reload().unwrap();
    let status = live.status();
    assert_eq!(status["configured"], true);
    assert_eq!(status["config_file"], true);
    assert_eq!(status["default_model"], "s/m");
    assert_eq!(status["providers"][0]["name"], "s");
    assert_eq!(status["providers"][0]["models"][0]["id"], "m");
    assert_eq!(live.config().default_model, "s/m");

    // Removed again: back to no provider, not an error.
    std::fs::remove_file(&path).unwrap();
    live.reload().unwrap();
    assert_eq!(live.status()["configured"], false);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_wrong_file_changes_nothing_and_its_error_is_kept_until_a_good_one() {
    let (dir, path) = file(Some(ONE));
    let live = live(&path);
    std::fs::write(&path, "default_model = \"s/gone\"\n[[providers]]\nname = \"s\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n").unwrap();
    let error = live.reload().unwrap_err();
    assert_eq!(
        error,
        "default model \"s/gone\" is not one of the configured models"
    );
    let status = live.status();
    assert_eq!(status["error"], error);
    assert_eq!(status["default_model"], "s/m");
    assert_eq!(live.config().default_model, "s/m");

    std::fs::write(&path, ONE).unwrap();
    live.reload().unwrap();
    assert_eq!(live.status()["error"], Value::Null);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_status_says_where_a_secret_comes_from_and_never_what_it_is() {
    let (dir, path) = file(Some(
        "default_model = \"a/x\"\n\
         [[providers]]\nname = \"a\"\nbase_url = \"http://127.0.0.1:1/v1\"\napi_key = \"sk-in-the-file\"\n[[providers.models]]\nid = \"x\"\n\
         [[providers]]\nname = \"b\"\nbase_url = \"http://127.0.0.1:1/v1\"\napi_key_env = \"B_KEY\"\n[[providers.models]]\nid = \"x\"\n\
         [[providers]]\nname = \"c\"\nbase_url = \"http://127.0.0.1:1/v1\"\n[[providers.models]]\nid = \"x\"\n\
         [[providers]]\nname = \"d\"\nkind = \"claude-code\"\noauth_token = \"sk-ant-oat01-in-the-file\"\n[[providers.models]]\nid = \"sonnet\"\n\
         [[providers]]\nname = \"e\"\nkind = \"claude-code\"\nenv = [\"CLAUDE_CODE_OAUTH_TOKEN\"]\n[[providers.models]]\nid = \"sonnet\"\n",
    ));
    let status = live(&path).status();
    let secrets: Vec<&str> = status["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|provider| provider["secret"].as_str().unwrap())
        .collect();
    assert_eq!(secrets, ["config", "env", "none", "config", "env"]);
    assert_eq!(status["providers"][1]["secret_env"], "B_KEY");
    assert_eq!(status["providers"][3]["kind"], "claude-code");
    assert_eq!(status["providers"][3]["command"], "claude");
    let text = status.to_string();
    assert!(!text.contains("in-the-file"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn helpers_on_a_claude_code_model_are_inactive_and_a_changed_listen_address_is_a_warning() {
    let claude = "default_model = \"d/sonnet\"\n[[providers]]\nname = \"d\"\nkind = \"claude-code\"\n[[providers.models]]\nid = \"sonnet\"\n";
    let (dir, path) = file(Some(claude));
    let live = live(&path);
    let status = live.status();
    assert_eq!(status["restart_needed"], false);
    assert_eq!(status["warnings"].as_array().unwrap().len(), 0);
    assert_eq!(status["helpers"]["enabled"], true);
    assert_eq!(status["helpers"]["active"], false);

    std::fs::write(
        &path,
        format!("listen = \"127.0.0.1:9999\"\n{claude}[helpers]\nenabled = false\n"),
    )
    .unwrap();
    live.reload().unwrap();
    let status = live.status();
    assert_eq!(status["restart_needed"], true);
    assert_eq!(status["warnings"].as_array().unwrap().len(), 1);
    assert!(status["warnings"][0]
        .as_str()
        .unwrap()
        .contains("restarted"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_configuration_that_was_not_read_from_a_file_cannot_be_reloaded() {
    let config = Config::from_toml(ONE).unwrap();
    let providers = Providers::from_config(&config);
    let live = Live::new(config, providers);
    assert!(live.reload().is_err());
    assert_eq!(live.status()["config_path"], Value::Null);
}
