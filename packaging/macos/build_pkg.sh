#!/usr/bin/env bash
# Builds the native macOS installer wizard (.pkg) for MFR Studio.
#
# Usage:
#   packaging/macos/build_pkg.sh <version> [app_bundle] [output_pkg]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${1:?usage: build_pkg.sh <version> [app_bundle] [output_pkg]}"
APP_BUNDLE="${2:-${ROOT_DIR}/target/release/MFR Studio.app}"
OUT_PKG="${3:-${ROOT_DIR}/dist/MFR-Studio-macos-universal.pkg}"

if [[ ! -d "${APP_BUNDLE}" ]]; then
  echo "error: app bundle not found at ${APP_BUNDLE}" >&2
  exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

mkdir -p "${WORK}/root" "${WORK}/scripts" "${WORK}/resources" "$(dirname "${OUT_PKG}")"
ditto "${APP_BUNDLE}" "${WORK}/root/MFR Studio.app"

cp "${ROOT_DIR}/packaging/macos/postinstall" "${WORK}/scripts/postinstall"
chmod 755 "${WORK}/scripts/postinstall"

cp "${ROOT_DIR}/packaging/macos/welcome.html" "${WORK}/resources/welcome.html"
cp "${ROOT_DIR}/LICENSE-MIT" "${WORK}/resources/LICENSE-MIT.txt"

# Prevent Installer.app from relocating the bundle to an old copy elsewhere on disk.
pkgbuild --analyze --root "${WORK}/root" "${WORK}/component.plist"
plutil -replace 0.BundleIsRelocatable -bool NO "${WORK}/component.plist"

pkgbuild \
  --root "${WORK}/root" \
  --component-plist "${WORK}/component.plist" \
  --scripts "${WORK}/scripts" \
  --identifier "mil.mfrstudio.app" \
  --version "${VERSION}" \
  --install-location "/Applications" \
  "${WORK}/mfr-studio-component.pkg"

cat > "${WORK}/distribution.xml" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
  <title>MFR Studio</title>
  <organization>mil.mfrstudio</organization>
  <domains enable_localSystem="true"/>
  <options customize="never" require-scripts="false" hostArchitectures="arm64,x86_64"/>
  <welcome file="welcome.html" mime-type="text/html"/>
  <license file="LICENSE-MIT.txt" mime-type="text/plain"/>
  <choices-outline>
    <line choice="default">
      <line choice="mil.mfrstudio.app"/>
    </line>
  </choices-outline>
  <choice id="default"/>
  <choice id="mil.mfrstudio.app" visible="false">
    <pkg-ref id="mil.mfrstudio.app"/>
  </choice>
  <pkg-ref id="mil.mfrstudio.app" version="${VERSION}" onConclusion="none">mfr-studio-component.pkg</pkg-ref>
</installer-gui-script>
EOF

productbuild \
  --distribution "${WORK}/distribution.xml" \
  --resources "${WORK}/resources" \
  --package-path "${WORK}" \
  "${OUT_PKG}"

echo "Built ${OUT_PKG}"
