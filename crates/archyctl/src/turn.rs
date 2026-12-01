//! One turn: send `ask`, recognise our turn by `client_ref`, collect `say`/`working`/`done`.

use std::time::{Duration, Instant};

use protocol::{Envelope, Event, Source, Timings};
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
    /// Set when the person pressed Ctrl-C twice: stop everything.
    pub aborted: bool,
    /// Set when the person pressed Ctrl-C (at least once) during this turn.
    pub interrupted: bool,
    /// Set when the turn ran into `TurnOptions::timeout` (not a cancel by the person).
    pub timed_out: bool,
}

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
}

/// Options for [`run_turn`].
pub struct TurnOptions {
    pub source: Source,
    /// Give up (and send `cancel`) after this long.
    pub timeout: Option<Duration>,
    /// After `cancel`, how long to wait for the final `done`.
    pub cancel_grace: Duration,
}

impl Default for TurnOptions {
    fn default() -> Self {
        Self {
            source: Source::Text,
            timeout: None,
            cancel_grace: Duration::from_secs(10),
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

    if let Err(e) = conn.send(Event::Ask {
        text: text.to_string(),
        source: opts.source,
        client_ref: Some(client_ref.clone()),
    }) {
        out.errors.push(e.to_string());
        return out;
    }

    let far_future = Duration::from_secs(60 * 60 * 24 * 365);
    let mut deadline = tokio::time::Instant::now() + opts.timeout.unwrap_or(far_future);
    let mut cancel_sent = false;
    let mut timed_out = false;

    loop {
        tokio::select! {
            msg = conn.recv() => {
                let Some(env) = msg else {
                    out.errors.push("connection to the core closed before the turn was done".into());
                    break;
                };
                let ours = belongs_to_us(&env.event, out.turn_id.as_deref(), &client_ref);
                on(Progress::Raw { env: &env, ours });
                if !ours {
                    continue;
                }
                match &env.event {
                    Event::Understood { turn_id, .. } => out.turn_id = Some(turn_id.clone()),
                    Event::Say { text, .. } => {
                        if out.local_first_text_ms.is_none() {
                            out.local_first_text_ms = Some(elapsed_ms(started));
                        }
                        said.push_str(text);
                        on(Progress::Say(text));
                    }
                    Event::Working { what, .. } => on(Progress::Working(what)),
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
                        break;
                    }
                    _ => {}
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                if cancel_sent {
                    out.errors.push("no final answer from the core after cancel".into());
                    break;
                }
                timed_out = true;
                out.errors.push(format!(
                    "timeout: no final answer after {:.0} s",
                    opts.timeout.unwrap_or_default().as_secs_f64()
                ));
                let _ = conn.send(Event::Cancel { turn_id: out.turn_id.clone() });
                cancel_sent = true;
                deadline = tokio::time::Instant::now() + opts.cancel_grace;
            }
            _ = tokio::signal::ctrl_c() => {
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
    out.local_total_ms = elapsed_ms(started);
    out
}

/// Is this event part of our turn? Before `understood` arrives only an `understood` carrying our
/// `client_ref` (or an `error` without `turn_id`) counts.
fn belongs_to_us(event: &Event, turn_id: Option<&str>, client_ref: &str) -> bool {
    match (event, turn_id) {
        (
            Event::Understood {
                client_ref: Some(r),
                ..
            },
            None,
        ) => r == client_ref,
        (Event::Error { turn_id: None, .. }, None) => true,
        (_, None) => false,
        (Event::Say { turn_id: t, .. }, Some(id))
        | (Event::Working { turn_id: t, .. }, Some(id))
        | (Event::Done { turn_id: t, .. }, Some(id)) => t == id,
        (
            Event::Error {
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
    fn recognises_own_turn() {
        let understood = |r: Option<&str>| Event::Understood {
            turn_id: "t1".into(),
            text: "x".into(),
            source: Source::Text,
            client_ref: r.map(String::from),
        };
        assert!(belongs_to_us(&understood(Some("me")), None, "me"));
        assert!(!belongs_to_us(&understood(Some("other")), None, "me"));
        assert!(!belongs_to_us(&understood(None), None, "me"));
        let say = |t: &str| Event::Say {
            turn_id: t.into(),
            text: "a".into(),
        };
        assert!(!belongs_to_us(&say("t1"), None, "me"));
        assert!(belongs_to_us(&say("t1"), Some("t1"), "me"));
        assert!(!belongs_to_us(&say("t2"), Some("t1"), "me"));
        assert!(belongs_to_us(
            &Event::Error {
                turn_id: None,
                message: "m".into()
            },
            None,
            "me"
        ));
        assert!(!belongs_to_us(
            &Event::Error {
                turn_id: None,
                message: "m".into()
            },
            Some("t1"),
            "me"
        ));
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
