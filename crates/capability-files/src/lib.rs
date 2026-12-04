//! archentic capability `files`: an MCP server (streamable HTTP, default
//! `127.0.0.1:8894/mcp`) with the tool `find`: photos and documents by name and date.
//! Contract: `docs/project/contracts/step6-contract.md` ("Fähigkeit files"), module rules: `docs/MODULES.md`.

pub mod config;
pub mod exifdate;
pub mod mcp;
pub mod names;
pub mod search;

use std::{future::Future, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use axum::{Router, routing::get};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub const MCP_PATH: &str = "/mcp";
pub const HEALTH_PATH: &str = "/health";

pub struct Server {
    listener: TcpListener,
    config: config::Config,
}

impl Server {
    pub async fn bind(config: config::Config) -> Result<Self> {
        let listener = TcpListener::bind(&config.addr)
            .await
            .with_context(|| format!("cannot listen on {}", config.addr))?;
        Ok(Self { listener, config })
    }

    pub fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        self.listener.local_addr()
    }

    pub async fn serve(self, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        let c = Arc::new(self.config);
        info!(
            addr = %self.listener.local_addr()?,
            version = mcp::VERSION,
            settings = %c.settings_file.display(),
            "files starting"
        );
        let token = CancellationToken::new();
        let cache = Arc::new(search::MetaCache::default());
        let app = Router::new()
            .route(HEALTH_PATH, get(|| async { "ok" }))
            .nest_service(MCP_PATH, mcp::service(c, cache, token.child_token()));
        let t = token.clone();
        tokio::spawn(async move {
            shutdown.await;
            info!("shutting down");
            t.cancel();
        });
        let http =
            axum::serve(self.listener, app).with_graceful_shutdown(token.clone().cancelled_owned());
        let result = tokio::select! {
            r = http => r.map_err(anyhow::Error::from),
            _ = async { token.cancelled().await; tokio::time::sleep(Duration::from_secs(3)).await } => {
                warn!("connections did not close in time");
                Ok(())
            }
        };
        info!("files stopped");
        result
    }
}
