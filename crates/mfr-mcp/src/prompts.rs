//! MCP Prompts (`prompts/list`, `prompts/get`).
//!
//! Provides guided workflows so connected AI agents author, audit, and convert
//! Air Force Memorandums for Record and Official Memorandums in strict compliance
//! with AFH 33-337 (*The Tongue and Quill*, 27 May 2015):
//!
//! * `draft_mfr` — Guided compliant MFR/memorandum authoring workflow with a
//!   mandatory `lint_document` + `apply_fixes` verification loop.
//! * `review_mfr` — AFH 33-337 compliance audit & fix workflow for an existing document.
//! * `convert_notes_to_mfr` — Structured conversion of raw meeting, call, or verbal
//!   tasking notes into a compliant Separate-Page MFR.

use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::McpServer;
use crate::jsonrpc::RpcError;
use crate::resources::{URI_AFH33_337_RULES, URI_PERSONNEL, URI_TEMPLATES};
use crate::tools::{analyze, summary_json};

pub const PROMPT_DRAFT_MFR: &str = "draft_mfr";
pub const PROMPT_REVIEW_MFR: &str = "review_mfr";
pub const PROMPT_CONVERT_NOTES_TO_MFR: &str = "convert_notes_to_mfr";

/// `prompts/list`: returns all guided prompt definitions and their arguments.
pub fn list() -> Value {
    json!({
        "prompts": [
            {
                "name": PROMPT_DRAFT_MFR,
                "description": "Guided AFH 33-337 compliant MFR or Official Memorandum authoring workflow with a mandatory lint_document + apply_fixes verification loop before export.",
                "arguments": [
                    {
                        "name": "topic",
                        "description": "Subject or purpose of the memorandum.",
                        "required": true,
                    },
                    {
                        "name": "document_kind",
                        "description": "Document kind (MfrSeparatePage [default], OfficialMemo, InTurnMemo, MfrExplanatoryNote, MfrCompactNote, IndorsementMemo, DecisionMemo).",
                        "required": false,
                    },
                    {
                        "name": "template_id",
                        "description": "Built-in or custom template ID (e.g. mfr-blank, mfr-meeting, mfr-policy, mfr-aar, mfr-trip, official-memo).",
                        "required": false,
                    },
                    {
                        "name": "recipients",
                        "description": "MEMORANDUM FOR recipient(s), e.g. 'RECORD' or '79 FS/CC'.",
                        "required": false,
                    },
                    {
                        "name": "key_points",
                        "description": "Key facts, decisions, dates, or points to cover in the body.",
                        "required": false,
                    },
                    {
                        "name": "export_format",
                        "description": "Optional final export format: pdf, docx, markdown, plaintext, or mfr_json.",
                        "required": false,
                    },
                ],
            },
            {
                "name": PROMPT_REVIEW_MFR,
                "description": "Audit an existing stored MFR against AFH 33-337 (The Tongue and Quill), report errors/warnings/style notes with page citations, and apply safe fixes.",
                "arguments": [
                    {
                        "name": "document_id",
                        "description": "UUID of the stored document to audit (from list_documents or mfr://documents/{id}).",
                        "required": true,
                    },
                    {
                        "name": "auto_fix",
                        "description": "Whether to automatically apply safe Tongue & Quill fixes ('true' or 'false'; default 'true').",
                        "required": false,
                    },
                ],
            },
            {
                "name": PROMPT_CONVERT_NOTES_TO_MFR,
                "description": "Convert raw meeting, phone call, or verbal tasking notes into a structured, AFH 33-337 compliant Separate-Page Memorandum for Record.",
                "arguments": [
                    {
                        "name": "notes",
                        "description": "Raw meeting, phone call, or verbal tasking notes to convert.",
                        "required": true,
                    },
                    {
                        "name": "subject",
                        "description": "Optional suggested SUBJECT: line (will be normalized to Title Case).",
                        "required": false,
                    },
                    {
                        "name": "event_date",
                        "description": "Optional event or meeting date (YYYY-MM-DD; defaults to today).",
                        "required": false,
                    },
                    {
                        "name": "attendees",
                        "description": "Optional attendee list (rank, name, office symbol).",
                        "required": false,
                    },
                ],
            },
        ]
    })
}

