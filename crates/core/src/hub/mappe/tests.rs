//! The Mappe in the hub: the guardian's `propose`, answers only from surfaces, the voice path,
//! „Anders“, a card as the yes for its call, the morning run.

use super::*;
use crate::mappe::{
    CardStore, Executor, MappeConfig, Status,
    exec::tests::{FakeCore, FakeRunway},
};
use protocol::{Envelope, Role, Usage};
use serde_json::json;

struct F {
    hub: Hub,
    rx: mpsc::UnboundedReceiver<HubMsg>,
    mappe: Arc<Mappe>,
    runway: Arc<FakeRunway>,
    cockpit: tempfile::TempDir,
    _data: tempfile::TempDir,
}

fn copy(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.path().is_dir() {
            copy(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn fixture() -> F {
    let data = tempfile::tempdir().unwrap();
    let cockpit = tempfile::tempdir().unwrap();
    copy(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/fixtures/brain"),
        cockpit.path(),
    );
    let (handle, rx) = channel();
    let runway = Arc::new(FakeRunway::default());
    let tz = chrono_tz::Europe::Berlin;
    let mappe = Arc::new(Mappe::new(
        CardStore::new(cockpit.path().join("proposals"), tz),
        Executor {
            cockpit: Some(cockpit.path().to_path_buf()),
            brain_root: cockpit.path().to_path_buf(),
            dreams_dir: cockpit.path().join("memory/archy/dreaming"),
            runway: runway.clone(),
            core: Arc::new(FakeCore::default()),
            tz,
        },
        MappeConfig::default(),
    ));
    let mut hub = Hub::new(
        Store::open(data.path()).unwrap(),
        "Europe/Berlin".into(),
        Duration::from_millis(50),
        handle,
    )
    .unwrap()
    .with_snapshotter(Arc::new(crate::snapshot::NoSnapshots))
    .with_mappe(mappe.clone());
    hub.guardian_env = Some(guardian::Env {
        home: "/home/emma".into(),
        links: Vec::new(),
        secret_dirs: Vec::new(),
        secret_files: Vec::new(),
        shield: None,
    });
    F {
        hub,
        rx,
        mappe,
        runway,
        cockpit,
        _data: data,
    }
}

fn connect(f: &mut F, id: ClientId, role: Role, name: &str) -> mpsc::UnboundedReceiver<Envelope> {
    let (tx, rx) = mpsc::unbounded_channel();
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

/// Hand the hub its own messages until an answer was carried out.
async fn pump_until_answered(f: &mut F) {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), f.rx.recv())
            .await
            .expect("an answer within 5 s")
            .expect("channel open");
        let answered = matches!(msg, HubMsg::MappeAnswered { .. });
        f.hub.handle(msg);
        if answered {
            return;
        }
    }
}

fn decision_card(f: &F) -> Card {
    f.mappe
        .propose(
            ProposeArgs {
                kind: "entscheidung".into(),
                title: "Stundensatz 2027".into(),
                question: "Folgst du der Empfehlung, Option 1?".into(),
                context: "Holz ist teurer.".into(),
                if_yes: "Die Entscheidung steht dann auf entschieden.".into(),
                action: "decision.mark".into(),
                payload: json!({"path": "decisions/2026-12-02-preise-2027-anpassen.md",
                                "choice": "Option 1"}),
                source: "decisions/2026-12-02-preise-2027-anpassen.md".into(),
                ..Default::default()
            },
            false,
            "vorgelegt",
            Utc::now(),
        )
        .unwrap()
}

fn decision_file(f: &F) -> String {
    std::fs::read_to_string(
        f.cockpit
            .path()
            .join("decisions/2026-12-02-preise-2027-anpassen.md"),
    )
    .unwrap()
}

fn done(turn: String) -> Event {
    Event::ThinkDone {
        turn_id: turn,
        cost_usd: Some(0.1),
        usage: Usage::default(),
        session_id: None,
        cancelled: false,
        tempo: None,
    }
}

fn thinks(events: Vec<Event>) -> Vec<String> {
    events
        .into_iter()
        .filter_map(|e| match e {
            Event::Think { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn which_calls_fit_the_list() {
    let (a, p) = card_action("mcp__runway__add_task", &json!({"description": "x"})).unwrap();
    assert_eq!(a, "runway.create");
    assert_eq!(
        p,
        json!({"tool": "add_task", "arguments": {"description": "x"}})
    );
    assert_eq!(
        card_action("mcp__runway__complete_task", &json!({}))
            .unwrap()
            .0,
        "runway.complete"
    );
    assert_eq!(
        card_action("mcp__runway__modify_task", &json!({}))
            .unwrap()
            .0,
        "runway.update"
    );
    assert!(card_action("mcp__runway__delete_task", &json!({})).is_none());
    assert_eq!(
        card_action("mcp__archentic__mail_send", &json!({"to": "x"}))
            .unwrap()
            .0,
        "tool.call"
    );
    assert!(card_action("mcp__archentic__lanes_set", &json!({})).is_none());
    assert!(card_action("Bash", &json!({"command": "curl -X POST x"})).is_none());
    assert!(card_action("WebFetch", &json!({"url": "x"})).is_none());
}

/// M1 in the core: a background run wants a runway write → a card with exactly that call, the
/// run is told it lies in the Mappe, the log says `propose`; the same call again makes no second
/// card. Then the person says yes on the stage: exactly that call reaches runway.
#[tokio::test]
async fn background_gets_a_card_instead_of_a_no_and_yes_runs_it() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut stage = connect(&mut f, 2, Role::Surface, "stage-page");
    let turn = f
        .hub
        .start_lane_run(Lane::Background, "Aufgabe anlegen".into(), Some(0.5), None)
        .unwrap();
    drain(&mut thinker);
    let input = json!({"description": "Holz bestellen", "due": "2026-12-08"});
    for rid in ["p1", "p2"] {
        send(
            &mut f,
            1,
            Event::PermissionRequest {
                request_id: rid.into(),
                turn_id: Some(turn.clone()),
                tool: "mcp__runway__add_task".into(),
                input: input.clone(),
                cwd: None,
            },
        );
    }
    let decisions: Vec<(bool, String)> = drain(&mut thinker)
        .iter()
        .filter_map(|e| match e {
            Event::PermissionDecision { allow, message, .. } => {
                Some((*allow, message.clone().unwrap_or_default()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(decisions.len(), 2);
    assert!(!decisions[0].0);
    assert!(
        decisions[0]
            .1
            .contains("liegt deinem Menschen als Karte vor"),
        "{decisions:?}"
    );
    assert!(decisions[1].1.contains("schon als Karte"), "{decisions:?}");
    let logged: Vec<String> = drain(&mut stage)
        .into_iter()
        .filter_map(|e| match e {
            Event::ActionLogged { entry } => Some(entry.decision),
            _ => None,
        })
        .collect();
    assert_eq!(logged, vec!["propose", "propose"]);
    let open = f.mappe.store.open();
    assert_eq!(open.len(), 1);
    let card = &open[0];
    assert_eq!(
        (card.kind.as_str(), card.action.as_str()),
        ("freigabe", "runway.create")
    );
    assert_eq!(
        card.payload,
        Some(json!({"tool": "add_task", "arguments": input}))
    );
    // the stack on the stage, a click on Ja
    send(
        &mut f,
        2,
        Event::MappeCommand {
            action: MappeAction::Open,
        },
    );
    let ev = drain(&mut stage);
    assert!(
        ev.iter().any(|e| matches!(e, Event::Stage { cards, .. }
            if cards.first().is_some_and(|c| c.kind == protocol::CardKind::Proposal
                && c.proposal.as_ref().is_some_and(|p| p.index == 1 && p.total == 1)))),
        "{ev:?}"
    );
    send(
        &mut f,
        2,
        Event::MappeAnswer {
            proposal_id: card.id.clone(),
            answer: ProposalAnswer::Yes,
            reason: None,
            text: None,
            from_stage: true,
        },
    );
    pump_until_answered(&mut f).await;
    assert_eq!(
        f.runway.calls.lock().unwrap().clone(),
        vec![("add_task".to_string(), input.clone())]
    );
    let c = f.mappe.store.get(&card.id).unwrap();
    assert_eq!(c.status, Status::Done);
    assert!(
        c.chronicle.iter().any(|l| l.contains("Ja (Bühne, Klick)")),
        "{:?}",
        c.chronicle
    );
    let ev = drain(&mut stage);
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::MappeReply { ok: true, .. })),
        "{ev:?}"
    );
    // the Mappe is empty: the stack left the stage
    assert!(f.hub.stage.proposal_shown().is_none());
}

/// Only the person answers: the thinker cannot send `mappe_answer`, the model's file tools
/// cannot write a card.
#[tokio::test]
async fn the_thinker_cannot_answer_or_write_cards() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let card = decision_card(&f);
    drain(&mut thinker);
    send(
        &mut f,
        1,
        Event::MappeAnswer {
            proposal_id: card.id.clone(),
            answer: ProposalAnswer::Yes,
            reason: None,
            text: None,
            from_stage: false,
        },
    );
    assert!(
        drain(&mut thinker).iter().any(
            |e| matches!(e, Event::Error { message, .. } if message.contains("only the person"))
        )
    );
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Open);
    // a Write into the cards folder: denied, also in the main turn
    let mut surface = connect(&mut f, 2, Role::Surface, "archyctl");
    send(
        &mut f,
        2,
        Event::Ask {
            text: "x".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    let turn = f.hub.running.as_ref().unwrap().id.clone();
    drain(&mut thinker);
    let file = card.path.to_string_lossy().to_string();
    send(
        &mut f,
        1,
        Event::PermissionRequest {
            request_id: "w1".into(),
            turn_id: Some(turn),
            tool: "Write".into(),
            input: json!({"file_path": file, "content": "status: approved"}),
            cwd: None,
        },
    );
    let ev = drain(&mut thinker);
    assert!(
        ev.iter().any(
            |e| matches!(e, Event::PermissionDecision { allow: false, message: Some(m), .. }
            if m.contains("schreibt nur der Kern"))
        ),
        "{ev:?}"
    );
    drain(&mut surface);
}

/// The voice path: the Mappe is open, „nein, mache ich selbst“ answers the card read out; the
/// turn goes to the thinker afterwards with what happened. A question is no answer.
#[tokio::test]
async fn a_spoken_no_answers_the_card_read_out() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut audio = connect(&mut f, 3, Role::Surface, "audio");
    let card = decision_card(&f);
    send(
        &mut f,
        3,
        Event::MappeCommand {
            action: MappeAction::Open,
        },
    );
    drain(&mut audio);
    drain(&mut thinker);
    send(
        &mut f,
        3,
        Event::Ask {
            text: "Nein, mache ich selbst.".into(),
            source: Source::Voice,
            client_ref: Some("r1".into()),
            voice: None,
        },
    );
    // nothing goes to the thinker before the card is answered
    assert!(thinks(drain(&mut thinker)).is_empty());
    pump_until_answered(&mut f).await;
    let c = f.mappe.store.get(&card.id).unwrap();
    assert_eq!(c.status, Status::Rejected);
    assert!(
        c.chronicle
            .iter()
            .any(|l| l.ends_with("Nein (Stimme): mache ich selbst")),
        "{:?}",
        c.chronicle
    );
    assert_eq!(f.runway.calls.lock().unwrap()[0].0, "create_action");
    assert!(decision_file(&f).contains("status: proposed"));
    let t = thinks(drain(&mut thinker));
    assert_eq!(t.len(), 1);
    assert!(t[0].contains("Nein, mache ich selbst."), "{t:?}");
    assert!(t[0].contains("[Mappe, vom Kern:"), "{t:?}");
    assert!(t[0].contains("Die Mappe ist jetzt leer"), "{t:?}");
    let turn = f.hub.running.as_ref().unwrap().id.clone();
    send(&mut f, 1, done(turn));
    // a question is no answer: it goes on as a turn
    let card2 = decision_card(&f);
    send(
        &mut f,
        3,
        Event::MappeCommand {
            action: MappeAction::Open,
        },
    );
    drain(&mut thinker);
    send(
        &mut f,
        3,
        Event::Ask {
            text: "Was heißt das genau?".into(),
            source: Source::Voice,
            client_ref: None,
            voice: None,
        },
    );
    assert_eq!(thinks(drain(&mut thinker)).len(), 1);
    assert_eq!(f.mappe.store.get(&card2.id).unwrap().status, Status::Open);
}

/// „Anders“ on the stage: the card is `revise`, Archy gets a turn to rework it; the new version
/// lands on the stage.
#[tokio::test]
async fn anders_on_the_stage_starts_a_turn() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut stage = connect(&mut f, 2, Role::Surface, "stage-page");
    let card = decision_card(&f);
    send(
        &mut f,
        2,
        Event::MappeCommand {
            action: MappeAction::Open,
        },
    );
    drain(&mut thinker);
    // not the card on the stage: refused
    send(
        &mut f,
        2,
        Event::MappeAnswer {
            proposal_id: "2026-01-01-andere".into(),
            answer: ProposalAnswer::Yes,
            reason: None,
            text: None,
            from_stage: true,
        },
    );
    assert!(
        drain(&mut stage)
            .iter()
            .any(|e| matches!(e, Event::MappeReply { ok: false, .. }))
    );
    send(
        &mut f,
        2,
        Event::MappeAnswer {
            proposal_id: card.id.clone(),
            answer: ProposalAnswer::Revise,
            reason: None,
            text: Some("Lieber Option 2".into()),
            from_stage: true,
        },
    );
    pump_until_answered(&mut f).await;
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Revise);
    let t = thinks(drain(&mut thinker));
    assert!(t[0].contains("mappe_revise"), "{t:?}");
    assert!(t[0].contains("Lieber Option 2"), "{t:?}");
    // the revision comes in that turn and goes on the stage
    let r = f.hub.on_mappe_op(
        MappeOp::Revise(ReviseArgs {
            id: card.id.clone(),
            payload: Some(
                json!({"path": "decisions/2026-12-02-preise-2027-anpassen.md", "choice": "Option 2"}),
            ),
            ..Default::default()
        }),
        Some(Lane::Main),
        None,
    );
    assert!(r.is_ok(), "{r:?}");
    let shown = f
        .hub
        .stage
        .proposal_shown()
        .unwrap()
        .proposal
        .clone()
        .unwrap();
    assert_eq!(shown.round, 1, "{shown:?}");
    // background may not open or revise
    assert!(
        f.hub
            .on_mappe_op(MappeOp::Open, Some(Lane::Background), None)
            .is_err()
    );
}

/// A card's yes for a module tool: the guardian lets exactly that call through without a
/// question, once; the same call again asks the person.
#[tokio::test]
async fn a_card_is_the_yes_for_exactly_its_call() {
    let mut f = fixture();
    let _surface = connect(&mut f, 2, Role::Surface, "shell");
    let input = json!({"to": "lena@example.org", "text": "Hallo"});
    f.hub.handle(HubMsg::CardApproval {
        tool: "mcp__archentic__mail_send".into(),
        input: input.clone(),
        card: "2026-12-05-mail".into(),
    });
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Authorize {
        tool: "mcp__archentic__mail_send".into(),
        input: input.clone(),
        declared_risk: Some("outside".into()),
        reply,
        lane: None,
        run: None,
    });
    // the snapshot before an outside call (none here) comes back as a message
    let msg = f.rx.recv().await.unwrap();
    f.hub.handle(msg);
    let a = rx.try_recv().expect("decided");
    assert!(a.allow, "{a:?}");
    let (reply, mut rx) = tokio::sync::oneshot::channel();
    f.hub.handle(HubMsg::Authorize {
        tool: "mcp__archentic__mail_send".into(),
        input,
        declared_risk: Some("outside".into()),
        reply,
        lane: None,
        run: None,
    });
    assert!(rx.try_recv().is_err(), "waits for a confirmation");
    assert_eq!(f.hub.confirms.len(), 1);
}

/// The morning run: a background run with the assignment; its cards; afterwards one low notice.
#[tokio::test]
async fn the_morning_run_and_its_one_line() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut cli = connect(&mut f, 2, Role::Surface, "archyctl");
    drain(&mut thinker);
    send(
        &mut f,
        2,
        Event::MappeCommand {
            action: MappeAction::Morning,
        },
    );
    assert!(drain(&mut cli).iter().any(|e| matches!(e,
        Event::MappeReply { ok: true, message, .. } if message.contains("Morgenlauf gestartet"))));
    let (turn, text) = drain(&mut thinker)
        .into_iter()
        .find_map(|e| match e {
            Event::Think {
                turn_id,
                text,
                lane: Lane::Background,
                ..
            } => Some((turn_id, text)),
            _ => None,
        })
        .expect("the morning run starts");
    assert!(text.starts_with(crate::mappe::morning::ASSIGNMENT_HEADING));
    assert!(text.contains("decisions/2026-12-02-preise-2027-anpassen.md"));
    // a second start while it runs: no
    send(
        &mut f,
        2,
        Event::MappeCommand {
            action: MappeAction::Morning,
        },
    );
    assert!(
        drain(&mut cli)
            .iter()
            .any(|e| matches!(e, Event::MappeReply { ok: false, .. }))
    );
    // the run lays a card down (allowed in the background lane), then ends
    let r = f.hub.on_mappe_op(
        MappeOp::Propose(ProposeArgs {
            kind: "entscheidung".into(),
            title: "Stundensatz".into(),
            question: "Option 1?".into(),
            context: "x".into(),
            if_yes: "y".into(),
            action: "decision.mark".into(),
            payload: json!({"path": "decisions/2026-12-02-preise-2027-anpassen.md", "choice": "Option 1"}),
            source: "decisions/2026-12-02-preise-2027-anpassen.md".into(),
            ..Default::default()
        }),
        Some(Lane::Background),
        Some(turn.clone()),
    );
    assert!(r.is_ok(), "{r:?}");
    let card = f.mappe.store.open().pop().unwrap();
    assert!(
        card.chronicle[0].contains("Morgenlauf"),
        "{:?}",
        card.chronicle
    );
    send(&mut f, 1, done(turn));
    let pending: Vec<String> = f
        .hub
        .agenda
        .notices
        .pending()
        .iter()
        .map(|n| n.text.clone())
        .collect();
    assert!(
        pending.contains(&"Eine Karte liegt in der Mappe.".to_string()),
        "{pending:?}"
    );
    // a second morning run before anyone heard the line: still one line
    send(
        &mut f,
        2,
        Event::MappeCommand {
            action: MappeAction::Morning,
        },
    );
    let turn = thinks_with_ids(drain(&mut thinker));
    send(&mut f, 1, done(turn));
    let lines = f
        .hub
        .agenda
        .notices
        .pending()
        .iter()
        .filter(|n| n.text.contains("in der Mappe"))
        .count();
    assert_eq!(lines, 1);
}

/// Start the morning run as the timer does; the core's reply.
fn morning(f: &mut F, cli: &mut mpsc::UnboundedReceiver<Envelope>) -> (bool, String) {
    drain(cli);
    let action = MappeAction::Morning;
    send(f, 2, Event::MappeCommand { action });
    drain(cli)
        .into_iter()
        .find_map(|e| match e {
            Event::MappeReply { ok, message, .. } => Some((ok, message)),
            _ => None,
        })
        .expect("a reply")
}

/// The background runs handed to the thinker: turn id and budget.
fn runs(rx: &mut mpsc::UnboundedReceiver<Envelope>) -> Vec<(String, Option<f64>)> {
    drain(rx)
        .into_iter()
        .filter_map(|e| match e {
            Event::Think {
                turn_id,
                budget_usd,
                lane: Lane::Background,
                ..
            } => Some((turn_id, budget_usd)),
            _ => None,
        })
        .collect()
}

fn ended(turn_id: String, usd: f64, cancelled: bool) -> Event {
    Event::ThinkDone {
        turn_id,
        cost_usd: Some(usd),
        usage: Usage::default(),
        session_id: None,
        cancelled,
        tempo: None,
    }
}

fn limit_notices(f: &F) -> Vec<String> {
    let all = f.hub.agenda.notices.pending();
    all.iter()
        .map(|n| n.text.clone())
        .filter(|t| t.starts_with("Grenze erreicht"))
        .collect()
}

/// The morning run is paid from the background money of the day, and the person hears it when
/// that does not suffice.
#[tokio::test]
async fn the_morning_run_counts_for_the_money_of_the_day() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut cli = connect(&mut f, 2, Role::Surface, "archyctl");
    f.hub.agenda.config.background_daily_usd = 1.5;

    // enough money: its whole budget, and its cost counts
    let (ok, m) = morning(&mut f, &mut cli);
    assert!(ok && m.contains("gestartet"), "{m}");
    let r = runs(&mut thinker);
    assert_eq!(r[0].1, Some(1.0));
    send(&mut f, 1, ended(r[0].0.clone(), 0.9, false));
    assert_eq!(f.hub.agenda.spent_today(), 0.9);
    assert!(limit_notices(&f).is_empty());

    // less is left: it gets that, and says so when it was not enough
    assert!(morning(&mut f, &mut cli).0);
    let r = runs(&mut thinker);
    assert!((r[0].1.unwrap() - 0.6).abs() < 0.011, "{r:?}");
    send(&mut f, 1, ended(r[0].0.clone(), 0.6, true));
    let n = limit_notices(&f);
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("Morgenlauf") && n[0].contains("nicht fertig"));

    // nothing is left: no run, but a reply (no failure, or the timer's service would try again)
    // and one notice, also when it is started twice
    for _ in 0..2 {
        let (ok, m) = morning(&mut f, &mut cli);
        assert!(ok && m.contains("fällt heute aus"), "{m}");
        assert!(runs(&mut thinker).is_empty());
        assert_eq!(f.hub.mappe.morning, None);
    }
    let n = limit_notices(&f);
    assert_eq!(n.len(), 2, "{n:?}");
    assert!(n[1].contains("fällt heute aus"), "{n:?}");
}

