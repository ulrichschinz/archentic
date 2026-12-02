//! Taking one picture: from the camera with ffmpeg (V4L2, short warm-up) or, for checks, from
//! `test_image`. The camera runs only while ffmpeg runs; nothing is recorded but the one JPEG.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::{process::Command, sync::Mutex};
use tracing::warn;

use crate::config::{Config, Settings};

/// ffmpeg gets this long per picture (warm-up included).
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(20);

/// Prefix and suffix of the pictures in the cache directory.
const PREFIX: &str = "look-";
const SUFFIX: &str = ".jpg";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Camera(String),
    TestImage(String),
}

#[derive(Debug, Clone)]
pub struct Picture {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
    /// Mean brightness 0–255, if it could be measured.
    pub brightness: Option<u8>,
    pub source: Source,
}

impl Picture {
    /// A short note on the picture for the thinker (English; it is not read out).
    pub fn note(&self, hint: Option<&str>) -> String {
        let from = match &self.source {
            Source::Camera(d) => format!("camera {d}"),
            Source::TestImage(p) => format!("test image {p} (set in vision.toml, not the camera)"),
        };
        let mut s = format!(
            "Picture taken from {from}: {} ({}×{} px, JPEG). The image is attached to this \
             result. To show it to the person, put this path on the stage as an `image` card.",
            self.path.display(),
            self.width,
            self.height
        );
        if let Some(b) = self.brightness {
            if b < 25 {
                s.push_str(&format!(
                    " The picture is almost black (mean brightness {b}/255): the camera may be \
                     covered or the room dark."
                ));
            } else if b > 245 {
                s.push_str(&format!(
                    " The picture is almost white (mean brightness {b}/255): maybe overexposed."
                ));
            }
        }
        if let Some(h) = hint.filter(|h| !h.trim().is_empty()) {
            s.push_str(&format!(" Looking for: {}.", h.trim()));
        }
        s
    }
}

pub struct Camera {
    config: Config,
    /// One picture at a time: two ffmpeg processes would fight for the device.
    busy: Mutex<()>,
}

impl Camera {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            busy: Mutex::new(()),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Takes one picture and keeps only the latest `keep` in the cache directory.
    pub async fn look(&self) -> Result<Picture, String> {
        let _guard = self.busy.lock().await;
        let c = &self.config;
        let settings = Settings::load(&c.settings_file, &c.home)?;
        std::fs::create_dir_all(&c.cache_dir)
            .map_err(|e| format!("cannot create {}: {e}", c.cache_dir.display()))?;
        let out = next_path(&c.cache_dir);

        let (source, args) = match &settings.test_image {
            Some(img) => {
                if !Path::new(img).is_file() {
                    return Err(format!(
                        "The test image {img} (test_image in {}) does not exist.",
                        c.settings_file.display()
                    ));
                }
                (
                    Source::TestImage(img.clone()),
                    test_args(img, &settings, &out),
                )
            }
            None => {
                if !Path::new(&settings.device).exists() {
                    return Err(format!(
                        "No camera: {} does not exist. Is the webcam plugged in? (device in {})",
                        settings.device,
                        c.settings_file.display()
                    ));
                }
                (
                    Source::Camera(settings.device.clone()),
                    camera_args(&settings, &out),
                )
            }
        };

        let mut result = run(&c.ffmpeg, &args).await;
        if let (Err(e), Source::Camera(_)) = (&result, &source)
            && (settings.input_format.is_some() || settings.video_size.is_some())
            && !e.to_lowercase().contains("busy")
        {
            // The camera may not offer this format or size: once more with its defaults.
            warn!(error = %e, "capture with input_format/video_size failed, trying the camera defaults");
            let plain = Settings {
                input_format: None,
                video_size: None,
                ..settings.clone()
            };
            result = run(&c.ffmpeg, &camera_args(&plain, &out)).await;
        }
        if let Err(e) = result {
            let _ = std::fs::remove_file(&out);
            return Err(explain(&e, &source));
        }
        let jpeg = std::fs::read(&out)
            .map_err(|e| format!("ffmpeg wrote no picture to {}: {e}", out.display()))?;
        let size = imagesize::blob_size(&jpeg).map_err(|e| {
            let _ = std::fs::remove_file(&out);
            format!("the picture from ffmpeg is not a readable JPEG: {e}")
        })?;
        let brightness = brightness(&c.ffmpeg, &out).await;
        prune(&c.cache_dir, c.keep);
        Ok(Picture {
            path: out,
            width: size.width as u32,
            height: size.height as u32,
            jpeg,
            brightness,
            source,
        })
    }
}

/// `look-20261202-143005-123.jpg`; names sort by time.
fn next_path(dir: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
    let mut p = dir.join(format!("{PREFIX}{stamp}{SUFFIX}"));
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("{PREFIX}{stamp}-{n}{SUFFIX}"));
        n += 1;
    }
    p
}

/// Fit into `max × max` without enlarging, even sizes for the JPEG encoder.
fn scale_filter(max: u32) -> String {
    format!(
        "scale=w='min(iw,{max})':h='min(ih,{max})':force_original_aspect_ratio=decrease:force_divisible_by=2"
    )
}

const COMMON: [&str; 5] = ["-hide_banner", "-loglevel", "error", "-nostdin", "-y"];

