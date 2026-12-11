//! Human-readable rendering of events (`watch`) and of `status`.

use chrono::{Local, TimeZone};
use protocol::{ActionEntry, AudioPhase, Envelope, Event, Role, Source, TalkAction, VoiceTimings};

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
        Source::Background => "background",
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
        Event::Hello { role, name, .. } => {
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
        Event::PersonaSwitch { persona } => persona.clone(),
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
        Event::ActionLogged { entry } => action_line(entry),
        Event::Think { turn_id, text, .. } => format!("{} {}", short_id(turn_id), short(text, 100)),
        Event::Interrupt { turn_id } => short_id(turn_id).into(),
        Event::PermissionDecision {
            request_id,
            allow,
            updated_input,
            ..
        } => {
            format!(
                "{} {}{}",
                short_id(request_id),
                if *allow { "allow" } else { "deny" },
                if updated_input.is_some() {
                    " (abgeschirmt)"
                } else {
                    ""
                }
            )
        }
        Event::ThinkDelta { turn_id, text } => format!("{} {:?}", short_id(turn_id), text),
        Event::ThinkTool { turn_id, tool, .. } | Event::ThinkToolResult { turn_id, tool, .. } => {
            format!("{} {tool}", short_id(turn_id))
        }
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
        Event::ThinkError {
            turn_id, message, ..
        } => {
            format!("{} {}", short_id(turn_id), short(message, 120))
        }
        Event::Talk { action } => match action {
            TalkAction::Start => "start (key pressed)".into(),
            TalkAction::Stop => "stop (key released)".into(),
        },
        Event::Listen { active } => if *active { "on" } else { "off" }.into(),
        Event::ListenFile {
            path,
            play,
            client_ref,
        } => format!(
            "{}{}{}",
            short(path, 100),
            if *play { " (play)" } else { "" },
            client_ref
                .as_deref()
                .map(|r| format!(" ref {}", short_ref(r)))
                .unwrap_or_default()
        ),
        Event::Speak {
            turn_id,
            seq,
            text,
            play,
        } => format!(
            "{} #{seq}{} {:?}",
            short_id(turn_id),
            if *play { "" } else { " (silent)" },
            short(text, 100)
        ),
        Event::Timed { turn_id, timings } => {
            format!("{} {}", short_id(turn_id), voice_timings(timings))
        }
        Event::AudioState {
            phase,
            detail,
            client_ref,
        } => format!(
            "{}{}{}",
            audio_phase(*phase),
            detail
                .as_deref()
                .map(|d| format!(" — {}", short(d, 100)))
                .unwrap_or_default(),
            client_ref
                .as_deref()
                .map(|r| format!(" ref {}", short_ref(r)))
                .unwrap_or_default()
        ),
        Event::Sounding {
            turn_id,
            seq,
            tts_ms,
            ..
        } => format!("{} #{seq} tts {}", short_id(turn_id), ms(Some(*tts_ms))),
        Event::ConfirmRequest {
            confirm_id,
            turn_id,
            question,
            detail,
            timeout_s,
        } => format!(
            "{}{} {}{} ({timeout_s} s)",
            short_id(confirm_id),
            turn_id
                .as_deref()
                .map(|t| format!(" turn {}", short_id(t)))
                .unwrap_or_default(),
            short(question, 120),
            detail
                .as_deref()
                .filter(|d| !d.trim().is_empty())
                .map(|d| format!(" — {}", short(d, 100)))
                .unwrap_or_default()
        ),
        Event::ConfirmAnswer { confirm_id, allow } => {
            format!(
                "{} {}",
                short_id(confirm_id),
                if *allow { "yes" } else { "no" }
            )
        }
        Event::ConfirmResolved {
            confirm_id,
            allow,
            via,
        } => format!(
            "{} {} via {via}",
            short_id(confirm_id),
            if *allow { "yes" } else { "no" }
        ),
        Event::ToolsChanged { modules } => modules.join(", "),
        Event::Stage { cards, seq } => crate::stage::watch_text(cards, *seq),
        Event::StageChoose { card_id, index } => format!("{card_id} number {}", index + 1),
        Event::StageNav { card_id, page } => format!("{card_id} page {}", page + 1),
        Event::StageDismiss {} => "close".into(),
        Event::Notice {
            notice_id,
            text,
            priority,
            request_id,
            kind,
        } => format!(
            "{notice_id} ({}{}) {}{}",
            format!("{priority:?}").to_lowercase(),
            kind.as_deref()
                .map(|k| format!(", {k}"))
                .unwrap_or_default(),
            short(text, 200),
            request_id
                .as_deref()
                .map(|r| format!(" [{r}]"))
                .unwrap_or_default()
        ),
        Event::DreamStart { since, force } => {
            let mut s = since
                .as_deref()
                .map(|t| format!("since {t}"))
                .unwrap_or_else(|| "since the last dream".into());
            if *force {
                s.push_str(" (now)");
            }
            s
        }
        Event::DreamReply {
            started,
            turn_id,
            message,
        } => format!(
            "{}{} {message}",
            if *started { "started" } else { "not started" },
            turn_id
                .as_deref()
                .map(|t| format!(" {}", short_id(t)))
                .unwrap_or_default()
        ),
        Event::MappeAnswer {
            proposal_id,
            answer,
            reason,
            text,
            from_stage,
        } => format!(
            "{proposal_id} {answer:?}{}{}",
            reason
                .as_deref()
                .or(text.as_deref())
                .map(|r| format!(": {}", short(r, 120)))
                .unwrap_or_default(),
            if *from_stage { " (Bühne)" } else { "" }
        )
        .to_lowercase(),
        Event::MappeCommand { action } => format!("{action:?}").to_lowercase(),
        Event::MappeUndo { proposal_id, .. } => format!("{proposal_id} zurück"),
        Event::MappeReply {
            ok,
            message,
            status,
        } => format!(
            "{}{}{}",
            if *ok { "" } else { "failed: " },
            short(message, 200),
            status
                .as_deref()
                .map(|s| format!(" ({s})"))
                .unwrap_or_default()
        ),
        Event::SessionCommand { action, days } => match days {
            Some(d) => format!("{action:?} {d}").to_lowercase(),
            None => format!("{action:?}").to_lowercase(),
        },
        Event::SessionReply {
            ok,
            message,
            session,
        } => format!(
            "{}{} tokens={}/{} due={}",
            if *ok { "" } else { "failed: " },
            short(message, 200),
            session.tokens,
            session.threshold,
            session.due
        ),
    }
}

