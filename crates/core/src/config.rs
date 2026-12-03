//! Settings: defaults, optional `~/.config/archentic/core.toml`, command line overrides.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use serde::Deserialize;

/// Contents of `core.toml`. Every key is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    /// TCP address for WebSocket and MCP, e.g. `127.0.0.1:8890`.
    pub addr: Option<String>,
    /// Path of the Unix socket.
    pub socket: Option<PathBuf>,
    /// Data directory (action log, conversation, state).
    pub data_dir: Option<PathBuf>,
    /// IANA time zone; default: from `/etc/localtime`.
    pub timezone: Option<String>,
    /// Extra browser origins allowed to open `/events` (e.g. `https://machine-1.example.ts.net:8443`).
    /// Pages on 127.0.0.1, localhost and [::1] are always allowed.
    pub allowed_origins: Option<Vec<String>>,
    /// Also send `speak` (sentences for TTS) for typed and check turns. Default false: only
    /// spoken turns are answered aloud.
    pub speak_text_turns: Option<bool>,
    /// Take snapper snapshots of `root` and `home` before changes (default true). Off only for
    /// test instances; every change is then logged with a snapshot warning.
    pub snapshots: Option<bool>,
    /// Folder of module manifests (default `~/.config/archentic/modules.d`).
    pub modules_dir: Option<PathBuf>,
    /// Cache folder of the core, e.g. for the stage thumbnails (default
    /// `~/.cache/archentic/core`).
    pub cache_dir: Option<PathBuf>,
    /// Agent Archy's snapshots younger than this stay, all of them (default 48).
    pub snapshot_keep_all_hours: Option<u32>,
    /// After that, the newest one per calendar day stays for this many days (default 14).
    pub snapshot_keep_daily_days: Option<u32>,
    /// Upper limit of one background run (a request Archy works on by herself) in USD
    /// (default 0.5).
    pub background_budget_usd: Option<f64>,
    /// Upper limit of all background runs of one day together in USD (default 2.0). When it is
    /// used up, no new background run starts that day; the person gets a notice.
    pub background_daily_usd: Option<f64>,
    /// When Archy does not speak up by herself except for urgent things (reminders with a time),
    /// `HH:MM-HH:MM` (default `22:00-07:00`; empty = none).
    pub quiet_hours: Option<String>,
}

/// Effective settings of the core.
#[derive(Debug, Clone)]
pub struct Config {
    pub addr: SocketAddr,
    pub socket: PathBuf,
    pub data_dir: PathBuf,
    pub timezone: String,
    /// How long to wait for the thinker after `interrupt` before closing the turn ourselves.
    pub cancel_grace: Duration,
    /// Extra browser origins for the WebSocket (see [`FileConfig::allowed_origins`]).
    pub allowed_origins: Vec<String>,
    /// Send `speak` for text/check turns too (see [`FileConfig::speak_text_turns`]).
    pub speak_text_turns: bool,
    /// See [`FileConfig::snapshots`].
    pub snapshots: bool,
    /// How long Agent Archy's own snapshots are kept (two pots, step 6).
    pub snapshot_retention: crate::snapshot::Retention,
    /// Folder of module manifests; `None` = no modules (tests).
    pub modules_dir: Option<PathBuf>,
    /// How often the module folder is read again and modules are checked.
    pub modules_poll: Duration,
    /// Cache folder (thumbnails of the stage in `thumbs/`).
    pub cache_dir: PathBuf,
    /// Serve the stage page from `<web_dir>/stage/` instead of the built-in copy (development).
    pub web_dir: Option<PathBuf>,
    /// Requests, background runs and notices (step 7).
    pub agenda: crate::hub::AgendaConfig,
    /// Settings folder of all archentic services (`~/.config/archentic`): `audio.toml`, the
    /// personas (step 7). Another one for test instances.
    pub config_dir: PathBuf,
}

/// Values given on the command line (they win over the file).
#[derive(Debug, Default, Clone)]
pub struct Overrides {
    pub addr: Option<String>,
    pub socket: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub modules_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub web_dir: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// `$XDG_CONFIG_HOME/archentic/core.toml`
pub fn default_config_path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("archentic")
        .join("core.toml")
}

/// `$XDG_CONFIG_HOME/archentic` (settings of all archentic services).
pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("archentic")
}

/// `$XDG_CONFIG_HOME/archentic/modules.d`
pub fn default_modules_dir() -> PathBuf {
    config_dir().join("modules.d")
}

/// `$XDG_RUNTIME_DIR/archentic/core.sock`
pub fn default_socket_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("archentic")
        .join(protocol::SOCKET_NAME)
}

/// `$XDG_CACHE_HOME/archentic/core`
pub fn default_cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".cache"))
        .join("archentic")
        .join("core")
}

/// `$XDG_DATA_HOME/archentic`
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local").join("share"))
        .join("archentic")
}

impl Config {
    /// Defaults only (no file).
    pub fn defaults() -> Self {
        Self {
            addr: protocol::DEFAULT_CORE_ADDR
                .parse()
                .expect("valid default address"),
            socket: default_socket_path(),
            data_dir: default_data_dir(),
            timezone: crate::clock::machine_timezone(),
            cancel_grace: Duration::from_secs(5),
            allowed_origins: Vec::new(),
            speak_text_turns: false,
            snapshots: true,
            snapshot_retention: crate::snapshot::Retention::default(),
            modules_dir: Some(default_modules_dir()),
            modules_poll: Duration::from_secs(2),
            cache_dir: default_cache_dir(),
            web_dir: None,
            agenda: crate::hub::AgendaConfig::default(),
            config_dir: config_dir(),
        }
    }

