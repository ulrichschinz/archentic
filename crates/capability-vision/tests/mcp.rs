//! The vision MCP server end to end. The camera is never used: either `test_image` with the real
//! ffmpeg (skipped if there is none), or a fake ffmpeg that records its arguments.

use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use archentic_vision::{Server, config::Config};
use base64::Engine as _;
use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, CallToolResult},
    service::{RoleClient, RunningService},
    transport::StreamableHttpClientTransport,
};
use tokio::sync::oneshot;

struct Running {
    client: RunningService<RoleClient, ()>,
    _stop: oneshot::Sender<()>,
}

impl Running {
    async fn start(config: Config) -> Self {
        let server = Server::bind(config).await.unwrap();
        let addr = server.local_addr().unwrap();
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(server.serve(async move {
            let _ = rx.await;
        }));
        let client = ()
            .serve(StreamableHttpClientTransport::from_uri(format!(
                "http://{addr}/mcp"
            )))
            .await
            .expect("mcp client connects");
        Self { client, _stop: tx }
    }

    async fn look(&self) -> CallToolResult {
        self.client
            .call_tool(CallToolRequestParams::new("look"))
            .await
            .expect("tool call")
    }
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// (mime, decoded bytes) of the image in the result.
fn image(r: &CallToolResult) -> Option<(String, Vec<u8>)> {
    r.content.iter().find_map(|c| {
        c.as_image().map(|i| {
            (
                i.mime_type.clone(),
                base64::engine::general_purpose::STANDARD
                    .decode(&i.data)
                    .unwrap(),
            )
        })
    })
}

fn config(dir: &Path, ffmpeg: &str, keep: Option<&str>) -> Config {
    let d = dir.display().to_string();
    let mut env: HashMap<&str, String> = [
        ("HOME", d.clone()),
        ("ARCHENTIC_VISION_CONFIG", format!("{d}/vision.toml")),
        ("ARCHENTIC_VISION_CACHE_DIR", format!("{d}/cache")),
        ("ARCHENTIC_VISION_FFMPEG", ffmpeg.to_string()),
    ]
    .into();
    if let Some(k) = keep {
        env.insert("ARCHENTIC_VISION_KEEP", k.into());
    }
    Config::from_lookup(|k| env.get(k).cloned(), Some("127.0.0.1:0".into()))
}

fn real_ffmpeg() -> Option<PathBuf> {
    ["/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
}

fn make_png(ffmpeg: &Path, out: &Path, size: &str, color: &str) {
    let ok = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!("color=c={color}:s={size}"))
        .args(["-frames:v", "1"])
        .arg(out)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

fn cached(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir.join("cache"))
        .map(|rd| rd.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[tokio::test]
async fn test_image_becomes_a_small_jpeg_and_is_reread_every_call() {
    let Some(ffmpeg) = real_ffmpeg() else {
        eprintln!("no ffmpeg, skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    make_png(&ffmpeg, &d.join("big.png"), "3000x2000", "gray");
    make_png(&ffmpeg, &d.join("small.png"), "320x240", "white");
    std::fs::write(
        d.join("vision.toml"),
        format!("test_image = \"{}\"\n", d.join("big.png").display()),
    )
    .unwrap();
    let run = Running::start(config(d, &ffmpeg.display().to_string(), Some("2"))).await;

    let r = run.look().await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let (mime, jpeg) = image(&r).expect("image content");
    assert_eq!(mime, "image/jpeg");
    let size = imagesize::blob_size(&jpeg).unwrap();
    assert_eq!((size.width, size.height), (1600, 1066));
    let files = cached(d);
    assert_eq!(files.len(), 1);
    let t = text(&r);
    assert!(t.contains(&files[0].display().to_string()), "{t}");
    assert!(t.contains("test image"), "{t}");
    assert_eq!(std::fs::read(&files[0]).unwrap(), jpeg);

    // switch the test image without a restart; small pictures are not enlarged
    std::fs::write(
        d.join("vision.toml"),
        format!("test_image = \"{}\"\n", d.join("small.png").display()),
    )
    .unwrap();
    let r = run.look().await;
    let (_, jpeg) = image(&r).expect("image content");
    let size = imagesize::blob_size(&jpeg).unwrap();
    assert_eq!((size.width, size.height), (320, 240));
    assert!(text(&r).contains("almost white"), "{}", text(&r));

    // only the newest two stay
    run.look().await;
    assert_eq!(cached(d).len(), 2);

    // a missing test image is a clear error
    std::fs::write(
        d.join("vision.toml"),
        "test_image = \"/nonexistent/x.png\"\n",
    )
    .unwrap();
    let r = run.look().await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("does not exist"), "{}", text(&r));
}

/// A JPEG header with a size, enough for the size reader.
fn tiny_jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut j = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
    j.extend_from_slice(&height.to_be_bytes());
    j.extend_from_slice(&width.to_be_bytes());
    j.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
    j.extend_from_slice(&[0xFF, 0xD9]);
    j
}

#[tokio::test]
async fn camera_is_asked_with_warm_up_and_errors_are_clear() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("fixture.jpg"), tiny_jpeg(1600, 900)).unwrap();
    std::fs::write(d.join("video7"), b"").unwrap();
    let fake = d.join("ffmpeg");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nD=\"{}\"\necho \"$*\" >> \"$D/args.log\"\n\
             case \"$*\" in *rawvideo*) printf '\\001'; exit 0 ;; *bogus*) echo 'Invalid argument' >&2; exit 1 ;; esac\n\
             for a; do last=$a; done\ncp \"$D/fixture.jpg\" \"$last\"\n",
            d.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        d.join("vision.toml"),
        format!(
            "device = \"{}\"\ninput_format = \"mjpeg\"\nwarmup_s = 1.5\n",
            d.join("video7").display()
        ),
    )
    .unwrap();
    let run = Running::start(config(d, &fake.display().to_string(), None)).await;

