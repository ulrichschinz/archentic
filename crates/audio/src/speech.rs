//! Async clients for the speech services (`stt`, `tts`; OpenAI-compatible HTTP) and the
//! pronunciation table.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::config::AudioConfig;
use crate::dsp;

/// Sample rate of `response_format: "pcm"` from the TTS service (s16le, mono). The service
/// (`services/tts/server.py`) streams raw PCM through ffmpeg without a container: no header to
/// wait for, nothing to decode, so it is the format with the lowest latency.
pub const TTS_PCM_RATE: u32 = 24_000;

/// What went wrong talking to a speech service, so the person gets a plain explanation.
#[derive(Debug)]
pub enum ServiceError {
    /// Not reachable (not running, refused, timed out).
    Unreachable(String),
    /// Answered with an error.
    Failed(String),
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServiceError::Unreachable(e) => write!(f, "unreachable: {e}"),
            ServiceError::Failed(e) => write!(f, "failed: {e}"),
        }
    }
}

impl std::error::Error for ServiceError {}

fn classify(e: reqwest::Error) -> ServiceError {
    if e.is_connect() || e.is_timeout() {
        ServiceError::Unreachable(e.to_string())
    } else {
        ServiceError::Failed(e.to_string())
    }
}

/// HTTP client shared by all requests (keeps connections to the services warm).
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .pool_idle_timeout(Duration::from_secs(90))
        .build()
        .expect("HTTP client")
}

/// Sends a 16 kHz mono recording to STT. Returns the raw text and the time the request took.
pub async fn transcribe(
    client: &reqwest::Client,
    cfg: &AudioConfig,
    samples: &[i16],
) -> std::result::Result<(String, Duration), ServiceError> {
    let wav = dsp::wav_bytes(samples, dsp::STT_RATE);
    let part = reqwest::multipart::Part::bytes(wav)
        .file_name("speech.wav")
        .mime_str("audio/wav")
        .map_err(|e| ServiceError::Failed(e.to_string()))?;
    let form = reqwest::multipart::Form::new()
        .text("model", "whisper-1")
        .text("language", cfg.stt_language.clone())
        .text("response_format", "json")
        .part("file", part);
    let started = Instant::now();
    let resp = client
        .post(cfg.stt_endpoint())
        .timeout(Duration::from_secs(60))
        .multipart(form)
        .send()
        .await
        .map_err(classify)?;
    let status = resp.status();
    let body = resp.text().await.map_err(classify)?;
    let took = started.elapsed();
    if !status.is_success() {
        return Err(ServiceError::Failed(format!(
            "STT answered {status}: {body}"
        )));
    }
    let json: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| ServiceError::Failed(format!("STT answer is not JSON ({e}): {body}")))?;
    let text = json
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();
    Ok((text, took))
}

/// A streamed TTS answer: raw s16le mono PCM at [`TTS_PCM_RATE`].
pub struct PcmStream {
    resp: reqwest::Response,
    carry: Option<u8>,
}

impl PcmStream {
    /// Next block of samples; `None` at the end of the stream.
    pub async fn next_chunk(&mut self) -> Result<Option<Vec<i16>>> {
        loop {
            let Some(bytes) = self.resp.chunk().await.context("reading TTS stream")? else {
                return Ok(None);
            };
            let mut buf: Vec<u8> = Vec::with_capacity(bytes.len() + 1);
            if let Some(b) = self.carry.take() {
                buf.push(b);
            }
            buf.extend_from_slice(&bytes);
            if buf.len() % 2 == 1 {
                self.carry = buf.pop();
            }
            if buf.is_empty() {
                continue;
            }
            let samples = buf
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect();
            return Ok(Some(samples));
        }
    }
}