/// The interesting part of a tool input: the command of `Bash`, the file of `Write`/`Edit`/
/// `Read`, the pattern of a search, else the compact JSON.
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

/// One action log entry in one line: decision, kind, tool, risk, input, snapshots, reason.
pub fn action_line(entry: &ActionEntry) -> String {
    let input = tool_input_summary(&entry.input);
    let mut out = format!("{} {} {}", entry.decision, entry.kind, entry.tool);
    if let Some(r) = entry.risk.as_deref().filter(|r| !r.is_empty()) {
        out.push_str(&format!(" [{r}]"));
    }
    if !input.is_empty() {
        out.push_str(&format!(" — {}", short(&input, 80)));
    }
    if !entry.snapshots.is_empty() {
        out.push_str(&format!(" · snapshots {}", entry.snapshots.join(" ")));
    }
    if entry.decision == "deny" && !entry.reason.is_empty() {
        out.push_str(&format!(" · {}", short(&entry.reason, 80)));
    }
    out
}

/// `archyctl-0123…` client refs: keep the readable prefix and a few id characters.
fn short_ref(r: &str) -> String {
    match r.strip_prefix("archyctl-") {
        Some(rest) => format!("archyctl-{}", short_id(rest)),
        None => short(r, 24),
    }
}

fn audio_phase(p: AudioPhase) -> &'static str {
    match p {
        AudioPhase::Idle => "idle",
        AudioPhase::Listening => "listening",
        AudioPhase::Transcribing => "transcribing",
        AudioPhase::Speaking => "speaking",
    }
}

/// `1234 ms` or `–`.
fn ms(v: Option<u64>) -> String {
    v.map(|v| format!("{v} ms")).unwrap_or_else(|| "–".into())
}