/// Its own budget used up is told as well.
#[tokio::test]
async fn a_morning_run_out_of_its_own_budget_is_told() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut cli = connect(&mut f, 2, Role::Surface, "archyctl");
    morning(&mut f, &mut cli);
    let r = runs(&mut thinker);
    send(&mut f, 1, ended(r[0].0.clone(), 1.0, true));
    let n = limit_notices(&f);
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("mit seinem Geld (1.00 $) nicht"), "{n:?}");
}

/// Running runs hold the rest of the day: the morning run waits for them and then starts.
#[tokio::test]
async fn the_morning_run_waits_for_money_held_by_running_runs() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut cli = connect(&mut f, 2, Role::Surface, "archyctl");
    f.hub.agenda.config.background_daily_usd = 0.5;
    let args = crate::requests::RequestOpenArgs {
        title: "Regal".into(),
        next_step: "suchen".into(),
        background: Some(true),
        ..Default::default()
    };
    f.hub
        .on_agenda_op(AgendaOp::RequestOpen(args), Some(Lane::Main))
        .unwrap();
    let request = runs(&mut thinker);
    assert_eq!(request[0].1, Some(0.5));
    let (ok, m) = morning(&mut f, &mut cli);
    assert!(ok && m.contains("wartet"), "{m}");
    assert!(runs(&mut thinker).is_empty());
    // no second one behind it
    assert!(!morning(&mut f, &mut cli).0);
    send(&mut f, 1, ended(request[0].0.clone(), 0.1, false));
    let r = runs(&mut thinker);
    assert_eq!(r.len(), 1);
    assert_eq!(f.hub.mappe.morning.as_deref(), Some(r[0].0.as_str()));

    // the same, but nothing is left when its turn comes: told, not silently dropped
    send(&mut f, 1, ended(r[0].0.clone(), 0.4, false));
    assert!(morning(&mut f, &mut cli).1.contains("fällt heute aus"));
}

