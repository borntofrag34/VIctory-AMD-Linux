#!/bin/bash
# The launcher in a window: the usual choices, each with a line saying what it does (resolution,
# FSR, frame rate, monitor, keyboard and mouse, save...), then the chosen line of
# scripts/play-1080p.sh written as a script and run. The last one stays in
# ~/.config/victory/last-launch.sh and runs again without the window.
#   scripts/launcher.sh             the window
#   scripts/launcher.sh --print     the script of the last choices, no window
#   scripts/launcher.sh --install   an entry "VIctory" in the desktop's applications menu
# Needs GTK 4, libadwaita and PyGObject (Arch: pacman -S python-gobject libadwaita).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"

if [[ "${1:-}" == --install ]]; then
    apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    mkdir -p "$apps"
    cat > "$apps/victory-launcher.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VIctory
Comment=Lanceur : choisir les réglages et jouer
Exec="$here/launcher.sh"
Icon=applications-games
Terminal=false
Categories=Game;
DESKTOP
    echo "$apps/victory-launcher.desktop -> $here/launcher.sh"
    exit 0
fi
exec python3 "$here/launcher.py" "$@"
