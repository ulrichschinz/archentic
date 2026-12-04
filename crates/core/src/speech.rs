//! Cut the streamed answer of a spoken turn into sentences for TTS.
//!
//! The thinker streams text in arbitrary pieces (`think_delta`). [`SentenceSplitter`] collects
//! them and hands out every sentence as soon as it is complete, so `audio` can start speaking the
//! first sentence while the rest is still being written.
//!
//! Rules (see `docs/project/contracts/step4-contract.md`, section "Kern"):
//! - A sentence ends at `.`, `!`, `?`, `…` or `:` followed by white space, or at a line break.
//!   Closing quotes, brackets and markdown emphasis right after the mark belong to the sentence
//!   (`„Ja.“ Dann` cuts after `“`).
//! - A single `.` is not an end after an ordinal (one or two digits after `am`, `der`, … or before a
//!   month: `am 1. Dezember`, `der 3. Platz`), after a date such as `1.12.`, after a known
//!   abbreviation (`z. B.`, `bzw.`, `Dr.`, `Mo.` before a number, …), after a lower-case letter or
//!   an initial followed by another one, and not when the next word starts with a lower-case
//!   letter (`usw. und`). Ordinary words (`so`, `Max`) and `Plan B.` end a sentence. Dots inside
//!   numbers (`3.5`, `14.30`) are never followed by white space and so never cut.
//! - The first sentence may leave early: once it is longer than [`EARLY_CUT_CHARS`] characters and
//!   still open, it is cut at the next comma (so the first sound comes early).
//! - [`SentenceSplitter::finish`] returns the rest at the end of the turn.
//! - Markdown leftovers (`*`, `#`, backticks, list markers) are removed before a sentence is
//!   handed out; pieces without any letter or digit are dropped.

/// Length (in characters) after which the still open first sentence is cut at the next comma.
pub const EARLY_CUT_CHARS: usize = 80;

/// Abbreviations (lower case, without the final dot) after which a dot does not end a sentence.
/// Single letters (`z. B.`, `d. h.`, initials), dotted letter groups (`z.B.`) and weekday short
/// forms are handled separately. No ordinary words here (`so`, `max`, `min` end sentences).
const ABBREVIATIONS: &[&str] = &[
    "abs", "abt", "allg", "bd", "bspw", "bzgl", "bzw", "ca", "chr", "dgl", "dr", "dt", "ebd",
    "einschl", "engl", "etc", "ev", "evtl", "exkl", "fa", "frz", "geb", "gegr", "gem", "ggf",
    "ggü", "hr", "hrsg", "inkl", "insb", "jh", "jhd", "kap", "lt", "mind", "mio", "mrd", "mrs",
    "mr", "nr", "od", "orig", "prof", "rd", "sog", "spr", "st", "std", "str", "tel", "tsd", "usf",
    "usw", "uvm", "vgl", "vs", "zb", "zt", "zzgl", "ziff", "jan", "feb", "mär", "apr", "jun",
    "jul", "aug", "sep", "sept", "okt", "nov", "dez",
];

/// Weekday short forms: an abbreviation only when a number follows (`Mo. 3. Dezember`).
const WEEKDAYS: &[&str] = &["mo", "di", "mi", "do", "fr", "sa", "so"];

/// Words after which `<1–2 digits>.` is an ordinal (`am 3. Platz`, `der 24. Dezember`).
const ORDINAL_LEADS: &[&str] = &[
    "am", "an", "ab", "bis", "seit", "vor", "nach", "zum", "zur", "vom", "im", "ins", "beim",
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "jeden",
    "jede", "jeder", "jedes", "mein", "meine", "dein", "deine", "sein", "seine", "ihr", "ihre",
    "unser", "unsere", "euer", "eure", "dieser", "diese", "diesen", "diesem", "zwischen", "und",
    "oder", "bzw",
];

/// Month names and their short forms (lower case): after `<1–2 digits>.` they make it a date.
const MONTHS: &[&str] = &[
    "januar",
    "jänner",
    "februar",
    "märz",
    "april",
    "mai",
    "juni",
    "juli",
    "august",
    "september",
    "oktober",
    "november",
    "dezember",
    "jan",
    "feb",
    "mär",
    "apr",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "okt",
    "nov",
    "dez",
];

