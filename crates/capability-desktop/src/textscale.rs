//! Text size everywhere: GTK programs, the ghostty terminal, Brave and the archentic shell strip.
//!
//! The base values are remembered on the first call in `desktop-base.json`; a factor is always
//! relative to them, so `set(1.0)` puts everything back as it was.
//!
//! What was found out on `machine` (ghostty 1.4, GTK 4.24, Brave on Chromium):
//! - GTK: `org.gnome.desktop.interface text-scaling-factor` reaches GTK 4 apps through the
//!   settings portal (xdg-desktop-portal-gtk) as `gtk-xft-dpi`, live.
//! - ghostty multiplies its `font-size` by `gtk-xft-dpi / 96` (`getContentScale` in
//!   `src/apprt/gtk/class/surface.zig`), so the GTK change already reaches it, and open windows
//!   follow at once (measured 2026-12-01 on the running terminal: 186×46 cells at factor 1,
//!   131×30 at 1.5, 186×46 again at 1). Writing `font-size` as well would scale twice; so the
//!   default leaves `font-size` alone. `ghostty_nudge = true` additionally maximizes and restores
//!   open ghostty windows (for a ghostty that re-reads the scale only on a resize, as the 1.2
//!   source does). `ghostty_scaling = "font-size"` in `desktop.toml` switches to writing
//!   `font-size` plus SIGUSR2 (ghostty ≥ 1.2 reloads its config on it).
//! - Brave keeps its default zoom in `<profile>/Preferences` under
//!   `partition.default_zoom_level.x` (zoom level = log base 1.2 of the factor; key "x" is the
//!   default partition, see `chrome_zoom_level_prefs.cc`). A running Brave neither notices the
//!   file nor keeps a change: it rewrites the file on exit. So while Brave runs, the change waits
//!   and is written as soon as Brave is closed; it applies on its next start.
//! - shell: `text_scale` in `~/.config/archentic/shell.toml`; the shell reads it again on change.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::{
    config::{GhosttyScaling, Paths, Settings},
    hypr::{self, Hypr},
    run::run,
};

pub const MIN_FACTOR: f64 = 0.75;
pub const MAX_FACTOR: f64 = 2.0;
const GSCHEMA: &str = "org.gnome.desktop.interface";
const GKEY: &str = "text-scaling-factor";
/// Key of the default storage partition in Chromium's zoom prefs.
const BRAVE_PARTITION: &str = "x";
/// ghostty's own default when the config has no `font-size`.
const GHOSTTY_DEFAULT_SIZE: f64 = 12.0;
const TIMEOUT: Duration = Duration::from_secs(5);

/// Remembered base values (`desktop-base.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Base {
    pub saved_at: String,
    pub gtk_text_scaling_factor: f64,
    /// `font-size` in the ghostty config; `None`: the line did not exist.
    pub ghostty_font_size: Option<f64>,
    /// Default zoom level per Brave profile directory; `None`: not set (100 %).
    pub brave_zoom_levels: BTreeMap<String, Option<f64>>,
    /// `text_scale` in shell.toml; `None`: not set (1.0).
    pub shell_text_scale: Option<f64>,
    /// The factor currently applied (1.0 = base).
    pub factor: f64,
    /// A factor for Brave that waits until Brave is closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brave_pending: Option<f64>,
}

pub struct TextScale {
    paths: Paths,
    settings: Settings,
    hypr: Hypr,
    lock: Mutex<()>,
}

fn round(v: f64, digits: i32) -> f64 {
    let m = 10f64.powi(digits);
    (v * m).round() / m
}

