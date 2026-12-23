//! Clip library. Categories are plain sub-folders of the clips folder, so the layout stays
//! useful in any file manager; extra per-clip info lives in ~/.config/gsr-rewind/library.json.

use crate::config::{load_json, save_json};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

pub const VIDEO_EXTS: &[&str] = &["mp4", "mkv", "mov", "webm", "flv", "ts", "m4v"];

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ClipMeta {
    pub game: Option<String>,
    /// The original has been trimmed (or dismissed from the trim queue).
    pub trimmed: bool,
    /// This file is the output of a trim.
    pub is_trim: bool,
    pub duration: Option<f64>,
    /// size + mtime the duration was probed for
    pub probed: Option<(u64, i64)>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct MetaFile {
    clips: HashMap<String, ClipMeta>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub path: String,
    pub rel: String,
    pub file: String,
    pub name: String,
    pub category: Option<String>,
    pub size: u64,
    pub mtime: i64,
    pub duration: Option<f64>,
    pub game: Option<String>,
    pub trimmed: bool,
    pub is_trim: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub name: String,
    pub count: usize,
    pub size: u64,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LibraryView {
    pub root: String,
    pub exists: bool,
    pub categories: Vec<Category>,
    pub clips: Vec<Clip>,
}

pub struct Library {
    meta: Mutex<MetaFile>,
}

pub fn is_video(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// "Replay_x (1:21.3 - 1:31.2)" -> Some("Replay_x")
pub fn trim_source_stem(stem: &str) -> Option<&str> {
    let inner = stem.strip_suffix(')')?;
    let idx = inner.rfind(" (")?;
    let range = &inner[idx + 2..];
    let (a, b) = range.split_once(" - ")?;
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == ':' || c == '.');
    (ok(a) && ok(b)).then_some(&inner[..idx])
}

fn mtime_secs(m: &std::fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Picks a free file name: "name.mp4", "name 2.mp4", ...
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem} {n}.{ext}"));
        n += 1;
    }
    p
}

/// Reuses an existing category folder whose name matches case-insensitively
/// ("DELTARUNE" from Steam lands in an existing "Deltarune" folder).
pub fn resolve_category(root: &Path, name: &str) -> String {
    let clean = crate::games::sanitize_category(name);
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() && n.to_lowercase() == clean.to_lowercase() {
                return n;
            }
        }
    }
    clean
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().into_owned()
}

/// Moves a file, falling back to copy+delete across filesystems.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    // Tell the folder watcher this isn't a freshly saved replay.
    crate::media::own_outputs().lock().unwrap().insert(to.to_path_buf());
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            std::fs::copy(from, to)?;
            std::fs::remove_file(from)
        }
        Err(e) => Err(e),
    }
}

impl Library {
    pub fn new() -> Self {
        Self { meta: Mutex::new(load_json("library.json")) }
    }

    fn persist(&self, m: &MetaFile) {
        let _ = save_json("library.json", m);
    }

    pub fn meta(&self, root: &Path, path: &Path) -> ClipMeta {
        self.meta.lock().unwrap().clips.get(&rel_of(root, path)).cloned().unwrap_or_default()
    }

    pub fn update(&self, root: &Path, path: &Path, f: impl FnOnce(&mut ClipMeta)) {
        let mut m = self.meta.lock().unwrap();
        f(m.clips.entry(rel_of(root, path)).or_default());
        self.persist(&m);
    }

