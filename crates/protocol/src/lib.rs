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
        Self { v: PROTOCOL_VERSION, ts_ms, event }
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

/// Token usage reported by the thinker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS, Default)]
pub struct Usage {
    #[ts(type = "number | null")]
    pub input_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub output_tokens: Option<u64>,
    #[ts(type = "number | null")]
    pub cache_read_tokens: Option<u64>,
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
    /// `allow`, `deny` or `info`.
    pub decision: String,
    /// Why the guardian decided this way.
    pub reason: String,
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
    },
    /// An entry was written to the action log (broadcast so `archyctl watch` sees it).
    ActionLogged { entry: ActionEntry },

    // ---- core → thinker ----
    /// Think about this request and answer.
    Think {
        turn_id: String,
        text: String,
        context: ThinkContext,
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
    /// May the thinker use this tool with this input? (`can_use_tool` of the Agent SDK)
    PermissionRequest {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        tool: String,
        #[ts(type = "unknown")]
        input: serde_json::Value,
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
    },
    /// The thinker failed on this turn.
    ThinkError { turn_id: String, message: String },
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
        });
        let s = e.to_json();
        assert!(s.contains(r#""type":"ask""#));
        assert!(s.contains(r#""v":0"#));
        assert_eq!(Envelope::from_json(&s).unwrap(), e);
    }

    #[test]
    fn parse_minimal_ask() {
        let e = Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"ask","text":"hi"}"#).unwrap();
        assert!(matches!(e.event, Event::Ask { source: Source::Text, .. }));
    }

    #[test]
    fn parse_status_request() {
        let e = Envelope::from_json(r#"{"v":0,"ts_ms":1,"type":"status_request"}"#).unwrap();
        assert_eq!(e.event, Event::StatusRequest {});
    }
}
