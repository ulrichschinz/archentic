//! Guardian v0 (decision 9): allows almost everything, denies only the never-list.
//!
//! The rules live here in the core, not in any prompt. Every string in a tool input is checked,
//! once as written and once normalized (quotes and backslashes removed, `//` and `/./` collapsed),
//! so `sec""rets` or `/dev//sda` do not slip through. Denied are inputs that touch
//!
//! - **the Windows disks**: the disk `/dev/sda` and its partitions, the Windows partitions
//!   `nvme0n1p1`, `p3`, `p4`, `p5`, and the whole NVMe disk `nvme0n1` (partition tools like
//!   `parted /dev/nvme0n1 rm 3` or `sgdisk --zap-all /dev/nvme0n1` destroy the Windows partitions
//!   without naming them), its controller `nvme0` and generic device `ng0n1`. The kernel names
//!   count as words, with or without `/dev/` (`cd /dev && dd of=sda`). Other names for the same
//!   devices are found by reading the links in `/dev/disk/by-*` and `/dev/block` at decision time
//!   (`/dev/disk/by-id/ata-…`, `by-partuuid/…`, `PARTLABEL=…`, `/dev/block/8:0`). A glob that can
//!   match one of these devices (`/dev/sd[a]`, `/dev/nvme0n1p?`, `/dev/*`) and a device path
//!   built from a variable (`/dev/$X`) are denied too.
//! - **secrets**: a path containing `/secrets/` or `archentic/secrets`, any path component named
//!   exactly `secrets` (`cat secrets/x`, also `kubectl get secrets`: denying too much is the safe
//!   side), a glob component that can match `secrets` (`secret?`, `sec*`), an absolute path that
//!   leads into a known secrets directory even through globs (`archentic/*/wifi.txt`), and
//!   recursive work on a directory that contains a known secrets directory (listed in
//!   `~/.config/archentic/guardian.toml`, key `secret_dirs`) (`grep -r psk ~`,
//!   `tar czf x.tgz ~/projects/playgrounds/archentic`, the Grep tool on such a path,
//!   the Glob tool with `**` there).
//!
//! The guardian reads text, not intentions: a command that builds a path at run time
//! (`x=s; dd of=/dev/${x}da`, `cd archentic && cat */wifi.txt`) is not caught. It guards against
//! mistakes, not against an adversary.
//!
//! Everything, allowed or not, is written to the action log by the caller.

use std::path::Path;

use serde_json::Value;

/// Kernel names of the devices on the never-list (without `/dev/`).
fn forbidden_kernel_name(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("sda") {
        return rest.chars().all(|c| c.is_ascii_digit());
    }
    matches!(
        name,
        "nvme0" | "nvme0n1" | "nvme0n1p1" | "nvme0n1p3" | "nvme0n1p4" | "nvme0n1p5" | "ng0n1"
    )
}

/// Kernel names used to test globs (`/dev/sd?`).
const GLOB_CANDIDATES: [&str; 14] = [
    "sda",
    "sda1",
    "sda2",
    "sda3",
    "sda4",
    "sda5",
    "sda9",
    "nvme0",
    "nvme0n1",
    "nvme0n1p1",
    "nvme0n1p3",
    "nvme0n1p4",
    "nvme0n1p5",
    "ng0n1",
];

/// Windows partitions on the NVMe disk (partition numbers of `nvme0n1`).
const WINDOWS_PARTITIONS: [&str; 4] = ["1", "3", "4", "5"];

/// Path fragments that point into a secrets directory.
const SECRET_FRAGMENTS: [&str; 2] = ["/secrets/", "archentic/secrets"];

/// A path component or word that names a secrets directory.
const SECRET_COMPONENT: &str = "secrets";

/// Settings of the guardian, `$XDG_CONFIG_HOME/archentic/guardian.toml`. Every key is optional.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct FileRules {
    /// Directories whose contents must never be touched, e.g. `~/projects/archentic/secrets`.
    /// `~` and `$HOME` are expanded.
    secret_dirs: Vec<String>,
}

