//! Document library, document field editing, and template tools.

use mfr_core::{
    AttachmentItem, CourtesyCopyItem, MfrDocument, OriginAddress, Paragraph, PersonRecord,
    ReferenceItem, SignatureBlock, builtin_templates, expand_template_variables, fill_unresolved_author_placeholders,
    instantiate_template,
};
use serde_json::{Map, Value, json};

use super::{
    ToolDef, analyze, diagnostics_json, document_id_prop, document_summary, layout_json,
    load_document, new_id, normalize_depths, object_schema, outline_json, props, save_document,
    summary_json,
};
use crate::McpServer;
use crate::args::{
    Args, DATE_FORMAT_NAMES, DOCUMENT_KIND_NAMES, LETTERHEAD_MODE_NAMES, ToolError, ToolResult,
    parse_date, parse_date_format, parse_document_kind, parse_letterhead_mode, parse_uuid,
};

pub(super) fn tools() -> Vec<ToolDef> {
    let mut create_props = document_field_props();
    create_props.insert(
        "template_id".into(),
        json!({
            "type": "string",
            "description": "Built-in template id (see list_templates, e.g. \"mfr-blank\", \"mfr-meeting\", \"official-memo\") or a custom template UUID/name. Default: \"mfr-blank\".",
        }),
    );
    create_props.insert(
        "apply_default_author".into(),
        json!({
            "type": "boolean",
            "description": "Fill the signature block and {{AUTHOR_*}} placeholders from the default author profile. Default: true.",
        }),
    );

    let mut update_props = document_field_props();
    let (k, v) = document_id_prop();
    update_props.insert(k.into(), v);

    vec![
        ToolDef {
            name: "list_documents",
            title: "List documents",
            description: "List saved MFRs/memorandums, most recently updated first. Optional filters by document kind and tag.",
            input_schema: object_schema(
                props(vec![
                    ("kind", json!({ "type": "string", "enum": DOCUMENT_KIND_NAMES, "description": "Only documents of this kind." })),
                    ("tag", json!({ "type": "string", "description": "Only documents carrying this tag (case-insensitive)." })),
                    ("limit", json!({ "type": "integer", "minimum": 1, "description": "Maximum results (default 50)." })),
                    ("offset", json!({ "type": "integer", "minimum": 0, "description": "Results to skip (pagination)." })),
                ]),
                &[],
            ),
            read_only: true,
            destructive: false,
            handler: list_documents,
        },
        ToolDef {
            name: "search_documents",
            title: "Search documents",
            description: "Full-text (SQLite FTS5) search over subject, body, MEMORANDUM FOR recipients, and tags. Every word is a prefix match and all words must match; results ranked by relevance (subject weighted highest).",
            input_schema: object_schema(
                props(vec![
                    ("query", json!({ "type": "string", "description": "Search words, e.g. \"fuel pol\"." })),
                    ("limit", json!({ "type": "integer", "minimum": 1, "description": "Maximum results (default 20)." })),
                ]),
                &["query"],
            ),
            read_only: true,
            destructive: false,
            handler: search_documents,
        },
        ToolDef {
            name: "get_document",
            title: "Get document",
            description: "Return a full document: all fields, the numbered paragraph outline (with auto-computed AFH 33-337 labels), layout metrics (pages, margins, font auto-fit, signature rects), and Tongue & Quill lint diagnostics.",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("include_plaintext", json!({ "type": "boolean", "description": "Also return the formatted plain-text rendering (default false)." })),
                ]),
                &["document_id"],
            ),
            read_only: true,
            destructive: false,
            handler: get_document,
        },
        ToolDef {
            name: "create_document",
            title: "Create document",
            description: "Create a new document from a built-in or custom template, auto-filling the default author's signature block and expanding {{TODAY}}, {{AUTHOR_NAME}}, {{AUTHOR_ORG}}, {{AUTHOR_DSN}}, {{AUTHOR_EMAIL}}. Any document field accepted by update_document may also be set at creation. Do NOT type paragraph numbers ('1.', 'a.'); set depth instead.",
            input_schema: object_schema(create_props, &[]),
            read_only: false,
            destructive: false,
            handler: create_document,
        },
        ToolDef {
            name: "update_document",
            title: "Update document",
            description: "Update heading, closing, and layout fields of a document. Only provided fields change; pass null to clear an optional field. Changing `kind` restructures FROM:/MEMORANDUM FOR/signature per AFH 33-337. Use the outline tools (set_paragraphs, insert_paragraph, ...) for body edits, or pass `paragraphs` to replace the whole body.",
            input_schema: object_schema(update_props, &["document_id"]),
            read_only: false,
            destructive: false,
            handler: update_document,
        },
        ToolDef {
            name: "delete_document",
            title: "Delete document",
            description: "Permanently delete a document, its search index entry, and any autosave snapshot.",
            input_schema: object_schema(props(vec![document_id_prop()]), &["document_id"]),
            read_only: false,
            destructive: true,
            handler: delete_document,
        },
        ToolDef {
            name: "list_templates",
            title: "List templates",
            description: "List built-in AFH 33-337 templates and user custom templates (id, name, description, document kind, source).",
            input_schema: object_schema(Map::new(), &[]),
            read_only: true,
            destructive: false,
            handler: list_templates,
        },
        ToolDef {
            name: "save_custom_template",
            title: "Save custom template",
            description: "Save an existing document as a reusable custom template. A template with the same name (case-insensitive) is replaced. Use {{TODAY}}, {{AUTHOR_NAME}}, {{AUTHOR_ORG}}, {{AUTHOR_DSN}}, {{AUTHOR_EMAIL}} placeholders in the document text for expansion at creation time.",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("name", json!({ "type": "string", "description": "Template display name." })),
                    ("description", json!({ "type": "string", "description": "Short description (default empty)." })),
                ]),
                &["document_id", "name"],
            ),
            read_only: false,
            destructive: false,
            handler: save_custom_template,
        },
    ]
}

