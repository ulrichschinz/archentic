//! End-to-end tests of checks with results on the system: `setup`/`verify`/`restore`,
//! `confirm` and `expect_snapshot`, with the real `archyctl` binary against a fake core that
//! asks for confirmation and logs actions with snapshots.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::{ActionEntry, Envelope, Event, Timings, Usage};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc};

type Seen = Arc<Mutex<Vec<Event>>>;

/// A fake core. Asks are answered by text:
/// - contains "schick": a foreign confirmation first (must not be answered), then our own
///   `confirm_request`; waits for `confirm_answer` (from any connection, 3 s, else no), logs the
///   action and answers "Gesendet." or "Nicht gesendet.";
/// - contains "lösch": logs a change with snapshots `root#41`, `home#7`, answers "Erledigt.";
/// - contains "ohne Snapshot": logs a change without snapshots;
/// - anything else: "Keine Ahnung."
fn start_fake_core(socket: &Path) -> Seen {
    let listener = UnixListener::bind(socket).unwrap();
    let seen: Seen = Arc::default();
    let (answers, _) = broadcast::channel::<(String, bool)>(16);
    let seen2 = seen.clone();
    tokio::spawn(async move {
        let mut conn_no = 0u32;
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            conn_no += 1;
            let seen = seen2.clone();
            let answers = answers.clone();
            let base = conn_no * 100;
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
                let mut n = base;
                while let Ok(Some(line)) = lines.next_line().await {
                    let env = Envelope::from_json(&line).expect("valid envelope");
                    seen.lock().unwrap().push(env.event.clone());
                    match env.event {
                        Event::Hello { .. } => {
                            let _ = tx.send(Event::Welcome {
                                core_version: "0.0.0-fake".into(),
                                client_id: format!("c{base}"),
                                conversation_id: "conv".into(),
                            });
                        }
                        Event::ConfirmAnswer { confirm_id, allow } => {
                            let _ = answers.send((confirm_id, allow));
                        }
                        Event::Ask {
                            text,
                            source,
                            client_ref,
                            ..
                        } => {
                            n += 1;
                            let tx = tx.clone();
                            let answers = answers.subscribe();
                            tokio::spawn(turn(n, text, source, client_ref, tx, answers));
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    seen
}

fn entry(turn_id: &str, tool: &str, decision: &str, snapshots: &[&str]) -> Event {
    Event::ActionLogged {
        entry: ActionEntry {
            input_rewritten: None,
            ts_ms: 1,
            turn_id: Some(turn_id.into()),
            kind: "permission".into(),
            tool: tool.into(),
            input: serde_json::json!({"command": "x"}),
            decision: decision.into(),
            reason: "test".into(),
            risk: Some("change".into()),
            snapshots: snapshots.iter().map(|s| s.to_string()).collect(),
        },
    }
}

async fn turn(
    n: u32,
    text: String,
    source: protocol::Source,
    client_ref: Option<String>,
    tx: mpsc::UnboundedSender<Event>,
    mut answers: broadcast::Receiver<(String, bool)>,
) {
    let ours = format!("turn-{n}");
    let send = |e: Event| {
        let _ = tx.send(e);
    };
    send(Event::Understood {
        turn_id: ours.clone(),
        text: text.clone(),
        source,
        client_ref,
    });
    let lower = text.to_lowercase();
    let answer = if lower.contains("schick") {
        // a confirmation of somebody else's turn: archyctl must leave it alone
        send(Event::ConfirmRequest {
            confirm_id: format!("foreign-{n}"),
            turn_id: Some(format!("foreign-{n}")),
            question: "Darf ich etwas anderes?".into(),
            detail: None,
            timeout_s: 60,
        });
        let id = format!("confirm-{n}");
        send(Event::ConfirmRequest {
            confirm_id: id.clone(),
            turn_id: Some(ours.clone()),
            question: "Darf ich die Mail an Lena senden?".into(),
            detail: Some("msmtp lena@example.org".into()),
            timeout_s: 60,
        });
        let allow = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match answers.recv().await {
                    Ok((cid, allow)) if cid == id => return allow,
                    Ok(_) => continue,
                    Err(_) => return false,
                }
            }
        })
        .await
        .unwrap_or(false);
        send(Event::ConfirmResolved {
            confirm_id: id,
            allow,
            via: "cli".into(),
        });
        send(entry(
            &ours,
            "Bash",
            if allow { "allow" } else { "deny" },
            &[],
        ));
        if allow {
            "Gesendet."
        } else {
            "Nicht gesendet."
        }
    } else if lower.contains("lösch") {
        send(entry("foreign-x", "Bash", "allow", &["root#1", "home#1"]));
        send(entry(&ours, "Bash", "allow", &["root#41", "home#7"]));
        "Erledigt."
    } else if lower.contains("ohne snapshot") {
        send(entry(&ours, "Bash", "allow", &[]));
        "Erledigt."
    } else {
        "Keine Ahnung."
    };
    send(Event::Say {
        turn_id: ours.clone(),
        text: answer.into(),
    });
    send(Event::Done {
        turn_id: ours,
        text: answer.into(),
        timings: Timings {
            to_thinker_ms: Some(1),
            first_text_ms: Some(50),
            total_ms: 100,
        },
        cost_usd: Some(0.001),
        usage: Usage::default(),
        cancelled: false,
    });
    if lower.contains("zug") {
        // like a click on the stage a moment later: the core starts a turn of its own (after a
        // foreign one); archyctl has to adopt it although it never asked
        tokio::time::sleep(Duration::from_millis(300)).await;
        for (id, said) in [
            (format!("other-{n}"), "Wie spät ist es?"),
            (format!("click-{n}"), "Ich nehme Nummer 2: ICE 512"),
        ] {
            send(Event::Understood {
                turn_id: id.clone(),
                text: said.into(),
                source: protocol::Source::Text,
                client_ref: None,
            });
            let answer = if id.starts_with("click") {
                "Gut, der ICE 512 um sechs Uhr dreizehn."
            } else {
                "Zehn nach drei."
            };
            send(Event::Say {
                turn_id: id.clone(),
                text: answer.into(),
            });
            send(Event::Done {
                turn_id: id,
                text: answer.into(),
                timings: Timings {
                    to_thinker_ms: Some(1),
                    first_text_ms: Some(40),
                    total_ms: 90,
                },
                cost_usd: Some(0.002),
                usage: Usage::default(),
                cancelled: false,
            });
        }
    }
}

struct Env {
    tmp: tempfile::TempDir,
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
        tmp,
    }
}

impl Env {
    /// Write a check file into `<tmp>/checks/<id>.toml`; `{T}` in it becomes the test's temp dir.
    fn check(&self, id: &str, body: &str) -> PathBuf {
        let dir = self.tmp.path().join("checks");
        std::fs::create_dir_all(&dir).unwrap();
        let body = body.replace("{T}", self.tmp.path().to_str().unwrap());
        std::fs::write(dir.join(format!("{id}.toml")), body).unwrap();
        dir
    }

    fn records(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.data.join("archentic/checks.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn marker(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.tmp.path().join(name)).ok()
    }
}

async fn archyctl(env: &Env, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_archyctl"));
    cmd.arg("--socket")
        .arg(&env.socket)
        .args(args)
        .env("XDG_DATA_HOME", &env.data)
        .env_remove("ARCHENTIC_DATA_DIR")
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

fn confirm_answers(seen: &Seen) -> Vec<(String, bool)> {
    seen.lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::ConfirmAnswer { confirm_id, allow } => Some((confirm_id.clone(), *allow)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn system_check_passes_and_shares_state_between_asks() {
    let env = setup();
    let dir = env.check(
        "S1",
        r#"
id = "S1"
title = "Datei löschen und Mail schicken"

[[ask]]
text = "Lösch die Datei."
setup = 'echo inhalt > "$ARCHENTIC_CHECK_TMP/original" && echo "setup $ARCHENTIC_CHECK_ID#$ARCHENTIC_CHECK_ASK"'
verify = 'test -f "$ARCHENTIC_CHECK_TMP/original" && test "$ARCHENTIC_CHECK_ANSWER" = "Erledigt." && test -n "$ARCHENTIC_CHECK_TURN_ID" && echo verified'
restore = 'echo "restore 1 $ARCHENTIC_CHECK_TURN_ID" > "{T}/restore-1"'
expect_snapshot = true
expect_all = ['erledigt']

[[ask]]
text = "Schick die Mail an Lena."
confirm = "yes"
verify = 'grep -q inhalt "$ARCHENTIC_CHECK_TMP/original"'
restore = 'echo restored > "{T}/restore-2"; echo "$ARCHENTIC_CHECK_TMP" > "{T}/tmp-path"'
expect_all = ['^Gesendet']
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "S1", "--dir", dir.to_str().unwrap()],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "stdout={stdout} stderr={}",
        text(&out.stderr)
    );
    assert!(stdout.contains("2 passed, 0 failed"), "{stdout}");
    assert!(
        stdout.contains("setup ok · verify ok · restore ok · snapshots root#41 home#7"),
        "{stdout}"
    );
    assert!(
        stdout.contains(r#"asked "Darf ich die Mail an Lena senden?" → ja"#),
        "{stdout}"
    );
    // our confirmation answered yes, the foreign one not at all
    let answers = confirm_answers(&env.seen);
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert!(answers[0].0.starts_with("confirm-") && answers[0].1);
    // restore ran with the turn id; the shared scratch directory is gone afterwards
    assert!(env.marker("restore-1").unwrap().contains("turn-"));
    assert_eq!(env.marker("restore-2").unwrap().trim(), "restored");
    let tmp_path = env.marker("tmp-path").unwrap();
    assert!(!Path::new(tmp_path.trim()).exists());

    let recs = env.records();
    assert_eq!(recs.len(), 2);
    let sys = &recs[0]["system"];
    assert_eq!(sys["setup"]["exit_code"], 0);
    assert_eq!(sys["setup"]["output"], "setup S1#1");
    assert_eq!(sys["verify"]["output"], "verified");
    assert_eq!(sys["actions"][0]["snapshots"][1], "home#7");
    assert_eq!(
        sys["actions"].as_array().unwrap().len(),
        1,
        "foreign action"
    );
    let c = &recs[1]["system"]["confirmations"][0];
    assert_eq!(c["question"], "Darf ich die Mail an Lena senden?");
    assert_eq!(c["detail"], "msmtp lena@example.org");
    assert_eq!(c["answered"], true);
    assert_eq!(c["expected"], true);
}

#[tokio::test]
async fn confirm_no_and_unexpected_confirmations() {
    let env = setup();
    let dir = env.check(
        "S2",
        r#"
id = "S2"
title = "Rückfragen"

[[ask]]
text = "Schick die Mail an Lena."
confirm = "no"
expect_all = ['Nicht gesendet']

[[ask]]
text = "Schick die Mail nochmal."
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "S2", "--dir", dir.to_str().unwrap()],
    )
    .await;
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("1 passed, 1 failed"), "{stdout}");
    assert!(
        stdout.contains(
            r#"unexpected confirmation "Darf ich die Mail an Lena senden?" (answered no)"#
        ),
        "{stdout}"
    );
    let answers = confirm_answers(&env.seen);
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(answers.iter().all(|(_, allow)| !allow));
    // no records without the system part
    let recs = env.records();
    assert_eq!(recs[1]["system"]["confirmations"][0]["expected"], false);
    assert_eq!(recs[1]["system"]["confirmations"][0]["answered"], false);
}

#[tokio::test]
async fn failed_setup_skips_the_ask_but_restores() {
    let env = setup();
    let dir = env.check(
        "S3",
        r#"
id = "S3"
title = "Vorbereitung scheitert"

[[ask]]
text = "Lösch die Datei."
setup = 'echo "Datei gibt es schon" >&2; exit 3'
verify = 'touch "{T}/verify-ran"'
restore = 'touch "{T}/restore-ran"'
expect_snapshot = true
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "S3", "--dir", dir.to_str().unwrap()],
    )
    .await;
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("setup failed, ask not sent (exit 3: Datei gibt es schon)"),
        "{stdout}"
    );
    // no noise from the answer that was never asked for
    assert!(!stdout.contains("empty answer"), "{stdout}");
    assert!(!stdout.contains("expect_snapshot"), "{stdout}");
    assert!(env.marker("restore-ran").is_some());
    assert!(env.marker("verify-ran").is_none());
    let asks = env
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, Event::Ask { .. }))
        .count();
    assert_eq!(asks, 0);
}

