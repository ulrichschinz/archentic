//! End-to-end tests: the real `archyctl` binary against a tiny fake core on a Unix socket.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::{AudioPhase, Envelope, Event, Source, TalkAction, Timings, Usage, VoiceTimings};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;

/// Everything the fake core received, for assertions.
type Seen = Arc<Mutex<Vec<Event>>>;

/// A fake core: answers `hello`, `status_request` and `ask` like the contract says.
/// Every ask also produces a foreign turn first, which archyctl must ignore.
/// `listen_file` is answered as core and `audio` together would (see [`spoken`]).
fn start_fake_core(socket: &Path) -> Seen {
    start_fake_core_with(socket, true)
}

/// `audio_connected`: whether `status` lists an `audio` client.
fn start_fake_core_with(socket: &Path, audio_connected: bool) -> Seen {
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
                    for reply in answer_with(env.event, &mut n, audio_connected) {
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
    answer_with(event, n, true)
}

/// What the fake `audio` "hears" in a file, by file name, and whether `timed` follows.
/// `None`: nothing understood.
fn spoken(path: &str) -> Option<(&'static str, bool)> {
    let stem = Path::new(path).file_stem().unwrap().to_str().unwrap();
    match stem {
        "E1-1" => Some(("Wie spät ist es in New York", true)),
        "E1-2" => Some(("Wie wird das Wetter morgen?", true)),
        "X1-1" => Some(("Ganz was anderes, wirklich", true)),
        "X1-2" => Some(("Wie wird das Wetter morgen?", false)),
        _ => None,
    }
}

fn voice_timings(sound: u64) -> VoiceTimings {
    VoiceTimings {
        stt_ms: 210,
        to_text_ms: 250,
        to_first_text_ms: Some(1300),
        to_first_sound_ms: Some(sound),
        tts_first_chunk_ms: Some(320),
    }
}

fn answer_with(event: Event, n: &mut u32, audio_connected: bool) -> Vec<Event> {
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
            clients: if audio_connected {
                vec!["archyctl".into(), "audio".into(), "shell".into()]
            } else {
                vec!["archyctl".into(), "shell".into()]
            },
            turns: 7,
            running_turn: None,
            uptime_s: 3725,
            open_confirms: vec![protocol::OpenConfirm {
                confirm_id: "cf-0001".into(),
                turn_id: None,
                question: "Darf ich pushen?".into(),
            }],
            persona: Some(protocol::ActivePersona {
                id: "archy".into(),
                name: "Agent Archy".into(),
                ..Default::default()
            }),
            lane_runs: vec![],
            cockpit: None,
            runway: None,
        }],
        // the fake knows two personas
        Event::PersonaSwitch { persona } => match persona.to_lowercase().as_str() {
            "greta" => vec![
                Event::ActionLogged {
                    entry: protocol::ActionEntry {
                        input_rewritten: None,
                        ts_ms: 1,
                        turn_id: None,
                        kind: "surface".into(),
                        tool: "persona_switch".into(),
                        input: serde_json::json!({ "persona": persona }),
                        decision: "allow".into(),
                        reason: "the person switched the persona".into(),
                        risk: Some("read".into()),
                        snapshots: Vec::new(),
                    },
                },
                Event::Status {
                    core_version: "0.0.0-fake".into(),
                    conversation_id: "conv".into(),
                    thinker_connected: true,
                    thinker_name: None,
                    clients: vec![],
                    turns: 7,
                    running_turn: None,
                    uptime_s: 1,
                    open_confirms: vec![],
                    persona: Some(protocol::ActivePersona {
                        id: "greta".into(),
                        name: "Greta".into(),
                        color: Some("#4a6fa5".into()),
                        figure: None,
                    }),
                    lane_runs: vec![],
                    cockpit: None,
                    runway: None,
                },
            ],
            _ => vec![Event::Error {
                turn_id: None,
                message: format!("there is no persona {persona:?}"),
            }],
        },
        // the fake settles every confirmation it knows (ids starting with `cf-`)
        Event::ConfirmAnswer { confirm_id, allow } if confirm_id.starts_with("cf-") => {
            let mut v = vec![Event::ConfirmResolved {
                confirm_id: confirm_id.clone(),
                allow,
                via: "cli".into(),
            }];
            // a confirmation of an ask turn: finish that turn
            if let Some(t) = confirm_id.strip_prefix("cf-turn-") {
                let turn = format!("turn-{t}");
                let answer = if allow { "Gepusht." } else { "Dann nicht." };
                v.push(Event::Say {
                    turn_id: turn.clone(),
                    text: answer.into(),
                });
                v.push(done(&turn, answer));
            }
            v
        }
        Event::Ask {
            text,
            source,
            client_ref,
            ..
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
            if text.contains("pushen") {
                // the guardian asks; `ohne Antwort`: nobody answers and it times out
                v.push(Event::ActionLogged {
                    entry: protocol::ActionEntry {
                        input_rewritten: None,
                        ts_ms: 0,
                        turn_id: Some(ours.clone()),
                        kind: "permission".into(),
                        tool: "Bash".into(),
                        input: serde_json::json!({"command": "git status"}),
                        decision: "allow".into(),
                        reason: String::new(),
                        risk: Some("read".into()),
                        snapshots: vec![],
                    },
                });
                let confirm_id = format!("cf-{ours}");
                v.push(Event::ConfirmRequest {
                    confirm_id: confirm_id.clone(),
                    turn_id: Some(ours.clone()),
                    question: "Darf ich nach GitHub pushen?".into(),
                    detail: Some("git push origin main".into()),
                    timeout_s: 60,
                });
                if text.contains("ohne Antwort") {
                    v.push(Event::ConfirmResolved {
                        confirm_id,
                        allow: false,
                        via: "timeout".into(),
                    });
                    v.push(done(&ours, "Ich habe nicht gepusht."));
                }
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
            if text.contains("Grafikspeicher") {
                // tempo part B: first a sentence, then the tool, then the result
                for (i, p) in ["Ich schau nach, was den Grafikspeicher belegt.", "\n"]
                    .iter()
                    .enumerate()
                {
                    v.push(Event::Say {
                        turn_id: ours.clone(),
                        text: (*p).into(),
                    });
                    if i == 1 {
                        v.push(Event::Working {
                            turn_id: ours.clone(),
                            what: "Ich führe einen Befehl aus".into(),
                        });
                    }
                }
                v.push(Event::Say {
                    turn_id: ours.clone(),
                    text: "Gerade belegt Firefox zwei Gigabyte.".into(),
                });
                v.push(done(
                    &ours,
                    "Ich schau nach, was den Grafikspeicher belegt.\nGerade belegt Firefox zwei Gigabyte.",
                ));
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
        Event::ListenFile {
            path, client_ref, ..
        } => {
            let transcribing = Event::AudioState {
                phase: AudioPhase::Transcribing,
                detail: None,
                client_ref: client_ref.clone(),
            };
            let Some((heard, timed)) = spoken(&path) else {
                return vec![
                    transcribing,
                    Event::AudioState {
                        phase: AudioPhase::Idle,
                        detail: Some("Nichts verstanden".into()),
                        client_ref,
                    },
                ];
            };
            // The core's error to a talk start without audio goes to everybody; not ours.
            let mut v = vec![
                transcribing,
                Event::Error {
                    turn_id: None,
                    message: "Ich kann gerade nicht hören: der Ton-Dienst läuft nicht.".into(),
                },
            ];
            v.extend(answer_with(
                Event::Ask {
                    text: heard.into(),
                    source: Source::Voice,
                    client_ref,
                    voice: None,
                },
                n,
                audio_connected,
            ));
            let ours = format!("turn-{n}");
            // a foreign `timed` must be ignored
            v.insert(
                v.len() - 2,
                Event::Timed {
                    turn_id: format!("foreign-{n}"),
                    timings: voice_timings(99_999),
                },
            );
            if timed {
                let t = Event::Timed {
                    turn_id: ours,
                    timings: voice_timings(1800),
                };
                if path.ends_with("-1.wav") {
                    // before `done`, like a first sentence that sounds while the answer streams
                    v.insert(v.len() - 1, t);
                } else {
                    // after `done`: archyctl has to wait for it
                    v.push(t);
                }
            }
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
        .env("XDG_CONFIG_HOME", env.data.with_file_name("config"))
        .env_remove("ARCHENTIC_CONFIG_DIR")
        .env_remove("ARCHENTIC_DATA_DIR")
        .env_remove("ARCHYCTL_TIMED_GRACE_MS")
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
async fn persona_lists_and_switches_through_the_core() {
    let env = setup();
    let personas = env.data.with_file_name("config").join("archentic/personas");
    std::fs::create_dir_all(&personas).unwrap();
    std::fs::write(
        personas.join("archy.toml"),
        "name = \"Agent Archy\"\nvoice = \"vivian\"\n",
    )
    .unwrap();
    let out = archyctl(&env, &["persona"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("* archy      Agent Archy"), "{stdout}");
    assert!(
        stdout.ends_with("active: Agent Archy (archy)\n"),
        "{stdout}"
    );

    let out = archyctl(&env, &["persona", "Greta"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "active: Greta (greta)\n");
    assert!(
        env.seen
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::PersonaSwitch { persona } if persona == "Greta"))
    );

    let out = archyctl(&env, &["persona", "Zorro"]).await;
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("there is no persona"),
        "{}",
        text(&out.stderr)
    );
}

#[tokio::test]
async fn memory_shows_the_files() {
    let env = setup();
    let out = archyctl(&env, &["memory"]).await;
    assert!(out.status.success());
    assert!(text(&out.stdout).starts_with("nothing remembered yet"));
    let dir = env.data.join("archentic/memory");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("preferences.md"),
        "- Trinkt Kaffee schwarz <!-- id=m1 since=2026-12-02 source=conversation -->\n",
    )
    .unwrap();
    let out = archyctl(&env, &["memory"]).await;
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("Vorlieben (preferences)\n  - Trinkt Kaffee schwarz (m1, seit 2026-12-02)"),
        "{stdout}"
    );
}

#[tokio::test]
async fn check_e1_passes_and_is_recorded() {
    let env = setup();
    let dir = repo_checks();
    let out = archyctl(
        &env,
        &["check", "--live", "E1", "--dir", dir.to_str().unwrap()],
    )
    .await;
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
            "--live",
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
async fn text_before_tool_is_checked_from_the_order_of_events() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("T9.toml"),
        r#"
id = "T9"
title = "first a sentence, then tools"
max_first_text_ms = 2500
[[ask]]
text = "Was belegt gerade den Grafikspeicher?"
expect_text_before_tool = true
[[ask]]
text = "Wie wird das Wetter morgen?"
expect_text_before_tool = true
"#,
    )
    .unwrap();
    let out = archyctl(
        &env,
        &[
            "check",
            "--live",
            "T9",
            "--dir",
            dir.path().to_str().unwrap(),
        ],
    )
    .await;
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("PASS  T9#1"), "{stdout}");
    assert!(
        stdout.contains("· first tool ")
            && stdout.contains("(Ich führe einen Befehl aus) · text first"),
        "{stdout}"
    );
    // the fake reports the tool before the weather text
    assert!(stdout.contains("FAIL  T9#2"), "{stdout}");
    assert!(
        stdout.contains("first tool (\"Ich schaue auf die Uhr\" after "),
        "{stdout}"
    );
    assert!(stdout.contains("came before the first text"), "{stdout}");
    let log = std::fs::read_to_string(env.data.join("archentic/checks.jsonl")).unwrap();
    let recs: Vec<serde_json::Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(recs[0]["first_tool"], "Ich führe einen Befehl aus");
    assert!(recs[0]["local_first_tool_ms"].is_u64());
    assert!(recs[0].get("tool_before_text").is_none());
    assert_eq!(recs[1]["tool_before_text"], true);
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

