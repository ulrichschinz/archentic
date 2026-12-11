//! Requests (Anliegen, step 7): things that are not done in one turn — a reminder, something
//! Archy works on in the background, something the person still has to decide.
//!
//! One readable file per request, `<brain>/requests/<id>.md` (`brain_dir`, else the data
//! directory; [`crate::brain`]):
//!
//! ```text
//! +++
//! id = "r12"
//! title = "Tabletten"
//! state = "open"
//! created = "2026-12-02T14:58:00+01:00"
//! updated = "2026-12-02T14:58:00+01:00"
//! next_step = "Um 15 Uhr erinnern"
//! wake_at = "2026-12-02T15:00:00+01:00"
//! remind = "Denk an deine Tabletten."
//! background = false
//! cost_usd = 0.0
//! +++
//!
//! (optional free text)
//!
//! ## Verlauf
//! - 2026-12-02 14:58 — angelegt
//! ```
//!
//! The person may edit the files by hand; the store reads a file again when its modification
//! time or size changed. All writes go through the hub (one task), so there are no races between
//! the MCP tools, the timer and the background runs.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::clock;

/// Folder of the request files inside the brain (`brain_dir`, else the data directory).
pub const REQUESTS_DIR: &str = "requests";
/// Heading of the history list in a request file.
pub const HISTORY_HEADING: &str = "## Verlauf";
/// A reminder this much later than its `wake_at` counts as missed (the computer was off):
/// it is told with „Eigentlich um …:“.
pub const MISSED_AFTER_S: i64 = 90;

/// History lines of the background runs. Restart recovery looks at the last of them.
pub const RUN_PLANNED: &str = "Hintergrund-Lauf geplant";
pub const RUN_STARTED: &str = "Hintergrund-Lauf gestartet";
pub const RUN_DONE: &str = "Hintergrund-Lauf fertig";
pub const RUN_FAILED: &str = "Hintergrund-Lauf fehlgeschlagen";
pub const RUN_CANCELLED: &str = "Hintergrund-Lauf abgebrochen";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    #[default]
    Open,
    /// Waiting for the person (a question, a decision).
    Waiting,
    Done,
    Dropped,
}

impl RequestState {
    pub fn as_str(self) -> &'static str {
        match self {
            RequestState::Open => "open",
            RequestState::Waiting => "waiting",
            RequestState::Done => "done",
            RequestState::Dropped => "dropped",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open" | "offen" => Some(Self::Open),
            "waiting" | "wartet" => Some(Self::Waiting),
            "done" | "erledigt" => Some(Self::Done),
            "dropped" | "verworfen" => Some(Self::Dropped),
            _ => None,
        }
    }

    /// Still something to do (shown by „Was ist noch offen?“).
    pub fn is_active(self) -> bool {
        matches!(self, Self::Open | Self::Waiting)
    }

    fn german(self) -> &'static str {
        match self {
            RequestState::Open => "offen",
            RequestState::Waiting => "wartet",
            RequestState::Done => "erledigt",
            RequestState::Dropped => "verworfen",
        }
    }
}

/// The TOML header of a request file (field order = order in the file).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Header {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub state: RequestState,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub next_step: String,
    /// RFC 3339, local time with offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_at: Option<String>,
    /// Text of the reminder told at `wake_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind: Option<String>,
    /// Archy works on it by herself (background runs).
    #[serde(default)]
    pub background: bool,
    /// Claude session of the background runs of this request (resumed by the next run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cost_usd: f64,
    /// The task of this request in runway (step 8), once the core put it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runway_uuid: Option<String>,
    /// How many history lines are in runway already (as annotations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runway_notes: Option<usize>,
    /// Step 8d: foreign text came into this request (opened in a conversation with foreign text,
    /// or one of its runs read some): where from. Every later run of it is tainted from its
    /// start, also when it resumes the session with that text in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tainted: Option<String>,
}

/// One request: header, free text, history lines (each starting with `- `).
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub header: Header,
    pub body: String,
    pub history: Vec<String>,
}

