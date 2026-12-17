fn main() {
    // The browser build starts through `mfr_app::run_web` (crates/mfr-web) instead.
    #[cfg(not(target_family = "wasm"))]
    mfr_app::run();
}
