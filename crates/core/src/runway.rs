//! runway (step 8, `docs/project/contracts/step8-contract.md`, 8b): the person's GTD server (Taskwarrior
//! underneath) is the home of requests and reminders. The core talks to it itself (MCP over
//! HTTP), so its own request tools never ask the guardian for every note.
//!
//! | request | in runway |
//! |---|---|
//! | the person has to do it (`background = false`, no reminder) | an action in the inbox: no project, no tag (captured, not clarified, cockpit `docs/gtd.md`) |
//! | Archy takes it over (`background = true`) | „Warten auf: Archy“: tags `waiting` and [`RunwayConfig::tag`], annotation who/since |
//! | a reminder (`remind` + `wake_at`) | a task with `due` = `wake_at` and [`RunwayConfig::tag`]; done when it was told |
//! | history lines (`## Verlauf`) | annotations (not the run planned/started lines) |
//! | `done` / `dropped` | completed / deleted |
//!
//! The project of Archy's own tasks is [`RunwayConfig::project`] (default none: single actions
//! have no project in the cockpit's GTD rules, so they stay findable in the inbox views).
//!
//! The local request file keeps the run state (session, cost, wake time, background flag) and the
//! runway uuid (`runway_uuid`, how many history lines went over: `runway_notes`); the reminder
//! timer and the background runs keep working when runway is down. Every save of a request
//! is handed to the [`spawn`]ed sync task (an outbox): it creates, changes, annotates, completes
//! or deletes the task and reports the uuid back to the hub. What fails is tried again every
//! minute, and after a restart (requests whose `runway_notes` lags behind their history). Every
//! [`RunwayConfig::poll`] the task looks at the linked tasks: completed or deleted in runway (on the
//! Mac, by another agent) closes the request here; a new due date moves the reminder.
//!
//! The key comes from the secrets file (`secrets.env`, like the thinker's `headersHelper`), is
//! read when connecting, sent as a sensitive header and never logged, put into an event or a tool
//! result.
//!
//! The tool names of the real server are generated from its HTTP API (`create_task_gtd_tasks_post`
//! style). They are found at run time by their beginnings ([`Op::guess`]) or set in
//! `[runway.tools]`; arguments follow each tool's input schema (synonyms like `title` for
//! `description`, [`shape_args`]).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::http::{HeaderName, HeaderValue};
use chrono::{DateTime, NaiveDateTime, Utc};
use chrono_tz::Tz;
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, JsonObject, Tool},
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::{
    hub::{AgendaOp, HubHandle},
    requests::{self, Request, RequestState},
};

/// Time for connecting and listing the tools.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// Time one tool call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// A failed push is tried again after this long.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// Default of [`RunwayConfig::poll`].
pub const DEFAULT_POLL: Duration = Duration::from_secs(120);
/// Default of [`RunwayConfig::tag`].
pub const DEFAULT_TAG: &str = "archy";
/// Default header of the key.
pub const DEFAULT_KEY_HEADER: &str = "X-Api-Key";
/// The tag of „Warten auf“ in the cockpit's GTD rules.
pub const WAITING_TAG: &str = "waiting";
/// A due date that differs by less than this is the same (Taskwarrior keeps seconds).
const SAME_TIME_S: i64 = 60;

// ---------------------------------------------------------------------------------------------
// Settings

/// `[runway]` in `core.toml`. Missing table = no runway: requests stay local files only.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunwayFile {
    /// MCP endpoint, e.g. `https://runway.example.com/api/mcp` (empty = off).
    pub url: String,
    /// Name of the variable in the secrets file that holds the key, e.g. `RUNWAY_API_KEY`
    /// (empty = no key, e.g. the fake runway of the test instance).
    pub key_env: String,
    /// Header that carries the key (default `X-Api-Key`).
    pub key_header: String,
    /// The secrets file (default `<config dir>/secrets.env`; `~` and `$VAR` expanded).
    pub secrets_file: Option<PathBuf>,
    /// runway project for Archy's own tasks (reminders, „Warten auf: Archy“); empty = none.
    pub project: String,
    /// Tag of Archy's own tasks (default `archy`); empty = none.
    pub tag: Option<String>,
    /// How often linked tasks are looked at, in seconds (default 120, at least 15).
    pub poll_s: Option<u64>,
    /// Tool names of the server where the guess is wrong: `create`, `modify`, `annotate`, `done`,
    /// `delete`, `get`, `list` = tool name.
    pub tools: BTreeMap<String, String>,
    /// Step 8e: words that mark an inbox entry as coming from mail (a tag, a `source`/`origin`/
    /// `via` field, a word of its description or annotations), compared without case. Empty
    /// (default) = runway has no reliable marker yet, so every inbox entry counts as foreign
    /// text ([`crate::taint::runway_result_foreign`]).
    pub mail_markers: Vec<String>,
}

/// Effective runway settings.
#[derive(Clone)]
pub struct RunwayConfig {
    pub url: String,
    pub key_env: Option<String>,
    pub key_header: String,
    pub secrets_file: PathBuf,
    pub project: String,
    pub tag: String,
    pub poll: Duration,
    pub tools: BTreeMap<String, String>,
    /// See [`RunwayFile::mail_markers`] (trimmed, lower case, empty ones dropped).
    pub mail_markers: Vec<String>,
}

// never print anything that could lead to the key's value
impl std::fmt::Debug for RunwayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunwayConfig")
            .field("url", &self.url)
            .field(
                "key",
                &self.key_env.as_ref().map(|_| "from the secrets file"),
            )
            .field("project", &self.project)
            .field("tag", &self.tag)
            .field("poll", &self.poll)
            .field("mail_markers", &self.mail_markers)
            .finish()
    }
}