impl Request {
    pub fn id(&self) -> &str {
        &self.header.id
    }

    /// `wake_at` as a time, if set and readable.
    pub fn wake_at(&self) -> Option<DateTime<FixedOffset>> {
        self.header
            .wake_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some("+++") {
            return Err("missing +++ header".into());
        }
        let mut toml_text = String::new();
        let mut closed = false;
        for line in lines.by_ref() {
            if line.trim() == "+++" {
                closed = true;
                break;
            }
            toml_text.push_str(line);
            toml_text.push('\n');
        }
        if !closed {
            return Err("header not closed with +++".into());
        }
        let header: Header = toml::from_str(&toml_text).map_err(|e| format!("header: {e}"))?;
        let mut body = Vec::new();
        let mut history = Vec::new();
        let mut in_history = false;
        for line in lines {
            if !in_history && line.trim() == HISTORY_HEADING {
                in_history = true;
                continue;
            }
            if in_history {
                if !line.trim().is_empty() {
                    history.push(line.trim_end().to_string());
                }
            } else {
                body.push(line);
            }
        }
        Ok(Self {
            header,
            body: body.join("\n").trim().to_string(),
            history,
        })
    }

    pub fn render(&self) -> String {
        let header = toml::to_string(&self.header).unwrap_or_default();
        let mut out = format!("+++\n{header}+++\n\n");
        if !self.body.trim().is_empty() {
            out.push_str(self.body.trim());
            out.push_str("\n\n");
        }
        out.push_str(HISTORY_HEADING);
        out.push('\n');
        for line in &self.history {
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    /// Add `- 2026-12-02 15:04 — <text>` and set `updated`.
    pub fn note(&mut self, now: DateTime<Utc>, tz: Tz, text: &str) {
        self.history.push(history_line(now, tz, text));
        self.header.updated = clock::rfc3339(&now.with_timezone(&tz));
    }

    /// A background run of this request was planned or started and never ended (the core
    /// stopped in between): it is planned again after a restart.
    pub fn run_interrupted(&self) -> bool {
        let last = self
            .history
            .iter()
            .rev()
            .find(|l| l.contains("Hintergrund-Lauf"));
        last.is_some_and(|l| l.contains(RUN_PLANNED) || l.contains(RUN_STARTED))
    }

    /// One line for lists (the model and `archyctl requests`).
    pub fn summary(&self, tz: Tz) -> String {
        let h = &self.header;
        let mut s = format!("{} [{}] {}", h.id, h.state.as_str(), h.title);
        if !h.next_step.trim().is_empty() {
            let _ = write!(s, " — next: {}", h.next_step.trim());
        }
        if let Some(w) = self.wake_at() {
            let _ = write!(
                s,
                " · wake {}",
                w.with_timezone(&tz).format("%Y-%m-%d %H:%M")
            );
        }
        if let Some(r) = &h.remind {
            let _ = write!(s, " · remind „{r}“");
        }
        if h.background {
            s.push_str(" · background");
        }
        if h.cost_usd > 0.0 {
            let _ = write!(s, " · {:.2} $", h.cost_usd);
        }
        if h.runway_uuid.is_some() {
            s.push_str(" · in runway");
        }
        s
    }
}

/// `- 2026-12-02 15:04 — text`
pub fn history_line(now: DateTime<Utc>, tz: Tz, text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "- {} — {text}",
        now.with_timezone(&tz).format("%Y-%m-%d %H:%M")
    )
}

/// A time given by the thinker: RFC 3339 with offset, or a local time without offset
/// (`2026-12-02T15:00`, `2026-12-02 15:00:00`) in the machine's zone.
pub fn parse_time(s: &str, tz: Tz) -> Option<DateTime<FixedOffset>> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t);
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, fmt) {
            return tz
                .from_local_datetime(&n)
                .earliest()
                .map(|t| t.fixed_offset());
        }
    }
    None
}

