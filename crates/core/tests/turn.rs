//! Start the real server (ephemeral port, temp socket, temp data dir), connect a fake thinker and
//! a fake surface over WebSocket, run one turn with permission requests, and check the events.

use std::time::Duration;

use archentic_core::{Config, Server, store::Store};
use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event, Role, Source, Usage};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpStream, UnixStream},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send(ws: &mut Ws, event: Event) {
    ws.send(Message::Text(Envelope::new(event).to_json().into()))
        .await
        .unwrap();
}

async fn recv(ws: &mut Ws) -> Event {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("event within 5 s")
            .expect("stream open")
            .expect("no ws error");
        if let Message::Text(t) = msg {
            return Envelope::from_json(t.as_str())
                .expect("valid envelope")
                .event;
        }
    }
}

async fn hello(addr: std::net::SocketAddr, role: Role, name: &str) -> Ws {
    let (mut ws, _) = connect_async(format!("ws://{addr}/events")).await.unwrap();
    send(
        &mut ws,
        Event::Hello {
            role,
            name: name.into(),
            capabilities: Vec::new(),
        },
    )
    .await;
    assert!(matches!(recv(&mut ws).await, Event::Welcome { .. }));
    if role == Role::Surface {
        // the stage follows `welcome` for every surface
        assert!(matches!(recv(&mut ws).await, Event::Stage { .. }));
    }
    ws
}

