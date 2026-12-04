//! `archyctl tempo` (Tempo, part A): what comes before Agent Archy's first word.
//!
//! The thinker counts per turn the model calls and tools before the first text and the context of
//! its model calls (`think_done.tempo`, protocol `TurnTempo`); the core writes that into
//! `timings.jsonl`: into the line with the voice timings of a spoken turn, or into a line of its
//! own (`{ts_ms, turn_id, source, text, tempo, turn, session_id}`). This module merges the lines
//! of a turn, prints them as a table with medians, and keeps the bench runs
//! (`tempo-bench.jsonl`, `archyctl tempo --bench`) so before and after can be compared.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{Local, TimeZone};
use protocol::{Timings, TurnTempo, VoiceTimings};
use serde::{Deserialize, Serialize};

use crate::format::short;
use crate::timings::{Stat, stat};

/// The bench results in the data folder of the instance (kept by the test instance's reset).
pub const BENCH_FILE: &str = "tempo-bench.jsonl";
/// The check file with the bench questions: `checks/tempo.toml` (not part of `check --all`).
pub const BENCH_ID: &str = "tempo";
/// What the thinker writes about the context of its main session.
pub const CONTEXT_INFO_FILE: &str = "thinker-context.json";

/// One turn as `archyctl tempo` sees it: the lines of `timings.jsonl` with its `turn_id` merged.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TempoTurn {
    /// When the (last) line was written, ms since the epoch.
    #[serde(default)]
    pub ts_ms: u64,
    #[serde(default)]
    pub turn_id: String,
    /// What the person said or typed.
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Voice timings of a spoken turn (the line's `timings`).
    #[serde(default, rename = "timings", skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceTimings>,
    /// The core's timings of the turn (from receiving `ask`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Timings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<TurnTempo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cancelled: bool,
}

impl TempoTurn {
    /// The first word of the answer: spoken from releasing the key, typed from the core receiving
    /// the question (else the thinker's own clock).
    pub fn first_word_ms(&self) -> Option<u64> {
        self.voice
            .as_ref()
            .and_then(|v| v.to_first_text_ms)
            .or_else(|| self.turn.as_ref().and_then(|t| t.first_text_ms))
            .or_else(|| self.tempo.as_ref().and_then(|t| t.first_text_ms))
    }

    /// Model calls before the first text.
    pub fn calls(&self) -> Option<u32> {
        self.tempo.as_ref().map(|t| t.model_calls_before_text)
    }

    /// Whether the turn used a tool at all.
    pub fn used_tools(&self) -> bool {
        self.tempo.as_ref().is_some_and(|t| t.tools > 0)
    }

    /// Answered at once: the first model call wrote the first text.
    pub fn immediate(&self) -> bool {
        self.calls() == Some(1) && self.first_word_ms().is_some()
    }

    fn merge(&mut self, other: TempoTurn) {
        self.ts_ms = self.ts_ms.max(other.ts_ms);
        if self.text.is_empty() {
            self.text = other.text;
        }
        self.source = self.source.take().or(other.source);
        self.voice = self.voice.take().or(other.voice);
        self.turn = self.turn.take().or(other.turn);
        self.tempo = self.tempo.take().or(other.tempo);
        self.session_id = self.session_id.take().or(other.session_id);
        self.cancelled |= other.cancelled;
    }
}

/// All turns of the text of `timings.jsonl` that have a tempo, in the order they started; lines
/// of the same turn are merged. Lines that are not understood are skipped (counted).
pub fn parse(text: &str) -> (Vec<TempoTurn>, usize) {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, TempoTurn> = HashMap::new();
    let mut skipped = 0;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Ok(t) = serde_json::from_str::<TempoTurn>(line) else {
            skipped += 1;
            continue;
        };
        match by_id.get_mut(&t.turn_id) {
            Some(known) => known.merge(t),
            None => {
                order.push(t.turn_id.clone());
                by_id.insert(t.turn_id.clone(), t);
            }
        }
    }
    let turns = order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .filter(|t| t.tempo.is_some())
        .collect();
    (turns, skipped)
}

