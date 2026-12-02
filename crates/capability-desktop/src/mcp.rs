//! The MCP tools of the desktop module. The core offers them to the thinker as `desktop_<tool>`.

use std::sync::Arc;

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
    desktop::{ArrangeMode, Desktop, WorkspaceArg},
    textscale::TextScale,
    theme::Themes,
};

pub const SERVER_NAME: &str = "desktop";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ArrangeArgs {
    /// `stacked`: all windows of the workspace behind each other as tabs, one visible at a time
    /// ("leg die Fenster hintereinander", "stapeln", "Tabs"). `tiled`: side by side again (undoes
    /// stacked, floating and fullscreen). `fullscreen`: one window fills the screen. `float`: one
    /// window floats above the others.
    pub mode: ArrangeMode,
    /// Workspace number or name; default: the one the person is looking at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceArg>,
    /// For `fullscreen`/`float`: which window (program like "Brave", "Terminal", part of the
    /// title, or an address from `windows`); default: the last used window of the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WindowArgs {
    /// Program ("Brave", "Terminal", "OBS"), part of the window title, or an address (`0x…`)
    /// from `windows`. Several matches: the most recently used one.
    pub window: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct MoveArgs {
    /// Program ("Brave", "Terminal"), part of the window title, or an address from `windows`.
    pub window: String,
    /// Target workspace number (1–99, may be empty) or the name of an existing workspace.
    pub workspace: WorkspaceArg,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ThemeSetArgs {
    /// Theme name as the person said it; case, umlauts, spaces and small slips do not matter
    /// ("Sol", "Space Jet", "Fragmenträumer").
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct TextScaleSetArgs {
    /// Factor relative to the remembered base size, 0.75–2.0. 1.0 restores everything.
    /// "bigger" = current factor × 1.25, "smaller" = current factor ÷ 1.25.
    pub factor: f64,
}

#[derive(Clone)]
pub struct DesktopMcp {
    desktop: Desktop,
    themes: Themes,
    text: Arc<TextScale>,
    tool_router: ToolRouter<Self>,
}

fn logged(tool: &str, r: Result<String, String>) -> Result<String, String> {
    match &r {
        Ok(_) => info!(tool, ok = true, "tool done"),
        Err(e) => warn!(tool, ok = false, error = %e, "tool done"),
    }
    r
}

#[tool_router]
impl DesktopMcp {
    pub fn new(desktop: Desktop, themes: Themes, text: Arc<TextScale>) -> Self {
        Self {
            desktop,
            themes,
            text,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "List the open windows: program (class), title, workspace, screen, which one has the focus, floating/fullscreen, and whether it sits in a stacked group. Use it to answer what is open or to find a window before focusing or moving it. Read-only."
    )]
    async fn windows(&self) -> Result<String, String> {
        logged("windows", self.desktop.windows().await)
    }

    #[tool(
        description = "List the workspaces with their screen, how many windows each has and which programs, and which workspace the person is looking at. Read-only."
    )]
    async fn workspaces(&self) -> Result<String, String> {
        logged("workspaces", self.desktop.workspaces().await)
    }

    #[tool(
        description = "Arrange windows. mode `stacked` puts all windows of a workspace behind each other as tabs (\"Leg die Fenster hier hintereinander\"), `tiled` puts them side by side again, `fullscreen` makes one window fill the screen, `float` lets one window float. Without `workspace` it acts where the person is looking."
    )]
    async fn arrange(&self, Parameters(a): Parameters<ArrangeArgs>) -> Result<String, String> {
        logged(
            "arrange",
            self.desktop
                .arrange(a.mode, a.workspace.as_ref(), a.window.as_deref())
                .await,
        )
    }

    #[tool(
        description = "Bring a window to the front and give it the keyboard focus, switching to its workspace (\"Zeig mir Brave\", \"Geh zum Terminal\")."
    )]
    async fn focus(&self, Parameters(a): Parameters<WindowArgs>) -> Result<String, String> {
        logged("focus", self.desktop.focus(&a.window).await)
    }

    #[tool(
        description = "Move a window to another workspace (\"Schieb Brave auf Arbeitsfläche 3\"). The person stays on their current workspace."
    )]
    async fn move_to_workspace(
        &self,
        Parameters(a): Parameters<MoveArgs>,
    ) -> Result<String, String> {
        logged(
            "move_to_workspace",
            self.desktop
                .move_to_workspace(&a.window, &a.workspace)
                .await,
        )
    }

    #[tool(
        description = "List the desktop themes (wallpaper plus matching colours for windows, bar, launcher, terminal and lock screen) and which one is active. Read-only."
    )]
    async fn themes(&self) -> Result<String, String> {
        logged("themes", self.themes.describe().await)
    }

    #[tool(
        description = "Switch the desktop theme (wallpaper and colours everywhere). The name is matched tolerantly; call `themes` first if unsure which exist."
    )]
    async fn theme_set(&self, Parameters(a): Parameters<ThemeSetArgs>) -> Result<String, String> {
        logged("theme_set", self.themes.set(&a.name).await)
    }

    #[tool(
        description = "Current text size factor and its parts: GTK programs, ghostty terminal, Brave default zoom, archentic shell strip. Use it before text_scale_set to know the current factor. Read-only."
    )]
    async fn text_scale(&self) -> Result<String, String> {
        logged("text_scale", self.text.status().await)
    }

    #[tool(
        description = "Make text bigger or smaller everywhere at once: GTK programs, the ghostty terminal, Brave's default zoom and the archentic shell strip. `factor` is relative to the remembered base size (0.75–2.0); \"bigger\" = current factor × 1.25 (read it with text_scale), \"smaller\" = ÷ 1.25, 1.0 puts everything back. The answer says what changed where and what only applies after a restart."
    )]
    async fn text_scale_set(
        &self,
        Parameters(a): Parameters<TextScaleSetArgs>,
    ) -> Result<String, String> {
        logged("text_scale_set", self.text.set(a.factor).await)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DesktopMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, VERSION))
            .with_instructions(
                "Desktop of this computer (Hyprland): windows and workspaces, arranging windows, \
                 themes, and text size everywhere. Answers are German and can be passed on.",
            )
    }
}

/// The tower service mounted at `/mcp`.
pub fn service(
    desktop: Desktop,
    themes: Themes,
    text: Arc<TextScale>,
    shutdown: CancellationToken,
) -> StreamableHttpService<DesktopMcp, LocalSessionManager> {
    StreamableHttpService::new(
        move || {
            Ok(DesktopMcp::new(
                desktop.clone(),
                themes.clone(),
                text.clone(),
            ))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(shutdown),
    )
}
