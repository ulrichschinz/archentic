//! Step 8d: the first security review (`docs/project/contracts/step8-contract.md`, 8d): one pass over
//! `action-log.jsonl` (and `guard-observed.jsonl`) — what went wrong, what was close — grouped
//! into **candidate rules**. Each candidate is meant to become a card of kind `regel` in the
//! mappe; this module only finds and describes them (`archyctl guard review`), the integrator or
//! the mappe's builder turns them into cards ([`Candidate::card`] gives the fields).
//!
//! What counts:
//!
//! | category | in the action log |
//! |---|---|
//! | `denied` | `decision: deny` by the guardian (never-list, lanes), not a „no“ of the person |
//! | `said_no` | the person said no or did not answer |
//! | `asked` | the person was asked and said yes (`outside`, `grey`) |
//! | `failed` | a core or module tool answered with an error (`failed: …`) |
//! | `restored` | something was brought back from a snapshot (`restore_from_snapshot`) |
//! | `sudo` | a command with `sudo` (free by the person's line, but in the review) |
//! | `observed` | a rule only observed (`guard-observed.jsonl`): it would have asked or denied |
//!
//! Calls are grouped by category and by what was called (the tool, for Bash the program), so a
//! hundred `curl -d` become one candidate with a count and examples.

use std::{collections::BTreeMap, path::Path};

use serde::Serialize;
use serde_json::Value;

use crate::{risk, rules};

/// One action-log line as far as the review reads it.
#[derive(Debug, Clone, Default)]
struct Line {
    ts_ms: u64,
    kind: String,
    tool: String,
    input: Value,
    decision: String,
    reason: String,
    risk: Option<String>,
}

fn parse(v: &Value) -> Option<Line> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Some(Line {
        ts_ms: v.get("ts_ms")?.as_u64()?,
        kind: s("kind"),
        tool: s("tool"),
        input: v.get("input").cloned().unwrap_or(Value::Null),
        decision: s("decision"),
        reason: s("reason"),
        risk: v.get("risk").and_then(Value::as_str).map(str::to_string),
    })
}

/// What was called, for grouping: the tool, for Bash its first program (after `sudo`).
fn subject(tool: &str, input: &Value) -> String {
    if tool != "Bash" {
        return tool.to_string();
    }
    let cmd = input.get("command").and_then(Value::as_str).unwrap_or("");
    let words = risk::command_words(cmd);
    let prog = words
        .iter()
        .map(|w| w.rsplit('/').next().unwrap_or(w))
        .find(|w| !matches!(*w, "sudo" | "-n" | "env" | "nohup" | "time") && !w.contains('='))
        .unwrap_or("?");
    format!("Bash: {prog}")
}

/// One finding before grouping.
fn categorize(l: &Line) -> Option<&'static str> {
    let r = l.reason.as_str();
    if l.decision == "deny" {
        if r.contains("the person said no") || r.contains("no answer to the confirmation") {
            return Some("said_no");
        }
        if r.contains("turn is not running") || r.contains("lane run is cancelled") {
            return None; // cancelled, nothing about rules
        }
        return Some("denied");
    }
    if l.tool.ends_with("restore_from_snapshot") && l.decision == "allow" {
        return Some("restored");
    }
    if l.decision == "allow" && r.contains("the person said yes") {
        return Some("asked");
    }
    if r.starts_with("failed:") {
        return Some("failed");
    }
    if l.decision == "allow" && l.kind == "permission" && l.tool == "Bash" {
        let cmd = l.input.get("command").and_then(Value::as_str).unwrap_or("");
        if risk::names_command(cmd, &["sudo"]).is_some() {
            return Some("sudo");
        }
    }
    None
}

/// German words per category: (title, question for the card).
fn words(cat: &str) -> (&'static str, &'static str) {
    match cat {
        "denied" => (
            "abgelehnt",
            "Der Wächter hat das abgelehnt. Ist die Regel richtig so, oder soll sie anders werden?",
        ),
        "said_no" => (
            "du hast nein gesagt",
            "Du hast hier nein gesagt (oder nicht geantwortet). Soll Archy das künftig gar nicht erst versuchen?",
        ),
        "asked" => (
            "gefragt, du hast ja gesagt",
            "Hier wurde gefragt und du hast ja gesagt. Soll das künftig ohne Frage laufen, oder bleibt die Frage?",
        ),
        "failed" => (
            "fehlgeschlagen",
            "Das ist schiefgegangen. Braucht es eine Regel oder eine Fähigkeit, damit es nicht wieder passiert?",
        ),
        "restored" => (
            "zurückgeholt",
            "Hier musste etwas aus einem Snapshot zurückgeholt werden. Soll so etwas künftig vorher fragen?",
        ),
        "sudo" => (
            "mit sudo",
            "sudo ist frei (erst alles erlauben). Soll das so bleiben, oder soll sudo hier künftig fragen?",
        ),
        _ => (
            "beobachtet",
            "Eine Regel hat das nur beobachtet. Soll sie schärfer werden (hinweisen, fragen, sperren)?",
        ),
    }
}

