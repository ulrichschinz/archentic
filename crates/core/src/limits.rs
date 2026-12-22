//! Limits (Grenzen, step 7b): every time one of Archy's limits bites, it is written down and the
//! surface is told, so the person gets a feeling for where the limits should be.
//!
//! `<data dir>/limits.jsonl`, one line per hit, appended: `ts` (RFC 3339, local), `limit` (one of
//! [`NAMES`]), `value` (the limit), `wanted` (what would have been needed, if known), `lane`,
//! `request_id?`, `turn_id?`, `detail` (one German sentence), and `noticed` (true when the
//! person was told about this hit).
//!
//! The person is told with a `notice` of `kind = "limit"`: „Grenze erreicht: <detail>“, at most
//! one per limit and hour ([`NOTICE_EVERY`]); further hits only go into the file. Limits about
//! money are `normal` (spoken), all others `low` — shown, not spoken.

use std::{
    collections::HashMap,
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use protocol::{Lane, NoticePriority};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock;

pub const LIMITS_FILE: &str = "limits.jsonl";
/// At most one notice per limit in this time.
pub const NOTICE_EVERY: chrono::Duration = chrono::Duration::hours(1);
/// How a limit notice starts.
pub const NOTICE_PREFIX: &str = "Grenze erreicht:";

/// The budget of one background run is used up.
pub const BACKGROUND_BUDGET_USD: &str = "background_budget_usd";
/// The money of all background runs of the day is used up.
pub const BACKGROUND_DAILY_USD: &str = "background_daily_usd";
/// A background run had to wait for a free place (`wanted` = seconds it waited).
pub const BACKGROUND_PARALLEL: &str = "background_parallel";
/// The budget of the nightly look back is used up.
pub const DREAM_BUDGET_USD: &str = "dream_budget_usd";
/// The budget of the morning run of the Mappe is used up.
pub const MAPPE_MORNING_BUDGET_USD: &str = "mappe_morning_budget_usd";
/// A tool is not allowed in the lane (`value` = the tool).
pub const LANE_TOOL_DENIED: &str = "lane_tool_denied";
/// Something that leaves the machine or needs the person was wanted in a lane.
pub const LANE_OUTSIDE_DENIED: &str = "lane_outside_denied";
/// A background run wanted to wake itself earlier than allowed.
pub const BACKGROUND_SELF_WAKE: &str = "background_self_wake";
/// The memory was shortened for the context.
pub const MEMORY_CONTEXT_CHARS: &str = "memory_context_chars";
/// More cards, choices or pictures than the stage holds.
pub const STAGE_LIMITS: &str = "stage_limits";
/// A confirmation got no answer in time.
pub const CONFIRM_TIMEOUT: &str = "confirm_timeout";
/// The main session reached the size for a fresh start.
pub const SESSION_TOKENS: &str = "session_tokens";
/// A Syncthing conflict copy in the brain folder was skipped (`value` = the file).
pub const BRAIN_CONFLICT: &str = "brain_conflict";

/// Every limit that is recorded (the names are fixed, see docs/project/contracts/step7b-contract.md).
pub const NAMES: [&str; 13] = [
    BACKGROUND_BUDGET_USD,
    BACKGROUND_DAILY_USD,
    BACKGROUND_PARALLEL,
    DREAM_BUDGET_USD,
    MAPPE_MORNING_BUDGET_USD,
    LANE_TOOL_DENIED,
    LANE_OUTSIDE_DENIED,
    BACKGROUND_SELF_WAKE,
    MEMORY_CONTEXT_CHARS,
    STAGE_LIMITS,
    CONFIRM_TIMEOUT,
    SESSION_TOKENS,
    BRAIN_CONFLICT,
];

/// How the person hears of a limit: money `normal` (spoken), everything else `low` (shown only).
pub fn priority(limit: &str) -> NoticePriority {
    if limit.ends_with("_usd") {
        NoticePriority::Normal
    } else {
        NoticePriority::Low
    }
}

/// „Grenze erreicht: <detail>“
pub fn notice_text(detail: &str) -> String {
    format!("{NOTICE_PREFIX} {}", detail.trim())
}

/// A limit that bit, as the place that noticed it describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitHit {
    /// One of [`NAMES`].
    pub limit: String,
    /// The limit itself (a number, or e.g. the tool that is not allowed).
    pub value: Value,
    /// What would have been needed, if known.
    pub wanted: Option<Value>,
    pub lane: Lane,
    pub request_id: Option<String>,
    pub turn_id: Option<String>,
    /// One German sentence for the person.
    pub detail: String,
}

