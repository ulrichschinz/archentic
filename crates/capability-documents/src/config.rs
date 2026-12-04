//! Settings of the documents module: environment variables (tests point everything at temp
//! dirs and fake programs) and the optional `~/.config/archentic/documents.toml`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

/// Default address of the MCP server (`/mcp`) and `/health`.
pub const DEFAULT_ADDR: &str = "127.0.0.1:8895";

/// Browsers that can print HTML to PDF headless, in the order they are tried. Brave comes last:
/// on `machine` (Brave 1.x, 2026-12) `brave --headless=new --print-to-pdf` never writes the
/// file and does not exit, while Google Chrome does the same in about half a second.
pub const BROWSERS: [&str; 5] = [
    "chromium",
    "google-chrome-stable",
    "google-chrome",
    "brave",
    "brave-browser",
];

/// Optional file `~/.config/archentic/documents.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Folder of the documents (default `~/.local/share/archentic/documents`).
    pub dir: Option<PathBuf>,
    /// Browser for PDFs (name or path); default: the first of [`BROWSERS`] found.
    pub pdf_browser: Option<String>,
    /// Longest wait for one PDF (seconds, default 60).
    pub pdf_timeout_s: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub addr: String,
    /// Where the `<id>.md`, `<id>.html` and `<id>.pdf` files live.
    pub dir: PathBuf,
    /// Browser name or path for PDFs; `None` = search [`BROWSERS`].
    pub pdf_browser: Option<String>,
    pub pdf_timeout_s: u64,
    /// Where programs are looked up (`PATH`; `ARCHENTIC_DOCUMENTS_PATH` in tests).
    pub search_path: String,
    /// Folders where the CUPS scheduler `cupsd` would be (to tell "not installed" from "no `lp`").
    pub sbin_dirs: Vec<PathBuf>,
}

impl Config {
    pub fn from_env(addr: Option<String>) -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok().filter(|v| !v.is_empty()), addr)
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>, addr: Option<String>) -> Result<Self> {
        let home = PathBuf::from(get("HOME").unwrap_or_else(|| "/root".into()));
        let config_home = get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        // the settings folder of the instance (a test instance has its own)
        let archentic_config = get("ARCHENTIC_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| config_home.join("archentic"));
        // the data folder of the instance (a test instance has its own)
        let data_dir = get("ARCHENTIC_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                get("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".local/share"))
                    .join("archentic")
            });
        let settings_file = get("ARCHENTIC_DOCUMENTS_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|| archentic_config.join("documents.toml"));
        let settings: Settings = match std::fs::read_to_string(&settings_file) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("invalid settings in {}", settings_file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => {
                return Err(e).with_context(|| format!("cannot read {}", settings_file.display()));
            }
        };
        let dir = get("ARCHENTIC_DOCUMENTS_DIR")
            .map(PathBuf::from)
            .or(settings.dir.map(|d| expand_home(&d, &home)))
            .unwrap_or_else(|| data_dir.join("documents"));
        let sbin_dirs = match get("ARCHENTIC_DOCUMENTS_SBIN") {
            Some(s) => std::env::split_paths(&s).collect(),
            None => vec![
                "/usr/bin".into(),
                "/usr/sbin".into(),
                "/usr/local/sbin".into(),
            ],
        };
        Ok(Self {
            addr: addr
                .or_else(|| get("ARCHENTIC_DOCUMENTS_ADDR"))
                .unwrap_or_else(|| DEFAULT_ADDR.into()),
            dir,
            pdf_browser: get("ARCHENTIC_DOCUMENTS_BROWSER").or(settings.pdf_browser),
            pdf_timeout_s: settings.pdf_timeout_s.unwrap_or(60).max(5),
            search_path: get("ARCHENTIC_DOCUMENTS_PATH")
                .or_else(|| get("PATH"))
                .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()),
            sbin_dirs,
        })
    }

    /// A program by name (searched in [`Config::search_path`]) or by path.
    pub fn which(&self, program: &str) -> Option<PathBuf> {
        which_in(program, &self.search_path)
    }
}

fn expand_home(p: &Path, home: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p.to_path_buf(),
    }
}

/// Look `program` up in a `PATH`-like list; a name with `/` is taken as a path.
pub fn which_in(program: &str, search_path: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = |p: &Path| {
        p.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    if program.contains('/') {
        let p = PathBuf::from(program);
        return executable(&p).then_some(p);
    }
    std::env::split_paths(search_path)
        .map(|d| d.join(program))
        .find(|p| executable(p))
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
        assert_eq!(c.dir, PathBuf::from("/t/data/documents"));
    }

    #[test]
    fn defaults_follow_home() {
        let env: HashMap<&str, &str> = [("HOME", "/home/x"), ("PATH", "/nowhere")].into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None).unwrap();
        assert_eq!(c.addr, DEFAULT_ADDR);
        assert_eq!(
            c.dir,
            PathBuf::from("/home/x/.local/share/archentic/documents")
        );
        assert_eq!(c.pdf_timeout_s, 60);
        assert_eq!(c.which("sh"), None);
        assert!(which_in("sh", "/usr/bin:/bin").is_some());
    }

    #[test]
    fn settings_file_and_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("documents.toml");
        std::fs::write(
            &f,
            "dir = \"~/Briefe\"\npdf_browser = \"chromium\"\npdf_timeout_s = 1\n",
        )
        .unwrap();
        let fs = f.display().to_string();
        let env: HashMap<&str, &str> =
            [("HOME", "/home/x"), ("ARCHENTIC_DOCUMENTS_CONFIG", &fs)].into();
        let c = Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None).unwrap();
        assert_eq!(c.dir, PathBuf::from("/home/x/Briefe"));
        assert_eq!(c.pdf_browser.as_deref(), Some("chromium"));
        assert_eq!(c.pdf_timeout_s, 5);
        std::fs::write(&f, "colour = 1\n").unwrap();
        assert!(Config::from_lookup(|k| env.get(k).map(|v| v.to_string()), None).is_err());
    }
}
