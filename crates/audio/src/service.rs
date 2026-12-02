//! The controller of the audio service: reacts to `listen`, `listen_file`, `speak`, `done` from
//! the core and to events of the PipeWire engine.
//!
//! - `listen active:true`: barge-in (playback stops, queued sentences are dropped, the running
//!   turn is ignored from now on), recording starts with the pre-roll, `audio_state listening`.
//! - `listen active:false`: `audio_state transcribing`, after `tail_ms` the recording goes to
//!   STT; the result is an `ask {source: voice}` or `audio_state idle "Nichts verstanden"`.
//! - `listen_file`: like a recording, from a WAV file (resampled to 16 kHz mono, at most
//!   `max_record_s` long); the result is an `ask {source: check}` with voice info, so the core
//!   answers it aloud but keeps it apart from the person speaking.
//! - A recording that gets no `listen active:false` within `max_record_s` + 1 s is dropped.
//! - `speak`: one task per turn fetches TTS sentence by sentence in order, at most one sentence
//!   ahead of what is sounding, and streams each into the playback queue from its first chunk.
//!   `sounding` is reported when the first sample of a sentence is handed to PipeWire (with
//!   `play: false` when the first chunk arrives). A `speak` of another turn supersedes the
//!   current one; `speak` of finished or cancelled turns is ignored.
//! - Settings: with a config path ([`run_watching`]) `audio.toml` is checked once a second;
//!   a change of `voice`, `speed`, `language`, `instructions`, `pronounce` or the STT settings
//!   applies from the next sentence on (PipeWire settings need a restart and are only reported).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use protocol::{AudioPhase, Event, Source, VoiceInfo};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::config::{AudioConfig, ConfigWatcher, restart_fields_changed};
use crate::conn::{self, Endpoint, Incoming, Outbox};
use crate::dsp;
use crate::engine::{Engine, EngineEvent, Marker, PLAYBACK_RATE, Recording, now_ms};
use crate::speech;

/// What the person hears on the shell when nothing usable was recorded.
pub const NOTHING_UNDERSTOOD: &str = "Nichts verstanden";
/// What the person hears when the microphone delivered nothing during the recording.
pub const NO_MICROPHONE: &str = "Ich höre kein Mikrofon.";
/// What the person hears when the key was held longer than `max_record_s` (or its release got
/// lost): the recording is dropped, not sent.
pub const RECORDING_TOO_LONG: &str = "Aufnahme zu lang, abgebrochen";
/// How often the settings file is checked for changes.
pub const CONFIG_POLL: Duration = Duration::from_secs(1);
/// How many finished turn ids are remembered to ignore their late `speak`.
const FINISHED_MEMORY: usize = 64;

/// Result of recognising one recording.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // an `ask` once per spoken turn; boxing buys nothing
pub enum Outcome {
    /// Send this `ask` to the core.
    Ask(Event),
    /// Nothing to ask; `detail` for `audio_state idle`, `reason` for the journal.
    Nothing { detail: String, reason: String },
}

#[allow(clippy::large_enum_variant)] // see `Outcome`
enum Internal {
    Recognized {
        /// The recognition this result belongs to; an older one is stale and dropped.
        generation: u64,
        client_ref: Option<String>,
        outcome: Outcome,
    },
    /// A recording ran past `max_record_s` without `listen active:false`.
    ListenTimeout { generation: u64 },
    TurnFinished {
        turn_id: String,
        error: Option<String>,
    },
}

struct SpeakItem {
    seq: u32,
    text: String,
    received: Instant,
}

struct Turn {
    id: String,
    play: bool,
    /// Closed (None) once the core sent `done` for the turn: no more sentences.
    tx: Option<mpsc::UnboundedSender<SpeakItem>>,
    task: JoinHandle<()>,
    speaking_sent: bool,
}

/// Shared parts handed to background tasks.
#[derive(Clone)]
struct Ctx {
    /// The current settings; replaced when `audio.toml` changes.
    cfg_rx: tokio::sync::watch::Receiver<Arc<AudioConfig>>,
    engine: Arc<Engine>,
    outbox: Outbox,
    http: reqwest::Client,
    internal: mpsc::UnboundedSender<Internal>,
}

