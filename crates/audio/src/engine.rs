//! The PipeWire engine of the audio service.
//!
//! One thread runs a PipeWire main loop with two streams, both s16le mono (PipeWire converts
//! to the graph format):
//!
//! - **capture** at 16 kHz, connected all the time. Every buffer goes into a short pre-roll
//!   ring; while a recording runs it is also appended to the recording. Starting a recording
//!   takes the pre-roll along, so the first syllable is never cut and there is no start-up delay.
//! - **playback** at 24 kHz (the PCM rate of `tts`), fed from a queue. It is activated when
//!   audio arrives (or ahead of time with [`Engine::prepare_playback`]) and deactivated after a
//!   few seconds of silence. Barge-in clears the queue under its lock and flushes the stream,
//!   so the next graph cycle is silent.
//!
//! The real-time `process` callbacks only touch the shared buffers behind short mutex locks and
//! send [`EngineEvent`]s through a non-blocking channel. If PipeWire goes away the loop ends and
//! is started again after 2 s; the buffers survive.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::Pod;
use pw::stream::{StreamFlags, StreamRc, StreamState};
use tokio::sync::mpsc::UnboundedSender;

use crate::pw::{mono_s16_format, state_name};

const SAMPLE_BYTES: usize = std::mem::size_of::<i16>();
/// Rate of the capture stream (what `stt` wants).
pub const CAPTURE_RATE: u32 = 16_000;
/// Rate of the playback stream (what `tts` delivers as `pcm`).
pub const PLAYBACK_RATE: u32 = 24_000;
/// Playback is deactivated after this much silence.
const PLAYBACK_IDLE: Duration = Duration::from_secs(5);

/// Wall clock in ms since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct EngineOpts {
    /// `target.object` of the capture stream; None: default source.
    pub input: Option<String>,
    /// `target.object` of the playback stream; None: default sink.
    pub output: Option<String>,
    /// `node.latency`, e.g. `512/48000`.
    pub latency: Option<String>,
    pub preroll_ms: u32,
    pub max_record_s: u32,
    /// Gain applied to everything pushed for playback.
    pub gain: f32,
}

impl Default for EngineOpts {
    fn default() -> Self {
        Self {
            input: None,
            output: None,
            latency: None,
            preroll_ms: 300,
            max_record_s: 60,
            gain: 1.0,
        }
    }
}

/// Identifies the first sample of a sentence in the playback queue.
#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub turn_id: String,
    pub seq: u32,
    /// `speak` received → first TTS chunk, in ms.
    pub tts_ms: u64,
}

/// What the engine reports from its real-time thread.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// The first sample of a marked sentence was handed to PipeWire; `sound_ts_ms` is when it
    /// becomes audible (hand-over time plus the device delay PipeWire reports).
    Sounding { marker: Marker, sound_ts_ms: u64 },
    /// After [`Engine::stop_playback`]: time until the first silent graph cycle, and the device
    /// delay after it (what was already handed over still sounds that long).
    PlaybackStopped { cycle_ms: f64, device_delay_ms: f64 },
}

/// A finished recording at [`CAPTURE_RATE`].
#[derive(Debug, Clone, Default)]
pub struct Recording {
    pub samples: Vec<i16>,
    /// Samples at the start that came from the pre-roll (before the key went down).
    pub preroll: usize,
}

impl Recording {
    /// Duration of the whole recording in ms.
    pub fn audio_ms(&self) -> u64 {
        self.samples.len() as u64 * 1000 / CAPTURE_RATE as u64
    }
    /// Duration while the key was held (without pre-roll) in ms.
    pub fn held_ms(&self) -> u64 {
        self.samples.len().saturating_sub(self.preroll) as u64 * 1000 / CAPTURE_RATE as u64
    }
}

struct CaptureBuf {
    preroll: VecDeque<i16>,
    preroll_cap: usize,
    recording: Option<Vec<i16>>,
    preroll_len: usize,
    max_samples: usize,
    last_buffer: Option<Instant>,
}

struct PlayBuf {
    queue: VecDeque<i16>,
    /// Samples ever pushed / handed to PipeWire (positions for markers).
    pushed: u64,
    written: u64,
    markers: VecDeque<(u64, Marker)>,
    /// Set by `stop_playback` while audio was playing; answered by the next cycle.
    clear_requested: Option<Instant>,
    /// Whether the stream is (to be) active.
    active: bool,
    last_audio: Instant,
    device_delay_ms: f64,
    cycles: u64,
}

enum Cmd {
    Activate,
    Flush,
}

