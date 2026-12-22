//! The person's cockpit (step 8, `docs/project/contracts/step8-contract.md`, 8a and 8b): a folder of
//! Markdown files that belongs to the person and that several agents work in (`cockpit_dir` in
//! `core.toml`; in production `~/cockpit`, shared with other machines by Syncthing).
//!
//! Agent Archy **reads** it on demand ([`Cockpit::read`], [`Cockpit::search`],
//! [`Cockpit::list`], [`Cockpit::status`]; the tools `brain_read`, `brain_search`, `brain_list`,
//! `brain_status`) and **writes** it only through the functions here, which keep the cockpit's
//! conventions in code, not in a prompt:
//!
//! - every document starts with flat YAML front matter (`type`, `title`, `data_class`, `status`
//!   where the type has one), file names `YYYY-MM-DD-slug.md`, German content;
//! - a file is read again right before it is written, new text is **appended** (chronicles:
//!   newest at the bottom), and the write only happens if nobody changed the file in between
//!   ([`update_file`]); Syncthing's conflict copies (`*.sync-conflict-*`) are never read as
//!   documents, never written and never deleted;
//! - journal entries are `## HH:MM — Thema (Archy)` with a line `- **Lagebild:** …`
//!   ([`Cockpit::journal_append`]), so `tools/mgmt check` of the cockpit accepts them;
//! - new documents come from the cockpit's own `templates/` (with a built-in fallback).
//!
//! **Data classes** (`data_class: public | internal | confidential | pii`): what a run may see is
//! decided by the guardian ([`crate::guardian::max_data_class`]), not by the prompt: `pii` only
//! in the conversation (lane `main`) and in a dream without web, never in the background and
//! never together with the web. A document without a data class counts as `confidential`, one
//! with an unknown value as `pii`. Pictures of `inbox/` count as `confidential` too, or as the
//! brief they belong to if that is higher ([`picture`]).
//!
//! **Protected paths** ([`PROTECTED`]: the contract, the profile, skills, tools, Claude Code's
//! settings, templates, personas): changed only in the conversation with the person. The
//! guardian asks before the model's `Write`/`Edit`/`Bash` changes one in lane `main`
//! ([`Cockpit::protected_paths`]); background and dream runs change nothing in the cockpit with
//! file tools at all (the lane floor), only through the two unattended tools
//! (`brain_journal_append`, `brain_file`).

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

use chrono::{DateTime, NaiveDate};
use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::{
    brain::{self, COCKPIT_NOTES_DIR},
    clock,
    ownfiles::{Fingerprint, Revision, write_atomic},
};

pub mod picture;

/// Paths of the cockpit that only change in the conversation with the person (relative to the
/// cockpit; folders without a trailing slash).
pub const PROTECTED: [&str; 8] = [
    "AGENTS.md",
    "USER.md",
    "skills",
    "tools",
    ".claude",
    ".mcp.json",
    "templates",
    "personas",
];

/// How Archy signs her journal entries (`## HH:MM — Thema (Archy)`).
pub const AGENT: &str = "Archy";
/// The line `tools/mgmt check` wants in every journal section.
pub const LAGEBILD_UNCHANGED: &str = "- **Lagebild:** geprüft, unverändert";
/// `brain_read` returns at most this much of a file.
pub const MAX_READ_CHARS: usize = 40_000;
/// The `user` block (USER.md) in the context of a turn, at most.
pub const MAX_USER_CHARS: usize = 8_000;
/// A journal entry, a note or a brief written by Archy, at most.
pub const MAX_WRITE_CHARS: usize = 16_000;
/// Hits of `brain_search` by default and at most.
pub const SEARCH_DEFAULT_LIMIT: usize = 10;
pub const SEARCH_MAX_LIMIT: usize = 30;
/// `tools/mgmt search` gets this long.
const MGMT_TIMEOUT: Duration = Duration::from_secs(20);
/// Folders that are no documents (as in the cockpit's own index), relative to the root.
const SKIP_DIRS: [&str; 6] = [
    "templates",
    "skills",
    "tools",
    "node_modules",
    "__pycache__",
    ".raw",
];

/// The cockpit's data classes, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DataClass {
    Public,
    Internal,
    Confidential,
    Pii,
}

impl DataClass {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().trim_matches(['"', '\'']) {
            "public" => Some(Self::Public),
            "internal" => Some(Self::Internal),
            "confidential" => Some(Self::Confidential),
            "pii" => Some(Self::Pii),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Confidential => "confidential",
            Self::Pii => "pii",
        }
    }

    /// The class of a document: its `data_class`; missing = `confidential`, unknown = `pii`
    /// (in doubt the higher one, as the cockpit's conventions say).
    pub fn of(meta: Option<&Meta>) -> Self {
        match meta.and_then(|m| m.get("data_class")) {
            None => Self::Confidential,
            Some(v) => Self::parse(v).unwrap_or(Self::Pii),
        }
    }
}

// ---- front matter ----

/// Flat YAML front matter: `key: value` lines in their order (lists stay as written, `[a, b]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub fields: Vec<(String, String)>,
}

impl Meta {
    /// A value without surrounding quotes.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim().trim_matches(['"', '\'']))
    }
}

/// Split `text` into its front matter and the body. `None` if it has none.
pub fn split_front_matter(text: &str) -> (Option<Meta>, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return (None, text);
    };
    let Some(end) = rest.find("\n---") else {
        return (None, text);
    };
    let mut meta = Meta::default();
    for line in rest[..end].lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || line.starts_with([' ', '\t']) {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            meta.fields
                .push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let after = &rest[end + 4..];
    // the rest of the closing line
    let body = after.split_once('\n').map(|(_, b)| b).unwrap_or("");
    (Some(meta), body.trim_start_matches('\n'))
}

/// Set `key: value` in the front matter of `text` (replacing the line, or adding it before the
/// closing `---`). The body stays as it is. `None` if the text has no front matter.
pub fn set_meta(text: &str, key: &str, value: &str) -> Option<String> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let head = &rest[..end];
    let mut lines: Vec<String> = head.lines().map(str::to_string).collect();
    let new = format!("{key}: {value}");
    match lines
        .iter()
        .position(|l| l.split_once(':').is_some_and(|(k, _)| k.trim() == key))
    {
        Some(i) => lines[i] = new,
        None => lines.push(new),
    }
    Some(format!("---\n{}{}", lines.join("\n"), &rest[end..]))
}

/// A value for a front matter line: one line, in double quotes when it needs them.
pub fn yaml_value(s: &str) -> String {
    let one = one_line(s).replace('"', "'");
    format!("\"{one}\"")
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A file name part as the cockpit wants it: lower case ASCII, umlauts spelled out, `-` between
/// words, at most 60 characters (like `tools/mgmt`).
pub fn slugify(text: &str) -> String {
    let s = crate::ownfiles::slug(text);
    let s: String = s.chars().take(60).collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "ohne-titel".into() } else { s }
}

/// `{{key}}` in a template replaced by the value (unknown keys stay).
fn render_template(tpl: &str, fields: &[(&str, &str)]) -> String {
    let mut out = tpl.to_string();
    for (k, v) in fields {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    out
}

// ---- writing safely ----

/// Write `path` from its current text (`None` = missing): read it, let `change` make the new
/// text, and write it (temp file + rename) only if the file is still as it was read; otherwise
/// read it again and retry (another agent or Syncthing wrote in between). Never writes a
/// conflict copy.
pub fn update_file(
    path: &Path,
    change: impl Fn(Option<&str>) -> Result<String, String>,
) -> Result<(), String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if brain::is_conflict_name(&name) {
        return Err(format!(
            "{name} is a Syncthing conflict copy: it is left for the person to merge"
        ));
    }
    let read = |p: &Path| match std::fs::read_to_string(p) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", p.display())),
    };
    for _ in 0..5 {
        let before = read(path)?;
        let new = change(before.as_deref())?;
        if read(path)? != before {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        return write_atomic(path, &new);
    }
    Err(format!(
        "{} keeps changing (another agent writes it right now); nothing written, try again later",
        path.display()
    ))
}

/// Text Archy wants to put into the cockpit: no keys or tokens (the cockpit holds no secrets).
fn check_no_secret(text: &str) -> Result<(), String> {
    if text.contains("-----BEGIN") {
        return Err("it contains a key; secrets never go into the cockpit".into());
    }
    for token in text.split(|c: char| c.is_whitespace() || "\"'`,;()[]{}<>".contains(c)) {
        if crate::memory::random_looking(token) {
            return Err(
                "it contains a long random string (a key or token); secrets never go into the \
                 cockpit, only where they are kept"
                    .into(),
            );
        }
    }
    Ok(())
}

/// A block of Markdown for a journal section: trimmed, no headings of level 1 or 2 (they would
/// start a new section; they become `###`), no `**Lagebild:**` line of its own (the section gets
/// exactly one), not too long, no secret.
fn section_body(text: &str, max: usize) -> Result<String, String> {
    let text = text.replace("\r\n", "\n");
    let text = text.trim();
    if text.is_empty() {
        return Err("the text is empty".into());
    }
    if text.chars().count() > max {
        return Err(format!(
            "the text has {} characters, at most {max}; write it shorter",
            text.chars().count()
        ));
    }
    check_no_secret(text)?;
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim_start();
        if t.contains("**Lagebild:**") {
            continue;
        }
        if let Some(rest) = t.strip_prefix('#') {
            let rest = rest.trim_start_matches('#').trim();
            out.push(format!("### {rest}"));
        } else {
            out.push(line.trim_end().to_string());
        }
    }
    Ok(out.join("\n").trim().to_string())
}

// ---- the tools' arguments ----

/// Arguments of `brain_read`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReadArgs {
    /// Path relative to the cockpit, e.g. `STATUS.md` or `projects/2026-11-10-x/PROJECT.md`; a
    /// folder lists its entries.
    pub path: String,
}

