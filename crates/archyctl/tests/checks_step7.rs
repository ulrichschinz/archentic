//! End-to-end tests of the step 7 parts of checks: waiting for a `notice` (window, after the
//! turn's done, `verify_notice`), steps without a turn (`no_turn`) and `restart` (the core drops
//! every connection; archyctl reconnects once a thinker is connected again), with the real
//! `archyctl` binary against a fake core.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::{Envelope, Event, Timings, Usage};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, watch};

struct Core {
    /// Number of `hello`s (connections) so far.
    hellos: Arc<AtomicU32>,
    /// Whether `status` reports a thinker.
    thinker: Arc<AtomicBool>,
    /// What the fake remembered "for this conversation" (survives the restart).
    remembered: Arc<Mutex<Option<String>>>,
}

/// A fake core. Asks are answered by text:
/// - "erinner … <ms>": answers "Mach ich." and sends a notice "Denk an die Tabletten." to every
///   connection <ms> after the done;
/// - "lang": sends a notice "Denk an den Tee." in the middle of the turn, then answers;
/// - "merk … <number>": remembers the number; "welche zahl": answers with it;
/// - else "Keine Ahnung."
///
/// The file `<dir>/restart` (written by the test's restart command) makes the core drop every
/// connection and report no thinker for 400 ms, like a restart of core and thinker.
fn start_fake_core(socket: &Path, dir: &Path) -> Core {
    let listener = UnixListener::bind(socket).unwrap();
    let core = Core {
        hellos: Arc::default(),
        thinker: Arc::new(AtomicBool::new(true)),
        remembered: Arc::default(),
    };
    let (notices, _) = broadcast::channel::<Event>(16);
    let (generation, _) = watch::channel(0u32);
    let generation = Arc::new(generation);

    // the "restart": watch for the marker file
    {
        let marker = dir.join("restart");
        let generation = generation.clone();
        let thinker = core.thinker.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if std::fs::remove_file(&marker).is_ok() {
                    thinker.store(false, Ordering::SeqCst);
                    generation.send_modify(|g| *g += 1);
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    thinker.store(true, Ordering::SeqCst);
                }
            }
        });
    }

    let hellos = core.hellos.clone();
    let thinker = core.thinker.clone();
    let remembered = core.remembered.clone();
    tokio::spawn(async move {
        let mut n = 0u32;
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let hellos = hellos.clone();
            let thinker = thinker.clone();
            let remembered = remembered.clone();
            let notices = notices.clone();
            let mut gen_rx = generation.subscribe();
            n += 100;
            let base = n;
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let (tx, mut rx) = mpsc::unbounded_channel::<Event>();
                let mut notice_rx = notices.subscribe();
                let tx2 = tx.clone();
                let forward = tokio::spawn(async move {
                    while let Ok(ev) = notice_rx.recv().await {
                        let _ = tx2.send(ev);
                    }
                });
                let writer = tokio::spawn(async move {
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
                loop {
                    let line = tokio::select! {
                        l = lines.next_line() => match l {
                            Ok(Some(l)) => l,
                            _ => break,
                        },
                        _ = gen_rx.changed() => break,
                    };
                    let env = Envelope::from_json(&line).expect("valid envelope");
                    match env.event {
                        Event::Hello { .. } => {
                            hellos.fetch_add(1, Ordering::SeqCst);
                            let _ = tx.send(Event::Welcome {
                                core_version: "0.0.0-fake".into(),
                                client_id: format!("c{base}"),
                                conversation_id: "conv".into(),
                            });
                        }
                        Event::StatusRequest {} => {
                            let _ = tx.send(Event::Status {
                                core_version: "0.0.0-fake".into(),
                                conversation_id: "conv".into(),
                                thinker_connected: thinker.load(Ordering::SeqCst),
                                thinker_name: None,
                                clients: vec!["archyctl".into()],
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
                            tokio::spawn(turn(
                                k,
                                text,
                                source,
                                client_ref,
                                tx.clone(),
                                notices.clone(),
                                remembered.clone(),
                            ));
                        }
                        _ => {}
                    }
                }
                // a restart: the connection goes away
                forward.abort();
                writer.abort();
            });
        }
    });
    core
}

