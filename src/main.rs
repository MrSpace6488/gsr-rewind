// Rewind — replay buffer, clip library and trimmer for gpu-screen-recorder.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod config;
mod games;
mod gsrsetup;
mod hotkey;
mod library;
mod media;
mod mediaserver;
mod recorder;

use config::{Settings, save_json, which};
use games::{Detected, Detector};
use library::Library;
use notify::{EventKind, RecursiveMode, Watcher};
use recorder::{Recorder, RecorderStatus};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent, Wry};

const ICON_PNG: &[u8] = include_bytes!("../icons/128x128.png");
const SAVE_WAV: &[u8] = include_bytes!("../assets/save.wav");

pub struct AppState {
    settings: Mutex<Settings>,
    recorder: Recorder,
    detector: Detector,
    library: Library,
    current_game: Mutex<Option<Detected>>,
    thumb_sem: Arc<tokio::sync::Semaphore>,
    probing: Arc<AtomicBool>,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
    tray_toggle: Mutex<Option<MenuItem<Wry>>>,
    last_status: Mutex<Option<RecorderStatus>>,
    restarts: AtomicU32,
    media: mediaserver::MediaServer,
    hotkey: hotkey::Hotkey,
}

impl AppState {
    fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }
    fn root(&self) -> PathBuf {
        PathBuf::from(&self.settings.lock().unwrap().clips_dir)
    }
}

type St<'a> = State<'a, AppState>;

// ---------------------------------------------------------------- helpers

fn notify_user(app: &AppHandle, title: &str, body: &str) {
    if !app.state::<AppState>().settings().app.notifications || which("notify-send").is_none() {
        return;
    }
    let icon = config::cache_dir().join("icon.png");
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "Rewind", "-t", "2500", "-u", "low", "-i"])
        .arg(&icon)
        .arg(title)
        .arg(body)
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

/// Plays the "clip saved" sound with whatever player the distro has (PipeWire, PulseAudio, ALSA).
fn play_sound(app: &AppHandle, force: bool) {
    let s = app.state::<AppState>().settings().app;
    if !s.sound && !force {
        return;
    }
    let file = if !s.sound_file.trim().is_empty() && Path::new(s.sound_file.trim()).is_file() {
        PathBuf::from(s.sound_file.trim())
    } else {
        config::cache_dir().join("save.wav")
    };
    let vol = s.sound_volume.clamp(0.0, 1.0);
    let mut cmd = if which("pw-play").is_some() {
        let mut c = std::process::Command::new("pw-play");
        c.arg(format!("--volume={vol:.2}")).arg("--media-role=Notification");
        c
    } else if which("paplay").is_some() {
        let mut c = std::process::Command::new("paplay");
        c.arg(format!("--volume={}", (vol * 65536.0) as u32));
        c
    } else if which("aplay").is_some() {
        let mut c = std::process::Command::new("aplay");
        c.arg("-q");
        c
    } else {
        return;
    };
    let _ = cmd
        .arg(&file)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut c| std::thread::spawn(move || c.wait()));
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn emit_status(app: &AppHandle, force: bool) {
    let st = app.state::<AppState>();
    let status = st.recorder.status(&st.settings().recorder);
    let mut last = st.last_status.lock().unwrap();
    if force || last.as_ref() != Some(&status) {
        let _ = app.emit("recorder-status", &status);
        if let Some(item) = st.tray_toggle.lock().unwrap().as_ref() {
            let _ = item.set_text(match status.state.as_str() {
                "running" => "Stop replay buffer",
                "external" => "Take over replay buffer",
                _ => "Start replay buffer",
            });
        }
        *last = Some(status);
    }
}

fn do_save(app: &AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    // Refresh detection right at save time.
    let s = st.settings();
    if s.detection.enabled {
        *st.current_game.lock().unwrap() = st.detector.tick(&s.detection);
    }
    st.recorder.save()
}

fn start_recorder(app: &AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    let s = st.settings();
    let r = st.recorder.start(&s.recorder, &s.clips_dir);
    emit_status(app, true);
    r
}

/// The media server may serve files from the clips folder and our cache only.
fn allow_media_dirs(app: &AppHandle) {
    let st = app.state::<AppState>();
    st.media.set_roots(vec![st.root(), config::cache_dir()]);
}

