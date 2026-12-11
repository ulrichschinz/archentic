//! Step 7b inside the hub: the size of the main session, and the fresh start with a curated
//! handover. The rules and files are in [`crate::session`]; this module wires them to the
//! hub's turns.
//!
//! The handover is a last turn of the *old* main session that the person neither hears nor
//! sees (a hidden [`Turn`] with source `background`, in the main queue so that nothing else
//! runs in that session meanwhile). It has to call `handover_write`. With a note the next turn
//! of the person goes out with `fresh_session` and the handover in its context; without one
//! nothing changes and the core tries again a day later.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use protocol::{Lane, NoticePriority, SessionAction, SessionInfo};

use super::*;
use crate::{
    notices,
    session::{self, SessionState, Trigger},
};

/// Core tools the hidden handover turn may use besides `handover_write` (reading only).
const HANDOVER_CORE_TOOLS: [&str; 9] = [
    "handover_write",
    "now",
    "action_log",
    "requests_list",
    "request_get",
    "memory_list",
    "personas_list",
    "stage_state",
    "conversation_search",
];

/// Said to the person when a fresh start they asked for did not work.
pub const FRESH_FAILED: &str = "Ich konnte gerade nicht frisch anfangen: die Übergabe-Notiz ist \
     nicht entstanden. Unser Gespräch bleibt, wie es ist.";

/// A session tool of the core's MCP endpoint, applied by the hub.
#[derive(Debug, Clone)]
pub enum SessionOp {
    /// `session_fresh()`: the person wants a fresh start.
    Fresh,
    /// `session_keep(days)`: the person wants to keep the conversation.
    Keep(u32),
    /// `handover_write(note)`: the note of the old session.
    HandoverWrite(String),
}

/// The running handover turn.
#[derive(Debug)]
struct Handover {
    turn_id: String,
    started: DateTime<Utc>,
    trigger: Trigger,
    /// The note, once written.
    note: Option<PathBuf>,
    timed_out: bool,
    /// The person began to talk: an automatic handover makes way (and is tried again at the
    /// next calm moment, not only a day later).
    yielded: bool,
}

/// The step 7b state of the hub.
pub(super) struct SessionCtl {
    state: SessionState,
    /// `session_fresh_tokens` from `core.toml`.
    threshold: u64,
    handover: Option<Handover>,
    /// Where `handover/` lives: the brain folder, else the data directory (step 7b, brain).
    pub(super) brain_root: PathBuf,
    /// Step 8: with the person's cockpit the handover is a journal entry
    /// (`## HH:MM — Übergabe an die frische Sitzung (Archy)`), and the fresh session reads the
    /// last entry Archy wrote.
    pub(super) journal: Option<Arc<crate::cockpit::Cockpit>>,
}

/// The topic of the journal entry a handover writes (step 8).
pub const HANDOVER_TOPIC: &str = "Übergabe an die frische Sitzung";

impl SessionCtl {
    pub(super) fn new(data_dir: &Path) -> Self {
        Self {
            state: SessionState::load(data_dir),
            threshold: session::DEFAULT_FRESH_TOKENS,
            handover: None,
            brain_root: data_dir.to_path_buf(),
            journal: None,
        }
    }

    /// The newest handover: in the journal (the last entry Archy wrote), else the newest note
    /// in `handover/`.
    fn newest_handover(&self) -> Option<(PathBuf, String)> {
        match &self.journal {
            Some(c) => c.newest_journal_entry(true),
            None => session::newest_note(&self.brain_root),
        }
    }

    /// The handover this one wrote, as it is on disk now.
    fn read_handover(&self, path: &Path) -> Option<String> {
        match &self.journal {
            Some(c) => c.archy_entry_in(path),
            None => session::read_note(path),
        }
    }

    /// Write the note: a journal entry, else a file in `handover/`.
    fn write_handover(
        &self,
        existing: Option<&Path>,
        note: &str,
        now: DateTime<chrono_tz::Tz>,
    ) -> Result<PathBuf, String> {
        match &self.journal {
            Some(c) => {
                let text = session::clean_note(note)?;
                c.journal_append_at(HANDOVER_TOPIC, &text, now)
                    .map(|(path, _)| path)
            }
            None => session::write_note(&self.brain_root, existing, note, now),
        }
    }
}

