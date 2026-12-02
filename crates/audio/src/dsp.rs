//! Signal helpers of the service: resampling, silence detection, WAV in memory, and the filter
//! for texts STT invents on noise.

use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, Result};

/// Sample rate of recordings sent to STT.
pub const STT_RATE: u32 = 16_000;

/// Converts mono s16 from `from` Hz to `to` Hz with a windowed-sinc filter (Blackman window,
/// cut-off just below the lower Nyquist frequency, so downsampling does not alias).
pub fn resample(input: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to || input.is_empty() || from == 0 || to == 0 {
        return input.to_vec();
    }
    let ratio = to as f64 / from as f64;
    let out_len = ((input.len() as f64) * ratio).round() as usize;
    // cut-off relative to the input rate
    let cutoff = 0.5 * ratio.min(1.0) * 0.94;
    // filter half-width in input samples: 16 zero crossings of the (possibly widened) sinc
    let half = (16.0 / (2.0 * cutoff)).ceil() as i64 / 2;
    let x: Vec<f64> = input.iter().map(|&v| v as f64).collect();
    let n = x.len() as i64;
    let mut out = Vec::with_capacity(out_len);
    for j in 0..out_len {
        let center = j as f64 / ratio;
        let c = center.floor() as i64;
        let mut acc = 0.0;
        let mut wsum = 0.0;
        for i in (c - half + 1)..=(c + half) {
            let t = i as f64 - center;
            let w = sinc_tap(t, cutoff, half as f64);
            if (0..n).contains(&i) {
                acc += x[i as usize] * w;
            }
            wsum += w;
        }
        let v = if wsum.abs() > 1e-9 { acc / wsum } else { 0.0 };
        out.push(v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16);
    }
    out
}

fn sinc_tap(t: f64, cutoff: f64, half: f64) -> f64 {
    let x = 2.0 * cutoff * t;
    let sinc = if x.abs() < 1e-12 {
        1.0
    } else {
        (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
    };
    // Blackman window over [-half, half]
    let p = (t + half) / (2.0 * half);
    if !(0.0..=1.0).contains(&p) {
        return 0.0;
    }
    let tau = 2.0 * std::f64::consts::PI * p;
    let w = 0.42 - 0.5 * tau.cos() + 0.08 * (2.0 * tau).cos();
    sinc * w
}

/// RMS levels of `window`-sample windows in dBFS: (loudest, 10th percentile = noise floor).
/// Both are −inf for empty input; digital silence gives a floor of about −180 dBFS.
pub fn window_levels_dbfs(samples: &[i16], window: usize) -> (f64, f64) {
    if samples.is_empty() || window == 0 {
        return (f64::NEG_INFINITY, f64::NEG_INFINITY);
    }
    let mut rms: Vec<f64> = samples
        .chunks(window)
        .map(|w| (w.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / w.len() as f64).sqrt())
        .collect();
    rms.sort_by(f64::total_cmp);
    let db = |v: f64| 20.0 * (v.max(1e-5) / 32768.0).log10();
    (db(rms[rms.len() - 1]), db(rms[rms.len() / 10]))
}

/// Above this level a recording is never treated as silence (clearly someone speaking).
pub const CLEARLY_LOUD_DBFS: f64 = -30.0;

/// True if the recording holds nothing worth sending to STT: no 20 ms window reaches
/// `threshold_dbfs`, or (below [`CLEARLY_LOUD_DBFS`]) the loudest window is less than
/// `min_snr_db` above the noise floor (room noise, a fan). Whisper invents text ("Vielen
/// Dank.") for such recordings.
pub fn is_silence(samples: &[i16], rate: u32, threshold_dbfs: f64, min_snr_db: f64) -> bool {
    let (loudest, floor) = window_levels_dbfs(samples, (rate as usize / 50).max(1));
    loudest < threshold_dbfs || (loudest < CLEARLY_LOUD_DBFS && loudest - floor < min_snr_db)
}

/// 16-bit mono WAV file in memory.
pub fn wav_bytes(samples: &[i16], rate: u32) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::with_capacity(44 + samples.len() * 2));
    {
        let mut w = hound::WavWriter::new(&mut cursor, spec).expect("WAV header to memory");
        for &s in samples {
            w.write_sample(s).expect("WAV sample to memory");
        }
        w.finalize().expect("WAV finalize in memory");
    }
    cursor.into_inner()
}

/// Reads a WAV file (any rate, channels, 8–32 bit int or float) as 16 kHz mono s16.
/// Refuses anything but a regular file (a FIFO would block forever) and WAVs longer than `max_s`
/// seconds (judged by the header, before anything is decoded).
pub fn read_wav_16k(path: &Path, max_s: u32) -> Result<Vec<i16>> {
    let meta =
        std::fs::metadata(path).with_context(|| format!("reading WAV {}", path.display()))?;
    anyhow::ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let header =
        hound::WavReader::open(path).with_context(|| format!("reading WAV {}", path.display()))?;
    let rate = header.spec().sample_rate.max(1) as u64;
    let secs = header.duration() as u64 / rate;
    anyhow::ensure!(
        secs <= max_s as u64,
        "{} is {secs} s long, more than {max_s} s",
        path.display()
    );
    drop(header);
    let (rate, mono) =
        crate::signal::read_wav(path).with_context(|| format!("reading WAV {}", path.display()))?;
    Ok(resample(&mono, rate, STT_RATE))
}

