//! `archyctl guard` (step 8d): the guardian's rules outside the core.
//!
//! - `archyctl guard --hook claude-code`: Claude Code's `PreToolUse` hook
//!   ([`archentic_core::guard_hook`]). Runs before anything else in `main` (no `[test]` line, no
//!   runtime), never fails: exit code 0, and output only when a rule asks, denies or hints.
//! - `archyctl guard [rules]`: the rules with their stages (from `guardian.toml`).
//! - `archyctl guard log`: what the rules observed (`guard-observed.jsonl`).
//! - `archyctl guard install-hook <cockpit>`: put the hook into `<cockpit>/.claude/settings.json`.
//! - `archyctl guard review`: the security review over `action-log.jsonl`.
//! - `archyctl guard device`: the nightly security look at the device
//!   ([`archentic_core::device_check`]); `--cards` lays the findings into the Mappe.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io::Read as _,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Result, bail};
use archentic_core::{
    device_check, guard_hook, guardian, review,
    rules::{self, Observed, RULES, Stages},
};

/// Is this command line the hook (`archyctl guard --hook <agent>`, also `--hook=<agent>`)?
/// Returns the agent.
pub fn hook_agent(args: &[String]) -> Option<String> {
    let rest = args.get(1..)?;
    let pos = rest.iter().position(|a| a == "guard")?;
    let after = &rest[pos + 1..];
    for (i, a) in after.iter().enumerate() {
        if a == "--hook" {
            return Some(after.get(i + 1).cloned().unwrap_or_default());
        }
        if let Some(v) = a.strip_prefix("--hook=") {
            return Some(v.to_string());
        }
    }
    None
}

/// Run the hook for `agent`: read stdin, decide, print. Never panics outward, never fails.
pub fn run_hook(agent: &str) -> ExitCode {
    let result = std::panic::catch_unwind(|| {
        // only Claude Code so far; anything else: say nothing
        if agent != "claude-code" {
            return String::new();
        }
        let mut stdin = String::new();
        let _ = std::io::stdin()
            .take(4 * 1024 * 1024)
            .read_to_string(&mut stdin);
        let env = guard_hook::HookEnv::current(crate::timings::data_dir());
        guard_hook::run(&stdin, &env)
    });
    if let Ok(out) = result
        && !out.is_empty()
    {
        println!("{out}");
    }
    ExitCode::SUCCESS
}

/// The stages in effect, with `guardian.toml`'s path.
fn stages() -> (Stages, PathBuf) {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    let path = guardian::rules_path(&home);
    (Stages::load(&path), path)
}

/// `archyctl guard [rules]`.
pub fn show_rules(json: bool) -> Result<ExitCode> {
    let (st, path) = stages();
    if json {
        let rules: Vec<serde_json::Value> = RULES
            .iter()
            .map(|r| {
                serde_json::json!({
                    "id": r.id,
                    "title": r.title,
                    "fixed": r.fixed,
                    "stage": st.of(r.id).de(),
                    "hook_stage": st.for_hook(r.id).de(),
                    "would": st.would(r.id).de(),
                    "default": r.default.de(),
                })
            })
            .collect();
        let v = serde_json::json!({
            "file": path,
            "hook_max": st.hook_max.de(),
            "rules": rules,
            "warnings": st.warnings,
        });
        println!("{v}");
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", rules_text(&st, &path));
    Ok(ExitCode::SUCCESS)
}

fn rules_text(st: &Stages, path: &Path) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "Regeln des Wächters (Stufen aus {}):\n", path.display());
    let _ = writeln!(s, "  {:<18} {:<11} {:<11}", "Regel", "Kern", "Hook");
    for r in RULES {
        let _ = writeln!(
            s,
            "  {:<18} {:<11} {:<11} {}{}",
            r.id,
            st.of(r.id).de(),
            st.for_hook(r.id).de(),
            r.title,
            if r.fixed { " (fest)" } else { "" }
        );
    }
    let _ = writeln!(
        s,
        "\nDer Hook für Claude Code tut höchstens „{}“ ([hook] stage).",
        st.hook_max.de()
    );
    for w in &st.warnings {
        let _ = writeln!(s, "Warnung: {w}");
    }
    s
}

