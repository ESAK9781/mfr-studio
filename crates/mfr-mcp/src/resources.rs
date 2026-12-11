//! MCP Resources (`resources/list`, `resources/templates/list`, `resources/read`).
//!
//! Exposes read-only reference data and live views of the MFR Studio SQLite store:
//!
//! * `mfr://rules/afh33-337` — Concise, machine-readable Tongue & Quill (AFH 33-337,
//!   27 May 2015) writing and formatting guide so connected agents draft compliant
//!   memorandums on the first try.
//! * `mfr://templates` — Catalog of all built-in AFH 33-337 and user custom templates.
//! * `mfr://personnel` — Frecency-sorted cached personnel directory with signature previews.
//! * `mfr://documents/{id}` — Full stored document JSON (fields, outline, layout, lint).
//! * `mfr://documents/{id}/text` — AFH 33-337 formatted plain-text rendering.

use mfr_core::builtin_templates;
use mfr_export::ExportFormat;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::McpServer;
use crate::jsonrpc::{self, RpcError};
use crate::tools::{full_document_view, person_json};

pub const URI_AFH33_337_RULES: &str = "mfr://rules/afh33-337";
pub const URI_TEMPLATES: &str = "mfr://templates";
pub const URI_PERSONNEL: &str = "mfr://personnel";
pub const URI_TEMPLATE_DOCUMENT_JSON: &str = "mfr://documents/{id}";
pub const URI_TEMPLATE_DOCUMENT_TEXT: &str = "mfr://documents/{id}/text";

const MAX_LISTED_DOCUMENTS: usize = 50;

/// Concise, machine-readable AFH 33-337 (*The Tongue and Quill*, 27 May 2015)
/// writing and formatting reference served at `mfr://rules/afh33-337`.
pub const AFH33_337_GUIDE: &str = r#"# AFH 33-337 (The Tongue and Quill, 27 May 2015) — Agent Quick Reference

Use this guide when authoring or reviewing Air Force Memorandums for Record (MFRs) and Official Memorandums in MFR Studio. Grounded in **AFH 33-337, Chapter 14 (pp. 163–190)** and **AFMAN 33-326**.

---

## 1. Document Types (`kind`)

| `kind` | When to Use | Heading & Signature Differences |
|---|---|---|
| `MfrSeparatePage` *(default)* | Documenting a meeting, verbal tasking, phone call, decision, or event for the record. | `MEMORANDUM FOR  RECORD`; **OMITS `FROM:`**; Title Case `SUBJECT:`; modified **2-line** signature (`FIRST M. LAST` + `ORG/SYMBOL`). |
| `MfrExplanatoryNote` | Brief synopsis on the bottom/reverse of a record copy. | `MEMO FOR RECORD` flush left + short date flush right; omits `SUBJECT:` and full signature (last-name sign-off). |
| `MfrCompactNote` | Ultra-short inline file note. | Inline `MR: <text>` followed by last name and short date (e.g., `19 Feb`). |
| `OfficialMemo` | Formal intra-Air Force / DoD correspondence requiring action, coordination, or policy direction. | Full `MEMORANDUM FOR`, optional `ATTENTION:`, **requires `FROM:`**, Title Case `SUBJECT:`, optional `FOR THE COMMANDER`, full **2–3 line** signature block, Attachments, `cc:`, `DISTRIBUTION:`. |
| `InTurnMemo` | Sequential routing to multiple offices in order. | Multiple `MEMORANDUM FOR` addressees with `IN TURN` aligned one line below the last address. |
| `IndorsementMemo` | Formal forwarding/concurrence/action responses appended to a base memorandum. | Appends `1st Ind`, `2nd Ind`, etc., each with `MEMORANDUM FOR`, body text, and indorser signature block. |
| `DecisionMemo` | Request / proposal / decision memorandum needing an approver's decision. | Official Memorandum (requires `FROM:`) closing with `decision_blocks`: optional heading/date, `APPROVE / DISAPPROVE` (or `CONCUR / NONCONCUR`), 4 blank signing lines, and the approver signature block at 4.5". |