#[tokio::test]
async fn talk_sends_hello_and_talk_and_exits_quickly() {
    let env = setup();
    for (arg, action) in [("start", TalkAction::Start), ("stop", TalkAction::Stop)] {
        let before = env.seen.lock().unwrap().len();
        let started = std::time::Instant::now();
        let out = archyctl(&env, &["talk", arg]).await;
        let took = started.elapsed();
        assert!(out.status.success(), "stderr={}", text(&out.stderr));
        assert!(out.stdout.is_empty() && out.stderr.is_empty());
        // generous: debug build, process start, busy test machine (release target is < 30 ms)
        assert!(took < Duration::from_secs(2), "took {took:?}");
        let seen = env.seen.lock().unwrap()[before..].to_vec();
        assert!(
            matches!(&seen[..], [Event::Hello { name, .. }, Event::Talk { action: a }] if name == "archyctl" && *a == action),
            "{seen:?}"
        );
    }
}

#[tokio::test]
async fn talk_without_core_fails_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .arg("--socket")
        .arg(tmp.path().join("missing.sock"))
        .args(["talk", "start"])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("cannot connect to the core"));
}

fn records(env: &Env) -> Vec<serde_json::Value> {
    std::fs::read_to_string(env.data.join("archentic/checks.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn check_audio_passes_and_records_voice_timings() {
    let env = setup();
    let dir = repo_checks();
    let out = archyctl(
        &env,
        &[
            "check",
            "--live",
            "E1",
            "--audio",
            "--play",
            "--dir",
            dir.to_str().unwrap(),
        ],
    )
    .await;
    let stdout = text(&out.stdout);
    assert!(
        out.status.success(),
        "stdout={stdout} stderr={}",
        text(&out.stderr)
    );
    assert_eq!(stdout.matches("PASS").count(), 2, "{stdout}");
    assert!(stdout.contains("2 passed, 0 failed"), "{stdout}");
    assert!(
        stdout.contains("heard \"Wie spät ist es in New York\" · from release: text 0.25 s · word 1.30 s · sound 1.80 s"),
        "{stdout}"
    );
    assert!(!stdout.contains("NICHT MEINS"), "{stdout}");
    assert!(!stdout.contains("99.99"), "foreign timed: {stdout}");

    let seen = env.seen.lock().unwrap().clone();
    let files: Vec<(String, bool, Option<String>)> = seen
        .iter()
        .filter_map(|e| match e {
            Event::ListenFile {
                path,
                play,
                client_ref,
            } => Some((path.clone(), *play, client_ref.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(files.len(), 2, "{seen:?}");
    for (i, (path, play, client_ref)) in files.iter().enumerate() {
        assert!(Path::new(path).is_absolute(), "{path}");
        assert!(
            path.ends_with(&format!("checks/audio/E1-{}.wav", i + 1)),
            "{path}"
        );
        assert!(Path::new(path).is_file(), "{path}");
        assert!(*play);
        assert!(client_ref.as_deref().unwrap().starts_with("archyctl-"));
    }
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, Event::Ask { .. } | Event::Cancel { .. })),
        "{seen:?}"
    );

    let recs = records(&env);
    assert_eq!(recs.len(), 2);
    for r in &recs {
        assert_eq!(r["pass"], true, "{r}");
        assert_eq!(r["voice"]["to_first_text_ms"], 1300);
        assert_eq!(r["voice"]["to_first_sound_ms"], 1800);
        assert!(r["audio"].as_str().unwrap().ends_with(".wav"));
        assert!(r["similarity"].as_f64().unwrap() > 0.95, "{r}");
    }
    assert_eq!(recs[0]["understood"], "Wie spät ist es in New York");
    assert_eq!(recs[1]["text"], "Wie wird das Wetter morgen?");
}

#[tokio::test]
async fn check_audio_failures() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("X1.toml"),
        r#"
id = "X1"
title = "spoken, fails on purpose"
max_release_to_first_sound_ms = 1500
[[ask]]
text = "Wie spät ist es in New York?"
[[ask]]
text = "Wie wird das Wetter morgen?"
[[ask]]
text = "Hallo?"
"#,
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("audio")).unwrap();
    for n in 1..=3 {
        std::fs::write(dir.path().join(format!("audio/X1-{n}.wav")), b"RIFF").unwrap();
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_archyctl"));
    cmd.arg("--socket")
        .arg(&env.socket)
        .args(["check", "--live", "--all", "--audio", "--dir"])
        .arg(dir.path())
        .env("XDG_DATA_HOME", &env.data)
        .env("ARCHYCTL_TIMED_GRACE_MS", "300")
        .env_remove("ARCHENTIC_DATA_DIR")
        .env_remove("ARCHENTIC_CORE");
    let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .unwrap()
        .unwrap();
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert_eq!(stdout.matches("FAIL").count(), 3, "{stdout}");
    assert!(
        stdout.contains("understood \"Ganz was anderes, wirklich\", similarity"),
        "{stdout}"
    );
    assert!(
        stdout.contains("first sound 1800 ms after release > max_release_to_first_sound_ms 1500"),
        "{stdout}"
    );
    assert!(
        stdout.contains("no timed event (max_release_to_first_sound_ms set)"),
        "{stdout}"
    );
    assert!(stdout.contains("audio: Nichts verstanden"), "{stdout}");
    let recs = records(&env);
    assert_eq!(recs.len(), 3);
    assert!(recs[1]["voice"].is_null(), "{}", recs[1]);
    assert_eq!(recs[1]["understood"], "Wie wird das Wetter morgen?");
    // the error not meant for us was ignored, nothing was cancelled
    let seen = env.seen.lock().unwrap().clone();
    assert!(
        !seen.iter().any(|e| matches!(e, Event::Cancel { .. })),
        "{seen:?}"
    );
}

#[tokio::test]
async fn check_audio_needs_files_and_the_audio_service() {
    let env = setup();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Y1.toml"),
        "id = 'Y1'\ntitle = 't'\n[[ask]]\ntext = 'Hallo'\n",
    )
    .unwrap();
    let out = archyctl(
        &env,
        &[
            "check",
            "--live",
            "Y1",
            "--audio",
            "--dir",
            dir.path().to_str().unwrap(),
        ],
    )
    .await;
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("audio/Y1-1.wav"), "{stderr}");
    assert!(stderr.contains("scripts/make-check-audio.sh"), "{stderr}");
    assert!(
        env.seen.lock().unwrap().is_empty(),
        "no connection before the files are there"
    );

    let out = archyctl(
        &env,
        &[
            "check",
            "--live",
            "Y1",
            "--play",
            "--dir",
            dir.path().to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(out.status.code(), Some(2), "--play needs --audio");

    // files there, but no audio client at the core
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("core.sock");
    let seen = start_fake_core_with(&socket, false);
    let out = Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .arg("--socket")
        .arg(&socket)
        .args(["check", "--live", "E1", "--audio", "--dir"])
        .arg(repo_checks())
        .env("XDG_DATA_HOME", tmp.path())
        .env_remove("ARCHENTIC_DATA_DIR")
        .output()
        .await
        .unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("audio service is not connected"),
        "{stderr}"
    );
    assert!(stderr.contains("clients: archyctl, shell"), "{stderr}");
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::ListenFile { .. }))
    );
}

