//! The hub: one task that owns all state and routes events between clients.
//!
//! Transports (WebSocket, Unix socket) and the MCP endpoint talk to it through a [`HubHandle`].
//! Each client gets an unbounded channel of outgoing [`Envelope`]s; dropping that channel's
//! sender (e.g. when a thinker is replaced) makes the transport close the connection.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use protocol::{
    ActionEntry, Envelope, Event, PROTOCOL_VERSION, Role, Source, ThinkContext, Timings, Usage,
};
use serde_json::json;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::{clock, guardian, store::Store, working};

pub type ClientId = u64;

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Said to the person when there is no thinker.
pub const NO_THINKER: &str = "Gerade ist kein Denker verbunden, ich kann nicht antworten.";
/// Said when the thinker disappears in the middle of a turn.
pub const THINKER_LOST: &str = "Der Denker ist weg, die Antwort ist abgebrochen.";
/// Said when the thinker was replaced by a new one in the middle of a turn.
pub const THINKER_REPLACED: &str = "Ein neuer Denker hat übernommen, die Antwort ist abgebrochen.";

/// Messages into the hub.
#[derive(Debug)]
pub enum HubMsg {
    Connect {
        id: ClientId,
        transport: &'static str,
        tx: mpsc::UnboundedSender<Envelope>,
    },
    Incoming {
        id: ClientId,
        envelope: Envelope,
    },
    /// A message from a client that could not be parsed.
    Invalid {
        id: ClientId,
        message: String,
    },
    Disconnect {
        id: ClientId,
    },
    /// An action-log entry from elsewhere in the core (MCP tools). `turn_id` is filled in
    /// with the running turn if empty.
    Action {
        entry: ActionEntry,
    },
    /// The thinker did not confirm an `interrupt` in time.
    CancelTimeout {
        turn_id: String,
    },
}

/// Cheap handle to send messages to the hub.
#[derive(Debug, Clone)]
pub struct HubHandle {
    tx: mpsc::UnboundedSender<HubMsg>,
    next_id: Arc<AtomicU64>,
}

impl HubHandle {
    /// Register a new connection. Returns its id and the receiver of outgoing events.
    pub fn connect(
        &self,
        transport: &'static str,
    ) -> (ClientId, mpsc::UnboundedReceiver<Envelope>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = self.tx.send(HubMsg::Connect { id, transport, tx });
        (id, rx)
    }

    /// A text message arrived from a client.
    pub fn incoming_text(&self, id: ClientId, text: &str) {
        let msg = match Envelope::from_json(text) {
            Ok(envelope) => HubMsg::Incoming { id, envelope },
            Err(e) => HubMsg::Invalid {
                id,
                message: format!("invalid message: {e}"),
            },
        };
        let _ = self.tx.send(msg);
    }

    pub fn disconnect(&self, id: ClientId) {
        let _ = self.tx.send(HubMsg::Disconnect { id });
    }

    pub fn log_action(&self, entry: ActionEntry) {
        let _ = self.tx.send(HubMsg::Action { entry });
    }

    pub fn send(&self, msg: HubMsg) {
        let _ = self.tx.send(msg);
    }
}

/// Create the channel between handles and the hub.
pub fn channel() -> (HubHandle, mpsc::UnboundedReceiver<HubMsg>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (
        HubHandle {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
        },
        rx,
    )
}

#[derive(Debug)]
struct Client {
    name: String,
    role: Role,
    tx: mpsc::UnboundedSender<Envelope>,
}

#[derive(Debug)]
struct Turn {
    id: String,
    text: String,
    source: Source,
    received: Instant,
    to_thinker_ms: Option<u64>,
    first_text_ms: Option<u64>,
    answer: String,
    cancel_requested: bool,
}

impl Turn {
    fn elapsed_ms(&self) -> u64 {
        self.received.elapsed().as_millis() as u64
    }
}

