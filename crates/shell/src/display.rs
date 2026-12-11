//! What the shell strip shows, as a pure state machine (no GTK, no clock of its own).
//!
//! The GTK side feeds every [`Input`] together with the current time in ms into
//! [`Display::handle`], renders [`Display::view`] and arms a timer for [`Display::deadline`];
//! when the timer fires it calls [`Display::tick`]. Everything here is unit-tested.
//!
//! Rules (contract step 4, "Oberfläche shell v0"):
//! - `listen {active:true}` → "Ich höre …"; `audio_state transcribing` → "…"
//! - `understood` with `source: voice` → the recognised text; then the answer from `say`
//!   (running along, the tail when it gets long); `working` as a small line
//! - `audio_state` with `detail` (e.g. "Nichts verstanden") and `error` are shown
//! - text turns (`archyctl ask`, checks) are not shown
//! - hide 6 s after `done`, or after the end of speaking (`audio_state idle`) if the answer is
//!   still being spoken when `done` arrives
//!
//! Step 5 ("Oberflächen"):
//! - `confirm_request` is always shown (whatever the source of the turn) as a line with the
//!   buttons "Ja"/"Nein" until `confirm_resolved` (or its timeout plus a few seconds); a click
//!   gives the `confirm_answer` to send ([`Display::answer`])
//! - a click on the strip ([`Display::toggle_details`]) opens "Was dahinter steckt": the
//!   `action_logged` entries of the turn shown (shortened, with risk and snapshot numbers)
//!
//! Step 6 ("shell v1"): Agent Archy's figure at the left of the strip changes with the state
//! ([`View::figure`], see [`Figure`]): listening, thinking/working, done, error, asking.
//!
//! Step 7: the face belongs to the active persona ([`View::face`], from `status.persona`):
//! Archy's pictures for Agent Archy, otherwise the persona's pictures or a circle with its
//! initial. A `notice` (Archy speaks up by herself) is shown like an answer, with the figure
//! `05-fertig`, for [`NOTICE_MS`] (longer if it is still being spoken).
//!
//! Tempo (part B): when no text of the answer has come [`WAITING_AFTER_MS`] after the input
//! ended (the recording stopped: `audio_state transcribing`, else `understood`), the strip shows a
//! quiet sign that Archy is working ([`View::waiting`], three softly pulsing dots); it goes with
//! the first text, the end of the turn or an error. Only visible, never a sound.
//!
//! Step 7b: a `notice` of `kind = "limit"` („Grenze erreicht: …“) is no answer: it goes into a
//! line of its own with a brass border ([`View::limit`]) and leaves whatever the strip shows
//! (a running turn, an answer) as it is. Low ones are not spoken by the core; the strip only
//! shows them.

use std::collections::VecDeque;

use protocol::{ActionEntry, AudioPhase, Event, Source};

pub use crate::figure::{Face, Figure};

/// How long the strip stays after the end of a turn (or after a message like "Nichts verstanden").
pub const HIDE_AFTER_MS: u64 = 6_000;
/// How long a `notice` stays at least (step 7).
pub const NOTICE_MS: u64 = 12_000;
/// Safety net: hide when nothing has happened for this long while visible (lost `talk stop`,
/// crashed audio service, …), so the strip never sticks on screen.
pub const STALE_AFTER_MS: u64 = 120_000;
/// Show at most this many characters of the answer: about three lines of the strip, so a long
/// answer shows its last lines.
pub const MAX_ANSWER_CHARS: usize = 320;

/// After this long without text of the answer (from the end of the input) the quiet working
/// sign appears (tempo, part B).
pub const WAITING_AFTER_MS: u64 = 2_500;
/// The quiet working sign: three dots, pulsing softly (style `archy-waiting`).
pub const TEXT_WAITING: &str = "• • •";
/// Text shown while recording.
pub const TEXT_LISTENING: &str = "Ich höre …";
/// Text shown while the recording is transcribed.
pub const TEXT_TRANSCRIBING: &str = "…";
/// Text shown when the connection to the core is lost while the strip is visible.
pub const TEXT_DISCONNECTED: &str = "Die Verbindung zum Kern ist weg.";
/// Heading of the details area.
pub const TEXT_DETAILS: &str = "Was dahinter steckt";
/// Shown in the details area when nothing has been logged for the turn.
pub const TEXT_NO_ACTIONS: &str = "Noch nichts getan.";
/// After `confirm_resolved`, when the strip showed nothing but the question.
pub const TEXT_ALLOWED: &str = "Erlaubt.";
pub const TEXT_DENIED: &str = "Nicht erlaubt.";
pub const TEXT_NO_ANSWER: &str = "Keine Antwort, also nicht erlaubt.";
/// How long that result stays.
pub const RESULT_AFTER_MS: u64 = 2_500;
/// A confirmation stays at most its `timeout_s` plus this long without `confirm_resolved`.
pub const CONFIRM_GRACE_MS: u64 = 5_000;
/// `status.open_confirms` carries no time limit: assume the core's (60 s) from now.
pub const OPEN_CONFIRM_TIMEOUT_S: u32 = 60;
/// While "Was dahinter steckt" is open the strip stays at least this long after the last click.
pub const DETAILS_KEEP_MS: u64 = 30_000;
/// Remember the actions of this many turns, at most this many per turn.
const ACTION_TURNS: usize = 8;
const ACTIONS_PER_TURN: usize = 40;
/// Longest tool input shown in the details.
pub const MAX_ACTION_INPUT_CHARS: usize = 90;

/// Everything the strip reacts to.
#[derive(Debug, Clone, PartialEq)]
// an event is large and `Disconnected` empty, but nearly every input is an event
#[allow(clippy::large_enum_variant)]
pub enum Input {
    /// An event from the core.
    Event(Event),
    /// The connection to the core was lost (the network thread reconnects by itself).
    Disconnected,
}

/// What kind of line the status line is (decides its style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusKind {
    #[default]
    Normal,
    Error,
}

/// A confirmation waiting for the person.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfirmView {
    pub confirm_id: String,
    /// The question in plain German („Darf ich … ?“).
    pub question: String,
    /// What exactly would run (shortened); may be empty.
    pub detail: String,
    /// The person clicked (buttons are then inactive until `confirm_resolved`).
    pub answered: Option<bool>,
}

/// What the strip shows right now. Empty strings mean "line not shown".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct View {
    pub visible: bool,
    /// "Ich höre …", "…", "Nichts verstanden", an error.
    pub status: String,
    pub status_kind: StatusKind,
    /// What Agent Archy understood.
    pub question: String,
    /// The answer so far (only its tail when long).
    pub answer: String,
    /// What is going on in the background ("Sucht im Netz …").
    pub working: String,
    /// No text yet, [`WAITING_AFTER_MS`] after the input ended: show the quiet working sign.
    pub waiting: bool,
    /// A limit Archy ran into („Grenze erreicht: …“, step 7b), shown with a brass border.
    pub limit: String,
    /// The open confirmation, shown with "Ja"/"Nein".
    pub confirm: Option<ConfirmView>,
    /// "Was dahinter steckt" is open.
    pub details_open: bool,
    /// Lines of the details area (only filled while open).
    pub details: Vec<String>,
    /// How many actions the turn shown has logged (for the heading).
    pub action_count: usize,
    /// Which picture of Agent Archy the strip shows.
    pub figure: Figure,
    /// Whose face: Archy's pictures, another persona's pictures or a circle (step 7).
    pub face: Face,
}

