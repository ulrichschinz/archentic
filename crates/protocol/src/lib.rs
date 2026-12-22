//! archentic event protocol, version 0.
//!
//! Every message between the core and its clients (surfaces such as `archyctl`, `shell`, `audio`,
//! `web`, and the thinker service) is one [`Envelope`] serialised as a JSON object:
//!
//! ```json
//! {"v":0,"ts_ms":1796070559000,"type":"ask","text":"Wie spät ist es in New York?"}
//! ```
//!
//! Transports (both carry exactly the same JSON):
//! - WebSocket `ws://127.0.0.1:8890/events`, one JSON object per text frame
//! - Unix socket `$XDG_RUNTIME_DIR/archentic/core.sock`, one JSON object per line (NDJSON)
//!
//! Flow of one turn:
//! 1. a client sends `hello`, the core answers `welcome`
//! 2. a surface sends `ask`; the core broadcasts `understood` (with a new `turn_id`)
//! 3. the core sends `think` to the thinker
//! 4. the thinker streams `think_delta`, may report `think_tool`, and may send
//!    `permission_request` (answered by the core with `permission_decision`)
//! 5. the core broadcasts `say` (text deltas), `working`, `action_logged`
//! 6. the thinker sends `think_done`; the core broadcasts `done` with timings and cost
//!
//! The types here are the single source of truth. `cargo run -p archentic-protocol --bin
//! protocol-gen` writes the JSON Schema to `crates/protocol/schema/events.schema.json` and the
//! TypeScript types to `web/src/protocol/`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Protocol version carried in every envelope (`v`). Bump on incompatible changes.
pub const PROTOCOL_VERSION: u32 = 0;

/// Default TCP address of the core (WebSocket events and MCP endpoint).
pub const DEFAULT_CORE_ADDR: &str = "127.0.0.1:8890";
/// Path of the WebSocket event endpoint on the core.
pub const EVENTS_PATH: &str = "/events";
/// Path of the core's own MCP endpoint (streamable HTTP) for the thinker.
pub const MCP_PATH: &str = "/mcp";
/// Name of the Unix socket inside `$XDG_RUNTIME_DIR/archentic/`.
pub const SOCKET_NAME: &str = "core.sock";
/// Capability of a thinker (`hello`, `capabilities`): it runs the `updated_input` of a
/// `permission_decision` instead of the input it asked about (r6, shielded searches). Without
/// it the core never rewrites a call.
pub const CAPABILITY_UPDATED_INPUT: &str = "updated_input";

/// One message on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct Envelope {
    /// Protocol version, see [`PROTOCOL_VERSION`].
    pub v: u32,
    /// Sender's wall clock in milliseconds since the Unix epoch.
    #[ts(type = "number")]
    pub ts_ms: u64,
    #[serde(flatten)]
    pub event: Event,
}

impl Envelope {
    pub fn new(event: Event) -> Self {
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            v: PROTOCOL_VERSION,
            ts_ms,
            event,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("envelope serialises")
    }

    pub fn from_json(s: &str) -> serde_json::Result<Self> {
        serde_json::from_str(s)
    }
}

/// What kind of client is talking to the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Something a person meets Agent Archy through: archyctl, shell, audio, web.
    Surface,
    /// The language-model service behind the core (e.g. `thinker-claude`). At most one is active.
    Thinker,
}

/// How a request reached the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Text,
    Voice,
    /// An automatic test request (`archyctl check`).
    Check,
    /// No person is waiting: a request worked on in the background, or the nightly dream (step 7).
    Background,
}

/// Which line of work a `think` belongs to (step 7). Each lane has its own Claude session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// The conversation with the person.
    #[default]
    Main,
    /// A request Archy works on by herself (one session per request).
    Background,
    /// The nightly look back over the day (a fresh session every time).
    Dream,
}

/// How soon a notice should reach the person (step 7, principle 7 "Takt").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
#[serde(rename_all = "snake_case")]
pub enum NoticePriority {
    /// As soon as no recording runs (after the current sentence if Archy speaks).
    Urgent,
    /// When it is quiet: no recording, no speech, no turn, 5 s of calm.
    #[default]
    Normal,
    /// Collected and told along with the next notice or at the end of the next turn.
    Low,
}

/// The active persona as the thinker needs it (step 7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct PersonaInfo {
    /// File name of the persona, e.g. `archy`.
    pub id: String,
    /// What she or he is called, e.g. `Agent Archy`.
    pub name: String,
    /// How the name is written for the voice, e.g. `Eydschent Artschi`.
    pub spoken_name: String,
    /// The persona part of the system prompt (tone, address, verbosity) in German.
    pub prompt: String,
}

/// The active persona as the surfaces show it (step 7, in `status`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct ActivePersona {
    /// File name of the persona, e.g. `archy`.
    pub id: String,
    /// What she or he is called, e.g. `Agent Archy`.
    pub name: String,
    /// Colour of the persona's circle in the strip (CSS hex, e.g. `#e8833a`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Folder with the persona's pictures (one per state, named like Archy's). Missing or empty:
    /// Archy's pictures for `archy…`, a circle with the initial for everyone else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figure: Option<String>,
}

