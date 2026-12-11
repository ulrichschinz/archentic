//! The main session and its fresh start (step 7b, section 4): instead of compacting a session
//! that grew large, Agent Archy begins a new one with a curated handover.
//!
//! This module has the rules and the files; `hub/session.rs` wires them to the hub.
//!
//! - The core remembers the size of the main session from `think_done.usage`
//!   ([`estimate_tokens`]). From `session_fresh_tokens` on it is *due* ([`SessionState`]).
//! - It switches when the session is due and the nightly dream has finished, or it is night
//!   (quiet hours) and has been calm for 30 minutes, or the person asked for it
//!   ([`SessionState::trigger`]).
//! - The old session writes a handover note (`handover/<date>-<time>.md` in the data
//!   directory, readable and correctable by the person). The first turn of the new session
//!   gets the newest note, read from disk again, and the last exchanges word for word
//!   ([`handover_text`]).
//! - Nothing is lost: [`search`] looks through `conversation.jsonl`.
//!
//! State that has to survive a restart of the core is in `session.json` in the data directory.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use protocol::Usage;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::ownfiles::write_atomic;

/// State of the main session in the data directory.
pub const SESSION_FILE: &str = "session.json";
/// Folder of the handover notes in the data directory.
pub const HANDOVER_DIR: &str = "handover";
/// Default of `session_fresh_tokens` in `core.toml`.
pub const DEFAULT_FRESH_TOKENS: u64 = 150_000;
/// The old session has this long to write its note.
pub const HANDOVER_TIMEOUT: Duration = Duration::seconds(120);
/// No note: the next attempt is this much later.
pub const RETRY_AFTER: Duration = Duration::hours(24);
/// At night (quiet hours) the session switches after this much calm.
pub const NIGHT_CALM: Duration = Duration::minutes(30);
/// After the dream the session switches once nobody talked for this long (never in the middle
/// of a conversation).
pub const DREAM_CALM: Duration = Duration::minutes(10);
/// `session_keep(days)`: at most this many days.
pub const MAX_KEEP_DAYS: u32 = 7;
/// So many exchanges go word for word into the first turn of the fresh session …
pub const LAST_EXCHANGES: usize = 30;
/// … up to this many characters; beyond that the oldest are left out, with a remark.
pub const EXCHANGES_MAX_CHARS: usize = 20_000;
/// A handover note longer than this is refused (about 1500 words are asked for).
pub const NOTE_MAX_CHARS: usize = 16_000;
/// `conversation_search`: hits by default and at most.
pub const SEARCH_DEFAULT_LIMIT: usize = 20;
pub const SEARCH_MAX_LIMIT: usize = 50;
/// `conversation_search`: a hit and its neighbours are shortened to this many characters.
const SEARCH_HIT_CHARS: usize = 1500;
const SEARCH_CONTEXT_CHARS: usize = 500;
/// `conversation_search`: the whole answer stays below this.
const SEARCH_MAX_CHARS: usize = 30_000;

/// The assignment of the last, hidden turn of the old session.
pub const HANDOVER_TASK: &str = "[Übergabe – diese Runde hört und sieht dein Mensch nicht] \
Diese Sitzung wird gleich beendet, du machst danach in einer frischen weiter. Schreib jetzt die \
Übergabe-Notiz für dich selbst und speichere sie mit mcp__archentic__handover_write(note=…): \
woran wir gerade arbeiten, offene Fäden, was vereinbart wurde, Ton und Besonderheiten der \
letzten Tage, und was du selbst unsicher findest. Deutsch, höchstens etwa 1500 Wörter, als \
Markdown mit kurzen Überschriften. Erfinde nichts: nur, was in diesem Gespräch wirklich vorkam. \
Benutze sonst kein Werkzeug und antworte danach nur mit „Notiz geschrieben.“";

/// Told to the model when the hidden handover turn wants another tool.
pub const HANDOVER_ONLY: &str = "In der Übergabe-Runde ist nur Lesen erlaubt und \
mcp__archentic__handover_write(note=…). Schreib die Notiz und hör dann auf.";

/// What the core remembers about the main session (`session.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    /// Size of the session in tokens (input including cache) after its last turn.
    pub tokens: u64,
    pub measured_at: Option<DateTime<Utc>>,
    /// Since when the session is at or above the threshold.
    pub due_since: Option<DateTime<Utc>>,
    /// `session_keep`: not before this time.
    pub keep_until: Option<DateTime<Utc>>,
    /// The person asked for a fresh start (`session_fresh`, `archyctl session fresh`).
    pub wanted: bool,
    /// The last attempt gave no note: not before this time.
    pub retry_after: Option<DateTime<Utc>>,
    /// When the last dream run ended.
    pub dream_done_at: Option<DateTime<Utc>>,
    /// The note is written: the next main turn goes out with `fresh_session`.
    pub pending_fresh: bool,
    /// The note this handover wrote: the fresh session gets exactly this file (as it is on disk
    /// then, with the person's corrections), not whatever else lies in `handover/`.
    pub pending_note: Option<PathBuf>,
    /// When the main session last started fresh.
    pub last_switch: Option<DateTime<Utc>>,
    /// The morning notice about an automatic switch, told once the fresh session has begun.
    pub pending_tell: Option<String>,
}

