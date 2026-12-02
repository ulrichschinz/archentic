//! archentic-audio: the ears and voice of Agent Archy.
//!
//! Connects to the core as surface `audio` (Unix socket by default, `--core`/`ARCHENTIC_CORE`
//! for another socket or a WebSocket URL), records while the talk key is held, sends the
//! recording to `stt`, and speaks the answer through `tts` and PipeWire.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use archentic_audio::config::{AudioConfig, default_config_path};
use archentic_audio::conn::Endpoint;
use archentic_audio::engine::{Engine, EngineOpts};
use archentic_audio::service;
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "archentic-audio",
    version,
    about = "archentic audio service (surface `audio`)"
)]
struct Cli {
    /// Core endpoint: Unix socket path (`unix:` prefix optional) or `ws://…/events`.
    /// Default: $XDG_RUNTIME_DIR/archentic/core.sock.
    #[arg(long, env = "ARCHENTIC_CORE")]
    core: Option<String>,
    /// Settings file. Default: ~/.config/archentic/audio.toml (missing file: defaults).
    #[arg(long, env = "ARCHENTIC_AUDIO_CONFIG")]
    config: Option<PathBuf>,
    /// Run without PipeWire: no recording, nothing is played (listen_file and play:false work).
    #[arg(long)]
    no_pipewire: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();
    let cli = Cli::parse();
    let config_path = cli.config.unwrap_or_else(default_config_path);
    let cfg = match AudioConfig::load(&config_path) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("{e:#}; using the defaults");
            AudioConfig::default()
        }
    };
    let endpoint = Endpoint::parse(cli.core.as_deref());
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        config = %config_path.display(),
        core = %endpoint,
        voice = %cfg.voice,
        speed = cfg.speed,
        stt = %cfg.stt_endpoint(),
        tts = %cfg.tts_endpoint(),
        "archentic-audio starting"
    );
    let opts = EngineOpts {
        input: cfg.input.clone(),
        output: cfg.output.clone(),
        latency: cfg.latency.clone(),
        preroll_ms: cfg.preroll_ms,
        max_record_s: cfg.max_record_s,
        gain: cfg.gain,
    };
    let (ev_tx, ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let engine = Arc::new(if cli.no_pipewire {
        Engine::detached(opts)
    } else {
        Engine::start(opts, ev_tx)
    });

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop_engine = engine.clone();
    tokio::select! {
        _ = service::run_watching(cfg, Some(config_path), endpoint, engine, ev_rx) => {}
        _ = term.recv() => tracing::info!("SIGTERM, stopping"),
        _ = tokio::signal::ctrl_c() => tracing::info!("interrupted, stopping"),
    }
    stop_engine.stop_playback();
    Ok(())
}