// ---------------------------------------------------------------- global shortcut

/// Registers the save shortcut with the desktop (GlobalShortcuts portal).
async fn start_hotkey(app: &AppHandle) -> Result<Option<String>, String> {
    let press = app.clone();
    let change = app.clone();
    app.state::<AppState>()
        .hotkey
        .start(
            move || {
                if let Err(e) = do_save(&press) {
                    notify_user(&press, "Rewind", &e);
                }
            },
            move |trigger| {
                change.state::<AppState>().hotkey.set_trigger(trigger.clone());
                let _ = change.emit("hotkey-changed", trigger);
            },
        )
        .await
}

// ---------------------------------------------------------------- folder watcher

fn start_watcher(app: &AppHandle) {
    let st = app.state::<AppState>();
    let root = st.root();
    *st.watcher.lock().unwrap() = None;
    let _ = std::fs::create_dir_all(&root);
    let handle = app.clone();
    let root2 = root.clone();
    let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        let interesting = matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(notify::event::ModifyKind::Name(_)));
        let removed = matches!(ev.kind, EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_)));
        if removed {
            let _ = handle.emit("library-changed", ());
        }
        if !interesting {
            return;
        }
        for p in ev.paths {
            if p.parent() != Some(root2.as_path()) || !library::is_video(&p) || !p.is_file() {
                continue;
            }
            if p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(true) {
                continue;
            }
            if media::own_outputs().lock().unwrap().remove(&p) {
                continue;
            }
            let h = handle.clone();
            std::thread::spawn(move || on_new_clip(&h, p));
        }
    });
    match w {
        Ok(mut w) => {
            if let Err(e) = w.watch(&root, RecursiveMode::NonRecursive) {
                eprintln!("watch {root:?}: {e}");
            }
            *st.watcher.lock().unwrap() = Some(w);
        }
        Err(e) => eprintln!("watcher: {e}"),
    }
}

/// A new file appeared in the clips root: wait for it to be complete, tag it with the game, file it.
fn on_new_clip(app: &AppHandle, path: PathBuf) {
    static IN_FLIGHT: std::sync::OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = std::sync::OnceLock::new();
    let inflight = IN_FLIGHT.get_or_init(Default::default);
    if !inflight.lock().unwrap().insert(path.clone()) {
        return;
    }
    // Instant feedback: gpu-screen-recorder just started writing the replay.
    play_sound(app, false);
    let mut last = 0u64;
    let mut stable = 0;
    let t0 = Instant::now();
    while stable < 2 && t0.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(600));
        let Ok(md) = std::fs::metadata(&path) else {
            inflight.lock().unwrap().remove(&path);
            return;
        };
        if md.len() > 0 && md.len() == last { stable += 1 } else { stable = 0 }
        last = md.len();
    }
    let st = app.state::<AppState>();
    let s = st.settings();
    let root = st.root();
    let meta = st.library.meta(&root, &path);
    if meta.is_trim {
        inflight.lock().unwrap().remove(&path);
        return;
    }
    let window = Duration::from_secs(s.recorder.replay_seconds as u64 + 60);
    let game = if s.detection.enabled { st.detector.current(&s.detection, window) } else { None };
    let mut final_path = path.clone();
    if let Some(g) = &game {
        let cat = games::sanitize_category(&g.game);
        st.library.update(&root, &path, |m| m.game = Some(cat.clone()));
        if s.detection.auto_categorize {
            match st.library.move_clip(&root, &path, Some(&cat)) {
                Ok(p) => final_path = p,
                Err(e) => eprintln!("auto-categorize: {e}"),
            }
        }
    }
    inflight.lock().unwrap().remove(&path);
    let name = final_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let body = match &game {
        Some(g) => format!("{} · {}", g.game, name),
        None => name.clone(),
    };
    notify_user(app, "Replay saved", &body);
    let _ = app.emit("clip-saved", serde_json::json!({ "path": final_path, "game": game.map(|g| g.game) }));
    let _ = app.emit("library-changed", ());
}

// ---------------------------------------------------------------- background loops

