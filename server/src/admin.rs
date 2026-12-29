//! What the terminal's settings page asks the server: its state, a reload of
//! the configuration file, and a check of one provider.
//!
//! The server never writes its configuration. The file is edited where it
//! lives (by hand, or by the settings page of a terminal on the same
//! machine, with that user's file permissions) and the server is told to
//! read it again. A file that is wrong changes nothing: the running
//! configuration stays, and the error is kept for [`status`].
//!
//! `listen` and the Drive database are opened once, at start; a reload that
//! changes them reports `restart_needed`. Everything else applies to the
//! next request: a turn that is running finishes with the configuration it
//! began with.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::config::{Config, ProviderConfig, ProviderKind, CLAUDE_TOKEN_ENV};
use crate::http::AppState;
use crate::provider::{check, Providers};

/// Provider checks running at once; one more waits.
const CHECKS_AT_ONCE: usize = 2;

/// The configuration in force and its providers.
#[derive(Clone)]
pub struct Live {
    current: Arc<RwLock<Current>>,
    /// The file the configuration came from; `None` when it was given
    /// directly (tests), which makes a reload an error.
    source: Option<Arc<Source>>,
    checks: Arc<Semaphore>,
}

struct Current {
    config: Arc<Config>,
    providers: Arc<Providers>,
    /// Why the last reload changed nothing.
    error: Option<String>,
}

struct Source {
    path: PathBuf,
    /// What the server opened at start.
    listen: SocketAddr,
    database: PathBuf,
}

impl Live {
    /// A fixed configuration.
    pub fn new(config: Config, providers: Providers) -> Live {
        Live {
            current: Arc::new(RwLock::new(Current {
                config: Arc::new(config),
                providers: Arc::new(providers),
                error: None,
            })),
            source: None,
            checks: Arc::new(Semaphore::new(CHECKS_AT_ONCE)),
        }
    }

    /// `config` as read from `path` at start, which a reload reads again.
    pub fn from_file(path: &Path, config: Config, providers: Providers) -> Live {
        let source = Source {
            path: path.to_path_buf(),
            listen: config.listen,
            database: config.drive.resolved_database(),
        };
        Live {
            source: Some(Arc::new(source)),
            ..Live::new(config, providers)
        }
    }

    fn current(&self) -> std::sync::RwLockReadGuard<'_, Current> {
        self.current
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The configuration in force.
    pub fn config(&self) -> Arc<Config> {
        Arc::clone(&self.current().config)
    }

    /// The configuration in force and the providers that belong to it.
    pub fn snapshot(&self) -> (Arc<Config>, Arc<Providers>) {
        let current = self.current();
        (Arc::clone(&current.config), Arc::clone(&current.providers))
    }

    /// Reads the file again and puts it in force. A file that is missing is
    /// the server without providers. On an error nothing changes.
    pub fn reload(&self) -> Result<(), String> {
        let Some(source) = &self.source else {
            return Err("this server was not started from a configuration file".to_owned());
        };
        // Parsed before the lock is taken; replaced under it, so that two
        // reloads cannot leave the providers of the older file in force.
        let loaded = Config::load_or_unconfigured(&source.path);
        let mut current = self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match loaded {
            Ok(config) => {
                let providers = current.providers.reloaded(&config);
                tracing::info!(
                    providers = config.providers.len(),
                    models = config.model_ids().len(),
                    configured = config.is_configured(),
                    "configuration reloaded"
                );
                current.config = Arc::new(config);
                current.providers = Arc::new(providers);
                current.error = None;
                Ok(())
            }
            Err(error) => {
                // A ConfigError names places and settings, never a value.
                let text = error.to_string();
                tracing::warn!("configuration not reloaded: {text}");
                current.error = Some(text.clone());
                Err(text)
            }
        }
    }