    pub fn scan(&self, root: &Path) -> LibraryView {
        let mut clips = vec![];
        let mut cats: Vec<Category> = vec![];
        let exists = root.is_dir();
        let collect = |dir: &Path, category: Option<String>, clips: &mut Vec<Clip>| -> (usize, u64) {
            let (mut n, mut sz) = (0, 0);
            let Ok(rd) = std::fs::read_dir(dir) else { return (0, 0) };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !is_video(&p) {
                    continue;
                }
                let Ok(md) = e.metadata() else { continue };
                if !md.is_file() {
                    continue;
                }
                let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                n += 1;
                sz += md.len();
                clips.push(Clip {
                    path: p.to_string_lossy().into_owned(),
                    rel: rel_of(root, &p),
                    file: name,
                    name: stem,
                    category: category.clone(),
                    size: md.len(),
                    mtime: mtime_secs(&md),
                    duration: None,
                    game: None,
                    trimmed: false,
                    is_trim: false,
                });
            }
            (n, sz)
        };
        collect(root, None, &mut clips);
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !e.path().is_dir() {
                    continue;
                }
                let (count, size) = collect(&e.path(), Some(name.clone()), &mut clips);
                cats.push(Category { name, count, size });
            }
        }
        cats.sort_by_key(|c| c.name.to_lowercase());

        // merge metadata; files named "X (a - b).ext" are trim outputs, and mark X as trimmed
        let m = self.meta.lock().unwrap();
        let mut trimmed_sources: Vec<(Option<String>, String)> = vec![];
        for c in &mut clips {
            if let Some(src) = trim_source_stem(&c.name) {
                c.is_trim = true;
                trimmed_sources.push((c.category.clone(), src.to_string()));
            }
            if let Some(cm) = m.clips.get(&c.rel) {
                c.game = cm.game.clone();
                c.trimmed = cm.trimmed;
                c.is_trim |= cm.is_trim;
                if cm.probed == Some((c.size, c.mtime)) {
                    c.duration = cm.duration;
                }
            }
        }
        for c in &mut clips {
            if trimmed_sources.iter().any(|(cat, s)| *cat == c.category && *s == c.name) {
                c.trimmed = true;
            }
        }
        clips.sort_by(|a, b| b.mtime.cmp(&a.mtime));
        LibraryView { root: root.to_string_lossy().into_owned(), exists, categories: cats, clips }
    }

    pub fn set_duration(&self, root: &Path, path: &Path, size: u64, mtime: i64, d: f64) {
        let mut m = self.meta.lock().unwrap();
        let e = m.clips.entry(rel_of(root, path)).or_default();
        e.duration = Some(d);
        e.probed = Some((size, mtime));
        // Persisting happens in batches via flush().
    }

    pub fn flush(&self) {
        let m = self.meta.lock().unwrap();
        self.persist(&m);
    }

    fn rekey(&self, root: &Path, from: &Path, to: &Path) {
        let mut m = self.meta.lock().unwrap();
        if let Some(v) = m.clips.remove(&rel_of(root, from)) {
            m.clips.insert(rel_of(root, to), v);
        }
        self.persist(&m);
    }

    /// Moves a clip into `category` (None = uncategorized/root). Returns the new path.
    pub fn move_clip(&self, root: &Path, path: &Path, category: Option<&str>) -> Result<PathBuf, String> {
        let dir = match category {
            Some(c) if !c.trim().is_empty() => root.join(resolve_category(root, c)),
            _ => root.to_path_buf(),
        };
        if path.parent() == Some(dir.as_path()) {
            return Ok(path.to_path_buf());
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = path.extension().unwrap_or_default().to_string_lossy();
        let dest = unique_path(&dir, &stem, &ext);
        move_file(path, &dest).map_err(|e| format!("Move failed: {e}"))?;
        self.rekey(root, path, &dest);
        Ok(dest)
    }

    pub fn rename_clip(&self, root: &Path, path: &Path, new_stem: &str) -> Result<PathBuf, String> {
        let clean = new_stem.replace('/', "-").trim().to_string();
        if clean.is_empty() {
            return Err("Name cannot be empty".into());
        }
        let ext = path.extension().unwrap_or_default().to_string_lossy();
        let dir = path.parent().ok_or("bad path")?;
        let dest = dir.join(format!("{clean}.{ext}"));
        if dest == path {
            return Ok(dest);
        }
        if dest.exists() {
            return Err("A clip with that name already exists".into());
        }
        crate::media::own_outputs().lock().unwrap().insert(dest.clone());
        std::fs::rename(path, &dest).map_err(|e| e.to_string())?;
        self.rekey(root, path, &dest);
        Ok(dest)
    }

    pub fn trash(&self, root: &Path, path: &Path) -> Result<(), String> {
        trash::delete(path).map_err(|e| format!("Could not move to trash: {e}"))?;
        let mut m = self.meta.lock().unwrap();
        m.clips.remove(&rel_of(root, path));
        self.persist(&m);
        Ok(())
    }

    pub fn create_category(&self, root: &Path, name: &str) -> Result<(), String> {
        std::fs::create_dir_all(root.join(crate::games::sanitize_category(name))).map_err(|e| e.to_string())
    }

    pub fn rename_category(&self, root: &Path, old: &str, new: &str) -> Result<(), String> {
        let from = root.join(old);
        let to = root.join(crate::games::sanitize_category(new));
        if to.exists() {
            // merge into the existing folder
            for e in std::fs::read_dir(&from).map_err(|e| e.to_string())?.flatten() {
                if is_video(&e.path()) {
                    self.move_clip(root, &e.path(), Some(&to.file_name().unwrap().to_string_lossy()))?;
                }
            }
            let _ = std::fs::remove_dir(&from);
            return Ok(());
        }
        std::fs::rename(&from, &to).map_err(|e| e.to_string())?;
        let (fr, tr) = (format!("{old}/"), format!("{}/", to.file_name().unwrap().to_string_lossy()));
        let mut m = self.meta.lock().unwrap();
        let keys: Vec<String> = m.clips.keys().filter(|k| k.starts_with(&fr)).cloned().collect();
        for k in keys {
            if let Some(v) = m.clips.remove(&k) {
                m.clips.insert(format!("{tr}{}", &k[fr.len()..]), v);
            }
        }
        self.persist(&m);
        Ok(())
    }

    /// Removes a category; its clips move back to the root (nothing is deleted).
    pub fn delete_category(&self, root: &Path, name: &str) -> Result<(), String> {
        let dir = root.join(name);
        for e in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
            if is_video(&e.path()) {
                self.move_clip(root, &e.path(), None)?;
            }
        }
        std::fs::remove_dir(&dir).map_err(|_| "Folder still contains other files; left it in place".to_string())
    }
}