/// Marks that end a sentence when followed by white space.
fn is_terminator(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '…' | ':')
}

/// Characters that may follow a terminator and still belong to the sentence.
fn is_closer(c: char) -> bool {
    matches!(
        c,
        '"' | '\''
            | '“'
            | '”'
            | '‘'
            | '’'
            | '«'
            | '»'
            | '‹'
            | '›'
            | ')'
            | ']'
            | '*'
            | '_'
            | '`'
    )
}

/// Characters that may precede a word (stripped before the abbreviation check).
fn is_opener(c: char) -> bool {
    matches!(
        c,
        '"' | '\''
            | '„'
            | '“'
            | '‚'
            | '‘'
            | '«'
            | '»'
            | '‹'
            | '›'
            | '('
            | '['
            | '*'
            | '_'
            | '`'
    )
}

/// Collects streamed text and returns complete sentences.
#[derive(Debug, Default, Clone)]
pub struct SentenceSplitter {
    pending: String,
    /// Sentences handed out so far (the early comma cut only applies to the first).
    emitted: usize,
}

impl SentenceSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a piece of text; returns the sentences it completed (cleaned, in order).
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.pending.push_str(text);
        let mut out = Vec::new();
        while let Some(end) = find_boundary(&self.pending, self.emitted == 0) {
            let raw: String = self.pending.drain(..end).collect();
            if let Some(s) = clean(&raw) {
                out.push(s);
                self.emitted += 1;
            }
        }
        out
    }

    /// End of the answer: the rest as the last sentence, if anything is left.
    pub fn finish(&mut self) -> Option<String> {
        let raw = std::mem::take(&mut self.pending);
        let s = clean(&raw)?;
        self.emitted += 1;
        Some(s)
    }
}

/// Byte index just after the first complete sentence in `buf`, or `None` if no sentence is
/// complete yet (more text is needed to decide).
fn find_boundary(buf: &str, first: bool) -> Option<usize> {
    let chars: Vec<(usize, char)> = buf.char_indices().collect();
    let byte_at = |i: usize| chars.get(i).map_or(buf.len(), |(b, _)| *b);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i].1;
        if c == '\n' {
            return Some(byte_at(i + 1));
        }
        if c == ',' && first && i >= EARLY_CUT_CHARS {
            match chars.get(i + 1) {
                None => return None,
                Some((_, n)) if n.is_whitespace() => return Some(byte_at(i + 1)),
                _ => {}
            }
        }
        if is_terminator(c) {
            // the whole run of marks and closers: `?!`, `...`, `.“`, `.**`
            let mut k = i + 1;
            while k < chars.len() && (is_terminator(chars[k].1) || chars[k].1 == '…') {
                k += 1;
            }
            while k < chars.len() && is_closer(chars[k].1) {
                k += 1;
            }
            let Some(&(_, next)) = chars.get(k) else {
                return None; // the mark is the last thing we have: wait for more
            };
            if next.is_whitespace() {
                let run: String = chars[i..k].iter().map(|(_, c)| *c).collect();
                let single_dot = run.trim_end_matches(is_closer) == ".";
                if !single_dot {
                    return Some(byte_at(k));
                }
                // a line break after the dot ends the sentence at once (the thinker ends the
                // line when a tool starts: the lead-in must not wait for the tool)
                let blank = chars[k..]
                    .iter()
                    .take_while(|(_, c)| c.is_whitespace())
                    .any(|(_, c)| *c == '\n');
                if blank {
                    return Some(byte_at(k));
                }
                // look at the next word: lower case means the sentence goes on
                let ws = chars[k..].iter().position(|(_, c)| !c.is_whitespace())?;
                if chars[k + ws].1.is_lowercase() {
                    i = k;
                    continue;
                }
                match dot_ends(&chars, i, &chars[k + ws..]) {
                    None => return None, // the next word decides and is not complete yet
                    Some(true) => return Some(byte_at(k)),
                    Some(false) => {
                        i = k;
                        continue;
                    }
                }
            }
            i = k;
            continue;
        }
        i += 1;
    }
    None
}

/// The word that ends just before `end` (opening quotes and brackets stripped).
fn word_before(chars: &[(usize, char)], end: usize) -> String {
    let start = chars[..end]
        .iter()
        .rposition(|(_, c)| c.is_whitespace())
        .map_or(0, |p| p + 1);
    chars[start..end]
        .iter()
        .map(|(_, c)| *c)
        .skip_while(|c| is_opener(*c))
        .collect()
}

