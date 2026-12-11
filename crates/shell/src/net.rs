//! Connection to the core in its own thread (Tokio), events handed to the GTK main loop.
//!
//! The shell mostly listens: it sends `hello {role: surface, name: "shell"}` and then passes every
//! event on. The only thing it sends is what the GTK side puts into the outgoing channel (the
//! `confirm_answer` of a click). When the connection breaks it reports [`Input::Disconnected`]
//! and tries again every 2 s, forever; answers clicked meanwhile are dropped (the core has
//! decided the question by its timeout by then, or will).

use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event, Role};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_tungstenite::tungstenite::Message;

use crate::display::Input;

/// Name the shell uses in `hello`.
pub const CLIENT_NAME: &str = "shell";
/// Wait between connection attempts.
pub const RECONNECT_EVERY: Duration = Duration::from_secs(2);
/// How long connecting (incl. the WebSocket handshake) may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Where the core listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Unix(PathBuf),
    Ws(String),
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Endpoint::Unix(p) => write!(f, "unix:{}", p.display()),
            Endpoint::Ws(u) => write!(f, "{u}"),
        }
    }
}

/// Default WebSocket URL of the core, `ws://127.0.0.1:8890/events`.
pub fn default_ws_url() -> String {
    format!(
        "ws://{}{}",
        protocol::DEFAULT_CORE_ADDR,
        protocol::EVENTS_PATH
    )
}

/// Pick the endpoint from `--core` or `ARCHENTIC_CORE` (the flag wins): `ws://…`/`wss://…` is a
/// WebSocket URL, `unix:<path>` or a plain path is a Unix socket. Without either the default
/// WebSocket URL is used.
pub fn choose_endpoint(flag: Option<String>, env_core: Option<String>) -> Endpoint {
    let value = flag
        .into_iter()
        .chain(env_core)
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty());
    match value {
        None => Endpoint::Ws(default_ws_url()),
        Some(v) if v.starts_with("ws://") || v.starts_with("wss://") => Endpoint::Ws(v),
        Some(v) => match v.strip_prefix("unix:") {
            Some(p) => Endpoint::Unix(PathBuf::from(p)),
            None => Endpoint::Unix(PathBuf::from(v)),
        },
    }
}

/// Start the network thread. Every input goes into `tx`; events from `out` are sent to the core.
/// The thread ends when `tx` is closed.
pub fn spawn(
    endpoint: Endpoint,
    tx: async_channel::Sender<Input>,
    out: async_channel::Receiver<Event>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("core-connection".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(run(endpoint, tx, out));
        })
        .expect("spawn network thread")
}

async fn run(
    endpoint: Endpoint,
    tx: async_channel::Sender<Input>,
    out: async_channel::Receiver<Event>,
) {
    let mut last_error = String::new();
    loop {
        // clicks while disconnected are stale
        while out.try_recv().is_ok() {}
        let result = match &endpoint {
            Endpoint::Ws(url) => session_ws(url, &tx, &out).await,
            Endpoint::Unix(path) => session_unix(path, &tx, &out).await,
        };
        if tx.is_closed() {
            return;
        }
        match result {
            Ok(()) => {
                eprintln!("archentic-shell: connection to {endpoint} closed");
                last_error.clear();
            }
            Err(e) => {
                // Log each distinct failure once, not every 2 s.
                if e != last_error {
                    eprintln!("archentic-shell: {endpoint}: {e} (retrying every 2 s)");
                    last_error = e;
                }
            }
        }
        if tx.send(Input::Disconnected).await.is_err() {
            return;
        }
        tokio::time::sleep(RECONNECT_EVERY).await;
    }
}

fn hello() -> String {
    Envelope::new(Event::Hello {
        role: Role::Surface,
        name: CLIENT_NAME.into(),
        capabilities: Vec::new(),
    })
    .to_json()
}

/// Asks for the status, whose `open_confirms` the display shows (see `Display`).
fn status_request() -> String {
    Envelope::new(Event::StatusRequest {}).to_json()
}