struct Controller {
    ctx: Ctx,
    listening: bool,
    /// Counts recordings and file recognitions; results and timers of older ones are stale.
    generation: u64,
    recognizer: Option<JoinHandle<()>>,
    turn: Option<Turn>,
    finished: VecDeque<String>,
    /// After an `ask` was sent: its `client_ref`, until `understood` names the turn.
    awaiting: Option<Option<String>>,
    /// The turn our last `ask` became (from `understood`), until it speaks or ends.
    voice_turn: Option<String>,
    /// When `listen active:true` arrived (for the barge-in log).
    barge_in_at: Option<Instant>,
}

impl Ctx {
    /// The settings as they are now.
    fn cfg(&self) -> Arc<AudioConfig> {
        self.cfg_rx.borrow().clone()
    }
}

/// Runs the service until the process ends. `engine_events` comes from [`Engine::start`].
/// The settings stay as given; see [`run_watching`].
pub async fn run(
    cfg: AudioConfig,
    endpoint: Endpoint,
    engine: Arc<Engine>,
    engine_events: mpsc::UnboundedReceiver<EngineEvent>,
) {
    run_watching(cfg, None, endpoint, engine, engine_events).await
}

/// Like [`run`], and with `config_path` the settings file is re-read when it changes (checked
/// every [`CONFIG_POLL`]).
pub async fn run_watching(
    cfg: AudioConfig,
    config_path: Option<PathBuf>,
    endpoint: Endpoint,
    engine: Arc<Engine>,
    mut engine_events: mpsc::UnboundedReceiver<EngineEvent>,
) {
    let (cfg_tx, cfg_rx) = tokio::sync::watch::channel(Arc::new(cfg));
    if let Some(path) = config_path {
        tokio::spawn(watch_config(ConfigWatcher::new(path), cfg_tx));
    }
    let outbox = Outbox::default();
    let (in_tx, mut in_rx) = mpsc::unbounded_channel();
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel();
    tokio::spawn(conn::run(endpoint, outbox.clone(), in_tx));
    let mut c = Controller {
        ctx: Ctx {
            cfg_rx,
            engine,
            outbox,
            http: speech::client(),
            internal: internal_tx,
        },
        listening: false,
        generation: 0,
        recognizer: None,
        turn: None,
        finished: VecDeque::new(),
        awaiting: None,
        voice_turn: None,
        barge_in_at: None,
    };
    loop {
        tokio::select! {
            Some(inc) = in_rx.recv() => c.on_incoming(inc),
            Some(ev) = engine_events.recv() => c.on_engine(ev),
            Some(int) = internal_rx.recv() => c.on_internal(int),
            else => break,
        }
    }
}

impl Controller {
    fn send_state(&self, phase: AudioPhase, detail: Option<String>, client_ref: Option<String>) {
        self.ctx.outbox.send(Event::AudioState {
            phase,
            detail,
            client_ref,
        });
    }

    fn remember_finished(&mut self, id: String) {
        if self.finished.contains(&id) {
            return;
        }
        if self.finished.len() >= FINISHED_MEMORY {
            self.finished.pop_front();
        }
        self.finished.push_back(id);
    }

    fn on_incoming(&mut self, inc: Incoming) {
        match inc {
            Incoming::Connected => {}
            Incoming::Disconnected => {
                // The core is gone: no more sentences will come; let what is queued finish.
                // Later `speak` of this turn (after a reconnect) is ignored instead of starting
                // the turn again halfway through.
                if let Some(t) = self.turn.as_mut() {
                    t.tx = None;
                    let id = t.id.clone();
                    tracing::warn!(turn_id = %id, "core gone while speaking; the rest is lost");
                    self.remember_finished(id);
                }
                if self.listening {
                    self.listening = false;
                    let _ = self.ctx.engine.stop_recording();
                }
                self.awaiting = None;
                self.voice_turn = None;
            }
            Incoming::Event(env) => self.on_event(env.event, env.ts_ms),
        }
    }

