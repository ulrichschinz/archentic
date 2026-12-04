//! One turn: send `ask` (or `listen_file` for a spoken test), recognise our turn by `client_ref`,
//! collect `say`/`working`/`done` and, for spoken turns, `timed`. Confirmations of our turn
//! (`confirm_request`) are recorded and, depending on [`ConfirmPolicy`], answered.

use std::time::{Duration, Instant};

use protocol::{AudioPhase, Envelope, Event, Source, Timings, VoiceTimings};
use serde::Serialize;

use crate::conn::Conn;

/// What happened during one turn, as seen by archyctl.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TurnOutcome {
    pub turn_id: Option<String>,
    /// The complete answer (`done.text`, or the concatenated `say` pieces if `done` is missing).
    pub answer: String,
    /// Timings reported by the core in `done`.
    pub timings: Option<Timings>,
    pub cost_usd: Option<f64>,
    pub cancelled: bool,
    /// `true` once `done` for our turn arrived.
    pub finished: bool,
    /// Error messages that belong to our turn (or arrived before the turn was opened).
    pub errors: Vec<String>,
    /// Measured locally: `ask` sent → first `say`.
    pub local_first_text_ms: Option<u64>,
    /// Measured locally: `ask` sent → `done` (or giving up).
    pub local_total_ms: u64,
    /// Measured locally: `ask` sent → the first `working` (the thinker reported a tool call,
    /// before the tool runs), and its plain words (tempo part B).
    pub local_first_tool_ms: Option<u64>,
    pub first_tool: Option<String>,
    /// The first tool came before any text of the answer.
    pub tool_before_text: bool,
    /// Set when the person pressed Ctrl-C twice: stop everything.
    pub aborted: bool,
    /// Set when the person pressed Ctrl-C (at least once) during this turn.
    pub interrupted: bool,
    /// Set when the turn ran into `TurnOptions::timeout` (not a cancel by the person).
    pub timed_out: bool,
    /// The text the core understood (`understood.text`); for spoken turns what STT heard.
    pub understood: Option<String>,
    /// Voice timings of a spoken turn (`timed`).
    pub voice: Option<VoiceTimings>,
    /// Confirmations the core asked for during our turn, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirms: Vec<ConfirmSeen>,
}

/// One `confirm_request` of our turn and what became of it.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ConfirmSeen {
    pub confirm_id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What archyctl answered (`None`: it did not answer).
    pub answered: Option<bool>,
    /// The decision from `confirm_resolved`, if it arrived.
    pub allowed: Option<bool>,
    /// `click`, `voice`, `cli`, `timeout`, `cancelled` (from `confirm_resolved`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

/// How [`run_turn`] answers a `confirm_request` of its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfirmPolicy {
    /// Do not answer (someone else may: the shell, `archyctl confirm`, the voice; else the
    /// core decides no after its timeout).
    #[default]
    Leave,
    /// Answer at once with this decision (automatic checks).
    Answer(bool),
    /// Ask on the terminal (`j`/`n` on stdin) and send the answer.
    Ask,
}

/// Reads a yes/no answer typed in the terminal: `j`, `ja`, `y`, `yes` → yes; `n`, `nein`,
/// `no` → no; anything else → `None` (ask again).
pub fn parse_yes_no(line: &str) -> Option<bool> {
    match line.trim().to_lowercase().as_str() {
        "j" | "ja" | "y" | "yes" => Some(true),
        "n" | "nein" | "no" => Some(false),
        _ => None,
    }
}

/// The prompt shown on the terminal while a confirmation waits for `j`/`n`.
pub const CONFIRM_PROMPT: &str = "Ja oder nein? [j/n] ";

impl TurnOutcome {
    /// Exit status for `archyctl ask`: a timeout is an error (1), not an interruption (130),
    /// even when the core confirms the cancel that the timeout sent.
    pub fn exit_code(&self) -> u8 {
        if self.timed_out && !self.interrupted {
            1
        } else if self.aborted || self.interrupted || self.cancelled {
            130
        } else if !self.errors.is_empty() || !self.finished {
            1
        } else {
            0
        }
    }
}