impl Hub {
    /// `session_fresh_tokens` from `core.toml`.
    pub fn with_session_fresh_tokens(mut self, tokens: u64) -> Self {
        self.session.threshold = tokens;
        self
    }

    fn save_session(&self) {
        self.session.state.save(self.store.dir());
    }

    /// A limit of the session was reached (step 7b): into `limits.jsonl` and, at most once per
    /// limit and hour, a `notice` with `kind = "limit"`.
    #[allow(clippy::too_many_arguments)]
    fn session_limit_reached(
        &mut self,
        limit: &'static str,
        value: u64,
        wanted: Option<u64>,
        lane: Lane,
        turn_id: Option<&str>,
        detail: String,
    ) {
        let mut hit = crate::limits::LimitHit::new(limit, value, lane, detail)
            .turn(turn_id.map(str::to_string));
        if let Some(w) = wanted {
            hit = hit.wanted(w);
        }
        self.record_limit(hit);
    }

    fn local(&self, t: DateTime<Utc>) -> String {
        let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        clock::rfc3339(&t.with_timezone(&tz))
    }

    /// The main session for `archyctl session`.
    pub(super) fn session_info(&self) -> SessionInfo {
        let s = &self.session.state;
        let now = self.agenda_now();
        SessionInfo {
            tokens: s.tokens,
            threshold: self.session.threshold,
            due: s.is_due(),
            due_since: s.due_since.map(|t| self.local(t)),
            keep_until: s.keep_until.filter(|t| *t > now).map(|t| self.local(t)),
            wanted: s.wanted,
            handover_running: self.session.handover.is_some(),
            pending_fresh: s.pending_fresh,
            retry_after: s.retry_after.filter(|t| *t > now).map(|t| self.local(t)),
            last_handover: self
                .session
                .newest_handover()
                .map(|(p, _)| p.display().to_string()),
            last_switch: s.last_switch.map(|t| self.local(t)),
        }
    }

    // ---- the person's wishes (tools and archyctl) ----

    fn session_wish_fresh(&mut self) -> Result<String, String> {
        if self.session.state.pending_fresh {
            return Ok(
                "The handover note is already written: the next turn starts the fresh session."
                    .into(),
            );
        }
        if self.session.handover.is_some() {
            return Ok("The handover note is being written right now.".into());
        }
        let s = &mut self.session.state;
        s.wanted = true;
        s.keep_until = None;
        s.retry_after = None;
        self.save_session();
        info!("fresh session wanted by the person");
        Ok(
            "Noted. Right after this turn the core asks you (not audible, not visible) for the \
            handover note; the next turn of the person then starts in a fresh session with that \
            note and the last exchanges. Tell the person in one short sentence that you start \
            fresh and nothing gets lost."
                .into(),
        )
    }

    fn session_wish_keep(&mut self, days: u32) -> Result<String, String> {
        if days > session::MAX_KEEP_DAYS {
            return Err(format!(
                "days must be 0 to {}; nothing changed. The conversation can be kept for at most \
                 {} days at a time.",
                session::MAX_KEEP_DAYS,
                session::MAX_KEEP_DAYS
            ));
        }
        let now = self.agenda_now();
        let until = (days > 0).then(|| now + chrono::Duration::days(i64::from(days)));
        let s = &mut self.session.state;
        s.keep_until = until;
        s.wanted = false;
        // a note already written is not used: the conversation stays in the old session
        let was_pending = std::mem::take(&mut s.pending_fresh);
        s.pending_note = None;
        s.pending_tell = None;
        self.save_session();
        info!(days, was_pending, "session kept by the person");
        Ok(match until {
            Some(t) => format!(
                "The conversation stays in this session until {} (the core does not start fresh \
                 before that by itself).",
                self.local(t)
            ),
            None => "The conversation is no longer kept: the core starts fresh when the session \
                     is due and the moment fits."
                .into(),
        })
    }