/// The state machine behind the strip.
#[derive(Debug, Clone, Default)]
pub struct Display {
    view: View,
    /// The voice turn being shown.
    turn_id: Option<String>,
    /// `done` arrived for `turn_id`.
    turn_done: bool,
    /// Last phase reported by the audio service.
    audio: Option<AudioPhase>,
    /// When to hide (ms, same clock as `now_ms`).
    deadline: Option<u64>,
    /// The turn of the open confirmation, if it has one.
    confirm_turn: Option<String>,
    /// When to drop the open confirmation if `confirm_resolved` never comes.
    confirm_until: Option<u64>,
    /// `action_logged` lines of the last turns (any source), oldest first.
    actions: VecDeque<(String, Vec<String>)>,
    /// The active persona, from the last `status` (step 7).
    persona: Option<protocol::ActivePersona>,
    /// A `notice` is shown: do not hide before this (ms).
    notice_until: Option<u64>,
    /// When the input of the coming turn ended (the recording stopped), ms.
    input_ended: Option<u64>,
    /// When to show the quiet working sign if no text has come by then (ms).
    waiting_at: Option<u64>,
}

impl Display {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    /// When [`Display::tick`] should be called next (ms), if at all. While a confirmation is
    /// open only its own limit counts.
    pub fn deadline(&self) -> Option<u64> {
        let hide = self.confirm_until.or(self.deadline);
        match (self.waiting_at, hide) {
            (Some(w), Some(h)) => Some(w.min(h)),
            (w, h) => w.or(h),
        }
    }

    /// The person clicked "Ja" (`allow`) or "Nein". Returns the `confirm_answer` to send, or
    /// `None` when no confirmation is open or it was already answered.
    pub fn answer(&mut self, allow: bool) -> Option<Event> {
        let c = self.view.confirm.as_mut()?;
        if c.answered.is_some() {
            return None;
        }
        c.answered = Some(allow);
        let ev = Event::ConfirmAnswer {
            confirm_id: c.confirm_id.clone(),
            allow,
        };
        self.update_figure();
        Some(ev)
    }

    /// The person clicked the strip: open or close "Was dahinter steckt". Returns true when the
    /// view changed.
    pub fn toggle_details(&mut self, now_ms: u64) -> bool {
        if !self.view.visible {
            return false;
        }
        self.view.details_open = !self.view.details_open;
        if self.view.details_open
            && let Some(d) = self.deadline
        {
            // give the person time to read
            self.deadline = Some(d.max(now_ms + DETAILS_KEEP_MS));
        }
        self.refresh_details();
        true
    }

    /// Feed one input. Returns true when the view changed.
    pub fn handle(&mut self, input: &Input, now_ms: u64) -> bool {
        let before = self.view.clone();
        match input {
            Input::Event(ev) => self.on_event(ev, now_ms),
            Input::Disconnected => {
                self.audio = None;
                self.stop_waiting();
                // the core decides the open question by itself (timeout)
                self.drop_confirm();
                if self.view.visible {
                    self.view.status = TEXT_DISCONNECTED.into();
                    self.view.status_kind = StatusKind::Error;
                    self.view.working.clear();
                    self.hide_in(now_ms, HIDE_AFTER_MS);
                }
            }
        }
        self.update_figure();
        self.view.face = Face::of(self.persona.as_ref());
        self.view != before
    }

