//! `archentic-files`: the files capability (MCP server). Settings: environment variables
//! (`ARCHENTIC_FILES_*`, see `config.rs`) and the optional `~/.config/archentic/files.toml`.
//!
//! Two helper subcommands: `find` runs one search on the command line (same arguments as the
//! tool, prints the answer and the time), `stamp-date` writes an EXIF date into a JPEG (for the
//! check E7; no exiftool needed).

use std::{io::IsTerminal, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, bail};
use archentic_files::{Server, config, exifdate, mcp, search};
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "archentic-files",
    version,
    about = "archentic files: find photos and documents by name and date (MCP tool)"
)]
struct Cli {
    /// TCP address for MCP /mcp and /health (default 127.0.0.1:8894)
    #[arg(long, env = "ARCHENTIC_FILES_ADDR")]
    addr: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run one search and print the answer (like the MCP tool `find`).
    Find {
        #[arg(long)]
        query: Option<String>,
        #[arg(long, value_enum, default_value = "any")]
        kind: KindArg,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        every_year: bool,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Write EXIF DateTimeOriginal into a JPEG, in place ("2025-12-24 18:00:00").
    StampDate { file: PathBuf, date: String },
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum KindArg {
    Photo,
    Document,
    Any,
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
    let config = config::Config::from_env(cli.addr);
    match cli.command {
        None => {
            let server = Server::bind(config).await?;
            server.serve(shutdown_signal()).await
        }
        Some(Command::Find {
            query,
            kind,
            from,
            to,
            every_year,
            limit,
        }) => {
            let args = mcp::FindArgs {
                query,
                kind: match kind {
                    KindArg::Photo => search::Kind::Photo,
                    KindArg::Document => search::Kind::Document,
                    KindArg::Any => search::Kind::Any,
                },
                from,
                to,
                every_year,
                limit,
            };
            let cache = Arc::new(search::MetaCache::default());
            match mcp::find(&config, cache, &args).await {
                Ok(text) => {
                    println!("{text}");
                    Ok(())
                }
                Err(e) => bail!(e),
            }
        }
        Some(Command::StampDate { file, date }) => {
            let taken = chrono::NaiveDateTime::parse_from_str(date.trim(), "%Y-%m-%d %H:%M:%S")
                .or_else(|_| {
                    chrono::NaiveDateTime::parse_from_str(date.trim(), "%Y:%m:%d %H:%M:%S")
                })
                .with_context(|| format!("cannot read the date '{date}' (YYYY-MM-DD HH:MM:SS)"))?;
            let jpeg =
                std::fs::read(&file).with_context(|| format!("cannot read {}", file.display()))?;
            let stamped = exifdate::stamp_jpeg(&jpeg, taken).map_err(anyhow::Error::msg)?;
            std::fs::write(&file, stamped)
                .with_context(|| format!("cannot write {}", file.display()))?;
            Ok(())
        }
    }
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
