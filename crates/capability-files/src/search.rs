//! Walking the search folders: name match, kind, date (EXIF for photos, else modification
//! time), date range or the same days every year. Hidden folders, folders named `secrets`, the
//! guardian's `secret_dirs` and `exclude` are never entered; symlinks are not followed.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Instant, SystemTime},
};

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::{exifdate, names};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Photo,
    Document,
    #[default]
    Any,
}

const PHOTO_EXT: [&str; 13] = [
    "jpg", "jpeg", "png", "heic", "heif", "webp", "tif", "tiff", "gif", "bmp", "dng", "avif", "jxl",
];
/// Photo formats whose EXIF is read (others use the modification time).
const EXIF_EXT: [&str; 7] = ["jpg", "jpeg", "heic", "heif", "webp", "tif", "tiff"];
const DOCUMENT_EXT: [&str; 18] = [
    "pdf", "doc", "docx", "odt", "rtf", "txt", "md", "xls", "xlsx", "ods", "csv", "ppt", "pptx",
    "odp", "epub", "html", "htm", "eml",
];

/// Which kind a file is, by its extension.
pub fn kind_of(path: &Path) -> Kind {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return Kind::Any;
    };
    let ext = ext.to_ascii_lowercase();
    if PHOTO_EXT.contains(&ext.as_str()) {
        Kind::Photo
    } else if DOCUMENT_EXT.contains(&ext.as_str()) {
        Kind::Document
    } else {
        Kind::Any
    }
}

fn reads_exif(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXIF_EXT.contains(&e.to_ascii_lowercase().as_str()))
}

/// Which days count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DateFilter {
    #[default]
    None,
    /// Inclusive range of whole days; either end may be open.
    Range(Option<NaiveDate>, Option<NaiveDate>),
    /// The same days every year, (month, day) inclusive; wraps around New Year if from > to.
    EveryYear((u32, u32), (u32, u32)),
}

impl DateFilter {
    pub fn new(from: Option<NaiveDate>, to: Option<NaiveDate>, every_year: bool) -> Self {
        match (from, to, every_year) {
            (None, None, _) => DateFilter::None,
            (f, t, false) => DateFilter::Range(f, t),
            (f, t, true) => DateFilter::EveryYear(
                f.map(|d| (d.month(), d.day())).unwrap_or((1, 1)),
                t.map(|d| (d.month(), d.day())).unwrap_or((12, 31)),
            ),
        }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, DateFilter::None)
    }

    pub fn accepts(&self, d: NaiveDate) -> bool {
        match *self {
            DateFilter::None => true,
            DateFilter::Range(f, t) => f.is_none_or(|f| d >= f) && t.is_none_or(|t| d <= t),
            DateFilter::EveryYear(f, t) => {
                let md = (d.month(), d.day());
                if f <= t {
                    md >= f && md <= t
                } else {
                    md >= f || md <= t
                }
            }
        }
    }
}

/// Parses `2025-12-24`, `2025-12-24T18:00…` or `24.12.2025`.
pub fn parse_day(s: &str) -> Result<NaiveDate, String> {
    let s = s.trim();
    let head = s.get(..10).unwrap_or(s);
    NaiveDate::parse_from_str(head, "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(s, "%d.%m.%Y"))
        .map_err(|_| format!("cannot read the date '{s}'; use YYYY-MM-DD"))
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub name: names::NameQuery,
    pub kind: Kind,
    pub dates: DateFilter,
    pub limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateSource {
    Exif,
    Modified,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    pub kind: Kind,
    pub date: NaiveDateTime,
    pub date_source: DateSource,
    pub size: u64,
    pub dims: Option<(u32, u32)>,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    /// Matches sorted by date (oldest first), at most `limit`.
    pub hits: Vec<Hit>,
    /// How many matched in all.
    pub total: usize,
    pub searched: Vec<PathBuf>,
    pub files_seen: usize,
    pub elapsed_ms: u128,
}

/// What reading a photo's header gave, remembered per path while mtime and size stay the same.
#[derive(Debug, Clone)]
struct Meta {
    mtime: SystemTime,
    size: u64,
    taken: Option<NaiveDateTime>,
    dims: Option<(u32, u32)>,
}

/// Remembers EXIF dates and picture sizes between searches (in memory only).
#[derive(Debug, Default)]
pub struct MetaCache {
    map: Mutex<HashMap<PathBuf, Meta>>,
}

const CACHE_MAX: usize = 300_000;

impl MetaCache {
    fn get(&self, path: &Path, mtime: SystemTime, size: u64) -> Meta {
        if let Some(m) = self.map.lock().unwrap().get(path)
            && m.mtime == mtime
            && m.size == size
        {
            return m.clone();
        }
        let taken = if reads_exif(path) {
            exifdate::date_taken(path)
        } else {
            None
        };
        let dims = imagesize::size(path)
            .ok()
            .map(|s| (s.width as u32, s.height as u32));
        let m = Meta {
            mtime,
            size,
            taken,
            dims,
        };
        let mut map = self.map.lock().unwrap();
        if map.len() >= CACHE_MAX {
            map.clear();
        }
        map.insert(path.to_path_buf(), m.clone());
        m
    }
}

/// Whether a folder is never entered.
fn is_blocked_dir(path: &Path, name: &str, blocked: &[PathBuf]) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("secrets")
        || blocked.iter().any(|b| path.starts_with(b))
}

/// Searches `roots` (missing ones are skipped). `blocked`: secret and excluded folders.
pub fn search(roots: &[PathBuf], blocked: &[PathBuf], q: &Query, cache: &MetaCache) -> Outcome {
    let start = Instant::now();
    let mut hits = Vec::new();
    let mut searched = Vec::new();
    let mut files_seen = 0;
    for root in roots {
        if !root.is_dir() || blocked.iter().any(|b| root.starts_with(b)) {
            continue;
        }
        // a root inside another root is searched once
        if searched.iter().any(|s: &PathBuf| root.starts_with(s)) {
            continue;
        }
        searched.push(root.clone());
        let walker = WalkDir::new(root).follow_links(false).into_iter();
        for entry in walker.filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || !is_blocked_dir(e.path(), &e.file_name().to_string_lossy(), blocked)
        }) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            files_seen += 1;
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let kind = kind_of(path);
            if q.kind != Kind::Any && kind != q.kind {
                continue;
            }
            if !q.name.is_empty() {
                let rel = path.strip_prefix(root).unwrap_or(path);
                if !q.name.matches(&names::normalize(&rel.to_string_lossy())) {
                    continue;
                }
            }
            let Ok(md) = entry.metadata() else { continue };
            let mtime = md.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let modified = chrono::DateTime::<Local>::from(mtime).naive_local();
            let (date, date_source, dims) = if kind == Kind::Photo {
                let m = cache.get(path, mtime, md.len());
                match m.taken {
                    Some(t) => (t, DateSource::Exif, m.dims),
                    None => (modified, DateSource::Modified, m.dims),
                }
            } else {
                (modified, DateSource::Modified, None)
            };
            if !q.dates.accepts(date.date()) {
                continue;
            }
            hits.push(Hit {
                path: path.to_path_buf(),
                kind,
                date,
                date_source,
                size: md.len(),
                dims,
            });
        }
    }
    hits.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.path.cmp(&b.path)));
    let total = hits.len();
    hits.truncate(q.limit);
    Outcome {
        hits,
        total,
        searched,
        files_seen,
        elapsed_ms: start.elapsed().as_millis(),
    }
}

