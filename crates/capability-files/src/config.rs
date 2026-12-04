//! Settings of the files module. Every path can be replaced through an environment variable,
//! so tests run against temp dirs. `files.toml` and `guardian.toml` are read again on every
//! search, so changes apply without a restart.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Default address of the MCP server (`/mcp`) and `/health`.
pub const DEFAULT_ADDR: &str = "127.0.0.1:8894";

/// Where to search when `files.toml` names nothing (those that exist).
pub const DEFAULT_ROOTS: [&str; 6] = [
    "~/Bilder",
    "~/Dokumente",
    "~/Downloads",
    "~/Schreibtisch",
    "~/Pictures",
    "~/Documents",
];

/// Optional file `~/.config/archentic/files.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Folders to search (replaces the defaults). `~` and `$HOME` are expanded.
    pub roots: Vec<String>,
    /// Folders never searched, in addition to hidden folders and secrets directories.
    pub exclude: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            roots: DEFAULT_ROOTS.iter().map(|s| s.to_string()).collect(),
            exclude: Vec::new(),
        }
    }
}

impl Settings {
    /// Reads the settings file; a missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|e| format!("invalid settings in {}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }
}

/// `secret_dirs` from the guardian's `guardian.toml` (the core's never-list). A missing or
/// broken file gives none; folders named `secrets` are skipped anyway.
pub fn secret_dirs(guardian_file: &Path, home: &Path) -> Vec<PathBuf> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Rules {
        secret_dirs: Vec<String>,
    }
    let Ok(text) = std::fs::read_to_string(guardian_file) else {
        return Vec::new();
    };
    toml::from_str::<Rules>(&text)
        .map(|r| r.secret_dirs.iter().map(|d| expand_home(d, home)).collect())
        .unwrap_or_default()
}

pub fn expand_home(p: &str, home: &Path) -> PathBuf {
    let p = p.trim().trim_end_matches('/');
    if p == "~" || p == "$HOME" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else if let Some(rest) = p.strip_prefix("$HOME/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub addr: String,
    pub home: PathBuf,
    /// `files.toml`
    pub settings_file: PathBuf,
    /// The guardian's `guardian.toml` (for `secret_dirs`).
    pub guardian_file: PathBuf,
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
        let path = |var: &str, default: PathBuf| get(var).map(PathBuf::from).unwrap_or(default);
        Self {
            addr: addr
                .or_else(|| get("ARCHENTIC_FILES_ADDR"))
                .unwrap_or_else(|| DEFAULT_ADDR.into()),
            settings_file: path(
                "ARCHENTIC_FILES_CONFIG",
                archentic_config.join("files.toml"),
            ),
            guardian_file: path(
                "ARCHENTIC_FILES_GUARDIAN",
                archentic_config.join("guardian.toml"),
            ),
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
            ("ARCHENTIC_CONFIG_DIR", "/home/x/.config/archentic-test"),
        ]
        .into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None);
        assert_eq!(
            c.settings_file,
            PathBuf::from("/home/x/.config/archentic-test/files.toml")
        );
        assert_eq!(
            c.guardian_file,
            PathBuf::from("/home/x/.config/archentic-test/guardian.toml")
        );
    }

    #[test]
    fn defaults_follow_home() {
        let env: HashMap<&str, &str> = [("HOME", "/home/x")].into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None);
        assert_eq!(c.addr, DEFAULT_ADDR);
        assert_eq!(
            c.settings_file,
            PathBuf::from("/home/x/.config/archentic/files.toml")
        );
        assert_eq!(
            c.guardian_file,
            PathBuf::from("/home/x/.config/archentic/guardian.toml")
        );
    }

    #[test]
    fn settings_and_secret_dirs_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("files.toml");
        assert_eq!(Settings::load(&f).unwrap(), Settings::default());
        std::fs::write(
            &f,
            "roots = [\"~/Fotos\"]\nexclude = [\"~/Fotos/privat\"]\n",
        )
        .unwrap();
        let s = Settings::load(&f).unwrap();
        assert_eq!(s.roots, ["~/Fotos"]);
        std::fs::write(&f, "rootz = []\n").unwrap();
        assert!(Settings::load(&f).is_err());

        let g = dir.path().join("guardian.toml");
        std::fs::write(&g, "secret_dirs = [\"~/p/secrets/\", \"/abs/x\"]\n").unwrap();
        assert_eq!(
            secret_dirs(&g, Path::new("/home/x")),
            [PathBuf::from("/home/x/p/secrets"), PathBuf::from("/abs/x")]
        );
        assert!(secret_dirs(&dir.path().join("none"), Path::new("/h")).is_empty());
    }
}