/// `text 0.26 s · word 1.40 s · sound 1.90 s (stt 0.20 s, tts 0.35 s)`, all from release.
pub fn voice_timings(t: &VoiceTimings) -> String {
    use crate::turn::fmt_secs;
    format!(
        "text {} · word {} · sound {} (stt {}, tts {})",
        fmt_secs(Some(t.to_text_ms)),
        fmt_secs(t.to_first_text_ms),
        fmt_secs(t.to_first_sound_ms),
        fmt_secs(Some(t.stt_ms)),
        fmt_secs(t.tts_first_chunk_ms),
    )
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
        open_confirms,
        persona,
        lane_runs,
        cockpit,
        runway,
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
    let mut text = format!(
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
    );
    if let Some(p) = persona {
        text.push_str(&format!("\npersona       {} ({})", p.name, p.id));
    }
    // step 8e: the cockpit and runway
    if let Some(c) = cockpit {
        let last = match (&c.last_write, &c.last_write_file) {
            (Some(t), Some(f)) => format!(", last write {t} ({f})"),
            (Some(t), None) => format!(", last write {t}"),
            _ => String::new(),
        };
        text.push_str(&format!(
            "\ncockpit       {} {}{last}",
            c.dir,
            if c.reachable {
                "reachable"
            } else {
                "NOT reachable"
            }
        ));
    }
    if let Some(r) = runway {
        let state = if r.connected {
            match &r.last_ok {
                Some(t) => format!("connected (last call {t})"),
                None => "connected".to_string(),
            }
        } else {
            match (&r.error, &r.last_ok) {
                (Some(e), _) => format!("NOT connected ({})", short(e, 100)),
                (None, None) => "not called yet".to_string(),
                (None, Some(t)) => format!("NOT connected (last ok {t})"),
            }
        };
        text.push_str(&format!("\nrunway        {} {state}", r.host));
    }
    for c in open_confirms {
        text.push_str(&format!(
            "\nconfirm open  {} {}",
            short_id(&c.confirm_id),
            short(&c.question, 100)
        ));
    }
    for r in lane_runs {
        text.push_str(&format!(
            "\n{:<13} {} {} since {} ({})",
            format!("{:?} run", r.lane).to_lowercase(),
            if r.running { "working" } else { "waiting" },
            r.request_id.as_deref().unwrap_or("-"),
            r.since,
            short_id(&r.turn_id)
        ));
    }
    Some(text)
}