/// Why the session switches now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The person asked for it.
    Wish,
    /// Due, and the nightly dream has finished.
    AfterDream,
    /// Due, night, and calm for [`NIGHT_CALM`].
    QuietNight,
}

impl SessionState {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(SESSION_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                warn!(
                    "cannot read {}: {e}; starting with an empty state",
                    path.display()
                );
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, data_dir: &Path) {
        let text = serde_json::to_string_pretty(self).unwrap_or_default() + "\n";
        if let Err(e) = write_atomic(&data_dir.join(SESSION_FILE), &text) {
            warn!("cannot write {SESSION_FILE}: {e}");
        }
    }

    pub fn is_due(&self) -> bool {
        self.due_since.is_some()
    }

    /// The size after a turn. Returns true when the session became due just now (the limit
    /// `session_tokens` was reached).
    pub fn measured(&mut self, tokens: u64, threshold: u64, now: DateTime<Utc>) -> bool {
        self.tokens = tokens;
        self.measured_at = Some(now);
        if tokens >= threshold {
            if self.due_since.is_none() {
                self.due_since = Some(now);
                return true;
            }
        } else {
            self.due_since = None;
        }
        false
    }

    /// Should the handover begin now? `quiet`: it is night (quiet hours); `calm`: how long
    /// nobody talked. The caller checks that nothing runs and a thinker is there.
    pub fn trigger(&self, now: DateTime<Utc>, quiet: bool, calm: Duration) -> Option<Trigger> {
        if self.pending_fresh {
            return None;
        }
        if self.wanted {
            return Some(Trigger::Wish);
        }
        let due_since = self.due_since?;
        if self.keep_until.is_some_and(|t| t > now) || self.retry_after.is_some_and(|t| t > now) {
            return None;
        }
        if self.dream_done_at.is_some_and(|t| t >= due_since) && calm >= DREAM_CALM {
            return Some(Trigger::AfterDream);
        }
        (quiet && calm >= NIGHT_CALM).then_some(Trigger::QuietNight)
    }

    /// The new session answered its first turn.
    pub fn switched(&mut self, now: DateTime<Utc>) {
        self.pending_fresh = false;
        self.pending_note = None;
        self.wanted = false;
        self.due_since = None;
        self.retry_after = None;
        self.keep_until = None;
        self.tokens = 0;
        self.last_switch = Some(now);
    }
}

/// The size of the session after a turn, from the turn's usage.
///
/// `context_tokens` is exact when the thinker sends it. Otherwise the usage is the sum over all
/// model calls of the turn: exact for a turn without tools, and with `tool_uses` tools the
/// context was counted up to `tool_uses + 1` times. So the size lies between the sum divided by
/// that and the sum; the previous size is kept when it lies in between, else moved to the
/// nearer end. That never calls a session due because one turn used many tools.
pub fn estimate_tokens(previous: u64, usage: &Usage, tool_uses: u32) -> Option<u64> {
    if let Some(c) = usage.context_tokens {
        return Some(c);
    }
    if usage.input_tokens.is_none()
        && usage.cache_read_tokens.is_none()
        && usage.cache_write_tokens.is_none()
    {
        return None;
    }
    let sum = usage.input_tokens.unwrap_or(0)
        + usage.cache_read_tokens.unwrap_or(0)
        + usage.cache_write_tokens.unwrap_or(0);
    let low = sum / (u64::from(tool_uses) + 1);
    Some(previous.clamp(low, sum))
}

// ---- handover notes ----

/// The handover folder below `root`: the brain folder if `brain_dir` is set, else the data
/// directory (see [`crate::brain::Brain::handover_dir`]).
pub fn handover_dir(root: &Path) -> PathBuf {
    root.join(HANDOVER_DIR)
}

/// Check and tidy a note from the model.
pub fn clean_note(note: &str) -> Result<String, String> {
    let note = note.trim();
    if note.is_empty() {
        return Err(
            "The note is empty; nothing written. Write what the fresh session needs.".into(),
        );
    }
    let chars = note.chars().count();
    if chars > NOTE_MAX_CHARS {
        return Err(format!(
            "The note has {chars} characters, at most {NOTE_MAX_CHARS} are allowed (about 1500 \
             words); nothing written. Shorten it and call handover_write again."
        ));
    }
    Ok(format!("{note}\n"))
}