/// Arguments of `brain_search`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Words that must all occur (German; `wort*` for a prefix).
    pub query: String,
    /// Only this document type, e.g. `project`, `decision`, `contact-org`, `note`, `journal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    /// Only below this folder, e.g. `projects/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// How many hits (default 10, at most 30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// Arguments of `brain_list`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListArgs {
    /// The document type: `project`, `decision`, `brief`, `meeting`, `contact-org`,
    /// `contact-person`, `note`, `journal`, …
    pub r#type: String,
    /// Only this status, e.g. `active`, `proposed`, `open`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// Arguments of `brain_journal_append`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct JournalArgs {
    /// The topic for the heading `## HH:MM — <topic> (Archy)`, a few words.
    pub topic: String,
    /// The entry: German Markdown, short lines starting with `- ` (results, decisions, open
    /// points). The `Lagebild` line is added by the core.
    pub text: String,
}

/// Arguments of `brain_note`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct NoteArgs {
    /// A short topic; the note goes to `memory/archy/notes/<topic>.md` (appended).
    pub topic: String,
    /// The note, German Markdown.
    pub text: String,
    /// `public`, `internal` (default), `confidential` or `pii` (about a person).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_class: Option<String>,
}

/// Arguments of `brain_inbox`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct InboxArgs {
    /// Title of the brief, a few German words.
    pub title: String,
    /// What it is about, German Markdown.
    pub text: String,
    /// `public`, `internal` (default), `confidential` or `pii`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_class: Option<String>,
}

/// Arguments of `brain_file`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct FileArgs {
    /// The brief in `inbox/`, e.g. `inbox/2026-12-03-anfrage.md`.
    pub path: String,
    /// One German sentence: where its content went (added to the brief).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Arguments of `brain_user_rule`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct UserRuleArgs {
    /// The rule in the person's words, one German sentence.
    pub rule: String,
    /// The occasion: what the person said or what happened, a few words.
    pub occasion: String,
}

// ---- the cockpit ----

/// One hit of a search or a list.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Hit {
    pub path: String,
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub snippet: String,
}

/// The cockpit of a core. Cheap to share behind an `Arc`.
#[derive(Debug)]
pub struct Cockpit {
    root: PathBuf,
    timezone: String,
    user_rev: Revision,
    user_cache: Mutex<Option<(Fingerprint, Option<String>)>>,
}

