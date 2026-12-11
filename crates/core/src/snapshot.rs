//! Snapshots (step 5): snapper `root` and `home` before the first change of a turn, and reading
//! files back out of them.
//!
//! Creating goes through the [`Snapshotter`] trait so the hub can be tested without snapper.
//! `snapper -c root|home create` works without sudo (`ALLOW_USERS="emma"`). Reading the snapshot
//! directories is different: `/.snapshots` is readable for the person (ACL), `/home/.snapshots`
//! only for root, so reading falls back to `sudo -n` when a path is not readable.
//!
//! Two pots (step 6): Agent Archy's snapshots are created **without** a snapper cleanup
//! algorithm (`--cleanup-algorithm ""`), so they do not count towards `NUMBER_LIMIT` and never
//! push pacman's snapshots out. The core prunes its own (userdata key `archentic`) with a
//! [`Retention`] policy instead, see [`maintain`]. Everything that talks to snapper for that goes
//! through [`SnapperRunner`] so it can be tested with fake snapper output.

use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use chrono::{NaiveDate, NaiveDateTime};
use serde_json::Value;
use tokio::process::Command;
use tracing::{info, warn};

/// The snapper configurations a snapshot pair consists of.
pub const CONFIGS: [&str; 2] = ["root", "home"];
/// Longest wait for `snapper create` (both run in parallel).
pub const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

/// What a snapshot attempt gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotOutcome {
    /// Snapshots taken, e.g. `root#41`.
    pub taken: Vec<String>,
    /// Failures, e.g. `home: timed out after 5 s`.
    pub errors: Vec<String>,
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Takes a snapshot pair. Injectable so tests never call snapper.
pub trait Snapshotter: Send + Sync + 'static {
    fn take(&self, description: String, userdata: String) -> BoxFuture<SnapshotOutcome>;
}

/// The real thing: `snapper -c root|home create`, in parallel, with a time limit. After a pair
/// was taken it prunes Agent Archy's old snapshots in the background (at most every
/// [`PRUNE_INTERVAL`]).
#[derive(Debug, Clone)]
pub struct Snapper {
    pub timeout: Duration,
    /// How long Agent Archy's snapshots are kept; `None` = never prune.
    pub retention: Option<Retention>,
    /// Shared with the start-up maintenance so both count towards the 10 minutes.
    pub prune_gate: PruneGate,
}

impl Default for Snapper {
    fn default() -> Self {
        Self {
            timeout: SNAPSHOT_TIMEOUT,
            retention: Some(Retention::default()),
            prune_gate: PruneGate::default(),
        }
    }
}

impl Snapper {
    pub fn with_retention(retention: Retention) -> Self {
        Self {
            retention: Some(retention),
            ..Self::default()
        }
    }
}

impl Snapshotter for Snapper {
    fn take(&self, description: String, userdata: String) -> BoxFuture<SnapshotOutcome> {
        let timeout = self.timeout;
        let retention = self.retention;
        let gate = self.prune_gate.clone();
        Box::pin(async move {
            let (root, home) = tokio::join!(
                create("root", &description, &userdata, timeout),
                create("home", &description, &userdata, timeout)
            );
            let mut out = SnapshotOutcome::default();
            for (config, r) in [("root", root), ("home", home)] {
                match r {
                    Ok(n) => out.taken.push(format!("{config}#{n}")),
                    Err(e) => out.errors.push(format!("{config}: {e}")),
                }
            }
            // prune after a new snapshot, at most every PRUNE_INTERVAL, in the background
            if let Some(retention) = retention
                && !out.taken.is_empty()
                && gate.try_start(PRUNE_INTERVAL)
            {
                tokio::spawn(async move {
                    let now = chrono::Local::now().naive_local();
                    maintain(&SnapperCli, &retention, now, false).await;
                });
            }
            out
        })
    }
}

/// Snapshots turned off (`snapshots = false` in `core.toml`): every attempt fails loudly.
#[derive(Debug, Clone, Default)]
pub struct NoSnapshots;

impl Snapshotter for NoSnapshots {
    fn take(&self, _description: String, _userdata: String) -> BoxFuture<SnapshotOutcome> {
        Box::pin(async {
            SnapshotOutcome {
                taken: Vec::new(),
                errors: vec!["snapshots are turned off (core.toml)".into()],
            }
        })
    }
}

