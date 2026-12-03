//! Notices (Meldungen, step 7): Archy speaks up by herself — a reminder, a request done in the
//! background, a question from the background — and the rules of tact (principle 7) that decide
//! when.
//!
//! The queue is kept in `<data dir>/notices.jsonl`, one notice per line, rewritten on every
//! change (it survives a restart of the core). Delivered notices stay a week for `archyctl
//! notices`, then they are dropped.
//!
//! Tact, in this order:
//! - never into a running recording (talk key held) and never while a confirmation is open;
//! - `urgent`: as soon as no recording runs; while Archy speaks, after what she is saying (in a
//!   spoken turn: appended to it, otherwise when the speech has ended);
//! - `normal`: when nothing runs — no recording, no speech, no turn — and it has been calm for
//!   [`CALM`] since the last activity; a notice of a request (a background run's result or
//!   question) comes on its own, the next one after the next calm moment (step 7b);
//! - `low`: collected; told along with the next `normal` one or at the end of the next turn of
//!   the person („Übrigens: …“), or on request (`notices_pending`);
//! - quiet hours (`quiet_hours` in `core.toml`, e.g. `22:00-07:00`): `normal` and `low` wait until
//!   they end, `urgent` does not;
//! - a `low` notice about a limit (`kind = "limit"`, step 7b) is only shown, never spoken: it
//!   goes to the surfaces at once and is no part of the rules above.

use std::{
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use chrono::{DateTime, NaiveTime, Utc};
use protocol::NoticePriority;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const NOTICES_FILE: &str = "notices.jsonl";
/// Calm needed before a `normal` notice.
pub const CALM: Duration = Duration::from_secs(5);
/// Default quiet hours.
pub const DEFAULT_QUIET_HOURS: &str = "22:00-07:00";
/// Delivered notices are kept this long.
const KEEP_DELIVERED_DAYS: i64 = 7;
/// Said before collected `low` notices.
pub const BY_THE_WAY: &str = "Übrigens:";

/// One notice as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoticeRecord {
    pub notice_id: String,
    pub text: String,
    pub priority: NoticePriority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// When it came up (ms since the epoch).
    pub created_ms: i64,
    /// When it was told; missing while it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_ms: Option<i64>,
    /// How it was told: `spoken` (on its own), `turn` (in or at the end of a turn), `tool`
    /// (`notices_pending`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// `limit` for a notice about a limit Archy ran into (step 7b); missing otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl NoticeRecord {
    pub fn pending(&self) -> bool {
        self.delivered_ms.is_none()
    }

    /// About a limit (`kind = "limit"`).
    pub fn is_limit(&self) -> bool {
        self.kind.as_deref() == Some(protocol::NOTICE_KIND_LIMIT)
    }

    /// Shown, never spoken: a limit notice of priority `low`. It follows no rule of tact (it
    /// makes no sound) and goes to the surfaces as soon as one is there.
    pub fn silent(&self) -> bool {
        self.is_limit() && self.priority == NoticePriority::Low
    }
}

/// Arguments of `notice_add`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct NoticeAddArgs {
    /// What Archy will say, German, addressed to the person.
    pub text: String,
    /// `urgent`, `normal` (default) or `low`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
}

pub fn parse_priority(s: Option<&str>) -> Result<NoticePriority, String> {
    match s.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("normal") => Ok(NoticePriority::Normal),
        Some("urgent") | Some("dringend") => Ok(NoticePriority::Urgent),
        Some("low") | Some("niedrig") => Ok(NoticePriority::Low),
        Some(other) => Err(format!("unknown priority {other:?}: urgent, normal or low")),
    }
}

pub fn priority_str(p: NoticePriority) -> &'static str {
    match p {
        NoticePriority::Urgent => "urgent",
        NoticePriority::Normal => "normal",
        NoticePriority::Low => "low",
    }
}

/// The queue, owned by the hub.
#[derive(Debug)]
pub struct NoticeQueue {
    path: PathBuf,
    items: Vec<NoticeRecord>,
    next: u64,
}

