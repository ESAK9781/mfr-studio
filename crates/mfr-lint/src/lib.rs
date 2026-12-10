//! Real-time AFH 33-337 (The Tongue and Quill) formatting & style linter.

pub mod style;

use mfr_core::{DocumentKind, MfrDocument, to_title_case};
use mfr_layout::LayoutMetrics;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiagnosticTarget {
    Header(&'static str),
    Paragraph(Uuid),
    Signature,
    Attachment(Uuid),
    Document,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FixAction {
    RemoveFromField,
    TitleCaseSubject,
    SpellOutSignatureRank,
    EnableAutoFitFont,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub rule_id: &'static str,
    pub severity: Severity,
    pub message: String,
    pub reference: &'static str,
    pub target: DiagnosticTarget,
    pub fix: Option<FixAction>,
}

/// Runs all active Tongue & Quill validation rules on the document.
pub fn lint_document(doc: &MfrDocument, metrics: &LayoutMetrics) -> Vec<Diagnostic> {
    let mut diags = Vec::new();

    // TNQ-HDR-001: Separate-Page MFR omits FROM:
    if doc.kind.omits_from_line() && doc.from.is_some() {
        diags.push(Diagnostic {
            rule_id: "TNQ-HDR-001",
            severity: Severity::Error,
            message: "Memorandum for Record omits the FROM: element because the writer is both sender and receiver.".into(),
            reference: "AFH 33-337, p. 188",
            target: DiagnosticTarget::Header("FROM"),
            fix: Some(FixAction::RemoveFromField),
        });
    }

    // TNQ-HDR-002: SUBJECT must be in Title Case
    if !doc.subject.trim().is_empty() && doc.kind != DocumentKind::MfrExplanatoryNote && doc.kind != DocumentKind::MfrCompactNote {
        let expected = to_title_case(&doc.subject);
        if expected != doc.subject.trim() {
            diags.push(Diagnostic {
                rule_id: "TNQ-HDR-002",
                severity: Severity::Error,
                message: format!("SUBJECT should be in Title Case: \"{expected}\""),
                reference: "AFH 33-337, p. 167",
                target: DiagnosticTarget::Header("SUBJECT"),
                fix: Some(FixAction::TitleCaseSubject),
            });
        }
    }

    // TNQ-BODY-002: Orphan subparagraph (e.g., `a.` without `b.`)
    for (idx, p) in doc.paragraphs.iter().enumerate() {
        if p.depth > 0 {
            let prev_depth = idx.checked_sub(1).map(|i| doc.paragraphs[i].depth).unwrap_or(0);
            let next_depth = doc.paragraphs.get(idx + 1).map(|n| n.depth).unwrap_or(0);
            if prev_depth < p.depth && next_depth < p.depth {
                diags.push(Diagnostic {
                    rule_id: "TNQ-BODY-002",
                    severity: Severity::Warning,
                    message: "Single subparagraph detected; a subdivision should have at least two parts.".into(),
                    reference: "AFH 33-337, p. 169 & p. 180",
                    target: DiagnosticTarget::Paragraph(p.id),
                    fix: None,
                });
            }
        }
    }

    // TNQ-SIG-001: Colonels and General Officers must not be abbreviated in signature block
    if let Some(sig) = &doc.signature {
        let abbreviated = ["Col,", "Brig Gen", "Maj Gen", "Lt Gen", "Gen,"];
        if abbreviated.iter().any(|abbr| sig.name_line.contains(abbr)) {
            diags.push(Diagnostic {
                rule_id: "TNQ-SIG-001",
                severity: Severity::Error,
                message: "Spell out Colonel and General Officer ranks in signature blocks.".into(),
                reference: "AFH 33-337, p. 170",
                target: DiagnosticTarget::Signature,
                fix: Some(FixAction::SpellOutSignatureRank),
            });
        }
    }

    // TNQ-SIG-002: Signature block alone on continuation page
    if metrics.signature_orphaned {
        diags.push(Diagnostic {
            rule_id: "TNQ-SIG-002",
            severity: Severity::Error,
            message: "Signature block must never appear alone on a continuation page.".into(),
            reference: "AFH 33-337, p. 164 & p. 170",
            target: DiagnosticTarget::Signature,
            fix: Some(FixAction::EnableAutoFitFont),
        });
    }

    // TNQ-ATCH-001: Vague attachment wording
    for atch in &doc.attachments {
        let lower = atch.description.to_lowercase();
        if lower.contains("as stated") || lower.contains("as described above") || lower.contains("a/s") {
            diags.push(Diagnostic {
                rule_id: "TNQ-ATCH-001",
                severity: Severity::Error,
                message: "Avoid vague attachment descriptions like \"as stated\" or \"a/s\".".into(),
                reference: "AFH 33-337, p. 171",
                target: DiagnosticTarget::Attachment(atch.id),
                fix: None,
            });
        }
    }

    style::lint_style(doc, &mut diags);

    diags
}

/// Applies a one-click [`FixAction`] directly to an [`MfrDocument`].
pub fn apply_fix(doc: &mut MfrDocument, fix: &FixAction) {
    match fix {
        FixAction::RemoveFromField => {
            doc.from = None;
        }
        FixAction::TitleCaseSubject => {
            doc.subject = to_title_case(&doc.subject);
        }
        FixAction::SpellOutSignatureRank => {
            if let Some(sig) = &mut doc.signature {
                sig.name_line = sig
                    .name_line
                    .replace("Brig Gen", "Brigadier General")
                    .replace("Maj Gen", "Major General")
                    .replace("Lt Gen", "Lieutenant General")
                    .replace(", Col,", ", Colonel,")
                    .replace(", Gen,", ", General,");
            }
        }
        FixAction::EnableAutoFitFont => {
            doc.auto_fit_font = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{OriginAddress, Paragraph};
    use mfr_layout::compute_layout_metrics;

    #[test]
    fn flags_from_on_mfr_and_auto_fixes() {
        let mut doc = MfrDocument::new_mfr("test subject in lowercase");
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        let metrics = compute_layout_metrics(&doc);
        let diags = lint_document(&doc, &metrics);
        assert!(diags.iter().any(|d| d.rule_id == "TNQ-HDR-001"));
        assert!(diags.iter().any(|d| d.rule_id == "TNQ-HDR-002"));

        apply_fix(&mut doc, &FixAction::RemoveFromField);
        apply_fix(&mut doc, &FixAction::TitleCaseSubject);

        let diags_after = lint_document(&doc, &metrics);
        assert!(diags_after.is_empty());
    }

    #[test]
    fn flags_orphan_subparagraph() {
        let mut doc = MfrDocument::new_mfr("Valid Title Case");
        doc.paragraphs = vec![
            Paragraph::new(0, "Parent paragraph."),
            Paragraph::new(1, "Lonely subparagraph a."),
            Paragraph::new(0, "Next main paragraph."),
        ];
        let metrics = compute_layout_metrics(&doc);
        let diags = lint_document(&doc, &metrics);
        assert!(diags.iter().any(|d| d.rule_id == "TNQ-BODY-002"));
    }
}