/// `prompts/get`: renders the requested prompt with validated arguments.
pub fn get(server: &McpServer, params: &Value) -> Result<Value, RpcError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("prompts/get requires a non-empty string \"name\""))?;

    let empty = Map::new();
    let args = match params.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(RpcError::invalid_params(
                "prompts/get \"arguments\" must be an object",
            ));
        }
    };

    match name {
        PROMPT_DRAFT_MFR => build_draft_mfr(args),
        PROMPT_REVIEW_MFR => build_review_mfr(server, args),
        PROMPT_CONVERT_NOTES_TO_MFR => build_convert_notes_to_mfr(args),
        other => Err(RpcError::invalid_params(format!("unknown prompt: {other}"))),
    }
}

fn req_arg<'a>(args: &'a Map<String, Value>, key: &str, prompt: &str) -> Result<&'a str, RpcError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            RpcError::invalid_params(format!(
                "prompt `{prompt}` requires non-empty string argument `{key}`"
            ))
        })
}

fn opt_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        Some(_) => Err(RpcError::invalid_params(format!(
            "prompt argument `{key}` must be a string"
        ))),
    }
}

fn prompt_result(description: &str, user_text: String) -> Value {
    json!({
        "description": description,
        "messages": [
            {
                "role": "user",
                "content": {
                    "type": "text",
                    "text": user_text,
                }
            }
        ]
    })
}

fn build_draft_mfr(args: &Map<String, Value>) -> Result<Value, RpcError> {
    let topic = req_arg(args, "topic", PROMPT_DRAFT_MFR)?;
    let kind = opt_arg(args, "document_kind")?.unwrap_or("MfrSeparatePage");
    let template_id = opt_arg(args, "template_id")?;
    let recipients = opt_arg(args, "recipients")?;
    let key_points = opt_arg(args, "key_points")?;
    let export_format = opt_arg(args, "export_format")?;

    let mut brief = format!(
        "Draft an AFH 33-337 (The Tongue and Quill) compliant memorandum in MFR Studio.\n\n\
         ### Request\n\
         - **Topic / Purpose**: {topic}\n\
         - **Document Kind**: `{kind}`\n"
    );
    if let Some(tid) = template_id {
        brief.push_str(&format!("- **Preferred Template**: `{tid}`\n"));
    }
    if let Some(rec) = recipients {
        brief.push_str(&format!("- **MEMORANDUM FOR**: {rec}\n"));
    }
    if let Some(points) = key_points {
        brief.push_str(&format!("- **Key Points to Cover**: {points}\n"));
    }
    if let Some(fmt) = export_format {
        brief.push_str(&format!("- **Target Export Format**: `{fmt}`\n"));
    }

    brief.push_str(&format!(
        "\n### Mandatory Authoring Workflow\n\
         1. **Load Standards & Context**:\n\
            - Read `{URI_AFH33_337_RULES}` for exact AFH 33-337 formatting, signature, and linter rules.\n\
            - Inspect `{URI_TEMPLATES}` (or call `list_templates`) to pick the best template.\n\
            - Inspect `{URI_PERSONNEL}` (or call `search_personnel`) to check the default author and any signers/recipients.\n\
         2. **Create & Populate the Document**:\n\
            - Call `create_document` with the chosen `template_id` (and `kind: \"{kind}\"` if different from the template's kind).\n\
            - Set a concise Title Case `subject` and proper `memorandum_for` (use `[\"RECORD\"]` and omit `from` for `MfrSeparatePage`; include `from` for `OfficialMemo`).\n\
            - Write the body via `set_paragraphs` (or `insert_paragraph` / `update_paragraph`). **NEVER type manual numbering labels (`1.`, `a.`, `(1)`) into paragraph text** — set integer `depth` (`0..=6`) instead, and avoid orphan subparagraphs (`a.` without `b.`).\n\
            - Lead with Bottom Line Up Front (BLUF), use active voice, expand unfamiliar acronyms on first use, and include a final point-of-contact paragraph for `OfficialMemo`.\n\
            - Apply the signature block via `apply_signature_from_person` (or `update_document`), ensuring Colonel and General Officer ranks are spelled out in full.\n\
         3. **Mandatory Lint & Fix Verification Loop**:\n\
            - Call `lint_document` on the `document_id`.\n\
            - Call `apply_fixes` to resolve all safe auto-fixable diagnostics.\n\
            - Manually resolve any remaining errors or high-value warnings (via `update_document` / `update_paragraph`).\n\
            - Re-run `lint_document` and verify `lint_summary.errors == 0` (repeat until zero errors remain).\n\
         4. **Layout Check & Delivery**:\n\
            - Call `get_layout_metrics` to confirm page count, margins, font size (12/11/10 pt), and `signature_orphaned == false`.\n\
            - Read `mfr://documents/<id>/text` (or call `export_document`) to inspect the final rendered memorandum.\n\
            - If CAC signing is requested, call `prepare_cac_sign_pdf` (NEVER ask for or pass a smart card PIN over MCP).\n\
            - Report the `document_id`, final `lint_summary`, layout summary, and exported artifact (if requested)."
    ));

    Ok(prompt_result(
        "Guided AFH 33-337 compliant MFR authoring workflow with mandatory lint/fix loop.",
        brief,
    ))
}

