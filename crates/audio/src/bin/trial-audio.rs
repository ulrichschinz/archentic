//! Trial c of step 3: record and play audio through PipeWire from Rust and measure latency.
//!
//! Everything that is played is kept quiet and short (gain well below full scale).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use archentic_audio::pw::{
    self, CaptureSpec, PlaySource, PlaybackSpec, StreamOpts, ms, ticks_to_ms,
};
use archentic_audio::{cpal_io, http, signal};
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "trial-audio",
    about = "Step 3, trial c: PipeWire audio from Rust, with latency measurements"
)]
struct Cli {
    /// Requested node latency, e.g. 256/48000 (default: PipeWire's choice, here 1024/48000).
    #[arg(long, global = true)]
    latency: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Record N seconds of 16 kHz mono s16 from the default source into a WAV file.
    Record {
        #[arg(long, default_value_t = 3.0)]
        seconds: f64,
        #[arg(long, default_value = "recording.wav")]
        out: PathBuf,
        #[arg(long, default_value_t = 16_000)]
        rate: u32,
        /// Node name or serial to record from instead of the default source.
        #[arg(long)]
        target: Option<String>,
        /// Also send the recording to the STT service and print the text.
        #[arg(long)]
        stt: bool,
    },
    /// Play a WAV file (or raw s16le mono PCM with --raw-rate) to the default sink.
    Play {
        file: PathBuf,
        /// Treat the file as raw s16le mono PCM at this rate.
        #[arg(long)]
        raw_rate: Option<u32>,
        #[arg(long, default_value_t = 0.3)]
        gain: f32,
    },
    /// Start-up latency of capture and playback streams (plays only silence).
    Latency {
        #[arg(long, default_value_t = 5)]
        runs: usize,
    },
    /// Play a short quiet click while recording and look for it in the recording.
    Loopback {
        #[arg(long, value_enum, default_value_t = LoopSource::Both)]
        source: LoopSource,
        /// Click peak amplitude (fraction of full scale).
        #[arg(long, default_value_t = 0.1)]
        amp: f64,
        #[arg(long, default_value_t = 3)]
        runs: usize,
        /// Record from this node (name or serial) instead of the default source.
        #[arg(long)]
        target: Option<String>,
    },
    /// Stream speech from the TTS service and play it as soon as the first chunk arrives.
    Tts {
        #[arg(long, default_value = "Hallo, ich bin Agent Archy.")]
        text: String,
        #[arg(long, default_value = "vivian")]
        voice: String,
        #[arg(long, default_value_t = 0.3)]
        gain: f32,
        /// Connect the playback stream before the request instead of on the first chunk.
        #[arg(long)]
        prewarm: bool,
        /// Also write what was received to this WAV file.
        #[arg(long)]
        save: Option<PathBuf>,
    },
    /// Send a WAV file to the STT service.
    Stt { file: PathBuf },
    /// Same start-up measurements through cpal (ALSA → pipewire-alsa) for comparison.
    Cpal {
        #[arg(long, default_value_t = 3)]
        runs: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum LoopSource {
    /// The default source (microphone): acoustic round trip, speakers → room → mic.
    Mic,
    /// The monitor of the default sink: round trip through the PipeWire graph only.
    Monitor,
    Both,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let opts = StreamOpts {
        latency: cli.latency.clone(),
    };
    if let Some(l) = &opts.latency {
        println!("node.latency = {l}");
    }
    match cli.cmd {
        Cmd::Record {
            seconds,
            out,
            rate,
            target,
            stt,
        } => record(&opts, seconds, &out, rate, target, stt),
        Cmd::Play {
            file,
            raw_rate,
            gain,
        } => play(&opts, &file, raw_rate, gain),
        Cmd::Latency { runs } => latency(&opts, runs),
        Cmd::Loopback {
            source,
            amp,
            runs,
            target,
        } => {
            if matches!(source, LoopSource::Monitor | LoopSource::Both) {
                loopback(&opts, true, None, amp, runs)?;
            }
            if matches!(source, LoopSource::Mic | LoopSource::Both) {
                loopback(&opts, false, target, amp, runs)?;
            }
            Ok(())
        }
        Cmd::Tts {
            text,
            voice,
            gain,
            prewarm,
            save,
        } => tts(&opts, &text, &voice, gain, prewarm, save),
        Cmd::Stt { file } => stt(&file),
        Cmd::Cpal { runs } => cpal(runs),
    }
}

fn opt_ms(d: Option<Duration>) -> String {
    d.map(|d| format!("{:.1} ms", ms(d)))
        .unwrap_or_else(|| "-".into())
}

fn stats(label: &str, values: &mut [f64]) {
    if values.is_empty() {
        println!("{label:<44} no data");
        return;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = values[values.len() / 2];
    println!(
        "{label:<44} min {:>7.1}  median {:>7.1}  max {:>7.1} ms  (n={})",
        values[0],
        median,
        values[values.len() - 1],
        values.len()
    );
}

fn record(
    opts: &StreamOpts,
    seconds: f64,
    out: &Path,
    rate: u32,
    target: Option<String>,
    stt_too: bool,
) -> Result<()> {
    let frames = (rate as f64 * seconds) as usize;
    println!("recording {seconds} s at {rate} Hz mono s16 …");
    let report = pw::run_session(
        opts,
        Some(CaptureSpec {
            rate,
            target,
            capture_sink: false,
            frames,
        }),
        None,
        Duration::ZERO,
        Duration::from_secs_f64(seconds + 10.0),
    )?;
    let c = report.capture();
    signal::write_wav(out, rate, &c.samples[..c.samples.len().min(frames)])?;
    let (peak, rms) = signal::levels(&c.samples);
    println!(
        "wrote {} ({} frames)",
        out.display(),
        c.samples.len().min(frames)
    );
    println!("start → first buffer:          {}", opt_ms(c.first_buffer));
    println!("start → first non-zero buffer: {}", opt_ms(c.first_nonzero));
    println!(
        "first buffer: {} frames; quantum seen by stream: {} frames",
        c.first_buffer_frames, c.quantum_size
    );
    println!(
        "capture delay (pw_time): {:.1} ms",
        ticks_to_ms(c.delay_ticks, c.delay_rate)
    );
    println!("level: peak {peak:.1} dBFS, rms {rms:.1} dBFS");
    for s in &c.states {
        println!("  state {:>7.1} ms  {}", ms(s.at), s.state);
    }
    if stt_too {
        stt(out)?;
    }
    Ok(())
}

fn stt(file: &Path) -> Result<()> {
    let (text, took) = http::transcribe(file)?;
    println!("stt: {:.0} ms → {:?}", ms(took), text);
    Ok(())
}

fn play(opts: &StreamOpts, file: &Path, raw_rate: Option<u32>, gain: f32) -> Result<()> {
    let (rate, mut samples) = match raw_rate {
        Some(r) => (r, signal::read_raw(file)?),
        None => signal::read_wav(file)?,
    };
    signal::apply_gain(&mut samples, gain);
    let seconds = samples.len() as f64 / rate as f64;
    println!(
        "playing {} ({seconds:.2} s at {rate} Hz, gain {gain}) …",
        file.display()
    );
    let report = pw::run_session(
        opts,
        None,
        Some(PlaybackSpec {
            rate,
            source: PlaySource::Samples(samples),
            marker: None,
        }),
        Duration::from_millis(150),
        Duration::from_secs_f64(seconds + 10.0),
    )?;
    print_playback(report.playback());
    println!("session total: {:.0} ms", ms(report.total));
    Ok(())
}

fn print_playback(p: &pw::PlaybackReport) {
    println!(
        "start → first request from graph: {}",
        opt_ms(p.first_request)
    );
    println!(
        "start → first audio handed over:  {}",
        opt_ms(p.first_audio)
    );
    println!(
        "first request: {} frames; quantum: {} frames; delay to device (pw_time): {:.1} ms",
        p.first_requested,
        p.quantum_size,
        ticks_to_ms(p.delay_ticks, p.delay_rate)
    );
    println!(
        "frames played: {}, underruns: {}",
        p.frames_played, p.underruns
    );
    for s in &p.states {
        println!("  state {:>7.1} ms  {}", ms(s.at), s.state);
    }
}

fn latency(opts: &StreamOpts, runs: usize) -> Result<()> {
    let (mut cap_first, mut cap_nonzero, mut cap_delay, mut play_first, mut play_delay) =
        (vec![], vec![], vec![], vec![], vec![]);
    let mut quanta = vec![];
    for i in 0..runs {
        let r = pw::run_session(
            opts,
            Some(CaptureSpec {
                rate: 16_000,
                target: None,
                capture_sink: false,
                frames: 8_000,
            }),
            None,
            Duration::ZERO,
            Duration::from_secs(10),
        )?;
        let c = r.capture();
        cap_first.extend(c.first_buffer.map(ms));
        cap_nonzero.extend(c.first_nonzero.map(ms));
        cap_delay.push(ticks_to_ms(c.delay_ticks, c.delay_rate));
        // playback of 200 ms silence: nothing audible
        let r = pw::run_session(
            opts,
            None,
            Some(PlaybackSpec {
                rate: 48_000,
                source: PlaySource::Samples(vec![0; 9_600]),
                marker: None,
            }),
            Duration::from_millis(50),
            Duration::from_secs(10),
        )?;
        let p = r.playback();
        play_first.extend(p.first_audio.map(ms));
        play_delay.push(ticks_to_ms(p.delay_ticks, p.delay_rate));
        quanta.push((
            c.quantum_size,
            c.first_buffer_frames,
            p.quantum_size,
            p.first_requested,
        ));
        println!(
            "run {}: capture first buffer {} (non-zero {}), playback first request {}",
            i + 1,
            opt_ms(c.first_buffer),
            opt_ms(c.first_nonzero),
            opt_ms(p.first_audio)
        );
    }
    println!();
    stats("capture: start → first buffer", &mut cap_first);
    stats("capture: start → first non-zero buffer", &mut cap_nonzero);
    stats("capture: device delay (pw_time)", &mut cap_delay);
    stats("playback: start → first buffer consumed", &mut play_first);
    stats("playback: delay to device (pw_time)", &mut play_delay);
    println!(
        "quantum (capture size@16k, first frames, playback size@48k, requested): {:?}",
        quanta[0]
    );
    Ok(())
}

fn loopback(
    opts: &StreamOpts,
    monitor: bool,
    target: Option<String>,
    amp: f64,
    runs: usize,
) -> Result<()> {
    let rate = 48_000;
    let lead = rate as usize * 3 / 10; // 300 ms silence before the click
    let click = signal::click(rate, 5.0, amp);
    let mut play = vec![0i16; lead];
    play.extend_from_slice(&click);
    play.extend(std::iter::repeat_n(0, rate as usize * 7 / 10));
    let label = match (&target, monitor) {
        (_, true) => "monitor of default sink".to_string(),
        (Some(t), false) => format!("source {t}"),
        (None, false) => "default source (microphone)".to_string(),
    };
    println!(
        "loopback via {label}: click 5 ms, 1 kHz, peak {amp} of full scale ({:.0} dBFS)",
        20.0 * amp.log10()
    );
    let mut rtts = vec![];
    for i in 0..runs {
        let r = pw::run_session(
            opts,
            Some(CaptureSpec {
                rate,
                target: target.clone(),
                capture_sink: monitor,
                frames: rate as usize * 3 / 2,
            }),
            Some(PlaybackSpec {
                rate,
                source: PlaySource::Samples(play.clone()),
                marker: Some(lead),
            }),
            Duration::from_millis(100),
            Duration::from_secs(10),
        )?;
        let (c, p) = (r.capture(), r.playback());
        let Some(marker_at) = p.marker_at else {
            println!("run {}: click was never handed to the graph", i + 1);
            continue;
        };
        // Only search from the moment the click was handed over (minus 5 ms of slack), so
        // start-up transients of the microphone cannot be mistaken for it.
        let from = c
            .buffers
            .iter()
            .find(|(at, _, _)| *at + Duration::from_millis(5) >= marker_at)
            .map(|(_, first, _)| *first)
            .unwrap_or(0);
        let Some(det) = signal::find_template(&c.samples, &click, from) else {
            println!("run {}: recording too short", i + 1);
            continue;
        };
        // arrival time of the detected sample: the buffer containing it arrived at `at`;
        // the sample is `end - index` frames older than the buffer end.
        let captured_at = c
            .buffers
            .iter()
            .find(|(_, first, n)| det.index >= *first && det.index < first + n)
            .map(|(at, first, n)| {
                at.saturating_sub(Duration::from_secs_f64(
                    (first + n - det.index) as f64 / rate as f64,
                ))
            });
        let rtt = captured_at.map(|t| ms(t) - ms(marker_at));
        println!(
            "run {}: found={} ncc={:.2} snr={:.1} dB index={} rtt={} (pw delays: play {:.1} ms + capture {:.1} ms)",
            i + 1,
            det.found,
            det.ncc,
            det.snr_db,
            det.index,
            rtt.map(|v| format!("{v:.1} ms")).unwrap_or("-".into()),
            ticks_to_ms(p.delay_ticks, p.delay_rate),
            ticks_to_ms(c.delay_ticks, c.delay_rate),
        );
        if det.found {
            rtts.extend(rtt);
        }
    }
    if rtts.is_empty() {
        println!("click NOT found in the recording via {label}");
    } else {
        stats(&format!("round trip via {label}"), &mut rtts);
    }
    println!();
    Ok(())
}

fn tts(
    opts: &StreamOpts,
    text: &str,
    voice: &str,
    gain: f32,
    prewarm: bool,
    save: Option<PathBuf>,
) -> Result<()> {
    println!("tts: {text:?} voice={voice} gain={gain} prewarm={prewarm}");
    let (rx, timings, handle, sent) = http::tts_stream(text, voice, gain);
    // With prewarm, the stream is connected right away and plays silence until data arrives.
    // Without, we wait for the first chunk and only then create the stream.
    let (first, rx) = if prewarm {
        (vec![], rx)
    } else {
        match rx.recv() {
            Ok(chunk) => (chunk, rx),
            Err(_) => {
                handle.join().expect("tts thread")?;
                bail!("TTS stream ended without data");
            }
        }
    };
    let play_start = sent.elapsed();
    // Keep a copy of everything received for --save.
    let (tap_tx, tap_rx) = std::sync::mpsc::channel::<Vec<i16>>();
    let mut received = first.clone();
    let (fwd_tx, fwd_rx) = std::sync::mpsc::channel::<Vec<i16>>();
    let forward = std::thread::spawn(move || {
        for chunk in rx {
            let _ = tap_tx.send(chunk.clone());
            if fwd_tx.send(chunk).is_err() {
                break;
            }
        }
    });
    let report = pw::run_session(
        opts,
        None,
        Some(PlaybackSpec {
            rate: http::TTS_PCM_RATE,
            source: PlaySource::Channel { first, rx: fwd_rx },
            marker: None,
        }),
        Duration::from_millis(150),
        Duration::from_secs(120),
    )?;
    forward.join().ok();
    handle.join().expect("tts thread")?;
    received.extend(tap_rx.try_iter().flatten());
    let t = timings.lock().unwrap().clone();
    let p = report.playback();
    let audio_s = p.frames_played as f64 / http::TTS_PCM_RATE as f64;
    let first_sound = p.first_audio.map(|d| ms(d) + ms(play_start));
    let device = ticks_to_ms(p.delay_ticks, p.delay_rate);
    println!("request → response headers:      {}", opt_ms(t.headers));
    println!("request → first PCM chunk:       {}", opt_ms(t.first_chunk));
    println!("request → playback stream start: {:.1} ms", ms(play_start));
    println!(
        "request → first audio to graph:  {}",
        first_sound
            .map(|v| format!("{v:.1} ms"))
            .unwrap_or("-".into())
    );
    println!(
        "request → first sound at device (+pw delay {device:.1} ms): {}",
        first_sound
            .map(|v| format!("{:.1} ms", v + device))
            .unwrap_or("-".into())
    );
    println!(
        "request → last chunk: {} ; audio length {audio_s:.2} s ; {} chunks, {} bytes; underruns {}",
        opt_ms(t.last_chunk),
        t.chunks,
        t.bytes,
        p.underruns
    );
    print_playback(p);
    if let Some(path) = save {
        signal::write_wav(&path, http::TTS_PCM_RATE, &received)?;
        println!("saved {}", path.display());
    }
    Ok(())
}

fn cpal(runs: usize) -> Result<()> {
    let (mut rec_first, mut rec_nonzero, mut play_first) = (vec![], vec![], vec![]);
    for i in 0..runs {
        let (r, _) = cpal_io::record(16_000, 0.5)?;
        let p = cpal_io::play(48_000, vec![0; 9_600])?;
        println!(
            "run {}: record [{}] first callback {} ({} frames, non-zero {}, reported delay {}), play [{}] first callback {} ({} frames, reported delay {})",
            i + 1,
            r.device,
            opt_ms(r.first_callback),
            r.first_frames,
            opt_ms(r.first_nonzero),
            opt_ms(r.reported_delay),
            p.device,
            opt_ms(p.first_callback),
            p.first_frames,
            opt_ms(p.reported_delay),
        );
        rec_first.extend(r.first_callback.map(ms));
        rec_nonzero.extend(r.first_nonzero.map(ms));
        play_first.extend(p.first_callback.map(ms));
    }
    println!();
    stats("cpal capture: start → first callback", &mut rec_first);
    stats("cpal capture: start → first non-zero", &mut rec_nonzero);
    stats("cpal playback: start → first callback", &mut play_first);
    Ok(())
}
