# MFR Studio — Copy-Paste Agent Prompts

> **How to run:**
> - **Wave 1 (`T1`–`T7`)**: Launch all 7 agents in parallel right now — they touch completely disjoint crates/modules.
> - **Wave 2 (`T8`–`T10`)**: Launch after Wave 1 is merged.
> - **Wave 3 (`T11`–`T15`)**: Launch after Wave 2 is merged.
> - **Wave 4 (`T16`–`T19`)**: Launch after Wave 3 is merged (`T18` can even start right after Wave 2).

---

## Wave 1 — Run in Parallel Now

### Prompt `T1` — AFH 33-337 Layout & Pagination Engine (`mfr-layout`)
```text
You are assigned Task T1 in `/Users/eli/projects/mfr_tool_2`: Full AFH 33-337 Layout & Pagination Engine.

Read `SPEC.md` (especially §2.2–§2.6) and `TASKS.md` (Task T1) before starting.

Ownership & Boundaries:
- You ONLY modify `crates/mfr-layout/` (and workspace `Cargo.toml` only if strictly necessary). Do not edit other crates.
- Minimal Dependency Policy: Use zero new external crates if possible (pure Rust + `mfr-core`).

Deliverables:
1. Implement a deterministic US Letter (612 × 792 pt) layout engine producing `RenderedDocument { pages: Vec<RenderedPage>, metrics: LayoutMetrics }`, where each `RenderedPage` contains positioned drawable elements (letterhead lines, optional seal rect, page number, header fields, wrapped paragraph lines with exact indentation and underlined label flags, authority line, signature block(s), attachments, cc:, distribution, AFD) AND exact `SignatureRect` coordinates (primary 4.5" right-side and optional junior left-margin dual signature) for PDF signing.
2. Enforce all AFH 33-337 geometry rules:
   - Letterhead on Page 1 only (line 1 centered 0.625" from top, 12pt; line 2 centered 3pt below, 10.5pt).
   - Date at 1.75" from top, flush right.
   - Dynamic margins (≥20 lines = 1.0", 10–19 = 1.25", 1–9 = 1.5") when `doc.auto_margins` is true; strict 1.0" when false.
   - 7-level paragraph label alignment (`1.`, `a.`, `(1)`, `(a)`, underlined `1`, underlined `a`, `[1]`), with ALL continuation lines (line 2+) wrapping flush to the left margin.
   - Continuation pages: page number at 0.5" from top flush right starting at page 2 (never page 1; obey `show_page_numbers_on_two_page` on 2-page docs, mandatory on 3+ pages), text starting 4 lines below page number.
   - Widow/orphan protection: ≥2 lines per page, avoid splitting <4-line paragraphs, and NEVER orphan the signature block alone on a continuation page (auto-scale uniformly 12pt → 11pt → 10pt when `doc.auto_fit_font` is true).
   - Attachments overflow rule: never split attachment list across pages; emit `# Attachments (listed on next page)` + separate attachment page when needed.
3. Keep `compute_layout_metrics(&MfrDocument) -> LayoutMetrics` backward-compatible so existing crates continue compiling cleanly.
4. Add thorough unit tests covering short memos, multi-page continuation numbering, 7-level alignment, flush-left wrap, dual signatures, attachment page overflow, and orphan-signature font scaling.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

### Prompt `T2` — Tongue & Quill Linter & Auto-Fix Engine (`mfr-lint`)
```text
You are assigned Task T2 in `/Users/eli/projects/mfr_tool_2`: Complete Tongue & Quill Linter & Auto-Fix Engine.

Read `SPEC.md` (§2 and §3) and `TASKS.md` (Task T2) before starting.

Ownership & Boundaries:
- You ONLY modify `crates/mfr-lint/`. Do not edit `crates/mfr-lint/src/style.rs` (reserved for Task T7) and do not edit other crates.
- Minimal Dependency Policy: Add ZERO new external dependencies — implement all checks with Rust `std`.

Deliverables:
1. Implement all structural/formatting rules in `SPEC.md §3`:
   - `TNQ-HDR-001`: Separate-page/explanatory/compact MFR must not include `FROM:`.
   - `TNQ-HDR-002`: `SUBJECT:` must be in Title Case.
   - `TNQ-HDR-003`: Military date format consistency (no mixed abbreviated month + 4-digit year).
   - `TNQ-HDR-004`: Warn when 2+ personal names appear in `SUBJECT:` (AFH 33-337 p. 167).
   - `TNQ-HDR-005`: `FROM:` city/state/ZIP line must have no comma between city & state and 2 spaces before ZIP+4.
   - `TNQ-HDR-006`: Warn when `HQ` is used with MAJCOM Commander (`CC`) or Vice Commander (`CV`).
   - `TNQ-BODY-001`..`004`: Single-paragraph numbering check, orphan subparagraph check (`a.` without `b.`), depth > 7 check, missing contact info in last paragraph of Official Memorandums.
   - `TNQ-SIG-001`..`005`: Spell out Colonel/General Officer ranks, orphan signature block, forbidden phrases (`for`, `in the absence of`, `Acting` + `Commander`), signature > 3 lines or academic/legal degrees (`PhD`, `JD`, `MBA`), inappropriate Authority Line (`FOR THE COMMANDER` when Commander signs or addressed outside DoD).
   - `TNQ-ATCH-001`..`002`: Vague attachment wording (`as stated`, `a/s`), attachment listed in closing never referenced in body (or vice versa).
2. Implement corresponding `FixAction` variants and `apply_fix(&mut MfrDocument, &FixAction)` handlers for every auto-fixable rule, plus `apply_all_safe_fixes(&mut MfrDocument, &LayoutMetrics) -> usize` and `lint_summary(&[Diagnostic])`.
3. Ensure a full lint pass on a 5-page MFR runs in < 1ms.
4. Write comprehensive unit tests covering positive, negative, and round-trip auto-fix cases for every rule ID.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

### Prompt `T3` — SQLite Personnel Cache, Document Library & Custom Templates (`mfr-store`)
```text
You are assigned Task T3 in `/Users/eli/projects/mfr_tool_2`: Personnel Cache, Document Library & Custom Templates Store.

