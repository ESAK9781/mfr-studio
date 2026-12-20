# AGENTS.md — MFR Studio (`mfr_tool_2`)

This repository builds **MFR Studio**, an ultra-fast, minimalist desktop application in Rust + GPUI (`0.3.x`) for writing, linting, exporting, and CAC/smart-card signing Air Force Memorandums for Record (MFRs) and Official Memorandums in strict compliance with **AFH 33-337 (*The Tongue and Quill*, 27 May 2015)** and **AFMAN 33-326**.

---

## How to Execute a Tasker

When the user assigns you a tasker number (e.g., *"Do tasker 01"* or *"Complete tasker 06"*):

1. **Read your tasker** in `docs/planning/TODO.txt` (indexed `01` through `25`; all completed taskers are kept there as history).
2. **Read `SPEC.md`** for exact AFH 33-337 rules, data models, and architecture. Reference `docs/reference/afh33-337.pdf` (Chapter 14, PDF pages 171–198) if you need to verify any Air Force correspondence standard.
3. **Respect crate & file boundaries strictly.** Multiple agents run concurrently in separate git worktrees. Only modify files listed in your tasker's `Scope` to prevent merge conflicts.
4. **Do NOT mark `docs/planning/TODO.txt` edited** unless explicitly asked (editing `TODO.txt` from parallel worktrees causes unnecessary merge conflicts — let the coordinator update status when merging).
5. **Verify before finishing**:
   ```bash
   cargo test --workspace
   cargo clippy --workspace --all-targets
   cargo check --target wasm32-unknown-unknown -p mfr-core -p mfr-layout -p mfr-lint -p mfr-export
   ```
   Every crate must compile with **zero warnings** and **all tests passing**, and the portable crates must keep compiling for wasm (see *Portable vs. Native Crates*).

---

## Workspace Map

```text
├── AGENTS.md           # This file (auto-read by coding agents)
├── SPEC.md             # Full product, AFH 33-337, and technical specification
├── assets/             # App icons (icon.png, icon.icns) + packaged DAF seal (daf_seal.png)
├── docs/
│   ├── MCP.md          # MCP server tools/resources/prompts reference
│   ├── planning/       # Tasker history: TODO.txt (01..25), TASKS.md, AGENT_PROMPTS.md, UI_AUDIT.md
│   └── reference/      # afh33-337.pdf — official Tongue and Quill (27 May 2015)
├── site/               # GitHub Pages about/landing page (deployed at /about/; browser app at /)
├── packaging/          # Release-archive extras (Linux desktop-entry installer)
├── .github/workflows/  # ci.yml, release.yml (tag vX.Y.Z -> signed desktop builds), pages.yml
├── scripts/            # bundle_macos.sh (.app bundling), build_web.sh (browser build)
└── crates/
    │   # Portable (wasm32-compatible)
    ├── mfr-core/       # Pure domain types, AFH 33-337 formatting, ranks, templates, .mfr envelope
    ├── mfr-layout/     # Deterministic US Letter geometry, pagination, margins, orphan-sig auto-fit
    ├── mfr-lint/       # Real-time Tongue & Quill linter + one-click auto-fixes + style checks
    ├── mfr-export/     # Multi-format exporters (PDF, DOCX, Markdown, Plain Text)
    │   # Native-only
    ├── mfr-store/      # Local SQLite persistence (documents, FTS5, personnel cache, templates)
    ├── mfr-sign/       # Smart card / CAC / PIV certificate discovery & PDF CMS/PKCS#7 signing
    ├── mfr-mcp/        # Pure-Rust MCP stdio server (tools, resources, prompts for AI agents)
    ├── mfr-app/        # Minimalist GPUI UI (desktop + browser); updater.rs = self-update
    └── mfr-web/        # wasm entry point for the browser build
```

---

## Portable vs. Native Crates (WASM Readiness)

A browser (wasm) build is planned. It will reuse the **portable** crates — `mfr-core`, `mfr-layout`, `mfr-lint`, `mfr-export` — behind a web UI, while `mfr-store`, `mfr-sign`, `mfr-mcp` and `mfr-app` stay native-only. To keep that cheap:

- Portable crates must not touch the filesystem, environment, processes, threads, sockets, or `std::time::Instant` (it panics on `wasm32-unknown-unknown`) outside `#[cfg(test)]`. Take bytes/strings in, return bytes/strings out.
- Never make a portable crate depend on a native-only crate (`mfr-store`, `mfr-sign`, `gpui`, `rusqlite`, ...).
- Seal images are resolved through `mfr_core::SealImage::load(key)`; native builds read the key as a file path, a web host installs its own byte source once with `mfr_core::set_seal_loader`.
- Randomness (`Uuid::new_v4`) and the clock (`Utc::now`) are wired for the browser through target-specific features in `crates/mfr-core/Cargo.toml`; don't add other randomness/clock crates.
- Pure helpers that a web UI would also need (file naming, formatting, validation) belong in a portable crate, not in `mfr-app`.

