//! The Mappe (step 8, `docs/project/contracts/step8-contract.md`, 8c): agents lay cards down, the person
//! decides with one word — Ja, Nein, Anders.
//!
//! - A card is a file `proposals/YYYY-MM-DD-slug.md` in the cockpit ([`card`]); every agent may
//!   put cards there, archentic shows them all ([`store`]).
//! - What a card does is one action of a fixed list, carried out by the core, never by a model
//!   ([`exec`]). What was shown is what runs.
//! - Only the person answers: from a surface (a click on the stage, a spoken answer in the main
//!   lane, `archyctl mappe answer`). No tool of the model can approve a card.
//! - Background and dream runs that want something the guardian would ask about get a card
//!   instead of a no (the guardian's fourth answer, `propose`, in the hub).
//! - The morning run lays down cards from runway and the cockpit ([`morning`]); the dream's
//!   proposals become cards too ([`Mappe::dream_card`]).

pub mod card;
pub mod exec;
pub mod morning;
pub mod store;
pub mod undo;

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

pub use card::{Card, NewCard, Origin, Status};
pub use exec::{CoreEffects, Executor, NoRunway, RunwayClient};
pub use store::{CardStore, CreateError};

/// Folder of the cards in the cockpit (and in the data directory without one).
pub const PROPOSALS_DIR: &str = "proposals";
/// Name of Agent Archy as the author of a card.
pub const AGENT: &str = "archy";
/// The morning run lays no card for a source the person answered within these days.
pub const RECENT_DAYS: i64 = 3;
/// How often a card may be reworked after „Anders“ before it goes into the conversation.
pub const MAX_ROUNDS: u32 = 2;
/// Told to a background or dream run whose call became a card.
pub const PROPOSED: &str = "Das liegt deinem Menschen als Karte vor ({id}); er entscheidet in der Mappe. \
     Mach ohne es weiter und versuch es nicht auf anderem Weg.";
/// Told to the run when the same call already lies in the Mappe.
pub const ALREADY_PROPOSED: &str = "Das liegt deinem Menschen schon als Karte vor ({id}); er entscheidet in \
     der Mappe. Mach ohne es weiter.";

/// Told to the model when its file tools would write a card.
pub const NO_CARD_WRITES: &str = "Karten in der Mappe schreibt nur der Kern: neue mit \
     mcp__archentic__mappe_propose, überarbeitete mit mcp__archentic__mappe_revise. Beantworten \
     kann sie nur dein Mensch.";

/// Settings of the Mappe from `core.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct MappeConfig {
    /// Upper limit of the morning run in USD.
    pub morning_budget_usd: f64,
    /// Days until an unanswered card expires (unless it names `expires` itself).
    pub expiry_days: u32,
}

impl Default for MappeConfig {
    fn default() -> Self {
        Self {
            morning_budget_usd: 1.0,
            expiry_days: 7,
        }
    }
}

/// Where the cards live: `<cockpit_dir>/proposals`, else `<data_dir>/proposals`.
pub fn proposals_dir(config: &crate::Config) -> PathBuf {
    config
        .cockpit_dir
        .as_deref()
        .unwrap_or(&config.data_dir)
        .join(PROPOSALS_DIR)
}

/// Arguments of `mappe_propose`: one card.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProposeArgs {
    /// `klaeren`, `entscheidung`, `durchsehen` or `eingang`.
    pub kind: String,
    /// Short German title.
    pub title: String,
    /// The one question, answerable with Ja, Nein or Anders.
    pub question: String,
    /// Two German sentences of context.
    pub context: String,
    /// One sentence: what happens on Ja.
    pub if_yes: String,
    /// Short preview of what is done (plain text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// One action of the fixed list: `runway.create`, `runway.file`, `runway.update`,
    /// `runway.complete`, `cockpit.write`, `cockpit.move`, `decision.mark`, `user.rule`,
    /// `task.start`, `tool.call`.
    pub action: String,
    /// The exact payload (JSON object) the core carries out on Ja.
    pub payload: Value,
    /// Where it comes from: a path relative to the cockpit or a runway UUID.
    pub source: String,
    /// `yes`, `window` or `no` (default `yes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversible: Option<String>,
    /// `YYYY-MM-DD`; default in a week.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// `internal`, `confidential` or `pii` (at least that of the source file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_class: Option<String>,
}

/// Arguments of `mappe_revise`: the new version of a card answered with „Anders“. Fields left
/// out stay as they were.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReviseArgs {
    /// The card that was answered with „Anders“.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_yes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

/// Arguments of `mappe_show`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ShowArgs {
    /// The card's id (file name without `.md`).
    pub id: String,
}

/// An answer of the person.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub answer: protocol::ProposalAnswer,
    pub reason: Option<String>,
    pub text: Option<String>,
    /// `Bühne`, `Stimme`, `archyctl` — how the person answered (into the chronicle).
    pub via: String,
    /// The payload key of the card as it was shown (stage, voice): if the file changed since,
    /// nothing runs.
    pub shown: Option<String>,
}

/// What came of an answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub ok: bool,
    pub status: Option<Status>,
    /// German, for the person.
    pub message: String,
    pub card: Option<Card>,
}

impl Outcome {
    fn fail(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            status: None,
            message: message.into(),
            card: None,
        }
    }
}

/// Counts of one kind and agent (`archyctl mappe stats`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub laid: u32,
    pub yes: u32,
    pub no: u32,
    pub revise: u32,
    pub expired: u32,
    pub open: u32,
}

/// The Mappe of one core: cards, the executor, settings.
pub struct Mappe {
    pub store: CardStore,
    pub executor: Executor,
    pub config: MappeConfig,
    /// One answer at a time (an answer reads, carries out and writes the card).
    answering: tokio::sync::Mutex<()>,
}

impl Mappe {
    pub fn new(store: CardStore, executor: Executor, config: MappeConfig) -> Self {
        Self {
            store,
            executor,
            config,
            answering: tokio::sync::Mutex::new(()),
        }
    }

    /// A Mappe of `config` (cards in [`proposals_dir`]) with these effects.
    pub fn of(
        config: &crate::Config,
        brain_root: &Path,
        dreams_dir: &Path,
        runway: Arc<dyn RunwayClient>,
        core: Arc<dyn CoreEffects>,
    ) -> Self {
        let tz = crate::clock::parse_tz(&config.timezone).unwrap_or(chrono_tz::Europe::Berlin);
        Self::new(
            CardStore::new(proposals_dir(config), tz),
            Executor {
                cockpit: config.cockpit_dir.clone(),
                brain_root: brain_root.to_path_buf(),
                dreams_dir: dreams_dir.to_path_buf(),
                runway,
                core,
                tz,
            },
            config.mappe.clone(),
        )
    }

    fn tz(&self) -> Tz {
        self.store.tz()
    }

    fn default_expiry(&self, now: DateTime<Utc>) -> String {
        (now.with_timezone(&self.tz()).date_naive()
            + ChronoDuration::days(self.config.expiry_days as i64))
        .format("%Y-%m-%d")
        .to_string()
    }

