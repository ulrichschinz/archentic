//! The MCP tools of the documents module. The core offers them to the thinker as
//! `documents_<tool>`.

use std::{sync::Arc, time::SystemTime};

use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::{
    config::Config,
    document::{Header, Kind},
    output,
    store::{Changed, Store},
};

pub const SERVER_NAME: &str = "documents";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct IdArgs {
    /// Document id from documents_list or documents_create, e.g. `2026-12-02-antwort-krankenkasse`.
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CreateArgs {
    /// `letter` (DIN 5008 layout with sender, recipient, date, subject) or `text`.
    pub kind: Kind,
    /// Short title for lists and the file name, e.g. "Antwort an die Krankenkasse".
    pub title: String,
    /// The text in Markdown. For letters: salutation, paragraphs, closing and name, separated by
    /// blank lines ("Sehr geehrte Damen und Herren,\n\n…\n\nMit freundlichen Grüßen\n\nEmma
    /// Beispiel"). Not the address or subject, those have their own fields.
    pub body: String,
    /// Letters: sender address, one line per row ("Emma Beispiel\nGartenweg 3\n90402 Nürnberg").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// Letters: recipient address, one line per row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    /// Letters: subject line, without "Betreff:".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Letters: date as `YYYY-MM-DD`; default today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct EditArgs {
    pub id: String,
    /// Exact text to replace; it must occur exactly once in the document (body or header, e.g.
    /// a recipient line). Include a few neighbouring words if it is short.
    pub old: String,
    /// Replacement; empty removes the text.
    pub new: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReplaceArgs {
    pub id: String,
    /// The whole new text in Markdown; sender, recipient, date and subject stay.
    pub body: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PrintArgs {
    pub id: String,
    /// Printer name; default: the default printer (or the only one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printer: Option<String>,
}

#[derive(Clone)]
pub struct DocumentsMcp {
    store: Arc<Store>,
    config: Arc<Config>,
    tool_router: ToolRouter<Self>,
}

fn logged(tool: &str, r: Result<String, String>) -> Result<String, String> {
    match &r {
        Ok(_) => info!(tool, ok = true, "tool done"),
        Err(e) => warn!(tool, ok = false, error = %e, "tool done"),
    }
    r
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn when(t: Option<SystemTime>) -> String {
    t.map(|t| {
        chrono::DateTime::<chrono::Local>::from(t)
            .format("%Y-%m-%d %H:%M")
            .to_string()
    })
    .unwrap_or_else(|| "?".into())
}

fn changed_text(what: &str, c: &Changed) -> String {
    let parts = if c.parts.is_empty() {
        "nothing visible changed".to_string()
    } else {
        format!("changed parts: {}", c.parts.join(", "))
    };
    format!(
        "{what} {id}; {parts}.\nhtml: {html}\nShow it as a `document` card with this html path; \
         a card already on the stage reloads by itself and highlights the change.",
        id = c.id,
        html = c.html.display()
    )
}

#[tool_router]
impl DocumentsMcp {
    pub fn new(store: Arc<Store>, config: Arc<Config>) -> Self {
        Self {
            store,
            config,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "List the person's documents (letters and texts), most recently changed first: id, kind, title, recipient/subject, last change, whether a PDF exists. Read-only."
    )]
    async fn list(&self) -> Result<String, String> {
        let r = async {
            let list = self.store.list().await?;
            if list.is_empty() {
                return Ok(format!(
                    "no documents yet (folder {})",
                    self.store.dir().display()
                ));
            }
            let mut out = format!(
                "{} documents in {}:\n",
                list.len(),
                self.store.dir().display()
            );
            for s in list {
                let to = s
                    .header
                    .recipient
                    .as_deref()
                    .and_then(|r| r.lines().next())
                    .map(|r| format!(", to {r}"))
                    .unwrap_or_default();
                let subject = s
                    .header
                    .subject
                    .as_deref()
                    .map(|r| format!(", subject \"{r}\""))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- {id}: {kind} \"{title}\"{to}{subject}, changed {when}{pdf}\n",
                    id = s.id,
                    kind = s.header.kind,
                    title = s.header.title,
                    when = when(s.modified),
                    pdf = if s.has_pdf { ", PDF" } else { "" },
                ));
            }
            Ok(out)
        }
        .await;
        logged("documents_list", r)
    }

    #[tool(
        description = "Read one document: header (kind, title, sender, recipient, date, subject), the Markdown text, and the paths of its .md, .html (for a `document` stage card) and .pdf. Read-only."
    )]
    async fn get(&self, Parameters(a): Parameters<IdArgs>) -> Result<String, String> {
        let r = async {
            let doc = self.store.load(&a.id)?;
            let html = self.store.fresh_html(&a.id).await?;
            let h = &doc.header;
            let mut out = format!("id: {}\nkind: {}\ntitle: {}\n", a.id, h.kind, h.title);
            for (k, v) in [
                ("sender", &h.sender),
                ("recipient", &h.recipient),
                ("date", &h.date),
                ("subject", &h.subject),
            ] {
                if let Some(v) = v {
                    out.push_str(&format!("{k}: {}\n", v.replace('\n', " / ")));
                }
            }
            let pdf = self.store.pdf_path(&a.id);
            out.push_str(&format!(
                "md: {}\nhtml: {}\npdf: {}\n--- text ---\n{}",
                self.store.md_path(&a.id).display(),
                html.display(),
                if pdf.exists() {
                    pdf.display().to_string()
                } else {
                    "(none yet, documents_pdf makes one)".into()
                },
                doc.body
            ));
            Ok(out)
        }
        .await;
        logged("documents_get", r)
    }

    #[tool(
        description = "Write a new document: a letter (kind `letter`, laid out after DIN 5008 with sender, recipient, date and subject) or a text (kind `text`). Saved as Markdown in the person's documents folder, with an HTML page to show as a `document` card on the stage. Returns the id and the html path."
    )]
    async fn create(&self, Parameters(a): Parameters<CreateArgs>) -> Result<String, String> {
        let letter = a.kind == Kind::Letter;
        let header = Header {
            kind: a.kind,
            title: a.title.trim().to_string(),
            sender: a.sender,
            recipient: a.recipient,
            date: a.date.or_else(|| letter.then(today)),
            subject: a.subject,
        };
        let r = self
            .store
            .create(header, &a.body, &today())
            .await
            .map(|c| changed_text("created", &c));
        logged("documents_create", r)
    }

    #[tool(
        description = "Change a document by replacing a piece of text that occurs exactly once (body or header, e.g. the closing \"Hochachtungsvoll\" or a recipient line) with new text; empty `new` removes it. Prefer this over documents_replace for small changes: the person sees on the stage exactly which line changed."
    )]
    async fn edit(&self, Parameters(a): Parameters<EditArgs>) -> Result<String, String> {
        let r = self
            .store
            .edit(&a.id, &a.old, &a.new)
            .await
            .map(|c| changed_text("changed", &c));
        logged("documents_edit", r)
    }

    #[tool(
        description = "Replace the whole text of a document (sender, recipient, date and subject stay). For a complete rewrite; small changes go better with documents_edit."
    )]
    async fn replace(&self, Parameters(a): Parameters<ReplaceArgs>) -> Result<String, String> {
        let r = self
            .store
            .replace(&a.id, &a.body)
            .await
            .map(|c| changed_text("replaced the text of", &c));
        logged("documents_replace", r)
    }

    #[tool(
        description = "Make a PDF of a document (<id>.pdf next to it, A4), e.g. to print it or send it. Uses a headless browser with its own empty profile; takes a few seconds."
    )]
    async fn pdf(&self, Parameters(a): Parameters<IdArgs>) -> Result<String, String> {
        let r = self.make_pdf(&a.id).await.map(|(pdf, took)| {
            format!(
                "PDF written: {} ({:.1} s)",
                pdf.display(),
                took.as_secs_f32()
            )
        });
        logged("documents_pdf", r)
    }

    #[tool(
        description = "Print a document on paper with lp (CUPS); makes the PDF first if needed. If there is no printing system or no printer, the answer says exactly what is missing and changes nothing; setting that up is a separate job."
    )]
    async fn print(&self, Parameters(a): Parameters<PrintArgs>) -> Result<String, String> {
        let r = async {
            let doc = self.store.load(&a.id)?;
            let (pdf, _) = self.make_pdf_if_needed(&a.id).await?;
            output::print_pdf(&self.config, &pdf, &doc.header.title, a.printer.as_deref()).await
        }
        .await;
        logged("documents_print", r)
    }
}

