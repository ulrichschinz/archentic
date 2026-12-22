//! `archyctl modules`: the module manifests in `~/.config/archentic/modules.d/` (format in
//! `docs/MODULES.md`), each with the result of its `[check]`.
//!
//! The manifests are read leniently: only the fields shown here matter, unknown fields are
//! fine. A manifest that cannot be read is listed with its error instead of being skipped.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// How long one `[check]` may take.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Manifest {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default, rename = "interface")]
    pub interfaces: Vec<Interface>,
    #[serde(default, rename = "tool")]
    pub tools: Vec<Tool>,
    #[serde(default)]
    pub check: Option<CheckSpec>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Interface {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub side: String,
    #[serde(default)]
    pub endpoint: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `read`, `change`, `final`, `outside`; missing means `change` (contract step 5).
    #[serde(default)]
    pub risk: Option<String>,
}

impl Tool {
    pub fn risk(&self) -> &str {
        self.risk.as_deref().unwrap_or("change")
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct CheckSpec {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).context("not a valid manifest")
    }
}

/// `$ARCHENTIC_MODULES_DIR` (same variable as the core), else `modules.d` in the settings folder
/// (`$ARCHENTIC_CONFIG_DIR`, else `$XDG_CONFIG_HOME/archentic`, else `~/.config/archentic`).
pub fn default_modules_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("ARCHENTIC_MODULES_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    crate::personal::config_dir().join("modules.d")
}

/// Every `*.toml` in `dir`, sorted by file name, each parsed or with its error.
pub fn load_dir(dir: &Path) -> Result<Vec<(PathBuf, Result<Manifest>)>> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    paths.sort();
    Ok(paths
        .into_iter()
        .map(|p| {
            let m = std::fs::read_to_string(&p)
                .with_context(|| format!("cannot read {}", p.display()))
                .and_then(|t| Manifest::parse(&t));
            (p, m)
        })
        .collect())
}

/// Result of one `[check]`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum CheckState {
    Ok,
    Failed(String),
    /// Not run (no `[check]`, or it would cost a turn of the thinker).
    Skipped(String),
}

impl CheckState {
    pub fn label(&self) -> String {
        match self {
            CheckState::Ok => "reachable".into(),
            CheckState::Failed(why) => format!("NOT reachable ({why})"),
            CheckState::Skipped(why) => format!("not checked ({why})"),
        }
    }
}

/// Would this check command ask the thinker something (and cost money and time)?
pub fn is_costly(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    words
        .windows(2)
        .any(|w| w[0].ends_with("archyctl") && (w[1] == "check" || w[1] == "ask"))
}

/// Run a module's `[check]`: `url` must answer 200 to a GET, `command` must exit with 0.
/// Costly commands (`archyctl check …`) only run with `costly`.
pub async fn run_check(spec: Option<&CheckSpec>, costly: bool) -> CheckState {
    let Some(spec) = spec else {
        return CheckState::Skipped("no [check]".into());
    };
    if let Some(url) = spec.url.as_deref().filter(|u| !u.trim().is_empty()) {
        return match tokio::time::timeout(CHECK_TIMEOUT, http_get_status(url)).await {
            Ok(Ok(200)) => CheckState::Ok,
            Ok(Ok(code)) => CheckState::Failed(format!("{url} answered {code}")),
            Ok(Err(e)) => CheckState::Failed(format!("{url}: {e:#}")),
            Err(_) => CheckState::Failed(format!("{url}: no answer within 10 s")),
        };
    }
    if let Some(cmd) = spec.command.as_deref().filter(|c| !c.trim().is_empty()) {
        if is_costly(cmd) && !costly {
            return CheckState::Skipped(format!("`{cmd}` asks the thinker; use --costly"));
        }
        return run_command(cmd).await;
    }
    CheckState::Skipped("empty [check]".into())
}

async fn run_command(cmd: &str) -> CheckState {
    let child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => return CheckState::Failed(format!("cannot run `{cmd}`: {e}")),
    };
    match tokio::time::timeout(CHECK_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) if out.status.success() => CheckState::Ok,
        Ok(Ok(out)) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            CheckState::Failed(format!(
                "`{cmd}` exited with {}{}",
                out.status
                    .code()
                    .map_or("a signal".into(), |c| c.to_string()),
                if last.is_empty() {
                    String::new()
                } else {
                    format!(": {}", crate::format::short(last.trim(), 100))
                }
            ))
        }
        Ok(Err(e)) => CheckState::Failed(format!("`{cmd}`: {e}")),
        Err(_) => CheckState::Failed(format!("`{cmd}` took longer than 10 s")),
    }
}

