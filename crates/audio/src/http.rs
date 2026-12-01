//! Clients for the local speech services: `tts` (port 8880) and `stt` (port 8881).

use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};

/// Sample rate of `response_format: "pcm"` from the TTS service (s16le, mono).
pub const TTS_PCM_RATE: u32 = 24_000;

pub const TTS_URL: &str = "http://127.0.0.1:8880/v1/audio/speech";
pub const STT_URL: &str = "http://127.0.0.1:8881/v1/audio/transcriptions";

/// Timing of one streamed TTS request (relative to the moment the request was sent).
#[derive(Debug, Default, Clone)]
pub struct TtsTimings {
    pub headers: Option<Duration>,
    pub first_chunk: Option<Duration>,
    pub last_chunk: Option<Duration>,
    pub bytes: usize,
    pub chunks: usize,
}

/// A running TTS request: PCM chunks, shared timings, the worker thread, the send instant.
pub type TtsStream = (
    Receiver<Vec<i16>>,
    Arc<Mutex<TtsTimings>>,
    JoinHandle<Result<()>>,
    Instant,
);

/// Starts a streamed TTS request on a background thread. PCM chunks (with `gain` applied)
/// arrive on the returned receiver; the channel closes at the end of the stream.
pub fn tts_stream(text: &str, voice: &str, gain: f32) -> TtsStream {
    let (tx, rx) = channel();
    let timings = Arc::new(Mutex::new(TtsTimings::default()));
    let body = serde_json::json!({
        "model": "tts-1",
        "input": text,
        "voice": voice,
        "response_format": "pcm",
        "language": "german",
    });
    let t = timings.clone();
    let sent = Instant::now();
    let handle = std::thread::spawn(move || tts_worker(body, gain, tx, t, sent));
    (rx, timings, handle, sent)
}

fn tts_worker(
    body: serde_json::Value,
    gain: f32,
    tx: Sender<Vec<i16>>,
    timings: Arc<Mutex<TtsTimings>>,
    sent: Instant,
) -> Result<()> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;
    let mut resp = client
        .post(TTS_URL)
        .json(&body)
        .send()
        .context("TTS request")?;
    timings.lock().unwrap().headers = Some(sent.elapsed());
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        return Err(anyhow!("TTS answered {status}: {text}"));
    }
    let mut buf = vec![0u8; 4096];
    let mut carry: Option<u8> = None;
    loop {
        let n = resp.read(&mut buf).context("reading TTS stream")?;
        if n == 0 {
            break;
        }
        let mut bytes: Vec<u8> = Vec::with_capacity(n + 1);
        if let Some(b) = carry.take() {
            bytes.push(b);
        }
        bytes.extend_from_slice(&buf[..n]);
        if bytes.len() % 2 == 1 {
            carry = bytes.pop();
        }
        let samples: Vec<i16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| {
                let v = i16::from_le_bytes([b[0], b[1]]) as f32 * gain;
                v.clamp(i16::MIN as f32, i16::MAX as f32) as i16
            })
            .collect();
        {
            let mut t = timings.lock().unwrap();
            let now = sent.elapsed();
            t.first_chunk.get_or_insert(now);
            t.last_chunk = Some(now);
            t.bytes += n;
            t.chunks += 1;
        }
        if tx.send(samples).is_err() {
            break; // player went away
        }
    }
    Ok(())
}

/// Sends a WAV file to the STT service. Returns (text, wall time of the request).
pub fn transcribe(path: &Path) -> Result<(String, Duration)> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let form = reqwest::blocking::multipart::Form::new()
        .text("model", "whisper-1")
        .file("file", path)
        .with_context(|| format!("attaching {}", path.display()))?;
    let started = Instant::now();
    let resp = client
        .post(STT_URL)
        .multipart(form)
        .send()
        .context("STT request")?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().context("STT response is not JSON")?;
    let took = started.elapsed();
    if !status.is_success() {
        return Err(anyhow!("STT answered {status}: {body}"));
    }
    let text = body
        .get("text")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok((text, took))
}
