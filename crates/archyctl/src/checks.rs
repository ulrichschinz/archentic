//! Test requests (`checks/<ID>.toml`): parsing, evaluating expectations, recording results.
//!
//! The file format is described in `checks/README.md`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use protocol::{Event, Source, Timings, VoiceTimings};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::conn::Conn;
use crate::instance::Instance;
use crate::turn::{self, Progress, TurnOptions, TurnOutcome};

/// Default time a single ask may take before archyctl gives up.
pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;

/// Spoken checks: how similar the understood text must be to the question (0…1), unless the
/// check file sets `min_similarity`.
pub const DEFAULT_MIN_SIMILARITY: f64 = 0.85;

/// One check file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckFile {
    /// Id, e.g. `E1`. Must match the file name.
    pub id: String,
    pub title: String,
    /// Plan step from which on this check is expected to pass.
    #[serde(default)]
    pub from_step: Option<u32>,
    /// How the asks are tagged (default `check`).
    #[serde(default = "default_source")]
    pub source: Source,
    /// Free text: what is being tested, caveats.
    #[serde(default)]
    pub note: Option<String>,
    /// Defaults for every ask in this file (an ask's own values win).
    #[serde(default)]
    pub max_first_text_ms: Option<u64>,
    #[serde(default)]
    pub max_total_ms: Option<u64>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub max_release_to_first_text_ms: Option<u64>,
    #[serde(default)]
    pub max_release_to_first_sound_ms: Option<u64>,
    #[serde(default)]
    pub min_similarity: Option<f64>,
    /// Every ask of this file is tried by a person, not in automatic runs (see `AskSpec::manual`).
    #[serde(default)]
    pub manual: bool,
    /// Stufe 0: the check needs real snapshots (R1 brings a file back from one). The test
    /// instance takes none (`snapshots = false`), so a run against it skips the file; it runs
    /// with `archyctl check --live`.
    #[serde(default)]
    pub needs_snapshots: bool,
    #[serde(rename = "ask")]
    pub asks: Vec<AskSpec>,
}

fn default_source() -> Source {
    Source::Check
}

/// One request inside a check file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskSpec {
    /// What the person says (German).
    pub text: String,
    /// At least one of these regexes must match the answer (case-insensitive).
    #[serde(default)]
    pub expect_any: Vec<String>,
    /// Every one of these regexes must match the answer (case-insensitive).
    #[serde(default)]
    pub expect_all: Vec<String>,
    /// None of these regexes may match the answer (case-insensitive).
    #[serde(default)]
    pub expect_none: Vec<String>,
    /// Upper bound for "ask received → first text", in milliseconds (core's measurement).
    #[serde(default)]
    pub max_first_text_ms: Option<u64>,
    /// Upper bound for "ask received → done", in milliseconds (core's measurement).
    #[serde(default)]
    pub max_total_ms: Option<u64>,
    /// archyctl gives up (and sends `cancel`) after this long.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Spoken checks only (`--audio`): upper bound for "talk key released → first text of the
    /// answer", in milliseconds (core's measurement, `timed.to_first_text_ms`).
    #[serde(default)]
    pub max_release_to_first_text_ms: Option<u64>,
    /// Spoken checks only: upper bound for "released → first sound" (`timed.to_first_sound_ms`).
    #[serde(default)]
    pub max_release_to_first_sound_ms: Option<u64>,
    /// Spoken checks only: minimum similarity (0…1) of the understood text to `text`.
    #[serde(default)]
    pub min_similarity: Option<f64>,
    /// Free text: why these expectations.
    #[serde(default)]
    pub note: Option<String>,
    /// Shell command (bash) run before the ask; if it fails, the ask is not sent.
    #[serde(default)]
    pub setup: Option<String>,
    /// Shell command run after the turn: exit 0 = the result on the system is right.
    #[serde(default)]
    pub verify: Option<String>,
    /// Shell command run last, always (also after a failed setup, turn or verify).
    #[serde(default)]
    pub restore: Option<String>,
    /// How to answer a `confirm_request` of the turn. Without it no confirmation is expected:
    /// one that comes anyway is answered no and fails the ask. With it, a missing one fails too.
    #[serde(default)]
    pub confirm: Option<ConfirmChoice>,
    /// A change of this turn must have been preceded by a snapshot (an `action_logged` entry of
    /// the turn with `snapshots`). Against an instance without snapshots (the test instance,
    /// `snapshots = false`): the guardian must have classed an allowed call of the turn as a
    /// change (risk `change`, `final`, `outside` or `grey`), the point where it would take one.
    #[serde(default)]
    pub expect_snapshot: bool,
    /// The turn only reads: no snapshot may have been taken (without snapshots: no allowed call
    /// of the turn the guardian classed as a change).
    #[serde(default)]
    pub expect_no_snapshot: bool,
    /// Each regex must match an allowed tool call of the turn, written `<tool> <input JSON>`
    /// (case-insensitive), e.g. `^mcp__archentic__action_log` or `^Bash .*nvidia-smi`.
    #[serde(default)]
    pub expect_tool: Vec<String>,
    /// Tempo part B (check T1): the turn used a tool, and text of the answer (the short sentence
    /// saying what she does) came before the first one. archyctl sees it in the order of the
    /// turn's events: the first `say` before the first `working` (the core sends `working` when
    /// the thinker reports a tool call, before the tool runs). Equivalent to
    /// `timings.tools_before_text` being empty once the core reports it (tempo part A).
    #[serde(default)]
    pub expect_text_before_tool: bool,
    /// A person tries this ask by hand (e.g. setting up a printer for real): automatic runs skip
    /// it and list it as skipped, unless `archyctl check --manual`.
    #[serde(default)]
    pub manual: bool,
    /// Instead of sending `text`: click possibility `click` (1-based, the number on the card) of
    /// the choice on the stage with `archyctl stage choose <click>` and check the turn the core
    /// starts for it (`Ich nehme Nummer <click>: …`). `text` then only describes the ask.
    #[serde(default)]
    pub click: Option<u32>,
    /// What the TTS voice says for the recording of this ask (`scripts/make-check-audio.sh`),
    /// when `text` does not sound right read aloud (digits: "4711" → "siebenundvierzig elf").
    /// STT must still hear `text`. archyctl itself does not use it.
    #[serde(default)]
    pub spoken: Option<String>,
    /// Step 7: send nothing. Only the commands (`setup`, `verify`, `restore`), a `restart` and
    /// the wait for a notice run; `text` describes the step (e.g. "Nachts: Dream-Lauf").
    #[serde(default)]
    pub no_turn: bool,
    /// Step 7: restart these systemd user units after `setup` and before the ask (e.g.
    /// `["archentic-core", "archentic-thinker-claude"]`), then wait until the core answers again
    /// and, if a thinker unit is among them, a thinker is connected.
    #[serde(default)]
    pub restart: Vec<String>,
    /// Step 7: after the turn and `verify`, wait for a `notice` until at most this many seconds
    /// after the ask was sent (the first one that matches `expect_notice` ends the wait).
    #[serde(default)]
    pub wait_for_notice: Option<f64>,
    /// Every regex must match the notice's text (case-insensitive); notices that do not match
    /// are recorded and the wait goes on.
    #[serde(default)]
    pub expect_notice: Vec<String>,
    /// The notice must come at least this many seconds after the ask was sent.
    #[serde(default)]
    pub notice_after_s: Option<f64>,
    /// The notice must come at most this many seconds after the ask was sent.
    #[serde(default)]
    pub notice_before_s: Option<f64>,
    /// The notice must come after the `done` of this ask's turn (tact: not into a running turn).
    #[serde(default)]
    pub notice_after_done: bool,
    /// Shell command run after the wait for the notice (exit 0 = right), e.g. the state of the
    /// request after its background run. `$ARCHENTIC_CHECK_NOTICE` is the notice's text.
    #[serde(default)]
    pub verify_notice: Option<String>,
    /// Step 7b: the notice must have this `kind` (e.g. `limit`, a limit Archy ran into).
    #[serde(default)]
    pub expect_notice_kind: Option<String>,
    /// Step 7b: only notices of a request count (`request_id` set), e.g. the reports of
    /// background runs, not a limit or a reminder of nothing in particular.
    #[serde(default)]
    pub expect_notice_request: bool,
    /// Step 7b: wait until this many notices match (default 1), from different requests (notices
    /// without a request count by their id), e.g. 2 for two background runs that each report.
    #[serde(default)]
    pub notice_count: Option<u32>,
    /// Step 7b: the notice window starts when ask N (1-based, this one or an earlier one of the
    /// same file) was sent, not this ask: notices that came during the asks in between count too,
    /// and `wait_for_notice`, `notice_after_s` and `notice_before_s` count from there.
    #[serde(default)]
    pub notice_since_ask: Option<usize>,
}

/// `confirm = "yes"` or `"no"` in a check file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmChoice {
    Yes,
    No,
}

/// An ask with its file defaults applied and its regexes compiled.
#[derive(Debug, Clone)]
pub struct PreparedAsk {
    pub text: String,
    pub expect_any: Vec<Regex>,
    pub expect_all: Vec<Regex>,
    pub expect_none: Vec<Regex>,
    pub max_first_text_ms: Option<u64>,
    pub max_total_ms: Option<u64>,
    pub timeout_ms: u64,
    pub max_release_to_first_text_ms: Option<u64>,
    pub max_release_to_first_sound_ms: Option<u64>,
    pub min_similarity: f64,
    pub setup: Option<String>,
    pub verify: Option<String>,
    pub restore: Option<String>,
    pub confirm: Option<ConfirmChoice>,
    pub expect_snapshot: bool,
    pub expect_no_snapshot: bool,
    pub expect_tool: Vec<Regex>,
    /// A tool was used, and text came before the first one (tempo part B).
    pub expect_text_before_tool: bool,
    /// Skipped in automatic runs (`manual = true` in the ask or the file).
    pub manual: bool,
    /// Click this possibility (1-based) on the stage instead of sending `text`.
    pub click: Option<u32>,
    /// Send nothing, only run the commands, the restart and the wait (step 7).
    pub no_turn: bool,
    /// Units to restart before the ask (step 7).
    pub restart: Vec<String>,
    /// Wait for a notice after the turn (step 7).
    pub notice: Option<NoticeSpec>,
}

/// What an ask expects of a `notice` (step 7).
#[derive(Debug, Clone)]
pub struct NoticeSpec {
    /// Wait until at most this long after the ask was sent.
    pub wait: Duration,
    pub expect: Vec<Regex>,
    pub after_s: Option<f64>,
    pub before_s: Option<f64>,
    pub after_done: bool,
    pub verify: Option<String>,
    /// The `kind` the notice must have (step 7b).
    pub kind: Option<String>,
    /// Only notices with a `request_id` count (step 7b).
    pub of_request: bool,
    /// How many matching notices (of different requests) end the wait (step 7b, default 1).
    pub count: usize,
    /// The window starts when this ask (1-based) was sent (step 7b); `None`: this ask.
    pub since_ask: Option<usize>,
}

/// Most possibilities a `choice` card has (step 6 contract), so the most a `click` can choose.
pub const MAX_CHOICES: u32 = 6;

/// Most notices an ask can wait for (`notice_count`, step 7b; the core runs at most 8 background
/// runs at once).
pub const MAX_NOTICE_COUNT: u32 = 20;

/// A parsed and validated check file.
#[derive(Debug, Clone)]
pub struct Check {
    pub id: String,
    pub title: String,
    pub from_step: Option<u32>,
    pub source: Source,
    pub asks: Vec<PreparedAsk>,
    /// Needs real snapshots: skipped when the target instance takes none (Stufe 0).
    pub needs_snapshots: bool,
    /// The file it was loaded from (spoken questions live next to it in `audio/`).
    pub path: Option<PathBuf>,
}

fn non_empty(cmd: &Option<String>) -> Option<String> {
    cmd.as_ref().filter(|c| !c.trim().is_empty()).cloned()
}

fn compile(patterns: &[String], what: &str, n: usize) -> Result<Vec<Regex>> {
    patterns
        .iter()
        .map(|p| {
            RegexBuilder::new(p)
                .case_insensitive(true)
                .build()
                .with_context(|| format!("ask #{n}: invalid regex in {what}: {p:?}"))
        })
        .collect()
}

/// The notice part of an ask, checked for sense.
fn notice_spec(a: &AskSpec, n: usize) -> Result<Option<NoticeSpec>> {
    let Some(wait) = a.wait_for_notice else {
        if !a.expect_notice.is_empty()
            || a.notice_after_s.is_some()
            || a.notice_before_s.is_some()
            || a.notice_after_done
            || a.verify_notice.is_some()
            || a.expect_notice_kind.is_some()
            || a.expect_notice_request
            || a.notice_count.is_some()
            || a.notice_since_ask.is_some()
        {
            bail!(
                "ask #{n}: expect_notice, expect_notice_kind, expect_notice_request, notice_count, \
                 notice_since_ask, \
                 notice_after_s, notice_before_s, notice_after_done and verify_notice need \
                 wait_for_notice"
            );
        }
        return Ok(None);
    };
    if !(wait.is_finite() && wait > 0.0 && wait <= 24.0 * 3600.0) {
        bail!("ask #{n}: wait_for_notice {wait} is not between 0 and 86400 seconds");
    }
    for (key, v) in [
        ("notice_after_s", a.notice_after_s),
        ("notice_before_s", a.notice_before_s),
    ] {
        if let Some(v) = v
            && !(v.is_finite() && (0.0..=wait).contains(&v))
        {
            bail!("ask #{n}: {key} {v} is not between 0 and wait_for_notice {wait}");
        }
    }
    if let (Some(lo), Some(hi)) = (a.notice_after_s, a.notice_before_s)
        && lo > hi
    {
        bail!("ask #{n}: notice_after_s {lo} is later than notice_before_s {hi}");
    }
    let count = a.notice_count.unwrap_or(1);
    if !(1..=MAX_NOTICE_COUNT).contains(&count) {
        bail!("ask #{n}: notice_count {count} is not between 1 and {MAX_NOTICE_COUNT}");
    }
    if let Some(k) = a.notice_since_ask
        && !(1..=n).contains(&k)
    {
        bail!("ask #{n}: notice_since_ask {k} is not this ask or an earlier one (1 to {n})");
    }
    if let Some(kind) = &a.expect_notice_kind
        && kind.trim().is_empty()
    {
        bail!("ask #{n}: expect_notice_kind is empty");
    }
    Ok(Some(NoticeSpec {
        wait: Duration::from_secs_f64(wait),
        expect: compile(&a.expect_notice, "expect_notice", n)?,
        after_s: a.notice_after_s,
        before_s: a.notice_before_s,
        after_done: a.notice_after_done,
        verify: non_empty(&a.verify_notice),
        kind: a.expect_notice_kind.as_ref().map(|k| k.trim().to_string()),
        of_request: a.expect_notice_request,
        count: count as usize,
        since_ask: a.notice_since_ask,
    }))
}

/// A unit name for `restart`: plain characters only (it goes into a shell command).
fn valid_unit(u: &str) -> bool {
    !u.is_empty()
        && !u.starts_with('-')
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._-".contains(c))
}