/// Number for people: `1.25`, `12`, `1.5`.
fn num(v: f64) -> String {
    let s = format!("{:.3}", round(v, 3));
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

fn percent(f: f64) -> String {
    format!("{} %", (f * 100.0).round() as i64)
}

pub fn zoom_level_to_factor(level: f64) -> f64 {
    1.2f64.powf(level)
}

pub fn factor_to_zoom_level(f: f64) -> f64 {
    f.ln() / 1.2f64.ln()
}

impl TextScale {
    pub fn new(paths: Paths, settings: Settings) -> Self {
        let hypr = Hypr::new(paths.hyprctl.clone());
        Self {
            paths,
            settings,
            hypr,
            lock: Mutex::new(()),
        }
    }

    // ------------------------------------------------------------------ GTK

    async fn gtk_get(&self) -> Result<f64, String> {
        let out = run(&self.paths.gsettings, &["get", GSCHEMA, GKEY], TIMEOUT).await?;
        out.trim()
            .parse::<f64>()
            .map_err(|_| format!("unexpected answer of gsettings: {out}"))
    }

    async fn gtk_set(&self, v: f64) -> Result<(), String> {
        run(
            &self.paths.gsettings,
            &["set", GSCHEMA, GKEY, &num(v.clamp(0.5, 3.0))],
            TIMEOUT,
        )
        .await
        .map(|_| ())
    }

    // ------------------------------------------------------------------ base

    fn load_base(&self) -> Result<Option<Base>, String> {
        match std::fs::read_to_string(&self.paths.base_file) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(|e| format!("{} is damaged: {e}", self.paths.base_file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!(
                "cannot read {}: {e}",
                self.paths.base_file.display()
            )),
        }
    }

    fn save_base(&self, base: &Base) -> Result<(), String> {
        let text = serde_json::to_string_pretty(base).map_err(|e| e.to_string())?;
        write_atomic(&self.paths.base_file, format!("{text}\n").as_bytes())
    }

    /// The base values; on the very first call they are read from the system and saved.
    async fn base(&self) -> Result<Base, String> {
        if let Some(b) = self.load_base()? {
            return Ok(b);
        }
        let gtk = self.gtk_get().await?;
        let ghostty = ghostty_font_size(&self.paths.ghostty_config)?;
        let brave = brave_profiles(&self.paths.brave_dir)
            .into_iter()
            .map(|(name, prefs)| (name, brave_zoom_level(&prefs).ok().flatten()))
            .collect();
        let shell = shell_text_scale(&self.paths.shell_config)?;
        let base = Base {
            saved_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            gtk_text_scaling_factor: gtk,
            ghostty_font_size: ghostty,
            brave_zoom_levels: brave,
            shell_text_scale: shell,
            factor: 1.0,
            brave_pending: None,
        };
        self.save_base(&base)?;
        info!(file = %self.paths.base_file.display(), gtk, ?ghostty, ?shell, "text scale base remembered");
        Ok(base)
    }

    // ------------------------------------------------------------------ read

    /// Current text size with its parts (answer of the `text_scale` tool).
    pub async fn status(&self) -> Result<String, String> {
        let _guard = self.lock.lock().await;
        let base = self.base().await?;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Schriftgröße überall: Faktor {} (1 = Grundgröße, Grundwerte gemerkt am {}). „Größer“ = Faktor × 1.25, „kleiner“ = Faktor ÷ 1.25, erlaubt {}–{}.",
            num(base.factor),
            base.saved_at,
            num(MIN_FACTOR),
            num(MAX_FACTOR)
        );
        match self.gtk_get().await {
            Ok(v) => {
                let _ = writeln!(
                    out,
                    "- Programme (GTK): text-scaling-factor {} (Grundwert {})",
                    num(v),
                    num(base.gtk_text_scaling_factor)
                );
            }
            Err(e) => {
                let _ = writeln!(out, "- Programme (GTK): nicht lesbar ({e})");
            }
        }
        let size = ghostty_font_size(&self.paths.ghostty_config).ok().flatten();
        let size_text = size.map(num).unwrap_or_else(|| "nicht gesetzt".into());
        let _ = match self.settings.ghostty_scaling {
            GhosttyScaling::Gtk => writeln!(
                out,
                "- Terminal (ghostty): font-size {size_text}; ghostty rechnet den GTK-Faktor selbst ein"
            ),
            GhosttyScaling::FontSize => writeln!(
                out,
                "- Terminal (ghostty): font-size {size_text} (Grundwert {})",
                base.ghostty_font_size
                    .map(num)
                    .unwrap_or_else(|| "nicht gesetzt".into())
            ),
        };
        if self.settings.brave {
            let profiles = brave_profiles(&self.paths.brave_dir);
            if profiles.is_empty() {
                let _ = writeln!(out, "- Brave: kein Profil gefunden");
            }
            for (name, prefs) in profiles {
                let level = brave_zoom_level(&prefs).ok().flatten().unwrap_or(0.0);
                let _ = writeln!(
                    out,
                    "- Brave: Standard-Zoom {} (Profil {name})",
                    percent(zoom_level_to_factor(level))
                );
            }
            if let Some(p) = base.brave_pending {
                let _ = writeln!(
                    out,
                    "  wartet: Faktor {} wird eingetragen, sobald Brave geschlossen ist",
                    num(p)
                );
            }
        }
        let shell = shell_text_scale(&self.paths.shell_config).ok().flatten();
        let _ = writeln!(
            out,
            "- Leiste (shell): text_scale {}",
            num(shell.unwrap_or(1.0))
        );
        Ok(out.trim_end().to_string())
    }

    // ------------------------------------------------------------------ change

    /// Sets the factor everywhere; the answer says what changed where.
    pub async fn set(&self, factor: f64) -> Result<String, String> {
        if !factor.is_finite() || !(MIN_FACTOR - 1e-9..=MAX_FACTOR + 1e-9).contains(&factor) {
            return Err(format!(
                "Faktor {factor} geht nicht: erlaubt sind {}–{} (1 = Grundgröße).",
                num(MIN_FACTOR),
                num(MAX_FACTOR)
            ));
        }
        let factor = round(factor, 2);
        let _guard = self.lock.lock().await;
        let mut base = self.base().await?;
        let before = base.factor;
        let mut lines = Vec::new();
        let mut failures = 0;

        // GTK
        let gtk_target = round(base.gtk_text_scaling_factor * factor, 3);
        let gtk_now = self.gtk_get().await.ok();
        match self.gtk_set(gtk_target).await {
            Ok(()) => lines.push(format!(
                "- Programme (GTK): text-scaling-factor {} → {}, wirkt sofort",
                gtk_now.map(num).unwrap_or_else(|| "?".into()),
                num(gtk_target)
            )),
            Err(e) => {
                failures += 1;
                lines.push(format!("- Programme (GTK): nicht geändert ({e})"));
            }
        }

        // ghostty
        match self.ghostty(&base, factor, before).await {
            Ok(line) => lines.push(line),
            Err(e) => {
                failures += 1;
                lines.push(format!("- Terminal (ghostty): nicht geändert ({e})"));
            }
        }

        // Brave
        if self.settings.brave {
            match self.brave(&mut base, factor) {
                Ok(Some(line)) => lines.push(line),
                Ok(None) => {}
                Err(e) => {
                    failures += 1;
                    lines.push(format!("- Brave: nicht geändert ({e})"));
                }
            }
        }

        // shell
        let shell_target = if (factor - 1.0).abs() < 1e-9 {
            base.shell_text_scale
        } else {
            Some(round(base.shell_text_scale.unwrap_or(1.0) * factor, 3))
        };
        let shell_now = shell_text_scale(&self.paths.shell_config).ok().flatten();
        match set_shell_text_scale(&self.paths.shell_config, shell_target) {
            Ok(()) => lines.push(format!(
                "- Leiste (shell): text_scale {} → {}",
                num(shell_now.unwrap_or(1.0)),
                num(shell_target.unwrap_or(1.0))
            )),
            Err(e) => {
                failures += 1;
                lines.push(format!("- Leiste (shell): nicht geändert ({e})"));
            }
        }

        base.factor = factor;
        self.save_base(&base)?;
        info!(factor, before, failures, "text scale set");
        let head = if (factor - 1.0).abs() < 1e-9 {
            "Schrift überall auf die Grundgröße zurückgestellt (Faktor 1):".to_string()
        } else {
            format!(
                "Schrift überall auf Faktor {} gestellt (vorher {}):",
                num(factor),
                num(before)
            )
        };
        let text = format!("{head}\n{}", lines.join("\n"));
        let targets = if self.settings.brave { 4 } else { 3 };
        if failures == targets {
            Err(text)
        } else {
            Ok(text)
        }
    }

    async fn ghostty(&self, base: &Base, factor: f64, before: f64) -> Result<String, String> {
        let path = &self.paths.ghostty_config;
        let now = ghostty_font_size(path)?;
        match self.settings.ghostty_scaling {
            GhosttyScaling::Gtk => {
                // The config is not touched: ghostty already multiplies by the GTK factor.
                let mut line = format!(
                    "- Terminal (ghostty): wächst über den GTK-Faktor mit (font-size bleibt {}), offene und neue Fenster sofort",
                    now.map(num).unwrap_or_else(|| "Standard".into())
                );
                if (factor - before).abs() > 1e-9 {
                    match self.nudge_ghostty().await {
                        Ok(0) => {}
                        Ok(n) => {
                            let _ = write!(
                                line,
                                "; {n} offene(s) Fenster kurz maximiert und zurückgestellt, damit sie es übernehmen"
                            );
                        }
                        Err(e) => {
                            warn!("ghostty nudge failed: {e}");
                            line.push_str(
                                "; offene Fenster übernehmen es beim nächsten Größenwechsel",
                            );
                        }
                    }
                }
                Ok(line)
            }
            GhosttyScaling::FontSize => {
                let target = if (factor - 1.0).abs() < 1e-9 {
                    base.ghostty_font_size
                } else {
                    Some(round(
                        base.ghostty_font_size.unwrap_or(GHOSTTY_DEFAULT_SIZE) * factor,
                        1,
                    ))
                };
                set_ghostty_font_size(path, target)?;
                let pids = processes(&self.paths.proc_dir, "ghostty");
                let mut reloaded = 0;
                for pid in &pids {
                    match run(&self.paths.kill, &["-USR2", &pid.to_string()], TIMEOUT).await {
                        Ok(_) => reloaded += 1,
                        Err(e) => warn!(pid, "cannot signal ghostty: {e}"),
                    }
                }
                Ok(format!(
                    "- Terminal (ghostty): font-size {} → {} in {}{}",
                    now.map(num).unwrap_or_else(|| "nicht gesetzt".into()),
                    target.map(num).unwrap_or_else(|| "nicht gesetzt".into()),
                    path.display(),
                    if reloaded > 0 {
                        ", offene Fenster neu geladen (außer bei Fenstern, deren Größe von Hand verstellt wurde)"
                    } else {
                        ", gilt für neue Fenster"
                    }
                ))
            }
        }
    }

    /// Maximize and restore every non-fullscreen ghostty window: the resize makes ghostty read
    /// the new text scale. Returns how many windows were nudged.
    async fn nudge_ghostty(&self) -> Result<usize, String> {
        if !self.settings.ghostty_nudge {
            return Ok(0);
        }
        let addrs: Vec<String> = self
            .hypr
            .clients()
            .await?
            .into_iter()
            .filter(|c| c.class.to_lowercase().contains("ghostty") && c.fullscreen == 0)
            .map(|c| c.address)
            .collect();
        if addrs.is_empty() {
            return Ok(0);
        }
        // Let GTK see the new setting before the resize arrives.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let set = self.hypr.lua(&hypr::maximize_lua(&addrs, true)).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        // restore in any case
        let unset = self.hypr.lua(&hypr::maximize_lua(&addrs, false)).await;
        set?;
        unset?;
        Ok(addrs.len())
    }

    /// Brave: write now when it is closed, otherwise remember the factor until it is.
    fn brave(&self, base: &mut Base, factor: f64) -> Result<Option<String>, String> {
        let profiles = brave_profiles(&self.paths.brave_dir);
        if profiles.is_empty() {
            return Ok(Some(
                "- Brave: kein Profil gefunden, nichts geändert".into(),
            ));
        }
        if !processes(&self.paths.proc_dir, "brave").is_empty() {
            base.brave_pending = Some(factor);
            return Ok(Some(format!(
                "- Brave: läuft gerade; den Standard-Zoom lässt Brave nicht von außen ändern, solange es offen ist. {} wird eingetragen, sobald Brave geschlossen ist, und gilt ab dem nächsten Start (im offenen Fenster wirkt Strg+Plus sofort)",
                percent(factor)
            )));
        }
        base.brave_pending = None;
        let done = write_brave_zoom(base, &profiles, factor)?;
        Ok(Some(format!(
            "- Brave: Standard-Zoom {} ({}), gilt ab dem nächsten Start",
            percent(factor),
            done.join(", ")
        )))
    }

    /// Writes a waiting Brave change once Brave is closed. Returns a line for the journal.
    pub async fn apply_pending_brave(&self) -> Option<String> {
        let _guard = self.lock.lock().await;
        let mut base = self.load_base().ok().flatten()?;
        let factor = base.brave_pending?;
        if !processes(&self.paths.proc_dir, "brave").is_empty() {
            return None;
        }
        let profiles = brave_profiles(&self.paths.brave_dir);
        let result = write_brave_zoom(&base, &profiles, factor);
        base.brave_pending = None;
        if let Err(e) = self.save_base(&base) {
            warn!("cannot save text scale base: {e}");
        }
        Some(match result {
            Ok(done) => format!(
                "brave default zoom written factor={factor} profiles={}",
                done.join(",")
            ),
            Err(e) => format!("brave default zoom failed factor={factor}: {e}"),
        })
    }
}

