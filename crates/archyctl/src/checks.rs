//! Test requests (`checks/<ID>.toml`): parsing, evaluating expectations, recording results.
//!
//! The file format is described in `checks/README.md`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use protocol::{Source, Timings};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::turn::TurnOutcome;

/// Default time a single ask may take before archyctl gives up.
pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;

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
    /// Free text: why these expectations.
    #[serde(default)]
    pub note: Option<String>,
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
}

/// A parsed and validated check file.
#[derive(Debug, Clone)]
pub struct Check {
    pub id: String,
    pub title: String,
    pub from_step: Option<u32>,
    pub source: Source,
    pub asks: Vec<PreparedAsk>,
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
            });
        }
        Ok(Check {
            id: file.id,
            title: file.title,
            from_step: file.from_step,
            source: file.source,
            asks,
        })
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let stem = path.file_stem().and_then(|s| s.to_str());
        Self::parse(&text, stem).with_context(|| format!("in {}", path.display()))
    }
}

impl PreparedAsk {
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
        failures
    }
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

/// All check files in `dir`, sorted naturally (E1, E2, …, E10, U1, …).
pub fn all_check_paths(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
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
    pub cost_usd: Option<f64>,
    pub turn_id: Option<String>,
    pub cancelled: bool,
}

/// `$XDG_DATA_HOME/archentic/checks.jsonl`, default `~/.local/share/archentic/checks.jsonl`.
pub fn results_path() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| ".".into());
            home.join(".local/share")
        });
    data.join("archentic").join("checks.jsonl")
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
}