/// The last `n` turns with a tempo (all for 0). A missing file is an error with a hint.
pub fn read_last(path: &Path, n: usize) -> Result<(Vec<TempoTurn>, usize)> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => anyhow::bail!(
            "noch keine Messwerte: {} gibt es nicht (der Kern schreibt sie nach jeder Runde)",
            path.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let (mut turns, skipped) = parse(&text);
    if n > 0 && turns.len() > n {
        turns.drain(..turns.len() - n);
    }
    Ok((turns, skipped))
}

/// The turns of one model-call count before the first text.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallGroup {
    /// `1`, `2`, `3` or `4+`.
    pub calls: String,
    pub turns: usize,
    /// First word, median and maximum.
    pub first_word_ms: Stat,
}

/// What `archyctl tempo` prints under the table.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub turns: usize,
    /// Turns whose first model call wrote the first text.
    pub immediate: usize,
    /// `immediate / turns` (0…1), if there are turns.
    pub immediate_share: Option<f64>,
    pub first_word_ms: Stat,
    /// Only the turns that used a tool.
    pub with_tools: usize,
    pub first_word_with_tools_ms: Stat,
    pub by_calls: Vec<CallGroup>,
    /// Context of the last model call of the newest turn.
    pub context_tokens: Option<u64>,
}

fn group_name(calls: u32) -> &'static str {
    match calls {
        0 | 1 => "1",
        2 => "2",
        3 => "3",
        _ => "4+",
    }
}

pub fn summary(turns: &[TempoTurn]) -> Summary {
    let by_calls = ["1", "2", "3", "4+"]
        .iter()
        .map(|g| {
            let of: Vec<&TempoTurn> = turns
                .iter()
                .filter(|t| t.calls().map(group_name) == Some(*g))
                .collect();
            CallGroup {
                calls: g.to_string(),
                turns: of.len(),
                first_word_ms: stat(of.iter().map(|t| t.first_word_ms())),
            }
        })
        .collect();
    let immediate = turns.iter().filter(|t| t.immediate()).count();
    let tools: Vec<&TempoTurn> = turns.iter().filter(|t| t.used_tools()).collect();
    Summary {
        turns: turns.len(),
        immediate,
        immediate_share: (!turns.is_empty()).then(|| immediate as f64 / turns.len() as f64),
        first_word_ms: stat(turns.iter().map(|t| t.first_word_ms())),
        with_tools: tools.len(),
        first_word_with_tools_ms: stat(tools.iter().map(|t| t.first_word_ms())),
        by_calls,
        context_tokens: turns
            .last()
            .and_then(|t| t.tempo.as_ref())
            .and_then(|t| t.context_tokens),
    }
}

/// `1.23` (seconds) or `–`.
pub fn secs(ms: Option<u64>) -> String {
    ms.map(|ms| format!("{:.2}", ms as f64 / 1000.0))
        .unwrap_or_else(|| "–".into())
}

/// `31.2k` or `–`.
pub fn ktokens(t: Option<u64>) -> String {
    t.map(|t| format!("{:.1}k", t as f64 / 1000.0))
        .unwrap_or_else(|| "–".into())
}

/// `56 %` or `–`.
pub fn percent(share: Option<f64>) -> String {
    share
        .map(|s| format!("{:.0} %", s * 100.0))
        .unwrap_or_else(|| "–".into())
}

fn clock(ts_ms: u64) -> String {
    if ts_ms == 0 {
        // bench turns carry no time of their own (the run has one)
        return "–".into();
    }
    Local
        .timestamp_millis_opt(ts_ms as i64)
        .single()
        .map(|t| t.format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "?".into())
}

