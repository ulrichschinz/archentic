//! End-to-end tests: the real `archyctl` binary against a tiny fake core on a Unix socket.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::{Envelope, Event, Source, Timings, Usage};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;

/// Everything the fake core received, for assertions.
type Seen = Arc<Mutex<Vec<Event>>>;

/// A fake core: answers `hello`, `status_request` and `ask` like the contract says.
/// Every ask also produces a foreign turn first, which archyctl must ignore.
fn start_fake_core(socket: &Path) -> Seen {
    let listener = UnixListener::bind(socket).unwrap();
    let seen: Seen = Arc::default();
    let seen2 = seen.clone();
    tokio::spawn(async move {
        let mut turn = 0u32;
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let seen = seen2.clone();
            turn += 100;
            let base = turn;
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let mut n = base;
                while let Ok(Some(line)) = lines.next_line().await {
                    let env = Envelope::from_json(&line).expect("archyctl sends valid envelopes");
                    seen.lock().unwrap().push(env.event.clone());
                    for reply in answer(env.event, &mut n) {
                        let mut s = Envelope::new(reply).to_json();
                        s.push('\n');
                        write.write_all(s.as_bytes()).await.unwrap();
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
            });
        }
    });
    seen
}

fn answer(event: Event, n: &mut u32) -> Vec<Event> {
    match event {
        Event::Hello { .. } => vec![Event::Welcome {
            core_version: "0.0.0-fake".into(),
            client_id: "c1".into(),
            conversation_id: "conv".into(),
        }],
        Event::StatusRequest {} => vec![Event::Status {
            core_version: "0.0.0-fake".into(),
            conversation_id: "conv".into(),
            thinker_connected: true,
            thinker_name: Some("thinker-fake".into()),
            clients: vec!["archyctl".into()],
            turns: 7,
            running_turn: None,
            uptime_s: 3725,
        }],
        Event::Ask {
            text,
            source,
            client_ref,
        } => {
            *n += 1;
            let ours = format!("turn-{n}");
            let foreign = format!("foreign-{n}");
            let mut v = vec![
                Event::Understood {
                    turn_id: foreign.clone(),
                    text: "something else".into(),
                    source: Source::Voice,
                    client_ref: Some("someone-else".into()),
                },
                Event::Say {
                    turn_id: foreign.clone(),
                    text: "NICHT MEINS ".into(),
                },
                Event::Understood {
                    turn_id: ours.clone(),
                    text: text.clone(),
                    source,
                    client_ref,
                },
            ];
            if text.contains("langsam") {
                // never finishes by itself; only `cancel` ends it
                v.push(Event::Say {
                    turn_id: ours.clone(),
                    text: "Moment".into(),
                });
                return v;
            }
            if text.contains("kein Denker") {
                v.push(Event::Error {
                    turn_id: Some(ours.clone()),
                    message: "kein Denker verbunden".into(),
                });
                v.push(done(&ours, ""));
                return v;
            }
            let pieces: &[&str] = if text.contains("New York") {
                &["In New York ", "ist es jetzt ", "8:15 Uhr."]
            } else if text.contains("Wetter") {
                &["Morgen wird es ", "sonnig bei zwölf Grad."]
            } else {
                &["Keine Ahnung."]
            };
            v.push(Event::Working {
                turn_id: ours.clone(),
                what: "Ich schaue auf die Uhr".into(),
            });
            for p in pieces {
                v.push(Event::Say {
                    turn_id: ours.clone(),
                    text: (*p).into(),
                });
            }
            v.push(done(&foreign, "NICHT MEINS"));
            v.push(done(&ours, &pieces.concat()));
            v
        }
        Event::Cancel { .. } => match done(&format!("turn-{n}"), "Moment") {
            Event::Done {
                turn_id,
                text,
                timings,
                cost_usd,
                usage,
                ..
            } => {
                vec![Event::Done {
                    turn_id,
                    text,
                    timings,
                    cost_usd,
                    usage,
                    cancelled: true,
                }]
            }
            _ => unreachable!(),
        },
        _ => vec![],
    }
}