/// Context the core hands to the thinker with every turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct ThinkContext {
    /// Local date and time at the core, RFC 3339 with offset, e.g. `2026-12-01T19:40:00+01:00`.
    pub now: String,
    /// IANA time zone of the machine, e.g. `Europe/Berlin`.
    pub timezone: String,
    /// How the person asked (typed, spoken, test).
    pub source: Source,
    /// What is on the stage right now, in short German words (step 6), e.g. `Auf dem Bildschirm:
    /// Auswahl „Züge nach München“ (c1): 1. ICE 512 … 2. … (gewählt: 2)`. Missing when the stage
    /// is empty. Lets the thinker understand „den zweiten“ or „das da“.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// What Archy knows about the person and her confirmed lessons (step 7), as Markdown, at most
    /// 8000 characters. Always sent; the thinker puts it into a turn only when `memory_rev`
    /// changed since the last turn of that session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    #[serde(default)]
    #[ts(type = "number")]
    pub memory_rev: u64,
    /// The active persona (step 7); same rule as `memory`, with `persona_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<PersonaInfo>,
    #[serde(default)]
    #[ts(type = "number")]
    pub persona_rev: u64,
    /// Only with `think.fresh_session` (step 7b): what the new main session needs to go on, in
    /// German: the newest handover note of the old session and the last exchanges word for
    /// word. The thinker puts it into the first turn of the new session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<String>,
    /// Step 8: the person's profile and rules for the way agents work (`USER.md` of the
    /// cockpit, front matter left out, at most 8000 characters). Only in the conversation (lane
    /// `main`, it is `pii`); same rule as `memory`, with `user_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default)]
    #[ts(type = "number")]
    pub user_rev: u64,
    /// The person's shared skills this run may use (from the sources of `core.toml`): where they
    /// come from, their addresses and descriptions, in German. Lanes `main` and `background`;
    /// missing when there are none. The thinker puts it into a turn only when the text changed
    /// since the last turn of that session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<String>,
}

/// What a stage card shows (step 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    /// `text` (Markdown, short, large type), optional `title`.
    Text,
    /// One picture: `items[0].path`, optional `items[0].label`.
    Image,
    /// Several pictures to page through: `items[]` (`path`, `label?`), current one is `page`.
    Gallery,
    /// A document that changes before the person's eyes: `items[0].path` (an HTML file).
    Document,
    /// 2 to 6 numbered choices: `items[]` (`label`, `detail?`, `path?` for a picture), `chosen`.
    Choice,
    /// Step 8: one card of the Mappe (a proposal file in `proposals/`), shown as a stack:
    /// `title` is the question, `text` the context, the rest in `proposal`. Put on the stage only
    /// by the core (`mappe_open`), answered with `mappe_answer` (Nein / Anders / Ja).
    Proposal,
}

/// Step 8: what a `proposal` card shows besides its question (`title`) and context (`text`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct ProposalView {
    /// The card file's name without `.md` (`2026-12-05-stundensatz-2027`): what `mappe_answer`
    /// names.
    pub proposal_id: String,
    /// Position in the stack, 1-based („Karte 2 von 7“).
    pub index: u32,
    /// Open cards in the stack.
    pub total: u32,
    /// Who laid it down (`archy`, `claude-code`, …).
    pub agent: String,
    /// `klaeren`, `entscheidung`, `durchsehen`, `eingang`, `regel`, `faehigkeit`, `freigabe`,
    /// `sicherheit`.
    pub kind: String,
    /// `internal`, or `external` when it came from a foreign text (only filing and runway).
    pub origin: String,
    /// The line „Bei Ja: …“ (without the words „Bei Ja:“).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_yes: Option<String>,
    /// What would be done, as plain text (Markdown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// `yes`, `window` or `no`: can it be taken back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversible: Option<String>,
    /// Until when it stands (`YYYY-MM-DD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// Where it comes from (a path in the cockpit or a runway id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// `data_class` of the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_class: Option<String>,
    /// How often it was reworked after „Anders“ (0 for the first version).
    #[serde(default)]
    pub round: u32,
}

/// Step 8: an answer to a card of the Mappe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProposalAnswer {
    /// Ja: the core carries out exactly the card's payload.
    Yes,
    /// Nein, optionally with a reason.
    No,
    /// Anders: the person says what should be different; Archy reworks the card.
    Revise,
}

/// Step 8: `archyctl mappe …` and the morning timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
#[serde(rename_all = "snake_case")]
pub enum MappeAction {
    /// Put the stack of open cards on the stage.
    #[default]
    Open,
    /// Take the stack off the stage.
    Close,
    /// Start the morning run (background lane, „Karten vorlegen“).
    Morning,
}

/// One thing in a card: a picture, a document or a choice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct CardItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Absolute path of a file on this machine (picture or document).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Set by the core: where the surfaces fetch the file (`/stage/file/<token>`, relative to the
    /// core's HTTP address). Pictures take `?w=<px>` for a smaller JPEG.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// One card on the stage (the things shown large in the middle of the screen).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct Card {
    /// Assigned by the core (`stage_show`).
    pub card_id: String,
    pub kind: CardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub items: Vec<CardItem>,
    /// Gallery: index of the picture shown large (0-based).
    #[serde(default)]
    pub page: u32,
    /// Choice: index of the chosen item (0-based), once chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<u32>,
    /// Counts up whenever the card's content changes (e.g. its document file was written again).
    #[serde(default)]
    pub version: u32,
    /// The turn that put the card on the stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Step 8: only for kind `proposal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ProposalView>,
}