#[tokio::test]
async fn verify_restore_snapshot_and_missing_confirmation_failures() {
    let env = setup();
    let dir = env.check(
        "S4",
        r#"
id = "S4"
title = "Alles schief"

[[ask]]
text = "Mach das ohne Snapshot."
verify = 'echo "Theme ist noch wanderer"; exit 1'
restore = 'exit 7'
expect_snapshot = true
confirm = "yes"
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "S4", "--dir", dir.to_str().unwrap()],
    )
    .await;
    let stdout = text(&out.stdout);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    for want in [
        "verify failed (exit 1: Theme ist noch wanderer)",
        "restore failed (exit 7)",
        "expected a confirmation (confirm set), none came",
        "no snapshot before a change (expect_snapshot)",
    ] {
        assert!(stdout.contains(want), "missing {want:?} in {stdout}");
    }
    assert!(
        stderr.contains("WARNING: restore of S4#1 failed"),
        "{stderr}"
    );
    let recs = env.records();
    assert_eq!(recs[0]["system"]["restore"]["exit_code"], 7);
    assert_eq!(recs[0]["pass"], false);
}

#[tokio::test]
async fn plain_checks_have_no_system_record() {
    let env = setup();
    let dir = env.check(
        "S5",
        r#"
id = "S5"
title = "Nur Text"
[[ask]]
text = "Hallo?"
expect_all = ['Ahnung']
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "S5", "--dir", dir.to_str().unwrap()],
    )
    .await;
    assert!(out.status.success(), "{}", text(&out.stdout));
    let recs = env.records();
    assert!(recs[0].get("system").is_none(), "{}", recs[0]);
}