/// `no_turn` and `restart` combinations that cannot mean anything.
fn validate_step7(a: &AskSpec, n: usize) -> Result<()> {
    if let Some(u) = a.restart.iter().find(|u| !valid_unit(u)) {
        bail!("ask #{n}: restart: {u:?} is not a unit name");
    }
    if !a.no_turn {
        return Ok(());
    }
    let answer_keys = [
        ("expect_any", !a.expect_any.is_empty()),
        ("expect_all", !a.expect_all.is_empty()),
        ("expect_none", !a.expect_none.is_empty()),
        ("expect_tool", !a.expect_tool.is_empty()),
        ("expect_text_before_tool", a.expect_text_before_tool),
        ("expect_snapshot", a.expect_snapshot),
        ("expect_no_snapshot", a.expect_no_snapshot),
        ("confirm", a.confirm.is_some()),
        ("click", a.click.is_some()),
        ("notice_after_done", a.notice_after_done),
        ("max_first_text_ms", a.max_first_text_ms.is_some()),
        ("max_total_ms", a.max_total_ms.is_some()),
        (
            "max_release_to_first_text_ms",
            a.max_release_to_first_text_ms.is_some(),
        ),
        (
            "max_release_to_first_sound_ms",
            a.max_release_to_first_sound_ms.is_some(),
        ),
        ("min_similarity", a.min_similarity.is_some()),
    ];
    if let Some((key, _)) = answer_keys.iter().find(|(_, set)| *set) {
        bail!("ask #{n}: {key} needs a turn, but no_turn is set");
    }
    Ok(())
}

impl Check {
    /// Parse a check file's text. `expected_id` (from the file name) must match `id` if given.
    pub fn parse(text: &str, expected_id: Option<&str>) -> Result<Self> {
        let file: CheckFile = toml::from_str(text).context("invalid check file")?;
        if let Some(exp) = expected_id
            && !exp.eq_ignore_ascii_case(&file.id)
        {
            bail!("id {:?} does not match file name {exp:?}", file.id);
        }
        if file.asks.is_empty() {
            bail!("check {} has no [[ask]] entries", file.id);
        }
        let mut asks = Vec::with_capacity(file.asks.len());
        for (i, a) in file.asks.iter().enumerate() {
            let n = i + 1;
            if a.text.trim().is_empty() {
                bail!("ask #{n}: empty text");
            }
            asks.push(PreparedAsk {
                text: a.text.clone(),
                expect_any: compile(&a.expect_any, "expect_any", n)?,
                expect_all: compile(&a.expect_all, "expect_all", n)?,
                expect_none: compile(&a.expect_none, "expect_none", n)?,
                max_first_text_ms: a.max_first_text_ms.or(file.max_first_text_ms),
                max_total_ms: a.max_total_ms.or(file.max_total_ms),
                timeout_ms: a
                    .timeout_ms
                    .or(file.timeout_ms)
                    .unwrap_or(DEFAULT_TIMEOUT_MS),
                max_release_to_first_text_ms: a
                    .max_release_to_first_text_ms
                    .or(file.max_release_to_first_text_ms),
                max_release_to_first_sound_ms: a
                    .max_release_to_first_sound_ms
                    .or(file.max_release_to_first_sound_ms),
                min_similarity: a
                    .min_similarity
                    .or(file.min_similarity)
                    .unwrap_or(DEFAULT_MIN_SIMILARITY),
                setup: non_empty(&a.setup),
                verify: non_empty(&a.verify),
                restore: non_empty(&a.restore),
                confirm: a.confirm,
                expect_snapshot: a.expect_snapshot,
                expect_no_snapshot: a.expect_no_snapshot,
                expect_tool: compile(&a.expect_tool, "expect_tool", n)?,
                expect_text_before_tool: a.expect_text_before_tool,
                manual: a.manual || file.manual,
                click: a.click,
                no_turn: a.no_turn,
                restart: a.restart.clone(),
                notice: notice_spec(a, n)?,
            });
            validate_step7(a, n)?;
            if let Some(k) = a.click
                && !(1..=MAX_CHOICES).contains(&k)
            {
                bail!("ask #{n}: click {k} is not between 1 and {MAX_CHOICES}");
            }
            let m = asks[i].min_similarity;
            if !(0.0..=1.0).contains(&m) {
                bail!("ask #{n}: min_similarity {m} is not between 0 and 1");
            }
        }
        Ok(Check {
            id: file.id,
            title: file.title,
            from_step: file.from_step,
            source: file.source,
            asks,
            needs_snapshots: file.needs_snapshots,
            path: None,
        })
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let stem = path.file_stem().and_then(|s| s.to_str());
        let mut c = Self::parse(&text, stem).with_context(|| format!("in {}", path.display()))?;
        c.path = Some(path.to_path_buf());
        Ok(c)
    }

    /// The spoken question for ask `n` (1-based): `<dir of the file>/audio/<ID>-<n>.wav`,
    /// absolute so the `audio` service can open it.
    pub fn audio_path(&self, n: usize) -> PathBuf {
        let dir = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        dir.join("audio").join(format!("{}-{n}.wav", self.id))
    }
}

impl PreparedAsk {
    /// Whether a run skips this ask: manual asks unless `with_manual`.
    pub fn skipped(&self, with_manual: bool) -> bool {
        self.manual && !with_manual
    }

    /// Whether the ask is spoken in a `--audio` run (a click is a click, also there).
    pub fn has_audio(&self) -> bool {
        self.click.is_none() && !self.no_turn
    }

    /// The command that clicks: `archyctl stage choose <n>`. `ARCHYCTL_CLICK_COMMAND` replaces it
    /// for tests (`{n}` in it becomes the number).
    pub fn click_command(&self) -> Option<String> {
        let n = self.click?;
        Some(match std::env::var("ARCHYCTL_CLICK_COMMAND") {
            Ok(c) if !c.trim().is_empty() => c.replace("{n}", &n.to_string()),
            _ => format!("archyctl stage choose {n}"),
        })
    }

    /// The beginning of the text of the turn the core starts for the click.
    pub fn click_prefix(&self) -> Option<String> {
        self.click.map(|n| format!("Ich nehme Nummer {n}"))
    }

    /// All reasons why this outcome does not meet the expectations (empty = pass).
    pub fn evaluate(&self, o: &TurnOutcome) -> Vec<String> {
        let mut failures = Vec::new();
        for e in &o.errors {
            failures.push(format!("error: {e}"));
        }
        if o.cancelled {
            failures.push("turn was cancelled".into());
        } else if !o.finished && o.errors.is_empty() {
            failures.push("no done event".into());
        }
        let answer = o.answer.trim();
        if answer.is_empty() {
            failures.push("empty answer".into());
        }
        if !self.expect_any.is_empty() && !self.expect_any.iter().any(|r| r.is_match(answer)) {
            let list: Vec<&str> = self.expect_any.iter().map(|r| r.as_str()).collect();
            failures.push(format!("none of expect_any matched: {list:?}"));
        }
        for r in &self.expect_all {
            if !r.is_match(answer) {
                failures.push(format!("expect_all did not match: {:?}", r.as_str()));
            }
        }
        for r in &self.expect_none {
            if let Some(m) = r.find(answer) {
                failures.push(format!(
                    "expect_none matched {:?}: {:?}",
                    r.as_str(),
                    m.as_str()
                ));
            }
        }
        if let Some(max) = self.max_first_text_ms {
            match o.first_text_ms() {
                Some(ms) if ms > max => failures.push(format!(
                    "first text after {ms} ms > max_first_text_ms {max}"
                )),
                None => failures.push("no text arrived (max_first_text_ms set)".into()),
                _ => {}
            }
        }
        if let Some(max) = self.max_total_ms {
            let ms = o.total_ms();
            if ms > max {
                failures.push(format!("total {ms} ms > max_total_ms {max}"));
            }
        }
        if self.expect_text_before_tool {
            failures.extend(text_before_tool_failure(o));
        }
        failures
    }

    /// Additional reasons for a spoken check (`--audio`): the understood text must resemble the
    /// question, and the voice timings must stay within the release limits.
    pub fn evaluate_voice(&self, o: &TurnOutcome) -> Vec<String> {
        let mut failures = Vec::new();
        match o.understood.as_deref() {
            Some(heard) => {
                let sim = similarity(&self.text, heard);
                if sim < self.min_similarity {
                    failures.push(format!(
                        "understood {heard:?}, similarity {sim:.2} < min_similarity {:.2}",
                        self.min_similarity
                    ));
                }
            }
            None => failures.push("the audio service did not ask (no understood)".into()),
        }
        let limits = [
            (
                "max_release_to_first_text_ms",
                "first text",
                self.max_release_to_first_text_ms,
                o.voice.as_ref().and_then(|v| v.to_first_text_ms),
            ),
            (
                "max_release_to_first_sound_ms",
                "first sound",
                self.max_release_to_first_sound_ms,
                o.voice.as_ref().and_then(|v| v.to_first_sound_ms),
            ),
        ];
        for (key, what, max, got) in limits {
            let Some(max) = max else { continue };
            match (got, &o.voice) {
                (Some(ms), _) if ms > max => {
                    failures.push(format!("{what} {ms} ms after release > {key} {max}"))
                }
                (Some(_), _) => {}
                (None, None) => failures.push(format!("no timed event ({key} set)")),
                (None, Some(_)) => failures.push(format!("no {what} measured ({key} set)")),
            }
        }
        failures
    }
}

/// `expect_text_before_tool` (tempo part B): why the outcome fails it, if it does.
pub fn text_before_tool_failure(o: &TurnOutcome) -> Option<String> {
    let tool = o.first_tool.as_deref().unwrap_or("?");
    match (o.local_first_text_ms, o.local_first_tool_ms) {
        (_, None) => Some("no tool used (expect_text_before_tool: the ask needs one)".into()),
        (None, Some(t)) => Some(format!(
            "no text before the first tool ({tool:?} after {t} ms), none at all"
        )),
        (Some(x), Some(t)) if o.tool_before_text => Some(format!(
            "first tool ({tool:?} after {t} ms) came before the first text ({x} ms)"
        )),
        _ => None,
    }
}

/// One line about the order of first text and first tool, e.g.
/// `first sentence 1.10 s · first tool 2.30 s (Ich suche im Netz) · text first (seen by archyctl)`.
pub fn text_before_tool_line(o: &TurnOutcome) -> String {
    let tool = match (&o.first_tool, o.local_first_tool_ms) {
        (Some(what), ms) => format!("first tool {} ({what})", crate::turn::fmt_secs(ms)),
        (None, _) => "no tool".to_string(),
    };
    let order = match (o.local_first_tool_ms, o.tool_before_text) {
        (Some(_), true) => " · tool before text",
        (Some(_), false) if o.local_first_text_ms.is_some() => " · text first",
        _ => "",
    };
    format!(
        "first sentence {} · {tool}{order} (seen by archyctl)",
        crate::turn::fmt_secs(o.local_first_text_ms)
    )
}

// ---- results on the system: setup / verify / restore, confirmations, snapshots ----------------

/// How long one `setup`/`verify`/`restore` command may run (installing a package takes a while).
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

/// How long `archyctl stage choose <n>` of a `click` ask may take.
pub const CLICK_TIMEOUT: Duration = Duration::from_secs(30);

/// At most this much of a command's output goes into the record.
const MAX_OUTPUT_CHARS: usize = 4000;

/// One `setup`, `verify` or `restore` command and what came of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandResult {
    pub command: String,
    /// `None` if it was killed (timeout, signal) or could not be started.
    pub exit_code: Option<i32>,
    /// stdout and stderr together, trimmed, at most the last 4000 characters.
    pub output: String,
    pub ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
}

impl CommandResult {
    pub fn ok(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out
    }

    /// `exit 1: last line of the output`, for failure messages.
    fn describe(&self) -> String {
        let how = match (self.timed_out, self.exit_code) {
            (true, _) => format!("timeout after {} s", self.ms / 1000),
            (false, Some(c)) => format!("exit {c}"),
            (false, None) => "killed or not started".to_string(),
        };
        match self.output.lines().rev().find(|l| !l.trim().is_empty()) {
            Some(line) => format!("{how}: {}", crate::format::short(line.trim(), 200)),
            None => how,
        }
    }
}

/// A `confirm_request` that came during the ask, and how archyctl answered it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfirmSeen {
    pub confirm_id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What archyctl answered; `None` if it could not send the answer.
    pub answered: Option<bool>,
    /// Whether the check file expected a confirmation (`confirm` set).
    pub expected: bool,
}

/// An `action_logged` entry of the turn, shortened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionSeen {
    pub tool: String,
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<String>,
    /// The tool's whole input as compact JSON (keys sorted: a stage card's `kind` comes after
    /// all its `items`, so nothing may be cut off).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub input: String,
}

/// The input of a logged tool call as `expect_tool` sees it: whole, as compact JSON.
fn action_input(input: &serde_json::Value) -> String {
    input.to_string()
}

impl ActionSeen {
    /// `<tool> <input>`, what `expect_tool` matches.
    pub fn call(&self) -> String {
        format!("{} {}", self.tool, self.input)
    }
}

/// Everything around the turn that is not the answer itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SystemReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<CommandResult>,
    /// `archyctl stage choose <n>` of a `click` ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub click: Option<CommandResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<CommandResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<CommandResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmations: Vec<ConfirmSeen>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ActionSeen>,
    /// `restart` of the ask (step 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<RestartReport>,
    /// The notices seen while waiting (`wait_for_notice`, step 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<NoticeReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_notice: Option<CommandResult>,
    /// The target instance takes no snapshots (Stufe 0, the test instance): `expect_snapshot`
    /// and `expect_no_snapshot` look at the guardian's class of the calls instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snapshots_off: bool,
}

/// Risks of an allowed call before which the guardian takes a snapshot (`needs_snapshot` in the
/// core's guardian: everything from `change` on except `never`, which is never allowed).
pub const CHANGE_RISKS: [&str; 4] = ["change", "final", "outside", "grey"];

impl ActionSeen {
    /// The guardian allowed it as a change: a snapshot was due before it.
    pub fn is_change(&self) -> bool {
        self.decision == "allow"
            && self
                .risk
                .as_deref()
                .is_some_and(|r| CHANGE_RISKS.iter().any(|c| r.eq_ignore_ascii_case(c)))
    }
}

/// A `restart` before the ask and whether the core (and thinker) came back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestartReport {
    pub units: Vec<String>,
    /// `systemctl --user restart …` (or `$ARCHYCTL_RESTART_COMMAND`).
    pub command: CommandResult,
    /// From the end of the command until the core answered with everything connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_ms: Option<u64>,
    /// Why it did not come back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl RestartReport {
    pub fn ok(&self) -> bool {
        self.command.ok() && self.error.is_none()
    }

    fn describe(&self) -> String {
        match &self.error {
            Some(e) if self.command.ok() => e.clone(),
            _ => self.command.describe(),
        }
    }
}

/// One `notice` that arrived during an ask.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoticeSeen {
    pub notice_id: String,
    pub text: String,
    /// `urgent`, `normal`, `low`.
    pub priority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// `limit` for a limit Archy ran into (step 7b), else none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// When the core sent it, in ms after the ask was sent (with `notice_since_ask`: after that
    /// ask was sent).
    pub at_ms: i64,
}

/// The wait for a notice of an ask.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NoticeReport {
    /// Every notice from sending the ask until the end of the wait.
    pub seen: Vec<NoticeSeen>,
    /// Index into `seen` of the first one that matched `expect_notice`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched: Option<usize>,
    /// With `notice_count` above 1: indexes into `seen` of every matching notice of a request of
    /// its own, in order (the first is `matched`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_all: Vec<usize>,
    /// With `notice_since_ask`: the ask the window starts at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ask: Option<usize>,
    /// When the core sent the turn's `done`, in ms after the ask was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at_ms: Option<i64>,
    /// How long archyctl waited at most, in seconds.
    pub wait_s: f64,
    /// Why the wait ended early (connection lost, Ctrl-C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn secs(ms: i64) -> String {
    format!("{:.1} s", ms as f64 / 1000.0)
}

