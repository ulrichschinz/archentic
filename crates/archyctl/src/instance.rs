//! Which archentic instance archyctl talks to (Stufe 0, `docs/project/contracts/stufe0-contract.md`): the
//! production instance (`archentic.target`, the person's real conversation) or the separate test
//! instance (`archentic-test.target`) that `archyctl check` uses by default.
//!
//! Everything about the test instance lives here: its places, the environment its check commands
//! get, its systemd units, starting and stopping it, waiting until it is ready, and putting it
//! back to a clean state before a check run.
//!
//! Places of the test instance (contract), each with a variable for tests:
//!
//! | what | default | override |
//! |---|---|---|
//! | core | `$XDG_RUNTIME_DIR/archentic-test/core.sock` (ws://127.0.0.1:8990/events) | `ARCHENTIC_TEST_CORE` |
//! | data | `~/.local/share/archentic-test` (as in the units, not from `XDG_DATA_HOME`) | `ARCHENTIC_TEST_DATA_DIR` |
//! | settings | `~/.config/archentic-test` | `ARCHENTIC_TEST_CONFIG_DIR` |
//! | cache | `~/.cache/archentic-test` | `ARCHENTIC_TEST_CACHE_DIR` |
//! | settings template | `<repo>/config/test/` | `ARCHENTIC_TEST_TEMPLATE` |
//! | test brain | `<repo>/checks/fixtures/brain/` | `ARCHENTIC_TEST_BRAIN` |
//! | systemctl | `systemctl` | `ARCHYCTL_SYSTEMCTL` |

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use protocol::Event;

use crate::conn::{self, Conn, Endpoint};

/// The systemd target of the production instance.
pub const LIVE_TARGET: &str = "archentic.target";
/// The systemd target of the test instance (not started at boot).
pub const TEST_TARGET: &str = "archentic-test.target";
/// Name of the test instance's folders (`~/.local/share/<this>`, `~/.config/<this>`, …) and of
/// its runtime directory (`$XDG_RUNTIME_DIR/<this>/core.sock`).
pub const TEST_NAME: &str = "archentic-test";
/// WebSocket address of the test core.
pub const TEST_CORE_ADDR: &str = "127.0.0.1:8990";
/// The results archive in the data folder: the reset keeps it.
pub const RESULTS_FILE: &str = "checks.jsonl";
/// The tempo bench results (`archyctl tempo --bench`): the reset keeps them too, so a bench run
/// can be compared with the one before.
pub const BENCH_FILE: &str = crate::tempo::BENCH_FILE;
/// Written into the test folders by the reset: a folder with it may be emptied again.
pub const MARKER_FILE: &str = ".archentic-test-instance";
/// Marker of a copied test brain (the same as in `checks/lib/brain_fixture.py`).
pub const BRAIN_MARKER_FILE: &str = ".archentic-test-brain";

/// Variables that point the commands of a check at a place of the production instance; for the
/// test instance they are removed from the commands' environment (the test instance's own
/// places follow from `ARCHENTIC_DATA_DIR`, `ARCHENTIC_CONFIG_DIR` and its `core.toml`).
const LIVE_ONLY_VARS: [&str; 8] = [
    "ARCHENTIC_BRAIN_DIR",
    "ARCHENTIC_COCKPIT_DIR",
    "ARCHENTIC_MODULES_DIR",
    "ARCHENTIC_DOCUMENTS_DIR",
    "ARCHENTIC_VISION_CONFIG",
    "ARCHENTIC_AUDIO_CONFIG",
    "ARCHENTIC_DESKTOP_SHELL_CONFIG",
    "ARCHENTIC_DESKTOP_BASE_FILE",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Live,
    Test,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Live => "live",
            Kind::Test => "test",
        }
    }
}

/// One archentic instance: where its core listens and where its files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub kind: Kind,
    pub endpoint: Endpoint,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    /// The core's `core.toml`.
    pub core_config: PathBuf,
    /// The systemd target that starts it.
    pub target: String,
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `$<xdg>` or `~/<fallback>`.
fn xdg(xdg: &str, fallback: &str) -> PathBuf {
    std::env::var_os(xdg)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(fallback))
}

