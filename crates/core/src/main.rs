//! `archentic-core`: the core service. Settings: defaults, `~/.config/archentic/core.toml`, flags.

use std::{io::IsTerminal, path::PathBuf};

use anyhow::Result;
use archentic_core::{Server, config};
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "archentic-core",
    version,
    about = "archentic core: events, guardian, action log, MCP tools"
)]
struct Cli {
    /// Settings file (default: ~/.config/archentic/core.toml, optional)
    #[arg(long, env = "ARCHENTIC_CORE_CONFIG")]
    config: Option<PathBuf>,
    /// TCP address for WebSocket /events and MCP /mcp (default 127.0.0.1:8890)
    #[arg(long, env = "ARCHENTIC_CORE_ADDR")]
    addr: Option<String>,
    /// Unix socket path (default $XDG_RUNTIME_DIR/archentic/core.sock)
    #[arg(long, env = "ARCHENTIC_CORE_SOCKET")]
    socket: Option<PathBuf>,
    /// Data directory (default ~/.local/share/archentic)
    #[arg(long, env = "ARCHENTIC_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Folder of module manifests (default ~/.config/archentic/modules.d)
    #[arg(long, env = "ARCHENTIC_MODULES_DIR")]
    modules_dir: Option<PathBuf>,
    /// Cache folder, e.g. stage thumbnails (default ~/.cache/archentic/core)
    #[arg(long, env = "ARCHENTIC_CACHE_DIR")]
    cache_dir: Option<PathBuf>,
    /// Serve the stage page from <DIR>/stage/ instead of the built-in copy (development)
    #[arg(long, env = "ARCHENTIC_WEB_DIR", value_name = "DIR")]
    web_dir: Option<PathBuf>,
    /// Settings folder: audio.toml, personas/, persona.toml (default ~/.config/archentic)
    #[arg(long, env = "ARCHENTIC_CONFIG_DIR", value_name = "DIR")]
    config_dir: Option<PathBuf>,
    /// Folder of the shared brain (default: brain_dir in core.toml; empty = data directory)
    #[arg(long, env = "ARCHENTIC_BRAIN_DIR", value_name = "DIR")]
    brain_dir: Option<PathBuf>,
    /// The person's cockpit (step 8: the Mappe's cards in its proposals/; default: cockpit_dir
    /// in core.toml; empty = none)
    #[arg(long, env = "ARCHENTIC_COCKPIT_DIR", value_name = "DIR")]
    cockpit_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,rmcp=warn")),
        )
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let config = config::Config::load(
        cli.config.as_deref(),
        config::Overrides {
            addr: cli.addr,
            socket: cli.socket,
            data_dir: cli.data_dir,
            modules_dir: cli.modules_dir,
            cache_dir: cli.cache_dir,
            web_dir: cli.web_dir,
            config_dir: cli.config_dir,
            brain_dir: cli.brain_dir,
            cockpit_dir: cli.cockpit_dir,
        },
    )?;
    let server = Server::bind(config).await?;
    server.serve(shutdown_signal()).await
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