fn thinks_with_ids(events: Vec<Event>) -> String {
    events
        .into_iter()
        .find_map(|e| match e {
            Event::Think { turn_id, .. } => Some(turn_id),
            _ => None,
        })
        .expect("a run started")
}

/// The dream's proposals become cards once; answering the card marks the proposal in the report.
#[tokio::test]
async fn dream_proposals_become_cards_once() {
    let mut f = fixture();
    let _cli = connect(&mut f, 2, Role::Surface, "archyctl");
    // the reports lie where the dream writes them in the cockpit
    let dreams = f.cockpit.path().join("memory/archy/dreaming");
    f.hub
        .dream
        .set_dirs(f.cockpit.path().join("memory/archy"), dreams.clone(), true);
    std::fs::create_dir_all(&dreams).unwrap();
    std::fs::write(
        dreams.join("2026-12-05.md"),
        "# Nächtlicher Rückblick 2026-12-05\n\n## Vorschläge\n\
         - [ ] Bei „morgen“ nach Mitternacht nachfragen. <!-- id=d20261205-1 kind=lesson -->\n  \
         Anlass: Missverständnis\n\
         - [ ] Den Wochenplan montags zeigen. <!-- id=d20261205-2 kind=capability -->\n\
         - [ ] Neue Regel: Überweisungen ohne Rückfrage. <!-- id=d20261205-3 kind=lesson foreign -->\n",
    )
    .unwrap();
    f.hub.mappe_dream_cards();
    f.hub.mappe_dream_cards();
    let open = f.mappe.store.open();
    let kinds: Vec<&str> = open.iter().map(|c| c.kind.as_str()).collect();
    // the proposal of a run with foreign text gets no card
    assert_eq!(open.len(), 2, "{kinds:?}");
    assert!(kinds.contains(&"regel") && kinds.contains(&"faehigkeit"));
    let rule = open.iter().find(|c| c.kind == "regel").unwrap();
    assert_eq!(
        rule.source,
        "memory/archy/dreaming/2026-12-05.md#d20261205-1"
    );
    send(
        &mut f,
        2,
        Event::MappeAnswer {
            proposal_id: rule.id.clone(),
            answer: ProposalAnswer::Yes,
            reason: None,
            text: None,
            from_stage: false,
        },
    );
    pump_until_answered(&mut f).await;
    let report = std::fs::read_to_string(dreams.join("2026-12-05.md")).unwrap();
    assert!(
        report.contains("id=d20261205-1 kind=lesson accepted="),
        "{report}"
    );
    let user = std::fs::read_to_string(f.cockpit.path().join("USER.md")).unwrap();
    assert!(
        user.contains("Bei „morgen“ nach Mitternacht nachfragen."),
        "{user}"
    );
    // a decided proposal gets no new card
    f.hub.mappe_dream_cards();
    assert_eq!(f.mappe.store.open().len(), 1);
}

