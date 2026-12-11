//! runway: settings, tool names and arguments, the sync of requests against a small fake server
//! (its tool and argument names differ from checks/lib/fake_runway.py on purpose, so the
//! resolution is tested too), and „Was ist noch offen?“.

use std::sync::Mutex;

use axum::{Json, Router, extract::State, http::HeaderMap, response::IntoResponse, routing::post};
use chrono::TimeZone;
use chrono_tz::Europe::Berlin;

use super::*;
use crate::requests::{RequestOpenArgs, RequestStore, RequestUpdateArgs};

// ---- a fake runway ----

#[derive(Default)]
struct Fake {
    tasks: Vec<Value>,
    calls: Vec<(String, Value)>,
    key: Option<String>,
    refused: usize,
}

type Shared = Arc<Mutex<Fake>>;

fn fake_tools() -> Value {
    let obj = |props: Value| json!({"type": "object", "properties": props});
    json!([
        {"name": "summary_gtd_summary_get", "inputSchema": obj(json!({}))},
        {"name": "add_task_gtd_tasks_post", "inputSchema": obj(json!({"title": {"type": "string"}, "project": {"type": "string"}, "tags": {"type": "array"}, "due_date": {"type": "string"}}))},
        {"name": "update_task_gtd_tasks__task_uuid__patch", "inputSchema": obj(json!({"task_uuid": {"type": "string"}, "title": {"type": "string"}, "project": {"type": "string"}, "tags_add": {"type": "array"}, "tags_remove": {"type": "array"}, "due_date": {"type": "string"}}))},
        {"name": "annotate_gtd_tasks__task_uuid__annotations_post", "inputSchema": obj(json!({"task_uuid": {"type": "string"}, "note": {"type": "string"}}))},
        {"name": "complete_task_gtd_tasks__task_uuid__done_post", "inputSchema": obj(json!({"task_uuid": {"type": "string"}}))},
        {"name": "delete_task_gtd_tasks__task_uuid__delete", "inputSchema": obj(json!({"task_uuid": {"type": "string"}}))},
        {"name": "get_task_gtd_tasks__task_uuid__get", "inputSchema": obj(json!({"task_uuid": {"type": "string"}}))},
        {"name": "list_tasks_gtd_tasks_get", "inputSchema": obj(json!({"status": {"type": "string"}}))},
    ])
}

fn find<'a>(tasks: &'a mut [Value], uuid: &Value) -> Option<&'a mut Value> {
    tasks.iter_mut().find(|t| t["uuid"] == *uuid)
}

fn fake_call(f: &mut Fake, name: &str, a: &Value) -> Result<Value, String> {
    f.calls.push((name.to_string(), a.clone()));
    let uuid = a.get("task_uuid").cloned().unwrap_or(Value::Null);
    match name {
        "add_task_gtd_tasks_post" => {
            let t = json!({
                "uuid": format!("u{}", f.tasks.len() + 1),
                "description": a["title"],
                "status": "pending",
                "project": a.get("project").cloned().unwrap_or(json!("")),
                "tags": a.get("tags").cloned().unwrap_or(json!([])),
                "due": a.get("due_date").cloned().unwrap_or(Value::Null),
                "annotations": [],
            });
            f.tasks.push(t.clone());
            Ok(json!({"task": t}))
        }
        "update_task_gtd_tasks__task_uuid__patch" => {
            let t = find(&mut f.tasks, &uuid).ok_or("no task")?;
            if let Some(d) = a.get("title") {
                t["description"] = d.clone();
            }
            if let Some(d) = a.get("due_date") {
                t["due"] = if d == "" { Value::Null } else { d.clone() };
            }
            let mut tags: Vec<Value> = t["tags"].as_array().cloned().unwrap_or_default();
            let rm = a
                .get("tags_remove")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            tags.retain(|x| !rm.contains(x));
            for x in a
                .get("tags_add")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                if !tags.contains(&x) {
                    tags.push(x);
                }
            }
            t["tags"] = Value::Array(tags);
            Ok(t.clone())
        }
        "annotate_gtd_tasks__task_uuid__annotations_post" => {
            let t = find(&mut f.tasks, &uuid).ok_or("no task")?;
            t["annotations"]
                .as_array_mut()
                .unwrap()
                .push(a["note"].clone());
            Ok(json!({"ok": true}))
        }
        "complete_task_gtd_tasks__task_uuid__done_post" => {
            let t = find(&mut f.tasks, &uuid).ok_or("no task")?;
            t["status"] = json!("completed");
            Ok(t.clone())
        }
        "delete_task_gtd_tasks__task_uuid__delete" => {
            let t = find(&mut f.tasks, &uuid).ok_or("no task")?;
            t["status"] = json!("deleted");
            Ok(json!({"deleted": uuid}))
        }
        "get_task_gtd_tasks__task_uuid__get" => find(&mut f.tasks, &uuid)
            .map(|t| t.clone())
            .ok_or_else(|| "no task".to_string()),
        "list_tasks_gtd_tasks_get" => Ok(
            json!({"tasks": f.tasks.iter().filter(|t| t["status"] == "pending").cloned().collect::<Vec<_>>()}),
        ),
        _ => Err("unknown tool".into()),
    }
}

