//! A stand-in for the core that plays a script of events to every surface that connects, to see
//! the shell strip without speaking (the real core forwards `listen`/`audio_state` only once
//! step 4 is merged).
//!
//! Run: `cargo run -p archentic-shell --example replay-core -- <addr> <script>`
//! e.g. `-- 127.0.0.1:8991 crates/shell/examples/voice-turn.script`
//!
//! Script: one line per event, `<wait ms> <event JSON without v/ts_ms>`; `#` starts a comment.
//! Each connection gets the whole script once (after its `hello`), then stays open.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event};
use tokio_tungstenite::tungstenite::Message;

fn parse_script(text: &str) -> Vec<(u64, Event)> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (wait, json) = line
            .split_once(char::is_whitespace)
            .unwrap_or_else(|| panic!("line {}: expected '<ms> <json>'", n + 1));
        let wait: u64 = wait
            .parse()
            .unwrap_or_else(|_| panic!("line {}: bad wait", n + 1));
        let mut value: serde_json::Value = serde_json::from_str(json.trim())
            .unwrap_or_else(|e| panic!("line {}: bad JSON: {e}", n + 1));
        value["v"] = 0.into();
        value["ts_ms"] = 0.into();
        let env: Envelope = serde_json::from_value(value)
            .unwrap_or_else(|e| panic!("line {}: not an event: {e}", n + 1));
        out.push((wait, env.event));
    }
    out
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(addr), Some(path)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: replay-core <addr> <script>");
        std::process::exit(2);
    };
    let script = parse_script(&std::fs::read_to_string(path).expect("read script"));
    let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
    eprintln!("replay-core: ws://{addr}/events, {} events", script.len());
    loop {
        let (sock, _) = listener.accept().await.expect("accept");
        let script = script.clone();
        tokio::spawn(async move {
            let Ok(mut ws) = tokio_tungstenite::accept_async(sock).await else {
                return;
            };
            if let Some(Ok(Message::Text(hello))) = ws.next().await {
                eprintln!("replay-core: got {hello}");
            }
            for (wait, event) in script {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                let json = Envelope::new(event).to_json();
                eprintln!("replay-core: {json}");
                if ws.send(Message::Text(json.into())).await.is_err() {
                    return;
                }
            }
            eprintln!("replay-core: script done");
            while let Some(Ok(_)) = ws.next().await {}
        });
    }
}
