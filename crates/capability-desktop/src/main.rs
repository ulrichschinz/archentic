//! `archentic-desktop`: the desktop capability (MCP server). Settings: environment variables
//! (`ARCHENTIC_DESKTOP_*`, see `config.rs`) and the optional `~/.config/archentic/desktop.toml`.

use std::io::IsTerminal;

use anyhow::Result;
use archentic_desktop::{Server, config};
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "archentic-desktop",
    version,
    about = "archentic desktop: windows, workspaces, themes and text size as MCP tools"
)]
struct Cli {
    /// TCP address for MCP /mcp and /health (default 127.0.0.1:8892)
    #[arg(long, env = "ARCHENTIC_DESKTOP_ADDR")]
    addr: Option<String>,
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
    let config = config::Config::from_env(cli.addr)?;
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
