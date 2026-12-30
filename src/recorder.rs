//! Owns the gpu-screen-recorder replay-buffer process.

use crate::config::{RecorderSettings, which};
use serde::Serialize;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStatus {
    /// stopped | running | external | missing
    pub state: String,
    pub pid: Option<u32>,
    pub replay_seconds: u32,
    pub error: Option<String>,
}

pub struct Recorder {
    child: Mutex<Option<Child>>,
    last_error: Mutex<Option<String>>,
    /// Set while we intentionally stop the process, so the supervisor doesn't report a crash.
    stopping: Mutex<bool>,
}

/// PIDs of every gpu-screen-recorder process of this user (ours or not).
pub fn find_gsr_pids() -> Vec<u32> {
    let uid = unsafe { libc::getuid() };
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        use std::os::unix::fs::MetadataExt;
        if e.metadata().map(|m| m.uid() != uid).unwrap_or(true) {
            continue;
        }
        let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
        let arg0 = cmd.split(|b| *b == 0).next().unwrap_or_default();
        let arg0 = String::from_utf8_lossy(arg0);
        if arg0.rsplit('/').next() == Some("gpu-screen-recorder") {
            out.push(pid);
        }
    }
    out
}

pub const FLATPAK_ID: &str = "com.dec05eba.gpu_screen_recorder";

/// How to run gpu-screen-recorder: the native binary on PATH, or the Flatpak
/// (common on Ubuntu/Fedora/immutable distros) as a fallback.
pub fn gsr_command() -> Option<Command> {
    if which("gpu-screen-recorder").is_some() {
        return Some(Command::new("gpu-screen-recorder"));
    }
    if crate::gsrsetup::flatpak_scope().is_some() {
        let mut c = Command::new("flatpak");
        c.args(["run", "--command=gpu-screen-recorder", FLATPAK_ID]);
        return Some(c);
    }
    None
}

static AVAIL: Mutex<Option<bool>> = Mutex::new(None);

pub fn gsr_available() -> bool {
    if let Some(a) = *AVAIL.lock().unwrap() {
        return a;
    }
    refresh_gsr()
}

/// Looks for gpu-screen-recorder again (after an install).
pub fn refresh_gsr() -> bool {
    let a = gsr_command().is_some();
    *AVAIL.lock().unwrap() = Some(a);
    a
}

/// Parent pid from /proc/<pid>/stat (the field after the parenthesised comm).
fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// Recorder processes started under `root` (the Flatpak's recorder runs inside
/// `flatpak run` -> bwrap, so it is a descendant, not our direct child).
fn gsr_descendants(root: u32) -> Vec<u32> {
    find_gsr_pids()
        .into_iter()
        .filter(|&pid| {
            let mut p = pid;
            for _ in 0..16 {
                match parent_pid(p) {
                    Some(pp) if pp == root => return true,
                    Some(pp) if pp > 1 => p = pp,
                    _ => return false,
                }
            }
            false
        })
        .collect()
}

fn signal(pid: u32, sig: i32) -> bool {
    unsafe { libc::kill(pid as i32, sig) == 0 }
}

/// Lists monitors etc. from `gpu-screen-recorder --list-capture-options`.
pub fn capture_options() -> Vec<(String, String)> {
    let Some(mut cmd) = gsr_command() else { return vec![] };
    let Ok(out) = cmd.arg("--list-capture-options").output() else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| match l.split_once('|') {
            Some((id, res)) => (id.to_string(), format!("{id} ({res})")),
            None => (l.to_string(), l.to_string()),
        })
        .collect()
}

pub fn audio_devices() -> Vec<(String, String)> {
    let Some(mut cmd) = gsr_command() else { return vec![] };
    let Ok(out) = cmd.arg("--list-audio-devices").output() else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('|').map(|(a, b)| (a.to_string(), b.to_string())))
        .collect()
}

fn first_monitor() -> String {
    capture_options()
        .into_iter()
        .map(|(id, _)| id)
        .find(|id| !matches!(id.as_str(), "region" | "portal" | "focused" | "screen"))
        .unwrap_or_else(|| "portal".into())
}

/// Microphones: input devices, without monitors of outputs and the "default" aliases.
pub fn microphones(devices: &[(String, String)]) -> Vec<(String, String)> {
    devices
        .iter()
        .filter(|(id, _)| !id.ends_with(".monitor") && id != "default_output" && id != "default_input")
        .cloned()
        .collect()
}

