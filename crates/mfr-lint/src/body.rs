//! Body paragraph rules: `TNQ-BODY-001` .. `TNQ-BODY-004`.

use mfr_core::{DocumentKind, MfrDocument, Paragraph};

use crate::util::contains_phrase;
use crate::{Diagnostic, DiagnosticTarget, FixAction, Severity};

/// Deepest supported paragraph depth (`[1]`, the 7th level, is index 6).
pub(crate) const MAX_DEPTH: u8 = 6;

pub(crate) fn check(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    // The numbering rules apply to the basic memorandum and to every indorsement's text.
    for paras in std::iter::once(&doc.paragraphs).chain(doc.indorsements.iter().map(|i| &i.paragraphs)) {
        check_single_paragraph(paras, out);
        check_orphans(paras, out);
        check_depth(paras, out);
    }
    check_contact(doc, out);
}

// ---------------------------------------------------------------------------
// TNQ-BODY-001: single paragraph must not be numbered
// ---------------------------------------------------------------------------

/// Strips a manually typed paragraph label (`1.`, `a.`, `(1)`, `(a)`, `[1]`) from the start of
/// `text`, returning the remaining text.
pub(crate) fn strip_manual_label(text: &str) -> Option<&str> {
    let t = text.trim_start();
    let b = t.as_bytes();
    let label_len = match *b.first()? {
        b'(' | b'[' => {
            let close = if b[0] == b'(' { b')' } else { b']' };
            let end = b.iter().position(|&c| c == close)?;
            let inner = &t[1..end];
            let ok = (!inner.is_empty() && inner.len() <= 2 && inner.bytes().all(|c| c.is_ascii_digit()))
                || (inner.len() == 1 && inner.as_bytes()[0].is_ascii_lowercase());
            if !ok {
                return None;
            }
            end + 1
        }
        c if c.is_ascii_digit() => {
            let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
            if digits > 2 || b.get(digits) != Some(&b'.') {
                return None;
            }
            digits + 1
        }
        c if c.is_ascii_lowercase() => {
            if b.get(1) != Some(&b'.') {
                return None;
            }
            2
        }
        _ => return None,
    };
    let rest = &t[label_len..];
    // A label must be followed by whitespace or the end of the text.
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim_start())
}

fn check_single_paragraph(paragraphs: &[Paragraph], out: &mut Vec<Diagnostic>) {
    let [only] = paragraphs else {
        return;
    };
    if only.depth != 0 || strip_manual_label(&only.text).is_some() {
        out.push(Diagnostic::new(
            "TNQ-BODY-001",
            Severity::Error,
            "A single-paragraph memorandum must not be numbered.",
            "AFH 33-337, p. 169",
            DiagnosticTarget::Paragraph(only.id),
            Some(FixAction::UnnumberSingleParagraph),
        ));
    }
}

// ---------------------------------------------------------------------------
// TNQ-BODY-002: orphan subparagraph
// ---------------------------------------------------------------------------