    fn on_event(&mut self, event: Event, ts_ms: u64) {
        match event {
            Event::Listen { active: true } => self.on_listen_start(),
            Event::Listen { active: false } => self.on_listen_stop(ts_ms),
            Event::ListenFile {
                path,
                play,
                client_ref,
            } => self.on_listen_file(PathBuf::from(path), play, client_ref),
            Event::Speak {
                turn_id,
                seq,
                text,
                play,
            } => self.on_speak(turn_id, seq, text, play),
            Event::Understood {
                turn_id,
                source: Source::Voice | Source::Check,
                client_ref,
                ..
            } => {
                if self.awaiting.as_ref() == Some(&client_ref) {
                    self.awaiting = None;
                    // The spoken answer to a confirmation: the core names the asking turn, which
                    // the key press dropped here (barge-in). It goes on, so take it up again.
                    if let Some(pos) = self.finished.iter().position(|id| *id == turn_id) {
                        tracing::info!(turn_id, "spoken answer: the asking turn goes on");
                        self.finished.remove(pos);
                    }
                    self.voice_turn = Some(turn_id);
                }
            }
            Event::Done {
                turn_id, cancelled, ..
            } => self.on_done(turn_id, cancelled),
            Event::Welcome { client_id, .. } => {
                tracing::info!(client_id, "welcomed by the core");
            }
            _ => {}
        }
    }

    /// Stops what is being said and forgets the running turn (barge-in).
    fn barge_in(&mut self) {
        if let Some(t) = self.turn.take() {
            t.task.abort();
            tracing::info!(turn_id = %t.id, "barge-in: turn dropped");
            self.remember_finished(t.id);
        }
        if self.ctx.engine.stop_playback() {
            self.barge_in_at = Some(Instant::now());
        }
        if let Some(r) = self.recognizer.take() {
            r.abort();
        }
        // a result that was already on its way is stale now
        self.generation += 1;
        self.awaiting = None;
        self.voice_turn = None;
    }

