//! Dreaming (step 7): once a night Agent Archy looks back over the day.
//!
//! `archyctl dream` (daily at 03:00 through `archentic-dream.timer`) sends `dream_start`. The core
//! collects what happened since the last dream ([`collect_input`]: conversation and action log,
//! shortened to the essentials, plus memory, lessons and open requests), and only if there is
//! something new it starts a turn in the `dream` lane with the German assignment
//! ([`assignment`]), budget [`DREAM_BUDGET_USD`]. The model tidies the memory with the memory
//! tools and ends with `dream_report`, which writes `dreams/<date>.md` (format below). Lessons
//! and new capabilities are only proposed: they become real when the person says yes
//! (`dream_accept`: lesson → a line in `lessons.md`, capability → a new request „Neue Fähigkeit:
//! …“) or are dropped (`dream_reject`). The morning notice (low priority, „Übrigens: Heute
//! Nacht habe ich …“) is queued when the report is written.
//!
//! The hub owns one [`Dream`]; the MCP tools reach it through [`crate::hub::HubMsg::Dream`].
//! Requests and notices belong to other parts of the core; [`Dream::apply`] reaches them through
//! [`RequestSink`] and [`NoticeSink`].
//!
//! Report format (`dreams/2026-12-03.md`, a second run that day `2026-12-03-2.md`):
//!
//! ```text
//! # Nächtlicher Rückblick 2026-12-03
//!
//! <!-- dream date=2026-12-03 turn=… since=2026-12-02T03:00:00+01:00 until=… -->
//! Zeitraum: Mittwoch, 2. Dezember 2026, 03:00 Uhr bis Donnerstag, 3. Dezember 2026, 03:00 Uhr · 12 Runden, 30 Handlungen
//! Kosten: 0.41 $
//!
//! ## Zusammenfassung
//! …
//! ## Gedächtnis
//! - „Trinkt Kaffee schwarz“ + „Mag schwarzen Kaffee“ → „Trinkt Kaffee schwarz, ohne Zucker“
//! ## Vorschläge
//! - [ ] Bei „morgen“ nach Mitternacht nachfragen, welcher Tag gemeint ist. <!-- id=d20261203-1 kind=lesson -->
//!   Anlass: …
//! - [x] … <!-- id=d20261203-2 kind=capability accepted=2026-12-03 request=r7 -->
//! - [x] ~~…~~ <!-- id=d20261203-3 kind=lesson rejected=2026-12-03 -->
//!
//! ## Grenzen des Tages
//! - background_parallel: 2-mal, Wert 3, gebraucht bis 95, zuletzt 2026-12-02 15:10: …
//! ```
//!
//! See docs/project/contracts/step7-contract.md, section „Dreaming“.

use std::{
    collections::HashSet,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use protocol::{ActionEntry, Lane, NoticePriority};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::{clock, store};

/// Folder of the dream reports in the data directory.
pub const DREAMS_DIR: &str = "dreams";
/// Confirmed lessons, one per line (read into the context like the memory).
pub const LESSONS_FILE: &str = "lessons.md";
/// Folder of the memory files (`memory/<topic>.md`).
pub const MEMORY_DIR: &str = "memory";
/// Folder of the requests (`requests/<id>.md`).
pub const REQUESTS_DIR: &str = "requests";
/// Where the end of the last dreamt span is kept.
pub const DREAM_STATE_FILE: &str = "dream-state.json";
/// Upper limit of the cost of one dream.
pub const DREAM_BUDGET_USD: f64 = 1.0;
/// The whole input of one dream (day, memory, lessons, requests) stays below this many chars.
pub const MAX_INPUT_CHARS: usize = 60_000;
/// Parts of the input that are not the day itself.
const MAX_MEMORY_CHARS: usize = 8_000;
const MAX_LESSONS_CHARS: usize = 4_000;
const MAX_REQUESTS_CHARS: usize = 4_000;
/// Longest list of the day's limits in the input (one line per limit, so rarely reached).
const MAX_LIMITS_CHARS: usize = 2_000;
/// One question / answer / tool input in the input is cut after this many chars.
const MAX_QUESTION_CHARS: usize = 500;
const MAX_ANSWER_CHARS: usize = 800;
const MAX_ACTION_INPUT_CHARS: usize = 160;
const MAX_REASON_CHARS: usize = 120;
/// At most this many proposals per report.
pub const MAX_PROPOSALS: usize = 8;
/// First line of the assignment; a conversation record starting with it is a dream, not the day.
pub const ASSIGNMENT_HEADING: &str = "# Nächtlicher Rückblick (Dreaming)";

/// Said when `dream_report` is called outside a dream.
pub const NOT_DREAMING: &str =
    "dream_report gibt es nur im nächtlichen Rückblick (Dream-Spur); gerade läuft keiner.";
/// Said when a background run tries to decide the dream's proposals.
pub const ONLY_IN_CONVERSATION: &str = "Vorschläge des Rückblicks bestätigt oder verwirft nur \
     dein Mensch, im Gespräch, nicht ein Lauf im Hintergrund.";
/// Said when the dream lane tries to decide its own proposals.
pub const ONLY_THE_PERSON_DECIDES: &str = "Im nächtlichen Rückblick werden Vorschläge nur \
     gemacht; bestätigen oder verwerfen kann sie nur der Mensch.";

// ---- input of the MCP tools ----

/// One change of the memory, as the dream made it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryChange {
    /// The entry or entries before (with ids, e.g. `m3 „Trinkt Kaffee schwarz“ + m9 „Mag
    /// schwarzen Kaffee“`). Empty for something only marked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The entry after. Empty when it was removed; `veraltet` when it was marked outdated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// What a proposal is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    /// A rule for Archy learnt from a mistake or a misunderstanding.
    Lesson,
    /// Something that came up again and again and could become a new capability.
    Capability,
}

impl ProposalKind {
    fn as_str(self) -> &'static str {
        match self {
            ProposalKind::Lesson => "lesson",
            ProposalKind::Capability => "capability",
        }
    }

    fn german(self) -> &'static str {
        match self {
            ProposalKind::Lesson => "Lehre",
            ProposalKind::Capability => "Fähigkeit",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "lesson" => Some(ProposalKind::Lesson),
            "capability" => Some(ProposalKind::Capability),
            _ => None,
        }
    }
}

/// One proposal of a dream.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProposalInput {
    /// One German sentence. A lesson as a rule for Archy („Wenn …, dann …“); a capability as what
    /// she could do („Den Wochenplan jeden Montag selbst auf die Bühne legen“).
    pub text: String,
    /// `lesson` or `capability`.
    pub kind: ProposalKind,
    /// Optional: what happened that led to it (when, what went wrong), one short sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// Arguments of `dream_report`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReportArgs {
    /// Two to four German sentences: what the day was about and what you did tonight.
    pub summary: String,
    /// Every change you made to the memory (empty list if none).
    #[serde(default)]
    pub memory_changes: Vec<MemoryChange>,
    /// Proposals for lessons and capabilities, at most 8 (empty list if none).
    #[serde(default)]
    pub proposals: Vec<ProposalInput>,
}

/// Arguments of `dream_proposals`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProposalsArgs {
    /// Also list proposals that were already accepted or rejected (default: only open ones).
    #[serde(default)]
    pub all: bool,
}

/// Arguments of `dream_accept` and `dream_reject`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProposalIdArgs {
    /// Id of the proposal, e.g. `d20261203-1` (from `dream_proposals`).
    pub id: String,
}

/// A dream tool, applied by the hub.
#[derive(Debug, Clone)]
pub enum DreamOp {
    Report(ReportArgs),
    Proposals(ProposalsArgs),
    Accept(ProposalIdArgs),
    Reject(ProposalIdArgs),
}

/// Who calls a dream tool.
#[derive(Debug, Clone, Default)]
pub struct OpContext {
    /// Lane of the turn that calls (`None`: not known).
    pub lane: Option<Lane>,
    /// Step 8d: the calling run read foreign text. Its proposals are marked `foreign` in the
    /// report and never become cards (they could carry an injected rule into `USER.md`).
    pub tainted: bool,
}

// ---- other parts of the core ----

/// Opens a request (the requests module of step 7).
pub trait RequestSink {
    /// Open a request that Archy does not work on by herself (`background = false`). Returns its
    /// id (`r12`).
    fn open_request(&mut self, title: &str, next_step: &str, body: &str) -> Result<String, String>;
}

/// Queues a notice for the person (the notices module of step 7).
pub trait NoticeSink {
    fn add_notice(&mut self, text: String, priority: NoticePriority);
}

/// Writes a request file in the documented format (`requests/<id>.md`, TOML head between
/// `+++`, `## Verlauf`). Stand-in until the requests module is wired in.
#[derive(Debug, Clone)]
pub struct FileRequests {
    dir: PathBuf,
    timezone: String,
}

impl FileRequests {
    /// `data_dir` is the data directory (the files go to `<data_dir>/requests/`).
    pub fn new(data_dir: &Path, timezone: &str) -> Self {
        Self {
            dir: data_dir.join(REQUESTS_DIR),
            timezone: timezone.into(),
        }
    }
}

#[derive(Serialize)]
struct RequestHead<'a> {
    id: &'a str,
    title: &'a str,
    state: &'a str,
    created: &'a str,
    updated: &'a str,
    next_step: &'a str,
    background: bool,
    cost_usd: f64,
}

impl RequestSink for FileRequests {
    fn open_request(&mut self, title: &str, next_step: &str, body: &str) -> Result<String, String> {
        fs::create_dir_all(&self.dir)
            .map_err(|e| format!("cannot create {}: {e}", self.dir.display()))?;
        let n = next_request_number(&self.dir);
        let id = format!("r{n}");
        let now = clock::now_in(&self.timezone);
        let stamp = clock::rfc3339(&now);
        let head = RequestHead {
            id: &id,
            title,
            state: "open",
            created: &stamp,
            updated: &stamp,
            next_step,
            background: false,
            cost_usd: 0.0,
        };
        let head = toml::to_string(&head).map_err(|e| e.to_string())?;
        let text = format!(
            "+++\n{head}+++\n\n{}\n\n## Verlauf\n- {} — angelegt aus dem nächtlichen Rückblick\n",
            body.trim(),
            now.format("%Y-%m-%d %H:%M")
        );
        write_atomic(&self.dir.join(format!("{id}.md")), &text)?;
        Ok(id)
    }
}

/// The next free number for `r<n>`: one more than the largest file name or `id` in a head.
fn next_request_number(dir: &Path) -> u64 {
    let mut max = 0;
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(n) = name
                .strip_suffix(".md")
                .and_then(|s| s.strip_prefix('r'))
                .and_then(|s| s.parse::<u64>().ok())
            {
                max = max.max(n);
            }
            if let Ok(text) = fs::read_to_string(e.path())
                && let Some(head) = request_head(&text)
                && let Some(n) = head
                    .get("id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.strip_prefix('r'))
                    .and_then(|s| s.parse::<u64>().ok())
            {
                max = max.max(n);
            }
        }
    }
    max + 1
}

