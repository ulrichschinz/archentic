//! The documents MCP server end to end, in a temp dir, with fake browser and fake CUPS programs
//! (nothing is ever printed). One opt-in test uses the real browser for a PDF:
//! `cargo test -p archentic-capability-documents -- --ignored real_browser_pdf`.

use std::{collections::HashMap, os::unix::fs::PermissionsExt, path::Path, time::Instant};

use archentic_documents::{Server, config::Config};
use rmcp::{
    ServiceExt,
    model::CallToolRequestParams,
    service::{RoleClient, RunningService},
    transport::StreamableHttpClientTransport,
};
use serde_json::json;
use tokio::sync::oneshot;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A temp dir with `docs/`, `bin/` (fake programs) and `sbin/`.
struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["docs", "bin", "sbin"] {
            std::fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        let root = dir.path().display();
        // a browser that writes a tiny PDF to --print-to-pdf=… and logs its arguments
        script(
            &dir.path().join("bin/brave"),
            &format!(
                r#"echo "$@" >> "{root}/browser.log"
for a in "$@"; do case "$a" in --print-to-pdf=*) printf '%%PDF-1.4 fake\n' > "${{a#--print-to-pdf=}}" ;; esac; done"#
            ),
        );
        Self { dir }
    }

    fn p(&self, s: &str) -> String {
        self.dir.path().join(s).display().to_string()
    }

    /// Fake CUPS: `lpstat` answers from files, `lp` logs instead of printing.
    fn cups(&self, scheduler: bool, printers: &[&str], default: Option<&str>) {
        let root = self.dir.path().display();
        std::fs::write(self.dir.path().join("sbin/cupsd"), "").unwrap();
        let r = if scheduler {
            "echo 'scheduler is running'"
        } else {
            "echo 'scheduler is not running'"
        };
        let e = printers.join("\n");
        let d = match default {
            Some(d) => format!("echo 'system default destination: {d}'"),
            None => "echo 'no system default destination'".into(),
        };
        script(
            &self.dir.path().join("bin/lpstat"),
            &format!(
                "case \"$1\" in -r) {r} ;; -e) printf '%s\\n' '{e}' | sed '/^$/d' ;; -d) {d} ;; esac"
            ),
        );
        script(
            &self.dir.path().join("bin/lp"),
            &format!("echo \"$@\" >> \"{root}/lp.log\"; echo 'request id is Laser-7 (1 file(s))'"),
        );
    }

    fn config(&self) -> Config {
        let env: HashMap<&str, String> = [
            ("HOME", self.p("home")),
            ("ARCHENTIC_DOCUMENTS_DIR", self.p("docs")),
            ("ARCHENTIC_DOCUMENTS_PATH", self.p("bin")),
            ("ARCHENTIC_DOCUMENTS_SBIN", self.p("sbin")),
            ("ARCHENTIC_DOCUMENTS_CONFIG", self.p("documents.toml")),
        ]
        .into();
        Config::from_lookup(|k| env.get(k).cloned(), Some("127.0.0.1:0".into())).unwrap()
    }

    fn read(&self, s: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(s)).unwrap_or_default()
    }
}

struct Running {
    client: RunningService<RoleClient, ()>,
    stop: Option<oneshot::Sender<()>>,
}

impl Running {
    async fn start(config: Config) -> Self {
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
        Self {
            client,
            stop: Some(tx),
        }
    }

