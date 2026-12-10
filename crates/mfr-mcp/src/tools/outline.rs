//! Paragraph outline authoring tools (AFH 33-337 p. 180 seven-level hierarchy).

use mfr_core::{MAX_PARAGRAPH_DEPTH, Paragraph};
use serde_json::{Value, json};

use super::documents::{paragraphs_schema, parse_paragraphs};
use super::{
    ToolDef, document_id_prop, document_state, load_document, normalize_depths, object_schema,
    paragraph_ref_props, props, resolve_paragraph, save_document,
};
use crate::McpServer;
use crate::args::{Args, ToolError, ToolResult};

fn ref_schema(extra: Vec<(&'static str, Value)>) -> Value {
    let mut pairs = vec![document_id_prop()];
    pairs.extend(paragraph_ref_props());
    pairs.extend(extra);
    object_schema(props(pairs), &["document_id"])
}

fn depth_prop(desc: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": desc })
}

pub(super) fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "set_paragraphs",
            title: "Set paragraphs",
            description: "Replace the entire body outline. Depths are normalized (first paragraph depth 0, each paragraph at most one level deeper than the previous, max depth 6). Never include '1.', 'a.', '(1)' labels in the text — numbering is automatic.",
            input_schema: object_schema(
                props(vec![document_id_prop(), ("paragraphs", paragraphs_schema())]),
                &["document_id", "paragraphs"],
            ),
            read_only: false,
            destructive: false,
            handler: set_paragraphs,
        },
        ToolDef {
            name: "insert_paragraph",
            title: "Insert paragraph",
            description: "Insert a paragraph. Position: `after_paragraph_id`, or `position` (0-based index the new paragraph will occupy); default appends at the end. Depth defaults to the preceding paragraph's depth and is clamped to at most one level deeper. Inserting into a new document's single empty paragraph replaces it.",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("text", json!({ "type": "string", "description": "Paragraph text (no manual numbering)." })),
                    ("depth", depth_prop("0 = '1.', 1 = 'a.', 2 = '(1)', 3 = '(a)', 4 = '1', 5 = 'a', 6 = '[1]'.")),
                    ("position", json!({ "type": "integer", "minimum": 0, "description": "Index for the new paragraph (0 = first)." })),
                    ("after_paragraph_id", json!({ "type": "string", "description": "Insert directly after this paragraph UUID." })),
                ]),
                &["document_id", "text"],
            ),
            read_only: false,
            destructive: false,
            handler: insert_paragraph,
        },
        ToolDef {
            name: "update_paragraph",
            title: "Update paragraph",
            description: "Change a paragraph's text and/or depth (identify it by `paragraph_id` or `index`). Depth changes are normalized to keep a valid outline.",
            input_schema: ref_schema(vec![
                ("text", json!({ "type": "string", "description": "New paragraph text." })),
                ("depth", depth_prop("New depth (0..6).")),
            ]),
            read_only: false,
            destructive: false,
            handler: update_paragraph,
        },
        ToolDef {
            name: "delete_paragraph",
            title: "Delete paragraph",
            description: "Delete a paragraph (by `paragraph_id` or `index`). The last remaining paragraph cannot be deleted; use update_paragraph to clear it.",
            input_schema: ref_schema(Vec::new()),
            read_only: false,
            destructive: true,
            handler: delete_paragraph,
        },
        ToolDef {
            name: "indent_paragraph",
            title: "Indent paragraph",
            description: "Demote a paragraph one level (like Tab): e.g. '2.' becomes 'a.'. The first paragraph and paragraphs already one level below their predecessor cannot be indented further.",
            input_schema: ref_schema(Vec::new()),
            read_only: false,
            destructive: false,
            handler: indent_paragraph,
        },
        ToolDef {
            name: "outdent_paragraph",
            title: "Outdent paragraph",
            description: "Promote a paragraph one level (like Shift+Tab): e.g. 'b.' becomes '2.'. Following subparagraphs are re-normalized.",
            input_schema: ref_schema(Vec::new()),
            read_only: false,
            destructive: false,
            handler: outdent_paragraph,
        },
        ToolDef {
            name: "move_paragraph",
            title: "Move paragraph",
            description: "Move a paragraph `up`/`down` one slot (`direction`) or to a 0-based `to_index`. Depths are re-normalized afterwards.",
            input_schema: ref_schema(vec![
                ("direction", json!({ "type": "string", "enum": ["up", "down"] })),
                ("to_index", json!({ "type": "integer", "minimum": 0, "description": "Destination index." })),
            ]),
            read_only: false,
            destructive: false,
            handler: move_paragraph,
        },
    ]
}

fn set_paragraphs(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let items = args
        .array("paragraphs")?
        .ok_or_else(|| ToolError::new("missing required argument `paragraphs`"))?;
    doc.paragraphs = parse_paragraphs(items)?;
    save_document(server, &mut doc)?;
    Ok(document_state(&doc))
}

fn clamp_depth(d: usize) -> u8 {
    d.min(usize::from(MAX_PARAGRAPH_DEPTH)) as u8
}

