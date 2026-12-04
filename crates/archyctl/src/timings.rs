//! `archyctl timings`: the voice timings the core appends to `timings.jsonl`.
//!
//! One line per spoken turn: `{ts_ms, turn_id, text, timings: VoiceTimings}`, written by the core
//! once the first sound of the answer is known (or 30 s after `done`, then without
//! `to_first_sound_ms`).
//!
//! Since Tempo (part A) the file also has lines with only the `tempo` of a turn (typed turns, or a
//! spoken turn whose first sound came before its end): they are no voice timings and are left out
//! here (see `archyctl tempo`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{Local, TimeZone};
use protocol::VoiceTimings;
use serde::{Deserialize, Serialize};

use crate::format::short;

/// One line of `timings.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimingRecord {
    /// Wall clock (ms since epoch) when the line was written.
    #[serde(default)]
    pub ts_ms: u64,
    #[serde(default)]
    pub turn_id: String,
    /// What the person said (the recognised text).
    #[serde(default)]
    pub text: String,
    pub timings: VoiceTimings,
}

/// Where archentic keeps its data: `$ARCHENTIC_DATA_DIR` (same variable as the core), else
/// `$XDG_DATA_HOME/archentic`, else `~/.local/share/archentic`.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("ARCHENTIC_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(d);
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| ".".into());
            home.join(".local/share")
        });
    data.join("archentic")
}

/// `<data dir>/timings.jsonl`
pub fn timings_path() -> PathBuf {
    data_dir().join("timings.jsonl")
}

/// Parse the file's text. Lines that are empty or not understood are skipped and counted; lines
/// without voice timings (only a turn's `tempo`) are skipped without counting.
pub fn parse(text: &str) -> (Vec<TimingRecord>, usize) {
    let mut records = Vec::new();
    let mut skipped = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<TimingRecord>(line) {
            Ok(r) => records.push(r),
            Err(_) => {
                let tempo_only = serde_json::from_str::<serde_json::Value>(line)
                    .is_ok_and(|v| v.get("timings").is_none() && v.get("tempo").is_some());
                if !tempo_only {
                    skipped += 1;
                }
            }
        }
    }
    (records, skipped)
}

/// Read the last `n` records (all if `n` is 0). A missing file is an error with a hint.
pub fn read_last(path: &Path, n: usize) -> Result<(Vec<TimingRecord>, usize)> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!(
                "no voice timings yet: {} does not exist (the core writes it after every spoken turn)",
                path.display()
            )
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let (mut records, skipped) = parse(&text);
    if n > 0 && records.len() > n {
        records.drain(..records.len() - n);
    }
    Ok((records, skipped))
}

/// Median and maximum of one column (`None` values are left out).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct Stat {
    pub count: usize,
    pub median: Option<u64>,
    pub max: Option<u64>,
}

/// Median (for an even count the mean of the two middle values, rounded down) and maximum.
pub fn stat(values: impl IntoIterator<Item = Option<u64>>) -> Stat {
    let mut v: Vec<u64> = values.into_iter().flatten().collect();
    v.sort_unstable();
    let median = match v.len() {
        0 => None,
        n if n % 2 == 1 => Some(v[n / 2]),
        n => Some((v[n / 2 - 1] + v[n / 2]) / 2),
    };
    Stat {
        count: v.len(),
        median,
        max: v.last().copied(),
    }
}

/// Statistics over all columns.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Stats {
    pub to_text_ms: Stat,
    pub to_first_text_ms: Stat,
    pub to_first_sound_ms: Stat,
    pub stt_ms: Stat,
    pub tts_first_chunk_ms: Stat,
}

pub fn stats(records: &[TimingRecord]) -> Stats {
    let col = |f: fn(&VoiceTimings) -> Option<u64>| stat(records.iter().map(|r| f(&r.timings)));
    Stats {
        to_text_ms: col(|t| Some(t.to_text_ms)),
        to_first_text_ms: col(|t| t.to_first_text_ms),
        to_first_sound_ms: col(|t| t.to_first_sound_ms),
        stt_ms: col(|t| Some(t.stt_ms)),
        tts_first_chunk_ms: col(|t| t.tts_first_chunk_ms),
    }
}

/// `1.23` (seconds, two decimals) or `–`.
fn secs(ms: Option<u64>) -> String {
    ms.map(|ms| format!("{:.2}", ms as f64 / 1000.0))
        .unwrap_or_else(|| "–".into())
}

fn clock(ts_ms: u64) -> String {
    Local
        .timestamp_millis_opt(ts_ms as i64)
        .single()
        .map(|t| t.format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "?".into())
}

