//! Taking an answer back („zurück“, „rückgängig“, `archyctl mappe undo`): the card is open again,
//! and what its Ja did is turned back where that is safe.
//!
//! Before the executor carries out a card it keeps a picture of what it will change (an
//! [`Image`] in `<brain>/mappe-undo/<card>.json`, outside the cockpit): the runway task as it
//! was, or the cockpit files before and after. Taking back restores exactly that, and only if
//! nobody changed the thing since: a file must still be as the card left it, otherwise the core
//! says so and changes nothing.
//!
//! Not taken back: `task.start` and `tool.call` (they may have started something), ticking a
//! runway task off, and creating one. The core says what it cannot do.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Folder of the pictures, under the brain root (the data directory).
pub const UNDO_DIR: &str = "mappe-undo";

/// One cockpit file before and after a card (`None`: did not exist).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileImage {
    pub path: String,
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
}

/// What a card changed, kept before it ran.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Image {
    /// The runway task before a `runway.update` (as runway sent it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<Value>,
    /// Cockpit files before and after.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileImage>,
}

pub fn image_path(brain_root: &Path, card_id: &str) -> PathBuf {
    brain_root.join(UNDO_DIR).join(format!("{card_id}.json"))
}

pub fn save(brain_root: &Path, card_id: &str, image: &Image) -> Result<(), String> {
    let path = image_path(brain_root, card_id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(image).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load(brain_root: &Path, card_id: &str) -> Option<Image> {
    let text = std::fs::read_to_string(image_path(brain_root, card_id)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn forget(brain_root: &Path, card_id: &str) {
    let _ = std::fs::remove_file(image_path(brain_root, card_id));
}

/// The runway fields a task had, as arguments that set them again. `""` clears a field.
fn field(before: &Value, key: &str) -> Value {
    match before.get(key) {
        Some(Value::Null) | None => json!(""),
        Some(v) => v.clone(),
    }
}

fn tags_of(before: &Value) -> Vec<String> {
    match before.get("tags") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|t| t.as_str().map(String::from))
            .collect(),
        Some(Value::String(s)) => s
            .split([',', ' '])
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// The arguments that turn a `runway.update` back: every field the card set gets its value from
/// `before` again; tags it added go, tags it removed come back. `uuid` stays.
pub fn runway_inverse(arguments: &Value, before: &Value) -> Result<Value, String> {
    let args = arguments
        .as_object()
        .ok_or("Die Karte hat keine Argumente für runway.")?;
    let had = tags_of(before);
    let mut out = Map::new();
    for (k, v) in args {
        match k.as_str() {
            "uuid" | "id" => {
                out.insert(k.clone(), v.clone());
            }
            "tags_add" | "add_tags" => {
                let back: Vec<String> = strings(Some(v))
                    .into_iter()
                    .filter(|t| !had.contains(t))
                    .collect();
                if !back.is_empty() {
                    let key = if k == "tags_add" {
                        "tags_remove"
                    } else {
                        "remove_tags"
                    };
                    out.insert(key.into(), json!(back));
                }
            }
            "tags_remove" | "remove_tags" => {
                let back: Vec<String> = strings(Some(v))
                    .into_iter()
                    .filter(|t| had.contains(t))
                    .collect();
                if !back.is_empty() {
                    let key = if k == "tags_remove" {
                        "tags_add"
                    } else {
                        "add_tags"
                    };
                    out.insert(key.into(), json!(back));
                }
            }
            "tags" => {
                out.insert(k.clone(), json!(had));
            }
            other => {
                out.insert(other.to_string(), field(before, other));
            }
        }
    }
    if !out.contains_key("uuid") && !out.contains_key("id") {
        return Err("Die Karte nennt keine Aufgabe (uuid).".into());
    }
    Ok(Value::Object(out))
}

/// Put the files back as they were, if every one is still as the card left it. The German
/// result.
pub fn restore_files(root: &Path, files: &[FileImage]) -> Result<String, String> {
    if files.is_empty() {
        return Err("Es gibt nichts, was ich zurückstellen kann.".into());
    }
    for f in files {
        let now = std::fs::read_to_string(root.join(&f.path)).ok();
        if now != f.after {
            return Err(format!(
                "{} hat sich seit der Karte geändert; ich stelle nichts zurück.",
                f.path
            ));
        }
    }
    // first the files that come back, then the ones that go (nothing lost in between)
    for f in files.iter().filter(|f| f.before.is_some()) {
        let path = root.join(&f.path);
        let before = f.before.clone().unwrap_or_default();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        crate::cockpit::update_file(&path, |current| {
            if current.map(str::to_string) != f.after {
                return Err(format!("{} hat sich eben geändert.", f.path));
            }
            Ok(before.clone())
        })?;
    }
    for f in files.iter().filter(|f| f.before.is_none()) {
        let path = root.join(&f.path);
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", f.path))?;
        }
    }
    let names: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    Ok(format!("Zurückgestellt: {}.", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runway_update_turns_back() {
        let before = json!({"uuid": "u1", "due": "20261203T230000Z", "project": null,
            "tags": ["inbox"], "description": "Alt"});
        let args = json!({"uuid": "u1", "due": "2026-12-07", "project": "archentic",
            "tags_add": ["next", "inbox"], "description": "Neu"});
        let inv = runway_inverse(&args, &before).unwrap();
        assert_eq!(inv["uuid"], "u1");
        assert_eq!(inv["due"], "20261203T230000Z");
        assert_eq!(inv["project"], "");
        assert_eq!(inv["description"], "Alt");
        // only the tag the card added goes; „inbox“ was there before
        assert_eq!(inv["tags_remove"], json!(["next"]));
        assert!(inv.get("tags_add").is_none());
    }

    #[test]
    fn removed_tags_come_back() {
        let before = json!({"uuid": "u1", "tags": ["next", "@home"]});
        let inv = runway_inverse(
            &json!({"uuid": "u1", "tags_remove": ["next", "nie"]}),
            &before,
        )
        .unwrap();
        assert_eq!(inv["tags_add"], json!(["next"]));
        assert!(runway_inverse(&json!({"due": "x"}), &before).is_err());
    }

    #[test]
    fn files_come_back_only_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("inbox/archive")).unwrap();
        std::fs::write(root.join("inbox/archive/a.md"), "nachher").unwrap();
        std::fs::write(root.join("journal.md"), "verlinkt neu").unwrap();
        let files = vec![
            FileImage {
                path: "inbox/a.md".into(),
                before: Some("vorher".into()),
                after: None,
            },
            FileImage {
                path: "inbox/archive/a.md".into(),
                before: None,
                after: Some("nachher".into()),
            },
            FileImage {
                path: "journal.md".into(),
                before: Some("verlinkt alt".into()),
                after: Some("verlinkt neu".into()),
            },
        ];
        // changed since: nothing happens
        std::fs::write(root.join("journal.md"), "von Hand geändert").unwrap();
        assert!(restore_files(root, &files).is_err());
        assert!(root.join("inbox/archive/a.md").exists());
        std::fs::write(root.join("journal.md"), "verlinkt neu").unwrap();
        restore_files(root, &files).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("inbox/a.md")).unwrap(),
            "vorher"
        );
        assert!(!root.join("inbox/archive/a.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("journal.md")).unwrap(),
            "verlinkt alt"
        );
    }
}