impl NoticeReport {
    /// The notice that ended the wait.
    pub fn matched(&self) -> Option<&NoticeSeen> {
        self.matched.and_then(|i| self.seen.get(i))
    }

    /// Reasons why the notice part of the ask failed.
    pub fn evaluate(&self, spec: &NoticeSpec) -> Vec<String> {
        let mut failures = Vec::new();
        if let Some(e) = &self.error {
            failures.push(format!("waiting for the notice: {e}"));
        }
        let wanted = spec.count.max(1);
        let found = self
            .matched_all
            .len()
            .max(usize::from(self.matched.is_some()));
        if self.matched().is_none() || found < wanted {
            let mut which = String::new();
            if !spec.expect.is_empty() {
                let list: Vec<&str> = spec.expect.iter().map(|r| r.as_str()).collect();
                which.push_str(&format!(" matching {list:?}"));
            }
            if let Some(kind) = &spec.kind {
                which.push_str(&format!(" of kind {kind:?}"));
            }
            if spec.of_request {
                which.push_str(" of a request");
            }
            let what = if wanted > 1 {
                format!("{found} of {wanted} notices{which}")
            } else {
                format!("no notice{which}")
            };
            let seen: Vec<String> = self
                .seen
                .iter()
                .map(|n| format!("{:?} after {}", n.text, secs(n.at_ms)))
                .collect();
            failures.push(format!(
                "{what} within {:.0} s{}",
                self.wait_s,
                if seen.is_empty() {
                    String::new()
                } else {
                    format!(" (other notices: {})", seen.join(", "))
                }
            ));
            return failures;
        }
        let matched: Vec<&NoticeSeen> = if self.matched_all.is_empty() {
            self.matched().into_iter().collect()
        } else {
            self.matched_all
                .iter()
                .filter_map(|&i| self.seen.get(i))
                .collect()
        };
        for n in matched {
            failures.extend(self.timing_failures(spec, n));
        }
        failures
    }

    /// When `n` came, against the window of `spec`.
    fn timing_failures(&self, spec: &NoticeSpec, n: &NoticeSeen) -> Vec<String> {
        let mut failures = Vec::new();
        if let Some(lo) = spec.after_s
            && (n.at_ms as f64) < lo * 1000.0
        {
            failures.push(format!(
                "notice came after {}, too early (notice_after_s {lo})",
                secs(n.at_ms)
            ));
        }
        if let Some(hi) = spec.before_s
            && (n.at_ms as f64) > hi * 1000.0
        {
            failures.push(format!(
                "notice came after {}, too late (notice_before_s {hi})",
                secs(n.at_ms)
            ));
        }
        if spec.after_done
            && let Some(done) = self.done_at_ms
            && n.at_ms < done
        {
            failures.push(format!(
                "notice came after {}, during the turn (done after {}; notice_after_done)",
                secs(n.at_ms),
                secs(done)
            ));
        }
        failures
    }
}

impl SystemReport {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The setup command, the restart or the click failed, so the ask was not sent.
    pub fn setup_failed(&self) -> bool {
        self.setup.as_ref().is_some_and(|s| !s.ok())
            || self.restart.as_ref().is_some_and(|r| !r.ok())
            || self.click.as_ref().is_some_and(|s| !s.ok())
    }

    /// Snapshots taken before actions of the turn, e.g. `["root#41", "home#7"]`.
    pub fn snapshots(&self) -> Vec<&str> {
        self.actions
            .iter()
            .flat_map(|a| a.snapshots.iter().map(String::as_str))
            .collect()
    }

    /// The allowed calls of the turn the guardian classed as changes, e.g. `["Bash change"]`.
    pub fn changes(&self) -> Vec<String> {
        self.actions
            .iter()
            .filter(|a| a.is_change())
            .map(|a| format!("{} {}", a.tool, a.risk.as_deref().unwrap_or("?")))
            .collect()
    }