---

## 2. Heading Rules (AFH 33-337 pp. 163–171)

- **Date** (1.75" from top, flush right):
  - `MilitaryLong` *(default)*: `15 October 2026` (`DD Month YYYY`).
  - `MilitaryShort`: `15 Oct 26` (`DD Mmm YY` — both month and year abbreviated).
  - `Civilian`: `October 15, 2026`.
  - **Never mix** an abbreviated month with a 4-digit year (e.g., `15 Oct 2026` triggers `TNQ-HDR-003`).
- **`MEMORANDUM FOR`** (2nd line below date, exactly 2 spaces after label):
  - Separate-Page MFR: `["RECORD"]`.
  - Official Memo: uppercase office symbols (`["79 FS/CC"]` or `["79 FS/DO (MAJ JANE Q. DOE)"]`).
  - **Do NOT use `HQ`** with MAJCOM Commander (`CC`) or Vice Commander (`CV`) offices (`TNQ-HDR-006`).
- **`ATTENTION:`** (optional): Immediately below `MEMORANDUM FOR`, e.g., `ATTENTION: MAJ JONES`.
- **`FROM:`**:
  - **MUST be omitted** on `MfrSeparatePage` (`TNQ-HDR-001`).
  - Required on `OfficialMemo`: single-line `ORG/SYMBOL` on the same installation, or 3-line off-base address (`ORG/SYMBOL`, Title Case street address, `City ST  ZIP+4` with **no comma** between city and state and **two spaces** before ZIP+4 — `TNQ-HDR-005`).
- **`SUBJECT:`** (2nd line below `FROM:` or `MEMORANDUM FOR  RECORD`):
  - **Must be in Title Case** — capitalize first/last words and all words except short articles (`a`, `an`, `the`), coordinating conjunctions (`and`, `but`, `for`, `nor`, `or`, `so`, `yet`), and short prepositions (`in`, `of`, `on`, `to`, `at`, `by`, `for`, `with`) (`TNQ-HDR-002`).
  - Keep concise; avoid listing multiple individuals' names in `SUBJECT:` (`TNQ-HDR-004`).
- **`Reference:` / `References:`** (optional): Use `references` array; mark references not held by all addressees with `notal: true` (`(NOTAL)`).

---

## 3. Body & Paragraph Subdivision (AFH 33-337 pp. 171–180)

- **Automatic Numbering — CRITICAL**: **NEVER type `1.`, `a.`, `(1)`, etc. into paragraph text.** Set the integer `depth` (`0..=6`); MFR Studio computes every label automatically:
  - `depth: 0` → `1.` (flush left)
  - `depth: 1` → `a.`
  - `depth: 2` → `(1)`
  - `depth: 3` → `(a)`
  - `depth: 4` → `1` (underlined)
  - `depth: 5` → `a` (underlined)
  - `depth: 6` → `[1]` (maximum allowed depth; deeper triggers `TNQ-BODY-003`)
- **Single-Paragraph Rule**: A 1-paragraph memorandum is **never numbered** (`TNQ-BODY-001` — handled automatically when you omit manual labels).
- **No Orphan Subparagraphs**: Never create `a.` without `b.`, or `(1)` without `(2)` (`TNQ-BODY-002`). If a topic has only one sub-point, fold it into the parent paragraph.
- **Flush-Left Wrap**: Continuation lines of every paragraph at every depth wrap flush to the left margin (automatic).
- **Contact Information**: For `OfficialMemo`, include a point of contact (rank, name, DSN/commercial phone, or email) in the final paragraph (`TNQ-BODY-004`).

---

## 4. Closing, Signature Block & Attachments (AFH 33-337 pp. 172–177)

- **Authority Line** (`FOR THE COMMANDER`, `OfficialMemo` only): Only when signing on behalf of the Commander. Do NOT use when the Commander signs personally or when addressed outside DoD (`TNQ-SIG-005`).
- **Signature Block** (5th line below last text line / authority line, at `4.5"` from left edge):
  - **Separate-Page MFR (2 lines)**:
    - `name_line`: `FIRST M. LAST` (uppercase, no rank/service required)
    - `title_or_office_line`: `ORG/SYMBOL` (e.g., `79 FS/DO`)
  - **Official Memo (2–3 lines)**:
    - `name_line`: `FIRST M. LAST, Rank, USAF` (or `USSF`, `ANG`, `USAFR`, `GS-XX, DAF`)
    - `title_or_office_line`: Duty Title (e.g., `Director of Operations`)
    - `organization_line`: Optional organization name (only if not in letterhead/heading)
  - **Spell Out Colonel & General Officer Ranks**: **NEVER abbreviate** `Colonel`, `Brigadier General`, `Major General`, `Lieutenant General`, or `General` in a signature block (`TNQ-SIG-001`).
  - **Forbidden Phrases**: Never use `"for"`, `"in the absence of"`, or `"Acting Commander"` (`TNQ-SIG-003`).
  - **Max 3 Lines / No Degrees**: Do not exceed 3 lines or include academic/legal degrees (`PhD`, `JD`, `MBA`) (`TNQ-SIG-004`). Allowed corps designators: `MSC`, `DC`, `NC`, `BSC`, `MC`, `Ch`.
  - **Dual Signatures**: Junior ranking official on left (`1.0"`), senior ranking official on right (`4.5"`). Use `apply_signature_from_person` with `secondary_person_id` to auto-order by paygrade.
- **Attachments** (3rd line below signature block):
  - Give every attachment a **specific, descriptive title** (never `"as stated"`, `"as described above"`, or `"a/s"` — `TNQ-ATCH-001`).
  - **Reference every listed attachment** in the body text (e.g., `(Atch 1)` or `Attachment 1`), and list every attachment referenced in the body (`TNQ-ATCH-002`).

---

## 5. Layout, Pagination & Style (AFH 33-337 pp. 162–163, 190)

- **US Letter (`8.5" × 11.0"`)**, `Times New Roman`, `12 pt` (auto-scales to `11 pt` → `10 pt` if needed so a signature block is **never orphaned alone** on a continuation page — `TNQ-SIG-002`).
- **Dynamic Margins**: `≥ 20` body lines → `1.0"`; `10–19` lines → `1.25"`; `1–9` lines → `1.5"`.
- **Page Numbers**: Never on Page 1; top right (`0.5"` from top) starting on Page 2.
- **Writing Style**:
  - **Bottom Line Up Front (BLUF)**: State purpose/decision in paragraph 1.
  - **Active Voice & Concise Wording**: Avoid weak modifiers (`very`, `extremely`, `really`, `basically`) and unnecessary passive voice (`TNQ-STYLE-001`).
  - **Acronyms**: Spell out unfamiliar acronyms on first use (standard USAF/DoD terms like `USAF`, `DoD`, `MFR`, `AFI`, `AFMAN`, `OPR`, `MAJCOM`, `TDY`, `DSN`, `CAC`, `CUI` are whitelisted — `TNQ-STYLE-002`).
  - **Confusables**: Watch `affect`/`effect`, `ensure`/`insure`, `principal`/`principle`, `advise`/`advice`, `stationary`/`stationery`, and duplicate words (`TNQ-STYLE-003`).

---

## 6. Linter Rule IDs

| Rule ID | Severity | Summary |
|---|---|---|
| `TNQ-HDR-001` | Error | Separate-Page MFR must omit `FROM:`. |
| `TNQ-HDR-002` | Error | `SUBJECT:` must be in Title Case. |
| `TNQ-HDR-003` | Error | Inconsistent military date format. |
| `TNQ-HDR-004` | Warning | Multiple people's names in `SUBJECT:`. |
| `TNQ-HDR-005` | Warning | `FROM:` city/state/ZIP spacing (`City ST  ZIP+4`, no comma). |
| `TNQ-HDR-006` | Warning | `HQ` used with MAJCOM `CC`/`CV`. |
| `TNQ-BODY-001` | Error | Single-paragraph memo must not be numbered. |
| `TNQ-BODY-002` | Warning | Orphan subparagraph (`a.` without `b.`). |
| `TNQ-BODY-003` | Warning | Paragraph depth exceeds 7 levels (`> 6`). |
| `TNQ-BODY-004` | Info | Missing contact info in final paragraph of Official Memo. |
| `TNQ-SIG-001` | Error | Colonel or General rank abbreviated in signature block. |
| `TNQ-SIG-002` | Error | Signature block orphaned alone on continuation page. |
| `TNQ-SIG-003` | Error | Forbidden signature phrase (`for`, `in the absence of`, `Acting Commander`). |
| `TNQ-SIG-004` | Warning | Signature exceeds 3 lines or contains academic/legal degrees. |
| `TNQ-SIG-005` | Warning | Authority line (`FOR THE COMMANDER`) misused. |
| `TNQ-ATCH-001` | Error | Vague attachment wording (`as stated`, `a/s`). |
| `TNQ-ATCH-002` | Warning | Attachment listed but unreferenced in body (or vice versa). |
| `TNQ-STYLE-001` | Info | Weak modifiers or passive voice. |
| `TNQ-STYLE-002` | Info | Unexpanded acronym on first use. |
| `TNQ-STYLE-003` | Info | Commonly confused words or duplicate words. |

---

## 7. Required MCP Authoring Loop & Security

1. Check `mfr://templates` and `mfr://personnel` (or `list_templates` / `search_personnel`).
2. Call `create_document` with the appropriate `template_id` (and `subject`, `paragraphs`, etc.).
3. Refine heading/closing via `update_document` and body via `set_paragraphs` / outline tools.
4. Call `lint_document` → call `apply_fixes` for safe fixes → resolve any remaining errors manually → re-run `lint_document` until `lint_summary.errors == 0`.
5. Call `export_document` (`pdf`, `docx`, `markdown`, `plaintext`, `mfr_json`) — blocked by default if any lint errors remain.
6. **CAC Signing Security**: Smart card PINs are **NEVER** accepted over MCP. Call `prepare_cac_sign_pdf` to reserve an unsigned AcroForm `/Sig` field at the exact `SignatureRect`, then instruct the user to sign locally in MFR Studio or Adobe Acrobat.
"#;

/// `resources/list`: returns static reference/catalog resources plus stored documents.
pub fn list(server: &McpServer) -> Result<Value, RpcError> {
    let mut resources = vec![
        json!({
            "uri": URI_AFH33_337_RULES,
            "name": "AFH 33-337 Tongue & Quill Writing Guide",
            "description": "Concise, machine-readable AFH 33-337 (27 May 2015) formatting, structure, signature, style, and linter rule reference.",
            "mimeType": "text/markdown",
        }),
        json!({
            "uri": URI_TEMPLATES,
            "name": "MFR Studio Template Catalog",
            "description": "JSON catalog of all built-in AFH 33-337 templates and user custom templates.",
            "mimeType": "application/json",
        }),
        json!({
            "uri": URI_PERSONNEL,
            "name": "Cached Personnel Directory",
            "description": "Frecency-sorted personnel directory with ranks, office symbols, contact details, and signature previews.",
            "mimeType": "application/json",
        }),
    ];

    let docs = server
        .store()
        .list_documents()
        .map_err(|e| RpcError::internal(format!("failed to list documents: {e}")))?;
    for doc in docs.into_iter().take(MAX_LISTED_DOCUMENTS) {
        let label = if doc.subject.trim().is_empty() {
            format!("{} ({})", doc.kind.display_name(), doc.id)
        } else {
            doc.subject.clone()
        };
        resources.push(json!({
            "uri": format!("mfr://documents/{}", doc.id),
            "name": label,
            "description": format!(
                "{} — {} ({} words)",
                doc.kind.display_name(),
                doc.formatted_date(),
                doc.word_count()
            ),
            "mimeType": "application/json",
        }));
    }

    Ok(json!({ "resources": resources }))
}

/// `resources/templates/list`: returns parameterized URI templates for documents.
pub fn templates_list() -> Value {
    json!({
        "resourceTemplates": [
            {
                "uriTemplate": URI_TEMPLATE_DOCUMENT_JSON,
                "name": "Stored MFR Document (JSON)",
                "description": "Full stored document JSON including heading, auto-numbered paragraph outline, layout metrics, and Tongue & Quill lint diagnostics.",
                "mimeType": "application/json",
            },
            {
                "uriTemplate": URI_TEMPLATE_DOCUMENT_TEXT,
                "name": "Stored MFR Document (Plain Text)",
                "description": "AFH 33-337 formatted plain-text rendering of a stored document.",
                "mimeType": "text/plain",
            },
        ]
    })
}

/// `resources/read`: resolves a resource URI and returns `{ "contents": [...] }`.
pub fn read(server: &McpServer, params: &Value) -> Result<Value, RpcError> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("resources/read requires a non-empty string \"uri\""))?;

    match uri {
        URI_AFH33_337_RULES => Ok(text_content(uri, "text/markdown", AFH33_337_GUIDE)),
        URI_TEMPLATES => read_templates(server, uri),
        URI_PERSONNEL => read_personnel(server, uri),
        other => {
            if let Some(rest) = other.strip_prefix("mfr://documents/") {
                if let Some(id_str) = rest.strip_suffix("/text") {
                    read_document_text(server, uri, id_str)
                } else if !rest.contains('/') {
                    read_document_json(server, uri, rest)
                } else {
                    Err(not_found(uri))
                }
            } else {
                Err(not_found(uri))
            }
        }
    }
}