/// Starts a TTS request for one sentence (pronunciation table already applied by the caller).
/// Returns once the service sent its headers, which it does together with the first audio.
pub async fn speak(
    client: &reqwest::Client,
    cfg: &AudioConfig,
    text: &str,
) -> std::result::Result<PcmStream, ServiceError> {
    let mut body = serde_json::json!({
        "model": "tts-1",
        "input": text,
        "voice": cfg.voice,
        "response_format": "pcm",
        "language": cfg.language,
        "speed": cfg.speed,
    });
    if let Some(i) = &cfg.instructions {
        body["instructions"] = serde_json::Value::String(i.clone());
    }
    let resp = client
        .post(cfg.tts_endpoint())
        .timeout(Duration::from_secs(120))
        .json(&body)
        .send()
        .await
        .map_err(classify)?;
    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(ServiceError::Failed(format!(
            "TTS answered {status}: {text}"
        )));
    }
    Ok(PcmStream { resp, carry: None })
}

/// Replaces whole words (case-sensitive) by their spelling for TTS. A word boundary is any
/// character that is not alphanumeric (Unicode) and not `_`, or the start/end of the text.
pub fn apply_pronounce(text: &str, table: &BTreeMap<String, String>) -> String {
    let mut out = text.to_string();
    for (word, spelling) in table {
        if word.is_empty() {
            continue;
        }
        out = replace_word(&out, word, spelling);
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn replace_word(text: &str, word: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut prev: Option<char> = None;
    while let Some(pos) = rest.find(word) {
        let before = rest[..pos].chars().next_back().or(prev);
        let after = rest[pos + word.len()..].chars().next();
        let boundary =
            before.is_none_or(|c| !is_word_char(c)) && after.is_none_or(|c| !is_word_char(c));
        out.push_str(&rest[..pos]);
        if boundary {
            out.push_str(with);
        } else {
            out.push_str(word);
        }
        prev = word.chars().next_back();
        rest = &rest[pos + word.len()..];
    }
    out.push_str(rest);
    out
}

/// Short German explanation for the person when a speech service fails.
pub fn stt_problem(e: &ServiceError) -> String {
    match e {
        ServiceError::Unreachable(_) => {
            "Ich kann gerade nichts verstehen: die Spracherkennung läuft nicht.".into()
        }
        ServiceError::Failed(_) => {
            "Ich kann gerade nichts verstehen: die Spracherkennung hat einen Fehler gemeldet."
                .into()
        }
    }
}

pub fn tts_problem(e: &ServiceError) -> String {
    match e {
        ServiceError::Unreachable(_) => {
            "Ich kann gerade nicht sprechen: die Sprachausgabe läuft nicht.".into()
        }
        ServiceError::Failed(_) => {
            "Ich kann gerade nicht sprechen: die Sprachausgabe hat einen Fehler gemeldet.".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_pronounce;

    #[test]
    fn pronounce_whole_words_case_sensitive() {
        let t = default_pronounce();
        assert_eq!(
            apply_pronounce("Ich bin Agent Archy.", &t),
            "Ich bin Agent Artschi."
        );
        assert_eq!(
            apply_pronounce("Archy, hallo! Archy", &t),
            "Artschi, hallo! Artschi"
        );
        assert_eq!(apply_pronounce("archy bleibt", &t), "archy bleibt");
        assert_eq!(apply_pronounce("Archys Haus", &t), "Archys Haus");
        assert_eq!(apply_pronounce("MyArchy", &t), "MyArchy");
        assert_eq!(apply_pronounce("„Archy“", &t), "„Artschi“");
        assert_eq!(apply_pronounce("", &t), "");
        assert_eq!(apply_pronounce("Hallo", &BTreeMap::new()), "Hallo");
    }

    #[test]
    fn pronounce_repeated_and_adjacent() {
        let mut t = BTreeMap::new();
        t.insert("ab".to_string(), "X".to_string());
        assert_eq!(apply_pronounce("ab abab ab", &t), "X abab X");
        assert_eq!(apply_pronounce("äab ab", &t), "äab X");
    }
}
