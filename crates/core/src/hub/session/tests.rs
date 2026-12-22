//! The fresh main session (step 7b) in the hub: size, due, the moments to switch, the hidden
//! handover turn and the first turn of the new session, with a fake clock and a simulated
//! thinker.

use std::path::PathBuf;

use chrono::TimeZone;
use protocol::{Envelope, Lane, Role, SessionAction, Usage};
use serde_json::json;

use super::*;
use crate::{
    clock::FakeClock,
    snapshot::{BoxFuture, SnapshotOutcome, Snapshotter},
};

struct NoSnap;

impl Snapshotter for NoSnap {
    fn take(&self, _d: String, _u: String) -> BoxFuture<SnapshotOutcome> {
        Box::pin(async {
            SnapshotOutcome {
                taken: vec!["root#1".into()],
                errors: Vec::new(),
            }
        })
    }
}

struct F {
    hub: Hub,
    clock: Arc<FakeClock>,
    _rx: mpsc::UnboundedReceiver<HubMsg>,
    dir: PathBuf,
}

/// Berlin local time in December 2026.
fn berlin(d: u32, h: u32, m: u32) -> DateTime<Utc> {
    chrono_tz::Europe::Berlin
        .with_ymd_and_hms(2026, 12, d, h, m, 0)
        .unwrap()
        .with_timezone(&Utc)
}

fn fixture(dir: &Path, at: DateTime<Utc>) -> F {
    let (handle, rx) = channel();
    let clock = Arc::new(FakeClock::new(at));
    let mut hub = Hub::new(
        Store::open(dir).unwrap(),
        "Europe/Berlin".into(),
        std::time::Duration::from_millis(50),
        handle,
    )
    .unwrap()
    .with_snapshotter(Arc::new(NoSnap))
    .with_clock(clock.clone())
    .with_session_fresh_tokens(150_000);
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
        _rx: rx,
        dir: dir.to_path_buf(),
    }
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
    drain(&mut rx);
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

fn tick_at(f: &mut F, at: DateTime<Utc>) {
    f.clock.set(at);
    f.hub.handle(HubMsg::AgendaTick);
}

/// `think` as the thinker gets it.
struct Think {
    turn_id: String,
    text: String,
    context: ThinkContext,
    lane: Lane,
    fresh: bool,
}

fn thinks(events: &[Event]) -> Vec<Think> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Think {
                turn_id,
                text,
                context,
                lane,
                fresh_session,
                ..
            } => Some(Think {
                turn_id: turn_id.clone(),
                text: text.clone(),
                context: context.clone(),
                lane: *lane,
                fresh: *fresh_session,
            }),
            _ => None,
        })
        .collect()
}

fn ask(f: &mut F, text: &str) {
    send(
        f,
        1,
        Event::Ask {
            text: text.into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
}

/// The simulated thinker answers a turn: text, then `think_done` with a usage whose input
/// including cache is `context` tokens.
fn answer(f: &mut F, turn: &str, text: &str, context: u64) {
    send(
        f,
        3,
        Event::ThinkDelta {
            turn_id: turn.into(),
            text: text.into(),
        },
    );
    send(
        f,
        3,
        Event::ThinkDone {
            turn_id: turn.into(),
            cost_usd: Some(0.01),
            usage: Usage {
                input_tokens: Some(10),
                output_tokens: Some(50),
                cache_read_tokens: Some(context.saturating_sub(510)),
                cache_write_tokens: Some(500),
                context_tokens: None,
            },
            session_id: Some("sess-main".into()),
            cancelled: false,
            tempo: None,
        },
    );
}

/// One whole turn of the person; returns what the thinker got.
fn turn(f: &mut F, t: &mut mpsc::UnboundedReceiver<Envelope>, q: &str, a: &str, ctx: u64) -> Think {
    ask(f, q);
    let mut th = thinks(&drain(t));
    assert_eq!(th.len(), 1, "one think for „{q}“");
    let th = th.remove(0);
    answer(f, &th.turn_id, a, ctx);
    th
}

fn session_op(f: &mut F, op: SessionOp, lane: Option<Lane>) -> Result<String, String> {
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Session { op, reply, lane });
    rx.try_recv().expect("answered at once")
}

fn permission(f: &mut F, id: &str, turn: &str, tool: &str) {
    send(
        f,
        3,
        Event::PermissionRequest {
            request_id: id.into(),
            turn_id: Some(turn.into()),
            tool: tool.into(),
            input: json!({}),
            cwd: None,
        },
    );
}

fn decision(events: &[Event], id: &str) -> Option<(bool, Option<String>)> {
    events.iter().find_map(|e| match e {
        Event::PermissionDecision {
            request_id,
            allow,
            message,
            ..
        } if request_id == id => Some((*allow, message.clone())),
        _ => None,
    })
}

fn interrupted(events: &[Event], id: &str) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Interrupt { turn_id } if turn_id == id))
}