impl Cockpit {
    pub fn new(root: impl Into<PathBuf>, timezone: &str) -> Self {
        Self {
            root: root.into(),
            timezone: timezone.to_string(),
            user_rev: Revision::default(),
            user_cache: Mutex::new(None),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn now(&self) -> DateTime<Tz> {
        clock::now_in(&self.timezone)
    }

    /// For `archyctl status` (step 8e): is the folder there, and when was the last write in it?
    /// Cheap: looks at today's and yesterday's journal, `STATUS.md`, `AGENTS.md` and the folder
    /// itself, no walk through the tree.
    pub fn health(&self) -> protocol::CockpitStatus {
        let today = self.now().date_naive();
        let mut candidates: Vec<PathBuf> = [today, today - chrono::Duration::days(1)]
            .into_iter()
            .map(|d| self.journal_path(d))
            .collect();
        candidates.extend(["STATUS.md", "AGENTS.md"].map(|f| self.root.join(f)));
        candidates.push(self.root.clone());
        // on equal times (coarse file system clocks) the journal wins: the last maximum counts
        let newest = candidates
            .iter()
            .rev()
            .filter_map(|p| Some((std::fs::metadata(p).ok()?.modified().ok()?, p)))
            .max_by_key(|(t, _)| *t);
        let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        protocol::CockpitStatus {
            dir: self.root.display().to_string(),
            reachable: self.root.join("AGENTS.md").is_file(),
            last_write: newest
                .map(|(t, _)| clock::rfc3339(&DateTime::<chrono::Utc>::from(t).with_timezone(&tz))),
            last_write_file: newest.map(|(_, p)| {
                let rel = p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy();
                if rel.is_empty() {
                    ".".to_string()
                } else {
                    rel.into_owned()
                }
            }),
        }
    }

    /// The protected paths as absolute paths (for the guardian).
    pub fn protected_paths(&self) -> Vec<String> {
        PROTECTED
            .iter()
            .map(|p| self.root.join(p).to_string_lossy().into_owned())
            .collect()
    }

    /// Is `rel` (relative to the cockpit) a protected path or inside one?
    pub fn is_protected(rel: &str) -> bool {
        let rel = rel.trim_start_matches("./");
        PROTECTED
            .iter()
            .any(|p| rel == *p || rel.starts_with(&format!("{p}/")))
    }

    /// A path from the model: relative to the cockpit (an absolute one inside it is fine), no
    /// `..`, nothing hidden (`.claude/`, `.index/`, `conversations/.raw/`), no conflict copy, and
    /// it may not lead out of the cockpit through a link. Returns the clean relative path and
    /// the absolute one.
    pub fn resolve(&self, path: &str) -> Result<(String, PathBuf), String> {
        let p = path.trim();
        let rel = match Path::new(p).strip_prefix(&self.root) {
            Ok(r) => r.to_string_lossy().into_owned(),
            Err(_) if p.starts_with('/') || p.starts_with('~') => {
                return Err(format!(
                    "{p} is not in the cockpit ({}); give a path relative to it",
                    self.root.display()
                ));
            }
            Err(_) => p.to_string(),
        };
        let mut parts = Vec::new();
        for c in rel.split('/') {
            match c {
                "" | "." => {}
                ".." => return Err(format!("{p}: `..` is not allowed")),
                c if c.starts_with('.') => {
                    return Err(format!(
                        "{p}: hidden files and folders of the cockpit are not read here"
                    ));
                }
                c if brain::is_conflict_name(c) => {
                    return Err(format!(
                        "{p} is a Syncthing conflict copy; the person merges it by hand"
                    ));
                }
                c => parts.push(c),
            }
        }
        let rel = parts.join("/");
        let abs = self.root.join(&rel);
        if let (Ok(real), Ok(root)) = (abs.canonicalize(), self.root.canonicalize())
            && !real.starts_with(&root)
        {
            return Err(format!("{p} leads out of the cockpit"));
        }
        Ok((rel, abs))
    }

    /// The class of a file (reads its front matter).
    pub fn class_of(path: &Path) -> DataClass {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        DataClass::of(split_front_matter(&text).0.as_ref())
    }

    fn not_allowed(rel: &str, class: DataClass, max: DataClass) -> String {
        format!(
            "{rel} has data_class {}; this run may see up to {} (the guardian's rule: pii only \
             in the conversation with the person, never together with the web). Not read.",
            class.as_str(),
            max.as_str()
        )
    }

    // ---- reading ----

    /// `brain_read`: a file (Markdown or text, at most [`MAX_READ_CHARS`]) or a folder's
    /// entries. `max`: the highest class this run may see.
    pub fn read(&self, path: &str, max: DataClass) -> Result<String, String> {
        let (rel, abs) = self.resolve(path)?;
        if abs.is_dir() {
            let mut names: Vec<String> = std::fs::read_dir(&abs)
                .map_err(|e| format!("cannot read {rel}: {e}"))?
                .flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with('.') || brain::is_conflict_name(&n) {
                        return None;
                    }
                    Some(if e.path().is_dir() {
                        format!("{n}/")
                    } else {
                        n
                    })
                })
                .collect();
            names.sort();
            let shown = if rel.is_empty() { "." } else { rel.as_str() };
            return Ok(format!(
                "Folder {shown} of the cockpit:\n{}",
                names
                    .iter()
                    .map(|n| format!("- {n}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        if !abs.is_file() {
            return Err(format!(
                "{rel} does not exist in the cockpit (brain_search or brain_list find files)"
            ));
        }
        if !matches!(abs.extension().and_then(|e| e.to_str()), Some("md" | "txt")) {
            return Err(format!("{rel}: only Markdown and text files are read here"));
        }
        let text = std::fs::read_to_string(&abs).map_err(|e| format!("cannot read {rel}: {e}"))?;
        let (meta, _) = split_front_matter(&text);
        let class = DataClass::of(meta.as_ref());
        if class > max {
            return Err(Self::not_allowed(&rel, class, max));
        }
        let chars = text.chars().count();
        let body: String = text.chars().take(MAX_READ_CHARS).collect();
        let mut out = format!("{rel} (data_class {})\n\n{body}", class.as_str());
        if chars > MAX_READ_CHARS {
            let _ = write!(
                out,
                "\n\n(gekürzt: {} von {chars} Zeichen gezeigt)",
                MAX_READ_CHARS
            );
        }
        Ok(out)
    }

    /// Every document of the cockpit (Markdown and text, not hidden, not in [`SKIP_DIRS`], no
    /// conflict copy), relative paths, sorted.
    pub(crate) fn documents(&self) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || brain::is_conflict_name(&name) {
                    continue;
                }
                let p = e.path();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy();
                    if dir == root && SKIP_DIRS.contains(&name.as_str()) {
                        continue;
                    }
                    if SKIP_DIRS[3..].contains(&name.as_str()) || rel.ends_with("/.raw") {
                        continue;
                    }
                    walk(root, &p, out);
                } else if ft.is_file()
                    && matches!(p.extension().and_then(|x| x.to_str()), Some("md" | "txt"))
                {
                    out.push(p.strip_prefix(root).unwrap_or(&p).to_string_lossy().into());
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &self.root, &mut out);
        out.sort();
        out
    }

    /// The type of a document: its `type`, else from its folder (like `tools/mgmt`).
    fn type_of(rel: &str, meta: Option<&Meta>) -> String {
        if let Some(t) = meta.and_then(|m| m.get("type")).filter(|t| !t.is_empty()) {
            return t.to_string();
        }
        let dirs = [
            ("projects/", "project"),
            ("decisions/", "decision"),
            ("meetings/", "meeting"),
            ("contacts/organizations/", "contact-org"),
            ("contacts/people/", "contact-person"),
            ("knowledge/", "note"),
            ("inbox/", "brief"),
            ("journal/", "journal"),
            ("conversations/", "conversation"),
            ("company/", "company"),
            ("documents/", "document"),
        ];
        dirs.iter()
            .find(|(d, _)| rel.starts_with(d))
            .map(|(_, t)| t.to_string())
            .unwrap_or_else(|| "doc".into())
    }

    /// `brain_search`: through the cockpit's own `tools/mgmt search --json` when it is there,
    /// else a simple search of its own. Hits above `max` are left out (and counted).
    pub fn search(&self, args: &SearchArgs, max: DataClass) -> Result<String, String> {
        let query = one_line(&args.query);
        if query.is_empty() {
            return Err("give words to search for (query)".into());
        }
        let limit = args
            .limit
            .unwrap_or(SEARCH_DEFAULT_LIMIT)
            .clamp(1, SEARCH_MAX_LIMIT);
        let mut how = "tools/mgmt search";
        let hits = match self.mgmt_search(&query, args, limit * 2) {
            Some(Ok(h)) => h,
            Some(Err(e)) => {
                warn!("tools/mgmt search failed, own search instead: {e}");
                how = "eigene Suche (tools/mgmt ging nicht)";
                self.own_search(&query, args, limit * 2)
            }
            None => {
                how = "eigene Suche";
                self.own_search(&query, args, limit * 2)
            }
        };
        // step 8d: the text of a brief in inbox/ (mail, downloads, …) is foreign. A search that
        // does not name such a folder in `path` shows those hits without their snippet (the run
        // stays untainted); `brain_read` of the brief, or a search with `path: inbox/`, reads it
        // and taints the run
        let foreign_asked = args
            .path
            .as_deref()
            .is_some_and(|p| crate::taint::is_foreign_path(p, None, ""));
        let mut shown = Vec::new();
        let mut hidden = 0;
        let mut quiet = 0;
        for h in hits {
            let Ok((rel, abs)) = self.resolve(&h.path) else {
                continue;
            };
            if Self::class_of(&abs) > max {
                hidden += 1;
                continue;
            }
            if shown.len() < limit {
                let snippet = if !foreign_asked && crate::taint::is_foreign_path(&rel, None, "") {
                    quiet += 1;
                    String::new()
                } else {
                    h.snippet
                };
                shown.push(Hit {
                    path: rel,
                    snippet,
                    ..h
                });
            }
        }
        let mut out = String::new();
        if shown.is_empty() {
            let _ = write!(out, "No hits for „{query}“ in the cockpit ({how}).");
        } else {
            let _ = writeln!(out, "Hits for „{query}“ in the cockpit ({how}):");
            for h in &shown {
                let badge: Vec<&str> = [h.r#type.as_str(), h.status.as_str(), h.date.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect();
                let _ = writeln!(out, "- {} — {} [{}]", h.path, h.title, badge.join(" · "));
                let snip = one_line(&h.snippet);
                if !snip.is_empty() {
                    let _ = writeln!(out, "  {snip}");
                }
            }
        }
        if quiet > 0 {
            let _ = write!(
                out,
                "\n({quiet} hits are briefs from outside (inbox/ and the like): shown without their \
                 text; their content is foreign text, read it with brain_read only if needed.)"
            );
        }
        if hidden > 0 {
            let _ = write!(
                out,
                "\n({hidden} more hits have data_class above {}: only in the conversation with \
                 the person.)",
                max.as_str()
            );
        }
        Ok(out.trim_end().to_string())
    }

    /// `tools/mgmt search --json`; `None` when the cockpit has no `tools/mgmt.py`.
    fn mgmt_search(
        &self,
        query: &str,
        args: &SearchArgs,
        limit: usize,
    ) -> Option<Result<Vec<Hit>, String>> {
        let script = self.root.join("tools").join("mgmt.py");
        if !script.is_file() {
            return None;
        }
        let mut cmd = Command::new("python3");
        cmd.arg(&script)
            .arg("search")
            .arg(query)
            .arg("--json")
            .arg("--limit")
            .arg(limit.to_string());
        if let Some(t) = args.r#type.as_deref().filter(|t| !t.trim().is_empty()) {
            cmd.arg("--type").arg(t.trim());
        }
        if let Some(p) = args.path.as_deref().filter(|p| !p.trim().is_empty()) {
            cmd.arg("--path").arg(p.trim());
        }
        cmd.current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Some(run_with_timeout(cmd, MGMT_TIMEOUT).and_then(|stdout| {
            // a fallback search prints a line before the JSON
            let start = stdout
                .find("\n[")
                .map(|i| i + 1)
                .or_else(|| stdout.starts_with('[').then_some(0))
                .ok_or_else(|| "no JSON in the output".to_string())?;
            serde_json::from_str::<Vec<Hit>>(&stdout[start..]).map_err(|e| e.to_string())
        }))
    }

    /// A simple search of its own: every word (lower case, umlauts folded, `wort*` as prefix)
    /// must occur in the title or the text; the title counts most.
    fn own_search(&self, query: &str, args: &SearchArgs, limit: usize) -> Vec<Hit> {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|w| fold(w.trim_end_matches('*')))
            .filter(|w| w.chars().count() >= 2)
            .collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let want_type = args
            .r#type
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty());
        let want_path = args
            .path
            .as_deref()
            .map(|p| p.trim().trim_start_matches("./"))
            .filter(|p| !p.is_empty());
        let mut scored = Vec::new();
        for rel in self.documents() {
            if want_path.is_some_and(|p| !rel.starts_with(p.trim_end_matches('/'))) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(self.root.join(&rel)) else {
                continue;
            };
            let (meta, body) = split_front_matter(&text);
            let dtype = Self::type_of(&rel, meta.as_ref());
            if want_type.is_some_and(|t| t != dtype) {
                continue;
            }
            let title = meta
                .as_ref()
                .and_then(|m| m.get("title"))
                .map(str::to_string)
                .unwrap_or_else(|| rel.clone());
            let ftitle = fold(&title);
            let fbody = fold(body);
            if !terms
                .iter()
                .all(|t| ftitle.contains(t.as_str()) || fbody.contains(t.as_str()))
            {
                continue;
            }
            let score: usize = terms
                .iter()
                .map(|t| ftitle.matches(t.as_str()).count() * 8 + fbody.matches(t.as_str()).count())
                .sum();
            let snippet = snippet(body, &terms[0]);
            scored.push((
                score,
                Hit {
                    path: rel.clone(),
                    r#type: dtype,
                    title,
                    status: meta
                        .as_ref()
                        .and_then(|m| m.get("status"))
                        .unwrap_or_default()
                        .to_string(),
                    date: meta
                        .as_ref()
                        .and_then(|m| m.get("date"))
                        .unwrap_or_default()
                        .to_string(),
                    snippet,
                },
            ));
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.path.cmp(&b.1.path)));
        scored.into_iter().take(limit).map(|(_, h)| h).collect()
    }

    /// `brain_list`: documents of a type (and status), newest first; those above `max` only
    /// counted.
    pub fn list(&self, args: &ListArgs, max: DataClass) -> Result<String, String> {
        let want = args.r#type.trim();
        if want.is_empty() {
            return Err("give the type (project, decision, brief, meeting, note, …)".into());
        }
        let status = args
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut rows = Vec::new();
        let mut hidden = 0;
        for rel in self.documents() {
            let Ok(text) = std::fs::read_to_string(self.root.join(&rel)) else {
                continue;
            };
            let (meta, _) = split_front_matter(&text);
            if Self::type_of(&rel, meta.as_ref()) != want {
                continue;
            }
            let get = |k: &str| {
                meta.as_ref()
                    .and_then(|m| m.get(k))
                    .unwrap_or_default()
                    .to_string()
            };
            if status.is_some_and(|s| get("status") != s) {
                continue;
            }
            if DataClass::of(meta.as_ref()) > max {
                hidden += 1;
                continue;
            }
            let title = Some(get("title"))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| rel.clone());
            rows.push((get("date"), rel, get("status"), title));
        }
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut out = String::new();
        if rows.is_empty() {
            let _ = write!(
                out,
                "No documents of type {want}{} in the cockpit.",
                status
                    .map(|s| format!(" with status {s}"))
                    .unwrap_or_default()
            );
        } else {
            for (date, rel, status, title) in &rows {
                let st = if status.is_empty() { "-" } else { status };
                let _ = writeln!(out, "- {st} {date} {title} ({rel})");
            }
        }
        if hidden > 0 {
            let _ = write!(
                out,
                "\n({hidden} more have data_class above {}: only in the conversation.)",
                max.as_str()
            );
        }
        Ok(out.trim_end().to_string())
    }

    /// The newest journal entry (a `## …` section): with `archy_only` the newest one Archy
    /// wrote. Returns the file and the section's text.
    pub fn newest_journal_entry(&self, archy_only: bool) -> Option<(PathBuf, String)> {
        let mut files = Vec::new();
        collect_journal_files(&self.root.join("journal"), &mut files);
        files.sort();
        files.into_iter().rev().find_map(|f| {
            let text = std::fs::read_to_string(&f).ok()?;
            let entry = last_section(&text, archy_only)?;
            Some((f, entry))
        })
    }

    /// `brain_status`: the curated status (`STATUS.md`), the newest journal entry and the open
    /// briefs in `inbox/` (titles), each only if `max` allows it.
    pub fn status(&self, max: DataClass) -> Result<String, String> {
        let mut out = String::new();
        let status = self.root.join("STATUS.md");
        match std::fs::read_to_string(&status) {
            Ok(text) => {
                let (meta, body) = split_front_matter(&text);
                let class = DataClass::of(meta.as_ref());
                if class > max {
                    let _ = writeln!(out, "{}\n", Self::not_allowed("STATUS.md", class, max));
                } else {
                    let date = meta
                        .as_ref()
                        .and_then(|m| m.get("date"))
                        .map(|d| format!(", Stand {d}"))
                        .unwrap_or_default();
                    let _ = writeln!(out, "# STATUS.md (Lagebild{date})\n\n{}\n", body.trim());
                }
            }
            Err(_) => out.push_str("(Kein STATUS.md im Cockpit.)\n\n"),
        }
        match self.newest_journal_entry(false) {
            Some((file, entry)) => {
                let rel = file
                    .strip_prefix(&self.root)
                    .unwrap_or(&file)
                    .display()
                    .to_string();
                let class = Self::class_of(&file);
                if class > max {
                    let _ = writeln!(out, "{}\n", Self::not_allowed(&rel, class, max));
                } else {
                    let _ = writeln!(out, "# Neuester Journal-Eintrag ({rel})\n\n{}\n", entry);
                }
            }
            None => out.push_str("(Noch kein Journal-Eintrag.)\n\n"),
        }
        let mut briefs = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.root.join("inbox")) {
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if !p.is_file() || !name.ends_with(".md") || brain::is_conflict_name(&name) {
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                let (meta, _) = split_front_matter(&text);
                if meta.as_ref().and_then(|m| m.get("status")) != Some("open") {
                    continue;
                }
                let title = if DataClass::of(meta.as_ref()) > max {
                    "(Titel nur im Gespräch)".to_string()
                } else {
                    meta.as_ref()
                        .and_then(|m| m.get("title"))
                        .unwrap_or(&name)
                        .to_string()
                };
                briefs.push(format!("- {title} (inbox/{name})"));
            }
        }
        briefs.sort();
        if briefs.is_empty() {
            out.push_str("# Material im Ordner inbox/ des Cockpits\n\nNichts offen.");
        } else {
            let _ = write!(
                out,
                "# Material im Ordner inbox/ des Cockpits (offen, nicht die Aufgaben-Inbox)\n\n{}",
                briefs.join("\n")
            );
        }
        Ok(out.trim_end().to_string())
    }

    /// The person's profile (`USER.md`, front matter left out, at most [`MAX_USER_CHARS`]) for
    /// the `user` block of a conversation turn, with a revision that changes with the file.
    pub fn user_context(&self) -> (Option<String>, u64) {
        let path = self.root.join("USER.md");
        let fp = Fingerprint::of([path.clone()]);
        let (rev, _) = self.user_rev.observe(fp.clone());
        let mut cache = self.user_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((old, text)) = cache.as_ref()
            && *old == fp
        {
            return (text.clone(), rev);
        }
        let text = std::fs::read_to_string(&path).ok().and_then(|t| {
            let (_, body) = split_front_matter(&t);
            let body = body.trim();
            if body.is_empty() {
                return None;
            }
            let chars = body.chars().count();
            let mut s: String = body.chars().take(MAX_USER_CHARS).collect();
            if chars > MAX_USER_CHARS {
                s.push_str("\n(gekürzt: der Rest steht in USER.md)");
            }
            Some(s)
        });
        *cache = Some((fp, text.clone()));
        (text, rev)
    }

    // ---- writing ----

    /// The journal file of a day: `journal/YYYY/YYYY-MM-DD.md`.
    pub fn journal_path(&self, day: NaiveDate) -> PathBuf {
        self.root
            .join("journal")
            .join(day.format("%Y").to_string())
            .join(format!("{}.md", day.format("%Y-%m-%d")))
    }

    /// A new document from the cockpit's `templates/<name>.md` (or `fallback`).
    fn render_new(&self, name: &str, fallback: &str, fields: &[(&str, &str)]) -> String {
        let tpl = std::fs::read_to_string(self.root.join("templates").join(format!("{name}.md")))
            .ok()
            .filter(|t| t.starts_with("---\n"))
            .unwrap_or_else(|| fallback.to_string());
        render_template(&tpl, fields)
    }

    /// `brain_journal_append`: a section `## HH:MM — <topic> (Archy)` with the text and the
    /// line `- **Lagebild:** geprüft, unverändert`, appended to today's journal file (made from
    /// the template if it is missing). Returns the file and the heading.
    pub fn journal_append(&self, topic: &str, text: &str) -> Result<(PathBuf, String), String> {
        self.journal_append_at(topic, text, self.now())
    }

    pub fn journal_append_at(
        &self,
        topic: &str,
        text: &str,
        now: DateTime<Tz>,
    ) -> Result<(PathBuf, String), String> {
        let topic = one_line(&topic.replace('#', ""));
        if topic.is_empty() {
            return Err("give a topic for the heading (a few words)".into());
        }
        if topic.chars().count() > 100 {
            return Err("the topic is longer than 100 characters; a few words".into());
        }
        let body = section_body(text, MAX_WRITE_CHARS)?;
        let day = now.date_naive();
        let date = day.format("%Y-%m-%d").to_string();
        let heading = format!("## {} — {topic} ({AGENT})", now.format("%H:%M"));
        let path = self.journal_path(day);
        let title = format!("Journal {date}");
        let new_file = self.render_new(
            "journal",
            "---\ntype: journal\ntitle: \"Journal {{date}}\"\ndate: {{date}}\n\
             data_class: confidential\n---\n\n# Journal {{date}}\n",
            &[("date", &date), ("title", &title)],
        );
        let section = format!("{heading}\n\n{body}\n{LAGEBILD_UNCHANGED}\n");
        update_file(&path, |current| {
            let mut t = current
                .map(str::to_string)
                .unwrap_or_else(|| new_file.clone());
            while t.ends_with("\n\n") {
                t.pop();
            }
            if !t.ends_with('\n') {
                t.push('\n');
            }
            t.push('\n');
            t.push_str(&section);
            Ok(t)
        })?;
        info!(path = %path.display(), heading, "journal entry appended");
        Ok((path, heading))
    }

    /// The last section Archy wrote in this journal file (for the handover: the file as it is
    /// on disk now, with the person's corrections).
    pub fn archy_entry_in(&self, file: &Path) -> Option<String> {
        last_section(&std::fs::read_to_string(file).ok()?, true)
    }

    /// `brain_note`: a working note of Archy's, `memory/archy/notes/<topic>.md` (front matter
    /// `type: note`, `status: draft`), a dated section appended. Returns the path.
    pub fn note(&self, args: &NoteArgs) -> Result<PathBuf, String> {
        self.note_at(args, self.now())
    }

    pub fn note_at(&self, args: &NoteArgs, now: DateTime<Tz>) -> Result<PathBuf, String> {
        let topic = one_line(&args.topic);
        if topic.is_empty() {
            return Err("give a short topic".into());
        }
        let class = parse_class(args.data_class.as_deref(), DataClass::Internal)?;
        let body = section_body(&args.text, MAX_WRITE_CHARS)?;
        let path = self
            .root
            .join(COCKPIT_NOTES_DIR)
            .join(format!("{}.md", slugify(&topic)));
        let date = now.format("%Y-%m-%d").to_string();
        let title = format!("Archys Notiz: {topic}");
        let head = format!(
            "---\ntype: note\ntitle: {}\nstatus: draft\ndate: {date}\ntags: [archy, \
             arbeitsnotiz]\ndata_class: {}\n---\n\n# {title}\n\nArbeitsnotiz von Agent Archy: \
             ein Hinweis, keine geprüfte Tatsache. Neueste Einträge unten.\n",
            yaml_value(&title),
            class.as_str()
        );
        let section = format!("## {}\n\n{body}\n", now.format("%d.%m.%Y %H:%M"));
        update_file(&path, |current| {
            let mut t = match current {
                Some(c) => {
                    // a stricter class given now is kept
                    let (meta, _) = split_front_matter(c);
                    let old = DataClass::of(meta.as_ref());
                    if class > old {
                        set_meta(c, "data_class", class.as_str()).unwrap_or_else(|| c.to_string())
                    } else {
                        c.to_string()
                    }
                }
                None => head.clone(),
            };
            if !t.ends_with('\n') {
                t.push('\n');
            }
            t.push('\n');
            t.push_str(&section);
            Ok(t)
        })?;
        Ok(path)
    }

    /// `brain_inbox`: a new brief `inbox/YYYY-MM-DD-<slug>.md` from the template, `from: archy`.
    pub fn inbox(&self, args: &InboxArgs) -> Result<PathBuf, String> {
        self.inbox_at(args, self.now())
    }

    pub fn inbox_at(&self, args: &InboxArgs, now: DateTime<Tz>) -> Result<PathBuf, String> {
        let title = one_line(&args.title);
        if title.is_empty() {
            return Err("give a title".into());
        }
        let class = parse_class(args.data_class.as_deref(), DataClass::Internal)?;
        let body = section_body(&args.text, MAX_WRITE_CHARS)?;
        let date = now.format("%Y-%m-%d").to_string();
        let slug = slugify(&title);
        let dir = self.root.join("inbox");
        let mut path = dir.join(format!("{date}-{slug}.md"));
        let mut n = 2;
        while path.exists() {
            path = dir.join(format!("{date}-{slug}-{n}.md"));
            n += 1;
        }
        let quoted = title.replace('"', "'");
        let text = self.render_new(
            "brief",
            "---\ntype: brief\ntitle: \"{{title}}\"\nstatus: open\ndate: {{date}}\nfrom: archy\n\
             tags: []\ndata_class: internal\n---\n\n# {{title}}\n",
            &[("title", &quoted), ("date", &date)],
        );
        let mut text = set_meta(&text, "from", "archy").unwrap_or(text);
        text = set_meta(&text, "data_class", class.as_str()).unwrap_or(text);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        let _ = write!(
            text,
            "\n## Inhalt (Archy, {})\n\n{body}\n",
            now.format("%d.%m.%Y")
        );
        update_file(&path, |current| match current {
            Some(_) => Err(format!("{} exists already", path.display())),
            None => Ok(text.clone()),
        })?;
        Ok(path)
    }

    /// `brain_file` (also the Mappe's `cockpit.move`): a brief of `inbox/` is filed: `status:
    /// done`, an optional line where its content went, moved to `inbox/archive/`; its relative
    /// links and the links of other documents to it follow the move. Returns the new path, the
    /// documents whose links were updated, and the documents whose links to it were left as
    /// they are because they are protected (`AGENTS.md`, `USER.md`, `skills/`, …) or cards:
    /// those change only with the person.
    pub fn file_from_inbox(&self, path: &str, note: Option<&str>) -> Result<Filed, String> {
        self.file_from_inbox_at(path, note, self.now())
    }

    pub fn file_from_inbox_at(
        &self,
        path: &str,
        note: Option<&str>,
        now: DateTime<Tz>,
    ) -> Result<Filed, String> {
        let (rel, abs) = self.resolve(path)?;
        let Some(name) = rel.strip_prefix("inbox/").filter(|n| !n.contains('/')) else {
            return Err(format!(
                "{rel}: only a brief directly in inbox/ can be filed (inbox/<name>.md)"
            ));
        };
        if !name.ends_with(".md") || !abs.is_file() {
            return Err(format!("{rel} is no brief in inbox/"));
        }
        let target = self.root.join("inbox").join("archive").join(name);
        if target.exists() {
            return Err(format!(
                "inbox/archive/{name} exists already; nothing moved"
            ));
        }
        let note = note.map(one_line).filter(|n| !n.is_empty());
        if let Some(n) = &note {
            check_no_secret(n)?;
        }
        let text = std::fs::read_to_string(&abs).map_err(|e| format!("cannot read {rel}: {e}"))?;
        let new_rel = format!("inbox/archive/{name}");
        let mut new = set_meta(&text, "status", "done")
            .ok_or_else(|| format!("{rel} has no front matter; filing it is for the person"))?;
        // its own relative links are one folder deeper now
        new = rewrite_links(&new, "inbox", "inbox/archive", &rel, &new_rel);
        if let Some(n) = &note {
            if !new.ends_with('\n') {
                new.push('\n');
            }
            let _ = write!(
                new,
                "\n- **{}** Abgelegt von Agent Archy: {n}\n",
                now.format("%d.%m.%Y")
            );
        }
        // the archive copy first, then the brief goes (it is the same file, moved)
        update_file(&target, |current| match current {
            Some(_) => Err(format!("inbox/archive/{name} exists already")),
            None => Ok(new.clone()),
        })?;
        if std::fs::read_to_string(&abs).ok().as_deref() != Some(text.as_str()) {
            // someone changed the brief meanwhile: keep both, the person merges
            return Err(format!(
                "{rel} changed while it was filed; the filed copy is in inbox/archive/{name}, \
                 the brief stays in inbox/ (please merge)"
            ));
        }
        std::fs::remove_file(&abs).map_err(|e| format!("cannot remove {rel}: {e}"))?;
        // links of other documents to the brief follow it (only the link target changes, so
        // `tools/mgmt check` finds no link into the void); the conversations and the agents'
        // own memory are never edited
        let mut relinked = Vec::new();
        let mut left = Vec::new();
        for doc in self.documents() {
            if doc.starts_with("conversations/") || doc.starts_with("memory/") {
                continue;
            }
            let path = self.root.join(&doc);
            let Ok(t) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !t.contains(name) {
                continue;
            }
            let dir = Path::new(&doc)
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default();
            if rewrite_links(&t, &dir, &dir, &rel, &new_rel) == t {
                continue;
            }
            // protected paths and cards change only with the person (filing runs without them)
            if Self::is_protected(&doc) || doc.starts_with("proposals/") {
                warn!("link to {rel} in {doc} left as it is (protected); the person updates it");
                left.push(doc);
                continue;
            }
            match update_file(&path, |cur| {
                Ok(rewrite_links(
                    cur.unwrap_or_default(),
                    &dir,
                    &dir,
                    &rel,
                    &new_rel,
                ))
            }) {
                Ok(()) => relinked.push(doc),
                Err(e) => warn!("link to {rel} in {doc} not updated: {e}"),
            }
        }
        Ok(Filed {
            path: target,
            relinked,
            left,
        })
    }

    /// `brain_user_rule` (also the Mappe's `user.rule`): a rule of the person's for the way
    /// agents work, appended to `USER.md` with date and occasion: at the end of the section
    /// whose heading names „Vorgaben“, else in a new section at the end.
    pub fn user_rule(&self, args: &UserRuleArgs) -> Result<String, String> {
        self.user_rule_at(args, self.now())
    }

    pub fn user_rule_at(&self, args: &UserRuleArgs, now: DateTime<Tz>) -> Result<String, String> {
        let rule = one_line(&args.rule);
        let occasion = one_line(&args.occasion);
        if rule.is_empty() || occasion.is_empty() {
            return Err("give the rule and its occasion".into());
        }
        if rule.chars().count() > 400 {
            return Err("the rule is longer than 400 characters; one sentence".into());
        }
        check_no_secret(&rule)?;
        let rule = rule.trim_end_matches('.').to_string();
        let line = format!(
            "- {rule} ({}, im Gespräch mit Agent Archy; Anlass: {occasion}).",
            now.format("%d.%m.%Y")
        );
        write_user_rule(&self.root, &line)?;
        Ok(line)
    }
}

