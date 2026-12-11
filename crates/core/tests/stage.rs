//! The stage end to end (step 6): the thinker's MCP tools put cards on the stage, surfaces get
//! `stage` (also right after `welcome`), the files come from `/stage/file/<token>` (thumbnails
//! with `?w=`), a click (`stage_choose`) starts a turn with the stage in its context, a changed
//! document file gets a new `version`, and `/stage/` serves the page.

use std::{net::SocketAddr, time::Duration};

use archentic_core::{Config, Server};
use futures_util::{SinkExt, StreamExt};
use protocol::{Card, CardKind, Envelope, Event, Role, Usage};
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::StreamableHttpClientTransport};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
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
            return Envelope::from_json(t.as_str()).unwrap().event;
        }
    }
}

async fn hello(addr: SocketAddr, role: Role, name: &str) -> (Ws, Option<Vec<Card>>) {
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
    let cards = if role == Role::Surface {
        match recv(&mut ws).await {
            Event::Stage { cards, .. } => Some(cards),
            other => panic!("stage expected after welcome, got {other:?}"),
        }
    } else {
        None
    };
    (ws, cards)
}

/// The next `stage` event.
async fn next_stage(ws: &mut Ws) -> (Vec<Card>, u64) {
    loop {
        if let Event::Stage { cards, seq } = recv(ws).await {
            return (cards, seq);
        }
    }
}

/// A plain HTTP/1.1 GET: status, headers (lower case), body.
async fn get(addr: SocketAddr, path: &str, host: &str) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("end of headers");
    let head = String::from_utf8_lossy(&buf[..split]).to_lowercase();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head, buf[split + 4..].to_vec())
}

fn text(r: &rmcp::model::CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("")
}