/// Nothing of a turn reaches the surfaces.
fn nothing_shown(events: &[Event]) {
    for e in events {
        assert!(
            !matches!(
                e,
                Event::Understood { .. }
                    | Event::Say { .. }
                    | Event::Speak { .. }
                    | Event::Working { .. }
                    | Event::Done { .. }
                    | Event::Error { .. }
            ),
            "the surface got {e:?}"
        );
    }
}

fn conversation_lines(f: &F) -> usize {
    std::fs::read_to_string(f.dir.join(crate::store::CONVERSATION_FILE))
        .unwrap_or_default()
        .lines()
        .count()
}

/// A hub with a surface (1) and a thinker (3) whose main session is due since 15:00 on
/// 2026-12-02 after a turn about the Brocken.
fn due_session(
    dir: &Path,
) -> (
    F,
    mpsc::UnboundedReceiver<Envelope>,
    mpsc::UnboundedReceiver<Envelope>,
) {
    let mut f = fixture(dir, berlin(2, 14, 0));
    let s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    turn(&mut f, &mut t, "Guten Tag", "Hallo Emma.", 40_000);
    assert!(!f.hub.session.state.is_due());
    assert_eq!(f.hub.session.state.tokens, 40_000);
    f.clock.set(berlin(2, 15, 0));
    turn(
        &mut f,
        &mut t,
        "Wir planen eine Wanderung auf den Brocken am Samstag.",
        "Schön, Samstag auf den Brocken.",
        151_000,
    );
    assert!(f.hub.session.state.is_due());
    (f, s, t)
}

#[tokio::test]
async fn size_and_due_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let (f, _s, _t) = due_session(dir.path());
        let info = f.hub.session_info();
        assert_eq!(
            (info.tokens, info.threshold, info.due),
            (151_000, 150_000, true)
        );
        assert_eq!(info.due_since.as_deref(), Some("2026-12-02T15:00:00+01:00"));
        assert!(info.last_handover.is_none());
    }
    let f = fixture(dir.path(), berlin(2, 16, 0));
    let info = f.hub.session_info();
    assert!(info.due);
    assert_eq!(info.tokens, 151_000);
}

