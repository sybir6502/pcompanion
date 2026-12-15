#!/bin/sh
# Builds pcompanion and adds it to the desktop's menu for the current user.
set -e
cd "$(dirname "$0")"
cargo build --release
data=${XDG_DATA_HOME:-$HOME/.local/share}
bin="$HOME/.local/bin"
install -Dm755 target/release/pcompanion "$bin/pcompanion"
install -Dm644 assets/pcompanion.svg "$data/icons/hicolor/scalable/apps/pcompanion.svg"
mkdir -p "$data/applications"
cat > "$data/applications/pcompanion.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=pcompanion
Comment=Automat perkusyjny dla recordera w sieci
Icon=pcompanion
Exec=pw-jack $bin/pcompanion
Terminal=false
Categories=AudioVideo;Audio;Midi;
StartupWMClass=pcompanion
DESKTOP
gtk-update-icon-cache -q "$data/icons/hicolor" 2>/dev/null || true
update-desktop-database -q "$data/applications" 2>/dev/null || true
echo "Gotowe: pcompanion jest w menu programów ($bin/pcompanion)."