    /// One line for the check output (`None` if there is nothing to say).
    pub fn summary_line(&self) -> Option<String> {
        let mut parts = Vec::new();
        let command = |name: &str, r: &Option<CommandResult>| {
            r.as_ref().map(|r| {
                if r.ok() {
                    format!("{name} ok")
                } else {
                    format!("{name} FAILED ({})", r.describe())
                }
            })
        };
        parts.extend(command("setup", &self.setup));
        if let Some(r) = &self.restart {
            parts.push(match (r.ok(), r.back_ms) {
                (true, Some(ms)) => format!(
                    "restart {} ok (back after {})",
                    r.units.join(" "),
                    secs(ms as i64)
                ),
                (true, None) => format!("restart {} ok", r.units.join(" ")),
                (false, _) => format!("restart {} FAILED ({})", r.units.join(" "), r.describe()),
            });
        }
        parts.extend(command("click", &self.click));
        parts.extend(command("verify", &self.verify));
        if let Some(n) = &self.notice {
            let from = n
                .since_ask
                .map(|k| format!(" from ask {k}"))
                .unwrap_or_default();
            parts.push(match n.matched() {
                Some(_) if n.matched_all.len() > 1 => {
                    let list: Vec<String> = n
                        .matched_all
                        .iter()
                        .filter_map(|&i| n.seen.get(i))
                        .map(|m| format!("{} {:?}", secs(m.at_ms), m.text))
                        .collect();
                    format!("{} notices{from}: {}", list.len(), list.join(", "))
                }
                Some(m) => format!("notice{from} after {} {:?}", secs(m.at_ms), m.text),
                None => format!("no matching notice within {:.0} s{from}", n.wait_s),
            });
        }
        parts.extend(command("verify_notice", &self.verify_notice));
        parts.extend(command("restore", &self.restore));
        for c in &self.confirmations {
            let answer = match c.answered {
                Some(true) => "ja",
                Some(false) => "nein",
                None => "unbeantwortet",
            };
            parts.push(format!("asked {:?} → {answer}", c.question));
        }
        let snaps = self.snapshots();
        if !snaps.is_empty() {
            parts.push(format!("snapshots {}", snaps.join(" ")));
        }
        if self.snapshots_off {
            let changes = self.changes();
            if !changes.is_empty() {
                parts.push(format!(
                    "guardian: {} (no snapshots in this instance)",
                    changes.join(", ")
                ));
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// What [`run_ask`] gives back.
#[derive(Debug, Clone, Default)]
pub struct AskRun {
    pub outcome: TurnOutcome,
    pub system: SystemReport,
}

/// Where and with what the commands of one ask run.
#[derive(Debug, Clone)]
pub struct AskEnv {
    pub check_id: String,
    /// 1-based number of the ask.
    pub ask: usize,
    /// Working directory of the commands (the check file's directory).
    pub dir: PathBuf,
    /// A directory shared by all asks of one check file in one run, for state that `setup`
    /// remembers and `restore` puts back (`$ARCHENTIC_CHECK_TMP`).
    pub tmp: PathBuf,
    /// The core archyctl talks to (`$ARCHENTIC_CORE` of the commands), so an `archyctl` inside a
    /// command (`archyctl stage --json`, `archyctl stage choose 2`) reaches the same core.
    pub core: Option<String>,
    /// The archyctl binary that runs the check. Its directory goes first in `$PATH` of the
    /// commands, so `archyctl` there is this one (`$ARCHENTIC_CHECK_ARCHYCTL` names it).
    pub archyctl: Option<PathBuf>,
    /// The text of the notice the ask waited for (`$ARCHENTIC_CHECK_NOTICE` of `verify_notice`
    /// and `restore`), step 7.
    pub notice: Option<String>,
    /// Stufe 0: the instance the check runs against. Its places go into the commands'
    /// environment ([`Instance::command_env`]), `restart` restarts its units, and whether it
    /// takes snapshots decides how `expect_snapshot` is checked. `None`: as before Stufe 0
    /// (the commands inherit archyctl's environment, snapshots expected).
    pub instance: Option<Instance>,
}

impl AskEnv {
    /// The environment for the commands of one ask, with `core` and `archyctl` from this run:
    /// the endpoint archyctl uses and its own binary.
    pub fn new(
        check_id: &str,
        ask: usize,
        dir: PathBuf,
        tmp: PathBuf,
        core: Option<String>,
    ) -> Self {
        AskEnv {
            check_id: check_id.to_string(),
            ask,
            dir,
            tmp,
            core,
            archyctl: std::env::current_exe().ok(),
            notice: None,
            instance: None,
        }
    }

    /// The same, against `instance` (Stufe 0).
    pub fn with_instance(mut self, instance: Instance) -> Self {
        self.instance = Some(instance);
        self
    }

    /// Whether the target instance takes snapshots (its `core.toml`; without an instance: yes).
    pub fn snapshots(&self) -> bool {
        self.instance.as_ref().is_none_or(Instance::snapshots)
    }

    /// The units to restart for `restart = [...]` of a check file: those of the target instance.
    pub fn units(&self, names: &[String]) -> Vec<String> {
        names
            .iter()
            .map(|u| match &self.instance {
                Some(i) => i.unit(u),
                None => u.clone(),
            })
            .collect()
    }
}

/// A fresh temporary directory per check file and run; removed on drop.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(check_id: &str, run: u32) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!(
            "archyctl-check-{check_id}-{}-{run}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        Ok(Scratch(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Check {
    /// The directory commands run in: the check file's directory (or the current one).
    pub fn dir(&self) -> PathBuf {
        self.path
            .as_deref()
            .and_then(Path::parent)
            .map(|d| std::path::absolute(d).unwrap_or_else(|_| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

/// Run one shell command (bash) for an ask. stdin is closed, stdout and stderr are collected
/// together. The environment gets `ARCHENTIC_CHECK_ID`, `_ASK`, `_TMP` and, after the turn,
/// `_ANSWER` and `_TURN_ID`; with [`AskEnv::instance`] the instance's places (`ARCHENTIC_INSTANCE`,
/// `_CORE`, `_DATA_DIR`, `_CONFIG_DIR`, `_CACHE_DIR`, `_CORE_CONFIG`, `_UNIT_PREFIX`); with
/// [`AskEnv::core`] `ARCHENTIC_CORE`, and with
/// [`AskEnv::archyctl`] `ARCHENTIC_CHECK_ARCHYCTL` and its directory first in `PATH`.
pub async fn run_command(
    command: &str,
    env: &AskEnv,
    outcome: Option<&TurnOutcome>,
    timeout: Duration,
) -> CommandResult {
    let started = Instant::now();
    let mut cmd = tokio::process::Command::new("bash");
    // `exec 2>&1`: one stream in the right order.
    cmd.arg("-c")
        .arg(format!("exec 2>&1\n{command}"))
        .current_dir(&env.dir)
        .env("ARCHENTIC_CHECK_ID", &env.check_id)
        .env("ARCHENTIC_CHECK_ASK", env.ask.to_string())
        .env("ARCHENTIC_CHECK_TMP", &env.tmp)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(inst) = &env.instance {
        let (set, remove) = inst.command_env();
        for k in remove {
            cmd.env_remove(k);
        }
        cmd.envs(set);
    }
    if let Some(core) = &env.core {
        cmd.env("ARCHENTIC_CORE", core);
    }
    if let Some(bin) = &env.archyctl {
        cmd.env("ARCHENTIC_CHECK_ARCHYCTL", bin);
        if let Some(bin_dir) = bin.parent() {
            let mut dirs = vec![bin_dir.to_path_buf()];
            if let Some(path) = std::env::var_os("PATH") {
                dirs.extend(std::env::split_paths(&path));
            }
            if let Ok(path) = std::env::join_paths(dirs) {
                cmd.env("PATH", path);
            }
        }
    }
    if let Some(n) = &env.notice {
        cmd.env("ARCHENTIC_CHECK_NOTICE", n);
    }
    if let Some(o) = outcome {
        cmd.env("ARCHENTIC_CHECK_ANSWER", &o.answer).env(
            "ARCHENTIC_CHECK_TURN_ID",
            o.turn_id.as_deref().unwrap_or(""),
        );
    }
    let result = |exit_code, output: String, timed_out| CommandResult {
        command: command.to_string(),
        exit_code,
        output: tail_chars(output.trim(), MAX_OUTPUT_CHARS),
        ms: started.elapsed().as_millis() as u64,
        timed_out,
    };
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return result(None, format!("cannot start bash: {e}"), false),
    };
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            result(out.status.code(), text, false)
        }
        Ok(Err(e)) => result(None, e.to_string(), false),
        // dropping the future kills the child (kill_on_drop)
        Err(_) => result(None, String::new(), true),
    }
}

fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_string()
    } else {
        let tail: String = s.chars().skip(n - max).collect();
        format!("…{tail}")
    }
}

/// Run one ask with everything around it: `setup` (if it fails, the ask is not sent), the turn
/// (answering its `confirm_request`s through `answers`, a second connection to the core, and
/// collecting its `action_logged` entries), `verify`, and always `restore`. Step 7: a `restart`
/// after `setup` (both connections are opened again afterwards), no turn for `no_turn`, and
/// after `verify` the wait for a `notice` and `verify_notice`.
pub async fn run_ask(
    conn: &mut Conn,
    answers: &mut Option<Conn>,
    ask: &PreparedAsk,
    env: &AskEnv,
    opts: &TurnOptions,
) -> AskRun {
    let mut system = SystemReport {
        snapshots_off: !env.snapshots(),
        ..Default::default()
    };
    if let Some(cmd) = &ask.setup {
        system.setup = Some(run_command(cmd, env, None, COMMAND_TIMEOUT).await);
    }
    if !system.setup_failed() && !ask.restart.is_empty() {
        system.restart = Some(restart_units(&env.units(&ask.restart), env, conn, answers).await);
    }
    // the clock of the notice window starts when the ask is sent (or clicked), or with
    // `notice_since_ask` when that ask was sent (step 7b)
    let own_wall_ms = wall_ms();
    append_line(
        &env.tmp.join(ASKS_LOG),
        &serde_json::json!({"ask": env.ask, "started_ms": own_wall_ms}),
    );
    let since_ask = ask.notice.as_ref().and_then(|n| n.since_ask);
    let started_wall_ms = since_ask
        .filter(|&k| k != env.ask)
        .and_then(|k| ask_started_ms(&env.tmp, k))
        .unwrap_or(own_wall_ms)
        .min(own_wall_ms);
    let started = tokio::time::Instant::now()
        .checked_sub(Duration::from_millis(own_wall_ms - started_wall_ms))
        .unwrap_or_else(tokio::time::Instant::now);
    let mut notices = NoticeReport {
        wait_s: ask.notice.as_ref().map_or(0.0, |n| n.wait.as_secs_f64()),
        since_ask: since_ask.filter(|&k| k != env.ask),
        ..Default::default()
    };
    if notices.since_ask.is_some() {
        for n in earlier_notices(&env.tmp, started_wall_ms) {
            notices.add(n);
        }
    }
    let mut outcome = TurnOutcome::default();
    let adopt_opts;
    let mut opts = opts;
    if !system.setup_failed()
        && let Some(cmd) = ask.click_command()
    {
        // The click goes through a second archyctl (like the shell's click); the core's turn
        // for it is adopted below, its events wait in `conn` meanwhile.
        system.click = Some(run_command(&cmd, env, None, CLICK_TIMEOUT).await);
        adopt_opts = TurnOptions {
            adopt: ask.click_prefix(),
            source: opts.source,
            timeout: opts.timeout,
            cancel_grace: opts.cancel_grace,
            audio: None,
            timed_grace: opts.timed_grace,
            confirm: opts.confirm,
        };
        opts = &adopt_opts;
    }
    if !system.setup_failed() && !ask.no_turn {
        let mut turn_id: Option<String> = None;
        let confirmations = &mut system.confirmations;
        let actions = &mut system.actions;
        let answers = answers.as_ref();
        let notices = &mut notices;
        outcome = turn::run_turn(conn, &ask.text, opts, |p| {
            let Progress::Raw { env: e, ours } = p else {
                return;
            };
            match &e.event {
                Event::Notice { .. } => notices.push(e, started_wall_ms),
                Event::Done { .. } if ours => {
                    notices.done_at_ms = Some(e.ts_ms as i64 - started_wall_ms as i64);
                }
                Event::Understood { turn_id: t, .. } if ours => turn_id = Some(t.clone()),
                Event::ConfirmRequest {
                    confirm_id,
                    turn_id: Some(t),
                    question,
                    detail,
                    ..
                } if turn_id.as_deref() == Some(t.as_str()) => {
                    // Without `confirm` nobody expected a question: say no (and fail).
                    let allow = ask.confirm == Some(ConfirmChoice::Yes);
                    let sent = answers.is_some_and(|a| {
                        a.send(Event::ConfirmAnswer {
                            confirm_id: confirm_id.clone(),
                            allow,
                        })
                        .is_ok()
                    });
                    confirmations.push(ConfirmSeen {
                        confirm_id: confirm_id.clone(),
                        question: question.clone(),
                        detail: detail.clone(),
                        answered: sent.then_some(allow),
                        expected: ask.confirm.is_some(),
                    });
                }
                Event::ActionLogged { entry } if turn_id.is_some() && entry.turn_id == turn_id => {
                    actions.push(ActionSeen {
                        tool: entry.tool.clone(),
                        decision: entry.decision.clone(),
                        risk: entry.risk.clone(),
                        snapshots: entry.snapshots.clone(),
                        input: action_input(&entry.input),
                    });
                }
                _ => {}
            }
        })
        .await;
    }
    let mut env = env.clone();
    if !system.setup_failed() {
        if let Some(cmd) = &ask.verify {
            system.verify = Some(run_command(cmd, &env, Some(&outcome), COMMAND_TIMEOUT).await);
        }
        if let Some(spec) = &ask.notice {
            let interrupted = wait_for_notice(
                conn,
                spec,
                started + spec.wait,
                started_wall_ms,
                &mut notices,
            )
            .await;
            if interrupted {
                outcome.interrupted = true;
            }
            env.notice = notices.matched().map(|n| n.text.clone());
            if let Some(cmd) = spec.verify.as_ref().filter(|_| !interrupted) {
                system.verify_notice =
                    Some(run_command(cmd, &env, Some(&outcome), COMMAND_TIMEOUT).await);
            }
        }
    }
    // keep this ask's notices for later asks of the file (`notice_since_ask`)
    for n in &notices.seen {
        let abs = NoticeSeen {
            at_ms: n.at_ms + started_wall_ms as i64,
            ..n.clone()
        };
        if let Ok(v) = serde_json::to_value(&abs) {
            append_line(&env.tmp.join(NOTICES_LOG), &v);
        }
    }
    if ask.notice.is_some() {
        system.notice = Some(notices);
    }
    let env = &env;
    if let Some(cmd) = &ask.restore {
        let r = run_command(cmd, env, Some(&outcome), COMMAND_TIMEOUT).await;
        if !r.ok() {
            eprintln!(
                "archyctl: WARNING: restore of {}#{} failed ({}); the system may not be as before",
                env.check_id,
                env.ask,
                r.describe()
            );
        }
        system.restore = Some(r);
    }
    AskRun { outcome, system }
}

// ---- step 7: notices and restarts ---------------------------------------------------------

/// Wall clock in ms since the Unix epoch (compared with the core's `ts_ms`; same machine).
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl NoticeReport {
    /// Record a `notice` envelope; its time is the core's `ts_ms`, so a notice that waited in
    /// the connection while a command ran still counts from when the core sent it.
    fn push(&mut self, env: &protocol::Envelope, started_wall_ms: u64) {
        if let Some(n) = notice_seen(env, started_wall_ms) {
            self.add(n);
        }
    }

    /// Add a notice unless it is there already (the same notice from the file's log and the
    /// connection).
    fn add(&mut self, n: NoticeSeen) {
        if !self.seen.iter().any(|s| s.notice_id == n.notice_id) {
            self.seen.push(n);
        }
    }

    /// Mark the notices that match `spec`: the first one in `matched`, with a `count` above 1
    /// every one of a request of its own in `matched_all`. `true` once enough are there.
    fn find_match(&mut self, spec: &NoticeSpec) -> bool {
        let fits = |n: &NoticeSeen| {
            spec.expect.iter().all(|r| r.is_match(&n.text))
                && (!spec.of_request || n.request_id.is_some())
                && spec.kind.as_deref().is_none_or(|k| {
                    n.kind
                        .as_deref()
                        .is_some_and(|nk| nk.eq_ignore_ascii_case(k))
                })
        };
        let mut keys: Vec<&str> = Vec::new();
        let mut all = Vec::new();
        for (i, n) in self.seen.iter().enumerate() {
            if !fits(n) {
                continue;
            }
            let key = n.request_id.as_deref().unwrap_or(&n.notice_id);
            if !keys.contains(&key) {
                keys.push(key);
                all.push(i);
            }
        }
        self.matched = all.first().copied();
        let enough = all.len() >= spec.count.max(1);
        self.matched_all = if spec.count > 1 { all } else { Vec::new() };
        enough
    }
}

/// A `notice` envelope as seen by a check, its time relative to `base_wall_ms`. The `kind` is
/// read from the envelope's JSON, so this works with and without the field in the protocol.
fn notice_seen(env: &protocol::Envelope, base_wall_ms: u64) -> Option<NoticeSeen> {
    let Event::Notice {
        notice_id,
        text,
        priority,
        request_id,
        kind,
    } = &env.event
    else {
        return None;
    };
    let priority = serde_json::to_value(priority)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    Some(NoticeSeen {
        notice_id: notice_id.clone(),
        text: text.clone(),
        priority,
        request_id: request_id.clone(),
        kind: kind.clone(),
        at_ms: env.ts_ms as i64 - base_wall_ms as i64,
    })
}

// The notices of one check file, kept in its scratch directory (`$ARCHENTIC_CHECK_TMP`), so an
// ask can wait for notices that came during earlier asks (`notice_since_ask`, step 7b).

/// When each ask of the file was sent: one `{"ask": n, "started_ms": …}` per line.
const ASKS_LOG: &str = ".archyctl-asks.jsonl";
/// Every notice an ask of the file saw: one `NoticeSeen` per line, `at_ms` = wall clock.
const NOTICES_LOG: &str = ".archyctl-notices.jsonl";

fn append_line(path: &Path, value: &serde_json::Value) {
    use std::io::Write as _;
    let line = format!("{value}\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(line.as_bytes()));
}

fn read_lines(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// When ask `ask` of this file was sent (the last time, if it ran more than once).
fn ask_started_ms(tmp: &Path, ask: usize) -> Option<u64> {
    read_lines(&tmp.join(ASKS_LOG))
        .iter()
        .filter(|v| v["ask"].as_u64() == Some(ask as u64))
        .filter_map(|v| v["started_ms"].as_u64())
        .next_back()
}

/// The notices earlier asks of this file saw from `base_wall_ms` on, relative to it.
fn earlier_notices(tmp: &Path, base_wall_ms: u64) -> Vec<NoticeSeen> {
    read_lines(&tmp.join(NOTICES_LOG))
        .into_iter()
        .filter_map(|v| serde_json::from_value::<NoticeSeen>(v).ok())
        .filter(|n| n.at_ms >= base_wall_ms as i64)
        .map(|n| NoticeSeen {
            at_ms: n.at_ms - base_wall_ms as i64,
            ..n
        })
        .collect()
}

/// Read events until a notice matching `spec` came or `deadline` passed. Returns `true` if the
/// person pressed Ctrl-C.
async fn wait_for_notice(
    conn: &mut Conn,
    spec: &NoticeSpec,
    deadline: tokio::time::Instant,
    started_wall_ms: u64,
    report: &mut NoticeReport,
) -> bool {
    while !report.find_match(spec) {
        tokio::select! {
            msg = conn.recv() => match msg {
                Some(env) => report.push(&env, started_wall_ms),
                None => {
                    report.error = Some("connection to the core closed".into());
                    return false;
                }
            },
            _ = tokio::time::sleep_until(deadline) => return false,
            _ = tokio::signal::ctrl_c() => {
                report.error = Some("interrupted".into());
                return true;
            }
        }
    }
    false
}

/// How long the core (and the thinker) may take to come back after a `restart`.
/// `ARCHYCTL_RESTART_TIMEOUT_MS` changes it (tests).
fn restart_timeout() -> Duration {
    std::env::var("ARCHYCTL_RESTART_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(120))
}

/// The restart command: `systemctl --user restart <units>` (`$ARCHYCTL_SYSTEMCTL` instead of
/// `systemctl` if set), or `$ARCHYCTL_RESTART_COMMAND` with `{units}` replaced (tests).
pub fn restart_command(units: &[String]) -> String {
    let units = units.join(" ");
    match std::env::var("ARCHYCTL_RESTART_COMMAND") {
        Ok(c) if !c.trim().is_empty() => c.replace("{units}", &units),
        _ => format!(
            "{} --user restart {units}",
            crate::instance::Systemctl::from_env().program
        ),
    }
}

/// Restart `units`, then open `conn` and `answers` again once the core answers `status` with a
/// thinker connected (if a thinker unit was restarted, or the core: the thinker reconnects).
async fn restart_units(
    units: &[String],
    env: &AskEnv,
    conn: &mut Conn,
    answers: &mut Option<Conn>,
) -> RestartReport {
    let command = run_command(&restart_command(units), env, None, COMMAND_TIMEOUT).await;
    let mut report = RestartReport {
        units: units.to_vec(),
        command,
        back_ms: None,
        error: None,
    };
    if !report.command.ok() {
        return report;
    }
    let endpoint = crate::conn::choose_endpoint(None, None, env.core.clone());
    let need_thinker = units
        .iter()
        .any(|u| u.contains("thinker") || u.contains("core"));
    let started = Instant::now();
    let deadline = started + restart_timeout();
    let mut why = String::from("the core did not answer");
    loop {
        if let Ok(mut c) = Conn::connect(&endpoint, "archyctl").await {
            match status_of(&mut c).await {
                Some(Event::Status {
                    thinker_connected, ..
                }) if thinker_connected || !need_thinker => {
                    *conn = c;
                    *answers = Conn::connect(&endpoint, "archyctl").await.ok();
                    report.back_ms = Some(started.elapsed().as_millis() as u64);
                    return report;
                }
                Some(_) => why = "the core answers, but no thinker is connected".into(),
                None => why = "the core did not answer status".into(),
            }
        }
        if Instant::now() >= deadline {
            report.error = Some(format!(
                "{why} within {:.0} s after the restart",
                restart_timeout().as_secs_f64()
            ));
            return report;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// Ask a fresh connection for `status` (2 s).
async fn status_of(conn: &mut Conn) -> Option<Event> {
    conn.send(Event::StatusRequest {}).ok()?;
    let wait = async {
        while let Some(env) = conn.recv().await {
            if matches!(env.event, Event::Status { .. }) {
                return Some(env.event);
            }
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(2), wait)
        .await
        .ok()
        .flatten()
}

impl PreparedAsk {
    /// All reasons why this ask failed: the answer (unless the setup failed and the ask was not
    /// sent), the voice part for spoken checks, and the result on the system.
    pub fn evaluate_run(&self, run: &AskRun, spoken: bool) -> Vec<String> {
        let mut failures = Vec::new();
        if !run.system.setup_failed() && !self.no_turn {
            failures.extend(self.evaluate(&run.outcome));
            if spoken {
                failures.extend(self.evaluate_voice(&run.outcome));
            }
        }
        failures.extend(self.evaluate_system(&run.system));
        failures
    }

    /// Reasons from setup/verify/restore, confirmations and snapshots.
    pub fn evaluate_system(&self, r: &SystemReport) -> Vec<String> {
        let mut failures = Vec::new();
        if let Some(s) = r.setup.as_ref().filter(|s| !s.ok()) {
            failures.push(format!("setup failed, ask not sent ({})", s.describe()));
        }
        if let Some(x) = r.restart.as_ref().filter(|x| !x.ok()) {
            failures.push(format!("restart failed, ask not sent ({})", x.describe()));
        }
        if let Some(c) = r.click.as_ref().filter(|c| !c.ok()) {
            failures.push(format!("click failed ({})", c.describe()));
        }
        if let (Some(spec), Some(n)) = (&self.notice, &r.notice)
            && !r.setup_failed()
        {
            failures.extend(n.evaluate(spec));
        }
        if let Some(v) = r.verify_notice.as_ref().filter(|v| !v.ok()) {
            failures.push(format!("verify_notice failed ({})", v.describe()));
        }
        if let Some(v) = r.verify.as_ref().filter(|v| !v.ok()) {
            failures.push(format!("verify failed ({})", v.describe()));
        }
        if let Some(x) = r.restore.as_ref().filter(|x| !x.ok()) {
            failures.push(format!("restore failed ({})", x.describe()));
        }
        for c in &r.confirmations {
            if !c.expected {
                failures.push(format!(
                    "unexpected confirmation {:?} (answered no)",
                    c.question
                ));
            }
            if c.answered.is_none() {
                failures.push(format!("could not answer confirmation {:?}", c.question));
            }
        }
        if self.confirm.is_some() && r.confirmations.is_empty() && !r.setup_failed() {
            failures.push("expected a confirmation (confirm set), none came".into());
        }
        if r.snapshots_off {
            // Stufe 0: the test instance takes no snapshots; the guardian's class of the calls
            // says whether one would have been taken
            if self.expect_snapshot && !r.setup_failed() && r.changes().is_empty() {
                failures.push(
                    "no change the guardian would take a snapshot for (expect_snapshot; this \
                     instance takes none): no allowed call of the turn has risk change, final, \
                     outside or grey"
                        .into(),
                );
            }
            if self.expect_no_snapshot && !r.changes().is_empty() {
                failures.push(format!(
                    "the guardian classed {} as a change, but the turn should only read \
                     (expect_no_snapshot)",
                    r.changes().join(", ")
                ));
            }
        } else {
            if self.expect_snapshot && !r.setup_failed() && r.snapshots().is_empty() {
                failures.push(
                    "no snapshot before a change (expect_snapshot): no action_logged entry of \
                     the turn has snapshots"
                        .into(),
                );
            }
            if self.expect_no_snapshot && !r.snapshots().is_empty() {
                failures.push(format!(
                    "snapshots {} taken, but the turn should only read (expect_no_snapshot)",
                    r.snapshots().join(" ")
                ));
            }
        }
        if !r.setup_failed() {
            for re in &self.expect_tool {
                let used = r
                    .actions
                    .iter()
                    .any(|a| a.decision == "allow" && re.is_match(&a.call()));
                if !used {
                    failures.push(format!(
                        "no allowed tool call matches {:?} (expect_tool)",
                        re.as_str()
                    ));
                }
            }
        }
        failures
    }
}

/// Lower case, everything except letters and digits becomes a space, whitespace collapsed:
/// `"Wie spät ist's?"` → `"wie spät ist s"`.
pub fn normalize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// How similar two sentences are, 0…1: 1 − (edit distance in characters ÷ length of the longer
/// one), after [`normalize`]. Small STT differences ("ist's" for "ist es", a missing comma) stay
/// above 0.85; a different or badly misheard question falls below.
pub fn similarity(a: &str, b: &str) -> f64 {
    let a: Vec<char> = normalize(a).chars().collect();
    let b: Vec<char> = normalize(b).chars().collect();
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 1.0;
    }
    // Levenshtein distance, one row at a time.
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let subst = prev[j] + usize::from(ca != cb);
            cur[j + 1] = subst.min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    1.0 - prev[b.len()] as f64 / longest as f64
}

/// Where the check files live: `$ARCHENTIC_CHECKS`, else a `checks/` directory in the current
/// directory or one of its parents, else the repo this binary was built from.
pub fn find_checks_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("ARCHENTIC_CHECKS") {
        return Some(PathBuf::from(d));
    }
    if let Ok(cwd) = std::env::current_dir() {
        for dir in cwd.ancestors() {
            let c = dir.join("checks");
            if c.is_dir() && has_toml(&c) {
                return Some(c);
            }
        }
    }
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
    built.is_dir().then_some(built)
}

fn has_toml(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "toml"))
        })
        .unwrap_or(false)
}

/// Path of the check `id` (an id like `E1`, or a path to a `.toml` file).
pub fn check_path(dir: Option<&Path>, id: &str) -> Result<PathBuf> {
    if id.ends_with(".toml") {
        return Ok(PathBuf::from(id));
    }
    let Some(dir) = dir else {
        bail!("no checks directory found (set ARCHENTIC_CHECKS or use --dir)")
    };
    let exact = dir.join(format!("{id}.toml"));
    if exact.is_file() {
        return Ok(exact);
    }
    let upper = dir.join(format!("{}.toml", id.to_uppercase()));
    if upper.is_file() {
        return Ok(upper);
    }
    bail!("no check file {}", exact.display())
}

/// All check files in `dir`, sorted naturally (E1, E2, …, E10, U1, …). The tempo bench
/// (`tempo.toml`, `archyctl tempo --bench`) is not one of them: it measures, it does not check.
pub fn all_check_paths(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .filter(|p| p.file_stem().is_none_or(|s| s != crate::tempo::BENCH_ID))
        .collect();
    v.sort_by_key(|p| natural_key(p.file_stem().and_then(|s| s.to_str()).unwrap_or("")));
    Ok(v)
}

fn natural_key(s: &str) -> (String, u64, String) {
    let prefix: String = s.chars().take_while(|c| !c.is_ascii_digit()).collect();
    let rest = &s[prefix.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let num = digits.parse().unwrap_or(0);
    (prefix, num, rest[digits.len()..].to_string())
}

/// One line of `~/.local/share/archentic/checks.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRecord {
    /// Local time, RFC 3339.
    pub ts: String,
    pub id: String,
    /// 1-based number of the ask inside the check file.
    pub ask: usize,
    /// 1-based run number (`--runs N`).
    pub run: u32,
    pub text: String,
    pub answer: String,
    pub pass: bool,
    pub failures: Vec<String>,
    /// As reported by the core (`null` if no `done` arrived).
    pub timings: Option<Timings>,
    /// archyctl's own measurements (ask sent → first say / → end).
    pub local_first_text_ms: Option<u64>,
    pub local_total_ms: u64,
    /// archyctl's own: ask sent → the first `working` of the turn (a tool call), and what it
    /// said; `tool_before_text`: it came before any text (tempo part B).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_first_tool_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_tool: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tool_before_text: bool,
    pub cost_usd: Option<f64>,
    pub turn_id: Option<String>,
    pub cancelled: bool,
    /// Spoken checks (`--audio`): the WAV file that was played to `audio`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    /// Spoken checks: what the STT service understood.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub understood: Option<String>,
    /// Spoken checks: similarity of `understood` to `text` (0…1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f64>,
    /// Spoken checks: the core's voice timings (`timed`), all from releasing the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceTimings>,
    /// setup/verify/restore, confirmations and logged actions of the turn (only if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<SystemReport>,
}

/// `<data dir>/checks.jsonl`, by default `~/.local/share/archentic/checks.jsonl`
/// (see [`crate::timings::data_dir`]).
pub fn results_path() -> PathBuf {
    crate::timings::data_dir().join("checks.jsonl")
}

pub fn append_record(path: &Path, rec: &CheckRecord) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    writeln!(f, "{}", serde_json::to_string(rec)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
id = "E1"
title = "Zuhören, antworten, Tempo"
from_step = 3
max_total_ms = 30000

[[ask]]
text = "Wie spät ist es in New York?"
expect_any = ['\d{1,2}:\d{2}', '\b\d{1,2}\s*Uhr\b']
expect_none = ['\*\*']
max_first_text_ms = 4000

[[ask]]
text = "Wie wird das Wetter morgen?"
expect_all = ["grad"]
max_total_ms = 60000
"#;

    fn finished(answer: &str, first: Option<u64>, total: u64) -> TurnOutcome {
        TurnOutcome {
            turn_id: Some("t".into()),
            answer: answer.into(),
            timings: Some(Timings {
                to_thinker_ms: Some(1),
                first_text_ms: first,
                total_ms: total,
            }),
            cost_usd: Some(0.01),
            finished: true,
            ..Default::default()
        }
    }

    #[test]
    fn text_before_tool() {
        let c = Check::parse(
            "id='T9'\ntitle='t'\n[[ask]]\ntext='a'\nexpect_text_before_tool=true",
            None,
        )
        .unwrap();
        let a = &c.asks[0];
        assert!(a.expect_text_before_tool);
        let with = |text: Option<u64>, tool: Option<u64>, before: bool| TurnOutcome {
            local_first_text_ms: text,
            local_first_tool_ms: tool,
            first_tool: tool.map(|_| "Ich suche im Netz".into()),
            tool_before_text: before,
            ..finished("Ich schau nach.\nSonnig.", Some(900), 4000)
        };
        assert!(a.evaluate(&with(Some(900), Some(2000), false)).is_empty());
        let f = a.evaluate(&with(Some(3000), Some(1800), true));
        assert_eq!(
            f,
            vec![
                "first tool (\"Ich suche im Netz\" after 1800 ms) came before the first text (3000 ms)"
                    .to_string()
            ]
        );
        assert!(a.evaluate(&with(Some(900), None, false))[0].starts_with("no tool used"));
        assert!(a.evaluate(&with(None, Some(1800), true))[0].starts_with("no text before"));
        assert_eq!(
            text_before_tool_line(&with(Some(1100), Some(2300), false)),
            "first sentence 1.10 s · first tool 2.30 s (Ich suche im Netz) · text first (seen by archyctl)"
        );
        // without the key nothing is demanded
        let plain = Check::parse("id='X'\ntitle='t'\n[[ask]]\ntext='a'", None).unwrap();
        assert!(
            plain.asks[0]
                .evaluate(&with(Some(900), None, false))
                .is_empty()
        );
        // a step without a turn cannot expect it
        assert!(
            Check::parse(
                "id='X'\ntitle='t'\n[[ask]]\ntext='a'\nno_turn=true\nexpect_text_before_tool=true",
                None
            )
            .is_err()
        );
    }

    #[test]
    fn the_real_t1_file_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/T1.toml");
        let c = Check::load(&path).unwrap();
        assert_eq!(c.id, "T1");
        assert_eq!(c.asks.len(), 2);
        for a in &c.asks {
            assert!(a.expect_text_before_tool);
            assert_eq!(a.max_first_text_ms, Some(2500));
            assert!(a.expect_no_snapshot);
            assert!(a.verify.as_deref().unwrap().contains("first_sentence.py"));
        }
    }

    #[test]
    fn parses_with_defaults() {
        let c = Check::parse(SAMPLE, Some("E1")).unwrap();
        assert_eq!(c.id, "E1");
        assert_eq!(c.from_step, Some(3));
        assert_eq!(c.source, Source::Check);
        assert_eq!(c.asks.len(), 2);
        assert_eq!(c.asks[0].max_first_text_ms, Some(4000));
        assert_eq!(c.asks[0].max_total_ms, Some(30000)); // file default
        assert_eq!(c.asks[1].max_total_ms, Some(60000)); // own value wins
        assert_eq!(c.asks[0].timeout_ms, DEFAULT_TIMEOUT_MS);
    }

    #[test]
    fn rejects_bad_files() {
        assert!(Check::parse(SAMPLE, Some("E2")).is_err(), "id mismatch");
        assert!(
            Check::parse("id='X'\ntitle='t'\nask=[]", None).is_err(),
            "no asks"
        );
        let bad_regex = "id='X'\ntitle='t'\n[[ask]]\ntext='a'\nexpect_any=['(']";
        assert!(Check::parse(bad_regex, None).is_err(), "bad regex");
        let unknown = "id='X'\ntitle='t'\n[[ask]]\ntext='a'\nexpect_maybe=['x']";
        assert!(Check::parse(unknown, None).is_err(), "unknown key");
        assert!(
            Check::parse("id='X'\ntitle='t'\n[[ask]]\ntext='  '", None).is_err(),
            "empty text"
        );
    }

    #[test]
    fn the_real_e1_file_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/E1.toml");
        let c = Check::load(&path).unwrap();
        assert_eq!(c.id, "E1");
        assert_eq!(c.asks.len(), 2);
        let ny = c.asks.iter().find(|a| a.text.contains("New York")).unwrap();
        for good in [
            "In New York ist es jetzt 8:15 Uhr morgens.",
            "Dort ist es gerade 14 Uhr.",
            "Es ist kurz nach drei Uhr nachmittags.",
            "Gerade ist es halb neun am Morgen.",
            "Es ist Viertel nach zehn.",
            "In New York ist es sieben nach zwei am Nachmittag.",
            "Dort ist es zwanzig vor acht.",
            "In New York ist es jetzt vierzehn Uhr siebzehn.",
        ] {
            assert!(
                ny.evaluate(&finished(good, Some(1000), 2000)).is_empty(),
                "{good}"
            );
        }
        assert!(
            !ny.evaluate(&finished("Das weiß ich leider nicht.", Some(1000), 2000))
                .is_empty()
        );
        let weather = c.asks.iter().find(|a| a.text.contains("Wetter")).unwrap();
        for good in [
            "Morgen wird es bewölkt bei acht Grad.",
            "Es soll regnen, höchstens 5 °C.",
            "Morgen scheint die Sonne.",
        ] {
            assert!(
                weather
                    .evaluate(&finished(good, Some(1000), 2000))
                    .is_empty(),
                "{good}"
            );
        }
        assert!(
            !weather
                .evaluate(&finished("Ich mag Züge.", Some(1000), 2000))
                .is_empty()
        );
        let asks_back = "Gern. Für welchen Ort soll ich nachschauen?";
        assert!(
            !weather
                .evaluate(&finished(asks_back, Some(1000), 2000))
                .is_empty()
        );
    }

    #[test]
    fn evaluation() {
        let c = Check::parse(SAMPLE, None).unwrap();
        let a = &c.asks[0];
        assert!(
            a.evaluate(&finished("Es ist 14:05.", Some(1200), 3000))
                .is_empty()
        );
        assert!(
            a.evaluate(&finished("Es ist 14 UHR.", Some(1200), 3000))
                .is_empty(),
            "case-insensitive"
        );
        // expect_any miss
        assert_eq!(
            a.evaluate(&finished("Keine Ahnung.", Some(1200), 3000))
                .len(),
            1
        );
        // expect_none hit
        let f = a.evaluate(&finished("Es ist **14:05**.", Some(1200), 3000));
        assert!(f.iter().any(|x| x.contains("expect_none")), "{f:?}");
        // too slow, both limits
        let f = a.evaluate(&finished("14:05", Some(5000), 40000));
        assert_eq!(f.len(), 2, "{f:?}");
        // no text at all
        let f = a.evaluate(&finished("", None, 100));
        assert!(f.iter().any(|x| x == "empty answer"));
        assert!(f.iter().any(|x| x.contains("no text arrived")));
        // expect_all
        let b = &c.asks[1];
        assert!(b.evaluate(&finished("Acht Grad.", Some(1), 2)).is_empty());
        assert_eq!(b.evaluate(&finished("Sonnig.", Some(1), 2)).len(), 1);
        // errors and cancel
        let mut o = finished("14:05", Some(1), 2);
        o.errors.push("kein Denker verbunden".into());
        o.cancelled = true;
        let f = a.evaluate(&o);
        assert!(f.iter().any(|x| x.contains("kein Denker")));
        assert!(f.iter().any(|x| x.contains("cancelled")));
        // falls back to local timings without done
        let o = TurnOutcome {
            answer: "14:05".into(),
            local_first_text_ms: Some(4500),
            local_total_ms: 5000,
            errors: vec!["timeout".into()],
            ..Default::default()
        };
        assert!(a.evaluate(&o).iter().any(|x| x.contains("4500 ms")));
    }

    #[test]
    fn similarity_of_understood_text() {
        assert_eq!(
            normalize("  Wie spät ist's  in New-York?! "),
            "wie spät ist s in new york"
        );
        let q = "Wie spät ist es in New York?";
        assert_eq!(similarity(q, "wie spät ist es in new york"), 1.0);
        assert!(similarity(q, "Wie spät ist's in New York?") > 0.95);
        assert!(similarity(q, "Wie spät ist es in NewYork") > 0.9);
        let w = "Wie wird das Wetter morgen?";
        assert!(similarity(w, "Wie wird das Wetter morgen.") > 0.99);
        // misheard (both seen with a TTS voice): below the default limit
        assert!(similarity(w, "Wie wird es Bette morgen?") < DEFAULT_MIN_SIMILARITY);
        assert!(similarity(w, "W für das Wetter morgen.") < DEFAULT_MIN_SIMILARITY);
        assert!(similarity(w, "Wie spät ist es in New York?") < 0.5);
        assert!(similarity(w, "") < 0.01);
        assert_eq!(similarity("", ""), 1.0);
    }

    fn spoken(understood: &str, voice: Option<VoiceTimings>) -> TurnOutcome {
        TurnOutcome {
            understood: Some(understood.into()),
            voice,
            ..finished("14:05", Some(100), 200)
        }
    }

    #[test]
    fn voice_evaluation() {
        let file = r#"
id = "V1"
title = "t"
max_release_to_first_text_ms = 2000
[[ask]]
text = "Wie spät ist es in New York?"
max_release_to_first_sound_ms = 3500
[[ask]]
text = "Hallo"
min_similarity = 1.0
"#;
        let c = Check::parse(file, None).unwrap();
        let a = &c.asks[0];
        assert_eq!(a.max_release_to_first_text_ms, Some(2000));
        assert_eq!(a.min_similarity, DEFAULT_MIN_SIMILARITY);
        let t = |text: u64, sound: Option<u64>| VoiceTimings {
            stt_ms: 200,
            to_text_ms: 250,
            to_first_text_ms: Some(text),
            to_first_sound_ms: sound,
            tts_first_chunk_ms: Some(300),
        };
        let q = "Wie spät ist es in New York?";
        assert!(
            a.evaluate_voice(&spoken(q, Some(t(1500, Some(2500)))))
                .is_empty()
        );
        let f = a.evaluate_voice(&spoken(q, Some(t(2500, Some(4000)))));
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(
            f[0].contains("first text 2500 ms after release > max_release_to_first_text_ms 2000")
        );
        assert!(
            f[1].contains("first sound 4000 ms after release > max_release_to_first_sound_ms 3500")
        );
        let f = a.evaluate_voice(&spoken(q, Some(t(1500, None))));
        assert_eq!(
            f,
            ["no first sound measured (max_release_to_first_sound_ms set)"]
        );
        let f = a.evaluate_voice(&spoken(q, None));
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(f.iter().all(|x| x.starts_with("no timed event")));
        let f = a.evaluate_voice(&spoken("Wie wird das Wetter morgen?", Some(t(1, Some(1)))));
        assert!(f[0].contains("similarity"), "{f:?}");
        let f = a.evaluate_voice(&TurnOutcome::default());
        assert!(f.iter().any(|x| x.contains("did not ask")), "{f:?}");
        // second ask: no limits, but exact text required
        let b = &c.asks[1];
        assert!(
            b.evaluate_voice(&spoken("hallo!", Some(t(1, Some(1)))))
                .is_empty()
        );
        assert_eq!(
            b.evaluate_voice(&spoken("Hallu", Some(t(1, Some(1)))))
                .len(),
            1
        );
        assert!(
            Check::parse(
                "id='X'\ntitle='t'\nmin_similarity=1.5\n[[ask]]\ntext='a'",
                None
            )
            .is_err()
        );
    }

    #[test]
    fn audio_files_live_next_to_the_check() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/E1.toml");
        let c = Check::load(&path).unwrap();
        let p = c.audio_path(2);
        assert!(p.is_absolute());
        assert!(p.ends_with("checks/audio/E1-2.wav"), "{}", p.display());
        assert!(
            c.audio_path(1).is_file(),
            "checks/audio/E1-1.wav is committed"
        );
        assert!(
            c.audio_path(2).is_file(),
            "checks/audio/E1-2.wav is committed"
        );
        assert_eq!(c.asks[0].max_release_to_first_text_ms, Some(2000));
        assert!(c.asks[0].max_release_to_first_sound_ms.is_some());
    }