/// Handle to the engine; cheap to share (`Arc`).
pub struct Engine {
    opts: EngineOpts,
    cap: Arc<Mutex<CaptureBuf>>,
    play: Arc<Mutex<PlayBuf>>,
    cmd: Option<Mutex<pw::channel::Sender<Cmd>>>,
    running: Arc<AtomicBool>,
}

impl Engine {
    fn with_buffers(opts: EngineOpts) -> Self {
        let preroll_cap = (CAPTURE_RATE as usize * opts.preroll_ms as usize) / 1000;
        let max_samples = CAPTURE_RATE as usize * opts.max_record_s as usize;
        Self {
            cap: Arc::new(Mutex::new(CaptureBuf {
                preroll: VecDeque::with_capacity(preroll_cap + 4096),
                preroll_cap,
                recording: None,
                preroll_len: 0,
                max_samples,
                last_buffer: None,
            })),
            play: Arc::new(Mutex::new(PlayBuf {
                queue: VecDeque::with_capacity(PLAYBACK_RATE as usize * 10),
                pushed: 0,
                written: 0,
                markers: VecDeque::new(),
                clear_requested: None,
                active: false,
                last_audio: Instant::now(),
                device_delay_ms: 0.0,
                cycles: 0,
            })),
            cmd: None,
            running: Arc::new(AtomicBool::new(false)),
            opts,
        }
    }

    /// An engine without PipeWire: recordings stay empty, pushed audio is never played.
    /// For tests and for running without a sound server.
    pub fn detached(opts: EngineOpts) -> Self {
        Self::with_buffers(opts)
    }

    /// Starts the PipeWire thread. Events go to `events`.
    pub fn start(opts: EngineOpts, events: UnboundedSender<EngineEvent>) -> Self {
        let mut engine = Self::with_buffers(opts);
        let (tx, rx) = pw::channel::channel::<Cmd>();
        engine.cmd = Some(Mutex::new(tx));
        let shared = Shared {
            opts: engine.opts.clone(),
            cap: engine.cap.clone(),
            play: engine.play.clone(),
            events,
            running: engine.running.clone(),
        };
        std::thread::Builder::new()
            .name("pipewire".into())
            .spawn(move || engine_thread(shared, rx))
            .expect("spawning the PipeWire thread");
        engine
    }

    /// True while the PipeWire loop runs and the microphone delivered audio in the last second.
    pub fn capture_alive(&self) -> bool {
        self.running.load(Ordering::Relaxed)
            && self
                .cap
                .lock()
                .unwrap()
                .last_buffer
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
    }

    /// Starts a recording that begins with the pre-roll. A running recording is restarted.
    pub fn start_recording(&self) {
        let mut c = self.cap.lock().unwrap();
        let pre: Vec<i16> = c.preroll.iter().copied().collect();
        c.preroll_len = pre.len();
        let mut rec = Vec::with_capacity(CAPTURE_RATE as usize * 10);
        rec.extend(pre);
        c.recording = Some(rec);
    }

    /// Ends the recording. `None` if none was running.
    pub fn stop_recording(&self) -> Option<Recording> {
        let mut c = self.cap.lock().unwrap();
        let samples = c.recording.take()?;
        Some(Recording {
            samples,
            preroll: c.preroll_len,
        })
    }

    pub fn recording(&self) -> bool {
        self.cap.lock().unwrap().recording.is_some()
    }

    /// Feeds samples to the capture side as if PipeWire delivered them (tests).
    pub fn inject_capture(&self, samples: &[i16]) {
        capture_samples(&mut self.cap.lock().unwrap(), samples.iter().copied());
    }

    /// Activates the playback stream ahead of time, so the first chunk needs no wake-up.
    pub fn prepare_playback(&self) {
        let activate = {
            let mut p = self.play.lock().unwrap();
            p.last_audio = Instant::now();
            !std::mem::replace(&mut p.active, true)
        };
        if activate {
            self.send(Cmd::Activate);
        }
    }

    /// Appends samples at [`PLAYBACK_RATE`] to the playback queue (gain applied here). With a
    /// marker, the engine reports [`EngineEvent::Sounding`] when the first of them is played.
    pub fn push(&self, samples: &[i16], marker: Option<Marker>) {
        let gain = self.opts.gain;
        let activate = {
            let mut p = self.play.lock().unwrap();
            if let Some(m) = marker {
                let pos = p.pushed;
                p.markers.push_back((pos, m));
            }
            p.queue.extend(samples.iter().map(|&s| {
                if gain == 1.0 {
                    s
                } else {
                    (s as f32 * gain).clamp(i16::MIN as f32, i16::MAX as f32) as i16
                }
            }));
            p.pushed += samples.len() as u64;
            p.last_audio = Instant::now();
            !std::mem::replace(&mut p.active, true)
        };
        if activate {
            self.send(Cmd::Activate);
        }
    }

