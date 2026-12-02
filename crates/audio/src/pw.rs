//! Recording and playback through PipeWire (crate `pipewire` 0.10, libpipewire 1.6).
//!
//! One [`run_session`] call opens one main loop with up to one capture and one playback
//! stream (both s16le mono at a rate of our choice; PipeWire's adapter converts to the
//! graph rate and channel layout). The real-time `process` callbacks only touch data
//! behind an `Arc<Mutex<…>>` (never contended for long) and record `Instant`s, so the
//! caller gets the samples plus timing facts afterwards.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::Pod;
use pw::stream::{StreamFlags, StreamRc, StreamState};

const SAMPLE_BYTES: usize = std::mem::size_of::<i16>();

/// Common stream settings.
#[derive(Clone, Debug, Default)]
pub struct StreamOpts {
    /// Requested latency, e.g. "256/48000" (sets `node.latency`). `None`: PipeWire default.
    pub latency: Option<String>,
}

/// What to record.
#[derive(Clone, Debug)]
pub struct CaptureSpec {
    pub rate: u32,
    /// Node name or serial to record from (`target.object`); `None` = default source.
    pub target: Option<String>,
    /// Record the monitor of the default sink instead of a source (`stream.capture.sink`).
    pub capture_sink: bool,
    /// Stop once this many frames are recorded.
    pub frames: usize,
}

/// Where playback samples come from.
pub enum PlaySource {
    /// Everything known up front.
    Samples(Vec<i16>),
    /// Streamed: chunks arrive over a channel; the sender hanging up means "end".
    /// `first` is already-received data that is queued before the stream starts.
    Channel {
        first: Vec<i16>,
        rx: Receiver<Vec<i16>>,
    },
}

/// What to play.
pub struct PlaybackSpec {
    pub rate: u32,
    pub source: PlaySource,
    /// Sample index whose output time should be recorded (e.g. the click in the loopback test).
    pub marker: Option<usize>,
}

/// One state change of a stream, relative to the session start.
#[derive(Clone, Debug)]
pub struct StateEvent {
    pub at: Duration,
    pub state: String,
}

/// Facts about the capture stream.
#[derive(Clone, Debug, Default)]
pub struct CaptureReport {
    pub samples: Vec<i16>,
    pub rate: u32,
    /// Session start → first `process` call that delivered data.
    pub first_buffer: Option<Duration>,
    /// Session start → first buffer that contained a non-zero sample.
    pub first_nonzero: Option<Duration>,
    /// Frames in the first buffer (in the stream's rate).
    pub first_buffer_frames: usize,
    /// For every delivered buffer: (arrival relative to session start, first frame index, frames).
    pub buffers: Vec<(Duration, usize, usize)>,
    /// `pw_time` delay from the device, in ticks, and the tick rate.
    pub delay_ticks: i64,
    pub delay_rate: (u32, u32),
    /// `pw_time.size`: frames per quantum as seen by the stream (since PipeWire 1.1).
    pub quantum_size: u64,
    pub states: Vec<StateEvent>,
}

/// Facts about the playback stream.
#[derive(Clone, Debug, Default)]
pub struct PlaybackReport {
    pub rate: u32,
    /// Session start → first `process` call (the graph asked for data for the first time).
    pub first_request: Option<Duration>,
    /// Session start → first `process` call in which real (queued) audio was handed over.
    pub first_audio: Option<Duration>,
    /// Frames the graph requested in the first cycle (`buffer.requested`).
    pub first_requested: u64,
    /// Time (relative to session start) at which the marker sample was handed over,
    /// corrected by its offset within the buffer.
    pub marker_at: Option<Duration>,
    /// `pw_time` delay to the device, in ticks, and the tick rate (sampled in the first cycles).
    pub delay_ticks: i64,
    pub delay_rate: (u32, u32),
    pub quantum_size: u64,
    /// Frames handed over that came from the source (excluding silence padding).
    pub frames_played: usize,
    /// Number of cycles in which the source had too little data (streaming underruns).
    pub underruns: usize,
    pub states: Vec<StateEvent>,
}

