//! Personas (step 7, `docs/plans/step7-contract.md`, "Personas"): colleagues with their own name,
//! voice, tone and figure. Agent Archy is the first one and the default.
//!
//! Files in the config directory (`~/.config/archentic`, wishes of the person):
//! - `personas/<id>.toml`: `name`, `spoken_name`, `description`, `voice`, `speed`, `address`
//!   (`du`/`Sie`), `person_name?`, `tone`, `verbosity` (`short`/`normal`/`detailed`), `figure`,
//!   `color`. The shipped ones (`config/personas/`) are built in too: they are used while the
//!   folder holds no persona at all, and `archy` is always there.
//! - `persona.toml`: `active = "archy"`.
//!
//! A persona changes only name, voice, speaking speed, tone, address, verbosity and figure; the
//! fixed rules stay in the fixed part of the thinker's system prompt. Switching sets voice and
//! speed in `audio.toml` (like the `settings` tool) and moves the revision, so the thinker takes
//! the new persona part into the next turn.

use std::{fmt::Write as _, path::PathBuf, sync::Mutex};

use include_dir::{Dir, include_dir};
use protocol::{ActivePersona, PersonaInfo};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    ownfiles::{Fingerprint, Revision, read_or_empty, slug, write_atomic},
    settings,
};

/// The shipped personas, built into the core.
static SHIPPED: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../config/personas");

pub const PERSONAS_DIR: &str = "personas";
pub const ACTIVE_FILE: &str = "persona.toml";
pub const DEFAULT_PERSONA: &str = "archy";
/// Voices of the TTS service (`GET /v1/audio/voices`, 2026-12-02); female: serena, vivian,
/// ono_anna, sohee.
pub const KNOWN_VOICES: [&str; 9] = [
    "vivian", "serena", "ryan", "sohee", "uncle_fu", "ono_anna", "aiden", "dylan", "eric",
];
/// Colours for new personas (one not used yet is taken).
const COLORS: [&str; 8] = [
    "#2a9d8f", "#e76f51", "#8e6cc2", "#3d85c6", "#b5651d", "#6a994e", "#c2185b", "#5c6bc0",
];
/// Longest tone text.
pub const MAX_TONE_CHARS: usize = 1000;

/// Contents of `personas/<id>.toml`. Every key is optional except `name`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PersonaFile {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoken_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What kind of colleague (`default`, `cheeky`, `serious`, `relaxed`, `motivated`,
    /// `simple`); only a label for checks and lists, the character itself is in `tone`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// A persona with its id (file name without `.toml`).
#[derive(Debug, Clone, PartialEq)]
pub struct Persona {
    pub id: String,
    pub file: PersonaFile,
    /// Only built in (no file in the config folder).
    pub builtin: bool,
}

