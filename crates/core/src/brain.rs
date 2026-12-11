//! Shared brain, stage 1 (step 7b, `docs/project/contracts/step7b-contract.md`, section 5): where Agent
//! Archy's readable files live.
//!
//! `brain_dir` in `core.toml` (empty or missing = as before step 7b):
//!
//! | what | `brain_dir` empty | `brain_dir` set |
//! |---|---|---|
//! | `memory/`, `lessons.md`, `requests/`, `dreams/`, `handover/` | data directory | `brain_dir` |
//! | `personas/` | config directory | `brain_dir/personas/` if it exists, else config directory |
//! | `archentic-export/` (Markdown for other agents) | data directory | `brain_dir` |
//!
//! Everything else stays on the machine, in the data directory, and is never synchronised
//! ([`MACHINE_LOCAL`]). A change of `brain_dir` takes effect when the core starts again; the core
//! moves nothing by itself (`archyctl brain move <target>` copies, without deleting).
//!
//! Step 8 (`docs/project/contracts/step8-contract.md`): `cockpit_dir` in `core.toml` names the person's
//! cockpit. `brain_dir` keeps its meaning above; with a cockpit some of Archy's files move into
//! it, following the cockpit's conventions:
//!
//! | what | without `cockpit_dir` | with `cockpit_dir` |
//! |---|---|---|
//! | memory (`<topic>.md`) | `<root>/memory/` | `<cockpit>/memory/archy/` (with YAML front matter) |
//! | dream reports | `<root>/dreams/` | `<cockpit>/memory/archy/dreaming/` |
//! | handover of a fresh session | `<root>/handover/<date>-<time>.md` | a journal entry `## HH:MM — … (Archy)` in `<cockpit>/journal/YYYY/YYYY-MM-DD.md` |
//! | requests, lessons, export | `<root>` | `<root>` (unchanged) |
//!
//! `<root>` is `brain_dir`, else the data directory. Personas are the persona part's business.
//!
//! Many writers (the core, `archyctl`, other agents, Syncthing between machines): every brain
//! file is written through a temp file and `rename` ([`write_atomic`]), and readers skip
//! Syncthing's conflict copies (`<name>.sync-conflict-<date>-<time>-<device>.<ext>`) with a
//! warning in the journal and the limit `brain_conflict` ([`skip_conflict`],
//! [`set_conflict_hook`]).

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use tracing::warn;

/// Memory files (`memory/<topic>.md`).
pub const MEMORY_DIR: &str = "memory";
/// Confirmed lessons.
pub const LESSONS_FILE: &str = "lessons.md";
/// Request files (`requests/<id>.md`).
pub const REQUESTS_DIR: &str = "requests";
/// Reports of the nightly dream (`dreams/<date>.md`).
pub const DREAMS_DIR: &str = "dreams";
/// Handover notes of a fresh main session (`handover/<date>-<time>.md`).
pub const HANDOVER_DIR: &str = "handover";
/// Persona files (`personas/<id>.toml`).
pub const PERSONAS_DIR: &str = "personas";
/// The Markdown export for other agents.
pub const EXPORT_DIR: &str = "archentic-export";
/// Archy's memory inside the cockpit (step 8).
pub const COCKPIT_MEMORY_DIR: &str = "memory/archy";
/// The dream reports inside the cockpit (step 8).
pub const COCKPIT_DREAMING_DIR: &str = "memory/archy/dreaming";
/// Archy's free working notes inside the cockpit (`brain_note`, step 8).
pub const COCKPIT_NOTES_DIR: &str = "memory/archy/notes";
/// Name of the limit recorded when a conflict copy is found.
pub const CONFLICT_LIMIT: &str = "brain_conflict";
/// Part of the file name of a Syncthing conflict copy.
pub const CONFLICT_MARK: &str = ".sync-conflict-";

/// Files and folders of the data directory that stay on this machine whatever `brain_dir` says.
pub const MACHINE_LOCAL: [&str; 11] = [
    "conversation.jsonl",
    "action-log.jsonl",
    "notices.jsonl",
    "limits.jsonl",
    "state.json",
    "thinker-sessions.json",
    "dream-state.json",
    "background-spent.json",
    "timings.jsonl",
    "checks.jsonl",
    "brain-export.json",
];

/// One place in [`Brain::locations`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// `memory/`, `lessons.md`, …
    pub name: &'static str,
    pub path: PathBuf,
    /// Lies in the brain (may be shared); `false` = stays on this machine.
    pub shared: bool,
}

/// Where the brain files are. Cheap to clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brain {
    data_dir: PathBuf,
    config_dir: PathBuf,
    brain_dir: Option<PathBuf>,
    /// The person's cockpit (step 8), `None` = none.
    cockpit_dir: Option<PathBuf>,
}

