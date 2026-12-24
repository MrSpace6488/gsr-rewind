//! Settings and small JSON stores under $XDG_CONFIG_HOME/gsr-rewind.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

pub fn config_dir() -> PathBuf {
    let d = xdg("XDG_CONFIG_HOME", ".config").join("gsr-rewind");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn cache_dir() -> PathBuf {
    let d = xdg("XDG_CACHE_HOME", ".cache").join("gsr-rewind");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn xdg_config_home() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

/// Default clips folder: reuse the old gpu-screen-recorder-gtk replay folder if there is one,
/// else XDG videos dir / Clips.
fn default_clips_dir() -> String {
    let legacy = home().join(".config/gpu-screen-recorder/config");
    if let Ok(txt) = std::fs::read_to_string(legacy) {
        for line in txt.lines() {
            if let Some(p) = line.strip_prefix("replay.save_directory ") {
                if Path::new(p.trim()).is_dir() {
                    return p.trim().to_string();
                }
            }
        }
    }
    videos_dir().join("Clips").to_string_lossy().into_owned()
}

/// $XDG_VIDEOS_DIR from user-dirs.dirs (localised names on many distros), fallback ~/Videos.
fn videos_dir() -> PathBuf {
    if let Ok(txt) = std::fs::read_to_string(xdg_config_home().join("user-dirs.dirs")) {
        for line in txt.lines() {
            if let Some(v) = line.strip_prefix("XDG_VIDEOS_DIR=") {
                let v = v.trim().trim_matches('"').replace("$HOME", &home().to_string_lossy());
                return PathBuf::from(v);
            }
        }
    }
    home().join("Videos")
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct RecorderSettings {
    /// Start the replay buffer when Rewind starts.
    pub auto_start: bool,
    /// Monitor name (DP-1), "focused", "portal" or empty for the first monitor.
    pub capture_target: String,
    pub fps: u32,
    pub replay_seconds: u32,
    pub quality: String,
    pub codec: String,
    pub container: String,
    /// Record desktop audio (the default output device).
    pub desktop_audio: bool,
    /// "" = no mic, "default_input" = system default mic, else a device id from
    /// `gpu-screen-recorder --list-audio-devices`.
    pub microphone: String,
    /// Desktop and mic on separate audio tracks instead of mixed into one.
    pub separate_tracks: bool,
    pub audio_codec: String,
    pub cursor: bool,
    pub replay_storage: String,
    pub extra_args: String,
}

impl Default for RecorderSettings {
    fn default() -> Self {
        Self {
            auto_start: true,
            capture_target: String::new(),
            fps: 60,
            replay_seconds: 90,
            quality: "very_high".into(),
            codec: "auto".into(),
            container: "mp4".into(),
            desktop_audio: true,
            microphone: "default_input".into(),
            separate_tracks: false,
            audio_codec: "opus".into(),
            cursor: true,
            replay_storage: "ram".into(),
            extra_args: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    /// Matched (case-insensitively) against the process name, executable path and command line.
    pub r#match: String,
    pub game: String,
}

impl Default for Rule {
    fn default() -> Self {
        Self { r#match: String::new(), game: String::new() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct DetectionSettings {
    pub enabled: bool,
    pub auto_categorize: bool,
    pub steam: bool,
    pub wine: bool,
    pub rules: Vec<Rule>,
    /// User additions: executable names (partial match) or game names (exact match)
    /// that never count as a game. See BUILTIN_IGNORE for the built-in ones.
    pub ignore: Vec<String>,
}

/// Launchers, helpers and Wine services that never count as a game. Always applied;
/// `DetectionSettings::ignore` only holds the user's own additions.
pub const BUILTIN_IGNORE: &[&str] = &[
    "steam.exe", "steamwebhelper.exe", "explorer.exe", "services.exe", "winedevice.exe",
    "plugplay.exe", "svchost.exe", "rpcss.exe", "conhost.exe", "start.exe", "tabtip.exe",
    "rundll32.exe", "winemenubuilder.exe", "crashpad_handler.exe", "unitycrashhandler64.exe",
    "unitycrashhandler32.exe", "easyanticheat", "battleye", "beservice", "steamerrorreporter",
    "iscriptevaluator.exe", "wineboot.exe", "cmd.exe", "regedit.exe", "msiexec.exe",
    "epicgameslauncher", "epicwebhelper", "galaxyclient", "eosoverlay", "upc.exe",
    "uplaywebcore", "ealauncher", "eadesktop", "battle.net", "agent.exe", "setup.exe",
    "installer", "redist", "vc_redist", "dxsetup", "dotnet",
];

impl Default for DetectionSettings {
    fn default() -> Self {
        Self { enabled: true, auto_categorize: true, steam: true, wine: true, rules: vec![], ignore: vec![] }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct TrimSettings {
    /// precise (re-encode, frame accurate) | fast (stream copy, snaps to keyframes)
    pub mode: String,
    /// keep | trash — what happens to the original after a trim
    pub after_trim: String,
    /// auto | vaapi | x264
    pub encoder: String,
    /// Empty = autodetect first /dev/dri/renderD*
    pub vaapi_device: String,
    pub quality: u32,
}

impl Default for TrimSettings {
    fn default() -> Self {
        Self {
            mode: "precise".into(),
            after_trim: "keep".into(),
            encoder: "auto".into(),
            vaapi_device: String::new(),
            quality: 20,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    pub close_to_tray: bool,
    pub notifications: bool,
    /// Play a sound when a clip is saved.
    pub sound: bool,
    /// 0.0 – 1.0
    pub sound_volume: f32,
    /// Custom sound file; empty = built-in chime.
    pub sound_file: String,
    /// The save shortcut is registered through the GlobalShortcuts portal. Off until the
    /// user sets it up once, so the first login doesn't pop up a desktop dialog.
    pub portal_hotkey: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self { close_to_tray: true, notifications: true, sound: true, sound_volume: 0.6, sound_file: String::new(), portal_hotkey: false }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub clips_dir: String,
    pub recorder: RecorderSettings,
    pub detection: DetectionSettings,
    pub trim: TrimSettings,
    pub app: AppSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clips_dir: default_clips_dir(),
            recorder: Default::default(),
            detection: Default::default(),
            trim: Default::default(),
            app: Default::default(),
        }
    }
}

/// Loads settings.json, converting the old single "audioMode" dropdown to the new fields.
pub fn load_settings() -> Settings {
    let Ok(txt) = std::fs::read_to_string(config_dir().join("settings.json")) else { return Settings::default() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) else { return Settings::default() };
    serde_json::from_value(migrate(v)).unwrap_or_default()
}

fn migrate(mut v: serde_json::Value) -> serde_json::Value {
    if let Some(rec) = v.get_mut("recorder").and_then(|r| r.as_object_mut()) {
        if let Some(mode) = rec.remove("audioMode").and_then(|m| m.as_str().map(String::from)) {
            let (desktop, mic, separate) = match mode.as_str() {
                "separate" => (true, "default_input", true),
                "desktop" => (true, "", false),
                "mic" => (false, "default_input", false),
                "none" => (false, "", false),
                _ => (true, "default_input", false), // merged / custom
            };
            rec.entry("desktopAudio").or_insert(desktop.into());
            rec.entry("microphone").or_insert(mic.into());
            rec.entry("separateTracks").or_insert(separate.into());
        }
        rec.remove("audioCustom");
    }
    if let Some(ign) = v.pointer_mut("/detection/ignore").and_then(|i| i.as_array_mut()) {
        ign.retain(|e| e.as_str().map(|x| !BUILTIN_IGNORE.contains(&x.trim().to_lowercase().as_str())).unwrap_or(false));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_old_audio_mode() {
        let parse = |j: &str| -> Settings { serde_json::from_value(migrate(serde_json::from_str(j).unwrap())).unwrap() };
        let s = parse(r#"{"recorder":{"audioMode":"merged","fps":120}}"#);
        assert!(s.recorder.desktop_audio && s.recorder.microphone == "default_input" && !s.recorder.separate_tracks);
        assert_eq!(s.recorder.fps, 120);
        let s = parse(r#"{"recorder":{"audioMode":"desktop"}}"#);
        assert!(s.recorder.desktop_audio && s.recorder.microphone.is_empty());
        let s = parse(r#"{"recorder":{"audioMode":"separate"}}"#);
        assert!(s.recorder.separate_tracks);
        let s = parse(r#"{"recorder":{"audioMode":"none"}}"#);
        assert!(!s.recorder.desktop_audio && s.recorder.microphone.is_empty());
        // built-in ignores stored by older versions are dropped, user additions kept
        let s = parse(r#"{"detection":{"ignore":["steam.exe","wallpaper64.exe","battleye","Wallpaper Engine"]}}"#);
        assert_eq!(s.detection.ignore, vec!["wallpaper64.exe", "Wallpaper Engine"]);
        // new-style settings are left alone
        let s = parse(r#"{"recorder":{"desktopAudio":false,"microphone":"usb-mic"}}"#);
        assert!(!s.recorder.desktop_audio && s.recorder.microphone == "usb-mic");
    }
}

pub fn load_json<T: DeserializeOwned + Default>(name: &str) -> T {
    std::fs::read_to_string(config_dir().join(name))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_json<T: Serialize>(name: &str, value: &T) -> std::io::Result<()> {
    let path = config_dir().join(name);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(tmp, path)
}

/// Finds an executable on PATH.
pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(bin)).find(|p| {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    })
}
