//! The core's own MCP tools (streamable HTTP at `/mcp`), seen by the thinker as server `archentic`.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{TimeZone, Utc};
use protocol::ActionEntry;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, tool::ToolCallContext, wrapper::Parameters},
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, Implementation, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ResultType, ServerCapabilities, ServerConfig,
        Tool,
    },
    service::{NotificationContext, RequestContext},
    tool, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    clock,
    hub::HubHandle,
    modules::Modules,
    settings,
    snapshot::{self, Layout, SnapshotInfo},
    stage::{ShowArgs, StageOp, UpdateArgs},
    store::Store,
};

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

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct SnapshotsArgs {
    /// A file or folder (absolute or starting with ~): in which snapshots it exists, and how big
    /// and old it is there. Without it: the latest snapshots of root and home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// How many snapshots per configuration (default 10, at most 50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct RestoreArgs {
    /// The file or folder to bring back, at its original place (absolute or starting with ~).
    pub path: String,
    /// Snapshot number (from the `snapshots` tool). Without it: the newest snapshot in which the
    /// path exists and differs from the current version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<u64>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct SettingsArgs {
    /// `get` (show all) or `set`.
    pub action: String,
    /// For `set`: `voice` (TTS voice name, e.g. serena, vivian) or `speed` (speaking speed,
    /// 0.5 to 2.0, 1.0 is normal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// For `set`: the new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct NoArgs {}

#[derive(Clone)]
pub struct CoreMcp {
    hub: HubHandle,
    store: Store,
    timezone: Arc<str>,
    layout: Arc<Layout>,
    /// `~/.config/archentic` (for `audio.toml`).
    config_dir: Arc<Path>,
    /// Tools of the connected capability modules (`<module>_<tool>`).
    modules: Option<Arc<Modules>>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl CoreMcp {
    pub fn new(hub: HubHandle, store: Store, timezone: &str) -> Self {
        Self::with_paths(
            hub,
            store,
            timezone,
            Layout::machine(),
            crate::config::config_dir(),
        )
    }

    /// With explicit snapshot layout and settings directory (tests).
    pub fn with_paths(
        hub: HubHandle,
        store: Store,
        timezone: &str,
        layout: Layout,
        config_dir: PathBuf,
    ) -> Self {
        Self {
            hub,
            store,
            timezone: timezone.into(),
            layout: Arc::new(layout),
            config_dir: config_dir.into(),
            modules: None,
            tool_router: Self::tool_router(),
        }
    }

    /// Also offer the tools of the connected modules.
    pub fn with_modules(mut self, modules: Arc<Modules>) -> Self {
        self.modules = Some(modules);
        self
    }

    fn record_result(&self, tool: &str, input: serde_json::Value, result: &Result<String, String>) {
        let reason = match result {
            Ok(_) => "core tool".into(),
            Err(e) => e.clone(),
        };
        self.record(tool, input, result.is_ok(), reason);
    }

    fn record(&self, tool: &str, input: serde_json::Value, ok: bool, reason: String) {
        self.hub.log_action(ActionEntry {
            risk: None,
            snapshots: Vec::new(),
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
        description = "Current date, time, weekday and time zone of this computer. Optional `timezone` (IANA name such as America/New_York, Asia/Tokyo) gives the local time there. The context line of every message already has the current time with its UTC offset and time zone; use this tool when that is not enough (e.g. unsure about the offset or daylight saving time of another zone), never search the web for the time."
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

    /// Snapshots of root and home, or where a file exists in them.
    #[tool(
        description = "List the snapshots of this computer (snapper configs root for / and home for /home), newest first, with number, time and description. Archy's own ones are taken automatically before the first change of every turn and are described `archentic <turn>: <tool>`. With `path`: in which snapshots that file or folder exists, with size and modification time there. Use this when the person wants something undone or a deleted or broken file back, then restore it with `restore_from_snapshot`."
    )]
    async fn snapshots(
        &self,
        Parameters(args): Parameters<SnapshotsArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.snapshots_text(&args).await;
        let reason = match &result {
            Ok(_) => "core tool".into(),
            Err(e) => e.clone(),
        };
        self.record("snapshots", input, result.is_ok(), reason);
        result
    }

    /// Bring a file or folder back from a snapshot.
    #[tool(
        description = "Bring a file or folder back from a snapshot to its original place (also system files under /, with sudo). Without `snapshot`: the newest snapshot in which it exists and differs from what is there now. A current version is not lost: it is moved to `<path>.archentic-<time>` first. A snapshot is taken before, like for every change. Use after `snapshots` when the person wants a deleted or changed file back (\"Hol die Datei zurück\", \"Mach das rückgängig\")."
    )]
    async fn restore_from_snapshot(
        &self,
        Parameters(args): Parameters<RestoreArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.restore(&args, input.clone()).await;
        let reason = match &result {
            Ok(t) => t.clone(),
            Err(e) => e.clone(),
        };
        self.record("restore_from_snapshot", input, result.is_ok(), reason);
        result
    }

    /// Agent Archy's own settings: voice and speaking speed.
    #[tool(
        description = "Agent Archy's own settings in ~/.config/archentic/audio.toml: `voice` (TTS voice, e.g. serena, vivian, ono_anna, sohee) and `speed` (speaking speed 0.5 to 2.0, 1.0 normal; \"sprich langsamer\" means lower it, e.g. by 0.15). `action` = `get` shows them, `set` changes one (`key`, `value`). The audio service picks the change up within a second."
    )]
    async fn settings(&self, Parameters(args): Parameters<SettingsArgs>) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.settings_impl(&args, input.clone()).await;
        let reason = match &result {
            Ok(t) => t.clone(),
            Err(e) => e.clone(),
        };
        self.record("settings", input, result.is_ok(), reason);
        result
    }

    /// Put cards on the stage in the middle of the screen.
    #[tool(
        description = "Show things large in the middle of the screen (the stage) instead of reading them out: say one sentence and put the rest here. Cards: `choice` (2 to 6 numbered possibilities, `label` + optional `detail`, optional `path` of a picture; the person picks by number, \"den zweiten\", or by click, which starts a turn \"Ich nehme Nummer 2: …\"), `gallery` (1 to 60 pictures, `path` each, optional `label`), `image` (one picture), `document` (one HTML file, e.g. a letter from the documents module; when the file changes the stage reloads it and highlights what changed), `text` (a few short sentences, Markdown). Paths must be absolute files on this computer. `mode` = `replace` (default) or `add`; at most 6 cards. Returns the card ids. What is on the stage is in the context line of every turn."
    )]
    async fn stage_show(&self, Parameters(args): Parameters<ShowArgs>) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.stage(StageOp::Show(args)).await;
        self.record_result("stage_show", input, &result);
        result
    }

    /// Change one card on the stage.
    #[tool(
        description = "Change one card on the stage: `card_id` and only the fields to change (`title`, `text`, `items` replaces all items, `page` shows that picture of a gallery large, `chosen` marks a choice as chosen, 0-based). After the person chose (\"den zweiten\"), set `chosen` and go on."
    )]
    async fn stage_update(
        &self,
        Parameters(args): Parameters<UpdateArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.stage(StageOp::Update(args)).await;
        self.record_result("stage_update", input, &result);
        result
    }

    /// Empty the stage.
    #[tool(
        description = "Empty the stage (\"Mach das weg\", \"Danke, fertig\"). Otherwise the cards stay while they are needed."
    )]
    async fn stage_clear(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.stage(StageOp::Clear).await;
        self.record_result("stage_clear", serde_json::json!({}), &result);
        result
    }

    /// What is on the stage.
    #[tool(
        description = "What is on the stage now: the cards (with ids, items, page, chosen, version) and a short German summary (the same as in the context line)."
    )]
    async fn stage_state(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.stage(StageOp::State).await;
        self.record_result("stage_state", serde_json::json!({}), &result);
        result
    }
}

