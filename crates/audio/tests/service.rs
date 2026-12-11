//! The service against a fake core (Unix socket) and fake STT/TTS servers, without PipeWire.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use archentic_audio::config::AudioConfig;
use archentic_audio::conn::Endpoint;
use archentic_audio::engine::{Engine, EngineOpts};
use archentic_audio::service;
use axum::Router;
use axum::routing::post;
use protocol::{AudioPhase, Envelope, Event, Role, Source};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, UnixListener};

struct FakeCore {
    lines: Lines<BufReader<OwnedReadHalf>>,
    write: OwnedWriteHalf,
}

impl FakeCore {
    async fn send(&mut self, event: Event) {
        let mut line = Envelope::new(event).to_json();
        line.push('\n');
        self.write.write_all(line.as_bytes()).await.unwrap();
    }

    async fn recv(&mut self) -> Event {
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.next_line())
            .await
            .expect("timed out waiting for the audio service")
            .unwrap()
            .expect("connection closed");
        Envelope::from_json(&line).unwrap().event
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("archentic-audio-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Fake speech services; returns the base URL and the TTS inputs received.
async fn fake_speech() -> (String, Arc<Mutex<Vec<String>>>) {
    let inputs = Arc::new(Mutex::new(Vec::new()));
    let seen = inputs.clone();
    let app = Router::new()
        .route(
            "/v1/audio/transcriptions",
            post(|| async { axum::Json(serde_json::json!({"text": " Wie spät ist es? "})) }),
        )
        .route(
            "/v1/audio/speech",
            post(move |body: axum::Json<serde_json::Value>| {
                let seen = seen.clone();
                async move {
                    assert_eq!(body["response_format"], "pcm");
                    seen.lock()
                        .unwrap()
                        .push(body["input"].as_str().unwrap_or_default().to_string());
                    // 0.1 s of PCM at 24 kHz
                    vec![1u8; 4800]
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), inputs)
}

fn write_tone(path: &Path, rate: u32, channels: u16, secs: f64) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..(rate as f64 * secs) as usize {
        let v =
            ((i as f64 * 300.0 * 2.0 * std::f64::consts::PI / rate as f64).sin() * 8000.0) as i16;
        for _ in 0..channels {
            w.write_sample(v).unwrap();
        }
    }
    w.finalize().unwrap();
}

async fn start(cfg: AudioConfig, dir: &Path) -> FakeCore {
    let sock = dir.join("core.sock");
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).unwrap();
    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let engine = Arc::new(Engine::detached(EngineOpts::default()));
    tokio::spawn(service::run(cfg, Endpoint::Unix(sock), engine, rx));
    let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let (read, write) = stream.into_split();
    let mut core = FakeCore {
        lines: BufReader::new(read).lines(),
        write,
    };
    match core.recv().await {
        Event::Hello { role, name, .. } => {
            assert_eq!(role, Role::Surface);
            assert_eq!(name, "audio");
        }
        e => panic!("expected hello, got {e:?}"),
    }
    core
}

#[tokio::test]
async fn listen_file_ask_and_speak_without_playback() {
    let dir = temp_dir("flow");
    let (url, tts_inputs) = fake_speech().await;
    let cfg = AudioConfig {
        stt_url: url.clone(),
        tts_url: url,
        ..Default::default()
    };
    let mut core = start(cfg, &dir).await;

    // a 1.5 s stereo file at 44.1 kHz: read, resample, send to STT
    let wav = dir.join("q.wav");
    write_tone(&wav, 44_100, 2, 1.5);
    core.send(Event::ListenFile {
        path: wav.display().to_string(),
        play: false,
        client_ref: Some("c1".into()),
    })
    .await;
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Transcribing,
            client_ref,
            ..
        } => assert_eq!(client_ref.as_deref(), Some("c1")),
        e => panic!("{e:?}"),
    }
    match core.recv().await {
        Event::Ask {
            text,
            source,
            client_ref,
            voice: Some(v),
        } => {
            assert_eq!(text, "Wie spät ist es?");
            // a file is a spoken check, not the person at the key
            assert_eq!(source, Source::Check);
            assert_eq!(client_ref.as_deref(), Some("c1"));
            assert!(!v.play);
            assert!((1490..=1510).contains(&v.audio_ms), "{}", v.audio_ms);
            assert!(v.released_ts_ms > 0);
        }
        e => panic!("{e:?}"),
    }
    core.send(Event::Understood {
        turn_id: "t1".into(),
        text: "Wie spät ist es?".into(),
        source: Source::Check,
        client_ref: Some("c1".into()),
    })
    .await;