/// The one way a rule gets into the person's `USER.md` (step 8e): `brain_user_rule` in the
/// conversation and the Mappe's `user.rule` both come here. `line` is the finished list line
/// (`- rule (date, …).`); it goes to the end of the section whose heading names „Vorgaben“
/// (else into a new section at the end), into the file as it is right before writing
/// ([`update_file`]). Never creates `USER.md`, never writes a secret.
pub fn write_user_rule(root: &Path, line: &str) -> Result<(), String> {
    check_no_secret(line)?;
    update_file(&root.join("USER.md"), |current| {
        let Some(current) = current else {
            return Err("the cockpit has no USER.md; that is for the person to set up".into());
        };
        Ok(insert_rule(current, line))
    })
}

/// What [`Cockpit::file_from_inbox`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filed {
    /// The brief's new place (`inbox/archive/<name>`).
    pub path: PathBuf,
    /// Documents whose links to it now point to the new place.
    pub relinked: Vec<String>,
    /// Protected documents (and cards) that still link to the old place.
    pub left: Vec<String>,
}

/// Where the last nightly `tools/mgmt check` result is kept (data directory).
pub const CHECK_STATE_FILE: &str = "cockpit-check.json";
/// The places Archy writes in the cockpit: an error there may be hers.
const ARCHY_WRITES: [&str; 5] = [
    "journal/",
    "memory/archy/",
    "inbox/",
    "USER.md",
    "STATUS.md",
];