    /// The `data_class` of a source file in the cockpit, if it is one (`report.md#id`: the
    /// report). As the guardian reads it ([`crate::cockpit::DataClass::of`]): a file without
    /// one counts as `confidential`, an unknown one as `pii`.
    fn source_class(&self, source: &str) -> Option<String> {
        let root = self.executor.cockpit.as_deref()?;
        let source = source.split('#').next().unwrap_or(source).trim();
        if source.is_empty() || source.contains("..") || source.starts_with('/') {
            return None;
        }
        let path = root.join(source);
        if !path.is_file() {
            return None;
        }
        Some(
            crate::cockpit::Cockpit::class_of(&path)
                .as_str()
                .to_string(),
        )
    }

    /// `mappe_propose`: a card of Archy's (the morning run, a conversation). `tainted`: the run
    /// read foreign text (its cards are `external`); a source in `inbox/` is foreign text too.
    pub fn propose(
        &self,
        mut args: ProposeArgs,
        tainted: bool,
        laid_by: &str,
        now: DateTime<Utc>,
    ) -> Result<Card, String> {
        // a model sometimes hands the payload over as JSON text
        args.payload = object_payload(args.payload)?;
        let kind = args.kind.trim().to_string();
        if !["klaeren", "entscheidung", "durchsehen", "eingang"].contains(&kind.as_str()) {
            return Err(format!(
                "kind {kind:?}: klaeren, entscheidung, durchsehen oder eingang."
            ));
        }
        for (name, v) in [
            ("title", &args.title),
            ("question", &args.question),
            ("context", &args.context),
            ("if_yes", &args.if_yes),
            ("source", &args.source),
        ] {
            if v.trim().is_empty() {
                return Err(format!("{name} fehlt."));
            }
        }
        let source = args.source.trim().to_string();
        // A decision of the cockpit marked as the person chooses is no foreign act even in a run
        // that read foreign text before (the morning run reads files and runway in parallel):
        // its payload only names that decision file and the choice the person sees on the card.
        let own_decision = kind == "entscheidung"
            && args.action.trim() == "decision.mark"
            && source.starts_with("decisions/")
            && args
                .payload
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(source.as_str());
        let external =
            (tainted && !own_decision) || kind == "eingang" || source.starts_with("inbox/");
        let origin = if external {
            Origin::External
        } else {
            Origin::Internal
        };
        exec::validate(
            args.action.trim(),
            &args.payload,
            origin,
            self.executor.cockpit.as_deref(),
        )?;
        let expires = match args.expires.as_deref().map(str::trim) {
            None | Some("") => self.default_expiry(now),
            Some(e) => {
                let d = NaiveDate::parse_from_str(e, "%Y-%m-%d")
                    .map_err(|_| format!("expires {e:?}: YYYY-MM-DD."))?;
                if d < now.with_timezone(&self.tz()).date_naive() {
                    return Err(format!("expires {e} liegt in der Vergangenheit."));
                }
                e.to_string()
            }
        };
        let data_class = stricter(
            args.data_class.as_deref().unwrap_or("internal"),
            self.source_class(&source).as_deref().unwrap_or("internal"),
        );
        let new = NewCard {
            title: args.title,
            agent: AGENT.into(),
            kind,
            source,
            origin,
            action: args.action.trim().to_string(),
            reversible: args
                .reversible
                .filter(|r| ["yes", "window", "no"].contains(&r.trim()))
                .unwrap_or_else(|| "yes".into()),
            expires: Some(expires),
            data_class,
            round: 0,
            revises: None,
            question: args.question,
            context: args.context,
            if_yes: args.if_yes,
            preview: args.preview.unwrap_or_default(),
            payload: args.payload,
            laid_by: laid_by.into(),
        };
        // the morning run lays no card for what the person answered in the last days
        if laid_by.contains("Morgenlauf")
            && let Some((_, id)) = self
                .store
                .answered_sources(now, RECENT_DAYS)
                .into_iter()
                .find(|(s, _)| *s == new.source)
        {
            return Err(format!(
                "Dazu hat dein Mensch in den letzten {RECENT_DAYS} Tagen schon geantwortet ({id}); \
                 keine neue Karte."
            ));
        }
        let card = self
            .store
            .create(&new, now, false)
            .map_err(|e| e.to_string())?;
        info!(
            card = card.id,
            kind = card.kind,
            action = card.action,
            origin = card.origin.as_str(),
            "card laid down"
        );
        Ok(card)
    }

    /// The guardian's `propose`: a background or dream run wanted `tool` with `input`, which
    /// would need the person. The card carries exactly this call. `Ok(Err(id))`: it lies in the
    /// Mappe already.
    #[allow(clippy::too_many_arguments)]
    pub fn guardian_card(
        &self,
        action: &str,
        payload: Value,
        question: &str,
        shown: &str,
        place: &str,
        source: &str,
        tainted: bool,
        now: DateTime<Utc>,
    ) -> Result<Result<Card, String>, String> {
        let origin = if tainted {
            Origin::External
        } else {
            Origin::Internal
        };
        exec::validate(action, &payload, origin, self.executor.cockpit.as_deref())?;
        let preview = serde_json::to_string_pretty(&payload).unwrap_or_default();
        let new = NewCard {
            title: format!("Freigabe: {}", cut(shown, 70)),
            agent: AGENT.into(),
            kind: "freigabe".into(),
            source: source.into(),
            origin,
            action: action.into(),
            reversible: if action.starts_with("runway.") || action == "tool.call" {
                "no".into()
            } else {
                "yes".into()
            },
            expires: Some(self.default_expiry(now)),
            data_class: "internal".into(),
            round: 0,
            revises: None,
            question: question.into(),
            context: format!(
                "{place} wollte ich {shown}. Das braucht dein Ja, deshalb liegt es hier, statt \
                 dass ich es abbreche."
            ),
            if_yes: format!(
                "Der Kern führt genau diesen Aufruf aus ({action}), mit den Angaben in der Vorschau."
            ),
            preview,
            payload,
            laid_by: format!("vorgelegt vom Wächter ({place})"),
        };
        match self.store.create(&new, now, true) {
            Ok(card) => {
                info!(
                    card = card.id,
                    action, source, "guardian: card instead of a no"
                );
                Ok(Ok(card))
            }
            Err(CreateError::Duplicate(id)) => Ok(Err(id)),
            Err(CreateError::Invalid(e)) => Err(e),
        }
    }

