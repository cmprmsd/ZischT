//! "Is this provider usable?", asked by the terminal's settings page.
//!
//! An OpenAI-compatible provider is asked for its model list (`GET
//! <base_url>/models`), which costs nothing and shows whether the address
//! answers, whether it takes the key, and whether it offers the configured
//! models. A `claude-code` provider's client is located and asked for its
//! version and its login state (`claude auth status`); no model call is made,
//! so a token that is set is reported as set, not as valid.
//!
//! A report holds the server's own words only: never a key, a token, a
//! response body or a line of the client's output apart from its version.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;

use super::claude_code::child_env;
use super::openai;
use crate::config::{locate_command, ProviderConfig, ProviderKind, UNCONFIGURED_MESSAGE};

/// How long the model list may take.
const MODELS_TIMEOUT: Duration = Duration::from_secs(10);
/// The most of a model list that is read.
const MODELS_BODY_BYTES: usize = 4 * 1024 * 1024;
/// The most model ids a report names as offered.
const OFFERED_MAX: usize = 500;
/// How long one start of `claude` may take.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(20);
/// The most of the client's output that is read.
const CLIENT_OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Usable as far as the check can tell.
    Ok,
    /// It answers, but something does not fit the configuration.
    Warning,
    /// Not usable as configured.
    Error,
}

/// What a check found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub state: State,
    /// One line for the settings page.
    pub summary: String,
    /// The model ids the provider offers, when it lists them (at most
    /// [`OFFERED_MAX`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub offered: Vec<String>,
}

impl Report {
    fn new(state: State, summary: impl Into<String>) -> Report {
        Report {
            state,
            summary: summary.into(),
            offered: Vec::new(),
        }
    }
}

/// Checks `provider`, reading the server's environment through `lookup`.
pub async fn check(provider: &ProviderConfig, lookup: impl Fn(&str) -> Option<OsString>) -> Report {
    match provider.kind {
        ProviderKind::OpenAi => check_openai(provider).await,
        ProviderKind::ClaudeCode => check_claude(provider, lookup).await,
        ProviderKind::Scripted => Report::new(State::Ok, "the scripted test provider"),
        ProviderKind::Unconfigured => Report::new(State::Error, UNCONFIGURED_MESSAGE),
    }
}

async fn check_openai(provider: &ProviderConfig) -> Report {
    let key = match provider.resolved_api_key() {
        Ok(key) => key,
        Err(error) => return Report::new(State::Error, error.to_string()),
    };
    let client = match reqwest::Client::builder()
        .connect_timeout(MODELS_TIMEOUT)
        .timeout(MODELS_TIMEOUT)
        // As for model calls: never another host than the configured one.
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            return Report::new(
                State::Error,
                format!("cannot build the HTTP client: {error}"),
            )
        }
    };
    let base_url = provider.base_url.trim_end_matches('/');
    let mut request = client.get(format!("{base_url}/models"));
    if let Some(key) = &key {
        request = request.bearer_auth(key);
    }
    let mut response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            return Report::new(
                State::Error,
                format!(
                    "not reachable: {}",
                    short_cause(&openai::connection_cause(error, base_url))
                ),
            )
        }
    };
    let status = response.status().as_u16();
    match status {
        200..=299 => {}
        401 | 403 => {
            let what = if key.is_some() {
                "the provider rejected the API key"
            } else {
                "the provider wants an API key"
            };
            return Report::new(State::Error, format!("{what} (HTTP {status})"));
        }
        404 | 405 => {
            return Report::new(
                State::Warning,
                format!(
                    "reachable, but it has no model list (HTTP {status}): the configured models \
                     could not be compared"
                ),
            )
        }
        300..=399 => {
            return Report::new(
                State::Error,
                format!("the address redirects (HTTP {status}); set base_url to where it leads"),
            )
        }
        _ => return Report::new(State::Error, format!("the provider answered HTTP {status}")),
    }
    let mut body: Vec<u8> = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if body.len() + chunk.len() <= MODELS_BODY_BYTES => {
                body.extend_from_slice(&chunk);
            }
            Ok(Some(_)) => {
                return Report::new(
                    State::Warning,
                    "reachable; its model list is too long to compare",
                )
            }
            Ok(None) => break,
            Err(_) => return Report::new(State::Warning, "reachable; its model list broke off"),
        }
    }
    let Some(offered) = offered_models(&body) else {
        return Report::new(
            State::Warning,
            "reachable; its model list is not in the OpenAI format, so the configured models \
             could not be compared",
        );
    };
    let missing: Vec<&str> = provider
        .models
        .iter()
        .map(|model| model.id.as_str())
        .filter(|id| !offered.iter().any(|offered| offered == id))
        .collect();
    let mut report = if missing.is_empty() {
        let configured = provider.models.len();
        Report::new(
            State::Ok,
            format!(
                "reachable; {} offered, {} among them",
                count(offered.len(), "model"),
                if configured == 1 {
                    "the configured one".to_owned()
                } else {
                    format!("all {configured} configured ones")
                }
            ),
        )
    } else {
        Report::new(
            State::Warning,
            format!(
                "reachable; {} offered, but not {}",
                count(offered.len(), "model"),
                missing.join(", ")
            ),
        )
    };
    report.offered = offered;
    report.offered.truncate(OFFERED_MAX);
    report
}

