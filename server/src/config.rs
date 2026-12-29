//! Server configuration: TOML parsing, validation and model resolution.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::cost::{ModelPrices, PriceTable};

const DEFAULT_LISTEN: &str = "127.0.0.1:8787";
const DEFAULT_CONTEXT_WINDOW: u32 = 128_000;
/// The smallest `context_window` accepted, in tokens: less cannot hold the
/// system prompt and a question, let alone the tools.
pub const MIN_CONTEXT_WINDOW: u32 = 2_048;
const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 120;
const MIN_IDLE_TIMEOUT_SECS: u64 = 5;
/// An hour: a longer silence is a provider that has gone, not a slow one.
const MAX_IDLE_TIMEOUT_SECS: u64 = 3600;
/// Wire ids the terminal sends when the user has not picked a concrete model.
const AUTO_MODEL_IDS: [&str; 3] = ["auto", "", "cli-agent-auto"];
/// The program a `claude-code` provider starts by default.
const DEFAULT_CLAUDE_COMMAND: &str = "claude";
const DEFAULT_MAX_PROCESSES: usize = 4;
/// How long a `claude-code` session may wait for the next call by default.
const DEFAULT_SESSION_IDLE_SECS: u64 = 600;
const MAX_SESSION_IDLE_SECS: u64 = 86_400;
const MAX_MAX_PROCESSES: usize = 32;
/// The variable a `claude-code` provider's `oauth_token` is passed in.
pub const CLAUDE_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// The provider and model a server without providers offers instead.
pub const UNCONFIGURED_PROVIDER: &str = "zischt";
pub const UNCONFIGURED_MODEL: &str = "unconfigured";
/// What an agent turn answers while no provider is configured.
pub const UNCONFIGURED_MESSAGE: &str = "No model provider is configured. Open Settings > Models \
     in ZischT to add one, or write the server's config.toml (see docs/server.md).";
/// Variables the server sets for `claude` itself; `env` must not name them.
pub const CLAUDE_FIXED_ENV: [(&str, &str); 7] = [
    ("MCP_TOOL_TIMEOUT", "86400000"),
    // A long tool result is bounded by the server, not cut by the client.
    ("MAX_MCP_OUTPUT_TOKENS", "1000000"),
    // The model sees the terminal's tool definitions directly, not through
    // the client's tool search.
    ("ENABLE_TOOL_SEARCH", "false"),
    ("DISABLE_AUTOUPDATER", "1"),
    ("DISABLE_TELEMETRY", "1"),
    ("DISABLE_ERROR_REPORTING", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
];

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Where the file is wrong and why, without its text, which may hold a secret.
    #[error("invalid TOML: {0}")]
    Parse(String),
    #[error("a token is required when listening on a non-loopback address")]
    TokenRequired,
    #[error("default model {0:?} is not one of the configured models")]
    UnknownDefaultModel(String),
    #[error("duplicate {0}")]
    Duplicate(String),
    #[error("{0}")]
    Invalid(String),
    #[error("environment variable {0} is not set or empty")]
    MissingEnv(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    OpenAi,
    Scripted,
    /// The official `claude` command-line client on the server machine.
    #[serde(rename = "claude-code")]
    ClaudeCode,
    /// The stand-in of a server without providers: its one model answers
    /// every request with [`UNCONFIGURED_MESSAGE`]. Not a kind a file can name.
    #[serde(skip)]
    Unconfigured,
}

impl ProviderKind {
    /// The kind as the configuration file spells it.
    pub fn name(self) -> &'static str {
        match self {
            ProviderKind::OpenAi => "openai",
            ProviderKind::Scripted => "scripted",
            ProviderKind::ClaudeCode => "claude-code",
            ProviderKind::Unconfigured => "unconfigured",
        }
    }
}