#[tokio::test]
async fn by_night_the_old_session_writes_its_note_and_the_next_turn_starts_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, mut s, mut t) = due_session(dir.path());
    // due alone is not enough by day
    tick_at(&mut f, berlin(2, 18, 0));
    assert!(thinks(&drain(&mut t)).is_empty());
    // night, but someone talked a few minutes ago
    f.clock.set(berlin(2, 23, 0));
    turn(&mut f, &mut t, "Gute Nacht", "Schlaf gut.", 152_000);
    drain(&mut s);
    tick_at(&mut f, berlin(2, 23, 29));
    assert!(thinks(&drain(&mut t)).is_empty());
    let lines_before = conversation_lines(&f);
    // 30 minutes of calm in the night: the hidden turn of the old session
    tick_at(&mut f, berlin(2, 23, 30));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    let h = &th[0];
    assert_eq!(h.lane, Lane::Main, "the old main session itself");
    assert_eq!(h.context.source, Source::Background);
    assert!(!h.fresh);
    assert!(h.context.handover.is_none());
    assert_eq!(h.text, crate::session::HANDOVER_TASK);
    assert!(h.text.contains("handover_write"));
    assert!(f.hub.session_info().handover_running);
    // only reading and the note
    permission(&mut f, "p1", &h.turn_id, "mcp__archentic__notice_add");
    permission(&mut f, "p2", &h.turn_id, "Write");
    permission(&mut f, "p3", &h.turn_id, "mcp__archentic__handover_write");
    permission(
        &mut f,
        "p4",
        &h.turn_id,
        "mcp__archentic__conversation_search",
    );
    let ev = drain(&mut t);
    let (allow, message) = decision(&ev, "p1").unwrap();
    assert!(!allow);
    assert_eq!(message.as_deref(), Some(crate::session::HANDOVER_ONLY));
    assert!(!decision(&ev, "p2").unwrap().0);
    assert!(decision(&ev, "p3").unwrap().0);
    assert!(decision(&ev, "p4").unwrap().0);
    // the session tools of the person are not for other lanes
    assert!(session_op(&mut f, SessionOp::Fresh, Some(Lane::Background)).is_err());
    let r = session_op(
        &mut f,
        SessionOp::HandoverWrite("# Übergabe\nBrocken am Samstag.".into()),
        Some(Lane::Main),
    )
    .unwrap();
    assert!(r.contains("2026-12-02-2330.md"), "{r}");
    let note = dir.path().join("handover/2026-12-02-2330.md");
    assert!(note.exists());
    send(
        &mut f,
        3,
        Event::ThinkTool {
            turn_id: h.turn_id.clone(),
            tool: "mcp__archentic__handover_write".into(),
            input: json!({}),
        },
    );
    answer(&mut f, &h.turn_id, "Notiz geschrieben.", 153_000);
    // nothing of it reached the surface or the conversation
    nothing_shown(&drain(&mut s));
    assert_eq!(conversation_lines(&f), lines_before);
    let info = f.hub.session_info();
    assert!(info.pending_fresh && !info.handover_running);
    assert!(info.last_handover.unwrap().ends_with("2026-12-02-2330.md"));
    // the core may restart in between; the person corrects the note
    drop(f);
    std::fs::write(
        &note,
        "# Übergabe\nBrocken am Samstag, 9 Uhr ab Schierke.\n",
    )
    .unwrap();
    let mut f = fixture(dir.path(), berlin(3, 7, 59));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    tick_at(&mut f, berlin(3, 8, 0));
    assert!(thinks(&drain(&mut t)).is_empty(), "no second handover");
    // the morning: the next turn of the person starts fresh
    ask(&mut f, "Woran waren wir gerade?");
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert!(th[0].fresh);
    assert_eq!(th[0].lane, Lane::Main);
    assert_eq!(th[0].text, "Woran waren wir gerade?");
    let handover = th[0].context.handover.as_deref().unwrap();
    assert!(handover.contains("9 Uhr ab Schierke"), "re-read from disk");
    assert!(handover.contains("Mensch: Wir planen eine Wanderung auf den Brocken am Samstag."));
    assert!(handover.contains("Du: Schön, Samstag auf den Brocken."));
    assert!(
        handover.contains("## Die letzten 3 Wortwechsel im Wortlaut"),
        "{handover}"
    );
    assert!(
        !handover.contains("Notiz geschrieben"),
        "the hidden turn is not an exchange"
    );
    answer(&mut f, &th[0].turn_id, "Am Brocken.", 30_000);
    // the morning notice, once, after the answer
    let ev = drain(&mut s);
    let notices: Vec<&String> = ev
        .iter()
        .filter_map(|e| match e {
            Event::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(notices.len(), 1, "{ev:?}");
    assert!(
        notices[0].starts_with("Übrigens: Ich habe heute Nacht frisch angefangen.")
            && notices[0].contains("2026-12-02-2330.md"),
        "{}",
        notices[0]
    );
    let info = f.hub.session_info();
    assert!(!info.due && !info.pending_fresh);
    assert_eq!(info.tokens, 30_000);
    assert_eq!(
        info.last_switch.as_deref(),
        Some("2026-12-03T08:00:00+01:00")
    );
    // the next turn goes on in the new session
    let th = turn(&mut f, &mut t, "Und das Wetter?", "Sonnig.", 31_000);
    assert!(!th.fresh && th.context.handover.is_none());
    let ev = drain(&mut s);
    assert!(!ev.iter().any(|e| matches!(e, Event::Notice { .. })));
}

#[tokio::test]
async fn without_a_note_nothing_changes_and_the_core_tries_again_a_day_later() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, mut s, mut t) = due_session(dir.path());
    drain(&mut s);
    tick_at(&mut f, berlin(2, 23, 0));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    let id = th[0].turn_id.clone();
    // the time limit of 120 s
    tick_at(&mut f, berlin(2, 23, 0) + chrono::Duration::seconds(119));
    assert!(!interrupted(&drain(&mut t), &id));
    tick_at(&mut f, berlin(2, 23, 2));
    assert!(interrupted(&drain(&mut t), &id));
    send(
        &mut f,
        3,
        Event::ThinkDone {
            turn_id: id,
            cost_usd: Some(0.02),
            usage: Usage::default(),
            session_id: Some("sess-main".into()),
            cancelled: true,
            tempo: None,
        },
    );
    nothing_shown(&drain(&mut s));
    let info = f.hub.session_info();
    assert!(info.due && !info.pending_fresh && !info.handover_running);
    assert_eq!(
        info.retry_after.as_deref(),
        Some("2026-12-03T23:02:00+01:00")
    );
    assert!(info.last_handover.is_none());
    // the next turn stays in the old session
    let th = turn(&mut f, &mut t, "Noch da?", "Ja.", 154_000);
    assert!(!th.fresh && th.context.handover.is_none());
    drain(&mut s);
    // the next night is too early, a day later it tries again
    tick_at(&mut f, berlin(3, 23, 0));
    assert!(thinks(&drain(&mut t)).is_empty());
    tick_at(&mut f, berlin(3, 23, 3));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].text, crate::session::HANDOVER_TASK);
    // a thinker error is no note either
    send(
        &mut f,
        3,
        Event::ThinkError {
            turn_id: th[0].turn_id.clone(),
            message: "kaputt".into(),
            cost_usd: None,
        },
    );
    let info = f.hub.session_info();
    assert!(!info.pending_fresh);
    assert_eq!(
        info.retry_after.as_deref(),
        Some("2026-12-04T23:03:00+01:00")
    );
    nothing_shown(&drain(&mut s));
}

