//! The nightly dream end to end (step 7) with a stub thinker: `dream_start` from a surface, the
//! `think` of the dream lane, `dream_report` over the core's MCP endpoint, `think_done` with the
//! cost, then the person accepts and rejects the proposals in the morning.

use std::{net::SocketAddr, time::Duration};

use archentic_core::{Config, Server, dream};
use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event, Lane, Role, Source, Usage};
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::StreamableHttpClientTransport};
use serde_json::json;
use tokio::net::TcpStream;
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
            return Envelope::from_json(t.as_str()).unwrap().event;
        }
    }
}

async fn hello(addr: SocketAddr, role: Role, name: &str) -> Ws {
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
    ws
}

async fn dream_reply(ws: &mut Ws) -> (bool, Option<String>, String) {
    loop {
        if let Event::DreamReply {
            started,
            turn_id,
            message,
        } = recv(ws).await
        {
            return (started, turn_id, message);
        }
    }
}

fn text(r: &rmcp::model::CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("")
}

#[tokio::test]
async fn dream_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(data.join("memory")).unwrap();
    let now = archentic_core::clock::now_ms();
    // a small day: a double memory entry and a misunderstanding
    let conv = [
        json!({"ts_ms": now - 3_600_000, "turn_id": "t1", "source": "voice",
               "question": "Ich trinke meinen Kaffee schwarz.", "answer": "Hab ich mir gemerkt."}),
        json!({"ts_ms": now - 3_000_000, "turn_id": "t2", "source": "voice",
               "question": "Stell mir einen Wecker für morgen um sieben.",
               "answer": "Erledigt: Mittwoch, 7:00 Uhr."}),
        json!({"ts_ms": now - 2_900_000, "turn_id": "t3", "source": "voice",
               "question": "Nein, ich meinte Donnerstag!", "answer": "Oh, verstanden.",
               "cancelled": false}),
    ];
    std::fs::write(
        data.join("conversation.jsonl"),
        conv.iter()
            .map(|c| c.to_string() + "\n")
            .collect::<String>(),
    )
    .unwrap();
    std::fs::write(
        data.join("memory").join("preferences.md"),
        "- Trinkt Kaffee schwarz <!-- id=m1 since=2026-12-01 source=conversation -->\n\
         - Mag schwarzen Kaffee <!-- id=m2 since=2026-12-02 source=conversation -->\n",
    )
    .unwrap();

    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = data.clone();
    config.cache_dir = dir.path().join("cache");
    config.snapshots = false;
    config.modules_dir = None;
    let server = Server::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    let mut thinker = hello(addr, Role::Thinker, "stub-thinker").await;
    let mut surface = hello(addr, Role::Surface, "archyctl").await;
    let client = ()
        .serve(StreamableHttpClientTransport::from_uri(format!(
            "http://{addr}/mcp"
        )))
        .await
        .unwrap();
    let call = |name: &'static str, args: serde_json::Value| {
        let args = args.as_object().cloned().unwrap_or_default();
        let client = &client;
        async move {
            client
                .call_tool(CallToolRequestParams::new(name).with_arguments(args))
                .await
                .unwrap()
        }
    };

    // the timer: `archyctl dream`
    send(
        &mut surface,
        Event::DreamStart {
            since: None,
            force: false,
        },
    )
    .await;
    let (started, turn_id, message) = dream_reply(&mut surface).await;
    assert!(started, "{message}");
    let turn_id = turn_id.unwrap();
    eprintln!("{message}");

    // the stub thinker gets the dream lane
    let (text_in, lane, budget, source) = loop {
        if let Event::Think {
            turn_id: id,
            text,
            lane,
            budget_usd,
            context,
            ..
        } = recv(&mut thinker).await
        {
            assert_eq!(id, turn_id);
            break (text, lane, budget_usd, context.source);
        }
    };
    assert_eq!(lane, Lane::Dream);
    assert_eq!(budget, Some(1.0));
    assert_eq!(source, Source::Background);
    assert!(text_in.contains("Nein, ich meinte Donnerstag!"));
    assert!(text_in.contains("id=m2"));
    assert!(text_in.chars().count() < dream::MAX_INPUT_CHARS + 4_000);

    // … and reports over MCP
    let r = call(
        "dream_report",
        json!({
            "summary": "Emma hat über Kaffee und einen Wecker gesprochen. Beim Wecker gab es ein Missverständnis.",
            "memory_changes": [{"before": "m1 „Trinkt Kaffee schwarz“ + m2 „Mag schwarzen Kaffee“",
                                "after": "m1 „Trinkt Kaffee schwarz“"}],
            "proposals": [
                {"text": "Bei „morgen“ den Wochentag nennen und bestätigen lassen.", "kind": "lesson",
                 "why": "Der Wecker stand auf Mittwoch statt Donnerstag."},
                {"text": "Wecker selbst stellen können.", "kind": "capability"}
            ]
        }),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).starts_with("Bericht geschrieben: dreams/"));
    // the dream lane cannot decide for the person
    let r = call("dream_accept", json!({"id": "d0-1"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("nur der Mensch"), "{}", text(&r));

    send(
        &mut thinker,
        Event::ThinkDelta {
            turn_id: turn_id.clone(),
            text: "Gedächtnis aufgeräumt, zwei Vorschläge.".into(),
        },
    )
    .await;
    send(
        &mut thinker,
        Event::ThinkDone {
            turn_id: turn_id.clone(),
            cost_usd: Some(0.23),
            usage: Usage::default(),
            session_id: Some("s-dream".into()),
            cancelled: false,
            tempo: None,
        },
    )
    .await;
    // the run is closed when the span counts as dreamt (dream-state.json)
    let t0 = std::time::Instant::now();
    while dream::read_state(&data).last_until_ms.is_none() {
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "dream closed within 3 s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // nothing new since then
    send(
        &mut surface,
        Event::DreamStart {
            since: None,
            force: false,
        },
    )
    .await;
    let (started, _, message) = dream_reply(&mut surface).await;
    assert!(!started);
    assert!(message.starts_with("Seit "), "{message}");

    let state = dream::read_state(&data);
    let report_path = data.join("dreams").join(state.last_report.unwrap());
    let report = std::fs::read_to_string(&report_path).unwrap();
    eprintln!("{report}");
    assert!(report.contains("Kosten: 0.23 $"));
    assert!(report.contains("· 3 Runden"));
    assert!(!data.join("lessons.md").exists(), "no lesson without a yes");

    // the morning: the person hears the proposals and decides
    let r = call("dream_proposals", json!({})).await;
    let list = text(&r);
    let ids: Vec<String> = dream::all_proposals(&data)
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids.len(), 2, "{list}");
    assert!(list.contains(&ids[0]) && list.contains(&ids[1]), "{list}");
    let r = call("dream_accept", json!({"id": ids[0]})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let lessons = std::fs::read_to_string(data.join("lessons.md")).unwrap();
    assert!(
        lessons.contains("Bei „morgen“ den Wochentag nennen"),
        "{lessons}"
    );
    let r = call("dream_reject", json!({"id": ids[1]})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(
        !data.join("requests").exists(),
        "a rejected capability makes no request"
    );
    let r = call("dream_proposals", json!({})).await;
    assert!(text(&r).starts_with("Keine offenen"), "{}", text(&r));
    // the action log has the dream tools
    let log = std::fs::read_to_string(data.join("action-log.jsonl")).unwrap();
    for t in [
        "dream_report",
        "dream_accept",
        "dream_reject",
        "dream_proposals",
    ] {
        assert!(log.contains(&format!("mcp__archentic__{t}")), "{t}");
    }

    client.cancel().await.unwrap();
    stop_tx.send(()).unwrap();
    server_task.await.unwrap().unwrap();
}