/// ffmpeg arguments for one camera picture after `warmup_s` seconds.
pub fn camera_args(s: &Settings, out: &Path) -> Vec<String> {
    let mut a: Vec<String> = COMMON.iter().map(|s| s.to_string()).collect();
    a.extend(["-f".into(), "v4l2".into()]);
    if let Some(f) = s.input_format.as_ref().filter(|f| !f.is_empty()) {
        a.extend(["-input_format".into(), f.clone()]);
    }
    if let Some(v) = s.video_size.as_ref().filter(|v| !v.is_empty()) {
        a.extend(["-video_size".into(), v.clone()]);
    }
    a.extend(["-i".into(), s.device.clone()]);
    // `-ss` after the input: the camera runs and frames are dropped until then.
    a.extend(["-ss".into(), format!("{:.2}", s.warmup_s)]);
    a.extend(output_args(s.max_side, out));
    a
}

/// ffmpeg arguments that turn the test image into the same kind of JPEG.
pub fn test_args(img: &str, s: &Settings, out: &Path) -> Vec<String> {
    let mut a: Vec<String> = COMMON.iter().map(|s| s.to_string()).collect();
    a.extend(["-i".into(), img.to_string()]);
    a.extend(output_args(s.max_side, out));
    a
}

fn output_args(max: u32, out: &Path) -> Vec<String> {
    vec![
        "-frames:v".into(),
        "1".into(),
        "-vf".into(),
        scale_filter(max),
        "-q:v".into(),
        "3".into(),
        "-f".into(),
        "image2".into(),
        out.display().to_string(),
    ]
}

async fn run(program: &Path, args: &[String]) -> Result<Vec<u8>, String> {
    let name = program.display().to_string();
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start {name}: {e}"))?;
    let out = match tokio::time::timeout(FFMPEG_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("{name} failed: {e}")),
        Err(_) => {
            return Err(format!(
                "{name} took longer than {} s",
                FFMPEG_TIMEOUT.as_secs()
            ));
        }
    };
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("{name} failed ({}): {stderr}", out.status))
    }
}

/// Turns an ffmpeg failure into something the thinker can tell the person.
fn explain(err: &str, source: &Source) -> String {
    match source {
        Source::Camera(dev) => {
            let lower = err.to_lowercase();
            if lower.contains("busy") {
                format!(
                    "The camera {dev} is in use by another program (e.g. a video call); close it \
                     and try again. ({err})"
                )
            } else if lower.contains("permission denied") {
                format!("No permission to use the camera {dev}. ({err})")
            } else {
                format!("Could not take a picture with the camera {dev}: {err}")
            }
        }
        Source::TestImage(p) => format!("Could not read the test image {p}: {err}"),
    }
}

/// Mean brightness: ffmpeg shrinks the picture to one grey pixel.
async fn brightness(ffmpeg: &Path, jpeg: &Path) -> Option<u8> {
    let args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-i",
        &jpeg.display().to_string(),
        "-vf",
        "scale=1:1:flags=area,format=gray",
        "-frames:v",
        "1",
        "-f",
        "rawvideo",
        "pipe:1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    run(ffmpeg, &args).await.ok()?.first().copied()
}

/// Keeps the newest `keep` pictures (by name, which is by time) and deletes the rest.
pub fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX))
        .collect();
    if names.len() <= keep {
        return;
    }
    names.sort();
    let excess = names.len() - keep;
    for n in &names[..excess] {
        let _ = std::fs::remove_file(dir.join(n));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_args_warm_up_and_scale() {
        let s = Settings {
            input_format: Some("mjpeg".into()),
            video_size: Some("1920x1080".into()),
            ..Settings::default()
        };
        let a = camera_args(&s, Path::new("/tmp/x.jpg"));
        let joined = a.join(" ");
        assert!(
            joined.contains(
                "-f v4l2 -input_format mjpeg -video_size 1920x1080 -i /dev/video0 -ss 1.00"
            )
        );
        assert!(joined.contains("min(iw,1600)"));
        assert_eq!(a.last().unwrap(), "/tmp/x.jpg");
        assert!(a.contains(&"-frames:v".to_string()));
    }

    #[test]
    fn prune_keeps_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..7 {
            std::fs::write(
                dir.path().join(format!("look-2026120{i}-000000-000.jpg")),
                b"x",
            )
            .unwrap();
        }
        std::fs::write(dir.path().join("other.jpg"), b"x").unwrap();
        prune(dir.path(), 3);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "look-20261204-000000-000.jpg",
                "look-20261205-000000-000.jpg",
                "look-20261206-000000-000.jpg",
                "other.jpg"
            ]
        );
    }

    #[test]
    fn note_warns_about_dark_pictures() {
        let p = Picture {
            path: "/c/look-1.jpg".into(),
            width: 1600,
            height: 900,
            jpeg: Vec::new(),
            brightness: Some(3),
            source: Source::Camera("/dev/video0".into()),
        };
        let n = p.note(Some("Brief"));
        assert!(n.contains("/c/look-1.jpg"));
        assert!(n.contains("1600×900"));
        assert!(n.contains("almost black"));
        assert!(n.contains("Looking for: Brief"));
    }
}