#[tokio::test]
async fn timings_table_and_json() {
    let tmp = tempfile::tempdir().unwrap();
    let line = |id: &str, text: &str, sound: Option<u64>| {
        serde_json::json!({
            "ts_ms": 1_796_070_559_000u64,
            "turn_id": id,
            "text": text,
            "timings": {
                "stt_ms": 200, "to_text_ms": 260, "to_first_text_ms": 1400,
                "to_first_sound_ms": sound, "tts_first_chunk_ms": 350
            }
        })
        .to_string()
    };
    let content = [
        line("t1", "Erste Frage", Some(1000)),
        line("t2", "Zweite Frage", Some(3000)),
        "kaputt".into(),
        line("t3", "Dritte Frage", None),
    ]
    .join("\n");
    std::fs::write(tmp.path().join("timings.jsonl"), content).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_archyctl"));
        cmd.args(args)
            .env("ARCHENTIC_DATA_DIR", tmp.path())
            .env("TZ", "Europe/Berlin");
        cmd
    };

    let out = run(&["timings", "-n", "2"]).output().await.unwrap();
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!stdout.contains("Erste"), "{stdout}");
    assert!(
        stdout.contains("Zweite Frage") && stdout.contains("Dritte Frage"),
        "{stdout}"
    );
    let median = stdout.lines().find(|l| l.starts_with("median")).unwrap();
    assert!(
        median.contains("0.26    1.40    3.00    0.20    0.35"),
        "{stdout}"
    );
    assert!(
        text(&out.stderr).contains("1 unreadable line"),
        "{}",
        text(&out.stderr)
    );

    let out = run(&["timings", "--json", "-n", "0"])
        .output()
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["turns"].as_array().unwrap().len(), 3);
    assert_eq!(v["stats"]["to_first_sound_ms"]["median"], 2000);
    assert_eq!(v["stats"]["to_first_sound_ms"]["max"], 3000);
    assert_eq!(v["stats"]["to_first_sound_ms"]["count"], 2);
    assert_eq!(v["skipped"], 1);

    let empty = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .args(["timings"])
        .env("ARCHENTIC_DATA_DIR", empty.path())
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("no voice timings yet"));
}

