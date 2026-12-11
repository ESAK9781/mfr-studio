//! One-click auto-fixes for [`crate::FixAction`].

use mfr_core::{DateFormat, MfrDocument, Paragraph, SignatureBlock, to_title_case};

use crate::body::{MAX_DEPTH, contact_template, has_contact_info, strip_manual_label};
use crate::header::{normalize_city_state_zip, rewrite_dates, strip_hq};
use crate::signature::{spell_out_rank, strip_degrees};
use crate::{FixAction, lint_document};
use mfr_layout::LayoutMetrics;

/// Applies a one-click [`FixAction`] directly to an [`MfrDocument`].
///
/// Fixes are document-wide and idempotent; applying one that no longer has anything to
/// repair leaves the document unchanged.
pub fn apply_fix(doc: &mut MfrDocument, fix: &FixAction) {
    match fix {
        FixAction::RemoveFromField => {
            doc.from = None;
        }
        FixAction::TitleCaseSubject => {
            doc.subject = to_title_case(&doc.subject);
        }
        FixAction::NormalizeDates => {
            let short = doc.date_format == DateFormat::MilitaryShort;
            let rewrite = |text: &mut String| {
                if let Some(fixed) = rewrite_dates(text, short) {
                    *text = fixed;
                }
            };
            rewrite(&mut doc.subject);
            doc.paragraphs.iter_mut().for_each(|p| rewrite(&mut p.text));
            doc.attachments
                .iter_mut()
                .for_each(|a| rewrite(&mut a.description));
            doc.references
                .iter_mut()
                .for_each(|r| rewrite(&mut r.citation));
            doc.indorsements
                .iter_mut()
                .flat_map(|i| i.paragraphs.iter_mut())
                .for_each(|p| rewrite(&mut p.text));
        }
        FixAction::FixCityStateZip => {
            if let Some(csz) = doc.from.as_mut().and_then(|f| f.city_state_zip.as_mut()) {
                *csz = normalize_city_state_zip(csz);
            }
        }
        FixAction::StripHq => {
            let strip = |symbol: &mut String| {
                if let Some(fixed) = strip_hq(symbol) {
                    *symbol = fixed;
                }
            };
            doc.memorandum_for.iter_mut().for_each(strip);
            if let Some(att) = &mut doc.attention {
                strip(att);
            }
            if let Some(from) = &mut doc.from {
                strip(&mut from.org_symbol);
            }
            doc.courtesy_copies
                .iter_mut()
                .for_each(|cc| strip(&mut cc.recipient));
            doc.distribution.iter_mut().for_each(strip);
            for ind in &mut doc.indorsements {
                strip(&mut ind.office_symbol);
                strip(&mut ind.memorandum_for);
            }
            for sig in signatures_mut(doc) {
                strip(&mut sig.title_or_office_line);
            }
        }
        FixAction::UnnumberSingleParagraph => {
            for paras in paragraph_lists_mut(doc) {
                if let [only] = paras.as_mut_slice() {
                    only.depth = 0;
                    if let Some(rest) = strip_manual_label(&only.text).map(str::to_string) {
                        only.text = rest;
                    }
                }
            }
        }
        FixAction::OutdentOverDepth => {
            for p in paragraph_lists_mut(doc).into_iter().flatten() {
                p.depth = p.depth.min(MAX_DEPTH);
            }
        }
        FixAction::InsertContactTemplate => {
            let template = contact_template(doc);
            match doc.paragraphs.last_mut() {
                Some(last) if has_contact_info(&last.text) => {}
                Some(last) if last.text.trim().is_empty() => last.text = template,
                _ => doc.paragraphs.push(Paragraph::new(0, template)),
            }
        }
        FixAction::SpellOutSignatureRank => {
            for sig in signatures_mut(doc) {
                if let Some(fixed) = spell_out_rank(&sig.name_line) {
                    sig.name_line = fixed;
                }
            }
        }
        FixAction::EnableAutoFitFont => {
            doc.auto_fit_font = true;
        }
        FixAction::StripSignatureDegrees => {
            for sig in signatures_mut(doc) {
                if let Some(fixed) = strip_degrees(&sig.name_line) {
                    sig.name_line = fixed;
                }
            }
        }
        FixAction::RemoveAuthorityLine => {
            doc.authority_line = None;
        }
    }
}