    /// Calls a tool; returns (is_error, text).
    async fn call(&self, tool: &'static str, args: serde_json::Value) -> (bool, String) {
        let mut p = CallToolRequestParams::new(tool);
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

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

fn id_of(text: &str) -> String {
    text.split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';')
        .to_string()
}

const LETTER: &str = "Sehr geehrte Damen und Herren,\n\nbei mir hat sich nichts geändert.\n\nHochachtungsvoll\n\nEmma Beispiel\n";

async fn create_letter(r: &Running) -> String {
    let (err, text) = r
        .call(
            "create",
            json!({
                "kind": "letter",
                "title": "Antwort an die Krankenkasse",
                "body": LETTER,
                "sender": "Emma Beispiel\nGartenweg 3\n90402 Nürnberg",
                "recipient": "Krankenkasse Mittelfranken\nPostfach 12 34\n90001 Nürnberg",
                "subject": "Ihr Schreiben zur Rente",
                "date": "2026-12-02"
            }),
        )
        .await;
    assert!(!err, "{text}");
    id_of(&text)
}

#[tokio::test]
async fn write_change_and_list_a_letter() {
    let fake = Fake::new();
    let r = Running::start(fake.config()).await;
    let mut names: Vec<String> = r
        .client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["create", "edit", "get", "list", "pdf", "print", "replace"]
    );

    let (err, text) = r.call("list", json!({})).await;
    assert!(!err && text.starts_with("no documents yet"), "{text}");

    let id = create_letter(&r).await;
    assert!(id.ends_with("-antwort-an-die-krankenkasse"), "{id}");
    let html_path = fake.dir.path().join(format!("docs/{id}.html"));
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("2. Dezember 2026") && html.contains("Hochachtungsvoll"));
    let md = fake.read(&format!("docs/{id}.md"));
    assert!(md.starts_with("+++\nkind = \"letter\""), "{md}");

    let (err, text) = r.call("get", json!({"id": id})).await;
    assert!(!err, "{text}");
    assert!(text.contains("recipient: Krankenkasse Mittelfranken / Postfach 12 34"));
    assert!(text.contains(&format!("html: {}", html_path.display())));
    assert!(text.contains("--- text ---\nSehr geehrte"));

    // "Das Hochachtungsvoll mach weg."
    let (err, text) = r
        .call(
            "edit",
            json!({"id": id, "old": "Hochachtungsvoll", "new": "Mit freundlichen Grüßen"}),
        )
        .await;
    assert!(!err, "{text}");
    assert!(text.contains("changed parts: p-"), "{text}");
    assert!(
        !fake
            .read(&format!("docs/{id}.html"))
            .contains("Hochachtungsvoll")
    );

    let (err, text) = r
        .call(
            "edit",
            json!({"id": id, "old": "Hochachtungsvoll", "new": "x"}),
        )
        .await;
    assert!(err && text.contains("does not occur"), "{text}");

    let (err, text) = r
        .call("replace", json!({"id": id, "body": "Alles neu.\n"}))
        .await;
    assert!(!err, "{text}");
    assert!(
        fake.read(&format!("docs/{id}.md"))
            .ends_with("+++\n\nAlles neu.\n")
    );

    let (err, text) = r
        .call(
            "create",
            json!({"kind": "text", "title": "Einkaufszettel", "body": "- Milch\n- Brot\n"}),
        )
        .await;
    assert!(!err, "{text}");
    let (_, text) = r.call("list", json!({})).await;
    assert!(text.starts_with("2 documents"), "{text}");
    assert!(text.contains("letter \"Antwort an die Krankenkasse\", to Krankenkasse Mittelfranken"));
    assert!(text.contains("text \"Einkaufszettel\""));

    let (err, text) = r.call("get", json!({"id": "../../etc/passwd"})).await;
    assert!(err && text.contains("not a document id"), "{text}");
}

#[tokio::test]
async fn pdf_with_its_own_browser_profile() {
    let fake = Fake::new();
    let r = Running::start(fake.config()).await;
    let id = create_letter(&r).await;
    let (err, text) = r.call("pdf", json!({"id": id})).await;
    assert!(!err, "{text}");
    assert!(text.starts_with("PDF written:"), "{text}");
    assert!(fake.read(&format!("docs/{id}.pdf")).starts_with("%PDF"));
    let log = fake.read("browser.log");
    assert!(log.contains("--headless=new"), "{log}");
    assert!(log.contains("--user-data-dir=/") && log.contains("archentic-documents-pdf-"));
    assert!(log.contains(&format!(
        "file://{}/docs/{id}.html",
        fake.dir.path().display()
    )));

    // no browser at all
    std::fs::remove_file(fake.dir.path().join("bin/brave")).unwrap();
    let (err, text) = r.call("pdf", json!({"id": id})).await;
    assert!(err && text.contains("no browser"), "{text}");
}