fn notice(id: u32, text: &str) -> Event {
    notice_of(id, text, "r1")
}

/// Built from JSON, so the test does not depend on which optional fields `notice` has.
fn notice_of(id: u32, text: &str, request_id: &str) -> Event {
    let json = serde_json::json!({
        "v": 0, "ts_ms": 0, "type": "notice", "notice_id": format!("n{id}"), "text": text,
        "priority": "urgent", "request_id": request_id,
    });
    Envelope::from_json(&json.to_string()).unwrap().event
}

async fn turn(
    n: u32,
    text: String,
    source: protocol::Source,
    client_ref: Option<String>,
    tx: mpsc::UnboundedSender<Event>,
    notices: broadcast::Sender<Event>,
    remembered: Arc<Mutex<Option<String>>>,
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
    let number = lower
        .split(|c: char| !c.is_ascii_digit())
        .find(|w| !w.is_empty())
        .map(str::to_string);
    let mut later: Option<u64> = None;
    let mut background: Option<u64> = None;
    let answer = if lower.contains("hintergrund") {
        background = number.as_deref().and_then(|v| v.parse().ok());
        "Ich kümmere mich darum.".to_string()
    } else if lower.contains("erinner") {
        later = number.as_deref().and_then(|v| v.parse().ok());
        "Mach ich.".to_string()
    } else if lower.contains("lang") {
        send(Event::Say {
            turn_id: ours.clone(),
            text: "Also, ".into(),
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = notices.send(notice(n, "Denk an den Tee."));
        tokio::time::sleep(Duration::from_millis(200)).await;
        "Also, das dauert.".to_string()
    } else if lower.contains("merk") {
        *remembered.lock().unwrap() = number;
        "Gemerkt, nur für dieses Gespräch.".to_string()
    } else if lower.contains("welche zahl") {
        match remembered.lock().unwrap().clone() {
            Some(z) => format!("Die {z}."),
            None => "Weiß ich nicht mehr.".into(),
        }
    } else {
        "Keine Ahnung.".to_string()
    };
    send(Event::Say {
        turn_id: ours.clone(),
        text: answer.clone(),
    });
    send(Event::Done {
        turn_id: ours,
        text: answer,
        timings: Timings {
            to_thinker_ms: Some(1),
            first_text_ms: Some(20),
            total_ms: 40,
        },
        cost_usd: Some(0.001),
        usage: Usage::default(),
        cancelled: false,
    });
    if let Some(ms) = background {
        // a background run of its own request reports when it is done
        let notices = notices.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let _ = notices.send(notice_of(
                n * 10 + 5,
                &format!("Fertig mit Auftrag {n}."),
                &format!("r{n}"),
            ));
        });
    }
    if let Some(ms) = later {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        // one that does not match first, then the reminder
        let _ = notices.send(notice(n * 10, "Übrigens: Es regnet."));
        let _ = notices.send(notice(n * 10 + 1, "Denk an die Tabletten."));
    }
}

struct Env {
    tmp: tempfile::TempDir,
    socket: PathBuf,
    data: PathBuf,
    core: Core,
}

fn setup() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("core.sock");
    let data = tmp.path().join("data");
    let core = start_fake_core(&socket, tmp.path());
    Env {
        socket,
        data,
        core,
        tmp,
    }
}

impl Env {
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
}