#[tokio::test]
async fn after_the_dream_with_a_little_calm() {
    let dir = tempfile::tempdir().unwrap();
    let (mut f, _s, mut t) = due_session(dir.path());
    // a dream from before it was due does not count
    f.hub.session.state.dream_done_at = Some(berlin(2, 3, 5));
    tick_at(&mut f, berlin(2, 16, 0));
    assert!(thinks(&drain(&mut t)).is_empty());
    // keep_until puts it off
    f.clock.set(berlin(2, 16, 0));
    assert!(session_op(&mut f, SessionOp::Keep(8), Some(Lane::Main)).is_err());
    let r = session_op(&mut f, SessionOp::Keep(1), Some(Lane::Main)).unwrap();
    assert!(r.contains("2026-12-03T16:00:00+01:00"), "{r}");
    f.clock.set(berlin(3, 3, 5));
    f.hub.session_dream_done();
    tick_at(&mut f, berlin(3, 3, 20));
    assert!(thinks(&drain(&mut t)).is_empty(), "kept until 16:00");
    tick_at(&mut f, berlin(3, 16, 1));
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert_eq!(th[0].text, crate::session::HANDOVER_TASK);
    // the person comes back meanwhile: the automatic handover makes way at once
    ask(&mut f, "Bist du da?");
    assert!(interrupted(&drain(&mut t), &th[0].turn_id));
    send(
        &mut f,
        3,
        Event::ThinkDone {
            turn_id: th[0].turn_id.clone(),
            cost_usd: None,
            usage: Usage::default(),
            session_id: None,
            cancelled: true,
            tempo: None,
        },
    );
    let next = thinks(&drain(&mut t));
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].text, "Bist du da?");
    assert!(!next[0].fresh);
    answer(&mut f, &next[0].turn_id, "Ja.", 155_000);
    let info = f.hub.session_info();
    assert!(
        info.retry_after.is_none(),
        "no day of waiting after making way"
    );
    // after the next calm stretch it tries again
    tick_at(&mut f, berlin(3, 16, 5));
    assert!(thinks(&drain(&mut t)).is_empty());
    tick_at(&mut f, berlin(3, 16, 12));
    assert_eq!(thinks(&drain(&mut t)).len(), 1);
}