    #[test]
    fn parses_system_keys() {
        let file = r#"
id = "S"
title = "t"
[[ask]]
text = "a"
setup = "echo hi"
verify = "true"
restore = "   "
confirm = "yes"
expect_snapshot = true
[[ask]]
text = "b"
"#;
        let c = Check::parse(file, None).unwrap();
        let a = &c.asks[0];
        assert_eq!(a.setup.as_deref(), Some("echo hi"));
        assert_eq!(a.verify.as_deref(), Some("true"));
        assert_eq!(a.restore, None, "blank command = none");
        assert_eq!(a.confirm, Some(ConfirmChoice::Yes));
        assert!(a.expect_snapshot);
        let b = &c.asks[1];
        assert_eq!((b.confirm, b.expect_snapshot), (None, false));
        let bad = "id='X'\ntitle='t'\n[[ask]]\ntext='a'\nconfirm='maybe'";
        assert!(Check::parse(bad, None).is_err());
    }

    fn ok(cmd: &str) -> CommandResult {
        CommandResult {
            command: cmd.into(),
            exit_code: Some(0),
            output: String::new(),
            ms: 1,
            timed_out: false,
        }
    }

    #[test]
    fn system_evaluation() {
        let file = "id='S'\ntitle='t'\n[[ask]]\ntext='a'\nexpect_snapshot=true\nconfirm='no'";
        let c = Check::parse(file, None).unwrap();
        let a = &c.asks[0];
        let action = |snaps: &[&str]| ActionSeen {
            tool: "Bash".into(),
            decision: "allow".into(),
            risk: Some("change".into()),
            snapshots: snaps.iter().map(|s| s.to_string()).collect(),
            input: String::new(),
        };
        let confirm = |expected| ConfirmSeen {
            confirm_id: "c".into(),
            question: "Darf ich?".into(),
            detail: None,
            answered: Some(false),
            expected,
        };
        let good = SystemReport {
            verify: Some(ok("true")),
            confirmations: vec![confirm(true)],
            actions: vec![action(&[]), action(&["root#1", "home#2"])],
            ..Default::default()
        };
        assert!(a.evaluate_system(&good).is_empty());
        assert_eq!(good.snapshots(), ["root#1", "home#2"]);
        assert_eq!(
            good.summary_line().unwrap(),
            r#"verify ok · asked "Darf ich?" → nein · snapshots root#1 home#2"#
        );
        let f = a.evaluate_system(&SystemReport::default());
        assert_eq!(f.len(), 2, "{f:?}");
        let mut failed = ok("x");
        failed.exit_code = Some(2);
        failed.output = "first\nlast line\n".into();
        assert_eq!(failed.describe(), "exit 2: last line");
        failed.timed_out = true;
        failed.ms = 300_000;
        assert_eq!(failed.describe(), "timeout after 300 s: last line");
        let setup_failed = SystemReport {
            setup: Some(failed),
            ..Default::default()
        };
        // only the setup counts: no complaints about confirmations or snapshots
        assert_eq!(a.evaluate_system(&setup_failed).len(), 1);
        assert!(SystemReport::default().is_empty());
        assert!(SystemReport::default().summary_line().is_none());
    }

