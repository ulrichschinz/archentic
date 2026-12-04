//! archentic capability `documents`: an MCP server (streamable HTTP, default
//! `127.0.0.1:8895/mcp`) for the person's letters and texts. A document is a Markdown file with
//! a TOML header in `~/.local/share/archentic/documents/<id>.md`; after every change the module
//! writes `<id>.html` (standalone, for a `document` card on the stage), on request `<id>.pdf`,
//! and it prints with `lp`.
//! Contract: `docs/project/contracts/step6-contract.md` ("Fähigkeit documents"), module rules:
//! `docs/MODULES.md`.

pub mod config;
pub mod document;
pub mod mcp;
pub mod output;
pub mod render;
pub mod store;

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
        let config = Arc::new(self.config);
        let store = Arc::new(store::Store::new(config.dir.clone()));
        let browser = output::find_browser(&config)
            .map(|b| b.display().to_string())
            .unwrap_or_else(|e| e);
        info!(
            addr = %self.listener.local_addr()?,
            version = mcp::VERSION,
            dir = %config.dir.display(),
            pdf_browser = browser,
            "documents starting"
        );
        let rendered = store.refresh_all().await;
        if rendered > 0 {
            info!(rendered, "outdated html pages rendered again");
        }

        let token = CancellationToken::new();
        let app = Router::new()
            .route(HEALTH_PATH, get(|| async { "ok" }))
            .nest_service(MCP_PATH, mcp::service(store, config, token.child_token()));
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
        info!("documents stopped");
        result
    }
}
