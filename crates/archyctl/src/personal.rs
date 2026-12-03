//! `archyctl memory` and `archyctl persona` (step 7): Agent Archy's memory files and the
//! personas, read from disk; switching goes through the core (`persona_switch`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use protocol::{ActivePersona, Event};

use crate::conn::Conn;

/// Standard topics in this order, with their German heading (as the core writes them).
const TOPICS: [(&str, &str); 5] = [
    ("person", "Über die Person"),
    ("people", "Menschen"),
    ("places", "Orte"),
    ("preferences", "Vorlieben"),
    ("routines", "Gewohnheiten"),
];

/// `$ARCHENTIC_CONFIG_DIR` (same variable as the core), else `$XDG_CONFIG_HOME/archentic`, else
/// `~/.config/archentic`.
pub fn config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("ARCHENTIC_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| ".".into())
                .join(".config")
        })
        .join("archentic")
}

/// One memory line `- fact <!-- id=m1 since=… outdated=… -->` in readable form, or `None`.
fn memory_line(line: &str) -> Option<String> {
    let body = line.trim().strip_prefix("- ")?;
    let (fact, meta) = match body.rfind("<!--") {
        Some(i) => (
            body[..i].trim(),
            body[i + 4..].trim_end_matches("-->").trim(),
        ),
        None => (body.trim(), ""),
    };
    if fact.is_empty() {
        return None;
    }
    let get = |key: &str| {
        meta.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
    };
    let mut extra = Vec::new();
    if let Some(id) = get("id") {
        extra.push(id.to_string());
    }
    if let Some(s) = get("since") {
        extra.push(format!("seit {s}"));
    }
    if let Some(o) = get("outdated") {
        extra.push(format!("veraltet seit {o}"));
    }
    Some(if extra.is_empty() {
        format!("- {fact}")
    } else {
        format!("- {fact} ({})", extra.join(", "))
    })
}

fn heading(topic: &str) -> String {
    TOPICS
        .iter()
        .find(|(t, _)| *t == topic)
        .map(|(_, h)| format!("{h} ({topic})"))
        .unwrap_or_else(|| topic.to_string())
}

/// The memory in `data_dir` as text: topics (standard ones first), then the lessons.
pub fn memory_text(data_dir: &Path, topic: Option<&str>) -> String {
    let dir = data_dir.join("memory");
    let mut topics: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    if archentic_core::brain::is_conflict_name(&name) {
                        return None;
                    }
                    name.strip_suffix(".md").map(String::from)
                })
                .collect()
        })
        .unwrap_or_default();
    topics.sort_by_key(|t| {
        (
            TOPICS
                .iter()
                .position(|(s, _)| s == t)
                .unwrap_or(TOPICS.len()),
            t.clone(),
        )
    });
    let mut out = String::new();
    let mut n = 0;
    for t in topics
        .iter()
        .filter(|t| topic.is_none_or(|w| w == t.as_str()))
    {
        let text = std::fs::read_to_string(dir.join(format!("{t}.md"))).unwrap_or_default();
        let lines: Vec<String> = text.lines().filter_map(memory_line).collect();
        if lines.is_empty() {
            continue;
        }
        n += lines.len();
        let _ = writeln!(out, "{}", heading(t));
        for l in lines {
            let _ = writeln!(out, "  {l}");
        }
    }
    if topic.is_none() {
        let lessons = std::fs::read_to_string(data_dir.join("lessons.md")).unwrap_or_default();
        let lines: Vec<String> = lessons.lines().filter_map(memory_line).collect();
        if !lines.is_empty() {
            let _ = writeln!(out, "Lehren (lessons.md)");
            for l in lines {
                let _ = writeln!(out, "  {l}");
            }
        }
    }
    if out.is_empty() {
        return format!("nothing remembered yet ({})", dir.display());
    }
    let _ = write!(out, "{n} entries in {}", dir.display());
    out
}