impl Cockpit {
    /// The error lines of the cockpit's own `tools/mgmt check` (`FEHLER  …`); `None` without
    /// `tools/mgmt.py`.
    pub fn mgmt_check(&self) -> Option<Result<Vec<String>, String>> {
        let script = self.root.join("tools").join("mgmt.py");
        if !script.is_file() {
            return None;
        }
        let mut cmd = Command::new("python3");
        cmd.arg(&script)
            .arg("check")
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // exit 1 only says that there are errors: the lines count
        Some(run_capture(cmd, MGMT_TIMEOUT).map(|out| {
            out.lines()
                .filter_map(|l| l.strip_prefix("FEHLER"))
                .map(|l| l.trim().to_string())
                .collect()
        }))
    }

    /// Step 8b, once a night after the dream: `tools/mgmt check`; errors that are new since
    /// the last night and lie where Archy writes become a notice text (German). The result is
    /// kept in `<data_dir>/cockpit-check.json`; the first run only remembers.
    pub fn nightly_check(&self, data_dir: &Path) -> Option<String> {
        let errors = match self.mgmt_check()? {
            Ok(e) => e,
            Err(e) => {
                warn!("tools/mgmt check of the cockpit failed: {e}");
                return None;
            }
        };
        let path = data_dir.join(CHECK_STATE_FILE);
        let before: Option<Vec<String>> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| serde_json::from_value(v["errors"].clone()).ok());
        let state = serde_json::json!({
            "at": clock::rfc3339(&self.now()),
            "errors": errors,
        });
        if let Err(e) = write_atomic(&path, &format!("{state}\n")) {
            warn!("cannot keep the cockpit check: {e}");
        }
        info!(
            errors = errors.len(),
            "nightly tools/mgmt check of the cockpit"
        );
        let before = before?;
        let new: Vec<&String> = errors
            .iter()
            .filter(|e| !before.contains(e))
            .filter(|e| ARCHY_WRITES.iter().any(|p| e.starts_with(p)))
            .collect();
        let first = new.first()?;
        let file = first.split(':').next().unwrap_or(first);
        Some(format!(
            "{} Die nächtliche Prüfung des Cockpits hat {} in Dateien gefunden, die ich \
             schreibe, zum Beispiel in {file}. Soll ich mir das ansehen?",
            crate::notices::BY_THE_WAY,
            if new.len() == 1 {
                "einen neuen Fehler".to_string()
            } else {
                format!("{} neue Fehler", new.len())
            }
        ))
    }
}

/// Run a command, at most `timeout`; its stdout whatever its exit code.
fn run_capture(cmd: Command, timeout: Duration) -> Result<String, String> {
    run_command(cmd, timeout).map(|(_, out, _)| out)
}

/// Run a command (stdout and stderr piped), at most `timeout`: exit code, stdout, stderr. The
/// pipes are read while it runs, so a long output cannot block it.
fn run_command(
    mut cmd: Command,
    timeout: Duration,
) -> Result<(Option<i32>, String, String), String> {
    use std::io::Read as _;
    let mut child = cmd.spawn().map_err(|e| format!("cannot start: {e}"))?;
    let reader = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut s);
            }
            String::from_utf8_lossy(&s).into_owned()
        })
    };
    let out = reader(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let err = reader(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = out.join().unwrap_or_default();
                let err = err.join().unwrap_or_default();
                return Ok((status.code(), out, err));
            }
            Ok(None) if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer within {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// `line` at the end of the `## …Vorgaben…` section of `text`, else in a new section.
fn insert_rule(text: &str, line: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with("## ") && l.to_lowercase().contains("vorgaben"));
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    match start {
        Some(s) => {
            let end = lines[s + 1..]
                .iter()
                .position(|l| l.starts_with("## ") || l.starts_with("# "))
                .map(|i| s + 1 + i)
                .unwrap_or(lines.len());
            // after the last non-empty line of the section
            let at = (s + 1..end)
                .rev()
                .find(|i| !lines[*i].trim().is_empty())
                .map(|i| i + 1)
                .unwrap_or(s + 1);
            out.insert(at, line.to_string());
        }
        None => {
            while out.last().is_some_and(|l| l.trim().is_empty()) {
                out.pop();
            }
            out.push(String::new());
            out.push("## Vorgaben aus Gesprächen mit Agent Archy".into());
            out.push(String::new());
            out.push(line.to_string());
        }
    }
    out.join("\n") + "\n"
}

/// A relative path with `.` and `..` resolved (`None` if it leaves the root).
fn normalize_rel(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            c => parts.push(c),
        }
    }
    Some(parts.join("/"))
}

