//! archyctl — talk to the archentic core from the command line.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use archyctl::agenda;
use archyctl::brain;
use archyctl::checks::{self, Check, CheckRecord};
use archyctl::conn::{self, Conn, Endpoint};
use archyctl::format;
use archyctl::guard;
use archyctl::instance::{self, Instance};
use archyctl::limits;
use archyctl::mappe;
use archyctl::modules;
use archyctl::personal;
use archyctl::stage;
use archyctl::tempo;
use archyctl::tempo_context;
use archyctl::timings;
use archyctl::turn::{self, AudioInput, ConfirmPolicy, Progress, TurnOptions, TurnOutcome};
use clap::{Parser, Subcommand, ValueEnum};
use protocol::{Event, Source, TalkAction};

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
    /// Talk to the test instance (archentic-test.target: core $XDG_RUNTIME_DIR/archentic-test/
    /// core.sock or ws://127.0.0.1:8990/events, data ~/.local/share/archentic-test, settings
    /// ~/.config/archentic-test). Every output then starts with a line `[test]` (on stderr for
    /// --json). `archyctl check` targets the test instance anyway.
    #[arg(long, global = true)]
    test: bool,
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
    /// Ask Agent Archy something and print the answer as it arrives. If she needs a yes or no
    /// (confirmation), it is asked in the terminal when stdin is one.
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
    /// Answer a confirmation (`confirm_request`): yes or no. Without an id: the only open one.
    Confirm {
        #[arg(value_enum)]
        answer: YesNo,
        /// Id of the confirmation (or its first characters, as `watch` shows them).
        confirm_id: Option<String>,
    },
    /// List the modules (manifests in ~/.config/archentic/modules.d) with kind, state and tools.
    Modules {
        /// Directory with the manifests (default: $XDG_CONFIG_HOME/archentic/modules.d).
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Also run checks that ask the thinker (`archyctl check …`, costs a turn).
        #[arg(long)]
        costly: bool,
        /// Print the list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Talk key pressed (start) or released (stop). Sends `talk` and exits at once.
    Talk {
        #[arg(value_enum)]
        action: TalkArg,
    },
    /// Show the voice timings of the last spoken turns (from timings.jsonl).
    Timings {
        /// How many turns (0 = all).
        #[arg(short = 'n', long = "last", default_value_t = 10, value_name = "N")]
        n: usize,
        /// Print turns and statistics as one JSON object.
        #[arg(long)]
        json: bool,
    },
    /// Tempo: what comes before Agent Archy's first word. Without options: the last turns from
    /// timings.jsonl (first word, first sound, stt, model calls and tools before the first text,
    /// context), then the median per number of model calls and the share of turns answered at
    /// once. Against the production instance unless --test.
    Tempo {
        /// How many turns (0 = all).
        #[arg(short = 'n', long = "last", default_value_t = 20, value_name = "N")]
        n: usize,
        /// Print as JSON.
        #[arg(long)]
        json: bool,
        /// What the context of the main session is made of: Archy's prompt per section, the
        /// core's tools per group and per lane (MCP tools/list), foreign MCP servers, skills,
        /// and the measured size of the running session.
        #[arg(long, conflicts_with = "bench")]
        context: bool,
        /// Ask the fixed questions of checks/tempo.toml (by default against the test instance,
        /// reset and started like `check`), write the result to tempo-bench.jsonl in the
        /// instance's data folder and compare it with the run before.
        #[arg(long)]
        bench: bool,
        /// A note stored with the bench run, e.g. "vorher".
        #[arg(long, requires = "bench", value_name = "TEXT")]
        label: Option<String>,
        /// Bench against the production instance (the person's real conversation and desktop).
        #[arg(long, requires = "bench")]
        live: bool,
        /// Leave the test instance running after the bench (if it started it).
        #[arg(long, requires = "bench", conflicts_with = "live")]
        keep: bool,
        /// Do not reset the test instance before the bench (then no fresh session).
        #[arg(long, requires = "bench", conflicts_with = "live")]
        keep_state: bool,
        /// Directory with tempo.toml (default: $ARCHENTIC_CHECKS, ./checks or the repo's).
        #[arg(long, requires = "bench", value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Show what is on the stage (the cards in the middle of the screen); `choose` picks a choice
    /// like a click, `clear` empties the stage like the close button.
    Stage {
        /// Print the stage event as JSON.
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<StageCmd>,
    },
    /// List the requests (reminders, things Archy works on in the background), from the files in
    /// ~/.local/share/archentic/requests. With an id: that request's whole file. If the core
    /// answers, also which background runs work right now (since when, cost so far).
    Requests {
        /// Also the done and dropped ones.
        #[arg(long)]
        all: bool,
        /// Show this request (e.g. r12) in full.
        id: Option<String>,
        /// As JSON: every header field plus `history` (the lines under „## Verlauf“), and `run`
        /// (`{running, since, cost_usd?}`) for a request whose background run works or waits.
        #[arg(long)]
        json: bool,
    },
    /// Show the limits Archy ran into (limits.jsonl in the data directory): per limit the number
    /// of hits, the last one, its value and the most that was wanted.
    Limits {
        /// Only hits since then: RFC 3339, YYYY-MM-DD, "YYYY-MM-DD HH:MM" (local time) or 90m,
        /// 24h, 7d ago. Default: all.
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// As JSON: `{file, since, limits: [{limit, hits, last, value, wanted_max, noticed,
        /// last_detail}], entries: [the lines of the file]}`.
        #[arg(long)]
        json: bool,
    },
    /// Show the notices: those waiting to be told, and the last ones told.
    Notices {
        /// How many told notices (default 10).
        #[arg(short = 'n', long = "last", default_value_t = 10, value_name = "N")]
        n: usize,
    },
    /// Show what Agent Archy remembers about her person (memory/<topic>.md and lessons.md in
    /// the data directory).
    Memory {
        /// Only this topic, e.g. preferences.
        #[arg(long)]
        topic: Option<String>,
        /// As JSON: a list of `{id, topic, fact, since, source, outdated}`.
        #[arg(long)]
        json: bool,
    },
    /// List the personas (colleagues to work with) and the active one; with a name: switch to
    /// it through the core (voice and speed change at once). `archyctl persona migrate`: copy
    /// the TOML personas into the cockpit as Markdown, once (step 8; the TOML files stay).
    Persona {
        /// Id or name of the persona to switch to, e.g. greta or "Agent Archy"; or `migrate`.
        name: Option<String>,
        /// The list as JSON: `{active, in_cockpit, personas: [{id, file, name, voice, speed, kind, …}]}`.
        #[arg(long)]
        json: bool,
        /// With `migrate`: the cockpit's persona folder (default `<brain_dir>/personas`).
        #[arg(long, value_name = "DIR")]
        to: Option<PathBuf>,
    },
    /// Start the nightly look back (dreaming): Archy tidies her memory and proposes lessons and
    /// capabilities (report in ~/.local/share/archentic/dreams/). Without --now it runs only if
    /// something happened since the last dream. Started daily at 03:00 by archentic-dream.timer.
    Dream {
        /// Run even if nothing happened since the last dream.
        #[arg(long)]
        now: bool,
        /// Look back from this time instead of the end of the last dream: RFC 3339, YYYY-MM-DD,
        /// "YYYY-MM-DD HH:MM" (local time) or 24h, 2d, 90m ago.
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// Print the core's reply as JSON.
        #[arg(long)]
        json: bool,
    },
    /// The Mappe (step 8): cards agents lay down, the person answers Ja, Nein or Anders.
    /// Without a subcommand: the open cards in the order of the stack.
    Mappe {
        /// As JSON.
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<MappeCmd>,
    },
    /// The main session (step 7b): its size, whether it is due for a fresh start, the last
    /// handover note. `session fresh`: start fresh now (the old session writes its handover
    /// note first). `session keep <days>`: keep the conversation for up to 7 days.
    Session {
        #[command(subcommand)]
        action: Option<SessionCmd>,
        /// Print the core's reply as JSON.
        #[arg(long, global = true)]
        json: bool,
    },
    /// The shared brain (step 7b): where memory, requests, dreams, handovers and personas live,
    /// and the last Markdown export for other agents. `export` writes it now, `move <target>`
    /// copies the files into a new brain folder (deletes nothing).
    Brain {
        /// As JSON.
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<BrainAction>,
    },
    /// The guardian's rules outside the core (step 8d). Without a subcommand: every rule with
    /// its stage in the core and in the Claude Code hook (from guardian.toml). `--hook
    /// claude-code` is Claude Code's PreToolUse hook: reads its JSON from stdin, classifies the
    /// call with the guardian's tables (no running core needed), always exits 0; what a rule
    /// would have asked or denied goes to guard-observed.jsonl in the data directory.
    Guard {
        /// Run as the hook of another agent (`claude-code`).
        #[arg(long, value_name = "AGENT")]
        hook: Option<String>,
        /// As JSON.
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<GuardCmd>,
    },
    /// Run a search in the guardian's sandbox (r6): the secrets folders and secrets.env are
    /// empty, the file system read-only, no disks, no network, a cleared environment. The
    /// guardian rewrites searches over a folder that holds a secrets folder to this. Exit code
    /// of the command; 126 if the sandbox cannot be set up (nothing ran).
    Shield {
        /// The command, as one word: `archyctl shield -- 'grep -r psk ~'`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Run test requests from checks/<ID>.toml and record the results. By default against the
    /// test instance (archentic-test.target): it is put back to a clean state first, started if
    /// it does not run (and stopped again afterwards), and the commands of the checks get its
    /// places. --live runs against the production instance.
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
        /// Speak the questions: hand checks/audio/<ID>-<n>.wav to the audio service instead of
        /// typing them, and check the voice timings too.
        #[arg(long)]
        audio: bool,
        /// With --audio: play the answers aloud (default: TTS runs, but silently).
        #[arg(long, requires = "audio")]
        play: bool,
        /// Also run the asks marked `manual = true` (normally skipped: a person tries them).
        #[arg(long)]
        manual: bool,
        /// Run against the production instance (the person's real conversation, memory and
        /// settings) instead of the test instance. Only for checks that need it on purpose
        /// (the real talk key, real snapshots).
        #[arg(long)]
        live: bool,
        /// Leave the test instance running after the run (if this run started it).
        #[arg(long, conflicts_with = "live")]
        keep: bool,
        /// Do not put the test instance back to a clean state before the run.
        #[arg(long, conflicts_with = "live")]
        keep_state: bool,
    },
}

#[derive(Subcommand)]
enum GuardCmd {
    /// Every rule with its stage (core and hook), and what in guardian.toml was ignored.
    Rules,
    /// What the rules observed (guard-observed.jsonl): per rule how often, then the last ones.
    Log {
        /// Only entries since then: RFC 3339, YYYY-MM-DD, "YYYY-MM-DD HH:MM" or 90m, 24h, 7d ago.
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// How many of the last entries to list (0 = all).
        #[arg(short = 'n', long = "last", default_value_t = 20, value_name = "N")]
        n: usize,
    },
    /// Put the Claude Code hook into <COCKPIT>/.claude/settings.json (keeps every other setting
    /// and hook, replaces an older entry of this hook, backs the file up first).
    InstallHook {
        /// The cockpit folder (must have an AGENTS.md).
        cockpit: Option<PathBuf>,
        /// Only print the snippet for settings.json, change nothing.
        #[arg(long)]
        print: bool,
    },
    /// The security review: what went wrong or was close in action-log.jsonl (denied, asked,
    /// said no, failed, restored, sudo) and what the rules observed, as candidate rules (cards
    /// of kind `regel` with --json).
    Review {
        /// Only entries since then (as for `log`).
        #[arg(long, value_name = "TIME")]
        since: Option<String>,
        /// Lay each finding seen at least --min times into the Mappe as a card of kind `regel`
        /// (once per finding, never again after it had a card).
        #[arg(long)]
        cards: bool,
        #[arg(long, default_value_t = 3)]
        min: usize,
    },
    /// The nightly security look: updates, a pending restart, the firewall, open ports, Tailscale
    /// (Funnel, versions) and the modes of key files, with fixed code (no model). Prints the
    /// findings, changes nothing. Off with [device_check] enabled = false in core.toml.
    Device {
        /// Lay each finding into the Mappe as a card of kind `sicherheit` (once per state, never
        /// again after it had a card).
        #[arg(long)]
        cards: bool,
    },
}

#[derive(Subcommand)]
enum BrainAction {
    /// Write the Markdown export now (archentic-export/: personas, rules); only changed files.
    /// With --cockpit: the guardian's rules into the cockpit instead (skills/waechter/SKILL.md
    /// and the marked section of AGENTS.md; folder: the one given, else $ARCHENTIC_COCKPIT_DIR,
    /// else brain_dir).
    Export {
        #[arg(
            long,
            num_args = 0..=1,
            default_missing_value = "",
            value_name = "DIR"
        )]
        cockpit: Option<PathBuf>,
    },
    /// Copy memory, lessons, requests, dreams, handovers and personas into TARGET (nothing is
    /// deleted or overwritten) and print the next steps.
    Move {
        /// The new brain folder.
        target: PathBuf,
    },
}