/// The largest price (per million tokens) and `price_usd_rate` accepted.
const MAX_PRICE: f64 = 1_000_000.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelConfig {
    pub id: String,
    pub display_name: Option<String>,
    pub context_window: u32,
    /// The model accepts images: attached images are sent to it (default false).
    pub vision: bool,
    /// The request field for a limit on the answer's length.
    pub max_tokens_field: MaxTokensField,
    /// What its tokens cost, for the estimates the terminal shows; `None`:
    /// not known, which is never shown as free.
    pub prices: Option<ModelPrices>,
}

/// Where a request puts the longest answer it wants, in tokens: most
/// OpenAI-compatible servers take `max_tokens`; OpenAI's o-series and gpt-5
/// models refuse it and take `max_completion_tokens`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaxTokensField {
    #[default]
    MaxTokens,
    MaxCompletionTokens,
}

impl MaxTokensField {
    /// The JSON field name.
    pub fn name(self) -> &'static str {
        match self {
            MaxTokensField::MaxTokens => "max_tokens",
            MaxTokensField::MaxCompletionTokens => "max_completion_tokens",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProviderConfig {
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    pub models: Vec<ModelConfig>,
    /// How long a provider response may stay silent before it is given up on.
    pub idle_timeout: Duration,
    /// `claude-code` only: the program to start, a name looked up in `PATH`
    /// or an absolute path (empty for other kinds).
    pub command: String,
    /// `claude-code` only: names of the server's environment variables
    /// passed through to `claude`. Names only; their values are read at
    /// each start.
    pub env: Vec<String>,
    /// `claude-code` only: `claude` processes of this provider running at
    /// once, counted until each is reaped.
    pub max_processes: usize,
    /// `claude-code` only: the client's own state directory, passed as
    /// `CLAUDE_CONFIG_DIR` (absolute; created 0700). `None`: the client's
    /// default, `~/.claude` of the server's user.
    pub config_dir: Option<PathBuf>,
    /// `claude-code` only: the token of `claude setup-token`, passed to
    /// `claude` as [`CLAUDE_TOKEN_ENV`]. `None`: the client's own login, or
    /// a variable named in `env`.
    pub oauth_token: Option<String>,
    /// `claude-code` only: how long a live session (a `claude` process kept
    /// for the conversation's next call) may wait; zero: no sessions, one
    /// process per call.
    pub session_idle: Duration,
}

/// Where the Drive store lives.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveConfig {
    pub database: Option<PathBuf>,
}

impl DriveConfig {
    /// The configured path; else `$STATE_DIRECTORY/drive.sqlite`, then
    /// `$XDG_STATE_HOME/zischt-server/drive.sqlite`, then
    /// `~/.local/state/zischt-server/drive.sqlite`.
    pub fn resolved_database(&self) -> PathBuf {
        self.resolved_database_with(|name| std::env::var_os(name))
    }

    fn resolved_database_with(&self, env: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
        if let Some(path) = &self.database {
            return path.clone();
        }
        let set = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        // systemd may list several directories separated by ':'; the first is ours.
        if let Some(dir) = set("STATE_DIRECTORY") {
            let first = dir
                .to_string_lossy()
                .split(':')
                .next()
                .unwrap_or("")
                .to_owned();
            return PathBuf::from(first).join("drive.sqlite");
        }
        let base = set("XDG_STATE_HOME")
            .or_else(|| set("HOME").map(|home| home.join(".local").join("state")))
            .unwrap_or_else(|| PathBuf::from(".local/state"));
        base.join("zischt-server").join("drive.sqlite")
    }
}

/// How the agent runs turns (`[agent]`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// When a conversation outgrows the model's window, summarise the
    /// messages that would be left out instead of leaving them out silently
    /// (default true).
    #[serde(default = "default_auto_compact")]
    pub auto_compact: bool,
}

fn default_auto_compact() -> bool {
    true
}

impl Default for AgentConfig {
    fn default() -> Self {
        AgentConfig {
            auto_compact: default_auto_compact(),
        }
    }
}