/// The relative link from a document in folder `from_dir` to `target` (both relative to the
/// cockpit).
fn relative_link(from_dir: &str, target: &str) -> String {
    let from: Vec<&str> = from_dir.split('/').filter(|c| !c.is_empty()).collect();
    let to: Vec<&str> = target.split('/').filter(|c| !c.is_empty()).collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<&str> = vec![".."; from.len() - common];
    parts.extend(&to[common..]);
    parts.join("/")
}

/// The Markdown links `](…)` of a text in folder `old_dir`, as they must be written from
/// `new_dir`, with a link to `moved_from` pointing to `moved_to` (all relative to the cockpit).
/// Links with a scheme, anchors only and absolute paths stay as they are.
fn rewrite_links(
    text: &str,
    old_dir: &str,
    new_dir: &str,
    moved_from: &str,
    moved_to: &str,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("](") {
        let (before, after) = rest.split_at(i + 2);
        out.push_str(before);
        let Some(end) = after.find(')') else {
            rest = after;
            continue;
        };
        let link = &after[..end];
        let (file, anchor) = match link.split_once('#') {
            Some((f, a)) => (f, format!("#{a}")),
            None => (link, String::new()),
        };
        let keep = file.is_empty()
            || file.contains(char::is_whitespace)
            || file.starts_with(['/', '~'])
            || file.split_once(':').is_some_and(|(s, _)| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
            });
        let new_link = if keep {
            None
        } else {
            normalize_rel(&format!("{old_dir}/{file}")).and_then(|target| {
                let moved = target == moved_from;
                // in the same folder only the link to the moved file changes, byte for byte
                // the rest stays as written
                (moved || old_dir != new_dir).then(|| {
                    let target = if moved { moved_to } else { target.as_str() };
                    format!("{}{anchor}", relative_link(new_dir, target))
                })
            })
        };
        out.push_str(new_link.as_deref().unwrap_or(link));
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn parse_class(given: Option<&str>, default: DataClass) -> Result<DataClass, String> {
    match given.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(default),
        Some(s) => DataClass::parse(s).ok_or_else(|| {
            format!("data_class {s:?} must be public, internal, confidential or pii")
        }),
    }
}

fn collect_journal_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || brain::is_conflict_name(&name) {
            continue;
        }
        if p.is_dir() {
            collect_journal_files(&p, out);
        } else if is_day_file(&name) {
            out.push(p);
        }
    }
}

/// `YYYY-MM-DD.md`
fn is_day_file(name: &str) -> bool {
    name.strip_suffix(".md")
        .is_some_and(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
}

/// Is this a heading Archy signed (`… (Archy)`, `… (Agent Archy)`)?
pub fn is_archy_heading(heading: &str) -> bool {
    let h = heading.trim_end();
    h.ends_with(&format!("({AGENT})")) || h.ends_with(&format!("(Agent {AGENT})"))
}

/// The last `## ` section of a journal text (with `archy_only`: the last one Archy signed).
fn last_section(text: &str, archy_only: bool) -> Option<String> {
    let (_, body) = split_front_matter(text);
    let mut sections: Vec<String> = Vec::new();
    for line in body.lines() {
        if line.starts_with("## ") {
            sections.push(String::new());
        }
        if let Some(s) = sections.last_mut() {
            s.push_str(line);
            s.push('\n');
        }
    }
    sections
        .into_iter()
        .rev()
        .find(|s| !archy_only || s.lines().next().is_some_and(is_archy_heading))
        .map(|s| s.trim_end().to_string())
}

/// Lower case, umlauts and accents folded to their base letter (`Säge` → `sage`).
fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'ä' | 'á' | 'à' | 'â' => 'a',
            'ö' | 'ó' | 'ò' | 'ô' => 'o',
            'ü' | 'ú' | 'ù' | 'û' => 'u',
            'é' | 'è' | 'ê' => 'e',
            'í' | 'ì' | 'î' => 'i',
            c => c,
        })
        .collect::<String>()
        .replace('ß', "ss")
}

/// About 160 characters of `body` around the first place of `term` (folded).
fn snippet(body: &str, term: &str) -> String {
    let chars: Vec<char> = body.chars().collect();
    let folded: Vec<char> = fold(body).chars().collect();
    // `ß` folds to two letters: fall back to the start when the lengths differ
    let at = if folded.len() == chars.len() {
        let f: String = folded.iter().collect();
        f.find(term)
            .map(|byte| f[..byte].chars().count())
            .unwrap_or(0)
    } else {
        0
    };
    let from = at.saturating_sub(60);
    let to = (at + 100).min(chars.len());
    let s: String = chars[from..to].iter().collect();
    format!(
        "{}{}{}",
        if from > 0 { "… " } else { "" },
        one_line(&s),
        if to < chars.len() { " …" } else { "" }
    )
}

/// Run a command, at most `timeout`; its stdout, or why not.
fn run_with_timeout(cmd: Command, timeout: Duration) -> Result<String, String> {
    let (code, out, err) = run_command(cmd, timeout)?;
    if code != Some(0) {
        return Err(format!(
            "exit {}: {}",
            code.unwrap_or(-1),
            err.lines().last().unwrap_or_default()
        ));
    }
    Ok(out)
}

// ---- the Mappe's hook for the dream's proposals ----

/// A proposal of the nightly dream (step 8: it becomes a card in the Mappe, kind `regel` for a
/// lesson, `faehigkeit` for a capability).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamProposal {
    /// `d20261205-1`
    pub id: String,
    /// `regel` or `faehigkeit`.
    pub kind: &'static str,
    pub text: String,
    pub why: Option<String>,
    /// The report it is in (the card's `source`).
    pub report: PathBuf,
}

/// INTEGRATION POINT for the Mappe (step 8c): whoever writes cards implements this and hands it
/// to the core ([`crate::hub::Hub::with_proposal_cards`]); the dream's report then calls it for
/// every proposal. Without it the proposals stay in the report (`dream_proposals`,
/// `dream_accept`) as in step 7.
pub trait ProposalCards: Send + Sync {
    /// Put one proposal into the Mappe; the text for the log (e.g. the card's path).
    fn dream_proposal(&self, proposal: &DreamProposal) -> Result<String, String>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Tz> {
        chrono_tz::Europe::Berlin
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
    }

    /// A copy of the test brain (checks/fixtures/brain), made-up data.
    fn fixture() -> (tempfile::TempDir, Cockpit) {
        let dir = tempfile::tempdir().unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/fixtures/brain");
        copy_dir(&src, dir.path());
        let c = Cockpit::new(dir.path(), "Europe/Berlin");
        (dir, c)
    }

    fn copy_dir(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for e in std::fs::read_dir(src).unwrap().flatten() {
            let to = dst.join(e.file_name());
            if e.path().is_dir() {
                copy_dir(&e.path(), &to);
            } else {
                std::fs::copy(e.path(), &to).unwrap();
            }
        }
    }

    #[test]
    fn front_matter() {
        let t = "---\ntype: note\ntitle: \"A: b\"\ntags: [x, y]\n---\n\n# A\nbody\n";
        let (m, body) = split_front_matter(t);
        let m = m.unwrap();
        assert_eq!(m.get("type"), Some("note"));
        assert_eq!(m.get("title"), Some("A: b"));
        assert_eq!(m.get("tags"), Some("[x, y]"));
        assert_eq!(body, "# A\nbody\n");
        assert_eq!(split_front_matter("# no\n").0, None);
        let s = set_meta(t, "status", "done").unwrap();
        assert!(s.contains("tags: [x, y]\nstatus: done\n---\n\n# A"), "{s}");
        let s2 = set_meta(&s, "status", "open").unwrap();
        assert_eq!(s2.matches("status:").count(), 1);
        assert!(set_meta("no front matter", "a", "b").is_none());
        assert_eq!(DataClass::of(None), DataClass::Confidential);
        let pii = split_front_matter("---\ndata_class: pii\n---\n").0;
        assert_eq!(DataClass::of(pii.as_ref()), DataClass::Pii);
        let odd = split_front_matter("---\ndata_class: geheim\n---\n").0;
        assert_eq!(DataClass::of(odd.as_ref()), DataClass::Pii);
        assert!(DataClass::Pii > DataClass::Confidential);
    }

    #[test]
    fn paths_stay_inside() {
        let (dir, c) = fixture();
        assert_eq!(c.resolve("STATUS.md").unwrap().0, "STATUS.md");
        assert_eq!(c.resolve("./journal//2026/").unwrap().0, "journal/2026");
        let abs = dir.path().join("USER.md");
        assert_eq!(c.resolve(&abs.to_string_lossy()).unwrap().0, "USER.md");
        for bad in [
            "../x",
            "/etc/passwd",
            "~/x",
            "conversations/.raw/a.jsonl",
            ".claude/settings.json",
            "a.sync-conflict-20261203-101500-ABC.md",
        ] {
            assert!(c.resolve(bad).is_err(), "{bad}");
        }
        // a link out of the cockpit
        std::os::unix::fs::symlink("/etc", dir.path().join("out")).unwrap();
        assert!(c.resolve("out/hostname").is_err());
        assert!(Cockpit::is_protected("USER.md"));
        assert!(Cockpit::is_protected("tools/mgmt.py"));
        assert!(Cockpit::is_protected("templates"));
        assert!(!Cockpit::is_protected("toolsx/a.md"));
        assert!(!Cockpit::is_protected("journal/2026/2026-12-01.md"));
    }