/// `archyctl session`: the main session for the person (German).
pub fn session_text(s: &protocol::SessionInfo) -> String {
    let mut out = format!(
        "Haupt-Sitzung: {} Tokens (frisch ab {})\n",
        s.tokens, s.threshold
    );
    let due = match &s.due_since {
        Some(t) if s.due => format!("ja, seit {t}"),
        _ if s.due => "ja".to_string(),
        _ => "nein".to_string(),
    };
    out.push_str(&format!("Fällig:        {due}\n"));
    if let Some(t) = &s.keep_until {
        out.push_str(&format!("Aufgeschoben:  bis {t}\n"));
    }
    if s.wanted {
        out.push_str("Gewünscht:     frisch anfangen, sobald es passt\n");
    }
    if s.handover_running {
        out.push_str("Übergabe:      die alte Sitzung schreibt gerade ihre Notiz\n");
    }
    if s.pending_fresh {
        out.push_str("Bereit:        die nächste Runde beginnt frisch\n");
    }
    if let Some(t) = &s.retry_after {
        out.push_str(&format!("Neuer Versuch: nach {t} (zuletzt keine Notiz)\n"));
    }
    out.push_str(&format!(
        "Letzte Übergabe: {}\n",
        s.last_handover.as_deref().unwrap_or("noch keine")
    ));
    if let Some(t) = &s.last_switch {
        out.push_str(&format!("Zuletzt frisch: {t}\n"));
    }
    out.trim_end().to_string()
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
    fn notice_is_readable() {
        let e = Event::Notice {
            notice_id: "n3".into(),
            text: "Denk an deine Tabletten.".into(),
            priority: protocol::NoticePriority::Urgent,
            request_id: Some("r1".into()),
            kind: None,
        };
        assert_eq!(describe(&e), "n3 (urgent) Denk an deine Tabletten. [r1]");
        let e = Event::Notice {
            notice_id: "n4".into(),
            text: "Grenze erreicht: Ein Lauf musste warten.".into(),
            priority: protocol::NoticePriority::Low,
            request_id: None,
            kind: Some("limit".into()),
        };
        assert_eq!(
            describe(&e),
            "n4 (low, limit) Grenze erreicht: Ein Lauf musste warten."
        );
    }

    #[test]
    fn step4_events_are_readable() {
        let id = "0123456789abcdef".to_string();
        let cases = [
            (
                Event::Talk {
                    action: TalkAction::Start,
                },
                "start (key pressed)",
            ),
            (
                Event::Talk {
                    action: TalkAction::Stop,
                },
                "stop (key released)",
            ),
            (Event::Listen { active: true }, "on"),
            (Event::Listen { active: false }, "off"),
            (
                Event::ListenFile {
                    path: "/x/E1-1.wav".into(),
                    play: true,
                    client_ref: Some("archyctl-aabbccdd-eeff".into()),
                },
                "/x/E1-1.wav (play) ref archyctl-aabbccdd",
            ),
            (
                Event::Speak {
                    turn_id: id.clone(),
                    seq: 0,
                    text: "Es ist acht Uhr.".into(),
                    play: false,
                },
                "01234567 #0 (silent) \"Es ist acht Uhr.\"",
            ),
            (
                Event::Timed {
                    turn_id: id.clone(),
                    timings: VoiceTimings {
                        stt_ms: 200,
                        to_text_ms: 260,
                        to_first_text_ms: Some(1400),
                        to_first_sound_ms: None,
                        tts_first_chunk_ms: Some(350),
                    },
                },
                "01234567 text 0.26 s · word 1.40 s · sound – s (stt 0.20 s, tts 0.35 s)",
            ),
            (
                Event::AudioState {
                    phase: AudioPhase::Idle,
                    detail: Some("Nichts verstanden".into()),
                    client_ref: None,
                },
                "idle — Nichts verstanden",
            ),
            (
                Event::AudioState {
                    phase: AudioPhase::Transcribing,
                    detail: None,
                    client_ref: Some("shell-1".into()),
                },
                "transcribing ref shell-1",
            ),
            (
                Event::Sounding {
                    turn_id: id.clone(),
                    seq: 2,
                    sound_ts_ms: 1,
                    tts_ms: 310,
                },
                "01234567 #2 tts 310 ms",
            ),
        ];
        for (event, want) in cases {
            assert_eq!(describe(&event), want);
        }
    }

    #[test]
    fn step5_events_are_readable() {
        let id = "0123456789abcdef".to_string();
        let entry = ActionEntry {
            input_rewritten: None,
            ts_ms: 0,
            turn_id: Some(id.clone()),
            kind: "permission".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "sudo pacman -S cowsay", "description": "x"}),
            decision: "allow".into(),
            reason: "change".into(),
            risk: Some("change".into()),
            snapshots: vec!["root#41".into(), "home#7".into()],
        };
        let denied = ActionEntry {
            input_rewritten: None,
            tool: "Read".into(),
            input: serde_json::json!({"file_path": "/home/emma/secrets/x"}),
            decision: "deny".into(),
            reason: "never list: secrets".into(),
            risk: Some("never".into()),
            snapshots: vec![],
            ..entry.clone()
        };
        let old = ActionEntry {
            input_rewritten: None,
            kind: "mcp".into(),
            tool: "mcp__archentic__now".into(),
            input: serde_json::json!({}),
            decision: "info".into(),
            risk: None,
            snapshots: vec![],
            ..entry.clone()
        };
        let cases = [
            (
                Event::ActionLogged { entry },
                "allow permission Bash [change] — sudo pacman -S cowsay · snapshots root#41 home#7",
            ),
            (
                Event::ActionLogged { entry: denied },
                "deny permission Read [never] — /home/emma/secrets/x · never list: secrets",
            ),
            (
                Event::ActionLogged { entry: old },
                "info mcp mcp__archentic__now",
            ),
            (
                Event::ConfirmRequest {
                    confirm_id: "c1234567890".into(),
                    turn_id: Some(id.clone()),
                    question: "Darf ich das an GitHub schicken?".into(),
                    detail: Some("git push origin main".into()),
                    timeout_s: 60,
                },
                "c1234567 turn 01234567 Darf ich das an GitHub schicken? — git push origin main (60 s)",
            ),
            (
                Event::ConfirmRequest {
                    confirm_id: "c1".into(),
                    turn_id: None,
                    question: "Darf ich?".into(),
                    detail: None,
                    timeout_s: 60,
                },
                "c1 Darf ich? (60 s)",
            ),
            (
                Event::ConfirmAnswer {
                    confirm_id: "c1".into(),
                    allow: true,
                },
                "c1 yes",
            ),
            (
                Event::ConfirmResolved {
                    confirm_id: "c1".into(),
                    allow: false,
                    via: "timeout".into(),
                },
                "c1 no via timeout",
            ),
            (
                Event::ToolsChanged {
                    modules: vec!["desktop".into()],
                },
                "desktop",
            ),
            (
                Event::StageChoose {
                    card_id: "c1".into(),
                    index: 1,
                },
                "c1 number 2",
            ),
            (
                Event::StageNav {
                    card_id: "c2".into(),
                    page: 0,
                },
                "c2 page 1",
            ),
            (Event::StageDismiss {}, "close"),
            (
                Event::Stage {
                    cards: Vec::new(),
                    seq: 3,
                },
                "seq 3: empty",
            ),
        ];
        for (event, want) in cases {
            assert_eq!(describe(&event), want);
        }
    }

    #[test]
    fn status_lists_open_confirms() {
        let ev = Event::Status {
            core_version: "0.1.0".into(),
            conversation_id: "k".into(),
            thinker_connected: true,
            thinker_name: Some("thinker-claude".into()),
            clients: vec!["shell".into()],
            turns: 3,
            running_turn: None,
            uptime_s: 61,
            open_confirms: vec![protocol::OpenConfirm {
                confirm_id: "c1234567890".into(),
                turn_id: None,
                question: "Darf ich die Mail senden?".into(),
            }],
            persona: Some(protocol::ActivePersona {
                id: "greta".into(),
                name: "Greta".into(),
                ..Default::default()
            }),
            lane_runs: vec![protocol::LaneRunInfo {
                turn_id: "abcdef0123456789".into(),
                lane: protocol::Lane::Background,
                request_id: Some("r3".into()),
                running: true,
                since: "2026-12-03T12:00:00+01:00".into(),
                cost_usd: None,
            }],
            cockpit: Some(protocol::CockpitStatus {
                dir: "/home/max/cockpit".into(),
                reachable: true,
                last_write: Some("2026-12-07T09:12:00+01:00".into()),
                last_write_file: Some("journal/2026/2026-12-07.md".into()),
            }),
            runway: Some(protocol::RunwayStatus {
                host: "runway.example.com".into(),
                connected: false,
                last_ok: None,
                error: Some("runway: timeout while connecting".into()),
            }),
        };
        let t = status_text(&ev, "unix:/x").unwrap();
        assert!(
            t.contains("confirm open  c1234567 Darf ich die Mail senden?\n"),
            "{t}"
        );
        assert!(
            t.ends_with("background run working r3 since 2026-12-03T12:00:00+01:00 (abcdef01)"),
            "{t}"
        );
        assert!(t.contains("\npersona       Greta (greta)\n"), "{t}");
        assert!(
            t.contains(
                "\ncockpit       /home/max/cockpit reachable, last write \
                 2026-12-07T09:12:00+01:00 (journal/2026/2026-12-07.md)\n"
            ),
            "{t}"
        );
        assert!(
            t.contains(
                "\nrunway        runway.example.com NOT connected (runway: timeout while connecting)\n"
            ),
            "{t}"
        );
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
                    input_rewritten: None,
                    risk: None,
                    snapshots: Vec::new(),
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

    #[test]
    fn session_text_in_german() {
        let s = protocol::SessionInfo {
            tokens: 151_000,
            threshold: 150_000,
            due: true,
            due_since: Some("2026-12-02T15:00:00+01:00".into()),
            last_handover: Some("/d/handover/2026-12-02-2330.md".into()),
            ..Default::default()
        };
        let t = session_text(&s);
        assert!(
            t.starts_with("Haupt-Sitzung: 151000 Tokens (frisch ab 150000)"),
            "{t}"
        );
        assert!(
            t.contains("Fällig:        ja, seit 2026-12-02T15:00:00+01:00"),
            "{t}"
        );
        assert!(
            t.ends_with("Letzte Übergabe: /d/handover/2026-12-02-2330.md"),
            "{t}"
        );
        let t = session_text(&protocol::SessionInfo::default());
        assert!(
            t.contains("Fällig:        nein") && t.contains("noch keine"),
            "{t}"
        );
    }
}