/// The -a arguments: desktop and/or mic, mixed into one track or as separate tracks.
/// A mic that is no longer connected falls back to the default mic, so the replay
/// buffer still starts at login.
pub fn audio_sources(s: &RecorderSettings, devices: &[(String, String)]) -> Vec<String> {
    let mut src: Vec<String> = vec![];
    if s.desktop_audio {
        src.push("default_output".into());
    }
    let mic = s.microphone.trim();
    if !mic.is_empty() {
        let known = mic == "default_input" || devices.is_empty() || devices.iter().any(|(id, _)| id == mic);
        src.push(if known { mic.to_string() } else { "default_input".into() });
    }
    if s.separate_tracks || src.len() < 2 { src } else { vec![src.join("|")] }
}

pub fn build_args(s: &RecorderSettings, out_dir: &str) -> Vec<String> {
    let target = if s.capture_target.trim().is_empty() { first_monitor() } else { s.capture_target.clone() };
    let mut a: Vec<String> = vec![
        "-w".into(), target,
        "-f".into(), s.fps.to_string(),
        "-r".into(), s.replay_seconds.to_string(),
        "-c".into(), s.container.clone(),
        "-q".into(), s.quality.clone(),
        "-cursor".into(), if s.cursor { "yes" } else { "no" }.into(),
        "-replay-storage".into(), s.replay_storage.clone(),
        "-v".into(), "no".into(),
    ];
    if s.codec != "auto" {
        a.extend(["-k".into(), s.codec.clone()]);
    }
    let audio = audio_sources(s, &audio_devices());
    if !audio.is_empty() {
        a.extend(["-ac".into(), s.audio_codec.clone()]);
    }
    for dev in audio {
        a.extend(["-a".into(), dev]);
    }
    if s.capture_target == "portal" {
        a.extend(["-restore-portal-session".into(), "yes".into()]);
    }
    a.extend(s.extra_args.split_whitespace().map(String::from));
    a.extend(["-o".into(), out_dir.to_string()]);
    a
}

impl Recorder {
    pub fn new() -> Self {
        Self { child: Mutex::new(None), last_error: Mutex::new(None), stopping: Mutex::new(false) }
    }

    pub fn status(&self, s: &RecorderSettings) -> RecorderStatus {
        let mut st = RecorderStatus {
            state: "stopped".into(),
            pid: None,
            replay_seconds: s.replay_seconds,
            error: self.last_error.lock().unwrap().clone(),
        };
        if !gsr_available() {
            st.state = "missing".into();
            st.error = Some("gpu-screen-recorder is not installed (not on PATH, no Flatpak)".into());
            return st;
        }
        if let Some(c) = self.child.lock().unwrap().as_ref() {
            st.state = "running".into();
            st.pid = Some(c.id());
            st.error = None;
            return st;
        }
        if let Some(pid) = find_gsr_pids().first() {
            st.state = "external".into();
            st.pid = Some(*pid);
        }
        st
    }

    pub fn start(&self, s: &RecorderSettings, out_dir: &str) -> Result<(), String> {
        let mut guard = self.child.lock().unwrap();
        if guard.is_some() {
            return Ok(());
        }
        if !find_gsr_pids().is_empty() {
            return Err("Another gpu-screen-recorder is already running. Stop it first (Take over).".into());
        }
        std::fs::create_dir_all(out_dir).map_err(|e| format!("Cannot create clips folder: {e}"))?;
        let args = build_args(s, out_dir);
        let log = crate::config::cache_dir().join("gpu-screen-recorder.log");
        let logf = std::fs::File::create(&log).map_err(|e| e.to_string())?;
        let mut cmd = gsr_command().ok_or("gpu-screen-recorder is not installed")?;
        let child = cmd
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(logf)
            .spawn()
            .map_err(|e| format!("Failed to start gpu-screen-recorder: {e}"))?;
        *self.last_error.lock().unwrap() = None;
        *self.stopping.lock().unwrap() = false;
        *guard = Some(child);
        Ok(())
    }