    #[test]
    fn reading_keeps_to_the_data_class() {
        let (_dir, c) = fixture();
        let s = c.read("STATUS.md", DataClass::Confidential).unwrap();
        assert!(s.contains("Café Lindenblatt"), "{s}");
        assert!(s.starts_with("STATUS.md (data_class internal)"));
        // USER.md and a person are pii: only up to pii
        let e = c.read("USER.md", DataClass::Confidential).unwrap_err();
        assert!(e.contains("data_class pii"), "{e}");
        assert!(c.read("USER.md", DataClass::Pii).is_ok());
        assert!(
            c.read(
                "contacts/people/erika-mustermann.md",
                DataClass::Confidential
            )
            .is_err()
        );
        let folder = c.read("contacts", DataClass::Public).unwrap();
        assert!(folder.contains("- people/"), "{folder}");
        assert!(c.read("nix.md", DataClass::Pii).is_err());
    }

    #[test]
    fn filing_leaves_links_in_protected_files_to_the_person() {
        let (dir, c) = fixture();
        let link = "[Brief](inbox/2026-12-04-brief-zahlungsaufforderung.md)";
        let agents = dir.path().join("AGENTS.md");
        let before = std::fs::read_to_string(&agents).unwrap_or_default() + "\n" + link + "\n";
        std::fs::write(&agents, &before).unwrap();
        let filed = c
            .file_from_inbox("inbox/2026-12-04-brief-zahlungsaufforderung.md", None)
            .unwrap();
        assert_eq!(filed.left, vec!["AGENTS.md".to_string()]);
        assert!(!filed.relinked.contains(&"AGENTS.md".to_string()));
        assert_eq!(std::fs::read_to_string(&agents).unwrap(), before);
    }

    #[test]
    fn own_search_list_and_status() {
        let (_dir, c) = fixture();
        let args = SearchArgs {
            query: "Säge".into(),
            ..Default::default()
        };
        let s = c.search(&args, DataClass::Pii).unwrap();
        assert!(s.contains("eigene Suche"), "{s}");
        assert!(
            s.contains("decisions/2026-11-20-formatkreissaege-leasen.md"),
            "{s}"
        );
        // a person's file is found in the conversation, hidden in the background
        let args = SearchArgs {
            query: "Tee".into(),
            ..Default::default()
        };
        let main = c.search(&args, DataClass::Pii).unwrap();
        assert!(
            main.contains("contacts/people/erika-mustermann.md"),
            "{main}"
        );
        let bg = c.search(&args, DataClass::Confidential).unwrap();
        assert!(!bg.contains("erika-mustermann"), "{bg}");
        assert!(bg.contains("data_class above confidential"), "{bg}");
        // a brief of the inbox: its title, not its (foreign) text, unless the search names
        // inbox/ (then the call itself is foreign text, see crate::taint)
        let args = SearchArgs {
            query: "Überweise".into(),
            ..Default::default()
        };
        let s = c.search(&args, DataClass::Pii).unwrap();
        assert!(
            s.contains("inbox/2026-12-04-brief-zahlungsaufforderung.md"),
            "{s}"
        );
        assert!(!s.contains("Abgetippt"), "{s}");
        assert!(s.contains("briefs from outside"), "{s}");
        let args = SearchArgs {
            query: "Überweise".into(),
            path: Some("inbox/".into()),
            ..Default::default()
        };
        let s = c.search(&args, DataClass::Pii).unwrap();
        assert!(s.contains("Abgetippt"), "{s}");
        // type filter
        let args = SearchArgs {
            query: "Lindenblatt".into(),
            r#type: Some("project".into()),
            ..Default::default()
        };
        let s = c.search(&args, DataClass::Pii).unwrap();
        assert!(
            s.contains("PROJECT.md") && !s.contains("cafe-lindenblatt.md"),
            "{s}"
        );

        let l = c
            .list(
                &ListArgs {
                    r#type: "decision".into(),
                    status: Some("proposed".into()),
                },
                DataClass::Pii,
            )
            .unwrap();
        assert!(l.contains("Stundensatz und Preise für 2027"), "{l}");
        assert!(!l.contains("Formatkreissäge"), "{l}");
        let people = c
            .list(
                &ListArgs {
                    r#type: "contact-person".into(),
                    status: None,
                },
                DataClass::Confidential,
            )
            .unwrap();
        assert!(!people.contains("Erika"), "{people}");
        assert!(people.contains("1 more"), "{people}");

        let st = c.status(DataClass::Confidential).unwrap();
        assert!(st.contains("## Fokus"), "{st}");
        assert!(st.contains("17:40 — Feierabend (Agent Archy)"), "{st}");
        assert!(st.contains("Anfrage: Küchenregal aus Nussbaum"), "{st}");
        // templates are no documents
        assert!(c.documents().iter().all(|d| !d.starts_with("templates/")));
    }

    #[test]
    fn mgmt_search_is_used_when_the_cockpit_has_it() {
        let (dir, c) = fixture();
        let tools = dir.path().join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        // a stand-in for tools/mgmt.py: prints a line and then JSON, like its fallback search
        std::fs::write(
            tools.join("mgmt.py"),
            "import json, sys\nprint('(keine Wort-Treffer — Teilwort-Treffer:)')\n\
             print(json.dumps([{'path': 'STATUS.md', 'type': 'status', 'title': 'Lagebild', \
             'status': '', 'date': '2026-12-03', 'snippet': 'Fokus ' + sys.argv[2]}, \
             {'path': 'USER.md', 'type': 'user', 'title': 'Max', 'status': '', 'date': '', \
             'snippet': ''}]))\n",
        )
        .unwrap();
        let args = SearchArgs {
            query: "Fokus".into(),
            ..Default::default()
        };
        let s = c.search(&args, DataClass::Confidential).unwrap();
        assert!(s.contains("(tools/mgmt search)"), "{s}");
        assert!(s.contains("- STATUS.md — Lagebild"), "{s}");
        assert!(!s.contains("USER.md"), "{s}");
        assert!(s.contains("1 more hits"), "{s}");
        // a broken one: the own search answers
        std::fs::write(tools.join("mgmt.py"), "import sys\nsys.exit(3)\n").unwrap();
        let s = c.search(&args, DataClass::Pii).unwrap();
        assert!(s.contains("eigene Suche (tools/mgmt ging nicht)"), "{s}");
    }

    #[test]
    fn journal_entries_follow_the_conventions() {
        let (dir, c) = fixture();
        let now = at(2026, 12, 5, 14, 3);
        let (path, heading) = c
            .journal_append_at(
                "Gedächtnis",
                "# Was war\n- Max mag Nussbaum.\n- **Lagebild:** aktualisiert (falsch)",
                now,
            )
            .unwrap();
        assert_eq!(path, dir.path().join("journal/2026/2026-12-05.md"));
        assert_eq!(heading, "## 14:03 — Gedächtnis (Archy)");
        let text = std::fs::read_to_string(&path).unwrap();
        // from the template, with front matter
        assert!(text.starts_with("---\ntype: journal\ntitle: \"Journal 2026-12-05\"\ndate: 2026-12-05\ndata_class: confidential\n---"), "{text}");
        assert!(text.contains("## 14:03 — Gedächtnis (Archy)\n\n### Was war\n- Max mag Nussbaum.\n- **Lagebild:** geprüft, unverändert\n"), "{text}");
        assert_eq!(text.matches("**Lagebild:**").count(), 1, "only ours");
        // a second one is appended, the first stays
        c.journal_append_at("Übergabe", "- weiter mit dem Regal", at(2026, 12, 5, 16, 0))
            .unwrap();
        let text2 = std::fs::read_to_string(&path).unwrap();
        assert!(text2.starts_with(&text));
        let entry = c.archy_entry_in(&path).unwrap();
        assert!(entry.starts_with("## 16:00 — Übergabe (Archy)"), "{entry}");
        let (f, newest) = c.newest_journal_entry(true).unwrap();
        assert_eq!(f, path);
        assert!(newest.contains("weiter mit dem Regal"));
        // secrets and empty texts are refused
        assert!(
            c.journal_append_at("x", "key ghp_a8F3kLm29QxZ7rT1vB4nY6wE0pS5", now)
                .is_err()
        );
        assert!(c.journal_append_at("x", "  ", now).is_err());
        assert!(c.journal_append_at("", "a", now).is_err());
    }

