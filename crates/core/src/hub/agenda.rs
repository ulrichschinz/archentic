//! Step 7 inside the hub: requests and their timer, runs in the background and dream lanes, and
//! notices told with tact. The file formats and the rules themselves are in
//! [`crate::requests`] and [`crate::notices`]; this module wires them to the hub's state.
//!
//! Lanes: the person's turns run in the hub's main queue (`running`/`queue`). `background`
//! runs (requests Archy works on) and the `dream` run (the nightly look back) each have a slot
//! of their own here: up to `background_parallel` background runs at once (step 7b; at most one
//! per request), one dream; the rest waits in the lane's queue. They never block or cancel the
//! person's turns and are not cancelled by them; they are not spoken and send no
//! `understood`/`say`/`done` to the surfaces. Their tool calls go through the same guardian
//! with the lane's rules ([`lane_policy`]).
//!
//! Limits (step 7b): wherever a limit bites, [`Hub::record_limit`] writes it to `limits.jsonl`
//! and tells the surfaces (see [`crate::limits`]).

use std::{collections::HashSet, path::Path};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use protocol::{AudioPhase, Lane, NoticePriority};
use serde::{Deserialize, Serialize};

use super::*;
use crate::{
    clock::{Clock, SystemClock},
    lanes::{self, Floor, LanesConfig, LanesFile},
    limits::{self, LimitHit, Limits, Tell},
    notices::{self, NoticeAddArgs, NoticeQueue, NoticeRecord, Plan, QuietHours, TactState},
    requests::{
        self, RequestCloseArgs, RequestGetArgs, RequestOpenArgs, RequestState, RequestStore,
        RequestUpdateArgs, RequestsListArgs,
    },
    risk,
};

/// A spoken answer handed to `audio` counts as speech this long, until `audio` says it speaks
/// or is idle (the time between `done` and the first sound).
const SPEECH_HANDED_GRACE: chrono::Duration = chrono::Duration::seconds(15);
/// A permission the thinker got for a core tool in a lane is matched to the tool's own call to
/// the hub (authorize, action log) for this long.
const GRANT_TTL: Duration = Duration::from_secs(300);
/// A lane run cut off because the thinker went away is tried this often in all.
const LANE_ATTEMPTS: u32 = 2;

/// Told to the model when a background run wants something that needs the person.
pub const BACKGROUND_ASK: &str = "Im Hintergrund geht das nicht ohne deinen Menschen (es geht \
     nach außen oder braucht eine Rückfrage). Frag ihn mit mcp__archentic__request_update(id=\"{id}\", \
     state=\"waiting\", note=\"<deine Frage>\") und hör dann auf.";
/// Told to the model when a background run wants to put something on the stage.
pub const BACKGROUND_NO_STAGE: &str = "Im Hintergrund kommt nichts auf die Bühne, dein Mensch \
     macht gerade etwas anderes. Schreib das Ergebnis mit request_update fest und sag es im \
     Schlusssatz.";
/// Told to the model when a background run wants a core tool it may not use.
pub const BACKGROUND_NOT_HERE: &str = "Im Hintergrund geht das nicht: Gedächtnis, Personas, \
     Vorschläge des Rückblicks und die Bühne gehören ins Gespräch mit deinem Menschen. Halte \
     fest, was du gefunden hast, mit request_update, und sag es im Schlusssatz.";
/// Told to the model when a background run wants to run a program or script.
pub const BACKGROUND_NO_PROGRAMS: &str = "Im Hintergrund laufen keine Programme, Skripte oder \
     Interpreter. Dateien änderst du mit Write oder Edit oder mit einfachen Befehlen wie mkdir, \
     cp oder mv. Brauchst du mehr, frag deinen Menschen mit \
     mcp__archentic__request_update(id=\"{id}\", state=\"waiting\", note=\"<deine Frage>\") und hör dann auf.";
/// Told to the model when a background run wants to start more background work or speak up
/// urgently.
pub const BACKGROUND_NO_MORE: &str = "Im Hintergrund legst du keine neuen Hintergrund-Aufträge \
     an und meldest nichts als dringend. Halte das Ergebnis mit request_update fest und sag es im \
     Schlusssatz.";
/// Told to the model when a dream run uses a tool it may not.
pub const DREAM_DENIED: &str = "Im nächtlichen Lauf sind nur die Gedächtnis-Werkzeuge \
     (memory_list, memory_update, memory_forget), dream_report, Lesen von Dateien \
     (Read, Grep, Glob), das Cockpit lesen (brain_read, brain_search, brain_list, \
     brain_status) und ins Journal schreiben (brain_journal_append) erlaubt.";
/// Told to the model when a background or dream run reads the cockpit around the brain tools.
pub const COCKPIT_ONLY_THROUGH_BRAIN: &str = "Das Cockpit liest du hier nur mit brain_read, \
     brain_search, brain_list und brain_status: sie achten auf die Datenklassen. Dateiwerkzeuge \
     und Befehle bleiben draußen, auch über einen Ordner darüber. Ein Bild aus inbox/ zeigt dir \
     brain_read in einem Hintergrund-Lauf, im nächtlichen Lauf nicht.";
/// The same for the folders of `extra_skill_dirs`.
pub const SKILLS_ONLY_THROUGH_CORE: &str = "Die Ordner mit den gemeinsamen Anleitungen liest du \
     hier nur mit skills_list und skill_read: sie achten auf die Datenklassen. Dateiwerkzeuge und \
     Befehle bleiben draußen, auch über einen Ordner darüber. Im nächtlichen Lauf gibt es sie nicht.";
/// Told to the model when a dream run wants something that leaves the machine or needs a yes.
pub const DREAM_OUTSIDE: &str = "Im nächtlichen Lauf geht nichts nach außen und niemand kann \
     gefragt werden. Lass es weg und schreib in den Bericht, was gefehlt hat.";
/// Told to the model when the lane rules (`lanes.toml`) switch a tool off: `{lane}`, `{rule}`.
pub const LANE_SWITCHED_OFF: &str = "Das ist für {lane} ausgeschaltet ({rule} in lanes.toml). \
     Mach ohne weiter und halte fest, dass es gefehlt hat; dein Mensch kann es im Gespräch \
     einschalten lassen.";
/// Told to the model when a fixed rule of the lanes denies a call: `{lane}`, `{what}`.
pub const LANE_NEVER: &str = "Das geht {lane} nie ({what}); das ist fest so eingerichtet und \
     lässt sich nicht einstellen. Mach ohne weiter.";
/// Core tools a dream run may use. No `memory_add`: the dream compacts, it invents nothing.
pub const DREAM_CORE_TOOLS: [&str; 17] = [
    "limits",
    "memory_list",
    "memory_update",
    "memory_forget",
    "dream_report",
    "dream_proposals",
    "now",
    "action_log",
    "snapshots",
    "requests_list",
    "request_get",
    "stage_state",
    "personas_list",
    "brain_read",
    "brain_search",
    "brain_list",
    "brain_status",
];
/// Step 8, the lane „läuft ohne den Menschen“: what background and dream runs may write into the cockpit
/// without a card (journal entries, filing a brief of `inbox/`), although it is a change. Each
/// call is in the action log, marked as such.
pub const UNATTENDED_CORE_TOOLS: [&str; 2] = ["brain_journal_append", "brain_file"];
/// Other tools a dream run may use: local reading only (no web, no subagents, no Bash).
pub const DREAM_READ_TOOLS: [&str; 5] = ["Read", "Grep", "Glob", "LS", "NotebookRead"];
/// Core tools a background run may use: its request, reading, a calm notice. Not memory,
/// personas, the dream's proposals, notices of others or the stage.
pub const BACKGROUND_CORE_TOOLS: [&str; 23] = [
    "mappe_list",
    "mappe_show",
    "mappe_propose",
    "limits",
    "now",
    "action_log",
    "snapshots",
    "stage_state",
    "requests_list",
    "request_get",
    "request_open",
    "request_update",
    "request_close",
    "notice_add",
    "memory_list",
    "personas_list",
    "brain_read",
    "brain_search",
    "brain_list",
    "brain_status",
    "skills_list",
    "skill_read",
    "train_connections",
];
/// A background run may put its own request off by at least this much (no run every minute).
const BACKGROUND_MIN_WAKE: chrono::Duration = chrono::Duration::minutes(30);
/// Data file with the money background runs spent today.
const BACKGROUND_SPENT_FILE: &str = "background-spent.json";

/// Settings of step 7 from `core.toml`.
#[derive(Debug, Clone)]
pub struct AgendaConfig {
    /// Upper limit per background run in USD (`background_budget_usd`, default 0.5).
    pub background_budget_usd: f64,
    /// Upper limit of all background runs of one local day in USD (`background_daily_usd`,
    /// default 2.0).
    pub background_daily_usd: f64,
    /// `quiet_hours`; `None` = none.
    pub quiet_hours: Option<QuietHours>,
    /// Calm before a `normal` notice (5 s; shorter in tests).
    pub calm: Duration,
    /// How many background runs work at the same time (`background_parallel`, default 3, 1 to
    /// 8); more wait.
    pub background_parallel: usize,
}

/// Default and upper bound of `background_parallel`.
pub const BACKGROUND_PARALLEL_DEFAULT: usize = 3;
pub const BACKGROUND_PARALLEL_MAX: usize = 8;

impl Default for AgendaConfig {
    fn default() -> Self {
        Self {
            background_budget_usd: 0.5,
            background_daily_usd: 2.0,
            quiet_hours: notices::DEFAULT_QUIET_HOURS.parse().ok(),
            calm: notices::CALM,
            background_parallel: BACKGROUND_PARALLEL_DEFAULT,
        }
    }
}

/// A request tool or notice tool of the core's MCP endpoint, applied by the hub.
#[derive(Debug, Clone)]
pub enum AgendaOp {
    RequestsList(RequestsListArgs),
    RequestGet(RequestGetArgs),
    RequestOpen(RequestOpenArgs),
    RequestUpdate(RequestUpdateArgs),
    RequestClose(RequestCloseArgs),
    NoticesPending,
    NoticeAdd(NoticeAddArgs),
    /// runway's sync task (step 8): this request is in runway now (uuid, history lines).
    RunwaySynced(crate::runway::Synced),
    /// runway's sync task and `requests_list`: every request as JSON
    /// ([`crate::runway::LocalRequest`]).
    RunwayLocal,
    /// runway's sync task: hand what still has to go to runway to it again.
    RunwayPushPending,
}

/// One run in a lane other than `main`.
#[derive(Debug)]
pub(super) struct LaneRun {
    pub turn_id: String,
    pub lane: Lane,
    /// Empty for a background run of a request: built from the request file when it starts.
    pub text: String,
    pub request_id: Option<String>,
    pub budget_usd: Option<f64>,
    pub resume_session: Option<String>,
    pub answer: String,
    pub snapshot: SnapState,
    pub cancel_requested: bool,
    /// The run asked the person (`request_update(state="waiting", note=…)`).
    pub asked: bool,
    pub attempts: u32,
    pub started: Option<Instant>,
    /// When it was planned, and when it started (the hub's clock; for `status`).
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    /// Since when it waits for a free place although a thinker is there (`background_parallel`).
    pub waiting_since: Option<DateTime<Utc>>,
    /// What its request had cost before this run started (for `status`).
    pub cost_before: Option<f64>,
}

#[derive(Debug, Default)]
pub(super) struct LaneSlot {
    /// The runs that work right now: up to `background_parallel` in `background`, one in `dream`.
    pub running: Vec<LaneRun>,
    pub queue: VecDeque<LaneRun>,
}

#[derive(Debug)]
struct Grant {
    /// Tool name without `mcp__archentic__`.
    tool: String,
    turn_id: String,
    at: Instant,
}

/// Today's money for a background run (`background_daily_usd`).
#[derive(Debug, PartialEq)]
enum Money {
    /// It may start and spend this much.
    Start(f64),
    /// The running runs hold the rest of the day: wait for them.
    Wait,
    /// Used up.
    Gone,
}

