//! The desktop MCP server end to end, against fake hyprctl/theme/gsettings/kill programs and
//! files in a temp dir (nothing on the real desktop changes).

use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use archentic_desktop::{Server, config::Config};
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::StreamableHttpClientTransport,
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
};

const CLIENTS: &str = r#"[
 {"address":"0xg1","class":"com.mitchellh.ghostty","title":"machine: archentic","workspace":{"id":1,"name":"1"},"monitor":0,"floating":false,"fullscreen":0,"grouped":[],"focusHistoryID":0,"pid":100,"mapped":true,"hidden":false},
 {"address":"0xc1","class":"google-chrome","title":"DER SPIEGEL - Google Chrome","workspace":{"id":1,"name":"1"},"monitor":0,"floating":false,"fullscreen":0,"grouped":[],"focusHistoryID":2,"pid":101,"mapped":true,"hidden":false},
 {"address":"0xb1","class":"brave-browser","title":"Neuer Tab - Brave","workspace":{"id":2,"name":"2"},"monitor":1,"floating":false,"fullscreen":0,"grouped":[],"focusHistoryID":1,"pid":102,"mapped":true,"hidden":false}
]"#;
const WORKSPACES: &str = r#"[
 {"id":1,"name":"1","monitor":"DP-2","windows":2,"hasfullscreen":false,"lastwindow":"0xg1","lastwindowtitle":"machine: archentic"},
 {"id":2,"name":"2","monitor":"HDMI-A-1","windows":1,"hasfullscreen":false,"lastwindow":"0xb1","lastwindowtitle":"Neuer Tab - Brave"}
]"#;
const ACTIVE: &str = r#"{"id":1,"name":"1","monitor":"DP-2","windows":2,"hasfullscreen":false,"lastwindow":"0xg1","lastwindowtitle":"machine: archentic"}"#;
const MONITORS: &str = r#"[
 {"id":0,"name":"DP-2","focused":true,"activeWorkspace":{"id":1,"name":"1"},"specialWorkspace":{"address":"","type":"","name":""}},
 {"id":1,"name":"HDMI-A-1","focused":false,"activeWorkspace":{"id":2,"name":"2"},"specialWorkspace":{"address":"","type":"","name":""}}
]"#;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new(settings: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for sub in [
            "bin",
            "hypr",
            "proc/100",
            "proc/555",
            "brave/Default",
            "ghostty",
            "archentic",
        ] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        std::fs::write(d.join("hypr/clients.json"), CLIENTS).unwrap();
        std::fs::write(d.join("hypr/workspaces.json"), WORKSPACES).unwrap();
        std::fs::write(d.join("hypr/activeworkspace.json"), ACTIVE).unwrap();
        std::fs::write(d.join("hypr/monitors.json"), MONITORS).unwrap();
        let root = d.display();
        script(
            &d.join("bin/hyprctl"),
            &format!(
                r#"D="{root}"
case "$1" in
  -j) cat "$D/hypr/$2.json" ;;
  repl) printf '%s\n----\n' "$2" >> "$D/lua.log"
        case "$2" in
          *'hl.dsp.focus({{ workspace'*) if [ -f "$D/hypr/after-switch.json" ]; then cp "$D/hypr/after-switch.json" "$D/hypr/monitors.json"; fi ;;
          *'toggle_special'*) cp "$D/hypr/after-hide.json" "$D/hypr/monitors.json" ;;
        esac
        case "$2" in *'tostring(g.size)'*) echo 2 ;; *'groups .. " "'*) echo "1 0 0" ;; *'tostring(n)'*) echo 1 ;; *) echo ok ;; esac ;;
  *) echo "unknown" >&2; exit 1 ;;
esac"#
            ),
        );
        std::fs::write(d.join("gtk"), "1.0\n").unwrap();
        script(
            &d.join("bin/gsettings"),
            &format!(
                r#"D="{root}"
case "$1" in
  get) cat "$D/gtk" ;;
  set) echo "$4" > "$D/gtk" ;;
