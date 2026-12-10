//! MCP tool registry: definitions with strict JSON Schemas, `tools/list`, and `tools/call`
//! dispatch, plus shared document/view helpers used by every tool family.

mod compliance;
mod documents;
mod export;
mod outline;
mod personnel;

use chrono::Utc;
use mfr_core::{MfrDocument, Paragraph, compute_paragraph_labels};
use mfr_layout::{RenderedDocument, layout_document};
use mfr_lint::{Diagnostic, DiagnosticTarget, Severity, lint_summary};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::McpServer;
use crate::args::{Args, ToolError, ToolResult, find_secret_key, validate};
use crate::jsonrpc::RpcError;

pub use export::base64_encode;
pub(crate) use documents::full_document_view;
pub(crate) use personnel::person_json;

/// Signature of every tool handler.
pub type Handler = fn(&mut McpServer, Args<'_>) -> ToolResult<Value>;

/// A registered MCP tool.
pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
    pub handler: Handler,
}

impl ToolDef {
    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": {
                "title": self.title,
                "readOnlyHint": self.read_only,
                "destructiveHint": self.destructive,
                "idempotentHint": self.read_only,
                "openWorldHint": false,
            },
        })
    }
}

/// Every tool exposed by the server, in `tools/list` order.
pub fn registry() -> Vec<ToolDef> {
    let mut tools = Vec::new();
    tools.extend(documents::tools());
    tools.extend(outline::tools());
    tools.extend(compliance::tools());
    tools.extend(personnel::tools());
    tools.extend(export::tools());
    tools
}

/// `tools/list` result.
pub fn list_tools() -> Value {
    let tools: Vec<Value> = registry().iter().map(ToolDef::to_json).collect();
    json!({ "tools": tools })
}

/// `tools/call` handler. Unknown tools are protocol errors; argument and execution
/// failures are returned as `isError: true` tool results so agents can self-correct.
pub fn call_tool(server: &mut McpServer, params: &Value) -> Result<Value, RpcError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("tools/call requires a string \"name\""))?;
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => return Err(RpcError::invalid_params("\"arguments\" must be an object")),
    };

    // Security gate: never accept smart card secrets over JSON-RPC. The value is dropped
    // here without being echoed, stored, or logged.
    if let Some(key) = find_secret_key(&arguments) {
        drop(arguments);
        return Ok(error_result(&format!(
            "Refused: argument `{key}` looks like a smart card PIN or password. PINs are never \
             accepted over MCP. Use prepare_cac_sign_pdf and have the user sign locally in MFR \
             Studio or Adobe Acrobat, where the PIN is entered in a trusted dialog."
        )));
    }

    let tools = registry();
    let tool = tools
        .iter()
        .find(|t| t.name == name)
        .ok_or_else(|| RpcError::invalid_params(format!("unknown tool: {name}")))?;

    if let Err(e) = validate(&tool.input_schema, &arguments, "") {
        return Ok(error_result(&format!("Invalid arguments for {name}: {e}")));
    }
    match (tool.handler)(server, Args::new(&arguments)) {
        Ok(value) => Ok(success_result(&value)),
        Err(e) => Ok(error_result(&e.0)),
    }
}

fn success_result(value: &Value) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    json!({ "content": [{ "type": "text", "text": text }], "isError": false })
}