Read `SPEC.md` (§4, §5.1, §7) and `TASKS.md` (Task T3) before starting.

Ownership & Boundaries:
- You ONLY modify `crates/mfr-store/`. Do not edit other crates.
- Minimal Dependency Policy: Use only existing dependencies (`rusqlite`, `serde`, `serde_json`, `uuid`, `chrono`, `directories`, `thiserror`). Do NOT add any new crates.

Deliverables:
1. Extend `LocalStore` schema migrations cleanly (versioned via `PRAGMA user_version`):
   - Add SQLite FTS5 virtual table (`documents_fts`) indexing `subject`, flattened body text, `memorandum_for`, and `tags`, kept in sync on `save_document` and `delete_document`. Add `search_documents(&self, query: &str) -> Result<Vec<MfrDocument>>`.
   - Complete Personnel Cache CRUD: `upsert_person`, `get_person`, `delete_person`, `get_default_author`, `set_default_author(id)` (atomic single-default transaction), `record_person_use(id)` (increments `use_count` & updates `last_used_at` for frecency sorting), `export_personnel_json()`, and `import_personnel_json(&str)` (idempotent upsert).
   - Add `custom_templates` table + `save_custom_template`, `list_custom_templates`, `delete_custom_template`.
   - Add `autosave_snapshots` table (`save_autosave`, `load_latest_autosave`, `clear_autosave`) for crash recovery.
2. Add thorough in-memory SQLite unit tests covering FTS5 search, frecency ranking, atomic default-author switching, JSON import/export, custom templates, and autosave recovery.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

### Prompt `T4` — Core Document Operations, `.mfr.json` Format & Rank/Template Helpers (`mfr-core`)
```text
You are assigned Task T4 in `/Users/eli/projects/mfr_tool_2`: Core Document Helpers, `.mfr.json` Schema & Outline Operations.

Read `SPEC.md` (§2, §4, §5.1) and `TASKS.md` (Task T4) before starting.

Ownership & Boundaries:
- You ONLY modify `crates/mfr-core/`. Do not edit other crates.
- Minimal Dependency Policy: Add `serde_json.workspace = true` to `crates/mfr-core/Cargo.toml` ONLY if needed for `.mfr.json` helpers; add NO new external crates.

Deliverables:
1. Add versioned `.mfr.json` file envelope (`MfrFileEnvelope { schema_version: u32, document: MfrDocument }`) with `to_json_pretty()` and `from_json()` (validating schema version).
2. Add ergonomic, panic-free outline manipulation methods on `MfrDocument`:
   - `insert_paragraph_after(idx, depth, text) -> usize`
   - `indent_paragraph(idx)` (clamped to max depth `6` and `<= prev.depth + 1`)
   - `outdent_paragraph(idx)` (clamped to `0`)
   - `delete_paragraph(idx)` (always keeps at least 1 paragraph)
   - `move_paragraph_up(idx)` / `move_paragraph_down(idx)`
3. Add `set_document_kind(&mut self, new_kind: DocumentKind, author: Option<&PersonRecord>)` that automatically adjusts `FROM:`, `memorandum_for`, and reformats the signature block between 2-line MFR and 3-line Official Memo formats.
4. Add `order_dual_signatures<'a>(a: &'a PersonRecord, b: &'a PersonRecord) -> (&'a PersonRecord, &'a PersonRecord)` returning `(junior_left, senior_right)` per AFH 33-337 p. 170.
5. Add `expand_template_variables(doc: &mut MfrDocument, author: Option<&PersonRecord>)` expanding `{{TODAY}}`, `{{AUTHOR_NAME}}`, `{{AUTHOR_ORG}}`, `{{AUTHOR_DSN}}`, `{{AUTHOR_EMAIL}}`, and add `add_indorsement(&mut self, office_symbol, memorandum_for)` for `IndorsementMemo`.
6. Write unit tests covering all new methods and edge cases.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

