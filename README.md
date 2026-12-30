# Rewind

An all-in-one desktop app for [gpu-screen-recorder](https://git.dec05eba.com/gpu-screen-recorder/about/) on Linux:

- **Replay buffer**: Rewind runs gpu-screen-recorder for you, starts with your desktop, and lives in the tray.
- **Library**: browse, play, rename and organise clips into categories. Categories are plain folders inside your clips folder, so the layout makes sense in any file manager.
- **Game detection** (like Discord): detects the running game (Steam, Wine/Proton/Lutris/Heroic, or your own rules) and files new clips into a folder named after it.
- **Save sound**: a short chime when a replay is saved (built-in or your own file, adjustable volume).
- **Trim**: a queue of clips you haven't trimmed yet. Set start and end on a filmstrip timeline and export.
  - *Precise* mode re-encodes on the GPU (VAAPI or NVENC) for frame-exact cuts.
  - *Fast* mode is a lossless stream copy that starts on the nearest keyframe.

Rewind is built with Rust + [Tauri](https://tauri.app). The UI uses your system's WebKitGTK webview, not a bundled browser.

## Install on Arch (pacman package)

There's a PKGBUILD in `packaging/arch/`. It isn't on the AUR. You build the package yourself:

```sh
cd packaging/arch
makepkg -si
# or build from your local checkout instead:
REWIND_SRC="git+file://$(realpath ../..)" makepkg -si
```

It installs `gsr-rewind` to `/usr/bin`, with a menu entry and icons. Remove it with `sudo pacman -R gsr-rewind-git`.

## Install (any distro)

Rewind isn't packaged. You build it and install it into `~/.local`:

```sh
git clone git@github.com:MrSpace6488/gsr-rewind.git && cd gsr-rewind
./install.sh            # builds a release binary and installs it to ~/.local/bin + app menu entry
./install.sh --uninstall
```

You need Rust (via [rustup](https://rustup.rs) or your distro, 1.90+), plus the dependencies below.

### Dependencies

Build: the WebKitGTK 4.1 / GTK 3 dev packages. Runtime: `gpu-screen-recorder`, `ffmpeg` (provides `ffprobe`), GStreamer plugins for in-app video playback, and optionally `notify-send`.

**Arch / Manjaro / EndeavourOS / CachyOS**
```sh
sudo pacman -S --needed base-devel webkit2gtk-4.1 libayatana-appindicator librsvg \
  gpu-screen-recorder ffmpeg gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav gst-plugin-va libnotify
```

**Debian 13 / Ubuntu 24.04+ / Mint / Pop!_OS**
```sh
sudo apt install build-essential curl file pkg-config libssl-dev libwebkit2gtk-4.1-dev \
  libayatana-appindicator3-dev librsvg2-dev libxdo-dev \
  ffmpeg gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav gstreamer1.0-vaapi libnotify-bin
flatpak install flathub com.dec05eba.gpu_screen_recorder   # Rewind uses the Flatpak automatically
```

**Fedora / Nobara** (enable [RPM Fusion](https://rpmfusion.org) for full ffmpeg and gstreamer1-libav)
```sh
sudo dnf install gcc pkgconf-pkg-config openssl-devel webkit2gtk4.1-devel libappindicator-gtk3-devel librsvg2-devel \
  ffmpeg gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-libav libnotify
flatpak install flathub com.dec05eba.gpu_screen_recorder
```

**openSUSE Tumbleweed**
```sh
sudo zypper install -t pattern devel_basis
sudo zypper install webkit2gtk3-devel libopenssl-devel libappindicator3-devel librsvg-devel \
  ffmpeg-7 gstreamer-plugins-good gstreamer-plugins-bad gstreamer-plugins-libav libnotify-tools
flatpak install flathub com.dec05eba.gpu_screen_recorder
```

On other distros, install the Tauri v2 Linux prerequisites
(<https://v2.tauri.app/start/prerequisites/#linux>) plus the runtime tools above.

**No gpu-screen-recorder package on your distro?** Rewind can install it for you. When it's
missing, Settings shows an **Install via Flatpak** button that installs GPU Screen Recorder from
Flathub system-wide. The Flatpak then needs a one-time permission to record your monitor:
click **Allow screen capture** and enter your password once. Install it system-wide (the
`flatpak install` default): a `--user` install can only record through the desktop portal,
because the Flatpak's capture helper expects the system location.

## Usage

### Start at login

Turn on **Settings → App → Start at login**. Rewind writes an XDG autostart entry
(`~/.config/autostart/gsr-rewind.desktop`) that starts it in the tray (`gsr-rewind --background`).
This works on KDE Plasma, GNOME, Xfce, Cinnamon, MATE, LXQt, Budgie, Pantheon, and on
systemd/uwsm sessions.

On a tiling WM without XDG autostart, add it to your config yourself:

| WM | Line |
|---|---|
| Hyprland | `exec-once = gsr-rewind --background` |
| Sway / i3 | `exec gsr-rewind --background` |
| niri | `spawn-at-startup "gsr-rewind" "--background"` |

If an older script also starts gpu-screen-recorder at login, Rewind detects it and offers to disable it, so two recorders don't fight.

> GNOME: tray icons need the *AppIndicator and KStatusNotifierItem Support* extension.
> Without it, Rewind still runs; open the window from the app menu.

### Saving a clip (hotkey)

**Settings → Saving clips → Save shortcut → Set shortcut…** registers a "Save replay"
action with your desktop through the XDG GlobalShortcuts portal. Your desktop shows its own
dialog to pick the key, and Rewind shows the key you chose. Use **Change…** to pick a
different one. This works on KDE Plasma 6, GNOME 48+ and Hyprland, and in games too.

On desktops without the portal, **Open shortcut settings** launches your desktop's keyboard
settings (Xfce, MATE, Cinnamon, LXQt, …). Bind this command there:

```
gsr-rewind --save
```

On tiling WMs, Rewind shows the config line to add, e.g. Hyprland
`bind = , F8, exec, gsr-rewind --save` or Sway/i3 `bindsym F8 exec gsr-rewind --save`.

`--save` signals the recorder (SIGUSR1) and returns at once. Rewind picks up the new file,
detects the game and files it.

> The portal identifies Rewind by its desktop file `io.github.gsrrewind.desktop`, which
> `install.sh` and the Arch package install. Run from a build folder without it, the
> shortcut can't be registered.

### Capture on GNOME / without KMS access

The default capture target is your first monitor. gpu-screen-recorder may need extra permissions for that. If it can't get them, choose **Desktop portal** under *Settings → Replay buffer → Capture* and pick the screen once; the choice is remembered.

### Game detection

Detection runs in this order:
1. **Your rules**: if a process name, path or command line contains *X*, use category *Y*. Use rules for native games (e.g. `java` → Minecraft), emulators, or renaming.
2. **Steam**: game processes carry `SteamAppId`; the name comes from the `appmanifest` in your Steam libraries. Native, Flatpak and Snap Steam all work.
3. **Wine / Proton**: any running Windows `.exe` that isn't on the ignore list.

A clip counts for a game that was running at any point during the replay window, so closing the game right before saving still works.

### Files

| What | Where |
|---|---|
| Settings | `~/.config/gsr-rewind/settings.json` |
| Clip metadata (game, trimmed state) | `~/.config/gsr-rewind/library.json` |
| Thumbnails / filmstrips | `~/.cache/gsr-rewind/` |
| Recorder log | `~/.cache/gsr-rewind/gpu-screen-recorder.log` |

Trimmed clips are saved next to the original as `Name (0:12.5 - 0:31.0).mp4`.

## Development

```sh
cargo run              # debug build; the UI is plain HTML/CSS/JS in ui/ (no bundler)
cargo run -- --background
```

- `src/recorder.rs`: spawning and supervising gpu-screen-recorder
- `src/games.rs`: game detection
- `src/library.rs`: folders and metadata
- `src/media.rs`: ffmpeg/ffprobe (thumbnails, filmstrip, keyframes, trim)
- `src/autostart.rs`: XDG autostart
- `src/main.rs`: Tauri commands, tray, watcher, background loops

## License

MIT