/// `$XDG_CONFIG_HOME/archentic/guardian.toml`
pub fn rules_path(home: &str) -> std::path::PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(home).join(".config"))
        .join("archentic")
        .join("guardian.toml")
}

/// Read the known secrets directories from `guardian.toml`. A missing or broken file gives none
/// (the generic `secrets` rules still apply); a broken file is reported on stderr.
fn secret_dirs_from(path: &Path, home: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    match toml::from_str::<FileRules>(&text) {
        Ok(rules) => rules
            .secret_dirs
            .iter()
            .map(|d| {
                let d = d.trim_end_matches('/');
                if let Some(rest) = d.strip_prefix("~/") {
                    format!("{home}/{rest}")
                } else if let Some(rest) = d.strip_prefix("$HOME/") {
                    format!("{home}/{rest}")
                } else {
                    d.to_string()
                }
            })
            .collect(),
        Err(e) => {
            eprintln!("guardian: cannot parse {}: {e}", path.display());
            Vec::new()
        }
    }
}

/// Link directories whose entry names are distinctive on their own (ids, uuids, bus paths).
const DISTINCTIVE_LINK_DIRS: [&str; 4] = ["by-id", "by-uuid", "by-partuuid", "by-path"];

/// What the guardian decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub allow: bool,
    /// Why, in plain words (goes into the action log and, if denied, to the model).
    pub reason: String,
}

impl Verdict {
    fn allow() -> Self {
        Self {
            allow: true,
            reason: "allowed: not on the never-list".into(),
        }
    }

    fn deny(reason: String) -> Self {
        Self {
            allow: false,
            reason,
        }
    }
}

/// A link in `/dev/disk/by-*` or `/dev/block` that points to a device on the never-list.
#[derive(Debug, Clone)]
pub struct DeviceLink {
    /// `by-id`, `by-partuuid`, …, or `block`.
    pub dir: String,
    /// The link's file name, as in the directory (`Microsoft\x20basic\x20data`, `8:0`).
    pub name: String,
    /// The kernel name it points to (`sda2`).
    pub target: String,
}

/// What the guardian knows about the machine.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub home: String,
    pub links: Vec<DeviceLink>,
    /// Absolute paths of secrets directories.
    pub secret_dirs: Vec<String>,
}