async fn fake_mcp(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(msg): Json<Value>,
) -> axum::response::Response {
    let mut f = s.lock().unwrap();
    if let Some(k) = &f.key
        && headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some(k.as_str())
    {
        f.refused += 1;
        return (axum::http::StatusCode::UNAUTHORIZED, "no").into_response();
    }
    let session = [("mcp-session-id", "s1")];
    let Some(id) = msg.get("id").cloned() else {
        return (axum::http::StatusCode::ACCEPTED, session).into_response();
    };
    let result = match msg["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": msg["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "0"},
        }),
        "tools/list" => json!({"tools": fake_tools()}),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
            let args = msg["params"]["arguments"].clone();
            match fake_call(&mut f, &name, &args) {
                Ok(v) => {
                    json!({"content": [{"type": "text", "text": v.to_string()}], "isError": false})
                }
                Err(e) => {
                    json!({"content": [{"type": "text", "text": json!({"detail": e}).to_string()}], "isError": true})
                }
            }
        }
        _ => json!({}),
    };
    (
        session,
        Json(json!({"jsonrpc": "2.0", "id": id, "result": result})),
    )
        .into_response()
}

async fn start_fake(key: Option<&str>) -> (String, Shared) {
    let shared: Shared = Arc::new(Mutex::new(Fake {
        key: key.map(String::from),
        ..Default::default()
    }));
    let app = Router::new()
        .route("/mcp", post(fake_mcp))
        .with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/mcp"), shared)
}

fn config(url: &str, dir: &Path, key_env: &str) -> RunwayConfig {
    let file: RunwayFile = toml::from_str(&format!(
        "url = \"{url}\"\nkey_env = \"{key_env}\"\nsecrets_file = \"{}\"\nproject = \"Archy\"\n",
        dir.join("secrets.env").display()
    ))
    .unwrap();
    RunwayConfig::from_file(file, dir).unwrap().unwrap()
}

fn at(h: u32, m: u32) -> DateTime<Utc> {
    Berlin
        .with_ymd_and_hms(2026, 12, 5, h, m, 0)
        .unwrap()
        .with_timezone(&Utc)
}

fn worker(runway: Arc<Runway>) -> Worker {
    let (hub, _rx) = crate::hub::channel();
    Worker {
        runway,
        hub,
        tz: Berlin,
        pushed: HashMap::new(),
        closed_in_runway: HashSet::new(),
    }
}

// ---- settings ----

