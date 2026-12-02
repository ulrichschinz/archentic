//! The documents folder: `<id>.md` (the person's file), `<id>.html` (rendered after every
//! change), `<id>.pdf` (on request). Writes are atomic (temp file + rename), so the core's
//! mtime watcher sees one change per edit and never a half-written page.

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::{
    document::{Document, Header, replace_once, slug, valid_id},
    render,
};

pub struct Store {
    dir: PathBuf,
    /// One change at a time.
    lock: Mutex<()>,
}

/// One entry of [`Store::list`].
#[derive(Debug, Clone)]
pub struct Summary {
    pub id: String,
    pub header: Header,
    pub modified: Option<SystemTime>,
    pub has_pdf: bool,
}

/// What a change did.
#[derive(Debug, Clone)]
pub struct Changed {
    pub id: String,
    pub html: PathBuf,
    /// Ids of the `.part` elements that are new or different (see `render`).
    pub parts: Vec<String>,
}

fn mtime(p: &Path) -> Option<SystemTime> {
    p.metadata().and_then(|m| m.modified()).ok()
}

/// Write `text` to `path` through a temp file in the same folder.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// `id` → (`data-hash` by part id), from a rendered page.
fn part_hashes(html: &str) -> Vec<(String, String)> {
    html.split("class=\"part ")
        .skip(1)
        .filter_map(|s| {
            let id = s.split("id=\"").nth(1)?.split('"').next()?;
            let h = s.split("data-hash=\"").nth(1)?.split('"').next()?;
            Some((id.to_string(), h.to_string()))
        })
        .collect()
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            lock: Mutex::new(()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, id: &str, ext: &str) -> PathBuf {
        self.dir.join(format!("{id}.{ext}"))
    }

    pub fn md_path(&self, id: &str) -> PathBuf {
        self.file(id, "md")
    }

    pub fn html_path(&self, id: &str) -> PathBuf {
        self.file(id, "html")
    }

    pub fn pdf_path(&self, id: &str) -> PathBuf {
        self.file(id, "pdf")
    }

    fn check_id(&self, id: &str) -> Result<(), String> {
        if !valid_id(id) {
            return Err(format!(
                "{id:?} is not a document id (ids look like 2026-12-02-antwort-krankenkasse; \
                 documents_list shows them)"
            ));
        }
        if !self.md_path(id).exists() {
            return Err(format!(
                "there is no document {id:?} (documents_list shows the existing ones)"
            ));
        }
        Ok(())
    }

    /// Read and parse `<id>.md`.
    pub fn load(&self, id: &str) -> Result<Document, String> {
        self.check_id(id)?;
        let path = self.md_path(id);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Document::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Render `<id>.html` again if `<id>.md` is newer (the person edited it by hand) or it is
    /// missing. Returns the HTML path.
    pub async fn fresh_html(&self, id: &str) -> Result<PathBuf, String> {
        let _guard = self.lock.lock().await;
        let html = self.html_path(id);
        let md = self.md_path(id);
        if mtime(&html).is_none() || mtime(&md) > mtime(&html) {
            let doc = self.load(id)?;
            write_atomic(&html, &render::render(id, &doc))?;
        }
        Ok(html)
    }

    /// At start: bring every outdated HTML file up to date. Returns how many were rendered.
    pub async fn refresh_all(&self) -> usize {
        let mut n = 0;
        for s in self.list().await.unwrap_or_default() {
            let html = self.html_path(&s.id);
            if mtime(&html).is_none() || mtime(&self.md_path(&s.id)) > mtime(&html) {
                match self.fresh_html(&s.id).await {
                    Ok(_) => n += 1,
                    Err(e) => warn!(id = s.id, "cannot render: {e}"),
                }
            }
        }
        n
    }

    /// All documents, the most recently changed first. Unreadable files are skipped (logged).
    pub async fn list(&self) -> Result<Vec<Summary>, String> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("cannot read {}: {e}", self.dir.display())),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(id) = name.strip_suffix(".md") else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            match self.load(id) {
                Ok(doc) => out.push(Summary {
                    id: id.to_string(),
                    header: doc.header,
                    modified: mtime(&entry.path()),
                    has_pdf: self.pdf_path(id).exists(),
                }),
                Err(e) => warn!("skipping {name}: {e}"),
            }
        }
        out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    /// Write the document and its HTML; returns the parts that changed against `before`.
    fn save(&self, id: &str, doc: &Document, before: Option<&str>) -> Result<Changed, String> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| format!("cannot create {}: {e}", self.dir.display()))?;
        let html = render::render(id, doc);
        write_atomic(&self.md_path(id), &doc.to_text())?;
        write_atomic(&self.html_path(id), &html)?;
        let old = before.map(part_hashes).unwrap_or_default();
        let parts = part_hashes(&html)
            .into_iter()
            .filter(|p| !old.contains(p))
            .map(|(id, _)| id)
            .collect();
        Ok(Changed {
            id: id.to_string(),
            html: self.html_path(id),
            parts,
        })
    }

    /// A new document. The id is `<date>-<slug of the title>`, made unique with `-2`, `-3`, …
    pub async fn create(&self, header: Header, body: &str, today: &str) -> Result<Changed, String> {
        if header.title.trim().is_empty() {
            return Err("the title is empty".into());
        }
        let _guard = self.lock.lock().await;
        let base = format!("{today}-{}", slug(&header.title));
        let mut id = base.clone();
        let mut n = 1;
        while self.md_path(&id).exists() {
            n += 1;
            id = format!("{base}-{n}");
        }
        let doc = Document {
            header,
            body: body.to_string(),
        };
        let changed = self.save(&id, &doc, None)?;
        info!(id, "document created");
        Ok(changed)
    }

    /// Replace the exactly once occurring `old` with `new` anywhere in the file (text or
    /// header fields such as the recipient).
    pub async fn edit(&self, id: &str, old: &str, new: &str) -> Result<Changed, String> {
        let _guard = self.lock.lock().await;
        self.check_id(id)?;
        let path = self.md_path(id);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let doc = Document::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        // match against the normalized form the module writes, so header escapes line up
        let normalized = doc.to_text();
        let source = if text.contains(old) {
            &text
        } else {
            &normalized
        };
        let edited = replace_once(source, old, new)?;
        let new_doc = Document::parse(&edited)
            .map_err(|e| format!("the edit would break the document header ({e}); not changed"))?;
        let before = render::render(id, &doc);
        let changed = self.save(id, &new_doc, Some(&before))?;
        info!(id, parts = ?changed.parts, "document edited");
        Ok(changed)
    }

    /// Replace the whole text, the header stays.
    pub async fn replace(&self, id: &str, body: &str) -> Result<Changed, String> {
        let _guard = self.lock.lock().await;
        let mut doc = self.load(id)?;
        let before = render::render(id, &doc);
        doc.body = body.to_string();
        let changed = self.save(id, &doc, Some(&before))?;
        info!(id, parts = ?changed.parts, "document replaced");
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Kind;

    fn header() -> Header {
        Header {
            kind: Kind::Letter,
            title: "Antwort an die Krankenkasse".into(),
            sender: Some("Emma\nGartenweg 3".into()),
            recipient: Some("Krankenkasse\nPostfach 1".into()),
            date: Some("2026-12-02".into()),
            subject: Some("Rente".into()),
        }
    }

    const BODY: &str = "Sehr geehrte Damen und Herren,\n\nes hat sich nichts geändert.\n\nHochachtungsvoll\n\nEmma\n";

    #[tokio::test]
    async fn create_edit_replace_list() {
        let tmp = tempfile::tempdir().unwrap();
        let s = Store::new(tmp.path().join("documents"));
        assert!(s.list().await.unwrap().is_empty());
        let c = s.create(header(), BODY, "2026-12-02").await.unwrap();
        assert_eq!(c.id, "2026-12-02-antwort-an-die-krankenkasse");
        let html = std::fs::read_to_string(&c.html).unwrap();
        assert!(html.contains("Hochachtungsvoll"));
        let c2 = s.create(header(), BODY, "2026-12-02").await.unwrap();
        assert_eq!(c2.id, "2026-12-02-antwort-an-die-krankenkasse-2");

        let e = s
            .edit(&c.id, "Hochachtungsvoll", "Mit freundlichen Grüßen")
            .await
            .unwrap();
        assert_eq!(e.parts.len(), 1, "{:?}", e.parts);
        assert!(e.parts[0].starts_with("p-"));
        let md = std::fs::read_to_string(s.md_path(&c.id)).unwrap();
        assert!(!md.contains("Hochachtungsvoll") && md.contains("Mit freundlichen Grüßen"));
        let html = std::fs::read_to_string(&c.html).unwrap();
        assert!(html.contains(&format!("id=\"{}\"", e.parts[0])));

        // header fields can be edited too; the change is reported as such
        let e = s.edit(&c.id, "Postfach 1", "Postfach 99").await.unwrap();
        assert_eq!(e.parts, vec!["recipient"]);

        // ambiguous and missing text, broken header
        let err = s.edit(&c.id, "e", "x").await.unwrap_err();
        assert!(err.contains("times"), "{err}");
        let err = s.edit(&c.id, "Tschüss", "x").await.unwrap_err();
        assert!(err.contains("does not occur"), "{err}");
        let err = s
            .edit(&c.id, "kind = \"letter\"", "kind = \"poem\"")
            .await
            .unwrap_err();
        assert!(err.contains("not changed"), "{err}");
        let err = s.edit("nope", "a", "b").await.unwrap_err();
        assert!(err.contains("no document"), "{err}");
        let err = s.edit("../etc/passwd", "a", "b").await.unwrap_err();
        assert!(err.contains("not a document id"), "{err}");

        let r = s.replace(&c.id, "Neu.\n").await.unwrap();
        assert!(!r.parts.is_empty());
        let doc = s.load(&c.id).unwrap();
        assert_eq!(doc.body, "Neu.\n");
        assert_eq!(
            doc.header.recipient.as_deref(),
            Some("Krankenkasse\nPostfach 99")
        );

        let l = s.list().await.unwrap();
        assert_eq!(l.len(), 2);
        // no temp files are left behind
        let names: Vec<_> = std::fs::read_dir(s.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(names.iter().all(|n| !n.starts_with('.')), "{names:?}");
    }

    #[tokio::test]
    async fn hand_edits_are_rendered_again() {
        let tmp = tempfile::tempdir().unwrap();
        let s = Store::new(tmp.path().to_path_buf());
        let c = s.create(header(), BODY, "2026-12-02").await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let md = std::fs::read_to_string(s.md_path(&c.id)).unwrap();
        std::fs::write(s.md_path(&c.id), md.replace("Emma\n", "Emma B.\n")).unwrap();
        assert_eq!(s.refresh_all().await, 1);
        let html = std::fs::read_to_string(&c.html).unwrap();
        assert!(html.contains("Emma B."));
        assert_eq!(s.refresh_all().await, 0);
        std::fs::remove_file(&c.html).unwrap();
        s.fresh_html(&c.id).await.unwrap();
        assert!(c.html.exists());
    }
}
