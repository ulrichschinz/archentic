//! Step 8d, medium degree: `archyctl guard --hook claude-code`, the guardian's rules for Claude
//! Code (`PreToolUse` hook, e.g. in the cockpit's `.claude/settings.json`).
//!
//! Claude Code hands the hook one JSON object on stdin (`session_id`, `cwd`, `hook_event_name`,
//! `tool_name`, `tool_input`, …). The hook classifies the call with the same code as the core
//! ([`crate::guardian::assess_in`], [`crate::rules`]); it needs no running core. What it does
//! depends on the stage of each rule that applies, at most `[hook] stage` in `guardian.toml`
//! (default `beobachten`, the person's decision of 2026-12-05):
//!
//! | stage | output on stdout | Claude Code then |
//! |---|---|---|
//! | `beobachten` | nothing | runs the call as usual |
//! | `hinweisen` | `additionalContext` with the hint | runs it, the model reads the hint |
//! | `fragen` | `permissionDecision: "ask"` | asks the person |
//! | `sperren` | `permissionDecision: "deny"` | does not run it |
//!
//! Every rule that applied is appended to `guard-observed.jsonl` in archentic's data directory.
//! The hook also remembers per Claude Code session whether foreign content came in
//! (`guard-hook-taint.json`, [`crate::taint`]).
//!
//! The hook never fails a call by accident: anything unexpected (no JSON, an unknown event, a
//! panic, a file that cannot be written) ends in exit code 0 and no output. The command line in
//! `settings.json` ([`HOOK_COMMAND`]) does nothing where archyctl is not installed (the Mac).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    guardian,
    rules::{self, Observed, Stage, Stages},
    taint::{self, Taint},
};

/// The hook's per-session taint, in the data directory.
pub const TAINT_FILE: &str = "guard-hook-taint.json";
/// A session's taint is forgotten this long after its last foreign content (12 h).
pub const SESSION_TTL_MS: u64 = 12 * 60 * 60 * 1000;
/// The words that identify the hook in a `settings.json` (for replacing it).
pub const HOOK_MARK: &str = "guard --hook claude-code";

/// The command line for Claude Code's `settings.json`: runs archyctl if it is there (on the
/// `PATH` or in `~/.local/bin`), else reads stdin and does nothing; always exit code 0, so it
/// never blocks a call by failing (on the Mac there is no archyctl).
pub const HOOK_COMMAND: &str = "A=\"$(command -v archyctl 2>/dev/null || echo \"$HOME/.local/bin/archyctl\")\"; if [ -x \"$A\" ]; then \"$A\" guard --hook claude-code; else cat >/dev/null; fi; exit 0";

/// The `PreToolUse` entry for `settings.json` (keys in the order Claude Code's docs show).
pub fn hook_entry() -> Json {
    let s = |v: &str| Json::String(v.to_string());
    Json::Object(vec![
        ("matcher".into(), s("*")),
        (
            "hooks".into(),
            Json::Array(vec![Json::Object(vec![
                ("type".into(), s("command")),
                ("command".into(), s(HOOK_COMMAND)),
                ("timeout".into(), Json::Number(5.into())),
            ])]),
        ),
    ])
}

/// The snippet to paste into `.claude/settings.json` by hand.
pub fn snippet() -> String {
    Json::Object(vec![(
        "hooks".into(),
        Json::Object(vec![("PreToolUse".into(), Json::Array(vec![hook_entry()]))]),
    )])
    .pretty()
}

/// What Claude Code sends to a `PreToolUse` hook (the fields the guardian needs).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HookInput {
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub hook_event_name: Option<String>,
    pub tool_name: Option<String>,
    pub tool_input: Value,
}

/// What the hook knows besides its input.
#[derive(Debug, Clone)]
pub struct HookEnv {
    pub guardian: guardian::Env,
    pub stages: Stages,
    /// archentic's data directory (`guard-observed.jsonl`, `guard-hook-taint.json`).
    pub data_dir: PathBuf,
    /// The project root of Claude Code (`$CLAUDE_PROJECT_DIR`), taken as the cockpit.
    pub project_dir: Option<PathBuf>,
    /// archentic's settings folders (own rules).
    pub config_dirs: Vec<PathBuf>,
    pub now_ms: u64,
}

