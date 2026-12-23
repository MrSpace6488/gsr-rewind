//! Global "save replay" shortcut through the XDG GlobalShortcuts portal.
//!
//! Wayland apps can't grab keys themselves; instead they register an action with the
//! desktop (KDE Plasma 6, GNOME 48+, Hyprland, ...) and the desktop shows its own dialog
//! to pick the key. Pressing it sends us an `Activated` signal.
//!
//! Where the portal isn't available, the UI falls back to opening the desktop's own
//! shortcut settings, so the user can bind `gsr-rewind --save` as a command.

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut};
use ashpd::desktop::Session;
use futures_util::StreamExt;
use serde::Serialize;
use std::sync::Mutex;

/// Must match the installed desktop file (io.github.gsrrewind.desktop) so the desktop
/// can show our name/icon and remember the shortcut.
pub const APP_ID: &str = "io.github.gsrrewind";
pub const SHORTCUT_ID: &str = "save-replay";

struct Active {
    gs: GlobalShortcuts,
    session: Session<GlobalShortcuts>,
}

#[derive(Default)]
pub struct Hotkey {
    active: tokio::sync::Mutex<Option<Active>>,
    trigger: Mutex<Option<String>>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyStatus {
    /// The desktop supports the GlobalShortcuts portal.
    pub portal: bool,
    /// Portal version (2+ can open the desktop's configure dialog).
    pub version: u32,
    /// We hold a live shortcut session.
    pub active: bool,
    /// Human-readable key from the desktop, e.g. "F8" or "Ctrl+Shift+R".
    pub trigger: Option<String>,
    /// The desktop has a shortcut settings app we know how to open.
    pub settings_app: bool,
    /// For tiling WMs without a settings app: a config line to add.
    pub config_hint: Option<String>,
}

fn trigger_of(shortcuts: &[Shortcut]) -> Option<String> {
    shortcuts
        .iter()
        .find(|s| s.id() == SHORTCUT_ID)
        .map(|s| s.trigger_description().trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Version of the GlobalShortcuts portal, 0 if missing.
pub async fn portal_version() -> u32 {
    match GlobalShortcuts::new().await {
        Ok(gs) => gs.version(),
        Err(_) => 0,
    }
}

impl Hotkey {
    pub fn trigger(&self) -> Option<String> {
        self.trigger.lock().unwrap().clone()
    }

    pub async fn status(&self) -> HotkeyStatus {
        let version = portal_version().await;
        let (settings_app, config_hint) = desktop_settings();
        HotkeyStatus {
            portal: version > 0,
            version,
            active: self.active.lock().await.is_some(),
            trigger: self.trigger(),
            settings_app: settings_app.is_some(),
            config_hint,
        }
    }

    /// Opens a portal session and binds the shortcut. The first time, the desktop asks
    /// the user to confirm or pick a key; afterwards it binds silently.
    /// `on_press` runs whenever the shortcut is pressed; `on_change` when the key changes.
    pub async fn start<F, C>(&self, on_press: F, on_change: C) -> Result<Option<String>, String>
    where
        F: Fn() + Send + Sync + 'static,
        C: Fn(Option<String>) + Send + Sync + 'static,
    {
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Ok(self.trigger());
        }
        let conn = ashpd::zbus::Connection::session().await.map_err(|e| format!("D-Bus: {e}"))?;
        // Host (non-Flatpak) apps must tell the portal who they are, before any other call.
        if let Ok(id) = ashpd::AppID::try_from(APP_ID) {
            if let Err(e) = ashpd::register_host_app_with_connection(conn.clone(), id).await {
                eprintln!("portal app registration: {e} (continuing)");
            }
        }
        let gs = GlobalShortcuts::with_connection(conn).await.map_err(portal_err)?;
        if gs.version() == 0 {
            return Err("Your desktop doesn't support global shortcuts through the portal".into());
        }
        let session = gs.create_session(Default::default()).await.map_err(portal_err)?;
        let shortcut = NewShortcut::new(SHORTCUT_ID, "Save replay");
        let bound = gs
            .bind_shortcuts(&session, &[shortcut], None, Default::default())
            .await
            .map_err(portal_err)?
            .response()
            .map_err(portal_err)?;
        let trigger = trigger_of(bound.shortcuts());
        *self.trigger.lock().unwrap() = trigger.clone();

        let mut presses = gs.receive_activated().await.map_err(portal_err)?;
        tokio::spawn(async move {
            while let Some(ev) = presses.next().await {
                if ev.shortcut_id() == SHORTCUT_ID {
                    on_press();
                }
            }
        });
        let mut changes = gs.receive_shortcuts_changed().await.map_err(portal_err)?;
        let on_change = std::sync::Arc::new(on_change);
        tokio::spawn(async move {
            while let Some(ev) = changes.next().await {
                on_change(trigger_of(ev.shortcuts()));
            }
        });
        *active = Some(Active { gs, session });
        Ok(trigger)
    }

    pub fn set_trigger(&self, t: Option<String>) {
        *self.trigger.lock().unwrap() = t;
    }

    /// Asks the desktop to show its dialog for changing our shortcut (portal v2).
    pub async fn configure(&self) -> Result<(), String> {
        let active = self.active.lock().await;
        let a = active.as_ref().ok_or("Shortcut isn't set up yet")?;
        if a.gs.version() < 2 {
            return Err("Your desktop can't reopen the shortcut dialog; use Open shortcut settings".into());
        }
        a.gs.configure_shortcuts(&a.session, None, Default::default()).await.map_err(portal_err)
    }

    /// Re-reads the current key from the desktop.
    pub async fn refresh(&self) -> Option<String> {
        let active = self.active.lock().await;
        let a = active.as_ref()?;
        let list = a.gs.list_shortcuts(&a.session, Default::default()).await.ok()?.response().ok()?;
        let t = trigger_of(list.shortcuts());
        *self.trigger.lock().unwrap() = t.clone();
        t
    }
}

fn portal_err(e: ashpd::Error) -> String {
    match e {
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => "Cancelled".into(),
        e => format!("Shortcut portal: {e}"),
    }
}

/// The desktop's keyboard-shortcut settings app, and a config hint for tiling WMs.
/// Returns (command, hint).
pub fn desktop_settings() -> (Option<Vec<String>>, Option<String>) {
    let de = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    let has = |c: &str| de.split(':').any(|d| d == c);
    let candidates: &[&[&str]] = if has("kde") {
        &[&["systemsettings", "kcm_keys"], &["kcmshell6", "kcm_keys"], &["kcmshell5", "kcm_keys"]]
    } else if has("cinnamon") || has("x-cinnamon") {
        &[&["cinnamon-settings", "keyboard"]]
    } else if has("budgie") {
        &[&["budgie-control-center", "keyboard"], &["gnome-control-center", "keyboard"]]
    } else if has("gnome") || has("ubuntu") || has("unity") || has("pop") {
        &[&["gnome-control-center", "keyboard"]]
    } else if has("xfce") {
        &[&["xfce4-keyboard-settings"]]
    } else if has("mate") {
        &[&["mate-keybinding-properties"]]
    } else if has("lxqt") {
        &[&["lxqt-config-globalkeyshortcuts"]]
    } else {
        &[]
    };
    let cmd = candidates
        .iter()
        .find(|c| crate::config::which(c[0]).is_some())
        .map(|c| c.iter().map(|s| s.to_string()).collect());

    let hint = if has("hyprland") {
        Some("bind = , F8, exec, gsr-rewind --save".to_string())
    } else if has("sway") || has("i3") {
        Some("bindsym F8 exec gsr-rewind --save".to_string())
    } else if has("niri") {
        Some("F8 { spawn \"gsr-rewind\" \"--save\"; }".to_string())
    } else if has("river") {
        Some("riverctl map normal None F8 spawn 'gsr-rewind --save'".to_string())
    } else {
        None
    };
    (cmd, hint)
}

pub fn open_desktop_settings() -> Result<(), String> {
    let (cmd, _) = desktop_settings();
    let cmd = cmd.ok_or("No shortcut settings app found for your desktop")?;
    std::process::Command::new(&cmd[0])
        .args(&cmd[1..])
        .spawn()
        .map(|mut c| {
            std::thread::spawn(move || c.wait());
        })
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Talks to the real desktop portal without showing UI: registers the app,
    /// opens a session and lists shortcuts. Run with: cargo test -- --ignored portal
    #[test]
    #[ignore]
    fn portal_session_silent() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let conn = ashpd::zbus::Connection::session().await.unwrap();
            let reg = ashpd::register_host_app_with_connection(conn.clone(), ashpd::AppID::try_from(APP_ID).unwrap()).await;
            println!("register: {reg:?}");
            let gs = GlobalShortcuts::with_connection(conn).await.unwrap();
            println!("version: {}", gs.version());
            let session = gs.create_session(Default::default()).await.unwrap();
            let list = gs.list_shortcuts(&session, Default::default()).await.unwrap().response().unwrap();
            println!("shortcuts: {:?}", list.shortcuts().iter().map(|s| (s.id().to_string(), s.trigger_description().to_string())).collect::<Vec<_>>());
            session.close().await.unwrap();
        });
    }
}