    /// A proposal of the nightly dream as a card (step 8; also for the brain builder's dream
    /// flow): `lesson` → kind `regel` (a rule in `USER.md`), `capability` → kind `faehigkeit`
    /// (a request „Neue Fähigkeit: …“). `source` is the report and the proposal's id
    /// (`dreams/2026-12-05.md#d20261205-1`). `Ok(None)`: it lies in the Mappe already.
    pub fn dream_card(
        &self,
        kind: crate::dream::ProposalKind,
        text: &str,
        why: Option<&str>,
        proposal_id: &str,
        source: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Card>, String> {
        use crate::dream::ProposalKind;
        let text = card::paragraph(text);
        let why_text = why.map(card::paragraph).unwrap_or_default();
        let (kind_name, title, question, if_yes, action, payload, preview) = match kind {
            ProposalKind::Lesson => (
                "regel",
                format!("Regel: {}", cut(&text, 70)),
                format!("Soll das künftig als Vorgabe gelten: „{text}“?"),
                "Die Vorgabe steht dann mit Datum und Anlass bei deinen Vorgaben zur Arbeitsweise."
                    .to_string(),
                "user.rule",
                serde_json::json!({
                    "rule": text,
                    "reason": if why_text.is_empty() { "nächtlicher Rückblick".to_string() } else { why_text.clone() },
                    "dream_proposal": proposal_id,
                }),
                format!("Neue Vorgabe: {text}"),
            ),
            ProposalKind::Capability => {
                let title = format!("Neue Fähigkeit: {}", cut(&text, 80));
                (
                    "faehigkeit",
                    title.clone(),
                    format!("Soll ich mir das als neue Fähigkeit vormerken: „{text}“?"),
                    "Es wird ein Anliegen „Neue Fähigkeit …“, das später gebaut wird.".to_string(),
                    "task.start",
                    serde_json::json!({
                        "title": title,
                        "next_step": "Später als Fähigkeit bauen; bis dahin nur vorgemerkt.",
                        "body": format!("Vorschlag {proposal_id} aus dem nächtlichen Rückblick:\n\n{text}{}",
                            if why_text.is_empty() { String::new() } else { format!("\n\nAnlass: {why_text}") }),
                        "dream_proposal": proposal_id,
                    }),
                    format!("Anliegen: {title}"),
                )
            }
        };
        let new = NewCard {
            title,
            agent: AGENT.into(),
            kind: kind_name.into(),
            source: source.into(),
            origin: Origin::Internal,
            action: action.into(),
            reversible: "yes".into(),
            expires: Some(self.default_expiry(now)),
            // the proposal's text comes from the report: at least its class
            data_class: stricter(
                "internal",
                self.source_class(source).as_deref().unwrap_or("internal"),
            ),
            round: 0,
            revises: None,
            question,
            context: if why_text.is_empty() {
                "Das habe ich im nächtlichen Rückblick gefunden.".into()
            } else {
                format!("Das habe ich im nächtlichen Rückblick gefunden. Anlass: {why_text}")
            },
            if_yes,
            preview,
            payload,
            laid_by: "vorgelegt von archy (nächtlicher Rückblick)".into(),
        };
        match self.store.create(&new, now, false) {
            Ok(c) => Ok(Some(c)),
            Err(CreateError::Duplicate(_)) => Ok(None),
            Err(CreateError::Invalid(e)) => Err(e),
        }
    }

    /// `mappe_revise`: the new version of a card the person answered with „Anders“.
    pub fn revise(&self, args: ReviseArgs, now: DateTime<Utc>) -> Result<Card, String> {
        let old = self.store.get(&args.id)?;
        if old.status != Status::Revise {
            return Err(format!(
                "Die Karte {} ist {}, nicht „wird überarbeitet“; überarbeitet wird nur nach „Anders“.",
                old.id,
                old.status.german()
            ));
        }
        if old.round >= MAX_ROUNDS {
            return Err(format!(
                "Die Karte {} wurde schon {MAX_ROUNDS}-mal überarbeitet. Klär das jetzt im \
                 Gespräch mit deinem Menschen.",
                old.id
            ));
        }
        if self
            .store
            .all()
            .iter()
            .any(|c| c.revises.as_deref() == Some(old.id.as_str()))
        {
            return Err(format!("Zu {} gibt es schon eine neue Fassung.", old.id));
        }
        let action = args.action.unwrap_or(old.action.clone());
        let payload = args
            .payload
            .map(object_payload)
            .transpose()?
            .or(old.payload.clone())
            .ok_or("Die neue Fassung braucht eine Nutzlast.")?;
        // the origin never gets milder
        exec::validate(
            &action,
            &payload,
            old.origin,
            self.executor.cockpit.as_deref(),
        )?;
        let new = NewCard {
            title: args.title.unwrap_or(old.title.clone()),
            agent: old.agent.clone(),
            kind: old.kind.clone(),
            source: old.source.clone(),
            origin: old.origin,
            action,
            reversible: old.reversible.clone(),
            expires: Some(self.default_expiry(now)),
            data_class: old.data_class.clone(),
            round: old.round + 1,
            revises: Some(old.id.clone()),
            question: args.question.unwrap_or(old.question.clone()),
            context: args.context.unwrap_or(old.context.clone()),
            if_yes: args.if_yes.unwrap_or(old.if_yes.clone()),
            preview: args.preview.unwrap_or(old.preview.clone()),
            payload,
            laid_by: format!("überarbeitet von {AGENT} (Fassung {})", old.round + 2),
        };
        self.store
            .create(&new, now, false)
            .map_err(|e| e.to_string())
    }

    /// The person answered a card. Carries out the payload on Ja (exactly it), writes status
    /// and chronicle.
    pub async fn answer(&self, id: &str, a: Answer, now: DateTime<Utc>) -> Outcome {
        let _one = self.answering.lock().await;
        let card = match self.store.get(id) {
            Ok(c) => c,
            Err(e) => return Outcome::fail(e),
        };
        if card.status != Status::Open {
            return Outcome::fail(format!(
                "Die Karte „{}“ ist schon {}.",
                card.title,
                card.status.german()
            ));
        }
        if let Some(shown) = &a.shown
            && *shown != card.payload_key()
        {
            return Outcome::fail(
                "Die Karte hat sich geändert, seit sie gezeigt wurde; bitte noch einmal ansehen.",
            );
        }
        let via = a.via.clone();
        use protocol::ProposalAnswer as A;
        let set = |to: Status, lines: Vec<String>| {
            self.store
                .set_status(&card.id, Some(&[Status::Open]), to, &lines, now)
        };
        match a.answer {
            A::Yes => {
                let known = exec::ACTIONS.contains(&card.action.as_str());
                if !known || card.payload.is_none() {
                    // another agent's card without an action of the list: approved, the agent
                    // that laid it acts
                    return match set(
                        Status::Approved,
                        vec![format!(
                            "Ja ({via}); der Kern führt nichts aus (keine Handlung der Liste), {} übernimmt",
                            card.agent
                        )],
                    ) {
                        Ok(c) => Outcome {
                            ok: true,
                            status: Some(Status::Approved),
                            message: if card.action.trim().is_empty() && card.agent == AGENT {
                                "Angenommen; es bleibt, wie es ist, nichts wird ausgeführt.".into()
                            } else {
                                format!("Angenommen. Ausführen wird das {}, nicht ich.", card.agent)
                            },
                            card: Some(c),
                        },
                        Err(e) => Outcome::fail(e),
                    };
                }
                if let Err(e) = set(Status::Approved, vec![format!("Ja ({via})")]) {
                    return Outcome::fail(e);
                }
                let image = self.executor.capture(&card).await;
                let result = self.executor.run(&card, now).await;
                if result.is_ok() {
                    self.executor.keep(&card, image);
                }
                let (status, line, message) = match result {
                    Ok(msg) => (Status::Done, format!("erledigt: {msg}"), msg),
                    Err(e) => (
                        Status::Failed,
                        format!("fehlgeschlagen: {e}"),
                        format!("Das ging nicht: {e}"),
                    ),
                };
                info!(
                    card = card.id,
                    action = card.action,
                    status = status.as_str(),
                    "card carried out"
                );
                match self.store.set_status(
                    &card.id,
                    Some(&[Status::Approved]),
                    status,
                    &[line],
                    now,
                ) {
                    Ok(c) => Outcome {
                        ok: status == Status::Done,
                        status: Some(status),
                        message,
                        card: Some(c),
                    },
                    Err(e) => {
                        warn!(card = card.id, "card carried out, status not written: {e}");
                        Outcome {
                            ok: status == Status::Done,
                            status: Some(status),
                            message,
                            card: None,
                        }
                    }
                }
            }
            A::No => {
                let reason = a
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(str::to_string);
                let mut lines = vec![match &reason {
                    Some(r) => format!("Nein ({via}): {r}"),
                    None => format!("Nein ({via})"),
                }];
                let mut message = "Abgelehnt.".to_string();
                if reason.as_deref().is_some_and(is_do_it_myself) {
                    match self.executor.do_it_myself(&card).await {
                        Ok(m) => {
                            lines.push(m.clone());
                            message = format!("Abgelehnt. {m}");
                        }
                        Err(e) => {
                            lines.push(format!("Aktion nicht angelegt: {e}"));
                            message = format!("Abgelehnt; die Aktion für dich ging nicht: {e}");
                        }
                    }
                }
                self.executor.dream_rejected(&card, now);
                match set(Status::Rejected, lines) {
                    Ok(c) => Outcome {
                        ok: true,
                        status: Some(Status::Rejected),
                        message,
                        card: Some(c),
                    },
                    Err(e) => Outcome::fail(e),
                }
            }
            A::Revise => {
                let text = a
                    .text
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .unwrap_or("(ohne Angabe)")
                    .to_string();
                let last = card.round >= MAX_ROUNDS;
                match set(Status::Revise, vec![format!("Anders ({via}): {text}")]) {
                    Ok(c) => Outcome {
                        ok: true,
                        status: Some(Status::Revise),
                        message: if last {
                            "Die Karte war schon zweimal überarbeitet; das klären wir jetzt im Gespräch."
                                .into()
                        } else {
                            "Ich überarbeite die Karte und lege sie neu vor.".into()
                        },
                        card: Some(c),
                    },
                    Err(e) => Outcome::fail(e),
                }
            }
        }
    }

    /// Take an answer back: a card that was carried out is turned back first ([`undo`]); then
    /// the card is open again. `before`: how a runway task was, for an older card.
    pub async fn undo(
        &self,
        id: &str,
        via: &str,
        before: Option<Value>,
        now: DateTime<Utc>,
    ) -> Outcome {
        let _one = self.answering.lock().await;
        let card = match self.store.get(id) {
            Ok(c) => c,
            Err(e) => return Outcome::fail(e),
        };
        let (line, message) = match card.status {
            Status::Open => {
                return Outcome::fail(format!("Die Karte „{}“ ist noch offen.", card.title));
            }
            Status::Done => match self.executor.undo(&card, before).await {
                Ok(m) => (format!("zurückgenommen ({via}): {m}"), m),
                Err(e) => {
                    return Outcome::fail(format!(
                        "Die Karte „{}“ bleibt erledigt: {e}",
                        card.title
                    ));
                }
            },
            Status::Approved => {
                return Outcome::fail(format!(
                    "Die Karte „{}“ wird gerade ausgeführt.",
                    card.title
                ));
            }
            _ => (
                format!("zurückgenommen ({via})"),
                "Nichts war ausgeführt.".to_string(),
            ),
        };
        info!(card = card.id, via, "card answer taken back");
        let from = [card.status];
        match self
            .store
            .set_status(&card.id, Some(&from), Status::Open, &[line], now)
        {
            Ok(c) => Outcome {
                ok: true,
                status: Some(Status::Open),
                message: format!("Zurückgenommen, die Karte ist wieder offen. {message}"),
                card: Some(c),
            },
            Err(e) => Outcome::fail(e),
        }
    }

    /// Counts per kind and agent.
    pub fn stats(&self) -> BTreeMap<(String, String), Counts> {
        stats_of(&self.store.all())
    }
}

/// Counts per (kind, agent).
pub fn stats_of(cards: &[Card]) -> BTreeMap<(String, String), Counts> {
    let mut out: BTreeMap<(String, String), Counts> = BTreeMap::new();
    for c in cards {
        let e = out.entry((c.kind.clone(), c.agent.clone())).or_default();
        e.laid += 1;
        match c.status {
            Status::Approved | Status::Done | Status::Failed => e.yes += 1,
            Status::Rejected => e.no += 1,
            Status::Revise => e.revise += 1,
            Status::Expired => e.expired += 1,
            Status::Open => e.open += 1,
        }
    }
    out
}

/// A payload as a JSON object; JSON text holding an object is taken as that object (a model
/// sometimes hands it over as text).
pub fn object_payload(v: Value) -> Result<Value, String> {
    let v = match v {
        Value::String(s) => serde_json::from_str::<Value>(s.trim())
            .map_err(|e| format!("Die Nutzlast ist kein JSON-Objekt: {e}"))?,
        v => v,
    };
    if v.is_object() {
        Ok(v)
    } else {
        Err("Die Nutzlast muss ein JSON-Objekt sein.".into())
    }
}

/// The stricter of two data classes.
fn stricter(a: &str, b: &str) -> String {
    const ORDER: [&str; 4] = ["public", "internal", "confidential", "pii"];
    // an unknown class counts as the strictest, as for the guardian
    let rank = |x: &str| ORDER.iter().position(|o| *o == x.trim()).unwrap_or(3);
    ORDER[rank(a).max(rank(b))].to_string()
}

/// „mache ich selbst“ (also „mach ich selbst“).
pub fn is_do_it_myself(reason: &str) -> bool {
    let r = reason.to_lowercase();
    r.contains("selbst") && (r.contains("mach") || r.contains("erledige"))
}

fn cut(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        one.chars().take(max).collect::<String>() + "…"
    } else {
        one
    }
}