    /// A session tool of the core's MCP endpoint.
    pub(super) fn on_session_op(
        &mut self,
        op: SessionOp,
        lane: Option<Lane>,
    ) -> Result<String, String> {
        if lane.is_some_and(|l| l != Lane::Main) {
            return Err(
                "Only the conversation with the person (main lane) can do this; nothing changed."
                    .into(),
            );
        }
        match op {
            SessionOp::Fresh => self.session_wish_fresh(),
            SessionOp::Keep(days) => self.session_wish_keep(days),
            SessionOp::HandoverWrite(note) => {
                let now = self.agenda_now();
                let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
                let hidden_runs = self.running.as_ref().is_some_and(|t| t.hidden);
                let Some(existing) = self
                    .session
                    .handover
                    .as_ref()
                    .filter(|_| hidden_runs)
                    .map(|h| h.note.clone())
                else {
                    return Err(
                        "handover_write works only when the core asks for the handover \
                                note (before a fresh session). Nothing written. If the person \
                                wants to start fresh, use session_fresh."
                            .into(),
                    );
                };
                let path = self.session.write_handover(
                    existing.as_deref(),
                    &note,
                    now.with_timezone(&tz),
                )?;
                if let Some(h) = self.session.handover.as_mut() {
                    h.note = Some(path.clone());
                }
                info!(path = %path.display(), chars = note.chars().count(), "handover note written");
                Ok(format!(
                    "Note written to {}. Answer only „Notiz geschrieben.“ now.",
                    path.display()
                ))
            }
        }
    }

    /// `session_command` from a surface (`archyctl session …`).
    pub(super) fn on_session_command(
        &mut self,
        from: ClientId,
        action: SessionAction,
        days: Option<u32>,
    ) {
        let result = match action {
            SessionAction::Show => Ok(String::new()),
            SessionAction::Fresh if self.thinker.is_none() => Err(NO_THINKER.to_string()),
            SessionAction::Fresh => self.session_wish_fresh().map(|_| {
                if self.session.state.pending_fresh {
                    "Die Übergabe-Notiz ist schon geschrieben: die nächste Runde beginnt frisch."
                        .to_string()
                } else {
                    "Die alte Sitzung schreibt jetzt ihre Übergabe-Notiz; die nächste Runde \
                     beginnt dann frisch."
                        .to_string()
                }
            }),
            SessionAction::Keep => match days {
                None => Err("Wie viele Tage? (0 bis 7)".to_string()),
                Some(d) if d > session::MAX_KEEP_DAYS => {
                    Err("Höchstens 7 Tage auf einmal.".to_string())
                }
                Some(d) => self.session_wish_keep(d).map(|_| {
                    if d == 0 {
                        "Das Gespräch wird nicht länger aufgehoben.".to_string()
                    } else {
                        format!("Das Gespräch bleibt noch {d} Tage in dieser Sitzung.")
                    }
                }),
            },
        };
        if result.is_ok() && action == SessionAction::Fresh {
            self.session_tick();
        }
        let (ok, message) = match result {
            Ok(m) => (true, m),
            Err(m) => (false, m),
        };
        let session = self.session_info();
        self.send_to(
            from,
            Event::SessionReply {
                ok,
                message,
                session,
            },
        );
    }

    // ---- the turns of the main session ----

    /// A dream run ended (see [`Hub::on_dream_done`]): one of the two moments to switch.
    pub(super) fn session_dream_done(&mut self) {
        self.session.state.dream_done_at = Some(self.agenda_now());
        self.save_session();
    }

