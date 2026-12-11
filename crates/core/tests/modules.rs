//! Modules at run time: a tiny fake capability module (rmcp server on a random port) and a temp
//! `modules.d`. Adding the manifest makes its tools appear behind the core's MCP endpoint,
//! removing it makes them go away; calls go through the guardian (`HubMsg::Authorize`).

use std::{
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use archentic_core::{
    Config, Server,
    hub::{self, Authorization, HubMsg},
    modules::{self, Modules},
    store::Store,
};
use futures_util::{SinkExt, StreamExt};
use protocol::{ActionEntry, Envelope, Event, Role};
use rmcp::{
    ClientHandler, RoleClient, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CallToolRequestParams, CallToolResult, Implementation, ServerCapabilities, ServerConfig,
    },
    service::NotificationContext,
    tool, tool_handler, tool_router,
    transport::{
        StreamableHttpClientTransport,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;

// ---- the fake module ----

#[derive(Debug, Deserialize, JsonSchema)]
struct EchoArgs {
    /// Text to echo
    text: String,
}

#[derive(Clone)]
struct Fake {
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl Fake {
    fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }

    #[tool(description = "Echo the text")]
    async fn echo(&self, Parameters(a): Parameters<EchoArgs>) -> Result<String, String> {
        Ok(format!("echo: {}", a.text))
    }

    #[tool(description = "Pretend to wipe something")]
    async fn wipe(&self) -> Result<String, String> {
        Ok("wiped".into())
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Fake {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("fake", "0.0.1"))
    }
}

struct FakeServer {
    addr: SocketAddr,
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl FakeServer {
    async fn start(addr: &str) -> Self {
        let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let svc = StreamableHttpService::new(
            || Ok(Fake::new()),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default().with_cancellation_token(stop.child_token()),
        );
        let app = axum::Router::new().nest_service("/mcp", svc);
        let s = stop.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(s.cancelled_owned())
                .await;
        });
        Self { addr, stop, task }
    }

    async fn stop(self) {
        self.stop.cancel();
        self.task.abort();
        let _ = self.task.await;
    }
}

fn manifest(addr: SocketAddr) -> String {
    format!(
        r#"manifest = 0
name = "fake"
kind = "capability"
description = "Fake module for tests"
version = "0.0.1"
unit = "archentic-fake.service"
languages = []

[[interface]]
type = "mcp"
side = "server"
endpoint = "http://{addr}/mcp"
mcp_server = "fake"

[[tool]]
name = "echo"
description = "Echo"
risk = "read"

# wipe has no risk: counts as change

[check]
url = "http://{addr}/health"
"#
    )
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..100 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timeout waiting for {what}");
}

fn names(m: &Modules) -> Vec<String> {
    m.tools().into_iter().map(|t| t.name.to_string()).collect()
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn write(dir: &Path, name: &str, content: &str) {
    // write then rename, so the poller never reads half a file
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, content).unwrap();
    std::fs::rename(&tmp, dir.join(name)).unwrap();
}

// ---- registry with a fake hub: Authorize is observed and answered by the test ----

#[derive(Default)]
struct HubLog {
    authorize: Vec<(String, Option<String>)>,
    actions: Vec<ActionEntry>,
    modules: Vec<(Vec<String>, bool)>,
}

#[tokio::test]
async fn module_tools_come_and_go_and_calls_are_authorized() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, mut rx) = hub::channel();
    let log = Arc::new(Mutex::new(HubLog::default()));
    let l = log.clone();
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            match msg {
                HubMsg::Authorize {
                    tool,
                    declared_risk,
                    reply,
                    ..
                } => {
                    let deny = tool.ends_with("fake_wipe");
                    l.lock().unwrap().authorize.push((tool, declared_risk));
                    let _ = reply.send(Authorization {
                        allow: !deny,
                        message: deny.then(|| "Nein, nicht löschen.".to_string()),
                        snapshots: if deny {
                            vec![]
                        } else {
                            vec!["root#1".into(), "home#2".into()]
                        },
                    });
                }
                HubMsg::Action { entry, .. } => l.lock().unwrap().actions.push(entry),
                HubMsg::Modules {
                    connected,
                    tools_changed,
                } => l.lock().unwrap().modules.push((connected, tools_changed)),
                _ => {}
            }
        }
    });

    let fake = FakeServer::start("127.0.0.1:0").await;
    let modules = Modules::new(handle);
    let stop = CancellationToken::new();
    tokio::spawn(modules::run(
        modules.clone(),
        dir.path().to_path_buf(),
        Duration::from_millis(100),
        stop.clone(),
    ));

    // an invalid manifest is skipped, the rest keeps working
    write(dir.path(), "broken.toml", "manifest = 0\nname = ");
    // add the manifest: tools appear
    write(dir.path(), "fake.toml", &manifest(fake.addr));
    wait_for("tools", || names(&modules).len() == 2).await;
    assert_eq!(names(&modules), ["fake_echo", "fake_wipe"]);
    assert_eq!(modules.connected(), ["fake"]);
    wait_for("modules message", || {
        !log.lock().unwrap().modules.is_empty()
    })
    .await;
    assert_eq!(
        log.lock().unwrap().modules[0],
        (vec!["fake".to_string()], true)
    );

    // a read tool: authorized with risk read, forwarded, logged
    let mut args = serde_json::Map::new();
    args.insert("text".into(), "hallo".into());
    let r = modules.call("fake_echo", Some(args)).await.unwrap();
    assert_eq!(text(&r), "echo: hallo");
    assert_ne!(r.is_error, Some(true));
    // a tool without risk: change; the guardian says no → not forwarded, error for the model
    let r = modules.call("fake_wipe", None).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert_eq!(text(&r), "Nein, nicht löschen.");
    // unknown module
    assert!(modules.call("nomodule_x", None).await.is_none());
    // the hub logs the guardian's decision itself; the module adds nothing for a normal call
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let l = log.lock().unwrap();
        assert_eq!(
            l.authorize,
            [
                (
                    "mcp__archentic__fake_echo".to_string(),
                    Some("read".to_string())
                ),
                (
                    "mcp__archentic__fake_wipe".to_string(),
                    Some("change".to_string())
                ),
            ]
        );
        assert!(l.actions.is_empty(), "{:?}", l.actions);
    }

    // the module goes down: its tools go away, a call gives a clear error
    let old_addr = fake.addr;
    fake.stop().await;
    wait_for("tools gone after module down", || {
        names(&modules).is_empty()
    })
    .await;
    let r = modules.call("fake_echo", None).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("not reachable"), "{}", text(&r));
    assert!(
        log.lock().unwrap().authorize.len() == 2,
        "no authorize while down"
    );

    // it comes back on the same port: reconnected
    let fake = FakeServer::start(&old_addr.to_string()).await;
    wait_for("reconnect", || names(&modules).len() == 2).await;

    // remove the manifest: tools gone, hub told
    std::fs::remove_file(dir.path().join("fake.toml")).unwrap();
    wait_for("tools gone after removal", || names(&modules).is_empty()).await;
    wait_for("modules message after removal", || {
        log.lock().unwrap().modules.last() == Some(&(vec![], true))
    })
    .await;

    stop.cancel();
    fake.stop().await;
}