    let r = run.look().await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let (_, jpeg) = image(&r).unwrap();
    assert_eq!(jpeg, tiny_jpeg(1600, 900));
    let log = std::fs::read_to_string(d.join("args.log")).unwrap();
    let capture = log.lines().next().unwrap();
    assert!(
        capture.contains(&format!(
            "-f v4l2 -input_format mjpeg -video_size 1920x1080 -i {}/video7 -ss 1.50 -frames:v 1",
            d.display()
        )),
        "{capture}"
    );
    let t = text(&r);
    assert!(t.contains("camera"), "{t}");
    assert!(t.contains("almost black"), "{t}");

    // a format the camera refuses: once more with the camera's defaults
    std::fs::write(
        d.join("vision.toml"),
        format!(
            "device = \"{}\"\ninput_format = \"bogus\"\n",
            d.join("video7").display()
        ),
    )
    .unwrap();
    let r = run.look().await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let log = std::fs::read_to_string(d.join("args.log")).unwrap();
    let retry = log.lines().rfind(|l| !l.contains("rawvideo")).unwrap();
    assert!(
        retry.contains(&format!("-f v4l2 -i {}/video7 -ss 1.00", d.display())),
        "{retry}"
    );

    // no camera
    std::fs::write(
        d.join("vision.toml"),
        "device = \"/dev/nonexistent-video\"\n",
    )
    .unwrap();
    let r = run.look().await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("No camera"), "{}", text(&r));
    assert!(image(&r).is_none());
}

/// One real picture from `/dev/video0`, checked by machine only (size, brightness) and deleted
/// right away. Run by hand: `cargo test -p archentic-capability-vision -- --ignored`.
#[tokio::test]
#[ignore = "uses the real camera"]
async fn real_camera_once() {
    let Some(ffmpeg) = real_ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let run = Running::start(config(d, &ffmpeg.display().to_string(), None)).await;
    let started = std::time::Instant::now();
    let r = run.look().await;
    let ms = started.elapsed().as_millis();
    for f in cached(d) {
        std::fs::remove_file(f).unwrap();
    }
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let (_, jpeg) = image(&r).unwrap();
    let size = imagesize::blob_size(&jpeg).unwrap();
    let note = text(&r);
    eprintln!(
        "real camera: {}x{}, {} KB, {ms} ms, dark: {}, white: {}",
        size.width,
        size.height,
        jpeg.len() / 1024,
        note.contains("almost black"),
        note.contains("almost white")
    );
    assert!(size.width.max(size.height) <= 1600);
    assert!(cached(d).is_empty());
}
