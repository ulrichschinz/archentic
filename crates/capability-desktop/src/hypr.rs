//! Hyprland through `hyprctl`. Reading uses `hyprctl -j …`; changes run as Lua through
//! `hyprctl repl <code>` (Hyprland ≥ 0.55 with a Lua config: `hyprctl dispatch X` is only a
//! shorthand for `return hl.dispatch(X)`, a chunk of Lua can do several steps at once).
//! Every value that goes into Lua comes from Hyprland itself (addresses) or is quoted with
//! [`lua_str`], so a window title can never become code.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use tokio::net::UnixStream;

use crate::run::run_env;

const TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const SIGNATURE_VAR: &str = "HYPRLAND_INSTANCE_SIGNATURE";
const DISPLAY_VAR: &str = "WAYLAND_DISPLAY";

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct WorkspaceRef {
    /// Missing for an empty `specialWorkspace` of a monitor.
    #[serde(default)]
    pub id: i64,
    pub name: String,
}

impl WorkspaceRef {
    /// Special workspaces lie over the normal one of a screen (scratchpads).
    pub fn is_special(&self) -> bool {
        self.name.starts_with("special:")
    }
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
        run_env(&self.bin, args, &session_env().await, TIMEOUT).await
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
/// Hyprland instance and its Wayland display, also when the service started before the session
/// put them into the systemd user environment or has outlived the Hyprland it started with.
/// Looked up anew on every call, never cached.
pub async fn session_env() -> Vec<(&'static str, String)> {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return Vec::new();
    };
    session_env_in(
        Path::new(&runtime),
        std::env::var(SIGNATURE_VAR).ok().as_deref(),
        std::env::var(DISPLAY_VAR).ok().as_deref(),
    )
    .await
}

async fn session_env_in(
    runtime: &Path,
    env_signature: Option<&str>,
    env_display: Option<&str>,
) -> Vec<(&'static str, String)> {
    let hypr_dir = runtime.join("hypr");
    let signature = pick_signature(&hypr_dir, env_signature).await;
    let own_display = signature
        .as_deref()
        .and_then(|s| instance_display(&hypr_dir.join(s)));
    let display = pick_display(runtime, own_display.as_deref(), env_display).await;
    let mut env = Vec::new();
    env.extend(signature.map(|s| (SIGNATURE_VAR, s)));
    env.extend(display.map(|d| (DISPLAY_VAR, d)));
    env
}

/// Whether a program listens on this Unix socket. The file alone proves nothing: it stays behind
/// when a compositor dies. The connection is closed at once, because Hyprland waits for the
/// request of a client it has accepted.
async fn listening(socket: &Path) -> bool {
    match tokio::time::timeout(PROBE_TIMEOUT, UnixStream::connect(socket)).await {
        Ok(Ok(_)) => true,
        // The queue is full: somebody listens but is busy.
        Ok(Err(e)) => e.kind() == ErrorKind::WouldBlock,
        Err(_) => false,
    }
}

/// The Wayland display of a Hyprland instance: second line of its `hyprland.lock` (after the pid).
fn instance_display(instance_dir: &Path) -> Option<String> {
    let lock = std::fs::read_to_string(instance_dir.join("hyprland.lock")).ok()?;
    let display = lock.lines().nth(1)?.trim();
    (!display.is_empty()).then(|| display.to_string())
}

/// The first display somebody listens on: the instance's own one, the one from the environment,
/// then every `wayland-<n>`. `None`: no display is alive, the environment stays as it is.
async fn pick_display(runtime: &Path, own: Option<&str>, from_env: Option<&str>) -> Option<String> {
    let known = [own, from_env].into_iter().flatten().map(str::to_string);
    for name in known.chain(wayland_displays(runtime)) {
        // An absolute WAYLAND_DISPLAY replaces the runtime dir in `join`.
        if !name.is_empty() && listening(&runtime.join(&name)).await {
            return Some(name);
        }
    }
    None
}

