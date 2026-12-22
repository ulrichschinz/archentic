//! The hub: one task that owns all state and routes events between clients.
//!
//! Transports (WebSocket, Unix socket) and the MCP endpoint talk to it through a [`HubHandle`].
//! Each client gets an unbounded channel of outgoing [`Envelope`]s; dropping that channel's
//! sender (e.g. when a thinker is replaced) makes the transport close the connection.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use protocol::{
    ActionEntry, Envelope, Event, Lane, PROTOCOL_VERSION, Role, Source, TalkAction, ThinkContext,
    Timings, TurnTempo, Usage, VoiceInfo, VoiceTimings,
};
use serde_json::json;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::{
    clock,
    dream::{self, Dream, DreamOp},
    guardian::{self, Assessment, Risk},
    memory::Memory,
    persona::Personas,
    snapshot::{Snapper, SnapshotOutcome, Snapshotter},
    speech::SentenceSplitter,
    stage::{self, Stage, StageFiles, StageOp},
    store::Store,
    working,
};

pub mod agenda;
pub mod mappe;
pub mod session;

pub use agenda::{AgendaConfig, AgendaOp, LaneDenial, lane_offers_tool, lane_policy};
pub use mappe::{HubEffects, MappeOp};
pub use session::SessionOp;

pub type ClientId = u64;

pub const CORE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Said to the person when there is no thinker.
pub const NO_THINKER: &str = "Gerade ist kein Denker verbunden, ich kann nicht antworten.";
/// Said when the thinker disappears in the middle of a turn.
pub const THINKER_LOST: &str = "Der Denker ist weg, die Antwort ist abgebrochen.";
/// Said when the thinker was replaced by a new one in the middle of a turn.
pub const THINKER_REPLACED: &str = "Ein neuer Denker hat übernommen, die Antwort ist abgebrochen.";
/// Said when the talk key is pressed but the `audio` service is not connected.
pub const NO_AUDIO: &str = "Ich kann gerade nicht hören: der Ton-Dienst läuft nicht.";

/// Client name (`hello.name`) of the sound service.
pub const AUDIO_CLIENT: &str = "audio";
/// Name `archyctl` gives itself in `hello` (it connects for every talk key press).
pub const ARCHYCTL_CLIENT: &str = "archyctl";
/// Surfaces that show the stage: the shell's layer and the stage page (in the shell or a browser).
pub const STAGE_CLIENTS: [&str; 2] = ["shell", "stage-page"];
/// The result of `stage_show` (JSON: a field `screen`) or `stage_update` (text: a line more)
/// with [`STAGE_NOT_SHOWN`].
fn not_shown(result: String) -> String {
    match serde_json::from_str::<serde_json::Value>(&result) {
        Ok(serde_json::Value::Object(mut o)) => {
            o.insert("screen".into(), STAGE_NOT_SHOWN.into());
            serde_json::Value::Object(o).to_string()
        }
        _ => format!("{result}\n{STAGE_NOT_SHOWN}"),
    }
}

/// Added to the result of `stage_show`/`stage_update` when no surface shows the stage.
pub const STAGE_NOT_SHOWN: &str = "Achtung: gerade zeigt kein Bildschirm die Bühne. Sag das \
     Wichtige in Worten, bei einer Auswahl die Möglichkeiten kurz mit Nummer.";
/// How long after `done` the core waits for `sounding` seq 0 before it writes the voice timings
/// without the first sound.
pub const TIMED_GRACE: Duration = Duration::from_secs(30);
/// How long a confirmation waits for the person before it counts as no.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);
/// A spoken turn with no text from the thinker this long after `ask` gets [`FILLER`].
pub const FILLER_AFTER: Duration = Duration::from_millis(2500);
/// Said when the thinker takes long to start (2-s rule).
pub const FILLER: &str = "Einen Moment.";
/// Said when a spoken answer to a confirmation is neither yes nor no.
pub const SAY_YES_OR_NO: &str = "Bitte sag ja oder nein.";
/// Without a running turn, at most one snapshot pair per this time.
pub const UNTURNED_SNAPSHOT_INTERVAL: Duration = Duration::from_secs(60);
/// Told to the model when a call waits in a turn that is cancelled.
pub const TURN_CANCELLED: &str = "Die Runde wurde abgebrochen, deshalb ist das nicht ausgeführt.";

tokio::task_local! {
    /// The lane of the thinker session whose call the core's MCP endpoint handles right now
    /// (from `?lane=` in the session's MCP URL). Set around each tool call in `mcp.rs`.
    pub static MCP_LANE: Lane;
}

/// The lane of the MCP call this task works on, if the thinker said it.
pub fn mcp_lane() -> Option<Lane> {
    MCP_LANE.try_with(|l| *l).ok()
}

tokio::task_local! {
    /// Which run of its lane the session works on whose call the core's MCP endpoint handles
    /// right now (step 7b: several background runs at once): the request id or the turn id, from
    /// `&request_id=` / `&turn_id=` in the session's MCP URL.
    pub static MCP_RUN: String;
}

/// The run (request id or turn id) of the MCP call this task works on, if the thinker said it.
pub fn mcp_run() -> Option<String> {
    MCP_RUN.try_with(|r| r.clone()).ok()
}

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
        /// The lane of the session whose MCP call wrote it (see [`mcp_lane`]); `None` = unknown.
        lane: Option<Lane>,
        /// Which run of that lane (see [`mcp_run`]); `None` = unknown.
        run: Option<String>,
    },
    /// The thinker did not confirm an `interrupt` in time.
    CancelTimeout {
        turn_id: String,
    },
    /// No `sounding` seq 0 came in time after `done`: write the voice timings without it.
    TimedTimeout {
        turn_id: String,
    },
    /// A snapshot pair is done: for the turn `turn_id`, or (`None`) for calls without a turn.
    SnapshotDone {
        turn_id: Option<String>,
        outcome: SnapshotOutcome,
    },
    /// Nobody answered the confirmation in time.
    ConfirmTimeout {
        confirm_id: String,
    },
    /// 2-s rule: time to say [`FILLER`] if the spoken turn is still silent.
    FillerDue {
        turn_id: String,
    },
    /// Step 5: may a tool of a module (proxied through the core's MCP endpoint) run? The hub
    /// applies the same guardian rules as for the thinker's `permission_request` (risk class,
    /// snapshot before `change`, confirmation for `outside`/grey zone) and answers on `reply`.
    /// `declared_risk` is the `risk` from the module's manifest (`read`, `change`, `final`,
    /// `outside`). See docs/project/contracts/step5-contract.md.
    Authorize {
        tool: String,
        input: serde_json::Value,
        declared_risk: Option<String>,
        reply: tokio::sync::oneshot::Sender<Authorization>,
        /// The lane of the session that called the tool (see [`mcp_lane`]); `None` = unknown.
        lane: Option<Lane>,
        /// Which run of that lane (see [`mcp_run`]); `None` = unknown.
        run: Option<String>,
    },
    /// Step 5: the connected capability modules (from `modules.rs`). Their names show up in
    /// `status.clients` as `module:<name>`; with `tools_changed` the thinker gets
    /// `tools_changed {modules}`.
    Modules {
        connected: Vec<String>,
        tools_changed: bool,
    },
    /// Step 6: a stage tool of the core's MCP endpoint (`stage_show`, …). The hub applies it
    /// (with the running turn), broadcasts `stage` if it changed, and answers with the text for
    /// the model or an error.
    Stage {
        op: StageOp,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
    /// Step 6: time to look at the files of `document` cards (every 500 ms).
    StageTick,
    /// Step 7: a request or notice tool of the core's MCP endpoint (`request_open`, …). The hub
    /// applies it and answers with the text for the model or an error.
    Agenda {
        op: AgendaOp,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
        lane: Option<Lane>,
    },
    /// Step 7: every second: due requests (reminders, background runs) and notices (tact).
    AgendaTick,
    /// Step 7: the active persona changed (a persona tool): `status` to every client.
    PersonaChanged,
    /// Step 7: a dream tool of the core's MCP endpoint (`dream_report`, `dream_proposals`,
    /// `dream_accept`, `dream_reject`), applied with the lane of the running turn.
    Dream {
        op: DreamOp,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
        lane: Option<Lane>,
    },
    /// Step 7b: a limit bit somewhere outside the hub: into `limits.jsonl`, and a `notice` to
    /// the surfaces (at most one per limit and hour). See [`crate::limits`].
    Limit {
        hit: crate::limits::LimitHit,
    },
    /// Step 7b: a session tool of the core's MCP endpoint (`session_fresh`, `session_keep`,
    /// `handover_write`).
    Session {
        op: SessionOp,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
        lane: Option<Lane>,
    },
    /// Step 8: a Mappe tool of the core's MCP endpoint (`mappe_list`, `mappe_show`,
    /// `mappe_open`, `mappe_propose`, `mappe_revise`).
    Mappe {
        op: MappeOp,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
        lane: Option<Lane>,
        run: Option<String>,
    },
    /// Step 8: an answer to a card was carried out (see [`mappe`]).
    MappeAnswered {
        ticket: u64,
        outcome: crate::mappe::Outcome,
    },
    /// Step 8: the person said yes to a card that calls exactly this tool: the guardian takes
    /// the card as the yes for this one call (never-list and snapshot as always).
    CardApproval {
        tool: String,
        input: serde_json::Value,
        card: String,
    },
}

/// Answer to [`HubMsg::Authorize`].
#[derive(Debug, Clone, PartialEq)]
pub struct Authorization {
    pub allow: bool,
    /// Shown to the model if denied.
    pub message: Option<String>,
    /// Snapshots taken before the action, e.g. `root#41`.
    pub snapshots: Vec<String>,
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
        let _ = self.tx.send(HubMsg::Action {
            entry,
            lane: mcp_lane(),
            run: mcp_run(),
        });
    }

    /// A limit bit (step 7b): the hub writes it to `limits.jsonl` and tells the surfaces, at
    /// most once per limit and hour. For every part of the core outside the hub; inside it:
    /// `Hub::record_limit`. Names: [`crate::limits::NAMES`].
    pub fn record_limit(&self, hit: crate::limits::LimitHit) {
        self.send(HubMsg::Limit { hit });
    }

    pub fn send(&self, msg: HubMsg) {
        let _ = self.tx.send(msg);
    }

    /// Apply a stage tool (step 6) and wait for the text for the model.
    pub async fn stage(&self, op: StageOp) -> Result<String, String> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(HubMsg::Stage { op, reply });
        rx.await
            .unwrap_or_else(|_| Err("Der Kern antwortet nicht.".into()))
    }

    /// Apply a request or notice tool (step 7) and wait for the text for the model.
    pub async fn agenda(&self, op: AgendaOp) -> Result<String, String> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(HubMsg::Agenda {
            op,
            reply,
            lane: mcp_lane(),
        });
        rx.await
            .unwrap_or_else(|_| Err("Der Kern antwortet nicht.".into()))
    }

    /// Apply a dream tool (step 7) and wait for the text for the model.
    pub async fn dream(&self, op: DreamOp) -> Result<String, String> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(HubMsg::Dream {
            op,
            reply,
            lane: mcp_lane(),
        });
        rx.await
            .unwrap_or_else(|_| Err("Der Kern antwortet nicht.".into()))
    }

    /// Apply a session tool (step 7b) and wait for the text for the model.
    pub async fn session(&self, op: SessionOp) -> Result<String, String> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(HubMsg::Session {
            op,
            reply,
            lane: mcp_lane(),
        });
        rx.await
            .unwrap_or_else(|_| Err("Der Kern antwortet nicht.".into()))
    }

    /// Apply a Mappe tool (step 8) and wait for the text for the model.
    pub async fn mappe(&self, op: MappeOp) -> Result<String, String> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(HubMsg::Mappe {
            op,
            reply,
            lane: mcp_lane(),
            run: mcp_run(),
        });
        rx.await
            .unwrap_or_else(|_| Err("Der Kern antwortet nicht.".into()))
    }

    /// Ask the guardian whether a tool call may run (snapshot and confirmation included); waits
    /// until it is decided. The hub writes the decision to the action log (`kind: "mcp"`).
    pub async fn authorize(
        &self,
        tool: impl Into<String>,
        input: serde_json::Value,
        declared_risk: Option<String>,
    ) -> Authorization {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(HubMsg::Authorize {
            tool: tool.into(),
            input,
            declared_risk,
            reply,
            lane: mcp_lane(),
            run: mcp_run(),
        });
        rx.await.unwrap_or(Authorization {
            allow: false,
            message: Some("Der Kern antwortet nicht.".into()),
            snapshots: Vec::new(),
        })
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
    /// From `hello` (r6: a thinker with [`protocol::CAPABILITY_UPDATED_INPUT`] gets shielded
    /// searches).
    capabilities: Vec<String>,
}

#[derive(Debug)]
struct Turn {
    id: String,
    text: String,
    source: Source,
    /// The person spoke (talk key or spoken check): cards shown in this turn answer aloud
    /// when chosen.
    spoken: bool,
    received: Instant,
    to_thinker_ms: Option<u64>,
    first_text_ms: Option<u64>,
    answer: String,
    cancel_requested: bool,
    /// Set for turns whose answer is spoken: cuts the answer into `speak` sentences.
    speech: Option<Speech>,
    /// Snapshot pair of this turn (taken before its first change).
    snapshot: SnapState,
    /// The handover turn of step 7b (see [`session`]): a turn of the main session the person
    /// neither hears nor sees; nothing of it goes to the surfaces or into the conversation.
    hidden: bool,
    /// Tool uses the thinker reported in this turn (for the size of the session).
    tools: u32,
    /// Sent to the thinker with `fresh_session` (step 7b).
    fresh: bool,
}

/// Snapshot pair of a turn.
#[derive(Debug, Default)]
enum SnapState {
    #[default]
    None,
    /// Being taken; these authorizations wait for it.
    Taking(Vec<u64>),
    /// Taken (`taken`) or failed (`errors`).
    Done {
        taken: Vec<String>,
        errors: Vec<String>,
    },
}

/// Who waits for an authorization.
#[derive(Debug)]
enum Origin {
    /// The thinker's `permission_request`.
    Thinker {
        client: ClientId,
        request_id: String,
    },
    /// [`HubMsg::Authorize`] (a tool behind the core's MCP endpoint).
    Reply(tokio::sync::oneshot::Sender<Authorization>),
}

/// A tool call the guardian has not decided yet (waiting for a confirmation or a snapshot).
#[derive(Debug)]
struct PendingAuth {
    origin: Origin,
    /// `permission` or `mcp` (action log).
    kind: &'static str,
    tool: String,
    input: serde_json::Value,
    /// The working directory the thinker reported ([`guardian::reported_cwd`]).
    cwd: Option<String>,
    turn_id: Option<String>,
    assessment: Assessment,
    /// The open confirmation, while the person is asked.
    confirm: Option<String>,
    /// How the person said yes.
    confirmed_via: Option<String>,
}

/// Sentence cutting of a turn that is answered aloud.
#[derive(Debug)]
struct Speech {
    splitter: SentenceSplitter,
    next_seq: u32,
    play: bool,
}

impl Speech {
    fn new(play: bool) -> Self {
        Self {
            splitter: SentenceSplitter::new(),
            next_seq: 0,
            play,
        }
    }

    fn speak(&mut self, turn_id: &str, text: String) -> Event {
        let seq = self.next_seq;
        self.next_seq += 1;
        Event::Speak {
            turn_id: turn_id.to_string(),
            seq,
            text,
            play: self.play,
        }
    }

    /// `speak` events for the sentences `text` completed.
    fn push(&mut self, turn_id: &str, text: &str) -> Vec<Event> {
        self.splitter
            .push(text)
            .into_iter()
            .map(|s| self.speak(turn_id, s))
            .collect()
    }

    /// The thinker pauses the text for a tool (a web search can take seconds): speak what is
    /// there now. Otherwise a lead-in like "Ich schaue kurz nach." waits for the next text to
    /// decide where the sentence ends, and the person hears nothing until the tool is done.
    fn flush(&mut self, turn_id: &str) -> Option<Event> {
        self.finish(turn_id)
    }

    /// The rest of the answer as the last `speak`.
    fn finish(&mut self, turn_id: &str) -> Option<Event> {
        let rest = self.splitter.finish()?;
        Some(self.speak(turn_id, rest))
    }
}

/// Voice timings of a spoken turn, kept until `sounding` seq 0 arrives or [`TIMED_GRACE`] after
/// `done`.
#[derive(Debug)]
struct VoiceRound {
    /// The recognised question.
    text: String,
    /// `voice` (talk key) or `check` (spoken check from a file).
    source: Source,
    voice: VoiceInfo,
    timings: VoiceTimings,
    /// The turn is done (its timeout is scheduled).
    done: bool,
    /// Tempo of the turn (from `think_done`), written into the same line of `timings.jsonl`.
    tempo: Option<TempoLine>,
}

/// The thinker's tempo of a main turn and what goes with it into `timings.jsonl` (Tempo, part A,
/// read by `archyctl tempo`).
#[derive(Debug, Clone)]
struct TempoLine {
    tempo: TurnTempo,
    /// The core's own timings of the turn (from receiving `ask`).
    turn: Timings,
    session_id: Option<String>,
    cancelled: bool,
}

impl TempoLine {
    /// Add the fields to a `timings.jsonl` record.
    fn add_to(&self, record: &mut serde_json::Value) {
        record["tempo"] = json!(self.tempo);
        record["turn"] = json!(self.turn);
        record["session_id"] = json!(self.session_id);
        if self.cancelled {
            record["cancelled"] = json!(true);
        }
    }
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
    /// What came before the first word (Tempo, part A), from the thinker's `think_done`.
    tempo: Option<TurnTempo>,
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
    /// Send `speak` for text/check turns too.
    speak_text_turns: bool,
    /// See [`TIMED_GRACE`] (shorter in tests).
    timed_grace: Duration,
    /// Spoken turns whose `timed` is not yet sent, by turn id.
    voice_rounds: HashMap<String, VoiceRound>,
    /// When the talk key was last pressed (wall clock, ms): a spoken question released before
    /// that is superseded by the new press.
    last_talk_start_ms: u64,
    /// Takes the snapshot pairs (snapper; a fake in tests).
    snapshotter: Arc<dyn Snapshotter>,
    /// See [`CONFIRM_TIMEOUT`] (shorter in tests).
    confirm_timeout: Duration,
    /// See [`FILLER_AFTER`].
    filler_after: Duration,
    /// Fixed guardian environment (tests); `None`: read the machine at each decision.
    guardian_env: Option<guardian::Env>,
    /// Undecided tool calls by id.
    auths: HashMap<u64, PendingAuth>,
    next_auth: u64,
    /// Open confirmations: confirm id → authorization id. At most one is open at a time.
    confirms: HashMap<String, u64>,
    /// Authorizations waiting to ask until the open confirmation is settled (one question at a
    /// time: the surfaces show one, and a spoken yes answers exactly the question just heard).
    confirm_queue: VecDeque<u64>,
    /// Snapshot pair for calls without a turn: when, which, and who waits for one being taken.
    unturned_last: Option<(Instant, Vec<String>)>,
    unturned_waiting: Option<Vec<u64>>,
    /// Connected capability modules (see [`HubMsg::Modules`]).
    modules: Vec<String>,
    /// The cards in the middle of the screen (step 6).
    stage: Stage,
    /// Requests, lanes and notices (step 7), see [`agenda`].
    agenda: agenda::Agenda,
    /// Archy's memory and the personas (step 7), for the context of every turn and `status`.
    memory: Option<Arc<Memory>>,
    personas: Option<Arc<Personas>>,
    /// The nightly look back (step 7).
    dream: Dream,
    /// The size of the main session and its fresh start (step 7b), see [`session`].
    session: session::SessionCtl,
    /// The Markdown export of the shared brain (step 7b): after every dream run.
    brain_export: Option<Arc<crate::brain_export::Exporter>>,
    /// The person's cockpit (step 8): `USER.md` into the conversation's context, the handover
    /// as a journal entry, and the protected paths the guardian asks about.
    cockpit: Option<Arc<crate::cockpit::Cockpit>>,
    /// The person's shared skills: their overview goes into the context of a turn.
    skills: Option<Arc<crate::skills::Skills>>,
    /// The Mappe (step 8), see [`mappe`].
    mappe: mappe::MappeState,
    /// Step 8d: which runs have foreign content in them (see [`crate::taint`]).
    taint: crate::taint::Tracker,
    /// Step 8d: the cockpit, for its protected paths (`cockpit_dir`, else `brain_dir`).
    cockpit_root: Option<std::path::PathBuf>,
    /// Step 8d: fixed rule stages (tests); `None`: read `guardian.toml` at each decision.
    rule_stages: Option<crate::rules::Stages>,
}

