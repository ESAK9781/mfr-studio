# MFR Studio MCP Server (`mfr-mcp`)

`mfr-mcp` is a pure-Rust, zero-bloat [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server speaking newline-delimited JSON-RPC 2.0 over `stdio` (protocol revisions `2025-03-26` and `2024-11-05`). It gives AI agents full authoring, outline, Tongue & Quill linting, personnel-directory, template, layout, and multi-format export parity with human users in MFR Studio.

- **Sub-15ms startup, zero async/HTTP bloat** — pure `std::io` + `serde_json` + internal workspace crates.
- **Live Desktop Sync** — shares MFR Studio's local SQLite WAL database (`~/Library/Application Support/mfr_tool/mfr_tool.db` on macOS, `~/.local/share/mfr_tool/mfr_tool.db` on Linux). Documents and personnel created or edited by an agent appear live in the open GPUI desktop window.
- **Compliance Guardrails** — `export_document` refuses to ship memorandums while AFH 33-337 lint errors remain (`fail_on_lint_errors: true` by default).
- **CAC PIN Security** — Smart card PINs are **never** accepted, logged, or echoed over MCP. Agents use `prepare_cac_sign_pdf` to reserve unsigned AcroForm `/Sig` fields at exact AFH 33-337 signature coordinates for local human signing.

---

## 1. Building & Locating `mfr-mcp`

Build the release binary from the repository root:

```bash
cargo build --release -p mfr-mcp
# Binary path: ./target/release/mfr-mcp
```

Or if you packaged the macOS app bundle (`./scripts/bundle_macos.sh`), the binary is bundled alongside the desktop app at:

```text
/Applications/MFR Studio.app/Contents/MacOS/mfr-mcp
```

> **Tip**: Inside the MFR Studio desktop app, press `Cmd/Ctrl+K` and run **Copy MCP Config** to copy a ready-to-paste JSON snippet pre-populated with your local `mfr-mcp` binary path.

### CLI Options

```text
mfr-mcp [--db <path>]
```

- `--db <path>`: Override the SQLite database path (useful for isolated workspaces or testing; pass `--db :memory:` for an ephemeral in-memory database).
- `-V, --version`: Print version.
- `-h, --help`: Print usage.

---

## 2. Client Setup (Copy-Paste Configs)

Replace `/path/to/mfr-mcp` below with your actual binary path (e.g. `/Users/you/mfr_tool_2/target/release/mfr-mcp` or `/Applications/MFR Studio.app/Contents/MacOS/mfr-mcp`).

### T3 Code

Add `mfr-studio` as a stdio MCP server in T3 Code's MCP settings (or project MCP config):

```json
{
  "mcpServers": {
    "mfr-studio": {
      "command": "/path/to/mfr-mcp",
      "args": []
    }
  }
}
```

### Claude Desktop

Add to `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) or `%APPDATA%\Claude\claude_desktop_config.json` (Windows):

```json
{
  "mcpServers": {
    "mfr-studio": {
      "command": "/path/to/mfr-mcp",
      "args": []
    }
  }
}
```

Restart Claude Desktop after saving. `mfr-studio` tools, resources (`mfr://rules/afh33-337`, etc.), and prompts (`draft_mfr`, `review_mfr`, `convert_notes_to_mfr`) will appear automatically.

### Cursor

Add to `.cursor/mcp.json` (project-level) or `~/.cursor/mcp.json` (global):

```json
{
  "mcpServers": {
    "mfr-studio": {
      "command": "/path/to/mfr-mcp",
      "args": []
    }
  }
}
```

### CLI Agents

#### Claude Code

```bash
claude mcp add --transport stdio mfr-studio -- /path/to/mfr-mcp
```

#### OpenAI Codex CLI (`~/.codex/config.toml`)

```toml
[mcp_servers.mfr-studio]
command = "/path/to/mfr-mcp"
args = []
```

#### Direct `stdio` Smoke Test

Verify your binary responds cleanly over `stdio` without touching your real database:

```bash
printf '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"smoke","version":"1.0"}}}\n{"jsonrpc":"2.0","id":2,"method":"resources/list","params":{}}\n' \
  | /path/to/mfr-mcp --db :memory:
```

---

## 3. Capabilities Reference

### MCP Resources (`resources/list`, `resources/templates/list`, `resources/read`)

| URI / Template | MIME Type | Contents |
|---|---|---|
| `mfr://rules/afh33-337` | `text/markdown` | Concise, machine-readable AFH 33-337 (*The Tongue and Quill*, 27 May 2015) writing, formatting, signature, layout, style, and linter rule reference. |
| `mfr://templates` | `application/json` | Catalog of all built-in AFH 33-337 templates and user custom templates. |
| `mfr://personnel` | `application/json` | Frecency-sorted cached personnel directory with ranks, office symbols, contact details, default author ID, and formatted signature block previews. |
| `mfr://documents/{id}` | `application/json` | Full stored document JSON: heading/closing fields, auto-numbered paragraph outline, US Letter layout metrics, and Tongue & Quill lint diagnostics. |
| `mfr://documents/{id}/text` | `text/plain` | AFH 33-337 formatted plain-text rendering of a stored document. |

`resources/list` returns the three static resources plus up to 50 recently updated stored documents (`mfr://documents/{id}`).

### MCP Guided Prompts (`prompts/list`, `prompts/get`)

| Prompt | Required Args | Optional Args | Purpose |
|---|---|---|---|
| `draft_mfr` | `topic` | `document_kind`, `template_id`, `recipients`, `key_points`, `export_format` | End-to-end compliant MFR/Official Memo authoring workflow with mandatory `lint_document` + `apply_fixes` verification loop. |
| `review_mfr` | `document_id` | `auto_fix` (`"true"` default / `"false"`) | Audits an existing stored MFR against AFH 33-337, reports findings by severity with page citations, and applies safe fixes. |
| `convert_notes_to_mfr` | `notes` | `subject`, `event_date`, `attendees` | Converts raw meeting, phone call, or verbal tasking notes into a structured Separate-Page MFR (`MfrSeparatePage`). |

### MCP Tools (`tools/list`, `tools/call`)

- **Documents**: `list_documents`, `search_documents`, `get_document`, `create_document`, `update_document`, `delete_document`
- **Paragraph Outline**: `set_paragraphs`, `insert_paragraph`, `update_paragraph`, `delete_paragraph`, `indent_paragraph`, `outdent_paragraph`, `move_paragraph`
- **Compliance & Layout**: `lint_document`, `apply_fixes`, `get_layout_metrics`
- **Personnel & Signatures**: `search_personnel`, `upsert_person`, `delete_person`, `set_default_author`, `apply_signature_from_person`, `import_person_from_cac`
- **Templates**: `list_templates`, `save_custom_template`
- **Export & CAC Prep**: `export_document` (`pdf`, `docx`, `markdown`, `plaintext`, `mfr_json`), `list_cac_certificates`, `prepare_cac_sign_pdf`

---

## 4. Example End-to-End Agent Workflows

### Workflow A: Draft & Export a Compliant Separate-Page MFR

1. **Read the AFH 33-337 guide** (`resources/read` → `mfr://rules/afh33-337`) or invoke the **`draft_mfr`** prompt.
2. **Create from template** (automatically pre-fills the default author's signature block and expands `{{TODAY}}`, `{{AUTHOR_*}}`):
   ```json
   {
     "name": "create_document",
     "arguments": {
       "template_id": "mfr-blank",
       "subject": "Quarterly Flight Safety Synchronization",
       "paragraphs": [
         { "depth": 0, "text": "This memorandum records decisions from the 15 October 2026 quarterly flight safety synchronization." },
         { "depth": 0, "text": "Flight commanders will complete two readiness updates prior to 30 October 2026:" },
         { "depth": 1, "text": "Verify all crewmembers completed annual egress refresher training." },
         { "depth": 1, "text": "Submit updated currency rosters to 79 FS/DOV." }
       ]
     }
   }
   ```
   *(Never type `1.`, `a.`, `(1)` into paragraph text — MFR Studio computes all 7 hierarchy levels automatically from `depth`.)*
3. **Run the mandatory lint/fix loop**:
   ```json
   { "name": "lint_document", "arguments": { "document_id": "<id>" } }
   ```
   If any safe fixes are suggested (e.g., Title Case `SUBJECT:`, military date normalization, auto-fit font scaling for orphaned signatures):
   ```json
   { "name": "apply_fixes", "arguments": { "document_id": "<id>" } }
   ```
   Re-run `lint_document` and verify `lint_summary.errors == 0`.
4. **Verify layout & export**:
   ```json
   { "name": "get_layout_metrics", "arguments": { "document_id": "<id>" } }
   ```
   ```json
   {
     "name": "export_document",
     "arguments": {
       "document_id": "<id>",
       "format": "pdf",
       "output_path": "/Users/you/Documents/Quarterly_Flight_Safety_Sync.pdf"
     }
   }
   ```

### Workflow B: Convert Raw Meeting Notes to an MFR

Invoke the **`convert_notes_to_mfr`** prompt with your raw notes:

```json
{
  "name": "convert_notes_to_mfr",
  "arguments": {
    "notes": "15 Oct call w/ 79 MXS/DO (Maj Smith) and 79 OSS/OSK. Agreed to shift morning launch window 30 min later starting 2 Nov due to runway lighting work. MXS to publish revised flying schedule by 22 Oct; OSS to update NOTAMs by 24 Oct.",
    "subject": "Morning Launch Window Adjustment",
    "event_date": "2026-10-15"
  }
}
```

The agent creates a `MfrSeparatePage` document (omitting `FROM:` per `TNQ-HDR-001`), structures Purpose / Decisions / Action Items cleanly, runs `lint_document` + `apply_fixes` until 0 errors remain, and reads `mfr://documents/<id>/text` for your review.

### Workflow C: Audit & Fix an Existing MFR

Invoke **`review_mfr`** with `document_id` (and optional `auto_fix: "false"` for a read-only audit). The agent inspects `mfr://documents/<id>`, runs `lint_document` (`min_severity: "info"`) and `get_layout_metrics`, applies safe fixes (when enabled), and reports every error, warning, and style suggestion with exact AFH 33-337 page citations.

### Workflow D: Prepare a PDF for CAC Digital Signing

1. Optionally inspect connected smart card certificates (`list_cac_certificates` — read-only, no PIN).
2. Reserve an unsigned AcroForm `/Sig` widget at the exact AFH 33-337 `SignatureRect`:
   ```json
   {
     "name": "prepare_cac_sign_pdf",
     "arguments": {
       "document_id": "<id>",
       "output_path": "/Users/you/Documents/Ready_For_CAC_Sign.pdf"
     }
   }
   ```
3. Open the document in **MFR Studio** (`Cmd/Ctrl+E` → **PDF + Sign with CAC**) or **Adobe Acrobat** to apply your DoD CAC signature using the trusted local PIN dialog.

---

## 5. Security & Privacy Notes

- **100% Local & Offline**: `mfr-mcp` opens no network sockets and sends no telemetry.
- **No Smart Card PINs Over MCP**: Any `tools/call` containing a PIN/password-like argument key (`pin`, `password`, `passcode`, etc.) is rejected before handler execution without echoing or logging the value.
- **Live SQLite WAL Sync**: Both `mfr-app` and `mfr-mcp` access the same local SQLite database in WAL mode. Edits made by an agent appear in `mfr-app` automatically without clobbering active unsaved keystrokes.