/// `snapper -c <config> create --print-number --cleanup-algorithm "" -d <description>
/// --userdata <userdata>`. No cleanup algorithm: the core prunes these itself (two pots).
pub async fn create(
    config: &str,
    description: &str,
    userdata: &str,
    timeout: Duration,
) -> Result<u64, String> {
    let child = Command::new("snapper")
        .args(["-c", config, "create", "--print-number"])
        .args(["--cleanup-algorithm", ""])
        .args(["-d", description, "--userdata", userdata])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start snapper: {e}"))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("timed out after {} s", timeout.as_secs_f32()))?
        .map_err(|e| format!("snapper failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "snapper failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .parse()
        .map_err(|_| format!("snapper printed no number: {}", text.trim()))
}

/// `snapper -c <config> delete <number>` (tests clean up with it).
pub async fn delete(config: &str, number: u64) -> Result<(), String> {
    let out = Command::new("snapper")
        .args(["-c", config, "delete", &number.to_string()])
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// One snapshot as `snapper --jsonout list` reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotInfo {
    pub config: String,
    pub number: u64,
    /// `2026-12-01 22:22:28` (local time), empty for the current state.
    pub date: String,
    pub description: String,
    /// `single`, `pre`, `post`.
    pub kind: String,
    /// snapper's cleanup algorithm: `number`, `timeline`, `empty-pre-post` or empty for none.
    pub cleanup: String,
    pub userdata: Value,
}

impl SnapshotInfo {
    pub fn label(&self) -> String {
        format!("{}#{}", self.config, self.number)
    }
}

/// Parse `snapper --jsonout -c <config> list`. Snapshot 0 (the current state) is left out.
pub fn parse_list(json: &str, config: &str) -> Result<Vec<SnapshotInfo>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("snapper list: {e}"))?;
    let items = v
        .get(config)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("snapper list: no entry for {config}"))?;
    let mut out = Vec::new();
    for it in items {
        let number = it.get("number").and_then(Value::as_u64).unwrap_or(0);
        if number == 0 {
            continue;
        }
        let s = |k: &str| {
            it.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        out.push(SnapshotInfo {
            config: config.to_string(),
            number,
            date: s("date"),
            description: s("description"),
            kind: s("type"),
            cleanup: s("cleanup"),
            userdata: it.get("userdata").cloned().unwrap_or(Value::Null),
        });
    }
    Ok(out)
}

/// All snapshots of `config`, oldest first.
pub async fn list(config: &str) -> Result<Vec<SnapshotInfo>, String> {
    list_with(&SnapperCli, config).await
}

/// All snapshots of `config` through `runner`.
pub async fn list_with(
    runner: &dyn SnapperRunner,
    config: &str,
) -> Result<Vec<SnapshotInfo>, String> {
    let json = runner
        .run(args(&["--jsonout", "-c", config, "list"]))
        .await?;
    parse_list(&json, config)
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

// ---- two pots: retention of Agent Archy's own snapshots ----

/// Pruning runs at most this often after new snapshots.
pub const PRUNE_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// Snapshots with a description starting like this are test leftovers; they go at start-up.
pub const TEST_PREFIX: &str = "archentic-test";

/// Runs `snapper <args>` and returns its standard output. Injectable for tests.
pub trait SnapperRunner: Send + Sync {
    fn run(&self, args: Vec<String>) -> BoxFuture<Result<String, String>>;
}

/// The real snapper command line.
#[derive(Debug, Clone, Copy, Default)]
pub struct SnapperCli;

impl SnapperRunner for SnapperCli {
    fn run(&self, args: Vec<String>) -> BoxFuture<Result<String, String>> {
        Box::pin(async move {
            let out = Command::new("snapper")
                .args(&args)
                .stdin(Stdio::null())
                .output()
                .await
                .map_err(|e| format!("cannot start snapper: {e}"))?;
            if out.status.success() {
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            } else {
                Err(format!(
                    "snapper {} failed: {}",
                    args.join(" "),
                    String::from_utf8_lossy(&out.stderr).trim()
                ))
            }
        })
    }
}

/// How long Agent Archy's snapshots are kept (`core.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// Every snapshot younger than this many hours stays (`snapshot_keep_all_hours`).
    pub keep_all_hours: u32,
    /// After that, the newest of each calendar day stays for this many days
    /// (`snapshot_keep_daily_days`); older ones go.
    pub keep_daily_days: u32,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            keep_all_hours: 48,
            keep_daily_days: 14,
        }
    }
}

/// Lets a pruning run start at most every so often.
#[derive(Debug, Clone, Default)]
pub struct PruneGate(Arc<Mutex<Option<Instant>>>);

impl PruneGate {
    /// True (and remembers now) if the last start is at least `interval` ago or there was none.
    pub fn try_start(&self, interval: Duration) -> bool {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match *last {
            Some(t) if t.elapsed() < interval => false,
            _ => {
                *last = Some(Instant::now());
                true
            }
        }
    }
}

/// Created by the core: userdata has the key `archentic`.
pub fn is_archentic(s: &SnapshotInfo) -> bool {
    s.userdata.get("archentic").is_some()
}

/// A leftover of a test: an `archentic-test` description *and* the `archentic` marker (a
/// snapshot of the person with a similar name is never touched).
fn is_test(s: &SnapshotInfo) -> bool {
    s.description.starts_with(TEST_PREFIX) && is_archentic(s)
}

