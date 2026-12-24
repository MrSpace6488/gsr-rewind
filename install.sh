#!/usr/bin/env bash
# Builds Rewind and installs it for the current user (~/.local). No root, no packaging.
#   ./install.sh            build + install
#   ./install.sh --uninstall
set -euo pipefail
cd "$(dirname "$0")"

PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin/gsr-rewind"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"

if [[ "${1:-}" == "--uninstall" ]]; then
  pkill -x gsr-rewind 2>/dev/null || true
  rm -f "$BIN" "$APPS/io.github.gsrrewind.desktop" "$APPS/gsr-rewind.desktop" \
        "$ICONS/32x32/apps/gsr-rewind.png" "$ICONS/128x128/apps/gsr-rewind.png" \
        "$ICONS/256x256/apps/gsr-rewind.png" "$ICONS/scalable/apps/gsr-rewind.svg" \
        "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/gsr-rewind.desktop"
  echo "Rewind removed. Settings remain in ${XDG_CONFIG_HOME:-$HOME/.config}/gsr-rewind (delete it if you like)."
  exit 0
fi

command -v cargo >/dev/null || { echo "cargo not found. Install Rust first: https://rustup.rs"; exit 1; }

echo "==> Building (release)…"
cargo build --release

echo "==> Installing to $PREFIX"
install -Dm755 target/release/gsr-rewind "$BIN"
install -Dm644 icons/32x32.png   "$ICONS/32x32/apps/gsr-rewind.png"
install -Dm644 icons/128x128.png "$ICONS/128x128/apps/gsr-rewind.png"
install -Dm644 icons/icon.png    "$ICONS/256x256/apps/gsr-rewind.png"
install -Dm644 icons/icon.svg    "$ICONS/scalable/apps/gsr-rewind.svg"
mkdir -p "$APPS"
rm -f "$APPS/gsr-rewind.desktop"   # old name; the file name must match the app id io.github.gsrrewind
cat > "$APPS/io.github.gsrrewind.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Rewind
GenericName=Replay Recorder
Comment=Replay buffer, clip library and trimmer for gpu-screen-recorder
Exec=$BIN %U
Icon=gsr-rewind
Terminal=false
Categories=AudioVideo;Video;Recorder;
Keywords=clip;replay;record;gpu-screen-recorder;trim;
StartupWMClass=io.github.gsrrewind
Actions=save;

[Desktop Action save]
Name=Save replay
Exec=$BIN --save
DESKTOP
command -v update-desktop-database >/dev/null && update-desktop-database "$APPS" 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q "$ICONS" 2>/dev/null || true

# If an autostart entry already exists, point it at the installed binary.
AUTO="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/gsr-rewind.desktop"
[[ -f "$AUTO" ]] && sed -i "s|^Exec=.*|Exec=$BIN --background|" "$AUTO"

echo
for dep in gpu-screen-recorder ffmpeg ffprobe notify-send; do
  if ! command -v "$dep" >/dev/null; then
    if [[ "$dep" == gpu-screen-recorder ]] && flatpak info com.dec05eba.gpu_screen_recorder >/dev/null 2>&1; then
      continue
    fi
    echo "  ! missing runtime dependency: $dep (see README)"
  fi
done
case ":$PATH:" in *":$PREFIX/bin:"*) ;; *) echo "  ! $PREFIX/bin is not on your PATH. Add it to use 'gsr-rewind --save' from hotkeys.";; esac
echo "Done. Launch 'Rewind' from your app menu, then turn on Settings → Start at login."
