//! Step 7b: what the lanes `background` and `dream` may use, from
//! `~/.config/archentic/lanes.toml` (`docs/project/contracts/step7b-contract.md`, section 3).
//!
//! The file switches groups of tools on and off per lane ([`LaneRules`]). A missing file means
//! the defaults (= what step 7 had fixed in the code). The core reads it again when it changes
//! ([`LanesFile`]); Agent Archy changes it with `lanes_set` from the main lane ([`set`]).
//!
//! What serves safety is **not** in the file but in the code: the hard floor, see
//! [`crate::hub::lane_policy`]. This module only knows which entries of the file can never be
//! valid ([`NEVER_COMMANDS`], [`RUNNER_COMMANDS`], [`LOCKED_CORE_TOOLS`]): they are skipped with
//! a warning.
//!
//! Every denial that follows from the lane rules is recorded with `Hub::record_limit` (limit
//! `lane_tool_denied` or `lane_outside_denied`), so the person sees where the limits are.

use std::path::{Path, PathBuf};

use protocol::Lane;
use tracing::{info, warn};

/// Name of the file in the settings folder.
pub const FILE_NAME: &str = "lanes.toml";
/// The shipped file with comments (`config/lanes.example.toml`): `lanes_set` starts from it when
/// there is no file yet.
pub const EXAMPLE: &str = include_str!("../../../config/lanes.example.toml");
/// The keys of a lane's table.
pub const KEYS: [&str; 6] = [
    "web",
    "write_files",
    "commands",
    "core_tools",
    "mcp_read",
    "agents",
];
/// Limit name: a tool is not allowed in the lane.
pub const LIMIT_TOOL_DENIED: &str = crate::limits::LANE_TOOL_DENIED;
/// Limit name: something would leave the machine or need the person's yes in the lane.
pub const LIMIT_OUTSIDE_DENIED: &str = crate::limits::LANE_OUTSIDE_DENIED;

/// Commands `commands` can never allow: they get more rights or talk to the core itself.
pub const NEVER_COMMANDS: [&str; 7] = [
    "sudo",
    "doas",
    "su",
    "pkexec",
    "run0",
    "archyctl",
    "archentic-core",
];
/// Commands `commands` can never allow either: they run other programs or code of their own
/// (interpreters, shells, wrappers, build tools, remote shells). Once listed, `python3 x.py`
/// would pass the lane's rules while the guardian only sees the text of the command line, so
/// the floor (nothing leaves the machine, no sudo, not the core's socket) would no longer hold.
pub const RUNNER_COMMANDS: [&str; 75] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "mksh",
    "fish",
    "csh",
    "tcsh",
    "nu",
    "xonsh",
    "busybox",
    "python",
    "pypy",
    "node",
    "nodejs",
    "deno",
    "bun",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "perl",
    "ruby",
    "irb",
    "php",
    "lua",
    "luajit",
    "tclsh",
    "wish",
    "expect",
    "Rscript",
    "R",
    "julia",
    "java",
    "jshell",
    "go",
    "cargo",
    "rustc",
    "gcc",
    "cc",
    "clang",
    "make",
    "cmake",
    "ninja",
    "awk",
    "gawk",
    "mawk",
    "nawk",
    "sed",
    "find",
    "xargs",
    "parallel",
    "env",
    "nohup",
    "setsid",
    "nice",
    "ionice",
    "timeout",
    "stdbuf",
    "time",
    "watch",
    "script",
    "exec",
    "eval",
    "source",
    "systemd-run",
    "flatpak-spawn",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "nc",
    "ncat",
    "socat",
];
/// Name beginnings that are runners too, with any version behind them (`python3.12`, `perl5`).
const RUNNER_PREFIXES: [&str; 8] = [
    "python", "pypy", "perl", "ruby", "php", "lua", "node", "pip",
];

/// Is `name` one of [`RUNNER_COMMANDS`] (or a versioned interpreter like `python3.12`)?
pub fn is_runner(name: &str) -> bool {
    RUNNER_COMMANDS.contains(&name) || RUNNER_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Core tools `core_tools` can never unlock in `background` or `dream`: the dream's proposals
/// are the person's to decide, personas and the lane rules change only in a conversation.
/// (`request_open(background = true)` and urgent notices stay denied by their arguments.)
/// Step 8: a rule in the person's profile (`brain_user_rule`, `USER.md`) only from the
/// conversation, when the person says so.
pub const LOCKED_CORE_TOOLS: [&str; 9] = [
    "dream_accept",
    "dream_reject",
    "mappe_open",
    "mappe_revise",
    "persona_switch",
    "persona_create",
    "persona_update",
    "lanes_set",
    "brain_user_rule",
];

/// `<config dir>/lanes.toml`
pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE_NAME)
}

