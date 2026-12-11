//! Modules at run time (step 5): read the manifests in `modules.d`, connect to every capability
//! with an MCP interface as MCP client and offer its tools through the core's own MCP endpoint
//! as `<module>_<tool>`. Every call goes through the guardian ([`HubMsg::Authorize`]), is
//! logged (`kind: "mcp"`) and then forwarded to the module.
//!
//! A supervisor task reads the folder every `poll` interval (default 2 s), connects new modules,
//! drops removed ones, checks the connected ones (`tools/list`) and reconnects those that are
//! down. When the set of offered tools changes, connected MCP sessions get
//! `notifications/tools/list_changed` and the hub tells the thinker (`tools_changed`).

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use protocol::ActionEntry;
use rmcp::{
    RoleClient, RoleServer, ServiceExt,
    model::{CallToolRequestParams, CallToolResult, ContentBlock, JsonObject, Tool},
    service::{Peer, RunningService},
    transport::StreamableHttpClientTransport,
};
use serde::Deserialize;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::{
    clock,
    hub::{HubHandle, HubMsg},
    mcp::SERVER_NAME,
};

/// Risk of a module tool that has no `risk` in the manifest.
pub const DEFAULT_RISK: &str = "change";
/// Risk classes a manifest may name.
pub const RISKS: [&str; 4] = ["read", "change", "final", "outside"];
/// Time for connecting to a module and listing its tools.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Time for the regular health check of a connected module.
const CHECK_TIMEOUT: Duration = Duration::from_secs(3);
/// Time a forwarded tool call may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

// ---------------------------------------------------------------------------------------------
// Manifest

/// The parts of a manifest (docs/MODULES.md) the core needs; unknown fields are allowed.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub manifest: u32,
    pub name: String,
    pub kind: String,
    pub description: String,
    pub version: String,
    pub unit: String,
    #[serde(default)]
    pub languages: Vec<String>,
    pub interface: Vec<Interface>,
    #[serde(default)]
    pub tool: Vec<ToolDecl>,
    pub check: toml::Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Interface {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolDecl {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub risk: Option<String>,
}

/// What the core needs to connect to one capability module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSpec {
    pub name: String,
    /// `http://…/mcp`, environment variables expanded.
    pub endpoint: String,
    /// `risk` per tool name from the manifest.
    pub risks: BTreeMap<String, String>,
}

impl ModuleSpec {
    /// Declared risk of a tool (without the module prefix); missing = [`DEFAULT_RISK`].
    pub fn risk(&self, tool: &str) -> &str {
        self.risks.get(tool).map_or(DEFAULT_RISK, String::as_str)
    }
}

fn valid_module_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Parse one manifest. `Ok(None)`: valid, but nothing for the core to connect to (not a
/// capability, or no MCP server interface).
pub fn parse_manifest(text: &str, file_stem: &str) -> Result<Option<ModuleSpec>, String> {
    let m: Manifest = toml::from_str(text).map_err(|e| e.message().to_string())?;
    if m.manifest != 0 {
        return Err(format!("unknown manifest version {}", m.manifest));
    }
    if !valid_module_name(&m.name) {
        return Err(format!(
            "invalid name '{}' (lower case letters, digits and '-')",
            m.name
        ));
    }
    if m.name != file_stem {
        warn!(
            name = m.name,
            file = file_stem,
            "module name differs from the file name"
        );
    }
    if m.interface.is_empty() {
        return Err("no [[interface]]".into());
    }
    let mut risks = BTreeMap::new();
    for t in &m.tool {
        if let Some(r) = &t.risk
            && !RISKS.contains(&r.as_str())
        {
            return Err(format!(
                "tool '{}': unknown risk '{r}' (read, change, final, outside)",
                t.name
            ));
        }
        risks.insert(
            t.name.clone(),
            t.risk.clone().unwrap_or_else(|| DEFAULT_RISK.into()),
        );
    }
    if m.kind != "capability" {
        return Ok(None);
    }
    let Some(endpoint) = m
        .interface
        .iter()
        .find(|i| i.kind == "mcp" && i.side.as_deref().unwrap_or("server") == "server")
        .and_then(|i| i.endpoint.as_deref())
    else {
        return Ok(None);
    };
    let endpoint = expand_env(endpoint);
    if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
        return Err(format!(
            "MCP endpoint '{endpoint}' is not http(s); only streamable HTTP is supported"
        ));
    }
    Ok(Some(ModuleSpec {
        name: m.name,
        endpoint,
        risks,
    }))
}

