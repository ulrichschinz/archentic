//! The fixed list of things a card can do, and the executor: when the person says yes, the core
//! carries out exactly the card's payload. Code, no model; nothing is reworded.
//!
//! | `action` | payload | what happens |
//! |---|---|---|
//! | `runway.create`, `runway.file`, `runway.update`, `runway.complete` | `{tool, arguments}` | the core calls that runway tool with exactly these arguments ([`RunwayClient`]) |
//! | `cockpit.write` | `{path, content, mode?}` | a new file in the cockpit (`mode: "create"`, never overwrites) or text appended to one (`mode: "append"`) |
//! | `cockpit.move` | `{from, to, status?}` | filing: a brief `inbox/<name>.md` goes to `inbox/archive/<name>.md` with `status: done`, its links follow (the same as `brain_file`) |
//! | `decision.mark` | `{path, choice}` | a decision under `decisions/` becomes `decided`, with the choice and the date |
//! | `user.rule` | `{rule, reason?, dream_proposal?}` | a rule in `USER.md` (date, reason); without a cockpit in `lessons.md` |
//! | `task.start` | the arguments of `request_open` | a request (in the background with `background: true`) |
//! | `tool.call` | `{tool, arguments}` | one tool of the core or a module with fixed arguments, through the guardian with the card as the yes |
//!
//! Not on the list: sending, paying, deleting outside, git. Cards with `origin: external` may only
//! do `runway.*` and `cockpit.move`.

use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde_json::Value;

use super::card::{Card, Origin};
use super::undo;
use crate::{requests::RequestOpenArgs, snapshot::BoxFuture};

/// Every action a card may carry.
pub const ACTIONS: [&str; 10] = [
    "runway.create",
    "runway.file",
    "runway.update",
    "runway.complete",
    "cockpit.write",
    "cockpit.move",
    "decision.mark",
    "user.rule",
    "task.start",
    "tool.call",
];

/// What a card with `origin: external` may do.
pub const EXTERNAL_ACTIONS: [&str; 5] = [
    "runway.create",
    "runway.file",
    "runway.update",
    "runway.complete",
    "cockpit.move",
];

/// Folders and files of the cockpit no card writes into or moves anything in or out of: the
/// contract, the tools, the agents' settings, the conversations, the cards themselves (only the
/// store writes those), the templates and the personas.
const FORBIDDEN: [&str; 12] = [
    "AGENTS.md",
    "USER.md",
    "CLAUDE.md",
    ".mcp.json",
    ".claude",
    "tools",
    "skills",
    "templates",
    "conversations",
    "proposals",
    "personas",
    ".index",
];

/// Core tools a card never calls (they decide or change rules; the Mappe has its own way).
const LOCKED_TOOLS: [&str; 8] = [
    "dream_accept",
    "dream_reject",
    "lanes_set",
    "mappe_propose",
    "mappe_revise",
    "mappe_open",
    "restore_from_snapshot",
    "settings",
];

/// Words in a runway tool's name that mean deleting.
const RUNWAY_DELETE: [&str; 4] = ["delete", "remove", "purge", "destroy"];

/// runway, as far as the Mappe needs it. The core's runway client (step 8, from `secrets.env`,
/// never seen by the model) implements it; tests use a fake.
pub trait RunwayClient: Send + Sync {
    /// Call one runway tool with exactly these arguments; the text of its result.
    fn call_tool(&self, tool: &str, arguments: Value) -> BoxFuture<Result<String, String>>;
    /// Make a next action for the person („mache ich selbst“). Returns its id or a short text.
    fn create_action(&self, title: &str, note: &str) -> BoxFuture<Result<String, String>>;
    /// One task as runway sends it (for taking a card back: how it was before). `None`: runway
    /// does not know it.
    fn get_task(&self, _uuid: &str) -> BoxFuture<Result<Option<Value>, String>> {
        Box::pin(async { Ok(None) })
    }
}

/// No runway connected (test instance without the fake, or no key): every call fails.
#[derive(Debug, Default)]
pub struct NoRunway;

pub const NO_RUNWAY: &str = "runway ist nicht angebunden.";

impl RunwayClient for NoRunway {
    fn call_tool(&self, _tool: &str, _arguments: Value) -> BoxFuture<Result<String, String>> {
        Box::pin(async { Err(NO_RUNWAY.to_string()) })
    }
    fn create_action(&self, _title: &str, _note: &str) -> BoxFuture<Result<String, String>> {
        Box::pin(async { Err(NO_RUNWAY.to_string()) })
    }
}

/// What the executor needs from the rest of the core.
pub trait CoreEffects: Send + Sync {
    /// Open a request (`request_open`).
    fn start_task(&self, args: RequestOpenArgs) -> BoxFuture<Result<String, String>>;
    /// Call a tool of the core or a module (`mcp__archentic__<name>`) through the guardian, with
    /// the card `card_id` as the person's yes.
    fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
        card_id: &str,
    ) -> BoxFuture<Result<String, String>>;
}