/// What one lane may use beyond its fixed base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRules {
    /// WebSearch, WebFetch and curl/wget as long as they only read.
    pub web: bool,
    /// Write/Edit and the file commands of step 7.
    pub write_files: bool,
    /// More Bash commands (by name).
    pub commands: Vec<String>,
    /// More core tools (and module tools) beyond the lane's fixed list.
    pub core_tools: Vec<String>,
    /// Reading tools of other MCP servers (by the naming rule of step 6).
    pub mcp_read: bool,
    /// Claude Code's sub-agents.
    pub agents: bool,
}

impl LaneRules {
    /// The defaults of `[background]`.
    pub fn background() -> Self {
        Self {
            web: true,
            write_files: true,
            commands: Vec::new(),
            core_tools: Vec::new(),
            mcp_read: true,
            agents: true,
        }
    }

    /// The defaults of `[dream]`.
    pub fn dream() -> Self {
        Self {
            web: false,
            write_files: false,
            commands: Vec::new(),
            core_tools: Vec::new(),
            mcp_read: false,
            agents: false,
        }
    }

    /// The value of `key` as TOML.
    pub fn get(&self, key: &str) -> Option<toml::Value> {
        let list = |v: &[String]| {
            toml::Value::Array(
                v.iter()
                    .cloned()
                    .map(toml::Value::String)
                    .collect::<Vec<_>>(),
            )
        };
        Some(match key {
            "web" => toml::Value::Boolean(self.web),
            "write_files" => toml::Value::Boolean(self.write_files),
            "mcp_read" => toml::Value::Boolean(self.mcp_read),
            "agents" => toml::Value::Boolean(self.agents),
            "commands" => list(&self.commands),
            "core_tools" => list(&self.core_tools),
            _ => return None,
        })
    }
}

/// The rules of both lanes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanesConfig {
    pub background: LaneRules,
    pub dream: LaneRules,
}

impl Default for LanesConfig {
    fn default() -> Self {
        Self {
            background: LaneRules::background(),
            dream: LaneRules::dream(),
        }
    }
}

impl LanesConfig {
    /// The rules of a lane; `main` has none.
    pub fn rules(&self, lane: Lane) -> Option<&LaneRules> {
        match lane {
            Lane::Main => None,
            Lane::Background => Some(&self.background),
            Lane::Dream => Some(&self.dream),
        }
    }

    fn rules_mut(&mut self, lane: &str) -> Option<&mut LaneRules> {
        match lane {
            "background" => Some(&mut self.background),
            "dream" => Some(&mut self.dream),
            _ => None,
        }
    }
}

/// The name of a lane's table in the file.
pub fn lane_name(lane: Lane) -> &'static str {
    match lane {
        Lane::Main => "main",
        Lane::Background => "background",
        Lane::Dream => "dream",
    }
}

/// An entry of `commands`: a program name, no path, none of [`NEVER_COMMANDS`].
pub fn check_command(entry: &str) -> Result<String, String> {
    let name = entry.trim();
    if name.is_empty()
        || name.starts_with('-')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
    {
        return Err(format!(
            "{entry:?} is not a command name (a name only: no path, no arguments)"
        ));
    }
    if NEVER_COMMANDS.contains(&name) {
        return Err(format!(
            "{name} can never be allowed in a lane (fixed rule)"
        ));
    }
    if is_runner(name) {
        return Err(format!(
            "{name} runs other programs or code of its own (interpreter, shell, wrapper), so it \
             can never be allowed in a lane (fixed rule): the guardian could not see what it does"
        ));
    }
    Ok(name.to_string())
}

/// An entry of `core_tools`: a tool name of the core's MCP server (with or without
/// `mcp__archentic__`), none of [`LOCKED_CORE_TOOLS`].
pub fn check_core_tool(entry: &str) -> Result<String, String> {
    let name = entry.trim();
    let name = name.strip_prefix("mcp__archentic__").unwrap_or(name);
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("{entry:?} is not a tool name"));
    }
    if LOCKED_CORE_TOOLS.contains(&name) {
        return Err(format!(
            "{name} cannot be unlocked for a lane (fixed rule), it stays denied there"
        ));
    }
    Ok(name.to_string())
}

fn check_entry(key: &str, entry: &str) -> Result<String, String> {
    if key == "commands" {
        check_command(entry)
    } else {
        check_core_tool(entry)
    }
}

