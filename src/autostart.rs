//! Start-at-login via an XDG autostart entry (~/.config/autostart/gsr-rewind.desktop).
//! Honoured by KDE Plasma, GNOME, Xfce, Cinnamon, MATE, LXQt, Budgie, Pantheon, and by
//! systemd's xdg-autostart-generator (so also uwsm-managed Hyprland/Sway sessions).

use crate::config::xdg_config_home;
use serde::Serialize;
use std::path::PathBuf;

fn autostart_dir() -> PathBuf {
    xdg_config_home().join("autostart")
}

fn entry_path() -> PathBuf {
    autostart_dir().join("gsr-rewind.desktop")
}

fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "gsr-rewind".into())
}

pub fn is_enabled() -> bool {
    std::fs::read_to_string(entry_path())
        .map(|s| !s.lines().any(|l| l.trim() == "Hidden=true" || l.trim() == "X-GNOME-Autostart-enabled=false"))
        .unwrap_or(false)
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    if !on {
        return match std::fs::remove_file(entry_path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        };
    }
    std::fs::create_dir_all(autostart_dir()).map_err(|e| e.to_string())?;
    let exe = exe();
    let quoted = if exe.contains(' ') { format!("\"{exe}\"") } else { exe };
    let body = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Rewind\n\
         Comment=Replay buffer and clip library for gpu-screen-recorder\n\
         Exec={quoted} --background\n\
         Icon=gsr-rewind\n\
         Terminal=false\n\
         Categories=AudioVideo;Recorder;\n\
         X-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=3\n\
         X-KDE-autostart-after=panel\n\
         X-KDE-StartupNotify=false\n"
    );
    std::fs::write(entry_path(), body).map_err(|e| e.to_string())
}

/// Keeps the autostart entry pointing at the current binary if the user moved it.
pub fn refresh() {
    if is_enabled() {
        let cur = std::fs::read_to_string(entry_path()).unwrap_or_default();
        if !cur.contains(&exe()) {
            let _ = set_enabled(true);
        }
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LegacyEntry {
    pub file: String,
    pub name: String,
    pub exec: String,
}

/// Other autostart entries that launch gpu-screen-recorder (directly or via a script).
/// Two recorders would fight over the replay buffer.
pub fn legacy_entries() -> Vec<LegacyEntry> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(autostart_dir()) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.file_name().map(|n| n == "gsr-rewind.desktop").unwrap_or(true) {
            continue;
        }
        let Ok(txt) = std::fs::read_to_string(&p) else { continue };
        if txt.lines().any(|l| l.trim() == "Hidden=true") {
            continue;
        }
        let get = |k: &str| {
            txt.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string())).unwrap_or_default()
        };
        let exec = get("Exec=");
        let mut hit = exec.contains("gpu-screen-recorder") && !exec.contains("gsr-ui");
        if !hit {
            // Exec might be a shell script: peek inside.
            let first = exec.split_whitespace().find(|w| w.starts_with('/') || w.starts_with('~'));
            if let Some(f) = first {
                let f = f.replace('~', &crate::config::home().to_string_lossy());
                if let Ok(script) = std::fs::read(&f) {
                    if script.len() < 64 * 1024 && String::from_utf8_lossy(&script).contains("gpu-screen-recorder") {
                        hit = true;
                    }
                }
            }
        }
        if hit {
            out.push(LegacyEntry { file: p.to_string_lossy().into_owned(), name: get("Name="), exec });
        }
    }
    out
}

/// Disables an autostart entry the XDG way (Hidden=true), keeping the file so it can be undone.
pub fn disable_legacy(file: &str) -> Result<(), String> {
    let p = PathBuf::from(file);
    if p.parent() != Some(autostart_dir().as_path()) {
        return Err("Not an autostart entry".into());
    }
    let txt = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let mut lines: Vec<String> = txt.lines().filter(|l| !l.starts_with("Hidden=")).map(String::from).collect();
    let idx = lines.iter().position(|l| l.trim() == "[Desktop Entry]").map(|i| i + 1).unwrap_or(0);
    lines.insert(idx, "Hidden=true".into());
    std::fs::write(&p, lines.join("\n") + "\n").map_err(|e| e.to_string())
}