impl TurnOutcome {
    /// First text latency: the core's number if present, else our own measurement.
    pub fn first_text_ms(&self) -> Option<u64> {
        self.timings
            .as_ref()
            .and_then(|t| t.first_text_ms)
            .or(self.local_first_text_ms)
    }

    /// Total latency: the core's number if `done` arrived, else our own measurement.
    pub fn total_ms(&self) -> u64 {
        self.timings
            .as_ref()
            .map(|t| t.total_ms)
            .unwrap_or(self.local_total_ms)
    }

    /// `[first word after X.XX s · total Y.YY s · Z $]`
    pub fn summary_line(&self) -> String {
        format!(
            "[first word after {} · total {} · {}]",
            fmt_secs(self.first_text_ms()),
            fmt_secs(Some(self.total_ms())),
            fmt_cost(self.cost_usd)
        )
    }
}

pub fn fmt_secs(ms: Option<u64>) -> String {
    match ms {
        Some(ms) => format!("{:.2} s", ms as f64 / 1000.0),
        None => "– s".to_string(),
    }
}

pub fn fmt_cost(cost: Option<f64>) -> String {
    match cost {
        Some(c) => format!("{c:.4} $"),
        None => "? $".to_string(),
    }
}

/// How the turn reports progress to the caller.
pub enum Progress<'a> {
    /// Every envelope received while the turn runs; `ours` tells whether it belongs to our turn.
    Raw { env: &'a Envelope, ours: bool },
    /// A piece of our answer.
    Say(&'a str),
    /// Our turn is doing something that takes a moment.
    Working(&'a str),
    /// The core asks the person a yes/no question for our turn (`confirm_request`).
    Confirm(&'a ConfirmSeen),
    /// A confirmation of our turn is settled (`confirm_resolved`).
    ConfirmResolved(&'a ConfirmSeen),
}

/// A WAV file handed to `audio` instead of typed text (`listen_file`).
#[derive(Debug, Clone)]
pub struct AudioInput {
    /// Absolute path, readable by the `audio` service.
    pub path: String,
    /// Play the answer aloud.
    pub play: bool,
}

/// Options for [`run_turn`].
pub struct TurnOptions {
    pub source: Source,
    /// Give up (and send `cancel`) after this long.
    pub timeout: Option<Duration>,
    /// After `cancel`, how long to wait for the final `done`.
    pub cancel_grace: Duration,
    /// Speak instead of type: send `listen_file` and let `audio` ask.
    pub audio: Option<AudioInput>,
    /// Spoken turns: after `done`, how long to wait for `timed` (the core sends it at the
    /// latest 30 s after `done`).
    pub timed_grace: Duration,
    /// What to do with `confirm_request` of our turn.
    pub confirm: ConfirmPolicy,
    /// Send nothing: adopt the next turn the core opens by itself whose `understood` text starts
    /// with this (e.g. `Ich nehme Nummer 2` after a click on the stage, `stage_choose`). The
    /// caller triggers that turn; events that arrive meanwhile wait in the connection.
    pub adopt: Option<String>,
}

impl Default for TurnOptions {
    fn default() -> Self {
        Self {
            source: Source::Text,
            timeout: None,
            cancel_grace: Duration::from_secs(10),
            audio: None,
            timed_grace: Duration::from_secs(35),
            confirm: ConfirmPolicy::Leave,
            adopt: None,
        }
    }
}

/// Run one turn to the end. Ctrl-C once sends `cancel`, twice gives up immediately.
pub async fn run_turn(
    conn: &mut Conn,
    text: &str,
    opts: &TurnOptions,
    mut on: impl FnMut(Progress<'_>),
) -> TurnOutcome {
    let client_ref = format!("archyctl-{}", uuid::Uuid::new_v4());
    let mut out = TurnOutcome::default();
    let mut said = String::new();
    let started = Instant::now();
    let elapsed_ms = |s: Instant| s.elapsed().as_millis() as u64;

    let first = match &opts.audio {
        Some(a) => Event::ListenFile {
            path: a.path.clone(),
            play: a.play,
            client_ref: Some(client_ref.clone()),
        },
        None => Event::Ask {
            text: text.to_string(),
            source: opts.source,
            client_ref: Some(client_ref.clone()),
            voice: None,
        },
    };
    let spoken = opts.audio.is_some();
    let adopt = opts.adopt.as_deref();
    // Someone else asks (audio for a spoken turn, the core itself for an adopted one): an
    // `error` without turn id is not an answer to us, and there is nothing to cancel yet.
    let not_our_ask = spoken || adopt.is_some();
    if adopt.is_none()
        && let Err(e) = conn.send(first)
    {
        out.errors.push(e.to_string());
        return out;
    }

    let far_future = Duration::from_secs(60 * 60 * 24 * 365);
    let mut deadline = tokio::time::Instant::now() + opts.timeout.unwrap_or(far_future);
    let mut cancel_sent = false;
    let mut timed_out = false;
    // Spoken turn: `done` arrived, now only waiting for `timed`.
    let mut waiting_for_timed = false;
    // ConfirmPolicy::Ask: lines typed in the terminal, and the confirmations waiting for one.
    let mut stdin_lines: Option<tokio::sync::mpsc::UnboundedReceiver<String>> = None;
    let mut waiting_answer: std::collections::VecDeque<String> = Default::default();

    loop {
        tokio::select! {
            msg = conn.recv() => {
                let Some(env) = msg else {
                    out.errors.push("connection to the core closed before the turn was done".into());
                    break;
                };
                let ours = belongs_to_us(&env.event, out.turn_id.as_deref(), &client_ref, not_our_ask)
                    || (out.turn_id.is_none() && adopt.is_some_and(|p| adopts(&env.event, p)))
                    || matches!(&env.event, Event::ConfirmResolved { confirm_id, .. }
                        if out.confirms.iter().any(|c| &c.confirm_id == confirm_id));
                on(Progress::Raw { env: &env, ours });
                if !ours {
                    continue;
                }
                match &env.event {
                    Event::ConfirmRequest { confirm_id, question, detail, .. } => {
                        let mut seen = ConfirmSeen {
                            confirm_id: confirm_id.clone(),
                            question: question.clone(),
                            detail: detail.clone(),
                            ..Default::default()
                        };
                        on(Progress::Confirm(&seen));
                        match opts.confirm {
                            ConfirmPolicy::Leave => {}
                            ConfirmPolicy::Answer(allow) => {
                                let _ = conn.send(Event::ConfirmAnswer {
                                    confirm_id: confirm_id.clone(),
                                    allow,
                                });
                                seen.answered = Some(allow);
                            }
                            ConfirmPolicy::Ask => {
                                if stdin_lines.is_none() {
                                    stdin_lines = Some(spawn_stdin_lines());
                                }
                                if waiting_answer.is_empty() {
                                    prompt();
                                }
                                waiting_answer.push_back(confirm_id.clone());
                            }
                        }
                        out.confirms.push(seen);
                    }
                    Event::ConfirmResolved { confirm_id, allow, via } => {
                        let was_first = waiting_answer.front() == Some(confirm_id);
                        waiting_answer.retain(|c| c != confirm_id);
                        if let Some(seen) =
                            out.confirms.iter_mut().find(|c| &c.confirm_id == confirm_id)
                        {
                            seen.allowed = Some(*allow);
                            seen.via = Some(via.clone());
                            if was_first {
                                // the prompt line is left open; settled elsewhere
                                eprintln!();
                            }
                            on(Progress::ConfirmResolved(seen));
                        }
                        if was_first && !waiting_answer.is_empty() {
                            prompt();
                        }
                    }
                    Event::Understood { turn_id, text, .. } => {
                        out.turn_id = Some(turn_id.clone());
                        out.understood = Some(text.clone());
                    }
                    Event::Timed { timings, .. } => {
                        out.voice = Some(timings.clone());
                        if waiting_for_timed {
                            break;
                        }
                    }
                    Event::AudioState { phase: AudioPhase::Idle, detail, .. }
                        if out.turn_id.is_none() =>
                    {
                        // `audio` gave up on our file before asking (nothing heard, STT down, …).
                        out.errors.push(format!(
                            "audio: {}",
                            detail.as_deref().unwrap_or("no request from the recording")
                        ));
                        break;
                    }
                    Event::Say { text, .. } => {
                        if out.local_first_text_ms.is_none() {
                            out.local_first_text_ms = Some(elapsed_ms(started));
                        }
                        said.push_str(text);
                        on(Progress::Say(text));
                    }
                    Event::Working { what, .. } => {
                        if out.local_first_tool_ms.is_none() {
                            out.local_first_tool_ms = Some(elapsed_ms(started));
                            out.first_tool = Some(what.clone());
                            out.tool_before_text = out.local_first_text_ms.is_none();
                        }
                        on(Progress::Working(what))
                    }
                    Event::Error { message, turn_id } => {
                        out.errors.push(message.clone());
                        if turn_id.is_none() && out.turn_id.is_none() {
                            // The core refused our ask before opening a turn.
                            break;
                        }
                    }
                    Event::Done { text, timings, cost_usd, cancelled, .. } => {
                        out.answer = if text.is_empty() { said.clone() } else { text.clone() };
                        out.timings = Some(timings.clone());
                        out.cost_usd = *cost_usd;
                        out.cancelled = *cancelled;
                        out.finished = true;
                        out.local_total_ms = elapsed_ms(started);
                        if !spoken || out.voice.is_some() || *cancelled {
                            break;
                        }
                        waiting_for_timed = true;
                        deadline = tokio::time::Instant::now() + opts.timed_grace;
                    }
                    _ => {}
                }
            }
            line = next_line(&mut stdin_lines) => {
                let Some(line) = line else {
                    // stdin closed: leave the rest to the core's timeout
                    stdin_lines = None;
                    waiting_answer.clear();
                    continue;
                };
                let Some(confirm_id) = waiting_answer.front().cloned() else {
                    continue;
                };
                match parse_yes_no(&line) {
                    Some(allow) => {
                        waiting_answer.pop_front();
                        let _ = conn.send(Event::ConfirmAnswer { confirm_id: confirm_id.clone(), allow });
                        if let Some(seen) = out.confirms.iter_mut().find(|c| c.confirm_id == confirm_id) {
                            seen.answered = Some(allow);
                        }
                        if !waiting_answer.is_empty() {
                            prompt();
                        }
                    }
                    None => prompt(),
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                if waiting_for_timed {
                    // No `timed` for our turn; the caller reports the missing voice timings.
                    break;
                }
                if cancel_sent {
                    out.errors.push("no final answer from the core after cancel".into());
                    break;
                }
                timed_out = true;
                if not_our_ask && out.turn_id.is_none() {
                    // Nothing to cancel: `audio` never asked (is it running?) or the core opened
                    // no turn. A cancel without turn id would stop someone else's turn.
                    let what = if spoken {
                        "no request from the audio service"
                    } else {
                        "the core opened no turn"
                    };
                    out.errors.push(format!(
                        "timeout: {what} after {:.0} s",
                        opts.timeout.unwrap_or_default().as_secs_f64()
                    ));
                    break;
                }
                out.errors.push(format!(
                    "timeout: no final answer after {:.0} s",
                    opts.timeout.unwrap_or_default().as_secs_f64()
                ));
                let _ = conn.send(Event::Cancel { turn_id: out.turn_id.clone() });
                cancel_sent = true;
                deadline = tokio::time::Instant::now() + opts.cancel_grace;
            }
            _ = tokio::signal::ctrl_c() => {
                if waiting_for_timed || (not_our_ask && out.turn_id.is_none()) {
                    out.interrupted = true;
                    break;
                }
                if cancel_sent {
                    out.aborted = true;
                    break;
                }
                out.interrupted = true;
                eprintln!("\narchyctl: cancelling (Ctrl-C again to quit)");
                let _ = conn.send(Event::Cancel { turn_id: out.turn_id.clone() });
                cancel_sent = true;
                deadline = tokio::time::Instant::now() + opts.cancel_grace;
            }
        }
    }

    if !out.finished {
        out.answer = said;
        out.cancelled = cancel_sent && !timed_out || out.aborted;
    }
    out.timed_out = timed_out;
    if !out.finished {
        out.local_total_ms = elapsed_ms(started);
    }
    out
}

fn prompt() {
    use std::io::Write;
    let mut err = std::io::stderr();
    let _ = write!(err, "{CONFIRM_PROMPT}");
    let _ = err.flush();
}

/// Lines from stdin, read in a thread of their own (blocking reads).
fn spawn_stdin_lines() -> tokio::sync::mpsc::UnboundedReceiver<String> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut line = String::new();
        loop {
            line.clear();
            match stdin.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    if tx.send(line.clone()).is_err() {
                        return;
                    }
                }
            }
        }
    });
    rx
}

/// The next typed line, or never when there is no reader.
async fn next_line(
    rx: &mut Option<tokio::sync::mpsc::UnboundedReceiver<String>>,
) -> Option<String> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

/// An adopted turn (`TurnOptions::adopt`): the core's `understood` text starts with `prefix`, and
/// no digit follows (`Nummer 2` is not `Nummer 23`).
fn adopts(event: &Event, prefix: &str) -> bool {
    let Event::Understood { text, .. } = event else {
        return false;
    };
    text.trim_start()
        .strip_prefix(prefix)
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// Is this event part of our turn? Before `understood` arrives only an `understood` carrying our
/// `client_ref` (or an `error` without `turn_id`) counts.
///
/// For a spoken turn (`spoken`) the `ask` comes from `audio`, so an `error` without `turn_id` is
/// not an answer to us (the core answers `audio`); instead `audio_state` with our `client_ref`
/// counts.
fn belongs_to_us(event: &Event, turn_id: Option<&str>, client_ref: &str, spoken: bool) -> bool {
    match (event, turn_id) {
        (
            Event::Understood {
                client_ref: Some(r),
                ..
            },
            None,
        ) => r == client_ref,
        (
            Event::AudioState {
                client_ref: Some(r),
                ..
            },
            _,
        ) => r == client_ref,
        (Event::Error { turn_id: None, .. }, None) => !spoken,
        (_, None) => false,
        (Event::Say { turn_id: t, .. }, Some(id))
        | (Event::Working { turn_id: t, .. }, Some(id))
        | (Event::Timed { turn_id: t, .. }, Some(id))
        | (Event::Done { turn_id: t, .. }, Some(id)) => t == id,
        (
            Event::Error {
                turn_id: Some(t), ..
            },
            Some(id),
        ) => t == id,
        (
            Event::ConfirmRequest {
                turn_id: Some(t), ..
            },
            Some(id),
        ) => t == id,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adopts_the_turn_of_a_click() {
        let understood = |text: &str| Event::Understood {
            turn_id: "t".into(),
            text: text.into(),
            source: Source::Text,
            client_ref: None,
        };
        let p = "Ich nehme Nummer 2";
        assert!(adopts(&understood("Ich nehme Nummer 2: ICE 512"), p));
        assert!(adopts(&understood("Ich nehme Nummer 2"), p));
        assert!(!adopts(&understood("Ich nehme Nummer 23: x"), p));
        assert!(!adopts(&understood("Ich nehme Nummer 1: ICE 510"), p));
        assert!(!adopts(&understood("Wie spät ist es?"), p));
        let say = Event::Say {
            turn_id: "t".into(),
            text: "Ich nehme Nummer 2".into(),
        };
        assert!(!adopts(&say, p));
    }

    #[test]
    fn recognises_own_turn() {
        let understood = |r: Option<&str>| Event::Understood {
            turn_id: "t1".into(),
            text: "x".into(),
            source: Source::Text,
            client_ref: r.map(String::from),
        };
        assert!(belongs_to_us(&understood(Some("me")), None, "me", false));
        assert!(!belongs_to_us(
            &understood(Some("other")),
            None,
            "me",
            false
        ));
        assert!(!belongs_to_us(&understood(None), None, "me", false));
        let say = |t: &str| Event::Say {
            turn_id: t.into(),
            text: "a".into(),
        };
        assert!(!belongs_to_us(&say("t1"), None, "me", false));
        assert!(belongs_to_us(&say("t1"), Some("t1"), "me", false));
        assert!(!belongs_to_us(&say("t2"), Some("t1"), "me", false));
        assert!(belongs_to_us(
            &Event::Error {
                turn_id: None,
                message: "m".into()
            },
            None,
            "me",
            false
        ));
        assert!(!belongs_to_us(
            &Event::Error {
                turn_id: None,
                message: "m".into()
            },
            Some("t1"),
            "me",
            false
        ));
    }

    #[test]
    fn recognises_own_spoken_turn() {
        let err = Event::Error {
            turn_id: None,
            message: "Ich kann gerade nicht hören".into(),
        };
        assert!(!belongs_to_us(&err, None, "me", true));
        let state = |r: &str| Event::AudioState {
            phase: AudioPhase::Idle,
            detail: Some("Nichts verstanden".into()),
            client_ref: Some(r.into()),
        };
        assert!(belongs_to_us(&state("me"), None, "me", true));
        assert!(!belongs_to_us(&state("other"), None, "me", true));
        let timed = |t: &str| Event::Timed {
            turn_id: t.into(),
            timings: VoiceTimings::default(),
        };
        assert!(belongs_to_us(&timed("t1"), Some("t1"), "me", true));
        assert!(!belongs_to_us(&timed("t2"), Some("t1"), "me", true));
        assert!(!belongs_to_us(&timed("t1"), None, "me", true));
    }

    #[test]
    fn confirm_of_own_turn() {
        let req = |t: Option<&str>| Event::ConfirmRequest {
            confirm_id: "c1".into(),
            turn_id: t.map(String::from),
            question: "Darf ich?".into(),
            detail: None,
            timeout_s: 60,
        };
        assert!(belongs_to_us(&req(Some("t1")), Some("t1"), "me", false));
        assert!(!belongs_to_us(&req(Some("t2")), Some("t1"), "me", false));
        assert!(!belongs_to_us(&req(None), Some("t1"), "me", false));
        assert!(!belongs_to_us(&req(Some("t1")), None, "me", false));
    }

    #[test]
    fn yes_no_answers() {
        for y in ["j", "J", " ja\n", "y", "Yes"] {
            assert_eq!(parse_yes_no(y), Some(true), "{y:?}");
        }
        for n in ["n", "Nein", "no\n"] {
            assert_eq!(parse_yes_no(n), Some(false), "{n:?}");
        }
        for x in ["", "vielleicht", "jn"] {
            assert_eq!(parse_yes_no(x), None, "{x:?}");
        }
    }

    #[test]
    fn exit_codes() {
        let done = TurnOutcome {
            finished: true,
            ..Default::default()
        };
        assert_eq!(done.exit_code(), 0);
        // timeout, and the core confirmed the cancel with done{cancelled:true}
        let timeout = TurnOutcome {
            finished: true,
            cancelled: true,
            timed_out: true,
            errors: vec!["timeout".into()],
            ..Default::default()
        };
        assert_eq!(timeout.exit_code(), 1);
        let ctrl_c = TurnOutcome {
            finished: true,
            cancelled: true,
            interrupted: true,
            ..Default::default()
        };
        assert_eq!(ctrl_c.exit_code(), 130);
        let error = TurnOutcome {
            finished: true,
            errors: vec!["x".into()],
            ..Default::default()
        };
        assert_eq!(error.exit_code(), 1);
    }

    #[test]
    fn summary_format() {
        let o = TurnOutcome {
            timings: Some(Timings {
                to_thinker_ms: Some(1),
                first_text_ms: Some(1234),
                total_ms: 5678,
            }),
            cost_usd: Some(0.01234),
            ..Default::default()
        };
        assert_eq!(
            o.summary_line(),
            "[first word after 1.23 s · total 5.68 s · 0.0123 $]"
        );
        let o = TurnOutcome {
            local_total_ms: 900,
            ..Default::default()
        };
        assert_eq!(
            o.summary_line(),
            "[first word after – s · total 0.90 s · ? $]"
        );
    }
}
