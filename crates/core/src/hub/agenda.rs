//! Step 7 inside the hub: requests and their timer, runs in the background and dream lanes, and
//! notices told with tact. The file formats and the rules themselves are in
//! [`crate::requests`] and [`crate::notices`]; this module wires them to the hub's state.
//!
//! Lanes: the person's turns run in the hub's main queue (`running`/`queue`). A `background`
//! run (a request Archy works on) and a `dream` run (the nightly look back) each have a slot of
//! their own here, at most one run per lane at a time, the rest waits in the lane's queue. They
//! never block or cancel the person's turns and are not cancelled by them; they are not spoken
//! and send no `understood`/`say`/`done` to the surfaces. Their tool calls go through the same
//! guardian with the lane's rules ([`lane_policy`]).

use std::{collections::HashSet, path::Path};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use protocol::{AudioPhase, Lane, NoticePriority};
use serde::{Deserialize, Serialize};

use super::*;
use crate::{
    clock::{Clock, SystemClock},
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
     (memory_list, memory_update, memory_forget), dream_report und Lesen von Dateien \
     (Read, Grep, Glob) erlaubt.";
/// Core tools a dream run may use. No `memory_add`: the dream compacts, it invents nothing.
pub const DREAM_CORE_TOOLS: [&str; 12] = [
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
];
/// Other tools a dream run may use: local reading only (no web, no subagents, no Bash).
pub const DREAM_READ_TOOLS: [&str; 5] = ["Read", "Grep", "Glob", "LS", "NotebookRead"];
/// Core tools a background run may use: its request, reading, a calm notice. Not memory,
/// personas, the dream's proposals, notices of others or the stage.
pub const BACKGROUND_CORE_TOOLS: [&str; 12] = [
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
];
/// Tools that only write files (Claude Code's own).
const FILE_WRITE_TOOLS: [&str; 4] = ["Write", "Edit", "MultiEdit", "NotebookEdit"];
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
}

impl Default for AgendaConfig {
    fn default() -> Self {
        Self {
            background_budget_usd: 0.5,
            background_daily_usd: 2.0,
            quiet_hours: notices::DEFAULT_QUIET_HOURS.parse().ok(),
            calm: notices::CALM,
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
}

#[derive(Debug, Default)]
pub(super) struct LaneSlot {
    pub running: Option<LaneRun>,
    pub queue: VecDeque<LaneRun>,
}

#[derive(Debug)]
struct Grant {
    /// Tool name without `mcp__archentic__`.
    tool: String,
    turn_id: String,
    at: Instant,
}

/// The step 7 state of the hub.
pub(super) struct Agenda {
    pub requests: RequestStore,
    pub notices: NoticeQueue,
    pub clock: Arc<dyn Clock>,
    pub config: AgendaConfig,
    tz: Tz,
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
    data_dir: std::path::PathBuf,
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
            data_dir: data_dir.to_path_buf(),
        }
    }