fn insert_paragraph(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let text = args.req_str("text")?.trim().to_string();
    let depth = args.usize("depth")?.map(clamp_depth);
    let len = doc.paragraphs.len();

    let position = if let Some(after) = args.uuid("after_paragraph_id")? {
        if args.has("position") {
            return Err(ToolError::new("pass either `position` or `after_paragraph_id`, not both"));
        }
        doc.paragraphs
            .iter()
            .position(|p| p.id == after)
            .ok_or_else(|| ToolError::new(format!("paragraph {after} not found in document")))?
            + 1
    } else {
        args.usize("position")?.unwrap_or(len).min(len)
    };

    let placeholder = len == 1 && doc.paragraphs[0].text.trim().is_empty();
    let new_index = if placeholder {
        doc.paragraphs[0] = Paragraph::new(0, text);
        0
    } else if position == 0 {
        doc.paragraphs.insert(0, Paragraph::new(0, text));
        normalize_depths(&mut doc.paragraphs);
        0
    } else {
        let prev_depth = doc.paragraphs[position - 1].depth;
        doc.insert_paragraph_after(position - 1, depth.unwrap_or(prev_depth), text)
    };
    let new_id = doc.paragraphs[new_index].id;
    save_document(server, &mut doc)?;
    let mut state = document_state(&doc);
    state["inserted_index"] = json!(new_index);
    state["inserted_paragraph_id"] = json!(new_id);
    Ok(state)
}

fn update_paragraph(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let idx = resolve_paragraph(&doc, args)?;
    let text = args.str("text")?;
    let depth = args.usize("depth")?;
    if text.is_none() && depth.is_none() {
        return Err(ToolError::new("pass `text` and/or `depth` to update"));
    }
    if let Some(t) = text {
        doc.paragraphs[idx].text = t.trim().to_string();
    }
    if let Some(d) = depth {
        doc.paragraphs[idx].depth = clamp_depth(d);
        normalize_depths(&mut doc.paragraphs);
    }
    save_document(server, &mut doc)?;
    let mut state = document_state(&doc);
    state["paragraph_index"] = json!(idx);
    state["depth"] = json!(doc.paragraphs[idx].depth);
    Ok(state)
}

fn delete_paragraph(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let idx = resolve_paragraph(&doc, args)?;
    if doc.paragraphs.len() <= 1 {
        return Err(ToolError::new(
            "cannot delete the only paragraph; use update_paragraph to change its text",
        ));
    }
    let removed = doc.paragraphs[idx].clone();
    doc.delete_paragraph(idx);
    save_document(server, &mut doc)?;
    let mut state = document_state(&doc);
    state["deleted_paragraph_id"] = json!(removed.id);
    state["deleted_text"] = json!(removed.text);
    Ok(state)
}

fn depth_change(
    server: &mut McpServer,
    args: Args<'_>,
    op: fn(&mut mfr_core::MfrDocument, usize) -> bool,
    refusal: &str,
) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let idx = resolve_paragraph(&doc, args)?;
    let changed = op(&mut doc, idx);
    if changed {
        save_document(server, &mut doc)?;
    }
    let mut state = document_state(&doc);
    state["changed"] = json!(changed);
    state["paragraph_index"] = json!(idx);
    state["depth"] = json!(doc.paragraphs[idx].depth);
    if !changed {
        state["note"] = json!(refusal);
    }
    Ok(state)
}

fn indent_paragraph(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    depth_change(
        server,
        args,
        mfr_core::MfrDocument::indent_paragraph,
        "not indented: the first paragraph stays at depth 0 and a paragraph can be at most one level deeper than the previous one (max depth 6)",
    )
}

fn outdent_paragraph(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    depth_change(
        server,
        args,
        mfr_core::MfrDocument::outdent_paragraph,
        "not outdented: paragraph is already at depth 0",
    )
}

fn move_paragraph(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let idx = resolve_paragraph(&doc, args)?;
    let id = doc.paragraphs[idx].id;
    let target = match (args.str("direction")?, args.usize("to_index")?) {
        (Some(_), Some(_)) | (None, None) => {
            return Err(ToolError::new("pass exactly one of `direction` or `to_index`"));
        }
        (Some("up"), None) => idx.saturating_sub(1),
        (Some(_), None) => (idx + 1).min(doc.paragraphs.len() - 1),
        (None, Some(to)) => to.min(doc.paragraphs.len() - 1),
    };
    let mut cur = idx;
    while cur > target {
        doc.move_paragraph_up(cur);
        cur -= 1;
    }
    while cur < target {
        doc.move_paragraph_down(cur);
        cur += 1;
    }
    let changed = idx != target;
    if changed {
        save_document(server, &mut doc)?;
    }
    let mut state = document_state(&doc);
    state["changed"] = json!(changed);
    state["paragraph_id"] = json!(id);
    state["from_index"] = json!(idx);
    state["to_index"] = json!(target);
    Ok(state)
}