#[test]
fn settings_from_core_toml() {
    let dir = Path::new("/srv/c");
    assert!(
        RunwayConfig::from_file(RunwayFile::default(), dir)
            .unwrap()
            .is_none()
    );
    let f: RunwayFile = toml::from_str(
        "url = \"https://runway.example.com/api/mcp\"\nkey_env = \"RUNWAY_API_KEY\"",
    )
    .unwrap();
    let c = RunwayConfig::from_file(f, dir).unwrap().unwrap();
    assert_eq!(c.secrets_file, dir.join("secrets.env"));
    assert_eq!(c.key_header, "X-Api-Key");
    assert_eq!(c.tag, "archy");
    assert_eq!(c.poll, DEFAULT_POLL);
    assert!(c.project.is_empty());
    // the key itself never goes into core.toml
    let bad: RunwayFile =
        toml::from_str("url = \"https://x/mcp\"\nkey_env = \"sk-1234 5678\"").unwrap();
    assert!(RunwayConfig::from_file(bad, dir).is_err());
    let bad: RunwayFile = toml::from_str("url = \"ftp://x\"").unwrap();
    assert!(RunwayConfig::from_file(bad, dir).is_err());
    let bad: RunwayFile = toml::from_str("url = \"http://x\"\n[tools]\nmake = \"y\"").unwrap();
    assert!(RunwayConfig::from_file(bad, dir).is_err());
    assert!(toml::from_str::<RunwayFile>("url = \"http://x\"\napi_key = \"k\"").is_err());
    // Debug never shows more than that a key is used
    let shown = format!("{c:?}");
    assert!(
        shown.contains("from the secrets file") && !shown.contains("RUNWAY_API_KEY"),
        "{shown}"
    );
    // step 8e: mail markers (none by default: the whole inbox counts as foreign)
    assert!(c.mail_markers.is_empty());
    let f: RunwayFile =
        toml::from_str("url = \"http://x\"\nmail_markers = [\" Mail \", \"\", \"via E-Mail\"]")
            .unwrap();
    let c = RunwayConfig::from_file(f, dir).unwrap().unwrap();
    assert_eq!(
        c.mail_markers,
        vec!["mail".to_string(), "via e-mail".into()]
    );
}

/// Step 8e: `archyctl status` shows only the host, and whether the last call worked.
#[test]
fn status_shows_the_host_and_the_last_call() {
    assert_eq!(
        url_host("https://user:pw@runway.example.com:8443/api/mcp?x=1"),
        "runway.example.com:8443"
    );
    assert_eq!(url_host("http://127.0.0.1:8996/mcp"), "127.0.0.1:8996");
    let f: RunwayFile = toml::from_str("url = \"https://runway.example.com/api/mcp\"").unwrap();
    let rw = Runway::new(
        RunwayConfig::from_file(f, Path::new("/c"))
            .unwrap()
            .unwrap(),
    );
    let s = rw.status(Berlin);
    assert_eq!(s.host, "runway.example.com");
    assert!(!s.connected && s.last_ok.is_none() && s.error.is_none());
    rw.record(&Err("runway: timeout while connecting".into()));
    let s = rw.status(Berlin);
    assert!(!s.connected);
    assert_eq!(s.error.as_deref(), Some("runway: timeout while connecting"));
    rw.record(&Ok(Value::Null));
    let s = rw.status(Berlin);
    assert!(s.connected && s.last_ok.is_some() && s.error.is_none());
}

#[test]
fn secrets_file_lines() {
    let text = "# comment\nexport OTHER=x\nRUNWAY_API_KEY = \"abc def\"\nEMPTY=\n";
    assert_eq!(
        read_secret(text, "RUNWAY_API_KEY").as_deref(),
        Some("abc def")
    );
    assert_eq!(read_secret(text, "OTHER").as_deref(), Some("x"));
    assert_eq!(read_secret(text, "EMPTY"), None);
    assert_eq!(read_secret(text, "MISSING"), None);
}

#[test]
fn missing_key_names_the_variable_not_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let c = config("http://127.0.0.1:1/mcp", dir.path(), "RUNWAY_API_KEY");
    let e = c.key().unwrap_err();
    assert!(e.contains("cannot read the secrets file"), "{e}");
    std::fs::write(dir.path().join("secrets.env"), "OTHER=geheim\n").unwrap();
    let e = c.key().unwrap_err();
    assert!(
        e.contains("RUNWAY_API_KEY is not set") && !e.contains("geheim"),
        "{e}"
    );
}

// ---- tools and arguments ----

