// Release builds on Windows run without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_family = "wasm"))]
fn main() -> std::process::ExitCode {
    mfr_app::run()
}

// The browser build starts through `mfr_app::run_web` (crates/mfr-web) instead.
#[cfg(target_family = "wasm")]
fn main() {}