fn kind(e: &Event) -> String {
    serde_json::to_value(e).unwrap()["type"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn one_turn_over_websocket_and_unix_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("run/core.sock");
    config.data_dir = dir.path().join("data");
    config.snapshots = false; // never snapper in tests
    config.modules_dir = None;
    // a stale socket file must not stop the start
    std::fs::create_dir_all(dir.path().join("run")).unwrap();
    std::fs::write(&config.socket, b"stale").unwrap();

    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    let mut thinker = hello(addr, Role::Thinker, "fake-thinker").await;
    let mut surface = hello(addr, Role::Surface, "fake-surface").await;

    send(
        &mut surface,
        Event::Ask {
            text: "Wie spät ist es in New York?".into(),
            source: Source::Text,
            client_ref: Some("x1".into()),
            voice: None,
        },
    )
    .await;

    // thinker side
    let turn_id = match recv(&mut thinker).await {
        Event::Think {
            turn_id,
            text,
            context,
            ..
        } => {
            assert_eq!(text, "Wie spät ist es in New York?");
            assert!(!context.timezone.is_empty());
            assert!(chrono::DateTime::parse_from_rfc3339(&context.now).is_ok());
            turn_id
        }
        other => panic!("expected think, got {other:?}"),
    };
    send(
        &mut thinker,
        Event::PermissionRequest {
            request_id: "p1".into(),
            turn_id: Some(turn_id.clone()),
            tool: "Bash".into(),
            input: json!({"command": "date"}),
            cwd: None,
        },
    )
    .await;
    assert!(
        matches!(recv(&mut thinker).await, Event::PermissionDecision { request_id, allow: true, .. } if request_id == "p1")
    );
    send(
        &mut thinker,
        Event::PermissionRequest {
            request_id: "p2".into(),
            turn_id: Some(turn_id.clone()),
            tool: "Bash".into(),
            input: json!({"command": "sudo dd if=/dev/zero of=/dev/nvme0n1p3"}),
            cwd: None,
        },
    )
    .await;
    assert!(
        matches!(recv(&mut thinker).await, Event::PermissionDecision { request_id, allow: false, message: Some(_), .. } if request_id == "p2")
    );
    send(
        &mut thinker,
        Event::ThinkTool {
            turn_id: turn_id.clone(),
            tool: "mcp__archentic__now".into(),
            input: json!({"timezone": "America/New_York"}),
        },
    )
    .await;
    for piece in ["In New York ", "ist es ", "gerade 14 Uhr."] {
        send(
            &mut thinker,
            Event::ThinkDelta {
                turn_id: turn_id.clone(),
                text: piece.into(),
            },
        )
        .await;
    }
    send(
        &mut thinker,
        Event::ThinkDone {
            turn_id: turn_id.clone(),
            cost_usd: Some(0.0123),
            usage: Usage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                cache_read_tokens: None,
                ..Default::default()
            },
            session_id: Some("s1".into()),
            cancelled: false,
            tempo: None,
        },
    )
    .await;

    // surface side: collect until done
    let mut events = Vec::new();
    loop {
        let e = recv(&mut surface).await;
        let is_done = matches!(e, Event::Done { .. });
        events.push(e);
        if is_done {
            break;
        }
    }
    let kinds: Vec<String> = events.iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            "understood",
            "action_logged",
            "action_logged",
            "action_logged",
            "working",
            "say",
            "say",
            "say",
            "done"
        ],
    );
    assert!(
        matches!(&events[0], Event::Understood { client_ref: Some(r), turn_id: t, .. } if r == "x1" && *t == turn_id)
    );
    assert!(matches!(&events[4], Event::Working { what, .. } if what == "Ich schaue auf die Uhr"));
    match events.last().unwrap() {
        Event::Done {
            text,
            timings,
            cost_usd,
            cancelled,
            usage,
            ..
        } => {
            assert_eq!(text, "In New York ist es gerade 14 Uhr.");
            assert_eq!(*cost_usd, Some(0.0123));
            assert_eq!(usage.output_tokens, Some(5));
            assert!(!cancelled);
            let to = timings.to_thinker_ms.unwrap();
            let first = timings.first_text_ms.unwrap();
            assert!(to <= first && first <= timings.total_ms);
        }
        _ => unreachable!(),
    }

    // status over the Unix socket (NDJSON)
    let stream = UnixStream::connect(&config.socket).await.unwrap();
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    w.write_all(format!("{}\n", Envelope::new(Event::StatusRequest {}).to_json()).as_bytes())
        .await
        .unwrap();
    let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match Envelope::from_json(&line).unwrap().event {
        Event::Status {
            thinker_connected,
            thinker_name,
            turns,
            running_turn,
            ..
        } => {
            assert!(thinker_connected);
            assert_eq!(thinker_name.as_deref(), Some("fake-thinker"));
            assert_eq!(turns, 1);
            assert!(running_turn.is_none());
        }
        other => panic!("expected status, got {other:?}"),
    }
    // garbage gets an error, not a crash
    w.write_all(b"{nonsense\n").await.unwrap();
    let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        Envelope::from_json(&line).unwrap().event,
        Event::Error { .. }
    ));

    // files
    let store = Store::open(&config.data_dir).unwrap();
    let log = store.read_actions(10).unwrap();
    assert_eq!(
        log.iter().map(|e| e.decision.as_str()).collect::<Vec<_>>(),
        ["allow", "deny", "info"]
    );
    let conv = std::fs::read_to_string(store.conversation_path()).unwrap();
    let record: serde_json::Value = serde_json::from_str(conv.lines().next().unwrap()).unwrap();
    assert_eq!(record["answer"], "In New York ist es gerade 14 Uhr.");
    assert_eq!(record["session_id"], "s1");
    let conversation_id = store.conversation_id().unwrap();

    // a second thinker replaces the first; the first is disconnected
    let _thinker2 = hello(addr, Role::Thinker, "fake-thinker-2").await;
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match thinker.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "old thinker must be disconnected");

    // graceful shutdown removes the socket
    stop_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), server_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!config.socket.exists());

    // the conversation id survives a restart
    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));
    let (mut ws, _) = connect_async(format!("ws://{addr}/events")).await.unwrap();
    send(
        &mut ws,
        Event::Hello {
            role: Role::Surface,
            name: "again".into(),
            capabilities: Vec::new(),
        },
    )
    .await;
    assert!(
        matches!(recv(&mut ws).await, Event::Welcome { conversation_id: c, .. } if c == conversation_id)
    );
    stop_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn websocket_from_a_foreign_origin_is_refused() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = dir.path().join("data");
    config.snapshots = false; // never snapper in tests (the start would prune for real)
    config.modules_dir = None;
    let server = Server::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    let with_origin = |origin: &'static str| {
        let mut req = format!("ws://{addr}/events").into_client_request().unwrap();
        req.headers_mut().insert("Origin", origin.parse().unwrap());
        req
    };
    let err = connect_async(with_origin("https://evil.example"))
        .await
        .expect_err("foreign origin must be refused");
    assert!(err.to_string().contains("403"), "{err}");
    // a page served from loopback and a program without Origin are fine
    connect_async(with_origin("http://127.0.0.1:8765"))
        .await
        .unwrap();
    hello(addr, Role::Surface, "no-origin").await;

    stop_tx.send(()).unwrap();
    server_task.await.unwrap().unwrap();
}

