//! A scripted stand-in for the core, to look at the strip without a thinker (step 5: questions,
//! "Was dahinter steckt"). Serves `ws://127.0.0.1:<port>/events` for one shell and prints every
//! event the shell sends.
//!
//! ```sh
//! cargo run -p archentic-shell --example fake_core -- 8991 text-confirm &
//! archentic-shell --core ws://127.0.0.1:8991/events --config /tmp/shell.toml
//! ```
//!
//! Scenarios:
//! - `text-confirm`: a typed turn (not shown) asks „Darf ich …?“; after the answer the core
//!   settles it (`via click`) and the turn ends
//! - `voice-details`: a spoken turn with three logged actions and an answer, no question
//! - `voice-confirm`: a spoken turn that asks, then answers after the click
//! - `stage` (step 6): a spoken turn that puts a choice on the stage, a second card, a stale
//!   `stage`, the empty stage (surface hides) and the stage again; the same port serves a simple
//!   stage page at `/stage/` that reports where its card is (`cards_rect`). Until the protocol has
//!   `stage`, the event is written as raw JSON as the contract defines it.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use protocol::{ActionEntry, AudioPhase, Envelope, Event, Source, Timings, Usage};
use tokio_tungstenite::tungstenite::Message;

fn action(turn: &str, tool: &str, input: serde_json::Value, risk: &str, snaps: &[&str]) -> Event {
    Event::ActionLogged {
        entry: ActionEntry {
            input_rewritten: None,
            ts_ms: 0,
            turn_id: Some(turn.into()),
            kind: "permission".into(),
            tool: tool.into(),
            input,
            decision: "allow".into(),
            reason: String::new(),
            risk: Some(risk.into()),
            snapshots: snaps.iter().map(|s| s.to_string()).collect(),
        },
    }
}

fn done(turn: &str, text: &str) -> Event {
    Event::Done {
        turn_id: turn.into(),
        text: text.into(),
        timings: Timings::default(),
        cost_usd: None,
        usage: Usage::default(),
        cancelled: false,
    }
}

fn voice_start(turn: &str, question: &str) -> Vec<Event> {
    vec![
        Event::Listen { active: true },
        Event::AudioState {
            phase: AudioPhase::Listening,
            detail: None,
            client_ref: None,
        },
        Event::Listen { active: false },
        Event::AudioState {
            phase: AudioPhase::Transcribing,
            detail: None,
            client_ref: None,
        },
        Event::Understood {
            turn_id: turn.into(),
            text: question.into(),
            source: Source::Voice,
            client_ref: None,
        },
        Event::Working {
            turn_id: turn.into(),
            what: "Schaut nach dem Repository …".into(),
        },
    ]
}