/// `archyctl guard log`.
pub fn show_log(since: Option<String>, n: usize, json: bool) -> Result<ExitCode> {
    let dir = crate::timings::data_dir();
    let since_ms = match since.as_deref() {
        Some(s) => crate::limits::parse_since(s, chrono::Local::now())?.timestamp_millis() as u64,
        None => 0,
    };
    let entries: Vec<Observed> = rules::read_observed(&dir)
        .into_iter()
        .filter(|e| e.ts_ms >= since_ms)
        .collect();
    if json {
        let v = serde_json::json!({
            "file": dir.join(rules::OBSERVED_FILE),
            "entries": entries,
        });
        println!("{v}");
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", log_text(&entries, n, &dir));
    Ok(ExitCode::SUCCESS)
}

fn local_time(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn log_text(entries: &[Observed], n: usize, dir: &Path) -> String {
    let mut s = String::new();
    if entries.is_empty() {
        let _ = writeln!(
            s,
            "Nichts beobachtet ({}).",
            dir.join(rules::OBSERVED_FILE).display()
        );
        return s;
    }
    let mut per: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for e in entries {
        *per.entry((e.rule.clone(), e.source.clone(), e.would.clone()))
            .or_default() += 1;
    }
    let _ = writeln!(s, "Beobachtet ({} Einträge):\n", entries.len());
    for ((rule, source, would), count) in &per {
        let title = rules::rule(rule).map(|r| r.title).unwrap_or(rule);
        let _ = writeln!(
            s,
            "  {count:>4}×  {title} ({source}): {}",
            rules::Stage::parse(would)
                .map(|w| w.would_de())
                .unwrap_or("hätte gefragt")
        );
    }
    let shown = if n == 0 {
        entries.len()
    } else {
        n.min(entries.len())
    };
    let _ = writeln!(s, "\nDie letzten {shown}:");
    for e in &entries[entries.len() - shown..] {
        let would = rules::Stage::parse(&e.would)
            .map(|w| w.would_de())
            .unwrap_or("");
        let _ = writeln!(
            s,
            "  {}  {:<11} {:<17} {} — {} {}",
            local_time(e.ts_ms),
            e.source,
            e.rule,
            would,
            e.tool,
            crate::format::short(&e.call, 70)
        );
    }
    s
}

/// `archyctl guard install-hook <cockpit> [--print]`.
pub fn install_hook(dir: Option<PathBuf>, print: bool, json: bool) -> Result<ExitCode> {
    if print {
        println!("{}", guard_hook::snippet());
        return Ok(ExitCode::SUCCESS);
    }
    let Some(dir) = dir else {
        bail!("welches Cockpit? archyctl guard install-hook <ordner> (oder --print)");
    };
    if !dir.join("AGENTS.md").is_file() {
        bail!(
            "{} hat keine AGENTS.md: kein Cockpit, nichts geändert",
            dir.display()
        );
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    // the backup goes into the data folder, not into the cockpit (synced to other machines)
    let backups = crate::timings::data_dir().join("guard-hook-backups");
    let r = guard_hook::install(&dir, &stamp, &backups).map_err(anyhow::Error::msg)?;
    if json {
        println!("{}", serde_json::to_string(&r)?);
        return Ok(ExitCode::SUCCESS);
    }
    match r.action.as_str() {
        "unchanged" => println!("Der Hook steht schon in {}.", r.settings.display()),
        a => {
            println!(
                "Hook {} in {}.",
                if a == "added" {
                    "eingetragen"
                } else {
                    "erneuert"
                },
                r.settings.display()
            );
            if let Some(b) = &r.backup {
                println!("Sicherung der alten Datei: {}", b.display());
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `archyctl guard review`.
pub fn show_review(since: Option<String>, json: bool) -> Result<ExitCode> {
    let dir = crate::timings::data_dir();
    let since_ms = match since.as_deref() {
        Some(s) => crate::limits::parse_since(s, chrono::Local::now())?.timestamp_millis() as u64,
        None => 0,
    };
    let r = review::review_dir(&dir, since_ms).map_err(anyhow::Error::msg)?;
    if json {
        let cards: Vec<serde_json::Value> = r.candidates.iter().map(|c| c.card()).collect();
        let v = serde_json::json!({
            "data_dir": dir,
            "entries": r.entries,
            "observed": r.observed,
            "totals": r.totals,
            "candidates": r.candidates,
            "cards": cards,
        });
        println!("{v}");
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", review::text(&r));
    Ok(ExitCode::SUCCESS)
}

/// `archyctl guard review --cards`: the findings into the Mappe.
pub fn review_cards(since: Option<String>, min: usize, json: bool) -> Result<ExitCode> {
    let dir = crate::timings::data_dir();
    let since_ms = match since.as_deref() {
        Some(s) => crate::limits::parse_since(s, chrono::Local::now())?.timestamp_millis() as u64,
        None => 0,
    };
    let r = review::review_dir(&dir, since_ms).map_err(anyhow::Error::msg)?;
    let store = crate::mappe::store();
    let cards = review::lay_cards(&store, &r, min.max(1), chrono::Utc::now())
        .map_err(anyhow::Error::msg)?;
    if json {
        let ids: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
        println!("{}", serde_json::json!({ "cards": ids }));
    } else if cards.is_empty() {
        println!("Keine neuen Karten: jeder Fund ab {min} Mal hatte schon eine.");
    } else {
        println!("{} Karten in der Mappe:", cards.len());
        for c in &cards {
            println!("  {} — {}", c.id, c.title);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `archyctl guard device [--cards]`: the nightly security look. Exit code 0 whatever it finds.
pub fn device(cards: bool, json: bool) -> Result<ExitCode> {
    let config = crate::mappe::config().device_check;
    let enabled = config.enabled;
    let keys = device_check::KeyPlaces::from_guardian(&guardian::Env::current());
    let now = chrono::Utc::now();
    let env = device_check::Env {
        probe: &device_check::SystemProbe,
        keys,
        config,
        now,
    };
    let findings = device_check::check(&env);
    let laid = if cards {
        let store = crate::mappe::store();
        Some(device_check::lay_cards(&store, &findings, now).map_err(anyhow::Error::msg)?)
    } else {
        None
    };
    if json {
        let list: Vec<serde_json::Value> = findings
            .iter()
            .map(|f| {
                let mut v = serde_json::to_value(f).unwrap_or_default();
                v["source"] = f.source().into();
                v
            })
            .collect();
        let mut v = serde_json::json!({
            "enabled": enabled,
            "findings": list,
        });
        if let Some(laid) = &laid {
            v["cards"] = laid.iter().map(|c| c.id.clone()).collect::<Vec<_>>().into();
        }
        println!("{v}");
        return Ok(ExitCode::SUCCESS);
    }
    if !enabled {
        println!("Der Sicherheitsblick ist abgeschaltet ([device_check] enabled = false).");
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", device_check::text(&findings));
    if let Some(laid) = laid {
        if laid.is_empty() {
            if !findings.is_empty() {
                println!("\nKeine neuen Karten: jeder Fund hatte schon eine.");
            }
        } else {
            println!("\n{} Karten in der Mappe:", laid.len());
            for c in &laid {
                println!("  {} — {}", c.id, c.title);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The cockpit for `brain export --cockpit`: the given folder, else `$ARCHENTIC_COCKPIT_DIR`,
/// else `brain_dir`.
pub fn cockpit_dir(given: Option<PathBuf>) -> Option<PathBuf> {
    given
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("ARCHENTIC_COCKPIT_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            let brain = crate::brain::current();
            brain
                .cockpit_dir()
                .or(brain.brain_dir())
                .map(Path::to_path_buf)
        })
        .and_then(|p| archentic_core::config::expand_home(&p))
}

/// `archyctl brain export --cockpit [DIR]`: the skill `waechter` and the section in `AGENTS.md`.
pub fn export_cockpit(dir: Option<PathBuf>, json: bool) -> Result<ExitCode> {
    let Some(dir) = cockpit_dir(dir) else {
        bail!(
            "kein Cockpit: archyctl brain export --cockpit <ordner> (oder ARCHENTIC_COCKPIT_DIR, \
             cockpit_dir, brain_dir)"
        );
    };
    let (st, _) = stages();
    // step 8e: the texts name the person as core.toml says (`person_name`)
    let person = crate::brain::person();
    let r = archentic_core::waechter::export(&dir, &st, &person).map_err(anyhow::Error::msg)?;
    if json {
        println!("{}", serde_json::to_string(&r)?);
        return Ok(ExitCode::SUCCESS);
    }
    if r.written.is_empty() {
        println!("Regeln im Cockpit {} sind aktuell.", dir.display());
    } else {
        println!(
            "Regeln ins Cockpit {} geschrieben: {}",
            dir.display(),
            r.written.join(", ")
        );
    }
    for w in &st.warnings {
        eprintln!("Warnung: {w}");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn recognizes_the_hook_command_line() {
        assert_eq!(
            hook_agent(&args(&["archyctl", "guard", "--hook", "claude-code"])).as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            hook_agent(&args(&["archyctl", "guard", "--hook=claude-code"])).as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            hook_agent(&args(&["archyctl", "--test", "guard", "--hook"])).as_deref(),
            Some("")
        );
        assert!(hook_agent(&args(&["archyctl", "guard", "log"])).is_none());
        assert!(hook_agent(&args(&["archyctl", "status"])).is_none());
        assert!(hook_agent(&args(&["archyctl"])).is_none());
    }

    #[test]
    fn rules_text_names_every_rule_and_warnings() {
        let st = Stages::from_toml("[stages]\nsecrets = \"beobachten\"");
        let t = rules_text(&st, Path::new("/x/guardian.toml"));
        for r in RULES {
            assert!(t.contains(r.id));
        }
        assert!(t.contains("Warnung"));
        assert!(t.contains("höchstens „beobachten“"));
    }

    #[test]
    fn log_text_sums_up_per_rule() {
        let e = |rule: &str, ts: u64| Observed {
            ts_ms: ts,
            source: "claude-code".into(),
            session: None,
            cwd: None,
            lane: None,
            turn_id: None,
            tool: "Bash".into(),
            call: "git push".into(),
            rule: rule.into(),
            stage: "beobachten".into(),
            would: "fragen".into(),
            did: "erlaubt".into(),
            reason: "x".into(),
        };
        let t = log_text(
            &[e("outside", 1), e("outside", 2), e("sudo", 3)],
            2,
            Path::new("/d"),
        );
        assert!(
            t.contains("2×  Nach außen nur mit Zustimmung (claude-code): hätte gefragt"),
            "{t}"
        );
        assert!(t.contains("Die letzten 2:"));
        assert!(log_text(&[], 5, Path::new("/d")).contains("Nichts beobachtet"));
    }
}