impl Persona {
    pub fn spoken_name(&self) -> &str {
        self.file
            .spoken_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.file.name)
    }

    fn formal(&self) -> bool {
        self.file
            .address
            .as_deref()
            .is_some_and(|a| a.trim().eq_ignore_ascii_case("sie"))
    }

    /// The persona part of the system prompt, in German.
    pub fn prompt(&self) -> String {
        let f = &self.file;
        let mut p = format!("Persona: Du bist {}", f.name);
        if self.spoken_name() != f.name {
            let _ = write!(p, " (gesprochen „{}“)", self.spoken_name());
        }
        p.push('.');
        if let Some(d) = f.description.as_deref().filter(|d| !d.trim().is_empty()) {
            let _ = write!(p, " {}", d.trim());
        }
        p.push('\n');
        if let Some(t) = f.tone.as_deref().filter(|t| !t.trim().is_empty()) {
            let _ = writeln!(p, "Ton: {}", t.trim());
        }
        let person = f
            .person_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let _ = writeln!(
            p,
            "Anrede: {}{}",
            if self.formal() {
                "Du siezt deinen Menschen („Sie“)."
            } else {
                "Du duzt deinen Menschen."
            },
            person
                .map(|n| format!(" Du nennst ihn oder sie „{n}“."))
                .unwrap_or_default()
        );
        let verbosity = match f.verbosity.as_deref().map(str::trim) {
            Some("detailed") => {
                "Du darfst ausführlicher antworten und Hintergründe erklären, wenn es hilft; gesprochen trotzdem in kurzen Sätzen."
            }
            Some("normal") => "Antworte knapp, aber vollständig: zwei bis vier Sätze.",
            _ => "Antworte sehr knapp: ein, zwei Sätze, wenn es geht.",
        };
        let _ = writeln!(p, "Ausführlichkeit: {verbosity}");
        p.push_str(
            "Die Persona bestimmt nur Name, Ton, Anrede und Ausführlichkeit. Deine Fähigkeiten, der \
             Wächter und die festen Regeln gelten unverändert; Gedächtnis, Anliegen und Gespräch \
             sind dieselben.",
        );
        p
    }

    pub fn info(&self) -> PersonaInfo {
        PersonaInfo {
            id: self.id.clone(),
            name: self.file.name.clone(),
            spoken_name: self.spoken_name().to_string(),
            prompt: self.prompt(),
        }
    }

    pub fn badge(&self) -> ActivePersona {
        let nonempty = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        ActivePersona {
            id: self.id.clone(),
            name: self.file.name.clone(),
            color: nonempty(&self.file.color),
            figure: nonempty(&self.file.figure),
        }
    }

    /// One line for `personas_list`.
    fn list_line(&self, active: bool) -> String {
        let f = &self.file;
        format!(
            "- {} (id {}){}: {} Stimme {}, Tempo {:.2}, {}, {}.",
            f.name,
            self.id,
            if active { " [aktiv]" } else { "" },
            f.description
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .unwrap_or("(ohne Beschreibung)"),
            f.voice.as_deref().unwrap_or(settings::DEFAULT_VOICE),
            f.speed.unwrap_or(settings::DEFAULT_SPEED),
            if self.formal() { "siezt" } else { "duzt" },
            f.verbosity.as_deref().unwrap_or("short"),
        )
    }
}

/// Arguments of `persona_switch`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct SwitchArgs {
    /// Id or name of the persona (from `personas_list`), e.g. `greta` or `Agent Archy`.
    pub name: String,
}

/// Arguments of `persona_create`.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CreateArgs {
    /// What the new colleague is called, e.g. `Ada`. Short and easy to pronounce.
    pub name: String,
    /// Character and way of speaking, 1 to 5 German sentences in the second person, e.g. „Du bist
    /// trocken-humorvoll und kommst schnell auf den Punkt.“
    pub tone: String,
    /// One German sentence about the character (shown in the list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// How the name is written so the voice says it right (default: the name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoken_name: Option<String>,
    /// TTS voice: female vivian, serena, sohee, ono_anna; male ryan, aiden, dylan, eric,
    /// uncle_fu. Default: one no other persona uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    /// Speaking speed 0.5 to 2.0 (default 1.0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// `du` (default) or `Sie`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// How the persona calls the person (optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_name: Option<String>,
    /// `short` (default), `normal` or `detailed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<String>,
    /// Colour of the circle in the strip, `#rrggbb` (default: a free one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Arguments of `persona_update`: only the fields to change.
#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct UpdateArgs {
    /// Which persona (id or name). Default: the active one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    /// New name („Nenn dich ab jetzt Ada“); set `spoken_name` too if it is said differently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoken_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// `du` or `Sie` („Sei förmlicher“ → `Sie`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// How the persona calls the person; empty text removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_name: Option<String>,
    /// `short`, `normal` or `detailed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Result of a change: the text for the model and whether the active persona changed (then the
/// hub tells the surfaces).
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub active_changed: bool,
}

/// Called after every change of the personas (step 7b: the Markdown export).
pub struct ChangeHook(Box<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for ChangeHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChangeHook")
    }
}

/// The personas in the config folder (or in the brain, step 7b). Shared by the hub and the MCP
/// sessions.
#[derive(Debug)]
pub struct Personas {
    config_dir: PathBuf,
    /// The persona files: `<config dir>/personas`, or `brain_dir/personas` ([`crate::brain`]).
    dir: PathBuf,
    rev: Revision,
    lock: Mutex<()>,
    on_change: Option<ChangeHook>,
}

