//! One card of the Mappe as a file: `proposals/YYYY-MM-DD-slug.md` in the cockpit.
//!
//! The format follows the cockpit's conventions (flat YAML frontmatter, German text, chronicle
//! newest at the bottom) and the step 8 contract:
//!
//! ~~~text
//! ---
//! type: proposal
//! title: "Stundensatz 2027: Option 1 annehmen?"
//! status: open
//! date: 2026-12-05
//! agent: archy
//! kind: entscheidung
//! source: decisions/2026-12-02-preise-2027-anpassen.md
//! origin: internal
//! action: decision.mark
//! reversible: window
//! expires: 2026-12-12
//! round: 0
//! data_class: confidential
//! ---
//!
//! # Stundensatz 2027: Option 1 annehmen?
//!
//! **Frage:** Soll der Stundensatz ab 01.01.2027 auf 74 € steigen?
//!
//! **Kontext:** Holz ist teurer geworden. Die Empfehlung in der Entscheidung ist Option 1.
//!
//! **Bei Ja:** Die Entscheidung steht danach auf „entschieden“, mit Option 1 und dem Datum.
//!
//! ## Vorschau
//!
//! > Entscheidung: Option 1 (Stundensatz 74 € ab 01.01.2027)
//!
//! ## Nutzlast
//!
//! ```json
//! {
//!   "path": "decisions/2026-12-02-preise-2027-anpassen.md",
//!   "choice": "Option 1: Stundensatz 74 € ab 01.01.2027"
//! }
//! ```
//!
//! ## Antworten
//!
//! - 05.12.2026 06:31 — vorgelegt von archy (Morgenlauf)
//! - 05.12.2026 08:02 — Ja (Bühne, Klick)
//! - 05.12.2026 08:02 — erledigt: Die Entscheidung steht auf entschieden.
//! ~~~
//!
//! Cards of other agents are read the same way; what they lack (a payload, a known action) only
//! means the core carries nothing out for them. Changing a card rewrites only its `status:` line
//! and appends to `## Antworten`; everything else stays as its author wrote it.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// `type` of a card.
pub const TYPE: &str = "proposal";

/// The heading of the payload section.
const PAYLOAD_HEADING: &str = "## Nutzlast";
const PREVIEW_HEADING: &str = "## Vorschau";
const ANSWERS_HEADING: &str = "## Antworten";

/// Status of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Status {
    Open,
    Approved,
    Rejected,
    Revise,
    Done,
    Failed,
    Expired,
}

impl Status {
    pub const ALL: [Status; 7] = [
        Status::Open,
        Status::Approved,
        Status::Rejected,
        Status::Revise,
        Status::Done,
        Status::Failed,
        Status::Expired,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Approved => "approved",
            Status::Rejected => "rejected",
            Status::Revise => "revise",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Expired => "expired",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|x| x.as_str() == s.trim())
    }

    /// German, for the person.
    pub fn german(self) -> &'static str {
        match self {
            Status::Open => "offen",
            Status::Approved => "angenommen",
            Status::Rejected => "abgelehnt",
            Status::Revise => "wird überarbeitet",
            Status::Done => "erledigt",
            Status::Failed => "fehlgeschlagen",
            Status::Expired => "verfallen",
        }
    }
}

/// The kinds of cards (the first four from the morning run, `regel`/`faehigkeit` from the
/// dream, `freigabe` from the guardian's `propose`, `sicherheit` from the nightly security look).
pub const KINDS: [&str; 8] = [
    "klaeren",
    "entscheidung",
    "durchsehen",
    "eingang",
    "regel",
    "faehigkeit",
    "freigabe",
    "sicherheit",
];

/// German name of a kind.
pub fn kind_german(kind: &str) -> &str {
    match kind {
        "klaeren" => "Klären",
        "entscheidung" => "Entscheidung",
        "durchsehen" => "Durchsehen",
        "eingang" => "Eingang",
        "regel" => "Regel",
        "faehigkeit" => "Fähigkeit",
        "freigabe" => "Freigabe",
        "sicherheit" => "Sicherheit",
        other => other,
    }
}