#[derive(Debug, Default)]
pub struct SessionReport {
    pub capture: Option<CaptureReport>,
    pub playback: Option<PlaybackReport>,
    /// Total wall time of the session.
    pub total: Duration,
}

impl SessionReport {
    pub fn capture(&self) -> &CaptureReport {
        self.capture
            .as_ref()
            .expect("session had no capture stream")
    }
    pub fn playback(&self) -> &PlaybackReport {
        self.playback
            .as_ref()
            .expect("session had no playback stream")
    }
}

/// Converts a delay in ticks at `num/denom` seconds per tick into milliseconds.
pub fn ticks_to_ms(ticks: i64, rate: (u32, u32)) -> f64 {
    if rate.1 == 0 {
        return 0.0;
    }
    ticks as f64 * rate.0 as f64 / rate.1 as f64 * 1000.0
}

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Serialized EnumFormat pod: s16le, mono, at `rate`.
pub(crate) fn mono_s16_format(rate: u32) -> Result<Vec<u8>> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::S16LE);
    info.set_rate(rate);
    info.set_channels(1);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    let obj = spa::pod::Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Format,
        id: spa::sys::SPA_PARAM_EnumFormat,
        properties: info.into(),
    };
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|e| anyhow!("serializing format pod: {e:?}"))?
    .0
    .into_inner();
    Ok(bytes)
}

pub(crate) fn state_name(s: &StreamState) -> String {
    match s {
        StreamState::Error(e) => format!("error: {e}"),
        StreamState::Unconnected => "unconnected".into(),
        StreamState::Connecting => "connecting".into(),
        StreamState::Paused => "paused".into(),
        StreamState::Streaming => "streaming".into(),
    }
}

struct PlayState {
    queue: VecDeque<i16>,
    rx: Option<Receiver<Vec<i16>>>,
    /// Source exhausted (all data consumed and no more coming).
    finished: bool,
    finished_at: Option<Instant>,
    written: usize,
    marker: Option<usize>,
    report: PlaybackReport,
}

struct CapState {
    frames_wanted: usize,
    done: bool,
    report: CaptureReport,
}

