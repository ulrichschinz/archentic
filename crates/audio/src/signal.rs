//! Small signal helpers: test click, click detection, gain, WAV I/O.

use std::path::Path;

use anyhow::{Context, Result};

/// A short, quiet tone burst: `ms` milliseconds of 1 kHz under a Hann window,
/// peak amplitude `amp` (0..1 of full scale).
pub fn click(rate: u32, ms: f64, amp: f64) -> Vec<i16> {
    let n = ((rate as f64) * ms / 1000.0).round().max(2.0) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let window = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos();
            let v = (2.0 * std::f64::consts::PI * 1000.0 * t).sin() * window * amp;
            (v * i16::MAX as f64) as i16
        })
        .collect()
}

/// Result of searching a recording for a template.
#[derive(Debug, Clone)]
pub struct Detection {
    /// Sample index where the template matches best.
    pub index: usize,
    /// Normalized cross-correlation at that index (1.0 = identical shape).
    pub ncc: f64,
    /// RMS in the matched window relative to the RMS of the whole search area, in dB.
    pub snr_db: f64,
    /// Whether this counts as "found".
    pub found: bool,
}

/// Finds `template` in `signal[from..]` by normalized cross-correlation.
pub fn find_template(signal: &[i16], template: &[i16], from: usize) -> Option<Detection> {
    let n = template.len();
    if n == 0 || signal.len() < from + n {
        return None;
    }
    let t: Vec<f64> = template.iter().map(|&v| v as f64).collect();
    let t_norm = t.iter().map(|v| v * v).sum::<f64>().sqrt();
    let x: Vec<f64> = signal.iter().map(|&v| v as f64).collect();
    // running window energy
    let mut energy: f64 = x[from..from + n].iter().map(|v| v * v).sum();
    let mut best = (from, f64::MIN, 0.0);
    for i in from..=x.len() - n {
        if i > from {
            energy += x[i + n - 1] * x[i + n - 1] - x[i - 1] * x[i - 1];
        }
        let dot: f64 = x[i..i + n].iter().zip(&t).map(|(a, b)| a * b).sum();
        let denom = energy.max(1e-9).sqrt() * t_norm;
        let ncc = dot / denom;
        if ncc > best.1 {
            best = (i, ncc, energy);
        }
    }
    let area = &x[from..];
    let area_rms = (area.iter().map(|v| v * v).sum::<f64>() / area.len() as f64)
        .sqrt()
        .max(1e-9);
    let win_rms = (best.2 / n as f64).sqrt().max(1e-9);
    let snr_db = 20.0 * (win_rms / area_rms).log10();
    let found = best.1 > 0.6 && snr_db > 6.0;
    Some(Detection {
        index: best.0,
        ncc: best.1,
        snr_db,
        found,
    })
}

/// Peak and RMS level in dBFS.
pub fn levels(samples: &[i16]) -> (f64, f64) {
    if samples.is_empty() {
        return (f64::NEG_INFINITY, f64::NEG_INFINITY);
    }
    let peak = samples
        .iter()
        .map(|&v| (v as f64).abs())
        .fold(0.0, f64::max);
    let rms =
        (samples.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt();
    let db = |v: f64| 20.0 * (v.max(1.0) / 32768.0).log10();
    (db(peak), db(rms))
}

pub fn apply_gain(samples: &mut [i16], gain: f32) {
    for s in samples {
        *s = (*s as f32 * gain).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    }
}

pub fn write_wav(path: &Path, rate: u32, samples: &[i16]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec)
        .with_context(|| format!("creating {}", path.display()))?;
    for &s in samples {
        w.write_sample(s)?;
    }
    w.finalize()?;
    Ok(())
}

/// Reads a WAV file as mono s16 (channels are averaged). Returns (rate, samples).
pub fn read_wav(path: &Path) -> Result<(u32, Vec<i16>)> {
    let mut r =
        hound::WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect::<Result<_, _>>()?
        }
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
    };
    let mono = raw
        .chunks(ch)
        .map(|c| ((c.iter().sum::<f32>() / ch as f32) * 32767.0).clamp(-32768.0, 32767.0) as i16)
        .collect();
    Ok((spec.sample_rate, mono))
}

/// Reads raw s16le PCM.
pub fn read_raw(path: &Path) -> Result<Vec<i16>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_click_in_noise() {
        let rate = 48_000;
        let c = click(rate, 5.0, 0.1);
        // deterministic pseudo-noise at about -50 dBFS
        let mut seed: u32 = 1;
        let mut signal: Vec<i16> = (0..rate as usize)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 16) as i16 % 100
            })
            .collect();
        let at = 20_000;
        for (i, &v) in c.iter().enumerate() {
            signal[at + i] = signal[at + i].saturating_add(v);
        }
        let d = find_template(&signal, &c, 0).unwrap();
        assert!(d.found, "{d:?}");
        assert!((d.index as i64 - at as i64).abs() <= 1, "{d:?}");
    }

    #[test]
    fn silence_has_no_click() {
        let c = click(48_000, 5.0, 0.1);
        let silence = vec![0i16; 48_000];
        assert!(!find_template(&silence, &c, 0).unwrap().found);
    }

    #[test]
    fn wav_round_trip() {
        let dir = std::env::temp_dir().join(format!("archentic-audio-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        let data: Vec<i16> = (0..1600).map(|i| (i * 7) as i16).collect();
        write_wav(&path, 16_000, &data).unwrap();
        let (rate, back) = read_wav(&path).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(back.len(), data.len());
        assert!(back.iter().zip(&data).all(|(a, b)| (a - b).abs() <= 1));
        std::fs::remove_dir_all(&dir).ok();
    }
}
