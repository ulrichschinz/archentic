//! `archyctl tempo --context` (Tempo, part A): what the context of Agent Archy's main session is
//! made of, per component in characters and estimated tokens.
//!
//! Sources: `thinker-context.json` in the data folder (the thinker writes it when it opens the
//! main session and on its `init`: Archy's prompt per section, Claude Code's own tools, the MCP
//! servers, the skills with the length of their descriptions, the blocks of the last turn), the
//! core's MCP endpoint (`tools/list` per lane: `?lane=main|background|dream`) and the measured
//! sizes in `timings.jsonl` (first model call of the running session, the last one).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::instance::{Instance, Kind, TEST_CORE_ADDR};
use crate::tempo::{TempoTurn, ktokens};

/// Characters per token of Archy's German prose (measured 2026-12-04: the main prompt, 19 000
/// characters, is a good 5 000 tokens).
pub const PROSE_CHARS_PER_TOKEN: f64 = 3.6;
/// Characters per token of tool definitions as JSON (measured 2026-12-04: the core's 53 tools,
/// 47 000 characters, about 21 000 tokens).
pub const JSON_CHARS_PER_TOKEN: f64 = 2.25;

const LANES: [&str; 3] = ["main", "background", "dream"];
const MCP_TIMEOUT: Duration = Duration::from_secs(10);

pub fn prose_tokens(chars: usize) -> u64 {
    (chars as f64 / PROSE_CHARS_PER_TOKEN).round() as u64
}

pub fn json_tokens(chars: usize) -> u64 {
    (chars as f64 / JSON_CHARS_PER_TOKEN).round() as u64
}

// ---- thinker-context.json ---------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Section {
    pub name: String,
    pub chars: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Prompt {
    #[serde(default)]
    pub chars: usize,
    #[serde(default)]
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub tools: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub description_chars: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InitInfo {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub claude_code_version: Option<String>,
    /// Claude Code's own tools (no MCP tools).
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub mcp_servers: Vec<ServerInfo>,
    #[serde(default)]
    pub skills: Vec<SkillInfo>,
    #[serde(default)]
    pub plugins: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub slash_commands: usize,
}

/// What the thinker writes to `thinker-context.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextInfo {
    #[serde(default)]
    pub updated: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub prompt_mode: Option<String>,
    #[serde(default)]
    pub setting_sources: Vec<String>,
    #[serde(default)]
    pub prompt: Prompt,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub init: Option<InitInfo>,
    /// The persona, memory and handover blocks of the last turn that brought any.
    #[serde(default)]
    pub turn_blocks: BTreeMap<String, usize>,
}

pub fn read_info(path: &Path) -> Option<ContextInfo> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

// ---- the core's tools ---------------------------------------------------------------------------

/// One tool of `tools/list` and the length of its definition as JSON.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolSize {
    pub name: String,
    pub chars: usize,
}

/// The tools of one group (`stage_*`, `desktop_*`, …).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub group: String,
    pub tools: usize,
    pub chars: usize,
    pub tokens: u64,
    /// The biggest tool of the group.
    pub biggest: String,
}

