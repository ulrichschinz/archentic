//! `archentic-vision`: the vision capability (MCP server). Settings: environment variables
//! (`ARCHENTIC_VISION_*`, see `config.rs`) and the optional `~/.config/archentic/vision.toml`,
//! read again on every picture.

use std::io::IsTerminal;

use anyhow::Result;
use archentic_vision::{Server, config};
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "archentic-vision",
    version,
    about = "archentic vision: one picture from the webcam as an MCP tool"
)]
struct Cli {
    /// TCP address for MCP /mcp and /health (default 127.0.0.1:8893)
    #[arg(long, env = "ARCHENTIC_VISION_ADDR")]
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
    let server = Server::bind(config::Config::from_env(cli.addr)).await?;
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
