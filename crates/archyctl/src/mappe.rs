//! `archyctl mappe` (step 8): the cards of the Mappe. `list`, `show` and `stats` read the card
//! files themselves (`<cockpit>/proposals/`, else `<data>/proposals/`, the same places the core
//! uses); `answer`, `open`, `close` and `morning` go through the core, which alone carries a
//! card out.

use std::{path::PathBuf, process::ExitCode, time::Duration};

use anyhow::{Context, Result, bail};
use archentic_core::{
    config::{Config, Overrides},
    mappe::{self, Card, CardStore, Status},
};
use protocol::{Event, MappeAction, ProposalAnswer};

use crate::conn::{Conn, Endpoint};

/// The core's settings as far as the Mappe goes (`ARCHENTIC_COCKPIT_DIR` wins over
/// `cockpit_dir` in `core.toml`).
pub fn config() -> Config {
    let file = std::env::var_os("ARCHENTIC_CORE_CONFIG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let overrides = Overrides {
        data_dir: Some(crate::timings::data_dir()),
        config_dir: Some(crate::personal::config_dir()),
        brain_dir: std::env::var_os("ARCHENTIC_BRAIN_DIR").map(PathBuf::from),
        cockpit_dir: std::env::var_os("ARCHENTIC_COCKPIT_DIR").map(PathBuf::from),
        ..Default::default()
    };
    Config::load(file.as_deref(), overrides).unwrap_or_else(|e| {
        eprintln!("archyctl: core.toml not readable ({e:#}); using the defaults");
        let mut c = Config::defaults();
        c.data_dir = crate::timings::data_dir();
        c
    })
}

/// The cards folder of the target instance.
pub fn store() -> CardStore {
    let c = config();
    let tz = archentic_core::clock::parse_tz(&c.timezone)
        .or_else(|| archentic_core::clock::parse_tz("Europe/Berlin"))
        .expect("a known time zone");
    CardStore::new(mappe::proposals_dir(&c), tz)
}

fn line(c: &Card, n: Option<usize>) -> String {
    let mut s = match n {
        Some(n) => format!("{n:>2}. "),
        None => String::new(),
    };
    s.push_str(&format!(
        "{} [{}] {} — von {}, {}",
        c.id,
        c.status.german(),
        c.shown_question(),
        c.agent,
        mappe::card::kind_german(&c.kind)
    ));
    if !c.action.is_empty() {
        s.push_str(&format!(", {}", c.action));
    }
    if c.origin == mappe::Origin::External {
        s.push_str(", fremder Text");
    }
    if let Some(e) = &c.expires {
        s.push_str(&format!(", bis {e}"));
    }
    s
}

fn card_json(c: &Card) -> serde_json::Value {
    serde_json::json!({
        "id": c.id,
        "path": c.path,
        "title": c.title,
        "status": c.status.as_str(),
        "date": c.date,
        "agent": c.agent,
        "kind": c.kind,
        "source": c.source,
        "origin": c.origin.as_str(),
        "action": c.action,
        "reversible": c.reversible,
        "expires": c.expires,
        "data_class": c.data_class,
        "round": c.round,
        "revises": c.revises,
        "question": c.question,
        "context": c.context,
        "if_yes": c.if_yes,
        "preview": c.preview,
        "payload": c.payload,
        "chronicle": c.chronicle,
    })
}

/// `archyctl mappe [list] [--all|--expired] [--json]`: the open cards in the order of the stack;
/// `--all` every card, `--expired` the expired ones (for the weekly review).
pub fn list(all: bool, expired: bool, json: bool) -> Result<ExitCode> {
    let store = store();
    let cards: Vec<Card> = if expired {
        store
            .all()
            .into_iter()
            .filter(|c| c.status == Status::Expired)
            .collect()
    } else if all {
        store.all()
    } else {
        store.open()
    };
    if json {
        let v: Vec<serde_json::Value> = cards.iter().map(card_json).collect();
        println!("{}", serde_json::Value::Array(v));
        return Ok(ExitCode::SUCCESS);
    }
    let what = if expired {
        "verfallene"
    } else if all {
        ""
    } else {
        "offene"
    };
    if cards.is_empty() {
        println!(
            "Keine {what} Karten in der Mappe ({}).",
            store.dir().display()
        );
        return Ok(ExitCode::SUCCESS);
    }
    let what = if what.is_empty() {
        String::new()
    } else {
        format!("{what} ")
    };
    println!("{} {what}Karten in {}:", cards.len(), store.dir().display());
    for (i, c) in cards.iter().enumerate() {
        println!("{}", line(c, (!all && !expired).then_some(i + 1)));
    }
    Ok(ExitCode::SUCCESS)
}

/// `archyctl mappe show <id>`.
pub fn show(id: &str, json: bool) -> Result<ExitCode> {
    let c = store().get(id).map_err(anyhow::Error::msg)?;
    if json {
        println!("{}", card_json(&c));
        return Ok(ExitCode::SUCCESS);
    }
    println!("{}", line(&c, None));
    println!("Frage:   {}", c.shown_question());
    if !c.context.is_empty() {
        println!("Kontext: {}", c.context);
    }
    if !c.if_yes.is_empty() {
        println!("Bei Ja:  {}", c.if_yes);
    }
    if !c.preview.is_empty() {
        println!("Vorschau:");
        for l in c.preview.lines() {
            println!("  | {l}");
        }
    }
    println!(
        "Nutzlast: {}",
        c.payload
            .as_ref()
            .map(|p| serde_json::to_string_pretty(p).unwrap_or_default())
            .unwrap_or_else(|| "(keine)".into())
    );
    println!(
        "Quelle: {} · origin {} · data_class {} · Fassung {}",
        c.source,
        c.origin.as_str(),
        c.data_class,
        c.round + 1
    );
    if !c.chronicle.is_empty() {
        println!("Antworten:");
        for l in &c.chronicle {
            println!("  - {l}");
        }
    }
    println!("{}", c.path.display());
    Ok(ExitCode::SUCCESS)
}