/// Is `action` with `payload` allowed for a card of `origin`? Checked when a card is written and
/// again before it is carried out. `cockpit`: the cockpit folder, if there is one.
pub fn validate(
    action: &str,
    payload: &Value,
    origin: Origin,
    cockpit: Option<&Path>,
) -> Result<(), String> {
    if !ACTIONS.contains(&action) {
        return Err(format!(
            "Die Handlung {action:?} steht nicht auf der festen Liste ({}).",
            ACTIONS.join(", ")
        ));
    }
    if origin == Origin::External && !EXTERNAL_ACTIONS.contains(&action) {
        return Err(format!(
            "Eine Karte aus einem fremden Text (origin external) darf nur runway und Ablage \
             auslösen, nicht {action}."
        ));
    }
    let obj = payload
        .as_object()
        .ok_or("Die Nutzlast muss ein JSON-Objekt sein.")?;
    let text = |key: &str| -> Result<&str, String> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("In der Nutzlast fehlt {key:?} (Text) für {action}."))
    };
    let need_cockpit = || {
        cockpit
            .map(|_| ())
            .ok_or_else(|| format!("{action} braucht das Cockpit (cockpit_dir in core.toml)."))
    };
    match action {
        a if a.starts_with("runway.") => {
            let tool = text("tool")?;
            let lower = tool.to_lowercase();
            if RUNWAY_DELETE.iter().any(|w| lower.contains(w)) {
                return Err(format!("Löschen steht nicht auf der Liste ({tool})."));
            }
            arguments(obj)?;
        }
        "cockpit.write" => {
            need_cockpit()?;
            check_rel(text("path")?)?;
            text("content")?;
            match obj.get("mode").and_then(Value::as_str).unwrap_or("create") {
                "create" | "append" => {}
                m => return Err(format!("mode {m:?}: create oder append.")),
            }
        }
        "cockpit.move" => {
            // filing only: a brief directly in inbox/ to inbox/archive/ under its name
            need_cockpit()?;
            let from = text("from")?;
            let to = text("to")?;
            check_rel(from)?;
            check_rel(to)?;
            let name = from
                .strip_prefix("inbox/")
                .filter(|n| !n.contains('/'))
                .ok_or_else(|| {
                    format!("cockpit.move legt nur Briefe aus inbox/ ab (inbox/<name>.md), nicht {from}.")
                })?;
            if to != format!("inbox/archive/{name}") {
                return Err(format!(
                    "cockpit.move legt {from} unter inbox/archive/{name} ab, nicht unter {to}."
                ));
            }
            match obj.get("status").and_then(Value::as_str).map(str::trim) {
                None | Some("") | Some("done") => {}
                Some(st) => return Err(format!("status {st:?}: abgelegt wird mit done.")),
            }
        }
        "decision.mark" => {
            need_cockpit()?;
            let path = text("path")?;
            check_rel(path)?;
            if !path.starts_with("decisions/") {
                return Err(format!(
                    "decision.mark gilt nur für decisions/, nicht {path}."
                ));
            }
            text("choice")?;
        }
        "user.rule" => {
            text("rule")?;
        }
        "task.start" => {
            serde_json::from_value::<RequestOpenArgs>(payload.clone())
                .map_err(|e| format!("Nutzlast für task.start: {e}"))?;
            text("title")?;
        }
        "tool.call" => {
            let tool = text("tool")?;
            let Some(name) = tool.strip_prefix("mcp__archentic__") else {
                return Err(format!(
                    "tool.call ruft nur Werkzeuge des Kerns und seiner Module (mcp__archentic__…), nicht {tool}."
                ));
            };
            if LOCKED_TOOLS.contains(&name) || name.starts_with("mappe_") {
                return Err(format!("{name} ruft keine Karte auf."));
            }
            arguments(obj)?;
        }
        _ => unreachable!("checked against ACTIONS"),
    }
    Ok(())
}

fn arguments(obj: &serde_json::Map<String, Value>) -> Result<Value, String> {
    match obj.get("arguments") {
        None | Some(Value::Null) => Ok(Value::Object(Default::default())),
        Some(v @ Value::Object(_)) => Ok(v.clone()),
        Some(_) => Err("arguments muss ein JSON-Objekt sein.".into()),
    }
}

/// A path relative to the cockpit that a card may touch.
fn check_rel(rel: &str) -> Result<(), String> {
    let p = Path::new(rel);
    if p.is_absolute() || rel.starts_with('~') {
        return Err(format!("{rel}: nur Pfade relativ zum Cockpit."));
    }
    let mut first = None;
    for c in p.components() {
        match c {
            Component::Normal(s) => {
                let s = s.to_string_lossy();
                if s.starts_with('.') {
                    return Err(format!("{rel}: versteckte Ordner und Dateien sind tabu."));
                }
                first.get_or_insert_with(|| s.to_string());
            }
            Component::CurDir => {}
            _ => return Err(format!("{rel}: nur Pfade innerhalb des Cockpits.")),
        }
    }
    let first = first.ok_or_else(|| format!("{rel}: kein Pfad."))?;
    if FORBIDDEN.contains(&first.as_str()) {
        return Err(format!("{rel}: {first} ändert keine Karte."));
    }
    if crate::brain::is_conflict_name(rel) {
        return Err(format!("{rel}: Konfliktkopien fasst der Kern nicht an."));
    }
    if !rel.ends_with(".md") {
        return Err(format!("{rel}: nur Markdown-Dateien (.md)."));
    }
    Ok(())
}