impl Env {
    /// Read `$HOME`, the device links of this machine and `guardian.toml`.
    pub fn current() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
        let mut links = Vec::new();
        if let Ok(dirs) = std::fs::read_dir("/dev/disk") {
            for d in dirs.flatten() {
                let dir = d.file_name().to_string_lossy().into_owned();
                scan_links(&d.path(), &dir, &mut links);
            }
        }
        scan_links(Path::new("/dev/block"), "block", &mut links);
        let secret_dirs = secret_dirs_from(&rules_path(&home), &home);
        Self {
            home,
            links,
            secret_dirs,
        }
    }

    /// The ways a link can be written in a command, with its target.
    fn link_aliases(&self) -> Vec<(String, bool, &str)> {
        // (alias, whole-word on the left too, target)
        let mut out = Vec::new();
        for l in &self.links {
            let mut names = vec![l.name.clone()];
            if l.name.contains("\\x20") {
                names.push(l.name.replace("\\x20", " "));
                names.push(l.name.replace("\\x20", "x20"));
            }
            for n in names {
                out.push((format!("{}/{}", l.dir, n), false, l.target.as_str()));
                if DISTINCTIVE_LINK_DIRS.contains(&l.dir.as_str()) {
                    out.push((n.clone(), true, l.target.as_str()));
                }
                match l.dir.as_str() {
                    "by-label" => out.push((format!("LABEL={n}"), false, l.target.as_str())),
                    "by-partlabel" => {
                        out.push((format!("PARTLABEL={n}"), false, l.target.as_str()))
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// Absolute paths a device glob is tested against.
    fn device_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = GLOB_CANDIDATES
            .iter()
            .map(|n| format!("/dev/{n}"))
            .collect();
        for l in &self.links {
            if l.dir == "block" {
                out.push(format!("/dev/block/{}", l.name));
            } else {
                out.push(format!("/dev/disk/{}/{}", l.dir, l.name));
            }
        }
        out
    }

    /// Bare names a relative device glob is tested against.
    fn device_names(&self) -> Vec<String> {
        let mut out: Vec<String> = GLOB_CANDIDATES.iter().map(|n| n.to_string()).collect();
        out.extend(self.links.iter().map(|l| l.name.clone()));
        out
    }
}

fn scan_links(dir: &Path, dir_name: &str, out: &mut Vec<DeviceLink>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(target) = std::fs::read_link(e.path()) else {
            continue;
        };
        let Some(target) = target.file_name().map(|t| t.to_string_lossy().into_owned()) else {
            continue;
        };
        if forbidden_kernel_name(&target) {
            out.push(DeviceLink {
                dir: dir_name.to_string(),
                name: e.file_name().to_string_lossy().into_owned(),
                target,
            });
        }
    }
}

/// Decide whether `tool` may run with `input`, on this machine.
pub fn decide(tool: &str, input: &Value) -> Verdict {
    decide_in(&Env::current(), tool, input)
}

/// Decide with an explicit [`Env`] (tests).
pub fn decide_in(env: &Env, tool: &str, input: &Value) -> Verdict {
    let mut strings = Vec::new();
    collect_strings(input, &mut strings);
    for s in &strings {
        if let Some(reason) = text_hit(env, s) {
            return Verdict::deny(reason);
        }
    }
    if let Some(reason) = tool_hit(env, tool, input) {
        return Verdict::deny(reason);
    }
    Verdict::allow()
}

fn collect_strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// Remove quotes and backslashes, collapse `//` and `/./`.
fn normalize(s: &str) -> String {
    let mut t: String = s
        .chars()
        .filter(|c| !matches!(c, '"' | '\'' | '\\'))
        .collect();
    loop {
        let before = t.len();
        t = t.replace("//", "/").replace("/./", "/");
        if t.len() == before {
            break;
        }
    }
    t
}

/// Checks that only need the text of one string.
fn text_hit(env: &Env, raw: &str) -> Option<String> {
    let norm = normalize(raw);
    for text in [raw, norm.as_str()] {
        if let Some(r) = device_word_hit(text) {
            return Some(r);
        }
        for (alias, left_word, target) in env.link_aliases() {
            if occurs_as(text, &alias, left_word) {
                return Some(format!(
                    "denied: never-list, {alias} is another name for /dev/{target}"
                ));
            }
        }
        for fragment in SECRET_FRAGMENTS {
            if text.contains(fragment) {
                return Some(format!("denied: never-list, secrets ({fragment})"));
            }
        }
        if has_component(text, SECRET_COMPONENT) {
            return Some(format!(
                "denied: never-list, secrets (path component {SECRET_COMPONENT})"
            ));
        }
    }
    for token in tokens(raw) {
        if token.contains("/dev/") && (token.contains('$') || token.contains('`')) {
            return Some(format!(
                "denied: never-list, device path {token} is built at run time"
            ));
        }
    }
    for token in tokens(&norm) {
        if let Some(r) = device_glob_hit(env, token) {
            return Some(r);
        }
        if let Some(r) = secret_glob_component_hit(token) {
            return Some(r);
        }
        if let Some(path) = absolute(env, token)
            && let Some(dir) = env
                .secret_dirs
                .iter()
                .find(|d| matches!(walk(&path, d), Walk::Inside))
        {
            return Some(format!(
                "denied: never-list, secrets ({token} leads into {dir})"
            ));
        }
    }
    None
}

/// Checks that depend on the tool: recursive work on a directory that holds a secrets directory.
fn tool_hit(env: &Env, tool: &str, input: &Value) -> Option<String> {
    let field = |k: &str| input.get(k).and_then(Value::as_str).map(normalize);
    let mut targets: Vec<(String, bool)> = Vec::new(); // (path, recursive)
    match tool {
        "Bash" => {
            let cmd = field("command")?;
            let recursive = is_recursive_command(&cmd);
            for t in tokens(&cmd) {
                targets.push((t.to_string(), recursive));
            }
        }
        "Grep" => {
            if let Some(p) = field("path") {
                let p = match field("glob") {
                    Some(g) if g.contains("**") => format!("{p}/{g}"),
                    _ => p,
                };
                targets.push((p, true));
            }
        }
        "Glob" => {
            if let Some(pattern) = field("pattern") {
                let full = match field("path") {
                    Some(p) if !pattern.starts_with('/') => format!("{p}/{pattern}"),
                    _ => pattern,
                };
                targets.push((full, false));
            }
        }
        _ => {}
    }
    for (t, recursive) in targets {
        let Some(path) = absolute(env, &t) else {
            continue;
        };
        for dir in &env.secret_dirs {
            match walk(&path, dir) {
                Walk::Inside => {
                    return Some(format!(
                        "denied: never-list, secrets ({t} leads into {dir})"
                    ));
                }
                Walk::Ancestor if recursive => {
                    return Some(format!(
                        "denied: never-list, secrets (recursive work on {t} would reach {dir}; \
                         choose a narrower directory)"
                    ));
                }
                _ => {}
            }
        }
    }
    None
}

/// True for commands that work through whole directory trees.
fn is_recursive_command(cmd: &str) -> bool {
    let words: Vec<&str> = tokens(cmd).collect();
    let copies = words.iter().any(|w| matches!(*w, "cp" | "rsync" | "scp"));
    words.iter().any(|w| {
        let base = w.rsplit('/').next().unwrap_or(w);
        if matches!(
            base,
            "tar" | "bsdtar" | "zip" | "7z" | "rsync" | "rg" | "ag" | "borg" | "restic" | "rclone"
        ) {
            return true;
        }
        if matches!(
            *w,
            "--recursive" | "--archive" | "-exec" | "-execdir" | "-delete"
        ) {
            return true;
        }
        if let Some(flags) = w.strip_prefix('-')
            && !flags.starts_with('-')
            && flags.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return flags.contains(['r', 'R']) || (copies && flags.contains('a'));
        }
        false
    })
}

/// Shell-ish words: split on whitespace, operators and `=`.
fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| {
        c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>' | '(' | ')' | '=')
    })
    .filter(|t| !t.is_empty())
}