fn write_brave_zoom(
    base: &Base,
    profiles: &[(String, PathBuf)],
    factor: f64,
) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    for (name, prefs) in profiles {
        let base_level = base.brave_zoom_levels.get(name).copied().flatten();
        let level = if (factor - 1.0).abs() < 1e-9 {
            base_level
        } else {
            Some(base_level.unwrap_or(0.0) + factor_to_zoom_level(factor))
        };
        set_brave_zoom_level(prefs, level)?;
        done.push(format!("Profil {name}"));
    }
    Ok(done)
}

// ---------------------------------------------------------------------- files

/// Writes through a temp file in the same directory, keeping the permissions of an existing file.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let tmp = dir.join(format!(
        ".{}.archentic-tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    std::fs::write(&tmp, data).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
}

fn font_size_line(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let rest = t.strip_prefix("font-size")?;
    let rest = rest.trim_start().strip_prefix('=')?;
    Some(rest.trim())
}

/// `font-size` of a ghostty config (the last one wins, as in ghostty).
pub fn ghostty_font_size(path: &Path) -> Result<Option<f64>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(font_size_line)
        .filter_map(|v| v.parse::<f64>().ok())
        .next_back())
}

/// Sets (or removes, with `None`) `font-size` in a ghostty config, keeping everything else.
pub fn set_ghostty_font_size(path: &Path, size: Option<f64>) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| font_size_line(l).is_some())
        .map(|(i, _)| i)
        .collect();
    match size {
        Some(v) => {
            let new = format!("font-size = {}", num(v));
            match positions.last() {
                Some(&i) => lines[i] = new,
                None => lines.push(new),
            }
        }
        None => {
            for &i in positions.iter().rev() {
                lines.remove(i);
            }
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    if out == text {
        return Ok(());
    }
    write_atomic(path, out.as_bytes())
}

/// Brave profiles: `(directory name, Preferences file)`.
pub fn brave_profiles(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let prefs = e.path().join("Preferences");
            ((name == "Default" || name.starts_with("Profile ")) && prefs.is_file())
                .then_some((name, prefs))
        })
        .collect();
    out.sort();
    out
}

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{} is not JSON: {e}", path.display()))
}

