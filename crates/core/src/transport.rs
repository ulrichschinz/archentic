//! Transports: WebSocket (`/events`) and Unix socket (NDJSON). Both carry the same envelopes.

use std::{path::Path, sync::Arc};

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, header::ORIGIN},
    response::{IntoResponse, Response},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::hub::HubHandle;

#[derive(Clone)]
pub struct AppState {
    pub hub: HubHandle,
    pub shutdown: CancellationToken,
    /// Browser origins allowed besides the loopback ones.
    pub allowed_origins: Arc<Vec<String>>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(app): State<AppState>,
) -> Response {
    // Browsers allow WebSockets to any origin and leave the check to the server. Without it any
    // web page could ask Archy to do things, read the conversation or replace the thinker.
    // Programs (archyctl, the thinker) send no Origin header.
    if let Some(origin) = headers.get(ORIGIN) {
        let origin = origin.to_str().unwrap_or("");
        if !origin_allowed(origin, &app.allowed_origins) {
            warn!(origin, "websocket from a foreign origin refused");
            return (StatusCode::FORBIDDEN, "origin not allowed\n").into_response();
        }
    }
    ws.on_upgrade(move |socket| handle_ws(socket, app))
}

/// Loopback pages (`http(s)://127.0.0.1|localhost|[::1][:port]`) and the configured origins.
pub fn origin_allowed(origin: &str, extra: &[String]) -> bool {
    if extra.iter().any(|o| o.trim_end_matches('/') == origin) {
        return true;
    }
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false; // also "null" (file:// pages, sandboxed frames)
    };
    let host = if rest.starts_with('[') {
        rest.split_inclusive(']').next().unwrap_or("")
    } else {
        rest.split(':').next().unwrap_or("")
    };
    // after the host: nothing or `:port`
    let port_ok = rest[host.len()..]
        .strip_prefix(':')
        .map_or(rest.len() == host.len(), |p| {
            !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())
        });
    port_ok && matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

async fn handle_ws(mut socket: WebSocket, app: AppState) {
    let (id, mut rx) = app.hub.connect("ws");
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(env) => {
                    if socket.send(Message::Text(env.to_json().into())).await.is_err() {
                        break;
                    }
                }
                None => {
                    // the hub dropped us (e.g. replaced thinker)
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            },
            inc = socket.recv() => match inc {
                Some(Ok(Message::Text(text))) => app.hub.incoming_text(id, text.as_str()),
                Some(Ok(Message::Binary(bytes))) => match std::str::from_utf8(&bytes) {
                    Ok(text) => app.hub.incoming_text(id, text),
                    Err(_) => app.hub.incoming_text(id, "not utf-8"),
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {} // ping/pong are answered by axum
            },
            _ = app.shutdown.cancelled() => {
                let _ = socket.send(Message::Close(None)).await;
                break;
            }
        }
    }
    app.hub.disconnect(id);
}

/// Bind the Unix socket, removing a stale socket file first.
pub fn bind_unix(path: &Path) -> anyhow::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => info!(path = %path.display(), "removed stale socket"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(path)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub async fn serve_unix(listener: UnixListener, hub: HubHandle, shutdown: CancellationToken) {
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((stream, _)) => {
                    tokio::spawn(handle_unix(stream, hub.clone(), shutdown.clone()));
                }
                Err(e) => warn!("unix accept failed: {e}"),
            },
            _ = shutdown.cancelled() => break,
        }
    }
}

async fn handle_unix(stream: UnixStream, hub: HubHandle, shutdown: CancellationToken) {
    let (id, mut rx) = hub.connect("unix");
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(env) => {
                    let mut line = env.to_json();
                    line.push('\n');
                    if w.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            line = lines.next_line() => match line {
                Ok(Some(l)) => {
                    if !l.trim().is_empty() {
                        hub.incoming_text(id, &l);
                    }
                }
                Ok(None) | Err(_) => break,
            },
            _ = shutdown.cancelled() => break,
        }
    }
    let _ = w.shutdown().await;
    hub.disconnect(id);
}

#[cfg(test)]
mod tests {
    use super::origin_allowed;

    #[test]
    fn origins() {
        assert!(origin_allowed("http://127.0.0.1:8765", &[]));
        assert!(origin_allowed("http://localhost:5173", &[]));
        assert!(origin_allowed("https://localhost", &[]));
        assert!(origin_allowed("http://[::1]:8890", &[]));
        assert!(!origin_allowed("https://evil.example", &[]));
        assert!(!origin_allowed("http://127.0.0.1.evil.example", &[]));
        assert!(!origin_allowed("http://localhost.evil.example:80", &[]));
        assert!(!origin_allowed("http://127.0.0.1:80/x", &[]));
        assert!(!origin_allowed("null", &[]));
        assert!(!origin_allowed("", &[]));
        let extra = vec!["https://machine-1.example.ts.net:8443".to_string()];
        assert!(origin_allowed(
            "https://machine-1.example.ts.net:8443",
            &extra
        ));
        assert!(!origin_allowed("https://machine-1.example.ts.net", &extra));
    }
}
