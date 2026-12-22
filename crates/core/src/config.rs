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
    /// Path of the Unix socket. `$VAR` and `~` are expanded (as in `data_dir`, `modules_dir`,
    /// `cache_dir`), e.g. `$XDG_RUNTIME_DIR/archentic-test/core.sock`.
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
    /// How many background runs work at the same time (default 3, 1 to 8). More wait for a free
    /// place; that is recorded as the limit `background_parallel`.
    pub background_parallel: Option<usize>,
    /// When Archy does not speak up by herself except for urgent things (reminders with a time),
    /// `HH:MM-HH:MM` (default `22:00-07:00`; empty = none).
    pub quiet_hours: Option<String>,
    /// From this size on (tokens of input including cache) the main session is due for a fresh
    /// start with a handover note (step 7b, default 150000).
    pub session_fresh_tokens: Option<u64>,
    /// Folder of the shared brain (step 7b): `memory/`, `lessons.md`, `requests/`, `dreams/`,
    /// `handover/`, `personas/` and the Markdown export. Empty or missing = as before (data
    /// directory, personas in the config directory). `~` is expanded. Takes effect at the next
    /// start of the core; `archyctl brain move <target>` copies the files.
    pub brain_dir: Option<PathBuf>,
    /// The person's cockpit (step 8, `docs/project/contracts/step8-contract.md`): a folder of Markdown files
    /// with the cockpit's conventions (`AGENTS.md`, `USER.md`, `STATUS.md`, `journal/`, …),
    /// shared with other agents. When set, Archy reads it with the `brain_*` tools, her memory
    /// lives in `memory/archy/`, the handover of a fresh session is a journal entry and the
    /// dream report goes to `memory/archy/dreaming/`; requests, lessons and the Markdown export
    /// stay where `brain_dir` (else the data directory) puts them. Empty or missing = no
    /// cockpit (as before step 8). `~` is expanded. Takes effect at the next start of the core.
    ///
    /// The Mappe's cards live in its `proposals/` too; without a cockpit they go to
    /// `<data_dir>/proposals/` and the cockpit actions of cards are refused.
    pub cockpit_dir: Option<PathBuf>,
    /// Shared skills ([`crate::skills`]): also use the instructions in `<cockpit_dir>/skills/`
    /// (default true; without a cockpit it means nothing).
    pub use_cockpit_skills: Option<bool>,
    /// More folders with shared skills (`<id>/SKILL.md`), absolute or starting with `~`
    /// (default none).
    pub extra_skill_dirs: Option<Vec<PathBuf>>,
    /// runway, the person's task list (step 8): requests and reminders go there
    /// ([`crate::runway`]). Missing = local request files only.
    pub runway: Option<crate::runway::RunwayFile>,
    /// Step 8: upper limit of the morning run („Karten vorlegen“) in USD (default 1.0).
    pub mappe_morning_budget_usd: Option<f64>,
    /// Step 8: a card nobody answered expires after this many days unless it names its own
    /// `expires` (default 7).
    pub mappe_expiry_days: Option<u32>,
    /// Step 8e: how the generated rule texts (`skills/waechter/SKILL.md`, the guardian's section
    /// in the cockpit's `AGENTS.md`) name the person, e.g. `"Max"`. Empty or missing = „dein
    /// Mensch“ ([`crate::rules::Person`]).
    pub person_name: Option<String>,
    /// The nightly security look (`archyctl guard device`): `enabled`, `update_days`,
    /// `allow_ports` ([`crate::device_check::DeviceCheckFile`]).
    pub device_check: Option<crate::device_check::DeviceCheckFile>,
    /// Train connections ([`crate::trains`]): `enabled`, `url`.
    pub trains: Option<crate::trains::TrainsFile>,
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
    /// See [`FileConfig::session_fresh_tokens`].
    pub session_fresh_tokens: u64,
    /// Folder of the shared brain, `None` = as before (see [`FileConfig::brain_dir`]).
    pub brain_dir: Option<PathBuf>,
    /// The person's cockpit, `None` = none (see [`FileConfig::cockpit_dir`]).
    pub cockpit_dir: Option<PathBuf>,
    /// Where shared skills come from (see [`FileConfig::use_cockpit_skills`]).
    pub skills: crate::skills::SkillsConfig,
    /// runway (step 8), `None` = requests stay local files only.
    pub runway: Option<crate::runway::RunwayConfig>,
    /// The Mappe (step 8): morning budget, expiry.
    pub mappe: crate::mappe::MappeConfig,
    /// How the generated rule texts name the person (see [`FileConfig::person_name`]).
    pub person: crate::rules::Person,
    /// The nightly security look (see [`FileConfig::device_check`]).
    pub device_check: crate::device_check::DeviceCheckConfig,
    /// Train connections (see [`FileConfig::trains`]).
    pub trains: crate::trains::TrainsConfig,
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
    /// `brain_dir`; an empty path means "none" (wins over the file too).
    pub brain_dir: Option<PathBuf>,
    /// `cockpit_dir`; an empty path means "none" (wins over the file too).
    pub cockpit_dir: Option<PathBuf>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// `~/x` → `$HOME/x`; an empty path → `None`.