    /// The state the settings page shows. No key, token or other secret.
    pub fn status(&self) -> Value {
        let current = self.current();
        let config = &current.config;
        let restart_needed = self.source.as_ref().is_some_and(|source| {
            source.listen != config.listen || source.database != config.drive.resolved_database()
        });
        let mut warnings: Vec<String> = Vec::new();
        if let Some(model) = config
            .claude_code_helpers()
            .filter(|_| !config.helpers_skipped())
        {
            warnings.push(format!(
                "The helpers (titles, command search, commit text) use {model}, a Claude Code \
                 model: they usually run into their 10 s limit. Give them a model of another \
                 provider or switch them off."
            ));
        }
        if restart_needed {
            warnings.push(
                "listen or the Drive database changed in the file: they apply after the server \
                 is restarted."
                    .to_owned(),
            );
        }
        let configured = config.is_configured();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "config_path": self.source.as_ref().map(|source| source.path.display().to_string()),
            "config_file": self.source.as_ref().is_some_and(|source| source.path.is_file()),
            "configured": configured,
            "error": current.error,
            "restart_needed": restart_needed,
            "default_model": configured.then(|| config.default_model.clone()),
            "helpers": {
                "enabled": config.helpers.enabled,
                "model": config.helpers.model,
                // Whether a helper would call a model now: on, a provider
                // configured, and not left to a Claude Code default model.
                "active": configured && config.helpers.enabled && !config.helpers_skipped(),
            },
            "warnings": warnings,
            "providers": config
                .providers
                .iter()
                .filter(|provider| provider.kind != ProviderKind::Unconfigured)
                .map(provider_status)
                .collect::<Vec<_>>(),
        })
    }
}

/// One provider as the settings page lists it: where its secret comes from,
/// never the secret.
fn provider_status(provider: &ProviderConfig) -> Value {
    let claude = provider.kind == ProviderKind::ClaudeCode;
    let secret = if claude {
        if provider.oauth_token.is_some() {
            "config"
        } else if provider.env.iter().any(|var| {
            var == CLAUDE_TOKEN_ENV || var == "ANTHROPIC_API_KEY" || var == "ANTHROPIC_AUTH_TOKEN"
        }) {
            "env"
        } else {
            "none"
        }
    } else if provider.api_key.is_some() {
        "config"
    } else if provider.api_key_env.is_some() {
        "env"
    } else {
        "none"
    };
    json!({
        "name": provider.name,
        "kind": provider.kind.name(),
        "base_url": (!claude).then_some(&provider.base_url),
        "command": claude.then_some(&provider.command),
        "config_dir": provider.config_dir.as_ref().map(|dir| dir.display().to_string()),
        "secret": secret,
        "secret_env": provider.api_key_env,
        "models": provider.models.iter().map(|model| json!({
            "id": model.id,
            "display_name": model.display_name,
            "context_window": model.context_window,
            "vision": model.vision,
            "priced": model.prices.is_some(),
        })).collect::<Vec<_>>(),
    })
}

/// `GET /zischt/v1/status`.
pub async fn status(State(state): State<AppState>) -> Json<Value> {
    Json(state.live.status())
}

/// `POST /zischt/v1/reload`: the status after reading the file again, with
/// `reloaded` saying whether the file is now in force.
pub async fn reload(State(state): State<AppState>) -> Json<Value> {
    let reloaded = state.live.reload().is_ok();
    let mut status = state.live.status();
    status["reloaded"] = json!(reloaded);
    Json(status)
}

#[derive(Deserialize)]
pub struct CheckRequest {
    provider: String,
}

/// `POST /zischt/v1/check` with `{"provider": "<name>"}`: whether that
/// provider is usable as it is configured now ([`check`]).
pub async fn check(State(state): State<AppState>, Json(request): Json<CheckRequest>) -> Response {
    let config = state.live.config();
    let Some(provider) = config
        .providers
        .iter()
        .find(|provider| provider.name == request.provider)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "no provider of that name is configured"})),
        )
            .into_response();
    };
    let Ok(_permit) = state.live.checks.acquire().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let report = check::check(provider, |name| std::env::var_os(name)).await;
    tracing::info!(
        "provider_check provider={} state={:?}",
        crate::http::log_field(&provider.name),
        report.state
    );
    let mut body = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
    body["provider"] = json!(provider.name);
    Json(body).into_response()
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
