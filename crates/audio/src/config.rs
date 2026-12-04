//! Settings of the audio service: `~/.config/archentic/audio.toml`.
//!
//! Every field has a default, so the service starts without the file. The service only reads
//! the file (the core's `settings` tool writes `voice` and `speed`); [`ConfigWatcher`] notices
//! changes so they apply without a restart. An example with all fields: `config/audio.example.toml` in the repo.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// Base URL of the STT service (OpenAI compatible).
    pub stt_url: String,
    /// Base URL of the TTS service (OpenAI compatible).
    pub tts_url: String,
    /// TTS voice of Agent Archy (female).
    pub voice: String,
    /// Speaking rate passed to TTS as `speed` (1.0 = normal), clamped to 0.5–2.0.
    pub speed: f32,
    /// TTS language (`german`, `english`, `auto`, …).
    pub language: String,
    /// Language hint for STT (ISO 639-1).
    pub stt_language: String,
    /// Optional speaking instructions passed to TTS.
    pub instructions: Option<String>,
    /// PipeWire node to record from (`target.object`, node name or serial). None: default source.
    pub input: Option<String>,
    /// PipeWire node to play to. None: default sink.
    pub output: Option<String>,
    /// Word → spelling for TTS, applied to whole words, case-sensitive.
    pub pronounce: BTreeMap<String, String>,
    /// Longest recording in seconds; anything after is dropped.
    pub max_record_s: u32,
    /// Audio kept from before the talk key went down, in ms (the capture stream is always open).
    pub preroll_ms: u32,
    /// Audio still recorded after the key was released, in ms (the last syllable in flight).
    pub tail_ms: u32,
    /// Recordings shorter than this (key held, without pre-roll) count as "nothing understood".
    pub min_record_ms: u32,
    /// A recording whose loudest 20 ms window stays below this level (dBFS RMS) is silence.
    pub silence_dbfs: f64,
    /// … and so is one whose loudest window is less than this many dB above the noise floor
    /// (10th percentile of the windows), unless it is louder than −30 dBFS.
    pub min_snr_db: f64,
    /// Gain applied to TTS audio before playback (1.0 = as delivered).
    pub gain: f32,
    /// Requested PipeWire node latency, e.g. `512/48000`. None: graph default.
    pub latency: Option<String>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            stt_url: "http://127.0.0.1:8881".into(),
            tts_url: "http://127.0.0.1:8880".into(),
            voice: "serena".into(),
            speed: 1.0,
            language: "german".into(),
            stt_language: "de".into(),
            instructions: None,
            input: None,
            output: None,
            pronounce: default_pronounce(),
            max_record_s: 60,
            preroll_ms: 300,
            tail_ms: 40,
            min_record_ms: 300,
            silence_dbfs: -45.0,
            min_snr_db: 12.0,
            gain: 1.0,
            latency: None,
        }
    }
}

/// `Archy` is an English name; spelled `Artschi` the German TTS voice says it right.
pub fn default_pronounce() -> BTreeMap<String, String> {
    BTreeMap::from([("Archy".to_string(), "Artschi".to_string())])
}

impl AudioConfig {
    pub fn parse(text: &str) -> Result<Self> {
        let mut c: AudioConfig = toml::from_str(text).context("parsing audio.toml")?;
        c.input = c.input.filter(|s| !s.trim().is_empty());
        c.output = c.output.filter(|s| !s.trim().is_empty());
        c.instructions = c.instructions.filter(|s| !s.trim().is_empty());
        c.max_record_s = c.max_record_s.clamp(1, 600);
        c.preroll_ms = c.preroll_ms.min(2000);
        c.tail_ms = c.tail_ms.min(1000);
        c.speed = if c.speed.is_finite() {
            c.speed.clamp(MIN_SPEED, MAX_SPEED)
        } else {
            1.0
        };
        Ok(c)
    }

    /// Reads the file; a missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("in {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn stt_endpoint(&self) -> String {
        endpoint(&self.stt_url, "/audio/transcriptions")
    }

    pub fn tts_endpoint(&self) -> String {
        endpoint(&self.tts_url, "/audio/speech")
    }
}

/// Slowest and fastest speaking rate the TTS service accepts.
pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 2.0;

/// Fields that only take effect when the service starts (they set up PipeWire), so a change
/// of them at run time is reported instead of applied.
pub fn restart_fields_changed(old: &AudioConfig, new: &AudioConfig) -> Vec<&'static str> {
    let mut out = Vec::new();
    if old.input != new.input {
        out.push("input");
    }
    if old.output != new.output {
        out.push("output");
    }
    if old.latency != new.latency {
        out.push("latency");
    }
    if old.preroll_ms != new.preroll_ms {
        out.push("preroll_ms");
    }
    if old.gain != new.gain {
        out.push("gain");
    }
    out
}

/// Notices when the settings file changes: compares modification time and size, at most once
/// per [`ConfigWatcher::poll`] call (the service calls it once a second).
#[derive(Debug)]
pub struct ConfigWatcher {
    path: PathBuf,
    seen: Option<(SystemTime, u64)>,
}

