//! Settings of the vision module. Every file and program path can be replaced through an
//! environment variable, so tests run against temp dirs and a fake ffmpeg.
//!
//! The settings file `~/.config/archentic/vision.toml` is read again on every `look`, so a
//! changed `device` or `test_image` applies without a restart.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Default address of the MCP server (`/mcp`) and `/health`.
pub const DEFAULT_ADDR: &str = "127.0.0.1:8893";

/// How many pictures stay in the cache directory.
pub const DEFAULT_KEEP: usize = 50;

/// Optional file `~/.config/archentic/vision.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The camera (V4L2 device).
    pub device: String,
    /// For checks: deliver this picture instead of one from the camera.
    pub test_image: Option<String>,
    /// Seconds the camera runs before the picture is taken (exposure and focus settle).
    pub warmup_s: f64,
    /// Longest side of the stored JPEG in pixels.
    pub max_side: u32,
    /// V4L2 input format; `mjpeg` lets the camera deliver large frames fast. Empty: the
    /// camera's default. If the camera refuses format or size, `look` tries again without.
    pub input_format: Option<String>,
    /// Capture size, e.g. `1920x1080` (sharp enough to read a letter). Empty: the default.
    pub video_size: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: "/dev/video0".into(),
            test_image: None,
            warmup_s: 1.0,
            max_side: 1600,
            input_format: Some("mjpeg".into()),
            video_size: Some("1920x1080".into()),
        }
    }
}

impl Settings {
    /// Reads the settings file; a missing file gives the defaults. `~` in paths is expanded.
    pub fn load(path: &Path, home: &Path) -> Result<Self, String> {
        let mut s: Settings = match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|e| format!("invalid settings in {}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        s.test_image = s
            .test_image
            .filter(|p| !p.trim().is_empty())
            .map(|p| expand_home(&p, home));
        s.device = expand_home(&s.device, home);
        s.input_format = s.input_format.filter(|f| !f.trim().is_empty());
        s.video_size = s.video_size.filter(|v| !v.trim().is_empty());
        s.max_side = s.max_side.clamp(64, 4096);
        s.warmup_s = s.warmup_s.clamp(0.0, 10.0);
        Ok(s)
    }
}

fn expand_home(p: &str, home: &Path) -> String {
    if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest).display().to_string()
    } else if let Some(rest) = p.strip_prefix("$HOME/") {
        home.join(rest).display().to_string()
    } else {
        p.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub addr: String,
    pub home: PathBuf,
    /// `vision.toml`
    pub settings_file: PathBuf,
    /// Where the pictures go (`~/.cache/archentic/vision/`).
    pub cache_dir: PathBuf,
    pub ffmpeg: PathBuf,
    pub keep: usize,
}

impl Config {
    /// Settings from the process environment.
    pub fn from_env(addr: Option<String>) -> Self {
        Self::from_lookup(|k| std::env::var(k).ok().filter(|v| !v.is_empty()), addr)
    }

    /// Settings from any variable lookup (tests pass a map).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>, addr: Option<String>) -> Self {
        let home = PathBuf::from(get("HOME").unwrap_or_else(|| "/root".into()));
        let config_home = get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        // the settings folder of the instance (a test instance has its own)
        let archentic_config = get("ARCHENTIC_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| config_home.join("archentic"));
        let cache_home = get("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"));
        let path = |var: &str, default: PathBuf| get(var).map(PathBuf::from).unwrap_or(default);
        Self {
            addr: addr
                .or_else(|| get("ARCHENTIC_VISION_ADDR"))
                .unwrap_or_else(|| DEFAULT_ADDR.into()),
            settings_file: path(
                "ARCHENTIC_VISION_CONFIG",
                archentic_config.join("vision.toml"),
            ),
            cache_dir: path(
                "ARCHENTIC_VISION_CACHE_DIR",
                cache_home.join("archentic/vision"),
            ),
            ffmpeg: path("ARCHENTIC_VISION_FFMPEG", "ffmpeg".into()),
            keep: get("ARCHENTIC_VISION_KEEP")
                .and_then(|v| v.parse().ok())
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_KEEP),
            home,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn instance_folders_from_env() {
        let env: HashMap<&str, &str> = [
            ("HOME", "/home/x"),
            ("ARCHENTIC_CONFIG_DIR", "/t/cfg"),
            ("ARCHENTIC_VISION_CACHE_DIR", "/t/cache/vision"),
        ]
        .into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None);
        assert_eq!(c.settings_file, PathBuf::from("/t/cfg/vision.toml"));
        assert_eq!(c.cache_dir, PathBuf::from("/t/cache/vision"));
    }

    #[test]
    fn defaults_follow_home() {
        let env: HashMap<&str, &str> = [("HOME", "/home/x")].into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None);
        assert_eq!(c.addr, DEFAULT_ADDR);
        assert_eq!(
            c.settings_file,
            PathBuf::from("/home/x/.config/archentic/vision.toml")
        );
        assert_eq!(
            c.cache_dir,
            PathBuf::from("/home/x/.cache/archentic/vision")
        );
        assert_eq!(c.keep, 50);
    }

    #[test]
    fn settings_file_is_read_and_missing_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("vision.toml");
        let home = Path::new("/home/x");
        assert_eq!(Settings::load(&f, home).unwrap(), Settings::default());
        std::fs::write(
            &f,
            "device = \"/dev/video2\"\ntest_image = \"~/brief.png\"\nmax_side = 99999\n",
        )
        .unwrap();
        let s = Settings::load(&f, home).unwrap();
        assert_eq!(s.device, "/dev/video2");
        assert_eq!(s.test_image.as_deref(), Some("/home/x/brief.png"));
        assert_eq!(s.max_side, 4096);
        std::fs::write(&f, "test_image = \"\"\n").unwrap();
        assert_eq!(Settings::load(&f, home).unwrap().test_image, None);
        std::fs::write(&f, "devise = 1\n").unwrap();
        assert!(Settings::load(&f, home).is_err());
    }
}