fn spawn_loops(app: &AppHandle) {
    // game detection
    let h = app.clone();
    std::thread::spawn(move || loop {
        let st = h.state::<AppState>();
        let s = st.settings();
        let cur = if s.detection.enabled { st.detector.tick(&s.detection) } else { None };
        let mut g = st.current_game.lock().unwrap();
        if *g != cur {
            *g = cur.clone();
            let _ = h.emit("game-detected", &cur);
        }
        drop(g);
        std::thread::sleep(Duration::from_secs(4));
    });

    // recorder supervision: notice crashes, retry a few times (e.g. at login before the
    // compositor/portal is fully up), and keep the UI status fresh.
    let h = app.clone();
    std::thread::spawn(move || {
        let mut running_since: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let st = h.state::<AppState>();
            if let Some(err) = st.recorder.reap() {
                running_since = None;
                let n = st.restarts.fetch_add(1, Ordering::SeqCst);
                if n < 3 {
                    std::thread::sleep(Duration::from_secs(5));
                    let _ = start_recorder(&h);
                } else {
                    notify_user(&h, "Replay buffer stopped", &err);
                }
            }
            let status = st.recorder.status(&st.settings().recorder);
            if status.state == "running" {
                let since = *running_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(60) {
                    st.restarts.store(0, Ordering::SeqCst);
                }
            } else {
                running_since = None;
            }
            emit_status(&h, false);
        }
    });
}

// ---------------------------------------------------------------- commands: settings / system

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemInfo {
    gsr: bool,
    gsr_setup: gsrsetup::GsrSetup,
    ffmpeg: bool,
    ffprobe: bool,
    notify_send: bool,
    capture_options: Vec<(String, String)>,
    audio_devices: Vec<(String, String)>,
    microphones: Vec<(String, String)>,
    builtin_ignore: Vec<&'static str>,
    autostart: bool,
    legacy_autostart: Vec<autostart::LegacyEntry>,
    desktop: String,
    session: String,
    render_node: Option<String>,
    exe: String,
}

#[tauri::command]
fn get_settings(st: St) -> Settings {
    st.settings()
}

#[tauri::command]
fn default_settings() -> Settings {
    Settings::default()
}

/// Saves settings. Returns true when the running replay buffer must restart to apply them.
#[tauri::command]
fn save_settings(app: AppHandle, st: St, settings: Settings) -> Result<bool, String> {
    let old = st.settings();
    let mut settings = settings;
    // Owned by the backend (set when the user registers the shortcut), not the form.
    settings.app.portal_hotkey = old.app.portal_hotkey;
    save_json("settings.json", &settings).map_err(|e| e.to_string())?;
    *st.settings.lock().unwrap() = settings.clone();
    if old.clips_dir != settings.clips_dir {
        allow_media_dirs(&app);
        start_watcher(&app);
        let _ = app.emit("library-changed", ());
    }
    let rec_changed = serde_json::to_value(&old.recorder).ok() != serde_json::to_value(&settings.recorder).ok()
        || old.clips_dir != settings.clips_dir;
    let running = st.recorder.status(&settings.recorder).state == "running";
    emit_status(&app, true);
    Ok(rec_changed && running)
}

#[tauri::command]
async fn system_info() -> SystemInfo {
    tauri::async_runtime::spawn_blocking(|| {
        // re-check, so an install done meanwhile (by Rewind or by hand) is picked up
        let gsr = recorder::refresh_gsr();
        let devices = recorder::audio_devices();
        SystemInfo {
        gsr,
        gsr_setup: gsrsetup::state(),
        ffmpeg: which("ffmpeg").is_some(),
        ffprobe: which("ffprobe").is_some(),
        notify_send: which("notify-send").is_some(),
        capture_options: recorder::capture_options(),
        microphones: recorder::microphones(&devices),
        builtin_ignore: config::BUILTIN_IGNORE.to_vec(),
        audio_devices: devices,
        autostart: autostart::is_enabled(),
        legacy_autostart: autostart::legacy_entries(),
        desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        session: std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),
        render_node: media::render_node(&Default::default()),
        exe: std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    })
    .await
    .unwrap()
}

/// Base URL of the loopback media server; files are at `{base}/f{absolute path}`.
#[tauri::command]
fn media_base(st: St) -> String {
    st.media.base.clone()
}