#[test]
fn tool_names_are_guessed_or_set() {
    let tools: Vec<Tool> = serde_json::from_value(fake_tools()).unwrap();
    let r = resolve(&tools, &BTreeMap::new());
    assert_eq!(r[&Op::Create].name, "add_task_gtd_tasks_post");
    assert_eq!(
        r[&Op::Modify].name,
        "update_task_gtd_tasks__task_uuid__patch"
    );
    assert_eq!(
        r[&Op::Annotate].name,
        "annotate_gtd_tasks__task_uuid__annotations_post"
    );
    assert_eq!(
        r[&Op::Done].name,
        "complete_task_gtd_tasks__task_uuid__done_post"
    );
    assert_eq!(
        r[&Op::Delete].name,
        "delete_task_gtd_tasks__task_uuid__delete"
    );
    assert_eq!(r[&Op::Get].name, "get_task_gtd_tasks__task_uuid__get");
    assert_eq!(r[&Op::List].name, "list_tasks_gtd_tasks_get");
    // a read tool named like the delete one is not taken for deleting
    assert!(!Op::Delete.guess("delete_task_gtd_tasks_get"));
    let set = BTreeMap::from([("list".to_string(), "summary_gtd_summary_get".to_string())]);
    assert_eq!(
        resolve(&tools, &set)[&Op::List].name,
        "summary_gtd_summary_get"
    );
    let set = BTreeMap::from([("get".to_string(), "missing_tool".to_string())]);
    assert!(!resolve(&tools, &set).contains_key(&Op::Get));
}

#[test]
fn arguments_follow_the_schema() {
    let tools: Vec<Tool> = serde_json::from_value(fake_tools()).unwrap();
    let r = resolve(&tools, &BTreeMap::new());
    let canonical: JsonObject = serde_json::from_value(json!({
        "description": "Tee", "due": "2026-12-05T14:00:00Z", "annotation": "x", "uuid": "u1"
    }))
    .unwrap();
    let a = shape_args(&r[&Op::Create], &canonical);
    assert_eq!(
        Value::Object(a),
        json!({"title": "Tee", "due_date": "2026-12-05T14:00:00Z"})
    );
    let a = shape_args(
        &r[&Op::Annotate],
        &serde_json::from_value(json!({"uuid": "u1", "text": "n"})).unwrap(),
    );
    assert_eq!(Value::Object(a), json!({"task_uuid": "u1", "note": "n"}));
    assert!(!takes(&r[&Op::Create], "annotation"));
    assert!(!takes(&r[&Op::Modify], "tags"));
    // a body object
    let body: Tool = serde_json::from_value(json!({"name": "create_task", "inputSchema": {"type": "object", "properties": {"body": {"type": "object", "properties": {"description": {}, "due": {}}}}}})).unwrap();
    assert_eq!(
        Value::Object(shape_args(&body, &canonical)),
        json!({"body": {"description": "Tee", "due": "2026-12-05T14:00:00Z"}})
    );
    // no schema: as it is
    let bare: Tool =
        serde_json::from_value(json!({"name": "create_task", "inputSchema": {"type": "object"}}))
            .unwrap();
    assert_eq!(shape_args(&bare, &canonical), canonical);
}

#[test]
fn tasks_from_answers() {
    assert_eq!(parse_due("20261205T140000Z"), Some(at(15, 0)));
    assert_eq!(parse_due("2026-12-05T15:00:00+01:00"), Some(at(15, 0)));
    assert_eq!(parse_due("bald"), None);
    let t = task_in(
        &json!({"task": {"uuid": "a", "title": "T", "status": "pending", "tags": "next,@home"}}),
    )
    .unwrap();
    assert_eq!((t.uuid.as_str(), t.description.as_str()), ("a", "T"));
    assert_eq!(t.tags, ["next", "@home"]);
    assert_eq!(
        tasks_in(&json!({"items": [{"uuid": "a"}, {"x": 1}, {"uuid": "b"}]})).len(),
        2
    );
    assert_eq!(tasks_in(&json!([{"uuid": "a"}])).len(), 1);
    assert!(tasks_in(&json!({"inbox": 2})).is_empty());
}

// ---- requests in runway ----

fn store() -> (tempfile::TempDir, RequestStore) {
    let d = tempfile::tempdir().unwrap();
    let s = RequestStore::new(d.path(), Berlin);
    (d, s)
}