/// The table for the terminal: one row per turn, then median and maximum. Times in seconds,
/// all measured from releasing the talk key.
pub fn table(records: &[TimingRecord]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<14}  {:>6}  {:>6}  {:>6}  {:>6}  {:>6}  {}\n",
        "when", "text", "word", "sound", "stt", "tts", "said"
    ));
    for r in records {
        let t = &r.timings;
        out.push_str(&format!(
            "{:<14}  {:>6}  {:>6}  {:>6}  {:>6}  {:>6}  {}\n",
            clock(r.ts_ms),
            secs(Some(t.to_text_ms)),
            secs(t.to_first_text_ms),
            secs(t.to_first_sound_ms),
            secs(Some(t.stt_ms)),
            secs(t.tts_first_chunk_ms),
            short(&r.text, 50)
        ));
    }
    let s = stats(records);
    let row = |name: &str, f: fn(&Stat) -> Option<u64>| {
        format!(
            "{:<14}  {:>6}  {:>6}  {:>6}  {:>6}  {:>6}\n",
            name,
            secs(f(&s.to_text_ms)),
            secs(f(&s.to_first_text_ms)),
            secs(f(&s.to_first_sound_ms)),
            secs(f(&s.stt_ms)),
            secs(f(&s.tts_first_chunk_ms)),
        )
    };
    out.push_str(&row("median", |s| s.median));
    out.push_str(&row("max", |s| s.max));
    out.push_str(
        "seconds after releasing the key: text = recognised text at the core, word = first word \
         of the answer, sound = first sound; stt / tts = the services' own latency\n",
    );
    out
}

/// What `archyctl timings --json` prints.
#[derive(Debug, Serialize)]
pub struct JsonReport<'a> {
    pub path: String,
    pub turns: &'a [TimingRecord],
    pub stats: Stats,
    /// Lines in the file that could not be read.
    pub skipped: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
{"ts_ms":1796070559000,"turn_id":"t1","text":"Wie spät ist es in New York?","timings":{"stt_ms":200,"to_text_ms":260,"to_first_text_ms":1400,"to_first_sound_ms":1900,"tts_first_chunk_ms":350}}
not json at all
{"ts_ms":1796070600000,"turn_id":"t2","text":"Wie wird das Wetter morgen?","timings":{"stt_ms":300,"to_text_ms":380,"to_first_text_ms":2100,"to_first_sound_ms":null,"tts_first_chunk_ms":null}}

{"ts_ms":1796070700000,"turn_id":"t3","text":"Hallo","timings":{"stt_ms":100,"to_text_ms":150,"to_first_text_ms":900,"to_first_sound_ms":1300,"tts_first_chunk_ms":300}}
{"ts_ms":1796070800000,"turn_id":"t4","text":"getippt","tempo":{"model_calls_before_text":1,"total_ms":900}}
"#;

    #[test]
    fn parses_and_skips_bad_lines() {
        let (r, skipped) = parse(SAMPLE);
        assert_eq!(r.len(), 3);
        assert_eq!(skipped, 1);
        assert_eq!(r[0].turn_id, "t1");
        assert_eq!(r[1].timings.to_first_sound_ms, None);
        assert_eq!(r[2].timings.tts_first_chunk_ms, Some(300));
    }

    #[test]
    fn statistics() {
        assert_eq!(stat([]), Stat::default());
        assert_eq!(
            stat([Some(3), None, Some(1), Some(2)]),
            Stat {
                count: 3,
                median: Some(2),
                max: Some(3)
            }
        );
        assert_eq!(stat([Some(10), Some(20)]).median, Some(15));
        let (r, _) = parse(SAMPLE);
        let s = stats(&r);
        assert_eq!(s.to_text_ms.median, Some(260));
        assert_eq!(s.to_text_ms.max, Some(380));
        assert_eq!(s.to_first_sound_ms.count, 2);
        assert_eq!(s.to_first_sound_ms.median, Some(1600));
        assert_eq!(s.to_first_sound_ms.max, Some(1900));
    }

    #[test]
    fn last_n_and_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("timings.jsonl");
        let err = read_last(&p, 10).unwrap_err().to_string();
        assert!(err.contains("no voice timings yet"), "{err}");
        std::fs::write(&p, SAMPLE).unwrap();
        let (r, skipped) = read_last(&p, 2).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(
            r.iter().map(|r| r.turn_id.as_str()).collect::<Vec<_>>(),
            ["t2", "t3"]
        );
        assert_eq!(read_last(&p, 0).unwrap().0.len(), 3);
    }

    #[test]
    fn table_shows_rows_and_summary() {
        let (r, _) = parse(SAMPLE);
        let t = table(&r);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines.len(), 1 + 3 + 2 + 1, "{t}");
        assert!(
            lines[1].contains("  0.26    1.40    1.90    0.20    0.35  Wie spät"),
            "{t}"
        );
        assert!(lines[2].contains("   –    0.30       –  Wie wird"), "{t}");
        assert!(lines[4].starts_with("median"), "{t}");
        assert!(lines[4].contains("  0.26    1.40    1.60"), "{t}");
        assert!(lines[5].starts_with("max"), "{t}");
        assert!(lines[5].contains("  0.38    2.10    1.90"), "{t}");
    }
}
