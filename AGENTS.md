# AGENTS.md — MFR Studio (`mfr_tool_2`)

This repository builds **MFR Studio**, an ultra-fast, minimalist desktop application in Rust + GPUI (`0.3.x`) for writing, linting, exporting, and CAC/smart-card signing Air Force Memorandums for Record (MFRs) and Official Memorandums in strict compliance with **AFH 33-337 (*The Tongue and Quill*, 27 May 2015)** and **AFMAN 33-326**.

---

## How to Execute a Tasker

When the user assigns you a tasker number (e.g., *"Do tasker 01"* or *"Complete tasker 06"*):

1. **Read your tasker** in `TODO.txt` (indexed `01` through `19`).
2. **Read `SPEC.md`** for exact AFH 33-337 rules, data models, and architecture. Reference `afh33-337.pdf` (Chapter 14, PDF pages 171–198) if you need to verify any Air Force correspondence standard.
3. **Respect crate & file boundaries strictly.** Multiple agents run concurrently in separate git worktrees. Only modify files listed in your tasker's `Scope` to prevent merge conflicts.
4. **Do NOT mark `TODO.txt` edited** unless explicitly asked (editing `TODO.txt` from parallel worktrees causes unnecessary merge conflicts — let the coordinator update status when merging).
5. **Verify before finishing**:
   ```bash
   cargo test --workspace
   cargo clippy --workspace --all-targets
   ```
   Every crate must compile with **zero warnings** and **all tests passing**.

---

## Workspace Map

```text
├── AGENTS.md           # This file (auto-read by coding agents)
├── SPEC.md             # Full product, AFH 33-337, and technical specification
├── TODO.txt            # Indexed tasker list (01..17) with wave dependencies
├── TASKS.md            # Markdown overview of tasks and execution waves
├── AGENT_PROMPTS.md    # Standalone copy-paste prompts per tasker
├── afh33-337.pdf       # Official Tongue and Quill reference (27 May 2015)
├── assets/             # App icons (icon.png, icon.icns)
└── crates/
    ├── mfr-core/       # Pure domain types, AFH 33-337 formatting, ranks, templates
    ├── mfr-layout/     # Deterministic US Letter geometry, pagination, margins, orphan-sig auto-fit
    ├── mfr-lint/       # Real-time Tongue & Quill linter + one-click auto-fixes + style checks
    ├── mfr-store/      # Local SQLite persistence (documents, FTS5, personnel cache, templates)
    ├── mfr-export/     # Multi-format exporters (PDF, DOCX, Markdown, Plain Text)
    ├── mfr-sign/       # Smart card / CAC / PIV certificate discovery & PDF CMS/PKCS#7 signing
    ├── mfr-mcp/        # Pure-Rust MCP stdio server (tools, resources, prompts for AI agents)
    └── mfr-app/        # Minimalist GPUI desktop UI
```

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