/// A tool name for the table: the core's own without prefix (`now`), others as `server:tool`.
pub fn tool_label(name: &str) -> String {
    match name.strip_prefix("mcp__") {
        Some(rest) => match rest.split_once("__") {
            Some(("archentic", tool)) => tool.to_string(),
            Some((server, tool)) => format!("{server}:{tool}"),
            None => rest.to_string(),
        },
        None => name.to_string(),
    }
}

/// `now 0.01, WebSearch 1.80` or `–`.
pub fn tools_text(tempo: Option<&TurnTempo>) -> String {
    let Some(t) = tempo.filter(|t| !t.tools_before_text.is_empty()) else {
        return "–".into();
    };
    t.tools_before_text
        .iter()
        .map(|x| format!("{} {}", tool_label(&x.tool), secs(x.ms)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The table for the terminal: one row per turn, then the medians per model-call count and the
/// share of turns answered at once.
pub fn table(turns: &[TempoTurn]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<14}  {:>5}  {:>5}  {:>5}  {:>5}  {:>7}  {:<34}  {}\n",
        "Zeit", "Wort", "Ton", "stt", "Aufr.", "Kontext", "Werkzeuge vor dem ersten Wort", "Frage"
    ));
    for t in turns {
        let calls = t
            .calls()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "–".into());
        out.push_str(&format!(
            "{:<14}  {:>5}  {:>5}  {:>5}  {:>5}  {:>7}  {:<34}  {}\n",
            clock(t.ts_ms),
            secs(t.first_word_ms()),
            secs(t.voice.as_ref().and_then(|v| v.to_first_sound_ms)),
            secs(t.voice.as_ref().map(|v| v.stt_ms)),
            calls,
            ktokens(t.tempo.as_ref().and_then(|x| x.context_tokens)),
            short(&tools_text(t.tempo.as_ref()), 34),
            short(&t.text, 40),
        ));
    }
    out.push_str(&summary_text(&summary(turns)));
    out
}

/// The lines under the table.
pub fn summary_text(s: &Summary) -> String {
    let mut out = String::new();
    out.push_str("Erstes Wort je Zahl der Modellaufrufe davor (Median · Maximum):\n");
    for g in &s.by_calls {
        let label = if g.calls == "1" {
            "1 (sofort)".to_string()
        } else {
            g.calls.clone()
        };
        out.push_str(&format!(
            "  {:<10}  {:>3} {:<6}  {:>5} · {:>5} s\n",
            label,
            g.turns,
            if g.turns == 1 { "Runde" } else { "Runden" },
            secs(g.first_word_ms.median),
            secs(g.first_word_ms.max),
        ));
    }
    let rounds = |n: usize| if n == 1 { "Runde" } else { "Runden" };
    out.push_str(&format!(
        "Sofort gesprochen: {} von {} {} ({}) · erstes Wort im Median {} s · mit Werkzeug {} s \
         ({} {})\n",
        s.immediate,
        s.turns,
        rounds(s.turns),
        percent(s.immediate_share),
        secs(s.first_word_ms.median),
        secs(s.first_word_with_tools_ms.median),
        s.with_tools,
        rounds(s.with_tools),
    ));
    out.push_str(
        "Sekunden. Wort = erstes Wort der Antwort (gesprochen: ab Loslassen der Taste, getippt: ab \
         Eingang beim Kern), Ton = erster Ton, stt = Spracherkennung, Aufr. = Modellaufrufe bis \
         zum ersten Wort, Kontext = Tokens des letzten Modellaufrufs\n",
    );
    out
}

/// What `archyctl tempo --json` prints.
#[derive(Debug, Serialize)]
pub struct JsonReport<'a> {
    pub path: String,
    pub turns: &'a [TempoTurn],
    pub summary: Summary,
    pub skipped: usize,
}

// ---------------------------------------------------------------------------------------------
// Bench

