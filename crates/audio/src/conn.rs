//! Connection to the core: Unix socket (NDJSON) or WebSocket, with `hello {surface, "audio"}`
//! and a new attempt every 2 s while the core is away.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event, Role};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// Name of this surface in `hello`.
pub const CLIENT_NAME: &str = "audio";
/// Longest pause between connection attempts.
pub const RECONNECT: Duration = Duration::from_secs(2);
/// First pause: the core may just be starting (it binds its socket a moment after systemd
/// started it), so try again quickly before backing off to [`RECONNECT`].
const RECONNECT_FIRST: Duration = Duration::from_millis(100);
/// Failed attempts in a row before it is worth a warning (about 1.5 s of trying).
const WARN_AFTER_FAILURES: u32 = 5;

/// Pause after `failures` failed attempts in a row: 100 ms, 200 ms, 400 ms, … up to 2 s.
pub fn backoff(failures: u32) -> Duration {
    RECONNECT_FIRST
        .saturating_mul(1u32 << failures.min(5))
        .min(RECONNECT)
}

/// Where the core listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Unix(PathBuf),
    Ws(String),
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Endpoint::Unix(p) => write!(f, "{}", p.display()),
            Endpoint::Ws(u) => write!(f, "{u}"),
        }
    }
}

impl Endpoint {
    /// `ws://…`/`wss://…` → WebSocket, `unix:<path>` or a bare path → Unix socket, empty →
    /// default socket `$XDG_RUNTIME_DIR/archentic/core.sock`.
    pub fn parse(spec: Option<&str>) -> Endpoint {
        match spec.map(str::trim).filter(|s| !s.is_empty()) {
            None => Endpoint::Unix(default_socket_path()),
            Some(v) if v.starts_with("ws://") || v.starts_with("wss://") => Endpoint::Ws(v.into()),
            Some(v) => Endpoint::Unix(PathBuf::from(v.strip_prefix("unix:").unwrap_or(v))),
        }
    }
}

/// `$XDG_RUNTIME_DIR/archentic/core.sock` (without XDG_RUNTIME_DIR: `/run/user/<uid>/…`).
pub fn default_socket_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata("/proc/self")
                .map(|m| m.uid())
                .unwrap_or(1000);
            PathBuf::from(format!("/run/user/{uid}"))
        });
    runtime.join("archentic").join(protocol::SOCKET_NAME)
}

/// Sends events to the core if it is connected; drops them otherwise (stale states and timings
/// are worthless after a reconnect).
#[derive(Clone, Default)]
pub struct Outbox {
    tx: Arc<Mutex<Option<mpsc::UnboundedSender<Envelope>>>>,
}

impl Outbox {
    pub fn send(&self, event: Event) {
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            let _ = tx.send(Envelope::new(event));
        } else {
            tracing::debug!("core not connected, dropping {}", event_name(&event));
        }
    }

    fn set(&self, tx: Option<mpsc::UnboundedSender<Envelope>>) {
        *self.tx.lock().unwrap() = tx;
    }

    pub fn connected(&self) -> bool {
        self.tx.lock().unwrap().is_some()
    }
}

/// What the connection loop reports to the service.
#[derive(Debug)]
pub enum Incoming {
    Connected,
    /// Boxed: an envelope is large, the other variants carry nothing.
    Event(Box<Envelope>),
    Disconnected,
}

/// Keeps a connection to the core alive forever: connect, `hello`, forward every event to
/// `inbox`, and after a disconnect try again ([`backoff`], at most every [`RECONNECT`]).
pub async fn run(endpoint: Endpoint, outbox: Outbox, inbox: mpsc::UnboundedSender<Incoming>) {
    let mut failures = 0u32;
    loop {
        match connect(&endpoint).await {
            Ok((out_tx, mut in_rx)) => {
                tracing::info!(core = %endpoint, "connected to the core");
                failures = 0;
                let _ = out_tx.send(Envelope::new(Event::Hello {
                    role: Role::Surface,
                    name: CLIENT_NAME.into(),
                    capabilities: Vec::new(),
                }));
                outbox.set(Some(out_tx));
                let _ = inbox.send(Incoming::Connected);
                while let Some(env) = in_rx.recv().await {
                    if inbox.send(Incoming::Event(Box::new(env))).is_err() {
                        return;
                    }
                }
                outbox.set(None);
                tracing::warn!(core = %endpoint, "connection to the core lost; retrying");
                if inbox.send(Incoming::Disconnected).is_err() {
                    return;
                }
            }
            Err(e) => {
                failures += 1;
                if failures == WARN_AFTER_FAILURES {
                    tracing::warn!(core = %endpoint, "cannot reach the core: {e:#}; retrying every 2 s");
                } else {
                    tracing::debug!(core = %endpoint, "cannot reach the core: {e:#}");
                }
            }
        }
        tokio::time::sleep(backoff(failures)).await;
    }
}