fn read_templates(server: &McpServer, uri: &str) -> Result<Value, RpcError> {
    let mut items: Vec<Value> = builtin_templates()
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id,
                "name": t.name,
                "description": t.description,
                "kind": t.kind,
                "source": "builtin",
            })
        })
        .collect();
    let custom = server
        .store()
        .list_custom_templates()
        .map_err(|e| RpcError::internal(format!("failed to list custom templates: {e}")))?;
    items.extend(custom.into_iter().map(|t| {
        json!({
            "id": t.id,
            "name": t.name,
            "description": t.description,
            "kind": t.document.kind,
            "source": "custom",
            "updated_at": t.updated_at,
        })
    }));
    let payload = json!({
        "count": items.len(),
        "templates": items,
    });
    json_content(uri, &payload)
}

fn read_personnel(server: &McpServer, uri: &str) -> Result<Value, RpcError> {
    let people = server
        .store()
        .search_personnel("")
        .map_err(|e| RpcError::internal(format!("failed to read personnel: {e}")))?;
    let default_author_id = people.iter().find(|p| p.is_default_author).map(|p| p.id);
    let items: Vec<Value> = people.iter().map(person_json).collect();
    let payload = json!({
        "count": items.len(),
        "default_author_id": default_author_id,
        "personnel": items,
    });
    json_content(uri, &payload)
}