/// The next event to send; never resolves once the GTK side dropped its sender.
async fn next_out(out: &async_channel::Receiver<Event>) -> Event {
    match out.recv().await {
        Ok(ev) => ev,
        Err(_) => std::future::pending().await,
    }
}

/// Parse one message and pass it on. Returns false when the GTK side is gone.
async fn forward(text: &str, tx: &async_channel::Sender<Input>) -> bool {
    match Envelope::from_json(text) {
        Ok(env) => tx.send(Input::Event(env.event)).await.is_ok(),
        Err(e) => {
            let short: String = text.chars().take(120).collect();
            eprintln!("archentic-shell: ignoring unknown message ({e}): {short}");
            true
        }
    }
}

/// One WebSocket session. `Ok` when the core closed it, `Err` with a short reason otherwise.
async fn session_ws(
    url: &str,
    tx: &async_channel::Sender<Input>,
    out: &async_channel::Receiver<Event>,
) -> Result<(), String> {
    let (ws, _) = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| "no answer within 5 s".to_string())?
        .map_err(|e| format!("cannot connect: {e}"))?;
    eprintln!("archentic-shell: connected to {url}");
    let (mut sink, mut stream) = ws.split();
    sink.send(Message::Text(hello().into()))
        .await
        .map_err(|e| format!("cannot send hello: {e}"))?;
    // a confirmation may be open already (shell restarted or reconnected): ask for it
    sink.send(Message::Text(status_request().into()))
        .await
        .map_err(|e| format!("cannot send status_request: {e}"))?;
    loop {
        tokio::select! {
            msg = stream.next() => match msg {
                None => return Ok(()),
                Some(Ok(Message::Text(t))) => {
                    if !forward(&t, tx).await {
                        return Ok(());
                    }
                }
                Some(Ok(Message::Ping(p))) => {
                    let _ = sink.send(Message::Pong(p)).await;
                }
                Some(Ok(Message::Close(_))) => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(format!("connection lost: {e}")),
            },
            ev = next_out(out) => {
                eprintln!("archentic-shell: sending {}", short_json(&ev));
                sink.send(Message::Text(Envelope::new(ev).to_json().into()))
                    .await
                    .map_err(|e| format!("cannot send: {e}"))?;
            }
        }
    }
}

/// One Unix socket session (NDJSON).
async fn session_unix(
    path: &std::path::Path,
    tx: &async_channel::Sender<Input>,
    out: &async_channel::Receiver<Event>,
) -> Result<(), String> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::UnixStream::connect(path))
        .await
        .map_err(|_| "no answer within 5 s".to_string())?
        .map_err(|e| format!("cannot connect: {e}"))?;
    eprintln!("archentic-shell: connected to unix:{}", path.display());
    let (read, mut write) = stream.into_split();
    let mut line = hello();
    line.push('\n');
    line.push_str(&status_request());
    line.push('\n');
    write
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("cannot send hello: {e}"))?;
    let mut lines = BufReader::new(read).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(l)) if l.trim().is_empty() => {}
                Ok(Some(l)) => {
                    if !forward(&l, tx).await {
                        return Ok(());
                    }
                }
                Ok(None) => return Ok(()),
                Err(e) => return Err(format!("connection lost: {e}")),
            },
            ev = next_out(out) => {
                eprintln!("archentic-shell: sending {}", short_json(&ev));
                let mut line = Envelope::new(ev).to_json();
                line.push('\n');
                write
                    .write_all(line.as_bytes())
                    .await
                    .map_err(|e| format!("cannot send: {e}"))?;
            }
        }
    }
}

