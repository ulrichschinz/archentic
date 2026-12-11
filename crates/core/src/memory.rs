//! Agent Archy's memory about her person (step 7, `docs/project/contracts/step7-contract.md`, "Gedächtnis").
//!
//! Readable files in the brain (`brain_dir`, else the data directory; [`crate::brain`]):
//! - `memory/<topic>.md`, one fact per line:
//!   `- Trinkt Kaffee schwarz <!-- id=m17 since=2026-12-02 source=conversation -->`, an outdated
//!   one carries `outdated=2026-12-10` too. Topics are free; the standard ones are `person`,
//!   `people`, `places`, `preferences`, `routines`. Other lines (headings, notes) stay untouched.
//! - `lessons.md`: confirmed lessons from the nightly dream, same line format, written by the
//!   dream part; read only here.
//!
//! The core builds [`Memory::context`] (Markdown, at most [`MAX_CONTEXT_CHARS`]) for every
//! `think`, with a revision number that changes with every change of the files (also by hand:
//! size and modification time are compared). Secrets never go in: [`looks_secret`].
//!
//! Step 8: with the person's cockpit (`cockpit_dir`) the topic files are
//! `<cockpit>/memory/archy/<topic>.md` ([`Memory::in_cockpit`]) and follow the cockpit's
//! conventions: a new file starts with YAML front matter (`type: note`, `status: draft`,
//! `data_class`: `pii` for `person`, `people`, `places`, else `confidential`); they count as
//! Archy's working notes, hints, not checked facts. The data class decides who sees a topic
//! ([`crate::guardian::max_data_class`]): the `_for` variants and [`Memory::context_for`] leave
//! out topics above the class a run may see. A file whose last entry is forgotten is removed.

use std::{fmt::Write as _, path::PathBuf, sync::Mutex};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    clock,
    cockpit::{DataClass, split_front_matter, yaml_value},
    ownfiles::{Fingerprint, Revision, read_or_empty},
};

pub const MEMORY_DIR: &str = "memory";
pub const LESSONS_FILE: &str = "lessons.md";
/// Longest memory text in the context of a turn.
pub const MAX_CONTEXT_CHARS: usize = 8000;
/// How many entries [`Memory::context`] left out because the memory did not fit (it says so in
/// its text); `None` when everything is there.
pub fn context_left_out(context: &str) -> Option<usize> {
    let (_, rest) = context.split_once("\n(gekürzt: ")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// At most this much of [`MAX_CONTEXT_CHARS`] goes to the lessons.
pub const MAX_LESSON_CHARS: usize = 2500;
pub const DEFAULT_TOPIC: &str = "person";
/// Standard topics in this order, with their German heading.
pub const TOPICS: [(&str, &str); 5] = [
    ("person", "Über die Person"),
    ("people", "Menschen"),
    ("places", "Orte"),
    ("preferences", "Vorlieben"),
    ("routines", "Gewohnheiten"),
];
/// Longest fact.
pub const MAX_FACT_CHARS: usize = 500;
/// `memory_forget` with a query removes at most this many entries at once.
pub const MAX_FORGET: usize = 10;

/// One line with a fact.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    /// `m17`; missing for a line someone wrote by hand (it gets one at the next change).
    pub id: Option<String>,
    pub fact: String,
    pub since: Option<String>,
    pub source: Option<String>,
    pub outdated: Option<String>,
    /// Other `key=value` pairs of the comment, kept as they are.
    pub extra: Vec<(String, String)>,
}

impl Entry {
    /// Parse a line `- fact <!-- id=… -->`; `None` for lines that are no entry.
    pub fn parse(line: &str) -> Option<Entry> {
        let t = line.trim();
        let body = t.strip_prefix("- ").or_else(|| t.strip_prefix("* "))?;
        let (fact, meta) = match body.rfind("<!--") {
            Some(i) if body.trim_end().ends_with("-->") => {
                let inner = body[i + 4..].trim_end();
                let inner = inner.strip_suffix("-->").unwrap_or(inner);
                (body[..i].trim(), inner.trim())
            }
            _ => (body.trim(), ""),
        };
        if fact.is_empty() {
            return None;
        }
        let mut e = Entry {
            fact: fact.to_string(),
            ..Default::default()
        };
        for pair in meta.split_whitespace() {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let v = v.to_string();
            match k {
                "id" => e.id = Some(v),
                "since" => e.since = Some(v),
                "source" => e.source = Some(v),
                "outdated" => e.outdated = Some(v),
                _ => e.extra.push((k.to_string(), v)),
            }
        }
        Some(e)
    }

    /// The line as written to the file.
    pub fn line(&self) -> String {
        let mut meta = Vec::new();
        if let Some(v) = &self.id {
            meta.push(format!("id={v}"));
        }
        if let Some(v) = &self.since {
            meta.push(format!("since={v}"));
        }
        if let Some(v) = &self.source {
            meta.push(format!("source={v}"));
        }
        if let Some(v) = &self.outdated {
            meta.push(format!("outdated={v}"));
        }
        for (k, v) in &self.extra {
            meta.push(format!("{k}={v}"));
        }
        if meta.is_empty() {
            format!("- {}", self.fact)
        } else {
            format!("- {} <!-- {} -->", self.fact, meta.join(" "))
        }
    }

    fn number(&self) -> Option<u64> {
        self.id.as_deref()?.strip_prefix('m')?.parse().ok()
    }
}

/// A topic file: entries and other lines in their order.
#[derive(Debug, Clone, Default)]
struct Doc {
    lines: Vec<Line>,
}

#[derive(Debug, Clone)]
enum Line {
    Entry(Entry),
    Other(String),
}