/// The core's tools as one lane gets them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LaneTools {
    pub lane: String,
    pub tools: usize,
    pub chars: usize,
    pub tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The group of a tool: the first part of its name; a few belong together (`handover_write` →
/// `session`, `restore_from_snapshot` → `snapshots`).
pub fn group_of(name: &str) -> String {
    let first = name.split('_').next().unwrap_or(name);
    match first {
        "handover" | "conversation" => "session".into(),
        "restore" => "snapshots".into(),
        "action" => "action_log".into(),
        g => g.to_string(),
    }
}

/// The tools by group, biggest first; a plural group goes with its singular when both exist
/// (`requests_list` with `request_open` → `request`).
pub fn groups(tools: &[ToolSize]) -> Vec<Group> {
    let raw: Vec<String> = tools.iter().map(|t| group_of(&t.name)).collect();
    let mut by: BTreeMap<String, Vec<&ToolSize>> = BTreeMap::new();
    for (t, g) in tools.iter().zip(&raw) {
        let folded = g
            .strip_suffix('s')
            .filter(|single| raw.iter().any(|r| r == single))
            .map(str::to_string)
            .unwrap_or_else(|| g.clone());
        by.entry(folded).or_default().push(t);
    }
    let mut out: Vec<Group> = by
        .into_iter()
        .map(|(group, ts)| {
            let chars = ts.iter().map(|t| t.chars).sum();
            let biggest = ts
                .iter()
                .max_by_key(|t| t.chars)
                .map(|t| format!("{} {}", t.name, t.chars))
                .unwrap_or_default();
            Group {
                group,
                tools: ts.len(),
                chars,
                tokens: json_tokens(chars),
                biggest,
            }
        })
        .collect();
    out.sort_by(|a, b| b.chars.cmp(&a.chars).then(a.group.cmp(&b.group)));
    out
}

/// The address of the core's MCP endpoint: `addr` of the instance's `core.toml`, else the
/// instance's default port.
pub fn mcp_url(inst: &Instance) -> String {
    let addr = std::fs::read_to_string(&inst.core_config)
        .ok()
        .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
        .and_then(|t| t.get("addr").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_else(|| match inst.kind {
            Kind::Test => TEST_CORE_ADDR.to_string(),
            Kind::Live => protocol::DEFAULT_CORE_ADDR.to_string(),
        });
    format!("http://{addr}{}", protocol::MCP_PATH)
}

/// `tools/list` of the core for `lane` (an MCP session of its own, closed again).
pub async fn list_tools(url: &str, lane: &str) -> Result<Vec<ToolSize>> {
    use rmcp::{ServiceExt, transport::StreamableHttpClientTransport};
    let transport = StreamableHttpClientTransport::from_uri(format!("{url}?lane={lane}"));
    let client = tokio::time::timeout(MCP_TIMEOUT, ().serve(transport))
        .await
        .context("timeout while connecting")?
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let tools = tokio::time::timeout(MCP_TIMEOUT, client.list_all_tools())
        .await
        .context("timeout while listing the tools")?
        .map_err(|e| anyhow::anyhow!("{e}"));
    let _ = client.cancel().await;
    Ok(tools?
        .iter()
        .map(|t| ToolSize {
            name: t.name.to_string(),
            chars: serde_json::to_string(t).map(|s| s.len()).unwrap_or(0),
        })
        .collect())
}

// ---- the report -------------------------------------------------------------------------------

/// Measured sizes of the running main session from `timings.jsonl`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Measured {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// First model call of the earliest measured turn of that session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_call_tokens: Option<u64>,
    /// When that turn was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_turn_ts_ms: Option<u64>,
    /// Last model call of its newest turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_tokens: Option<u64>,
    pub turns: usize,
}

/// The running session: `session` if given (the thinker's), else the newest turn's.
pub fn measured(turns: &[TempoTurn], session: Option<&str>) -> Measured {
    let session = session
        .map(str::to_string)
        .or_else(|| turns.iter().rev().find_map(|t| t.session_id.clone()));
    let Some(id) = session else {
        return Measured::default();
    };
    let of: Vec<&TempoTurn> = turns
        .iter()
        .filter(|t| t.session_id.as_deref() == Some(&id))
        .collect();
    let first = of.iter().find(|t| {
        t.tempo
            .as_ref()
            .is_some_and(|x| x.first_call_tokens.is_some())
    });
    Measured {
        first_call_tokens: first.and_then(|t| t.tempo.as_ref()?.first_call_tokens),
        first_turn_ts_ms: first.map(|t| t.ts_ms),
        current_tokens: of
            .iter()
            .rev()
            .find_map(|t| t.tempo.as_ref()?.context_tokens),
        turns: of.len(),
        session_id: Some(id),
    }
}

/// Everything `archyctl tempo --context` shows (also its `--json`).
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub info_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<ContextInfo>,
    pub mcp_url: String,
    /// The core's tools of the main lane, by group.
    pub groups: Vec<Group>,
    pub lanes: Vec<LaneTools>,
    pub measured: Measured,
    /// Estimated tokens of the parts this report can size.
    pub known_tokens: u64,
}