// ---- the real core: MCP endpoint, list_changed, tools_changed, status ----

#[derive(Clone, Default)]
struct Counter(Arc<AtomicUsize>);

impl ClientHandler for Counter {
    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn ws_send(ws: &mut Ws, event: Event) {
    ws.send(Message::Text(Envelope::new(event).to_json().into()))
        .await
        .unwrap();
}

async fn ws_recv(ws: &mut Ws) -> Event {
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
    ws_send(
        &mut ws,
        Event::Hello {
            role,
            name: name.into(),
            capabilities: Vec::new(),
        },
    )
    .await;
    assert!(matches!(ws_recv(&mut ws).await, Event::Welcome { .. }));
    if role == Role::Surface {
        // the stage follows `welcome` for every surface
        assert!(matches!(ws_recv(&mut ws).await, Event::Stage { .. }));
    }
    ws
}

async fn tools_changed(ws: &mut Ws) -> Vec<String> {
    loop {
        if let Event::ToolsChanged { modules } = ws_recv(ws).await {
            return modules;
        }
    }
}

async fn status_clients(ws: &mut Ws) -> Vec<String> {
    ws_send(ws, Event::StatusRequest {}).await;
    loop {
        if let Event::Status { clients, .. } = ws_recv(ws).await {
            return clients;
        }
    }
}

#[tokio::test]
async fn core_offers_module_tools_over_its_mcp_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("modules.d");
    std::fs::create_dir_all(&mods).unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = dir.path().join("data");
    config.modules_dir = Some(mods.clone());
    config.snapshots = false; // never snapper in tests
    config.modules_poll = Duration::from_millis(100);

    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    let mut thinker = hello(addr, Role::Thinker, "fake-thinker").await;
    let mut surface = hello(addr, Role::Surface, "fake-surface").await;
    let counter = Counter::default();
    let client = counter
        .clone()
        .serve(StreamableHttpClientTransport::from_uri(format!(
            "http://{addr}/mcp"
        )))
        .await
        .unwrap();
    let tool_names = |tools: Vec<rmcp::model::Tool>| -> Vec<String> {
        tools.into_iter().map(|t| t.name.to_string()).collect()
    };
    let before = tool_names(client.list_all_tools().await.unwrap());
    assert!(before.contains(&"now".to_string()), "{before:?}");
    assert!(!before.iter().any(|n| n.starts_with("fake_")));

