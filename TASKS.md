# MFR Studio — Delegatable Agent Task List

> Each task below is scoped to specific crate(s) and module boundaries so separate agents can execute them in parallel with minimal merge conflicts. Every agent should read [SPEC.md](SPEC.md) first, **follow the Minimal Dependency Policy (prefer `std`, use `default-features = false`, do NOT add `tokio` or heavy UI/codec crates)**, and verify `cargo test --workspace` passes with zero warnings before finishing.

---

## Execution Waves (Parallelization Guide)

| Wave | Tasks (Run in Parallel) | Dependencies |
|---|---|---|
| **Wave 1 (Core & Backends)** | `T1`, `T2`, `T3`, `T4`, `T5`, `T6`, `T7` | None — all operate on separate crates! |
| **Wave 2 (PDF/DOCX & Signing Integration)** | `T8`, `T9`, `T10` | `T1` (`mfr-layout`), `T6` (`mfr-sign` backends) |
| **Wave 3 (GPUI Interactive UI)** | `T11`, `T12`, `T13`, `T14`, `T15` | `T1`–`T10` |
| **Wave 4 (MCP, Polish, Packaging & QA)** | `T16`, `T17`, `T18`, `T19` | Wave 3 (`T18` can run anytime after Wave 2) |

---

## Wave 1 — Independent Core, Layout, Lint, Store, Export & Smart Card Crates