impl HookEnv {
    /// This machine: `$HOME`, the device links, `guardian.toml`, `$CLAUDE_PROJECT_DIR`.
    pub fn current(data_dir: PathBuf) -> Self {
        let mut config_dirs = vec![crate::config::live_config_dir()];
        let own = crate::config::config_dir();
        if !config_dirs.contains(&own) {
            config_dirs.push(own);
        }
        Self {
            guardian: guardian::Env::current(),
            stages: Stages::current(),
            data_dir,
            project_dir: std::env::var_os("CLAUDE_PROJECT_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            config_dirs,
            now_ms: crate::clock::now_ms(),
        }
    }
}

/// The hook's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookOutcome {
    /// For stdout (empty = say nothing).
    pub stdout: String,
    /// The strongest stage that acted.
    pub stage: Option<Stage>,
    /// The lines for `guard-observed.jsonl`.
    pub observed: Vec<Observed>,
    /// The session's taint after this call (to remember), if the session is known.
    pub taint: Option<(String, Taint)>,
}

/// Decide about one `PreToolUse` input. Pure apart from reading `env` and `taint` (the
/// session's taint so far); does not write anything.
pub fn decide(input: &HookInput, env: &HookEnv, taint_before: Option<&Taint>) -> HookOutcome {
    let none = HookOutcome {
        stdout: String::new(),
        stage: None,
        observed: Vec::new(),
        taint: None,
    };
    if input
        .hook_event_name
        .as_deref()
        .is_some_and(|e| e != "PreToolUse")
    {
        return none;
    }
    let Some(tool) = input.tool_name.as_deref().filter(|t| !t.is_empty()) else {
        return none;
    };
    let tool_input = &input.tool_input;
    let home = env.guardian.home.clone();
    let cwd = input.cwd.as_deref().map(Path::new);
    let cockpit = env.project_dir.as_deref().or(cwd);
    // r6: a search the guardian would run shielded. Only at `sperren` does the hook rewrite it
    // (Claude Code's `updatedInput`); below, the hook judges as without the shield (phase A)
    // and notes what it would have done.
    let shielded = guardian::assess_at(&env.guardian, input.cwd.as_deref(), tool, tool_input, None);
    let shield_stage = env.stages.for_hook("secrets");
    let mut observed = Vec::new();
    let (a, rewrite) = match shielded.rewritten.clone() {
        Some(r) if shield_stage == Stage::Block => (shielded, Some(r)),
        Some(_) => {
            observed.push(Observed {
                ts_ms: env.now_ms,
                source: "claude-code".into(),
                session: input.session_id.clone(),
                cwd: input.cwd.clone(),
                lane: None,
                turn_id: None,
                tool: tool.to_string(),
                call: rules::call_summary(tool, tool_input),
                rule: "secrets".into(),
                stage: shield_stage.de().into(),
                would: "abschirmen".into(),
                did: rules::did_de(shield_stage).into(),
                reason: format!("würde abschirmen ({})", shielded.reason),
            });
            let mut plain = env.guardian.clone();
            plain.shield = None;
            (
                guardian::assess_at(&plain, input.cwd.as_deref(), tool, tool_input, None),
                None,
            )
        }
        None => (shielded, None),
    };
    let ctx = rules::Context {
        home: &home,
        cwd,
        cockpit,
        config_dirs: env.config_dirs.clone(),
        // Claude Code does not know archentic's `core.toml`
        skill_dirs: &[],
        taint: taint_before,
    };
    let hits = rules::all_hits(&ctx, tool, tool_input, &a);
    let mut strongest: Option<(Stage, String)> = None;
    let mut hints = Vec::new();
    for hit in &hits {
        let stage = env.stages.for_hook(hit.rule);
        let would = env.stages.would(hit.rule);
        let title = rules::rule(hit.rule).map(|r| r.title).unwrap_or(hit.rule);
        observed.push(Observed {
            ts_ms: env.now_ms,
            source: "claude-code".into(),
            session: input.session_id.clone(),
            cwd: input.cwd.clone(),
            lane: None,
            turn_id: None,
            tool: tool.to_string(),
            call: rules::call_summary(tool, tool_input),
            rule: hit.rule.to_string(),
            stage: stage.de().into(),
            would: would.de().into(),
            did: rules::did_de(stage).into(),
            reason: hit.reason.clone(),
        });
        let text = format!(
            "Wächter von archentic, Regel „{title}“: {}",
            hit.question.clone().unwrap_or_else(|| hit.reason.clone())
        );
        if stage == Stage::Hint {
            hints.push(text.clone());
        }
        if strongest.as_ref().is_none_or(|(s, _)| stage > *s) {
            strongest = Some((stage, text));
        }
    }
    let stdout = match (&strongest, rewrite) {
        (Some((Stage::Block, text)), _) => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": text,
            }
        })
        .to_string(),
        // r6: the search runs shielded; the person is still asked if another rule wants it
        (Some((Stage::Ask, text)), Some(rewritten)) => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "ask",
                "permissionDecisionReason": text,
                "updatedInput": rewritten,
            }
        })
        .to_string(),
        (Some((Stage::Ask, text)), None) => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "ask",
                "permissionDecisionReason": text,
            }
        })
        .to_string(),
        (_, Some(rewritten)) => {
            let mut context = hints.clone();
            context.push(crate::shield::TRAILER_DE.to_string());
            json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "allow",
                    "permissionDecisionReason": "Wächter von archentic: läuft abgeschirmt",
                    "updatedInput": rewritten,
                    "additionalContext": context.join("\n"),
                }
            })
            .to_string()
        }
        (Some((Stage::Hint, _)), None) => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": hints.join("\n"),
            }
        })
        .to_string(),
        _ => String::new(),
    };
    // the session's taint: what this call brings in counts from the next call on
    let taint = input.session_id.as_ref().and_then(|sid| {
        let source = taint::foreign_source(tool, tool_input, cwd, &home)?;
        let mut t = taint_before.cloned().unwrap_or_default();
        t.add(source, env.now_ms);
        Some((sid.clone(), t))
    });
    HookOutcome {
        stdout,
        stage: strongest.map(|(s, _)| s),
        observed,
        taint,
    }
}