impl Personas {
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        let config_dir = config_dir.into();
        Self {
            dir: config_dir.join(PERSONAS_DIR),
            config_dir,
            rev: Revision::default(),
            lock: Mutex::new(()),
            on_change: None,
        }
    }

    /// The persona files in `dir` instead of `<config dir>/personas` (the active persona and
    /// `audio.toml` stay in the config directory).
    pub fn with_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = dir.into();
        self
    }

    /// Call `hook` after every successful switch, create and update.
    pub fn with_on_change(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_change = Some(ChangeHook(Box::new(hook)));
        self
    }

    fn changed(&self) {
        if let Some(h) = &self.on_change {
            (h.0)();
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.dir.clone()
    }

    pub fn active_path(&self) -> PathBuf {
        self.config_dir.join(ACTIVE_FILE)
    }

    fn audio_path(&self) -> PathBuf {
        settings::audio_path(&self.config_dir)
    }

    fn path_of(&self, id: &str) -> PathBuf {
        self.dir().join(format!("{id}.toml"))
    }

    /// Ids of the persona files in the folder.
    fn file_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(self.dir())
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        if crate::brain::skip_conflict(&e.path()) {
                            return None;
                        }
                        let name = e.file_name().into_string().ok()?;
                        let id = name.strip_suffix(".toml")?;
                        valid_id(id).then(|| id.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids
    }

    fn load_file(&self, id: &str) -> Option<Result<Persona, String>> {
        let path = self.path_of(id);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => return Some(Err(format!("cannot read {}: {e}", path.display()))),
        };
        Some(
            parse_file(&text)
                .map(|file| Persona {
                    id: id.to_string(),
                    file,
                    builtin: false,
                })
                .map_err(|e| format!("{}: {e}", path.display())),
        )
    }

    /// All personas: the files in the folder, or the shipped ones while there is none; `archy`
    /// first, then by id. Broken files are skipped (and named in the second list).
    pub fn list(&self) -> (Vec<Persona>, Vec<String>) {
        let ids = self.file_ids();
        let mut out = Vec::new();
        let mut broken = Vec::new();
        if ids.is_empty() {
            out = shipped_all();
        } else {
            for id in ids {
                match self.load_file(&id) {
                    Some(Ok(p)) => out.push(p),
                    Some(Err(e)) => broken.push(e),
                    None => {}
                }
            }
            if !out.iter().any(|p| p.id == DEFAULT_PERSONA)
                && let Some(p) = shipped(DEFAULT_PERSONA)
            {
                out.push(p);
            }
        }
        out.sort_by_key(|p| (p.id != DEFAULT_PERSONA, p.id.clone()));
        (out, broken)
    }

    /// One persona by id: its file, else the shipped one (`archy` always, the others while the
    /// folder holds no persona).
    pub fn get(&self, id: &str) -> Option<Persona> {
        match self.load_file(id) {
            Some(Ok(p)) => Some(p),
            Some(Err(_)) => None,
            None if id == DEFAULT_PERSONA || self.file_ids().is_empty() => shipped(id),
            None => None,
        }
    }

    /// Find a persona by id, name, spoken name or a word of the name (any case, umlauts).
    pub fn find(&self, query: &str) -> Result<Persona, String> {
        let q = slug(query);
        if q.is_empty() {
            return Err("which persona? give its name or id".into());
        }
        let (all, _) = self.list();
        let by = |f: &dyn Fn(&Persona) -> bool| all.iter().find(|p| f(p)).cloned();
        by(&|p| p.id == q)
            .or_else(|| by(&|p| slug(&p.file.name) == q || slug(p.spoken_name()) == q))
            .or_else(|| by(&|p| slug(&p.file.name).split('-').any(|w| w == q)))
            .ok_or_else(|| {
                format!(
                    "there is no persona {query:?}; there are: {}",
                    all.iter()
                        .map(|p| format!("{} ({})", p.file.name, p.id))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
    }

    /// Id written in `persona.toml` (default `archy`).
    pub fn active_id(&self) -> String {
        read_or_empty(&self.active_path())
            .ok()
            .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
            .and_then(|t| t.get("active").and_then(|v| v.as_str()).map(String::from))
            .filter(|id| valid_id(id))
            .unwrap_or_else(|| DEFAULT_PERSONA.into())
    }

    /// The active persona (Agent Archy if the active one is gone or broken).
    pub fn active(&self) -> Persona {
        self.get(&self.active_id())
            .or_else(|| self.get(DEFAULT_PERSONA))
            .unwrap_or_else(fallback_archy)
    }

    /// The persona for the thinker and its revision (changes when `persona.toml` or the active
    /// persona's file changes).
    pub fn context(&self) -> (Option<PersonaInfo>, u64) {
        let active = self.active();
        let fp = Fingerprint::of([self.active_path(), self.path_of(&active.id)]);
        let (rev, _) = self.rev.observe(fp);
        (Some(active.info()), rev)
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `personas_list`.
    pub fn list_text(&self) -> String {
        let active = self.active().id;
        let (all, broken) = self.list();
        let mut out = String::new();
        for p in &all {
            let _ = writeln!(out, "{}", p.list_line(p.id == active));
        }
        for b in broken {
            let _ = writeln!(out, "(broken file skipped: {b})");
        }
        out.push_str(
            "Show them as a choice card (name, the sentence about the character); switch with \
             persona_switch.",
        );
        out
    }

    /// `persona_switch` (also `archyctl persona <name>`): make it the active one, set its voice
    /// and speed in `audio.toml`.
    pub fn switch(&self, query: &str) -> Result<Outcome, String> {
        let _g = self.guard();
        let p = self.find(query)?;
        let before = self.active_id();
        let text = read_or_empty(&self.active_path())?;
        let new = settings::set_top_level(&text, "active", &toml::Value::String(p.id.clone()))?;
        write_atomic(&self.active_path(), &new)?;
        let audio = self.apply_audio(&p)?;
        self.changed();
        Ok(Outcome {
            text: format!(
                "Now active: {} (id {}){}. {audio}\nAnnounce the switch now as the new persona, \
                 in one or two short sentences (e.g. „Hi, ich bin {}, heute arbeiten wir \
                 zusammen.“). From now on:\n{}",
                p.file.name,
                p.id,
                if before == p.id {
                    ", it already was"
                } else {
                    ""
                },
                p.file.name,
                p.prompt()
            ),
            active_changed: true,
        })
    }

    /// Voice and speed of the persona into `audio.toml` (only what differs).
    fn apply_audio(&self, p: &Persona) -> Result<String, String> {
        let path = self.audio_path();
        let now = settings::read(&path)?;
        let voice = p
            .file
            .voice
            .clone()
            .unwrap_or_else(|| settings::DEFAULT_VOICE.into());
        let speed = p.file.speed.unwrap_or(settings::DEFAULT_SPEED);
        let mut changed = Vec::new();
        if now.voice != voice {
            let v = settings::validate("voice", &serde_json::Value::String(voice.clone()))?;
            settings::write(&path, "voice", &v)?;
            changed.push(format!("voice {voice}"));
        }
        if (now.speed - speed).abs() > 0.001 {
            let v = settings::validate("speed", &serde_json::json!(speed))?;
            settings::write(&path, "speed", &v)?;
            changed.push(format!("speed {speed:.2}"));
        }
        Ok(if changed.is_empty() {
            "Voice and speed stay.".into()
        } else {
            format!(
                "Set in audio.toml: {} (the audio service picks it up within a second).",
                changed.join(", ")
            )
        })
    }

    /// `persona_create`: a new persona file (not switched to).
    pub fn create(&self, args: &CreateArgs) -> Result<Outcome, String> {
        let _g = self.guard();
        let name = clean_line(&args.name, 40, "name")?;
        let id = slug(&name);
        if !valid_id(&id) {
            return Err(format!("{name:?} gives no usable file name: use letters"));
        }
        let (all, _) = self.list();
        if let Some(p) = all.iter().find(|p| p.id == id || slug(&p.file.name) == id) {
            return Err(format!(
                "there already is {} (id {}): change it with persona_update",
                p.file.name, p.id
            ));
        }
        let voice = match args
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            Some(v) => check_voice(v)?,
            None => KNOWN_VOICES
                .iter()
                .find(|v| !all.iter().any(|p| p.file.voice.as_deref() == Some(**v)))
                .unwrap_or(&KNOWN_VOICES[0])
                .to_string(),
        };
        let color = match args
            .color
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            Some(c) => check_color(c)?,
            None => COLORS
                .iter()
                .find(|c| !all.iter().any(|p| p.file.color.as_deref() == Some(**c)))
                .unwrap_or(&COLORS[0])
                .to_string(),
        };
        let file = PersonaFile {
            spoken_name: opt_line(args.spoken_name.as_deref(), 60, "spoken_name")?
                .or_else(|| Some(name.clone())),
            description: opt_line(args.description.as_deref(), 200, "description")?,
            voice: Some(voice),
            speed: Some(check_speed(args.speed.unwrap_or(settings::DEFAULT_SPEED))?),
            address: Some(check_address(args.address.as_deref().unwrap_or("du"))?),
            person_name: opt_line(args.person_name.as_deref(), 40, "person_name")?,
            tone: Some(check_tone(&args.tone)?),
            verbosity: Some(check_verbosity(
                args.verbosity.as_deref().unwrap_or("short"),
            )?),
            figure: Some(String::new()),
            color: Some(color),
            kind: None,
            name,
        };
        // keep the shipped ones next to the first own one (otherwise they would disappear)
        self.materialize_shipped()?;
        let text = format!(
            "# {} — made by Agent Archy on request (step 7). Change freely.\n{}",
            file.name,
            toml::to_string(&file).map_err(|e| format!("cannot write the persona: {e}"))?
        );
        write_atomic(&self.path_of(&id), &text)?;
        self.changed();
        let p = Persona {
            id: id.clone(),
            file,
            builtin: false,
        };
        Ok(Outcome {
            text: format!(
                "Created {} (id {id}) in {}. Not active yet: switch with persona_switch.\n{}",
                p.file.name,
                self.path_of(&id).display(),
                p.list_line(false)
            ),
            active_changed: false,
        })
    }

    /// `persona_update`: change some fields of a persona (the active one by default). Comments in
    /// the file stay.
    pub fn update(&self, args: &UpdateArgs) -> Result<Outcome, String> {
        let _g = self.guard();
        let p = match args
            .persona
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(q) => self.find(q)?,
            None => self.active(),
        };
        let mut sets: Vec<(&str, toml::Value)> = Vec::new();
        let s = |v: String| toml::Value::String(v);
        if let Some(n) = opt_line(args.name.as_deref(), 40, "name")? {
            sets.push(("name", s(n)));
        }
        if let Some(n) = opt_line(args.spoken_name.as_deref(), 60, "spoken_name")? {
            sets.push(("spoken_name", s(n)));
        }
        if let Some(d) = opt_line(args.description.as_deref(), 200, "description")? {
            sets.push(("description", s(d)));
        }
        if let Some(t) = args.tone.as_deref() {
            sets.push(("tone", s(check_tone(t)?)));
        }
        if let Some(v) = args.voice.as_deref() {
            sets.push(("voice", s(check_voice(v)?)));
        }
        if let Some(sp) = args.speed {
            sets.push(("speed", toml::Value::Float(check_speed(sp)?)));
        }
        if let Some(a) = args.address.as_deref() {
            sets.push(("address", s(check_address(a)?)));
        }
        if let Some(n) = args.person_name.as_deref() {
            // empty: the persona no longer uses a name
            sets.push(("person_name", s(clean_opt(n, 40, "person_name")?)));
        }
        if let Some(v) = args.verbosity.as_deref() {
            sets.push(("verbosity", s(check_verbosity(v)?)));
        }
        if let Some(c) = args.color.as_deref() {
            sets.push(("color", s(check_color(c)?)));
        }
        if sets.is_empty() {
            return Err("nothing to change: give at least one field".into());
        }
        if p.builtin {
            self.materialize_shipped()?;
        }
        let path = self.path_of(&p.id);
        let mut text = match read_or_empty(&path)? {
            t if t.trim().is_empty() => shipped_text(&p.id).unwrap_or_default(),
            t => t,
        };
        for (key, value) in &sets {
            text = settings::set_top_level(&text, key, value)?;
        }
        parse_file(&text)?;
        write_atomic(&path, &text)?;
        self.changed();
        let updated = self
            .load_file(&p.id)
            .and_then(Result::ok)
            .ok_or("the changed file cannot be read back")?;
        let active = self.active_id() == p.id;
        let mut out = format!(
            "Changed {} (id {}): {}.",
            updated.file.name,
            p.id,
            sets.iter()
                .map(|(k, v)| format!("{k} = {v}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if active {
            let audio = self.apply_audio(&updated)?;
            let _ = write!(
                out,
                " {audio}\nActive now, from this answer on:\n{}",
                updated.prompt()
            );
        }
        Ok(Outcome {
            text: out,
            active_changed: active,
        })
    }

    /// Write the shipped personas that have no file yet into the folder (before the first own
    /// change, so they do not disappear from the list).
    fn materialize_shipped(&self) -> Result<(), String> {
        if !self.file_ids().is_empty() {
            return Ok(());
        }
        for f in SHIPPED.files() {
            let Some(name) = f.path().file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let target = self.dir().join(name);
            if name.ends_with(".toml") && !target.exists() {
                write_atomic(&target, f.contents_utf8().unwrap_or_default())?;
            }
        }
        Ok(())
    }
}

fn parse_file(text: &str) -> Result<PersonaFile, String> {
    let f: PersonaFile = toml::from_str(text).map_err(|e| format!("invalid persona: {e}"))?;
    if f.name.trim().is_empty() {
        return Err("a persona needs a name".into());
    }
    Ok(f)
}

fn shipped_text(id: &str) -> Option<String> {
    SHIPPED
        .get_file(format!("{id}.toml"))
        .and_then(|f| f.contents_utf8())
        .map(String::from)
}

fn shipped(id: &str) -> Option<Persona> {
    let file = parse_file(&shipped_text(id)?).ok()?;
    Some(Persona {
        id: id.to_string(),
        file,
        builtin: true,
    })
}

fn shipped_all() -> Vec<Persona> {
    SHIPPED
        .files()
        .filter_map(|f| {
            let id = f.path().file_name()?.to_str()?.strip_suffix(".toml")?;
            shipped(id)
        })
        .collect()
}

/// Only if even the built-in file were broken.
fn fallback_archy() -> Persona {
    Persona {
        id: DEFAULT_PERSONA.into(),
        file: PersonaFile {
            name: "Agent Archy".into(),
            spoken_name: Some("Eydschent Artschi".into()),
            ..Default::default()
        },
        builtin: true,
    }
}

/// A persona id is a file name: lower case letters, digits, `-`, `_`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !id.starts_with('-')
}

fn clean_opt(s: &str, max: usize, what: &str) -> Result<String, String> {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > max {
        return Err(format!("{what} is longer than {max} characters"));
    }
    Ok(s)
}

fn clean_line(s: &str, max: usize, what: &str) -> Result<String, String> {
    let s = clean_opt(s, max, what)?;
    if s.is_empty() {
        return Err(format!("{what} is empty"));
    }
    Ok(s)
}

fn opt_line(s: Option<&str>, max: usize, what: &str) -> Result<Option<String>, String> {
    match s {
        Some(s) if !s.trim().is_empty() => clean_line(s, max, what).map(Some),
        _ => Ok(None),
    }
}

fn check_tone(t: &str) -> Result<String, String> {
    clean_line(t, MAX_TONE_CHARS, "tone")
}

fn check_voice(v: &str) -> Result<String, String> {
    let v = v.trim().to_lowercase();
    if !KNOWN_VOICES.contains(&v.as_str()) {
        return Err(format!(
            "unknown voice {v:?}; voices: {}",
            KNOWN_VOICES.join(", ")
        ));
    }
    Ok(v)
}

fn check_speed(s: f64) -> Result<f64, String> {
    match settings::validate("speed", &serde_json::json!(s))? {
        toml::Value::Float(f) => Ok(f),
        _ => Err("speed must be a number".into()),
    }
}

fn check_address(a: &str) -> Result<String, String> {
    match a.trim().to_lowercase().as_str() {
        "du" => Ok("du".into()),
        "sie" => Ok("Sie".into()),
        other => Err(format!("address must be du or Sie, not {other:?}")),
    }
}

fn check_verbosity(v: &str) -> Result<String, String> {
    match v.trim().to_lowercase().as_str() {
        x @ ("short" | "normal" | "detailed") => Ok(x.to_string()),
        other => Err(format!(
            "verbosity must be short, normal or detailed, not {other:?}"
        )),
    }
}

fn check_color(c: &str) -> Result<String, String> {
    let c = c.trim().to_lowercase();
    let ok = c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit());
    if ok {
        Ok(c)
    } else {
        Err(format!("color must look like #3d85c6, not {c:?}"))
    }
}