/// Carries out cards.
pub struct Executor {
    pub cockpit: Option<PathBuf>,
    /// Where `lessons.md` lies (the brain root), for `user.rule` without a cockpit and the
    /// dream's reports.
    pub brain_root: PathBuf,
    /// Where the dream's reports are (`memory/archy/dreaming/` in the cockpit, else
    /// `<brain>/dreams/`): a card of a dream proposal marks it there.
    pub dreams_dir: PathBuf,
    pub runway: Arc<dyn RunwayClient>,
    pub core: Arc<dyn CoreEffects>,
    pub tz: Tz,
}

impl Executor {
    /// The cockpit path of `rel`, checked again against symlinks that lead out of it.
    fn place(&self, rel: &str) -> Result<PathBuf, String> {
        check_rel(rel)?;
        let root = self
            .cockpit
            .as_deref()
            .ok_or("Kein Cockpit eingestellt (cockpit_dir).")?;
        let path = root.join(rel);
        let root_real = root
            .canonicalize()
            .map_err(|e| format!("Cockpit {}: {e}", root.display()))?;
        // the deepest folder that exists must lie inside the cockpit
        let mut probe = path.parent().map(Path::to_path_buf);
        while let Some(p) = probe {
            if let Ok(real) = p.canonicalize() {
                if !real.starts_with(&root_real) {
                    return Err(format!("{rel} führt aus dem Cockpit hinaus."));
                }
                break;
            }
            probe = p.parent().map(Path::to_path_buf);
        }
        if path.is_symlink() {
            return Err(format!(
                "{rel} ist ein Verweis; den fasst der Kern nicht an."
            ));
        }
        Ok(path)
    }

