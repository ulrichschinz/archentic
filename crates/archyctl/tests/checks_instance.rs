//! Stufe 0: `archyctl check` against the test instance, with the real `archyctl` binary, a fake
//! core and a fake `systemctl` (`$ARCHYCTL_SYSTEMCTL`, a shell script that logs its arguments and
//! keeps "active" in a file). Nothing here touches systemd or the person's folders: every place
//! of the test instance comes from the `ARCHENTIC_TEST_*` variables and points into a temp dir.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use protocol::{ActionEntry, Envelope, Event, Timings, Usage};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;
use tokio::sync::mpsc;

/// A fake test core. `status` reports a thinker (unless `thinker` is false) and the clients
/// `audio` and `module:vision`. Asks:
/// - "änder…": an allowed `Bash` call of risk `change` without snapshots (snapshots are off);
/// - "lies…": an allowed `Bash` call of risk `read`;
/// - anything else: just an answer.
///
/// Like the real core it appends the tempo of every turn to `timings` (`<data>/timings.jsonl`):
/// a question with „Wetter“ needed two model calls and a tool before its first word.
fn start_fake_core(socket: &Path, thinker: Arc<AtomicBool>, timings: PathBuf) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        let mut n = 0u32;
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            n += 1;
            let base = n * 100;
            let thinker = thinker.clone();
            let timings = timings.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let (tx, mut rx) = mpsc::unbounded_channel::<Event>();
                tokio::spawn(async move {
                    while let Some(ev) = rx.recv().await {
                        let mut s = Envelope::new(ev).to_json();
                        s.push('\n');
                        if write.write_all(s.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
                let mut lines = BufReader::new(read).lines();
                let mut k = base;
                while let Ok(Some(line)) = lines.next_line().await {
                    let env = Envelope::from_json(&line).expect("valid envelope");
                    match env.event {
                        Event::Hello { .. } => {
                            let _ = tx.send(Event::Welcome {
                                core_version: "0.0.0-fake".into(),
                                client_id: format!("c{base}"),
                                conversation_id: "conv-test".into(),
                            });
                        }
                        Event::StatusRequest {} => {
                            let _ = tx.send(Event::Status {
                                core_version: "0.0.0-fake".into(),
                                conversation_id: "conv-test".into(),
                                thinker_connected: thinker.load(Ordering::SeqCst),
                                thinker_name: None,
                                clients: vec![
                                    "archyctl".into(),
                                    "audio".into(),
                                    "module:vision".into(),
                                ],
                                turns: 0,
                                running_turn: None,
                                uptime_s: 1,
                                open_confirms: vec![],
                                persona: None,
                                lane_runs: vec![],
                                cockpit: None,
                                runway: None,
                            });
                        }
                        Event::Ask {
                            text,
                            source,
                            client_ref,
                            ..
                        } => {
                            k += 1;
                            write_tempo(&timings, k, &text);
                            turn(k, text, source, client_ref, &tx);
                        }
                        _ => {}
                    }
                }
            });
        }
    });
}