/// One question of a bench run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchTurn {
    /// `tempo#3`: check id and number of the ask.
    pub ask: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// The core's measurement: `ask` received → first text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_text_ms: Option<u64>,
    pub total_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// The ask passed (answer there, no error; the bench has no other expectations).
    pub ok: bool,
    /// From `timings.jsonl`, if the thinker reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<TurnTempo>,
}

impl BenchTurn {
    fn as_turn(&self) -> TempoTurn {
        TempoTurn {
            turn_id: self.turn_id.clone().unwrap_or_default(),
            text: self.text.clone(),
            turn: Some(Timings {
                to_thinker_ms: None,
                first_text_ms: self.first_text_ms,
                total_ms: self.total_ms,
            }),
            tempo: self.tempo.clone(),
            ..Default::default()
        }
    }
}

/// The numbers a bench run is compared by.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchSummary {
    pub turns: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_text_ms: Option<u64>,
    /// Median over the questions that used a tool (the contract's target: at most 2.5 s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_text_with_tools_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub immediate_share: Option<f64>,
    /// First model call of the first question: the context of a fresh session (if `fresh`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// One line of `tempo-bench.jsonl`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchRun {
    /// Local time, RFC 3339.
    pub ts: String,
    /// `test` or `live`.
    pub instance: String,
    /// Free text from `--label`, e.g. „vorher“.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The run began with a fresh session (the test instance was reset).
    pub fresh: bool,
    /// `git describe` of the repository, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub turns: Vec<BenchTurn>,
    pub summary: BenchSummary,
}

impl BenchRun {
    pub fn new(instance: &str, label: Option<String>, fresh: bool, turns: Vec<BenchTurn>) -> Self {
        let summary = bench_summary(&turns, fresh);
        BenchRun {
            ts: Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            instance: instance.into(),
            label,
            fresh,
            version: None,
            turns,
            summary,
        }
    }

    /// The questions as turns, for [`table`].
    pub fn as_turns(&self) -> Vec<TempoTurn> {
        self.turns.iter().map(BenchTurn::as_turn).collect()
    }
}

pub fn bench_summary(turns: &[BenchTurn], fresh: bool) -> BenchSummary {
    let as_turns: Vec<TempoTurn> = turns.iter().map(BenchTurn::as_turn).collect();
    let s = summary(&as_turns);
    let costs: Vec<f64> = turns.iter().filter_map(|t| t.cost_usd).collect();
    BenchSummary {
        turns: turns.len(),
        first_text_ms: s.first_word_ms.median,
        first_text_with_tools_ms: s.first_word_with_tools_ms.median,
        immediate_share: s.immediate_share,
        fresh_context_tokens: fresh
            .then(|| turns.first())
            .flatten()
            .and_then(|t| t.tempo.as_ref())
            .and_then(|t| t.first_call_tokens),
        cost_usd: (!costs.is_empty()).then(|| costs.iter().sum()),
    }
}

/// `<data dir>/tempo-bench.jsonl`.
pub fn bench_path(data_dir: &Path) -> PathBuf {
    data_dir.join(BENCH_FILE)
}

/// The bench runs written so far (unreadable lines are left out).
pub fn read_bench(path: &Path) -> Vec<BenchRun> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect()
}

pub fn append_bench(path: &Path, run: &BenchRun) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    writeln!(f, "{}", serde_json::to_string(run)?)?;
    Ok(())
}

/// Put the tempo of each question from the turns of `timings.jsonl` (by turn id).
pub fn attach_tempo(bench: &mut [BenchTurn], turns: &[TempoTurn]) {
    for b in bench.iter_mut() {
        if let Some(id) = &b.turn_id
            && let Some(t) = turns.iter().find(|t| &t.turn_id == id)
        {
            b.tempo = t.tempo.clone();
        }
    }
}

fn arrow<T>(before: Option<T>, now: Option<T>, f: impl Fn(T) -> String) -> String {
    let show = |v: Option<T>| v.map(&f).unwrap_or_else(|| "–".into());
    format!("{} → {}", show(before), show(now))
}

