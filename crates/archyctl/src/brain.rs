//! `archyctl brain` (step 7b, shared brain stage 1): where Agent Archy's files live, the Markdown
//! export for other agents, and moving the files into a new brain folder.
//!
//! The places come from the same code the core uses ([`archentic_core::brain::Brain`]):
//! `brain_dir` from `$ARCHENTIC_BRAIN_DIR` (empty = none), else from `core.toml`
//! (`$ARCHENTIC_CORE_CONFIG`, else `~/.config/archentic/core.toml`); the data and config
//! directories as for the other commands (`$ARCHENTIC_DATA_DIR`, `$ARCHENTIC_CONFIG_DIR`).

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result};
use archentic_core::{
    brain::{self, Brain},
    brain_export,
    config::{Config, Overrides},
    hub::AgendaConfig,
};

/// The settings of the core as far as the brain is concerned.
pub fn settings() -> (Brain, AgendaConfig) {
    let (brain, agenda, _) = settings_with_person();
    (brain, agenda)
}

/// How the generated rule texts name the person (`person_name` in `core.toml`, step 8e).
pub fn person() -> archentic_core::rules::Person {
    settings_with_person().2
}

/// [`settings`] and the person's name.
fn settings_with_person() -> (Brain, AgendaConfig, archentic_core::rules::Person) {
    let data_dir = crate::timings::data_dir();
    let config_dir = crate::personal::config_dir();
    let brain_env = std::env::var_os("ARCHENTIC_BRAIN_DIR").map(PathBuf::from);
    let cockpit_env = std::env::var_os("ARCHENTIC_COCKPIT_DIR").map(PathBuf::from);
    let file = std::env::var_os("ARCHENTIC_CORE_CONFIG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let overrides = Overrides {
        data_dir: Some(data_dir.clone()),
        config_dir: Some(config_dir.clone()),
        brain_dir: brain_env.clone(),
        cockpit_dir: cockpit_env.clone(),
        ..Default::default()
    };
    match Config::load(file.as_deref(), overrides) {
        Ok(c) => (Brain::of(&c), c.agenda, c.person),
        Err(e) => {
            eprintln!("archyctl: core.toml not readable ({e:#}); using the defaults");
            let brain_dir = brain_env.and_then(|d| archentic_core::config::expand_home(&d));
            let cockpit_dir = cockpit_env.and_then(|d| archentic_core::config::expand_home(&d));
            (
                Brain::new(data_dir, config_dir, brain_dir).with_cockpit(cockpit_dir),
                AgendaConfig::default(),
                Default::default(),
            )
        }
    }
}

/// The brain as the core would see it.
pub fn current() -> Brain {
    settings().0
}

/// `archyctl brain [--json]`.
pub fn show(json: bool) -> Result<ExitCode> {
    let b = current();
    let state = brain_export::read_state(b.data_dir());
    if json {
        let locations: Vec<serde_json::Value> = b
            .locations()
            .iter()
            .map(|l| {
                serde_json::json!({
                    "name": l.name,
                    "path": l.path,
                    "shared": l.shared,
                    "exists": l.path.exists(),
                })
            })
            .collect();
        let v = serde_json::json!({
            "brain_dir": b.brain_dir(),
            "cockpit_dir": b.cockpit_dir(),
            "root": b.root(),
            "export_dir": b.export_dir(),
            "last_export": state,
            "locations": locations,
        });
        println!("{v}");
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", show_text(&b, &state));
    Ok(ExitCode::SUCCESS)
}

fn show_text(b: &Brain, state: &brain_export::ExportState) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    match b.brain_dir() {
        Some(d) => {
            let _ = writeln!(s, "brain_dir: {}", d.display());
        }
        None => {
            let _ = writeln!(
                s,
                "brain_dir: (leer) — alles am bisherigen Ort ({})",
                b.data_dir().display()
            );
        }
    }
    match b.cockpit_dir() {
        Some(d) => {
            let _ = writeln!(
                s,
                "cockpit_dir: {} — Gedächtnis in memory/archy/, Übergabe im Journal",
                d.display()
            );
        }
        None => {
            let _ = writeln!(s, "cockpit_dir: (leer) — kein Cockpit");
        }
    }
    let _ = writeln!(
        s,
        "\nIm Brain (geteilt, wenn brain_dir oder cockpit_dir gesetzt ist):"
    );
    for l in b
        .locations()
        .iter()
        .filter(|l| !brain::MACHINE_LOCAL.contains(&l.name))
    {
        let _ = writeln!(
            s,
            "  {:<19} {}{}",
            l.name,
            l.path.display(),
            if l.path.exists() {
                ""
            } else {
                "  (noch nicht da)"
            }
        );
    }
    let _ = writeln!(
        s,
        "\nBleibt auf diesem Rechner ({}):",
        b.data_dir().display()
    );
    let local: Vec<&str> = brain::MACHINE_LOCAL.to_vec();
    let _ = writeln!(s, "  {}", local.join(", "));
    let _ = writeln!(
        s,
        "\nLetzter Export: {}",
        match &state.last_run {
            Some(t) => format!(
                "{t} nach {} ({} Dateien; zuletzt geändert {})",
                state
                    .dir
                    .as_deref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| b.export_dir().display().to_string()),
                state.files,
                state.last_change.as_deref().unwrap_or("nie")
            ),
            None => "noch keiner (archyctl brain export)".into(),
        }
    );
    s
}