pub fn expand_home(p: &Path) -> Option<PathBuf> {
    let s = p.to_string_lossy();
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s == "~" {
        return Some(home());
    }
    if let Some(rest) = s.strip_prefix("~/") {
        return Some(home().join(rest));
    }
    Some(PathBuf::from(s))
}

/// `<config dir>/core.toml` (see [`config_dir`]).
pub fn default_config_path() -> PathBuf {
    config_dir().join("core.toml")
}

/// Settings of all archentic services: `$ARCHENTIC_CONFIG_DIR` (a test instance has its own),
/// else `$XDG_CONFIG_HOME/archentic`, else `~/.config/archentic`.
pub fn config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("ARCHENTIC_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    live_config_dir()
}

/// The settings folder of the production instance, whatever `$ARCHENTIC_CONFIG_DIR` says:
/// `$XDG_CONFIG_HOME/archentic`, else `~/.config/archentic` (a test instance protects it).
pub fn live_config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("archentic")
}

/// A path from `core.toml`: `$VAR`/`${VAR}` and a leading `~` expanded (e.g.
/// `$XDG_RUNTIME_DIR/archentic-test/core.sock`, `~/.local/share/archentic-test`).
fn expand_path(p: PathBuf) -> PathBuf {
    let s = crate::modules::expand_env(&p.to_string_lossy());
    expand_home(Path::new(&s)).unwrap_or(p)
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
            session_fresh_tokens: crate::session::DEFAULT_FRESH_TOKENS,
            brain_dir: None,
            cockpit_dir: None,
            skills: crate::skills::SkillsConfig::default(),
            runway: None,
            mappe: crate::mappe::MappeConfig::default(),
            person: crate::rules::Person::default(),
            device_check: crate::device_check::DeviceCheckConfig::default(),
            trains: crate::trains::TrainsConfig::default(),
        }
    }

    /// Defaults, then the file (if it exists), then the overrides.
    /// `file` = `None` means the default path; a missing default file is fine,
    /// a missing explicitly named file is an error.
    pub fn load(file: Option<&Path>, overrides: Overrides) -> Result<Self> {
        let (path, explicit) = match file {
            Some(p) => (p.to_path_buf(), true),
            // a settings folder given on the command line has its own core.toml
            None => match &overrides.config_dir {
                Some(d) => (d.join("core.toml"), false),
                None => (default_config_path(), false),
            },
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
        if let Some(s) = o.socket.or(fc.socket.map(expand_path)) {
            c.socket = s;
        }
        if let Some(d) = o.data_dir.or(fc.data_dir.map(expand_path)) {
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
        if let Some(d) = &o.config_dir {
            // the manifests belong to the settings folder unless named on their own
            c.modules_dir = Some(d.join("modules.d"));
            c.config_dir = d.clone();
        }
        if let Some(d) = o.modules_dir.or(fc.modules_dir.map(expand_path)) {
            c.modules_dir = Some(d);
        }
        if let Some(d) = o.cache_dir.or(fc.cache_dir.map(expand_path)) {
            c.cache_dir = d;
        }
        c.web_dir = o.web_dir;
        if let Some(d) = o.brain_dir.or(fc.brain_dir) {
            c.brain_dir = expand_home(&d);
        }
        if let Some(d) = o.cockpit_dir.or(fc.cockpit_dir) {
            c.cockpit_dir = expand_home(&d);
        }
        if let Some(on) = fc.use_cockpit_skills {
            c.skills.use_cockpit = on;
        }
        if let Some(dirs) = fc.extra_skill_dirs {
            c.skills.extra_dirs = dirs.into_iter().map(expand_path).collect();
        }
        if let Some(b) = fc.mappe_morning_budget_usd {
            anyhow::ensure!(
                b > 0.0 && b <= 5.0,
                "mappe_morning_budget_usd must be above 0 and at most 5"
            );
            c.mappe.morning_budget_usd = b;
        }
        if let Some(d) = fc.mappe_expiry_days {
            anyhow::ensure!((1..=90).contains(&d), "mappe_expiry_days must be 1 to 90");
            c.mappe.expiry_days = d;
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
        if let Some(n) = fc.background_parallel {
            anyhow::ensure!(
                (1..=crate::hub::agenda::BACKGROUND_PARALLEL_MAX).contains(&n),
                "background_parallel must be 1 to {}",
                crate::hub::agenda::BACKGROUND_PARALLEL_MAX
            );
            c.agenda.background_parallel = n;
        }
        if let Some(q) = fc.quiet_hours {
            c.agenda.quiet_hours = if q.trim().is_empty() {
                None
            } else {
                Some(q.parse().map_err(anyhow::Error::msg)?)
            };
        }
        if let Some(t) = fc.session_fresh_tokens {
            anyhow::ensure!(
                (1_000..=2_000_000).contains(&t),
                "session_fresh_tokens must be between 1000 and 2000000"
            );
            c.session_fresh_tokens = t;
        }
        if let Some(name) = &fc.person_name {
            c.person = crate::rules::Person::named(name);
        }
        if let Some(d) = fc.device_check {
            c.device_check =
                crate::device_check::DeviceCheckConfig::from_file(d).map_err(anyhow::Error::msg)?;
        }
        if let Some(t) = fc.trains {
            c.trains = crate::trains::TrainsConfig::from_file(t).map_err(anyhow::Error::msg)?;
        }
        if let Some(r) = fc.runway {
            c.runway = crate::runway::RunwayConfig::from_file(r, &c.config_dir)?;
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
    fn paths_in_file_are_expanded() {
        let home = home();
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        let fc: FileConfig = toml::from_str(
            "socket = \"${XDG_RUNTIME_DIR}/archentic-test/core.sock\"\n\
             data_dir = \"~/.local/share/archentic-test\"\n\
             cache_dir = \"~/.cache/archentic-test/core\"",
        )
        .unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(
            c.socket,
            PathBuf::from(format!("{runtime}/archentic-test/core.sock"))
        );
        assert_eq!(c.data_dir, home.join(".local/share/archentic-test"));
        assert_eq!(c.cache_dir, home.join(".cache/archentic-test/core"));
    }

    #[test]
    fn skill_sources() {
        let c = Config::from_parts(FileConfig::default(), Overrides::default()).unwrap();
        assert!(c.skills.use_cockpit && c.skills.extra_dirs.is_empty());
        let fc: FileConfig = toml::from_str(
            "use_cockpit_skills = false\nextra_skill_dirs = [\"~/team/skills\", \"/srv/skills\"]",
        )
        .unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert!(!c.skills.use_cockpit);
        assert_eq!(
            c.skills.extra_dirs,
            vec![home().join("team/skills"), PathBuf::from("/srv/skills")]
        );
    }

    #[test]
    fn modules_follow_the_settings_folder() {
        let c = Config::from_parts(
            FileConfig::default(),
            Overrides {
                config_dir: Some("/t/cfg".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.config_dir, PathBuf::from("/t/cfg"));
        assert_eq!(c.modules_dir, Some(PathBuf::from("/t/cfg/modules.d")));
        // a folder of its own still wins (file or flag)
        let fc: FileConfig = toml::from_str("modules_dir = \"/t/mods\"").unwrap();
        let c = Config::from_parts(
            fc,
            Overrides {
                config_dir: Some("/t/cfg".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.modules_dir, Some(PathBuf::from("/t/mods")));
    }

    #[test]
    fn core_toml_is_looked_up_in_the_settings_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("core.toml"), "addr = \"127.0.0.1:9123\"\n").unwrap();
        let c = Config::load(
            None,
            Overrides {
                config_dir: Some(dir.path().to_path_buf()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.addr.port(), 9123);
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
        assert_eq!(c.agenda.background_parallel, 3);
        let fc: FileConfig = toml::from_str("background_parallel = 8").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.agenda.background_parallel, 8);
        for bad in ["0", "9"] {
            let fc: FileConfig = toml::from_str(&format!("background_parallel = {bad}")).unwrap();
            assert!(
                Config::from_parts(fc, Overrides::default()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn session_fresh_tokens_from_file() {
        let c = Config::from_parts(FileConfig::default(), Overrides::default()).unwrap();
        assert_eq!(c.session_fresh_tokens, 150_000);
        let fc: FileConfig = toml::from_str("session_fresh_tokens = 90000").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.session_fresh_tokens, 90_000);
        let fc: FileConfig = toml::from_str("session_fresh_tokens = 10").unwrap();
        assert!(Config::from_parts(fc, Overrides::default()).is_err());
    }

    #[test]
    fn brain_dir_from_file() {
        let c = Config::from_parts(FileConfig::default(), Overrides::default()).unwrap();
        assert_eq!(c.brain_dir, None);
        let fc: FileConfig = toml::from_str("brain_dir = \"\"").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.brain_dir, None);
        let fc: FileConfig = toml::from_str("brain_dir = \"/srv/brain\"").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.brain_dir, Some(PathBuf::from("/srv/brain")));
        let fc: FileConfig = toml::from_str("brain_dir = \"~/brain\"").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.brain_dir, Some(home().join("brain")));
        // an empty override switches it off
        let fc: FileConfig = toml::from_str("brain_dir = \"/srv/brain\"").unwrap();
        let c = Config::from_parts(
            fc,
            Overrides {
                brain_dir: Some(PathBuf::new()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.brain_dir, None);
    }

    #[test]
    fn cockpit_dir_from_file() {
        let c = Config::from_parts(FileConfig::default(), Overrides::default()).unwrap();
        assert_eq!(c.cockpit_dir, None);
        // a core.toml of step 7b stays readable and means what it meant
        let fc: FileConfig = toml::from_str("brain_dir = \"/srv/brain\"").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.brain_dir, Some(PathBuf::from("/srv/brain")));
        assert_eq!(c.cockpit_dir, None);
        let fc: FileConfig =
            toml::from_str("cockpit_dir = \"~/cockpit\"\nbrain_dir = \"\"").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert_eq!(c.cockpit_dir, Some(home().join("cockpit")));
        assert_eq!(c.brain_dir, None);
        let fc: FileConfig = toml::from_str("cockpit_dir = \"/c\"").unwrap();
        let c = Config::from_parts(
            fc,
            Overrides {
                cockpit_dir: Some(PathBuf::new()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(c.cockpit_dir, None);
    }

    #[test]
    fn speak_text_turns_from_file() {
        let fc: FileConfig = toml::from_str("speak_text_turns = true").unwrap();
        let c = Config::from_parts(fc, Overrides::default()).unwrap();
        assert!(c.speak_text_turns);
    }
}