    /// A turn of the person ended in the main session: its size, due or not, and whether the
    /// fresh session has taken over.
    pub(super) fn session_after_turn(&mut self, turn: &Turn, outcome: &Outcome) {
        let now = self.agenda_now();
        // the thinker has opened the fresh session once it names it, also when the person
        // interrupted that first turn: the next turn goes on there (a second fresh start
        // would throw that session away and overwrite `previous`)
        if turn.fresh
            && self.session.state.pending_fresh
            && turn.to_thinker_ms.is_some()
            && (outcome.session_id.is_some() || (outcome.error.is_none() && !outcome.cancelled))
        {
            self.session.state.switched(now);
            self.save_session();
            // the foreign text of the old session is not in the fresh one (step 8d)
            self.taint.clear(crate::taint::MAIN);
            info!(
                turn_id = turn.id,
                session_id = ?outcome.session_id,
                cancelled = outcome.cancelled,
                "fresh main session took over"
            );
        }
        if outcome.error.is_some() || outcome.cancelled || turn.to_thinker_ms.is_none() {
            return;
        }
        let threshold = self.session.threshold;
        let previous = self.session.state.tokens;
        if let Some(tokens) = session::estimate_tokens(previous, &outcome.usage, turn.tools)
            && self.session.state.measured(tokens, threshold, now)
        {
            info!(tokens, threshold, "main session is due for a fresh start");
            self.session_limit_reached(
                "session_tokens",
                threshold,
                Some(tokens),
                Lane::Main,
                Some(&turn.id),
                format!(
                    "Das Gespräch ist auf {tokens} Tokens gewachsen (Schwelle {threshold}); ich \
                     fange bei nächster Gelegenheit frisch an, mit einer Übergabe-Notiz."
                ),
            );
        }
        self.save_session();
    }

    /// For [`Hub::try_start`]: the next turn of the person starts the fresh session. Returns
    /// the handover for its context (the newest note, read from disk now, and the last
    /// exchanges).
    pub(super) fn session_fresh_handover(&mut self) -> Option<String> {
        if !self.session.state.pending_fresh {
            return None;
        }
        let tz = clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        let note = match self.session.state.pending_note.clone() {
            // exactly the note this handover wrote, as it is on disk now
            Some(path) => self.session.read_handover(&path).map(|text| (path, text)),
            // a state from before the note was remembered: the newest note
            None => self.session.newest_handover(),
        };
        let Some(note) = note else {
            // without its note there is no switch: the conversation stays where it is
            let now = self.agenda_now();
            let s = &mut self.session.state;
            warn!(
                note = ?s.pending_note,
                "the handover note is gone or empty: no fresh session, the main session stays"
            );
            s.pending_fresh = false;
            s.pending_note = None;
            s.pending_tell = None;
            if s.is_due() {
                s.retry_after = Some(now + session::RETRY_AFTER);
            }
            self.save_session();
            return None;
        };
        let note = Some(note);
        if let Some(text) = self.session.state.pending_tell.take() {
            let now = self.agenda_now();
            self.agenda
                .notices
                .add(&text, NoticePriority::Low, None, now);
            self.save_session();
        }
        let entries = session::read_entries(&self.store.conversation_path());
        Some(session::handover_text(
            note.as_ref().map(|(p, t)| (p.as_path(), t.as_str())),
            &entries,
            tz,
        ))
    }

    /// Every second (with the agenda's tick): the time limit of a running handover, and
    /// whether one should begin.
    pub(super) fn session_tick(&mut self) {
        let now = self.agenda_now();
        if let Some(h) = self.session.handover.as_mut() {
            if !h.timed_out && now - h.started >= session::HANDOVER_TIMEOUT {
                h.timed_out = true;
                let turn_id = h.turn_id.clone();
                warn!(
                    turn_id,
                    "handover turn takes longer than {} s, stopped",
                    session::HANDOVER_TIMEOUT.num_seconds()
                );
                self.on_cancel(Some(turn_id));
            }
            return;
        }
        if self.thinker.is_none() {
            return;
        }
        let st = self.tact_state(now);
        if st.turn_busy || st.recording || st.confirm_open {
            return;
        }
        let Some(trigger) = self
            .session
            .state
            .trigger(now, st.quiet, now - st.last_activity)
        else {
            return;
        };
        self.start_handover(trigger, now);
    }

    /// The person does something (asks, presses the talk key): an automatic handover makes way
    /// so that they do not wait for it. One the person asked for goes on.
    pub(super) fn session_yield(&mut self) {
        let Some(h) = self.session.handover.as_mut() else {
            return;
        };
        if h.trigger == Trigger::Wish || h.yielded {
            return;
        }
        h.yielded = true;
        let turn_id = h.turn_id.clone();
        info!(turn_id, "the person is active: the handover turn makes way");
        self.on_cancel(Some(turn_id));
    }