fn human_size(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} B")
    } else if f < K * K {
        format!("{:.0} KB", f / K)
    } else if f < K * K * K {
        format!("{:.1} MB", f / K / K)
    } else {
        format!("{:.1} GB", f / K / K / K)
    }
}

impl Outcome {
    /// The answer for the thinker: one line per file, oldest first.
    pub fn render(&self) -> String {
        let roots = self
            .searched
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let mut s = if self.total == 0 {
            format!(
                "No matching files. Searched: {} ({} files, {} ms).",
                if roots.is_empty() {
                    "nothing (no search folder exists)"
                } else {
                    &roots
                },
                self.files_seen,
                self.elapsed_ms
            )
        } else {
            format!(
                "{} matching file(s){}, sorted by date (oldest first). Searched: {roots} ({} files, {} ms).\n\
                 date | kind | size | pixels | path",
                self.total,
                if self.total > self.hits.len() {
                    format!(", showing the first {}", self.hits.len())
                } else {
                    String::new()
                },
                self.files_seen,
                self.elapsed_ms
            )
        };
        for h in &self.hits {
            let kind = match h.kind {
                Kind::Photo => "photo",
                Kind::Document => "document",
                Kind::Any => "file",
            };
            let date = h.date.format("%Y-%m-%d %H:%M");
            let source = match (h.kind, h.date_source) {
                (Kind::Photo, DateSource::Modified) => " (file date, no EXIF)",
                _ => "",
            };
            let dims = h
                .dims
                .map(|(w, hh)| format!("{w}×{hh}"))
                .unwrap_or_else(|| "-".into());
            s.push_str(&format!(
                "\n{date}{source} | {kind} | {} | {dims} | {}",
                human_size(h.size),
                h.path.display()
            ));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        parse_day(s).unwrap()
    }

    #[test]
    fn date_filters() {
        let r = DateFilter::new(Some(d("2025-12-24")), Some(d("2025-12-26")), false);
        assert!(r.accepts(d("2025-12-24")) && r.accepts(d("2025-12-26")));
        assert!(!r.accepts(d("2025-12-27")) && !r.accepts(d("2024-12-25")));

        let y = DateFilter::new(Some(d("2025-12-24")), Some(d("2025-12-26")), true);
        assert!(y.accepts(d("2019-12-25")) && !y.accepts(d("2019-12-23")));

        let wrap = DateFilter::new(Some(d("2025-12-31")), Some(d("2026-01-01")), true);
        assert!(wrap.accepts(d("2010-01-01")) && wrap.accepts(d("2010-12-31")));
        assert!(!wrap.accepts(d("2010-01-02")));

        let open = DateFilter::new(Some(d("2025-06-01")), None, false);
        assert!(open.accepts(d("2030-01-01")) && !open.accepts(d("2025-05-31")));
        assert!(DateFilter::new(None, None, true).is_none());
    }

    #[test]
    fn day_formats() {
        assert_eq!(d("24.12.2025"), d("2025-12-24"));
        assert_eq!(d("2025-12-24T18:00:00"), d("2025-12-24"));
        assert!(parse_day("Weihnachten").is_err());
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_of(Path::new("/a/B.JPG")), Kind::Photo);
        assert_eq!(kind_of(Path::new("/a/brief.pdf")), Kind::Document);
        assert_eq!(kind_of(Path::new("/a/x.zip")), Kind::Any);
        assert_eq!(kind_of(Path::new("/a/README")), Kind::Any);
    }
}