/// The cache folder of the production instance: `$ARCHENTIC_CACHE_DIR`, else
/// `$XDG_CACHE_HOME/archentic`, else `~/.cache/archentic`.
pub fn live_cache_dir() -> PathBuf {
    var("ARCHENTIC_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| xdg("XDG_CACHE_HOME", ".cache").join("archentic"))
}

/// The default Unix socket of the test core: `$XDG_RUNTIME_DIR/archentic-test/core.sock`.
pub fn test_socket_path() -> PathBuf {
    let live = conn::default_socket_path();
    // `<runtime>/archentic/core.sock` → `<runtime>/archentic-test/core.sock`
    live.parent()
        .and_then(Path::parent)
        .map(|runtime| runtime.join(TEST_NAME).join(protocol::SOCKET_NAME))
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/{TEST_NAME}/{}", protocol::SOCKET_NAME)))
}

/// `ws://127.0.0.1:8990/events`.
pub fn test_ws_url() -> String {
    format!("ws://{TEST_CORE_ADDR}{}", protocol::EVENTS_PATH)
}

/// Is this the production core's address (its default socket, or port 8890 on this machine)?
/// A test run must never land there (Stufe 0 review).
pub fn is_live_endpoint(endpoint: &Endpoint) -> bool {
    match endpoint {
        Endpoint::Unix(p) => {
            let live = conn::default_socket_path();
            p == &live
                || std::fs::canonicalize(p)
                    .ok()
                    .zip(std::fs::canonicalize(&live).ok())
                    .is_some_and(|(a, b)| a == b)
        }
        Endpoint::Ws(u) => {
            let live_port = protocol::DEFAULT_CORE_ADDR.rsplit(':').next().unwrap_or("");
            let rest = u.split_once("://").map(|(_, r)| r).unwrap_or(u);
            let authority = rest.split('/').next().unwrap_or("");
            let host = authority
                .rsplit_once(':')
                .map(|(h, _)| h)
                .unwrap_or(authority);
            let port = authority.rsplit_once(':').map(|(_, p)| p).unwrap_or("");
            port == live_port && ["127.0.0.1", "localhost", "[::1]", "0.0.0.0"].contains(&host)
        }
    }
}

impl Instance {
    /// The production instance as archyctl has always seen it: the endpoint chosen from the
    /// flags and `ARCHENTIC_CORE`, the folders from the usual variables.
    pub fn live(endpoint: Endpoint) -> Self {
        let config_dir = crate::personal::config_dir();
        Instance {
            kind: Kind::Live,
            endpoint,
            data_dir: crate::timings::data_dir(),
            core_config: var("ARCHENTIC_CORE_CONFIG")
                .map(PathBuf::from)
                .unwrap_or_else(|| config_dir.join("core.toml")),
            config_dir,
            cache_dir: live_cache_dir(),
            target: LIVE_TARGET.into(),
        }
    }

    /// The test instance: its places from the contract (or the `ARCHENTIC_TEST_*` variables).
    /// `endpoint` (from `--ws`/`--socket`) replaces its core if given.
    pub fn test(endpoint: Option<Endpoint>) -> Self {
        let endpoint = endpoint
            .or_else(|| {
                var("ARCHENTIC_TEST_CORE").map(|c| conn::choose_endpoint(None, None, Some(c)))
            })
            .unwrap_or_else(|| Endpoint::Unix(test_socket_path()));
        // always below home, never from XDG_*_HOME: the test units and settings templates name
        // %h/.local/share/archentic-test etc., and reset must empty what the services use
        let dir = |over: &str, fallback: &str| {
            var(over)
                .map(PathBuf::from)
                .unwrap_or_else(|| home().join(fallback).join(TEST_NAME))
        };
        let config_dir = dir("ARCHENTIC_TEST_CONFIG_DIR", ".config");
        Instance {
            kind: Kind::Test,
            endpoint,
            data_dir: dir("ARCHENTIC_TEST_DATA_DIR", ".local/share"),
            core_config: config_dir.join("core.toml"),
            config_dir,
            cache_dir: dir("ARCHENTIC_TEST_CACHE_DIR", ".cache"),
            target: var("ARCHENTIC_TEST_TARGET").unwrap_or_else(|| TEST_TARGET.into()),
        }
    }

    pub fn is_test(&self) -> bool {
        self.kind == Kind::Test
    }

    /// The prefix of its units: `archentic-` or `archentic-test-`.
    pub fn unit_prefix(&self) -> &'static str {
        match self.kind {
            Kind::Live => "archentic-",
            Kind::Test => "archentic-test-",
        }
    }

    /// The unit of this instance for a unit name of the production instance, as check files
    /// write them (`restart = ["archentic-core"]`): `archentic-core` → `archentic-test-core`
    /// for the test instance. Other units (`stt`, `tts`: shared senses) stay as they are.
    pub fn unit(&self, name: &str) -> String {
        match (self.kind, name.strip_prefix("archentic-")) {
            (Kind::Test, Some(rest)) if !rest.starts_with("test-") => {
                format!("archentic-test-{rest}")
            }
            _ => name.to_string(),
        }
    }

    /// The environment of the `setup`/`verify`/`restore` commands of a check against this
    /// instance: `(set, remove)`.
    pub fn command_env(&self) -> (Vec<(String, String)>, Vec<String>) {
        let path = |p: &Path| p.display().to_string();
        let set = vec![
            ("ARCHENTIC_INSTANCE".into(), self.kind.as_str().into()),
            ("ARCHENTIC_CORE".into(), self.endpoint.to_string()),
            ("ARCHENTIC_DATA_DIR".into(), path(&self.data_dir)),
            ("ARCHENTIC_CONFIG_DIR".into(), path(&self.config_dir)),
            ("ARCHENTIC_CACHE_DIR".into(), path(&self.cache_dir)),
            ("ARCHENTIC_CORE_CONFIG".into(), path(&self.core_config)),
            ("ARCHENTIC_UNIT_PREFIX".into(), self.unit_prefix().into()),
        ];
        let remove = if self.is_test() {
            LIVE_ONLY_VARS.iter().map(|v| v.to_string()).collect()
        } else {
            Vec::new()
        };
        (set, remove)
    }

    /// Point this process at the instance (before any thread exists): the same variables as
    /// [`Instance::command_env`], so every part of archyctl (data, settings, brain, modules)
    /// reads the instance's files.
    ///
    /// # Safety
    /// Changes the process environment: call it only while no other thread runs.
    pub unsafe fn apply_to_process(&self) {
        let (set, remove) = self.command_env();
        for (k, v) in set {
            // SAFETY: the caller guarantees a single thread.
            unsafe { std::env::set_var(k, v) };
        }
        for k in remove {
            // SAFETY: as above.
            unsafe { std::env::remove_var(k) };
        }
    }

    /// Whether `snapshots` is on in its `core.toml` (missing file or key: on, the core's
    /// default). The test instance has `snapshots = false`.
    pub fn snapshots(&self) -> bool {
        snapshots_in(&self.core_config)
    }

    /// The capability modules the core should have connected: the manifests of kind
    /// `capability` in `<settings>/modules.d/`, as `module:<name>` (how `status` lists them).
    pub fn expected_modules(&self) -> Vec<String> {
        let dir = self.config_dir.join("modules.d");
        let Ok(all) = crate::modules::load_dir(&dir) else {
            return Vec::new();
        };
        let mut v: Vec<String> = all
            .into_iter()
            .filter_map(|(_, m)| m.ok())
            .filter(|m| m.kind == "capability")
            .map(|m| format!("module:{}", m.name))
            .collect();
        v.sort();
        v.dedup();
        v
    }
}

