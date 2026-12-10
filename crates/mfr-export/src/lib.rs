//! Multi-format exporters (PDF, DOCX, Markdown, Plain Text) for AFH 33-337 memorandums.

use mfr_core::{MfrDocument, compute_paragraph_labels};
use mfr_layout::{LayoutMetrics, compute_layout_metrics};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("export failed: {0}")]
    Failed(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, ExportError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Pdf,
    Docx,
    Markdown,
    PlainText,
}

pub trait Exporter {
    fn format(&self) -> ExportFormat;
    fn export_bytes(&self, doc: &MfrDocument, metrics: &LayoutMetrics) -> Result<Vec<u8>>;
}

/// Plain-text exporter preserving AFH 33-337 double-space header rules and paragraph numbering.
pub struct PlainTextExporter;

impl Exporter for PlainTextExporter {
    fn format(&self) -> ExportFormat {
        ExportFormat::PlainText
    }

    fn export_bytes(&self, doc: &MfrDocument, _metrics: &LayoutMetrics) -> Result<Vec<u8>> {
        let mut out = String::new();
        out.push_str(&format!("{:>78}\n\n", doc.formatted_date()));

        if let Some((first, rest)) = doc.memorandum_for.split_first() {
            out.push_str(&format!("MEMORANDUM FOR  {first}\n"));
            for addr in rest {
                out.push_str(&format!("                {addr}\n"));
            }
        }
        if let Some(attn) = &doc.attention {
            out.push_str(&format!("                ATTENTION: {attn}\n"));
        }
        if let Some(from) = &doc.from {
            out.push_str(&format!("\nFROM:  {}\n", from.org_symbol));
            if let Some(street) = &from.street_address {
                out.push_str(&format!("       {street}\n"));
            }
            if let Some(csz) = &from.city_state_zip {
                out.push_str(&format!("       {csz}\n"));
            }
        }
        if !doc.subject.is_empty() {
            out.push_str(&format!("\nSUBJECT:  {}\n", doc.subject));
        }

        let labels = compute_paragraph_labels(&doc.paragraphs);
        for (p, lbl) in doc.paragraphs.iter().zip(labels.iter()) {
            let indent = "    ".repeat(p.depth as usize);
            if lbl.text.is_empty() {
                out.push_str(&format!("\n{indent}{}\n", p.text));
            } else {
                out.push_str(&format!("\n{indent}{}  {}\n", lbl.text, p.text));
            }
        }

        if let Some(auth) = &doc.authority_line {
            out.push_str(&format!("\n{:>42}{auth}\n", ""));
        }
        if let Some(sig) = &doc.signature {
            out.push_str("\n\n\n\n");
            if sig.electronic_signed_stamp {
                out.push_str(&format!("{:>42}//SIGNED//\n", ""));
            }
            out.push_str(&format!("{:>42}{}\n", "", sig.name_line));
            out.push_str(&format!("{:>42}{}\n", "", sig.title_or_office_line));
            if let Some(org) = &sig.organization_line {
                out.push_str(&format!("{:>42}{org}\n", ""));
            }
        }

        Ok(out.into_bytes())
    }
}

/// Convenience helper for exporting a document in any supported [`ExportFormat`].
pub fn export_document(doc: &MfrDocument, format: ExportFormat) -> Result<Vec<u8>> {
    let metrics = compute_layout_metrics(doc);
    match format {
        ExportFormat::PlainText => PlainTextExporter.export_bytes(doc, &metrics),
        ExportFormat::Markdown => {
            // Stub: full Markdown exporter is assigned in TASKS.md (Task E3)
            let txt = String::from_utf8_lossy(&PlainTextExporter.export_bytes(doc, &metrics)?).into_owned();
            Ok(format!("```text\n{txt}```\n").into_bytes())
        }
        ExportFormat::Pdf => Err(ExportError::Failed(
            "PDF exporter implementation assigned to Task E1".into(),
        )),
        ExportFormat::Docx => Err(ExportError::Failed(
            "DOCX exporter implementation assigned to Task E2".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_export_formats_mfr_header() {
        let doc = MfrDocument::new_mfr("Export Smoke Test");
        let bytes = export_document(&doc, ExportFormat::PlainText).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("MEMORANDUM FOR  RECORD"));
        assert!(text.contains("SUBJECT:  Export Smoke Test"));
    }
}
