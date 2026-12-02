//! The standalone HTML of a document (`<id>.html`): the core shows it as a `document` card on
//! the stage, Brave prints it to PDF.
//!
//! Letters follow DIN 5008 loosely (form B): letterhead with the sender at the top right, the
//! address field with a one-line return address above the recipient, the date on the right, the
//! subject in bold, then the text. Large clear type on screen, 12 pt on paper.
//!
//! Highlighting changes: every part that can change (sender, recipient, date, subject, title and
//! each top-level Markdown block) is an element with class `part`, an `id` and a `data-hash` of
//! its source text. Body blocks are named after their content (`p-<hash>`), so an unchanged
//! paragraph keeps its id across edits and a changed one gets a new id. A page that shows the
//! document again can highlight every `.part` whose id is new or whose `data-hash` changed. The
//! document does that itself, too: a small inline script remembers the hashes per document in
//! `sessionStorage` and marks changed parts with the class `changed` for about two seconds
//! (nothing is marked on the first view).

use std::fmt::Write as _;

use chrono::{Datelike, NaiveDate};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};

use crate::document::{Document, Kind};

/// Escape text for HTML element content and attribute values.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// FNV-1a, 32 bit, as 8 hex digits: short, stable across builds and machines.
pub fn hash(s: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.trim().bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08x}")
}

const MONTHS: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

/// `2026-12-02` → `2. Dezember 2026`; anything else stays as written.
pub fn german_date(date: &str) -> String {
    match NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d") {
        Ok(d) => format!("{}. {} {}", d.day(), MONTHS[d.month0() as usize], d.year()),
        Err(_) => date.trim().to_string(),
    }
}

/// Markdown to HTML. Raw HTML in the Markdown is shown as text, never interpreted (the page is
/// served from the core's origin). Pictures become their alt text: a letter has none, and an
/// `![](https://…)` would load from outside (or embed a local file into the PDF) without asking.
fn markdown(md: &str) -> String {
    let events = Parser::new_ext(md, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES)
        .filter_map(|e| match e {
            Event::Html(t) | Event::InlineHtml(t) => Some(Event::Text(t)),
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => None,
            e => Some(e),
        });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

/// The top-level blocks of a Markdown text (paragraphs, lists, headings, …) as source slices.
pub fn blocks(md: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (event, range) in Parser::new_ext(md, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(_) => {
                if depth == 0 {
                    start = range.start;
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    out.push(&md[start..range.end]);
                }
            }
            // a top-level rule or HTML block without Start/End
            _ if depth == 0 => out.push(&md[range]),
            _ => {}
        }
    }
    out
}

/// One `.part` element.
fn part(out: &mut String, tag: &str, class: &str, id: &str, source: &str, inner: &str) {
    let _ = writeln!(
        out,
        "<{tag} class=\"part {class}\" id=\"{id}\" data-hash=\"{}\">{inner}</{tag}>",
        hash(source)
    );
}

fn lines_html(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(esc)
        .collect::<Vec<_>>()
        .join("<br>")
}

/// The body blocks with content-named ids.
fn body_html(md: &str) -> String {
    let mut out = String::new();
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    for (i, block) in blocks(md).into_iter().enumerate() {
        let h = hash(block);
        let n = seen.entry(h.clone()).or_default();
        *n += 1;
        let id = if *n == 1 {
            format!("p-{h}")
        } else {
            format!("p-{h}-{n}")
        };
        let _ = writeln!(
            out,
            "<div class=\"part block\" id=\"{id}\" data-hash=\"{h}\" data-index=\"{i}\">{}</div>",
            markdown(block).trim_end()
        );
    }
    out
}