/// The names `wayland-<n>` in the runtime dir, lowest number first.
fn wayland_displays(runtime: &Path) -> Vec<String> {
    let mut numbers: Vec<u32> = std::fs::read_dir(runtime)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            name.to_str()?.strip_prefix("wayland-")?.parse().ok()
        })
        .collect();
    numbers.sort_unstable();
    numbers.iter().map(|n| format!("wayland-{n}")).collect()
}

/// The running Hyprland's instance signature: the one from the environment while something
/// listens on its socket, otherwise the newest `<hypr_dir>/<signature>/` that is alive. Without
/// a live one the environment's value stays, so hyprctl can say what is wrong.
async fn pick_signature(hypr_dir: &Path, from_env: Option<&str>) -> Option<String> {
    let from_env = from_env.filter(|s| !s.is_empty());
    let socket = |sig: &str| hypr_dir.join(sig).join(".socket.sock");
    if let Some(s) = from_env
        && listening(&socket(s)).await
    {
        return Some(s.to_string());
    }
    let mut instances: Vec<_> = std::fs::read_dir(hypr_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.file_name())))
        .collect();
    instances.sort_unstable_by(|a, b| b.cmp(a));
    for (_, name) in instances {
        let name = name.to_string_lossy();
        if listening(&socket(&name)).await {
            return Some(name.to_string());
        }
    }
    from_env.map(str::to_string)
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

