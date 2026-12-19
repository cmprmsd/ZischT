use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use warp_local_server::config::Config;

#[derive(Parser)]
#[command(version, about = "Companion server for a patched Warp terminal")]
struct Args {
    /// Path to the config file (default: $XDG_CONFIG_HOME/warp-local-server/config.toml).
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
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("warp-local-server").join("config.toml")
}

fn main() -> ExitCode {
    let args = Args::parse();
    let path = args.config.unwrap_or_else(default_config_path);
    let config = match Config::load(&path) {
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
        return ExitCode::SUCCESS;
    }

    let filter = tracing_subscriber::EnvFilter::try_from_env("WARP_LOCAL_SERVER_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    tracing::info!(listen = %config.listen, models = config.model_ids().len(), "configuration loaded");
    ExitCode::SUCCESS
}