/// Read the text of a `lanes.toml`. Invalid TOML is an error; everything else that is wrong
/// (unknown table or key, wrong type, an entry that can never be valid) is skipped and comes
/// back as a warning.
pub fn parse(text: &str) -> Result<(LanesConfig, Vec<String>), String> {
    let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut config = LanesConfig::default();
    let mut warnings = Vec::new();
    for (lane, value) in &table {
        let Some(rules) = config.rules_mut(lane) else {
            warnings.push(format!(
                "[{lane}]: unknown lane (known: background, dream), skipped"
            ));
            continue;
        };
        let Some(entries) = value.as_table() else {
            warnings.push(format!("{lane} must be a table, skipped"));
            continue;
        };
        for (key, v) in entries {
            match key.as_str() {
                "web" | "write_files" | "mcp_read" | "agents" => {
                    let Some(b) = v.as_bool() else {
                        warnings.push(format!(
                            "[{lane}] {key} must be true or false, not {v}: the default stays"
                        ));
                        continue;
                    };
                    match key.as_str() {
                        "web" => rules.web = b,
                        "write_files" => rules.write_files = b,
                        "mcp_read" => rules.mcp_read = b,
                        _ => rules.agents = b,
                    }
                }
                "commands" | "core_tools" => {
                    let Some(items) = v.as_array() else {
                        warnings.push(format!(
                            "[{lane}] {key} must be a list of names, not {v}: skipped"
                        ));
                        continue;
                    };
                    let mut list: Vec<String> = Vec::new();
                    for item in items {
                        let checked = item
                            .as_str()
                            .ok_or_else(|| format!("{item} is not a name"))
                            .and_then(|s| check_entry(key, s));
                        match checked {
                            Ok(name) if list.contains(&name) => {}
                            Ok(name) => list.push(name),
                            Err(e) => warnings.push(format!("[{lane}] {key}: {e}, skipped")),
                        }
                    }
                    if key == "commands" {
                        rules.commands = list;
                    } else {
                        rules.core_tools = list;
                    }
                }
                other => warnings.push(format!(
                    "[{lane}] {other}: unknown key (known: {}), skipped",
                    KEYS.join(", ")
                )),
            }
        }
    }
    Ok((config, warnings))
}

