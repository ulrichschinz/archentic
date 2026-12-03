//! Helpers for Agent Archy's own readable files (step 7: memory, personas): atomic writes and a
//! revision number that changes whenever the files change, also when someone edits them by hand.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::UNIX_EPOCH,
};

/// Size and modification time of a set of files (missing files count too, as missing).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fingerprint {
    files: Vec<(PathBuf, Option<(u64, u128)>)>,
}

impl Fingerprint {
    /// Look at these paths (files or folders) now.
    pub fn of(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut files: Vec<(PathBuf, Option<(u64, u128)>)> = paths
            .into_iter()
            .map(|p| {
                let meta = std::fs::metadata(&p).ok().map(|m| {
                    let mtime = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    (m.len(), mtime)
                });
                (p, meta)
            })
            .collect();
        files.sort();
        Self { files }
    }

    /// The newest modification time in ms (0 if nothing exists).
    pub fn newest_ms(&self) -> u64 {
        self.files
            .iter()
            .filter_map(|(_, m)| m.map(|(_, t)| (t / 1_000_000) as u64))
            .max()
            .unwrap_or(0)
    }
}

/// A revision number: changes whenever the fingerprint changes. Starts at the newest modification
/// time in ms, so it is very likely different after a restart only if the files changed (the
/// thinker resends the text whenever the number differs from the last one it saw).
#[derive(Debug, Default)]
pub struct Revision {
    state: Mutex<Option<(Fingerprint, u64)>>,
}

impl Revision {
    /// The revision for the files as they are now (`fp`). `changed` is true when it moved.
    pub fn observe(&self, fp: Fingerprint) -> (u64, bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match state.as_ref() {
            Some((old, rev)) if *old == fp => (*rev, false),
            _ => {
                let last = state.as_ref().map(|(_, r)| *r).unwrap_or(0);
                let rev = (last + 1).max(fp.newest_ms());
                *state = Some((fp, rev));
                (rev, true)
            }
        }
    }
}

/// Write a file atomically (temp file in the same folder, then rename); creates the folder.
///
/// The temp file is hidden and unique per process and call (`.<name>.<pid>-<n>.archentic-tmp`),
/// so two writers (the core and `archyctl`, or two machines through Syncthing) never share one
/// and readers that look for `*.md` or `*.toml` never see a half written file.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(
        ".{name}.{}-{}.archentic-tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot write {}: {e}", tmp.display()));
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", path.display())
    })
}

/// Read a file; a missing file is empty.
pub fn read_or_empty(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Lower case ASCII form of a name for comparing and for file names: umlauts spelled out
/// (ä → ae, ß → ss), everything else that is not a letter or digit becomes `-`.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.trim().chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            'á' | 'à' | 'â' => out.push('a'),
            'é' | 'è' | 'ê' => out.push('e'),
            'í' | 'ì' | 'î' => out.push('i'),
            'ó' | 'ò' | 'ô' => out.push('o'),
            'ú' | 'ù' | 'û' => out.push('u'),
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ => {
                if !out.is_empty() && !out.ends_with('-') {
                    out.push('-');
                }
            }
        }
    }
    out.trim_end_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_moves_with_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.md");
        let rev = Revision::default();
        let (r0, changed) = rev.observe(Fingerprint::of([f.clone()]));
        assert!(changed && r0 >= 1);
        assert_eq!(rev.observe(Fingerprint::of([f.clone()])), (r0, false));
        write_atomic(&f, "x\n").unwrap();
        let (r1, changed) = rev.observe(Fingerprint::of([f.clone()]));
        assert!(changed && r1 > r0);
        // same size, written again: the mtime changes
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(&f, "y\n").unwrap();
        let (r2, changed) = rev.observe(Fingerprint::of([f.clone()]));
        assert!(changed && r2 > r1);
        std::fs::remove_file(&f).unwrap();
        let (r3, changed) = rev.observe(Fingerprint::of([f]));
        assert!(changed && r3 > r2);
    }

    #[test]
    fn atomic_write_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("sub/a.md");
        write_atomic(&f, "one\n").unwrap();
        write_atomic(&f, "two\n").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two\n");
        let names: Vec<String> = std::fs::read_dir(dir.path().join("sub"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.md".to_string()]);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Agent Archy"), "agent-archy");
        assert_eq!(slug("  Jürgen-Größe! "), "juergen-groesse");
        assert_eq!(slug("Émile"), "emile");
        assert_eq!(slug("??"), "");
    }
}
