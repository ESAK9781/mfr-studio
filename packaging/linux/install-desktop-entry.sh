#!/usr/bin/env sh
# Adds MFR Studio to your desktop's application menu (no root needed).
# Run it from the unpacked folder; run it again if you move the folder.
set -eu
DIR="$(cd "$(dirname "$0")" && pwd)"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$APPS"
cat > "$APPS/mfr-studio.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=MFR Studio
Comment=Write Air Force memorandums per AFH 33-337
Exec="$DIR/mfr-studio" %F
Icon=$DIR/icon.png
Terminal=false
Categories=Office;WordProcessor;
MimeType=application/vnd.mfrstudio.mfr+json;
StartupWMClass=mil.mfrstudio.app
DESKTOP
echo "Added MFR Studio to the application menu ($APPS/mfr-studio.desktop)."