fn short_json(ev: &Event) -> String {
    serde_json::to_string(ev)
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_choice() {
        assert_eq!(choose_endpoint(None, None), Endpoint::Ws(default_ws_url()));
        assert_eq!(default_ws_url(), "ws://127.0.0.1:8890/events");
        assert_eq!(
            choose_endpoint(None, Some("ws://h:1/events".into())),
            Endpoint::Ws("ws://h:1/events".into())
        );
        assert_eq!(
            choose_endpoint(
                Some("unix:/run/x.sock".into()),
                Some("ws://a/events".into())
            ),
            Endpoint::Unix("/run/x.sock".into())
        );
        assert_eq!(
            choose_endpoint(None, Some("/tmp/c.sock".into())),
            Endpoint::Unix("/tmp/c.sock".into())
        );
        assert_eq!(
            choose_endpoint(None, Some("  ".into())),
            Endpoint::Ws(default_ws_url())
        );
    }

    /// The network thread against a tiny WebSocket server: hello arrives, events come through,
    /// a closed connection is reported and the thread reconnects.
    #[test]
    fn ws_session_forwards_and_reconnects() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let url = format!("ws://{}/events", listener.local_addr().unwrap());
        let (tx, rx) = async_channel::unbounded();
        let (out_tx, out_rx) = async_channel::unbounded();
        let server = rt.spawn(async move {
            let mut hellos = Vec::new();
            for _ in 0..2 {
                let (sock, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
                let first = ws.next().await.unwrap().unwrap();
                hellos.push(first.into_text().unwrap().to_string());
                // read the status_request too: unread data makes the close a reset, which can
                // drop the last messages on the way to the client
                let _status = ws.next().await.unwrap().unwrap();
                let ev = Envelope::new(Event::Listen { active: true }).to_json();
                ws.send(Message::Text(ev.into())).await.unwrap();
                ws.send(Message::Text("{\"type\":\"nonsense\"}".into()))
                    .await
                    .unwrap();
                ws.send(Message::Text(
                    "{\"v\":0,\"ts_ms\":1,\"type\":\"stage\",\"seq\":3,\"cards\":[]}".into(),
                ))
                .await
                .unwrap();
                ws.close(None).await.unwrap();
            }
            hellos
        });
        let _thread = spawn(Endpoint::Ws(url), tx, out_rx);
        let _keep = out_tx;
        let stage = Input::Event(Event::Stage {
            cards: vec![],
            seq: 3,
        });
        let mut got = Vec::new();
        rt.block_on(async {
            for _ in 0..6 {
                let i = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                    .await
                    .expect("input in time")
                    .unwrap();
                got.push(i);
            }
        });
        assert_eq!(
            got,
            vec![
                Input::Event(Event::Listen { active: true }),
                stage.clone(),
                Input::Disconnected,
                Input::Event(Event::Listen { active: true }),
                stage,
                Input::Disconnected,
            ]
        );
        let hellos = rt.block_on(server).unwrap();
        assert_eq!(hellos.len(), 2);
        let h = Envelope::from_json(&hellos[0]).unwrap();
        assert_eq!(
            h.event,
            Event::Hello {
                role: Role::Surface,
                name: "shell".into(),
                capabilities: Vec::new(),
            }
        );
        drop(rx);
    }

    /// A click's answer goes out over the Unix socket while events keep coming in.
    #[test]
    fn unix_session_sends_answers() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("archentic-shell-net-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("core.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = rt
            .block_on(async { tokio::net::UnixListener::bind(&sock) })
            .unwrap();
        let (tx, rx) = async_channel::unbounded();
        let (out_tx, out_rx) = async_channel::unbounded();
        let _thread = spawn(Endpoint::Unix(sock.clone()), tx, out_rx);
        let received = rt.block_on(async {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = BufReader::new(read).lines();
            let hello = lines.next_line().await.unwrap().unwrap();
            assert!(hello.contains("\"name\":\"shell\""), "{hello}");
            let status = lines.next_line().await.unwrap().unwrap();
            assert_eq!(
                Envelope::from_json(&status).unwrap().event,
                Event::StatusRequest {}
            );
            let mut l = Envelope::new(Event::Listen { active: true }).to_json();
            l.push('\n');
            write.write_all(l.as_bytes()).await.unwrap();
            let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(got, Input::Event(Event::Listen { active: true }));
            out_tx
                .send(Event::ConfirmAnswer {
                    confirm_id: "c1".into(),
                    allow: true,
                })
                .await
                .unwrap();
            let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            Envelope::from_json(&line).unwrap().event
        });
        assert_eq!(
            received,
            Event::ConfirmAnswer {
                confirm_id: "c1".into(),
                allow: true
            }
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
