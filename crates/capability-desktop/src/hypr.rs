//! Hyprland through `hyprctl`. Reading uses `hyprctl -j …`; changes run as Lua through
//! `hyprctl repl <code>` (Hyprland ≥ 0.55 with a Lua config: `hyprctl dispatch X` is only a
//! shorthand for `return hl.dispatch(X)`, a chunk of Lua can do several steps at once).
//! Every value that goes into Lua comes from Hyprland itself (addresses) or is quoted with
//! [`lua_str`], so a window title can never become code.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;

use crate::run::run_env;

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct WorkspaceRef {
    /// Missing for an empty `specialWorkspace` of a monitor.
    #[serde(default)]
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub address: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    pub workspace: WorkspaceRef,
    #[serde(default)]
    pub monitor: i64,
    #[serde(default)]
    pub floating: bool,
    /// 0 none, 1 maximized, 2 fullscreen.
    #[serde(default)]
    pub fullscreen: i64,
    #[serde(default)]
    pub grouped: Vec<String>,
    #[serde(default, rename = "focusHistoryID")]
    pub focus_history_id: i64,
    #[serde(default)]
    pub pid: i64,
    #[serde(default = "yes")]
    pub mapped: bool,
    #[serde(default)]
    pub hidden: bool,
}

fn yes() -> bool {
    true
}

impl Client {
    /// Class without a reverse domain prefix: `com.mitchellh.ghostty` → `ghostty`.
    pub fn short_class(&self) -> &str {
        self.class.rsplit('.').next().unwrap_or(&self.class)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    /// Special workspaces have no id in `hyprctl -j` (Hyprland 0.57); compare by name.
    #[serde(default)]
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub monitor: String,
    #[serde(default)]
    pub windows: i64,
    #[serde(default)]
    pub hasfullscreen: bool,
    #[serde(default)]
    pub lastwindow: String,
    #[serde(default)]
    pub lastwindowtitle: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub focused: bool,
    pub active_workspace: WorkspaceRef,
    #[serde(default)]
    pub special_workspace: Option<WorkspaceRef>,
}

#[derive(Debug, Clone)]
pub struct Hypr {
    pub bin: PathBuf,
}

impl Hypr {
    pub fn new(bin: PathBuf) -> Self {
        Self { bin }
    }

    /// `hyprctl` with the instance signature of the running Hyprland. The service starts with the
    /// session (archentic.target) and may live longer than one Hyprland: the signature is looked
    /// up on every call instead of trusting the environment the service was started with.
    async fn ctl(&self, args: &[&str]) -> Result<String, String> {
        run_env(&self.bin, args, &session_env(), TIMEOUT).await
    }

    async fn json<T: for<'de> Deserialize<'de>>(&self, what: &str) -> Result<T, String> {
        let out = self.ctl(&["-j", what]).await?;
        serde_json::from_str(&out)
            .map_err(|e| format!("unexpected answer of hyprctl -j {what}: {e}"))
    }

    pub async fn clients(&self) -> Result<Vec<Client>, String> {
        let mut c: Vec<Client> = self.json("clients").await?;
        c.retain(|c| c.mapped && !c.workspace.name.is_empty());
        Ok(c)
    }

    pub async fn workspaces(&self) -> Result<Vec<Workspace>, String> {
        self.json("workspaces").await
    }

    pub async fn monitors(&self) -> Result<Vec<Monitor>, String> {
        self.json("monitors").await
    }

    pub async fn active_workspace(&self) -> Result<Workspace, String> {
        self.json("activeworkspace").await
    }

    /// Runs a chunk of Lua inside Hyprland and returns what it returned.
    pub async fn lua(&self, code: &str) -> Result<String, String> {
        let out = self.ctl(&["repl", code]).await?;
        match out.strip_prefix("error:") {
            Some(e) => Err(format!("Hyprland: {}", e.trim())),
            None => Ok(out.trim().to_string()),
        }
    }
}

/// Environment for programs that talk to the running desktop (hyprctl, theme): the current
/// Hyprland instance and the Wayland display, also when the service started before the session
/// put them into the systemd user environment.
pub fn session_env() -> Vec<(&'static str, String)> {
    let mut env = Vec::new();
    if let Some(sig) = instance_signature() {
        env.push(("HYPRLAND_INSTANCE_SIGNATURE", sig));
    }
    if std::env::var_os("WAYLAND_DISPLAY").is_none()
        && let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
        && let Some(display) = wayland_display(Path::new(&runtime))
    {
        env.push(("WAYLAND_DISPLAY", display));
    }
    env
}

fn wayland_display(runtime: &Path) -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(runtime)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| {
            n.strip_prefix("wayland-")
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    names.sort();
    names.into_iter().next()
}

/// The running Hyprland's instance signature: the one from the environment while its socket
/// exists, otherwise the newest `$XDG_RUNTIME_DIR/hypr/<signature>/` with a socket.
pub fn instance_signature() -> Option<String> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    pick_signature(
        &Path::new(&runtime).join("hypr"),
        std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().as_deref(),
    )
}

