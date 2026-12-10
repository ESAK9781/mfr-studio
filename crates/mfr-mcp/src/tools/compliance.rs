//! Tongue & Quill linting, auto-fixes, and layout metrics.

use mfr_lint::{FixAction, Severity, apply_all_safe_fixes, apply_fix};
use serde_json::{Value, json};

use super::{
    ToolDef, analyze, diagnostics_json, document_id_prop, document_state, layout_json,
    load_document, object_schema, props, save_document, summary_json,
};
use crate::McpServer;
use crate::args::{Args, ToolError, ToolResult};

/// Every [`FixAction`] variant name, as accepted by `apply_fixes`.
pub const FIX_ACTION_NAMES: [&str; 12] = [
    "RemoveFromField",
    "TitleCaseSubject",
    "NormalizeDates",
    "FixCityStateZip",
    "StripHq",
    "UnnumberSingleParagraph",
    "OutdentOverDepth",
    "InsertContactTemplate",
    "SpellOutSignatureRank",
    "EnableAutoFitFont",
    "StripSignatureDegrees",
    "RemoveAuthorityLine",
];

fn parse_fix(name: &str) -> ToolResult<FixAction> {
    serde_json::from_value(Value::String(name.to_string()))
        .map_err(|_| ToolError::new(format!("unknown fix {name:?}")))
}

pub(super) fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "lint_document",
            title: "Lint document",
            description: "Run the AFH 33-337 Tongue & Quill linter. Returns diagnostics (rule_id, severity, message, AFH page reference, target, paragraph_index, and the one-click `fix` name if any) plus error/warning/info counts. Fix every error before exporting.",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("min_severity", json!({ "type": "string", "enum": ["error", "warning", "info"], "description": "Lowest severity to include (default info = everything)." })),
                ]),
                &["document_id"],
            ),
            read_only: true,
            destructive: false,
            handler: lint_document,
        },
        ToolDef {
            name: "apply_fixes",
            title: "Apply auto-fixes",
            description: "Apply Tongue & Quill auto-fixes. With no `fixes`/`rule_ids`, applies every SAFE fix suggested by the current diagnostics (never inserts placeholder text or removes author content). Pass `fixes` (fix names) or `rule_ids` (e.g. \"TNQ-HDR-002\") to apply specific fixes, including unsafe ones like InsertContactTemplate. Returns what was applied and the remaining diagnostics.",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("fixes", json!({ "type": "array", "items": { "type": "string", "enum": FIX_ACTION_NAMES }, "description": "Specific fix actions to apply." })),
                    ("rule_ids", json!({ "type": "array", "items": { "type": "string" }, "description": "Apply the fixes suggested by diagnostics with these rule ids." })),
                ]),
                &["document_id"],
            ),
            read_only: false,
            destructive: false,
            handler: apply_fixes,
        },
        ToolDef {
            name: "get_layout_metrics",
            title: "Get layout metrics",
            description: "Deterministic US Letter layout: page count, dynamic AFH 33-337 margins (inches), auto-fit font size (12/11/10 pt), orphaned-signature status, attachments-on-separate-page flag, and each SignatureRect (top-left points and PDF [llx, lly, urx, ury]).",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("include_pages", json!({ "type": "boolean", "description": "Also return every rendered text element per page (verbose; default false)." })),
                ]),
                &["document_id"],
            ),
            read_only: true,
            destructive: false,
            handler: get_layout_metrics,
        },
    ]
}

fn severity_rank(s: Severity) -> u8 {
    match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
    }
}

fn lint_document(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let doc = load_document(server, args)?;
    let max_rank = match args.str("min_severity")? {
        Some("error") => 0,
        Some("warning") => 1,
        _ => 2,
    };
    let (_, diags) = analyze(&doc);
    let shown: Vec<_> = diags
        .iter()
        .filter(|d| severity_rank(d.severity) <= max_rank)
        .cloned()
        .collect();
    Ok(json!({
        "document_id": doc.id,
        "lint_summary": summary_json(&diags),
        "diagnostics": diagnostics_json(&doc, &shown),
    }))
}

fn apply_fixes(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let mut doc = load_document(server, args)?;
    let explicit = args.string_list("fixes")?.unwrap_or_default();
    let rule_ids = args.string_list("rule_ids")?.unwrap_or_default();

    let mut applied: Vec<Value> = Vec::new();
    if explicit.is_empty() && rule_ids.is_empty() {
        let (rendered, _) = analyze(&doc);
        let before = doc.clone();
        let count = apply_all_safe_fixes(&mut doc, &rendered.metrics);
        applied.push(json!({ "mode": "all_safe", "count": count }));
        if doc == before {
            applied.clear();
        }
    } else {
        let mut actions: Vec<FixAction> = Vec::new();
        for name in &explicit {
            let fix = parse_fix(name)?;
            if !actions.contains(&fix) {
                actions.push(fix);
            }
        }
        if !rule_ids.is_empty() {
            let (_, diags) = analyze(&doc);
            for d in diags {
                if rule_ids.iter().any(|r| r.eq_ignore_ascii_case(d.rule_id))
                    && let Some(fix) = d.fix
                    && !actions.contains(&fix)
                {
                    actions.push(fix);
                }
            }
        }
        for fix in actions {
            let before = doc.clone();
            apply_fix(&mut doc, &fix);
            applied.push(json!({ "fix": fix, "changed": doc != before }));
        }
    }

    let any_change = applied
        .iter()
        .any(|a| a["changed"] == json!(true) || a["mode"] == json!("all_safe"));
    if any_change {
        save_document(server, &mut doc)?;
    }
    let (_, diags) = analyze(&doc);
    let mut state = document_state(&doc);
    state["applied"] = Value::Array(applied);
    state["remaining_diagnostics"] = diagnostics_json(&doc, &diags);
    Ok(state)
}

fn get_layout_metrics(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let doc = load_document(server, args)?;
    let (rendered, _) = analyze(&doc);
    let mut out = layout_json(&rendered);
    out["document_id"] = json!(doc.id);
    if args.bool_or("include_pages", false)? {
        out["pages"] = serde_json::to_value(&rendered.pages)?;
    }
    Ok(out)
}
