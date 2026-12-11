//! Personas (step 7, `docs/project/contracts/step7-contract.md`, "Personas"): colleagues with their own name,
//! voice, tone and figure. Agent Archy is the first one and the default.
//!
//! Files in the config directory (`~/.config/archentic`, wishes of the person):
//! - `personas/<id>.toml`: `name`, `spoken_name`, `description`, `voice`, `speed`, `address`
//!   (`du`/`Sie`), `person_name?`, `tone`, `verbosity` (`short`/`normal`/`detailed`), `figure`,
//!   `color`. The shipped ones (`config/personas/`) are built in too: they are used while the
//!   folder holds no persona at all, and `archy` is always there.
//! - `persona.toml`: `active = "archy"`.
//!
//! Step 8 (`docs/project/contracts/step8-contract.md`): the personas live in the cockpit,
//! `<brain_dir>/personas/<id>.md`, for every agent: flat YAML frontmatter (`type: persona`,
//! `title` = the name, `data_class: internal`, `date`, `spoken_name`, `description`, `kind`,
//! `voice`, `speed`, `address`, `person_name`, `verbosity`, `figure`, `color`, `default`) and the
//! tone (the persona's part of the prompt) as the text below a `# <name>` heading. As soon as
//! that folder holds one persona, only those count; else the TOML files (or the shipped ones) as
//! before. `persona_create` and `persona_update` write Markdown into the cockpit whenever a
//! `brain_dir` is set (the first write copies the TOML personas over, [`Personas::migrate`]).
//! Without `persona.toml` the persona with `default: true` is the active one.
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
    /// The standard persona for every agent (step 8, `default: true` in the cockpit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<bool>,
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
    /// New name; set `spoken_name` too if it is said differently.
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
    /// `du` or `Sie`.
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
    /// The cockpit's persona folder (step 8, `<brain_dir>/personas`), Markdown files.
    cockpit: Option<PathBuf>,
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
            cockpit: None,
        }
    }

    /// The personas of a core with this brain: Markdown in `<brain_dir>/personas/` (step 8),
    /// TOML as fallback in `<brain_dir>/personas/` (step 7b) or `<config dir>/personas/`.
    pub fn of_brain(brain: &crate::brain::Brain) -> Self {
        // the cockpit (step 8, `cockpit_dir`), else a shared brain folder (`brain_dir`)
        let cockpit = brain
            .cockpit_dir()
            .or(brain.brain_dir())
            .map(|b| b.join(PERSONAS_DIR));
        let toml_dir = match &cockpit {
            Some(c) if !ids_in(c, "toml").is_empty() => c.clone(),
            Some(_) => brain.config_dir().join(PERSONAS_DIR),
            None => brain.personas_dir(),
        };
        Self::new(brain.config_dir())
            .with_dir(toml_dir)
            .with_cockpit(cockpit)
    }

    /// The cockpit's persona folder (Markdown, step 8); `None` = TOML only.
    pub fn with_cockpit(mut self, dir: Option<PathBuf>) -> Self {
        self.cockpit = dir;
        self
    }

    /// The cockpit folder, when it holds at least one persona (then only those count).
    fn md_dir(&self) -> Option<PathBuf> {
        self.cockpit
            .as_ref()
            .filter(|c| !ids_in(c, "md").is_empty())
            .cloned()
    }

    /// Do the personas come from the cockpit (Markdown)?
    pub fn in_cockpit(&self) -> bool {
        self.md_dir().is_some()
    }

    /// The file of a persona (Markdown in the cockpit or TOML).
    pub fn file_path(&self, id: &str) -> PathBuf {
        self.path_of(id)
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
        self.md_dir().unwrap_or_else(|| self.dir.clone())
    }

    pub fn active_path(&self) -> PathBuf {
        self.config_dir.join(ACTIVE_FILE)
    }

    fn audio_path(&self) -> PathBuf {
        settings::audio_path(&self.config_dir)
    }

    fn path_of(&self, id: &str) -> PathBuf {
        match self.md_dir() {
            Some(d) => d.join(format!("{id}.md")),
            None => self.dir.join(format!("{id}.toml")),
        }
    }

    /// Ids of the persona files in the folder.
    fn file_ids(&self) -> Vec<String> {
        match self.md_dir() {
            Some(d) => ids_in(&d, "md"),
            None => ids_in(&self.dir, "toml"),
        }
    }

    fn load_file(&self, id: &str) -> Option<Result<Persona, String>> {
        let path = self.path_of(id);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => return Some(Err(format!("cannot read {}: {e}", path.display()))),
        };
        let parsed = if path.extension().is_some_and(|e| e == "md") {
            parse_markdown(&text)
        } else {
            parse_file(&text)
        };
        Some(
            parsed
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

    /// Id written in `persona.toml`; without it the persona marked `default: true` (step 8),
    /// else `archy`.
    pub fn active_id(&self) -> String {
        read_or_empty(&self.active_path())
            .ok()
            .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
            .and_then(|t| t.get("active").and_then(|v| v.as_str()).map(String::from))
            .filter(|id| valid_id(id))
            .or_else(|| {
                self.list()
                    .0
                    .into_iter()
                    .find(|p| p.file.default == Some(true))
                    .map(|p| p.id)
            })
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
            default: None,
            name,
        };
        if self.cockpit.is_some() {
            // step 8: into the cockpit, with the others copied over first
            self.migrate_locked()?;
            let text = render_markdown(&file, &today());
            crate::cockpit::update_file(&self.path_of(&id), |current| match current {
                Some(_) => Err(format!("personas/{id}.md exists already")),
                None => Ok(text.clone()),
            })?;
        } else {
            // keep the shipped ones next to the first own one (otherwise they would disappear)
            self.materialize_shipped()?;
            let text = format!(
                "# {} — made by Agent Archy on request (step 7). Change freely.\n{}",
                file.name,
                toml::to_string(&file).map_err(|e| format!("cannot write the persona: {e}"))?
            );
            write_atomic(&self.path_of(&id), &text)?;
        }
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
        if self.cockpit.is_some() {
            // step 8: Markdown in the cockpit (the date of the file stays)
            // only the given fields change; other keys (of other agents, `tags`, a stricter
            // `data_class`) and the rest of the file stay; read again right before writing
            self.migrate_locked()?;
            let path = self.path_of(&p.id);
            let keys: Vec<&str> = sets.iter().map(|(k, _)| *k).collect();
            crate::cockpit::update_file(&path, |current| {
                let old = current.unwrap_or_default();
                let mut file = parse_markdown(old).unwrap_or_else(|_| p.file.clone());
                for (key, value) in &sets {
                    set_field(&mut file, key, value);
                }
                let date = frontmatter_value(old, "date").unwrap_or_else(today);
                Ok(merge_markdown(old, &file, &keys, &date))
            })?;
        } else {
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
        }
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

    /// Step 8: copy the personas into the cockpit as Markdown (`<brain_dir>/personas/<id>.md`):
    /// the TOML files, or the shipped ones while there are none. Only while the cockpit holds no
    /// persona yet and only ids without a file there; nothing is deleted. Returns the files
    /// written.
    pub fn migrate(&self) -> Result<Vec<PathBuf>, String> {
        let _g = self.guard();
        self.migrate_locked()
    }

    fn migrate_locked(&self) -> Result<Vec<PathBuf>, String> {
        let Some(cockpit) = self.cockpit.clone() else {
            return Err("no cockpit (brain_dir) is set: the personas stay TOML files".into());
        };
        if self.md_dir().is_some() {
            return Ok(Vec::new());
        }
        let (all, broken) = self.list();
        if !broken.is_empty() {
            return Err(format!(
                "these persona files are broken, fix them first: {}",
                broken.join("; ")
            ));
        }
        let date = today();
        let mut written = Vec::new();
        for p in all {
            let target = cockpit.join(format!("{}.md", p.id));
            if target.exists() {
                continue;
            }
            let mut file = p.file.clone();
            if p.id == DEFAULT_PERSONA && file.default.is_none() {
                file.default = Some(true);
            }
            write_atomic(&target, &render_markdown(&file, &date))?;
            written.push(target);
        }
        Ok(written)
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

/// Valid persona ids of the files `*.<ext>` in `dir` (conflict copies skipped), sorted.
fn ids_in(dir: &std::path::Path, ext: &str) -> Vec<String> {
    let suffix = format!(".{ext}");
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    if crate::brain::skip_conflict(&e.path()) {
                        return None;
                    }
                    let name = e.file_name().into_string().ok()?;
                    let id = name.strip_suffix(suffix.as_str())?;
                    (valid_id(id) && id != "readme").then(|| id.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// One field of a persona set from a tool argument (the keys of `persona_update`).
fn set_field(f: &mut PersonaFile, key: &str, value: &toml::Value) {
    let s = || value.as_str().map(String::from);
    match key {
        "name" => f.name = s().unwrap_or_default(),
        "spoken_name" => f.spoken_name = s(),
        "description" => f.description = s(),
        "tone" => f.tone = s(),
        "voice" => f.voice = s(),
        "speed" => f.speed = value.as_float(),
        "address" => f.address = s(),
        "person_name" => f.person_name = s(),
        "verbosity" => f.verbosity = s(),
        "color" => f.color = s(),
        _ => {}
    }
}

/// A frontmatter value in a YAML-quoted way the cockpit's parser reads back: plain for simple
/// words and numbers, else in double quotes (single ones if the text has double quotes).
fn yaml_value(v: &str) -> String {
    let v = v.split_whitespace().collect::<Vec<_>>().join(" ");
    let plain = !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if plain {
        v
    } else if !v.contains('"') {
        format!("\"{v}\"")
    } else if !v.contains('\'') {
        format!("'{v}'")
    } else {
        format!("\"{}\"", v.replace('"', "”"))
    }
}

/// `personas/<id>.md` of the cockpit (step 8).
pub fn render_markdown(f: &PersonaFile, date: &str) -> String {
    let mut out = String::from("---\ntype: persona\n");
    let mut kv = |k: &str, v: &str| {
        let _ = writeln!(out, "{k}: {}", yaml_value(v));
    };
    kv("title", &f.name);
    kv("date", date);
    kv("data_class", "internal");
    let opt = |o: &Option<String>| o.clone().unwrap_or_default();
    kv("spoken_name", &opt(&f.spoken_name));
    kv("description", &opt(&f.description));
    if let Some(k) = f.kind.as_deref().filter(|k| !k.is_empty()) {
        kv("kind", k);
    }
    kv(
        "voice",
        f.voice.as_deref().unwrap_or(settings::DEFAULT_VOICE),
    );
    kv(
        "speed",
        &format!("{:?}", f.speed.unwrap_or(settings::DEFAULT_SPEED)),
    );
    kv("address", f.address.as_deref().unwrap_or("du"));
    kv("person_name", &opt(&f.person_name));
    kv("verbosity", f.verbosity.as_deref().unwrap_or("short"));
    kv("figure", &opt(&f.figure));
    kv("color", &opt(&f.color));
    kv(
        "default",
        if f.default == Some(true) {
            "true"
        } else {
            "false"
        },
    );
    out.push_str("---\n\n");
    let _ = writeln!(out, "# {}\n", f.name);
    if let Some(t) = f.tone.as_deref().filter(|t| !t.trim().is_empty()) {
        out.push_str(t.trim());
        out.push('\n');
    }
    out
}

/// `personas/<id>.md` after `persona_update` changed `keys`: the old text with only those
/// front matter lines replaced (`name` is `title`) and, for `tone`, the text below the front
/// matter; everything else stays. Without front matter: the whole file anew.
fn merge_markdown(old: &str, f: &PersonaFile, keys: &[&str], date: &str) -> String {
    let fresh = render_markdown(f, date);
    if old
        .strip_prefix("---\n")
        .and_then(|r| r.find("\n---"))
        .is_none()
    {
        return fresh;
    }
    let fresh_head = fresh
        .strip_prefix("---\n")
        .and_then(|r| r.split("\n---").next())
        .unwrap_or("");
    let fresh_value = |k: &str| {
        fresh_head.lines().find_map(|l| {
            l.strip_prefix(&format!("{k}:"))
                .map(|v| v.trim().to_string())
        })
    };
    let mut text = old.to_string();
    for key in keys.iter().filter(|k| **k != "tone") {
        let fm = if *key == "name" { "title" } else { key };
        if let Some(v) = fresh_value(fm)
            && let Some(t) = crate::cockpit::set_meta(&text, fm, &v)
        {
            text = t;
        }
    }
    // the body starts after the line that closes the front matter
    let end = text[4..]
        .find("\n---")
        .map(|e| 4 + e + 4)
        .unwrap_or(text.len());
    let split = text[end..]
        .find('\n')
        .map(|i| end + i + 1)
        .unwrap_or(text.len());
    let (head, body) = text.split_at(split);
    let body = if keys.contains(&"tone") {
        let tone = f.tone.as_deref().unwrap_or("").trim();
        format!("\n# {}\n\n{tone}\n", f.name)
    } else if keys.contains(&"name") {
        let mut done = false;
        let mut b = body
            .lines()
            .map(|l| {
                if !done && l.starts_with("# ") {
                    done = true;
                    format!("# {}", f.name)
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        if body.ends_with('\n') {
            b.push('\n');
        }
        b
    } else {
        body.to_string()
    };
    format!("{head}{body}")
}

/// The frontmatter lines `key: value` of a cockpit file (flat, as `tools/mgmt` reads them).
fn frontmatter(text: &str) -> Option<(Vec<(String, String)>, &str)> {
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let end = rest.find("\n---")?;
    let head = &rest[..end];
    let body = rest[end + 4..].trim_start_matches(['-', '\r']);
    let mut out = Vec::new();
    for line in head.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        let v = if v.len() >= 2
            && ((v.starts_with('"') && v.ends_with('"'))
                || (v.starts_with('\'') && v.ends_with('\'')))
        {
            &v[1..v.len() - 1]
        } else {
            v
        };
        out.push((k.trim().to_string(), v.to_string()));
    }
    Some((out, body))
}

fn frontmatter_value(text: &str, key: &str) -> Option<String> {
    frontmatter(text)?
        .0
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
        .filter(|v| !v.is_empty())
}

/// Read `personas/<id>.md` of the cockpit: the frontmatter, and the text after the heading as
/// the tone.
pub fn parse_markdown(text: &str) -> Result<PersonaFile, String> {
    let (fields, body) = frontmatter(text).ok_or("no frontmatter (--- … ---) at the top")?;
    let get = |k: &str| {
        fields
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty())
    };
    if get("type").as_deref() != Some("persona") {
        return Err("type is not persona".into());
    }
    let name = get("title")
        .or_else(|| get("name"))
        .ok_or("title (the name) is missing")?;
    let speed = match get("speed") {
        Some(s) => Some(
            s.replace(',', ".")
                .parse::<f64>()
                .map_err(|_| format!("speed {s:?} is not a number"))?,
        ),
        None => None,
    };
    let default =
        get("default").map(|d| matches!(d.to_lowercase().as_str(), "true" | "yes" | "ja" | "1"));
    let mut lines: Vec<&str> = body.lines().collect();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    if lines.first().is_some_and(|l| l.starts_with("# ")) {
        lines.remove(0);
    }
    let tone = lines.join("\n").trim().to_string();
    Ok(PersonaFile {
        name,
        spoken_name: get("spoken_name"),
        description: get("description"),
        kind: get("kind"),
        voice: get("voice"),
        speed,
        address: get("address"),
        person_name: get("person_name"),
        tone: Some(tone).filter(|t| !t.is_empty()),
        verbosity: get("verbosity"),
        figure: Some(get("figure").unwrap_or_default()),
        color: get("color"),
        default,
    })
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

    /// Step 8: personas in the cockpit as Markdown, TOML as fallback.
    fn cockpit() -> (tempfile::TempDir, Personas) {
        let dir = tempfile::tempdir().unwrap();
        let brain = crate::brain::Brain::new(
            dir.path().join("data"),
            dir.path().join("config"),
            Some(dir.path().join("cockpit")),
        );
        std::fs::create_dir_all(dir.path().join("config/personas")).unwrap();
        std::fs::create_dir_all(dir.path().join("cockpit")).unwrap();
        (dir, Personas::of_brain(&brain))
    }

    #[test]
    fn markdown_roundtrip() {
        for p in shipped_all() {
            let mut f = p.file.clone();
            f.default = Some(p.id == "archy");
            let text = render_markdown(&f, "2026-12-05");
            let back = parse_markdown(&text).unwrap();
            assert_eq!(back, f, "{}:\n{text}", p.id);
            assert!(text.starts_with("---\ntype: persona\ntitle: "), "{text}");
            assert!(text.contains("\ndata_class: internal\n"));
        }
        let archy = render_markdown(&shipped("archy").unwrap().file, "2026-12-05");
        assert!(archy.contains("\ncolor: \"#7c5cff\"\n"), "{archy}");
        assert!(archy.contains("\nspeed: 1.0\n"), "{archy}");
        assert!(
            archy.contains("\n# Agent Archy\n\nIm Deutschen bist du weiblich"),
            "{archy}"
        );
        assert!(parse_markdown("---\ntype: note\ntitle: x\n---\n").is_err());
        assert!(parse_markdown("no frontmatter").is_err());
        assert_eq!(yaml_value("a \"b\" c"), "'a \"b\" c'");
        assert_eq!(yaml_value("serena"), "serena");
    }

    #[test]
    fn cockpit_personas_win_and_tools_write_markdown() {
        let (dir, p) = cockpit();
        // nothing in the cockpit yet: TOML in the config folder (here: an own Greta), shipped
        std::fs::write(
            dir.path().join("config/personas/greta.toml"),
            "name = \"Greta Eigen\"\nvoice = \"sohee\"\n",
        )
        .unwrap();
        assert!(!p.in_cockpit());
        assert_eq!(p.get("greta").unwrap().file.name, "Greta Eigen");
        // migrate: the TOML ones (and Archy) as Markdown, Archy the standard one
        let written = p.migrate().unwrap();
        assert_eq!(written.len(), 2, "{written:?}");
        assert!(p.in_cockpit());
        let text = std::fs::read_to_string(dir.path().join("cockpit/personas/archy.md")).unwrap();
        assert!(text.contains("\ndefault: true\n"), "{text}");
        assert_eq!(p.get("greta").unwrap().file.name, "Greta Eigen");
        assert!(p.migrate().unwrap().is_empty(), "only once");
        // without persona.toml the standard one is active
        assert_eq!(p.active_id(), "archy");
        // a hand-made persona in the cockpit counts at once
        std::fs::write(
            dir.path().join("cockpit/personas/lotte.md"),
            "---\ntype: persona\ntitle: Lotte\ndata_class: internal\nvoice: vivian\nspeed: 1.1\ndefault: false\n---\n\n# Lotte\n\nDu bist herzlich.\n",
        )
        .unwrap();
        assert_eq!(
            p.find("lotte").unwrap().file.tone.as_deref(),
            Some("Du bist herzlich.")
        );
        // create and update write Markdown into the cockpit
        p.create(&CreateArgs {
            name: "Ada".into(),
            tone: "Du bist trocken.".into(),
            ..Default::default()
        })
        .unwrap();
        let ada = std::fs::read_to_string(dir.path().join("cockpit/personas/ada.md")).unwrap();
        assert!(
            ada.contains("type: persona") && ada.contains("Du bist trocken."),
            "{ada}"
        );
        assert!(!dir.path().join("config/personas/ada.toml").exists());
        p.update(&UpdateArgs {
            persona: Some("lotte".into()),
            tone: Some("Du bist sehr herzlich.".into()),
            ..Default::default()
        })
        .unwrap();
        let lotte = std::fs::read_to_string(dir.path().join("cockpit/personas/lotte.md")).unwrap();
        assert!(
            lotte.contains("Du bist sehr herzlich.") && lotte.contains("speed: 1.1"),
            "{lotte}"
        );
        // only the given field changes: keys of others and a stricter class stay
        std::fs::write(
            dir.path().join("cockpit/personas/lotte.md"),
            lotte
                .replace("data_class: internal", "data_class: confidential")
                .replace("default: false", "default: false\ntags: [verein]"),
        )
        .unwrap();
        p.update(&UpdateArgs {
            persona: Some("lotte".into()),
            speed: Some(1.2),
            ..Default::default()
        })
        .unwrap();
        let lotte = std::fs::read_to_string(dir.path().join("cockpit/personas/lotte.md")).unwrap();
        assert!(lotte.contains("\nspeed: 1.2\n"), "{lotte}");
        assert!(lotte.contains("\ndata_class: confidential\n"), "{lotte}");
        assert!(lotte.contains("\ntags: [verein]\n"), "{lotte}");
        assert!(
            lotte.contains("\n# Lotte\n\nDu bist sehr herzlich.\n"),
            "{lotte}"
        );
        p.update(&UpdateArgs {
            persona: Some("lotte".into()),
            name: Some("Lotta".into()),
            ..Default::default()
        })
        .unwrap();
        let lotte = std::fs::read_to_string(dir.path().join("cockpit/personas/lotte.md")).unwrap();
        assert!(lotte.contains("\ntitle: Lotta\n"), "{lotte}");
        assert!(
            lotte.contains("\n# Lotta\n\nDu bist sehr herzlich.\n"),
            "{lotte}"
        );
        assert!(lotte.contains("\ntags: [verein]\n"), "{lotte}");
        // switching uses the cockpit file's voice
        p.switch("lotte").unwrap();
        let audio = settings::read(&dir.path().join("config/audio.toml")).unwrap();
        assert_eq!((audio.voice.as_str(), audio.speed), ("vivian", 1.2));
        assert_eq!(p.list().0.len(), 4);
        assert!(p.file_path("ada").ends_with("cockpit/personas/ada.md"));
    }

    #[test]
    fn prompt_words() {
        let mut p = shipped("greta").unwrap();
        assert!(p.prompt().contains("zwei bis vier Sätze"));
        p.file.verbosity = Some("detailed".into());
        p.file.person_name = Some("Herr Beispiel".into());
        let t = p.prompt();
        assert!(t.contains("ausführlicher"));
        assert!(t.contains("Du nennst ihn oder sie „Herr Beispiel“."));
        assert!(!t.contains("(gesprochen"), "same spoken name: {t}");
    }
}