    fn today(&self) -> chrono::NaiveDate {
        self.clock.now().with_timezone(&self.tz).date_naive()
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

    fn slot_mut(&mut self, lane: Lane) -> Option<&mut LaneSlot> {
        match lane {
            Lane::Main => None,
            Lane::Background => Some(&mut self.background),
            Lane::Dream => Some(&mut self.dream),
        }
    }

    /// The running lane run with this turn id.
    pub(super) fn run_mut(&mut self, turn_id: &str) -> Option<&mut LaneRun> {
        [&mut self.background, &mut self.dream]
            .into_iter()
            .find_map(|s| s.running.as_mut().filter(|r| r.turn_id == turn_id))
    }

    fn run(&self, turn_id: &str) -> Option<&LaneRun> {
        [&self.background, &self.dream]
            .into_iter()
            .find_map(|s| s.running.as_ref().filter(|r| r.turn_id == turn_id))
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

/// The guardian's extra rules for a lane: `Some((reason for the log, message to the model))`
/// denies the call. `main` has none.
pub fn lane_policy(
    lane: Lane,
    tool: &str,
    input: &serde_json::Value,
    a: &guardian::Assessment,
    request_id: Option<&str>,
) -> Option<(String, String)> {
    let core = tool.strip_prefix("mcp__archentic__");
    let id = request_id.unwrap_or("<id>");
    match lane {
        Lane::Main => None,
        Lane::Background => {
            if matches!(core, Some("stage_show" | "stage_update" | "stage_clear")) {
                return Some((
                    "denied: background lane, nothing on the stage".into(),
                    BACKGROUND_NO_STAGE.into(),
                ));
            }
            if let Some(name) = core.filter(|n| risk::CORE_TOOLS.contains(n)) {
                if !BACKGROUND_CORE_TOOLS.contains(&name) {
                    return Some((
                        format!("denied: background lane may not use {name}"),
                        BACKGROUND_NOT_HERE.into(),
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
                    return Some((
                        format!(
                            "denied: background lane, {name} would start more work or be urgent"
                        ),
                        BACKGROUND_NO_MORE.into(),
                    ));
                }
            }
            if a.needs_confirmation() {
                return Some((
                    format!(
                        "denied: background lane, {} needs the person ({})",
                        a.risk.as_str(),
                        a.reason
                    ),
                    BACKGROUND_ASK.replace("{id}", id),
                ));
            }
            // a change only to files: no program, script or module action nobody watches
            let changes = matches!(a.risk, Risk::Change | Risk::Final);
            let file_only = FILE_WRITE_TOOLS.contains(&tool)
                || (tool == "Bash"
                    && risk::only_local_file_commands(
                        input.get("command").and_then(|c| c.as_str()).unwrap_or(""),
                    ));
            (changes && !file_only).then(|| {
                (
                    format!(
                        "denied: background lane, {} runs more than a file change ({})",
                        a.risk.as_str(),
                        a.reason
                    ),
                    BACKGROUND_NO_PROGRAMS.replace("{id}", id),
                )
            })
        }
        Lane::Dream => {
            let allowed = match core {
                Some(name) => DREAM_CORE_TOOLS.contains(&name),
                None => DREAM_READ_TOOLS.contains(&tool) && a.risk == Risk::Read && !a.deferred,
            };
            (!allowed).then(|| {
                (
                    format!("denied: dream lane allows only memory tools, dream_report and reading files ({tool})"),
                    DREAM_DENIED.into(),
                )
            })
        }
    }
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

    fn agenda_now(&self) -> DateTime<Utc> {
        self.agenda.clock.now()
    }

    // ---- hooks for other parts of step 7 ----

    /// HOOK (step 7, memory and persona): fill `ctx.memory`/`ctx.memory_rev` (memory and
    /// lessons, at most 8000 characters) and `ctx.persona`/`ctx.persona_rev` (the active
    /// persona) for every `think` the core sends — main turns ([`Hub::try_start`]) and lane runs
    /// ([`Hub::start_lanes`]) alike. Nothing is filled here yet; the memory and persona builders
    /// add it.
    pub(super) fn fill_think_context(&self, ctx: &mut ThinkContext, lane: Lane) {
        let _ = lane;
        *ctx = self.with_personal_context(std::mem::take(ctx));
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
            None if self.agenda.dream.running.is_some() => Some(Lane::Dream),
            None => None,
        };
        let ctx = crate::dream::OpContext { lane };
        let now = self.agenda_now();
        let mut requests = DreamRequests {
            requests: &mut self.agenda.requests,
            now,
        };
        let mut notices = DreamNotices {
            notices: &mut self.agenda.notices,
            now,
        };
        self.dream.apply(op, &ctx, &mut requests, &mut notices)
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

    /// Start the next waiting run of every free lane (if a thinker is there). A queued run that
    /// is no longer wanted is dropped and the next one of its lane is tried.
    pub(super) fn start_lanes(&mut self) {
        let Some(thinker) = self.thinker else { return };
        for lane in [Lane::Background, Lane::Dream] {
            if let Some(run) = self.next_lane_run(lane) {
                self.send_lane_run(thinker, lane, run);
            }
        }
    }

    /// The next run of a free lane that may start now (requests that are no longer active and
    /// background runs over today's budget are dropped on the way).
    fn next_lane_run(&mut self, lane: Lane) -> Option<LaneRun> {
        loop {
            let slot = self.agenda.slot_mut(lane)?;
            if slot.running.is_some() {
                return None;
            }
            let mut run = slot.queue.pop_front()?;
            if lane != Lane::Background {
                return Some(run);
            }
            let Some(rid) = run.request_id.clone() else {
                return Some(run);
            };
            let now = self.agenda_now();
            let tz = self.agenda.tz;
            match self.agenda.requests.get(&rid) {
                Ok(mut req) if req.header.state.is_active() || !run.text.is_empty() => {
                    if self.agenda.spent_today() >= self.agenda.config.background_daily_usd {
                        self.background_over_budget(&mut req, now);
                        continue;
                    }
                    if run.text.is_empty() {
                        run.text = requests::background_prompt(&req);
                    }
                    run.resume_session = req.header.session_id.clone();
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
        let today = now.with_timezone(&tz).date_naive();
        if self.agenda.budget_told != Some(today) {
            self.agenda.budget_told = Some(today);
            let title = req.header.title.clone();
            self.agenda.notices.add(
                &format!(
                    "Für heute ist das Geld für Arbeit im Hintergrund aufgebraucht. An „{title}“ mache ich morgen früh weiter."
                ),
                NoticePriority::Normal,
                Some(rid),
                now,
            );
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
            },
        );
        run.started = Some(Instant::now());
        if let Some(slot) = self.agenda.slot_mut(lane) {
            slot.running = Some(run);
        }
    }

    /// Plan a background run of a request (now, or behind the running one).
    fn plan_background_run(&mut self, request_id: &str, why: Option<&str>) {
        let waits = self.agenda.background.running.is_some() || self.thinker.is_none();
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
            } => {
                let origin = Origin::Thinker { client, request_id };
                if self.agenda.run(&turn_id).is_none_or(|r| r.cancel_requested) {
                    let reason = "denied: the lane run is cancelled".to_string();
                    let assessment = Assessment {
                        risk: Risk::Never,
                        base: Risk::Never,
                        reason: reason.clone(),
                        question: None,
                        deferred: true,
                    };
                    let auth =
                        self.add_auth(origin, "permission", tool, input, Some(turn_id), assessment);
                    self.finish(auth, false, Vec::new(), reason, Some(TURN_CANCELLED.into()));
                    return;
                }
                self.authorize_lane(origin, "permission", tool, input, None, turn_id, lane);
            }
            Event::ThinkDone {
                cost_usd,
                usage,
                session_id,
                cancelled,
                ..
            } => self.complete_lane(
                lane,
                Outcome {
                    cost_usd,
                    usage,
                    session_id,
                    cancelled,
                    error: None,
                },
            ),
            Event::ThinkError {
                message, cost_usd, ..
            } => {
                warn!(?lane, message, "thinker error in a lane run");
                self.complete_lane(
                    lane,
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
        declared_risk: Option<&str>,
        turn_id: String,
        lane: Lane,
    ) {
        let assessment = match &self.guardian_env {
            Some(env) => guardian::assess_in(env, &tool, &input, declared_risk),
            None => guardian::assess(&tool, &input, declared_risk),
        };
        let request_id = self.agenda.run(&turn_id).and_then(|r| r.request_id.clone());
        let deny = lane_policy(lane, &tool, &input, &assessment, request_id.as_deref());
        let never = assessment.risk == Risk::Never;
        let reason = assessment.reason.clone();
        let name = core_tool_name(&tool).to_string();
        let is_core = tool.starts_with("mcp__archentic__");
        let id = self.add_auth(origin, kind, tool, input, Some(turn_id.clone()), assessment);
        if let Some((reason, message)) = deny {
            self.finish(id, false, Vec::new(), reason, Some(message));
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

    /// The turn id of the run that runs in `lane` right now (main: the person's turn).
    fn lane_turn(&self, lane: Lane) -> Option<String> {
        match lane {
            Lane::Main => self.running.as_ref().map(|t| t.id.clone()),
            Lane::Background => self
                .agenda
                .background
                .running
                .as_ref()
                .map(|r| r.turn_id.clone()),
            Lane::Dream => self
                .agenda
                .dream
                .running
                .as_ref()
                .map(|r| r.turn_id.clone()),
        }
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
    ) -> Result<(), tokio::sync::oneshot::Sender<Authorization>> {
        let found = match lane {
            Some(Lane::Main) => None,
            Some(l) => match self.lane_turn(l) {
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
    ) -> Option<String> {
        match lane {
            Some(l) => {
                let turn = self.lane_turn(l)?;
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

    /// End the running run of a lane.
    fn complete_lane(&mut self, lane: Lane, outcome: Outcome) {
        let Some(mut run) = self.agenda.slot_mut(lane).and_then(|s| s.running.take()) else {
            return;
        };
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
            Lane::Dream => self.on_dream_done(&run, &outcome),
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
        let Some(rid) = run.request_id.as_deref() else {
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
            if !run.asked {
                req.header.state = RequestState::Waiting;
                notice = Some(format!(
                    "Bei „{title}“ bin ich mit dem Geld für einen Lauf nicht fertig geworden. Soll ich weitermachen?"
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
            self.agenda
                .notices
                .add(&text, NoticePriority::Normal, Some(rid.to_string()), now);
        }
    }

    /// The thinker went away: running lane runs are tried once more when one is back.
    pub(super) fn lanes_thinker_lost(&mut self) {
        for lane in [Lane::Background, Lane::Dream] {
            let Some(mut run) = self.agenda.slot_mut(lane).and_then(|s| s.running.take()) else {
                continue;
            };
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
                let slot_run = run;
                if let Some(slot) = self.agenda.slot_mut(lane) {
                    slot.running = Some(slot_run);
                }
                self.complete_lane(
                    lane,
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
        let Some(lane) = self
            .agenda
            .run(turn_id)
            .filter(|r| r.cancel_requested)
            .map(|r| r.lane)
        else {
            return false;
        };
        warn!(
            turn_id,
            "thinker did not confirm interrupt of a lane run, closing it"
        );
        self.complete_lane(
            lane,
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
                let req = self.agenda.requests.open(&a, now)?;
                let id = req.id().to_string();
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
                    .as_mut()
                    .filter(|r| r.request_id.as_deref() == Some(id.as_str()));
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
            AgendaOp::NoticesPending => {
                let pending: Vec<NoticeRecord> =
                    self.agenda.notices.pending().into_iter().cloned().collect();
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
    }

    fn tact_state(&self, now: DateTime<Utc>) -> TactState {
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
        let st = self.tact_state(now);
        let plan = notices::plan(
            &self.agenda.notices.pending(),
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
            });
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
        for n in recs {
            let record = json!({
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
            if let Err(e) = self.store.append_conversation(&record) {
                warn!("cannot write conversation: {e:#}");
            }
        }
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
        let ids = notices::lows_for_turn_end(&self.agenda.notices.pending(), st.quiet);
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