#[tauri::command]
async fn hotkey_status(app: AppHandle) -> hotkey::HotkeyStatus {
    app.state::<AppState>().hotkey.status().await
}

/// "Set shortcut…": registers the shortcut (the desktop shows its dialog the first time)
/// and, if no key got assigned, opens the desktop's dialog to pick one.
#[tauri::command]
async fn hotkey_setup(app: AppHandle) -> Result<hotkey::HotkeyStatus, String> {
    let st = app.state::<AppState>();
    let trigger = start_hotkey(&app).await?;
    {
        let mut s = st.settings.lock().unwrap();
        s.app.portal_hotkey = true;
        let _ = save_json("settings.json", &*s);
    }
    if trigger.is_none() {
        // Ask the desktop to let the user pick a key (portal v2). Not fatal if unsupported.
        if st.hotkey.configure().await.is_ok() {
            st.hotkey.refresh().await;
        }
    }
    Ok(st.hotkey.status().await)
}

#[tauri::command]
async fn hotkey_configure(app: AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    if st.hotkey.status().await.active {
        st.hotkey.configure().await
    } else {
        hotkey_setup(app.clone()).await.map(|_| ())
    }
}

#[tauri::command]
fn open_shortcut_settings() -> Result<(), String> {
    hotkey::open_desktop_settings()
}

#[tauri::command]
fn test_sound(app: AppHandle) {
    play_sound(&app, true);
}

#[tauri::command]
fn set_autostart(on: bool) -> Result<bool, String> {
    autostart::set_enabled(on)?;
    Ok(autostart::is_enabled())
}

#[tauri::command]
fn disable_legacy_autostart(file: String) -> Result<(), String> {
    autostart::disable_legacy(&file)
}

// ---------------------------------------------------------------- commands: recorder

#[tauri::command]
fn recorder_status(st: St) -> RecorderStatus {
    st.recorder.status(&st.settings().recorder)
}

#[tauri::command]
async fn recorder_start(app: AppHandle) -> Result<(), String> {
    app.state::<AppState>().restarts.store(0, Ordering::SeqCst);
    start_recorder(&app)
}

#[tauri::command]
async fn recorder_stop(app: AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    st.recorder.stop();
    emit_status(&app, true);
    Ok(())
}

#[tauri::command]
async fn recorder_restart(app: AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    st.recorder.stop();
    st.restarts.store(0, Ordering::SeqCst);
    start_recorder(&app)
}

/// Stops a recorder started elsewhere (old script, gsr-ui...) and starts ours.
#[tauri::command]
async fn recorder_take_over(app: AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    st.recorder.stop_external();
    start_recorder(&app)
}

#[derive(Serialize, Clone)]
struct InstallProgress {
    line: String,
}