fn done_struct(text: &str) -> Event {
    Event::Done {
        turn_id: String::new(),
        text: text.into(),
        timings: Timings {
            to_thinker_ms: Some(2),
            first_text_ms: Some(120),
            total_ms: 340,
        },
        cost_usd: Some(0.0042),
        usage: Usage::default(),
        cancelled: false,
    }
}

fn done(turn_id: &str, text: &str) -> Event {
    match done_struct(text) {
        Event::Done {
            text,
            timings,
            cost_usd,
            usage,
            cancelled,
            ..
        } => Event::Done {
            turn_id: turn_id.into(),
            text,
            timings,
            cost_usd,
            usage,
            cancelled,
        },
        _ => unreachable!(),
    }
}

struct Env {
    _tmp: tempfile::TempDir,
    socket: PathBuf,
    data: PathBuf,
    seen: Seen,
}

fn setup() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("core.sock");
    let data = tmp.path().join("data");
    let seen = start_fake_core(&socket);
    Env {
        socket,
        data,
        seen,
        _tmp: tmp,
    }
}

fn repo_checks() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks")
}

async fn archyctl(env: &Env, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_archyctl"));
    cmd.arg("--socket")
        .arg(&env.socket)
        .args(args)
        .env("XDG_DATA_HOME", &env.data)
        .env_remove("ARCHENTIC_CORE")
        .env_remove("ARCHENTIC_CHECKS")
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .expect("archyctl finished")
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[tokio::test]
async fn ask_streams_own_answer_and_reports_timings() {
    let env = setup();
    let out = archyctl(&env, &["ask", "Wie spät ist es in New York?"]).await;
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "stdout={stdout} stderr={stderr}");
    assert_eq!(stdout, "In New York ist es jetzt 8:15 Uhr.\n");
    assert!(
        stderr.contains("[first word after 0.12 s · total 0.34 s · 0.0042 $]"),
        "{stderr}"
    );
    assert!(stderr.contains("Ich schaue auf die Uhr"), "{stderr}");

    let seen = env.seen.lock().unwrap().clone();
    assert!(
        matches!(&seen[0], Event::Hello { name, .. } if name == "archyctl"),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|e| matches!(
            e,
            Event::Ask {
                source: Source::Text,
                client_ref: Some(_),
                ..
            }
        )),
        "{seen:?}"
    );
}

#[tokio::test]
async fn ask_json_prints_raw_events() {
    let env = setup();
    let out = archyctl(
        &env,
        &[
            "ask", "--json", "Wie", "spät", "ist", "es", "in", "New", "York?",
        ],
    )
    .await;
    assert!(out.status.success());
    let events: Vec<Envelope> = text(&out.stdout)
        .lines()
        .map(|l| Envelope::from_json(l).expect("raw JSON line"))
        .collect();
    assert!(events.iter().any(|e| matches!(&e.event, Event::Understood { text, .. } if text == "Wie spät ist es in New York?")));
    assert!(
        matches!(&events.last().unwrap().event, Event::Done { text, .. } if text.contains("8:15"))
    );
}

#[tokio::test]
async fn ask_error_exits_with_1() {
    let env = setup();
    let out = archyctl(&env, &["ask", "Test ohne kein Denker"]).await;
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("kein Denker verbunden"));
}

#[tokio::test]
async fn ask_without_core_fails_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .arg("--socket")
        .arg(tmp.path().join("missing.sock"))
        .args(["ask", "hallo"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("cannot connect to the core"));
}