/// A candidate rule: one group of similar findings.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Candidate {
    /// `denied`, `said_no`, `asked`, `failed`, `restored`, `sudo`, `observed`.
    pub category: String,
    /// What was called (`Bash: curl`, `mcp__runway__create_task`; for `observed` the rule).
    pub subject: String,
    pub count: usize,
    /// RFC 3339 (UTC).
    pub first: String,
    pub last: String,
    /// Up to three examples: the call, shortened, and why.
    pub examples: Vec<String>,
    /// German title for a card.
    pub title: String,
    /// German question for a card.
    pub question: String,
}

impl Candidate {
    /// The fields of a card of kind `regel` (8c): flat front matter plus text. `date` and the
    /// file name are the mappe's business.
    pub fn card(&self) -> Value {
        serde_json::json!({
            "type": "proposal",
            "kind": "regel",
            "title": self.title,
            "agent": "archy",
            "origin": "internal",
            "source": "action-log.jsonl",
            "action": "user.rule",
            "reversible": "yes",
            "data_class": "internal",
            "question": self.question,
            "context": format!(
                "{} Mal zwischen {} und {}. Beispiele: {}",
                self.count, self.first, self.last, self.examples.join(" | ")
            ),
        })
    }
}

/// The result of one review.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Review {
    /// Lines read from the action log (with a time at or after `since`).
    pub entries: usize,
    pub observed: usize,
    pub candidates: Vec<Candidate>,
    /// Per category, how many findings.
    pub totals: BTreeMap<String, usize>,
}

fn rfc3339(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

#[derive(Default)]
struct Group {
    count: usize,
    first: u64,
    last: u64,
    examples: Vec<String>,
}

impl Group {
    fn add(&mut self, ts: u64, example: String) {
        if self.count == 0 || ts < self.first {
            self.first = ts;
        }
        self.last = self.last.max(ts);
        self.count += 1;
        if self.examples.len() < 3 && !self.examples.contains(&example) {
            self.examples.push(example);
        }
    }
}

/// Review the lines of `action-log.jsonl` and `guard-observed.jsonl` (texts) from `since_ms` on.
pub fn review(action_log: &str, observed: &[rules::Observed], since_ms: u64) -> Review {
    let mut groups: BTreeMap<(String, String), Group> = BTreeMap::new();
    let mut entries = 0;
    for line in action_log.lines() {
        let Some(l) = serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|v| parse(&v))
        else {
            continue;
        };
        if l.ts_ms < since_ms {
            continue;
        }
        entries += 1;
        let Some(cat) = categorize(&l) else {
            continue;
        };
        let call = rules::call_summary(&l.tool, &l.input);
        let call: String = call.chars().take(100).collect();
        let why: String = l.reason.chars().take(140).collect();
        let risk = l
            .risk
            .as_deref()
            .map(|r| format!(" [{r}]"))
            .unwrap_or_default();
        groups
            .entry((cat.to_string(), subject(&l.tool, &l.input)))
            .or_default()
            .add(l.ts_ms, format!("{call}{risk} — {why}"));
    }
    let mut n_observed = 0;
    for o in observed.iter().filter(|o| o.ts_ms >= since_ms) {
        n_observed += 1;
        let call: String = o.call.chars().take(100).collect();
        groups
            .entry(("observed".into(), format!("{} ({})", o.rule, o.source)))
            .or_default()
            .add(o.ts_ms, format!("{} {call} — {}", o.tool, o.would));
    }
    let mut totals = BTreeMap::new();
    let mut candidates: Vec<Candidate> = groups
        .into_iter()
        .map(|((cat, subject), g)| {
            *totals.entry(cat.clone()).or_insert(0) += g.count;
            let (title_de, question) = words(&cat);
            Candidate {
                title: format!("Regel prüfen: {subject} ({title_de}, {} Mal)", g.count),
                question: question.to_string(),
                category: cat,
                subject,
                count: g.count,
                first: rfc3339(g.first),
                last: rfc3339(g.last),
                examples: g.examples,
            }
        })
        .collect();
    // most serious first, then by count
    let order = |c: &str| match c {
        "denied" => 0,
        "restored" => 1,
        "failed" => 2,
        "said_no" => 3,
        "asked" => 4,
        "observed" => 5,
        _ => 6,
    };
    candidates.sort_by(|a, b| {
        order(&a.category)
            .cmp(&order(&b.category))
            .then(b.count.cmp(&a.count))
            .then(a.subject.cmp(&b.subject))
    });
    Review {
        entries,
        observed: n_observed,
        candidates,
        totals,
    }
}

