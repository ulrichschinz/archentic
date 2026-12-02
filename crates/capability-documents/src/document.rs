//! One document: a Markdown file with a TOML header between `+++` lines.
//!
//! ```text
//! +++
//! kind = "letter"
//! title = "Antwort an die Krankenkasse"
//! sender = "Emma Beispiel\nGartenweg 3\n90402 Nürnberg"
//! recipient = "Krankenkasse Mittelfranken\nPostfach 12 34\n90001 Nürnberg"
//! date = "2026-12-02"
//! subject = "Ihr Schreiben vom 20. November 2026"
//! +++
//!
//! Sehr geehrte Damen und Herren,
//!
//! …
//! ```
//!
//! The file belongs to the person and stays readable without archentic.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What kind of document it is; letters get the letter layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A letter after DIN 5008: sender, recipient, date, subject, then the text.
    Letter,
    /// A plain text with a title (note, list, notice).
    #[default]
    Text,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Letter => "letter",
            Kind::Text => "text",
        })
    }
}

/// The TOML header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Header {
    #[serde(default)]
    pub kind: Kind,
    pub title: String,
    /// Sender address, one line per row (letters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// Recipient address, one line per row (letters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    /// `YYYY-MM-DD` (shown as „2. Dezember 2026“) or free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub header: Header,
    /// Markdown.
    pub body: String,
}

const FENCE: &str = "+++";

impl Document {
    /// Parse the file text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let rest = text
            .strip_prefix(FENCE)
            .and_then(|r| r.strip_prefix('\n').or_else(|| r.strip_prefix("\r\n")))
            .ok_or("the document does not start with a +++ header")?;
        let end = rest
            .match_indices(FENCE)
            .find(|(i, _)| *i == 0 || rest[..*i].ends_with('\n'))
            .map(|(i, _)| i)
            .ok_or("the +++ header is not closed")?;
        let header: Header =
            toml::from_str(&rest[..end]).map_err(|e| format!("invalid header: {e}"))?;
        if header.title.trim().is_empty() {
            return Err("the header has no title".into());
        }
        let body = rest[end + FENCE.len()..]
            .trim_start_matches(['\r', '\n'])
            .to_string();
        Ok(Self { header, body })
    }

    /// The file text.
    pub fn to_text(&self) -> String {
        let header = toml::to_string(&self.header).expect("header serializes");
        let mut body = self.body.trim_end().to_string();
        body.push('\n');
        format!("{FENCE}\n{header}{FENCE}\n\n{body}")
    }
}

/// Replace `old` with `new` in `text`, where `old` must occur exactly once.
pub fn replace_once(text: &str, old: &str, new: &str) -> Result<String, String> {
    if old.is_empty() {
        return Err("`old` is empty; give the exact text to replace".into());
    }
    let count = text.matches(old).count();
    match count {
        1 => Ok(text.replacen(old, new, 1)),
        0 => Err(format!(
            "the text {old:?} does not occur in the document (call documents_get for the exact \
             wording, including line breaks)"
        )),
        n => Err(format!(
            "the text {old:?} occurs {n} times in the document; include more of the surrounding \
             words so it is unique"
        )),
    }
}

/// A file name part from a title: lower case ASCII, umlauts spelled out, `-` between words.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        let piece: &str = match c {
            'ä' => "ae",
            'ö' => "oe",
            'ü' => "ue",
            'ß' => "ss",
            'é' | 'è' | 'ê' => "e",
            'á' | 'à' | 'â' => "a",
            c if c.is_ascii_alphanumeric() => {
                out.push(c);
                continue;
            }
            _ => "-",
        };
        out.push_str(piece);
    }
    let mut s = String::new();
    for part in out.split('-').filter(|p| !p.is_empty()) {
        if !s.is_empty() {
            s.push('-');
        }
        s.push_str(part);
        if s.len() >= 48 {
            break;
        }
    }
    if s.is_empty() { "dokument".into() } else { s }
}

/// Ids are file names without extension: `a-z`, `0-9` and `-`, nothing else (no paths).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: &str = "+++\nkind = \"letter\"\ntitle = \"Antwort\"\nsender = \"Emma\\nGartenweg 3\"\ndate = \"2026-12-02\"\n+++\n\nSehr geehrte Damen und Herren,\n\nes hat sich nichts geändert.\n\nHochachtungsvoll\n\nEmma\n";

    #[test]
    fn parses_and_writes_back() {
        let d = Document::parse(LETTER).unwrap();
        assert_eq!(d.header.kind, Kind::Letter);
        assert_eq!(d.header.sender.as_deref(), Some("Emma\nGartenweg 3"));
        assert_eq!(d.header.recipient, None);
        assert!(d.body.starts_with("Sehr geehrte"));
        let again = Document::parse(&d.to_text()).unwrap();
        assert_eq!(again, d);
    }

    #[test]
    fn bad_headers_are_explained() {
        assert!(Document::parse("hallo").unwrap_err().contains("+++"));
        assert!(
            Document::parse("+++\ntitle = \"x\"\n")
                .unwrap_err()
                .contains("not closed")
        );
        assert!(
            Document::parse("+++\nkind = \"poem\"\ntitle = \"x\"\n+++\n")
                .unwrap_err()
                .contains("invalid header")
        );
        assert!(
            Document::parse("+++\ntitle = \" \"\n+++\n")
                .unwrap_err()
                .contains("no title")
        );
    }

    #[test]
    fn replace_exactly_once() {
        assert_eq!(replace_once("a b c", "b", "x").unwrap(), "a x c");
        assert!(
            replace_once("a b b", "b", "x")
                .unwrap_err()
                .contains("occurs 2 times")
        );
        assert!(
            replace_once("a b", "z", "x")
                .unwrap_err()
                .contains("does not occur")
        );
        assert!(replace_once("a", "", "x").is_err());
    }

    #[test]
    fn slugs_and_ids() {
        assert_eq!(
            slug("Antwort an die Krankenkasse (Rente)"),
            "antwort-an-die-krankenkasse-rente"
        );
        assert_eq!(slug("Grüße aus Nürnberg"), "gruesse-aus-nuernberg");
        assert_eq!(slug("!!!"), "dokument");
        assert!(valid_id("2026-12-02-antwort"));
        assert!(!valid_id("../x") && !valid_id("A") && !valid_id("") && !valid_id("-x"));
    }
}