/// The whole standalone page.
pub fn render(id: &str, doc: &Document) -> String {
    let h = &doc.header;
    let mut main = String::new();
    match h.kind {
        Kind::Letter => {
            main.push_str("<article class=\"paper letter\">\n");
            if let Some(sender) = h.sender.as_deref().filter(|s| !s.trim().is_empty()) {
                part(
                    &mut main,
                    "header",
                    "letterhead",
                    "sender",
                    sender,
                    &lines_html(sender),
                );
            } else {
                main.push_str("<header class=\"letterhead\"></header>\n");
            }
            main.push_str("<div class=\"address-row\">\n<div class=\"address-field\">\n");
            if let Some(sender) = h.sender.as_deref().filter(|s| !s.trim().is_empty()) {
                let one_line = sender
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let _ = writeln!(main, "<div class=\"return-line\">{}</div>", esc(&one_line));
            }
            let recipient = h.recipient.as_deref().unwrap_or("");
            part(
                &mut main,
                "address",
                "recipient",
                "recipient",
                recipient,
                &lines_html(recipient),
            );
            main.push_str("</div>\n");
            let date = h.date.as_deref().unwrap_or("");
            part(
                &mut main,
                "div",
                "info",
                "date",
                date,
                &esc(&german_date(date)),
            );
            main.push_str("</div>\n");
            if let Some(subject) = h.subject.as_deref().filter(|s| !s.trim().is_empty()) {
                part(
                    &mut main,
                    "h1",
                    "subject",
                    "subject",
                    subject,
                    &esc(subject),
                );
            }
        }
        Kind::Text => {
            main.push_str("<article class=\"paper text\">\n");
            part(&mut main, "h1", "title", "title", &h.title, &esc(&h.title));
        }
    }
    main.push_str("<div class=\"body\">\n");
    main.push_str(&body_html(&doc.body));
    main.push_str("</div>\n</article>\n");
    format!(
        "<!DOCTYPE html>\n<html lang=\"de\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"archentic-document\" content=\"{id}\">\n\
         <title>{title}</title>\n<style>\n{CSS}</style>\n</head>\n<body>\n{main}\
         <script>\n{SCRIPT}</script>\n</body>\n</html>\n",
        id = esc(id),
        title = esc(&h.title),
    )
}