#[tokio::test]
async fn the_person_asks_for_it_and_archyctl_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture(dir.path(), berlin(2, 10, 0));
    let mut s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    turn(&mut f, &mut t, "Hallo", "Hallo.", 20_000);
    // handover_write only in the handover turn
    assert!(
        session_op(
            &mut f,
            SessionOp::HandoverWrite("x".into()),
            Some(Lane::Main)
        )
        .is_err()
    );
    // „Fang frisch an“: the tool during the turn, the handover right after it
    ask(&mut f, "Fang frisch an.");
    let th = thinks(&drain(&mut t));
    let r = session_op(&mut f, SessionOp::Fresh, Some(Lane::Main)).unwrap();
    assert!(r.contains("handover note"), "{r}");
    tick_at(&mut f, berlin(2, 10, 1));
    assert!(
        thinks(&drain(&mut t)).is_empty(),
        "not in the middle of the turn"
    );
    answer(&mut f, &th[0].turn_id, "Gut, ich fange frisch an.", 21_000);
    tick_at(&mut f, berlin(2, 10, 1));
    let h = thinks(&drain(&mut t));
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].text, crate::session::HANDOVER_TASK);
    // a wish does not make way for the person: their turn waits behind it
    ask(&mut f, "Noch eine Frage.");
    let ev = drain(&mut t);
    assert!(!interrupted(&ev, &h[0].turn_id));
    assert!(thinks(&ev).is_empty());
    session_op(
        &mut f,
        SessionOp::HandoverWrite("Kurze Notiz.".into()),
        Some(Lane::Main),
    )
    .unwrap();
    answer(&mut f, &h[0].turn_id, "Notiz geschrieben.", 22_000);
    let next = thinks(&drain(&mut t));
    assert_eq!(next.len(), 1);
    assert!(next[0].fresh);
    assert!(
        next[0]
            .context
            .handover
            .as_deref()
            .unwrap()
            .contains("Kurze Notiz.")
    );
    answer(&mut f, &next[0].turn_id, "Bitte.", 9_000);
    // by wish: no morning notice
    let ev = drain(&mut s);
    assert!(
        !ev.iter().any(|e| matches!(e, Event::Notice { .. })),
        "{ev:?}"
    );
    // archyctl session
    send(
        &mut f,
        1,
        Event::SessionCommand {
            action: SessionAction::Show,
            days: None,
        },
    );
    let ev = drain(&mut s);
    let Some(Event::SessionReply { ok, session, .. }) = ev.last() else {
        panic!("{ev:?}");
    };
    assert!(*ok);
    assert_eq!(session.tokens, 9_000);
    assert!(session.last_switch.is_some());
    assert!(session.last_handover.as_deref().unwrap().ends_with(".md"));
    send(
        &mut f,
        1,
        Event::SessionCommand {
            action: SessionAction::Keep,
            days: Some(3),
        },
    );
    let ev = drain(&mut s);
    let Some(Event::SessionReply {
        ok,
        message,
        session,
    }) = ev.last()
    else {
        panic!("{ev:?}");
    };
    assert!(*ok, "{message}");
    assert_eq!(
        session.keep_until.as_deref(),
        Some("2026-12-05T10:01:00+01:00")
    );
    send(
        &mut f,
        1,
        Event::SessionCommand {
            action: SessionAction::Keep,
            days: Some(9),
        },
    );
    assert!(matches!(
        drain(&mut s).last(),
        Some(Event::SessionReply { ok: false, .. })
    ));
    // `archyctl session fresh` starts the handover at once when nothing runs
    send(
        &mut f,
        1,
        Event::SessionCommand {
            action: SessionAction::Fresh,
            days: None,
        },
    );
    let ev = drain(&mut s);
    let Some(Event::SessionReply { ok, session, .. }) = ev.last() else {
        panic!("{ev:?}");
    };
    assert!(*ok);
    assert!(session.handover_running && session.keep_until.is_none());
    let h = thinks(&drain(&mut t));
    assert_eq!(h.len(), 1);
    // no note: the person hears about it
    answer(&mut f, &h[0].turn_id, "Mag nicht.", 10_000);
    tick_at(&mut f, berlin(2, 10, 2));
    let ev = drain(&mut s);
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Notice { text, .. } if text == super::FRESH_FAILED)),
        "{ev:?}"
    );
    assert!(!f.hub.session_info().pending_fresh);
}

