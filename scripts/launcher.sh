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
    # Named after the window's application id, so that the desktop shows the window under it.
    # The icon: the title's own square logo from your copy (beside GAME_EXE), copied among
    # your icons; none in the repository.
    data="${XDG_DATA_HOME:-$HOME/.local/share}" id=io.github.borntofrag34.VictoryLauncher
    mkdir -p "$data/applications"
    icon=applications-games
    logo="$(dirname "${GAME_EXE:-$HOME/Games/GTA6/game_scarlett_master.exe}")/xbs_logo_480.png"
    if [[ -f "$logo" ]]; then
        mkdir -p "$data/icons/hicolor/256x256/apps"
        magick "$logo" -resize 256x256 "$data/icons/hicolor/256x256/apps/$id.png" 2>/dev/null \
            || cp "$logo" "$data/icons/hicolor/256x256/apps/$id.png"
        icon="$id"
    fi
    rm -f "$data/applications/victory-launcher.desktop"   # the first name of this entry
    cat > "$data/applications/$id.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VIctory
Comment=Lanceur : choisir les réglages et jouer
Exec="$here/launcher.sh"
Icon=$icon
StartupWMClass=$id
Terminal=false
Categories=Game;
DESKTOP
    gtk-update-icon-cache -q -t "$data/icons/hicolor" 2>/dev/null || true
    echo "$data/applications/$id.desktop -> $here/launcher.sh (icon: $icon)"
    exit 0
fi
exec python3 "$here/launcher.py" "$@"