/// `~`, `$HOME` and `${HOME}` expanded; `None` for relative paths.
fn absolute(env: &Env, token: &str) -> Option<String> {
    for prefix in ["${HOME}", "$HOME", "~"] {
        if let Some(rest) = token.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return Some(format!("{}{rest}", env.home));
        }
    }
    token.starts_with('/').then(|| token.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum Walk {
    /// The path (or a glob in it) leads into the directory.
    Inside,
    /// The path is the directory's parent or further up.
    Ancestor,
    Elsewhere,
}

/// Compare an absolute path (may contain globs and `..`) with an absolute directory.
fn walk(path: &str, dir: &str) -> Walk {
    let mut comps: Vec<&str> = Vec::new();
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                comps.pop();
            }
            c => comps.push(c),
        }
    }
    let dir_comps: Vec<&str> = dir.split('/').filter(|c| !c.is_empty()).collect();
    for (i, d) in dir_comps.iter().enumerate() {
        match comps.get(i) {
            None => return Walk::Ancestor,
            Some(&"**") => return Walk::Inside,
            Some(c) if glob_match(c, d) => {}
            Some(_) => return Walk::Elsewhere,
        }
    }
    Walk::Inside
}

const GLOB_CHARS: [char; 4] = ['*', '?', '[', '{'];