#[derive(Subcommand)]
enum MappeCmd {
    /// The open cards (order of the stack); --all every card, --expired the expired ones (for
    /// the weekly review).
    List {
        #[arg(long, conflicts_with = "expired")]
        all: bool,
        #[arg(long)]
        expired: bool,
    },
    /// One card with payload and answers.
    Show { id: String },
    /// Answer a card: ja (the core carries out exactly its payload), nein [Grund: unwichtig,
    /// falsch verstanden, mache ich selbst, nicht jetzt], anders <was anders sein soll>.
    Answer {
        id: String,
        /// ja, nein or anders.
        answer: String,
        /// The reason (nein) or the change (anders).
        rest: Vec<String>,
    },
    /// Take an answer back: the card is open again; what its Ja did is turned back where that
    /// is safe (runway fields, cockpit files nobody changed since). --before: how a runway task
    /// was, for a card older than the core's picture of it (JSON, e.g. '{"due":"2026-12-04"}').
    Undo {
        id: String,
        #[arg(long, value_name = "JSON")]
        before: Option<String>,
    },
    /// Per kind and agent: laid down, Ja, Nein, Anders, expired, open.
    Stats,
    /// Put the stack on the stage.
    Open,
    /// Take the stack off the stage.
    Close,
    /// Start the morning run now (as archentic-morning.timer does).
    Morning,
}

#[derive(Subcommand)]
enum StageCmd {
    /// Pick choice number N (1-based, as shown) like a click; then follow the turn it starts
    /// („Ich nehme Nummer N: …“) and print the answer.
    Choose {
        /// The number of the choice, 1 = the first.
        n: u32,
        /// The choice card (default: the only one on the stage).
        card_id: Option<String>,
        /// Do not wait for the answer of the turn.
        #[arg(long)]
        no_wait: bool,
        /// Give up waiting for the answer after this many seconds.
        #[arg(long, default_value_t = 180.0, value_name = "SECS")]
        timeout: f64,
    },
    /// Empty the stage (like the close button).
    Clear,
    /// Answer the card of the Mappe on the stage like a click: ja, nein [Grund], anders <was>.
    Answer { answer: String, rest: Vec<String> },
}

#[derive(Clone, Copy, ValueEnum)]
enum YesNo {
    #[value(alias = "ja", alias = "j", alias = "y")]
    Yes,
    #[value(alias = "nein", alias = "n")]
    No,
}

#[derive(Clone, Copy, ValueEnum)]
enum TalkArg {
    Start,
    Stop,
}

/// The instance a command talks to: the test instance for `--test` and for `check` without
/// `--live`, else the production instance (as before Stufe 0).
fn choose_instance(cli: &Cli) -> Result<Instance> {
    let check_live = matches!(
        cli.cmd,
        Cmd::Check { live: true, .. }
            | Cmd::Tempo {
                bench: true,
                live: true,
                ..
            }
    );
    if cli.test && check_live {
        anyhow::bail!("--test and --live contradict each other");
    }
    let test = match cli.cmd {
        Cmd::Check { live, .. } => !live,
        // the bench targets the test instance like `check`
        Cmd::Tempo {
            bench: true, live, ..
        } => !live,
        _ => cli.test,
    };
    if test {
        // --ws / --socket still name the core (then of the test instance)
        let endpoint = match (&cli.ws, &cli.socket) {
            (Some(u), _) if u.is_empty() => Some(Endpoint::Ws(instance::test_ws_url())),
            (Some(u), _) => Some(Endpoint::Ws(u.clone())),
            (None, Some(p)) => Some(Endpoint::Unix(p.clone())),
            (None, None) => None,
        };
        let inst = Instance::test(endpoint);
        if instance::is_live_endpoint(&inst.endpoint) {
            anyhow::bail!(
                "{} is the production core, not the test instance; use --live for that",
                inst.endpoint
            );
        }
        Ok(inst)
    } else {
        Ok(Instance::live(conn::choose_endpoint(
            cli.ws.as_deref(),
            cli.socket.clone(),
            std::env::var("ARCHENTIC_CORE").ok(),
        )))
    }
}