pub async fn report(inst: &Instance, turns: &[TempoTurn]) -> Report {
    let info_path = inst.data_dir.join(crate::tempo::CONTEXT_INFO_FILE);
    let info = read_info(&info_path);
    let url = mcp_url(inst);
    let mut lanes = Vec::new();
    let mut main_tools = Vec::new();
    for lane in LANES {
        match list_tools(&url, lane).await {
            Ok(tools) => {
                let chars = tools.iter().map(|t| t.chars).sum();
                lanes.push(LaneTools {
                    lane: lane.into(),
                    tools: tools.len(),
                    chars,
                    tokens: json_tokens(chars),
                    error: None,
                });
                if lane == "main" {
                    main_tools = tools;
                }
            }
            Err(e) => lanes.push(LaneTools {
                lane: lane.into(),
                tools: 0,
                chars: 0,
                tokens: 0,
                error: Some(format!("{e:#}")),
            }),
        }
    }
    let session = info
        .as_ref()
        .and_then(|i| i.init.as_ref().and_then(|x| x.session_id.clone()))
        .or_else(|| info.as_ref().and_then(|i| i.session_id.clone()));
    let measured = measured(turns, session.as_deref());
    let mut r = Report {
        info_path: info_path.display().to_string(),
        info,
        mcp_url: url,
        groups: groups(&main_tools),
        lanes,
        measured,
        known_tokens: 0,
    };
    r.known_tokens = known_tokens(&r);
    r
}

fn skills_chars(info: &ContextInfo) -> (usize, usize, usize) {
    let skills = info
        .init
        .as_ref()
        .map(|i| i.skills.as_slice())
        .unwrap_or(&[]);
    // a skill shows in the session as `- name: description`
    let chars = skills
        .iter()
        .map(|s| s.name.len() + 4 + s.description_chars.unwrap_or(0))
        .sum();
    let unknown = skills
        .iter()
        .filter(|s| s.description_chars.is_none())
        .count();
    (skills.len(), chars, unknown)
}

fn known_tokens(r: &Report) -> u64 {
    let main = r.lanes.iter().find(|l| l.lane == "main").map(|l| l.tokens);
    let mut sum = main.unwrap_or(0);
    if let Some(info) = &r.info {
        sum += prose_tokens(info.prompt.chars);
        sum += prose_tokens(skills_chars(info).1);
    }
    sum
}

