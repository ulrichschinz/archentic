//! `archyctl requests` and `archyctl notices` (step 7): read the person's request files
//! (`<data dir>/requests/<id>.md`) and the notice queue (`<data dir>/notices.jsonl`) directly, so
//! they also work while the core is not running.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use chrono::{DateTime, Local, TimeZone};
use serde::Deserialize;

/// `<brain>/requests` (`brain_dir`, else the data directory; step 7b)
pub fn requests_dir() -> PathBuf {
    crate::brain::current().requests_dir()
}

/// `<data dir>/notices.jsonl`
pub fn notices_path() -> PathBuf {
    crate::timings::data_dir().join("notices.jsonl")
}

/// The header of a request file (only what the list shows).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct RequestHead {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub next_step: String,
    #[serde(default)]
    pub wake_at: Option<String>,
    #[serde(default)]
    pub remind: Option<String>,
    #[serde(default)]
    pub background: bool,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub updated: String,
}

impl RequestHead {
    pub fn active(&self) -> bool {
        matches!(self.state.as_str(), "open" | "waiting" | "")
    }
}

/// The TOML header between the `+++` lines.
pub fn parse_head(text: &str) -> Result<RequestHead> {
    let mut lines = text.lines();
    anyhow::ensure!(
        lines.next().map(str::trim) == Some("+++"),
        "missing +++ header"
    );
    let header: Vec<&str> = lines.take_while(|l| l.trim() != "+++").collect();
    Ok(toml::from_str(&header.join("\n"))?)
}

/// All request files as JSON objects (by number): every header field, plus `history` (the
/// lines under `## Verlauf`, without „- “) and `body` (the free text).
pub fn requests_json(dir: &Path) -> Result<Vec<serde_json::Value>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", dir.display())),
    };
    let mut out: Vec<(u64, serde_json::Value)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md")
            || path
                .file_name()
                .is_some_and(|n| archentic_core::brain::is_conflict_name(&n.to_string_lossy()))
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some("+++") {
            continue;
        }
        let header: Vec<&str> = lines.by_ref().take_while(|l| l.trim() != "+++").collect();
        let Ok(table) = toml::from_str::<toml::Table>(&header.join("\n")) else {
            eprintln!("archyctl: {}: unreadable header", path.display());
            continue;
        };
        let mut body = Vec::new();
        let mut history = Vec::new();
        let mut in_history = false;
        for l in lines {
            if l.trim() == "## Verlauf" {
                in_history = true;
            } else if in_history {
                if let Some(h) = l.trim().strip_prefix("- ") {
                    history.push(serde_json::Value::String(h.to_string()));
                }
            } else {
                body.push(l);
            }
        }
        let mut obj = serde_json::to_value(&table)?;
        obj["history"] = serde_json::Value::Array(history);
        obj["body"] = serde_json::Value::String(body.join("\n").trim().to_string());
        let n = obj["id"]
            .as_str()
            .and_then(|i| i.strip_prefix('r')?.parse().ok())
            .unwrap_or(u64::MAX);
        out.push((n, obj));
    }
    out.sort_by_key(|(n, _)| *n);
    Ok(out.into_iter().map(|(_, v)| v).collect())
}

/// All request files, by number. Unreadable ones are returned as errors with their path.
pub fn read_requests(dir: &Path) -> Result<Vec<RequestHead>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", dir.display())),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md")
            || path
                .file_name()
                .is_some_and(|n| archentic_core::brain::is_conflict_name(&n.to_string_lossy()))
        {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        match parse_head(&text) {
            Ok(h) => out.push(h),
            Err(e) => eprintln!("archyctl: {}: {e:#}", path.display()),
        }
    }
    out.sort_by_key(|h| {
        h.id.strip_prefix('r')
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(u64::MAX)
    });
    Ok(out)
}

fn local_short(rfc: &str) -> String {
    DateTime::parse_from_rfc3339(rfc)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| rfc.to_string())
}