/// Write a handover note. `existing`: the file of this handover (a second call replaces it);
/// otherwise a new file `<date>-<time>.md`.
pub fn write_note(
    root: &Path,
    existing: Option<&Path>,
    note: &str,
    now: DateTime<Tz>,
) -> Result<PathBuf, String> {
    let text = clean_note(note)?;
    let path = match existing {
        Some(p) => p.to_path_buf(),
        None => {
            let dir = handover_dir(root);
            let mut path = dir.join(format!("{}.md", now.format("%Y-%m-%d-%H%M")));
            if path.exists() {
                path = dir.join(format!("{}.md", now.format("%Y-%m-%d-%H%M%S")));
            }
            path
        }
    };
    write_atomic(&path, &text)?;
    Ok(path)
}

/// Is this the name of a handover note (`YYYY-MM-DD-HHMM.md` or `YYYY-MM-DD-HHMMSS.md`, as
/// [`write_note`] names them)? Other files in `handover/` (a README, the person's own notes)
/// are never taken as a note.
pub fn is_note_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".md") else {
        return false;
    };
    let b = stem.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    (b.len() == 15 || b.len() == 17)
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b'-'
        && digits(11..b.len())
}

/// The text of a note as it is on disk now (so with the person's corrections), at most
/// [`NOTE_MAX_CHARS`] characters plus room for the person's corrections; `None` if the file is
/// gone or empty.
pub fn read_note(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    let max = NOTE_MAX_CHARS * 2;
    if text.chars().count() > max {
        let cut: String = text.chars().take(max).collect();
        return Some(format!(
            "{cut}\n\n(Die Notiz ist länger; der Rest steht in der Datei.)\n"
        ));
    }
    Some(text)
}

/// The newest note (by file name, which starts with date and time; only names of
/// [`is_note_name`], none from the future) and its text as it is on disk now.
pub fn newest_note(root: &Path) -> Option<(PathBuf, String)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(handover_dir(root))
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                // a day ahead is fine (the names are local time), further is not a real note
                .is_some_and(|n| {
                    is_note_name(n)
                        && NaiveDate::parse_from_str(&n[..10], "%Y-%m-%d")
                            .is_ok_and(|d| d <= Utc::now().date_naive() + Duration::days(1))
                })
        })
        .filter(|p| !crate::brain::skip_conflict(p))
        .collect();
    files.sort();
    files.into_iter().rev().find_map(|p| {
        let text = read_note(&p)?;
        Some((p, text))
    })
}