#[tokio::test]
async fn status_is_readable() {
    let env = setup();
    let out = archyctl(&env, &["status"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("connected (thinker-fake)"), "{stdout}");
    assert!(stdout.contains("up 1h 02m 05s"), "{stdout}");
}

#[tokio::test]
async fn check_e1_passes_and_is_recorded() {
    let env = setup();
    let dir = repo_checks();
    let out = archyctl(&env, &["check", "E1", "--dir", dir.to_str().unwrap()]).await;
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "stdout={stdout} stderr={}",
        text(&out.stderr)
    );
    assert_eq!(stdout.matches("PASS").count(), 2, "{stdout}");
    assert!(stdout.contains("2 passed, 0 failed"), "{stdout}");
    assert!(!stdout.contains("NICHT MEINS"), "{stdout}");

    let log = std::fs::read_to_string(env.data.join("archentic/checks.jsonl")).unwrap();
    let recs: Vec<serde_json::Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(recs.len(), 2);
    for r in &recs {
        assert_eq!(r["id"], "E1");
        assert_eq!(r["pass"], true);
        assert_eq!(r["timings"]["first_text_ms"], 120);
        assert_eq!(r["cost_usd"], 0.0042);
        assert!(r["ts"].as_str().unwrap().contains('T'));
    }
    assert!(
        recs[0]["answer"].as_str().unwrap().contains("8:15")
            || recs[1]["answer"].as_str().unwrap().contains("8:15")
    );

    let seen = env.seen.lock().unwrap().clone();
    let check_asks = seen
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Ask {
                    source: Source::Check,
                    ..
                }
            )
        })
        .count();
    assert_eq!(check_asks, 2);
}

#[tokio::test]
async fn failing_check_exits_nonzero_and_runs_repeat() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("X1.toml"),
        r#"
id = "X1"
title = "fails on purpose"
[[ask]]
text = "Irgendwas"
expect_any = ['\d+:\d+']
max_first_text_ms = 50
"#,
    )
    .unwrap();
    let out = archyctl(
        &env,
        &[
            "check",
            "--all",
            "--runs",
            "2",
            "--dir",
            dir.path().to_str().unwrap(),
        ],
    )
    .await;
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert_eq!(stdout.matches("FAIL").count(), 2, "{stdout}");
    assert!(stdout.contains("none of expect_any matched"), "{stdout}");
    assert!(
        stdout.contains("first text after 120 ms > max_first_text_ms 50"),
        "{stdout}"
    );
    assert!(stdout.contains("0/2"), "{stdout}");
    let log = std::fs::read_to_string(env.data.join("archentic/checks.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 2);
}

#[tokio::test]
async fn watch_shows_every_event() {
    let env = setup();
    let mut child = Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .arg("--socket")
        .arg(&env.socket)
        .args(["watch", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // The fake core only sends to the asking connection, so let the watcher itself provoke
    // traffic: its hello is answered with welcome.
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let first = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let env0 = Envelope::from_json(&first).unwrap();
    assert!(matches!(env0.event, Event::Welcome { .. }), "{first}");
    child.kill().await.unwrap();
}

#[tokio::test]
async fn ctrl_c_sends_cancel() {
    let env = setup();
    let child = Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .arg("--socket")
        .arg(&env.socket)
        .args(["ask", "Antworte langsam"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // wait until the turn is open, then press Ctrl-C
    for _ in 0..200 {
        if env
            .seen
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::Ask { .. }))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let pid = child.id().unwrap().to_string();
    assert!(
        std::process::Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );
    let out = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(130), "stderr={}", text(&out.stderr));
    assert!(text(&out.stdout).starts_with("Moment"));
    assert!(
        env.seen
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::Cancel { turn_id: Some(_) }))
    );
}

#[tokio::test]
async fn ask_over_websocket() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let mut n = 0;
        while let Some(Ok(Message::Text(t))) = ws.next().await {
            let env = Envelope::from_json(&t).unwrap();
            for reply in answer(env.event, &mut n) {
                ws.send(Message::Text(Envelope::new(reply).to_json().into()))
                    .await
                    .unwrap();
            }
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .args([
            "ask",
            &format!("--ws=ws://{addr}/events"),
            "Wie spät ist es in New York?",
        ])
        .env("ARCHENTIC_CORE", "/nonexistent.sock") // the flag wins
        .env("XDG_RUNTIME_DIR", tmp.path()) // no Unix socket there
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "stderr={}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "In New York ist es jetzt 8:15 Uhr.\n");
}