#[tokio::test]
async fn confirm_answers_the_only_open_confirmation() {
    let env = setup();
    let out = archyctl(&env, &["confirm", "yes"]).await;
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}{}", text(&out.stderr));
    assert_eq!(stdout.trim(), "Darf ich pushen? — erlaubt");
    assert!(env.seen.lock().unwrap().contains(&Event::ConfirmAnswer {
        confirm_id: "cf-0001".into(),
        allow: true,
    }));

    // by id prefix, German word
    let out = archyctl(&env, &["confirm", "nein", "cf-00"]).await;
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout).trim(), "Darf ich pushen? — nicht erlaubt");

    // an id the core does not settle
    let out = archyctl(&env, &["confirm", "no", "unknown-id"]).await;
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("did not settle"),
        "{}",
        text(&out.stderr)
    );
}

#[tokio::test]
async fn ask_shows_confirmation_without_terminal() {
    let env = setup();
    let out = archyctl(&env, &["ask", "bitte", "pushen", "ohne", "Antwort"]).await;
    let stderr = text(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("Agent Archy fragt: Darf ich nach GitHub pushen?"),
        "{stderr}"
    );
    assert!(stderr.contains("git push origin main"), "{stderr}");
    assert!(
        stderr.contains("archyctl confirm yes|no cf-turn-"),
        "{stderr}"
    );
    assert!(
        stderr.contains("→ nicht erlaubt (keine Antwort)"),
        "{stderr}"
    );
    assert_eq!(text(&out.stdout).trim(), "Ich habe nicht gepusht.");
    // not answered by archyctl itself
    assert!(
        !env.seen
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::ConfirmAnswer { .. }))
    );
}