### Prompt `T5` — Markdown & Plain-Text Exporters + Smart Clipboard Formatter (`mfr-export`)
```text
You are assigned Task T5 in `/Users/eli/projects/mfr_tool_2`: Markdown & Plain-Text Exporters + Clipboard Formatter.

Read `SPEC.md` (§2, §5.2) and `TASKS.md` (Task T5) before starting.

Ownership & Boundaries:
- You ONLY modify `crates/mfr-export/` (create `src/markdown.rs` and `src/plaintext.rs`, wire them in `src/lib.rs`). Leave `Pdf` and `Docx` variants returning their stub errors (assigned to Tasks T8 & T9).
- Minimal Dependency Policy: Pure Rust `std` only — add ZERO new external dependencies.

Deliverables:
1. Implement `PlainTextExporter` in `src/plaintext.rs` supporting:
   - All 6 `DocumentKind` variants (including `MfrExplanatoryNote` with `MEMO FOR RECORD` + right-aligned short date, `MfrCompactNote` with `MR: ...`, `InTurnMemo` with aligned `IN TURN`, and `IndorsementMemo`).
   - Exact 78-column word wrapping with flush-left continuation lines on all paragraph depths.
   - `References:`, `Authority Line`, `SignatureBlock` (including dual signature left/right and `//SIGNED//`), `Attachment:` / `# Attachments:`, `cc:`, `DISTRIBUTION:`, and `AFD`.
2. Implement `MarkdownExporter` in `src/markdown.rs` producing clean, readable Markdown with YAML-like or clean metadata header, hierarchical numbered body, signature block, attachments, and `cc:`.
3. Add `export_clipboard_text(doc: &MfrDocument) -> String` optimized for pasting cleanly into email or Word.
4. Add golden/snapshot unit tests for Separate-Page MFR, Official Memo, Explanatory Note, and Compact Note in both Plain Text and Markdown.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

### Prompt `T6` — Smart Card / CAC Hardware Discovery & Signing Backends (`mfr-sign`)
```text
You are assigned Task T6 in `/Users/eli/projects/mfr_tool_2`: Smart Card / CAC Hardware Discovery & Signing Backends.

Read `SPEC.md` (§5.3) and `TASKS.md` (Task T6) before starting.

Ownership & Boundaries:
- You ONLY modify `crates/mfr-sign/` (create `src/pkcs11.rs`, `src/macos.rs`, `src/windows.rs`, `src/mock.rs`, and wire in `src/lib.rs`). Leave `sign_pdf_bytes` as a stub (assigned to Task T10).
- Minimal Dependency Policy: Keep dependencies razor-thin (`zeroize` for PIN wiping; minimal platform FFI / `cryptoki` only behind target/feature gates so unused platform crates never compile). Never add `tokio` or heavy TLS stacks.

Deliverables:
1. Implement `SmartCardProvider` backends:
   - `macos.rs` (`#[cfg(target_os = "macos")]`): Native Security.framework / CryptoTokenKit discovery (`SecItemCopyMatching` for hardware token identities) and SHA-256 signing (`SecKeyCreateSignature`).
   - `windows.rs` (`#[cfg(target_os = "windows")]`): Native CryptoAPI / CNG (`CertOpenSystemStoreW("MY")` + `NCryptSignHash`).
   - `pkcs11.rs` (optional feature `pkcs11`, default off or lightweight dynamic loader): Cross-platform PKCS#11 support for OpenSC (`opensc-pkcs11.dylib`/`.so`/`.dll`) and ActivClient.
   - `default_provider() -> Box<dyn SmartCardProvider>` selecting the best native backend for the current OS.
2. Filter discovered certificates to valid, non-expired Digital Signature certificates (`digitalSignature` / `nonRepudiation` Key Usage, excluding Email Encryption & PIV Auth certs).
3. Wrap PINs in `Zeroizing<String>` so PIN memory is immediately wiped after every signing call and never logged.
4. Add a `MockSmartCardProvider` (available under `#[cfg(any(test, feature = "mock"))]` using a deterministic test keypair) so UI and PDF-signing tests work without a physical CAC reader.
5. Add unit tests verifying certificate filtering, PIN error handling, `MockSmartCardProvider` signing, and `parse_dod_cn`.

Verification: Run `cargo test --workspace` (and `cargo test -p mfr-sign --all-features`) and ensure zero warnings.
```

---

### Prompt `T7` — Military-Aware Spell Check & Style Checker (`mfr-lint/src/style.rs`)
```text
You are assigned Task T7 in `/Users/eli/projects/mfr_tool_2`: Military-Aware Style & Confusable-Word Checker.

Read `SPEC.md` (§3 — `TNQ-STYLE-001`, `TNQ-STYLE-002`, §5.2) and `TASKS.md` (Task T7) before starting.

Ownership & Boundaries:
- Create `crates/mfr-lint/src/style.rs` and add ONLY `pub mod style;` + a single call `style::lint_style(doc, &mut diags);` in `crates/mfr-lint/src/lib.rs` (keep edits to `lib.rs` minimal to avoid conflicts with Task T2).
- Minimal Dependency Policy: Pure Rust `std` only — ZERO new dependencies.