impl Brain {
    /// `brain_dir` `None` or empty = the places of step 7 (data and config directory).
    pub fn new(
        data_dir: impl Into<PathBuf>,
        config_dir: impl Into<PathBuf>,
        brain_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            config_dir: config_dir.into(),
            brain_dir: brain_dir.filter(|d| !d.as_os_str().is_empty()),
            cockpit_dir: None,
        }
    }

    /// The same brain with the person's cockpit (step 8); `None` or empty = none.
    pub fn with_cockpit(mut self, cockpit_dir: Option<PathBuf>) -> Self {
        self.cockpit_dir = cockpit_dir.filter(|d| !d.as_os_str().is_empty());
        self
    }

    /// The brain of a core with these settings.
    pub fn of(config: &crate::Config) -> Self {
        Self::new(
            &config.data_dir,
            &config.config_dir,
            config.brain_dir.clone(),
        )
        .with_cockpit(config.cockpit_dir.clone())
    }

    /// The `brain_dir` setting, `None` when it is empty.
    pub fn brain_dir(&self) -> Option<&Path> {
        self.brain_dir.as_deref()
    }

    /// The `cockpit_dir` setting (step 8), `None` when it is empty.
    pub fn cockpit_dir(&self) -> Option<&Path> {
        self.cockpit_dir.as_deref()
    }

    /// Machine-local files (conversation, logs, state).
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Settings of the person (`audio.toml`, `persona.toml`, `lanes.toml`, `core.toml`).
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// The folder that holds `memory/`, `lessons.md`, `requests/`, `dreams/` and `handover/`:
    /// `brain_dir`, else the data directory.
    pub fn root(&self) -> &Path {
        self.brain_dir.as_deref().unwrap_or(&self.data_dir)
    }

    /// `<cockpit>/memory/archy/` with a cockpit, else `<root>/memory/`.
    pub fn memory_dir(&self) -> PathBuf {
        match &self.cockpit_dir {
            Some(c) => c.join(COCKPIT_MEMORY_DIR),
            None => self.root().join(MEMORY_DIR),
        }
    }

    pub fn lessons_path(&self) -> PathBuf {
        self.root().join(LESSONS_FILE)
    }

    pub fn requests_dir(&self) -> PathBuf {
        self.root().join(REQUESTS_DIR)
    }

    /// `<cockpit>/memory/archy/dreaming/` with a cockpit, else `<root>/dreams/`.
    pub fn dreams_dir(&self) -> PathBuf {
        match &self.cockpit_dir {
            Some(c) => c.join(COCKPIT_DREAMING_DIR),
            None => self.root().join(DREAMS_DIR),
        }
    }

    /// Where the handover notes of a fresh main session go (step 7b, section 4). With a cockpit
    /// the handover is a journal entry instead (`<cockpit>/journal/`, see [`crate::cockpit`]);
    /// this folder is then only read for notes written before.
    pub fn handover_dir(&self) -> PathBuf {
        self.root().join(HANDOVER_DIR)
    }

    /// The persona files: `brain_dir/personas/` if `brain_dir` is set and that folder exists,
    /// else `<config dir>/personas/`. The active persona (`persona.toml`) and `audio.toml` stay
    /// in the config directory (they are settings of this machine).
    pub fn personas_dir(&self) -> PathBuf {
        if let Some(b) = &self.brain_dir {
            let p = b.join(PERSONAS_DIR);
            if p.is_dir() {
                return p;
            }
        }
        self.config_dir.join(PERSONAS_DIR)
    }

    /// `<brain_dir or data dir>/archentic-export/`.
    pub fn export_dir(&self) -> PathBuf {
        self.root().join(EXPORT_DIR)
    }

    /// Every place, for `archyctl brain`: the brain files, then what stays on the machine.
    pub fn locations(&self) -> Vec<Location> {
        let shared = self.brain_dir.is_some();
        let in_cockpit = self.cockpit_dir.is_some();
        let mut out = Vec::new();
        if let Some(c) = &self.cockpit_dir {
            out.push(Location {
                name: "cockpit/",
                path: c.clone(),
                shared: true,
            });
            out.push(Location {
                name: "journal/",
                path: c.join("journal"),
                shared: true,
            });
        }
        out.extend([
            Location {
                name: "memory/",
                path: self.memory_dir(),
                shared: shared || in_cockpit,
            },
            Location {
                name: "lessons.md",
                path: self.lessons_path(),
                shared,
            },
            Location {
                name: "requests/",
                path: self.requests_dir(),
                shared,
            },
            Location {
                name: "dreams/",
                path: self.dreams_dir(),
                shared: shared || in_cockpit,
            },
            Location {
                name: "handover/",
                path: self.handover_dir(),
                shared,
            },
            Location {
                name: "personas/",
                path: self.personas_dir(),
                shared: self
                    .brain_dir
                    .as_ref()
                    .is_some_and(|b| self.personas_dir().starts_with(b)),
            },
            Location {
                name: "archentic-export/",
                path: self.export_dir(),
                shared,
            },
        ]);
        out.extend(MACHINE_LOCAL.iter().map(|name| Location {
            name,
            path: self.data_dir.join(name),
            shared: false,
        }));
        out
    }

    /// What `archyctl brain move <target>` copies: (source, relative name) of the brain files
    /// that exist now. Personas come from wherever they are read today.
    pub fn movable(&self) -> Vec<(PathBuf, &'static str)> {
        [
            (self.memory_dir(), "memory"),
            (self.lessons_path(), "lessons.md"),
            (self.requests_dir(), "requests"),
            (self.dreams_dir(), "dreams"),
            (self.handover_dir(), "handover"),
            (self.personas_dir(), "personas"),
        ]
        .into_iter()
        .filter(|(p, _)| p.exists())
        .collect()
    }
}

