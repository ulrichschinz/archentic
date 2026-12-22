//! The core's own MCP tools (streamable HTTP at `/mcp`), seen by the thinker as server `archentic`.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use base64::Engine as _;
use chrono::{TimeZone, Utc};
use protocol::ActionEntry;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, tool::ToolCallContext, wrapper::Parameters},
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
        Implementation, ListToolsResult, PaginatedRequestParams, ProtocolVersion, ResultType,
        ServerCapabilities, ServerConfig, Tool,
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
    cockpit::{self, Cockpit, DataClass},
    dream::{DreamOp, ProposalIdArgs, ProposalsArgs, ReportArgs},
    hub::{AgendaOp, HubHandle, HubMsg, MappeOp, SessionOp},
    lanes, mappe,
    memory::{self, Memory},
    modules::Modules,
    notices::NoticeAddArgs,
    persona::{self, Personas},
    requests::{
        RequestCloseArgs, RequestGetArgs, RequestOpenArgs, RequestUpdateArgs, RequestsListArgs,
    },
    settings,
    skills::{SkillReadArgs, Skills},
    snapshot::{self, Layout, SnapshotInfo},
    stage::{ShowArgs, StageOp, UpdateArgs},
    store::Store,
    trains::{self, TrainArgs, Trains},
};

/// Told to the model when a background or dream run wants to change the lane rules.
pub const LANES_ONLY_IN_CONVERSATION: &str = "Was Hintergrund- und Nachtläufe dürfen, ändert \
     sich nur im Gespräch mit deinem Menschen, nicht aus einem solchen Lauf heraus.";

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
pub struct LanesSetArgs {
    /// `background` (requests Archy works on by herself) or `dream` (the nightly look back).
    pub lane: String,
    /// `web`, `write_files`, `mcp_read`, `agents` (true/false) or `commands`, `core_tools`
    /// (lists of names; the whole new list).
    pub key: String,
    /// The new value: true/false, or a list of names.
    pub value: serde_json::Value,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct NoArgs {}

/// Arguments of `session_keep`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct SessionKeepArgs {
    /// For how many days the conversation stays in this session (1 to 7; 0 = no longer).
    pub days: u32,
}