/// Runs one session. Returns when the capture has its frames and the playback source is
/// exhausted (plus `tail` so the last samples reach the device), or after `timeout`.
pub fn run_session(
    opts: &StreamOpts,
    capture: Option<CaptureSpec>,
    playback: Option<PlaybackSpec>,
    tail: Duration,
    timeout: Duration,
) -> Result<SessionReport> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).context("PipeWire main loop")?;
    let context = pw::context::ContextRc::new(&mainloop, None).context("PipeWire context")?;
    let core = context.connect_rc(None).context("connecting to PipeWire")?;

    let start = Instant::now();
    let failure: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    // ---- capture stream ----
    let cap_state: Option<Arc<Mutex<CapState>>> = capture.as_ref().map(|c| {
        Arc::new(Mutex::new(CapState {
            frames_wanted: c.frames,
            done: false,
            report: CaptureReport {
                rate: c.rate,
                samples: Vec::with_capacity(c.frames + 4096),
                ..Default::default()
            },
        }))
    });
    let mut cap_stream: Option<(StreamRc, _)> = None;
    if let (Some(spec), Some(state)) = (&capture, &cap_state) {
        let mut props = properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Communication",
            *pw::keys::APP_NAME => "archentic",
            *pw::keys::NODE_NAME => "archentic-trial-capture",
        };
        if let Some(l) = &opts.latency {
            props.insert(*pw::keys::NODE_LATENCY, l.as_str());
        }
        if let Some(t) = &spec.target {
            props.insert(*pw::keys::TARGET_OBJECT, t.as_str());
        }
        if spec.capture_sink {
            props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
        }
        let stream = StreamRc::new(core.clone(), "archentic-capture", props)?;
        let st_state = state.clone();
        let st_fail = failure.clone();
        let st_proc = state.clone();
        let listener = stream
            .add_local_listener_with_user_data(())
            .state_changed(move |_, _, _old, new| {
                let name = state_name(&new);
                if let StreamState::Error(e) = &new {
                    *st_fail.lock().unwrap() = Some(format!("capture stream: {e}"));
                }
                st_state.lock().unwrap().report.states.push(StateEvent {
                    at: start.elapsed(),
                    state: name,
                });
            })
            .process(move |stream, _| {
                let now = start.elapsed();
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
                let frames = bytes.len() / SAMPLE_BYTES;
                let mut st = st_proc.lock().unwrap();
                if st.done || frames == 0 {
                    return;
                }
                let r = &mut st.report;
                if r.first_buffer.is_none() {
                    r.first_buffer = Some(now);
                    r.first_buffer_frames = frames;
                    if let Ok(t) = stream.time() {
                        r.delay_ticks = t.delay();
                        r.delay_rate = (t.rate().num, t.rate().denom);
                        r.quantum_size = t.as_raw().size;
                    }
                }
                let first_index = r.samples.len();
                let mut nonzero = false;
                for s in bytes.as_chunks::<SAMPLE_BYTES>().0 {
                    let v = i16::from_le_bytes([s[0], s[1]]);
                    nonzero |= v != 0;
                    r.samples.push(v);
                }
                if nonzero && r.first_nonzero.is_none() {
                    r.first_nonzero = Some(now);
                }
                r.buffers.push((now, first_index, frames));
                if r.samples.len() >= st.frames_wanted {
                    st.done = true;
                }
            })
            .register()?;
        let format = mono_s16_format(spec.rate)?;
        let mut params = [Pod::from_bytes(&format).ok_or_else(|| anyhow!("bad format pod"))?];
        stream.connect(
            spa::utils::Direction::Input,
            None,
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut params,
        )?;
        cap_stream = Some((stream, listener));
    }

    // ---- playback stream ----
    let play_state: Option<Arc<Mutex<PlayState>>> = playback.map(|p| {
        let (queue, rx) = match p.source {
            PlaySource::Samples(s) => (VecDeque::from(s), None),
            PlaySource::Channel { first, rx } => (VecDeque::from(first), Some(rx)),
        };
        Arc::new(Mutex::new(PlayState {
            queue,
            rx,
            finished: false,
            finished_at: None,
            written: 0,
            marker: p.marker,
            report: PlaybackReport {
                rate: p.rate,
                ..Default::default()
            },
        }))
    });
    let mut play_stream: Option<(StreamRc, _)> = None;
    if let Some(state) = &play_state {
        let rate = state.lock().unwrap().report.rate;
        let mut props = properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => "Communication",
            *pw::keys::APP_NAME => "archentic",
            *pw::keys::NODE_NAME => "archentic-trial-playback",
        };
        if let Some(l) = &opts.latency {
            props.insert(*pw::keys::NODE_LATENCY, l.as_str());
        }
        let stream = StreamRc::new(core.clone(), "archentic-playback", props)?;
        let st_state = state.clone();
        let st_fail = failure.clone();
        let st_proc = state.clone();
        let listener = stream
            .add_local_listener_with_user_data(())
            .state_changed(move |_, _, _old, new| {
                let name = state_name(&new);
                if let StreamState::Error(e) = &new {
                    *st_fail.lock().unwrap() = Some(format!("playback stream: {e}"));
                }
                st_state.lock().unwrap().report.states.push(StateEvent {
                    at: start.elapsed(),
                    state: name,
                });
            })
            .process(move |stream, _| {
                let now = start.elapsed();
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let requested = buffer.requested() as usize;
                let mut st = st_proc.lock().unwrap();
                let st = &mut *st;
                // pull everything that has arrived from the streaming source
                if let Some(rx) = &st.rx {
                    loop {
                        match rx.try_recv() {
                            Ok(chunk) => st.queue.extend(chunk),
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                st.rx = None;
                                break;
                            }
                        }
                    }
                }
                let r = &mut st.report;
                if r.first_request.is_none() {
                    r.first_request = Some(now);
                    r.first_requested = requested as u64;
                }
                if r.delay_ticks == 0
                    && let Ok(t) = stream.time()
                {
                    r.delay_ticks = t.delay();
                    r.delay_rate = (t.rate().num, t.rate().denom);
                    r.quantum_size = t.as_raw().size;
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
                let available = st.queue.len().min(frames);
                if available > 0 && st.report.first_audio.is_none() {
                    st.report.first_audio = Some(now);
                }
                if available < frames && st.rx.is_some() && st.report.first_audio.is_some() {
                    st.report.underruns += 1;
                }
                if let Some(m) = st.marker.filter(|_| st.report.marker_at.is_none())
                    && m >= st.written
                    && m < st.written + available
                {
                    let offset = (m - st.written) as f64 / st.report.rate as f64;
                    st.report.marker_at = Some(now + Duration::from_secs_f64(offset));
                }
                for i in 0..frames {
                    let v = if i < available {
                        st.queue.pop_front().unwrap_or(0)
                    } else {
                        0
                    };
                    slice[i * SAMPLE_BYTES..(i + 1) * SAMPLE_BYTES]
                        .copy_from_slice(&v.to_le_bytes());
                }
                st.written += available;
                st.report.frames_played += available;
                if st.queue.is_empty() && st.rx.is_none() && !st.finished {
                    st.finished = true;
                    st.finished_at = Some(Instant::now());
                }
                let chunk = data.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = SAMPLE_BYTES as i32;
                *chunk.size_mut() = (frames * SAMPLE_BYTES) as u32;
            })
            .register()?;
        let format = mono_s16_format(rate)?;
        let mut params = [Pod::from_bytes(&format).ok_or_else(|| anyhow!("bad format pod"))?];
        stream.connect(
            spa::utils::Direction::Output,
            None,
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut params,
        )?;
        play_stream = Some((stream, listener));
    }

    // ---- stop condition, polled on the main thread ----
    let ml = mainloop.clone();
    let t_cap = cap_state.clone();
    let t_play = play_state.clone();
    let t_fail = failure.clone();
    let timed_out = Arc::new(Mutex::new(false));
    let t_timed_out = timed_out.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        let cap_done = t_cap.as_ref().is_none_or(|c| c.lock().unwrap().done);
        let play_done = t_play.as_ref().is_none_or(|p| {
            p.lock()
                .unwrap()
                .finished_at
                .is_some_and(|t| t.elapsed() >= tail)
        });
        if t_fail.lock().unwrap().is_some() || (cap_done && play_done) {
            ml.quit();
        } else if start.elapsed() > timeout {
            *t_timed_out.lock().unwrap() = true;
            ml.quit();
        }
    });
    timer
        .update_timer(
            Some(Duration::from_millis(5)),
            Some(Duration::from_millis(5)),
        )
        .into_result()
        .map_err(|e| anyhow!("arming timer: {e:?}"))?;

    mainloop.run();
    let total = start.elapsed();

    if let Some((s, _)) = &cap_stream {
        let _ = s.disconnect();
    }
    if let Some((s, _)) = &play_stream {
        let _ = s.disconnect();
    }
    drop(timer);
    drop(cap_stream);
    drop(play_stream);

    if let Some(e) = failure.lock().unwrap().take() {
        return Err(anyhow!(e));
    }
    if *timed_out.lock().unwrap() {
        eprintln!(
            "warning: session stopped by timeout after {:.1} s",
            total.as_secs_f64()
        );
    }
    Ok(SessionReport {
        capture: cap_state.map(|c| std::mem::take(&mut c.lock().unwrap().report)),
        playback: play_state.map(|p| std::mem::take(&mut p.lock().unwrap().report)),
        total,
    })
}