fn error_result(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

// ---------------------------------------------------------------------------------------------
// Schema helpers
// ---------------------------------------------------------------------------------------------

/// A strict object schema (`additionalProperties: false`).
pub(crate) fn object_schema(properties: Map<String, Value>, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// Builds a property map from `(name, schema)` pairs.
pub(crate) fn props(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

pub(crate) fn document_id_prop() -> (&'static str, Value) {
    (
        "document_id",
        json!({ "type": "string", "description": "Document UUID (from list_documents / create_document)." }),
    )
}

// ---------------------------------------------------------------------------------------------
// Shared document helpers
// ---------------------------------------------------------------------------------------------

/// Loads the document named by `document_id`.
pub(crate) fn load_document(server: &McpServer, args: Args<'_>) -> ToolResult<MfrDocument> {
    let id = args.req_uuid("document_id")?;
    server
        .store()
        .get_document(id)?
        .ok_or_else(|| ToolError::new(format!("document {id} not found")))
}

/// Stamps `updated_at` and persists the document (visible live in the desktop app via WAL).
pub(crate) fn save_document(server: &McpServer, doc: &mut MfrDocument) -> ToolResult<()> {
    doc.updated_at = Utc::now();
    server.store().save_document(doc)?;
    Ok(())
}

/// Enforces AFH 33-337 outline invariants: first paragraph at depth 0, each subsequent
/// paragraph at most one level deeper than its predecessor, and never past `[1]`.
pub(crate) fn normalize_depths(paragraphs: &mut [Paragraph]) {
    if let Some(first) = paragraphs.first_mut() {
        first.depth = 0;
    }
    for i in 1..paragraphs.len() {
        let max = paragraphs[i - 1]
            .depth
            .saturating_add(1)
            .min(mfr_core::MAX_PARAGRAPH_DEPTH);
        if paragraphs[i].depth > max {
            paragraphs[i].depth = max;
        }
    }
}

/// Paragraph outline with auto-computed AFH 33-337 labels.
pub(crate) fn outline_json(doc: &MfrDocument) -> Value {
    let labels = compute_paragraph_labels(&doc.paragraphs);
    let items: Vec<Value> = doc
        .paragraphs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let label = labels.get(i);
            json!({
                "index": i,
                "id": p.id,
                "depth": p.depth,
                "label": label.map(|l| l.text.as_str()).unwrap_or_default(),
                "label_underlined": label.is_some_and(|l| l.underlined),
                "text": p.text,
            })
        })
        .collect();
    Value::Array(items)
}

/// Compact library entry.
pub(crate) fn document_summary(doc: &MfrDocument) -> Value {
    json!({
        "id": doc.id,
        "kind": doc.kind,
        "kind_display": doc.kind.display_name(),
        "subject": doc.subject,
        "date": doc.date.to_string(),
        "formatted_date": doc.formatted_date(),
        "paragraph_count": doc.paragraphs.len(),
        "word_count": doc.word_count(),
        "tags": doc.tags,
        "created_at": doc.created_at,
        "updated_at": doc.updated_at,
    })
}

/// Runs the full layout + lint pass.
pub(crate) fn analyze(doc: &MfrDocument) -> (RenderedDocument, Vec<Diagnostic>) {
    let rendered = layout_document(doc);
    let diags = mfr_lint::lint_document(doc, &rendered.metrics);
    (rendered, diags)
}

pub(crate) fn severity_name(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

/// Agent-friendly diagnostics (with paragraph indexes resolved).
pub(crate) fn diagnostics_json(doc: &MfrDocument, diags: &[Diagnostic]) -> Value {
    let items: Vec<Value> = diags
        .iter()
        .map(|d| {
            let (target, paragraph_index, extra_id) = match &d.target {
                DiagnosticTarget::Header(field) => (format!("header:{field}"), None, None),
                DiagnosticTarget::Paragraph(id) => (
                    "paragraph".to_string(),
                    doc.paragraphs.iter().position(|p| p.id == *id),
                    Some(*id),
                ),
                DiagnosticTarget::Signature => ("signature".to_string(), None, None),
                DiagnosticTarget::Attachment(id) => ("attachment".to_string(), None, Some(*id)),
                DiagnosticTarget::Document => ("document".to_string(), None, None),
            };
            let mut obj = json!({
                "rule_id": d.rule_id,
                "severity": severity_name(d.severity),
                "message": d.message,
                "reference": d.reference,
                "target": target,
                "fix": d.fix,
                "fix_is_safe": d.fix.as_ref().map(|f| f.is_safe()),
            });
            if let Some(idx) = paragraph_index {
                obj["paragraph_index"] = json!(idx);
            }
            if let Some(id) = extra_id {
                obj["target_id"] = json!(id);
            }
            obj
        })
        .collect();
    Value::Array(items)
}

pub(crate) fn summary_json(diags: &[Diagnostic]) -> Value {
    let s = lint_summary(diags);
    json!({
        "errors": s.errors,
        "warnings": s.warnings,
        "infos": s.infos,
        "display": s.to_string(),
        "export_ready": s.errors == 0,
    })
}

/// Layout metrics, signature rectangles (top-left and PDF coordinates), and pagination.
pub(crate) fn layout_json(rendered: &RenderedDocument) -> Value {
    let signatures: Vec<Value> = rendered
        .signatures
        .iter()
        .map(|s| {
            let page_height = rendered
                .pages
                .get(s.page_index)
                .map_or(mfr_layout::LETTER_HEIGHT_PT, |p| p.height_pt);
            json!({
                "role": s.role,
                "page_index": s.page_index,
                "page_number": s.page_index + 1,
                "x_pt": s.x_pt,
                "y_pt": s.y_pt,
                "width_pt": s.width_pt,
                "height_pt": s.height_pt,
                "pdf_rect": mfr_export::signature_rect_to_pdf_coords(s, page_height),
            })
        })
        .collect();
    let m = &rendered.metrics;
    json!({
        "page_count": m.page_count,
        "font_size_pt": m.font_size_pt,
        "margins": {
            "top_to_date_in": m.margins.top_to_date_pt / mfr_layout::INCH_PT,
            "left_in": m.margins.left_pt / mfr_layout::INCH_PT,
            "right_in": m.margins.right_pt / mfr_layout::INCH_PT,
            "bottom_in": m.margins.bottom_pt / mfr_layout::INCH_PT,
        },
        "estimated_body_lines": m.estimated_body_lines,
        "signature_orphaned": m.signature_orphaned,
        "signature_x_pt": m.signature_x_pt,
        "line_height_pt": rendered.line_height_pt,
        "attachments_on_separate_page": rendered.attachments_on_separate_page,
        "lines_pulled_for_signature": rendered.lines_pulled_for_signature,
        "signature_rects": signatures,
    })
}

/// Compact post-edit state returned by mutating outline/compliance tools.
pub(crate) fn document_state(doc: &MfrDocument) -> Value {
    let (rendered, diags) = analyze(doc);
    json!({
        "document_id": doc.id,
        "outline": outline_json(doc),
        "page_count": rendered.metrics.page_count,
        "lint_summary": summary_json(&diags),
    })
}

/// Parses a paragraph reference (`paragraph_id` or `index`) into an index.
pub(crate) fn resolve_paragraph(doc: &MfrDocument, args: Args<'_>) -> ToolResult<usize> {
    if let Some(id) = args.uuid("paragraph_id")? {
        return doc
            .paragraphs
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| ToolError::new(format!("paragraph {id} not found in document")));
    }
    let idx = args
        .usize("index")?
        .ok_or_else(|| ToolError::new("provide `paragraph_id` or `index`"))?;
    if idx >= doc.paragraphs.len() {
        return Err(ToolError::new(format!(
            "index {idx} out of range (document has {} paragraphs)",
            doc.paragraphs.len()
        )));
    }
    Ok(idx)
}

pub(crate) fn paragraph_ref_props() -> Vec<(&'static str, Value)> {
    vec![
        (
            "paragraph_id",
            json!({ "type": "string", "description": "Paragraph UUID (preferred; stable across edits)." }),
        ),
        (
            "index",
            json!({ "type": "integer", "minimum": 0, "description": "0-based paragraph index (alternative to paragraph_id)." }),
        ),
    ]
}

/// Random v4 UUID (re-exported for handlers).
pub(crate) fn new_id() -> Uuid {
    Uuid::new_v4()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registry_has_every_required_tool_with_strict_schemas() {
        let required = [
            "list_documents",
            "search_documents",
            "get_document",
            "create_document",
            "update_document",
            "delete_document",
            "set_paragraphs",
            "insert_paragraph",
            "update_paragraph",
            "delete_paragraph",
            "indent_paragraph",
            "outdent_paragraph",
            "move_paragraph",
            "lint_document",
            "apply_fixes",
            "get_layout_metrics",
            "search_personnel",
            "upsert_person",
            "delete_person",
            "set_default_author",
            "apply_signature_from_person",
            "import_person_from_cac",
            "list_templates",
            "save_custom_template",
            "export_document",
            "list_cac_certificates",
            "prepare_cac_sign_pdf",
        ];
        let tools = registry();
        let names: HashSet<&str> = tools.iter().map(|t| t.name).collect();
        assert_eq!(names.len(), tools.len(), "duplicate tool names");
        for name in required {
            assert!(names.contains(name), "missing tool {name}");
        }
        for t in &tools {
            assert_eq!(t.input_schema["type"], "object", "{}", t.name);
            assert_eq!(t.input_schema["additionalProperties"], false, "{}", t.name);
            assert!(!t.description.is_empty());
            // No schema may ever offer a PIN-like field.
            assert!(find_secret_key(&t.input_schema["properties"]).is_none(), "{}", t.name);
            // Every required key must be declared.
            for r in t.input_schema["required"].as_array().unwrap() {
                assert!(t.input_schema["properties"].get(r.as_str().unwrap()).is_some());
            }
        }
    }

    #[test]
    fn normalize_depths_enforces_outline_invariants() {
        let mut ps = vec![
            Paragraph::new(2, "a"),
            Paragraph::new(3, "b"),
            Paragraph::new(1, "c"),
            Paragraph::new(6, "d"),
        ];
        normalize_depths(&mut ps);
        let depths: Vec<u8> = ps.iter().map(|p| p.depth).collect();
        assert_eq!(depths, vec![0, 1, 1, 2]);
    }
}