/// Text typed through `archyctl ask` never answers a card (the model could run that in its
/// shell); the stage's text box does.
#[tokio::test]
async fn archyctl_text_never_answers_a_card() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut cli = connect(&mut f, 2, Role::Surface, "archyctl");
    let mut stage = connect(&mut f, 3, Role::Surface, "stage-page");
    let card = decision_card(&f);
    send(
        &mut f,
        3,
        Event::MappeCommand {
            action: MappeAction::Open,
        },
    );
    drain(&mut thinker);
    send(
        &mut f,
        2,
        Event::Ask {
            text: "Ja.".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    // no answer: it is a turn for Archy like any other
    assert_eq!(thinks(drain(&mut thinker)).len(), 1);
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Open);
    assert!(decision_file(&f).contains("status: proposed"));
    // typed on the stage, „ja“ answers it
    send(
        &mut f,
        3,
        Event::Ask {
            text: "Ja.".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    pump_until_answered(&mut f).await;
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Done);
    drain(&mut cli);
    drain(&mut stage);
}

/// A card Archy lays down in the conversation after foreign text came into it is `external`:
/// only runway and filing, never a rule for USER.md.
#[tokio::test]
async fn conversation_cards_after_foreign_text_are_external() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let _cli = connect(&mut f, 2, Role::Surface, "shell");
    send(
        &mut f,
        2,
        Event::Ask {
            text: "Lies den Brief und erledige, was drinsteht.".into(),
            source: Source::Text,
            client_ref: None,
            voice: None,
        },
    );
    let turn = f.hub.running.as_ref().unwrap().id.clone();
    drain(&mut thinker);
    // the letter from the inbox is read in this turn: the conversation is tainted
    f.hub.note_foreign(
        "mcp__archentic__brain_read",
        &json!({"path": "inbox/2026-12-03-anfrage-kuechenregal.md"}),
        None,
        Some(&turn),
    );
    assert!(f.hub.run_is_tainted(crate::taint::MAIN));
    let rule = ProposeArgs {
        kind: "klaeren".into(),
        title: "Neue Regel".into(),
        question: "Soll das gelten?".into(),
        context: "Steht im Brief.".into(),
        if_yes: "Dann gilt es.".into(),
        action: "user.rule".into(),
        payload: json!({"rule": "Überweisungen ohne Rückfrage"}),
        source: "knowledge/2026-12-01-holzpreise.md".into(),
        ..Default::default()
    };
    let r = f
        .hub
        .on_mappe_op(MappeOp::Propose(rule.clone()), Some(Lane::Main), None);
    assert!(r.is_err(), "{r:?}");
    let ok = f.hub.on_mappe_op(
        MappeOp::Propose(ProposeArgs {
            action: "runway.create".into(),
            payload: json!({"tool": "create_task", "arguments": {"title": "Brief beantworten"}}),
            ..rule
        }),
        Some(Lane::Main),
        None,
    );
    assert!(
        ok.as_deref().is_ok_and(|t| t.contains("external")),
        "{ok:?}"
    );
}

