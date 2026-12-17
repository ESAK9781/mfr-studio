# MFR Studio (`mfr_tool`) — Product & Technical Specification

> **Design Philosophy**: Radical minimalism, zero-latency GPU-accelerated editing (GPUI), and 100% automated compliance with **AFH 33-337 (*The Tongue and Quill*, 27 May 2015)** and **AFMAN 33-326**. Airmen should focus strictly on *what* they need to document; the app handles *every* spacing, indentation, numbering, margin, date, title-case, and signature-block rule automatically.

---

## 1. Goals & Non-Goals

### Goals
- **Sub-50ms Cold Start & 120 FPS UI**: Built in pure Rust with Zed's `gpui` (`0.3.x`) — no Electron, no webview, minimal RAM footprint (~25–45 MB).
- **Zero-Friction Authoring**: Keyboard-first workflow (`Cmd/Ctrl+N` new from template, `Tab`/`Shift+Tab` indent/outdent paragraph hierarchy, `Cmd/Ctrl+K` command palette, `@` or `Cmd+Shift+S` instant signature-block insertion from cached personnel).
- **Automated Formatting**: Automatically computes margins by line count, two-space header separators, Title Case subjects, paragraph numbering (`1.` → `a.` → `(1)` → `(a)` → `1` → `a` → `[1]`), single-paragraph unnumbering, flush-left wrap, auto-pagination, orphan signature prevention (auto-scaling 12pt → 11pt → 10pt), and proper attachment/cc/distribution spacing.
- **Real-Time Tongue & Quill Linter**: Non-intrusive live rule engine that flags formatting, structural, and style violations with exact AFH 33-337 chapter/page citations and one-click auto-fixes.
- **Cached Personnel Directory**: Fast local SQLite-backed address/signature book to store people's rank, name, service/branch, duty title, office symbol, mailing address, email, and phone — enabling one-keystroke insertion into Signature Blocks, `FROM:`, `MEMORANDUM FOR`, `ATTENTION:`, `cc:`, and contact paragraphs.
- **Smart Card / CAC Digital Certificate Signing**: Native PKCS#11 + OS keystore (macOS CryptoTokenKit / Windows CNG) support to sign exported PDFs directly with a DoD Common Access Card (CAC) or PIV smart card, embedding standards-compliant CMS/PKCS#7 (`/adbe.pkcs7.detached`) signatures at the exact AFH 33-337 signature-block coordinates.
- **Full MCP Integration (`mfr-mcp`)**: Pure-Rust Model Context Protocol (MCP) server over `stdio` (JSON-RPC 2.0, zero `tokio` bloat) giving AI agents full parity with human users — create/edit/search MFRs, manipulate paragraph outlines, run Tongue & Quill linting & auto-fixes, manage cached personnel & signature blocks, inspect layout metrics, export PDF/DOCX/MD/TXT with compliance guardrails, and live-sync edits directly into the open GPUI app via shared SQLite WAL.
- **Multi-Format Export**: Pixel-accurate `.pdf` (print-ready & CAC-signable), editable `.docx` (Word-compatible with exact twips/tabs/styles), `.md` (structured Markdown), `.txt` (plain text), and native `.mfr.json` project format.

### Non-Goals (v1)
- Arbitrary rich-text word processor features (custom fonts, colors, clipart, arbitrary tables) that violate AFH 33-337.
- Cloud sync or mandatory telemetry (100% offline-first, safe for air-gapped / NIPR / SIPR-adjacent workflows).

---

## 2. AFH 33-337 (The Tongue and Quill) Compliance Matrix

All layout, automation, and linter rules are grounded in **AFH 33-337, Chapter 14 (Pages 163–190 / PDF Pages 171–198)**.

