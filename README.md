<div align="center">

<img src="site/icon.png" alt="MFR Studio icon" width="88" height="88">

# MFR Studio

**Air Force memorandums, formatted by the book.**

Write Memorandums for Record (MFRs) and Official Memorandums in strict compliance with **AFH 33-337 (*The Tongue and Quill*)** and **AFMAN 33-326** — with live layout, real-time compliance linting, PDF/Word export, CAC/PIV signing, and built-in AI/MCP support.

<p>
  <a href="https://esak9781.github.io/mfr-studio/"><strong>Launch Web App</strong></a> ·
  <a href="https://esak9781.github.io/mfr-studio/about"><strong>About &amp; Downloads</strong></a> ·
  <a href="https://github.com/ESAK9781/mfr-studio/releases/latest"><strong>Latest Release</strong></a> ·
  <a href="docs/MCP.md"><strong>MCP Server Docs</strong></a>
</p>

<p>
  <a href="https://github.com/ESAK9781/mfr-studio/releases/latest"><img src="https://img.shields.io/github/v/release/ESAK9781/mfr-studio?style=flat-square&color=4ea8f5" alt="Latest Release"></a>
  <a href="https://github.com/ESAK9781/mfr-studio/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/ESAK9781/mfr-studio/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=flat-square" alt="License: MIT / Apache-2.0"></a>
</p>

</div>

<p align="center">
  <img src="site/screenshot.png" alt="MFR Studio showing a Memorandum for Record with live page layout and heading fields" width="920">
</p>

---

## Download or Launch