const CSS: &str = r#"@page { size: A4; margin: 0; }
:root { color-scheme: light; }
* { box-sizing: border-box; }
html { background: #e9e4d8; }
body {
  margin: 0;
  color: #1d1d1b;
  font-family: "Noto Sans", "Source Sans 3", "DejaVu Sans", "Liberation Sans", Arial, sans-serif;
  font-size: clamp(22px, 2.4vw, 30px);
  line-height: 1.5;
}
.paper {
  background: #fff;
  max-width: 34em;
  margin: 1em auto;
  padding: 1.6em 1.8em 2.4em;
  box-shadow: 0 0.2em 1.2em rgba(0, 0, 0, 0.18);
}
.letterhead { text-align: right; min-height: 3em; margin-bottom: 1.2em; }
.address-row { display: flex; justify-content: space-between; align-items: flex-end; gap: 1em; }
.address-field { min-height: 6.5em; }
.return-line { font-size: 0.6em; text-decoration: underline; color: #444; margin-bottom: 0.4em; }
.recipient { font-style: normal; }
.info { white-space: nowrap; }
h1 { font-size: 1em; font-weight: 700; margin: 2em 0 1.2em; }
.text h1 { font-size: 1.4em; margin-top: 0.4em; }
.body p, .body ul, .body ol, .body h2, .body h3, .body table, .body blockquote { margin: 0 0 1em; }
.body h2 { font-size: 1.15em; }
.body h3 { font-size: 1em; }
.body table { border-collapse: collapse; }
.body td, .body th { border: 1px solid #999; padding: 0.2em 0.5em; }
.part { border-radius: 0.2em; transition: background-color 0.6s ease; }
.part.changed { background-color: #f6e7b0; }
@media print {
  html { background: #fff; }
  body { font-size: 12pt; line-height: 1.4; }
  .paper { box-shadow: none; max-width: none; margin: 0; padding: 0 20mm 20mm 25mm; }
  .letterhead { height: 27mm; padding-top: 10mm; margin: 0; font-size: 10pt; }
  .address-row { height: 45mm; align-items: flex-start; padding-top: 5mm; }
  .address-field { width: 85mm; min-height: 0; }
  .return-line { font-size: 7pt; }
  .info { padding-top: 5mm; }
  h1 { margin: 8.46mm 0 8.46mm; }
  .text { padding-top: 20mm; }
  .part.changed { background: none; }
}
"#;

/// Marks changed parts for about two seconds (see the module docs).
const SCRIPT: &str = r#"(function () {
  try {
    var meta = document.querySelector('meta[name="archentic-document"]');
    var key = "archentic-document:" + (meta ? meta.content : location.pathname);
    var now = {};
    document.querySelectorAll(".part[id]").forEach(function (el) { now[el.id] = el.dataset.hash; });
    var before = JSON.parse(sessionStorage.getItem(key) || "null");
    sessionStorage.setItem(key, JSON.stringify(now));
    if (!before) return;
    var first = null;
    document.querySelectorAll(".part[id]").forEach(function (el) {
      if (before[el.id] !== el.dataset.hash) {
        el.classList.add("changed");
        if (!first) first = el;
      }
    });
    if (first) first.scrollIntoView({ block: "center" });
    setTimeout(function () {
      document.querySelectorAll(".part.changed").forEach(function (el) { el.classList.remove("changed"); });
    }, 2000);
  } catch (e) { /* storage may be unavailable: then nothing is highlighted */ }
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Header;

    fn letter(body: &str) -> Document {
        Document {
            header: Header {
                kind: Kind::Letter,
                title: "Antwort".into(),
                sender: Some("Emma Beispiel\nGartenweg 3\n90402 Nürnberg".into()),
                recipient: Some("Krankenkasse <Mittelfranken>\nPostfach 1234".into()),
                date: Some("2026-12-02".into()),
                subject: Some("Ihr Schreiben vom 20. November".into()),
            },
            body: body.into(),
        }
    }

    #[test]
    fn dates_in_german() {
        assert_eq!(german_date("2026-12-02"), "2. Dezember 2026");
        assert_eq!(german_date("2026-03-15"), "15. März 2026");
        assert_eq!(german_date("Anfang Mai"), "Anfang Mai");
    }

    #[test]
    fn pictures_become_their_alt_text() {
        let html = markdown(
            "Hallo ![Logo](https://tracker.example/p?name=Emma) und ![](file:///etc/passwd) da",
        );
        assert!(!html.contains("<img"), "{html}");
        assert!(
            !html.contains("tracker.example") && !html.contains("file:"),
            "{html}"
        );
        assert!(html.contains("Hallo Logo und  da"), "{html}");
    }

    #[test]
    fn blocks_are_top_level() {
        let b = blocks(
            "Hallo,\n\n- a\n- b\n\n  weiter\n\n## Kopf\n\nText\nzweite Zeile\n\n---\n\nEnde",
        );
        assert_eq!(b.len(), 6, "{b:?}");
        assert!(b[1].starts_with("- a") && b[1].contains("weiter"));
        assert_eq!(b[3], "Text\nzweite Zeile\n");
    }

    #[test]
    fn letter_layout_and_escaping() {
        let html = render(
            "antwort",
            &letter(
                "Sehr geehrte Damen und Herren,\n\nText <script>x</script> **fett**\n\n<div>roh</div>\n\nHochachtungsvoll\n",
            ),
        );
        assert!(html.contains("&lt;div&gt;roh&lt;/div&gt;"));
        assert!(!html.contains("<div>roh"));
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<style>") && html.contains("@page"));
        assert!(html.contains("Emma Beispiel · Gartenweg 3 · 90402 Nürnberg"));
        assert!(html.contains("Krankenkasse &lt;Mittelfranken&gt;<br>Postfach 1234"));
        assert!(html.contains(">2. Dezember 2026</div>"));
        assert!(html.contains("<h1 class=\"part subject\" id=\"subject\""));
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt; <strong>fett</strong>"));
        assert!(!html.contains("<script>x"));
        assert_eq!(html.matches("class=\"part block\"").count(), 4);
    }

    #[test]
    fn unchanged_paragraphs_keep_their_ids() {
        let ids = |html: &str| -> Vec<String> {
            html.split("class=\"part block\" id=\"")
                .skip(1)
                .map(|s| s.split('"').next().unwrap().to_string())
                .collect()
        };
        let a = render(
            "x",
            &letter("Hallo,\n\nalles gleich.\n\nHochachtungsvoll\n\nEmma\n"),
        );
        let b = render(
            "x",
            &letter("Hallo,\n\nalles gleich.\n\nMit freundlichen Grüßen\n\nEmma\n"),
        );
        let (a, b) = (ids(&a), ids(&b));
        assert_eq!(a.len(), 4);
        assert_eq!(a[0], b[0]);
        assert_eq!(a[1], b[1]);
        assert_ne!(a[2], b[2]);
        assert_eq!(a[3], b[3]);
        // the same paragraph twice gets two ids
        let c = ids(&render("x", &letter("Ja.\n\nJa.\n")));
        assert_eq!(c.len(), 2);
        assert_ne!(c[0], c[1]);
    }

    #[test]
    fn text_documents_have_a_title() {
        let mut d = letter("- Milch\n- Brot\n");
        d.header.kind = Kind::Text;
        d.header.title = "Einkaufen".into();
        let html = render("einkaufen", &d);
        assert!(html.contains("id=\"title\""));
        assert!(html.contains(">Einkaufen</h1>"));
        assert!(!html.contains("id=\"recipient\""));
        assert!(html.contains("<li>Milch</li>"));
    }
}
