//! Step 8 inside the hub: the Mappe. The cards, their format and the executor are in
//! [`crate::mappe`]; this module wires them to the surfaces, the turns and the guardian.
//!
//! - **Only the person answers.** `mappe_answer` comes from a surface (a click on the stage,
//!   `archyctl mappe answer`); a spoken or typed „ja“, „nein …“, „anders: …“ while the Mappe is
//!   open answers the card that is read out, on the same way as a confirmation of the guardian
//!   (the core takes the answer, not the model). The thinker can send none of these, and no MCP
//!   tool approves a card.
//! - **The guardian's fourth answer, `propose`:** a background or dream run that wants a call
//!   the guardian would ask about (outside, grey zone) gets a card with exactly that call when
//!   the call fits an action of the list (runway, a module tool); the run is told it lies in the
//!   Mappe. On Ja the call runs through the guardian again, with the card as the person's yes
//!   (never-list and snapshots as always).
//! - **The stack on the stage:** one card of kind `proposal` at a time („Karte 2 von 7“); after
//!   an answer the next. Archy reads it out (skill `archy:mappe`).
//! - **The morning run:** `mappe_command {action: morning}` (timer `archentic-morning.timer`):
//!   expired cards are marked, the cockpit's waiting decisions and inbox files are collected and
//!   a background run lays cards down. Afterwards one low notice: „Sieben Karten liegen in der
//!   Mappe.“ Archy never announces the Mappe otherwise.

use std::path::Path;

use chrono::{DateTime, Utc};
use protocol::{MappeAction, NoticePriority, ProposalAnswer};
use serde_json::Value;

use super::*;
use crate::limits::{self, LimitHit, Tell};
use crate::mappe::{self, Answer, Card, Mappe, ProposeArgs, ReviseArgs, ShowArgs};

/// The open Mappe closes by itself after this long without an answer (a later „ja“ is no card
/// answer any more).
pub const MAPPE_IDLE: Duration = Duration::from_secs(15 * 60);
/// „zurück“ after the Mappe was closed takes the last answer back within this time.
const UNDO_WINDOW: Duration = Duration::from_secs(10 * 60);
/// A card's yes for a tool call is matched to the call within this time.
const APPROVAL_TTL: Duration = Duration::from_secs(60);

/// A Mappe tool of the core's MCP endpoint, applied by the hub.
#[derive(Debug, Clone)]
pub enum MappeOp {
    /// `mappe_list`: the open cards.
    List,
    /// `mappe_show(id)`.
    Show(ShowArgs),
    /// `mappe_open`: the stack on the stage, the first card for reading out.
    Open,
    /// `mappe_propose(…)`: a new card (morning run, conversation).
    Propose(ProposeArgs),
    /// `mappe_revise(…)`: the new version after „Anders“.
    Revise(ReviseArgs),
}

/// The open stack.
#[derive(Debug, Clone)]
pub(super) struct MappeView {
    /// The card shown (and read out) now.
    pub current: String,
    /// Its payload key as shown (what runs on Ja must be what was shown).
    pub key: String,
    /// Its title, for the turn after a spoken answer.
    pub title: String,
    /// Cards answered since the stack was opened (for „Karte 2 von 7“).
    pub answered: u32,
    pub last: Instant,
    /// The card answered last while the stack is open („zurück“ takes it back).
    pub last_answered: Option<String>,
    /// Cards put aside with „weiter“ (they stay open; the stack shows them last).
    pub skipped: Vec<String>,
}

/// An answer being carried out.
#[derive(Debug)]
pub(super) struct PendingAnswer {
    /// Who gets `mappe_reply`.
    client: Option<ClientId>,
    /// A spoken or typed answer: its turn waits until the card is carried out.
    turn: Option<Turn>,
    card_id: String,
    title: String,
    answer: ProposalAnswer,
    text: Option<String>,
    /// Taking an answer back, not answering.
    undo: bool,
}

/// A card's yes for exactly this call.
#[derive(Debug)]
struct Approval {
    tool: String,
    input: Value,
    card: String,
    at: Instant,
}

/// The Mappe's state in the hub.
#[derive(Default)]
pub(super) struct MappeState {
    pub mappe: Option<Arc<Mappe>>,
    pub view: Option<MappeView>,
    /// The turn id of the running morning run.
    pub morning: Option<String>,
    approvals: VecDeque<Approval>,
    pending: HashMap<u64, PendingAnswer>,
    next: u64,
    /// The cards folder: no model writes there with its file tools.
    pub floor: Option<crate::lanes::Floor>,
    /// A card answered with „Anders“ whose new version goes on the stage when it comes.
    awaiting: Option<String>,
    /// The morning notice not yet told: a newer one replaces it (one line, never two).
    morning_notice: Option<String>,
    /// The card answered last, and when („zurück“ shortly after the stack was closed).
    last_answer: Option<(String, Instant)>,
}

/// The action and payload of a card for a call the guardian would ask about, if it fits the
/// fixed list: a runway tool (`runway.*`) or a tool of a module (`tool.call`).
pub fn card_action(tool: &str, input: &Value) -> Option<(String, Value)> {
    let arguments = if input.is_object() {
        input.clone()
    } else {
        Value::Object(Default::default())
    };
    if let Some(name) = tool.strip_prefix("mcp__runway__") {
        let n = name.to_lowercase();
        let action = if ["delete", "remove", "purge", "destroy"]
            .iter()
            .any(|w| n.contains(w))
        {
            return None;
        } else if ["add", "create", "new", "capture"]
            .iter()
            .any(|w| n.contains(w))
        {
            "runway.create"
        } else if ["complete", "done", "finish"].iter().any(|w| n.contains(w)) {
            "runway.complete"
        } else if ["move", "assign", "project", "file", "clarify"]
            .iter()
            .any(|w| n.contains(w))
        {
            "runway.file"
        } else {
            "runway.update"
        };
        return Some((
            action.into(),
            serde_json::json!({ "tool": name, "arguments": arguments }),
        ));
    }
    if let Some(name) = tool.strip_prefix("mcp__archentic__")
        && !crate::risk::CORE_TOOLS.contains(&name)
    {
        // a module's tool (the core's own never need the person)
        return Some((
            "tool.call".into(),
            serde_json::json!({ "tool": tool, "arguments": arguments }),
        ));
    }
    None
}

