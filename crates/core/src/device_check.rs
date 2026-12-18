//! The nightly security look (`docs/plans/sicherheit-persoenliches-geraet.md`, proposal 5):
//! Archy looks at her own device with fixed code (no model, no cost) and turns each finding
//! into a card of kind `sicherheit` in the Mappe. All fine: silence. Nothing is changed here;
//! the person answers Ja / Nein / Anders, and only a Ja starts something (a request, `task.start`).
//!
//! | id | looks at | finding when | fingerprint (same state = no second card) |
//! |---|---|---|---|
//! | `updates` | `/var/log/pacman.log` („starting full system upgrade“), `checkupdates` | the last full upgrade is more than `update_days` ago | the day of the last full upgrade |
//! | `restart` | `uname -r`, `/usr/lib/modules` | the running kernel has no module folder any more | the running kernel |
//! | `firewall` | `systemctl is-active/is-enabled nftables` | the firewall does not run | its state, whether a restart is due, the boot |
//! | `open-ports` | `ss -tulnH` | without a running firewall: sockets on all networks or on a non-loopback, non-tailnet address (allow-list `allow_ports`; UDP in the ephemeral range counts as a client) | the set of open ports |
//! | `funnel` | `tailscale serve status --json` (`AllowFunnel`) | something is shared to the whole internet | the shared hosts and ports |
//! | `tailscale-version` | `tailscale version`, `tailscale status --json` | client and daemon differ | both versions |
//! | `key-file` | the mode of the secrets files and folders the guardian knows and of `~/.ssh/id_*` | group or others may read | the file and its mode |
//!
//! Key files are only looked at with `metadata` (the mode), never opened. Every command runs
//! with a short timeout; one that is missing or fails is skipped silently.

use std::{
    collections::BTreeSet,
    io::Read as _,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default for `update_days`.
pub const DEFAULT_UPDATE_DAYS: u32 = 7;
/// Default for `allow_ports`: DHCPv6 client, mDNS, Tailscale's WireGuard port.
pub const DEFAULT_ALLOW_PORTS: [u16; 3] = [546, 5353, 41641];

/// The `[device_check]` section of `core.toml`. Every key is optional.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceCheckFile {
    /// Run the nightly security look (default true).
    pub enabled: Option<bool>,
    /// A finding when the last full system upgrade is more than this many days ago (default 7).
    pub update_days: Option<u32>,
    /// Ports that are fine on every network (default `[546, 5353, 41641]`); a list given here
    /// replaces the default.
    pub allow_ports: Option<Vec<u16>>,
}

/// Effective settings of the security look.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeviceCheckConfig {
    pub enabled: bool,
    pub update_days: u32,
    pub allow_ports: Vec<u16>,
}

impl Default for DeviceCheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            update_days: DEFAULT_UPDATE_DAYS,
            allow_ports: DEFAULT_ALLOW_PORTS.to_vec(),
        }
    }
}

impl DeviceCheckConfig {
    /// The defaults with the file's values.
    pub fn from_file(f: DeviceCheckFile) -> Result<Self, String> {
        let mut c = Self::default();
        if let Some(on) = f.enabled {
            c.enabled = on;
        }
        if let Some(d) = f.update_days {
            if !(1..=365).contains(&d) {
                return Err("device_check.update_days must be 1 to 365".into());
            }
            c.update_days = d;
        }
        if let Some(p) = f.allow_ports {
            c.allow_ports = p;
        }
        Ok(c)
    }
}

/// What a Ja starts: a request (`task.start`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Task {
    pub title: String,
    pub next_step: String,
    pub body: String,
}

/// One finding: becomes one card.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    /// Which check (`updates`, `restart`, `firewall`, `open-ports`, `funnel`,
    /// `tailscale-version`, `key-file`).
    pub id: String,
    /// Depends on the state only: the same state never gets a second card.
    pub fingerprint: String,
    /// German, as a question.
    pub title: String,
    /// German, short, with the concrete numbers.
    pub context: String,
    /// German: what happens on Ja.
    pub if_yes: String,
    /// What a Ja starts; `None`: nothing runs (a reminder, or something only the person does).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<Task>,
}

impl Finding {
    /// The card's `source`.
    pub fn source(&self) -> String {
        format!("device-check/{}/{}", self.id, self.fingerprint)
    }
}

/// The output of a command that ran to its end.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CmdOut {
    /// `None` when killed by a signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// What the checks look at, so tests can give fixed answers.
pub trait Probe {
    /// Run a command (`argv[0]` is the program); `None` if it is missing, could not start or
    /// did not end within `timeout`.
    fn run(&self, argv: &[&str], timeout: Duration) -> Option<CmdOut>;
    /// A text file (at most its last few MiB); `None` if it cannot be read. Only ever called
    /// for system files (`/var/log/pacman.log`, `/proc/…`), never for key files.
    fn read_tail(&self, path: &Path) -> Option<String>;
    /// The names in a folder (empty if it cannot be listed).
    fn list_dir(&self, path: &Path) -> Vec<String>;
    /// Does the path exist?
    fn exists(&self, path: &Path) -> bool;
    /// The permission bits (`0o777`) and whether it is a folder, from `metadata` only.
    fn mode(&self, path: &Path) -> Option<(u32, bool)>;
}

/// The real machine.
pub struct SystemProbe;

/// At most this much of the end of a text file is read.
const TAIL_BYTES: u64 = 4 * 1024 * 1024;

impl Probe for SystemProbe {
    fn run(&self, argv: &[&str], timeout: Duration) -> Option<CmdOut> {
        run_with_timeout(argv, timeout)
    }