/// `archyctl brain export [--json]`: write the Markdown export now (only changed files).
pub fn export(json: bool) -> Result<ExitCode> {
    let (b, agenda) = settings();
    let report = brain_export::write_export(&b, &agenda).map_err(anyhow::Error::msg)?;
    if json {
        println!("{}", serde_json::to_string(&report)?);
        return Ok(ExitCode::SUCCESS);
    }
    if report.written.is_empty() && report.removed.is_empty() {
        println!(
            "Export nach {}: unverändert ({} Dateien).",
            report.dir.display(),
            report.unchanged
        );
    } else {
        println!(
            "Export nach {}: {} geschrieben, {} entfernt, {} unverändert.",
            report.dir.display(),
            report.written.len(),
            report.removed.len(),
            report.unchanged
        );
        for f in &report.written {
            println!("  + {f}");
        }
        for f in &report.removed {
            println!("  - {f}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `archyctl brain move <target>`: copy the brain files into `target` (nothing is deleted or
/// overwritten) and say what to do next.
pub fn move_to(target: &Path) -> Result<ExitCode> {
    let b = current();
    let target =
        archentic_core::config::expand_home(target).context("an empty target is no folder")?;
    let target = if target.is_absolute() {
        target
    } else {
        std::env::current_dir()?.join(target)
    };
    if b.brain_dir() == Some(target.as_path()) {
        println!(
            "{} ist schon das Brain; nichts zu kopieren.",
            target.display()
        );
        return Ok(ExitCode::SUCCESS);
    }
    let (copied, skipped) = brain::copy_into(&b, &target).map_err(anyhow::Error::msg)?;
    print!("{}", move_text(&b, &target, &copied, &skipped));
    Ok(ExitCode::SUCCESS)
}

fn move_text(b: &Brain, target: &Path, copied: &[PathBuf], skipped: &[PathBuf]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{} Dateien nach {} kopiert (aus {}).",
        copied.len(),
        target.display(),
        b.root().display()
    );
    if !skipped.is_empty() {
        let _ = writeln!(
            s,
            "{} Dateien gab es dort schon; die bleiben, wie sie sind (bitte von Hand vergleichen):",
            skipped.len()
        );
        for p in skipped {
            let _ = writeln!(s, "  = {}", p.display());
        }
    }
    let _ = writeln!(
        s,
        "\nNichts wurde gelöscht. Nächste Schritte:\n\
         1. In ~/.config/archentic/core.toml eintragen:  brain_dir = \"{}\"\n\
         2. Den Kern neu starten:  systemctl --user restart archentic-core\n\
         3. Nachsehen, ob alles am neuen Ort ist:  archyctl brain\n\
         4. Erst wenn alles stimmt, die alten Dateien unter {} von Hand wegräumen \
         (memory/, lessons.md, requests/, dreams/, handover/; Personas unter {}).",
        target.display(),
        b.root().display(),
        b.personas_dir().display()
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let b = Brain::new("/d", "/c", None);
        let t = show_text(&b, &brain_export::ExportState::default());
        assert!(t.contains("brain_dir: (leer)"), "{t}");
        assert!(t.contains("memory/"));
        assert!(t.contains("conversation.jsonl"));
        assert!(t.contains("noch keiner"));
        let m = move_text(
            &b,
            Path::new("/srv/brain"),
            &[PathBuf::from("/srv/brain/memory/person.md")],
            &[],
        );
        assert!(m.contains("1 Dateien nach /srv/brain kopiert"));
        assert!(m.contains("brain_dir = \"/srv/brain\""));
        assert!(m.contains("Nichts wurde gelöscht"));
    }
}
