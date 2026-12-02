//! The MCP tool of the vision module. The core offers it to the thinker as `vision_look`.

use std::sync::Arc;

use base64::Engine as _;
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::look::Camera;

pub const SERVER_NAME: &str = "vision";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct LookArgs {
    /// What the person wants to know or shows, in a few words ("Brief", "Was ist das?"). Only
    /// noted with the result; the camera takes the same picture either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_hint: Option<String>,
}

#[derive(Clone)]
pub struct VisionMcp {
    camera: Arc<Camera>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl VisionMcp {
    pub fn new(camera: Arc<Camera>) -> Self {
        Self {
            camera,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Take one picture with the webcam in front of the person and look at it. Use it when the person says \"Schau mal\", \"Was ist das?\", \"Was wollen die von mir?\" or holds something up (a letter, a pack of pills, a device) and nothing else on the screen is meant. Returns the picture as an image plus its file path, which you can put on the stage as an `image` card. The camera runs only for this one picture (about 1-2 s); nothing is recorded."
    )]
    async fn look(&self, Parameters(a): Parameters<LookArgs>) -> CallToolResult {
        match self.camera.look().await {
            Ok(p) => {
                info!(
                    tool = "look",
                    ok = true,
                    path = %p.path.display(),
                    width = p.width,
                    height = p.height,
                    bytes = p.jpeg.len(),
                    brightness = ?p.brightness,
                    "tool done"
                );
                let data = base64::engine::general_purpose::STANDARD.encode(&p.jpeg);
                CallToolResult::success(vec![
                    ContentBlock::text(p.note(a.prompt_hint.as_deref())),
                    ContentBlock::image(data, "image/jpeg"),
                ])
            }
            Err(e) => {
                warn!(tool = "look", ok = false, error = %e, "tool done");
                CallToolResult::error(vec![ContentBlock::text(e)])
            }
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for VisionMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, VERSION))
            .with_instructions(
                "The eyes of this computer: one picture from the webcam on request, returned as \
                 an image and a file path.",
            )
    }
}

/// The tower service mounted at `/mcp`.
pub fn service(
    camera: Arc<Camera>,
    shutdown: CancellationToken,
) -> StreamableHttpService<VisionMcp, LocalSessionManager> {
    StreamableHttpService::new(
        move || Ok(VisionMcp::new(camera.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(shutdown),
    )
}