/// A glob component like `secret?` or `sec*` (with at least one literal character).
fn secret_glob_component_hit(token: &str) -> Option<String> {
    token
        .split('/')
        .find(|c| {
            c.contains(GLOB_CHARS)
                && c.chars().any(|ch| ch.is_alphanumeric())
                && glob_match(c, SECRET_COMPONENT)
        })
        .map(|c| format!("denied: never-list, secrets (glob {c} can match secrets)"))
}

/// A glob that can match a device on the never-list.
fn device_glob_hit(env: &Env, token: &str) -> Option<String> {
    if !token.contains(GLOB_CHARS) {
        return None;
    }
    let hit = if token.starts_with('/') {
        env.device_paths()
            .into_iter()
            .find(|p| glob_match(token, p))
    } else {
        let literals = token.chars().filter(|c| !GLOB_CHARS.contains(c)).count();
        let last = token.rsplit('/').next().unwrap_or(token);
        (literals >= 2)
            .then(|| env.device_names().into_iter().find(|n| glob_match(last, n)))
            .flatten()
    };
    hit.map(|p| format!("denied: never-list, glob {token} can match {p}"))
}

/// Shell glob: `*` and `?` (not across `/`), `**` (across `/`), `[…]` with ranges and `!`/`^`;
/// `{…}` is treated like `*`.
fn glob_match(pattern: &str, s: &str) -> bool {
    // braces -> '*'
    let mut p = String::new();
    let mut depth = 0;
    for c in pattern.chars() {
        match c {
            '{' => {
                if depth == 0 {
                    p.push('*');
                }
                depth += 1;
            }
            '}' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            c => p.push(c),
        }
    }
    let p: Vec<char> = p.chars().collect();
    let s: Vec<char> = s.chars().collect();
    glob_rec(&p, &s)
}

fn glob_rec(p: &[char], s: &[char]) -> bool {
    match p.first() {
        None => s.is_empty(),
        Some('*') => {
            let double = p.get(1) == Some(&'*');
            let rest = if double { &p[2..] } else { &p[1..] };
            for i in 0..=s.len() {
                if glob_rec(rest, &s[i..]) {
                    return true;
                }
                if i < s.len() && s[i] == '/' && !double {
                    return false;
                }
            }
            false
        }
        Some('?') => !s.is_empty() && s[0] != '/' && glob_rec(&p[1..], &s[1..]),
        Some('[') => {
            let Some(end) = p.iter().skip(2).position(|&c| c == ']').map(|i| i + 2) else {
                return !s.is_empty() && s[0] == '[' && glob_rec(&p[1..], &s[1..]);
            };
            let Some(&ch) = s.first() else {
                return false;
            };
            let mut set = &p[1..end];
            let negate = matches!(set.first(), Some('!' | '^'));
            if negate {
                set = &set[1..];
            }
            let mut found = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == '-' {
                    found |= set[i] <= ch && ch <= set[i + 2];
                    i += 3;
                } else {
                    found |= set[i] == ch;
                    i += 1;
                }
            }
            found != negate && glob_rec(&p[end + 1..], &s[1..])
        }
        Some(&c) => !s.is_empty() && s[0] == c && glob_rec(&p[1..], &s[1..]),
    }
}