/// The one-shot helpers (`[helpers]`): next command, prompt suggestion,
/// `#` command search, workflow autofill, commit and PR text, the
/// conversation title.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelpersConfig {
    /// Whether the helpers call a model at all (default true). Off, every
    /// helper gives the answer the terminal reads as "nothing to suggest".
    #[serde(default = "default_helpers_enabled")]
    pub enabled: bool,
    /// The model the helpers use, "<provider>/<model>" (default:
    /// `default_model`).
    pub model: Option<String>,
    /// The helpers the terminal calls without the user asking, after every
    /// command run: next command and prompt suggestion (default false).
    /// They send the last commands and the ends of their output.
    #[serde(default)]
    pub automatic: bool,
    /// Pull request title and description (default false): the terminal
    /// publishes them with `gh pr create` without showing them first.
    #[serde(default)]
    pub pr_text: bool,
}

fn default_helpers_enabled() -> bool {
    true
}

impl Default for HelpersConfig {
    fn default() -> Self {
        HelpersConfig {
            enabled: default_helpers_enabled(),
            model: None,
            automatic: false,
            pr_text: false,
        }
    }
}

#[derive(Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub token: Option<String>,
    pub default_model: String,
    pub prompts_dir: Option<PathBuf>,
    pub drive: DriveConfig,
    pub agent: AgentConfig,
    pub helpers: HelpersConfig,
    pub providers: Vec<ProviderConfig>,
}

// Debug output goes to logs, so secrets are replaced by a marker.
fn redact(secret: &Option<String>) -> Option<&'static str> {
    secret.as_ref().map(|_| "<redacted>")
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("api_key", &redact(&self.api_key))
            .field("api_key_env", &self.api_key_env)
            .field("models", &self.models)
            .field("idle_timeout", &self.idle_timeout)
            .field("command", &self.command)
            .field("env", &self.env)
            .field("max_processes", &self.max_processes)
            .field("config_dir", &self.config_dir)
            .field("oauth_token", &redact(&self.oauth_token))
            .field("session_idle", &self.session_idle)
            .finish()
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("listen", &self.listen)
            .field("token", &redact(&self.token))
            .field("default_model", &self.default_model)
            .field("prompts_dir", &self.prompts_dir)
            .field("drive", &self.drive)
            .field("agent", &self.agent)
            .field("helpers", &self.helpers)
            .field("providers", &self.providers)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    listen: Option<SocketAddr>,
    token: Option<String>,
    default_model: Option<String>,
    prompts_dir: Option<PathBuf>,
    #[serde(default)]
    drive: DriveConfig,
    #[serde(default)]
    agent: AgentConfig,
    #[serde(default)]
    helpers: HelpersConfig,
    #[serde(default)]
    providers: Vec<RawProvider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProvider {
    name: String,
    kind: Option<ProviderKind>,
    base_url: Option<String>,
    api_key: Option<String>,
    api_key_env: Option<String>,
    idle_timeout_secs: Option<u64>,
    command: Option<String>,
    env: Option<Vec<String>>,
    max_processes: Option<usize>,
    config_dir: Option<PathBuf>,
    oauth_token: Option<String>,
    session_idle_secs: Option<u64>,
    price_usd_rate: Option<f64>,
    #[serde(default)]
    models: Vec<RawModel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModel {
    id: String,
    display_name: Option<String>,
    context_window: Option<u32>,
    #[serde(default)]
    vision: bool,
    max_tokens_field: Option<MaxTokensField>,
    price: Option<RawPrice>,
    price_long: Option<RawLongPrice>,
}

/// `[providers.models.price]`: per million tokens, in the provider's
/// currency (`price_usd_rate`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPrice {
    input: f64,
    output: f64,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
    cache_write_1h: Option<f64>,
}