impl RunwayConfig {
    /// `None` when the table is missing or `url` is empty.
    pub fn from_file(f: RunwayFile, config_dir: &Path) -> anyhow::Result<Option<Self>> {
        let url = f.url.trim().to_string();
        if url.is_empty() {
            return Ok(None);
        }
        anyhow::ensure!(
            url.starts_with("http://") || url.starts_with("https://"),
            "[runway] url must start with http:// or https://"
        );
        let key_env = Some(f.key_env.trim().to_string()).filter(|k| !k.is_empty());
        if let Some(k) = &key_env {
            anyhow::ensure!(
                k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && !k.starts_with(|c: char| c.is_ascii_digit()),
                "[runway] key_env must name a variable of the secrets file (the key itself never goes into core.toml)"
            );
        }
        let key_header = match f.key_header.trim() {
            "" => DEFAULT_KEY_HEADER.to_string(),
            h => h.to_string(),
        };
        anyhow::ensure!(
            HeaderName::from_bytes(key_header.as_bytes()).is_ok(),
            "[runway] key_header is not an HTTP header name"
        );
        let poll = Duration::from_secs(f.poll_s.unwrap_or(DEFAULT_POLL.as_secs()).max(15));
        for k in f.tools.keys() {
            anyhow::ensure!(
                Op::ALL.iter().any(|o| o.key() == k),
                "[runway.tools] unknown key {k:?} (known: create, modify, annotate, done, delete, get, list)"
            );
        }
        Ok(Some(Self {
            url,
            key_env,
            key_header,
            secrets_file: f
                .secrets_file
                .map(|p| {
                    let s = crate::modules::expand_env(&p.to_string_lossy());
                    crate::config::expand_home(Path::new(&s)).unwrap_or(p)
                })
                .unwrap_or_else(|| config_dir.join("secrets.env")),
            project: f.project.trim().to_string(),
            tag: f
                .tag
                .map(|t| t.trim().to_string())
                .unwrap_or_else(|| DEFAULT_TAG.into()),
            poll,
            tools: f.tools,
            mail_markers: f
                .mail_markers
                .iter()
                .map(|m| m.trim().to_lowercase())
                .filter(|m| !m.is_empty())
                .collect(),
        }))
    }

    /// The key from the secrets file (`VAR=value`, like `mcp_headers.py`). Errors name the
    /// variable, never a value.
    fn key(&self) -> Result<Option<String>, String> {
        let Some(var) = &self.key_env else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(&self.secrets_file).map_err(|e| {
            format!(
                "cannot read the secrets file {}: {}",
                self.secrets_file.display(),
                e.kind()
            )
        })?;
        read_secret(&text, var)
            .map(Some)
            .ok_or_else(|| format!("{var} is not set in {}", self.secrets_file.display()))
    }
}

/// `VAR=value` of a secrets file (comments, `export `, one pair of quotes as in mcp_headers.py).
fn read_secret(text: &str, var: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            return None;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let (name, value) = line.split_once('=')?;
        if name.trim() != var {
            return None;
        }
        let v = value.trim();
        let v = if v.len() >= 2
            && ((v.starts_with('"') && v.ends_with('"'))
                || (v.starts_with('\'') && v.ends_with('\'')))
        {
            &v[1..v.len() - 1]
        } else {
            v
        };
        Some(v.to_string()).filter(|v| !v.is_empty())
    })
}

// ---------------------------------------------------------------------------------------------
// Tools of the server

/// What the core does in runway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
    Create,
    Modify,
    Annotate,
    Done,
    Delete,
    Get,
    List,
}

impl Op {
    pub const ALL: [Op; 7] = [
        Op::Create,
        Op::Modify,
        Op::Annotate,
        Op::Done,
        Op::Delete,
        Op::Get,
        Op::List,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Op::Create => "create",
            Op::Modify => "modify",
            Op::Annotate => "annotate",
            Op::Done => "done",
            Op::Delete => "delete",
            Op::Get => "get",
            Op::List => "list",
        }
    }

    /// Does this tool name look like the op? Names generated from an HTTP API:
    /// `<function>_<path>_<method>`.
    pub fn guess(self, name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        let starts = |ps: &[&str]| ps.iter().any(|p| n.starts_with(p));
        match self {
            Op::Create => starts(&["create_task", "add_task", "new_task"]),
            Op::Modify => starts(&["modify_task", "update_task", "patch_task", "edit_task"]),
            Op::Annotate => starts(&["annotate", "add_annotation"]),
            Op::Done => starts(&["complete_task", "done_task", "finish_task", "mark_done"]),
            Op::Delete => starts(&["delete_task", "remove_task"]) && !n.ends_with("_get"),
            Op::Get => starts(&["get_task", "task_detail", "read_task"]),
            Op::List => starts(&[
                "list_tasks",
                "tasks_gtd_tasks_get",
                "get_tasks",
                "search_tasks",
            ]),
        }
    }
}

/// Which tool does what: configured names first, then the guess.
pub fn resolve(tools: &[Tool], overrides: &BTreeMap<String, String>) -> HashMap<Op, Tool> {
    let mut out = HashMap::new();
    for op in Op::ALL {
        let named = overrides.get(op.key());
        let found = match named {
            Some(n) => tools.iter().find(|t| t.name == n.as_str()),
            None => tools.iter().find(|t| op.guess(&t.name)),
        };
        if let Some(t) = found {
            out.insert(op, t.clone());
        }
    }
    out
}

/// Names a canonical argument may have in a tool's input schema.
fn synonyms(key: &str) -> &'static [&'static str] {
    match key {
        "uuid" => &["uuid", "task_uuid", "task_id", "id"],
        "description" => &["description", "title", "summary", "text"],
        "project" => &["project", "project_name"],
        "tags" => &["tags", "tag_list"],
        "add_tags" => &["add_tags", "tags_add", "add"],
        "remove_tags" => &["remove_tags", "tags_remove", "remove"],
        "due" => &["due", "due_date", "due_at"],
        "annotation" => &["annotation", "note", "annotate"],
        "text" => &["text", "annotation", "note", "description"],
        "status" => &["status", "state"],
        _ => &[],
    }
}

/// The arguments for `tool`: each canonical key under the first of its names the input schema
/// knows; keys it does not know are left out. Without properties in the schema, as they are.
/// A schema with only one object property (a `body`) gets them inside it.
pub fn shape_args(tool: &Tool, canonical: &JsonObject) -> JsonObject {
    match tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
    {
        Some(props) if !props.is_empty() => shape_with(props, canonical),
        _ => canonical.clone(),
    }
}