/// Cleans the STT result. `None` if nothing real was said: empty text, only punctuation, or a
/// noise caption or subtitle credit Whisper likes to invent (`* Musik *`, `[Applaus]`,
/// `Untertitel im Auftrag des ZDF`).
pub fn clean_transcript(text: &str) -> Option<String> {
    let t = text.trim();
    let letters = t.chars().filter(|c| c.is_alphanumeric()).count();
    if letters == 0 {
        return None;
    }
    let wrapped = |open: char, close: char| t.starts_with(open) && t.ends_with(close);
    if wrapped('*', '*') || wrapped('[', ']') || wrapped('(', ')') || wrapped('♪', '♪') {
        return None;
    }
    // credits Whisper learned from subtitled TV and adds to silence; nobody asks this
    let lower = t.to_lowercase();
    if lower.starts_with("untertitel")
        || lower.contains("copyright")
        || lower.contains("im auftrag des zdf")
    {
        return None;
    }
    Some(t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, secs: f64, amp: f64) -> Vec<i16> {
        let n = (rate as f64 * secs) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / rate as f64;
                ((2.0 * std::f64::consts::PI * hz * t).sin() * amp * 32767.0) as i16
            })
            .collect()
    }

    fn rms(x: &[i16]) -> f64 {
        (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn resample_keeps_length_and_tone() {
        let input = sine(24_000, 440.0, 1.0, 0.5);
        let out = resample(&input, 24_000, 16_000);
        assert_eq!(out.len(), 16_000);
        // same level in the middle (edges see zero padding)
        let ratio = rms(&out[2000..14000]) / rms(&input[3000..21000]);
        assert!((ratio - 1.0).abs() < 0.02, "level ratio {ratio}");
        let up = resample(&input, 24_000, 48_000);
        assert_eq!(up.len(), 48_000);
    }

    #[test]
    fn resample_removes_tone_above_new_nyquist() {
        // 10 kHz cannot exist at 16 kHz; it must not alias down to 6 kHz.
        let input = sine(48_000, 10_000.0, 0.5, 0.5);
        let out = resample(&input, 48_000, 16_000);
        assert!(rms(&out[500..7500]) < 0.02 * rms(&input), "{}", rms(&out));
    }

    /// deterministic noise with RMS of about `rms` (full scale 32768)
    fn noise(n: usize, rms: f64) -> Vec<i16> {
        let mut seed: u32 = 7;
        (0..n)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let u = (seed >> 8) as f64 / (1u32 << 24) as f64 * 2.0 - 1.0;
                (u * rms * 3f64.sqrt()) as i16
            })
            .collect()
    }

    #[test]
    fn silence_detection() {
        // digital near-silence
        let quiet: Vec<i16> = (0..16_000).map(|i| ((i % 7) as i16 - 3) * 3).collect();
        assert!(is_silence(&quiet, 16_000, -45.0, 12.0));
        assert!(is_silence(&[], 16_000, -45.0, 12.0));
        // room noise at about -51 dBFS with a slightly louder bump (-45 dBFS): still silence
        let mut room = noise(32_000, 92.0);
        for (i, v) in noise(320, 184.0).into_iter().enumerate() {
            room[10_000 + i] = v;
        }
        assert!(is_silence(&room, 16_000, -45.0, 12.0));
        // a word at about -23 dBFS in that room: speech
        let mut speech = room.clone();
        speech[8000..12_000].copy_from_slice(&sine(16_000, 300.0, 0.25, 0.1));
        assert!(!is_silence(&speech, 16_000, -45.0, 12.0));
        // clean file (TTS) with digital silence around the words: speech
        let mut clean = vec![0i16; 16_000];
        clean[4000..8000].copy_from_slice(&sine(16_000, 300.0, 0.25, 0.1));
        assert!(!is_silence(&clean, 16_000, -45.0, 12.0));
        // loud all the time (no pause, no floor): clearly loud, not silence
        let tone = sine(16_000, 300.0, 1.0, 0.1);
        let (loudest, floor) = window_levels_dbfs(&tone, 320);
        assert!((loudest - floor).abs() < 1.0 && loudest > -25.0);
        assert!(!is_silence(&tone, 16_000, -45.0, 12.0));
    }

    #[test]
    fn wav_bytes_round_trip() {
        let data: Vec<i16> = (0..1600).map(|i| (i * 11) as i16).collect();
        let bytes = wav_bytes(&data, 16_000);
        assert_eq!(&bytes[..4], b"RIFF");
        let r = hound::WavReader::new(Cursor::new(bytes)).unwrap();
        assert_eq!(r.spec().sample_rate, 16_000);
        let back: Vec<i16> = r.into_samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(back, data);
    }

    #[test]
    fn read_wav_refuses_long_files_and_non_files() {
        let dir = std::env::temp_dir().join(format!("archentic-dsp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("three-seconds.wav");
        std::fs::write(&path, wav_bytes(&vec![100; 16_000 * 3], 16_000)).unwrap();
        assert_eq!(read_wav_16k(&path, 3).unwrap().len(), 16_000 * 3);
        let err = read_wav_16k(&path, 2).unwrap_err().to_string();
        assert!(err.contains("more than 2 s"), "{err}");
        let err = read_wav_16k(&dir, 60).unwrap_err().to_string();
        assert!(err.contains("not a regular file"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn transcript_filter() {
        assert_eq!(
            clean_transcript("  Wie spät ist es?  ").as_deref(),
            Some("Wie spät ist es?")
        );
        assert_eq!(clean_transcript(""), None);
        assert_eq!(clean_transcript(" . "), None);
        assert_eq!(clean_transcript("* Musik *"), None);
        assert_eq!(clean_transcript("[Applaus]"), None);
        assert_eq!(clean_transcript("(Stille)"), None);
        assert_eq!(clean_transcript("Ja."), Some("Ja.".into()));
        assert_eq!(
            clean_transcript("Untertitel im Auftrag des ZDF, 2017"),
            None
        );
        assert_eq!(
            clean_transcript("Vielen Dank."),
            Some("Vielen Dank.".into())
        );
    }
}
