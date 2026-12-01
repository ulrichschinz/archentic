//! The core's own MCP tools (streamable HTTP at `/mcp`), seen by the thinker as server `archentic`.

use std::{fmt::Write as _, sync::Arc};

use chrono::{TimeZone, Utc};
use protocol::ActionEntry;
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

use crate::{clock, hub::HubHandle, store::Store};

/// Name of the MCP server as the thinker registers it (`mcp__archentic__…`).
pub const SERVER_NAME: &str = "archentic";

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct NowArgs {
    /// IANA time zone, e.g. `America/New_York`. Without it: the machine's own time zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ActionLogArgs {
    /// How many of the latest entries (default 20, at most 200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Clone)]
pub struct CoreMcp {
    hub: HubHandle,
    store: Store,
    timezone: Arc<str>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl CoreMcp {
    pub fn new(hub: HubHandle, store: Store, timezone: &str) -> Self {
        Self {
            hub,
            store,
            timezone: timezone.into(),
            tool_router: Self::tool_router(),
        }
    }

    fn record(&self, tool: &str, input: serde_json::Value, ok: bool, reason: String) {
        self.hub.log_action(ActionEntry {
            ts_ms: clock::now_ms(),
            turn_id: None, // the hub fills in the running turn
            kind: "mcp".into(),
            tool: format!("mcp__{SERVER_NAME}__{tool}"),
            input,
            decision: "info".into(),
            reason: if ok {
                reason
            } else {
                format!("failed: {reason}")
            },
        });
    }

    /// Current date, time, weekday and time zone of this computer; optionally the time in another
    /// time zone.
    #[tool(
        description = "Current date, time, weekday and time zone of this computer. Optional `timezone` (IANA name such as America/New_York, Asia/Tokyo) gives the local time there. Use this for every question about time or date instead of guessing or searching the web."
    )]
    async fn now(&self, Parameters(args): Parameters<NowArgs>) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = now_text(&self.timezone, args.timezone.as_deref());
        self.record(
            "now",
            input,
            result.is_ok(),
            match &result {
                Ok(_) => "core tool".into(),
                Err(e) => e.clone(),
            },
        );
        result
    }

    /// The latest entries of the action log.
    #[tool(
        description = "The latest entries of the action log: which tools were used, which permissions were asked for and how the guardian decided. Use this when the person asks what you did. Optional `limit` (default 20)."
    )]
    async fn action_log(
        &self,
        Parameters(args): Parameters<ActionLogArgs>,
    ) -> Result<String, String> {
        let limit = args.limit.unwrap_or(20).clamp(1, 200);
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self
            .store
            .read_actions(limit)
            .map(|entries| format_entries(&entries, &self.timezone))
            .map_err(|e| format!("cannot read the action log: {e:#}"));
        let reason = match &result {
            Ok(_) => "core tool".into(),
            Err(e) => e.clone(),
        };
        self.record("action_log", input, result.is_ok(), reason);
        result
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for CoreMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, crate::hub::CORE_VERSION))
            .with_instructions(
                "Tools of the archentic core: `now` for date and time (also in other time zones), \
                 `action_log` for what Agent Archy did recently.",
            )
    }
}

/// Text answer of the `now` tool.
pub fn now_text(machine_tz: &str, wanted: Option<&str>) -> Result<String, String> {
    let machine = clock::now_in(machine_tz);
    let mut out = String::new();
    match wanted.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => {
            let tz = clock::parse_tz(name).ok_or_else(|| {
                format!("unknown time zone '{name}', use an IANA name such as America/New_York")
            })?;
            let there = Utc::now().with_timezone(&tz);
            let _ = writeln!(
                out,
                "In {name}: {} ({})",
                clock::german_long(&there),
                clock::rfc3339(&there)
            );
            let _ = writeln!(out, "UTC offset there: {}", there.format("%:z"));
            let _ = writeln!(
                out,
                "Here ({machine_tz}): {} ({})",
                clock::german_long(&machine),
                clock::rfc3339(&machine)
            );
        }
        None => {
            let _ = writeln!(
                out,
                "{} ({})",
                clock::german_long(&machine),
                clock::rfc3339(&machine)
            );
            let _ = writeln!(
                out,
                "Time zone: {machine_tz}, UTC offset {}",
                machine.format("%:z")
            );
        }
    }
    Ok(out.trim_end().to_string())
}

fn format_entries(entries: &[ActionEntry], tz: &str) -> String {
    if entries.is_empty() {
        return "The action log is empty.".into();
    }
    let tz = clock::parse_tz(tz).unwrap_or(chrono_tz::Europe::Berlin);
    let mut out = String::new();
    for e in entries {
        let when = Utc
            .timestamp_millis_opt(e.ts_ms as i64)
            .single()
            .map(|t| t.with_timezone(&tz).format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_default();
        let mut input = e.input.to_string();
        if input.chars().count() > 300 {
            input = input.chars().take(300).collect::<String>() + "…";
        }
        let _ = writeln!(
            out,
            "{when} {} {} {}: {input} ({})",
            e.kind, e.tool, e.decision, e.reason
        );
    }
    out.trim_end().to_string()
}

/// The tower service mounted at `/mcp`.
pub fn service(
    hub: HubHandle,
    store: Store,
    timezone: String,
    shutdown: CancellationToken,
) -> StreamableHttpService<CoreMcp, LocalSessionManager> {
    StreamableHttpService::new(
        move || Ok(CoreMcp::new(hub.clone(), store.clone(), &timezone)),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(shutdown),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_in_new_york() {
        let t = now_text("Europe/Berlin", Some("America/New_York")).unwrap();
        assert!(t.starts_with("In America/New_York: "), "{t}");
        assert!(t.contains("Here (Europe/Berlin)"));
    }

    #[test]
    fn now_here() {
        let t = now_text("Europe/Berlin", None).unwrap();
        assert!(t.contains("Time zone: Europe/Berlin"));
    }

    #[test]
    fn bad_timezone() {
        assert!(now_text("Europe/Berlin", Some("Mars/Olympus")).is_err());
    }
}