Use MFR Studio directly in your browser with nothing to install, or download the native desktop app for CAC/PIV signing and local MCP integration. See the [**About & Downloads**](https://esak9781.github.io/mfr-studio/about) page for platform setup tips (macOS Gatekeeper, Windows SmartScreen, etc.).

| Platform | Download | Notes |
| --- | --- | --- |
| **Browser** | [**esak9781.github.io/mfr-studio**](https://esak9781.github.io/mfr-studio/) | Zero install; runs locally in Chrome, Edge, Safari, or Firefox (`localStorage`) |
| **macOS** | [MFR-Studio-macos-universal.pkg](https://github.com/ESAK9781/mfr-studio/releases/latest/download/MFR-Studio-macos-universal.pkg) | macOS 13+ Universal installer wizard (Apple silicon + Intel) |
| **Windows** | [MFR-Studio-windows-x64-setup.exe](https://github.com/ESAK9781/mfr-studio/releases/latest/download/MFR-Studio-windows-x64-setup.exe) | Windows 10/11 (x64) guided setup wizard (per-user, no admin required) |
| **Linux** | [MFR-Studio-linux-x64.deb](https://github.com/ESAK9781/mfr-studio/releases/latest/download/MFR-Studio-linux-x64.deb) | Debian/Ubuntu x64 package (portable [`.tar.gz`](https://github.com/ESAK9781/mfr-studio/releases/latest/download/MFR-Studio-linux-x64.tar.gz) also available) |

Desktop builds include automatic updates: MFR Studio checks GitHub Releases periodically, verifies downloads against the compiled-in minisign public key, and prompts to restart (`Settings → Updates` or `mfr-app --update`).

> **Disclaimer:** MFR Studio is an independent open-source project. It is not an official Department of the Air Force product and is not endorsed by the U.S. Air Force, U.S. Space Force, or Department of Defense.

---

## Features

- **Automatic AFH 33-337 Formatting** — Letterhead, date, `MEMORANDUM FOR`, `SUBJECT`, hierarchical numbered paragraphs, continuation page headers, signature blocks, attachments, `cc:`, and distribution lists are positioned deterministically on US Letter pages.
- **Orphan-Signature Protection** — Never leaves a signature block stranded alone on a continuation page; automatically pulls preceding lines or offers uniform font scaling down to 11 pt / 10 pt.
- **Live Tongue & Quill Linter** — Flags spacing, numbering, capitalization, date, rank, and style issues as you type, with one-click auto-fixes.
- **Complete Memo Coverage** — Supports Memorandums for Record, Official Memorandums, `IN TURN`, indorsements, request/decision memos, reusable templates, and a local personnel directory.
- **Multi-Format Export** — Export pixel-accurate PDFs, editable Word documents (`.docx`), Markdown, or plain text.
- **CAC / PIV Smart-Card Signing (Desktop)** — Discover smart-card certificates and digitally sign exported PDFs locally. PINs are held in zeroized memory and never logged or written to disk.
- **AI Assistant / MCP Server (Desktop)** — Built-in pure-Rust `mfr-mcp` server lets AI tools draft, lint, and export memos with live sync to the open desktop app.
- **Fast & Private by Design** — Built in Rust with [GPUI](https://www.gpui.rs/) for sub-50ms startup and minimal memory. No accounts, no telemetry, and no cloud backend — your documents stay on your machine or in your browser.

---

## AI Assistant Integration (MCP)

MFR Studio ships with `mfr-mcp`, a lightweight stdio [Model Context Protocol](https://modelcontextprotocol.io) server that shares the desktop app's local SQLite database so edits made by an agent appear live in the editor.

Inside the desktop app, open **Settings → MCP & Files** (`Cmd/Ctrl+,`) or press `Cmd/Ctrl+K` and run **Connect AI Harness / MCP Server…** to auto-detect and configure Claude Desktop, Claude Code, Cursor, Codex, VS Code, Windsurf, Gemini CLI, Zed, or T3 Code.

See [`docs/MCP.md`](docs/MCP.md) for manual configs, available tools, resources, and prompts.

---

## Building from Source

Requires a recent [Rust](https://rustup.rs/) toolchain.

```bash
# Run the native desktop app
cargo run -p mfr-app

# Build and serve the browser (WASM) app on http://localhost:8080
scripts/build_web.sh --serve

# Package the macOS .app bundle
scripts/bundle_macos.sh

# Build the MCP server binary
cargo build --release -p mfr-mcp
```

**Verification:**

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
cargo check --target wasm32-unknown-unknown -p mfr-core -p mfr-layout -p mfr-lint -p mfr-export
```

On Linux, install the GPUI system libraries first (`libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libfontconfig-dev libvulkan-dev`; see [`.github/workflows/release.yml`](.github/workflows/release.yml)).

---

## Workspace Overview

| Crate | Target | Responsibility |
| --- | --- | --- |
| `mfr-core` | Portable (WASM) | Domain types, AFH 33-337 formatting, ranks, templates, `.mfr` envelope |
| `mfr-layout` | Portable (WASM) | Deterministic US Letter geometry, pagination, margins, orphan-sig auto-fit |
| `mfr-lint` | Portable (WASM) | Real-time Tongue & Quill linter, auto-fixes, style checks |
| `mfr-export` | Portable (WASM) | PDF, DOCX, Markdown, and Plain Text exporters |
| `mfr-store` | Native + WASM | Local persistence (SQLite + FTS5 on desktop, `localStorage` on web) |
| `mfr-sign` | Native | CAC / PIV certificate discovery and CMS/PKCS#7 PDF signing |
| `mfr-mcp` | Native | Pure-Rust stdio MCP server for AI assistants |
| `mfr-app` | Native + WASM | Minimalist GPUI desktop & browser UI + self-updater |
| `mfr-web` | WASM | Browser entry point bundled into static assets |

For full AFH 33-337 specifications and contributor guidelines, see [`SPEC.md`](SPEC.md) and [`AGENTS.md`](AGENTS.md).

---

## Releasing

1. Bump `version` in the root [`Cargo.toml`](Cargo.toml), run `cargo check --workspace` to update `Cargo.lock`, and commit.
2. Tag and push:
   ```bash
   git tag vX.Y.Z && git push origin main vX.Y.Z
   ```

[`.github/workflows/release.yml`](.github/workflows/release.yml) builds and signs the macOS, Windows, and Linux archives (using `MINISIGN_SECRET_KEY`), publishes the GitHub Release, and triggers [`.github/workflows/pages.yml`](.github/workflows/pages.yml) to deploy the browser app at `/` and the about page (`site/`) at `/about/`.

---

## License

Dual-licensed under [**MIT**](LICENSE-MIT) or [**Apache-2.0**](LICENSE-APACHE), at your option.

Bundled fonts in `assets/fonts/` retain their original licenses (SIL OFL 1.1 for Liberation and IBM Plex; Bitstream Vera license for DejaVu).