fn parse_date(date: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S").ok()
}

/// Which of Agent Archy's snapshots of one configuration go (numbers, ascending). Only
/// snapshots with the `archentic` mark count. Kept: everything younger than `keep_all_hours`;
/// of the older ones the newest per calendar day, if that day is at most `keep_daily_days`
/// before today. A snapshot whose date cannot be read is kept. `now` and the dates are local
/// time, as snapper prints them.
pub fn prune_plan(snapshots: &[SnapshotInfo], now: NaiveDateTime, r: &Retention) -> Vec<u64> {
    let keep_all_from = now - chrono::Duration::hours(i64::from(r.keep_all_hours));
    let first_daily_day: NaiveDate =
        (now - chrono::Duration::days(i64::from(r.keep_daily_days))).date();
    let mut per_day: BTreeMap<NaiveDate, Vec<(NaiveDateTime, u64)>> = BTreeMap::new();
    for s in snapshots.iter().filter(|s| is_archentic(s)) {
        let Some(date) = parse_date(&s.date) else {
            continue;
        };
        if date >= keep_all_from {
            continue;
        }
        per_day
            .entry(date.date())
            .or_default()
            .push((date, s.number));
    }
    let mut gone = Vec::new();
    for (day, mut snaps) in per_day {
        snaps.sort();
        if day >= first_daily_day {
            snaps.pop(); // the newest of the day stays
        }
        gone.extend(snaps.into_iter().map(|(_, n)| n));
    }
    gone.sort_unstable();
    gone
}

/// What one [`maintain`] run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MaintainReport {
    /// Snapshots set to no cleanup algorithm, e.g. `root#110`.
    pub migrated: Vec<String>,
    /// `archentic-test` leftovers deleted.
    pub tests_deleted: Vec<String>,
    /// Snapshots deleted by the retention policy.
    pub pruned: Vec<String>,
    pub errors: Vec<String>,
}

async fn delete_with(runner: &dyn SnapperRunner, config: &str, number: u64) -> Result<(), String> {
    runner
        .run(args(&["-c", config, "delete", &number.to_string()]))
        .await
        .map(|_| ())
}

/// Look after Agent Archy's snapshots in `root` and `home`:
///
/// - with `migrate` (at start-up): every `archentic` snapshot that still has a cleanup
///   algorithm gets none (`snapper modify --cleanup-algorithm "" <n>`), so it leaves pacman's
///   pot, and `archentic-test` leftovers are deleted. Idempotent: done snapshots are left alone.
/// - always: delete what [`prune_plan`] says, each deletion logged
///   (`snapshot pruned config=… number=…`).
pub async fn maintain(
    runner: &dyn SnapperRunner,
    retention: &Retention,
    now: NaiveDateTime,
    migrate: bool,
) -> MaintainReport {
    let mut report = MaintainReport::default();
    for config in CONFIGS {
        let mut snaps = match list_with(runner, config).await {
            Ok(l) => l,
            Err(e) => {
                warn!(config, "snapshot maintenance: {e}");
                report.errors.push(format!("{config}: {e}"));
                continue;
            }
        };
        if migrate {
            for s in snaps.iter().filter(|s| is_test(s)) {
                match delete_with(runner, config, s.number).await {
                    Ok(()) => {
                        info!(config, number = s.number, "test snapshot deleted");
                        report.tests_deleted.push(s.label());
                    }
                    Err(e) => {
                        warn!(
                            config,
                            number = s.number,
                            "cannot delete test snapshot: {e}"
                        );
                        report.errors.push(format!("{}: {e}", s.label()));
                    }
                }
            }
            snaps.retain(|s| !is_test(s));
            for s in snaps
                .iter()
                .filter(|s| is_archentic(s) && !s.cleanup.is_empty())
            {
                let n = s.number.to_string();
                match runner
                    .run(args(&[
                        "-c",
                        config,
                        "modify",
                        "--cleanup-algorithm",
                        "",
                        &n,
                    ]))
                    .await
                {
                    Ok(_) => {
                        info!(
                            config,
                            number = s.number,
                            was = %s.cleanup,
                            "snapshot taken out of snapper's cleanup"
                        );
                        report.migrated.push(s.label());
                    }
                    Err(e) => {
                        warn!(config, number = s.number, "cannot modify snapshot: {e}");
                        report.errors.push(format!("{}: {e}", s.label()));
                    }
                }
            }
        }
        for n in prune_plan(&snaps, now, retention) {
            match delete_with(runner, config, n).await {
                Ok(()) => {
                    info!(config, number = n, "snapshot pruned");
                    report.pruned.push(format!("{config}#{n}"));
                }
                Err(e) => {
                    warn!(config, number = n, "cannot prune snapshot: {e}");
                    report.errors.push(format!("{config}#{n}: {e}"));
                }
            }
        }
    }
    report
}