/// `snapshots` of a `core.toml` (default true).
pub fn snapshots_in(core_toml: &Path) -> bool {
    std::fs::read_to_string(core_toml)
        .ok()
        .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
        .and_then(|t| t.get("snapshots").and_then(|v| v.as_bool()))
        .unwrap_or(true)
}

/// Whether this archyctl talks to the test instance because a check command started it
/// (`ARCHENTIC_INSTANCE=test` from [`Instance::command_env`]): it marks its output with `[test]`.
pub fn test_from_env() -> bool {
    var("ARCHENTIC_INSTANCE").is_some_and(|v| v.trim() == "test")
}

// ---- systemctl ----------------------------------------------------------------------------------

/// `systemctl --user …`; `$ARCHYCTL_SYSTEMCTL` names another program (tests).
#[derive(Debug, Clone)]
pub struct Systemctl {
    pub program: String,
}

impl Systemctl {
    pub fn from_env() -> Self {
        Systemctl {
            program: var("ARCHYCTL_SYSTEMCTL").unwrap_or_else(|| "systemctl".into()),
        }
    }

    async fn run(&self, args: &[&str]) -> Result<std::process::Output> {
        tokio::process::Command::new(&self.program)
            .arg("--user")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .with_context(|| format!("cannot run {}", self.program))
    }

    /// `systemctl --user is-active --quiet <unit>`.
    pub async fn is_active(&self, unit: &str) -> Result<bool> {
        Ok(self
            .run(&["is-active", "--quiet", unit])
            .await?
            .status
            .success())
    }

    async fn verb(&self, verb: &str, unit: &str) -> Result<()> {
        let out = self.run(&[verb, unit]).await?;
        if !out.status.success() {
            let mut text = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if text.is_empty() {
                text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            }
            bail!(
                "{} --user {verb} {unit} failed ({}): {}",
                self.program,
                out.status,
                crate::format::short(&text, 300)
            );
        }
        Ok(())
    }

    pub async fn start(&self, unit: &str) -> Result<()> {
        self.verb("start", unit).await
    }

    pub async fn stop(&self, unit: &str) -> Result<()> {
        self.verb("stop", unit).await
    }
}

// ---- ready ----------------------------------------------------------------------------------------

