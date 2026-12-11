//! `archyctl stage`: show the stage, choose like a click, clear it (step 6).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use protocol::{Card, CardKind, Event};

use crate::conn::Conn;

/// German name of a card kind, as the person would say it.
pub fn kind_name(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Text => "Text",
        CardKind::Image => "Bild",
        CardKind::Gallery => "Galerie",
        CardKind::Document => "Dokument",
        CardKind::Choice => "Auswahl",
        CardKind::Proposal => "Mappe",
    }
}

fn wire_kind(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Text => "text",
        CardKind::Image => "image",
        CardKind::Gallery => "gallery",
        CardKind::Document => "document",
        CardKind::Choice => "choice",
        CardKind::Proposal => "proposal",
    }
}

/// One line per card for `watch`: `seq 4: c1 choice „Züge“ 3 items chosen 2 · c2 image`.
pub fn watch_text(cards: &[Card], seq: u64) -> String {
    if cards.is_empty() {
        return format!("seq {seq}: empty");
    }
    let parts: Vec<String> = cards
        .iter()
        .map(|c| {
            let mut s = format!("{} {}", c.card_id, wire_kind(c.kind));
            if let Some(t) = &c.title {
                s.push_str(&format!(" „{}“", crate::format::short(t, 40)));
            }
            if !c.items.is_empty() {
                s.push_str(&format!(" {} items", c.items.len()));
            }
            if c.kind == CardKind::Gallery {
                s.push_str(&format!(" page {}", c.page + 1));
            }
            if let Some(ch) = c.chosen {
                s.push_str(&format!(" chosen {}", ch + 1));
            }
            if c.version > 0 {
                s.push_str(&format!(" v{}", c.version));
            }
            s
        })
        .collect();
    format!("seq {seq}: {}", parts.join(" · "))
}

/// The stage for a person, several lines.
pub fn stage_text(cards: &[Card], seq: u64) -> String {
    if cards.is_empty() {
        return format!("Die Bühne ist leer. (seq {seq})");
    }
    let mut out = format!(
        "Auf der Bühne: {} {} (seq {seq})",
        cards.len(),
        if cards.len() == 1 { "Karte" } else { "Karten" }
    );
    for c in cards {
        out.push_str(&format!("\n[{}] {}", c.card_id, kind_name(c.kind)));
        if let Some(t) = &c.title {
            out.push_str(&format!(" „{t}“"));
        }
        if c.version > 0 && c.proposal.is_none() {
            out.push_str(&format!(" (Fassung {})", c.version + 1));
        }
        if let Some(p) = &c.proposal {
            out.push_str(&format!(
                "\n    Karte {} von {} · {} · von {} · {}",
                p.index, p.total, p.kind, p.agent, p.proposal_id
            ));
        }
        if let Some(t) = &c.text {
            for line in t.lines() {
                out.push_str(&format!("\n    {line}"));
            }
        }
        if let Some(p) = &c.proposal {
            if let Some(y) = &p.if_yes {
                out.push_str(&format!("\n    Bei Ja: {y}"));
            }
            if let Some(v) = &p.preview {
                for line in v.lines() {
                    out.push_str(&format!("\n    | {line}"));
                }
            }
            out.push_str("\n    [Nein] [Anders] [Ja]");
        }
        for (i, item) in c.items.iter().enumerate() {
            let mark = match c.kind {
                CardKind::Choice if c.chosen == Some(i as u32) => "→",
                CardKind::Gallery if c.page == i as u32 => "▶",
                _ => " ",
            };
            let mut line = format!("\n  {mark} {}.", i + 1);
            if let Some(l) = &item.label {
                line.push_str(&format!(" {l}"));
            }
            if let Some(d) = &item.detail {
                line.push_str(&format!(" — {d}"));
            }
            if let Some(p) = &item.path {
                line.push_str(&format!("  {p}"));
            }
            if c.kind == CardKind::Choice && c.chosen == Some(i as u32) {
                line.push_str("  (gewählt)");
            }
            out.push_str(&line);
        }
    }
    out
}

