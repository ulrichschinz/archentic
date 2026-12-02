//! Windows and workspaces: reading them and arranging them. Answers are German, ready for
//! Agent Archy to pass on.

use std::fmt::Write as _;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    hypr::{self, Client, Hypr, Monitor, Workspace, WorkspaceRef},
    names::{self, fold, short_title},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ArrangeMode {
    /// All windows of the workspace behind each other (a tabbed group; one visible at a time).
    Stacked,
    /// Undo groups, floating and fullscreen: windows side by side again.
    Tiled,
    /// One window fullscreen.
    Fullscreen,
    /// One window floating above the others.
    Float,
}

/// A workspace as the model may name it: a number, or a word such as "3", "current" or a name.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum WorkspaceArg {
    Number(i64),
    Text(String),
}

const CURRENT_WORDS: &[&str] = &[
    "current", "active", "this", "here", "aktuell", "aktuelle", "hier", "diese",
];

fn monitor_name(monitors: &[Monitor], id: i64) -> String {
    monitors
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.name.clone())
        .unwrap_or_else(|| format!("#{id}"))
}

fn ws_label(ws: &WorkspaceRef) -> String {
    match ws.name.strip_prefix("special:") {
        Some(n) => format!("Sonder-Arbeitsfläche „{n}“"),
        None if ws.name == ws.id.to_string() => format!("Arbeitsfläche {}", ws.id),
        None => format!("Arbeitsfläche {} („{}“)", ws.id, ws.name),
    }
}

/// Text of the `windows` tool.
pub fn describe_windows(clients: &[Client], monitors: &[Monitor]) -> String {
    if clients.is_empty() {
        return "Es ist kein Fenster offen.".into();
    }
    let mut sorted: Vec<&Client> = clients.iter().collect();
    sorted.sort_by_key(|c| (c.workspace.id <= 0, c.workspace.id, c.focus_history_id));
    let mut out = format!("{} Fenster offen:\n", clients.len());
    for c in sorted {
        let mut flags = Vec::new();
        if c.focus_history_id == 0 {
            flags.push("im Fokus".to_string());
        }
        if c.floating {
            flags.push("schwebend".into());
        }
        match c.fullscreen {
            1 => flags.push("maximiert".into()),
            2 => flags.push("Vollbild".into()),
            _ => {}
        }
        if c.grouped.len() > 1 {
            flags.push(format!(
                "in einer Gruppe mit {} Fenstern hintereinander{}",
                c.grouped.len(),
                if c.hidden { ", verdeckt" } else { ", vorne" }
            ));
        }
        let _ = writeln!(
            out,
            "- {} ({}) „{}“: {}, Bildschirm {}{}{} [Adresse {}]",
            c.short_class(),
            c.class,
            short_title(&c.title),
            ws_label(&c.workspace),
            monitor_name(monitors, c.monitor),
            if flags.is_empty() { "" } else { ", " },
            flags.join(", "),
            c.address
        );
    }
    out.trim_end().to_string()
}

/// Text of the `workspaces` tool.
pub fn describe_workspaces(
    workspaces: &[Workspace],
    monitors: &[Monitor],
    clients: &[Client],
) -> String {
    if workspaces.is_empty() {
        return "Keine Arbeitsflächen gefunden.".into();
    }
    let mut sorted: Vec<&Workspace> = workspaces.iter().collect();
    sorted.sort_by_key(|w| (w.id <= 0, w.id, w.name.clone()));
    let focused_monitor = monitors.iter().find(|m| m.focused);
    let mut out = String::new();
    for w in sorted {
        let visible = monitors.iter().any(|m| {
            m.active_workspace.name == w.name
                || m.special_workspace
                    .as_ref()
                    .is_some_and(|s| !s.name.is_empty() && s.name == w.name)
        });
        let active = focused_monitor.is_some_and(|m| m.active_workspace.name == w.name);
        let mut flags = Vec::new();
        if active {
            flags.push("aktiv, hier ist der Mensch");
        } else if visible {
            flags.push("sichtbar");
        }
        if w.hasfullscreen {
            flags.push("mit Vollbild");
        }
        let progs: Vec<&str> = clients
            .iter()
            .filter(|c| c.workspace.name == w.name)
            .map(|c| c.short_class())
            .collect();
        let _ = writeln!(
            out,
            "- {} auf Bildschirm {}{}: {} Fenster{}{}",
            ws_label(&WorkspaceRef {
                id: w.id,
                name: w.name.clone()
            }),
            w.monitor,
            if flags.is_empty() {
                String::new()
            } else {
                format!(" ({})", flags.join(", "))
            },
            w.windows,
            if progs.is_empty() {
                String::new()
            } else {
                format!(" ({})", progs.join(", "))
            },
            if w.lastwindowtitle.is_empty() {
                String::new()
            } else {
                format!(", zuletzt benutzt „{}“", short_title(&w.lastwindowtitle))
            }
        );
    }
    out.trim_end().to_string()
}