impl Doc {
    fn parse(text: &str) -> Doc {
        Doc {
            lines: text
                .lines()
                .map(|l| match Entry::parse(l) {
                    Some(e) => Line::Entry(e),
                    None => Line::Other(l.to_string()),
                })
                .collect(),
        }
    }

    fn render(&self) -> String {
        let mut out = String::new();
        for l in &self.lines {
            match l {
                Line::Entry(e) => out.push_str(&e.line()),
                Line::Other(s) => out.push_str(s),
            }
            out.push('\n');
        }
        out
    }

    fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.lines.iter().filter_map(|l| match l {
            Line::Entry(e) => Some(e),
            Line::Other(_) => None,
        })
    }

    fn entries_mut(&mut self) -> impl Iterator<Item = &mut Entry> {
        self.lines.iter_mut().filter_map(|l| match l {
            Line::Entry(e) => Some(e),
            Line::Other(_) => None,
        })
    }
}

/// Words that keep a fact out of the memory (also in the Markdown export, `rules/memory.md`).
pub const SECRET_WORDS: [&str; 16] = [
    "password",
    "passwort",
    "passwd",
    "kennwort",
    "passphrase",
    "zugangsdaten",
    "credential",
    "token",
    "secret",
    "api key",
    "api-key",
    "apikey",
    "api_key",
    "private key",
    "privater schlüssel",
    "-----begin",
];

/// Why a fact must not go into the memory (it looks like a password, key or token), if it does.
pub fn looks_secret(fact: &str) -> Option<&'static str> {
    let lower = fact.to_lowercase();
    if let Some(w) = SECRET_WORDS.iter().find(|w| lower.contains(*w)) {
        return Some(if w.starts_with("-----") {
            "it contains a key"
        } else {
            "it is about a password, key or token"
        });
    }
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let pin_word = words
        .iter()
        .any(|w| matches!(*w, "pin" | "puk" | "tan" | "pincode" | "geheimzahl"));
    let has_number = words
        .iter()
        .any(|w| w.len() >= 4 && w.chars().all(|c| c.is_ascii_digit()));
    if pin_word && has_number || words.contains(&"geheimzahl") {
        return Some("it is a PIN or TAN");
    }
    if lower.contains("/secrets/") || lower.contains("secrets/") && lower.contains("archentic") {
        return Some("it comes from the secrets folder");
    }
    for token in fact.split(|c: char| c.is_whitespace() || "\"'`,;()[]{}<>".contains(c)) {
        if random_looking(token) {
            return Some("it contains a long random string (a key or token)");
        }
    }
    None
}

/// A long string of letters and digits that looks random (keys, tokens, hashes), not a word, a
/// URL or a phone number.
pub(crate) fn random_looking(token: &str) -> bool {
    let t = token.trim_matches(|c: char| ".:!?".contains(c));
    if t.len() < 20 || t.contains("://") || t.contains('@') {
        return false;
    }
    if !t
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "+/=_-".contains(c))
    {
        return false;
    }
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    let upper = t.chars().filter(|c| c.is_ascii_uppercase()).count();
    let lower = t.chars().filter(|c| c.is_ascii_lowercase()).count();
    let letters = upper + lower;
    // a hex hash, or letters and digits mixed (an IBAN also mixes, but starts with two letters
    // and is mostly digits: it is no secret)
    let hex = t.len() >= 32 && t.chars().all(|c| c.is_ascii_hexdigit()) && digits > 0;
    let mixed = digits >= 3 && letters >= 6 && (upper >= 2 && lower >= 2 || digits * 4 >= t.len());
    let iban_like = t.len() <= 34
        && t[..2].chars().all(|c| c.is_ascii_uppercase())
        && t[2..]
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
        && digits * 2 > t.len();
    (hex || mixed) && !iban_like
}

/// Arguments of `memory_list`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListArgs {
    /// Only this topic (e.g. `preferences`). Without it: everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
}

/// Arguments of `memory_add`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct AddArgs {
    /// The fact, one short German sentence in the third person, e.g. „Trinkt Kaffee am liebsten
    /// schwarz.“
    pub fact: String,
    /// `person` (name, birthday, job, …), `people` (family, friends), `places` (addresses),
    /// `preferences`, `routines`, or another short topic. Default `person`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// Where it comes from: `conversation` (default) or `dream`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Arguments of `memory_forget`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ForgetArgs {
    /// The id of the entry (`m17`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Or words that the entries to forget contain (all of them, any case), e.g. `Kaffee`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

/// Arguments of `memory_update`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct UpdateArgs {
    /// The id of the entry (`m17`).
    pub id: String,
    /// The new text of the fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact: Option<String>,
    /// `true` marks the entry as outdated (kept, but no longer in the context), `false` makes it
    /// current again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outdated: Option<bool>,
}

/// The memory in the brain (`brain_dir`, else the data directory, see [`crate::brain`]). Shared
/// by the hub and the MCP sessions.
#[derive(Debug)]
pub struct Memory {
    /// The topic files.
    dir: PathBuf,
    /// The confirmed lessons.
    lessons: PathBuf,
    /// Step 8: the files are in the cockpit (front matter, data classes).
    in_cockpit: bool,
    timezone: String,
    rev: Revision,
    /// Serialises changes; holds the last built context (fingerprint, class, text).
    cache: Mutex<Cached>,
}

type Cached = Option<(Fingerprint, DataClass, Option<String>)>;

impl Memory {
    /// `memory/` and `lessons.md` in `data_dir` (the brain root), as in step 7.
    pub fn new(data_dir: impl Into<PathBuf>, timezone: &str) -> Self {
        let data_dir = data_dir.into();
        Self {
            dir: data_dir.join(MEMORY_DIR),
            lessons: data_dir.join(LESSONS_FILE),
            in_cockpit: false,
            timezone: timezone.to_string(),
            rev: Revision::default(),
            cache: Mutex::new(None),
        }
    }

