//! Step 8d: foreign text is data (`docs/project/contracts/step8-contract.md`, 8d).
//!
//! A run is **tainted** once foreign content came into it: a web page (`WebFetch`, `WebSearch`,
//! `curl`/`wget`), the camera (`vision_*`), a document from a mailbox, from `Downloads` or from the
//! cockpit's `inbox/`, or a tool of another MCP server that reads. The person's own task list,
//! runway, is trusted (step 8e): only entries of its inbox that come from mail are foreign, and
//! that is decided by the tool's result ([`runway_result_foreign`], the thinker reports it with
//! `think_tool_result`), not by its name. While a run is tainted, the
//! rule `foreign_text` ([`crate::rules`]) makes every call that acts outward or is final ask the
//! person (the conversation) or become a card with origin `external` (background, dream), even
//! when it would run on its own otherwise.
//!
//! The core keeps one [`Tracker`]: per lane run (by its turn id) and one entry for the main
//! session ([`MAIN`]), which lasts [`MAIN_TTL_MS`] after the last foreign content or until a fresh
//! session takes over (the conversation goes on with the text in its context). The Claude Code
//! hook (`archyctl guard --hook claude-code`) keeps the same per Claude Code session in a file.
//!
//! Like the guardian, this reads names and paths, not intentions.

use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    guardian::Assessment,
    risk::{self, Risk},
};

/// The key of the main session in a [`Tracker`].
pub const MAIN: &str = "main";
/// The main session counts as tainted this long after the last foreign content (60 min).
pub const MAIN_TTL_MS: u64 = 60 * 60 * 1000;
/// At most this many sources are remembered per run (the first ones).
const MAX_SOURCES: usize = 8;

/// Path components (compared without case) whose files come from outside: mail, downloads,
/// the cockpit's inbox and chat attachments.
pub const FOREIGN_DIRS: [&str; 8] = [
    "inbox",
    "downloads",
    "mail",
    "maildir",
    ".thunderbird",
    "attachments",
    "anhaenge",
    "eingang",
];

/// Core tools (without `mcp__archentic__`) that act outward or change rules, beyond what the
/// guardian classes as `outside`/`final`: while a run is tainted they ask (main) or become a card
/// (lanes). Every core tool whose name starts with `runway_` and does not only read counts too
/// (step 8b: the core speaks to runway itself). Extend this list when a new core tool acts
/// outward.
pub const GUARDED_CORE_TOOLS: [&str; 5] = [
    "lanes_set",
    "brain_user_rule",
    "persona_create",
    "persona_update",
    "mappe_answer",
];

/// What came into a run from outside.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taint {
    /// First foreign content (ms since the epoch).
    pub since_ms: u64,
    /// Latest foreign content.
    pub last_ms: u64,
    /// Where it came from, short (`WebFetch https://…`, `Read ~/cockpit/inbox/…`).
    pub sources: Vec<String>,
}

impl Taint {
    /// Remember one more source.
    pub fn add(&mut self, source: String, now_ms: u64) {
        if self.since_ms == 0 {
            self.since_ms = now_ms;
        }
        self.last_ms = self.last_ms.max(now_ms);
        if !self.sources.contains(&source) && self.sources.len() < MAX_SOURCES {
            self.sources.push(source);
        }
    }

    /// The sources in one line, for reasons and questions.
    pub fn sources_line(&self) -> String {
        self.sources.join(", ")
    }
}

/// Which runs are tainted, by key (turn id of a lane run, or [`MAIN`]).
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    runs: HashMap<String, Taint>,
    /// Step 8e: runway tasks that came in as foreign text (by uuid).
    foreign_tasks: std::collections::HashSet<String>,
}

impl Tracker {
    /// Foreign content came into the run `key`.
    pub fn mark(&mut self, key: &str, source: String, now_ms: u64) {
        self.runs
            .entry(key.to_string())
            .or_default()
            .add(source, now_ms);
    }

    /// The taint of run `key`, if any (the main session's only within [`MAIN_TTL_MS`]).
    pub fn get(&self, key: &str, now_ms: u64) -> Option<&Taint> {
        let t = self.runs.get(key)?;
        if key == MAIN && now_ms.saturating_sub(t.last_ms) > MAIN_TTL_MS {
            return None;
        }
        Some(t)
    }

    /// The run ended (lane) or a fresh session took over (main).
    pub fn clear(&mut self, key: &str) {
        self.runs.remove(key);
    }
}

