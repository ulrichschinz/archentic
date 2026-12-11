//! Connection to the core: Unix socket (NDJSON) or WebSocket (one JSON object per text frame).
//!
//! Both transports are turned into the same shape: a sender for outgoing [`Envelope`]s and a
//! receiver for incoming ones. When the core goes away, [`Conn::recv`] returns `None`.

use std::path::PathBuf;

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use protocol::{Envelope, Event, Role};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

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

/// Default WebSocket URL of the core, `ws://127.0.0.1:8890/events`.
pub fn default_ws_url() -> String {
    format!(
        "ws://{}{}",
        protocol::DEFAULT_CORE_ADDR,
        protocol::EVENTS_PATH
    )
}

/// Default Unix socket path, `$XDG_RUNTIME_DIR/archentic/core.sock`.
pub fn default_socket_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // Without XDG_RUNTIME_DIR: /run/user/<uid>, where systemd puts it.
            PathBuf::from(format!("/run/user/{}", current_uid()))
        });
    runtime.join("archentic").join(protocol::SOCKET_NAME)
}

fn current_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(1000)
}

/// Pick the endpoint: `--ws` beats `--socket`, `--socket` beats `ARCHENTIC_CORE`, and without
/// anything the default Unix socket is used.
///
/// `ws_flag` is `Some("")` when `--ws` was given without a URL (use the default WebSocket URL).
pub fn choose_endpoint(
    ws_flag: Option<&str>,
    socket_flag: Option<PathBuf>,
    env_core: Option<String>,
) -> Endpoint {
    if let Some(url) = ws_flag {
        return Endpoint::Ws(if url.is_empty() {
            default_ws_url()
        } else {
            url.to_string()
        });
    }
    if let Some(p) = socket_flag {
        return Endpoint::Unix(p);
    }
    if let Some(v) = env_core.filter(|v| !v.trim().is_empty()) {
        let v = v.trim().to_string();
        if v.starts_with("ws://") || v.starts_with("wss://") {
            return Endpoint::Ws(v);
        }
        if let Some(p) = v.strip_prefix("unix:") {
            return Endpoint::Unix(PathBuf::from(p));
        }
        return Endpoint::Unix(PathBuf::from(v));
    }
    Endpoint::Unix(default_socket_path())
}

/// How long connecting (incl. the WebSocket handshake) may take.
pub const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// An open connection to the core.
pub struct Conn {
    tx: mpsc::UnboundedSender<Envelope>,
    rx: mpsc::UnboundedReceiver<Envelope>,
}

impl Conn {
    /// Connect and send `hello {role: surface, name}` as the first message.
    pub async fn connect(endpoint: &Endpoint, name: &str) -> Result<Self> {
        let (out_tx, out_rx) = mpsc::unbounded_channel::<Envelope>();
        let (in_tx, in_rx) = mpsc::unbounded_channel::<Envelope>();
        match endpoint {
            Endpoint::Unix(path) => {
                let stream = UnixStream::connect(path).await.with_context(|| {
                    format!(
                        "cannot connect to the core at {} (is archentic-core running?)",
                        path.display()
                    )
                })?;
                spawn_unix(stream, out_rx, in_tx);
            }
            Endpoint::Ws(url) => {
                // The kernel accepts TCP even for a stopped or hung core; without a limit the
                // HTTP upgrade would wait forever.
                let (ws, _) = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    tokio_tungstenite::connect_async(url.as_str()),
                )
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "no answer from the core at {url} within {} s (is it hung?)",
                        CONNECT_TIMEOUT.as_secs()
                    )
                })?
                .with_context(|| {
                    format!("cannot connect to the core at {url} (is archentic-core running?)")
                })?;
                spawn_ws(ws, out_rx, in_tx);
            }
        }
        let conn = Conn {
            tx: out_tx,
            rx: in_rx,
        };
        conn.send(Event::Hello {
            role: Role::Surface,
            name: name.to_string(),
            capabilities: Vec::new(),
        })?;
        Ok(conn)
    }

    pub fn send(&self, event: Event) -> Result<()> {
        self.tx
            .send(Envelope::new(event))
            .map_err(|_| anyhow::anyhow!("connection to the core is closed"))
    }

    /// Next message from the core; `None` once the connection is closed.
    pub async fn recv(&mut self) -> Option<Envelope> {
        self.rx.recv().await
    }
}