esac"#
            ),
        );
        std::fs::write(d.join("theme.cur"), "wanderer").unwrap();
        script(
            &d.join("bin/theme"),
            &format!(
                r#"D="{root}"
cur=$(cat "$D/theme.cur")
case "$1" in
  list) for t in arkon sol space-jet wanderer; do if [ "$t" = "$cur" ]; then echo "* $t"; else echo "  $t"; fi; done ;;
  current) echo "$cur" ;;
  set) case "$2" in arkon|sol|space-jet|wanderer) echo "$2" > "$D/theme.cur" ;; *) echo "unknown" >&2; exit 1 ;; esac ;;
esac"#
            ),
        );
        script(
            &d.join("bin/kill"),
            &format!(r#"echo "$*" >> "{root}/kill.log""#),
        );
        std::fs::write(d.join("proc/100/comm"), "ghostty\n").unwrap();
        std::fs::write(d.join("proc/555/comm"), "brave\n").unwrap();
        std::fs::write(
            d.join("ghostty/config"),
            "font-family = X\nfont-size = 12\nconfig-file = ?theme.conf\n",
        )
        .unwrap();
        std::fs::write(
            d.join("brave/Default/Preferences"),
            r#"{"browser":{"a":1}}"#,
        )
        .unwrap();
        std::fs::write(
            d.join("archentic/shell.toml"),
            "# shell strip\nheight = 40\n",
        )
        .unwrap();
        std::fs::write(d.join("archentic/desktop.toml"), settings).unwrap();
        Self { dir }
    }

    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    fn read(&self, p: &str) -> String {
        std::fs::read_to_string(self.path(p)).unwrap_or_default()
    }

    fn config(&self) -> Config {
        let d = self.dir.path();
        let p = |s: &str| d.join(s).display().to_string();
        let env: HashMap<&str, String> = [
            ("HOME", p("home")),
            ("ARCHENTIC_DESKTOP_HYPRCTL", p("bin/hyprctl")),
            ("ARCHENTIC_DESKTOP_THEME", p("bin/theme")),
            ("ARCHENTIC_DESKTOP_GSETTINGS", p("bin/gsettings")),
            ("ARCHENTIC_DESKTOP_KILL", p("bin/kill")),
            ("ARCHENTIC_DESKTOP_GHOSTTY_CONFIG", p("ghostty/config")),
            ("ARCHENTIC_DESKTOP_BRAVE_DIR", p("brave")),
            ("ARCHENTIC_DESKTOP_SHELL_CONFIG", p("archentic/shell.toml")),
            ("ARCHENTIC_DESKTOP_BASE_FILE", p("data/desktop-base.json")),
            ("ARCHENTIC_DESKTOP_PROC", p("proc")),
            ("ARCHENTIC_DESKTOP_CONFIG", p("archentic/desktop.toml")),
        ]
        .into();
        Config::from_lookup(|k| env.get(k).cloned(), Some("127.0.0.1:0".into())).unwrap()
    }
}

struct Running {
    client: RunningService<RoleClient, ()>,
    addr: std::net::SocketAddr,
    stop: Option<oneshot::Sender<()>>,
}

impl Running {
    async fn start(fake: &Fake) -> Self {
        let server = Server::bind(fake.config()).await.unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(server.serve(async move {
            let _ = rx.await;
        }));
        let client = ()
            .serve(StreamableHttpClientTransport::from_uri(format!(
                "http://{addr}/mcp"
            )))
            .await
            .expect("mcp client connects");
        Self {
            client,
            addr,
            stop: Some(tx),
        }
    }

    /// Calls a tool; returns (is_error, text).
    async fn call(&self, tool: &'static str, args: serde_json::Value) -> (bool, String) {
        let mut p = CallToolRequestParams::new(tool);
        if let serde_json::Value::Object(map) = args {
            p = p.with_arguments(map);
        }
        let r = self.client.call_tool(p).await.expect("tool call");
        let text = r
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        (r.is_error.unwrap_or(false), text)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

#[tokio::test]
async fn tools_and_windows() {
    let fake = Fake::new("");
    let r = Running::start(&fake).await;
    let mut names: Vec<String> = r
        .client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "arrange",
            "focus",
            "move_to_workspace",
            "switch_workspace",
            "text_scale",
            "text_scale_set",
            "theme_set",
            "themes",
            "windows",
            "workspaces"
        ]
    );