    // module appears
    let fake = FakeServer::start("127.0.0.1:0").await;
    write(&mods, "fake.toml", &manifest(fake.addr));
    assert_eq!(tools_changed(&mut thinker).await, ["fake"]);
    wait_for("list_changed", || counter.0.load(Ordering::SeqCst) >= 1).await;
    let with = tool_names(client.list_all_tools().await.unwrap());
    assert!(with.contains(&"fake_echo".to_string()), "{with:?}");
    assert!(with.contains(&"fake_wipe".to_string()));
    assert!(with.contains(&"now".to_string()));
    assert!(
        status_clients(&mut surface)
            .await
            .contains(&"module:fake".to_string())
    );

    // a call through the core (the hub's guardian allows it) reaches the module
    let mut args = serde_json::Map::new();
    args.insert("text".into(), "über den Kern".into());
    let r = client
        .call_tool(CallToolRequestParams::new("fake_echo").with_arguments(args))
        .await
        .unwrap();
    assert_eq!(text(&r), "echo: über den Kern");
    // the surface sees it in the action log
    let entry = loop {
        if let Event::ActionLogged { entry } = ws_recv(&mut surface).await
            && entry.tool == "mcp__archentic__fake_echo"
        {
            break entry;
        }
    };
    assert_eq!(entry.kind, "mcp");
    assert_eq!(entry.risk.as_deref(), Some("read"));
    assert_eq!(entry.decision, "allow");

    // module removed
    std::fs::remove_file(mods.join("fake.toml")).unwrap();
    assert!(tools_changed(&mut thinker).await.is_empty());
    wait_for("second list_changed", || {
        counter.0.load(Ordering::SeqCst) >= 2
    })
    .await;
    let after = tool_names(client.list_all_tools().await.unwrap());
    assert!(!after.iter().any(|n| n.starts_with("fake_")), "{after:?}");
    assert!(
        !status_clients(&mut surface)
            .await
            .contains(&"module:fake".to_string())
    );

    // the action log on disk has the call
    let actions = Store::open(&config.data_dir)
        .unwrap()
        .read_actions(50)
        .unwrap();
    assert!(
        actions
            .iter()
            .any(|a| a.tool == "mcp__archentic__fake_echo" && a.kind == "mcp")
    );

    drop(client);
    fake.stop().await;
    let _ = stop_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;
}