/// Where a card's content came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// From the person's own files and Archy's own work.
    Internal,
    /// Built from a foreign text (a letter in `inbox/`, a web page, a mail): it may only file
    /// things away and touch runway.
    External,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Internal => "internal",
            Origin::External => "external",
        }
    }

    pub fn parse(s: &str) -> Self {
        // anything not clearly internal counts as external: the stricter rule
        if s.trim() == "internal" {
            Origin::Internal
        } else {
            Origin::External
        }
    }
}

/// A card read from its file.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// File name without `.md`.
    pub id: String,
    pub path: PathBuf,
    pub title: String,
    pub status: Status,
    pub date: String,
    pub agent: String,
    pub kind: String,
    pub source: String,
    pub origin: Origin,
    pub action: String,
    pub reversible: String,
    pub expires: Option<String>,
    pub data_class: String,
    /// How often it was reworked after „Anders“ (0 = first version).
    pub round: u32,
    /// The card this one reworks (after „Anders“).
    pub revises: Option<String>,
    pub question: String,
    pub context: String,
    pub if_yes: String,
    pub preview: String,
    /// The payload; `None` when the card has none or it is no JSON object.
    pub payload: Option<Value>,
    /// Lines of `## Antworten` (without the leading `- `).
    pub chronicle: Vec<String>,
}

impl Card {
    /// The card's payload as canonical JSON (what the person saw is what runs: compared before
    /// carrying it out).
    pub fn payload_key(&self) -> String {
        format!(
            "{}|{}",
            self.action,
            self.payload
                .as_ref()
                .map(|p| p.to_string())
                .unwrap_or_default()
        )
    }

    /// The question to show: the `**Frage:**` line, else the title.
    pub fn shown_question(&self) -> &str {
        if self.question.trim().is_empty() {
            &self.title
        } else {
            &self.question
        }
    }
}

/// What a new card says (written by [`render`]).
#[derive(Debug, Clone, PartialEq)]
pub struct NewCard {
    pub title: String,
    pub agent: String,
    pub kind: String,
    pub source: String,
    pub origin: Origin,
    pub action: String,
    pub reversible: String,
    pub expires: Option<String>,
    pub data_class: String,
    pub round: u32,
    pub revises: Option<String>,
    pub question: String,
    pub context: String,
    pub if_yes: String,
    pub preview: String,
    pub payload: Value,
    /// The first chronicle line („vorgelegt von archy (Morgenlauf)“), without date.
    pub laid_by: String,
}

/// Parse flat frontmatter (`key: value`, values may be quoted); `None` without one.
pub fn frontmatter(text: &str) -> Option<(Vec<(String, String)>, &str)> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let mut out = Vec::new();
    for line in rest[..end].lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        let v = v
            .strip_prefix('"')
            .and_then(|x| x.strip_suffix('"'))
            .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
            .unwrap_or(v);
        out.push((k.trim().to_string(), v.to_string()));
    }
    let body = &rest[end + 4..];
    let body = body.strip_prefix('\n').unwrap_or(body);
    Some((out, body))
}

fn get<'a>(meta: &'a [(String, String)], key: &str) -> Option<&'a str> {
    meta.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.trim().is_empty())
}

/// Read a card from its text. `Err` if it is no card (no frontmatter, other `type`).
pub fn parse(path: &Path, text: &str) -> Result<Card, String> {
    let (meta, body) = frontmatter(text).ok_or("no frontmatter")?;
    if get(&meta, "type") != Some(TYPE) {
        return Err(format!(
            "type is {:?}, not {TYPE}",
            get(&meta, "type").unwrap_or("")
        ));
    }
    let id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let status = get(&meta, "status")
        .and_then(Status::parse)
        .unwrap_or(Status::Open);
    let mut card = Card {
        id,
        path: path.to_path_buf(),
        title: get(&meta, "title").unwrap_or("").to_string(),
        status,
        date: get(&meta, "date").unwrap_or("").to_string(),
        agent: get(&meta, "agent").unwrap_or("unbekannt").to_string(),
        kind: get(&meta, "kind").unwrap_or("").to_string(),
        source: get(&meta, "source").unwrap_or("").to_string(),
        origin: Origin::parse(get(&meta, "origin").unwrap_or("external")),
        action: get(&meta, "action").unwrap_or("").to_string(),
        reversible: get(&meta, "reversible").unwrap_or("").to_string(),
        expires: get(&meta, "expires").map(str::to_string),
        data_class: get(&meta, "data_class").unwrap_or("internal").to_string(),
        round: get(&meta, "round")
            .and_then(|r| r.parse().ok())
            .unwrap_or(0),
        revises: get(&meta, "revises").map(str::to_string),
        question: String::new(),
        context: String::new(),
        if_yes: String::new(),
        preview: String::new(),
        payload: None,
        chronicle: Vec::new(),
    };
    parse_body(body, &mut card);
    Ok(card)
}