fn check_orphans(paras: &[Paragraph], out: &mut Vec<Diagnostic>) {
    // A lone paragraph is handled by TNQ-BODY-001.
    if paras.len() < 2 {
        return;
    }
    // A subdivided memo with a single main paragraph is numbered `1.` with no `2.`, breaking
    // the cardinal rule of subdivision ("never use a 1 without a 2", p. 181).
    let mains: Vec<_> = paras.iter().filter(|p| p.depth == 0).collect();
    if let [only] = mains.as_slice() {
        out.push(Diagnostic::new(
            "TNQ-BODY-002",
            Severity::Warning,
            "Only one main paragraph is numbered (\"1.\" without a \"2.\"); add a second main paragraph or restructure the subparagraphs.",
            "AFH 33-337, p. 169 & p. 181",
            DiagnosticTarget::Paragraph(only.id),
            None,
        ));
    }
    for (idx, p) in paras.iter().enumerate() {
        if p.depth == 0 {
            continue;
        }
        // A sibling is another paragraph of the same depth under the same parent, i.e. reachable
        // without crossing a shallower paragraph.
        let before = paras[..idx]
            .iter()
            .rev()
            .take_while(|q| q.depth >= p.depth)
            .any(|q| q.depth == p.depth);
        let after = paras[idx + 1..]
            .iter()
            .take_while(|q| q.depth >= p.depth)
            .any(|q| q.depth == p.depth);
        if !before && !after {
            out.push(Diagnostic::new(
                "TNQ-BODY-002",
                Severity::Warning,
                "Single subparagraph detected; a subdivision should have at least two parts.",
                "AFH 33-337, p. 169 & p. 180",
                DiagnosticTarget::Paragraph(p.id),
                None,
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// TNQ-BODY-003: depth beyond 7 levels
// ---------------------------------------------------------------------------

fn check_depth(paragraphs: &[Paragraph], out: &mut Vec<Diagnostic>) {
    for p in paragraphs.iter().filter(|p| p.depth > MAX_DEPTH) {
        out.push(Diagnostic::new(
            "TNQ-BODY-003",
            Severity::Warning,
            format!(
                "Paragraph depth {} exceeds the 7 levels AFH 33-337 supports; restructure or outdent.",
                p.depth as usize + 1
            ),
            "AFH 33-337, p. 180",
            DiagnosticTarget::Paragraph(p.id),
            Some(FixAction::OutdentOverDepth),
        ));
    }
}

// ---------------------------------------------------------------------------
// TNQ-BODY-004: contact information in the final paragraph
// ---------------------------------------------------------------------------

/// `true` when `text` mentions a DSN/commercial phone number or an email address.
pub(crate) fn has_contact_info(text: &str) -> bool {
    if text.contains('@') || contains_phrase(&text.to_lowercase(), "dsn") {
        return true;
    }
    // Seven-digit local number such as `555-1234` / `555 1234` (also the tail of 10-digit numbers).
    let b = text.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    (0..b.len()).any(|i| {
        (i == 0 || !digit(i - 1))
            && (i..i + 3).all(digit)
            && matches!(b.get(i + 3), Some(b'-' | b'.' | b' '))
            && (i + 4..i + 8).all(digit)
            && !digit(i + 8)
    })
}

fn check_contact(doc: &MfrDocument, out: &mut Vec<Diagnostic>) {
    if !matches!(
        doc.kind,
        DocumentKind::OfficialMemo | DocumentKind::InTurnMemo | DocumentKind::IndorsementMemo
    ) {
        return;
    }
    if let Some(last) = doc.paragraphs.last()
        && !has_contact_info(&last.text)
    {
        out.push(Diagnostic::new(
            "TNQ-BODY-004",
            Severity::Info,
            "Final paragraph has no point-of-contact information; add a DSN/commercial phone number or email.",
            "AFH 33-337, p. 169",
            DiagnosticTarget::Paragraph(last.id),
            Some(FixAction::InsertContactTemplate),
        ));
    }
}

/// Builds the standard closing contact paragraph, using the signer's rank and name when known.
pub(crate) fn contact_template(doc: &MfrDocument) -> String {
    let who = doc
        .signature
        .as_ref()
        .and_then(|sig| {
            let mut parts = sig.name_line.split(',').map(str::trim);
            let name = parts.next().filter(|n| !n.is_empty())?;
            let rank = parts.next().filter(|r| !r.is_empty())?;
            Some(format!("{rank} {}", capitalize_words(name)))
        })
        .unwrap_or_else(|| "Rank Name".to_string());
    format!("If you have any questions, please contact {who} at DSN XXX-XXXX or email@us.af.mil.")
}

fn capitalize_words(name: &str) -> String {
    name.split_whitespace()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{apply_fix, lint_document};
    use mfr_core::{Paragraph, SignatureBlock};
    use mfr_layout::compute_layout_metrics;

    fn rules(doc: &MfrDocument) -> Vec<&'static str> {
        let metrics = compute_layout_metrics(doc);
        lint_document(doc, &metrics).iter().map(|d| d.rule_id).collect()
    }

    fn count(doc: &MfrDocument, rule: &str) -> usize {
        rules(doc).iter().filter(|r| **r == rule).count()
    }

    fn doc_with(paras: Vec<Paragraph>) -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.paragraphs = paras;
        doc
    }

    #[test]
    fn body_001_manual_numbering_on_single_paragraph() {
        for text in ["1. Only paragraph.", "a. Only paragraph.", "(1) Only paragraph.", "[1] Only paragraph."] {
            let mut doc = doc_with(vec![Paragraph::new(0, text)]);
            assert_eq!(count(&doc, "TNQ-BODY-001"), 1, "{text}");
            apply_fix(&mut doc, &FixAction::UnnumberSingleParagraph);
            assert_eq!(doc.paragraphs[0].text, "Only paragraph.");
            assert_eq!(count(&doc, "TNQ-BODY-001"), 0);
        }
    }

    #[test]
    fn body_001_indented_single_paragraph_is_flattened() {
        let mut doc = doc_with(vec![Paragraph::new(2, "Only paragraph.")]);
        assert_eq!(count(&doc, "TNQ-BODY-001"), 1);
        apply_fix(&mut doc, &FixAction::UnnumberSingleParagraph);
        assert_eq!(doc.paragraphs[0].depth, 0);
        assert_eq!(doc.paragraphs[0].text, "Only paragraph.");
        assert!(rules(&doc).is_empty());
    }

    #[test]
    fn body_001_ignores_plain_text_and_multi_paragraph_docs() {
        assert_eq!(count(&doc_with(vec![Paragraph::new(0, "Plain text.")]), "TNQ-BODY-001"), 0);
        assert_eq!(count(&doc_with(vec![Paragraph::new(0, "e.g. this is fine.")]), "TNQ-BODY-001"), 0);
        assert_eq!(count(&doc_with(vec![Paragraph::new(0, "100. not a label")]), "TNQ-BODY-001"), 0);
        let multi = doc_with(vec![Paragraph::new(0, "1. One."), Paragraph::new(0, "2. Two.")]);
        assert_eq!(count(&multi, "TNQ-BODY-001"), 0);
        assert!(strip_manual_label("1.5 million").is_none());
        assert_eq!(strip_manual_label("(a)").unwrap(), "");
    }

    #[test]
    fn body_002_single_numbered_main_paragraph_with_subparagraphs() {
        // `1.` / `a.` / `b.` with no `2.` violates "never a 1 without a 2".
        let lone_main = doc_with(vec![
            Paragraph::new(0, "Only main idea."),
            Paragraph::new(1, "a."),
            Paragraph::new(1, "b."),
        ]);
        assert_eq!(count(&lone_main, "TNQ-BODY-002"), 1);
        let fixed = doc_with(vec![
            Paragraph::new(0, "Main idea."),
            Paragraph::new(1, "a."),
            Paragraph::new(1, "b."),
            Paragraph::new(0, "Second main idea."),
        ]);
        assert_eq!(count(&fixed, "TNQ-BODY-002"), 0);
    }

    #[test]
    fn body_002_orphan_variants() {
        // a. with no b.
        let lone = doc_with(vec![
            Paragraph::new(0, "One."),
            Paragraph::new(1, "Lonely a."),
            Paragraph::new(0, "Two."),
        ]);
        assert_eq!(count(&lone, "TNQ-BODY-002"), 1);

        // a. with only deeper children and no b.
        let nested = doc_with(vec![
            Paragraph::new(0, "One."),
            Paragraph::new(1, "a."),
            Paragraph::new(2, "(1)"),
            Paragraph::new(2, "(2)"),
            Paragraph::new(0, "Two."),
        ]);
        assert_eq!(count(&nested, "TNQ-BODY-002"), 1);

        // (1) with no (2) under the second a.
        let deep = doc_with(vec![
            Paragraph::new(0, "One."),
            Paragraph::new(1, "a."),
            Paragraph::new(1, "b."),
            Paragraph::new(2, "(1) only child of b."),
            Paragraph::new(0, "Two."),
        ]);
        assert_eq!(count(&deep, "TNQ-BODY-002"), 1);

        // Siblings separated by deeper children are fine.
        let ok = doc_with(vec![
            Paragraph::new(0, "One."),
            Paragraph::new(1, "a."),
            Paragraph::new(2, "(1)"),
            Paragraph::new(2, "(2)"),
            Paragraph::new(1, "b."),
            Paragraph::new(0, "Two."),
        ]);
        assert_eq!(count(&ok, "TNQ-BODY-002"), 0);

        // Same depth but different parents are not siblings.
        let cousins = doc_with(vec![
            Paragraph::new(0, "One."),
            Paragraph::new(1, "a."),
            Paragraph::new(0, "Two."),
            Paragraph::new(1, "a."),
        ]);
        assert_eq!(count(&cousins, "TNQ-BODY-002"), 2);
        assert!(lint_document(&cousins, &compute_layout_metrics(&cousins))
            .iter()
            .filter(|d| d.rule_id == "TNQ-BODY-002")
            .all(|d| d.fix.is_none() && d.severity == Severity::Warning));
    }

    #[test]
    fn body_003_depth_over_seven_levels_and_fix() {
        let mut doc = doc_with(vec![
            Paragraph::new(0, "One."),
            Paragraph::new(7, "Too deep."),
            Paragraph::new(9, "Way too deep."),
            Paragraph::new(6, "Fine."),
        ]);
        assert_eq!(count(&doc, "TNQ-BODY-003"), 2);
        apply_fix(&mut doc, &FixAction::OutdentOverDepth);
        assert!(doc.paragraphs.iter().all(|p| p.depth <= 6));
        assert_eq!(count(&doc, "TNQ-BODY-003"), 0);
    }

    fn official(last: &str) -> MfrDocument {
        let mut doc = doc_with(vec![Paragraph::new(0, "First."), Paragraph::new(0, last)]);
        doc.kind = DocumentKind::OfficialMemo;
        doc
    }

    #[test]
    fn body_004_missing_contact_info_in_official_memo() {
        let mut doc = official("Thank you for your support.");
        let metrics = compute_layout_metrics(&doc);
        let d = lint_document(&doc, &metrics);
        let hit = d.iter().find(|d| d.rule_id == "TNQ-BODY-004").unwrap();
        assert_eq!(hit.severity, Severity::Info);
        assert_eq!(hit.fix, Some(FixAction::InsertContactTemplate));

        apply_fix(&mut doc, &FixAction::InsertContactTemplate);
        assert_eq!(doc.paragraphs.len(), 3);
        assert!(doc.paragraphs[2].text.contains("DSN XXX-XXXX"));
        assert_eq!(count(&doc, "TNQ-BODY-004"), 0);
    }

    #[test]
    fn body_004_accepts_phone_or_email_and_skips_mfrs() {
        for ok in [
            "Contact SSgt Doe at DSN 555-1234.",
            "Call 555-1234 anytime.",
            "Call (334) 555-1234.",
            "Email john.doe@us.af.mil.",
        ] {
            assert_eq!(count(&official(ok), "TNQ-BODY-004"), 0, "{ok}");
        }
        assert_eq!(count(&official("Room 5551234 is open."), "TNQ-BODY-004"), 1);
        let mut mfr = official("No contact info here.");
        mfr.kind = DocumentKind::MfrSeparatePage;
        assert_eq!(count(&mfr, "TNQ-BODY-004"), 0);
        let mut in_turn = official("No contact info here.");
        in_turn.kind = DocumentKind::InTurnMemo;
        assert_eq!(count(&in_turn, "TNQ-BODY-004"), 1);
    }

    #[test]
    fn body_004_fix_fills_empty_last_paragraph_and_uses_signer() {
        let mut doc = official("");
        doc.signature = Some(SignatureBlock {
            name_line: "JANE Q. PUBLIC, Colonel, USAF".into(),
            title_or_office_line: "Commander".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        apply_fix(&mut doc, &FixAction::InsertContactTemplate);
        assert_eq!(doc.paragraphs.len(), 2);
        assert_eq!(
            doc.paragraphs[1].text,
            "If you have any questions, please contact Colonel Jane Q. Public at DSN XXX-XXXX or email@us.af.mil."
        );
    }

    // ---- AFH 33-337 compliance-fix regressions ------------------------------------

    #[test]
    fn body_004_cites_page_169() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.kind = mfr_core::DocumentKind::OfficialMemo;
        doc.paragraphs = vec![Paragraph::new(0, "No contact here.")];
        let d = lint_document(&doc, &compute_layout_metrics(&doc));
        let hit = d.iter().find(|d| d.rule_id == "TNQ-BODY-004").unwrap();
        assert_eq!(hit.reference, "AFH 33-337, p. 169");
    }

    #[test]
    fn numbering_rules_cover_indorsements() {
        let mut doc = MfrDocument::new_mfr("Clean Subject");
        doc.kind = mfr_core::DocumentKind::IndorsementMemo;
        doc.paragraphs = vec![Paragraph::new(0, "Contact DSN 555-1234.")];
        let ind = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        ind.paragraphs = vec![Paragraph::new(0, "1. Concur.")];
        assert_eq!(count(&doc, "TNQ-BODY-001"), 1);
        apply_fix(&mut doc, &FixAction::UnnumberSingleParagraph);
        assert_eq!(doc.indorsements[0].paragraphs[0].text, "Concur.");
        assert_eq!(count(&doc, "TNQ-BODY-001"), 0);

        doc.indorsements[0].paragraphs = vec![
            Paragraph::new(0, "One."),
            Paragraph::new(1, "Lonely a."),
            Paragraph::new(0, "Two."),
            Paragraph::new(9, "Too deep."),
        ];
        assert!(count(&doc, "TNQ-BODY-002") >= 1);
        assert_eq!(count(&doc, "TNQ-BODY-003"), 1);
        apply_fix(&mut doc, &FixAction::OutdentOverDepth);
        assert_eq!(doc.indorsements[0].paragraphs[3].depth, MAX_DEPTH);
        assert_eq!(count(&doc, "TNQ-BODY-003"), 0);
    }
}