/// Write a brain file atomically (temp file in the same folder, then `rename`).
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    crate::ownfiles::write_atomic(path, text)
}

/// Is this file name a Syncthing conflict copy (`notes.sync-conflict-20261203-101500-ABCDEF7.md`)?
pub fn is_conflict_name(name: &str) -> bool {
    name.contains(CONFLICT_MARK)
}

type ConflictHook = Box<dyn Fn(&Path) + Send + Sync>;

static HOOK: OnceLock<ConflictHook> = OnceLock::new();
static REPORTED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

/// Called once per conflict copy and process (the limits builder records `brain_conflict`
/// here). Only the first call wins.
pub fn set_conflict_hook(hook: impl Fn(&Path) + Send + Sync + 'static) {
    let _ = HOOK.set(Box::new(hook));
}

/// `true` if `path` is a conflict copy and must not be read as an entry. The first time a copy is
/// seen it is reported: a WARN in the journal and the conflict hook (limit `brain_conflict`).
pub fn skip_conflict(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    if !is_conflict_name(&name) {
        return false;
    }
    let first = REPORTED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf());
    if first {
        warn!(
            path = %path.display(),
            limit = CONFLICT_LIMIT,
            "Syncthing conflict copy in the brain, not read; merge it by hand and delete it"
        );
        if let Some(hook) = HOOK.get() {
            hook(path);
        }
    }
    true
}