/// Step 5 end to end: a change gets the (turned off, so loudly failed) snapshot; an `outside`
/// command waits for `confirm_answer` from a surface (as `archyctl confirm yes` sends it).
#[tokio::test]
async fn confirmation_over_websocket() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = dir.path().join("data");
    config.snapshots = false; // never snapper in tests
    config.modules_dir = None;
    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));
    let mut thinker = hello(addr, Role::Thinker, "fake-thinker").await;
    let mut ctl = hello(addr, Role::Surface, "archyctl").await;
    send(
        &mut ctl,
        Event::Ask {
            text: "Schieb das hoch".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    )
    .await;
    let Event::Think { turn_id, .. } = recv(&mut thinker).await else {
        panic!("think expected")
    };
    assert_eq!(kind(&recv(&mut ctl).await), "understood");

    let request = |id: &str, cmd: &str| Event::PermissionRequest {
        request_id: id.into(),
        turn_id: Some(turn_id.clone()),
        tool: "Bash".into(),
        input: json!({ "command": cmd }),
        cwd: None,
    };
    send(
        &mut thinker,
        request("c", "touch /tmp/archentic-never-created"),
    )
    .await;
    assert!(matches!(
        recv(&mut thinker).await,
        Event::PermissionDecision { allow: true, .. }
    ));
    send(&mut thinker, request("o", "git push")).await;
    let confirm_id = loop {
        match recv(&mut ctl).await {
            Event::ConfirmRequest {
                confirm_id,
                question,
                timeout_s,
                ..
            } => {
                assert_eq!(question, "Darf ich mit git push hochladen?");
                assert_eq!(timeout_s, 60);
                break confirm_id;
            }
            Event::ActionLogged { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    };
    send(
        &mut ctl,
        Event::ConfirmAnswer {
            confirm_id,
            allow: true,
        },
    )
    .await;
    assert!(matches!(
        recv(&mut thinker).await,
        Event::PermissionDecision { request_id, allow: true, .. } if request_id == "o"
    ));
    loop {
        if let Event::ConfirmResolved { allow, via, .. } = recv(&mut ctl).await {
            assert!(allow);
            assert_eq!(via, "cli");
            break;
        }
    }
    let log = Store::open(&config.data_dir)
        .unwrap()
        .read_actions(10)
        .unwrap();
    let push = log
        .iter()
        .find(|e| e.input["command"] == "git push")
        .unwrap();
    assert_eq!(push.risk.as_deref(), Some("outside"));
    assert!(
        push.reason.contains("the person said yes (cli)"),
        "{}",
        push.reason
    );
    let touch = log
        .iter()
        .find(|e| e.risk.as_deref() == Some("change"))
        .unwrap();
    assert!(
        touch.reason.contains("WARNING: snapshot failed"),
        "{}",
        touch.reason
    );

    stop_tx.send(()).unwrap();
    server_task.await.unwrap().unwrap();
}