fn parse_doc_id(uri: &str, id_str: &str) -> Result<Uuid, RpcError> {
    Uuid::parse_str(id_str).map_err(|_| not_found(uri))
}

fn read_document_json(server: &McpServer, uri: &str, id_str: &str) -> Result<Value, RpcError> {
    let id = parse_doc_id(uri, id_str)?;
    let doc = server
        .store()
        .get_document(id)
        .map_err(|e| RpcError::internal(format!("failed to read document {id}: {e}")))?
        .ok_or_else(|| not_found(uri))?;
    json_content(uri, &full_document_view(&doc))
}

fn read_document_text(server: &McpServer, uri: &str, id_str: &str) -> Result<Value, RpcError> {
    let id = parse_doc_id(uri, id_str)?;
    let doc = server
        .store()
        .get_document(id)
        .map_err(|e| RpcError::internal(format!("failed to read document {id}: {e}")))?
        .ok_or_else(|| not_found(uri))?;
    let bytes = mfr_export::export_document(&doc, ExportFormat::PlainText)
        .map_err(|e| RpcError::internal(format!("failed to render plain text: {e}")))?;
    let text = String::from_utf8(bytes)
        .map_err(|e| RpcError::internal(format!("invalid UTF-8 in plain-text export: {e}")))?;
    Ok(text_content(uri, "text/plain", &text))
}