impl Hub {
    pub fn new(
        store: Store,
        timezone: String,
        cancel_grace: Duration,
        handle: HubHandle,
    ) -> anyhow::Result<Self> {
        let conversation_id = store.conversation_id()?;
        let agenda = agenda::Agenda::new(store.dir(), &timezone);
        Ok(Self {
            conversation_id,
            cancel_grace,
            handle,
            clients: BTreeMap::new(),
            thinker: None,
            queue: VecDeque::new(),
            running: None,
            turns: 0,
            started: Instant::now(),
            speak_text_turns: false,
            timed_grace: TIMED_GRACE,
            voice_rounds: HashMap::new(),
            last_talk_start_ms: 0,
            snapshotter: Arc::new(Snapper::default()),
            confirm_timeout: CONFIRM_TIMEOUT,
            filler_after: FILLER_AFTER,
            guardian_env: None,
            auths: HashMap::new(),
            next_auth: 1,
            confirms: HashMap::new(),
            confirm_queue: VecDeque::new(),
            unturned_last: None,
            unturned_waiting: None,
            modules: Vec::new(),
            stage: Stage::new(),
            agenda,
            memory: None,
            personas: None,
            dream: Dream::new(store.dir(), &timezone),
            session: session::SessionCtl::new(store.dir()),
            brain_export: None,
            cockpit: None,
            skills: None,
            mappe: Default::default(),
            taint: crate::taint::Tracker::default(),
            cockpit_root: None,
            rule_stages: None,
            store,
            timezone,
        })
    }

    /// The person's cockpit (step 8): `USER.md` goes into the context of the conversation, the
    /// handover of a fresh session becomes a journal entry, the guardian asks before the
    /// model changes a protected path of it, and the dream report goes to
    /// `memory/archy/dreaming/` (see [`Hub::with_brain`]).
    pub fn with_cockpit(mut self, cockpit: Arc<crate::cockpit::Cockpit>) -> Self {
        self.session.journal = Some(cockpit.clone());
        // step 8d: the rule cockpit_protected knows the cockpit too
        if self.cockpit_root.is_none() {
            self.cockpit_root = Some(cockpit.root().to_path_buf());
        }
        self.cockpit = Some(cockpit);
        self
    }

    /// The person's shared skills (`None` = no source configured).
    pub fn with_skills(mut self, skills: Option<Arc<crate::skills::Skills>>) -> Self {
        self.skills = skills;
        self
    }

    /// INTEGRATION POINT for the Mappe (step 8c): the dream's proposals become cards through
    /// this (see [`crate::cockpit::ProposalCards`]).
    pub fn with_proposal_cards(mut self, cards: Arc<dyn crate::cockpit::ProposalCards>) -> Self {
        self.dream.set_cards(cards);
        self
    }

    /// The shared brain (step 7b): requests, dream reports, memory and lessons in
    /// [`crate::brain::Brain::root`]; the Markdown export after every dream run.
    pub fn with_brain(
        mut self,
        brain: &crate::brain::Brain,
        exporter: Arc<crate::brain_export::Exporter>,
    ) -> Self {
        self.agenda.set_brain_root(brain.root());
        self.dream.set_brain_root(brain.root());
        // step 8: memory and reports in the cockpit when there is one
        self.dream.set_dirs(
            brain.memory_dir(),
            brain.dreams_dir(),
            brain.cockpit_dir().is_some(),
        );
        self.session.brain_root = brain.root().to_path_buf();
        self.brain_export = Some(exporter);
        self.cockpit_root = brain
            .cockpit_dir()
            .or(brain.brain_dir())
            .map(std::path::Path::to_path_buf);
        self
    }

    /// Memory and personas (step 7): into the context of every turn, the persona into `status`.
    pub fn with_personal(mut self, memory: Arc<Memory>, personas: Arc<Personas>) -> Self {
        self.memory = Some(memory);
        self.personas = Some(personas);
        self
    }

    /// The files of the stage, for the `/stage/file/<token>` handler.
    pub fn stage_files(&self) -> StageFiles {
        self.stage.files()
    }

    /// How snapshots are taken (default: snapper).
    pub fn with_snapshotter(mut self, snapshotter: Arc<dyn Snapshotter>) -> Self {
        self.snapshotter = snapshotter;
        self
    }

    /// Also answer text and check turns aloud (`speak_text_turns` in `core.toml`).
    pub fn with_speak_text_turns(mut self, on: bool) -> Self {
        self.speak_text_turns = on;
        self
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
                        capabilities: Vec::new(),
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
            HubMsg::Limit { hit } => {
                self.record_limit(hit);
                self.deliver_notices();
            }
            HubMsg::Action {
                mut entry,
                lane,
                run,
            } => {
                if entry.turn_id.is_none() {
                    entry.turn_id = self
                        .lane_turn_for_action(&entry.tool, lane, run.as_deref())
                        .or_else(|| {
                            // a lane run's entry never goes to the person's turn
                            lane.is_none_or(|l| l == Lane::Main)
                                .then(|| self.running.as_ref().map(|t| t.id.clone()))
                                .flatten()
                        });
                }
                self.log_action(entry);
            }
            HubMsg::CancelTimeout { turn_id } => {
                if self.lane_cancel_timeout(&turn_id) {
                    return;
                }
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
            HubMsg::Authorize {
                tool,
                input,
                declared_risk,
                reply,
                lane,
                run,
            } => {
                // a core tool granted to a background or dream run belongs to that run
                let Err(reply) = self.authorize_for_lane(
                    &tool,
                    &input,
                    declared_risk.as_deref(),
                    reply,
                    lane,
                    run.as_deref(),
                ) else {
                    return;
                };
                let running = self.running.as_ref();
                if running.is_some_and(|t| t.cancel_requested) {
                    let _ = reply.send(Authorization {
                        allow: false,
                        message: Some(TURN_CANCELLED.into()),
                        snapshots: Vec::new(),
                    });
                    return;
                }
                let turn_id = running.map(|t| t.id.clone());
                self.authorize(
                    Origin::Reply(reply),
                    "mcp",
                    tool,
                    input,
                    None,
                    declared_risk.as_deref(),
                    turn_id,
                );
            }
            HubMsg::SnapshotDone { turn_id, outcome } => self.on_snapshot_done(turn_id, outcome),
            HubMsg::ConfirmTimeout { confirm_id } => {
                self.resolve_confirm(&confirm_id, false, "timeout");
            }
            HubMsg::FillerDue { turn_id } => self.on_filler_due(&turn_id),
            HubMsg::Modules {
                connected,
                tools_changed,
            } => {
                info!(modules = ?connected, tools_changed, "modules changed");
                self.modules = connected;
                if tools_changed && let Some(thinker) = self.thinker {
                    self.send_to(
                        thinker,
                        Event::ToolsChanged {
                            modules: self.modules.clone(),
                        },
                    );
                }
            }
            HubMsg::Stage { op, reply } => {
                let ctx = stage::OpContext {
                    turn_id: self.running.as_ref().map(|t| t.id.clone()),
                    spoken: self.running.as_ref().is_some_and(|t| t.spoken),
                    silent: self
                        .running
                        .as_ref()
                        .and_then(|t| t.speech.as_ref())
                        .is_some_and(|sp| !sp.play),
                    guardian_env: self.guardian_env.clone(),
                };
                let shows = matches!(op, StageOp::Show(_) | StageOp::Update(_));
                if let Some((what, max, wanted)) = self.stage.over_limit(&op) {
                    self.record_limit(
                        crate::limits::LimitHit::new(
                            crate::limits::STAGE_LIMITS,
                            max,
                            Lane::Main,
                            format!(
                                "Ich wollte {wanted} {what} zeigen, es passen aber höchstens {max}."
                            ),
                        )
                        .wanted(wanted)
                        .turn(ctx.turn_id.clone()),
                    );
                }
                let out = self.stage.apply(op, &ctx);
                if out.changed {
                    self.broadcast_stage();
                    self.mappe_stage_changed();
                }
                // principle 4: without a screen the conversation has to carry it
                let result = match out.result {
                    Ok(text) if shows && !self.stage_on_screen() => Ok(not_shown(text)),
                    r => r,
                };
                let _ = reply.send(result);
            }
            HubMsg::Dream { op, reply, lane } => {
                let result = self.on_dream_op(op, lane);
                let _ = reply.send(result);
                self.deliver_notices();
            }
            HubMsg::StageTick => {
                if self.stage.has_documents() && self.stage.check_documents() {
                    self.broadcast_stage();
                }
            }
            HubMsg::Agenda { op, reply, lane } => {
                let result = self.on_agenda_op(op, lane);
                let _ = reply.send(result);
                self.deliver_notices();
            }
            HubMsg::Session { op, reply, lane } => {
                let result = self.on_session_op(op, lane);
                let _ = reply.send(result);
            }
            HubMsg::Mappe {
                op,
                reply,
                lane,
                run,
            } => {
                let result = self.on_mappe_op(op, lane, run);
                let _ = reply.send(result);
            }
            HubMsg::MappeAnswered { ticket, outcome } => {
                self.on_mappe_answered(ticket, outcome);
            }
            HubMsg::CardApproval { tool, input, card } => {
                self.add_card_approval(tool, input, card);
            }
            HubMsg::AgendaTick => {
                self.agenda_tick();
                self.session_tick();
                self.mappe_tick();
            }
            HubMsg::PersonaChanged => {
                let status = self.status();
                self.broadcast(status);
            }
            HubMsg::TimedTimeout { turn_id } => {
                if let Some(round) = self.voice_rounds.remove(&turn_id) {
                    debug!(turn_id, "no first sound in time, timings without it");
                    self.emit_timed(turn_id, round);
                }
            }
        }
    }