fn build_review_mfr(server: &McpServer, args: &Map<String, Value>) -> Result<Value, RpcError> {
    let doc_id = req_arg(args, "document_id", PROMPT_REVIEW_MFR)?;
    let auto_fix = match opt_arg(args, "auto_fix")? {
        None => true,
        Some(v) if v.eq_ignore_ascii_case("true") => true,
        Some(v) if v.eq_ignore_ascii_case("false") => false,
        Some(other) => {
            return Err(RpcError::invalid_params(format!(
                "prompt argument `auto_fix` must be 'true' or 'false' (got {other:?})"
            )));
        }
    };

    let mut context_note = String::new();
    if let Ok(uuid) = Uuid::parse_str(doc_id)
        && let Ok(Some(doc)) = server.store().get_document(uuid)
    {
        let (rendered, diags) = analyze(&doc);
        let summary = summary_json(&diags);
        context_note = format!(
            "\n### Current Document Snapshot\n\
             - **Subject**: {}\n\
             - **Kind**: `{:?}` ({})\n\
             - **Pages**: {} (font {} pt, signature_orphaned: {})\n\
             - **Current Lint Summary**: {}\n",
            if doc.subject.trim().is_empty() {
                "(blank)"
            } else {
                doc.subject.as_str()
            },
            doc.kind,
            doc.kind.display_name(),
            rendered.metrics.page_count,
            rendered.metrics.font_size_pt,
            rendered.metrics.signature_orphaned,
            summary["display"].as_str().unwrap_or_default(),
        );
    }

    let fix_step = if auto_fix {
        "3. **Apply Safe Fixes & Resolve Errors**:\n\
            - Call `apply_fixes` (with no explicit list) to apply all safe Tongue & Quill fixes automatically.\n\
            - For any remaining `error` diagnostics (e.g., forbidden signature phrases, vague attachment titles, manual numbering) or `warning` diagnostics (e.g., orphan subparagraphs, unreferenced attachments), fix them with `update_document` / `update_paragraph` or clearly explain what requires author input.\n\
            - Re-run `lint_document` until `lint_summary.errors == 0`."
    } else {
        "3. **Recommend Fixes (Read-Only Audit)**:\n\
            - `auto_fix` is `false`: do NOT modify the document yet.\n\
            - List each recommended `apply_fixes` action and manual edit so the user can approve them."
    };

    let text = format!(
        "Perform a thorough AFH 33-337 (The Tongue and Quill) compliance audit on MFR document `{doc_id}`.\n\
         {context_note}\n\
         ### Audit Procedure\n\
         1. **Inspect Document & Rules**:\n\
            - Read `{URI_AFH33_337_RULES}` for exact compliance rules.\n\
            - Read `mfr://documents/{doc_id}` and `mfr://documents/{doc_id}/text` (or call `get_document` with `include_plaintext: true`).\n\
         2. **Run Compliance & Layout Checks**:\n\
            - Call `lint_document` with `document_id: \"{doc_id}\"` and `min_severity: \"info\"`.\n\
            - Call `get_layout_metrics` to verify margins, auto-fit font size, attachment overflow, and `signature_orphaned`.\n\
            - Group findings by severity (`Error`, `Warning`, `Info` / style) with exact `rule_id`, AFH 33-337 page citation, and target field/paragraph.\n\
         {fix_step}\n\
         4. **Deliver Audit Report**:\n\
            - Summarize what was fixed (if `auto_fix` was enabled), any remaining warnings/style suggestions (active voice, unexpanded acronyms, confusables), and whether the document is export-ready (`lint_summary.export_ready == true`)."
    );

    Ok(prompt_result(
        "AFH 33-337 compliance audit and fix workflow for an existing MFR.",
        text,
    ))
}

