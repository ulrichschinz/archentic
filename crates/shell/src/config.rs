//! Settings of the shell: `~/.config/archentic/shell.toml`, and the style sheet that depends on
//! them.
//!
//! ```toml
//! # Size of the text in the strip, 1.0 = normal. `desktop` sets it with "Mach die Schrift größer".
//! text_scale = 1.25
//! ```
//!
//! The file is optional (defaults without it) and only read; the shell checks it once a second
//! ([`ConfigWatcher`]) and applies a new `text_scale` at once. Unknown fields are ignored, so
//! newer files do not break an older shell.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

/// Smallest and largest text scale the strip accepts.
pub const MIN_TEXT_SCALE: f64 = 0.5;
pub const MAX_TEXT_SCALE: f64 = 3.0;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Factor for every font size in the strip.
    pub text_scale: f64,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self { text_scale: 1.0 }
    }
}

impl ShellConfig {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut c: ShellConfig =
            toml::from_str(text).map_err(|e| format!("shell.toml: {}", e.message()))?;
        c.text_scale = if c.text_scale.is_finite() && c.text_scale > 0.0 {
            c.text_scale.clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE)
        } else {
            1.0
        };
        Ok(c)
    }

    /// Reads the file; a missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("reading {}: {e}", path.display())),
        }
    }
}

/// `--config`, else `ARCHENTIC_SHELL_CONFIG`, else `$XDG_CONFIG_HOME/archentic/shell.toml`
/// (`~/.config/archentic/shell.toml`).
pub fn config_path(flag: Option<String>, env: Option<String>) -> PathBuf {
    if let Some(p) = flag.into_iter().chain(env).find(|p| !p.trim().is_empty()) {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".config")
        });
    base.join("archentic").join("shell.toml")
}

/// Notices when the settings file changes (modification time and size).
#[derive(Debug)]
pub struct ConfigWatcher {
    path: PathBuf,
    seen: Option<(SystemTime, u64)>,
}

