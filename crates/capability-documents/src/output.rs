//! Paper: `<id>.pdf` with a headless browser, printing with CUPS' `lp`.
//!
//! PDF: Brave (or Chromium/Chrome) `--headless --print-to-pdf` with its **own empty
//! `--user-data-dir`** in a temp dir, so the person's running browser and profile are never
//! touched. Printing: `lp`. When there is no printing system or no printer the answer says
//! exactly what is missing; this module never installs or sets up anything (Agent Archy does
//! that with her own tools, the guardian takes a snapshot first).

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use tokio::process::Command;
use tracing::info;

use crate::config::{BROWSERS, Config};

/// Output of a program run.
#[derive(Debug)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run `program args…` with a time limit; the child is killed when the limit is hit.
pub async fn run(program: &Path, args: &[String], timeout: Duration) -> Result<Output, String> {
    let name = program.display().to_string();
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start {name}: {e}"))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("{name} took longer than {} s", timeout.as_secs()))?
        .map_err(|e| format!("{name} failed: {e}"))?;
    Ok(Output {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).trim().to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
    })
}

/// The browser for PDFs: the configured one or the first of [`BROWSERS`] found.
pub fn find_browser(config: &Config) -> Result<PathBuf, String> {
    if let Some(b) = &config.pdf_browser {
        return config
            .which(b)
            .ok_or_else(|| format!("the configured pdf_browser {b:?} was not found"));
    }
    BROWSERS
        .iter()
        .find_map(|b| config.which(b))
        .ok_or_else(|| {
            format!(
                "no browser that can print to PDF is installed (looked for {})",
                BROWSERS.join(", ")
            )
        })
}

/// Print `html` to `pdf` (written through a temp file). Returns how long it took.
pub async fn html_to_pdf(config: &Config, html: &Path, pdf: &Path) -> Result<Duration, String> {
    let browser = find_browser(config)?;
    let profile = tempfile::Builder::new()
        .prefix("archentic-documents-pdf-")
        .tempdir()
        .map_err(|e| format!("cannot create a temp dir: {e}"))?;
    let tmp_pdf = profile.path().join("out.pdf");
    let args: Vec<String> = vec![
        "--headless=new".into(),
        format!("--user-data-dir={}", profile.path().display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-gpu".into(),
        "--disable-extensions".into(),
        "--disable-sync".into(),
        "--disable-background-networking".into(),
        "--disable-component-update".into(),
        // the letter is a local file: nothing of it may load from the network
        "--proxy-server=127.0.0.1:9".into(),
        "--no-pdf-header-footer".into(),
        format!("--print-to-pdf={}", tmp_pdf.display()),
        format!("file://{}", html.display()),
    ];
    let started = Instant::now();
    let out = run(&browser, &args, Duration::from_secs(config.pdf_timeout_s)).await?;
    let took = started.elapsed();
    let head = std::fs::read(&tmp_pdf)
        .ok()
        .map(|b| b.starts_with(b"%PDF"))
        .unwrap_or(false);
    if !head {
        return Err(format!(
            "{} wrote no PDF ({}): {}",
            browser.display(),
            if out.ok { "exit 0" } else { "failed" },
            out.stderr.lines().last().unwrap_or_default()
        ));
    }
    // copy, not rename: the temp dir may be on another file system
    let partial = pdf.with_extension("pdf.tmp");
    std::fs::copy(&tmp_pdf, &partial)
        .and_then(|_| std::fs::rename(&partial, pdf))
        .map_err(|e| format!("cannot write {}: {e}", pdf.display()))?;
    info!(pdf = %pdf.display(), browser = %browser.display(), ms = took.as_millis() as u64, "pdf written");
    Ok(took)
}

/// What is there for printing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Printing {
    /// `lp` and a scheduler with at least one printer.
    Ready {
        lp: PathBuf,
        printers: Vec<String>,
        default: Option<String>,
    },
    /// Something is missing; the text says what, in English, for the thinker.
    Missing(String),
}

/// Find out whether printing can work, without changing anything.
pub async fn printing(config: &Config) -> Printing {
    let lp = config.which("lp");
    let lpstat = config.which("lpstat");
    let cupsd = config
        .sbin_dirs
        .iter()
        .map(|d| d.join("cupsd"))
        .find(|p| p.exists());
    let (Some(lp), Some(lpstat)) = (lp.clone(), lpstat) else {
        return Printing::Missing(if lp.is_none() && cupsd.is_none() {
            "no printing system: CUPS is not installed (no lp, lpstat or cupsd found); no printer \
             configured. Installing CUPS (package cups), starting cups.service and setting up a \
             printer would be needed."
                .into()
        } else {
            "the printing system is incomplete: CUPS' command line tools lp/lpstat are missing \
             (package cups or libcups); no printer can be reached."
                .into()
        });
    };
    let t = Duration::from_secs(10);
    let sched = run(&lpstat, &["-r".into()], t).await;
    let running = matches!(&sched, Ok(o) if o.ok && !o.stdout.contains("not running"));
    if !running {
        return Printing::Missing(
            "CUPS is installed, but its scheduler is not running (lpstat -r: scheduler is not \
             running; start cups.service); no printer can be reached."
                .into(),
        );
    }
    let printers = match run(&lpstat, &["-e".into()], t).await {
        Ok(o) => o
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };
    if printers.is_empty() {
        return Printing::Missing(
            "CUPS is installed and running, but no printer is configured (lpstat -e lists none). \
             A printer has to be found (e.g. in the network) and added first."
                .into(),
        );
    }
    let default = match run(&lpstat, &["-d".into()], t).await {
        Ok(o) if o.ok => o
            .stdout
            .rsplit_once(':')
            .map(|(_, d)| d.trim().to_string())
            .filter(|d| !d.is_empty() && printers.contains(d)),
        _ => None,
    };
    Printing::Ready {
        lp,
        printers,
        default,
    }
}

/// Print `pdf` with `lp`. `printer`: a name from `lpstat -e`; without it the default printer, or
/// the only one.
pub async fn print_pdf(
    config: &Config,
    pdf: &Path,
    title: &str,
    printer: Option<&str>,
) -> Result<String, String> {
    let (lp, printers, default) = match printing(config).await {
        Printing::Ready {
            lp,
            printers,
            default,
        } => (lp, printers, default),
        Printing::Missing(what) => {
            return Err(format!(
                "cannot print: {what} The PDF is ready at {}.",
                pdf.display()
            ));
        }
    };
    let target = match printer {
        Some(p) => match printers.iter().find(|x| x.eq_ignore_ascii_case(p)) {
            Some(x) => x.clone(),
            None => {
                return Err(format!(
                    "there is no printer {p:?}; configured printers: {}",
                    printers.join(", ")
                ));
            }
        },
        None => match (default, printers.as_slice()) {
            (Some(d), _) => d,
            (None, [only]) => only.clone(),
            (None, _) => {
                return Err(format!(
                    "there is no default printer; name one of: {}",
                    printers.join(", ")
                ));
            }
        },
    };
    let args = vec![
        "-d".to_string(),
        target.clone(),
        "-t".into(),
        title.to_string(),
        "--".into(),
        pdf.display().to_string(),
    ];
    let out = run(&lp, &args, Duration::from_secs(30)).await?;
    if !out.ok {
        return Err(format!("lp failed for printer {target}: {}", out.stderr));
    }
    info!(printer = target, pdf = %pdf.display(), "print job sent");
    Ok(format!(
        "sent to printer {target}: {}",
        if out.stdout.is_empty() {
            "job accepted".to_string()
        } else {
            out.stdout
        }
    ))
}