/// Read a `lanes.toml` once. A missing file gives the defaults.
pub fn load(path: &Path) -> Result<(LanesConfig, Vec<String>), String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(|e| format!("cannot parse {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok((LanesConfig::default(), Vec::new()))
        }
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// What the file looked like when it was read last: modification time and size, `None` = no
/// file.
type Stamp = Option<(std::time::SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// The rules as the hub uses them: read from the file again whenever it changed.
#[derive(Debug)]
pub struct LanesFile {
    /// `None`: no file, always the defaults (tests).
    path: Option<PathBuf>,
    seen: Option<Stamp>,
    config: LanesConfig,
}

impl LanesFile {
    /// The rules in `path` (read at the first use).
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            seen: None,
            config: LanesConfig::default(),
        }
    }

    /// The defaults, whatever is on the disk.
    pub fn defaults() -> Self {
        Self {
            path: None,
            seen: None,
            config: LanesConfig::default(),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The rules that hold now. One `stat` per call; the file is read only when it changed.
    /// A file that cannot be parsed changes nothing: the rules read last stay (at the start:
    /// the defaults), with a warning.
    pub fn current(&mut self) -> &LanesConfig {
        let Some(path) = &self.path else {
            return &self.config;
        };
        let now = stamp(path);
        if self.seen.as_ref() == Some(&now) {
            return &self.config;
        }
        let first = self.seen.is_none();
        self.seen = Some(now);
        match load(path) {
            Ok((config, warnings)) => {
                for w in &warnings {
                    warn!(file = %path.display(), "lanes.toml: {w}");
                }
                if first || config != self.config {
                    info!(
                        file = %path.display(),
                        exists = now.is_some(),
                        background = ?config.background,
                        dream = ?config.dream,
                        "lane rules loaded"
                    );
                }
                self.config = config;
            }
            Err(e) => warn!("lanes.toml: {e}; the lane rules stay as they were"),
        }
        &self.config
    }
}

/// Addresses of the core itself: no lane run may talk to them around the guardian.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Floor {
    /// TCP ports of the core on this machine (WebSocket and MCP).
    pub core_ports: Vec<u16>,
    /// Path of the core's Unix socket (its file name is always checked).
    pub socket: Option<String>,
    /// The home directory: where `~` points and where lane runs work (the thinker's `cwd`).
    pub home: String,
    /// Directories no lane run may change anything in (absolute, links followed): Archy's
    /// settings (`lanes.toml`, `core.toml`, `guardian.toml`, personas), her data and brain
    /// (requests, handover notes, memory, lessons, dreams) and Claude Code's settings and hooks.
    /// A run nobody watches could otherwise widen its own rights through the files.
    pub protected: Vec<String>,
    /// The person's cockpit (step 8; absolute, links followed): a lane run reads it only through
    /// the core's `brain_*` tools, which keep to the data classes; Claude Code's file tools and
    /// commands may not read in it (nor in a parent of it with a whole tree).
    pub cockpit: Vec<String>,
    /// The folders of `extra_skill_dirs` (absolute, links followed): read only through
    /// `skills_list` and `skill_read` in a lane run, for the same reason.
    pub skills: Vec<String>,
    /// The working directory the thinker reported for the call being judged (addendum 8f; see
    /// [`Floor::at`]). Relative paths count against `home` and against this.
    pub cwd: Option<String>,
}

impl Default for Floor {
    fn default() -> Self {
        Self {
            core_ports: default_port().into_iter().collect(),
            socket: None,
            home: std::env::var("HOME").unwrap_or_else(|_| "/root".into()),
            protected: Vec::new(),
            cockpit: Vec::new(),
            skills: Vec::new(),
            cwd: None,
        }
    }
}

fn default_port() -> Option<u16> {
    protocol::DEFAULT_CORE_ADDR
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
}

const LOOPBACK: [&str; 5] = ["127.0.0.1", "localhost", "[::1]", "::1", "0.0.0.0"];

impl Floor {
    /// The floor of a core listening on `port` with the Unix socket `socket` (the default port
    /// stays on the list: the person's own core listens there).
    pub fn of(port: u16, socket: &Path) -> Self {
        let mut core_ports: Vec<u16> = default_port().into_iter().collect();
        if !core_ports.contains(&port) {
            core_ports.push(port);
        }
        Self {
            core_ports,
            socket: Some(socket.to_string_lossy().into_owned()),
            ..Self::default()
        }
    }

    /// The same floor with `home` and the directories no lane run may change (see
    /// [`Floor::protected`]); links in them are followed now.
    pub fn protect(mut self, home: &str, dirs: &[&Path]) -> Self {
        self.home = home.trim_end_matches('/').to_string();
        for d in dirs {
            let d = d.to_string_lossy();
            for p in [
                crate::guardian::follow_links(&d),
                d.trim_end_matches('/').to_string(),
            ] {
                if p.len() > 1 && p != self.home && !self.protected.contains(&p) {
                    self.protected.push(p);
                }
            }
        }
        self
    }

    /// The same floor with the person's cockpit (step 8): no lane run changes anything in it
    /// with file tools or commands, and none reads in it around the `brain_*` tools.
    pub fn with_cockpit(mut self, cockpit: &Path) -> Self {
        let d = cockpit.to_string_lossy();
        for p in [
            crate::guardian::follow_links(&d),
            d.trim_end_matches('/').to_string(),
        ] {
            if p.len() > 1 && p != self.home {
                if !self.protected.contains(&p) {
                    self.protected.push(p.clone());
                }
                if !self.cockpit.contains(&p) {
                    self.cockpit.push(p);
                }
            }
        }
        self
    }

    /// The same floor with the folders of the person's shared skills: no lane run reads in them
    /// around `skill_read`. (Writing: [`Floor::protected`], see `lane_protected_dirs`.)
    pub fn with_skills<'a>(mut self, dirs: impl IntoIterator<Item = &'a Path>) -> Self {
        for d in dirs.into_iter().filter(|d| d.is_absolute()) {
            let d = d.to_string_lossy();
            for p in [
                crate::guardian::follow_links(&d),
                d.trim_end_matches('/').to_string(),
            ] {
                if p.len() > 1 && p != self.home && !self.skills.contains(&p) {
                    self.skills.push(p);
                }
            }
        }
        self
    }

    /// The same floor for a call that runs in `cwd`, as far as it is known.
    pub fn at(&self, cwd: Option<&str>) -> Self {
        Self {
            cwd: cwd.map(str::to_string),
            ..self.clone()
        }
    }

    /// Where a relative path of the call may start: the home directory, and the reported
    /// working directory (it is not trusted, so it only adds denials).
    fn starts(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.home.as_str()).chain(self.cwd.as_deref())
    }

    /// Does this call read in the cockpit (or a parent of it, with a whole tree)? The word and
    /// the directory.
    pub fn reads_cockpit(&self, tool: &str, input: &serde_json::Value) -> Option<(String, String)> {
        self.starts().find_map(|cwd| {
            crate::guardian::reads_into(&self.home, cwd, tool, input, &self.cockpit)
        })
    }

    /// Does this call read in a folder of shared skills (or a parent, with a whole tree)?
    pub fn reads_skills(&self, tool: &str, input: &serde_json::Value) -> Option<(String, String)> {
        self.starts()
            .find_map(|cwd| crate::guardian::reads_into(&self.home, cwd, tool, input, &self.skills))
    }

    /// Does this file-changing call reach into a protected directory? The word and the
    /// directory.
    pub fn protected_target(
        &self,
        tool: &str,
        input: &serde_json::Value,
    ) -> Option<(String, String)> {
        self.starts().find_map(|cwd| {
            crate::guardian::reaches_into(&self.home, cwd, tool, input, &self.protected)
        })
    }

    /// Does this command line or URL name the core's socket or its port on this machine?
    /// `words` are the words of a command (for `nc 127.0.0.1 8890`). Text, not intentions.
    pub fn touches_core(&self, text: &str, words: &[String]) -> bool {
        if text.contains(protocol::SOCKET_NAME)
            || self
                .socket
                .as_deref()
                .is_some_and(|s| !s.is_empty() && text.contains(s))
        {
            return true;
        }
        let lower = text.to_ascii_lowercase();
        let host_word = words.iter().any(|w| LOOPBACK.contains(&w.as_str()));
        self.core_ports.iter().any(|port| {
            let p = port.to_string();
            LOOPBACK.iter().any(|h| {
                lower.match_indices(&format!("{h}:{p}")).any(|(i, m)| {
                    // not the start of a longer number (`:88901`)
                    !lower[i + m.len()..].starts_with(|c: char| c.is_ascii_digit())
                })
            }) || (host_word && words.contains(&p))
        })
    }
}