    /// The timer fired. Returns true when the view changed.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        if self.waiting_at.is_some_and(|w| now_ms >= w) {
            self.waiting_at = None;
            if self.turn_runs() && self.view.answer.trim().is_empty() && !self.view.waiting {
                self.view.waiting = true;
                changed = true;
            }
        }
        changed | self.tick_hide(now_ms)
    }

    fn tick_hide(&mut self, now_ms: u64) -> bool {
        if let Some(until) = self.confirm_until {
            if now_ms < until {
                return false;
            }
            // `confirm_resolved` never came: drop the question
            self.drop_confirm();
            if self.only_confirm_shown() {
                self.reset();
            } else if self.deadline.is_none() {
                self.keep_alive(now_ms);
            }
            self.update_figure();
            return true;
        }
        match self.deadline {
            Some(d) if now_ms >= d => {
                let was_visible = self.view.visible;
                self.reset();
                was_visible
            }
            _ => false,
        }
    }

    fn on_event(&mut self, ev: &Event, now: u64) {
        if let Event::Status { persona, .. } = ev {
            self.persona = persona.clone();
        }
        match ev {
            Event::Listen { active: true } => self.start_listening(now),
            // Recording stops; `audio_state transcribing` follows. Keep what is shown (and an
            // error such as "Ton-Dienst läuft nicht" keeps its 6 s).
            Event::Listen { active: false } => {}
            Event::AudioState { phase, detail, .. } => self.on_audio_state(*phase, detail, now),
            Event::Understood {
                turn_id,
                text,
                source: Source::Voice,
                ..
            } => {
                self.turn_id = Some(turn_id.clone());
                self.turn_done = false;
                self.notice_until = None;
                self.view = View {
                    visible: true,
                    question: text.trim().to_string(),
                    confirm: self.view.confirm.take(),
                    ..View::default()
                };
                let at = self.input_ended.take().unwrap_or(now) + WAITING_AFTER_MS;
                if now >= at {
                    // the transcription itself took that long: show it at once
                    self.view.waiting = true;
                } else {
                    self.waiting_at = Some(at);
                }
                self.refresh_details();
                self.keep_alive(now);
            }
            Event::Say { turn_id, text } if self.is_shown_turn(turn_id) => {
                if !text.trim().is_empty() {
                    self.stop_waiting();
                }
                self.view.answer.push_str(text);
                self.view.answer = tail_chars(&self.view.answer, MAX_ANSWER_CHARS);
                self.view.working.clear();
                self.view.visible = true;
                self.keep_alive(now);
            }
            Event::Working { turn_id, what } if self.is_shown_turn(turn_id) => {
                self.view.working = what.trim().to_string();
                self.view.visible = true;
                self.keep_alive(now);
            }
            Event::Done { turn_id, text, .. } if self.is_shown_turn(turn_id) => {
                self.turn_done = true;
                self.stop_waiting();
                self.view.working.clear();
                if self.view.answer.trim().is_empty() && !text.trim().is_empty() {
                    self.view.answer = tail_chars(text, MAX_ANSWER_CHARS);
                }
                if self.audio == Some(AudioPhase::Speaking) {
                    // Wait for `audio_state idle`.
                    self.keep_alive(now);
                } else {
                    self.hide_in(now, HIDE_AFTER_MS);
                }
            }
            Event::ConfirmRequest {
                confirm_id,
                turn_id,
                question,
                detail,
                timeout_s,
            } => {
                if !self.view.visible {
                    // nothing else on screen (e.g. a typed turn): only the question
                    self.turn_id = None;
                    self.turn_done = false;
                    self.view = View {
                        visible: true,
                        ..View::default()
                    };
                }
                self.view.confirm = Some(ConfirmView {
                    confirm_id: confirm_id.clone(),
                    question: question.trim().to_string(),
                    detail: detail
                        .as_deref()
                        .map(|d| shorten(d.trim(), MAX_ACTION_INPUT_CHARS * 2))
                        .unwrap_or_default(),
                    answered: None,
                });
                self.confirm_turn = turn_id.clone();
                self.confirm_until = Some(now + *timeout_s as u64 * 1000 + CONFIRM_GRACE_MS);
                self.refresh_details();
            }
            Event::ConfirmResolved {
                confirm_id,
                allow,
                via,
            } if self.view.confirm.as_ref().map(|c| &c.confirm_id) == Some(confirm_id) => {
                let only_confirm = self.only_confirm_shown();
                self.drop_confirm();
                if only_confirm {
                    self.view.status = if *allow {
                        TEXT_ALLOWED
                    } else if via == "timeout" {
                        TEXT_NO_ANSWER
                    } else {
                        TEXT_DENIED
                    }
                    .to_string();
                    self.view.status_kind = StatusKind::Normal;
                    self.hide_in(now, RESULT_AFTER_MS);
                } else if self.deadline.is_none() {
                    self.keep_alive(now);
                }
                self.refresh_details();
            }
            // after connecting: a confirmation that was asked before this shell was there
            Event::Status { open_confirms, .. } if self.view.confirm.is_none() => {
                if let Some(c) = open_confirms.first() {
                    let request = Event::ConfirmRequest {
                        confirm_id: c.confirm_id.clone(),
                        turn_id: c.turn_id.clone(),
                        question: c.question.clone(),
                        detail: None,
                        timeout_s: OPEN_CONFIRM_TIMEOUT_S,
                    };
                    self.on_event(&request, now);
                }
            }
            Event::Notice {
                text,
                kind: Some(kind),
                ..
            } if kind == protocol::NOTICE_KIND_LIMIT && !text.trim().is_empty() => {
                // not an answer: a line of its own, the rest of the strip stays as it is
                let busy = self.view.visible
                    && (self.view.confirm.is_some()
                        || (self.turn_id.is_some() && !self.turn_done)
                        || matches!(
                            self.audio,
                            Some(AudioPhase::Listening | AudioPhase::Transcribing)
                        ));
                self.view.visible = true;
                self.view.limit = tail_chars(text.trim(), MAX_ANSWER_CHARS);
                self.notice_until = Some(now + NOTICE_MS);
                if !busy {
                    self.hide_in(now, NOTICE_MS);
                }
            }
            Event::Notice { text, .. } if !text.trim().is_empty() => {
                // like a finished answer of its own: figure `05-fertig`, 12 s
                self.turn_id = None;
                self.turn_done = true;
                self.view = View {
                    visible: true,
                    answer: tail_chars(text.trim(), MAX_ANSWER_CHARS),
                    confirm: self.view.confirm.take(),
                    ..View::default()
                };
                self.refresh_details();
                self.notice_until = Some(now + NOTICE_MS);
                self.hide_in(now, NOTICE_MS);
            }
            Event::ActionLogged { entry } => {
                if let Some(turn) = entry.turn_id.as_deref() {
                    self.remember_action(turn, action_line(entry));
                    self.refresh_details();
                }
            }
            Event::Error { turn_id, message } => {
                let ours = match turn_id {
                    None => true,
                    Some(t) => self.is_shown_turn(t),
                };
                if ours {
                    self.stop_waiting();
                    self.view.visible = true;
                    self.view.status = message.trim().to_string();
                    self.view.status_kind = StatusKind::Error;
                    self.view.working.clear();
                    self.hide_in(now, HIDE_AFTER_MS);
                }
            }
            _ => {}
        }
    }

    fn on_audio_state(&mut self, phase: AudioPhase, detail: &Option<String>, now: u64) {
        let detail = detail.as_deref().map(str::trim).filter(|d| !d.is_empty());
        self.audio = Some(phase);
        match phase {
            AudioPhase::Listening => {
                if !(self.view.visible && self.view.status == TEXT_LISTENING) {
                    self.start_listening(now);
                }
            }
            AudioPhase::Transcribing => {
                self.turn_id = None;
                self.turn_done = false;
                self.notice_until = None;
                self.waiting_at = None;
                // the recording is over: the 2.5 s of the working sign count from here
                self.input_ended = Some(now);
                self.view = View {
                    visible: true,
                    status: detail.unwrap_or(TEXT_TRANSCRIBING).to_string(),
                    confirm: self.view.confirm.take(),
                    ..View::default()
                };
                self.refresh_details();
                self.keep_alive(now);
            }
            AudioPhase::Speaking => {
                if let Some(d) = detail {
                    self.set_status(d);
                }
                if self.view.visible {
                    self.keep_alive(now);
                }
            }
            AudioPhase::Idle => {
                if let Some(d) = detail {
                    // E.g. "Nichts verstanden" or "Der Sprach-Dienst antwortet nicht".
                    self.view.visible = true;
                    self.set_status(d);
                    self.view.working.clear();
                    self.hide_in(now, HIDE_AFTER_MS);
                } else if self.view.visible && (self.turn_id.is_none() || self.turn_done) {
                    // Done speaking (or nothing came of the recording).
                    self.hide_in(now, HIDE_AFTER_MS);
                } else if self.view.visible {
                    // Between two sentences while the answer is still coming.
                    self.keep_alive(now);
                }
            }
        }
    }

    fn start_listening(&mut self, now: u64) {
        self.turn_id = None;
        self.turn_done = false;
        self.notice_until = None;
        self.input_ended = None;
        self.waiting_at = None;
        self.view = View {
            visible: true,
            status: TEXT_LISTENING.into(),
            // an open question stays (it may be answered by voice)
            confirm: self.view.confirm.take(),
            ..View::default()
        };
        self.refresh_details();
        self.keep_alive(now);
    }

    /// Picks Agent Archy's picture for what the strip shows now.
    fn update_figure(&mut self) {
        let v = &self.view;
        self.view.figure = if !v.visible {
            Figure::default()
        } else if v.confirm.as_ref().is_some_and(|c| c.answered.is_none()) {
            Figure::Guardian
        } else if v.status_kind == StatusKind::Error {
            Figure::Cannot
        } else if v.status == TEXT_LISTENING || v.status == TEXT_TRANSCRIBING {
            Figure::Listening
        } else if v.status == TEXT_ALLOWED {
            Figure::Done
        } else if v.status == TEXT_DENIED || v.status == TEXT_NO_ANSWER {
            Figure::Guardian
        } else if !v.status.is_empty() && self.turn_id.is_none() {
            // a message of the audio service such as "Nichts verstanden"
            Figure::Cannot
        } else if self.turn_done {
            Figure::Done
        } else if self.turn_id.is_none() && v.answer.is_empty() && !v.limit.is_empty() {
            // only a limit on the strip
            Figure::Done
        } else {
            Figure::Thinking
        };
    }

    /// A voice turn is shown and not done yet.
    fn turn_runs(&self) -> bool {
        self.view.visible && self.turn_id.is_some() && !self.turn_done
    }

    /// Text came (or the turn ended): no working sign, and none later.
    fn stop_waiting(&mut self) {
        self.waiting_at = None;
        self.view.waiting = false;
    }

    fn drop_confirm(&mut self) {
        self.view.confirm = None;
        self.confirm_turn = None;
        self.confirm_until = None;
    }

    /// The strip shows the question and nothing else.
    fn only_confirm_shown(&self) -> bool {
        let v = &self.view;
        v.status.is_empty() && v.question.is_empty() && v.answer.is_empty() && v.working.is_empty()
    }

    /// The turn whose actions "Was dahinter steckt" lists: the open question's, else the
    /// spoken turn on screen.
    fn details_turn(&self) -> Option<&str> {
        self.confirm_turn.as_deref().or(self.turn_id.as_deref())
    }

    fn remember_action(&mut self, turn: &str, line: String) {
        if let Some((_, lines)) = self.actions.iter_mut().find(|(t, _)| t == turn) {
            if lines.len() >= ACTIONS_PER_TURN {
                lines.remove(0);
            }
            lines.push(line);
            return;
        }
        if self.actions.len() >= ACTION_TURNS {
            self.actions.pop_front();
        }
        self.actions.push_back((turn.to_string(), vec![line]));
    }

    fn refresh_details(&mut self) {
        let lines: Vec<String> = self
            .details_turn()
            .and_then(|t| self.actions.iter().find(|(id, _)| id == t))
            .map(|(_, l)| l.clone())
            .unwrap_or_default();
        self.view.action_count = lines.len();
        self.view.details = if !self.view.details_open {
            Vec::new()
        } else if lines.is_empty() {
            vec![TEXT_NO_ACTIONS.to_string()]
        } else {
            lines
        };
    }

    fn set_status(&mut self, text: &str) {
        self.view.status = text.to_string();
        self.view.status_kind = StatusKind::Normal;
    }

    fn is_shown_turn(&self, turn_id: &str) -> bool {
        self.turn_id.as_deref() == Some(turn_id)
    }

    /// Something is going on: only the safety net may hide the strip.
    fn keep_alive(&mut self, now: u64) {
        self.deadline = Some(now + STALE_AFTER_MS);
    }

    fn hide_in(&mut self, now: u64, ms: u64) {
        // a notice stays its 12 s even when its speech ends earlier
        self.deadline = Some((now + ms).max(self.notice_until.unwrap_or(0)));
    }

    fn reset(&mut self) {
        *self = Self {
            audio: self.audio,
            actions: std::mem::take(&mut self.actions),
            persona: self.persona.take(),
            ..Self::default()
        };
        self.view.face = Face::of(self.persona.as_ref());
    }
}