fn shape_with(props: &JsonObject, canonical: &JsonObject) -> JsonObject {
    let mut out = JsonObject::new();
    for (k, v) in canonical {
        if let Some(name) = synonyms(k).iter().find(|n| props.contains_key(**n)) {
            if !out.contains_key(*name) {
                out.insert((*name).to_string(), v.clone());
            }
        } else if props.contains_key(k) {
            out.insert(k.clone(), v.clone());
        }
    }
    if out.is_empty()
        && props.len() == 1
        && let Some((name, inner)) = props.iter().next()
        && inner.get("type").and_then(Value::as_str) == Some("object")
    {
        let nested = match inner.get("properties").and_then(Value::as_object) {
            Some(p) if !p.is_empty() => shape_with(p, canonical),
            _ => canonical.clone(),
        };
        out.insert(name.clone(), Value::Object(nested));
    }
    out
}

/// Does the tool take this canonical argument?
fn takes(tool: &Tool, key: &str) -> bool {
    match tool
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
    {
        Some(p) if !p.is_empty() => {
            synonyms(key).iter().any(|n| p.contains_key(*n)) || p.contains_key(key)
        }
        _ => true,
    }
}

// ---------------------------------------------------------------------------------------------
// Tasks

/// A runway task as far as the core needs it.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Task {
    pub uuid: String,
    pub description: String,
    /// `pending`, `completed`, `deleted`, `waiting` (Taskwarrior).
    pub status: String,
    pub project: String,
    pub tags: Vec<String>,
    pub due: Option<DateTime<Utc>>,
}

impl Task {
    pub fn is_closed(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "deleted")
    }

    fn from_value(v: &Value) -> Option<Task> {
        let o = v.as_object()?;
        let uuid = o.get("uuid").and_then(Value::as_str)?.to_string();
        let s = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let tags = match o.get("tags") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|t| t.as_str().map(String::from))
                .collect(),
            Some(Value::String(s)) => s
                .split([',', ' '])
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect(),
            _ => Vec::new(),
        };
        Some(Task {
            uuid,
            description: [s("description"), s("title")]
                .into_iter()
                .find(|d| !d.is_empty())
                .unwrap_or_default(),
            status: s("status"),
            project: s("project"),
            tags,
            due: o.get("due").and_then(Value::as_str).and_then(parse_due),
        })
    }
}

/// A due date as runway sends it: RFC 3339, Taskwarrior's `20261205T140000Z`, or without zone
/// (UTC).
pub fn parse_due(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&Utc));
    }
    for fmt in ["%Y%m%dT%H%M%SZ", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M:%SZ"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(n.and_utc());
        }
    }
    None
}

/// The JSON of a tool result: structured content, else the first text block as JSON.
fn result_json(r: &rmcp::model::CallToolResult) -> Value {
    if let Some(v) = &r.structured_content {
        return v.clone();
    }
    let text = r
        .content
        .iter()
        .find_map(|c| c.as_text().map(|t| t.text.clone()))
        .unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

/// The task in a result (`{uuid…}`, `{task: {…}}`, `{data: {…}}`).
fn task_in(v: &Value) -> Option<Task> {
    Task::from_value(v).or_else(|| {
        ["task", "data", "result"]
            .iter()
            .find_map(|k| v.get(*k).and_then(task_in))
    })
}

/// The task object in a result, untouched.
fn raw_task_in(v: &Value) -> Option<Value> {
    if v.get("uuid").and_then(Value::as_str).is_some() {
        return Some(v.clone());
    }
    ["task", "data", "result"]
        .iter()
        .find_map(|k| v.get(*k).and_then(raw_task_in))
}

/// The tasks in a list result (an array, or one under `tasks`, `items`, `data`, `results`).
fn tasks_in(v: &Value) -> Vec<Task> {
    if let Some(a) = v.as_array() {
        return a.iter().filter_map(Task::from_value).collect();
    }
    ["tasks", "items", "data", "results"]
        .iter()
        .find_map(|k| v.get(*k).filter(|x| x.is_array()).map(tasks_in))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// The client

type Client = RunningService<RoleClient, ()>;

struct Conn {
    client: Client,
    tools: HashMap<Op, Tool>,
}

/// The core's connection to runway. Shared by the sync task and the MCP tools.
pub struct Runway {
    config: RunwayConfig,
    conn: tokio::sync::Mutex<Option<Conn>>,
    /// How the last calls went (step 8e, for `archyctl status`).
    health: std::sync::Mutex<Health>,
}

/// The host (and port) of a URL, without user, path or query: `https://u:p@h:8/x` → `h:8`.
pub fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority)
        .to_string()
}

/// How the core's calls to runway went (step 8e: `archyctl status`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// The last call that worked (ms since the epoch).
    pub last_ok_ms: Option<u64>,
    /// The last call that failed (ms since the epoch) and why (never the key).
    pub last_error: Option<(u64, String)>,
}

impl Health {
    /// Connected: the last call worked (or none failed after the last one that worked).
    pub fn connected(&self) -> bool {
        match (&self.last_ok_ms, &self.last_error) {
            (Some(ok), Some((err, _))) => ok >= err,
            (Some(_), None) => true,
            _ => false,
        }
    }
}

impl std::fmt::Debug for Runway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runway")
            .field("config", &self.config)
            .finish()
    }
}

/// What a new task gets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewTask {
    pub description: String,
    pub project: String,
    pub tags: Vec<String>,
    pub due: Option<DateTime<Utc>>,
    pub annotation: String,
}