/// Properties shared by `create_document` and `update_document`.
fn document_field_props() -> Map<String, Value> {
    let nullable_str = |desc: &str| json!({ "type": ["string", "null"], "description": desc });
    let signature = |desc: &str| {
        json!({
            "type": ["object", "null"],
            "description": desc,
            "properties": {
                "name_line": { "type": "string", "description": "MFR: 'FIRST M. LAST'. Official memo: 'FIRST M. LAST, Rank, USAF' (Colonel and above spelled out)." },
                "title_or_office_line": { "type": "string", "description": "MFR: ORG/SYMBOL. Official memo: duty title." },
                "organization_line": { "type": ["string", "null"], "description": "Optional 3rd line (organization), official memos only." },
                "electronic_signed_stamp": { "type": "boolean", "description": "Show //SIGNED// stamp." },
            },
            "required": ["name_line", "title_or_office_line"],
            "additionalProperties": false,
        })
    };
    props(vec![
        ("kind", json!({ "type": "string", "enum": DOCUMENT_KIND_NAMES, "description": "Document type. MfrSeparatePage (default) omits FROM:." })),
        ("subject", json!({ "type": "string", "description": "SUBJECT: line (Title Case; the linter flags violations)." })),
        ("date", json!({ "type": "string", "description": "Document date as YYYY-MM-DD or \"today\"." })),
        ("date_format", json!({ "type": "string", "enum": DATE_FORMAT_NAMES, "description": "MilitaryLong '15 October 2026' (default), MilitaryShort '15 Oct 26', Civilian 'October 15, 2026'." })),
        ("memorandum_for", json!({ "type": "array", "items": { "type": "string" }, "description": "MEMORANDUM FOR recipients (uppercase office symbols). MFRs use [\"RECORD\"]." })),
        ("attention", nullable_str("Optional ATTENTION: line (e.g. 'Maj Jones').")),
        ("from", json!({
            "type": ["object", "null"],
            "description": "FROM: element (official memos only). Single-line same-installation or 3-line off-installation.",
            "properties": {
                "org_symbol": { "type": "string" },
                "street_address": { "type": ["string", "null"] },
                "city_state_zip": { "type": ["string", "null"], "description": "'City ST  ZIP+4' (no comma, two spaces before ZIP)." },
            },
            "required": ["org_symbol"],
            "additionalProperties": false,
        })),
        ("suspense_date", nullable_str("Optional suspense date YYYY-MM-DD appended to SUBJECT:.")),
        ("references", json!({
            "type": "array",
            "description": "References, lettered (a), (b), ... automatically.",
            "items": { "anyOf": [
                { "type": "string" },
                { "type": "object", "properties": { "citation": { "type": "string" }, "notal": { "type": "boolean" } }, "required": ["citation"], "additionalProperties": false },
            ] },
        })),
        ("paragraphs", paragraphs_schema()),
        ("authority_line", nullable_str("Optional authority line, e.g. 'FOR THE COMMANDER' (official memos only).")),
        ("signature", signature("Primary (senior) signature block at 4.5\". Prefer apply_signature_from_person.")),
        ("dual_signature_left", signature("Junior dual-signature block at the left margin.")),
        ("attachments", json!({
            "type": "array",
            "description": "Attachments in order of mention in the body. Never use 'as stated'.",
            "items": { "anyOf": [
                { "type": "string" },
                { "type": "object", "properties": {
                    "description": { "type": "string" },
                    "classification": { "type": ["string", "null"], "description": "e.g. (U), (CUI)." },
                    "copies": { "type": ["integer", "null"], "minimum": 1 },
                    "separate_cover": { "type": "boolean" },
                    "notal": { "type": "boolean" },
                }, "required": ["description"], "additionalProperties": false },
            ] },
        })),
        ("courtesy_copies", json!({
            "type": "array",
            "description": "cc: recipients.",
            "items": { "anyOf": [
                { "type": "string" },
                { "type": "object", "properties": {
                    "recipient": { "type": "string" },
                    "note": { "type": ["string", "null"], "description": "e.g. 'wo/Atch'." },
                }, "required": ["recipient"], "additionalProperties": false },
            ] },
        })),
        ("distribution", json!({ "type": "array", "items": { "type": "string" }, "description": "DISTRIBUTION: list." })),
        ("automated_file_designator", nullable_str("Optional Automated File Designator (AFD).")),
        ("letterhead", json!({
            "type": "object",
            "description": "Letterhead settings (partial update).",
            "properties": {
                "mode": { "type": "string", "enum": LETTERHEAD_MODE_NAMES },
                "department_line": { "type": "string" },
                "organization_line": { "type": "string", "description": "e.g. '79TH FIGHTER SQUADRON (ACC)'." },
                "show_seal": { "type": "boolean" },
            },
            "additionalProperties": false,
        })),
        ("auto_margins", json!({ "type": "boolean", "description": "Dynamic AFH 33-337 margins by line count (default true)." })),
        ("auto_fit_font", json!({ "type": "boolean", "description": "Allow 12->11->10 pt scaling to avoid an orphaned signature (default true)." })),
        ("show_page_numbers_on_two_page", json!({ "type": "boolean" })),
        ("tags", json!({ "type": "array", "items": { "type": "string" }, "description": "Library tags." })),
    ])
}

