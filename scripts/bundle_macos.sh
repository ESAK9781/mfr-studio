#!/usr/bin/env bash
set -euo pipefail

# Packages MFR Studio into a native macOS .app bundle embedding:
#   - target/release/mfr-app  -> Contents/MacOS/mfr-app
#   - target/release/mfr-mcp  -> Contents/MacOS/mfr-mcp (if present in workspace/target)
#   - assets/icon.icns        -> Contents/Resources/AppIcon.icns
#   - clean Contents/Info.plist
#
# Usage:
#   ./scripts/bundle_macos.sh               # Builds release binaries and creates bundle
#   ./scripts/bundle_macos.sh --skip-build  # Packages already-built release binaries

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="MFR Studio"
BUNDLE_ID="mil.mfrstudio.app"
BUNDLE_DIR="${ROOT_DIR}/target/release/${APP_NAME}.app"
CONTENTS_DIR="${BUNDLE_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
SKIP_BUILD=false

for arg in "$@"; do
  case "$arg" in
    --skip-build)
      SKIP_BUILD=true
      ;;
    -h|--help)
      echo "Usage: $0 [--skip-build]"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

# Extract workspace version from Cargo.toml (fallback to 0.1.0).
APP_VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)"
APP_VERSION="${APP_VERSION:-0.1.0}"

cd "${ROOT_DIR}"

if [[ "${SKIP_BUILD}" == "false" ]]; then
  echo "==> Building mfr-app (release)..."
  cargo build --release -p mfr-app

  if [[ -d "${ROOT_DIR}/crates/mfr-mcp" ]]; then
    echo "==> Building mfr-mcp (release)..."
    cargo build --release -p mfr-mcp
  fi
fi

APP_BIN="${ROOT_DIR}/target/release/mfr-app"
MCP_BIN="${ROOT_DIR}/target/release/mfr-mcp"
ICON_FILE="${ROOT_DIR}/assets/icon.icns"

if [[ ! -x "${APP_BIN}" ]]; then
  echo "Error: Release binary not found at ${APP_BIN}" >&2
  exit 1
fi

if [[ ! -f "${ICON_FILE}" ]]; then
  echo "Error: App icon not found at ${ICON_FILE}" >&2
  exit 1
fi

echo "==> Assembling ${BUNDLE_DIR} (v${APP_VERSION})..."
rm -rf "${BUNDLE_DIR}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

cp "${APP_BIN}" "${MACOS_DIR}/mfr-app"
chmod +x "${MACOS_DIR}/mfr-app"

if [[ -x "${MCP_BIN}" ]]; then
  cp "${MCP_BIN}" "${MACOS_DIR}/mfr-mcp"
  chmod +x "${MACOS_DIR}/mfr-mcp"
  echo "    Bundled mfr-mcp -> ${MACOS_DIR}/mfr-mcp"
else
  echo "    Note: mfr-mcp binary not found; skipped bundling mfr-mcp."
fi

cp "${ICON_FILE}" "${RESOURCES_DIR}/AppIcon.icns"

cat > "${CONTENTS_DIR}/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleExecutable</key>
    <string>mfr-app</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${APP_VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${APP_VERSION}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.productivity</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>MFR Studio Document</string>
            <key>CFBundleTypeRole</key>
            <string>Editor</string>
            <key>LSHandlerRank</key>
            <string>Owner</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>mil.mfrstudio.mfr</string>
            </array>
            <key>CFBundleTypeExtensions</key>
            <array>
                <string>mfr</string>
            </array>
            <key>CFBundleTypeIconFile</key>
            <string>AppIcon</string>
        </dict>
    </array>
    <key>UTExportedTypeDeclarations</key>
    <array>
        <dict>
            <key>UTTypeIdentifier</key>
            <string>mil.mfrstudio.mfr</string>
            <key>UTTypeDescription</key>
            <string>MFR Studio Document</string>
            <key>UTTypeConformsTo</key>
            <array>
                <string>public.json</string>
                <string>public.data</string>
            </array>
            <key>UTTypeTagSpecification</key>
            <dict>
                <key>public.filename-extension</key>
                <array>
                    <string>mfr</string>
                </array>
                <key>public.mime-type</key>
                <array>
                    <string>application/vnd.mfrstudio.mfr+json</string>
                </array>
            </dict>
        </dict>
    </array>
</dict>
</plist>
EOF

echo "==> Bundle ready: ${BUNDLE_DIR}"