type Pipes = (
    mpsc::UnboundedSender<Envelope>,
    mpsc::UnboundedReceiver<Envelope>,
);

async fn connect(endpoint: &Endpoint) -> Result<Pipes> {
    let (out_tx, out_rx) = mpsc::unbounded_channel::<Envelope>();
    let (in_tx, in_rx) = mpsc::unbounded_channel::<Envelope>();
    match endpoint {
        Endpoint::Unix(path) => {
            let stream = UnixStream::connect(path)
                .await
                .with_context(|| format!("connecting to {}", path.display()))?;
            spawn_unix(stream, out_rx, in_tx);
        }
        Endpoint::Ws(url) => {
            let (ws, _) = tokio::time::timeout(
                Duration::from_secs(5),
                tokio_tungstenite::connect_async(url.as_str()),
            )
            .await
            .context("WebSocket handshake timed out")?
            .with_context(|| format!("connecting to {url}"))?;
            spawn_ws(ws, out_rx, in_tx);
        }
    }
    Ok((out_tx, in_rx))
}

fn warn_unparsable(line: &str, err: &serde_json::Error) {
    let short: String = line.chars().take(120).collect();
    tracing::debug!("ignoring unknown message ({err}): {short}");
}

fn spawn_unix(
    stream: UnixStream,
    mut out_rx: mpsc::UnboundedReceiver<Envelope>,
    in_tx: mpsc::UnboundedSender<Envelope>,
) {
    let (read, mut write) = stream.into_split();
    tokio::spawn(async move {
        while let Some(env) = out_rx.recv().await {
            let mut line = env.to_json();
            line.push('\n');
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = write.flush().await;
        }
    });
    tokio::spawn(async move {
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            match Envelope::from_json(&line) {
                Ok(env) => {
                    if in_tx.send(env).is_err() {
                        break;
                    }
                }
                Err(e) => warn_unparsable(&line, &e),
            }
        }
        // dropping in_tx ends the connection for `run`
    });
}

fn spawn_ws<S>(
    ws: tokio_tungstenite::WebSocketStream<S>,
    mut out_rx: mpsc::UnboundedReceiver<Envelope>,
    in_tx: mpsc::UnboundedSender<Envelope>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sink, mut stream) = ws.split();
    tokio::spawn(async move {
        while let Some(env) = out_rx.recv().await {
            if sink
                .send(Message::Text(env.to_json().into()))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = sink.close().await;
    });
    tokio::spawn(async move {
        while let Some(msg) = stream.next().await {
            let text = match msg {
                Ok(Message::Text(t)) => t.to_string(),
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(_) => continue,
            };
            match Envelope::from_json(&text) {
                Ok(env) => {
                    if in_tx.send(env).is_err() {
                        break;
                    }
                }
                Err(e) => warn_unparsable(&text, &e),
            }
        }
    });
}

/// The `type` of an event, for logs.
pub fn event_name(e: &Event) -> String {
    serde_json::to_value(e)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(String::from))
        .unwrap_or_else(|| "?".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_starts_fast_and_backs_off() {
        assert_eq!(backoff(0), Duration::from_millis(100));
        assert_eq!(backoff(1), Duration::from_millis(200));
        assert_eq!(backoff(4), Duration::from_millis(1600));
        assert_eq!(backoff(5), RECONNECT);
        assert_eq!(backoff(1000), RECONNECT);
    }

    #[test]
    fn endpoint_parsing() {
        assert_eq!(
            Endpoint::parse(Some("ws://127.0.0.1:8990/events")),
            Endpoint::Ws("ws://127.0.0.1:8990/events".into())
        );
        assert_eq!(
            Endpoint::parse(Some("unix:/tmp/c.sock")),
            Endpoint::Unix("/tmp/c.sock".into())
        );
        assert_eq!(
            Endpoint::parse(Some("/tmp/c.sock")),
            Endpoint::Unix("/tmp/c.sock".into())
        );
        assert!(
            matches!(Endpoint::parse(Some("  ")), Endpoint::Unix(p) if p.ends_with("archentic/core.sock"))
        );
        assert!(matches!(Endpoint::parse(None), Endpoint::Unix(_)));
    }

    #[test]
    fn event_names() {
        assert_eq!(event_name(&Event::Listen { active: true }), "listen");
    }
}