/// How long [`send_and_close`] waits for the core to close the connection after the last event.
pub const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Fire and forget, as fast as possible (`archyctl talk`, started by Hyprland on every key
/// press): connect, send `hello` and `events`, close. Does not wait for `welcome`.
///
/// On the Unix socket the write side is shut down and archyctl reads until the core closes its
/// side (at most [`CLOSE_WAIT`]). Closing both sides at once could make the core fail writing
/// `welcome` and drop the connection before it read the events that follow `hello`.
pub async fn send_and_close(endpoint: &Endpoint, name: &str, events: Vec<Event>) -> Result<()> {
    let hello = Event::Hello {
        role: Role::Surface,
        name: name.to_string(),
        capabilities: Vec::new(),
    };
    let all: Vec<Envelope> = std::iter::once(hello)
        .chain(events)
        .map(Envelope::new)
        .collect();
    match endpoint {
        Endpoint::Unix(path) => {
            use std::io::{Read, Write};
            // Blocking std socket: a handful of syscalls, no tasks to wait for.
            let mut stream = std::os::unix::net::UnixStream::connect(path).with_context(|| {
                format!(
                    "cannot connect to the core at {} (is archentic-core running?)",
                    path.display()
                )
            })?;
            let mut buf = String::new();
            for env in &all {
                buf.push_str(&env.to_json());
                buf.push('\n');
            }
            stream
                .write_all(buf.as_bytes())
                .context("cannot send to the core")?;
            stream.shutdown(std::net::Shutdown::Write)?;
            stream.set_read_timeout(Some(CLOSE_WAIT))?;
            let mut sink = [0u8; 4096];
            // Until EOF (the core closed) or the timeout; either way the events are sent.
            while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
        }
        Endpoint::Ws(url) => {
            let (mut ws, _) = tokio::time::timeout(
                CONNECT_TIMEOUT,
                tokio_tungstenite::connect_async(url.as_str()),
            )
            .await
            .map_err(|_| anyhow::anyhow!("no answer from the core at {url}"))?
            .with_context(|| {
                format!("cannot connect to the core at {url} (is archentic-core running?)")
            })?;
            for env in &all {
                ws.send(Message::Text(env.to_json().into()))
                    .await
                    .context("cannot send to the core")?;
            }
            // Close handshake: the core has read everything before it answers the close.
            let _ = tokio::time::timeout(CLOSE_WAIT, async {
                let _ = ws.close(None).await;
                while let Some(Ok(_)) = ws.next().await {}
            })
            .await;
        }
    }
    Ok(())
}

fn warn_unparsable(line: &str, err: &serde_json::Error) {
    let short: String = line.chars().take(120).collect();
    eprintln!("archyctl: ignoring unknown message ({err}): {short}");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_precedence() {
        let p = PathBuf::from("/tmp/x.sock");
        assert_eq!(
            choose_endpoint(Some("ws://h:1/events"), Some(p.clone()), None),
            Endpoint::Ws("ws://h:1/events".into())
        );
        assert_eq!(
            choose_endpoint(Some(""), None, None),
            Endpoint::Ws(default_ws_url())
        );
        assert_eq!(
            choose_endpoint(None, Some(p.clone()), Some("ws://a/events".into())),
            Endpoint::Unix(p)
        );
        assert_eq!(
            choose_endpoint(None, None, Some("ws://a/events".into())),
            Endpoint::Ws("ws://a/events".into())
        );
        assert_eq!(
            choose_endpoint(None, None, Some("unix:/run/x.sock".into())),
            Endpoint::Unix("/run/x.sock".into())
        );
        assert!(matches!(
            choose_endpoint(None, None, None),
            Endpoint::Unix(_)
        ));
        assert_eq!(default_ws_url(), "ws://127.0.0.1:8890/events");
    }
}
