//! Settings of the desktop module. Every file and program path can be replaced through an
//! environment variable, so tests run against temp dirs and fake programs.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use serde::Deserialize;

/// Default address of the MCP server (`/mcp`) and `/health`.
pub const DEFAULT_ADDR: &str = "127.0.0.1:8892";

/// How ghostty follows a text size change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GhosttyScaling {
    /// ghostty (GTK) multiplies its `font-size` by GTK's text scaling factor (`gtk-xft-dpi`), so
    /// the GTK change already reaches it (open windows too, measured with ghostty 1.4);
    /// `font-size` stays at its base value.
    Gtk,
    /// Write `font-size = base × factor` into the ghostty config and reload open windows with
    /// SIGUSR2. Only right for a ghostty that ignores GTK's text scaling (it would scale twice).
    FontSize,
}

/// Optional file `~/.config/archentic/desktop.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub ghostty_scaling: GhosttyScaling,
    /// Briefly maximize and restore open ghostty windows so they re-read the text scale (only
    /// needed for a ghostty that notices it on a resize only; off by default).
    pub ghostty_nudge: bool,
    /// Change Brave's default zoom too.
    pub brave: bool,
    /// How often to check whether a waiting Brave zoom change can be written (seconds).
    pub brave_poll_s: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ghostty_scaling: GhosttyScaling::Gtk,
            ghostty_nudge: false,
            brave: true,
            brave_poll_s: 5,
        }
    }
}

impl Settings {
    pub fn brave_poll(&self) -> Duration {
        Duration::from_secs(self.brave_poll_s.max(1))
    }
}

/// Programs and files the module touches.
#[derive(Debug, Clone)]
pub struct Paths {
    pub hyprctl: PathBuf,
    pub theme: PathBuf,
    pub gsettings: PathBuf,
    /// `kill`, used to send SIGUSR2 to ghostty.
    pub kill: PathBuf,
    pub ghostty_config: PathBuf,
    /// Brave's user data dir (holds `Default/`, `Profile 1/`, …).
    pub brave_dir: PathBuf,
    pub shell_config: PathBuf,
    /// Remembered base values (`desktop-base.json`).
    pub base_file: PathBuf,
    /// `/proc`, to find running ghostty and Brave processes.
    pub proc_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub addr: String,
    pub paths: Paths,
    pub settings: Settings,
}

impl Config {
    /// Settings from the process environment.
    pub fn from_env(addr: Option<String>) -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok().filter(|v| !v.is_empty()), addr)
    }

    /// Settings from any variable lookup (tests pass a map).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>, addr: Option<String>) -> Result<Self> {
        let home = PathBuf::from(get("HOME").unwrap_or_else(|| "/root".into()));
        let config_home = get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        // the settings folder of the instance (a test instance has its own)
        let archentic_config = get("ARCHENTIC_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| config_home.join("archentic"));
        let data_dir = get("ARCHENTIC_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share/archentic"));
        let path = |var: &str, default: PathBuf| get(var).map(PathBuf::from).unwrap_or(default);

        let paths = Paths {
            hyprctl: path("ARCHENTIC_DESKTOP_HYPRCTL", "hyprctl".into()),
            theme: path("ARCHENTIC_DESKTOP_THEME", "theme".into()),
            gsettings: path("ARCHENTIC_DESKTOP_GSETTINGS", "gsettings".into()),
            kill: path("ARCHENTIC_DESKTOP_KILL", "kill".into()),
            ghostty_config: path(
                "ARCHENTIC_DESKTOP_GHOSTTY_CONFIG",
                config_home.join("ghostty/config"),
            ),
            brave_dir: path(
                "ARCHENTIC_DESKTOP_BRAVE_DIR",
                config_home.join("BraveSoftware/Brave-Browser"),
            ),
            shell_config: path(
                "ARCHENTIC_DESKTOP_SHELL_CONFIG",
                archentic_config.join("shell.toml"),
            ),
            base_file: path(
                "ARCHENTIC_DESKTOP_BASE_FILE",
                data_dir.join("desktop-base.json"),
            ),
            proc_dir: path("ARCHENTIC_DESKTOP_PROC", "/proc".into()),
        };

        let settings_file = path(
            "ARCHENTIC_DESKTOP_CONFIG",
            archentic_config.join("desktop.toml"),
        );
        let settings = match std::fs::read_to_string(&settings_file) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("invalid settings in {}", settings_file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                return Err(e).with_context(|| format!("cannot read {}", settings_file.display()));
            }
        };

        Ok(Self {
            addr: addr
                .or_else(|| get("ARCHENTIC_DESKTOP_ADDR"))
                .unwrap_or_else(|| DEFAULT_ADDR.into()),
            paths,
            settings,
        })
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
            ("ARCHENTIC_DATA_DIR", "/t/data"),
        ]
        .into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None).unwrap();
        assert_eq!(c.paths.shell_config, PathBuf::from("/t/cfg/shell.toml"));
        assert_eq!(
            c.paths.base_file,
            PathBuf::from("/t/data/desktop-base.json")
        );
        // the person's real programs stay where they are
        assert_eq!(
            c.paths.ghostty_config,
            PathBuf::from("/home/x/.config/ghostty/config")
        );
    }

    #[test]
    fn defaults_follow_home() {
        let env: HashMap<&str, &str> = [("HOME", "/home/x")].into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None).unwrap();
        assert_eq!(c.addr, DEFAULT_ADDR);
        assert_eq!(
            c.paths.ghostty_config,
            PathBuf::from("/home/x/.config/ghostty/config")
        );
        assert_eq!(
            c.paths.base_file,
            PathBuf::from("/home/x/.local/share/archentic/desktop-base.json")
        );
        assert_eq!(c.settings.ghostty_scaling, GhosttyScaling::Gtk);
    }

    #[test]
    fn settings_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("desktop.toml");
        std::fs::write(
            &f,
            "ghostty_scaling = \"font-size\"\nghostty_nudge = true\n",
        )
        .unwrap();
        let fs = f.to_string_lossy().to_string();
        let env: HashMap<&str, &str> =
            [("HOME", "/home/x"), ("ARCHENTIC_DESKTOP_CONFIG", &fs)].into();
        let c = Config::from_lookup(
            |k| env.get(k).map(|v| v.to_string()),
            Some("127.0.0.1:1".into()),
        )
        .unwrap();
        assert_eq!(c.settings.ghostty_scaling, GhosttyScaling::FontSize);
        assert!(c.settings.ghostty_nudge);
        assert_eq!(c.addr, "127.0.0.1:1");
    }
}