#[test]
fn what_a_request_becomes() {
    let dir = tempfile::tempdir().unwrap();
    let c = config("http://x/mcp", dir.path(), "");
    let (_d, mut s) = store();
    let person = s
        .open(
            &RequestOpenArgs {
                title: "Steuer abgeben".into(),
                next_step: "Belege".into(),
                ..Default::default()
            },
            at(10, 0),
        )
        .unwrap();
    let w = desired(&person, &c);
    assert_eq!(
        (w.description.as_str(), w.project.as_str()),
        ("Steuer abgeben", "")
    );
    assert!(
        w.tags.is_empty() && w.due.is_none(),
        "an inbox action: no tag, no project"
    );
    let reminder = s
        .open(
            &RequestOpenArgs {
                title: "Tee".into(),
                wake_at: Some("2026-12-05T10:02:00+01:00".into()),
                remind: Some("Denk an den Tee.".into()),
                ..Default::default()
            },
            at(10, 0),
        )
        .unwrap();
    let w = desired(&reminder, &c);
    assert_eq!(w.description, "Erinnerung: Tee");
    assert_eq!(w.tags, ["archy"]);
    assert_eq!(w.project, "Archy");
    assert_eq!(w.due, Some(at(10, 2)));
    assert!(first_annotation(&reminder, Berlin).contains("„Denk an den Tee.“"));
    let archy = s
        .open(
            &RequestOpenArgs {
                title: "Wertstoffhof".into(),
                next_step: "nachsehen".into(),
                background: Some(true),
                ..Default::default()
            },
            at(10, 0),
        )
        .unwrap();
    let w = desired(&archy, &c);
    assert_eq!(w.tags, ["waiting", "archy"]);
    let a = first_annotation(&archy, Berlin);
    assert!(
        a.starts_with("Warten auf: Archy (Anliegen r3, seit 05.12.2026 10:00)"),
        "{a}"
    );
    assert!(a.contains("Nächster Schritt: nachsehen"), "{a}");
    assert_eq!(
        annotation_of(&format!("- 2026-12-05 10:01 — {}", requests::RUN_STARTED)),
        None
    );
    assert_eq!(
        annotation_of("- 2026-12-05 10:01 — erledigt: ok").as_deref(),
        Some("Agent Archy: 2026-12-05 10:01 — erledigt: ok")
    );
    assert!(needs_push(&archy));
}