Deliverables:
1. Implement `TNQ-STYLE-001`: Flag weak/wordy modifiers (`very`, `extremely`, `really`, `basically`, `actually`, `literally` — AFH 33-337 p. 162) and common passive-voice constructions (`was/were/been + -ed` heuristics) as `Severity::Info` with concise suggestions.
2. Implement `TNQ-STYLE-002`: Detect unexpanded ALL-CAPS acronyms on first use (2–6 uppercase letters) while excluding a comprehensive built-in USAF/DoD whitelist (`USAF`, `USSF`, `DoD`, `MFR`, `MR`, `AFI`, `AFMAN`, `AFH`, `AFPD`, `OPR`, `OCR`, `MAJCOM`, `TDY`, `DSN`, `CAC`, `PIV`, `CUI`, `FOUO`, `NCO`, `NCOIC`, `SNCO`, `CC`, `CV`, `CD`, `DO`, `XP`, `JA`, `SE`, `PA`, `IG`, `HQ`, `CONUS`, `OCONUS`, `NOTAL`, `NIPR`, `SIPR`, `US`, `UN`, `IAW`, `EOF`, `POC`, etc.) and any acronym defined earlier as `Full Name (ACRO)`.
3. Implement `TNQ-STYLE-003` (AFH 33-337 p. 190 *Spell Chequer*): Detect high-risk military-writing confusables/typos (e.g., `affect`/`effect` hints, `insure`/`ensure`, `principal`/`principle`, `advise`/`advice`, `compliment`/`complement`, `stationary`/`stationery`, `its`/`it's` patterns, repeated duplicate words like `the the`).
4. Add unit tests verifying zero false positives on USAF ranks, office symbols (`79 FS/DO`), and whitelisted acronyms.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

## Wave 2 — Run in Parallel After Wave 1 Merges

### Prompt `T8` — Pixel-Accurate PDF Exporter (`mfr-export/src/pdf.rs`)
```text
You are assigned Task T8 in `/Users/eli/projects/mfr_tool_2`: Pixel-Accurate AFH 33-337 PDF Exporter.

Read `SPEC.md` (§2.2–§2.6, §7) and `TASKS.md` (Task T8) before starting.

Ownership & Boundaries:
- Create `crates/mfr-export/src/pdf.rs` and wire `ExportFormat::Pdf` in `crates/mfr-export/src/lib.rs`.
- Minimal Dependency Policy: Add ONLY `pdf-writer = "0.15"` to `Cargo.toml` / `crates/mfr-export/Cargo.toml`. Do NOT add `printpdf`, `azul`, `typst`, or `image`.

Deliverables:
1. Implement `PdfExporter` consuming `RenderedDocument` from `mfr-layout` (`T1`) and emitting valid PDF 1.7 bytes using `pdf-writer` with built-in PDF Type1 standard fonts (`Times-Roman`, `Times-Bold`, `Times-Italic`, `Helvetica-Bold` for letterhead).
2. Render exact AFH 33-337 geometry:
   - US Letter (612 × 792 pt), Page 1 letterhead (optional pre-printed reserve or plain bond), optional simple vector seal placeholder if `show_seal` is true.
   - Exact `1.75"` date right-aligned, `MEMORANDUM FOR`, `ATTENTION:`, `FROM:`, `SUBJECT:`, `References:`, all 7 paragraph depths (including underlined Level 5 & Level 6 labels), flush-left wrapping, Authority Line, Signature Block (single & dual), Attachments, `cc:`, `DISTRIBUTION:`, AFD.
   - Continuation pages: plain bond, page number `0.5"` top flush right starting at page 2, text starting 4 lines below.
3. Support an option `reserve_signature_field: bool` that creates an unsigned AcroForm `/Sig` widget at `RenderedDocument`'s `SignatureRect` so exported PDFs can be signed in Adobe Acrobat or by `mfr-sign` (`T10`).
4. Add tests validating PDF header (`%PDF-1.7`), `%%EOF`, page count matching `RenderedDocument`, and presence of expected text operators for 1-page MFR and multi-page Official Memo.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

### Prompt `T9` — Native Word (`.docx`) Exporter (`mfr-export/src/docx.rs`)
```text
You are assigned Task T9 in `/Users/eli/projects/mfr_tool_2`: Native Word (`.docx`) Exporter.

Read `SPEC.md` (§2.2–§2.6, §7) and `TASKS.md` (Task T9) before starting.

Ownership & Boundaries:
- Create `crates/mfr-export/src/docx.rs` and wire `ExportFormat::Docx` in `crates/mfr-export/src/lib.rs`.
- Minimal Dependency Policy: Use `docx-rs = { version = "0.4", default-features = false }` (CRITICAL: keep `default-features = false` so `image`/`rav1e`/`exr`/`tiff` are NOT pulled in!) OR write minimal OOXML directly with a tiny `zip` writer. Keep compile time fast.

Deliverables:
1. Implement `DocxExporter` producing clean, fully editable `.docx` files compliant with AFH 33-337:
   - US Letter page size (`12240 × 15840` twips) with dynamic margins from `mfr-layout` (`1440` twips = 1").
   - `Times New Roman` 12pt (or auto-fit 11pt/10pt) black ink.
   - First-page-only header for Computer-Generated Letterhead (`Copperplate Gothic Bold` 12pt / 10.5pt); running header for continuation pages with right-aligned page number starting at page 2 (`differentFirstPage`).
   - Exact spacing/tab stops for Date, `MEMORANDUM FOR  `, `ATTENTION:`, `FROM:  `, `SUBJECT:  ` (hanging indent under first word), `References:`, 7-level body paragraphs (first-line indent only, flush-left wrap, underlined Level 5/6 labels), `4.5"` (`6480` twips) Authority Line & Signature Block (and dual-signature table/tabs), Attachments, `cc:`, `DISTRIBUTION:`, AFD.
   - `keep_next` / `keep_lines` paragraph properties to prevent orphaned signature blocks in Word.