/// Schema for a body paragraph list (`set_paragraphs`, `create_document`, `update_document`).
pub(super) fn paragraphs_schema() -> Value {
    json!({
        "type": "array",
        "description": "Body paragraphs in order. Each item is a string (depth 0) or {text, depth}. Depth 0 = '1.', 1 = 'a.', 2 = '(1)', 3 = '(a)', 4 = '1' underlined, 5 = 'a' underlined, 6 = '[1]'. Labels are automatic; a single paragraph is unnumbered.",
        "items": { "anyOf": [
            { "type": "string" },
            { "type": "object", "properties": {
                "text": { "type": "string" },
                "depth": { "type": "integer", "minimum": 0 },
            }, "required": ["text"], "additionalProperties": false },
        ] },
    })
}

/// Parses a paragraph list into normalized [`Paragraph`]s (at least one).
pub(super) fn parse_paragraphs(items: &[Value]) -> ToolResult<Vec<Paragraph>> {
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let (text, depth) = match item {
            Value::String(s) => (s.as_str(), 0),
            Value::Object(o) => {
                let text = o
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ToolError::new(format!("paragraphs[{i}].text must be a string")))?;
                let depth = o.get("depth").and_then(Value::as_u64).unwrap_or(0);
                (text, depth.min(u64::from(mfr_core::MAX_PARAGRAPH_DEPTH)) as u8)
            }
            _ => return Err(ToolError::new(format!("paragraphs[{i}] must be a string or object"))),
        };
        out.push(Paragraph::new(depth, text.trim()));
    }
    if out.is_empty() {
        out.push(Paragraph::new(0, ""));
    }
    normalize_depths(&mut out);
    Ok(out)
}

fn parse_signature(v: &Value) -> ToolResult<Option<SignatureBlock>> {
    let Value::Object(o) = v else {
        return Ok(None);
    };
    let s = |k: &str| o.get(k).and_then(Value::as_str).map(|s| s.trim().to_string());
    Ok(Some(SignatureBlock {
        name_line: s("name_line").ok_or_else(|| ToolError::new("signature.name_line is required"))?,
        title_or_office_line: s("title_or_office_line")
            .ok_or_else(|| ToolError::new("signature.title_or_office_line is required"))?,
        organization_line: s("organization_line").filter(|s| !s.is_empty()),
        electronic_signed_stamp: o
            .get("electronic_signed_stamp")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        person_id: None,
    }))
}