    /// Carry out the card's payload (checked again first). The German result for the person.
    pub async fn run(&self, card: &Card, now: DateTime<Utc>) -> Result<String, String> {
        let payload = card
            .payload
            .clone()
            .ok_or("Die Karte hat keine Nutzlast, es gibt nichts auszuführen.")?;
        validate(&card.action, &payload, card.origin, self.cockpit.as_deref())?;
        let s = |k: &str| {
            payload
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let date = now.with_timezone(&self.tz).date_naive();
        let german_date = date.format("%d.%m.%Y").to_string();
        match card.action.as_str() {
            a if a.starts_with("runway.") => {
                let tool = s("tool");
                let tool = tool
                    .strip_prefix("mcp__runway__")
                    .unwrap_or(&tool)
                    .to_string();
                let args = payload
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| Value::Object(Default::default()));
                let out = self.runway.call_tool(&tool, args.clone()).await?;
                Ok(runway_done(&card.action, &args, &out))
            }
            "cockpit.write" => {
                let rel = s("path");
                let path = self.place(&rel)?;
                let content = payload
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let append = payload.get("mode").and_then(Value::as_str) == Some("append");
                if append {
                    // read again right before writing; a change in between is kept
                    crate::cockpit::update_file(&path, |current| {
                        let mut current = current
                            .ok_or_else(|| format!("{rel} gibt es nicht, zum Anhängen."))?
                            .to_string();
                        if !current.ends_with('\n') {
                            current.push('\n');
                        }
                        current.push_str(content.trim_end());
                        current.push('\n');
                        Ok(current)
                    })?;
                    Ok(format!("An {rel} angehängt."))
                } else {
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                    }
                    let mut text = content;
                    if !text.ends_with('\n') {
                        text.push('\n');
                    }
                    crate::cockpit::update_file(&path, |current| match current {
                        Some(_) => Err(format!("{rel} gibt es schon; überschrieben wird nichts.")),
                        None => Ok(text.clone()),
                    })?;
                    Ok(format!("{rel} ist angelegt."))
                }
            }
            "cockpit.move" => {
                // the same filing as `brain_file`: status done, links follow, the archive copy
                // first, nothing lost when the brief changes meanwhile
                let (from_rel, to_rel) = (s("from"), s("to"));
                self.place(&from_rel)?;
                self.place(&to_rel)?;
                let root = self
                    .cockpit
                    .as_deref()
                    .ok_or("Kein Cockpit eingestellt (cockpit_dir).")?;
                let cockpit = crate::cockpit::Cockpit::new(root, self.tz.name());
                let filed = cockpit
                    .file_from_inbox_at(&from_rel, None, now.with_timezone(&self.tz))
                    .map_err(|e| format!("Ablage von {from_rel} ging nicht: {e}"))?;
                let mut out = format!("Abgelegt: {from_rel} liegt jetzt unter {to_rel}.");
                if !filed.relinked.is_empty() {
                    out.push_str(&format!(
                        " Verweise nachgezogen in {}.",
                        filed.relinked.join(", ")
                    ));
                }
                if !filed.left.is_empty() {
                    out.push_str(&format!(
                        " Noch auf den alten Ort verweisen (geschützt, bitte selbst ändern): {}.",
                        filed.left.join(", ")
                    ));
                }
                Ok(out)
            }
            "decision.mark" => {
                let rel = s("path");
                let path = self.place(&rel)?;
                let choice = s("choice");
                crate::cockpit::update_file(&path, |current| {
                    let text = current.ok_or_else(|| format!("{rel} gibt es nicht."))?;
                    mark_decision(text, &choice, &german_date, &date.to_string())
                })?;
                Ok(format!(
                    "Die Entscheidung in {rel} steht jetzt auf entschieden: {}",
                    s("choice")
                ))
            }
            "user.rule" => {
                let rule = s("rule");
                let reason = s("reason");
                let out = match &self.cockpit {
                    Some(root) => {
                        // the one write path into USER.md (step 8e)
                        crate::cockpit::write_user_rule(
                            root,
                            &user_rule_line(&rule, &reason, &german_date),
                        )?;
                        format!("Die Vorgabe steht jetzt in USER.md: „{rule}“.")
                    }
                    None => {
                        let id = crate::dream::add_lesson(&self.brain_root, &rule, &card.id, date)?;
                        format!("Die Lehre {id} steht jetzt in lessons.md: „{rule}“.")
                    }
                };
                if let Some(pid) = payload.get("dream_proposal").and_then(Value::as_str) {
                    let _ = crate::dream::mark_proposal(
                        &self.dreams_dir,
                        pid,
                        true,
                        &format!(" card={}", card.id),
                        date,
                    );
                }
                Ok(out)
            }
            "task.start" => {
                let args: RequestOpenArgs =
                    serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
                let out = self.core.start_task(args).await?;
                if let Some(pid) = payload.get("dream_proposal").and_then(Value::as_str) {
                    let _ = crate::dream::mark_proposal(
                        &self.dreams_dir,
                        pid,
                        true,
                        &format!(" card={}", card.id),
                        date,
                    );
                }
                Ok(format!("Anliegen angelegt: {}", short(&out, 200)))
            }
            "tool.call" => {
                let args = payload
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| Value::Object(Default::default()));
                let out = self.core.call_tool(&s("tool"), args, &card.id).await?;
                Ok(format!("Ausgeführt: {}", short(&out, 300)))
            }
            other => Err(format!("{other} steht nicht auf der Liste.")),
        }
    }

    /// What a card will change, kept before it runs (for taking it back). Never fails: without a
    /// picture the card can only not be taken back.
    pub async fn capture(&self, card: &Card) -> undo::Image {
        let mut image = undo::Image::default();
        let Some(payload) = card.payload.as_ref() else {
            return image;
        };
        let s = |k: &str| {
            payload
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let read = |root: &Path, rel: &str| std::fs::read_to_string(root.join(rel)).ok();
        match card.action.as_str() {
            "runway.update" => {
                if let Some(uuid) = payload.pointer("/arguments/uuid").and_then(Value::as_str) {
                    match self.runway.get_task(uuid).await {
                        Ok(t) => image.task = t,
                        Err(e) => {
                            tracing::warn!(card = card.id, "runway task before the card: {e}")
                        }
                    }
                }
            }
            "cockpit.write" | "decision.mark" => {
                if let Some(root) = self.cockpit.as_deref() {
                    let rel = s("path");
                    image.files.push(undo::FileImage {
                        before: read(root, &rel),
                        path: rel,
                        after: None,
                    });
                }
            }
            "user.rule" => {
                if let Some(root) = self.cockpit.as_deref() {
                    image.files.push(undo::FileImage {
                        before: read(root, "USER.md"),
                        path: "USER.md".into(),
                        after: None,
                    });
                }
            }
            "cockpit.move" => {
                if let Some(root) = self.cockpit.as_deref() {
                    let (from, to) = (s("from"), s("to"));
                    let name = from.rsplit('/').next().unwrap_or(&from).to_string();
                    image.files.push(undo::FileImage {
                        before: read(root, &from),
                        path: from.clone(),
                        after: None,
                    });
                    image.files.push(undo::FileImage {
                        before: read(root, &to),
                        path: to.clone(),
                        after: None,
                    });
                    // the documents whose links may follow the brief
                    let cockpit = crate::cockpit::Cockpit::new(root, self.tz.name());
                    for rel in cockpit.documents() {
                        if rel == from || rel == to {
                            continue;
                        }
                        if let Some(text) = read(root, &rel)
                            && text.contains(&name)
                        {
                            image.files.push(undo::FileImage {
                                path: rel,
                                before: Some(text),
                                after: None,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        image
    }

    /// After the card ran: how the files are now, and the picture kept (only what changed).
    pub fn keep(&self, card: &Card, mut image: undo::Image) {
        if let Some(root) = self.cockpit.as_deref() {
            for f in &mut image.files {
                f.after = std::fs::read_to_string(root.join(&f.path)).ok();
            }
        }
        image.files.retain(|f| f.before != f.after);
        if image.task.is_none() && image.files.is_empty() {
            return;
        }
        if let Err(e) = undo::save(&self.brain_root, &card.id, &image) {
            tracing::warn!(card = card.id, "picture for taking back not kept: {e}");
        }
    }

    /// Turn a card's Ja back (see [`undo`]). `before`: how a runway task was, when the card is
    /// older than its picture. The German result.
    pub async fn undo(&self, card: &Card, before: Option<Value>) -> Result<String, String> {
        let image = undo::load(&self.brain_root, &card.id);
        let payload = card.payload.clone().unwrap_or(Value::Null);
        let result = match card.action.as_str() {
            "runway.update" => {
                let before = before
                    .or_else(|| image.as_ref().and_then(|i| i.task.clone()))
                    .ok_or(
                        "Ich weiß nicht, wie die Aufgabe vorher war; ändere sie bitte in runway \
                         selbst zurück.",
                    )?;
                let args = payload.get("arguments").cloned().unwrap_or(Value::Null);
                let inverse = undo::runway_inverse(&args, &before)?;
                let tool = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let tool = tool.strip_prefix("mcp__runway__").unwrap_or(tool);
                self.runway.call_tool(tool, inverse.clone()).await?;
                Ok(format!(
                    "In runway zurückgestellt: {}.",
                    runway_changes(&inverse)
                ))
            }
            "runway.complete" => Err(
                "Abhaken nehme ich nicht zurück; öffne die Aufgabe bitte in runway wieder.".into(),
            ),
            "runway.create" | "runway.file" => Err(
                "Eine angelegte Aufgabe lösche ich nicht; lösch sie in runway selbst, wenn sie weg soll."
                    .into(),
            ),
            "cockpit.write" | "cockpit.move" | "decision.mark" | "user.rule" => {
                let root = self
                    .cockpit
                    .as_deref()
                    .ok_or("Kein Cockpit eingestellt (cockpit_dir).")?;
                let image = image.ok_or(
                    "Ich weiß nicht mehr, wie es vorher war; das stelle ich nicht zurück.",
                )?;
                undo::restore_files(root, &image.files)
            }
            _ => Err("Das nehme ich nicht zurück: es hat etwas gestartet, das schon läuft.".into()),
        }?;
        undo::forget(&self.brain_root, &card.id);
        Ok(result)
    }

    /// „Nein, mache ich selbst“: a next action for the person in runway (without runway: a
    /// request in the core).
    pub async fn do_it_myself(&self, card: &Card) -> Result<String, String> {
        let title = card.shown_question().trim_end_matches('?').to_string();
        let note = format!("Aus der Mappe (Karte {}): {}", card.id, card.context);
        match self.runway.create_action(&title, &note).await {
            Ok(id) => Ok(format!("In runway als Aktion für dich angelegt ({id}).")),
            Err(e) => {
                let args = RequestOpenArgs {
                    title: short(&title, 80),
                    next_step: "Macht der Mensch selbst".into(),
                    body: Some(note),
                    ..Default::default()
                };
                let out = self.core.start_task(args).await?;
                Ok(format!(
                    "runway ging nicht ({e}); als Anliegen vorgemerkt: {}",
                    short(&out, 120)
                ))
            }
        }
    }

    /// A card of the dream was rejected: mark its proposal in the report.
    pub fn dream_rejected(&self, card: &Card, now: DateTime<Utc>) {
        if let Some(pid) = card
            .payload
            .as_ref()
            .and_then(|p| p.get("dream_proposal"))
            .and_then(Value::as_str)
        {
            let date = now.with_timezone(&self.tz).date_naive();
            let _ = crate::dream::mark_proposal(&self.dreams_dir, pid, false, "", date);
        }
    }
}

/// What a runway card did, in plain German („In runway geändert: „Steuererklärung …“ – fällig
/// 07.12.2026, Projekt archentic, Tags dazu: next.“). Only the arguments and the task's name,
/// no raw answer.
fn runway_done(action: &str, args: &Value, out: &str) -> String {
    let parsed = serde_json::from_str::<Value>(out).ok();
    let name = parsed
        .as_ref()
        .and_then(|v| {
            ["description", "title"]
                .iter()
                .find_map(|k| v.get(*k).and_then(Value::as_str).map(String::from))
        })
        .filter(|d| !d.is_empty());
    let what = match action {
        "runway.complete" => "abgehakt",
        "runway.create" => "angelegt",
        "runway.file" => "eingeordnet",
        _ => "geändert",
    };
    let mut text = format!("In runway {what}");
    if let Some(n) = name {
        text.push_str(&format!(": „{}“", short(&n, 80)));
    }
    let changes = runway_changes(args);
    if !changes.is_empty() && action != "runway.complete" {
        text.push_str(&format!(" – {changes}"));
    }
    text.push('.');
    text
}

/// The changed fields of runway arguments, in plain German.
pub(crate) fn runway_changes(args: &Value) -> String {
    let Some(o) = args.as_object() else {
        return String::new();
    };
    let list = |v: &Value| {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    };
    let mut parts = Vec::new();
    for (k, v) in o {
        let text = v.as_str().unwrap_or("").trim();
        match k.as_str() {
            "uuid" | "id" => {}
            "due" => parts.push(if text.is_empty() {
                "ohne Fälligkeit".to_string()
            } else {
                match crate::runway::parse_due(text) {
                    Some(d) => format!(
                        "fällig {}",
                        d.with_timezone(&chrono_tz::Europe::Berlin)
                            .format("%d.%m.%Y")
                    ),
                    None => match chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
                        Ok(d) => format!("fällig {}", d.format("%d.%m.%Y")),
                        Err(_) => format!("fällig {text}"),
                    },
                }
            }),
            "project" => parts.push(if text.is_empty() {
                "ohne Projekt".to_string()
            } else {
                format!("Projekt {text}")
            }),
            "description" => parts.push(format!("heißt „{text}“")),
            "tags_add" | "add_tags" => parts.push(format!("Tags dazu: {}", list(v))),
            "tags_remove" | "remove_tags" => parts.push(format!("Tags weg: {}", list(v))),
            "tags" => parts.push(format!("Tags: {}", list(v))),
            other => parts.push(if text.is_empty() {
                format!("{other} leer")
            } else {
                format!("{other} {text}")
            }),
        }
    }
    parts.join(", ")
}

fn short(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        one.chars().take(max).collect::<String>() + "…"
    } else {
        one
    }
}

/// Set (or add) a flat frontmatter key.
pub fn set_frontmatter(text: &str, key: &str, value: &str) -> Result<String, String> {
    let rest = text
        .strip_prefix("---\n")
        .ok_or("Die Datei hat keinen Frontmatter-Kopf.")?;
    let end = rest.find("\n---").ok_or("Frontmatter nicht geschlossen.")?;
    let mut found = false;
    let mut lines: Vec<String> = rest[..end]
        .lines()
        .map(|l| {
            if !found && l.split_once(':').is_some_and(|(k, _)| k.trim() == key) {
                found = true;
                format!("{key}: {value}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !found {
        lines.push(format!("{key}: {value}"));
    }
    Ok(format!("---\n{}{}", lines.join("\n"), &rest[end..]))
}

/// A proposed decision → decided: `status: decided`, `decided: <iso>`, and under „##
/// Entscheidung“ the choice (replacing an `[OFFEN …]` line there, else appended to the section).
pub fn mark_decision(text: &str, choice: &str, german: &str, iso: &str) -> Result<String, String> {
    let (meta, _) = super::card::frontmatter(text).ok_or("Die Entscheidung hat keinen Kopf.")?;
    let get = |k: &str| {
        meta.iter()
            .find(|(m, _)| m == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    if get("type") != "decision" {
        return Err("Das ist keine Entscheidung (type decision).".into());
    }
    if get("status") != "proposed" {
        return Err(format!(
            "Die Entscheidung steht schon auf {:?}, nicht auf proposed.",
            get("status")
        ));
    }
    let text = set_frontmatter(text, "status", "decided")?;
    let text = set_frontmatter(&text, "decided", iso)?;
    let line = format!(
        "{} (entschieden über die Mappe, {german})",
        super::card::paragraph(choice)
    );
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let start = lines
        .iter()
        .position(|l| l.trim_start().starts_with("## Entscheidung"));
    match start {
        Some(i) => {
            let end = lines[i + 1..]
                .iter()
                .position(|l| l.starts_with("## "))
                .map(|j| i + 1 + j)
                .unwrap_or(lines.len());
            match (i + 1..end).find(|&j| lines[j].trim_start().starts_with("[OFFEN")) {
                Some(j) => lines[j] = line,
                None => {
                    // after the last non-empty line of the section
                    let mut at = end;
                    while at > i + 1 && lines[at - 1].trim().is_empty() {
                        at -= 1;
                    }
                    lines.insert(at, String::new());
                    lines.insert(at + 1, line);
                }
            }
        }
        None => {
            lines.push(String::new());
            lines.push("## Entscheidung".into());
            lines.push(String::new());
            lines.push(line);
        }
    }
    Ok(lines.join("\n") + "\n")
}

/// The line of a rule for `USER.md` that comes through the Mappe, with date and reason; written
/// by [`crate::cockpit::write_user_rule`], the same write path as `brain_user_rule` (step 8e).
pub fn user_rule_line(rule: &str, reason: &str, german: &str) -> String {
    let rule = super::card::paragraph(rule);
    if reason.trim().is_empty() {
        format!("- {rule} ({german}, über die Mappe).")
    } else {
        format!(
            "- {rule} ({german}, über die Mappe; Anlass: {}).",
            super::card::paragraph(reason)
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mappe::card::{NewCard, Status};
    use chrono::TimeZone;
    use serde_json::json;
    use std::sync::Mutex;

    /// Records runway calls.
    #[derive(Default)]
    pub struct FakeRunway {
        pub calls: Mutex<Vec<(String, Value)>>,
        pub fail: bool,
    }

    impl RunwayClient for FakeRunway {
        fn call_tool(&self, tool: &str, arguments: Value) -> BoxFuture<Result<String, String>> {
            self.calls
                .lock()
                .unwrap()
                .push((tool.to_string(), arguments));
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err("runway antwortet nicht".into())
                } else {
                    Ok("ok, uuid 1234".into())
                }
            })
        }
        fn create_action(&self, title: &str, note: &str) -> BoxFuture<Result<String, String>> {
            self.calls.lock().unwrap().push((
                "create_action".into(),
                json!({"title": title, "note": note}),
            ));
            Box::pin(async { Ok("a-77".to_string()) })
        }
    }

    /// Records tasks and tool calls.
    #[derive(Default)]
    pub struct FakeCore {
        pub tasks: Mutex<Vec<RequestOpenArgs>>,
        pub tools: Mutex<Vec<(String, Value, String)>>,
    }

    impl CoreEffects for FakeCore {
        fn start_task(&self, args: RequestOpenArgs) -> BoxFuture<Result<String, String>> {
            self.tasks.lock().unwrap().push(args);
            Box::pin(async { Ok("Opened r1.".to_string()) })
        }
        fn call_tool(
            &self,
            tool: &str,
            arguments: Value,
            card_id: &str,
        ) -> BoxFuture<Result<String, String>> {
            self.tools
                .lock()
                .unwrap()
                .push((tool.into(), arguments, card_id.into()));
            Box::pin(async { Ok("done".to_string()) })
        }
    }

    pub fn card(action: &str, payload: Value, origin: Origin) -> Card {
        let new = NewCard {
            title: "T".into(),
            agent: "archy".into(),
            kind: "durchsehen".into(),
            source: "s".into(),
            origin,
            action: action.into(),
            reversible: "yes".into(),
            expires: None,
            data_class: "internal".into(),
            round: 0,
            revises: None,
            question: "Q?".into(),
            context: "C.".into(),
            if_yes: "Y.".into(),
            preview: "P".into(),
            payload,
            laid_by: "vorgelegt".into(),
        };
        let text = crate::mappe::card::render(&new, "2026-12-05", "05.12.2026 06:00");
        let mut c = crate::mappe::card::parse(Path::new("/x/2026-12-05-t.md"), &text).unwrap();
        c.status = Status::Approved;
        c
    }

    fn now() -> DateTime<Utc> {
        chrono_tz::Europe::Berlin
            .with_ymd_and_hms(2026, 12, 5, 8, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn executor(cockpit: &Path) -> (Executor, Arc<FakeRunway>, Arc<FakeCore>) {
        let runway = Arc::new(FakeRunway::default());
        let core = Arc::new(FakeCore::default());
        (
            Executor {
                cockpit: Some(cockpit.to_path_buf()),
                brain_root: cockpit.to_path_buf(),
                dreams_dir: cockpit.join("dreams"),
                runway: runway.clone(),
                core: core.clone(),
                tz: chrono_tz::Europe::Berlin,
            },
            runway,
            core,
        )
    }

    #[test]
    fn the_list_and_external_origin() {
        let c = Some(Path::new("/c"));
        assert!(validate("mail.send", &json!({}), Origin::Internal, c).is_err());
        assert!(
            validate(
                "cockpit.write",
                &json!({"path": "knowledge/a.md", "content": "x"}),
                Origin::External,
                c
            )
            .is_err()
        );
        assert!(
            validate(
                "cockpit.move",
                &json!({"from": "inbox/a.md", "to": "inbox/archive/a.md"}),
                Origin::External,
                c
            )
            .is_ok()
        );
        assert!(
            validate(
                "runway.create",
                &json!({"tool": "add_task"}),
                Origin::External,
                c
            )
            .is_ok()
        );
        assert!(
            validate(
                "runway.update",
                &json!({"tool": "delete_task"}),
                Origin::Internal,
                c
            )
            .is_err()
        );
        for bad in [
            "../x.md",
            "/etc/x.md",
            "tools/mgmt.md",
            "AGENTS.md",
            ".claude/x.md",
            "proposals/x.md",
            "inbox/a.sync-conflict-1.md",
            "inbox/a.txt",
        ] {
            assert!(
                validate(
                    "cockpit.write",
                    &json!({"path": bad, "content": "x"}),
                    Origin::Internal,
                    c
                )
                .is_err(),
                "{bad}"
            );
        }
        assert!(
            validate(
                "cockpit.write",
                &json!({"path": "knowledge/a.md", "content": "x"}),
                Origin::Internal,
                None
            )
            .is_err(),
            "no cockpit"
        );
        assert!(
            validate(
                "tool.call",
                &json!({"tool": "mcp__archentic__dream_accept", "arguments": {"id": "d1"}}),
                Origin::Internal,
                c
            )
            .is_err()
        );
        assert!(
            validate(
                "tool.call",
                &json!({"tool": "Bash", "arguments": {}}),
                Origin::Internal,
                c
            )
            .is_err()
        );
        assert!(
            validate(
                "tool.call",
                &json!({"tool": "mcp__archentic__desktop_theme_set", "arguments": {"theme": "sol"}}),
                Origin::Internal,
                c
            )
            .is_ok()
        );
        assert!(validate("task.start", &json!({"title": "x"}), Origin::Internal, c).is_err());
        assert!(
            validate(
                "task.start",
                &json!({"title": "x", "next_step": "y"}),
                Origin::Internal,
                c
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn exactly_the_payload_runs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("inbox")).unwrap();
        std::fs::create_dir_all(root.join("decisions")).unwrap();
        std::fs::write(
            root.join("inbox/2026-12-03-a.md"),
            "---\ntype: brief\ntitle: \"A\"\nstatus: open\ndata_class: internal\n---\n\nText\n",
        )
        .unwrap();
        std::fs::write(
            root.join("decisions/d.md"),
            "---\ntype: decision\ntitle: \"D\"\nstatus: proposed\ndata_class: internal\n---\n\n# D\n\n## Entscheidung\n\n[OFFEN] — Max entscheidet.\n\n## Quellen\n- x\n",
        )
        .unwrap();
        std::fs::write(
            root.join("USER.md"),
            "---\ntype: user\n---\n\n# M\n\n## Arbeitsvorgaben für Agenten\n\n- Duzen.\n\n## Sonst\n",
        )
        .unwrap();
        let (ex, runway, core) = executor(root);

        // runway: exactly that tool with exactly these arguments
        let c = card(
            "runway.create",
            json!({"tool": "mcp__runway__add_task", "arguments": {"description": "Holz bestellen", "due": "2026-12-08"}}),
            Origin::Internal,
        );
        ex.run(&c, now()).await.unwrap();
        assert_eq!(
            runway.calls.lock().unwrap()[0],
            (
                "add_task".to_string(),
                json!({"description": "Holz bestellen", "due": "2026-12-08"})
            )
        );

        // filing with status
        let c = card(
            "cockpit.move",
            json!({"from": "inbox/2026-12-03-a.md", "to": "inbox/archive/2026-12-03-a.md", "status": "done"}),
            Origin::External,
        );
        ex.run(&c, now()).await.unwrap();
        let moved = std::fs::read_to_string(root.join("inbox/archive/2026-12-03-a.md")).unwrap();
        assert!(moved.contains("status: done"));
        assert!(!root.join("inbox/2026-12-03-a.md").exists());
        // again: the source is gone, nothing is overwritten
        assert!(ex.run(&c, now()).await.is_err());

        // a decision
        let c = card(
            "decision.mark",
            json!({"path": "decisions/d.md", "choice": "Option 1"}),
            Origin::Internal,
        );
        ex.run(&c, now()).await.unwrap();
        let d = std::fs::read_to_string(root.join("decisions/d.md")).unwrap();
        assert!(d.contains("status: decided\n"), "{d}");
        assert!(d.contains("decided: 2026-12-05\n"), "{d}");
        assert!(
            d.contains(
                "## Entscheidung\n\nOption 1 (entschieden über die Mappe, 05.12.2026)\n\n## Quellen"
            ),
            "{d}"
        );
        assert!(ex.run(&c, now()).await.is_err(), "already decided");

        // write: new file, never over one; append
        let c = card(
            "cockpit.write",
            json!({"path": "knowledge/neu.md", "content": "---\ntype: note\n---\nHallo"}),
            Origin::Internal,
        );
        ex.run(&c, now()).await.unwrap();
        assert!(ex.run(&c, now()).await.is_err());
        let c = card(
            "cockpit.write",
            json!({"path": "knowledge/neu.md", "content": "Mehr", "mode": "append"}),
            Origin::Internal,
        );
        ex.run(&c, now()).await.unwrap();
        assert!(
            std::fs::read_to_string(root.join("knowledge/neu.md"))
                .unwrap()
                .ends_with("Hallo\nMehr\n")
        );

        // a rule in USER.md, in its section
        let c = card(
            "user.rule",
            json!({"rule": "Nie vor 8 Uhr anrufen", "reason": "Rückblick"}),
            Origin::Internal,
        );
        ex.run(&c, now()).await.unwrap();
        let u = std::fs::read_to_string(root.join("USER.md")).unwrap();
        assert!(
            u.contains("- Duzen.\n- Nie vor 8 Uhr anrufen (05.12.2026, über die Mappe; Anlass: Rückblick).\n\n## Sonst"),
            "{u}"
        );

        // task and tool go to the core
        let c = card(
            "task.start",
            json!({"title": "Neue Fähigkeit: X", "next_step": "bauen"}),
            Origin::Internal,
        );
        ex.run(&c, now()).await.unwrap();
        assert_eq!(core.tasks.lock().unwrap()[0].title, "Neue Fähigkeit: X");
        let c = card(
            "tool.call",
            json!({"tool": "mcp__archentic__desktop_theme_set", "arguments": {"theme": "sol"}}),
            Origin::Internal,
        );
        ex.run(&c, now()).await.unwrap();
        assert_eq!(
            core.tools.lock().unwrap()[0],
            (
                "mcp__archentic__desktop_theme_set".to_string(),
                json!({"theme": "sol"}),
                "2026-12-05-t".to_string()
            )
        );

        // an external card that would write is refused even if its file says so
        let c = card(
            "cockpit.write",
            json!({"path": "knowledge/b.md", "content": "x"}),
            Origin::External,
        );
        assert!(ex.run(&c, now()).await.is_err());
        assert!(!root.join("knowledge/b.md").exists());

        // do it myself: an action in runway
        let c = card("runway.create", json!({"tool": "x"}), Origin::Internal);
        assert!(ex.do_it_myself(&c).await.unwrap().contains("a-77"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn no_way_out_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("knowledge")).unwrap();
        let (ex, _, _) = executor(dir.path());
        let c = card(
            "cockpit.write",
            json!({"path": "knowledge/x.md", "content": "x"}),
            Origin::Internal,
        );
        assert!(ex.run(&c, now()).await.is_err());
        assert!(!outside.path().join("x.md").exists());
    }
}