/// A path for the person: `~/…` inside the home directory.
pub fn display_path(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
        && let Ok(rest) = path.strip_prefix(Path::new(&home))
    {
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

// ---- the conversation file ----

/// One line of `conversation.jsonl` as far as the handover and the search need it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub ts_ms: i64,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EntryKind {
    /// A turn: what the person said and what Archy answered. `remark`: `abgebrochen` or the
    /// error.
    Exchange {
        question: String,
        answer: String,
        remark: Option<String>,
    },
    /// Something Archy said by herself.
    Notice { text: String },
}

impl Entry {
    fn is_exchange(&self) -> bool {
        matches!(self.kind, EntryKind::Exchange { .. })
    }

    fn when(&self, tz: Tz) -> String {
        Utc.timestamp_millis_opt(self.ts_ms)
            .single()
            .map(|t| t.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default()
    }

    /// All words of the entry, for the search.
    fn haystack(&self) -> String {
        match &self.kind {
            EntryKind::Exchange {
                question, answer, ..
            } => format!("{question}\n{answer}").to_lowercase(),
            EntryKind::Notice { text } => text.to_lowercase(),
        }
    }

    /// The entry as text; `max_chars` shortens each side (0 = word for word).
    fn render(&self, tz: Tz, max_chars: usize) -> String {
        let cut = |s: &str| shorten(s.trim(), max_chars);
        let when = self.when(tz);
        match &self.kind {
            EntryKind::Exchange {
                question,
                answer,
                remark,
            } => {
                let mut out = format!("[{when}] Mensch: {}\n", cut(question));
                let answer = cut(answer);
                match (answer.is_empty(), remark) {
                    (false, Some(r)) => {
                        let _ = writeln!(out, "Du: {answer} ({r})");
                    }
                    (false, None) => {
                        let _ = writeln!(out, "Du: {answer}");
                    }
                    (true, Some(r)) => {
                        let _ = writeln!(out, "Du: ({r})");
                    }
                    (true, None) => out.push_str("Du: (keine Antwort)\n"),
                }
                out
            }
            EntryKind::Notice { text } => format!("[{when}] Du, von dir aus: {}\n", cut(text)),
        }
    }
}

fn shorten(s: &str, max_chars: usize) -> String {
    if max_chars == 0 || s.chars().count() <= max_chars {
        return s.to_string();
    }
    let short: String = s.chars().take(max_chars).collect();
    format!("{short} […]")
}

/// Read `conversation.jsonl` (missing = empty; lines that are no turn and no notice are skipped).
pub fn read_entries(path: &Path) -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines().filter_map(parse_entry).collect()
}

fn parse_entry(line: &str) -> Option<Entry> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let ts_ms = v.get("ts_ms")?.as_i64()?;
    let s = |key: &str| {
        v.get(key)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    if v.get("kind").and_then(|k| k.as_str()) == Some("notice") {
        let text = s("text");
        return (!text.trim().is_empty()).then_some(Entry {
            ts_ms,
            kind: EntryKind::Notice { text },
        });
    }
    let question = s("question");
    if question.trim().is_empty() {
        return None;
    }
    let remark = match v.get("error").and_then(|e| e.as_str()) {
        Some(e) => Some(format!("Fehler: {e}")),
        None if v.get("cancelled").and_then(|c| c.as_bool()) == Some(true) => {
            Some("abgebrochen".to_string())
        }
        None => None,
    };
    Some(Entry {
        ts_ms,
        kind: EntryKind::Exchange {
            question,
            answer: s("answer"),
            remark,
        },
    })
}

/// `ThinkContext.handover`: the note and the last [`LAST_EXCHANGES`] exchanges word for word
/// (what Archy said by herself in between included), up to [`EXCHANGES_MAX_CHARS`] characters;
/// beyond that the oldest are left out with a remark.
pub fn handover_text(note: Option<(&Path, &str)>, entries: &[Entry], tz: Tz) -> String {
    let mut out = String::from(
        "Du beginnst hier eine frische Sitzung. Das Gespräch mit deinem Menschen geht einfach \
         weiter: er soll nichts wiederholen müssen. Unten stehen deine Übergabe-Notiz aus der \
         alten Sitzung und die letzten Wortwechsel im Wortlaut. Was davor war, findest du mit \
         mcp__archentic__conversation_search: schlag nach, statt zu raten, und sag ehrlich, wenn \
         du etwas nicht mehr weißt.\n\n",
    );
    match note {
        Some((path, text)) => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let _ = writeln!(out, "## Deine Übergabe-Notiz ({HANDOVER_DIR}/{name})\n");
            out.push_str(text.trim());
            out.push_str("\n\n");
        }
        None => out.push_str(
            "## Deine Übergabe-Notiz\n\n(Es gibt keine Notiz; verlass dich auf die Wortwechsel \
             unten und auf conversation_search.)\n\n",
        ),
    }
    // the last exchanges, with the notices that came after the first of them
    let first = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.is_exchange())
        .map(|(i, _)| i)
        .rev()
        .nth(LAST_EXCHANGES - 1)
        .unwrap_or(0);
    let mut blocks: Vec<(bool, String)> = entries[first..]
        .iter()
        .map(|e| (e.is_exchange(), e.render(tz, 0)))
        .collect();
    let total = blocks.iter().filter(|(x, _)| *x).count();
    let mut size: usize = blocks.iter().map(|(_, b)| b.chars().count()).sum();
    let mut dropped = 0;
    while size > EXCHANGES_MAX_CHARS && blocks.len() > 1 {
        let (was_exchange, block) = blocks.remove(0);
        size -= block.chars().count();
        dropped += usize::from(was_exchange);
    }
    // one exchange alone is longer than everything allowed: keep its end
    let mut cut_inside = false;
    if size > EXCHANGES_MAX_CHARS
        && let Some((_, block)) = blocks.first_mut()
    {
        let skip = block.chars().count() - EXCHANGES_MAX_CHARS;
        *block = block.chars().skip(skip).collect();
        cut_inside = true;
    }
    if total == 0 {
        out.push_str("## Die letzten Wortwechsel\n\n(Noch keine.)\n");
        return out;
    }
    let _ = writeln!(
        out,
        "## Die letzten {} Wortwechsel im Wortlaut\n",
        total - dropped
    );
    if dropped > 0 {
        let _ = writeln!(
            out,
            "(… {dropped} ältere Wortwechsel weggelassen, damit es nicht zu lang wird; \
             nachschlagen mit conversation_search)"
        );
    }
    if cut_inside {
        out.push_str("(… der Anfang dieses Wortwechsels ist weggelassen) …");
    }
    for (_, block) in &blocks {
        out.push_str(block);
    }
    out
}

// ---- conversation_search ----

/// Arguments of the tool `conversation_search`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Words to look for (all of them must occur in one exchange; upper and lower case do not
    /// matter), e.g. `Brocken Wanderung`.
    pub query: String,
    /// Only from this time on: `YYYY-MM-DD`, `YYYY-MM-DD HH:MM` (local time) or RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Only up to this time (a date alone includes that whole day).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// How many hits at most (default 20, at most 50), newest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// A time given by the model; a date alone is the start (`end = false`) or the end of that day.
