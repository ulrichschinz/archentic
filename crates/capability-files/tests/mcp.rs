//! The files MCP server end to end against a temp tree with JPEGs whose EXIF date is written
//! in the test itself.

use std::{
    collections::HashMap,
    fs::File,
    path::Path,
    time::{Duration, SystemTime},
};

use archentic_files::{
    Server,
    config::Config,
    exifdate::{minimal_jpeg, stamp_jpeg},
};
use chrono::NaiveDateTime;
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::StreamableHttpClientTransport,
};
use serde_json::json;
use tokio::sync::oneshot;

fn photo(path: &Path, taken: Option<&str>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let j = minimal_jpeg(640, 480);
    let j = match taken {
        Some(t) => stamp_jpeg(
            &j,
            NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S").unwrap(),
        )
        .unwrap(),
        None => j,
    };
    std::fs::write(path, j).unwrap();
}

fn touch(path: &Path, mtime: SystemTime) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"%PDF-1.4\n").unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
}

struct Running {
    client: RunningService<RoleClient, ()>,
    _stop: oneshot::Sender<()>,
}

impl Running {
    async fn start(home: &Path) -> Self {
        let h = home.display().to_string();
        let env: HashMap<&str, String> = [
            ("HOME", h.clone()),
            ("ARCHENTIC_FILES_CONFIG", format!("{h}/files.toml")),
            ("ARCHENTIC_FILES_GUARDIAN", format!("{h}/guardian.toml")),
        ]
        .into();
        let config = Config::from_lookup(|k| env.get(k).cloned(), Some("127.0.0.1:0".into()));
        let server = Server::bind(config).await.unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(server.serve(async move {
            let _ = rx.await;
        }));
        let client = ()
            .serve(StreamableHttpClientTransport::from_uri(format!(
                "http://{addr}/mcp"
            )))
            .await
            .expect("mcp client connects");
        Self { client, _stop: tx }
    }

    async fn find(&self, args: serde_json::Value) -> (bool, String) {
        let mut p = CallToolRequestParams::new("find");
        if let serde_json::Value::Object(map) = args {
            p = p.with_arguments(map);
        }
        let r = self.client.call_tool(p).await.expect("tool call");
        let text = r
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        (r.is_error.unwrap_or(false), text)
    }
}

/// The paths in the answer, in order, relative to `home`.
fn paths(text: &str, home: &Path) -> Vec<String> {
    let prefix = format!("{}/", home.display());
    text.lines()
        .filter_map(|l| l.rsplit(" | ").next())
        .filter_map(|p| p.strip_prefix(&prefix))
        .map(str::to_string)
        .collect()
}

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let h = dir.path();
    // six Christmas photos over two years, four decoys
    photo(&h.join("Bilder/Fest/a.jpg"), Some("2025-12-24 18:00:00"));
    photo(&h.join("Bilder/Fest/b.jpg"), Some("2025-12-25 10:00:00"));
    photo(&h.join("Bilder/Fest/c.JPG"), Some("2025-12-26 23:59:59"));
    photo(&h.join("Bilder/2024/d.jpg"), Some("2024-12-24 17:00:00"));
    photo(&h.join("Bilder/2024/e.jpeg"), Some("2024-12-25 09:00:00"));
    photo(&h.join("Downloads/f.jpg"), Some("2023-12-26 12:00:00"));
    photo(
        &h.join("Bilder/Fest/decoy1.jpg"),
        Some("2025-12-23 23:59:59"),
    );
    photo(
        &h.join("Bilder/Fest/decoy2.jpg"),
        Some("2025-12-27 00:00:00"),
    );
    photo(&h.join("Bilder/decoy3.jpg"), Some("2025-11-24 12:00:00"));
    photo(&h.join("Bilder/decoy4.jpg"), Some("2025-01-25 12:00:00"));
    // never searched: hidden, secrets, guardian's secret_dirs, excluded
    photo(
        &h.join("Bilder/.thumbnails/x.jpg"),
        Some("2025-12-24 12:00:00"),
    );
    photo(&h.join("Bilder/secrets/x.jpg"), Some("2025-12-24 12:00:00"));
    photo(&h.join("Bilder/privat/x.jpg"), Some("2025-12-24 12:00:00"));
    photo(
        &h.join("Bilder/Papierkorb/x.jpg"),
        Some("2025-12-24 12:00:00"),
    );
    photo(&h.join("Bilder/.x.jpg"), Some("2025-12-24 12:00:00"));
    // outside the search folders
    photo(&h.join("other/x.jpg"), Some("2025-12-24 12:00:00"));
    std::os::unix::fs::symlink(h.join("other"), h.join("Bilder/link")).unwrap();
    // a photo without EXIF counts by its modification time (12:00 UTC, before 18:00 local in
    // any European zone), documents too
    photo(&h.join("Schreibtisch/scan.jpg"), None);
    let christmas = SystemTime::UNIX_EPOCH + Duration::from_secs(1_766_577_600); // 2025-12-24 12:00 UTC
    File::options()
        .write(true)
        .open(h.join("Schreibtisch/scan.jpg"))
        .unwrap()
        .set_modified(christmas)
        .unwrap();
    touch(&h.join("Dokumente/Grüße an Oma.pdf"), christmas);
    touch(
        &h.join("Dokumente/Rente/Antwort_Krankenkasse.docx"),
        christmas,
    );
    std::fs::write(
        h.join("guardian.toml"),
        format!("secret_dirs = [\"{}/Bilder/privat\"]\n", h.display()),
    )
    .unwrap();
    std::fs::write(
        h.join("files.toml"),
        "exclude = [\"~/Bilder/Papierkorb\"]\n",
    )
    .unwrap();
    dir
}

