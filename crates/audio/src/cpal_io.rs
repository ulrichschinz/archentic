//! The same start-up measurements with `cpal` (ALSA host → pipewire-alsa plugin), for comparison.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

#[derive(Debug, Default, Clone)]
pub struct CpalReport {
    pub device: String,
    /// build + play → first data callback
    pub first_callback: Option<Duration>,
    /// build + play → first callback with a non-zero sample (capture only)
    pub first_nonzero: Option<Duration>,
    pub first_frames: usize,
    pub frames: usize,
    /// `StreamInstant` difference capture→callback (or callback→playback) from cpal's timestamps.
    pub reported_delay: Option<Duration>,
}

fn config(rate: u32) -> cpal::StreamConfig {
    cpal::StreamConfig {
        channels: 1,
        sample_rate: rate,
        buffer_size: cpal::BufferSize::Default,
    }
}

/// Records `seconds` from the default input device at `rate` Hz mono i16.
pub fn record(rate: u32, seconds: f64) -> Result<(CpalReport, Vec<i16>)> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| anyhow!("no default input device"))?;
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_default();
    let shared = Arc::new(Mutex::new((
        CpalReport {
            device: name,
            ..Default::default()
        },
        Vec::<i16>::new(),
    )));
    let s = shared.clone();
    let start = Instant::now();
    let stream = device
        .build_input_stream(
            &config(rate),
            move |data: &[i16], info: &cpal::InputCallbackInfo| {
                let now = start.elapsed();
                let mut g = s.lock().unwrap();
                let (r, buf) = &mut *g;
                if r.first_callback.is_none() {
                    r.first_callback = Some(now);
                    r.first_frames = data.len();
                    let ts = info.timestamp();
                    r.reported_delay = ts.callback.duration_since(&ts.capture);
                }
                if r.first_nonzero.is_none() && data.iter().any(|&v| v != 0) {
                    r.first_nonzero = Some(now);
                }
                r.frames += data.len();
                buf.extend_from_slice(data);
            },
            |e| eprintln!("cpal input error: {e}"),
            None,
        )
        .context("building cpal input stream")?;
    stream.play()?;
    let wanted = (rate as f64 * seconds) as usize;
    let deadline = Instant::now() + Duration::from_secs_f64(seconds + 5.0);
    while shared.lock().unwrap().0.frames < wanted && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(stream);
    let g = shared.lock().unwrap();
    Ok((g.0.clone(), g.1.clone()))
}

/// Plays `samples` (mono i16 at `rate`) on the default output device.
pub fn play(rate: u32, samples: Vec<i16>) -> Result<CpalReport> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("no default output device"))?;
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_default();
    let total = samples.len();
    let shared = Arc::new(Mutex::new((
        CpalReport {
            device: name,
            ..Default::default()
        },
        0usize,
    )));
    let s = shared.clone();
    let start = Instant::now();
    let stream = device
        .build_output_stream(
            &config(rate),
            move |out: &mut [i16], info: &cpal::OutputCallbackInfo| {
                let now = start.elapsed();
                let mut g = s.lock().unwrap();
                let (r, pos) = &mut *g;
                if r.first_callback.is_none() {
                    r.first_callback = Some(now);
                    r.first_frames = out.len();
                    let ts = info.timestamp();
                    r.reported_delay = ts.playback.duration_since(&ts.callback);
                }
                for o in out.iter_mut() {
                    *o = samples.get(*pos).copied().unwrap_or(0);
                    *pos += 1;
                }
                r.frames = (*pos).min(total);
            },
            |e| eprintln!("cpal output error: {e}"),
            None,
        )
        .context("building cpal output stream")?;
    stream.play()?;
    let deadline = Instant::now() + Duration::from_secs_f64(total as f64 / rate as f64 + 5.0);
    while shared.lock().unwrap().1 < total + rate as usize / 5 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(stream);
    let r = shared.lock().unwrap().0.clone();
    Ok(r)
}