fn due_text(due: Option<DateTime<Utc>>) -> Value {
    match due {
        Some(d) => Value::String(d.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        None => Value::String(String::new()),
    }
}

impl Runway {
    pub fn new(config: RunwayConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            conn: tokio::sync::Mutex::new(None),
            health: std::sync::Mutex::new(Health::default()),
        })
    }

    pub fn config(&self) -> &RunwayConfig {
        &self.config
    }

    async fn connect(&self) -> Result<Conn, String> {
        let mut headers = HashMap::new();
        if let Some(key) = self.config.key()? {
            let name = HeaderName::from_bytes(self.config.key_header.as_bytes())
                .map_err(|_| "key_header is not an HTTP header name".to_string())?;
            let mut value = HeaderValue::from_str(&key).map_err(|_| {
                "the key in the secrets file is not a valid header value".to_string()
            })?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        let config = StreamableHttpClientTransportConfig::with_uri(self.config.url.clone())
            .custom_headers(headers);
        let transport = StreamableHttpClientTransport::from_config(config);
        let client = tokio::time::timeout(CONNECT_TIMEOUT, ().serve(transport))
            .await
            .map_err(|_| "timeout while connecting".to_string())?
            .map_err(|e| e.to_string())?;
        let all = tokio::time::timeout(CONNECT_TIMEOUT, client.list_all_tools())
            .await
            .map_err(|_| "timeout while listing the tools".to_string())?
            .map_err(|e| e.to_string())?;
        let tools = resolve(&all, &self.config.tools);
        let missing: Vec<&str> = Op::ALL
            .iter()
            .filter(|o| !tools.contains_key(o))
            .map(|o| o.key())
            .collect();
        info!(
            url = self.config.url,
            tools = all.len(),
            resolved = ?tools.iter().map(|(o, t)| format!("{}={}", o.key(), t.name)).collect::<Vec<_>>(),
            "runway connected"
        );
        if !missing.is_empty() {
            warn!(
                missing = ?missing,
                "runway: no tool found for these (set them in [runway.tools] of core.toml)"
            );
        }
        Ok(Conn { client, tools })
    }

    /// Call the tool of `op` with canonical arguments. Connects (again) when needed; a broken
    /// connection is dropped and tried once more.
    async fn call(&self, op: Op, canonical: JsonObject) -> Result<Value, String> {
        let r = self.call_once(op, canonical).await;
        self.record(&r);
        r
    }

    /// How the last calls went.
    pub fn health(&self) -> Health {
        self.health.lock().map(|h| h.clone()).unwrap_or_default()
    }

    /// For `archyctl status` (step 8e): the host of the URL (never the key) and how the last
    /// call went. Times in `tz`.
    pub fn status(&self, tz: Tz) -> protocol::RunwayStatus {
        let h = self.health();
        let at = |ms: u64| {
            DateTime::<Utc>::from_timestamp_millis(ms as i64)
                .map(|t| crate::clock::rfc3339(&t.with_timezone(&tz)))
        };
        let connected = h.connected();
        protocol::RunwayStatus {
            host: url_host(&self.config.url),
            connected,
            last_ok: h.last_ok_ms.and_then(at),
            error: (!connected).then(|| h.last_error.map(|(_, e)| e)).flatten(),
        }
    }

    fn record(&self, r: &Result<Value, String>) {
        let now = crate::clock::now_ms();
        if let Ok(mut h) = self.health.lock() {
            match r {
                Ok(_) => h.last_ok_ms = Some(now),
                Err(e) => h.last_error = Some((now, short(e))),
            }
        }
    }

    async fn call_once(&self, op: Op, canonical: JsonObject) -> Result<Value, String> {
        let mut guard = self.conn.lock().await;
        for attempt in 0..2 {
            if guard
                .as_ref()
                .is_none_or(|c| c.client.is_transport_closed())
            {
                *guard = Some(self.connect().await.map_err(|e| format!("runway: {e}"))?);
            }
            let conn = guard.as_ref().expect("connected");
            let tool = conn
                .tools
                .get(&op)
                .ok_or_else(|| format!("runway has no tool for {}", op.key()))?
                .clone();
            let args = shape_args(&tool, &canonical);
            let params = CallToolRequestParams::new(tool.name.to_string()).with_arguments(args);
            match tokio::time::timeout(CALL_TIMEOUT, conn.client.call_tool(params)).await {
                Ok(Ok(r)) => {
                    let v = result_json(&r);
                    if r.is_error == Some(true) {
                        let why = v
                            .get("detail")
                            .and_then(Value::as_str)
                            .map(String::from)
                            .unwrap_or_else(|| short(&v.to_string()));
                        return Err(format!("runway {}: {why}", tool.name));
                    }
                    return Ok(v);
                }
                Ok(Err(e)) if attempt == 0 => {
                    debug!("runway call failed, connecting again: {e}");
                    *guard = None;
                }
                Ok(Err(e)) => return Err(format!("runway: {e}")),
                Err(_) => {
                    *guard = None;
                    return Err(format!(
                        "runway: no answer within {} s",
                        CALL_TIMEOUT.as_secs()
                    ));
                }
            }
        }
        Err("runway: not reachable".into())
    }

    async fn tool_takes(&self, op: Op, key: &str) -> bool {
        self.conn
            .lock()
            .await
            .as_ref()
            .and_then(|c| c.tools.get(&op).map(|t| takes(t, key)))
            .unwrap_or(true)
    }

    pub async fn create(&self, t: &NewTask) -> Result<Task, String> {
        let mut a = JsonObject::new();
        a.insert("description".into(), json!(t.description));
        if !t.project.is_empty() {
            a.insert("project".into(), json!(t.project));
        }
        if !t.tags.is_empty() {
            a.insert("tags".into(), json!(t.tags));
        }
        if t.due.is_some() {
            a.insert("due".into(), due_text(t.due));
        }
        if !t.annotation.is_empty() {
            a.insert("annotation".into(), json!(t.annotation));
        }
        let v = self.call(Op::Create, a).await?;
        let task = task_in(&v).ok_or_else(|| {
            format!(
                "runway: no uuid in the answer to create: {}",
                short(&v.to_string())
            )
        })?;
        // a server whose create takes no annotation gets it as one
        if !t.annotation.is_empty() && !self.tool_takes(Op::Create, "annotation").await {
            self.annotate(&task.uuid, &t.annotation).await?;
        }
        Ok(task)
    }

    /// Set description, project, tags (the whole set) and due.
    pub async fn modify(
        &self,
        uuid: &str,
        desired: &NewTask,
        old_tags: &[String],
    ) -> Result<(), String> {
        let mut a = JsonObject::new();
        a.insert("uuid".into(), json!(uuid));
        a.insert("description".into(), json!(desired.description));
        a.insert("project".into(), json!(desired.project));
        if self.tool_takes(Op::Modify, "tags").await {
            a.insert("tags".into(), json!(desired.tags));
        } else {
            let add: Vec<&String> = desired
                .tags
                .iter()
                .filter(|t| !old_tags.contains(t))
                .collect();
            let remove: Vec<&String> = old_tags
                .iter()
                .filter(|t| !desired.tags.contains(t))
                .collect();
            a.insert("add_tags".into(), json!(add));
            a.insert("remove_tags".into(), json!(remove));
        }
        a.insert("due".into(), due_text(desired.due));
        self.call(Op::Modify, a).await.map(|_| ())
    }

    pub async fn annotate(&self, uuid: &str, text: &str) -> Result<(), String> {
        let mut a = JsonObject::new();
        a.insert("uuid".into(), json!(uuid));
        a.insert("text".into(), json!(text));
        self.call(Op::Annotate, a).await.map(|_| ())
    }

    pub async fn complete(&self, uuid: &str) -> Result<(), String> {
        let mut a = JsonObject::new();
        a.insert("uuid".into(), json!(uuid));
        self.call(Op::Done, a).await.map(|_| ())
    }

    pub async fn delete(&self, uuid: &str) -> Result<(), String> {
        let mut a = JsonObject::new();
        a.insert("uuid".into(), json!(uuid));
        self.call(Op::Delete, a).await.map(|_| ())
    }

    /// One task; `None` if runway does not know it (any more).
    pub async fn get(&self, uuid: &str) -> Result<Option<Task>, String> {
        let mut a = JsonObject::new();
        a.insert("uuid".into(), json!(uuid));
        match self.call(Op::Get, a).await {
            Ok(v) => Ok(task_in(&v)),
            Err(e) if e.contains("no task") || e.contains("not found") || e.contains("404") => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// One task exactly as runway sends it (the object with its `uuid`), for keeping how it was
    /// before a card changes it. `None` if runway does not know it.
    pub async fn get_raw(&self, uuid: &str) -> Result<Option<Value>, String> {
        let mut a = JsonObject::new();
        a.insert("uuid".into(), json!(uuid));
        match self.call(Op::Get, a).await {
            Ok(v) => Ok(raw_task_in(&v)),
            Err(e) if e.contains("no task") || e.contains("not found") || e.contains("404") => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// The pending tasks.
    pub async fn pending(&self) -> Result<Vec<Task>, String> {
        let mut a = JsonObject::new();
        a.insert("status".into(), json!("pending"));
        let v = self.call(Op::List, a).await?;
        Ok(tasks_in(&v)
            .into_iter()
            .filter(|t| !t.is_closed())
            .collect())
    }

    /// Several tasks by uuid: the pending list if there is a list tool, else one by one.
    pub async fn tasks(&self, uuids: &[String]) -> Result<HashMap<String, Task>, String> {
        let has_list = self
            .conn
            .lock()
            .await
            .as_ref()
            .map(|c| c.tools.contains_key(&Op::List));
        let mut out = HashMap::new();
        if has_list != Some(false)
            && let Ok(all) = self.pending().await
        {
            for t in all {
                out.insert(t.uuid.clone(), t);
            }
            return Ok(out);
        }
        for u in uuids {
            if let Some(t) = self.get(u).await? {
                out.insert(u.clone(), t);
            }
        }
        Ok(out)
    }
}

fn short(s: &str) -> String {
    if s.chars().count() > 200 {
        s.chars().take(200).collect::<String>() + "…"
    } else {
        s.to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Requests in runway

/// What kind of task a request is in runway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The person has to do it: an action in the inbox.
    Person,
    /// Archy works on it: „Warten auf: Archy“.
    Archy,
    /// A reminder with a time.
    Reminder,
}

pub fn kind_of(req: &Request) -> Kind {
    let h = &req.header;
    if h.background {
        Kind::Archy
    } else if h.remind.is_some() {
        Kind::Reminder
    } else {
        Kind::Person
    }
}

/// The task a request should be in runway.
pub fn desired(req: &Request, config: &RunwayConfig) -> NewTask {
    let h = &req.header;
    let kind = kind_of(req);
    let mut tags = Vec::new();
    if kind == Kind::Archy {
        tags.push(WAITING_TAG.to_string());
    }
    if kind != Kind::Person && !config.tag.is_empty() {
        tags.push(config.tag.clone());
    }
    let due = if kind == Kind::Archy {
        None
    } else {
        req.wake_at().map(|w| w.with_timezone(&Utc))
    };
    let description = if kind == Kind::Reminder && !h.title.to_lowercase().starts_with("erinner") {
        format!("Erinnerung: {}", h.title)
    } else {
        h.title.clone()
    };
    NewTask {
        description,
        project: if kind == Kind::Person {
            String::new()
        } else {
            config.project.clone()
        },
        tags,
        due,
        annotation: String::new(),
    }
}

/// A history line worth an annotation (the background run's planned/started lines are not).
fn annotation_of(line: &str) -> Option<String> {
    if line.contains(requests::RUN_PLANNED) || line.contains(requests::RUN_STARTED) {
        return None;
    }
    let text = line.trim().trim_start_matches("- ").trim();
    (!text.is_empty()).then(|| format!("Agent Archy: {text}"))
}

/// The first annotation of a new task: who, which request, the free text, the history so far.
fn first_annotation(req: &Request, tz: Tz) -> String {
    let h = &req.header;
    let mut parts = Vec::new();
    let since = DateTime::parse_from_rfc3339(&h.created)
        .map(|t| t.with_timezone(&tz).format("%d.%m.%Y %H:%M").to_string())
        .unwrap_or_default();
    parts.push(match kind_of(req) {
        Kind::Archy => format!("Warten auf: Archy (Anliegen {}, seit {since})", h.id),
        Kind::Reminder => format!(
            "Erinnerung von Agent Archy (Anliegen {}): „{}“",
            h.id,
            h.remind.as_deref().unwrap_or_default()
        ),
        Kind::Person => format!("Erfasst von Agent Archy (Anliegen {}, {since})", h.id),
    });
    if !h.next_step.trim().is_empty() {
        parts.push(format!("Nächster Schritt: {}", h.next_step.trim()));
    }
    if !req.body.trim().is_empty() {
        parts.push(req.body.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    parts.join(" — ")
}

/// Does this request still need to go to runway (after a restart)?
pub fn needs_push(req: &Request) -> bool {
    let h = &req.header;
    match &h.runway_uuid {
        None => h.state.is_active(),
        Some(_) => h.runway_notes.unwrap_or(0) < req.history.len(),
    }
}

/// What the sync task tells the hub after a push.
#[derive(Debug, Clone, PartialEq)]
pub struct Synced {
    pub id: String,
    pub uuid: Option<String>,
    /// History lines that are in runway now.
    pub notes: usize,
}

/// The local requests as the list tool needs them (from the hub, [`AgendaOp::RunwayLocal`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalRequest {
    pub id: String,
    pub title: String,
    pub state: String,
    pub next_step: String,
    pub uuid: Option<String>,
    pub wake_at: Option<String>,
    pub remind: Option<String>,
    pub background: bool,
}

impl LocalRequest {
    pub fn of(r: &Request) -> Self {
        let h = &r.header;
        Self {
            id: h.id.clone(),
            title: h.title.clone(),
            state: h.state.as_str().into(),
            next_step: h.next_step.clone(),
            uuid: h.runway_uuid.clone(),
            wake_at: h.wake_at.clone(),
            remind: h.remind.clone(),
            background: h.background,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The sync task

/// The hub's end of the sync task: every saved request goes here.
#[derive(Debug, Clone)]
pub struct RunwaySync {
    tx: mpsc::UnboundedSender<Request>,
    /// The connection itself (step 8e: its settings and health for the hub); none in tests.
    runway: Option<Arc<Runway>>,
}

impl RunwaySync {
    pub fn push(&self, req: &Request) {
        let _ = self.tx.send(req.clone());
    }

    /// The connection behind this end, if any (its settings, its [`Health`]).
    pub fn runway(&self) -> Option<&Arc<Runway>> {
        self.runway.as_ref()
    }

    /// A sync end whose requests land in `rx` (tests).
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<Request>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx, runway: None }, rx)
    }
}

/// What the sync task remembers per request (survives a hub snapshot that is older than the
/// last push).
#[derive(Debug, Default)]
struct Pushed {
    /// `created` of the request this entry is about: an id used again for a new request (a
    /// test instance put back to a clean state while the core runs) starts afresh.
    created: String,
    uuid: Option<String>,
    notes: usize,
    sent: Option<NewTask>,
    closed: bool,
}

struct Worker {
    runway: Arc<Runway>,
    hub: HubHandle,
    tz: Tz,
    pushed: HashMap<String, Pushed>,
    /// Uuids runway reported as completed or deleted (nothing more is sent there).
    closed_in_runway: HashSet<String>,
}

/// Start the sync task. Returns the end the hub pushes into.
pub fn spawn(
    runway: Arc<Runway>,
    hub: HubHandle,
    tz: Tz,
    shutdown: CancellationToken,
) -> RunwaySync {
    let (mut sync, rx) = RunwaySync::channel();
    sync.runway = Some(runway.clone());
    let worker = Worker {
        runway,
        hub,
        tz,
        pushed: HashMap::new(),
        closed_in_runway: HashSet::new(),
    };
    tokio::spawn(worker.run(rx, shutdown));
    sync
}

impl Worker {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Request>, shutdown: CancellationToken) {
        let mut waiting: BTreeMap<String, Request> = BTreeMap::new();
        let mut retry = tokio::time::interval(RETRY_AFTER);
        retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut poll = tokio::time::interval(self.runway.config.poll);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut failed: BTreeMap<String, Request> = BTreeMap::new();
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                got = rx.recv() => {
                    let Some(req) = got else { break };
                    waiting.insert(req.header.id.clone(), req);
                    // take what else is queued: the newest snapshot of each request wins
                    while let Ok(r) = rx.try_recv() {
                        waiting.insert(r.header.id.clone(), r);
                    }
                }
                _ = retry.tick() => {
                    waiting.extend(std::mem::take(&mut failed));
                }
                _ = poll.tick() => {
                    self.pull().await;
                    continue;
                }
            }
            for (id, req) in std::mem::take(&mut waiting) {
                match self.push(&req).await {
                    Ok(Some(s)) => {
                        let _ = self.hub.agenda(AgendaOp::RunwaySynced(s)).await;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        warn!(request_id = id, "runway: {e}; tried again in a minute");
                        failed.insert(id, req);
                    }
                }
            }
        }
    }

    /// Bring one request into runway. `None`: nothing to tell the hub.
    async fn push(&mut self, req: &Request) -> Result<Option<Synced>, String> {
        let h = &req.header;
        let id = h.id.clone();
        let n = req.history.len();
        let (uuid, notes_done, sent, closed) = {
            let e = self.pushed.entry(id.clone()).or_default();
            if e.created != h.created {
                *e = Pushed {
                    created: h.created.clone(),
                    ..Default::default()
                };
            }
            (
                e.uuid.clone().or_else(|| h.runway_uuid.clone()),
                e.notes.max(h.runway_notes.unwrap_or(0)),
                e.sent.clone(),
                e.closed,
            )
        };
        let want = desired(req, &self.runway.config);
        let Some(uuid) = uuid else {
            if !h.state.is_active() {
                // opened and closed while runway was away: nothing to add there
                return Ok(Some(Synced {
                    id,
                    uuid: None,
                    notes: n,
                }));
            }
            let mut new = want.clone();
            new.annotation = first_annotation(req, self.tz);
            let task = self.runway.create(&new).await?;
            info!(request_id = id, kind = ?kind_of(req), "request put into runway");
            self.remember(&id, &task.uuid, n, want);
            return Ok(Some(Synced {
                id,
                uuid: Some(task.uuid),
                notes: n,
            }));
        };
        if closed || self.closed_in_runway.contains(&uuid) {
            self.remember(&id, &uuid, n, want);
            let lagging = h.runway_uuid.is_none() || h.runway_notes != Some(n);
            return Ok(lagging.then_some(Synced {
                id,
                uuid: Some(uuid),
                notes: n,
            }));
        }
        if h.state.is_active() && sent.as_ref() != Some(&want) {
            let old_tags = sent.map(|s| s.tags).unwrap_or_default();
            self.runway.modify(&uuid, &want, &old_tags).await?;
        }
        for line in req.history.iter().skip(notes_done) {
            if let Some(text) = annotation_of(line) {
                self.runway.annotate(&uuid, &text).await?;
            }
        }
        self.remember(&id, &uuid, n, want);
        if !h.state.is_active() {
            self.close(req, &uuid).await?;
        }
        if h.runway_uuid.as_deref() == Some(uuid.as_str()) && h.runway_notes == Some(n) {
            return Ok(None);
        }
        Ok(Some(Synced {
            id,
            uuid: Some(uuid),
            notes: n,
        }))
    }

    fn remember(&mut self, id: &str, uuid: &str, notes: usize, sent: NewTask) {
        let e = self.pushed.entry(id.to_string()).or_default();
        e.uuid = Some(uuid.to_string());
        e.notes = notes;
        e.sent = Some(sent);
    }

    async fn close(&mut self, req: &Request, uuid: &str) -> Result<(), String> {
        if req.header.state == RequestState::Dropped {
            self.runway.delete(uuid).await?;
        } else {
            self.runway.complete(uuid).await?;
        }
        self.pushed.entry(req.header.id.clone()).or_default().closed = true;
        info!(
            request_id = req.header.id,
            state = req.header.state.as_str(),
            "request closed in runway"
        );
        Ok(())
    }

    /// Look at the linked tasks: closed in runway → closed here; a new due date of a reminder →
    /// a new wake time.
    async fn pull(&mut self) {
        // requests written past the store (the nightly dream's) and earlier failures
        let _ = self.hub.agenda(AgendaOp::RunwayPushPending).await;
        let Ok(text) = self.hub.agenda(AgendaOp::RunwayLocal).await else {
            return;
        };
        let local: Vec<LocalRequest> = serde_json::from_str(&text).unwrap_or_default();
        let linked: Vec<&LocalRequest> = local
            .iter()
            .filter(|r| r.uuid.is_some() && matches!(r.state.as_str(), "open" | "waiting"))
            .collect();
        if linked.is_empty() {
            return;
        }
        for r in linked {
            let uuid = r.uuid.clone().unwrap_or_default();
            let task = match self.runway.get(&uuid).await {
                Ok(t) => t,
                Err(e) => {
                    debug!("runway pull: {e}");
                    return;
                }
            };
            match task {
                None => self.closed_remotely(r, &uuid, true).await,
                Some(t) if t.status == "deleted" => self.closed_remotely(r, &uuid, true).await,
                Some(t) if t.status == "completed" => self.closed_remotely(r, &uuid, false).await,
                Some(t) => {
                    let Some(due) = t.due else { continue };
                    if r.remind.is_none() || r.background {
                        continue;
                    }
                    let local_due = r
                        .wake_at
                        .as_deref()
                        .and_then(|w| DateTime::parse_from_rfc3339(w).ok())
                        .map(|w| w.with_timezone(&Utc));
                    let differs =
                        local_due.is_none_or(|l| (l - due).num_seconds().abs() >= SAME_TIME_S);
                    if differs && due > Utc::now() {
                        let wake = crate::clock::rfc3339(&due.with_timezone(&self.tz));
                        // what the hub saves now must not be pushed back as a change
                        if let Some(e) = self.pushed.get_mut(&r.id)
                            && let Some(s) = e.sent.as_mut()
                        {
                            s.due = Some(due);
                        }
                        let _ = self
                            .hub
                            .agenda(AgendaOp::RequestUpdate(requests::RequestUpdateArgs {
                                id: r.id.clone(),
                                wake_at: Some(wake),
                                note: Some("Termin in runway geändert".into()),
                                ..Default::default()
                            }))
                            .await;
                        info!(request_id = r.id, "reminder moved: new due date in runway");
                    }
                }
            }
        }
    }

    async fn closed_remotely(&mut self, r: &LocalRequest, uuid: &str, dropped: bool) {
        self.closed_in_runway.insert(uuid.to_string());
        let _ = self
            .hub
            .agenda(AgendaOp::RequestClose(requests::RequestCloseArgs {
                id: r.id.clone(),
                outcome: if dropped {
                    "in runway gelöscht".into()
                } else {
                    "in runway erledigt".into()
                },
                dropped: Some(dropped),
            }))
            .await;
        info!(
            request_id = r.id,
            dropped, "request closed: done or deleted in runway"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The Mappe's runway (step 8c): a card's `runway.*` payload runs as exactly that call

impl Runway {
    /// Call one runway tool by its name with exactly these arguments (a card of the Mappe:
    /// what was shown is what runs, nothing is reshaped). Connects (again) when needed.
    pub async fn call_named(&self, tool: &str, arguments: JsonObject) -> Result<Value, String> {
        let r = self.call_named_once(tool, arguments).await;
        self.record(&r);
        r
    }

    async fn call_named_once(&self, tool: &str, arguments: JsonObject) -> Result<Value, String> {
        let mut guard = self.conn.lock().await;
        for attempt in 0..2 {
            if guard
                .as_ref()
                .is_none_or(|c| c.client.is_transport_closed())
            {
                *guard = Some(self.connect().await.map_err(|e| format!("runway: {e}"))?);
            }
            let conn = guard.as_ref().expect("connected");
            let params =
                CallToolRequestParams::new(tool.to_string()).with_arguments(arguments.clone());
            match tokio::time::timeout(CALL_TIMEOUT, conn.client.call_tool(params)).await {
                Ok(Ok(r)) => {
                    let v = result_json(&r);
                    if r.is_error == Some(true) {
                        let why = v
                            .get("detail")
                            .and_then(Value::as_str)
                            .map(String::from)
                            .unwrap_or_else(|| short(&v.to_string()));
                        return Err(format!("runway {tool}: {why}"));
                    }
                    return Ok(v);
                }
                Ok(Err(e)) if attempt == 0 => {
                    debug!("runway call failed, connecting again: {e}");
                    *guard = None;
                }
                Ok(Err(e)) => return Err(format!("runway: {e}")),
                Err(_) => {
                    *guard = None;
                    return Err(format!(
                        "runway: no answer within {} s",
                        CALL_TIMEOUT.as_secs()
                    ));
                }
            }
        }
        Err("runway: not reachable".into())
    }
}

/// The Mappe's executor's way to runway (the core's own connection).
pub struct MappeRunway(pub Arc<Runway>);

impl crate::mappe::RunwayClient for MappeRunway {
    fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
    ) -> crate::snapshot::BoxFuture<Result<String, String>> {
        let tool = tool.to_string();
        let rw = self.0.clone();
        Box::pin(async move {
            let args = match arguments {
                Value::Object(m) => m,
                _ => JsonObject::new(),
            };
            let v = rw.call_named(&tool, args).await?;
            Ok(match v {
                Value::String(s) => s,
                other => other.to_string(),
            })
        })
    }

    /// „Nein, mache ich selbst“: an inbox action for the person (no project, no tag: the
    /// cockpit's `docs/gtd.md`), the card named in an annotation.
    fn create_action(
        &self,
        title: &str,
        note: &str,
    ) -> crate::snapshot::BoxFuture<Result<String, String>> {
        let rw = self.0.clone();
        let t = NewTask {
            description: title.to_string(),
            annotation: note.to_string(),
            ..Default::default()
        };
        Box::pin(async move { rw.create(&t).await.map(|task| task.uuid) })
    }

    fn get_task(&self, uuid: &str) -> crate::snapshot::BoxFuture<Result<Option<Value>, String>> {
        let rw = self.0.clone();
        let uuid = uuid.to_string();
        Box::pin(async move { rw.get_raw(&uuid).await })
    }
}

// ---------------------------------------------------------------------------------------------
// „Was ist noch offen?“

/// `requests_list` (open and waiting ones) from runway: each linked request as runway has it,
/// those not in runway yet from the file, and the pending tasks tagged for Archy that no
/// request knows. Without runway: the local list with a note.
pub async fn list_open(runway: &Runway, hub: &HubHandle, tz: Tz) -> Result<String, String> {
    let text = hub.agenda(AgendaOp::RunwayLocal).await?;
    let local: Vec<LocalRequest> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let active: Vec<&LocalRequest> = local
        .iter()
        .filter(|r| matches!(r.state.as_str(), "open" | "waiting"))
        .collect();
    let uuids: Vec<String> = active.iter().filter_map(|r| r.uuid.clone()).collect();
    let tasks = match runway.tasks(&uuids).await {
        Ok(t) => t,
        Err(e) => {
            warn!("runway list: {e}");
            let fallback = hub
                .agenda(AgendaOp::RequestsList(requests::RequestsListArgs::default()))
                .await?;
            return Ok(format!(
                "runway is not reachable right now; the local list instead (the core brings it up to date later):\n{fallback}"
            ));
        }
    };
    Ok(render_open(&active, &tasks, &runway.config.tag, tz))
}

fn when(t: DateTime<Utc>, tz: Tz) -> String {
    t.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string()
}

/// The text of [`list_open`].
pub fn render_open(
    active: &[&LocalRequest],
    tasks: &HashMap<String, Task>,
    tag: &str,
    tz: Tz,
) -> String {
    let mut lines = Vec::new();
    let mut known = HashSet::new();
    for r in active {
        let mut s = format!("{} [{}] ", r.id, r.state);
        match r.uuid.as_ref().and_then(|u| tasks.get(u)) {
            Some(t) => {
                known.insert(t.uuid.clone());
                s.push_str(&t.description);
                if !t.project.is_empty() {
                    s.push_str(&format!(" · Projekt {}", t.project));
                }
                if !t.tags.is_empty() {
                    s.push_str(&format!(" · +{}", t.tags.join(" +")));
                }
                if let Some(d) = t.due {
                    s.push_str(&format!(" · fällig {}", when(d, tz)));
                }
                s.push_str(" · in runway");
            }
            None if r.uuid.is_some() => {
                s.push_str(&r.title);
                s.push_str(" · in runway nicht mehr offen (wird hier gleich geschlossen)");
            }
            None => {
                s.push_str(&r.title);
                if let Some(w) = &r.wake_at {
                    s.push_str(&format!(" · wake {w}"));
                }
                s.push_str(" · noch nicht in runway");
            }
        }
        if !r.next_step.trim().is_empty() {
            s.push_str(&format!(" — next: {}", r.next_step.trim()));
        }
        if let Some(rm) = &r.remind {
            s.push_str(&format!(" · remind „{rm}“"));
        }
        if r.background {
            s.push_str(" · background");
        }
        lines.push(s);
    }
    if !tag.is_empty() {
        let mut others: Vec<&Task> = tasks
            .values()
            .filter(|t| !known.contains(&t.uuid) && t.tags.iter().any(|x| x == tag))
            .collect();
        others.sort_by_key(|t| (t.due, t.description.clone()));
        for t in others {
            let mut s = format!(
                "runway {} {}",
                &t.uuid[..t.uuid.len().min(8)],
                t.description
            );
            if let Some(d) = t.due {
                s.push_str(&format!(" · fällig {}", when(d, tz)));
            }
            s.push_str(&format!(" · +{} (no request of yours)", t.tags.join(" +")));
            lines.push(s);
        }
    }
    if lines.is_empty() {
        return "No open requests (runway has nothing open for you either).".into();
    }
    format!(
        "Open requests, as they are in runway (the person's task list):\n{}",
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests;