/// Looks up the person whose signature currently heads the document, else the default author.
fn signer_or_default_author(server: &McpServer, doc: &MfrDocument) -> ToolResult<Option<PersonRecord>> {
    if let Some(pid) = doc.signature.as_ref().and_then(|s| s.person_id) {
        return Ok(server.store().get_person(pid)?);
    }
    if doc.signature.is_none() {
        return Ok(server.store().get_default_author()?);
    }
    Ok(None)
}

/// Applies every provided document field. Returns the names of fields that were set.
pub(super) fn apply_document_fields(
    server: &McpServer,
    doc: &mut MfrDocument,
    args: Args<'_>,
) -> ToolResult<Vec<&'static str>> {
    let mut changed = Vec::new();

    if let Some(kind) = args.str("kind")? {
        let kind = parse_document_kind(kind)?;
        if kind != doc.kind {
            let author = signer_or_default_author(server, doc)?;
            // Every signer (primary, junior, indorsements) is rebuilt from their own record.
            let mut roster = Vec::new();
            for pid in doc
                .signature
                .iter()
                .chain(doc.dual_signature_left.iter())
                .chain(doc.indorsements.iter().filter_map(|i| i.signature.as_ref()))
                .filter_map(|s| s.person_id)
            {
                if let Some(p) = server.store().get_person(pid)? {
                    roster.push(p);
                }
            }
            doc.set_document_kind_with_roster(kind, author.as_ref(), &roster);
        }
        changed.push("kind");
    }
    if let Some(subject) = args.str("subject")? {
        doc.subject = subject.trim().to_string();
        changed.push("subject");
    }
    if let Some(date) = args.str("date")? {
        doc.date = parse_date(date)?;
        changed.push("date");
    }
    if let Some(fmt) = args.str("date_format")? {
        doc.date_format = parse_date_format(fmt)?;
        changed.push("date_format");
    }
    if let Some(list) = args.string_list("memorandum_for")? {
        doc.memorandum_for = list.into_iter().map(|s| s.to_uppercase()).collect();
        changed.push("memorandum_for");
    }
    if let Some(v) = args.nullable_str("attention")? {
        doc.attention = v;
        changed.push("attention");
    }
    if let Some(v) = args.get("from") {
        doc.from = match v {
            Value::Object(o) => {
                let s = |k: &str| {
                    o.get(k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                };
                Some(OriginAddress {
                    org_symbol: s("org_symbol")
                        .ok_or_else(|| ToolError::new("from.org_symbol is required"))?
                        .to_uppercase(),
                    street_address: s("street_address"),
                    city_state_zip: s("city_state_zip"),
                })
            }
            _ => None,
        };
        changed.push("from");
    }
    if let Some(v) = args.nullable_str("suspense_date")? {
        doc.suspense_date = v.as_deref().map(parse_date).transpose()?;
        changed.push("suspense_date");
    }
    if let Some(items) = args.array("references")? {
        doc.references = items
            .iter()
            .filter_map(|item| match item {
                Value::String(s) => Some((s.trim().to_string(), false)),
                Value::Object(o) => Some((
                    o.get("citation")?.as_str()?.trim().to_string(),
                    o.get("notal").and_then(Value::as_bool).unwrap_or(false),
                )),
                _ => None,
            })
            .filter(|(c, _)| !c.is_empty())
            .map(|(citation, notal)| ReferenceItem {
                id: new_id(),
                citation,
                notal,
            })
            .collect();
        changed.push("references");
    }
    if let Some(items) = args.array("paragraphs")? {
        doc.paragraphs = parse_paragraphs(items)?;
        changed.push("paragraphs");
    }
    if let Some(v) = args.nullable_str("authority_line")? {
        doc.authority_line = v.map(|s| s.to_uppercase());
        changed.push("authority_line");
    }
    if let Some(v) = args.get("signature") {
        doc.signature = parse_signature(v)?;
        changed.push("signature");
    }
    if let Some(v) = args.get("dual_signature_left") {
        doc.dual_signature_left = parse_signature(v)?;
        changed.push("dual_signature_left");
    }
    if let Some(items) = args.array("attachments")? {
        let mut out = Vec::new();
        for item in items {
            let atch = match item {
                Value::String(s) => AttachmentItem {
                    id: new_id(),
                    description: s.trim().to_string(),
                    classification: None,
                    copies: None,
                    separate_cover: false,
                    notal: false,
                },
                Value::Object(o) => AttachmentItem {
                    id: new_id(),
                    description: o
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    classification: o
                        .get("classification")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    copies: o
                        .get("copies")
                        .and_then(Value::as_u64)
                        .map(|n| n.min(u64::from(u8::MAX)) as u8),
                    separate_cover: o.get("separate_cover").and_then(Value::as_bool).unwrap_or(false),
                    notal: o.get("notal").and_then(Value::as_bool).unwrap_or(false),
                },
                _ => continue,
            };
            if !atch.description.is_empty() {
                out.push(atch);
            }
        }
        doc.attachments = out;
        changed.push("attachments");
    }
    if let Some(items) = args.array("courtesy_copies")? {
        doc.courtesy_copies = items
            .iter()
            .filter_map(|item| match item {
                Value::String(s) => Some((s.trim().to_string(), None)),
                Value::Object(o) => Some((
                    o.get("recipient")?.as_str()?.trim().to_string(),
                    o.get("note")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                )),
                _ => None,
            })
            .filter(|(r, _)| !r.is_empty())
            .map(|(recipient, note)| CourtesyCopyItem {
                id: new_id(),
                recipient,
                note,
            })
            .collect();
        changed.push("courtesy_copies");
    }
    if let Some(list) = args.string_list("distribution")? {
        doc.distribution = list;
        changed.push("distribution");
    }
    if let Some(v) = args.nullable_str("automated_file_designator")? {
        doc.automated_file_designator = v;
        changed.push("automated_file_designator");
    }
    if let Some(Value::Object(lh)) = args.get("letterhead") {
        if let Some(mode) = lh.get("mode").and_then(Value::as_str) {
            doc.letterhead.mode = parse_letterhead_mode(mode)?;
        }
        if let Some(s) = lh.get("department_line").and_then(Value::as_str) {
            doc.letterhead.department_line = s.trim().to_uppercase();
        }
        if let Some(s) = lh.get("organization_line").and_then(Value::as_str) {
            doc.letterhead.organization_line = s.trim().to_uppercase();
        }
        if let Some(b) = lh.get("show_seal").and_then(Value::as_bool) {
            doc.letterhead.show_seal = b;
        }
        changed.push("letterhead");
    }
    if let Some(b) = args.opt_bool("auto_margins")? {
        doc.auto_margins = b;
        changed.push("auto_margins");
    }
    if let Some(b) = args.opt_bool("auto_fit_font")? {
        doc.auto_fit_font = b;
        changed.push("auto_fit_font");
    }
    if let Some(b) = args.opt_bool("show_page_numbers_on_two_page")? {
        doc.show_page_numbers_on_two_page = b;
        changed.push("show_page_numbers_on_two_page");
    }
    if let Some(list) = args.string_list("tags")? {
        doc.tags = list;
        changed.push("tags");
    }
    Ok(changed)
}