/// One line per request.
pub fn requests_table(heads: &[RequestHead], all: bool) -> String {
    let mut out = String::new();
    for h in heads.iter().filter(|h| all || h.active()) {
        let mut extra = Vec::new();
        if let Some(w) = &h.wake_at {
            extra.push(format!("due {}", local_short(w)));
        }
        if let Some(r) = &h.remind {
            extra.push(format!("remind „{r}“"));
        }
        if h.background {
            extra.push("background".into());
        }
        if h.cost_usd > 0.0 {
            extra.push(format!("{:.2} $", h.cost_usd));
        }
        let _ = write!(out, "{:<5} {:<8} {}", h.id, h.state, h.title);
        if !h.next_step.trim().is_empty() {
            let _ = write!(out, " — {}", h.next_step.trim());
        }
        if !extra.is_empty() {
            let _ = write!(out, "  ({})", extra.join(", "));
        }
        out.push('\n');
    }
    out
}

/// Mark the requests whose background run works or waits right now (from the core's
/// `status.lane_runs`): `run = {running, since, cost_usd?}`.
pub fn add_runs(list: &mut [serde_json::Value], runs: &[protocol::LaneRunInfo]) {
    for r in list.iter_mut() {
        let Some(id) = r["id"].as_str() else { continue };
        if let Some(run) = runs.iter().find(|x| x.request_id.as_deref() == Some(id)) {
            r["run"] = serde_json::json!({
                "running": run.running,
                "since": run.since,
                "cost_usd": run.cost_usd,
            });
        }
    }
}

/// The background and dream runs that work or wait right now, with their request's title;
/// empty when there are none.
pub fn runs_table(runs: &[protocol::LaneRunInfo], heads: &[RequestHead]) -> String {
    if runs.is_empty() {
        return String::new();
    }
    let working = runs.iter().filter(|r| r.running).count();
    let mut out = format!(
        "\nruns: {working} working, {} waiting\n",
        runs.len() - working
    );
    for r in runs {
        let what = match (&r.request_id, r.lane) {
            (Some(id), _) => {
                let title = heads
                    .iter()
                    .find(|h| &h.id == id)
                    .map(|h| format!(" {}", h.title))
                    .unwrap_or_default();
                format!("{id}{title}")
            }
            (None, protocol::Lane::Dream) => "nightly look back".to_string(),
            (None, _) => "-".to_string(),
        };
        let _ = write!(
            out,
            "  {:<8} {:<10} since {}  {what}",
            if r.running { "working" } else { "waiting" },
            format!("{:?}", r.lane).to_lowercase(),
            local_short(&r.since)
        );
        if let Some(c) = r.cost_usd.filter(|c| *c > 0.0) {
            let _ = write!(out, "  ({c:.2} $ before this run)");
        }
        out.push('\n');
    }
    out
}

/// One line of `notices.jsonl` (as the core writes it).
#[derive(Debug, Clone, Deserialize)]
pub struct NoticeLine {
    pub notice_id: String,
    pub text: String,
    pub priority: String,
    #[serde(default)]
    pub request_id: Option<String>,
    pub created_ms: i64,
    #[serde(default)]
    pub delivered_ms: Option<i64>,
    #[serde(default)]
    pub via: Option<String>,
}

pub fn read_notices(path: &Path) -> Result<Vec<NoticeLine>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}