/// Does the single dot at `chars[dot]` end a sentence? `next` starts at the first character of
/// the following word (not lower case). `None`: that word decides and is not complete yet.
fn dot_ends(chars: &[(usize, char)], dot: usize, next: &[(usize, char)]) -> Option<bool> {
    let word = word_before(chars, dot);
    if word.is_empty() {
        return Some(true);
    }
    // the next word without opening quotes: its letters, and whether it is complete
    let next: Vec<char> = next
        .iter()
        .map(|(_, c)| *c)
        .skip_while(|c| is_opener(*c))
        .collect();
    let next_len = next.iter().take_while(|c| c.is_alphanumeric()).count();
    let next_complete = next_len < next.len();
    let next_word: String = next[..next_len].iter().collect::<String>().to_lowercase();
    // the word before `word`
    let word_start = dot - word.chars().count();
    let prev = chars[..word_start]
        .iter()
        .rposition(|(_, c)| !c.is_whitespace())
        .map(|p| word_before(chars, p + 1))
        .unwrap_or_default();
    // ordinal or day: `am 1. Dezember`, `der 3. Platz`; but `Es ist 10. Morgen …` ends
    if word.chars().all(|c| c.is_ascii_digit()) {
        if word.chars().count() > 2 {
            return Some(true);
        }
        let prev = prev.trim_end_matches('.').to_lowercase();
        if ORDINAL_LEADS.contains(&prev.as_str()) {
            return Some(false);
        }
        if !next_complete {
            return None;
        }
        return Some(!MONTHS.contains(&next_word.as_str()));
    }
    // date: `1.12.` (the final dot of `1.12.2026` is a year and may end the sentence)
    let parts: Vec<&str> = word.split('.').collect();
    if parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
    {
        return Some(false);
    }
    let single = |p: &str| p.chars().count() == 1 && p.chars().all(char::is_alphabetic);
    // dotted letter group: `z.B`, `u.a`
    if parts.len() >= 2 && parts.iter().all(|p| single(p)) {
        return Some(false);
    }
    if single(&word) {
        // `z.`, `d.`, `u.`: lower-case letters are abbreviations
        if word.chars().all(char::is_lowercase) {
            return Some(false);
        }
        // the second half of `z. B.` / `d. h.`
        if prev.strip_suffix('.').is_some_and(single) {
            return Some(false);
        }
        // an initial followed by another one: `J. R. Tolkien`
        if next.len() < 2 {
            return None;
        }
        if next_len == 1 && next[1] == '.' {
            return Some(false);
        }
        // `Plan B. Danach …`
        return Some(true);
    }
    let lower = word.to_lowercase();
    if WEEKDAYS.contains(&lower.as_str()) {
        return Some(!next.first().is_some_and(char::is_ascii_digit));
    }
    Some(!ABBREVIATIONS.contains(&lower.as_str()))
}

