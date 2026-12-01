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
}

/// Values given on the command line (they win over the file).
#[derive(Debug, Default, Clone)]
pub struct Overrides {
    pub addr: Option<String>,
    pub socket: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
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

/// `$XDG_RUNTIME_DIR/archentic/core.sock`
pub fn default_socket_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("archentic")
        .join(protocol::SOCKET_NAME)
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
    }
}