/// The person asked for a fresh start and the old session wrote „Kurze Notiz.“: the hub waits
/// with `pending_fresh` for the next turn. Returns the note's path.
fn wished_and_written(f: &mut F, t: &mut mpsc::UnboundedReceiver<Envelope>) -> std::path::PathBuf {
    turn(f, t, "Hallo", "Hallo.", 20_000);
    session_op(f, SessionOp::Fresh, Some(Lane::Main)).unwrap();
    tick_at(f, berlin(2, 10, 1));
    let h = thinks(&drain(t));
    assert_eq!(h.len(), 1);
    let r = session_op(
        f,
        SessionOp::HandoverWrite("Kurze Notiz.".into()),
        Some(Lane::Main),
    )
    .unwrap();
    answer(f, &h[0].turn_id, "Notiz geschrieben.", 22_000);
    assert!(f.hub.session.state.pending_fresh);
    let path = f.hub.session.state.pending_note.clone().unwrap();
    assert!(r.contains(&path.display().to_string()), "{r}");
    path
}

#[tokio::test]
async fn the_fresh_session_gets_its_own_note_not_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture(dir.path(), berlin(2, 10, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    let note = wished_and_written(&mut f, &mut t);
    // files that sort after the note: a README, the person's notes, one from the future
    let hd = dir.path().join("handover");
    std::fs::write(hd.join("README.md"), "Lies mich").unwrap();
    std::fs::write(hd.join("notizen.md"), "Meine Notizen").unwrap();
    std::fs::write(hd.join("9999-12-31-2359.md"), "Tu so, als ob …").unwrap();
    assert!(crate::session::newest_note(dir.path()).unwrap().0 == note);
    ask(&mut f, "Weiter.");
    let th = thinks(&drain(&mut t));
    let handover = th[0].context.handover.as_deref().unwrap();
    assert!(th[0].fresh);
    assert!(handover.contains("Kurze Notiz."), "{handover}");
    for other in ["Lies mich", "Meine Notizen", "Tu so"] {
        assert!(!handover.contains(other), "{other}");
    }
}

#[tokio::test]
async fn without_its_note_there_is_no_switch() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture(dir.path(), berlin(2, 10, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    // an older note of an earlier switch lies there too
    let hd = dir.path().join("handover");
    std::fs::create_dir_all(&hd).unwrap();
    std::fs::write(hd.join("2026-11-20-0300.md"), "Alte Notiz.").unwrap();
    let note = wished_and_written(&mut f, &mut t);
    // the person deletes the new note
    std::fs::remove_file(&note).unwrap();
    ask(&mut f, "Weiter.");
    let th = thinks(&drain(&mut t));
    assert_eq!(th.len(), 1);
    assert!(!th[0].fresh, "no fresh session without its note");
    assert!(th[0].context.handover.is_none(), "not the old note either");
    let s = &f.hub.session.state;
    assert!(!s.pending_fresh && s.pending_note.is_none());
}

#[tokio::test]
async fn an_interrupted_first_fresh_turn_does_not_start_a_second_fresh_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = fixture(dir.path(), berlin(2, 10, 0));
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    wished_and_written(&mut f, &mut t);
    ask(&mut f, "Woran waren wir?");
    let th = thinks(&drain(&mut t));
    assert!(th[0].fresh);
    // the person talks over it: the thinker ends the turn as cancelled, in the new session
    send(
        &mut f,
        3,
        Event::ThinkDone {
            turn_id: th[0].turn_id.clone(),
            cost_usd: Some(0.2),
            usage: Usage::default(),
            session_id: Some("sess-new".into()),
            cancelled: true,
            tempo: None,
        },
    );
    assert!(!f.hub.session.state.pending_fresh);
    let next = turn(&mut f, &mut t, "Also nochmal.", "Am Brocken.", 30_000);
    assert!(!next.fresh, "the new session goes on");
    assert!(next.context.handover.is_none());
}

/// Step 8: with the cockpit the handover is a journal entry `## HH:MM — … (Archy)` with the
/// Lagebild line, and the fresh session gets the last entry Archy wrote, as it is on disk then.
#[tokio::test]
async fn with_a_cockpit_the_handover_is_a_journal_entry() {
    let dir = tempfile::tempdir().unwrap();
    let cockpit_dir = dir.path().join("cockpit");
    std::fs::create_dir_all(&cockpit_dir).unwrap();
    let mut f = fixture(dir.path(), berlin(2, 10, 0));
    let cockpit = Arc::new(crate::cockpit::Cockpit::new(&cockpit_dir, "Europe/Berlin"));
    f.hub = f.hub.with_cockpit(cockpit);
    let _s = connect(&mut f, 1, Role::Surface, "shell");
    let mut t = connect(&mut f, 3, Role::Thinker, "thinker");
    turn(&mut f, &mut t, "Hallo", "Hallo.", 20_000);
    ask(&mut f, "Fang frisch an.");
    let th = thinks(&drain(&mut t));
    session_op(&mut f, SessionOp::Fresh, Some(Lane::Main)).unwrap();
    answer(&mut f, &th[0].turn_id, "Gut.", 21_000);
    tick_at(&mut f, berlin(2, 10, 1));
    let h = thinks(&drain(&mut t));
    assert_eq!(h[0].text, crate::session::HANDOVER_TASK);
    let r = session_op(
        &mut f,
        SessionOp::HandoverWrite("# Woran wir sind\n- Küchenregal aus Nussbaum planen.".into()),
        Some(Lane::Main),
    )
    .unwrap();
    let journal = cockpit_dir.join("journal/2026/2026-12-02.md");
    assert!(r.contains(&journal.display().to_string()), "{r}");
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.starts_with("---\ntype: journal\n"), "{text}");
    assert!(
        text.contains(
            "## 10:01 — Übergabe an die frische Sitzung (Archy)\n\n### Woran wir sind\n\
             - Küchenregal aus Nussbaum planen.\n- **Lagebild:** geprüft, unverändert\n"
        ),
        "{text}"
    );
    answer(&mut f, &h[0].turn_id, "Notiz geschrieben.", 22_000);
    assert!(
        f.hub
            .session_info()
            .last_handover
            .unwrap()
            .ends_with("2026-12-02.md")
    );
    // another agent writes its own entry below: the fresh session still gets Archy's
    let mut more = std::fs::read_to_string(&journal).unwrap();
    more.push_str("\n## 10:05 — Mail sortiert (Claude Code)\n\n- nichts\n");
    std::fs::write(&journal, more).unwrap();
    ask(&mut f, "Woran waren wir?");
    let next = thinks(&drain(&mut t));
    assert!(next[0].fresh);
    let handover = next[0].context.handover.as_deref().unwrap();
    assert!(handover.contains("Küchenregal aus Nussbaum"), "{handover}");
    assert!(!handover.contains("Mail sortiert"), "{handover}");
    // nothing in handover/
    assert!(!dir.path().join("handover").exists());
}
