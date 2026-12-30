//! Getting gpu-screen-recorder onto the system: detection, distro hints, the
//! one-click Flathub install and the Flatpak's one-time screen-capture permission.

use crate::config::which;
use crate::recorder::FLATPAK_ID;
use serde::Serialize;
use std::io::Read;
use std::process::{Command, Stdio};

const FLATHUB_REPO: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";

/// The Flatpak's KMS helper hard-codes this system-installation path, so monitor capture
/// (without the portal) only works when the Flatpak is installed system-wide.
const KMS_PROXY: &str =
    "/var/lib/flatpak/app/com.dec05eba.gpu_screen_recorder/current/active/files/bin/kms-server-proxy";

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GsrSetup {
    /// native | flatpak | none
    pub source: String,
    /// "system" or "user" when source is flatpak.
    pub flatpak_scope: Option<String>,
    /// The flatpak CLI is available.
    pub flatpak_cli: bool,
    /// Flatpak only: monitor capture works without a password prompt.
    pub capture_ready: Option<bool>,
    pub distro: String,
    /// The distro's own package, when it has one (preferred over the Flatpak).
    pub native_cmd: Option<String>,
    /// How to install the flatpak CLI, when it is missing.
    pub flatpak_install_cmd: Option<String>,
}

/// ID, ID_LIKE and PRETTY_NAME from /etc/os-release.
fn os_release() -> (Vec<String>, String) {
    let text = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    let mut ids = vec![];
    let mut name = String::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim().trim_matches('"');
        match k {
            "ID" | "ID_LIKE" => ids.extend(v.split_whitespace().map(|s| s.to_lowercase())),
            "PRETTY_NAME" => name = v.to_string(),
            _ => {}
        }
    }
    (ids, name)
}

fn hints(ids: &[String]) -> (Option<String>, Option<String>) {
    let is = |names: &[&str]| ids.iter().any(|i| names.contains(&i.as_str()));
    if is(&["arch"]) {
        // Arch and derivatives (Manjaro, EndeavourOS, CachyOS...) ship it in [extra].
        return (Some("sudo pacman -S gpu-screen-recorder".into()), Some("sudo pacman -S flatpak".into()));
    }
    let flatpak = if is(&["debian", "ubuntu"]) {
        Some("sudo apt install flatpak")
    } else if is(&["fedora", "rhel", "centos"]) {
        Some("sudo dnf install flatpak")
    } else if is(&["opensuse", "suse", "opensuse-tumbleweed", "opensuse-leap"]) {
        Some("sudo zypper install flatpak")
    } else if is(&["gentoo"]) {
        Some("sudo emerge --ask sys-apps/flatpak")
    } else if is(&["void"]) {
        Some("sudo xbps-install -S flatpak")
    } else if is(&["alpine"]) {
        Some("doas apk add flatpak")
    } else {
        None
    };
    (None, flatpak.map(String::from))
}

fn quiet(cmd: &mut Command) -> bool {
    cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

/// Which installation holds the gpu-screen-recorder Flatpak, if any.
pub fn flatpak_scope() -> Option<&'static str> {
    which("flatpak")?;
    ["system", "user"]
        .into_iter()
        .find(|scope| quiet(Command::new("flatpak").args(["info", &format!("--{scope}"), FLATPAK_ID])))
}

/// Whether the Flatpak's KMS helper already has its permission (no password prompt).
pub fn capture_ready() -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::Path::new(KMS_PROXY).exists() && quiet(Command::new(KMS_PROXY).args(["is-setup", &home]))
}

pub fn state() -> GsrSetup {
    let (ids, name) = os_release();
    let (native_cmd, flatpak_install_cmd) = hints(&ids);
    let flatpak_cli = which("flatpak").is_some();
    let native = which("gpu-screen-recorder").is_some();
    let scope = if native { None } else { flatpak_scope() };
    GsrSetup {
        source: if native { "native" } else if scope.is_some() { "flatpak" } else { "none" }.into(),
        capture_ready: (scope == Some("system")).then(capture_ready),
        flatpak_scope: scope.map(String::from),
        flatpak_cli,
        distro: name,
        native_cmd,
        flatpak_install_cmd: if flatpak_cli { None } else { flatpak_install_cmd },
    }
}

/// Runs a command, calling `line` with each progress line (flatpak redraws with \r).
fn run_streaming(cmd: &mut Command, line: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not run flatpak: {e}"))?;
    let mut stderr = child.stderr.take().unwrap();
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let mut out = child.stdout.take().unwrap();
    let mut buf = [0u8; 4096];
    let mut pending = Vec::new();
    while let Ok(n) = out.read(&mut buf) {
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                let s = String::from_utf8_lossy(&pending).trim().to_string();
                if !s.is_empty() {
                    line(&s);
                }
                pending.clear();
            } else {
                pending.push(b);
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_reader.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        Err(if last.is_empty() { format!("flatpak exited with {status}") } else { last.to_string() })
    }
}

/// Installs the Flatpak system-wide from Flathub (the desktop's polkit agent asks for
/// the password if the distro requires one).
pub fn install_flatpak(progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    which("flatpak").ok_or("Flatpak is not installed")?;
    progress("Adding Flathub…");
    run_streaming(
        Command::new("flatpak").args(["remote-add", "--system", "--if-not-exists", "flathub", FLATHUB_REPO]),
        progress,
    )?;
    progress("Installing GPU Screen Recorder from Flathub…");
    run_streaming(
        Command::new("flatpak").args(["install", "--system", "-y", "--noninteractive", "flathub", FLATPAK_ID]),
        progress,
    )
}

/// Gives the Flatpak's KMS helper its permission once (one password prompt), so the
/// recorder can capture monitors without asking again.
pub fn setup_capture() -> Result<(), String> {
    if !std::path::Path::new(KMS_PROXY).exists() {
        return Err("The GPU Screen Recorder Flatpak is not installed system-wide".into());
    }
    let home = std::env::var("HOME").map_err(|_| "HOME is not set")?;
    let out = Command::new(KMS_PROXY)
        .args(["setup-gsr-ui", &home])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if capture_ready() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    Err(if last.is_empty() { "Permission was not granted".into() } else { last })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distro_hints() {
        let v = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        assert_eq!(hints(&v("cachyos arch")).0.as_deref(), Some("sudo pacman -S gpu-screen-recorder"));
        assert_eq!(hints(&v("ubuntu debian")), (None, Some("sudo apt install flatpak".into())));
        assert_eq!(hints(&v("linuxmint ubuntu debian")).1.as_deref(), Some("sudo apt install flatpak"));
        assert_eq!(hints(&v("fedora")).1.as_deref(), Some("sudo dnf install flatpak"));
        assert_eq!(hints(&v("opensuse-tumbleweed opensuse suse")).1.as_deref(), Some("sudo zypper install flatpak"));
        assert_eq!(hints(&v("nixos")), (None, None));
    }
}