impl LimitHit {
    pub fn new(
        limit: &str,
        value: impl Into<Value>,
        lane: Lane,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            limit: limit.to_string(),
            value: value.into(),
            wanted: None,
            lane,
            request_id: None,
            turn_id: None,
            detail: detail.into(),
        }
    }

    pub fn wanted(mut self, wanted: impl Into<Value>) -> Self {
        self.wanted = Some(wanted.into());
        self
    }

    pub fn request(mut self, request_id: Option<String>) -> Self {
        self.request_id = request_id;
        self
    }

    pub fn turn(mut self, turn_id: Option<String>) -> Self {
        self.turn_id = turn_id;
        self
    }
}

/// One line of `limits.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LimitEntry {
    /// RFC 3339 with the machine's offset.
    pub ts: String,
    pub limit: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wanted: Option<Value>,
    #[serde(default)]
    pub lane: Lane,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub detail: String,
    /// The person was told about this hit (a `notice`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub noticed: bool,
}

impl LimitEntry {
    pub fn time(&self) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(&self.ts)
            .ok()
            .map(|t| t.with_timezone(&Utc))
    }
}

/// How the person is told about a hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tell {
    /// A notice of its own, if none of this limit was told within [`NOTICE_EVERY`].
    Rated,
    /// The caller tells it itself in any case (e.g. with a question about the request); it
    /// counts for the rate.
    ByCaller,
    /// Only into the file.
    FileOnly,
}

/// The file and the memory of when each limit was last told. Owned by the hub.
#[derive(Debug)]
pub struct Limits {
    path: PathBuf,
    tz: Tz,
    last_notice: HashMap<String, DateTime<Utc>>,
}