/// Every signature block: primary, junior (dual), each indorsement's and each approver's.
fn signatures_mut(doc: &mut MfrDocument) -> Vec<&mut SignatureBlock> {
    [&mut doc.signature, &mut doc.dual_signature_left]
        .into_iter()
        .flatten()
        .chain(doc.indorsements.iter_mut().filter_map(|i| i.signature.as_mut()))
        .chain(doc.decision_blocks.iter_mut().filter_map(|d| d.signature.as_mut()))
        .collect()
}

/// The basic memorandum's paragraphs and each indorsement's.
fn paragraph_lists_mut(doc: &mut MfrDocument) -> Vec<&mut Vec<Paragraph>> {
    std::iter::once(&mut doc.paragraphs)
        .chain(doc.indorsements.iter_mut().map(|i| &mut i.paragraphs))
        .collect()
}

/// Lints the document and applies every distinct *safe* fix (see [`FixAction::is_safe`])
/// that the diagnostics suggest. Returns how many fixes actually changed the document.
///
/// Fixes that insert placeholder text or remove a user-chosen element
/// ([`FixAction::InsertContactTemplate`], [`FixAction::RemoveAuthorityLine`]) are left for
/// an explicit click.
pub fn apply_all_safe_fixes(doc: &mut MfrDocument, metrics: &LayoutMetrics) -> usize {
    let mut fixes: Vec<FixAction> = Vec::new();
    for fix in lint_document(doc, metrics).into_iter().filter_map(|d| d.fix) {
        if fix.is_safe() && !fixes.contains(&fix) {
            fixes.push(fix);
        }
    }

    let mut applied = 0;
    for fix in &fixes {
        let before = doc.clone();
        apply_fix(doc, fix);
        if *doc != before {
            applied += 1;
        }
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lint_document;
    use mfr_core::{DocumentKind, OriginAddress, SignatureBlock};
    use mfr_layout::compute_layout_metrics;

    /// An Official Memorandum that violates many safe-fix rules at once.
    fn messy() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("review of the plan");
        doc.kind = DocumentKind::MfrSeparatePage;
        doc.from = Some(OriginAddress {
            org_symbol: "HQ ACC/CC".into(),
            street_address: None,
            city_state_zip: Some("Langley AFB, VA 23665-1234".into()),
        });
        doc.memorandum_for = vec!["HQ AMC/CV".into()];
        doc.paragraphs = vec![Paragraph::new(3, "1. Meet on 15 Oct 2026.")];
        doc.signature = Some(SignatureBlock {
            name_line: "JANE Q. DOE, Col, USAF, PhD".into(),
            title_or_office_line: "Director".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.auto_fit_font = false;
        doc
    }

    #[test]
    fn apply_all_safe_fixes_cleans_every_safe_rule() {
        let mut doc = messy();
        let mut metrics = compute_layout_metrics(&doc);
        metrics.signature_orphaned = true;

        let before = lint_document(&doc, &metrics);
        for rule in [
            "TNQ-HDR-001",
            "TNQ-HDR-002",
            "TNQ-HDR-003",
            "TNQ-HDR-005",
            "TNQ-HDR-006",
            "TNQ-BODY-001",
            "TNQ-SIG-001",
            "TNQ-SIG-002",
            "TNQ-SIG-004",
        ] {
            assert!(before.iter().any(|d| d.rule_id == rule), "missing {rule}");
        }

        let applied = apply_all_safe_fixes(&mut doc, &metrics);
        // 9 distinct safe fixes are suggested; FixCityStateZip is a no-op because
        // RemoveFromField (applied first) already dropped the whole FROM: element.
        assert_eq!(applied, 8);

        // SIG-002 is driven by the (stale) metrics; everything the document controls is fixed.
        // Only the MFR's `, Rank, Service` (TNQ-SIG-009, no auto-fix) remains for the author.
        metrics.signature_orphaned = false;
        let remaining: Vec<_> = lint_document(&doc, &metrics).into_iter().map(|d| d.rule_id).collect();
        assert_eq!(remaining, vec!["TNQ-SIG-009"]);
        assert!(doc.from.is_none());
        assert_eq!(doc.subject, "Review of the Plan");
        assert_eq!(doc.memorandum_for, vec!["AMC/CV"]);
        assert_eq!(doc.paragraphs[0].depth, 0);
        assert_eq!(doc.paragraphs[0].text, "Meet on 15 October 2026.");
        assert_eq!(doc.signature.as_ref().unwrap().name_line, "JANE Q. DOE, Colonel, USAF");
        assert!(doc.auto_fit_font);

        // Idempotent.
        assert_eq!(apply_all_safe_fixes(&mut doc, &metrics), 0);
    }

    #[test]
    fn apply_all_safe_fixes_skips_unsafe_fixes() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.kind = DocumentKind::OfficialMemo;
        doc.paragraphs = vec![Paragraph::new(0, "One."), Paragraph::new(0, "Two.")];
        doc.signature = Some(SignatureBlock {
            name_line: "JANE DOE, Lt Col, USAF".into(),
            title_or_office_line: "Commander".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.authority_line = Some("FOR THE COMMANDER".into());
        let metrics = compute_layout_metrics(&doc);

        let d = lint_document(&doc, &metrics);
        assert!(d.iter().any(|d| d.rule_id == "TNQ-BODY-004"));
        assert!(d.iter().any(|d| d.rule_id == "TNQ-SIG-005"));

        assert_eq!(apply_all_safe_fixes(&mut doc, &metrics), 0);
        assert_eq!(doc.paragraphs.len(), 2);
        assert!(doc.authority_line.is_some());
        assert!(!FixAction::InsertContactTemplate.is_safe());
        assert!(!FixAction::RemoveAuthorityLine.is_safe());
    }

    #[test]
    fn every_fix_is_idempotent_on_a_clean_document() {
        let all = [
            FixAction::RemoveFromField,
            FixAction::TitleCaseSubject,
            FixAction::NormalizeDates,
            FixAction::FixCityStateZip,
            FixAction::StripHq,
            FixAction::UnnumberSingleParagraph,
            FixAction::OutdentOverDepth,
            FixAction::SpellOutSignatureRank,
            FixAction::StripSignatureDegrees,
        ];
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.paragraphs = vec![Paragraph::new(0, "Fine.")];
        let original = doc.clone();
        for fix in &all {
            apply_fix(&mut doc, fix);
        }
        assert_eq!(doc, original);

        // Contact insertion never stacks a second template.
        let mut official = doc.clone();
        apply_fix(&mut official, &FixAction::InsertContactTemplate);
        let once = official.clone();
        apply_fix(&mut official, &FixAction::InsertContactTemplate);
        assert_eq!(official, once);
    }

    #[test]
    fn diagnostics_carry_the_fix_that_resolves_them() {
        let doc = messy();
        let metrics = compute_layout_metrics(&doc);
        for d in lint_document(&doc, &metrics) {
            let Some(fix) = d.fix.clone() else { continue };
            let mut fixed = doc.clone();
            apply_fix(&mut fixed, &fix);
            let remaining = lint_document(&fixed, &metrics);
            // The targeted diagnostic must be gone (same rule + same target).
            assert!(
                !remaining
                    .iter()
                    .any(|r| r.rule_id == d.rule_id && r.target == d.target && r.message == d.message),
                "{} not resolved by {fix:?}",
                d.rule_id
            );
        }
    }
}
