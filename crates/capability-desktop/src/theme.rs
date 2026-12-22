//! Themes (wallpaper and colours of the whole desktop) through the `theme` tool
//! (`rootfs/usr/local/bin/theme`: `theme list`, `theme current`, `theme set <name>`).

use std::{path::PathBuf, time::Duration};

use crate::{
    hypr::session_env,
    names,
    run::{run, run_env},
};

#[derive(Debug, Clone)]
pub struct Themes {
    pub bin: PathBuf,
}

/// Names from `theme list`; the current one is marked with `*`.
pub fn parse_list(out: &str) -> (Vec<String>, Option<String>) {
    let mut names = Vec::new();
    let mut current = None;
    for line in out.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let (mark, name) = match t.strip_prefix('*') {
            Some(rest) => (true, rest.trim()),
            None => (false, t),
        };
        if name.is_empty() {
            continue;
        }
        if mark {
            current = Some(name.to_string());
        }
        names.push(name.to_string());
    }
    (names, current)
}

impl Themes {
    pub fn new(bin: PathBuf) -> Self {
        Self { bin }
    }

    pub async fn list(&self) -> Result<(Vec<String>, Option<String>), String> {
        let out = run(&self.bin, &["list"], Duration::from_secs(10)).await?;
        let (names, mut current) = parse_list(&out);
        if current.is_none() {
            current = run(&self.bin, &["current"], Duration::from_secs(10))
                .await
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        Ok((names, current))
    }

    pub async fn describe(&self) -> Result<String, String> {
        let (names, current) = self.list().await?;
        if names.is_empty() {
            return Ok("Es sind keine Themes eingerichtet.".into());
        }
        Ok(format!(
            "Aktuelles Theme: {}.\nVorhandene Themes: {}.",
            current.as_deref().unwrap_or("unbekannt"),
            names.join(", ")
        ))
    }

    /// Switches to the theme the person meant (tolerant name). Returns the answer text.
    pub async fn set(&self, wanted: &str) -> Result<String, String> {
        let (names, current) = self.list().await?;
        let name = names::match_theme(wanted, &names)?;
        if current.as_deref() == Some(name.as_str()) {
            return Ok(format!(
                "Das Theme „{name}“ ist schon aktiv, nichts geändert."
            ));
        }
        // `theme set` rewrites configs and reloads bar, launcher, terminal colours …
        run_env(
            &self.bin,
            &["set", &name],
            &session_env().await,
            Duration::from_secs(60),
        )
        .await?;
        Ok(format!(
            "Theme gewechselt: „{name}“ (vorher „{}“). Hintergrundbild und Farben von Fenstern, Leiste, Starter, Terminal und Sperrbildschirm sind umgestellt.",
            current.as_deref().unwrap_or("unbekannt")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_output() {
        let (n, c) = parse_list("  arkon\n  sol\n* wanderer\n");
        assert_eq!(n, ["arkon", "sol", "wanderer"]);
        assert_eq!(c.as_deref(), Some("wanderer"));
        let (n, c) = parse_list("");
        assert!(n.is_empty() && c.is_none());
    }
}
