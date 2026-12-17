#!/usr/bin/env bash
# Builds the static browser version of MFR Studio into crates/mfr-web/dist/.
#
#   scripts/build_web.sh            # release build
#   scripts/build_web.sh --parity   # fixture build for tests/parity (-> crates/mfr-web/dist-parity/)
#   scripts/build_web.sh --serve    # build, then serve on http://localhost:8080
#
# Output is plain static files (index.html, mfr_web.js, mfr_web_bg.wasm, icon.png): host them
# on any static web server. No backend, no special headers. Data lives in localStorage.
#
# Requires: rustup target add wasm32-unknown-unknown
#           cargo install wasm-bindgen-cli --version <the wasm-bindgen version in Cargo.lock>
# Optional: wasm-opt (binaryen) shrinks the .wasm further.
set -euo pipefail
cd "$(dirname "$0")/.."

FEATURES=""
OUT=crates/mfr-web/dist
SERVE=0
for arg in "$@"; do
  case "$arg" in
    --parity) FEATURES="--features parity"; OUT=crates/mfr-web/dist-parity ;;
    --serve) SERVE=1 ;;
    *) echo "unknown option: $arg" >&2; exit 2 ;;
  esac
done

WANT=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock)
HAVE=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)
if [[ "$HAVE" != "$WANT" ]]; then
  echo "error: need wasm-bindgen-cli $WANT (found '${HAVE:-none}')." >&2
  echo "       cargo install wasm-bindgen-cli --version $WANT --locked" >&2
  exit 1
fi

# shellcheck disable=SC2086
cargo build -p mfr-web --profile web --target wasm32-unknown-unknown $FEATURES

rm -rf "$OUT"
mkdir -p "$OUT"
wasm-bindgen --target web --no-typescript --remove-name-section --remove-producers-section --out-dir "$OUT" \
  target/wasm32-unknown-unknown/web/mfr_web.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
    --enable-mutable-globals --enable-reference-types \
    "$OUT/mfr_web_bg.wasm" -o "$OUT/mfr_web_bg.wasm"
fi
cp crates/mfr-web/www/index.html "$OUT/"
cp assets/icon.png "$OUT/icon.png"
echo "Built $OUT ($(du -sh "$OUT" | cut -f1))"

if [[ "$SERVE" == 1 ]]; then
  echo "Serving http://localhost:8080 (Ctrl+C to stop)"
  exec python3 -m http.server 8080 --directory "$OUT"
fi
