//! archentic capability `desktop`: an MCP server (streamable HTTP, default
//! `127.0.0.1:8892/mcp`) with tools for windows, workspaces, themes and text size.
//! Contract: `docs/project/contracts/step5-contract.md` ("Fähigkeit desktop"), module rules: `docs/MODULES.md`.

pub mod config;
pub mod desktop;
pub mod hypr;
pub mod mcp;
pub mod names;
pub mod run;
pub mod textscale;
pub mod theme;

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
        let c = self.config;
        let token = CancellationToken::new();
        let desktop = desktop::Desktop::new(hypr::Hypr::new(c.paths.hyprctl.clone()));
        let themes = theme::Themes::new(c.paths.theme.clone());
        let text = Arc::new(textscale::TextScale::new(
            c.paths.clone(),
            c.settings.clone(),
        ));
        info!(
            addr = %self.listener.local_addr()?,
            version = mcp::VERSION,
            ghostty_scaling = ?c.settings.ghostty_scaling,
            base_file = %c.paths.base_file.display(),
            "desktop starting"
        );

        // A Brave zoom change waits until Brave is closed.
        if c.settings.brave {
            let text = text.clone();
            let t = token.clone();
            let every = c.settings.brave_poll();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = t.cancelled() => break,
                        _ = tokio::time::sleep(every) => {}
                    }
                    if let Some(line) = text.apply_pending_brave().await {
                        info!("{line}");
                    }
                }
            });
        }

        let app = Router::new()
            .route(HEALTH_PATH, get(|| async { "ok" }))
            .nest_service(
                MCP_PATH,
                mcp::service(desktop, themes, text, token.child_token()),
            );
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
        info!("desktop stopped");
        result
    }
}
