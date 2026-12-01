//! archentic core v0: holds the one conversation, routes events between surfaces and the thinker,
//! decides permissions (guardian), keeps the action log and serves its own MCP tools.
//!
//! The binary `archentic-core` is a thin wrapper around [`Server`]; tests start the same server on
//! an ephemeral port.

pub mod clock;
pub mod config;
pub mod guardian;
pub mod hub;
pub mod mcp;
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
        )?;
        info!(
            addr = %tcp.local_addr()?,
            socket = %config.socket.display(),
            data_dir = %config.data_dir.display(),
            timezone = config.timezone,
            conversation_id = hub.conversation_id(),
            version = hub::CORE_VERSION,
            "core starting"
        );
        let hub_task = tokio::spawn(hub.run(rx));

        let token = CancellationToken::new();
        let state = transport::AppState {
            hub: handle.clone(),
            shutdown: token.clone(),
            allowed_origins: std::sync::Arc::new(config.allowed_origins.clone()),
        };
        let mcp = mcp::service(
            handle.clone(),
            store,
            config.timezone.clone(),
            token.child_token(),
        );
        let app = Router::new()
            .route(protocol::EVENTS_PATH, get(transport::ws_handler))
            .nest_service(protocol::MCP_PATH, mcp)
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