/// Remove markdown leftovers and fold white space. `None` if nothing speakable remains.
pub fn clean(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let mut l = line.trim_start();
        // list markers and quotes at the start of a line
        for marker in ["- ", "+ ", "• ", "> "] {
            if let Some(rest) = l.strip_prefix(marker) {
                l = rest;
                break;
            }
        }
        let l: String = l
            .chars()
            .filter(|c| !matches!(c, '*' | '#' | '`'))
            .collect();
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(l);
    }
    let folded = out.split_whitespace().collect::<Vec<_>>().join(" ");
    folded.chars().any(char::is_alphanumeric).then_some(folded)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `text` in one piece and return all sentences including the rest.
    fn split_all(text: &str) -> Vec<String> {
        let mut s = SentenceSplitter::new();
        let mut v = s.push(text);
        v.extend(s.finish());
        v
    }

    /// Feed `text` one character at a time (worst case streaming).
    fn split_streamed(text: &str) -> Vec<String> {
        let mut s = SentenceSplitter::new();
        let mut v = Vec::new();
        for c in text.chars() {
            v.extend(s.push(&c.to_string()));
        }
        v.extend(s.finish());
        v
    }

    #[test]
    fn table_of_german_cases() {
        let long_first = "Heute ist es in Berlin den ganzen Tag über ziemlich grau und nass, \
             mit etwas Regen am Nachmittag, später klart es auf.";
        let cases: &[(&str, &[&str])] = &[
            // plain sentence ends
            ("Hallo. Wie geht's?", &["Hallo.", "Wie geht's?"]),
            ("Ja! Nein? Vielleicht.", &["Ja!", "Nein?", "Vielleicht."]),
            ("Was?! Echt.", &["Was?!", "Echt."]),
            ("Na ja… Mal sehen.", &["Na ja…", "Mal sehen."]),
            ("Na ja... Mal sehen.", &["Na ja...", "Mal sehen."]),
            ("Kurz gesagt: Es regnet.", &["Kurz gesagt:", "Es regnet."]),
            (
                "Erste Zeile\nZweite Zeile",
                &["Erste Zeile", "Zweite Zeile"],
            ),
            ("Ohne Ende", &["Ohne Ende"]),
            ("", &[]),
            // numbers
            (
                "Es sind 3.5 Grad. Mehr nicht.",
                &["Es sind 3.5 Grad.", "Mehr nicht."],
            ),
            (
                "Um 14.30 Uhr. Dann Essen.",
                &["Um 14.30 Uhr.", "Dann Essen."],
            ),
            (
                "Am 1. Dezember ist Advent.",
                &["Am 1. Dezember ist Advent."],
            ),
            (
                "Am 24. Dezember. Dann Ruhe.",
                &["Am 24. Dezember.", "Dann Ruhe."],
            ),
            ("Der 3. Platz ist gut.", &["Der 3. Platz ist gut."]),
            ("Am 1.12. Kommt Besuch.", &["Am 1.12. Kommt Besuch."]),
            (
                "Das war 2026. Jetzt nicht.",
                &["Das war 2026.", "Jetzt nicht."],
            ),
            (
                "Es kostet 3,50 Euro. Gut.",
                &["Es kostet 3,50 Euro.", "Gut."],
            ),
            // abbreviations
            ("Obst, z. B. Äpfel. Gut.", &["Obst, z. B. Äpfel.", "Gut."]),
            ("Obst, z.B. Äpfel. Gut.", &["Obst, z.B. Äpfel.", "Gut."]),
            (
                "Das heißt, d. h. Ruhe. Ok.",
                &["Das heißt, d. h. Ruhe.", "Ok."],
            ),
            (
                "Ruf Dr. Meier an. Sofort.",
                &["Ruf Dr. Meier an.", "Sofort."],
            ),
            (
                "Haus Nr. 5 brennt. Hilfe!",
                &["Haus Nr. 5 brennt.", "Hilfe!"],
            ),
            (
                "Es sind ca. 20 Leute. Gut.",
                &["Es sind ca. 20 Leute.", "Gut."],
            ),
            ("Rot bzw. Blau. Fertig.", &["Rot bzw. Blau.", "Fertig."]),
            (
                "Äpfel, Birnen usw. und mehr. Ende.",
                &["Äpfel, Birnen usw. und mehr.", "Ende."],
            ),
            (
                "Siehe (vgl. Kapitel 2). Ende.",
                &["Siehe (vgl. Kapitel 2).", "Ende."],
            ),
            (
                "Prof. Dr. Schmidt kommt. Ja.",
                &["Prof. Dr. Schmidt kommt.", "Ja."],
            ),
            // ordinary words and numbers that end a sentence
            (
                "Ja, genau so. Dann klappt es.",
                &["Ja, genau so.", "Dann klappt es."],
            ),
            ("Das ist so. Morgen kalt.", &["Das ist so.", "Morgen kalt."]),
            (
                "Das ist Plan B. Danach Ruhe.",
                &["Das ist Plan B.", "Danach Ruhe."],
            ),
            ("Er heißt Max. Er kommt.", &["Er heißt Max.", "Er kommt."]),
            ("Es ist 10. Morgen mehr.", &["Es ist 10.", "Morgen mehr."]),
            (
                "Es ist jetzt 9 Uhr 41. Dort ist es früh.",
                &["Es ist jetzt 9 Uhr 41.", "Dort ist es früh."],
            ),
            ("Bis Sa. Dann Ruhe.", &["Bis Sa.", "Dann Ruhe."]),
            ("Am Mo. 3. Dezember. Gut.", &["Am Mo. 3. Dezember.", "Gut."]),
            (
                "Es ist der 2. Advent. Schön.",
                &["Es ist der 2. Advent.", "Schön."],
            ),
            ("Von J. R. Tolkien. Gut.", &["Von J. R. Tolkien.", "Gut."]),
            // lower case after a dot: the sentence goes on
            (
                "Er sagte nein. aber dann ja. Gut.",
                &["Er sagte nein. aber dann ja.", "Gut."],
            ),
            // quotes, brackets and emphasis after the mark
            (
                "Sie sagte „Ja.“ Dann ging sie.",
                &["Sie sagte „Ja.“", "Dann ging sie."],
            ),
            (
                "Er rief: „Halt!“ Dann Stille.",
                &["Er rief:", "„Halt!“", "Dann Stille."],
            ),
            ("(Das stimmt.) Weiter.", &["(Das stimmt.)", "Weiter."]),
            // markdown leftovers
            (
                "**Wichtig:** Das ist `fett`.",
                &["Wichtig:", "Das ist fett."],
            ),
            ("# Titel\nText hier.", &["Titel", "Text hier."]),
            ("- erstens\n- zweitens", &["erstens", "zweitens"]),
            ("Text.\n\n---\n\nMehr.", &["Text.", "Mehr."]),
            // early cut of a long first sentence at a comma after 80 characters
            (
                long_first,
                &[
                    "Heute ist es in Berlin den ganzen Tag über ziemlich grau und nass, \
                     mit etwas Regen am Nachmittag,",
                    "später klart es auf.",
                ],
            ),
            // no early cut before 80 characters, and only for the first sentence
            (
                "Kurz, knapp. Danach kommt ein langer zweiter Satz mit vielen Wörtern, \
                 der weit über achtzig Zeichen hinausgeht, und erst hier endet.",
                &[
                    "Kurz, knapp.",
                    "Danach kommt ein langer zweiter Satz mit vielen Wörtern, der weit über \
                     achtzig Zeichen hinausgeht, und erst hier endet.",
                ],
            ),
        ];
        for (input, want) in cases {
            assert_eq!(&split_all(input), want, "one piece: {input:?}");
            assert_eq!(&split_streamed(input), want, "streamed: {input:?}");
        }
    }

    #[test]
    fn sentence_leaves_as_soon_as_it_is_complete() {
        let mut s = SentenceSplitter::new();
        assert!(s.push("Es ist acht").is_empty());
        // the dot alone is not enough (could be `8.5` or `z.`)
        assert!(s.push(" Uhr.").is_empty());
        // white space plus the next word decides
        assert!(s.push(" ").is_empty());
        assert_eq!(s.push("Und"), ["Es ist acht Uhr."]);
        // `!` needs no look at the next word
        assert_eq!(s.push(" fertig! "), ["Und fertig!"]);
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn line_break_after_a_dot_ends_the_sentence_at_once() {
        // the thinker sends "\n" when a tool starts after the lead-in
        let mut s = SentenceSplitter::new();
        assert!(s.push("Ich schaue kurz nach.").is_empty());
        assert_eq!(s.push("\n"), ["Ich schaue kurz nach."]);
        assert_eq!(s.push("Morgen wird es kalt. "), Vec::<String>::new());
        assert_eq!(s.finish().as_deref(), Some("Morgen wird es kalt."));
        // also after an ordinal-looking number
        let mut s = SentenceSplitter::new();
        assert_eq!(s.push("Es ist 10.\n"), ["Es ist 10."]);
    }

    #[test]
    fn early_cut_waits_for_white_space_after_comma() {
        let mut s = SentenceSplitter::new();
        let head = "a".repeat(EARLY_CUT_CHARS);
        assert!(s.push(&head).is_empty());
        assert!(s.push(",").is_empty());
        assert_eq!(s.push(" b"), [format!("{head},")]);
        assert_eq!(s.finish().as_deref(), Some("b"));
    }

    #[test]
    fn clean_drops_unspeakable() {
        assert_eq!(clean("  ** ``  "), None);
        assert_eq!(clean("---"), None);
        assert_eq!(clean("> Zitat"), Some("Zitat".into()));
        assert_eq!(clean("Zwei\n  Zeilen"), Some("Zwei Zeilen".into()));
    }
}
