//! The folder of the cards: `<cockpit>/proposals/` (or `<data_dir>/proposals/` without a
//! cockpit). Every agent may put cards there; the store reads all of them, writes new ones and
//! changes status and chronicle. Syncthing conflict copies (`*.sync-conflict-*`) are never read,
//! changed or removed.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use tracing::warn;

use super::card::{self, Card, NewCard, Status};

/// Why a new card was not written.
#[derive(Debug, Clone, PartialEq)]
pub enum CreateError {
    /// An open card with the same source (and, for the guardian, the same payload) exists.
    Duplicate(String),
    Invalid(String),
}

impl std::fmt::Display for CreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateError::Duplicate(id) => {
                write!(f, "Dazu liegt schon eine offene Karte in der Mappe ({id}).")
            }
            CreateError::Invalid(why) => write!(f, "{why}"),
        }
    }
}

/// The cards of one folder.
#[derive(Debug)]
pub struct CardStore {
    dir: PathBuf,
    tz: Tz,
    /// One writer at a time inside this process (other agents write through Syncthing; every
    /// change reads the file again first).
    lock: Mutex<()>,
}

impl CardStore {
    pub fn new(dir: impl Into<PathBuf>, tz: Tz) -> Self {
        Self {
            dir: dir.into(),
            tz,
            lock: Mutex::new(()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn tz(&self) -> Tz {
        self.tz
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Every card in the folder (all agents, all states), sorted by file name.
    pub fn all(&self) -> Vec<Card> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "md") && p.is_file())
            .filter(|p| !crate::brain::skip_conflict(p))
            // the folder's README for people (the cockpit's proposals/README.md) is no card
            .filter(|p| p.file_name().is_none_or(|n| n != "README.md"))
            .collect();
        paths.sort();
        paths
            .into_iter()
            .filter_map(|p| {
                let text = std::fs::read_to_string(&p).ok()?;
                match card::parse(&p, &text) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        warn!(path = %p.display(), "not a card: {e}");
                        None
                    }
                }
            })
            .collect()
    }

    /// The open cards in the order of the stack: by expiry (soonest first, none last), then age
    /// (oldest first).
    pub fn open(&self) -> Vec<Card> {
        let mut open: Vec<Card> = self
            .all()
            .into_iter()
            .filter(|c| c.status == Status::Open)
            .collect();
        sort_stack(&mut open);
        open
    }

    /// One card by id (file name without `.md`).
    pub fn get(&self, id: &str) -> Result<Card, String> {
        let id = id.trim().trim_end_matches(".md");
        if id.is_empty() || id.contains('/') || id.contains("..") || card_is_conflict(id) {
            return Err(format!("Keine Karte {id:?} in der Mappe."));
        }
        let path = self.dir.join(format!("{id}.md"));
        let text = std::fs::read_to_string(&path)
            .map_err(|_| format!("Keine Karte {id} in der Mappe."))?;
        card::parse(&path, &text)
    }

    /// An open card with this source (for the guardian: and this payload).
    pub fn find_open(&self, source: &str, payload_key: Option<&str>) -> Option<Card> {
        self.all().into_iter().find(|c| {
            c.status == Status::Open
                && c.source == source
                && payload_key.is_none_or(|k| c.payload_key() == k)
        })
    }

    /// Write a new card (`<date>-<slug>.md`, `-2`, `-3`, … if taken). Refused if an open card
    /// with the same source exists (`dedupe_payload`: only one with the same payload too).
    pub fn create(
        &self,
        new: &NewCard,
        now: DateTime<Utc>,
        dedupe_payload: bool,
    ) -> Result<Card, CreateError> {
        let _g = self.guard();
        if !new.source.trim().is_empty() {
            let key = format!("{}|{}", new.action, new.payload);
            if let Some(c) = self.find_open(&new.source, dedupe_payload.then_some(key.as_str())) {
                return Err(CreateError::Duplicate(c.id));
            }
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| {
            CreateError::Invalid(format!("Ordner {} nicht anlegbar: {e}", self.dir.display()))
        })?;
        let local = now.with_timezone(&self.tz);
        let date = local.format("%Y-%m-%d").to_string();
        let stamp = local.format("%d.%m.%Y %H:%M").to_string();
        let base = format!("{date}-{}", card::slugify(&new.title));
        let mut n = 1;
        let path = loop {
            let name = if n == 1 {
                format!("{base}.md")
            } else {
                format!("{base}-{n}.md")
            };
            let p = self.dir.join(name);
            if !p.exists() {
                break p;
            }
            n += 1;
        };
        let text = card::render(new, &date, &stamp);
        // never over a file another agent put there meanwhile
        crate::cockpit::update_file(&path, |current| match current {
            Some(_) => Err(format!("{} gibt es schon.", path.display())),
            None => Ok(text.clone()),
        })
        .map_err(CreateError::Invalid)?;
        card::parse(&path, &text).map_err(CreateError::Invalid)
    }

    /// Set the status of a card and append chronicle lines (each gets the time in front).
    /// `from`: the status it must have now (`None`: any). Reads the file again first.
    pub fn set_status(
        &self,
        id: &str,
        from: Option<&[Status]>,
        to: Status,
        lines: &[String],
        now: DateTime<Utc>,
    ) -> Result<Card, String> {
        let _g = self.guard();
        let card = self.get(id)?;
        if let Some(from) = from
            && !from.contains(&card.status)
        {
            return Err(format!(
                "Die Karte „{}“ ist schon {}.",
                card.title,
                card.status.german()
            ));
        }
        let stamp = now
            .with_timezone(&self.tz)
            .format("%d.%m.%Y %H:%M")
            .to_string();
        let lines: Vec<String> = lines.iter().map(|l| format!("{stamp} — {l}")).collect();
        // read again right before writing (Syncthing, other agents); the status it must have
        // is checked on that text
        crate::cockpit::update_file(&card.path, |current| {
            let text = current.ok_or_else(|| format!("Die Karte {id} gibt es nicht mehr."))?;
            if let Some(from) = from {
                let now_card = card::parse(&card.path, text)?;
                if !from.contains(&now_card.status) {
                    return Err(format!(
                        "Die Karte „{}“ ist schon {}.",
                        now_card.title,
                        now_card.status.german()
                    ));
                }
            }
            card::with_status(text, to, &lines)
        })?;
        let new = std::fs::read_to_string(&card.path).map_err(|e| e.to_string())?;
        card::parse(&card.path, &new)
    }

    /// Open cards past their `expires` become `expired` (also those of other agents), and so do
    /// cards answered with „Anders“ that never got a new version. Returns the ids.
    pub fn expire(&self, now: DateTime<Utc>) -> Vec<String> {
        let today = now.with_timezone(&self.tz).date_naive();
        let all = self.all();
        let reworked: std::collections::HashSet<&str> =
            all.iter().filter_map(|c| c.revises.as_deref()).collect();
        let due: Vec<String> = all
            .iter()
            .filter(|c| {
                c.status == Status::Open
                    || (c.status == Status::Revise && !reworked.contains(c.id.as_str()))
            })
            .filter(|c| {
                c.expires
                    .as_deref()
                    .and_then(|e| NaiveDate::parse_from_str(e, "%Y-%m-%d").ok())
                    .is_some_and(|e| e < today)
            })
            .map(|c| c.id.clone())
            .collect();
        due.into_iter()
            .filter(|id| {
                self.set_status(
                    id,
                    Some(&[Status::Open, Status::Revise]),
                    Status::Expired,
                    &["verfallen (niemand hat geantwortet)".into()],
                    now,
                )
                .is_ok()
            })
            .collect()
    }
}