    fn read_tail(&self, path: &Path) -> Option<String> {
        use std::io::{Seek as _, SeekFrom};
        let mut f = std::fs::File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        if len > TAIL_BYTES {
            f.seek(SeekFrom::Start(len - TAIL_BYTES)).ok()?;
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).ok()?;
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    fn list_dir(&self, path: &Path) -> Vec<String> {
        std::fs::read_dir(path)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn mode(&self, path: &Path) -> Option<(u32, bool)> {
        // metadata only: the file is never opened
        let m = std::fs::metadata(path).ok()?;
        Some((m.permissions().mode() & 0o777, m.is_dir()))
    }
}

/// Run `argv` with stdin closed, `LC_ALL=C`, and kill it after `timeout`.
pub fn run_with_timeout(argv: &[&str], timeout: Duration) -> Option<CmdOut> {
    let (prog, args) = argv.split_first()?;
    let mut child = Command::new(prog)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // read both pipes in threads, so a full pipe cannot block the child
    let reader = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = reader(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let err = reader(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    Some(CmdOut {
        code: status.code(),
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// Where the key files are: what the guardian knows, and `~/.ssh`.
#[derive(Debug, Clone, Default)]
pub struct KeyPlaces {
    pub secret_dirs: Vec<String>,
    pub secret_files: Vec<String>,
    pub ssh_dir: PathBuf,
}

impl KeyPlaces {
    /// From the guardian's environment (`guardian.toml`'s `secret_dirs`, `secrets.env`).
    pub fn from_guardian(env: &crate::guardian::Env) -> Self {
        Self {
            secret_dirs: env.secret_dirs.clone(),
            secret_files: env.secret_files.clone(),
            ssh_dir: Path::new(&env.home).join(".ssh"),
        }
    }
}

/// Everything one security look needs.
pub struct Env<'a> {
    pub probe: &'a dyn Probe,
    pub keys: KeyPlaces,
    pub config: DeviceCheckConfig,
    pub now: DateTime<Utc>,
}

const SHORT: Duration = Duration::from_secs(5);
const CHECKUPDATES: Duration = Duration::from_secs(60);

/// Look at the device. Empty when all is fine (or the look is switched off).
pub fn check(env: &Env) -> Vec<Finding> {
    if !env.config.enabled {
        return Vec::new();
    }
    let mut out = Vec::new();
    out.extend(updates(env));
    let restart = restart(env.probe);
    let restart_pending = restart.is_some();
    out.extend(restart);
    let (firewall, firewall_active) = firewall(env.probe, restart_pending);
    out.extend(firewall);
    if !firewall_active {
        out.extend(open_ports(env.probe, &env.config.allow_ports));
    }
    out.extend(funnel(env.probe));
    out.extend(tailscale_version(env.probe));
    out.extend(key_files(env.probe, &env.keys));
    out
}

// ---- a. updates ----

/// The time of the last „starting full system upgrade“ in pacman's log.
pub fn last_full_upgrade(log: &str) -> Option<DateTime<Utc>> {
    log.lines()
        .rev()
        .filter(|l| l.contains("starting full system upgrade"))
        .find_map(|l| {
            let ts = l.strip_prefix('[')?.split(']').next()?;
            DateTime::parse_from_str(ts, "%Y-%m-%dT%H:%M:%S%z")
                .map(|d| d.with_timezone(&Utc))
                .ok()
                .or_else(|| {
                    // old format: `[2019-01-01 12:00]`, local time; read as UTC (close enough)
                    chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M")
                        .ok()
                        .map(|n| n.and_utc())
                })
        })
}

fn updates(env: &Env) -> Option<Finding> {
    let log = env.probe.read_tail(Path::new("/var/log/pacman.log"))?;
    let last = last_full_upgrade(&log);
    let days = last.map(|t| (env.now - t).num_days());
    if days.is_some_and(|d| d <= env.config.update_days as i64) {
        return None;
    }
    // only now ask for the pending ones (checkupdates syncs a copy of the package lists)
    let pending = env
        .probe
        .run(&["checkupdates"], CHECKUPDATES)
        .and_then(|o| match o.code {
            Some(0) => Some(o.stdout.lines().filter(|l| !l.trim().is_empty()).count()),
            Some(2) => Some(0),
            _ => None,
        });
    let since = match (last, days) {
        (Some(t), Some(d)) => format!(
            "Die letzte vollständige Systemaktualisierung war vor {d} Tagen ({}).",
            t.format("%d.%m.%Y")
        ),
        _ => "Im Paketprotokoll steht keine vollständige Systemaktualisierung.".into(),
    };
    let waiting = match pending {
        Some(0) => " Gerade wartet kein Update.".to_string(),
        Some(1) => " Ein Update wartet.".to_string(),
        Some(n) => format!(" {n} Updates warten."),
        None => String::new(),
    };
    let title = match days {
        Some(d) => format!("Die Systemupdates sind {d} Tage alt. Soll ich sie einspielen?"),
        None => "Soll ich die Systemupdates einspielen?".into(),
    };
    Some(Finding {
        id: "updates".into(),
        fingerprint: last
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "never".into()),
        title,
        context: format!(
            "{since}{waiting} Updates schließen Sicherheitslücken; ab {} Tagen melde ich mich.",
            env.config.update_days
        ),
        if_yes: "Ich spiele die Updates mit sysupdate ein und sage dir danach, ob ein Neustart \
                 nötig ist."
            .into(),
        task: Some(Task {
            title: "Systemupdates einspielen".into(),
            next_step: "sysupdate ausführen, danach sagen, ob ein Neustart nötig ist.".into(),
            body: format!(
                "Aus dem nächtlichen Sicherheitsblick. {since}{waiting}\n\nMit `sysupdate` \
                 einspielen (pacman legt vorher einen Snapshot an). Danach prüfen, ob der \
                 laufende Kernel noch einen Ordner in /usr/lib/modules hat; wenn nicht, ist ein \
                 Neustart fällig."
            ),
        }),
    })
}

// ---- b. restart ----

fn restart(probe: &dyn Probe) -> Option<Finding> {
    let release = probe.run(&["uname", "-r"], SHORT)?;
    let release = release.stdout.trim();
    if release.is_empty() || release.contains('/') {
        return None;
    }
    let modules = Path::new("/usr/lib/modules");
    if !probe.exists(modules) || probe.exists(&modules.join(release)) {
        return None;
    }
    let mut installed = probe.list_dir(modules);
    installed.sort();
    let installed = if installed.is_empty() {
        String::new()
    } else {
        format!(" (installiert: {})", installed.join(", "))
    };
    Some(Finding {
        id: "restart".into(),
        fingerprint: release.to_string(),
        title: "Ein Neustart ist fällig. Startest du den Rechner bald neu?".into(),
        context: format!(
            "Der laufende Kernel {release} wurde durch ein Update ersetzt{installed}. Bis zum \
             Neustart fehlen ihm nachladbare Module, zum Beispiel die der Firewall."
        ),
        if_yes: "Nichts wird ausgeführt; das ist nur eine Erinnerung. Neu starten tust du selbst, \
                 wenn es dir passt."
            .into(),
        task: None,
    })
}

// ---- c. firewall ----

/// The firewall's finding, and whether it runs (`false` also when that cannot be told: then
/// the open doors are reported).
fn firewall(probe: &dyn Probe, restart_pending: bool) -> (Option<Finding>, bool) {
    let state = |verb: &str| {
        probe
            .run(&["systemctl", verb, "nftables"], SHORT)
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let Some(active) = state("is-active") else {
        return (None, false);
    };
    if active == "active" || loaded_this_boot(probe) {
        return (None, true);
    }
    let enabled = state("is-enabled").unwrap_or_else(|| "unknown".into());
    let boot = probe
        .read_tail(Path::new("/proc/sys/kernel/random/boot_id"))
        .map(|b| b.trim().chars().filter(|c| *c != '-').take(8).collect())
        .unwrap_or_else(|| "noboot".to_string());
    let fingerprint = format!(
        "{active}-{enabled}-{}-{boot}",
        if restart_pending { "restart" } else { "now" }
    );
    let base = format!(
        "Die Firewall (nftables) läuft nicht{}; {}.",
        german_active(&active),
        german_enabled(&enabled)
    );
    let task = Task {
        title: "Firewall einschalten".into(),
        next_step: "nftables einschalten und starten (Regeln in /etc/nftables.conf), danach \
                    prüfen, dass sie läuft."
            .into(),
        body: format!(
            "Aus dem nächtlichen Sicherheitsblick. {base}\n\nDie Regeln stehen in \
             /etc/nftables.conf (nur das Tailnet kommt herein). Einschalten mit `sudo systemctl \
             enable --now nftables`, danach `systemctl is-active nftables` und `sudo nft list \
             ruleset` prüfen. Gibt es /etc/nftables.conf nicht, nichts einschalten, sondern \
             nachfragen."
        ),
    };
    let finding = if enabled == "enabled" && restart_pending {
        Finding {
            id: "firewall".into(),
            fingerprint,
            title: "Die Firewall läuft erst nach dem Neustart wieder. Startest du bald neu?".into(),
            context: "Die Firewall (nftables) ist eingeschaltet, läuft aber nicht: dem laufenden \
                      Kernel fehlen ihre Module. Nach einem Neustart läuft sie; bis dahin ist das \
                      Gerät offen."
                .into(),
            if_yes: "Nichts wird ausgeführt; das ist nur eine Erinnerung. Nach dem Neustart \
                     startet die Firewall von selbst."
                .into(),
            task: None,
        }
    } else if enabled == "enabled" {
        Finding {
            id: "firewall".into(),
            fingerprint,
            title: "Die Firewall ist eingeschaltet, läuft aber nicht. Soll ich sie starten?".into(),
            context: format!("{base} Ohne sie ist jeder offene Dienst aus dem Netz erreichbar."),
            if_yes: "Ich starte die Firewall mit den Regeln aus /etc/nftables.conf und sage dir, \
                     ob sie läuft."
                .into(),
            task: Some(task),
        }
    } else {
        Finding {
            id: "firewall".into(),
            fingerprint,
            title: "Die Firewall ist aus. Soll ich sie einschalten?".into(),
            context: format!("{base} Ohne sie ist jeder offene Dienst aus dem Netz erreichbar."),
            if_yes: "Ich schalte die Firewall mit den Regeln aus /etc/nftables.conf ein und sage \
                     dir, ob sie läuft."
                .into(),
            task: Some(task),
        }
    };
    (Some(finding), false)
}

/// Arch's `nftables.service` is `Type=oneshot` without `RemainAfterExit`: once the rules are
/// loaded it reads `inactive (dead)`, yet the firewall runs. It counts as running when the
/// oneshot exited cleanly during this boot (a later `nft flush ruleset` is not seen: listing
/// the ruleset needs root).
fn loaded_this_boot(probe: &dyn Probe) -> bool {
    let Some(out) = probe.run(
        &[
            "systemctl",
            "show",
            "nftables",
            "-p",
            "Type,Result,ExecMainStatus,ExecMainExitTimestampMonotonic",
        ],
        SHORT,
    ) else {
        return false;
    };
    let prop = |key: &str| {
        out.stdout.lines().find_map(|l| {
            l.strip_prefix(key)
                .and_then(|r| r.strip_prefix('='))
                .map(str::trim)
        })
    };
    prop("Type") == Some("oneshot")
        && prop("Result") == Some("success")
        && prop("ExecMainStatus") == Some("0")
        && prop("ExecMainExitTimestampMonotonic")
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|t| t > 0)
}

fn german_active(s: &str) -> String {
    match s {
        "inactive" => String::new(),
        "failed" => " (fehlgeschlagen)".into(),
        "activating" => " (startet gerade)".into(),
        other => format!(" ({other})"),
    }
}

fn german_enabled(s: &str) -> String {
    match s {
        "enabled" => "beim Hochfahren startet sie".into(),
        "disabled" => "beim Hochfahren startet sie nicht".into(),
        "not-found" => "nftables ist nicht installiert".into(),
        "masked" => "sie ist gesperrt (masked)".into(),
        other => format!("beim Hochfahren: {other}"),
    }
}

// ---- d. open doors ----

/// One open door: protocol, port, where it listens.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Door {
    pub proto: String,
    pub port: u16,
    /// `true`: on all networks (`0.0.0.0`, `::`, `*`); else on the address in `addr`.
    pub all: bool,
    pub addr: String,
}

fn in_tailnet(addr: &str) -> bool {
    if let Ok(v4) = addr.parse::<std::net::Ipv4Addr>() {
        let o = v4.octets();
        // 100.64.0.0/10
        return o[0] == 100 && (o[1] & 0xc0) == 64;
    }
    if let Ok(v6) = addr.parse::<std::net::Ipv6Addr>() {
        let s = v6.segments();
        // fd7a:115c:a1e0::/48
        return s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0;
    }
    false
}

fn is_loopback(addr: &str) -> bool {
    addr.parse::<std::net::IpAddr>()
        .is_ok_and(|a| a.is_loopback())
}

/// The doors in `ss -tulnH` output that are reachable from outside the machine and the tailnet.
/// UDP in the ephemeral range (`ephemeral`) counts as a client socket.
pub fn parse_doors(ss: &str, allow: &[u16], ephemeral: (u16, u16)) -> Vec<Door> {
    let mut out = BTreeSet::new();
    for line in ss.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        let proto = cols[0].to_lowercase();
        if proto != "tcp" && proto != "udp" {
            continue;
        }
        let Some((addr, port)) = cols[4].rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        if allow.contains(&port) {
            continue;
        }
        if proto == "udp" && (ephemeral.0..=ephemeral.1).contains(&port) {
            continue;
        }
        let (addr, iface) = match addr.split_once('%') {
            Some((a, i)) => (a, Some(i)),
            None => (addr, None),
        };
        let addr = addr.trim_start_matches('[').trim_end_matches(']');
        if matches!(iface, Some("lo") | Some("tailscale0")) {
            continue;
        }
        if is_loopback(addr) || in_tailnet(addr) {
            continue;
        }
        // multicast groups (mDNS and the like) are no door of their own
        if addr
            .parse::<std::net::IpAddr>()
            .is_ok_and(|a| a.is_multicast())
        {
            continue;
        }
        let all = matches!(addr, "0.0.0.0" | "::" | "*");
        out.insert(Door {
            proto,
            port,
            all,
            addr: if all { String::new() } else { addr.to_string() },
        });
    }
    out.into_iter().collect()
}

/// Well-known services by port, for the person.
fn service_name(port: u16) -> Option<&'static str> {
    Some(match port {
        22 => "SSH",
        80 | 443 => "Web",
        139 | 445 => "Windows-Freigabe",
        631 => "Drucker",
        3389 => "Fernwartung",
        5900 => "Bildschirmfreigabe",
        8384 => "Syncthing-Oberfläche",
        21027 => "Syncthing-Suche",
        22000 => "Syncthing",
        _ => return None,
    })
}

fn open_ports(probe: &dyn Probe, allow: &[u16]) -> Option<Finding> {
    let ss = probe.run(&["ss", "-tulnH"], SHORT)?;
    let ephemeral = probe
        .read_tail(Path::new("/proc/sys/net/ipv4/ip_local_port_range"))
        .and_then(|t| {
            let mut it = t.split_whitespace().map(|n| n.parse::<u16>().ok());
            Some((it.next()??, it.next()??))
        })
        .unwrap_or((32768, 60999));
    let doors = parse_doors(&ss.stdout, allow, ephemeral);
    if doors.is_empty() {
        return None;
    }
    // per protocol and port once: „TCP 22 (SSH, alle Netze)“
    let mut ports: Vec<(String, u16)> = doors.iter().map(|d| (d.proto.clone(), d.port)).collect();
    ports.dedup();
    let described: Vec<String> = ports
        .iter()
        .map(|(proto, port)| {
            let ds: Vec<&Door> = doors
                .iter()
                .filter(|d| d.proto == *proto && d.port == *port)
                .collect();
            let where_ = if ds.iter().any(|d| d.all) {
                "alle Netze".to_string()
            } else {
                ds.iter()
                    .map(|d| d.addr.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let name = service_name(*port)
                .map(|n| format!("{n}, "))
                .unwrap_or_default();
            format!("{} {port} ({name}{where_})", proto.to_uppercase())
        })
        .collect();
    let key: Vec<String> = ports.iter().map(|(p, n)| format!("{p}/{n}")).collect();
    let n = ports.len();
    Some(Finding {
        id: "open-ports".into(),
        fingerprint: short_hash(&key.join(",")),
        title: if n == 1 {
            "Ein Dienst ist ohne Firewall aus dem Netz erreichbar. Ist das so gewollt?".into()
        } else {
            format!("{n} Dienste sind ohne Firewall aus dem Netz erreichbar. Ist das so gewollt?")
        },
        context: format!(
            "Offen, nicht nur im Tailnet: {}. Mit laufender Firewall wären sie zu.",
            described.join(", ")
        ),
        if_yes: "Nichts wird ausgeführt; du weißt Bescheid. Mit Anders sagst du, was zugehen \
                 soll."
            .into(),
        task: None,
    })
}

// ---- e. tailscale ----

/// Every `host:port` with `AllowFunnel: true` anywhere in `tailscale serve status --json`.
pub fn funnel_targets(json: &str) -> Vec<String> {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if k == "AllowFunnel"
                        && let Some(hosts) = v.as_object()
                    {
                        for (h, on) in hosts {
                            if on.as_bool() == Some(true) {
                                out.insert(h.clone());
                            }
                        }
                    } else {
                        walk(v, out);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    if let Ok(v) = serde_json::from_str::<Value>(json) {
        walk(&v, &mut out);
    }
    out.into_iter().collect()
}

fn funnel(probe: &dyn Probe) -> Option<Finding> {
    let o = probe.run(&["tailscale", "serve", "status", "--json"], SHORT)?;
    let targets = funnel_targets(&o.stdout);
    if targets.is_empty() {
        return None;
    }
    let list = targets.join(", ");
    Some(Finding {
        id: "funnel".into(),
        fingerprint: short_hash(&list),
        title: "Über Tailscale Funnel ist etwas für das ganze Internet freigegeben. Soll ich die \
                Freigabe zurücknehmen?"
            .into(),
        context: format!(
            "Funnel gibt {list} für jeden im Internet frei, nicht nur für deine Geräte im \
             Tailnet."
        ),
        if_yes: "Ich nehme die Funnel-Freigabe zurück; im Tailnet bleibt alles erreichbar.".into(),
        task: Some(Task {
            title: "Funnel-Freigabe zurücknehmen".into(),
            next_step: format!(
                "Funnel für {list} ausschalten (tailscale funnel … off), danach mit tailscale \
                 funnel status prüfen."
            ),
            body: format!(
                "Aus dem nächtlichen Sicherheitsblick: Tailscale Funnel gibt {list} für das \
                 ganze Internet frei.\n\nJe Port mit `tailscale funnel --https=<port> off` \
                 zurücknehmen (die Freigabe im Tailnet über `tailscale serve` bleibt), danach \
                 `tailscale funnel status` prüfen."
            ),
        }),
    })
}

/// Client and daemon version from a warning like `client version "1.2.3" != tailscaled server
/// version "1.2.4"`.
pub fn version_warning(text: &str) -> Option<(String, String)> {
    let i = text.find("client version \"")?;
    let rest = &text[i + "client version \"".len()..];
    let (client, rest) = rest.split_once('"')?;
    let j = rest.find("version \"")?;
    let rest = &rest[j + "version \"".len()..];
    let (daemon, _) = rest.split_once('"')?;
    Some((client.to_string(), daemon.to_string()))
}

/// `1.106.4-t8827…` → `1.106.4`.
fn plain_version(v: &str) -> &str {
    v.trim().split('-').next().unwrap_or("").trim()
}

fn tailscale_version(probe: &dyn Probe) -> Option<Finding> {
    let version = probe.run(&["tailscale", "version"], SHORT)?;
    let status = probe.run(&["tailscale", "status", "--json"], SHORT);
    let mut pair = version_warning(&format!("{}\n{}", version.stderr, version.stdout));
    if pair.is_none()
        && let Some(s) = &status
    {
        pair = version_warning(&s.stderr);
        if pair.is_none() {
            let client = version
                .stdout
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            let daemon = serde_json::from_str::<Value>(&s.stdout)
                .ok()
                .and_then(|v| v.get("Version").and_then(Value::as_str).map(str::to_string));
            if let Some(daemon) = daemon
                && !client.is_empty()
                && !plain_version(&daemon).is_empty()
            {
                pair = Some((client, daemon));
            }
        }
    }
    let (client, daemon) = pair?;
    if plain_version(&client) == plain_version(&daemon) {
        return None;
    }
    let (c, d) = (plain_version(&client), plain_version(&daemon));
    Some(Finding {
        id: "tailscale-version".into(),
        fingerprint: format!("{c}-{d}"),
        title: "Der Tailscale-Dienst läuft noch in einer alten Version. Soll ich ihn neu starten?"
            .into(),
        context: format!(
            "Das Programm tailscale ist Version {c}, der laufende Dienst tailscaled noch {d}: \
             nach einem Update wurde er nicht neu gestartet."
        ),
        if_yes: "Ich starte tailscaled neu; das Tailnet ist dabei ein paar Sekunden weg.".into(),
        task: Some(Task {
            title: "tailscaled neu starten".into(),
            next_step: "tailscaled neu starten, danach prüfen, dass Programm und Dienst dieselbe \
                        Version melden."
                .into(),
            body: format!(
                "Aus dem nächtlichen Sicherheitsblick: tailscale {c}, tailscaled {d}.\n\n`sudo \
                 systemctl restart tailscaled`, danach `tailscale version` und `tailscale \
                 status` prüfen (keine Warnung zur Version, das Tailnet ist wieder da)."
            ),
        }),
    })
}

// ---- f. key files ----

/// A key file or folder others may read.
#[derive(Debug, Clone, PartialEq)]
pub struct LooseKey {
    pub path: String,
    pub mode: u32,
    pub dir: bool,
}

/// The key files and folders whose mode lets group or others in (`metadata` only).
pub fn loose_keys(probe: &dyn Probe, places: &KeyPlaces) -> Vec<LooseKey> {
    let mut paths: Vec<String> = places
        .secret_dirs
        .iter()
        .chain(places.secret_files.iter())
        .cloned()
        .collect();
    let mut ssh: Vec<String> = probe
        .list_dir(&places.ssh_dir)
        .into_iter()
        .filter(|n| n.starts_with("id_") && !n.ends_with(".pub"))
        .map(|n| places.ssh_dir.join(n).to_string_lossy().into_owned())
        .collect();
    ssh.sort();
    paths.extend(ssh);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for p in paths {
        if !seen.insert(p.clone()) {
            continue;
        }
        let Some((mode, dir)) = probe.mode(Path::new(&p)) else {
            continue;
        };
        if mode & 0o077 != 0 {
            out.push(LooseKey { path: p, mode, dir });
        }
    }
    out
}

/// A path for the shell: in single quotes unless plain.
fn shell_word(p: &str) -> String {
    if !p.is_empty()
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+~=".contains(c))
    {
        p.to_string()
    } else {
        format!("'{}'", p.replace('\'', r"'\''"))
    }
}

fn key_files(probe: &dyn Probe, places: &KeyPlaces) -> Vec<Finding> {
    loose_keys(probe, places)
        .into_iter()
        .map(|k| {
            let (what, target) = if k.dir {
                ("Der Schlüsselordner", "700")
            } else {
                ("Die Schlüsseldatei", "600")
            };
            let who = match (k.mode & 0o070 != 0, k.mode & 0o007 != 0) {
                (true, true) => "deine Gruppe und alle anderen Konten",
                (true, false) => "deine Gruppe",
                _ => "alle anderen Konten",
            };
            let command = format!("chmod {target} {}", shell_word(&k.path));
            Finding {
                id: "key-file".into(),
                fingerprint: format!("{}-{:o}", short_hash(&k.path), k.mode),
                title: format!(
                    "{what} {} ist nicht nur für dich lesbar. Machst du sie dicht?",
                    file_name(&k.path)
                ),
                context: format!(
                    "{} hat die Rechte {:o}: auch {who} auf diesem Rechner kommen heran. Dicht \
                     machst du sie mit: {command}",
                    k.path, k.mode
                ),
                if_yes: format!(
                    "Nichts wird ausgeführt: an Schlüssel geht Archy nicht. Führ selbst aus: \
                     {command}"
                ),
                task: None,
            }
        })
        .collect()
}

fn file_name(p: &str) -> &str {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or(p)
}

/// FNV-1a, 8 hex digits: stable across builds (unlike std's hasher).
fn short_hash(s: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08x}")
}

// ---- cards ----

/// The findings as text for the person.
pub fn text(findings: &[Finding]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    if findings.is_empty() {
        let _ = writeln!(s, "Sicherheitsblick: alles in Ordnung, nichts zu melden.");
        return s;
    }
    let _ = writeln!(
        s,
        "Sicherheitsblick: {} {}.\n",
        findings.len(),
        if findings.len() == 1 { "Fund" } else { "Funde" }
    );
    for (i, f) in findings.iter().enumerate() {
        let _ = writeln!(s, "{:>2}. {}", i + 1, f.title);
        let _ = writeln!(s, "    {}", f.context);
        let _ = writeln!(s, "    Bei Ja: {}", f.if_yes);
        let _ = writeln!(s, "    ({})", f.source());
    }
    s
}

/// The card's action and payload for a finding (`task.start` or none).
pub fn card_action(f: &Finding) -> (String, Value) {
    match &f.task {
        Some(t) => (
            "task.start".into(),
            serde_json::json!({
                "title": t.title,
                "next_step": t.next_step,
                "body": t.body,
                "background": true,
            }),
        ),
        None => (String::new(), Value::Null),
    }
}

/// Lay each finding into the Mappe as a card of kind `sicherheit`, each state once: a source
/// that ever had a card (open or answered) gets none. The new cards.
pub fn lay_cards(
    store: &crate::mappe::CardStore,
    findings: &[Finding],
    now: DateTime<Utc>,
) -> Result<Vec<crate::mappe::Card>, String> {
    use crate::mappe::{NewCard, Origin};
    let had: std::collections::HashSet<String> =
        store.all().into_iter().map(|c| c.source).collect();
    let mut out = Vec::new();
    for f in findings {
        let source = f.source();
        if had.contains(&source) {
            continue;
        }
        let (action, payload) = card_action(f);
        if !action.is_empty() {
            crate::mappe::exec::validate(&action, &payload, Origin::Internal, None)?;
        }
        let (reversible, preview) = match &f.task {
            Some(t) => (
                if f.id == "updates" { "window" } else { "yes" },
                format!("Anliegen: {}", t.title),
            ),
            None => (
                "yes",
                "Nur zur Erinnerung, nichts wird ausgeführt".to_string(),
            ),
        };
        let new = NewCard {
            title: f.title.clone(),
            agent: crate::mappe::AGENT.into(),
            kind: "sicherheit".into(),
            source,
            origin: Origin::Internal,
            action,
            reversible: reversible.into(),
            expires: None,
            data_class: "internal".into(),
            round: 0,
            revises: None,
            question: f.title.clone(),
            context: f.context.clone(),
            if_yes: f.if_yes.clone(),
            preview,
            payload,
            laid_by: "vorgelegt von archy (Sicherheitsblick)".into(),
        };
        match store.create(&new, now, false) {
            Ok(card) => out.push(card),
            Err(crate::mappe::CreateError::Duplicate(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Fixed answers: commands by their joined argv, files by path.
    #[derive(Default)]
    struct Fake {
        cmds: HashMap<String, CmdOut>,
        files: HashMap<String, String>,
        dirs: HashMap<String, Vec<String>>,
        exists: BTreeSet<String>,
        modes: HashMap<String, (u32, bool)>,
        ran: std::cell::RefCell<Vec<String>>,
    }

    impl Fake {
        fn cmd(mut self, argv: &str, code: i32, stdout: &str) -> Self {
            self.cmds.insert(
                argv.into(),
                CmdOut {
                    code: Some(code),
                    stdout: stdout.into(),
                    stderr: String::new(),
                },
            );
            self
        }
        fn cmd_err(mut self, argv: &str, code: i32, stdout: &str, stderr: &str) -> Self {
            self.cmds.insert(
                argv.into(),
                CmdOut {
                    code: Some(code),
                    stdout: stdout.into(),
                    stderr: stderr.into(),
                },
            );
            self
        }
        fn file(mut self, path: &str, text: &str) -> Self {
            self.files.insert(path.into(), text.into());
            self
        }
        fn dir(mut self, path: &str, names: &[&str]) -> Self {
            self.exists.insert(path.into());
            self.dirs
                .insert(path.into(), names.iter().map(|s| s.to_string()).collect());
            for n in names {
                self.exists.insert(format!("{path}/{n}"));
            }
            self
        }
        fn mode(mut self, path: &str, mode: u32, dir: bool) -> Self {
            self.modes.insert(path.into(), (mode, dir));
            self
        }
    }

    impl Probe for Fake {
        fn run(&self, argv: &[&str], _timeout: Duration) -> Option<CmdOut> {
            let k = argv.join(" ");
            self.ran.borrow_mut().push(k.clone());
            self.cmds.get(&k).cloned()
        }
        fn read_tail(&self, path: &Path) -> Option<String> {
            self.files.get(path.to_str()?).cloned()
        }
        fn list_dir(&self, path: &Path) -> Vec<String> {
            self.dirs
                .get(path.to_str().unwrap_or(""))
                .cloned()
                .unwrap_or_default()
        }
        fn exists(&self, path: &Path) -> bool {
            self.exists.contains(path.to_str().unwrap_or(""))
        }
        fn mode(&self, path: &Path) -> Option<(u32, bool)> {
            self.modes.get(path.to_str()?).copied()
        }
    }

    const LOG: &str = "\
[2026-11-20T09:00:00+0100] [PACMAN] Running 'pacman -Syu'
[2026-11-20T09:00:00+0100] [PACMAN] starting full system upgrade
[2026-11-20T09:01:00+0100] [ALPM] upgraded linux (7.3.5-arch1-1 -> 7.3.6-arch1-2)
[2026-12-01T10:00:00+0100] [PACMAN] Running 'pacman -S cowsay'
[2026-12-01T10:00:00+0100] [ALPM] installed cowsay (3.8.4-1)
";

    const SS_OPEN: &str = "\
udp UNCONN 0      0                                     0.0.0.0:52940 0.0.0.0:*
udp UNCONN 0      0                                     0.0.0.0:21027 0.0.0.0:*
udp UNCONN 0      0                                 224.0.0.251:5353  0.0.0.0:*
udp UNCONN 0      0                                     0.0.0.0:5353  0.0.0.0:*
udp UNCONN 0      0                                     0.0.0.0:41641 0.0.0.0:*
udp UNCONN 0      0                 [fe80::1:2:3:4]:546         *:*
udp UNCONN 0      0                                           *:36385       *:*
udp UNCONN 0      9216                                        *:22000       *:*
tcp LISTEN 0      4096                                127.0.0.1:8384  0.0.0.0:*
tcp LISTEN 0      128                                 127.0.0.1:8890  0.0.0.0:*
tcp LISTEN 0      4096                100.64.12.34%tailscale0:443   0.0.0.0:*
tcp LISTEN 0      4096                                127.0.0.1:631   0.0.0.0:*
tcp LISTEN 0      4096                              127.0.0.53%lo:53    0.0.0.0:*
tcp LISTEN 0      128                                   0.0.0.0:22    0.0.0.0:*
tcp LISTEN 0      4096   [fd7a:115c:a1e0::1234:5678]%tailscale0:8443     [::]:*
tcp LISTEN 0      4096                                    [::1]:631      [::]:*
tcp LISTEN 0      4096                                        *:22000       *:*
tcp LISTEN 0      128                                      [::]:22       [::]:*
tcp LISTEN 0      10                               192.168.1.20:8000  0.0.0.0:*
";

    fn now() -> DateTime<Utc> {
        "2026-12-12T03:00:00Z".parse().unwrap()
    }

    /// A machine where everything is fine.
    fn fine() -> Fake {
        Fake::default()
            .file(
                "/var/log/pacman.log",
                "[2026-12-10T08:00:00+0100] [PACMAN] starting full system upgrade\n",
            )
            .cmd("uname -r", 0, "7.3.8-arch1-1\n")
            .dir("/usr/lib/modules", &["7.3.8-arch1-1", "6.18.67-1-lts"])
            .cmd("systemctl is-active nftables", 0, "active\n")
            .cmd("systemctl is-enabled nftables", 0, "enabled\n")
            .cmd("ss -tulnH", 0, SS_OPEN)
            .cmd(
                "tailscale serve status --json",
                0,
                r#"{"TCP": {"443": {"HTTPS": true}}, "Web": {"m.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:8880"}}}}}"#,
            )
            .cmd("tailscale version", 0, "1.106.4\n  tailscale commit: abc\n")
            .cmd(
                "tailscale status --json",
                0,
                r#"{"Version": "1.106.4-tabc-gdef", "BackendState": "Running"}"#,
            )
            .dir("/home/x/.ssh", &["id_ed25519", "id_ed25519.pub", "known_hosts"])
            .mode("/home/x/.ssh/id_ed25519", 0o600, false)
            .mode("/home/x/.ssh/id_ed25519.pub", 0o644, false)
            .mode("/home/x/repo/secrets", 0o700, true)
            .mode("/home/x/.config/archentic/secrets.env", 0o600, false)
    }

    fn places() -> KeyPlaces {
        KeyPlaces {
            secret_dirs: vec!["/home/x/repo/secrets".into()],
            secret_files: vec![
                "/home/x/.config/archentic/secrets.env".into(),
                "/home/x/missing.env".into(),
            ],
            ssh_dir: PathBuf::from("/home/x/.ssh"),
        }
    }

    fn run(p: &Fake) -> Vec<Finding> {
        check(&Env {
            probe: p,
            keys: places(),
            config: DeviceCheckConfig::default(),
            now: now(),
        })
    }

    fn ids(f: &[Finding]) -> Vec<&str> {
        f.iter().map(|f| f.id.as_str()).collect()
    }

    #[test]
    fn all_fine_is_silent() {
        let p = fine();
        assert!(run(&p).is_empty(), "{:?}", run(&p));
        // a fresh upgrade: checkupdates is not even asked
        assert!(!p.ran.borrow().iter().any(|c| c == "checkupdates"));
        let off = DeviceCheckConfig {
            enabled: false,
            ..Default::default()
        };
        let p = Fake::default().file("/var/log/pacman.log", LOG);
        assert!(
            check(&Env {
                probe: &p,
                keys: places(),
                config: off,
                now: now()
            })
            .is_empty()
        );
        assert!(text(&[]).contains("alles in Ordnung"));
    }

    #[test]
    fn old_updates_are_a_finding_with_the_pending_count() {
        assert_eq!(
            last_full_upgrade(LOG).unwrap().to_rfc3339(),
            "2026-11-20T08:00:00+00:00"
        );
        let p = fine().file("/var/log/pacman.log", LOG).cmd(
            "checkupdates",
            0,
            "linux 7.3.8-arch1-1 -> 7.3.9-arch1-1\nzsh 5.9-5 -> 5.9-6\n",
        );
        let f = run(&p);
        assert_eq!(ids(&f), ["updates"]);
        let u = &f[0];
        assert_eq!(u.fingerprint, "2026-11-20");
        assert_eq!(u.source(), "device-check/updates/2026-11-20");
        assert!(u.title.contains("21 Tage"), "{}", u.title);
        assert!(u.context.contains("2 Updates warten"), "{}", u.context);
        assert!(u.context.contains("20.11.2026"));
        assert!(u.task.as_ref().unwrap().next_step.contains("sysupdate"));
        // checkupdates fails: no count, still the finding
        let p = fine()
            .file("/var/log/pacman.log", LOG)
            .cmd("checkupdates", 1, "");
        let f = run(&p);
        assert!(!f[0].context.contains("warten"), "{}", f[0].context);
        // a longer limit: silent
        let c = DeviceCheckConfig {
            update_days: 30,
            ..Default::default()
        };
        assert!(
            check(&Env {
                probe: &p,
                keys: places(),
                config: c,
                now: now()
            })
            .is_empty()
        );
        // no upgrade in the log at all
        let p = fine().file(
            "/var/log/pacman.log",
            "[2026-12-01T10:00:00+0100] [ALPM] x\n",
        );
        assert_eq!(run(&p)[0].fingerprint, "never");
    }

    #[test]
    fn restart_and_firewall_that_starts_after_it() {
        // today's machine: the running kernel is gone, nftables enabled but not active
        let p = fine()
            .cmd("uname -r", 0, "7.3.6-arch1-2\n")
            .cmd("systemctl is-active nftables", 3, "inactive\n")
            .file(
                "/proc/sys/kernel/random/boot_id",
                "0c1d2e3f-aaaa-bbbb-cccc-000000000000\n",
            );
        let f = run(&p);
        assert_eq!(ids(&f), ["restart", "firewall", "open-ports"]);
        assert_eq!(f[0].fingerprint, "7.3.6-arch1-2");
        assert!(f[0].context.contains("6.18.67-1-lts, 7.3.8-arch1-1"));
        assert!(f[0].task.is_none());
        let fw = &f[1];
        assert!(fw.title.contains("nach dem Neustart"), "{}", fw.title);
        assert!(fw.task.is_none(), "starting it now would fail");
        assert_eq!(fw.fingerprint, "inactive-enabled-restart-0c1d2e3f");
        // without a pending restart: Ja starts it
        let p = fine().cmd("systemctl is-active nftables", 3, "inactive\n");
        let f = run(&p);
        let fw = f.iter().find(|f| f.id == "firewall").unwrap();
        assert!(fw.title.contains("Soll ich sie starten"), "{}", fw.title);
        assert!(
            fw.task
                .as_ref()
                .unwrap()
                .body
                .contains("/etc/nftables.conf")
        );
        // switched off entirely
        let p = fine()
            .cmd("systemctl is-active nftables", 3, "inactive\n")
            .cmd("systemctl is-enabled nftables", 1, "disabled\n");
        let fw = run(&p).into_iter().find(|f| f.id == "firewall").unwrap();
        assert!(fw.title.contains("einschalten"));
        assert!(fw.context.contains("startet sie nicht"), "{}", fw.context);
    }

    #[test]
    fn oneshot_that_loaded_the_rules_counts_as_running() {
        // Arch's unit: Type=oneshot without RemainAfterExit, so `inactive` after a clean load
        const SHOW: &str = "systemctl show nftables -p \
                            Type,Result,ExecMainStatus,ExecMainExitTimestampMonotonic";
        let loaded = "Type=oneshot\nResult=success\nExecMainStatus=0\n\
                      ExecMainExitTimestampMonotonic=13191262\n";
        let p = fine()
            .cmd("systemctl is-active nftables", 3, "inactive\n")
            .cmd(SHOW, 0, loaded);
        assert!(run(&p).is_empty(), "{:?}", ids(&run(&p)));
        // failed to load, or never ran this boot: still a finding
        for bad in [
            loaded.replace("ExecMainStatus=0", "ExecMainStatus=1"),
            loaded.replace("Result=success", "Result=exit-code"),
            loaded.replace("=13191262", "=0"),
        ] {
            let p = fine()
                .cmd("systemctl is-active nftables", 3, "inactive\n")
                .cmd(SHOW, 0, &bad);
            assert!(ids(&run(&p)).contains(&"firewall"), "{bad}");
        }
    }

    #[test]
    fn open_doors_only_without_firewall() {
        let doors = parse_doors(SS_OPEN, &DEFAULT_ALLOW_PORTS, (32768, 60999));
        let got: Vec<(String, u16, bool, String)> = doors
            .iter()
            .map(|d| (d.proto.clone(), d.port, d.all, d.addr.clone()))
            .collect();
        assert_eq!(
            got,
            [
                ("tcp".into(), 22, true, String::new()),
                ("tcp".into(), 8000, false, "192.168.1.20".into()),
                ("tcp".into(), 22000, true, String::new()),
                ("udp".into(), 21027, true, String::new()),
                ("udp".into(), 22000, true, String::new()),
            ]
        );
        let p = fine().cmd("systemctl is-active nftables", 3, "inactive\n");
        let f = run(&p);
        let d = f.iter().find(|f| f.id == "open-ports").unwrap();
        assert!(d.title.starts_with("5 Dienste"), "{}", d.title);
        assert!(
            d.context.contains("TCP 22 (SSH, alle Netze)"),
            "{}",
            d.context
        );
        assert!(
            d.context.contains("TCP 8000 (192.168.1.20)"),
            "{}",
            d.context
        );
        assert!(d.task.is_none());
        // the allow-list
        let c = DeviceCheckConfig {
            allow_ports: vec![22, 8000, 22000, 21027, 5353, 41641, 546],
            ..Default::default()
        };
        let f = check(&Env {
            probe: &p,
            keys: places(),
            config: c,
            now: now(),
        });
        assert_eq!(ids(&f), ["firewall"]);
        // no ss at all: skipped
        let mut p = fine().cmd("systemctl is-active nftables", 3, "inactive\n");
        p.cmds.remove("ss -tulnH");
        assert_eq!(ids(&run(&p)), ["firewall"]);
    }

    #[test]
    fn funnel_and_version_mismatch() {
        let json = r#"{"TCP": {"443": {"HTTPS": true}}, "AllowFunnel": {"m.ts.net:443": true, "m.ts.net:8443": false},
                       "Foreground": {"abc": {"AllowFunnel": {"m.ts.net:10000": true}}}}"#;
        assert_eq!(funnel_targets(json), ["m.ts.net:10000", "m.ts.net:443"]);
        assert!(funnel_targets("No serve config").is_empty());
        let p = fine().cmd("tailscale serve status --json", 0, json);
        let f = run(&p);
        assert_eq!(ids(&f), ["funnel"]);
        assert!(f[0].context.contains("m.ts.net:10000, m.ts.net:443"));
        assert!(f[0].task.is_some());
        // the warning text
        let warn = "Warning: client version \"1.106.4-t88\" != tailscaled server version \"1.104.0-tab\"\n";
        assert_eq!(
            version_warning(warn),
            Some(("1.106.4-t88".into(), "1.104.0-tab".into()))
        );
        let p = fine().cmd_err("tailscale status --json", 0, "{}", warn);
        let f = run(&p);
        assert_eq!(ids(&f), ["tailscale-version"]);
        assert_eq!(f[0].fingerprint, "1.106.4-1.104.0");
        assert!(f[0].task.as_ref().unwrap().title.contains("tailscaled"));
        // from the versions in the JSON
        let p = fine().cmd(
            "tailscale status --json",
            0,
            r#"{"Version": "1.104.0-tab"}"#,
        );
        assert_eq!(run(&p)[0].fingerprint, "1.106.4-1.104.0");
        // no tailscale at all: nothing
        let mut p = fine();
        p.cmds.retain(|k, _| !k.starts_with("tailscale"));
        assert!(run(&p).is_empty());
    }

    #[test]
    fn loose_key_files_with_the_chmod_command() {
        let p = fine().mode("/home/x/.ssh/id_ed25519", 0o644, false).mode(
            "/home/x/repo/secrets",
            0o750,
            true,
        );
        let f = run(&p);
        assert_eq!(ids(&f), ["key-file", "key-file"]);
        assert!(f[0].context.contains("chmod 700 /home/x/repo/secrets"));
        assert!(
            f[0].context.contains("deine Gruppe auf"),
            "{}",
            f[0].context
        );
        assert!(f[1].if_yes.contains("chmod 600 /home/x/.ssh/id_ed25519"));
        assert!(f[1].title.contains("id_ed25519"));
        assert!(f.iter().all(|f| f.task.is_none()));
        assert_eq!(shell_word("/a b/c'd"), r"'/a b/c'\''d'");
    }

    #[test]
    fn real_modes_from_tempfiles() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        let secrets = dir.path().join("secrets");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::create_dir_all(&secrets).unwrap();
        let key = ssh.join("id_rsa");
        let env_file = dir.path().join("secrets.env");
        for f in [&key, &ssh.join("id_rsa.pub"), &env_file] {
            std::fs::write(f, "x").unwrap();
        }
        let set = |p: &Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        set(&key, 0o640);
        set(&ssh.join("id_rsa.pub"), 0o644);
        set(&env_file, 0o600);
        set(&secrets, 0o700);
        let places = KeyPlaces {
            secret_dirs: vec![secrets.to_string_lossy().into()],
            secret_files: vec![env_file.to_string_lossy().into()],
            ssh_dir: ssh.clone(),
        };
        let loose = loose_keys(&SystemProbe, &places);
        assert_eq!(loose.len(), 1, "{loose:?}");
        assert_eq!(loose[0].mode, 0o640);
        assert!(!loose[0].dir);
        set(&secrets, 0o755);
        set(&env_file, 0o604);
        let loose = loose_keys(&SystemProbe, &places);
        assert_eq!(loose.len(), 3);
        assert!(loose[0].dir);
    }

    #[test]
    fn fingerprints_are_stable_and_follow_the_state() {
        let a = fine().cmd("systemctl is-active nftables", 3, "inactive\n");
        let b = fine().cmd("systemctl is-active nftables", 3, "inactive\n");
        let fa: Vec<String> = run(&a).iter().map(Finding::source).collect();
        let fb: Vec<String> = run(&b).iter().map(Finding::source).collect();
        assert_eq!(fa, fb);
        assert_eq!(short_hash("tcp/22"), short_hash("tcp/22"));
        assert_ne!(short_hash("tcp/22"), short_hash("tcp/23"));
        // another open port: another fingerprint
        let c = fine()
            .cmd("systemctl is-active nftables", 3, "inactive\n")
            .cmd(
                "ss -tulnH",
                0,
                &format!("{SS_OPEN}tcp LISTEN 0 128 0.0.0.0:3389 0.0.0.0:*\n"),
            );
        let fc: Vec<String> = run(&c).iter().map(Finding::source).collect();
        assert_eq!(fa[0], fc[0], "the firewall's state is the same");
        assert_ne!(fa[1], fc[1]);
    }

    #[test]
    fn one_card_per_state() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            crate::mappe::CardStore::new(dir.path().to_path_buf(), chrono_tz::Europe::Berlin);
        let p = fine()
            .file("/var/log/pacman.log", LOG)
            .cmd("uname -r", 0, "7.3.6-arch1-2\n")
            .cmd("systemctl is-active nftables", 3, "inactive\n");
        let f = run(&p);
        assert_eq!(ids(&f), ["updates", "restart", "firewall", "open-ports"]);
        let cards = lay_cards(&store, &f, now()).unwrap();
        assert_eq!(cards.len(), 4);
        for c in &cards {
            assert_eq!(c.kind, "sicherheit");
            assert_eq!(c.agent, "archy");
            assert_eq!(c.data_class, "internal");
            assert_eq!(c.origin, crate::mappe::Origin::Internal);
            assert!(c.source.starts_with("device-check/"));
            assert_eq!(
                c.chronicle.first().map(|l| l.contains("Sicherheitsblick")),
                Some(true)
            );
        }
        let up = &cards[0];
        assert_eq!(up.action, "task.start");
        let payload = up.payload.as_ref().unwrap();
        assert_eq!(payload["title"], "Systemupdates einspielen");
        assert_eq!(payload["background"], true);
        assert_eq!(cards[1].action, "");
        // the same state again: nothing new, also after the card was answered
        assert!(lay_cards(&store, &f, now()).unwrap().is_empty());
        store
            .set_status(
                &cards[1].id,
                None,
                crate::mappe::Status::Rejected,
                &["Nein (test)".into()],
                now(),
            )
            .unwrap();
        assert!(lay_cards(&store, &f, now()).unwrap().is_empty());
        // a changed state: a new card
        let p2 = fine()
            .file("/var/log/pacman.log", LOG)
            .cmd("uname -r", 0, "7.3.7-arch1-1\n")
            .cmd("systemctl is-active nftables", 3, "inactive\n");
        let again = lay_cards(&store, &run(&p2), now()).unwrap();
        let sources: Vec<&str> = again.iter().map(|c| c.source.as_str()).collect();
        assert_eq!(sources, ["device-check/restart/7.3.7-arch1-1"]);
    }

    #[test]
    fn config_from_the_file() {
        let f: DeviceCheckFile =
            toml::from_str("enabled = false\nupdate_days = 14\nallow_ports = [22]").unwrap();
        let c = DeviceCheckConfig::from_file(f).unwrap();
        assert!(!c.enabled);
        assert_eq!(c.update_days, 14);
        assert_eq!(c.allow_ports, [22]);
        let f: DeviceCheckFile = toml::from_str("update_days = 0").unwrap();
        assert!(DeviceCheckConfig::from_file(f).is_err());
        assert!(toml::from_str::<DeviceCheckFile>("foo = 1").is_err());
        assert_eq!(
            DeviceCheckConfig::from_file(DeviceCheckFile::default()).unwrap(),
            DeviceCheckConfig::default()
        );
    }

    #[test]
    fn a_command_that_hangs_is_killed() {
        let t = Instant::now();
        assert!(run_with_timeout(&["sleep", "5"], Duration::from_millis(200)).is_none());
        assert!(t.elapsed() < Duration::from_secs(2));
        let o = run_with_timeout(&["sh", "-c", "echo hi; echo err >&2; exit 3"], SHORT).unwrap();
        assert_eq!(
            (o.code, o.stdout.as_str(), o.stderr.as_str()),
            (Some(3), "hi\n", "err\n")
        );
        assert!(run_with_timeout(&["/nonexistent/prog"], SHORT).is_none());
    }
}