/// Expand `$VAR` and `${VAR}` (unknown variables become empty).
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let (name, tail) = if let Some(inner) = after.strip_prefix('{') {
            match inner.find('}') {
                Some(j) => (&inner[..j], &inner[j + 1..]),
                None => ("", after),
            }
        } else {
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            (&after[..end], &after[end..])
        };
        if name.is_empty() {
            out.push('$');
            rest = after;
        } else {
            out.push_str(&std::env::var(name).unwrap_or_default());
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// Read every `*.toml` in `dir`. Returns the capability modules and the invalid files with
/// their error.
pub fn scan_dir(dir: &Path) -> (BTreeMap<String, ModuleSpec>, BTreeMap<PathBuf, String>) {
    let mut specs = BTreeMap::new();
    let mut invalid = BTreeMap::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                invalid.insert(dir.to_path_buf(), format!("cannot read folder: {e}"));
            }
            return (specs, invalid);
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    paths.sort();
    for path in paths {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let result = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read: {e}"))
            .and_then(|text| parse_manifest(&text, &stem));
        match result {
            Ok(Some(spec)) => {
                if specs.contains_key(&spec.name) {
                    invalid.insert(path, format!("module '{}' is defined twice", spec.name));
                } else {
                    specs.insert(spec.name.clone(), spec);
                }
            }
            Ok(None) => {}
            Err(e) => {
                invalid.insert(path, e);
            }
        }
    }
    (specs, invalid)
}

// ---------------------------------------------------------------------------------------------
// Registry shared with the MCP endpoint

#[derive(Debug, Clone)]
struct Entry {
    spec: ModuleSpec,
    /// `Some` while connected.
    peer: Option<Peer<RoleClient>>,
    /// The module's own tools (names without prefix).
    tools: Vec<Tool>,
    /// Why it is not connected.
    error: Option<String>,
}

/// The modules known to the core, shared between the supervisor and every MCP session.
#[derive(Debug)]
pub struct Modules {
    hub: HubHandle,
    entries: RwLock<BTreeMap<String, Entry>>,
    /// MCP sessions of the core's own endpoint (for `tools/list_changed`).
    sessions: Mutex<Vec<Peer<RoleServer>>>,
    /// Wakes the supervisor early (a call found a module down).
    wake: Notify,
}

/// Where a prefixed tool name leads.
struct Resolved {
    module: String,
    tool: String,
    risk: String,
    peer: Option<Peer<RoleClient>>,
    error: Option<String>,
}

impl Modules {
    pub fn new(hub: HubHandle) -> Arc<Self> {
        Arc::new(Self {
            hub,
            entries: RwLock::new(BTreeMap::new()),
            sessions: Mutex::new(Vec::new()),
            wake: Notify::new(),
        })
    }

    /// Names of the connected modules.
    pub fn connected(&self) -> Vec<String> {
        self.entries
            .read()
            .unwrap()
            .values()
            .filter(|e| e.peer.is_some())
            .map(|e| e.spec.name.clone())
            .collect()
    }