    let (err, text) = r.call("windows", json!({})).await;
    assert!(!err, "{text}");
    assert!(text.starts_with("3 Fenster offen"), "{text}");
    assert!(text.contains("ghostty (com.mitchellh.ghostty) „machine: archentic“: Arbeitsfläche 1, Bildschirm DP-2, im Fokus"), "{text}");
    assert!(text.contains("brave-browser"), "{text}");

    let (err, text) = r.call("workspaces", json!({})).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("Arbeitsfläche 1 auf Bildschirm DP-2 (aktiv"),
        "{text}"
    );
    assert!(
        text.contains("Arbeitsfläche 2 auf Bildschirm HDMI-A-1 (sichtbar)"),
        "{text}"
    );

    // /health
    let mut s = tokio::net::TcpStream::connect(r.addr).await.unwrap();
    s.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).await.unwrap();
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
}

#[tokio::test]
async fn arranging_windows_sends_lua() {
    let fake = Fake::new("");
    let r = Running::start(&fake).await;

    let (err, text) = r.call("arrange", json!({"mode": "stacked"})).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("Arbeitsfläche 1 liegen jetzt 2 Fenster hintereinander"),
        "{text}"
    );
    let lua = fake.read("lua.log");
    assert!(
        lua.contains("hl.get_workspace_windows(1)") && lua.contains("hl.dsp.group.toggle"),
        "{lua}"
    );

    let (err, text) = r
        .call("arrange", json!({"mode": "tiled", "workspace": "1"}))
        .await;
    assert!(!err, "{text}");
    assert!(text.contains("1 Gruppe(n) aufgelöst"), "{text}");

    let (err, text) = r
        .call(
            "arrange",
            json!({"mode": "fullscreen", "window": "Spiegel"}),
        )
        .await;
    assert!(!err, "{text}");
    assert!(
        text.contains("chrome „DER SPIEGEL - Google Chrome“ ist jetzt im Vollbild"),
        "{text}"
    );
    assert!(
        fake.read("lua.log")
            .contains(r#"hl.get_window("address:0xc1")"#)
    );

    let (err, text) = r.call("arrange", json!({"mode": "float"})).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("ghostty") && text.contains("schwebt jetzt"),
        "{text}"
    );

    let (err, text) = r
        .call(
            "move_to_workspace",
            json!({"window": "Brave", "workspace": 3}),
        )
        .await;
    assert!(!err, "{text}");
    assert!(
        text.contains("ist jetzt auf Arbeitsfläche 3 (vorher Arbeitsfläche 2)"),
        "{text}"
    );
    let lua = fake.read("lua.log");
    assert!(
        lua.contains(r#"hl.get_window("address:0xb1")"#)
            && lua.contains("workspace = 3, window = w, follow = false"),
        "{lua}"
    );

    let (err, text) = r.call("focus", json!({"window": "Terminal"})).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("ghostty „machine: archentic“ hat jetzt den Fokus"),
        "{text}"
    );

    let (err, text) = r.call("focus", json!({"window": "Thunderbird"})).await;
    assert!(err, "{text}");
    assert!(
        text.contains("Kein Fenster passt zu „Thunderbird“"),
        "{text}"
    );

    // A title with quotes and brackets never becomes Lua code: windows are addressed by address.
    assert!(!fake.read("lua.log").contains("Thunderbird"));

    let (err, text) = r
        .call("arrange", json!({"mode": "stacked", "workspace": 7}))
        .await;
    assert!(err, "{text}");
}

