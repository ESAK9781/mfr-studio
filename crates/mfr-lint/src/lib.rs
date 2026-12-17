//! Real-time AFH 33-337 (The Tongue and Quill) formatting & style linter.
//!
//! The linter is a stateless, allocation-light pass over an [`MfrDocument`]:
//!
//! * [`lint_document`] returns every [`Diagnostic`] (rule ID, severity, message,
//!   AFH citation, target, optional [`FixAction`]).
//! * [`apply_fix`] applies one [`FixAction`] to the document.
//! * [`apply_all_safe_fixes`] applies every non-destructive fix suggested by the
//!   current diagnostics.
//! * [`lint_summary`] condenses diagnostics into error/warning/info counts for
//!   the status bar pill.

mod attachments;
mod body;
mod fixes;
mod header;
mod signature;
pub mod style;
mod util;

use mfr_core::MfrDocument;
use mfr_layout::LayoutMetrics;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use fixes::{apply_all_safe_fixes, apply_fix};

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

/// One-click remedy attached to a [`Diagnostic`].
///
/// Actions are document-wide and idempotent: applying one twice is a no-op.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FixAction {
    /// `TNQ-HDR-001`: drop the `FROM:` element from a Memorandum for Record.
    RemoveFromField,
    /// `TNQ-HDR-002`: convert `SUBJECT:` to AFH 33-337 Title Case.
    TitleCaseSubject,
    /// `TNQ-HDR-003`: rewrite mixed-format dates to the document's military date style.
    NormalizeDates,
    /// `TNQ-HDR-005`: rewrite the `FROM:` city line as `City ST  ZIP+4`.
    FixCityStateZip,
    /// `TNQ-HDR-006`: strip `HQ` from MAJCOM Commander / Vice Commander symbols.
    StripHq,
    /// `TNQ-BODY-001`: remove manual/automatic numbering from a single paragraph.
    UnnumberSingleParagraph,
    /// `TNQ-BODY-003`: clamp over-deep paragraphs to the 7th level (`[1]`).
    OutdentOverDepth,
    /// `TNQ-BODY-004`: add the standard contact paragraph to an Official Memorandum.
    InsertContactTemplate,
    /// `TNQ-SIG-001`: spell out Colonel and General Officer ranks.
    SpellOutSignatureRank,
    /// `TNQ-SIG-002`: let the layout engine scale the font to 11 pt / 10 pt.
    EnableAutoFitFont,
    /// `TNQ-SIG-004`: remove academic/legal degrees from signature blocks.
    StripSignatureDegrees,
    /// `TNQ-SIG-005`: remove a misused authority line.
    RemoveAuthorityLine,
}

impl FixAction {
    /// Safe fixes are mechanical and lose no author-written content, so they may be
    /// applied in bulk by [`apply_all_safe_fixes`]. Fixes that insert placeholder text
    /// or delete a user-chosen element require an explicit click.
    pub fn is_safe(&self) -> bool {
        !matches!(self, Self::InsertContactTemplate | Self::RemoveAuthorityLine)
    }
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

impl Diagnostic {
    pub(crate) fn new(
        rule_id: &'static str,
        severity: Severity,
        message: impl Into<String>,
        reference: &'static str,
        target: DiagnosticTarget,
        fix: Option<FixAction>,
    ) -> Self {
        Self {
            rule_id,
            severity,
            message: message.into(),
            reference,
            target,
            fix,
        }
    }
}

/// Error / warning / info counts for a diagnostics list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintSummary {
    pub errors: usize,
    pub warnings: usize,
    pub infos: usize,
}

impl LintSummary {
    pub fn total(&self) -> usize {
        self.errors + self.warnings + self.infos
    }

    pub fn is_clean(&self) -> bool {
        self.total() == 0
    }
}

impl std::fmt::Display for LintSummary {
    /// Status-bar pill text, e.g. `0 errors · 2 warnings`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let plural = |n: usize, word: &str| {
            if n == 1 {
                format!("{n} {word}")
            } else {
                format!("{n} {word}s")
            }
        };
        write!(
            f,
            "{} · {}",
            plural(self.errors, "error"),
            plural(self.warnings, "warning")
        )?;
        if self.infos > 0 {
            write!(f, " · {} info", self.infos)?;
        }
        Ok(())
    }
}

/// Counts diagnostics by [`Severity`].
pub fn lint_summary(diagnostics: &[Diagnostic]) -> LintSummary {
    let mut summary = LintSummary::default();
    for d in diagnostics {
        match d.severity {
            Severity::Error => summary.errors += 1,
            Severity::Warning => summary.warnings += 1,
            Severity::Info => summary.infos += 1,
        }
    }
    summary
}

/// Runs all active Tongue & Quill validation rules on the document.
pub fn lint_document(doc: &MfrDocument, metrics: &LayoutMetrics) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    header::check(doc, &mut diags);
    body::check(doc, &mut diags);
    signature::check(doc, metrics, &mut diags);
    attachments::check(doc, &mut diags);
    style::lint_style(doc, &mut diags);
    diags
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

    #[test]
    fn summary_counts_and_formats() {
        let mk = |severity| {
            Diagnostic::new("X", severity, "m", "r", DiagnosticTarget::Document, None)
        };
        let diags = vec![
            mk(Severity::Warning),
            mk(Severity::Warning),
            mk(Severity::Error),
            mk(Severity::Info),
        ];
        let s = lint_summary(&diags);
        assert_eq!((s.errors, s.warnings, s.infos), (1, 2, 1));
        assert_eq!(s.total(), 4);
        assert!(!s.is_clean());
        assert_eq!(s.to_string(), "1 error · 2 warnings · 1 info");
        assert_eq!(lint_summary(&[]).to_string(), "0 errors · 0 warnings");
        assert!(lint_summary(&[]).is_clean());
    }

    #[test]
    fn clean_default_documents_have_no_diagnostics() {
        let doc = MfrDocument::new_mfr("Clean Subject");
        let metrics = compute_layout_metrics(&doc);
        assert!(lint_document(&doc, &metrics).is_empty());
    }

    #[test]
    fn lint_is_fast_on_five_page_mfr() {
        let mut doc = MfrDocument::new_mfr("Quarterly Readiness Review");
        doc.paragraphs = (0..60)
            .map(|i| {
                Paragraph::new(
                    (i % 3) as u8,
                    "This paragraph is intentionally long so the five page memorandum \
                     exercises every text scanning rule, including dates like 15 Oct 2026, \
                     references to Attachment 1, and a DSN 555-1234 contact.",
                )
            })
            .collect();
        let metrics = compute_layout_metrics(&doc);
        let iterations = 50u32;
        let start = std::time::Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(lint_document(&doc, &metrics));
        }
        let avg = start.elapsed() / iterations;
        // Release target is < 1 ms. Debug builds are far slower and shared CI runners run tests
        // in parallel, so the debug gate only catches algorithmic blowups.
        let limit = if cfg!(debug_assertions) {
            std::time::Duration::from_millis(100)
        } else {
            std::time::Duration::from_millis(1)
        };
        assert!(avg < limit, "lint took {avg:?} on average (limit {limit:?})");
    }
}