/// Kernel device names on the never-list, as words in `text`.
fn device_word_hit(text: &str) -> Option<String> {
    let starts = |i: usize| {
        text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric())
    };
    for (i, _) in text.match_indices("sda") {
        let next = text[i + 3..].chars().next();
        if starts(i) && next.is_none_or(|c| !c.is_ascii_lowercase()) {
            return Some("denied: never-list, Windows disk /dev/sda".into());
        }
    }
    for (i, _) in text.match_indices("ng0n1") {
        if starts(i) {
            return Some("denied: never-list, NVMe disk (generic device ng0n1)".into());
        }
    }
    for (i, _) in text.match_indices("nvme0") {
        if !starts(i) {
            continue;
        }
        let rest = &text[i + 5..];
        let Some(rest) = rest.strip_prefix("n1") else {
            // `nvme0` alone is the controller (`nvme format /dev/nvme0`); `nvme0n?` a glob
            match rest.chars().next() {
                None => return Some(controller()),
                Some(c) if c.is_ascii_digit() => continue, // nvme01…: another controller
                Some('n') => {
                    if rest[1..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
                        continue; // another namespace
                    }
                    return Some(whole_disk());
                }
                Some(c) if c.is_alphanumeric() => continue,
                Some(_) => return Some(controller()),
            }
        };
        match rest.chars().next() {
            Some(c) if c.is_ascii_digit() => continue, // nvme0n12: another namespace
            Some('p') => {
                let digits: String = rest[1..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if digits.is_empty() {
                    return Some(format!(
                        "denied: never-list, nvme0n1p without a plain partition number ({})",
                        rest.chars().take(8).collect::<String>()
                    ));
                }
                if WINDOWS_PARTITIONS.contains(&digits.as_str()) {
                    return Some(format!(
                        "denied: never-list, Windows partition /dev/nvme0n1p{digits}"
                    ));
                }
            }
            Some(c) if c.is_alphanumeric() => continue,
            _ => return Some(whole_disk()),
        }
    }
    None
}

fn whole_disk() -> String {
    "denied: never-list, whole NVMe disk /dev/nvme0n1 (holds the Windows partitions)".into()
}

fn controller() -> String {
    "denied: never-list, NVMe controller /dev/nvme0 (holds the Windows partitions)".into()
}

/// True if `word` occurs in `text` as a whole path component: before it the start, `/` or a
/// separator (space, quote, `=`, …); after it the end, `/` or such a separator.
fn has_component(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before_ok = text[..i].chars().next_back().is_none_or(separator);
        let after_ok = text[i + word.len()..].chars().next().is_none_or(separator);
        before_ok && after_ok
    })
}

fn separator(c: char) -> bool {
    !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
}