/// How a turn ended.
#[derive(Debug, Default)]
struct Outcome {
    cost_usd: Option<f64>,
    usage: Usage,
    session_id: Option<String>,
    cancelled: bool,
    error: Option<String>,
}

/// All state of the core.
pub struct Hub {
    store: Store,
    conversation_id: String,
    timezone: String,
    cancel_grace: Duration,
    handle: HubHandle,
    clients: BTreeMap<ClientId, Client>,
    thinker: Option<ClientId>,
    queue: VecDeque<Turn>,
    running: Option<Turn>,
    turns: u64,
    started: Instant,
}

impl Hub {
    pub fn new(
        store: Store,
        timezone: String,
        cancel_grace: Duration,
        handle: HubHandle,
    ) -> anyhow::Result<Self> {
        let conversation_id = store.conversation_id()?;
        Ok(Self {
            store,
            conversation_id,
            timezone,
            cancel_grace,
            handle,
            clients: BTreeMap::new(),
            thinker: None,
            queue: VecDeque::new(),
            running: None,
            turns: 0,
            started: Instant::now(),
        })
    }

    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    /// Process messages until every handle is gone.
    pub async fn run(mut self, mut rx: mpsc::UnboundedReceiver<HubMsg>) {
        while let Some(msg) = rx.recv().await {
            self.handle(msg);
        }
    }