/// `[providers.models.price_long]`: the prices of a request whose prompt is
/// longer than `above_prompt_tokens`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLongPrice {
    above_prompt_tokens: u32,
    input: f64,
    output: f64,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
    cache_write_1h: Option<f64>,
}

impl RawPrice {
    /// Checks the numbers and fills the defaults: a cache read and a cache
    /// write cost what input costs, a one-hour write what a write costs.
    /// `place` names the table in errors.
    fn table(self, place: &str) -> Result<PriceTable, ConfigError> {
        let checked = |key: &str, price: f64| {
            if (0.0..=MAX_PRICE).contains(&price) {
                Ok(millionths(price))
            } else {
                Err(ConfigError::Invalid(format!(
                    "{place}: {key} must be a number from 0 to {MAX_PRICE} (per million tokens)"
                )))
            }
        };
        let input = checked("input", self.input)?;
        let or = |key: &str, price: Option<f64>, default: u64| {
            price.map_or(Ok(default), |price| checked(key, price))
        };
        let cache_write = or("cache_write", self.cache_write, input)?;
        Ok(PriceTable {
            input,
            output: checked("output", self.output)?,
            cache_read: or("cache_read", self.cache_read, input)?,
            cache_write,
            cache_write_1h: or("cache_write_1h", self.cache_write_1h, cache_write)?,
        })
    }
}

/// `value` (0 to [`MAX_PRICE`]) in millionths.
fn millionths(value: f64) -> u64 {
    (value * 1e6).round() as u64
}