    fn on_listen_start(&mut self) {
        let at = Instant::now();
        self.barge_in();
        if self.barge_in_at.is_some() {
            self.barge_in_at = Some(at);
        }
        self.ctx.engine.start_recording();
        self.listening = true;
        if self.ctx.engine.attached() && !self.ctx.engine.capture_alive() {
            tracing::warn!("listening, but the microphone delivered nothing in the last second");
        }
        tracing::info!("listen start");
        self.send_state(AudioPhase::Listening, None, None);
        // nothing else ends a recording if the key release gets lost
        let generation = self.generation;
        let internal = self.ctx.internal.clone();
        let limit = Duration::from_secs(self.ctx.cfg().max_record_s as u64 + 1);
        tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            let _ = internal.send(Internal::ListenTimeout { generation });
        });
    }

    /// The recording ran too long: drop it (a lost key release must not send minutes of room
    /// sound to STT) and tell the person.
    fn on_listen_timeout(&mut self, generation: u64) {
        if !self.listening || generation != self.generation {
            return;
        }
        self.listening = false;
        let _ = self.ctx.engine.stop_recording();
        tracing::warn!(
            max_record_s = self.ctx.cfg().max_record_s,
            "recording dropped: no listen stop in time (key release lost?)"
        );
        self.send_state(AudioPhase::Idle, Some(RECORDING_TOO_LONG.into()), None);
    }

    fn on_listen_stop(&mut self, ts_ms: u64) {
        if !self.listening {
            return;
        }
        self.listening = false;
        // The core stamped `listen` right after the key was released; use that if plausible.
        let now = now_ms();
        let released_ts_ms = if ts_ms <= now && now - ts_ms < 5_000 {
            ts_ms
        } else {
            now
        };
        self.send_state(AudioPhase::Transcribing, None, None);
        let ctx = self.ctx.clone();
        let generation = self.generation;
        self.recognizer = Some(tokio::spawn(async move {
            let cfg = ctx.cfg();
            tokio::time::sleep(Duration::from_millis(cfg.tail_ms as u64)).await;
            let rec = ctx.engine.stop_recording().unwrap_or_default();
            // a dead microphone must not look like mumbling
            let mic_dead = ctx.engine.attached() && !ctx.engine.capture_alive();
            let mut outcome = recognize(
                &cfg,
                &ctx.http,
                &rec,
                released_ts_ms,
                true,
                None,
                Source::Voice,
            )
            .await;
            if mic_dead && let Outcome::Nothing { detail, reason } = &mut outcome {
                *detail = NO_MICROPHONE.into();
                reason.push_str("; the microphone delivered nothing");
            }
            let _ = ctx.internal.send(Internal::Recognized {
                generation,
                client_ref: None,
                outcome,
            });
        }));
    }

    fn on_listen_file(&mut self, path: PathBuf, play: bool, client_ref: Option<String>) {
        let released_ts_ms = now_ms();
        self.barge_in();
        tracing::info!(path = %path.display(), play, "listen_file");
        self.send_state(AudioPhase::Transcribing, None, client_ref.clone());
        let ctx = self.ctx.clone();
        let generation = self.generation;
        self.recognizer = Some(tokio::spawn(async move {
            let p = path.clone();
            let cfg = ctx.cfg();
            let max_s = cfg.max_record_s;
            let read = tokio::task::spawn_blocking(move || dsp::read_wav_16k(&p, max_s)).await;
            let outcome = match read {
                Ok(Ok(samples)) => {
                    let rec = Recording {
                        samples,
                        preroll: 0,
                    };
                    // a spoken check (archyctl check --audio), not the person speaking
                    recognize(
                        &cfg,
                        &ctx.http,
                        &rec,
                        released_ts_ms,
                        play,
                        client_ref.clone(),
                        Source::Check,
                    )
                    .await
                }
                Ok(Err(e)) => Outcome::Nothing {
                    detail: "Ich kann die Sprachdatei nicht lesen.".into(),
                    reason: format!("{e:#}"),
                },
                Err(e) => Outcome::Nothing {
                    detail: "Ich kann die Sprachdatei nicht lesen.".into(),
                    reason: e.to_string(),
                },
            };
            let _ = ctx.internal.send(Internal::Recognized {
                generation,
                client_ref,
                outcome,
            });
        }));
    }

    fn on_speak(&mut self, turn_id: String, seq: u32, text: String, play: bool) {
        if self.finished.contains(&turn_id) {
            tracing::debug!(turn_id, seq, "ignoring speak of a finished turn");
            return;
        }
        let item = SpeakItem {
            seq,
            text,
            received: Instant::now(),
        };
        if let Some(t) = &self.turn
            && t.id == turn_id
        {
            if let Some(tx) = &t.tx {
                let _ = tx.send(item);
            }
            return;
        }
        // The person is talking: an answer that starts now belongs to an older question (its
        // `ask` crossed the key press) and would be heard by the microphone.
        if self.listening {
            tracing::info!(turn_id, "ignoring speak of a new turn while listening");
            self.remember_finished(turn_id);
            return;
        }
        // a new turn supersedes the current one
        if let Some(old) = self.turn.take() {
            old.task.abort();
            self.ctx.engine.stop_playback();
            tracing::info!(old = %old.id, new = %turn_id, "new turn supersedes the speaking one");
            self.remember_finished(old.id);
        }
        if self.voice_turn.as_ref() == Some(&turn_id) {
            self.voice_turn = None;
        }
        self.awaiting = None;
        if play {
            self.ctx.engine.prepare_playback();
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(item);
        let task = tokio::spawn(run_turn(self.ctx.clone(), turn_id.clone(), play, rx));
        self.turn = Some(Turn {
            id: turn_id,
            play,
            tx: Some(tx),
            task,
            speaking_sent: false,
        });
    }

    fn on_done(&mut self, turn_id: String, cancelled: bool) {
        if let Some(t) = self.turn.as_mut()
            && t.id == turn_id
        {
            if cancelled {
                let t = self.turn.take().expect("turn exists");
                t.task.abort();
                self.ctx.engine.stop_playback();
                tracing::info!(turn_id = %t.id, "turn cancelled by the core");
                self.remember_finished(t.id);
                self.send_state(AudioPhase::Idle, None, None);
            } else {
                t.tx = None; // the turn task ends after the last sentence
            }
            return;
        }
        self.remember_finished(turn_id.clone());
        if self.voice_turn.as_ref() == Some(&turn_id) {
            // our question ended without anything to say (error, empty answer)
            self.voice_turn = None;
            self.send_state(AudioPhase::Idle, None, None);
        }
    }

    fn on_engine(&mut self, ev: EngineEvent) {
        match ev {
            EngineEvent::Sounding {
                marker,
                sound_ts_ms,
            } => {
                let Some(t) = self.turn.as_mut().filter(|t| t.id == marker.turn_id) else {
                    return;
                };
                tracing::info!(
                    turn_id = %marker.turn_id,
                    seq = marker.seq,
                    tts_ms = marker.tts_ms,
                    "sounding"
                );
                self.ctx.outbox.send(Event::Sounding {
                    turn_id: marker.turn_id,
                    seq: marker.seq,
                    sound_ts_ms,
                    tts_ms: marker.tts_ms,
                });
                if !t.speaking_sent {
                    t.speaking_sent = true;
                    self.send_state(AudioPhase::Speaking, None, None);
                }
            }
            EngineEvent::PlaybackStopped {
                cycle_ms,
                device_delay_ms,
            } => {
                let since_listen = self
                    .barge_in_at
                    .take()
                    .map(|t| t.elapsed().as_secs_f64() * 1000.0);
                tracing::info!(
                    cycle_ms = format!("{cycle_ms:.1}"),
                    device_delay_ms = format!("{device_delay_ms:.1}"),
                    stop_ms = format!("{:.1}", cycle_ms + device_delay_ms),
                    since_listen_ms = since_listen.map(|v| format!("{v:.1}")).unwrap_or_default(),
                    "barge-in playback stopped"
                );
            }
        }
    }

    fn on_internal(&mut self, int: Internal) {
        match int {
            Internal::ListenTimeout { generation } => self.on_listen_timeout(generation),
            Internal::Recognized {
                generation,
                client_ref,
                outcome,
            } => {
                if generation != self.generation {
                    tracing::info!("stale recognition dropped (barge-in)");
                    return;
                }
                self.recognizer = None;
                match outcome {
                    Outcome::Ask(ask) => {
                        if let Event::Ask {
                            text,
                            voice: Some(v),
                            source,
                            ..
                        } = &ask
                        {
                            // the words go to the conversation store, not into the journal
                            tracing::info!(
                                ?source,
                                audio_ms = v.audio_ms,
                                stt_ms = v.stt_ms,
                                release_to_ask_ms = now_ms().saturating_sub(v.released_ts_ms),
                                chars = text.chars().count(),
                                "voice ask"
                            );
                            tracing::debug!(text = %text, "voice ask text");
                        }
                        self.awaiting = Some(client_ref);
                        self.ctx.outbox.send(ask);
                    }
                    Outcome::Nothing { detail, reason } => {
                        tracing::info!(reason, "nothing understood");
                        self.send_state(AudioPhase::Idle, Some(detail), client_ref);
                    }
                }
            }
            Internal::TurnFinished { turn_id, error } => {
                if self.turn.as_ref().is_some_and(|t| t.id == turn_id) {
                    let t = self.turn.take().expect("turn exists");
                    tracing::info!(turn_id = %t.id, play = t.play, "turn spoken");
                    self.remember_finished(t.id);
                    self.send_state(AudioPhase::Idle, error, None);
                }
            }
        }
    }
}

