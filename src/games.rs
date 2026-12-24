//! Discord-style "what game is running" detection, by scanning /proc.
//!
//! Sources, in priority order:
//!  1. user rules (substring of process name / exe / cmdline -> category)
//!  2. Steam: game processes carry SteamAppId / SteamGameId in their environment;
//!     the name comes from steamapps/appmanifest_<id>.acf in every Steam library.
//!  3. Wine/Proton: a process whose executable is a Windows .exe.

use crate::config::{DetectionSettings, home};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Detected {
    pub game: String,
    /// rule | steam | wine
    pub source: String,
    pub process: String,
    pub pid: u32,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProcInfo {
    pub name: String,
    pub exe: String,
}

struct Proc {
    pid: u32,
    comm: String,
    exe: String,
    cmdline: Vec<String>,
    environ: Vec<u8>,
}

/// Steam tool/runtime app ids that are not games.
const NOT_GAMES: &[&str] = &["0", "7", "769", "228980", "1070560", "1391110", "1628350", "1493710", "2180100"];

pub struct Detector {
    steam_names: Mutex<HashMap<String, String>>,
    steam_loaded: Mutex<Option<Instant>>,
    last: Mutex<Option<(Detected, Instant)>>,
}

fn steam_roots() -> Vec<PathBuf> {
    let h = home();
    [
        ".local/share/Steam",
        ".steam/steam",
        ".steam/root",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        ".var/app/com.valvesoftware.Steam/data/Steam",
        "snap/steam/common/.local/share/Steam",
    ]
    .iter()
    .map(|p| h.join(p))
    .filter(|p| p.join("steamapps").is_dir())
    .collect()
}

/// Pulls `"key" "value"` pairs out of a VDF/ACF text.
fn vdf_values<'a>(txt: &'a str, key: &str) -> Vec<&'a str> {
    let needle = format!("\"{key}\"");
    txt.lines()
        .filter_map(|l| {
            let l = l.trim();
            let rest = l.strip_prefix(&needle)?.trim();
            Some(rest.trim_matches('"'))
        })
        .collect()
}

fn load_steam_names() -> HashMap<String, String> {
    let mut libs: Vec<PathBuf> = vec![];
    for root in steam_roots() {
        libs.push(root.clone());
        if let Ok(txt) = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) {
            for p in vdf_values(&txt, "path") {
                libs.push(PathBuf::from(p.replace("\\\\", "/")));
            }
        }
    }
    libs.sort();
    libs.dedup();
    let mut map = HashMap::new();
    for lib in libs {
        let Ok(rd) = std::fs::read_dir(lib.join("steamapps")) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_prefix("appmanifest_").and_then(|s| s.strip_suffix(".acf")) else { continue };
            if let Ok(txt) = std::fs::read_to_string(e.path()) {
                if let Some(n) = vdf_values(&txt, "name").first() {
                    map.insert(id.to_string(), n.to_string());
                }
            }
        }
    }
    map
}

fn is_tool_name(n: &str) -> bool {
    let l = n.to_lowercase();
    l.starts_with("proton") || l.contains("steam linux runtime") || l.contains("steamworks common")
        || l.contains("dedicated server") || l.contains("battleye runtime") || l.contains("easyanticheat runtime")
}

fn read_procs(with_env: bool) -> Vec<Proc> {
    let uid = unsafe { libc::getuid() };
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        use std::os::unix::fs::MetadataExt;
        if e.metadata().map(|m| m.uid() != uid).unwrap_or(true) {
            continue;
        }
        let base = e.path();
        let Ok(cmd) = std::fs::read(base.join("cmdline")) else { continue };
        if cmd.is_empty() {
            continue;
        }
        let cmdline: Vec<String> = cmd
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        let comm = std::fs::read_to_string(base.join("comm")).unwrap_or_default().trim().to_string();
        let exe = std::fs::read_link(base.join("exe")).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let environ = if with_env { std::fs::read(base.join("environ")).unwrap_or_default() } else { vec![] };
        out.push(Proc { pid, comm, exe, cmdline, environ });
    }
    out
}

fn env_var<'a>(environ: &'a [u8], key: &str) -> Option<&'a str> {
    environ.split(|b| *b == 0).find_map(|kv| {
        let kv = std::str::from_utf8(kv).ok()?;
        let (k, v) = kv.split_once('=')?;
        (k == key).then_some(v)
    })
}

/// File name of a Windows-style path: "Z:\\games\\Foo\\Foo.exe" -> "Foo.exe"
fn win_basename(s: &str) -> &str {
    s.rsplit(['\\', '/']).next().unwrap_or(s)
}

/// "Foo-Win64-Shipping.exe" -> "Foo"
fn pretty_exe(name: &str) -> String {
    let mut n = name.to_string();
    if n.to_lowercase().ends_with(".exe") {
        n.truncate(n.len() - 4);
    }
    for suf in ["-Win64-Shipping", "-Win32-Shipping", "_x64", "_x86", "64", "-Shipping"] {
        if n.len() > suf.len() + 1 && n.to_lowercase().ends_with(&suf.to_lowercase()) {
            n.truncate(n.len() - suf.len());
        }
    }
    n.trim_matches(|c: char| c == '_' || c == '-' || c == ' ').to_string()
}

pub fn sanitize_category(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c == '/' || c == '\\' || c.is_control() { ' ' } else { c })
        .collect();
    let s = s.replace(':', " -").split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_matches('.').trim().to_string();
    if s.is_empty() { "Unknown".into() } else { s.chars().take(80).collect() }
}