/// Arguments of `handover_write`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct HandoverWriteArgs {
    /// The handover note: German Markdown, at most about 1500 words.
    pub note: String,
}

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
    /// Archy's memory about her person (step 7).
    memory: Option<Arc<Memory>>,
    /// The personas (step 7).
    personas: Option<Arc<Personas>>,
    /// The person's cockpit (step 8); without it the `brain_*` tools are not offered.
    cockpit: Option<Arc<Cockpit>>,
    /// The person's shared skills; without a source `skills_list` and `skill_read` are not
    /// offered.
    skills: Option<Arc<Skills>>,
    /// runway, the person's task list (step 8): „Was ist noch offen?“ comes from there.
    runway: Option<Arc<crate::runway::Runway>>,
    /// Train connections; without it `train_connections` is not offered.
    trains: Option<Arc<Trains>>,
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
            memory: None,
            personas: None,
            cockpit: None,
            skills: None,
            runway: None,
            trains: None,
            tool_router: Self::tool_router(),
        }
    }

    /// The person's cockpit (step 8): the `brain_*` tools.
    pub fn with_cockpit(mut self, cockpit: Option<Arc<Cockpit>>) -> Self {
        self.cockpit = cockpit;
        self
    }

    /// The person's shared skills: `skills_list` and `skill_read`.
    pub fn with_skills(mut self, skills: Option<Arc<Skills>>) -> Self {
        self.skills = skills;
        self
    }

    /// The timetable service: `train_connections`.
    pub fn with_trains(mut self, trains: Option<Arc<Trains>>) -> Self {
        self.trains = trains;
        self
    }

    fn skills(&self) -> Result<&Skills, String> {
        self.skills.as_deref().ok_or_else(|| {
            "no shared skills are set up (use_cockpit_skills, extra_skill_dirs in core.toml)"
                .to_string()
        })
    }

    fn cockpit(&self) -> Result<&Cockpit, String> {
        self.cockpit.as_deref().ok_or_else(|| {
            "this core has no cockpit (cockpit_dir in core.toml is empty)".to_string()
        })
    }

    /// The lane of the call (the thinker names it in the MCP URL; a call without it is the
    /// conversation's, as for the dream and session tools).
    fn call_lane(&self) -> protocol::Lane {
        crate::hub::mcp_lane().unwrap_or(protocol::Lane::Main)
    }

    /// The highest data class this call may see (step 8, the guardian's rule).
    fn max_class(&self) -> DataClass {
        let lane = self.call_lane();
        let web =
            lane == protocol::Lane::Main || self.lanes_config().rules(lane).is_some_and(|r| r.web);
        crate::guardian::max_data_class(lane, web)
    }

    /// The class the memory tools keep to: the data classes only count in the cockpit.
    fn memory_class(&self) -> DataClass {
        match self.memory.as_deref() {
            Some(m) if m.is_in_cockpit() => self.max_class(),
            _ => DataClass::Pii,
        }
    }

    /// A path for the model: relative to the cockpit.
    fn cockpit_rel(&self, path: &Path) -> String {
        self.cockpit
            .as_deref()
            .and_then(|c| path.strip_prefix(c.root()).ok())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| path.display().to_string())
    }

    /// runway (step 8): the open requests are listed from there.
    pub fn with_runway(mut self, runway: Option<Arc<crate::runway::Runway>>) -> Self {
        self.runway = runway;
        self
    }

    /// Memory and personas (step 7). Without them their tools answer with an error.
    pub fn with_personal(mut self, memory: Arc<Memory>, personas: Arc<Personas>) -> Self {
        self.memory = Some(memory);
        self.personas = Some(personas);
        self
    }

    fn memory(&self) -> Result<&Memory, String> {
        self.memory
            .as_deref()
            .ok_or_else(|| "the memory is not available in this core".to_string())
    }

    fn personas(&self) -> Result<&Personas, String> {
        self.personas
            .as_deref()
            .ok_or_else(|| "personas are not available in this core".to_string())
    }

    /// A persona tool changed something: tell the hub when the active persona changed (it sends
    /// `status` to every client), and give the text for the model.
    fn persona_outcome(&self, r: Result<persona::Outcome, String>) -> Result<String, String> {
        r.map(|o| {
            if o.active_changed {
                self.hub.send(HubMsg::PersonaChanged);
            }
            o.text
        })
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
            input_rewritten: None,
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
        description = "Current date, time, weekday and time zone; `timezone` (IANA) for another zone. The context line already has the time: use this only when unsure about another zone's offset or daylight saving time."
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
        description = "The latest entries of the action log: tools used, permissions asked for, the guardian's decisions."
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

    /// The limits Archy ran into.
    #[tool(
        description = "The limits you ran into (limits.jsonl): per limit how often, when last, its value and what would have been needed."
    )]
    async fn limits(
        &self,
        Parameters(args): Parameters<crate::limits::LimitsArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = crate::limits::tool_text(
            self.store.dir(),
            args.since.as_deref(),
            clock::now_in(&self.timezone),
        );
        self.record_result("limits", input, &result);
        result
    }

    /// Snapshots of root and home, or where a file exists in them.
    #[tool(
        description = "The snapper snapshots (root for /, home for /home), newest first: number, time, description. Yours are taken before the first change of every turn. With `path`: the snapshots that contain it, with size and time there."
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
        description = "Bring a file or folder back from a snapshot to its original place (also under /). The current version is first moved to `<path>.archentic-<time>`; a snapshot is taken before."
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
        description = "Your own voice settings in ~/.config/archentic/audio.toml: `get`, or `set` `voice` or `speed`. The audio service picks a change up within a second."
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

    /// The lane rules: what background and dream runs may use.
    #[tool(
        description = "What the background and dream lanes may use (~/.config/archentic/lanes.toml), and what is fixed."
    )]
    async fn lanes_get(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let path = lanes::path(&self.config_dir);
        let result =
            lanes::load(&path).map(|(config, warnings)| lanes::describe(&config, &path, &warnings));
        let reason = match &result {
            Ok(_) => "lane rules read".to_string(),
            Err(e) => e.clone(),
        };
        self.record("lanes_get", serde_json::json!({}), result.is_ok(), reason);
        result
    }

    /// Change one lane rule.
    #[tool(
        description = "Change one rule in ~/.config/archentic/lanes.toml; only in a conversation with the person. Things that serve safety cannot be switched on."
    )]
    async fn lanes_set(
        &self,
        Parameters(args): Parameters<LanesSetArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.lanes_set_impl(&args, input.clone()).await;
        let reason = match &result {
            Ok(t) => t.clone(),
            Err(e) => e.clone(),
        };
        self.record("lanes_set", input, result.is_ok(), reason);
        result
    }

    /// Put cards on the stage in the middle of the screen.
    #[tool(
        description = "Show cards large in the middle of the screen (the stage): `choice`, `gallery`, `image`, `document` or `text`, at most 6. Returns the card ids."
    )]
    async fn stage_show(&self, Parameters(args): Parameters<ShowArgs>) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.stage(StageOp::Show(args)).await;
        self.record_result("stage_show", input, &result);
        result
    }

    /// Change one card on the stage.
    #[tool(description = "Change one card on the stage: `card_id` and only the fields to change.")]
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
    #[tool(description = "Empty the stage.")]
    async fn stage_clear(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.stage(StageOp::Clear).await;
        self.record_result("stage_clear", serde_json::json!({}), &result);
        result
    }

    /// The person's requests.
    #[tool(
        description = "The requests (reminders, background work, things waiting for the person); default: open and waiting ones."
    )]
    async fn requests_list(
        &self,
        Parameters(args): Parameters<RequestsListArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let open_only = args
            .state
            .as_deref()
            .map(str::trim)
            .is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("open"));
        let result = match &self.runway {
            // step 8: „Was ist noch offen?“ as runway has it
            Some(rw) if open_only => {
                let tz =
                    crate::clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
                crate::runway::list_open(rw, &self.hub, tz).await
            }
            _ => self.hub.agenda(AgendaOp::RequestsList(args)).await,
        };
        self.record_result("requests_list", input, &result);
        result
    }

    /// One request with its history.
    #[tool(
        description = "One request with state, next step, due time, reminder, cost and history."
    )]
    async fn request_get(
        &self,
        Parameters(args): Parameters<RequestGetArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.agenda(AgendaOp::RequestGet(args)).await;
        self.record_result("request_get", input, &result);
        result
    }

    /// Open a request.
    #[tool(
        description = "Open a request for anything not done in this turn. A reminder: `remind` and `wake_at`; the core says it then by itself. `background: true`: you work on it in a background session (now or at `wake_at`) and the person gets a notice with the result. No snapshot, nothing to confirm."
    )]
    async fn request_open(
        &self,
        Parameters(args): Parameters<RequestOpenArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.agenda(AgendaOp::RequestOpen(args)).await;
        self.record_result("request_open", input, &result);
        result
    }

    /// Change a request.
    #[tool(
        description = "Change a request, only the fields given. In a background run, ask the person with state `waiting` and the question as `note`, then stop."
    )]
    async fn request_update(
        &self,
        Parameters(args): Parameters<RequestUpdateArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.agenda(AgendaOp::RequestUpdate(args)).await;
        self.record_result("request_update", input, &result);
        result
    }

    /// Close a request.
    #[tool(
        description = "Close a request: `outcome` one German sentence; `dropped: true` when it is no longer wanted."
    )]
    async fn request_close(
        &self,
        Parameters(args): Parameters<RequestCloseArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.agenda(AgendaOp::RequestClose(args)).await;
        self.record_result("request_close", input, &result);
        result
    }

    /// Notices that wait.
    #[tool(
        description = "Notices waiting to be told (results of background work, small news). They count as told once you get them: tell them in your answer."
    )]
    async fn notices_pending(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.agenda(AgendaOp::NoticesPending).await;
        self.record_result("notices_pending", serde_json::json!({}), &result);
        result
    }

    /// Queue a notice.
    #[tool(
        description = "Say something to the person later, when the moment fits (the core's rules of tact). For a fixed time use request_open with `remind` and `wake_at`."
    )]
    async fn notice_add(
        &self,
        Parameters(args): Parameters<NoticeAddArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.agenda(AgendaOp::NoticeAdd(args)).await;
        self.record_result("notice_add", input, &result);
        result
    }

    /// Everything Archy remembers about her person.
    #[tool(
        description = "Your memory about your person (~/.local/share/archentic/memory/<topic>.md): every fact with id, since when, outdated or not."
    )]
    async fn memory_list(
        &self,
        Parameters(args): Parameters<memory::ListArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let max = self.memory_class();
        let result = self.memory().and_then(|m| m.list_for(&args, max));
        self.record_result("memory_list", input, &result);
        result
    }

    /// Remember a lasting fact about the person.
    #[tool(
        description = "Remember a lasting fact about your person: a preference, name, address, person in their life or habit. Never secrets (refused), nothing one-off; an equal fact is not stored twice."
    )]
    async fn memory_add(
        &self,
        Parameters(args): Parameters<memory::AddArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.memory().and_then(|m| m.add(&args));
        self.record_result("memory_add", input, &result);
        result
    }

    /// Forget facts.
    #[tool(
        description = "Delete one fact by `id`, or with `query` every fact containing all its words (at most 10). The answer lists what was deleted."
    )]
    async fn memory_forget(
        &self,
        Parameters(args): Parameters<memory::ForgetArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let max = self.memory_class();
        let result = self.memory().and_then(|m| m.forget_for(&args, max));
        self.record_result("memory_forget", input, &result);
        result
    }

    /// Change a fact or mark it outdated.
    #[tool(
        description = "Change a fact (`id`, new `fact`), or mark it `outdated` (kept, but no longer in your context)."
    )]
    async fn memory_update(
        &self,
        Parameters(args): Parameters<memory::UpdateArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let max = self.memory_class();
        let result = self.memory().and_then(|m| m.update_for(&args, max));
        self.record_result("memory_update", input, &result);
        result
    }

    /// The personas.
    #[tool(
        description = "The personas with name, voice, tone and a sentence about the character; the active one is marked."
    )]
    async fn personas_list(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.personas().map(|p| p.list_text());
        self.record_result("personas_list", serde_json::json!({}), &result);
        result
    }

    /// Switch to another persona.
    #[tool(
        description = "Switch to another persona; voice and speed change at once. The answer has the new persona's part of your instructions: from then on you are that persona."
    )]
    async fn persona_switch(
        &self,
        Parameters(args): Parameters<persona::SwitchArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.persona_outcome(self.personas().and_then(|p| p.switch(&args.name)));
        self.record_result("persona_switch", input, &result);
        result
    }

    /// Make a new persona.
    #[tool(description = "Make a new persona (not switched to).")]
    async fn persona_create(
        &self,
        Parameters(args): Parameters<persona::CreateArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.persona_outcome(self.personas().and_then(|p| p.create(&args)));
        self.record_result("persona_create", input, &result);
        result
    }

    /// Change a persona.
    #[tool(
        description = "Change a persona, by default the active one, only the fields given. Voice and speed of the active one change at once, the rest from your next answer."
    )]
    async fn persona_update(
        &self,
        Parameters(args): Parameters<persona::UpdateArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.persona_outcome(self.personas().and_then(|p| p.update(&args)));
        self.record_result("persona_update", input, &result);
        result
    }

    /// The report of the nightly dream.
    #[tool(
        description = "Only in the nightly look back: write the report, once, at the very end, as the assignment says. Writes dreams/<date>.md and queues the morning notice."
    )]
    async fn dream_report(
        &self,
        Parameters(args): Parameters<ReportArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.dream(DreamOp::Report(args)).await;
        self.record_result("dream_report", input, &result);
        result
    }

    /// Proposals of the nightly dreams.
    #[tool(
        description = "The proposals of the nightly look back (lessons and capabilities) waiting for the person's yes or no."
    )]
    async fn dream_proposals(
        &self,
        Parameters(args): Parameters<ProposalsArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.dream(DreamOp::Proposals(args)).await;
        self.record_result("dream_proposals", input, &result);
        result
    }

    /// The person says yes to a proposal of a dream.
    #[tool(
        description = "The person said yes to a proposal: a lesson goes to lessons.md and into your context, a capability becomes a request. Only when the person decided."
    )]
    async fn dream_accept(
        &self,
        Parameters(args): Parameters<ProposalIdArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.dream(DreamOp::Accept(args)).await;
        self.record_result("dream_accept", input, &result);
        result
    }

    /// The person says no to a proposal of a dream.
    #[tool(
        description = "The person said no to a proposal: it is marked as rejected. Only when the person decided."
    )]
    async fn dream_reject(
        &self,
        Parameters(args): Parameters<ProposalIdArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.dream(DreamOp::Reject(args)).await;
        self.record_result("dream_reject", input, &result);
        result
    }

    /// Begin a fresh main session.
    #[tool(
        description = "Start a fresh session after this turn, when the person asks for it; the core first asks you for a handover note."
    )]
    async fn session_fresh(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.session(SessionOp::Fresh).await;
        self.record_result("session_fresh", serde_json::json!({}), &result);
        result
    }

    /// Keep the conversation in this session for some days.
    #[tool(description = "Do not start a fresh session by itself for `days` days.")]
    async fn session_keep(
        &self,
        Parameters(args): Parameters<SessionKeepArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.session(SessionOp::Keep(args.days)).await;
        self.record_result("session_keep", input, &result);
        result
    }

    /// The handover note of the old session.
    #[tool(
        description = "Only in the hidden handover turn: save your handover note. Calling it again replaces it."
    )]
    async fn handover_write(
        &self,
        Parameters(args): Parameters<HandoverWriteArgs>,
    ) -> Result<String, String> {
        // the note itself is in its file; the log gets its length
        let input = serde_json::json!({"note_chars": args.note.chars().count()});
        let result = self.hub.session(SessionOp::HandoverWrite(args.note)).await;
        self.record_result("handover_write", input, &result);
        result
    }

    /// Look something up in the whole conversation.
    #[tool(
        description = "Search everything you and the person ever said, also before a fresh session: hits newest first, each with its date and the exchange around it."
    )]
    async fn conversation_search(
        &self,
        Parameters(args): Parameters<crate::session::SearchArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        let result = crate::session::search(&self.store.conversation_path(), &args, tz);
        self.record_result("conversation_search", input, &result);
        result
    }

    /// Step 8: the open cards of the Mappe.
    #[tool(description = "The open cards of the Mappe, in the order of the stack.")]
    async fn mappe_list(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.mappe(MappeOp::List).await;
        self.record_result("mappe_list", serde_json::json!({}), &result);
        result
    }

    /// Step 8: one card with payload and chronicle.
    #[tool(description = "One card of the Mappe: question, context, payload, answers.")]
    async fn mappe_show(
        &self,
        Parameters(args): Parameters<mappe::ShowArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.mappe(MappeOp::Show(args)).await;
        self.record_result("mappe_show", input, &result);
        result
    }

    /// Step 8: the stack on the stage; the person answers, not the model.
    #[tool(
        description = "Open the Mappe: the stack goes on the stage, you get the first card to read out. Only the person answers (the core takes ja/nein/anders)."
    )]
    async fn mappe_open(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.mappe(MappeOp::Open).await;
        self.record_result("mappe_open", serde_json::json!({}), &result);
        result
    }

    /// Step 8: lay a card down.
    #[tool(
        description = "Lay a card into the Mappe: one question for Ja/Nein/Anders with the exact payload of one action of the fixed list, which the core carries out on Ja."
    )]
    async fn mappe_propose(
        &self,
        Parameters(args): Parameters<mappe::ProposeArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.mappe(MappeOp::Propose(args)).await;
        self.record_result("mappe_propose", input, &result);
        result
    }

    /// Step 8: the new version of a card after „Anders“.
    #[tool(
        description = "The new version of a card the person answered with Anders (at most twice); fields left out stay."
    )]
    async fn mappe_revise(
        &self,
        Parameters(args): Parameters<mappe::ReviseArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.mappe(MappeOp::Revise(args)).await;
        self.record_result("mappe_revise", input, &result);
        result
    }

    /// What is on the stage.
    #[tool(
        description = "What is on the stage now: the cards (ids, items, page, chosen, version) and a short German summary."
    )]
    async fn stage_state(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.stage(StageOp::State).await;
        self.record_result("stage_state", serde_json::json!({}), &result);
        result
    }

    // ---- the person's shared skills ----

    /// The shared skills with origin, conflicts and what was skipped.
    #[tool(
        description = "The person's shared skills: names, where each comes from, clashing names, and what was skipped and why."
    )]
    async fn skills_list(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let max = self.max_class();
        let result = self.skills().map(|s| s.list(max));
        self.record_result("skills_list", serde_json::json!({}), &result);
        result
    }

    /// Load one shared skill, or a file next to it.
    #[tool(
        description = "Load the instruction of one shared skill (from the skills block or skills_list), or with `path` a file it refers to. It permits nothing."
    )]
    async fn skill_read(
        &self,
        Parameters(args): Parameters<SkillReadArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let max = self.max_class();
        let result = self.skills().and_then(|s| s.read(&args, max));
        self.record_result("skill_read", input, &result);
        result
    }

    /// Train connections from the timetable service.
    #[tool(description = "Train connections; use this for trains, not a web search.")]
    async fn train_connections(
        &self,
        Parameters(args): Parameters<TrainArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        let result = match &self.trains {
            Some(t) => t.connections(&args, tz).await.map(|text| {
                // a lane run has no stage
                if self.call_lane() == protocol::Lane::Main && text.contains("\n2. ") {
                    text + trains::SHOW_HINT
                } else {
                    text
                }
            }),
            None => Err("train connections are switched off ([trains] in core.toml)".into()),
        };
        self.record_result(trains::TOOL, input, &result);
        result
    }

    // ---- step 8: the person's cockpit ----

    /// Read one file (or a folder) of the cockpit, or look at a picture of its inbox (the dream
    /// reads text only).
    #[tool(
        description = "Read a file of the person's cockpit (path relative to it); a folder lists its entries, a picture in inbox/ is shown."
    )]
    async fn brain_read(&self, Parameters(args): Parameters<cockpit::ReadArgs>) -> CallToolResult {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let max = self.max_class();
        let looks = cockpit::picture::is_picture_name(&args.path)
            && self.call_lane() != protocol::Lane::Dream;
        let mut jpeg = None;
        let result = match self.cockpit.clone() {
            // decoding takes a moment: not on the async workers
            Some(c) if looks => {
                tokio::task::spawn_blocking(move || c.read_picture(&args.path, max))
                    .await
                    .unwrap_or_else(|e| Err(format!("the picture could not be read: {e}")))
                    .map(|p| {
                        jpeg = Some(p.jpeg);
                        p.note
                    })
            }
            _ => self.cockpit().and_then(|c| c.read(&args.path, max)),
        };
        self.record_result("brain_read", input, &result);
        match result {
            Ok(text) => {
                let mut content = vec![ContentBlock::text(text)];
                content.extend(jpeg.map(|j| {
                    let data = base64::engine::general_purpose::STANDARD.encode(j);
                    ContentBlock::image(data, "image/jpeg")
                }));
                CallToolResult::success(content)
            }
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]),
        }
    }

    /// Search the cockpit.
    #[tool(
        description = "Search the person's cockpit (its `tools/mgmt search`): all words must occur; optional `type`, `path`."
    )]
    async fn brain_search(
        &self,
        Parameters(args): Parameters<cockpit::SearchArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let max = self.max_class();
        let result = match self.cockpit.clone() {
            // `tools/mgmt` is a program: not on the async workers
            Some(c) => tokio::task::spawn_blocking(move || c.search(&args, max))
                .await
                .unwrap_or_else(|e| Err(format!("the search failed: {e}"))),
            None => Err(self.cockpit().err().unwrap_or_default()),
        };
        self.record_result("brain_search", input, &result);
        result
    }

    /// List documents of a type.
    #[tool(description = "The cockpit's documents of one `type`, optional `status`, newest first.")]
    async fn brain_list(
        &self,
        Parameters(args): Parameters<cockpit::ListArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let max = self.max_class();
        let result = self.cockpit().and_then(|c| c.list(&args, max));
        self.record_result("brain_list", input, &result);
        result
    }

    /// The person's status picture.
    #[tool(
        description = "The cockpit's STATUS.md, its newest journal entry and the open briefs of inbox/."
    )]
    async fn brain_status(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let max = self.max_class();
        let result = self.cockpit().and_then(|c| c.status(max));
        self.record_result("brain_status", serde_json::json!({}), &result);
        result
    }

    /// A journal entry.
    #[tool(
        description = "Append `## HH:MM — <topic> (Archy)`, your `text` and the Lagebild line to today's cockpit journal."
    )]
    async fn brain_journal_append(
        &self,
        Parameters(args): Parameters<cockpit::JournalArgs>,
    ) -> Result<String, String> {
        let input =
            serde_json::json!({"topic": args.topic, "text_chars": args.text.chars().count()});
        let result = self.cockpit().and_then(|c| {
            let (path, heading) = c.journal_append(&args.topic, &args.text)?;
            Ok(format!(
                "Appended to {}: {heading}",
                self.cockpit_rel(&path)
            ))
        });
        self.record_result("brain_journal_append", input, &result);
        result
    }

    /// A working note of Archy's.
    #[tool(
        description = "A working note of yours in the cockpit (memory/archy/notes/<topic>.md, appended; a hint, not a fact)."
    )]
    async fn brain_note(
        &self,
        Parameters(args): Parameters<cockpit::NoteArgs>,
    ) -> Result<String, String> {
        let input = serde_json::json!({"topic": args.topic, "data_class": args.data_class, "text_chars": args.text.chars().count()});
        let result = self
            .cockpit()
            .and_then(|c| c.note(&args))
            .map(|p| format!("Note kept in {}.", self.cockpit_rel(&p)));
        self.record_result("brain_note", input, &result);
        result
    }

    /// A brief in the cockpit's inbox.
    #[tool(
        description = "Material to sort later as a new brief in the cockpit's inbox/ (tasks go to the task system)."
    )]
    async fn brain_inbox(
        &self,
        Parameters(args): Parameters<cockpit::InboxArgs>,
    ) -> Result<String, String> {
        let input = serde_json::json!({"title": args.title, "data_class": args.data_class, "text_chars": args.text.chars().count()});
        let result = self
            .cockpit()
            .and_then(|c| c.inbox(&args))
            .map(|p| format!("Brief created: {}.", self.cockpit_rel(&p)));
        self.record_result("brain_inbox", input, &result);
        result
    }

    /// File a brief of the inbox.
    #[tool(
        description = "File a brief of inbox/ whose content is at home now: status done, to inbox/archive/, with your `note`."
    )]
    async fn brain_file(
        &self,
        Parameters(args): Parameters<cockpit::FileArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self
            .cockpit()
            .and_then(|c| c.file_from_inbox(&args.path, args.note.as_deref()))
            .map(|f| {
                let mut s = format!("Filed: {}.", self.cockpit_rel(&f.path));
                if !f.relinked.is_empty() {
                    s.push_str(&format!(
                        " Links to it updated in {}.",
                        f.relinked.join(", ")
                    ));
                }
                if !f.left.is_empty() {
                    s.push_str(&format!(
                        " {} still link to the old place; they are protected, tell the person \
                         (only they change those).",
                        f.left.join(", ")
                    ));
                }
                s
            });
        self.record_result("brain_file", input, &result);
        result
    }

    /// A rule of the person's in USER.md.
    #[tool(
        description = "Only when the person explicitly says agents should work this way: add `rule` with date and `occasion` to USER.md."
    )]
    async fn brain_user_rule(
        &self,
        Parameters(args): Parameters<cockpit::UserRuleArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = if self.call_lane() != protocol::Lane::Main {
            Err("Rules in USER.md come only from the conversation with the person.".to_string())
        } else {
            self.cockpit()
                .and_then(|c| c.user_rule(&args))
                .map(|line| format!("Added to USER.md: {line}"))
        };
        self.record_result("brain_user_rule", input, &result);
        result
    }
}