/// The prices of one model from its `price` and `price_long` tables.
fn model_prices(
    price: Option<RawPrice>,
    price_long: Option<RawLongPrice>,
    usd_rate: u64,
    place: &str,
) -> Result<Option<ModelPrices>, ConfigError> {
    let Some(price) = price else {
        return match price_long {
            Some(_) => Err(ConfigError::Invalid(format!(
                "{place}: price_long needs a price table too"
            ))),
            None => Ok(None),
        };
    };
    let long = match price_long {
        Some(long) => {
            let table = RawPrice {
                input: long.input,
                output: long.output,
                cache_read: long.cache_read,
                cache_write: long.cache_write,
                cache_write_1h: long.cache_write_1h,
            };
            Some((
                long.above_prompt_tokens,
                table.table(&format!("{place}, price_long"))?,
            ))
        }
        None => None,
    };
    Ok(Some(ModelPrices {
        base: price.table(&format!("{place}, price"))?,
        long,
        usd_rate,
    }))
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Config::from_toml(&text)
    }

    pub fn from_toml(text: &str) -> Result<Config, ConfigError> {
        let raw: RawConfig =
            toml::from_str(text).map_err(|error| ConfigError::Parse(parse_error(text, &error)))?;
        let listen = match raw.listen {
            Some(addr) => addr,
            None => DEFAULT_LISTEN
                .parse()
                .map_err(|_| ConfigError::Invalid("bad default listen address".into()))?,
        };
        // An empty token is the same as none.
        let token = raw.token.filter(|t| !t.is_empty());
        if let Some(token) = &token {
            // Checked here so a pasted newline or space cannot make every request fail.
            if !token.chars().all(|c| c.is_ascii_graphic()) {
                return Err(ConfigError::Invalid(
                    "token must be visible ASCII characters only, without spaces".into(),
                ));
            }
        }
        if token.is_none() && !listen.ip().is_loopback() {
            return Err(ConfigError::TokenRequired);
        }

        let mut providers = raw
            .providers
            .into_iter()
            .map(ProviderConfig::from_raw)
            .collect::<Result<Vec<_>, _>>()?;
        // A file without providers and without a default model is a server
        // that is not set up yet: it runs, and says so when asked for a model.
        let default_model = match raw.default_model {
            Some(model) => model,
            None if providers.is_empty() => {
                providers.push(ProviderConfig::unconfigured());
                format!("{UNCONFIGURED_PROVIDER}/{UNCONFIGURED_MODEL}")
            }
            None => {
                return Err(ConfigError::Invalid(
                    "default_model is required: \"<provider name>/<model id>\" of a model listed below"
                        .into(),
                ));
            }
        };
        if providers.is_empty() {
            return Err(ConfigError::Invalid(
                "at least one [[providers]] entry is required".into(),
            ));
        }
        for (i, provider) in providers.iter().enumerate() {
            if providers[..i].iter().any(|p| p.name == provider.name) {
                return Err(ConfigError::Duplicate(format!(
                    "provider name {:?}",
                    provider.name
                )));
            }
        }

        let config = Config {
            listen,
            token,
            default_model,
            prompts_dir: raw.prompts_dir,
            drive: raw.drive,
            agent: raw.agent,
            helpers: raw.helpers,
            providers,
        };
        if !config.model_ids().contains(&config.default_model) {
            return Err(ConfigError::UnknownDefaultModel(config.default_model));
        }
        if let Some(model) = &config.helpers.model {
            if !config.model_ids().contains(model) {
                return Err(ConfigError::Invalid(format!(
                    "[helpers] model {model:?} is not one of the configured models"
                )));
            }
        }
        Ok(config)
    }

    /// The configuration of a server whose file does not exist yet: the
    /// defaults, and no provider (see [`Config::is_configured`]).
    pub fn unconfigured() -> Config {
        Config::from_toml("").unwrap_or_else(|_| unreachable!("the empty file is valid"))
    }

    /// The file at `path`; a file that does not exist is the unconfigured
    /// server, every other failure an error.
    pub fn load_or_unconfigured(path: &Path) -> Result<Config, ConfigError> {
        match Config::load(path) {
            Err(ConfigError::Read { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(Config::unconfigured())
            }
            other => other,
        }
    }

    /// At least one provider is set up.
    pub fn is_configured(&self) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.kind != ProviderKind::Unconfigured)
    }

    /// "<provider name>/<model id>" for every configured model, in config order.
    pub fn model_ids(&self) -> Vec<String> {
        self.providers
            .iter()
            .flat_map(|p| p.models.iter().map(move |m| format!("{}/{}", p.name, m.id)))
            .collect()
    }

    /// Resolves a wire model id. "auto", "", "cli-agent-auto" and unknown ids resolve to default_model.
    pub fn resolve_model(&self, wire_id: &str) -> (&ProviderConfig, &ModelConfig) {
        if !AUTO_MODEL_IDS.contains(&wire_id) {
            if let Some(found) = self.find_model(wire_id) {
                return found;
            }
        }
        // `from_toml` guarantees the default model exists.
        self.find_model(&self.default_model)
            .unwrap_or_else(|| unreachable!("default model validated at load"))
    }

    /// The model of the one-shot helpers: `[helpers] model`, else the default model.
    pub fn helper_model(&self) -> (&ProviderConfig, &ModelConfig) {
        let id = self.helpers.model.as_deref().unwrap_or(&self.default_model);
        self.find_model(id)
            .or_else(|| self.find_model(&self.default_model))
            .unwrap_or_else(|| unreachable!("default model validated at load"))
    }

    /// Whether the helpers are on but call no model, because no model was
    /// named for them and the default model is a `claude-code` one: a fresh
    /// `claude` per call usually takes longer than their time limit and
    /// costs the client's own prompt every time. A `claude-code` model
    /// named in `[helpers] model` is the owner's choice and is used.
    pub fn helpers_skipped(&self) -> bool {
        self.helpers.model.is_none() && self.claude_code_helpers().is_some()
    }

    /// The helpers' model as "<provider>/<model>" when the helpers are on
    /// and it is a `claude-code` one (`--check-config` says so).
    pub fn claude_code_helpers(&self) -> Option<String> {
        if !self.helpers.enabled {
            return None;
        }
        let (provider, model) = self.helper_model();
        (provider.kind == ProviderKind::ClaudeCode)
            .then(|| format!("{}/{}", provider.name, model.id))
    }

    fn find_model(&self, id: &str) -> Option<(&ProviderConfig, &ModelConfig)> {
        let (provider_name, model_id) = id.split_once('/')?;
        let provider = self.providers.iter().find(|p| p.name == provider_name)?;
        let model = provider.models.iter().find(|m| m.id == model_id)?;
        Some((provider, model))
    }
}