pub fn brave_zoom_level(prefs: &Path) -> Result<Option<f64>, String> {
    let v = read_json(prefs)?;
    Ok(
        v.pointer(&format!("/partition/default_zoom_level/{BRAVE_PARTITION}"))
            .and_then(|v| v.as_f64()),
    )
}

pub fn set_brave_zoom_level(prefs: &Path, level: Option<f64>) -> Result<(), String> {
    let mut v = read_json(prefs)?;
    let root = v
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", prefs.display()))?;
    let partition = root
        .entry("partition")
        .or_insert_with(|| serde_json::json!({}));
    let partition = partition
        .as_object_mut()
        .ok_or("partition is not an object")?;
    let zoom = partition
        .entry("default_zoom_level")
        .or_insert_with(|| serde_json::json!({}));
    let zoom = zoom
        .as_object_mut()
        .ok_or("default_zoom_level is not an object")?;
    match level {
        Some(l) => {
            zoom.insert(BRAVE_PARTITION.into(), serde_json::json!(l));
        }
        None => {
            zoom.remove(BRAVE_PARTITION);
        }
    }
    let text = serde_json::to_string(&v).map_err(|e| e.to_string())?;
    write_atomic(prefs, text.as_bytes())
}

pub fn shell_text_scale(path: &Path) -> Result<Option<f64>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{} is not valid TOML: {e}", path.display()))?;
    Ok(doc
        .get("text_scale")
        .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64))))
}