impl CoreMcp {
    /// The lane rules as they are on the disk now (read once per `tools/list`, i.e. when a
    /// session opens). A file that cannot be read gives the defaults, with a warning; the hub
    /// keeps its last good rules then, and the guardian decides the calls by those.
    fn lanes_config(&self) -> lanes::LanesConfig {
        let path = lanes::path(&self.config_dir);
        match lanes::load(&path) {
            Ok((config, _)) => config,
            Err(e) => {
                tracing::warn!("tools/list: {e}; listing the default lane rules");
                lanes::LanesConfig::default()
            }
        }
    }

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

    async fn lanes_set_impl(
        &self,
        args: &LanesSetArgs,
        input: serde_json::Value,
    ) -> Result<String, String> {
        // the lane rules change only in a conversation (the guardian denies it for lane runs
        // as well: a fixed rule of `hub::lane_policy`)
        if matches!(
            crate::hub::mcp_lane(),
            Some(protocol::Lane::Background | protocol::Lane::Dream)
        ) {
            return Err(LANES_ONLY_IN_CONVERSATION.into());
        }
        let lane = args.lane.trim().to_ascii_lowercase();
        let key = args.key.trim().to_ascii_lowercase();
        let value = lanes::validate(&lane, &key, &args.value)?;
        let auth = self
            .hub
            .authorize(
                format!("mcp__{SERVER_NAME}__lanes_set"),
                input,
                Some("change".into()),
            )
            .await;
        if !auth.allow {
            return Err(auth
                .message
                .unwrap_or_else(|| "Der Wächter hat das abgelehnt.".into()));
        }
        let path = lanes::path(&self.config_dir);
        let old = lanes::set(&path, &lane, &key, &value)?;
        let mut text = format!(
            "[{lane}] {key} is now {value} (was {old}) in {}. The core applies it to the next tool call of that lane.",
            path.display()
        );
        if !auth.snapshots.is_empty() {
            let _ = write!(
                text,
                " Snapshot taken before: {}.",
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

/// `request_id=<id>` or `turn_id=<id>` in the query of the MCP URL: which run of its lane the
/// session works on (step 7b, several background runs at once). The request id wins.
pub fn run_from_query(query: Option<&str>) -> Option<String> {
    let value = |key: &str| {
        query?
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, v)| *k == key && !v.is_empty())
            .map(|(_, v)| v.to_string())
    };
    value("request_id").or_else(|| value("turn_id"))
}

/// `lane=main|background|dream` in the query of the MCP URL.
pub fn lane_from_query(query: Option<&str>) -> Option<protocol::Lane> {
    query?.split('&').find_map(|kv| match kv.split_once('=')? {
        ("lane", "main") => Some(protocol::Lane::Main),
        ("lane", "background") => Some(protocol::Lane::Background),
        ("lane", "dream") => Some(protocol::Lane::Dream),
        _ => None,
    })
}

/// The folders a tool description names (`~/.config/archentic/…`,
/// `~/.local/share/archentic/memory/…`), replaced by the folders of this core: a test instance
/// (Stufe 0) must not be told that her settings and memory are the person's real ones.
pub fn localize_description(text: &str, config_dir: &Path, memory_dir: Option<&Path>) -> String {
    let mut out = text.replace(
        "~/.config/archentic/",
        &format!("{}/", crate::session::display_path(config_dir)),
    );
    if let Some(m) = memory_dir {
        out = out.replace(
            "~/.local/share/archentic/memory/",
            &format!("{}/", crate::session::display_path(m)),
        );
    }
    out
}

/// Tempo: the tool list goes into every fresh session of the thinker (47 000 characters, about
/// 21 000 tokens, before tempo). Remove from an input schema what the model does not need: the
/// `$schema` line, `format` hints (`uint32`, `double`), the descriptions of `$defs` entries (the
/// property that uses one has its own), and per-variant descriptions of string enums (a `oneOf`
/// of `const`s becomes an `enum`). Used for the core's tools and the modules' alike.
pub fn compact_schema(schema: &mut serde_json::Map<String, serde_json::Value>) {
    schema.remove("$schema");
    compact_object(schema);
}

fn compact_object(obj: &mut serde_json::Map<String, serde_json::Value>) {
    use serde_json::Value;
    if obj.get("format").is_some_and(Value::is_string) {
        obj.remove("format");
    }
    if let Some(Value::Array(variants)) = obj.get("oneOf") {
        // every variant only a string constant (with a type and a description at most)
        let values: Option<Vec<Value>> = variants
            .iter()
            .map(|v| {
                let o = v.as_object()?;
                let c = o.get("const")?.as_str()?;
                let plain = o.iter().all(|(k, v)| match k.as_str() {
                    "const" | "description" => true,
                    "type" => v == "string",
                    _ => false,
                });
                plain.then(|| Value::String(c.to_string()))
            })
            .collect();
        if let Some(values) = values.filter(|v| !v.is_empty()) {
            obj.remove("oneOf");
            obj.insert("type".into(), "string".into());
            obj.insert("enum".into(), Value::Array(values));
        }
    }
    for (key, child) in obj.iter_mut() {
        match (key.as_str(), child) {
            // values, not schemas
            ("default" | "const" | "enum" | "examples" | "required", _) => {}
            // maps of names to schemas
            (name @ ("properties" | "$defs" | "definitions"), Value::Object(map)) => {
                let defs = name != "properties";
                for schema in map.values_mut() {
                    if let Value::Object(s) = schema {
                        if defs {
                            s.remove("description");
                        }
                        compact_object(s);
                    }
                }
            }
            (_, Value::Object(o)) => compact_object(o),
            (_, Value::Array(items)) => {
                for item in items {
                    if let Value::Object(o) = item {
                        compact_object(o);
                    }
                }
            }
            _ => {}
        }
    }
}

impl ServerHandler for CoreMcp {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        // the thinker's session says its lane in the MCP URL (`?lane=background`): every hub
        // message of this call carries it (see `hub::mcp_lane`)
        let query = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|p| p.uri.query().map(str::to_string));
        let lane = lane_from_query(query.as_deref());
        let run = run_from_query(query.as_deref());
        let call = async move {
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
        };
        let call = async move {
            match run {
                Some(run) => crate::hub::MCP_RUN.scope(run, call).await,
                None => call.await,
            }
        };
        match lane {
            Some(lane) => crate::hub::MCP_LANE.scope(lane, call).await,
            None => call.await,
        }
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut tools = self.tool_router.list_all();
        // the descriptions name the production folders; a test instance names its own
        let memory_dir = self.memory.as_ref().map(|m| m.dir());
        for t in &mut tools {
            if let Some(d) = &t.description {
                let local = localize_description(d, &self.config_dir, memory_dir.as_deref());
                if local != d.as_ref() {
                    t.description = Some(local.into());
                }
            }
        }
        // step 8: the cockpit's tools only with a cockpit
        if self.cockpit.is_none() {
            tools.retain(|t| !t.name.starts_with("brain_"));
        }
        if self.skills.is_none() {
            tools.retain(|t| !matches!(t.name.as_ref(), "skills_list" | "skill_read"));
        }
        if self.trains.is_none() {
            tools.retain(|t| t.name != trains::TOOL);
        }
        if let Some(modules) = &self.modules {
            tools.extend(
                modules
                    .tools()
                    .into_iter()
                    .filter(|t| !self.tool_router.has_route(&t.name)),
            );
        }
        // tempo: a session sees only the tools its lane can use at all (`?lane=` in the URL)
        let query = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|p| p.uri.query().map(str::to_string));
        if let Some(lane) = lane_from_query(query.as_deref()) {
            let config = self.lanes_config();
            tools.retain(|t| {
                let declared = if self.tool_router.has_route(&t.name) {
                    None
                } else {
                    self.modules.as_ref().and_then(|m| m.declared_risk(&t.name))
                };
                crate::hub::lane_offers_tool(lane, &t.name, declared.as_deref(), &config)
            });
        }
        // tempo: only what the model needs goes into every session
        for t in &mut tools {
            compact_schema(Arc::make_mut(&mut t.input_schema));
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
        // not filtered by lane: the guardian answers a hidden tool with the lane's reason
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
             and `stage_state` for the cards in the middle of the screen, `requests_list`, \
             `request_get`, `request_open`, `request_update`, `request_close` for requests \
             (reminders, work in the background), `notices_pending` and `notice_add` for things \
             to tell the person later, `memory_…` for what \
             Archy remembers about her person, `personas_list` and `persona_…` for the \
             colleagues the person can work with. Tools named `<module>_<tool>` come from \
             and `stage_state` for the cards in the middle of the screen, `dream_proposals`, \
             `dream_accept` and `dream_reject` for the proposals of the nightly look back \
             (`dream_report` only in that look back), `conversation_search` to look up what was \
             said earlier, `session_fresh` and `session_keep` when the person wants to start a \
             fresh session or keep the conversation (`handover_write` only when the core asks \
             for the handover note), `brain_…` to read the person's cockpit and to write into \
             it by its conventions (journal, notes, inbox, rules in USER.md), `mappe_…` for the cards of the Mappe (only the person \
             answers them), `skills_list` and `skill_read` for the person's shared skills, `train_connections` for trains. Tools named \
             `<module>_<tool>` come from \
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
#[allow(clippy::too_many_arguments)]
pub fn service(
    hub: HubHandle,
    store: Store,
    timezone: String,
    modules: Arc<Modules>,
    config_dir: PathBuf,
    memory: Arc<Memory>,
    personas: Arc<Personas>,
    cockpit: Option<Arc<Cockpit>>,
    skills: Option<Arc<Skills>>,
    runway: Option<Arc<crate::runway::Runway>>,
    trains: Option<Arc<Trains>>,
    shutdown: CancellationToken,
) -> StreamableHttpService<CoreMcp, LocalSessionManager> {
    StreamableHttpService::new(
        move || {
            Ok(CoreMcp::with_paths(
                hub.clone(),
                store.clone(),
                &timezone,
                Layout::machine(),
                config_dir.clone(),
            )
            .with_modules(modules.clone())
            .with_personal(memory.clone(), personas.clone())
            .with_cockpit(cockpit.clone())
            .with_skills(skills.clone())
            .with_runway(runway.clone())
            .with_trains(trains.clone()))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(shutdown),
    )
}

#[cfg(test)]
mod tests {
    /// Stufe 0 review: the test instance's tools name the test folders, not the real ones.
    #[test]
    fn tool_descriptions_name_the_folders_of_this_core() {
        use std::path::Path;
        let text = "settings in ~/.config/archentic/lanes.toml, memory in \
                    ~/.local/share/archentic/memory/<topic>.md";
        let test = super::localize_description(
            text,
            Path::new("/srv/t/.config/archentic-test"),
            Some(Path::new("/srv/t/.local/share/archentic-test/brain/memory")),
        );
        assert!(
            test.contains("/srv/t/.config/archentic-test/lanes.toml"),
            "{test}"
        );
        assert!(
            test.contains("/srv/t/.local/share/archentic-test/brain/memory/<topic>.md"),
            "{test}"
        );
        assert!(!test.contains("~/.config/archentic/"), "{test}");
        assert!(!test.contains("~/.local/share/archentic/"), "{test}");
        // the production core keeps the text as it is
        let home = std::env::var("HOME").unwrap();
        let prod = super::localize_description(
            text,
            &Path::new(&home).join(".config/archentic"),
            Some(&Path::new(&home).join(".local/share/archentic/memory")),
        );
        assert_eq!(prod, text);
    }

    /// Tempo: the core's tools as the thinker sees them (compacted), with a budget. Sizes:
    /// `cargo test -p archentic-core tool_list_stays_small -- --nocapture`.
    #[test]
    fn tool_list_stays_small() {
        let mut tools = super::CoreMcp::tool_router().list_all();
        let mut rows = Vec::new();
        for t in &mut tools {
            super::compact_schema(std::sync::Arc::make_mut(&mut t.input_schema));
            let json = serde_json::to_string(&t).unwrap();
            assert!(
                !json.contains("$schema") && !json.contains("\"format\""),
                "{json}"
            );
            let desc = t.description.as_deref().map_or(0, str::len);
            rows.push((json.len(), desc, t.name.to_string()));
        }
        rows.sort_unstable_by(|a, b| b.cmp(a));
        let total: usize = rows.iter().map(|r| r.0).sum();
        eprintln!("{} core tools, {total} characters", rows.len());
        for (size, desc, name) in &rows {
            eprintln!("{size:6} {desc:5} {name}");
        }
        // before tempo (2026-12-04, tools/list of the running core): 33 500 characters for the
        // core's own tools, the largest 3 500 (stage_show); after: about 19 700 here. Step 8
        // added the cockpit's and the Mappe's tools (49 tools, about 26 300)
        assert!(total < 27_500, "{total}");
        assert!(rows[0].0 < 2_000, "{rows:?}");
        // a description says what the tool does, the usage guidance is in Archy's skills
        assert!(rows.iter().all(|r| r.1 <= 320), "{rows:?}");
    }

    #[test]
    fn compact_schema_keeps_what_the_model_needs() {
        let mut s = serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": {
                "Kind": {"description": "What it is.", "oneOf": [
                    {"const": "a", "description": "An a.", "type": "string"},
                    {"const": "b", "type": "string"}]},
                "Mixed": {"oneOf": [{"const": "a"}, {"type": "integer"}]}
            },
            "properties": {
                "kind": {"$ref": "#/$defs/Kind", "description": "`a` or `b`."},
                "n": {"description": "How many.", "format": "uint32", "minimum": 0,
                      "type": ["integer", "null"]},
                "format": {"description": "A parameter called format.", "type": "string",
                           "default": {"format": "kept"}}
            },
            "required": ["kind"],
            "type": "object"
        });
        super::compact_schema(s.as_object_mut().unwrap());
        assert_eq!(
            s,
            serde_json::json!({
                "$defs": {
                    "Kind": {"type": "string", "enum": ["a", "b"]},
                    "Mixed": {"oneOf": [{"const": "a"}, {"type": "integer"}]}
                },
                "properties": {
                    "kind": {"$ref": "#/$defs/Kind", "description": "`a` or `b`."},
                    "n": {"description": "How many.", "minimum": 0, "type": ["integer", "null"]},
                    "format": {"description": "A parameter called format.", "type": "string",
                               "default": {"format": "kept"}}
                },
                "required": ["kind"],
                "type": "object"
            })
        );
    }