/// Timings of one turn in milliseconds, measured by the core from receiving `ask`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct Timings {
    /// `ask` received → `think` sent to the thinker.
    #[ts(type = "number | null")]
    pub to_thinker_ms: Option<u64>,
    /// `ask` received → first text delta from the thinker.
    #[ts(type = "number | null")]
    pub first_text_ms: Option<u64>,
    /// `ask` received → `think_done`.
    #[ts(type = "number")]
    pub total_ms: u64,
}

/// Push-to-talk key action (`archyctl talk start|stop`, bound to the talk key in Hyprland).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum TalkAction {
    /// Key pressed: stop speaking, cancel a running voice turn, start recording.
    Start,
    /// Key released: stop recording, transcribe, ask.
    Stop,
}

/// What the `audio` service is doing (shown by the shell).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum AudioPhase {
    Idle,
    Listening,
    Transcribing,
    Speaking,
}

/// Extra data of a spoken request, set by `audio` on `ask`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct VoiceInfo {
    /// Wall clock (ms since epoch) when the talk key was released, or when an injected file
    /// (`listen_file`) started to be processed.
    #[ts(type = "number")]
    pub released_ts_ms: u64,
    /// Length of the recording in ms.
    #[ts(type = "number")]
    pub audio_ms: u64,
    /// Time the STT service took in ms.
    #[ts(type = "number")]
    pub stt_ms: u64,
    /// Play the answer aloud. False for automatic tests that only measure (TTS still runs).
    #[serde(default = "default_true")]
    pub play: bool,
}

fn default_true() -> bool {
    true
}

/// Timings of a spoken turn in ms, all measured from releasing the talk key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct VoiceTimings {
    /// Duration of the STT request alone (as reported by `audio`).
    #[ts(type = "number")]
    pub stt_ms: u64,
    /// Release → the core received the recognised text (`ask`).
    #[ts(type = "number")]
    pub to_text_ms: u64,
    /// Release → first text delta of the answer from the thinker.
    #[ts(type = "number | null")]
    pub to_first_text_ms: Option<u64>,
    /// Release → first sound of the answer handed to the speaker (or, with `play: false`, the
    /// first TTS audio chunk received).
    #[ts(type = "number | null")]
    pub to_first_sound_ms: Option<u64>,
    /// TTS latency of the first sentence: `speak` received → first audio chunk.
    #[ts(type = "number | null")]
    pub tts_first_chunk_ms: Option<u64>,
}

/// Token usage reported by the thinker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct Usage {
    #[ts(type = "number | null")]
    pub input_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub output_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub cache_read_tokens: Option<u64>,
    /// Input tokens written to the cache in this turn (step 7b). Missing from older thinkers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub cache_write_tokens: Option<u64>,
    /// Size of the session's context at the last model call of the turn (input including
    /// cache), if the thinker knows it (step 7b). The other fields are sums over all model
    /// calls of the turn, so with tool use they count the context several times; the core
    /// prefers this one for the size of the main session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub context_tokens: Option<u64>,
}

/// One tool the thinker used before the first text of its answer (Tempo, part A).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct ToolTiming {
    /// Tool name as the thinker sees it, e.g. `Bash`, `mcp__archentic__now`.
    pub tool: String,
    /// Tool call complete → its result came back (includes the guardian's decision). Missing if
    /// no result came before the turn ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub ms: Option<u64>,
}

/// How a turn went inside the thinker (Tempo, part A): what came before the first word. Sent with
/// `think_done`; the core writes it to `timings.jsonl` (`archyctl tempo`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct TurnTempo {
    /// Model calls up to and including the one that wrote the first text (1 = answered at
    /// once). Without any text: all model calls of the turn.
    pub model_calls_before_text: u32,
    /// Model calls of the whole turn (sub-agents not counted).
    #[serde(default)]
    pub model_calls: u32,
    /// Tools called before the first text, in order.
    #[serde(default)]
    pub tools_before_text: Vec<ToolTiming>,
    /// Tools called in the whole turn (sub-agents not counted).
    #[serde(default)]
    pub tools: u32,
    /// `think` received → first text sent to the core (thinker's clock).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub first_text_ms: Option<u64>,
    /// `think` received → the turn ended (thinker's clock).
    #[ts(type = "number")]
    pub total_ms: u64,
    /// Context of the last model call: input + cache_creation + cache_read tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub context_tokens: Option<u64>,
    /// Context of the first model call of the turn (for a session's first turn: what a fresh
    /// session costs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub first_call_tokens: Option<u64>,
}

/// What `archyctl session` asks of the core (step 7b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionAction {
    /// Only show the state.
    #[default]
    Show,
    /// Begin a fresh main session now (after the handover note is written).
    Fresh,
    /// Keep the conversation for `days` more days (0 = no longer put off).
    Keep,
}

