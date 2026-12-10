//! Export (PDF, DOCX, Markdown, plain text, `.mfr.json`) with the lint guardrail, and
//! CAC signing preparation. No tool here ever accepts a smart card PIN.

use std::path::PathBuf;

use mfr_core::{MfrDocument, MfrFileEnvelope};
use mfr_export::{ExportFormat, PdfExporter};
use mfr_lint::{Diagnostic, Severity};
use mfr_sign::SignError;
use serde_json::{Map, Value, json};

use super::personnel::certificates_json;
use super::{
    ToolDef, analyze, document_id_prop, layout_json, load_document, object_schema, props,
    summary_json,
};
use crate::McpServer;
use crate::args::{Args, ToolError, ToolResult};

const FORMAT_NAMES: [&str; 5] = ["pdf", "docx", "markdown", "plaintext", "mfr_json"];

pub(super) fn tools() -> Vec<ToolDef> {
    let output_path = (
        "output_path",
        json!({ "type": "string", "description": "Absolute file path to write (\"~/\" allowed). Omit to return the content inline (text, or base64 for pdf/docx)." }),
    );
    let guard = (
        "fail_on_lint_errors",
        json!({ "type": "boolean", "description": "Refuse to export while Tongue & Quill errors remain (default true). Run lint_document / apply_fixes first." }),
    );
    vec![
        ToolDef {
            name: "export_document",
            title: "Export document",
            description: "Export a document as pdf (print-ready, US Letter), docx (Word), markdown, plaintext, or mfr_json (native project file). By default refuses to export while lint errors remain (`fail_on_lint_errors: true`) so non-compliant memorandums are never shipped.",
            input_schema: object_schema(
                props(vec![
                    document_id_prop(),
                    ("format", json!({ "type": "string", "enum": FORMAT_NAMES })),
                    output_path.clone(),
                    guard.clone(),
                    ("reserve_signature_field", json!({ "type": "boolean", "description": "pdf only: add unsigned AcroForm /Sig fields at the signature blocks (default false)." })),
                ]),
                &["document_id", "format"],
            ),
            read_only: false,
            destructive: false,
            handler: export_document,
        },
        ToolDef {
            name: "list_cac_certificates",
            title: "List CAC certificates",
            description: "List valid Digital Signature certificates on connected CAC/PIV smart cards (Subject CN, issuer, email, validity, parsed DoD identity). Read-only; never prompts for or accepts a PIN.",
            input_schema: object_schema(Map::new(), &[]),
            read_only: true,
            destructive: false,
            handler: list_cac_certificates,
        },
        ToolDef {
            name: "prepare_cac_sign_pdf",
            title: "Prepare PDF for CAC signing",
            description: "Export a print-ready PDF with an unsigned AcroForm /Sig field reserved at each AFH 33-337 SignatureRect (primary at 4.5\", junior dual signer at the left margin) so a human can sign it with a CAC in MFR Studio or Adobe Acrobat. The PIN is entered only in that trusted local UI — it is NEVER accepted over MCP.",
            input_schema: object_schema(
                props(vec![document_id_prop(), output_path, guard]),
                &["document_id"],
            ),
            read_only: false,
            destructive: false,
            handler: prepare_cac_sign_pdf,
        },
    ]
}

/// Standard base64 (RFC 4648, with padding).
pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Resolves and validates an output path (absolute, or `~/`-relative; parent must exist).
fn resolve_output_path(raw: &str) -> ToolResult<PathBuf> {
    let raw = raw.trim();
    let path = match raw.strip_prefix("~/") {
        Some(rest) => {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .ok_or_else(|| ToolError::new("cannot expand `~`: no home directory"))?;
            PathBuf::from(home).join(rest)
        }
        None => PathBuf::from(raw),
    };
    if !path.is_absolute() {
        return Err(ToolError::new(format!(
            "output_path must be absolute (got {raw:?})"
        )));
    }
    match path.parent() {
        Some(parent) if parent.is_dir() => Ok(path),
        _ => Err(ToolError::new(format!(
            "output directory does not exist for {}",
            path.display()
        ))),
    }
}

/// Enforces the export guardrail; returns the current diagnostics.
fn lint_guard(doc: &MfrDocument, args: Args<'_>) -> ToolResult<Vec<Diagnostic>> {
    let (_, diags) = analyze(doc);
    if args.bool_or("fail_on_lint_errors", true)? {
        let errors: Vec<String> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| format!("- {} {} ({})", d.rule_id, d.message, d.reference))
            .collect();
        if !errors.is_empty() {
            return Err(ToolError::new(format!(
                "Export blocked: {} Tongue & Quill error(s) remain. Fix them (apply_fixes / update_document) or pass fail_on_lint_errors: false.\n{}",
                errors.len(),
                errors.join("\n")
            )));
        }
    }
    Ok(diags)
}