fn confirm(turn: &str) -> Event {
    Event::ConfirmRequest {
        confirm_id: format!("cf-{turn}"),
        turn_id: Some(turn.into()),
        question: "Darf ich die Änderungen nach GitHub pushen?".into(),
        detail: Some("git push origin main".into()),
        timeout_s: 60,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(8991);
    let scenario = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| "text-confirm".into());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("bind");
    println!("fake core on ws://127.0.0.1:{port}/events, scenario {scenario}");
    // `GET /stage…` gets the page, everything else is the shell's WebSocket
    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::channel(4);
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let mut head = [0u8; 16];
            let n = sock.peek(&mut head).await.unwrap_or(0);
            if head[..n].starts_with(b"GET /stage") {
                tokio::spawn(serve_page(sock));
            } else if ws_tx.send(sock).await.is_err() {
                return;
            }
        }
    });
    let sock = ws_rx.recv().await.unwrap();
    let ws = tokio_tungstenite::accept_async(sock).await.unwrap();
    let (mut sink, mut stream) = ws.split();
    if scenario == "stage" {
        run_stage(&mut sink, &mut stream).await;
        return;
    }
    let mut send = async |ev: Event| {
        sink.send(Message::Text(Envelope::new(ev).to_json().into()))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
    };
    let hello = stream.next().await.unwrap().unwrap();
    println!("got {}", hello.into_text().unwrap());
    tokio::time::sleep(Duration::from_secs(1)).await;

    let turn = "t-fake-1";
    let wait_for_answer = match scenario.as_str() {
        "text-confirm" => {
            send(Event::Understood {
                turn_id: turn.into(),
                text: "Push bitte meine Änderungen".into(),
                source: Source::Text,
                client_ref: Some("archyctl-x".into()),
            })
            .await;
            send(action(
                turn,
                "Bash",
                serde_json::json!({"command": "git status --short"}),
                "read",
                &[],
            ))
            .await;
            send(action(
                turn,
                "Bash",
                serde_json::json!({"command": "git commit -am 'Notizen'"}),
                "change",
                &["root#41", "home#7"],
            ))
            .await;
            send(confirm(turn)).await;
            true
        }
        "voice-confirm" => {
            for ev in voice_start(turn, "Push bitte meine Änderungen nach GitHub.") {
                send(ev).await;
            }
            send(action(
                turn,
                "Bash",
                serde_json::json!({"command": "git status --short"}),
                "read",
                &[],
            ))
            .await;
            send(Event::Say {
                turn_id: turn.into(),
                text: "Ich schaue nach, was noch offen ist. ".into(),
            })
            .await;
            send(confirm(turn)).await;
            true
        }
        _ => {
            for ev in voice_start(turn, "Räum bitte meinen Download-Ordner auf.") {
                send(ev).await;
            }
            send(action(
                turn,
                "Bash",
                serde_json::json!({"command": "ls -la ~/Downloads"}),
                "read",
                &[],
            ))
            .await;
            send(action(
                turn,
                "Bash",
                serde_json::json!({"command": "mkdir -p ~/Downloads/Bilder && mv ~/Downloads/*.jpg ~/Downloads/Bilder/"}),
                "change",
                &["root#41", "home#7"],
            ))
            .await;
            send(action(
                turn,
                "mcp__archentic__action_log",
                serde_json::json!({"n": 5}),
                "read",
                &[],
            ))
            .await;
            send(Event::Say {
                turn_id: turn.into(),
                text: "Ich habe zwölf Bilder in den Ordner Bilder verschoben.".into(),
            })
            .await;
            send(done(
                turn,
                "Ich habe zwölf Bilder in den Ordner Bilder verschoben.",
            ))
            .await;
            false
        }
    };

    if wait_for_answer {
        let answer = loop {
            let msg = tokio::time::timeout(Duration::from_secs(90), stream.next())
                .await
                .expect("an answer within 90 s")
                .unwrap()
                .unwrap();
            let Ok(text) = msg.into_text() else { continue };
            println!("got {text}");
            if let Ok(Envelope {
                event: Event::ConfirmAnswer { confirm_id, allow },
                ..
            }) = Envelope::from_json(&text)
            {
                break (confirm_id, allow);
            }
        };
        let (confirm_id, allow) = answer;
        println!("ANSWER {confirm_id} {allow}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        send(Event::ConfirmResolved {
            confirm_id,
            allow,
            via: "click".into(),
        })
        .await;
        let text = if allow {
            "Ist gepusht."
        } else {
            "Gut, ich pushe nicht."
        };
        send(Event::Say {
            turn_id: turn.into(),
            text: text.into(),
        })
        .await;
        send(done(turn, text)).await;
    }
    // keep the connection open while the strip fades
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(15), stream.next()).await
    {
        if let Ok(t) = msg.into_text() {
            println!("got {t}");
        }
    }
}

type Sink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    Message,
>;
type Stream =
    futures_util::stream::SplitStream<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>>;

/// A `stage` event as raw JSON (same wire format as `protocol::Event::Stage`).
fn stage_json(seq: u64, cards: serde_json::Value) -> String {
    serde_json::json!({"v": 0, "ts_ms": 0, "type": "stage", "seq": seq, "cards": cards}).to_string()
}

fn choice_card() -> serde_json::Value {
    serde_json::json!({
        "card_id": "k1", "kind": "choice", "title": "Züge nach München", "turn_id": "t-fake-1",
        "items": [
            {"label": "ICE 512", "detail": "6:13 – 7:20, direkt"},
            {"label": "RE 4010", "detail": "6:31 – 8:24, direkt"},
            {"label": "ICE 1002", "detail": "6:59 – 8:05, direkt"}
        ]
    })
}