/// `ask` in a terminal asks j/n. Runs archyctl under `script` (util-linux) to get a pty.
#[tokio::test]
async fn ask_asks_in_the_terminal() {
    if std::process::Command::new("script")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("`script` not installed, skipping");
        return;
    }
    let env = setup();
    let cmdline = format!(
        "{} --socket {} ask bitte pushen",
        env!("CARGO_BIN_EXE_archyctl"),
        env.socket.display()
    );
    let mut child = Command::new("script")
        .args(["-q", "-e", "-c", &cmdline, "/dev/null"])
        .env("XDG_DATA_HOME", &env.data)
        .env_remove("ARCHENTIC_CORE")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // wait until the question is out, then: one invalid answer, then yes
    let asked = async {
        loop {
            let asked = env
                .seen
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, Event::Ask { .. }));
            if asked {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), asked)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    stdin.write_all(b"vielleicht\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    stdin.write_all(b"j\n").await.unwrap();
    let out = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("archyctl finished")
        .unwrap();
    let all = text(&out.stdout);
    assert!(out.status.success(), "{all}");
    assert!(
        all.contains("Agent Archy fragt: Darf ich nach GitHub pushen?"),
        "{all}"
    );
    assert_eq!(all.matches("Ja oder nein? [j/n]").count(), 2, "{all}");
    assert!(all.contains("Gepusht."), "{all}");
    assert!(all.contains("→ erlaubt"), "{all}");
    let answers: Vec<Event> = env
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, Event::ConfirmAnswer { .. }))
        .cloned()
        .collect();
    assert_eq!(answers.len(), 1);
    assert!(
        matches!(&answers[0], Event::ConfirmAnswer { confirm_id, allow: true } if confirm_id.starts_with("cf-turn-"))
    );
}