2. Add unit tests verifying valid ZIP/.docx structure and inspecting `word/document.xml` for MFR and Official Memo fixtures.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

### Prompt `T10` — PDF CMS/PKCS#7 Incremental Digital Signing (`mfr-sign/src/pdf_sign.rs`)
```text
You are assigned Task T10 in `/Users/eli/projects/mfr_tool_2`: PDF CMS/PKCS#7 Incremental Digital Signing (CAC / PAdES).

Read `SPEC.md` (§5.3) and `TASKS.md` (Task T10) before starting.

Ownership & Boundaries:
- Create `crates/mfr-sign/src/pdf_sign.rs` and wire `sign_pdf_bytes()` in `crates/mfr-sign/src/lib.rs`.
- Minimal Dependency Policy: Use lightweight pure-Rust crypto/ASN.1 crates (`sha2`, `der`, `cms` or minimal DER builder) with `default-features = false` where possible. Do NOT pull in `openssl` or `ring` if avoidable.

Deliverables:
1. Implement `sign_pdf_bytes(pdf_bytes, provider, request, pin) -> Result<Vec<u8>>`:
   - Appends a standards-compliant PDF incremental update (`%%EOF`) preserving the original PDF bytes intact (so dual-signing works without invalidating prior signatures!).
   - Creates a `/Type /Sig` dictionary with `/Filter /Adobe.PPKLite`, `/SubFilter /adbe.pkcs7.detached`, `/ByteRange [0 ... ... ...]`, `/Contents <hex...>`, `/M (D:YYYYMMDDHHmmSSZ)`, optional `/Reason` & `/Location`.
   - Generates a clean visible appearance XObject (`/AP << /N ... >>`) at `request.rect` rendering:
     `Digitally signed by <SUBJECT_CN>`
     `Date: <YYYY.MM.DD HH:MM:SS UTC>`
   - Computes SHA-256 over the two `/ByteRange` slices, signs via `provider.sign_sha256_digest(&request.cert_id, pin, &digest)`, constructs DER-encoded CMS `SignedData` embedding the signer's leaf certificate, and patches `/Contents` in place.
2. Add integration tests that take a real PDF from `mfr-export` (`T8`), sign it with `MockSmartCardProvider` (`T6`), verify the `/ByteRange` + CMS `SignedData` structure, AND test **dual-signing** (signing the already-signed PDF a second time) ensuring both signatures remain valid.

Verification: Run `cargo test --workspace` and ensure all tests pass with zero warnings.
```

---

## Wave 3 — Run in Parallel After Wave 2 Merges

### Prompt `T11` — GPUI Keyboard-First Structured Heading & Outline Editor (`mfr-app`)
```text
You are assigned Task T11 in `/Users/eli/projects/mfr_tool_2`: GPUI Keyboard-First Structured Heading & Outline Editor.

Read `SPEC.md` (§2, §5.2, §6) and `TASKS.md` (Task T11) before starting.

Ownership & Boundaries:
- Create `crates/mfr-app/src/text_input.rs` and `crates/mfr-app/src/editor.rs`, and wire the center editor pane in `crates/mfr-app/src/workspace.rs`. Do NOT build preview (`T12`) or modals (`T13`–`T15`).
- Minimal Dependency Policy: Pure `gpui 0.3` primitives only — do NOT add `gpui-component` or any external UI library.

Deliverables:
1. Build a crisp, zero-lag GPUI text input & multiline paragraph editor (`TextInput` / `OutlineEditor`) supporting cursor movement, text selection, clipboard (`Cmd/Ctrl+C/V/X`), and undo/redo (`Cmd/Ctrl+Z/Shift+Z`).
2. Wire keyboard-first AFH 33-337 outline authoring:
   - `Tab` / `Shift+Tab` indents/outdents paragraph depth (`0..=6`) via `mfr-core` (`T4`) and immediately renumbers.
   - `Enter` inserts a new sibling paragraph at the same depth; `Enter` on an empty subparagraph outdents automatically.
   - `Backspace` at index 0 of an empty paragraph removes it and focuses the previous paragraph.
   - Typing `today` in the Date field expands to today's formatted military date; show an inline Title Case quick-fix pill on `SUBJECT:` if `TNQ-HDR-002` triggers.
3. Provide compact minimalist editors for: Document Kind switcher, Letterhead mode, Date & DateFormat, `MEMORANDUM FOR`, optional `ATTENTION:`, `FROM:` (auto-hidden on MFR), `SUBJECT:`, `References`, `Authority Line`, `Signature Block` (primary + optional dual + `//SIGNED//` toggle), `Attachments`, `cc:`, and `DISTRIBUTION:`.
4. Call `recompute()` on every edit so preview and linter update live at 120 FPS.