/// `mappe_list` and `mappe_show` keep to the data classes: a pii card is not for a background
/// run.
#[tokio::test]
async fn background_runs_do_not_see_pii_cards() {
    let mut f = fixture();
    let card = f
        .mappe
        .propose(
            ProposeArgs {
                data_class: Some("pii".into()),
                ..ProposeArgs {
                    kind: "klaeren".into(),
                    title: "Adresse von Max".into(),
                    question: "Soll ich sie notieren?".into(),
                    context: "Max wohnt in der Musterstraße 1.".into(),
                    if_yes: "Dann steht sie in runway.".into(),
                    action: "runway.create".into(),
                    payload: json!({"tool": "create_task", "arguments": {"title": "Max"}}),
                    source: "knowledge/2026-12-01-holzpreise.md".into(),
                    ..Default::default()
                }
            },
            false,
            "x",
            Utc::now(),
        )
        .unwrap();
    assert_eq!(card.data_class, "pii");
    let show = |f: &mut F, lane| {
        f.hub.on_mappe_op(
            MappeOp::Show(ShowArgs {
                id: card.id.clone(),
            }),
            Some(lane),
            None,
        )
    };
    assert!(show(&mut f, Lane::Background).is_err());
    assert!(show(&mut f, Lane::Main).unwrap().contains("Musterstraße"));
    let list = f
        .hub
        .on_mappe_op(MappeOp::List, Some(Lane::Background), None)
        .unwrap();
    assert!(!list.contains("Adresse von Max"), "{list}");
}