fn write_tempo(path: &Path, n: u32, text: &str) {
    let weather = text.contains("Wetter");
    let line = serde_json::json!({
        "ts_ms": 1_796_070_559_000u64 + n as u64,
        "turn_id": format!("turn-{n}"),
        "source": "check",
        "text": text,
        "turn": {"to_thinker_ms": 1, "first_text_ms": 10, "total_ms": 20},
        "session_id": "sess-test",
        "tempo": {
            "model_calls_before_text": if weather { 2 } else { 1 },
            "model_calls": 2,
            "tools_before_text": if weather {
                serde_json::json!([{"tool": "WebSearch", "ms": 1500}])
            } else {
                serde_json::json!([])
            },
            "tools": if weather { 1 } else { 0 },
            "first_text_ms": 9,
            "total_ms": 19,
            "context_tokens": 30_500 + n as u64,
            "first_call_tokens": 30_000 + n as u64,
        },
    });
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

fn turn(
    n: u32,
    text: String,
    source: protocol::Source,
    client_ref: Option<String>,
    tx: &mpsc::UnboundedSender<Event>,
) {
    let id = format!("turn-{n}");
    let send = |e: Event| {
        let _ = tx.send(e);
    };
    send(Event::Understood {
        turn_id: id.clone(),
        text: text.clone(),
        source,
        client_ref,
    });
    let lower = text.to_lowercase();
    let risk = if lower.contains("änder") {
        Some("change")
    } else if lower.contains("lies") {
        Some("read")
    } else {
        None
    };
    if let Some(risk) = risk {
        send(Event::ActionLogged {
            entry: ActionEntry {
                input_rewritten: None,
                ts_ms: 1,
                turn_id: Some(id.clone()),
                kind: "permission".into(),
                tool: "Bash".into(),
                input: serde_json::json!({"command": "x"}),
                decision: "allow".into(),
                reason: "test".into(),
                risk: Some(risk.into()),
                snapshots: vec![],
            },
        });
    }
    let answer = "Erledigt.";
    send(Event::Say {
        turn_id: id.clone(),
        text: answer.into(),
    });
    send(Event::Done {
        turn_id: id,
        text: answer.into(),
        timings: Timings {
            to_thinker_ms: Some(1),
            first_text_ms: Some(10),
            total_ms: 20,
        },
        cost_usd: Some(0.001),
        usage: Usage::default(),
        cancelled: false,
    });
}

struct Env {
    tmp: tempfile::TempDir,
    socket: PathBuf,
    data: PathBuf,
    config: PathBuf,
    log: PathBuf,
    state: PathBuf,
    thinker: Arc<AtomicBool>,
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn setup() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let socket = root.join("test-core.sock");
    let thinker = Arc::new(AtomicBool::new(true));
    start_fake_core(
        &socket,
        thinker.clone(),
        root.join("data-test").join("timings.jsonl"),
    );
    // the settings template and the test brain
    write(
        &root.join("template/core.toml"),
        "snapshots = false\nbrain_dir = \"@DATA_DIR@/brain\"\n",
    );
    write(
        &root.join("template/modules.d/vision.toml"),
        "name = \"vision\"\nkind = \"capability\"\n",
    );
    write(&root.join("brain/USER.md"), "Max Beispiel\n");
    // a fake systemctl: logs its arguments, keeps "active" in a file
    let log = root.join("systemctl.log");
    let state = root.join("active");
    let script = root.join("systemctl");
    write(
        &script,
        &format!(
            "#!/bin/bash\necho \"$*\" >> '{log}'\ncase \"$2\" in\n  is-active) test -f '{state}' ;;\n  start) touch '{state}' ;;\n  stop) rm -f '{state}' ;;\n  restart) exit 0 ;;\n  *) exit 3 ;;\nesac\n",
            log = log.display(),
            state = state.display()
        ),
    );
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    Env {
        socket,
        data: root.join("data-test"),
        config: root.join("config-test"),
        log,
        state,
        thinker,
        tmp,
    }
}

impl Env {
    fn path(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn check(&self, id: &str, body: &str) -> PathBuf {
        let dir = self.path("checks");
        let body = body.replace("{T}", self.tmp.path().to_str().unwrap());
        write(&dir.join(format!("{id}.toml")), &body);
        dir
    }

    fn systemctl_calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_archyctl"));
        cmd.args(args)
            .env("ARCHENTIC_TEST_CORE", &self.socket)
            .env("ARCHENTIC_TEST_DATA_DIR", &self.data)
            .env("ARCHENTIC_TEST_CONFIG_DIR", &self.config)
            .env("ARCHENTIC_TEST_CACHE_DIR", self.path("cache-test"))
            .env("ARCHENTIC_TEST_TEMPLATE", self.path("template"))
            .env("ARCHENTIC_TEST_BRAIN", self.path("brain"))
            .env("ARCHYCTL_SYSTEMCTL", self.path("systemctl"))
            .env("ARCHYCTL_READY_TIMEOUT_MS", "3000")
            // places of the "production instance": must not reach the commands
            .env("ARCHENTIC_BRAIN_DIR", self.path("live-brain"))
            .env("ARCHENTIC_DATA_DIR", self.path("live-data"))
            .env("ARCHENTIC_CONFIG_DIR", self.path("live-config"))
            .env("ARCHENTIC_CORE", self.path("live.sock"))
            .env_remove("ARCHENTIC_CORE_CONFIG")
            .env_remove("ARCHENTIC_INSTANCE")
            .env_remove("ARCHENTIC_CHECKS")
            .env_remove("ARCHYCTL_RESTART_COMMAND")
            .kill_on_drop(true);
        cmd
    }

    async fn run(&self, args: &[&str]) -> Output {
        tokio::time::timeout(Duration::from_secs(30), self.command(args).output())
            .await
            .expect("archyctl finished")
            .unwrap()
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

const CHECK_T1: &str = r#"
id = "T1"
title = "Gegen die Test-Instanz"

[[ask]]
text = "Ändere bitte die Schrift."
setup = '''
env | grep -E '^ARCHENTIC_(INSTANCE|CORE|DATA_DIR|CONFIG_DIR|CACHE_DIR|CORE_CONFIG|UNIT_PREFIX|BRAIN_DIR)=' | sort > "{T}/env"
'''
expect_snapshot = true

[[ask]]
text = "Lies mir die Uhrzeit vor."
expect_no_snapshot = true

[[ask]]
text = "Kern startet neu."
no_turn = true
restart = ["archentic-core"]
"#;

#[tokio::test]
async fn check_resets_starts_and_stops_the_test_instance() {
    let env = setup();
    // what an earlier run left behind
    write(&env.data.join("checks.jsonl"), "{\"id\":\"OLD\"}\n");
    write(
        &env.data.join("thinker-sessions.json"),
        "{\"main\":\"old\"}",
    );
    write(&env.data.join("memory/person.md"), "- Test-Zustand\n");
    write(
        &env.config.join("core.toml"),
        "background_budget_usd = 0.01\n",
    );
    let dir = env.check("T1", CHECK_T1);
    let r1 = env.check(
        "R1",
        r#"
id = "R1"
title = "Braucht Snapshots"
needs_snapshots = true
[[ask]]
text = "Hol sie zurück."
"#,
    );
    assert_eq!(dir, r1);
    let out = env
        .run(&["check", "T1", "R1", "--dir", dir.to_str().unwrap()])
        .await;
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "stdout={stdout} stderr={}",
        text(&out.stderr)
    );
    assert_eq!(stdout.lines().next(), Some("[test]"), "{stdout}");
    assert!(stdout.contains("test instance: reset data"), "{stdout}");
    assert!(stdout.contains("test instance: ready after"), "{stdout}");
    assert!(
        stdout.contains("guardian: Bash change (no snapshots in this instance)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("SKIP  R1#1  needs snapshots (archyctl check --live)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("3 passed, 0 failed, 1 skipped (needs snapshots: --live)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("test instance: stopped archentic-test.target"),
        "{stdout}"
    );

    // systemd: asked, started, the test core restarted (not the production one), stopped
    let calls = env.systemctl_calls();
    assert_eq!(
        calls,
        [
            "--user is-active --quiet archentic-test.target",
            "--user start archentic-test.target",
            "--user restart archentic-test-core",
            "--user stop archentic-test.target",
        ],
        "{calls:?}"
    );
    assert!(!env.state.exists(), "stopped again");

    // the commands got the test instance's places, never the production ones
    let vars = std::fs::read_to_string(env.path("env")).unwrap();
    let get = |k: &str| {
        vars.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .map(str::to_string)
    };
    assert_eq!(get("ARCHENTIC_INSTANCE").as_deref(), Some("test"));
    assert_eq!(
        get("ARCHENTIC_CORE"),
        Some(env.socket.display().to_string())
    );
    assert_eq!(
        get("ARCHENTIC_DATA_DIR"),
        Some(env.data.display().to_string())
    );
    assert_eq!(
        get("ARCHENTIC_CONFIG_DIR"),
        Some(env.config.display().to_string())
    );
    assert_eq!(
        get("ARCHENTIC_CORE_CONFIG"),
        Some(env.config.join("core.toml").display().to_string())
    );
    assert_eq!(
        get("ARCHENTIC_UNIT_PREFIX").as_deref(),
        Some("archentic-test-")
    );
    assert_eq!(get("ARCHENTIC_BRAIN_DIR"), None, "{vars}");

    // the reset: old state gone, results kept and appended, brain and settings fresh
    assert!(!env.data.join("thinker-sessions.json").exists());
    assert!(!env.data.join("memory").exists());
    assert_eq!(
        std::fs::read_to_string(env.data.join("brain/USER.md")).unwrap(),
        "Max Beispiel\n"
    );
    let core = std::fs::read_to_string(env.config.join("core.toml")).unwrap();
    assert!(core.starts_with("snapshots = false"), "{core}");
    assert!(core.contains(&env.data.join("brain").display().to_string()));
    let results = std::fs::read_to_string(env.data.join("checks.jsonl")).unwrap();
    let lines: Vec<&str> = results.lines().collect();
    assert_eq!(lines[0], "{\"id\":\"OLD\"}");
    assert_eq!(lines.len(), 4, "{results}");
    let rec: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(rec["system"]["snapshots_off"], true);
    // nothing in the "production" folders
    assert!(!env.path("live-data").exists());
}

#[tokio::test]
async fn keep_state_keeps_a_running_instance_as_it_is() {
    let env = setup();
    std::fs::write(&env.state, "").unwrap(); // already running
    write(&env.data.join("memory/person.md"), "- bleibt\n");
    let dir = env.check(
        "T2",
        r#"
id = "T2"
title = "Stand behalten"
[[ask]]
text = "Lies die Uhr."
expect_no_snapshot = true
"#,
    );
    let out = env
        .run(&[
            "check",
            "T2",
            "--keep-state",
            "--dir",
            dir.to_str().unwrap(),
        ])
        .await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    assert!(stdout.contains("state kept (--keep-state)"), "{stdout}");
    assert!(stdout.contains("left running (it ran before)"), "{stdout}");
    assert_eq!(
        env.systemctl_calls(),
        ["--user is-active --quiet archentic-test.target"]
    );
    assert!(env.data.join("memory/person.md").is_file(), "not reset");
    assert!(env.state.exists());
}

#[tokio::test]
async fn keep_leaves_it_running_and_a_running_one_is_reset_while_stopped() {
    let env = setup();
    std::fs::write(&env.state, "").unwrap();
    write(&env.data.join("memory/person.md"), "- alt\n");
    let dir = env.check(
        "T3",
        "id = \"T3\"\ntitle = \"t\"\n[[ask]]\ntext = \"Hallo\"\n",
    );
    let out = env
        .run(&["check", "T3", "--keep", "--dir", dir.to_str().unwrap()])
        .await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    assert_eq!(
        env.systemctl_calls(),
        [
            "--user is-active --quiet archentic-test.target",
            "--user stop archentic-test.target",
            "--user start archentic-test.target",
        ]
    );
    assert!(!env.data.join("memory").exists(), "reset");
    assert!(env.state.exists(), "running again");
    assert!(stdout.contains("left running (it ran before)"), "{stdout}");
}

#[tokio::test]
async fn an_instance_that_does_not_get_ready_is_stopped_again() {
    let env = setup();
    env.thinker.store(false, Ordering::SeqCst);
    let dir = env.check(
        "T4",
        "id = \"T4\"\ntitle = \"t\"\n[[ask]]\ntext = \"Hallo\"\n",
    );
    let mut cmd = env.command(&["check", "T4", "--dir", dir.to_str().unwrap()]);
    cmd.env("ARCHYCTL_READY_TIMEOUT_MS", "700");
    let out = cmd.output().await.unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("no thinker is connected"),
        "{}",
        text(&out.stderr)
    );
    let calls = env.systemctl_calls();
    assert_eq!(calls.last().unwrap(), "--user stop archentic-test.target");
}

#[tokio::test]
async fn the_test_flag_marks_every_output() {
    let env = setup();
    let out = env.run(&["--test", "status"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    assert_eq!(stdout.lines().next(), Some("[test]"), "{stdout}");
    assert!(
        stdout.contains("conv-test") || stdout.contains("test-core.sock"),
        "{stdout}"
    );

    // JSON stays JSON: the mark goes to stderr
    let out = env.run(&["--test", "status", "--json"]).await;
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["type"], "status");
    assert_eq!(text(&out.stderr).lines().next(), Some("[test]"));

    // files are read from the test instance's folders
    write(&env.data.join("notices.jsonl"), "");
    let out = env.run(&["--test", "limits", "--json"]).await;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["file"]
            .as_str()
            .unwrap()
            .starts_with(env.data.to_str().unwrap()),
        "{v}"
    );

    // a command started by a check of the test instance marks its output too
    let mut cmd = env.command(&["notices"]);
    cmd.env("ARCHENTIC_INSTANCE", "test")
        .env("ARCHENTIC_DATA_DIR", &env.data);
    let out = cmd.output().await.unwrap();
    assert_eq!(text(&out.stdout).lines().next(), Some("[test]"));

    // without --test: no mark
    let mut cmd = env.command(&["notices"]);
    cmd.env("ARCHENTIC_DATA_DIR", &env.data);
    let out = cmd.output().await.unwrap();
    assert_ne!(text(&out.stdout).lines().next(), Some("[test]"));
    // nothing started or stopped for these
    assert!(env.systemctl_calls().is_empty());
}

#[tokio::test]
async fn live_says_so_and_contradictions_are_refused() {
    let env = setup();
    let out = env.run(&["--test", "check", "--live", "X"]).await;
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("contradict"),
        "{}",
        text(&out.stderr)
    );
    let out = env.run(&["check", "--live", "--keep", "X"]).await;
    assert_eq!(out.status.code(), Some(2));

    let dir = env.check(
        "T5",
        "id = \"T5\"\ntitle = \"t\"\n[[ask]]\ntext = \"Lies vor\"\nexpect_no_snapshot = true\n",
    );
    let out = env
        .run(&[
            "check",
            "--live",
            "--socket",
            env.socket.to_str().unwrap(),
            "T5",
            "--dir",
            dir.to_str().unwrap(),
        ])
        .await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    assert!(
        stdout.starts_with("[live] LIVE: running against the PRODUCTION instance"),
        "{stdout}"
    );
    assert!(env.systemctl_calls().is_empty(), "no systemd for --live");
    // results in the production data folder (here: the fake one)
    assert!(env.path("live-data/checks.jsonl").is_file());
}

/// Stufe 0 review: `--socket`/`--ws`/`ARCHENTIC_TEST_CORE` naming the production core do not
/// turn a test run into a production run labelled `[test]`.
#[tokio::test]
async fn a_test_run_refuses_the_production_core() {
    let env = setup();
    let runtime = env.path("runtime");
    let live_sock = runtime.join("archentic").join("core.sock");
    for args in [
        vec!["check", "--socket", live_sock.to_str().unwrap(), "X"],
        vec!["check", "--ws=ws://127.0.0.1:8890/events", "X"],
        vec!["--test", "status", "--ws=ws://localhost:8890/events"],
    ] {
        let out = tokio::time::timeout(
            Duration::from_secs(30),
            env.command(&args).env("XDG_RUNTIME_DIR", &runtime).output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            text(&out.stderr).contains("production core"),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        env.command(&["check", "X"])
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("ARCHENTIC_TEST_CORE", &live_sock)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(env.systemctl_calls().is_empty(), "nothing reset or started");
}

const BENCH: &str = r#"
id = "tempo"
title = "Tempo-Messung"

[[ask]]
text = "Wie spät ist es?"
setup = 'echo setup > "{T}/bench-setup"'

[[ask]]
text = "Wie wird das Wetter morgen?"
restore = 'echo restore > "{T}/bench-restore"'
"#;

#[tokio::test]
async fn tempo_bench_against_the_test_instance_compares_with_the_run_before() {
    let env = setup();
    let dir = env.check("tempo", BENCH);
    // a check run with --all leaves the bench out
    let out = env
        .run(&["check", "--all", "--dir", dir.to_str().unwrap()])
        .await;
    assert!(
        text(&out.stdout).is_empty() || !text(&out.stdout).contains("tempo#"),
        "{}",
        text(&out.stdout)
    );
    // the run before (kept by the reset, like checks.jsonl)
    write(
        &env.data.join("tempo-bench.jsonl"),
        &(serde_json::json!({
            "ts": "2026-12-04T10:00:00+01:00", "instance": "test", "label": "vorher", "fresh": true,
            "turns": [{"ask": "tempo#2", "text": "Wie wird das Wetter morgen?", "first_text_ms": 4000,
                       "total_ms": 6000, "ok": true,
                       "tempo": {"model_calls_before_text": 3, "total_ms": 6000}}],
            "summary": {"turns": 1, "first_text_ms": 4000, "first_text_with_tools_ms": 4000,
                        "immediate_share": 0.0, "fresh_context_tokens": 56000}
        })
        .to_string()
            + "\n"),
    );
    let out = env
        .run(&[
            "tempo",
            "--bench",
            "--dir",
            dir.to_str().unwrap(),
            "--label",
            "nachher",
        ])
        .await;
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "stdout={stdout} stderr={}",
        text(&out.stderr)
    );
    assert_eq!(stdout.lines().next(), Some("[test]"), "{stdout}");
    assert!(stdout.contains("test instance: reset data"), "{stdout}");
    assert!(stdout.contains("PASS  tempo#2"), "{stdout}");
    assert!(stdout.contains("WebSearch 1.50"), "{stdout}");
    assert!(
        stdout.contains("Sofort gesprochen: 1 von 2 Runden (50 %)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Kontext einer frischen Sitzung: 30."),
        "{stdout}"
    );
    assert!(stdout.contains("(„vorher“)"), "{stdout}");
    assert!(stdout.contains("4.00 → 0.01"), "{stdout}");
    assert!(stdout.contains("3 → 2"), "{stdout}");
    assert!(stdout.contains("56.0k → 30."), "{stdout}");
    assert!(stdout.contains("test instance: stopped"), "{stdout}");
    // setup and restore ran (desktop changes are put back like in the checks)
    assert!(env.path("bench-setup").is_file());
    assert!(env.path("bench-restore").is_file());
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(env.data.join("tempo-bench.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    let run = &lines[1];
    assert_eq!(run["label"], "nachher");
    assert_eq!(run["instance"], "test");
    assert_eq!(run["fresh"], true);
    assert_eq!(run["turns"][1]["tempo"]["model_calls_before_text"], 2);
    let fresh = run["summary"]["fresh_context_tokens"].as_u64().unwrap();
    assert!((30_000..31_000).contains(&fresh), "{fresh}");
    // not in checks.jsonl: the bench measures, it does not check
    assert!(!env.data.join("checks.jsonl").exists());

    // the turns of the test instance, as table and JSON
    let out = env.run(&["--test", "tempo"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    assert_eq!(stdout.lines().next(), Some("[test]"), "{stdout}");
    assert!(stdout.contains("Wie wird das Wetter morgen?"), "{stdout}");
    let out = env.run(&["--test", "tempo", "--json", "--last", "1"]).await;
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["turns"].as_array().unwrap().len(), 1);
    assert_eq!(report["summary"]["turns"], 1);
}
