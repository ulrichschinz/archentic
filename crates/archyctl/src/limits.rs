//! `archyctl limits`: the limits Agent Archy ran into (step 7b), from `limits.jsonl` in the data
//! directory (written by the core, one line per hit: `ts`, `limit`, `value`, `wanted?`, `lane`,
//! `request_id?`, `turn_id?`, `detail`, `noticed?`). Per limit: number of hits, last hit, value.

use std::{fmt::Write as _, path::Path, path::PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, TimeZone};
use serde::Serialize;
use serde_json::Value;

pub const LIMITS_FILE: &str = "limits.jsonl";

pub fn limits_path() -> PathBuf {
    crate::timings::data_dir().join(LIMITS_FILE)
}

/// The time of `--since`: RFC 3339, `YYYY-MM-DD`, `YYYY-MM-DD HH:MM` (local time) or `90m`,
/// `24h`, `7d` ago.
pub fn parse_since(s: &str, now: DateTime<Local>) -> Result<DateTime<Local>> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Local));
    }
    for fmt in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, fmt)
            && let Some(t) = Local.from_local_datetime(&n).earliest()
        {
            return Ok(t);
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d")
        && let Some(t) = Local
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap_or_default())
            .earliest()
    {
        return Ok(t);
    }
    if let Some(unit) = s.chars().last()
        && let Ok(n) = s[..s.len() - unit.len_utf8()].trim().parse::<i64>()
        && n >= 0
    {
        let d = match unit.to_ascii_lowercase() {
            'm' => Some(Duration::minutes(n)),
            'h' => Some(Duration::hours(n)),
            'd' => Some(Duration::days(n)),
            _ => None,
        };
        if let Some(d) = d {
            return Ok(now - d);
        }
    }
    anyhow::bail!(
        "cannot read the time {s:?} (RFC 3339, YYYY-MM-DD, \"YYYY-MM-DD HH:MM\", 90m, 24h, 7d)"
    )
}

fn entry_time(e: &Value) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(e["ts"].as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Local))
}

/// The hits at or after `since`, oldest first. A missing file has none; unreadable lines are
/// skipped.
pub fn read(path: &Path, since: Option<DateTime<Local>>) -> Result<Vec<Value>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e["limit"].is_string())
        .filter(|e| match since {
            Some(s) => entry_time(e).is_some_and(|t| t >= s),
            None => true,
        })
        .collect())
}

/// One limit: how often, when last, its value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub limit: String,
    pub hits: usize,
    /// Time of the last hit (RFC 3339, as in the file).
    pub last: String,
    /// The limit's value at the last hit.
    pub value: Value,
    /// The largest `wanted` that is a number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_max: Option<f64>,
    /// How many of the hits the person was told about.
    pub noticed: usize,
    /// The sentence of the last hit.
    pub last_detail: String,
}

/// Per limit, the one hit most recently first.
pub fn summarize(entries: &[Value]) -> Vec<Summary> {
    let mut by: Vec<Summary> = Vec::new();
    for e in entries {
        let limit = e["limit"].as_str().unwrap_or_default().to_string();
        let wanted = e["wanted"].as_f64();
        let noticed = usize::from(e["noticed"].as_bool().unwrap_or(false));
        let last = e["ts"].as_str().unwrap_or_default().to_string();
        let detail = e["detail"].as_str().unwrap_or_default().to_string();
        match by.iter_mut().find(|s| s.limit == limit) {
            Some(s) => {
                s.hits += 1;
                s.noticed += noticed;
                s.last = last;
                s.value = e["value"].clone();
                s.last_detail = detail;
                s.wanted_max = match (s.wanted_max, wanted) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
            None => by.push(Summary {
                limit,
                hits: 1,
                last,
                value: e["value"].clone(),
                wanted_max: wanted,
                noticed,
                last_detail: detail,
            }),
        }
    }
    by.sort_by(|a, b| b.last.cmp(&a.last).then(a.limit.cmp(&b.limit)));
    by
}

fn value_text(v: &Value) -> String {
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

fn local_short(rfc: &str) -> String {
    DateTime::parse_from_rfc3339(rfc)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| rfc.to_string())
}

/// The table for the terminal.
pub fn table(summaries: &[Summary]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<22} {:>5}  {:<16}  {:<12}  wanted up to",
        "limit", "hits", "last", "value"
    );
    for s in summaries {
        let wanted = s
            .wanted_max
            .map(|w| value_text(&serde_json::json!(w)))
            .unwrap_or_else(|| "-".into());
        let _ = writeln!(
            out,
            "{:<22} {:>5}  {:<16}  {:<12}  {wanted}",
            s.limit,
            s.hits,
            local_short(&s.last),
            value_text(&s.value)
        );
        let _ = writeln!(out, "  {}", s.last_detail);
    }
    out
}