---

## Minimal Dependency Policy (Mandatory)

This project prioritizes **sub-50ms startup, minimal RAM, fast compile times, and zero bloat**:

- **Prefer Rust `std` and small, focused code** over pulling in helper crates (e.g., hand-written Title Case, fuzzy search, date formatting, simple style checks).
- **Always use `default-features = false`** on crates that bundle optional codecs or runtimes (for example, `docx-rs` MUST use `default-features = false` so `image`/`rav1e`/`exr`/`tiff` are never pulled in).
- **Never add `tokio`** — GPUI provides its own native background executor (`cx.background_executor()`).
- **Never add heavy UI component kits** (`gpui-component`, etc.) — build minimalist primitives directly on `gpui 0.3`.
- **Never add heavy PDF layout suites** (`printpdf`, `azul`, `typst`) — use lightweight `pdf-writer` with `mfr-layout`.
- **Never add `rfd`** in `mfr-app` — use GPUI's built-in `cx.prompt_for_new_path` / `cx.prompt_for_paths`.
- **Keep `Cargo.toml` clean**: no unused workspace or crate dependencies.

---

## Platform & GPUI Notes

- The workspace uses `gpui = "0.3"` and `gpui_platform = { version = "0.3", features = ["runtime_shaders", "font-kit"] }` so macOS builds work with CommandLineTools alone (no full Xcode installation required).
- **Never drop the `font-kit` feature**: without it `gpui_platform` silently falls back to `NoopTextSystem` and the app renders *no text at all*.
- Visual verification without Screen Recording permission: `MFR_SCREENSHOT=/tmp/out.png cargo run -p mfr-app --features screenshot` renders the live window to a PNG via GPUI's offscreen renderer (see `crates/mfr-app/src/screenshot.rs` for overlay states and simulated clicks/keys/scroll). It uses an in-memory store.
- Launch the app locally with: `cargo run -p mfr-app`
- Security for `mfr-sign` & `mfr-mcp`: Smart card PINs must be held in `zeroize::Zeroizing<String>`, wiped immediately after signing, and **never** logged, persisted to disk, or accepted over MCP JSON-RPC.

---

## Releases & Self-Update

### Cutting a Future Release

1. **Bump version** in the root `Cargo.toml` (`[workspace.package] version = "X.Y.Z"`). Run `cargo check --workspace` so `Cargo.lock` updates to match (CI builds with `--locked`).
2. **Verify locally**: run the test, clippy, and wasm checks from *How to Execute a Tasker*.
3. **Commit, tag, and push**:
   ```bash
   git add Cargo.toml Cargo.lock
   git commit -m "Release vX.Y.Z"
   git push origin main
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```
   The tag **must** be `vX.Y.Z` matching `Cargo.toml`'s `version` (`release.yml` fails immediately if they diverge).
4. **Automated pipeline**: pushing the tag triggers `.github/workflows/release.yml`, which:
   - Builds macOS (universal), Windows (x64), and Linux (x64) release archives with `MFR_UPDATE_CHANNEL=github`.
   - Signs each archive with minisign (trusted comment `"<asset> <tag>"`), generates `SHA256SUMS.txt` and `latest.json` (`{"version":"X.Y.Z","tag":"vX.Y.Z"}`), and publishes the GitHub Release.
   - Triggers `.github/workflows/pages.yml` to rebuild the WASM web app and redeploy GitHub Pages (`https://esak9781.github.io/mfr-studio/` for the app and `/about/` for the about page).
5. **Post-release check**: confirm `https://github.com/ESAK9781/mfr-studio/releases/latest/download/latest.json` reflects `X.Y.Z` and all three archives + `.minisig` files are attached. Installed desktop apps will pick up the update automatically on their next check (or via `Settings → Updates` / `mfr-app --update`).

### Release & Updater Invariants

- **Never rename release assets** (`MFR-Studio-macos-universal.zip`, `MFR-Studio-windows-x64.zip`, `MFR-Studio-linux-x64.tar.gz` for the self-updater; `MFR-Studio-macos-universal.pkg`, `MFR-Studio-windows-x64-setup.exe`, `MFR-Studio-linux-x64.deb` for user installers): the landing page and `updater::asset_name` depend on them, and shipped apps look for the archives forever.
- `crates/mfr-app/src/updater.rs` downloads with the system `curl` and unpacks with `ditto`/`tar`; don't add an HTTP/TLS crate for it. Only builds compiled with `MFR_UPDATE_CHANNEL=github` update themselves; `mfr-app --update` updates from the command line.
- The minisign public key is compiled into `updater.rs`; the secret key is the `MINISIGN_SECRET_KEY` repo secret. Rotating it strands installed apps on their current version (they can't verify new releases), so ship the new key in a release signed with the old one first.