#[tokio::test]
async fn requests_go_to_runway_and_come_back_closed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("secrets.env"),
        "RUNWAY_API_KEY=test-key-123\n",
    )
    .unwrap();
    let (url, fake) = start_fake(Some("test-key-123")).await;
    let rw = Runway::new(config(&url, dir.path(), "RUNWAY_API_KEY"));
    let mut w = worker(rw.clone());
    let (_d, mut s) = store();

    // a reminder: a task with due date and the tag; nothing again while nothing changed
    let mut r = s
        .open(
            &RequestOpenArgs {
                title: "Tee".into(),
                wake_at: Some("2026-12-05T10:02:00+01:00".into()),
                remind: Some("Denk an den Tee.".into()),
                ..Default::default()
            },
            at(10, 0),
        )
        .unwrap();
    let synced = w.push(&r).await.unwrap().unwrap();
    assert_eq!(
        synced,
        Synced {
            id: "r1".into(),
            uuid: Some("u1".into()),
            notes: 1
        }
    );
    {
        let f = fake.lock().unwrap();
        let t = &f.tasks[0];
        assert_eq!(t["description"], "Erinnerung: Tee");
        assert_eq!(t["due"], "2026-12-05T09:02:00Z");
        assert_eq!(t["tags"], json!(["archy"]));
        assert_eq!(t["project"], "Archy");
        // create takes no annotation here: it came as one
        assert_eq!(t["annotations"].as_array().unwrap().len(), 1);
        assert_eq!(f.refused, 0, "the key went along");
    }
    r.header.runway_uuid = synced.uuid.clone();
    r.header.runway_notes = Some(synced.notes);
    assert_eq!(w.push(&r).await.unwrap(), None);
    let calls = fake.lock().unwrap().calls.len();
    assert_eq!(w.push(&r).await.unwrap(), None);
    assert_eq!(
        fake.lock().unwrap().calls.len(),
        calls,
        "no write without a change"
    );

    // told: the reminder's task is done (a hub snapshot without the uuid does not create it again)
    r.header.state = RequestState::Done;
    r.header.runway_uuid = None;
    r.note(
        at(10, 2),
        Berlin,
        "Erinnerung fällig (n1): „Denk an den Tee.“; erledigt",
    );
    let synced = w.push(&r).await.unwrap().unwrap();
    assert_eq!(synced.notes, 2);
    {
        let f = fake.lock().unwrap();
        assert_eq!(f.tasks.len(), 1);
        assert_eq!(f.tasks[0]["status"], "completed");
        assert_eq!(f.tasks[0]["annotations"].as_array().unwrap().len(), 2);
    }

    // Archy's own: waiting, then dropped → deleted
    let mut b = s
        .open(
            &RequestOpenArgs {
                title: "Wertstoffhof".into(),
                next_step: "x".into(),
                background: Some(true),
                ..Default::default()
            },
            at(10, 0),
        )
        .unwrap();
    let synced = w.push(&b).await.unwrap().unwrap();
    assert_eq!(
        fake.lock().unwrap().tasks[1]["tags"],
        json!(["waiting", "archy"])
    );
    b.header.runway_uuid = synced.uuid;
    b.header.runway_notes = Some(synced.notes);
    b.note(at(10, 5), Berlin, requests::RUN_STARTED);
    b.header.state = RequestState::Dropped;
    b.note(at(10, 6), Berlin, "verworfen: nicht mehr nötig");
    w.push(&b).await.unwrap();
    {
        let f = fake.lock().unwrap();
        assert_eq!(f.tasks[1]["status"], "deleted");
        let notes: Vec<String> = f.tasks[1]["annotations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            notes.len(),
            2,
            "the run's start line is not an annotation: {notes:?}"
        );
        assert!(notes[1].contains("verworfen: nicht mehr nötig"));
    }

    // a request that was opened and closed while runway was away is not created at all
    let mut c = s
        .open(
            &RequestOpenArgs {
                title: "Kurz".into(),
                next_step: "x".into(),
                ..Default::default()
            },
            at(10, 0),
        )
        .unwrap();
    c.header.state = RequestState::Done;
    let n = fake.lock().unwrap().tasks.len();
    assert_eq!(w.push(&c).await.unwrap().unwrap().uuid, None);
    assert_eq!(fake.lock().unwrap().tasks.len(), n);
}

#[tokio::test]
async fn a_changed_request_changes_its_task() {
    let dir = tempfile::tempdir().unwrap();
    let (url, fake) = start_fake(None).await;
    let rw = Runway::new(config(&url, dir.path(), ""));
    let mut w = worker(rw.clone());
    let (_d, mut s) = store();
    s.open(
        &RequestOpenArgs {
            title: "Tee".into(),
            wake_at: Some("2026-12-05T10:02:00+01:00".into()),
            remind: Some("Tee!".into()),
            ..Default::default()
        },
        at(10, 0),
    )
    .unwrap();
    let r = s.get("r1").unwrap();
    let synced = w.push(&r).await.unwrap().unwrap();
    let mut r = r;
    r.header.runway_uuid = synced.uuid;
    r.header.runway_notes = Some(synced.notes);
    s.save_quiet(&r).unwrap();
    let (r, _) = s
        .update(
            &RequestUpdateArgs {
                id: "r1".into(),
                wake_at: Some("2026-12-05T10:30:00+01:00".into()),
                ..Default::default()
            },
            at(10, 1),
        )
        .unwrap();
    w.push(&r).await.unwrap();
    {
        let f = fake.lock().unwrap();
        assert_eq!(f.tasks[0]["due"], "2026-12-05T09:30:00Z");
        let modify = f
            .calls
            .iter()
            .find(|(n, _)| n.starts_with("update_task"))
            .unwrap();
        assert_eq!(
            modify.1["tags_add"],
            json!([]),
            "tags as add/remove when the tool has no tags"
        );
        assert_eq!(f.tasks[0]["annotations"].as_array().unwrap().len(), 2);
    }
    // the list: from runway
    let tasks = rw.tasks(&["u1".into()]).await.unwrap();
    let local = LocalRequest::of(&s.get("r1").unwrap());
    let mut linked = local.clone();
    linked.uuid = Some("u1".into());
    let text = render_open(&[&linked], &tasks, "archy", Berlin);
    assert!(text.contains("r1 [open] Erinnerung: Tee · Projekt Archy · +archy · fällig 2026-12-05 10:30 · in runway"), "{text}");
    // closed elsewhere
    rw.complete("u1").await.unwrap();
    assert_eq!(rw.get("u1").await.unwrap().unwrap().status, "completed");
    let tasks = rw.tasks(&["u1".into()]).await.unwrap();
    let text = render_open(&[&linked], &tasks, "archy", Berlin);
    assert!(text.contains("nicht mehr offen"), "{text}");
}