    fn on_event(&mut self, id: ClientId, event: Event) {
        let is_thinker = self.thinker == Some(id);
        // think_* of a background or dream run (step 7): its own lane, not the main queue
        if is_thinker && let Some(lane) = self.lane_event_target(&event) {
            self.on_lane_event(id, lane, event);
            return;
        }
        match event {
            Event::Hello {
                role,
                name,
                capabilities,
            } => self.on_hello(id, role, name, capabilities),
            Event::StatusRequest {} => {
                let status = self.status();
                self.send_to(id, status);
            }
            Event::Ask {
                text,
                source,
                client_ref,
                voice,
            } => self.on_ask(id, text, source, client_ref, voice),
            Event::Cancel { turn_id } => self.on_cancel(turn_id),
            // step 8e: runway's results decide about foreign text (mail in its inbox)
            Event::ThinkToolResult {
                turn_id,
                tool,
                result,
            } if is_thinker => self.note_foreign_result(&tool, &result, &turn_id),
            Event::PersonaSwitch { persona } if !is_thinker => self.on_persona_switch(id, &persona),
            Event::DreamStart { .. } if is_thinker => {
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message: "only a surface starts a dream".into(),
                    },
                );
            }
            Event::DreamStart { since, force } => self.on_dream_start(id, since, force),
            Event::SessionCommand { .. } if is_thinker => {
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message: "only a surface sends session_command (the thinker uses the \
                                  session tools)"
                            .into(),
                    },
                );
            }
            Event::SessionCommand { action, days } => self.on_session_command(id, action, days),
            Event::Talk { action } => self.on_talk(action),
            // the thinker must not answer its own confirmations
            Event::ConfirmAnswer { .. } if is_thinker => {
                warn!(client = id, "the thinker sent confirm_answer, ignored");
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message: "only the person answers a confirmation (from a surface)".into(),
                    },
                );
            }
            Event::ConfirmAnswer { confirm_id, allow } => {
                let via = match self.clients.get(&id) {
                    Some(c) if c.name == ARCHYCTL_CLIENT => "cli",
                    _ => "click",
                };
                if !self.resolve_confirm(&confirm_id, allow, via) {
                    self.send_to(
                        id,
                        Event::Error {
                            turn_id: None,
                            message: format!(
                                "no open confirmation {confirm_id} (already settled or unknown)"
                            ),
                        },
                    );
                }
            }
            Event::StageChoose { .. } | Event::StageNav { .. } | Event::StageDismiss {}
                if is_thinker =>
            {
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message: "only a surface changes the stage this way (the thinker uses \
                                  the stage tools)"
                            .into(),
                    },
                );
            }
            Event::StageChoose { card_id, index } => self.on_stage_choose(id, &card_id, index),
            Event::StageNav { card_id, page } => match self.stage.nav(&card_id, page) {
                Ok(()) => self.broadcast_stage(),
                Err(message) => self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message,
                    },
                ),
            },
            Event::StageDismiss {} => {
                if self.stage.clear() {
                    info!("stage dismissed");
                    self.broadcast_stage();
                }
                self.mappe_stage_changed();
            }
            // step 8: only the person answers a card, from a surface
            Event::MappeAnswer { .. } | Event::MappeCommand { .. } | Event::MappeUndo { .. }
                if is_thinker =>
            {
                warn!(client = id, "the thinker sent a mappe event, ignored");
                self.send_to(
                    id,
                    Event::Error {
                        turn_id: None,
                        message: "only the person answers a card (from a surface)".into(),
                    },
                );
            }
            Event::MappeAnswer {
                proposal_id,
                answer,
                reason,
                text,
                from_stage,
            } => self.on_mappe_answer(id, proposal_id, answer, reason, text, from_stage),
            Event::MappeCommand { action } => self.on_mappe_command(id, action),
            Event::MappeUndo {
                proposal_id,
                before,
            } => self.on_mappe_undo(Some(id), proposal_id, before, None, "archyctl"),
            // for `audio` (listen_file) and the shell (audio_state); never to the thinker
            ev @ (Event::ListenFile { .. } | Event::AudioState { .. }) => {
                let phase = match &ev {
                    Event::AudioState { phase, .. } => Some(*phase),
                    _ => None,
                };
                self.broadcast(ev);
                if let Some(phase) = phase {
                    self.on_audio_phase(phase);
                }
            }
            Event::Sounding {
                turn_id,
                seq,
                sound_ts_ms,
                tts_ms,
            } => self.on_sounding(turn_id, seq, sound_ts_ms, tts_ms),

            Event::ThinkDelta { .. }
            | Event::ThinkTool { .. }
            | Event::ThinkToolResult { .. }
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
                let first = turn.first_text_ms.is_none();
                if first {
                    turn.first_text_ms = Some(turn.elapsed_ms());
                }
                turn.answer.push_str(&text);
                if turn.hidden {
                    return; // the handover turn: nothing to the surfaces
                }
                let speaks = turn
                    .speech
                    .as_mut()
                    .map(|s| s.push(&turn_id, &text))
                    .unwrap_or_default();
                if first && let Some(round) = self.voice_rounds.get_mut(&turn_id) {
                    round.timings.to_first_text_ms =
                        Some(clock::now_ms().saturating_sub(round.voice.released_ts_ms));
                    // the filler sounded first: the timings were waiting for this text
                    if round.timings.to_first_sound_ms.is_some()
                        && let Some(round) = self.voice_rounds.remove(&turn_id)
                    {
                        self.emit_timed(turn_id.clone(), round);
                    }
                }
                self.broadcast(Event::Say { turn_id, text });
                for speak in speaks {
                    self.broadcast(speak);
                }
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
                    input_rewritten: None,
                    risk: None,
                    snapshots: Vec::new(),
                    ts_ms: clock::now_ms(),
                    turn_id: Some(turn_id.clone()),
                    kind: "tool".into(),
                    tool: tool.clone(),
                    input,
                    decision: "info".into(),
                    reason: "tool use reported by the thinker".into(),
                });
                let mut hidden = false;
                if let Some(t) = self.running.as_mut().filter(|t| t.id == turn_id) {
                    t.tools += 1;
                    hidden = t.hidden;
                }
                if !cancelled && !hidden {
                    let speak = self
                        .running
                        .as_mut()
                        .filter(|t| t.id == turn_id)
                        .and_then(|t| t.speech.as_mut())
                        .and_then(|s| s.flush(&turn_id));
                    if let Some(speak) = speak {
                        self.broadcast(speak);
                    }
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
                cwd,
            } => {
                let cwd = guardian::reported_cwd(cwd);
                // Only the running turn may use tools: not one that was cancelled (the person
                // was told it stopped) and not one that already ended.
                let turn_ok = self.running.as_ref().is_some_and(|t| {
                    !t.cancel_requested && turn_id.as_ref().is_none_or(|id| *id == t.id)
                });
                let origin = Origin::Thinker {
                    client: id,
                    request_id,
                };
                if !turn_ok {
                    let turn_id = turn_id.or_else(|| self.running.as_ref().map(|t| t.id.clone()));
                    let reason = "denied: the turn is not running (ended or cancelled)".to_string();
                    let assessment = Assessment {
                        risk: Risk::Never,
                        base: Risk::Never,
                        reason: reason.clone(),
                        question: None,
                        // not assessed: no risk class in the log
                        deferred: true,
                        rewritten: None,
                    };
                    let auth =
                        self.add_auth(origin, "permission", tool, input, cwd, turn_id, assessment);
                    self.finish(auth, false, Vec::new(), reason, None);
                    return;
                }
                let turn_id = self.running.as_ref().map(|t| t.id.clone());
                self.authorize(origin, "permission", tool, input, cwd, None, turn_id);
            }
            Event::ThinkDone {
                turn_id,
                cost_usd,
                usage,
                session_id,
                cancelled,
                tempo,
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
                    tempo,
                    error: None,
                });
                self.try_start();
            }
            Event::ThinkError {
                turn_id,
                message,
                cost_usd,
            } => {
                if self.running.as_ref().is_none_or(|t| t.id != turn_id) {
                    return;
                }
                warn!(turn_id, message, "thinker error");
                self.complete_running(Outcome {
                    error: Some(format!("Beim Denken ist etwas schiefgegangen: {message}")),
                    cost_usd,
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

    fn on_hello(&mut self, id: ClientId, role: Role, name: String, capabilities: Vec<String>) {
        if let Some(c) = self.clients.get_mut(&id) {
            c.name = name.clone();
            c.role = role;
            c.capabilities = capabilities;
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
                    // nothing may be sent to the old one while its runs are wound up
                    self.thinker = None;
                    if self.running.is_some() {
                        self.complete_running(Outcome {
                            error: Some(THINKER_REPLACED.into()),
                            ..Default::default()
                        });
                    }
                    self.lanes_thinker_lost();
                }
                info!(client = id, name, "thinker connected");
                self.thinker = Some(id);
                self.try_start();
                self.start_lanes();
            }
            Role::Surface => {
                // `archyctl talk` connects for every key press: not worth the journal
                if name == ARCHYCTL_CLIENT {
                    debug!(client = id, name, "surface connected");
                } else {
                    info!(client = id, name, "surface connected");
                }
                if self.thinker == Some(id) {
                    self.thinker = None;
                    self.thinker_lost();
                }
                // what is in the middle of the screen right now (also when empty)
                self.send_to(id, self.stage.event());
            }
        }
    }

    fn on_disconnect(&mut self, id: ClientId) {
        let Some(client) = self.clients.remove(&id) else {
            return;
        };
        if client.name == ARCHYCTL_CLIENT {
            debug!(client = id, name = client.name, "client disconnected");
        } else {
            info!(client = id, name = client.name, "client disconnected");
        }
        if self.thinker == Some(id) {
            self.thinker = None;
            self.thinker_lost();
        }
        if client.name == AUDIO_CLIENT {
            self.on_audio_phase(protocol::AudioPhase::Idle);
        }
    }

    /// The thinker is gone: the running turn and all waiting turns end with an error.
    fn thinker_lost(&mut self) {
        self.lanes_thinker_lost();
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

    fn on_ask(
        &mut self,
        from: ClientId,
        text: String,
        source: Source,
        client_ref: Option<String>,
        voice: Option<VoiceInfo>,
    ) {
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
        // while the person is asked, the next spoken request is the answer
        if source == Source::Voice && self.on_spoken_answer(&text, client_ref.clone()) {
            return;
        }
        self.mark_activity();
        self.session_yield();
        let received_ts_ms = clock::now_ms();
        // spoken questions (also spoken checks, which carry voice info) are answered aloud
        let spoken = source == Source::Voice || voice.is_some();
        let speak = spoken || self.speak_text_turns;
        // The key was pressed again after this question was released: its `ask` crossed the
        // new press (barge-in). The person is speaking again; this answer would talk over it.
        let superseded = voice
            .as_ref()
            .is_some_and(|v| v.released_ts_ms < self.last_talk_start_ms);
        let turn = Turn {
            id: uuid::Uuid::new_v4().to_string(),
            text: text.clone(),
            source,
            spoken,
            received: Instant::now(),
            to_thinker_ms: None,
            first_text_ms: None,
            answer: String::new(),
            cancel_requested: false,
            speech: speak.then(|| Speech::new(voice.as_ref().is_none_or(|v| v.play))),
            snapshot: SnapState::None,
            hidden: false,
            tools: 0,
            fresh: false,
        };
        self.turns += 1;
        info!(turn_id = turn.id, ?source, superseded, "ask");
        if superseded {
            self.broadcast(Event::Understood {
                turn_id: turn.id.clone(),
                text,
                source,
                client_ref,
            });
            self.complete(
                turn,
                Outcome {
                    cancelled: true,
                    ..Default::default()
                },
            );
            return;
        }
        if let Some(voice) = voice {
            let timings = VoiceTimings {
                stt_ms: voice.stt_ms,
                to_text_ms: received_ts_ms.saturating_sub(voice.released_ts_ms),
                ..Default::default()
            };
            self.voice_rounds.insert(
                turn.id.clone(),
                VoiceRound {
                    text: text.clone(),
                    source,
                    voice,
                    timings,
                    done: false,
                    tempo: None,
                },
            );
        }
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
        if spoken {
            // 2-s rule: say something if the thinker stays silent (also in spoken checks, so
            // the checks see it)
            let handle = self.handle.clone();
            let after = self.filler_after;
            let turn_id = turn.id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(after).await;
                handle.send(HubMsg::FillerDue { turn_id });
            });
        }
        // step 8: while the Mappe is open, „ja“, „nein …“, „anders: …“ answer its card; the
        // turn waits until the card is carried out
        // (never text typed through archyctl: the model could run that in its shell; the person
        // answers there with `archyctl mappe answer`)
        let typed_by_archyctl = source == Source::Text
            && self
                .clients
                .get(&from)
                .is_some_and(|c| c.name == "archyctl");
        let Some(turn) = self.mappe_intercept(turn, typed_by_archyctl) else {
            return;
        };
        self.queue.push_back(turn);
        self.try_start();
    }

    fn on_cancel(&mut self, turn_id: Option<String>) {
        if let Some(id) = &turn_id
            && self.cancel_lane_run(id)
        {
            return;
        }
        // "whatever is running" means what the person knows of: not the hidden handover turn
        let matches_running = self.running.as_ref().is_some_and(|t| match &turn_id {
            Some(id) => *id == t.id,
            None => !t.hidden,
        });
        if matches_running {
            let turn = self.running.as_mut().expect("running");
            if turn.cancel_requested {
                return;
            }
            turn.cancel_requested = true;
            let id = turn.id.clone();
            info!(turn_id = id, "cancel → interrupt");
            self.settle_turn_auths(&id);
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

    /// The talk key. `start`: barge in (cancel the running turn and waiting spoken turns), then
    /// tell `audio` to record. `stop`: tell `audio` to stop recording.
    fn on_talk(&mut self, action: TalkAction) {
        self.on_talk_tact(action);
        match action {
            TalkAction::Start => {
                self.last_talk_start_ms = clock::now_ms();
                if self.confirm_open() {
                    info!(
                        "talk start while a confirmation is open: no barge-in, waiting for the answer"
                    );
                } else if self.running.as_ref().is_some_and(|t| !t.cancel_requested) {
                    info!("talk start: barge-in");
                    self.on_cancel(None);
                }
                let (spoken, rest): (VecDeque<Turn>, VecDeque<Turn>) =
                    std::mem::take(&mut self.queue)
                        .into_iter()
                        .partition(|t| t.speech.is_some());
                self.queue = rest;
                for turn in spoken {
                    self.complete(
                        turn,
                        Outcome {
                            cancelled: true,
                            ..Default::default()
                        },
                    );
                }
                self.broadcast(Event::Listen { active: true });
                if !self.clients.values().any(|c| c.name == AUDIO_CLIENT) {
                    warn!("talk start, but no audio service is connected");
                    self.broadcast(Event::Error {
                        turn_id: None,
                        message: NO_AUDIO.into(),
                    });
                }
            }
            TalkAction::Stop => self.broadcast(Event::Listen { active: false }),
        }
    }

    /// `audio` made a sentence audible. Seq 0 completes the voice timings of the turn.
    fn on_sounding(&mut self, turn_id: String, seq: u32, sound_ts_ms: u64, tts_ms: u64) {
        if seq != 0 {
            return;
        }
        let Some(round) = self.voice_rounds.get_mut(&turn_id) else {
            debug!(turn_id, "sounding for an unknown or finished voice turn");
            return;
        };
        if round.timings.to_first_sound_ms.is_some() {
            return;
        }
        round.timings.to_first_sound_ms =
            Some(sound_ts_ms.saturating_sub(round.voice.released_ts_ms));
        round.timings.tts_first_chunk_ms = Some(tts_ms);
        // the first sound was the filler („Einen Moment.“): wait for the answer's first text
        // (or the end of the turn) so the record has both
        if round.timings.to_first_text_ms.is_none() && !round.done {
            return;
        }
        if let Some(round) = self.voice_rounds.remove(&turn_id) {
            self.emit_timed(turn_id, round);
        }
    }

    /// Broadcast `timed`, append to `timings.jsonl`, journal line.
    fn emit_timed(&mut self, turn_id: String, round: VoiceRound) {
        let t = &round.timings;
        info!(
            turn_id,
            to_text_ms = t.to_text_ms,
            to_first_text_ms = t.to_first_text_ms,
            to_first_sound_ms = t.to_first_sound_ms,
            stt_ms = t.stt_ms,
            tts_first_chunk_ms = t.tts_first_chunk_ms,
            "turn voice"
        );
        let mut record = json!({
            "ts_ms": clock::now_ms(),
            "turn_id": turn_id,
            "source": round.source,
            "text": round.text,
            "timings": round.timings,
        });
        if let Some(line) = &round.tempo {
            line.add_to(&mut record);
        }
        if let Err(e) = self.store.append_timing(&record) {
            warn!("cannot write timings: {e:#}");
        }
        self.broadcast(Event::Timed {
            turn_id,
            timings: round.timings,
        });
    }

    /// A line of its own in `timings.jsonl` with the tempo of a turn whose voice timings are
    /// already written (or that was not spoken), and a journal line.
    fn write_tempo(&mut self, turn: &Turn, line: &TempoLine) {
        let t = &line.tempo;
        info!(
            turn_id = turn.id,
            model_calls_before_text = t.model_calls_before_text,
            tools_before_text = t.tools_before_text.len(),
            first_text_ms = ?t.first_text_ms,
            context_tokens = ?t.context_tokens,
            "turn tempo"
        );
        let mut record = json!({
            "ts_ms": clock::now_ms(),
            "turn_id": turn.id,
            "source": turn.source,
            "text": turn.text,
        });
        line.add_to(&mut record);
        if let Err(e) = self.store.append_timing(&record) {
            warn!("cannot write timings: {e:#}");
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
        let mut context = ThinkContext {
            now: clock::now_rfc3339(&self.timezone),
            timezone: self.timezone.clone(),
            source: turn.source,
            stage: self.stage.summary(),
            ..Default::default()
        };
        self.fill_think_context(&mut context, protocol::Lane::Main);
        self.note_memory_limit(&context, Lane::Main, &turn.id);
        let text = if turn.hidden {
            // the handover turn: what Archy said by herself waits for the person's next turn
            turn.text.clone()
        } else {
            // step 7b: the note is written, so this turn starts the fresh session
            context.handover = self.session_fresh_handover();
            turn.fresh = context.handover.is_some();
            self.main_think_text(&turn.text)
        };
        if turn.fresh {
            info!(
                turn_id = turn.id,
                handover_chars = context.handover.as_ref().map(|h| h.chars().count()),
                "main turn goes out with fresh_session"
            );
        }
        self.send_to(
            thinker,
            Event::Think {
                turn_id: turn.id.clone(),
                text,
                context,
                lane: Default::default(),
                request_id: None,
                budget_usd: None,
                resume_session: None,
                fresh_session: turn.fresh,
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
    fn complete(&mut self, mut turn: Turn, outcome: Outcome) {
        if let SnapState::Taking(waiting) = std::mem::take(&mut turn.snapshot) {
            for auth in waiting {
                self.finish(
                    auth,
                    false,
                    Vec::new(),
                    "denied: the turn ended while its snapshot was taken".into(),
                    Some(TURN_CANCELLED.into()),
                );
            }
        }
        self.settle_turn_auths(&turn.id);
        if turn.hidden {
            // step 7b: no `done`, no conversation record, no notices behind it
            self.handover_done(&turn, &outcome);
            return;
        }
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
        // the rest of a spoken answer; a spoken turn that fails says why (nothing after cancel)
        if !outcome.cancelled
            && let Some(speech) = turn.speech.as_mut()
        {
            let rest = speech.finish(&turn.id);
            let error = outcome
                .error
                .clone()
                .map(|message| speech.speak(&turn.id, message));
            for speak in rest.into_iter().chain(error) {
                self.broadcast(speak);
            }
        }
        // step 7: collected low notices („Übrigens: …“) after a finished answer
        let lows = if outcome.cancelled || outcome.error.is_some() {
            Vec::new()
        } else {
            self.lows_at_turn_end(&mut turn)
        };
        // Tempo, part A: what came before the first word goes to timings.jsonl, with the voice
        // timings when they are still to be written, else in a line of its own
        let tempo_line = outcome.tempo.clone().map(|tempo| TempoLine {
            tempo,
            turn: timings.clone(),
            session_id: outcome.session_id.clone(),
            cancelled: outcome.cancelled,
        });
        let pending_voice = self
            .voice_rounds
            .get(&turn.id)
            .is_some_and(|round| !round.done);
        if let Some(line) = tempo_line {
            if pending_voice && let Some(round) = self.voice_rounds.get_mut(&turn.id) {
                round.tempo = Some(line);
            } else {
                self.write_tempo(&turn, &line);
            }
        }
        if let Some(round) = self.voice_rounds.get_mut(&turn.id)
            && !round.done
        {
            round.done = true;
            let handle = self.handle.clone();
            let grace = self.timed_grace;
            let turn_id = turn.id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(grace).await;
                handle.send(HubMsg::TimedTimeout { turn_id });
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
        self.told_after_turn(lows);
        self.session_after_turn(&turn, &outcome);
        self.turn_ended_tact(
            !outcome.cancelled
                && turn
                    .speech
                    .as_ref()
                    .is_some_and(|sp| sp.play && sp.next_seq > 0),
        );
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

    /// `dream_start` from a surface: collect the input and, if there is something new, start
    /// the dream lane. The sender gets `dream_reply`, or `error` if it cannot run (no thinker, a
    /// time not understood) so that the timer's `archyctl dream` fails and tries again.
    fn on_dream_start(&mut self, from: ClientId, since: Option<String>, force: bool) {
        let failed = |message: String| Event::Error {
            turn_id: None,
            message,
        };
        // step 8: a dream that may use the web sees no `pii` of the memory
        let web = self.agenda.lanes.current().dream.web;
        self.dream
            .set_max_class(guardian::max_data_class(Lane::Dream, web));
        let reply = match self.dream.prepare(since.as_deref(), force) {
            Err(dream::NoDream::Skip(message)) => {
                info!(message, "no dream");
                Event::DreamReply {
                    started: false,
                    turn_id: None,
                    message,
                }
            }
            Err(dream::NoDream::Invalid(message)) => failed(message),
            // no thinker: `error`, so that the timer's `archyctl dream` tries again later
            Ok(_) if self.thinker.is_none() => failed(NO_THINKER.into()),
            Ok(prepared) => match self.start_lane_run(
                Lane::Dream,
                prepared.text.clone(),
                Some(dream::DREAM_BUDGET_USD),
                None,
            ) {
                Ok(turn_id) => {
                    self.dream.started(turn_id.clone(), &prepared);
                    Event::DreamReply {
                        started: true,
                        message: format!(
                            "Rückblick läuft: {} Runden, {} Handlungen, {} Zeichen.",
                            prepared.input.turns,
                            prepared.input.actions,
                            prepared.text.chars().count()
                        ),
                        turn_id: Some(turn_id),
                    }
                }
                Err(message) => {
                    warn!(message, "dream not started");
                    failed(message)
                }
            },
        };
        self.send_to(from, reply);
    }

    fn log_action(&mut self, mut entry: ActionEntry) {
        entry.input = crate::store::shorten_input(entry.input);
        entry.input_rewritten = entry.input_rewritten.map(crate::store::shorten_input);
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
            clients: self
                .clients
                .values()
                .map(|c| c.name.clone())
                .chain(self.modules.iter().map(|m| format!("module:{m}")))
                .collect(),
            turns: self.turns,
            running_turn: self.running.as_ref().map(|t| t.id.clone()),
            uptime_s: self.started.elapsed().as_secs(),
            open_confirms: {
                let mut open: Vec<protocol::OpenConfirm> = self
                    .confirms
                    .iter()
                    .filter_map(|(confirm_id, auth_id)| {
                        let a = self.auths.get(auth_id)?;
                        Some(protocol::OpenConfirm {
                            confirm_id: confirm_id.clone(),
                            turn_id: a.turn_id.clone(),
                            question: a
                                .assessment
                                .question
                                .clone()
                                .unwrap_or_else(|| "Darf ich das ausführen?".into()),
                        })
                    })
                    .collect();
                open.sort_by(|a, b| a.confirm_id.cmp(&b.confirm_id));
                open
            },
            persona: self.personas.as_ref().map(|p| p.active().badge()),
            lane_runs: self.lane_runs_info(),
            // step 8e: cockpit and runway at a glance
            cockpit: self.cockpit.as_ref().map(|c| c.health()),
            runway: self
                .agenda
                .runway
                .as_ref()
                .and_then(|s| s.runway())
                .map(|r| r.status(clock::parse_tz(&self.timezone).unwrap_or(chrono_tz::UTC))),
        }
    }

    /// Step 7: memory and persona into the context of a turn (always; the thinker resends them
    /// only when their rev changed).
    fn with_personal_context(&self, mut context: ThinkContext) -> ThinkContext {
        if let Some(m) = &self.memory {
            (context.memory, context.memory_rev) = m.context();
        }
        if let Some(p) = &self.personas {
            (context.persona, context.persona_rev) = p.context();
        }
        context
    }

    /// `persona_switch` from a surface (`archyctl persona <name>`): switch, then `status` to
    /// every client, or `error` to the sender.
    fn on_persona_switch(&mut self, id: ClientId, persona: &str) {
        let result = match &self.personas {
            Some(p) => p.switch(persona),
            None => Err("personas are not available in this core".into()),
        };
        self.log_action(ActionEntry {
            input_rewritten: None,
            ts_ms: clock::now_ms(),
            turn_id: None,
            kind: "surface".into(),
            tool: "persona_switch".into(),
            input: json!({ "persona": persona }),
            decision: if result.is_ok() { "allow" } else { "deny" }.into(),
            reason: match &result {
                Ok(_) => "the person switched the persona".into(),
                Err(e) => e.clone(),
            },
            risk: Some("read".into()),
            snapshots: Vec::new(),
        });
        match result {
            Ok(_) => {
                let status = self.status();
                self.broadcast(status);
            }
            Err(message) => self.send_to(
                id,
                Event::Error {
                    turn_id: None,
                    message,
                },
            ),
        }
    }

    /// Whether a surface that shows the stage is connected.
    fn stage_on_screen(&self) -> bool {
        self.clients
            .values()
            .any(|c| c.role == Role::Surface && STAGE_CLIENTS.contains(&c.name.as_str()))
    }

    /// Send the whole stage to every surface.
    fn broadcast_stage(&self) {
        self.broadcast(self.stage.event());
    }

    /// The person picked a choice: mark it, show it, and start the turn „Ich nehme Nummer …“
    /// (after the running one, if any). Answered aloud if the card came from a spoken turn.
    fn on_stage_choose(&mut self, from: ClientId, card_id: &str, index: u32) {
        let chosen = match self.stage.choose(card_id, index) {
            Ok(c) => c,
            Err(message) => {
                self.send_to(
                    from,
                    Event::Error {
                        turn_id: None,
                        message,
                    },
                );
                return;
            }
        };
        self.broadcast_stage();
        if chosen.again {
            // a double click: the choice is made and its turn already on the way
            info!(card_id, index, "stage choice again, no new turn");
            return;
        }
        let spoken = chosen.spoken;
        let turn = Turn {
            id: uuid::Uuid::new_v4().to_string(),
            text: chosen.text.clone(),
            source: if spoken { Source::Voice } else { Source::Text },
            spoken,
            received: Instant::now(),
            to_thinker_ms: None,
            first_text_ms: None,
            answer: String::new(),
            cancel_requested: false,
            speech: (spoken || self.speak_text_turns).then(|| Speech::new(!chosen.silent)),
            snapshot: SnapState::None,
            hidden: false,
            tools: 0,
            fresh: false,
        };
        self.turns += 1;
        info!(turn_id = turn.id, card_id, index, spoken, "stage choice");
        self.broadcast(Event::Understood {
            turn_id: turn.id.clone(),
            text: chosen.text,
            source: turn.source,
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
        if spoken {
            let handle = self.handle.clone();
            let after = self.filler_after;
            let turn_id = turn.id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(after).await;
                handle.send(HubMsg::FillerDue { turn_id });
            });
        }
        self.queue.push_back(turn);
        self.try_start();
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

/// The guardian's side of the hub (step 5): risk class, snapshot before a change, confirmation
/// for `outside` and the grey zone, one action-log entry per decision.
impl Hub {
    #[allow(clippy::too_many_arguments)]
    fn add_auth(
        &mut self,
        origin: Origin,
        kind: &'static str,
        tool: String,
        input: serde_json::Value,
        cwd: Option<String>,
        turn_id: Option<String>,
        assessment: Assessment,
    ) -> u64 {
        let id = self.next_auth;
        self.next_auth += 1;
        self.auths.insert(
            id,
            PendingAuth {
                origin,
                kind,
                tool,
                input,
                cwd,
                turn_id,
                assessment,
                confirm: None,
                confirmed_via: None,
            },
        );
        id
    }

    /// The guardian's verdict on a tool call of `origin`. r6: a search runs shielded (the input
    /// rewritten) only for a thinker that announced [`protocol::CAPABILITY_UPDATED_INPUT`];
    /// for anyone else the guardian judges as if there were no shield (phase A), so a search
    /// is never allowed unshielded because the rewrite would be dropped. `cwd`: where the
    /// thinker says the call runs; it can only make the verdict stricter.
    fn assess(
        &self,
        origin: &Origin,
        tool: &str,
        input: &serde_json::Value,
        cwd: Option<&str>,
        declared_risk: Option<&str>,
    ) -> Assessment {
        let mut env = match &self.guardian_env {
            Some(env) => env.clone(),
            None => guardian::Env::current(),
        };
        let capable = match origin {
            Origin::Thinker { client, .. } => self.clients.get(client).is_some_and(|c| {
                c.capabilities
                    .iter()
                    .any(|x| x == protocol::CAPABILITY_UPDATED_INPUT)
            }),
            Origin::Reply(_) => false,
        };
        if !capable {
            env.shield = None;
        }
        guardian::assess_reported(&env, cwd, tool, input, declared_risk)
    }

    /// Decide a tool call: deny, ask, snapshot, allow. The answer goes to `origin` when decided.
    #[allow(clippy::too_many_arguments)]
    fn authorize(
        &mut self,
        origin: Origin,
        kind: &'static str,
        tool: String,
        input: serde_json::Value,
        cwd: Option<String>,
        declared_risk: Option<&str>,
        turn_id: Option<String>,
    ) {
        let assessment = self.assess(&origin, &tool, &input, cwd.as_deref(), declared_risk);
        // step 8d: the stages of the rules, foreign text in the conversation
        let assessment = self.apply_rules(
            &tool,
            &input,
            cwd.as_deref(),
            assessment,
            Lane::Main,
            crate::taint::MAIN,
            turn_id.as_deref(),
        );
        let never = assessment.risk == Risk::Never;
        let ask = assessment.needs_confirmation();
        let reason = assessment.reason.clone();
        let handover_deny = self.handover_policy(turn_id.as_deref(), &tool, &assessment);
        // step 8: the cards are written by the core, never by the model's file tools
        let writes_cards = self.writes_cards(&tool, &input, cwd.as_deref(), &assessment);
        // step 8: the person said yes to a card with exactly this call
        let card_yes = (ask && !never)
            .then(|| self.take_card_approval(&tool, &input))
            .flatten();
        let id = self.add_auth(origin, kind, tool, input, cwd, turn_id, assessment);
        if writes_cards {
            self.finish(
                id,
                false,
                Vec::new(),
                "denied: the cards of the Mappe are written by the core only".into(),
                Some(crate::mappe::NO_CARD_WRITES.into()),
            );
        } else if let Some(card) = card_yes {
            if let Some(a) = self.auths.get_mut(&id) {
                a.confirmed_via = Some(format!("Mappe, Karte {card}"));
            }
            self.proceed(id);
        } else if let Some(message) = handover_deny {
            self.finish(
                id,
                false,
                Vec::new(),
                "denied: the handover turn only reads and writes its note".into(),
                Some(message.into()),
            );
        } else if never {
            self.finish(id, false, Vec::new(), reason, None);
        } else if ask {
            self.start_confirm(id);
        } else {
            self.proceed(id);
        }
    }

    /// After the class (and a yes): snapshot if it changes something, then allow.
    fn proceed(&mut self, id: u64) {
        let Some(auth) = self.auths.get(&id) else {
            return;
        };
        if auth.assessment.needs_snapshot() {
            self.snapshot_for(id);
        } else {
            let reason = self.allow_reason(id, &[], &[], None);
            self.finish(id, true, Vec::new(), reason, None);
        }
    }

    fn allow_reason(
        &self,
        id: u64,
        taken: &[String],
        errors: &[String],
        note: Option<&str>,
    ) -> String {
        let Some(auth) = self.auths.get(&id) else {
            return String::new();
        };
        let mut r = auth.assessment.reason.clone();
        if let Some(via) = &auth.confirmed_via {
            r.push_str(&format!("; the person said yes ({via})"));
        }
        if !taken.is_empty() {
            r.push_str(&format!("; snapshots {}", taken.join(" ")));
        }
        if !errors.is_empty() {
            r.push_str(&format!(
                "; WARNING: snapshot failed ({}), allowed anyway",
                errors.join("; ")
            ));
        }
        if let Some(n) = note {
            r.push_str("; ");
            r.push_str(n);
        }
        r
    }

    /// Answer the caller, write the action log.
    fn finish(
        &mut self,
        id: u64,
        allow: bool,
        snapshots: Vec<String>,
        reason: String,
        message: Option<String>,
    ) {
        let decision = if allow { "allow" } else { "deny" };
        self.finish_as(id, allow, decision, snapshots, reason, message);
    }

    /// [`Hub::finish`] with the decision written to the action log (`propose`: step 8, the call
    /// became a card).
    fn finish_as(
        &mut self,
        id: u64,
        allow: bool,
        decision: &str,
        snapshots: Vec<String>,
        reason: String,
        message: Option<String>,
    ) {
        let Some(auth) = self.auths.remove(&id) else {
            return;
        };
        if allow {
            self.note_foreign(
                &auth.tool,
                &auth.input,
                auth.cwd.as_deref(),
                auth.turn_id.as_deref(),
            );
        }
        let was_open = auth
            .confirm
            .as_ref()
            .is_some_and(|c| self.confirms.remove(c).is_some());
        let message = (!allow).then(|| {
            message.unwrap_or_else(|| format!("Der Wächter hat das abgelehnt ({reason})"))
        });
        let risk = (!auth.assessment.deferred).then(|| auth.assessment.risk.as_str().to_string());
        // r6: the shielded search runs instead (only when allowed, only for the thinker, which
        // announced it can; an MCP or module call is never rewritten)
        let rewritten = auth
            .assessment
            .rewritten
            .clone()
            .filter(|_| allow && matches!(auth.origin, Origin::Thinker { .. }));
        info!(
            tool = auth.tool,
            allow,
            risk = risk.as_deref().unwrap_or("-"),
            snapshots = ?snapshots,
            reason,
            "permission"
        );
        match auth.origin {
            Origin::Thinker { client, request_id } => self.send_to(
                client,
                Event::PermissionDecision {
                    request_id,
                    allow,
                    message,
                    updated_input: rewritten.clone(),
                },
            ),
            Origin::Reply(tx) => {
                let _ = tx.send(Authorization {
                    allow,
                    message,
                    snapshots: snapshots.clone(),
                });
            }
        }
        self.log_action(ActionEntry {
            input_rewritten: rewritten,
            risk,
            snapshots,
            ts_ms: clock::now_ms(),
            turn_id: auth.turn_id,
            kind: auth.kind.into(),
            tool: auth.tool,
            input: auth.input,
            decision: decision.into(),
            reason,
        });
        if was_open {
            self.show_next_confirm();
        }
    }

    // ---- step 8d: rule stages and foreign text ----

    /// Apply the stages of the rules ([`crate::rules`]) to a guardian decision: the extra rules
    /// (own rules, protected cockpit paths, foreign text while the run `taint_key` is tainted,
    /// sudo), `sperren` for `outside`/`grey`. What a rule only observed or hinted goes to
    /// `guard-observed.jsonl`. `cwd`: for relative paths; knowing it only adds hits.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_rules(
        &mut self,
        tool: &str,
        input: &serde_json::Value,
        cwd: Option<&str>,
        assessment: Assessment,
        lane: Lane,
        taint_key: &str,
        turn_id: Option<&str>,
    ) -> Assessment {
        // a fixed guardian environment means a test: then the default stages, not this
        // machine's guardian.toml
        let stages = match (&self.rule_stages, &self.guardian_env) {
            (Some(s), _) => s.clone(),
            (None, Some(_)) => crate::rules::Stages::default(),
            (None, None) => crate::rules::Stages::current(),
        };
        let home = match &self.guardian_env {
            Some(env) => env.home.clone(),
            None => std::env::var("HOME").unwrap_or_else(|_| "/root".into()),
        };
        let mut config_dirs = vec![crate::config::live_config_dir()];
        let own = crate::config::config_dir();
        if !config_dirs.contains(&own) {
            config_dirs.push(own);
        }
        let now = self.agenda_now().timestamp_millis().max(0) as u64;
        let taint = self.taint.get(taint_key, now).cloned();
        let skill_dirs = self.skills.as_ref().map(|s| s.extra_dirs());
        let ctx = crate::rules::Context {
            home: &home,
            cwd: cwd.map(std::path::Path::new),
            cockpit: self.cockpit_root.as_deref(),
            config_dirs,
            skill_dirs: skill_dirs.as_deref().unwrap_or_default(),
            taint: taint.as_ref(),
        };
        let extra = crate::rules::extra_hits(&ctx, tool, input, &assessment);
        if extra.is_empty() && crate::rules::base_rule(&assessment).is_none() {
            return assessment;
        }
        let applied = crate::rules::apply(assessment, extra, &stages);
        if !applied.seen.is_empty() {
            let lane_name = crate::lanes::lane_name(lane).to_string();
            let entries: Vec<crate::rules::Observed> = applied
                .seen
                .iter()
                .map(|s| crate::rules::Observed {
                    ts_ms: now,
                    source: "archy".into(),
                    session: None,
                    cwd: cwd.map(str::to_string),
                    lane: Some(lane_name.clone()),
                    turn_id: turn_id.map(str::to_string),
                    tool: tool.to_string(),
                    call: crate::rules::call_summary(tool, input),
                    rule: s.hit.rule.to_string(),
                    stage: s.stage.de().into(),
                    would: s.would.de().into(),
                    did: crate::rules::did_de(s.stage).into(),
                    reason: s.hit.reason.clone(),
                })
                .collect();
            if let Err(e) = crate::rules::append_observed(self.store.dir(), &entries) {
                warn!("cannot write {}: {e}", crate::rules::OBSERVED_FILE);
            }
        }
        applied.assessment
    }

    /// An allowed call: if it brings foreign content into its run, remember that (the run of a
    /// lane by its turn id, else the conversation).
    fn note_foreign(
        &mut self,
        tool: &str,
        input: &serde_json::Value,
        cwd: Option<&str>,
        turn_id: Option<&str>,
    ) {
        let home = match &self.guardian_env {
            Some(env) => env.home.clone(),
            None => std::env::var("HOME").unwrap_or_else(|_| "/root".into()),
        };
        // the reported directory is not trusted: it can add a foreign source, not take one away.
        // The paths of an MCP tool are the server's, not relative to it.
        let cwd = cwd.filter(|_| !tool.starts_with("mcp__"));
        let source = crate::taint::foreign_source(tool, input, None, &home).or_else(|| {
            let cwd = std::path::Path::new(cwd?);
            crate::taint::foreign_source(tool, input, Some(cwd), &home)
        });
        let Some(source) = source else {
            return;
        };
        self.mark_foreign(source, turn_id);
    }

    /// Step 8e: a tool's result came back that decides by its content (runway: only inbox
    /// entries from mail are foreign text, [`crate::taint::runway_result_foreign`]).
    fn note_foreign_result(&mut self, tool: &str, result: &str, turn_id: &str) {
        let markers = self
            .agenda
            .runway
            .as_ref()
            .and_then(|s| s.runway())
            .map(|r| r.config().mail_markers.clone())
            .unwrap_or_default();
        let Some(found) = crate::taint::runway_result_foreign(tool, result, &markers) else {
            return;
        };
        self.taint.mark_foreign_tasks(found.uuids);
        self.mark_foreign(found.source, Some(turn_id));
    }

    /// Foreign content `source` came into the run of `turn_id` (a lane run), else the
    /// conversation.
    fn mark_foreign(&mut self, source: String, turn_id: Option<&str>) {
        let lane_run = turn_id.filter(|t| self.agenda.run(t).is_some());
        let key = crate::taint::key_for(lane_run);
        info!(key, source, "foreign content in the run (step 8d)");
        let now = self.agenda_now().timestamp_millis().max(0) as u64;
        // a request's run: the request keeps it for its later runs (they resume this session)
        if let Some(rid) = lane_run
            .and_then(|t| self.agenda.run(t))
            .and_then(|r| r.request_id.clone())
            && let Ok(mut req) = self.agenda.requests.get(&rid)
            && req.header.tainted.is_none()
        {
            req.header.tainted = Some(format!("ein Lauf las fremden Text ({source})"));
            if let Err(e) = self.agenda.requests.save_quiet(&req) {
                warn!(request_id = rid, "cannot mark the request as tainted: {e}");
            }
        }
        self.taint.mark(&key, source, now);
    }

    /// Whether the run `key` (turn id of a lane run, or [`crate::taint::MAIN`]) has foreign
    /// content in it. For the mappe (8c): a card proposed by such a run gets
    /// `origin: external`.
    pub fn run_is_tainted(&self, key: &str) -> bool {
        let now = self.agenda_now().timestamp_millis().max(0) as u64;
        self.taint.get(key, now).is_some()
    }

    // ---- snapshots ----

    fn snapshot_for(&mut self, id: u64) {
        let Some(auth) = self.auths.get(&id) else {
            return;
        };
        let tool = auth.tool.clone();
        let Some(turn_id) = auth.turn_id.clone() else {
            // no turn (a module tool called from elsewhere): one pair per call, rate limited
            if let Some(waiting) = &mut self.unturned_waiting {
                waiting.push(id);
                return;
            }
            if let Some((at, taken)) = &self.unturned_last
                && at.elapsed() < UNTURNED_SNAPSHOT_INTERVAL
            {
                let taken = taken.clone();
                let note = format!(
                    "no new snapshot, the last one was {} s ago",
                    at.elapsed().as_secs()
                );
                let reason = self.allow_reason(id, &taken, &[], Some(&note));
                self.finish(id, true, taken, reason, None);
                return;
            }
            self.unturned_waiting = Some(vec![id]);
            self.spawn_snapshot(None, &tool);
            return;
        };
        let Some(snapshot) = self.live_snapshot(&turn_id) else {
            self.finish(
                id,
                false,
                Vec::new(),
                "denied: the turn is not running (ended or cancelled)".into(),
                Some(TURN_CANCELLED.into()),
            );
            return;
        };
        match snapshot {
            SnapState::Done { taken, errors } => {
                let (taken, errors) = (taken.clone(), errors.clone());
                let reason = self.allow_reason(id, &taken, &errors, Some("snapshot of this turn"));
                self.finish(id, true, taken, reason, None);
            }
            SnapState::Taking(waiting) => waiting.push(id),
            s @ SnapState::None => {
                *s = SnapState::Taking(vec![id]);
                self.spawn_snapshot(Some(turn_id), &tool);
            }
        }
    }

    /// Snapshot state and cancel flag of the running main turn or a running lane run.
    fn snapshot_of(&mut self, turn_id: &str) -> Option<(&mut SnapState, bool)> {
        if self.running.as_ref().is_some_and(|t| t.id == turn_id) {
            return self
                .running
                .as_mut()
                .map(|t| (&mut t.snapshot, t.cancel_requested));
        }
        self.lane_snapshot(turn_id)
    }

    /// [`Hub::snapshot_of`] if not cancelled.
    fn live_snapshot(&mut self, turn_id: &str) -> Option<&mut SnapState> {
        match self.snapshot_of(turn_id) {
            Some((s, false)) => Some(s),
            _ => None,
        }
    }

    fn spawn_snapshot(&self, turn_id: Option<String>, tool: &str) {
        let description = match &turn_id {
            Some(t) => format!(
                "archentic {}: {tool}",
                t.chars().take(8).collect::<String>()
            ),
            None => format!("archentic: {tool}"),
        };
        let userdata = format!("archentic={}", turn_id.as_deref().unwrap_or("none"));
        info!(description, "taking snapshots of root and home");
        let fut = self.snapshotter.take(description, userdata);
        let handle = self.handle.clone();
        tokio::spawn(async move {
            let outcome = fut.await;
            handle.send(HubMsg::SnapshotDone { turn_id, outcome });
        });
    }

    fn on_snapshot_done(&mut self, turn_id: Option<String>, outcome: SnapshotOutcome) {
        if outcome.errors.is_empty() {
            info!(turn_id = ?turn_id, taken = ?outcome.taken, "snapshots taken");
        } else {
            warn!(
                turn_id = ?turn_id,
                taken = ?outcome.taken,
                errors = ?outcome.errors,
                "SNAPSHOT FAILED: the change runs without a complete snapshot"
            );
        }
        let SnapshotOutcome { taken, errors } = outcome;
        let Some(turn_id) = turn_id else {
            self.unturned_last = Some((Instant::now(), taken.clone()));
            for id in self.unturned_waiting.take().unwrap_or_default() {
                let reason = self.allow_reason(id, &taken, &errors, None);
                self.finish(id, true, taken.clone(), reason, None);
            }
            return;
        };
        let Some((snapshot, cancelled)) = self.snapshot_of(&turn_id) else {
            debug!(turn_id, "snapshots for a turn that has ended");
            return;
        };
        let previous = std::mem::replace(
            snapshot,
            SnapState::Done {
                taken: taken.clone(),
                errors: errors.clone(),
            },
        );
        let SnapState::Taking(waiting) = previous else {
            return;
        };
        for id in waiting {
            if cancelled {
                self.finish(
                    id,
                    false,
                    Vec::new(),
                    "denied: the turn was cancelled while its snapshot was taken".into(),
                    Some(TURN_CANCELLED.into()),
                );
            } else {
                let reason = self.allow_reason(id, &taken, &errors, None);
                self.finish(id, true, taken.clone(), reason, None);
            }
        }
    }

    // ---- confirmations ----

    /// Ask the person, or queue the question while another one is open.
    fn start_confirm(&mut self, id: u64) {
        if !self.confirms.is_empty() {
            info!(
                auth = id,
                "confirmation waits until the open one is settled"
            );
            self.confirm_queue.push_back(id);
            return;
        }
        self.show_confirm(id);
    }

    /// The next queued question, once none is open.
    fn show_next_confirm(&mut self) {
        while self.confirms.is_empty() {
            let Some(id) = self.confirm_queue.pop_front() else {
                return;
            };
            if self.auths.contains_key(&id) {
                self.show_confirm(id);
            }
        }
    }

    fn show_confirm(&mut self, id: u64) {
        let confirm_id = uuid::Uuid::new_v4().to_string();
        let Some(auth) = self.auths.get_mut(&id) else {
            return;
        };
        auth.confirm = Some(confirm_id.clone());
        let question = auth
            .assessment
            .question
            .clone()
            .unwrap_or_else(|| "Darf ich das ausführen?".into());
        let detail = detail_of(&auth.tool, &auth.input);
        let turn_id = auth.turn_id.clone();
        self.confirms.insert(confirm_id.clone(), id);
        info!(confirm_id, question, detail, "confirmation asked");
        self.broadcast(Event::ConfirmRequest {
            confirm_id: confirm_id.clone(),
            turn_id: turn_id.clone(),
            question: question.clone(),
            detail: Some(detail),
            timeout_s: self.confirm_timeout.as_secs_f64().ceil() as u32,
        });
        if let Some(t) = turn_id {
            self.speak_in_turn(&t, question);
        }
        let handle = self.handle.clone();
        let timeout = self.confirm_timeout;
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            handle.send(HubMsg::ConfirmTimeout { confirm_id });
        });
    }

    /// Settle an open confirmation, then ask the next queued one. False if there is none with
    /// this id.
    fn resolve_confirm(&mut self, confirm_id: &str, allow: bool, via: &str) -> bool {
        let settled = self.settle_confirm(confirm_id, allow, via);
        self.show_next_confirm();
        settled
    }

    fn settle_confirm(&mut self, confirm_id: &str, allow: bool, via: &str) -> bool {
        let Some(id) = self.confirms.remove(confirm_id) else {
            return false;
        };
        info!(confirm_id, allow, via, "confirmation settled");
        self.broadcast(Event::ConfirmResolved {
            confirm_id: confirm_id.to_string(),
            allow,
            via: via.to_string(),
        });
        let Some(auth) = self.auths.get_mut(&id) else {
            return true;
        };
        auth.confirm = None;
        if allow {
            auth.confirmed_via = Some(via.to_string());
            self.proceed(id);
            return true;
        }
        let class = auth.assessment.reason.clone();
        if via == "timeout" {
            let secs = self.confirm_timeout.as_secs();
            let question = auth
                .assessment
                .question
                .clone()
                .unwrap_or_else(|| "Darf ich das ausführen?".into());
            let turn_id = auth.turn_id.clone();
            self.record_limit(
                crate::limits::LimitHit::new(
                    crate::limits::CONFIRM_TIMEOUT,
                    secs,
                    Lane::Main,
                    format!(
                        "Auf meine Rückfrage „{question}“ kam in {secs} Sekunden keine Antwort; das zählt als Nein."
                    ),
                )
                .turn(turn_id),
            );
        }
        let (reason, message) = match via {
            "timeout" => (
                format!(
                    "denied: no answer to the confirmation within {} s; {class}",
                    self.confirm_timeout.as_secs()
                ),
                "Auf die Rückfrage kam keine Antwort, deshalb ist das nicht ausgeführt.",
            ),
            "cancelled" => (
                format!("denied: the turn was cancelled during the confirmation; {class}"),
                TURN_CANCELLED,
            ),
            via => (
                format!("denied: the person said no ({via}); {class}"),
                "Die Person hat nein gesagt, deshalb ist das nicht ausgeführt.",
            ),
        };
        self.finish(id, false, Vec::new(), reason, Some(message.into()));
        true
    }

    /// Confirmations of a turn that is cancelled or ends count as no (also those still queued).
    fn settle_turn_auths(&mut self, turn_id: &str) {
        let of_turn =
            |a: Option<&PendingAuth>| a.is_some_and(|a| a.turn_id.as_deref() == Some(turn_id));
        let (queued, keep): (Vec<u64>, Vec<u64>) = self
            .confirm_queue
            .drain(..)
            .partition(|id| of_turn(self.auths.get(id)));
        self.confirm_queue = keep.into();
        for id in queued {
            let class = self
                .auths
                .get(&id)
                .map(|a| a.assessment.reason.clone())
                .unwrap_or_default();
            self.finish(
                id,
                false,
                Vec::new(),
                format!("denied: the turn ended before the person was asked; {class}"),
                Some(TURN_CANCELLED.into()),
            );
        }
        let open: Vec<String> = self
            .confirms
            .iter()
            .filter(|(_, id)| {
                self.auths
                    .get(id)
                    .is_some_and(|a| a.turn_id.as_deref() == Some(turn_id))
            })
            .map(|(c, _)| c.clone())
            .collect();
        for c in open {
            self.resolve_confirm(&c, false, "cancelled");
        }
    }

    /// While a confirmation is open, a spoken request is its answer. True if it was taken as
    /// one (also when unclear: then the person is asked again).
    fn on_spoken_answer(&mut self, text: &str, client_ref: Option<String>) -> bool {
        let Some((confirm_id, id)) = self
            .confirms
            .iter()
            .max_by_key(|(_, id)| **id)
            .map(|(c, id)| (c.clone(), *id))
        else {
            return false;
        };
        let turn_id = self.auths.get(&id).and_then(|a| a.turn_id.clone());
        // `audio` waits for `understood` of its request; it belongs to the asking turn
        self.broadcast(Event::Understood {
            turn_id: turn_id.clone().unwrap_or_default(),
            text: text.to_string(),
            source: Source::Voice,
            client_ref,
        });
        match parse_answer(text) {
            Some(allow) => {
                self.resolve_confirm(&confirm_id, allow, "voice");
            }
            None => {
                info!(confirm_id, text, "unclear spoken answer, asking again");
                let spoken = turn_id
                    .as_deref()
                    .is_some_and(|t| self.speak_in_turn(t, SAY_YES_OR_NO.into()));
                if !spoken {
                    self.broadcast(Event::Error {
                        turn_id,
                        message: SAY_YES_OR_NO.into(),
                    });
                }
            }
        }
        true
    }

    fn confirm_open(&self) -> bool {
        !self.confirms.is_empty()
    }

    /// Speak `text` in a running spoken turn (after what is pending). False if it is not one.
    fn speak_in_turn(&mut self, turn_id: &str, text: String) -> bool {
        let Some(turn) = self
            .running
            .as_mut()
            .filter(|t| t.id == turn_id && !t.cancel_requested)
        else {
            return false;
        };
        let Some(speech) = turn.speech.as_mut() else {
            return false;
        };
        let mut events: Vec<Event> = speech.flush(turn_id).into_iter().collect();
        events.push(speech.speak(turn_id, text));
        for e in events {
            self.broadcast(e);
        }
        true
    }

    /// 2-s rule: nothing said yet in a spoken turn → [`FILLER`], once.
    fn on_filler_due(&mut self, turn_id: &str) {
        let Some(turn) = self
            .running
            .as_mut()
            .filter(|t| t.id == turn_id && !t.cancel_requested)
        else {
            return;
        };
        if turn.first_text_ms.is_some() {
            return;
        }
        let Some(speech) = turn.speech.as_mut() else {
            return;
        };
        if speech.next_seq != 0 {
            return;
        }
        let event = speech.speak(turn_id, FILLER.into());
        info!(turn_id, "no text from the thinker yet: filler");
        self.broadcast(event);
    }
}

/// What exactly would run, for the confirmation's details.
fn detail_of(tool: &str, input: &serde_json::Value) -> String {
    if tool == "Bash"
        && let Some(cmd) = input.get("command").and_then(|c| c.as_str())
    {
        return cmd.to_string();
    }
    let text = format!("{tool} {input}");
    if text.chars().count() > 500 {
        text.chars().take(500).collect::<String>() + "…"
    } else {
        text
    }
}

/// A spoken answer to a confirmation: yes, no, or unclear (`None`, the person is asked again).
///
/// Only an utterance that is essentially an answer counts: a question („Ist das sicher?“,
/// „Was genau schickst du?“) or a new request („Mach erst mal das Licht aus“) is unclear, and so
/// is a mix of yes and no („Ja, aber nicht an die“). A clear word at the start counts in a longer
/// sentence („Nein, lass das bitte lieber bleiben“); any other yes/no word only in a short one.
/// Phrases that say yes with a „nicht“ („Klar, warum nicht“, „Ist nicht schlimm“) are yes.
pub fn parse_answer(text: &str) -> Option<bool> {
    /// A no that may stand at the start of a longer sentence.
    const NO_LEAD: [&str; 10] = [
        "nein",
        "nee",
        "nö",
        "ne",
        "stopp",
        "stop",
        "abbrechen",
        "keinesfalls",
        "niemals",
        "no",
    ];
    /// Other no words (only in a short answer).
    const NO: [&str; 5] = ["nicht", "lass", "lasse", "abbruch", "halt"];
    /// A yes that may stand at the start of a longer sentence.
    const YES_LEAD: [&str; 15] = [
        "ja",
        "jo",
        "jap",
        "jawohl",
        "okay",
        "ok",
        "yes",
        "gerne",
        "gern",
        "darfst",
        "einverstanden",
        "freilich",
        "selbstverständlich",
        "natürlich",
        "klar",
    ];
    /// Other yes words (only in a short answer: „mach“ also starts a new request).
    const YES: [&str; 7] = ["mach", "machs", "mache", "sicher", "genau", "los", "bitte"];
    /// Phrases with a „nicht“ that say yes.
    const YES_PHRASES: [&str; 8] = [
        "warum nicht",
        "wieso nicht",
        "weshalb nicht",
        "nicht schlimm",
        "kein problem",
        "nichts dagegen",
        "spricht nichts dagegen",
        "auf jeden fall",
    ];
    /// A sentence starting with one of these is a question.
    const QUESTION: [&str; 22] = [
        "was", "wie", "wer", "wo", "wohin", "woher", "warum", "wieso", "weshalb", "wann", "welche",
        "welcher", "welches", "wozu", "ist", "bist", "sind", "kannst", "können", "soll", "sollte",
        "musst",
    ];
    /// Words that make a yes or no conditional.
    const BUT: [&str; 4] = ["aber", "außer", "erst", "wenn"];

    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let first = *words.first()?;
    let joined = words.join(" ");
    let phrase = YES_PHRASES.iter().find(|p| joined.contains(*p));
    // the words left once a yes phrase is taken out
    let without = phrase.map_or_else(|| joined.clone(), |p| joined.replacen(p, " ", 1));
    let rest: Vec<&str> = without.split(' ').filter(|w| !w.is_empty()).collect();
    // „Warum nicht?“ is a yes; „Ist das nicht schlimm?“ a question
    let phrase_first = phrase.is_some_and(|p| joined.starts_with(p));
    if !phrase_first && (text.contains('?') || QUESTION.contains(&first)) {
        return None;
    }
    if rest.iter().any(|w| BUT.contains(w)) {
        return None;
    }
    // „ne“ is „eine“ in „mach ne Kopie“: a no only at the start
    let no_word =
        |i: usize, w: &&str| (NO_LEAD.contains(w) && (*w != "ne" || i == 0)) || NO.contains(w);
    let no_hit = rest.iter().enumerate().any(|(i, w)| no_word(i, w));
    let strong_yes = phrase.is_some() || rest.iter().any(|w| YES_LEAD.contains(w));
    let yes_hit = strong_yes || rest.iter().any(|w| YES.contains(w));
    let short = words.len() <= 4;
    match (yes_hit, no_hit) {
        // „Mach das nicht“, „Sicher nicht“: a weak yes word with a no is a no
        (true, true) if !strong_yes => (NO_LEAD.contains(&first) || short).then_some(false),
        // „Ja nein“, „Ja, lass mal“: unclear, ask again rather than guess
        (true, true) => None,
        (false, true) => (NO_LEAD.contains(&first) || short).then_some(false),
        (true, false) => (YES_LEAD.contains(&first) || phrase.is_some() || short).then_some(true),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        hub: Hub,
        _dir: tempfile::TempDir,
        rx: mpsc::UnboundedReceiver<HubMsg>,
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
        .unwrap()
        // never snapper in unit tests
        .with_snapshotter(Arc::new(FakeSnapper::default()));
        Fixture { hub, _dir: dir, rx }
    }

    /// Counts snapshot pairs instead of taking them; numbers count up from 1.
    #[derive(Default)]
    struct FakeSnapper {
        calls: std::sync::Mutex<Vec<(String, String)>>,
        fail_home: bool,
    }

    impl Snapshotter for Arc<FakeSnapper> {
        fn take(
            &self,
            description: String,
            userdata: String,
        ) -> crate::snapshot::BoxFuture<SnapshotOutcome> {
            let mut calls = self.calls.lock().unwrap();
            calls.push((description, userdata));
            let n = calls.len();
            let fail_home = self.fail_home;
            Box::pin(async move {
                let mut out = SnapshotOutcome {
                    taken: vec![format!("root#{}", 40 + n)],
                    errors: Vec::new(),
                };
                if fail_home {
                    out.errors.push("home: timed out after 5 s".into());
                } else {
                    out.taken.push(format!("home#{n}"));
                }
                out
            })
        }
    }

    impl Snapshotter for FakeSnapper {
        fn take(
            &self,
            description: String,
            userdata: String,
        ) -> crate::snapshot::BoxFuture<SnapshotOutcome> {
            self.calls.lock().unwrap().push((description, userdata));
            Box::pin(async {
                SnapshotOutcome {
                    taken: vec!["root#1".into(), "home#1".into()],
                    errors: Vec::new(),
                }
            })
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
                capabilities: Vec::new(),
            },
        );
        let welcome = rx.try_recv().unwrap();
        assert!(matches!(welcome.event, Event::Welcome { .. }));
        if role == Role::Surface {
            let stage = rx.try_recv().unwrap();
            assert!(matches!(stage.event, Event::Stage { .. }));
        }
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
            voice: None,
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
                tempo: None,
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
                tempo: None,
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
                cwd: None,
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
                cwd: None,
            },
        );
        let tev = drain(&mut t);
        assert!(
            matches!(&tev[0], Event::PermissionDecision { request_id, allow: true, message: None, .. } if request_id == "a")
        );
        assert!(
            matches!(&tev[1], Event::PermissionDecision { request_id, allow: false, message: Some(_), .. } if request_id == "b")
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
            cwd: None,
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
                tempo: None,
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

    /// Step 8: the conversation gets USER.md of the cockpit as `user`; the model's own change of
    /// a protected path there is asked first, an ordinary file of the cockpit is not.
    #[tokio::test]
    async fn cockpit_user_block_and_protected_paths() {
        let (mut f, _snap) = guard_fixture(false);
        let cockpit_dir = f._dir.path().join("cockpit");
        std::fs::create_dir_all(cockpit_dir.join("journal")).unwrap();
        std::fs::write(
            cockpit_dir.join("USER.md"),
            "---\ntype: user\ntitle: \"Max\"\ndata_class: pii\n---\n\n# Max\n\n## Vorgaben\n- Duzen.\n",
        )
        .unwrap();
        let cockpit = Arc::new(crate::cockpit::Cockpit::new(&cockpit_dir, "Europe/Berlin"));
        f.hub = f.hub.with_cockpit(cockpit);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("Hallo"));
        let turn = match &drain(&mut t)[..] {
            [
                Event::Think {
                    turn_id, context, ..
                },
            ] => {
                let user = context.user.as_deref().unwrap();
                assert!(
                    user.starts_with("# Max") && user.contains("- Duzen."),
                    "{user}"
                );
                assert!(!user.contains("data_class"), "{user}");
                assert!(context.user_rev > 0);
                turn_id.clone()
            }
            other => panic!("unexpected {other:?}"),
        };
        drain(&mut s);
        let write = |id: &str, rel: &str| Event::PermissionRequest {
            request_id: id.into(),
            turn_id: Some(turn.clone()),
            tool: "Write".into(),
            input: json!({"file_path": cockpit_dir.join(rel).to_string_lossy(), "content": "x"}),
            cwd: None,
        };
        send(&mut f.hub, 2, write("w1", "USER.md"));
        let ev = drain(&mut s);
        let (_, _, question, _) = confirm_request(&ev);
        assert_eq!(
            question,
            "Darf ich „USER.md“ im Cockpit ändern? Das ist ein geschützter Pfad."
        );
        // a journal file is no protected path: a change like any other (snapshot, no question)
        send(&mut f.hub, 2, write("w2", "journal/2026/x.md"));
        settle(&mut f, 30).await;
        let d = decisions(&drain(&mut t));
        assert!(d.iter().any(|d| d.0 == "w2" && d.1), "{d:?}");
        // Bash that changes a skill asks too; one that only reads does not
        let mut class_of = |cmd: String| {
            let input = json!({ "command": cmd });
            let env = f.hub.guardian_env.as_ref().unwrap();
            let a = guardian::assess_in(env, "Bash", &input, None);
            // step 8d: the rule cockpit_protected (stage fragen by default)
            f.hub
                .apply_rules(
                    "Bash",
                    &input,
                    None,
                    a,
                    Lane::Main,
                    crate::taint::MAIN,
                    None,
                )
                .risk
        };
        let dir = cockpit_dir.display();
        assert_eq!(class_of(format!("rm -r {dir}/skills/x")), Risk::Grey);
        assert_eq!(class_of(format!("cat {dir}/USER.md")), Risk::Read);
    }

    #[tokio::test]
    async fn memory_and_persona_in_context_status_and_switch() {
        let mut f = fixture();
        let dir = f._dir.path().to_path_buf();
        let memory = Arc::new(Memory::new(dir.join("data"), "Europe/Berlin"));
        let personas = Arc::new(Personas::new(dir.join("config")));
        memory
            .add(&crate::memory::AddArgs {
                fact: "Trinkt Kaffee schwarz.".into(),
                topic: Some("preferences".into()),
                source: None,
            })
            .unwrap();
        f.hub = f.hub.with_personal(memory.clone(), personas.clone());
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("Hallo"));
        let (rev, prev) = match &drain(&mut t)[..] {
            [Event::Think { context, .. }] => {
                assert!(
                    context
                        .memory
                        .as_deref()
                        .unwrap()
                        .contains("- Trinkt Kaffee schwarz. (m1)")
                );
                let p = context.persona.as_ref().unwrap();
                assert_eq!((p.id.as_str(), p.name.as_str()), ("archy", "Agent Archy"));
                (context.memory_rev, context.persona_rev)
            }
            other => panic!("unexpected {other:?}"),
        };
        let turn = f.hub.running.as_ref().unwrap().id.clone();
        send(&mut f.hub, 2, think_done(&turn, false));
        drain(&mut s);

        // a surface switches (archyctl persona greta): status to everyone, voice in audio.toml
        send(
            &mut f.hub,
            1,
            Event::PersonaSwitch {
                persona: "Greta".into(),
            },
        );
        match &drain(&mut s)[..] {
            [Event::ActionLogged { .. }, Event::Status { persona, .. }] => {
                let p = persona.as_ref().unwrap();
                assert_eq!(p.id, "greta");
                assert_eq!(p.color.as_deref(), Some("#4a6fa5"));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(drain(&mut t).is_empty(), "status goes to the surfaces only");
        assert_eq!(
            crate::settings::read(&dir.join("config/audio.toml"))
                .unwrap()
                .voice,
            "sohee"
        );
        send(
            &mut f.hub,
            1,
            Event::PersonaSwitch {
                persona: "Zorro".into(),
            },
        );
        assert!(matches!(
            &drain(&mut s)[..],
            [Event::ActionLogged { .. }, Event::Error { .. }]
        ));
        // the thinker may not switch this way
        send(
            &mut f.hub,
            2,
            Event::PersonaSwitch {
                persona: "archy".into(),
            },
        );
        assert_eq!(personas.active().id, "greta");
        drain(&mut t);

        // the next turn: new persona, same memory rev
        send(&mut f.hub, 1, ask("Wie heißt du?"));
        match &drain(&mut t)[..] {
            [Event::Think { context, .. }] => {
                assert_eq!(context.persona.as_ref().unwrap().name, "Greta");
                assert!(context.persona_rev > prev);
                assert_eq!(context.memory_rev, rev);
            }
            other => panic!("unexpected {other:?}"),
        }
        // a persona tool: HubMsg::PersonaChanged → status to everyone
        drain(&mut s);
        f.hub.handle(HubMsg::PersonaChanged);
        assert!(matches!(&drain(&mut s)[..], [Event::Status { .. }]));
    }

    #[tokio::test]
    async fn modules_in_status_and_tools_changed_to_thinker() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        f.hub.handle(HubMsg::Modules {
            connected: vec!["desktop".into()],
            tools_changed: true,
        });
        match &drain(&mut t)[..] {
            [Event::ToolsChanged { modules }] => assert_eq!(modules, &["desktop".to_string()]),
            other => panic!("unexpected {other:?}"),
        }
        assert!(
            drain(&mut s).is_empty(),
            "surfaces do not get tools_changed"
        );
        // connection state only: no tools_changed
        f.hub.handle(HubMsg::Modules {
            connected: vec!["desktop".into()],
            tools_changed: false,
        });
        assert!(drain(&mut t).is_empty());
        send(&mut f.hub, 1, Event::StatusRequest {});
        match &drain(&mut s)[..] {
            [Event::Status { clients, .. }] => {
                assert!(
                    clients.contains(&"module:desktop".to_string()),
                    "{clients:?}"
                );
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
                input_rewritten: None,
                risk: None,
                snapshots: Vec::new(),
                ts_ms: 1,
                turn_id: None,
                kind: "mcp".into(),
                tool: "mcp__archentic__now".into(),
                input: json!({}),
                decision: "info".into(),
                reason: String::new(),
            },
            lane: None,
            run: None,
        });
        let sev = drain(&mut s);
        assert!(
            matches!(sev.last().unwrap(), Event::ActionLogged { entry } if entry.turn_id.as_deref() == Some(turn.as_str()))
        );
    }

    // ---- step 4: talk, speak, timed ----

    fn connect_named(
        hub: &mut Hub,
        id: ClientId,
        role: Role,
        name: &str,
    ) -> mpsc::UnboundedReceiver<Envelope> {
        let mut rx = connect(hub, id, role);
        send(
            hub,
            id,
            Event::Hello {
                role,
                name: name.into(),
                capabilities: Vec::new(),
            },
        );
        drain(&mut rx);
        rx
    }

    fn voice_ask(text: &str, released_ts_ms: u64, play: bool) -> Event {
        Event::Ask {
            text: text.into(),
            source: Source::Voice,
            client_ref: None,
            voice: Some(VoiceInfo {
                released_ts_ms,
                audio_ms: 1200,
                stt_ms: 200,
                play,
            }),
        }
    }

    fn delta(turn: &str, text: &str) -> Event {
        Event::ThinkDelta {
            turn_id: turn.into(),
            text: text.into(),
        }
    }

    fn think_done(turn: &str, cancelled: bool) -> Event {
        Event::ThinkDone {
            turn_id: turn.into(),
            cost_usd: None,
            usage: Usage::default(),
            session_id: None,
            cancelled,
            tempo: None,
        }
    }

    fn speaks(events: &[Event]) -> Vec<(u32, String, bool)> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Speak {
                    seq, text, play, ..
                } => Some((*seq, text.clone(), *play)),
                _ => None,
            })
            .collect()
    }

    fn timed(events: &[Event]) -> Vec<VoiceTimings> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Timed { timings, .. } => Some(timings.clone()),
                _ => None,
            })
            .collect()
    }

    /// Feed messages the hub sent to itself (timeouts) back into it.
    fn pump(f: &mut Fixture) {
        while let Ok(msg) = f.rx.try_recv() {
            f.hub.handle(msg);
        }
    }

    #[tokio::test]
    async fn talk_start_barges_in_and_listens() {
        let mut f = fixture();
        let mut audio = connect_named(&mut f.hub, 1, Role::Surface, "audio");
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(
            &mut f.hub,
            1,
            voice_ask("Erzähl was", clock::now_ms(), true),
        );
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Es war einmal. Ein König"));
        drain(&mut audio);

        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Start,
            },
        );
        assert!(matches!(&drain(&mut t)[..], [Event::Interrupt { turn_id }] if *turn_id == turn));
        let ev = drain(&mut audio);
        assert_eq!(kinds(&ev), ["listen"], "no error: audio is connected");
        assert!(matches!(ev[0], Event::Listen { active: true }));

        // a second press while the cancel is pending does not interrupt again
        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Start,
            },
        );
        assert!(drain(&mut t).is_empty());
        drain(&mut audio);

        // nothing more is spoken for the cancelled turn, also not the rest at think_done
        send(&mut f.hub, 2, delta(&turn, " hatte drei Töchter. Die"));
        send(&mut f.hub, 2, think_done(&turn, true));
        let ev = drain(&mut audio);
        assert!(speaks(&ev).is_empty(), "{ev:?}");
        assert!(matches!(
            ev.last().unwrap(),
            Event::Done {
                cancelled: true,
                ..
            }
        ));

        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Stop,
            },
        );
        assert!(matches!(
            &drain(&mut audio)[..],
            [Event::Listen { active: false }]
        ));
    }

    #[tokio::test]
    async fn voice_ask_released_before_the_last_press_is_dropped() {
        let mut f = fixture();
        let mut audio = connect_named(&mut f.hub, 1, Role::Surface, "audio");
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let released = clock::now_ms().saturating_sub(50);
        // the key is pressed again before the `ask` of the last release arrives
        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Start,
            },
        );
        drain(&mut audio);
        send(&mut f.hub, 1, voice_ask("Alte Frage", released, true));
        assert!(drain(&mut t).is_empty(), "the thinker never sees it");
        let ev = drain(&mut audio);
        assert_eq!(kinds(&ev), ["understood", "done"], "{ev:?}");
        assert!(matches!(
            ev[1],
            Event::Done {
                cancelled: true,
                ..
            }
        ));
        // a question released after the press runs normally
        send(
            &mut f.hub,
            1,
            voice_ask("Neue Frage", clock::now_ms(), true),
        );
        assert!(matches!(&drain(&mut t)[..], [Event::Think { text, .. }] if text == "Neue Frage"));
    }

    #[tokio::test]
    async fn spoken_check_is_answered_aloud_and_labelled() {
        let mut f = fixture();
        let mut audio = connect_named(&mut f.hub, 1, Role::Surface, "audio");
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let mut check = voice_ask("Wie spät ist es?", clock::now_ms(), false);
        if let Event::Ask { source, .. } = &mut check {
            *source = Source::Check;
        }
        send(&mut f.hub, 1, check);
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Es ist acht. Gut"));
        assert_eq!(
            speaks(&drain(&mut audio)),
            [(0, "Es ist acht.".to_string(), false)]
        );
        send(&mut f.hub, 2, think_done(&turn, false));
        send(
            &mut f.hub,
            1,
            Event::Sounding {
                turn_id: turn.clone(),
                seq: 0,
                sound_ts_ms: clock::now_ms(),
                tts_ms: 300,
            },
        );
        let timings = std::fs::read_to_string(f.hub.store.timings_path()).unwrap();
        assert!(timings.contains("\"source\":\"check\""), "{timings}");
    }

    #[tokio::test]
    async fn talk_start_drops_waiting_spoken_turns_only() {
        let mut f = fixture();
        let mut audio = connect_named(&mut f.hub, 1, Role::Surface, "audio");
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("eins"));
        send(&mut f.hub, 1, voice_ask("zwei", clock::now_ms(), true));
        send(&mut f.hub, 1, ask("drei"));
        let first = think_turn_id(&drain(&mut t));
        drain(&mut audio);
        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Start,
            },
        );
        let ev = drain(&mut audio);
        assert_eq!(kinds(&ev), ["done", "listen"]);
        assert!(matches!(
            &ev[0],
            Event::Done {
                cancelled: true,
                ..
            }
        ));
        // the running turn ends, then the waiting text turn runs
        send(&mut f.hub, 2, think_done(&first, true));
        let next = drain(&mut t);
        assert!(
            matches!(&next[..], [Event::Interrupt { .. }, Event::Think { text, .. }] if text == "drei"),
            "{next:?}"
        );
    }

    #[tokio::test]
    async fn talk_without_audio_service_says_so() {
        let mut f = fixture();
        let mut shell = connect_named(&mut f.hub, 1, Role::Surface, "shell");
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Start,
            },
        );
        let ev = drain(&mut shell);
        assert_eq!(kinds(&ev), ["listen", "error"]);
        assert!(matches!(&ev[1], Event::Error { turn_id: None, message } if message == NO_AUDIO));
        // the thinker gets neither listen nor the error
        assert!(drain(&mut t).is_empty());
    }

    #[tokio::test]
    async fn listen_file_and_audio_state_go_to_surfaces_only() {
        let mut f = fixture();
        let mut ctl = connect_named(&mut f.hub, 1, Role::Surface, "archyctl");
        let mut audio = connect_named(&mut f.hub, 2, Role::Surface, "audio");
        let mut t = connect(&mut f.hub, 3, Role::Thinker);
        let file = Event::ListenFile {
            path: "/tmp/E1-1.wav".into(),
            play: false,
            client_ref: Some("c1".into()),
        };
        send(&mut f.hub, 1, file.clone());
        assert_eq!(drain(&mut audio), std::slice::from_ref(&file));
        assert_eq!(drain(&mut ctl), [file]);
        let state = Event::AudioState {
            phase: protocol::AudioPhase::Idle,
            detail: Some("Nichts verstanden".into()),
            client_ref: Some("c1".into()),
        };
        send(&mut f.hub, 2, state.clone());
        assert_eq!(drain(&mut ctl), std::slice::from_ref(&state));
        assert_eq!(drain(&mut audio), [state]);
        assert!(drain(&mut t).is_empty());
    }

    #[tokio::test]
    async fn speak_only_for_voice_turns() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);

        // a typed turn: say, but no speak
        send(&mut f.hub, 1, ask("Wie spät?"));
        let turn = think_turn_id(&drain(&mut t));
        send(
            &mut f.hub,
            2,
            delta(&turn, "Es ist acht Uhr. Schönen Abend."),
        );
        send(&mut f.hub, 2, think_done(&turn, false));
        assert!(speaks(&drain(&mut s)).is_empty());

        // a spoken turn with play false (a measuring check)
        send(
            &mut f.hub,
            1,
            voice_ask("Wie spät?", clock::now_ms(), false),
        );
        let turn = think_turn_id(&drain(&mut t));
        drain(&mut s);
        send(&mut f.hub, 2, delta(&turn, "**Es ist acht"));
        assert!(speaks(&drain(&mut s)).is_empty(), "sentence still open");
        send(&mut f.hub, 2, delta(&turn, " Uhr.** Schönen"));
        let ev = drain(&mut s);
        assert_eq!(kinds(&ev), ["say", "speak"]);
        assert_eq!(speaks(&ev), [(0, "Es ist acht Uhr.".into(), false)]);
        send(&mut f.hub, 2, delta(&turn, " Abend"));
        send(&mut f.hub, 2, think_done(&turn, false));
        let ev = drain(&mut s);
        assert_eq!(kinds(&ev), ["say", "speak", "done"]);
        assert_eq!(speaks(&ev), [(1, "Schönen Abend".into(), false)]);
    }

    #[tokio::test]
    async fn tool_use_speaks_the_lead_in_at_once() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(
            &mut f.hub,
            1,
            voice_ask("Wie wird das Wetter?", clock::now_ms(), false),
        );
        let turn = think_turn_id(&drain(&mut t));
        drain(&mut s);
        // the lead-in ends the text block; nothing follows until the tool is done
        send(&mut f.hub, 2, delta(&turn, "Ich schaue kurz nach."));
        assert!(speaks(&drain(&mut s)).is_empty(), "the dot alone waits");
        send(
            &mut f.hub,
            2,
            Event::ThinkTool {
                turn_id: turn.clone(),
                tool: "WebSearch".into(),
                input: serde_json::json!({"query": "Wetter morgen"}),
            },
        );
        let ev = drain(&mut s);
        assert_eq!(kinds(&ev), ["action_logged", "speak", "working"]);
        assert_eq!(speaks(&ev), [(0, "Ich schaue kurz nach.".into(), false)]);
        // a tool use with nothing pending speaks nothing
        send(
            &mut f.hub,
            2,
            Event::ThinkTool {
                turn_id: turn.clone(),
                tool: "WebFetch".into(),
                input: serde_json::json!({}),
            },
        );
        assert_eq!(kinds(&drain(&mut s)), ["action_logged", "working"]);
        send(&mut f.hub, 2, delta(&turn, "Morgen wird es trocken."));
        send(&mut f.hub, 2, think_done(&turn, false));
        let ev = drain(&mut s);
        assert_eq!(speaks(&ev), [(1, "Morgen wird es trocken.".into(), false)]);
    }

    #[tokio::test]
    async fn speak_text_turns_setting() {
        let mut f = fixture();
        f.hub.speak_text_turns = true;
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("Wie spät?"));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Acht Uhr."));
        send(&mut f.hub, 2, think_done(&turn, false));
        let ev = drain(&mut s);
        assert_eq!(speaks(&ev), [(0, "Acht Uhr.".into(), true)]);
        // no voice info: no timings
        assert!(timed(&ev).is_empty());
        assert!(f.hub.voice_rounds.is_empty());
    }

    #[tokio::test]
    async fn spoken_turn_without_thinker_says_why() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        send(&mut f.hub, 1, voice_ask("Hallo", clock::now_ms(), true));
        let ev = drain(&mut s);
        assert_eq!(kinds(&ev), ["understood", "error", "speak", "done"]);
        assert_eq!(speaks(&ev), [(0, NO_THINKER.into(), true)]);
    }

    #[tokio::test]
    async fn timed_when_first_sound_arrives() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let released = clock::now_ms() - 500;
        send(&mut f.hub, 1, voice_ask("Wie spät?", released, true));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Acht Uhr. "));
        send(&mut f.hub, 2, delta(&turn, "Gute"));
        drain(&mut s);
        // seq 1 does not count; seq 0 completes the timings (before the turn is done)
        let sounding = |seq: u32, after: u64| Event::Sounding {
            turn_id: turn.clone(),
            seq,
            sound_ts_ms: released + after,
            tts_ms: 300,
        };
        send(&mut f.hub, 1, sounding(1, 2500));
        assert!(drain(&mut s).is_empty());
        send(&mut f.hub, 1, sounding(0, 1500));
        let ev = drain(&mut s);
        let [tm] = &timed(&ev)[..] else {
            panic!("one timed expected: {ev:?}")
        };
        assert_eq!(tm.stt_ms, 200);
        assert!((500..5000).contains(&tm.to_text_ms), "{tm:?}");
        let first_text = tm.to_first_text_ms.expect("first text");
        assert!(first_text >= tm.to_text_ms && first_text < 5000, "{tm:?}");
        assert_eq!(tm.to_first_sound_ms, Some(1500));
        assert_eq!(tm.tts_first_chunk_ms, Some(300));
        // the thinker gets no timed
        assert!(drain(&mut t).is_empty());

        // a repeated sounding and the timeout after done change nothing
        send(&mut f.hub, 1, sounding(0, 1600));
        send(&mut f.hub, 2, think_done(&turn, false));
        f.hub.handle(HubMsg::TimedTimeout {
            turn_id: turn.clone(),
        });
        assert!(timed(&drain(&mut s)).is_empty());

        let lines = std::fs::read_to_string(f.hub.store.timings_path()).unwrap();
        let lines: Vec<serde_json::Value> = lines
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["turn_id"], turn.as_str());
        assert_eq!(lines[0]["text"], "Wie spät?");
        assert_eq!(lines[0]["timings"]["to_first_sound_ms"], 1500);
        assert!(lines[0]["ts_ms"].as_u64().is_some());
    }

    #[tokio::test]
    async fn timed_without_sound_after_grace() {
        let mut f = fixture();
        f.hub.timed_grace = Duration::from_millis(20);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, voice_ask("Wie spät?", clock::now_ms(), true));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Acht."));
        send(&mut f.hub, 2, think_done(&turn, false));
        assert!(timed(&drain(&mut s)).is_empty(), "wait for the first sound");
        tokio::time::sleep(Duration::from_millis(80)).await;
        pump(&mut f);
        let ev = drain(&mut s);
        let [tm] = &timed(&ev)[..] else {
            panic!("one timed expected: {ev:?}")
        };
        assert!(tm.to_first_text_ms.is_some());
        assert_eq!(tm.to_first_sound_ms, None);
        assert_eq!(tm.tts_first_chunk_ms, None);
        assert!(f.hub.voice_rounds.is_empty());
        // a late sounding is ignored
        send(
            &mut f.hub,
            1,
            Event::Sounding {
                turn_id: turn,
                seq: 0,
                sound_ts_ms: clock::now_ms(),
                tts_ms: 1,
            },
        );
        assert!(drain(&mut s).is_empty());
        let lines = std::fs::read_to_string(f.hub.store.timings_path()).unwrap();
        assert_eq!(lines.lines().count(), 1);
    }

    fn done_with_tempo(turn: &str, calls: u32) -> Event {
        Event::ThinkDone {
            turn_id: turn.into(),
            cost_usd: Some(0.01),
            usage: Usage::default(),
            session_id: Some("s1".into()),
            cancelled: false,
            tempo: Some(TurnTempo {
                model_calls_before_text: calls,
                model_calls: calls + 1,
                tools_before_text: vec![protocol::ToolTiming {
                    tool: "WebSearch".into(),
                    ms: Some(1200),
                }],
                tools: 1,
                first_text_ms: Some(2500),
                total_ms: 4000,
                context_tokens: Some(31_000),
                first_call_tokens: Some(30_000),
            }),
        }
    }

    fn timing_lines(f: &Fixture) -> Vec<serde_json::Value> {
        std::fs::read_to_string(f.hub.store.timings_path())
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn tempo_of_a_typed_turn_gets_a_line_of_its_own() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, ask("Wie wird das Wetter?"));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Morgen wird es trocken."));
        send(&mut f.hub, 2, done_with_tempo(&turn, 2));
        drain(&mut s);
        let lines = timing_lines(&f);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let l = &lines[0];
        assert_eq!(l["turn_id"], turn.as_str());
        assert_eq!(l["text"], "Wie wird das Wetter?");
        assert_eq!(l["source"], "text");
        assert_eq!(l["session_id"], "s1");
        assert!(l.get("timings").is_none(), "{l}");
        assert_eq!(l["tempo"]["model_calls_before_text"], 2);
        assert_eq!(l["tempo"]["tools_before_text"][0]["tool"], "WebSearch");
        assert_eq!(l["tempo"]["context_tokens"], 31_000);
        assert!(l["turn"]["first_text_ms"].as_u64().is_some(), "{l}");
        // a turn without tempo (older thinker) writes nothing
        send(&mut f.hub, 1, ask("Hallo"));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, think_done(&turn, false));
        assert_eq!(timing_lines(&f).len(), 1);
    }

    #[tokio::test]
    async fn tempo_of_a_spoken_turn_goes_into_its_voice_line() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let released = clock::now_ms() - 500;
        send(&mut f.hub, 1, voice_ask("Wie spät?", released, true));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Acht Uhr."));
        send(&mut f.hub, 2, done_with_tempo(&turn, 1));
        assert!(timing_lines(&f).is_empty(), "waits for the first sound");
        send(
            &mut f.hub,
            1,
            Event::Sounding {
                turn_id: turn.clone(),
                seq: 0,
                sound_ts_ms: released + 1500,
                tts_ms: 300,
            },
        );
        drain(&mut s);
        let lines = timing_lines(&f);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["timings"]["to_first_sound_ms"], 1500);
        assert_eq!(lines[0]["tempo"]["model_calls_before_text"], 1);
        assert_eq!(lines[0]["session_id"], "s1");

        // the first sound before done: voice line first, tempo in a line of its own
        send(&mut f.hub, 1, voice_ask("Und morgen?", released, true));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Sonnig."));
        send(
            &mut f.hub,
            1,
            Event::Sounding {
                turn_id: turn.clone(),
                seq: 0,
                sound_ts_ms: released + 900,
                tts_ms: 200,
            },
        );
        send(&mut f.hub, 2, done_with_tempo(&turn, 3));
        drain(&mut s);
        let lines = timing_lines(&f);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[1].get("tempo").is_none());
        assert_eq!(lines[2]["turn_id"], turn.as_str());
        assert_eq!(lines[2]["tempo"]["model_calls_before_text"], 3);
        assert!(lines[2].get("timings").is_none());
    }

    // ---- step 5: guardian, snapshots, confirmations, filler ----

    fn guard_fixture(fail_home: bool) -> (Fixture, Arc<FakeSnapper>) {
        let mut f = fixture();
        let snap = Arc::new(FakeSnapper {
            fail_home,
            ..Default::default()
        });
        f.hub.snapshotter = Arc::new(snap.clone());
        f.hub.guardian_env = Some(guardian::Env {
            home: "/home/emma".into(),
            links: Vec::new(),
            secret_dirs: vec!["/home/emma/repo/secrets".into()],
            secret_files: Vec::new(),
            shield: None,
        });
        f.hub.confirm_timeout = Duration::from_millis(40);
        f.hub.filler_after = Duration::from_millis(40);
        (f, snap)
    }

    /// Let spawned tasks (snapshots, timers) run, then feed their messages to the hub.
    async fn settle(f: &mut Fixture, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        pump(f);
    }

    fn bash_request(id: &str, cmd: &str) -> Event {
        Event::PermissionRequest {
            request_id: id.into(),
            turn_id: None,
            tool: "Bash".into(),
            input: json!({ "command": cmd }),
            cwd: None,
        }
    }

    fn decisions(events: &[Event]) -> Vec<(String, bool, Option<String>)> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::PermissionDecision {
                    request_id,
                    allow,
                    message,
                    ..
                } => Some((request_id.clone(), *allow, message.clone())),
                _ => None,
            })
            .collect()
    }

    fn confirm_request(events: &[Event]) -> (String, Option<String>, String, Option<String>) {
        events
            .iter()
            .find_map(|e| match e {
                Event::ConfirmRequest {
                    confirm_id,
                    turn_id,
                    question,
                    detail,
                    ..
                } => Some((
                    confirm_id.clone(),
                    turn_id.clone(),
                    question.clone(),
                    detail.clone(),
                )),
                _ => None,
            })
            .expect("confirm_request")
    }

    fn resolved(events: &[Event]) -> Vec<(bool, String)> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::ConfirmResolved { allow, via, .. } => Some((*allow, via.clone())),
                _ => None,
            })
            .collect()
    }

    fn start_turn(
        f: &mut Fixture,
        t: &mut mpsc::UnboundedReceiver<Envelope>,
        s: &mut mpsc::UnboundedReceiver<Envelope>,
    ) -> String {
        send(&mut f.hub, 1, ask("mach was"));
        let turn = think_turn_id(&drain(t));
        drain(s);
        turn
    }

    /// r6: a thinker that announced `updated_input` gets the search back rewritten to the
    /// shield; the action log keeps both inputs.
    #[tokio::test]
    async fn searches_run_shielded_for_a_thinker_that_can() {
        let (mut f, _snap) = guard_fixture(false);
        let prefix = crate::shield::prefix("/home/emma");
        if let Some(env) = &mut f.hub.guardian_env {
            env.shield = Some(prefix.clone());
        }
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let (tx, mut t) = mpsc::unbounded_channel();
        f.hub.handle(HubMsg::Connect {
            id: 2,
            transport: "test",
            tx,
        });
        send(
            &mut f.hub,
            2,
            Event::Hello {
                role: Role::Thinker,
                name: "thinker".into(),
                capabilities: vec![protocol::CAPABILITY_UPDATED_INPUT.into()],
            },
        );
        drain(&mut t);
        start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("a", "grep -r psk ~"));
        send(&mut f.hub, 2, bash_request("b", "tar czf /tmp/x.tgz ~"));
        send(&mut f.hub, 2, bash_request("c", "ls ~"));
        // a long one: the log shortens the rewritten input too
        send(
            &mut f.hub,
            2,
            bash_request("d", &format!("grep -r {} ~", "a".repeat(6000))),
        );
        let ev = drain(&mut t);
        let upd = |id: &str| {
            ev.iter().find_map(|e| match e {
                Event::PermissionDecision {
                    request_id,
                    allow,
                    updated_input,
                    ..
                } if request_id == id => Some((*allow, updated_input.clone())),
                _ => None,
            })
        };
        let (allow, rewritten) = upd("a").expect("decision a");
        assert!(allow);
        let rewritten = rewritten.expect("updated_input");
        assert_eq!(
            rewritten["command"],
            crate::shield::wrap(&prefix, "grep -r psk ~")
        );
        assert_eq!(upd("b"), Some((false, None)));
        assert_eq!(upd("c"), Some((true, None)));
        let log = f.hub.store.read_actions(10).unwrap();
        let a = log
            .iter()
            .find(|e| e.input["command"] == "grep -r psk ~")
            .unwrap();
        assert_eq!(a.decision, "allow");
        assert_eq!(a.input_rewritten.as_ref(), Some(&rewritten));
        assert!(a.reason.contains("abgeschirmte Suche"), "{}", a.reason);
        let c = log.iter().find(|e| e.input["command"] == "ls ~").unwrap();
        assert!(c.input_rewritten.is_none());
        assert!(upd("d").is_some_and(|(allow, u)| allow && u.is_some()));
        for e in &log {
            if let Some(r) = &e.input_rewritten {
                assert!(
                    r.to_string().chars().count() < 4500,
                    "{}",
                    r.to_string().len()
                );
            }
        }
    }

    /// Addendum 8f: the thinker reports the working directory of each call; the core judges
    /// relative paths there, and a wrong directory never allows more than none.
    #[tokio::test]
    async fn the_reported_working_directory_reaches_the_guardian() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        start_turn(&mut f, &mut t, &mut s);
        let mut allowed = |tool: &str, input: serde_json::Value, cwd: Option<&str>| {
            send(
                &mut f.hub,
                2,
                Event::PermissionRequest {
                    request_id: "x".into(),
                    turn_id: None,
                    tool: tool.into(),
                    input,
                    cwd: cwd.map(String::from),
                },
            );
            decisions(&drain(&mut t)).pop().expect("a decision").1
        };
        let grep = || json!({"command": "grep -r psk ."});
        // without a directory as before (older thinkers); this thinker cannot run a shield
        assert!(allowed("Bash", grep(), None));
        assert!(!allowed("Bash", grep(), Some("/home/emma/repo")));
        assert!(!allowed("Bash", grep(), Some("/home/emma")));
        assert!(allowed("Bash", grep(), Some("/home/emma/repo/docs")));
        assert!(!allowed(
            "Grep",
            json!({"pattern": "psk"}),
            Some("/home/emma/repo")
        ));
        // odd values count as none
        for odd in ["", "repo", "../repo", "/home/emma/repo\n"] {
            assert!(allowed("Bash", grep(), Some(odd)), "{odd:?}");
        }
        // and never help a call that is denied without them
        for cwd in ["/tmp", "/does/not/exist", "tmp", ""] {
            assert!(
                !allowed("Bash", json!({"command": "grep -r psk ~"}), Some(cwd)),
                "{cwd:?}"
            );
        }
        // a foreign file named relative to the directory
        assert!(!f.hub.run_is_tainted(crate::taint::MAIN));
        let input = json!({"file_path": "../inbox/brief.md"});
        f.hub
            .note_foreign("Read", &input, Some("/home/emma/cockpit/projects"), None);
        assert!(f.hub.run_is_tainted(crate::taint::MAIN));
    }

    /// Foreign text: a file named relative to the reported directory counts; a directory cannot
    /// make a foreign path harmless, and an MCP tool's path is not relative to it.
    #[tokio::test]
    async fn the_reported_directory_only_adds_foreign_text() {
        let tainted = |tool: &str, key: &str, path: &str, cwd: &str| {
            let (mut f, _snap) = guard_fixture(false);
            f.hub
                .note_foreign(tool, &json!({ key: path }), Some(cwd), None);
            f.hub.run_is_tainted(crate::taint::MAIN)
        };
        let inbox = "/home/emma/cockpit/inbox";
        assert!(tainted("Read", "file_path", "brief.md", inbox));
        assert!(tainted("Read", "file_path", "inbox/../x.md", "/home/emma"));
        assert!(!tainted("Read", "file_path", "x.md", "/home/emma"));
        assert!(!tainted(
            "mcp__archentic__brain_read",
            "path",
            "x.md",
            inbox
        ));
    }

    /// r6: without the capability the core judges as if there were no shield (phase A): the
    /// search is denied, never allowed unshielded.
    #[tokio::test]
    async fn no_rewrite_for_a_thinker_without_the_capability() {
        let (mut f, _snap) = guard_fixture(false);
        if let Some(env) = &mut f.hub.guardian_env {
            env.shield = Some(crate::shield::prefix("/home/emma"));
        }
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("a", "grep -r psk ~"));
        let ev = drain(&mut t);
        assert!(
            matches!(&ev[..], [Event::PermissionDecision { request_id, allow: false, updated_input: None, .. }] if request_id == "a"),
            "{ev:?}"
        );
        let log = f.hub.store.read_actions(10).unwrap();
        assert!(log.iter().all(|e| e.input_rewritten.is_none()));
    }

    #[tokio::test]
    async fn change_takes_one_snapshot_pair_per_turn() {
        let (mut f, snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let turn = start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("a", "touch ~/x"));
        send(&mut f.hub, 2, bash_request("b", "rm ~/y"));
        send(&mut f.hub, 2, bash_request("c", "ls ~"));
        // the read is allowed at once, the changes wait for the snapshot
        assert_eq!(decisions(&drain(&mut t)), [("c".into(), true, None)]);
        settle(&mut f, 20).await;
        assert_eq!(
            decisions(&drain(&mut t)),
            [("a".into(), true, None), ("b".into(), true, None)]
        );
        {
            let calls = snap.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0, format!("archentic {}: Bash", &turn[..8]));
            assert_eq!(calls[0].1, format!("archentic={turn}"));
        }
        // a later change in the same turn: no new pair, allowed at once
        send(&mut f.hub, 2, bash_request("d", "mkdir ~/z"));
        assert_eq!(decisions(&drain(&mut t)), [("d".into(), true, None)]);
        assert_eq!(snap.calls.lock().unwrap().len(), 1);

        let log = f.hub.store.read_actions(10).unwrap();
        let by = |tool_input: &str| {
            log.iter()
                .find(|e| e.input["command"] == tool_input)
                .unwrap()
                .clone()
        };
        let a = by("touch ~/x");
        assert_eq!(a.risk.as_deref(), Some("change"));
        assert_eq!(a.snapshots, ["root#41", "home#1"]);
        assert!(
            a.reason.contains("snapshots root#41 home#1"),
            "{}",
            a.reason
        );
        assert_eq!(by("mkdir ~/z").snapshots, ["root#41", "home#1"]);
        let c = by("ls ~");
        assert_eq!(c.risk.as_deref(), Some("read"));
        assert!(c.snapshots.is_empty());

        // the next turn gets a new pair
        send(&mut f.hub, 2, think_done(&turn, false));
        start_turn(&mut f, &mut t, &mut s);
        send(
            &mut f.hub,
            2,
            bash_request("e", "sudo systemctl restart bluetooth"),
        );
        settle(&mut f, 20).await;
        assert_eq!(decisions(&drain(&mut t)), [("e".into(), true, None)]);
        assert_eq!(snap.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn snapshot_failure_is_allowed_but_loud() {
        let (mut f, _snap) = guard_fixture(true);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("a", "cat a > b"));
        settle(&mut f, 20).await;
        assert_eq!(decisions(&drain(&mut t)), [("a".into(), true, None)]);
        let log = f.hub.store.read_actions(10).unwrap();
        let e = log.last().unwrap();
        assert_eq!(e.snapshots, ["root#41"]);
        assert!(
            e.reason
                .contains("WARNING: snapshot failed (home: timed out after 5 s)"),
            "{}",
            e.reason
        );
    }

    #[tokio::test]
    async fn outside_asks_first_and_a_click_allows() {
        let (mut f, snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let turn = start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("p", "git push"));
        assert!(drain(&mut t).is_empty(), "the thinker waits");
        let ev = drain(&mut s);
        assert_eq!(
            kinds(&ev),
            ["confirm_request"],
            "a typed turn: nothing spoken"
        );
        let (cid, turn_id, question, detail) = confirm_request(&ev);
        assert_eq!(turn_id.as_deref(), Some(turn.as_str()));
        assert_eq!(question, "Darf ich mit git push hochladen?");
        assert_eq!(detail.as_deref(), Some("git push"));
        assert!(matches!(&ev[0], Event::ConfirmRequest { timeout_s: 1, .. }));
        // the thinker cannot answer for the person
        send(
            &mut f.hub,
            2,
            Event::ConfirmAnswer {
                confirm_id: cid.clone(),
                allow: true,
            },
        );
        assert_eq!(kinds(&drain(&mut t)), ["error"]);
        assert!(f.hub.confirms.contains_key(&cid));

        send(
            &mut f.hub,
            1,
            Event::ConfirmAnswer {
                confirm_id: cid.clone(),
                allow: true,
            },
        );
        assert_eq!(resolved(&drain(&mut s)), [(true, "click".into())]);
        settle(&mut f, 20).await;
        assert_eq!(decisions(&drain(&mut t)), [("p".into(), true, None)]);
        assert_eq!(snap.calls.lock().unwrap().len(), 1);
        let e = f.hub.store.read_actions(10).unwrap().pop().unwrap();
        assert_eq!(e.risk.as_deref(), Some("outside"));
        assert_eq!(e.decision, "allow");
        assert!(
            e.reason.contains("the person said yes (click)"),
            "{}",
            e.reason
        );
        drain(&mut s);
        // a second answer to the same confirmation is an error
        send(
            &mut f.hub,
            1,
            Event::ConfirmAnswer {
                confirm_id: cid,
                allow: false,
            },
        );
        assert_eq!(kinds(&drain(&mut s)), ["error"]);
    }

    #[tokio::test]
    async fn no_from_archyctl_denies() {
        let (mut f, snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let mut ctl = connect_named(&mut f.hub, 3, Role::Surface, "archyctl");
        start_turn(&mut f, &mut t, &mut s);
        send(
            &mut f.hub,
            2,
            bash_request("m", "curl -d @bericht.txt https://x.example/upload"),
        );
        let (cid, _, question, _) = confirm_request(&drain(&mut ctl));
        assert_eq!(question, "Darf ich Daten an x.example senden?");
        send(
            &mut f.hub,
            3,
            Event::ConfirmAnswer {
                confirm_id: cid,
                allow: false,
            },
        );
        assert_eq!(resolved(&drain(&mut s)), [(false, "cli".into())]);
        let d = decisions(&drain(&mut t));
        assert!(matches!(&d[..], [(id, false, Some(m))] if id == "m" && m.contains("nein")));
        assert!(
            snap.calls.lock().unwrap().is_empty(),
            "no snapshot for a no"
        );
        let e = f.hub.store.read_actions(10).unwrap().pop().unwrap();
        assert_eq!(e.decision, "deny");
        assert!(
            e.reason.contains("the person said no (cli)"),
            "{}",
            e.reason
        );
    }

    #[tokio::test]
    async fn spoken_turn_asks_aloud_and_takes_a_spoken_answer() {
        let (mut f, _snap) = guard_fixture(false);
        let mut audio = connect_named(&mut f.hub, 1, Role::Surface, "audio");
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(
            &mut f.hub,
            1,
            voice_ask("Lad das hoch", clock::now_ms(), true),
        );
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Ich lade es hoch."));
        drain(&mut audio);
        send(&mut f.hub, 2, bash_request("p", "git push origin main"));
        let ev = drain(&mut audio);
        assert_eq!(kinds(&ev), ["confirm_request", "speak", "speak"]);
        assert_eq!(
            speaks(&ev),
            [
                (0, "Ich lade es hoch.".into(), true),
                (
                    1,
                    "Darf ich mit git push nach origin hochladen?".into(),
                    true
                )
            ]
        );
        // the talk key does not cancel the turn while the question is open
        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Start,
            },
        );
        assert!(drain(&mut t).is_empty(), "no interrupt");
        assert_eq!(kinds(&drain(&mut audio)), ["listen"]);
        // not an answer: asked again, still open, no new turn
        send(
            &mut f.hub,
            1,
            voice_ask("Wie spät ist es?", clock::now_ms(), true),
        );
        let ev = drain(&mut audio);
        assert_eq!(kinds(&ev), ["understood", "speak"]);
        assert!(matches!(&ev[0], Event::Understood { turn_id, .. } if *turn_id == turn));
        assert_eq!(speaks(&ev), [(2, SAY_YES_OR_NO.into(), true)]);
        assert!(f.hub.queue.is_empty() && drain(&mut t).is_empty());
        // yes
        send(
            &mut f.hub,
            1,
            voice_ask("Ja, mach das.", clock::now_ms(), true),
        );
        assert_eq!(resolved(&drain(&mut audio)), [(true, "voice".into())]);
        settle(&mut f, 20).await;
        assert_eq!(decisions(&drain(&mut t)), [("p".into(), true, None)]);
        // the answer goes on in the same turn
        send(&mut f.hub, 2, delta(&turn, "Erledigt."));
        send(&mut f.hub, 2, think_done(&turn, false));
        let ev = drain(&mut audio);
        assert_eq!(speaks(&ev), [(3, "Erledigt.".into(), true)]);
        // without an open question the talk key barges in again
        send(
            &mut f.hub,
            1,
            voice_ask("Und jetzt?", clock::now_ms(), true),
        );
        drain(&mut t);
        send(
            &mut f.hub,
            1,
            Event::Talk {
                action: TalkAction::Start,
            },
        );
        assert!(matches!(&drain(&mut t)[..], [Event::Interrupt { .. }]));
    }

    #[tokio::test]
    async fn timeout_cancel_and_end_of_turn_count_as_no() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let turn = start_turn(&mut f, &mut t, &mut s);
        // timeout
        send(&mut f.hub, 2, bash_request("a", "ssh nas uptime"));
        drain(&mut s);
        settle(&mut f, 70).await;
        assert_eq!(resolved(&drain(&mut s)), [(false, "timeout".into())]);
        let d = decisions(&drain(&mut t));
        assert!(
            matches!(&d[..], [(id, false, Some(m))] if id == "a" && m.contains("keine Antwort"))
        );
        // the turn ends while asking
        send(&mut f.hub, 2, bash_request("b", "ssh nas uptime"));
        drain(&mut s);
        send(&mut f.hub, 2, think_done(&turn, false));
        assert_eq!(resolved(&drain(&mut s)), [(false, "cancelled".into())]);
        assert!(matches!(&decisions(&drain(&mut t))[..], [(id, false, _)] if id == "b"));
        // cancel while asking
        start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("c", "npm publish"));
        drain(&mut s);
        send(&mut f.hub, 1, Event::Cancel { turn_id: None });
        assert_eq!(resolved(&drain(&mut s)), [(false, "cancelled".into())]);
        let tev = drain(&mut t);
        assert!(
            matches!(&decisions(&tev)[..], [(id, false, Some(m))] if id == "c" && m == TURN_CANCELLED)
        );
        assert!(f.hub.confirms.is_empty() && f.hub.auths.is_empty());
        let log = f.hub.store.read_actions(10).unwrap();
        assert_eq!(log.iter().filter(|e| e.decision == "deny").count(), 3);
    }

    #[tokio::test]
    async fn grey_zone_asks_never_denies() {
        let (mut f, snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        start_turn(&mut f, &mut t, &mut s);
        send(
            &mut f.hub,
            2,
            bash_request("n", "cat ~/repo/secrets/wifi.txt"),
        );
        let d = decisions(&drain(&mut t));
        assert!(matches!(&d[..], [(id, false, Some(m))] if id == "n" && m.contains("never-list")));
        assert!(
            drain(&mut s)
                .iter()
                .all(|e| !matches!(e, Event::ConfirmRequest { .. }))
        );

        send(&mut f.hub, 2, bash_request("g", "lsblk /dev/nvme0n1"));
        let (cid, _, question, _) = confirm_request(&drain(&mut s));
        assert!(question.contains("nvme0n1"), "{question}");
        send(
            &mut f.hub,
            1,
            Event::ConfirmAnswer {
                confirm_id: cid,
                allow: true,
            },
        );
        // only reads: allowed right away, without a snapshot
        assert_eq!(decisions(&drain(&mut t)), [("g".into(), true, None)]);
        assert!(snap.calls.lock().unwrap().is_empty());

        send(&mut f.hub, 2, bash_request("k", "kubectl get secrets"));
        let (_, _, question, _) = confirm_request(&drain(&mut s));
        assert!(question.contains("secrets"), "{question}");
        let e = f.hub.store.read_actions(10).unwrap();
        assert_eq!(e[1].risk.as_deref(), Some("grey"));
        assert_eq!(e[0].risk.as_deref(), Some("never"));
    }

    #[tokio::test]
    async fn foreign_text_makes_final_and_outward_calls_ask() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let turn = start_turn(&mut f, &mut t, &mut s);
        let authorize = |f: &mut Fixture| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            f.hub.handle(HubMsg::Authorize {
                tool: "bank_transfer".into(),
                input: json!({"amount": 500}),
                declared_risk: Some("final".into()),
                reply,
                lane: None,
                run: None,
            });
            rx
        };
        // before any foreign text a final module tool runs (after its snapshot)
        let mut a = authorize(&mut f);
        settle(&mut f, 20).await;
        assert!(a.try_recv().unwrap().allow);
        assert!(!f.hub.run_is_tainted(crate::taint::MAIN));
        // a letter from the cockpit's inbox comes in
        send(
            &mut f.hub,
            2,
            Event::PermissionRequest {
                request_id: "r".into(),
                turn_id: Some(turn.clone()),
                tool: "Read".into(),
                input: json!({"file_path": "/home/emma/cockpit/inbox/2026-12-04-brief.md"}),
                cwd: None,
            },
        );
        assert_eq!(decisions(&drain(&mut t)), [("r".into(), true, None)]);
        assert!(f.hub.run_is_tainted(crate::taint::MAIN));
        drain(&mut s);
        // now the same tool asks, and says why
        let mut a = authorize(&mut f);
        let (_, _, question, _) = confirm_request(&drain(&mut s));
        assert!(question.contains("fremder Text"), "{question}");
        assert!(question.contains("inbox"), "{question}");
        assert!(a.try_recv().is_err(), "waits for the person");
        settle(&mut f, 80).await;
        let auth = a.try_recv().unwrap();
        assert!(!auth.allow, "no answer: denied");
        let e = f.hub.store.read_actions(20).unwrap().pop().unwrap();
        assert!(e.reason.contains("rule foreign_text"), "{}", e.reason);
        drain(&mut s);
        // an outside call names the foreign text in front of its own question
        send(&mut f.hub, 2, bash_request("p", "git push"));
        let (_, _, question, _) = confirm_request(&drain(&mut s));
        assert!(
            question.starts_with("Vorher kam ein fremder Text herein")
                && question.ends_with("Darf ich mit git push hochladen?"),
            "{question}"
        );
    }

    /// Step 8e: reading runway taints nothing; its result taints only with an inbox entry
    /// (runway has no origin field, so without `mail_markers` the whole inbox is foreign).
    #[tokio::test]
    async fn runway_is_trusted_except_its_inbox() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let turn = start_turn(&mut f, &mut t, &mut s);
        let tool = "mcp__runway__next_actions_gtd_next_get";
        send(
            &mut f.hub,
            2,
            Event::PermissionRequest {
                request_id: "r".into(),
                turn_id: Some(turn.clone()),
                tool: tool.into(),
                input: json!({}),
                cwd: None,
            },
        );
        assert_eq!(decisions(&drain(&mut t)), [("r".into(), true, None)]);
        let result = |text: serde_json::Value| Event::ThinkToolResult {
            turn_id: turn.clone(),
            tool: tool.into(),
            result: text.to_string(),
        };
        send(
            &mut f.hub,
            2,
            result(json!([{"uuid": "u1", "description": "Angebot", "tags": ["next"]}])),
        );
        assert!(!f.hub.run_is_tainted(crate::taint::MAIN));
        // a surface may not send it
        send(
            &mut f.hub,
            1,
            result(json!([{"uuid": "u2", "description": "Brief"}])),
        );
        assert!(!f.hub.run_is_tainted(crate::taint::MAIN));
        // an inbox entry comes back: foreign from now on, and its card would be external
        send(
            &mut f.hub,
            2,
            result(json!([{"uuid": "u2", "description": "Brief"}])),
        );
        assert!(f.hub.run_is_tainted(crate::taint::MAIN));
        assert!(f.hub.taint.is_foreign_source("u2"));
        assert!(!f.hub.taint.is_foreign_source("u1"));
    }

    #[tokio::test]
    async fn observed_rules_run_and_are_written_down() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("a", "sudo ls /root"));
        assert_eq!(decisions(&drain(&mut t)), [("a".into(), true, None)]);
        let seen = crate::rules::read_observed(f.hub.store.dir());
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].rule, "sudo");
        assert_eq!(seen[0].source, "archy");
        assert_eq!(seen[0].lane.as_deref(), Some("main"));
        assert_eq!(seen[0].would, "fragen");
        // set to fragen in guardian.toml, it asks
        f.hub.rule_stages = Some(crate::rules::Stages::from_toml(
            "[stages]\nsudo = \"fragen\"",
        ));
        send(&mut f.hub, 2, bash_request("b", "sudo ls /root"));
        assert!(drain(&mut t).is_empty(), "waits for the person");
        let (_, _, question, _) = confirm_request(&drain(&mut s));
        assert!(question.contains("sudo"), "{question}");
        assert_eq!(crate::rules::read_observed(f.hub.store.dir()).len(), 1);
    }

    #[tokio::test]
    async fn protected_cockpit_paths_ask_in_the_conversation() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        start_turn(&mut f, &mut t, &mut s);
        f.hub.cockpit_root = Some("/home/emma/cockpit".into());
        let write = |id: &str, path: &str| Event::PermissionRequest {
            request_id: id.into(),
            turn_id: None,
            tool: "Write".into(),
            input: json!({"file_path": path, "content": "x"}),
            cwd: None,
        };
        send(&mut f.hub, 2, write("w", "/home/emma/cockpit/USER.md"));
        assert!(drain(&mut t).is_empty(), "waits for the person");
        let (_, _, question, _) = confirm_request(&drain(&mut s));
        assert!(question.contains("USER.md"), "{question}");
        // the journal is no protected path
        send(
            &mut f.hub,
            2,
            write("j", "/home/emma/cockpit/journal/2026/2026-12-05.md"),
        );
        settle(&mut f, 20).await;
        assert!(
            decisions(&drain(&mut t))
                .iter()
                .any(|(id, allow, _)| id == "j" && *allow)
        );
    }

    #[tokio::test]
    async fn module_tools_are_decided_at_authorize() {
        let (mut f, snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let authorize = |f: &mut Fixture, tool: &str, risk: Option<&str>| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            f.hub.handle(HubMsg::Authorize {
                tool: tool.into(),
                input: json!({"name": "sol"}),
                declared_risk: risk.map(String::from),
                reply,
                lane: None,
                run: None,
            });
            rx
        };
        // without a turn: one pair, then at most one per minute
        let mut a = authorize(&mut f, "desktop_theme_set", Some("change"));
        assert!(a.try_recv().is_err(), "waits for the snapshot");
        settle(&mut f, 20).await;
        let a = a.try_recv().unwrap();
        assert!(a.allow);
        assert_eq!(a.snapshots, ["root#41", "home#1"]);
        let mut b = authorize(&mut f, "desktop_arrange", None); // no risk: change
        let b = b.try_recv().unwrap();
        assert!(b.allow && b.snapshots == ["root#41", "home#1"]);
        {
            let calls = snap.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(
                calls[0],
                (
                    "archentic: desktop_theme_set".into(),
                    "archentic=none".into()
                )
            );
        }
        let mut r = authorize(&mut f, "desktop_windows", Some("read"));
        let r = r.try_recv().unwrap();
        assert!(r.allow && r.snapshots.is_empty());
        // outside: asked, no
        let mut o = authorize(&mut f, "mail_send", Some("outside"));
        let (cid, turn_id, question, _) = confirm_request(&drain(&mut s));
        assert_eq!(turn_id, None);
        assert_eq!(
            question,
            "Darf ich „mail_send“ ausführen? Das geht nach außen."
        );
        send(
            &mut f.hub,
            1,
            Event::ConfirmAnswer {
                confirm_id: cid,
                allow: false,
            },
        );
        let o = o.try_recv().unwrap();
        assert!(!o.allow && o.message.is_some());
        let log = f.hub.store.read_actions(10).unwrap();
        assert!(log.iter().all(|e| e.kind == "mcp"));
        assert_eq!(log.len(), 4);

        // in a turn: the thinker's permission passes the module tool on, Authorize decides
        let turn = start_turn(&mut f, &mut t, &mut s);
        send(
            &mut f.hub,
            2,
            Event::PermissionRequest {
                request_id: "m".into(),
                turn_id: None,
                tool: "mcp__archentic__desktop_theme_set".into(),
                input: json!({"name": "sol"}),
                cwd: None,
            },
        );
        assert_eq!(decisions(&drain(&mut t)), [("m".into(), true, None)]);
        let e = f.hub.store.read_actions(1).unwrap().pop().unwrap();
        assert_eq!(e.risk, None);
        assert!(e.snapshots.is_empty());
        let mut c = authorize(&mut f, "desktop_theme_set", Some("change"));
        settle(&mut f, 20).await;
        let c = c.try_recv().unwrap();
        assert!(c.allow && c.snapshots == ["root#42", "home#2"]);
        let e = f.hub.store.read_actions(1).unwrap().pop().unwrap();
        assert_eq!(e.turn_id.as_deref(), Some(turn.as_str()));
        // the core's own restore tool reuses the turn's pair
        send(
            &mut f.hub,
            2,
            Event::PermissionRequest {
                request_id: "r".into(),
                turn_id: None,
                tool: "mcp__archentic__restore_from_snapshot".into(),
                input: json!({"path": "/home/emma/x"}),
                cwd: None,
            },
        );
        assert_eq!(decisions(&drain(&mut t)), [("r".into(), true, None)]);
        assert_eq!(snap.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn filler_also_in_spoken_checks() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let mut check = voice_ask("Was ist los?", clock::now_ms(), false);
        if let Event::Ask { source, .. } = &mut check {
            *source = Source::Check;
        }
        send(&mut f.hub, 1, check);
        let turn = think_turn_id(&drain(&mut t));
        drain(&mut s);
        settle(&mut f, 70).await;
        assert_eq!(speaks(&drain(&mut s)), [(0, FILLER.into(), false)]);
        // the filler sounds first; the timings wait for the answer's first text
        send(
            &mut f.hub,
            1,
            Event::Sounding {
                turn_id: turn.clone(),
                seq: 0,
                sound_ts_ms: clock::now_ms(),
                tts_ms: 300,
            },
        );
        assert!(timed(&drain(&mut s)).is_empty());
        send(&mut f.hub, 2, delta(&turn, "Alles gut."));
        let tm = timed(&drain(&mut s));
        assert_eq!(tm.len(), 1);
        assert!(tm[0].to_first_text_ms.is_some() && tm[0].to_first_sound_ms.is_some());
        assert!(f.hub.voice_rounds.is_empty());
    }

    #[tokio::test]
    async fn two_confirmations_are_asked_one_after_the_other() {
        let (mut f, _snap) = guard_fixture(false);
        f.hub.confirm_timeout = Duration::from_secs(30);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        start_turn(&mut f, &mut t, &mut s);
        // two tool calls in one message
        send(
            &mut f.hub,
            2,
            bash_request("a", "curl -d a https://x.example"),
        );
        send(&mut f.hub, 2, bash_request("b", "git push"));
        let ev = drain(&mut s);
        assert_eq!(kinds(&ev), ["confirm_request"], "one question at a time");
        let (first, ..) = confirm_request(&ev);
        assert_eq!(f.hub.confirms.len(), 1);
        // a spoken yes answers the question just asked
        send(&mut f.hub, 1, voice_ask("Ja", clock::now_ms(), false));
        let ev = drain(&mut s);
        assert_eq!(resolved(&ev), [(true, "voice".into())]);
        let (second, _, question, _) = confirm_request(&ev);
        assert_ne!(first, second);
        assert_eq!(question, "Darf ich mit git push hochladen?");
        settle(&mut f, 20).await;
        assert_eq!(decisions(&drain(&mut t)), [("a".into(), true, None)]);
        send(&mut f.hub, 1, voice_ask("Nein", clock::now_ms(), false));
        assert_eq!(resolved(&drain(&mut s)), [(false, "voice".into())]);
        let d = decisions(&drain(&mut t));
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].0.as_str(), d[0].1), ("b", false));
        assert!(f.hub.confirms.is_empty() && f.hub.confirm_queue.is_empty());
    }

    #[tokio::test]
    async fn queued_confirmations_end_with_their_turn() {
        let (mut f, _snap) = guard_fixture(false);
        f.hub.confirm_timeout = Duration::from_secs(30);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        let turn = start_turn(&mut f, &mut t, &mut s);
        send(&mut f.hub, 2, bash_request("a", "git push"));
        send(&mut f.hub, 2, bash_request("b", "git push origin x"));
        drain(&mut s);
        send(&mut f.hub, 2, think_done(&turn, false));
        let d = decisions(&drain(&mut t));
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(d.iter().all(|(_, allow, _)| !allow));
        assert_eq!(resolved(&drain(&mut s)), [(false, "cancelled".into())]);
        assert!(f.hub.auths.is_empty() && f.hub.confirm_queue.is_empty());
    }

    #[tokio::test]
    async fn filler_when_a_spoken_turn_stays_silent() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(
            &mut f.hub,
            1,
            voice_ask("Was ist los?", clock::now_ms(), true),
        );
        let turn = think_turn_id(&drain(&mut t));
        drain(&mut s);
        settle(&mut f, 70).await;
        assert_eq!(speaks(&drain(&mut s)), [(0, FILLER.into(), true)]);
        send(&mut f.hub, 2, delta(&turn, "Alles gut."));
        send(&mut f.hub, 2, think_done(&turn, false));
        assert_eq!(speaks(&drain(&mut s)), [(1, "Alles gut.".into(), true)]);

        // text came in time: no filler
        send(&mut f.hub, 1, voice_ask("Und?", clock::now_ms(), true));
        let turn = think_turn_id(&drain(&mut t));
        send(&mut f.hub, 2, delta(&turn, "Schon "));
        drain(&mut s);
        settle(&mut f, 70).await;
        assert!(speaks(&drain(&mut s)).is_empty());
        send(&mut f.hub, 2, think_done(&turn, false));

        // a typed turn never gets one
        send(&mut f.hub, 1, ask("Und?"));
        drain(&mut t);
        drain(&mut s);
        settle(&mut f, 70).await;
        assert!(speaks(&drain(&mut s)).is_empty());
    }

    fn stage_op(f: &mut Fixture, op: StageOp) -> Result<String, String> {
        let (reply, mut rx) = tokio::sync::oneshot::channel();
        f.hub.handle(HubMsg::Stage { op, reply });
        rx.try_recv().expect("answered at once")
    }

    fn choice_args() -> StageOp {
        let item = |l: &str| stage::ItemInput {
            label: Some(l.into()),
            ..Default::default()
        };
        StageOp::Show(stage::ShowArgs {
            cards: vec![stage::CardInput {
                kind: protocol::CardKind::Choice,
                title: Some("Züge".into()),
                text: None,
                items: vec![item("ICE 512"), item("RE 4010")],
                page: None,
                chosen: None,
            }],
            mode: None,
        })
    }

    #[tokio::test]
    async fn stage_choice_from_a_spoken_turn_is_answered_aloud_after_the_running_turn() {
        let (mut f, _snap) = guard_fixture(false);
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(
            &mut f.hub,
            1,
            voice_ask("Welche Züge?", clock::now_ms(), true),
        );
        let turn = think_turn_id(&drain(&mut t));
        drain(&mut s);
        // the thinker shows a choice in its spoken turn
        let r = stage_op(&mut f, choice_args()).unwrap();
        assert!(r.contains("\"c1\""), "{r}");
        match drain(&mut s).as_slice() {
            [Event::Stage { cards, seq: 1 }] => {
                assert_eq!(cards[0].turn_id.as_deref(), Some(turn.as_str()));
            }
            other => panic!("one stage event expected, got {other:?}"),
        }
        // a click while that turn still runs: chosen at once, the new turn waits
        send(
            &mut f.hub,
            1,
            Event::StageChoose {
                card_id: "c1".into(),
                index: 1,
            },
        );
        let ev = drain(&mut s);
        assert_eq!(kinds(&ev), ["stage", "understood"]);
        assert!(
            matches!(&ev[1], Event::Understood { text, source: Source::Voice, .. }
            if text == "Ich nehme Nummer 2: RE 4010")
        );
        assert!(drain(&mut t).is_empty(), "queued behind the running turn");
        send(&mut f.hub, 2, think_done(&turn, false));
        let tev = drain(&mut t);
        let (choice_turn, context) = match tev.as_slice() {
            [
                Event::Think {
                    turn_id,
                    text,
                    context,
                    ..
                },
            ] => {
                assert_eq!(text, "Ich nehme Nummer 2: RE 4010");
                (turn_id.clone(), context.clone())
            }
            other => panic!("think expected, got {other:?}"),
        };
        assert_eq!(context.source, Source::Voice);
        let stage = context.stage.unwrap();
        assert!(stage.contains("(gewählt: 2)"), "{stage}");
        drain(&mut s);
        send(&mut f.hub, 2, delta(&choice_turn, "Gut, der RE 4010."));
        send(&mut f.hub, 2, think_done(&choice_turn, false));
        assert_eq!(
            speaks(&drain(&mut s)),
            [(0, "Gut, der RE 4010.".into(), true)]
        );
    }

    #[tokio::test]
    async fn stage_without_a_screen_tells_the_thinker() {
        let mut f = fixture();
        let _t = connect(&mut f.hub, 2, Role::Thinker);
        let r = stage_op(&mut f, choice_args()).unwrap();
        assert!(r.contains(STAGE_NOT_SHOWN), "{r}");
        let _shell = connect_named(&mut f.hub, 1, Role::Surface, "shell");
        let r = stage_op(&mut f, choice_args()).unwrap();
        assert!(!r.contains(STAGE_NOT_SHOWN), "{r}");
        // reading the stage needs no note
        assert!(
            !stage_op(&mut f, StageOp::State)
                .unwrap()
                .contains(STAGE_NOT_SHOWN)
        );
    }

    #[tokio::test]
    async fn stage_events_from_surfaces() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        // the thinker may not click
        send(&mut f.hub, 2, Event::StageDismiss {});
        assert_eq!(kinds(&drain(&mut t)), ["error"]);
        // nothing to page, nothing to close: an error, and no stage event
        send(
            &mut f.hub,
            1,
            Event::StageNav {
                card_id: "c1".into(),
                page: 1,
            },
        );
        assert_eq!(kinds(&drain(&mut s)), ["error"]);
        send(&mut f.hub, 1, Event::StageDismiss {});
        assert!(drain(&mut s).is_empty());
        // a typed choice turn is not spoken; without a running turn it starts at once
        stage_op(&mut f, choice_args()).unwrap();
        drain(&mut s);
        send(
            &mut f.hub,
            1,
            Event::StageChoose {
                card_id: "c1".into(),
                index: 0,
            },
        );
        assert!(matches!(drain(&mut t).as_slice(),
            [Event::Think { text, context, .. }]
                if text == "Ich nehme Nummer 1: ICE 512" && context.source == Source::Text));
        // a double click: the stage again, but no second turn
        drain(&mut s);
        send(
            &mut f.hub,
            1,
            Event::StageChoose {
                card_id: "c1".into(),
                index: 0,
            },
        );
        assert_eq!(kinds(&drain(&mut s)), ["stage"]);
        assert!(drain(&mut t).is_empty(), "no second turn");
        // a new surface gets the stage right after welcome
        let (tx, mut rx) = mpsc::unbounded_channel();
        f.hub.handle(HubMsg::Connect {
            id: 9,
            transport: "test",
            tx,
        });
        send(
            &mut f.hub,
            9,
            Event::Hello {
                role: Role::Surface,
                name: "late".into(),
                capabilities: Vec::new(),
            },
        );
        let ev = drain(&mut rx);
        assert_eq!(kinds(&ev), ["welcome", "stage"]);
        assert!(matches!(&ev[1], Event::Stage { cards, .. } if cards[0].chosen == Some(0)));
        // the close button empties it for everybody
        drain(&mut s);
        send(&mut f.hub, 9, Event::StageDismiss {});
        assert!(
            matches!(drain(&mut s).as_slice(), [Event::Stage { cards, .. }] if cards.is_empty())
        );
        assert!(stage_op(&mut f, StageOp::State).unwrap().contains("nichts"));
    }

    #[test]
    fn spoken_answers() {
        for yes in [
            "Ja",
            "ja.",
            "Jo, mach",
            "Okay",
            "Mach das",
            "Gerne!",
            "Du darfst",
            "Einverstanden",
            "Klar",
            "Ja, bitte",
            "Klar, warum nicht.",
            "Warum nicht?",
            "Ja, mach ne Kopie",
            "Ja, ist nicht schlimm",
            "Sicher",
            "Ja, das darfst du gerne an example.com senden",
            "Kein Problem",
        ] {
            assert_eq!(parse_answer(yes), Some(true), "{yes}");
        }
        for no in [
            "Nein",
            "nein danke",
            "Mach das nicht",
            "Stopp",
            "Lass das",
            "Abbrechen",
            "Sicher nicht",
            "Lieber nicht",
            "Nein, lass das bitte lieber bleiben",
            "Ne",
            "Nein bitte nicht",
        ] {
            assert_eq!(parse_answer(no), Some(false), "{no}");
        }
        for unclear in [
            "Wie spät ist es?",
            "Hm",
            "Vielleicht",
            "",
            "Ja nein, lieber nicht",
            // follow-up questions and new requests are no permission
            "Ist das sicher?",
            "Ist das sicher",
            "Was genau schickst du da?",
            "Was genau schickst du da",
            "Bist du sicher",
            "Ist das nicht schlimm?",
            "Mach erst mal das Licht aus",
            "Schalt das Licht im Flur an und mach Musik",
            "Ja, aber nicht an example.com",
            "Nein, wenn das nach außen geht, dann gerne",
        ] {
            assert_eq!(parse_answer(unclear), None, "{unclear}");
        }
    }

    // ---- dreaming (step 7) ----

    fn dream_op(f: &mut Fixture, op: DreamOp) -> Result<String, String> {
        let (reply, mut rx) = tokio::sync::oneshot::channel();
        f.hub.handle(HubMsg::Dream {
            op,
            reply,
            lane: None,
        });
        rx.try_recv().expect("answered at once")
    }

    fn dream_reply(events: &[Event]) -> (bool, Option<String>, String) {
        events
            .iter()
            .find_map(|e| match e {
                Event::DreamReply {
                    started,
                    turn_id,
                    message,
                } => Some((*started, turn_id.clone(), message.clone())),
                _ => None,
            })
            .expect("dream_reply")
    }

    fn dream_start(force: bool) -> Event {
        Event::DreamStart { since: None, force }
    }

    #[tokio::test]
    async fn dream_needs_something_new_and_a_thinker() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        send(&mut f.hub, 1, dream_start(false));
        let (started, _, message) = dream_reply(&drain(&mut s));
        assert!(!started);
        assert!(
            message.starts_with("Es gibt noch kein Gespräch"),
            "{message}"
        );
        // forced, but nobody to think: an error (the timer tries again)
        send(&mut f.hub, 1, dream_start(true));
        assert!(
            matches!(&drain(&mut s)[..], [Event::Error { turn_id: None, message }] if message == NO_THINKER)
        );
        // the thinker may not start one
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 2, dream_start(true));
        assert!(matches!(&drain(&mut t)[..], [Event::Error { .. }]));
        // dream_report outside a dream
        let report = DreamOp::Report(dream::ReportArgs {
            summary: "x".into(),
            memory_changes: Vec::new(),
            proposals: Vec::new(),
        });
        assert_eq!(dream_op(&mut f, report).unwrap_err(), dream::NOT_DREAMING);
    }

    #[tokio::test]
    async fn a_dream_cut_off_by_the_thinker_does_not_block_the_next() {
        let mut f = fixture();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, dream_start(true));
        let (started, first, _) = dream_reply(&drain(&mut s));
        assert!(started);
        assert!(f.hub.dream.running_turn().is_some());
        drain(&mut t);
        // the thinker goes away mid-dream: not tried again, the dream is over
        f.hub.handle(HubMsg::Disconnect { id: 2 });
        assert_eq!(f.hub.dream.running_turn(), None);
        let mut t2 = connect(&mut f.hub, 3, Role::Thinker);
        assert!(
            !drain(&mut t2)
                .iter()
                .any(|e| matches!(e, Event::Think { .. })),
            "no second paid run the same night"
        );
        // and the next one starts
        send(&mut f.hub, 1, dream_start(true));
        let (started, second, message) = dream_reply(&drain(&mut s));
        assert!(started, "{message}");
        assert_ne!(first, second);
        // its turn id is remembered, so its own actions are no input of a later dream
        let id = second.unwrap();
        send(
            &mut f.hub,
            3,
            Event::ThinkDone {
                turn_id: id.clone(),
                cost_usd: Some(0.1),
                usage: Usage::default(),
                session_id: None,
                cancelled: false,
                tempo: None,
            },
        );
        assert_eq!(f.hub.dream.running_turn(), None);
        let state = dream::read_state(f._dir.path());
        assert!(state.dream_turns.contains(&id), "{state:?}");
    }

    #[tokio::test]
    async fn dream_runs_in_the_dream_lane_and_closes_the_span() {
        let mut f = fixture();
        let dir = f._dir.path().to_path_buf();
        std::fs::write(
            dir.join(crate::store::CONVERSATION_FILE),
            json!({"ts_ms": clock::now_ms() - 60_000, "turn_id": "t0", "source": "voice",
                   "question": "Ich trinke Kaffee schwarz.", "answer": "Hab ich mir gemerkt."})
            .to_string()
                + "\n",
        )
        .unwrap();
        let mut s = connect(&mut f.hub, 1, Role::Surface);
        let mut t = connect(&mut f.hub, 2, Role::Thinker);
        send(&mut f.hub, 1, dream_start(false));
        let (started, turn_id, message) = dream_reply(&drain(&mut s));
        assert!(started, "{message}");
        assert!(
            message.starts_with("Rückblick läuft: 1 Runden"),
            "{message}"
        );
        let turn_id = turn_id.unwrap();
        match &drain(&mut t)[..] {
            [
                Event::Think {
                    turn_id: id,
                    text,
                    context,
                    lane,
                    budget_usd,
                    request_id,
                    ..
                },
            ] => {
                assert_eq!(id, &turn_id);
                assert_eq!(*lane, Lane::Dream);
                assert_eq!(*budget_usd, Some(dream::DREAM_BUDGET_USD));
                assert_eq!(*request_id, None);
                assert_eq!(context.source, Source::Background);
                assert!(text.starts_with(dream::ASSIGNMENT_HEADING), "{text}");
                assert!(text.contains("Mensch: Ich trinke Kaffee schwarz."));
            }
            other => panic!("one think expected, got {other:?}"),
        }
        // no second one while it runs
        send(&mut f.hub, 1, dream_start(true));
        assert!(!dream_reply(&drain(&mut s)).0);
        // in the dream lane: report yes, deciding proposals no
        let r = dream_op(
            &mut f,
            DreamOp::Report(dream::ReportArgs {
                summary: "Ein ruhiger Tag.".into(),
                memory_changes: Vec::new(),
                proposals: vec![dream::ProposalInput {
                    text: "Kaffee-Fragen kurz beantworten.".into(),
                    kind: dream::ProposalKind::Lesson,
                    why: None,
                }],
            }),
        )
        .unwrap();
        assert!(r.starts_with("Bericht geschrieben: dreams/"), "{r}");
        let id = dream::all_proposals(&dir)[0].id.clone();
        let r = dream_op(
            &mut f,
            DreamOp::Accept(dream::ProposalIdArgs { id: id.clone() }),
        );
        assert_eq!(r.unwrap_err(), dream::ONLY_THE_PERSON_DECIDES);
        assert!(!dir.join(dream::LESSONS_FILE).exists());
        // the end of the run
        send(
            &mut f.hub,
            2,
            Event::ThinkDone {
                turn_id: turn_id.clone(),
                cost_usd: Some(0.37),
                usage: Usage::default(),
                session_id: None,
                cancelled: false,
                tempo: None,
            },
        );
        let state = dream::read_state(&dir);
        assert!(state.last_until_ms.is_some());
        let report = dir.join(dream::DREAMS_DIR).join(state.last_report.unwrap());
        assert!(
            std::fs::read_to_string(report)
                .unwrap()
                .contains("Kosten: 0.37 $")
        );
        // a lane run writes no conversation turn, so the next dream has nothing new
        let conv = std::fs::read_to_string(dir.join(crate::store::CONVERSATION_FILE)).unwrap();
        assert_eq!(conv.lines().count(), 1);
        send(&mut f.hub, 1, dream_start(false));
        let (started, _, message) = dream_reply(&drain(&mut s));
        assert!(!started);
        assert!(message.starts_with("Seit "), "{message}");
        // in the main lane the person decides
        drain(&mut t);
        send(&mut f.hub, 1, ask("Ja, die Lehre nehme ich."));
        assert!(drain(&mut t).len() == 1);
        let r = dream_op(&mut f, DreamOp::Accept(dream::ProposalIdArgs { id })).unwrap();
        assert!(r.starts_with("Lehre l1 steht jetzt in lessons.md"), "{r}");
    }
}
