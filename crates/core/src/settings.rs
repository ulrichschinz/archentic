//! Agent Archy's own settings (step 5): `voice` and `speed` in `~/.config/archentic/audio.toml`.
//!
//! The file belongs to the `audio` service (which reads it again when it changes). The core only
//! changes the top-level lines of the two keys and leaves everything else, comments included, as
//! it is.

use std::path::{Path, PathBuf};

/// Keys Archy may set.
pub const KEYS: [&str; 2] = ["voice", "speed"];
pub const DEFAULT_VOICE: &str = "serena";
pub const DEFAULT_SPEED: f64 = 1.0;
pub const SPEED_RANGE: (f64, f64) = (0.5, 2.0);

/// `<config dir>/audio.toml`
pub fn audio_path(config_dir: &Path) -> PathBuf {
    config_dir.join("audio.toml")
}

/// The current values (defaults where the file or the key is missing).
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub voice: String,
    pub speed: f64,
}

pub fn read(path: &Path) -> Result<Settings, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let table: toml::Table =
        toml::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
    Ok(Settings {
        voice: table
            .get("voice")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_VOICE)
            .to_string(),
        speed: table
            .get("speed")
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
            .unwrap_or(DEFAULT_SPEED),
    })
}

/// Check a new value and give its TOML form.
pub fn validate(key: &str, value: &serde_json::Value) -> Result<toml::Value, String> {
    match key {
        "speed" => {
            let speed = match value {
                serde_json::Value::Number(n) => n.as_f64(),
                serde_json::Value::String(s) => s.trim().replace(',', ".").parse().ok(),
                _ => None,
            }
            .ok_or_else(|| format!("speed must be a number, not {value}"))?;
            let (lo, hi) = SPEED_RANGE;
            if !(lo..=hi).contains(&speed) {
                return Err(format!("speed must be between {lo} and {hi}, not {speed}"));
            }
            Ok(toml::Value::Float((speed * 100.0).round() / 100.0))
        }
        "voice" => {
            let voice = value
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| "voice must be a voice name".to_string())?;
            if !voice
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(format!("{voice:?} is not a voice name"));
            }
            Ok(toml::Value::String(voice.to_string()))
        }
        other => Err(format!(
            "unknown setting {other:?}, known: {}",
            KEYS.join(", ")
        )),
    }
}

/// Set a top-level key in TOML text: replace its line, or add it before the first table.
pub fn set_top_level(text: &str, key: &str, value: &toml::Value) -> Result<String, String> {
    let line = format!("{key} = {value}");
    let mut out: Vec<String> = Vec::new();
    let mut done = false;
    let mut in_table = false;
    let mut first_table: Option<usize> = None;
    for l in text.lines() {
        let t = l.trim_start();
        if t.starts_with('[') {
            in_table = true;
            first_table.get_or_insert(out.len());
        }
        let is_key = !in_table
            && t.strip_prefix(key)
                .is_some_and(|rest| rest.trim_start().starts_with('='));
        if is_key && !done {
            out.push(line.clone());
            done = true;
        } else {
            out.push(l.to_string());
        }
    }
    if !done {
        match first_table {
            Some(i) => {
                // keep a blank line (and comments) right before the table with the table
                let mut at = i;
                while at > 0 && {
                    let prev = out[at - 1].trim();
                    prev.is_empty() || prev.starts_with('#')
                } {
                    at -= 1;
                }
                out.insert(at, line);
            }
            None => out.push(line),
        }
    }
    let mut new = out.join("\n");
    new.push('\n');
    // the result must still be valid and hold the value
    let table: toml::Table =
        toml::from_str(&new).map_err(|e| format!("the edited file would be invalid: {e}"))?;
    if table.get(key) != Some(value) {
        return Err(format!("could not set {key} in the file"));
    }
    Ok(new)
}

/// Write the new value (atomically: temp file + rename). Returns the old value as text.
pub fn write(path: &Path, key: &str, value: &toml::Value) -> Result<String, String> {
    let old = read(path)?;
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let new = set_top_level(&text, key, value)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("toml.archentic-tmp");
    std::fs::write(&tmp, new).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))?;
    Ok(match key {
        "speed" => format!("{:.2}", old.speed),
        _ => old.voice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AUDIO: &str = "# Settings of archentic-audio.\n\
        stt_url = \"http://127.0.0.1:8881\"\n\
        # Voice of Agent Archy\n\
        voice = \"serena\"\n\
        gain = 1.0\n\
        \n\
        # How TTS should spell words\n\
        [pronounce]\n\
        Archy = \"Artschi\"\n\
        voice = \"not this one\"\n";

    #[test]
    fn replaces_the_top_level_line_only() {
        let new = set_top_level(AUDIO, "voice", &toml::Value::String("vivian".into())).unwrap();
        assert!(new.contains("voice = \"vivian\"\ngain"));
        assert!(new.contains("voice = \"not this one\""));
        assert!(new.contains("# Voice of Agent Archy"));
    }

    #[test]
    fn adds_a_missing_key_before_the_first_table() {
        let new = set_top_level(AUDIO, "speed", &toml::Value::Float(1.2)).unwrap();
        assert!(
            new.contains("gain = 1.0\nspeed = 1.2\n\n# How TTS should spell words\n[pronounce]"),
            "{new}"
        );
        let t: toml::Table = toml::from_str(&new).unwrap();
        assert_eq!(t["speed"].as_float(), Some(1.2));
        assert_eq!(t["pronounce"]["Archy"].as_str(), Some("Artschi"));
        assert_eq!(
            set_top_level("", "speed", &toml::Value::Float(0.8)).unwrap(),
            "speed = 0.8\n"
        );
    }

    #[test]
    fn validates_values() {
        assert_eq!(
            validate("speed", &json!(1.25)).unwrap(),
            toml::Value::Float(1.25)
        );
        assert_eq!(
            validate("speed", &json!("0,8")).unwrap(),
            toml::Value::Float(0.8)
        );
        assert!(validate("speed", &json!(3)).is_err());
        assert!(validate("speed", &json!("schnell")).is_err());
        assert!(validate("voice", &json!("ono_anna")).is_ok());
        assert!(validate("voice", &json!("x; rm -rf")).is_err());
        assert!(validate("gain", &json!(2)).is_err());
    }

    #[test]
    fn read_and_write_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = audio_path(dir.path());
        assert_eq!(
            read(&path).unwrap(),
            Settings {
                voice: "serena".into(),
                speed: 1.0
            }
        );
        std::fs::write(&path, AUDIO).unwrap();
        let old = write(&path, "speed", &toml::Value::Float(1.5)).unwrap();
        assert_eq!(old, "1.00");
        assert_eq!(read(&path).unwrap().speed, 1.5);
        let old = write(&path, "voice", &toml::Value::String("vivian".into())).unwrap();
        assert_eq!(old, "serena");
        let s = read(&path).unwrap();
        assert_eq!((s.voice.as_str(), s.speed), ("vivian", 1.5));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("[pronounce]")
        );
    }
}