// ---- lanes_get / lanes_set ----

/// The rules as text for the model (`lanes_get`).
pub fn describe(config: &LanesConfig, path: &Path, warnings: &[String]) -> String {
    let mut out = String::new();
    for (name, rules) in [("background", &config.background), ("dream", &config.dream)] {
        out.push_str(&format!("[{name}]\n"));
        for key in KEYS {
            if let Some(v) = rules.get(key) {
                out.push_str(&format!("{key} = {v}\n"));
            }
        }
        out.push('\n');
    }
    out.push_str(&format!(
        "file: {}{}\n",
        path.display(),
        if path.exists() {
            ""
        } else {
            " (missing: these are the defaults)"
        }
    ));
    for w in warnings {
        out.push_str(&format!("warning: {w}\n"));
    }
    out.push_str(
        "web = WebSearch, WebFetch, curl/wget that only read; write_files = Write/Edit and simple \
         file commands; commands = more shell commands by name; core_tools = more of the core's \
         own tools; mcp_read = reading tools of other MCP servers; agents = sub-agents.\n\
         Fixed in the code, not configurable: nothing that leaves the machine or needs a yes, \
         the never-list, no sudo, no archyctl, no access to the core's socket or port; nothing \
         changed in Archy's own settings and files (lanes.toml, core.toml, personas, requests, \
         handover notes, memory, lessons) or in ~/.claude; commands can never list interpreters, \
         shells or wrappers (python, node, perl, bash, sh, env, nohup, find, xargs, sed, awk, \
         ssh, rsync, nc …); the dream never accepts or rejects proposals and writes no lessons; core_tools cannot unlock \
         dream_accept, dream_reject, persona_switch, persona_create, persona_update, lanes_set \
         or request_open(background = true).",
    );
    out
}

/// Check a new value for `[lane] key` and give its TOML form. Unlike [`parse`], an entry that
/// can never be valid is an error here: Archy should tell the person why it does not work.
pub fn validate(lane: &str, key: &str, value: &serde_json::Value) -> Result<toml::Value, String> {
    if !matches!(lane, "background" | "dream") {
        return Err(format!(
            "unknown lane {lane:?}, the lanes that can be set are background and dream"
        ));
    }
    match key {
        "web" | "write_files" | "mcp_read" | "agents" => {
            let b = match value {
                serde_json::Value::Bool(b) => Some(*b),
                serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "on" | "yes" | "an" | "ein" | "ja" => Some(true),
                    "false" | "off" | "no" | "aus" | "nein" => Some(false),
                    _ => None,
                },
                _ => None,
            };
            b.map(toml::Value::Boolean)
                .ok_or_else(|| format!("{key} must be true or false, not {value}"))
        }
        "commands" | "core_tools" => {
            let items: Vec<String> = match value {
                serde_json::Value::Array(a) => a
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .ok_or_else(|| format!("{v} is not a name"))
                    })
                    .collect::<Result<_, _>>()?,
                serde_json::Value::String(s) => s
                    .split([',', ' '])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect(),
                serde_json::Value::Null => Vec::new(),
                other => return Err(format!("{key} must be a list of names, not {other}")),
            };
            let mut list: Vec<String> = Vec::new();
            for item in &items {
                let name = check_entry(key, item)?;
                if !list.contains(&name) {
                    list.push(name);
                }
            }
            Ok(toml::Value::Array(
                list.into_iter().map(toml::Value::String).collect(),
            ))
        }
        other => Err(format!("unknown key {other:?}, known: {}", KEYS.join(", "))),
    }
}