#[tokio::test]
async fn printing_says_what_is_missing() {
    let fake = Fake::new();
    let r = Running::start(fake.config()).await;
    let id = create_letter(&r).await;

    // nothing at all (as on machine today)
    let (err, text) = r.call("print", json!({"id": id})).await;
    assert!(err, "{text}");
    assert!(
        text.contains("no printing system: CUPS is not installed")
            && text.contains("no printer configured"),
        "{text}"
    );
    assert!(text.contains(".pdf."), "the PDF is made anyway: {text}");
    assert!(fake.read(&format!("docs/{id}.pdf")).starts_with("%PDF"));

    // installed, scheduler off
    fake.cups(false, &[], None);
    let (err, text) = r.call("print", json!({"id": id})).await;
    assert!(err && text.contains("scheduler is not running"), "{text}");

    // running, no printer
    fake.cups(true, &[], None);
    let (err, text) = r.call("print", json!({"id": id})).await;
    assert!(err && text.contains("no printer is configured"), "{text}");

    // two printers, no default: name one
    fake.cups(true, &["Laser", "Tinte"], None);
    let (err, text) = r.call("print", json!({"id": id})).await;
    assert!(err && text.contains("name one of: Laser, Tinte"), "{text}");
    let (err, text) = r.call("print", json!({"id": id, "printer": "Fax"})).await;
    assert!(
        err && text.contains("there is no printer \"Fax\""),
        "{text}"
    );
    assert_eq!(fake.read("lp.log"), "");

    // ready: the fake lp gets the PDF
    let (err, text) = r.call("print", json!({"id": id, "printer": "laser"})).await;
    assert!(!err, "{text}");
    assert!(
        text.contains("sent to printer Laser: request id is Laser-7"),
        "{text}"
    );
    let lp = fake.read("lp.log");
    assert!(
        lp.starts_with("-d Laser -t Antwort an die Krankenkasse -- "),
        "{lp}"
    );
    assert!(lp.trim_end().ends_with(&format!("docs/{id}.pdf")), "{lp}");
    // the PDF was current, so it was not made again
    assert_eq!(fake.read("browser.log").lines().count(), 1);
}

/// The real browser (the first of `BROWSERS` installed, or `ARCHENTIC_DOCUMENTS_BROWSER`),
/// opt-in: `cargo test -p archentic-capability-documents -- --ignored real_browser_pdf`.
/// Prints the time it took.
#[tokio::test]
#[ignore]
async fn real_browser_pdf() {
    let fake = Fake::new();
    let mut config = fake.config();
    config.search_path = std::env::var("PATH").unwrap();
    config.pdf_browser = std::env::var("ARCHENTIC_DOCUMENTS_BROWSER").ok();
    let r = Running::start(config).await;
    let id = create_letter(&r).await;
    let started = Instant::now();
    let (err, text) = r.call("pdf", json!({"id": id})).await;
    let took = started.elapsed();
    assert!(!err, "{text}");
    let pdf = std::fs::read(fake.dir.path().join(format!("docs/{id}.pdf"))).unwrap();
    assert!(pdf.starts_with(b"%PDF"));
    eprintln!(
        "real browser pdf: {} bytes in {:.2} s ({text})",
        pdf.len(),
        took.as_secs_f32()
    );
    if let Ok(keep) = std::env::var("ARCHENTIC_KEEP_PDF") {
        // for looking at the layout: the PDF and its HTML page
        std::fs::write(&keep, &pdf).unwrap();
        let html = fake.dir.path().join(format!("docs/{id}.html"));
        std::fs::copy(html, Path::new(&keep).with_extension("html")).unwrap();
    }
}