Verification: Run `cargo test --workspace` and `cargo check -p mfr-app` with zero warnings.
```

---

### Prompt `T12` — Pixel-Accurate GPUI Live US Letter Preview (`mfr-app/src/preview.rs`)
```text
You are assigned Task T12 in `/Users/eli/projects/mfr_tool_2`: Pixel-Accurate GPUI Live US Letter Preview.

Read `SPEC.md` (§2.2–§2.6, §6) and `TASKS.md` (Task T12) before starting.

Ownership & Boundaries:
- Create `crates/mfr-app/src/preview.rs` and replace `render_preview` in `crates/mfr-app/src/workspace.rs` with your `PreviewView`.
- Minimal Dependency Policy: Pure `gpui 0.3` + `mfr-layout` only — ZERO new dependencies.

Deliverables:
1. Render `RenderedDocument` pages from `mfr-layout` (`T1`) as crisp, scrollable US Letter sheets scaled cleanly to fit the preview pane, with zoom controls (`Fit`, `75%`, `100%`, `125%`, `Cmd/Ctrl+=/-`).
2. Render exact letterhead (Page 1 only), continuation page numbers (`0.5"` top right starting at Page 2), exact margins, 7-level paragraph labels (with real underline on Levels 5 & 6), flush-left wrapping, `4.5"` authority & signature block(s), attachments, `cc:`, and distribution.
3. Add toggleable subtle margin & alignment guides (`Cmd/Ctrl+Shift+G`) showing `1.0"` margins, `1.75"` date line, and `4.5"` signature axis.
4. Clicking a paragraph or header element in the preview emits a focus event to highlight/focus that element in the editor.

Verification: Run `cargo test --workspace` and `cargo check -p mfr-app` with zero warnings.
```

---

### Prompt `T13` — Personnel Cache Manager & Quick Signature Picker Modal (`mfr-app`)
```text
You are assigned Task T13 in `/Users/eli/projects/mfr_tool_2`: Personnel Cache Manager & Quick Signature Picker Modal.

Read `SPEC.md` (§4, §5.3, §6) and `TASKS.md` (Task T13) before starting.

Ownership & Boundaries:
- Create `crates/mfr-app/src/modals/people.rs` and wire `Cmd/Ctrl+Shift+S` + sidebar `"People"` button in `workspace.rs`.
- Minimal Dependency Policy: Pure `gpui 0.3` + `mfr-core` + `mfr-store` + `mfr-sign` only — ZERO new dependencies.

Deliverables:
1. Build a fast, minimalist `Cmd/Ctrl+Shift+S` fuzzy-search Personnel Picker modal (frecency-sorted from `LocalStore`) supporting keyboard navigation (`Up`/`Down`/`Enter`/`Esc`) to insert a cached person into:
   - Primary Signature Block (auto-formatted for current `DocumentKind`),
   - Dual Signature Block (auto-sorted junior left / senior right via `order_dual_signatures`),
   - `MEMORANDUM FOR`, `ATTENTION:`, `FROM:`, `cc:`, or Contact Paragraph.
2. Build a compact inline Add/Edit/Delete Person view inside the modal with `"Set as Default Author"` toggle and `"Import from CAC"` button (uses `mfr-sign` `default_provider()` + `parse_dod_cn` to pre-fill name & email from an inserted smart card).
3. Add a subtle `"Save to People"` pill when the user types an uncached person in the signature block.

Verification: Run `cargo test --workspace` and `cargo check -p mfr-app` with zero warnings.
```

---

### Prompt `T14` — Command Palette, Diagnostics Drawer & Template Gallery (`mfr-app`)
```text
You are assigned Task T14 in `/Users/eli/projects/mfr_tool_2`: Command Palette, Diagnostics Drawer & Template Gallery.

Read `SPEC.md` (§3, §5.1, §5.2, §6) and `TASKS.md` (Task T14) before starting.

Ownership & Boundaries:
- Create `crates/mfr-app/src/modals/palette.rs`, `crates/mfr-app/src/modals/templates.rs`, and `crates/mfr-app/src/diagnostics.rs`, wired into `workspace.rs`.
- Minimal Dependency Policy: Pure `gpui 0.3` + internal crates only — ZERO new dependencies.

