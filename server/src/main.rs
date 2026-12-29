use std::future::IntoFuture;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::Notify;
use zischt_server::admin::Live;
use zischt_server::config::{locate_command, Config, ProviderKind};
use zischt_server::drive::hub::Hub;
use zischt_server::drive::DriveStore;
use zischt_server::http::{router, AppState, Capture, CAPTURE_DIR_VAR};
use zischt_server::provider::claude_code;
use zischt_server::provider::Providers;

#[derive(Parser)]
#[command(version, about = "Companion server for the ZischT terminal")]
struct Args {
    /// Path to the config file (default: $XDG_CONFIG_HOME/zischt-server/config.toml).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Validate the config, print a summary and exit.
    #[arg(long)]
    check_config: bool,
}

fn default_config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("zischt-server").join("config.toml")
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let path = args.config.unwrap_or_else(default_config_path);
    // The server starts without a file, to be set up from the terminal's
    // settings page; `--check-config` is about a file, so a missing one fails.
    let loaded = if args.check_config {
        Config::load(&path)
    } else {
        Config::load_or_unconfigured(&path)
    };
    let config = match loaded {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    if args.check_config {
        println!(
            "config ok: {} providers, {} models, default {}",
            config.providers.len(),
            config.model_ids().len(),
            config.default_model
        );
        println!(
            "drive database: {}",
            config.drive.resolved_database().display()
        );
        for provider in &config.providers {
            if provider.kind != ProviderKind::ClaudeCode {
                continue;
            }
            match locate_command(&provider.command, std::env::var_os("PATH").as_deref()) {
                Some(found) => println!(
                    "provider {:?}: command {} found at {}",
                    provider.name,
                    provider.command,
                    found.display()
                ),
                // A warning only: the service may run with another PATH.
                None => println!(
                    "warning: provider {:?}: command {} is not an executable file here (PATH of \
                     this shell); the service's PATH may differ, an absolute path avoids that",
                    provider.name, provider.command
                ),
            }
            if provider.session_idle.is_zero() {
                println!(
                    "provider {:?}: live sessions off (one claude process per model call)",
                    provider.name
                );
            } else {
                println!(
                    "provider {:?}: live sessions kept up to {} s between calls",
                    provider.name,
                    provider.session_idle.as_secs()
                );
            }
        }
        let (mut priced, mut unpriced) = (0, 0);
        for provider in &config.providers {
            for model in &provider.models {
                let known = model.prices.is_some();
                *(if known { &mut priced } else { &mut unpriced }) += 1;
                println!(
                    "model {}/{}: {}",
                    provider.name,
                    model.id,
                    if known {
                        "prices set"
                    } else {
                        "no prices (tokens are shown, no cost)"
                    }
                );
            }
        }
        if priced > 0 && unpriced > 0 {
            println!(
                "warning: {unpriced} of {} models have no prices; a conversation that uses one shows \
                 only part of its cost",
                priced + unpriced
            );
        }
        if config.helpers_skipped() {
            println!(
                "note: the helpers (titles, # command search, commit text) are not run: the \
                 default model {} is a claude-code model, which is too slow for them; set \
                 [helpers] model to a model of an OpenAI-compatible provider to have them",
                config.default_model
            );
        } else if let Some(model) = config.claude_code_helpers() {
            println!(
                "warning: [helpers] use {}, a claude-code model: a helper usually runs into its \
                 10 s limit (no suggestion appears) and each attempt costs about 4000 tokens of \
                 the allowance; set [helpers] model to a model of another provider, or enabled = false",
                model
            );
        }
        return ExitCode::SUCCESS;
    }

    let filter = tracing_subscriber::EnvFilter::try_from_env("ZISCHT_SERVER_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    // Colour codes only for a terminal; the journal would store them as text.
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    if config.is_configured() {
        tracing::info!(listen = %config.listen, models = config.model_ids().len(), "configuration loaded");
    } else {
        tracing::warn!(
            "no provider is configured in {}: the server runs, and the agent answers that it \
             has no model; add a provider in the terminal's Settings > Models or write the file",
            path.display()
        );
    }
    // The port first: opening the store clears the stored edit holds, which must
    // not happen to the database of a server that is already running on it.
    let listener = match tokio::net::TcpListener::bind(config.listen).await {
        Ok(listener) => listener,
        Err(err) => {
            tracing::error!("cannot bind {}: {err}", config.listen);
            return ExitCode::from(1);
        }
    };
    let database = config.drive.resolved_database();
    let drive = match DriveStore::open(&database) {
        Ok(store) => store,
        Err(err) => {
            eprintln!(
                "cannot open the drive database {}: {err}",
                database.display()
            );
            return ExitCode::from(2);
        }
    };
    let capture = match std::env::var_os(CAPTURE_DIR_VAR).filter(|dir| !dir.is_empty()) {
        None => None,
        Some(dir) => {
            let dir = PathBuf::from(dir);
            match Capture::open(&dir) {
                Ok(capture) => {
                    tracing::warn!(
                        "{CAPTURE_DIR_VAR} is set: every GraphQL request's variables and answer, Drive content included, \
                         are written to {}; unset it outside debugging",
                        dir.join("graphql.jsonl").display()
                    );
                    Some(capture)
                }
                Err(err) => {
                    eprintln!("cannot open the capture file in {}: {err}", dir.display());
                    return ExitCode::from(2);
                }
            }
        }
    };
    {
        // Per-call directories of a server that ended without removing them
        // (also without a claude-code provider now: one may have been removed).
        let base = claude_code::private_base(|name| std::env::var_os(name));
        let removed = claude_code::sweep_stale(&base, std::time::SystemTime::now());
        if removed > 0 {
            tracing::info!(
                "removed {removed} stale claude call directories from {}",
                base.display()
            );
        }
    }
    let providers = Providers::from_config(&config);
    let hub = Hub::new();
    let app = router(AppState {
        live: Live::from_file(&path, config, providers),
        drive,
        capture,
        hub: hub.clone(),
        helper_slots: zischt_server::helpers::Slots::new(),
    });
    match listener.local_addr() {
        Ok(addr) => tracing::info!("listening on {addr}"),
        Err(err) => tracing::warn!("listening, but the address is unknown: {err}"),
    }
    let draining = Arc::new(Notify::new());
    let stop = {
        let draining = Arc::clone(&draining);
        async move {
            termination_signal().await;
            tracing::info!("shutting down");
            // Websockets first: each subscription gets `complete` and a Close 1000,
            // so that terminals reconnect with a fresh retry budget.
            if tokio::time::timeout(WEBSOCKET_SHUTDOWN, hub.shutdown())
                .await
                .is_err()
            {
                tracing::warn!("websocket connections still open after {WEBSOCKET_SHUTDOWN:?}; stopping anyway");
            }
            draining.notify_one();
        }
    };
    let serve = axum::serve(listener, app)
        .with_graceful_shutdown(stop)
        .into_future();
    let drain_limit = async {
        draining.notified().await;
        tokio::time::sleep(HTTP_DRAIN).await;
    };
    tokio::select! {
        result = serve => {
            if let Err(err) = result {
                tracing::error!("server stopped: {err}");
                return ExitCode::from(1);
            }
        }
        () = drain_limit => tracing::warn!("requests still open after {HTTP_DRAIN:?}; stopping anyway"),
    }
    ExitCode::SUCCESS
}

/// How long the websocket shutdown may take.
const WEBSOCKET_SHUTDOWN: Duration = Duration::from_secs(3);
/// How long open HTTP requests (a streaming agent turn) may take after that.
const HTTP_DRAIN: Duration = Duration::from_secs(2);

/// Resolves on SIGTERM or SIGINT. A handler that cannot be installed is logged
/// and never fires.
async fn termination_signal() {
    let interrupt = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::warn!("cannot listen for SIGINT: {err}");
            std::future::pending::<()>().await;
        }
    };
    let terminate = async {
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(err) => {
                tracing::warn!("cannot listen for SIGTERM: {err}");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}