fn ms_local(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// Waiting notices first, then the last `last` told ones.
pub fn notices_table(notices: &[NoticeLine], last: usize) -> String {
    let mut out = String::new();
    let waiting: Vec<&NoticeLine> = notices
        .iter()
        .filter(|n| n.delivered_ms.is_none())
        .collect();
    if waiting.is_empty() {
        out.push_str("waiting: none\n");
    } else {
        out.push_str("waiting:\n");
        for n in waiting {
            let _ = writeln!(
                out,
                "  {:<5} {:<7} {}  {}{}",
                n.notice_id,
                n.priority,
                ms_local(n.created_ms),
                n.text,
                n.request_id
                    .as_deref()
                    .map(|r| format!("  [{r}]"))
                    .unwrap_or_default()
            );
        }
    }
    let mut told: Vec<&NoticeLine> = notices
        .iter()
        .filter(|n| n.delivered_ms.is_some())
        .collect();
    told.sort_by_key(|n| n.delivered_ms);
    let skip = told.len().saturating_sub(last);
    if !told.is_empty() {
        out.push_str("told:\n");
        for n in &told[skip..] {
            let _ = writeln!(
                out,
                "  {:<5} {:<7} {} ({})  {}",
                n.notice_id,
                n.priority,
                ms_local(n.delivered_ms.unwrap_or_default()),
                n.via.as_deref().unwrap_or("?"),
                n.text
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "+++\nid = \"r2\"\ntitle = \"Tabletten\"\nstate = \"open\"\ncreated = \"2026-12-02T14:58:00+01:00\"\nupdated = \"2026-12-02T14:58:00+01:00\"\nnext_step = \"erinnern\"\nwake_at = \"2026-12-02T15:00:00+01:00\"\nremind = \"Denk an deine Tabletten.\"\nbackground = false\ncost_usd = 0.0\n+++\n\n## Verlauf\n- 2026-12-02 14:58 — angelegt\n";

    #[test]
    fn requests_from_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("r2.md"), FILE).unwrap();
        std::fs::write(
            dir.path().join("r10.md"),
            FILE.replace("r2", "r10").replace("\"open\"", "\"done\""),
        )
        .unwrap();
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        let heads = read_requests(dir.path()).unwrap();
        assert_eq!(
            heads.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            ["r2", "r10"]
        );
        let open = requests_table(&heads, false);
        assert!(
            open.starts_with("r2    open     Tabletten — erinnern  (due "),
            "{open}"
        );
        assert!(open.contains("remind „Denk an deine Tabletten.“"));
        assert!(!open.contains("r10"));
        assert!(requests_table(&heads, true).contains("r10   done"));
        assert!(
            read_requests(&dir.path().join("missing"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn running_runs() {
        let heads = vec![RequestHead {
            id: "r2".into(),
            title: "Wertstoffhof".into(),
            ..parse_head(FILE).unwrap()
        }];
        let runs = vec![
            protocol::LaneRunInfo {
                turn_id: "t1".into(),
                lane: protocol::Lane::Background,
                request_id: Some("r2".into()),
                running: true,
                since: "2026-12-02T15:00:00+01:00".into(),
                cost_usd: Some(0.12),
            },
            protocol::LaneRunInfo {
                turn_id: "t2".into(),
                lane: protocol::Lane::Background,
                request_id: Some("r5".into()),
                running: false,
                since: "2026-12-02T15:01:00+01:00".into(),
                cost_usd: None,
            },
        ];
        let t = runs_table(&runs, &heads);
        assert!(t.contains("runs: 1 working, 1 waiting"), "{t}");
        assert!(t.contains("working  background since "), "{t}");
        assert!(
            t.contains("r2 Wertstoffhof  (0.12 $ before this run)"),
            "{t}"
        );
        assert!(t.contains("waiting  background"), "{t}");
        assert!(runs_table(&[], &heads).is_empty());
        let mut list = vec![
            serde_json::json!({"id": "r2"}),
            serde_json::json!({"id": "r3"}),
        ];
        add_runs(&mut list, &runs);
        assert_eq!(list[0]["run"]["running"], true);
        assert_eq!(list[0]["run"]["cost_usd"], 0.12);
        assert!(list[1].get("run").is_none());
    }

    #[test]
    fn notices_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("notices.jsonl");
        std::fs::write(
            &p,
            "{\"notice_id\":\"n1\",\"text\":\"Eins.\",\"priority\":\"normal\",\"created_ms\":1,\"delivered_ms\":5,\"via\":\"spoken\"}\n\
             {\"notice_id\":\"n2\",\"text\":\"Zwei.\",\"priority\":\"low\",\"request_id\":\"r1\",\"created_ms\":2}\n",
        )
        .unwrap();
        let n = read_notices(&p).unwrap();
        let t = notices_table(&n, 10);
        assert!(t.starts_with("waiting:\n  n2    low"), "{t}");
        assert!(t.contains("Zwei.  [r1]"));
        assert!(
            t.contains("told:\n  n1    normal") && t.contains("(spoken)  Eins."),
            "{t}"
        );
    }
}