Deliverables:
1. **Command Palette (`Cmd/Ctrl+K`)**: Fuzzy-searchable keyboard command launcher for: New from Template, Export PDF/DOCX/MD/TXT, Sign with CAC, Insert Signature Block, Toggle Sidebar/Preview/Theme/Margin Guides, Toggle Letterhead Mode, Apply All Auto-Fixes, Copy Formatted Text.
2. **Diagnostics Drawer**: Clicking the bottom status bar AFH 33-337 linter pill toggles a sleek bottom drawer listing all `Diagnostic` items grouped by severity with AFH 33-337 page citations, click-to-jump to target field/paragraph, and one-click `"Fix"` / `"Fix All"` buttons calling `mfr_lint::apply_fix`.
3. **Template Gallery (`Cmd/Ctrl+N`)**: Minimalist modal showing all built-in templates (`mfr-core`) + user custom templates (`mfr-store`) with `"Save Current Document as Template"`.

Verification: Run `cargo test --workspace` and `cargo check -p mfr-app` with zero warnings.
```

---

### Prompt `T15` — Export & Smart Card / CAC Signing Flow UI (`mfr-app`)
```text
You are assigned Task T15 in `/Users/eli/projects/mfr_tool_2`: Export & CAC Signing Flow UI.

Read `SPEC.md` (§5.3, §6) and `TASKS.md` (Task T15) before starting.

Ownership & Boundaries:
- Create `crates/mfr-app/src/modals/export_sign.rs` and wire `Cmd/Ctrl+E` + topbar `"Export"` button in `workspace.rs`.
- Minimal Dependency Policy: Use GPUI's built-in `cx.prompt_for_new_path(...)` native file dialog (ZERO need for `rfd`!) and `cx.background_executor()` (ZERO need for `tokio`!).

Deliverables:
1. Build a unified, minimalist Export modal (`Cmd/Ctrl+E`) offering:
   - `PDF (Print-Ready)`
   - `PDF + Sign with CAC / Smart Card`
   - `Word (.docx)`
   - `Markdown (.md)`
   - `Plain Text (.txt)`
   - `Copy Formatted Text to Clipboard`
2. If the document has unresolved `Severity::Error` Tongue & Quill diagnostics, display a compact warning banner with `"Auto-Fix Errors"` and `"Export Anyway"` options.
3. For `PDF + Sign with CAC / Smart Card`:
   - Enumerate signing certificates via `mfr-sign` on a background task, showing Subject CN, Issuer (e.g., `DOD ID CA-XX`), Expiration, and a `"Refresh Reader"` button.
   - Show a masked PIN input field (held in `Zeroizing<String>`, never saved/logged), run PDF generation + `sign_pdf_bytes` on `cx.background_executor()`, and report clear success/error feedback (invalid PIN, no card inserted, saved path).

Verification: Run `cargo test --workspace` and `cargo check -p mfr-app` with zero warnings.
```

---

## Wave 4 — Run After Wave 3 Merges

### Prompt `T16` — Persistence Wiring, Live MCP Sync, App Icon Bundling & CI (`mfr-app` + Packaging)
```text
You are assigned Task T16 in `/Users/eli/projects/mfr_tool_2`: Auto-Save Persistence, Live MCP Sync, Document Library, Native App Icon Bundling & CI.

Read `AGENTS.md`, `SPEC.md` (§5.4, §6, §7), and `TODO.txt` (TASKER 16) before starting.

Ownership & Boundaries:
- Wire `mfr-store::LocalStore` into `crates/mfr-app/src/workspace.rs`, add packaging scripts in `scripts/`, and add `.github/workflows/ci.yml`.
- Minimal Dependency Policy: Add ZERO new crate dependencies.

Deliverables:
1. Wire `LocalStore::open_default()` into `WorkspaceView`:
   - Debounced 500ms auto-save on edits using GPUI's background timer.
   - Left rail Recent MFRs list with instant search (`Cmd/Ctrl+O`), click-to-open, duplicate, and delete.
   - Load default author profile on startup so new MFRs immediately pre-fill the user's signature block.
2. Live MCP Sync:
   - Poll SQLite `PRAGMA data_version` (~1.5s or on window focus) so documents/personnel created or modified by an external `mfr-mcp` agent appear live in the open GPUI window without clobbering active unsaved edits.
   - Add a `"Copy MCP Config"` command in the Command Palette outputting ready-to-paste JSON server config for the local `mfr-mcp` binary.
3. Add macOS `.app` bundle script (`scripts/bundle_macos.sh`) packaging both `mfr-app` and `mfr-mcp` with `assets/icon.icns` and a clean `Info.plist`.
4. Add `.github/workflows/ci.yml` running `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`.

Verification: Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` with zero warnings, then merge into `main`.
```

---