impl Limits {
    /// Reads when each limit was last told from the file, so a restart of the core does not
    /// tell them again within the hour.
    pub fn new(data_dir: &Path, tz: Tz) -> Self {
        let path = data_dir.join(LIMITS_FILE);
        let mut last_notice = HashMap::new();
        for e in read_file(&path) {
            if e.noticed
                && let Some(t) = e.time()
            {
                last_notice.insert(e.limit, t);
            }
        }
        Self {
            path,
            tz,
            last_notice,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Would a notice of `limit` be told now (none within the last hour)?
    pub fn notice_due(&self, limit: &str, now: DateTime<Utc>) -> bool {
        self.last_notice
            .get(limit)
            .is_none_or(|t| now - *t >= NOTICE_EVERY || *t > now)
    }

    /// Write the hit down. Returns the entry; `entry.noticed` says whether the person is to be
    /// told now (with [`Tell::Rated`]: the caller queues the notice).
    pub fn record(&mut self, hit: LimitHit, tell: Tell, now: DateTime<Utc>) -> LimitEntry {
        let noticed = match tell {
            Tell::Rated => self.notice_due(&hit.limit, now),
            Tell::ByCaller => true,
            Tell::FileOnly => false,
        };
        if noticed {
            self.last_notice.insert(hit.limit.clone(), now);
        }
        let entry = LimitEntry {
            ts: clock::rfc3339(&now.with_timezone(&self.tz)),
            limit: hit.limit,
            value: hit.value,
            wanted: hit.wanted,
            lane: hit.lane,
            request_id: hit.request_id,
            turn_id: hit.turn_id,
            detail: hit.detail.trim().to_string(),
            noticed,
        };
        if let Err(e) = append(&self.path, &entry) {
            tracing::warn!(path = %self.path.display(), "cannot write the limit: {e}");
        }
        entry
    }
}

fn append(path: &Path, entry: &LimitEntry) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
    line.push('\n');
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

fn read_file(path: &Path) -> Vec<LimitEntry> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// The hits in `(since, until]`, oldest first (missing file = none; unreadable lines are
/// skipped).
pub fn read(
    data_dir: &Path,
    since: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
) -> Vec<LimitEntry> {
    read_file(&data_dir.join(LIMITS_FILE))
        .into_iter()
        .filter(|e| match e.time() {
            Some(t) => since.is_none_or(|s| t > s) && until.is_none_or(|u| t <= u),
            None => since.is_none() && until.is_none(),
        })
        .collect()
}

/// One limit over a span: how often, when last, its value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LimitSummary {
    pub limit: String,
    pub hits: usize,
    /// Time of the last hit (RFC 3339).
    pub last: String,
    /// The limit's value at the last hit.
    pub value: Value,
    /// The largest `wanted` that is a number, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_max: Option<f64>,
    /// The sentence of the last hit.
    pub last_detail: String,
}

/// Per limit, in the order of [`NAMES`] (unknown names after them, by name).
pub fn summarize(entries: &[LimitEntry]) -> Vec<LimitSummary> {
    let mut by: Vec<LimitSummary> = Vec::new();
    for e in entries {
        let wanted = e.wanted.as_ref().and_then(Value::as_f64);
        match by.iter_mut().find(|s| s.limit == e.limit) {
            Some(s) => {
                s.hits += 1;
                s.last = e.ts.clone();
                s.value = e.value.clone();
                s.last_detail = e.detail.clone();
                s.wanted_max = match (s.wanted_max, wanted) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
            None => by.push(LimitSummary {
                limit: e.limit.clone(),
                hits: 1,
                last: e.ts.clone(),
                value: e.value.clone(),
                wanted_max: wanted,
                last_detail: e.detail.clone(),
            }),
        }
    }
    let rank = |l: &str| NAMES.iter().position(|n| *n == l).unwrap_or(NAMES.len());
    by.sort_by(|a, b| {
        rank(&a.limit)
            .cmp(&rank(&b.limit))
            .then(a.limit.cmp(&b.limit))
    });
    by
}

/// A value for a line of text: strings without quotes, numbers short.
pub fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 => format!("{f:.0}"),
            Some(f) if f.fract() != 0.0 => format!("{f:.2}"),
            _ => n.to_string(),
        },
        Value::Null => "-".into(),
        other => other.to_string(),
    }
}

fn short_time(ts: &str) -> String {
    // `2026-12-03T14:05:09+01:00` → `2026-12-03 14:05`
    match ts.split_once('T') {
        Some((d, t)) if t.len() >= 5 => format!("{d} {}", &t[..5]),
        _ => ts.to_string(),
    }
}

/// German lines for the dream („Grenzen des Tages“): one per limit. Empty when there were none.
pub fn report_lines(entries: &[LimitEntry]) -> String {
    let mut out = String::new();
    for s in summarize(entries) {
        let _ = write!(
            out,
            "- {}: {}-mal, Wert {}",
            s.limit,
            s.hits,
            value_text(&s.value)
        );
        if let Some(w) = s.wanted_max {
            let _ = write!(out, ", gebraucht bis {}", value_text(&serde_json::json!(w)));
        }
        let _ = writeln!(out, ", zuletzt {}: {}", short_time(&s.last), s.last_detail);
    }
    out.trim_end().to_string()
}

/// Arguments of the `limits` tool.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct LimitsArgs {
    /// Only hits since then: RFC 3339, `YYYY-MM-DD`, `YYYY-MM-DD HH:MM` (local time) or `<n>h` /
    /// `<n>d` ago. Without it: the last 24 hours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
}