/// A connection failure without the HTTP client's own lead-in ("error
/// sending request: client error (Connect): "), which says nothing the
/// rest does not.
fn short_cause(cause: &str) -> &str {
    let mut rest = cause;
    for lead in ["error sending request", "client error (Connect)"] {
        rest = rest
            .strip_prefix(lead)
            .map_or(rest, |rest| rest.strip_prefix(": ").unwrap_or(rest));
    }
    if rest.is_empty() {
        cause
    } else {
        rest
    }
}

fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// The ids of an OpenAI model list (`{"data": [{"id": ...}]}`); a bare
/// array of such objects is taken too. `None` when the body is neither.
/// Ids that could not be shown as one word (empty, long, with a space or a
/// control character) are left out.
pub fn offered_models(body: &[u8]) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let list = match &value {
        serde_json::Value::Array(list) => list,
        other => other.get("data")?.as_array()?,
    };
    Some(
        list.iter()
            .filter_map(|entry| entry.get("id")?.as_str())
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 200
                    && !id.chars().any(|c| c.is_whitespace() || c.is_control())
            })
            .map(str::to_owned)
            .collect(),
    )
}

async fn check_claude(
    provider: &ProviderConfig,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Report {
    let env = child_env(
        &provider.env,
        provider.config_dir.as_deref(),
        provider.oauth_token.as_deref(),
        lookup,
    );
    let Some(program) = locate_command(&provider.command, env.get("PATH").map(|p| p.as_os_str()))
    else {
        let hint = if provider.command.contains('/') {
            "it is not an executable file"
        } else {
            "it is not in the server's PATH; set the absolute path (`command -v claude`)"
        };
        return Report::new(
            State::Error,
            format!("cannot start {}: {hint}", provider.command),
        );
    };
    if let Some(dir) = &provider.config_dir {
        use std::os::unix::fs::DirBuilderExt;
        if let Err(error) = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
        {
            return Report::new(
                State::Error,
                format!("cannot create config_dir: {}", error.kind()),
            );
        }
    }
    let version = match run(&program, &["--version"], &env).await {
        Ok((_, out)) => version_line(&out),
        Err(error) => {
            return Report::new(
                State::Error,
                format!("cannot run {}: {error}", provider.command),
            )
        }
    };
    let Some(version) = version else {
        return Report::new(
            State::Error,
            format!(
                "{} does not answer --version like the claude client",
                provider.command
            ),
        );
    };
    let status = match run(&program, &["auth", "status"], &env).await {
        Ok((_, out)) => serde_json::from_slice::<serde_json::Value>(&out).ok(),
        Err(_) => None,
    };
    let logged_in = status
        .as_ref()
        .and_then(|status| status.get("loggedIn"))
        .and_then(serde_json::Value::as_bool);
    let method = status
        .as_ref()
        .and_then(|status| status.get("authMethod"))
        .and_then(serde_json::Value::as_str)
        .filter(|method| {
            !method.is_empty()
                && method.len() <= 40
                && method
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        });
    match (logged_in, method) {
        (Some(false), _) => Report::new(
            State::Error,
            format!(
                "claude {version} is not logged in for the server's user: set a token \
                 (`claude setup-token`) or log the client in"
            ),
        ),
        (Some(true), Some(method)) if method.contains("token") || method.contains("key") => {
            Report::new(
                State::Ok,
                format!(
                    "claude {version}; a {} is set (whether it is valid shows with the first prompt)",
                    if method.contains("key") { "key" } else { "token" }
                ),
            )
        }
        (Some(true), Some(method)) => {
            Report::new(State::Ok, format!("claude {version}; logged in ({method})"))
        }
        (Some(true), None) => Report::new(State::Ok, format!("claude {version}; logged in")),
        (None, _) => Report::new(
            State::Warning,
            format!("claude {version} found; its login state could not be read"),
        ),
    }
}

/// Runs `program` with `args` and exactly `env`; its exit code and standard
/// output (at most [`CLIENT_OUTPUT_BYTES`]). The error is the server's own text.
async fn run(
    program: &Path,
    args: &[&str],
    env: &std::collections::BTreeMap<String, OsString>,
) -> Result<(Option<i32>, Vec<u8>), String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    let child = command.spawn().map_err(|error| error.kind().to_string())?;
    match tokio::time::timeout(CLIENT_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            let mut out = output.stdout;
            out.truncate(CLIENT_OUTPUT_BYTES);
            Ok((output.status.code(), out))
        }
        Ok(Err(error)) => Err(error.kind().to_string()),
        Err(_) => Err(format!("no answer for {} s", CLIENT_TIMEOUT.as_secs())),
    }
}

/// The version from the first line of `claude --version` ("2.1.358 (Claude
/// Code)"): its first word, when that looks like a version.
pub fn version_line(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let word = text.lines().next()?.split_whitespace().next()?;
    let plausible = word.len() <= 40
        && word.starts_with(|c: char| c.is_ascii_digit())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '+');
    plausible.then(|| word.to_owned())
}

#[cfg(test)]
#[path = "check_tests.rs"]
mod tests;