fn pick_signature(hypr_dir: &Path, from_env: Option<&str>) -> Option<String> {
    let alive = |sig: &str| hypr_dir.join(sig).join(".socket.sock").exists();
    if let Some(s) = from_env.filter(|s| !s.is_empty() && alive(s)) {
        return Some(s.to_string());
    }
    std::fs::read_dir(hypr_dir)
        .ok()?
        .flatten()
        .filter(|e| alive(&e.file_name().to_string_lossy()))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.file_name())))
        .max()
        .map(|(_, n)| n.to_string_lossy().to_string())
        .or_else(|| from_env.map(str::to_string))
}

/// A Lua string literal for any text.
pub fn lua_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\{}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A workspace for Lua: normal workspaces by id, special ones by name.
pub fn lua_ws(ws: &WorkspaceRef) -> String {
    if ws.id > 0 {
        ws.id.to_string()
    } else {
        lua_str(&ws.name)
    }
}

fn lua_win(address: &str) -> String {
    format!("hl.get_window({})", lua_str(&format!("address:{address}")))
}

/// All tiled windows of the workspace into one group (tabs): only one is visible, the others
/// wait behind it. Like the `$mod+S`/`$mod+W` binds in keybinds.lua. Returns the group size.
pub fn stack_lua(ws: &WorkspaceRef) -> String {
    format!(
        r#"local wins = hl.get_workspace_windows({ws})
local lead = nil
for _, w in ipairs(wins) do if not w.floating and w.group ~= nil then lead = w break end end
if lead == nil then
  for _, w in ipairs(wins) do if not w.floating then lead = w break end end
  if lead == nil then return "0" end
  hl.dispatch(hl.dsp.group.toggle({{ window = lead }}))
end
local g = lead.group
if g == nil then return "0" end
for _, o in ipairs(wins) do
  if not o.floating and o.group == nil then g:add(o) end
end
return tostring(g.size)"#,
        ws = lua_ws(ws)
    )
}

/// Undoes groups, floating and fullscreen on the workspace: all windows side by side again.
/// Returns "groups floats fullscreens".
pub fn tile_lua(ws: &WorkspaceRef) -> String {
    format!(
        r#"local groups, floats, fulls = 0, 0, 0
for _, w in ipairs(hl.get_workspace_windows({ws})) do
  if w.fullscreen ~= nil and w.fullscreen ~= 0 then
    hl.dispatch(hl.dsp.window.fullscreen({{ mode = "fullscreen", action = "unset", window = w }}))
    fulls = fulls + 1
  end
  if w.group ~= nil then
    hl.dispatch(hl.dsp.group.toggle({{ window = w }}))
    groups = groups + 1
  end
  if w.floating then
    hl.dispatch(hl.dsp.window.float({{ action = "disable", window = w }}))
    floats = floats + 1
  end
end
return groups .. " " .. floats .. " " .. fulls"#,
        ws = lua_ws(ws)
    )
}

pub fn fullscreen_lua(address: &str) -> String {
    format!(
        r#"local w = {win}
if w == nil then error("window is gone") end
hl.dispatch(hl.dsp.window.fullscreen({{ mode = "fullscreen", action = "set", window = w }}))
return "ok""#,
        win = lua_win(address)
    )
}

pub fn float_lua(address: &str) -> String {
    format!(
        r#"local w = {win}
if w == nil then error("window is gone") end
hl.dispatch(hl.dsp.window.float({{ action = "enable", window = w }}))
return "ok""#,
        win = lua_win(address)
    )
}

pub fn focus_lua(address: &str) -> String {
    format!(
        r#"local w = {win}
if w == nil then error("window is gone") end
hl.dispatch(hl.dsp.focus({{ window = w }}))
return "ok""#,
        win = lua_win(address)
    )
}