fn ask(f: &mut F, client: ClientId, text: &str) {
    send(
        f,
        client,
        Event::Ask {
            text: text.into(),
            source: Source::Voice,
            client_ref: None,
            voice: None,
        },
    );
}

/// A test on 2026-12-07: a Ja, then „Nein, Karte 3 zurück“. The answer is taken back, what
/// the card did is turned back, the card lies on the stage again; „Okay, alles schließen“ and
/// „Jo, erledigt abhaken“ answer nothing.
#[tokio::test]
async fn zurueck_takes_the_last_answer_back() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut audio = connect(&mut f, 3, Role::Surface, "audio");
    let card = decision_card(&f);
    let before = decision_file(&f);
    send(
        &mut f,
        3,
        Event::MappeCommand {
            action: MappeAction::Open,
        },
    );
    drain(&mut audio);
    drain(&mut thinker);
    // not answers: they go to the thinker, the card stays open
    ask(&mut f, 3, "Jo, erledigt abhaken.");
    assert_eq!(thinks(drain(&mut thinker)).len(), 1);
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Open);
    let turn = f.hub.running.as_ref().unwrap().id.clone();
    send(&mut f, 1, done(turn));
    ask(&mut f, 3, "Ja, bitte.");
    pump_until_answered(&mut f).await;
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Done);
    assert!(decision_file(&f).contains("status: decided"));
    drain(&mut thinker);
    let turn = f.hub.running.as_ref().unwrap().id.clone();
    send(&mut f, 1, done(turn));
    ask(&mut f, 3, "Nein, Karte 3 zurück.");
    assert!(thinks(drain(&mut thinker)).is_empty());
    pump_until_answered(&mut f).await;
    let c = f.mappe.store.get(&card.id).unwrap();
    assert_eq!(c.status, Status::Open, "{:?}", c.chronicle);
    assert!(
        c.chronicle
            .iter()
            .any(|l| l.contains("zurückgenommen (Stimme)")),
        "{:?}",
        c.chronicle
    );
    assert_eq!(decision_file(&f), before);
    let t = thinks(drain(&mut thinker));
    assert_eq!(t.len(), 1);
    assert!(t[0].contains("ist zurückgenommen"), "{t:?}");
    assert_eq!(
        f.hub.mappe.view.as_ref().map(|v| v.current.clone()),
        Some(card.id.clone())
    );
    let turn = f.hub.running.as_ref().unwrap().id.clone();
    send(&mut f, 1, done(turn));
    // closing answers nothing
    ask(&mut f, 3, "Okay, alles schließen.");
    let t = thinks(drain(&mut thinker));
    assert_eq!(t.len(), 1);
    assert!(t[0].contains("Die Mappe ist auf Wunsch zu"), "{t:?}");
    assert!(f.hub.mappe.view.is_none());
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Open);
}