impl ProviderConfig {
    /// The stand-in provider of a server without providers.
    fn unconfigured() -> ProviderConfig {
        ProviderConfig {
            name: UNCONFIGURED_PROVIDER.to_owned(),
            kind: ProviderKind::Unconfigured,
            base_url: String::new(),
            api_key: None,
            api_key_env: None,
            models: vec![ModelConfig {
                id: UNCONFIGURED_MODEL.to_owned(),
                display_name: Some("No model configured".to_owned()),
                context_window: DEFAULT_CONTEXT_WINDOW,
                vision: false,
                max_tokens_field: MaxTokensField::default(),
                prices: None,
            }],
            idle_timeout: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS),
            command: String::new(),
            env: Vec::new(),
            max_processes: DEFAULT_MAX_PROCESSES,
            config_dir: None,
            oauth_token: None,
            session_idle: Duration::ZERO,
        }
    }

    fn from_raw(raw: RawProvider) -> Result<ProviderConfig, ConfigError> {
        let name = raw.name;
        if name.trim().is_empty() || name.contains('/') {
            return Err(ConfigError::Invalid(format!(
                "provider name {name:?} must be non-empty and must not contain '/'"
            )));
        }
        let kind = raw.kind.unwrap_or(ProviderKind::OpenAi);
        let claude = kind == ProviderKind::ClaudeCode;
        if claude {
            let model_field = raw
                .models
                .iter()
                .any(|model| model.max_tokens_field.is_some());
            for (setting, set) in [
                ("base_url", raw.base_url.is_some()),
                ("api_key", raw.api_key.is_some()),
                ("api_key_env", raw.api_key_env.is_some()),
                ("max_tokens_field", model_field),
            ] {
                if set {
                    return Err(ConfigError::Invalid(format!(
                        "provider {name:?}: {setting} is not a setting of kind \"claude-code\"; \
                         claude uses its own login (see `env`)"
                    )));
                }
            }
        } else {
            for (setting, set) in [
                ("command", raw.command.is_some()),
                ("env", raw.env.is_some()),
                ("max_processes", raw.max_processes.is_some()),
                ("config_dir", raw.config_dir.is_some()),
                ("oauth_token", raw.oauth_token.is_some()),
                ("session_idle_secs", raw.session_idle_secs.is_some()),
            ] {
                if set {
                    return Err(ConfigError::Invalid(format!(
                        "provider {name:?}: {setting} is only a setting of kind \"claude-code\""
                    )));
                }
            }
        }
        let command = match raw.command {
            Some(command) if command.trim().is_empty() || command.trim() != command => {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: command must be a program name or path without \
                     surrounding spaces; leave it out for \"{DEFAULT_CLAUDE_COMMAND}\""
                )));
            }
            Some(command) if command.contains('/') && !command.starts_with('/') => {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: command must be a program name (looked up in PATH) or \
                     an absolute path, not a relative path"
                )));
            }
            Some(command) => command,
            None if claude => DEFAULT_CLAUDE_COMMAND.to_owned(),
            None => String::new(),
        };
        let mut env: Vec<String> = Vec::new();
        for var in raw.env.unwrap_or_default() {
            if !is_env_name(&var) {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: env entry {var:?} is not a variable name \
                     (letters, digits and _, not starting with a digit)"
                )));
            }
            if CLAUDE_FIXED_ENV.iter().any(|(fixed, _)| *fixed == var) {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: env entry {var} is set by the server itself"
                )));
            }
            if env.contains(&var) {
                return Err(ConfigError::Duplicate(format!(
                    "env entry {var} in provider {name:?}"
                )));
            }
            env.push(var);
        }
        let session_idle_secs = raw.session_idle_secs.unwrap_or(DEFAULT_SESSION_IDLE_SECS);
        if session_idle_secs > MAX_SESSION_IDLE_SECS {
            return Err(ConfigError::Invalid(format!(
                "provider {name:?}: session_idle_secs must be at most {MAX_SESSION_IDLE_SECS} \
                 (0 switches live sessions off)"
            )));
        }
        if let Some(dir) = &raw.config_dir {
            if !dir.is_absolute() || dir.parent().is_none() {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: config_dir must be an absolute path other than /"
                )));
            }
            if env.iter().any(|var| var == "CLAUDE_CONFIG_DIR") {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: env names CLAUDE_CONFIG_DIR, which config_dir sets; \
                     use one of them"
                )));
            }
        }
        if let Some(token) = &raw.oauth_token {
            // One line of visible characters: it becomes an environment variable.
            if token.is_empty() || !token.chars().all(|c| c.is_ascii_graphic()) {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: oauth_token must be visible ASCII characters only, \
                     without spaces; leave it out to use the client's own login"
                )));
            }
            if env.iter().any(|var| var == CLAUDE_TOKEN_ENV) {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: env names {CLAUDE_TOKEN_ENV}, which oauth_token sets; \
                     use one of them"
                )));
            }
        }
        let max_processes = raw.max_processes.unwrap_or(DEFAULT_MAX_PROCESSES);
        if !(1..=MAX_MAX_PROCESSES).contains(&max_processes) {
            return Err(ConfigError::Invalid(format!(
                "provider {name:?}: max_processes must be at least 1 and at most {MAX_MAX_PROCESSES}"
            )));
        }
        let base_url = raw.base_url.unwrap_or_default();
        if kind == ProviderKind::OpenAi
            && !(base_url.starts_with("http://") || base_url.starts_with("https://"))
        {
            return Err(ConfigError::Invalid(format!(
                "provider {name:?}: base_url must start with http:// or https://"
            )));
        }
        for (key, value) in [("api_key", &raw.api_key), ("api_key_env", &raw.api_key_env)] {
            if value.as_ref().is_some_and(|value| value.trim().is_empty()) {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: {key} must not be blank; leave it out instead"
                )));
            }
        }
        let idle_timeout_secs = raw.idle_timeout_secs.unwrap_or(DEFAULT_IDLE_TIMEOUT_SECS);
        if !(MIN_IDLE_TIMEOUT_SECS..=MAX_IDLE_TIMEOUT_SECS).contains(&idle_timeout_secs) {
            return Err(ConfigError::Invalid(format!(
                "provider {name:?}: idle_timeout_secs must be at least {MIN_IDLE_TIMEOUT_SECS} \
                 and at most {MAX_IDLE_TIMEOUT_SECS}"
            )));
        }
        if raw.api_key.is_some() && raw.api_key_env.is_some() {
            return Err(ConfigError::Invalid(format!(
                "provider {name:?}: set api_key or api_key_env, not both"
            )));
        }
        if raw.models.is_empty() {
            return Err(ConfigError::Invalid(format!(
                "provider {name:?} has no models"
            )));
        }
        let usd_rate = match raw.price_usd_rate {
            None => millionths(1.0),
            Some(rate) if (0.0..=MAX_PRICE).contains(&rate) && millionths(rate) > 0 => {
                millionths(rate)
            }
            Some(_) => {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: price_usd_rate must be a number above 0 and at most \
                     {MAX_PRICE}: what one unit of the provider's prices is in US dollars"
                )));
            }
        };
        let mut models: Vec<ModelConfig> = Vec::new();
        for model in raw.models {
            if model.id.trim().is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: model id must not be empty"
                )));
            }
            // `claude --model <id>`: an id that looks like an option, or
            // holds a space or a control character, would not be one argument.
            if claude
                && (model.id.starts_with('-')
                    || model
                        .id
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control()))
            {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}: model id {:?} must not start with '-' or contain \
                     spaces or control characters",
                    model.id
                )));
            }
            if models.iter().any(|m| m.id == model.id) {
                return Err(ConfigError::Duplicate(format!(
                    "model id {:?} in provider {name:?}",
                    model.id
                )));
            }
            let context_window = model.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW);
            if context_window < MIN_CONTEXT_WINDOW {
                return Err(ConfigError::Invalid(format!(
                    "provider {name:?}, model {:?}: context_window must be at least \
                     {MIN_CONTEXT_WINDOW} tokens",
                    model.id
                )));
            }
            let place = format!("provider {name:?}, model {:?}", model.id);
            models.push(ModelConfig {
                prices: model_prices(model.price, model.price_long, usd_rate, &place)?,
                id: model.id,
                display_name: model.display_name,
                context_window,
                vision: model.vision,
                max_tokens_field: model.max_tokens_field.unwrap_or_default(),
            });
        }
        Ok(ProviderConfig {
            name,
            kind,
            base_url,
            api_key: raw.api_key,
            api_key_env: raw.api_key_env,
            models,
            idle_timeout: Duration::from_secs(idle_timeout_secs),
            command,
            env,
            max_processes,
            config_dir: raw.config_dir,
            oauth_token: raw.oauth_token,
            session_idle: if claude {
                Duration::from_secs(session_idle_secs)
            } else {
                Duration::ZERO
            },
        })
    }

    /// The API key: the literal `api_key`, or the value of the `api_key_env` variable.
    /// The variable is read here rather than at load time so `--check-config` needs no secrets.
    pub fn resolved_api_key(&self) -> Result<Option<String>, ConfigError> {
        if let Some(key) = &self.api_key {
            return Ok(Some(key.clone()));
        }
        match &self.api_key_env {
            Some(var) => match std::env::var(var) {
                Ok(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_owned())),
                _ => Err(ConfigError::MissingEnv(var.clone())),
            },
            None => Ok(None),
        }
    }
}