    /// The last turn of the old session: hidden, not spoken, in the main queue.
    fn start_handover(&mut self, trigger: Trigger, now: DateTime<Utc>) {
        let turn = Turn {
            id: uuid::Uuid::new_v4().to_string(),
            text: session::HANDOVER_TASK.to_string(),
            source: Source::Background,
            spoken: false,
            received: Instant::now(),
            to_thinker_ms: None,
            first_text_ms: None,
            answer: String::new(),
            cancel_requested: false,
            speech: None,
            snapshot: SnapState::None,
            hidden: true,
            tools: 0,
            fresh: false,
        };
        info!(
            turn_id = turn.id,
            ?trigger,
            tokens = self.session.state.tokens,
            "handover: asking the old main session for its note"
        );
        self.session.handover = Some(Handover {
            turn_id: turn.id.clone(),
            started: now,
            trigger,
            note: None,
            timed_out: false,
            yielded: false,
        });
        self.queue.push_front(turn);
        self.try_start();
    }

    /// The guardian's rule for the hidden handover turn: reading and `handover_write`, nothing
    /// that asks the person, changes something or shows something. `Some(message)` denies.
    pub(super) fn handover_policy(
        &self,
        turn_id: Option<&str>,
        tool: &str,
        a: &Assessment,
    ) -> Option<&'static str> {
        let hidden = self
            .running
            .as_ref()
            .is_some_and(|t| t.hidden && turn_id == Some(t.id.as_str()));
        if !hidden {
            return None;
        }
        let allowed = match tool.strip_prefix("mcp__archentic__") {
            Some(name) => HANDOVER_CORE_TOOLS.contains(&name),
            None => a.risk == Risk::Read && !a.deferred && !tool.starts_with("mcp__"),
        };
        (!allowed).then_some(session::HANDOVER_ONLY)
    }

    /// The hidden handover turn ended (nothing of it went to the surfaces or into the
    /// conversation): with a note the next turn starts fresh, without one nothing changes.
    pub(super) fn handover_done(&mut self, turn: &Turn, outcome: &Outcome) {
        let Some(h) = self.session.handover.take() else {
            return;
        };
        let now = self.agenda_now();
        let by_wish = h.trigger == Trigger::Wish;
        let note = h.note.filter(|p| p.exists());
        info!(
            turn_id = turn.id,
            note = ?note,
            total_ms = turn.elapsed_ms(),
            cost_usd = ?outcome.cost_usd,
            cancelled = outcome.cancelled,
            timed_out = h.timed_out,
            error = ?outcome.error,
            "handover turn done"
        );
        let quiet = self.tact_state(now).quiet;
        let s = &mut self.session.state;
        s.wanted = false;
        match note {
            Some(path) => {
                s.pending_fresh = true;
                s.pending_note = Some(path.clone());
                s.retry_after = None;
                // told once the fresh session has begun (a `low` notice at the end of that turn)
                s.pending_tell = (!by_wish).then(|| {
                    let when = if quiet { "heute Nacht" } else { "vorhin" };
                    format!(
                        "{} Ich habe {when} frisch angefangen. Meine Notiz dazu liegt in {}.",
                        notices::BY_THE_WAY,
                        session::display_path(&path)
                    )
                });
            }
            None if h.yielded => {
                info!(
                    turn_id = turn.id,
                    "no handover note: the person began to talk, next attempt at the next calm moment"
                );
            }
            None => {
                let retry = now + session::RETRY_AFTER;
                if s.is_due() {
                    s.retry_after = Some(retry);
                }
                warn!(
                    turn_id = turn.id,
                    timed_out = h.timed_out,
                    error = ?outcome.error,
                    "no handover note: the main session stays, next attempt after {}",
                    clock::rfc3339(&retry)
                );
                if by_wish {
                    self.agenda
                        .notices
                        .add(FRESH_FAILED, NoticePriority::Normal, None, now);
                }
            }
        }
        self.save_session();
    }
}

#[cfg(test)]
mod tests;