/// The step 7 state of the hub.
pub(super) struct Agenda {
    pub requests: RequestStore,
    pub notices: NoticeQueue,
    pub clock: Arc<dyn Clock>,
    pub config: AgendaConfig,
    pub(super) tz: Tz,
    audio_phase: AudioPhase,
    talk_held: bool,
    speech_handed: Option<DateTime<Utc>>,
    last_activity: DateTime<Utc>,
    pub background: LaneSlot,
    pub dream: LaneSlot,
    grants: VecDeque<Grant>,
    /// Notices told since the last turn of the person was handed to the thinker.
    told: Vec<String>,
    /// Interrupted background runs were looked for (first tick).
    recovered: bool,
    /// What background runs cost today (local date, USD), kept in [`BACKGROUND_SPENT_FILE`].
    spent: (chrono::NaiveDate, f64),
    /// The day the person was told that today's background money is used up.
    budget_told: Option<chrono::NaiveDate>,
    /// The day the person was told that the morning run is left out for that reason.
    pub(super) morning_told: Option<chrono::NaiveDate>,
    data_dir: std::path::PathBuf,
    /// `limits.jsonl` and when each limit was last told (step 7b).
    pub limits: Limits,
    /// The memory revision whose shortened context was recorded as a limit.
    memory_limit_rev: Option<u64>,
    /// The lane rules from `lanes.toml` (step 7b), read again when the file changes.
    pub lanes: LanesFile,
    /// The core's own addresses, off limits for lane runs.
    pub floor: Floor,
    /// runway's sync task (step 8), `None` without `[runway]` in `core.toml`.
    pub runway: Option<crate::runway::RunwaySync>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Spent {
    date: chrono::NaiveDate,
    usd: f64,
}

impl Agenda {
    pub(super) fn new(data_dir: &Path, timezone: &str) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let tz = clock::parse_tz(timezone).unwrap_or(chrono_tz::Europe::Berlin);
        let now = clock.now();
        Self {
            requests: RequestStore::new(data_dir, tz),
            notices: NoticeQueue::load(data_dir, now),
            clock,
            config: AgendaConfig::default(),
            tz,
            audio_phase: AudioPhase::Idle,
            talk_held: false,
            speech_handed: None,
            last_activity: now,
            background: LaneSlot::default(),
            dream: LaneSlot::default(),
            grants: VecDeque::new(),
            told: Vec::new(),
            recovered: false,
            spent: read_spent(data_dir, now.with_timezone(&tz).date_naive()),
            budget_told: None,
            morning_told: None,
            data_dir: data_dir.to_path_buf(),
            limits: Limits::new(data_dir, tz),
            memory_limit_rev: None,
            lanes: LanesFile::defaults(),
            floor: Floor::default(),
            runway: None,
        }
    }

    pub(super) fn today(&self) -> chrono::NaiveDate {
        self.clock.now().with_timezone(&self.tz).date_naive()
    }

    /// The request files in `<root>/requests/` (step 7b, `brain_dir`).
    pub(super) fn set_brain_root(&mut self, root: &Path) {
        let sync = self.runway.clone();
        self.requests = RequestStore::new(root, self.tz);
        self.requests.set_sync(sync);
    }

    /// What background runs spent today, in USD.
    pub(super) fn spent_today(&self) -> f64 {
        if self.spent.0 == self.today() {
            self.spent.1
        } else {
            0.0
        }
    }

    fn add_spent(&mut self, usd: f64) {
        let today = self.today();
        let before = self.spent_today();
        self.spent = (today, ((before + usd) * 10_000.0).round() / 10_000.0);
        let text = serde_json::to_string(&Spent {
            date: today,
            usd: self.spent.1,
        })
        .unwrap_or_default();
        if let Err(e) = std::fs::write(self.data_dir.join(BACKGROUND_SPENT_FILE), text + "\n") {
            warn!("cannot write {BACKGROUND_SPENT_FILE}: {e}");
        }
    }

    /// Today's money for a background run that wants `wanted` USD: what is left once the running
    /// runs have used up theirs. A run starts only with what is left, so parallel runs cannot
    /// overshoot the day (each run may spend its whole budget before it is counted).
    fn money_for(&self, wanted: f64) -> Money {
        let (spent, daily) = (self.spent_today(), self.config.background_daily_usd);
        if spent >= daily {
            return Money::Gone;
        }
        let committed: f64 = self
            .background
            .running
            .iter()
            .map(|r| r.budget_usd.unwrap_or(self.config.background_budget_usd))
            .sum();
        let left = daily - spent - committed;
        if committed > 0.0 && left < wanted.min(MIN_RUN_USD) {
            return Money::Wait;
        }
        if left < wanted {
            info!(left, wanted, "background run gets only what is left today");
            return Money::Start(((left * 100.0).floor() / 100.0).max(0.01));
        }
        Money::Start(wanted)
    }

    fn slot_mut(&mut self, lane: Lane) -> Option<&mut LaneSlot> {
        match lane {
            Lane::Main => None,
            Lane::Background => Some(&mut self.background),
            Lane::Dream => Some(&mut self.dream),
        }
    }

    /// How many runs of a lane work at the same time.
    fn capacity(&self, lane: Lane) -> usize {
        match lane {
            Lane::Background => self
                .config
                .background_parallel
                .clamp(1, BACKGROUND_PARALLEL_MAX),
            _ => 1,
        }
    }

    /// The running lane run with this turn id.
    pub(super) fn run_mut(&mut self, turn_id: &str) -> Option<&mut LaneRun> {
        self.background
            .running
            .iter_mut()
            .chain(self.dream.running.iter_mut())
            .find(|r| r.turn_id == turn_id)
    }

    /// Does a background run with this turn id wait for its start?
    pub(super) fn is_queued(&self, turn_id: &str) -> bool {
        self.background.queue.iter().any(|r| r.turn_id == turn_id)
    }

    pub(super) fn run(&self, turn_id: &str) -> Option<&LaneRun> {
        self.background
            .running
            .iter()
            .chain(self.dream.running.iter())
            .find(|r| r.turn_id == turn_id)
    }

    /// Take the running lane run with this turn id out of its slot.
    fn take_run(&mut self, turn_id: &str) -> Option<LaneRun> {
        [&mut self.background, &mut self.dream]
            .into_iter()
            .find_map(|s| {
                let pos = s.running.iter().position(|r| r.turn_id == turn_id)?;
                Some(s.running.remove(pos))
            })
    }

    /// Requests whose background run is planned or running.
    fn busy_requests(&self) -> HashSet<String> {
        self.background
            .running
            .iter()
            .chain(self.background.queue.iter())
            .filter_map(|r| r.request_id.clone())
            .collect()
    }
}

/// A call the lane rules deny.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneDenial {
    /// Why, for the action log (English).
    pub reason: String,
    /// What the model is told (German); `None`: the guardian's usual sentence.
    pub message: Option<String>,
    /// The limit that was hit ([`lanes::LIMIT_TOOL_DENIED`], [`lanes::LIMIT_OUTSIDE_DENIED`]);
    /// `None` for the never-list (no limit of the lanes: it holds everywhere).
    pub limit: Option<&'static str>,
    /// The rule that denied it: `[dream] web = false`, or that it is fixed.
    pub value: String,
    /// One German sentence for the person.
    pub detail: String,
}

/// How a tool call is named to the person: the tool, for Bash with the start of the command.
fn shown_call(tool: &str, input: &serde_json::Value) -> String {
    if tool != "Bash" {
        return core_tool_name(tool).to_string();
    }
    let cmd = input.get("command").and_then(|c| c.as_str()).unwrap_or("");
    let cmd = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = cmd.chars().take(60).collect();
    let dots = if short.len() < cmd.len() { " …" } else { "" };
    format!("Bash ({short}{dots})")
}

/// A background run starts with at least this much money (or its whole budget, if that is
/// smaller); with less left today it waits for the running runs.
const MIN_RUN_USD: f64 = 0.05;

/// In the dream lane these stay the dream tools' and the person's: the lessons, the reports
/// with the proposals, the dream's own state.
const DREAM_NO_WRITE: [&str; 3] = [
    crate::dream::LESSONS_FILE,
    "/dreams/",
    crate::dream::DREAM_STATE_FILE,
];

/// Is a tool of the core's MCP endpoint offered to a session of `lane` at all (`tools/list`,
/// tempo)? `name` is the tool without `mcp__archentic__` (module tools as `<module>_<tool>`,
/// with the `risk` of their manifest in `declared_risk`).
///
/// Derived from [`lane_policy`] itself, so the list and the guardian never disagree: a tool is
/// left out exactly when the policy denies it with no arguments, i.e. whatever the call would
/// say (the rules that look at arguments only deny more: `request_open(background = true)`, an
/// urgent `notice_add`, `settings` with `set`). `dream_report` is only offered in the dream
/// lane (anywhere else it answers that no dream is running). `main` gets everything else. The
/// guardian stays the real gate: a hidden tool that is called anyway is still denied there.
pub fn lane_offers_tool(
    lane: Lane,
    name: &str,
    declared_risk: Option<&str>,
    config: &LanesConfig,
) -> bool {
    if name == "dream_report" {
        return lane == Lane::Dream;
    }
    if lane == Lane::Main {
        return true;
    }
    let tool = format!("mcp__{}__{name}", crate::mcp::SERVER_NAME);
    let input = serde_json::json!({});
    let class = risk::classify_tool(&tool, &input, declared_risk);
    let assessment = guardian::Assessment {
        risk: class.risk,
        base: class.risk,
        reason: class.reason,
        question: class.question,
        deferred: class.deferred,
        rewritten: None,
    };
    lane_policy(
        lane,
        &tool,
        &input,
        &assessment,
        None,
        config,
        &Floor::default(),
    )
    .is_none()
}