    // two sentences, not played: sounding for each, then idle after done
    for (seq, text) in [(0, "Ich bin Archy."), (1, "Es ist acht.")] {
        core.send(Event::Speak {
            turn_id: "t1".into(),
            seq,
            text: text.into(),
            play: false,
        })
        .await;
    }
    for want in 0..2 {
        match core.recv().await {
            Event::Sounding { turn_id, seq, .. } => {
                assert_eq!(turn_id, "t1");
                assert_eq!(seq, want);
            }
            e => panic!("{e:?}"),
        }
    }
    core.send(Event::Done {
        turn_id: "t1".into(),
        text: String::new(),
        timings: Default::default(),
        cost_usd: None,
        usage: Default::default(),
        cancelled: false,
    })
    .await;
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail: None,
            ..
        } => {}
        e => panic!("{e:?}"),
    }
    assert_eq!(
        *tts_inputs.lock().unwrap(),
        vec!["Ich bin Artschi.".to_string(), "Es ist acht.".to_string()]
    );

    // a late speak of the finished turn is ignored; the next turn is spoken
    core.send(Event::Speak {
        turn_id: "t1".into(),
        seq: 2,
        text: "Zu spät.".into(),
        play: false,
    })
    .await;
    core.send(Event::Speak {
        turn_id: "t2".into(),
        seq: 0,
        text: "Neu.".into(),
        play: false,
    })
    .await;
    match core.recv().await {
        Event::Sounding { turn_id, seq, .. } => assert_eq!((turn_id.as_str(), seq), ("t2", 0)),
        e => panic!("{e:?}"),
    }

    // silence: nothing understood, STT is not even asked
    let silent = dir.join("silent.wav");
    hound::WavWriter::create(
        &silent,
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .map(|mut w| {
        for _ in 0..16_000 {
            w.write_sample(0i16).unwrap();
        }
        w.finalize().unwrap();
    })
    .unwrap();
    core.send(Event::ListenFile {
        path: silent.display().to_string(),
        play: false,
        client_ref: Some("c2".into()),
    })
    .await;
    assert!(matches!(
        core.recv().await,
        Event::AudioState {
            phase: AudioPhase::Transcribing,
            ..
        }
    ));
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail,
            client_ref,
        } => {
            assert_eq!(detail.as_deref(), Some("Nichts verstanden"));
            assert_eq!(client_ref.as_deref(), Some("c2"));
        }
        e => panic!("{e:?}"),
    }

    // missing file
    core.send(Event::ListenFile {
        path: dir.join("missing.wav").display().to_string(),
        play: false,
        client_ref: None,
    })
    .await;
    assert!(matches!(
        core.recv().await,
        Event::AudioState {
            phase: AudioPhase::Transcribing,
            ..
        }
    ));
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail: Some(d),
            ..
        } => assert!(d.contains("Sprachdatei"), "{d}"),
        e => panic!("{e:?}"),
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn services_down_give_plain_details() {
    let dir = temp_dir("down");
    let cfg = AudioConfig {
        stt_url: "http://127.0.0.1:9".into(),
        tts_url: "http://127.0.0.1:9".into(),
        ..Default::default()
    };
    let mut core = start(cfg, &dir).await;
    let wav = dir.join("q.wav");
    write_tone(&wav, 16_000, 1, 1.0);
    core.send(Event::ListenFile {
        path: wav.display().to_string(),
        play: true,
        client_ref: None,
    })
    .await;
    assert!(matches!(
        core.recv().await,
        Event::AudioState {
            phase: AudioPhase::Transcribing,
            ..
        }
    ));
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail: Some(d),
            ..
        } => assert!(d.contains("Spracherkennung"), "{d}"),
        e => panic!("{e:?}"),
    }
    core.send(Event::Speak {
        turn_id: "t9".into(),
        seq: 0,
        text: "Hallo.".into(),
        play: false,
    })
    .await;
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail: Some(d),
            ..
        } => assert!(d.contains("Sprachausgabe"), "{d}"),
        e => panic!("{e:?}"),
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn no_answer_while_listening_and_lost_release_times_out() {
    let dir = temp_dir("listening");
    let (url, tts_inputs) = fake_speech().await;
    let cfg = AudioConfig {
        stt_url: url.clone(),
        tts_url: url,
        max_record_s: 1,
        ..Default::default()
    };
    let mut core = start(cfg, &dir).await;
    core.send(Event::Listen { active: true }).await;
    assert!(matches!(
        core.recv().await,
        Event::AudioState {
            phase: AudioPhase::Listening,
            ..
        }
    ));
    // an answer to an older question arrives while the person talks: not spoken
    core.send(Event::Speak {
        turn_id: "old".into(),
        seq: 0,
        text: "Alte Antwort.".into(),
        play: false,
    })
    .await;
    // the key release never comes: after max_record_s + 1 s the recording is dropped
    let started = std::time::Instant::now();
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail: Some(d),
            ..
        } => assert_eq!(d, service::RECORDING_TOO_LONG),
        e => panic!("{e:?}"),
    }
    assert!(started.elapsed() >= Duration::from_millis(1500));
    // the late release does nothing, the old turn stays silent, a new turn is spoken
    core.send(Event::Listen { active: false }).await;
    for (turn, text) in [("old", "Noch alt."), ("new", "Neu.")] {
        core.send(Event::Speak {
            turn_id: turn.into(),
            seq: 1,
            text: text.into(),
            play: false,
        })
        .await;
    }
    match core.recv().await {
        Event::Sounding { turn_id, .. } => assert_eq!(turn_id, "new"),
        e => panic!("{e:?}"),
    }
    assert_eq!(*tts_inputs.lock().unwrap(), vec!["Neu.".to_string()]);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn listen_file_refuses_overlong_files() {
    let dir = temp_dir("long");
    let cfg = AudioConfig {
        max_record_s: 1,
        ..Default::default()
    };
    let mut core = start(cfg, &dir).await;
    let wav = dir.join("long.wav");
    write_tone(&wav, 16_000, 1, 3.0);
    core.send(Event::ListenFile {
        path: wav.display().to_string(),
        play: false,
        client_ref: None,
    })
    .await;
    assert!(matches!(
        core.recv().await,
        Event::AudioState {
            phase: AudioPhase::Transcribing,
            ..
        }
    ));
    match core.recv().await {
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail: Some(d),
            ..
        } => assert!(d.contains("Sprachdatei"), "{d}"),
        e => panic!("{e:?}"),
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn reconnects_after_the_core_restarts() {
    let dir = temp_dir("reconnect");
    let core = start(AudioConfig::default(), &dir).await;
    drop(core);
    // the service retries every 2 s; a new core on the same path gets a new hello
    let sock = dir.join("core.sock");
    std::fs::remove_file(&sock).unwrap();
    let listener = UnixListener::bind(&sock).unwrap();
    let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("no reconnect within 5 s")
        .unwrap();
    let (read, write) = stream.into_split();
    let mut core = FakeCore {
        lines: BufReader::new(read).lines(),
        write,
    };
    assert!(matches!(core.recv().await, Event::Hello { .. }));
    std::fs::remove_dir_all(&dir).ok();
}

/// `audio.toml` changes while the service runs: the next sentence uses the new voice and speed.
#[tokio::test]
async fn settings_file_is_reloaded() {
    let dir = temp_dir("reload");
    let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let seen = bodies.clone();
    let app = Router::new().route(
        "/v1/audio/speech",
        post(move |body: axum::Json<serde_json::Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(body.0);
                vec![1u8; 4800]
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let cfg_path = dir.join("audio.toml");
    let text = |voice: &str, speed: f32| {
        format!("tts_url = \"{url}\"\nvoice = \"{voice}\"\nspeed = {speed}\n")
    };
    std::fs::write(&cfg_path, text("serena", 1.0)).unwrap();
    let cfg = AudioConfig::load(&cfg_path).unwrap();

    let sock = dir.join("core.sock");
    let _ = std::fs::remove_file(&sock);
    let ul = UnixListener::bind(&sock).unwrap();
    let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let engine = Arc::new(Engine::detached(EngineOpts::default()));
    tokio::spawn(service::run_watching(
        cfg,
        Some(cfg_path.clone()),
        Endpoint::Unix(sock),
        engine,
        rx,
    ));
    let (stream, _) = tokio::time::timeout(Duration::from_secs(5), ul.accept())
        .await
        .unwrap()
        .unwrap();
    let (read, write) = stream.into_split();
    let mut core = FakeCore {
        lines: BufReader::new(read).lines(),
        write,
    };
    assert!(matches!(core.recv().await, Event::Hello { .. }));

    let speak = |seq: u32, text: &str| Event::Speak {
        turn_id: "t1".into(),
        seq,
        text: text.into(),
        play: false,
    };
    core.send(speak(0, "Eins.")).await;
    assert!(matches!(core.recv().await, Event::Sounding { seq: 0, .. }));

    std::fs::write(&cfg_path, text("vivian", 0.75)).unwrap();
    // picked up within the poll interval (1 s) plus some slack
    tokio::time::sleep(service::CONFIG_POLL + Duration::from_millis(600)).await;
    core.send(speak(1, "Zwei.")).await;
    assert!(matches!(core.recv().await, Event::Sounding { seq: 1, .. }));

    // a broken file keeps the settings
    std::fs::write(&cfg_path, "speed = \"schnell\"\n").unwrap();
    tokio::time::sleep(service::CONFIG_POLL + Duration::from_millis(600)).await;
    core.send(speak(2, "Drei.")).await;
    assert!(matches!(core.recv().await, Event::Sounding { seq: 2, .. }));

    let b = bodies.lock().unwrap().clone();
    assert_eq!(b.len(), 3);
    let vs = |i: usize| (b[i]["voice"].as_str(), b[i]["speed"].as_f64());
    assert_eq!(vs(0), (Some("serena"), Some(1.0)));
    assert_eq!(vs(1), (Some("vivian"), Some(0.75)));
    assert_eq!(vs(2), (Some("vivian"), Some(0.75)));
    std::fs::remove_dir_all(&dir).ok();
}

/// A spoken answer to a confirmation: the key press dropped the asking turn here, but the core
/// names that same turn in `understood` and the turn goes on; its next sentences are spoken.
#[tokio::test]
async fn spoken_confirm_answer_takes_the_asking_turn_up_again() {
    let dir = temp_dir("confirm");
    let (url, _tts_inputs) = fake_speech().await;
    let cfg = AudioConfig {
        stt_url: url.clone(),
        tts_url: url,
        ..Default::default()
    };
    let mut core = start(cfg, &dir).await;

    // the turn asks its question aloud
    core.send(Event::Speak {
        turn_id: "t1".into(),
        seq: 0,
        text: "Darf ich pushen?".into(),
        play: false,
    })
    .await;
    match core.recv().await {
        Event::Sounding { turn_id, seq, .. } => assert_eq!((turn_id.as_str(), seq), ("t1", 0)),
        e => panic!("{e:?}"),
    }

    // the answer comes as a (spoken) file: barge-in drops t1 here
    let wav = dir.join("ja.wav");
    write_tone(&wav, 16_000, 1, 1.0);
    core.send(Event::ListenFile {
        path: wav.display().to_string(),
        play: false,
        client_ref: Some("c9".into()),
    })
    .await;
    loop {
        if let Event::Ask { client_ref, .. } = core.recv().await {
            assert_eq!(client_ref.as_deref(), Some("c9"));
            break;
        }
    }
    // the core reads it as the answer and names the asking turn
    core.send(Event::Understood {
        turn_id: "t1".into(),
        text: "Ja.".into(),
        source: Source::Check,
        client_ref: Some("c9".into()),
    })
    .await;
    core.send(Event::Speak {
        turn_id: "t1".into(),
        seq: 2,
        text: "Erledigt.".into(),
        play: false,
    })
    .await;
    match core.recv().await {
        Event::Sounding { turn_id, seq, .. } => assert_eq!((turn_id.as_str(), seq), ("t1", 2)),
        e => panic!("{e:?}"),
    }
    std::fs::remove_dir_all(&dir).ok();
}