/// „Eigentlich um 15 Uhr:“ for a reminder told later than planned (the computer was off), with
/// the day if it was not today. `None` if it is on time.
pub fn missed_prefix(wake_at: DateTime<FixedOffset>, now: DateTime<Utc>, tz: Tz) -> Option<String> {
    if (now - wake_at.with_timezone(&Utc)).num_seconds() < MISSED_AFTER_S {
        return None;
    }
    let w = wake_at.with_timezone(&tz);
    let today = now.with_timezone(&tz).date_naive();
    let time = if chrono::Timelike::minute(&w) == 0 {
        format!("{} Uhr", chrono::Timelike::hour(&w))
    } else {
        format!("{}", w.format("%-H:%M Uhr"))
    };
    let day = w.date_naive();
    let when = if day == today {
        format!("um {time}")
    } else if Some(day) == today.pred_opt() {
        format!("gestern um {time}")
    } else {
        format!("am {}.{}. um {time}", day.day(), day.month())
    };
    Some(format!("Eigentlich {when}:"))
}

/// A request whose time has come.
#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    pub id: String,
    pub wake_at: DateTime<FixedOffset>,
    pub remind: Option<String>,
    pub background: bool,
}

/// Requests (open or waiting) with `wake_at` at or before `now`, oldest first. `busy`: requests
/// whose background run is planned or running (not due again meanwhile).
pub fn due(requests: &[Request], now: DateTime<Utc>, busy: &HashSet<String>) -> Vec<Due> {
    let mut out: Vec<Due> = requests
        .iter()
        .filter(|r| r.header.state.is_active() && !busy.contains(r.id()))
        .filter_map(|r| {
            let w = r.wake_at()?;
            (w.with_timezone(&Utc) <= now).then(|| Due {
                id: r.id().to_string(),
                wake_at: w,
                remind: r.header.remind.clone().filter(|t| !t.trim().is_empty()),
                background: r.header.background,
            })
        })
        .collect();
    out.sort_by_key(|d| d.wake_at);
    out
}

/// The task of a background run (German, for the thinker).
pub fn background_prompt(req: &Request) -> String {
    let id = req.id();
    format!(
        "Hintergrund-Auftrag zum Anliegen {id} („{title}“). Kein Mensch hört gerade zu, nichts \
         davon wird vorgelesen.\n\nDie Anliegen-Datei:\n\n{file}\n\
         Arbeite am nächsten Schritt. Halte fest, was du herausfindest und was als Nächstes kommt, \
         mit mcp__archentic__request_update(id=\"{id}\", note=…, next_step=…). Ist das Anliegen \
         erledigt: mcp__archentic__request_close(id=\"{id}\", outcome=…). Nichts nach außen \
         schicken und nichts, wofür du fragen müsstest: brauchst du eine Entscheidung oder eine \
         Erlaubnis deines Menschen, frag ihn mit mcp__archentic__request_update(id=\"{id}\", \
         state=\"waiting\", note=\"<deine Frage>\") und hör dann auf. Zum Schluss genau ein \
         kurzer Satz für deinen Menschen (deutsch, wird ihm später gesagt), was herausgekommen \
         ist.",
        title = req.header.title,
        file = req.render(),
    )
}

/// The sentence for the person at the end of a background run: the last line of the answer
/// (the prompt asks for one sentence at the end), at most 400 characters.
pub fn closing_sentence(answer: &str) -> Option<String> {
    let line = answer
        .lines()
        .map(str::trim)
        .rev()
        .find(|l| !l.is_empty())?;
    let line = line.trim_start_matches(['-', '*', '#', ' ']).trim();
    if line.is_empty() {
        return None;
    }
    let mut s: String = line.chars().take(400).collect();
    if line.chars().count() > 400 {
        s.push('…');
    }
    Some(s)
}