impl Hub {
    /// Step 8: the Mappe of this core (cards, executor).
    pub fn with_mappe(mut self, mappe: Arc<Mappe>) -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
        let dir = mappe.store.dir().to_path_buf();
        self.mappe.floor = Some(crate::lanes::Floor::default().protect(&home, &[dir.as_path()]));
        self.mappe.mappe = Some(mappe);
        self
    }

    fn mappe_now(&self) -> DateTime<Utc> {
        self.agenda_now()
    }

    /// A file tool or a changing command of the model that would write a card file: denied in
    /// every lane (cards are written by the core and other agents, never by Archy's tools).
    pub(super) fn writes_cards(
        &self,
        tool: &str,
        input: &Value,
        cwd: Option<&str>,
        a: &Assessment,
    ) -> bool {
        let Some(floor) = &self.mappe.floor else {
            return false;
        };
        let changes = matches!(a.risk, Risk::Change | Risk::Final);
        let writes = crate::risk::FILE_WRITE_TOOLS.contains(&tool) || (tool == "Bash" && changes);
        writes && floor.at(cwd).protected_target(tool, input).is_some()
    }

    /// A card's yes for this call, taken (once).
    pub(super) fn take_card_approval(&mut self, tool: &str, input: &Value) -> Option<String> {
        let a = &mut self.mappe.approvals;
        a.retain(|x| x.at.elapsed() < APPROVAL_TTL);
        let pos = a.iter().position(|x| x.tool == tool && x.input == *input)?;
        a.remove(pos).map(|x| x.card)
    }

    pub(super) fn add_card_approval(&mut self, tool: String, input: Value, card: String) {
        self.mappe.approvals.push_back(Approval {
            tool,
            input,
            card,
            at: Instant::now(),
        });
        while self.mappe.approvals.len() > 32 {
            self.mappe.approvals.pop_front();
        }
    }

    /// Did the run with this turn id read foreign text? (Step 8d keeps that per run, see
    /// [`crate::taint`].) A card of such a run is `origin: external`: only `runway.*` and filing.
    pub(super) fn run_tainted(&self, turn_id: &str) -> bool {
        self.run_is_tainted(turn_id)
    }

    /// The guardian's `propose` for a call of a background or dream run that would need the
    /// person: a card with exactly this call. `Some((reason, message))` if it lies in the Mappe
    /// (new or already), `None` if it does not fit the list (then it is denied as before).
    pub(super) fn propose_instead(
        &mut self,
        lane: Lane,
        tool: &str,
        input: &Value,
        a: &Assessment,
        turn_id: &str,
        request_id: Option<&str>,
    ) -> Option<(String, String)> {
        let mappe = self.mappe.mappe.clone()?;
        let (action, payload) = card_action(tool, input)?;
        let request = request_id.and_then(|id| self.agenda.requests.get(id).ok());
        let place = if self.mappe.morning.as_deref() == Some(turn_id) {
            "Im Morgenlauf".to_string()
        } else if lane == Lane::Dream {
            "Im nächtlichen Rückblick".to_string()
        } else if let Some(r) = &request {
            format!("Beim Anliegen „{}“ im Hintergrund", r.header.title)
        } else {
            "Im Hintergrund".to_string()
        };
        let source = match request_id {
            Some(id) => format!("requests/{id}"),
            None => format!(
                "lauf/{}/{}",
                crate::lanes::lane_name(lane),
                turn_id.chars().take(8).collect::<String>()
            ),
        };
        let shown = match tool.strip_prefix("mcp__") {
            Some(rest) => rest.replace("__", " "),
            None => tool.to_string(),
        };
        let question = a
            .question
            .clone()
            .unwrap_or_else(|| format!("Darf ich {shown} ausführen?"));
        let tainted = self.run_tainted(turn_id);
        let now = self.mappe_now();
        match mappe.guardian_card(
            &action, payload, &question, &shown, &place, &source, tainted, now,
        ) {
            Ok(Ok(card)) => {
                self.mappe_refresh_total();
                Some((
                    format!(
                        "propose: card {} ({action}) instead of a no; {}",
                        card.id, a.reason
                    ),
                    mappe::PROPOSED.replace("{id}", &card.id),
                ))
            }
            Ok(Err(id)) => Some((
                format!("propose: already in the Mappe as {id}; {}", a.reason),
                mappe::ALREADY_PROPOSED.replace("{id}", &id),
            )),
            Err(e) => {
                warn!(tool, "no card for this call: {e}");
                None
            }
        }
    }

    /// A Mappe tool of the core's MCP endpoint.
    pub(super) fn on_mappe_op(
        &mut self,
        op: MappeOp,
        lane: Option<Lane>,
        run: Option<String>,
    ) -> Result<String, String> {
        let mappe = self
            .mappe
            .mappe
            .clone()
            .ok_or("Die Mappe gibt es in diesem Kern nicht.")?;
        let lane = lane.unwrap_or(Lane::Main);
        let now = self.mappe_now();
        // step 8a: a card is data of its class; a run sees only what the guardian lets it see
        // (pii never together with the web)
        let max = {
            let web = lane == Lane::Main
                || self
                    .agenda
                    .lanes
                    .current()
                    .rules(lane)
                    .is_some_and(|r| r.web);
            crate::guardian::max_data_class(lane, web)
        };
        let visible = |c: &Card| {
            crate::cockpit::DataClass::parse(&c.data_class)
                .unwrap_or(crate::cockpit::DataClass::Pii)
                <= max
        };
        match op {
            MappeOp::List => {
                let all = mappe.store.open();
                let hidden = all.iter().filter(|c| !visible(c)).count();
                let open: Vec<Card> = all.into_iter().filter(|c| visible(c)).collect();
                if open.is_empty() {
                    return Ok(if hidden > 0 {
                        format!(
                            "{hidden} offene Karten haben eine data_class über {}; dieser Lauf \
                             sieht sie nicht.",
                            max.as_str()
                        )
                    } else {
                        "Die Mappe ist leer.".into()
                    });
                }
                let mut t = format!(
                    "{} offene Karten (in der Reihenfolge des Stapels):\n",
                    open.len()
                );
                for (i, c) in open.iter().enumerate() {
                    t.push_str(&format!(
                        "{}. {} — {} ({}, von {}, {}{})\n",
                        i + 1,
                        c.id,
                        c.shown_question(),
                        mappe::card::kind_german(&c.kind),
                        c.agent,
                        c.action,
                        c.expires
                            .as_deref()
                            .map(|e| format!(", bis {e}"))
                            .unwrap_or_default()
                    ));
                }
                Ok(t.trim_end().to_string())
            }
            MappeOp::Show(args) => {
                let c = mappe.store.get(&args.id)?;
                if !visible(&c) {
                    return Err(format!(
                        "Die Karte {} hat data_class {}; dieser Lauf darf bis {} sehen (pii nur \
                         im Gespräch, nie zusammen mit dem Netz).",
                        c.id,
                        c.data_class,
                        max.as_str()
                    ));
                }
                Ok(format!(
                    "{} (Status {}, Fassung {})\nNutzlast ({}): {}\nChronik:\n{}",
                    mappe::spoken(&c, 1, 1),
                    c.status.german(),
                    c.round + 1,
                    c.action,
                    c.payload.map(|p| p.to_string()).unwrap_or_default(),
                    c.chronicle.join("\n")
                ))
            }
            MappeOp::Open => {
                if lane != Lane::Main {
                    return Err("Die Mappe öffnet nur dein Mensch, im Gespräch.".into());
                }
                let turn_id = self.running.as_ref().map(|t| t.id.clone());
                Ok(match self.mappe_show(None, turn_id) {
                    Some(text) => format!(
                        "Die Mappe liegt auf der Bühne. Lies die Karte vor, Frage zuerst, dann \
                         kurz Kontext und „Bei Ja“, den Satz „Ausgeführt wird: …“ wörtlich; \
                         dann warte auf Ja, Nein oder Anders (die \
                         Antwort nimmt der Kern selbst). {text}"
                    ),
                    None => "Die Mappe ist leer; sag das in einem Satz.".into(),
                })
            }
            MappeOp::Propose(args) => {
                if lane == Lane::Dream {
                    return Err(
                        "Im nächtlichen Rückblick kommen Vorschläge über dream_report in die Mappe."
                            .into(),
                    );
                }
                let turn = match lane {
                    Lane::Main => self.running.as_ref().map(|t| t.id.clone()),
                    l => self.lane_turn_of(l, run.as_deref()),
                };
                let morning = turn.is_some() && turn == self.mappe.morning;
                let laid_by = if morning {
                    "vorgelegt von archy (Morgenlauf)".to_string()
                } else if lane == Lane::Background {
                    "vorgelegt von archy (Hintergrund)".to_string()
                } else {
                    "vorgelegt von archy (im Gespräch)".to_string()
                };
                // the conversation's foreign text is kept under MAIN (not by turn id)
                let tainted = match lane {
                    Lane::Main => self.run_is_tainted(crate::taint::MAIN),
                    _ => turn.as_deref().is_some_and(|t| self.run_tainted(t)),
                } || self.taint.is_foreign_source(&args.source); // step 8e: a mail inbox entry
                let card = mappe.propose(args, tainted, &laid_by, now)?;
                // laid in the conversation while the stack is open: it comes next, on top
                if lane == Lane::Main && self.mappe.view.is_some() {
                    let turn_id = self.running.as_ref().map(|t| t.id.clone());
                    if let Some(text) = self.mappe_show(Some(&card.id), turn_id) {
                        return Ok(format!(
                            "Karte {} liegt jetzt oben auf dem Stapel. Lies sie statt der \
                             vorigen vor: {text}",
                            card.id
                        ));
                    }
                }
                self.mappe_refresh_total();
                Ok(format!(
                    "Karte {} liegt in der Mappe ({}, {}).",
                    card.id,
                    mappe::card::kind_german(&card.kind),
                    card.origin.as_str()
                ))
            }
            MappeOp::Revise(args) => {
                if lane != Lane::Main {
                    return Err("Überarbeitet wird nur im Gespräch mit deinem Menschen.".into());
                }
                let wanted = self.mappe.view.is_some()
                    || self.mappe.awaiting.as_deref() == Some(args.id.as_str());
                let card = mappe.revise(args, now)?;
                self.mappe.awaiting = None;
                let turn_id = self.running.as_ref().map(|t| t.id.clone());
                let text = if wanted {
                    self.mappe_show(Some(&card.id), turn_id)
                } else {
                    None
                };
                Ok(format!(
                    "Neue Fassung {} liegt in der Mappe. {}",
                    card.id,
                    text.unwrap_or_else(|| mappe::spoken(&card, 1, 1))
                ))
            }
        }
    }

    /// The turn id of the run of `lane` an MCP call belongs to (its URL names it, else the only
    /// or the oldest one).
    fn lane_turn_of(&self, lane: Lane, run: Option<&str>) -> Option<String> {
        let slot = match lane {
            Lane::Background => &self.agenda.background,
            Lane::Dream => &self.agenda.dream,
            Lane::Main => return self.running.as_ref().map(|t| t.id.clone()),
        };
        match run {
            Some(key) => slot
                .running
                .iter()
                .find(|r| r.turn_id == key || r.request_id.as_deref() == Some(key))
                .map(|r| r.turn_id.clone()),
            None => slot.running.first().map(|r| r.turn_id.clone()),
        }
    }

    /// Put the stack's card on the stage: `prefer` if it is open, else the first open one. The
    /// text to read out, or `None` when the Mappe is empty (the stack leaves the stage).
    pub(super) fn mappe_show(
        &mut self,
        prefer: Option<&str>,
        turn_id: Option<String>,
    ) -> Option<String> {
        let mappe = self.mappe.mappe.clone()?;
        let open = mappe.store.open();
        let answered = self.mappe.view.as_ref().map(|v| v.answered).unwrap_or(0);
        let (last_answered, mut skipped) = self
            .mappe
            .view
            .as_ref()
            .map(|v| (v.last_answered.clone(), v.skipped.clone()))
            .unwrap_or_default();
        skipped.retain(|id| open.iter().any(|c| &c.id == id));
        if !open.is_empty() && open.iter().all(|c| skipped.contains(&c.id)) {
            // every card was put aside: round again
            skipped.clear();
        }
        let Some(pos) = prefer
            .and_then(|p| open.iter().position(|c| c.id == p))
            .or_else(|| open.iter().position(|c| !skipped.contains(&c.id)))
        else {
            self.mappe.view = None;
            if self.stage.remove_proposal() {
                self.broadcast_stage();
            }
            return None;
        };
        let card = &open[pos];
        let index = answered as usize + 1;
        let total = answered as usize + open.len();
        let spoken = self.running.as_ref().is_some_and(|t| t.spoken);
        self.stage
            .show_proposal(mappe::stage_card(card, index, total), turn_id, spoken);
        self.broadcast_stage();
        self.mappe.view = Some(MappeView {
            current: card.id.clone(),
            key: card.payload_key(),
            title: card.title.clone(),
            answered,
            last: Instant::now(),
            last_answered,
            skipped,
        });
        info!(card = card.id, index, total, "mappe card on the stage");
        Some(mappe::spoken(card, index, total))
    }

    /// New cards came while the stack is open: the same card again with the new total.
    fn mappe_refresh_total(&mut self) {
        if let Some(current) = self.mappe.view.as_ref().map(|v| v.current.clone()) {
            let turn = self.stage.proposal_shown().and_then(|c| c.turn_id.clone());
            self.mappe_show(Some(&current), turn);
        }
    }

    /// `mappe_answer` from a surface.
    pub(super) fn on_mappe_answer(
        &mut self,
        from: ClientId,
        id: String,
        answer: ProposalAnswer,
        reason: Option<String>,
        text: Option<String>,
        from_stage: bool,
    ) {
        let archyctl = self
            .clients
            .get(&from)
            .is_some_and(|c| c.name == ARCHYCTL_CLIENT);
        let via = match (from_stage, archyctl) {
            (true, true) => "Bühne, archyctl",
            (true, false) => "Bühne, Klick",
            (false, true) => "archyctl",
            (false, false) => "Oberfläche",
        };
        let shown = if from_stage {
            match &self.mappe.view {
                Some(v) if v.current == id => Some(v.key.clone()),
                _ => {
                    self.send_to(
                        from,
                        Event::MappeReply {
                            ok: false,
                            message: "Diese Karte liegt gerade nicht auf der Bühne.".into(),
                            status: None,
                        },
                    );
                    return;
                }
            }
        } else {
            None
        };
        let title = self
            .mappe
            .view
            .as_ref()
            .filter(|v| v.current == id)
            .map(|v| v.title.clone())
            .unwrap_or_default();
        self.spawn_answer(
            id.clone(),
            Answer {
                answer,
                reason,
                text: text.clone(),
                via: via.into(),
                shown,
            },
            PendingAnswer {
                client: Some(from),
                turn: None,
                card_id: id,
                title,
                answer,
                text,
                undo: false,
            },
        );
    }

    fn spawn_answer(&mut self, id: String, answer: Answer, pending: PendingAnswer) {
        let Some(mappe) = self.mappe.mappe.clone() else {
            if let Some(c) = pending.client {
                self.send_to(
                    c,
                    Event::MappeReply {
                        ok: false,
                        message: "Die Mappe gibt es in diesem Kern nicht.".into(),
                        status: None,
                    },
                );
            }
            return;
        };
        if let Some(v) = self.mappe.view.as_mut() {
            v.last = Instant::now();
        }
        self.mappe.next += 1;
        let ticket = self.mappe.next;
        self.mappe.pending.insert(ticket, pending);
        let handle = self.handle.clone();
        let now = self.mappe_now();
        info!(card = id, answer = ?answer.answer, via = answer.via, "mappe answer");
        tokio::spawn(async move {
            let outcome = mappe.answer(&id, answer, now).await;
            handle.send(HubMsg::MappeAnswered { ticket, outcome });
        });
    }

    /// A spoken or typed turn while the Mappe is open: if it is a clear answer to the card read
    /// out („ja“, „nein, mache ich selbst“, „anders: …“), the core takes it as that answer and
    /// the turn waits (and then tells Archy what happened). `Some(turn)`: no answer, go on.
    ///
    /// Only words of a surface the person sits at answer a card: their voice, the stage's or
    /// shell's text box, a check. Text sent with `archyctl ask` (`typed_by_archyctl`) never
    /// does: Archy could run that in her shell and answer her own card.
    pub(super) fn mappe_intercept(
        &mut self,
        mut turn: Turn,
        typed_by_archyctl: bool,
    ) -> Option<Turn> {
        if matches!(turn.source, Source::Background) || typed_by_archyctl || self.confirm_open() {
            return Some(turn);
        }
        let via = if turn.spoken { "Stimme" } else { "getippt" };
        let command = mappe::parse_command(&turn.text);
        let recent = self
            .mappe
            .last_answer
            .as_ref()
            .filter(|(_, at)| at.elapsed() < UNDO_WINDOW)
            .map(|(id, _)| id.clone());
        let view = match self.mappe.view.clone() {
            Some(v) if v.last.elapsed() <= MAPPE_IDLE => v,
            _ => {
                self.mappe.view = None;
                // „Ja, bitte zurückdrehen“ shortly after an answer, the stack already closed
                if command == Some(mappe::Command::Undo)
                    && let Some(id) = recent
                {
                    self.on_mappe_undo(None, id, None, Some(turn), via);
                    return None;
                }
                return Some(turn);
            }
        };
        match command {
            Some(mappe::Command::Undo) => {
                let Some(id) = view.last_answered.clone().or(recent) else {
                    return Some(turn);
                };
                self.on_mappe_undo(None, id, None, Some(turn), via);
                return None;
            }
            Some(mappe::Command::Skip) => {
                if let Some(v) = self.mappe.view.as_mut() {
                    v.skipped.push(view.current.clone());
                }
                let next = self.mappe_show(None, Some(turn.id.clone()));
                let note = match next {
                    Some(t) if !t.contains(&format!("(id {},", view.current)) => format!(
                        "Die Karte „{}“ ist übersprungen, sie bleibt in der Mappe. Lies jetzt \
                         diese vor: {t}",
                        view.title
                    ),
                    Some(t) => {
                        format!("Es ist nur diese Karte übrig. Lies sie noch einmal vor: {t}")
                    }
                    None => "Die Mappe ist leer; sag das kurz.".into(),
                };
                turn.text = format!("{}\n\n[Mappe, vom Kern: {note}]", turn.text);
                return Some(turn);
            }
            Some(mappe::Command::Close) => {
                self.mappe.view = None;
                if self.stage.remove_proposal() {
                    self.broadcast_stage();
                }
                turn.text = format!(
                    "{}\n\n[Mappe, vom Kern: Die Mappe ist auf Wunsch zu, keine Karte wurde \
                     beantwortet; die offenen bleiben liegen. Sag das in einem kurzen Satz.]",
                    turn.text
                );
                return Some(turn);
            }
            None => {}
        }
        let Some((answer, extra)) = mappe::parse_spoken(&turn.text) else {
            return Some(turn);
        };
        let (reason, text) = match answer {
            ProposalAnswer::Revise => (None, extra),
            _ => (extra, None),
        };
        let id = view.current.clone();
        self.spawn_answer(
            id.clone(),
            Answer {
                answer,
                reason,
                text: text.clone(),
                via: via.into(),
                shown: Some(view.key.clone()),
            },
            PendingAnswer {
                client: None,
                turn: Some(turn),
                card_id: id,
                title: view.title,
                answer,
                text,
                undo: false,
            },
        );
        None
    }

    /// Take an answer back (spoken „zurück“, `archyctl mappe undo`): the card is open again and
    /// goes back on the stage.
    pub(super) fn on_mappe_undo(
        &mut self,
        client: Option<ClientId>,
        id: String,
        before: Option<Value>,
        turn: Option<Turn>,
        via: &str,
    ) {
        let Some(mappe) = self.mappe.mappe.clone() else {
            if let Some(c) = client {
                self.send_to(
                    c,
                    Event::MappeReply {
                        ok: false,
                        message: "Die Mappe gibt es in diesem Kern nicht.".into(),
                        status: None,
                    },
                );
            }
            return;
        };
        let title = mappe.store.get(&id).map(|c| c.title).unwrap_or_default();
        self.mappe.next += 1;
        let ticket = self.mappe.next;
        self.mappe.pending.insert(
            ticket,
            PendingAnswer {
                client,
                turn,
                card_id: id.clone(),
                title,
                answer: ProposalAnswer::Yes,
                text: None,
                undo: true,
            },
        );
        let handle = self.handle.clone();
        let now = self.mappe_now();
        let via = via.to_string();
        info!(card = id, via, "mappe undo");
        tokio::spawn(async move {
            let outcome = mappe.undo(&id, &via, before, now).await;
            handle.send(HubMsg::MappeAnswered { ticket, outcome });
        });
    }

    /// An answer was taken back (or not).
    fn on_mappe_undone(&mut self, p: PendingAnswer, outcome: mappe::Outcome) {
        if let Some(c) = p.client {
            self.send_to(
                c,
                Event::MappeReply {
                    ok: outcome.ok,
                    message: outcome.message.clone(),
                    status: outcome.status.map(|s| s.as_str().to_string()),
                },
            );
        }
        let title = if p.title.is_empty() {
            p.card_id.clone()
        } else {
            p.title.clone()
        };
        let note = if outcome.ok {
            self.mappe.last_answer = None;
            if let Some(v) = self.mappe.view.as_mut() {
                v.answered = v.answered.saturating_sub(1);
                v.last_answered = None;
            }
            let turn = p.turn.as_ref().map(|t| t.id.clone());
            match self.mappe_show(Some(&p.card_id), turn) {
                Some(t) => format!(
                    "Die Antwort auf „{title}“ ist zurückgenommen. {} Sag das in einem Satz und \
                     lies die Karte noch einmal vor: {t}",
                    outcome.message
                ),
                None => format!(
                    "Die Antwort auf „{title}“ ist zurückgenommen. {}",
                    outcome.message
                ),
            }
        } else {
            format!(
                "Zurücknehmen ging nicht: {} Sag das deinem Menschen so.",
                outcome.message
            )
        };
        if let Some(mut turn) = p.turn {
            turn.text = format!("{}\n\n[Mappe, vom Kern: {note}]", turn.text);
            self.queue.push_back(turn);
            self.try_start();
        }
    }

    /// An answer was carried out.
    pub(super) fn on_mappe_answered(&mut self, ticket: u64, outcome: mappe::Outcome) {
        let Some(p) = self.mappe.pending.remove(&ticket) else {
            return;
        };
        if p.undo {
            self.on_mappe_undone(p, outcome);
            return;
        }
        if outcome.status.is_some() {
            self.mappe.last_answer = Some((p.card_id.clone(), Instant::now()));
        }
        if let Some(c) = p.client {
            self.send_to(
                c,
                Event::MappeReply {
                    ok: outcome.ok,
                    message: outcome.message.clone(),
                    status: outcome.status.map(|s| s.as_str().to_string()),
                },
            );
        }
        let answered = outcome.status.is_some();
        // the next card on the stage (if the stack is open)
        let mut next_text = None;
        if self.mappe.view.is_some() {
            if answered && let Some(v) = self.mappe.view.as_mut() {
                v.answered += 1;
                v.last_answered = Some(p.card_id.clone());
            }
            let turn = p.turn.as_ref().map(|t| t.id.clone());
            next_text = Some(self.mappe_show(None, turn));
        }
        let title = if p.title.is_empty() {
            p.card_id.clone()
        } else {
            p.title.clone()
        };
        let said = match p.answer {
            ProposalAnswer::Yes => "Ja",
            ProposalAnswer::No => "Nein",
            ProposalAnswer::Revise => "Anders",
        };
        let revise_note = |text: &Option<String>| {
            let wish = text.clone().unwrap_or_else(|| "(sagt er gleich)".into());
            if outcome
                .card
                .as_ref()
                .is_some_and(|c| c.round >= mappe::MAX_ROUNDS)
            {
                format!(
                    "Die Karte war schon {}-mal überarbeitet: Klär jetzt im Gespräch, was dein \
                     Mensch will (Wunsch: „{wish}“).",
                    mappe::MAX_ROUNDS
                )
            } else {
                format!(
                    "Überarbeite sie jetzt mit mcp__archentic__mappe_revise (id {}) nach dem \
                     Wunsch „{wish}“; ohne Wunsch frag kurz, was anders sein soll. Sag in einem \
                     Satz, was du geändert hast, und lies die neue Fassung vor.",
                    p.card_id
                )
            }
        };
        let mut note = if !answered {
            format!(
                "Die Antwort auf die Karte „{title}“ ging nicht durch: {}",
                outcome.message
            )
        } else {
            format!(
                "Die Karte „{title}“ ({}) ist mit {said} beantwortet. {}",
                p.card_id, outcome.message
            )
        };
        if answered && p.answer == ProposalAnswer::Revise {
            self.mappe.awaiting = Some(p.card_id.clone());
            note.push(' ');
            note.push_str(&revise_note(&p.text));
        } else if let Some(next) = &next_text {
            match next {
                Some(t) => note.push_str(&format!(" Lies jetzt die nächste Karte vor: {t}")),
                None => note.push_str(" Die Mappe ist jetzt leer; sag das kurz."),
            }
        }
        match p.turn {
            Some(mut turn) => {
                // the spoken answer's turn: Archy says what happened and reads on
                turn.text = format!("{}\n\n[Mappe, vom Kern: {note}]", turn.text);
                self.queue.push_back(turn);
                self.try_start();
            }
            None if answered && p.answer == ProposalAnswer::Revise => {
                // „Anders“ from the stage or archyctl: Archy reworks the card in a turn
                let text = format!(
                    "[Mappe, vom Kern: Dein Mensch hat die Karte „{title}“ ({}) mit Anders \
                     beantwortet: „{}“. {}]",
                    p.card_id,
                    p.text.clone().unwrap_or_default(),
                    revise_note(&p.text)
                );
                self.mappe_turn(
                    text,
                    format!("Mappe: anders – {}", p.text.unwrap_or_default()),
                );
            }
            None => {}
        }
    }

    /// A text turn the core starts for the Mappe (after „Anders“ on the stage).
    fn mappe_turn(&mut self, text: String, shown: String) {
        let turn = Turn {
            id: uuid::Uuid::new_v4().to_string(),
            text,
            source: Source::Text,
            spoken: false,
            received: Instant::now(),
            to_thinker_ms: None,
            first_text_ms: None,
            answer: String::new(),
            cancel_requested: false,
            speech: self.speak_text_turns.then(|| Speech::new(true)),
            snapshot: SnapState::None,
            hidden: false,
            tools: 0,
            fresh: false,
        };
        self.turns += 1;
        self.broadcast(Event::Understood {
            turn_id: turn.id.clone(),
            text: shown,
            source: Source::Text,
            client_ref: None,
        });
        if self.thinker.is_none() {
            self.complete(
                turn,
                Outcome {
                    error: Some(NO_THINKER.into()),
                    ..Default::default()
                },
            );
            return;
        }
        self.queue.push_back(turn);
        self.try_start();
    }

    /// `mappe_command` from a surface.
    pub(super) fn on_mappe_command(&mut self, from: ClientId, action: MappeAction) {
        let reply = |ok: bool, message: String| Event::MappeReply {
            ok,
            message,
            status: None,
        };
        let Some(mappe) = self.mappe.mappe.clone() else {
            self.send_to(
                from,
                reply(false, "Die Mappe gibt es in diesem Kern nicht.".into()),
            );
            return;
        };
        let event = match action {
            MappeAction::Open => {
                self.mappe.view = None;
                match self.mappe_show(None, None) {
                    Some(_) => {
                        let n = mappe.store.open().len();
                        reply(true, format!("Die Mappe liegt auf der Bühne ({n} Karten)."))
                    }
                    None => reply(true, "Die Mappe ist leer.".into()),
                }
            }
            MappeAction::Close => {
                self.mappe.view = None;
                if self.stage.remove_proposal() {
                    self.broadcast_stage();
                }
                reply(true, "Die Mappe ist zu.".into())
            }
            MappeAction::Morning => match self.start_morning(&mappe) {
                Ok(m) => reply(true, m),
                Err(m) => reply(false, m),
            },
        };
        self.send_to(from, event);
    }

    /// The morning run: expire, collect, start the background run.
    fn start_morning(&mut self, mappe: &Arc<Mappe>) -> Result<String, String> {
        if let Some(t) = &self.mappe.morning
            && (self.agenda.run(t).is_some() || self.agenda.is_queued(t))
        {
            return Err("Der Morgenlauf läuft schon.".into());
        }
        if self.thinker.is_none() {
            return Err(NO_THINKER.into());
        }
        let now = self.mappe_now();
        let expired = mappe.store.expire(now);
        if !expired.is_empty() {
            info!(cards = ?expired, "mappe cards expired");
        }
        let open = mappe.store.open();
        let cands = match &mappe.executor.cockpit {
            Some(root) => mappe::morning::candidates(root, &open),
            None => Vec::new(),
        };
        let today = now
            .with_timezone(&self.agenda.tz)
            .format("%Y-%m-%d")
            .to_string();
        let sources: Vec<String> = open
            .iter()
            .filter(|c| !c.source.is_empty())
            .map(|c| c.source.clone())
            .collect();
        let cockpit = mappe
            .executor
            .cockpit
            .clone()
            .unwrap_or_else(|| Path::new("(kein Cockpit eingestellt)").to_path_buf());
        let answered: Vec<String> = mappe
            .store
            .answered_sources(now, mappe::RECENT_DAYS)
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        let mut text = mappe::morning::assignment(&cockpit, &cands, &sources, &today);
        if !answered.is_empty() {
            text.push_str(&format!(
                "\n\nIn den letzten {} Tagen schon beantwortet (keine neue Karte dazu): {}",
                mappe::RECENT_DAYS,
                answered.join(", ")
            ));
        }
        let turn = self.start_lane_run(
            Lane::Background,
            text,
            Some(mappe.config.morning_budget_usd),
            None,
        )?;
        info!(
            turn_id = turn,
            candidates = cands.len(),
            expired = expired.len(),
            "morning run queued"
        );
        if self.agenda.is_queued(&turn) {
            self.mappe.morning = Some(turn);
            return Ok(
                "Der Morgenlauf wartet, bis andere Hintergrund-Läufe fertig sind, und beginnt \
                 dann von selbst."
                    .into(),
            );
        }
        if self.agenda.run(&turn).is_none() {
            // not a failure of the command: the timer's service would only try again in a minute
            return Ok(format!("{} Morgen früh läuft er wieder.", self.no_money()));
        }
        self.mappe.morning = Some(turn);
        Ok(format!(
            "Morgenlauf gestartet: {} Dinge aus dem Cockpit, dazu runway; {} Karten verfallen.",
            cands.len(),
            expired.len()
        ))
    }

    fn no_money(&self) -> String {
        format!(
            "Der Morgenlauf für die Mappe fällt heute aus: Das Geld für Arbeit im Hintergrund \
             ist aufgebraucht ({:.2} von {:.2} $).",
            self.agenda.spent_today(),
            self.agenda.config.background_daily_usd
        )
    }

    /// The day's background money does not suffice for the morning run: it is left out today,
    /// and the person hears that (once a day), never just an empty Mappe.
    pub(super) fn morning_without_money(&mut self, turn_id: &str) {
        if self.mappe.morning.as_deref() == Some(turn_id) {
            self.mappe.morning = None;
        }
        warn!(
            turn_id,
            "morning run left out: today's background money is used up"
        );
        let detail = self.no_money();
        let hit = LimitHit::new(
            limits::BACKGROUND_DAILY_USD,
            self.agenda.config.background_daily_usd,
            Lane::Background,
            detail,
        )
        .wanted(self.agenda.spent_today())
        .turn(Some(turn_id.to_string()));
        let today = self.agenda.today();
        let tell = self.agenda.morning_told != Some(today);
        self.agenda.morning_told = Some(today);
        self.morning_limit(hit, tell);
    }

    /// The morning run's money was used up before it was done: the cards so far are there, the
    /// person hears that some may be missing.
    pub(super) fn morning_cut_short(&mut self, run: &super::agenda::LaneRun) {
        let own = self
            .mappe
            .mappe
            .as_ref()
            .map_or(0.0, |m| m.config.morning_budget_usd);
        let budget = run.budget_usd.unwrap_or(own);
        let (limit, money) = if budget + 1e-9 < own {
            (
                limits::BACKGROUND_DAILY_USD,
                format!(
                    "mit dem, was heute noch an Geld für den Hintergrund übrig war ({budget:.2} $),"
                ),
            )
        } else {
            (
                limits::MAPPE_MORNING_BUDGET_USD,
                format!("mit seinem Geld ({budget:.2} $)"),
            )
        };
        let detail = format!(
            "Der Morgenlauf ist {money} nicht fertig geworden; in der Mappe \
             können Karten fehlen."
        );
        let hit =
            LimitHit::new(limit, budget, Lane::Background, detail).turn(Some(run.turn_id.clone()));
        self.morning_limit(hit, true);
    }

    fn morning_limit(&mut self, hit: LimitHit, tell: bool) {
        let now = self.agenda_now();
        let text = limits::notice_text(&hit.detail);
        let how = if tell { Tell::ByCaller } else { Tell::FileOnly };
        self.agenda.limits.record(hit, how, now);
        if tell {
            self.agenda.notices.add_kind(
                &text,
                NoticePriority::Normal,
                None,
                Some(protocol::NOTICE_KIND_LIMIT),
                now,
            );
        }
    }

    /// The morning run ended: one low notice with the number of open cards (the only time Archy
    /// mentions the Mappe by herself).
    pub(super) fn mappe_morning_done(&mut self, turn_id: &str) {
        if self.mappe.morning.as_deref() != Some(turn_id) {
            return;
        }
        self.mappe.morning = None;
        let Some(mappe) = self.mappe.mappe.clone() else {
            return;
        };
        let open = mappe.store.open().len();
        info!(open, "morning run done");
        let now = self.mappe_now();
        // an earlier morning line nobody heard yet is replaced, not told twice
        if let Some(old) = self.mappe.morning_notice.take() {
            self.agenda.notices.mark_delivered(&[old], now, "replaced");
        }
        if let Some(text) = mappe::morning::notice_text(open) {
            let id = self
                .agenda
                .notices
                .add_kind(&text, NoticePriority::Low, None, None, now);
            self.mappe.morning_notice = Some(id);
        }
    }

    /// Step 8: every open proposal of the dream's reports that never had a card gets one (kind
    /// `regel` or `faehigkeit`); answering the card marks the proposal in its report.
    pub(super) fn mappe_dream_cards(&mut self) {
        let Some(mappe) = self.mappe.mappe.clone() else {
            return;
        };
        // the reports lie where the dream writes them (`memory/archy/dreaming/` in the cockpit)
        let dreams = self.dream.dreams_dir().to_path_buf();
        let root = mappe
            .executor
            .cockpit
            .clone()
            .filter(|c| dreams.starts_with(c))
            .unwrap_or_else(|| mappe.executor.brain_root.clone());
        let known: std::collections::HashSet<String> =
            mappe.store.all().into_iter().map(|c| c.source).collect();
        let now = self.mappe_now();
        for p in crate::dream::proposals_in(&dreams)
            .into_iter()
            .filter(|p| p.state == crate::dream::ProposalState::Open)
        {
            if p.foreign {
                // step 8d: a run with foreign text in it proposes nothing for USER.md or a
                // request; the person sees it in the report and decides in the conversation
                continue;
            }
            let rel = p.file.strip_prefix(&root).unwrap_or(&p.file);
            let source = format!("{}#{}", rel.display(), p.id);
            if known.contains(&source) {
                continue;
            }
            match mappe.dream_card(p.kind, &p.text, p.why.as_deref(), &p.id, &source, now) {
                Ok(Some(c)) => {
                    info!(
                        card = c.id,
                        proposal = p.id,
                        "dream proposal laid down as a card"
                    )
                }
                Ok(None) => {}
                Err(e) => warn!(proposal = p.id, "dream proposal not laid down: {e}"),
            }
        }
    }

    /// Every second: an open stack nobody answers closes by itself.
    pub(super) fn mappe_tick(&mut self) {
        if self
            .mappe
            .view
            .as_ref()
            .is_some_and(|v| v.last.elapsed() > MAPPE_IDLE)
        {
            info!("mappe idle, closed");
            self.mappe.view = None;
            if self.stage.remove_proposal() {
                self.broadcast_stage();
            }
        }
    }

    /// The stage was dismissed or another stage tool replaced the card: the stack is closed.
    pub(super) fn mappe_stage_changed(&mut self) {
        if self.mappe.view.is_some() && self.stage.proposal_shown().is_none() {
            self.mappe.view = None;
        }
    }

    /// The cards of the stack (for tests and `status`).
    #[allow(dead_code)]
    pub(super) fn mappe_open_cards(&self) -> Vec<Card> {
        self.mappe
            .mappe
            .as_ref()
            .map(|m| m.store.open())
            .unwrap_or_default()
    }
}