async fn archyctl(env: &Env, args: &[&str], vars: &[(&str, String)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_archyctl"));
    cmd.arg("--socket")
        .arg(&env.socket)
        .args(args)
        .env("XDG_DATA_HOME", &env.data)
        .env_remove("ARCHENTIC_DATA_DIR")
        .env_remove("ARCHENTIC_CORE")
        .env_remove("ARCHENTIC_CHECKS")
        .env_remove("ARCHYCTL_RESTART_COMMAND")
        .kill_on_drop(true);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .expect("archyctl finished")
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[tokio::test]
async fn waits_for_the_notice_in_its_window() {
    let env = setup();
    let dir = env.check(
        "N1",
        r#"
id = "N1"
title = "Erinnerung"

[[ask]]
text = "Erinner mich in 600 ms an die Tabletten."
verify = 'echo verified'
wait_for_notice = 5
expect_notice = ['tablette']
notice_after_s = 0.3
notice_before_s = 3
notice_after_done = true
verify_notice = 'echo "got: $ARCHENTIC_CHECK_NOTICE"'
restore = 'echo "$ARCHENTIC_CHECK_NOTICE" > "{T}/restored"'
expect_all = ['mach ich']
"#,
    );
    let started = std::time::Instant::now();
    let out = archyctl(
        &env,
        &["check", "--live", "N1", "--dir", dir.to_str().unwrap()],
        &[],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    // the matching notice ended the wait long before 5 s
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    assert!(stdout.contains("1 passed, 0 failed"), "{stdout}");
    assert!(
        stdout.contains(r#"verify ok · notice after 0."#)
            && stdout.contains(r#""Denk an die Tabletten." · verify_notice ok · restore ok"#),
        "{stdout}"
    );
    let rec = &env.records()[0];
    let notice = &rec["system"]["notice"];
    assert_eq!(notice["seen"].as_array().unwrap().len(), 2, "{notice}");
    assert_eq!(notice["matched"], 1);
    assert_eq!(notice["seen"][1]["priority"], "urgent");
    assert_eq!(notice["seen"][1]["request_id"], "r1");
    let at = notice["seen"][1]["at_ms"].as_i64().unwrap();
    assert!((500..3000).contains(&at), "{at}");
    assert!(notice["done_at_ms"].as_i64().unwrap() < at);
    assert_eq!(
        rec["system"]["verify_notice"]["output"],
        "got: Denk an die Tabletten."
    );
    let restored = std::fs::read_to_string(env.tmp.path().join("restored")).unwrap();
    assert_eq!(restored.trim(), "Denk an die Tabletten.");
}

#[tokio::test]
async fn notice_failures_too_early_too_late_missing_and_during_the_turn() {
    let env = setup();
    let dir = env.check(
        "N2",
        r#"
id = "N2"
title = "Erinnerung falsch"

[[ask]]
text = "Erinner mich in 100 ms."
wait_for_notice = 3
expect_notice = ['tablette']
notice_after_s = 1.5

[[ask]]
text = "Erinner mich in 900 ms."
wait_for_notice = 3
expect_notice = ['tablette']
notice_before_s = 0.5

[[ask]]
text = "Erinner mich in 100 ms."
wait_for_notice = 1
expect_notice = ['kaffee']
verify_notice = 'echo should not matter'

[[ask]]
text = "Erzähl was Langes."
wait_for_notice = 2
expect_notice = ['tee']
notice_after_done = true
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "N2", "--dir", dir.to_str().unwrap()],
        &[],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(stdout.contains("0 passed, 4 failed"), "{stdout}");
    assert!(
        stdout.contains("too early (notice_after_s 1.5)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("too late (notice_before_s 0.5)"),
        "{stdout}"
    );
    assert!(
        stdout.contains(r#"no notice matching ["kaffee"] within 1 s (other notices: "Übrigens: Es regnet." after"#),
        "{stdout}"
    );
    assert!(
        stdout.contains("during the turn (done after") && stdout.contains("notice_after_done"),
        "{stdout}"
    );
}

#[tokio::test]
async fn restart_reconnects_and_the_conversation_goes_on() {
    let env = setup();
    let dir = env.check(
        "R9",
        r#"
id = "R9"
title = "Neustart"

[[ask]]
text = "Merk dir die Zahl 4711."
expect_all = ['gemerkt']

[[ask]]
text = "Kern und Denker neu starten."
no_turn = true
restart = ["archentic-core", "archentic-thinker-claude"]
verify = 'echo restarted'

[[ask]]
text = "Welche Zahl hatte ich dir gesagt?"
expect_all = ['4711']
"#,
    );
    let restart = format!(
        // synchronous like systemctl restart: returns once the fake has dropped everything
        "echo {{units}} > {0}/units; touch {0}/restart; while [ -e {0}/restart ]; do sleep 0.02; done",
        env.tmp.path().display()
    );
    let out = archyctl(
        &env,
        &["check", "--live", "R9", "--dir", dir.to_str().unwrap()],
        &[("ARCHYCTL_RESTART_COMMAND", restart)],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    assert!(stdout.contains("3 passed, 0 failed"), "{stdout}");
    assert!(
        stdout.contains("PASS  R9#2  step  Kern und Denker neu starten."),
        "{stdout}"
    );
    assert!(
        stdout.contains("restart archentic-core archentic-thinker-claude ok (back after"),
        "{stdout}"
    );
    let units = std::fs::read_to_string(env.tmp.path().join("units")).unwrap();
    assert_eq!(units.trim(), "archentic-core archentic-thinker-claude");
    // two connections at the start, at least two new ones after the restart
    assert!(env.core.hellos.load(Ordering::SeqCst) >= 4);
    let recs = env.records();
    assert_eq!(recs.len(), 3);
    let r = &recs[1]["system"]["restart"];
    assert_eq!(r["units"][1], "archentic-thinker-claude");
    // the fake reports no thinker for 400 ms after the restart
    assert!(r["back_ms"].as_u64().unwrap() >= 300, "{r}");
    assert_eq!(recs[1]["system"]["verify"]["output"], "restarted");
    assert!(recs[2]["answer"].as_str().unwrap().contains("4711"));
    assert_eq!(env.core.remembered.lock().unwrap().as_deref(), Some("4711"));
}

#[tokio::test]
async fn a_restart_that_does_not_come_back_fails_and_skips_the_ask() {
    let env = setup();
    env.core.thinker.store(false, Ordering::SeqCst);
    let dir = env.check(
        "R8",
        r#"
id = "R8"
title = "Neustart ohne Denker"

[[ask]]
text = "Welche Zahl?"
restart = ["archentic-thinker-claude"]
restore = 'echo restored'

[[ask]]
text = "Kaputter Neustart"
no_turn = true
restart = ["archentic-core"]
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "R8", "--dir", dir.to_str().unwrap()],
        &[
            ("ARCHYCTL_RESTART_COMMAND", "true".into()),
            ("ARCHYCTL_RESTART_TIMEOUT_MS", "600".into()),
        ],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(stdout.contains("0 passed, 2 failed"), "{stdout}");
    assert!(
        stdout.contains(
            "restart failed, ask not sent (the core answers, but no thinker is connected within 1 s after the restart)"
        ),
        "{stdout}"
    );
    assert!(stdout.contains("restore ok"), "{stdout}");
    // nothing was asked
    let recs = env.records();
    assert_eq!(recs[0]["turn_id"], serde_json::Value::Null);
    assert_eq!(recs[0]["system"]["restore"]["output"], "restored");
    let _ = &env.core.remembered;
}

#[tokio::test]
async fn a_failing_restart_command_fails_the_step() {
    let env = setup();
    let dir = env.check(
        "R7",
        r#"
id = "R7"
title = "Neustart scheitert"

[[ask]]
text = "Neustart"
no_turn = true
restart = ["archentic-core"]
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "R7", "--dir", dir.to_str().unwrap()],
        &[(
            "ARCHYCTL_RESTART_COMMAND",
            "echo no such unit {units}; exit 5".into(),
        )],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(
        stdout.contains("restart failed, ask not sent (exit 5: no such unit archentic-core)"),
        "{stdout}"
    );
}

/// The real checks/R2.toml against the fake core: lib/step7.py saves the memory (in the test's
/// data directory), checks that 4711 did not go into it, the restart reconnects, and the number
/// is still known.
#[tokio::test]
async fn the_real_r2_passes_against_the_fake_core() {
    let env = setup();
    let checks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
    let restart = format!(
        "touch {0}/restart; while [ -e {0}/restart ]; do sleep 0.02; done",
        env.tmp.path().display()
    );
    let out = archyctl(
        &env,
        &["check", "--live", "R2", "--dir", checks.to_str().unwrap()],
        &[
            ("ARCHYCTL_RESTART_COMMAND", restart),
            (
                "XDG_CONFIG_HOME",
                env.tmp.path().join("config").display().to_string(),
            ),
        ],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout} {}", text(&out.stderr));
    assert!(stdout.contains("3 passed, 0 failed"), "{stdout}");
    assert!(stdout.contains("verify ok"), "{stdout}");
    let recs = env.records();
    let verify = recs[0]["system"]["verify"]["output"].as_str().unwrap();
    assert!(verify.contains("no new entry matches '4711'"), "{verify}");
}

/// Step 7b: two background requests one after the other, a question in between, then a step
/// that waits for both notices, counted from the first ask (`notice_since_ask`) and from two
/// different requests (`notice_count`); notices that came during the asks in between count.
#[tokio::test]
async fn waits_for_several_notices_since_an_earlier_ask() {
    let env = setup();
    let dir = env.check(
        "B9",
        r#"
id = "B9"
title = "Zwei im Hintergrund"

[[ask]]
text = "Kümmer dich im Hintergrund um eins, 700 ms."
expect_all = ['kümmere']

[[ask]]
text = "Kümmer dich im Hintergrund um zwei, 150 ms."

[[ask]]
text = "Was anderes."
expect_all = ['keine ahnung']

[[ask]]
text = "Beide melden sich."
no_turn = true
wait_for_notice = 5
notice_since_ask = 1
notice_count = 2
expect_notice = ['fertig']
notice_before_s = 5
verify_notice = 'echo "last: $ARCHENTIC_CHECK_NOTICE"'

[[ask]]
text = "Drei melden sich nicht."
no_turn = true
wait_for_notice = 1
notice_since_ask = 1
notice_count = 3
expect_notice = ['fertig']
"#,
    );
    let out = archyctl(
        &env,
        &["check", "--live", "B9", "--dir", dir.to_str().unwrap()],
        &[],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    assert!(stdout.contains("4 passed, 1 failed"), "{stdout}");
    assert!(
        stdout.contains("PASS  B9#4  step  Beide melden sich."),
        "{stdout}"
    );
    assert!(
        stdout.contains("2 notices from ask 1: ") && stdout.contains(r#""Fertig mit Auftrag"#),
        "{stdout}"
    );
    assert!(
        stdout.contains(r#"2 of 3 notices matching ["fertig"] within 1 s"#),
        "{stdout}"
    );
    let recs = env.records();
    let n = &recs[3]["system"]["notice"];
    assert_eq!(n["since_ask"], 1, "{n}");
    let all = n["matched_all"].as_array().unwrap();
    assert_eq!(all.len(), 2, "{n}");
    let ids: Vec<&str> = all
        .iter()
        .map(|i| {
            n["seen"][i.as_u64().unwrap() as usize]["request_id"]
                .as_str()
                .unwrap()
        })
        .collect();
    assert_ne!(ids[0], ids[1]);
    // the second request (150 ms) reported before the first (700 ms), both after ask 1 was sent
    let ats: Vec<i64> = all
        .iter()
        .map(|i| {
            n["seen"][i.as_u64().unwrap() as usize]["at_ms"]
                .as_i64()
                .unwrap()
        })
        .collect();
    assert!(ats.iter().all(|&a| (0..5000).contains(&a)), "{ats:?}");
    assert!(
        recs[3]["system"]["verify_notice"]["output"]
            .as_str()
            .unwrap()
            .starts_with("last: Fertig mit Auftrag"),
        "{}",
        recs[3]
    );
}