    /// Drops everything queued for playback (barge-in). Returns true if audio was playing.
    pub fn stop_playback(&self) -> bool {
        let was_playing = {
            let mut p = self.play.lock().unwrap();
            let playing = !p.queue.is_empty();
            p.queue.clear();
            p.written = p.pushed;
            p.markers.clear();
            if playing && self.cmd.is_some() {
                p.clear_requested = Some(Instant::now());
            }
            playing
        };
        if was_playing {
            self.send(Cmd::Flush);
        }
        was_playing
    }

    /// Position (samples since start) up to which audio was handed to PipeWire.
    pub fn played_pos(&self) -> u64 {
        self.play.lock().unwrap().written
    }

    /// Position (samples since start) up to which audio was pushed.
    pub fn pushed_pos(&self) -> u64 {
        self.play.lock().unwrap().pushed
    }

    /// Whether there is a PipeWire thread at all (false for [`Engine::detached`]).
    pub fn attached(&self) -> bool {
        self.cmd.is_some()
    }

    fn send(&self, cmd: Cmd) {
        if let Some(tx) = &self.cmd {
            let _ = tx.lock().unwrap().send(cmd);
        }
    }
}

fn capture_samples(c: &mut CaptureBuf, samples: impl Iterator<Item = i16> + Clone) {
    if let Some(rec) = c.recording.as_mut() {
        let room = c.max_samples.saturating_sub(rec.len());
        rec.extend(samples.clone().take(room));
    }
    c.preroll.extend(samples);
    let excess = c.preroll.len().saturating_sub(c.preroll_cap);
    c.preroll.drain(..excess);
    c.last_buffer = Some(Instant::now());
}

struct Shared {
    opts: EngineOpts,
    cap: Arc<Mutex<CaptureBuf>>,
    play: Arc<Mutex<PlayBuf>>,
    events: UnboundedSender<EngineEvent>,
    running: Arc<AtomicBool>,
}

fn engine_thread(shared: Shared, rx: pw::channel::Receiver<Cmd>) {
    pw::init();
    let mut rx = rx;
    loop {
        let (back, result) = run_loop(&shared, rx);
        rx = back;
        shared.running.store(false, Ordering::Relaxed);
        {
            // a new stream starts inactive, and speech queued for the old one is stale: it must
            // not be played whenever PipeWire comes back
            let mut p = shared.play.lock().unwrap();
            p.active = false;
            p.queue.clear();
            p.markers.clear();
            p.written = p.pushed;
        }
        match result {
            Ok(()) => tracing::warn!("PipeWire loop ended; starting again in 2 s"),
            Err(e) => tracing::warn!("PipeWire: {e:#}; trying again in 2 s"),
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn stream_props(
    category: &str,
    node_name: &str,
    target: Option<&str>,
    latency: Option<&str>,
) -> pw::properties::PropertiesBox {
    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => category,
        *pw::keys::MEDIA_ROLE => "Communication",
        *pw::keys::APP_NAME => "archentic",
        *pw::keys::NODE_NAME => node_name,
    };
    if let Some(l) = latency {
        props.insert(*pw::keys::NODE_LATENCY, l);
    }
    if let Some(t) = target {
        props.insert(*pw::keys::TARGET_OBJECT, t);
    }
    props
}

/// Runs one PipeWire session until an error. Always hands the command receiver back.
fn run_loop(
    shared: &Shared,
    rx: pw::channel::Receiver<Cmd>,
) -> (pw::channel::Receiver<Cmd>, Result<()>) {
    let mainloop = match pw::main_loop::MainLoopRc::new(None) {
        Ok(m) => m,
        Err(e) => return (rx, Err(anyhow!("PipeWire main loop: {e}"))),
    };
    let setup = setup(shared, &mainloop);
    let (streams, failure) = match setup {
        Ok(s) => s,
        Err(e) => return (rx, Err(e)),
    };
    let (capture, playback, _core, _core_listener, _l1, _l2) = streams;

    // commands from the service
    let pb = playback.clone();
    let play_state = shared.play.clone();
    let attached = rx.attach(mainloop.loop_(), move |cmd| match cmd {
        Cmd::Activate => {
            if play_state.lock().unwrap().active {
                let _ = pb.set_active(true);
            }
        }
        Cmd::Flush => {
            let _ = pb.flush(false);
        }
    });

    // housekeeping: stop on failure, deactivate idle playback
    let ml = mainloop.clone();
    let pb = playback.clone();
    let play_state = shared.play.clone();
    let fail = failure.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if fail.lock().unwrap().is_some() {
            ml.quit();
            return;
        }
        let deactivate = {
            let mut p = play_state.lock().unwrap();
            if p.active && p.queue.is_empty() && p.last_audio.elapsed() > PLAYBACK_IDLE {
                p.active = false;
                true
            } else {
                false
            }
        };
        if deactivate {
            let _ = pb.set_active(false);
            tracing::debug!("playback stream deactivated (idle)");
        }
    });
    let armed = timer
        .update_timer(
            Some(Duration::from_millis(100)),
            Some(Duration::from_millis(100)),
        )
        .into_result();
    if let Err(e) = armed {
        let rx = attached.deattach();
        return (rx, Err(anyhow!("arming timer: {e:?}")));
    }

    shared.running.store(true, Ordering::Relaxed);
    tracing::info!(
        input = shared.opts.input.as_deref().unwrap_or("default"),
        output = shared.opts.output.as_deref().unwrap_or("default"),
        "PipeWire streams connected"
    );
    mainloop.run();
    shared.running.store(false, Ordering::Relaxed);

    let _ = capture.disconnect();
    let _ = playback.disconnect();
    drop(timer);
    let rx = attached.deattach();
    let err = failure.lock().unwrap().take();
    (rx, err.map_or(Ok(()), |e| Err(anyhow!(e))))
}