/// Copy the brain files into `target` without deleting or overwriting anything (`archyctl brain
/// move`). Returns (copied files, skipped because they already exist there).
pub fn copy_into(brain: &Brain, target: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let mut copied = Vec::new();
    let mut skipped = Vec::new();
    for (src, name) in brain.movable() {
        let dst = target.join(name);
        if src == dst {
            continue;
        }
        copy_tree(&src, &dst, &mut copied, &mut skipped)?;
    }
    Ok((copied, skipped))
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    copied: &mut Vec<PathBuf>,
    skipped: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if meta.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(src)
            .map_err(|e| format!("{}: {e}", src.display()))?
            .flatten()
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name();
            let n = name.to_string_lossy();
            if n.ends_with(".archentic-tmp") || n.ends_with(".tmp") {
                continue;
            }
            copy_tree(&e.path(), &dst.join(&name), copied, skipped)?;
        }
        return Ok(());
    }
    if !meta.is_file() {
        return Ok(());
    }
    if dst.exists() {
        skipped.push(dst.to_path_buf());
        return Ok(());
    }
    let text = std::fs::read(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // temp file + rename, like every brain write
    let tmp = dst.with_file_name(format!(
        ".{}.{}.archentic-tmp",
        dst.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    copied.push(dst.to_path_buf());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_brain_dir_everything_stays_where_it_was() {
        let b = Brain::new("/d", "/c", None);
        assert_eq!(b.root(), Path::new("/d"));
        assert_eq!(b.memory_dir(), PathBuf::from("/d/memory"));
        assert_eq!(b.lessons_path(), PathBuf::from("/d/lessons.md"));
        assert_eq!(b.requests_dir(), PathBuf::from("/d/requests"));
        assert_eq!(b.dreams_dir(), PathBuf::from("/d/dreams"));
        assert_eq!(b.handover_dir(), PathBuf::from("/d/handover"));
        assert_eq!(b.personas_dir(), PathBuf::from("/c/personas"));
        assert_eq!(b.export_dir(), PathBuf::from("/d/archentic-export"));
        // empty = not set
        assert_eq!(Brain::new("/d", "/c", Some(PathBuf::new())), b);
        assert!(b.locations().iter().all(|l| !l.shared));
    }

    #[test]
    fn with_brain_dir() {
        let dir = tempfile::tempdir().unwrap();
        let brain = dir.path().join("brain");
        let b = Brain::new("/d", "/c", Some(brain.clone()));
        assert_eq!(b.root(), brain);
        assert_eq!(b.memory_dir(), brain.join("memory"));
        assert_eq!(b.lessons_path(), brain.join("lessons.md"));
        assert_eq!(b.requests_dir(), brain.join("requests"));
        assert_eq!(b.dreams_dir(), brain.join("dreams"));
        assert_eq!(b.handover_dir(), brain.join("handover"));
        assert_eq!(b.export_dir(), brain.join("archentic-export"));
        // personas: the brain only once it has the folder
        assert_eq!(b.personas_dir(), PathBuf::from("/c/personas"));
        std::fs::create_dir_all(brain.join("personas")).unwrap();
        assert_eq!(b.personas_dir(), brain.join("personas"));
        let locs = b.locations();
        let conv = locs
            .iter()
            .find(|l| l.name == "conversation.jsonl")
            .unwrap();
        assert_eq!(conv.path, PathBuf::from("/d/conversation.jsonl"));
        assert!(!conv.shared);
        assert!(locs.iter().find(|l| l.name == "personas/").unwrap().shared);
        assert!(locs.iter().find(|l| l.name == "memory/").unwrap().shared);
    }

    #[test]
    fn with_cockpit() {
        let b = Brain::new("/d", "/c", None).with_cockpit(Some(PathBuf::from("/k")));
        assert_eq!(b.cockpit_dir(), Some(Path::new("/k")));
        assert_eq!(b.memory_dir(), PathBuf::from("/k/memory/archy"));
        assert_eq!(b.dreams_dir(), PathBuf::from("/k/memory/archy/dreaming"));
        // requests, lessons and the export stay at the root
        assert_eq!(b.requests_dir(), PathBuf::from("/d/requests"));
        assert_eq!(b.lessons_path(), PathBuf::from("/d/lessons.md"));
        assert_eq!(b.export_dir(), PathBuf::from("/d/archentic-export"));
        let locs = b.locations();
        assert_eq!(locs[0].name, "cockpit/");
        assert!(locs.iter().find(|l| l.name == "memory/").unwrap().shared);
        assert!(!locs.iter().find(|l| l.name == "requests/").unwrap().shared);
        // empty = none
        assert_eq!(
            Brain::new("/d", "/c", None).with_cockpit(Some(PathBuf::new())),
            Brain::new("/d", "/c", None)
        );
        // brain_dir and cockpit together: the root is brain_dir
        let b = Brain::new("/d", "/c", Some("/b".into())).with_cockpit(Some("/k".into()));
        assert_eq!(b.requests_dir(), PathBuf::from("/b/requests"));
        assert_eq!(b.memory_dir(), PathBuf::from("/k/memory/archy"));
    }

    #[test]
    fn conflict_copies_are_recognised() {
        assert!(is_conflict_name(
            "preferences.sync-conflict-20261203-101500-ABCDEF7.md"
        ));
        assert!(!is_conflict_name("preferences.md"));
        let p = Path::new("/x/memory/places.sync-conflict-20261203-101500-ABCDEF7.md");
        assert!(skip_conflict(p));
        assert!(skip_conflict(p)); // reported once, skipped always
        assert!(!skip_conflict(Path::new("/x/memory/places.md")));
    }

    #[test]
    fn move_copies_without_deleting_or_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let config = dir.path().join("config");
        std::fs::create_dir_all(data.join("memory")).unwrap();
        std::fs::write(data.join("memory/person.md"), "- a\n").unwrap();
        std::fs::write(data.join("lessons.md"), "- l\n").unwrap();
        std::fs::write(data.join("conversation.jsonl"), "{}\n").unwrap();
        std::fs::create_dir_all(config.join("personas")).unwrap();
        std::fs::write(config.join("personas/archy.toml"), "name = \"A\"\n").unwrap();
        let target = dir.path().join("brain");
        std::fs::create_dir_all(target.join("memory")).unwrap();
        std::fs::write(target.join("memory/person.md"), "- other\n").unwrap();
        let b = Brain::new(&data, &config, None);
        let (copied, skipped) = copy_into(&b, &target).unwrap();
        assert_eq!(copied.len(), 2, "{copied:?}");
        assert_eq!(skipped, vec![target.join("memory/person.md")]);
        assert_eq!(
            std::fs::read_to_string(target.join("memory/person.md")).unwrap(),
            "- other\n"
        );
        assert!(target.join("personas/archy.toml").exists());
        assert!(!target.join("conversation.jsonl").exists());
        // the sources are still there
        assert!(data.join("memory/person.md").exists());
        assert!(config.join("personas/archy.toml").exists());
    }
}
