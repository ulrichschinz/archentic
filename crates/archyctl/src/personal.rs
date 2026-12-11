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
    memory_text_in(
        &data_dir.join("memory"),
        &data_dir.join("lessons.md"),
        topic,
    )
}

/// [`memory_text`] with the topic files in `dir` and the lessons in `lessons` (step 8: the
/// cockpit's `memory/archy/`).
pub fn memory_text_in(dir: &Path, lessons: &Path, topic: Option<&str>) -> String {
    let dir = dir.to_path_buf();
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
        let lessons = std::fs::read_to_string(lessons).unwrap_or_default();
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
    memory_entries_in(&data_dir.join("memory"), topic)
}

/// [`memory_entries`] of the topic files in `dir` (step 8: the cockpit's `memory/archy/`).
pub fn memory_entries_in(dir: &Path, topic: Option<&str>) -> Vec<serde_json::Value> {
    let dir = dir.to_path_buf();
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

/// The personas as the core sees them (step 8: Markdown in the cockpit first, TOML as fallback).
pub fn personas() -> archentic_core::persona::Personas {
    archentic_core::persona::Personas::of_brain(&crate::brain::current())
}

/// `archyctl persona --json`: `{"active": id, "in_cockpit": bool, "personas": [{"id", "file",
/// every key of the persona}]}`.
pub fn personas_json(
    personas: &archentic_core::persona::Personas,
    active: Option<&str>,
) -> serde_json::Value {
    let (list, _broken) = personas.list();
    let list: Vec<serde_json::Value> = list
        .iter()
        .filter_map(|p| {
            let mut v = serde_json::to_value(&p.file).ok()?;
            v["id"] = serde_json::Value::String(p.id.clone());
            v["file"] = if p.builtin {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(personas.file_path(&p.id).display().to_string())
            };
            Some(v)
        })
        .collect();
    serde_json::json!({
        "active": active.unwrap_or("archy"),
        "in_cockpit": personas.in_cockpit(),
        "personas": list,
    })
}

/// A persona in short: id, name, description, voice.
#[derive(Debug, Clone, PartialEq)]
pub struct PersonaRow {
    pub id: String,
    pub name: String,
    pub description: String,
    pub voice: String,
}

/// The personas, `archy` first.
pub fn persona_rows(personas: &archentic_core::persona::Personas) -> Vec<PersonaRow> {
    personas
        .list()
        .0
        .into_iter()
        .map(|p| PersonaRow {
            name: p.file.name.clone(),
            description: p.file.description.clone().unwrap_or_default(),
            voice: p.file.voice.clone().unwrap_or_default(),
            id: p.id,
        })
        .collect()
}

/// `archyctl persona` without a name: the list with the active one marked.
pub fn personas_text(
    personas: &archentic_core::persona::Personas,
    active: Option<&ActivePersona>,
) -> String {
    let rows = persona_rows(personas);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} ({})",
        if personas.in_cockpit() {
            "personas in the cockpit"
        } else {
            "persona files"
        },
        personas.dir().display()
    );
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

/// `archyctl persona migrate [--to DIR]`: the personas into the cockpit as Markdown (once, step 8).
pub fn migrate(to: Option<&Path>) -> Result<String> {
    let brain = crate::brain::current();
    let personas = match to {
        Some(dir) => archentic_core::persona::Personas::of_brain(&brain)
            .with_cockpit(Some(dir.to_path_buf())),
        None => archentic_core::persona::Personas::of_brain(&brain),
    };
    let home = brain.cockpit_dir().or(brain.brain_dir());
    if to.is_none() && home.is_none() {
        anyhow::bail!(
            "no cockpit: cockpit_dir and brain_dir in core.toml are empty (or give --to <cockpit>/personas)"
        );
    }
    let target = to
        .map(Path::to_path_buf)
        .or_else(|| home.map(|b| b.join("personas")))
        .unwrap_or_default();
    if personas.in_cockpit() {
        return Ok(format!(
            "nothing to do: {} already holds personas (the TOML files stay as a fallback)",
            target.display()
        ));
    }
    let written = personas.migrate().map_err(anyhow::Error::msg)?;
    let mut out = String::new();
    for w in &written {
        let _ = writeln!(out, "written {}", w.display());
    }
    let _ = write!(
        out,
        "{} personas in {} (the TOML files stay as a fallback)",
        written.len(),
        target.display()
    );
    Ok(out)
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
            "# Person\n- Heißt Emma <!-- id=m2 since=2026-12-02 -->\n- Wohnt in Musterstadt <!-- id=m3 outdated=2026-12-10 -->\n",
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
        assert!(t.contains("  - Heißt Emma (m2, seit 2026-12-02)"), "{t}");
        assert!(t.contains("(m3, veraltet seit 2026-12-10)"), "{t}");
        assert!(
            t.contains("Lehren (lessons.md)\n  - Abfahrtszeit nennen (l1)"),
            "{t}"
        );
        assert!(t.contains("3 entries in"), "{t}");
        let only = memory_text(d, Some("preferences"));
        assert!(only.contains("Kaffee") && !only.contains("Emma") && !only.contains("Lehren"));
    }

    #[test]
    fn personas_are_listed_with_the_active_one() {
        let dir = tempfile::tempdir().unwrap();
        let p = archentic_core::persona::Personas::new(dir.path());
        assert_eq!(persona_rows(&p).len(), 6, "the shipped ones");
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
        let t = personas_text(&p, Some(&active));
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("persona files"), "{t}");
        assert!(lines[1].starts_with("  archy"), "{t}");
        assert!(lines[2].starts_with("* greta      Greta"), "{t}");
        assert!(lines[2].ends_with("Sachlich."), "{t}");
        assert_eq!(lines[3], "active: Greta (greta)");
        let j = personas_json(&p, Some("greta"));
        assert_eq!(j["personas"][1]["voice"], "sohee");
        assert_eq!(j["in_cockpit"], false);
        assert!(
            j["personas"][1]["file"]
                .as_str()
                .unwrap()
                .ends_with("greta.toml")
        );
    }
}
