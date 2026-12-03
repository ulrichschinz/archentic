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
    dream::{DreamOp, ProposalIdArgs, ProposalsArgs, ReportArgs},
    hub::{AgendaOp, HubHandle, HubMsg, SessionOp},
    lanes,
    memory::{self, Memory},
    modules::Modules,
    notices::NoticeAddArgs,
    persona::{self, Personas},
    requests::{
        RequestCloseArgs, RequestGetArgs, RequestOpenArgs, RequestUpdateArgs, RequestsListArgs,
    },
    settings,
    snapshot::{self, Layout, SnapshotInfo},
    stage::{ShowArgs, StageOp, UpdateArgs},
    store::Store,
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
            tool_router: Self::tool_router(),
        }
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

    /// The limits Archy ran into.
    #[tool(
        description = "Which of your limits you ran into (file limits.jsonl): per limit how often, when last, its value and what would have been needed. Limits are e.g. the money of a background run or of the day, how many background runs work at once, tools that are not allowed in the background or at night, the size of your memory in the context, how much fits on the stage, a confirmation nobody answered. Optional `since` (RFC 3339, YYYY-MM-DD, or e.g. 24h, 7d; default the last 24 hours). Use it for \"An welche Grenzen bist du gestoßen?\" and answer in plain German."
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

    /// The lane rules: what background and dream runs may use.
    #[tool(
        description = "What Agent Archy may use when nobody is watching, from ~/.config/archentic/lanes.toml: per lane (`background` = requests she works on by herself, `dream` = the nightly look back) the switches `web` (WebSearch, WebFetch, curl/wget that only read), `write_files`, `mcp_read` (reading tools of other MCP servers), `agents` (sub-agents) and the lists `commands` (more shell commands) and `core_tools` (more of the core's own tools). Also says what is fixed and cannot be switched on. Use it when the person asks what the background or the night run may do."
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
        description = "Change one rule in ~/.config/archentic/lanes.toml when the person asks for it (\"Lass den Nachtlauf auch im Netz nachsehen\" → lane `dream`, key `web`, value true). `lane` = `background` or `dream`; `key` = `web`, `write_files`, `mcp_read`, `agents` (value true/false) or `commands`, `core_tools` (value = the whole new list of names). Only in a conversation with the person, never from a background or dream run. A snapshot is taken first; the core applies the change at once. Some things cannot be switched on (sudo, archyctl, anything that leaves the machine, dream_accept, dream_reject, the persona tools): say so honestly instead of trying another way."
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

    /// The person's requests.
    #[tool(
        description = "List the requests (things that are not done in one turn: reminders, things Archy works on in the background, things waiting for the person). Default: open and waiting ones; `state` = `done`, `dropped`, `waiting` or `all`. For „Was ist noch offen?“: say it short and put the list on the stage."
    )]
    async fn requests_list(
        &self,
        Parameters(args): Parameters<RequestsListArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.hub.agenda(AgendaOp::RequestsList(args)).await;
        self.record_result("requests_list", input, &result);
        result
    }

    /// One request with its history.
    #[tool(
        description = "One request (`id` like r12): its whole file with state, next step, due time, reminder, cost and history (## Verlauf)."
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
        description = "Open a request for anything that is not done in this turn. „Erinner mich um drei an die Tabletten“ = title, next_step, `remind` (what you will say then, German, e.g. „Denk an deine Tabletten.“) and `wake_at` (RFC 3339 with offset, worked out from the time in the context line, must be in the future): the core tells the reminder at that time by itself, even if nobody talks to you then. „Kümmer dich darum, …“ = `background: true`: you work on it by yourself in a separate background session (now, or at `wake_at`), and the person gets a notice with the result. A request with `remind` and without `background` is done once the reminder is told. Archy's own file: no snapshot, nothing to confirm."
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
        description = "Change a request: `state` (open, waiting = waiting for the person, done, dropped), `next_step`, `note` (a line for its history: what you found out; with state waiting: your question to the person), `wake_at` (new due time, empty string clears it), `remind`. In a background run, ask the person this way (state waiting, note = the question) and stop: the core tells them the question."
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
        description = "Close a request when it is done (`outcome`: one German sentence what came out of it), or with `dropped: true` when the person no longer wants it („Lass das mit dem …“)."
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
        description = "Notices that wait to be told (things Archy wanted to say by herself: results of background work, collected small news). For „Was gibt's Neues?“: they count as told once you get them, so tell them in your answer."
    )]
    async fn notices_pending(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.agenda(AgendaOp::NoticesPending).await;
        self.record_result("notices_pending", serde_json::json!({}), &result);
        result
    }

    /// Queue a notice.
    #[tool(
        description = "Say something to the person later, when the moment fits (rules of tact: not into their speech, not into a turn, not in the quiet hours unless urgent). `priority`: urgent, normal (default) or low (collected, told with the next notice or at the end of a turn as „Übrigens: …“). For a time („Sag mir in einer Stunde Bescheid“) use request_open with remind and wake_at instead."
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
        description = "What you remember about your person (memory files in ~/.local/share/archentic/memory/<topic>.md): every fact with its id (m17), since when, and whether it is outdated. Optional `topic` (person, people, places, preferences, routines, …). The current facts are also in your context (\"# Gedächtnis\"). For \"Was weißt du über mich?\": call it, show the facts as a `text` card on the stage, say one sentence."
    )]
    async fn memory_list(
        &self,
        Parameters(args): Parameters<memory::ListArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.memory().and_then(|m| m.list(&args));
        self.record_result("memory_list", input, &result);
        result
    }

    /// Remember a lasting fact about the person.
    #[tool(
        description = "Remember a lasting fact about your person by yourself, whenever you learn one: a preference, a name, an address, a person in their life, a habit (\"Ich trinke meinen Kaffee am liebsten schwarz\" → fact \"Trinkt Kaffee am liebsten schwarz.\", topic preferences). Then say briefly \"Hab ich mir gemerkt.\" One short German sentence in the third person per fact. Topics: person (name, birthday, job), people (family, friends, colleagues), places (addresses, where things are), preferences, routines, or another short word. Not for one-off things (\"for this conversation\"), never for passwords, PINs, keys or other secrets (refused). An equal fact is not stored twice."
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
        description = "Forget: delete one fact by `id` (m17), or with `query` every fact that contains all its words (at most 10). \"Vergiss das\" means the fact remembered or mentioned last; confirm briefly what you forgot. The answer lists what was deleted."
    )]
    async fn memory_forget(
        &self,
        Parameters(args): Parameters<memory::ForgetArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.memory().and_then(|m| m.forget(&args));
        self.record_result("memory_forget", input, &result);
        result
    }

    /// Change a fact or mark it outdated.
    #[tool(
        description = "Change a remembered fact (`id`, new `fact`), e.g. when it changed (\"Ich wohne jetzt in Fürth\"), or mark it `outdated` = true (kept in the file, no longer in your context) or false again."
    )]
    async fn memory_update(
        &self,
        Parameters(args): Parameters<memory::UpdateArgs>,
    ) -> Result<String, String> {
        let input = serde_json::to_value(&args).unwrap_or_default();
        let result = self.memory().and_then(|m| m.update(&args));
        self.record_result("memory_update", input, &result);
        result
    }

    /// The personas.
    #[tool(
        description = "The personas: colleagues the person can work with, each with own name, voice, tone and a sentence about the character; the active one is marked. Agent Archy is the first and the default. For \"Mit wem arbeite ich heute?\" / \"Wer ist alles da?\": show them as a `choice` card (label = name, detail = the sentence); a choice by word or click switches with persona_switch. A persona changes only name, voice, tone, address and verbosity, never what you can do, the guardian or the fixed rules."
    )]
    async fn personas_list(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.personas().map(|p| p.list_text());
        self.record_result("personas_list", serde_json::json!({}), &result);
        result
    }

    /// Switch to another persona.
    #[tool(
        description = "Switch to another persona (\"Heute will ich mit Greta arbeiten\", \"Ich hätte gern jemand Ernsteren\" → the fitting one from personas_list, \"Hol mir wieder Archy\"). Sets voice and speed at once; the answer has the new persona's part of your instructions: from then on you are that persona, and you announce the switch yourself in one or two sentences as the new persona (\"Hi, ich bin …, heute arbeiten wir zusammen.\"). Memory, requests and conversation stay the same. It stays active until the next switch."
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
    #[tool(
        description = "Make a new persona on request (\"Mach mir einen Kollegen, der …\"): `name` (short, easy to say), `tone` (1 to 5 German sentences in the second person: character and way of speaking), optional `description` (one sentence), `voice`, `speed`, `address` (du/Sie), `person_name`, `verbosity` (short/normal/detailed), `color`. Not switched to: ask whether to switch, then persona_switch."
    )]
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
        description = "Change a persona, by default the active one (only the fields given): \"Sei förmlicher\" → address Sie, \"Nenn dich ab jetzt Ada\" → name (and spoken_name), \"Sprich wie für Emma\" → better switch to the persona emma, or verbosity short and a simpler tone. Voice and speed of the active persona take effect at once, the rest from your next answer (the answer has the new instructions)."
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
        description = "Only in the nightly look back (dream lane): write the report, once, at the very end. `summary` (2 to 4 German sentences), `memory_changes` (every change you made to the memory: `before` → `after`; `after` empty = removed, `veraltet` = marked outdated), `proposals` (at most 8: `text` one German sentence, `kind` = `lesson` for a rule learnt from a mistake or misunderstanding, `capability` for something that came up again and again; optional `why`). Proposals are not lessons yet: the person decides in the morning. Writes dreams/<date>.md and queues the morning notice."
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
        description = "The proposals of the nightly look back (lessons and new capabilities) that wait for the person's yes or no, with ids like d20261203-1 (`all` = also the decided ones). Use it when the person asks what you learnt or wants to hear the proposals (\"Übrigens: … zwei Vorschläge\" in the morning): say them in one or two sentences and put them on the stage as a `choice` card or a `text` list, then `dream_accept` or `dream_reject` what the person decides."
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
        description = "The person said yes to a proposal of the nightly look back (`id` from dream_proposals). A lesson goes to lessons.md and is part of your context from the next turn on; a capability becomes a new request \"Neue Fähigkeit: …\" (not worked on in the background; it is built later). Only when the person decided, never by yourself."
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
        description = "The person said no to a proposal of the nightly look back (`id` from dream_proposals): it is marked as rejected in its report and nothing else happens."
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
        description = "The person wants to start fresh (\"Fang frisch an\", \"Lass uns neu beginnen\", \"Das Gespräch ist zu lang geworden\"): right after this turn the core asks you, not audible and not visible, for a handover note, and the person's next turn starts in a fresh session with that note and the last 30 exchanges word for word. Nothing is lost: older things can be looked up with conversation_search. The core does this by itself at night when the conversation has grown large; use the tool only when the person asks for it."
    )]
    async fn session_fresh(&self, Parameters(_): Parameters<NoArgs>) -> Result<String, String> {
        let result = self.hub.session(SessionOp::Fresh).await;
        self.record_result("session_fresh", serde_json::json!({}), &result);
        result
    }

    /// Keep the conversation in this session for some days.
    #[tool(
        description = "The person does not want a fresh session yet (\"Noch nicht\", \"Behalte das Gespräch\", \"Fang noch nicht neu an\"): the core does not start fresh by itself for `days` days (1 to 7; 0 = no longer put off). A handover note that is already written is then not used."
    )]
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
        description = "Only when the core asks for it (the hidden handover turn before a fresh session): save your handover note. `note` in German Markdown, at most about 1500 words: what we are working on, open threads, what was agreed, tone and particularities of the last days, what you are unsure about. Invent nothing. It is written to handover/<date>-<time>.md in the data directory, where the person can read and correct it; calling it again in the same turn replaces the note."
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
        description = "Search everything the person and you ever said (conversation.jsonl), also from before a fresh session: `query` = words that must all occur in one exchange (case does not matter), optional `from` / `to` (YYYY-MM-DD, YYYY-MM-DD HH:MM or RFC 3339), `limit` (default 20). Returns the hits, newest first, each with its date and the exchange before and after it. When you do not remember something from an older conversation (\"Was hatten wir zu … besprochen?\", \"Wie hieß noch mal …?\"), look it up here instead of guessing, and say honestly when nothing is found."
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
             for the handover note). Tools named `<module>_<tool>` come from \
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
            .with_personal(memory.clone(), personas.clone()))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(shutdown),
    )
}

#[cfg(test)]
mod tests {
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