async fn send_text(sink: &mut Sink, t: String) {
    sink.send(Message::Text(t.into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
}

async fn send_event(sink: &mut Sink, e: Event) {
    send_text(sink, Envelope::new(e).to_json()).await;
}

async fn run_stage(sink: &mut Sink, stream: &mut Stream) {
    let hello = stream.next().await.unwrap().unwrap();
    println!("got {}", hello.into_text().unwrap());
    // the real core sends the (empty) stage right after `welcome`
    send_text(sink, stage_json(0, serde_json::json!([]))).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    let turn = "t-fake-1";
    for e in voice_start(turn, "Wann fährt morgen früh ein Zug nach München?") {
        send_event(sink, e).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    println!("STAGE 1 card");
    send_text(sink, stage_json(1, serde_json::json!([choice_card()]))).await;
    let answer = "Ich habe drei Züge gefunden, sie stehen in der Mitte.";
    send_event(
        sink,
        Event::Say {
            turn_id: turn.into(),
            text: answer.into(),
        },
    )
    .await;
    send_event(sink, done(turn, answer)).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    println!("STAGE 2 cards");
    let text_card = serde_json::json!({"card_id": "k2", "kind": "text",
        "text": "Der ICE 512 ist der schnellste."});
    send_text(
        sink,
        stage_json(2, serde_json::json!([choice_card(), text_card])),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    println!("STAGE stale (seq 1, empty): must be ignored");
    send_text(sink, stage_json(1, serde_json::json!([]))).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    println!("STAGE empty");
    send_text(sink, stage_json(3, serde_json::json!([]))).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    println!("STAGE again");
    send_text(sink, stage_json(4, serde_json::json!([choice_card()]))).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    println!("STAGE end");
    send_text(sink, stage_json(5, serde_json::json!([]))).await;
    while let Ok(Some(Ok(msg))) = tokio::time::timeout(Duration::from_secs(3), stream.next()).await
    {
        if let Ok(t) = msg.into_text() {
            println!("got {t}");
        }
    }
}

/// A stand-in for `web/stage/`: one card in the middle that reports where it is.
const STAGE_PAGE: &str = r#"<!doctype html>
<html lang="de"><head><meta charset="utf-8"><title>Bühne (Probe)</title>
<style>
  html, body { margin: 0; height: 100%; background: transparent; }
  body { display: flex; align-items: center; justify-content: center;
         font-family: "Inter", "Noto Sans", sans-serif; font-size: 28px; }
  .card { box-sizing: border-box; width: 62%; padding: 36px 44px; border-radius: 26px;
          background: rgba(243, 234, 216, 0.97); color: #14191a;
          border: 3px solid #b08d4a; box-shadow: 0 18px 50px rgba(0,0,0,0.5); }
  h1 { margin: 0 0 22px; font-size: 38px; color: #0f3a40; }
  ol { margin: 0; padding: 0; list-style: none; display: flex; gap: 22px; }
  li { flex: 1; padding: 22px; border-radius: 18px; background: #0f3a40; color: #f3ead8; }
  li b { display: block; font-size: 34px; color: #d4b06a; }
  li span { font-size: 24px; }
</style></head>
<body><div class="card" id="card"><h1>Züge nach München</h1><ol>
  <li><b>1</b>ICE 512<br><span>6:13 – 7:20</span></li>
  <li><b>2</b>RE 4010<br><span>6:31 – 8:24</span></li>
  <li><b>3</b>ICE 1002<br><span>6:59 – 8:05</span></li>
</ol></div>
<script>
  function report() {
    const r = document.getElementById("card").getBoundingClientRect();
    const msg = {type: "cards_rect", x: r.x, y: r.y, width: r.width, height: r.height};
    if (window.webkit && window.webkit.messageHandlers.archy)
      window.webkit.messageHandlers.archy.postMessage(msg);
  }
  addEventListener("load", report);
  addEventListener("resize", report);
</script></body></html>"#;

async fn serve_page(mut sock: tokio::net::TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = [0u8; 4096];
    let _ = sock.read(&mut buf).await;
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        STAGE_PAGE.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(STAGE_PAGE.as_bytes()).await;
    let _ = sock.shutdown().await;
}