/// Plain HTTP/1.0 GET (the checks are local `http://` URLs); returns the status code.
async fn http_get_status(url: &str) -> Result<u16> {
    let rest = url
        .strip_prefix("http://")
        .context("only http:// URLs can be checked")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let addr = if hostport.contains(':') {
        hostport.to_string()
    } else {
        format!("{hostport}:80")
    };
    let mut stream = tokio::net::TcpStream::connect(&addr)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let req = format!("GET {path} HTTP/1.0\r\nHost: {hostport}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await?;
    let mut buf = vec![0u8; 256];
    let mut got = 0;
    let started = Instant::now();
    while got < buf.len() && !buf[..got].contains(&b'\n') {
        let n = stream.read(&mut buf[got..]).await?;
        if n == 0 || started.elapsed() > CHECK_TIMEOUT {
            break;
        }
        got += n;
    }
    let head = String::from_utf8_lossy(&buf[..got]);
    head.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .with_context(|| format!("not an HTTP answer: {:?}", crate::format::short(&head, 40)))
}

/// One line per tool: `name (risk)`.
pub fn tools_line(m: &Manifest) -> String {
    m.tools
        .iter()
        .map(|t| format!("{} ({})", t.name, t.risk()))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_manifests_parse() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/modules.d");
        let all = load_dir(&dir).unwrap();
        assert!(all.len() >= 5);
        for (p, m) in &all {
            let m = m
                .as_ref()
                .unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
            assert_eq!(
                p.file_stem().unwrap().to_str().unwrap(),
                m.name,
                "file name = name"
            );
            assert!(m.check.is_some(), "{} has a [check]", m.name);
        }
        let core = all
            .iter()
            .filter_map(|(_, m)| m.as_ref().ok())
            .find(|m| m.name == "core")
            .unwrap();
        assert_eq!(core.kind, "core");
        assert_eq!(
            tools_line(core),
            "now (read), action_log (read), snapshots (read), restore_from_snapshot (change), \
             settings (change), stage_show (read), stage_update (read), stage_clear (read), \
             stage_state (read), requests_list (read), request_get (read), request_open (read), \
             request_update (read), request_close (read), notices_pending (read), \
             notice_add (read), memory_list (read), memory_add (read), memory_forget (read), \
             memory_update (read), personas_list (read), persona_switch (read), \
             persona_create (read), persona_update (read), dream_report (read), \
             dream_proposals (read), dream_accept (read), dream_reject (read), \
             limits (read), lanes_get (read), lanes_set (change), session_fresh (read), session_keep (read), handover_write (read), \
             conversation_search (read), brain_read (read), brain_search (read), \
             brain_list (read), brain_status (read), brain_journal_append (change), \
             brain_note (change), brain_inbox (change), brain_file (change), \
             brain_user_rule (change), mappe_list (read), mappe_show (read), mappe_open (read), \
             mappe_propose (read), mappe_revise (read), skills_list (read), skill_read (read), \
             train_connections (read)"
        );
    }

    #[test]
    fn tool_without_risk_is_change() {
        let m = Manifest::parse(
            r#"
            manifest = 0
            name = "desktop"
            kind = "capability"
            something_new = 1
            [[tool]]
            name = "windows"
            risk = "read"
            [[tool]]
            name = "arrange"
            [check]
            url = "http://127.0.0.1:1/health"
            "#,
        )
        .unwrap();
        assert_eq!(tools_line(&m), "windows (read), arrange (change)");
        assert!(Manifest::parse("name = 3").is_err());
    }

    #[test]
    fn costly_commands() {
        assert!(is_costly("archyctl check E1"));
        assert!(is_costly("/home/x/.local/bin/archyctl ask hallo"));
        assert!(!is_costly("archyctl status"));
        assert!(!is_costly(
            "systemctl --user is-active archentic-shell.service"
        ));
    }

    #[tokio::test]
    async fn checks_run() {
        assert_eq!(
            run_check(None, false).await.label(),
            "not checked (no [check])"
        );
        let cmd = |c: &str| CheckSpec {
            url: None,
            command: Some(c.into()),
        };
        assert_eq!(run_check(Some(&cmd("true")), false).await, CheckState::Ok);
        match run_check(Some(&cmd("echo kaputt >&2; exit 3")), false).await {
            CheckState::Failed(why) => assert!(why.contains("exited with 3: kaputt"), "{why}"),
            s => panic!("{s:?}"),
        }
        assert!(matches!(
            run_check(Some(&cmd("archyctl check E1")), false).await,
            CheckState::Skipped(_)
        ));

        // a tiny HTTP server: /health → 200, else 404
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let code = if req.starts_with("GET /health ") {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let _ = s
                    .write_all(format!("HTTP/1.1 {code}\r\nContent-Length: 0\r\n\r\n").as_bytes())
                    .await;
            }
        });
        let url = |p: &str| CheckSpec {
            url: Some(format!("http://{addr}{p}")),
            command: None,
        };
        assert_eq!(
            run_check(Some(&url("/health")), false).await,
            CheckState::Ok
        );
        match run_check(Some(&url("/nope")), false).await {
            CheckState::Failed(why) => assert!(why.ends_with("answered 404"), "{why}"),
            s => panic!("{s:?}"),
        }
        // nothing listens on port 1
        let dead = CheckSpec {
            url: Some("http://127.0.0.1:1/health".into()),
            command: None,
        };
        assert!(matches!(
            run_check(Some(&dead), false).await,
            CheckState::Failed(_)
        ));
    }
}