/// The table name of a header line (`[dream]  # comment` → `dream`).
fn header(line: &str) -> Option<&str> {
    let t = line.trim();
    let rest = t.strip_prefix('[')?;
    let (name, after) = rest.split_once(']')?;
    let after = after.trim();
    (after.is_empty() || after.starts_with('#')).then(|| name.trim())
}

/// Where a comment starts in a line (a `#` outside of quotes), with the blanks before it.
fn comment_start(line: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' => return Some(line[..i].trim_end().len()),
            None => {}
        }
    }
    None
}

/// Brackets opened and not closed in a line, outside of quotes and comments.
fn open_brackets(line: &str) -> i32 {
    let code = &line[..comment_start(line).unwrap_or(line.len())];
    let mut quote: Option<char> = None;
    let mut depth = 0;
    for c in code.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '[' => depth += 1,
            None if c == ']' => depth -= 1,
            None => {}
        }
    }
    depth
}

/// Set `key` in the table `[lane]` of TOML text: replace its line (a comment behind it stays),
/// or add it to the table, or add the table. Everything else stays as it is.
pub fn set_in_text(
    text: &str,
    lane: &str,
    key: &str,
    value: &toml::Value,
) -> Result<String, String> {
    let line = format!("{key} = {value}");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let start = lines.iter().position(|l| header(l) == Some(lane));
    match start {
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{lane}]"));
            lines.push(line);
        }
        Some(start) => {
            let end = lines[start + 1..]
                .iter()
                .position(|l| l.trim_start().starts_with('['))
                .map_or(lines.len(), |i| start + 1 + i);
            let found = (start + 1..end).find(|&i| {
                lines[i]
                    .trim_start()
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
            });
            match found {
                Some(i) => {
                    // a value over several lines (a list) ends where its brackets close
                    let mut last = i;
                    let mut depth = open_brackets(&lines[i]);
                    while depth > 0 && last + 1 < end {
                        last += 1;
                        depth += open_brackets(&lines[last]);
                    }
                    let comment = comment_start(&lines[last])
                        .map(|at| lines[last][at..].to_string())
                        .unwrap_or_default();
                    lines.splice(i..=last, [format!("{line}{comment}")]);
                }
                None => {
                    // after the last line of the table that is not blank or a comment
                    let at = (start + 1..end)
                        .rev()
                        .find(|&i| {
                            let t = lines[i].trim();
                            !t.is_empty() && !t.starts_with('#')
                        })
                        .map_or(start + 1, |i| i + 1);
                    lines.insert(at, line);
                }
            }
        }
    }
    let mut new = lines.join("\n");
    new.push('\n');
    // the result must still be valid and hold the value
    let table: toml::Table =
        toml::from_str(&new).map_err(|e| format!("the edited file would be invalid: {e}"))?;
    if table.get(lane).and_then(|t| t.get(key)) != Some(value) {
        return Err(format!("could not set [{lane}] {key} in the file"));
    }
    Ok(new)
}

