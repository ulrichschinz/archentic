//! Writes the JSON Schema and TypeScript types of the event protocol.
//!
//! Run from the repository root: `cargo run -p archentic-protocol --bin protocol-gen`

use std::path::{Path, PathBuf};

use protocol::{
    ActionEntry, ActivePersona, AudioPhase, Card, CardItem, CardKind, Envelope, Event, Lane,
    LaneRunInfo, MappeAction, NoticePriority, OpenConfirm, PersonaInfo, ProposalAnswer,
    ProposalView, Role, Source, TalkAction, ThinkContext, Timings, ToolTiming, TurnTempo, Usage,
    VoiceInfo, VoiceTimings,
};
use ts_rs::{Config, TS};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn main() -> anyhow_free::Result {
    let root = repo_root();

    let schema_dir = root.join("crates/protocol/schema");
    std::fs::create_dir_all(&schema_dir)?;
    let schema = schemars::schema_for!(Envelope);
    let path = schema_dir.join("events.schema.json");
    std::fs::write(&path, serde_json::to_string_pretty(&schema)? + "\n")?;
    println!("wrote {}", path.display());

    let ts_dir = root.join("web/src/protocol");
    std::fs::create_dir_all(&ts_dir)?;
    let cfg = Config::new().with_out_dir(&ts_dir);
    Envelope::export_all(&cfg)?;
    Event::export_all(&cfg)?;
    Role::export_all(&cfg)?;
    Source::export_all(&cfg)?;
    ThinkContext::export_all(&cfg)?;
    Lane::export_all(&cfg)?;
    NoticePriority::export_all(&cfg)?;
    PersonaInfo::export_all(&cfg)?;
    ActivePersona::export_all(&cfg)?;
    Timings::export_all(&cfg)?;
    Usage::export_all(&cfg)?;
    ActionEntry::export_all(&cfg)?;
    TalkAction::export_all(&cfg)?;
    AudioPhase::export_all(&cfg)?;
    VoiceInfo::export_all(&cfg)?;
    VoiceTimings::export_all(&cfg)?;
    TurnTempo::export_all(&cfg)?;
    ToolTiming::export_all(&cfg)?;
    OpenConfirm::export_all(&cfg)?;
    LaneRunInfo::export_all(&cfg)?;
    Card::export_all(&cfg)?;
    CardKind::export_all(&cfg)?;
    CardItem::export_all(&cfg)?;
    ProposalView::export_all(&cfg)?;
    ProposalAnswer::export_all(&cfg)?;
    MappeAction::export_all(&cfg)?;
    println!("wrote TypeScript types to {}", ts_dir.display());
    Ok(())
}

mod anyhow_free {
    pub type Result = std::result::Result<(), Box<dyn std::error::Error>>;
}