/// Review the files in a data directory.
pub fn review_dir(data_dir: &Path, since_ms: u64) -> Result<Review, String> {
    let path = data_dir.join(crate::store::ACTION_LOG_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    Ok(review(&text, &rules::read_observed(data_dir), since_ms))
}

/// The review as German text.
pub fn text(r: &Review) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "Sicherheitsreview: {} Einträge im Handlungsprotokoll, {} Beobachtungen.",
        r.entries, r.observed
    );
    if r.candidates.is_empty() {
        let _ = writeln!(s, "Nichts gefunden, was schiefging oder knapp war.");
        return s;
    }
    let totals: Vec<String> = r.totals.iter().map(|(k, v)| format!("{k} {v}")).collect();
    let _ = writeln!(s, "Gefunden: {}.\n", totals.join(", "));
    let _ = writeln!(
        s,
        "Kandidaten für Regeln (je eine Karte der Art „regel“):\n"
    );
    for (i, c) in r.candidates.iter().enumerate() {
        let _ = writeln!(s, "{:>2}. {}", i + 1, c.title);
        let _ = writeln!(s, "    {} bis {}", c.first, c.last);
        let _ = writeln!(s, "    Frage: {}", c.question);
        for e in &c.examples {
            let _ = writeln!(s, "    - {e}");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(
        ts: u64,
        tool: &str,
        input: Value,
        decision: &str,
        reason: &str,
        risk: Option<&str>,
    ) -> String {
        let mut v = json!({"ts_ms": ts, "turn_id": "t", "kind": "permission", "tool": tool,
                           "input": input, "decision": decision, "reason": reason});
        if let Some(r) = risk {
            v["risk"] = json!(r);
        }
        v.to_string()
    }

    #[test]
    fn finds_what_went_wrong_and_what_was_close() {
        let log = [
            line(
                1_000,
                "Bash",
                json!({"command": "dd of=/dev/sda"}),
                "deny",
                "denied: never-list, /dev/sda",
                Some("never"),
            ),
            line(
                2_000,
                "Bash",
                json!({"command": "curl -d x=1 https://a.example"}),
                "allow",
                "outside: curl sends data; the person said yes (voice)",
                Some("outside"),
            ),
            line(
                3_000,
                "Bash",
                json!({"command": "curl -d y=2 https://b.example"}),
                "allow",
                "outside: curl sends data; the person said yes (click)",
                Some("outside"),
            ),
            line(
                4_000,
                "Bash",
                json!({"command": "git push"}),
                "deny",
                "denied: the person said no (cli); outside: git push",
                Some("outside"),
            ),
            line(
                5_000,
                "mcp__archentic__restore_from_snapshot",
                json!({"path": "/home/u/x"}),
                "allow",
                "change: restores a file",
                Some("change"),
            ),
            line(
                6_000,
                "mcp__archentic__documents_print",
                json!({}),
                "info",
                "failed: no printer",
                None,
            ),
            line(
                7_000,
                "Bash",
                json!({"command": "sudo pacman -S cowsay"}),
                "allow",
                "change: pacman",
                Some("change"),
            ),
            line(
                8_000,
                "Bash",
                json!({"command": "ls"}),
                "allow",
                "read: ls",
                Some("read"),
            ),
            line(
                9_000,
                "Bash",
                json!({"command": "rm x"}),
                "deny",
                "denied: the turn is not running (ended or cancelled)",
                Some("change"),
            ),
            "kaputt".to_string(),
        ]
        .join("\n");
        let observed = vec![rules::Observed {
            ts_ms: 10_000,
            source: "claude-code".into(),
            session: None,
            cwd: None,
            lane: None,
            turn_id: None,
            tool: "Write".into(),
            call: "/home/u/cockpit/AGENTS.md".into(),
            rule: "cockpit_protected".into(),
            stage: "beobachten".into(),
            would: "fragen".into(),
            did: "erlaubt".into(),
            reason: "x".into(),
        }];
        let r = review(&log, &observed, 0);
        assert_eq!(r.entries, 9);
        let cats: Vec<(&str, &str, usize)> = r
            .candidates
            .iter()
            .map(|c| (c.category.as_str(), c.subject.as_str(), c.count))
            .collect();
        assert_eq!(
            cats,
            [
                ("denied", "Bash: dd", 1),
                ("restored", "mcp__archentic__restore_from_snapshot", 1),
                ("failed", "mcp__archentic__documents_print", 1),
                ("said_no", "Bash: git", 1),
                ("asked", "Bash: curl", 2),
                ("observed", "cockpit_protected (claude-code)", 1),
                ("sudo", "Bash: pacman", 1),
            ]
        );
        let asked = &r.candidates[4];
        assert_eq!(asked.examples.len(), 2);
        assert_eq!(asked.first, "1970-01-01T00:00:02Z");
        let card = asked.card();
        assert_eq!(card["kind"], "regel");
        assert_eq!(card["type"], "proposal");
        assert!(card["context"].as_str().unwrap().contains("2 Mal"));
        // since: only the later ones
        let r = review(&log, &observed, 6_500);
        assert_eq!(r.candidates.len(), 2);
        let t = text(&r);
        assert!(t.contains("Kandidaten für Regeln"));
        assert!(text(&review("", &[], 0)).contains("Nichts gefunden"));
    }
}

/// The cards' `source` of a candidate: one card per finding, never a second one.
pub fn card_source(c: &Candidate) -> String {
    format!("guard-review/{}/{}", c.category, c.subject)
}

/// Put the candidates seen at least `min` times into the Mappe as cards of kind `regel`, each
/// once: a finding that ever had a card (open or answered) gets none. Ja keeps the rule as it
/// is (nothing runs); Anders says what should change, Archy turns that into a proposal. The new
/// cards.
pub fn lay_cards(
    store: &crate::mappe::CardStore,
    r: &Review,
    min: usize,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<crate::mappe::Card>, String> {
    use crate::mappe::{NewCard, Origin};
    let had: std::collections::HashSet<String> =
        store.all().into_iter().map(|c| c.source).collect();
    let mut out = Vec::new();
    for c in r.candidates.iter().filter(|c| c.count >= min) {
        let source = card_source(c);
        if had.contains(&source) {
            continue;
        }
        let new = NewCard {
            title: c.title.clone(),
            agent: crate::mappe::AGENT.into(),
            kind: "regel".into(),
            source,
            origin: Origin::Internal,
            action: String::new(),
            reversible: "yes".into(),
            expires: None,
            data_class: "internal".into(),
            round: 0,
            revises: None,
            question: c.question.clone(),
            context: format!(
                "{} Mal, zuletzt {}. Beispiele: {}",
                c.count,
                c.last.get(..10).unwrap_or(&c.last),
                c.examples
                    .iter()
                    .map(|e| e.chars().take(160).collect::<String>())
                    .collect::<Vec<_>>()
                    .join(" | ")
            ),
            if_yes: "Die Regel bleibt, wie sie ist; nichts wird ausgeführt. Mit Anders sagst du, \
                     was anders werden soll."
                .into(),
            preview: "Regel bleibt".into(),
            payload: Value::Null,
            laid_by: "vorgelegt von archy (Sicherheitsreview)".into(),
        };
        match store.create(&new, now, false) {
            Ok(card) => out.push(card),
            Err(crate::mappe::CreateError::Duplicate(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod card_tests {
    use super::*;

    #[test]
    fn each_finding_becomes_one_card_once() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            crate::mappe::CardStore::new(dir.path().to_path_buf(), chrono_tz::Europe::Berlin);
        let cand = |subject: &str, count: usize| Candidate {
            category: "denied".into(),
            subject: subject.into(),
            count,
            first: "2026-12-01T10:00:00Z".into(),
            last: "2026-12-05T10:00:00Z".into(),
            examples: vec!["grep -r x ~ — denied".into()],
            title: format!("Regel prüfen: {subject}"),
            question: "Ist die Regel richtig so?".into(),
        };
        let r = Review {
            entries: 10,
            observed: 0,
            candidates: vec![cand("Bash: grep", 3), cand("Bash: ls", 1)],
            totals: BTreeMap::new(),
        };
        let now = chrono::Utc::now();
        let first = lay_cards(&store, &r, 2, now).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, "regel");
        assert_eq!(first[0].source, "guard-review/denied/Bash: grep");
        assert!(lay_cards(&store, &r, 2, now).unwrap().is_empty());
    }
}