### `T1`: Full AFH 33-337 Layout & Pagination Engine
- **Owner Crate**: `crates/mfr-layout`
- **Scope**:
  - Replace the character-estimation stub in `crates/mfr-layout/src/lib.rs` with a full deterministic page-layout engine returning `RenderedDocument { pages: Vec<RenderedPage>, metrics: LayoutMetrics }`.
  - Compute exact US Letter (`612 × 792 pt`) element coordinates in points for:
    - Letterhead (`0.625"` top for line 1 in 12pt Copperplate, `3 pt` below for line 2 in 10.5pt, optional seal).
    - Date (`1.75"` top, flush right), `MEMORANDUM FOR` (2nd line below date, 2-space gap, multi-column & `IN TURN` alignment), `ATTENTION:`, `FROM:` (1-line or 3-line off-base), `SUBJECT:` (hanging alignment under first word on wrap), `Reference:` / `References:` (`(a)`, `(b)` alignment).
    - Body paragraphs: exact label-to-text alignment across all 7 depths (`1.`, `a.`, `(1)`, `(a)`, underlined `1`, underlined `a`, `[1]`), with **flush-left wrapping on lines 2+**.
    - Closing: Authority line (`4.5"`, 2nd line below text), Signature block (`4.5"`, 5th line below text/authority; dual-signature left + right; 3-character wrap indent for long lines), Attachments (3rd line below signature; `(listed on next page)` overflow rule), `cc:`, `DISTRIBUTION:`, AFD.
    - Continuation pages: page number `0.5"` top flush right starting at page 2, text starting 4 lines below, widow/orphan rules (≥2 lines per page, don't split <4-line paragraphs, **never** orphan signature block — auto-scale 12pt → 11pt → 10pt).
  - Export exact `SignatureRect` coordinates for `mfr-sign`.
- **Acceptance Criteria**: Unit tests covering 1-page short memo (dynamic margins), multi-page continuation numbering, 7-level paragraph alignment, dual signatures, and orphan-signature auto-fit scaling.

### `T2`: Complete Tongue & Quill Linter & Auto-Fix Engine
- **Owner Crate**: `crates/mfr-lint`
- **Scope**:
  - Implement all 19 rules specified in `SPEC.md §3` (`TNQ-HDR-001`..`006`, `TNQ-BODY-001`..`004`, `TNQ-SIG-001`..`005`, `TNQ-ATCH-001`..`002`, `TNQ-STYLE-001`..`002`).
  - Implement corresponding `FixAction` variants and `apply_fix()` handlers (e.g., fix `City, ST 12345` → `City ST  12345`, strip `HQ` from MAJCOM CC/CV, strip academic degrees from signature block, insert contact paragraph, normalize military dates).
  - Add a built-in USAF common acronym whitelist (`USAF`, `DoD`, `MFR`, `AFI`, `AFMAN`, `AFH`, `OPR`, `OCR`, `MAJCOM`, `TDY`, `DSN`, `CAC`, `PIV`, `CUI`, `NCOIC`, `CC`, `DO`, `XP`, `JA`, etc.) for `TNQ-STYLE-002`.
  - Include a `lint_summary()` helper and ensure `< 1ms` execution on a 5-page MFR.
- **Acceptance Criteria**: Comprehensive unit test suite with positive and negative cases for every rule ID + round-trip auto-fix verification.

### `T3`: Personnel Cache, Document Library & Custom Templates Store
- **Owner Crate**: `crates/mfr-store`
- **Scope**:
  - Expand `LocalStore` with:
    - SQLite FTS5 full-text search over documents (`subject`, body text, `tags`, `memorandum_for`).
    - Personnel CRUD (`upsert_person`, `delete_person`, `get_default_author`, `set_default_author`, `record_person_use` for frecency ranking, `import_from_json` / `export_to_json` for team sharing).
    - Custom user templates table (`save_template`, `list_templates`, `delete_template`) with `{{TODAY}}`, `{{AUTHOR_NAME}}`, `{{AUTHOR_ORG}}` variable expansion.
    - Auto-save debounced snapshot / crash recovery table.
- **Acceptance Criteria**: In-memory SQLite tests for FTS5 search, frecency ordering, default-author switching, and custom template round-trip.

### `T4`: Core Document Helpers, Import/Export JSON & Rank/Unit Utilities
- **Owner Crate**: `crates/mfr-core`
- **Scope**:
  - Add `.mfr.json` versioned schema envelope (`MfrFileEnvelope { schema_version: u32, document: MfrDocument }`) with load/save helpers.
  - Add outline manipulation methods on `MfrDocument`: `insert_paragraph_after`, `indent_paragraph`, `outdent_paragraph`, `delete_paragraph`, `move_paragraph_up/down`, `toggle_document_kind` (automatically strips/adds `FROM:` and reformats signature block between 2-line MFR and 3-line Official Memo!).
  - Add dual-signature rank comparator (`order_dual_signatures(a, b) -> (junior_left, senior_right)`).
  - Add `{{variable}}` template expansion and `IndorsementBlock` helpers (`add_indorsement`).
- **Acceptance Criteria**: Unit tests for outline indent/outdent invariants, kind-switching automation, and paygrade ordering for dual signatures.

### `T5`: Markdown & Plain-Text Exporters + Smart Clipboard Formatter
- **Owner Crate**: `crates/mfr-export` (modules `markdown.rs`, `plaintext.rs`)
- **Scope**:
  - Implement clean, structured `MarkdownExporter` (headings, metadata block, numbered outline, signature block, attachments, `cc:`).
  - Enhance `PlainTextExporter` to support full AFH 33-337 wrapping at 78 columns, flush-left wrap on continuation lines, `References:`, `Attachments:`, `cc:`, `DISTRIBUTION:`, `ExplanatoryNote`, and `CompactNote` formats.
  - Add `export_clipboard_text()` optimized for pasting into email or Word.
- **Acceptance Criteria**: Snapshot/golden unit tests for Separate-Page MFR, Official Memo, Explanatory Note, and Compact Note in both Markdown and Plain Text.

### `T6`: Smart Card / CAC Hardware Discovery Backends
- **Owner Crate**: `crates/mfr-sign` (modules `pkcs11.rs`, `macos.rs`, `windows.rs`)
- **Scope**:
  - Implement `SmartCardProvider` for:
    - **macOS (`#[cfg(target_os = "macos")]`)**: Native Security.framework / CryptoTokenKit identity enumeration (`SecItemCopyMatching`) and signing (`SecKeyCreateSignature` with `kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA256` / ECDSA).
    - **Windows (`#[cfg(target_os = "windows")]`)**: Native CryptoAPI / CNG (`CertOpenSystemStoreW("MY")` + `NCryptSignHash`).
    - **Cross-Platform PKCS#11**: `cryptoki`-based provider supporting OpenSC (`opensc-pkcs11.dylib`/`.so`/`.dll`) and configurable middleware paths.
  - Filter discovered certs to valid Digital Signature certs (`KeyUsage::digitalSignature | nonRepudiation`, non-expired), extract Subject CN, Issuer CN, SAN email, and DER bytes.
  - Zeroize PIN strings immediately using `zeroize::Zeroizing`.
  - Provide a `MockSmartCardProvider` (behind `test-support` or `#[cfg(test)]`) using an ephemeral RSA/ECDSA keypair so CI and UI tests work without a physical CAC reader.
- **Acceptance Criteria**: Compiles cleanly on macOS/Linux/Windows; unit tests pass with `MockSmartCardProvider` including certificate filtering and `parse_dod_cn` → `PersonRecord` autofill.

### `T7`: Military-Aware Spell Check & Style Dictionary
- **Owner Crate**: `crates/mfr-lint` (module `style.rs`)
- **Scope**:
  - Add lightweight offline military/USAF dictionary + common confusable-word checker inspired by AFH 33-337 p. 190 (*Spell Chequer*).
  - Detect weak modifiers (`very`, `extremely`, `really`, `basically`), passive voice patterns, and common military-writing errors (`affect`/`effect`, `ensure`/`insure`, `principal`/`principle`, `advise`/`advice`).
- **Acceptance Criteria**: Unit tests verifying zero false positives on USAF ranks, office symbols, and acronyms.

---

## Wave 2 — Precision PDF/DOCX Exporters & CMS/PKCS#7 PDF Signing

### `T8`: Pixel-Accurate PDF Exporter
- **Owner Crate**: `crates/mfr-export` (module `pdf.rs`)
- **Depends On**: `T1` (`mfr-layout`)
- **Scope**:
  - Implement `PdfExporter` using `pdf-writer` consuming `RenderedDocument` from `mfr-layout`.
  - Render US Letter pages with exact Times-Roman / Times-Bold / Times-Italic metrics, Copperplate/sans-bold letterhead, optional vector/PNG DoD seal, underlined Level 5/6 paragraph labels, continuation page numbers at `0.5"` top flush right, and exact `4.5"` signature block coordinates.
  - Optionally reserve an unsigned PDF AcroForm `/Sig` field at `SignatureRect` so exported PDFs are immediately signable in Adobe Acrobat *or* by `mfr-sign`.
- **Acceptance Criteria**: Generates valid PDF 1.7 bytes verified by a PDF parser/inspector test; multi-page MFRs have page numbers starting on page 2 only.

### `T9`: Native Word (`.docx`) Exporter
- **Owner Crate**: `crates/mfr-export` (module `docx.rs`)
- **Depends On**: `T1` (`mfr-layout`)
- **Scope**:
  - Implement `DocxExporter` using `docx-rs`.
  - Produce clean, editable `.docx` files with exact twip margins (`1440` twips = 1"), `Times New Roman` 12pt (or auto-fit 11pt/10pt), exact tab stops for `MEMORANDUM FOR` / `FROM:` / `SUBJECT:` / `References:` / `4.5"` signature block, flush-left paragraph wrapping, letterhead header (first-page-only header), and continuation page numbers in the running header starting on page 2.
- **Acceptance Criteria**: Generates valid `.docx` ZIP archives with verified `word/document.xml` structure for MFR and Official Memo.

### `T10`: PDF CMS/PKCS#7 Incremental Digital Signing (CAC / PAdES)
- **Owner Crate**: `crates/mfr-sign` (module `pdf_sign.rs`)
- **Depends On**: `T6`, `T8`
- **Scope**:
  - Implement `sign_pdf_bytes()` using PDF incremental updates (`%%EOF` append) with `/ByteRange` placeholder, SHA-256 digest computation, `SmartCardProvider::sign_sha256_digest()`, and DER-encoded CMS `SignedData` (`/SubFilter /adbe.pkcs7.detached`) embedding the signer's X.509 certificate chain.
  - Generate the visible signature appearance XObject (`Digitally signed by LAST.FIRST.MIDDLE.EDIPI\nDate: YYYY.MM.DD HH:MM:SS -07'00'`) at `request.rect`.
  - Verify **dual-signing**: signing an already-signed PDF appends a second incremental signature without breaking the first signature's byte range.
- **Acceptance Criteria**: Integration test signing a PDF generated by `T8` using `MockSmartCardProvider` (both single and dual signature) and verifying cryptographic validity of the CMS `SignedData` over the `/ByteRange`.

---

## Wave 3 — GPUI Minimalist Interactive Desktop App (`crates/mfr-app`)

### `T11`: Keyboard-First Structured Heading & Outline Editor
- **Owner Crate**: `crates/mfr-app` (modules `editor/`, `text_input.rs`)
- **Depends On**: `T4`
- **Scope**:
  - Build a crisp, zero-lag GPUI text input & multi-line paragraph editor component with full selection, clipboard (`Cmd/Ctrl+C/V/X`), undo/redo (`Cmd/Ctrl+Z/Shift+Z`), and cursor navigation.
  - Wire keyboard-first outline shortcuts:
    - `Tab` / `Shift+Tab` to indent/outdent paragraph depth (`0..=6`) with live renumbering.
    - `Enter` to insert next sibling paragraph; `Enter` on empty subparagraph to outdent.
    - `Backspace` at start of empty paragraph to delete and focus previous.
    - Auto-expand `today` in Date field; inline Title Case quick-fix pill on `SUBJECT:`.
  - Support toggling Document Kind (`MFR`, `Official Memo`, `Explanatory`, `Compact`, `IN TURN`, `Indorsement`) and editing `References`, `Attachments`, `cc:`, `DISTRIBUTION:`, and `Authority Line`.
- **Acceptance Criteria**: Smooth 120 FPS typing, full keyboard navigation without touching the mouse, live `recompute()` on every edit.

### `T12`: Pixel-Accurate GPUI Live US Letter Preview
- **Owner Crate**: `crates/mfr-app` (module `preview.rs`)
- **Depends On**: `T1`
- **Scope**:
  - Render `RenderedDocument` pages from `mfr-layout` as scrollable, zoomable US Letter sheets (`Cmd/Ctrl+=/-`, Fit-to-Width).
  - Toggleable subtle margin/alignment guides (`Cmd/Ctrl+Shift+G`) showing `1.0"` margins, `1.75"` date line, and `4.5"` signature axis.
  - Clicking any paragraph or element in the preview focuses the corresponding editor field.
- **Acceptance Criteria**: Visual parity between GPUI preview and `T8` PDF output; smooth scrolling across multi-page memos.

### `T13`: Personnel Cache Manager & Quick Signature Picker Modal
- **Owner Crate**: `crates/mfr-app` (module `modals/people.rs`)
- **Depends On**: `T3`, `T6`
- **Scope**:
  - Build `Cmd/Ctrl+Shift+S` fuzzy-search Personnel Picker modal (frecency-sorted) to insert cached people into:
    - Primary Signature Block, Dual Signature (auto-ordered junior/senior), `MEMORANDUM FOR`, `ATTENTION:`, `FROM:`, `cc:`, or Contact Paragraph.
  - Build lightweight Add/Edit Person form + `"Set as Default Author"` toggle + `"Import from CAC"` button (reads connected smart card CN/email via `mfr-sign`).
  - Add `"Save to People"` quick-pill whenever an uncached person is typed into a signature block.
- **Acceptance Criteria**: Inserting a signature block from cache takes `< 3` keystrokes (`Cmd+Shift+S` → type 2 letters → `Enter`).

### `T14`: Command Palette, Diagnostics Drawer & Template Gallery
- **Owner Crate**: `crates/mfr-app` (modules `modals/palette.rs`, `modals/templates.rs`, `diagnostics.rs`)
- **Depends On**: `T2`, `T3`
- **Scope**:
  - **`Cmd/Ctrl+K` Command Palette**: Fuzzy-searchable actions for all commands (New from Template, Export PDF/DOCX/MD/TXT, Sign with CAC, Insert Signature, Toggle Preview/Sidebar/Theme/Guides, Apply All Auto-Fixes, Toggle Letterhead).
  - **Diagnostics Drawer**: Clicking the bottom status bar linter pill opens a sleek bottom drawer listing violations with AFH 33-337 page citations, click-to-jump, and one-click `"Fix"` buttons.
  - **Template Gallery (`Cmd/Ctrl+N`)**: Minimalist modal showing built-in + custom templates with `"Save Current as Template"`.
- **Acceptance Criteria**: Every action reachable via keyboard; one-click auto-fix immediately clears the diagnostic and updates preview.

### `T15`: Export & CAC Signing Flow UI
- **Owner Crate**: `crates/mfr-app` (module `modals/export_sign.rs`)
- **Depends On**: `T8`, `T9`, `T10`
- **Scope**:
  - Build unified Export modal (`Cmd/Ctrl+E`) with format selector (`PDF`, `PDF + Sign with CAC`, `DOCX`, `Markdown`, `Plain Text`, `Copy to Clipboard`) and native OS save dialog (`rfd`).
  - When `PDF + Sign with CAC` is selected:
    - Automatically lists connected smart card signing certificates (Subject CN, Issuer, Expiration) with a `"Refresh Reader"` button.
    - Prompts for smart card PIN in a masked input (never stored), runs signing on a background GPUI executor so the UI never freezes, and confirms successful cryptographic signature with save path.
  - Warn (with override option) if the document has unresolved `Error`-severity Tongue & Quill violations before exporting/signing.
- **Acceptance Criteria**: End-to-end export for all 4 formats + CAC signing workflow tested with `MockSmartCardProvider`.

---

## Wave 4 — MCP Server, Live Sync, Packaging & End-to-End QA

### `T16`: Native App Bundling, Window Icon, Live MCP Sync & Auto-Save Persistence
- **Owner Crate**: `crates/mfr-app` + packaging scripts
- **Depends On**: Wave 3
- **Scope**:
  - Wire `LocalStore` into `WorkspaceView` for real auto-save (debounced 500ms) and document library switching (`Cmd/Ctrl+O`).
  - Poll SQLite `PRAGMA data_version` (~1.5s or on window focus) so edits made by external MCP agents appear live in the GPUI window without clobbering unsaved keystrokes.
  - Add `"Copy MCP Config"` command to the Command Palette.
  - Bundle `assets/icon.icns` (macOS `.app` bundle `Info.plist`) along with both `mfr-app` and `mfr-mcp` binaries.
  - Add GitHub Actions CI workflow (`.github/workflows/ci.yml`) running `cargo test --workspace` and `cargo clippy --workspace`.

### `T17`: End-to-End AFH 33-337 Golden Test Suite, MCP E2E & Performance Benchmarks
- **Owner Crate**: Workspace integration tests (`tests/`)
- **Depends On**: Wave 3, `T18`
- **Scope**:
  - Build golden test fixtures reproducing the exact example memorandums from AFH 33-337 pp. 178–189 (Official Memo, Subdividing Paragraphs, Indorsement, IN TURN, AAR, Trip Report, Separate-Page MFR, Explanatory Note MFR, Compact Note MFR).
  - Assert zero false-positive lint errors on all golden examples and benchmark lint (`< 1ms`), layout (`< 2ms`), and PDF/DOCX export (`< 50ms`).
  - Add end-to-end MCP `stdio` test driving `mfr-mcp` from `initialize` through `create_document` → `set_paragraphs` → `lint_document` → `apply_fixes` → `export_document` and verifying 0 AFH 33-337 errors.

### `T18`: Pure-Rust MCP Server (`mfr-mcp`) & Full Authoring Tool Suite
- **Owner Crate**: `crates/mfr-mcp` (new crate)
- **Depends On**: Wave 2
- **Scope**:
  - Implement a zero-bloat synchronous JSON-RPC 2.0 `stdio` MCP server (`mfr-mcp`, pure `std::io` + `serde_json`, no `tokio`).
  - Expose full tool parity: documents CRUD + FTS5 search, outline manipulation, `lint_document`, `apply_fixes`, `get_layout_metrics`, personnel cache + single/dual signature application, templates, multi-format `export_document` (with `fail_on_lint_errors: true` default guardrail), and CAC certificate discovery + safe `/Sig` PDF prep (never accepting raw PINs over MCP).
- **Acceptance Criteria**: Comprehensive unit and stdio JSON-RPC round-trip tests for all tools; zero warnings.

### `T19`: MCP Resources (AFH 33-337 Guide), Guided Prompts & Client Setup Docs
- **Owner Crate**: `crates/mfr-mcp` (`resources.rs`, `prompts.rs`) + `docs/MCP.md`
- **Depends On**: `T18`
- **Scope**:
  - Implement MCP Resources (`mfr://rules/afh33-337`, `mfr://templates`, `mfr://personnel`, `mfr://documents/{id}`) and Guided Prompts (`draft_mfr`, `review_mfr`, `convert_notes_to_mfr`).
  - Write `docs/MCP.md` with copy-paste configs for T3 Code, Claude Desktop, Cursor, and CLI agents.
- **Acceptance Criteria**: Unit tests covering `resources/list`, `resources/read`, `prompts/list`, and `prompts/get`; zero warnings.