/// Sets (or removes) `text_scale` in shell.toml, keeping comments and other keys.
pub fn set_shell_text_scale(path: &Path, value: Option<f64>) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if value.is_none() {
                return Ok(());
            }
            String::new()
        }
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{} is not valid TOML: {e}", path.display()))?;
    match value {
        Some(v) => doc["text_scale"] = toml_edit::value(round(v, 3)),
        None => {
            doc.remove("text_scale");
        }
    }
    let out = doc.to_string();
    if out == text {
        return Ok(());
    }
    write_atomic(path, out.as_bytes())
}

/// Pids of processes whose `comm` is `name`.
pub fn processes(proc_dir: &Path, name: &str) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir(proc_dir) else {
        return Vec::new();
    };
    let mut pids: Vec<u32> = entries
        .flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let comm = std::fs::read_to_string(e.path().join("comm")).ok()?;
            (comm.trim() == name).then_some(pid)
        })
        .collect();
    pids.sort_unstable();
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_levels() {
        assert!((factor_to_zoom_level(1.25) - 1.2239010857415449).abs() < 1e-9);
        assert!((zoom_level_to_factor(factor_to_zoom_level(1.5)) - 1.5).abs() < 1e-9);
        assert_eq!(percent(zoom_level_to_factor(0.0)), "100 %");
    }

    #[test]
    fn numbers() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(1.25), "1.25");
        assert_eq!(num(15.0), "15");
        assert_eq!(num(1.5625), "1.563");
    }

    #[test]
    fn ghostty_font_size_edit() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config");
        std::fs::write(
            &p,
            "# c\nfont-family = X\nfont-size = 12\nbackground-opacity = 0.78\n",
        )
        .unwrap();
        assert_eq!(ghostty_font_size(&p).unwrap(), Some(12.0));
        set_ghostty_font_size(&p, Some(15.0)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "# c\nfont-family = X\nfont-size = 15\nbackground-opacity = 0.78\n"
        );
        set_ghostty_font_size(&p, None).unwrap();
        assert_eq!(ghostty_font_size(&p).unwrap(), None);
        set_ghostty_font_size(&p, Some(13.5)).unwrap();
        assert!(
            std::fs::read_to_string(&p)
                .unwrap()
                .ends_with("font-size = 13.5\n")
        );
    }

    #[test]
    fn shell_toml_edit_keeps_comments() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("archentic/shell.toml");
        assert_eq!(shell_text_scale(&p).unwrap(), None);
        set_shell_text_scale(&p, None).unwrap();
        assert!(!p.exists());
        set_shell_text_scale(&p, Some(1.25)).unwrap();
        assert_eq!(shell_text_scale(&p).unwrap(), Some(1.25));
        std::fs::write(&p, "# strip\nheight = 40 # px\ntext_scale = 1\n").unwrap();
        assert_eq!(shell_text_scale(&p).unwrap(), Some(1.0));
        set_shell_text_scale(&p, Some(1.5)).unwrap();
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(
            t.contains("# strip")
                && t.contains("height = 40 # px")
                && t.contains("text_scale = 1.5"),
            "{t}"
        );
        set_shell_text_scale(&p, None).unwrap();
        assert!(!std::fs::read_to_string(&p).unwrap().contains("text_scale"));
    }

    #[test]
    fn brave_prefs_edit() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Default")).unwrap();
        std::fs::create_dir_all(dir.path().join("Profile 1")).unwrap();
        std::fs::create_dir_all(dir.path().join("Crash Reports")).unwrap();
        let prefs = dir.path().join("Default/Preferences");
        std::fs::write(
            &prefs,
            r#"{"browser":{"x":1},"partition":{"per_host_zoom_levels":{}}}"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("Profile 1/Preferences"), "{}").unwrap();
        let profiles = brave_profiles(dir.path());
        assert_eq!(
            profiles.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
            ["Default", "Profile 1"]
        );
        assert_eq!(brave_zoom_level(&prefs).unwrap(), None);
        set_brave_zoom_level(&prefs, Some(1.5)).unwrap();
        assert_eq!(brave_zoom_level(&prefs).unwrap(), Some(1.5));
        let v = read_json(&prefs).unwrap();
        assert_eq!(v["browser"]["x"], 1);
        set_brave_zoom_level(&prefs, None).unwrap();
        assert_eq!(brave_zoom_level(&prefs).unwrap(), None);
    }

    #[test]
    fn process_scan() {
        let dir = tempfile::tempdir().unwrap();
        for (pid, comm) in [
            ("10", "ghostty\n"),
            ("11", "brave\n"),
            ("12", "ghostty\n"),
            ("self", "x"),
        ] {
            std::fs::create_dir_all(dir.path().join(pid)).unwrap();
            std::fs::write(dir.path().join(pid).join("comm"), comm).unwrap();
        }
        assert_eq!(processes(dir.path(), "ghostty"), [10, 12]);
        assert_eq!(processes(dir.path(), "brave"), [11]);
        assert!(processes(&dir.path().join("none"), "brave").is_empty());
    }
}
