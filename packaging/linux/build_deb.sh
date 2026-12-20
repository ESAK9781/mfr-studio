#!/usr/bin/env bash
# Builds the native Debian/Ubuntu installer package (.deb) for MFR Studio (amd64).
#
# Usage:
#   packaging/linux/build_deb.sh <version> [output_deb]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${1:?usage: build_deb.sh <version> [output_deb]}"
OUT_DEB="${2:-${ROOT_DIR}/dist/MFR-Studio-linux-x64.deb}"

APP_BIN="${ROOT_DIR}/target/release/mfr-app"
MCP_BIN="${ROOT_DIR}/target/release/mfr-mcp"
ICON_FILE="${ROOT_DIR}/assets/icon.png"

for f in "${APP_BIN}" "${MCP_BIN}" "${ICON_FILE}"; do
  if [[ ! -f "${f}" ]]; then
    echo "error: required file not found: ${f}" >&2
    exit 1
  fi
done

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

PKG="${WORK}/mfr-studio_${VERSION}_amd64"
mkdir -p \
  "${PKG}/DEBIAN" \
  "${PKG}/opt/mfr-studio" \
  "${PKG}/usr/bin" \
  "${PKG}/usr/share/applications" \
  "${PKG}/usr/share/icons/hicolor/256x256/apps" \
  "${PKG}/usr/share/mime/packages" \
  "$(dirname "${OUT_DEB}")"

install -m 755 "${APP_BIN}" "${PKG}/opt/mfr-studio/mfr-studio"
install -m 755 "${MCP_BIN}" "${PKG}/opt/mfr-studio/mfr-mcp"
install -m 644 "${ICON_FILE}" "${PKG}/opt/mfr-studio/icon.png"
install -m 644 "${ICON_FILE}" "${PKG}/usr/share/icons/hicolor/256x256/apps/mfr-studio.png"

ln -s "/opt/mfr-studio/mfr-studio" "${PKG}/usr/bin/mfr-studio"
ln -s "/opt/mfr-studio/mfr-mcp" "${PKG}/usr/bin/mfr-mcp"

cat > "${PKG}/usr/share/applications/mfr-studio.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=MFR Studio
Comment=Write Air Force memorandums per AFH 33-337
Exec=/opt/mfr-studio/mfr-studio %F
Icon=mfr-studio
Terminal=false
Categories=Office;WordProcessor;
MimeType=application/vnd.mfrstudio.mfr+json;
StartupWMClass=mil.mfrstudio.app
DESKTOP

cat > "${PKG}/usr/share/mime/packages/mfr-studio.xml" <<'MIME'
<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/vnd.mfrstudio.mfr+json">
    <comment>MFR Studio Memorandum</comment>
    <glob pattern="*.mfr"/>
  </mime-type>
</mime-info>
MIME

INSTALLED_KB="$(du -sk "${PKG}" | awk '{print $1}')"

cat > "${PKG}/DEBIAN/control" <<CONTROL
Package: mfr-studio
Version: ${VERSION}
Section: editors
Priority: optional
Architecture: amd64
Installed-Size: ${INSTALLED_KB}
Depends: libc6, libxkbcommon0, libfontconfig1, libfreetype6, libvulkan1, libasound2
Maintainer: MFR Studio <https://github.com/ESAK9781/mfr-studio>
Homepage: https://esak9781.github.io/mfr-studio/about
Description: Air Force memorandums formatted per AFH 33-337
 Write Memorandums for Record (MFRs) and Official Memorandums in strict
 compliance with AFH 33-337 (The Tongue and Quill), with live layout,
 real-time compliance linting, PDF/Word export, CAC/PIV signing, and an
 integrated MCP server.
CONTROL

cat > "${PKG}/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v update-mime-database >/dev/null 2>&1; then
  update-mime-database /usr/share/mime || true
fi
POSTINST
chmod 755 "${PKG}/DEBIAN/postinst"

cat > "${PKG}/DEBIAN/postrm" <<'POSTRM'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v update-mime-database >/dev/null 2>&1; then
  update-mime-database /usr/share/mime || true
fi
POSTRM
chmod 755 "${PKG}/DEBIAN/postrm"

dpkg-deb --build --root-owner-group "${PKG}" "${OUT_DEB}"
echo "Built ${OUT_DEB}"