fn n(v: usize) -> String {
    // 47 000: groups of three digits, as in the contract
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn row(label: &str, chars: usize, tokens: u64) -> String {
    format!(
        "  {label:<50} {:>7} Zeichen  ≈ {:>6} Tokens\n",
        n(chars),
        n(tokens as usize)
    )
}

/// The report for the terminal.
pub fn text(r: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Kontext der Hauptsitzung (Schätzung: Text {PROSE_CHARS_PER_TOKEN} Zeichen je Token, \
         Werkzeuge als JSON {JSON_CHARS_PER_TOKEN})\n"
    ));
    match &r.info {
        None => out.push_str(&format!(
            "Archys Text: keine Auskunft des Denkers ({} fehlt; er schreibt sie, wenn er die \
             Sitzung öffnet)\n",
            r.info_path
        )),
        Some(info) => {
            out.push_str(&format!(
                "Archys Text ({}{}):\n",
                match info.prompt_mode.as_deref() {
                    Some("append") => "an Claude Codes Grundtext angehängt",
                    Some("replace") => "ersetzt Claude Codes Grundtext",
                    _ => "Art unbekannt",
                },
                info.model
                    .as_deref()
                    .map(|m| format!(", Modell {m}"))
                    .unwrap_or_default()
            ));
            let mut sections = info.prompt.sections.clone();
            sections.sort_by_key(|s| std::cmp::Reverse(s.chars));
            for s in &sections {
                out.push_str(&row(&s.name, s.chars, prose_tokens(s.chars)));
            }
            out.push_str(&row(
                "zusammen",
                info.prompt.chars,
                prose_tokens(info.prompt.chars),
            ));
            for (block, chars) in &info.turn_blocks {
                out.push_str(&row(
                    &format!("Block {block} (letzte Runde, die ihn brachte)"),
                    *chars,
                    prose_tokens(*chars),
                ));
            }
        }
    }

    let main = r.lanes.iter().find(|l| l.lane == "main");
    match main {
        Some(l) if l.error.is_none() => {
            out.push_str(&format!(
                "Werkzeuge des Kerns (Spur main, {} Werkzeuge, {}):\n",
                l.tools, r.mcp_url
            ));
            for g in &r.groups {
                out.push_str(&row(
                    &format!("{} ({}; größtes {})", g.group, g.tools, g.biggest),
                    g.chars,
                    g.tokens,
                ));
            }
            out.push_str(&row("zusammen", l.chars, l.tokens));
        }
        _ => out.push_str(&format!(
            "Werkzeuge des Kerns: nicht erreichbar unter {} ({})\n",
            r.mcp_url,
            main.and_then(|l| l.error.as_deref()).unwrap_or("?")
        )),
    }
    out.push_str("Werkzeuge des Kerns je Spur:\n");
    for l in &r.lanes {
        match &l.error {
            None => out.push_str(&row(
                &format!("{} ({} Werkzeuge)", l.lane, l.tools),
                l.chars,
                l.tokens,
            )),
            Some(e) => out.push_str(&format!("  {:<50} nicht erreichbar: {e}\n", l.lane)),
        }
    }

    if let Some(init) = r.info.as_ref().and_then(|i| i.init.as_ref()) {
        let foreign: Vec<&ServerInfo> = init
            .mcp_servers
            .iter()
            .filter(|s| s.name != "archentic")
            .collect();
        if foreign.is_empty() {
            out.push_str("Fremde MCP-Server: keine\n");
        } else {
            out.push_str("Fremde MCP-Server (Größe unbekannt, steckt im Rest unten):\n");
            for s in foreign {
                out.push_str(&format!(
                    "  {:<50} {:>3} Werkzeuge  {}{}\n",
                    s.name,
                    s.tools,
                    s.status.as_deref().unwrap_or("?"),
                    s.source
                        .as_deref()
                        .map(|x| format!(", aus {x}"))
                        .unwrap_or_default()
                ));
            }
        }
        let info = r.info.as_ref().expect("init comes with info");
        let (count, chars, unknown) = skills_chars(info);
        out.push_str(&row(
            &format!(
                "Skills: {count} (nur Beschreibungen{})",
                if unknown > 0 {
                    format!("; {unknown} ohne bekannte Länge, eingebaut oder von claude.ai")
                } else {
                    String::new()
                }
            ),
            chars,
            prose_tokens(chars),
        ));
        out.push_str(&format!(
            "Claude Code {}: {} eigene Werkzeuge ({}), {} Agenten, {} Befehle, Plugins: {}, \
             Einstellungen aus: {}\n",
            init.claude_code_version.as_deref().unwrap_or("?"),
            init.tools.len(),
            init.tools.join(", "),
            init.agents.len(),
            init.slash_commands,
            if init.plugins.is_empty() {
                "keine".to_string()
            } else {
                init.plugins.join(", ")
            },
            if info.setting_sources.is_empty() {
                "keinen".to_string()
            } else {
                info.setting_sources.join(", ")
            }
        ));
    } else if r.info.is_some() {
        out.push_str("Claude Code, fremde Server, Skills: noch kein init der Sitzung gesehen\n");
    }

    let m = &r.measured;
    out.push_str("Gemessen (timings.jsonl):\n");
    match &m.session_id {
        None => out.push_str("  noch keine gemessene Runde\n"),
        Some(id) => {
            out.push_str(&format!(
                "  Sitzung {} ({} gemessene Runden)\n",
                id.get(..8).unwrap_or(id),
                m.turns
            ));
            out.push_str(&format!(
                "  {:<50} {:>8} Tokens\n",
                "erster Aufruf (erste gemessene Runde)",
                ktokens(m.first_call_tokens)
            ));
            out.push_str(&format!(
                "  {:<50} {:>8} Tokens\n",
                "aktuelle Größe (letzter Aufruf)",
                ktokens(m.current_tokens)
            ));
            if let Some(first) = m.first_call_tokens {
                out.push_str(&format!(
                    "  {:<50} {:>8} Tokens\n",
                    "davon oben aufgeschlüsselt (geschätzt)",
                    ktokens(Some(r.known_tokens))
                ));
                out.push_str(&format!(
                    "  {:<50} {:>8} Tokens\n",
                    "Rest: Claude Code, fremde Server, Blöcke",
                    ktokens(Some(first.saturating_sub(r.known_tokens)))
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_fold_plurals_and_relatives() {
        for (name, g) in [
            ("stage_show", "stage"),
            ("requests_list", "requests"),
            ("handover_write", "session"),
            ("conversation_search", "session"),
            ("restore_from_snapshot", "snapshots"),
            ("snapshots", "snapshots"),
            ("action_log", "action_log"),
            ("now", "now"),
            ("desktop_theme_set", "desktop"),
            ("lanes_set", "lanes"),
        ] {
            assert_eq!(group_of(name), g, "{name}");
        }
        let tool = |name: &str, chars: usize| ToolSize {
            name: name.into(),
            chars,
        };
        let tools = vec![
            tool("stage_show", 3500),
            tool("stage_clear", 300),
            tool("now", 400),
            tool("requests_list", 100),
            tool("request_open", 200),
            tool("lanes_set", 50),
        ];
        let g = groups(&tools);
        assert_eq!(g[0].group, "stage");
        assert_eq!(g[0].tools, 2);
        assert_eq!(g[0].chars, 3800);
        assert_eq!(g[0].biggest, "stage_show 3500");
        assert_eq!(g[1].group, "now");
        assert_eq!((g[2].group.as_str(), g[2].tools), ("request", 2));
        // no singular `lane`: stays as it is
        assert_eq!(g[3].group, "lanes");
    }

    #[test]
    fn estimates_match_the_measurements() {
        // 47 000 characters of tools ≈ 21 000 tokens, 19 000 of prose a good 5 000
        assert_eq!(json_tokens(47_000), 20_889);
        assert_eq!(prose_tokens(19_000), 5_278);
        assert_eq!(n(47_000), "47 000");
        assert_eq!(n(512), "512");
        assert_eq!(n(1_234_567), "1 234 567");
    }

    fn turn(id: &str, session: &str, first: Option<u64>, ctx: u64, ts: u64) -> TempoTurn {
        TempoTurn {
            ts_ms: ts,
            turn_id: id.into(),
            session_id: Some(session.into()),
            tempo: Some(protocol::TurnTempo {
                model_calls_before_text: 1,
                first_call_tokens: first,
                context_tokens: Some(ctx),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn measured_sizes_of_the_running_session() {
        let turns = vec![
            turn("a", "old", Some(50_000), 90_000, 1),
            turn("b", "new", Some(31_000), 31_500, 2),
            turn("c", "new", Some(32_000), 33_000, 3),
        ];
        let m = measured(&turns, None);
        assert_eq!(m.session_id.as_deref(), Some("new"));
        assert_eq!(m.first_call_tokens, Some(31_000));
        assert_eq!(m.first_turn_ts_ms, Some(2));
        assert_eq!(m.current_tokens, Some(33_000));
        assert_eq!(m.turns, 2);
        // the thinker names its session
        assert_eq!(measured(&turns, Some("old")).current_tokens, Some(90_000));
        assert_eq!(measured(&[], None), Measured::default());
    }

    #[test]
    fn mcp_url_from_core_toml_or_default() {
        let dir = tempfile::tempdir().unwrap();
        let mut inst = Instance::live(crate::conn::Endpoint::Ws("ws://x".into()));
        inst.core_config = dir.path().join("core.toml");
        assert_eq!(mcp_url(&inst), "http://127.0.0.1:8890/mcp");
        inst.kind = Kind::Test;
        assert_eq!(mcp_url(&inst), "http://127.0.0.1:8990/mcp");
        std::fs::write(&inst.core_config, "addr = \"127.0.0.1:9123\"\n").unwrap();
        assert_eq!(mcp_url(&inst), "http://127.0.0.1:9123/mcp");
    }

    const INFO: &str = r#"{
 "updated": "2026-12-04T10:00:00+0100", "lane": "main", "model": "claude-opus-5-5",
 "prompt_mode": "append", "setting_sources": ["user", "project"],
 "prompt": {"chars": 1900, "sections": [{"name": "identity", "chars": 700}, {"name": "stage", "chars": 1198}]},
 "mcp_servers_configured": [{"name": "archentic", "type": "http"}], "session_id": null,
 "init": {"session_id": "s-new", "claude_code_version": "2.1.400", "tools": ["Bash", "Read"],
   "mcp_servers": [{"name": "archentic", "status": "connected", "source": "sdk", "tools": 3},
                   {"name": "claude.ai Claude Docs", "status": "connected", "tools": 8}],
   "skills": [{"name": "morning", "source": "user", "description_chars": 96},
              {"name": "init", "source": "builtin"}],
   "plugins": [], "agents": ["general-purpose"], "slash_commands": 12},
 "turn_blocks": {"memory": 400}
}"#;

    #[tokio::test]
    async fn report_against_a_core_that_is_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let mut inst = Instance::live(crate::conn::Endpoint::Ws("ws://x".into()));
        inst.data_dir = dir.path().to_path_buf();
        inst.core_config = dir.path().join("core.toml");
        // port 9 (discard) on localhost: nothing listens
        std::fs::write(&inst.core_config, "addr = \"127.0.0.1:9\"\n").unwrap();
        std::fs::write(dir.path().join(crate::tempo::CONTEXT_INFO_FILE), INFO).unwrap();
        let turns = vec![turn("b", "s-new", Some(31_000), 33_000, 2)];
        let r = report(&inst, &turns).await;
        assert!(r.lanes.iter().all(|l| l.error.is_some()), "{:?}", r.lanes);
        assert_eq!(r.measured.first_call_tokens, Some(31_000));
        // prompt 1900 / 3.6 + skills (7+4+96 + 4+4) / 3.6
        assert_eq!(r.known_tokens, 528 + 32);
        let t = text(&r);
        assert!(
            t.contains("an Claude Codes Grundtext angehängt, Modell claude-opus-5-5"),
            "{t}"
        );
        assert!(t.contains("stage"), "{t}");
        assert!(t.contains("Block memory"), "{t}");
        assert!(t.contains("nicht erreichbar"), "{t}");
        assert!(t.contains("claude.ai Claude Docs"), "{t}");
        assert!(t.contains("8 Werkzeuge"), "{t}");
        assert!(
            t.contains("Skills: 2 (nur Beschreibungen; 1 ohne bekannte Länge, eingebaut oder von claude.ai)"),
            "{t}"
        );
        assert!(
            t.contains("Claude Code 2.1.400: 2 eigene Werkzeuge (Bash, Read)"),
            "{t}"
        );
        assert!(t.contains("Einstellungen aus: user, project"), "{t}");
        assert!(t.contains("Sitzung s-new (1 gemessene Runden)"), "{t}");
        assert!(t.contains("31.0k"), "{t}");
        assert!(t.contains("30.4k"), "rest = 31000 - 560: {t}");
        // JSON as well
        let j = serde_json::to_value(&r).unwrap();
        assert_eq!(j["measured"]["current_tokens"], 33_000);
    }
}