### 2.1 Document Types Supported
| Type | Code | Key Structural Differences |
|---|---|---|
| **Separate-Page MFR** *(Default)* | `MfrSeparatePage` | `MEMORANDUM FOR  RECORD`, **omits `FROM:`**, `SUBJECT:`, optional `Reference(s):`, modified 2-line signature block (`NAME` + `ORG/SYMBOL`). |
| **Explanatory Note MFR** | `MfrExplanatoryNote` | `MEMO FOR RECORD` flush left + short date flush right; omits `SUBJECT:` and full signature block (last-name sign-off); supports `MR ATTACHED` / `MR ON REVERSE`. |
| **Compact Note MFR** | `MfrCompactNote` | Inline `MR: <text>` followed by last name and short date (`19 Feb`). |
| **Official Memorandum** | `OfficialMemo` | Full `MEMORANDUM FOR`, optional `ATTENTION:`, `FROM:` (single-line same-base or 3-line off-base), `SUBJECT:`, optional `References:`, optional `FOR THE COMMANDER`, full 2–3 line signature block, Attachments, `cc:`, `DISTRIBUTION:`. |
| **IN TURN Memorandum** | `InTurnMemo` | Multiple addressees with `IN TURN` aligned one line below the last address. |
| **Indorsement Memorandum** | `IndorsementMemo` | Appends `1st Ind`, `2nd Ind`, etc. blocks with `MEMORANDUM FOR`, acknowledgment/action text, and indorser signature block. |

### 2.2 Page Geometry & Typography (Automated)
- **Paper Size**: US Letter (`8.5" × 11.0"`).
- **Font**: `Times New Roman`, `12 pt`, black ink (`#000000`).
  - **Auto-Fit Font Scaling**: If a signature block would land alone on a continuation page, the layout engine offers/applies uniform shrinking to `11 pt` or `10 pt` (hard floor: `10 pt`).