/// Where `command` starts from: itself when it holds a `/` (the loader
/// takes only absolute paths), else the first executable file of that name in the
/// directories of `path` (a `PATH` value). `None` when there is none.
pub fn locate_command(command: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |candidate: &Path| {
        std::fs::metadata(candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if command.is_empty() {
        return None;
    }
    if command.contains('/') {
        let candidate = PathBuf::from(command);
        return executable(&candidate).then_some(candidate);
    }
    std::env::split_paths(path?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(command))
        .find(|candidate| executable(candidate))
}

/// An environment variable name: ASCII letters, digits and `_`, not
/// starting with a digit.
pub fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A TOML error as its line, column and message, never the offending text.
fn parse_error(text: &str, error: &toml::de::Error) -> String {
    let message = without_quoted_value(error.message());
    match error.span() {
        Some(span) => {
            let before = &text[..span.start.min(text.len())];
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            format!("line {line}, column {column}: {message}")
        }
        None => message,
    }
}

/// A serde type or value error names the value it got ("invalid type:
/// string \"...\", expected u32"); that value may be a secret in the wrong
/// place, so only what was expected is kept.
fn without_quoted_value(message: &str) -> String {
    for prefix in ["invalid type", "invalid value", "invalid length"] {
        if let Some(rest) = message.strip_prefix(prefix) {
            if let Some((_, expected)) = rest.split_once(", expected ") {
                return format!("{prefix}, expected {expected}");
            }
            return prefix.to_owned();
        }
    }
    message.to_owned()
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