/// The yes of a card for a module tool, as the hub's [`crate::mappe::CoreEffects`]: requests
/// through the agenda, tool calls through the modules (and so through the guardian), with the
/// card registered as the person's yes just before.
pub struct HubEffects {
    pub hub: HubHandle,
    pub modules: Arc<crate::modules::Modules>,
}

impl crate::mappe::CoreEffects for HubEffects {
    fn start_task(
        &self,
        args: crate::requests::RequestOpenArgs,
    ) -> crate::snapshot::BoxFuture<Result<String, String>> {
        let hub = self.hub.clone();
        Box::pin(async move { hub.agenda(AgendaOp::RequestOpen(args)).await })
    }

    fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
        card_id: &str,
    ) -> crate::snapshot::BoxFuture<Result<String, String>> {
        let hub = self.hub.clone();
        let modules = self.modules.clone();
        let tool = tool.to_string();
        let card = card_id.to_string();
        Box::pin(async move {
            let name = tool
                .strip_prefix("mcp__archentic__")
                .ok_or("Nur Werkzeuge des Kerns und seiner Module.")?
                .to_string();
            if !modules.handles(&name) {
                return Err(format!(
                    "{name} ist kein Werkzeug eines verbundenen Moduls (die Werkzeuge des Kerns \
                     selbst brauchen keine Karte)."
                ));
            }
            hub.send(HubMsg::CardApproval {
                tool: tool.clone(),
                input: arguments.clone(),
                card,
            });
            let args = arguments.as_object().cloned();
            let result = modules
                .call(&name, args)
                .await
                .ok_or_else(|| format!("Das Modul zu {name} ist nicht da."))?;
            let text: Vec<String> = result
                .content
                .iter()
                .filter_map(|c| c.as_text().map(|t| t.text.clone()))
                .collect();
            let text = text.join("\n");
            if result.is_error == Some(true) {
                Err(text)
            } else {
                Ok(text)
            }
        })
    }
}

#[cfg(test)]
mod tests;
