//! Tempo: `tools/list` of the core's MCP endpoint follows the lane in its URL (`?lane=…`), as
//! the lane rules (`lanes.toml`, `hub::lane_policy`) allow; no lane: everything.

use archentic_core::{Config, Server};
use rmcp::{ServiceExt, transport::StreamableHttpClientTransport};

async fn names(url: String) -> Vec<String> {
    let client = ().serve(StreamableHttpClientTransport::from_uri(url.clone())).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    // the size of the list as the model sees it (`cargo test -- --nocapture`)
    let chars = serde_json::to_string(&tools).unwrap().chars().count();
    eprintln!("{url}: {} tools, {chars} chars", tools.len());
    let mut names: Vec<String> = tools.into_iter().map(|t| t.name.to_string()).collect();
    names.sort();
    let _ = client.cancel().await;
    names
}

#[tokio::test]
async fn tools_list_per_lane() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::defaults();
    config.addr = "127.0.0.1:0".parse().unwrap();
    config.socket = dir.path().join("core.sock");
    config.data_dir = dir.path().join("data");
    config.cache_dir = dir.path().join("cache");
    config.config_dir = dir.path().join("config");
    config.snapshots = false; // never snapper in tests
    config.modules_dir = None;
    std::fs::create_dir_all(&config.config_dir).unwrap();
    let server = Server::bind(config.clone()).await.unwrap();
    let addr = server.local_addr();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(server.serve(async move {
        let _ = stop_rx.await;
    }));
    let has = |list: &[String], t: &str| list.iter().any(|n| n == t);

    let all = names(format!("http://{addr}/mcp")).await;
    let main = names(format!("http://{addr}/mcp?lane=main")).await;
    let background = names(format!("http://{addr}/mcp?lane=background&request_id=r1")).await;
    let dream = names(format!("http://{addr}/mcp?lane=dream&turn_id=d1")).await;

    assert!(has(&all, "dream_report") && has(&all, "stage_show"));
    assert_eq!(main.len(), all.len() - 1, "main: all but dream_report");
    assert!(!has(&main, "dream_report"));
    assert!(has(&dream, "dream_report") && has(&dream, "memory_update"));
    for t in [
        "stage_show",
        "persona_create",
        "lanes_set",
        "settings",
        "dream_accept",
    ] {
        assert!(!has(&dream, t), "{t} in the dream: {dream:?}");
        assert!(
            !has(&background, t),
            "{t} in the background: {background:?}"
        );
    }
    assert!(has(&background, "request_update") && !has(&background, "dream_report"));
    assert!(dream.len() < main.len() / 2 && background.len() < main.len() / 2);

    // lanes.toml widens the background's list (read when a session lists its tools)
    std::fs::write(
        config.config_dir.join("lanes.toml"),
        "[background]\ncore_tools = [\"stage_show\"]\n",
    )
    .unwrap();
    let wider = names(format!("http://{addr}/mcp?lane=background")).await;
    assert!(has(&wider, "stage_show"), "{wider:?}");
    assert_eq!(wider.len(), background.len() + 1);

    let _ = stop_tx.send(());
    let _ = server_task.await;
}
