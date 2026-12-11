//! Memory and personas end to end (step 7): the thinker's MCP tools write the memory files and
//! switch personas, the surfaces get `status` with the new persona, voice and speed land in
//! `audio.toml`, and every `think` carries memory and persona with their revisions.

use std::{net::SocketAddr, time::Duration};

use archentic_core::{Config, Server};
use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event, Role, Source, ThinkContext};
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

fn text(r: &rmcp::model::CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("")
}

/// Ask as a surface, take the `think` at the thinker, finish the turn. Returns the context.
async fn turn(surface: &mut Ws, thinker: &mut Ws, question: &str) -> ThinkContext {
    send(
        surface,
        Event::Ask {
            text: question.into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    )
    .await;
    loop {
        if let Event::Think {
            turn_id, context, ..
        } = recv(thinker).await
        {
            send(
                thinker,
                Event::ThinkDone {
                    turn_id,
                    cost_usd: None,
                    usage: Default::default(),
                    session_id: None,
                    cancelled: false,
                    tempo: None,
                },
            )
            .await;
            return context;
        }
    }
}

/// The next `status` at a surface (other events are skipped).
async fn next_status(ws: &mut Ws) -> Option<protocol::ActivePersona> {
    loop {
        if let Event::Status { persona, .. } = recv(ws).await {
            return persona;
        }
    }
}

#[tokio::test]
async fn memory_and_personas_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = dir.path().join("data");
    config.cache_dir = dir.path().join("cache");
    config.config_dir = dir.path().join("config");
    config.snapshots = false; // never snapper in tests
    config.modules_dir = None;
    std::fs::create_dir_all(&config.config_dir).unwrap();
    std::fs::write(
        config.config_dir.join("audio.toml"),
        "# mine\nvoice = \"vivian\"\n",
    )
    .unwrap();
    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    let mut thinker = hello(addr, Role::Thinker, "fake-thinker").await;
    let mut surface = hello(addr, Role::Surface, "fake-surface").await;
    send(&mut surface, Event::StatusRequest {}).await;
    let p = next_status(&mut surface).await.unwrap();
    assert_eq!((p.id.as_str(), p.name.as_str()), ("archy", "Agent Archy"));

    let first = turn(&mut surface, &mut thinker, "Hallo").await;
    assert!(first.memory.is_none(), "nothing remembered yet");
    assert_eq!(first.persona.as_ref().unwrap().id, "archy");

    let client = ()
        .serve(StreamableHttpClientTransport::from_uri(format!(
            "http://{addr}/mcp"
        )))
        .await
        .unwrap();
    let names: Vec<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    for t in [
        "memory_list",
        "memory_add",
        "memory_forget",
        "memory_update",
        "personas_list",
        "persona_switch",
        "persona_create",
        "persona_update",
    ] {
        assert!(names.contains(&t.to_string()), "{t} in {names:?}");
    }
    // step 8: without a cockpit no brain tools
    assert!(!names.iter().any(|n| n.starts_with("brain_")), "{names:?}");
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

    // remember, refuse a secret, list
    let r = call(
        "memory_add",
        json!({"fact": "Trinkt Kaffee am liebsten schwarz.", "topic": "preferences"}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).contains("m1"), "{}", text(&r));
    let file = std::fs::read_to_string(config.data_dir.join("memory/preferences.md")).unwrap();
    assert!(file.contains("- Trinkt Kaffee am liebsten schwarz. <!-- id=m1 since="));
    let r = call(
        "memory_add",
        json!({"fact": "Das WLAN-Passwort ist Sonne123", "topic": "places"}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("not remembered"), "{}", text(&r));
    let r = call("memory_list", json!({})).await;
    assert!(text(&r).contains("Kaffee"), "{}", text(&r));

    let second = turn(&mut surface, &mut thinker, "Was weißt du über mich?").await;
    let memory = second.memory.unwrap();
    assert!(
        memory.contains("## Vorlieben\n- Trinkt Kaffee am liebsten schwarz. (m1)"),
        "{memory}"
    );
    assert_ne!(second.memory_rev, first.memory_rev);
    assert_eq!(second.persona_rev, first.persona_rev, "persona unchanged");

    // switch the persona: status at the surface, voice and speed in audio.toml
    let r = call("persona_switch", json!({"name": "Greta"})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).contains("Persona: Du bist Greta"), "{}", text(&r));
    let p = next_status(&mut surface).await.unwrap();
    assert_eq!(p.id, "greta");
    let audio = std::fs::read_to_string(config.config_dir.join("audio.toml")).unwrap();
    assert!(
        audio.contains("voice = \"sohee\"") && audio.contains("# mine"),
        "{audio}"
    );
    assert_eq!(
        std::fs::read_to_string(config.config_dir.join("persona.toml")).unwrap(),
        "active = \"greta\"\n"
    );
    let r = call("personas_list", json!({})).await;
    assert!(
        text(&r).contains("- Greta (id greta) [aktiv]"),
        "{}",
        text(&r)
    );

    let third = turn(&mut surface, &mut thinker, "Wie heißt du?").await;
    let persona = third.persona.unwrap();
    assert_eq!(persona.name, "Greta");
    assert!(persona.prompt.contains("siezt"));
    assert_ne!(third.persona_rev, second.persona_rev);
    assert_eq!(third.memory_rev, second.memory_rev, "memory unchanged");

    // forget it again
    let r = call("memory_forget", json!({"query": "Kaffee"})).await;
    assert!(
        text(&r).starts_with("Forgotten: Trinkt Kaffee"),
        "{}",
        text(&r)
    );
    let fourth = turn(&mut surface, &mut thinker, "Vergiss das.").await;
    assert!(fourth.memory.is_none());
    assert_ne!(fourth.memory_rev, third.memory_rev);

    // back to Archy from a surface (archyctl persona archy)
    send(
        &mut surface,
        Event::PersonaSwitch {
            persona: "archy".into(),
        },
    )
    .await;
    assert_eq!(next_status(&mut surface).await.unwrap().id, "archy");
    let audio = std::fs::read_to_string(config.config_dir.join("audio.toml")).unwrap();
    assert!(audio.contains("voice = \"serena\""), "{audio}");

    // all of it is in the action log
    let log = std::fs::read_to_string(config.data_dir.join("action-log.jsonl")).unwrap();
    for t in ["memory_add", "memory_forget", "persona_switch"] {
        assert!(log.contains(t), "{t} in the action log");
    }

    client.cancel().await.unwrap();
    let _ = stop_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;
}