// ---- tool arguments ----

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RequestsListArgs {
    /// `open` (default: open and waiting), `waiting`, `done`, `dropped` or `all`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RequestGetArgs {
    /// Id of the request, e.g. `r12`.
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RequestOpenArgs {
    /// Short German title, e.g. „Tabletten“, „Wertstoffhof Öffnungszeiten“.
    pub title: String,
    /// What comes next, in a few German words.
    pub next_step: String,
    /// Longer free text (details, what the person said).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Archy works on it by herself in the background (starts at once, or at `wake_at`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    /// When it is due: RFC 3339 with offset (e.g. `2026-12-02T15:00:00+01:00`), must lie in the
    /// future. Work it out from the time in the context line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_at: Option<String>,
    /// Text of the reminder Archy says at `wake_at`, in German, addressed to the person, e.g.
    /// „Denk an deine Tabletten.“ Needs `wake_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RequestUpdateArgs {
    pub id: String,
    /// `open`, `waiting` (waiting for the person: put the question into `note`), `done`,
    /// `dropped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
    /// A line for the history (what was found out, a question to the person).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// New due time (RFC 3339, in the future); an empty string clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_at: Option<String>,
    /// New reminder text; an empty string clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RequestCloseArgs {
    pub id: String,
    /// What came out of it, one German sentence (goes into the history).
    pub outcome: String,
    /// True if it is dropped (no longer wanted) rather than done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<bool>,
}

// ---- the store ----

/// The request files. Owned by the hub.
#[derive(Debug)]
pub struct RequestStore {
    dir: PathBuf,
    tz: Tz,
    /// Parsed files by path, with the modification time and size they were read at.
    cache: HashMap<PathBuf, (Option<SystemTime>, u64, Request)>,
    /// runway (step 8): every saved request goes there as well.
    sync: Option<crate::runway::RunwaySync>,
}

impl RequestStore {
    /// `root` is the brain root ([`crate::brain::Brain::root`]): the files are in
    /// `<root>/requests/`.
    pub fn new(root: &Path, tz: Tz) -> Self {
        Self {
            dir: root.join(REQUESTS_DIR),
            tz,
            cache: HashMap::new(),
            sync: None,
        }
    }

    /// Hand every saved request to runway's sync task (step 8).
    pub fn set_sync(&mut self, sync: Option<crate::runway::RunwaySync>) {
        self.sync = sync;
    }

    /// Is runway connected to this store?
    pub fn has_runway(&self) -> bool {
        self.sync.is_some()
    }

    /// Hand the requests that still have to go to runway (after a restart, or runway was away)
    /// to the sync task again. Returns how many.
    pub fn push_pending(&mut self) -> usize {
        let Some(sync) = self.sync.clone() else {
            return 0;
        };
        let pending: Vec<Request> = self
            .list()
            .into_iter()
            .filter(crate::runway::needs_push)
            .collect();
        for r in &pending {
            sync.push(r);
        }
        pending.len()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn tz(&self) -> Tz {
        self.tz
    }

    pub fn path_of(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.md"))
    }

    /// All readable requests, by number (`r2` before `r10`). Unreadable files are skipped with
    /// a warning.
    pub fn list(&mut self) -> Vec<Request> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            self.cache.clear();
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md")
                || crate::brain::skip_conflict(&path)
            {
                continue;
            }
            seen.insert(path.clone());
            if let Some(r) = self.read_cached(&path) {
                out.push(r);
            }
        }
        self.cache.retain(|p, _| seen.contains(p));
        out.sort_by_key(|r| id_number(r.id()).unwrap_or(u64::MAX));
        out
    }

    fn read_cached(&mut self, path: &Path) -> Option<Request> {
        let meta = fs::metadata(path).ok()?;
        let (mtime, len) = (meta.modified().ok(), meta.len());
        if let Some((m, l, r)) = self.cache.get(path)
            && *m == mtime
            && *l == len
            && mtime.is_some()
        {
            return Some(r.clone());
        }
        let text = fs::read_to_string(path).ok()?;
        match Request::parse(&text) {
            Ok(r) => {
                self.cache
                    .insert(path.to_path_buf(), (mtime, len, r.clone()));
                Some(r)
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), "request file not readable: {e}");
                None
            }
        }
    }

    pub fn get(&mut self, id: &str) -> Result<Request, String> {
        let id = id.trim();
        if !valid_id(id) {
            return Err(format!("unknown request {id:?} (ids look like r12)"));
        }
        let path = self.path_of(id);
        if !path.exists() {
            return Err(format!("there is no request {id}"));
        }
        self.read_cached(&path)
            .ok_or_else(|| format!("the file of request {id} is not readable"))
    }

    pub fn save(&mut self, req: &Request) -> Result<(), String> {
        self.save_quiet(req)?;
        if let Some(sync) = &self.sync {
            sync.push(req);
        }
        Ok(())
    }

    /// Save without handing it to runway (the sync task's own bookkeeping).
    pub fn save_quiet(&mut self, req: &Request) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("create {}: {e}", self.dir.display()))?;
        let path = self.path_of(req.id());
        crate::brain::write_atomic(&path, &req.render())?;
        self.cache.remove(&path);
        Ok(())
    }

    /// `r<highest number + 1>`.
    pub fn next_id(&mut self) -> String {
        let max = fs::read_dir(&self.dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        id_number(name.strip_suffix(".md")?)
                    })
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        format!("r{}", max + 1)
    }

    fn future_time(&self, s: &str, now: DateTime<Utc>) -> Result<String, String> {
        let now_local = clock::rfc3339(&now.with_timezone(&self.tz));
        let t = parse_time(s, self.tz)
            .ok_or_else(|| format!("wake_at {s:?} is not a time; use RFC 3339 like {now_local}"))?;
        if t.with_timezone(&Utc) <= now {
            return Err(format!(
                "wake_at {s} is not in the future: it is now {now_local}"
            ));
        }
        Ok(clock::rfc3339(&t.with_timezone(&self.tz)))
    }

    /// `request_open`. Saves the new request; the hub then starts a background run if wanted.
    pub fn open(&mut self, args: &RequestOpenArgs, now: DateTime<Utc>) -> Result<Request, String> {
        let title = args.title.trim();
        if title.is_empty() {
            return Err("a request needs a title".into());
        }
        let wake_at = match args
            .wake_at
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => Some(self.future_time(s, now)?),
            None => None,
        };
        let remind = args
            .remind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if remind.is_some() && wake_at.is_none() {
            return Err("remind needs wake_at (when to remind)".into());
        }
        let stamp = clock::rfc3339(&now.with_timezone(&self.tz));
        let background = args.background.unwrap_or(false);
        let mut req = Request {
            header: Header {
                id: self.next_id(),
                title: title.to_string(),
                state: RequestState::Open,
                created: stamp.clone(),
                updated: stamp,
                next_step: args.next_step.trim().to_string(),
                wake_at,
                remind,
                background,
                session_id: None,
                cost_usd: 0.0,
                runway_uuid: None,
                runway_notes: None,
                tainted: None,
            },
            body: args.body.clone().unwrap_or_default(),
            history: Vec::new(),
        };
        let mut what = String::from("angelegt");
        if background {
            what.push_str(", Archy arbeitet im Hintergrund daran");
        }
        if let Some(r) = &req.header.remind {
            let _ = write!(what, ", Erinnerung „{r}“");
        }
        req.note(now, self.tz, &what);
        self.save(&req)?;
        Ok(req)
    }

    /// `request_update`. Returns the request and whether it turned to `waiting` with a note
    /// (a question to the person).
    pub fn update(
        &mut self,
        args: &RequestUpdateArgs,
        now: DateTime<Utc>,
    ) -> Result<(Request, Option<String>), String> {
        let mut req = self.get(&args.id)?;
        let mut changes = Vec::new();
        let mut question = None;
        if let Some(s) = args.state.as_deref().filter(|s| !s.trim().is_empty()) {
            let state = RequestState::parse(s)
                .ok_or_else(|| format!("unknown state {s:?}: open, waiting, done or dropped"))?;
            if state != req.header.state {
                req.header.state = state;
                changes.push(format!("Status {}", state.german()));
            }
        }
        if let Some(n) = &args.next_step {
            req.header.next_step = n.trim().to_string();
            changes.push(format!("nächster Schritt: {}", n.trim()));
        }
        if let Some(w) = &args.wake_at {
            if w.trim().is_empty() {
                req.header.wake_at = None;
                changes.push("kein Termin mehr".into());
            } else {
                let t = self.future_time(w, now)?;
                changes.push(format!("fällig {}", short_time(&t, self.tz)));
                req.header.wake_at = Some(t);
            }
        }
        if let Some(r) = &args.remind {
            let r = r.trim();
            req.header.remind = (!r.is_empty()).then(|| r.to_string());
            changes.push(if r.is_empty() {
                "keine Erinnerung mehr".into()
            } else {
                format!("Erinnerung „{r}“")
            });
        }
        if req.header.remind.is_some() && req.header.wake_at.is_none() && args.remind.is_some() {
            return Err("remind needs wake_at (when to remind)".into());
        }
        if let Some(note) = args
            .note
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            if req.header.state == RequestState::Waiting {
                question = Some(note.to_string());
                changes.push(format!("Frage: {note}"));
            } else {
                changes.push(note.to_string());
            }
        }
        if changes.is_empty() {
            return Err(
                "nothing to change (give state, next_step, note, wake_at or remind)".into(),
            );
        }
        req.note(now, self.tz, &changes.join("; "));
        self.save(&req)?;
        Ok((req, question))
    }

    /// `request_close`.
    pub fn close(
        &mut self,
        args: &RequestCloseArgs,
        now: DateTime<Utc>,
    ) -> Result<Request, String> {
        let mut req = self.get(&args.id)?;
        let dropped = args.dropped.unwrap_or(false);
        req.header.state = if dropped {
            RequestState::Dropped
        } else {
            RequestState::Done
        };
        req.header.wake_at = None;
        let outcome = args.outcome.trim();
        req.note(
            now,
            self.tz,
            &format!(
                "{}{}",
                if dropped { "verworfen" } else { "erledigt" },
                if outcome.is_empty() {
                    String::new()
                } else {
                    format!(": {outcome}")
                }
            ),
        );
        self.save(&req)?;
        Ok(req)
    }

    /// Text of `requests_list`.
    pub fn list_text(&mut self, state: Option<&str>) -> Result<String, String> {
        let filter = state.map(str::trim).filter(|s| !s.is_empty());
        let wanted: Box<dyn Fn(RequestState) -> bool> = match filter {
            None => Box::new(RequestState::is_active),
            Some(s) if s.eq_ignore_ascii_case("all") => Box::new(|_| true),
            Some(s) => {
                let st = RequestState::parse(s).ok_or_else(|| {
                    format!("unknown state {s:?}: open, waiting, done, dropped or all")
                })?;
                if st == RequestState::Open {
                    Box::new(RequestState::is_active)
                } else {
                    Box::new(move |x| x == st)
                }
            }
        };
        let tz = self.tz;
        let lines: Vec<String> = self
            .list()
            .into_iter()
            .filter(|r| wanted(r.header.state))
            .map(|r| r.summary(tz))
            .collect();
        if lines.is_empty() {
            return Ok(match filter {
                None => "No open requests.".into(),
                Some(s) => format!("No requests ({s})."),
            });
        }
        Ok(lines.join("\n"))
    }
}