- **Letterhead** (Page 1 only, toggleable between *Computer-Generated*, *Pre-Printed Paper Reserve*, and *Plain Bond*):
  - Line 1: `DEPARTMENT OF THE AIR FORCE` centered `0.625"` (5/8") from top, `12 pt` Copperplate Gothic Bold.
  - Line 2: `[APPROVED ORGANIZATIONAL LETTERHEAD]` centered `3 pt` below Line 1, `10.5 pt` Copperplate Gothic Bold.
  - Optional seal positioned at upper left (`0.5"`–`1.5"`, 1" square). The packaged public-domain Department of the Air Force seal (`assets/daf_seal.png`, embedded via `include_bytes!`) is used by default; users may upload a PNG/JPEG replacement (Settings → Defaults & Header), copied to the app data `seals/` folder and referenced by `LetterheadConfig::custom_seal_path` (replaces the DAF seal). An optional separate unit seal (`LetterheadConfig::unit_seal_path`) is drawn at the mirrored upper-right position (`UNIT_SEAL_RECT`). PDF export embeds it as an `/Image` XObject (alpha `/SMask`), DOCX as `word/media/seal.*`.
- **Dynamic Margins (AFH 33-337 p. 163)**:
  - `≥ 20 lines`: `1.0"` left, right, bottom.
  - `10–19 lines`: `1.0"` to `1.5"` (default auto: `1.25"`).
  - `1–9 lines`: `1.5"` to `2.0"` (default auto: `1.5"`).
  - User can override to strict `1.0"` with a single toggle.
- **Top Margin to Date**: `1.75"` from top edge (auto-adjustable downward to vertically balance short memos).

### 2.3 Heading Section Rules (Automated)
1. **Date**: `1.75"` from top, flush right (`1.0"` from right edge).
   - Military long: `15 October 2026` (`DD Month YYYY`) — default.
   - Military short: `15 Oct 26` (`DD Mmm YY`) — both month and year abbreviated.
   - Civilian: `October 15, 2026` (`Month DD, YYYY`).
2. **`MEMORANDUM FOR`**: 2nd line below date (1 blank line). **Exactly 2 spaces** after `MEMORANDUM FOR`.
   - Separate-Page MFR: `MEMORANDUM FOR  RECORD`.
   - Single office: uppercase `ORG/SYMBOL` (or `ORG/SYMBOL (RANK FULL NAME)`).
   - Multiple offices: aligned under first recipient; supports 2–3 short symbols per row or `DISTRIBUTION`.
   - `IN TURN`: `IN TURN` in uppercase 1 line below last address, aligned with addresses.
   - `HQ` rule: linter warns if `HQ` is used with MAJCOM Commander/Vice Commander offices.
3. **`ATTENTION:`** (optional): immediately below `MEMORANDUM FOR` line, aligned under the address/office symbol (`ATTENTION: MAJ JONES`, `ATTN:`, or `THROUGH:`).
4. **`FROM:`** (omitted on Separate-Page MFR; required on Official Memo): 2nd line below `MEMORANDUM FOR` / `ATTENTION:`. **Exactly 2 spaces** after `FROM:`.
   - Same installation: single line `ORG/SYMBOL`.
   - Different installation: 3 lines (`ORG/SYMBOL`, Street Address in Title Case, `City ST  ZIP+4` with **no comma** between city & state and **2 spaces** before ZIP+4).
5. **`SUBJECT:`**: 2nd line below `FROM:` (or `MEMORANDUM FOR  RECORD` for MFR). **Exactly 2 spaces** after `SUBJECT:`.
   - Auto Title Case (capitalizes first/last word and all words except short articles, prepositions, conjunctions).
   - Continuation lines auto-align under the first character of the subject title.
   - Supports `(SUSPENSE: DD Month YYYY)` or `(Rank Full Name)` suffix helpers.
6. **`Reference:` / `References:`** (optional):
   - Single reference: inline in parentheses after `SUBJECT:` OR `Reference:` 2nd line below `SUBJECT:`.
   - Multiple references: `References:` 2nd line below `SUBJECT:`, lettered `(a)`, `(b)`, `(c)` aligned, supports `(NOTAL)` tag.

### 2.4 Body Paragraph & Subdivision Rules (Automated)
- Starts on **2nd line below** `SUBJECT:` (or `References:`).
- **Single-spacing** within paragraphs; **double-spacing** (1 blank line) between all paragraphs and subparagraphs. (Optional double-spaced body for 1-paragraph memos `< 8` lines).
- **Numbering**:
  - If the document has **only 1 paragraph**, it is **NOT numbered** (automatic!).
  - If `≥ 2` paragraphs, automatic hierarchical numbering (AFH 33-337 p. 180):
    - Depth 0: `1.` (flush left)
    - Depth 1: `a.` (first line indented to align under first character of Depth 0 text)
    - Depth 2: `(1)` (first line indented under Depth 1 text)
    - Depth 3: `(a)` (first line indented under Depth 2 text)
    - Depth 4: `<u>1</u>` (underlined, indented under Depth 3 text)
    - Depth 5: `<u>a</u>` (underlined, indented under Depth 4 text)
    - Depth 6: `[1]` (indented under Depth 5 text)
  - **Flush-Left Wrap**: Second and all subsequent lines of *every* paragraph at *every* depth wrap flush with the left margin (`0"` indent).
- **Contact Paragraph Helper**: One-click insert of standard last paragraph (`If you have any questions, contact <Rank Name> at DSN XXX-XXXX or <email>.`).

### 2.5 Closing Section Rules (Automated)
- **Authority Line** (optional, Official Memo only): `FOR THE COMMANDER` (uppercase) on **2nd line below** last line of text, positioned at `4.5"` from left edge.
- **Signature Block**:
  - Positioned on **5th line below** last line of text (4 blank lines), or 5th line below Authority Line, at `4.5"` from left edge.
  - **MFR Modified Signature Block**:
    - Line 1: `FIRST M. LAST` (uppercase)
    - Line 2: `ORG/SYMBOL`
  - **Official Memo Signature Block**:
    - Line 1: `FIRST M. LAST, Rank, USAF` (or `GS-XX, DAF`, `ANG`, `USAFR`). **Colonels and General Officers are never abbreviated** (`Colonel`, `Brigadier General`, `Major General`, `Lieutenant General`, `General`).
    - Line 2: Duty Title (optional `Acting ` prefix; linter warns against `for` / `in the absence of` or `Acting` in command capacity).
    - Line 3: Organization name (only if not in letterhead/heading).
    - Long lines wrap indented under the **3rd character** of the line above.
  - **Dual Signatures**: Junior ranking official at left margin (`1.0"`), senior ranking official at `4.5"`.
  - **Optional `//SIGNED//` Stamp**: Toggleable for electronic record copies.
- **Attachments**:
  - Flush left, **3rd line below** signature block (2 blank lines).
  - 1 item: `Attachment:` followed by description on next line (unnumbered).
  - 2+ items: `# Attachments:` followed by `1.`, `2.`, ... in order of mention.
  - Supports `(NOTAL)`, `(sep cover)`, classification markings `(U)`/`(CUI)`/`(S)`, and copy counts `(2)`.
  - Never split across pages; auto-switches to `# Attachments (listed on next page)` if overflow occurs.
- **Courtesy Copy (`cc:`)**: Flush left, 2nd line below Attachments (or 3rd line below signature block if no attachments). Supports `wo/Atch`, `Atch # only`, `(Atch under sep cover)`.
- **Distribution (`DISTRIBUTION:`)**: Flush left, 2nd line below Attachments/`cc:` (or 3rd line below signature block).
- **Automated File Designator (AFD)** (optional): 2 lines below `cc:`/`DISTRIBUTION:`.

### 2.6 Continuation Pages & Pagination (Automated)
- Page 1 is **never** numbered.
- Page 2+: Page number placed `0.5"` from top, flush right (omitted on 1-page memos; toggleable on 2-page memos; mandatory on 3+ page memos).
- Continuation page body text begins **4 lines below** the page number on plain bond (no letterhead).
- Widow/Orphan protection:
  - At least 2 lines of text on each page.
  - Avoid splitting paragraphs `< 4` lines across pages.
  - **Hard Rule**: Signature block is **NEVER** alone on a continuation page (auto-pulls at least 2 lines of text or suggests/applies font scaling to 11pt/10pt).

---

## 3. Linter & Formatting Violation Engine

Every edit triggers an incremental, sub-millisecond validation pass (`mfr-lint`) returning structured diagnostics (`Error`, `Warning`, `Info`) with:
- Rule ID (e.g., `TNQ-SIG-001`),
- Human-readable message,
- AFH 33-337 reference (page/section),
- Target field/paragraph ID,
- Optional **One-Click Auto-Fix** (`FixAction`).

### Core Built-in Rules
| Rule ID | Severity | Check | Auto-Fix |
|---|---|---|---|
| `TNQ-HDR-001` | Error | Separate-Page MFR must not include `FROM:` element. | Remove `FROM:` |
| `TNQ-HDR-002` | Error | `SUBJECT:` must be in Title Case (except articles/prepositions/conjunctions). | Convert to Title Case |
| `TNQ-HDR-003` | Error | Military date format inconsistency (e.g., `15 Oct 2026` mixes abbreviated month with 4-digit year). | Normalize to `15 October 2026` or `15 Oct 26` |
| `TNQ-HDR-004` | Warning | Multiple people's names detected in `SUBJECT:` line (AFH 33-337 p. 167). | Highlight |
| `TNQ-HDR-005` | Warning | `FROM:` city/state line contains a comma or single space before ZIP+4. | Fix to `City ST  ZIP+4` |
| `TNQ-HDR-006` | Warning | `HQ` used with MAJCOM Commander (`CC`) or Vice Commander (`CV`). | Strip `HQ` |
| `TNQ-BODY-001` | Error | Single-paragraph memo must not be numbered (handled automatically, checked on import/raw). | Unnumber |
| `TNQ-BODY-002` | Warning | Orphan subparagraph (e.g., `a.` without `b.`, or `(1)` without `(2)`). | Highlight |
| `TNQ-BODY-003` | Warning | Paragraph depth exceeds 7 levels (beyond `[1]`). | Outdent |
| `TNQ-BODY-004` | Info | No contact information (DSN/commercial phone or email) found in final paragraph (for Official Memos). | Insert contact template |
| `TNQ-SIG-001` | Error | Colonel or General Officer rank abbreviated in signature block (`Col`, `Brig Gen`, etc.). | Spell out full rank |
| `TNQ-SIG-002` | Error | Signature block would appear alone on a continuation page. | Scale font to 11pt / 10pt |
| `TNQ-SIG-003` | Error | Signature block contains forbidden phrases (`for`, `in the absence of`) or `Acting` with `Commander`. | Highlight |
| `TNQ-SIG-004` | Warning | Signature block exceeds 3 lines or contains academic/legal degrees (`PhD`, `JD`, `MBA`). | Strip degrees |
| `TNQ-SIG-005` | Warning | Authority line (`FOR THE COMMANDER`) used when Commander is signing or addressed outside DoD. | Remove authority line |
| `TNQ-ATCH-001` | Error | Attachment uses vague phrasing (`as stated`, `as described above`, `a/s`). | Highlight |
| `TNQ-ATCH-002` | Warning | Attachment listed in closing is never referenced in body text (or vice versa). | Highlight |
| `TNQ-STYLE-001` | Info | Weak/wordy modifiers (`very`, `extremely`, `really`) or passive-voice flags (AFH 33-337 p. 162). | Suggest concise edit |
| `TNQ-STYLE-002` | Info | Unexpanded acronym on first use (with built-in USAF common acronym whitelist). | Highlight |

---

## 4. Personnel Cache & Quick Signature Blocks

A local SQLite database (`~/.local/share/mfrstudio/mfr_studio.db` on Linux, `~/Library/Application Support/mil.mfrstudio.MFRStudio/mfr_studio.db` on macOS; `localStorage` in the web build) stores **Cached Personnel** and **Unit Profiles**:

### `PersonRecord` Schema
- `id`: UUID
- `first_name`, `middle_initial`, `last_name`, `suffix` (e.g., `III`)
- `rank_code`: Enum (`AB`..`CMSgt`, `2d Lt`..`Gen`, `GS-01`..`SES`, `Civ`, etc.)
- `branch`: Enum (`USAF`, `USSF`, `USAFR`, `ANG`, `DAF`, `USA`, `USN`, `USMC`, `USCG`, `Other`)
- `credentials`: Optional (`MSC`, `DC`, `NC`, `BSC`, `MC`, `Ch` — allowed medical/chaplain corps designators)
- `duty_title`: String (e.g., `Director of Operations`)
- `org_symbol`: String (e.g., `79 FS/DO`)
- `org_name`: String (e.g., `79th Fighter Squadron`)
- `street_address`, `city_or_base`, `state`, `zip_plus4`
- `dsn_phone`, `comm_phone`, `email`
- `is_default_author`: bool (auto-populates new MFRs with your own signature block!)
- `use_count`, `last_used_at`: for frecency-sorted instant autocomplete.

### Quick-Insert Workflows
- **Auto-Default Author**: Creating a new MFR immediately pre-fills the author's signature block and unit letterhead from the default profile.
- **Instant Picker (`Cmd/Ctrl+Shift+S`)**: Fuzzy-search cached people by name, rank, or office symbol to drop into:
  - Signature Block (auto-formats as 2-line MFR block or 3-line Official Memo block depending on document type!),
  - Dual Signature (automatically sorts junior on left, senior on right by paygrade!),
  - `MEMORANDUM FOR` / `ATTENTION:` / `FROM:` / `cc:` / Contact Paragraph.
- **Quick-Save from Document**: Typing a new person into any signature block shows a subtle `"Save to People"` pill so your cache grows effortlessly.

---

## 5. Built-In Templates & Additional Productivity Features

### 5.1 Built-In Templates (AFH 33-337 Aligned)
1. **Blank Separate-Page MFR** — Standard Tongue & Quill MFR (default).
2. **Meeting / Verbal Tasking MFR** — Pre-structured paragraphs (Purpose, Attendees, Key Decisions/Tasks, Action Items & Suspenses).
3. **Policy / Waiver / Exception MFR** — Background, Justification, Risk Mitigation, Effective Dates.
4. **Disciplinary / Counseling Record MFR** — Incident Facts, Standards Violated, Member Response, Corrective Action.
5. **Explanatory Note MFR** — Bottom-of-record-copy synopsis format.
6. **Compact Note MFR** — Minimal `MR:` inline record format.
7. **Official Memorandum** — Full formal Air Force memo with `FROM:`, Authority Line, and full Signature Block.
8. **After-Action Report (AAR)** — Event Overview, Execution Summary, Lessons Learned, Recommendations.
9. **Trip Report** — Purpose, Travelers, Itinerary, Key Findings, Costs & Recommendations.
10. **IN TURN Coordination Memo** — Pre-configured sequential routing header.
11. **User Custom Templates** — Save any current document as a reusable template (with `{{variable}}` placeholders like `{{TODAY}}`, `{{AUTHOR_ORG}}`).

### 5.2 High-Value Minimalist Features Proposed
- **Live Split-Pane WYSIWYG Preview** (toggleable `Cmd/Ctrl+\`): Left side is a distraction-free, structured, keyboard-driven outline editor; right side is a real-time US Letter page preview showing exact margins, letterhead, pagination, and signature placement.
- **Command Palette (`Cmd/Ctrl+K`)**: Instant access to templates, exports, toggling letterhead/page numbers/authority line, inserting signature blocks, running auto-fixes, and switching dark/light UI themes.
- **Auto-Format on Type**:
  - Pressing `Tab` / `Shift+Tab` promotes/demotes paragraph depth and renumbers the entire tree live.
  - Pressing `Enter` creates the next sibling paragraph at the same depth; `Enter` on an empty subparagraph outdents automatically.
  - Typing `today` in the Date field expands to formatted military date.
- **Instant Document Library / Fuzzy Switcher (`Cmd/Ctrl+O`)**: Lightweight sidebar (collapsible `Cmd/Ctrl+B`) listing recent MFRs with instant full-text search, filter by type/tag, and auto-save (never lose work).
- **Attachment Package Helper**: Generates proper `Atch 1`, `Atch 2` cover-corner labels and tracks attachment references in body text.
- **Smart Clipboard Copy**: Copy formatted plain text or rich text (for pasting straight into email or Word) with one shortcut.
- **Military-Aware Spell Check & Acronym Dictionary**: Prevents embarrassing spell-check errors (AFH 33-337 p. 190) by knowing common USAF ranks, office symbols, and acronyms.

---

## 5.3 Smart Card / CAC Digital Certificate Signing (`mfr-sign`)

Airmen routinely sign MFRs with a DoD Common Access Card (CAC) or PIV smart card. `mfr-sign` provides zero-dependency-bloat, standards-compliant PDF signing directly inside the app:

- **Hardware / OS Token Discovery**:
  - **macOS**: Native Security.framework / CryptoTokenKit (`SecItemCopyMatching` for hardware-backed identities) — works out-of-the-box with USB/USB-C CAC readers.
  - **Windows**: Native CryptoAPI / CNG (`CertOpenSystemStoreW("MY")` + `NCryptSignHash`) — works natively on NIPR and personal Windows machines.
  - **Cross-Platform / Linux / Custom Middleware**: PKCS#11 (`cryptoki`) supporting OpenSC (`opensc-pkcs11.so`), ActivClient, and custom `.so`/`.dylib`/`.dll` modules.
- **Smart Certificate Filtering**: Automatically filters token certificates to valid **Digital Signature** certificates (`KeyUsage::digitalSignature | nonRepudiation`, excluding PIV Auth & Email Encryption certs) and displays Subject CN, Issuer (e.g., `DOD ID CA-XX`), and Expiration Date.
- **PIN Security**: PIN is requested via a masked modal only at signing time, held in `zeroize::Zeroizing<String>`, and immediately wiped after the PKCS#11 / OS sign call. Never cached or logged.
- **PDF PAdES / CMS Embedding**:
  - Places a PDF AcroForm `/Sig` annotation directly over the computed signature block coordinates (`4.5"` from left edge, 4 blank lines above printed name; or left margin for junior dual-signer).
  - Generates a clean visible appearance stream (`Digitally signed by LAST.FIRST.MIDDLE.EDIPI` + ISO timestamp) and embeds a detached PKCS#7 / CMS signature (`/SubFilter /adbe.pkcs7.detached`, SHA-256) with the full certificate chain.
  - Uses PDF incremental updates so **dual-signed** MFRs preserve both signatures as cryptographically valid in Adobe Acrobat and DoD validators.
- **CAC-to-Personnel Autofill**: One-click `"Import from CAC"` parses the certificate Subject CN (`LAST.FIRST.MIDDLE.EDIPI`) and SAN email (`...@us.af.mil`) to pre-populate your cached `PersonRecord`.

---

## 5.4 Full Model Context Protocol (MCP) Integration (`mfr-mcp`)

AI agents should be able to connect to MFR Studio and author 100% AFH 33-337 compliant MFRs just as effectively as human users:

- **Zero-Bloat Transport**: Standalone `mfr-mcp` binary implementing MCP JSON-RPC 2.0 over `stdio` (newline-delimited JSON, protocol `2024-11-05` / `2025-03-26`) using only `std::io` + `serde_json` — no `tokio`, no HTTP server bloat, instant startup (`< 15 ms`).
- **Complete Tool Parity**:
  - **Documents**: `list_documents`, `search_documents` (FTS5), `get_document` (with layout metrics & lint diagnostics), `create_document` (from built-in/custom templates with default-author & `{{variable}}` expansion), `update_document`, `delete_document`.
  - **Outline Authoring**: `set_paragraphs`, `insert_paragraph`, `update_paragraph`, `delete_paragraph`, `indent_paragraph`, `outdent_paragraph`, `move_paragraph`.
  - **Compliance & Layout**: `lint_document`, `apply_fixes` (specific or all safe Tongue & Quill auto-fixes), `get_layout_metrics` (page count, dynamic margins, auto-fit font size, orphan-sig status, `SignatureRect`).
  - **Personnel & Signatures**: `search_personnel`, `upsert_person`, `delete_person`, `set_default_author`, `apply_signature_from_person` (single or dual, auto-formatted & paygrade-ordered), `import_person_from_cac`.
  - **Templates**: `list_templates`, `save_custom_template`.
  - **Export & CAC Prep**: `export_document` (`pdf`, `docx`, `markdown`, `plaintext`, `mfr_json`) with `fail_on_lint_errors: true` default guardrail so agents never ship non-compliant memorandums; `list_cac_certificates` and `prepare_cac_sign_pdf` (reserves `/Sig` widget at exact `SignatureRect` — **never** accepts raw smart card PINs over MCP!).
- **MCP Resources**:
  - `mfr://rules/afh33-337` — Concise machine-readable Tongue & Quill writing & formatting reference.
  - `mfr://templates` — Catalog of all built-in & custom templates.
  - `mfr://personnel` — Cached personnel directory.
  - `mfr://documents/{id}` — Stored document JSON and formatted plain-text views.
- **MCP Prompts**:
  - `draft_mfr` — Structured workflow instructing connected agents to create from template, populate content, run `lint_document` + `apply_fixes`, and verify 0 errors before exporting.
  - `review_mfr` — Audits an existing MFR against AFH 33-337 and applies approved fixes.
  - `convert_notes_to_mfr` — Turns raw meeting/call notes into a compliant Separate-Page MFR.
- **Live GPUI Sync**: `mfr-mcp` and `mfr-app` share the same SQLite WAL database (`LocalStore::open_default()`). `mfr-app` monitors `PRAGMA data_version` so documents created or edited by an MCP agent appear live in the open desktop window.

---

## 6. Minimalist UI / UX Design

### Visual Philosophy
- **Calm, Paper-First Chrome**: Opens directly to a sleek **Landing Page** (recent documents + template cards + instant search). When a document is opened, **no sidebars or field panels are open by default**—just an ultra-thin top toolbar (34–36px), a big central US Letter paper canvas, and a minimal bottom status strip (24px).
- **Direct In-Document Editing**: Users click directly on any element of the US Letter sheet (Date, `MEMORANDUM FOR`, `SUBJECT:`, paragraphs, signature block, attachments, `cc:`) to edit inline in Times New Roman black ink. Subtle gutter/hover controls outside the paper margins let users add sections/subsections, indent/outdent (`Tab`/`Shift+Tab`), reorder paragraphs/references/attachments within AFH 33-337 allowable positions, insert cached signature blocks, and apply one-click Tongue & Quill lint fixes without leaving the document.
- **On-Demand Overlays**: Command Palette (`Cmd+K`), Persistent Settings (`Cmd+,` — default letterhead/headers, formatting defaults, cached signature blocks/personnel management, MCP config), Personnel Picker (`Cmd+Shift+P`), Template Gallery (`Cmd+N`), Export & CAC Signing (`Cmd+E`), and the Diagnostics Drawer (`Cmd+Shift+D` or clicking the status pill) open cleanly on demand and stay completely hidden while writing.
- **Native `.mfr` Document Files**: Documents save and open natively as `.mfr` files (versioned `MfrFileEnvelope` JSON) via `Cmd+S` / `Cmd+O`, CLI argument (`mfr-app path/to/doc.mfr`), or macOS Finder double-click (`CFBundleDocumentTypes` / UTI `mil.mfrstudio.mfr`).

---

## 7. Technical Architecture (Cargo Workspace)

Modular Rust workspace designed so independent agents can work in parallel with zero merge conflicts:

```text
mfr_tool_2/
├── Cargo.toml                  # Workspace root
├── SPEC.md                     # This specification
├── TASKS.md                    # Parallelizable agent task list
├── assets/
│   └── icon.png                # App icon
└── crates/
    ├── mfr-core/               # Pure data model, AFH 33-337 rules, ranks, dates, templates, serde
    ├── mfr-lint/               # Tongue & Quill linter engine + auto-fix actions
    ├── mfr-layout/             # Pagination, line-wrapping, dynamic margins, orphan-sig prevention
    ├── mfr-store/              # SQLite persistence (documents, personnel cache, custom templates)
    ├── mfr-export/             # Exporters: PDF, DOCX, Markdown, Plain Text
    ├── mfr-sign/               # Smart card / CAC / PIV certificate discovery & PDF CMS signing
    ├── mfr-mcp/                # Pure-Rust MCP stdio server (tools, resources, prompts for AI agents)
    └── mfr-app/                # GPUI desktop application (UI views, keybindings, themes, preview)
```

### Crate Responsibilities & Boundaries
- **`mfr-core`**: Zero UI/IO dependencies. Defines `MfrDocument`, `DocumentKind`, `ParagraphNode` (recursive/flat-indexed tree), `PersonRecord`, `Rank`, `Branch`, `SignatureBlock`, `Attachment`, `ReferenceItem`, `DateFormat`, `TitleCase` formatter, and built-in `Template` definitions.
- **`mfr-lint`**: Depends only on `mfr-core` (and optionally layout metrics from `mfr-layout`). Stateless `lint(&MfrDocument, &LayoutMetrics) -> Vec<Diagnostic>` with `apply_fix(&mut MfrDocument, &FixAction)`.
- **`mfr-layout`**: Depends only on `mfr-core`. Computes exact US Letter page geometry (in points `pt`), dynamic margins, paragraph label alignment widths, line counts, page breaks, continuation page headers, and auto-fit font size (`12pt` → `11pt` → `10pt`). Shared by BOTH the GPUI live preview and the PDF exporter so preview == print!
- **`mfr-store`**: Depends on `mfr-core` + `rusqlite` + `directories`. Manages SQLite migrations, CRUD + full-text search for documents, frecency-sorted personnel cache, default author profile, and user templates.
- **`mfr-export`**: Depends on `mfr-core` + `mfr-layout`. Implements `Exporter` trait for:
  - `PdfExporter` (`pdf-writer` — lightweight, zero heavy dependencies, exact Times-Roman metrics & vector letterhead),
  - `DocxExporter` (`docx-rs` — native Word XML with exact 1" margins, tab stops, Times New Roman 12pt, Copperplate letterhead),
  - `MarkdownExporter` & `PlainTextExporter`.
- **`mfr-sign`**: Depends on `mfr-core` + `mfr-layout`. Defines `SmartCardProvider` (PKCS#11 + macOS Security.framework + Windows CNG), certificate filtering, PIN zeroization, DoD CN parsing (for personnel autofill), and PDF `/ByteRange` + CMS/PKCS#7 incremental signing.
- **`mfr-mcp`**: Depends on `mfr-core`, `mfr-layout`, `mfr-lint`, `mfr-store`, `mfr-export`, `mfr-sign`, and `serde_json`. Pure-Rust synchronous `stdio` JSON-RPC 2.0 MCP server giving AI agents full authoring, linting, personnel-cache, and export parity with humans.
- **`mfr-app`**: Depends on `gpui = "0.3.0"` + all internal crates. Implements:
  - Theme system (Dark/Light minimalist tokens),
  - Root `WorkspaceView` with collapsible sidebar, structured editor, live page preview, status bar, and modals (Command Palette, People Picker, Template Gallery, Export Dialog, Diagnostics Drawer).

### Minimal Dependency Policy
To keep compile times fast, binary size small, and runtime memory minimal:
- **Prefer `std` and small hand-written modules** over pulling in utility crates (e.g., hand-written Title Case, fuzzy matching, XML/DOCX or ZIP generation, date formatting).
- **Always use `default-features = false`** on crates that bundle optional codecs or runtimes (for example, `docx-rs` without `image`, avoiding `rav1e`/`exr`/`tiff`).
- **Avoid async runtimes like `tokio`** — GPUI provides its own native background executor (`cx.background_executor()`).
- **No heavy UI component kitchens** (`gpui-component`, etc.) — build only the ~6 minimalist primitives we actually need directly on `gpui`.
- **No bloated PDF layout suites** (`printpdf`/`azul`/`typst`) — use lightweight `pdf-writer` directly with our own deterministic `mfr-layout` engine.

### Performance Targets
| Metric | Target |
|---|---|
| Cold launch to interactive window | `< 80 ms` |
| Keystroke to frame render | `< 8 ms` (120 FPS) |
| Full lint pass (5-page MFR) | `< 1 ms` |
| Layout & pagination recompute | `< 2 ms` |
| PDF / DOCX export | `< 50 ms` |
| Idle memory footprint | `< 50 MB` |