impl DocumentsMcp {
    async fn make_pdf(
        &self,
        id: &str,
    ) -> Result<(std::path::PathBuf, std::time::Duration), String> {
        let html = self.store.fresh_html(id).await?;
        let pdf = self.store.pdf_path(id);
        let took = output::html_to_pdf(&self.config, &html, &pdf).await?;
        Ok((pdf, took))
    }

    /// The PDF, made again if it is missing or older than the document.
    async fn make_pdf_if_needed(
        &self,
        id: &str,
    ) -> Result<(std::path::PathBuf, std::time::Duration), String> {
        let html = self.store.fresh_html(id).await?;
        let pdf = self.store.pdf_path(id);
        let m = |p: &std::path::Path| p.metadata().and_then(|m| m.modified()).ok();
        if m(&pdf).is_some() && m(&pdf) >= m(&html) {
            return Ok((pdf, std::time::Duration::ZERO));
        }
        self.make_pdf(id).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DocumentsMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, VERSION))
            .with_instructions(
                "The person's documents: letters and texts as Markdown files, each with an HTML \
                 page for the stage (`document` card), PDF and printing. Write German documents \
                 for the person; tool answers are English notes for you.",
            )
    }
}

/// The tower service mounted at `/mcp`.
pub fn service(
    store: Arc<Store>,
    config: Arc<Config>,
    shutdown: CancellationToken,
) -> StreamableHttpService<DocumentsMcp, LocalSessionManager> {
    StreamableHttpService::new(
        move || Ok(DocumentsMcp::new(store.clone(), config.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(shutdown),
    )
}