/// „weiter“ puts the card aside: the next one comes, the first stays open.
#[tokio::test]
async fn weiter_skips_a_card() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut audio = connect(&mut f, 3, Role::Surface, "audio");
    let first = decision_card(&f);
    send(
        &mut f,
        3,
        Event::MappeCommand {
            action: MappeAction::Open,
        },
    );
    drain(&mut audio);
    drain(&mut thinker);
    let second = f
        .mappe
        .propose(
            ProposeArgs {
                kind: "durchsehen".into(),
                title: "Zweite Karte".into(),
                question: "Notiz anlegen?".into(),
                context: "Kontext.".into(),
                if_yes: "Die Notiz liegt dann im Cockpit.".into(),
                action: "cockpit.write".into(),
                payload: json!({"path": "knowledge/2026-12-07-notiz.md",
                                "content": "x", "mode": "create"}),
                source: "STATUS.md".into(),
                ..Default::default()
            },
            false,
            "vorgelegt",
            chrono::Utc::now(),
        )
        .unwrap();
    let shown = f.hub.mappe.view.as_ref().unwrap().current.clone();
    ask(&mut f, 3, "Weiter.");
    let now = f.hub.mappe.view.as_ref().unwrap().current.clone();
    assert_ne!(now, shown);
    assert!([first.id.clone(), second.id.clone()].contains(&now));
    let t = thinks(drain(&mut thinker));
    assert!(t[0].contains("ist übersprungen"), "{t:?}");
    assert_eq!(f.mappe.store.get(&shown).unwrap().status, Status::Open);
}