    /// Polls the owned child; returns Some(error) when it died on its own.
    pub fn reap(&self) -> Option<String> {
        let mut guard = self.child.lock().unwrap();
        let c = guard.as_mut()?;
        match c.try_wait() {
            Ok(Some(code)) => {
                *guard = None;
                if *self.stopping.lock().unwrap() {
                    return None;
                }
                let log = std::fs::read_to_string(crate::config::cache_dir().join("gpu-screen-recorder.log"))
                    .unwrap_or_default();
                let tail: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).rev().take(3).collect();
                let msg = format!(
                    "gpu-screen-recorder exited ({code}). {}",
                    tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
                );
                *self.last_error.lock().unwrap() = Some(msg.clone());
                Some(msg)
            }
            _ => None,
        }
    }

    pub fn stop(&self) {
        *self.stopping.lock().unwrap() = true;
        let child = self.child.lock().unwrap().take();
        if let Some(mut c) = child {
            signal(c.id(), libc::SIGINT);
            // With the Flatpak, our child is the `flatpak run` wrapper; signal the real
            // recorder inside it too, and only that one.
            for pid in gsr_descendants(c.id()) {
                signal(pid, libc::SIGINT);
            }
            for _ in 0..50 {
                if let Ok(Some(_)) = c.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Stops any gpu-screen-recorder that isn't ours (e.g. an old autostart script).
    pub fn stop_external(&self) {
        let own: Vec<u32> = match self.child.lock().unwrap().as_ref() {
            Some(c) => std::iter::once(c.id()).chain(gsr_descendants(c.id())).collect(),
            None => vec![],
        };
        for pid in find_gsr_pids() {
            if !own.contains(&pid) {
                signal(pid, libc::SIGINT);
            }
        }
        for _ in 0..50 {
            if find_gsr_pids().iter().all(|p| own.contains(p)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Saves the replay buffer (SIGUSR1) on every recorder instance.
    pub fn save(&self) -> Result<(), String> {
        let pids = find_gsr_pids();
        if pids.is_empty() {
            return Err("Replay buffer is not running".into());
        }
        for pid in pids {
            signal(pid, libc::SIGUSR1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rs(desktop: bool, mic: &str, separate: bool) -> RecorderSettings {
        RecorderSettings { desktop_audio: desktop, microphone: mic.into(), separate_tracks: separate, ..Default::default() }
    }

    #[test]
    fn audio() {
        let devs = vec![
            ("default_output".to_string(), "Default output".to_string()),
            ("default_input".to_string(), "Default input".to_string()),
            ("hs.monitor".to_string(), "Monitor of Headset".to_string()),
            ("usb-mic".to_string(), "USB Mic".to_string()),
        ];
        assert_eq!(microphones(&devs), vec![("usb-mic".to_string(), "USB Mic".to_string())]);
        assert_eq!(audio_sources(&rs(true, "default_input", false), &devs), vec!["default_output|default_input"]);
        assert_eq!(audio_sources(&rs(true, "usb-mic", true), &devs), vec!["default_output", "usb-mic"]);
        assert_eq!(audio_sources(&rs(false, "usb-mic", false), &devs), vec!["usb-mic"]);
        assert_eq!(audio_sources(&rs(true, "", false), &devs), vec!["default_output"]);
        assert!(audio_sources(&rs(false, "", false), &devs).is_empty());
        // unplugged mic -> default mic
        assert_eq!(audio_sources(&rs(true, "gone-mic", false), &devs), vec!["default_output|default_input"]);
    }

    #[test]
    fn ppid() {
        let me = std::process::id();
        assert_eq!(parent_pid(me), Some(unsafe { libc::getppid() } as u32));
    }

    #[test]
    fn descendants_only() {
        // wrapper -> subshell -> process named gpu-screen-recorder, like flatpak run -> bwrap -> gsr
        let mut wrapper = Command::new("bash")
            .args(["-c", "(exec -a gpu-screen-recorder sleep 30) & wait"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let ours = gsr_descendants(wrapper.id());
        let all = find_gsr_pids();
        let _ = wrapper.kill();
        for pid in &ours {
            signal(*pid, libc::SIGKILL);
        }
        let _ = wrapper.wait();
        assert_eq!(ours.len(), 1, "ours={ours:?} all={all:?}");
        // it is one of the recorders find_gsr_pids sees; any others (e.g. one the user runs) are left alone
        assert!(all.contains(&ours[0]));
        eprintln!("recorders seen: {}, ours: {}", all.len(), ours.len());
    }
}