fn parse_body(body: &str, card: &mut Card) {
    #[derive(PartialEq)]
    enum Part {
        Top,
        Preview,
        Payload,
        Answers,
        Other,
    }
    let mut part = Part::Top;
    let mut preview = Vec::new();
    let mut in_fence = false;
    let mut payload = String::new();
    let mut payload_done = false;
    // a paragraph field continues on the following lines until an empty line
    let mut field: Option<&'static str> = None;
    for line in body.lines() {
        let t = line.trim_end();
        if !in_fence && t.starts_with("## ") {
            field = None;
            part = match t {
                PREVIEW_HEADING => Part::Preview,
                PAYLOAD_HEADING => Part::Payload,
                ANSWERS_HEADING => Part::Answers,
                _ => Part::Other,
            };
            continue;
        }
        match part {
            Part::Top => {
                let lead = [
                    ("**Frage:**", "question"),
                    ("**Kontext:**", "context"),
                    ("**Bei Ja:**", "if_yes"),
                ]
                .into_iter()
                .find_map(|(p, f)| t.strip_prefix(p).map(|rest| (rest.trim(), f)));
                if let Some((rest, f)) = lead {
                    field = Some(f);
                    set_field(card, f, rest.to_string());
                } else if t.trim().is_empty() {
                    field = None;
                } else if let Some(f) = field {
                    let old = field_value(card, f);
                    set_field(card, f, format!("{old} {}", t.trim()).trim().to_string());
                }
            }
            Part::Preview => {
                let l = t
                    .strip_prefix("> ")
                    .or_else(|| t.strip_prefix('>'))
                    .unwrap_or(t);
                preview.push(l.to_string());
            }
            Part::Payload => {
                if payload_done {
                    continue;
                }
                if t.trim_start().starts_with("```") {
                    if in_fence {
                        in_fence = false;
                        payload_done = true;
                    } else {
                        in_fence = true;
                    }
                    continue;
                }
                if in_fence {
                    payload.push_str(line);
                    payload.push('\n');
                }
            }
            Part::Answers => {
                if let Some(entry) = t.strip_prefix("- ") {
                    card.chronicle.push(entry.trim().to_string());
                } else if !t.trim().is_empty()
                    && let Some(last) = card.chronicle.last_mut()
                {
                    last.push(' ');
                    last.push_str(t.trim());
                }
            }
            Part::Other => {}
        }
    }
    card.preview = preview.join("\n").trim().to_string();
    card.payload = serde_json::from_str::<Value>(payload.trim())
        .ok()
        .filter(Value::is_object);
}

fn field_value(card: &Card, f: &str) -> String {
    match f {
        "question" => card.question.clone(),
        "context" => card.context.clone(),
        _ => card.if_yes.clone(),
    }
}

fn set_field(card: &mut Card, f: &str, v: String) {
    match f {
        "question" => card.question = v,
        "context" => card.context = v,
        _ => card.if_yes = v,
    }
}

/// One line of flat frontmatter: no quotes inside, no line breaks.
fn flat(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
        .replace('"', "”")
        .trim()
        .to_string()
}

/// Free text in the body: one paragraph, no Markdown links (the cockpit's `tools/mgmt check`
/// would follow them from `proposals/`), no headings.
pub fn paragraph(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    no_links(&one)
}

/// `[x](y)` → `[x] (y)`: links in free text are not followed from the card's folder.
pub fn no_links(s: &str) -> String {
    s.replace("](", "] (")
}