/// How long the test instance may take to be ready after a start (`ARCHYCTL_READY_TIMEOUT_MS`).
pub fn ready_timeout() -> Duration {
    var("ARCHYCTL_READY_TIMEOUT_MS")
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(180))
}

/// What came of waiting for the instance.
#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    pub after: Duration,
    /// Clients that were expected but had not connected when the wait ended (only audio and
    /// modules; core and thinker are required).
    pub missing: Vec<String>,
}

/// Ask a fresh connection for `status` (2 s).
async fn status_of(endpoint: &Endpoint) -> Option<(bool, Vec<String>)> {
    let mut c = Conn::connect(endpoint, "archyctl").await.ok()?;
    c.send(Event::StatusRequest {}).ok()?;
    let wait = async {
        while let Some(env) = c.recv().await {
            if let Event::Status {
                thinker_connected,
                clients,
                ..
            } = env.event
            {
                return Some((thinker_connected, clients));
            }
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(2), wait)
        .await
        .ok()
        .flatten()
}

/// Wait until the core answers with a thinker and every client in `clients` (e.g. `audio`,
/// `module:vision`) connected. Without core or thinker within `timeout` it is an error; clients
/// still missing then are reported in [`Ready::missing`].
pub async fn wait_ready(
    endpoint: &Endpoint,
    clients: &[String],
    timeout: Duration,
) -> Result<Ready> {
    let started = Instant::now();
    let mut why = String::from("the core did not answer");
    loop {
        if let Some((thinker, have)) = status_of(endpoint).await {
            let missing: Vec<String> = clients
                .iter()
                .filter(|c| !have.iter().any(|h| h == *c))
                .cloned()
                .collect();
            if thinker && missing.is_empty() {
                return Ok(Ready {
                    after: started.elapsed(),
                    missing,
                });
            }
            why = if thinker {
                format!("still missing: {}", missing.join(", "))
            } else {
                "the core answers, but no thinker is connected".into()
            };
            if thinker && started.elapsed() >= timeout {
                return Ok(Ready {
                    after: started.elapsed(),
                    missing,
                });
            }
        }
        if started.elapsed() >= timeout {
            bail!("{why} within {:.0} s at {endpoint}", timeout.as_secs_f64());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

// ---- reset ------------------------------------------------------------------------------------

/// Where the reset takes the clean state from.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    /// The checkout (`@REPO@` in the template).
    pub repo: Option<PathBuf>,
    /// The settings template (`<repo>/config/test/`).
    pub template: Option<PathBuf>,
    /// Shipped personas (`<repo>/config/personas/`), when the template has none.
    pub personas: Option<PathBuf>,
    /// `<name>.example.toml` files (`<repo>/config/`), for `lanes.toml` and `audio.toml` when
    /// the template has none.
    pub examples: Option<PathBuf>,
    /// The test brain with made-up data (`<repo>/checks/fixtures/brain/`).
    pub brain: Option<PathBuf>,
    /// The production instance's folders: the reset refuses to touch them.
    pub protected: Vec<PathBuf>,
}

impl Sources {
    /// The sources of a checkout (`repo` = the folder with `config/` and `checks/`), with
    /// `ARCHENTIC_TEST_TEMPLATE` and `ARCHENTIC_TEST_BRAIN` replacing the template and the brain.
    pub fn of_repo(repo: Option<PathBuf>) -> Self {
        let sub = |p: &str| repo.as_ref().map(|r| r.join(p)).filter(|d| d.is_dir());
        Sources {
            template: var("ARCHENTIC_TEST_TEMPLATE")
                .map(PathBuf::from)
                .or_else(|| sub("config/test")),
            personas: sub("config/personas"),
            examples: sub("config"),
            brain: var("ARCHENTIC_TEST_BRAIN")
                .map(PathBuf::from)
                .or_else(|| sub("checks/fixtures/brain")),
            protected: protected_dirs(),
            repo,
        }
    }
}

static PROTECTED: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();

/// Remember the production instance's folders from the environment as it is now, before
/// [`Instance::apply_to_process`] points `ARCHENTIC_DATA_DIR` and `ARCHENTIC_CONFIG_DIR` at the
/// test instance.
pub fn remember_protected_dirs() {
    let _ = PROTECTED.set(live_dirs());
}

/// The production instance's data and settings folders (from the environment as
/// [`remember_protected_dirs`] saw it, and the defaults): never emptied or overwritten by a reset.
pub fn protected_dirs() -> Vec<PathBuf> {
    PROTECTED.get().cloned().unwrap_or_else(live_dirs)
}

fn live_dirs() -> Vec<PathBuf> {
    let mut v = vec![
        xdg("XDG_DATA_HOME", ".local/share").join("archentic"),
        xdg("XDG_CONFIG_HOME", ".config").join("archentic"),
        home().join(".local/share/archentic"),
        home().join(".config/archentic"),
        home(),
    ];
    for name in ["ARCHENTIC_DATA_DIR", "ARCHENTIC_CONFIG_DIR"] {
        if let Some(d) = var(name) {
            v.push(PathBuf::from(d));
        }
    }
    v
}

/// The checkout this archyctl belongs to: the parent of the checks directory (found as for
/// `archyctl check`), else the repo it was built from.
pub fn find_repo() -> Option<PathBuf> {
    let from_checks = crate::checks::find_checks_dir()
        .and_then(|c| std::path::absolute(&c).ok())
        .and_then(|c| c.parent().map(Path::to_path_buf))
        .filter(|r| r.join("config").is_dir());
    from_checks.or_else(|| {
        let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::canonicalize(built).ok()
    })
}

fn same_place(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()))
    };
    norm(a) == norm(b)
}