/// One line of "Was dahinter steckt": tool, what it got, risk, snapshots, e.g.
/// `Bash: sudo pacman -S cowsay · ändert · Snapshots root#41 home#7`.
pub fn action_line(entry: &ActionEntry) -> String {
    let tool = entry
        .tool
        .strip_prefix("mcp__archentic__")
        .unwrap_or(&entry.tool);
    let input = tool_input_summary(&entry.input);
    let mut out = tool.to_string();
    if !input.is_empty() {
        out.push_str(": ");
        out.push_str(&shorten(&input, MAX_ACTION_INPUT_CHARS));
    }
    if let Some(r) = entry.risk.as_deref().filter(|r| !r.is_empty()) {
        out.push_str(" · ");
        out.push_str(risk_words(r));
    }
    match entry.decision.as_str() {
        "deny" => out.push_str(" · abgelehnt"),
        "ask" => out.push_str(" · Rückfrage"),
        _ => {}
    }
    if !entry.snapshots.is_empty() {
        out.push_str(" · Snapshots ");
        out.push_str(&entry.snapshots.join(" "));
    }
    out
}

/// The risk class in plain German.
pub fn risk_words(risk: &str) -> &str {
    match risk {
        "read" => "liest nur",
        "change" => "ändert",
        "final" => "endgültig",
        "outside" => "verlässt den Rechner",
        "grey" => "Grauzone",
        "never" => "verboten",
        other => other,
    }
}