/// Whether the command prints JSON (or nothing) on stdout: the `[test]` line then goes to stderr.
fn quiet_stdout(cmd: &Cmd) -> bool {
    match cmd {
        Cmd::Status { json }
        | Cmd::Ask { json, .. }
        | Cmd::Watch { json }
        | Cmd::Modules { json, .. }
        | Cmd::Timings { json, .. }
        | Cmd::Tempo { json, .. }
        | Cmd::Stage { json, .. }
        | Cmd::Requests { json, .. }
        | Cmd::Limits { json, .. }
        | Cmd::Memory { json, .. }
        | Cmd::Persona { json, .. }
        | Cmd::Dream { json, .. }
        | Cmd::Session { json, .. }
        | Cmd::Mappe { json, .. }
        | Cmd::Brain { json, .. }
        | Cmd::Guard { json, .. } => *json,
        Cmd::Talk { .. } | Cmd::Shield { .. } => true,
        Cmd::Confirm { .. } | Cmd::Notices { .. } | Cmd::Check { .. } => false,
    }
}

fn main() -> ExitCode {
    // step 8d: Claude Code's hook runs before everything else and never fails
    let args: Vec<String> = std::env::args().collect();
    // r6: a shielded search prints nothing of its own but the trailer, needs no core
    if args.get(1).map(String::as_str) == Some("shield") {
        return match archyctl::shield::command_of(&args[2..]) {
            Some(cmd) => ExitCode::from(archyctl::shield::run(&cmd)),
            None => {
                eprintln!("usage: archyctl shield -- '<command>'");
                ExitCode::from(2)
            }
        };
    }
    if let Some(agent) = guard::hook_agent(&args) {
        return guard::run_hook(&agent);
    }
    let cli = Cli::parse();
    let instance = match choose_instance(&cli) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("archyctl: {e:#}");
            return ExitCode::from(2);
        }
    };
    if instance.is_test() {
        // the reset must know the production folders as the environment named them
        instance::remember_protected_dirs();
        // SAFETY: no other thread exists yet (the runtime is built below).
        unsafe { instance.apply_to_process() };
    }
    if instance.is_test() || instance::test_from_env() {
        // never mix up where one speaks
        if quiet_stdout(&cli.cmd) {
            eprintln!("[test]");
        } else {
            println!("[test]");
        }
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("archyctl: cannot start the runtime: {e}");
            return ExitCode::from(2);
        }
    };
    runtime.block_on(run(cli, instance))
}