/// The guardian's extra rules for a lane: `Some` denies the call. `main` has none.
///
/// What `background` and `dream` may use comes from `lanes.toml` (`rules`, see
/// [`crate::lanes`]): `web`, `write_files`, `commands`, `core_tools`, `mcp_read`, `agents`, on
/// top of each lane's fixed base ([`BACKGROUND_CORE_TOOLS`] and everything that only reads;
/// [`DREAM_CORE_TOOLS`] and [`DREAM_READ_TOOLS`]).
///
/// **The hard floor** is checked first and is in the code, not in the file. No entry of
/// `lanes.toml` changes it (step 7b, section 3); each item has its test in
/// `hub/agenda/tests.rs` (`hard_floor_…`):
///
/// 1. The never-list holds (`never` is denied).
/// 2. Nothing is confirmed in these lanes: what leaves the machine (`outside`) or is in the
///    grey zone (`grey`) is denied, never asked.
/// 3. No `sudo` (nor `doas`, `su`, `pkexec`, `run0`), wherever it stands in a command.
/// 4. No `archyctl` (nor `archentic-core`).
/// 5. No access to the core's socket or its port on this machine (`floor`).
/// 6. Nothing is changed in Archy's own settings and files or in Claude Code's settings
///    ([`Floor::protected`]: `lanes.toml`, `core.toml`, personas, requests, handover notes,
///    memory, lessons, `~/.claude`, the program folders in home): otherwise a run could widen
///    its own rights through the file.
/// 7. `dream` never accepts or rejects proposals (`dream_accept`, `dream_reject`) and never
///    writes lessons: `lessons.md`, the reports in `dreams/` and the dream's state stay out of
///    reach of file tools and commands, even with `write_files = true`.
/// 8. `core_tools` cannot unlock [`lanes::LOCKED_CORE_TOOLS`] (`dream_accept`, `dream_reject`,
///    the writing persona tools, `lanes_set`) in either lane; such an entry is skipped with a
///    warning when the file is read, and denied here whatever the rules say.
/// 9. `request_open(background = true)` and an urgent `notice_add` are denied whatever
///    `core_tools` says: a run nobody watches starts no more runs and is never urgent.
pub fn lane_policy(
    lane: Lane,
    tool: &str,
    input: &serde_json::Value,
    a: &guardian::Assessment,
    request_id: Option<&str>,
    config: &LanesConfig,
    floor: &Floor,
) -> Option<LaneDenial> {
    let rules = config.rules(lane)?;
    let dream = lane == Lane::Dream;
    let table = lanes::lane_name(lane);
    let core = tool.strip_prefix("mcp__archentic__");
    let id = request_id.unwrap_or("<id>");
    let shown = shown_call(tool, input);
    let (place, lane_in, lane_for) = if dream {
        (
            "Im Nachtlauf",
            "im nächtlichen Lauf",
            "den nächtlichen Lauf",
        )
    } else {
        ("Im Hintergrund", "im Hintergrund", "Hintergrund-Läufe")
    };
    let changes = matches!(a.risk, Risk::Change | Risk::Final);

    // a fixed rule of the floor
    let fixed = |what_en: &str, what_de: &str, message: Option<&str>| LaneDenial {
        reason: format!("denied: {table} lane, {what_en} (fixed rule)"),
        message: Some(message.map(str::to_string).unwrap_or_else(|| {
            LANE_NEVER
                .replace("{lane}", lane_in)
                .replace("{what}", what_de)
        })),
        limit: Some(lanes::LIMIT_TOOL_DENIED),
        value: "fest im Code".into(),
        detail: format!(
            "{place} war {shown} nicht erlaubt: {what_de} (fest im Code, nicht einstellbar)."
        ),
    };
    // a rule of lanes.toml
    let off = |key: &str, what_en: &str, message: Option<String>| {
        let value = rules.get(key).map(|v| v.to_string()).unwrap_or_default();
        let rule = format!("[{table}] {key} = {value}");
        LaneDenial {
            reason: format!("denied: {table} lane, {what_en} ({rule})"),
            message: Some(message.unwrap_or_else(|| {
                LANE_SWITCHED_OFF
                    .replace("{lane}", lane_for)
                    .replace("{rule}", &rule)
            })),
            limit: Some(lanes::LIMIT_TOOL_DENIED),
            detail: format!("{place} war {shown} nicht erlaubt: In lanes.toml steht {rule}."),
            value: rule,
        }
    };
    // not in the lane's fixed base, and no key of lanes.toml covers it
    let not_here = |what_en: String, message: String| LaneDenial {
        reason: format!("denied: {table} lane, {what_en}"),
        message: Some(message),
        limit: Some(lanes::LIMIT_TOOL_DENIED),
        value: "feste Liste der Spur".into(),
        detail: format!(
            "{place} war {shown} nicht erlaubt: Das gehört nicht zu dem, was diese Spur darf."
        ),
    };
    let no_programs = || {
        if dream {
            DREAM_DENIED.to_string()
        } else {
            BACKGROUND_NO_PROGRAMS.replace("{id}", id)
        }
    };

    // ---- the hard floor (not configurable) ----
    if a.risk == Risk::Never {
        return Some(LaneDenial {
            reason: a.reason.clone(),
            message: None,
            limit: None,
            value: "Nie-Liste".into(),
            detail: format!("{place} war {shown} nicht erlaubt: Es steht auf der Nie-Liste."),
        });
    }
    if a.needs_confirmation() {
        return Some(LaneDenial {
            reason: format!(
                "denied: {table} lane, {} needs the person ({})",
                a.risk.as_str(),
                a.reason
            ),
            message: Some(if dream {
                DREAM_OUTSIDE.into()
            } else {
                BACKGROUND_ASK.replace("{id}", id)
            }),
            limit: Some(lanes::LIMIT_OUTSIDE_DENIED),
            value: "fest im Code".into(),
            detail: format!(
                "{place} war {shown} nicht erlaubt: Es geht nach außen oder braucht eine \
                 Rückfrage (fest im Code, nicht einstellbar)."
            ),
        });
    }
    let cmd = match tool {
        "Bash" => input.get("command").and_then(|c| c.as_str()).unwrap_or(""),
        _ => "",
    };
    if tool == "Bash" {
        if let Some(name) = risk::names_command(cmd, &lanes::NEVER_COMMANDS) {
            return Some(fixed(
                &format!("{name} never runs here"),
                &format!("{name} läuft dort nie"),
                None,
            ));
        }
        if floor.touches_core(cmd, &risk::command_words(cmd)) {
            return Some(fixed(
                "the core's socket and port are off limits",
                "der Kern selbst ist dort tabu",
                None,
            ));
        }
    }
    if risk::WEB_TOOLS.contains(&tool)
        && let Some(url) = input.get("url").and_then(|u| u.as_str())
        && floor.touches_core(url, &[])
    {
        return Some(fixed(
            "the core's socket and port are off limits",
            "der Kern selbst ist dort tabu",
            None,
        ));
    }
    let writes = risk::FILE_WRITE_TOOLS.contains(&tool) || (tool == "Bash" && changes);
    if writes && let Some((word, dir)) = floor.protected_target(tool, input) {
        let mut denial = fixed(
            &format!("Archy's own settings and files are off limits ({word} → {dir})"),
            "Archys eigene Einstellungen und Dateien (Regeln, Anliegen, Gedächtnis, \
             Übergabe-Notizen, Claude-Einstellungen) ändert dort niemand",
            None,
        );
        if dir.starts_with("an unknown") {
            denial.message = Some(format!(
                "{} Nach einem cd mit unbekanntem Ziel bitte mit absoluten Pfaden arbeiten.",
                denial.message.unwrap_or_default()
            ));
        }
        return Some(denial);
    }
    if dream && writes {
        let text = input.to_string();
        if DREAM_NO_WRITE.iter().any(|f| text.contains(f)) {
            return Some(fixed(
                "the dream writes no lessons and decides no proposals",
                "Lehren und Vorschläge entscheidet nur der Mensch",
                Some(crate::dream::ONLY_THE_PERSON_DECIDES),
            ));
        }
    }
    // step 8: the cockpit is read only through the brain tools (they keep to the data classes)
    if core.is_none()
        && let Some((word, dir)) = floor.reads_cockpit(tool, input)
    {
        return Some(fixed(
            &format!("the cockpit is read only through the brain tools ({word} → {dir})"),
            "das Cockpit liest dort nur brain_read und brain_search",
            Some(COCKPIT_ONLY_THROUGH_BRAIN),
        ));
    }
    if core.is_none()
        && let Some((word, dir)) = floor.reads_skills(tool, input)
    {
        return Some(fixed(
            &format!("shared skills are read only through skill_read ({word} → {dir})"),
            "gemeinsame Anleitungen liest dort nur skill_read",
            Some(SKILLS_ONLY_THROUGH_CORE),
        ));
    }

    // ---- the core's own tools and the modules' ----
    if let Some(name) = core {
        // step 8, „läuft ohne den Menschen“: journal entries and filing from inbox/, without a card
        if UNATTENDED_CORE_TOOLS.contains(&name) {
            return None;
        }
        if lanes::LOCKED_CORE_TOOLS.contains(&name) {
            return Some(fixed(
                &format!("{name} belongs to the conversation with the person"),
                "das gehört ins Gespräch mit dem Menschen",
                Some(if dream {
                    DREAM_DENIED
                } else {
                    BACKGROUND_NOT_HERE
                }),
            ));
        }
        let starts_more = name == "request_open"
            && input.get("background").and_then(|b| b.as_bool()) == Some(true);
        let urgent = name == "notice_add"
            && input
                .get("priority")
                .and_then(|p| p.as_str())
                .is_some_and(|p| p.trim().eq_ignore_ascii_case("urgent"));
        if starts_more || urgent {
            return Some(fixed(
                &format!("{name} would start more work or be urgent"),
                "neue Hintergrund-Aufträge und dringende Meldungen gibt es dort nicht",
                Some(BACKGROUND_NO_MORE),
            ));
        }
        if name == crate::trains::TOOL && !rules.web {
            return Some(off("web", "the web is switched off", None));
        }
        let listed = rules.core_tools.iter().any(|t| t == name);
        let known = risk::CORE_TOOLS.contains(&name);
        // a module tool (not `known`) passes in the background, its declared risk decides
        // when the call reaches the core; the dream uses it only when it is listed
        let in_base = if dream {
            DREAM_CORE_TOOLS.contains(&name)
        } else {
            BACKGROUND_CORE_TOOLS.contains(&name) || !known
        };
        if !in_base && !listed {
            let message = if dream {
                DREAM_DENIED
            } else if name.starts_with("stage_") {
                BACKGROUND_NO_STAGE
            } else {
                BACKGROUND_NOT_HERE
            };
            return Some(off(
                "core_tools",
                &format!("may not use {name}"),
                Some(message.into()),
            ));
        }
        if changes && !listed {
            return Some(off(
                "core_tools",
                &format!(
                    "{} runs more than a file change ({})",
                    a.risk.as_str(),
                    a.reason
                ),
                Some(no_programs()),
            ));
        }
        return None;
    }

    // ---- Claude Code's tools and other MCP servers, by the keys of lanes.toml ----
    if risk::WEB_TOOLS.contains(&tool) {
        return (!rules.web).then(|| off("web", "the web is switched off", None));
    }
    if risk::AGENT_TOOLS.contains(&tool) {
        return (!rules.agents).then(|| off("agents", "sub-agents are switched off", None));
    }
    if risk::is_foreign_mcp_tool(tool) || risk::MCP_RESOURCE_TOOLS.contains(&tool) {
        // only reading ones get here (the others are `outside`); anything else stays denied
        if a.risk != Risk::Read {
            return Some(not_here(
                format!("{tool} of another MCP server does more than read"),
                if dream {
                    DREAM_DENIED.into()
                } else {
                    BACKGROUND_ASK.replace("{id}", id)
                },
            ));
        }
        return (!rules.mcp_read)
            .then(|| off("mcp_read", "other MCP servers are switched off", None));
    }
    if risk::FILE_WRITE_TOOLS.contains(&tool) {
        return (!rules.write_files).then(|| {
            off(
                "write_files",
                "writing files is switched off",
                dream.then(|| DREAM_DENIED.to_string()),
            )
        });
    }
    if tool == "Bash" {
        if !rules.web
            && let Some(name) = risk::names_command(cmd, &risk::WEB_COMMANDS)
        {
            return Some(off(
                "web",
                &format!("the web is switched off ({name})"),
                None,
            ));
        }
        if dream {
            // the dream has no shell of its own (reading goes through Read/Grep/Glob): a
            // command line must use something lanes.toml switched on, `ls ~` alone stays denied
            let mut enabled: Vec<&str> = rules.commands.iter().map(String::as_str).collect();
            if rules.web {
                enabled.extend(risk::WEB_COMMANDS);
            }
            if rules.write_files {
                enabled.extend(risk::LOCAL_FILE_COMMANDS);
            }
            if risk::names_command(cmd, &enabled).is_none() {
                if !rules.write_files
                    && risk::names_command(cmd, &risk::LOCAL_FILE_COMMANDS).is_some()
                {
                    return Some(off(
                        "write_files",
                        "writing files is switched off",
                        Some(DREAM_DENIED.into()),
                    ));
                }
                return Some(not_here(
                    "allows only memory tools, dream_report and reading files (Bash)".into(),
                    DREAM_DENIED.into(),
                ));
            }
        }
        if changes && !risk::only_lane_commands(cmd, rules.write_files, &rules.commands) {
            // which key would have let it through?
            let key = if !rules.write_files && risk::only_lane_commands(cmd, true, &rules.commands)
            {
                "write_files"
            } else {
                "commands"
            };
            return Some(off(
                key,
                &format!(
                    "{} runs more than the lane's commands ({})",
                    a.risk.as_str(),
                    a.reason
                ),
                Some(no_programs()),
            ));
        }
        return None;
    }

    // ---- everything else: the lane's fixed base ----
    if dream {
        let allowed = DREAM_READ_TOOLS.contains(&tool) && a.risk == Risk::Read && !a.deferred;
        return (!allowed).then(|| {
            not_here(
                format!("allows only memory tools, dream_report and reading files ({tool})"),
                DREAM_DENIED.into(),
            )
        });
    }
    changes.then(|| {
        not_here(
            format!(
                "{} runs more than a file change ({})",
                a.risk.as_str(),
                a.reason
            ),
            no_programs(),
        )
    })
}

/// Requests opened by the dream's `dream_accept` (a capability proposal): a real request
/// without `background`.
struct DreamRequests<'a> {
    requests: &'a mut RequestStore,
    now: DateTime<Utc>,
}

impl crate::dream::RequestSink for DreamRequests<'_> {
    fn open_request(&mut self, title: &str, next_step: &str, body: &str) -> Result<String, String> {
        let args = RequestOpenArgs {
            title: title.to_string(),
            next_step: next_step.to_string(),
            body: (!body.trim().is_empty()).then(|| body.to_string()),
            background: Some(false),
            wake_at: None,
            remind: None,
        };
        self.requests
            .open(&args, self.now)
            .map(|r| r.id().to_string())
    }
}

/// The dream's morning notice, into the real notice queue.
struct DreamNotices<'a> {
    notices: &'a mut NoticeQueue,
    now: DateTime<Utc>,
}

impl crate::dream::NoticeSink for DreamNotices<'_> {
    fn add_notice(&mut self, text: String, priority: NoticePriority) {
        self.notices.add(&text, priority, None, self.now);
    }
}