/// Moves the window without following it (the person stays where they are).
pub fn move_lua(address: &str, ws: &str) -> String {
    format!(
        r#"local w = {win}
if w == nil then error("window is gone") end
hl.dispatch(hl.dsp.window.move({{ workspace = {ws}, window = w, follow = false }}))
return "ok""#,
        win = lua_win(address)
    )
}

/// Maximizes (`set`) or restores the given windows: a resize that makes GTK apps re-read the
/// text scale.
pub fn maximize_lua(addresses: &[String], set: bool) -> String {
    let list = addresses
        .iter()
        .map(|a| lua_str(&format!("address:{a}")))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"local n = 0
for _, sel in ipairs({{ {list} }}) do
  local w = hl.get_window(sel)
  if w ~= nil then
    hl.dispatch(hl.dsp.window.fullscreen({{ mode = "maximized", action = "{action}", window = w }}))
    n = n + 1
  end
end
return tostring(n)"#,
        action = if set { "set" } else { "unset" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_strings_are_quoted() {
        assert_eq!(lua_str(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(lua_str("x\ny]]"), "\"x\\ny]]\"");
        assert_eq!(lua_str("\u{1}"), "\"\\1\"");
    }

    #[test]
    fn workspace_selector() {
        let ws = WorkspaceRef {
            id: 3,
            name: "3".into(),
        };
        assert_eq!(lua_ws(&ws), "3");
        let sp = WorkspaceRef {
            id: -98,
            name: "special:magic".into(),
        };
        assert_eq!(lua_ws(&sp), "\"special:magic\"");
    }

    #[test]
    fn client_json_parses() {
        let j = r#"[{"address":"0x1","class":"com.mitchellh.ghostty","title":"t","workspace":{"id":1,"name":"1"},
            "monitor":0,"floating":false,"fullscreen":0,"grouped":[],"focusHistoryID":0,"pid":5,"mapped":true,"hidden":false}]"#;
        let c: Vec<Client> = serde_json::from_str(j).unwrap();
        assert_eq!(c[0].short_class(), "ghostty");
        assert_eq!(c[0].focus_history_id, 0);
    }

    #[test]
    fn wayland_socket_found() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(wayland_display(dir.path()), None);
        for n in ["wayland-1.lock", "wayland-1-awww-daemon.sock", "wayland-1"] {
            std::fs::write(dir.path().join(n), "").unwrap();
        }
        assert_eq!(wayland_display(dir.path()).as_deref(), Some("wayland-1"));
    }

    #[test]
    fn signature_of_the_running_hyprland() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path();
        assert_eq!(pick_signature(h, None), None);
        std::fs::create_dir_all(h.join("old")).unwrap();
        assert_eq!(pick_signature(h, Some("gone")).as_deref(), Some("gone"));
        std::fs::create_dir_all(h.join("new")).unwrap();
        std::fs::write(h.join("new/.socket.sock"), "").unwrap();
        // the environment names a dead instance: take the live one
        assert_eq!(pick_signature(h, Some("old")).as_deref(), Some("new"));
        assert_eq!(pick_signature(h, None).as_deref(), Some("new"));
        std::fs::write(h.join("old/.socket.sock"), "").unwrap();
        assert_eq!(pick_signature(h, Some("old")).as_deref(), Some("old"));
    }

    /// As Hyprland 0.57 prints them: special workspaces and empty special slots have no id.
    #[test]
    fn special_workspaces_parse() {
        let ws = r#"[{"address":"special:archtest","type":"special","name":"special:archtest","monitor":"DP-2",
            "monitorID":0,"windows":1,"hasfullscreen":false,"lastwindow":"0x0","lastwindowtitle":"",
            "ispersistent":false,"tiledLayout":"dwindle"}]"#;
        let w: Vec<Workspace> = serde_json::from_str(ws).unwrap();
        assert_eq!((w[0].id, w[0].name.as_str()), (0, "special:archtest"));
        let m = r#"[{"id":0,"name":"DP-2","focused":true,"activeWorkspace":{"address":"1","id":1,"type":"normal","name":"1"},
            "specialWorkspace":{"address":"","type":"","name":""}}]"#;
        let m: Vec<Monitor> = serde_json::from_str(m).unwrap();
        assert_eq!(m[0].active_workspace.id, 1);
        let c = r#"[{"address":"0x2","class":"kitty","title":"t","workspace":{"address":"special:archtest","type":"special","name":"special:archtest"}}]"#;
        let c: Vec<Client> = serde_json::from_str(c).unwrap();
        assert_eq!(lua_ws(&c[0].workspace), "\"special:archtest\"");
    }
}