#[tokio::test]
async fn stage_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = dir.path().join("data");
    config.cache_dir = dir.path().join("cache");
    config.snapshots = false; // never snapper in tests
    config.modules_dir = None;
    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    // a picture and a letter
    let photo = dir.path().join("foto.png");
    image::RgbImage::from_pixel(1600, 1200, image::Rgb([30, 90, 110]))
        .save(&photo)
        .unwrap();
    let letter = dir.path().join("brief.html");
    std::fs::write(
        &letter,
        "<p>Sehr geehrte Damen und Herren,</p><p>Hochachtungsvoll</p>",
    )
    .unwrap();

    let (mut thinker, _) = hello(addr, Role::Thinker, "fake-thinker").await;
    let (mut surface, cards) = hello(addr, Role::Surface, "fake-surface").await;
    assert_eq!(cards.unwrap(), Vec::new(), "the stage starts empty");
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
    for t in ["stage_show", "stage_update", "stage_clear", "stage_state"] {
        assert!(names.contains(&t.to_string()), "{t} in {names:?}");
    }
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

    // a never-list path is refused, nothing changes
    let secret = call(
        "stage_show",
        json!({"cards": [{"kind": "image", "items": [{"path": "/home/x/archentic/secrets/a.png"}]}]}),
    )
    .await;
    assert_eq!(secret.is_error, Some(true));
    assert!(text(&secret).contains("never-list"), "{}", text(&secret));

    // choice + image
    let r = call(
        "stage_show",
        json!({"cards": [
            {"kind": "choice", "title": "Züge nach München",
             "items": [{"label": "ICE 512", "detail": "6:13"}, {"label": "RE 4010", "detail": "6:40"}]},
            {"kind": "image", "items": [{"path": photo.to_string_lossy(), "label": "Foto"}]}
        ]}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let out: serde_json::Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(out["card_ids"], json!(["c1", "c2"]));
    assert!(
        out["stage"]
            .as_str()
            .unwrap()
            .contains("Auswahl „Züge nach München“")
    );
    let (cards, seq) = next_stage(&mut surface).await;
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].kind, CardKind::Choice);
    let url = cards[1].items[0].url.clone().unwrap();
    assert!(url.starts_with("/stage/file/"), "{url}");

    // a late surface gets the stage right after welcome
    let (_late, late_cards) = hello(addr, Role::Surface, "late").await;
    assert_eq!(late_cards.unwrap(), cards);

    // the file and a thumbnail
    let (status, head, body) = get(addr, &url, "127.0.0.1").await;
    assert_eq!(status, 200);
    assert!(head.contains("content-type: image/png"), "{head}");
    assert_eq!(body, std::fs::read(&photo).unwrap());
    let t0 = std::time::Instant::now();
    let (status, head, body) = get(addr, &format!("{url}?w=320"), "127.0.0.1").await;
    let thumb_ms = t0.elapsed().as_millis();
    assert_eq!(status, 200);
    assert!(head.contains("content-type: image/jpeg"), "{head}");
    let small = image::load_from_memory(&body).unwrap();
    assert_eq!((small.width(), small.height()), (320, 240));
    let t0 = std::time::Instant::now();
    let (_, _, again) = get(addr, &format!("{url}?w=320"), "127.0.0.1").await;
    eprintln!(
        "thumbnail 1600x1200 → 320: first {thumb_ms} ms, cached {} ms",
        t0.elapsed().as_millis()
    );
    assert_eq!(again, body);
    assert_eq!(
        std::fs::read_dir(dir.path().join("cache/thumbs"))
            .unwrap()
            .count(),
        1
    );
    // DNS rebinding: a foreign host name gets nothing; an unknown token neither
    assert_eq!(get(addr, &url, "evil.example:8890").await.0, 403);
    assert_eq!(get(addr, "/stage/file/nope", "127.0.0.1").await.0, 404);

    // the page
    let (status, head, body) = get(addr, "/stage/", "127.0.0.1:8890").await;
    assert_eq!(status, 200);
    assert!(head.contains("text/html"), "{head}");
    assert!(String::from_utf8_lossy(&body).contains("<html"));
    let (status, head, _) = get(addr, "/stage", "127.0.0.1").await;
    assert_eq!(status, 308);
    assert!(head.contains("location: /stage/"), "{head}");
    assert_eq!(get(addr, "/stage/../Cargo.toml", "127.0.0.1").await.0, 404);

    // a click on the second choice: chosen, then a turn with the stage in its context
    send(
        &mut surface,
        Event::StageChoose {
            card_id: "c1".into(),
            index: 1,
        },
    )
    .await;
    let (cards, seq2) = next_stage(&mut surface).await;
    assert!(seq2 > seq);
    assert_eq!(cards[0].chosen, Some(1));
    let (turn_id, context) = match recv(&mut thinker).await {
        Event::Think {
            turn_id,
            text,
            context,
            ..
        } => {
            assert_eq!(text, "Ich nehme Nummer 2: RE 4010");
            (turn_id, context)
        }
        other => panic!("think expected, got {other:?}"),
    };
    let stage = context.stage.expect("stage in the context");
    assert!(stage.contains("(gewählt: 2)"), "{stage}");
    assert!(stage.contains("Bild [c2]: Foto"), "{stage}");
    send(
        &mut thinker,
        Event::ThinkDone {
            turn_id,
            cost_usd: None,
            usage: Usage::default(),
            session_id: None,
            cancelled: false,
            tempo: None,
        },
    )
    .await;

    // paging and a bad choice
    send(
        &mut surface,
        Event::StageChoose {
            card_id: "c2".into(),
            index: 0,
        },
    )
    .await;
    loop {
        match recv(&mut surface).await {
            Event::Error { message, .. } => {
                assert!(message.contains("not a choice"), "{message}");
                break;
            }
            Event::Stage { .. } => panic!("a bad choice must not change the stage"),
            _ => {}
        }
    }

    // a document that changes on disk
    let r = call(
        "stage_show",
        json!({"cards": [{"kind": "document", "title": "Antwort",
                          "items": [{"path": letter.to_string_lossy()}]}]}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let (cards, _) = next_stage(&mut surface).await;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].version, 0);
    let doc_url = cards[0].items[0].url.clone().unwrap();
    let (status, head, _) = get(addr, &doc_url, "127.0.0.1").await;
    assert_eq!(status, 200);
    assert!(head.contains("content-security-policy: sandbox"), "{head}");
    // mtime resolution: make sure the time moves on
    tokio::time::sleep(Duration::from_millis(20)).await;
    std::fs::write(
        &letter,
        "<p>Sehr geehrte Damen und Herren,</p><p>Mit freundlichen Grüßen</p>",
    )
    .unwrap();
    let t0 = std::time::Instant::now();
    let (cards, _) = tokio::time::timeout(Duration::from_secs(3), next_stage(&mut surface))
        .await
        .expect("version bump within 3 s");
    eprintln!("document change seen after {} ms", t0.elapsed().as_millis());
    assert_eq!(cards[0].version, 1);
    assert!(cards[0].items[0].url.as_deref().unwrap().ends_with("?v=1"));
    // the old token of the photo is gone with its card
    assert_eq!(get(addr, &url, "127.0.0.1").await.0, 404);

    // state, then the close button
    let st = call("stage_state", json!({})).await;
    assert!(
        text(&st).contains("Dokument „Antwort“ [c3]"),
        "{}",
        text(&st)
    );
    send(&mut surface, Event::StageDismiss {}).await;
    let (cards, _) = next_stage(&mut surface).await;
    assert!(cards.is_empty());
    let cleared = call("stage_clear", json!({})).await;
    assert!(text(&cleared).contains("already empty"));

    client.cancel().await.unwrap();
    stop_tx.send(()).unwrap();
    server_task.await.unwrap().unwrap();
}