/// Checks a recording and sends it to STT. `source` is `Voice` for the talk key and `Check` for
/// a spoken check from a file; both carry voice info, so the core speaks the answer.
pub async fn recognize(
    cfg: &AudioConfig,
    http: &reqwest::Client,
    rec: &Recording,
    released_ts_ms: u64,
    play: bool,
    client_ref: Option<String>,
    source: Source,
) -> Outcome {
    let nothing = |reason: String| Outcome::Nothing {
        detail: NOTHING_UNDERSTOOD.into(),
        reason,
    };
    if rec.held_ms() < cfg.min_record_ms as u64 {
        return nothing(format!("too short ({} ms)", rec.held_ms()));
    }
    dump_recording(&rec.samples);
    let (loudest, floor) = dsp::window_levels_dbfs(&rec.samples, dsp::STT_RATE as usize / 50);
    tracing::info!(
        audio_ms = rec.audio_ms(),
        held_ms = rec.held_ms(),
        loudest_dbfs = format!("{loudest:.1}"),
        floor_dbfs = format!("{floor:.1}"),
        "recording"
    );
    if dsp::is_silence(
        &rec.samples,
        dsp::STT_RATE,
        cfg.silence_dbfs,
        cfg.min_snr_db,
    ) {
        return nothing(format!(
            "silence (loudest {loudest:.1} dBFS, floor {floor:.1} dBFS)"
        ));
    }
    match speech::transcribe(http, cfg, &rec.samples).await {
        Err(e) => Outcome::Nothing {
            detail: speech::stt_problem(&e),
            reason: format!("STT {e}"),
        },
        Ok((raw, took)) => match dsp::clean_transcript(&raw) {
            None => nothing(format!("STT gave {raw:?}")),
            Some(text) => Outcome::Ask(Event::Ask {
                text,
                source,
                client_ref,
                voice: Some(VoiceInfo {
                    released_ts_ms,
                    audio_ms: rec.audio_ms(),
                    stt_ms: took.as_millis() as u64,
                    play,
                }),
            }),
        },
    }
}