/// A workspace for Lua: normal workspaces by id, special ones by name. A named workspace without
/// a usable id needs the `name:` prefix, a bare name is no valid selector.
pub fn lua_ws(ws: &WorkspaceRef) -> String {
    if ws.id > 0 {
        ws.id.to_string()
    } else if ws.is_special() {
        lua_str(&ws.name)
    } else {
        lua_str(&format!("name:{}", ws.name))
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

/// Shows a workspace on its screen and focuses it; an empty number is created.
pub fn switch_lua(ws: &WorkspaceRef) -> String {
    format!(
        r#"hl.dispatch(hl.dsp.focus({{ workspace = {ws} }}))
return "ok""#,
        ws = lua_ws(ws)
    )
}

/// Closes the special workspace that covers the focused screen, if there is one.
pub fn hide_special_lua() -> &'static str {
    r#"local s = hl.get_active_special_workspace()
if s ~= nil then
  local name = s.name:gsub("^special:", "")
  hl.dispatch(hl.dsp.workspace.toggle_special(name))
end
return "ok""#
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
        let named = WorkspaceRef {
            id: -1337,
            name: "mu\"sik".into(),
        };
        assert_eq!(lua_ws(&named), r#""name:mu\"sik""#);
    }

    #[test]
    fn client_json_parses() {
        let j = r#"[{"address":"0x1","class":"com.mitchellh.ghostty","title":"t","workspace":{"id":1,"name":"1"},
            "monitor":0,"floating":false,"fullscreen":0,"grouped":[],"focusHistoryID":0,"pid":5,"mapped":true,"hidden":false}]"#;
        let c: Vec<Client> = serde_json::from_str(j).unwrap();
        assert_eq!(c[0].short_class(), "ghostty");
        assert_eq!(c[0].focus_history_id, 0);
    }

    /// A socket file nobody listens on, as a dead compositor leaves it behind.
    fn stale_socket(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        drop(std::os::unix::net::UnixListener::bind(path).unwrap());
        assert!(path.exists());
    }

    fn live_socket(path: &Path) -> std::os::unix::net::UnixListener {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::net::UnixListener::bind(path).unwrap()
    }

    fn set_age(dir: &Path, secs: u64) {
        let t = std::time::SystemTime::now() - Duration::from_secs(secs);
        std::fs::File::open(dir).unwrap().set_modified(t).unwrap();
    }

    #[tokio::test]
    async fn socket_liveness() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(!listening(&d.join("missing")).await);
        std::fs::write(d.join("file"), "").unwrap();
        assert!(!listening(&d.join("file")).await);
        stale_socket(&d.join("stale"));
        assert!(!listening(&d.join("stale")).await);
        let _live = live_socket(&d.join("live"));
        assert!(listening(&d.join("live")).await);
    }

    /// A Hyprland that hangs and no longer accepts: the probe must come back at once.
    #[tokio::test]
    async fn full_queue_does_not_hang() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("busy");
        let socket = tokio::net::UnixSocket::new_stream().unwrap();
        socket.bind(&path).unwrap();
        let _listener = socket.listen(0).unwrap();
        let mut waiting = Vec::new();
        let full = loop {
            match UnixStream::connect(&path).await {
                Ok(s) if waiting.len() < 100 => waiting.push(s),
                Ok(_) => panic!("the queue never fills"),
                Err(e) => break e,
            }
        };
        assert_eq!(full.kind(), ErrorKind::WouldBlock);
        let start = std::time::Instant::now();
        assert!(listening(&path).await);
        assert!(start.elapsed() < PROBE_TIMEOUT);
    }

    #[tokio::test]
    async fn signature_of_the_running_hyprland() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path();
        assert_eq!(pick_signature(h, None).await, None);
        // nothing alive: the environment's value stays
        assert_eq!(
            pick_signature(h, Some("gone")).await.as_deref(),
            Some("gone")
        );

        // Hyprland restarted: the old socket file is still there, nobody listens
        stale_socket(&h.join("old/.socket.sock"));
        let first = live_socket(&h.join("first/.socket.sock"));
        assert_eq!(
            pick_signature(h, Some("old")).await.as_deref(),
            Some("first")
        );

        // several live ones: the newest, but the environment's instance while it is alive;
        // a stale one never wins, however new it is
        let _second = live_socket(&h.join("second/.socket.sock"));
        set_age(&h.join("first"), 200);
        set_age(&h.join("second"), 100);
        set_age(&h.join("old"), 0);
        assert_eq!(pick_signature(h, None).await.as_deref(), Some("second"));
        assert_eq!(
            pick_signature(h, Some("old")).await.as_deref(),
            Some("second")
        );
        assert_eq!(
            pick_signature(h, Some("first")).await.as_deref(),
            Some("first")
        );
        drop(first);
        assert_eq!(
            pick_signature(h, Some("first")).await.as_deref(),
            Some("second")
        );
    }

    #[test]
    fn wayland_names() {
        let dir = tempfile::tempdir().unwrap();
        assert!(wayland_displays(dir.path()).is_empty());
        for n in [
            "wayland-10",
            "wayland-2",
            "wayland-1.lock",
            "wayland-1-awww-daemon.sock",
            "wayland-1",
        ] {
            std::fs::write(dir.path().join(n), "").unwrap();
        }
        assert_eq!(
            wayland_displays(dir.path()),
            ["wayland-1", "wayland-2", "wayland-10"]
        );
    }

    #[tokio::test]
    async fn session_env_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        assert!(session_env_in(r, None, None).await.is_empty());

        stale_socket(&r.join("hypr/old/.socket.sock"));
        std::fs::write(r.join("hypr/old/hyprland.lock"), "11\nwayland-1\n").unwrap();
        stale_socket(&r.join("wayland-1"));
        let _hypr = live_socket(&r.join("hypr/new/.socket.sock"));
        std::fs::write(r.join("hypr/new/hyprland.lock"), "22\nwayland-3\n").unwrap();
        // another compositor's display, alive as well
        let _other = live_socket(&r.join("wayland-2"));
        let own = live_socket(&r.join("wayland-3"));
        let env = |d: &str| {
            vec![
                (SIGNATURE_VAR, "new".to_string()),
                (DISPLAY_VAR, d.to_string()),
            ]
        };
        // the display belongs to the instance, whatever the service's environment says
        for old in [Some("wayland-1"), Some("wayland-2"), None] {
            assert_eq!(
                session_env_in(r, Some("old"), old).await,
                env("wayland-3"),
                "{old:?}"
            );
        }
        drop(own);
        assert_eq!(
            session_env_in(r, Some("old"), Some("wayland-1")).await,
            env("wayland-2")
        );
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