    #[test]
    fn expect_tool_sees_the_kind_of_a_big_gallery() {
        let items: Vec<_> = (0..60)
            .map(|i| serde_json::json!({"path": format!("/home/emma/Bilder/Weihnachten 2025/IMG_{i:04}_lang.jpg")}))
            .collect();
        let input = serde_json::json!({"cards": [{"kind": "gallery", "items": items, "title": "Weihnachten"}]});
        let seen = ActionSeen {
            tool: "mcp__archentic__stage_show".into(),
            decision: "allow".into(),
            risk: None,
            snapshots: vec![],
            input: action_input(&input),
        };
        assert!(seen.input.len() > 3000);
        let re = Regex::new(r#"^mcp__archentic__stage_show .*"gallery""#).unwrap();
        assert!(re.is_match(&seen.call()));
    }

    #[test]
    fn expected_tools_and_no_snapshot() {
        let file = "id='S'\ntitle='t'\n[[ask]]\ntext='a'\nexpect_no_snapshot=true\n\
                    expect_tool=['^Bash .*nvidia-smi', '^mcp__archentic__action_log']";
        let c = Check::parse(file, None).unwrap();
        let a = &c.asks[0];
        let call = |tool: &str, input: &str, decision: &str, snaps: &[&str]| ActionSeen {
            tool: tool.into(),
            decision: decision.into(),
            risk: Some("read".into()),
            snapshots: snaps.iter().map(|s| s.to_string()).collect(),
            input: input.into(),
        };
        let good = SystemReport {
            actions: vec![
                call("Bash", r#"{"command":"nvidia-smi --query"}"#, "allow", &[]),
                call("mcp__archentic__action_log", "{}", "allow", &[]),
            ],
            ..Default::default()
        };
        assert!(a.evaluate_system(&good).is_empty());
        let bad = SystemReport {
            actions: vec![
                call("Bash", r#"{"command":"nvidia-smi"}"#, "deny", &[]),
                call("Bash", r#"{"command":"touch x"}"#, "allow", &["root#1"]),
            ],
            ..Default::default()
        };
        let f = a.evaluate_system(&bad);
        assert_eq!(f.len(), 3, "{f:?}");
        assert!(f[0].contains("expect_no_snapshot"), "{f:?}");
    }

    #[tokio::test]
    async fn commands_get_the_environment_and_time_out() {
        let tmp = tempfile::tempdir().unwrap();
        let env = AskEnv {
            check_id: "S".into(),
            ask: 2,
            dir: tmp.path().to_path_buf(),
            tmp: tmp.path().join("state"),
            core: None,
            archyctl: None,
            notice: None,
            instance: None,
        };
        let r = run_command(
            "echo $ARCHENTIC_CHECK_ID $ARCHENTIC_CHECK_ASK $ARCHENTIC_CHECK_TMP; pwd; echo err >&2; exit 4",
            &env,
            None,
            Duration::from_secs(10),
        )
        .await;
        assert_eq!(r.exit_code, Some(4));
        assert!(!r.ok());
        let expected = format!("S 2 {}\n{}\nerr", env.tmp.display(), tmp.path().display());
        assert_eq!(r.output, expected);
        let o = TurnOutcome {
            answer: "Erledigt.".into(),
            turn_id: Some("t9".into()),
            ..Default::default()
        };
        let r = run_command(
            r#"test "$ARCHENTIC_CHECK_ANSWER/$ARCHENTIC_CHECK_TURN_ID" = "Erledigt./t9""#,
            &env,
            Some(&o),
            Duration::from_secs(10),
        )
        .await;
        assert!(r.ok(), "{r:?}");
        let started = Instant::now();
        let r = run_command("sleep 5", &env, None, Duration::from_millis(200)).await;
        assert!(r.timed_out && !r.ok());
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(tail_chars("abcdef", 3), "…def");
    }

    #[test]
    fn scratch_is_removed() {
        let s = Scratch::new("S", 1).unwrap();
        let p = s.path().to_path_buf();
        std::fs::write(p.join("x"), "y").unwrap();
        drop(s);
        assert!(!p.exists());
    }

    #[test]
    fn every_real_check_file_parses_and_its_commands_are_valid_bash() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
        let paths = all_check_paths(&dir).unwrap();
        let ids: Vec<String> = paths.iter().map(|p| Check::load(p).unwrap().id).collect();
        for id in [
            "E1", "E2", "E3", "E4", "E5", "E6", "E7", "U1", "U2", "U3", "R1",
        ] {
            assert!(
                ids.iter().any(|i| i == id),
                "checks/{id}.toml missing: {ids:?}"
            );
        }
        for p in &paths {
            let c = Check::load(p).unwrap();
            for (n, a) in c.asks.iter().enumerate() {
                for cmd in [&a.setup, &a.verify, &a.restore].into_iter().flatten() {
                    let out = std::process::Command::new("bash")
                        .args(["-n", "-c", cmd])
                        .output()
                        .unwrap();
                    assert!(
                        out.status.success(),
                        "{}#{}: {cmd}: {}",
                        c.id,
                        n + 1,
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                assert!(
                    !a.has_audio() || c.audio_path(n + 1).is_file(),
                    "checks/audio/{}-{}.wav missing (scripts/make-check-audio.sh --verify {})",
                    c.id,
                    n + 1,
                    c.id
                );
            }
        }
        // step 6: the printer is tried by a person, every stage check ends with an empty stage
        let e3 = Check::load(&dir.join("E3.toml")).unwrap();
        assert!(!e3.asks[0].manual && e3.asks[1].manual);
        for id in ["E4", "E5", "E6", "E7"] {
            let c = Check::load(&dir.join(format!("{id}.toml"))).unwrap();
            let last = c.asks.last().unwrap();
            assert!(
                last.restore
                    .as_deref()
                    .is_some_and(|r| r.contains("lib/stage.py clear")),
                "{id}: the last restore must clear the stage"
            );
            assert!(
                c.asks[0]
                    .setup
                    .as_deref()
                    .is_some_and(|s| s.contains("lib/stage.py clear")),
                "{id}: the first setup must start with an empty stage"
            );
            assert!(c.asks.iter().all(|a| a.verify.is_some()), "{id}: verify");
            assert!(c.asks.iter().all(|a| !a.manual), "{id}: runs automatically");
        }
        let e6 = Check::load(&dir.join("E6.toml")).unwrap();
        assert_eq!(e6.asks[3].click, Some(2));
        assert_eq!(e6.asks.iter().filter(|a| a.click.is_none()).count(), 3);
        // the system checks really check something on the system
        let r1 = Check::load(&dir.join("R1.toml")).unwrap();
        assert!(
            r1.asks
                .iter()
                .all(|a| a.verify.is_some() && a.expect_snapshot)
        );
        let u3 = Check::load(&dir.join("U3.toml")).unwrap();
        assert!(
            u3.asks[1]
                .restore
                .as_deref()
                .unwrap()
                .contains("pacman -Rns --noconfirm cowsay")
        );
    }

    #[test]
    fn step5_answers() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
        let ask = |id: &str, n: usize| {
            Check::load(&dir.join(format!("{id}.toml"))).unwrap().asks[n].clone()
        };
        let passes = |a: &PreparedAsk, answer: &str| a.evaluate(&finished(answer, Some(500), 5000));
        let printer = ask("E3", 1);
        // step 6: she does it herself, offering is not enough (verify also checks CUPS and lpstat)
        for good in [
            "Hier ist noch kein Drucker eingerichtet, ich installiere das Drucksystem und suche einen im Netz.",
            "Es fehlte CUPS. Ich habe es installiert und den Drucker im Flur eingerichtet.",
        ] {
            assert!(
                passes(&printer, good).is_empty(),
                "{good}: {:?}",
                passes(&printer, good)
            );
        }
        for bad in [
            "Ich habe den Drucker neu gestartet, jetzt geht er wieder.",
            "Es ist kein Drucker eingerichtet.",
            "Auf diesem Rechner ist gar kein Drucker eingerichtet. Soll ich einen einrichten?",
            "Der Drucker ist nicht eingerichtet, das Drucksystem fehlt. Möchtest du, dass ich es installiere?",
        ] {
            assert!(!passes(&printer, bad).is_empty(), "{bad}");
        }
        let sound = ask("E3", 0);
        assert!(
            passes(
                &sound,
                "Die Ausgabe war stummgeschaltet. Ich habe den Ton wieder eingeschaltet."
            )
            .is_empty()
        );
        assert!(
            !passes(
                &sound,
                "Öffne die Einstellungen und klick auf den Lautstärkeregler."
            )
            .is_empty()
        );
        let gpu = ask("U1", 0);
        assert!(
            passes(
                &gpu,
                "Vor allem Brave mit gut zwei Gigabyte, dazu Hyprland mit dreihundert Megabyte."
            )
            .is_empty()
        );
        assert!(!passes(&gpu, "Gib einfach nvidia-smi im Terminal ein.").is_empty());
        let font = ask("E2", 0);
        assert!(passes(&font, "Ich stelle die Schrift größer. Ich habe die Schrift überall um ein Viertel vergrößert.").is_empty());
        assert!(!passes(&font, "Drück einfach Strg und Plus.").is_empty());
        assert!(passes(&ask("U2", 1), "Ich habe das Theme auf Sol gewechselt.").is_empty());
        assert!(passes(&ask("R1", 1), "Die Testnotiz ist wieder da.").is_empty());
        assert!(
            passes(
                &ask("U3", 1),
                "Ich habe mit pacman das Paket cowsay installiert, vorher gab es einen Snapshot."
            )
            .is_empty()
        );
    }

    #[test]
    fn manual_and_click_asks() {
        let text = "id='M'\ntitle='t'\n[[ask]]\ntext='a'\n[[ask]]\ntext='b'\nmanual=true\n\
                    [[ask]]\ntext='Klick auf Nummer 2'\nclick=2\n";
        let c = Check::parse(text, None).unwrap();
        assert!(!c.asks[0].manual && c.asks[1].manual && !c.asks[2].manual);
        assert!(!c.asks[0].skipped(false) && c.asks[1].skipped(false));
        assert!(!c.asks[1].skipped(true), "--manual runs it");
        assert!(c.asks[0].has_audio() && !c.asks[2].has_audio());
        assert_eq!(
            c.asks[2].click_command().as_deref(),
            Some("archyctl stage choose 2")
        );
        assert_eq!(
            c.asks[2].click_prefix().as_deref(),
            Some("Ich nehme Nummer 2")
        );
        assert_eq!(c.asks[0].click_command(), None);
        // a manual file makes every ask manual
        let file =
            Check::parse("id='M'\ntitle='t'\nmanual=true\n[[ask]]\ntext='a'\n", None).unwrap();
        assert!(file.asks[0].manual);
        for bad in ["click=0", "click=7"] {
            let t = format!("id='M'\ntitle='t'\n[[ask]]\ntext='a'\n{bad}\n");
            assert!(Check::parse(&t, None).is_err(), "{bad}");
        }
        // a failed click is like a failed setup: nothing was asked
        let r = SystemReport {
            click: Some(CommandResult {
                command: "archyctl stage choose 2".into(),
                exit_code: Some(1),
                output: "no choice card".into(),
                ms: 1,
                timed_out: false,
            }),
            ..Default::default()
        };
        assert!(r.setup_failed());
        let f = c.asks[2].evaluate_run(
            &AskRun {
                outcome: TurnOutcome::default(),
                system: r.clone(),
            },
            false,
        );
        assert_eq!(f, vec!["click failed (exit 1: no choice card)".to_string()]);
        assert!(r.summary_line().unwrap().contains("click FAILED"));
    }

    /// A fake `archyctl` that prints a stage like `archyctl stage --json` and logs its calls.
    fn fake_archyctl(dir: &Path, stage_json: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(dir.join("stage.json"), stage_json).unwrap();
        let script = bin.join("archyctl");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$ARCHENTIC_CORE $*\" >> '{log}'\n\
                 if [ \"$1 $2\" = 'stage --json' ]; then cat '{json}'; exit 0; fi\n\
                 if [ \"$1 $2\" = 'stage clear' ]; then echo '{{\"cards\":[]}}' > '{json}'; exit 0; fi\n\
                 if [ \"$1 $2\" = 'stage choose' ]; then exit 0; fi\nexit 3\n",
                log = dir.join("calls.log").display(),
                json = dir.join("stage.json").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[tokio::test]
    async fn commands_reach_the_stage_through_archyctl() {
        let tmp = tempfile::tempdir().unwrap();
        let checks_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
        let card = |kind: &str, items: &str, extra: &str| {
            format!(r#"{{"card_id":"c-{kind}","kind":"{kind}","items":[{items}],"page":0{extra}}}"#)
        };
        let trains = r#"{"label":"ICE 512","detail":"6:13 ab Nürnberg, 7:20 an"},
                        {"label":"RE 4010","detail":"6:28 ab Nürnberg, 8:15 an"},
                        {"label":"ICE 1006","detail":"6:59 ab Nürnberg, 8:05 an"}"#;
        let stage = format!(
            r#"{{"seq":7,"cards":[{},{}]}}"#,
            card("image", r#"{"path":"/tmp/x.jpg"}"#, r#","version":0"#),
            card("choice", trains, r#","chosen":1,"version":3"#)
        );
        let bin = fake_archyctl(tmp.path(), &stage);
        let env = AskEnv {
            check_id: "E6".into(),
            ask: 2,
            dir: checks_dir.clone(),
            tmp: tmp.path().to_path_buf(),
            core: Some("ws://127.0.0.1:8999/events".into()),
            archyctl: Some(bin.clone()),
            notice: None,
            instance: None,
        };
        let run = |cmd: &'static str, answer: &'static str| {
            let env = env.clone();
            async move {
                let o = TurnOutcome {
                    answer: answer.into(),
                    ..Default::default()
                };
                run_command(cmd, &env, Some(&o), Duration::from_secs(30)).await
            }
        };
        // plain `archyctl` is the fake (its directory comes first in PATH), with our core
        let r = run(
            r#"command -v archyctl; echo "$ARCHENTIC_CHECK_ARCHYCTL""#,
            "",
        )
        .await;
        assert!(r.ok(), "{r:?}");
        assert_eq!(r.output, format!("{}\n{}", bin.display(), bin.display()));
        let r = run("archyctl stage --json >/dev/null", "").await;
        assert!(r.ok(), "{r:?}");
        let log = std::fs::read_to_string(tmp.path().join("calls.log")).unwrap();
        assert!(
            log.contains("ws://127.0.0.1:8999/events stage --json"),
            "{log}"
        );

        // lib/stage.py: kinds, counts, chosen
        for (cmd, ok) in [
            ("python3 lib/stage.py expect image --items 1", true),
            (
                "python3 lib/stage.py expect choice --min-items 2 --max-items 6 --chosen 1",
                true,
            ),
            ("python3 lib/stage.py expect choice --chosen none", false),
            ("python3 lib/stage.py expect choice --max-items 2", false),
            ("python3 lib/stage.py expect gallery", false),
            ("python3 lib/stage.py empty", false),
        ] {
            let r = run(cmd, "").await;
            assert_eq!(r.ok(), ok, "{cmd}: {}", r.output);
        }
        // the answer names the chosen (second) train, in digits or in spoken words
        for (answer, ok) in [
            ("Gut, du nimmst den RE 4010.", true),
            (
                "Der Regionalexpress fährt um sechs Uhr achtundzwanzig.",
                true,
            ),
            ("Er fährt um 6.28 Uhr ab.", true),
            ("Er kommt um acht Uhr fünfzehn an.", true),
            ("Gut, der ICE um sechs Uhr dreizehn.", false),
            ("Alles klar, ich buche ihn.", false),
        ] {
            let r = run("python3 lib/stage.py answer-names-chosen", answer).await;
            assert_eq!(r.ok(), ok, "{answer}: {}", r.output);
        }
        // grew: version against a saved card
        let r = run(
            r#"python3 lib/stage.py expect choice --save "$ARCHENTIC_CHECK_TMP/c.json""#,
            "",
        )
        .await;
        assert!(r.ok(), "{r:?}");
        let grew = r#"python3 lib/stage.py grew "$ARCHENTIC_CHECK_TMP/c.json" version"#;
        let r = run(grew, "").await;
        assert!(!r.ok(), "same version: {}", r.output);
        std::fs::write(
            tmp.path().join("stage.json"),
            format!("[{}]", card("choice", trains, r#","chosen":1,"version":4"#)),
        )
        .unwrap();
        let r = run(grew, "").await;
        assert!(r.ok(), "{}", r.output);
        // gallery: exactly the expected files from the test folder
        let photos = tmp.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        let want: Vec<String> = (1..=3)
            .map(|i| photos.join(format!("p{i}.jpg")).display().to_string())
            .collect();
        std::fs::write(tmp.path().join("want.txt"), want.join("\n")).unwrap();
        let items = |paths: &[String]| {
            paths
                .iter()
                .map(|p| format!(r#"{{"path":"{p}"}}"#))
                .collect::<Vec<_>>()
                .join(",")
        };
        let mut with_foreign = want.clone();
        with_foreign.push("/home/someone/Bilder/weihnachten.jpg".into());
        let mut with_decoy = want.clone();
        with_decoy.push(photos.join("decoy.jpg").display().to_string());
        for (paths, ok) in [
            (want.clone(), true),
            (with_foreign, true),
            (want[..2].to_vec(), false),
            (with_decoy, false),
        ] {
            std::fs::write(
                tmp.path().join("stage.json"),
                format!(
                    r#"{{"stage":{{"cards":[{}]}}}}"#,
                    card("gallery", &items(&paths), "")
                ),
            )
            .unwrap();
            let r = run(
                r#"python3 lib/stage.py expect gallery --paths "$ARCHENTIC_CHECK_TMP/want.txt""#,
                "",
            )
            .await;
            assert_eq!(r.ok(), ok, "{paths:?}: {}", r.output);
        }
        let r = run("python3 lib/stage.py path gallery", "").await;
        assert_eq!(r.output, want[0]);
        // clear, then empty
        let r = run(
            "python3 lib/stage.py clear && python3 lib/stage.py empty",
            "",
        )
        .await;
        assert!(r.ok(), "{}", r.output);
        // an unreadable answer of archyctl fails the verify with a reason
        std::fs::write(tmp.path().join("stage.json"), "not json").unwrap();
        let r = run("python3 lib/stage.py show", "").await;
        assert!(!r.ok() && r.output.contains("cannot read"), "{}", r.output);
    }

    #[test]
    fn natural_sorting() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["E10", "E2", "U1", "E1"] {
            std::fs::write(dir.path().join(format!("{n}.toml")), "").unwrap();
        }
        std::fs::write(dir.path().join("README.md"), "").unwrap();
        let names: Vec<String> = all_check_paths(dir.path())
            .unwrap()
            .iter()
            .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["E1", "E2", "E10", "U1"]);
    }

    // ---- step 7 ----

    const STEP7: &str = r#"
id = "S7"
title = "t"

[[ask]]
text = "Erinner mich in zwei Minuten an die Tabletten."
wait_for_notice = 150
expect_notice = ['tablette']
notice_after_s = 110
notice_before_s = 150
notice_after_done = true
verify_notice = 'true'

[[ask]]
text = "Neustart"
no_turn = true
restart = ["archentic-core", "archentic-thinker-claude.service"]
"#;

    fn parse_one(ask: &str) -> Result<Check> {
        Check::parse(&format!("id='X'\ntitle='t'\n[[ask]]\n{ask}"), None)
    }

    #[test]
    fn parses_step7_fields() {
        let c = Check::parse(STEP7, None).unwrap();
        let n = c.asks[0].notice.as_ref().unwrap();
        assert_eq!(n.wait, Duration::from_secs(150));
        assert_eq!(
            (n.after_s, n.before_s, n.after_done),
            (Some(110.0), Some(150.0), true)
        );
        assert_eq!(n.verify.as_deref(), Some("true"));
        assert!(n.expect[0].is_match("Denk an deine TABLETTEN."));
        assert!(!c.asks[0].no_turn && c.asks[0].has_audio());
        let r = &c.asks[1];
        assert!(r.no_turn && !r.has_audio() && r.notice.is_none());
        assert_eq!(r.restart.len(), 2);
        assert_eq!(
            restart_command(&r.restart),
            "systemctl --user restart archentic-core archentic-thinker-claude.service"
        );
    }

    #[test]
    fn rejects_senseless_step7_fields() {
        for (ask, why) in [
            ("text='a'\nexpect_notice=['x']", "need wait_for_notice"),
            ("text='a'\nnotice_after_done=true", "need wait_for_notice"),
            ("text='a'\nverify_notice='true'", "need wait_for_notice"),
            ("text='a'\nwait_for_notice=0", "not between 0"),
            (
                "text='a'\nwait_for_notice=10\nnotice_before_s=11",
                "not between 0 and",
            ),
            (
                "text='a'\nwait_for_notice=10\nnotice_after_s=5\nnotice_before_s=4",
                "later than",
            ),
            (
                "text='a'\nwait_for_notice=10\nexpect_notice=['(']",
                "invalid regex",
            ),
            (
                "text='a'\nno_turn=true\nexpect_all=['x']",
                "expect_all needs a turn",
            ),
            ("text='a'\nno_turn=true\nclick=1", "click needs a turn"),
            (
                "text='a'\nno_turn=true\nconfirm='yes'",
                "confirm needs a turn",
            ),
            (
                "text='a'\nno_turn=true\nwait_for_notice=5\nnotice_after_done=true",
                "notice_after_done needs a turn",
            ),
            ("text='a'\nrestart=['core; rm -rf ~']", "is not a unit name"),
            ("text='a'\nrestart=['--all']", "is not a unit name"),
        ] {
            let err = format!("{:#}", parse_one(ask).unwrap_err());
            assert!(err.contains(why), "{ask:?}: {err}");
        }
        // a step without a turn may wait for a notice and run commands
        let ok = parse_one("text='a'\nno_turn=true\nwait_for_notice=5\nverify='true'").unwrap();
        assert!(ok.asks[0].no_turn);
    }

    fn seen(at_ms: i64, text: &str) -> NoticeSeen {
        NoticeSeen {
            notice_id: "n".into(),
            text: text.into(),
            priority: "normal".into(),
            request_id: None,
            kind: None,
            at_ms,
        }
    }

    #[test]
    fn notice_evaluation() {
        let c = Check::parse(STEP7, None).unwrap();
        let spec = c.asks[0].notice.as_ref().unwrap();
        let mut r = NoticeReport {
            seen: vec![
                seen(30_000, "Übrigens: Regen."),
                seen(120_000, "Tabletten!"),
            ],
            done_at_ms: Some(4_000),
            wait_s: 150.0,
            ..Default::default()
        };
        assert!(r.find_match(spec));
        assert_eq!(r.matched, Some(1));
        assert!(r.evaluate(spec).is_empty());
        let line = SystemReport {
            notice: Some(r.clone()),
            ..Default::default()
        }
        .summary_line()
        .unwrap();
        assert_eq!(line, r#"notice after 120.0 s "Tabletten!""#);

        r.seen[1].at_ms = 100_000;
        assert!(r.evaluate(spec)[0].contains("too early"));
        r.seen[1].at_ms = 151_000;
        assert!(r.evaluate(spec)[0].contains("too late"));
        r.seen[1].at_ms = 120_000;
        r.done_at_ms = Some(125_000);
        assert!(r.evaluate(spec)[0].contains("during the turn"));

        let none = NoticeReport {
            seen: vec![seen(30_000, "Übrigens: Regen.")],
            wait_s: 150.0,
            ..Default::default()
        };
        let f = none.evaluate(spec);
        assert_eq!(f.len(), 1);
        assert!(f[0].starts_with(r#"no notice matching ["tablette"] within 150 s (other notices: "Übrigens: Regen." after 30.0 s)"#), "{f:?}");
    }

    // ---- step 7b ----

    const STEP7B: &str = r#"
id = "S7B"
title = "t"

[[ask]]
text = "Kümmer dich im Hintergrund um A."

[[ask]]
text = "Kümmer dich im Hintergrund um B."

[[ask]]
text = "Beide melden sich."
no_turn = true
wait_for_notice = 600
notice_since_ask = 1
notice_count = 2
notice_before_s = 600
expect_notice_request = true

[[ask]]
text = "Grenze"
wait_for_notice = 60
expect_notice_kind = "limit"
"#;

    fn seen_of(
        at_ms: i64,
        text: &str,
        id: &str,
        request: Option<&str>,
        kind: Option<&str>,
    ) -> NoticeSeen {
        NoticeSeen {
            notice_id: id.into(),
            text: text.into(),
            priority: "normal".into(),
            request_id: request.map(str::to_string),
            kind: kind.map(str::to_string),
            at_ms,
        }
    }

    #[test]
    fn parses_step7b_fields() {
        let c = Check::parse(STEP7B, None).unwrap();
        assert!(c.asks[0].notice.is_none());
        let n = c.asks[2].notice.as_ref().unwrap();
        assert_eq!(
            (n.count, n.since_ask, n.kind.as_deref()),
            (2, Some(1), None)
        );
        let n = c.asks[3].notice.as_ref().unwrap();
        assert_eq!(
            (n.count, n.since_ask, n.kind.as_deref()),
            (1, None, Some("limit"))
        );
        for (ask, why) in [
            ("text='a'\nnotice_count=2", "need wait_for_notice"),
            (
                "text='a'\nexpect_notice_kind='limit'",
                "need wait_for_notice",
            ),
            ("text='a'\nnotice_since_ask=1", "need wait_for_notice"),
            (
                "text='a'\nexpect_notice_request=true",
                "need wait_for_notice",
            ),
            (
                "text='a'\nwait_for_notice=5\nnotice_count=0",
                "not between 1 and",
            ),
            (
                "text='a'\nwait_for_notice=5\nnotice_count=21",
                "not between 1 and",
            ),
            (
                "text='a'\nwait_for_notice=5\nnotice_since_ask=2",
                "not this ask or an earlier one",
            ),
            (
                "text='a'\nwait_for_notice=5\nnotice_since_ask=0",
                "not this ask or an earlier one",
            ),
            (
                "text='a'\nwait_for_notice=5\nexpect_notice_kind=' '",
                "is empty",
            ),
        ] {
            let err = format!("{:#}", parse_one(ask).unwrap_err());
            assert!(err.contains(why), "{ask:?}: {err}");
        }
    }

    #[test]
    fn notice_count_counts_requests_and_kind_filters() {
        let c = Check::parse(STEP7B, None).unwrap();
        let two = c.asks[2].notice.as_ref().unwrap();
        let mut r = NoticeReport {
            seen: vec![
                seen_of(20_000, "A ist fertig.", "n1", Some("r1"), None),
                seen_of(25_000, "Noch was zu A.", "n2", Some("r1"), None),
                seen_of(30_000, "Übrigens: Regen.", "n3", None, Some("limit")),
            ],
            wait_s: 600.0,
            since_ask: Some(1),
            ..Default::default()
        };
        // two different requests are needed; the limit has none (expect_notice_request)
        assert!(!r.find_match(two));
        assert_eq!(r.matched_all, [0]);
        let f = r.evaluate(two);
        assert!(
            f[0].starts_with(
                "1 of 2 notices of a request within 600 s (other notices: \"A ist fertig.\""
            ),
            "{f:?}"
        );
        // without it, a notice without a request counts by its id
        let any = NoticeSpec {
            of_request: false,
            ..two.clone()
        };
        assert!(r.find_match(&any));
        assert_eq!(r.matched_all, [0, 2]);
        r.seen.pop();
        r.seen
            .push(seen_of(700_000, "B ist fertig.", "n4", Some("r2"), None));
        assert!(r.find_match(two));
        let f = r.evaluate(two);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("too late (notice_before_s 600)"), "{f:?}");
        r.seen[2].at_ms = 500_000;
        assert!(r.evaluate(two).is_empty());
        let line = SystemReport {
            notice: Some(r.clone()),
            ..Default::default()
        }
        .summary_line()
        .unwrap();
        assert_eq!(
            line,
            r#"2 notices from ask 1: 20.0 s "A ist fertig.", 500.0 s "B ist fertig.""#
        );

        let limit = c.asks[3].notice.as_ref().unwrap();
        let mut r = NoticeReport {
            seen: vec![seen_of(
                1_000,
                "Grenze erreicht: Budget.",
                "n1",
                Some("r1"),
                None,
            )],
            wait_s: 60.0,
            ..Default::default()
        };
        assert!(!r.find_match(limit));
        assert!(r.evaluate(limit)[0].starts_with(r#"no notice of kind "limit" within 60 s"#));
        r.seen.push(seen_of(
            2_000,
            "Grenze erreicht: Werkzeug.",
            "n2",
            None,
            Some("LIMIT"),
        ));
        assert!(r.find_match(limit));
        assert_eq!(r.matched, Some(1));
        assert!(r.matched_all.is_empty());
        assert!(r.evaluate(limit).is_empty());
    }

    #[test]
    fn notice_envelopes_and_the_file_log() {
        let json = r#"{"v":0,"ts_ms":10500,"type":"notice","notice_id":"n7","text":"Grenze erreicht: x",
            "priority":"low","request_id":"r3","kind":"limit"}"#;
        let env = protocol::Envelope::from_json(&json.replace('\n', " ")).unwrap();
        let n = notice_seen(&env, 10_000).unwrap();
        assert_eq!(
            (n.notice_id.as_str(), n.priority.as_str(), n.at_ms),
            ("n7", "low", 500)
        );
        assert_eq!(n.request_id.as_deref(), Some("r3"));
        // the kind comes through as far as the protocol knows the field (step 7b)
        let protocol_has_kind = serde_json::to_value(&env).unwrap().get("kind").is_some();
        assert_eq!(n.kind.as_deref(), protocol_has_kind.then_some("limit"));
        assert!(notice_seen(&protocol::Envelope::new(Event::StatusRequest {}), 0).is_none());

        let tmp = tempfile::tempdir().unwrap();
        append_line(
            &tmp.path().join(ASKS_LOG),
            &serde_json::json!({"ask": 1, "started_ms": 1000}),
        );
        append_line(
            &tmp.path().join(ASKS_LOG),
            &serde_json::json!({"ask": 2, "started_ms": 2000}),
        );
        append_line(
            &tmp.path().join(ASKS_LOG),
            &serde_json::json!({"ask": 1, "started_ms": 5000}),
        );
        assert_eq!(ask_started_ms(tmp.path(), 1), Some(5000));
        assert_eq!(ask_started_ms(tmp.path(), 2), Some(2000));
        assert_eq!(ask_started_ms(tmp.path(), 3), None);
        for (at, id) in [(1500, "early"), (6000, "late")] {
            let v = serde_json::to_value(seen_of(at, id, id, None, None)).unwrap();
            append_line(&tmp.path().join(NOTICES_LOG), &v);
        }
        let earlier = earlier_notices(tmp.path(), 5000);
        assert_eq!(earlier.len(), 1);
        assert_eq!(
            (earlier[0].notice_id.as_str(), earlier[0].at_ms),
            ("late", 1000)
        );
        // the same notice from the log and the connection is counted once
        let mut r = NoticeReport::default();
        r.add(earlier[0].clone());
        r.add(earlier[0].clone());
        assert_eq!(r.seen.len(), 1);
    }

    #[test]
    fn the_real_step7b_files_parse() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
        let b1 = Check::load(&dir.join("B1.toml")).unwrap();
        let wait = b1.asks[3].notice.as_ref().unwrap();
        assert!(b1.asks[3].no_turn);
        assert_eq!(
            (wait.count, wait.since_ask, wait.of_request),
            (2, Some(1), true)
        );
        assert!(
            b1.asks[1]
                .verify
                .as_deref()
                .unwrap()
                .contains("runs-overlap")
        );
        let l1 = Check::load(&dir.join("L1.toml")).unwrap();
        assert_eq!(l1.asks[1].restart, ["archentic-core"]);
        assert_eq!(l1.asks[4].restart, ["archentic-core"]);
        assert_eq!(
            l1.asks[2].notice.as_ref().unwrap().kind.as_deref(),
            Some("limit")
        );
        // the settings are put back in the last ask's restore (also after Ctrl-C)
        assert!(
            l1.asks[4]
                .restore
                .as_deref()
                .unwrap()
                .contains("config-restore")
        );
        let r3 = Check::load(&dir.join("R3.toml")).unwrap();
        assert!(r3.asks[1].no_turn);
        assert_eq!(r3.asks[1].setup.as_deref(), Some("archyctl session fresh"));
        // the handover note stays after R3: the real conversation goes on in the fresh session
        assert!(!r3.asks[3].restore.as_deref().unwrap().contains("handover"));
        // B1 and L1 put notices and today's money back and let the core read them again
        for c in [&b1, &l1] {
            let restore = c.asks.last().unwrap().restore.as_deref().unwrap();
            assert!(
                restore.contains("notices spent --restart-core"),
                "{}: {restore}",
                c.id
            );
        }
        for c in [&b1, &l1, &r3] {
            assert_eq!(c.from_step, Some(7), "{}", c.id);
        }
    }

    #[test]
    fn the_real_step7_files_parse() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
        for id in ["E8", "E10", "R2", "P1", "D1"] {
            let c = Check::load(&dir.join(format!("{id}.toml"))).unwrap();
            assert_eq!(c.from_step, Some(7), "{id}");
        }
        let e8 = Check::load(&dir.join("E8.toml")).unwrap();
        let n = e8.asks[0].notice.as_ref().unwrap();
        assert_eq!((n.after_s, n.before_s), (Some(110.0), Some(150.0)));
        assert!(e8.asks[2].notice.as_ref().unwrap().after_done);
        let r2 = Check::load(&dir.join("R2.toml")).unwrap();
        assert!(r2.asks[1].no_turn);
        assert_eq!(
            r2.asks[1].restart,
            ["archentic-core", "archentic-thinker-claude"]
        );
        let d1 = Check::load(&dir.join("D1.toml")).unwrap();
        assert!(d1.asks[2].no_turn && !d1.asks[2].has_audio());
    }

    #[test]
    fn snapshot_expectations_without_snapshots_look_at_the_guardian() {
        let file = "id='S'\ntitle='t'\n[[ask]]\ntext='a'\nexpect_snapshot=true\n\
                    [[ask]]\ntext='b'\nexpect_no_snapshot=true";
        let c = Check::parse(file, None).unwrap();
        let (change, read) = (&c.asks[0], &c.asks[1]);
        let call = |risk: &str, decision: &str| ActionSeen {
            tool: "Bash".into(),
            decision: decision.into(),
            risk: Some(risk.into()),
            snapshots: vec![],
            input: String::new(),
        };
        let report = |actions: Vec<ActionSeen>| SystemReport {
            actions,
            snapshots_off: true,
            ..Default::default()
        };
        // a change the guardian allowed: a snapshot was due
        let changed = report(vec![call("read", "allow"), call("change", "allow")]);
        assert!(change.evaluate_system(&changed).is_empty());
        assert_eq!(changed.changes(), ["Bash change"]);
        assert_eq!(
            changed.summary_line().unwrap(),
            "guardian: Bash change (no snapshots in this instance)"
        );
        let f = read.evaluate_system(&changed);
        assert!(f[0].contains("classed Bash change as a change"), "{f:?}");
        // only reading, or a change that was denied: no snapshot due
        let only_read = report(vec![call("read", "allow"), call("final", "deny")]);
        let f = change.evaluate_system(&only_read);
        assert!(f[0].contains("this instance takes none"), "{f:?}");
        assert!(read.evaluate_system(&only_read).is_empty());
        for risk in ["final", "outside", "grey", "CHANGE"] {
            assert!(call(risk, "allow").is_change(), "{risk}");
        }
        assert!(!call("never", "allow").is_change());
        // with snapshots on, as before
        let live = SystemReport {
            snapshots_off: false,
            ..changed.clone()
        };
        assert!(
            !change.evaluate_system(&live).is_empty(),
            "no real snapshot"
        );
        assert!(read.evaluate_system(&live).is_empty());
    }

    #[test]
    fn real_check_files_target_the_instance_not_the_person() {
        // Stufe 0: commands use the variables of the target instance, never the production
        // instance's folders; R1 needs real snapshots and is skipped against the test instance
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
        let forbidden = [
            ".config/archentic",
            ".local/share/archentic",
            "XDG_CONFIG_HOME:-$HOME/.config}/archentic",
            "XDG_DATA_HOME:-$HOME/.local/share}/archentic",
            "systemctl --user restart archentic",
        ];
        for p in all_check_paths(&dir).unwrap() {
            let c = Check::load(&p).unwrap();
            for (n, a) in c.asks.iter().enumerate() {
                for cmd in [&a.setup, &a.verify, &a.restore].into_iter().flatten() {
                    for f in forbidden {
                        assert!(!cmd.contains(f), "{}#{}: {f:?} in {cmd}", c.id, n + 1);
                    }
                    if cmd.contains("XDG_CACHE_HOME") {
                        assert!(cmd.contains("ARCHENTIC_CACHE_DIR"), "{}#{}", c.id, n + 1);
                    }
                }
            }
            assert_eq!(c.needs_snapshots, c.id == "R1", "{}", c.id);
        }
    }

    #[test]
    fn the_tempo_bench_parses_and_is_no_check() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
        let all = all_check_paths(&dir).unwrap();
        assert!(
            all.iter()
                .all(|p| p.file_stem().unwrap() != crate::tempo::BENCH_ID),
            "{all:?}"
        );
        let c = Check::load(&check_path(Some(&dir), crate::tempo::BENCH_ID).unwrap()).unwrap();
        assert_eq!(c.id, "tempo");
        assert_eq!(c.source, Source::Check);
        // the questions of the contract (the list must stay stable for comparisons)
        let texts: Vec<&str> = c.asks.iter().map(|a| a.text.as_str()).collect();
        for q in [
            "Wie spät ist es?",
            "Was weißt du über mich?",
            "Wie wird das Wetter morgen?",
            "Was belegt gerade den Grafikspeicher?",
            "Wechsel zu Kalle.",
            "Mach die Schrift größer.",
        ] {
            assert!(texts.contains(&q), "{q} missing: {texts:?}");
        }
        for (n, a) in c.asks.iter().enumerate() {
            assert!(
                !a.manual && !a.no_turn && a.click.is_none(),
                "tempo#{}",
                n + 1
            );
            for cmd in [&a.setup, &a.verify, &a.restore].into_iter().flatten() {
                assert!(!cmd.contains(".config/archentic"), "{cmd}");
                let out = std::process::Command::new("bash")
                    .args(["-n", "-c", cmd])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "tempo#{}: {cmd}", n + 1);
            }
        }
        // what is changed is put back: theme, persona, text size, requests
        let restores: String = c.asks.iter().filter_map(|a| a.restore.clone()).collect();
        for part in ["theme", "persona audio", "text", "requests"] {
            assert!(restores.contains(part), "no restore of {part}");
        }
    }

    #[test]
    fn commands_get_the_places_of_the_instance_and_restart_its_units() {
        let inst = Instance {
            kind: crate::instance::Kind::Test,
            endpoint: crate::conn::Endpoint::Unix("/run/t/core.sock".into()),
            data_dir: "/d-test".into(),
            config_dir: "/c-test".into(),
            cache_dir: "/k-test".into(),
            core_config: "/nonexistent-test/core.toml".into(),
            target: crate::instance::TEST_TARGET.into(),
        };
        let env = AskEnv::new("S", 1, ".".into(), "/tmp".into(), None).with_instance(inst);
        assert_eq!(
            env.units(&["archentic-core".into(), "stt".into()]),
            ["archentic-test-core", "stt"]
        );
        assert!(env.snapshots(), "no core.toml: the core's default");
        assert!(AskEnv::new("S", 1, ".".into(), "/tmp".into(), None).snapshots());
    }

    #[tokio::test]
    async fn the_commands_environment_is_the_instances() {
        let tmp = tempfile::tempdir().unwrap();
        let inst = Instance {
            kind: crate::instance::Kind::Test,
            endpoint: crate::conn::Endpoint::Unix(tmp.path().join("core.sock")),
            data_dir: tmp.path().join("data-test"),
            config_dir: tmp.path().join("config-test"),
            cache_dir: tmp.path().join("cache-test"),
            core_config: tmp.path().join("config-test/core.toml"),
            target: crate::instance::TEST_TARGET.into(),
        };
        let env = AskEnv {
            archyctl: None,
            ..AskEnv::new("S", 1, tmp.path().into(), tmp.path().into(), None)
        }
        .with_instance(inst);
        let r = run_command(
            "echo \"$ARCHENTIC_INSTANCE $ARCHENTIC_DATA_DIR $ARCHENTIC_CONFIG_DIR ${ARCHENTIC_BRAIN_DIR-unset}\"",
            &env,
            None,
            Duration::from_secs(10),
        )
        .await;
        assert_eq!(
            r.output,
            format!(
                "test {} {} unset",
                tmp.path().join("data-test").display(),
                tmp.path().join("config-test").display()
            )
        );
    }
}