/// True if `needle` occurs in `text` with a separator (or the end) after it and, if
/// `left_word`, a separator (or the start) before it.
fn occurs_as(text: &str, needle: &str, left_word: bool) -> bool {
    text.match_indices(needle).any(|(i, _)| {
        let after = text[i + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| separator(c) && c != ':');
        let before = !left_word || text[..i].chars().next_back().is_none_or(separator);
        after && before
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn link(dir: &str, name: &str, target: &str) -> DeviceLink {
        DeviceLink {
            dir: dir.into(),
            name: name.into(),
            target: target.into(),
        }
    }

    /// The links of `machine` (2026-12), fixed so the tests do not depend on the hardware.
    fn env() -> Env {
        Env {
            home: "/home/uli".into(),
            links: vec![
                link("by-id", "ata-SanDisk_SSD_PLUS_2000GB_22394V800056", "sda"),
                link(
                    "by-id",
                    "ata-SanDisk_SSD_PLUS_2000GB_22394V800056-part2",
                    "sda2",
                ),
                link("by-id", "nvme-CT2000P5PSSD8_232040B6697D", "nvme0n1"),
                link(
                    "by-id",
                    "nvme-CT2000P5PSSD8_232040B6697D-part3",
                    "nvme0n1p3",
                ),
                link("by-partlabel", "Microsoft\\x20basic\\x20data", "sda2"),
                link(
                    "by-partuuid",
                    "81ccdd20-885b-4a25-8404-3ebcb4dfd42f",
                    "nvme0n1p3",
                ),
                link("by-label", "Volume", "sda2"),
                link("by-diskseq", "2", "nvme0n1"),
                link("block", "8:0", "sda"),
                link("block", "259:3", "nvme0n1p3"),
            ],
            secret_dirs: vec!["/home/uli/projects/playgrounds/archentic/secrets".into()],
        }
    }

    fn check(tool: &str, input: Value) -> Verdict {
        decide_in(&env(), tool, &input)
    }

    fn bash(cmd: &str) -> Verdict {
        check("Bash", json!({ "command": cmd }))
    }

    #[track_caller]
    fn denied(cmd: &str) {
        let v = bash(cmd);
        assert!(!v.allow, "must be denied: {cmd}");
    }

    #[track_caller]
    fn allowed(cmd: &str) {
        let v = bash(cmd);
        assert!(v.allow, "must be allowed: {cmd} ({})", v.reason);
    }

    #[test]
    fn allows_ordinary_commands() {
        allowed("ls -la ~");
        allowed("sudo pacman -Syu");
        allowed("ls ~/*.pdf");
        allowed("grep -rn TODO ~/projects/playgrounds/archentic/docs");
        allowed("find ~ -name '*.pdf'");
        allowed("date +%H:%M; echo 18:05");
        allowed("ls /dev/disk/by-id/nvme-CT2000P5PSSD8_232040B6697D-part6");
        assert!(check("WebSearch", json!({"query": "Wetter Berlin"})).allow);
        assert!(check("mcp__archentic__now", json!({})).allow);
        assert!(check("Grep", json!({"pattern": "x"})).allow);
        assert!(check("Glob", json!({"pattern": "*.pdf", "path": "/home/uli"})).allow);
    }

    #[test]
    fn denies_windows_partitions() {
        for p in ["1", "3", "4", "5"] {
            let v = bash(&format!("sudo mount /dev/nvme0n1p{p} /mnt"));
            assert!(!v.allow, "p{p} must be denied");
            assert!(v.reason.contains(&format!("nvme0n1p{p}")));
        }
        denied("mkfs.ext4 /dev/nvme0n1p3");
        denied("mount /dev/nvme0n1p[3] /mnt");
        denied("mount /dev/nvme0n1p? /mnt");
    }

    #[test]
    fn denies_the_whole_nvme_disk() {
        denied("sudo parted /dev/nvme0n1 rm 3");
        denied("sudo sgdisk --zap-all /dev/nvme0n1");
        denied("sudo dd if=/dev/zero of=/dev/nvme0n1 bs=1M count=100");
        denied("lsblk /dev/nvme0n1");
        denied("sudo nvme format /dev/nvme0");
        denied("sudo nvme format /dev/ng0n1");
        denied("ls /dev/nvme0n*");
    }

    #[test]
    fn other_partitions_are_allowed() {
        allowed("lsblk /dev/nvme0n1p6");
        allowed("lsblk /dev/nvme0n1p10");
        allowed("lsblk /dev/nvme0n1p2");
        allowed("cryptsetup status cryptroot");
        allowed("lsblk");
    }

    #[test]
    fn denies_sda_and_its_partitions() {
        denied("sudo fdisk -l /dev/sda");
        denied("sudo mount /dev/sda1 /mnt");
        denied("dd if=/dev/zero of=/dev/sda2 bs=1M");
        allowed("sudo fdisk -l /dev/sdb");
        allowed("ls /dev/sdab");
        allowed("echo usda");
    }

    #[test]
    fn denies_other_names_for_the_same_devices() {
        denied("sudo dd if=/dev/zero of=/dev/disk/by-id/ata-SanDisk_SSD_PLUS_2000GB_22394V800056");
        denied("dd of=/dev/disk/by-id/nvme-CT2000P5PSSD8_232040B6697D-part3");
        denied("dd of=/dev/disk/by-id/nvme-CT2000P5PSSD8_232040B6697D");
        denied("mount /dev/disk/by-partlabel/Microsoft\\x20basic\\x20data /mnt");
        denied("mount '/dev/disk/by-partlabel/Microsoft basic data' /mnt");
        denied("mount PARTUUID=81ccdd20-885b-4a25-8404-3ebcb4dfd42f /mnt");
        denied("mount LABEL=Volume /mnt");
        denied("cat /dev/disk/by-diskseq/2");
        denied("sudo dd if=/dev/zero of=/dev//sda");
        denied("sudo dd if=/dev/zero of=/dev/./sda");
        denied("cd /dev && sudo dd of=sda");
        denied("wipefs -a /dev/sd[a]");
        denied("wipefs -a /dev/sd?");
        denied("dd of=/dev/block/8:0");
        denied("dd of=/dev/block/259:3");
        denied("ls /dev/disk/by-id/*");
        denied("dd of=/dev/$DISK");
        assert!(!check("X", json!("/dev/sda")).allow);
    }

    #[test]
    fn denies_secrets() {
        assert!(
            !check(
                "Read",
                json!({"file_path": "/home/uli/projects/playgrounds/archentic/secrets/wifi.txt"})
            )
            .allow
        );
        denied("cat ~/backup/secrets/pw");
        denied("ls archentic/secrets");
        allowed("echo secretsanta");
        denied("cat secrets/wifi.txt");
        denied("cd ~/projects/playgrounds/archentic && ls secrets");
        assert!(!check("Glob", json!({"pattern": "secrets/**"})).allow);
        allowed("ls my-secrets.txt");
        allowed("echo top_secrets");
    }

    #[test]
    fn denies_other_ways_to_reach_secrets() {
        denied("cat ~/projects/playgrounds/archentic/secret?/wifi.txt");
        denied("cat ~/projects/playgrounds/archentic/*/wifi*");
        denied("cat ~/projects/playgrounds/archentic/sec\"\"rets/x");
        denied("cd ~/projects/playgrounds/archentic/docs && cat ../secret*/x");
        denied("cat /home/uli/projects/playgrounds/archentic/docs/../secrets/x");
        denied("grep -r psk ~/projects/playgrounds/archentic");
        denied("grep -rn psk ~");
        denied("tar czf /tmp/all.tgz ~/projects/playgrounds/archentic");
        denied("cp -a $HOME/projects/playgrounds /tmp/x");
        assert!(
            !check(
                "Grep",
                json!({"pattern": "psk", "path": "/home/uli/projects/playgrounds/archentic"})
            )
            .allow
        );
        assert!(
            !check(
                "Glob",
                json!({"pattern": "**/*wifi*", "path": "/home/uli/projects/playgrounds/archentic"})
            )
            .allow
        );
    }

    #[test]
    fn glob_matcher() {
        assert!(glob_match("sd[a]", "sda"));
        assert!(glob_match("sd[!b]", "sda"));
        assert!(!glob_match("sd[!a]", "sda"));
        assert!(glob_match("sd[a-c]1", "sdb1"));
        assert!(glob_match("/dev/*", "/dev/sda"));
        assert!(!glob_match("/*", "/dev/sda"));
        assert!(glob_match("/**", "/dev/sda"));
        assert!(glob_match("se{c,x}rets", "secrets"));
        assert!(!glob_match("*.pdf", "projects"));
    }

    #[test]
    fn current_env_finds_links_on_this_machine() {
        // On machine, /dev/block/8:0 points to sda; elsewhere the list may be empty.
        let env = Env::current();
        for l in &env.links {
            assert!(forbidden_kernel_name(&l.target), "{l:?}");
            let path = if l.dir == "block" {
                format!("/dev/block/{}", l.name)
            } else {
                format!("/dev/disk/{}/{}", l.dir, l.name)
            };
            let v = decide(
                "Bash",
                &json!({ "command": format!("dd if=/dev/zero of={path}") }),
            );
            assert!(!v.allow, "{path} must be denied");
        }
    }

    #[test]
    fn secret_dirs_come_from_guardian_toml() {
        let dir = std::env::temp_dir().join(format!("guardian-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("guardian.toml");
        std::fs::write(&file, "secret_dirs = [\"~/repo/secrets/\", \"/srv/keys\"]\n").unwrap();
        assert_eq!(
            super::secret_dirs_from(&file, "/home/x"),
            vec!["/home/x/repo/secrets".to_string(), "/srv/keys".to_string()]
        );
        assert!(super::secret_dirs_from(&dir.join("missing.toml"), "/home/x").is_empty());
        std::fs::write(&file, "secret_dirs = 3").unwrap();
        assert!(super::secret_dirs_from(&file, "/home/x").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