impl ConfigWatcher {
    /// Starts watching; the file as it is now counts as already loaded.
    pub fn new(path: PathBuf) -> Self {
        let seen = stamp(&path);
        Self { path, seen }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `Some` with the new settings (or the error reading them) when the file changed since the
    /// last call. A removed file gives the defaults.
    pub fn poll(&mut self) -> Option<Result<AudioConfig>> {
        let now = stamp(&self.path);
        if now == self.seen {
            return None;
        }
        self.seen = now;
        Some(AudioConfig::load(&self.path))
    }
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// `http://h:p` or `http://h:p/v1` (with or without trailing slash) + `/audio/…`.
fn endpoint(base: &str, path: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}{path}")
    } else {
        format!("{base}/v1{path}")
    }
}

/// `$ARCHENTIC_CONFIG_DIR/audio.toml` (test instance), else `$XDG_CONFIG_HOME/archentic/audio.toml`,
/// else `~/.config/archentic/audio.toml`.
pub fn default_config_path() -> PathBuf {
    if let Some(d) = std::env::var_os("ARCHENTIC_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(d).join("audio.toml");
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".config")
        });
    base.join("archentic").join("audio.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let c = AudioConfig::parse("").unwrap();
        assert_eq!(c, AudioConfig::default());
        assert_eq!(
            c.pronounce.get("Archy").map(String::as_str),
            Some("Artschi")
        );
        assert_eq!(
            c.stt_endpoint(),
            "http://127.0.0.1:8881/v1/audio/transcriptions"
        );
        assert_eq!(c.tts_endpoint(), "http://127.0.0.1:8880/v1/audio/speech");
    }

    #[test]
    fn fields_and_table() {
        let c = AudioConfig::parse(
            r#"
            tts_url = "http://h:1/v1/"
            voice = "serena"
            input = "alsa_input.usb-Auna"
            output = ""
            max_record_s = 30
            [pronounce]
            Archy = "Artschi"
            GPU = "Geh Peh Uh"
            "#,
        )
        .unwrap();
        assert_eq!(c.voice, "serena");
        assert_eq!(c.tts_endpoint(), "http://h:1/v1/audio/speech");
        assert_eq!(c.input.as_deref(), Some("alsa_input.usb-Auna"));
        assert_eq!(c.output, None);
        assert_eq!(c.max_record_s, 30);
        assert_eq!(c.pronounce.len(), 2);
    }

    #[test]
    fn unknown_field_is_an_error() {
        assert!(AudioConfig::parse("volume = 3").is_err());
    }

    #[test]
    fn example_file_parses() {
        let text = include_str!("../../../config/audio.example.toml");
        let c = AudioConfig::parse(text).unwrap();
        assert_eq!(c.stt_url, AudioConfig::default().stt_url);
        assert_eq!(c.pronounce, default_pronounce());
    }

    #[test]
    fn speed_is_clamped() {
        assert_eq!(AudioConfig::parse("speed = 1.3").unwrap().speed, 1.3);
        assert_eq!(AudioConfig::parse("speed = 5.0").unwrap().speed, MAX_SPEED);
        assert_eq!(AudioConfig::parse("speed = 0.1").unwrap().speed, MIN_SPEED);
        assert_eq!(AudioConfig::parse("speed = nan").unwrap().speed, 1.0);
        assert!(AudioConfig::parse("speed = \"fast\"").is_err());
    }

    #[test]
    fn watcher_sees_changes() {
        let dir = std::env::temp_dir().join(format!("archentic-audio-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audio.toml");
        std::fs::write(&path, "voice = \"serena\"\n").unwrap();
        let mut w = ConfigWatcher::new(path.clone());
        assert!(w.poll().is_none(), "unchanged file");
        // different size, so the change is seen even within the mtime resolution
        std::fs::write(&path, "voice = \"vivian\"\nspeed = 0.8\n").unwrap();
        let c = w.poll().expect("change seen").unwrap();
        assert_eq!((c.voice.as_str(), c.speed), ("vivian", 0.8));
        assert!(w.poll().is_none());
        std::fs::write(&path, "speed = \"x\"\n").unwrap();
        assert!(w.poll().unwrap().is_err());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(w.poll().unwrap().unwrap(), AudioConfig::default());
        assert!(w.poll().is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restart_fields() {
        let a = AudioConfig::default();
        let b = AudioConfig {
            voice: "vivian".into(),
            speed: 1.5,
            ..a.clone()
        };
        assert!(restart_fields_changed(&a, &b).is_empty());
        let c = AudioConfig {
            output: Some("x".into()),
            gain: 2.0,
            ..a.clone()
        };
        assert_eq!(restart_fields_changed(&a, &c), vec!["output", "gain"]);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let c = AudioConfig::load(Path::new("/nonexistent/archentic/audio.toml")).unwrap();
        assert_eq!(c, AudioConfig::default());
    }
}