type Streams = (
    StreamRc,
    StreamRc,
    pw::core::CoreRc,
    pw::core::Listener,
    pw::stream::StreamListener<()>,
    pw::stream::StreamListener<()>,
);

#[allow(clippy::type_complexity)]
fn setup(
    shared: &Shared,
    mainloop: &pw::main_loop::MainLoopRc,
) -> Result<(Streams, Arc<Mutex<Option<String>>>)> {
    let context = pw::context::ContextRc::new(mainloop, None).context("PipeWire context")?;
    let core = context.connect_rc(None).context("connecting to PipeWire")?;
    let failure: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let f = failure.clone();
    let core_listener = core
        .add_listener_local()
        .error(move |id, _seq, res, message| {
            // id 0 is the core itself: the connection to the daemon is gone
            if id == 0 {
                *f.lock().unwrap() = Some(format!("PipeWire core error {res}: {message}"));
            }
        })
        .register();

    // ---- capture ----
    let props = stream_props(
        "Capture",
        "archentic-audio-capture",
        shared.opts.input.as_deref(),
        shared.opts.latency.as_deref(),
    );
    let capture = StreamRc::new(core.clone(), "archentic-audio-capture", props)?;
    let f = failure.clone();
    let cap = shared.cap.clone();
    let cap_listener = capture
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, old, new| {
            tracing::debug!("capture stream {} → {}", state_name(&old), state_name(&new));
            if let StreamState::Error(e) = &new {
                *f.lock().unwrap() = Some(format!("capture stream: {e}"));
            }
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }
            let data = &mut datas[0];
            let offset = data.chunk().offset() as usize;
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else { return };
            let end = (offset + size).min(bytes.len());
            let bytes = &bytes[offset.min(end)..end];
            let samples = bytes
                .as_chunks::<SAMPLE_BYTES>()
                .0
                .iter()
                .map(|s| i16::from_le_bytes([s[0], s[1]]));
            capture_samples(&mut cap.lock().unwrap(), samples);
        })
        .register()?;
    let format = mono_s16_format(CAPTURE_RATE)?;
    let mut params = [Pod::from_bytes(&format).ok_or_else(|| anyhow!("bad format pod"))?];
    capture.connect(
        spa::utils::Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut params,
    )?;

    // ---- playback ----
    let props = stream_props(
        "Playback",
        "archentic-audio-playback",
        shared.opts.output.as_deref(),
        shared.opts.latency.as_deref(),
    );
    let playback = StreamRc::new(core.clone(), "archentic-audio-playback", props)?;
    let f = failure.clone();
    let play = shared.play.clone();
    let events = shared.events.clone();
    let play_listener = playback
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, old, new| {
            tracing::debug!(
                "playback stream {} → {}",
                state_name(&old),
                state_name(&new)
            );
            if let StreamState::Error(e) = &new {
                *f.lock().unwrap() = Some(format!("playback stream: {e}"));
            }
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let requested = buffer.requested() as usize;
            let now = Instant::now();
            let wall = now_ms();
            let mut guard = play.lock().unwrap();
            let p = &mut *guard;
            p.cycles += 1;
            if (p.cycles == 1 || p.cycles.is_multiple_of(50))
                && let Ok(t) = stream.time()
            {
                p.device_delay_ms =
                    crate::pw::ticks_to_ms(t.delay(), (t.rate().num, t.rate().denom));
            }
            if let Some(at) = p.clear_requested.take() {
                let _ = events.send(EngineEvent::PlaybackStopped {
                    cycle_ms: now.duration_since(at).as_secs_f64() * 1000.0,
                    device_delay_ms: p.device_delay_ms,
                });
            }
            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }
            let data = &mut datas[0];
            let Some(slice) = data.data() else { return };
            let capacity = slice.len() / SAMPLE_BYTES;
            let frames = if requested > 0 {
                requested.min(capacity)
            } else {
                capacity
            };
            let available = p.queue.len().min(frames);
            while let Some((pos, _)) = p.markers.front() {
                if *pos >= p.written + available as u64 {
                    break;
                }
                let (pos, marker) = p.markers.pop_front().expect("front exists");
                let offset = pos.saturating_sub(p.written);
                // audible, not just handed over: add what is still between us and the speaker
                let sound_ts_ms = wall
                    + offset * 1000 / PLAYBACK_RATE as u64
                    + p.device_delay_ms.max(0.0).round() as u64;
                let _ = events.send(EngineEvent::Sounding {
                    marker,
                    sound_ts_ms,
                });
            }
            for i in 0..frames {
                let v = if i < available {
                    p.queue.pop_front().unwrap_or(0)
                } else {
                    0
                };
                slice[i * SAMPLE_BYTES..(i + 1) * SAMPLE_BYTES].copy_from_slice(&v.to_le_bytes());
            }
            p.written += available as u64;
            if available > 0 {
                p.last_audio = now;
            }
            drop(guard);
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = SAMPLE_BYTES as i32;
            *chunk.size_mut() = (frames * SAMPLE_BYTES) as u32;
        })
        .register()?;
    let format = mono_s16_format(PLAYBACK_RATE)?;
    let mut params = [Pod::from_bytes(&format).ok_or_else(|| anyhow!("bad format pod"))?];
    playback.connect(
        spa::utils::Direction::Output,
        None,
        StreamFlags::AUTOCONNECT
            | StreamFlags::MAP_BUFFERS
            | StreamFlags::RT_PROCESS
            | StreamFlags::INACTIVE,
        &mut params,
    )?;
    // audio may already be waiting (pushed while PipeWire was away)
    if shared.play.lock().unwrap().active {
        let _ = playback.set_active(true);
    }

    Ok((
        (
            capture,
            playback,
            core,
            core_listener,
            cap_listener,
            play_listener,
        ),
        failure,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preroll_and_recording() {
        let e = Engine::detached(EngineOpts {
            preroll_ms: 100, // 1600 samples
            max_record_s: 1,
            ..Default::default()
        });
        e.inject_capture(&vec![1; 3000]);
        assert!(e.stop_recording().is_none());
        e.start_recording();
        assert!(e.recording());
        e.inject_capture(&vec![2; 800]);
        let r = e.stop_recording().unwrap();
        assert_eq!(r.preroll, 1600);
        assert_eq!(r.samples.len(), 2400);
        assert!(r.samples[..1600].iter().all(|&v| v == 1));
        assert!(r.samples[1600..].iter().all(|&v| v == 2));
        assert_eq!(r.held_ms(), 50);
        assert_eq!(r.audio_ms(), 150);
    }

    #[test]
    fn recording_is_capped() {
        let e = Engine::detached(EngineOpts {
            preroll_ms: 0,
            max_record_s: 1,
            ..Default::default()
        });
        e.start_recording();
        e.inject_capture(&vec![3; 20_000]);
        assert_eq!(e.stop_recording().unwrap().samples.len(), 16_000);
    }

    #[test]
    fn push_and_clear() {
        let e = Engine::detached(EngineOpts {
            gain: 0.5,
            ..Default::default()
        });
        e.push(&[100, 200], None);
        assert_eq!(e.pushed_pos(), 2);
        assert_eq!(e.played_pos(), 0);
        assert_eq!(e.play.lock().unwrap().queue, [50, 100]);
        assert!(e.stop_playback());
        assert_eq!(e.played_pos(), 2);
        assert!(!e.stop_playback());
    }
}