    /// Step 8: the topic files in the cockpit (`<cockpit>/memory/archy/`), the lessons where
    /// they were.
    pub fn in_cockpit(
        dir: impl Into<PathBuf>,
        lessons: impl Into<PathBuf>,
        timezone: &str,
    ) -> Self {
        Self {
            dir: dir.into(),
            lessons: lessons.into(),
            in_cockpit: true,
            timezone: timezone.to_string(),
            rev: Revision::default(),
            cache: Mutex::new(None),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.dir.clone()
    }

    pub fn lessons_path(&self) -> PathBuf {
        self.lessons.clone()
    }

    /// The files carry the cockpit's front matter and data classes (step 8).
    pub fn is_in_cockpit(&self) -> bool {
        self.in_cockpit
    }

    /// The data class of a topic: in the cockpit its file's `data_class` (a new file gets
    /// [`default_class`]); outside it there are none (everything counts as `public`).
    fn class_of(&self, topic: &str, doc: &Doc) -> DataClass {
        if !self.in_cockpit {
            return DataClass::Public;
        }
        let text = doc.render();
        match split_front_matter(&text).0 {
            Some(meta) => DataClass::of(Some(&meta)),
            None => default_class(topic),
        }
    }

    /// The head of a new topic file in the cockpit.
    fn new_file(&self, topic: &str) -> Doc {
        let title = format!("Archys Gedächtnis: {}", topic_heading(topic));
        Doc::parse(&format!(
            "---\ntype: note\ntitle: {}\nstatus: draft\ndate: {}\ntags: [archy, gedaechtnis]\n\
             data_class: {}\n---\n\n# {title}\n\nArbeitsnotiz von Agent Archy: Hinweise, keine \
             geprüften Tatsachen. Ein Eintrag je Zeile; von Hand ändern ist erlaubt.\n",
            yaml_value(&title),
            self.today(),
            default_class(topic).as_str()
        ))
    }

    fn topic_path(&self, topic: &str) -> PathBuf {
        self.dir().join(format!("{topic}.md"))
    }

    /// Topics that have a file, standard ones first.
    fn topics(&self) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(self.dir())
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        if crate::brain::skip_conflict(&e.path()) {
                            return None;
                        }
                        let name = e.file_name().into_string().ok()?;
                        let topic = name.strip_suffix(".md")?;
                        (e.file_type().ok()?.is_file() && valid_topic(topic).is_ok())
                            .then(|| topic.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        found.sort_by_key(|t| (topic_rank(t), t.clone()));
        found
    }

    fn fingerprint(&self) -> Fingerprint {
        let mut paths: Vec<PathBuf> = self
            .topics()
            .into_iter()
            .map(|t| self.topic_path(&t))
            .collect();
        paths.push(self.dir());
        paths.push(self.lessons_path());
        Fingerprint::of(paths)
    }

    /// The current revision (changes with every change of the files).
    pub fn rev(&self) -> u64 {
        self.rev.observe(self.fingerprint()).0
    }

    fn read_doc(&self, topic: &str) -> Result<Doc, String> {
        Ok(Doc::parse(&read_or_empty(&self.topic_path(topic))?))
    }

    /// Change the file of `topic` the careful way (step 8e, like the cockpit's other write
    /// paths, [`crate::cockpit::update_file`]): read it right before writing, let `change` work on
    /// that text, and write only if nobody wrote in between (else read again and retry). So an
    /// edit made meanwhile on the Mac or by another agent is not lost. A missing file starts
    /// empty (in the cockpit with its front matter). A file left with nothing but what Archy
    /// generates is removed.
    fn change_doc<T>(
        &self,
        topic: &str,
        change: impl Fn(&mut Doc) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = self.topic_path(topic);
        let result = std::cell::RefCell::new(None);
        crate::cockpit::update_file(&path, |current| {
            let mut doc = match current {
                Some(t) => Doc::parse(t),
                None if self.in_cockpit => self.new_file(topic),
                None => Doc::default(),
            };
            let out = change(&mut doc)?;
            let empty = doc.entries().next().is_none() && self.only_generated(topic, &doc);
            *result.borrow_mut() = Some((out, empty));
            Ok(doc.render())
        })?;
        let (out, empty) = result
            .into_inner()
            .ok_or_else(|| format!("{} not written", path.display()))?;
        if empty {
            // nothing left: remove the file
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("cannot remove {}: {e}", path.display())),
            }
        }
        Ok(out)
    }

    /// Nothing in `doc` besides blank lines and, in the cockpit, the head [`Memory::new_file`]
    /// writes (front matter, heading, the note line): then a file without entries may go. Text
    /// someone added by hand (on the Mac too) keeps the file.
    fn only_generated(&self, topic: &str, doc: &Doc) -> bool {
        let generated = if self.in_cockpit {
            self.new_file(topic).render()
        } else {
            String::new()
        };
        let known: std::collections::HashSet<&str> = generated
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        doc.lines.iter().all(|l| match l {
            Line::Other(s) => {
                let t = s.trim();
                t.is_empty()
                    || known.contains(t)
                    // the date of the file is the day it was made
                    || (self.in_cockpit && t.starts_with("date:"))
            }
            Line::Entry(_) => false,
        })
    }

    fn all_docs(&self) -> Result<Vec<(String, Doc)>, String> {
        self.topics()
            .into_iter()
            .map(|t| self.read_doc(&t).map(|d| (t, d)))
            .collect()
    }

    fn today(&self) -> String {
        clock::now_in(&self.timezone).format("%Y-%m-%d").to_string()
    }

    /// Give every entry without an id one (lines written by hand). Returns the documents.
    fn with_ids(&self) -> Result<Vec<(String, Doc)>, String> {
        let mut docs = self.all_docs()?;
        let mut next = docs
            .iter()
            .flat_map(|(_, d)| d.entries().filter_map(Entry::number))
            .max()
            .unwrap_or(0)
            + 1;
        for (topic, doc) in &mut docs {
            if doc.entries().all(|e| e.id.is_some()) {
                continue;
            }
            // read again right before writing; give the ids in the text as it is then
            let start = next;
            let (fresh, used) = self.change_doc(topic, |d| {
                let mut n = start;
                for e in d.entries_mut() {
                    if e.id.is_none() {
                        e.id = Some(format!("m{n}"));
                        n += 1;
                    }
                }
                Ok((d.clone(), n - start))
            })?;
            next += used;
            *doc = fresh;
        }
        Ok(docs)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Cached> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The memory for the thinker: Markdown (topics as headings, current entries with their id,
    /// then the lessons), at most [`MAX_CONTEXT_CHARS`]; `None` when there is nothing. With the
    /// revision.
    pub fn context(&self) -> (Option<String>, u64) {
        self.context_for(DataClass::Pii)
    }

    /// [`Memory::context`] for a run that may see up to `max` (step 8): topics of a higher data
    /// class are left out.
    pub fn context_for(&self, max: DataClass) -> (Option<String>, u64) {
        let fp = self.fingerprint();
        let (rev, _) = self.rev.observe(fp.clone());
        let mut cache = self.lock();
        if let Some((old, class, text)) = cache.as_ref()
            && *old == fp
            && *class == max
        {
            return (text.clone(), rev);
        }
        let text = self.build_context(max);
        *cache = Some((fp, max, text.clone()));
        (text, rev)
    }

    fn build_context(&self, max: DataClass) -> Option<String> {
        let docs: Vec<(String, Doc)> = self
            .all_docs()
            .unwrap_or_default()
            .into_iter()
            .filter(|(t, d)| self.class_of(t, d) <= max)
            .collect();
        let lessons: Vec<Entry> =
            Doc::parse(&read_or_empty(&self.lessons_path()).unwrap_or_default())
                .entries()
                .filter(|e| e.outdated.is_none())
                .cloned()
                .collect();
        let mut lesson_text = String::new();
        let mut lessons_left = 0;
        if !lessons.is_empty() {
            lesson_text.push_str("## Lehren (bestätigt)\n");
            for (i, e) in lessons.iter().enumerate() {
                let line = context_line(e);
                if lesson_text.len() + line.len() > MAX_LESSON_CHARS {
                    lessons_left = lessons.len() - i;
                    break;
                }
                lesson_text.push_str(&line);
            }
            if lessons_left > 0 {
                let _ = writeln!(
                    lesson_text,
                    "- … ({lessons_left} weitere Lehren in lessons.md)"
                );
            }
        }
        let current: Vec<(&String, Vec<&Entry>)> = docs
            .iter()
            .map(|(t, d)| {
                (
                    t,
                    d.entries()
                        .filter(|e| e.outdated.is_none())
                        .collect::<Vec<_>>(),
                )
            })
            .filter(|(_, es)| !es.is_empty())
            .collect();
        if current.is_empty() && lesson_text.is_empty() {
            return None;
        }
        let mut out = String::from(
            "# Gedächtnis\nWas du über deinen Menschen weißt (Ids für memory_update/memory_forget).\n",
        );
        let budget = MAX_CONTEXT_CHARS
            .saturating_sub(lesson_text.len())
            .saturating_sub(120);
        let mut left = 0usize;
        for (topic, entries) in &current {
            if left > 0 {
                left += entries.len();
                continue;
            }
            let head = format!("\n## {}\n", topic_heading(topic));
            if out.len() + head.len() > budget {
                left += entries.len();
                continue;
            }
            out.push_str(&head);
            for (i, e) in entries.iter().enumerate() {
                let line = context_line(e);
                if out.len() + line.len() > budget {
                    left += entries.len() - i;
                    break;
                }
                out.push_str(&line);
            }
        }
        if left > 0 {
            let _ = writeln!(
                out,
                "\n(gekürzt: {left} weitere Einträge, alle mit memory_list)"
            );
        }
        if !lesson_text.is_empty() {
            out.push('\n');
            out.push_str(&lesson_text);
        }
        Some(out.trim_end().to_string())
    }

    /// The documents (ids given) a run that may see up to `max` may see, and how many entries
    /// it may not.
    fn visible_docs(&self, max: DataClass) -> Result<(Vec<(String, Doc)>, usize), String> {
        let mut hidden = 0;
        let docs = self
            .with_ids()?
            .into_iter()
            .filter(|(t, d)| {
                let ok = self.class_of(t, d) <= max;
                if !ok {
                    hidden += d.entries().count();
                }
                ok
            })
            .collect();
        Ok((docs, hidden))
    }

    /// `memory_list`: everything (or one topic) with ids, dates and outdated marks.
    pub fn list(&self, args: &ListArgs) -> Result<String, String> {
        self.list_for(args, DataClass::Pii)
    }

    /// [`Memory::list`] for a run that may see up to `max` (step 8).
    pub fn list_for(&self, args: &ListArgs, max: DataClass) -> Result<String, String> {
        let _guard = self.lock();
        let want = match args
            .topic
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            Some(t) => Some(valid_topic(&t.to_lowercase())?),
            None => None,
        };
        let (docs, hidden) = self.visible_docs(max)?;
        let mut out = String::new();
        if hidden > 0 {
            let _ = writeln!(
                out,
                "({hidden} entries have data_class above {}: only in the conversation with the \
                 person.)\n",
                max.as_str()
            );
        }
        let mut n = 0;
        for (topic, doc) in &docs {
            if want.as_deref().is_some_and(|w| w != topic) {
                continue;
            }
            let entries: Vec<&Entry> = doc.entries().collect();
            if entries.is_empty() {
                continue;
            }
            let _ = writeln!(out, "## {} ({topic})", topic_heading(topic));
            for e in entries {
                n += 1;
                let mut what = format!("- {} ({}", e.fact, e.id.as_deref().unwrap_or("?"));
                if let Some(s) = &e.since {
                    let _ = write!(what, ", seit {s}");
                }
                if let Some(o) = &e.outdated {
                    let _ = write!(what, ", veraltet seit {o}");
                }
                what.push(')');
                let _ = writeln!(out, "{what}");
            }
            out.push('\n');
        }
        if n == 0 {
            return Ok(match want {
                Some(t) => format!("Nothing remembered under the topic {t}."),
                None => "The memory is empty: nothing remembered about the person yet.".into(),
            });
        }
        let _ = write!(out, "{n} entries, files in {}", self.dir().display());
        Ok(out)
    }

    /// `memory_add`: append a fact (refused if it looks like a secret; an equal fact is not added
    /// twice).
    pub fn add(&self, args: &AddArgs) -> Result<String, String> {
        let fact = clean_fact(&args.fact)?;
        let topic = valid_topic(
            &args
                .topic
                .as_deref()
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| DEFAULT_TOPIC.into()),
        )?;
        let source = args
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("conversation");
        if !source
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!("source {source:?} must be one word"));
        }
        let _guard = self.lock();
        let docs = self.with_ids()?;
        let key = fact_key(&fact);
        for (t, d) in &docs {
            if let Some(e) = d
                .entries()
                .find(|e| e.outdated.is_none() && fact_key(&e.fact) == key)
            {
                return Ok(format!(
                    "Already remembered as {} under {t}: {}",
                    e.id.as_deref().unwrap_or("?"),
                    e.fact
                ));
            }
        }
        let next = docs
            .iter()
            .flat_map(|(_, d)| d.entries().filter_map(Entry::number))
            .max()
            .unwrap_or(0)
            + 1;
        let id = format!("m{next}");
        let entry = Entry {
            id: Some(id.clone()),
            fact: fact.clone(),
            since: Some(self.today()),
            source: Some(source.to_string()),
            ..Default::default()
        };
        // step 8e: into the file as it is right now (read again before writing)
        self.change_doc(&topic, |doc| {
            // keep a blank line at the end of a hand-written file out of the way
            let at = doc
                .lines
                .iter()
                .rposition(|l| !matches!(l, Line::Other(s) if s.trim().is_empty()))
                .map(|i| i + 1)
                .unwrap_or(0);
            doc.lines.insert(at, Line::Entry(entry.clone()));
            Ok(())
        })?;
        Ok(format!("Remembered as {id} under {topic}: {fact}"))
    }

    /// `memory_forget`: remove one entry by id, or all entries containing the words of `query`.
    pub fn forget(&self, args: &ForgetArgs) -> Result<String, String> {
        self.forget_for(args, DataClass::Pii)
    }

    /// [`Memory::forget`] among the topics a run that may see up to `max` may see (step 8).
    pub fn forget_for(&self, args: &ForgetArgs, max: DataClass) -> Result<String, String> {
        let id = args.id.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let query = args
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let words: Vec<String> = query
            .map(|q| {
                q.to_lowercase()
                    .split_whitespace()
                    .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string())
                    .filter(|w| w.chars().count() >= 2)
                    .collect()
            })
            .unwrap_or_default();
        if id.is_none() && words.is_empty() {
            return Err("give the id of the entry (m17) or words it contains (query)".into());
        }
        let _guard = self.lock();
        let (docs, _) = self.visible_docs(max)?;
        let matches = |e: &Entry| match id {
            Some(id) => e.id.as_deref() == Some(id),
            None => {
                let f = e.fact.to_lowercase();
                words.iter().all(|w| f.contains(w.as_str()))
            }
        };
        let hits: usize = docs
            .iter()
            .map(|(_, d)| d.entries().filter(|e| matches(e)).count())
            .sum();
        if hits == 0 {
            return Err(match id {
                Some(id) => format!("there is no entry {id}"),
                None => format!("no entry contains {:?}", query.unwrap_or_default()),
            });
        }
        if hits > MAX_FORGET {
            return Err(format!(
                "{hits} entries contain {:?}, that is more than {MAX_FORGET}: be more precise or forget them by id",
                query.unwrap_or_default()
            ));
        }
        let mut removed = Vec::new();
        for (topic, doc) in docs {
            if !doc.entries().any(&matches) {
                continue;
            }
            // step 8e: remove from the file as it is right now
            let gone = self.change_doc(&topic, |doc| {
                let mut gone = Vec::new();
                doc.lines.retain(|l| match l {
                    Line::Entry(e) if matches(e) => {
                        gone.push(format!(
                            "{} ({}, {topic})",
                            e.fact,
                            e.id.as_deref().unwrap_or("?")
                        ));
                        false
                    }
                    _ => true,
                });
                Ok(gone)
            })?;
            removed.extend(gone);
        }
        Ok(format!("Forgotten: {}", removed.join("; ")))
    }

    /// `memory_update`: new text for an entry, or mark it outdated (or current again).
    pub fn update(&self, args: &UpdateArgs) -> Result<String, String> {
        self.update_for(args, DataClass::Pii)
    }

    /// [`Memory::update`] among the topics a run that may see up to `max` may see (step 8).
    pub fn update_for(&self, args: &UpdateArgs, max: DataClass) -> Result<String, String> {
        let id = args.id.trim();
        let fact = match args.fact.as_deref() {
            Some(f) => Some(clean_fact(f)?),
            None => None,
        };
        if fact.is_none() && args.outdated.is_none() {
            return Err("give the new fact or outdated".into());
        }
        let _guard = self.lock();
        let (docs, _) = self.visible_docs(max)?;
        let today = self.today();
        for (topic, doc) in docs {
            if !doc.entries().any(|e| e.id.as_deref() == Some(id)) {
                continue;
            }
            // step 8e: change the entry in the file as it is right now
            return self.change_doc(&topic, |doc| {
                let Some(e) = doc.entries_mut().find(|e| e.id.as_deref() == Some(id)) else {
                    return Err(format!(
                        "there is no entry {id} any more (changed meanwhile)"
                    ));
                };
                let old = e.fact.clone();
                if let Some(f) = &fact {
                    e.fact = f.clone();
                }
                match args.outdated {
                    Some(true) if e.outdated.is_none() => e.outdated = Some(today.clone()),
                    Some(false) => e.outdated = None,
                    _ => {}
                }
                Ok(format!(
                    "Updated {id} under {topic}: {}{}{}",
                    e.fact,
                    if fact.is_some() && old != e.fact {
                        format!(" (was: {old})")
                    } else {
                        String::new()
                    },
                    if e.outdated.is_some() {
                        " [outdated]"
                    } else {
                        ""
                    }
                ))
            });
        }
        Err(format!("there is no entry {id}"))
    }
}