impl CoreMcp {
    fn expand(&self, path: &str) -> Result<PathBuf, String> {
        let path = path.trim();
        let home = &self.layout.user_home;
        let p = if path == "~" {
            home.clone()
        } else if let Some(rest) = path.strip_prefix("~/") {
            home.join(rest)
        } else {
            PathBuf::from(path)
        };
        if !p.is_absolute() {
            return Err(format!(
                "{path} is not an absolute path (start with / or ~)"
            ));
        }
        Ok(p)
    }

    async fn snapshots_text(&self, args: &SnapshotsArgs) -> Result<String, String> {
        let limit = args.limit.unwrap_or(10).clamp(1, 50);
        let mut out = String::new();
        let Some(path) = args.path.as_deref().filter(|p| !p.trim().is_empty()) else {
            for config in snapshot::CONFIGS {
                let mut list = snapshot::list(config).await?;
                list.reverse();
                let _ = writeln!(out, "{config} ({} snapshots, newest first):", list.len());
                for s in list.iter().take(limit) {
                    let _ = writeln!(out, "  {}", describe(s));
                }
            }
            return Ok(out.trim_end().to_string());
        };
        let path = self.expand(path)?;
        let (config, rel) = self.layout.locate(&path);
        let mut list = snapshot::list(config).await?;
        list.reverse();
        list.truncate(limit);
        let paths: Vec<PathBuf> = list
            .iter()
            .map(|s| self.layout.in_snapshot(config, s.number, &rel))
            .collect();
        let states = snapshot::stat_many(&paths, self.layout.sudo).await;
        let now = snapshot::stat_many(std::slice::from_ref(&path), self.layout.sudo)
            .await
            .pop()
            .flatten();
        let _ = writeln!(
            out,
            "{} now: {}",
            path.display(),
            now.as_ref()
                .map(|st| self.state_text(st))
                .unwrap_or_else(|| "does not exist".into())
        );
        let _ = writeln!(out, "In the {config} snapshots (newest first):");
        for (s, st) in list.iter().zip(&states) {
            let what = match st {
                Some(st) => {
                    let same = now
                        .as_ref()
                        .is_some_and(|n| n.size == st.size && n.mtime == st.mtime);
                    format!(
                        "{}{}",
                        self.state_text(st),
                        if same { " (same as now)" } else { "" }
                    )
                }
                None => "does not exist".into(),
            };
            let _ = writeln!(out, "  {}: {what}", describe(s));
        }
        Ok(out.trim_end().to_string())
    }