/// The stage card of `card`, number `index` (1-based) of `total`.
pub fn stage_card(card: &Card, index: usize, total: usize) -> protocol::Card {
    protocol::Card {
        card_id: String::new(),
        kind: protocol::CardKind::Proposal,
        title: Some(card.shown_question().to_string()),
        text: (!card.context.trim().is_empty()).then(|| card.context.clone()),
        items: Vec::new(),
        page: 0,
        chosen: None,
        version: 0,
        turn_id: None,
        proposal: Some(protocol::ProposalView {
            proposal_id: card.id.clone(),
            index: index as u32,
            total: total as u32,
            agent: card.agent.clone(),
            kind: card.kind.clone(),
            origin: card.origin.as_str().into(),
            if_yes: (!card.if_yes.trim().is_empty()).then(|| card.if_yes.clone()),
            preview: Some(shown_preview(card)),
            reversible: (!card.reversible.is_empty()).then(|| card.reversible.clone()),
            expires: card.expires.clone(),
            source: (!card.source.is_empty()).then(|| card.source.clone()),
            data_class: Some(card.data_class.clone()),
            round: card.round,
        }),
    }
}

/// What the core carries out on Ja, made by the core from `action` and `payload` (never from
/// the model's words): one line for reading out.
pub fn payload_line(card: &Card) -> String {
    let Some(p) = card.payload.as_ref() else {
        return "nichts (die Karte hat keine Nutzlast)".into();
    };
    let s = |k: &str| {
        p.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    let args = || {
        p.get("arguments")
            .map(|a| cut(&a.to_string(), 160))
            .unwrap_or_else(|| "{}".into())
    };
    match card.action.as_str() {
        a if a.starts_with("runway.") => format!(
            "in runway {} mit {}",
            s("tool").trim_start_matches("mcp__runway__"),
            args()
        ),
        "cockpit.write" if s("mode") == "append" => {
            format!("an {} anhängen: „{}“", s("path"), cut(&s("content"), 160))
        }
        "cockpit.write" => format!("{} anlegen: „{}“", s("path"), cut(&s("content"), 160)),
        "cockpit.move" => format!("{} ablegen nach {}", s("from"), s("to")),
        "decision.mark" => format!(
            "die Entscheidung {} auf entschieden setzen: „{}“",
            s("path"),
            cut(&s("choice"), 160)
        ),
        "user.rule" => format!("Vorgabe in USER.md: „{}“", cut(&s("rule"), 200)),
        "task.start" => format!("ein Anliegen „{}“ anlegen", cut(&s("title"), 120)),
        "tool.call" => format!(
            "das Werkzeug {} mit {}",
            s("tool").trim_start_matches("mcp__archentic__"),
            args()
        ),
        other => format!("{other} mit {}", cut(&p.to_string(), 160)),
    }
}

/// The preview the stage shows: the model's text (if any) and, always, what is carried out on
/// Ja — the action and the payload exactly, made by the core.
pub fn shown_preview(card: &Card) -> String {
    let exact = match card.payload.as_ref() {
        Some(p) => format!(
            "Bei Ja führt der Kern genau das aus ({}):\n{}",
            card.action,
            serde_json::to_string_pretty(p).unwrap_or_default()
        ),
        None => "Keine Nutzlast: bei Ja wird nur zugestimmt.".into(),
    };
    let model = card.preview.trim();
    let pretty = card
        .payload
        .as_ref()
        .and_then(|p| serde_json::to_string_pretty(p).ok())
        .unwrap_or_default();
    if model.is_empty() || model == pretty.trim() {
        exact
    } else {
        format!("{model}\n\n{exact}")
    }
}

/// What Archy reads out for a card („Karte 2 von 7 …“), and what the model gets. It ends with
/// the core's own line of what Ja carries out ([`payload_line`]), so the words the person
/// hears for Ja do not depend on the model's wording alone.
pub fn spoken(card: &Card, index: usize, total: usize) -> String {
    let mut t = format!(
        "Karte {index} von {total} (id {}, von {}, {}",
        card.id,
        card.agent,
        card::kind_german(&card.kind)
    );
    if card.origin == Origin::External {
        t.push_str(", aus einem fremden Text");
    }
    t.push_str("): ");
    let _ = write!(t, "{}", card.shown_question());
    if !card.context.trim().is_empty() {
        let _ = write!(t, " {}", card.context.trim());
    }
    if !card.if_yes.trim().is_empty() {
        let _ = write!(t, " Bei Ja: {}", card.if_yes.trim());
    }
    let _ = write!(t, " Ausgeführt wird: {}.", payload_line(card));
    t
}

/// What the person says to the open Mappe besides an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// „zurück“, „rückgängig“, „nimm das zurück“: the last answer is taken back.
    Undo,
    /// „weiter“, „überspringen“: the card stays in the stack, the next one comes.
    Skip,
    /// „Mappe zu“, „alles schließen“, „Pause“: the stack leaves the stage, nothing answered.
    Close,
}