/// Writes `bytes` to `output_path` or inlines them in `out`.
fn deliver(out: &mut Value, args: Args<'_>, bytes: &[u8], is_text: bool) -> ToolResult<()> {
    out["bytes"] = json!(bytes.len());
    if let Some(raw) = args.str("output_path")? {
        let path = resolve_output_path(raw)?;
        std::fs::write(&path, bytes)?;
        out["output_path"] = json!(path.display().to_string());
    } else if is_text {
        out["encoding"] = json!("utf-8");
        out["content"] = json!(String::from_utf8_lossy(bytes));
    } else {
        out["encoding"] = json!("base64");
        out["content"] = json!(base64_encode(bytes));
    }
    Ok(())
}

fn export_document(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let doc = load_document(server, args)?;
    let format = args.req_str("format")?;
    let diags = lint_guard(&doc, args)?;
    let reserve = args.bool_or("reserve_signature_field", false)?;
    if reserve && format != "pdf" {
        return Err(ToolError::new("reserve_signature_field applies only to format \"pdf\""));
    }

    let (bytes, mime, ext, is_text) = match format {
        "pdf" => (
            PdfExporter::new().reserve_signature_field(reserve).render(&doc)?,
            "application/pdf",
            "pdf",
            false,
        ),
        "docx" => (
            mfr_export::export_document(&doc, ExportFormat::Docx)?,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "docx",
            false,
        ),
        "markdown" => (
            mfr_export::export_document(&doc, ExportFormat::Markdown)?,
            "text/markdown",
            "md",
            true,
        ),
        "plaintext" => (
            mfr_export::export_document(&doc, ExportFormat::PlainText)?,
            "text/plain",
            "txt",
            true,
        ),
        "mfr_json" => (
            MfrFileEnvelope::new(doc.clone()).to_json_pretty()?.into_bytes(),
            "application/json",
            "mfr.json",
            true,
        ),
        other => return Err(ToolError::new(format!("unsupported format {other:?}"))),
    };

    let mut out = json!({
        "document_id": doc.id,
        "format": format,
        "mime_type": mime,
        "suggested_extension": ext,
        "lint_summary": summary_json(&diags),
    });
    deliver(&mut out, args, &bytes, is_text)?;
    Ok(out)
}

fn list_cac_certificates(server: &mut McpServer, _args: Args<'_>) -> ToolResult<Value> {
    let provider = server.provider();
    let (certs, status) = match provider.list_signing_certificates() {
        Ok(certs) if certs.is_empty() => (certs, SignError::NoSigningCertificate.to_string()),
        Ok(certs) => (certs, "ok".to_string()),
        Err(e @ (SignError::NoTokenDetected | SignError::NoSigningCertificate)) => {
            (Vec::new(), e.to_string())
        }
        Err(e) => return Err(e.into()),
    };
    Ok(json!({
        "provider": provider.name(),
        "os_collects_pin": provider.collects_pin_natively(),
        "status": status,
        "certificates": certificates_json(&certs),
    }))
}

fn prepare_cac_sign_pdf(server: &mut McpServer, args: Args<'_>) -> ToolResult<Value> {
    let doc = load_document(server, args)?;
    if doc.signature.is_none() {
        return Err(ToolError::new(
            "document has no signature block; call apply_signature_from_person first",
        ));
    }
    let diags = lint_guard(&doc, args)?;
    let (rendered, _) = analyze(&doc);
    if rendered.signatures.is_empty() {
        return Err(ToolError::new(
            "this document kind has no signature block position to reserve",
        ));
    }
    let bytes = PdfExporter::new()
        .reserve_signature_field(true)
        .render_layout(&doc, &rendered)?;

    let mut signers = Vec::new();
    if let Some(s) = &doc.signature {
        signers.push(json!({ "role": "Primary", "name_line": s.name_line }));
    }
    if let Some(s) = &doc.dual_signature_left {
        signers.push(json!({ "role": "Junior", "name_line": s.name_line }));
    }
    let layout = layout_json(&rendered);
    let mut out = json!({
        "document_id": doc.id,
        "format": "pdf",
        "mime_type": "application/pdf",
        "signature_fields": layout["signature_rects"],
        "signers": signers,
        "page_count": rendered.metrics.page_count,
        "lint_summary": summary_json(&diags),
        "next_steps": "Open the PDF in MFR Studio (Export & Sign) or Adobe Acrobat and sign each reserved /Sig field with the CAC. The PIN is entered only in that local trusted dialog; never send it to an agent. For dual signatures the junior signer signs first; incremental updates keep both signatures valid.",
    });
    deliver(&mut out, args, &bytes, false)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn output_paths_must_be_absolute_with_existing_parent() {
        assert!(resolve_output_path("relative/out.pdf").is_err());
        assert!(resolve_output_path("/definitely/not/a/real/dir/out.pdf").is_err());
        let tmp = std::env::temp_dir().join("out.pdf");
        assert_eq!(resolve_output_path(tmp.to_str().unwrap()).unwrap(), tmp);
    }
}