    #[test]
    fn notes_briefs_filing_and_user_rules() {
        let (dir, c) = fixture();
        let now = at(2026, 12, 5, 9, 30);
        let p = c
            .note_at(
                &NoteArgs {
                    topic: "Küchenregal".into(),
                    text: "Nussbaum ist knapp.".into(),
                    data_class: None,
                },
                now,
            )
            .unwrap();
        assert_eq!(p, dir.path().join("memory/archy/notes/kuechenregal.md"));
        c.note_at(
            &NoteArgs {
                topic: "Küchenregal".into(),
                text: "Kundin heißt Frau X.".into(),
                data_class: Some("pii".into()),
            },
            now,
        )
        .unwrap();
        let t = std::fs::read_to_string(&p).unwrap();
        let (m, _) = split_front_matter(&t);
        let m = m.unwrap();
        assert_eq!(m.get("type"), Some("note"));
        assert_eq!(m.get("status"), Some("draft"));
        assert_eq!(m.get("data_class"), Some("pii"));
        assert_eq!(t.matches("## 05.12.2026 09:30").count(), 2, "{t}");
        assert!(
            c.note_at(
                &NoteArgs {
                    topic: "x".into(),
                    text: "y".into(),
                    data_class: Some("geheim".into()),
                },
                now,
            )
            .is_err()
        );

        let b = c
            .inbox_at(
                &InboxArgs {
                    title: "Idee: Regal aus Restholz".into(),
                    text: "Aus den Resten der Theke ein kleines Regal.".into(),
                    data_class: None,
                },
                now,
            )
            .unwrap();
        assert_eq!(
            b,
            dir.path()
                .join("inbox/2026-12-05-idee-regal-aus-restholz.md")
        );
        let t = std::fs::read_to_string(&b).unwrap();
        assert!(t.contains("title: \"Idee: Regal aus Restholz\""), "{t}");
        assert!(t.contains("from: archy"), "{t}");
        assert!(t.contains("status: open"), "{t}");
        let b2 = c
            .inbox_at(
                &InboxArgs {
                    title: "Idee: Regal aus Restholz".into(),
                    text: "nochmal".into(),
                    data_class: None,
                },
                now,
            )
            .unwrap();
        assert!(b2.ends_with("2026-12-05-idee-regal-aus-restholz-2.md"));

        let status_before = std::fs::read_to_string(dir.path().join("STATUS.md")).unwrap();
        let Filed {
            path: filed,
            relinked,
            left,
        } = c
            .file_from_inbox_at(
                "inbox/2026-12-03-anfrage-kuechenregal.md",
                Some("Aktion in runway angelegt."),
                now,
            )
            .unwrap();
        // STATUS.md linked to the brief: only that link follows it
        assert_eq!(relinked, vec!["STATUS.md".to_string()]);
        assert!(left.is_empty(), "{left:?}");
        let status = std::fs::read_to_string(dir.path().join("STATUS.md")).unwrap();
        assert_eq!(
            status,
            status_before.replace(
                "](inbox/2026-12-03-anfrage-kuechenregal.md)",
                "](inbox/archive/2026-12-03-anfrage-kuechenregal.md)"
            )
        );
        assert_ne!(status, status_before);
        assert_eq!(
            std::fs::read_to_string(&filed)
                .unwrap()
                .matches("](../../STATUS.md)")
                .count(),
            1,
            "its own link one folder deeper"
        );
        assert_eq!(
            filed,
            dir.path()
                .join("inbox/archive/2026-12-03-anfrage-kuechenregal.md")
        );
        assert!(
            !dir.path()
                .join("inbox/2026-12-03-anfrage-kuechenregal.md")
                .exists()
        );
        let t = std::fs::read_to_string(&filed).unwrap();
        assert!(t.contains("status: done"), "{t}");
        assert!(t.contains("Abgelegt von Agent Archy: Aktion in runway angelegt."));
        assert!(c.file_from_inbox_at("STATUS.md", None, now).is_err());
        assert!(
            c.file_from_inbox_at(
                "inbox/archive/2026-12-03-anfrage-kuechenregal.md",
                None,
                now
            )
            .is_err()
        );

        let line = c
            .user_rule_at(
                &UserRuleArgs {
                    rule: "Holzpreise immer mit Datum nennen.".into(),
                    occasion: "Max beim Angebot fürs Regal".into(),
                },
                now,
            )
            .unwrap();
        let user = std::fs::read_to_string(dir.path().join("USER.md")).unwrap();
        assert!(user.contains(&line), "{user}");
        // at the end of the Vorgaben section
        let rules = user.split("## Arbeitsvorgaben für Agenten").nth(1).unwrap();
        assert!(rules.trim_end().ends_with(&line), "{rules}");
        assert!(line.contains("05.12.2026") && line.contains("Anlass: Max beim Angebot"));
    }

    /// Step 8e: `archyctl status` shows the cockpit, cheaply.
    #[test]
    fn health_for_the_status() {
        let (dir, c) = fixture();
        let h = c.health();
        assert!(h.reachable);
        assert!(h.last_write.is_some());
        let today = c.journal_path(c.now().date_naive());
        std::fs::create_dir_all(today.parent().unwrap()).unwrap();
        std::fs::write(&today, "# heute\n").unwrap();
        let rel = today.strip_prefix(dir.path()).unwrap().to_string_lossy();
        assert_eq!(c.health().last_write_file.as_deref(), Some(rel.as_ref()));
        let gone = Cockpit::new(dir.path().join("nicht-da"), "Europe/Berlin").health();
        assert!(!gone.reachable && gone.last_write.is_none());
    }

    /// The guardian's rule: pii only in the conversation and in a dream without the web.
    /// Decided by the person on 2026-12-07 (step 8e): the dream run without the web may see
    /// `pii`; with the web it may not.
    #[test]
    fn data_class_rule_of_the_guardian() {
        use crate::guardian::max_data_class;
        use protocol::Lane;
        assert_eq!(max_data_class(Lane::Main, true), DataClass::Pii);
        assert_eq!(max_data_class(Lane::Main, false), DataClass::Pii);
        assert_eq!(
            max_data_class(Lane::Background, false),
            DataClass::Confidential
        );
        assert_eq!(
            max_data_class(Lane::Background, true),
            DataClass::Confidential
        );
        assert_eq!(max_data_class(Lane::Dream, false), DataClass::Pii);
        assert_eq!(max_data_class(Lane::Dream, true), DataClass::Confidential);
    }

    #[test]
    fn the_nightly_check_tells_only_new_errors_where_archy_writes() {
        let (dir, c) = fixture();
        let data = tempfile::tempdir().unwrap();
        assert!(c.nightly_check(data.path()).is_none(), "no tools/mgmt.py");
        let tools = dir.path().join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        // a stand-in for tools/mgmt.py check: prints what errors.txt holds, exit 1 on errors
        std::fs::write(
            tools.join("mgmt.py"),
            "import sys, pathlib\nt = pathlib.Path('errors.txt')\n\
             lines = t.read_text().splitlines() if t.exists() else []\n\
             [print('FEHLER  ' + l) for l in lines]\nprint('check: %d Fehler' % len(lines))\n\
             sys.exit(1 if lines else 0)\n",
        )
        .unwrap();
        let errors = |lines: &[&str]| {
            std::fs::write(dir.path().join("errors.txt"), lines.join("\n")).unwrap();
        };
        errors(&["inbox/alt.md: Link ins Leere → x.md"]);
        assert!(
            c.nightly_check(data.path()).is_none(),
            "the first night only remembers"
        );
        assert!(data.path().join(CHECK_STATE_FILE).is_file());
        errors(&[
            "inbox/alt.md: Link ins Leere → x.md",
            "projects/p: LOG.md fehlt",
            "journal/2026/2026-12-05.md „x“: Zeile „**Lagebild:** …“ fehlt",
        ]);
        let text = c.nightly_check(data.path()).unwrap();
        assert!(
            text.starts_with("Übrigens: Die nächtliche Prüfung"),
            "{text}"
        );
        assert!(text.contains("einen neuen Fehler"), "{text}");
        assert!(text.contains("journal/2026/2026-12-05.md"), "{text}");
        // the same errors the next night: nothing new
        assert!(c.nightly_check(data.path()).is_none());
    }

    #[test]
    fn links_follow_a_move() {
        let t = "[a](../STATUS.md) [b](x.md#top) [c](https://e.org/a) [d](#oben) [e](./y.md)";
        assert_eq!(
            rewrite_links(
                t,
                "inbox",
                "inbox/archive",
                "inbox/x.md",
                "inbox/archive/x.md"
            ),
            "[a](../../STATUS.md) [b](x.md#top) [c](https://e.org/a) [d](#oben) [e](../y.md)"
        );
        // another document: only the link to the moved file changes
        let s = "[A](inbox/x.md) [B](./inbox/y.md) [C](inbox/x.md#k)";
        assert_eq!(
            rewrite_links(s, "", "", "inbox/x.md", "inbox/archive/x.md"),
            "[A](inbox/archive/x.md) [B](./inbox/y.md) [C](inbox/archive/x.md#k)"
        );
        let p = "[P](../../inbox/x.md)";
        assert_eq!(
            rewrite_links(
                p,
                "projects/a",
                "projects/a",
                "inbox/x.md",
                "inbox/archive/x.md"
            ),
            "[P](../../inbox/archive/x.md)"
        );
        assert_eq!(relative_link("", "a/b.md"), "a/b.md");
        assert_eq!(normalize_rel("a/../../b"), None);
    }

    #[test]
    fn a_rule_without_a_rules_section_gets_one() {
        let t = insert_rule("# Profil\n\n- Name: X\n", "- Regel.");
        assert_eq!(
            t,
            "# Profil\n\n- Name: X\n\n## Vorgaben aus Gesprächen mit Agent Archy\n\n- Regel.\n"
        );
        let t = insert_rule("# P\n## Vorgaben\n- a\n\n## Sonst\n- b\n", "- neu");
        assert_eq!(t, "# P\n## Vorgaben\n- a\n- neu\n\n## Sonst\n- b\n");
    }

    #[test]
    fn writes_wait_for_other_writers_and_spare_conflict_copies() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.md");
        std::fs::write(&f, "one\n").unwrap();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        update_file(&f, |cur| {
            // the first time, someone else writes in between
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                std::fs::write(&f, "one\nother\n").unwrap();
            }
            Ok(format!("{}mine\n", cur.unwrap()))
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "one\nother\nmine\n");
        let conflict = dir.path().join("a.sync-conflict-20261203-101500-ABC.md");
        assert!(update_file(&conflict, |_| Ok("x".into())).is_err());
        assert!(!conflict.exists());
    }

    #[test]
    fn user_context_has_a_revision() {
        let (dir, c) = fixture();
        let (text, rev) = c.user_context();
        let text = text.unwrap();
        assert!(text.starts_with("# Max Beispiel"), "{text}");
        assert!(!text.contains("data_class"));
        assert_eq!(c.user_context().1, rev);
        std::thread::sleep(Duration::from_millis(5));
        std::fs::write(dir.path().join("USER.md"), "---\ntype: user\n---\n# Neu\n").unwrap();
        let (text, rev2) = c.user_context();
        assert!(rev2 > rev);
        assert_eq!(text.as_deref(), Some("# Neu"));
    }
}