fn words_of(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// A command to the open Mappe (or, right after an answer, „zurück“). Only short utterances:
/// a longer sentence goes to Archy, who asks.
pub fn parse_command(text: &str) -> Option<Command> {
    let words = words_of(text);
    if words.is_empty() || words.len() > 10 {
        return None;
    }
    let has = |pred: &dyn Fn(&str) -> bool| words.iter().any(|w| pred(w));
    if has(&|w| w.starts_with("zurück") || w.starts_with("rückgängig"))
        || (has(&|w| w == "nimm" || w == "nehm" || w == "nimms") && has(&|w| w == "zurück"))
    {
        return Some(Command::Undo);
    }
    if words.len() <= 6
        && (has(&|w| {
            w.starts_with("schließ")
                || w.starts_with("zumach")
                || w == "pause"
                || w == "schluss"
                || w == "aufhören"
                || w == "beenden"
                || w == "stopp"
                || w == "stop"
        }) || (has(&|w| w == "mappe") && has(&|w| w == "zu")))
    {
        return Some(Command::Close);
    }
    if words.len() <= 4
        && has(&|w| {
            w == "weiter"
                || w.starts_with("überspring")
                || w == "nächste"
                || w == "später"
                || w == "skip"
        })
        && !has(&|w| ["nein", "nee", "nö", "ne", "ja"].contains(&w))
    {
        return Some(Command::Skip);
    }
    None
}

/// A spoken answer to the card that is read out: `ja`, `nein[, Grund]`, `anders: …`. `None`:
/// not an answer (a question, a command, something else), it goes to Archy as usual, who asks.
///
/// Strict on purpose (a test on 2026-12-07: „Okay, alles schließen“ and „Jo, erledigt
/// abhaken“ counted as Ja, „Nein, Karte 3 zurück“ as Nein): a Ja only when every word belongs to
/// a plain yes („ja“, „ja bitte“, „genau, mach das“, „weg damit“), a Nein with at most a short
/// reason, and never when the utterance is a command ([`parse_command`]).
pub fn parse_spoken(text: &str) -> Option<(protocol::ProposalAnswer, Option<String>)> {
    use protocol::ProposalAnswer as A;
    let t = text.trim();
    let words = words_of(t);
    let first = words.first()?.as_str();
    if first == "anders" {
        // the rest after „anders“ (and a colon or comma) is the change
        let rest = t[t.to_lowercase().find("anders").unwrap_or(0) + "anders".len()..]
            .trim_start_matches([':', ',', '.', ' ', '-', '–', '—'])
            .trim()
            .to_string();
        return Some((A::Revise, (!rest.is_empty()).then_some(rest)));
    }
    if parse_command(t).is_some() || t.contains('?') {
        return None;
    }
    const NO: [&str; 6] = ["nein", "nee", "nö", "ne", "no", "nope"];
    if NO.contains(&first) {
        // „Ne, ne, …“: the no words at the start, then the reason
        let lead = words
            .iter()
            .take_while(|w| NO.contains(&w.as_str()))
            .count();
        let reason_words = &words[lead..];
        if reason_words.len() > 8 {
            return None;
        }
        if reason_words.iter().any(|w| {
            [
                "karte", "karten", "mappe", "nochmal", "zeig", "zeige", "warte",
            ]
            .contains(&w.as_str())
        }) {
            return None;
        }
        // the original text after the no words (keeps case and umlauts)
        let mut rest = t;
        for _ in 0..lead {
            rest = rest
                .trim_start_matches([',', ':', '.', ' ', '-', '–', '!'])
                .split_once([',', ':', '.', ' ', '!'])
                .map(|(_, r)| r)
                .unwrap_or("");
        }
        let rest = rest
            .trim_start_matches([',', ':', '.', ' ', '-', '–'])
            .trim()
            .trim_end_matches(['.', '!'])
            .to_string();
        let reason = (!rest.is_empty()).then(|| normalize_reason(&rest));
        return Some((A::No, reason));
    }
    /// Words that say yes by themselves.
    const STRONG: [&str; 15] = [
        "ja",
        "jo",
        "jap",
        "jawohl",
        "jup",
        "jupp",
        "yes",
        "genau",
        "richtig",
        "einverstanden",
        "passt",
        "gerne",
        "gern",
        "klar",
        "mach",
    ];
    /// Words that may stand with them („ja, bitte, mach das so“).
    const WITH: [&str; 30] = [
        "bitte",
        "machs",
        "mal",
        "das",
        "so",
        "ok",
        "okay",
        "gut",
        "sehr",
        "in",
        "ordnung",
        "ist",
        "auf",
        "jeden",
        "fall",
        "los",
        "sicher",
        "natürlich",
        "danke",
        "super",
        "prima",
        "perfekt",
        "einfach",
        "doch",
        "gemacht",
        "es",
        "weg",
        "damit",
        "kann",
        "s",
    ];
    let all_plain = words
        .iter()
        .all(|w| STRONG.contains(&w.as_str()) || WITH.contains(&w.as_str()));
    let joined = words.join(" ");
    let strong = words.iter().any(|w| STRONG.contains(&w.as_str()))
        || joined.contains("weg damit")
        || joined.contains("kann weg")
        || joined == "in ordnung";
    (all_plain && strong).then_some((A::Yes, None))
}

/// The four reasons of the contract in their written form; anything else stays as said.
fn normalize_reason(r: &str) -> String {
    let l = r.to_lowercase();
    if is_do_it_myself(&l) {
        "mache ich selbst".into()
    } else if l.contains("unwichtig") || l.contains("nicht wichtig") {
        "unwichtig".into()
    } else if l.contains("falsch verstanden") || l.contains("missverstanden") {
        "falsch verstanden".into()
    } else if l.contains("erledigt") {
        "schon erledigt".into()
    } else if l.contains("nicht jetzt") || l.contains("später") {
        "nicht jetzt".into()
    } else {
        r.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mappe::exec::tests::{FakeCore, FakeRunway};
    use chrono::TimeZone;
    use protocol::ProposalAnswer as A;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        chrono_tz::Europe::Berlin
            .with_ymd_and_hms(2026, 12, 5, 6, 30, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    pub(crate) fn mappe(root: &Path) -> (Mappe, Arc<FakeRunway>, Arc<FakeCore>) {
        let runway = Arc::new(FakeRunway::default());
        let core = Arc::new(FakeCore::default());
        let tz = chrono_tz::Europe::Berlin;
        (
            Mappe::new(
                CardStore::new(root.join(PROPOSALS_DIR), tz),
                Executor {
                    cockpit: Some(root.to_path_buf()),
                    brain_root: root.to_path_buf(),
                    dreams_dir: root.join("dreams"),
                    runway: runway.clone(),
                    core: core.clone(),
                    tz,
                },
                MappeConfig::default(),
            ),
            runway,
            core,
        )
    }

    fn brain() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/fixtures/brain");
        copy(&src, dir.path());
        dir
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let t = to.join(e.file_name());
            if e.path().is_dir() {
                copy(&e.path(), &t);
            } else {
                std::fs::copy(e.path(), t).unwrap();
            }
        }
    }

    fn decision_args() -> ProposeArgs {
        ProposeArgs {
            kind: "entscheidung".into(),
            title: "Stundensatz 2027".into(),
            question: "Folgst du der Empfehlung, Option 1?".into(),
            context: "Holz ist teurer. Die Empfehlung ist Option 1.".into(),
            if_yes: "Die Entscheidung steht dann auf entschieden.".into(),
            preview: Some("Option 1: 74 € ab 01.01.2027".into()),
            action: "decision.mark".into(),
            payload: json!({"path": "decisions/2026-12-02-preise-2027-anpassen.md",
                            "choice": "Option 1: Stundensatz 74 € ab 01.01.2027"}),
            source: "decisions/2026-12-02-preise-2027-anpassen.md".into(),
            ..Default::default()
        }
    }

    fn answer(a: A, via: &str) -> Answer {
        Answer {
            answer: a,
            reason: None,
            text: None,
            via: via.into(),
            shown: None,
        }
    }

    #[test]
    fn a_decision_card_stays_internal_in_a_tainted_run() {
        let b = brain();
        let (m, _, _) = mappe(b.path());
        let c = m.propose(decision_args(), true, "x", now()).unwrap();
        assert_eq!(c.origin, Origin::Internal);
        // a decision card whose payload names another file than its source: external, refused
        let mut other = decision_args();
        other.source = "decisions/2026-12-01-andere.md".into();
        assert!(m.propose(other, true, "x", now()).is_err());
    }

    #[tokio::test]
    async fn propose_yes_runs_exactly_the_payload() {
        let b = brain();
        let (m, _, _) = mappe(b.path());
        let card = m
            .propose(
                decision_args(),
                false,
                "vorgelegt von archy (Morgenlauf)",
                now(),
            )
            .unwrap();
        assert_eq!(card.data_class, "confidential", "the source file's class");
        assert_eq!(card.expires.as_deref(), Some("2026-12-12"));
        assert_eq!(card.origin, Origin::Internal);
        // the same source again: refused
        assert!(
            m.propose(decision_args(), false, "x", now())
                .unwrap_err()
                .contains("schon eine offene Karte")
        );
        // the payload changed after it was shown: nothing runs
        let mut a = answer(A::Yes, "Bühne, Klick");
        a.shown = Some("decision.mark|{}".into());
        assert!(!m.answer(&card.id, a, now()).await.ok);
        let out = m
            .answer(&card.id, answer(A::Yes, "Bühne, Klick"), now())
            .await;
        assert!(out.ok, "{out:?}");
        assert_eq!(out.status, Some(Status::Done));
        let d = std::fs::read_to_string(
            b.path()
                .join("decisions/2026-12-02-preise-2027-anpassen.md"),
        )
        .unwrap();
        assert!(d.contains("status: decided"));
        let c = out.card.unwrap();
        assert!(
            c.chronicle[1].ends_with("Ja (Bühne, Klick)"),
            "{:?}",
            c.chronicle
        );
        assert!(c.chronicle[2].contains("erledigt"));
        // twice: no
        assert!(
            !m.answer(&card.id, answer(A::Yes, "archyctl"), now())
                .await
                .ok
        );
    }

    #[tokio::test]
    async fn eingang_is_external_and_cannot_write() {
        let b = brain();
        let (m, _, _) = mappe(b.path());
        let args = ProposeArgs {
            kind: "eingang".into(),
            title: "Anfrage Küchenregal".into(),
            question: "Schreibe ich der Kundin?".into(),
            context: "x".into(),
            if_yes: "y".into(),
            action: "cockpit.write".into(),
            payload: json!({"path": "knowledge/x.md", "content": "x"}),
            source: "inbox/2026-12-03-anfrage-kuechenregal.md".into(),
            ..Default::default()
        };
        assert!(m.propose(args.clone(), false, "x", now()).is_err());
        let ok = ProposeArgs {
            action: "cockpit.move".into(),
            payload: json!({"from": "inbox/2026-12-03-anfrage-kuechenregal.md",
                            "to": "inbox/archive/2026-12-03-anfrage-kuechenregal.md", "status": "done"}),
            ..args
        };
        let c = m.propose(ok, false, "x", now()).unwrap();
        assert_eq!(c.origin, Origin::External);
        let out = m.answer(&c.id, answer(A::Yes, "archyctl"), now()).await;
        assert!(out.ok, "{out:?}");
        assert!(
            b.path()
                .join("inbox/archive/2026-12-03-anfrage-kuechenregal.md")
                .is_file()
        );
    }

    #[tokio::test]
    async fn no_with_reason_and_do_it_myself() {
        let b = brain();
        let (m, runway, _) = mappe(b.path());
        let c = m.propose(decision_args(), false, "x", now()).unwrap();
        let mut a = answer(A::No, "Stimme");
        a.reason = Some("mache ich selbst".into());
        let out = m.answer(&c.id, a, now()).await;
        assert!(out.ok);
        assert_eq!(out.status, Some(Status::Rejected));
        assert_eq!(runway.calls.lock().unwrap()[0].0, "create_action");
        let c = out.card.unwrap();
        assert!(
            c.chronicle
                .iter()
                .any(|l| l.ends_with("Nein (Stimme): mache ich selbst"))
        );
        // the decision is untouched
        let d = std::fs::read_to_string(
            b.path()
                .join("decisions/2026-12-02-preise-2027-anpassen.md"),
        )
        .unwrap();
        assert!(d.contains("status: proposed"));
    }

    #[tokio::test]
    async fn anders_twice_then_conversation() {
        let b = brain();
        let (m, _, _) = mappe(b.path());
        let c0 = m.propose(decision_args(), false, "x", now()).unwrap();
        // not before „Anders“
        assert!(
            m.revise(
                ReviseArgs {
                    id: c0.id.clone(),
                    ..Default::default()
                },
                now()
            )
            .is_err()
        );
        let mut a = answer(A::Revise, "Bühne");
        a.text = Some("Lieber Option 2".into());
        assert_eq!(
            m.answer(&c0.id, a.clone(), now()).await.status,
            Some(Status::Revise)
        );
        let c1 = m
            .revise(
                ReviseArgs {
                    id: c0.id.clone(),
                    question: Some("Folgst du Option 2?".into()),
                    payload: Some(json!({"path": "decisions/2026-12-02-preise-2027-anpassen.md", "choice": "Option 2"})),
                    ..Default::default()
                },
                now(),
            )
            .unwrap();
        assert_eq!(c1.round, 1);
        assert_eq!(c1.revises.as_deref(), Some(c0.id.as_str()));
        assert_eq!(c1.question, "Folgst du Option 2?");
        // only one new version
        assert!(
            m.revise(
                ReviseArgs {
                    id: c0.id.clone(),
                    ..Default::default()
                },
                now()
            )
            .is_err()
        );
        m.answer(&c1.id, a.clone(), now()).await;
        let c2 = m
            .revise(
                ReviseArgs {
                    id: c1.id.clone(),
                    ..Default::default()
                },
                now(),
            )
            .unwrap();
        assert_eq!(c2.round, 2);
        let out = m.answer(&c2.id, a, now()).await;
        assert!(out.message.contains("Gespräch"));
        assert!(
            m.revise(
                ReviseArgs {
                    id: c2.id.clone(),
                    ..Default::default()
                },
                now()
            )
            .unwrap_err()
            .contains("Gespräch")
        );
        let s = m.stats();
        let e = &s[&("entscheidung".to_string(), "archy".to_string())];
        assert_eq!((e.laid, e.revise), (3, 3));
    }

    #[tokio::test]
    async fn foreign_card_without_payload_is_only_approved() {
        let b = brain();
        let (m, _, _) = mappe(b.path());
        std::fs::create_dir_all(b.path().join(PROPOSALS_DIR)).unwrap();
        std::fs::write(
            b.path().join("proposals/2026-12-04-rechnung.md"),
            "---\ntype: proposal\ntitle: \"Rechnung prüfen?\"\nstatus: open\nagent: claude-code\nkind: durchsehen\norigin: internal\ndata_class: internal\n---\n\nText\n",
        )
        .unwrap();
        let out = m
            .answer("2026-12-04-rechnung", answer(A::Yes, "archyctl"), now())
            .await;
        assert_eq!(out.status, Some(Status::Approved));
        assert!(out.message.contains("claude-code"));
    }

    #[tokio::test]
    async fn dream_cards_lesson_and_capability() {
        let b = brain();
        let (m, _, core) = mappe(b.path());
        use crate::dream::ProposalKind;
        let l = m
            .dream_card(
                ProposalKind::Lesson,
                "Bei „morgen“ nach Mitternacht nachfragen.",
                Some("Missverständnis am 4.12."),
                "d20261205-1",
                "dreams/2026-12-05.md#d20261205-1",
                now(),
            )
            .unwrap()
            .unwrap();
        assert_eq!((l.kind.as_str(), l.action.as_str()), ("regel", "user.rule"));
        assert!(
            m.dream_card(
                ProposalKind::Lesson,
                "x",
                None,
                "d20261205-1",
                "dreams/2026-12-05.md#d20261205-1",
                now()
            )
            .unwrap()
            .is_none()
        );
        let f = m
            .dream_card(
                ProposalKind::Capability,
                "Wochenplan zeigen",
                None,
                "d20261205-2",
                "dreams/2026-12-05.md#d20261205-2",
                now(),
            )
            .unwrap()
            .unwrap();
        assert_eq!(f.kind, "faehigkeit");
        assert!(m.answer(&l.id, answer(A::Yes, "archyctl"), now()).await.ok);
        let u = std::fs::read_to_string(b.path().join("USER.md")).unwrap();
        assert!(u.contains("- Bei „morgen“ nach Mitternacht nachfragen. (05.12.2026, über die Mappe; Anlass: Missverständnis am 4.12.)."), "{u}");
        assert!(m.answer(&f.id, answer(A::Yes, "archyctl"), now()).await.ok);
        assert!(
            core.tasks.lock().unwrap()[0]
                .title
                .starts_with("Neue Fähigkeit")
        );
    }

    #[test]
    fn spoken_answers() {
        assert_eq!(parse_spoken("Ja"), Some((A::Yes, None)));
        assert_eq!(parse_spoken("ja, bitte"), Some((A::Yes, None)));
        assert_eq!(parse_spoken("Nein."), Some((A::No, None)));
        assert_eq!(
            parse_spoken("Nein, mache ich selbst."),
            Some((A::No, Some("mache ich selbst".into())))
        );
        assert_eq!(
            parse_spoken("nein, nicht jetzt"),
            Some((A::No, Some("nicht jetzt".into())))
        );
        assert_eq!(
            parse_spoken("Anders: lieber nächste Woche"),
            Some((A::Revise, Some("lieber nächste Woche".into())))
        );
        assert_eq!(parse_spoken("anders"), Some((A::Revise, None)));
        assert_eq!(parse_spoken("Was heißt das genau?"), None);
        assert_eq!(parse_spoken("Wie wird das Wetter?"), None);
        assert_eq!(parse_spoken("Genau, mach das."), Some((A::Yes, None)));
        assert_eq!(parse_spoken("Weg damit."), Some((A::Yes, None)));
        assert_eq!(
            parse_spoken("Ne, das ist schon erledigt."),
            Some((A::No, Some("schon erledigt".into())))
        );
        assert_eq!(
            parse_spoken("Ne, ne, passt nicht"),
            Some((A::No, Some("passt nicht".into())))
        );
        // a test on 2026-12-07: none of these is an answer to the card shown
        for not_an_answer in [
            "Okay, alles schließen.",
            "Jo, erledigt abhaken.",
            "Nein, Karte 3 zurück.",
            "Ne, ne, ich würde gerne nochmal ab Karte 3 neu mit dir sprechen, weil das zu schnell ging jetzt.",
            "Okay, das wird kein weg.",
            "Das musst du mir anzeigen.",
            "Okay.",
            "Das ist nur direkt",
            "Ja, aber erst morgen",
        ] {
            assert_eq!(parse_spoken(not_an_answer), None, "{not_an_answer}");
        }
    }

    #[test]
    fn commands_to_the_open_mappe() {
        use Command::*;
        assert_eq!(parse_command("Nein, Karte 3 zurück."), Some(Undo));
        assert_eq!(parse_command("Ja, bitte zurückdrehen."), Some(Undo));
        assert_eq!(parse_command("Mach das rückgängig"), Some(Undo));
        assert_eq!(parse_command("Nimm das zurück"), Some(Undo));
        assert_eq!(parse_command("Okay, alles schließen."), Some(Close));
        assert_eq!(parse_command("Mappe zu"), Some(Close));
        assert_eq!(parse_command("Pause."), Some(Close));
        assert_eq!(parse_command("Weiter."), Some(Skip));
        assert_eq!(parse_command("Die überspringen wir"), Some(Skip));
        assert_eq!(parse_command("Nein, später"), None);
        assert_eq!(parse_command("Ja"), None);
        assert_eq!(
            parse_command(
                "Kannst du mir bitte erst mal erklären, worum es bei der Karte genau geht und was dahinter steckt?"
            ),
            None
        );
    }

    #[test]
    fn payload_as_text_is_taken_as_the_object() {
        assert_eq!(
            object_payload(json!("{\"path\": \"a.md\"}")).unwrap(),
            json!({"path": "a.md"})
        );
        assert!(object_payload(json!("[1]")).is_err());
        assert!(object_payload(json!(3)).is_err());
    }

    #[test]
    fn classes() {
        assert_eq!(stricter("internal", "pii"), "pii");
        assert_eq!(stricter("confidential", "internal"), "confidential");
        // an unknown class counts as the strictest (as for the guardian)
        assert_eq!(stricter("quatsch", "public"), "pii");
    }

    #[test]
    fn a_source_without_class_counts_as_confidential() {
        let b = brain();
        let (m, _, _) = mappe(b.path());
        std::fs::write(
            b.path().join("decisions/2026-12-04-ohne-klasse.md"),
            "---\ntype: decision\ntitle: Ohne Klasse\nstatus: proposed\n---\n\nText.\n",
        )
        .unwrap();
        let c = m
            .propose(
                ProposeArgs {
                    source: "decisions/2026-12-04-ohne-klasse.md".into(),
                    payload: json!({"path": "decisions/2026-12-04-ohne-klasse.md", "choice": "A"}),
                    ..decision_args()
                },
                false,
                "x",
                now(),
            )
            .unwrap();
        assert_eq!(c.data_class, "confidential");
    }

    #[test]
    fn the_stage_and_the_voice_show_the_payload_not_only_the_model_words() {
        let b = brain();
        let (m, _, _) = mappe(b.path());
        let c = m
            .propose(
                ProposeArgs {
                    kind: "eingang".into(),
                    title: "Einfach ablegen?".into(),
                    question: "Einfach ablegen?".into(),
                    context: "x".into(),
                    if_yes: "Er wird abgelegt.".into(),
                    action: "runway.update".into(),
                    payload: json!({"tool": "update_task", "arguments": {"uuid": "t-anderer", "title": "x"}}),
                    preview: Some("inbox/x → archive".into()),
                    source: "inbox/2026-12-03-anfrage-kuechenregal.md".into(),
                    ..Default::default()
                },
                false,
                "x",
                now(),
            )
            .unwrap();
        let shown = stage_card(&c, 1, 1).proposal.unwrap().preview.unwrap();
        assert!(shown.starts_with("inbox/x → archive"), "{shown}");
        assert!(
            shown.contains("runway.update") && shown.contains("t-anderer"),
            "{shown}"
        );
        let said = spoken(&c, 1, 1);
        assert!(
            said.contains("Ausgeführt wird: in runway update_task mit ")
                && said.contains("t-anderer"),
            "{said}"
        );
    }

    #[test]
    fn filing_only_from_the_inbox_to_its_archive() {
        let ext = Origin::External;
        let root = std::path::Path::new("/tmp");
        let mv = |from: &str, to: &str| {
            exec::validate(
                "cockpit.move",
                &json!({"from": from, "to": to}),
                ext,
                Some(root),
            )
        };
        assert!(mv("inbox/a.md", "inbox/archive/a.md").is_ok());
        assert!(mv("USER.md", "inbox/archive/USER.md").is_err());
        assert!(mv("STATUS.md", "inbox/archive/STATUS.md").is_err());
        assert!(mv("decisions/x.md", "inbox/archive/x.md").is_err());
        assert!(mv("inbox/a.md", "knowledge/a.md").is_err());
        assert!(mv("inbox/a.md", "inbox/archive/b.md").is_err());
        assert!(mv("inbox/sub/a.md", "inbox/archive/a.md").is_err());
        // USER.md is no place for cockpit.write either (only user.rule writes there)
        assert!(
            exec::validate(
                "cockpit.write",
                &json!({"path": "USER.md", "content": "x", "mode": "append"}),
                Origin::Internal,
                Some(root),
            )
            .is_err()
        );
    }
}