/// The answer of the `limits` tool: per limit the number of hits, the last one and the value.
pub fn tool_text(
    data_dir: &Path,
    since: Option<&str>,
    now: DateTime<Tz>,
) -> Result<String, String> {
    let since_ms = match since.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => crate::dream::parse_since(s, now)?,
        None => (now - chrono::Duration::hours(24))
            .timestamp_millis()
            .max(0) as u64,
    };
    let from = DateTime::<Utc>::from_timestamp_millis(since_ms as i64);
    // `since` itself counts here (in `read` it does not)
    let entries = read(
        data_dir,
        from.map(|t| t - chrono::Duration::milliseconds(1)),
        None,
    );
    let since_text = from
        .map(|t| clock::rfc3339(&t.with_timezone(&now.timezone())))
        .unwrap_or_default();
    if entries.is_empty() {
        return Ok(format!("No limit was hit since {since_text}."));
    }
    let mut out = format!(
        "Limits hit since {since_text} ({} hits; file {LIMITS_FILE} in the data directory). Tell \
         the person in plain German which ones and how often, not the names:\n",
        entries.len()
    );
    for s in summarize(&entries) {
        let _ = write!(
            out,
            "- {}: {} hit(s), value {}",
            s.limit,
            s.hits,
            value_text(&s.value)
        );
        if let Some(w) = s.wanted_max {
            let _ = write!(out, ", wanted up to {}", value_text(&serde_json::json!(w)));
        }
        let _ = writeln!(out, ", last {}: {}", short_time(&s.last), s.last_detail);
    }
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;

    use super::*;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 3, 9, 0, 0).unwrap()
    }

    fn hit(limit: &str) -> LimitHit {
        LimitHit::new(limit, 3, Lane::Background, "Ein Lauf musste warten.")
    }

    #[test]
    fn one_notice_per_limit_and_hour_everything_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let tz = chrono_tz::Europe::Berlin;
        let mut l = Limits::new(dir.path(), tz);
        let m = chrono::Duration::minutes;
        assert!(
            l.record(hit(BACKGROUND_PARALLEL), Tell::Rated, t0())
                .noticed
        );
        assert!(
            !l.record(hit(BACKGROUND_PARALLEL), Tell::Rated, t0() + m(10))
                .noticed
        );
        // another limit has its own hour
        assert!(
            l.record(hit(LANE_TOOL_DENIED), Tell::Rated, t0() + m(11))
                .noticed
        );
        assert!(
            !l.record(hit(BACKGROUND_PARALLEL), Tell::Rated, t0() + m(59))
                .noticed
        );
        assert!(
            l.record(hit(BACKGROUND_PARALLEL), Tell::Rated, t0() + m(60))
                .noticed
        );
        // told by the caller counts for the hour; file only does not
        assert!(
            l.record(hit(CONFIRM_TIMEOUT), Tell::ByCaller, t0() + m(61))
                .noticed
        );
        assert!(
            !l.record(hit(CONFIRM_TIMEOUT), Tell::Rated, t0() + m(62))
                .noticed
        );
        assert!(
            !l.record(hit(STAGE_LIMITS), Tell::FileOnly, t0() + m(63))
                .noticed
        );
        assert!(
            l.record(hit(STAGE_LIMITS), Tell::Rated, t0() + m(64))
                .noticed
        );

        let all = read(dir.path(), None, None);
        assert_eq!(all.len(), 9);
        assert_eq!(all[0].ts, "2026-12-03T10:00:00+01:00");
        assert_eq!(all[0].value, json!(3));
        assert_eq!(all[0].lane, Lane::Background);
        let text = fs::read_to_string(dir.path().join(LIMITS_FILE)).unwrap();
        let first: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(first["limit"], "background_parallel");
        assert_eq!(first["lane"], "background");
        assert_eq!(first["detail"], "Ein Lauf musste warten.");
        assert!(first.get("wanted").is_none() && first.get("request_id").is_none());

        // a restart keeps the hour
        let mut again = Limits::new(dir.path(), tz);
        assert!(!again.notice_due(STAGE_LIMITS, t0() + m(70)));
        assert!(
            !again
                .record(hit(BACKGROUND_PARALLEL), Tell::Rated, t0() + m(90))
                .noticed
        );
        assert!(again.notice_due(BACKGROUND_PARALLEL, t0() + m(121)));
    }

    #[test]
    fn money_is_spoken_the_rest_only_shown() {
        for n in NAMES {
            let p = priority(n);
            if [
                BACKGROUND_BUDGET_USD,
                BACKGROUND_DAILY_USD,
                DREAM_BUDGET_USD,
                MAPPE_MORNING_BUDGET_USD,
            ]
            .contains(&n)
            {
                assert_eq!(p, NoticePriority::Normal, "{n}");
            } else {
                assert_eq!(p, NoticePriority::Low, "{n}");
            }
        }
        assert_eq!(notice_text(" Zu viel. "), "Grenze erreicht: Zu viel.");
    }

    #[test]
    fn summary_since_and_texts() {
        let dir = tempfile::tempdir().unwrap();
        let tz = chrono_tz::Europe::Berlin;
        let mut l = Limits::new(dir.path(), tz);
        let h = chrono::Duration::hours;
        l.record(
            LimitHit::new(
                LANE_TOOL_DENIED,
                "Bash",
                Lane::Dream,
                "Bash ist nachts nicht erlaubt.",
            )
            .turn(Some("t1".into())),
            Tell::Rated,
            t0(),
        );
        l.record(
            hit(BACKGROUND_PARALLEL)
                .wanted(12)
                .request(Some("r4".into())),
            Tell::Rated,
            t0() + h(2),
        );
        l.record(
            hit(BACKGROUND_PARALLEL).wanted(40.5),
            Tell::Rated,
            t0() + h(3),
        );
        let all = read(dir.path(), None, None);
        let s = summarize(&all);
        assert_eq!(
            s.iter()
                .map(|x| (x.limit.as_str(), x.hits))
                .collect::<Vec<_>>(),
            [("background_parallel", 2), ("lane_tool_denied", 1)]
        );
        assert_eq!(s[0].wanted_max, Some(40.5));
        assert_eq!(s[0].last, "2026-12-03T13:00:00+01:00");
        assert_eq!(s[1].value, json!("Bash"));
        // since is exclusive, until inclusive
        assert_eq!(read(dir.path(), Some(t0()), None).len(), 2);
        assert_eq!(read(dir.path(), Some(t0()), Some(t0() + h(2))).len(), 1);
        assert!(read(&dir.path().join("missing"), None, None).is_empty());

        let lines = report_lines(&all);
        assert_eq!(
            lines,
            "- background_parallel: 2-mal, Wert 3, gebraucht bis 40.50, zuletzt 2026-12-03 13:00: Ein Lauf musste warten.\n\
             - lane_tool_denied: 1-mal, Wert Bash, zuletzt 2026-12-03 10:00: Bash ist nachts nicht erlaubt."
        );
        assert_eq!(report_lines(&[]), "");

        let now = (t0() + h(4)).with_timezone(&tz);
        let text = tool_text(dir.path(), None, now).unwrap();
        assert!(text.contains("(3 hits;"), "{text}");
        assert!(text.contains("- background_parallel: 2 hit(s), value 3, wanted up to 40.50"));
        assert!(tool_text(dir.path(), Some("neulich"), now).is_err());
        let text = tool_text(dir.path(), Some("1h"), now).unwrap();
        assert!(
            text.contains("(1 hits;") && !text.contains("lane_tool_denied"),
            "{text}"
        );
        let text = tool_text(dir.path(), Some("2026-12-04"), now).unwrap();
        assert!(text.starts_with("No limit was hit since"), "{text}");
    }
}
