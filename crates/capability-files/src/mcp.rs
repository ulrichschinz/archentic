//! The MCP tool of the files module. The core offers it to the thinker as `files_find`.

use std::{path::PathBuf, sync::Arc};

use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::{
    config::{self, Config, Settings},
    names::NameQuery,
    search::{self, DateFilter, Kind, MetaCache, Query},
};

pub const SERVER_NAME: &str = "files";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const DEFAULT_LIMIT: usize = 60;
pub const MAX_LIMIT: usize = 500;

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct FindArgs {
    /// Words that must all occur in the file or folder name ("Weihnachten", "Rente Brief").
    /// Case, umlaut spellings (ä/ae) and separators do not matter. Leave it out to search by
    /// date only ("Fotos von Weihnachten" is a date, not a name: use from/to with every_year).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// `photo`, `document` or `any` (default).
    #[serde(default)]
    pub kind: Kind,
    /// First day, YYYY-MM-DD, inclusive. Photos count by the day they were taken (EXIF),
    /// everything else by the last change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Last day, YYYY-MM-DD, inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// true: only month and day of from/to count, in every year (Christmas = from 2025-12-24
    /// to 2025-12-26 with every_year).
    #[serde(default)]
    pub every_year: bool,
    /// At most this many results (default 60, at most 500), oldest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Clone)]
pub struct FilesMcp {
    config: Arc<Config>,
    cache: Arc<MetaCache>,
    tool_router: ToolRouter<Self>,
}

/// Runs one search with the settings as they are now.
pub async fn find(config: &Config, cache: Arc<MetaCache>, a: &FindArgs) -> Result<String, String> {
    let from = a.from.as_deref().map(search::parse_day).transpose()?;
    let to = a.to.as_deref().map(search::parse_day).transpose()?;
    if let (Some(f), Some(t), false) = (from, to, a.every_year)
        && f > t
    {
        return Err(format!("'from' ({f}) is after 'to' ({t})"));
    }
    let settings = Settings::load(&config.settings_file)?;
    let roots: Vec<PathBuf> = settings
        .roots
        .iter()
        .map(|r| config::expand_home(r, &config.home))
        .collect();
    let mut blocked = config::secret_dirs(&config.guardian_file, &config.home);
    blocked.extend(
        settings
            .exclude
            .iter()
            .map(|r| config::expand_home(r, &config.home)),
    );
    let q = Query {
        name: NameQuery::new(a.query.as_deref()),
        kind: a.kind,
        dates: DateFilter::new(from, to, a.every_year),
        limit: a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT),
    };
    let outcome = tokio::task::spawn_blocking(move || search::search(&roots, &blocked, &q, &cache))
        .await
        .map_err(|e| format!("search failed: {e}"))?;
    info!(
        total = outcome.total,
        files = outcome.files_seen,
        ms = outcome.elapsed_ms as u64,
        "search done"
    );
    Ok(outcome.render())
}

#[tool_router]
impl FilesMcp {
    pub fn new(config: Arc<Config>, cache: Arc<MetaCache>) -> Self {
        Self {
            config,
            cache,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Find the person's photos and documents by name and/or date in their usual folders (Bilder, Dokumente, Downloads, Schreibtisch, …). Photos are dated by when they were taken (EXIF), other files by their last change. \"Fotos von Weihnachten\" = kind photo, from 2025-12-24, to 2025-12-26, every_year true. Result: one line per file with date, kind, size, pixel size and absolute path, oldest first; put photos on the stage as a `gallery` card with these paths. Read-only; hidden folders and secrets are never searched."
    )]
    async fn find(&self, Parameters(a): Parameters<FindArgs>) -> Result<String, String> {
        let r = find(&self.config, self.cache.clone(), &a).await;
        match &r {
            Ok(_) => info!(tool = "find", ok = true, "tool done"),
            Err(e) => warn!(tool = "find", ok = false, error = %e, "tool done"),
        }
        r
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for FilesMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, VERSION))
            .with_instructions(
                "Finds the person's photos and documents by name and date. Read-only.",
            )
    }
}

/// The tower service mounted at `/mcp`.
pub fn service(
    config: Arc<Config>,
    cache: Arc<MetaCache>,
    shutdown: CancellationToken,
) -> StreamableHttpService<FilesMcp, LocalSessionManager> {
    StreamableHttpService::new(
        move || Ok(FilesMcp::new(config.clone(), cache.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(shutdown),
    )
}