/// At start-up: migration of older snapshots and a first pruning run, in the background.
/// Counts towards `gate`, so the first new snapshot does not prune again right away.
pub fn spawn_startup_maintenance(retention: Retention, gate: PruneGate) {
    gate.try_start(Duration::ZERO);
    tokio::spawn(async move {
        let now = chrono::Local::now().naive_local();
        let r = maintain(&SnapperCli, &retention, now, true).await;
        info!(
            migrated = r.migrated.len(),
            tests_deleted = r.tests_deleted.len(),
            pruned = r.pruned.len(),
            errors = r.errors.len(),
            "snapshot maintenance at start done"
        );
    });
}

/// Where the snapshots live (fixed on `machine`; tests use a temporary layout).
#[derive(Debug, Clone)]
pub struct Layout {
    /// Mount point of the `home` configuration.
    pub home_mount: PathBuf,
    /// `/.snapshots`
    pub root_snapshots: PathBuf,
    /// `/home/.snapshots`
    pub home_snapshots: PathBuf,
    /// The person's home directory: files there are written without sudo.
    pub user_home: PathBuf,
    /// Use `sudo -n` where plain access is not enough.
    pub sudo: bool,
}

impl Layout {
    pub fn machine() -> Self {
        Self {
            home_mount: "/home".into(),
            root_snapshots: "/.snapshots".into(),
            home_snapshots: "/home/.snapshots".into(),
            user_home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| "/root".into()),
            sudo: true,
        }
    }

    /// Which configuration holds `path` and the path inside its snapshots.
    pub fn locate(&self, path: &Path) -> (&'static str, PathBuf) {
        if let Ok(rel) = path.strip_prefix(&self.home_mount) {
            return ("home", rel.to_path_buf());
        }
        ("root", path.strip_prefix("/").unwrap_or(path).to_path_buf())
    }

    /// `/.snapshots/N/snapshot/<rel>` or `/home/.snapshots/N/snapshot/<rel>`.
    pub fn in_snapshot(&self, config: &str, number: u64, rel: &Path) -> PathBuf {
        let base = if config == "home" {
            &self.home_snapshots
        } else {
            &self.root_snapshots
        };
        base.join(number.to_string()).join("snapshot").join(rel)
    }
}

/// Size, modification time and kind of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileState {
    pub size: u64,
    /// Seconds since the epoch.
    pub mtime: i64,
    pub is_dir: bool,
}

fn state_of(m: &std::fs::Metadata) -> FileState {
    use std::os::unix::fs::MetadataExt;
    FileState {
        size: m.size(),
        mtime: m.mtime(),
        is_dir: m.is_dir(),
    }
}

/// Stat several paths; unreadable ones are tried again with one `sudo -n stat`.
pub async fn stat_many(paths: &[PathBuf], sudo: bool) -> Vec<Option<FileState>> {
    let mut out = vec![None; paths.len()];
    let mut denied = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        match std::fs::symlink_metadata(p) {
            Ok(m) => out[i] = Some(state_of(&m)),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => denied.push(i),
            Err(_) => {}
        }
    }
    if denied.is_empty() || !sudo {
        return out;
    }
    let Ok(res) = Command::new("sudo")
        .args(["-n", "stat", "--printf", "%s|%Y|%F|%n\n", "--"])
        .args(denied.iter().map(|&i| &paths[i]))
        .stdin(Stdio::null())
        .output()
        .await
    else {
        return out;
    };
    for line in String::from_utf8_lossy(&res.stdout).lines() {
        let mut parts = line.splitn(4, '|');
        let (Some(size), Some(mtime), Some(kind), Some(name)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let Some(&i) = denied.iter().find(|&&i| paths[i].as_os_str() == name) {
            out[i] = Some(FileState {
                size: size.parse().unwrap_or(0),
                mtime: mtime.parse().unwrap_or(0),
                is_dir: kind == "directory",
            });
        }
    }
    out
}

/// What `restore` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub snapshot: String,
    pub date: String,
    pub source: PathBuf,
    /// Where the version that was there before went.
    pub moved_aside: Option<PathBuf>,
}