impl ConfigWatcher {
    /// Starts watching; the file as it is now counts as already loaded.
    pub fn new(path: PathBuf) -> Self {
        let seen = stamp(&path);
        Self { path, seen }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `Some` with the new settings (or why they cannot be read) when the file changed since the
    /// last call. A removed file gives the defaults.
    pub fn poll(&mut self) -> Option<Result<ShellConfig, String>> {
        let now = stamp(&self.path);
        if now == self.seen {
            return None;
        }
        self.seen = now;
        Some(ShellConfig::load(&self.path))
    }
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Font sizes of the strip at `text_scale` 1.0, in px.
const STATUS_PX: f64 = 17.0;
const QUESTION_PX: f64 = 14.0;
const ANSWER_PX: f64 = 17.0;
const WORKING_PX: f64 = 13.0;
const CONFIRM_PX: f64 = 17.0;
const DETAIL_PX: f64 = 13.0;

fn px(base: f64, scale: f64) -> String {
    format!("{}px", (base * scale).round().max(6.0))
}

/// Colours of the theme `archy` (petrol, burgundy, cream, brass).
pub mod colors {
    pub const PETROL_DEEP: &str = "rgba(11, 29, 33, 0.90)";
    pub const CREAM: &str = "#f3ead8";
    pub const CREAM_MUTED: &str = "#c9bfa8";
    pub const PETROL_LIGHT: &str = "#9fc1c0";
    pub const BRASS: &str = "#d4b06a";
    pub const BRASS_DARK: &str = "#b08d4a";
    pub const BURGUNDY_LIGHT: &str = "#f0a69a";
    pub const INK: &str = "#14191a";
}

/// The style sheet of the strip (and the transparent stage window) with every font size of the
/// strip multiplied by `scale`.
pub fn css(scale: f64) -> String {
    let scale = if scale.is_finite() {
        scale.clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE)
    } else {
        1.0
    };
    format!(
        r#"
window.archy-strip {{
    background-color: {petrol_deep};
    border-top: 1px solid alpha({brass_dark}, 0.7);
}}
window.archy-stage, window.archy-stage > * {{
    background: none;
    background-color: transparent;
}}
image.archy-figure {{
    margin: 6px 6px 6px 14px;
}}
box.archy-content {{
    padding: 10px 28px 12px 28px;
}}
label.archy-status {{
    color: {cream};
    font-size: {status};
    font-weight: 500;
    letter-spacing: 0.02em;
}}
label.archy-status.archy-error {{
    color: {burgundy_light};
}}
label.archy-question {{
    color: {cream_muted};
    font-size: {question};
    font-style: italic;
}}
label.archy-answer {{
    color: {cream};
    font-size: {answer};
    font-weight: 500;
    letter-spacing: 0.01em;
}}
label.archy-working {{
    color: {petrol_light};
    font-size: {working};
}}
/* the quiet working sign (tempo part B): dots that slowly brighten and fade, no sound */
@keyframes archy-pulse {{
    from {{ opacity: 0.25; }}
    to {{ opacity: 0.85; }}
}}
label.archy-waiting {{
    color: {petrol_light};
    font-size: {answer};
    letter-spacing: 0.2em;
    animation: archy-pulse 1.2s ease-in-out infinite alternate;
}}
label.archy-limit {{
    color: {cream};
    font-size: {working};
    border: 1px solid {brass};
    border-radius: 6px;
    padding: 2px 10px;
    margin-top: 3px;
}}
box.archy-confirm {{
    margin-top: 6px;
}}
label.archy-confirm-question {{
    color: {brass};
    font-size: {confirm};
    font-weight: 600;
}}
label.archy-confirm-detail {{
    color: {petrol_light};
    font-family: monospace;
    font-size: {detail};
}}
button.archy-button {{
    min-width: 4.5em;
    padding: 2px 14px;
    font-size: {confirm};
    font-weight: 600;
    color: {ink};
    background-image: none;
    background-color: {cream};
    border: none;
    border-radius: 6px;
    box-shadow: none;
}}
button.archy-button:hover {{
    background-color: #ffffff;
}}
button.archy-button.archy-yes {{
    background-color: {brass};
}}
button.archy-button.archy-yes:hover {{
    background-color: #e6c886;
}}
button.archy-button:disabled {{
    opacity: 0.45;
}}
label.archy-details-head {{
    color: {petrol_light};
    font-size: {detail};
}}
label.archy-details {{
    color: {cream_muted};
    font-family: monospace;
    font-size: {detail};
}}
"#,
        status = px(STATUS_PX, scale),
        question = px(QUESTION_PX, scale),
        answer = px(ANSWER_PX, scale),
        working = px(WORKING_PX, scale),
        confirm = px(CONFIRM_PX, scale),
        detail = px(DETAIL_PX, scale),
        petrol_deep = colors::PETROL_DEEP,
        cream = colors::CREAM,
        cream_muted = colors::CREAM_MUTED,
        petrol_light = colors::PETROL_LIGHT,
        brass = colors::BRASS,
        brass_dark = colors::BRASS_DARK,
        burgundy_light = colors::BURGUNDY_LIGHT,
        ink = colors::INK,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_clamp() {
        assert_eq!(ShellConfig::parse("").unwrap(), ShellConfig::default());
        assert_eq!(
            ShellConfig::parse("text_scale = 1.25").unwrap().text_scale,
            1.25
        );
        assert_eq!(
            ShellConfig::parse("text_scale = 2").unwrap().text_scale,
            2.0
        );
        assert_eq!(
            ShellConfig::parse("text_scale = 9.0").unwrap().text_scale,
            MAX_TEXT_SCALE
        );
        assert_eq!(
            ShellConfig::parse("text_scale = 0.1").unwrap().text_scale,
            MIN_TEXT_SCALE
        );
        assert_eq!(
            ShellConfig::parse("text_scale = -1.0").unwrap().text_scale,
            1.0
        );
        assert_eq!(
            ShellConfig::parse("text_scale = nan").unwrap().text_scale,
            1.0
        );
        // unknown fields are fine
        assert_eq!(
            ShellConfig::parse("text_scale = 1.5\ntheme = \"x\"")
                .unwrap()
                .text_scale,
            1.5
        );
        assert!(ShellConfig::parse("text_scale = \"groß\"").is_err());
        assert_eq!(
            ShellConfig::load(Path::new("/nonexistent/archentic/shell.toml")).unwrap(),
            ShellConfig::default()
        );
    }

    #[test]
    fn example_file_parses() {
        let text = include_str!("../../../config/shell.example.toml");
        assert_eq!(ShellConfig::parse(text).unwrap(), ShellConfig::default());
    }

    #[test]
    fn path_choice() {
        assert_eq!(
            config_path(Some("/a.toml".into()), Some("/b.toml".into())),
            PathBuf::from("/a.toml")
        );
        assert_eq!(
            config_path(None, Some("/b.toml".into())),
            PathBuf::from("/b.toml")
        );
        assert!(config_path(None, Some(" ".into())).ends_with("archentic/shell.toml"));
    }

    #[test]
    fn css_scales_fonts() {
        let normal = css(1.0);
        assert!(normal.contains("font-size: 17px;"));
        assert!(normal.contains("font-size: 13px;"));
        let big = css(1.25);
        assert!(big.contains("font-size: 21px;"), "17 × 1.25 = 21.25");
        assert!(big.contains("font-size: 16px;"), "13 × 1.25 = 16.25");
        assert!(!big.contains("font-size: 17px;"));
        // clamped
        assert_eq!(css(10.0), css(MAX_TEXT_SCALE));
        assert_eq!(css(f64::NAN), css(1.0));
    }

    #[test]
    fn css_has_the_quiet_working_sign() {
        let c = css(1.0);
        assert!(c.contains("@keyframes archy-pulse {"));
        assert!(c.contains("label.archy-waiting {"));
        assert!(c.contains("animation: archy-pulse 1.2s ease-in-out infinite alternate;"));
    }

    #[test]
    fn watcher_sees_changes() {
        let dir = std::env::temp_dir().join(format!("archentic-shell-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shell.toml");
        let mut w = ConfigWatcher::new(path.clone());
        assert!(w.poll().is_none(), "missing and still missing");
        std::fs::write(&path, "text_scale = 1.5\n").unwrap();
        assert_eq!(w.poll().unwrap().unwrap().text_scale, 1.5);
        assert!(w.poll().is_none());
        std::fs::write(&path, "text_scale = 1.25\n").unwrap();
        assert_eq!(w.poll().unwrap().unwrap().text_scale, 1.25);
        std::fs::write(&path, "text_scale = [\n").unwrap();
        assert!(w.poll().unwrap().is_err());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(w.poll().unwrap().unwrap(), ShellConfig::default());
        std::fs::remove_dir_all(&dir).ok();
    }
}