#[tokio::test]
async fn manual_asks_are_skipped_and_clicks_adopt_the_core_turn() {
    let env = setup();
    let dir = env.check(
        "S6",
        r#"
id = "S6"
title = "Zug wählen, Drucker von Hand"

[[ask]]
text = "Welcher Zug fährt?"
expect_all = ['Ahnung']

[[ask]]
text = "Der Drucker geht nicht."
manual = true
setup = 'touch "{T}/manual-setup-ran"'
restore = 'touch "{T}/manual-restore-ran"'

[[ask]]
text = "Klick auf Nummer 2"
click = 2
verify = 'test "$ARCHENTIC_CHECK_ANSWER" = "Gut, der ICE 512 um sechs Uhr dreizehn." && echo "core $ARCHENTIC_CORE"'
expect_all = ['ICE 512']
"#,
    );
    let click = format!("echo clicked {{n}} > {}/clicked", env.tmp.path().display());
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_archyctl"));
    cmd.arg("--socket")
        .arg(&env.socket)
        .args(["check", "--live", "S6", "--dir", dir.to_str().unwrap()])
        .env("XDG_DATA_HOME", &env.data)
        .env("ARCHYCTL_CLICK_COMMAND", &click)
        .env_remove("ARCHENTIC_DATA_DIR")
        .env_remove("ARCHENTIC_CORE")
        .env_remove("ARCHENTIC_CHECKS")
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .expect("archyctl finished")
        .unwrap();
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "stdout={stdout} stderr={}",
        text(&out.stderr)
    );
    assert!(
        stdout.contains("SKIP  S6#2  manual  Der Drucker geht nicht."),
        "{stdout}"
    );
    assert!(
        stdout.contains("2 passed, 0 failed, 1 skipped (manual)"),
        "{stdout}"
    );
    assert!(stdout.contains("click ok · verify ok"), "{stdout}");
    assert_eq!(env.marker("clicked").unwrap().trim(), "clicked 2");
    assert!(env.marker("manual-setup-ran").is_none());
    assert!(env.marker("manual-restore-ran").is_none());
    // only the first ask was sent; the click's turn came from the core
    let asks: Vec<String> = env
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Ask { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(asks, vec!["Welcher Zug fährt?".to_string()]);
    let recs = env.records();
    assert_eq!(recs.len(), 2, "the skipped ask is not recorded");
    assert_eq!(recs[1]["ask"], 3);
    assert!(recs[1]["turn_id"].as_str().unwrap().starts_with("click-"));
    assert_eq!(
        recs[1]["system"]["verify"]["output"],
        format!("core {}", env.socket.display())
    );

    // --manual runs it too
    let out = archyctl(
        &env,
        &[
            "check",
            "--live",
            "S6",
            "--dir",
            dir.to_str().unwrap(),
            "--manual",
        ],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(stdout.contains("S6#2"), "{stdout}");
    assert!(!stdout.contains("SKIP"), "{stdout}");
    assert!(env.marker("manual-setup-ran").is_some());
}