/// Shorten for a source line.
fn short(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        s
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// `~/x` and relative paths made absolute (relative to `cwd`, if known), `.` and `..` resolved
/// lexically.
pub fn absolute_path(p: &str, cwd: Option<&Path>, home: &str) -> Option<PathBuf> {
    let p = p.trim();
    if p.is_empty() {
        return None;
    }
    let raw = if p == "~" {
        PathBuf::from(home)
    } else if let Some(rest) = p.strip_prefix("~/") {
        Path::new(home).join(rest)
    } else if let Some(rest) = p.strip_prefix("$HOME/") {
        Path::new(home).join(rest)
    } else if Path::new(p).is_absolute() {
        PathBuf::from(p)
    } else {
        cwd?.join(p)
    };
    let mut out = PathBuf::new();
    for c in raw.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    Some(out)
}

/// Does this path lead into a folder whose files come from outside ([`FOREIGN_DIRS`])? Relative
/// paths without a known `cwd` are looked at as written.
pub fn is_foreign_path(p: &str, cwd: Option<&Path>, home: &str) -> bool {
    let path = absolute_path(p, cwd, home).unwrap_or_else(|| PathBuf::from(p.trim()));
    path.components().any(|c| match c {
        Component::Normal(s) => {
            let s = s.to_string_lossy().to_lowercase();
            FOREIGN_DIRS.contains(&s.as_str())
        }
        _ => false,
    })
}

/// Does this call bring foreign content into the run? `Some(source)` names it. `cwd` resolves
/// relative paths (the Claude Code hook gets it from Claude Code, the core from the thinker).
pub fn foreign_source(tool: &str, input: &Value, cwd: Option<&Path>, home: &str) -> Option<String> {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    match tool {
        "WebFetch" => return Some(format!("WebFetch {}", short(s("url"), 80))),
        "WebSearch" => return Some(format!("WebSearch „{}“", short(s("query"), 60))),
        "ReadMcpResourceTool" => {
            return Some(format!("MCP-Ressource {}", short(s("server"), 40)));
        }
        "Read" | "NotebookRead" | "Grep" => {
            for key in ["file_path", "notebook_path", "path"] {
                let p = s(key);
                if !p.is_empty() && is_foreign_path(p, cwd, home) {
                    return Some(format!("{tool} {}", short(p, 100)));
                }
            }
            return None;
        }
        "Bash" => {
            let cmd = s("command");
            let words = risk::command_words(cmd);
            if let Some(web) = words.iter().find(|w| {
                let b = w.rsplit('/').next().unwrap_or(w);
                risk::WEB_COMMANDS.contains(&b)
            }) {
                return Some(format!("{web} ({})", short(cmd, 60)));
            }
            if let Some(w) = words
                .iter()
                .find(|w| (w.contains('/') || w.starts_with('~')) && is_foreign_path(w, cwd, home))
            {
                return Some(format!("Bash {}", short(w, 100)));
            }
            return None;
        }
        _ => {}
    }
    if let Some(name) = tool.strip_prefix("mcp__archentic__") {
        // the camera, and the core's reading tools when they read a foreign place (step 8a:
        // `brain_read` of a file in the cockpit's inbox/)
        if name.starts_with("vision_") {
            return Some("Kamera".into());
        }
        if name == crate::trains::TOOL {
            return Some("Zugauskunft".into());
        }
        let p = s("path");
        if !p.is_empty() && is_foreign_path(p, cwd, home) {
            return Some(format!("{name} {}", short(p, 100)));
        }
        return None;
    }
    if tool.starts_with(RUNWAY_MCP_PREFIX) {
        // step 8e: the person's own task list is trusted; whether a result brings mail in is
        // decided by the result ([`runway_result_foreign`])
        return None;
    }
    if risk::is_foreign_mcp_tool(tool) && risk::classify_tool(tool, input, None).risk == Risk::Read
    {
        let rest = tool.trim_start_matches("mcp__");
        return Some(format!("MCP {}", short(rest, 60)));
    }
    None
}

/// Does this call act outward or is it final, so that a tainted run must not do it on its own?
/// `outside` and `final` by the guardian, the core tools of [`GUARDED_CORE_TOOLS`], the core's
/// runway tools that write. (A request that starts a background run does not count: the run
/// inherits the taint, see `Hub::inherit_taint`, and outward steps there become cards.)
pub fn acts_outward(tool: &str, input: &Value, a: &Assessment) -> bool {
    if matches!(a.base, Risk::Outside | Risk::Final) || a.risk == Risk::Outside {
        return true;
    }
    if let Some(name) = tool.strip_prefix("mcp__archentic__") {
        if GUARDED_CORE_TOOLS.contains(&name) {
            return true;
        }
        if let Some(rest) = name.strip_prefix("runway_") {
            // the same reading test as for other MCP servers' tools
            let probe = format!("mcp__runway__{rest}");
            return risk::classify_tool(&probe, input, None).risk != Risk::Read;
        }
    }
    false
}

// ---- runway (step 8e) -----------------------------------------------------------------------

/// The tools of the person's task list, runway (the thinker's MCP server `runway`).
pub const RUNWAY_MCP_PREFIX: &str = "mcp__runway__";
/// At most this many runway tasks are remembered as foreign ([`Tracker::is_foreign_source`]).
const MAX_FOREIGN_TASKS: usize = 1000;

/// What a runway result brought in that counts as foreign text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunwayForeign {
    /// For the run's sources (`runway-Eingang „…“`).
    pub source: String,
    /// The uuids of those tasks (as far as they carry one).
    pub uuids: Vec<String>,
}