/// `archyctl mappe stats`: per kind and agent laid down, Ja, Nein, Anders, expired, open.
pub fn stats(json: bool) -> Result<ExitCode> {
    let s = mappe::stats_of(&store().all());
    if json {
        let rows: Vec<serde_json::Value> = s
            .iter()
            .map(
                |((kind, agent), c)| serde_json::json!({"kind": kind, "agent": agent, "counts": c}),
            )
            .collect();
        println!("{}", serde_json::Value::Array(rows));
        return Ok(ExitCode::SUCCESS);
    }
    if s.is_empty() {
        println!("Noch keine Karten.");
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "{:<14} {:<14} {:>9} {:>4} {:>5} {:>7} {:>10} {:>6}",
        "Art", "Agent", "vorgelegt", "Ja", "Nein", "Anders", "verfallen", "offen"
    );
    for ((kind, agent), c) in &s {
        println!(
            "{:<14} {:<14} {:>9} {:>4} {:>5} {:>7} {:>10} {:>6}",
            mappe::card::kind_german(kind),
            agent,
            c.laid,
            c.yes,
            c.no,
            c.revise,
            c.expired,
            c.open
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `ja`, `nein`, `anders` (also `yes`, `no`, `revise`).
pub fn parse_answer(word: &str) -> Result<ProposalAnswer> {
    match word.trim().to_lowercase().as_str() {
        "ja" | "yes" | "j" | "y" => Ok(ProposalAnswer::Yes),
        "nein" | "no" | "n" => Ok(ProposalAnswer::No),
        "anders" | "revise" | "a" => Ok(ProposalAnswer::Revise),
        other => bail!("{other:?}: ja, nein oder anders"),
    }
}

/// How long `archyctl mappe answer` waits for the core (a runway call may take a moment).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// Send an answer (`from_stage`: as a click on the card shown) and print the reply.
pub async fn answer(
    endpoint: &Endpoint,
    id: String,
    answer: ProposalAnswer,
    rest: Vec<String>,
    from_stage: bool,
    json: bool,
) -> Result<ExitCode> {
    let rest = rest.join(" ");
    let rest = (!rest.trim().is_empty()).then(|| rest.trim().to_string());
    let (reason, text) = match answer {
        ProposalAnswer::Revise => (None, rest),
        _ => (rest, None),
    };
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    conn.send(Event::MappeAnswer {
        proposal_id: id,
        answer,
        reason,
        text,
        from_stage,
    })?;
    reply(&mut conn, json).await
}

/// `archyctl mappe undo <id> [--before JSON]`.
pub async fn undo(
    endpoint: &Endpoint,
    id: String,
    before: Option<String>,
    json: bool,
) -> Result<ExitCode> {
    let before = match before {
        Some(b) => Some(
            serde_json::from_str::<serde_json::Value>(&b).context("--before: no JSON object")?,
        )
        .filter(serde_json::Value::is_object),
        None => None,
    };
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    conn.send(Event::MappeUndo {
        proposal_id: id,
        before,
    })?;
    reply(&mut conn, json).await
}

/// `archyctl mappe open|close|morning`.
pub async fn command(endpoint: &Endpoint, action: MappeAction, json: bool) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    conn.send(Event::MappeCommand { action })?;
    reply(&mut conn, json).await
}

async fn reply(conn: &mut Conn, json: bool) -> Result<ExitCode> {
    let env = tokio::time::timeout(ANSWER_TIMEOUT, async {
        while let Some(env) = conn.recv().await {
            match &env.event {
                Event::MappeReply { .. } => return Ok(env),
                Event::Error {
                    turn_id: None,
                    message,
                } => bail!("{message}"),
                _ => {}
            }
        }
        bail!("the core closed the connection")
    })
    .await
    .context("no mappe_reply in time (core too old for step 8?)")??;
    let Event::MappeReply {
        ok,
        message,
        status,
    } = &env.event
    else {
        unreachable!("matched above");
    };
    if json {
        println!("{}", env.to_json());
    } else {
        match status {
            Some(s) => println!("{message} (Status: {s})"),
            None => println!("{message}"),
        }
    }
    Ok(if *ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// The id of the card of the Mappe on the stage (for `archyctl stage answer`).
pub fn shown_id(cards: &[protocol::Card]) -> Result<String> {
    cards
        .iter()
        .find_map(|c| c.proposal.as_ref().map(|p| p.proposal_id.clone()))
        .context("Auf der Bühne liegt keine Karte der Mappe (archyctl mappe open).")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        assert_eq!(parse_answer("Ja").unwrap(), ProposalAnswer::Yes);
        assert_eq!(parse_answer("no").unwrap(), ProposalAnswer::No);
        assert_eq!(parse_answer("anders").unwrap(), ProposalAnswer::Revise);
        assert!(parse_answer("vielleicht").is_err());
    }
}