fn text_number(s: &str) -> Option<i64> {
    let t = s.trim();
    let t = t
        .strip_prefix("Arbeitsfläche")
        .or_else(|| t.strip_prefix("workspace"))
        .unwrap_or(t)
        .trim();
    if let Ok(n) = t.parse() {
        return Some(n);
    }
    const WORDS: &[&str] = &[
        "null", "eins", "zwei", "drei", "vier", "fuenf", "sechs", "sieben", "acht", "neun", "zehn",
    ];
    let f = names::fold_e(t);
    let f = if f == "ein" || f == "eine" {
        "eins".to_string()
    } else {
        f
    };
    WORDS.iter().position(|w| *w == f).map(|n| n as i64)
}

/// An existing workspace (for `arrange`). `None` and words like "hier" mean the active one.
pub fn resolve_workspace(
    arg: Option<&WorkspaceArg>,
    workspaces: &[Workspace],
    active: &Workspace,
) -> Result<WorkspaceRef, String> {
    let active_ref = WorkspaceRef {
        id: active.id,
        name: active.name.clone(),
    };
    let find_id = |n: i64| {
        workspaces
            .iter()
            .find(|w| w.id == n)
            .map(|w| WorkspaceRef {
                id: w.id,
                name: w.name.clone(),
            })
            .ok_or_else(|| format!("Auf Arbeitsfläche {n} ist gerade kein Fenster."))
    };
    match arg {
        None => Ok(active_ref),
        Some(WorkspaceArg::Number(n)) => find_id(*n),
        Some(WorkspaceArg::Text(t)) => {
            let f = fold(t);
            if f.is_empty() || CURRENT_WORDS.contains(&f.as_str()) {
                return Ok(active_ref);
            }
            if let Some(n) = text_number(t) {
                return find_id(n);
            }
            workspaces
                .iter()
                .find(|w| {
                    fold(&w.name) == f || fold(w.name.strip_prefix("special:").unwrap_or("")) == f
                })
                .map(|w| WorkspaceRef {
                    id: w.id,
                    name: w.name.clone(),
                })
                .ok_or_else(|| format!("Eine Arbeitsfläche „{t}“ gibt es nicht."))
        }
    }
}

/// A target workspace for moving a window (Lua selector, label). Numbers 1–99 may be empty.
pub fn target_workspace(
    arg: &WorkspaceArg,
    workspaces: &[Workspace],
) -> Result<(String, String), String> {
    let by_number = |n: i64| {
        if (1..=99).contains(&n) {
            Ok((n.to_string(), format!("Arbeitsfläche {n}")))
        } else {
            Err(format!(
                "Arbeitsfläche {n} geht nicht, bitte eine Zahl von 1 bis 99."
            ))
        }
    };
    match arg {
        WorkspaceArg::Number(n) => by_number(*n),
        WorkspaceArg::Text(t) => {
            if let Some(n) = text_number(t) {
                return by_number(n);
            }
            let f = fold(t);
            workspaces
                .iter()
                .find(|w| {
                    fold(&w.name) == f || fold(w.name.strip_prefix("special:").unwrap_or("")) == f
                })
                .map(|w| {
                    let r = WorkspaceRef {
                        id: w.id,
                        name: w.name.clone(),
                    };
                    (hypr::lua_ws(&r), ws_label(&r))
                })
                .ok_or_else(|| {
                    format!("Eine Arbeitsfläche „{t}“ gibt es nicht; bitte eine Nummer nennen.")
                })
        }
    }
}

fn label_window(c: &Client) -> String {
    format!("{} „{}“", c.short_class(), short_title(&c.title))
}