/// Write a new value (atomically: temp file + rename). A missing file starts as the shipped
/// example with its comments. Returns the old value as text.
pub fn set(path: &Path, lane: &str, key: &str, value: &toml::Value) -> Result<String, String> {
    let (old, _) = load(path)?;
    let old = old
        .rules(match lane {
            "background" => Lane::Background,
            "dream" => Lane::Dream,
            other => return Err(format!("unknown lane {other:?}")),
        })
        .and_then(|r| r.get(key))
        .ok_or_else(|| format!("unknown key {key:?}"))?;
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => EXAMPLE.to_string(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let new = set_in_text(&text, lane, key, value)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("toml.archentic-tmp");
    std::fs::write(&tmp, new).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))?;
    Ok(old.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_shipped_example_is_the_defaults() {
        let (config, warnings) = parse(EXAMPLE).unwrap();
        assert_eq!(config, LanesConfig::default());
        assert!(warnings.is_empty(), "{warnings:?}");
        // the defaults of the contract
        let d = LanesConfig::default();
        assert!(d.background.web && d.background.write_files);
        assert!(d.background.mcp_read && d.background.agents);
        assert!(!d.dream.web && !d.dream.write_files && !d.dream.mcp_read && !d.dream.agents);
        for r in [&d.background, &d.dream] {
            assert!(r.commands.is_empty() && r.core_tools.is_empty());
        }
        assert!(d.rules(Lane::Main).is_none());
    }

    #[test]
    fn a_missing_file_and_an_empty_one_are_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = path(dir.path());
        assert_eq!(load(&p).unwrap(), (LanesConfig::default(), Vec::new()));
        assert_eq!(parse("").unwrap().0, LanesConfig::default());
        // a table with one key leaves the other keys at their defaults
        let (c, w) = parse("[dream]\nweb = true\n").unwrap();
        assert!(c.dream.web && !c.dream.write_files && w.is_empty());
        assert_eq!(c.background, LaneRules::background());
    }

    #[test]
    fn invalid_entries_are_skipped_with_a_warning() {
        let text = r#"
            [background]
            web = "yes"
            commands = ["pandoc", "sudo", "/usr/bin/rm", "archyctl", "magick", "a b", 3, "pandoc"]
            core_tools = ["memory_add", "dream_accept", "mcp__archentic__persona_update",
                          "mcp__archentic__desktop_theme_set", "lanes_set", "dream_reject",
                          "persona_switch", "persona_create"]
            colour = "blue"
            [dream]
            agents = 1
            commands = "ls"
            [main]
            web = false
            [night]
        "#;
        let (c, w) = parse(text).unwrap();
        assert!(c.background.web, "a wrong type keeps the default");
        assert_eq!(c.background.commands, ["pandoc", "magick"]);
        assert_eq!(c.background.core_tools, ["memory_add", "desktop_theme_set"]);
        assert_eq!(c.dream, LaneRules::dream());
        // web, 5 commands, 6 core tools, colour, agents, commands of dream, [main], [night]
        assert_eq!(w.len(), 17, "{w:#?}");
        for locked in LOCKED_CORE_TOOLS {
            assert!(check_core_tool(locked).is_err(), "{locked}");
            assert!(
                check_core_tool(&format!("mcp__archentic__{locked}")).is_err(),
                "{locked}"
            );
        }
        for never in NEVER_COMMANDS {
            assert!(check_command(never).is_err(), "{never}");
        }
        assert!(parse("[background\nweb = true").is_err());
    }

    #[test]
    fn interpreters_shells_and_wrappers_can_never_be_listed() {
        for name in [
            "python3",
            "python3.12",
            "python",
            "node",
            "perl",
            "perl5",
            "ruby",
            "bash",
            "sh",
            "zsh",
            "env",
            "nohup",
            "setsid",
            "timeout",
            "xargs",
            "find",
            "sed",
            "awk",
            "ssh",
            "rsync",
            "nc",
            "socat",
            "make",
            "systemd-run",
            "pip3",
        ] {
            let e = check_command(name).unwrap_err();
            assert!(e.contains("fixed rule"), "{name}: {e}");
            assert!(validate("background", "commands", &serde_json::json!([name])).is_err());
        }
        for name in ["pandoc", "magick", "jq", "ffmpeg", "qpdf"] {
            assert_eq!(check_command(name).unwrap(), name);
        }
        // a hand-written file: skipped with a warning
        let (c, w) = parse("[background]\ncommands = [\"pandoc\", \"python3\"]\n").unwrap();
        assert_eq!(c.background.commands, ["pandoc"]);
        assert!(w.iter().any(|w| w.contains("python3")), "{w:?}");
        // what Archy is told says so
        let text = describe(&c, Path::new("/x/lanes.toml"), &[]);
        assert!(text.contains("interpreters"), "{text}");
    }

    #[test]
    fn the_file_is_read_again_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let p = path(dir.path());
        let mut f = LanesFile::new(p.clone());
        assert_eq!(*f.current(), LanesConfig::default());
        std::fs::write(&p, "[dream]\nweb = true\n").unwrap();
        assert!(f.current().dream.web);
        // broken: the rules read last stay
        std::fs::write(&p, "[dream\nweb = false, oops").unwrap();
        assert!(f.current().dream.web);
        std::fs::write(&p, "[dream]\nweb = false\nagents = true\n").unwrap();
        assert!(!f.current().dream.web && f.current().dream.agents);
        std::fs::remove_file(&p).unwrap();
        assert_eq!(*f.current(), LanesConfig::default());
        // without a path: the defaults
        assert_eq!(*LanesFile::defaults().current(), LanesConfig::default());
    }

    #[test]
    fn set_keeps_comments_and_everything_else() {
        let new = set_in_text(EXAMPLE, "dream", "web", &toml::Value::Boolean(true)).unwrap();
        let (c, w) = parse(&new).unwrap();
        assert!(c.dream.web && c.background.web && w.is_empty());
        assert_eq!(c.dream.core_tools, Vec::<String>::new());
        assert!(new.contains("# Later maybe"));
        assert_eq!(new.lines().count(), EXAMPLE.lines().count());
        // only the one line differs
        let changed: Vec<_> = new
            .lines()
            .zip(EXAMPLE.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(changed, [("web = true", "web = false")]);

        let text = "# top\n[background]\nweb = true   # the net\ncommands = [\n  \"pandoc\", # docs\n  \"magick\",\n]  # tools\nagents = true\n";
        let list = validate("background", "commands", &json!(["jq-ng", "pandoc"])).unwrap();
        let new = set_in_text(text, "background", "commands", &list).unwrap();
        assert_eq!(
            new,
            "# top\n[background]\nweb = true   # the net\ncommands = [\"jq-ng\", \"pandoc\"]  # tools\nagents = true\n"
        );
        let new = set_in_text(&new, "background", "web", &toml::Value::Boolean(false)).unwrap();
        assert!(new.contains("web = false   # the net\n"), "{new}");
        // a missing key goes into its table, a missing table to the end
        let new =
            set_in_text(&new, "background", "mcp_read", &toml::Value::Boolean(false)).unwrap();
        assert!(new.ends_with("agents = true\nmcp_read = false\n"), "{new}");
        let new = set_in_text(&new, "dream", "agents", &toml::Value::Boolean(true)).unwrap();
        assert!(
            new.ends_with("mcp_read = false\n\n[dream]\nagents = true\n"),
            "{new}"
        );
        let (c, _) = parse(&new).unwrap();
        assert!(c.dream.agents && !c.background.mcp_read && !c.background.web);
        // a key of the same name in another table is not touched
        let two = "[background]\nweb = true\n[dream]\nweb = false\n";
        let new = set_in_text(two, "dream", "web", &toml::Value::Boolean(true)).unwrap();
        assert_eq!(new, "[background]\nweb = true\n[dream]\nweb = true\n");
    }

    #[test]
    fn validate_refuses_what_can_never_be_allowed() {
        assert_eq!(
            validate("dream", "web", &json!(true)).unwrap(),
            toml::Value::Boolean(true)
        );
        assert_eq!(
            validate("dream", "web", &json!("aus")).unwrap(),
            toml::Value::Boolean(false)
        );
        assert_eq!(
            validate("background", "commands", &json!("pandoc, magick")).unwrap(),
            toml::Value::Array(vec!["pandoc".into(), "magick".into()])
        );
        assert!(validate("background", "commands", &json!(["sudo"])).is_err());
        assert!(validate("background", "commands", &json!(["archyctl"])).is_err());
        assert!(validate("background", "commands", &json!(["rm -rf"])).is_err());
        assert!(validate("background", "core_tools", &json!(["dream_accept"])).is_err());
        assert!(validate("dream", "core_tools", &json!(["persona_update"])).is_err());
        assert!(validate("dream", "core_tools", &json!(["lanes_set"])).is_err());
        assert!(validate("dream", "core_tools", &json!(["memory_add"])).is_ok());
        assert!(validate("dream", "web", &json!("vielleicht")).is_err());
        assert!(validate("dream", "budget", &json!(1)).is_err());
        assert!(validate("main", "web", &json!(true)).is_err());
    }

    #[test]
    fn set_writes_the_file_and_starts_from_the_example() {
        let dir = tempfile::tempdir().unwrap();
        let p = path(&dir.path().join("archentic"));
        let old = set(&p, "dream", "web", &toml::Value::Boolean(true)).unwrap();
        assert_eq!(old, "false");
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("# What Agent Archy may use"));
        let (c, _) = load(&p).unwrap();
        assert!(c.dream.web);
        let list = validate("background", "commands", &json!(["pandoc"])).unwrap();
        assert_eq!(set(&p, "background", "commands", &list).unwrap(), "[]");
        assert_eq!(load(&p).unwrap().0.background.commands, ["pandoc"]);
        let d = describe(&load(&p).unwrap().0, &p, &[]);
        assert!(d.contains("[dream]\nweb = true\n") && d.contains("commands = [\"pandoc\"]"));
    }

    #[test]
    fn the_floor_knows_the_cores_addresses() {
        let f = Floor::of(8991, Path::new("/run/user/1000/archentic-test/c.sock"));
        let words = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        for hit in [
            "curl http://127.0.0.1:8890/mcp",
            "curl -s localhost:8991/events",
            "curl http://[::1]:8890/",
            "socat - UNIX-CONNECT:/run/user/1000/archentic/core.sock",
            "nc -U /run/user/1000/archentic-test/c.sock",
            "nc 127.0.0.1 8890",
            "curl http://LOCALHOST:8890/",
        ] {
            assert!(f.touches_core(hit, &words(hit)), "{hit}");
        }
        for ok in [
            "curl http://127.0.0.1:8881/health",
            "curl https://example.org:8890/",
            "curl http://127.0.0.1:88901/",
            "echo 8890",
            "ls ~/core",
        ] {
            assert!(!f.touches_core(ok, &words(ok)), "{ok}");
        }
        assert_eq!(Floor::default().core_ports, [8890]);
    }
}