/// `--json`: `{file, since, limits: [summary], entries: [the hits]}`.
pub fn json(path: &Path, since: Option<DateTime<Local>>, entries: Vec<Value>) -> Value {
    serde_json::json!({
        "file": path.display().to_string(),
        "since": since.map(|t| t.to_rfc3339()),
        "limits": summarize(&entries),
        "entries": entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: &str = r#"{"ts":"2026-12-02T10:00:00+01:00","limit":"background_parallel","value":3,"wanted":12,"lane":"background","request_id":"r4","detail":"Die Arbeit an „Vier“ musste 12 Sekunden warten.","noticed":true}
not json
{"ts":"2026-12-02T11:00:00+01:00","limit":"lane_tool_denied","value":"WebSearch","lane":"dream","detail":"Im nächtlichen Rückblick ist das Werkzeug WebSearch nicht erlaubt."}
{"ts":"2026-12-02T12:00:00+01:00","limit":"background_parallel","value":3,"wanted":95,"lane":"background","detail":"Ein Lauf musste 2 Minuten warten."}
"#;

    #[test]
    fn summary_table_and_since() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LIMITS_FILE);
        std::fs::write(&path, LINES).unwrap();
        let all = read(&path, None).unwrap();
        assert_eq!(all.len(), 3);
        let s = summarize(&all);
        assert_eq!(
            s.iter()
                .map(|x| (x.limit.as_str(), x.hits))
                .collect::<Vec<_>>(),
            [("background_parallel", 2), ("lane_tool_denied", 1)]
        );
        assert_eq!(s[0].wanted_max, Some(95.0));
        assert_eq!(s[0].noticed, 1);
        assert_eq!(s[0].last_detail, "Ein Lauf musste 2 Minuten warten.");
        let t = table(&s);
        assert!(t.contains("background_parallel"), "{t}");
        assert!(t.contains("WebSearch"), "{t}");
        assert!(t.contains("  95\n"), "{t}");

        let since = DateTime::parse_from_rfc3339("2026-12-02T11:00:00+01:00")
            .unwrap()
            .with_timezone(&Local);
        assert_eq!(read(&path, Some(since)).unwrap().len(), 2);
        let j = json(&path, Some(since), read(&path, Some(since)).unwrap());
        assert_eq!(j["limits"].as_array().unwrap().len(), 2);
        assert_eq!(j["entries"][0]["limit"], "lane_tool_denied");
        assert!(read(&dir.path().join("missing"), None).unwrap().is_empty());
    }

    #[test]
    fn since_formats() {
        let now = Local.with_ymd_and_hms(2026, 12, 3, 12, 0, 0).unwrap();
        assert_eq!(parse_since("2h", now).unwrap(), now - Duration::hours(2));
        assert_eq!(
            parse_since("90m", now).unwrap(),
            now - Duration::minutes(90)
        );
        assert_eq!(parse_since("7d", now).unwrap(), now - Duration::days(7));
        assert_eq!(
            parse_since("2026-12-03", now).unwrap(),
            Local.with_ymd_and_hms(2026, 12, 3, 0, 0, 0).unwrap()
        );
        assert_eq!(
            parse_since("2026-12-03 08:30", now).unwrap(),
            Local.with_ymd_and_hms(2026, 12, 3, 8, 30, 0).unwrap()
        );
        assert!(parse_since("gestern", now).is_err());
        assert!(parse_since("", now).is_err());
    }
}