fn ambiguity(n: usize) -> &'static str {
    if n > 1 {
        " (von mehreren passenden das zuletzt benutzte)"
    } else {
        ""
    }
}

#[derive(Debug, Clone)]
pub struct Desktop {
    pub hypr: Hypr,
}

impl Desktop {
    pub fn new(hypr: Hypr) -> Self {
        Self { hypr }
    }

    pub async fn windows(&self) -> Result<String, String> {
        let clients = self.hypr.clients().await?;
        let monitors = self.hypr.monitors().await.unwrap_or_default();
        Ok(describe_windows(&clients, &monitors))
    }

    pub async fn workspaces(&self) -> Result<String, String> {
        let ws = self.hypr.workspaces().await?;
        let monitors = self.hypr.monitors().await.unwrap_or_default();
        let clients = self.hypr.clients().await.unwrap_or_default();
        Ok(describe_workspaces(&ws, &monitors, &clients))
    }

    pub async fn arrange(
        &self,
        mode: ArrangeMode,
        workspace: Option<&WorkspaceArg>,
        window: Option<&str>,
    ) -> Result<String, String> {
        let workspaces = self.hypr.workspaces().await?;
        let active = self.hypr.active_workspace().await?;
        let clients = self.hypr.clients().await?;
        let window = window.map(str::trim).filter(|w| !w.is_empty());
        // With a window and no workspace, arrange the window's workspace.
        let ws = match (workspace, window) {
            (None, Some(w)) if matches!(mode, ArrangeMode::Stacked | ArrangeMode::Tiled) => {
                names::resolve_window(&clients, w)?.0.workspace.clone()
            }
            _ => resolve_workspace(workspace, &workspaces, &active)?,
        };
        let on_ws: Vec<&Client> = clients
            .iter()
            .filter(|c| c.workspace.name == ws.name)
            .collect();
        match mode {
            ArrangeMode::Stacked => {
                let tiled = on_ws.iter().filter(|c| !c.floating).count();
                if tiled == 0 {
                    return Ok(format!(
                        "Auf {} ist kein Fenster zum Stapeln.",
                        ws_label(&ws)
                    ));
                }
                let size = self.hypr.lua(&hypr::stack_lua(&ws)).await?;
                Ok(format!(
                    "Auf {} liegen jetzt {} Fenster hintereinander (als Tabs, eins ist zu sehen); Alt+Tab blättert durch.",
                    ws_label(&ws),
                    size
                ))
            }
            ArrangeMode::Tiled => {
                let counts = self.hypr.lua(&hypr::tile_lua(&ws)).await?;
                let n: Vec<i64> = counts
                    .split_whitespace()
                    .filter_map(|s| s.parse().ok())
                    .collect();
                let (g, f, v) = (
                    n.first().copied().unwrap_or(0),
                    n.get(1).copied().unwrap_or(0),
                    n.get(2).copied().unwrap_or(0),
                );
                if g + f + v == 0 {
                    return Ok(format!(
                        "Die Fenster auf {} lagen schon nebeneinander, nichts geändert.",
                        ws_label(&ws)
                    ));
                }
                let mut parts = Vec::new();
                if g > 0 {
                    parts.push(format!("{g} Gruppe(n) aufgelöst"));
                }
                if f > 0 {
                    parts.push(format!("{f} schwebende(s) Fenster eingereiht"));
                }
                if v > 0 {
                    parts.push(format!("Vollbild bei {v} Fenster(n) beendet"));
                }
                Ok(format!(
                    "Die Fenster auf {} liegen wieder nebeneinander ({}).",
                    ws_label(&ws),
                    parts.join(", ")
                ))
            }
            ArrangeMode::Fullscreen | ArrangeMode::Float => {
                let (target, n) = match window {
                    Some(w) => names::resolve_window(&clients, w)?,
                    None => {
                        let last = workspaces
                            .iter()
                            .find(|w| w.name == ws.name)
                            .map(|w| w.lastwindow.clone())
                            .unwrap_or_default();
                        let c = on_ws
                            .iter()
                            .find(|c| c.address == last)
                            .or_else(|| on_ws.iter().min_by_key(|c| c.focus_history_id))
                            .ok_or_else(|| format!("Auf {} ist kein Fenster.", ws_label(&ws)))?;
                        (*c, 1)
                    }
                };
                if mode == ArrangeMode::Fullscreen {
                    if target.fullscreen == 2 {
                        return Ok(format!("{} ist schon im Vollbild.", label_window(target)));
                    }
                    self.hypr
                        .lua(&hypr::fullscreen_lua(&target.address))
                        .await?;
                    Ok(format!(
                        "{} ist jetzt im Vollbild{}.",
                        label_window(target),
                        ambiguity(n)
                    ))
                } else {
                    if target.floating {
                        return Ok(format!("{} schwebt schon.", label_window(target)));
                    }
                    self.hypr.lua(&hypr::float_lua(&target.address)).await?;
                    Ok(format!(
                        "{} schwebt jetzt über den anderen Fenstern{}.",
                        label_window(target),
                        ambiguity(n)
                    ))
                }
            }
        }
    }