/// `hyprctl -j monitors`: DP-2 with the given workspaces, HDMI-A-1 with workspace 2.
fn monitors(dp2: i64, special: &str, hdmi_focused: bool) -> String {
    json!([
        {"id": 0, "name": "DP-2", "focused": !hdmi_focused,
         "activeWorkspace": {"id": dp2, "name": dp2.to_string()}, "specialWorkspace": {"name": special}},
        {"id": 1, "name": "HDMI-A-1", "focused": hdmi_focused,
         "activeWorkspace": {"id": 2, "name": "2"}, "specialWorkspace": {"name": ""}}
    ])
    .to_string()
}

#[tokio::test]
async fn switching_workspaces() {
    let fake = Fake::new("");
    let r = Running::start(&fake).await;
    let put = |f: &str, s: String| std::fs::write(fake.path(f), s).unwrap();
    let switch = |to: serde_json::Value| r.call("switch_workspace", json!({ "workspace": to }));

    // already there, unknown, impossible: nothing is sent to Hyprland
    let (err, text) = switch(json!(1)).await;
    assert!(!err && text.contains("schon zu sehen"), "{text}");
    for bad in [json!("Mond"), json!(0), json!("")] {
        let (err, text) = switch(bad).await;
        assert!(err, "{text}");
    }
    assert_eq!(fake.read("lua.log"), "");

    // Hyprland answers "ok" but stays: no false success
    let (err, text) = switch(json!(7)).await;
    assert!(err && text.contains("nicht geklappt"), "{text}");

    // an empty workspace by number
    put("hypr/after-switch.json", monitors(7, "", false));
    let (err, text) = switch(json!("sieben")).await;
    assert!(!err, "{text}");
    assert_eq!(
        text,
        "Jetzt ist Arbeitsfläche 7 zu sehen, auf Bildschirm DP-2 (vorher Arbeitsfläche 1); sie ist noch leer."
    );
    assert!(
        fake.read("lua.log")
            .contains("hl.dsp.focus({ workspace = 7 })")
    );

    // the next one from 1 is on the other screen
    put("hypr/monitors.json", MONITORS.into());
    put("hypr/after-switch.json", monitors(1, "", true));
    let (err, text) = switch(json!("nächste")).await;
    assert!(!err, "{text}");
    assert_eq!(
        text,
        "Jetzt ist Arbeitsfläche 2 zu sehen, auf Bildschirm HDMI-A-1 (vorher Arbeitsfläche 1)."
    );

    // workspace 1 is active but covered by a special one: only that one is closed
    std::fs::remove_file(fake.path("lua.log")).unwrap();
    put("hypr/monitors.json", monitors(1, "special:magic", false));
    put("hypr/after-hide.json", monitors(1, "", false));
    let (err, text) = switch(json!(1)).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("vorher Sonder-Arbeitsfläche „magic“"),
        "{text}"
    );
    let lua = fake.read("lua.log");
    assert!(
        lua.contains("toggle_special") && !lua.contains("hl.dsp.focus"),
        "{lua}"
    );
}

#[tokio::test]
async fn themes_tolerant() {
    let fake = Fake::new("");
    let r = Running::start(&fake).await;
    let (err, text) = r.call("themes", json!({})).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("Aktuelles Theme: wanderer") && text.contains("space-jet"),
        "{text}"
    );

    let (err, text) = r.call("theme_set", json!({"name": "Space Jet"})).await;
    assert!(!err, "{text}");
    assert!(text.contains("„space-jet“ (vorher „wanderer“)"), "{text}");
    assert_eq!(fake.read("theme.cur").trim(), "space-jet");

    let (err, text) = r.call("theme_set", json!({"name": "SOL"})).await;
    assert!(!err, "{text}");
    assert_eq!(fake.read("theme.cur").trim(), "sol");

    let (err, text) = r.call("theme_set", json!({"name": "Regenbogen"})).await;
    assert!(err, "{text}");
    assert_eq!(fake.read("theme.cur").trim(), "sol");
}

