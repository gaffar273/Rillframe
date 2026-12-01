#!/usr/bin/env bash
# Installs Rillframe for the current user, without sudo:
#   app         ~/.local/share/rillframe
#   launcher    ~/.local/bin/rillframe and an entry in the applications menu
#   Resolve     the Rillframe menu scripts for DaVinci Resolve
# Run with --uninstall to remove these again. Projects in ~/.local/share/Cutline are kept.
set -euo pipefail
src="$(cd "$(dirname "$0")" && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
dest="$data/rillframe"
bin="$HOME/.local/bin"
menu="$data/applications/rillframe.desktop"
icon="$data/icons/hicolor/scalable/apps/rillframe.svg"
scripts="$HOME/.local/share/DaVinciResolve/Fusion/Scripts/Utility"

if [ "${1:-}" = "--uninstall" ]; then
    rm -rf "$dest"
    rm -f "$bin/rillframe" "$menu" "$icon" \
        "$scripts/Rillframe Import Timeline.py" "$scripts/Rillframe Bridge.py"
    echo "Rillframe removed. Your projects in $data/Cutline were kept."
    exit 0
fi

if [ "$src" != "$dest" ]; then
    rm -rf "$dest"
    mkdir -p "$dest"
    cp -a "$src/." "$dest/"
fi
mkdir -p "$bin" "$(dirname "$menu")" "$(dirname "$icon")" "$scripts"
ln -sf "$dest/Rillframe" "$bin/rillframe"
cp "$dest/rillframe.svg" "$icon"
cat > "$menu" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Rillframe
GenericName=Video editor
Comment=Edit footage with prompts and manual controls
Exec="$dest/Rillframe"
Icon=rillframe
Terminal=false
Categories=AudioVideo;Video;AudioVideoEditing;
StartupWMClass=Rillframe
DESKTOP
cp "$dest/resolve/"*.py "$scripts/"
command -v update-desktop-database >/dev/null && update-desktop-database "$(dirname "$menu")" >/dev/null 2>&1 || true

echo "Rillframe installed. Open it from the applications menu or run: rillframe"
case ":$PATH:" in *":$bin:"*) ;; *) echo "Note: $bin is not on PATH; log out and in again, or use the menu entry." ;; esac

# Rillframe works without these, but some features need them.
filmcraft=""
for candidate in "${FILMCRAFT_PATH:-}" "$(command -v filmcraft 2>/dev/null || true)" \
    "$HOME/.local/opt/filmcraft/bin/filmcraft" /opt/filmcraft/bin/filmcraft; do
    if [ -n "$candidate" ] && [ -x "$candidate" ]; then filmcraft="$candidate"; break; fi
done
[ -z "$filmcraft" ] && echo "Missing: FilmCraft, which renders and edits. Install it, then set FILMCRAFT_PATH and FILMCRAFT_CLI_PATH if it is not on PATH."
if ! ldconfig -p 2>/dev/null | grep -q 'libvlc\.so'; then
    echo "Missing: VLC, used for timeline playback. Install it with: sudo apt install vlc"
fi
if ! command -v llama-server >/dev/null && [ ! -x "$HOME/.local/bin/llama-server" ]; then
    echo "Optional: llama-server (llama.cpp) for local models. An API endpoint works without it."
fi