impl NoticeQueue {
    /// Read `notices.jsonl` (missing = empty; unreadable lines are skipped). Old delivered
    /// notices are dropped.
    pub fn load(data_dir: &Path, now: DateTime<Utc>) -> Self {
        let path = data_dir.join(NOTICES_FILE);
        let text = fs::read_to_string(&path).unwrap_or_default();
        let keep_after = (now - chrono::Duration::days(KEEP_DELIVERED_DAYS)).timestamp_millis();
        let items: Vec<NoticeRecord> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .filter(|n: &NoticeRecord| n.delivered_ms.is_none_or(|d| d >= keep_after))
            .collect();
        let next = items
            .iter()
            .filter_map(|n| n.notice_id.strip_prefix('n')?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        Self { path, items, next }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn save(&self) {
        let mut text = String::new();
        for n in &self.items {
            if let Ok(line) = serde_json::to_string(n) {
                text.push_str(&line);
                text.push('\n');
            }
        }
        let tmp = self.path.with_extension("jsonl.tmp");
        let r = fs::write(&tmp, text).and_then(|_| fs::rename(&tmp, &self.path));
        if let Err(e) = r {
            tracing::warn!(path = %self.path.display(), "cannot write notices: {e}");
        }
    }

    /// Queue a notice; returns its id (`n17`).
    pub fn add(
        &mut self,
        text: &str,
        priority: NoticePriority,
        request_id: Option<String>,
        now: DateTime<Utc>,
    ) -> String {
        self.add_kind(text, priority, request_id, None, now)
    }

    /// Queue a notice of a `kind` (`limit`, step 7b); returns its id.
    pub fn add_kind(
        &mut self,
        text: &str,
        priority: NoticePriority,
        request_id: Option<String>,
        kind: Option<&str>,
        now: DateTime<Utc>,
    ) -> String {
        let notice_id = format!("n{}", self.next);
        self.next += 1;
        self.items.push(NoticeRecord {
            notice_id: notice_id.clone(),
            text: text.trim().to_string(),
            priority,
            request_id,
            created_ms: now.timestamp_millis(),
            delivered_ms: None,
            via: None,
            kind: kind.map(str::to_string),
        });
        self.save();
        notice_id
    }

    /// Waiting notices, oldest first.
    pub fn pending(&self) -> Vec<&NoticeRecord> {
        self.items.iter().filter(|n| n.pending()).collect()
    }

    /// Waiting notices that are told aloud (all but the [`NoticeRecord::silent`] ones), oldest
    /// first: what the rules of tact decide about.
    pub fn pending_spoken(&self) -> Vec<&NoticeRecord> {
        self.items
            .iter()
            .filter(|n| n.pending() && !n.silent())
            .collect()
    }

    /// Waiting notices that are only shown, oldest first.
    pub fn pending_silent(&self) -> Vec<&NoticeRecord> {
        self.items
            .iter()
            .filter(|n| n.pending() && n.silent())
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<&NoticeRecord> {
        self.items.iter().find(|n| n.notice_id == id)
    }

    pub fn all(&self) -> &[NoticeRecord] {
        &self.items
    }

    pub fn mark_delivered(&mut self, ids: &[String], now: DateTime<Utc>, via: &str) {
        let mut changed = false;
        for n in self.items.iter_mut().filter(|n| ids.contains(&n.notice_id)) {
            if n.delivered_ms.is_none() {
                n.delivered_ms = Some(now.timestamp_millis());
                n.via = Some(via.to_string());
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }
}

/// `22:00-07:00`: from the first time (inclusive) to the second (exclusive), across midnight if
/// the second is earlier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    pub start: NaiveTime,
    pub end: NaiveTime,
}

impl QuietHours {
    pub fn contains(&self, t: NaiveTime) -> bool {
        if self.start <= self.end {
            self.start <= t && t < self.end
        } else {
            t >= self.start || t < self.end
        }
    }
}

impl FromStr for QuietHours {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let (a, b) = s
            .split_once('-')
            .ok_or_else(|| format!("quiet_hours {s:?}: use HH:MM-HH:MM, e.g. 22:00-07:00"))?;
        let t = |x: &str| {
            NaiveTime::parse_from_str(x.trim(), "%H:%M")
                .map_err(|_| format!("quiet_hours {s:?}: {x:?} is not HH:MM"))
        };
        Ok(Self {
            start: t(a)?,
            end: t(b)?,
        })
    }
}

/// What the hub knows when it decides.
#[derive(Debug, Clone, PartialEq)]
pub struct TactState {
    /// The talk key is held or a recording is being transcribed.
    pub recording: bool,
    /// A confirmation waits for the person.
    pub confirm_open: bool,
    /// Archy is speaking (or a spoken answer is on its way to the speaker).
    pub speaking: bool,
    /// A turn of the person runs or waits.
    pub turn_busy: bool,
    /// The running turn is answered aloud: an urgent notice can be appended to it.
    pub turn_speaks: bool,
    /// Last thing that happened (a request, a turn ending, speech ending, a notice).
    pub last_activity: DateTime<Utc>,
    /// Some surface is connected (otherwise nobody would hear or see it).
    pub someone_there: bool,
    /// Inside the quiet hours.
    pub quiet: bool,
}

/// How to tell waiting notices now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Wait,
    /// On their own: `notice` + `speak` (with a speech id of their own).
    Standalone(Vec<String>),
    /// Appended to the running spoken turn (after the sentences already handed out).
    InTurn(Vec<String>),
}

/// The rules of tact (see the module doc). `pending` oldest first.
pub fn plan(pending: &[&NoticeRecord], st: &TactState, now: DateTime<Utc>, calm: Duration) -> Plan {
    if pending.is_empty() || st.recording || st.confirm_open || !st.someone_there {
        return Plan::Wait;
    }
    let ids = |p: NoticePriority| -> Vec<String> {
        pending
            .iter()
            .filter(|n| n.priority == p)
            .map(|n| n.notice_id.clone())
            .collect()
    };
    let urgent = ids(NoticePriority::Urgent);
    if !urgent.is_empty() {
        // a spoken turn runs: after its current sentence
        if st.turn_speaks {
            return Plan::InTurn(urgent);
        }
        // a turn without speech runs (typed, a check): right after it, not into the middle of
        // its answer on the screen (E8, second variant)
        if !st.speaking && !st.turn_busy {
            return Plan::Standalone(urgent);
        }
    }
    if st.quiet {
        return Plan::Wait;
    }
    let calm_for = (now - st.last_activity).to_std().unwrap_or_default();
    let mut normals = pending
        .iter()
        .filter(|n| n.priority == NoticePriority::Normal);
    if let Some(first) = normals.next()
        && !st.speaking
        && !st.turn_busy
        && calm_for >= calm
    {
        // what a request has to say (a run finished, a question from the background) comes on
        // its own, one after the other, each after a calm moment (step 7b: several runs may
        // finish close together, their results are not bundled); other normal ones go together
        let mut out = vec![first.notice_id.clone()];
        if first.request_id.is_none() {
            out.extend(
                normals
                    .filter(|n| n.request_id.is_none())
                    .map(|n| n.notice_id.clone()),
            );
        }
        out.extend(ids(NoticePriority::Low));
        return Plan::Standalone(out);
    }
    Plan::Wait
}

/// The `low` notices to tell at the end of a turn of the person (none in quiet hours).
pub fn lows_for_turn_end(pending: &[&NoticeRecord], quiet: bool) -> Vec<String> {
    if quiet {
        return Vec::new();
    }
    pending
        .iter()
        .filter(|n| n.priority == NoticePriority::Low)
        .map(|n| n.notice_id.clone())
        .collect()
}

/// What is said for these notices, in order: urgent and normal ones as they are, the low ones
/// together behind „Übrigens:“.
pub fn spoken_texts(notices: &[&NoticeRecord]) -> Vec<String> {
    let mut out: Vec<String> = notices
        .iter()
        .filter(|n| n.priority != NoticePriority::Low)
        .map(|n| n.text.clone())
        .collect();
    let lows: Vec<&str> = notices
        .iter()
        .filter(|n| n.priority == NoticePriority::Low)
        // a text that already starts with „Übrigens:“ (the dream's morning notice) gets it once
        .map(|n| {
            n.text
                .strip_prefix(BY_THE_WAY)
                .map(str::trim_start)
                .unwrap_or(&n.text)
        })
        .collect();
    if !lows.is_empty() {
        out.push(format!("{BY_THE_WAY} {}", lows.join(" ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap()
    }

    fn rec(id: &str, p: NoticePriority) -> NoticeRecord {
        NoticeRecord {
            notice_id: id.into(),
            text: format!("Text {id}."),
            priority: p,
            request_id: None,
            created_ms: 0,
            delivered_ms: None,
            via: None,
            kind: None,
        }
    }

    fn idle(last: DateTime<Utc>) -> TactState {
        TactState {
            recording: false,
            confirm_open: false,
            speaking: false,
            turn_busy: false,
            turn_speaks: false,
            last_activity: last,
            someone_there: true,
            quiet: false,
        }
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn normal_needs_five_quiet_seconds_and_nothing_running() {
        let n = rec("n1", NoticePriority::Normal);
        let p = [&n];
        let st = idle(t0());
        assert_eq!(
            plan(&p, &st, t0() + chrono::Duration::seconds(4), CALM),
            Plan::Wait
        );
        assert_eq!(
            plan(&p, &st, t0() + chrono::Duration::seconds(5), CALM),
            Plan::Standalone(ids(&["n1"]))
        );
        let later = t0() + chrono::Duration::seconds(60);
        for busy in [
            TactState {
                speaking: true,
                ..st.clone()
            },
            TactState {
                turn_busy: true,
                ..st.clone()
            },
            TactState {
                recording: true,
                ..st.clone()
            },
            TactState {
                confirm_open: true,
                ..st.clone()
            },
            TactState {
                someone_there: false,
                ..st.clone()
            },
            TactState {
                quiet: true,
                ..st.clone()
            },
        ] {
            assert_eq!(plan(&p, &busy, later, CALM), Plan::Wait, "{busy:?}");
        }
    }

    #[test]
    fn urgent_comes_at_once_but_not_into_a_recording() {
        let u = rec("n1", NoticePriority::Urgent);
        let p = [&u];
        let st = idle(t0());
        // no calm needed, quiet hours do not matter
        let quiet = TactState {
            quiet: true,
            ..st.clone()
        };
        assert_eq!(plan(&p, &quiet, t0(), CALM), Plan::Standalone(ids(&["n1"])));
        // a running text turn: after it
        let busy_text = TactState {
            turn_busy: true,
            ..st.clone()
        };
        assert_eq!(plan(&p, &busy_text, t0(), CALM), Plan::Wait);
        // spoken turn running: after its sentences
        let spoken = TactState {
            turn_busy: true,
            turn_speaks: true,
            speaking: true,
            ..st.clone()
        };
        assert_eq!(plan(&p, &spoken, t0(), CALM), Plan::InTurn(ids(&["n1"])));
        // speech of a finished turn still sounds: wait for its end
        let speaking = TactState {
            speaking: true,
            ..st.clone()
        };
        assert_eq!(plan(&p, &speaking, t0(), CALM), Plan::Wait);
        for blocked in [
            TactState {
                recording: true,
                ..spoken.clone()
            },
            TactState {
                confirm_open: true,
                ..spoken.clone()
            },
        ] {
            assert_eq!(plan(&p, &blocked, t0(), CALM), Plan::Wait);
        }
    }

    #[test]
    fn low_goes_with_normal_or_at_the_end_of_a_turn() {
        let l = rec("n1", NoticePriority::Low);
        let n = rec("n2", NoticePriority::Normal);
        let later = t0() + chrono::Duration::seconds(60);
        assert_eq!(plan(&[&l], &idle(t0()), later, CALM), Plan::Wait);
        assert_eq!(
            plan(&[&l, &n], &idle(t0()), later, CALM),
            Plan::Standalone(ids(&["n2", "n1"]))
        );
        assert_eq!(lows_for_turn_end(&[&l, &n], false), ids(&["n1"]));
        assert!(lows_for_turn_end(&[&l, &n], true).is_empty());
        // urgent alone does not take the low ones along
        let u = rec("n3", NoticePriority::Urgent);
        assert_eq!(
            plan(&[&l, &u], &idle(t0()), t0(), CALM),
            Plan::Standalone(ids(&["n3"]))
        );
        assert_eq!(
            spoken_texts(&[&n, &l, &u]),
            ["Text n2.", "Text n3.", "Übrigens: Text n1."]
        );
    }

    #[test]
    fn quiet_hours() {
        let q: QuietHours = "22:00-07:00".parse().unwrap();
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        assert!(q.contains(t(22, 0)) && q.contains(t(3, 0)) && q.contains(t(6, 59)));
        assert!(!q.contains(t(7, 0)) && !q.contains(t(12, 0)) && !q.contains(t(21, 59)));
        let day: QuietHours = "12:00-13:30".parse().unwrap();
        assert!(day.contains(t(13, 0)) && !day.contains(t(13, 30)) && !day.contains(t(11, 0)));
        assert!("22-7".parse::<QuietHours>().is_err());
        assert!("nachts".parse::<QuietHours>().is_err());
    }

    #[test]
    fn queue_survives_and_prunes() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = NoticeQueue::load(dir.path(), t0());
        let a = q.add("Eins.", NoticePriority::Normal, Some("r1".into()), t0());
        let b = q.add("Zwei.", NoticePriority::Low, None, t0());
        assert_eq!((a.as_str(), b.as_str()), ("n1", "n2"));
        q.mark_delivered(std::slice::from_ref(&a), t0(), "spoken");
        let q2 = NoticeQueue::load(dir.path(), t0());
        assert_eq!(q2.pending().len(), 1);
        assert_eq!(q2.get("n1").unwrap().via.as_deref(), Some("spoken"));
        assert_eq!(q2.get("n1").unwrap().request_id.as_deref(), Some("r1"));
        // a week later the delivered one is gone, the waiting one stays, ids go on
        let mut q3 = NoticeQueue::load(dir.path(), t0() + chrono::Duration::days(8));
        assert_eq!(q3.all().len(), 1);
        assert_eq!(q3.add("Drei.", NoticePriority::Urgent, None, t0()), "n3");
    }

    #[test]
    fn priorities() {
        assert_eq!(parse_priority(None).unwrap(), NoticePriority::Normal);
        assert_eq!(
            parse_priority(Some("URGENT")).unwrap(),
            NoticePriority::Urgent
        );
        assert_eq!(parse_priority(Some("low")).unwrap(), NoticePriority::Low);
        assert!(parse_priority(Some("sofort")).is_err());
    }
}