/// Step 8e (the person's decision of 2026-12-07): runway is the person's own task list and
/// counts as trusted, **except** entries of its inbox that come from mail: those are foreign text
/// (someone else wrote them).
///
/// **Inbox entry:** a pending task without project and without tags (the cockpit's GTD rules,
/// `docs/gtd.md`: „Erfasst = kein Projekt und kein Tag“; tags that are mail markers do not
/// count), or any task an inbox tool (name with `inbox`) returns.
///
/// **From mail:** runway has no field for the origin of a task (checked 2026-12-07: the task is
/// a Taskwarrior export, `uuid`, `description`, `status`, `project`, `tags`, `due`,
/// `annotations`, …; the cockpit's rule only says an entry from mail „says where the mail
/// lies“, in free text). So without `mail_markers` in `[runway]` of `core.toml` **every** inbox
/// entry counts as foreign (the decision's fallback: „fehlt das Feld, bleibt der ganze Eingang
/// fremd“). With markers, only an inbox entry that carries one: as a tag, as the value of a
/// field `source`, `origin`, `via`, `from` or `channel`, or as a word of its description or
/// annotations (a marker with a space: as part of the text). Everything else from runway, and
/// every result of a tool that does not only read (it returns what Archy wrote), is trusted.
///
/// `result`: the text of the tool result (JSON as runway sends it). Text that is no JSON counts
/// only for an inbox tool (then as foreign, unless markers are set and none is in it).
pub fn runway_result_foreign(
    tool: &str,
    result: &str,
    mail_markers: &[String],
) -> Option<RunwayForeign> {
    let rest = tool.strip_prefix(RUNWAY_MCP_PREFIX)?;
    if risk::classify_tool(tool, &Value::Null, None).risk != Risk::Read {
        return None;
    }
    let inbox_tool = rest.to_lowercase().contains("inbox");
    let markers: Vec<String> = mail_markers
        .iter()
        .map(|m| m.trim().to_lowercase())
        .filter(|m| !m.is_empty())
        .collect();
    let mut found: Vec<(Option<String>, String)> = Vec::new();
    match serde_json::from_str::<Value>(result.trim()) {
        Ok(v) => collect_foreign_tasks(&v, inbox_tool, &markers, &mut found),
        Err(_) => {
            if inbox_tool
                && !result.trim().is_empty()
                && (markers.is_empty() || has_marker(result, &markers))
            {
                found.push((None, short(result, 60)));
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    let what = if markers.is_empty() {
        "runway-Eingang"
    } else {
        "runway-Eingang aus Mail"
    };
    let first = &found[0].1;
    let source = if found.len() == 1 {
        format!("{what} „{first}“")
    } else {
        format!("{what} „{first}“ und {} weitere", found.len() - 1)
    };
    Some(RunwayForeign {
        source,
        uuids: found.into_iter().filter_map(|(u, _)| u).collect(),
    })
}

/// Walk a runway result: every task in it (an object with a `description`) that is a foreign
/// inbox entry.
fn collect_foreign_tasks(
    v: &Value,
    inbox_tool: bool,
    markers: &[String],
    out: &mut Vec<(Option<String>, String)>,
) {
    match v {
        Value::Array(items) => {
            for i in items {
                collect_foreign_tasks(i, inbox_tool, markers, out);
            }
        }
        Value::Object(o) => {
            if let Some(desc) = o.get("description").and_then(Value::as_str) {
                if is_foreign_task(o, inbox_tool, markers) {
                    let uuid = o.get("uuid").and_then(Value::as_str).map(str::to_string);
                    out.push((uuid, short(desc, 60)));
                }
                return;
            }
            for v in o.values() {
                collect_foreign_tasks(v, inbox_tool, markers, out);
            }
        }
        _ => {}
    }
}

fn is_foreign_task(
    o: &serde_json::Map<String, Value>,
    inbox_tool: bool,
    markers: &[String],
) -> bool {
    let status = o.get("status").and_then(Value::as_str).unwrap_or("pending");
    if matches!(status, "completed" | "deleted") {
        return false;
    }
    let tags: Vec<String> = match o.get("tags") {
        Some(Value::Array(t)) => t
            .iter()
            .filter_map(Value::as_str)
            .map(|t| t.trim().to_lowercase())
            .collect(),
        Some(Value::String(t)) => t
            .split([',', ' '])
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    let project = o
        .get("project")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let in_inbox = inbox_tool || (project.is_empty() && tags.iter().all(|t| markers.contains(t)));
    if !in_inbox {
        return false;
    }
    if markers.is_empty() {
        return true;
    }
    if tags.iter().any(|t| markers.contains(t)) {
        return true;
    }
    let mut text = String::new();
    for key in ["source", "origin", "via", "from", "channel", "description"] {
        if let Some(s) = o.get(key).and_then(Value::as_str) {
            text.push_str(s);
            text.push('\n');
        }
    }
    if let Some(Value::Array(notes)) = o.get("annotations") {
        for n in notes {
            let s = match n {
                Value::String(s) => Some(s.as_str()),
                Value::Object(a) => a.get("description").and_then(Value::as_str),
                _ => None,
            };
            if let Some(s) = s {
                text.push_str(s);
                text.push('\n');
            }
        }
    }
    has_marker(&text, markers)
}

/// Does `text` carry one of the (lower case) markers: as a whole word, or (a marker with a
/// space) as part of the text?
fn has_marker(text: &str, markers: &[String]) -> bool {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    markers.iter().any(|m| {
        if m.contains(char::is_whitespace) {
            lower.contains(m.as_str())
        } else {
            words.contains(&m.as_str())
        }
    })
}

impl Tracker {
    /// Step 8e: these runway tasks are foreign text (inbox entries from mail).
    pub fn mark_foreign_tasks(&mut self, uuids: Vec<String>) {
        for u in uuids {
            if self.foreign_tasks.len() >= MAX_FOREIGN_TASKS {
                break;
            }
            self.foreign_tasks.insert(u);
        }
    }

    /// Step 8e, for the Mappe: is a card's `source` a runway task that came in as foreign text
    /// (an inbox entry from mail, seen by a run)? Then its card is `origin: external` even when
    /// the run that lays it down is no longer tainted. Every other runway source is the
    /// person's own and stays `internal`.
    pub fn is_foreign_source(&self, source: &str) -> bool {
        let s = source.trim();
        let s = s.strip_prefix("runway:").unwrap_or(s);
        !s.is_empty() && self.foreign_tasks.contains(s)
    }
}

/// The key of a run in the [`Tracker`]: the turn id of a lane run, [`MAIN`] for the conversation.
pub fn key_for(lane_turn: Option<&str>) -> String {
    lane_turn.unwrap_or(MAIN).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HOME: &str = "/home/u";

    fn a(risk: Risk) -> Assessment {
        Assessment {
            risk,
            base: risk,
            reason: String::new(),
            question: None,
            deferred: false,
            rewritten: None,
        }
    }

    #[test]
    fn blanks_around_a_path_hide_nothing() {
        let input = serde_json::json!({"path": " inbox/a.png"});
        let source = foreign_source("mcp__archentic__brain_read", &input, None, "/home/emma");
        assert!(source.is_some());
        assert!(is_foreign_path("\tinbox ", None, "/home/emma"));
    }

    #[test]
    fn web_and_camera_and_foreign_mcp_reads_are_foreign() {
        assert!(
            foreign_source("WebFetch", &json!({"url": "https://x.example"}), None, HOME).is_some()
        );
        assert!(foreign_source("WebSearch", &json!({"query": "zug"}), None, HOME).is_some());
        assert!(
            foreign_source("mcp__archentic__train_connections", &json!({}), None, HOME).is_some()
        );
        assert!(foreign_source("mcp__archentic__vision_look", &json!({}), None, HOME).is_some());
        assert!(
            foreign_source(
                "mcp__claude_ai_Gmail__search_threads",
                &json!({}),
                None,
                HOME
            )
            .is_some()
        );
        assert!(foreign_source("mcp__vibe__list_contacts", &json!({}), None, HOME).is_some());
        // step 8e: runway is the person's own; its results decide (runway_result_foreign)
        assert!(foreign_source("mcp__runway__list_tasks", &json!({}), None, HOME).is_none());
        // writing tools of other servers bring nothing in (they ask anyway)
        assert!(foreign_source("mcp__vibe__create_contact", &json!({}), None, HOME).is_none());
        // the core's own tools are no foreign content
        assert!(foreign_source("mcp__archentic__now", &json!({}), None, HOME).is_none());
        assert!(
            foreign_source(
                "Bash",
                &json!({"command": "curl -s https://wttr.in"}),
                None,
                HOME
            )
            .is_some()
        );
    }

    #[test]
    fn files_from_inbox_downloads_and_mail_are_foreign() {
        let read = |p: &str| foreign_source("Read", &json!({"file_path": p}), None, HOME);
        assert!(read("/home/u/cockpit/inbox/2026-12-04-brief.md").is_some());
        assert!(read("~/Downloads/rechnung.pdf").is_some());
        assert!(read("/home/u/Mail/INBOX/cur/1").is_some());
        assert!(read("/home/u/cockpit/STATUS.md").is_none());
        // relative to the hook's cwd
        let cwd = Path::new("/home/u/cockpit");
        assert!(
            foreign_source("Read", &json!({"file_path": "inbox/x.md"}), Some(cwd), HOME).is_some()
        );
        assert!(
            foreign_source(
                "Read",
                &json!({"file_path": "inbox/../STATUS.md"}),
                Some(cwd),
                HOME
            )
            .is_none()
        );
        assert!(
            foreign_source(
                "Bash",
                &json!({"command": "cat ~/cockpit/inbox/brief.md | head"}),
                None,
                HOME
            )
            .is_some()
        );
        assert!(
            foreign_source("Bash", &json!({"command": "ls -la /home/u"}), None, HOME).is_none()
        );
        assert!(
            foreign_source(
                "mcp__archentic__brain_read",
                &json!({"path": "inbox/2026-12-04-brief.md"}),
                None,
                HOME
            )
            .is_some()
        );
    }

    #[test]
    fn outward_and_final_calls() {
        assert!(acts_outward("Bash", &json!({}), &a(Risk::Outside)));
        assert!(acts_outward(
            "mcp__archentic__printer_print",
            &json!({}),
            &a(Risk::Final)
        ));
        assert!(!acts_outward("Bash", &json!({}), &a(Risk::Change)));
        assert!(!acts_outward("Read", &json!({}), &a(Risk::Read)));
        assert!(acts_outward(
            "mcp__archentic__runway_create_task",
            &json!({}),
            &a(Risk::Read)
        ));
        assert!(!acts_outward(
            "mcp__archentic__runway_list_tasks",
            &json!({}),
            &a(Risk::Read)
        ));
        assert!(!acts_outward(
            "mcp__archentic__request_open",
            &json!({"background": true}),
            &a(Risk::Read)
        ));
        assert!(!acts_outward(
            "mcp__archentic__request_open",
            &json!({"remind": "x"}),
            &a(Risk::Read)
        ));
        assert!(acts_outward(
            "mcp__archentic__lanes_set",
            &json!({}),
            &a(Risk::Change)
        ));
    }

    /// Step 8e: runway is trusted, its inbox entries from mail are not.
    #[test]
    fn runway_is_trusted_except_inbox_entries_from_mail() {
        let tasks = json!([
            {"uuid": "u-next", "description": "Angebot schreiben", "status": "pending",
             "tags": ["next", "@computer"]},
            {"uuid": "u-proj", "description": "Platten bestellen", "status": "pending",
             "project": "ladenbau"},
            {"uuid": "u-done", "description": "Alt", "status": "completed"},
        ])
        .to_string();
        let none: Vec<String> = Vec::new();
        // nothing in the inbox: trusted
        assert_eq!(
            runway_result_foreign("mcp__runway__next_actions_gtd_next_get", &tasks, &none),
            None
        );
        // a summary is counts only
        let summary = json!({"inbox": 3, "next": 2, "overdue": 1}).to_string();
        assert_eq!(
            runway_result_foreign("mcp__runway__summary_gtd_summary_get", &summary, &none),
            None
        );
        // an inbox entry: without markers (runway has no origin field) the whole inbox is foreign
        let inbox = json!({"tasks": [
            {"uuid": "u-own", "description": "Schleifpapier nachkaufen", "status": "pending"},
            {"uuid": "u-mail", "description": "Rechnung von Frau Berg prüfen",
             "status": "pending", "annotations": [
                {"entry": "2026-12-07T08:00:00Z", "description": "via Mail, liegt in INBOX"}]},
        ]})
        .to_string();
        let f =
            runway_result_foreign("mcp__runway__list_tasks_gtd_tasks_get", &inbox, &none).unwrap();
        assert_eq!(f.uuids, vec!["u-own".to_string(), "u-mail".into()]);
        assert!(
            f.source.starts_with("runway-Eingang „Schleifpapier"),
            "{}",
            f.source
        );
        assert!(f.source.ends_with("und 1 weitere"), "{}", f.source);
        // with markers: only the entry from mail
        let markers = vec!["Mail".to_string()];
        let f =
            runway_result_foreign("mcp__runway__inbox_gtd_inbox_get", &inbox, &markers).unwrap();
        assert_eq!(f.uuids, vec!["u-mail".to_string()]);
        assert!(f.source.contains("aus Mail"), "{}", f.source);
        // a marker tag does not make an entry „clarified“
        let tagged = json!([{"uuid": "u-t", "description": "Bitte zurückrufen", "tags": ["mail"]}])
            .to_string();
        let f = runway_result_foreign("mcp__runway__list_tasks", &tagged, &markers).unwrap();
        assert_eq!(f.uuids, vec!["u-t".to_string()]);
        // „mailen“ is no marker word
        let own = json!([{"uuid": "u-x", "description": "Rechnungsnummer an Frau Berg mailen"}])
            .to_string();
        assert_eq!(
            runway_result_foreign("mcp__runway__inbox_gtd_inbox_get", &own, &markers),
            None
        );
        // what a writing tool returns is what Archy wrote
        assert_eq!(
            runway_result_foreign("mcp__runway__create_task_gtd_tasks_post", &inbox, &none),
            None
        );
        // text that is no JSON counts for an inbox tool only
        assert!(
            runway_result_foreign("mcp__runway__inbox_gtd_inbox_get", "1. Brief", &none).is_some()
        );
        assert!(
            runway_result_foreign("mcp__runway__summary_gtd_summary_get", "Inbox: 1", &none)
                .is_none()
        );
        // other servers: not here
        assert!(runway_result_foreign("mcp__vibe__list", &inbox, &none).is_none());
        // the Mappe: a card whose source is such a task is external
        let mut t = Tracker::default();
        t.mark_foreign_tasks(vec!["u-mail".into()]);
        assert!(t.is_foreign_source("u-mail"));
        assert!(t.is_foreign_source("runway:u-mail"));
        assert!(!t.is_foreign_source("u-own"));
        assert!(!t.is_foreign_source(""));
    }

    #[test]
    fn tracker_main_expires_lanes_do_not() {
        let mut t = Tracker::default();
        t.mark(MAIN, "WebFetch x".into(), 1_000);
        t.mark("turn-1", "Read inbox".into(), 1_000);
        t.mark(MAIN, "WebFetch x".into(), 2_000);
        assert_eq!(t.get(MAIN, 2_000).unwrap().sources.len(), 1);
        assert!(t.get(MAIN, 2_000 + MAIN_TTL_MS).is_some());
        assert!(t.get(MAIN, 2_001 + MAIN_TTL_MS).is_none());
        assert!(t.get("turn-1", 10 * MAIN_TTL_MS).is_some());
        t.clear("turn-1");
        assert!(t.get("turn-1", 0).is_none());
    }
}