/// One entry in the context: `- fact (m17)`.
fn context_line(e: &Entry) -> String {
    match &e.id {
        Some(id) => format!("- {} ({id})\n", e.fact),
        None => format!("- {}\n", e.fact),
    }
}

fn topic_rank(topic: &str) -> usize {
    TOPICS
        .iter()
        .position(|(t, _)| *t == topic)
        .unwrap_or(TOPICS.len())
}

/// German heading of a topic.
pub fn topic_heading(topic: &str) -> String {
    TOPICS
        .iter()
        .find(|(t, _)| *t == topic)
        .map(|(_, h)| h.to_string())
        .unwrap_or_else(|| {
            let mut c = topic.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
                .replace(['_', '-'], " ")
        })
}

/// The data class of a new topic file in the cockpit (step 8): about the person, the people in
/// their life and their places is `pii`, the rest `confidential`.
pub fn default_class(topic: &str) -> DataClass {
    if matches!(topic, "person" | "people" | "places") {
        DataClass::Pii
    } else {
        DataClass::Confidential
    }
}

/// A topic is a short lower case word (also the file name).
pub fn valid_topic(topic: &str) -> Result<String, String> {
    let ok = !topic.is_empty()
        && topic.len() <= 32
        && topic
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && !topic.starts_with('-');
    if ok {
        Ok(topic.to_string())
    } else {
        Err(format!(
            "topic {topic:?} must be one short lower case word (a-z, 0-9, _ or -), e.g. person, people, places, preferences, routines"
        ))
    }
}