    #[test]
    fn lane_from_the_mcp_url() {
        use protocol::Lane;
        assert_eq!(
            super::lane_from_query(Some("lane=background")),
            Some(Lane::Background)
        );
        assert_eq!(
            super::lane_from_query(Some("a=1&lane=dream")),
            Some(Lane::Dream)
        );
        assert_eq!(super::lane_from_query(Some("lane=main")), Some(Lane::Main));
        assert_eq!(super::lane_from_query(Some("lane=x")), None);
        assert_eq!(super::lane_from_query(None), None);
        assert_eq!(
            super::run_from_query(Some("lane=background&request_id=r7")).as_deref(),
            Some("r7")
        );
        assert_eq!(
            super::run_from_query(Some("turn_id=abc&lane=background")).as_deref(),
            Some("abc")
        );
        assert_eq!(
            super::run_from_query(Some("turn_id=abc&request_id=r2")).as_deref(),
            Some("r2")
        );
        assert_eq!(
            super::run_from_query(Some("lane=background&request_id=")),
            None
        );
        assert_eq!(super::run_from_query(None), None);
    }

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

    #[tokio::test]
    async fn lanes_set_only_from_the_main_lane_and_with_the_guardian() {
        use protocol::Lane;
        let data = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        let (handle, mut rx) = crate::hub::channel();
        // a hub that allows the change and says which snapshots it took
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if let HubMsg::Authorize {
                    tool, reply, lane, ..
                } = m
                {
                    seen2.lock().unwrap().push((tool, lane));
                    let _ = reply.send(crate::hub::Authorization {
                        allow: true,
                        message: None,
                        snapshots: vec!["root#1".into(), "home#1".into()],
                    });
                }
            }
        });
        let mcp = CoreMcp::with_paths(
            handle,
            Store::open(data.path()).unwrap(),
            "Europe/Berlin",
            Layout::machine(),
            config.path().to_path_buf(),
        );
        let file = lanes::path(config.path());
        let args = LanesSetArgs {
            lane: "dream".into(),
            key: "web".into(),
            value: serde_json::json!(true),
        };
        for lane in [Lane::Background, Lane::Dream] {
            let r = crate::hub::MCP_LANE
                .scope(lane, mcp.lanes_set_impl(&args, serde_json::json!({})))
                .await;
            assert_eq!(r.unwrap_err(), LANES_ONLY_IN_CONVERSATION);
        }
        assert!(!file.exists() && seen.lock().unwrap().is_empty());
        // what can never be allowed is refused before the guardian is asked
        let sudo = LanesSetArgs {
            lane: "background".into(),
            key: "commands".into(),
            value: serde_json::json!(["sudo"]),
        };
        assert!(
            mcp.lanes_set_impl(&sudo, serde_json::json!({}))
                .await
                .is_err()
        );
        assert!(!file.exists());
        // from the main lane: through the guardian (a change, so with a snapshot), then written
        let r = crate::hub::MCP_LANE
            .scope(Lane::Main, mcp.lanes_set_impl(&args, serde_json::json!({})))
            .await
            .unwrap();
        assert!(
            r.contains("is now true (was false)") && r.contains("root#1"),
            "{r}"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            [("mcp__archentic__lanes_set".to_string(), Some(Lane::Main))]
        );
        assert!(lanes::load(&file).unwrap().0.dream.web);
        let got = mcp.lanes_get(Parameters(NoArgs {})).await.unwrap();
        assert!(got.contains("[dream]\nweb = true\n"), "{got}");
    }
}