/// Full document view: fields, outline, layout, diagnostics.
pub(crate) fn full_document_view(doc: &MfrDocument) -> Value {
    let (rendered, diags) = analyze(doc);
    json!({
        "document": doc,
        "formatted_date": doc.formatted_date(),
        "outline": outline_json(doc),
        "layout": layout_json(&rendered),
        "lint_summary": summary_json(&diags),
        "diagnostics": diagnostics_json(doc, &diags),
    })
}

fn paginate(docs: Vec<MfrDocument>, offset: usize, limit: usize) -> (usize, Vec<Value>) {
    let total = docs.len();
    let items = docs
        .iter()
        .skip(offset)
        .take(limit)
        .map(document_summary)
        .collect();
    (total, items)
}

fn list_documents(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let kind = args.str("kind")?.map(parse_document_kind).transpose()?;
    let tag = args.str("tag")?.map(|t| t.trim().to_lowercase());
    let limit = args.usize("limit")?.unwrap_or(50);
    let offset = args.usize("offset")?.unwrap_or(0);
    let docs: Vec<MfrDocument> = server
        .store()
        .list_documents()?
        .into_iter()
        .filter(|d| kind.is_none_or(|k| d.kind == k))
        .filter(|d| {
            tag.as_ref()
                .is_none_or(|t| d.tags.iter().any(|x| x.to_lowercase() == *t))
        })
        .collect();
    let (total, items) = paginate(docs, offset, limit);
    Ok(json!({ "total": total, "offset": offset, "documents": items }))
}

