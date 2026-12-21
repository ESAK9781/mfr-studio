#!/usr/bin/env bash
# Builds the macOS disk image (.dmg) for MFR Studio containing the app bundle
# and an Applications symlink for drag-and-drop installation.
#
# Usage:
#   packaging/macos/build_dmg.sh [app_bundle] [output_dmg]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APP_BUNDLE="${1:-${ROOT_DIR}/target/release/MFR Studio.app}"
OUT_DMG="${2:-${ROOT_DIR}/dist/MFR-Studio-macos-universal.dmg}"

if [[ ! -d "${APP_BUNDLE}" ]]; then
  echo "error: app bundle not found at ${APP_BUNDLE}" >&2
  exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

STAGE="${WORK}/dmg"
mkdir -p "${STAGE}" "$(dirname "${OUT_DMG}")"
ditto "${APP_BUNDLE}" "${STAGE}/MFR Studio.app"
ln -s /Applications "${STAGE}/Applications"

rm -f "${OUT_DMG}"
hdiutil create \
  -volname "MFR Studio" \
  -srcfolder "${STAGE}" \
  -ov \
  -format UDZO \
  -imagekey zlib-level=9 \
  "${OUT_DMG}"

echo "Built ${OUT_DMG}"