/// The text of a new card. `date` is the card's date (`YYYY-MM-DD`), `stamp` the first
/// chronicle entry's time (`05.12.2026 06:31`).
pub fn render(c: &NewCard, date: &str, stamp: &str) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("type: {TYPE}\n"));
    out.push_str(&format!("title: \"{}\"\n", flat(&c.title)));
    out.push_str("status: open\n");
    out.push_str(&format!("date: {date}\n"));
    out.push_str(&format!("agent: {}\n", flat(&c.agent)));
    out.push_str(&format!("kind: {}\n", flat(&c.kind)));
    out.push_str(&format!("source: \"{}\"\n", flat(&c.source)));
    out.push_str(&format!("origin: {}\n", c.origin.as_str()));
    out.push_str(&format!("action: {}\n", flat(&c.action)));
    out.push_str(&format!("reversible: {}\n", flat(&c.reversible)));
    if let Some(e) = &c.expires {
        out.push_str(&format!("expires: {}\n", flat(e)));
    }
    out.push_str(&format!("round: {}\n", c.round));
    if let Some(r) = &c.revises {
        out.push_str(&format!("revises: {}\n", flat(r)));
    }
    out.push_str(&format!("data_class: {}\n", flat(&c.data_class)));
    out.push_str("---\n\n");
    out.push_str(&format!("# {}\n\n", paragraph(&c.title)));
    out.push_str(&format!("**Frage:** {}\n\n", paragraph(&c.question)));
    out.push_str(&format!("**Kontext:** {}\n\n", paragraph(&c.context)));
    out.push_str(&format!("**Bei Ja:** {}\n\n", paragraph(&c.if_yes)));
    out.push_str(PREVIEW_HEADING);
    out.push_str("\n\n");
    let preview = no_links(c.preview.trim());
    if preview.is_empty() {
        out.push_str("> (keine)\n");
    } else {
        for line in preview.lines() {
            if line.trim().is_empty() {
                out.push_str(">\n");
            } else {
                out.push_str(&format!("> {line}\n"));
            }
        }
    }
    out.push('\n');
    out.push_str(PAYLOAD_HEADING);
    out.push_str("\n\n```json\n");
    let json = serde_json::to_string_pretty(&c.payload).unwrap_or_else(|_| "{}".into());
    // a fence inside the JSON would end the block early
    out.push_str(&json.replace("```", "`\\u0060`"));
    out.push_str("\n```\n\n");
    out.push_str(ANSWERS_HEADING);
    out.push_str("\n\n");
    out.push_str(&format!("- {stamp} — {}\n", paragraph(&c.laid_by)));
    out
}

/// The text with `status:` set and `lines` appended to `## Antworten` (the section is added at
/// the end if the card has none). Everything else stays as it was.
pub fn with_status(text: &str, status: Status, lines: &[String]) -> Result<String, String> {
    let rest = text.strip_prefix("---\n").ok_or("no frontmatter")?;
    let end = rest.find("\n---").ok_or("frontmatter not closed")?;
    let head = &rest[..end];
    let tail = &rest[end..];
    let mut found = false;
    let mut new_head: Vec<String> = head
        .lines()
        .map(|l| {
            if !found && l.split_once(':').is_some_and(|(k, _)| k.trim() == "status") {
                found = true;
                format!("status: {}", status.as_str())
            } else {
                l.to_string()
            }
        })
        .collect();
    if !found {
        new_head.push(format!("status: {}", status.as_str()));
    }
    let mut out = format!("---\n{}{}", new_head.join("\n"), tail);
    if !lines.is_empty() {
        if !out.lines().any(|l| l.trim_end() == ANSWERS_HEADING) {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
            out.push_str(ANSWERS_HEADING);
            out.push_str("\n\n");
        }
        if !out.ends_with('\n') {
            out.push('\n');
        }
        for l in lines {
            out.push_str(&format!("- {}\n", paragraph(l)));
        }
    }
    Ok(out)
}