    /// Defaults, then the file (if it exists), then the overrides.
    /// `file` = `None` means the default path; a missing default file is fine,
    /// a missing explicitly named file is an error.
    pub fn load(file: Option<&Path>, overrides: Overrides) -> Result<Self> {
        let (path, explicit) = match file {
            Some(p) => (p.to_path_buf(), true),
            None => (default_config_path(), false),
        };
        let fc: FileConfig = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => {
                FileConfig::default()
            }
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        Self::from_parts(fc, overrides)
    }

    pub fn from_parts(fc: FileConfig, o: Overrides) -> Result<Self> {
        let mut c = Self::defaults();
        if let Some(addr) = o.addr.or(fc.addr) {
            c.addr = addr
                .parse()
                .with_context(|| format!("invalid address {addr}"))?;
        }
        if let Some(s) = o.socket.or(fc.socket) {
            c.socket = s;
        }
        if let Some(d) = o.data_dir.or(fc.data_dir) {
            c.data_dir = d;
        }
        if let Some(tz) = fc.timezone {
            anyhow::ensure!(
                crate::clock::parse_tz(&tz).is_some(),
                "unknown time zone {tz}"
            );
            c.timezone = tz;
        }
        if let Some(origins) = fc.allowed_origins {
            c.allowed_origins = origins;
        }
        if let Some(d) = o.modules_dir.or(fc.modules_dir) {
            c.modules_dir = Some(d);
        }
        if let Some(d) = o.cache_dir.or(fc.cache_dir) {
            c.cache_dir = d;
        }
        c.web_dir = o.web_dir;
        if let Some(d) = o.config_dir {
            c.config_dir = d;
        }
        if let Some(on) = fc.speak_text_turns {
            c.speak_text_turns = on;
        }
        if let Some(on) = fc.snapshots {
            c.snapshots = on;
        }
        if let Some(h) = fc.snapshot_keep_all_hours {
            anyhow::ensure!(h >= 1, "snapshot_keep_all_hours must be at least 1");
            c.snapshot_retention.keep_all_hours = h;
        }
        if let Some(d) = fc.snapshot_keep_daily_days {
            c.snapshot_retention.keep_daily_days = d;
        }
        if let Some(b) = fc.background_budget_usd {
            anyhow::ensure!(
                b > 0.0 && b <= 20.0,
                "background_budget_usd must be above 0 and at most 20"
            );
            c.agenda.background_budget_usd = b;
        }
        if let Some(b) = fc.background_daily_usd {
            anyhow::ensure!(
                b > 0.0 && b <= 100.0,
                "background_daily_usd must be above 0 and at most 100"
            );
            c.agenda.background_daily_usd = b;
        }
        if let Some(q) = fc.quiet_hours {
            c.agenda.quiet_hours = if q.trim().is_empty() {
                None
            } else {
                Some(q.parse().map_err(anyhow::Error::msg)?)
            };
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_win() {
        let fc: FileConfig =
            toml::from_str("addr = \"127.0.0.1:9000\"\nsocket = \"/tmp/a.sock\"").unwrap();
        let c = Config::from_parts(
            fc,
            Overrides {
                addr: Some("127.0.0.1:9001".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.addr.port(), 9001);
        assert_eq!(c.socket, PathBuf::from("/tmp/a.sock"));
    }

    #[test]
    fn missing_default_file_is_fine() {
        let c = Config::from_parts(FileConfig::default(), Overrides::default()).unwrap();
        assert_eq!(c.addr.port(), 8890);
        assert!(!c.speak_text_turns);
    }

    #[test]
    fn snapshot_retention_from_file() {
        let c = Config::from_parts(FileConfig::default(), Overrides::default()).unwrap();
        assert_eq!(c.snapshot_retention.keep_all_hours, 48);
        assert_eq!(c.snapshot_retention.keep_daily_days, 14);
        let fc: FileConfig =
            toml::from_str("snapshot_keep_all_hours = 24\nsnapshot_keep_daily_days = 7").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.snapshot_retention.keep_all_hours, 24);
        assert_eq!(c.snapshot_retention.keep_daily_days, 7);
        let fc: FileConfig = toml::from_str("snapshot_keep_all_hours = 0").unwrap();
        assert!(Config::from_parts(fc, Overrides::default()).is_err());
    }

    #[test]
    fn step7_settings() {
        let c = Config::from_parts(FileConfig::default(), Overrides::default()).unwrap();
        assert_eq!(c.agenda.background_budget_usd, 0.5);
        assert_eq!(c.agenda.background_daily_usd, 2.0);
        assert_eq!(c.agenda.quiet_hours, "22:00-07:00".parse().ok());
        let fc: FileConfig =
            toml::from_str("background_budget_usd = 0.2\nquiet_hours = \"23:00-06:30\"").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.agenda.background_budget_usd, 0.2);
        assert_eq!(c.agenda.quiet_hours, "23:00-06:30".parse().ok());
        let fc: FileConfig = toml::from_str("quiet_hours = \"\"").unwrap();
        assert!(
            Config::from_parts(fc, Overrides::default())
                .unwrap()
                .agenda
                .quiet_hours
                .is_none()
        );
        let fc: FileConfig = toml::from_str("quiet_hours = \"nachts\"").unwrap();
        assert!(Config::from_parts(fc, Overrides::default()).is_err());
        let fc: FileConfig = toml::from_str("background_budget_usd = 0.0").unwrap();
        assert!(Config::from_parts(fc, Overrides::default()).is_err());
    }

    #[test]
    fn speak_text_turns_from_file() {
        let fc: FileConfig = toml::from_str("speak_text_turns = true").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert!(c.speak_text_turns);
    }
}