/// One-click install of the GPU Screen Recorder Flatpak from Flathub, streaming
/// flatpak's output as `gsr-install` events.
#[tauri::command]
async fn install_gsr_flatpak(app: AppHandle) -> Result<(), String> {
    let h = app.clone();
    let r = tauri::async_runtime::spawn_blocking(move || {
        gsrsetup::install_flatpak(&mut |line| {
            let _ = h.emit("gsr-install", InstallProgress { line: line.to_string() });
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    recorder::refresh_gsr();
    emit_status(&app, true);
    r
}

/// Grants the Flatpak's screen-capture helper its permission (one password prompt).
#[tauri::command]
async fn setup_gsr_capture() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(gsrsetup::setup_capture).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn recorder_save(app: AppHandle) -> Result<(), String> {
    do_save(&app)
}

// ---------------------------------------------------------------- commands: detection

#[tauri::command]
fn current_game(st: St) -> Option<Detected> {
    st.current_game.lock().unwrap().clone()
}

#[tauri::command]
async fn detect_now(app: AppHandle) -> Option<Detected> {
    let st = app.state::<AppState>();
    let d = st.detector.tick(&st.settings().detection);
    *st.current_game.lock().unwrap() = d.clone();
    d
}

/// "Not a game": ignores what's detected right now. Steam apps are ignored by name, Wine
/// programs by executable. Returns the user's ignore list.
#[tauri::command]
async fn ignore_detected(app: AppHandle) -> Result<Vec<String>, String> {
    let st = app.state::<AppState>();
    let cur = st.current_game.lock().unwrap().clone().ok_or("Nothing is detected right now")?;
    let entry = match cur.source.as_str() {
        "steam" => cur.game.clone(),
        "wine" => cur.process.to_lowercase(),
        _ => return Err("This was matched by one of your rules; remove the rule instead".into()),
    };
    let list = {
        let mut s = st.settings.lock().unwrap();
        if !s.detection.ignore.iter().any(|i| i.eq_ignore_ascii_case(&entry)) {
            s.detection.ignore.push(entry);
        }
        let _ = save_json("settings.json", &*s);
        s.detection.ignore.clone()
    };
    let d = st.detector.tick(&st.settings().detection);
    *st.current_game.lock().unwrap() = d.clone();
    let _ = app.emit("game-detected", &d);
    let _ = app.emit("settings-changed", ());
    Ok(list)
}

#[tauri::command]
async fn list_processes() -> Vec<games::ProcInfo> {
    tauri::async_runtime::spawn_blocking(games::list_processes).await.unwrap_or_default()
}

// ---------------------------------------------------------------- commands: library

#[tauri::command]
async fn library_scan(app: AppHandle) -> library::LibraryView {
    let st = app.state::<AppState>();
    let root = st.root();
    let view = st.library.scan(&root);
    // Probe missing durations in the background, streaming results to the UI.
    let missing: Vec<(PathBuf, u64, i64)> = view
        .clips
        .iter()
        .filter(|c| c.duration.is_none())
        .map(|c| (PathBuf::from(&c.path), c.size, c.mtime))
        .collect();
    if !missing.is_empty() && !st.probing.swap(true, Ordering::SeqCst) {
        let h = app.clone();
        std::thread::spawn(move || {
            let queue = Arc::new(Mutex::new(missing));
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    let q = queue.clone();
                    let h = h.clone();
                    let root = root.clone();
                    std::thread::spawn(move || {
                        let mut batch = serde_json::Map::new();
                        loop {
                            let item = q.lock().unwrap().pop();
                            let Some((p, size, mtime)) = item else { break };
                            if let Some(d) = media::duration(&p) {
                                h.state::<AppState>().library.set_duration(&root, &p, size, mtime, d);
                                batch.insert(p.to_string_lossy().into_owned(), d.into());
                            }
                            if batch.len() >= 8 {
                                let _ = h.emit("durations", std::mem::take(&mut batch));
                            }
                        }
                        if !batch.is_empty() {
                            let _ = h.emit("durations", batch);
                        }
                    })
                })
                .collect();
            for w in workers {
                let _ = w.join();
            }
            let st = h.state::<AppState>();
            st.library.flush();
            st.probing.store(false, Ordering::SeqCst);
        });
    }
    view
}

#[tauri::command]
async fn thumbnail(st: St<'_>, path: String, duration: Option<f64>) -> Result<String, String> {
    let _permit = st.thumb_sem.clone().acquire_owned().await.map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || media::thumbnail(Path::new(&path), duration))
        .await
        .map_err(|e| e.to_string())?
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
async fn filmstrip(path: String, duration: f64, count: usize) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || media::filmstrip(Path::new(&path), duration, count.clamp(4, 40)))
        .await
        .map_err(|e| e.to_string())?
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
async fn probe(path: String) -> Result<media::ProbeInfo, String> {
    tauri::async_runtime::spawn_blocking(move || media::probe(Path::new(&path))).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn keyframes(path: String) -> Vec<f64> {
    tauri::async_runtime::spawn_blocking(move || media::keyframes(Path::new(&path))).await.unwrap_or_default()
}

#[tauri::command]
fn move_clips(app: AppHandle, st: St, paths: Vec<String>, category: Option<String>) -> Result<Vec<String>, String> {
    let root = st.root();
    let mut out = vec![];
    for p in paths {
        let np = st.library.move_clip(&root, Path::new(&p), category.as_deref())?;
        if let Some(c) = &category {
            st.library.update(&root, &np, |m| {
                m.game.get_or_insert_with(|| c.clone());
            });
        }
        out.push(np.to_string_lossy().into_owned());
    }
    let _ = app.emit("library-changed", ());
    Ok(out)
}

#[tauri::command]
fn rename_clip(app: AppHandle, st: St, path: String, name: String) -> Result<String, String> {
    let p = st.library.rename_clip(&st.root(), Path::new(&path), &name)?;
    let _ = app.emit("library-changed", ());
    Ok(p.to_string_lossy().into_owned())
}

#[tauri::command]
fn trash_clips(app: AppHandle, st: St, paths: Vec<String>) -> Result<(), String> {
    let root = st.root();
    for p in paths {
        st.library.trash(&root, Path::new(&p))?;
    }
    let _ = app.emit("library-changed", ());
    Ok(())
}

#[tauri::command]
fn set_trimmed(app: AppHandle, st: St, paths: Vec<String>, trimmed: bool) {
    let root = st.root();
    for p in paths {
        st.library.update(&root, Path::new(&p), |m| m.trimmed = trimmed);
    }
    let _ = app.emit("library-changed", ());
}

#[tauri::command]
fn create_category(app: AppHandle, st: St, name: String) -> Result<(), String> {
    st.library.create_category(&st.root(), &name)?;
    let _ = app.emit("library-changed", ());
    Ok(())
}

#[tauri::command]
fn rename_category(app: AppHandle, st: St, old: String, name: String) -> Result<(), String> {
    st.library.rename_category(&st.root(), &old, &name)?;
    let _ = app.emit("library-changed", ());
    Ok(())
}

#[tauri::command]
fn delete_category(app: AppHandle, st: St, name: String) -> Result<(), String> {
    let r = st.library.delete_category(&st.root(), &name);
    let _ = app.emit("library-changed", ());
    r
}

/// Reveals a file in the file manager (FileManager1 D-Bus, works with Dolphin, Nautilus,
/// Nemo, Thunar, Caja, PCManFM...), falling back to opening its folder.
#[tauri::command]
fn show_in_folder(path: String) {
    let uri = format!("file://{}", path.replace('%', "%25").replace(' ', "%20").replace('#', "%23"));
    let ok = which("dbus-send")
        .and_then(|_| {
            std::process::Command::new("dbus-send")
                .args([
                    "--session", "--print-reply", "--dest=org.freedesktop.FileManager1",
                    "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems",
                    &format!("array:string:{uri}"), "string:",
                ])
                .output()
                .ok()
        })
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        if let Some(dir) = Path::new(&path).parent() {
            let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
        }
    }
}

#[tauri::command]
fn open_external(path: String) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

// ---------------------------------------------------------------- commands: trim

#[tauri::command]
async fn trim_clip(app: AppHandle, job: media::TrimJob) -> Result<String, String> {
    let h = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let st = h.state::<AppState>();
        let s = st.settings();
        let root = st.root();
        let src = PathBuf::from(&job.path);
        let src_meta = st.library.meta(&root, &src);
        let id = job.path.clone();
        let out = media::trim(&job, &s.trim, |p| {
            let _ = h.emit("trim-progress", serde_json::json!({ "path": id, "progress": p }));
        })?;
        st.library.update(&root, &out, |m| {
            m.is_trim = true;
            m.game = src_meta.game.clone();
        });
        if job.after_trim == "trash" {
            st.library.trash(&root, &src)?;
        } else {
            st.library.update(&root, &src, |m| m.trimmed = true);
        }
        let _ = h.emit("library-changed", ());
        Ok(out.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------- main

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |f: &str| args.iter().any(|a| a == f);

    if has("--help") || has("-h") {
        println!(
            "Rewind — replay buffer & clip library for gpu-screen-recorder\n\n\
             usage: gsr-rewind [--background] [--save]\n\n\
             \x20 --background   start in the tray without opening the window (used at login)\n\
             \x20 --save         save the replay buffer (bind this to a hotkey in your desktop settings)\n"
        );
        return;
    }
    // `gsr-rewind --save` must be instant and work from any DE hotkey: signal the recorder
    // directly; the running Rewind picks the new file up through its folder watcher.
    if has("--save") {
        match Recorder::new().save() {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1)
            }
        }
    }
    let background = has("--background");

    // Must happen before GTK starts.
    gtk::glib::set_prgname(Some(hotkey::APP_ID));

    // WebKitGTK's DMA-BUF renderer misbehaves on some NVIDIA/older Mesa setups.
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() && Path::new("/proc/driver/nvidia").exists() {
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }

    let _ = std::fs::write(config::cache_dir().join("icon.png"), ICON_PNG);
    let _ = std::fs::write(config::cache_dir().join("save.wav"), SAVE_WAV);
    autostart::refresh();

    let settings: Settings = config::load_settings();
    let _ = save_json("settings.json", &settings); // write defaults on first run
    let state = AppState {
        settings: Mutex::new(settings),
        recorder: Recorder::new(),
        detector: Detector::new(),
        library: Library::new(),
        current_game: Mutex::new(None),
        thumb_sem: Arc::new(tokio::sync::Semaphore::new(4)),
        probing: Arc::new(AtomicBool::new(false)),
        watcher: Mutex::new(None),
        tray_toggle: Mutex::new(None),
        last_status: Mutex::new(None),
        restarts: AtomicU32::new(0),
        hotkey: hotkey::Hotkey::default(),
        media: mediaserver::MediaServer::start().expect("could not start the local media server"),
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if argv.iter().any(|a| a == "--save") {
                let _ = do_save(app);
            } else if !argv.iter().any(|a| a == "--background") {
                show_main(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(move |app| {
            let h = app.handle().clone();

            // tray
            let show = MenuItem::with_id(app, "show", "Open Rewind", true, None::<&str>)?;
            let save = MenuItem::with_id(app, "save", "Save replay", true, None::<&str>)?;
            let toggle = MenuItem::with_id(app, "toggle", "Start replay buffer", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&show, &save, &toggle, &sep, &quit])?;
            *app.state::<AppState>().tray_toggle.lock().unwrap() = Some(toggle);
            TrayIconBuilder::with_id("main")
                .icon(tauri::image::Image::from_bytes(ICON_PNG)?)
                .tooltip("Rewind")
                .menu(&menu)
                .on_menu_event(|app, ev| match ev.id.as_ref() {
                    "show" => show_main(app),
                    "save" => {
                        if let Err(e) = do_save(app) {
                            notify_user(app, "Rewind", &e);
                        }
                    }
                    "toggle" => {
                        let app = app.clone();
                        std::thread::spawn(move || {
                            let st = app.state::<AppState>();
                            let r = match st.recorder.status(&st.settings().recorder).state.as_str() {
                                "running" => {
                                    st.recorder.stop();
                                    emit_status(&app, true);
                                    Ok(())
                                }
                                "external" => {
                                    st.recorder.stop_external();
                                    start_recorder(&app)
                                }
                                _ => start_recorder(&app),
                            };
                            if let Err(e) = r {
                                notify_user(&app, "Rewind", &e);
                            }
                        });
                    }
                    "quit" => {
                        app.state::<AppState>().recorder.stop();
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            allow_media_dirs(&h);
            start_watcher(&h);
            spawn_loops(&h);

            let st = h.state::<AppState>();
            if st.settings().app.portal_hotkey {
                let h3 = h.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = start_hotkey(&h3).await {
                        eprintln!("global shortcut: {e}");
                    }
                });
            }
            if st.settings().recorder.auto_start {
                let h2 = h.clone();
                std::thread::spawn(move || {
                    if let Err(e) = start_recorder(&h2) {
                        eprintln!("autostart recorder: {e}");
                    }
                });
            }
            if !background {
                show_main(&h);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                if app.state::<AppState>().settings().app.close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    app.state::<AppState>().recorder.stop();
                    app.exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_settings, default_settings, save_settings, system_info, media_base, hotkey_status, hotkey_setup, hotkey_configure, open_shortcut_settings, test_sound, set_autostart, disable_legacy_autostart,
            recorder_status, recorder_start, recorder_stop, recorder_restart, recorder_take_over, recorder_save, install_gsr_flatpak, setup_gsr_capture,
            current_game, detect_now, ignore_detected, list_processes,
            library_scan, thumbnail, filmstrip, probe, keyframes, move_clips, rename_clip, trash_clips,
            set_trimmed, create_category, rename_category, delete_category, show_in_folder, open_external,
            trim_clip,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Rewind")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<AppState>().recorder.stop();
            }
        });
}