/// With `ARCHENTIC_AUDIO_DUMP=<dir>` every recording is written there as WAV (for tuning the
/// silence detection; off by default).
fn dump_recording(samples: &[i16]) {
    let Some(dir) = std::env::var_os("ARCHENTIC_AUDIO_DUMP").filter(|d| !d.is_empty()) else {
        return;
    };
    let path = std::path::Path::new(&dir).join(format!("rec-{}.wav", now_ms()));
    if let Err(e) = std::fs::write(&path, dsp::wav_bytes(samples, dsp::STT_RATE)) {
        tracing::warn!(path = %path.display(), "cannot dump recording: {e}");
    }
}

/// Waits until the engine handed audio up to `pos` to PipeWire; gives up after the queued
/// audio's duration plus 2 s (PipeWire may be gone). Returns false if it gave up.
async fn wait_played(engine: &Engine, pos: u64) -> bool {
    if !engine.attached() {
        return true;
    }
    let queued = pos.saturating_sub(engine.played_pos());
    let deadline =
        Instant::now() + Duration::from_millis(queued * 1000 / PLAYBACK_RATE as u64 + 2_000);
    while engine.played_pos() < pos {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    true
}

/// PipeWire did not take the audio in time: drop what is queued, so it is not played much later
/// out of context when PipeWire comes back.
fn give_up_playback(engine: &Engine, turn_id: &str) {
    if engine.stop_playback() {
        tracing::warn!(
            turn_id,
            "playback stalled (PipeWire gone?); queued speech dropped"
        );
    }
}

/// Speaks the sentences of one turn in order. Ends when the core closed the turn (`done`) and
/// everything is played, or when TTS fails.
async fn run_turn(
    ctx: Ctx,
    turn_id: String,
    play: bool,
    mut rx: mpsc::UnboundedReceiver<SpeakItem>,
) {
    let mut prev_start: Option<u64> = None;
    let mut error = None;
    while let Some(item) = rx.recv().await {
        // one request ahead: start fetching sentence n+1 once sentence n is sounding
        if play
            && let Some(start) = prev_start
            && !wait_played(&ctx.engine, start + 1).await
        {
            give_up_playback(&ctx.engine, &turn_id);
        }
        // the settings of this very moment: a new voice or speed applies from the next sentence
        let cfg = ctx.cfg();
        let text = speech::apply_pronounce(&item.text, &cfg.pronounce);
        if text.trim().is_empty() {
            continue;
        }
        let start = ctx.engine.pushed_pos();
        let mut stream = match speech::speak(&ctx.http, &cfg, &text).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(turn_id, seq = item.seq, "TTS: {e}");
                error = Some(speech::tts_problem(&e));
                break;
            }
        };
        let mut first = true;
        loop {
            match stream.next_chunk().await {
                Ok(Some(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    if first {
                        first = false;
                        let tts_ms = item.received.elapsed().as_millis() as u64;
                        if play {
                            ctx.engine.push(
                                &chunk,
                                Some(Marker {
                                    turn_id: turn_id.clone(),
                                    seq: item.seq,
                                    tts_ms,
                                }),
                            );
                        } else {
                            tracing::info!(
                                turn_id,
                                seq = item.seq,
                                tts_ms,
                                "sounding (not played)"
                            );
                            ctx.outbox.send(Event::Sounding {
                                turn_id: turn_id.clone(),
                                seq: item.seq,
                                sound_ts_ms: now_ms(),
                                tts_ms,
                            });
                        }
                    } else if play {
                        ctx.engine.push(&chunk, None);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(turn_id, seq = item.seq, "TTS stream broke: {e:#}");
                    break;
                }
            }
        }
        if !first {
            prev_start = Some(start);
        }
    }
    if play {
        let end = ctx.engine.pushed_pos();
        if !wait_played(&ctx.engine, end).await {
            give_up_playback(&ctx.engine, &turn_id);
        }
        // let the last buffer reach the device before reporting idle
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    let _ = ctx.internal.send(Internal::TurnFinished { turn_id, error });
}

/// Checks the settings file every [`CONFIG_POLL`] and publishes changed settings. A file that
/// cannot be read keeps the settings as they are (WARN in the journal).
async fn watch_config(
    mut watcher: ConfigWatcher,
    tx: tokio::sync::watch::Sender<Arc<AudioConfig>>,
) {
    let mut tick = tokio::time::interval(CONFIG_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(result) = watcher.poll() else {
            continue;
        };
        match result {
            Ok(new) => {
                let old = tx.borrow().clone();
                if *old == new {
                    continue;
                }
                let restart = restart_fields_changed(&old, &new);
                if !restart.is_empty() {
                    tracing::warn!(
                        fields = %restart.join(","),
                        "audio.toml: these settings only apply after a restart of archentic-audio"
                    );
                }
                tracing::info!(
                    config = %watcher.path().display(),
                    voice = %new.voice,
                    speed = new.speed,
                    "settings reloaded"
                );
                if tx.send(Arc::new(new)).is_err() {
                    return;
                }
            }
            Err(e) => tracing::warn!("{e:#}; keeping the current settings"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn short_and_silent_recordings_are_nothing() {
        let cfg = AudioConfig {
            // unreachable: a request would fail with a different detail
            stt_url: "http://127.0.0.1:9".into(),
            ..Default::default()
        };
        let http = speech::client();
        let short = Recording {
            samples: vec![1000; 16_000 * 4 / 10],
            preroll: 16_000 * 3 / 10,
        };
        match recognize(&cfg, &http, &short, 0, true, None, Source::Voice).await {
            Outcome::Nothing { detail, reason } => {
                assert_eq!(detail, NOTHING_UNDERSTOOD);
                assert!(reason.contains("too short"), "{reason}");
            }
            o => panic!("{o:?}"),
        }
        let silent = Recording {
            samples: vec![3; 16_000],
            preroll: 0,
        };
        match recognize(&cfg, &http, &silent, 0, true, None, Source::Voice).await {
            Outcome::Nothing { reason, .. } => assert!(reason.contains("silence"), "{reason}"),
            o => panic!("{o:?}"),
        }
        // loud enough → STT is asked, which is down
        let loud = Recording {
            samples: (0..16_000)
                .map(|i| if i % 20 < 10 { 4000 } else { -4000 })
                .collect(),
            preroll: 0,
        };
        match recognize(&cfg, &http, &loud, 0, true, None, Source::Voice).await {
            Outcome::Nothing { detail, .. } => {
                assert!(detail.contains("Spracherkennung läuft nicht"), "{detail}")
            }
            o => panic!("{o:?}"),
        }
    }
}