/// The comparison of a bench run with the one before (questions matched by their text).
pub fn compare(before: &BenchRun, now: &BenchRun) -> String {
    let mut out = format!(
        "Vergleich mit dem Lauf vom {}{}{}:\n",
        before.ts,
        before
            .label
            .as_deref()
            .map(|l| format!(" („{l}“)"))
            .unwrap_or_default(),
        if before.instance != now.instance {
            format!(" (Instanz {})", before.instance)
        } else {
            String::new()
        },
    );
    out.push_str(&format!(
        "  {:<40}  {:<16}  {}\n",
        "Frage", "erstes Wort (s)", "Aufrufe"
    ));
    for t in &now.turns {
        let old = before.turns.iter().find(|b| b.text == t.text);
        out.push_str(&format!(
            "  {:<40}  {:<16}  {}\n",
            short(&t.text, 40),
            arrow(
                old.and_then(|o| o.first_text_ms),
                t.first_text_ms,
                |v| secs(Some(v))
            ),
            arrow(
                old.and_then(|o| o.tempo.as_ref().map(|x| x.model_calls_before_text)),
                t.tempo.as_ref().map(|x| x.model_calls_before_text),
                |v| v.to_string()
            ),
        ));
    }
    let (b, n) = (&before.summary, &now.summary);
    let line = |label: &str, value: String| format!("  {label:<40}  {value}\n");
    out.push_str(&line(
        "Median erstes Wort (s)",
        arrow(b.first_text_ms, n.first_text_ms, |v| secs(Some(v))),
    ));
    out.push_str(&line(
        "Median erstes Wort mit Werkzeug (s)",
        arrow(
            b.first_text_with_tools_ms,
            n.first_text_with_tools_ms,
            |v| secs(Some(v)),
        ),
    ));
    out.push_str(&line(
        "sofort gesprochen",
        arrow(b.immediate_share, n.immediate_share, |v| percent(Some(v))),
    ));
    out.push_str(&line(
        "Kontext einer frischen Sitzung (Tokens)",
        arrow(b.fresh_context_tokens, n.fresh_context_tokens, |v| {
            ktokens(Some(v))
        }),
    ));
    out.push_str(&line(
        "Kosten ($)",
        arrow(b.cost_usd, n.cost_usd, |v| format!("{v:.2}")),
    ));
    out
}