/// `Stundensatz für 2027 anpassen?` → `stundensatz-fuer-2027-anpassen` (as `tools/mgmt`).
pub fn slugify(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut t = String::new();
    for ch in lower.chars() {
        match ch {
            'ä' => t.push_str("ae"),
            'ö' => t.push_str("oe"),
            'ü' => t.push_str("ue"),
            'ß' => t.push_str("ss"),
            c if c.is_ascii_alphanumeric() => t.push(c),
            _ => t.push('-'),
        }
    }
    let mut slug = String::new();
    for part in t.split('-').filter(|p| !p.is_empty()) {
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(part);
    }
    let cut: String = slug.chars().take(60).collect();
    let cut = cut.trim_matches('-').to_string();
    if cut.is_empty() {
        "ohne-titel".into()
    } else {
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn sample() -> NewCard {
        NewCard {
            title: "Stundensatz 2027: Option 1 \"annehmen\"?".into(),
            agent: "archy".into(),
            kind: "entscheidung".into(),
            source: "decisions/2026-12-02-preise-2027-anpassen.md".into(),
            origin: Origin::Internal,
            action: "decision.mark".into(),
            reversible: "window".into(),
            expires: Some("2026-12-12".into()),
            data_class: "confidential".into(),
            round: 0,
            revises: None,
            question: "Soll der Stundensatz\nab 01.01.2027 auf 74 € steigen?".into(),
            context: "Holz ist teurer. Siehe [Café](../contacts/x.md).".into(),
            if_yes: "Die Entscheidung steht danach auf entschieden.".into(),
            preview: "Entscheidung: Option 1\n## keine Überschrift\n\n```\nx\n```".into(),
            payload: json!({"path": "decisions/2026-12-02-preise-2027-anpassen.md",
                            "choice": "Option 1 ```"}),
            laid_by: "vorgelegt von archy (Morgenlauf)".into(),
        }
    }

    #[test]
    fn render_and_parse_round_trip() {
        let c = sample();
        let text = render(&c, "2026-12-05", "05.12.2026 06:31");
        assert!(text.starts_with("---\ntype: proposal\n"));
        assert!(text.contains("title: \"Stundensatz 2027: Option 1 ”annehmen”?\"\n"));
        assert!(!text.contains("](../"), "{text}");
        let card = parse(Path::new("/x/proposals/2026-12-05-stundensatz.md"), &text).unwrap();
        assert_eq!(card.id, "2026-12-05-stundensatz");
        assert_eq!(card.status, Status::Open);
        assert_eq!(card.kind, "entscheidung");
        assert_eq!(card.origin, Origin::Internal);
        assert_eq!(card.action, "decision.mark");
        assert_eq!(card.expires.as_deref(), Some("2026-12-12"));
        assert_eq!(card.data_class, "confidential");
        assert_eq!(
            card.question,
            "Soll der Stundensatz ab 01.01.2027 auf 74 € steigen?"
        );
        assert!(card.context.starts_with("Holz ist teurer."));
        assert_eq!(card.payload, Some(c.payload.clone()));
        assert!(card.preview.contains("## keine Überschrift"));
        assert_eq!(
            card.chronicle,
            vec!["05.12.2026 06:31 — vorgelegt von archy (Morgenlauf)".to_string()]
        );
    }

    #[test]
    fn status_and_chronicle_change_only_their_lines() {
        let text = render(&sample(), "2026-12-05", "05.12.2026 06:31");
        let new = with_status(
            &text,
            Status::Done,
            &["05.12.2026 08:02 — Ja (Bühne, Klick)".into()],
        )
        .unwrap();
        let card = parse(Path::new("/x/a.md"), &new).unwrap();
        assert_eq!(card.status, Status::Done);
        assert_eq!(card.chronicle.len(), 2);
        assert_eq!(new.matches("status:").count(), 1);
        // the rest is untouched
        assert_eq!(
            new.replace("status: done", "status: open")
                .replace("- 05.12.2026 08:02 — Ja (Bühne, Klick)\n", ""),
            text
        );
    }

    #[test]
    fn a_foreign_card_without_payload_or_answers() {
        let text = "---\ntype: proposal\ntitle: \"Rechnung bezahlen?\"\nstatus: open\nagent: claude-code\nkind: freigabe\n---\n\nIrgendein Text.\n";
        let card = parse(Path::new("/x/p.md"), text).unwrap();
        assert_eq!(card.payload, None);
        assert_eq!(card.origin, Origin::External, "no origin: the stricter one");
        assert_eq!(card.shown_question(), "Rechnung bezahlen?");
        let new = with_status(text, Status::Rejected, &["Nein".into()]).unwrap();
        assert!(
            new.ends_with("Irgendein Text.\n\n## Antworten\n\n- Nein\n"),
            "{new}"
        );
        assert!(parse(Path::new("/x/n.md"), "---\ntype: note\n---\n").is_err());
    }

    #[test]
    fn slugs() {
        assert_eq!(
            slugify("Stundensatz für 2027 anpassen?"),
            "stundensatz-fuer-2027-anpassen"
        );
        assert_eq!(slugify("??"), "ohne-titel");
        assert!(slugify(&"a".repeat(100)).len() <= 60);
    }
}