impl Detector {
    pub fn new() -> Self {
        Self { steam_names: Mutex::new(HashMap::new()), steam_loaded: Mutex::new(None), last: Mutex::new(None) }
    }

    fn steam_name(&self, id: &str) -> Option<String> {
        {
            let names = self.steam_names.lock().unwrap();
            if let Some(n) = names.get(id) {
                return Some(n.clone());
            }
        }
        // Unknown id: reload manifests, at most every 30 s.
        let mut loaded = self.steam_loaded.lock().unwrap();
        if loaded.map(|t| t.elapsed() > Duration::from_secs(30)).unwrap_or(true) {
            *self.steam_names.lock().unwrap() = load_steam_names();
            *loaded = Some(Instant::now());
        }
        self.steam_names.lock().unwrap().get(id).cloned()
    }

    /// Scans running processes right now.
    pub fn scan(&self, s: &DetectionSettings) -> Option<Detected> {
        let procs = read_procs(s.steam);
        let user: Vec<String> = s.ignore.iter().map(|i| i.trim().to_lowercase()).filter(|i| !i.is_empty()).collect();
        // executable names: partial match on the process name / Windows exe
        let ignored = |p: &Proc| {
            let a0 = p.cmdline.first().map(|x| win_basename(x).to_lowercase()).unwrap_or_default();
            let c = p.comm.to_lowercase();
            crate::config::BUILTIN_IGNORE.iter().map(|x| x.to_string()).chain(user.iter().cloned())
                .any(|i| a0.contains(&i) || c.contains(&i))
        };
        // game names (e.g. a Steam app like "Wallpaper Engine"): exact match
        let ignored_name = |n: &str| user.iter().any(|i| *i == n.to_lowercase());

        // 1. user rules
        for rule in &s.rules {
            let m = rule.r#match.trim().to_lowercase();
            if m.is_empty() || rule.game.trim().is_empty() {
                continue;
            }
            for p in &procs {
                let hay = format!("{}\n{}\n{}", p.comm, p.exe, p.cmdline.join(" ")).to_lowercase();
                if hay.contains(&m) {
                    return Some(Detected { game: rule.game.trim().into(), source: "rule".into(), process: p.comm.clone(), pid: p.pid });
                }
            }
        }

        // 2. steam
        if s.steam {
            let mut best: Option<Detected> = None;
            for p in &procs {
                let id = env_var(&p.environ, "SteamAppId")
                    .filter(|v| !NOT_GAMES.contains(v))
                    .or_else(|| env_var(&p.environ, "SteamGameId").filter(|v| !NOT_GAMES.contains(v) && v.len() < 10));
                let Some(id) = id else { continue };
                if p.comm == "steam" || p.comm.starts_with("steamwebhelper") {
                    continue;
                }
                if let Some(name) = self.steam_name(id) {
                    if is_tool_name(&name) || ignored_name(&name) || ignored(p) {
                        continue;
                    }
                    let d = Detected { game: name, source: "steam".into(), process: p.comm.clone(), pid: p.pid };
                    // Prefer the newest (highest pid) game if several are running.
                    if best.as_ref().map(|b| d.pid > b.pid).unwrap_or(true) {
                        best = Some(d);
                    }
                }
            }
            if best.is_some() {
                return best;
            }
        }

        // 3. wine / proton .exe (non-Steam: Lutris, Heroic, Bottles, plain wine...)
        if s.wine {
            let mut best: Option<Detected> = None;
            for p in &procs {
                let Some(a0) = p.cmdline.first() else { continue };
                let base = win_basename(a0);
                let is_exe = base.to_lowercase().ends_with(".exe") || p.comm.to_lowercase().ends_with(".exe");
                if !is_exe || ignored(p) {
                    continue;
                }
                let lower = a0.to_lowercase();
                if lower.contains("\\windows\\") || lower.contains("/windows/system32") {
                    continue;
                }
                let name = pretty_exe(if base.to_lowercase().ends_with(".exe") { base } else { &p.comm });
                if name.is_empty() || ignored_name(&name) {
                    continue;
                }
                let d = Detected { game: name, source: "wine".into(), process: base.to_string(), pid: p.pid };
                if best.as_ref().map(|b| d.pid > b.pid).unwrap_or(true) {
                    best = Some(d);
                }
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }

    /// Called periodically; remembers the last game seen.
    pub fn tick(&self, s: &DetectionSettings) -> Option<Detected> {
        let d = self.scan(s);
        if let Some(d) = &d {
            *self.last.lock().unwrap() = Some((d.clone(), Instant::now()));
        }
        d
    }

    /// The game to attribute a clip to: running now, or seen within `window`
    /// (a replay covers the last N seconds, so a game closed just before saving still counts).
    pub fn current(&self, s: &DetectionSettings, window: Duration) -> Option<Detected> {
        if let Some(d) = self.tick(s) {
            return Some(d);
        }
        let last = self.last.lock().unwrap();
        last.as_ref().filter(|(_, t)| t.elapsed() <= window).map(|(d, _)| d.clone())
    }
}

/// Distinct user processes, for building rules in the UI.
pub fn list_processes() -> Vec<ProcInfo> {
    let mut seen = std::collections::BTreeMap::new();
    for p in read_procs(false) {
        let name = p
            .cmdline
            .first()
            .map(|a| win_basename(a).to_string())
            .filter(|n| !n.is_empty() && !n.starts_with('-'))
            .unwrap_or(p.comm.clone());
        seen.entry(name.to_lowercase()).or_insert(ProcInfo { name, exe: p.exe });
    }
    seen.into_values().collect()
}
