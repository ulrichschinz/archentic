//! Human-readable rendering of events (`watch`) and of `status`.

use chrono::{Local, TimeZone};
use protocol::{Envelope, Event, Role, Source};

/// Shorten to `max` characters (on char boundaries), one line.
pub fn short(s: &str, max: usize) -> String {
    let one_line = s.replace(['\n', '\r'], " ⏎ ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        let mut out: String = one_line.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn source(s: Source) -> &'static str {
    match s {
        Source::Text => "text",
        Source::Voice => "voice",
        Source::Check => "check",
    }
}

/// Wire name of an event (`ask`, `say`, …), taken from the serialised form.
pub fn event_type(event: &Event) -> String {
    serde_json::to_value(event)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(String::from))
        .unwrap_or_else(|| "?".into())
}

/// `HH:MM:SS.mmm  type        short content`
pub fn watch_line(env: &Envelope) -> String {
    let time = Local
        .timestamp_millis_opt(env.ts_ms as i64)
        .single()
        .map(|t| t.format("%H:%M:%S%.3f").to_string())
        .unwrap_or_else(|| env.ts_ms.to_string());
    format!(
        "{time}  {:<19} {}",
        event_type(&env.event),
        describe(&env.event)
    )
}

/// Short content of an event, one line.
pub fn describe(event: &Event) -> String {
    match event {
        Event::Hello { role, name } => {
            format!(
                "{name} ({})",
                if *role == Role::Thinker {
                    "thinker"
                } else {
                    "surface"
                }
            )
        }
        Event::StatusRequest {} => String::new(),
        Event::Ask {
            text, source: s, ..
        } => format!("[{}] {}", source(*s), short(text, 100)),
        Event::Cancel { turn_id } => turn_id
            .as_deref()
            .map(short_id)
            .unwrap_or("running turn")
            .into(),
        Event::Welcome {
            core_version,
            client_id,
            ..
        } => {
            format!("core {core_version}, client {}", short_id(client_id))
        }
        Event::Understood {
            turn_id,
            text,
            source: s,
            ..
        } => {
            format!(
                "{} [{}] {}",
                short_id(turn_id),
                source(*s),
                short(text, 100)
            )
        }
        Event::Working { turn_id, what } => format!("{} {}", short_id(turn_id), short(what, 100)),
        Event::Say { turn_id, text } => format!("{} {:?}", short_id(turn_id), text),
        Event::Done {
            turn_id,
            text,
            timings,
            cost_usd,
            cancelled,
            ..
        } => format!(
            "{} first {} total {} {}{} {}",
            short_id(turn_id),
            crate::turn::fmt_secs(timings.first_text_ms),
            crate::turn::fmt_secs(Some(timings.total_ms)),
            crate::turn::fmt_cost(*cost_usd),
            if *cancelled { " CANCELLED" } else { "" },
            short(text, 80)
        ),
        Event::Error { turn_id, message } => format!(
            "{}{}",
            turn_id
                .as_deref()
                .map(|t| format!("{} ", short_id(t)))
                .unwrap_or_default(),
            short(message, 120)
        ),
        Event::Status {
            thinker_connected,
            thinker_name,
            clients,
            turns,
            ..
        } => format!(
            "thinker {} · {} clients · {turns} turns",
            if *thinker_connected {
                thinker_name.as_deref().unwrap_or("yes")
            } else {
                "none"
            },
            clients.len()
        ),
        Event::ActionLogged { entry } => format!(
            "{} {} {} — {}",
            entry.decision,
            entry.kind,
            entry.tool,
            short(&entry.input.to_string(), 80)
        ),
        Event::Think { turn_id, text, .. } => format!("{} {}", short_id(turn_id), short(text, 100)),
        Event::Interrupt { turn_id } => short_id(turn_id).into(),
        Event::PermissionDecision {
            request_id, allow, ..
        } => {
            format!(
                "{} {}",
                short_id(request_id),
                if *allow { "allow" } else { "deny" }
            )
        }
        Event::ThinkDelta { turn_id, text } => format!("{} {:?}", short_id(turn_id), text),
        Event::ThinkTool { turn_id, tool, .. } => format!("{} {tool}", short_id(turn_id)),
        Event::PermissionRequest {
            request_id, tool, ..
        } => format!("{} {tool}", short_id(request_id)),
        Event::ThinkDone {
            turn_id,
            cost_usd,
            cancelled,
            ..
        } => format!(
            "{} {}{}",
            short_id(turn_id),
            crate::turn::fmt_cost(*cost_usd),
            if *cancelled { " CANCELLED" } else { "" }
        ),
        Event::ThinkError { turn_id, message } => {
            format!("{} {}", short_id(turn_id), short(message, 120))
        }
    }
}

/// Multi-line rendering of a `status` event.
pub fn status_text(event: &Event, endpoint: &str) -> Option<String> {
    let Event::Status {
        core_version,
        conversation_id,
        thinker_connected,
        thinker_name,
        clients,
        turns,
        running_turn,
        uptime_s,
    } = event
    else {
        return None;
    };
    let up = format!(
        "{}h {:02}m {:02}s",
        uptime_s / 3600,
        (uptime_s / 60) % 60,
        uptime_s % 60
    );
    let thinker = if *thinker_connected {
        format!(
            "connected ({})",
            thinker_name.as_deref().unwrap_or("unnamed")
        )
    } else {
        "NOT connected".to_string()
    };
    Some(format!(
        "core          {core_version} at {endpoint}, up {up}\n\
         thinker       {thinker}\n\
         conversation  {conversation_id}\n\
         turns         {turns}{}\n\
         clients       {}",
        running_turn
            .as_deref()
            .map(|t| format!(" (running: {t})"))
            .unwrap_or_default(),
        if clients.is_empty() {
            "-".to_string()
        } else {
            clients.join(", ")
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortening() {
        assert_eq!(short("abc", 5), "abc");
        assert_eq!(short("äöüßxyz", 4), "äöü…");
        assert_eq!(short("a\nb", 10), "a ⏎ b");
    }

    #[test]
    fn watch_lines() {
        let env = Envelope::new(Event::Say {
            turn_id: "0123456789abcdef".into(),
            text: "Es ist".into(),
        });
        let line = watch_line(&env);
        assert!(line.contains("say"), "{line}");
        assert!(line.contains("01234567 \"Es ist\""), "{line}");
        assert_eq!(event_type(&Event::StatusRequest {}), "status_request");
        assert_eq!(
            event_type(&Event::ActionLogged {
                entry: protocol::ActionEntry {
                    ts_ms: 0,
                    turn_id: None,
                    kind: "mcp".into(),
                    tool: "now".into(),
                    input: serde_json::json!({}),
                    decision: "info".into(),
                    reason: String::new(),
                }
            }),
            "action_logged"
        );
    }
}