#[tokio::test]
async fn text_scale_everywhere_and_back() {
    let fake = Fake::new("brave_poll_s = 1\nghostty_nudge = true\n");
    let r = Running::start(&fake).await;

    let (err, text) = r.call("text_scale", json!({})).await;
    assert!(!err, "{text}");
    assert!(text.contains("Faktor 1 "), "{text}");
    assert!(fake.path("data/desktop-base.json").exists());

    let (err, text) = r.call("text_scale_set", json!({"factor": 1.25})).await;
    assert!(!err, "{text}");
    assert!(text.contains("Faktor 1.25 gestellt (vorher 1)"), "{text}");
    assert!(text.contains("text-scaling-factor 1 → 1.25"), "{text}");
    assert!(
        text.contains("1 offene(s) Fenster kurz maximiert"),
        "{text}"
    );
    assert!(
        text.contains("Brave: läuft gerade") && text.contains("125 %"),
        "{text}"
    );
    assert!(text.contains("text_scale 1 → 1.25"), "{text}");
    assert_eq!(fake.read("gtk").trim(), "1.25");
    // ghostty follows GTK: font-size stays
    assert!(fake.read("ghostty/config").contains("font-size = 12\n"));
    let shell = fake.read("archentic/shell.toml");
    assert!(
        shell.contains("# shell strip") && shell.contains("text_scale = 1.25"),
        "{shell}"
    );
    let lua = fake.read("lua.log");
    assert!(
        lua.contains(r#"mode = "maximized", action = "set""#)
            && lua.contains(r#"action = "unset""#),
        "{lua}"
    );
    // Brave runs: nothing written yet
    assert!(
        !fake
            .read("brave/Default/Preferences")
            .contains("default_zoom_level")
    );

    // Brave closes: the waiting change is written.
    std::fs::remove_dir_all(fake.path("proc/555")).unwrap();
    let prefs = fake.path("brave/Default/Preferences");
    let mut level = None;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let v: serde_json::Value =
            serde_json::from_str(&fake.read("brave/Default/Preferences")).unwrap();
        if let Some(l) = v
            .pointer("/partition/default_zoom_level/x")
            .and_then(|v| v.as_f64())
        {
            level = Some(l);
            assert_eq!(v["browser"]["a"], 1);
            break;
        }
    }
    let level = level.expect("brave zoom written after brave closed");
    assert!((level - 1.2239010857415449).abs() < 1e-6, "{level}");
    assert!(prefs.exists());

    let (err, text) = r.call("text_scale", json!({})).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("Faktor 1.25") && text.contains("Standard-Zoom 125 %"),
        "{text}"
    );

    // out of range
    let (err, text) = r.call("text_scale_set", json!({"factor": 3.0})).await;
    assert!(err, "{text}");
    assert_eq!(fake.read("gtk").trim(), "1.25");

    // back to the base: everything as before
    let (err, text) = r.call("text_scale_set", json!({"factor": 1.0})).await;
    assert!(!err, "{text}");
    assert!(text.contains("Grundgröße zurückgestellt"), "{text}");
    assert_eq!(fake.read("gtk").trim(), "1");
    assert!(!fake.read("archentic/shell.toml").contains("text_scale"));
    assert!(fake.read("archentic/shell.toml").contains("# shell strip"));
    let v: serde_json::Value =
        serde_json::from_str(&fake.read("brave/Default/Preferences")).unwrap();
    assert!(
        v.pointer("/partition/default_zoom_level/x").is_none(),
        "{v}"
    );
    assert!(fake.read("ghostty/config").contains("font-size = 12\n"));
}

#[tokio::test]
async fn text_scale_font_size_mode() {
    let fake = Fake::new("ghostty_scaling = \"font-size\"\nbrave = false\n");
    let r = Running::start(&fake).await;
    let (err, text) = r.call("text_scale_set", json!({"factor": 1.5})).await;
    assert!(!err, "{text}");
    assert!(text.contains("font-size 12 → 18"), "{text}");
    assert!(!text.contains("Brave"), "{text}");
    assert!(fake.read("ghostty/config").contains("font-size = 18\n"));
    assert_eq!(fake.read("kill.log").trim(), "-USR2 100");
    let (err, _) = r.call("text_scale_set", json!({"factor": 1})).await;
    assert!(!err);
    assert!(fake.read("ghostty/config").contains("font-size = 12\n"));
}