/// The interesting part of a tool input: the command of `Bash`, the file of `Write`/`Edit`,
/// the pattern of a search, else the compact JSON.
pub fn tool_input_summary(input: &serde_json::Value) -> String {
    for key in ["command", "file_path", "path", "pattern", "url", "query"] {
        if let Some(v) = input.get(key).and_then(|v| v.as_str()) {
            return v.to_string();
        }
    }
    match input {
        serde_json::Value::Object(m) if m.is_empty() => String::new(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// One line, at most `max` characters, "…" at the end when cut.
pub fn shorten(text: &str, max: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        return one_line;
    }
    let mut out: String = one_line.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The last `max` characters of `text`, cut at a word boundary and marked with "… ".
pub fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let skip = count - max;
    let rest: String = text.chars().skip(skip).collect();
    // Start at the next word, unless that throws away too much.
    let rest = match rest.find(char::is_whitespace) {
        Some(i) if i < 40 => rest[i..].trim_start().to_string(),
        _ => rest,
    };
    format!("… {rest}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{Timings, Usage};

    fn ev(e: Event) -> Input {
        Input::Event(e)
    }
    fn listen(active: bool) -> Input {
        ev(Event::Listen { active })
    }
    fn audio(phase: AudioPhase, detail: Option<&str>) -> Input {
        ev(Event::AudioState {
            phase,
            detail: detail.map(Into::into),
            client_ref: None,
        })
    }
    fn understood(turn: &str, text: &str, source: Source) -> Input {
        ev(Event::Understood {
            turn_id: turn.into(),
            text: text.into(),
            source,
            client_ref: None,
        })
    }
    fn say(turn: &str, text: &str) -> Input {
        ev(Event::Say {
            turn_id: turn.into(),
            text: text.into(),
        })
    }
    fn working(turn: &str, what: &str) -> Input {
        ev(Event::Working {
            turn_id: turn.into(),
            what: what.into(),
        })
    }
    fn done(turn: &str, text: &str) -> Input {
        ev(Event::Done {
            turn_id: turn.into(),
            text: text.into(),
            timings: Timings::default(),
            cost_usd: None,
            usage: Usage::default(),
            cancelled: false,
        })
    }
    fn error(turn: Option<&str>, msg: &str) -> Input {
        ev(Event::Error {
            turn_id: turn.map(Into::into),
            message: msg.into(),
        })
    }

    /// Runs a full spoken turn up to the first sentence being spoken.
    fn voice_turn(d: &mut Display) {
        d.handle(&listen(true), 0);
        d.handle(&audio(AudioPhase::Listening, None), 10);
        d.handle(&listen(false), 2_000);
        d.handle(&audio(AudioPhase::Transcribing, None), 2_010);
        d.handle(&understood("t1", "Wie spät ist es?", Source::Voice), 2_300);
        d.handle(&say("t1", "Es ist "), 2_800);
        d.handle(&audio(AudioPhase::Speaking, None), 3_000);
        d.handle(&say("t1", "kurz nach acht."), 3_100);
    }

    #[test]
    fn starts_hidden() {
        let d = Display::new();
        assert!(!d.view().visible);
        assert_eq!(d.deadline(), None);
    }

    #[test]
    fn listen_shows_listening() {
        let mut d = Display::new();
        assert!(d.handle(&listen(true), 0));
        assert!(d.view().visible);
        assert_eq!(d.view().status, "Ich höre …");
        // audio_state listening right after does not change anything
        assert!(!d.handle(&audio(AudioPhase::Listening, None), 5));
    }

    #[test]
    fn transcribing_shows_dots() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(&listen(false), 1_000);
        assert_eq!(d.view().status, "Ich höre …");
        d.handle(&audio(AudioPhase::Transcribing, None), 1_010);
        assert_eq!(d.view().status, "…");
        assert!(d.view().visible);
    }

    #[test]
    fn full_voice_turn() {
        let mut d = Display::new();
        voice_turn(&mut d);
        let v = d.view();
        assert!(v.visible);
        assert_eq!(v.status, "");
        assert_eq!(v.question, "Wie spät ist es?");
        assert_eq!(v.answer, "Es ist kurz nach acht.");

        // done while still speaking: stays until audio is idle
        d.handle(&done("t1", "Es ist kurz nach acht."), 3_200);
        assert!(d.deadline().unwrap() >= 3_200 + STALE_AFTER_MS);
        assert!(!d.tick(3_200 + HIDE_AFTER_MS));
        assert!(d.view().visible);

        d.handle(&audio(AudioPhase::Idle, None), 5_000);
        assert_eq!(d.deadline(), Some(5_000 + HIDE_AFTER_MS));
        assert!(!d.tick(5_000 + HIDE_AFTER_MS - 1));
        assert!(d.tick(5_000 + HIDE_AFTER_MS));
        assert!(!d.view().visible);
        assert_eq!(d.view(), &View::default());
    }

    #[test]
    fn done_without_speaking_hides_after_6s() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(&understood("t1", "Hallo", Source::Voice), 100);
        d.handle(&say("t1", "Hallo!"), 200);
        d.handle(&done("t1", "Hallo!"), 300);
        assert_eq!(d.deadline(), Some(300 + HIDE_AFTER_MS));
        assert!(d.tick(300 + HIDE_AFTER_MS));
        assert!(!d.view().visible);
    }

    #[test]
    fn idle_between_sentences_does_not_hide_running_turn() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&audio(AudioPhase::Idle, None), 4_000);
        // turn not done yet: only the safety net
        assert_eq!(d.deadline(), Some(4_000 + STALE_AFTER_MS));
        d.handle(&say("t1", " Noch was."), 4_500);
        d.handle(&audio(AudioPhase::Speaking, None), 4_600);
        assert!(d.view().visible);
    }

    #[test]
    fn text_turns_are_not_shown() {
        let mut d = Display::new();
        assert!(!d.handle(&understood("x", "getippt", Source::Text), 0));
        assert!(!d.handle(&say("x", "Antwort"), 10));
        assert!(!d.handle(&working("x", "Sucht im Netz"), 20));
        assert!(!d.handle(&error(Some("x"), "kaputt"), 30));
        assert!(!d.handle(&done("x", "Antwort"), 40));
        assert!(!d.handle(&understood("c", "Prüfung", Source::Check), 50));
        assert!(!d.view().visible);
        assert_eq!(d.deadline(), None);
    }

    #[test]
    fn text_turn_during_voice_turn_is_ignored() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&understood("x", "getippt", Source::Text), 3_500);
        d.handle(&say("x", "Fremd"), 3_600);
        assert_eq!(d.view().question, "Wie spät ist es?");
        assert_eq!(d.view().answer, "Es ist kurz nach acht.");
    }

    #[test]
    fn working_line_and_cleared_by_text() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(&understood("t1", "Wetter?", Source::Voice), 100);
        d.handle(&working("t1", "Sucht im Netz …"), 200);
        assert_eq!(d.view().working, "Sucht im Netz …");
        d.handle(&say("t1", "Sonnig."), 300);
        assert_eq!(d.view().working, "");
        assert_eq!(d.view().answer, "Sonnig.");
    }

    #[test]
    fn working_sign_after_2_5_s_without_text() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(&listen(false), 2_000);
        d.handle(&audio(AudioPhase::Transcribing, None), 2_010);
        d.handle(
            &understood("t1", "Wie wird das Wetter morgen?", Source::Voice),
            2_300,
        );
        // counted from the end of the recording, not from `understood`
        assert_eq!(d.deadline(), Some(2_010 + WAITING_AFTER_MS));
        assert!(!d.tick(2_010 + WAITING_AFTER_MS - 1));
        assert!(!d.view().waiting);
        // a tool started: its line comes, the sign does not yet
        d.handle(&working("t1", "Ich suche im Netz"), 3_000);
        assert!(!d.view().waiting);
        assert!(d.tick(2_010 + WAITING_AFTER_MS));
        assert!(d.view().waiting);
        assert_eq!(d.view().figure, Figure::Thinking);
        // back to the safety net only
        assert_eq!(d.deadline(), Some(3_000 + STALE_AFTER_MS));
        // goes with the first text
        assert!(d.handle(&say("t1", "Morgen wird es sonnig."), 5_000));
        assert!(!d.view().waiting);
        assert_eq!(d.view().working, "");
    }

    #[test]
    fn no_working_sign_when_text_comes_in_time() {
        let mut d = Display::new();
        voice_turn(&mut d);
        assert!(!d.view().waiting);
        // the first text at 2.8 s cancelled it: nothing due at 4.51 s
        assert_eq!(d.deadline(), Some(3_100 + STALE_AFTER_MS));
        assert!(!d.tick(2_010 + WAITING_AFTER_MS));
        assert!(!d.view().waiting);
    }

    #[test]
    fn whitespace_is_no_text_for_the_working_sign() {
        let mut d = Display::new();
        d.handle(&understood("t1", "Hallo", Source::Voice), 0);
        d.handle(&say("t1", "\n"), 100);
        assert!(d.tick(WAITING_AFTER_MS));
        assert!(d.view().waiting);
    }

    #[test]
    fn working_sign_goes_with_done_and_error() {
        for end in [done("t1", ""), error(Some("t1"), "Das hat nicht geklappt.")] {
            let mut d = Display::new();
            d.handle(&understood("t1", "Hallo", Source::Voice), 0);
            assert!(d.tick(WAITING_AFTER_MS));
            assert!(d.view().waiting);
            d.handle(&end, 4_000);
            assert!(!d.view().waiting);
        }
        // done before the sign was due: it never comes
        let mut d = Display::new();
        d.handle(&understood("t1", "Hallo", Source::Voice), 0);
        d.handle(&done("t1", ""), 1_000);
        assert_eq!(d.deadline(), Some(1_000 + HIDE_AFTER_MS));
        assert!(!d.tick(WAITING_AFTER_MS));
        assert!(!d.view().waiting);
    }

    #[test]
    fn slow_transcription_shows_the_sign_at_once() {
        let mut d = Display::new();
        d.handle(&audio(AudioPhase::Transcribing, None), 0);
        d.handle(&understood("t1", "Hallo", Source::Voice), 3_000);
        assert!(d.view().waiting);
    }

    #[test]
    fn working_sign_while_a_question_is_open() {
        let mut d = Display::new();
        d.handle(&understood("t1", "Installier cowsay", Source::Voice), 0);
        d.handle(&confirm_req("c1", Some("t1")), 500);
        // the question's own limit is later; the sign still comes on time
        assert_eq!(d.deadline(), Some(WAITING_AFTER_MS));
        assert!(d.tick(WAITING_AFTER_MS));
        assert!(d.view().waiting);
        assert!(d.view().confirm.is_some());
    }

    #[test]
    fn no_working_sign_for_text_turns() {
        let mut d = Display::new();
        d.handle(&understood("x", "getippt", Source::Text), 0);
        assert_eq!(d.deadline(), None);
        assert!(!d.tick(WAITING_AFTER_MS));
        assert!(!d.view().waiting);
    }

    #[test]
    fn nothing_understood() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(&listen(false), 200);
        d.handle(&audio(AudioPhase::Transcribing, None), 210);
        d.handle(&audio(AudioPhase::Idle, Some("Nichts verstanden")), 400);
        assert!(d.view().visible);
        assert_eq!(d.view().status, "Nichts verstanden");
        assert_eq!(d.view().status_kind, StatusKind::Normal);
        assert_eq!(d.deadline(), Some(400 + HIDE_AFTER_MS));
        assert!(d.tick(400 + HIDE_AFTER_MS));
        assert!(!d.view().visible);
    }

    #[test]
    fn error_without_turn_is_shown() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(
            &error(
                None,
                "Ich kann gerade nicht hören: der Ton-Dienst läuft nicht.",
            ),
            1,
        );
        let v = d.view();
        assert!(v.visible);
        assert_eq!(v.status_kind, StatusKind::Error);
        assert!(v.status.starts_with("Ich kann gerade nicht hören"));
        // talk stop does not push the hiding further out
        d.handle(&listen(false), 500);
        assert!(d.tick(1 + HIDE_AFTER_MS));
    }

    #[test]
    fn error_of_voice_turn_is_shown() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&error(Some("t1"), "Der Denker antwortet nicht."), 4_000);
        assert_eq!(d.view().status, "Der Denker antwortet nicht.");
        assert_eq!(d.view().status_kind, StatusKind::Error);
        assert_eq!(d.view().answer, "Es ist kurz nach acht.");
    }

    #[test]
    fn barge_in_starts_fresh() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&listen(true), 4_000);
        let v = d.view();
        assert_eq!(v.status, "Ich höre …");
        assert_eq!(v.question, "");
        assert_eq!(v.answer, "");
        // late events of the old turn are ignored
        d.handle(&say("t1", " alt"), 4_100);
        d.handle(&done("t1", "alt"), 4_200);
        assert_eq!(d.view().answer, "");
        assert_eq!(d.deadline(), Some(4_000 + STALE_AFTER_MS));
    }

    #[test]
    fn listen_cancels_pending_hide() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(&audio(AudioPhase::Idle, Some("Nichts verstanden")), 100);
        d.handle(&listen(true), 2_000);
        assert!(!d.tick(100 + HIDE_AFTER_MS));
        assert!(d.view().visible);
    }

    #[test]
    fn listen_file_turn_is_shown() {
        // archyctl check --audio: no listen, audio starts with transcribing
        let mut d = Display::new();
        d.handle(
            &ev(Event::ListenFile {
                path: "/x.wav".into(),
                play: false,
                client_ref: Some("r".into()),
            }),
            0,
        );
        assert!(!d.view().visible);
        d.handle(&audio(AudioPhase::Transcribing, None), 5);
        assert_eq!(d.view().status, "…");
        d.handle(&understood("t9", "Wie spät?", Source::Voice), 300);
        d.handle(&say("t9", "Acht."), 400);
        d.handle(&done("t9", "Acht."), 500);
        assert!(d.view().visible);
        assert!(d.tick(500 + HIDE_AFTER_MS));
    }

    #[test]
    fn done_text_fills_missing_answer() {
        let mut d = Display::new();
        d.handle(&understood("t1", "Hallo", Source::Voice), 0);
        d.handle(&done("t1", "Hallo zurück."), 100);
        assert_eq!(d.view().answer, "Hallo zurück.");
    }

    #[test]
    fn long_answer_keeps_tail() {
        let mut d = Display::new();
        d.handle(&understood("t1", "Erzähl", Source::Voice), 0);
        for i in 0..200 {
            d.handle(&say("t1", &format!("Satz {i} ist hier. ")), i);
        }
        let a = &d.view().answer;
        assert!(a.chars().count() <= MAX_ANSWER_CHARS + 2);
        assert!(a.starts_with("… "));
        assert!(a.trim_end().ends_with("Satz 199 ist hier."));
    }

    #[test]
    fn tail_chars_cuts_at_word() {
        assert_eq!(tail_chars("kurz", 10), "kurz");
        assert_eq!(tail_chars("eins zwei drei vier", 9), "… vier");
        // no whitespace near the cut: plain cut
        let long: String = "x".repeat(100);
        assert_eq!(tail_chars(&long, 10), format!("… {}", "x".repeat(10)));
        // umlauts are counted as characters, not bytes
        assert_eq!(tail_chars("äöü äöü", 3), "… äöü");
    }

    #[test]
    fn disconnect_while_visible_hides_later() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&Input::Disconnected, 5_000);
        assert_eq!(d.view().status, TEXT_DISCONNECTED);
        assert_eq!(d.deadline(), Some(5_000 + HIDE_AFTER_MS));
        assert!(d.tick(11_000));
        // disconnect while hidden: nothing
        assert!(!d.handle(&Input::Disconnected, 12_000));
        assert!(!d.view().visible);
    }

    #[test]
    fn safety_net_hides_stuck_strip() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        assert!(!d.tick(STALE_AFTER_MS - 1));
        assert!(d.tick(STALE_AFTER_MS));
        assert!(!d.view().visible);
    }

    fn confirm_req(id: &str, turn: Option<&str>) -> Input {
        ev(Event::ConfirmRequest {
            confirm_id: id.into(),
            turn_id: turn.map(Into::into),
            question: "Darf ich nach GitHub pushen?".into(),
            detail: Some("git push origin main".into()),
            timeout_s: 60,
        })
    }
    fn resolved(id: &str, allow: bool, via: &str) -> Input {
        ev(Event::ConfirmResolved {
            confirm_id: id.into(),
            allow,
            via: via.into(),
        })
    }
    fn logged(turn: &str, tool: &str, input: serde_json::Value, risk: &str) -> Input {
        ev(Event::ActionLogged {
            entry: ActionEntry {
                input_rewritten: None,
                ts_ms: 0,
                turn_id: Some(turn.into()),
                kind: "permission".into(),
                tool: tool.into(),
                input,
                decision: "allow".into(),
                reason: String::new(),
                risk: Some(risk.into()),
                snapshots: if risk == "change" {
                    vec!["root#41".into(), "home#7".into()]
                } else {
                    vec![]
                },
            },
        })
    }

    fn status_with(persona: Option<protocol::ActivePersona>) -> Input {
        ev(Event::Status {
            core_version: "0".into(),
            conversation_id: "c".into(),
            thinker_connected: true,
            thinker_name: None,
            clients: Vec::new(),
            turns: 0,
            running_turn: None,
            uptime_s: 0,
            open_confirms: Vec::new(),
            persona,
            lane_runs: Vec::new(),
            cockpit: None,
            runway: None,
        })
    }

    fn notice(text: &str) -> Input {
        ev(Event::Notice {
            notice_id: "n1".into(),
            text: text.into(),
            priority: protocol::NoticePriority::Normal,
            request_id: None,
            kind: None,
        })
    }

    fn limit_notice(text: &str) -> Input {
        ev(Event::Notice {
            notice_id: "n2".into(),
            text: text.into(),
            priority: protocol::NoticePriority::Low,
            request_id: None,
            kind: Some("limit".into()),
        })
    }

    #[test]
    fn a_limit_is_shown_on_its_own_line_not_as_an_answer() {
        // on an empty strip: only the limit, calm figure, gone after the notice time
        let mut d = Display::new();
        let text = "Grenze erreicht: Die Arbeit an „Vier“ musste 90 Sekunden warten.";
        assert!(d.handle(&limit_notice(text), 0));
        let v = d.view();
        assert!(v.visible);
        assert_eq!(v.limit, text);
        assert!(v.answer.is_empty() && v.status.is_empty());
        assert_eq!(v.figure, Figure::Done);
        assert!(!d.tick(NOTICE_MS - 1));
        assert!(d.tick(NOTICE_MS));
        assert!(!d.view().visible);

        // during a turn: the answer stays, the turn goes on, the strip is not hidden early
        let mut d = Display::new();
        voice_turn(&mut d);
        let before = d.view().clone();
        d.handle(&limit_notice(text), 3_000);
        let v = d.view();
        assert_eq!(v.limit, text);
        assert_eq!(v.answer, before.answer);
        assert_eq!(v.question, before.question);
        assert_eq!(v.figure, before.figure);
        assert_eq!(
            d.deadline(),
            Some(3_100 + STALE_AFTER_MS),
            "the turn decides"
        );
        d.handle(&done("t1", "Es ist kurz nach acht."), 3_200);
        assert_eq!(d.view().answer, "Es ist kurz nach acht.");
        assert_eq!(d.view().limit, text, "the limit stays with the answer");
        // a normal notice is an answer of its own and replaces the strip, limit included
        d.handle(
            &notice("Übrigens: Der Wertstoffhof hat samstags offen."),
            4_000,
        );
        assert!(d.view().limit.is_empty());
        assert_eq!(
            d.view().answer,
            "Übrigens: Der Wertstoffhof hat samstags offen."
        );
    }

    #[test]
    fn face_follows_the_active_persona() {
        let mut d = Display::new();
        assert_eq!(d.view().face, Face::Archy);
        let greta = protocol::ActivePersona {
            id: "greta".into(),
            name: "Greta".into(),
            color: Some("#4a6fa5".into()),
            figure: None,
        };
        // changes the view even while hidden, so the next showing has the right face
        assert!(d.handle(&status_with(Some(greta)), 0));
        let face = Face::Initial {
            letter: 'G',
            color: "#4a6fa5".into(),
        };
        assert_eq!(d.view().face, face);
        voice_turn(&mut d);
        assert_eq!(d.view().face, face);
        d.handle(&done("t1", "Es ist kurz nach acht."), 3_200);
        d.handle(&audio(AudioPhase::Idle, None), 4_000);
        assert!(d.tick(4_000 + HIDE_AFTER_MS));
        assert!(!d.view().visible);
        assert_eq!(d.view().face, face, "kept after hiding");
        let archy = protocol::ActivePersona {
            id: "archy".into(),
            name: "Agent Archy".into(),
            color: Some("#7c5cff".into()),
            figure: None,
        };
        d.handle(&status_with(Some(archy)), 20_000);
        assert_eq!(d.view().face, Face::Archy);
        // an old core without personas: Archy
        d.handle(&status_with(None), 21_000);
        assert_eq!(d.view().face, Face::Archy);
    }

    #[test]
    fn notice_is_shown_for_12_seconds() {
        let mut d = Display::new();
        assert!(d.handle(&notice("Denk an deine Tabletten."), 1_000));
        let v = d.view();
        assert!(v.visible);
        assert_eq!(v.answer, "Denk an deine Tabletten.");
        assert!(v.question.is_empty() && v.status.is_empty());
        assert_eq!(v.figure, Figure::Done);
        assert_eq!(d.deadline(), Some(1_000 + NOTICE_MS));
        // spoken: stays while speaking, then still its 12 s
        d.handle(&audio(AudioPhase::Speaking, None), 1_200);
        assert!(d.view().visible);
        d.handle(&audio(AudioPhase::Idle, None), 3_000);
        assert_eq!(d.deadline(), Some(1_000 + NOTICE_MS));
        assert!(!d.tick(1_000 + NOTICE_MS - 1));
        assert!(d.tick(1_000 + NOTICE_MS));
        assert!(!d.view().visible);
        // a long speech: 6 s after its end
        d.handle(
            &notice("Übrigens: heute Nacht habe ich aufgeräumt."),
            50_000,
        );
        d.handle(&audio(AudioPhase::Speaking, None), 50_100);
        d.handle(&audio(AudioPhase::Idle, None), 60_000);
        assert_eq!(d.deadline(), Some(60_000 + HIDE_AFTER_MS));
        // the talk key takes over
        d.handle(&notice("Noch was."), 70_000);
        d.handle(&listen(true), 70_500);
        assert_eq!(d.view().status, TEXT_LISTENING);
        assert!(d.view().answer.is_empty());
        // an empty notice shows nothing
        let mut e = Display::new();
        assert!(!e.handle(&notice("  "), 0));
    }

    #[test]
    fn open_confirm_from_status_after_connecting() {
        let status = |confirms: Vec<protocol::OpenConfirm>| {
            ev(Event::Status {
                core_version: "0".into(),
                conversation_id: "c".into(),
                thinker_connected: true,
                thinker_name: None,
                clients: Vec::new(),
                turns: 0,
                running_turn: None,
                uptime_s: 0,
                open_confirms: confirms,
                persona: None,
                lane_runs: Vec::new(),
                cockpit: None,
                runway: None,
            })
        };
        let mut d = Display::new();
        assert!(!d.handle(&status(Vec::new()), 0));
        assert!(d.view().confirm.is_none());
        let open = vec![protocol::OpenConfirm {
            confirm_id: "c9".into(),
            turn_id: Some("t".into()),
            question: "Darf ich Daten an example.com senden?".into(),
        }];
        assert!(d.handle(&status(open.clone()), 5));
        let c = d.view().confirm.as_ref().unwrap();
        assert_eq!(c.confirm_id, "c9");
        assert_eq!(c.question, "Darf ich Daten an example.com senden?");
        assert!(d.view().visible);
        assert_eq!(
            d.answer(true),
            Some(Event::ConfirmAnswer {
                confirm_id: "c9".into(),
                allow: true
            })
        );
        // a later status does not replace a question already shown
        let mut d = Display::new();
        d.handle(&confirm_req("c1", None), 0);
        d.handle(&status(open), 5);
        assert_eq!(d.view().confirm.as_ref().unwrap().confirm_id, "c1");
    }

    #[test]
    fn confirm_of_text_turn_is_shown_alone() {
        let mut d = Display::new();
        d.handle(&understood("x", "getippt", Source::Text), 0);
        d.handle(
            &logged(
                "x",
                "Bash",
                serde_json::json!({"command": "git status"}),
                "read",
            ),
            5,
        );
        assert!(!d.view().visible);
        assert!(d.handle(&confirm_req("c1", Some("x")), 10));
        let v = d.view();
        assert!(v.visible);
        assert_eq!(v.question, "");
        assert_eq!(v.answer, "");
        let c = v.confirm.as_ref().unwrap();
        assert_eq!(c.question, "Darf ich nach GitHub pushen?");
        assert_eq!(c.detail, "git push origin main");
        assert_eq!(c.answered, None);
        assert_eq!(v.action_count, 1);
        // stays until resolved: the deadline is the confirmation's limit
        assert_eq!(d.deadline(), Some(10 + 60_000 + CONFIRM_GRACE_MS));
        assert!(!d.tick(30_000));

        // the click
        assert_eq!(
            d.answer(true),
            Some(Event::ConfirmAnswer {
                confirm_id: "c1".into(),
                allow: true
            })
        );
        assert_eq!(d.view().confirm.as_ref().unwrap().answered, Some(true));
        assert_eq!(d.answer(false), None, "only one answer");

        // a foreign resolution changes nothing
        assert!(!d.handle(&resolved("other", true, "cli"), 31_000));
        assert!(d.handle(&resolved("c1", true, "click"), 31_000));
        let v = d.view();
        assert!(v.confirm.is_none());
        assert_eq!(v.status, TEXT_ALLOWED);
        assert_eq!(d.deadline(), Some(31_000 + RESULT_AFTER_MS));
        assert!(d.tick(31_000 + RESULT_AFTER_MS));
        assert!(!d.view().visible);
    }

    #[test]
    fn confirm_timeout_text() {
        let mut d = Display::new();
        d.handle(&confirm_req("c1", None), 0);
        d.handle(&resolved("c1", false, "timeout"), 60_000);
        assert_eq!(d.view().status, TEXT_NO_ANSWER);
        let mut d = Display::new();
        d.handle(&confirm_req("c1", None), 0);
        d.handle(&resolved("c1", false, "cli"), 1_000);
        assert_eq!(d.view().status, TEXT_DENIED);
    }

    #[test]
    fn confirm_during_voice_turn_keeps_the_turn() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&confirm_req("c1", Some("t1")), 3_200);
        let v = d.view();
        assert_eq!(v.question, "Wie spät ist es?");
        assert!(v.confirm.is_some());
        // done while the question is open (cannot really happen, but must not hide it)
        d.handle(&done("t1", "x"), 3_300);
        d.handle(&audio(AudioPhase::Idle, None), 3_400);
        assert!(!d.tick(3_400 + HIDE_AFTER_MS));
        assert!(d.view().confirm.is_some());
        // resolved: the question goes, the turn stays and hides as usual
        d.handle(&resolved("c1", false, "voice"), 5_000);
        assert!(d.view().confirm.is_none());
        assert_eq!(d.view().status, "", "no extra result line during a turn");
        assert_eq!(d.view().answer, "Es ist kurz nach acht.");
        assert_eq!(d.deadline(), Some(3_400 + HIDE_AFTER_MS));
        assert!(d.tick(3_400 + HIDE_AFTER_MS));
        assert!(!d.view().visible);
    }

    #[test]
    fn talk_start_keeps_open_question() {
        // a spoken answer to the question starts with the talk key
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&confirm_req("c1", Some("t1")), 3_200);
        d.handle(&listen(true), 4_000);
        assert_eq!(d.view().status, TEXT_LISTENING);
        assert!(d.view().confirm.is_some());
        d.handle(&audio(AudioPhase::Transcribing, None), 5_000);
        // transcribing starts a fresh view, but the question stays
        d.handle(&understood("t2", "Ja", Source::Voice), 5_500);
        assert!(d.view().confirm.is_some());
    }

    #[test]
    fn confirm_without_resolution_goes_away() {
        let mut d = Display::new();
        d.handle(&confirm_req("c1", None), 0);
        let limit = 60_000 + CONFIRM_GRACE_MS;
        assert!(!d.tick(limit - 1));
        assert!(d.tick(limit));
        assert!(!d.view().visible);
        assert_eq!(d.deadline(), None);
        // disconnect drops it too
        d.handle(&confirm_req("c2", None), 70_000);
        d.handle(&Input::Disconnected, 71_000);
        assert!(d.view().confirm.is_none());
        assert_eq!(d.view().status, TEXT_DISCONNECTED);
    }

    #[test]
    fn details_list_actions_of_the_turn() {
        let mut d = Display::new();
        // not visible: a click on nothing does nothing
        assert!(!d.toggle_details(0));
        voice_turn(&mut d);
        d.handle(
            &logged("t1", "Bash", serde_json::json!({"command": "date"}), "read"),
            3_150,
        );
        d.handle(
            &logged(
                "other",
                "Bash",
                serde_json::json!({"command": "rm x"}),
                "change",
            ),
            3_160,
        );
        d.handle(
            &logged(
                "t1",
                "Write",
                serde_json::json!({"file_path": "/home/emma/notiz.txt", "content": "x"}),
                "change",
            ),
            3_170,
        );
        assert_eq!(d.view().action_count, 2);
        assert!(d.view().details.is_empty(), "closed");
        d.handle(&done("t1", "fertig"), 3_200);
        assert_eq!(d.deadline(), Some(3_200 + STALE_AFTER_MS), "still speaking");
        d.handle(&audio(AudioPhase::Idle, None), 3_300);
        assert!(d.toggle_details(3_400));
        let v = d.view();
        assert!(v.details_open);
        assert_eq!(
            v.details,
            vec![
                "Bash: date · liest nur".to_string(),
                "Write: /home/emma/notiz.txt · ändert · Snapshots root#41 home#7".to_string(),
            ]
        );
        // stays to be read
        assert_eq!(d.deadline(), Some(3_400 + DETAILS_KEEP_MS));
        // a new entry shows up while open
        d.handle(
            &logged("t1", "mcp__archentic__now", serde_json::json!({}), "read"),
            3_500,
        );
        assert_eq!(d.view().details.len(), 3);
        assert_eq!(d.view().details[2], "now · liest nur");
        assert!(d.toggle_details(3_600));
        assert!(d.view().details.is_empty());
        assert!(!d.view().details_open);
    }

    #[test]
    fn details_of_confirm_turn_and_empty_turn() {
        let mut d = Display::new();
        d.handle(&understood("t1", "Hallo", Source::Voice), 0);
        d.toggle_details(10);
        assert_eq!(d.view().details, vec![TEXT_NO_ACTIONS.to_string()]);
        // a typed turn asks while the voice turn is on screen: its actions are listed
        d.handle(
            &logged(
                "x",
                "Bash",
                serde_json::json!({"command": "git push"}),
                "outside",
            ),
            20,
        );
        d.handle(&confirm_req("c1", Some("x")), 30);
        assert_eq!(
            d.view().details,
            vec!["Bash: git push · verlässt den Rechner".to_string()]
        );
    }

    #[test]
    fn action_lines() {
        let entry = ActionEntry {
            input_rewritten: None,
            ts_ms: 0,
            turn_id: None,
            kind: "permission".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": format!("echo {}", "a".repeat(200))}),
            decision: "deny".into(),
            reason: "x".into(),
            risk: Some("never".into()),
            snapshots: vec![],
        };
        let line = action_line(&entry);
        assert!(line.starts_with("Bash: echo aaa"), "{line}");
        assert!(line.ends_with("… · verboten · abgelehnt"), "{line}");
        let old = ActionEntry {
            input_rewritten: None,
            risk: None,
            decision: "info".into(),
            input: serde_json::json!({"a": 1}),
            ..entry
        };
        assert_eq!(action_line(&old), "Bash: {\"a\":1}");
        assert_eq!(shorten("a\n  b", 10), "a b");
    }

    #[test]
    fn actions_memory_is_bounded() {
        let mut d = Display::new();
        for t in 0..20 {
            for i in 0..50 {
                d.handle(
                    &logged(
                        &format!("t{t}"),
                        "Bash",
                        serde_json::json!({"command": format!("c{i}")}),
                        "read",
                    ),
                    0,
                );
            }
        }
        assert_eq!(d.actions.len(), ACTION_TURNS);
        assert!(d.actions.iter().all(|(_, l)| l.len() == ACTIONS_PER_TURN));
        assert_eq!(
            d.actions.back().unwrap().1.last().unwrap(),
            "Bash: c49 · liest nur"
        );
    }

    #[test]
    fn unrelated_events_change_nothing() {
        let mut d = Display::new();
        assert!(!d.handle(
            &ev(Event::Welcome {
                core_version: "0".into(),
                client_id: "c".into(),
                conversation_id: "k".into()
            }),
            0
        ));
        assert!(!d.handle(
            &ev(Event::Speak {
                turn_id: "t".into(),
                seq: 0,
                text: "x".into(),
                play: true
            }),
            0
        ));
        assert!(!d.view().visible);
    }

    #[test]
    fn figure_follows_the_turn() {
        let mut d = Display::new();
        d.handle(&listen(true), 0);
        assert_eq!(d.view().figure, Figure::Listening);
        d.handle(&listen(false), 1_000);
        d.handle(&audio(AudioPhase::Transcribing, None), 1_010);
        assert_eq!(d.view().figure, Figure::Listening, "still taking it in");
        d.handle(&understood("t1", "Wie spät ist es?", Source::Voice), 1_300);
        assert_eq!(d.view().figure, Figure::Thinking);
        d.handle(&working("t1", "Schaut nach …"), 1_400);
        assert_eq!(d.view().figure, Figure::Thinking);
        d.handle(&say("t1", "Es ist acht."), 1_500);
        assert_eq!(d.view().figure, Figure::Thinking, "answer still coming");
        d.handle(&done("t1", "Es ist acht."), 1_600);
        assert_eq!(d.view().figure, Figure::Done);
        assert!(d.tick(1_600 + HIDE_AFTER_MS));
        assert_eq!(d.view().figure, Figure::default());
    }

    #[test]
    fn figure_on_errors() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&error(Some("t1"), "Der Denker antwortet nicht."), 4_000);
        assert_eq!(d.view().figure, Figure::Cannot);

        let mut d = Display::new();
        d.handle(&listen(true), 0);
        d.handle(&audio(AudioPhase::Idle, Some("Nichts verstanden")), 900);
        assert_eq!(d.view().figure, Figure::Cannot);

        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&Input::Disconnected, 4_000);
        assert_eq!(d.view().figure, Figure::Cannot);
    }

    #[test]
    fn figure_while_asking() {
        let mut d = Display::new();
        voice_turn(&mut d);
        d.handle(&confirm_req("c1", Some("t1")), 3_500);
        assert_eq!(d.view().figure, Figure::Guardian);
        d.answer(true);
        assert_eq!(d.view().figure, Figure::Thinking, "answered, back to work");
        d.handle(&resolved("c1", true, "click"), 3_700);
        assert_eq!(d.view().figure, Figure::Thinking);

        // a typed turn asks: only the question, then the result
        let mut d = Display::new();
        d.handle(&confirm_req("c2", None), 0);
        assert_eq!(d.view().figure, Figure::Guardian);
        d.handle(&resolved("c2", true, "click"), 500);
        assert_eq!(d.view().figure, Figure::Done);
        let mut d = Display::new();
        d.handle(&confirm_req("c3", None), 0);
        d.handle(&resolved("c3", false, "timeout"), 500);
        assert_eq!(d.view().figure, Figure::Guardian);
    }

    #[test]
    fn stage_input_leaves_the_strip_alone() {
        let mut d = Display::new();
        let stage = Input::Event(Event::Stage {
            cards: vec![],
            seq: 1,
        });
        assert!(!d.handle(&stage, 0));
        assert!(!d.view().visible);
    }
}