/// Logs notices instead of queueing them. Stand-in until the notices module is wired in; keeps
/// them for tests.
#[derive(Debug, Default)]
pub struct LogNotices {
    pub queued: Vec<(String, NoticePriority)>,
}

impl NoticeSink for LogNotices {
    fn add_notice(&mut self, text: String, priority: NoticePriority) {
        info!(
            ?priority,
            text, "dream notice (notices module not wired in yet)"
        );
        self.queued.push((text, priority));
    }
}

// ---- state ----

/// Kept in `dream-state.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DreamState {
    /// End of the span the last dream with a report looked at (ms since the epoch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_until_ms: Option<u64>,
    /// File name of its report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_report: Option<String>,
    /// Turn ids of the last dream runs: their own entries in the action log are no input of a
    /// later dream (dream runs write no conversation record).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dream_turns: Vec<String>,
}

/// How many dream turn ids [`DreamState::dream_turns`] keeps.
const KEEP_DREAM_TURNS: usize = 30;

pub fn read_state(dir: &Path) -> DreamState {
    fs::read_to_string(dir.join(DREAM_STATE_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_state(dir: &Path, state: &DreamState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())? + "\n";
    write_atomic(&dir.join(DREAM_STATE_FILE), &text)
}

// ---- input ----

/// What one dream looks at.
#[derive(Debug, Clone, Default)]
pub struct DreamInput {
    pub since_ms: u64,
    pub until_ms: u64,
    /// Turns of the conversation in the span (without dreams).
    pub turns: usize,
    /// Entries of the action log in the span that are kept (no dreams, no duplicate `tool`).
    pub actions: usize,
    /// The conversation, shortened, oldest first.
    pub conversation: String,
    /// The action log, shortened, oldest first.
    pub action_log: String,
    pub memory: String,
    pub lessons: String,
    pub requests: String,
    /// The limits Archy ran into in the span, one line per limit (step 7b, from `limits.jsonl`;
    /// empty when none).
    pub limits: String,
}

impl DreamInput {
    /// Everything together, in chars.
    pub fn chars(&self) -> usize {
        [
            &self.conversation,
            &self.action_log,
            &self.memory,
            &self.lessons,
            &self.requests,
            &self.limits,
        ]
        .iter()
        .map(|s| s.chars().count())
        .sum()
    }
}

/// Collect the input of a dream over `(since_ms, until_ms]` from the data directory `dir` (the
/// brain files in the same folder).
pub fn collect_input(dir: &Path, since_ms: u64, until_ms: u64, timezone: &str) -> DreamInput {
    collect_input_in(dir, dir, since_ms, until_ms, timezone)
}

/// [`collect_input`] with the brain files (memory, lessons, requests) in `brain`
/// ([`crate::brain::Brain::root`]) and the conversation and action log in the data directory
/// `dir`.
pub fn collect_input_in(
    dir: &Path,
    brain: &Path,
    since_ms: u64,
    until_ms: u64,
    timezone: &str,
) -> DreamInput {
    collect_input_with(dir, brain, None, None, since_ms, until_ms, timezone)
}

/// [`collect_input_in`] with the memory's topic files in `memory_dir` (step 8: the cockpit's
/// `memory/archy/`; `None` = `<brain>/memory`), only those up to the data class `max`.
pub fn collect_input_with(
    dir: &Path,
    brain: &Path,
    memory_dir: Option<PathBuf>,
    max: Option<crate::cockpit::DataClass>,
    since_ms: u64,
    until_ms: u64,
    timezone: &str,
) -> DreamInput {
    let tz = clock::parse_tz(timezone).unwrap_or(chrono_tz::Europe::Berlin);
    let in_span = |ts: u64| ts > since_ms && ts <= until_ms;

    // conversation: one block per turn; dreams themselves are left out (and their actions)
    let mut dream_turns: HashSet<String> = read_state(dir).dream_turns.into_iter().collect();
    let mut turns: Vec<String> = Vec::new();
    let mut n_turns = 0;
    for line in read_lines(&dir.join(store::CONVERSATION_FILE)) {
        let Ok(r) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let question = r["question"].as_str().unwrap_or_default();
        if r["lane"].as_str() == Some("dream") || question.starts_with(ASSIGNMENT_HEADING) {
            if let Some(t) = r["turn_id"].as_str() {
                dream_turns.insert(t.to_string());
            }
            continue;
        }
        let ts = r["ts_ms"].as_u64().unwrap_or(0);
        if !in_span(ts) {
            continue;
        }
        // what Archy said by herself (a reminder, a result) is context, not a turn of the person
        if r["kind"].as_str() == Some("notice") {
            turns.push(notice_block(&r, &tz));
            continue;
        }
        n_turns += 1;
        turns.push(turn_block(&r, &tz));
    }

    let mut actions: Vec<String> = Vec::new();
    for line in read_lines(&dir.join(store::ACTION_LOG_FILE)) {
        let Ok(e) = serde_json::from_str::<ActionEntry>(&line) else {
            continue;
        };
        // `tool` repeats what the permission entry already says
        if !in_span(e.ts_ms)
            || e.kind == "tool"
            || e.turn_id.as_ref().is_some_and(|t| dream_turns.contains(t))
        {
            continue;
        }
        actions.push(action_line(&e, &tz));
    }
    let n_actions = actions.len();

    let memory = cut(
        &read_memory(&memory_dir.unwrap_or_else(|| brain.join(MEMORY_DIR)), max),
        MAX_MEMORY_CHARS,
    );
    let lessons = cut(
        fs::read_to_string(brain.join(LESSONS_FILE))
            .unwrap_or_default()
            .trim(),
        MAX_LESSONS_CHARS,
    );
    let requests = cut(&open_requests(brain), MAX_REQUESTS_CHARS);
    let at = |ms: u64| DateTime::<Utc>::from_timestamp_millis(ms as i64);
    let limits = cut(
        &crate::limits::report_lines(&crate::limits::read(dir, at(since_ms), at(until_ms))),
        MAX_LIMITS_CHARS,
    );

    // the day gets what is left; the conversation two thirds, the action log the rest
    let rest = MAX_INPUT_CHARS.saturating_sub(
        memory.chars().count()
            + lessons.chars().count()
            + requests.chars().count()
            + limits.chars().count(),
    );
    let (conversation, dropped_turns) = newest_within(&turns, rest * 2 / 3, "Runden");
    let (action_log, _) = newest_within(
        &actions,
        rest.saturating_sub(conversation.chars().count()),
        "Einträge",
    );
    if dropped_turns > 0 {
        info!(dropped_turns, "dream input shortened");
    }
    DreamInput {
        since_ms,
        until_ms,
        turns: n_turns,
        actions: n_actions,
        conversation,
        action_log,
        memory,
        lessons,
        requests,
        limits,
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|t| t.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn local(ms: u64, tz: &Tz) -> DateTime<Tz> {
    Utc.timestamp_millis_opt(ms as i64)
        .single()
        .unwrap_or_default()
        .with_timezone(tz)
}

fn turn_block(r: &serde_json::Value, tz: &Tz) -> String {
    let when = local(r["ts_ms"].as_u64().unwrap_or(0), tz).format("%Y-%m-%d %H:%M");
    let how = match r["source"].as_str() {
        Some("voice") => " (gesprochen)",
        Some("check") => " (Test)",
        Some("background") => " (Hintergrund)",
        _ => "",
    };
    let mut b = format!(
        "[{when}]{how} Mensch: {}\nArchy: {}",
        cut(
            &one_line(r["question"].as_str().unwrap_or_default()),
            MAX_QUESTION_CHARS
        ),
        cut(
            &one_line(r["answer"].as_str().unwrap_or_default()),
            MAX_ANSWER_CHARS
        )
    );
    if r["cancelled"].as_bool() == Some(true) {
        b.push_str("\n(abgebrochen)");
    }
    if let Some(e) = r["error"].as_str() {
        let _ = write!(b, "\n(Fehler: {})", cut(&one_line(e), MAX_REASON_CHARS));
    }
    b
}

fn notice_block(r: &serde_json::Value, tz: &Tz) -> String {
    let when = local(r["ts_ms"].as_u64().unwrap_or(0), tz).format("%Y-%m-%d %H:%M");
    format!(
        "[{when}] Archy (von sich aus): {}",
        cut(
            &one_line(r["text"].as_str().unwrap_or_default()),
            MAX_ANSWER_CHARS
        )
    )
}

fn action_line(e: &ActionEntry, tz: &Tz) -> String {
    let when = local(e.ts_ms, tz).format("%H:%M");
    let tool = e.tool.strip_prefix("mcp__archentic__").unwrap_or(&e.tool);
    let mut line = format!(
        "{when} {} {}{}: {}",
        e.decision,
        e.risk
            .as_deref()
            .map(|r| format!("{r} "))
            .unwrap_or_default(),
        tool,
        cut(&e.input.to_string(), MAX_ACTION_INPUT_CHARS)
    );
    // why the guardian decided, and failures of tools
    if (!e.reason.is_empty() && e.decision != "info") || e.reason.starts_with("failed") {
        let _ = write!(line, " ({})", cut(&one_line(&e.reason), MAX_REASON_CHARS));
    }
    line
}

/// The topic files in `memory_dir` (`<root>/memory`, or `<cockpit>/memory/archy` in step 8).
/// `max`: with the cockpit (step 8) only files up to this data class (a dream with web sees no
/// `pii`, [`crate::guardian::max_data_class`]).
fn read_memory(memory_dir: &Path, max: Option<crate::cockpit::DataClass>) -> String {
    let mut files: Vec<PathBuf> = fs::read_dir(memory_dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().is_some_and(|x| x == "md") && !crate::brain::skip_conflict(p)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut out = String::new();
    for f in files {
        let text = fs::read_to_string(&f).unwrap_or_default();
        if let Some(max) = max {
            let (meta, _) = crate::cockpit::split_front_matter(&text);
            if crate::cockpit::DataClass::of(meta.as_ref()) > max {
                continue;
            }
        }
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let topic = f.file_stem().unwrap_or_default().to_string_lossy();
        let _ = writeln!(out, "### {topic} (memory/{topic}.md)\n{text}\n");
    }
    out.trim_end().to_string()
}

/// The TOML head of a request file (between the `+++` lines).
fn request_head(text: &str) -> Option<toml::Table> {
    let rest = text.trim_start().strip_prefix("+++")?;
    let end = rest.find("\n+++")?;
    rest[..end].parse::<toml::Table>().ok()
}

/// Open and waiting requests, one line each.
fn open_requests(dir: &Path) -> String {
    let mut files: Vec<PathBuf> = fs::read_dir(dir.join(REQUESTS_DIR))
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().is_some_and(|x| x == "md") && !crate::brain::skip_conflict(p)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut out = String::new();
    for f in files {
        let Some(head) = fs::read_to_string(&f).ok().and_then(|t| request_head(&t)) else {
            continue;
        };
        let s = |k: &str| head.get(k).and_then(|v| v.as_str()).unwrap_or_default();
        let state = s("state");
        if state != "open" && state != "waiting" {
            continue;
        }
        let _ = write!(out, "- {} „{}“ ({state})", s("id"), s("title"));
        if !s("next_step").is_empty() {
            let _ = write!(out, " — nächster Schritt: {}", s("next_step"));
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Join the newest blocks that fit into `budget` chars; older ones are left out with a note.
fn newest_within(blocks: &[String], budget: usize, what: &str) -> (String, usize) {
    // room for the note about dropped blocks
    let budget = budget.saturating_sub(60);
    let mut used = 0;
    let mut kept = 0;
    for b in blocks.iter().rev() {
        let n = b.chars().count() + 2;
        if used + n > budget {
            break;
        }
        used += n;
        kept += 1;
    }
    let dropped = blocks.len() - kept;
    let mut out = String::new();
    if dropped > 0 {
        let _ = writeln!(out, "(… {dropped} ältere {what} weggelassen, zu lang)\n");
    }
    out.push_str(&blocks[dropped..].join("\n\n"));
    (out, dropped)
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `max` chars, with `…` when shortened.
fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

// ---- the assignment ----

/// The German assignment of the dream lane, with the input.
pub fn assignment(input: &DreamInput, timezone: &str) -> String {
    let tz = clock::parse_tz(timezone).unwrap_or(chrono_tz::Europe::Berlin);
    let since = if input.since_ms == 0 {
        "Anfang an".to_string()
    } else {
        clock::german_long(&local(input.since_ms, &tz))
    };
    let until = clock::german_long(&local(input.until_ms, &tz));
    let or_none = |s: &str, none: &str| {
        if s.trim().is_empty() {
            none.to_string()
        } else {
            s.to_string()
        }
    };
    format!(
        "{ASSIGNMENT_HEADING}

Es ist Nacht, kein Mensch hört zu. Du schaust auf die Zeit von {since} bis {until} zurück \
({turns} Runden, {actions} Einträge im Handlungsprotokoll). Erlaubt sind nur: die \
Gedächtnis-Werkzeuge (memory_list, memory_update, memory_forget), Lesen und am Ende \
dream_report. Nichts am Rechner ändern, nichts nach außen, keine Fragen an den Menschen, keine \
Meldungen. Du hast höchstens {budget:.2} $: arbeite zügig.

Deine Aufgaben, in dieser Reihenfolge:

1. **Gedächtnis verdichten.** Doppeltes zusammenführen (einen Eintrag mit memory_update so \
fassen, dass er alles enthält, die anderen mit memory_forget löschen). Was durch das Gespräch \
überholt ist, als veraltet markieren statt löschen (memory_update, siehe dessen Beschreibung). \
Nichts Neues erfinden und nichts hinzufügen, was nicht schon im Gedächtnis steht.
2. **Lehren vorschlagen.** Finde Fehler und Missverständnisse des Tages: wo der Mensch \
nachfragen, korrigieren oder abbrechen musste, wo ein Werkzeug scheiterte oder der Wächter \
ablehnte. Formuliere je eine Lehre als Regel für dich in einem Satz („Wenn …, dann …“). Nur \
vorschlagen: in lessons.md schreibt erst der Mensch, wenn er zustimmt.
3. **Fähigkeiten vorschlagen.** Abläufe, die immer wieder vorkamen oder mühsam waren, als \
Vorschlag für eine neue Fähigkeit, in einem Satz. Stößt du in den Grenzen des Tages auf \
eine, die oft griff, darf das ein Anlass sein; die Liste der Grenzen kommt ohnehin in den Bericht.
4. **Bericht** mit dream_report(summary, memory_changes, proposals): summary in zwei bis vier \
Sätzen, jede Gedächtnis-Änderung (vorher → nachher), höchstens {max} Vorschläge mit kind \
`lesson` oder `capability` und kurzem Anlass. Lieber keine Vorschläge als schwache. Rufe \
dream_report genau einmal auf, ganz am Ende.

Zum Schluss ein Satz als Antwort; niemand liest ihn sofort.

## Gedächtnis

{memory}

## Bestätigte Lehren (lessons.md)

{lessons}

## Offene Anliegen

{requests}

## Gespräch

{conversation}

## Handlungsprotokoll (Zeit, Entscheidung, Risiko, Werkzeug: Eingabe)

{action_log}

## Grenzen des Tages (limits.jsonl: je Grenze wie oft, Wert, zuletzt)

{limits}
",
        turns = input.turns,
        actions = input.actions,
        budget = DREAM_BUDGET_USD,
        max = MAX_PROPOSALS,
        memory = or_none(&input.memory, "(leer)"),
        lessons = or_none(&input.lessons, "(noch keine)"),
        requests = or_none(&input.requests, "(keine)"),
        conversation = or_none(&input.conversation, "(keine Runden)"),
        action_log = or_none(&input.action_log, "(keine Einträge)"),
        limits = or_none(&input.limits, "(keine)"),
    )
}

/// When the look back starts: RFC 3339, `YYYY-MM-DD`, `YYYY-MM-DD HH:MM` / `YYYY-MM-DDTHH:MM`
/// (local time) or `<n>h` / `<n>d` / `<n>m` before `now`.
pub fn parse_since(s: &str, now: DateTime<Tz>) -> Result<u64, String> {
    let s = s.trim();
    let tz = now.timezone();
    let ms = |dt: DateTime<Tz>| dt.timestamp_millis().max(0) as u64;
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.timestamp_millis().max(0) as u64);
    }
    for fmt in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, fmt)
            && let Some(dt) = tz.from_local_datetime(&n).earliest()
        {
            return Ok(ms(dt));
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d")
        && let Some(dt) = tz
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap_or_default())
            .earliest()
    {
        return Ok(ms(dt));
    }
    if let Some((num, unit)) = s
        .char_indices()
        .last()
        .map(|(i, c)| (&s[..i], c.to_ascii_lowercase()))
        && let Ok(n) = num.trim().parse::<i64>()
        && n >= 0
    {
        let d = match unit {
            'm' => Some(ChronoDuration::minutes(n)),
            'h' => Some(ChronoDuration::hours(n)),
            'd' => Some(ChronoDuration::days(n)),
            _ => None,
        };
        if let Some(d) = d {
            return Ok(ms(now - d));
        }
    }
    Err(format!(
        "Zeit „{s}“ nicht verstanden: RFC 3339, YYYY-MM-DD, „YYYY-MM-DD HH:MM“ oder z. B. 24h, 2d"
    ))
}

// ---- report ----

/// A proposal as it stands in a report.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub id: String,
    pub kind: ProposalKind,
    pub text: String,
    pub state: ProposalState,
    pub why: Option<String>,
    /// Written by a dream run that read foreign text (step 8d): no card for it.
    pub foreign: bool,
    /// The report it stands in.
    pub file: PathBuf,
    /// Line index in that file.
    line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalState {
    Open,
    Accepted,
    Rejected,
}

/// Parse the proposal lines of a report.
pub fn parse_proposals(text: &str, file: &Path) -> Vec<Proposal> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix("- [") else {
            continue;
        };
        let mut chars = rest.chars();
        let mark = chars.next();
        let Some(rest) = chars.as_str().strip_prefix("] ") else {
            continue;
        };
        let Some((body, comment)) = rest.split_once("<!--") else {
            continue;
        };
        let comment = comment.split("-->").next().unwrap_or_default();
        let attrs: Vec<(&str, &str)> = comment
            .split_whitespace()
            .filter_map(|a| a.split_once('='))
            .collect();
        let get = |k: &str| attrs.iter().find(|(a, _)| *a == k).map(|(_, v)| *v);
        let (Some(id), Some(kind)) = (get("id"), get("kind").and_then(ProposalKind::parse)) else {
            continue;
        };
        let state = if get("rejected").is_some() {
            ProposalState::Rejected
        } else if get("accepted").is_some() || matches!(mark, Some('x' | 'X')) {
            ProposalState::Accepted
        } else {
            ProposalState::Open
        };
        let body = body.trim();
        let body = body
            .strip_prefix("~~")
            .and_then(|b| b.strip_suffix("~~"))
            .unwrap_or(body);
        let why = lines
            .get(i + 1)
            .and_then(|l| l.trim().strip_prefix("Anlass:"))
            .map(|w| w.trim().to_string());
        out.push(Proposal {
            id: id.to_string(),
            kind,
            text: body.to_string(),
            state,
            why,
            foreign: comment.split_whitespace().any(|w| w == "foreign"),
            file: file.to_path_buf(),
            line: i,
        });
    }
    out
}

/// All reports in `dreams_dir`, oldest first.
fn report_files(dreams_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dreams_dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().is_some_and(|x| x == "md") && !crate::brain::skip_conflict(p)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

/// All proposals of all reports in `<dir>/dreams/`, oldest first.
pub fn all_proposals(dir: &Path) -> Vec<Proposal> {
    proposals_in(&dir.join(DREAMS_DIR))
}

/// All proposals of all reports in `dreams_dir`, oldest first.
pub fn proposals_in(dreams_dir: &Path) -> Vec<Proposal> {
    report_files(dreams_dir)
        .iter()
        .flat_map(|f| parse_proposals(&fs::read_to_string(f).unwrap_or_default(), f))
        .collect()
}

/// Text that may go into one line of a report.
fn clean(s: &str) -> String {
    one_line(&s.replace("<!--", " ").replace("-->", " "))
}

/// Everything about one run that goes into its report head.
#[derive(Debug, Clone)]
pub struct RunInfo {
    pub turn_id: String,
    pub since_ms: u64,
    pub until_ms: u64,
    pub turns: usize,
    pub actions: usize,
    /// „Grenzen des Tages“: one line per limit (from [`DreamInput::limits`]).
    pub limits: String,
}

/// The Markdown of a report. Proposal ids are `d<YYYYMMDD>-<first_n + i>`.
pub fn render_report(
    args: &ReportArgs,
    run: &RunInfo,
    date: NaiveDate,
    first_n: u64,
    timezone: &str,
    foreign: bool,
) -> (String, Vec<String>) {
    let tz = clock::parse_tz(timezone).unwrap_or(chrono_tz::Europe::Berlin);
    let since_dt = local(run.since_ms, &tz);
    let until_dt = local(run.until_ms, &tz);
    let mut out = String::new();
    let _ = writeln!(out, "# Nächtlicher Rückblick {date}\n");
    let _ = writeln!(
        out,
        "<!-- dream date={date} turn={} since={} until={} -->",
        run.turn_id,
        if run.since_ms == 0 {
            "start".into()
        } else {
            clock::rfc3339(&since_dt)
        },
        clock::rfc3339(&until_dt)
    );
    let _ = writeln!(
        out,
        "Zeitraum: {} bis {} · {} Runden, {} Handlungen",
        if run.since_ms == 0 {
            "Anfang".into()
        } else {
            clock::german_long(&since_dt)
        },
        clock::german_long(&until_dt),
        run.turns,
        run.actions
    );
    let _ = writeln!(out, "Kosten: läuft noch\n");
    let _ = writeln!(out, "## Zusammenfassung\n\n{}\n", args.summary.trim());
    let _ = writeln!(out, "## Gedächtnis\n");
    let changes: Vec<&MemoryChange> = args
        .memory_changes
        .iter()
        .filter(|c| c.before.is_some() || c.after.is_some())
        .collect();
    if changes.is_empty() {
        let _ = writeln!(out, "Nichts geändert.");
    }
    for c in changes {
        let q = |s: &Option<String>| s.as_deref().map(clean).filter(|s| !s.is_empty());
        let line = match (q(&c.before), q(&c.after)) {
            (Some(b), Some(a)) => format!("- {b} → {a}"),
            (Some(b), None) => format!("- {b} → entfernt"),
            (None, Some(a)) => format!("- neu: {a}"),
            (None, None) => continue,
        };
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out, "\n## Vorschläge\n");
    let mut ids = Vec::new();
    let compact = date.format("%Y%m%d");
    let proposals: Vec<&ProposalInput> = args
        .proposals
        .iter()
        .filter(|p| !clean(&p.text).is_empty())
        .take(MAX_PROPOSALS)
        .collect();
    if proposals.is_empty() {
        let _ = writeln!(out, "Keine.");
    }
    for (i, p) in proposals.into_iter().enumerate() {
        let id = format!("d{compact}-{}", first_n + i as u64);
        let _ = writeln!(
            out,
            "- [ ] {} <!-- id={id} kind={}{} -->",
            clean(&p.text),
            p.kind.as_str(),
            if foreign { " foreign" } else { "" }
        );
        if let Some(why) = p.why.as_deref().map(clean).filter(|w| !w.is_empty()) {
            let _ = writeln!(out, "  Anlass: {why}");
        }
        ids.push(id);
    }
    let _ = writeln!(out, "\n## Grenzen des Tages\n");
    if run.limits.trim().is_empty() {
        let _ = writeln!(out, "Keine.");
    } else {
        let _ = writeln!(out, "{}", run.limits.trim());
    }
    (out, ids)
}

/// The proposal numbers of a date already used (by other reports than `except`).
fn next_proposal_number(dreams_dir: &Path, date: NaiveDate, except: Option<&Path>) -> u64 {
    let prefix = format!("d{}-", date.format("%Y%m%d"));
    proposals_in(dreams_dir)
        .iter()
        .filter(|p| except.is_none_or(|e| p.file != e))
        .filter_map(|p| p.id.strip_prefix(&prefix)?.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

/// Path of a new report of `date`: `<date>.md`, else `<date>-2.md`, …
fn new_report_path(dreams_dir: &Path, date: NaiveDate) -> PathBuf {
    let base = dreams_dir;
    let first = base.join(format!("{date}.md"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| base.join(format!("{date}-{n}.md")))
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Replace the `Kosten:` line of a report.
pub fn set_cost(path: &Path, cost_usd: Option<f64>, note: Option<&str>) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut cost = match cost_usd {
        Some(c) => format!("Kosten: {c:.2} $"),
        None => "Kosten: unbekannt".into(),
    };
    if let Some(n) = note {
        let _ = write!(cost, " ({n})");
    }
    let new: Vec<String> = text
        .lines()
        .map(|l| {
            if l.starts_with("Kosten:") {
                cost.clone()
            } else {
                l.to_string()
            }
        })
        .collect();
    write_atomic(path, &(new.join("\n") + "\n"))
}

/// One German sentence for the morning, or nothing if the night changed nothing.
pub fn morning_notice(memory_changes: usize, proposals: usize) -> Option<String> {
    let props = match proposals {
        0 => String::new(),
        1 => "einen Vorschlag".into(),
        n => format!("{} Vorschläge", number_word(n)),
    };
    let ask = match proposals {
        0 => "",
        1 => " Willst du ihn hören?",
        _ => " Willst du sie hören?",
    };
    let text = match (memory_changes > 0, proposals > 0) {
        (true, true) => {
            format!("Übrigens: Heute Nacht habe ich das Gedächtnis aufgeräumt und habe {props}.")
        }
        (true, false) => "Übrigens: Heute Nacht habe ich das Gedächtnis aufgeräumt.".into(),
        (false, true) => {
            format!("Übrigens: Heute Nacht habe ich über den Tag nachgedacht und habe {props}.")
        }
        (false, false) => return None,
    };
    Some(text + ask)
}

fn number_word(n: usize) -> String {
    const WORDS: [&str; 13] = [
        "null", "ein", "zwei", "drei", "vier", "fünf", "sechs", "sieben", "acht", "neun", "zehn",
        "elf", "zwölf",
    ];
    WORDS
        .get(n)
        .map(|w| w.to_string())
        .unwrap_or_else(|| n.to_string())
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    crate::brain::write_atomic(path, text)
}

/// Next lesson id `l<n>` in `lessons.md`.
fn next_lesson_number(text: &str) -> u64 {
    text.split("id=l")
        .skip(1)
        .filter_map(|s| {
            s.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse::<u64>()
                .ok()
        })
        .max()
        .unwrap_or(0)
        + 1
}

/// Append a confirmed lesson to `lessons.md`. Returns its id.
pub fn add_lesson(
    dir: &Path,
    text: &str,
    proposal_id: &str,
    date: NaiveDate,
) -> Result<String, String> {
    let path = dir.join(LESSONS_FILE);
    let mut current = fs::read_to_string(&path).unwrap_or_default();
    if current.trim().is_empty() {
        current = "# Lehren\n\nBestätigte Lehren aus dem nächtlichen Rückblick, eine je Zeile.\n\n"
            .into();
    } else if !current.ends_with('\n') {
        current.push('\n');
    }
    let id = format!("l{}", next_lesson_number(&current));
    let _ = writeln!(
        current,
        "- {} <!-- id={id} since={date} source=dream proposal={proposal_id} -->",
        clean(text)
    );
    write_atomic(&path, &current)?;
    Ok(id)
}

/// Step 8: mark the open proposal `id` of the reports in `dreams_dir` as accepted or rejected (its card
/// in the Mappe was answered). `Ok(false)` if there is no open proposal with that id.
pub fn mark_proposal(
    dreams_dir: &Path,
    id: &str,
    accepted: bool,
    extra: &str,
    date: NaiveDate,
) -> Result<bool, String> {
    let Some(p) = proposals_in(dreams_dir)
        .into_iter()
        .find(|p| p.id == id && p.state == ProposalState::Open)
    else {
        return Ok(false);
    };
    mark(&p, accepted, extra, date).map(|_| true)
}

/// Rewrite one proposal line as decided.
fn mark(p: &Proposal, accepted: bool, extra: &str, date: NaiveDate) -> Result<(), String> {
    let text = fs::read_to_string(&p.file).map_err(|e| format!("{}: {e}", p.file.display()))?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let indent: String = lines[p.line]
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    lines[p.line] = if accepted {
        format!(
            "{indent}- [x] {} <!-- id={} kind={} accepted={date}{extra} -->",
            p.text,
            p.id,
            p.kind.as_str()
        )
    } else {
        format!(
            "{indent}- [x] ~~{}~~ <!-- id={} kind={} rejected={date} -->",
            p.text,
            p.id,
            p.kind.as_str()
        )
    };
    write_atomic(&p.file, &(lines.join("\n") + "\n"))
}

// ---- the hub's part ----

/// A dream that runs right now.
#[derive(Debug, Clone)]
struct Run {
    info: RunInfo,
    started_ms: u64,
    report: Option<PathBuf>,
    /// Started with an explicit `since` (a look back over a chosen span, e.g. a check): it does
    /// not move the nightly marker and queues no morning notice.
    look_back: bool,
}

/// Why [`Dream::prepare`] starts no dream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoDream {
    /// Nothing to do (nothing new, one already runs): fine, also for the timer.
    Skip(String),
    /// The request is wrong (a time not understood): an error.
    Invalid(String),
}

impl NoDream {
    /// The German sentence.
    pub fn message(&self) -> &str {
        match self {
            NoDream::Skip(m) | NoDream::Invalid(m) => m,
        }
    }
}

/// What [`Dream::prepare`] found.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// The assignment for the dream lane.
    pub text: String,
    pub input: DreamInput,
    /// `since` was given (see [`Run::look_back`]).
    pub look_back: bool,
}

/// The dream state of the hub.
pub struct Dream {
    /// Data directory: `dream-state.json`, the conversation and the action log.
    dir: PathBuf,
    /// Brain root ([`crate::brain::Brain::root`]): lessons, requests.
    brain: PathBuf,
    /// The memory's topic files and the reports (`<root>/memory`, `<root>/dreams`; step 8 with
    /// a cockpit: `memory/archy/` and `memory/archy/dreaming/` there).
    memory_dir: PathBuf,
    dreams_dir: PathBuf,
    /// Step 8: the reports are in the cockpit (they get its front matter).
    in_cockpit: bool,
    /// Step 8c: where the proposals become cards in the Mappe (none yet: they stay in the
    /// report only).
    cards: Option<std::sync::Arc<dyn crate::cockpit::ProposalCards>>,
    /// Step 8: the highest data class of the memory the dream's input may hold (the hub sets it
    /// from the dream's lane rules before each run; only in the cockpit).
    max_class: crate::cockpit::DataClass,
    timezone: String,
    running: Option<Run>,
}

impl std::fmt::Debug for Dream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dream")
            .field("dir", &self.dir)
            .field("brain", &self.brain)
            .field("memory_dir", &self.memory_dir)
            .field("dreams_dir", &self.dreams_dir)
            .field("in_cockpit", &self.in_cockpit)
            .field("cards", &self.cards.is_some())
            .field("running", &self.running)
            .finish()
    }
}

impl Dream {
    /// `dir` is the data directory (the brain files in the same folder until
    /// [`Dream::set_brain_root`]).
    pub fn new(dir: &Path, timezone: &str) -> Self {
        Self {
            dir: dir.to_path_buf(),
            brain: dir.to_path_buf(),
            memory_dir: dir.join(MEMORY_DIR),
            dreams_dir: dir.join(DREAMS_DIR),
            in_cockpit: false,
            cards: None,
            max_class: crate::cockpit::DataClass::Pii,
            timezone: timezone.into(),
            running: None,
        }
    }

    /// Step 8: what the next dream's input may hold of the memory (see
    /// [`crate::guardian::max_data_class`]).
    pub fn set_max_class(&mut self, max: crate::cockpit::DataClass) {
        self.max_class = max;
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Memory, lessons, requests and reports in `root` (`brain_dir`, step 7b).
    pub fn set_brain_root(&mut self, root: &Path) {
        self.brain = root.to_path_buf();
        self.memory_dir = root.join(MEMORY_DIR);
        self.dreams_dir = root.join(DREAMS_DIR);
    }

    /// Step 8: the memory's topic files and the reports elsewhere (the cockpit's
    /// `memory/archy/` and `memory/archy/dreaming/`); `in_cockpit` gives the reports the
    /// cockpit's front matter.
    pub fn set_dirs(&mut self, memory_dir: PathBuf, dreams_dir: PathBuf, in_cockpit: bool) {
        self.memory_dir = memory_dir;
        self.dreams_dir = dreams_dir;
        self.in_cockpit = in_cockpit;
    }

    /// Step 8c: the dream's proposals become cards in the Mappe through `cards`.
    pub fn set_cards(&mut self, cards: std::sync::Arc<dyn crate::cockpit::ProposalCards>) {
        self.cards = Some(cards);
    }

    /// Where the reports are.
    pub fn dreams_dir(&self) -> &Path {
        &self.dreams_dir
    }

    /// Where memory, lessons, requests and `dreams/` are.
    pub fn brain_root(&self) -> &Path {
        &self.brain
    }

    /// The turn of the dream that runs right now.
    pub fn running_turn(&self) -> Option<&str> {
        self.running.as_ref().map(|r| r.info.turn_id.as_str())
    }

    fn today(&self) -> NaiveDate {
        clock::now_in(&self.timezone).date_naive()
    }

    /// Collect the input; `Err` with a German sentence if no dream should run.
    pub fn prepare(&self, since: Option<&str>, force: bool) -> Result<Prepared, NoDream> {
        if self.running.is_some() {
            return Err(NoDream::Skip(
                "Ein nächtlicher Rückblick läuft schon.".into(),
            ));
        }
        let now = clock::now_in(&self.timezone);
        let since_ms = match since.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => parse_since(s, now).map_err(NoDream::Invalid)?,
            None => read_state(&self.dir).last_until_ms.unwrap_or(0),
        };
        let until_ms = clock::now_ms();
        let input = collect_input_with(
            &self.dir,
            &self.brain,
            Some(self.memory_dir.clone()),
            self.in_cockpit.then_some(self.max_class),
            since_ms,
            until_ms,
            &self.timezone,
        );
        if input.turns == 0 && !force {
            let tz = now.timezone();
            return Err(NoDream::Skip(if since_ms == 0 {
                "Es gibt noch kein Gespräch, über das ich nachdenken könnte.".into()
            } else {
                format!(
                    "Seit {} war nichts los, kein Rückblick nötig.",
                    clock::german_long(&local(since_ms, &tz))
                )
            }));
        }
        let text = assignment(&input, &self.timezone);
        Ok(Prepared {
            text,
            input,
            look_back: since.is_some_and(|s| !s.trim().is_empty()),
        })
    }

    /// The dream turn `turn_id` was started with `prepared`.
    pub fn started(&mut self, turn_id: String, prepared: &Prepared) {
        info!(
            turn_id,
            turns = prepared.input.turns,
            actions = prepared.input.actions,
            chars = prepared.input.chars(),
            "dream started"
        );
        self.running = Some(Run {
            info: RunInfo {
                turn_id,
                since_ms: prepared.input.since_ms,
                until_ms: prepared.input.until_ms,
                turns: prepared.input.turns,
                actions: prepared.input.actions,
                limits: prepared.input.limits.clone(),
            },
            started_ms: clock::now_ms(),
            report: None,
            look_back: prepared.look_back,
        });
    }

    /// The turn `turn_id` ended. If it is the running dream: cost into its report, and with a
    /// report the span counts as dreamt. `failed` is a short German note (cancelled, error).
    pub fn finished(&mut self, turn_id: &str, cost_usd: Option<f64>, failed: Option<&str>) {
        if self.running_turn() != Some(turn_id) {
            return;
        }
        let Some(run) = self.running.take() else {
            return;
        };
        let mut state = read_state(&self.dir);
        state.dream_turns.push(turn_id.to_string());
        let extra = state.dream_turns.len().saturating_sub(KEEP_DREAM_TURNS);
        state.dream_turns.drain(..extra);
        let Some(report) = run.report else {
            warn!(
                turn_id,
                ?failed,
                "dream ended without a report, the span stays open"
            );
            if let Err(e) = write_state(&self.dir, &state) {
                warn!("cannot write {DREAM_STATE_FILE}: {e}");
            }
            return;
        };
        if let Err(e) = set_cost(&report, cost_usd, failed) {
            warn!("cannot write the cost into the dream report: {e}");
        }
        if !run.look_back {
            state.last_until_ms = Some(run.info.until_ms);
            state.last_report = report.file_name().map(|n| n.to_string_lossy().into_owned());
        }
        if let Err(e) = write_state(&self.dir, &state) {
            warn!("cannot write {DREAM_STATE_FILE}: {e}");
        }
        info!(turn_id, ?cost_usd, report = %report.display(), "dream done");
    }

    /// Apply a dream tool.
    pub fn apply(
        &mut self,
        op: DreamOp,
        ctx: &OpContext,
        requests: &mut dyn RequestSink,
        notices: &mut dyn NoticeSink,
    ) -> Result<String, String> {
        match op {
            DreamOp::Report(args) => self.report(args, ctx, notices),
            DreamOp::Proposals(args) => Ok(self.proposals_text(args.all)),
            DreamOp::Accept(_) | DreamOp::Reject(_) if ctx.lane == Some(Lane::Dream) => {
                Err(ONLY_THE_PERSON_DECIDES.into())
            }
            DreamOp::Accept(_) | DreamOp::Reject(_) if ctx.lane == Some(Lane::Background) => {
                Err(ONLY_IN_CONVERSATION.into())
            }
            DreamOp::Accept(args) => self.accept(&args.id, requests),
            DreamOp::Reject(args) => self.reject(&args.id),
        }
    }

    fn report(
        &mut self,
        args: ReportArgs,
        ctx: &OpContext,
        notices: &mut dyn NoticeSink,
    ) -> Result<String, String> {
        if ctx.lane.is_some_and(|l| l != Lane::Dream) {
            return Err(NOT_DREAMING.into());
        }
        let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        let dir = self.dreams_dir.clone();
        let in_cockpit = self.in_cockpit;
        let cards = self.cards.clone();
        // the report carries the highest class the dream's input could hold (its memory input
        // goes up to `max_class`), never below confidential: a summary of pii is pii
        let class = self.max_class.max(crate::cockpit::DataClass::Confidential);
        let Some(run) = self.running.as_mut() else {
            return Err(NOT_DREAMING.into());
        };
        if args.summary.trim().is_empty() {
            return Err(
                "summary fehlt: zwei bis vier Sätze, was war und was du getan hast.".into(),
            );
        }
        let date = local(run.started_ms, &tz).date_naive();
        // a second call in the same run rewrites its own report
        let path = run
            .report
            .clone()
            .unwrap_or_else(|| new_report_path(&dir, date));
        let first_n = next_proposal_number(&dir, date, Some(&path));
        let (mut text, ids) =
            render_report(&args, &run.info, date, first_n, &self.timezone, ctx.tainted);
        if in_cockpit {
            // step 8: a working note of Archy's in the cockpit, with its front matter
            text = format!(
                "---\ntype: note\ntitle: \"Nächtlicher Rückblick {date}\"\nstatus: draft\n\
                 date: {date}\ntags: [archy, dreaming]\ndata_class: {}\n---\n\n{text}",
                class.as_str()
            );
        }
        write_atomic(&path, &text)?;
        let again = run.report.replace(path.clone()).is_some();
        // step 8c: every proposal becomes a card in the Mappe (when the core has one)
        if !again
            && !ctx.tainted
            && let Some(cards) = &cards
        {
            let proposals = args
                .proposals
                .iter()
                .filter(|p| !clean(&p.text).is_empty())
                .take(MAX_PROPOSALS);
            for (p, id) in proposals.zip(&ids) {
                let card = crate::cockpit::DreamProposal {
                    id: id.clone(),
                    kind: match p.kind {
                        ProposalKind::Lesson => "regel",
                        ProposalKind::Capability => "faehigkeit",
                    },
                    text: clean(&p.text),
                    why: p.why.as_deref().map(clean).filter(|w| !w.is_empty()),
                    report: path.clone(),
                };
                match cards.dream_proposal(&card) {
                    Ok(r) => info!(proposal = id, card = r, "dream proposal put into the Mappe"),
                    Err(e) => warn!(proposal = id, "dream proposal not put into the Mappe: {e}"),
                }
            }
        }
        let changes = args
            .memory_changes
            .iter()
            .filter(|c| c.before.is_some() || c.after.is_some())
            .count();
        info!(report = %path.display(), changes, proposals = ids.len(), again, "dream report written");
        let look_back = run.look_back;
        if !again
            && !look_back
            && let Some(text) = morning_notice(changes, ids.len())
        {
            notices.add_notice(text, NoticePriority::Low);
        }
        let rel = if in_cockpit {
            crate::session::display_path(&path)
        } else {
            // `dreams/<date>.md`, relative to the brain root
            path.strip_prefix(dir.parent().unwrap_or(&dir))
                .unwrap_or(&path)
                .display()
                .to_string()
        };
        Ok(format!(
            "Bericht geschrieben: {rel} ({changes} Gedächtnis-Änderungen, Vorschläge: {}). Fertig; \
             antworte nur noch mit einem Satz.",
            if ids.is_empty() {
                "keine".into()
            } else {
                ids.join(", ")
            }
        ))
    }

    fn proposals_text(&self, all: bool) -> String {
        let list: Vec<Proposal> = proposals_in(&self.dreams_dir)
            .into_iter()
            .filter(|p| all || p.state == ProposalState::Open)
            .collect();
        if list.is_empty() {
            return if all {
                "Es gibt noch keine Vorschläge aus dem nächtlichen Rückblick.".into()
            } else {
                "Keine offenen Vorschläge aus dem nächtlichen Rückblick.".into()
            };
        }
        let mut out = String::from("Vorschläge aus dem nächtlichen Rückblick:\n");
        for p in list {
            let from = p
                .file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let state = match p.state {
                ProposalState::Open if p.foreign => "offen, aus einem Lauf mit fremdem Text",
                ProposalState::Open => "offen",
                ProposalState::Accepted => "bestätigt",
                ProposalState::Rejected => "verworfen",
            };
            let _ = writeln!(
                out,
                "- {} ({}, {state}, Rückblick {from}): {}",
                p.id,
                p.kind.german(),
                p.text
            );
            if let Some(why) = &p.why {
                let _ = writeln!(out, "  Anlass: {why}");
            }
        }
        out.trim_end().to_string()
    }

    fn find_open(&self, id: &str) -> Result<Proposal, String> {
        let id = id.trim();
        let p = proposals_in(&self.dreams_dir)
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("Keinen Vorschlag {id} gefunden (siehe dream_proposals)."))?;
        match p.state {
            ProposalState::Open => Ok(p),
            ProposalState::Accepted => Err(format!("{id} ist schon bestätigt.")),
            ProposalState::Rejected => Err(format!("{id} ist schon verworfen.")),
        }
    }

    fn accept(&mut self, id: &str, requests: &mut dyn RequestSink) -> Result<String, String> {
        let p = self.find_open(id)?;
        let date = self.today();
        match p.kind {
            ProposalKind::Lesson => {
                let lesson = add_lesson(&self.brain, &p.text, &p.id, date)?;
                mark(&p, true, &format!(" lesson={lesson}"), date)?;
                info!(proposal = p.id, lesson, "dream lesson accepted");
                Ok(format!(
                    "Lehre {lesson} steht jetzt in lessons.md: „{}“. Ab der nächsten Runde \
                     gilt sie.",
                    p.text
                ))
            }
            ProposalKind::Capability => {
                let title = format!("Neue Fähigkeit: {}", cut(&p.text, 80));
                let mut body = format!(
                    "Vorschlag {} aus dem nächtlichen Rückblick ({}):\n\n{}",
                    p.id,
                    p.file
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    p.text
                );
                if let Some(why) = &p.why {
                    let _ = write!(body, "\n\nAnlass: {why}");
                }
                let request = requests.open_request(
                    &title,
                    "Später als Fähigkeit bauen (Schritt 15); bis dahin nur vorgemerkt.",
                    &body,
                )?;
                mark(&p, true, &format!(" request={request}"), date)?;
                info!(proposal = p.id, request, "dream capability accepted");
                Ok(format!(
                    "Vorgemerkt als Anliegen {request} „{title}“. Bauen kann ich das noch nicht \
                     selbst; es steht jetzt auf der Liste."
                ))
            }
        }
    }

    fn reject(&mut self, id: &str) -> Result<String, String> {
        let p = self.find_open(id)?;
        mark(&p, false, "", self.today())?;
        info!(proposal = p.id, "dream proposal rejected");
        Ok(format!("Vorschlag {} verworfen.", p.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TZ: &str = "Europe/Berlin";

    fn ms(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> u64 {
        chrono_tz::Europe::Berlin
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
            .timestamp_millis() as u64
    }

    fn turn(ts: u64, id: &str, q: &str, a: &str) -> serde_json::Value {
        json!({"ts_ms": ts, "turn_id": id, "source": "text", "question": q, "answer": a,
               "cancelled": false, "error": null})
    }

    fn action(ts: u64, turn: &str, kind: &str, tool: &str, decision: &str) -> ActionEntry {
        ActionEntry {
            input_rewritten: None,
            ts_ms: ts,
            turn_id: Some(turn.into()),
            kind: kind.into(),
            tool: tool.into(),
            input: json!({"command": "ls ~"}),
            decision: decision.into(),
            reason: "denied: grey zone".into(),
            risk: Some("read".into()),
            snapshots: Vec::new(),
        }
    }

    fn write_lines(path: &Path, lines: &[String]) {
        fs::write(path, lines.join("\n") + "\n").unwrap();
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write_lines(
            &d.join(store::CONVERSATION_FILE),
            &[
                turn(ms(2026, 12, 1, 10, 0), "t0", "Alt", "Ganz alt").to_string(),
                turn(
                    ms(2026, 12, 2, 9, 0),
                    "t1",
                    "Ich trinke Kaffee schwarz.",
                    "Hab ich mir gemerkt.",
                )
                .to_string(),
                json!({"ts_ms": ms(2026, 12, 2, 9, 5), "turn_id": "t2", "source": "voice",
                       "question": "Nein, ich meinte morgen!", "answer": "", "cancelled": true,
                       "error": null})
                .to_string(),
                // an earlier dream: not part of the day, nor its actions
                json!({"ts_ms": ms(2026, 12, 2, 9, 10), "turn_id": "dz", "source": "background",
                       "lane": "dream", "question": format!("{ASSIGNMENT_HEADING}\n…"),
                       "answer": "Fertig."})
                .to_string(),
                "not json".into(),
            ],
        );
        let actions = [
            action(ms(2026, 12, 2, 9, 1), "t1", "permission", "Bash", "deny"),
            action(ms(2026, 12, 2, 9, 1), "t1", "tool", "Bash", "info"),
            action(
                ms(2026, 12, 2, 9, 11),
                "dz",
                "mcp",
                "mcp__archentic__memory_update",
                "info",
            ),
            action(ms(2026, 12, 1, 9, 0), "t0", "permission", "Read", "allow"),
        ];
        write_lines(
            &d.join(store::ACTION_LOG_FILE),
            &actions
                .iter()
                .map(|a| serde_json::to_string(a).unwrap())
                .collect::<Vec<_>>(),
        );
        fs::create_dir_all(d.join(MEMORY_DIR)).unwrap();
        fs::write(
            d.join(MEMORY_DIR).join("preferences.md"),
            "- Trinkt Kaffee schwarz <!-- id=m1 since=2026-12-01 source=conversation -->\n\
             - Mag schwarzen Kaffee <!-- id=m2 since=2026-12-02 source=conversation -->\n",
        )
        .unwrap();
        fs::write(
            d.join(LESSONS_FILE),
            "- Erst fragen, dann löschen <!-- id=l1 -->\n",
        )
        .unwrap();
        fs::create_dir_all(d.join(REQUESTS_DIR)).unwrap();
        fs::write(
            d.join(REQUESTS_DIR).join("r1.md"),
            "+++\nid = \"r1\"\ntitle = \"Wertstoffhof\"\nstate = \"waiting\"\nnext_step = \"Emma fragen\"\nbackground = true\n+++\n\n## Verlauf\n",
        )
        .unwrap();
        fs::write(
            d.join(REQUESTS_DIR).join("r2.md"),
            "+++\nid = \"r2\"\ntitle = \"Erledigt\"\nstate = \"done\"\n+++\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn input_since_the_last_dream_without_dreams() {
        let dir = fixture();
        let input = collect_input(dir.path(), ms(2026, 12, 2, 3, 0), ms(2026, 12, 3, 3, 0), TZ);
        assert_eq!(input.turns, 2);
        assert!(
            input
                .conversation
                .contains("[2026-12-02 09:00] Mensch: Ich trinke Kaffee")
        );
        assert!(
            input
                .conversation
                .contains("(gesprochen) Mensch: Nein, ich meinte morgen!")
        );
        assert!(input.conversation.contains("(abgebrochen)"));
        assert!(!input.conversation.contains("Ganz alt"), "before the span");
        assert!(
            !input.conversation.contains("Nächtlicher"),
            "dreams are left out"
        );
        // the permission only: no duplicate `tool`, nothing of the dream, nothing older
        assert_eq!(input.actions, 1, "{}", input.action_log);
        assert!(input.action_log.contains("09:01 deny read Bash"));
        assert!(input.action_log.contains("(denied: grey zone)"));
        assert!(
            input
                .memory
                .contains("### preferences (memory/preferences.md)")
        );
        assert!(input.memory.contains("id=m2"));
        assert!(input.lessons.contains("id=l1"));
        assert!(
            input
                .requests
                .contains("r1 „Wertstoffhof“ (waiting) — nächster Schritt: Emma fragen")
        );
        assert!(!input.requests.contains("r2"), "done requests are left out");
        let text = assignment(&input, TZ);
        assert!(text.starts_with(ASSIGNMENT_HEADING));
        assert!(text.contains("dream_report(summary, memory_changes, proposals)"));
        assert!(text.contains("Mittwoch, 2. Dezember 2026, 3:00 Uhr"));
        assert!(text.contains("(2 Runden, 1 Einträge"));
    }

    #[test]
    fn nothing_new_is_nothing_to_dream() {
        let dir = fixture();
        let input = collect_input(
            dir.path(),
            ms(2026, 12, 2, 10, 0),
            ms(2026, 12, 3, 3, 0),
            TZ,
        );
        assert_eq!(input.turns, 0);
        assert!(assignment(&input, TZ).contains("(keine Runden)"));
    }

    #[test]
    fn input_is_shortened_keeping_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let start = ms(2026, 12, 2, 0, 0);
        let lines: Vec<String> = (0..400)
            .map(|i| {
                turn(
                    start + i * 60_000,
                    &format!("t{i}"),
                    &format!("Frage {i} {}", "q".repeat(600)),
                    &format!("Antwort {i} {}", "a".repeat(900)),
                )
                .to_string()
            })
            .collect();
        write_lines(&dir.path().join(store::CONVERSATION_FILE), &lines);
        let actions: Vec<String> = (0..2000)
            .map(|i| {
                serde_json::to_string(&action(
                    start + i * 1000,
                    "t1",
                    "permission",
                    "Bash",
                    "allow",
                ))
                .unwrap()
            })
            .collect();
        write_lines(&dir.path().join(store::ACTION_LOG_FILE), &actions);
        let input = collect_input(dir.path(), 0, start + 400 * 60_000, TZ);
        assert_eq!(input.turns, 400);
        assert!(input.chars() <= MAX_INPUT_CHARS, "{}", input.chars());
        assert!(input.chars() > MAX_INPUT_CHARS - 2_000, "{}", input.chars());
        assert!(
            input.conversation.starts_with("(… "),
            "note about the dropped ones"
        );
        assert!(input.conversation.contains("Frage 399"), "the newest stays");
        assert!(!input.conversation.contains("Frage 0 "), "the oldest goes");
        // one question and one answer are cut
        assert!(!input.conversation.contains(&"q".repeat(MAX_QUESTION_CHARS)));
    }

    #[test]
    fn since_formats() {
        let now = chrono_tz::Europe::Berlin
            .with_ymd_and_hms(2026, 12, 3, 3, 0, 0)
            .unwrap();
        assert_eq!(
            parse_since("2026-12-02", now).unwrap(),
            ms(2026, 12, 2, 0, 0)
        );
        assert_eq!(
            parse_since("2026-12-02 15:30", now).unwrap(),
            ms(2026, 12, 2, 15, 30)
        );
        assert_eq!(
            parse_since("2026-12-02T15:30", now).unwrap(),
            ms(2026, 12, 2, 15, 30)
        );
        assert_eq!(
            parse_since("2026-12-02T15:30:00+01:00", now).unwrap(),
            ms(2026, 12, 2, 15, 30)
        );
        assert_eq!(parse_since("24h", now).unwrap(), ms(2026, 12, 2, 3, 0));
        assert_eq!(parse_since("2d", now).unwrap(), ms(2026, 12, 1, 3, 0));
        assert_eq!(parse_since("90m", now).unwrap(), ms(2026, 12, 3, 1, 30));
        assert!(parse_since("gestern", now).is_err());
    }

    fn report_args() -> ReportArgs {
        ReportArgs {
            summary: "Emma hat über Kaffee gesprochen.\nEin Missverständnis mit morgen.".into(),
            memory_changes: vec![
                MemoryChange {
                    before: Some("m1 „Trinkt Kaffee schwarz“ + m2 „Mag schwarzen Kaffee“".into()),
                    after: Some("m1 „Trinkt Kaffee schwarz“".into()),
                },
                MemoryChange::default(),
            ],
            proposals: vec![
                ProposalInput {
                    text: "Wenn nach Mitternacht „morgen“ fällt,\n nachfragen, welcher Tag gemeint ist. <!-- x -->".into(),
                    kind: ProposalKind::Lesson,
                    why: Some("Am 2.12. um 09:05 musste Emma korrigieren.".into()),
                },
                ProposalInput {
                    text: "Den Wochenplan montags selbst zeigen.".into(),
                    kind: ProposalKind::Capability,
                    why: None,
                },
            ],
        }
    }

    /// A nightly dream (as the timer starts it) over the fixture's day.
    fn dreaming(dir: &Path) -> Dream {
        let mut d = Dream::new(dir, TZ);
        let mut prepared = d.prepare(Some("2026-12-02"), false).unwrap();
        assert!(prepared.look_back);
        prepared.look_back = false;
        d.started("turn-dream".into(), &prepared);
        d
    }

    fn dream_ctx() -> OpContext {
        OpContext {
            lane: Some(Lane::Dream),
            ..Default::default()
        }
    }

    fn main_ctx() -> OpContext {
        OpContext {
            lane: Some(Lane::Main),
            ..Default::default()
        }
    }

    fn apply(d: &mut Dream, op: DreamOp, ctx: &OpContext) -> (Result<String, String>, LogNotices) {
        let mut requests = FileRequests::new(&d.dir.clone(), TZ);
        let mut notices = LogNotices::default();
        let r = d.apply(op, ctx, &mut requests, &mut notices);
        (r, notices)
    }

    #[test]
    fn limits_of_the_day_go_into_input_and_report() {
        let dir = fixture();
        let lines = [
            r#"{"ts":"2026-12-01T10:00:00+01:00","limit":"stage_limits","value":6,"lane":"main","detail":"Vorher."}"#,
            r#"{"ts":"2026-12-02T15:10:00+01:00","limit":"background_parallel","value":3,"wanted":95,"lane":"background","request_id":"r4","detail":"Die Arbeit an „Vier“ musste 2 Minuten warten.","noticed":true}"#,
            r#"{"ts":"2026-12-02T16:00:00+01:00","limit":"lane_tool_denied","value":"WebSearch","lane":"dream","detail":"Im nächtlichen Rückblick ist das Werkzeug WebSearch nicht erlaubt."}"#,
        ];
        write_lines(
            &dir.path().join(crate::limits::LIMITS_FILE),
            &lines.map(String::from),
        );
        let d = Dream::new(dir.path(), TZ);
        let prepared = d.prepare(Some("2026-12-02"), false).unwrap();
        assert_eq!(
            prepared.input.limits,
            "- background_parallel: 1-mal, Wert 3, gebraucht bis 95, zuletzt 2026-12-02 15:10: Die Arbeit an „Vier“ musste 2 Minuten warten.\n\
             - lane_tool_denied: 1-mal, Wert WebSearch, zuletzt 2026-12-02 16:00: Im nächtlichen Rückblick ist das Werkzeug WebSearch nicht erlaubt."
        );
        assert!(prepared.text.contains("## Grenzen des Tages"));
        assert!(prepared.text.contains("- lane_tool_denied: 1-mal"));
        assert!(!prepared.text.contains("Vorher."));
        let mut d = d;
        d.started("turn-dream".into(), &prepared);
        let (r, _) = apply(&mut d, DreamOp::Report(report_args()), &dream_ctx());
        r.unwrap();
        let today = clock::now_in(TZ).date_naive();
        let text =
            fs::read_to_string(dir.path().join(DREAMS_DIR).join(format!("{today}.md"))).unwrap();
        let (_, limits) = text
            .split_once("\n## Grenzen des Tages\n\n")
            .expect("section");
        assert!(limits.starts_with("- background_parallel: 1-mal"), "{text}");
        // the proposals are still found
        assert_eq!(parse_proposals(&text, Path::new("x")).len(), 2);
        // without limits the section says so
        let empty = fixture();
        let mut d = dreaming(empty.path());
        apply(&mut d, DreamOp::Report(report_args()), &dream_ctx())
            .0
            .unwrap();
        let text =
            fs::read_to_string(empty.path().join(DREAMS_DIR).join(format!("{today}.md"))).unwrap();
        assert!(text.ends_with("## Grenzen des Tages\n\nKeine.\n"), "{text}");
    }

    #[test]
    fn report_is_written_parsed_and_noticed() {
        let dir = fixture();
        let mut d = dreaming(dir.path());
        let (r, notices) = apply(&mut d, DreamOp::Report(report_args()), &dream_ctx());
        let r = r.unwrap();
        let today = clock::now_in(TZ).date_naive();
        let compact = today.format("%Y%m%d");
        assert!(r.contains(&format!("d{compact}-1, d{compact}-2")), "{r}");
        let path = dir.path().join(DREAMS_DIR).join(format!("{today}.md"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with(&format!("# Nächtlicher Rückblick {today}\n")),
            "{text}"
        );
        assert!(text.contains("Kosten: läuft noch"));
        assert!(text.contains(
            "- m1 „Trinkt Kaffee schwarz“ + m2 „Mag schwarzen Kaffee“ → m1 „Trinkt Kaffee schwarz“"
        ));
        assert!(text.contains(&format!(
            "- [ ] Wenn nach Mitternacht „morgen“ fällt, nachfragen, welcher Tag gemeint ist. x <!-- id=d{compact}-1 kind=lesson -->"
        )), "{text}");
        assert!(text.contains("  Anlass: Am 2.12. um 09:05 musste Emma korrigieren."));
        let props = parse_proposals(&text, &path);
        assert_eq!(props.len(), 2);
        assert_eq!(props[0].kind, ProposalKind::Lesson);
        assert_eq!(props[0].state, ProposalState::Open);
        assert_eq!(
            props[0].why.as_deref(),
            Some("Am 2.12. um 09:05 musste Emma korrigieren.")
        );
        assert_eq!(props[1].kind, ProposalKind::Capability);
        assert_eq!(props[1].why, None);
        // the morning notice, low
        assert_eq!(
            notices.queued,
            [(
                "Übrigens: Heute Nacht habe ich das Gedächtnis aufgeräumt und habe zwei \
                 Vorschläge. Willst du sie hören?"
                    .to_string(),
                NoticePriority::Low
            )]
        );
        // no lesson without the person's yes
        assert_eq!(
            fs::read_to_string(dir.path().join(LESSONS_FILE)).unwrap(),
            "- Erst fragen, dann löschen <!-- id=l1 -->\n"
        );
        // the end of the run: cost in, span dreamt
        d.finished("turn-dream", Some(0.4123), None);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("Kosten: 0.41 $"), "{text}");
        let state = read_state(dir.path());
        assert_eq!(
            state.last_report.as_deref(),
            Some(format!("{today}.md").as_str())
        );
        assert!(state.last_until_ms.unwrap() > ms(2026, 12, 2, 10, 0));
        // nothing new since then
        let err = d.prepare(None, false).unwrap_err();
        assert!(
            matches!(&err, NoDream::Skip(m) if m.starts_with("Seit ")),
            "{err:?}"
        );
        assert!(d.prepare(None, true).is_ok(), "forced");
    }

    /// Step 8: with the cockpit the report goes to `memory/archy/dreaming/` with front matter,
    /// the memory is read from `memory/archy/`, and every proposal is handed to the Mappe.
    #[test]
    fn in_the_cockpit_the_report_is_a_note_and_proposals_become_cards() {
        #[derive(Default)]
        struct Cards(std::sync::Mutex<Vec<crate::cockpit::DreamProposal>>);
        impl crate::cockpit::ProposalCards for Cards {
            fn dream_proposal(&self, p: &crate::cockpit::DreamProposal) -> Result<String, String> {
                self.0.lock().unwrap().push(p.clone());
                Ok(format!("proposals/{}.md", p.id))
            }
        }
        let dir = fixture();
        let cockpit = dir.path().join("cockpit");
        fs::create_dir_all(cockpit.join("memory/archy")).unwrap();
        fs::write(
            cockpit.join("memory/archy/places.md"),
            "---\ntype: note\ndata_class: pii\n---\n- Wohnt in Musterstadt <!-- id=m9 -->\n",
        )
        .unwrap();
        let cards = std::sync::Arc::new(Cards::default());
        let mut d = Dream::new(dir.path(), TZ);
        d.set_dirs(
            cockpit.join("memory/archy"),
            cockpit.join("memory/archy/dreaming"),
            true,
        );
        d.set_cards(cards.clone());
        let mut prepared = d.prepare(Some("2026-12-02"), false).unwrap();
        assert!(
            prepared.text.contains("Wohnt in Musterstadt"),
            "the cockpit's memory"
        );
        prepared.look_back = false;
        d.started("turn-dream".into(), &prepared);
        let (r, _) = apply(&mut d, DreamOp::Report(report_args()), &dream_ctx());
        let r = r.unwrap();
        let today = clock::now_in(TZ).date_naive();
        let path = cockpit
            .join("memory/archy/dreaming")
            .join(format!("{today}.md"));
        assert!(r.contains("memory/archy/dreaming"), "{r}");
        let text = fs::read_to_string(&path).unwrap();
        let (meta, body) = crate::cockpit::split_front_matter(&text);
        let meta = meta.unwrap();
        assert_eq!(meta.get("type"), Some("note"));
        assert_eq!(meta.get("status"), Some("draft"));
        // the dream saw pii memory (Wohnort): its report is pii too, never readable by a run
        // with network
        assert_eq!(meta.get("data_class"), Some("pii"));
        assert!(body.starts_with("# Nächtlicher Rückblick"), "{body}");
        assert!(!dir.path().join(DREAMS_DIR).exists());
        // the proposals: in the report and as cards
        assert_eq!(parse_proposals(&text, &path).len(), 2);
        let got = cards.0.lock().unwrap().clone();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].kind, "regel");
        assert_eq!(got[1].kind, "faehigkeit");
        assert_eq!(got[0].report, path);
        assert!(got[0].why.as_deref().unwrap().contains("09:05"));
        // the person decides in the conversation as before, the line is found and rewritten
        let id = got[1].id.clone();
        let (r, _) = apply(
            &mut d,
            DreamOp::Reject(ProposalIdArgs { id: id.clone() }),
            &main_ctx(),
        );
        r.unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("---\ntype: note"), "front matter kept");
        assert!(
            text.contains(&format!("id={id} kind=capability rejected=")),
            "{text}"
        );
        d.finished("turn-dream", Some(0.2), None);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("Kosten: 0.20 $")
        );
    }

    #[test]
    fn report_only_in_a_dream() {
        let dir = fixture();
        let mut d = Dream::new(dir.path(), TZ);
        let (r, _) = apply(
            &mut d,
            DreamOp::Report(report_args()),
            &OpContext::default(),
        );
        assert_eq!(r.unwrap_err(), NOT_DREAMING);
        let mut d = dreaming(dir.path());
        let (r, _) = apply(&mut d, DreamOp::Report(report_args()), &main_ctx());
        assert_eq!(r.unwrap_err(), NOT_DREAMING);
        assert!(!dir.path().join(DREAMS_DIR).exists());
        // a dream without a report leaves the span open
        d.finished("turn-dream", Some(0.1), None);
        assert_eq!(
            read_state(dir.path()),
            DreamState {
                dream_turns: vec!["turn-dream".into()],
                ..Default::default()
            }
        );
        assert!(d.prepare(None, false).is_ok());
    }

    #[test]
    fn a_look_back_moves_no_marker_and_tells_nothing() {
        let dir = fixture();
        let mut d = Dream::new(dir.path(), TZ);
        let prepared = d.prepare(Some("2026-12-02"), false).unwrap();
        d.started("turn-look".into(), &prepared);
        let (r, notices) = apply(&mut d, DreamOp::Report(report_args()), &dream_ctx());
        r.unwrap();
        assert!(notices.queued.is_empty(), "no morning notice");
        d.finished("turn-look", Some(0.2), None);
        let state = read_state(dir.path());
        assert_eq!(state.last_until_ms, None, "the night still sees the day");
        assert_eq!(state.dream_turns, ["turn-look"]);
        assert!(d.prepare(None, false).is_ok());
    }

    #[test]
    fn notices_are_no_turns_and_a_dreams_own_actions_no_input() {
        let dir = tempfile::tempdir().unwrap();
        let conv = dir.path().join(store::CONVERSATION_FILE);
        let notice = json!({
            "ts_ms": ms(2026, 12, 2, 9, 0), "kind": "notice", "role": "assistant",
            "text": "Denk an deine Tabletten.", "via": "spoken"
        });
        write_lines(&conv, &[notice.to_string()]);
        let input = collect_input(dir.path(), 0, ms(2026, 12, 3, 0, 0), TZ);
        assert_eq!(input.turns, 0, "a reminder alone is nothing to dream about");
        write_lines(
            &conv,
            &[
                notice.to_string(),
                turn(ms(2026, 12, 2, 9, 5), "t1", "Danke", "Gern.").to_string(),
            ],
        );
        write_lines(
            &dir.path().join(store::ACTION_LOG_FILE),
            &[
                serde_json::to_string(&action(
                    ms(2026, 12, 2, 9, 6),
                    "t1",
                    "permission",
                    "Read",
                    "allow",
                ))
                .unwrap(),
                serde_json::to_string(&action(
                    ms(2026, 12, 2, 9, 7),
                    "dream-1",
                    "mcp",
                    "mcp__archentic__memory_forget",
                    "allow",
                ))
                .unwrap(),
            ],
        );
        write_state(
            dir.path(),
            &DreamState {
                dream_turns: vec!["dream-1".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let input = collect_input(dir.path(), 0, ms(2026, 12, 3, 0, 0), TZ);
        assert_eq!(input.turns, 1);
        assert!(
            input
                .conversation
                .contains("Archy (von sich aus): Denk an deine Tabletten.")
        );
        assert_eq!(input.actions, 1, "{}", input.action_log);
        assert!(!input.action_log.contains("memory_forget"));
    }

    #[test]
    fn a_background_run_decides_no_proposal() {
        let dir = fixture();
        let mut d = Dream::new(dir.path(), TZ);
        let ctx = OpContext {
            lane: Some(Lane::Background),
            ..Default::default()
        };
        let (r, _) = apply(
            &mut d,
            DreamOp::Accept(ProposalIdArgs {
                id: "d20261202-1".into(),
            }),
            &ctx,
        );
        assert_eq!(r.unwrap_err(), ONLY_IN_CONVERSATION);
    }

    #[test]
    fn second_report_same_day_numbers_on_and_rewrite_keeps_ids() {
        let dir = fixture();
        let today = clock::now_in(TZ).date_naive();
        let compact = today.format("%Y%m%d");
        let mut d = dreaming(dir.path());
        let (r, _) = apply(&mut d, DreamOp::Report(report_args()), &dream_ctx());
        r.unwrap();
        // the same run again: same file, same ids, no second notice
        let (r, notices) = apply(&mut d, DreamOp::Report(report_args()), &dream_ctx());
        assert!(r.unwrap().contains(&format!("d{compact}-1")));
        assert!(notices.queued.is_empty());
        d.finished("turn-dream", Some(0.2), Some("abgebrochen"));
        let first = dir.path().join(DREAMS_DIR).join(format!("{today}.md"));
        assert!(
            fs::read_to_string(&first)
                .unwrap()
                .contains("Kosten: 0.20 $ (abgebrochen)")
        );
        // a second dream that day
        let mut d = Dream::new(dir.path(), TZ);
        let p = d.prepare(None, true).unwrap();
        d.started("t-2".into(), &p);
        let (r, _) = apply(
            &mut d,
            DreamOp::Report(report_args()),
            &OpContext::default(),
        );
        assert!(r.unwrap().contains(&format!("d{compact}-3, d{compact}-4")));
        assert!(
            dir.path()
                .join(DREAMS_DIR)
                .join(format!("{today}-2.md"))
                .exists()
        );
        assert_eq!(all_proposals(dir.path()).len(), 4);
    }

    #[test]
    fn accept_lesson_and_capability_reject_and_twice() {
        let dir = fixture();
        let today = clock::now_in(TZ).date_naive();
        let c = today.format("%Y%m%d");
        let mut d = dreaming(dir.path());
        apply(&mut d, DreamOp::Report(report_args()), &dream_ctx())
            .0
            .unwrap();
        d.finished("turn-dream", Some(0.3), None);

        // the dream lane may not decide
        let (r, _) = apply(
            &mut d,
            DreamOp::Accept(ProposalIdArgs {
                id: format!("d{c}-1"),
            }),
            &dream_ctx(),
        );
        assert_eq!(r.unwrap_err(), ONLY_THE_PERSON_DECIDES);

        let (r, _) = apply(
            &mut d,
            DreamOp::Proposals(ProposalsArgs::default()),
            &main_ctx(),
        );
        let list = r.unwrap();
        assert!(list.contains(&format!("- d{c}-1 (Lehre, offen")), "{list}");
        assert!(
            list.contains(&format!("- d{c}-2 (Fähigkeit, offen")),
            "{list}"
        );

        // lesson → lessons.md, numbered on
        let (r, _) = apply(
            &mut d,
            DreamOp::Accept(ProposalIdArgs {
                id: format!("d{c}-1"),
            }),
            &main_ctx(),
        );
        assert!(r.unwrap().starts_with("Lehre l2 steht jetzt in lessons.md"));
        let lessons = fs::read_to_string(dir.path().join(LESSONS_FILE)).unwrap();
        assert!(lessons.contains(&format!(
            "- Wenn nach Mitternacht „morgen“ fällt, nachfragen, welcher Tag gemeint ist. x <!-- id=l2 since={today} source=dream proposal=d{c}-1 -->"
        )), "{lessons}");
        // twice: no
        let (r, _) = apply(
            &mut d,
            DreamOp::Accept(ProposalIdArgs {
                id: format!("d{c}-1"),
            }),
            &main_ctx(),
        );
        assert!(r.unwrap_err().contains("schon bestätigt"));

        // capability → a new request r3 (r1, r2 exist), not in the background
        let (r, _) = apply(
            &mut d,
            DreamOp::Accept(ProposalIdArgs {
                id: format!("d{c}-2"),
            }),
            &OpContext::default(),
        );
        assert!(
            r.unwrap()
                .contains("Anliegen r3 „Neue Fähigkeit: Den Wochenplan")
        );
        let req = fs::read_to_string(dir.path().join(REQUESTS_DIR).join("r3.md")).unwrap();
        let head = request_head(&req).unwrap();
        assert_eq!(head["id"].as_str(), Some("r3"));
        assert_eq!(head["state"].as_str(), Some("open"));
        assert_eq!(head["background"].as_bool(), Some(false));
        assert!(
            head["title"]
                .as_str()
                .unwrap()
                .starts_with("Neue Fähigkeit: ")
        );
        assert!(head["created"].as_str().unwrap().contains('T'));
        assert!(req.contains("\n## Verlauf\n- "), "{req}");
        assert!(req.contains(&format!("Vorschlag d{c}-2")));

        // the report shows both as decided
        let path = dir.path().join(DREAMS_DIR).join(format!("{today}.md"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(&format!("kind=lesson accepted={today} lesson=l2 -->")),
            "{text}"
        );
        assert!(text.contains(&format!("kind=capability accepted={today} request=r3 -->")));
        let (r, _) = apply(
            &mut d,
            DreamOp::Proposals(ProposalsArgs::default()),
            &main_ctx(),
        );
        assert!(r.unwrap().starts_with("Keine offenen Vorschläge"));
        let (r, _) = apply(
            &mut d,
            DreamOp::Proposals(ProposalsArgs { all: true }),
            &main_ctx(),
        );
        assert!(r.unwrap().contains("bestätigt"));
    }

    #[test]
    fn reject_marks_and_writes_no_lesson() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(store::CONVERSATION_FILE),
            turn(clock::now_ms() - 1000, "t1", "Hallo", "Hi").to_string() + "\n",
        )
        .unwrap();
        let mut d = Dream::new(dir.path(), TZ);
        let p = d.prepare(None, false).unwrap();
        assert_eq!(p.input.since_ms, 0, "first dream: from the start");
        d.started("t".into(), &p);
        apply(&mut d, DreamOp::Report(report_args()), &dream_ctx())
            .0
            .unwrap();
        let id = all_proposals(dir.path())[0].id.clone();
        let (r, _) = apply(
            &mut d,
            DreamOp::Reject(ProposalIdArgs { id: id.clone() }),
            &main_ctx(),
        );
        assert_eq!(r.unwrap(), format!("Vorschlag {id} verworfen."));
        let p = &all_proposals(dir.path())[0];
        assert_eq!(p.state, ProposalState::Rejected);
        assert!(
            p.text.starts_with("Wenn nach Mitternacht"),
            "strike-through removed: {}",
            p.text
        );
        assert!(!dir.path().join(LESSONS_FILE).exists());
        let (r, _) = apply(
            &mut d,
            DreamOp::Accept(ProposalIdArgs { id: id.clone() }),
            &main_ctx(),
        );
        assert!(r.unwrap_err().contains("schon verworfen"));
        let (r, _) = apply(
            &mut d,
            DreamOp::Accept(ProposalIdArgs { id: "d1-9".into() }),
            &main_ctx(),
        );
        assert!(r.unwrap_err().starts_with("Keinen Vorschlag d1-9"));
    }

    #[test]
    fn first_dream_without_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let d = Dream::new(dir.path(), TZ);
        assert!(
            d.prepare(None, false)
                .unwrap_err()
                .message()
                .starts_with("Es gibt noch kein Gespräch")
        );
        assert!(d.prepare(None, true).is_ok());
        assert!(matches!(
            d.prepare(Some("morgen"), true),
            Err(NoDream::Invalid(_))
        ));
    }

    #[test]
    fn morning_sentences() {
        assert_eq!(morning_notice(0, 0), None);
        assert_eq!(
            morning_notice(3, 0).unwrap(),
            "Übrigens: Heute Nacht habe ich das Gedächtnis aufgeräumt."
        );
        assert_eq!(
            morning_notice(0, 1).unwrap(),
            "Übrigens: Heute Nacht habe ich über den Tag nachgedacht und habe einen Vorschlag. \
             Willst du ihn hören?"
        );
        assert!(morning_notice(1, 20).unwrap().contains("20 Vorschläge"));
    }

    #[test]
    fn request_numbers_continue() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = FileRequests::new(dir.path(), TZ);
        assert_eq!(r.open_request("A", "x", "").unwrap(), "r1");
        fs::write(
            dir.path().join(REQUESTS_DIR).join("wertstoffhof.md"),
            "+++\nid = \"r12\"\n+++\n",
        )
        .unwrap();
        assert_eq!(r.open_request("B", "y", "body").unwrap(), "r13");
    }
}