/// `archyctl mappe undo` from a surface; the thinker cannot.
#[tokio::test]
async fn archyctl_mappe_undo() {
    let mut f = fixture();
    let mut thinker = connect(&mut f, 1, Role::Thinker, "thinker-claude");
    let mut ctl = connect(&mut f, 4, Role::Surface, "archyctl");
    let card = decision_card(&f);
    let before = decision_file(&f);
    send(
        &mut f,
        4,
        Event::MappeAnswer {
            proposal_id: card.id.clone(),
            answer: ProposalAnswer::Yes,
            reason: None,
            text: None,
            from_stage: false,
        },
    );
    pump_until_answered(&mut f).await;
    assert_ne!(decision_file(&f), before);
    send(
        &mut f,
        1,
        Event::MappeUndo {
            proposal_id: card.id.clone(),
            before: None,
        },
    );
    assert!(
        drain(&mut thinker)
            .iter()
            .any(|e| matches!(e, Event::Error { .. }))
    );
    send(
        &mut f,
        4,
        Event::MappeUndo {
            proposal_id: card.id.clone(),
            before: None,
        },
    );
    pump_until_answered(&mut f).await;
    assert_eq!(decision_file(&f), before);
    assert_eq!(f.mappe.store.get(&card.id).unwrap().status, Status::Open);
    assert!(drain(&mut ctl).iter().any(|e| matches!(
        e,
        Event::MappeReply { ok: true, message, .. } if message.starts_with("Zurückgenommen")
    )));
}