/// The memory entries as JSON objects `{id, topic, fact, since, source, outdated}` (topics
/// sorted by name; `lessons.md` is not included).
pub fn memory_entries(data_dir: &Path, topic: Option<&str>) -> Vec<serde_json::Value> {
    let dir = data_dir.join("memory");
    let mut files: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    if archentic_core::brain::is_conflict_name(&name) {
                        return None;
                    }
                    let t = name.strip_suffix(".md")?.to_string();
                    Some((t, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut out = Vec::new();
    for (t, path) in files {
        if topic.is_some_and(|w| w != t) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        for line in text.lines() {
            let Some(body) = line.trim().strip_prefix("- ") else {
                continue;
            };
            let (fact, meta) = match body.rfind("<!--") {
                Some(i) => (
                    body[..i].trim(),
                    body[i + 4..].trim_end_matches("-->").trim(),
                ),
                None => (body.trim(), ""),
            };
            if fact.is_empty() {
                continue;
            }
            let get = |key: &str| {
                meta.split_whitespace()
                    .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
                    .map(String::from)
            };
            out.push(serde_json::json!({
                "id": get("id"),
                "topic": t,
                "fact": fact,
                "since": get("since"),
                "source": get("source"),
                "outdated": get("outdated"),
            }));
        }
    }
    out
}

/// `active` from `<config>/persona.toml`.
pub fn active_from_file(config_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(config_dir.join("persona.toml")).ok()?;
    let t: toml::Table = toml::from_str(&text).ok()?;
    t.get("active")?.as_str().map(String::from)
}

/// `archyctl persona --json`: `{"active": id, "personas": [{"id", every key of the file}]}`.
pub fn personas_json(personas_dir: &Path, active: Option<&str>) -> serde_json::Value {
    let dir = personas_dir;
    let mut list: Vec<serde_json::Value> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let id = e
                        .file_name()
                        .into_string()
                        .ok()?
                        .strip_suffix(".toml")?
                        .to_string();
                    let text = std::fs::read_to_string(e.path()).ok()?;
                    let t: toml::Table = toml::from_str(&text).ok()?;
                    let mut v = serde_json::to_value(&t).ok()?;
                    v["id"] = serde_json::Value::String(id);
                    Some(v)
                })
                .collect()
        })
        .unwrap_or_default();
    list.sort_by_key(|v| {
        let id = v["id"].as_str().unwrap_or("").to_string();
        (id != "archy", id)
    });
    serde_json::json!({ "active": active.unwrap_or("archy"), "personas": list })
}

/// A persona file in short: id, name, description, voice.
#[derive(Debug, Clone, PartialEq)]
pub struct PersonaRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub voice: String,
}

