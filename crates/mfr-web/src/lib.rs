//! Browser entry point for MFR Studio.
//!
//! The whole UI is `mfr-app` compiled to `wasm32-unknown-unknown` on GPUI's web platform
//! (WebGPU with a WebGL2 fallback). Documents, people, templates, seals and settings persist
//! in `localStorage`. The MCP server and CAC/PIV signing are desktop-only.
//!
//! Build and serve with `scripts/build_web.sh` (output in `crates/mfr-web/dist/`).

#[cfg(target_family = "wasm")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    mfr_app::run_web();
}