/// A folder the reset may empty or overwrite: not a production folder, not `/`, and either its
/// name says `test`, or it carries the marker of an earlier reset, or it is empty or missing.
pub fn guard(dir: &Path, protected: &[PathBuf]) -> Result<()> {
    if dir.as_os_str().is_empty() || dir.parent().is_none() {
        bail!(
            "refusing to reset {}: not a folder of the test instance",
            dir.display()
        );
    }
    if let Some(p) = protected.iter().find(|p| same_place(dir, p)) {
        bail!(
            "refusing to reset {}: it is the production instance's folder {}",
            dir.display(),
            p.display()
        );
    }
    let named_test = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains("test"));
    let marked = dir.join(MARKER_FILE).is_file();
    let empty = std::fs::read_dir(dir).map_or(true, |mut rd| rd.next().is_none());
    if !(named_test || marked || empty) {
        bail!(
            "refusing to reset {}: its name does not say test and it has no {MARKER_FILE}",
            dir.display()
        );
    }
    Ok(())
}

const MARKER_TEXT: &str = "Folder of the archentic test instance. archyctl check puts it back to a \
clean state before every check run (data: emptied except checks.jsonl and tempo-bench.jsonl; \
settings: from config/test/).\n";

fn copy_tree(from: &Path, to: &Path, render: &dyn Fn(Vec<u8>) -> Vec<u8>) -> Result<usize> {
    let mut n = 0;
    std::fs::create_dir_all(to).with_context(|| format!("cannot create {}", to.display()))?;
    for e in std::fs::read_dir(from).with_context(|| format!("cannot read {}", from.display()))? {
        let e = e?;
        let src = e.path();
        let dst = to.join(e.file_name());
        let ty = e.file_type()?;
        if ty.is_dir() {
            n += copy_tree(&src, &dst, render)?;
        } else if ty.is_file() || ty.is_symlink() {
            let bytes =
                std::fs::read(&src).with_context(|| format!("cannot read {}", src.display()))?;
            if dst.is_dir() {
                std::fs::remove_dir_all(&dst)?;
            }
            std::fs::write(&dst, render(bytes))
                .with_context(|| format!("cannot write {}", dst.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

/// Replace the placeholders of the settings template: `@REPO@`, `@HOME@`, `@DATA_DIR@`,
/// `@CONFIG_DIR@`, `@CACHE_DIR@` (the test instance's folders). Files that are not UTF-8 are
/// copied as they are.
pub fn render_template(text: &str, inst: &Instance, repo: Option<&Path>) -> String {
    let mut t = text.to_string();
    let pairs = [
        ("@DATA_DIR@", inst.data_dir.display().to_string()),
        ("@CONFIG_DIR@", inst.config_dir.display().to_string()),
        ("@CACHE_DIR@", inst.cache_dir.display().to_string()),
        ("@HOME@", home().display().to_string()),
    ];
    for (k, v) in pairs {
        t = t.replace(k, &v);
    }
    if let Some(r) = repo {
        t = t.replace("@REPO@", &r.display().to_string());
    }
    t
}

/// Put the test instance back to a clean state (it must be stopped, so its thinker does not keep
/// the old session in memory):
///
/// 1. the data folder is emptied, except `checks.jsonl` (the archive of check results) and
///    `tempo-bench.jsonl` (the tempo bench runs), so the conversation, memory, requests, notices,
///    limits and the thinker's sessions (`thinker-sessions.json`) start fresh;
/// 2. the test brain (made-up data) is copied fresh to `<data>/brain/`;
/// 3. the settings come from the template (`config/test/`, placeholders replaced), the personas
///    are exactly the shipped ones, `persona.toml` is `active = "archy"` and `lanes.toml` and
///    `audio.toml` come from the examples if the template has none. Other files in the settings
///    folder (`guardian.toml` written by install.sh) stay.
///
/// Returns one line per thing done.
pub fn reset(inst: &Instance, src: &Sources) -> Result<Vec<String>> {
    if !inst.is_test() {
        bail!("only the test instance is ever reset");
    }
    guard(&inst.data_dir, &src.protected)?;
    guard(&inst.config_dir, &src.protected)?;
    let mut done = Vec::new();

    // 1. data
    let data = &inst.data_dir;
    std::fs::create_dir_all(data).with_context(|| format!("cannot create {}", data.display()))?;
    let mut removed = 0;
    for e in std::fs::read_dir(data)? {
        let e = e?;
        let name = e.file_name();
        if name == RESULTS_FILE || name == BENCH_FILE || name == MARKER_FILE {
            continue;
        }
        let p = e.path();
        if e.file_type()?.is_dir() {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        }
        .with_context(|| format!("cannot remove {}", p.display()))?;
        removed += 1;
    }
    std::fs::write(data.join(MARKER_FILE), MARKER_TEXT)?;
    done.push(format!(
        "data {}: emptied ({removed} entries removed, {RESULTS_FILE} and {BENCH_FILE} kept)",
        data.display()
    ));

    // 2. brain
    match src.brain.as_deref().filter(|b| b.is_dir()) {
        Some(b) => {
            let n = copy_tree(b, &data.join("brain"), &|x| x)?;
            // the marker of checks/lib/brain_fixture.py: `brain_fixture.py copy` may replace it
            std::fs::write(
                data.join("brain").join(BRAIN_MARKER_FILE),
                "Copy of checks/fixtures/brain (made-up data) for the archentic test instance.\n",
            )?;
            done.push(format!("brain: {n} files from {}", b.display()));
        }
        None => done.push("brain: no test brain found (checks/fixtures/brain), none copied".into()),
    }

    // 3. settings
    let cfg = &inst.config_dir;
    std::fs::create_dir_all(cfg).with_context(|| format!("cannot create {}", cfg.display()))?;
    let repo = src.repo.as_deref();
    let render = |bytes: Vec<u8>| match String::from_utf8(bytes) {
        Ok(t) => render_template(&t, inst, repo).into_bytes(),
        Err(e) => e.into_bytes(),
    };
    let template = src.template.as_deref().filter(|t| t.is_dir());
    match template {
        Some(t) => {
            // guardian.toml stays as install.sh wrote it (a copy of the production rules, same
            // secrets directories); the template's is only the fallback for a missing one
            let guardian = cfg.join("guardian.toml");
            let kept_guardian = std::fs::read(&guardian).ok();
            let n = copy_tree(t, cfg, &render)?;
            if let Some(g) = kept_guardian {
                std::fs::write(&guardian, g)?;
            }
            done.push(format!("settings: {n} files from {}", t.display()));
        }
        None => done.push(
            "settings: no template (config/test/) found, the settings folder keeps its files"
                .into(),
        ),
    }
    let in_template = |rel: &str| template.is_some_and(|t| t.join(rel).exists());
    // personas: exactly the shipped set (a check may have made new ones)
    let personas_src = if in_template("personas") {
        template.map(|t| t.join("personas"))
    } else {
        src.personas.clone().filter(|p| p.is_dir())
    };
    if let Some(ps) = personas_src {
        let shipped: Vec<std::ffi::OsString> = std::fs::read_dir(&ps)?
            .flatten()
            .map(|e| e.file_name())
            .collect();
        let dst = cfg.join("personas");
        std::fs::create_dir_all(&dst)?;
        let mut extra = 0;
        for e in std::fs::read_dir(&dst)?.flatten() {
            if e.path().is_file() && !shipped.contains(&e.file_name()) {
                std::fs::remove_file(e.path())?;
                extra += 1;
            }
        }
        if !in_template("personas") {
            copy_tree(&ps, &dst, &render)?;
        }
        done.push(format!(
            "personas: {} shipped ones{}",
            shipped.len(),
            if extra > 0 {
                format!(", {extra} others removed")
            } else {
                String::new()
            }
        ));
    }
    if !in_template("persona.toml") {
        std::fs::write(
            cfg.join("persona.toml"),
            "# The persona Agent Archy works as (test instance, reset by archyctl check).\nactive = \"archy\"\n",
        )?;
        done.push("persona.toml: active = \"archy\"".into());
    }
    for name in ["lanes", "audio"] {
        let file = format!("{name}.toml");
        if in_template(&file) {
            continue;
        }
        if let Some(ex) = src
            .examples
            .as_ref()
            .map(|d| d.join(format!("{name}.example.toml")))
            .filter(|p| p.is_file())
        {
            std::fs::write(cfg.join(&file), render(std::fs::read(&ex)?))?;
            done.push(format!("{file}: from {}", ex.display()));
        }
    }
    std::fs::write(cfg.join(MARKER_FILE), MARKER_TEXT)?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_folders_follow_the_units_not_xdg() {
        // the units hard-code %h/.local/share/archentic-test; XDG_DATA_HOME must not move them
        if var("ARCHENTIC_TEST_DATA_DIR").is_none() {
            let inst = Instance::test(None);
            assert_eq!(inst.data_dir, home().join(".local/share/archentic-test"));
            assert_eq!(inst.config_dir, home().join(".config/archentic-test"));
            assert_eq!(inst.cache_dir, home().join(".cache/archentic-test"));
        }
    }

    #[test]
    fn the_production_core_is_recognised() {
        assert!(is_live_endpoint(&Endpoint::Ws(
            "ws://127.0.0.1:8890/events".into()
        )));
        assert!(is_live_endpoint(&Endpoint::Ws(
            "ws://localhost:8890".into()
        )));
        assert!(!is_live_endpoint(&Endpoint::Ws(
            "ws://127.0.0.1:8990/events".into()
        )));
        assert!(!is_live_endpoint(&Endpoint::Ws(
            "ws://127.0.0.1:18890/events".into()
        )));
        assert!(is_live_endpoint(&Endpoint::Unix(
            conn::default_socket_path()
        )));
        assert!(!is_live_endpoint(&Endpoint::Unix(test_socket_path())));
    }

    fn test_instance(root: &Path) -> Instance {
        Instance {
            kind: Kind::Test,
            endpoint: Endpoint::Unix(root.join("core.sock")),
            data_dir: root.join("data-test"),
            config_dir: root.join("config-test"),
            cache_dir: root.join("cache-test"),
            core_config: root.join("config-test/core.toml"),
            target: TEST_TARGET.into(),
        }
    }

    #[test]
    fn units_of_the_test_instance() {
        let t = test_instance(Path::new("/x"));
        assert_eq!(t.unit("archentic-core"), "archentic-test-core");
        assert_eq!(
            t.unit("archentic-thinker-claude.service"),
            "archentic-test-thinker-claude.service"
        );
        assert_eq!(t.unit("archentic-test-core"), "archentic-test-core");
        assert_eq!(t.unit("stt"), "stt");
        let live = Instance {
            kind: Kind::Live,
            ..t.clone()
        };
        assert_eq!(live.unit("archentic-core"), "archentic-core");
        assert_eq!(t.unit_prefix(), "archentic-test-");
    }

    #[test]
    fn command_env_points_at_the_instance() {
        let t = test_instance(Path::new("/x"));
        let (set, remove) = t.command_env();
        let get = |k: &str| set.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("ARCHENTIC_INSTANCE").as_deref(), Some("test"));
        assert_eq!(get("ARCHENTIC_CORE").as_deref(), Some("/x/core.sock"));
        assert_eq!(get("ARCHENTIC_DATA_DIR").as_deref(), Some("/x/data-test"));
        assert_eq!(
            get("ARCHENTIC_CONFIG_DIR").as_deref(),
            Some("/x/config-test")
        );
        assert_eq!(get("ARCHENTIC_CACHE_DIR").as_deref(), Some("/x/cache-test"));
        assert_eq!(
            get("ARCHENTIC_CORE_CONFIG").as_deref(),
            Some("/x/config-test/core.toml")
        );
        assert!(remove.contains(&"ARCHENTIC_BRAIN_DIR".to_string()));
        let live = Instance {
            kind: Kind::Live,
            ..t
        };
        assert!(live.command_env().1.is_empty());
    }

    #[test]
    fn test_socket_next_to_the_live_one() {
        let p = test_socket_path();
        assert!(p.ends_with("archentic-test/core.sock"), "{}", p.display());
        assert_eq!(test_ws_url(), "ws://127.0.0.1:8990/events");
    }

    #[test]
    fn snapshots_from_core_toml() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("core.toml");
        assert!(snapshots_in(&f), "missing file: default on");
        std::fs::write(&f, "snapshots = false\n").unwrap();
        assert!(!snapshots_in(&f));
        std::fs::write(&f, "brain_dir = \"x\"\n").unwrap();
        assert!(snapshots_in(&f));
    }

    #[test]
    fn guard_refuses_production_and_foreign_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let live = tmp.path().join("archentic");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("memory.md"), "x").unwrap();
        let protected = vec![live.clone()];
        assert!(guard(&live, &protected).is_err(), "production folder");
        let other = tmp.path().join("stuff");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("a"), "x").unwrap();
        assert!(
            guard(&other, &protected).is_err(),
            "not named test, not marked"
        );
        std::fs::write(other.join(MARKER_FILE), "").unwrap();
        assert!(guard(&other, &protected).is_ok(), "marked");
        assert!(guard(&tmp.path().join("archentic-test"), &protected).is_ok());
        assert!(
            guard(&tmp.path().join("fresh"), &protected).is_ok(),
            "missing"
        );
        assert!(guard(Path::new("/"), &protected).is_err());
    }

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn reset_empties_data_and_renders_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let inst = test_instance(root);
        // state a check run left behind
        write(&inst.data_dir.join("checks.jsonl"), "{\"id\":\"E1\"}\n");
        write(&inst.data_dir.join("tempo-bench.jsonl"), "{}\n");
        write(&inst.data_dir.join("timings.jsonl"), "{}\n");
        write(&inst.data_dir.join("thinker-sessions.json"), "{}");
        write(&inst.data_dir.join("memory/person.md"), "- Test");
        write(&inst.data_dir.join("conversation.jsonl"), "x");
        write(
            &inst.config_dir.join("core.toml"),
            "background_budget_usd = 0.01\n",
        );
        write(&inst.config_dir.join("guardian.toml"), "secret_dirs = []\n");
        write(
            &inst.config_dir.join("personas/neu.toml"),
            "name = \"Neu\"\n",
        );
        write(&inst.config_dir.join("persona.toml"), "active = \"neu\"\n");
        // sources
        let repo = root.join("repo");
        write(
            &repo.join("config/test/core.toml"),
            "snapshots = false\nbrain_dir = \"@DATA_DIR@/brain\"\nx = \"@REPO@\"\n",
        );
        write(
            &repo.join("config/test/guardian.toml"),
            "secret_dirs = [\"@REPO@/secrets\"]\n",
        );
        write(
            &repo.join("config/personas/archy.toml"),
            "name = \"Agent Archy\"\n",
        );
        write(
            &repo.join("config/personas/kalle.toml"),
            "name = \"Kalle\"\n",
        );
        write(
            &repo.join("config/lanes.example.toml"),
            "[background]\nweb = true\n",
        );
        write(
            &repo.join("checks/fixtures/brain/USER.md"),
            "Max Beispiel\n",
        );
        write(
            &repo.join("checks/fixtures/brain/journal/2026-01-01.md"),
            "j\n",
        );
        let src = Sources {
            repo: Some(repo.clone()),
            template: Some(repo.join("config/test")),
            personas: Some(repo.join("config/personas")),
            examples: Some(repo.join("config")),
            brain: Some(repo.join("checks/fixtures/brain")),
            protected: vec![root.join("live-data")],
        };
        let done = reset(&inst, &src).unwrap();
        assert!(!done.is_empty());
        let mut left: Vec<String> = std::fs::read_dir(&inst.data_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [MARKER_FILE, "brain", "checks.jsonl", "tempo-bench.jsonl"]
        );
        assert_eq!(
            std::fs::read_to_string(inst.data_dir.join("checks.jsonl")).unwrap(),
            "{\"id\":\"E1\"}\n"
        );
        assert!(inst.data_dir.join("brain/journal/2026-01-01.md").is_file());
        let core = std::fs::read_to_string(&inst.core_config).unwrap();
        assert!(core.contains("snapshots = false"), "{core}");
        assert!(
            core.contains(&format!(
                "brain_dir = \"{}/brain\"",
                inst.data_dir.display()
            )),
            "{core}"
        );
        assert!(core.contains(&repo.display().to_string()), "{core}");
        assert!(!inst.snapshots());
        assert_eq!(
            std::fs::read_to_string(inst.config_dir.join("guardian.toml")).unwrap(),
            "secret_dirs = []\n",
            "kept, not replaced by the template"
        );
        assert!(
            inst.data_dir
                .join("brain")
                .join(BRAIN_MARKER_FILE)
                .is_file()
        );
        assert!(
            !inst.config_dir.join("personas/neu.toml").exists(),
            "made by a check"
        );
        assert!(inst.config_dir.join("personas/kalle.toml").is_file());
        assert!(
            std::fs::read_to_string(inst.config_dir.join("persona.toml"))
                .unwrap()
                .contains("active = \"archy\"")
        );
        assert!(inst.config_dir.join("lanes.toml").is_file());
        // a second reset works on the marked folders
        reset(&inst, &src).unwrap();
        // never the production instance
        let live = Instance {
            kind: Kind::Live,
            ..inst.clone()
        };
        assert!(reset(&live, &src).is_err());
        let wrong = Instance {
            data_dir: root.join("live-data"),
            ..inst
        };
        assert!(reset(&wrong, &src).is_err());
    }
}