async fn run(cli: Cli, instance: Instance) -> ExitCode {
    let endpoint = instance.endpoint.clone();
    let result = match cli.cmd {
        Cmd::Status { json } => status(&endpoint, json).await,
        Cmd::Shield { command } => {
            let code =
                archyctl::shield::command_of(&command).map_or(2, |cmd| archyctl::shield::run(&cmd));
            return ExitCode::from(code);
        }
        Cmd::Ask {
            text,
            json,
            timeout,
        } => ask(&endpoint, &text.join(" "), json, timeout).await,
        Cmd::Watch { json } => watch(&endpoint, json).await,
        Cmd::Talk { action } => talk(&endpoint, action).await,
        Cmd::Confirm { answer, confirm_id } => {
            confirm(&endpoint, matches!(answer, YesNo::Yes), confirm_id).await
        }
        Cmd::Modules { dir, costly, json } => show_modules(&endpoint, dir, costly, json).await,
        Cmd::Timings { n, json } => show_timings(n, json),
        Cmd::Tempo {
            n,
            json,
            context,
            bench,
            label,
            live: _,
            keep,
            keep_state,
            dir,
        } => {
            if bench {
                tempo_bench(&instance, dir, label, keep, keep_state, json).await
            } else if context {
                show_tempo_context(&instance, json).await
            } else {
                show_tempo(&instance, n, json)
            }
        }
        Cmd::Stage { json, action } => stage_cmd(&endpoint, json, action).await,
        Cmd::Requests { all, id, json } => show_requests(&endpoint, all, id, json).await,
        Cmd::Limits { since, json } => show_limits(since, json),
        Cmd::Notices { n } => show_notices(n),
        Cmd::Memory { topic, json } => {
            // step 8: with a cockpit the topic files are in its memory/archy/
            let b = brain::current();
            if json {
                let entries = personal::memory_entries_in(&b.memory_dir(), topic.as_deref());
                println!("{}", serde_json::Value::Array(entries));
            } else {
                println!(
                    "{}",
                    personal::memory_text_in(&b.memory_dir(), &b.lessons_path(), topic.as_deref())
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Persona { name, to, .. } if name.as_deref() == Some("migrate") => {
            match personal::migrate(to.as_deref()) {
                Ok(text) => {
                    println!("{text}");
                    Ok(ExitCode::SUCCESS)
                }
                Err(e) => {
                    eprintln!("archyctl: {e:#}");
                    Ok(ExitCode::from(1))
                }
            }
        }
        Cmd::Persona { name, json, .. } => persona_cmd(&endpoint, name, json).await,
        Cmd::Dream { now, since, json } => dream(&endpoint, now, since, json).await,
        Cmd::Session { action, json } => session_cmd(&endpoint, action, json).await,
        Cmd::Mappe { json, action } => match action {
            None => mappe::list(false, false, json),
            Some(MappeCmd::List { all, expired }) => mappe::list(all, expired, json),
            Some(MappeCmd::Show { id }) => mappe::show(&id, json),
            Some(MappeCmd::Stats) => mappe::stats(json),
            Some(MappeCmd::Undo { id, before }) => mappe::undo(&endpoint, id, before, json).await,
            Some(MappeCmd::Answer { id, answer, rest }) => match mappe::parse_answer(&answer) {
                Ok(a) => mappe::answer(&endpoint, id, a, rest, false, json).await,
                Err(e) => Err(e),
            },
            Some(MappeCmd::Open) => {
                mappe::command(&endpoint, protocol::MappeAction::Open, json).await
            }
            Some(MappeCmd::Close) => {
                mappe::command(&endpoint, protocol::MappeAction::Close, json).await
            }
            Some(MappeCmd::Morning) => {
                mappe::command(&endpoint, protocol::MappeAction::Morning, json).await
            }
        },
        Cmd::Brain { json, action } => match action {
            None => brain::show(json),
            Some(BrainAction::Export { cockpit: None }) => brain::export(json),
            Some(BrainAction::Export { cockpit: Some(dir) }) => {
                guard::export_cockpit(Some(dir), json)
            }
            Some(BrainAction::Move { target }) => brain::move_to(&target),
        },
        Cmd::Guard {
            hook: _,
            json,
            action,
        } => match action {
            None | Some(GuardCmd::Rules) => guard::show_rules(json),
            Some(GuardCmd::Log { since, n }) => guard::show_log(since, n, json),
            Some(GuardCmd::InstallHook { cockpit, print }) => {
                guard::install_hook(cockpit, print, json)
            }
            Some(GuardCmd::Review { since, cards, min }) => {
                if cards {
                    guard::review_cards(since, min, json)
                } else {
                    guard::show_review(since, json)
                }
            }
            Some(GuardCmd::Device { cards }) => guard::device(cards, json),
        },
        Cmd::Check {
            ids,
            all,
            runs,
            dir,
            audio,
            play,
            manual,
            live: _,
            keep,
            keep_state,
        } => {
            let opts = CheckOpts {
                runs: runs.max(1),
                audio,
                play,
                manual,
                keep,
                keep_state,
                record: true,
            };
            check(&instance, ids, all, dir, opts).await
        }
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

async fn request_status(conn: &mut Conn) -> Result<protocol::Envelope> {
    conn.send(Event::StatusRequest {})?;
    let wait = async {
        while let Some(env) = conn.recv().await {
            if matches!(env.event, Event::Status { .. }) {
                return Some(env);
            }
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .context("no status reply from the core within 5 s")?
        .context("the core closed the connection")
}

async fn status(endpoint: &Endpoint, json: bool) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    let env = request_status(&mut conn).await?;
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

/// `archyctl session …`.
#[derive(Subcommand, Debug)]
enum SessionCmd {
    /// Start fresh now: the old session writes its handover note, the next turn begins in a
    /// new session.
    Fresh,
    /// Keep the conversation in this session (the core does not start fresh by itself) for
    /// this many days, 0 to 7 (0 = no longer put off).
    Keep { days: u32 },
}

/// `archyctl session`: send `session_command`, print the reply.
async fn session_cmd(endpoint: &Endpoint, cmd: Option<SessionCmd>, json: bool) -> Result<ExitCode> {
    let (action, days) = match cmd {
        None => (protocol::SessionAction::Show, None),
        Some(SessionCmd::Fresh) => (protocol::SessionAction::Fresh, None),
        Some(SessionCmd::Keep { days }) => (protocol::SessionAction::Keep, Some(days)),
    };
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    conn.send(Event::SessionCommand { action, days })?;
    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(env) = conn.recv().await {
            match &env.event {
                Event::SessionReply { .. } => return Ok(env),
                Event::Error {
                    turn_id: None,
                    message,
                } => anyhow::bail!("{message}"),
                _ => {}
            }
        }
        anyhow::bail!("the core closed the connection")
    })
    .await
    .map_err(|_| anyhow::anyhow!("no session_reply within 5 s (core too old for step 7b?)"))??;
    let Event::SessionReply {
        ok,
        message,
        session,
    } = &reply.event
    else {
        unreachable!("matched above");
    };
    if json {
        println!("{}", reply.to_json());
    } else {
        if !message.is_empty() {
            println!("{message}");
        }
        println!("{}", format::session_text(session));
    }
    Ok(if *ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// How long `archyctl dream` waits for `dream_reply` (the core reads the day first).
const DREAM_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// `archyctl dream`: send `dream_start`, print the reply. Not starting because nothing happened
/// is a success (the timer runs it every night).
async fn dream(
    endpoint: &Endpoint,
    force: bool,
    since: Option<String>,
    json: bool,
) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    conn.send(Event::DreamStart { since, force })?;
    let reply = tokio::time::timeout(DREAM_REPLY_TIMEOUT, async {
        while let Some(env) = conn.recv().await {
            match &env.event {
                Event::DreamReply { .. } => return Ok(env),
                Event::Error {
                    turn_id: None,
                    message,
                } => anyhow::bail!("{message}"),
                _ => {}
            }
        }
        anyhow::bail!("the core closed the connection")
    })
    .await
    .map_err(|_| {
        anyhow::anyhow!(
            "no dream_reply within {} s (core too old for step 7?)",
            DREAM_REPLY_TIMEOUT.as_secs()
        )
    })??;
    if json {
        println!("{}", reply.to_json());
    } else if let Event::DreamReply {
        started,
        turn_id,
        message,
    } = &reply.event
    {
        match turn_id {
            Some(t) if *started => println!("{message} (Runde {})", &t[..t.len().min(8)]),
            _ => println!("{message}"),
        }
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
    let interactive = std::io::stdin().is_terminal();
    let opts = TurnOptions {
        source: Source::Text,
        timeout: timeout.filter(|t| *t > 0.0).map(Duration::from_secs_f64),
        confirm: if interactive {
            ConfirmPolicy::Ask
        } else {
            ConfirmPolicy::Leave
        },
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
            Progress::Confirm(c) if !json => {
                if printed {
                    let _ = writeln!(out);
                    printed = false;
                }
                eprintln!("Agent Archy fragt: {}", c.question);
                if let Some(d) = c.detail.as_deref().filter(|d| !d.trim().is_empty()) {
                    eprintln!("{}", dim(&format!("  {}", format::short(d, 300))));
                }
                if !interactive {
                    eprintln!(
                        "{}",
                        dim(&format!(
                            "  answer with: archyctl confirm yes|no {}",
                            c.confirm_id
                        ))
                    );
                }
            }
            Progress::ConfirmResolved(c) if !json => {
                let how = match c.via.as_deref() {
                    Some("timeout") => " (keine Antwort)",
                    Some("click") => " (in der Leiste)",
                    Some("voice") => " (gesprochen)",
                    _ => "",
                };
                let what = if c.allowed == Some(true) {
                    "erlaubt"
                } else {
                    "nicht erlaubt"
                };
                eprintln!("{}", dim(&format!("→ {what}{how}")));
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

/// `archyctl persona [name]`: list, or switch through the core.
async fn persona_cmd(endpoint: &Endpoint, name: Option<String>, json: bool) -> Result<ExitCode> {
    let dir = personal::config_dir();
    let name = name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    if json && name.is_none() {
        // the active one from the core if it runs, else from persona.toml
        let active = match Conn::connect(endpoint, "archyctl").await {
            Ok(mut conn) => personal::active_persona(&mut conn)
                .await
                .ok()
                .flatten()
                .map(|a| a.id),
            Err(_) => None,
        }
        .or_else(|| personal::active_from_file(&dir));
        println!(
            "{}",
            personal::personas_json(&personal::personas(), active.as_deref())
        );
        return Ok(ExitCode::SUCCESS);
    }
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    match name {
        None => {
            let active = personal::active_persona(&mut conn).await?;
            println!(
                "{}",
                personal::personas_text(&personal::personas(), active.as_ref())
            );
            Ok(ExitCode::SUCCESS)
        }
        Some(name) => match personal::switch(&mut conn, name).await {
            Ok(p) => {
                println!("active: {} ({})", p.name, p.id);
                Ok(ExitCode::SUCCESS)
            }
            Err(e) => {
                eprintln!("archyctl: {e:#}");
                Ok(ExitCode::from(1))
            }
        },
    }
}

/// `archyctl stage [--json] [choose N [card] | clear]`.
async fn stage_cmd(endpoint: &Endpoint, json: bool, action: Option<StageCmd>) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    let (cards, seq) = stage::current(&mut conn).await?;
    let print = |cards: Vec<protocol::Card>, seq: u64| {
        if json {
            println!(
                "{}",
                protocol::Envelope::new(Event::Stage { cards, seq }).to_json()
            );
        } else {
            println!("{}", stage::stage_text(&cards, seq));
        }
    };
    match action {
        None => {
            print(cards, seq);
            Ok(ExitCode::SUCCESS)
        }
        Some(StageCmd::Clear) => {
            if cards.is_empty() {
                print(cards, seq);
                return Ok(ExitCode::SUCCESS);
            }
            conn.send(Event::StageDismiss {})?;
            let (cards, seq) =
                stage::wait_for(&mut conn, Duration::from_secs(3), |c| c.is_empty()).await?;
            print(cards, seq);
            Ok(ExitCode::SUCCESS)
        }
        Some(StageCmd::Answer { answer, rest }) => {
            let id = match mappe::shown_id(&cards) {
                Ok(id) => id,
                Err(e) => {
                    eprintln!("archyctl: {e:#}");
                    return Ok(ExitCode::from(1));
                }
            };
            drop(conn);
            let a = mappe::parse_answer(&answer)?;
            mappe::answer(endpoint, id, a, rest, true, json).await
        }
        Some(StageCmd::Choose {
            n,
            card_id,
            no_wait,
            timeout,
        }) => {
            let (card_id, index) = match stage::pick_choice(&cards, n, card_id.as_deref()) {
                Ok(x) => x,
                Err(e) => {
                    eprintln!("archyctl: {e:#}");
                    return Ok(ExitCode::from(1));
                }
            };
            conn.send(Event::StageChoose {
                card_id: card_id.clone(),
                index,
            })?;
            let (cards, seq) = stage::wait_for(&mut conn, Duration::from_secs(3), |c| {
                c.iter()
                    .any(|c| c.card_id == card_id && c.chosen == Some(index))
            })
            .await?;
            if no_wait {
                print(cards, seq);
                return Ok(ExitCode::SUCCESS);
            }
            if !json {
                eprintln!("{}", dim(&stage::stage_text(&cards, seq)));
            }
            follow_choice_turn(
                &mut conn,
                n,
                json,
                Duration::from_secs_f64(timeout.max(1.0)),
            )
            .await
        }
    }
}

/// Print the turn a choice started („Ich nehme Nummer N …“) until `done`.
async fn follow_choice_turn(
    conn: &mut Conn,
    n: u32,
    json: bool,
    timeout: Duration,
) -> Result<ExitCode> {
    let prefix = format!("Ich nehme Nummer {n}");
    let mut turn: Option<String> = None;
    let mut printed = false;
    let mut failed = false;
    let follow = async {
        while let Some(env) = conn.recv().await {
            let ours = |t: &str| turn.as_deref() == Some(t);
            match &env.event {
                Event::Understood { turn_id, text, .. }
                    if turn.is_none() && text.starts_with(&prefix) =>
                {
                    turn = Some(turn_id.clone());
                    if !json {
                        eprintln!("{}", dim(&format!("» {text}")));
                    }
                }
                _ if turn.is_none() => continue,
                Event::Say { turn_id, text } if ours(turn_id) && !json => {
                    print!("{text}");
                    let _ = std::io::stdout().flush();
                    printed = true;
                }
                Event::Working { turn_id, what } if ours(turn_id) && !json => {
                    if printed {
                        println!();
                        printed = false;
                    }
                    eprintln!("{}", dim(&format!("… {what}")));
                }
                Event::ConfirmRequest {
                    confirm_id,
                    turn_id: Some(t),
                    question,
                    ..
                } if ours(t) && !json => {
                    eprintln!("Agent Archy fragt: {question}");
                    eprintln!(
                        "{}",
                        dim(&format!(
                            "  answer with: archyctl confirm yes|no {confirm_id}"
                        ))
                    );
                }
                Event::Error {
                    turn_id: Some(t),
                    message,
                } if ours(t) => {
                    failed = true;
                    eprintln!("archyctl: error: {message}");
                }
                Event::Done {
                    turn_id,
                    text,
                    cancelled,
                    ..
                } if ours(turn_id) => {
                    if json {
                        println!("{}", env.to_json());
                    } else if printed {
                        println!();
                    } else if !text.is_empty() {
                        println!("{text}");
                    }
                    if *cancelled {
                        eprintln!("archyctl: the turn was cancelled");
                    }
                    return Some(*cancelled || failed);
                }
                _ => {}
            }
            if json && turn.is_some() {
                println!("{}", env.to_json());
            }
        }
        None
    };
    match tokio::time::timeout(timeout, follow).await {
        Ok(Some(false)) => Ok(ExitCode::SUCCESS),
        Ok(Some(true)) => Ok(ExitCode::from(1)),
        Ok(None) => {
            eprintln!("archyctl: connection to the core closed");
            Ok(ExitCode::from(1))
        }
        Err(_) => {
            eprintln!(
                "archyctl: no answer within {} s (the choice is made)",
                timeout.as_secs()
            );
            Ok(ExitCode::from(1))
        }
    }
}

/// `archyctl confirm yes|no [id]`: answer a confirmation and wait for the core to settle it.
async fn confirm(endpoint: &Endpoint, allow: bool, wanted: Option<String>) -> Result<ExitCode> {
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    let env = request_status(&mut conn).await?;
    let open = match env.event {
        Event::Status { open_confirms, .. } => open_confirms,
        _ => Vec::new(),
    };
    let (confirm_id, question) = match pick_confirm(&open, wanted.as_deref()) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("archyctl: {msg}");
            return Ok(ExitCode::from(1));
        }
    };
    conn.send(Event::ConfirmAnswer {
        confirm_id: confirm_id.clone(),
        allow,
    })?;
    let wait = async {
        while let Some(env) = conn.recv().await {
            if let Event::ConfirmResolved {
                confirm_id: id,
                allow,
                via,
            } = env.event
                && id == confirm_id
            {
                return Some((allow, via));
            }
        }
        None
    };
    match tokio::time::timeout(Duration::from_secs(3), wait).await {
        Ok(Some((allowed, via))) => {
            println!(
                "{} — {}{}",
                question.as_deref().unwrap_or(&confirm_id),
                if allowed { "erlaubt" } else { "nicht erlaubt" },
                if via == "cli" {
                    String::new()
                } else {
                    format!(" (schon entschieden: {via})")
                }
            );
            Ok(ExitCode::SUCCESS)
        }
        _ => {
            eprintln!(
                "archyctl: the core did not settle confirmation {confirm_id} within 3 s \
                 (unknown or already settled?)"
            );
            Ok(ExitCode::from(1))
        }
    }
}

/// Which confirmation `archyctl confirm` answers: the given id (exact, or the only open one
/// starting with it), else the only open one. Returns the id and, if known, the question.
fn pick_confirm(
    open: &[protocol::OpenConfirm],
    wanted: Option<&str>,
) -> std::result::Result<(String, Option<String>), String> {
    let list = |v: &[&protocol::OpenConfirm]| {
        v.iter()
            .map(|c| format!("  {}  {}", c.confirm_id, c.question))
            .collect::<Vec<_>>()
            .join("\n")
    };
    match wanted.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) => {
            let hits: Vec<&protocol::OpenConfirm> = open
                .iter()
                .filter(|c| c.confirm_id.starts_with(w))
                .collect();
            if let Some(c) = hits.iter().find(|c| c.confirm_id == w) {
                return Ok((c.confirm_id.clone(), Some(c.question.clone())));
            }
            match hits.as_slice() {
                [c] => Ok((c.confirm_id.clone(), Some(c.question.clone()))),
                [] => Ok((w.to_string(), None)),
                many => Err(format!(
                    "{w} matches several open confirmations:\n{}",
                    list(many)
                )),
            }
        }
        None => match open {
            [c] => Ok((c.confirm_id.clone(), Some(c.question.clone()))),
            [] => Err("no confirmation is open".into()),
            many => Err(format!(
                "{} confirmations are open, name one:\n{}",
                many.len(),
                list(&many.iter().collect::<Vec<_>>())
            )),
        },
    }
}

/// `archyctl modules`: the manifests with the result of their checks (run in parallel) and,
/// if the core is reachable, whether it has the module connected.
async fn show_modules(
    endpoint: &Endpoint,
    dir: Option<PathBuf>,
    costly: bool,
    json: bool,
) -> Result<ExitCode> {
    let dir = dir.unwrap_or_else(modules::default_modules_dir);
    let all = modules::load_dir(&dir)?;
    let checks = all.iter().map(|(_, m)| {
        let spec = m.as_ref().ok().and_then(|m| m.check.clone());
        async move { modules::run_check(spec.as_ref(), costly).await }
    });
    let states = futures_util::future::join_all(checks).await;
    // the core's view: connected clients (`module:<name>` for capabilities it uses)
    let clients: Option<Vec<String>> = tokio::time::timeout(Duration::from_secs(3), async {
        let mut conn = Conn::connect(endpoint, "archyctl").await.ok()?;
        match request_status(&mut conn).await.ok()?.event {
            Event::Status { clients, .. } => Some(clients),
            _ => None,
        }
    })
    .await
    .unwrap_or_default();
    let connected = |name: &str| {
        clients.as_ref().map(|c| {
            c.iter()
                .any(|x| x == name || *x == format!("module:{name}"))
        })
    };
    let mut failed = 0;
    if json {
        let rows: Vec<serde_json::Value> = all
            .iter()
            .zip(&states)
            .map(|((p, m), st)| match m {
                Ok(m) => serde_json::json!({
                    "file": p.display().to_string(),
                    "name": m.name,
                    "kind": m.kind,
                    "unit": m.unit,
                    "check": st,
                    "connected": connected(&m.name),
                    "tools": m.tools.iter().map(|t| serde_json::json!({
                        "name": t.name, "risk": t.risk(), "description": t.description,
                    })).collect::<Vec<_>>(),
                }),
                Err(e) => serde_json::json!({
                    "file": p.display().to_string(),
                    "error": format!("{e:#}"),
                }),
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else if all.is_empty() {
        println!("no manifests in {}", dir.display());
    } else {
        for ((p, m), st) in all.iter().zip(&states) {
            match m {
                Ok(m) => {
                    if matches!(st, modules::CheckState::Failed(_)) {
                        failed += 1;
                    }
                    let conn_note = match connected(&m.name) {
                        Some(true) => ", connected to the core",
                        _ => "",
                    };
                    println!("{:<16} {:<11} {}{conn_note}", m.name, m.kind, st.label());
                    if !m.tools.is_empty() {
                        println!("{}", dim(&format!("  tools: {}", modules::tools_line(m))));
                    }
                }
                Err(e) => {
                    failed += 1;
                    println!(
                        "{:<16} {:<11} INVALID manifest: {e:#}",
                        p.file_stem().and_then(|s| s.to_str()).unwrap_or("?"),
                        "?"
                    );
                }
            }
        }
        if clients.is_none() {
            eprintln!("{}", dim("(core not reachable: connections not shown)"));
        }
    }
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// `archyctl talk start|stop`: bound to the talk key, so it must be quick. Sends `hello` and
/// `talk` without waiting for `welcome`.
async fn talk(endpoint: &Endpoint, action: TalkArg) -> Result<ExitCode> {
    let action = match action {
        TalkArg::Start => TalkAction::Start,
        TalkArg::Stop => TalkAction::Stop,
    };
    if let Err(e) = conn::send_and_close(endpoint, "archyctl", vec![Event::Talk { action }]).await {
        // Bound to a key: nobody sees this error. Tell the person on the desktop (on the press
        // only, one notice is enough).
        if action == TalkAction::Start {
            notify_unreachable();
        }
        return Err(e);
    }
    Ok(ExitCode::SUCCESS)
}

/// Desktop notice that the core is not reachable (best effort, without waiting).
fn notify_unreachable() {
    let _ = std::process::Command::new("notify-send")
        .args([
            "--app-name=Agent Archy",
            "--urgency=normal",
            "--expire-time=6000",
            "Agent Archy",
            "Ich bin gerade nicht erreichbar: der Kern läuft nicht.",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// The runs of the background and dream lanes, if the core answers within a moment (none
/// when it does not run).
async fn lane_runs(endpoint: &Endpoint) -> Vec<protocol::LaneRunInfo> {
    let ask = async {
        let mut conn = Conn::connect(endpoint, "archyctl").await.ok()?;
        match request_status(&mut conn).await.ok()?.event {
            Event::Status { lane_runs, .. } => Some(lane_runs),
            _ => None,
        }
    };
    tokio::time::timeout(Duration::from_secs(3), ask)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

async fn show_requests(
    endpoint: &Endpoint,
    all: bool,
    id: Option<String>,
    json: bool,
) -> Result<ExitCode> {
    let dir = agenda::requests_dir();
    if json {
        let mut list = agenda::requests_json(&dir)?;
        if let Some(id) = id.as_deref().map(str::trim) {
            list.retain(|r| r["id"].as_str() == Some(id));
        } else if !all {
            list.retain(|r| matches!(r["state"].as_str(), Some("open" | "waiting") | None));
        }
        agenda::add_runs(&mut list, &lane_runs(endpoint).await);
        println!("{}", serde_json::Value::Array(list));
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(id) = id {
        let id = id.trim();
        anyhow::ensure!(
            id.strip_prefix('r')
                .is_some_and(|n| n.parse::<u64>().is_ok()),
            "request ids look like r12"
        );
        let path = dir.join(format!("{id}.md"));
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        print!("{text}");
        return Ok(ExitCode::SUCCESS);
    }
    let heads = agenda::read_requests(&dir)?;
    let table = agenda::requests_table(&heads, all);
    if table.is_empty() {
        println!(
            "no {}requests in {}",
            if all { "" } else { "open " },
            dir.display()
        );
    } else {
        print!("{table}");
    }
    print!("{}", agenda::runs_table(&lane_runs(endpoint).await, &heads));
    Ok(ExitCode::SUCCESS)
}

fn show_limits(since: Option<String>, json: bool) -> Result<ExitCode> {
    let path = limits::limits_path();
    let since = since
        .as_deref()
        .map(|s| limits::parse_since(s, chrono::Local::now()))
        .transpose()?;
    let entries = limits::read(&path, since)?;
    if json {
        println!("{}", limits::json(&path, since, entries));
        return Ok(ExitCode::SUCCESS);
    }
    if entries.is_empty() {
        println!(
            "no limit was hit{} ({})",
            since
                .map(|t| format!(" since {}", t.format("%Y-%m-%d %H:%M")))
                .unwrap_or_default(),
            path.display()
        );
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", limits::table(&limits::summarize(&entries)));
    Ok(ExitCode::SUCCESS)
}

fn show_notices(n: usize) -> Result<ExitCode> {
    let notices = agenda::read_notices(&agenda::notices_path())?;
    print!("{}", agenda::notices_table(&notices, n));
    Ok(ExitCode::SUCCESS)
}

fn show_timings(n: usize, json: bool) -> Result<ExitCode> {
    let path = timings::timings_path();
    let (records, skipped) = timings::read_last(&path, n)?;
    if json {
        let report = timings::JsonReport {
            path: path.display().to_string(),
            turns: &records,
            stats: timings::stats(&records),
            skipped,
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(ExitCode::SUCCESS);
    }
    if records.is_empty() {
        println!("no spoken turns in {}", path.display());
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", timings::table(&records));
    if skipped > 0 {
        eprintln!(
            "{}",
            dim(&format!(
                "{skipped} unreadable line(s) in {}",
                path.display()
            ))
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Results of one ask over all runs, for the summary.
struct AskStats {
    label: String,
    passes: u32,
    runs: u32,
    first: Vec<u64>,
    total: Vec<u64>,
    /// Spoken checks: release → first text / first sound.
    release_first: Vec<u64>,
    release_sound: Vec<u64>,
}

struct CheckOpts {
    runs: u32,
    audio: bool,
    play: bool,
    /// Run `manual` asks too.
    manual: bool,
    /// Leave the test instance running.
    keep: bool,
    /// Do not reset the test instance.
    keep_state: bool,
    /// Append the results to checks.jsonl (not for the tempo bench).
    record: bool,
}

/// One ask of a check run, for the tempo bench.
struct AskResult {
    /// `tempo#3`
    label: String,
    text: String,
    pass: bool,
    outcome: TurnOutcome,
}

/// After `done` of a spoken check, how long to wait for `timed` (the core sends it at the
/// latest 30 s after `done`). `ARCHYCTL_TIMED_GRACE_MS` shortens it for tests.
fn timed_grace() -> Duration {
    std::env::var("ARCHYCTL_TIMED_GRACE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(35))
}

fn median(v: &[u64]) -> Option<u64> {
    let mut s = v.to_vec();
    s.sort_unstable();
    (!s.is_empty()).then(|| s[s.len() / 2])
}

/// The test instance as `archyctl check` found and left it.
struct TestRun {
    systemctl: instance::Systemctl,
    /// This run started it (it did not run before): stopped again afterwards unless --keep.
    started_here: bool,
}

/// Get the test instance ready for a check run: reset it (stopped, unless --keep-state), start
/// it, wait until core, thinker, audio and the modules are connected.
async fn prepare_test_instance(inst: &Instance, opts: &CheckOpts) -> Result<TestRun> {
    let systemctl = instance::Systemctl::from_env();
    let target = inst.target.as_str();
    let was_active = systemctl
        .is_active(target)
        .await
        .context("cannot ask systemd whether the test instance runs")?;
    let mut run = TestRun {
        systemctl,
        started_here: false,
    };
    if !opts.keep_state {
        if was_active {
            println!("test instance: stopping {target} for the reset");
            run.systemctl.stop(target).await?;
        }
        let sources = instance::Sources::of_repo(instance::find_repo());
        for line in instance::reset(inst, &sources)? {
            println!("test instance: reset {line}");
        }
    } else {
        println!("test instance: state kept (--keep-state)");
    }
    if !was_active || !opts.keep_state {
        println!("test instance: starting {target}");
        run.systemctl.start(target).await?;
        run.started_here = !was_active;
    }
    let mut clients = vec!["audio".to_string()];
    clients.extend(inst.expected_modules());
    let ready = tokio::select! {
        r = instance::wait_ready(&inst.endpoint, &clients, instance::ready_timeout()) => r,
        _ = tokio::signal::ctrl_c() => Err(anyhow::anyhow!("interrupted")),
    };
    match ready {
        Ok(r) => {
            println!(
                "test instance: ready after {:.1} s ({})",
                r.after.as_secs_f64(),
                inst.endpoint
            );
            if !r.missing.is_empty() {
                println!(
                    "test instance: WARNING: not connected: {} (checks that need them fail)",
                    r.missing.join(", ")
                );
            }
            Ok(run)
        }
        Err(e) => {
            finish_test_instance(inst, &run, opts.keep).await;
            Err(e.context("the test instance did not get ready"))
        }
    }
}

/// After the run: stop the test instance if this run started it (not with --keep).
async fn finish_test_instance(inst: &Instance, run: &TestRun, keep: bool) {
    if !run.started_here {
        println!("test instance: left running (it ran before)");
    } else if keep {
        println!("test instance: left running (--keep)");
    } else {
        match run.systemctl.stop(&inst.target).await {
            Ok(()) => println!("test instance: stopped {}", inst.target),
            Err(e) => eprintln!("archyctl: WARNING: cannot stop the test instance: {e:#}"),
        }
    }
}

async fn check(
    inst: &Instance,
    ids: Vec<String>,
    all: bool,
    dir: Option<PathBuf>,
    opts: CheckOpts,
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
    if opts.audio {
        let missing: Vec<String> = loaded
            .iter()
            .flat_map(|c| {
                c.asks
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.has_audio() && !a.skipped(opts.manual))
                    .map(move |(i, _)| c.audio_path(i + 1))
            })
            .filter(|p| !p.is_file())
            .map(|p| p.display().to_string())
            .collect();
        if !missing.is_empty() {
            anyhow::bail!(
                "spoken question(s) missing: {}\n\
                 create them with scripts/make-check-audio.sh --verify (needs the tts and stt services)",
                missing.join(", ")
            );
        }
    }
    run_on_instance(inst, &loaded, &opts)
        .await
        .map(|(code, _)| code)
}

/// Run the checks against the instance: the test instance is reset, started and stopped around
/// them; for the production instance it says so loudly.
async fn run_on_instance(
    inst: &Instance,
    loaded: &[Check],
    opts: &CheckOpts,
) -> Result<(ExitCode, Vec<AskResult>)> {
    if inst.is_test() {
        let test_run = prepare_test_instance(inst, opts).await?;
        let result = run_checks(inst, loaded, opts).await;
        finish_test_instance(inst, &test_run, opts.keep).await;
        result
    } else {
        println!(
            "[live] LIVE: running against the PRODUCTION instance ({}): the person's real \
             conversation, memory and settings",
            inst.endpoint
        );
        run_checks(inst, loaded, opts).await
    }
}

/// Run the loaded checks against `inst` (ready). Also returns every ask that ran.
async fn run_checks(
    inst: &Instance,
    loaded: &[Check],
    opts: &CheckOpts,
) -> Result<(ExitCode, Vec<AskResult>)> {
    let runs = opts.runs;
    let endpoint = &inst.endpoint;
    let snapshots = inst.snapshots();
    let results_path = checks::results_path();
    let mut conn = Conn::connect(endpoint, "archyctl").await?;
    // A second connection only for answering confirmation requests while a turn runs.
    let mut answers = Conn::connect(endpoint, "archyctl").await.ok();
    if opts.audio {
        // Without `audio` nobody handles listen_file and every ask would only time out.
        let env = request_status(&mut conn).await?;
        if let Event::Status { clients, .. } = &env.event
            && !clients.iter().any(|c| c == "audio")
        {
            anyhow::bail!(
                "the audio service is not connected to the core (clients: {}); \
                 check systemctl --user status archentic-audio",
                if clients.is_empty() {
                    "-".to_string()
                } else {
                    clients.join(", ")
                }
            );
        }
    }

    let mut stats: Vec<AskStats> = loaded
        .iter()
        .flat_map(|c| {
            c.asks.iter().enumerate().map(move |(i, a)| AskStats {
                label: format!("{}#{} {}", c.id, i + 1, format::short(&a.text, 40)),
                passes: 0,
                runs: 0,
                first: vec![],
                total: vec![],
                release_first: vec![],
                release_sound: vec![],
            })
        })
        .collect();
    let (mut passed, mut failed, mut skipped) = (0u32, 0u32, 0u32);
    let mut skipped_snapshots = 0u32;
    // `archyctl` inside setup/verify/restore talks to the same core
    let core = Some(endpoint.to_string());
    let mut cost = 0.0f64;
    let mut cost_known = true;
    let mut interrupted = false;
    let mut results: Vec<AskResult> = Vec::new();

    'runs: for run in 1..=runs {
        let mut k = 0;
        for c in loaded {
            let run_note = if runs > 1 {
                format!(" (run {run}/{runs})")
            } else {
                String::new()
            };
            println!("{} — {}{run_note}", c.id, c.title);
            if c.needs_snapshots && !snapshots {
                // R1: brings a file back from a snapshot; this instance takes none
                for (i, a) in c.asks.iter().enumerate() {
                    println!(
                        "  SKIP  {}#{}  needs snapshots (archyctl check --live)  {}",
                        c.id,
                        i + 1,
                        a.text
                    );
                    if run == 1 {
                        stats[k].label.push_str(" (needs snapshots)");
                    }
                    k += 1;
                    skipped_snapshots += 1;
                }
                continue;
            }
            // shared by the asks of this check file: setup remembers, restore puts back
            let scratch = checks::Scratch::new(&c.id, run)?;
            for (i, a) in c.asks.iter().enumerate() {
                if a.skipped(opts.manual) {
                    // a person tries it (archyctl check --manual runs it anyway)
                    println!("  SKIP  {}#{}  manual  {}", c.id, i + 1, a.text);
                    if run == 1 {
                        stats[k].label.push_str(" (manual)");
                    }
                    k += 1;
                    skipped += 1;
                    continue;
                }
                let spoken = opts.audio && a.has_audio();
                let audio_path = spoken.then(|| c.audio_path(i + 1));
                let turn_opts = TurnOptions {
                    source: c.source,
                    timeout: Some(Duration::from_millis(a.timeout_ms)),
                    audio: audio_path.as_ref().map(|p| AudioInput {
                        path: p.display().to_string(),
                        play: opts.play,
                    }),
                    timed_grace: timed_grace(),
                    ..Default::default()
                };
                let ask_env = checks::AskEnv::new(
                    &c.id,
                    i + 1,
                    c.dir(),
                    scratch.path().to_path_buf(),
                    core.clone(),
                )
                .with_instance(inst.clone());
                let ask_run =
                    checks::run_ask(&mut conn, &mut answers, a, &ask_env, &turn_opts).await;
                let failures = a.evaluate_run(&ask_run, spoken);
                let o: TurnOutcome = ask_run.outcome;
                let system = ask_run.system;
                if o.aborted || o.interrupted {
                    // Ctrl-C stops the whole run; the interrupted ask is not recorded, so it
                    // does not count as a failure in the statistics. The cleanup of a check
                    // with several asks may live in a later ask's restore (U3 removes cowsay
                    // after its second ask): run those too, so the system is as before.
                    eprintln!("archyctl: interrupted, stopping the check run");
                    for (j, later) in c.asks.iter().enumerate().skip(i + 1) {
                        let Some(cmd) = later
                            .restore
                            .as_ref()
                            .filter(|_| !later.skipped(opts.manual))
                        else {
                            continue;
                        };
                        eprintln!("archyctl: running the restore of {}#{}", c.id, j + 1);
                        let env = checks::AskEnv {
                            ask: j + 1,
                            ..ask_env.clone()
                        };
                        let r = checks::run_command(cmd, &env, None, checks::COMMAND_TIMEOUT).await;
                        if !r.ok() {
                            eprintln!(
                                "archyctl: WARNING: restore of {}#{} failed; the system may not \
                                 be as before",
                                c.id,
                                j + 1
                            );
                        }
                    }
                    interrupted = true;
                    break 'runs;
                }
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
                if a.no_turn {
                    // a step without a turn (step 7): no timings, no cost
                    println!(
                        "  {}  {}#{}  step  {}",
                        if pass { "PASS" } else { "FAIL" },
                        c.id,
                        i + 1,
                        a.text,
                    );
                } else {
                    if let Some(f) = o.first_text_ms() {
                        s.first.push(f);
                    }
                    s.total.push(o.total_ms());
                    if let Some(v) = &o.voice {
                        s.release_first.extend(v.to_first_text_ms);
                        s.release_sound.extend(v.to_first_sound_ms);
                    }
                    match o.cost_usd {
                        Some(x) => cost += x,
                        None => cost_known = false,
                    }
                }
                if !a.no_turn {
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
                }
                if spoken {
                    println!(
                        "        heard {:?} · {}",
                        o.understood.as_deref().unwrap_or("–"),
                        o.voice
                            .as_ref()
                            .map(|v| format!("from release: {}", format::voice_timings(v)))
                            .unwrap_or_else(|| "no voice timings".into())
                    );
                }
                if a.expect_text_before_tool && !a.no_turn {
                    println!("        {}", checks::text_before_tool_line(&o));
                }
                if let Some(line) = system.summary_line() {
                    println!("        {line}");
                }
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
                    local_first_tool_ms: o.local_first_tool_ms,
                    first_tool: o.first_tool.clone(),
                    tool_before_text: o.tool_before_text,
                    cost_usd: o.cost_usd,
                    turn_id: o.turn_id.clone(),
                    cancelled: o.cancelled,
                    audio: audio_path.as_ref().map(|p| p.display().to_string()),
                    understood: o.understood.clone().filter(|_| spoken),
                    similarity: o
                        .understood
                        .as_deref()
                        .filter(|_| spoken)
                        .map(|u| (checks::similarity(&a.text, u) * 1000.0).round() / 1000.0),
                    voice: o.voice.clone(),
                    system: (!system.is_empty()).then_some(system),
                };
                if opts.record
                    && let Err(e) = checks::append_record(&results_path, &rec)
                {
                    eprintln!("archyctl: cannot record result: {e:#}");
                }
                let lost = o
                    .errors
                    .iter()
                    .any(|e| e.contains("connection to the core closed"));
                results.push(AskResult {
                    label: format!("{}#{}", c.id, i + 1),
                    text: a.text.clone(),
                    pass,
                    outcome: o,
                });
                if lost {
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
            if opts.audio {
                println!(
                    "        from release: word {}  sound {}",
                    mmm(&s.release_first),
                    mmm(&s.release_sound)
                );
            }
        }
    }
    let mut skipped_note = String::new();
    if skipped > 0 {
        skipped_note.push_str(&format!(", {skipped} skipped (manual)"));
    }
    if skipped_snapshots > 0 {
        skipped_note.push_str(&format!(
            ", {skipped_snapshots} skipped (needs snapshots: --live)"
        ));
    }
    println!(
        "{} passed, {} failed{skipped_note} · cost {}{}{}",
        passed,
        failed,
        turn::fmt_cost(Some(cost)),
        if cost_known { "" } else { " (some unknown)" },
        if opts.record {
            format!(" · results in {}", results_path.display())
        } else {
            String::new()
        }
    );
    let code = if interrupted {
        ExitCode::from(130)
    } else if failed == 0 && (passed > 0 || skipped > 0 || skipped_snapshots > 0) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    };
    Ok((code, results))
}

/// `archyctl tempo`: the last turns with what came before the first word.
fn show_tempo(inst: &Instance, n: usize, json: bool) -> Result<ExitCode> {
    let path = inst.data_dir.join(archentic_core::store::TIMINGS_FILE);
    let (turns, skipped) = tempo::read_last(&path, n)?;
    if json {
        let report = tempo::JsonReport {
            path: path.display().to_string(),
            turns: &turns,
            summary: tempo::summary(&turns),
            skipped,
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(ExitCode::SUCCESS);
    }
    if turns.is_empty() {
        println!(
            "noch keine Runden mit Tempo-Messwerten in {} (der Denker liefert sie seit Tempo, Teil A)",
            path.display()
        );
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", tempo::table(&turns));
    if skipped > 0 {
        eprintln!(
            "{}",
            dim(&format!(
                "{skipped} unlesbare Zeile(n) in {}",
                path.display()
            ))
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `archyctl tempo --context`: what the context of the main session is made of.
async fn show_tempo_context(inst: &Instance, json: bool) -> Result<ExitCode> {
    let path = inst.data_dir.join(archentic_core::store::TIMINGS_FILE);
    let turns = tempo::read_last(&path, 0)
        .map(|(t, _)| t)
        .unwrap_or_default();
    let report = tempo_context::report(inst, &turns).await;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", tempo_context::text(&report));
    }
    Ok(ExitCode::SUCCESS)
}

/// `git describe` of the repository archyctl belongs to, if there is one.
fn repo_version() -> Option<String> {
    let repo = instance::find_repo()?;
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["describe", "--always", "--dirty"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `archyctl tempo --bench`: the questions of checks/tempo.toml against the instance (the test
/// instance by default, reset and started like `check`), recorded in tempo-bench.jsonl and
/// compared with the run before.
async fn tempo_bench(
    inst: &Instance,
    dir: Option<PathBuf>,
    label: Option<String>,
    keep: bool,
    keep_state: bool,
    json: bool,
) -> Result<ExitCode> {
    let dir = dir
        .or_else(checks::find_checks_dir)
        .context("no checks directory found (set ARCHENTIC_CHECKS or use --dir)")?;
    let check = Check::load(&checks::check_path(Some(&dir), tempo::BENCH_ID)?)?;
    let opts = CheckOpts {
        runs: 1,
        audio: false,
        play: false,
        manual: false,
        keep,
        keep_state,
        record: false,
    };
    let (code, asks) = run_on_instance(inst, std::slice::from_ref(&check), &opts).await?;
    let timings_path = inst.data_dir.join(archentic_core::store::TIMINGS_FILE);
    let turns = tempo::read_last(&timings_path, 0)
        .map(|(t, _)| t)
        .unwrap_or_default();
    let mut bench: Vec<tempo::BenchTurn> = asks
        .iter()
        .filter(|a| a.outcome.turn_id.is_some())
        .map(|a| tempo::BenchTurn {
            ask: a.label.clone(),
            text: a.text.clone(),
            turn_id: a.outcome.turn_id.clone(),
            first_text_ms: a.outcome.first_text_ms(),
            total_ms: a.outcome.total_ms(),
            cost_usd: a.outcome.cost_usd,
            ok: a.pass,
            tempo: None,
        })
        .collect();
    tempo::attach_tempo(&mut bench, &turns);
    let missing = bench.iter().filter(|b| b.tempo.is_none()).count();
    let mut run = tempo::BenchRun::new(
        inst.kind.as_str(),
        label,
        inst.is_test() && !keep_state,
        bench,
    );
    run.version = repo_version();
    let path = tempo::bench_path(&inst.data_dir);
    let previous = tempo::read_bench(&path).pop();
    if !run.turns.is_empty() {
        tempo::append_bench(&path, &run)?;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&run)?);
        return Ok(code);
    }
    println!();
    print!("{}", tempo::bench_text(&run));
    if missing > 0 {
        println!("{missing} Frage(n) ohne Tempo-Messwerte (Denker oder Kern vor Tempo, Teil A?)");
    }
    if let Some(before) = &previous {
        println!();
        print!("{}", tempo::compare(before, &run));
    }
    println!("Ergebnis in {}", path.display());
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::OpenConfirm;

    fn oc(id: &str) -> OpenConfirm {
        OpenConfirm {
            confirm_id: id.into(),
            turn_id: None,
            question: format!("Frage {id}"),
        }
    }

    #[test]
    fn picking_a_confirmation() {
        assert!(
            pick_confirm(&[], None)
                .unwrap_err()
                .contains("no confirmation")
        );
        assert_eq!(
            pick_confirm(&[oc("abc123")], None).unwrap(),
            ("abc123".into(), Some("Frage abc123".into()))
        );
        let two = [oc("abc123"), oc("abd999")];
        assert!(
            pick_confirm(&two, None)
                .unwrap_err()
                .contains("2 confirmations")
        );
        assert_eq!(pick_confirm(&two, Some("abd")).unwrap().0, "abd999");
        assert!(
            pick_confirm(&two, Some("ab"))
                .unwrap_err()
                .contains("several")
        );
        // unknown to status (older core): sent as given
        assert_eq!(
            pick_confirm(&[], Some("zzz")).unwrap(),
            ("zzz".into(), None)
        );
        // exact id wins over prefix ambiguity
        let nested = [oc("ab"), oc("abc")];
        assert_eq!(pick_confirm(&nested, Some("ab")).unwrap().0, "ab");
    }
}
