//! archentic core v0: holds the one conversation, routes events between surfaces and the thinker,
//! decides permissions (guardian), keeps the action log and serves its own MCP tools.
//!
//! The binary `archentic-core` is a thin wrapper around [`Server`]; tests start the same server on
//! an ephemeral port.

pub mod clock;
pub mod config;
pub mod dream;
pub mod guardian;
pub mod hub;
pub mod mcp;
pub mod memory;
pub mod modules;
pub mod notices;
pub mod ownfiles;
pub mod persona;
pub mod requests;
pub mod risk;
pub mod settings;
pub mod snapshot;
pub mod speech;
pub mod stage;
pub mod store;
pub mod transport;
pub mod working;

use std::{future::Future, net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use axum::{Router, routing::get};
use tokio::net::{TcpListener, UnixListener};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub use config::Config;

/// A bound but not yet running core.
pub struct Server {
    config: Config,
    tcp: TcpListener,
    unix: UnixListener,
}

impl Server {
    /// Bind the TCP address and the Unix socket.
    pub async fn bind(config: Config) -> Result<Self> {
        let tcp = TcpListener::bind(config.addr)
            .await
            .with_context(|| format!("bind {}", config.addr))?;
        let unix = transport::bind_unix(&config.socket)
            .with_context(|| format!("bind {}", config.socket.display()))?;
        Ok(Self { config, tcp, unix })
    }

    /// The actual TCP address (useful with port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.tcp
            .local_addr()
            .expect("bound listener has an address")
    }

    pub fn socket_path(&self) -> PathBuf {
        self.config.socket.clone()
    }

    /// Run until `shutdown` completes, then close everything and remove the socket file.
    pub async fn serve(self, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        let Self { config, tcp, unix } = self;
        let store = store::Store::open(&config.data_dir)?;
        let (handle, rx) = hub::channel();
        let hub = hub::Hub::new(
            store.clone(),
            config.timezone.clone(),
            config.cancel_grace,
            handle.clone(),
        )?
        .with_speak_text_turns(config.speak_text_turns)
        .with_agenda_config(config.agenda.clone())
        .with_snapshotter(if config.snapshots {
            let snapper = snapshot::Snapper::with_retention(config.snapshot_retention);
            // two pots: take older snapshots out of snapper's cleanup, prune Archy's own
            snapshot::spawn_startup_maintenance(
                config.snapshot_retention,
                snapper.prune_gate.clone(),
            );
            std::sync::Arc::new(snapper)
        } else {
            warn!("snapshots are turned off (core.toml): changes run without a safety net");
            std::sync::Arc::new(snapshot::NoSnapshots)
        });
        info!(
            addr = %tcp.local_addr()?,
            socket = %config.socket.display(),
            data_dir = %config.data_dir.display(),
            timezone = config.timezone,
            conversation_id = hub.conversation_id(),
            version = hub::CORE_VERSION,
            "core starting"
        );
        // step 7: memory and personas, shared by the hub (context, status) and the MCP tools
        let memory = std::sync::Arc::new(memory::Memory::new(&config.data_dir, &config.timezone));
        let personas = std::sync::Arc::new(persona::Personas::new(&config.config_dir));
        let hub = hub.with_personal(memory.clone(), personas.clone());
        let stage_files = hub.stage_files();
        let hub_task = tokio::spawn(hub.run(rx));

        let token = CancellationToken::new();
        let state = transport::AppState {
            hub: handle.clone(),
            shutdown: token.clone(),
            allowed_origins: std::sync::Arc::new(config.allowed_origins.clone()),
        };
        let modules = modules::Modules::new(handle.clone());
        if let Some(dir) = config.modules_dir.clone() {
            tokio::spawn(modules::run(
                modules.clone(),
                dir,
                config.modules_poll,
                token.child_token(),
            ));
        }
        let mcp = mcp::service(
            handle.clone(),
            store,
            config.timezone.clone(),
            modules,
            config.config_dir.clone(),
            memory,
            personas,
            token.child_token(),
        );
        // the stage (step 6): its page, its files, and a look at its documents every 500 ms
        let thumbs_dir = config.cache_dir.join("thumbs");
        {
            let dir = thumbs_dir.clone();
            tokio::task::spawn_blocking(move || {
                let n = stage::prune_thumbs(&dir, stage::THUMB_MAX_AGE);
                if n > 0 {
                    info!(removed = n, "old thumbnails removed");
                }
            });
        }
        if let Some(dir) = &config.web_dir {
            info!(dir = %dir.display(), "stage page served from disk");
        }
        let stage_web = stage::router(stage::WebState {
            files: stage_files,
            web_dir: config.web_dir.clone(),
            thumbs_dir,
            no_thumb_cache: std::sync::Arc::new(stage::no_thumb_cache_dirs(&config.cache_dir)),
            allowed_origins: std::sync::Arc::new(config.allowed_origins.clone()),
        });
        {
            let handle = handle.clone();
            let token = token.child_token();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(stage::DOCUMENT_POLL);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = tick.tick() => handle.send(hub::HubMsg::StageTick),
                        _ = token.cancelled() => break,
                    }
                }
            });
        }
        // step 7: due requests and notices, every second
        {
            let handle = handle.clone();
            let token = token.child_token();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = tick.tick() => handle.send(hub::HubMsg::AgendaTick),
                        _ = token.cancelled() => break,
                    }
                }
            });
        }
        let app = Router::new()
            .route(protocol::EVENTS_PATH, get(transport::ws_handler))
            .nest_service(protocol::MCP_PATH, mcp)
            .nest_service("/stage", stage_web)
            .with_state(state);

        let unix_task = tokio::spawn(transport::serve_unix(unix, handle, token.clone()));
        let t = token.clone();
        tokio::spawn(async move {
            shutdown.await;
            info!("shutting down");
            t.cancel();
        });

        let http = axum::serve(tcp, app).with_graceful_shutdown(token.clone().cancelled_owned());
        let result = tokio::select! {
            r = http => r.map_err(anyhow::Error::from),
            _ = async { token.cancelled().await; tokio::time::sleep(Duration::from_secs(3)).await } => {
                warn!("connections did not close in time");
                Ok(())
            }
        };
        unix_task.abort();
        hub_task.abort();
        if let Err(e) = std::fs::remove_file(&config.socket)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warn!("cannot remove socket: {e}");
        }
        info!("core stopped");
        result
    }
}