/// Run a command, with `sudo -n` in front if `sudo`.
async fn run(sudo: bool, program: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let mut cmd = if sudo {
        let mut c = Command::new("sudo");
        c.arg("-n").arg(program);
        c
    } else {
        Command::new(program)
    };
    let out = cmd
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("cannot start {program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}{program} failed: {}",
            if sudo { "sudo " } else { "" },
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Bring `path` back from a snapshot of its configuration. `snapshots` are that configuration's
/// snapshots (any order). Without `wanted`: the newest one in which the path exists and differs
/// from the current version (size or time), so a snapshot taken right before the restore is
/// skipped. The current version, if any, is moved to `<path>.archentic-<stamp>` first.
pub async fn restore(
    layout: &Layout,
    snapshots: &[SnapshotInfo],
    path: &Path,
    wanted: Option<u64>,
    stamp: &str,
) -> Result<Restored, String> {
    if !path.is_absolute() {
        return Err(format!("{} is not an absolute path", path.display()));
    }
    let (config, rel) = layout.locate(path);
    if rel.as_os_str().is_empty() {
        return Err("cannot restore a whole subvolume, name a file or folder".into());
    }
    let mut candidates: Vec<&SnapshotInfo> =
        snapshots.iter().filter(|s| s.config == config).collect();
    candidates.sort_by_key(|s| std::cmp::Reverse(s.number));
    if let Some(n) = wanted {
        candidates.retain(|s| s.number == n);
        if candidates.is_empty() {
            return Err(format!("there is no {config} snapshot #{n}"));
        }
    }
    let sources: Vec<PathBuf> = candidates
        .iter()
        .map(|s| layout.in_snapshot(config, s.number, &rel))
        .collect();
    let states = stat_many(&sources, layout.sudo).await;
    let current = stat_many(&[path.to_path_buf()], layout.sudo)
        .await
        .pop()
        .flatten();
    let pick = candidates
        .iter()
        .zip(&sources)
        .zip(&states)
        .find(|((_, _), st)| match (st, &current) {
            (None, _) => false,
            (Some(_), _) if wanted.is_some() => true,
            (Some(s), Some(c)) => s.size != c.size || s.mtime != c.mtime,
            (Some(_), None) => true,
        });
    let Some(((snap, source), _)) = pick else {
        return Err(match wanted {
            Some(n) => format!(
                "{} does not exist in {config} snapshot #{n}",
                path.display()
            ),
            None if current.is_some() => format!(
                "no {config} snapshot holds a different version of {}",
                path.display()
            ),
            None => format!("{} is in no {config} snapshot", path.display()),
        });
    };
    let source_readable = std::fs::symlink_metadata(source).is_ok();
    let in_user_home = path.starts_with(&layout.user_home);
    let sudo_write = layout.sudo && !in_user_home;
    let sudo_read = layout.sudo && !source_readable;
    let mut moved_aside = None;
    if current.is_some() {
        let mut aside = path.as_os_str().to_owned();
        aside.push(format!(".archentic-{stamp}"));
        let aside = PathBuf::from(aside);
        if sudo_write {
            run(true, "mv", &[path.as_os_str(), aside.as_os_str()]).await?;
        } else {
            std::fs::rename(path, &aside)
                .map_err(|e| format!("cannot move {} aside: {e}", path.display()))?;
        }
        moved_aside = Some(aside);
    }
    if let Some(parent) = path.parent()
        && !parent.exists()
    {
        if sudo_write {
            run(true, "mkdir", &["-p".as_ref(), parent.as_os_str()]).await?;
        } else {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }
    // `cp -a` keeps owner, mode and times; with sudo the owner stays the person's
    let copied = run(
        sudo_write || sudo_read,
        "cp",
        &[
            "-a".as_ref(),
            "--".as_ref(),
            source.as_os_str(),
            path.as_os_str(),
        ],
    )
    .await;
    if let Err(e) = copied {
        // put the version from before back
        if let Some(aside) = &moved_aside {
            let _ = if sudo_write {
                run(true, "mv", &[aside.as_os_str(), path.as_os_str()]).await
            } else {
                std::fs::rename(aside, path).map_err(|e| e.to_string())
            };
        }
        return Err(e);
    }
    Ok(Restored {
        snapshot: snap.label(),
        date: snap.date.clone(),
        source: source.clone(),
        moved_aside,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"{"root":[
        {"subvolume":"/","number":0,"default":false,"active":false,"type":"single","pre-number":null,"date":"","user":"root","used-space":null,"cleanup":"","description":"current","userdata":null},
        {"subvolume":"/","number":5,"type":"pre","date":"2026-12-01 08:42:51","user":"root","cleanup":"number","description":"pacman -S tailscale","userdata":null},
        {"subvolume":"/","number":41,"type":"single","date":"2026-12-01 23:00:00","user":"emma","cleanup":"number","description":"archentic 1a2b3c4d: Bash","userdata":{"archentic":"1a2b"}}
    ]}"#;

    #[test]
    fn parses_snapper_json() {
        let l = parse_list(LIST, "root").unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].number, 41);
        assert_eq!(l[1].label(), "root#41");
        assert_eq!(l[1].userdata["archentic"], "1a2b");
        assert_eq!(l[0].kind, "pre");
        assert!(parse_list(LIST, "home").is_err());
        assert!(parse_list("nope", "root").is_err());
    }

    #[test]
    fn locate_paths() {
        let l = Layout::machine();
        assert_eq!(
            l.locate(Path::new("/home/emma/x.txt")),
            ("home", PathBuf::from("emma/x.txt"))
        );
        assert_eq!(
            l.locate(Path::new("/etc/pacman.conf")),
            ("root", PathBuf::from("etc/pacman.conf"))
        );
        assert_eq!(
            l.in_snapshot("home", 7, Path::new("emma/x.txt")),
            PathBuf::from("/home/.snapshots/7/snapshot/emma/x.txt")
        );
        assert_eq!(
            l.in_snapshot("root", 41, Path::new("etc/x")),
            PathBuf::from("/.snapshots/41/snapshot/etc/x")
        );
    }

    fn snap(config: &str, number: u64) -> SnapshotInfo {
        SnapshotInfo {
            config: config.into(),
            number,
            date: format!("d{number}"),
            description: String::new(),
            kind: "single".into(),
            cleanup: String::new(),
            userdata: Value::Null,
        }
    }

    // ---- two pots ----

    fn at(s: &str) -> NaiveDateTime {
        parse_date(s).unwrap()
    }

    fn marked(number: u64, date: &str) -> SnapshotInfo {
        SnapshotInfo {
            config: "root".into(),
            number,
            date: date.into(),
            description: format!("archentic {number}: Bash"),
            kind: "single".into(),
            cleanup: String::new(),
            userdata: serde_json::json!({"archentic": "turn"}),
        }
    }

    #[test]
    fn prune_plan_keeps_48_hours_then_one_per_day_for_14_days() {
        let now = at("2026-12-20 12:00:00");
        let mut snaps = vec![
            // within 48 h: all stay
            marked(100, "2026-12-20 11:00:00"),
            marked(101, "2026-12-19 09:00:00"),
            marked(102, "2026-12-18 12:30:00"),
            // 2026-12-18 before the 48 h line: three of that day older than 48 h, newest stays
            marked(90, "2026-12-18 08:00:00"),
            marked(91, "2026-12-18 11:59:00"),
            marked(89, "2026-12-18 07:00:00"),
            // one a day, older days
            marked(80, "2026-12-10 10:00:00"),
            marked(81, "2026-12-10 22:00:00"),
            // exactly 14 days before today: still kept (newest of the day)
            marked(70, "2026-12-06 01:00:00"),
            marked(71, "2026-12-06 00:30:00"),
            // older than 14 days: all go
            marked(60, "2026-12-05 23:59:59"),
            marked(50, "2026-11-01 10:00:00"),
            // unreadable date: stays
            marked(40, "gestern"),
        ];
        // not Archy's: never touched, however old
        let mut pacman = snap("root", 5);
        pacman.date = "2026-01-01 10:00:00".into();
        pacman.cleanup = "number".into();
        snaps.push(pacman);
        let plan = prune_plan(&snaps, now, &Retention::default());
        assert_eq!(plan, vec![50, 60, 71, 80, 89, 90]);
        // shorter windows from core.toml
        let r = Retention {
            keep_all_hours: 1,
            keep_daily_days: 0,
        };
        let plan = prune_plan(&snaps, now, &r);
        assert!(!plan.contains(&100) && plan.contains(&101) && plan.contains(&81));
        assert!(!plan.contains(&5) && !plan.contains(&40));
    }

    /// Answers `list` from canned JSON, records every call, fails on request.
    #[derive(Default)]
    struct FakeSnapper {
        lists: BTreeMap<String, String>,
        fail: Vec<String>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeSnapper {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
        fn changes(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|c| !c.contains(" list"))
                .collect()
        }
    }

    impl SnapperRunner for FakeSnapper {
        fn run(&self, args: Vec<String>) -> BoxFuture<Result<String, String>> {
            let line = args
                .iter()
                .map(|a| if a.is_empty() { "''".into() } else { a.clone() })
                .collect::<Vec<_>>()
                .join(" ");
            self.calls.lock().unwrap().push(line.clone());
            let r = if self.fail.iter().any(|f| line.contains(f.as_str())) {
                Err(format!("snapper {line} failed: nope"))
            } else if args.first().map(String::as_str) == Some("--jsonout") {
                self.lists
                    .get(&args[2])
                    .cloned()
                    .ok_or_else(|| "no such config".to_string())
            } else {
                Ok(String::new())
            };
            Box::pin(async move { r })
        }
    }

    fn entry(n: u64, date: &str, cleanup: &str, desc: &str, userdata: &str) -> String {
        format!(
            r#"{{"number":{n},"type":"single","date":"{date}","user":"emma","cleanup":"{cleanup}","description":"{desc}","userdata":{userdata}}}"#
        )
    }

    fn fake() -> FakeSnapper {
        fake_with(false)
    }

    /// `migrated`: the state after a first start (no algorithm, no test leftovers).
    fn fake_with(migrated: bool) -> FakeSnapper {
        let old = if migrated { "" } else { "number" };
        let mut root = vec![
            r#"{"number":0,"type":"single","date":"","cleanup":"","description":"current","userdata":null}"#.to_string(),
            entry(5, "2026-11-01 08:00:00", "number", "pacman -S foo", "null"),
            entry(110, "2026-11-30 23:35:38", old, "archentic 9bb301a6: Bash", r#"{"archentic":"9bb3"}"#),
            entry(111, "2026-11-30 23:40:00", old, "archentic 9bb301a6: Write", r#"{"archentic":"9bb3"}"#),
            entry(120, "2026-12-02 10:00:00", "", "archentic 1234abcd: Edit", r#"{"archentic":"1234"}"#),
        ];
        if !migrated {
            root.push(entry(
                121,
                "2026-12-02 10:05:00",
                "number",
                "archentic-test restore round trip",
                r#"{"archentic":"test"}"#,
            ));
            // the person's own, with a similar name but no marker: stays
            root.push(entry(
                122,
                "2026-12-02 10:06:00",
                "",
                "archentic-test vor Umbau",
                "null",
            ));
        }
        let home = [
            entry(
                30,
                "2026-11-30 23:35:38",
                old,
                "archentic 9bb301a6: Bash",
                r#"{"archentic":"9bb3"}"#,
            ),
            entry(31, "2026-12-01 20:00:00", "timeline", "timeline", "null"),
        ];
        FakeSnapper {
            lists: BTreeMap::from([
                ("root".into(), format!(r#"{{"root":[{}]}}"#, root.join(","))),
                ("home".into(), format!(r#"{{"home":[{}]}}"#, home.join(","))),
            ]),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn migration_moves_archentic_snapshots_out_of_snappers_cleanup() {
        let f = fake();
        let now = at("2026-12-02 12:00:00");
        let r = maintain(&f, &Retention::default(), now, true).await;
        assert_eq!(r.errors, Vec::<String>::new());
        assert_eq!(r.migrated, vec!["root#110", "root#111", "home#30"]);
        assert_eq!(r.tests_deleted, vec!["root#121"]);
        assert!(r.pruned.is_empty(), "{:?}", r.pruned);
        assert_eq!(
            f.changes(),
            vec![
                "-c root delete 121",
                "-c root modify --cleanup-algorithm '' 110",
                "-c root modify --cleanup-algorithm '' 111",
                "-c home modify --cleanup-algorithm '' 30",
            ]
        );
    }

    #[tokio::test]
    async fn migration_is_idempotent() {
        // the second start sees snapshots already without algorithm: nothing to do
        let f = fake_with(true);
        let r = maintain(&f, &Retention::default(), at("2026-12-02 12:00:00"), true).await;
        assert_eq!(r, MaintainReport::default());
        assert!(f.changes().is_empty(), "{:?}", f.changes());
    }

    #[tokio::test]
    async fn pruning_deletes_only_old_archentic_snapshots_and_reports_errors() {
        let mut f = fake();
        f.fail = vec!["delete 30".into()];
        // on 2026-12-15 the 2026-11-30 snapshots are older than 14 days; of 2026-12-02 the
        // newest (121) stays
        let now = at("2026-12-15 12:00:00");
        let r = maintain(&f, &Retention::default(), now, false).await;
        assert_eq!(r.pruned, vec!["root#110", "root#111", "root#120"]);
        assert_eq!(r.errors.len(), 1, "{:?}", r.errors);
        assert!(r.errors[0].starts_with("home#30:"), "{:?}", r.errors);
        assert!(r.migrated.is_empty() && r.tests_deleted.is_empty());
        // pacman (5) and the timeline one (31) are never touched
        assert_eq!(
            f.changes(),
            vec![
                "-c root delete 110",
                "-c root delete 111",
                "-c root delete 120",
                "-c home delete 30"
            ]
        );
        // a config snapper cannot list is an error, the other one is still looked after
        let mut f = fake();
        f.lists.remove("root");
        let r = maintain(&f, &Retention::default(), now, false).await;
        assert_eq!(r.errors.len(), 1);
        assert_eq!(r.pruned, vec!["home#30"]);
    }

    #[test]
    fn prune_gate_lets_one_run_through_per_interval() {
        let g = PruneGate::default();
        assert!(g.try_start(PRUNE_INTERVAL));
        assert!(!g.clone().try_start(PRUNE_INTERVAL));
        assert!(g.try_start(Duration::ZERO));
    }

    /// A fake machine in a temp dir: `<tmp>/home` is the home mount, snapshots beside it.
    fn layout(tmp: &Path) -> Layout {
        Layout {
            home_mount: tmp.join("home"),
            root_snapshots: tmp.join("rootsnaps"),
            home_snapshots: tmp.join("homesnaps"),
            user_home: tmp.join("home"),
            sudo: false,
        }
    }

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[tokio::test]
    async fn restores_a_deleted_file_from_the_newest_snapshot_that_has_it() {
        let tmp = tempfile::tempdir().unwrap();
        let l = layout(tmp.path());
        put(&l.in_snapshot("home", 3, Path::new("emma/a.txt")), "old");
        put(&l.in_snapshot("home", 5, Path::new("emma/a.txt")), "newer");
        std::fs::create_dir_all(l.in_snapshot("home", 6, Path::new("emma"))).unwrap(); // gone
        let target = tmp.path().join("home/emma/a.txt");
        let snaps = [
            snap("home", 3),
            snap("home", 5),
            snap("home", 6),
            snap("root", 9),
        ];
        let r = restore(&l, &snaps, &target, None, "t1").await.unwrap();
        assert_eq!(r.snapshot, "home#5");
        assert_eq!(r.moved_aside, None);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "newer");
    }

    #[tokio::test]
    async fn skips_a_snapshot_equal_to_the_current_file_and_moves_it_aside() {
        let tmp = tempfile::tempdir().unwrap();
        let l = layout(tmp.path());
        let target = tmp.path().join("home/emma/b.txt");
        put(&l.in_snapshot("home", 4, Path::new("emma/b.txt")), "good");
        put(&target, "broken!");
        // the snapshot the guardian took right before the restore holds the broken version
        let fresh = l.in_snapshot("home", 8, Path::new("emma/b.txt"));
        put(&fresh, "broken!");
        let m = std::fs::metadata(&target).unwrap();
        let f = std::fs::File::options().write(true).open(&fresh).unwrap();
        f.set_modified(m.modified().unwrap()).unwrap();
        let snaps = [snap("home", 4), snap("home", 8)];
        let r = restore(&l, &snaps, &target, None, "t2").await.unwrap();
        assert_eq!(r.snapshot, "home#4");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "good");
        let aside = r.moved_aside.unwrap();
        assert!(aside.to_string_lossy().ends_with("b.txt.archentic-t2"));
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "broken!");
        // an explicit number is taken even if equal
        let r = restore(&l, &snaps, &target, Some(4), "t3").await.unwrap();
        assert_eq!(r.snapshot, "home#4");
    }

    #[tokio::test]
    async fn restores_a_folder_and_reports_missing_things() {
        let tmp = tempfile::tempdir().unwrap();
        let l = layout(tmp.path());
        put(&l.in_snapshot("home", 2, Path::new("emma/dir/x")), "x");
        put(&l.in_snapshot("home", 2, Path::new("emma/dir/sub/y")), "y");
        let target = tmp.path().join("home/emma/dir");
        let snaps = [snap("home", 2)];
        restore(&l, &snaps, &target, None, "t").await.unwrap();
        assert_eq!(std::fs::read_to_string(target.join("sub/y")).unwrap(), "y");
        let missing = tmp.path().join("home/emma/nope");
        let e = restore(&l, &snaps, &missing, None, "t").await.unwrap_err();
        assert!(e.contains("is in no home snapshot"), "{e}");
        let e = restore(&l, &snaps, &missing, Some(9), "t")
            .await
            .unwrap_err();
        assert!(e.contains("no home snapshot #9"), "{e}");
        let e = restore(&l, &snaps, Path::new("rel/x"), None, "t")
            .await
            .unwrap_err();
        assert!(e.contains("not an absolute path"), "{e}");
    }

    #[tokio::test]
    async fn no_snapshots_fails_loudly() {
        let o = NoSnapshots.take("d".into(), "u".into()).await;
        assert!(o.taken.is_empty() && !o.errors.is_empty());
    }

    /// Calls the real snapper (opt-in): `cargo test -p archentic-core -- --ignored real_snapper`.
    /// Takes an `archentic-test` snapshot of `home`, deletes a file, restores it with `sudo cp`
    /// from `/home/.snapshots`, and deletes the snapshot again.
    #[tokio::test]
    #[ignore]
    async fn real_snapper_round_trip() {
        let dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/archentic-test-restore");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("r1.txt");
        std::fs::write(&file, "Agent Archy war hier\n").unwrap();
        let n = create(
            "home",
            "archentic-test restore round trip",
            "archentic=test",
            SNAPSHOT_TIMEOUT,
        )
        .await
        .expect("snapper create");
        std::fs::remove_file(&file).unwrap();
        let snaps = list("home").await.unwrap();
        assert!(snaps.iter().any(|s| s.number == n));
        let result = restore(&Layout::machine(), &snaps, &file, Some(n), "test").await;
        let deleted = delete("home", n).await;
        let r = result.unwrap();
        deleted.unwrap();
        assert_eq!(r.snapshot, format!("home#{n}"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "Agent Archy war hier\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
