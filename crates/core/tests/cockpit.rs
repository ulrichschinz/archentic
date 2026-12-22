//! The person's cockpit end to end (step 8, 8a and 8b): a core with `cockpit_dir` on a copy of
//! the test brain (checks/fixtures/brain, made-up data) offers the `brain_*` tools, keeps to the
//! data classes per lane, writes by the cockpit's conventions, puts the memory into
//! `memory/archy/` and `USER.md` into the conversation's context.

use std::{net::SocketAddr, path::Path, time::Duration};

use archentic_core::{Config, Server};
use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event, Role, Source, ThinkContext};
use rmcp::{
    RoleClient, ServiceExt, model::CallToolRequestParams, service::RunningService,
    transport::StreamableHttpClientTransport,
};
use serde_json::json;
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Client = RunningService<RoleClient, ()>;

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

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap().flatten() {
        let to = dst.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &to);
        } else {
            std::fs::copy(e.path(), &to).unwrap();
        }
    }
}

async fn client(addr: SocketAddr, lane: &str) -> Client {
    ().serve(StreamableHttpClientTransport::from_uri(format!(
        "http://{addr}/mcp?lane={lane}"
    )))
    .await
    .unwrap()
}

/// (is_error, text)
async fn call(c: &Client, name: &'static str, args: serde_json::Value) -> (bool, String) {
    let args = args.as_object().cloned().unwrap_or_default();
    let r = c
        .call_tool(CallToolRequestParams::new(name).with_arguments(args))
        .await
        .unwrap();
    let text = r
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("");
    (r.is_error == Some(true), text)
}

#[tokio::test]
async fn cockpit_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let cockpit = dir.path().join("cockpit");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/fixtures/brain"),
        &cockpit,
    );
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = dir.path().join("data");
    config.cache_dir = dir.path().join("cache");
    config.config_dir = dir.path().join("config");
    config.snapshots = false;
    config.modules_dir = None;
    config.cockpit_dir = Some(cockpit.clone());
    std::fs::create_dir_all(&config.config_dir).unwrap();
    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));
    let mut thinker = hello(addr, Role::Thinker, "fake-thinker").await;
    let mut surface = hello(addr, Role::Surface, "fake-surface").await;

    let main = client(addr, "main").await;
    let names: Vec<String> = main
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    for t in [
        "brain_read",
        "brain_search",
        "brain_list",
        "brain_status",
        "brain_journal_append",
        "brain_note",
        "brain_inbox",
        "brain_file",
        "brain_user_rule",
    ] {
        assert!(names.contains(&t.to_string()), "{t} in {names:?}");
    }

    // 8a: reading, in the conversation everything
    let (err, s) = call(&main, "brain_status", json!({})).await;
    assert!(!err, "{s}");
    assert!(
        s.contains("## Fokus") && s.contains("Café Lindenblatt"),
        "{s}"
    );
    let (err, s) = call(&main, "brain_read", json!({"path": "USER.md"})).await;
    assert!(!err && s.contains("Max Beispiel"), "{s}");
    let (err, s) = call(&main, "brain_search", json!({"query": "Formatkreissäge"})).await;
    assert!(!err && s.contains("decisions/2026-11-20"), "{s}");
    let (_, s) = call(
        &main,
        "brain_list",
        json!({"type": "decision", "status": "proposed"}),
    )
    .await;
    assert!(s.contains("Preise für 2027"), "{s}");
    let (err, s) = call(&main, "brain_read", json!({"path": "../data/x"})).await;
    assert!(err, "{s}");

    // a background run: no pii, and no rules in USER.md
    let bg = client(addr, "background").await;
    let (err, s) = call(&bg, "brain_read", json!({"path": "USER.md"})).await;
    assert!(err && s.contains("data_class pii"), "{s}");
    let (_, s) = call(&bg, "brain_search", json!({"query": "Tee"})).await;
    assert!(!s.contains("erika-mustermann"), "{s}");
    let (err, s) = call(
        &bg,
        "brain_user_rule",
        json!({"rule": "x", "occasion": "y"}),
    )
    .await;
    assert!(err, "{s}");

    // a picture in the inbox: shown in the conversation and in the background, not in the dream
    let inbox = cockpit.join("inbox");
    image::RgbImage::from_pixel(40, 30, image::Rgb([200, 120, 40]))
        .save(inbox.join("foto.png"))
        .unwrap();
    std::fs::write(
        inbox.join("foto.md"),
        "Ein Regal für die Küche: foto.png, falsch.png.",
    )
    .unwrap();
    std::fs::write(inbox.join("falsch.png"), "nur Text").unwrap();
    for (c, shown) in [
        (&main, true),
        (&bg, true),
        (&client(addr, "dream").await, false),
    ] {
        let args = json!({"path": "inbox/foto.png"});
        let r = c
            .call_tool(
                CallToolRequestParams::new("brain_read")
                    .with_arguments(args.as_object().cloned().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(r.is_error == Some(true), !shown, "{r:?}");
        let pictures: Vec<_> = r.content.iter().filter_map(|c| c.as_image()).collect();
        assert_eq!(pictures.len(), usize::from(shown));
        assert!(pictures.iter().all(|p| p.mime_type == "image/jpeg"));
    }
    let (err, s) = call(&bg, "brain_read", json!({"path": "inbox/falsch.png"})).await;
    assert!(err && s.contains("no picture"), "{s}");

    // 8b: writing by the conventions
    let (err, s) = call(
        &main,
        "brain_journal_append",
        json!({"topic": "Regal", "text": "- Max will ein Küchenregal."}),
    )
    .await;
    assert!(!err, "{s}");
    assert!(s.contains("(Archy)"), "{s}");
    let (err, s) = call(
        &main,
        "memory_add",
        json!({"fact": "Heißt Max.", "topic": "person"}),
    )
    .await;
    assert!(!err, "{s}");
    let mem = std::fs::read_to_string(cockpit.join("memory/archy/person.md")).unwrap();
    assert!(mem.starts_with("---\ntype: note\n"), "{mem}");
    assert!(
        mem.contains("data_class: pii") && mem.contains("- Heißt Max."),
        "{mem}"
    );
    assert!(!config.data_dir.join("memory").exists());
    // the background's memory_list leaves the person's own data out
    let (_, s) = call(&bg, "memory_list", json!({})).await;
    assert!(!s.contains("Heißt Max"), "{s}");

    // USER.md and the memory in the context of the conversation
    let ctx = turn(&mut surface, &mut thinker, "Hallo").await;
    assert!(ctx.user.as_deref().unwrap().contains("Arbeitsvorgaben"));
    assert!(ctx.memory.as_deref().unwrap().contains("Heißt Max."));
    let (err, s) = call(
        &main,
        "brain_user_rule",
        json!({"rule": "Holzpreise immer mit Datum nennen.", "occasion": "Gespräch über das Regal"}),
    )
    .await;
    assert!(!err, "{s}");
    let ctx2 = turn(&mut surface, &mut thinker, "Und?").await;
    assert_ne!(ctx2.user_rev, ctx.user_rev, "USER.md changed");
    assert!(ctx2.user.unwrap().contains("Holzpreise immer mit Datum"));

    let _ = main.cancel().await;
    let _ = bg.cancel().await;
    let _ = stop_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;
}