    pub fn handle(&mut self, msg: HubMsg) {
        match msg {
            HubMsg::Connect { id, transport, tx } => {
                debug!(client = id, transport, "client connected");
                self.clients.insert(
                    id,
                    Client {
                        name: format!("{transport}-{id}"),
                        role: Role::Surface,
                        tx,
                    },
                );
            }
            HubMsg::Disconnect { id } => self.on_disconnect(id),
            HubMsg::Invalid { id, message } => {
                warn!(client = id, "{message}");
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message,
                    },
                );
            }
            HubMsg::Incoming { id, envelope } => {
                if !self.clients.contains_key(&id) {
                    return; // already dropped (replaced thinker)
                }
                if envelope.v != PROTOCOL_VERSION {
                    self.send_to(
                        id,
                        Event::Error {
                            turn_id: None,
                            message: format!(
                                "unsupported protocol version {}, core speaks {PROTOCOL_VERSION}",
                                envelope.v
                            ),
                        },
                    );
                    return;
                }
                self.on_event(id, envelope.event);
            }
            HubMsg::Action { mut entry } => {
                if entry.turn_id.is_none() {
                    entry.turn_id = self.running.as_ref().map(|t| t.id.clone());
                }
                self.log_action(entry);
            }
            HubMsg::CancelTimeout { turn_id } => {
                if self
                    .running
                    .as_ref()
                    .is_some_and(|t| t.id == turn_id && t.cancel_requested)
                {
                    warn!(turn_id, "thinker did not confirm interrupt, closing turn");
                    self.complete_running(Outcome {
                        cancelled: true,
                        ..Default::default()
                    });
                    self.try_start();
                }
            }
        }
    }

    fn on_event(&mut self, id: ClientId, event: Event) {
        let is_thinker = self.thinker == Some(id);
        match event {
            Event::Hello { role, name } => self.on_hello(id, role, name),
            Event::StatusRequest {} => {
                let status = self.status();
                self.send_to(id, status);
            }
            Event::Ask {
                text,
                source,
                client_ref,
            } => self.on_ask(id, text, source, client_ref),
            Event::Cancel { turn_id } => self.on_cancel(turn_id),

            Event::ThinkDelta { .. }
            | Event::ThinkTool { .. }
            | Event::PermissionRequest { .. }
            | Event::ThinkDone { .. }
            | Event::ThinkError { .. }
                if !is_thinker =>
            {
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message: "only the thinker sends think_* events (say hello as thinker)"
                            .into(),
                    },
                );
            }
            Event::ThinkDelta { turn_id, text } => {
                let Some(turn) = self.running.as_mut().filter(|t| t.id == turn_id) else {
                    return;
                };
                if turn.cancel_requested || text.is_empty() {
                    return;
                }
                if turn.first_text_ms.is_none() {
                    turn.first_text_ms = Some(turn.elapsed_ms());
                }
                turn.answer.push_str(&text);
                self.broadcast(Event::Say { turn_id, text });
            }
            Event::ThinkTool {
                turn_id,
                tool,
                input,
            } => {
                let cancelled = self
                    .running
                    .as_ref()
                    .is_some_and(|t| t.id == turn_id && t.cancel_requested);
                self.log_action(ActionEntry {
                    ts_ms: clock::now_ms(),
                    turn_id: Some(turn_id.clone()),
                    kind: "tool".into(),
                    tool: tool.clone(),
                    input,
                    decision: "info".into(),
                    reason: "tool use reported by the thinker".into(),
                });
                if !cancelled {
                    self.broadcast(Event::Working {
                        turn_id,
                        what: working::describe(&tool),
                    });
                }
            }
            Event::PermissionRequest {
                request_id,
                turn_id,
                tool,
                input,
            } => {
                // Only the running turn may use tools: not one that was cancelled (the person
                // was told it stopped) and not one that already ended.
                let turn_ok = self.running.as_ref().is_some_and(|t| {
                    !t.cancel_requested && turn_id.as_ref().is_none_or(|id| *id == t.id)
                });
                let verdict = if turn_ok {
                    guardian::decide(&tool, &input)
                } else {
                    guardian::Verdict {
                        allow: false,
                        reason: "denied: the turn is not running (ended or cancelled)".into(),
                    }
                };
                info!(
                    tool,
                    allow = verdict.allow,
                    reason = verdict.reason,
                    "permission"
                );
                self.send_to(
                    id,
                    Event::PermissionDecision {
                        request_id,
                        allow: verdict.allow,
                        message: (!verdict.allow)
                            .then(|| format!("Der Wächter hat das abgelehnt ({})", verdict.reason)),
                    },
                );
                let turn_id = turn_id.or_else(|| self.running.as_ref().map(|t| t.id.clone()));
                self.log_action(ActionEntry {
                    ts_ms: clock::now_ms(),
                    turn_id,
                    kind: "permission".into(),
                    tool,
                    input,
                    decision: if verdict.allow { "allow" } else { "deny" }.into(),
                    reason: verdict.reason,
                });
            }
            Event::ThinkDone {
                turn_id,
                cost_usd,
                usage,
                session_id,
                cancelled,
            } => {
                if self.running.as_ref().is_none_or(|t| t.id != turn_id) {
                    debug!(
                        turn_id,
                        "think_done for a turn that is not running, ignored"
                    );
                    return;
                }
                self.complete_running(Outcome {
                    cost_usd,
                    usage,
                    session_id,
                    cancelled,
                    error: None,
                });
                self.try_start();
            }
            Event::ThinkError { turn_id, message } => {
                if self.running.as_ref().is_none_or(|t| t.id != turn_id) {
                    return;
                }
                warn!(turn_id, message, "thinker error");
                self.complete_running(Outcome {
                    error: Some(format!("Beim Denken ist etwas schiefgegangen: {message}")),
                    ..Default::default()
                });
                self.try_start();
            }

            // events only the core sends
            other => {
                let kind = serde_json::to_value(&other)
                    .ok()
                    .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
                    .unwrap_or_default();
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message: format!("unexpected event {kind} from a client"),
                    },
                );
            }
        }
    }

    fn on_hello(&mut self, id: ClientId, role: Role, name: String) {
        if let Some(c) = self.clients.get_mut(&id) {
            c.name = name.clone();
            c.role = role;
        }
        self.send_to(
            id,
            Event::Welcome {
                core_version: CORE_VERSION.into(),
                client_id: id.to_string(),
                conversation_id: self.conversation_id.clone(),
            },
        );
        match role {
            Role::Thinker => {
                if let Some(old) = self.thinker.filter(|o| *o != id) {
                    info!(old, new = id, "thinker replaced, closing the old one");
                    self.clients.remove(&old); // drops its sender → its connection closes
                    if self.running.is_some() {
                        self.complete_running(Outcome {
                            error: Some(THINKER_REPLACED.into()),
                            ..Default::default()
                        });
                    }
                }
                info!(client = id, name, "thinker connected");
                self.thinker = Some(id);
                self.try_start();
            }
            Role::Surface => {
                info!(client = id, name, "surface connected");
                if self.thinker == Some(id) {
                    self.thinker = None;
                    self.thinker_lost();
                }
            }
        }
    }

    fn on_disconnect(&mut self, id: ClientId) {
        let Some(client) = self.clients.remove(&id) else {
            return;
        };
        info!(client = id, name = client.name, "client disconnected");
        if self.thinker == Some(id) {
            self.thinker = None;
            self.thinker_lost();
        }
    }

    /// The thinker is gone: the running turn and all waiting turns end with an error.
    fn thinker_lost(&mut self) {
        if self.running.is_some() {
            self.complete_running(Outcome {
                error: Some(THINKER_LOST.into()),
                ..Default::default()
            });
        }
        while let Some(turn) = self.queue.pop_front() {
            self.complete(
                turn,
                Outcome {
                    error: Some(NO_THINKER.into()),
                    ..Default::default()
                },
            );
        }
    }

    fn on_ask(&mut self, from: ClientId, text: String, source: Source, client_ref: Option<String>) {
        if text.trim().is_empty() {
            self.send_to(
                from,
                Event::Error {
                    turn_id: None,
                    message: "empty question".into(),
                },
            );
            return;
        }
        let turn = Turn {
            id: uuid::Uuid::new_v4().to_string(),
            text: text.clone(),
            source,
            received: Instant::now(),
            to_thinker_ms: None,
            first_text_ms: None,
            answer: String::new(),
            cancel_requested: false,
        };
        self.turns += 1;
        info!(turn_id = turn.id, ?source, "ask");
        self.broadcast(Event::Understood {
            turn_id: turn.id.clone(),
            text,
            source,
            client_ref,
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

    fn on_cancel(&mut self, turn_id: Option<String>) {
        let matches_running = self
            .running
            .as_ref()
            .is_some_and(|t| turn_id.as_deref().is_none_or(|id| id == t.id));
        if matches_running {
            let turn = self.running.as_mut().expect("running");
            if turn.cancel_requested {
                return;
            }
            turn.cancel_requested = true;
            let id = turn.id.clone();
            info!(turn_id = id, "cancel → interrupt");
            if let Some(thinker) = self.thinker {
                self.send_to(
                    thinker,
                    Event::Interrupt {
                        turn_id: id.clone(),
                    },
                );
            }
            let handle = self.handle.clone();
            let grace = self.cancel_grace;
            tokio::spawn(async move {
                tokio::time::sleep(grace).await;
                handle.send(HubMsg::CancelTimeout { turn_id: id });
            });
            return;
        }
        if let Some(id) = turn_id
            && let Some(pos) = self.queue.iter().position(|t| t.id == id)
        {
            let turn = self.queue.remove(pos).expect("position is valid");
            self.complete(
                turn,
                Outcome {
                    cancelled: true,
                    ..Default::default()
                },
            );
        }
    }

    /// Start the next waiting turn if nothing runs and a thinker is there.
    fn try_start(&mut self) {
        if self.running.is_some() {
            return;
        }
        let Some(thinker) = self.thinker else { return };
        let Some(mut turn) = self.queue.pop_front() else {
            return;
        };
        let context = ThinkContext {
            now: clock::now_rfc3339(&self.timezone),
            timezone: self.timezone.clone(),
            source: turn.source,
        };
        self.send_to(
            thinker,
            Event::Think {
                turn_id: turn.id.clone(),
                text: turn.text.clone(),
                context,
            },
        );
        turn.to_thinker_ms = Some(turn.elapsed_ms());
        self.running = Some(turn);
    }

    fn complete_running(&mut self, outcome: Outcome) {
        if let Some(turn) = self.running.take() {
            let cancelled = outcome.cancelled || turn.cancel_requested;
            self.complete(
                turn,
                Outcome {
                    cancelled,
                    ..outcome
                },
            );
        }
    }

    /// Close a turn: `error` (if any) and `done` to all surfaces, record it, journal line.
    fn complete(&mut self, turn: Turn, outcome: Outcome) {
        let timings = Timings {
            to_thinker_ms: turn.to_thinker_ms,
            first_text_ms: turn.first_text_ms,
            total_ms: turn.elapsed_ms(),
        };
        if let Some(message) = &outcome.error {
            self.broadcast(Event::Error {
                turn_id: Some(turn.id.clone()),
                message: message.clone(),
            });
        }
        self.broadcast(Event::Done {
            turn_id: turn.id.clone(),
            text: turn.answer.clone(),
            timings: timings.clone(),
            cost_usd: outcome.cost_usd,
            usage: outcome.usage.clone(),
            cancelled: outcome.cancelled,
        });
        let record = json!({
            "ts_ms": clock::now_ms(),
            "conversation_id": self.conversation_id,
            "turn_id": turn.id,
            "source": turn.source,
            "question": turn.text,
            "answer": turn.answer,
            "timings": timings,
            "cost_usd": outcome.cost_usd,
            "usage": outcome.usage,
            "session_id": outcome.session_id,
            "cancelled": outcome.cancelled,
            "error": outcome.error,
        });
        if let Err(e) = self.store.append_conversation(&record) {
            warn!("cannot write conversation: {e:#}");
        }
        info!(
            turn_id = turn.id,
            to_thinker_ms = ?timings.to_thinker_ms,
            first_text_ms = ?timings.first_text_ms,
            total_ms = timings.total_ms,
            cost_usd = ?outcome.cost_usd,
            cancelled = outcome.cancelled,
            error = ?outcome.error,
            "turn done"
        );
    }

    fn log_action(&mut self, mut entry: ActionEntry) {
        entry.input = crate::store::shorten_input(entry.input);
        if let Err(e) = self.store.append_action(&entry) {
            warn!("cannot write action log: {e:#}");
        }
        self.broadcast(Event::ActionLogged { entry });
    }

    fn status(&self) -> Event {
        Event::Status {
            core_version: CORE_VERSION.into(),
            conversation_id: self.conversation_id.clone(),
            thinker_connected: self.thinker.is_some(),
            thinker_name: self
                .thinker
                .and_then(|id| self.clients.get(&id))
                .map(|c| c.name.clone()),
            clients: self.clients.values().map(|c| c.name.clone()).collect(),
            turns: self.turns,
            running_turn: self.running.as_ref().map(|t| t.id.clone()),
            uptime_s: self.started.elapsed().as_secs(),
        }
    }

    fn send_to(&self, id: ClientId, event: Event) {
        if let Some(c) = self.clients.get(&id) {
            let _ = c.tx.send(Envelope::new(event));
        }
    }

    /// Send to every client with role `surface`.
    fn broadcast(&self, event: Event) {
        let env = Envelope::new(event);
        for c in self.clients.values().filter(|c| c.role == Role::Surface) {
            let _ = c.tx.send(env.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        hub: Hub,
        _dir: tempfile::TempDir,
        _rx: mpsc::UnboundedReceiver<HubMsg>,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let (handle, rx) = channel();
        let hub = Hub::new(
            Store::open(dir.path()).unwrap(),
            "Europe/Berlin".into(),
            Duration::from_millis(50),
            handle,
        )
        .unwrap();
        Fixture {
            hub,
            _dir: dir,
            _rx: rx,
        }
    }

    fn connect(hub: &mut Hub, id: ClientId, role: Role) -> mpsc::UnboundedReceiver<Envelope> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        hub.handle(HubMsg::Connect {
            id,
            transport: "test",
            tx,
        });
        send(
            hub,
            id,
            Event::Hello {
                role,
                name: format!("c{id}"),
            },
        );
        let welcome = rx.try_recv().unwrap();
        assert!(matches!(welcome.event, Event::Welcome { .. }));
        rx
    }

    fn send(hub: &mut Hub, id: ClientId, event: Event) {
        hub.handle(HubMsg::Incoming {
            id,
            envelope: Envelope::new(event),
        });
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Envelope>) -> Vec<Event> {
        let mut v = Vec::new();
        while let Ok(e) = rx.try_recv() {
            v.push(e.event);
        }
        v
    }

    fn kinds(events: &[Event]) -> Vec<String> {
        events
            .iter()
            .map(|e| {
                serde_json::to_value(e).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    fn ask(text: &str) -> Event {
        Event::Ask {
            text: text.into(),
            source: Source::Text,
            client_ref: Some("r1".into()),
        }
    }

    fn think_turn_id(events: &[Event]) -> String {
        events
            .iter()
            .find_map(|e| match e {
                Event::Think { turn_id, .. } => Some(turn_id.clone()),
                _ => None,
            })
            .expect("think sent")
    }

    #[tokio::test]
    async fn no_thinker_gives_error_and_done() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        send(&mut f.hub, 1, ask("Hallo"));
        let ev = drain(&mut s);
        assert_eq!(kinds(&ev), ["understood", "error", "done"]);
        assert!(matches!(&ev[2], Event::Done { text, .. } if text.is_empty()));
    }

    #[tokio::test]
    async fn full_turn_routing() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("Wie spät?"));
        let tev = drain(&mut t);
        assert_eq!(kinds(&tev), ["think"]);
        let turn = think_turn_id(&tev);
        if let Event::Think { context, .. } = &tev[0] {
            assert_eq!(context.timezone, "Europe/Berlin");
            assert!(chrono::DateTime::parse_from_rfc3339(&context.now).is_ok());
        }

        send(
            &mut f.hub,
            2,
            Event::ThinkTool {
                turn_id: turn.clone(),
                tool: "mcp__archentic__now".into(),
                input: json!({}),
            },
        );
        send(
            &mut f.hub,
            2,
            Event::ThinkDelta {
                turn_id: turn.clone(),
                text: "Es ist ".into(),
            },
        );
        send(
            &mut f.hub,
            2,
            Event::ThinkDelta {
                turn_id: turn.clone(),
                text: "acht.".into(),
            },
        );
        send(
            &mut f.hub,
            2,
            Event::ThinkDone {
                turn_id: turn.clone(),
                cost_usd: Some(0.01),
                usage: Usage::default(),
                session_id: None,
                cancelled: false,
            },
        );
        let sev = drain(&mut s);
        assert_eq!(
            kinds(&sev),
            [
                "understood",
                "action_logged",
                "working",
                "say",
                "say",
                "done"
            ]
        );
        match sev.last().unwrap() {
            Event::Done {
                text,
                timings,
                cost_usd,
                cancelled,
                ..
            } => {
                assert_eq!(text, "Es ist acht.");
                assert!(timings.to_thinker_ms.is_some() && timings.first_text_ms.is_some());
                assert_eq!(*cost_usd, Some(0.01));
                assert!(!cancelled);
            }
            _ => unreachable!(),
        }
        // thinker gets nothing meant for surfaces
        assert!(drain(&mut t).is_empty());
        let conv = std::fs::read_to_string(f.hub.store.conversation_path()).unwrap();
        assert_eq!(conv.lines().count(), 1);
    }

    #[tokio::test]
    async fn queue_runs_one_turn_at_a_time() {
        let mut f = fixture();
        let _s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("eins"));
        send(&mut f.hub, 1, ask("zwei"));
        let first = drain(&mut t);
        assert_eq!(kinds(&first), ["think"]);
        let turn = think_turn_id(&first);
        send(
            &mut f.hub,
            2,
            Event::ThinkDone {
                turn_id: turn,
                cost_usd: None,
                usage: Usage::default(),
                session_id: None,
                cancelled: false,
            },
        );
        let second = drain(&mut t);
        assert!(matches!(&second[..], [Event::Think { text, .. }] if text == "zwei"));
    }

    #[tokio::test]
    async fn permission_flow() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("frag"));
        drain(&mut t);
        drain(&mut s);
        send(
            &mut f.hub,
            2,
            Event::PermissionRequest {
                request_id: "a".into(),
                turn_id: None,
                tool: "Bash".into(),
                input: json!({"command": "ls"}),
            },
        );
        send(
            &mut f.hub,
            2,
            Event::PermissionRequest {
                request_id: "b".into(),
                turn_id: None,
                tool: "Bash".into(),
                input: json!({"command": "mkfs /dev/sda1"}),
            },
        );
        let tev = drain(&mut t);
        assert!(
            matches!(&tev[0], Event::PermissionDecision { request_id, allow: true, message: None } if request_id == "a")
        );
        assert!(
            matches!(&tev[1], Event::PermissionDecision { request_id, allow: false, message: Some(_) } if request_id == "b")
        );
        let sev = drain(&mut s);
        assert_eq!(kinds(&sev), ["action_logged", "action_logged"]);
        let log = f.hub.store.read_actions(10).unwrap();
        assert_eq!(
            log.iter().map(|e| e.decision.as_str()).collect::<Vec<_>>(),
            ["allow", "deny"]
        );
    }

    fn permission(turn_id: Option<&str>) -> Event {
        Event::PermissionRequest {
            request_id: "p".into(),
            turn_id: turn_id.map(String::from),
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
        }
    }

    fn allowed(events: &[Event]) -> bool {
        matches!(events, [Event::PermissionDecision { allow: true, .. }])
    }

    #[tokio::test]
    async fn permission_only_for_the_running_uncancelled_turn() {
        let mut f = fixture();
        let _s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        // no turn running
        send(&mut f.hub, 2, permission(None));
        assert!(!allowed(&drain(&mut t)));
        send(&mut f.hub, 1, ask("lang"));
        let turn = think_turn_id(&drain(&mut t));
        // a stale turn id
        send(&mut f.hub, 2, permission(Some("old")));
        assert!(!allowed(&drain(&mut t)));
        send(&mut f.hub, 2, permission(Some(&turn)));
        assert!(allowed(&drain(&mut t)));
        // after cancel: denied, also after the core closed the turn itself
        send(&mut f.hub, 1, Event::Cancel { turn_id: None });
        drain(&mut t);
        send(&mut f.hub, 2, permission(Some(&turn)));
        let ev = drain(&mut t);
        assert!(
            matches!(&ev[..], [Event::PermissionDecision { allow: false, message: Some(m), .. }] if m.contains("not running"))
        );
        f.hub.handle(HubMsg::CancelTimeout {
            turn_id: turn.clone(),
        });
        send(&mut f.hub, 2, permission(Some(&turn)));
        assert!(!allowed(&drain(&mut t)));
        let log = f.hub.store.read_actions(10).unwrap();
        assert_eq!(
            log.iter().filter(|e| e.decision == "allow").count(),
            1,
            "{log:?}"
        );
    }

    #[tokio::test]
    async fn surfaces_cannot_send_think_events() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        send(
            &mut f.hub,
            1,
            Event::ThinkDelta {
                turn_id: "x".into(),
                text: "hi".into(),
            },
        );
        assert_eq!(kinds(&drain(&mut s)), ["error"]);
    }

    #[tokio::test]
    async fn cancel_sends_interrupt_and_done_cancelled() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("lang"));
        let turn = think_turn_id(&drain(&mut t));
        send(
            &mut f.hub,
            2,
            Event::ThinkDelta {
                turn_id: turn.clone(),
                text: "Also ".into(),
            },
        );
        send(&mut f.hub, 1, Event::Cancel { turn_id: None });
        assert!(matches!(&drain(&mut t)[..], [Event::Interrupt { turn_id }] if *turn_id == turn));
        // deltas after cancel are not spoken
        send(
            &mut f.hub,
            2,
            Event::ThinkDelta {
                turn_id: turn.clone(),
                text: "weiter".into(),
            },
        );
        send(
            &mut f.hub,
            2,
            Event::ThinkDone {
                turn_id: turn,
                cost_usd: None,
                usage: Usage::default(),
                session_id: None,
                cancelled: true,
            },
        );
        let sev = drain(&mut s);
        assert_eq!(kinds(&sev), ["understood", "say", "done"]);
        assert!(
            matches!(sev.last().unwrap(), Event::Done { cancelled: true, text, .. } if text == "Also ")
        );
    }

    #[tokio::test]
    async fn cancel_timeout_closes_turn() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("lang"));
        let turn = think_turn_id(&drain(&mut t));
        send(
            &mut f.hub,
            1,
            Event::Cancel {
                turn_id: Some(turn.clone()),
            },
        );
        f.hub.handle(HubMsg::CancelTimeout { turn_id: turn });
        let sev = drain(&mut s);
        assert!(matches!(
            sev.last().unwrap(),
            Event::Done {
                cancelled: true,
                ..
            }
        ));
        assert!(f.hub.running.is_none());
    }

    #[tokio::test]
    async fn thinker_disconnect_during_turn() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("eins"));
        send(&mut f.hub, 1, ask("zwei"));
        drain(&mut t);
        f.hub.handle(HubMsg::Disconnect { id: 2 });
        let sev = drain(&mut s);
        assert_eq!(
            kinds(&sev),
            ["understood", "understood", "error", "done", "error", "done"]
        );
        assert!(f.hub.running.is_none() && f.hub.queue.is_empty());
    }

    #[tokio::test]
    async fn second_thinker_replaces_first() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t1 = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("eins"));
        drain(&mut t1);
        let mut t2 = connect(&mut f.hub, 3, Role::Thinker);
        // old thinker's sender was dropped
        assert!(matches!(
            t1.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
        assert_eq!(kinds(&drain(&mut s)), ["understood", "error", "done"]);
        // its late disconnect changes nothing
        f.hub.handle(HubMsg::Disconnect { id: 2 });
        assert_eq!(f.hub.thinker, Some(3));
        send(&mut f.hub, 1, ask("zwei"));
        assert_eq!(kinds(&drain(&mut t2)), ["think"]);
    }

    #[tokio::test]
    async fn status_reply() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let _t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, Event::StatusRequest {});
        match &drain(&mut s)[..] {
            [
                Event::Status {
                    thinker_connected: true,
                    thinker_name: Some(n),
                    clients,
                    ..
                },
            ] => {
                assert_eq!(n, "c2");
                assert_eq!(clients.len(), 2);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn mcp_action_gets_running_turn() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("eins"));
        let turn = think_turn_id(&drain(&mut t));
        f.hub.handle(HubMsg::Action {
            entry: ActionEntry {
                ts_ms: 1,
                turn_id: None,
                kind: "mcp".into(),
                tool: "mcp__archentic__now".into(),
                input: json!({}),
                decision: "info".into(),
                reason: String::new(),
            },
        });
        let sev = drain(&mut s);
        assert!(
            matches!(sev.last().unwrap(), Event::ActionLogged { entry } if entry.turn_id.as_deref() == Some(turn.as_str()))
        );
    }
}
