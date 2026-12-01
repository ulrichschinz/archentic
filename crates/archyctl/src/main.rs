//! archyctl — talk to the archentic core from the command line.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use archyctl::checks::{self, Check, CheckRecord};
use archyctl::conn::{self, Conn, Endpoint};
use archyctl::format;
use archyctl::turn::{self, Progress, TurnOptions, TurnOutcome};
use clap::{Parser, Subcommand};
use protocol::{Event, Source};

#[derive(Parser)]
#[command(
    name = "archyctl",
    version,
    about = "Command line surface of archentic (Agent Archy)"
)]
struct Cli {
    /// Connect via WebSocket instead of the Unix socket: `--ws` for ws://127.0.0.1:8890/events,
    /// `--ws=URL` for another URL. Also taken from ARCHENTIC_CORE (a ws:// URL or a socket path).
    #[arg(
        long,
        global = true,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "",
        value_name = "URL"
    )]
    ws: Option<String>,
    /// Unix socket of the core (default $XDG_RUNTIME_DIR/archentic/core.sock).
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show the state of the core (thinker connected, clients, turns).
    Status {
        /// Print the raw status event as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Ask Agent Archy something and print the answer as it arrives.
    Ask {
        /// The question (several words are joined with spaces).
        #[arg(required = true, num_args = 1..)]
        text: Vec<String>,
        /// Print every event as raw JSON (one per line) instead of the answer.
        #[arg(long)]
        json: bool,
        /// Give up after this many seconds (sends cancel).
        #[arg(long, value_name = "SECS")]
        timeout: Option<f64>,
    },
    /// Follow all events of the core.
    Watch {
        /// Print events as raw JSON, one per line.
        #[arg(long)]
        json: bool,
    },
    /// Run test requests from checks/<ID>.toml and record the results.
    Check {
        /// Check ids, e.g. E1 (or paths to .toml files).
        #[arg(required_unless_present = "all")]
        ids: Vec<String>,
        /// Run every check file in the checks directory.
        #[arg(long, conflicts_with = "ids")]
        all: bool,
        /// Run everything this many times (for timing statistics).
        #[arg(long, default_value_t = 1, value_name = "N")]
        runs: u32,
        /// Directory with the check files (default: $ARCHENTIC_CHECKS, ./checks or the repo's).
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let endpoint = conn::choose_endpoint(
        cli.ws.as_deref(),
        cli.socket.clone(),
        std::env::var("ARCHENTIC_CORE").ok(),
    );
    let result = match cli.cmd {
        Cmd::Status { json } => status(&endpoint, json).await,
        Cmd::Ask {
            text,
            json,
            timeout,
        } => ask(&endpoint, &text.join(" "), json, timeout).await,
        Cmd::Watch { json } => watch(&endpoint, json).await,
        Cmd::Check {
            ids,
            all,
            runs,
            dir,
        } => check(&endpoint, ids, all, runs.max(1), dir).await,
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("archyctl: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn dim(s: &str) -> String {
    if std::io::stderr().is_terminal() {
        format!("\x1b[2m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

async fn status(endpoint: &Endpoint, json: bool) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    conn.send(Event::StatusRequest {})?;
    let wait = async {
        while let Some(env) = conn.recv().await {
            if matches!(env.event, Event::Status { .. }) {
                return Some(env);
            }
        }
        None
    };
    let env = tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .context("no status reply from the core within 5 s")?
        .context("the core closed the connection")?;
    if json {
        println!("{}", env.to_json());
    } else {
        println!(
            "{}",
            format::status_text(&env.event, &endpoint.to_string()).unwrap_or_default()
        );
    }
    Ok(ExitCode::SUCCESS)
}

async fn ask(
    endpoint: &Endpoint,
    text: &str,
    json: bool,
    timeout: Option<f64>,
) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    let opts = TurnOptions {
        source: Source::Text,
        timeout: timeout.filter(|t| *t > 0.0).map(Duration::from_secs_f64),
        ..Default::default()
    };
    let mut printed = false;
    let outcome = turn::run_turn(&mut conn, text, &opts, |p| {
        let mut out = std::io::stdout();
        match p {
            Progress::Raw { env, .. } if json => {
                let _ = writeln!(out, "{}", env.to_json());
                let _ = out.flush();
            }
            Progress::Say(t) if !json => {
                let _ = write!(out, "{t}");
                let _ = out.flush();
                printed = true;
            }
            Progress::Working(w) if !json => {
                if printed {
                    // keep the answer on its own lines
                    let _ = writeln!(out);
                    printed = false;
                }
                eprintln!("{}", dim(&format!("… {w}")));
            }
            _ => {}
        }
    })
    .await;
    if !json {
        if printed {
            println!();
        } else if !outcome.answer.is_empty() && outcome.local_first_text_ms.is_none() {
            // `done` carried text but no `say` arrived: still show the answer
            println!("{}", outcome.answer);
        }
        eprintln!("{}", dim(&outcome.summary_line()));
    }
    for e in &outcome.errors {
        eprintln!("archyctl: error: {e}");
    }
    Ok(ExitCode::from(outcome.exit_code()))
}

async fn watch(endpoint: &Endpoint, json: bool) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    if !json {
        eprintln!("{}", dim(&format!("watching {endpoint} (Ctrl-C to stop)")));
    }
    loop {
        tokio::select! {
            msg = conn.recv() => {
                let Some(env) = msg else {
                    eprintln!("archyctl: connection to the core closed");
                    return Ok(ExitCode::from(1));
                };
                let line = if json { env.to_json() } else { format::watch_line(&env) };
                let mut out = std::io::stdout();
                if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
                    return Ok(ExitCode::SUCCESS); // stdout closed (e.g. piped into head)
                }
            }
            _ = tokio::signal::ctrl_c() => return Ok(ExitCode::SUCCESS),
        }
    }
}

/// Results of one ask over all runs, for the summary.
struct AskStats {
    label: String,
    passes: u32,
    runs: u32,
    first: Vec<u64>,
    total: Vec<u64>,
}

fn median(v: &[u64]) -> Option<u64> {
    let mut s = v.to_vec();
    s.sort_unstable();
    (!s.is_empty()).then(|| s[s.len() / 2])
}

async fn check(
    endpoint: &Endpoint,
    ids: Vec<String>,
    all: bool,
    runs: u32,
    dir: Option<PathBuf>,
) -> Result<ExitCode> {
    let dir = dir.or_else(checks::find_checks_dir);
    let paths = if all {
        let d = dir
            .as_deref()
            .context("no checks directory found (set ARCHENTIC_CHECKS or use --dir)")?;
        checks::all_check_paths(d)?
    } else {
        ids.iter()
            .map(|id| checks::check_path(dir.as_deref(), id))
            .collect::<Result<Vec<_>>>()?
    };
    let loaded: Vec<Check> = paths
        .iter()
        .map(|p| Check::load(p))
        .collect::<Result<_>>()?;
    if loaded.is_empty() {
        anyhow::bail!("no check files found");
    }
    let results_path = checks::results_path();
    let mut conn = Conn::connect(endpoint, "archyctl").await?;

    let mut stats: Vec<AskStats> = loaded
        .iter()
        .flat_map(|c| {
            c.asks.iter().enumerate().map(move |(i, a)| AskStats {
                label: format!("{}#{} {}", c.id, i + 1, format::short(&a.text, 40)),
                passes: 0,
                runs: 0,
                first: vec![],
                total: vec![],
            })
        })
        .collect();
    let (mut passed, mut failed) = (0u32, 0u32);
    let mut cost = 0.0f64;
    let mut cost_known = true;
    let mut interrupted = false;

    'runs: for run in 1..=runs {
        let mut k = 0;
        for c in &loaded {
            let run_note = if runs > 1 {
                format!(" (run {run}/{runs})")
            } else {
                String::new()
            };
            println!("{} — {}{run_note}", c.id, c.title);
            for (i, a) in c.asks.iter().enumerate() {
                let opts = TurnOptions {
                    source: c.source,
                    timeout: Some(Duration::from_millis(a.timeout_ms)),
                    ..Default::default()
                };
                let o: TurnOutcome = turn::run_turn(&mut conn, &a.text, &opts, |_| {}).await;
                if o.aborted || o.interrupted {
                    // Ctrl-C stops the whole run; the interrupted ask is not recorded, so it
                    // does not count as a failure in the statistics.
                    eprintln!("archyctl: interrupted, stopping the check run");
                    interrupted = true;
                    break 'runs;
                }
                let failures = a.evaluate(&o);
                let pass = failures.is_empty();
                let s = &mut stats[k];
                k += 1;
                s.runs += 1;
                if pass {
                    s.passes += 1;
                    passed += 1;
                } else {
                    failed += 1;
                }
                if let Some(f) = o.first_text_ms() {
                    s.first.push(f);
                }
                s.total.push(o.total_ms());
                match o.cost_usd {
                    Some(x) => cost += x,
                    None => cost_known = false,
                }
                println!(
                    "  {}  {}#{}  first {}  total {}  {}  {}  → {}",
                    if pass { "PASS" } else { "FAIL" },
                    c.id,
                    i + 1,
                    turn::fmt_secs(o.first_text_ms()),
                    turn::fmt_secs(Some(o.total_ms())),
                    turn::fmt_cost(o.cost_usd),
                    a.text,
                    format::short(o.answer.trim(), 200),
                );
                for f in &failures {
                    println!("        - {f}");
                }
                let rec = CheckRecord {
                    ts: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
                    id: c.id.clone(),
                    ask: i + 1,
                    run,
                    text: a.text.clone(),
                    answer: o.answer.clone(),
                    pass,
                    failures,
                    timings: o.timings.clone(),
                    local_first_text_ms: o.local_first_text_ms,
                    local_total_ms: o.local_total_ms,
                    cost_usd: o.cost_usd,
                    turn_id: o.turn_id.clone(),
                    cancelled: o.cancelled,
                };
                if let Err(e) = checks::append_record(&results_path, &rec) {
                    eprintln!("archyctl: cannot record result: {e:#}");
                }
                if o.errors
                    .iter()
                    .any(|e| e.contains("connection to the core closed"))
                {
                    eprintln!("archyctl: lost the core, stopping");
                    break 'runs;
                }
            }
        }
    }

    if runs > 1 {
        println!("per ask over {runs} runs (first word / total, min · median · max):");
        for s in &stats {
            let mmm = |v: &[u64]| match (v.iter().min(), median(v), v.iter().max()) {
                (Some(a), Some(m), Some(b)) => format!(
                    "{} · {} · {}",
                    turn::fmt_secs(Some(*a)),
                    turn::fmt_secs(Some(m)),
                    turn::fmt_secs(Some(*b))
                ),
                _ => "–".into(),
            };
            println!(
                "  {}/{}  {}  first {}  total {}",
                s.passes,
                s.runs,
                s.label,
                mmm(&s.first),
                mmm(&s.total)
            );
        }
    }
    println!(
        "{} passed, {} failed · cost {}{} · results in {}",
        passed,
        failed,
        turn::fmt_cost(Some(cost)),
        if cost_known { "" } else { " (some unknown)" },
        results_path.display()
    );
    Ok(if interrupted {
        ExitCode::from(130)
    } else if failed == 0 && passed > 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