fn search_documents(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let query = args.req_str("query")?;
    let limit = args.usize("limit")?.unwrap_or(20);
    let docs = server.store().search_documents(query)?;
    let (total, items) = paginate(docs, 0, limit);
    Ok(json!({ "query": query, "total": total, "documents": items }))
}

fn get_document(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let doc = load_document(server, args)?;
    let mut view = full_document_view(&doc);
    if args.bool_or("include_plaintext", false)? {
        let bytes = mfr_export::export_document(&doc, mfr_export::ExportFormat::PlainText)?;
        view["plaintext"] = json!(String::from_utf8_lossy(&bytes));
    }
    Ok(view)
}

/// Instantiates `template_id` (built-in id, custom UUID, or custom name).
fn instantiate(
    server: &McpServer,
    template_id: &str,
    author: Option<&PersonRecord>,
) -> ToolResult<MfrDocument> {
    if builtin_templates().iter().any(|t| t.id == template_id) {
        let mut doc = instantiate_template(template_id);
        if let Some(author) = author {
            doc.signature = Some(author.to_signature_block(doc.kind));
            if let Some(from) = &doc.from
                && from.org_symbol.trim().eq_ignore_ascii_case("ORG/SYMBOL")
            {
                doc.from = Some(author.to_origin_address());
            }
        }
        expand_template_variables(&mut doc, author);
        fill_unresolved_author_placeholders(&mut doc);
        return Ok(doc);
    }
    let customs = server.store().list_custom_templates()?;
    let by_id = parse_uuid("template_id", template_id).ok();
    let custom = customs
        .iter()
        .find(|t| Some(t.id) == by_id || t.name.eq_ignore_ascii_case(template_id.trim()))
        .ok_or_else(|| {
            ToolError::new(format!(
                "unknown template {template_id:?}; call list_templates for valid ids"
            ))
        })?;
    let mut doc = custom.instantiate();
    if doc.signature.is_none()
        && let Some(author) = author
    {
        doc.signature = Some(author.to_signature_block(doc.kind));
    }
    expand_template_variables(&mut doc, author);
    fill_unresolved_author_placeholders(&mut doc);
    Ok(doc)
}

fn create_document(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let template_id = args.str("template_id")?.unwrap_or("mfr-blank");
    let author = if args.bool_or("apply_default_author", true)? {
        server.store().get_default_author()?
    } else {
        None
    };
    let mut doc = instantiate(server, template_id, author.as_ref())?;
    if let Some(a) = &author {
        server.store().record_person_use(a.id)?;
    }
    apply_document_fields(server, &mut doc, args)?;
    save_document(server, &mut doc)?;
    let mut view = full_document_view(&doc);
    view["template_id"] = json!(template_id);
    view["default_author_applied"] = json!(author.is_some());
    Ok(view)
}

fn update_document(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let changed = apply_document_fields(server, &mut doc, args)?;
    if changed.is_empty() {
        return Err(ToolError::new(
            "no fields to update; pass at least one document field (see the tool schema)",
        ));
    }
    save_document(server, &mut doc)?;
    let mut view = full_document_view(&doc);
    view["updated_fields"] = json!(changed);
    Ok(view)
}

fn delete_document(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let doc = load_document(server, args)?;
    server.store().delete_document(doc.id)?;
    Ok(json!({ "deleted": true, "document_id": doc.id, "subject": doc.subject }))
}

fn list_templates(server: &mut McpServer, _args: Args<'_>) -> ToolResult<Value> {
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
    items.extend(server.store().list_custom_templates()?.into_iter().map(|t| {
        json!({
            "id": t.id,
            "name": t.name,
            "description": t.description,
            "kind": t.document.kind,
            "source": "custom",
            "updated_at": t.updated_at,
        })
    }));
    Ok(json!({ "templates": items }))
}

fn save_custom_template(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let doc = load_document(server, args)?;
    let name = args.req_str("name")?.trim();
    if name.is_empty() {
        return Err(ToolError::new("template `name` must not be blank"));
    }
    let description = args.str("description")?.unwrap_or_default();
    let t = server
        .store()
        .save_custom_template(name, description.trim(), &doc)?;
    Ok(json!({
        "id": t.id,
        "name": t.name,
        "description": t.description,
        "kind": t.document.kind,
        "source": "custom",
    }))
}