fn parse_time(text: &str, tz: Tz, end: bool) -> Result<DateTime<Utc>, String> {
    let t = text.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
        return Ok(dt.with_timezone(&Utc));
    }
    let local = |naive: NaiveDateTime| {
        tz.from_local_datetime(&naive)
            .earliest()
            .map(|d| d.with_timezone(&Utc))
            .ok_or_else(|| format!("'{t}' does not exist in the local time zone"))
    };
    for fmt in [
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(t, fmt) {
            return local(naive);
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        let naive = if end {
            (date + Duration::days(1)).and_hms_opt(0, 0, 0)
        } else {
            date.and_hms_opt(0, 0, 0)
        };
        return local(naive.expect("midnight exists"));
    }
    Err(format!(
        "cannot read the time '{t}': use YYYY-MM-DD, YYYY-MM-DD HH:MM or RFC 3339"
    ))
}

/// Search the conversation: hits newest first, each with date and the exchange before and
/// after it.
pub fn search(conversation: &Path, args: &SearchArgs, tz: Tz) -> Result<String, String> {
    let words: Vec<String> = args
        .query
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| "\"'„“”,.;:!?()".contains(c))
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return Err("conversation_search needs a query: one or more words to look for".into());
    }
    let from = args
        .from
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| parse_time(s, tz, false))
        .transpose()?
        .map(|t| t.timestamp_millis());
    let to = args
        .to
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| parse_time(s, tz, true))
        .transpose()?
        .map(|t| t.timestamp_millis());
    let limit = match args.limit {
        None | Some(0) => SEARCH_DEFAULT_LIMIT,
        Some(n) => (n as usize).min(SEARCH_MAX_LIMIT),
    };
    let entries = read_entries(conversation);
    // the exchange before and after a hit: positions of the exchanges among all entries
    let exchanges: Vec<usize> = (0..entries.len())
        .filter(|i| entries[*i].is_exchange())
        .collect();
    let hits: Vec<usize> = (0..entries.len())
        .rev()
        .filter(|i| {
            let e = &entries[*i];
            from.is_none_or(|f| e.ts_ms >= f) && to.is_none_or(|t| e.ts_ms <= t) && {
                let hay = e.haystack();
                words.iter().all(|w| hay.contains(w.as_str()))
            }
        })
        .collect();
    if hits.is_empty() {
        return Ok(format!(
            "Nothing found for „{}“ in the conversation ({} entries looked through). Say \
             honestly that you do not know it any more; do not guess.",
            args.query.trim(),
            entries.len()
        ));
    }
    let mut out = format!(
        "{} hit(s) for „{}“{}, newest first. Each with the exchange before and after it; the \
         hit itself is marked with →.\n",
        hits.len(),
        args.query.trim(),
        if hits.len() > limit {
            format!(" (showing the newest {limit})")
        } else {
            String::new()
        }
    );
    for (n, &i) in hits.iter().take(limit).enumerate() {
        let before = exchanges.iter().rev().find(|&&x| x < i).copied();
        let after = exchanges.iter().find(|&&x| x > i).copied();
        let mut block = format!("\n--- Treffer {} ({}) ---\n", n + 1, entries[i].when(tz));
        if let Some(b) = before {
            block.push_str(&entries[b].render(tz, SEARCH_CONTEXT_CHARS));
        }
        block.push_str("→ ");
        block.push_str(&entries[i].render(tz, SEARCH_HIT_CHARS));
        if let Some(a) = after {
            block.push_str(&entries[a].render(tz, SEARCH_CONTEXT_CHARS));
        }
        if out.chars().count() + block.chars().count() > SEARCH_MAX_CHARS {
            let _ = writeln!(
                out,
                "\n(… {} more hit(s) left out for length; narrow the search with more words or \
                 `from`/`to`)",
                hits.len().min(limit) - n
            );
            break;
        }
        out.push_str(&block);
    }
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {

    #[test]
    fn only_note_names_are_notes() {
        for ok in ["2026-12-03-1735.md", "2026-12-03-173512.md"] {
            assert!(is_note_name(ok), "{ok}");
        }
        for no in [
            "README.md",
            "notizen.md",
            "2026-12-03-1735.txt",
            "2026-12-03.md",
            "2026-12-03-1735 (1).md",
            "2026-12-03-1735.sync-conflict-20261203-1.md",
        ] {
            assert!(!is_note_name(no), "{no}");
        }
    }

    use super::*;
    use serde_json::json;

    const TZ: Tz = chrono_tz::Europe::Berlin;

    fn at(d: u32, h: u32, m: u32) -> DateTime<Utc> {
        TZ.with_ymd_and_hms(2026, 12, d, h, m, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn turn(ts: DateTime<Utc>, q: &str, a: &str) -> String {
        json!({"ts_ms": ts.timestamp_millis(), "turn_id": "t", "question": q, "answer": a,
               "cancelled": false, "error": null})
        .to_string()
    }

    fn conversation(lines: &[String]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conversation.jsonl");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        (dir, path)
    }

    #[test]
    fn tokens_from_usage() {
        let usage = |input, read, write| Usage {
            input_tokens: input,
            cache_read_tokens: read,
            cache_write_tokens: write,
            ..Default::default()
        };
        // a turn without tools is exact: input including cache
        assert_eq!(
            estimate_tokens(0, &usage(Some(1_200), Some(90_000), Some(800)), 0),
            Some(92_000)
        );
        assert_eq!(
            estimate_tokens(0, &usage(Some(50), Some(40_000), None), 0),
            Some(40_050)
        );
        // nothing reported (cancelled turn): unknown
        assert_eq!(estimate_tokens(70_000, &Usage::default(), 0), None);
        // nine tools: the context was counted up to ten times; the size known before stays
        // when it fits in between
        let many = usage(Some(4_000), Some(396_000), None);
        assert_eq!(estimate_tokens(41_000, &many, 9), Some(41_000));
        assert_eq!(
            estimate_tokens(10_000, &many, 9),
            Some(40_000),
            "at least the tenth"
        );
        assert_eq!(
            estimate_tokens(900_000, &many, 9),
            Some(400_000),
            "at most the sum"
        );
        // the thinker knows the size of the context: that wins
        let exact = Usage {
            context_tokens: Some(55_000),
            ..many
        };
        assert_eq!(estimate_tokens(10_000, &exact, 9), Some(55_000));
    }

    #[test]
    fn due_and_trigger_rules() {
        let mut s = SessionState::default();
        let calm = Duration::hours(1);
        assert!(!s.measured(149_999, 150_000, at(2, 15, 0)));
        assert!(!s.is_due());
        assert_eq!(s.trigger(at(2, 23, 30), true, calm), None, "not due");
        assert!(
            s.measured(150_000, 150_000, at(2, 16, 0)),
            "reached just now"
        );
        assert!(!s.measured(160_000, 150_000, at(2, 17, 0)), "only once");
        assert_eq!(s.due_since, Some(at(2, 16, 0)));
        // due alone is not enough: by day nothing happens
        assert_eq!(s.trigger(at(2, 18, 0), false, calm), None);
        // night and 30 minutes of calm
        assert_eq!(s.trigger(at(2, 23, 30), true, Duration::minutes(29)), None);
        assert_eq!(
            s.trigger(at(2, 23, 30), true, Duration::minutes(30)),
            Some(Trigger::QuietNight)
        );
        // a dream from before it was due does not count, one after does (with a little calm)
        s.dream_done_at = Some(at(2, 3, 5));
        assert_eq!(s.trigger(at(2, 18, 0), false, calm), None);
        s.dream_done_at = Some(at(3, 3, 5));
        assert_eq!(s.trigger(at(3, 3, 6), false, Duration::minutes(2)), None);
        assert_eq!(
            s.trigger(at(3, 9, 0), false, calm),
            Some(Trigger::AfterDream)
        );
        // put off by the person, or after a failed attempt
        s.keep_until = Some(at(5, 9, 0));
        assert_eq!(s.trigger(at(3, 23, 30), true, calm), None);
        assert_eq!(
            s.trigger(at(5, 9, 1), false, calm),
            Some(Trigger::AfterDream)
        );
        s.keep_until = None;
        s.retry_after = Some(at(4, 3, 6));
        assert_eq!(s.trigger(at(3, 23, 30), true, calm), None);
        assert!(s.trigger(at(4, 3, 7), true, calm).is_some());
        // a wish goes at once, whatever else; nothing while a switch is pending
        let mut w = SessionState {
            wanted: true,
            keep_until: Some(at(9, 0, 0)),
            ..Default::default()
        };
        assert_eq!(
            w.trigger(at(2, 12, 0), false, Duration::zero()),
            Some(Trigger::Wish)
        );
        w.pending_fresh = true;
        assert_eq!(w.trigger(at(2, 12, 0), false, Duration::zero()), None);
        // below the threshold again (a higher setting): no longer due
        assert!(!s.measured(100, 150_000, at(4, 4, 0)));
        assert!(!s.is_due());
        s.due_since = Some(at(4, 5, 0));
        s.switched(at(4, 6, 0));
        assert!(!s.is_due() && !s.pending_fresh && s.tokens == 0);
        assert_eq!(s.last_switch, Some(at(4, 6, 0)));
    }

    #[test]
    fn state_survives_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(SessionState::load(dir.path()), SessionState::default());
        let s = SessionState {
            tokens: 151_000,
            due_since: Some(at(2, 16, 0)),
            keep_until: Some(at(4, 16, 0)),
            pending_fresh: true,
            ..Default::default()
        };
        s.save(dir.path());
        assert_eq!(SessionState::load(dir.path()), s);
        std::fs::write(dir.path().join(SESSION_FILE), "{ kaputt").unwrap();
        assert_eq!(SessionState::load(dir.path()), SessionState::default());
    }

    #[test]
    fn notes_are_files_the_person_can_correct() {
        let dir = tempfile::tempdir().unwrap();
        assert!(newest_note(dir.path()).is_none());
        let now = at(3, 3, 12).with_timezone(&TZ);
        assert!(write_note(dir.path(), None, "  \n", now).is_err());
        assert!(write_note(dir.path(), None, &"x".repeat(NOTE_MAX_CHARS + 1), now).is_err());
        let p = write_note(dir.path(), None, "# Übergabe\nBrocken am Samstag", now).unwrap();
        assert_eq!(p, dir.path().join("handover/2026-12-03-0312.md"));
        // the same handover writes again: same file
        let again = write_note(
            dir.path(),
            Some(&p),
            "# Übergabe\nBrocken, Samstag 9 Uhr",
            now,
        )
        .unwrap();
        assert_eq!(again, p);
        // another handover in the same minute: a file of its own
        let other = write_note(dir.path(), None, "Zweite", now).unwrap();
        assert_eq!(other, dir.path().join("handover/2026-12-03-031200.md"));
        let older = at(2, 3, 0).with_timezone(&TZ);
        write_note(dir.path(), None, "Von gestern", older).unwrap();
        // the person corrects the newest one by hand
        std::fs::write(&other, "Zweite, von Emma berichtigt\n").unwrap();
        let (path, text) = newest_note(dir.path()).unwrap();
        assert_eq!(path, other);
        assert_eq!(text, "Zweite, von Emma berichtigt\n");
    }

    #[test]
    fn handover_has_note_and_last_exchanges() {
        let mut lines: Vec<String> = (0..40)
            .map(|i| turn(at(2, 10, i), &format!("Frage {i}"), &format!("Antwort {i}")))
            .collect();
        lines.insert(
            39,
            json!({"ts_ms": at(2, 10, 38).timestamp_millis() + 1, "kind": "notice",
                   "role": "assistant", "text": "Die Tabletten!", "priority": "urgent"})
            .to_string(),
        );
        lines.push(
            json!({"ts_ms": at(2, 11, 0).timestamp_millis(), "question": "Und dann?",
                   "answer": "", "cancelled": true, "error": null})
            .to_string(),
        );
        lines.push("kein json".into());
        let (_d, path) = conversation(&lines);
        let entries = read_entries(&path);
        assert_eq!(entries.len(), 42);
        let note_path = PathBuf::from("/data/handover/2026-12-03-0312.md");
        let text = handover_text(
            Some((&note_path, "# Übergabe\nBrocken am Samstag\n")),
            &entries,
            TZ,
        );
        assert!(
            text.contains("## Deine Übergabe-Notiz (handover/2026-12-03-0312.md)"),
            "{text}"
        );
        assert!(text.contains("Brocken am Samstag"));
        assert!(
            text.contains("## Die letzten 30 Wortwechsel im Wortlaut"),
            "{text}"
        );
        assert!(
            !text.contains("Frage 10\n"),
            "the 31st from the end is not in"
        );
        assert!(
            text.contains("[2026-12-02 10:11] Mensch: Frage 11\nDu: Antwort 11\n"),
            "{text}"
        );
        assert!(text.contains("Du, von dir aus: Die Tabletten!"));
        assert!(text.ends_with("[2026-12-02 11:00] Mensch: Und dann?\nDu: (abgebrochen)\n"));
        assert!(!text.contains("weggelassen"));
        // without a note and without a conversation
        let empty = handover_text(None, &[], TZ);
        assert!(empty.contains("Es gibt keine Notiz") && empty.contains("(Noch keine.)"));
    }

    #[test]
    fn handover_is_cut_from_the_oldest() {
        let long = "wort ".repeat(400); // 2000 characters
        let lines: Vec<String> = (0..30)
            .map(|i| {
                turn(
                    at(2, 10, i),
                    &format!("Frage {i}"),
                    &format!("{long}Ende {i}"),
                )
            })
            .collect();
        let (_d, path) = conversation(&lines);
        let text = handover_text(None, &read_entries(&path), TZ);
        let part = text.split("## Die letzten").nth(1).unwrap();
        assert!(
            part.chars().count() < EXCHANGES_MAX_CHARS + 300,
            "{}",
            part.chars().count()
        );
        assert!(part.contains("Ende 29"), "the newest stays, word for word");
        assert!(!part.contains("Ende 0\n"), "the oldest goes");
        let kept = part.matches("Mensch: Frage").count();
        assert!((8..=10).contains(&kept), "{kept}");
        assert!(text.contains(&format!("## Die letzten {kept} Wortwechsel im Wortlaut")));
        assert!(text.contains(&format!("(… {} ältere Wortwechsel weggelassen", 30 - kept)));
        // one exchange longer than everything: its end stays
        let huge = turn(
            at(2, 12, 0),
            "Lies vor",
            &format!("{}Schluss", "a".repeat(30_000)),
        );
        let (_d, path) = conversation(&[huge]);
        let text = handover_text(None, &read_entries(&path), TZ);
        assert!(text.ends_with("Schluss\n"));
        assert!(text.contains("der Anfang dieses Wortwechsels ist weggelassen"));
        assert!(text.chars().count() < EXCHANGES_MAX_CHARS + 1000);
    }

    #[test]
    fn search_finds_words_with_context() {
        let lines = vec![
            turn(at(1, 9, 0), "Guten Morgen", "Guten Morgen, Emma."),
            turn(
                at(1, 9, 5),
                "Wir wandern am Samstag auf den BROCKEN",
                "Schön, ich merke es mir.",
            ),
            turn(
                at(1, 9, 10),
                "Wie wird das Wetter?",
                "Trocken, um die fünf Grad.",
            ),
            json!({"ts_ms": at(1, 12, 0).timestamp_millis(), "kind": "notice",
                   "text": "Denk an die Wanderschuhe für den Brocken."})
            .to_string(),
            turn(
                at(2, 8, 0),
                "Was kostet die Brockenbahn?",
                "Hin und zurück 57 Euro.",
            ),
            turn(at(2, 8, 5), "Danke", "Gern."),
        ];
        let (_d, path) = conversation(&lines);
        let q = |query: &str, from: Option<&str>, to: Option<&str>, limit: Option<u32>| {
            search(
                &path,
                &SearchArgs {
                    query: query.into(),
                    from: from.map(Into::into),
                    to: to.map(Into::into),
                    limit,
                },
                TZ,
            )
        };
        let all = q("brocken", None, None, None).unwrap();
        assert!(
            all.starts_with("3 hit(s) for „brocken“, newest first."),
            "{all}"
        );
        let first = all.find("Brockenbahn").unwrap();
        let second = all.find("Wanderschuhe").unwrap();
        assert!(first < second, "newest first");
        // the hit with its date, the exchange before and the one after
        assert!(all.contains("--- Treffer 3 (2026-12-01 09:05) ---\n[2026-12-01 09:00] Mensch: Guten Morgen\nDu: Guten Morgen, Emma.\n→ [2026-12-01 09:05] Mensch: Wir wandern am Samstag auf den BROCKEN\nDu: Schön, ich merke es mir.\n[2026-12-01 09:10] Mensch: Wie wird das Wetter?"), "{all}");
        // all words must be in one exchange
        let two = q("Samstag „Brocken“", None, None, None).unwrap();
        assert!(two.starts_with("1 hit(s)"), "{two}");
        // time span and limit
        let day2 = q("brocken", Some("2026-12-02"), None, None).unwrap();
        assert!(
            day2.starts_with("1 hit(s)") && day2.contains("57 Euro"),
            "{day2}"
        );
        let day1 = q("brocken", None, Some("2026-12-01"), None).unwrap();
        // (the exchange after the notice is from day 2: context, not a hit)
        assert!(
            day1.starts_with("2 hit(s)") && !day1.contains("→ [2026-12-02"),
            "{day1}"
        );
        let morning = q(
            "brocken",
            Some("2026-12-01 09:00"),
            Some("2026-12-01T10:00:00+01:00"),
            None,
        )
        .unwrap();
        assert!(morning.starts_with("1 hit(s)"), "{morning}");
        let one = q("brocken", None, None, Some(1)).unwrap();
        assert!(
            one.contains("(showing the newest 1)") && !one.contains("Treffer 2"),
            "{one}"
        );
        // nothing found, no query, a bad time
        let none = q("Zugspitze", None, None, None).unwrap();
        assert!(none.starts_with("Nothing found"), "{none}");
        assert!(q("  ", None, None, None).is_err());
        assert!(q("brocken", Some("gestern"), None, None).is_err());
        // no file at all
        let missing = search(
            Path::new("/nonexistent/c.jsonl"),
            &SearchArgs {
                query: "x".into(),
                ..Default::default()
            },
            TZ,
        )
        .unwrap();
        assert!(missing.starts_with("Nothing found"));
    }
}