#[tokio::test]
async fn christmas_photos_every_year_sorted_by_date() {
    let dir = tree();
    let h = dir.path();
    let run = Running::start(h).await;
    let (err, text) = run
        .find(
            json!({"kind": "photo", "from": "2025-12-24", "to": "2025-12-26", "every_year": true}),
        )
        .await;
    assert!(!err, "{text}");
    assert_eq!(
        paths(&text, h),
        [
            "Downloads/f.jpg",
            "Bilder/2024/d.jpg",
            "Bilder/2024/e.jpeg",
            "Schreibtisch/scan.jpg",
            "Bilder/Fest/a.jpg",
            "Bilder/Fest/b.jpg",
            "Bilder/Fest/c.JPG",
        ],
        "{text}"
    );
    assert!(text.starts_with("7 matching file(s)"), "{text}");
    assert!(text.contains("2025-12-24 18:00 | photo | "), "{text}");
    assert!(text.contains("| 640×480 |"), "{text}");
    assert!(text.contains("(file date, no EXIF)"), "{text}");
    assert!(!text.contains("x.jpg"), "{text}");

    // one year only, with a limit
    let (_, text) = run
        .find(json!({"kind": "photo", "from": "2025-12-24", "to": "2025-12-26", "limit": 2}))
        .await;
    assert!(
        text.starts_with("4 matching file(s), showing the first 2"),
        "{text}"
    );
    assert_eq!(
        paths(&text, h),
        ["Schreibtisch/scan.jpg", "Bilder/Fest/a.jpg"]
    );
}

#[tokio::test]
async fn names_are_matched_tolerantly() {
    let dir = tree();
    let h = dir.path();
    let run = Running::start(h).await;
    let (_, text) = run.find(json!({"query": "gruesse OMA"})).await;
    assert_eq!(paths(&text, h), ["Dokumente/Grüße an Oma.pdf"], "{text}");
    let (_, text) = run
        .find(json!({"query": "rente krankenkasse", "kind": "document"}))
        .await;
    assert_eq!(
        paths(&text, h),
        ["Dokumente/Rente/Antwort_Krankenkasse.docx"],
        "{text}"
    );
    let (_, text) = run.find(json!({"query": "fest", "kind": "document"})).await;
    assert!(text.starts_with("No matching files."), "{text}");
    let (_, text) = run.find(json!({"query": "decoy"})).await;
    assert_eq!(paths(&text, h).len(), 4, "{text}");
}

#[tokio::test]
async fn roots_come_from_files_toml_and_bad_input_is_explained() {
    let dir = tree();
    let h = dir.path();
    std::fs::write(
        h.join("files.toml"),
        "roots = [\"~/Downloads\", \"~/gibtsnicht\"]\n",
    )
    .unwrap();
    let run = Running::start(h).await;
    let (_, text) = run.find(json!({"kind": "photo"})).await;
    assert_eq!(paths(&text, h), ["Downloads/f.jpg"], "{text}");
    assert!(!text.contains("gibtsnicht"), "{text}");

    let (err, text) = run.find(json!({"from": "Weihnachten"})).await;
    assert!(err);
    assert!(text.contains("YYYY-MM-DD"), "{text}");
    let (err, text) = run
        .find(json!({"from": "2025-12-26", "to": "2025-12-24"}))
        .await;
    assert!(err, "{text}");
}