fn card_is_conflict(id: &str) -> bool {
    crate::brain::is_conflict_name(id)
}

/// When a card was last answered: the stamp of its last chronicle line („07.12.2026 16:13 — …“),
/// for a card that is no longer open.
pub fn answered_at(card: &Card, tz: Tz) -> Option<DateTime<Utc>> {
    if matches!(card.status, Status::Open | Status::Expired) {
        return None;
    }
    let last = card.chronicle.last()?;
    let stamp = last.get(..16)?;
    let naive = chrono::NaiveDateTime::parse_from_str(stamp, "%d.%m.%Y %H:%M").ok()?;
    naive
        .and_local_timezone(tz)
        .single()
        .map(|t| t.with_timezone(&Utc))
}

impl CardStore {
    /// Sources of cards the person answered within `days` (the morning run lays none for them).
    pub fn answered_sources(&self, now: DateTime<Utc>, days: i64) -> Vec<(String, String)> {
        let since = now - chrono::Duration::days(days);
        self.all()
            .into_iter()
            .filter(|c| !c.source.trim().is_empty())
            .filter(|c| answered_at(c, self.tz).is_some_and(|t| t >= since))
            .map(|c| (c.source.clone(), c.id.clone()))
            .collect()
    }
}

/// Order of the stack: by expiry (soonest first, none last), then date (oldest first), then id.
pub fn sort_stack(cards: &mut [Card]) {
    cards.sort_by(|a, b| {
        let ea = a.expires.as_deref().unwrap_or("9999-99-99");
        let eb = b.expires.as_deref().unwrap_or("9999-99-99");
        ea.cmp(eb)
            .then_with(|| a.date.cmp(&b.date))
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mappe::card::Origin;
    use chrono::TimeZone;
    use serde_json::json;

    fn new(title: &str, source: &str, expires: Option<&str>) -> NewCard {
        NewCard {
            title: title.into(),
            agent: "archy".into(),
            kind: "durchsehen".into(),
            source: source.into(),
            origin: Origin::Internal,
            action: "cockpit.write".into(),
            reversible: "yes".into(),
            expires: expires.map(str::to_string),
            data_class: "internal".into(),
            round: 0,
            revises: None,
            question: "Ablegen?".into(),
            context: "Kontext.".into(),
            if_yes: "Wird abgelegt.".into(),
            preview: "x".into(),
            payload: json!({"path": "knowledge/a.md", "content": "x"}),
            laid_by: "vorgelegt von archy".into(),
        }
    }

    fn at(d: u32, h: u32) -> DateTime<Utc> {
        chrono_tz::Europe::Berlin
            .with_ymd_and_hms(2026, 12, d, h, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn create_dedupe_order_status_expire() {
        let dir = tempfile::tempdir().unwrap();
        let s = CardStore::new(dir.path().join("proposals"), chrono_tz::Europe::Berlin);
        let a = s
            .create(
                &new("Eins", "inbox/a.md", Some("2026-12-20")),
                at(5, 6),
                false,
            )
            .unwrap();
        assert_eq!(a.id, "2026-12-05-eins");
        // same source while open: refused
        assert_eq!(
            s.create(&new("Eins nochmal", "inbox/a.md", None), at(5, 7), false),
            Err(CreateError::Duplicate(a.id.clone()))
        );
        let b = s
            .create(
                &new("Eins", "inbox/b.md", Some("2026-12-06")),
                at(5, 7),
                false,
            )
            .unwrap();
        assert_eq!(b.id, "2026-12-05-eins-2");
        let c = s
            .create(&new("Drei", "inbox/c.md", None), at(4, 7), false)
            .unwrap();
        // the stack: soonest expiry first, none last
        let ids: Vec<String> = s.open().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![b.id.clone(), a.id.clone(), c.id.clone()]);
        // a conflict copy is never read
        std::fs::write(
            dir.path()
                .join("proposals/2026-12-05-eins.sync-conflict-20261205-101500-ABC.md"),
            "---\ntype: proposal\ntitle: x\nstatus: open\n---\n",
        )
        .unwrap();
        assert_eq!(s.all().len(), 3);
        assert!(
            s.get("2026-12-05-eins.sync-conflict-20261205-101500-ABC")
                .is_err()
        );
        // status only from the expected one
        let done = s
            .set_status(
                &a.id,
                Some(&[Status::Open]),
                Status::Done,
                &["erledigt".into()],
                at(5, 8),
            )
            .unwrap();
        assert_eq!(done.status, Status::Done);
        assert_eq!(
            done.chronicle.last().unwrap(),
            "05.12.2026 08:00 — erledigt"
        );
        assert!(
            s.set_status(
                &a.id,
                Some(&[Status::Open]),
                Status::Rejected,
                &[],
                at(5, 9)
            )
            .is_err()
        );
        // now the source is free again
        assert!(
            s.create(&new("Eins", "inbox/a.md", None), at(5, 9), false)
                .is_ok()
        );
        // b expired on the 7th; a card answered with „Anders“ that never got its new version
        // expires too
        let r = s
            .create(
                &new("Anders", "inbox/r.md", Some("2026-12-06")),
                at(5, 9),
                false,
            )
            .unwrap();
        s.set_status(&r.id, None, Status::Revise, &[], at(5, 9))
            .unwrap();
        let mut gone = s.expire(at(7, 1));
        gone.sort();
        let mut want = vec![b.id.clone(), r.id.clone()];
        want.sort();
        assert_eq!(gone, want);
        assert_eq!(s.get(&b.id).unwrap().status, Status::Expired);
        assert!(s.get("../x").is_err());
    }

    #[test]
    fn guardian_cards_dedupe_by_payload() {
        let dir = tempfile::tempdir().unwrap();
        let s = CardStore::new(dir.path(), chrono_tz::Europe::Berlin);
        let one = new("Freigabe", "requests/r1", None);
        s.create(&one, at(5, 6), true).unwrap();
        assert!(matches!(
            s.create(&one, at(5, 6), true),
            Err(CreateError::Duplicate(_))
        ));
        let mut other = one.clone();
        other.payload = json!({"path": "knowledge/b.md", "content": "y"});
        assert!(s.create(&other, at(5, 6), true).is_ok());
    }
}