/// `2026-12-02 15:00` from an RFC 3339 time.
fn short_time(rfc: &str, tz: Tz) -> String {
    DateTime::parse_from_rfc3339(rfc)
        .map(|t| t.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| rfc.to_string())
}

fn id_number(id: &str) -> Option<u64> {
    id.strip_prefix('r')?.parse().ok()
}

/// Ids are `r<number>` (no paths).
pub fn valid_id(id: &str) -> bool {
    id_number(id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Europe::Berlin;

    fn at(h: u32, m: u32) -> DateTime<Utc> {
        Berlin
            .with_ymd_and_hms(2026, 12, 2, h, m, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn store() -> (tempfile::TempDir, RequestStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = RequestStore::new(dir.path(), Berlin);
        (dir, s)
    }

    fn open(s: &mut RequestStore, title: &str, now: DateTime<Utc>) -> Request {
        s.open(
            &RequestOpenArgs {
                title: title.into(),
                next_step: "machen".into(),
                ..Default::default()
            },
            now,
        )
        .unwrap()
    }

    #[test]
    fn file_roundtrip_and_hand_edits() {
        let (_d, mut s) = store();
        let r = s
            .open(
                &RequestOpenArgs {
                    title: "Tabletten".into(),
                    next_step: "erinnern".into(),
                    body: Some("Emma will um drei erinnert werden.".into()),
                    wake_at: Some("2026-12-02T15:00:00+01:00".into()),
                    remind: Some("Denk an deine Tabletten.".into()),
                    ..Default::default()
                },
                at(14, 58),
            )
            .unwrap();
        assert_eq!(r.id(), "r1");
        let text = fs::read_to_string(s.path_of("r1")).unwrap();
        assert!(text.starts_with("+++\nid = \"r1\"\n"), "{text}");
        assert!(
            text.contains("wake_at = \"2026-12-02T15:00:00+01:00\""),
            "{text}"
        );
        assert!(text.contains("\nEmma will um drei erinnert werden.\n\n## Verlauf\n- 2026-12-02 14:58 — angelegt, Erinnerung „Denk an deine Tabletten.“\n"), "{text}");
        assert_eq!(Request::parse(&text).unwrap(), r);
        // the person edits the title by hand: read again
        fs::write(s.path_of("r1"), text.replace("Tabletten\"", "Pillen\"")).unwrap();
        assert_eq!(s.get("r1").unwrap().header.title, "Pillen");
        assert_eq!(open(&mut s, "Zwei", at(15, 0)).id(), "r2");
    }

    #[test]
    fn syncthing_conflict_copies_are_not_requests() {
        let (_d, mut s) = store();
        let r = open(&mut s, "Eins", at(14, 0));
        let text = fs::read_to_string(s.path_of(r.id())).unwrap();
        fs::write(
            s.dir().join("r1.sync-conflict-20261203-101500-ABCDEF7.md"),
            text.replace("Eins", "Konflikt"),
        )
        .unwrap();
        let all = s.list();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].header.title, "Eins");
        assert_eq!(s.next_id(), "r2");
    }

    #[test]
    fn wake_at_must_be_in_the_future_and_remind_needs_it() {
        let (_d, mut s) = store();
        let e = s
            .open(
                &RequestOpenArgs {
                    title: "x".into(),
                    wake_at: Some("2026-12-02T14:00:00+01:00".into()),
                    ..Default::default()
                },
                at(14, 58),
            )
            .unwrap_err();
        assert!(
            e.contains("not in the future") && e.contains("2026-12-02T14:58:00+01:00"),
            "{e}"
        );
        let e = s
            .open(
                &RequestOpenArgs {
                    title: "x".into(),
                    remind: Some("hallo".into()),
                    ..Default::default()
                },
                at(14, 58),
            )
            .unwrap_err();
        assert!(e.contains("remind needs wake_at"), "{e}");
        // local time without offset is the machine's zone
        let r = s
            .open(
                &RequestOpenArgs {
                    title: "x".into(),
                    wake_at: Some("2026-12-02T15:30".into()),
                    ..Default::default()
                },
                at(14, 58),
            )
            .unwrap();
        assert_eq!(
            r.header.wake_at.as_deref(),
            Some("2026-12-02T15:30:00+01:00")
        );
    }

    #[test]
    fn update_close_and_lists() {
        let (_d, mut s) = store();
        open(&mut s, "Wertstoffhof", at(10, 0));
        open(&mut s, "Steuer", at(10, 1));
        let (r, q) = s
            .update(
                &RequestUpdateArgs {
                    id: "r1".into(),
                    state: Some("waiting".into()),
                    note: Some("Welcher Wertstoffhof?".into()),
                    ..Default::default()
                },
                at(10, 5),
            )
            .unwrap();
        assert_eq!(r.header.state, RequestState::Waiting);
        assert_eq!(q.as_deref(), Some("Welcher Wertstoffhof?"));
        assert!(
            r.history
                .last()
                .unwrap()
                .contains("Status wartet; Frage: Welcher Wertstoffhof?")
        );
        assert!(
            s.update(
                &RequestUpdateArgs {
                    id: "r1".into(),
                    ..Default::default()
                },
                at(10, 6)
            )
            .is_err()
        );
        s.close(
            &RequestCloseArgs {
                id: "r2".into(),
                outcome: "abgegeben".into(),
                dropped: None,
            },
            at(11, 0),
        )
        .unwrap();
        let open_list = s.list_text(None).unwrap();
        assert!(
            open_list.starts_with("r1 [waiting] Wertstoffhof"),
            "{open_list}"
        );
        assert!(!open_list.contains("Steuer"));
        assert!(
            s.list_text(Some("all"))
                .unwrap()
                .contains("r2 [done] Steuer")
        );
        assert!(s.list_text(Some("done")).unwrap().contains("Steuer"));
        assert!(s.list_text(Some("bogus")).is_err());
        assert!(s.get("../etc/passwd").is_err());
        assert!(s.get("r9").is_err());
    }

    #[test]
    fn due_and_missed() {
        let (_d, mut s) = store();
        let mut args = RequestOpenArgs {
            title: "Tabletten".into(),
            wake_at: Some("2026-12-02T15:00:00+01:00".into()),
            remind: Some("Denk an deine Tabletten.".into()),
            ..Default::default()
        };
        s.open(&args, at(14, 0)).unwrap();
        args.remind = None;
        args.background = Some(true);
        args.wake_at = Some("2026-12-02T15:10:00+01:00".into());
        s.open(&args, at(14, 0)).unwrap();
        let all = s.list();
        let none = HashSet::new();
        assert!(due(&all, at(14, 59), &none).is_empty());
        let d = due(&all, at(15, 0), &none);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].remind.as_deref(), Some("Denk an deine Tabletten."));
        let d = due(&all, at(16, 0), &none);
        assert_eq!(
            d.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            ["r1", "r2"]
        );
        assert!(d[1].background);
        let busy: HashSet<String> = ["r2".to_string()].into();
        assert_eq!(due(&all, at(16, 0), &busy).len(), 1);

        let w = all[0].wake_at().unwrap();
        assert_eq!(missed_prefix(w, at(15, 0), Berlin), None);
        assert_eq!(missed_prefix(w, at(15, 1), Berlin), None);
        assert_eq!(
            missed_prefix(w, at(15, 2), Berlin).as_deref(),
            Some("Eigentlich um 15 Uhr:")
        );
        let next_day = at(9, 0) + chrono::Duration::days(1);
        assert_eq!(
            missed_prefix(w, next_day, Berlin).as_deref(),
            Some("Eigentlich gestern um 15 Uhr:")
        );
        let w2 = parse_time("2026-11-28T08:30:00+01:00", Berlin).unwrap();
        assert_eq!(
            missed_prefix(w2, at(9, 0), Berlin).as_deref(),
            Some("Eigentlich am 28.11. um 8:30 Uhr:")
        );
    }

    #[test]
    fn interrupted_runs_and_closing_sentence() {
        let (_d, mut s) = store();
        let mut r = open(&mut s, "x", at(10, 0));
        assert!(!r.run_interrupted());
        r.note(at(10, 1), Berlin, RUN_STARTED);
        assert!(r.run_interrupted());
        r.note(at(10, 2), Berlin, "Notiz");
        assert!(r.run_interrupted());
        r.note(at(10, 3), Berlin, &format!("{RUN_DONE} (0.10 $): fertig"));
        assert!(!r.run_interrupted());
        assert_eq!(
            closing_sentence("Ich habe nachgesehen.\n\nDer Hof hat samstags bis 14 Uhr offen.\n")
                .as_deref(),
            Some("Der Hof hat samstags bis 14 Uhr offen.")
        );
        assert_eq!(closing_sentence("  \n"), None);
        let p = background_prompt(&r);
        assert!(
            p.contains("request_update(id=\"r1\"") && p.contains("## Verlauf"),
            "{p}"
        );
    }
}