/// One line, no comment markers, not too long, no secret.
fn clean_fact(fact: &str) -> Result<String, String> {
    let fact = fact
        .replace("<!--", "")
        .replace("-->", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let fact = fact.trim_start_matches(['-', '*', ' ']).to_string();
    if fact.is_empty() {
        return Err("the fact is empty".into());
    }
    if fact.chars().count() > MAX_FACT_CHARS {
        return Err(format!(
            "the fact is longer than {MAX_FACT_CHARS} characters: remember the essence in one sentence"
        ));
    }
    if let Some(why) = looks_secret(&fact) {
        return Err(format!(
            "not remembered: {why}. Passwords, PINs, keys and other secrets never go into the memory; tell the person so in one sentence"
        ));
    }
    Ok(fact)
}

/// For finding the same fact twice: lower case words only.
fn fact_key(fact: &str) -> String {
    fact.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> (tempfile::TempDir, Memory) {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::new(dir.path(), "Europe/Berlin");
        (dir, m)
    }

    fn add(m: &Memory, fact: &str, topic: &str) -> Result<String, String> {
        m.add(&AddArgs {
            fact: fact.into(),
            topic: Some(topic.into()),
            source: None,
        })
    }

    #[test]
    fn in_the_cockpit_with_front_matter_and_data_classes() {
        let dir = tempfile::tempdir().unwrap();
        let m = Memory::in_cockpit(
            dir.path().join("memory/archy"),
            dir.path().join("data/lessons.md"),
            "Europe/Berlin",
        );
        assert!(m.is_in_cockpit());
        add(&m, "Heißt Max.", "person").unwrap();
        add(&m, "Mag Nussbaum.", "preferences").unwrap();
        let text = std::fs::read_to_string(dir.path().join("memory/archy/person.md")).unwrap();
        let (meta, body) = split_front_matter(&text);
        let meta = meta.unwrap();
        assert_eq!(meta.get("type"), Some("note"));
        assert_eq!(meta.get("status"), Some("draft"));
        assert_eq!(meta.get("data_class"), Some("pii"));
        assert_eq!(
            meta.get("title"),
            Some("Archys Gedächtnis: Über die Person")
        );
        assert!(body.contains("- Heißt Max. <!-- id=m1 since="), "{body}");
        let prefs =
            std::fs::read_to_string(dir.path().join("memory/archy/preferences.md")).unwrap();
        assert!(prefs.contains("data_class: confidential"), "{prefs}");
        // the conversation sees all, the background not the person's own data
        let all = m.context_for(DataClass::Pii).0.unwrap();
        assert!(
            all.contains("Heißt Max") && all.contains("Nussbaum"),
            "{all}"
        );
        let bg = m.context_for(DataClass::Confidential).0.unwrap();
        assert!(!bg.contains("Heißt Max") && bg.contains("Nussbaum"), "{bg}");
        let list = m
            .list_for(&ListArgs::default(), DataClass::Confidential)
            .unwrap();
        assert!(
            list.contains("1 entries have data_class above confidential"),
            "{list}"
        );
        assert!(!list.contains("Heißt Max"), "{list}");
        // a run that may not see it cannot change it either
        assert!(
            m.forget_for(
                &ForgetArgs {
                    id: Some("m1".into()),
                    query: None
                },
                DataClass::Confidential
            )
            .is_err()
        );
        // the last entry forgotten: the file goes
        m.forget(&ForgetArgs {
            id: Some("m2".into()),
            query: None,
        })
        .unwrap();
        assert!(!dir.path().join("memory/archy/preferences.md").exists());
        // text someone wrote into the file by hand keeps it, also without entries
        add(&m, "Mag Kirschholz", "preferences").unwrap();
        let prefs_path = dir.path().join("memory/archy/preferences.md");
        let with_hand = std::fs::read_to_string(&prefs_path).unwrap()
            + "\nVon Hand: Holzarten nur als Hinweis.\n";
        std::fs::write(&prefs_path, &with_hand).unwrap();
        m.forget(&ForgetArgs {
            id: None,
            query: Some("Kirschholz".into()),
        })
        .unwrap();
        let kept = std::fs::read_to_string(&prefs_path).unwrap();
        assert!(kept.contains("Von Hand: Holzarten"), "{kept}");
        assert!(!kept.contains("Kirschholz"), "{kept}");
        // the person changes the class by hand: it counts
        std::fs::write(
            dir.path().join("memory/archy/person.md"),
            text.replace("data_class: pii", "data_class: internal"),
        )
        .unwrap();
        assert!(
            m.context_for(DataClass::Confidential)
                .0
                .unwrap()
                .contains("Heißt Max")
        );
    }

    #[test]
    fn syncthing_conflict_copies_are_not_read() {
        let (dir, m) = mem();
        add(&m, "Trinkt Kaffee schwarz", "preferences").unwrap();
        std::fs::write(
            dir.path()
                .join("memory/preferences.sync-conflict-20261203-101500-ABCDEF7.md"),
            "- Trinkt Tee <!-- id=m99 -->\n",
        )
        .unwrap();
        let (text, _) = m.context();
        let text = text.unwrap();
        assert!(text.contains("Kaffee"));
        assert!(!text.contains("Tee"), "{text}");
        assert_eq!(m.topics(), vec!["preferences".to_string()]);
    }

    #[test]
    fn entry_lines_roundtrip() {
        let l = "- Trinkt Kaffee schwarz <!-- id=m17 since=2026-12-02 source=conversation -->";
        let e = Entry::parse(l).unwrap();
        assert_eq!(e.id.as_deref(), Some("m17"));
        assert_eq!(e.fact, "Trinkt Kaffee schwarz");
        assert_eq!(e.line(), l);
        let o = Entry::parse("- Wohnt in Musterstadt <!-- id=m2 since=2026-01-01 source=conversation outdated=2026-12-10 x=y -->").unwrap();
        assert_eq!(o.outdated.as_deref(), Some("2026-12-10"));
        assert_eq!(o.extra, vec![("x".into(), "y".into())]);
        assert!(o.line().ends_with("outdated=2026-12-10 x=y -->"));
        let plain = Entry::parse("  - Mag Katzen").unwrap();
        assert!(plain.id.is_none());
        assert_eq!(plain.line(), "- Mag Katzen");
        assert!(Entry::parse("# Vorlieben").is_none());
        assert!(Entry::parse("-").is_none());
    }

    #[test]
    fn add_list_forget_update() {
        let (dir, m) = mem();
        let rev0 = m.rev();
        assert!(m.context().0.is_none());
        let r = add(&m, "Trinkt Kaffee am liebsten schwarz.", "preferences").unwrap();
        assert!(r.contains("m1"), "{r}");
        let rev1 = m.rev();
        assert!(rev1 > rev0);
        add(&m, "Heißt Emma.", "person").unwrap();
        add(&m, "Lena ist die Tochter.", "people").unwrap();
        // the same fact again
        let again = add(&m, "trinkt Kaffee am liebsten schwarz", "preferences").unwrap();
        assert!(again.starts_with("Already remembered as m1"), "{again}");
        let file = std::fs::read_to_string(dir.path().join("memory/preferences.md")).unwrap();
        assert!(file.starts_with("- Trinkt Kaffee am liebsten schwarz. <!-- id=m1 since="));
        assert!(file.contains("source=conversation -->"));

        let (ctx, rev) = m.context();
        let ctx = ctx.unwrap();
        assert!(rev >= rev1);
        // standard order: person, people, preferences
        let p = ctx.find("## Über die Person").unwrap();
        let q = ctx.find("## Menschen").unwrap();
        let r = ctx.find("## Vorlieben").unwrap();
        assert!(p < q && q < r, "{ctx}");
        assert!(ctx.contains("- Heißt Emma. (m2)"));

        let list = m.list(&ListArgs::default()).unwrap();
        assert!(
            list.contains("Trinkt Kaffee am liebsten schwarz. (m1, seit "),
            "{list}"
        );
        assert!(list.contains("3 entries"));
        let only = m
            .list(&ListArgs {
                topic: Some("people".into()),
            })
            .unwrap();
        assert!(only.contains("Lena") && !only.contains("Kaffee"));

        let u = m
            .update(&UpdateArgs {
                id: "m2".into(),
                fact: Some("Heißt Emmeline, wird Emma genannt.".into()),
                outdated: None,
            })
            .unwrap();
        assert!(u.contains("(was: Heißt Emma.)"), "{u}");
        m.update(&UpdateArgs {
            id: "m3".into(),
            fact: None,
            outdated: Some(true),
        })
        .unwrap();
        let ctx = m.context().0.unwrap();
        assert!(!ctx.contains("Lena"), "outdated entries stay out: {ctx}");
        assert!(
            m.list(&ListArgs::default())
                .unwrap()
                .contains("veraltet seit")
        );
        assert!(
            m.update(&UpdateArgs {
                id: "m99".into(),
                fact: Some("x".into()),
                outdated: None
            })
            .is_err()
        );

        let f = m
            .forget(&ForgetArgs {
                id: None,
                query: Some("kaffee SCHWARZ".into()),
            })
            .unwrap();
        assert!(f.contains("Trinkt Kaffee"), "{f}");
        assert!(!dir.path().join("memory/preferences.md").exists());
        assert!(
            m.forget(&ForgetArgs {
                id: None,
                query: Some("Kaffee".into())
            })
            .is_err()
        );
        m.forget(&ForgetArgs {
            id: Some("m3".into()),
            query: None,
        })
        .unwrap();
        assert!(!dir.path().join("memory/people.md").exists());
        // ids are not given twice
        let r = add(&m, "Mag Jazz.", "preferences").unwrap();
        assert!(r.contains("m3"), "{r}");
    }

    #[test]
    fn hand_edits_count() {
        let (dir, m) = mem();
        std::fs::create_dir_all(dir.path().join("memory")).unwrap();
        std::fs::write(
            dir.path().join("memory/places.md"),
            "# Orte\n\n- Wohnt in Nürnberg\n",
        )
        .unwrap();
        let (ctx, rev) = m.context();
        assert!(
            ctx.unwrap().contains("- Wohnt in Nürnberg\n")
                || m.context().0.unwrap().contains("- Wohnt in Nürnberg")
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(
            dir.path().join("memory/places.md"),
            "# Orte\n\n- Wohnt in Nürnberg\n- Arbeitet in Erlangen\n",
        )
        .unwrap();
        let (ctx2, rev2) = m.context();
        assert!(rev2 > rev);
        assert!(ctx2.unwrap().contains("Erlangen"));
        // the next change gives the hand-written lines ids and keeps the heading
        add(&m, "Geht samstags auf den Markt.", "routines").unwrap();
        let text = std::fs::read_to_string(dir.path().join("memory/places.md")).unwrap();
        assert!(
            text.starts_with("# Orte\n\n- Wohnt in Nürnberg <!-- id=m1 -->\n"),
            "{text}"
        );
        assert!(text.contains("- Arbeitet in Erlangen <!-- id=m2 -->"));
        let r = std::fs::read_to_string(dir.path().join("memory/routines.md")).unwrap();
        assert!(r.contains("id=m3"), "{r}");
    }

    #[test]
    fn lessons_come_after_the_topics() {
        let (dir, m) = mem();
        std::fs::write(
            dir.path().join(LESSONS_FILE),
            "# Lehren\n- Bei Zugverbindungen immer die Abfahrtszeit nennen <!-- id=l1 since=2026-12-03 -->\n",
        )
        .unwrap();
        let ctx = m.context().0.unwrap();
        assert!(
            ctx.contains(
                "## Lehren (bestätigt)\n- Bei Zugverbindungen immer die Abfahrtszeit nennen (l1)"
            ),
            "{ctx}"
        );
        add(&m, "Heißt Emma.", "person").unwrap();
        let ctx = m.context().0.unwrap();
        assert!(ctx.find("Heißt Emma").unwrap() < ctx.find("## Lehren").unwrap());
        // the lessons are not touched
        m.forget(&ForgetArgs {
            id: None,
            query: Some("Zugverbindungen".into()),
        })
        .unwrap_err();
    }

    #[test]
    fn context_is_cut_at_8000_chars() {
        let (_dir, m) = mem();
        for i in 0..200 {
            add(
                &m,
                &format!("Eintrag Nummer {i} mit etwas Text, damit es lang genug wird."),
                if i % 2 == 0 { "person" } else { "routines" },
            )
            .unwrap();
        }
        let ctx = m.context().0.unwrap();
        assert!(ctx.len() <= MAX_CONTEXT_CHARS, "{}", ctx.len());
        assert!(ctx.contains("(gekürzt: "), "{ctx}");
        assert!(ctx.contains("weitere Einträge, alle mit memory_list)"));
    }

    #[test]
    fn secrets_are_refused() {
        let (_dir, m) = mem();
        for s in [
            "Das WLAN-Passwort ist Sonne123",
            "Sein GitHub-Token: ghp_a8F3kLm29QxZ7rT1vB4nY6wE0pS5",
            "API key sk-proj-AbC123dEf456GhI789",
            "Die PIN der Karte ist 4711",
            "Schlüssel 3f786850e387550fdab836ed7e6dc881de23001b",
            "steht in ~/projects/archentic/secrets/wlan",
        ] {
            let e = add(&m, s, "person").unwrap_err();
            assert!(e.starts_with("not remembered: "), "{s}: {e}");
        }
        for s in [
            "Wohnt in der Hauptstraße 12, 90402 Nürnberg",
            "Telefon von Lena: +49 911 1234567",
            "Hat die IBAN DE89370400440532013000 für die Miete",
            "Mag https://www.tagesschau.de/inland/regional/bayern",
            "Arbeitet mit Rust und Python",
        ] {
            assert!(looks_secret(s).is_none(), "{s}");
        }
    }

    #[test]
    fn topics_are_checked() {
        let (_dir, m) = mem();
        assert!(add(&m, "x", "../etc").is_err());
        assert!(add(&m, "x", "Vor lieben").is_err());
        assert!(
            add(&m, "Mag Tee", "Hobbys").is_ok(),
            "upper case is lowered"
        );
        assert!(add(&m, "", "person").is_err());
        assert_eq!(topic_heading("hobbys"), "Hobbys");
        assert_eq!(topic_heading("places"), "Orte");
    }
}
