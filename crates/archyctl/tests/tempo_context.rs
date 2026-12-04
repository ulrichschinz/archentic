//! Tempo, part A: `archyctl tempo --context` lists the core's tools per lane through the real MCP
//! endpoint of a real core (ephemeral port, temp folders; nothing of the person's).

use archentic_core::{Config, Server};
use archyctl::conn::Endpoint;
use archyctl::instance::Instance;
use archyctl::tempo_context;

#[tokio::test]
async fn context_lists_the_core_tools_per_lane() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("run/core.sock");
    config.data_dir = dir.path().join("data");
    config.cache_dir = dir.path().join("cache");
    config.config_dir = dir.path().join("config");
    config.snapshots = false; // never snapper in tests
    config.modules_dir = None;
    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));

    let mut inst = Instance::live(Endpoint::Ws(format!("ws://{addr}/events")));
    inst.data_dir = dir.path().join("data");
    inst.core_config = dir.path().join("core.toml");
    std::fs::write(&inst.core_config, format!("addr = \"{addr}\"\n")).unwrap();

    let r = tempo_context::report(&inst, &[]).await;
    assert_eq!(r.mcp_url, format!("http://{addr}/mcp"));
    for l in &r.lanes {
        assert!(l.error.is_none(), "{l:?}");
        assert!(l.tools > 10, "{l:?}");
        assert!(l.chars > 5_000, "{l:?}");
    }
    let groups: Vec<&str> = r.groups.iter().map(|g| g.group.as_str()).collect();
    for g in ["stage", "memory", "request", "persona", "now"] {
        assert!(groups.contains(&g), "{g} missing: {groups:?}");
    }
    // the biggest group comes first
    assert!(r.groups.windows(2).all(|w| w[0].chars >= w[1].chars));
    let text = tempo_context::text(&r);
    eprintln!("{text}");
    assert!(text.contains("Werkzeuge des Kerns (Spur main"), "{text}");
    assert!(text.contains("keine Auskunft des Denkers"), "{text}");
    assert!(text.contains("noch keine gemessene Runde"), "{text}");

    let _ = stop_tx.send(());
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task).await;
}