/// The lines of the bench run for the terminal: table, summary, target.
pub fn bench_text(run: &BenchRun) -> String {
    let mut out = table(&run.as_turns());
    let s = &run.summary;
    out.push_str(&format!(
        "Kontext einer frischen Sitzung: {} Tokens{} · Kosten {}\n",
        ktokens(s.fresh_context_tokens),
        if run.fresh {
            ""
        } else {
            " (keine frische Sitzung: --keep-state)"
        },
        s.cost_usd
            .map(|c| format!("{c:.4} $"))
            .unwrap_or_else(|| "? $".into()),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ToolTiming;

    // a spoken turn (voice line first, its tempo in a line of its own), a typed one, an old voice
    // line without tempo, a broken line
    const SAMPLE: &str = r#"
{"ts_ms":1796070559000,"turn_id":"t1","source":"voice","text":"Wie spät ist es?","timings":{"stt_ms":200,"to_text_ms":260,"to_first_text_ms":1400,"to_first_sound_ms":1900,"tts_first_chunk_ms":350}}
{"ts_ms":1796070559100,"turn_id":"t1","source":"voice","text":"Wie spät ist es?","tempo":{"model_calls_before_text":1,"model_calls":1,"tools_before_text":[],"tools":0,"first_text_ms":1100,"total_ms":1500,"context_tokens":31000,"first_call_tokens":31000},"turn":{"to_thinker_ms":1,"first_text_ms":1120,"total_ms":1510},"session_id":"s1"}
{"ts_ms":1796070600000,"turn_id":"t2","source":"text","text":"Wie wird das Wetter morgen?","tempo":{"model_calls_before_text":3,"model_calls":4,"tools_before_text":[{"tool":"mcp__archentic__now","ms":12},{"tool":"WebSearch","ms":1800}],"tools":3,"first_text_ms":5000,"total_ms":7000,"context_tokens":33000,"first_call_tokens":31500},"turn":{"to_thinker_ms":1,"first_text_ms":5050,"total_ms":7050},"session_id":"s1"}
{"ts_ms":1796070000000,"turn_id":"t0","text":"alt","timings":{"stt_ms":100,"to_text_ms":150,"to_first_text_ms":900,"to_first_sound_ms":1300,"tts_first_chunk_ms":300}}
kaputt
{"ts_ms":1796070700000,"turn_id":"t3","source":"check","text":"Stell das Theme auf hell.","tempo":{"model_calls_before_text":2,"model_calls":3,"tools_before_text":[{"tool":"mcp__archentic__desktop_theme_set"}],"tools":1,"first_text_ms":2900,"total_ms":4000,"context_tokens":34000},"turn":{"to_thinker_ms":1,"first_text_ms":3000,"total_ms":4100},"session_id":"s1"}
"#;

    #[test]
    fn merges_lines_and_keeps_turns_with_tempo() {
        let (turns, skipped) = parse(SAMPLE);
        assert_eq!(skipped, 1);
        assert_eq!(
            turns.iter().map(|t| t.turn_id.as_str()).collect::<Vec<_>>(),
            ["t1", "t2", "t3"]
        );
        let t1 = &turns[0];
        assert_eq!(t1.voice.as_ref().unwrap().to_first_sound_ms, Some(1900));
        assert_eq!(t1.calls(), Some(1));
        // spoken: the first word counts from releasing the key
        assert_eq!(t1.first_word_ms(), Some(1400));
        // typed: from the core receiving the question
        assert_eq!(turns[1].first_word_ms(), Some(5050));
        assert!(t1.immediate() && !turns[1].immediate());
        assert!(!t1.used_tools() && turns[1].used_tools());
    }

    #[test]
    fn summary_by_model_calls() {
        let (turns, _) = parse(SAMPLE);
        let s = summary(&turns);
        assert_eq!(s.turns, 3);
        assert_eq!(s.immediate, 1);
        assert!((s.immediate_share.unwrap() - 1.0 / 3.0).abs() < 1e-9);
        let counts: Vec<(&str, usize)> = s
            .by_calls
            .iter()
            .map(|g| (g.calls.as_str(), g.turns))
            .collect();
        assert_eq!(counts, [("1", 1), ("2", 1), ("3", 1), ("4+", 0)]);
        assert_eq!(s.by_calls[2].first_word_ms.median, Some(5050));
        assert_eq!(s.with_tools, 2);
        assert_eq!(s.first_word_with_tools_ms.median, Some(4025));
        assert_eq!(s.first_word_ms.median, Some(3000));
        assert_eq!(s.context_tokens, Some(34000));
    }

    #[test]
    fn table_rows_and_tool_names() {
        let (turns, _) = parse(SAMPLE);
        let t = table(&turns);
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("Zeit"), "{t}");
        assert!(
            lines[1].contains(" 1.40   1.90   0.20      1    31.0k  –"),
            "{t}"
        );
        assert!(lines[2].contains("now 0.01, WebSearch 1.80"), "{t}");
        assert!(lines[3].contains("desktop_theme_set –"), "{t}");
        assert!(t.contains("1 (sofort)"), "{t}");
        assert!(
            t.contains("Sofort gesprochen: 1 von 3 Runden (33 %)"),
            "{t}"
        );
        assert_eq!(
            tool_label("mcp__claude_ai_Docs__read"),
            "claude_ai_Docs:read"
        );
        assert_eq!(tool_label("Bash"), "Bash");
    }

    #[test]
    fn last_n_and_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("timings.jsonl");
        let err = read_last(&p, 5).unwrap_err().to_string();
        assert!(err.contains("noch keine Messwerte"), "{err}");
        std::fs::write(&p, SAMPLE).unwrap();
        let (turns, _) = read_last(&p, 2).unwrap();
        assert_eq!(turns[0].turn_id, "t2");
        assert_eq!(read_last(&p, 0).unwrap().0.len(), 3);
    }

    fn bench_turn(text: &str, first: u64, calls: u32, tools: u32, cost: f64) -> BenchTurn {
        BenchTurn {
            ask: "tempo#1".into(),
            text: text.into(),
            turn_id: Some(format!("id-{text}")),
            first_text_ms: Some(first),
            total_ms: first + 1000,
            cost_usd: Some(cost),
            ok: true,
            tempo: Some(TurnTempo {
                model_calls_before_text: calls,
                model_calls: calls,
                tools_before_text: (1..calls)
                    .map(|_| ToolTiming {
                        tool: "Bash".into(),
                        ms: Some(100),
                    })
                    .collect(),
                tools,
                first_text_ms: Some(first),
                total_ms: first + 1000,
                context_tokens: Some(40_000),
                first_call_tokens: Some(30_000 + first),
            }),
        }
    }

    #[test]
    fn bench_records_and_comparison() {
        let dir = tempfile::tempdir().unwrap();
        let path = bench_path(dir.path());
        assert!(read_bench(&path).is_empty());
        let before = BenchRun::new(
            "test",
            Some("vorher".into()),
            true,
            vec![
                bench_turn("Wie spät ist es?", 1400, 1, 0, 0.01),
                bench_turn("Wie wird das Wetter morgen?", 5000, 3, 2, 0.05),
            ],
        );
        assert_eq!(before.summary.fresh_context_tokens, Some(31_400));
        assert_eq!(before.summary.first_text_with_tools_ms, Some(5000));
        assert_eq!(before.summary.immediate_share, Some(0.5));
        assert!((before.summary.cost_usd.unwrap() - 0.06).abs() < 1e-9);
        append_bench(&path, &before).unwrap();
        let now = BenchRun::new(
            "test",
            None,
            false,
            vec![
                bench_turn("Wie spät ist es?", 1100, 1, 0, 0.01),
                bench_turn("Wie wird das Wetter morgen?", 2000, 1, 2, 0.04),
                bench_turn("Neu", 900, 1, 0, 0.01),
            ],
        );
        // not fresh (--keep-state): no fresh context
        assert_eq!(now.summary.fresh_context_tokens, None);
        append_bench(&path, &now).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, b"kaputt\n"))
            .unwrap();
        let runs = read_bench(&path);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0], before);
        let c = compare(&runs[0], &runs[1]);
        assert!(c.contains("(„vorher“)"), "{c}");
        assert!(c.contains("Wie wird das Wetter morgen?"), "{c}");
        assert!(c.contains("5.00 → 2.00"), "{c}");
        assert!(c.contains("3 → 1"), "{c}");
        assert!(c.contains("Neu") && c.contains("– → 0.90"), "{c}");
        assert!(c.contains("50 % → 100 %"), "{c}");
        assert!(c.contains("31.4k → –"), "{c}");
        let text = bench_text(&runs[1]);
        assert!(text.contains("keine frische Sitzung"), "{text}");
    }

    #[test]
    fn tempo_is_attached_by_turn_id() {
        let (turns, _) = parse(SAMPLE);
        let mut bench = vec![
            BenchTurn {
                turn_id: Some("t2".into()),
                ..Default::default()
            },
            BenchTurn {
                turn_id: Some("missing".into()),
                ..Default::default()
            },
        ];
        attach_tempo(&mut bench, &turns);
        assert_eq!(bench[0].tempo.as_ref().unwrap().model_calls_before_text, 3);
        assert!(bench[1].tempo.is_none());
    }
}
