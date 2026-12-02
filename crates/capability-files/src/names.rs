//! Tolerant name matching: case, umlaut spellings (ä/ae), accents and separators do not matter.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// Lower case, `ä`→`ae`, `ö`→`oe`, `ü`→`ue`, `ß`→`ss`, accents dropped (`é`→`e`), and every
/// run of other characters (`_`, `-`, `.`, `/`, spaces) turned into one space.
pub fn normalize(s: &str) -> String {
    let mut mapped = String::with_capacity(s.len());
    for c in s.nfc().flat_map(char::to_lowercase) {
        match c {
            'ä' => mapped.push_str("ae"),
            'ö' => mapped.push_str("oe"),
            'ü' => mapped.push_str("ue"),
            'ß' => mapped.push_str("ss"),
            c => mapped.push(c),
        }
    }
    let mut out = String::with_capacity(mapped.len());
    let mut space = true;
    for c in mapped.nfd().filter(|c| !is_combining_mark(*c)) {
        if c.is_alphanumeric() {
            out.push(c);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// A query split into normalized words; every word must occur in the name.
#[derive(Debug, Clone, Default)]
pub struct NameQuery {
    words: Vec<String>,
}

impl NameQuery {
    pub fn new(query: Option<&str>) -> Self {
        let words = query
            .map(normalize)
            .unwrap_or_default()
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect();
        Self { words }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// `name` is already normalized.
    pub fn matches(&self, name: &str) -> bool {
        self.words.iter().all(|w| name.contains(w.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn umlauts_case_and_separators() {
        assert_eq!(
            normalize("Grüße_aus-MÜNCHEN.jpg"),
            "gruesse aus muenchen jpg"
        );
        // decomposed ü (u + U+0308) is the same as composed
        assert_eq!(normalize("Mu\u{0308}nchen"), "muenchen");
        assert_eq!(normalize("Café Résumé"), "cafe resume");
        assert_eq!(normalize("  a//b  "), "a b");
    }

    #[test]
    fn every_word_must_match() {
        let q = NameQuery::new(Some("München Fotos"));
        assert!(q.matches(&normalize("Fotos/Urlaub Muenchen 2024/IMG_1.jpg")));
        assert!(!q.matches(&normalize("Urlaub Muenchen/IMG_1.jpg")));
        let q = NameQuery::new(Some("Weihnachten"));
        assert!(q.matches(&normalize("WEIHNACHTEN_2023.JPG")));
        assert!(NameQuery::new(Some(" - ")).is_empty());
        assert!(NameQuery::new(None).matches("anything"));
    }
}