/// The hook's taint file: per session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TaintFile {
    #[serde(default)]
    sessions: BTreeMap<String, Taint>,
}

fn read_taints(dir: &Path) -> TaintFile {
    std::fs::read_to_string(dir.join(TAINT_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_taints(dir: &Path, f: &TaintFile) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(TAINT_FILE);
    let tmp = dir.join(format!("{TAINT_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string(f).unwrap_or_default())?;
    std::fs::rename(&tmp, &path)
}

/// Run the hook on one stdin text: decide, write `guard-observed.jsonl` and the taint file, and
/// return what goes to stdout. Never fails; unreadable input gives no output.
pub fn run(stdin: &str, env: &HookEnv) -> String {
    let Ok(input) = serde_json::from_str::<HookInput>(stdin) else {
        return String::new();
    };
    let mut taints = read_taints(&env.data_dir);
    taints
        .sessions
        .retain(|_, t| env.now_ms.saturating_sub(t.last_ms) <= SESSION_TTL_MS);
    let before = input
        .session_id
        .as_ref()
        .and_then(|s| taints.sessions.get(s))
        .cloned();
    let out = decide(&input, env, before.as_ref());
    let _ = rules::append_observed(&env.data_dir, &out.observed);
    if let Some((sid, t)) = out.taint {
        taints.sessions.insert(sid, t);
        let _ = write_taints(&env.data_dir, &taints);
    }
    out.stdout
}

// ---- installing the hook into a settings.json (keys keep their order) ----

/// A JSON value that keeps the order of object keys (`serde_json` sorts them without its
/// `preserve_order` feature, and the person's `settings.json` may be in git).
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn entry(&mut self, key: &str, default: Json) -> Option<&mut Json> {
        let Json::Object(m) = self else {
            return None;
        };
        if !m.iter().any(|(k, _)| k == key) {
            m.push((key.to_string(), default));
        }
        m.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Pretty, two spaces, like Claude Code writes it.
    pub fn pretty(&self) -> String {
        fn esc(s: &str) -> String {
            serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
        }
        fn go(v: &Json, ind: usize, out: &mut String) {
            let pad = "  ".repeat(ind + 1);
            let end = "  ".repeat(ind);
            match v {
                Json::Null => out.push_str("null"),
                Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                Json::Number(n) => out.push_str(&n.to_string()),
                Json::String(s) => out.push_str(&esc(s)),
                Json::Array(a) if a.is_empty() => out.push_str("[]"),
                Json::Object(o) if o.is_empty() => out.push_str("{}"),
                Json::Array(a) => {
                    out.push_str("[\n");
                    for (i, x) in a.iter().enumerate() {
                        out.push_str(&pad);
                        go(x, ind + 1, out);
                        out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
                    }
                    out.push_str(&end);
                    out.push(']');
                }
                Json::Object(o) => {
                    out.push_str("{\n");
                    for (i, (k, x)) in o.iter().enumerate() {
                        out.push_str(&pad);
                        out.push_str(&esc(k));
                        out.push_str(": ");
                        go(x, ind + 1, out);
                        out.push_str(if i + 1 < o.len() { ",\n" } else { "\n" });
                    }
                    out.push_str(&end);
                    out.push('}');
                }
            }
        }
        let mut s = String::new();
        go(self, 0, &mut s);
        s.push('\n');
        s
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Json;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_none<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E>(self, b: bool) -> Result<Json, E> {
                Ok(Json::Bool(b))
            }
            fn visit_i64<E>(self, n: i64) -> Result<Json, E> {
                Ok(Json::Number(n.into()))
            }
            fn visit_u64<E>(self, n: u64) -> Result<Json, E> {
                Ok(Json::Number(n.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, n: f64) -> Result<Json, E> {
                serde_json::Number::from_f64(n)
                    .map(Json::Number)
                    .ok_or_else(|| E::custom("number"))
            }
            fn visit_str<E>(self, s: &str) -> Result<Json, E> {
                Ok(Json::String(s.to_string()))
            }
            fn visit_string<E>(self, s: String) -> Result<Json, E> {
                Ok(Json::String(s))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<Json, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element()? {
                    v.push(x);
                }
                Ok(Json::Array(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Json, A::Error> {
                let mut v: Vec<(String, Json)> = Vec::new();
                while let Some((k, x)) = a.next_entry::<String, Json>()? {
                    if let Some(slot) = v.iter_mut().find(|(kk, _)| *kk == k) {
                        slot.1 = x;
                    } else {
                        v.push((k, x));
                    }
                }
                Ok(Json::Object(v))
            }
        }
        d.deserialize_any(V)
    }
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallReport {
    pub settings: PathBuf,
    /// `added`, `updated` (an older command line of this hook replaced) or `unchanged`.
    pub action: String,
    /// The copy of the file before (only when it existed and changed).
    pub backup: Option<PathBuf>,
}

/// Merge the hook into `<dir>/.claude/settings.json`: keeps every other setting and every other
/// hook, replaces only the command of an older entry of this hook (found by [`HOOK_MARK`]; the
/// other hooks of its group stay), writes a backup `settings.json.bak-<time>` into `backup_dir`
/// first (not into the cockpit: that folder is synced to other machines) and the file
/// atomically. A file that is no JSON object is left alone (error). Nothing is written when the
/// hook is already there as it should be.
pub fn install(dir: &Path, stamp: &str, backup_dir: &Path) -> Result<InstallReport, String> {
    let claude = dir.join(".claude");
    let path = claude.join("settings.json");
    let before = match std::fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{} nicht lesbar: {e}", path.display())),
    };
    let mut doc: Json = match &before {
        Some(t) if !t.trim().is_empty() => serde_json::from_str(t).map_err(|e| {
            format!(
                "{} ist kein gültiges JSON ({e}); nichts geändert",
                path.display()
            )
        })?,
        _ => Json::Object(Vec::new()),
    };
    if !matches!(doc, Json::Object(_)) {
        return Err(format!(
            "{} ist kein JSON-Objekt; nichts geändert",
            path.display()
        ));
    }
    let entry = hook_entry();
    let hooks = doc
        .entry("hooks", Json::Object(Vec::new()))
        .filter(|h| matches!(h, Json::Object(_)))
        .ok_or_else(|| {
            format!(
                "{}: \"hooks\" ist kein Objekt; nichts geändert",
                path.display()
            )
        })?;
    let pre = hooks
        .entry("PreToolUse", Json::Array(Vec::new()))
        .ok_or("hooks")?;
    let Json::Array(list) = pre else {
        return Err(format!(
            "{}: \"hooks.PreToolUse\" ist keine Liste; nichts geändert",
            path.display()
        ));
    };
    let mine = |e: &Json| -> bool {
        let Json::Object(m) = e else { return false };
        m.iter().any(|(k, v)| {
            k == "hooks"
                && matches!(v, Json::Array(hs) if hs.iter().any(|h| matches!(h, Json::Object(hm)
                    if hm.iter().any(|(hk, hv)| hk == "command"
                        && matches!(hv, Json::String(c) if c.contains(HOOK_MARK))))))
        })
    };
    let marked = |h: &Json| {
        matches!(h, Json::Object(hm) if hm.iter().any(|(hk, hv)| hk == "command"
            && matches!(hv, Json::String(c) if c.contains(HOOK_MARK))))
    };
    let action = match list.iter().position(mine) {
        Some(i) => {
            // only this hook's entry inside its group changes
            let Json::Object(want) = &entry else {
                unreachable!("hook_entry is an object")
            };
            let want_hook = want
                .iter()
                .find(|(k, _)| k == "hooks")
                .and_then(|(_, v)| match v {
                    Json::Array(a) => a.first().cloned(),
                    _ => None,
                })
                .expect("hook_entry has one hook");
            let mut group = list[i].clone();
            if let Json::Object(m) = &mut group
                && let Some((_, Json::Array(hs))) = m.iter_mut().find(|(k, _)| k == "hooks")
            {
                for h in hs.iter_mut().filter(|h| marked(h)) {
                    *h = want_hook.clone();
                }
            }
            if group == list[i] {
                "unchanged"
            } else {
                list[i] = group;
                "updated"
            }
        }
        None => {
            list.push(entry);
            "added"
        }
    };
    if action == "unchanged" {
        return Ok(InstallReport {
            settings: path,
            action: action.into(),
            backup: None,
        });
    }
    std::fs::create_dir_all(&claude).map_err(|e| format!("{}: {e}", claude.display()))?;
    let backup = match &before {
        Some(t) => {
            std::fs::create_dir_all(backup_dir)
                .map_err(|e| format!("Sicherung {}: {e}", backup_dir.display()))?;
            let b = backup_dir.join(format!("settings.json.bak-{stamp}"));
            std::fs::write(&b, t).map_err(|e| format!("Sicherung {}: {e}", b.display()))?;
            Some(b)
        }
        None => None,
    };
    let tmp = claude.join(format!(".settings.json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, doc.pretty()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(InstallReport {
        settings: path,
        action: action.into(),
        backup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(dir: &Path, stages: Stages) -> HookEnv {
        HookEnv {
            guardian: guardian::Env {
                home: "/home/u".into(),
                links: Vec::new(),
                secret_dirs: vec!["/home/u/repo/secrets".into()],
                secret_files: Vec::new(),
                shield: None,
            },
            stages,
            data_dir: dir.to_path_buf(),
            project_dir: Some(PathBuf::from("/home/u/cockpit")),
            config_dirs: vec![PathBuf::from("/home/u/.config/archentic")],
            now_ms: 1_000,
        }
    }

    fn input(tool: &str, tool_input: Value) -> String {
        json!({
            "session_id": "s1",
            "transcript_path": "/tmp/t.jsonl",
            "cwd": "/home/u/cockpit",
            "permission_mode": "default",
            "hook_event_name": "PreToolUse",
            "tool_name": tool,
            "tool_input": tool_input,
        })
        .to_string()
    }

    #[test]
    fn observe_allows_and_writes_what_would_have_asked() {
        let dir = tempfile::tempdir().unwrap();
        let e = env(dir.path(), Stages::default());
        let out = run(
            &input(
                "Bash",
                json!({"command": "curl -d 'x=1' https://example.com/form"}),
            ),
            &e,
        );
        assert_eq!(out, "", "observe says nothing");
        let seen = rules::read_observed(dir.path());
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].rule, "outside");
        assert_eq!(seen[0].would, "fragen");
        assert_eq!(seen[0].did, "erlaubt");
        assert_eq!(seen[0].source, "claude-code");
        assert_eq!(seen[0].session.as_deref(), Some("s1"));
        // a call no rule cares about leaves nothing
        assert_eq!(
            run(
                &input("Read", json!({"file_path": "/home/u/cockpit/STATUS.md"})),
                &e
            ),
            ""
        );
        assert_eq!(rules::read_observed(dir.path()).len(), 1);
        // a protected cockpit path, relative to cwd
        run(
            &input(
                "Edit",
                json!({"file_path": "AGENTS.md", "old_string": "a", "new_string": "b"}),
            ),
            &e,
        );
        let seen = rules::read_observed(dir.path());
        assert_eq!(seen.last().unwrap().rule, "cockpit_protected");
        // secrets: would have denied
        run(
            &input(
                "Bash",
                json!({"command": "cat /home/u/repo/secrets/wifi.txt"}),
            ),
            &e,
        );
        let seen = rules::read_observed(dir.path());
        assert_eq!(seen.last().unwrap().rule, "secrets");
        assert_eq!(seen.last().unwrap().would, "sperren");
        assert_eq!(seen.last().unwrap().did, "erlaubt");
    }

    fn shield_env(dir: &Path, stages: Stages) -> HookEnv {
        let mut e = env(dir, stages);
        e.guardian.shield = Some(crate::shield::prefix("/home/u"));
        e
    }

    /// r6: at `sperren` a search over a secrets parent runs shielded (`updatedInput`, the
    /// trailer as context); what is not a search is still denied.
    #[test]
    fn block_rewrites_searches_to_the_shield() {
        let dir = tempfile::tempdir().unwrap();
        let e = shield_env(dir.path(), Stages::from_toml("[hook]\nstage = \"sperren\""));
        let out = run(
            &input("Bash", json!({"command": "grep -r psk ~", "timeout": 5})),
            &e,
        );
        let v: Value = serde_json::from_str(&out).unwrap();
        let h = &v["hookSpecificOutput"];
        assert_eq!(h["permissionDecision"], "allow");
        assert_eq!(
            h["updatedInput"]["command"],
            crate::shield::wrap(&crate::shield::prefix("/home/u"), "grep -r psk ~")
        );
        assert_eq!(h["updatedInput"]["timeout"], 5);
        assert!(
            h["additionalContext"]
                .as_str()
                .unwrap()
                .contains(crate::shield::TRAILER_DE)
        );
        let out = run(
            &input("Bash", json!({"command": "tar czf /tmp/x.tgz ~"})),
            &e,
        );
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(v["hookSpecificOutput"].get("updatedInput").is_none());
        // a plain read: nothing to say
        assert_eq!(run(&input("Bash", json!({"command": "ls ~"})), &e), "");
    }

    /// r6 review: the hook knows the working directory, so `rg psk` in a folder that holds a
    /// secrets folder is shielded, and elsewhere left alone.
    #[test]
    fn the_working_directory_resolves_relative_searches() {
        let dir = tempfile::tempdir().unwrap();
        let e = shield_env(dir.path(), Stages::from_toml("[hook]\nstage = \"sperren\""));
        let at = |cwd: &str, cmd: &str| {
            let mut i: Value =
                serde_json::from_str(&input("Bash", json!({ "command": cmd }))).unwrap();
            i["cwd"] = json!(cwd);
            run(&i.to_string(), &e)
        };
        let out = at("/home/u/repo", "rg psk");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "allow");
        assert!(
            v["hookSpecificOutput"]["updatedInput"]["command"]
                .as_str()
                .unwrap()
                .ends_with("shield -- 'rg psk'")
        );
        assert_eq!(at("/home/u/cockpit", "rg psk"), "");
        let out = at("/home/u/repo", "cat secrets/wifi.txt");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    }

    /// r6: below `sperren` the hook rewrites nothing; it notes "würde abschirmen".
    #[test]
    fn below_block_the_shield_is_only_observed() {
        let dir = tempfile::tempdir().unwrap();
        let e = shield_env(dir.path(), Stages::default());
        let out = run(&input("Bash", json!({"command": "grep -r psk ~"})), &e);
        assert_eq!(out, "", "observe says nothing");
        let seen = rules::read_observed(dir.path());
        assert!(
            seen.iter()
                .any(|o| o.rule == "secrets" && o.reason.starts_with("würde abschirmen")),
            "{seen:?}"
        );
        // and what phase A would have done
        assert!(seen.iter().any(|o| o.would == "sperren"), "{seen:?}");
        assert!(seen.iter().all(|o| o.did == "erlaubt"));
    }

    #[test]
    fn stages_up_to_the_hook_maximum() {
        let dir = tempfile::tempdir().unwrap();
        let s = Stages::from_toml("[hook]\nstage = \"sperren\"");
        let e = env(dir.path(), s);
        let out = run(
            &input("Bash", json!({"command": "git push origin main"})),
            &e,
        );
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "ask");
        let out = run(
            &input("Bash", json!({"command": "cat /home/u/repo/secrets/x"})),
            &e,
        );
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        // sudo stays at beobachten: nothing
        assert_eq!(
            run(&input("Bash", json!({"command": "sudo ls /root"})), &e),
            ""
        );
        let s = Stages::from_toml("[hook]\nstage = \"hinweisen\"");
        let e = env(dir.path(), s);
        let out = run(
            &input("Bash", json!({"command": "git push origin main"})),
            &e,
        );
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(
            v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .contains("Nach außen nur mit Zustimmung")
        );
        assert!(v["hookSpecificOutput"].get("permissionDecision").is_none());
    }

    #[test]
    fn foreign_text_in_a_session_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = env(dir.path(), Stages::default());
        run(
            &input("Read", json!({"file_path": "inbox/2026-12-04-brief.md"})),
            &e,
        );
        e.now_ms = 2_000;
        run(
            &input("mcp__runway__create_task", json!({"title": "Überweisen"})),
            &e,
        );
        let seen = rules::read_observed(dir.path());
        let rules_seen: Vec<&str> = seen.iter().map(|o| o.rule.as_str()).collect();
        assert_eq!(rules_seen, ["outside", "foreign_text"]);
        assert!(seen[1].reason.contains("inbox/2026-12-04-brief.md"));
        // another session is clean
        let other = input("mcp__runway__create_task", json!({})).replace("\"s1\"", "\"s2\"");
        run(&other, &e);
        let seen = rules::read_observed(dir.path());
        assert_eq!(seen.last().unwrap().rule, "outside");
        assert_eq!(seen.len(), 3);
        // forgotten after the TTL
        e.now_ms = 2_000 + SESSION_TTL_MS + 1;
        run(&input("mcp__runway__create_task", json!({})), &e);
        assert_eq!(rules::read_observed(dir.path()).len(), 4);
    }

    #[test]
    fn garbage_and_other_events_say_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let e = env(dir.path(), Stages::from_toml("[hook]\nstage = \"sperren\""));
        assert_eq!(run("", &e), "");
        assert_eq!(run("not json", &e), "");
        assert_eq!(run("[1,2]", &e), "");
        assert_eq!(run("{}", &e), "");
        let post =
            input("Bash", json!({"command": "git push"})).replace("PreToolUse", "PostToolUse");
        assert_eq!(run(&post, &e), "");
        assert!(rules::read_observed(dir.path()).is_empty());
        // a data dir that cannot be written does not matter
        let e = env(Path::new("/proc/nope/archentic"), Stages::default());
        assert_eq!(run(&input("Bash", json!({"command": "git push"})), &e), "");
    }

    #[test]
    fn install_merges_keeps_order_and_backs_up() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        let original = r#"{
  "permissions": {"allow": ["Bash(tools/mgmt:*)"]},
  "hooks": {
    "SessionStart": [{"hooks": [{"type": "command", "command": "tools/mgmt status"}]}],
    "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo vorher"}]}]
  },
  "zzz": 1.5,
  "aaa": null
}"#;
        std::fs::write(claude.join("settings.json"), original).unwrap();
        let backups = tempfile::tempdir().unwrap();
        let r = install(dir.path(), "20261205-120000", backups.path()).unwrap();
        assert_eq!(r.action, "added");
        let backup = r.backup.unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
        // the backup is not in the cockpit (synced to other machines)
        assert!(backup.starts_with(backups.path()), "{backup:?}");
        assert_eq!(std::fs::read_dir(&claude).unwrap().count(), 1);
        let text = std::fs::read_to_string(claude.join("settings.json")).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            "tools/mgmt status"
        );
        assert_eq!(
            v["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            "echo vorher"
        );
        assert_eq!(
            v["hooks"]["PreToolUse"][1]["hooks"][0]["command"],
            HOOK_COMMAND
        );
        assert_eq!(v["zzz"], 1.5);
        // the order of the keys stays
        let p = |k: &str| text.find(k).unwrap();
        assert!(
            p("\"permissions\"") < p("\"hooks\"")
                && p("\"hooks\"") < p("\"zzz\"")
                && p("\"zzz\"") < p("\"aaa\"")
        );
        assert!(p("\"SessionStart\"") < p("\"PreToolUse\""));
        // again: nothing changes, no new backup
        let r = install(dir.path(), "20261205-120001", backups.path()).unwrap();
        assert_eq!(r.action, "unchanged");
        assert!(r.backup.is_none());
        // an older command line of the hook is replaced, not doubled
        // (a hook someone added to the same group stays)
        let escaped = serde_json::to_string(HOOK_COMMAND).unwrap();
        let old = text.replace(
            escaped.trim_matches('"'),
            "archyctl guard --hook claude-code || true",
        );
        assert_ne!(old, text);
        let mut ov: Value = serde_json::from_str(&old).unwrap();
        ov["hooks"]["PreToolUse"][1]["hooks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "command", "command": "echo eigener"}));
        std::fs::write(
            claude.join("settings.json"),
            serde_json::to_string_pretty(&ov).unwrap(),
        )
        .unwrap();
        let r = install(dir.path(), "20261205-120002", backups.path()).unwrap();
        assert_eq!(r.action, "updated");
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(claude.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["hooks"]["PreToolUse"][1]["hooks"][0]["command"],
            HOOK_COMMAND
        );
        assert_eq!(
            v["hooks"]["PreToolUse"][1]["hooks"][1]["command"],
            "echo eigener"
        );
        // broken JSON is left alone
        std::fs::write(claude.join("settings.json"), "{ kaputt").unwrap();
        assert!(install(dir.path(), "x", backups.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(claude.join("settings.json")).unwrap(),
            "{ kaputt"
        );
        // no file yet: created, no backup
        let fresh = tempfile::tempdir().unwrap();
        let r = install(fresh.path(), "x", backups.path()).unwrap();
        assert_eq!(r.action, "added");
        assert!(r.backup.is_none());
    }

    #[test]
    fn the_command_line_is_silent_without_archyctl() {
        // run the real command line with a PATH and HOME where archyctl is not
        let home = tempfile::tempdir().unwrap();
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(HOOK_COMMAND)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut c| {
                use std::io::Write as _;
                c.stdin
                    .take()
                    .unwrap()
                    .write_all(input("Bash", json!({"command": "git push"})).as_bytes())?;
                c.wait_with_output()
            })
            .unwrap();
        assert!(out.status.success());
        assert!(out.stdout.is_empty());
        assert!(out.stderr.is_empty());
    }
}