fn read_spent(dir: &Path, today: chrono::NaiveDate) -> (chrono::NaiveDate, f64) {
    std::fs::read_to_string(dir.join(BACKGROUND_SPENT_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Spent>(&t).ok())
        .map(|s| (s.date, s.usd))
        .unwrap_or((today, 0.0))
}

fn core_tool_name(tool: &str) -> &str {
    tool.strip_prefix("mcp__archentic__").unwrap_or(tool)
}

/// „12 Sekunden“, „3 Minuten“.
fn german_wait(secs: i64) -> String {
    match secs {
        1 => "1 Sekunde".into(),
        s if s < 120 => format!("{s} Sekunden"),
        s => format!("{} Minuten", (s + 30) / 60),
    }
}

impl Hub {
    /// Where the hub gets the time for reminders, the timer and tact (tests: a fake clock).
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.agenda.last_activity = clock.now();
        self.agenda.notices = NoticeQueue::load(self.store.dir(), clock.now());
        self.agenda.clock = clock;
        self
    }

    /// Step 7 settings from `core.toml`.
    pub fn with_agenda_config(mut self, config: AgendaConfig) -> Self {
        self.agenda.config = config;
        self
    }

    /// Step 8: every saved request goes to runway's sync task as well.
    pub fn with_runway(mut self, sync: crate::runway::RunwaySync) -> Self {
        self.agenda.requests.set_sync(Some(sync.clone()));
        self.agenda.runway = Some(sync);
        self
    }

    /// The lane rules from `<config dir>/lanes.toml` (step 7b) and the core's own addresses
    /// (no lane run may talk to them). Without this call: the default rules, no file.
    pub fn with_lanes(mut self, config_dir: &Path, floor: Floor) -> Self {
        self.agenda.lanes = LanesFile::new(lanes::path(config_dir));
        // read once at the start, so the journal shows the rules and any invalid entry at once
        self.agenda.lanes.current();
        self.agenda.floor = floor;
        self
    }

    pub(super) fn agenda_now(&self) -> DateTime<Utc> {
        self.agenda.clock.now()
    }

    // ---- hooks for other parts of step 7 ----

    /// HOOK (step 7, memory and persona): fill `ctx.memory`/`ctx.memory_rev` (memory and
    /// lessons, at most 8000 characters) and `ctx.persona`/`ctx.persona_rev` (the active
    /// persona) for every `think` the core sends — main turns ([`Hub::try_start`]) and lane runs
    /// ([`Hub::start_lanes`]) alike. Nothing is filled here yet; the memory and persona builders
    /// add it.
    ///
    /// Step 8: with the cockpit the memory follows the data classes (a background run does not
    /// get the person's `pii` topics, [`crate::guardian::max_data_class`]), and the conversation
    /// gets `USER.md` as `ctx.user`/`ctx.user_rev` (it is `pii`: lane `main` only).
    ///
    /// The overview of the person's shared skills (`ctx.skills`, [`crate::skills`]) goes to the
    /// conversation and to background runs, by the same data classes.
    pub(super) fn fill_think_context(&mut self, ctx: &mut ThinkContext, lane: Lane) {
        *ctx = self.with_personal_context(std::mem::take(ctx));
        if let Some(m) = self.memory.clone()
            && m.is_in_cockpit()
            && lane != Lane::Main
        {
            let web = self
                .agenda
                .lanes
                .current()
                .rules(lane)
                .is_some_and(|r| r.web);
            (ctx.memory, ctx.memory_rev) = m.context_for(guardian::max_data_class(lane, web));
        }
        if lane == Lane::Main
            && let Some(c) = &self.cockpit
        {
            (ctx.user, ctx.user_rev) = c.user_context();
        }
        // the dream has a fixed assignment and no `skill_read`
        if lane != Lane::Dream
            && let Some(s) = &self.skills
        {
            let web = self
                .agenda
                .lanes
                .current()
                .rules(lane)
                .is_some_and(|r| r.web);
            ctx.skills = s.context(guardian::max_data_class(lane, web));
        }
    }

    /// HOOK (step 7, dream): a dream run ended (`outcome.error`, `outcome.cancelled`,
    /// `outcome.cost_usd`; the run's text answer in `run.answer`). The dream builder records the
    /// run here (last dream time, cost); the report itself comes from the `dream_report` tool.
    pub(super) fn on_dream_done(&mut self, run: &LaneRun, outcome: &Outcome) {
        info!(
            turn_id = run.turn_id,
            cost_usd = ?outcome.cost_usd,
            cancelled = outcome.cancelled,
            error = ?outcome.error,
            "dream run done"
        );
        let failed = if outcome.error.is_some() {
            Some("mit Fehler beendet")
        } else if outcome.cancelled {
            Some("abgebrochen")
        } else {
            None
        };
        self.dream.finished(&run.turn_id, outcome.cost_usd, failed);
        self.session_dream_done();
        // step 7b: the export after every dream run
        if let Some(ex) = self.brain_export.clone() {
            tokio::task::spawn_blocking(move || ex.export_logged("dream run done"));
        }
        // step 8b: once a night the cockpit's own `tools/mgmt check`; new errors where Archy
        // writes become a low notice for the morning
        if let Some(c) = self.cockpit.clone()
            && tokio::runtime::Handle::try_current().is_ok()
        {
            let dir = self.store.dir().to_path_buf();
            let handle = self.handle.clone();
            tokio::spawn(async move {
                let text = tokio::task::spawn_blocking(move || c.nightly_check(&dir))
                    .await
                    .ok()
                    .flatten();
                if let Some(text) = text {
                    let _ = handle
                        .agenda(AgendaOp::NoticeAdd(NoticeAddArgs {
                            text,
                            priority: Some("low".into()),
                        }))
                        .await;
                }
            });
        }
    }

    /// A dream tool of the core's MCP endpoint (`dream_report`, …): applied with the lane of the
    /// run that called it (matched through the guardian's grant), requests and notices through
    /// the real modules.
    pub(super) fn on_dream_op(
        &mut self,
        op: crate::dream::DreamOp,
        lane: Option<Lane>,
    ) -> Result<String, String> {
        use crate::dream::DreamOp;
        let tool = match &op {
            DreamOp::Report(_) => "dream_report",
            DreamOp::Proposals(_) => "dream_proposals",
            DreamOp::Accept(_) => "dream_accept",
            DreamOp::Reject(_) => "dream_reject",
        };
        let lane = match lane.or_else(|| self.lane_grant(tool, false).map(|(_, l)| l)) {
            Some(lane) => Some(lane),
            None if self.running.is_some() => Some(Lane::Main),
            // not matched to a turn while a dream runs: count it as the dream's (it may not
            // decide proposals)
            None if !self.agenda.dream.running.is_empty() => Some(Lane::Dream),
            None => None,
        };
        // step 8d: a dream run that read foreign text writes its proposals as `foreign`
        let tainted = lane == Some(Lane::Dream)
            && self
                .agenda
                .dream
                .running
                .iter()
                .any(|r| self.run_is_tainted(&r.turn_id));
        let ctx = crate::dream::OpContext { lane, tainted };
        let now = self.agenda_now();
        let mut requests = DreamRequests {
            requests: &mut self.agenda.requests,
            now,
        };
        let mut notices = DreamNotices {
            notices: &mut self.agenda.notices,
            now,
        };
        let result = self.dream.apply(op, &ctx, &mut requests, &mut notices);
        // step 8: the dream's proposals become cards of the Mappe
        if tool == "dream_report" && result.is_ok() {
            self.mappe_dream_cards();
        }
        result
    }

    /// Start a run in the `background` or `dream` lane (or queue it behind the lane's running
    /// run, or until a thinker is connected). Returns its turn id. A background run with empty
    /// `text` and a `request_id` gets the request's task, built when it starts. The dream builder
    /// calls this with `Lane::Dream`, its task, `budget_usd = Some(1.0)` and no request.
    pub(crate) fn start_lane_run(
        &mut self,
        lane: Lane,
        text: String,
        budget_usd: Option<f64>,
        request_id: Option<String>,
    ) -> Result<String, String> {
        let run = LaneRun {
            turn_id: uuid::Uuid::new_v4().to_string(),
            lane,
            text,
            request_id,
            budget_usd,
            resume_session: None,
            answer: String::new(),
            snapshot: SnapState::None,
            cancel_requested: false,
            asked: false,
            attempts: 0,
            started: None,
            queued_at: self.agenda_now(),
            started_at: None,
            waiting_since: None,
            cost_before: None,
        };
        let turn_id = run.turn_id.clone();
        let slot = self
            .agenda
            .slot_mut(lane)
            .ok_or("the main lane is the person's queue, not a lane run")?;
        info!(?lane, turn_id, request_id = ?run.request_id, "lane run queued");
        slot.queue.push_back(run);
        self.start_lanes();
        Ok(turn_id)
    }

    /// Start waiting runs while their lane has a free place (if a thinker is there). A queued
    /// run that is no longer wanted is dropped and the next one of its lane is tried.
    pub(super) fn start_lanes(&mut self) {
        let Some(thinker) = self.thinker else { return };
        for lane in [Lane::Background, Lane::Dream] {
            while let Some(run) = self.next_lane_run(lane) {
                self.send_lane_run(thinker, lane, run);
            }
        }
    }

    /// The next run of a lane with a free place that may start now (requests that are no longer
    /// active and background runs over today's budget are dropped on the way). A request has at
    /// most one run at a time: a second one of the same request stays in the queue.
    fn next_lane_run(&mut self, lane: Lane) -> Option<LaneRun> {
        loop {
            let now = self.agenda_now();
            let capacity = self.agenda.capacity(lane);
            let slot = self.agenda.slot_mut(lane)?;
            let working: Vec<String> = slot
                .running
                .iter()
                .filter_map(|r| r.request_id.clone())
                .collect();
            if slot.running.len() >= capacity {
                // no place: from now on the waiting ones wait for the limit, not for a thinker
                // (a second run of a request that works already waits for that one, not for it)
                if lane == Lane::Background {
                    for r in slot.queue.iter_mut().filter(|r| {
                        r.waiting_since.is_none()
                            && r.request_id.as_ref().is_none_or(|id| !working.contains(id))
                    }) {
                        r.waiting_since = Some(now);
                    }
                }
                return None;
            }
            let pos = slot.queue.iter().position(|r| {
                r.request_id
                    .as_deref()
                    .is_none_or(|id| !working.iter().any(|w| w == id))
            })?;
            let mut run = slot.queue.remove(pos)?;
            if lane != Lane::Background {
                return Some(run);
            }
            let wanted = run
                .budget_usd
                .unwrap_or(self.agenda.config.background_budget_usd);
            let Some(rid) = run.request_id.clone() else {
                // the morning run of the Mappe: the same money of the day as the requests
                match self.agenda.money_for(wanted) {
                    Money::Start(usd) if usd >= wanted.min(MIN_RUN_USD) => {
                        run.budget_usd = Some(usd);
                        return Some(run);
                    }
                    Money::Wait => {
                        info!("morning run waits: the running runs hold today's rest");
                        if let Some(slot) = self.agenda.slot_mut(lane) {
                            slot.queue.insert(pos.min(slot.queue.len()), run);
                        }
                        return None;
                    }
                    Money::Start(_) | Money::Gone => {
                        self.morning_without_money(&run.turn_id);
                        continue;
                    }
                }
            };
            let now = self.agenda_now();
            let tz = self.agenda.tz;
            match self.agenda.requests.get(&rid) {
                Ok(mut req) if req.header.state.is_active() || !run.text.is_empty() => {
                    match self.agenda.money_for(wanted) {
                        Money::Gone => {
                            self.background_over_budget(&mut req, now);
                            continue;
                        }
                        Money::Wait => {
                            info!(
                                request_id = rid,
                                "background run waits: the running runs hold today's rest"
                            );
                            if let Some(slot) = self.agenda.slot_mut(lane) {
                                slot.queue.insert(pos.min(slot.queue.len()), run);
                            }
                            return None;
                        }
                        Money::Start(usd) => run.budget_usd = Some(usd),
                    }
                    if run.text.is_empty() {
                        run.text = requests::background_prompt(&req);
                    }
                    run.resume_session = req.header.session_id.clone();
                    run.cost_before = Some(req.header.cost_usd);
                    req.note(now, tz, requests::RUN_STARTED);
                    if let Err(e) = self.agenda.requests.save(&req) {
                        warn!("cannot write request {rid}: {e}");
                    }
                    return Some(run);
                }
                Ok(_) => {
                    info!(
                        request_id = rid,
                        "request no longer open, background run dropped"
                    );
                }
                Err(e) => {
                    warn!(request_id = rid, "background run dropped: {e}");
                }
            }
        }
    }

    /// Today's money for background runs is used up: the request waits until tomorrow
    /// morning, the person hears it once a day.
    fn background_over_budget(&mut self, req: &mut requests::Request, now: DateTime<Utc>) {
        let tz = self.agenda.tz;
        let rid = req.id().to_string();
        let daily = self.agenda.config.background_daily_usd;
        let spent = self.agenda.spent_today();
        let detail = format!(
            "Für heute ist das Geld für Arbeit im Hintergrund aufgebraucht ({spent:.2} von {daily:.2} $)."
        );
        let hit = LimitHit::new(
            limits::BACKGROUND_DAILY_USD,
            daily,
            Lane::Background,
            detail.clone(),
        )
        .wanted(spent)
        .request(Some(rid.clone()));
        let tomorrow = now.with_timezone(&tz).date_naive() + chrono::Duration::days(1);
        let wake = tomorrow
            .and_hms_opt(8, 0, 0)
            .and_then(|t| t.and_local_timezone(tz).earliest())
            .map(|t| t.fixed_offset());
        if let Some(w) = wake {
            req.header.wake_at = Some(w.to_rfc3339());
        }
        req.note(
            now,
            tz,
            &format!(
                "Tagesbudget für Hintergrund-Läufe aufgebraucht ({:.2} von {:.2} $), weiter morgen früh",
                self.agenda.spent_today(),
                self.agenda.config.background_daily_usd
            ),
        );
        if let Err(e) = self.agenda.requests.save(req) {
            warn!("cannot write request {rid}: {e}");
        }
        warn!(
            request_id = rid,
            spent = self.agenda.spent_today(),
            "background budget of the day used up"
        );
        // the person hears it once a day, with the request it stopped; every hit is in the file
        let today = now.with_timezone(&tz).date_naive();
        if self.agenda.budget_told != Some(today) {
            self.agenda.budget_told = Some(today);
            let title = req.header.title.clone();
            self.agenda.limits.record(hit, Tell::ByCaller, now);
            self.agenda.notices.add_kind(
                &format!(
                    "{} An „{title}“ mache ich morgen früh weiter.",
                    limits::notice_text(&detail)
                ),
                NoticePriority::Normal,
                Some(rid),
                Some(protocol::NOTICE_KIND_LIMIT),
                now,
            );
        } else {
            self.agenda.limits.record(hit, Tell::FileOnly, now);
        }
    }

    /// A limit bit (step 7b): write it to `limits.jsonl` and tell the surfaces with a `notice`
    /// of `kind = "limit"` — at most one per limit and hour, further hits only go into the
    /// file. Money limits are told like any `normal` notice (spoken), the others are `low` and
    /// only shown. The notice goes out with the next tick. Every part of the core that runs
    /// into a limit calls this (outside the hub: [`HubHandle::record_limit`]). True: the person
    /// is told about this hit.
    pub(crate) fn record_limit(&mut self, hit: LimitHit) -> bool {
        let now = self.agenda_now();
        let request_id = hit.request_id.clone();
        let entry = self.agenda.limits.record(hit, Tell::Rated, now);
        info!(
            limit = entry.limit,
            value = %entry.value,
            wanted = ?entry.wanted,
            lane = ?entry.lane,
            request_id = ?entry.request_id,
            turn_id = ?entry.turn_id,
            noticed = entry.noticed,
            "limit hit: {}",
            entry.detail
        );
        if entry.noticed {
            self.agenda.notices.add_kind(
                &limits::notice_text(&entry.detail),
                limits::priority(&entry.limit),
                request_id,
                Some(protocol::NOTICE_KIND_LIMIT),
                now,
            );
        }
        entry.noticed
    }

    /// The memory did not fit into the context of a turn (`context.memory` says so): recorded
    /// once per state of the memory, not with every turn.
    pub(super) fn note_memory_limit(&mut self, ctx: &ThinkContext, lane: Lane, turn_id: &str) {
        let Some(left) = ctx
            .memory
            .as_deref()
            .and_then(crate::memory::context_left_out)
        else {
            return;
        };
        if self.agenda.memory_limit_rev == Some(ctx.memory_rev) {
            return;
        }
        self.agenda.memory_limit_rev = Some(ctx.memory_rev);
        self.record_limit(
            LimitHit::new(
                limits::MEMORY_CONTEXT_CHARS,
                crate::memory::MAX_CONTEXT_CHARS,
                lane,
                format!(
                    "Mein Gedächtnis passt nicht mehr ganz in den Kontext: {left} Einträge fehlen dort (Platz für {} Zeichen).",
                    crate::memory::MAX_CONTEXT_CHARS
                ),
            )
            .wanted(left)
            .turn(Some(turn_id.to_string())),
        );
    }

    /// The runs of the `background` and `dream` lanes for `status`: working ones first.
    pub(super) fn lane_runs_info(&self) -> Vec<protocol::LaneRunInfo> {
        let tz = self.agenda.tz;
        let mut out = Vec::new();
        for (slot, lane) in [
            (&self.agenda.background, Lane::Background),
            (&self.agenda.dream, Lane::Dream),
        ] {
            for (run, running) in slot
                .running
                .iter()
                .map(|r| (r, true))
                .chain(slot.queue.iter().map(|r| (r, false)))
            {
                let since = run.started_at.filter(|_| running).unwrap_or(run.queued_at);
                out.push(protocol::LaneRunInfo {
                    turn_id: run.turn_id.clone(),
                    lane,
                    request_id: run.request_id.clone(),
                    running,
                    since: clock::rfc3339(&since.with_timezone(&tz)),
                    cost_usd: run.cost_before,
                });
            }
        }
        out.sort_by_key(|r| !r.running);
        out
    }

    /// Step 8d: a background run for a request the conversation opened while foreign text was
    /// in it is tainted from its start (what it would do outward becomes a card with origin
    /// `external`). Opening the request itself does not ask: the run cannot act outward alone.
    fn inherit_taint(&mut self, run: &LaneRun, now: DateTime<Utc>) {
        let now_ms = now.timestamp_millis().max(0) as u64;
        // the request kept it (opened with foreign text around, or an earlier run read some;
        // this run resumes that session)
        if let Some(source) = run
            .request_id
            .as_deref()
            .and_then(|id| self.agenda.requests.get(id).ok())
            .and_then(|r| r.header.tainted)
        {
            self.taint.mark(&run.turn_id, source, now_ms);
            return;
        }
        let Some(main) = self.taint.get(crate::taint::MAIN, now_ms).cloned() else {
            return;
        };
        let Some(created_ms) = run
            .request_id
            .as_deref()
            .and_then(|id| self.agenda.requests.get(id).ok())
            .and_then(|r| DateTime::parse_from_rfc3339(&r.header.created).ok())
            .map(|c| c.timestamp_millis().max(0) as u64)
        else {
            return;
        };
        // the request's file keeps whole seconds
        if created_ms + 1_000 >= main.since_ms {
            let source = format!("Gespräch mit fremdem Text ({})", main.sources_line());
            self.taint.mark(&run.turn_id, source, now_ms);
        }
    }

    fn send_lane_run(&mut self, thinker: ClientId, lane: Lane, mut run: LaneRun) {
        let now = self.agenda_now();
        let tz = self.agenda.tz;
        let mut context = ThinkContext {
            now: clock::rfc3339(&now.with_timezone(&tz)),
            timezone: self.timezone.clone(),
            source: Source::Background,
            ..Default::default()
        };
        self.fill_think_context(&mut context, lane);
        self.note_memory_limit(&context, lane, &run.turn_id);
        self.inherit_taint(&run, now);
        info!(?lane, turn_id = run.turn_id, request_id = ?run.request_id, "lane run starts");
        self.send_to(
            thinker,
            Event::Think {
                turn_id: run.turn_id.clone(),
                text: run.text.clone(),
                context,
                lane,
                request_id: run.request_id.clone(),
                budget_usd: run.budget_usd,
                resume_session: run.resume_session.clone(),
                fresh_session: false,
            },
        );
        run.started = Some(Instant::now());
        run.started_at = Some(now);
        // it had to wait for a free place: recorded now that the waiting time is known
        let waited = run
            .waiting_since
            .take()
            .map(|since| (now - since).num_seconds().max(0));
        let (turn_id, request_id) = (run.turn_id.clone(), run.request_id.clone());
        if let Some(slot) = self.agenda.slot_mut(lane) {
            slot.running.push(run);
        }
        if let Some(secs) = waited {
            let parallel = self.agenda.capacity(lane);
            let what = request_id
                .as_deref()
                .and_then(|id| self.agenda.requests.get(id).ok())
                .map(|r| format!("Die Arbeit an „{}“", r.header.title))
                .unwrap_or_else(|| "Ein Lauf im Hintergrund".into());
            self.record_limit(
                LimitHit::new(
                    limits::BACKGROUND_PARALLEL,
                    parallel,
                    lane,
                    format!(
                        "{what} musste {} warten, weil schon {parallel} Läufe im Hintergrund arbeiteten.",
                        german_wait(secs)
                    ),
                )
                .wanted(secs)
                .request(request_id)
                .turn(Some(turn_id)),
            );
        }
    }

    /// Plan a background run of a request (now, or behind the running ones).
    fn plan_background_run(&mut self, request_id: &str, why: Option<&str>) {
        let full = self.agenda.background.running.len() >= self.agenda.capacity(Lane::Background);
        let waits = full || self.thinker.is_none();
        if waits || why.is_some() {
            let now = self.agenda_now();
            let tz = self.agenda.tz;
            if let Ok(mut req) = self.agenda.requests.get(request_id) {
                let mut line = requests::RUN_PLANNED.to_string();
                if let Some(w) = why {
                    line.push_str(&format!(" ({w})"));
                }
                req.note(now, tz, &line);
                if let Err(e) = self.agenda.requests.save(&req) {
                    warn!("cannot write request {request_id}: {e}");
                }
            }
        }
        let budget = Some(self.agenda.config.background_budget_usd);
        let _ = self.start_lane_run(
            Lane::Background,
            String::new(),
            budget,
            Some(request_id.to_string()),
        );
    }

    /// The lane of a running lane run this thinker event belongs to.
    pub(super) fn lane_event_target(&self, event: &Event) -> Option<Lane> {
        let turn_id = match event {
            Event::ThinkDelta { turn_id, .. }
            | Event::ThinkTool { turn_id, .. }
            | Event::ThinkDone { turn_id, .. }
            | Event::ThinkError { turn_id, .. } => turn_id.as_str(),
            Event::PermissionRequest {
                turn_id: Some(turn_id),
                ..
            } => turn_id.as_str(),
            _ => return None,
        };
        self.agenda.run(turn_id).map(|r| r.lane)
    }

    /// A thinker event of a lane run.
    pub(super) fn on_lane_event(&mut self, client: ClientId, lane: Lane, event: Event) {
        match event {
            Event::ThinkDelta { turn_id, text } => {
                if let Some(run) = self.agenda.run_mut(&turn_id)
                    && !run.cancel_requested
                {
                    run.answer.push_str(&text);
                }
            }
            Event::ThinkTool {
                turn_id,
                tool,
                input,
            } => self.log_action(ActionEntry {
                input_rewritten: None,
                risk: None,
                snapshots: Vec::new(),
                ts_ms: clock::now_ms(),
                turn_id: Some(turn_id),
                kind: "tool".into(),
                tool,
                input,
                decision: "info".into(),
                reason: format!("tool use reported by the thinker ({lane:?} lane)").to_lowercase(),
            }),
            Event::PermissionRequest {
                request_id,
                turn_id: Some(turn_id),
                tool,
                input,
                cwd,
            } => {
                let cwd = guardian::reported_cwd(cwd);
                let origin = Origin::Thinker { client, request_id };
                if self.agenda.run(&turn_id).is_none_or(|r| r.cancel_requested) {
                    let reason = "denied: the lane run is cancelled".to_string();
                    let assessment = Assessment {
                        risk: Risk::Never,
                        base: Risk::Never,
                        reason: reason.clone(),
                        question: None,
                        deferred: true,
                        rewritten: None,
                    };
                    let auth = self.add_auth(
                        origin,
                        "permission",
                        tool,
                        input,
                        cwd,
                        Some(turn_id),
                        assessment,
                    );
                    self.finish(auth, false, Vec::new(), reason, Some(TURN_CANCELLED.into()));
                    return;
                }
                self.authorize_lane(origin, "permission", tool, input, cwd, None, turn_id, lane);
            }
            Event::ThinkDone {
                turn_id,
                cost_usd,
                usage,
                session_id,
                cancelled,
                ..
            } => self.complete_lane(
                &turn_id,
                Outcome {
                    cost_usd,
                    usage,
                    session_id,
                    cancelled,
                    error: None,
                    // lane runs are not measured (Tempo is about the conversation)
                    tempo: None,
                },
            ),
            Event::ThinkError {
                turn_id,
                message,
                cost_usd,
            } => {
                warn!(?lane, turn_id, message, "thinker error in a lane run");
                self.complete_lane(
                    &turn_id,
                    Outcome {
                        error: Some(message),
                        cost_usd,
                        ..Default::default()
                    },
                );
            }
            _ => {}
        }
    }

    /// The guardian for a call of a lane run: the lane's rules, then as usual (never denied,
    /// snapshot before a change). Nothing in a lane asks the person.
    #[allow(clippy::too_many_arguments)]
    fn authorize_lane(
        &mut self,
        origin: Origin,
        kind: &'static str,
        tool: String,
        input: serde_json::Value,
        cwd: Option<String>,
        declared_risk: Option<&str>,
        turn_id: String,
        lane: Lane,
    ) {
        let assessment = self.assess(&origin, &tool, &input, cwd.as_deref(), declared_risk);
        // step 8d: rule stages; while foreign content is in this run, what acts outward or is
        // final needs the person, which the floor below turns into a denial, or (8c) a card of
        // the Mappe with `origin: external` (`propose_instead`, only `runway.*` and filing).
        let assessment = self.apply_rules(
            &tool,
            &input,
            cwd.as_deref(),
            assessment,
            lane,
            &turn_id,
            Some(&turn_id),
        );
        let request_id = self.agenda.run(&turn_id).and_then(|r| r.request_id.clone());
        let rules = self.agenda.lanes.current().clone();
        let deny = lane_policy(
            lane,
            &tool,
            &input,
            &assessment,
            request_id.as_deref(),
            &rules,
            &self.agenda.floor.at(cwd.as_deref()),
        );
        let name = core_tool_name(&tool).to_string();
        let is_core = tool.starts_with("mcp__archentic__");
        let mut assessment = assessment;
        if deny.is_none() && is_core && UNATTENDED_CORE_TOOLS.contains(&name.as_str()) {
            // step 8: the action log says that this ran without the person, by the fixed rule
            assessment
                .reason
                .push_str("; unattended lane (runs without the person, no card needed)");
        }
        let never = assessment.risk == Risk::Never;
        let reason = assessment.reason.clone();
        let writes_cards = self.writes_cards(&tool, &input, cwd.as_deref(), &assessment);
        // step 8, the guardian's fourth answer: what would need the person and fits the list of
        // card actions becomes a card instead of a no
        let proposed = deny
            .as_ref()
            .filter(|d| d.limit == Some(lanes::LIMIT_OUTSIDE_DENIED) && !never && !writes_cards)
            .and_then(|_| {
                self.propose_instead(
                    lane,
                    &tool,
                    &input,
                    &assessment,
                    &turn_id,
                    request_id.as_deref(),
                )
            });
        let id = self.add_auth(
            origin,
            kind,
            tool,
            input,
            cwd,
            Some(turn_id.clone()),
            assessment,
        );
        if writes_cards {
            self.finish(
                id,
                false,
                Vec::new(),
                "denied: the cards of the Mappe are written by the core only".into(),
                Some(crate::mappe::NO_CARD_WRITES.into()),
            );
            return;
        }
        if let Some((reason, message)) = proposed {
            // no limit and no notice: the Mappe is never announced (only the morning line)
            self.finish_as(id, false, "propose", Vec::new(), reason, Some(message));
            return;
        }
        if let Some(denial) = deny {
            self.finish(id, false, Vec::new(), denial.reason, denial.message);
            // every denial by the lane rules is a limit the person should see (step 7b); what
            // is never allowed anywhere is no limit of a lane
            if let Some(limit) = denial.limit.filter(|_| !never) {
                self.record_limit(
                    LimitHit::new(limit, denial.value, lane, denial.detail)
                        .wanted(name)
                        .request(request_id)
                        .turn(Some(turn_id)),
                );
            }
            return;
        }
        if never {
            self.finish(id, false, Vec::new(), reason, None);
            return;
        }
        if kind == "permission" && is_core {
            // the tool runs behind the core's MCP endpoint without a turn id: match it there
            self.agenda.grants.push_back(Grant {
                tool: name,
                turn_id,
                at: Instant::now(),
            });
            while self.agenda.grants.len() > 64 {
                self.agenda.grants.pop_front();
            }
        }
        self.proceed(id);
    }

    /// A tool of the core's MCP endpoint asks the hub (authorize): was it granted to a lane run
    /// just before? Then it belongs to that run. Only for calls whose lane is not known (a
    /// thinker without `?lane=` in its MCP URL).
    fn lane_grant(&mut self, tool: &str, take: bool) -> Option<(String, Lane)> {
        self.agenda.grants.retain(|g| g.at.elapsed() < GRANT_TTL);
        let name = core_tool_name(tool);
        let pos = self.agenda.grants.iter().position(|g| g.tool == name)?;
        let turn_id = if take {
            self.agenda.grants.remove(pos)?.turn_id
        } else {
            self.agenda.grants[pos].turn_id.clone()
        };
        let lane = self.agenda.run(&turn_id)?.lane;
        Some((turn_id, lane))
    }

    /// The turn id of the run in `lane` a call of the core's MCP endpoint belongs to (main: the
    /// person's turn). Several background runs work at once (step 7b): `run` is what the
    /// session's MCP URL says (`&request_id=<id>` or `&turn_id=<id>`, see [`mcp_run`]; `None`
    /// if that run no longer works); without it the run that was granted `tool` just before,
    /// then the only one, then the oldest.
    fn lane_turn(&mut self, lane: Lane, run: Option<&str>, tool: &str) -> Option<String> {
        let slot = match lane {
            Lane::Main => return self.running.as_ref().map(|t| t.id.clone()),
            Lane::Background => &self.agenda.background,
            Lane::Dream => &self.agenda.dream,
        };
        if let Some(key) = run
            && let Some(r) = slot
                .running
                .iter()
                .find(|r| r.turn_id == key || r.request_id.as_deref() == Some(key))
        {
            return Some(r.turn_id.clone());
        }
        if run.is_some() {
            // the run its URL names has ended or was cancelled: never another run's call
            warn!(
                ?lane,
                run, tool, "MCP call of a run that is not working any more, denied"
            );
            return None;
        }
        if slot.running.len() <= 1 {
            return slot.running.first().map(|r| r.turn_id.clone());
        }
        let oldest = slot.running.first().map(|r| r.turn_id.clone());
        self.agenda.grants.retain(|g| g.at.elapsed() < GRANT_TTL);
        let name = core_tool_name(tool);
        let granted = self
            .agenda
            .grants
            .iter()
            .filter(|g| g.tool == name)
            .find(|g| self.agenda.run(&g.turn_id).is_some_and(|r| r.lane == lane))
            .map(|g| g.turn_id.clone());
        granted.or(oldest)
    }

    /// Forget the grant of `tool` for `turn_id` (its call has been matched by lane).
    fn drop_grant(&mut self, tool: &str, turn_id: &str) {
        let name = core_tool_name(tool);
        if let Some(pos) = self
            .agenda
            .grants
            .iter()
            .position(|g| g.tool == name && g.turn_id == turn_id)
        {
            self.agenda.grants.remove(pos);
        }
    }

    /// [`HubMsg::Authorize`] for a tool of a lane run (by the caller's `lane`, or else by a
    /// grant). False: not a lane's.
    pub(super) fn authorize_for_lane(
        &mut self,
        tool: &str,
        input: &serde_json::Value,
        declared_risk: Option<&str>,
        reply: tokio::sync::oneshot::Sender<Authorization>,
        lane: Option<Lane>,
        run: Option<&str>,
    ) -> Result<(), tokio::sync::oneshot::Sender<Authorization>> {
        let found = match lane {
            Some(Lane::Main) => None,
            Some(l) => match self.lane_turn(l, run, tool) {
                Some(t) => Some((t, l)),
                None => {
                    // the run is gone (ended, cancelled): nothing of it runs any more
                    let _ = reply.send(Authorization {
                        allow: false,
                        message: Some(TURN_CANCELLED.into()),
                        snapshots: Vec::new(),
                    });
                    return Ok(());
                }
            },
            None => self.lane_grant(tool, false),
        };
        let Some((turn_id, lane)) = found else {
            return Err(reply);
        };
        self.authorize_lane(
            Origin::Reply(reply),
            "mcp",
            tool.to_string(),
            input.clone(),
            None,
            declared_risk,
            turn_id,
            lane,
        );
        Ok(())
    }

    /// The turn id of an action-log entry from the core's MCP tools, if a lane run called it.
    pub(super) fn lane_turn_for_action(
        &mut self,
        tool: &str,
        lane: Option<Lane>,
        run: Option<&str>,
    ) -> Option<String> {
        match lane {
            Some(l) => {
                let turn = self.lane_turn(l, run, tool)?;
                self.drop_grant(tool, &turn);
                Some(turn)
            }
            None => self.lane_grant(tool, true).map(|(t, _)| t),
        }
    }

    /// The snapshot state of a running, not cancelled lane run (for [`Hub::snapshot_for`]).
    pub(super) fn lane_snapshot(&mut self, turn_id: &str) -> Option<(&mut SnapState, bool)> {
        self.agenda
            .run_mut(turn_id)
            .map(|r| (&mut r.snapshot, r.cancel_requested))
    }

    /// End the running lane run with this turn id.
    fn complete_lane(&mut self, turn_id: &str, outcome: Outcome) {
        let Some(mut run) = self.agenda.take_run(turn_id) else {
            return;
        };
        self.taint.clear(turn_id);
        let lane = run.lane;
        if let SnapState::Taking(waiting) = std::mem::take(&mut run.snapshot) {
            for auth in waiting {
                self.finish(
                    auth,
                    false,
                    Vec::new(),
                    "denied: the lane run ended while its snapshot was taken".into(),
                    Some(TURN_CANCELLED.into()),
                );
            }
        }
        self.settle_turn_auths(&run.turn_id);
        // the thinker stopped it without being asked to: its budget is used up
        let over_budget = outcome.cancelled && !run.cancel_requested && outcome.error.is_none();
        let outcome = Outcome {
            cancelled: outcome.cancelled || run.cancel_requested,
            ..outcome
        };
        info!(
            ?lane,
            turn_id = run.turn_id,
            request_id = ?run.request_id,
            total_ms = run.started.map(|s| s.elapsed().as_millis() as u64),
            cost_usd = ?outcome.cost_usd,
            cancelled = outcome.cancelled,
            error = ?outcome.error,
            "lane run done"
        );
        match lane {
            Lane::Background => self.background_done(&run, &outcome, over_budget),
            Lane::Dream => {
                if over_budget {
                    let budget = run.budget_usd.unwrap_or(crate::dream::DREAM_BUDGET_USD);
                    self.record_limit(
                        LimitHit::new(
                            limits::DREAM_BUDGET_USD,
                            budget,
                            Lane::Dream,
                            format!(
                                "Der nächtliche Rückblick ist mit seinem Geld ({budget:.2} $) nicht fertig geworden und wurde abgebrochen."
                            ),
                        )
                        .turn(Some(run.turn_id.clone())),
                    );
                }
                self.on_dream_done(&run, &outcome)
            }
            Lane::Main => {}
        }
        self.start_lanes();
        self.deliver_notices();
    }

    /// Note, cost, session and the notice of a finished background run.
    fn background_done(&mut self, run: &LaneRun, outcome: &Outcome, over_budget: bool) {
        if let Some(c) = outcome.cost_usd {
            self.agenda.add_spent(c);
        }
        // step 8: the morning run's one line
        self.mappe_morning_done(&run.turn_id);
        let Some(rid) = run.request_id.as_deref() else {
            if over_budget {
                self.morning_cut_short(run);
            }
            return;
        };
        let now = self.agenda_now();
        let tz = self.agenda.tz;
        let mut req = match self.agenda.requests.get(rid) {
            Ok(r) => r,
            Err(e) => {
                warn!(request_id = rid, "background run done, but: {e}");
                return;
            }
        };
        if let Some(c) = outcome.cost_usd {
            req.header.cost_usd = ((req.header.cost_usd + c) * 10_000.0).round() / 10_000.0;
        }
        if let Some(s) = &outcome.session_id {
            req.header.session_id = Some(s.clone());
        }
        let cost = outcome
            .cost_usd
            .map(|c| format!(" ({c:.2} $)"))
            .unwrap_or_default();
        let title = req.header.title.clone();
        let mut notice = None;
        let mut limit_notice = false;
        if let Some(err) = &outcome.error {
            req.note(now, tz, &format!("{}{cost}: {err}", requests::RUN_FAILED));
            notice = Some(format!(
                "Beim Anliegen „{title}“ bin ich im Hintergrund nicht weitergekommen, da ist etwas schiefgegangen."
            ));
        } else if over_budget {
            req.note(
                now,
                tz,
                &format!(
                    "{}{cost}: Budget des Laufs aufgebraucht",
                    requests::RUN_CANCELLED
                ),
            );
            let budget = run
                .budget_usd
                .unwrap_or(self.agenda.config.background_budget_usd);
            // started with only the rest of the day (see next_lane_run): that is the limit
            let rest_of_day = budget + 1e-9 < self.agenda.config.background_budget_usd;
            let detail = if rest_of_day {
                format!(
                    "Bei „{title}“ bin ich mit dem, was heute noch an Geld für den Hintergrund übrig war ({budget:.2} $), nicht fertig geworden."
                )
            } else {
                format!(
                    "Bei „{title}“ bin ich mit dem Geld für einen Lauf ({budget:.2} $) nicht fertig geworden."
                )
            };
            let hit = LimitHit::new(
                if rest_of_day {
                    limits::BACKGROUND_DAILY_USD
                } else {
                    limits::BACKGROUND_BUDGET_USD
                },
                budget,
                Lane::Background,
                detail.clone(),
            )
            .request(Some(rid.to_string()))
            .turn(Some(run.turn_id.clone()));
            if run.asked {
                // it has asked the person something already: no second question
                self.record_limit(hit);
            } else {
                // the question about this request is asked in any case, as the limit's notice
                req.header.state = RequestState::Waiting;
                self.agenda.limits.record(hit, Tell::ByCaller, now);
                limit_notice = true;
                notice = Some(format!(
                    "{} Soll ich weitermachen?",
                    limits::notice_text(&detail)
                ));
            }
        } else if outcome.cancelled {
            req.note(now, tz, &format!("{}{cost}", requests::RUN_CANCELLED));
        } else {
            let closing = requests::closing_sentence(&run.answer);
            req.note(
                now,
                tz,
                &format!(
                    "{}{cost}: {}",
                    requests::RUN_DONE,
                    closing.as_deref().unwrap_or("ohne Schlusssatz")
                ),
            );
            if !run.asked {
                notice = Some(
                    closing.unwrap_or_else(|| format!("Ich habe an „{title}“ weitergearbeitet.")),
                );
            }
        }
        if let Err(e) = self.agenda.requests.save(&req) {
            warn!("cannot write request {rid}: {e}");
        }
        if let Some(text) = notice {
            self.agenda.notices.add_kind(
                &text,
                NoticePriority::Normal,
                Some(rid.to_string()),
                limit_notice.then_some(protocol::NOTICE_KIND_LIMIT),
                now,
            );
        }
    }

    /// The thinker went away: running lane runs are tried once more when one is back.
    pub(super) fn lanes_thinker_lost(&mut self) {
        let mut running: Vec<LaneRun> = std::mem::take(&mut self.agenda.background.running);
        running.append(&mut self.agenda.dream.running);
        // the newest first, so that pushed to the front of the queue the oldest is first again
        for mut run in running.into_iter().rev() {
            let lane = run.lane;
            if let SnapState::Taking(waiting) = std::mem::take(&mut run.snapshot) {
                for auth in waiting {
                    self.finish(
                        auth,
                        false,
                        Vec::new(),
                        "denied: the thinker went away".into(),
                        Some(TURN_CANCELLED.into()),
                    );
                }
            }
            self.settle_turn_auths(&run.turn_id);
            run.attempts += 1;
            // a dream is not tried again the same night (its budget would count twice); the
            // span stays open for the next one
            if run.cancel_requested || run.attempts >= LANE_ATTEMPTS || lane == Lane::Dream {
                let turn_id = run.turn_id.clone();
                if let Some(slot) = self.agenda.slot_mut(lane) {
                    slot.running.push(run);
                }
                self.complete_lane(
                    &turn_id,
                    Outcome {
                        error: Some(THINKER_LOST.into()),
                        ..Default::default()
                    },
                );
                continue;
            }
            warn!(
                ?lane,
                turn_id = run.turn_id,
                "thinker lost during a lane run, tried again later"
            );
            // the turn id stays: the request's history, the action log and the dream know it
            run.answer.clear();
            run.started = None;
            run.started_at = None;
            run.waiting_since = None;
            if let Some(slot) = self.agenda.slot_mut(lane) {
                slot.queue.push_front(run);
            }
        }
    }

    /// `cancel` with the turn id of a lane run (`archyctl`): interrupt it. False: not a lane's.
    pub(super) fn cancel_lane_run(&mut self, turn_id: &str) -> bool {
        for lane in [Lane::Background, Lane::Dream] {
            let Some(slot) = self.agenda.slot_mut(lane) else {
                continue;
            };
            if let Some(pos) = slot.queue.iter().position(|r| r.turn_id == turn_id) {
                let run = slot.queue.remove(pos).expect("valid position");
                info!(?lane, turn_id, "queued lane run dropped");
                let outcome = Outcome {
                    cancelled: true,
                    ..Default::default()
                };
                match lane {
                    Lane::Background => self.background_done(&run, &outcome, false),
                    Lane::Dream => self.on_dream_done(&run, &outcome),
                    Lane::Main => {}
                }
                return true;
            }
        }
        let Some(run) = self.agenda.run_mut(turn_id) else {
            return false;
        };
        if run.cancel_requested {
            return true;
        }
        run.cancel_requested = true;
        info!(turn_id, "lane run cancelled → interrupt");
        self.settle_turn_auths(turn_id);
        if let Some(thinker) = self.thinker {
            self.send_to(
                thinker,
                Event::Interrupt {
                    turn_id: turn_id.to_string(),
                },
            );
        }
        let handle = self.handle.clone();
        let grace = self.cancel_grace;
        let id = turn_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            handle.send(HubMsg::CancelTimeout { turn_id: id });
        });
        true
    }

    /// [`HubMsg::CancelTimeout`] for a lane run. False: not a lane's.
    pub(super) fn lane_cancel_timeout(&mut self, turn_id: &str) -> bool {
        if self.agenda.run(turn_id).is_none_or(|r| !r.cancel_requested) {
            return false;
        }
        warn!(
            turn_id,
            "thinker did not confirm interrupt of a lane run, closing it"
        );
        self.complete_lane(
            turn_id,
            Outcome {
                cancelled: true,
                ..Default::default()
            },
        );
        true
    }

    // ---- request and notice tools ----

    /// Apply a request or notice tool (the hub's answer to the model).
    pub(super) fn on_agenda_op(
        &mut self,
        op: AgendaOp,
        lane: Option<Lane>,
    ) -> Result<String, String> {
        let now = self.agenda_now();
        let tz = self.agenda.tz;
        let from_background = lane == Some(Lane::Background);
        match op {
            AgendaOp::RequestsList(a) => self.agenda.requests.list_text(a.state.as_deref()),
            AgendaOp::RequestGet(a) => self.agenda.requests.get(&a.id).map(|r| r.render()),
            AgendaOp::RequestOpen(a) => {
                if from_background && a.background == Some(true) {
                    return Err(BACKGROUND_NO_MORE.into());
                }
                let mut req = self.agenda.requests.open(&a, now)?;
                let id = req.id().to_string();
                // step 8d: opened while foreign text is in the conversation (or the run that
                // opens it): the request keeps that, its runs are tainted from their start
                let now_ms = now.timestamp_millis().max(0) as u64;
                let taint = match lane {
                    Some(l @ (Lane::Background | Lane::Dream)) => {
                        let slot = if l == Lane::Background {
                            &self.agenda.background
                        } else {
                            &self.agenda.dream
                        };
                        slot.running
                            .iter()
                            .filter_map(|r| self.taint.get(&r.turn_id, now_ms))
                            .map(|t| t.sources_line())
                            .next()
                    }
                    _ => self
                        .taint
                        .get(crate::taint::MAIN, now_ms)
                        .map(|t| t.sources_line()),
                };
                if let Some(sources) = taint {
                    req.header.tainted = Some(format!("Gespräch mit fremdem Text ({sources})"));
                    if let Err(e) = self.agenda.requests.save_quiet(&req) {
                        warn!(request_id = id, "cannot mark the request as tainted: {e}");
                    }
                }
                let mut text = format!("Opened {id} „{}“.", req.header.title);
                match req.wake_at() {
                    Some(w) => {
                        text.push_str(&format!(" Due {}.", clock::rfc3339(&w.with_timezone(&tz))));
                        if req.header.remind.is_some() {
                            text.push_str(" The reminder is told to the person then, by the core.");
                        }
                        if req.header.background {
                            text.push_str(" Archy works on it in the background then.");
                        }
                    }
                    None if req.header.background => {
                        self.plan_background_run(&id, None);
                        text.push_str(
                            " Archy works on it in the background now (in a session of its own); \
                             the person gets a notice with the result. Tell them so in one sentence.",
                        );
                    }
                    None => {}
                }
                if self.agenda.requests.has_runway() {
                    text.push_str(match crate::runway::kind_of(&req) {
                        crate::runway::Kind::Person => {
                            " The core puts it into runway (the person's task list), as an action in its inbox."
                        }
                        crate::runway::Kind::Archy => {
                            " The core puts it into runway (the person's task list) as „Warten auf: Archy“."
                        }
                        crate::runway::Kind::Reminder => {
                            " The core puts it into runway (the person's task list) as a task with this due time."
                        }
                    });
                }
                info!(request_id = id, background = req.header.background, wake_at = ?req.header.wake_at, "request opened");
                Ok(text)
            }
            AgendaOp::RequestUpdate(a) => {
                if from_background
                    && let Some(w) = a
                        .wake_at
                        .as_deref()
                        .map(str::trim)
                        .filter(|w| !w.is_empty())
                    && let Ok(t) = DateTime::parse_from_rfc3339(w)
                    && t.with_timezone(&Utc) < now + BACKGROUND_MIN_WAKE
                {
                    let min = BACKGROUND_MIN_WAKE.num_minutes();
                    let wanted = (t.with_timezone(&Utc) - now).num_minutes().max(0);
                    let turn_id = self
                        .agenda
                        .background
                        .running
                        .iter()
                        .find(|r| r.request_id.as_deref() == Some(a.id.as_str()))
                        .map(|r| r.turn_id.clone());
                    self.record_limit(
                        LimitHit::new(
                            limits::BACKGROUND_SELF_WAKE,
                            min,
                            Lane::Background,
                            format!(
                                "Ein Lauf im Hintergrund wollte sich schon in {wanted} Minuten wieder wecken; früher als in {min} Minuten geht das nicht."
                            ),
                        )
                        .wanted(wanted)
                        .request(Some(a.id.clone()))
                        .turn(turn_id),
                    );
                    return Err(format!(
                        "In a background run, wake_at must be at least {} minutes away; nothing changed.",
                        BACKGROUND_MIN_WAKE.num_minutes()
                    ));
                }
                let was_waiting = self
                    .agenda
                    .requests
                    .get(&a.id)
                    .is_ok_and(|r| r.header.state == RequestState::Waiting);
                let (req, question) = self.agenda.requests.update(&a, now)?;
                let id = req.id().to_string();
                let mut text = format!("Updated: {}", req.summary(tz));
                // the person answered a background request's question: work on it again
                let resumes = !from_background
                    && was_waiting
                    && req.header.background
                    && req.header.state == RequestState::Open
                    && req.header.wake_at.is_none()
                    && !self.agenda.busy_requests().contains(&id);
                let from_run = self
                    .agenda
                    .background
                    .running
                    .iter_mut()
                    .find(|r| r.request_id.as_deref() == Some(id.as_str()));
                if let (Some(q), Some(run)) = (question, from_run) {
                    run.asked = true;
                    self.agenda
                        .notices
                        .add(&q, NoticePriority::Normal, Some(id.clone()), now);
                    text.push_str(" The person gets the question as a notice. Stop here.");
                }
                if resumes {
                    self.plan_background_run(&id, Some("Antwort des Menschen"));
                    text.push_str(
                        " Archy works on it in the background again, with the answer; the person \
                         gets a notice with the result.",
                    );
                }
                Ok(text)
            }
            AgendaOp::RequestClose(a) => {
                let req = self.agenda.requests.close(&a, now)?;
                Ok(format!(
                    "{} is {} now.",
                    req.id(),
                    req.header.state.as_str()
                ))
            }
            AgendaOp::RunwaySynced(s) => {
                let mut req = self.agenda.requests.get(&s.id)?;
                let notes = s.notes.min(req.history.len());
                if req.header.runway_uuid == s.uuid && req.header.runway_notes == Some(notes) {
                    return Ok("unchanged".into());
                }
                if s.uuid.is_some() {
                    req.header.runway_uuid = s.uuid;
                }
                req.header.runway_notes = Some(notes);
                // not handed to the sync task again: this is its own bookkeeping
                self.agenda.requests.save_quiet(&req)?;
                Ok("saved".into())
            }
            AgendaOp::RunwayLocal => {
                let all: Vec<crate::runway::LocalRequest> = self
                    .agenda
                    .requests
                    .list()
                    .iter()
                    .map(crate::runway::LocalRequest::of)
                    .collect();
                serde_json::to_string(&all).map_err(|e| e.to_string())
            }
            AgendaOp::RunwayPushPending => {
                let n = self.agenda.requests.push_pending();
                Ok(format!("{n} handed to runway's sync task"))
            }
            AgendaOp::NoticesPending => {
                // those only shown (limits) are not hers to tell
                let pending: Vec<NoticeRecord> = self
                    .agenda
                    .notices
                    .pending_spoken()
                    .into_iter()
                    .cloned()
                    .collect();
                if pending.is_empty() {
                    return Ok("Nothing new: no notices are waiting.".into());
                }
                let ids: Vec<String> = pending.iter().map(|n| n.notice_id.clone()).collect();
                self.agenda.notices.mark_delivered(&ids, now, "tool");
                let lines: Vec<String> = pending
                    .iter()
                    .map(|n| {
                        format!(
                            "- ({}) {}{}",
                            notices::priority_str(n.priority),
                            n.text,
                            n.request_id
                                .as_deref()
                                .map(|r| format!(" [request {r}]"))
                                .unwrap_or_default()
                        )
                    })
                    .collect();
                Ok(format!(
                    "Waiting notices (now marked as told; tell them in your answer):\n{}",
                    lines.join("\n")
                ))
            }
            AgendaOp::NoticeAdd(a) => {
                let priority = notices::parse_priority(a.priority.as_deref())?;
                if from_background && priority == NoticePriority::Urgent {
                    return Err(BACKGROUND_NO_MORE.into());
                }
                let text = a.text.trim();
                if text.is_empty() {
                    return Err("a notice needs a text".into());
                }
                let id = self.agenda.notices.add(text, priority, None, now);
                Ok(format!(
                    "Notice {id} ({}) queued; the core tells it when the moment fits.",
                    notices::priority_str(priority)
                ))
            }
        }
    }

    // ---- the timer ----

    /// Every second: due requests, then notices.
    pub(super) fn agenda_tick(&mut self) {
        let now = self.agenda_now();
        if !self.agenda.recovered {
            self.agenda.recovered = true;
            let busy = self.agenda.busy_requests();
            let interrupted: Vec<String> = self
                .agenda
                .requests
                .list()
                .into_iter()
                .filter(|r| {
                    r.header.background
                        && r.header.state == RequestState::Open
                        && r.run_interrupted()
                        && !busy.contains(r.id())
                })
                .map(|r| r.id().to_string())
                .collect();
            for id in interrupted {
                info!(
                    request_id = id,
                    "background run interrupted by a restart, planned again"
                );
                self.plan_background_run(&id, Some("nach einem Neustart wieder aufgenommen"));
            }
            // step 8: what did not reach runway before the core stopped goes there now
            let n = self.agenda.requests.push_pending();
            if n > 0 {
                info!(requests = n, "requests handed to runway after the start");
            }
        }
        let busy = self.agenda.busy_requests();
        let all = self.agenda.requests.list();
        for due in requests::due(&all, now, &busy) {
            self.fire_due(due, now);
        }
        self.deliver_notices();
    }

    fn fire_due(&mut self, due: requests::Due, now: DateTime<Utc>) {
        let tz = self.agenda.tz;
        let Ok(mut req) = self.agenda.requests.get(&due.id) else {
            return;
        };
        req.header.wake_at = None;
        let mut notes = Vec::new();
        if let Some(remind) = &due.remind {
            let text = match requests::missed_prefix(due.wake_at, now, tz) {
                Some(p) => format!("{p} {remind}"),
                None => remind.clone(),
            };
            // a reminder has a time: urgent, so it comes on time
            let id =
                self.agenda
                    .notices
                    .add(&text, NoticePriority::Urgent, Some(due.id.clone()), now);
            notes.push(format!("Erinnerung fällig ({id}): „{text}“"));
            if !req.header.background {
                req.header.state = RequestState::Done;
                notes.push("erledigt".into());
            }
            info!(request_id = due.id, notice_id = id, "reminder due");
        }
        if notes.is_empty() {
            notes.push("fällig".into());
        }
        req.note(now, tz, &notes.join("; "));
        if let Err(e) = self.agenda.requests.save(&req) {
            warn!("cannot write request {}: {e}", due.id);
            return;
        }
        if due.background {
            self.plan_background_run(&due.id, None);
        }
    }

    // ---- tact ----

    pub(super) fn mark_activity(&mut self) {
        self.agenda.last_activity = self.agenda_now();
    }

    /// `audio_state` from the sound service.
    pub(super) fn on_audio_phase(&mut self, phase: AudioPhase) {
        self.agenda.audio_phase = phase;
        if matches!(phase, AudioPhase::Speaking | AudioPhase::Idle) {
            self.agenda.speech_handed = None;
        }
        self.mark_activity();
        self.deliver_notices();
    }

    /// The talk key.
    pub(super) fn on_talk_tact(&mut self, action: TalkAction) {
        // after `stop` the sound service still transcribes (it says so with `audio_state`)
        self.agenda.talk_held = action == TalkAction::Start;
        self.mark_activity();
        if action == TalkAction::Start {
            self.session_yield();
        }
    }

    pub(super) fn tact_state(&self, now: DateTime<Utc>) -> TactState {
        let turn_busy = self.running.is_some() || !self.queue.is_empty();
        let audio_there = self.clients.values().any(|c| c.name == AUDIO_CLIENT);
        let phase = self.agenda.audio_phase;
        let recording = self.agenda.talk_held
            || phase == AudioPhase::Listening
            || (phase == AudioPhase::Transcribing && !turn_busy);
        let speaking = audio_there
            && (phase == AudioPhase::Speaking
                || self
                    .agenda
                    .speech_handed
                    .is_some_and(|t| now - t < SPEECH_HANDED_GRACE));
        let turn_speaks = self
            .running
            .as_ref()
            .is_some_and(|t| !t.cancel_requested && t.speech.as_ref().is_some_and(|s| s.play));
        let quiet = self
            .agenda
            .config
            .quiet_hours
            .is_some_and(|q| q.contains(now.with_timezone(&self.agenda.tz).time()));
        TactState {
            recording,
            confirm_open: self.confirm_open(),
            speaking,
            turn_busy,
            turn_speaks,
            last_activity: self.agenda.last_activity,
            someone_there: self.clients.values().any(|c| c.role == Role::Surface),
            quiet,
        }
    }

    /// Tell waiting notices if the rules of tact allow it now.
    pub(super) fn deliver_notices(&mut self) {
        let now = self.agenda_now();
        self.show_silent_notices(now);
        let st = self.tact_state(now);
        let plan = notices::plan(
            &self.agenda.notices.pending_spoken(),
            &st,
            now,
            self.agenda.config.calm,
        );
        match plan {
            Plan::Wait => {}
            Plan::Standalone(ids) => self.tell_standalone(&ids, now),
            Plan::InTurn(ids) => self.tell_in_running_turn(&ids, now),
        }
    }

    /// Limit notices of priority `low`: `notice` to the surfaces, nothing is spoken (no
    /// `speak`), and they do not count as something Archy said. They make no sound, so they need
    /// no calm moment, only a surface that shows them.
    fn show_silent_notices(&mut self, now: DateTime<Utc>) {
        if !self.clients.values().any(|c| c.role == Role::Surface) {
            return;
        }
        let recs: Vec<NoticeRecord> = self
            .agenda
            .notices
            .pending_silent()
            .into_iter()
            .cloned()
            .collect();
        if recs.is_empty() {
            return;
        }
        info!(notices = ?recs.iter().map(|n| &n.notice_id).collect::<Vec<_>>(), "limit notices shown");
        self.broadcast_notices(&recs);
        let ids: Vec<String> = recs.iter().map(|n| n.notice_id.clone()).collect();
        self.agenda.notices.mark_delivered(&ids, now, "shown");
        self.write_notices_to_conversation(&recs, "shown", now);
    }

    fn records(&self, ids: &[String]) -> Vec<NoticeRecord> {
        ids.iter()
            .filter_map(|id| self.agenda.notices.get(id).cloned())
            .collect()
    }

    /// `notice` to the surfaces and `speak` (with a speech id of its own, closed with `done` so
    /// `audio` lets it play to the end).
    fn tell_standalone(&mut self, ids: &[String], now: DateTime<Utc>) {
        let recs = self.records(ids);
        if recs.is_empty() {
            return;
        }
        let texts = notices::spoken_texts(&recs.iter().collect::<Vec<_>>());
        let speech_id = format!("notice-{}", uuid::Uuid::new_v4());
        info!(notices = ?ids, speech_id, "notices told");
        self.broadcast_notices(&recs);
        // one `speak` per notice: they are short, and „Übrigens:“ stays with its sentence
        let mut speech = Speech::new(true);
        let events: Vec<Event> = texts
            .iter()
            .map(|t| speech.speak(&speech_id, t.clone()))
            .collect();
        for e in events {
            self.broadcast(e);
        }
        self.broadcast(Event::Done {
            turn_id: speech_id,
            text: texts.join(" "),
            timings: Timings::default(),
            cost_usd: None,
            usage: Usage::default(),
            cancelled: false,
        });
        if self.clients.values().any(|c| c.name == AUDIO_CLIENT) {
            self.agenda.speech_handed = Some(now);
        }
        self.after_told(&recs, &texts, "spoken", now);
    }

    /// Urgent notices while a spoken turn runs: after the sentences it has said so far.
    fn tell_in_running_turn(&mut self, ids: &[String], now: DateTime<Utc>) {
        let Some(turn_id) = self.running.as_ref().map(|t| t.id.clone()) else {
            return;
        };
        let recs = self.records(ids);
        let texts = notices::spoken_texts(&recs.iter().collect::<Vec<_>>());
        info!(notices = ?ids, turn_id, "notices told in the running turn");
        for t in &texts {
            self.speak_in_turn(&turn_id, t.clone());
        }
        self.broadcast_notices(&recs);
        self.after_told(&recs, &texts, "turn", now);
    }

    fn broadcast_notices(&self, recs: &[NoticeRecord]) {
        for n in recs {
            self.broadcast(Event::Notice {
                notice_id: n.notice_id.clone(),
                text: n.text.clone(),
                priority: n.priority,
                request_id: n.request_id.clone(),
                kind: n.kind.clone(),
            });
        }
    }

    fn write_notices_to_conversation(&self, recs: &[NoticeRecord], via: &str, now: DateTime<Utc>) {
        for n in recs {
            let mut record = json!({
                "ts_ms": now.timestamp_millis(),
                "conversation_id": self.conversation_id,
                "kind": "notice",
                "role": "assistant",
                "notice_id": n.notice_id,
                "priority": n.priority,
                "request_id": n.request_id,
                "text": n.text,
                "via": via,
            });
            if let Some(kind) = &n.kind {
                record["notice_kind"] = json!(kind);
            }
            if let Err(e) = self.store.append_conversation(&record) {
                warn!("cannot write conversation: {e:#}");
            }
        }
    }

    /// Mark as told, write to the conversation, remember for the thinker's next main turn.
    fn after_told(
        &mut self,
        recs: &[NoticeRecord],
        texts: &[String],
        via: &str,
        now: DateTime<Utc>,
    ) {
        let ids: Vec<String> = recs.iter().map(|n| n.notice_id.clone()).collect();
        self.agenda.notices.mark_delivered(&ids, now, via);
        self.write_notices_to_conversation(recs, via, now);
        self.agenda.told.extend(texts.iter().cloned());
        self.mark_activity();
    }

    /// At the end of a turn of the person: the collected `low` notices („Übrigens: …“) are
    /// spoken after the answer. Returns them; [`Hub::told_after_turn`] sends the `notice`s
    /// after `done`.
    pub(super) fn lows_at_turn_end(&mut self, turn: &mut Turn) -> Vec<NoticeRecord> {
        let now = self.agenda_now();
        let st = self.tact_state(now);
        if st.recording || turn.source == Source::Background {
            return Vec::new();
        }
        let ids = notices::lows_for_turn_end(&self.agenda.notices.pending_spoken(), st.quiet);
        let recs = self.records(&ids);
        if recs.is_empty() {
            return recs;
        }
        let texts = notices::spoken_texts(&recs.iter().collect::<Vec<_>>());
        if let Some(speech) = turn.speech.as_mut() {
            let events: Vec<Event> = texts
                .iter()
                .map(|t| speech.speak(&turn.id, t.clone()))
                .collect();
            for e in events {
                self.broadcast(e);
            }
        }
        recs
    }

    pub(super) fn told_after_turn(&mut self, recs: Vec<NoticeRecord>) {
        if recs.is_empty() {
            return;
        }
        let now = self.agenda_now();
        let texts = notices::spoken_texts(&recs.iter().collect::<Vec<_>>());
        info!(notices = ?recs.iter().map(|n| &n.notice_id).collect::<Vec<_>>(), "low notices told at the end of a turn");
        self.broadcast_notices(&recs);
        self.after_told(&recs, &texts, "turn", now);
    }

    /// A turn of the person ended: activity, and its answer may still sound.
    pub(super) fn turn_ended_tact(&mut self, spoke: bool) {
        let now = self.agenda_now();
        if spoke && self.clients.values().any(|c| c.name == AUDIO_CLIENT) {
            self.agenda.speech_handed = Some(now);
        }
        self.agenda.last_activity = now;
    }

    /// The text of a main turn for the thinker: what Archy said by herself since the last one
    /// goes in front, so the main session knows it.
    pub(super) fn main_think_text(&mut self, text: &str) -> String {
        if self.agenda.told.is_empty() {
            return text.to_string();
        }
        let told: Vec<String> = self
            .agenda
            .told
            .drain(..)
            .map(|t| format!("„{t}“"))
            .collect();
        format!(
            "[Seit deiner letzten Antwort hast du von dir aus gesagt: {}]\n{text}",
            told.join(" ")
        )
    }
}

#[cfg(test)]
mod tests;