fn build_convert_notes_to_mfr(args: &Map<String, Value>) -> Result<Value, RpcError> {
    let notes = req_arg(args, "notes", PROMPT_CONVERT_NOTES_TO_MFR)?;
    let subject = opt_arg(args, "subject")?;
    let event_date = opt_arg(args, "event_date")?;
    let attendees = opt_arg(args, "attendees")?;

    let mut metadata = String::new();
    if let Some(s) = subject {
        metadata.push_str(&format!("- **Suggested Subject**: {s}\n"));
    }
    if let Some(d) = event_date {
        metadata.push_str(&format!("- **Event Date**: {d}\n"));
    }
    if let Some(a) = attendees {
        metadata.push_str(&format!("- **Attendees**: {a}\n"));
    }

    let text = format!(
        "Convert the raw notes below into a structured, AFH 33-337 compliant **Separate-Page Memorandum for Record (`MfrSeparatePage`)** in MFR Studio.\n\n\
         {metadata}\
         ### Raw Notes\n\
         ```text\n\
         {notes}\n\
         ```\n\n\
         ### Conversion Workflow\n\
         1. **Check Standards & Personnel**:\n\
            - Read `{URI_AFH33_337_RULES}` and `{URI_PERSONNEL}` (to verify the default author and exact rank/office symbols for attendees).\n\
         2. **Create Separate-Page MFR**:\n\
            - Call `create_document` with `template_id: \"mfr-meeting\"` (or `\"mfr-blank\"`), `kind: \"MfrSeparatePage\"`, `memorandum_for: [\"RECORD\"]`, and **no `from` field** (Separate-Page MFRs omit `FROM:`).\n\
            - Craft a concise Title Case `subject` summarizing the meeting, call, or verbal tasking.\n\
            - Set `date` to the event/record date if provided.\n\
         3. **Structure the Body Cleanly**:\n\
            - Organize the raw notes into clear, factual, active-voice paragraphs using `set_paragraphs`:\n\
              * Paragraph 1 (`depth: 0`): **Purpose / BLUF** — what happened, when, where, and with whom (including attendees).\n\
              * Paragraph 2 (`depth: 0`): **Key Discussion Points & Decisions** — use `depth: 1` subparagraphs ONLY when there are at least 2 sub-items (never create an orphan `a.` without `b.`).\n\
              * Paragraph 3 (`depth: 0`): **Action Items & Suspenses** — owner (office symbol/name), deliverable, and due date.\n\
            - **NEVER type `1.`, `a.`, `(1)` into paragraph text** — set `depth` only.\n\
            - Do not invent facts, dates, or names not present in the notes; flag any missing details for the user.\n\
         4. **Mandatory Lint & Fix Verification Loop**:\n\
            - Call `lint_document` → `apply_fixes` → resolve any remaining errors manually → re-run `lint_document` until `lint_summary.errors == 0`.\n\
            - Read `mfr://documents/<id>/text` to review the rendered MFR and present the `document_id`, plain-text preview, and any follow-up questions to the user."
    );

    Ok(prompt_result(
        "Convert raw meeting/call notes into a structured AFH 33-337 Separate-Page MFR.",
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::MfrDocument;
    use mfr_sign::mock::MockSmartCardProvider;
    use mfr_store::LocalStore;

    fn test_server() -> McpServer {
        McpServer::new(
            LocalStore::open_in_memory().unwrap(),
            Box::new(MockSmartCardProvider::new()),
        )
    }

    #[test]
    fn list_exposes_all_three_guided_prompts() {
        let res = list();
        let prompts = res["prompts"].as_array().unwrap();
        let names: Vec<&str> = prompts
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![PROMPT_DRAFT_MFR, PROMPT_REVIEW_MFR, PROMPT_CONVERT_NOTES_TO_MFR]
        );
        for p in prompts {
            assert!(!p["description"].as_str().unwrap().is_empty());
            assert!(p["arguments"].is_array());
        }
    }

    #[test]
    fn get_draft_mfr_includes_lint_loop_and_arguments() {
        let server = test_server();
        let res = get(
            &server,
            &json!({
                "name": PROMPT_DRAFT_MFR,
                "arguments": {
                    "topic": "Flight Line Safety Stand-Down",
                    "document_kind": "OfficialMemo",
                    "recipients": "79 FS/ALL",
                    "key_points": "Mandatory attendance on 20 Oct 2026",
                    "export_format": "pdf",
                }
            }),
        )
        .unwrap();
        assert_eq!(res["messages"][0]["role"], "user");
        let text = res["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(text.contains("Flight Line Safety Stand-Down"));
        assert!(text.contains("OfficialMemo"));
        assert!(text.contains("79 FS/ALL"));
        assert!(text.contains("lint_document"));
        assert!(text.contains("apply_fixes"));
        assert!(text.contains(URI_AFH33_337_RULES));
        assert!(text.contains("prepare_cac_sign_pdf"));
    }

    #[test]
    fn get_review_mfr_embeds_snapshot_when_document_exists() {
        let server = test_server();
        let doc = MfrDocument::new_mfr("lowercase subject test");
        server.store().save_document(&doc).unwrap();

        let res = get(
            &server,
            &json!({
                "name": PROMPT_REVIEW_MFR,
                "arguments": { "document_id": doc.id.to_string() }
            }),
        )
        .unwrap();
        let text = res["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(text.contains(&doc.id.to_string()));
        assert!(text.contains("lowercase subject test"));
        assert!(text.contains("apply_fixes"));

        let ro = get(
            &server,
            &json!({
                "name": PROMPT_REVIEW_MFR,
                "arguments": { "document_id": doc.id.to_string(), "auto_fix": "false" }
            }),
        )
        .unwrap();
        let ro_text = ro["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(ro_text.contains("Read-Only Audit"));
    }

    #[test]
    fn get_convert_notes_to_mfr_includes_raw_notes_and_rules() {
        let server = test_server();
        let res = get(
            &server,
            &json!({
                "name": PROMPT_CONVERT_NOTES_TO_MFR,
                "arguments": {
                    "notes": "Met with 79 MXS/CC. Agreed to shift morning go by 30 mins starting Monday.",
                    "subject": "Shift Change Coordination",
                    "event_date": "2026-10-15",
                    "attendees": "Lt Col Smith (79 FS/CC), Maj Jones (79 MXS/CC)",
                }
            }),
        )
        .unwrap();
        let text = res["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(text.contains("Met with 79 MXS/CC"));
        assert!(text.contains("MfrSeparatePage"));
        assert!(text.contains("Shift Change Coordination"));
        assert!(text.contains("lint_document"));
        assert!(text.contains("apply_fixes"));
    }

    #[test]
    fn get_validates_prompt_name_and_required_arguments() {
        let server = test_server();
        let err = get(&server, &json!({})).unwrap_err();
        assert_eq!(err.code, crate::jsonrpc::INVALID_PARAMS);

        let err = get(&server, &json!({ "name": "nonexistent" })).unwrap_err();
        assert_eq!(err.code, crate::jsonrpc::INVALID_PARAMS);

        let err = get(&server, &json!({ "name": PROMPT_DRAFT_MFR })).unwrap_err();
        assert_eq!(err.code, crate::jsonrpc::INVALID_PARAMS);

        let err = get(
            &server,
            &json!({ "name": PROMPT_REVIEW_MFR, "arguments": { "document_id": "abc", "auto_fix": "maybe" } }),
        )
        .unwrap_err();
        assert_eq!(err.code, crate::jsonrpc::INVALID_PARAMS);

        let err = get(
            &server,
            &json!({ "name": PROMPT_CONVERT_NOTES_TO_MFR, "arguments": { "notes": "   " } }),
        )
        .unwrap_err();
        assert_eq!(err.code, crate::jsonrpc::INVALID_PARAMS);
    }
}