fn json_content(uri: &str, value: &Value) -> Result<Value, RpcError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| RpcError::internal(format!("failed to serialize resource: {e}")))?;
    Ok(text_content(uri, "application/json", &text))
}

fn text_content(uri: &str, mime_type: &str, text: &str) -> Value {
    json!({
        "contents": [{
            "uri": uri,
            "mimeType": mime_type,
            "text": text,
        }]
    })
}

fn not_found(uri: &str) -> RpcError {
    RpcError::new(
        jsonrpc::RESOURCE_NOT_FOUND,
        format!("resource not found: {uri}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{Branch, MfrDocument, Paragraph, PersonRecord, Rank};
    use mfr_sign::mock::MockSmartCardProvider;
    use mfr_store::LocalStore;

    fn test_server() -> McpServer {
        McpServer::new(
            LocalStore::open_in_memory().unwrap(),
            Box::new(MockSmartCardProvider::new()),
        )
    }

    #[test]
    fn list_includes_static_and_stored_documents() {
        let server = test_server();
        let initial = list(&server).unwrap();
        let uris: Vec<&str> = initial["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["uri"].as_str().unwrap())
            .collect();
        assert_eq!(uris, vec![URI_AFH33_337_RULES, URI_TEMPLATES, URI_PERSONNEL]);

        let doc = MfrDocument::new_mfr("Quarterly Readiness Review");
        server.store().save_document(&doc).unwrap();

        let with_doc = list(&server).unwrap();
        let resources = with_doc["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 4);
        assert_eq!(resources[3]["uri"], format!("mfr://documents/{}", doc.id));
        assert_eq!(resources[3]["name"], "Quarterly Readiness Review");
    }

    #[test]
    fn templates_list_exposes_document_uri_templates() {
        let t = templates_list();
        let arr = t["resourceTemplates"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["uriTemplate"], URI_TEMPLATE_DOCUMENT_JSON);
        assert_eq!(arr[0]["mimeType"], "application/json");
        assert_eq!(arr[1]["uriTemplate"], URI_TEMPLATE_DOCUMENT_TEXT);
        assert_eq!(arr[1]["mimeType"], "text/plain");
    }

    #[test]
    fn read_rules_contains_key_afh_standards() {
        let server = test_server();
        let res = read(&server, &json!({ "uri": URI_AFH33_337_RULES })).unwrap();
        let content = &res["contents"][0];
        assert_eq!(content["uri"], URI_AFH33_337_RULES);
        assert_eq!(content["mimeType"], "text/markdown");
        let text = content["text"].as_str().unwrap();
        assert!(text.contains("AFH 33-337"));
        assert!(text.contains("TNQ-HDR-001"));
        assert!(text.contains("TNQ-SIG-001"));
        assert!(text.contains("TNQ-ATCH-001"));
        assert!(text.contains("TNQ-STYLE-003"));
        assert!(text.contains("prepare_cac_sign_pdf"));
    }

    #[test]
    fn read_templates_includes_builtin_and_custom() {
        let server = test_server();
        let doc = MfrDocument::new_mfr("");
        server
            .store()
            .save_custom_template("Squadron Weekly", "Custom weekly sync", &doc)
            .unwrap();

        let res = read(&server, &json!({ "uri": URI_TEMPLATES })).unwrap();
        let content = &res["contents"][0];
        assert_eq!(content["mimeType"], "application/json");
        let parsed: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
        let templates = parsed["templates"].as_array().unwrap();
        assert_eq!(parsed["count"].as_u64().unwrap() as usize, templates.len());
        assert!(templates.iter().any(|t| t["id"] == "mfr-blank" && t["source"] == "builtin"));
        assert!(
            templates
                .iter()
                .any(|t| t["name"] == "Squadron Weekly" && t["source"] == "custom")
        );
    }

    #[test]
    fn read_personnel_returns_directory_and_default_author() {
        let server = test_server();
        let p = PersonRecord {
            id: Uuid::new_v4(),
            first_name: "Jane".into(),
            middle_initial: Some("Q".into()),
            last_name: "Doe".into(),
            suffix: None,
            rank: Rank::Maj,
            custom_rank: None,
            branch: Branch::USAF,
            credentials: None,
            duty_title: "Director of Operations".into(),
            org_symbol: "79 FS/DO".into(),
            org_name: Some("79th Fighter Squadron".into()),
            street_address: None,
            city_state_zip: None,
            dsn_phone: None,
            comm_phone: None,
            email: None,
            is_default_author: true,
            use_count: 0,
            last_used_at: None,
        };
        server.store().upsert_person(&p).unwrap();

        let res = read(&server, &json!({ "uri": URI_PERSONNEL })).unwrap();
        let content = &res["contents"][0];
        assert_eq!(content["mimeType"], "application/json");
        let parsed: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["count"], 1);
        assert_eq!(parsed["default_author_id"], p.id.to_string());
        assert_eq!(parsed["personnel"][0]["rank"], "Maj");
        assert!(parsed["personnel"][0]["mfr_signature_preview"].is_object());
    }

    #[test]
    fn read_document_json_and_text() {
        let server = test_server();
        let mut doc = MfrDocument::new_mfr("Quarterly Flight Safety Sync");
        doc.paragraphs = vec![
            Paragraph::new(0, "This memorandum records the quarterly flight safety sync."),
            Paragraph::new(0, "All flight leads will complete currency checks by 30 October 2026."),
        ];
        server.store().save_document(&doc).unwrap();

        let json_uri = format!("mfr://documents/{}", doc.id);
        let res = read(&server, &json!({ "uri": json_uri })).unwrap();
        assert_eq!(res["contents"][0]["mimeType"], "application/json");
        let parsed: Value =
            serde_json::from_str(res["contents"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["document"]["subject"], "Quarterly Flight Safety Sync");
        assert_eq!(parsed["outline"][0]["label"], "1.");
        assert!(parsed["layout"]["page_count"].as_u64().unwrap() >= 1);
        assert!(parsed["lint_summary"].is_object());

        let text_uri = format!("mfr://documents/{}/text", doc.id);
        let res = read(&server, &json!({ "uri": text_uri })).unwrap();
        assert_eq!(res["contents"][0]["mimeType"], "text/plain");
        let text = res["contents"][0]["text"].as_str().unwrap();
        assert!(text.contains("MEMORANDUM FOR  RECORD"));
        assert!(text.contains("SUBJECT:  Quarterly Flight Safety Sync"));
        assert!(text.contains("1.  This memorandum records"));
    }

    #[test]
    fn read_errors_on_missing_invalid_or_unknown_uri() {
        let server = test_server();
        let err = read(&server, &json!({})).unwrap_err();
        assert_eq!(err.code, jsonrpc::INVALID_PARAMS);

        let err = read(&server, &json!({ "uri": "mfr://unknown" })).unwrap_err();
        assert_eq!(err.code, jsonrpc::RESOURCE_NOT_FOUND);

        let err = read(&server, &json!({ "uri": "mfr://documents/not-a-uuid" })).unwrap_err();
        assert_eq!(err.code, jsonrpc::RESOURCE_NOT_FOUND);

        let missing = Uuid::new_v4();
        let err = read(&server, &json!({ "uri": format!("mfr://documents/{missing}") })).unwrap_err();
        assert_eq!(err.code, jsonrpc::RESOURCE_NOT_FOUND);

        let err = read(
            &server,
            &json!({ "uri": format!("mfr://documents/{missing}/text") }),
        )
        .unwrap_err();
        assert_eq!(err.code, jsonrpc::RESOURCE_NOT_FOUND);

        let err = read(
            &server,
            &json!({ "uri": format!("mfr://documents/{missing}/extra") }),
        )
        .unwrap_err();
        assert_eq!(err.code, jsonrpc::RESOURCE_NOT_FOUND);
    }
}