/// The persona files in `personas_dir` (`<config>/personas/` or `<brain>/personas/`), `archy`
/// first.
pub fn persona_rows(personas_dir: &Path) -> Vec<PersonaRow> {
    let dir = personas_dir;
    let mut rows: Vec<PersonaRow> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    let id = name.strip_suffix(".toml")?.to_string();
                    let text = std::fs::read_to_string(e.path()).ok()?;
                    let t: toml::Table = toml::from_str(&text).ok()?;
                    let s = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                    Some(PersonaRow {
                        name: s("name"),
                        description: s("description"),
                        voice: s("voice"),
                        id,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    rows.sort_by_key(|r| (r.id != "archy", r.id.clone()));
    rows
}

/// `archyctl persona` without a name: the list with the active one marked.
pub fn personas_text(personas_dir: &Path, active: Option<&ActivePersona>) -> String {
    let rows = persona_rows(personas_dir);
    let mut out = String::new();
    if rows.is_empty() {
        let _ = writeln!(
            out,
            "no persona files in {} (the core uses the shipped ones: archy, bruno, emma, greta, kalle, mia)",
            personas_dir.display()
        );
    }
    let active_id = active.map(|a| a.id.as_str());
    for r in &rows {
        let mark = if Some(r.id.as_str()) == active_id {
            "*"
        } else {
            " "
        };
        let _ = writeln!(
            out,
            "{mark} {:<10} {:<14} {:<9} {}",
            r.id, r.name, r.voice, r.description
        );
    }
    match active {
        Some(a) => {
            let _ = write!(out, "active: {} ({})", a.name, a.id);
        }
        None => {
            let _ = write!(out, "active: unknown (the core did not say)");
        }
    }
    out
}

/// Ask the core for its status and take the active persona from it.
pub async fn active_persona(conn: &mut Conn) -> Result<Option<ActivePersona>> {
    conn.send(Event::StatusRequest {})?;
    let wait = async {
        while let Some(env) = conn.recv().await {
            if let Event::Status { persona, .. } = env.event {
                return Some(persona);
            }
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .context("no status reply from the core within 5 s")?
        .context("the core closed the connection")
}

/// Switch through the core; returns the new active persona.
pub async fn switch(conn: &mut Conn, name: &str) -> Result<ActivePersona> {
    conn.send(Event::PersonaSwitch {
        persona: name.to_string(),
    })?;
    let wait = async {
        while let Some(env) = conn.recv().await {
            match env.event {
                Event::Status {
                    persona: Some(p), ..
                } => return Ok(p),
                Event::Status { persona: None, .. } => {
                    return Err(anyhow::anyhow!(
                        "the core knows no personas (older than step 7?)"
                    ));
                }
                Event::Error {
                    turn_id: None,
                    message,
                } => return Err(anyhow::anyhow!("{message}")),
                _ => {}
            }
        }
        Err(anyhow::anyhow!("the core closed the connection"))
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .context("no answer from the core within 5 s")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_readable() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(memory_text(d, None).starts_with("nothing remembered yet"));
        std::fs::create_dir_all(d.join("memory")).unwrap();
        std::fs::write(
            d.join("memory/preferences.md"),
            "- Trinkt Kaffee schwarz <!-- id=m1 since=2026-12-02 source=conversation -->\n",
        )
        .unwrap();
        std::fs::write(
            d.join("memory/person.md"),
            "# Person\n- Heißt Uli <!-- id=m2 since=2026-12-02 -->\n- Wohnt in Fürth <!-- id=m3 outdated=2026-12-10 -->\n",
        )
        .unwrap();
        std::fs::write(
            d.join("lessons.md"),
            "- Abfahrtszeit nennen <!-- id=l1 -->\n",
        )
        .unwrap();
        let t = memory_text(d, None);
        let p = t.find("Über die Person (person)").unwrap();
        let v = t.find("Vorlieben (preferences)").unwrap();
        assert!(p < v, "{t}");
        assert!(t.contains("  - Heißt Uli (m2, seit 2026-12-02)"), "{t}");
        assert!(t.contains("(m3, veraltet seit 2026-12-10)"), "{t}");
        assert!(
            t.contains("Lehren (lessons.md)\n  - Abfahrtszeit nennen (l1)"),
            "{t}"
        );
        assert!(t.contains("3 entries in"), "{t}");
        let only = memory_text(d, Some("preferences"));
        assert!(only.contains("Kaffee") && !only.contains("Uli") && !only.contains("Lehren"));
    }

    #[test]
    fn personas_are_listed_with_the_active_one() {
        let dir = tempfile::tempdir().unwrap();
        let none = personas_text(&dir.path().join("personas"), None);
        assert!(none.contains("no persona files"), "{none}");
        std::fs::create_dir_all(dir.path().join("personas")).unwrap();
        std::fs::write(
            dir.path().join("personas/greta.toml"),
            "name = \"Greta\"\nvoice = \"sohee\"\ndescription = \"Sachlich.\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("personas/archy.toml"),
            "name = \"Agent Archy\"\nvoice = \"vivian\"\n",
        )
        .unwrap();
        let active = ActivePersona {
            id: "greta".into(),
            name: "Greta".into(),
            ..Default::default()
        };
        let t = personas_text(&dir.path().join("personas"), Some(&active));
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("  archy"), "{t}");
        assert!(lines[1].starts_with("* greta      Greta"), "{t}");
        assert!(lines[1].ends_with("Sachlich."), "{t}");
        assert_eq!(lines[2], "active: Greta (greta)");
    }
}