    fn state_text(&self, st: &snapshot::FileState) -> String {
        let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        let when = Utc
            .timestamp_opt(st.mtime, 0)
            .single()
            .map(|t| t.with_timezone(&tz).format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_default();
        if st.is_dir {
            format!("folder, modified {when}")
        } else {
            format!("{} bytes, modified {when}", st.size)
        }
    }

    async fn restore(
        &self,
        args: &RestoreArgs,
        input: serde_json::Value,
    ) -> Result<String, String> {
        let path = self.expand(&args.path)?;
        let auth = self
            .hub
            .authorize(
                format!("mcp__{SERVER_NAME}__restore_from_snapshot"),
                input,
                Some("change".into()),
            )
            .await;
        if !auth.allow {
            return Err(auth
                .message
                .unwrap_or_else(|| "Der Wächter hat das abgelehnt.".into()));
        }
        let (config, _) = self.layout.locate(&path);
        let list = snapshot::list(config).await?;
        let stamp = clock::now_in(&self.timezone)
            .format("%Y%m%d-%H%M%S")
            .to_string();
        let r = snapshot::restore(&self.layout, &list, &path, args.snapshot, &stamp).await?;
        let mut text = format!(
            "Restored {} from snapshot {} ({}).",
            path.display(),
            r.snapshot,
            r.date
        );
        if let Some(aside) = r.moved_aside {
            let _ = write!(
                text,
                " The version that was there before is now {}.",
                aside.display()
            );
        }
        if !auth.snapshots.is_empty() {
            let _ = write!(
                text,
                " Snapshot taken before restoring: {}.",
                auth.snapshots.join(", ")
            );
        }
        Ok(text)
    }

    async fn settings_impl(
        &self,
        args: &SettingsArgs,
        input: serde_json::Value,
    ) -> Result<String, String> {
        let path = settings::audio_path(&self.config_dir);
        match args.action.trim().to_ascii_lowercase().as_str() {
            "get" => {
                let s = settings::read(&path)?;
                let (lo, hi) = settings::SPEED_RANGE;
                Ok(format!(
                    "voice = {}\nspeed = {:.2} (allowed {lo} to {hi}, 1.0 is normal)\nfile: {}",
                    s.voice,
                    s.speed,
                    path.display()
                ))
            }
            "set" => {
                let key = args
                    .key
                    .as_deref()
                    .map(str::trim)
                    .ok_or("set needs a key (voice or speed)")?;
                let value = args.value.as_ref().ok_or("set needs a value")?;
                let value = settings::validate(key, value)?;
                let auth = self
                    .hub
                    .authorize(
                        format!("mcp__{SERVER_NAME}__settings"),
                        input,
                        Some("change".into()),
                    )
                    .await;
                if !auth.allow {
                    return Err(auth
                        .message
                        .unwrap_or_else(|| "Der Wächter hat das abgelehnt.".into()));
                }
                let old = settings::write(&path, key, &value)?;
                Ok(format!(
                    "{key} is now {value} (was {old}). The audio service picks it up within a second."
                ))
            }
            other => Err(format!("unknown action {other:?}, use get or set")),
        }
    }
}

fn describe(s: &SnapshotInfo) -> String {
    let mut d = format!("#{} {}", s.number, s.date);
    if !s.description.is_empty() {
        let _ = write!(d, " \"{}\"", s.description);
    }
    if s.kind != "single" && !s.kind.is_empty() {
        let _ = write!(d, " ({})", s.kind);
    }
    d
}

impl ServerHandler for CoreMcp {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // the core's own tools first, then the modules'
        if !self.tool_router.has_route(&request.name)
            && let Some(modules) = &self.modules
            && modules.handles(&request.name)
            && let Some(result) = modules.call(&request.name, request.arguments.clone()).await
        {
            return Ok(result.into());
        }
        let tcc = ToolCallContext::new(self, request, context);
        self.tool_router.call(tcc).await
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut tools = self.tool_router.list_all();
        if let Some(modules) = &self.modules {
            tools.extend(
                modules
                    .tools()
                    .into_iter()
                    .filter(|t| !self.tool_router.has_route(&t.name)),
            );
        }
        let supports_cache_hints = context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
        Ok(ListToolsResult {
            result_type: Some(ResultType::COMPLETE),
            tools,
            meta: None,
            next_cursor: None,
            // the module tools can change at any time
            ttl_ms: supports_cache_hints.then_some(0),
            cache_scope: supports_cache_hints.then_some(CacheScope::Public),
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tool_router
            .get(name)
            .cloned()
            .or_else(|| self.modules.as_ref().and_then(|m| m.tool(name)))
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        if let Some(modules) = &self.modules {
            modules.add_session(context.peer);
        }
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
        .with_server_info(Implementation::new(SERVER_NAME, crate::hub::CORE_VERSION))
        .with_instructions(
            "Tools of the archentic core: `now` for date and time (also in other time zones), \
             `action_log` for what Agent Archy did recently, `snapshots` and \
             `restore_from_snapshot` to undo changes and bring files back, `settings` for \
             Archy's own voice and speaking speed, `stage_show`, `stage_update`, `stage_clear` \
             and `stage_state` for the cards in the middle of the screen. Tools named `<module>_<tool>` come from \
             capability modules (e.g. `desktop_…`); the list changes when modules come or go.",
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
    modules: Arc<Modules>,
    shutdown: CancellationToken,
) -> StreamableHttpService<CoreMcp, LocalSessionManager> {
    StreamableHttpService::new(
        move || {
            Ok(CoreMcp::new(hub.clone(), store.clone(), &timezone).with_modules(modules.clone()))
        },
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