    /// The tools offered by connected modules, named `<module>_<tool>`, sorted by name.
    pub fn tools(&self) -> Vec<Tool> {
        let entries = self.entries.read().unwrap();
        let mut out: Vec<Tool> = entries
            .values()
            .filter(|e| e.peer.is_some())
            .flat_map(|e| {
                e.tools.iter().map(|t| {
                    let mut t = t.clone();
                    t.name = format!("{}_{}", e.spec.name, t.name).into();
                    t
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// One offered tool by its prefixed name.
    pub fn tool(&self, name: &str) -> Option<Tool> {
        let (module, tool) = name.split_once('_')?;
        let entries = self.entries.read().unwrap();
        let e = entries.get(module).filter(|e| e.peer.is_some())?;
        let mut t = e.tools.iter().find(|t| t.name == tool)?.clone();
        t.name = name.to_string().into();
        Some(t)
    }

    /// The manifest risk of a module tool by its prefixed name (`desktop_theme_set`); `None`:
    /// not a tool of a known module.
    pub fn declared_risk(&self, name: &str) -> Option<String> {
        self.resolve(name).map(|r| r.risk)
    }

    /// Is `name` a tool of a module the core knows (connected or not)?
    pub fn handles(&self, name: &str) -> bool {
        name.split_once('_')
            .is_some_and(|(m, _)| self.entries.read().unwrap().contains_key(m))
    }

    fn resolve(&self, name: &str) -> Option<Resolved> {
        let (module, tool) = name.split_once('_')?;
        let entries = self.entries.read().unwrap();
        let e = entries.get(module)?;
        Some(Resolved {
            module: module.to_string(),
            tool: tool.to_string(),
            risk: e.spec.risk(tool).to_string(),
            peer: e.peer.clone(),
            error: e.error.clone(),
        })
    }

    /// Remember an MCP session of the core's endpoint for `tools/list_changed`.
    pub fn add_session(&self, peer: Peer<RoleServer>) {
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|p| !p.is_transport_closed());
        sessions.push(peer);
    }

    /// Send `notifications/tools/list_changed` to every open MCP session.
    fn notify_sessions(&self) {
        let peers: Vec<_> = {
            let mut sessions = self.sessions.lock().unwrap();
            sessions.retain(|p| !p.is_transport_closed());
            sessions.clone()
        };
        debug!(sessions = peers.len(), "tools/list_changed");
        for peer in peers {
            tokio::spawn(async move {
                if let Err(e) = peer.notify_tool_list_changed().await {
                    debug!("cannot send tools/list_changed: {e}");
                }
            });
        }
    }

    /// A call found the module down: forget the connection and let the supervisor reconnect.
    fn mark_down(&self, module: &str, error: String) {
        if let Some(e) = self.entries.write().unwrap().get_mut(module) {
            e.peer = None;
            e.error = Some(error);
        }
        self.wake.notify_one();
    }

    fn log(
        &self,
        full_name: &str,
        input: serde_json::Value,
        risk: &str,
        decision: &str,
        reason: String,
        snapshots: Vec<String>,
    ) {
        self.hub.log_action(ActionEntry {
            input_rewritten: None,
            ts_ms: clock::now_ms(),
            turn_id: None, // the hub fills in the running turn
            kind: "mcp".into(),
            tool: full_name.to_string(),
            input,
            decision: decision.into(),
            reason,
            risk: Some(risk.to_string()),
            snapshots,
        });
    }

    /// Call a module tool by its prefixed name: guardian, action log, forward. Errors the model
    /// should read come back as a tool result with `is_error`; `None` = no such module.
    pub async fn call(&self, name: &str, arguments: Option<JsonObject>) -> Option<CallToolResult> {
        let r = self.resolve(name)?;
        let full_name = format!("mcp__{SERVER_NAME}__{name}");
        let input = serde_json::Value::Object(arguments.clone().unwrap_or_default());

        let Some(peer) = r.peer else {
            let why = r.error.unwrap_or_else(|| "not connected yet".into());
            let text = format!(
                "The module '{}' is not reachable right now ({why}). The core reconnects \
                 automatically every few seconds; try again shortly, or tell the person that \
                 this part of the computer is not available at the moment.",
                r.module
            );
            self.log(
                &full_name,
                input,
                &r.risk,
                "deny",
                format!("module not reachable: {why}"),
                Vec::new(),
            );
            return Some(error_result(text));
        };

        // The guardian decides (snapshot before `change`, confirmation for `outside`).
        let (tx, rx) = oneshot::channel();
        self.hub.send(HubMsg::Authorize {
            tool: full_name.clone(),
            input: input.clone(),
            declared_risk: Some(r.risk.clone()),
            reply: tx,
            lane: crate::hub::mcp_lane(),
            run: crate::hub::mcp_run(),
        });
        let auth = match rx.await {
            Ok(a) => a,
            Err(_) => {
                self.log(
                    &full_name,
                    input,
                    &r.risk,
                    "deny",
                    "guardian not available".into(),
                    Vec::new(),
                );
                return Some(error_result(
                    "The core's guardian is not available, the action was not carried out.".into(),
                ));
            }
        };
        if !auth.allow {
            let message = auth
                .message
                .unwrap_or_else(|| "The guardian denied this action.".into());
            // the hub already logged the guardian's decision
            return Some(error_result(message));
        }

        let mut params = CallToolRequestParams::new(r.tool.clone());
        if let Some(args) = arguments {
            params = params.with_arguments(args);
        }
        let outcome = tokio::time::timeout(CALL_TIMEOUT, peer.call_tool(params)).await;
        let (result, reason) = match outcome {
            Ok(Ok(result)) => {
                let reason = if result.is_error == Some(true) {
                    format!("failed: {}", first_text(&result))
                } else {
                    "module tool".to_string()
                };
                (result, reason)
            }
            Ok(Err(e)) => {
                let why = e.to_string();
                warn!(
                    module = r.module,
                    tool = r.tool,
                    "module call failed: {why}"
                );
                self.mark_down(&r.module, why.clone());
                (
                    error_result(format!(
                        "The module '{}' did not answer ({why}). The core reconnects \
                         automatically; try again in a few seconds.",
                        r.module
                    )),
                    format!("failed: {why}"),
                )
            }
            Err(_) => (
                error_result(format!(
                    "The module '{}' did not finish '{}' within {} s.",
                    r.module,
                    r.tool,
                    CALL_TIMEOUT.as_secs()
                )),
                "failed: timeout".to_string(),
            ),
        };
        // The hub logged the decision (risk, snapshots); only a failure gets its own entry.
        if reason != "module tool" {
            self.log(&full_name, input, &r.risk, "allow", reason, auth.snapshots);
        }
        Some(result)
    }
}

fn error_result(text: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

fn first_text(result: &CallToolResult) -> String {
    let t = result
        .content
        .iter()
        .find_map(|c| c.as_text().map(|t| t.text.clone()))
        .unwrap_or_default();
    if t.chars().count() > 200 {
        t.chars().take(200).collect::<String>() + "…"
    } else {
        t
    }
}

// ---------------------------------------------------------------------------------------------
// Supervisor

type Client = RunningService<RoleClient, ()>;

async fn connect(spec: &ModuleSpec) -> Result<(Client, Vec<Tool>), String> {
    let transport = StreamableHttpClientTransport::from_uri(spec.endpoint.clone());
    let client = tokio::time::timeout(CONNECT_TIMEOUT, ().serve(transport))
        .await
        .map_err(|_| "timeout while connecting".to_string())?
        .map_err(|e| e.to_string())?;
    let tools = tokio::time::timeout(CONNECT_TIMEOUT, client.list_all_tools())
        .await
        .map_err(|_| "timeout while listing tools".to_string())?
        .map_err(|e| e.to_string())?;
    Ok((client, tools))
}

async fn check(peer: Peer<RoleClient>) -> Result<Vec<Tool>, String> {
    if peer.is_transport_closed() {
        return Err("connection closed".into());
    }
    tokio::time::timeout(CHECK_TIMEOUT, peer.list_all_tools())
        .await
        .map_err(|_| "no answer to tools/list".to_string())?
        .map_err(|e| e.to_string())
}

struct Supervisor {
    clients: HashMap<String, Client>,
    invalid: BTreeMap<PathBuf, String>,
    /// Last offered tools (as JSON) and connected modules, to notice changes.
    last_tools: serde_json::Value,
    last_connected: Vec<String>,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self {
            clients: HashMap::new(),
            invalid: BTreeMap::new(),
            last_tools: serde_json::json!([]),
            last_connected: Vec::new(),
        }
    }
}

/// Run the supervisor until `shutdown`.
pub async fn run(modules: Arc<Modules>, dir: PathBuf, poll: Duration, shutdown: CancellationToken) {
    info!(dir = %dir.display(), "watching module manifests");
    let mut sup = Supervisor::default();
    loop {
        sup.tick(&modules, &dir).await;
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(poll) => {}
            _ = modules.wake.notified() => {}
        }
    }
    sup.clients.clear(); // dropping the clients closes them
}

impl Supervisor {
    async fn tick(&mut self, modules: &Modules, dir: &Path) {
        let (desired, invalid) = scan_dir(dir);
        for (path, err) in &invalid {
            if self.invalid.get(path) != Some(err) {
                warn!(file = %path.display(), "invalid module manifest, skipped: {err}");
            }
        }
        self.invalid = invalid;

        // Removed or changed manifests: drop the connection.
        let current: Vec<(String, ModuleSpec, bool)> = {
            let entries = modules.entries.read().unwrap();
            entries
                .values()
                .map(|e| (e.spec.name.clone(), e.spec.clone(), e.peer.is_some()))
                .collect()
        };
        for (name, spec, _) in &current {
            if desired.get(name) != Some(spec) {
                info!(module = name, "module manifest removed or changed");
                modules.entries.write().unwrap().remove(name);
                self.clients.remove(name); // dropping the client closes it
            }
        }

        // Check connected modules, (re)connect the others; all at the same time.
        let mut jobs = Vec::new();
        for spec in desired.values() {
            let entry = modules.entries.read().unwrap().get(&spec.name).cloned();
            let peer = entry.as_ref().and_then(|e| e.peer.clone());
            let was_error = entry.as_ref().and_then(|e| e.error.clone());
            match (peer, self.clients.contains_key(&spec.name)) {
                (Some(peer), true) => {
                    let spec = spec.clone();
                    jobs.push(Box::pin(
                        async move { (spec, was_error, Job::Checked(check(peer).await)) },
                    )
                        as std::pin::Pin<Box<dyn Future<Output = _> + Send>>);
                }
                _ => {
                    // marked down by a call, or never connected
                    self.clients.remove(&spec.name);
                    let spec = spec.clone();
                    jobs.push(Box::pin(async move {
                        let r = connect(&spec).await;
                        (spec, was_error, Job::Connected(r))
                    }));
                }
            }
        }
        let results = futures_util::future::join_all(jobs).await;
        for (spec, was_error, job) in results {
            let name = spec.name.clone();
            match job {
                Job::Checked(Ok(tools)) => {
                    if let Some(e) = modules.entries.write().unwrap().get_mut(&name) {
                        e.tools = tools;
                    }
                }
                Job::Connected(Ok((client, tools))) => {
                    info!(
                        module = name,
                        endpoint = spec.endpoint,
                        tools = tools.len(),
                        "module connected"
                    );
                    let peer = client.peer().clone();
                    self.clients.insert(name.clone(), client);
                    modules.entries.write().unwrap().insert(
                        name,
                        Entry {
                            spec,
                            peer: Some(peer),
                            tools,
                            error: None,
                        },
                    );
                }
                Job::Checked(Err(err)) | Job::Connected(Err(err)) => {
                    if was_error.is_none() {
                        warn!(
                            module = name,
                            endpoint = spec.endpoint,
                            "module not reachable: {err}"
                        );
                    } else {
                        debug!(module = name, "module still not reachable: {err}");
                    }
                    self.clients.remove(&name);
                    modules.entries.write().unwrap().insert(
                        name,
                        Entry {
                            spec,
                            peer: None,
                            tools: Vec::new(),
                            error: Some(err),
                        },
                    );
                }
            }
        }

        // Tell the sessions and the thinker if something changed.
        let tools = serde_json::to_value(modules.tools()).unwrap_or_default();
        let connected = modules.connected();
        let tools_changed = tools != self.last_tools;
        if tools_changed {
            modules.notify_sessions();
        }
        if tools_changed || connected != self.last_connected {
            modules.hub.send(HubMsg::Modules {
                connected: connected.clone(),
                tools_changed,
            });
        }
        self.last_tools = tools;
        self.last_connected = connected;
    }
}

enum Job {
    Checked(Result<Vec<Tool>, String>),
    Connected(Result<(Client, Vec<Tool>), String>),
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: &str = r#"
manifest = 0
name = "desktop"
kind = "capability"
description = "Desktop"
version = "0.1.0"
unit = "archentic-desktop.service"
languages = []

[[interface]]
type = "mcp"
side = "server"
endpoint = "http://127.0.0.1:8892/mcp"
mcp_server = "desktop"

[[tool]]
name = "windows"
description = "Windows"
risk = "read"

[[tool]]
name = "theme_set"
description = "Theme"

[check]
url = "http://127.0.0.1:8892/health"
"#;

    #[test]
    fn capability_manifest() {
        let s = parse_manifest(CAP, "desktop").unwrap().unwrap();
        assert_eq!(s.name, "desktop");
        assert_eq!(s.endpoint, "http://127.0.0.1:8892/mcp");
        assert_eq!(s.risk("windows"), "read");
        assert_eq!(s.risk("theme_set"), "change", "missing risk = change");
        assert_eq!(s.risk("unknown"), "change");
    }

    #[test]
    fn other_kinds_are_ignored() {
        let core = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../config/modules.d/core.toml"
        ))
        .unwrap();
        assert_eq!(parse_manifest(&core, "core").unwrap(), None);
    }

    #[test]
    fn invalid_manifests() {
        assert!(parse_manifest("name = \"x\"", "x").is_err());
        let bad_risk = CAP.replace("risk = \"read\"", "risk = \"raed\"");
        assert!(parse_manifest(&bad_risk, "desktop").is_err());
        let bad_name = CAP.replace("name = \"desktop\"", "name = \"Desk_top\"");
        assert!(parse_manifest(&bad_name, "desktop").is_err());
        let unix = CAP.replace("http://127.0.0.1:8892/mcp", "unix:/tmp/x.sock");
        assert!(parse_manifest(&unix, "desktop").is_err());
    }

    #[test]
    fn all_repo_manifests_parse() {
        let dir = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../config/modules.d"
        ));
        let (_, invalid) = scan_dir(dir);
        assert!(invalid.is_empty(), "{invalid:?}");
    }

    #[test]
    fn env_expansion() {
        // SAFETY: test-only variable, set before it is read in this thread
        unsafe { std::env::set_var("ARCHENTIC_TEST_PORT", "8999") };
        assert_eq!(
            expand_env("http://127.0.0.1:$ARCHENTIC_TEST_PORT/mcp"),
            "http://127.0.0.1:8999/mcp"
        );
        assert_eq!(
            expand_env("http://h:${ARCHENTIC_TEST_PORT}/x"),
            "http://h:8999/x"
        );
        assert_eq!(expand_env("a$"), "a$");
    }
}