/// The main session as the core sees it (step 7b, `archyctl session`). Times are RFC 3339 in
/// local time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct SessionInfo {
    /// Size of the main session in tokens (input including cache) after its last turn.
    #[ts(type = "number")]
    pub tokens: u64,
    /// `session_fresh_tokens` from `core.toml`: from this size on the session is due.
    #[ts(type = "number")]
    pub threshold: u64,
    /// The session is due for a fresh start.
    pub due: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_since: Option<String>,
    /// The person asked to keep the conversation until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_until: Option<String>,
    /// A fresh start was asked for and waits for a calm moment.
    #[serde(default)]
    pub wanted: bool,
    /// The old session is writing its handover note right now.
    #[serde(default)]
    pub handover_running: bool,
    /// The note is written: the next turn of the person starts the fresh session.
    #[serde(default)]
    pub pending_fresh: bool,
    /// The last attempt gave no note; the core tries again after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<String>,
    /// Path of the newest handover note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_handover: Option<String>,
    /// When the main session last started fresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_switch: Option<String>,
}

/// One line of the action log (`~/.local/share/archentic/action-log.jsonl`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ActionEntry {
    /// Wall clock in milliseconds since the Unix epoch.
    #[ts(type = "number")]
    pub ts_ms: u64,
    pub turn_id: Option<String>,
    /// `permission` (a `can_use_tool` request), `mcp` (a call to the core's own MCP tools),
    /// `tool` (a tool use reported by the thinker).
    pub kind: String,
    /// Tool name as the thinker sees it, e.g. `Bash`, `mcp__archentic__now`.
    pub tool: String,
    /// The tool input as given (may be shortened for very large inputs).
    #[ts(type = "unknown")]
    pub input: serde_json::Value,
    /// r6: the input that ran instead (a search run shielded), if the guardian rewrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "unknown")]
    pub input_rewritten: Option<serde_json::Value>,
    /// `allow`, `deny` or `info`.
    pub decision: String,
    /// Why the guardian decided this way.
    pub reason: String,
    /// Risk class the guardian assigned (`read`, `change`, `final`, `outside`, `never`), see
    /// `docs/MODULES.md`. Missing in entries written before step 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    /// Snapshots taken before this action, e.g. `["root#41", "home#7"]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<String>,
}

/// A `confirm_request` that has not been resolved yet (listed in `status`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct OpenConfirm {
    pub confirm_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub question: String,
}

/// The `kind` of a `notice` that tells the person about a limit Archy ran into (step 7b).
pub const NOTICE_KIND_LIMIT: &str = "limit";

/// The person's cockpit in `status` (step 8e).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct CockpitStatus {
    /// The folder.
    pub dir: String,
    /// The folder is there (with its `AGENTS.md`).
    pub reachable: bool,
    /// The last write in it as far as cheaply known (today's or yesterday's journal, `STATUS.md`,
    /// the folder itself), local time RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_write: Option<String>,
    /// Which file that was (relative).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_write_file: Option<String>,
}

/// runway in `status` (step 8e). Only the host of its URL, never the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct RunwayStatus {
    pub host: String,
    /// The last call worked.
    pub connected: bool,
    /// The last call that worked, local time RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok: Option<String>,
    /// Why the last call failed, if it was after the last one that worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A run in the `background` or `dream` lane (listed in `status`, step 7b).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
pub struct LaneRunInfo {
    pub turn_id: String,
    pub lane: Lane,
    /// The request a `background` run works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// False: it waits for a free place (`background_parallel`) or for the thinker.
    pub running: bool,
    /// Since when it works (or waits), RFC 3339 with the machine's offset.
    pub since: String,
    /// What the request cost so far in USD, as far as known (earlier runs; the running one is
    /// added when it ends).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// All events. Serialised with an internal tag `type` in snake_case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    // ---- any client → core ----
    /// First message of every client.
    Hello {
        role: Role,
        /// Short name, e.g. `archyctl`, `thinker-claude`, `shell`.
        name: String,
        /// What the client can do beyond the basics, e.g. [`CAPABILITY_UPDATED_INPUT`] (a
        /// thinker that runs a `permission_decision`'s `updated_input`). Missing = none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
    },
    /// Ask the server for a `status` reply.
    StatusRequest {},