/// Ids of the shipped personas.
pub fn shipped_ids() -> Vec<String> {
    let mut ids: Vec<String> = shipped_all().into_iter().map(|p| p.id).collect();
    ids.sort();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn personas() -> (tempfile::TempDir, Personas) {
        let dir = tempfile::tempdir().unwrap();
        let p = Personas::new(dir.path());
        (dir, p)
    }

    #[test]
    fn shipped_personas_are_complete_and_distinct() {
        let all = shipped_all();
        assert_eq!(
            shipped_ids(),
            vec!["archy", "bruno", "emma", "greta", "kalle", "mia"]
        );
        let mut voices: Vec<&str> = all.iter().filter_map(|p| p.file.voice.as_deref()).collect();
        voices.sort();
        voices.dedup();
        assert_eq!(voices.len(), all.len(), "every persona has its own voice");
        let mut colors: Vec<&str> = all.iter().filter_map(|p| p.file.color.as_deref()).collect();
        colors.sort();
        colors.dedup();
        assert_eq!(colors.len(), all.len());
        for p in &all {
            let f = &p.file;
            assert!(
                KNOWN_VOICES.contains(&f.voice.as_deref().unwrap()),
                "{}",
                p.id
            );
            check_color(f.color.as_deref().unwrap()).unwrap();
            check_address(f.address.as_deref().unwrap()).unwrap();
            check_verbosity(f.verbosity.as_deref().unwrap()).unwrap();
            check_speed(f.speed.unwrap()).unwrap();
            assert!(f.tone.as_deref().is_some_and(|t| t.len() > 20), "{}", p.id);
            assert!(f.description.is_some(), "{}", p.id);
        }
        let emma = shipped("emma").unwrap();
        assert_eq!(emma.file.speed, Some(0.9));
        let archy = shipped("archy").unwrap();
        assert_eq!(archy.file.name, "Agent Archy");
        assert_eq!(archy.spoken_name(), "Eydschent Artschi");
        assert_eq!(archy.file.voice.as_deref(), Some("serena"));
    }

    #[test]
    fn without_files_the_shipped_ones_and_archy_are_active() {
        let (_dir, p) = personas();
        assert_eq!(p.active().id, "archy");
        assert_eq!(p.list().0.len(), 6);
        assert_eq!(p.list().0[0].id, "archy");
        let (info, rev) = p.context();
        let info = info.unwrap();
        assert_eq!(info.name, "Agent Archy");
        assert_eq!(info.spoken_name, "Eydschent Artschi");
        assert!(
            info.prompt
                .starts_with("Persona: Du bist Agent Archy (gesprochen „Eydschent Artschi“)."),
            "{}",
            info.prompt
        );
        assert!(info.prompt.contains("Du duzt deinen Menschen."));
        assert!(info.prompt.contains("feste"));
        assert!(rev >= 1);
        assert_eq!(p.context().1, rev);
    }

    #[test]
    fn find_by_id_name_or_word() {
        let (_dir, p) = personas();
        assert_eq!(p.find("greta").unwrap().id, "greta");
        assert_eq!(p.find("Agent Archy").unwrap().id, "archy");
        assert_eq!(p.find("Archy").unwrap().id, "archy");
        assert_eq!(p.find("ANNA").unwrap().id, "emma");
        assert_eq!(p.find("emma").unwrap().id, "emma");
        let e = p.find("Zorro").unwrap_err();
        assert!(e.contains("Greta (greta)"), "{e}");
    }

    #[test]
    fn switch_sets_voice_speed_and_rev() {
        let (dir, p) = personas();
        std::fs::write(
            dir.path().join("audio.toml"),
            "# mine\nvoice = \"vivian\"\n\n[pronounce]\nArchy = \"Artschi\"\n",
        )
        .unwrap();
        let (_, rev0) = p.context();
        let out = p.switch("Greta").unwrap();
        assert!(out.active_changed);
        assert!(
            out.text.contains("Now active: Greta (id greta)"),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("Du siezt deinen Menschen"),
            "{}",
            out.text
        );
        assert_eq!(p.active().id, "greta");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("persona.toml")).unwrap(),
            "active = \"greta\"\n"
        );
        let audio = settings::read(&dir.path().join("audio.toml")).unwrap();
        assert_eq!((audio.voice.as_str(), audio.speed), ("sohee", 1.0));
        let (info, rev1) = p.context();
        assert_eq!(info.unwrap().id, "greta");
        assert!(rev1 > rev0);
        p.switch("emma").unwrap();
        let audio = settings::read(&dir.path().join("audio.toml")).unwrap();
        assert_eq!((audio.voice.as_str(), audio.speed), ("vivian", 0.9));
        let text = std::fs::read_to_string(dir.path().join("audio.toml")).unwrap();
        assert!(text.contains("# mine") && text.contains("[pronounce]"));
        p.switch("archy").unwrap();
        assert_eq!(p.active().badge().id, "archy");
        assert_eq!(p.active().badge().figure, None);
        assert_eq!(p.active().badge().color.as_deref(), Some("#7c5cff"));
        // a vanished persona falls back to Archy
        std::fs::write(dir.path().join("persona.toml"), "active = \"gone\"\n").unwrap();
        assert_eq!(p.active().id, "archy");
    }

    #[test]
    fn create_and_update() {
        let (dir, p) = personas();
        let out = p
            .create(&CreateArgs {
                name: "Ada".into(),
                tone: "Du bist trocken-humorvoll und kommst schnell auf den Punkt.".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(!out.active_changed);
        assert!(out.text.contains("Created Ada (id ada)"), "{}", out.text);
        // the shipped ones are written next to it, so they stay in the list
        assert!(dir.path().join("personas/archy.toml").exists());
        assert!(dir.path().join("personas/greta.toml").exists());
        let (all, broken) = p.list();
        assert!(broken.is_empty());
        assert_eq!(all.len(), 7);
        let ada = p.get("ada").unwrap();
        // a voice and a colour nobody else has
        assert_eq!(ada.file.voice.as_deref(), Some("aiden"));
        assert!(
            !all.iter()
                .any(|q| q.id != "ada" && q.file.color == ada.file.color)
        );
        assert!(
            p.create(&CreateArgs {
                name: "ada".into(),
                tone: "x".into(),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            p.create(&CreateArgs {
                name: "Bob".into(),
                tone: "Du bist nett.".into(),
                voice: Some("darth".into()),
                ..Default::default()
            })
            .is_err()
        );

        // update the active one: Archy, more formal and with a new name
        let (_, rev0) = p.context();
        let out = p
            .update(&UpdateArgs {
                address: Some("sie".into()),
                speed: Some(1.2),
                ..Default::default()
            })
            .unwrap();
        assert!(out.active_changed);
        assert!(out.text.contains("Du siezt"), "{}", out.text);
        let text = std::fs::read_to_string(dir.path().join("personas/archy.toml")).unwrap();
        assert!(text.contains("address = \"Sie\""));
        assert!(
            text.contains("# How the persona calls the person"),
            "comments stay"
        );
        assert_eq!(
            settings::read(&dir.path().join("audio.toml"))
                .unwrap()
                .speed,
            1.2
        );
        let (_, rev1) = p.context();
        assert!(rev1 > rev0);
        // another one: not active
        let out = p
            .update(&UpdateArgs {
                persona: Some("Kalle".into()),
                person_name: Some("Chef".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(!out.active_changed);
        assert!(p.get("kalle").unwrap().prompt().contains("„Chef“"));
        assert!(p.update(&UpdateArgs::default()).is_err());
        assert!(
            p.update(&UpdateArgs {
                verbosity: Some("endless".into()),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn update_of_a_shipped_persona_without_files() {
        let (dir, p) = personas();
        p.update(&UpdateArgs {
            persona: Some("bruno".into()),
            name: Some("Bruno Ruhig".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(p.list().0.len(), 6);
        assert_eq!(p.get("bruno").unwrap().file.name, "Bruno Ruhig");
        assert!(dir.path().join("personas/mia.toml").exists());
    }

    #[test]
    fn prompt_words() {
        let mut p = shipped("greta").unwrap();
        assert!(p.prompt().contains("zwei bis vier Sätze"));
        p.file.verbosity = Some("detailed".into());
        p.file.person_name = Some("Herr Schinz".into());
        let t = p.prompt();
        assert!(t.contains("ausführlicher"));
        assert!(t.contains("Du nennst ihn oder sie „Herr Schinz“."));
        assert!(!t.contains("(gesprochen"), "same spoken name: {t}");
    }
}