### Prompt `T17` — AFH 33-337 Golden Test Suite, MCP E2E & Performance Benchmarks (`tests/`)
```text
You are assigned Task T17 in `/Users/eli/projects/mfr_tool_2`: AFH 33-337 Golden Test Suite, MCP Agent E2E & Performance Benchmarks.

Read `AGENTS.md`, `SPEC.md` (§2, §3, §5.4, §7), `TODO.txt` (TASKER 17), and reference `afh33-337.pdf` (Chapter 14, pages 178–189).

Ownership & Boundaries:
- Add workspace integration tests in `tests/`. Do not modify UI code.
- Minimal Dependency Policy: Pure `std` timing (`std::time::Instant`) — add ZERO benchmark crates.

Deliverables:
1. Create golden fixtures reproducing all AFH 33-337 Chapter 14 examples (Official Memo, Subdividing Paragraphs, Indorsement, IN TURN, AAR, Trip Report, Separate-Page MFR, Explanatory Note MFR, Compact Note MFR).
2. Assert across every golden fixture: 0 `Severity::Error` diagnostics, valid pagination (no orphaned signatures), valid PDF/DOCX/Markdown/PlainText export, and valid single & dual CAC PDF signing (`MockSmartCardProvider`).
3. Add an end-to-end MCP stdio integration test driving `mfr-mcp` (`initialize` -> `create_document` -> `update_document` -> `set_paragraphs` -> `lint_document` -> `apply_fixes` -> `export_document`) verifying an agent can produce a 0-error, print-ready MFR.
4. Assert performance budgets on a 5-page MFR: lint `< 1ms`, layout `< 2ms`, PDF/DOCX export `< 50ms`.

Verification: Run `cargo test --workspace` and `cargo test --workspace --release` with zero warnings, then merge into `main`.
```

---

### Prompt `T18` — Pure-Rust MCP Server (`crates/mfr-mcp`) & Full Authoring Tool Suite
```text
You are assigned Task T18 in `/Users/eli/projects/mfr_tool_2`: Pure-Rust MCP Server (stdio JSON-RPC 2.0) & Full Tool Suite.

Read `AGENTS.md`, `SPEC.md` (§5.4, §7), and `TODO.txt` (TASKER 18) before starting.

Ownership & Boundaries:
- Create `crates/mfr-mcp/` (lib + `mfr-mcp` binary) and register it in workspace `Cargo.toml`.
- Minimal Dependency Policy: Pure `std::io` + `serde_json` + internal workspace crates ONLY — ZERO `tokio`, ZERO async runtimes, ZERO HTTP frameworks.

Deliverables:
1. Implement a synchronous newline-delimited JSON-RPC 2.0 MCP server over `stdin`/`stdout` (protocol `2024-11-05` / `2025-03-26`) supporting `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`, plus `--db <path>` CLI override for isolated testing.
2. Expose complete tool parity with human users (with strict JSON Schemas):
   - Documents: `list_documents`, `search_documents` (FTS5), `get_document` (with layout metrics & diagnostics), `create_document`, `update_document`, `delete_document`.
   - Outline: `set_paragraphs`, `insert_paragraph`, `update_paragraph`, `delete_paragraph`, `indent_paragraph`, `outdent_paragraph`, `move_paragraph`.
   - Compliance & Layout: `lint_document`, `apply_fixes`, `get_layout_metrics`.
   - Personnel & Signatures: `search_personnel`, `upsert_person`, `delete_person`, `set_default_author`, `apply_signature_from_person` (single & dual auto-ordered), `import_person_from_cac`.
   - Templates: `list_templates`, `save_custom_template`.
   - Export & CAC Prep: `export_document` (`pdf`, `docx`, `markdown`, `plaintext`, `mfr_json` with `fail_on_lint_errors: true` default guardrail), `list_cac_certificates`, `prepare_cac_sign_pdf` (reserves AcroForm `/Sig` widget; NEVER accepts raw smart card PINs over MCP!).
3. Add comprehensive unit and in-memory stdio JSON-RPC round-trip tests covering every tool.

Verification: Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` with zero warnings, then merge into `main`.
```

---

### Prompt `T19` — MCP Resources (AFH 33-337 Guide), Guided Prompts & Client Setup Docs
```text
You are assigned Task T19 in `/Users/eli/projects/mfr_tool_2`: MCP Resources, Guided Prompts & Client Setup Docs.

Read `AGENTS.md`, `SPEC.md` (§5.4), and `TODO.txt` (TASKER 19) before starting.

Ownership & Boundaries:
- Add `crates/mfr-mcp/src/resources.rs`, `crates/mfr-mcp/src/prompts.rs` (wired into `crates/mfr-mcp/`), and `docs/MCP.md`.
- Minimal Dependency Policy: Pure `std` + `serde_json` + internal crates — ZERO new dependencies.

Deliverables:
1. Implement `resources/list`, `resources/templates/list`, and `resources/read`:
   - `mfr://rules/afh33-337`: Concise machine-readable Tongue & Quill writing & formatting guide so agents draft compliant MFRs on the first try.
   - `mfr://templates`: Built-in + custom templates catalog JSON.
   - `mfr://personnel`: Cached personnel directory JSON.
   - `mfr://documents/{id}` and `mfr://documents/{id}/text`.
2. Implement `prompts/list` and `prompts/get`:
   - `draft_mfr` (guided compliant MFR workflow with mandatory `lint_document` + `apply_fixes` loop).
   - `review_mfr` (AFH 33-337 compliance audit & fix workflow).
   - `convert_notes_to_mfr` (raw notes -> structured Separate-Page MFR).
3. Write `docs/MCP.md` with copy-paste setup configs for T3 Code, Claude Desktop, Cursor, and CLI agents.
4. Add unit tests covering all resources and prompts.

Verification: Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` with zero warnings, then merge into `main`.
```