    pub async fn focus(&self, window: &str) -> Result<String, String> {
        let clients = self.hypr.clients().await?;
        let (c, n) = names::resolve_window(&clients, window)?;
        self.hypr.lua(&hypr::focus_lua(&c.address)).await?;
        Ok(format!(
            "{} hat jetzt den Fokus ({}){}.",
            label_window(c),
            ws_label(&c.workspace),
            ambiguity(n)
        ))
    }

    pub async fn move_to_workspace(
        &self,
        window: &str,
        workspace: &WorkspaceArg,
    ) -> Result<String, String> {
        let clients = self.hypr.clients().await?;
        let workspaces = self.hypr.workspaces().await?;
        let (c, n) = names::resolve_window(&clients, window)?;
        let (sel, label) = target_workspace(workspace, &workspaces)?;
        if sel == c.workspace.id.to_string() || sel == hypr::lua_str(&c.workspace.name) {
            return Ok(format!("{} ist schon auf {label}.", label_window(c)));
        }
        self.hypr.lua(&hypr::move_lua(&c.address, &sel)).await?;
        Ok(format!(
            "{} ist jetzt auf {label} (vorher {}){}; der Mensch bleibt, wo er ist.",
            label_window(c),
            ws_label(&c.workspace),
            ambiguity(n)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: i64) -> Workspace {
        Workspace {
            id,
            name: id.to_string(),
            monitor: "DP-2".into(),
            windows: 1,
            hasfullscreen: false,
            lastwindow: String::new(),
            lastwindowtitle: String::new(),
        }
    }

    #[test]
    fn workspace_words() {
        let all = vec![ws(1), ws(2), ws(3)];
        let active = ws(2);
        assert_eq!(resolve_workspace(None, &all, &active).unwrap().id, 2);
        assert_eq!(
            resolve_workspace(Some(&WorkspaceArg::Text("hier".into())), &all, &active)
                .unwrap()
                .id,
            2
        );
        assert_eq!(
            resolve_workspace(Some(&WorkspaceArg::Number(3)), &all, &active)
                .unwrap()
                .id,
            3
        );
        assert_eq!(
            resolve_workspace(Some(&WorkspaceArg::Text("drei".into())), &all, &active)
                .unwrap()
                .id,
            3
        );
        assert_eq!(
            resolve_workspace(
                Some(&WorkspaceArg::Text("Arbeitsfläche 1".into())),
                &all,
                &active
            )
            .unwrap()
            .id,
            1
        );
        assert!(resolve_workspace(Some(&WorkspaceArg::Number(7)), &all, &active).is_err());
        assert_eq!(
            target_workspace(&WorkspaceArg::Number(7), &all).unwrap().0,
            "7"
        );
        assert_eq!(
            target_workspace(&WorkspaceArg::Text("fünf".into()), &all)
                .unwrap()
                .0,
            "5"
        );
        assert!(target_workspace(&WorkspaceArg::Number(0), &all).is_err());
        assert!(target_workspace(&WorkspaceArg::Text("Mond".into()), &all).is_err());
    }

    #[test]
    fn workspace_arg_from_json() {
        let a: WorkspaceArg = serde_json::from_str("3").unwrap();
        assert!(matches!(a, WorkspaceArg::Number(3)));
        let a: WorkspaceArg = serde_json::from_str("\"3\"").unwrap();
        assert!(matches!(a, WorkspaceArg::Text(_)));
    }
}
