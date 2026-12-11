//! Files in the person's data directory (`~/.local/share/archentic/`).

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use protocol::ActionEntry;
use serde::{Deserialize, Serialize};

pub const ACTION_LOG_FILE: &str = "action-log.jsonl";
pub const CONVERSATION_FILE: &str = "conversation.jsonl";
pub const STATE_FILE: &str = "state.json";
pub const TIMINGS_FILE: &str = "timings.jsonl";

/// Inputs larger than this (as JSON text) are shortened in the action log.
const MAX_INPUT_CHARS: usize = 4000;

#[derive(Debug, Serialize, Deserialize)]
struct State {
    conversation_id: String,
}

/// Access to the data directory. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn action_log_path(&self) -> PathBuf {
        self.dir.join(ACTION_LOG_FILE)
    }

    pub fn conversation_path(&self) -> PathBuf {
        self.dir.join(CONVERSATION_FILE)
    }

    pub fn timings_path(&self) -> PathBuf {
        self.dir.join(TIMINGS_FILE)
    }

    /// The one conversation id, created on first start and kept in `state.json`.
    pub fn conversation_id(&self) -> Result<String> {
        let path = self.dir.join(STATE_FILE);
        if let Ok(text) = fs::read_to_string(&path)
            && let Ok(state) = serde_json::from_str::<State>(&text)
            && !state.conversation_id.is_empty()
        {
            return Ok(state.conversation_id);
        }
        let state = State {
            conversation_id: uuid::Uuid::new_v4().to_string(),
        };
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(&state)? + "\n")?;
        fs::rename(&tmp, &path)?;
        Ok(state.conversation_id)
    }

    pub fn append_action(&self, entry: &ActionEntry) -> Result<()> {
        append_line(&self.action_log_path(), &serde_json::to_string(entry)?)
    }

    pub fn append_conversation(&self, record: &serde_json::Value) -> Result<()> {
        append_line(&self.conversation_path(), &record.to_string())
    }

    /// One line `{ts_ms, turn_id, text, timings}` per spoken turn (read by `archyctl timings`).
    pub fn append_timing(&self, record: &serde_json::Value) -> Result<()> {
        append_line(&self.timings_path(), &record.to_string())
    }

    /// The last `limit` entries of the action log, oldest first.
    pub fn read_actions(&self, limit: usize) -> Result<Vec<ActionEntry>> {
        let text = match fs::read_to_string(self.action_log_path()) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut entries: Vec<ActionEntry> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let skip = entries.len().saturating_sub(limit);
        Ok(entries.split_off(skip))
    }
}

fn append_line(path: &Path, line: &str) -> Result<()> {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    f.write_all(format!("{line}\n").as_bytes())?;
    Ok(())
}

/// Shorten very large tool inputs for the log.
pub fn shorten_input(input: serde_json::Value) -> serde_json::Value {
    let text = input.to_string();
    if text.chars().count() <= MAX_INPUT_CHARS {
        return input;
    }
    let short: String = text.chars().take(MAX_INPUT_CHARS).collect();
    serde_json::Value::String(format!("{short}… (shortened)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_id_survives() {
        let dir = tempfile::tempdir().unwrap();
        let a = Store::open(dir.path()).unwrap().conversation_id().unwrap();
        let b = Store::open(dir.path()).unwrap().conversation_id().unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn action_log_tail() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(store.read_actions(5).unwrap().is_empty());
        for i in 0..10 {
            store
                .append_action(&ActionEntry {
                    input_rewritten: None,
                    risk: None,
                    snapshots: Vec::new(),
                    ts_ms: i,
                    turn_id: None,
                    kind: "tool".into(),
                    tool: format!("t{i}"),
                    input: serde_json::json!({}),
                    decision: "info".into(),
                    reason: String::new(),
                })
                .unwrap();
        }
        let tail = store.read_actions(3).unwrap();
        assert_eq!(
            tail.iter().map(|e| e.tool.as_str()).collect::<Vec<_>>(),
            ["t7", "t8", "t9"]
        );
    }

    #[test]
    fn shortens_big_inputs() {
        let big = serde_json::json!({"content": "x".repeat(10_000)});
        assert!(matches!(shorten_input(big), serde_json::Value::String(_)));
        let small = serde_json::json!({"a": 1});
        assert_eq!(shorten_input(small.clone()), small);
    }
}