#[tokio::test]
async fn a_wrong_key_is_an_error_without_the_key() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("secrets.env"),
        "RUNWAY_API_KEY=wrong-secret-value\n",
    )
    .unwrap();
    let (url, _fake) = start_fake(Some("right")).await;
    let rw = Runway::new(config(&url, dir.path(), "RUNWAY_API_KEY"));
    let e = rw
        .create(&NewTask {
            description: "x".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(e.starts_with("runway:"), "{e}");
    assert!(!e.contains("wrong-secret-value"), "{e}");
}

#[test]
fn the_list_shows_unsynced_and_foreign_tasks() {
    let local = LocalRequest {
        id: "r4".into(),
        title: "Wertstoffhof".into(),
        state: "waiting".into(),
        next_step: "fragen".into(),
        uuid: None,
        wake_at: None,
        remind: None,
        background: true,
    };
    let foreign = Task {
        uuid: "abcdef1234".into(),
        description: "Fenster putzen lassen".into(),
        status: "pending".into(),
        tags: vec!["archy".into()],
        ..Default::default()
    };
    let other = Task {
        uuid: "zz".into(),
        description: "Max' eigene Sache".into(),
        status: "pending".into(),
        ..Default::default()
    };
    let tasks = HashMap::from([
        ("abcdef1234".to_string(), foreign),
        ("zz".to_string(), other),
    ]);
    let text = render_open(&[&local], &tasks, "archy", Berlin);
    assert!(
        text.contains(
            "r4 [waiting] Wertstoffhof · noch nicht in runway — next: fragen · background"
        ),
        "{text}"
    );
    assert!(
        text.contains("runway abcdef12 Fenster putzen lassen · +archy (no request of yours)"),
        "{text}"
    );
    assert!(!text.contains("eigene Sache"));
    assert!(render_open(&[], &HashMap::new(), "archy", Berlin).starts_with("No open requests"));
}

#[tokio::test]
async fn an_id_used_again_for_a_new_request_gets_its_own_task() {
    // a test instance put back to a clean state while the core runs: r1 comes again
    let dir = tempfile::tempdir().unwrap();
    let (url, fake) = start_fake(None).await;
    let rw = Runway::new(config(&url, dir.path(), ""));
    let mut w = worker(rw.clone());
    let (_d, mut s) = store();
    s.open(
        &RequestOpenArgs {
            title: "Holz".into(),
            ..Default::default()
        },
        at(10, 0),
    )
    .unwrap();
    w.push(&s.get("r1").unwrap()).await.unwrap().unwrap();
    let (_d2, mut s2) = store();
    s2.open(
        &RequestOpenArgs {
            title: "Tee".into(),
            wake_at: Some("2026-12-05T10:32:00+01:00".into()),
            remind: Some("Tee!".into()),
            ..Default::default()
        },
        at(10, 30),
    )
    .unwrap();
    let synced = w.push(&s2.get("r1").unwrap()).await.unwrap().unwrap();
    assert_eq!(synced.uuid.as_deref(), Some("u2"));
    assert_eq!(fake.lock().unwrap().tasks.len(), 2);
}