    // ---- surface → core ----
    /// The person said or typed something.
    Ask {
        text: String,
        #[serde(default)]
        source: Source,
        /// Opaque reference chosen by the client, echoed in `understood` so the asking client
        /// can recognise its own turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_ref: Option<String>,
        /// Set by `audio` for spoken requests (source `voice`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice: Option<VoiceInfo>,
    },
    /// The talk key was pressed or released. The core answers with `listen` to all surfaces;
    /// on `start` it also cancels a running turn (barge-in).
    Talk { action: TalkAction },
    /// Treat this WAV file like a recording from the microphone (`archyctl check --audio`).
    /// The core passes it on unchanged to all surfaces; `audio` handles it.
    ListenFile {
        /// Absolute path of a WAV file readable by the `audio` service.
        path: String,
        /// Play the answer aloud.
        #[serde(default)]
        play: bool,
        /// Passed through by `audio` into `ask.client_ref` and `audio_state.client_ref`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_ref: Option<String>,
    },
    /// Stop the running turn (barge-in). Without `turn_id`: whatever is running.
    Cancel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },

    // ---- core → clients ----
    /// Answer to `hello`.
    Welcome {
        /// Version of the core program.
        core_version: String,
        /// Id the core assigned to this connection.
        client_id: String,
        /// The one conversation the core holds.
        conversation_id: String,
    },
    /// The core accepted a request and opened a turn.
    Understood {
        turn_id: String,
        text: String,
        source: Source,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_ref: Option<String>,
    },
    /// Something is happening that takes a moment (a tool runs, a search, …). Plain words.
    Working { turn_id: String, what: String },
    /// A piece of the spoken/written answer. Concatenate all `say.text` of a turn.
    Say { turn_id: String, text: String },
    /// The turn is finished.
    Done {
        turn_id: String,
        /// The complete answer text.
        text: String,
        timings: Timings,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        #[serde(default)]
        usage: Usage,
        /// True if the turn was cancelled before it finished.
        #[serde(default)]
        cancelled: bool,
    },
    /// Something went wrong. `turn_id` is set if it belongs to a turn.
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        message: String,
    },
    /// Reply to `status_request`.
    Status {
        core_version: String,
        conversation_id: String,
        thinker_connected: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinker_name: Option<String>,
        /// Names of connected clients.
        clients: Vec<String>,
        #[ts(type = "number")]
        turns: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        running_turn: Option<String>,
        #[ts(type = "number")]
        uptime_s: u64,
        /// Confirmations waiting for an answer (step 5), so `archyctl confirm yes|no` without an
        /// id can answer the only open one. Missing from cores before step 5.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        open_confirms: Vec<OpenConfirm>,
        /// The active persona (step 7). The core also sends `status` to every client when it
        /// changes. Missing from cores before step 7.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persona: Option<ActivePersona>,
        /// Runs in the `background` and `dream` lanes that work or wait right now (step 7b), for
        /// `archyctl requests`. Missing from cores before step 7b and when there are none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lane_runs: Vec<LaneRunInfo>,
        /// The person's cockpit (step 8e), if one is set. Missing from older cores.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cockpit: Option<CockpitStatus>,
        /// runway (step 8e), if it is set. Missing from older cores.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runway: Option<RunwayStatus>,
    },
    /// An entry was written to the action log (broadcast so `archyctl watch` sees it).
    ActionLogged { entry: ActionEntry },
    /// Start (`active: true`) or stop recording. Sent after `talk`.
    Listen { active: bool },
    /// One sentence of the answer of a spoken turn, ready for TTS. `seq` counts from 0 per turn.
    Speak {
        turn_id: String,
        seq: u32,
        text: String,
        /// Play it aloud (copied from `ask.voice.play`).
        play: bool,
    },
    /// Voice timings of a spoken turn, sent once the first sound (or the end of the turn) is
    /// known. Also written to `~/.local/share/archentic/timings.jsonl`.
    Timed {
        turn_id: String,
        timings: VoiceTimings,
    },

    // ---- audio → core (broadcast on to surfaces) ----
    /// State of the `audio` service. `detail` in plain German for the shell, e.g.
    /// "Nichts verstanden".
    AudioState {
        phase: AudioPhase,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// The `client_ref` of the `listen_file` this belongs to, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_ref: Option<String>,
    },
    /// `audio` started to make sentence `seq` of a turn audible.
    Sounding {
        turn_id: String,
        seq: u32,
        /// Wall clock (ms since epoch) when the first audio of this sentence went to the speaker
        /// (or arrived from TTS when `play` is false).
        #[ts(type = "number")]
        sound_ts_ms: u64,
        /// `speak` received → first TTS audio chunk, in ms.
        #[ts(type = "number")]
        tts_ms: u64,
    },

    // ---- confirmation (step 5): core → surfaces, surface → core ----
    /// The guardian needs a yes or no from the person before an action may run (it leaves the
    /// machine, or it is in the grey zone of the never list). Surfaces show it with buttons; for
    /// a spoken turn the core also speaks `question` (as `speak`) and takes the next spoken
    /// request as the answer.
    ConfirmRequest {
        confirm_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        /// Plain German question, e.g. „Darf ich die Mail an Lena senden?“
        question: String,
        /// What exactly would run (command, tool input), for "show me the details".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// After this many seconds without an answer the core decides no.
        timeout_s: u32,
    },
    /// The person answered a `confirm_request` (click in the shell, `archyctl confirm`).
    ConfirmAnswer { confirm_id: String, allow: bool },
    /// A confirmation is settled (answer, spoken answer, timeout or cancelled turn).
    ConfirmResolved {
        confirm_id: String,
        allow: bool,
        /// `click`, `voice`, `cli`, `timeout`, `cancelled`.
        via: String,
    },

    // ---- stage (step 6): core → surfaces, surface → core ----
    /// The whole stage after every change, and right after `welcome` to every new surface. An
    /// empty list means nothing to show (the stage surface disappears).
    Stage {
        cards: Vec<Card>,
        /// Counts up with every change.
        #[ts(type = "number")]
        seq: u64,
    },
    /// The person picked a choice (click or `archyctl stage choose`). `index` is 0-based. The
    /// core sets `chosen` and starts a turn „Ich nehme Nummer <index+1>: <label>“.
    StageChoose { card_id: String, index: u32 },
    /// The person paged a gallery. No turn.
    StageNav { card_id: String, page: u32 },
    /// The person closed the stage („Schließen“). The core empties it.
    StageDismiss {},

    // ---- the Mappe (step 8): surface → core, core → that surface ----
    /// The person answered a card of the Mappe: a click on the stage (`from_stage`), a voice
    /// answer goes through `ask`, `archyctl mappe answer`. Never from the thinker. The core
    /// answers the sender with `mappe_reply`.
    MappeAnswer {
        proposal_id: String,
        answer: ProposalAnswer,
        /// For `no`: `unwichtig`, `falsch verstanden`, `mache ich selbst`, `nicht jetzt` or free
        /// text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// For `revise`: what should be different.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Clicked on the card shown on the stage (the core then checks it still is the card
        /// that was shown).
        #[serde(default)]
        from_stage: bool,
    },
    /// Take an answer back (`archyctl mappe undo`): the card is open again and what its Ja did
    /// is turned back where that is safe. Never from the thinker. Answered with `mappe_reply`.
    MappeUndo {
        proposal_id: String,
        /// How a runway task was before the card, for a card older than the core's picture of
        /// it (the fields the card changed, e.g. `{"due": "2026-12-04", "project": ""}`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "unknown")]
        before: Option<serde_json::Value>,
    },
    /// `archyctl mappe open|close|morning`, the morning timer. Answered with `mappe_reply`.
    MappeCommand {
        #[serde(default)]
        action: MappeAction,
    },
    /// Answer to `mappe_answer` and `mappe_command`.
    MappeReply {
        ok: bool,
        /// Plain German, e.g. „Erledigt: Die Entscheidung steht jetzt auf entschieden.“
        message: String,
        /// The card's status afterwards (`done`, `failed`, `rejected`, `revise`, …).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },

    // ---- notices (step 7): core → surfaces ----
    /// Archy speaks up by herself (a reminder, a request is done, a question from the
    /// background). Sent when the core delivers it, which follows the rules of tact; the core
    /// also sends the text as `speak`.
    Notice {
        notice_id: String,
        text: String,
        priority: NoticePriority,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// What sort of notice it is (step 7b). `"limit"`: Archy ran into one of her limits
        /// („Grenze erreicht: …“); surfaces mark it (brass border) and do not treat it as an
        /// answer. With priority `low` the core does not speak it. Missing = an ordinary notice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
    },

    // ---- personas (step 7): surface → core ----
    /// Switch to another persona (`archyctl persona <name>`), by file name or name. The core
    /// answers every client with `status` (the new persona), or the sender with `error`.
    PersonaSwitch { persona: String },
    // ---- dreaming (step 7): surface → core, core → that surface ----
    /// Start the nightly look back over the day (`archyctl dream`, the timer
    /// `archentic-dream.timer`). The core answers the sender with `dream_reply`. It runs only
    /// when the conversation has new entries since the last dream, unless `force`.
    DreamStart {
        /// Look back from this time instead of the end of the last dream: RFC 3339, `YYYY-MM-DD`,
        /// `YYYY-MM-DD HH:MM` (local time) or `<n>h` / `<n>d` ago.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
        /// Run even if nothing happened since (`archyctl dream --now`).
        #[serde(default)]
        force: bool,
    },
    /// Answer to `dream_start`: started (with the turn of the dream lane) or why not.
    DreamReply {
        started: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        /// Plain German, e.g. „Seit dem letzten Rückblick war nichts los.“
        message: String,
    },

    // ---- main session (step 7b): surface → core, core → that surface ----
    /// `archyctl session [fresh|keep <days>]`: show the state of the main session, begin a
    /// fresh one, or keep the conversation for some days. The core answers the sender with
    /// `session_reply`.
    SessionCommand {
        #[serde(default)]
        action: SessionAction,
        /// For `keep`: how many days (0 to 7).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        days: Option<u32>,
    },
    /// Answer to `session_command`.
    SessionReply {
        /// False: the command was not applied (`message` says why).
        ok: bool,
        /// Plain German, e.g. „Ich fange frisch an, sobald die Übergabe geschrieben ist.“
        message: String,
        session: SessionInfo,
    },

    // ---- core → thinker ----
    /// The set of tools behind the core's MCP endpoint changed (a module came or went). The
    /// thinker should refresh its tool list (reconnect the `archentic` MCP server).
    ToolsChanged {
        /// Names of the modules whose tools are now offered.
        modules: Vec<String>,
    },
    /// Think about this request and answer.
    Think {
        turn_id: String,
        text: String,
        context: ThinkContext,
        /// Which session works on it (step 7). Missing = `main`.
        #[serde(default)]
        lane: Lane,
        /// The request a `background` turn works on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// Upper limit of the cost of this turn in USD (`background`, `dream`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_usd: Option<f64>,
        /// Claude session to resume for this turn (a `background` request continued later).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_session: Option<String>,
        /// Only in the `main` lane (step 7b): close the main session and answer this turn in a
        /// new one (no resume; the old session id is kept as `previous`), with
        /// `context.handover` in its first turn.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fresh_session: bool,
    },
    /// Stop working on this turn.
    Interrupt { turn_id: String },
    /// Answer to `permission_request`.
    PermissionDecision {
        request_id: String,
        allow: bool,
        /// Shown to the model if denied.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// r6: run the tool with this input instead (only with `allow`, only to a thinker that
        /// announced [`CAPABILITY_UPDATED_INPUT`]): a Bash search rewritten to
        /// `<home>/.local/bin/archyctl shield -- '<command>'`; every other field unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "unknown")]
        updated_input: Option<serde_json::Value>,
    },

    // ---- thinker → core ----
    /// A piece of answer text.
    ThinkDelta { turn_id: String, text: String },
    /// The thinker started using a tool (for `working` and the action log).
    ThinkTool {
        turn_id: String,
        tool: String,
        #[ts(type = "unknown")]
        input: serde_json::Value,
    },
    /// Step 8e: the result of a tool whose foreign text the core decides by what came back
    /// (today the `runway` MCP server: trusted, except inbox entries from mail). Sent by the
    /// thinker after the tool ran and before the model goes on, so the next call is decided
    /// with it. `result`: the text blocks of the result, joined with newlines (cut to 256 KiB).
    ThinkToolResult {
        turn_id: String,
        tool: String,
        result: String,
    },
    /// May the thinker use this tool with this input? (`can_use_tool` of the Agent SDK)
    PermissionRequest {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        tool: String,
        #[ts(type = "unknown")]
        input: serde_json::Value,
        /// Addendum 8f: the working directory the tool runs in (absolute), as the thinker's
        /// agent reports it for this very call (a `cd` of an earlier Bash call moves it). For
        /// relative paths. The core lets it make a decision stricter, never laxer. Missing:
        /// not known (older thinkers).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    /// The thinker finished the turn.
    ThinkDone {
        turn_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        #[serde(default)]
        usage: Usage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default)]
        cancelled: bool,
        /// What came before the first word (Tempo, part A). Missing from older thinkers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tempo: Option<TurnTempo>,
    },
    /// The thinker failed on this turn. `cost_usd`: what it cost up to the error, if known.
    ThinkError {
        turn_id: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_ask() {
        let e = Envelope::new(Event::Ask {
            text: "Wie spät ist es in New York?".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        });
        let s = e.to_json();
        assert!(s.contains(r#""type":"ask""#));
        assert!(s.contains(r#""v":0"#));
        assert_eq!(Envelope::from_json(&s).unwrap(), e);
    }

    #[test]
    fn parse_minimal_ask() {
        let e = Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"ask","text":"hi"}"#).unwrap();
        assert!(matches!(
            e.event,
            Event::Ask {
                source: Source::Text,
                ..
            }
        ));
    }

    #[test]
    fn parse_voice_ask_defaults_play() {
        let e = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"ask","text":"hi","source":"voice",
                "voice":{"released_ts_ms":5,"audio_ms":900,"stt_ms":210}}"#,
        )
        .unwrap();
        match e.event {
            Event::Ask {
                voice: Some(v),
                source: Source::Voice,
                ..
            } => assert!(v.play),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn talk_roundtrip() {
        let e = Envelope::new(Event::Talk {
            action: TalkAction::Start,
        });
        let s = e.to_json();
        assert!(s.contains(r#""type":"talk","action":"start""#), "{s}");
        assert_eq!(Envelope::from_json(&s).unwrap(), e);
    }

    #[test]
    fn mappe_events_roundtrip() {
        let a = Envelope::new(Event::MappeAnswer {
            proposal_id: "2026-12-05-x".into(),
            answer: ProposalAnswer::Revise,
            reason: None,
            text: Some("lieber Option 2".into()),
            from_stage: true,
        });
        let s = a.to_json();
        assert!(s.contains(r#""type":"mappe_answer""#), "{s}");
        assert!(s.contains(r#""answer":"revise""#), "{s}");
        assert_eq!(Envelope::from_json(&s).unwrap(), a);
        let c = Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"mappe_command"}"#).unwrap();
        assert_eq!(
            c.event,
            Event::MappeCommand {
                action: MappeAction::Open
            }
        );
        let r = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"mappe_answer","proposal_id":"p","answer":"yes"}"#,
        )
        .unwrap();
        assert!(matches!(
            r.event,
            Event::MappeAnswer {
                from_stage: false,
                ..
            }
        ));
    }

    #[test]
    fn stage_roundtrip_and_defaults() {
        let e = Envelope::new(Event::Stage {
            cards: vec![Card {
                card_id: "c1".into(),
                kind: CardKind::Choice,
                title: Some("Züge".into()),
                text: None,
                items: vec![CardItem {
                    label: Some("ICE 512".into()),
                    ..Default::default()
                }],
                page: 0,
                chosen: Some(0),
                version: 0,
                turn_id: None,
                proposal: None,
            }],
            seq: 3,
        });
        let s = e.to_json();
        assert!(s.contains(r#""type":"stage""#), "{s}");
        assert!(s.contains(r#""kind":"choice""#), "{s}");
        assert_eq!(Envelope::from_json(&s).unwrap(), e);
        let minimal = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"stage","seq":1,
                "cards":[{"card_id":"c","kind":"text","text":"Hallo"}]}"#,
        )
        .unwrap();
        match minimal.event {
            Event::Stage { cards, .. } => {
                assert_eq!(cards[0].page, 0);
                assert_eq!(cards[0].version, 0);
                assert!(cards[0].items.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
        let d = Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"stage_dismiss"}"#).unwrap();
        assert_eq!(d.event, Event::StageDismiss {});
        let c = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"stage_choose","card_id":"c1","index":1}"#,
        )
        .unwrap();
        assert!(matches!(c.event, Event::StageChoose { index: 1, .. }));
    }

    #[test]
    fn think_context_without_stage_parses() {
        let c: ThinkContext =
            serde_json::from_str(r#"{"now":"x","timezone":"Europe/Berlin","source":"text"}"#)
                .unwrap();
        assert!(c.stage.is_none());
        assert!(!serde_json::to_string(&c).unwrap().contains("stage"));
    }

    #[test]
    fn dream_start_minimal_and_reply() {
        let e = Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"dream_start"}"#).unwrap();
        assert_eq!(
            e.event,
            Event::DreamStart {
                since: None,
                force: false
            }
        );
        let r = Envelope::new(Event::DreamReply {
            started: false,
            turn_id: None,
            message: "Seit gestern war nichts los.".into(),
        });
        let s = r.to_json();
        assert!(s.contains(r#""type":"dream_reply""#), "{s}");
        assert!(!s.contains("turn_id"), "{s}");
        assert_eq!(Envelope::from_json(&s).unwrap(), r);
    }

    #[test]
    fn parse_status_request() {
        let e = Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"status_request"}"#).unwrap();
        assert_eq!(e.event, Event::StatusRequest {});
    }

    #[test]
    fn status_without_open_confirms_parses() {
        let e = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"status","core_version":"0","conversation_id":"c",
                "thinker_connected":false,"clients":[],"turns":0,"uptime_s":1}"#,
        )
        .unwrap();
        match e.event {
            Event::Status {
                open_confirms,
                persona,
                ..
            } => {
                assert!(open_confirms.is_empty());
                assert!(persona.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn notice_kind_is_optional() {
        let e = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"notice","notice_id":"n1","text":"Hallo.","priority":"low"}"#,
        )
        .unwrap();
        assert!(matches!(e.event, Event::Notice { kind: None, .. }));
        let limit = Envelope::new(Event::Notice {
            notice_id: "n2".into(),
            text: "Grenze erreicht: …".into(),
            priority: NoticePriority::Low,
            request_id: None,
            kind: Some(NOTICE_KIND_LIMIT.into()),
        });
        let json = limit.to_json();
        assert!(json.contains(r#""kind":"limit""#), "{json}");
        assert_eq!(Envelope::from_json(&json).unwrap(), limit);
        // a status without lane runs (older core, or none running)
        let status = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"status","core_version":"0","conversation_id":"c",
                "thinker_connected":false,"clients":[],"turns":0,"uptime_s":1}"#,
        )
        .unwrap();
        assert!(matches!(status.event, Event::Status { lane_runs, .. } if lane_runs.is_empty()));
    }

    /// r6: `updated_input` and the thinker's capabilities are optional on the wire.
    #[test]
    fn permission_decision_with_and_without_updated_input() {
        let plain =
            r#"{"v":0,"ts_ms":1,"type":"permission_decision","request_id":"a","allow":true}"#;
        let e = Envelope::from_json(plain).unwrap();
        assert!(matches!(
            &e.event,
            Event::PermissionDecision {
                updated_input: None,
                ..
            }
        ));
        assert!(!e.to_json().contains("updated_input"));
        let shielded = Envelope::new(Event::PermissionDecision {
            request_id: "b".into(),
            allow: true,
            message: None,
            updated_input: Some(
                serde_json::json!({"command": "/h/.local/bin/archyctl shield -- 'rg x'"}),
            ),
        });
        let json = shielded.to_json();
        assert!(json.contains(r#""updated_input":{"command""#), "{json}");
        assert_eq!(Envelope::from_json(&json).unwrap(), shielded);
        // hello: capabilities only when there are some
        let hello = Envelope::from_json(
            r#"{"v":0,"ts_ms":1,"type":"hello","role":"thinker","name":"t","capabilities":["updated_input"]}"#,
        )
        .unwrap();
        assert!(
            matches!(&hello.event, Event::Hello { capabilities, .. } if capabilities == &[CAPABILITY_UPDATED_INPUT])
        );
        let old =
            Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"hello","role":"surface","name":"s"}"#)
                .unwrap();
        assert!(matches!(&old.event, Event::Hello { capabilities, .. } if capabilities.is_empty()));
        assert!(!old.to_json().contains("capabilities"));
        // the action log: input_rewritten only when set
        let entry: ActionEntry = serde_json::from_str(
            r#"{"ts_ms":1,"turn_id":null,"kind":"permission","tool":"Bash","input":{},"decision":"allow","reason":"r"}"#,
        )
        .unwrap();
        assert!(entry.input_rewritten.is_none());
        assert!(
            !serde_json::to_string(&entry)
                .unwrap()
                .contains("input_rewritten")
        );
    }
}