/// The choice card `archyctl stage choose` means: the given id (or its start), else the only
/// choice on the stage. The number `n` is 1-based. Returns the card id and the 0-based index.
pub fn pick_choice(cards: &[Card], n: u32, card_id: Option<&str>) -> Result<(String, u32)> {
    let choices: Vec<&Card> = cards
        .iter()
        .filter(|c| c.kind == CardKind::Choice)
        .collect();
    let card = match card_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => match cards.iter().find(|c| c.card_id == id) {
            Some(c) => c,
            None => bail!(
                "no card {id} on the stage (there {})",
                if cards.is_empty() {
                    "is none".to_string()
                } else {
                    format!(
                        "are {}",
                        cards
                            .iter()
                            .map(|c| c.card_id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            ),
        },
        None => match choices.as_slice() {
            [c] => c,
            [] => bail!("there is no choice on the stage"),
            many => bail!(
                "{} choices are on the stage, name one: {}",
                many.len(),
                many.iter()
                    .map(|c| c.card_id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        },
    };
    if card.kind != CardKind::Choice {
        bail!(
            "card {} is a {}, not a choice",
            card.card_id,
            kind_name(card.kind)
        );
    }
    let len = card.items.len() as u32;
    if n == 0 || n > len {
        bail!("card {} has {len} choices, pick 1 to {len}", card.card_id);
    }
    Ok((card.card_id.clone(), n - 1))
}

/// The stage the core sends right after `welcome`.
pub async fn current(conn: &mut Conn) -> Result<(Vec<Card>, u64)> {
    let wait = async {
        while let Some(env) = conn.recv().await {
            if let Event::Stage { cards, seq } = env.event {
                return Some((cards, seq));
            }
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .context("no stage from the core within 5 s (is it older than step 6?)")?
        .context("the core closed the connection")
}

/// Wait for the next `stage` that satisfies `cond` (or an error message from the core).
pub async fn wait_for(
    conn: &mut Conn,
    timeout: Duration,
    mut cond: impl FnMut(&[Card]) -> bool,
) -> Result<(Vec<Card>, u64)> {
    let wait = async {
        while let Some(env) = conn.recv().await {
            match env.event {
                Event::Stage { cards, seq } if cond(&cards) => return Ok((cards, seq)),
                Event::Error {
                    turn_id: None,
                    message,
                } => return Err(anyhow::anyhow!("the core says: {message}")),
                _ => {}
            }
        }
        Err(anyhow::anyhow!("the core closed the connection"))
    };
    tokio::time::timeout(timeout, wait)
        .await
        .context("the stage did not change in time")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::CardItem;

    fn choice(id: &str, labels: &[&str]) -> Card {
        Card {
            card_id: id.into(),
            kind: CardKind::Choice,
            title: Some("Züge".into()),
            text: None,
            items: labels
                .iter()
                .map(|l| CardItem {
                    label: Some(l.to_string()),
                    ..Default::default()
                })
                .collect(),
            page: 0,
            chosen: None,
            version: 0,
            turn_id: None,
            proposal: None,
        }
    }

    #[test]
    fn picks_the_only_choice() {
        let mut img = choice("c1", &[]);
        img.kind = CardKind::Image;
        let cards = vec![img, choice("c2", &["ICE", "RE", "IC"])];
        assert_eq!(pick_choice(&cards, 2, None).unwrap(), ("c2".into(), 1));
        assert!(pick_choice(&cards, 4, None).is_err());
        assert!(pick_choice(&cards, 0, None).is_err());
        assert!(
            pick_choice(&cards, 1, Some("c1"))
                .unwrap_err()
                .to_string()
                .contains("not a choice")
        );
        assert!(pick_choice(&cards, 1, Some("c9")).is_err());
        let two = vec![choice("c1", &["a", "b"]), choice("c2", &["a", "b"])];
        assert!(
            pick_choice(&two, 1, None)
                .unwrap_err()
                .to_string()
                .contains("name one")
        );
        assert_eq!(pick_choice(&two, 1, Some("c2")).unwrap(), ("c2".into(), 0));
        assert!(pick_choice(&[], 1, None).is_err());
    }

    #[test]
    fn texts() {
        let mut c = choice("c1", &["ICE 512", "RE 4010"]);
        c.items[0].detail = Some("6:13".into());
        c.chosen = Some(1);
        assert_eq!(
            watch_text(std::slice::from_ref(&c), 4),
            "seq 4: c1 choice „Züge“ 2 items chosen 2"
        );
        let t = stage_text(&[c], 4);
        assert!(t.starts_with("Auf der Bühne: 1 Karte (seq 4)"), "{t}");
        assert!(t.contains("\n[c1] Auswahl „Züge“"), "{t}");
        assert!(t.contains("\n    1. ICE 512 — 6:13"), "{t}");
        assert!(t.contains("\n  → 2. RE 4010  (gewählt)"), "{t}");
        assert_eq!(watch_text(&[], 7), "seq 7: empty");
        assert_eq!(stage_text(&[], 7), "Die Bühne ist leer. (seq 7)");
    }
}
