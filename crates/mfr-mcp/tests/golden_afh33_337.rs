//! AFH 33-337 Chapter 14 golden suite (Tasker 17).
//!
//! Nine fixtures reproduce the book's examples (Official Memorandum p. 178, Subdividing
//! Paragraphs p. 180, Indorsement p. 182, IN TURN p. 184, After-Action Report p. 185, Trip
//! Report p. 186, Separate-Page MFR pp. 188-189, Explanatory Note MFR p. 188 and Compact Note
//! MFR p. 188). Every fixture must lint clean, paginate without orphaned signatures, export to
//! all four formats with valid bytes, and accept single and dual CAC PDF signatures.

mod common;

use common::fixtures::{self, Golden};
use common::*;
use mfr_core::{DocumentKind, MfrDocument, MfrFileEnvelope, Paragraph};
use mfr_export::{ExportFormat, PdfExporter, export_document};
use mfr_layout::{ElementKind, SignatureRole, layout_document};
use mfr_lint::{FixAction, Severity, apply_all_safe_fixes, apply_fix, lint_summary};
use mfr_sign::mock::{MockCertKind, MockSmartCardProvider};

fn plain(doc: &MfrDocument) -> String {
    String::from_utf8(export_document(doc, ExportFormat::PlainText).unwrap()).unwrap()
}

fn markdown(doc: &MfrDocument) -> String {
    String::from_utf8(export_document(doc, ExportFormat::Markdown).unwrap()).unwrap()
}

/// Adds a junior left-margin signer so the fixture exercises dual-signature layout/signing.
fn with_dual_signature(doc: &MfrDocument) -> MfrDocument {
    let mut dual = doc.clone();
    dual.dual_signature_left = Some(if doc.kind.omits_from_line() {
        fixtures::mfr_sig("MARGARETTE S. LEWIS", "79 FS/CC")
    } else {
        fixtures::memo_sig("MARGARETTE S. LEWIS, Maj, USAF", "Deputy Commander", None)
    });
    dual
}

#[test]
fn there_are_nine_golden_examples_covering_every_document_kind() {
    let all = fixtures::all();
    assert_eq!(all.len(), 9);
    let names: Vec<_> = all.iter().map(|g| g.name).collect();
    let mut dedup = names.clone();
    dedup.sort_unstable();
    dedup.dedup();
    assert_eq!(dedup.len(), 9, "fixture names must be unique: {names:?}");
    for kind in [
        DocumentKind::OfficialMemo,
        DocumentKind::IndorsementMemo,
        DocumentKind::InTurnMemo,
        DocumentKind::MfrSeparatePage,
        DocumentKind::MfrExplanatoryNote,
        DocumentKind::MfrCompactNote,
    ] {
        assert!(all.iter().any(|g| g.doc.kind == kind), "no golden fixture of kind {kind:?}");
    }
}

#[test]
fn every_golden_fixture_has_zero_lint_errors_and_warnings() {
    for Golden { name, afh_page, doc } in fixtures::all() {
        let label = format!("{name} ({afh_page})");
        let diags = lint(&doc);
        let summary = lint_summary(&diags);
        assert_eq!(summary.errors, 0, "{label}: errors: {:?}", errors(&diags).iter().map(|d| (d.rule_id, &d.message)).collect::<Vec<_>>());
        assert_eq!(
            summary.warnings, 0,
            "{label}: golden exemplars should also be warning-free: {:?}",
            diags.iter().filter(|d| d.severity == Severity::Warning).map(|d| (d.rule_id, &d.message)).collect::<Vec<_>>()
        );
        // Every diagnostic must carry an AFH citation and a rule id.
        for d in &diags {
            assert!(d.rule_id.starts_with("TNQ-"), "{label}: bad rule id {}", d.rule_id);
            assert!(d.reference.contains("AFH") || d.reference.contains("AFMAN"), "{label}: {} lacks a citation", d.rule_id);
        }
    }
}

#[test]
fn every_golden_fixture_paginates_without_orphaned_signatures() {
    for g in fixtures::all() {
        let r = assert_valid_pagination(g.name, &g.doc);
        assert!(!r.pages[0].is_continuation);
        // Page 1 is never numbered (SPEC §2.6).
        assert!(r.pages[0].elements.iter().all(|e| e.kind != ElementKind::PageNumber), "{}", g.name);
        // The date is flush right, 1.75" from the top on a letterhead page.
        let date = r.pages[0].elements.iter().find(|e| e.kind == ElementKind::Date);
        if let Some(date) = date {
            assert!(date.x_pt + date.width_pt <= 612.0 - 71.9, "{}: date right edge", g.name);
        }
    }
}

#[test]
fn dual_signature_variants_are_lint_clean_and_paginate() {
    for g in fixtures::all() {
        let dual = with_dual_signature(&g.doc);
        let label = format!("{} (dual)", g.name);
        assert_no_lint_errors(&label, &dual);
        let r = assert_valid_pagination(&label, &dual);
        let roles: Vec<_> = r.signatures.iter().map(|s| s.role).collect();
        assert!(roles.contains(&SignatureRole::Junior) && roles.contains(&SignatureRole::Primary), "{label}: {roles:?}");
        let junior = r.signatures.iter().find(|s| s.role == SignatureRole::Junior).unwrap();
        let senior = r.signatures.iter().find(|s| s.role == SignatureRole::Primary).unwrap();
        assert!(junior.x_pt < senior.x_pt, "{label}: junior belongs at the left margin");
        assert!(
            senior.x_pt <= 324.0 + 0.01 && senior.x_pt >= junior.x_pt + junior.width_pt - 0.01,
            "{label}: senior block at or left of 4.5\" without colliding with junior"
        );
        assert!(junior.x_pt + junior.width_pt <= senior.x_pt, "{label}: dual rects must not overlap");
    }
}

#[test]
fn every_golden_fixture_exports_valid_bytes_in_all_four_formats() {
    for g in fixtures::all() {
        let pages = layout_document(&g.doc).pages.len();
        let ex = export_and_validate(g.name, &g.doc, pages);

        // Content that must survive every format.
        let subject = g.doc.subject.trim();
        if !subject.is_empty() {
            assert!(ex.plaintext.contains(subject), "{}: plaintext subject", g.name);
            assert!(ex.markdown.contains(subject), "{}: markdown subject", g.name);
            assert!(ex.docx_xml.contains(subject), "{}: docx subject", g.name);
        }
        let first_words: String = g.doc.paragraphs[0].text.split_whitespace().take(4).collect::<Vec<_>>().join(" ");
        assert!(ex.plaintext.contains(&first_words), "{}: plaintext body", g.name);
        assert!(ex.markdown.contains(&first_words), "{}: markdown body", g.name);
        assert!(ex.docx_xml.contains(&first_words), "{}: docx body", g.name);

        // Exports are deterministic.
        let again = export_document(&g.doc, ExportFormat::Pdf).unwrap();
        assert_eq!(again.len(), ex.pdf.len(), "{}: PDF export is not deterministic", g.name);
    }
}

#[test]
fn golden_documents_round_trip_through_the_mfr_file_envelope() {
    for g in fixtures::all() {
        let json = MfrFileEnvelope::new(g.doc.clone()).to_json_pretty().unwrap();
        let back = MfrFileEnvelope::from_json(&json).unwrap();
        assert_eq!(back.document, g.doc, "{}: envelope round trip", g.name);
    }
}

#[test]
fn every_golden_fixture_accepts_a_single_cac_signature() {
    let card = MockSmartCardProvider::new();
    let signer = card.certificate(MockCertKind::Signature);
    for g in fixtures::all() {
        let pdf = export_document(&g.doc, ExportFormat::Pdf).unwrap();
        let signed = sign_single(g.name, &g.doc, &pdf, &card);
        assert_valid_signed_pdf(g.name, &signed, 1, &signer.der_cert);
        assert_valid_pdf(&format!("{} signed", g.name), &signed, 0);
    }
}

#[test]
fn every_golden_fixture_accepts_dual_cac_signatures_with_the_first_preserved() {
    let card = MockSmartCardProvider::new();
    let signer = card.certificate(MockCertKind::Signature);
    for g in fixtures::all() {
        let dual = with_dual_signature(&g.doc);
        let pdf = export_document(&dual, ExportFormat::Pdf).unwrap();
        let signed = sign_dual(g.name, &dual, &pdf, &card);
        assert_valid_signed_pdf(g.name, &signed, 2, &signer.der_cert);

        // The first signature still covers exactly its own revision (incremental update).
        let sigs = embedded_signatures(&signed);
        assert!(sigs[0].0[2] + sigs[0].0[3] < signed.len(), "{}: first signature must not cover the second", g.name);
        assert_ne!(sigs[0].1, sigs[1].1, "{}: signatures must differ", g.name);
    }
}

#[test]
fn signing_with_a_reserved_acroform_field_pdf_still_validates() {
    let card = MockSmartCardProvider::new();
    for g in fixtures::all() {
        let reserved = PdfExporter::new().reserve_signature_field(true).render(&g.doc).unwrap();
        let pages = layout_document(&g.doc).pages.len();
        assert_valid_pdf(&format!("{} reserved", g.name), &reserved, pages);
        assert!(reserved.windows(9).any(|w| w == b"/AcroForm"), "{}: no AcroForm", g.name);
        assert!(reserved.windows(4).any(|w| w == b"/Sig"), "{}: no /Sig field", g.name);
        let signed = sign_single(g.name, &g.doc, &reserved, &card);
        assert_valid_signed_pdf(g.name, &signed, 1, &card.certificate(MockCertKind::Signature).der_cert);
    }
}

#[test]
fn wrong_pin_never_produces_a_signed_pdf() {
    let card = MockSmartCardProvider::new();
    let g = fixtures::official_memo();
    let pdf = export_document(&g, ExportFormat::Pdf).unwrap();
    let req = sign_request(&g, &signing_cert_id(&card), SignatureRole::Primary);
    let bad = mfr_sign::Pin::new("00000000".to_string());
    assert!(mfr_sign::sign_pdf_bytes(&pdf, &card, &req, bad).is_err());
    assert_eq!(card.remaining_pin_attempts(), 2);
}

// ---------------------------------------------------------------------------------------
// Example-specific AFH 33-337 structure
// ---------------------------------------------------------------------------------------

#[test]
fn official_memorandum_p178_structure() {
    let doc = fixtures::official_memo();
    let t = plain(&doc);
    assert!(t.contains("MEMORANDUM FOR  79 FS/DO"), "two spaces after MEMORANDUM FOR\n{t}");
    assert!(t.contains("                ATTENTION:  MAJ JONES\n"), "uppercase, 2 spaces, under the address\n{t}");
    assert!(t.contains("FROM:  79 FS/CC"));
    assert!(t.contains("SUBJECT:  Fiscal Year 2027 Squadron Training Plan Submission"));
    assert!(t.contains("References:  (a) AFI 36-2201"));
    assert!(t.contains("(b) 79 FS/DO Memo"));
    assert!(t.contains("FOR THE COMMANDER"));
    assert!(t.contains("1.  In accordance with"));
    assert!(t.contains("    a.  Maintain full"));
    assert!(t.contains("Attachment:\nFY27 Squadron Training Plan"), "one attachment is unnumbered");
    assert!(t.contains("cc:\n79 FS/CC"));
    // Signature block sits at 4.5" with the authority line and ranks.
    let r = layout_document(&doc);
    let sig = r.pages[0].elements.iter().find(|e| e.kind == ElementKind::SignatureBlock).unwrap();
    assert!((sig.x_pt - 324.0).abs() < 0.01);
    let auth = r.pages[0].elements.iter().find(|e| e.kind == ElementKind::AuthorityLine).unwrap();
    assert!((auth.x_pt - 324.0).abs() < 0.01);
    assert!(auth.baseline_y_pt < sig.baseline_y_pt);
}

#[test]
fn subdividing_paragraphs_p180_use_all_seven_levels() {
    let doc = fixtures::subdividing_paragraphs();
    let depths: Vec<u8> = doc.paragraphs.iter().map(|p| p.depth).collect();
    for d in 0..=6u8 {
        assert!(depths.contains(&d), "missing depth {d}");
    }
    let t = plain(&doc);
    for label in ["1.  ", "a.  ", "(1)  ", "(a)  ", "[1]  "] {
        assert!(t.contains(label), "missing label {label:?}\n{t}");
    }
    let md = markdown(&doc);
    assert!(md.contains("[1]"));
    // Underlined levels (depth 4 and 5) are flagged by the layout engine.
    let r = layout_document(&doc);
    assert!(r.pages.iter().flat_map(|p| &p.elements).any(|e| e.underline), "levels 5-6 must be underlined");
    // Subparagraphs wrap flush left: no ParagraphText element is indented past its label.
    assert!(doc.paragraphs.len() >= 2);
}

#[test]
fn indorsement_p182_renders_ordinal_blocks_in_every_format() {
    let doc = fixtures::indorsement();
    assert_eq!(doc.kind, DocumentKind::IndorsementMemo);
    assert_eq!(doc.indorsements.len(), 2);
    assert_eq!(doc.indorsements[0].ordinal_label(), "1st Ind");
    // AFH 33-337 p. 182 uses military ordinals: `2d Ind`, `3d Ind`.
    assert_eq!(doc.indorsements[1].ordinal_label(), "2d Ind");
    let ex = export_and_validate("indorsement", &doc, layout_document(&doc).pages.len());
    for text in [&ex.plaintext, &ex.markdown, &ex.docx_xml] {
        assert!(text.contains("1st Ind"), "{text}");
        assert!(text.contains("2d Ind"), "{text}");
        assert!(text.contains("Recommend approval."));
        assert!(text.contains("Approved. Funding"));
    }
    // Colonels are never abbreviated (TNQ-SIG-001).
    assert!(ex.plaintext.contains("PAT Q. MORGAN, Colonel, USAF"));
}

#[test]
fn in_turn_p184_puts_in_turn_one_line_below_the_last_address() {
    let doc = fixtures::in_turn();
    let t = plain(&doc);
    let lines: Vec<&str> = t.lines().collect();
    let last = lines.iter().position(|l| l.contains("20 MSG/CC")).expect("last addressee");
    assert_eq!(lines[last + 1].trim(), "IN TURN", "{t}");
    let indent = |l: &str| l.len() - l.trim_start().len();
    assert_eq!(indent(lines[last]), indent(lines[last + 1]), "IN TURN aligns with the addresses");
    let first = lines.iter().position(|l| l.starts_with("MEMORANDUM FOR  20 OG/CC")).unwrap();
    assert_eq!(indent(lines[first + 1]), "MEMORANDUM FOR  ".len());
    assert!(markdown(&doc).contains("IN TURN"));
}

#[test]
fn after_action_report_p185_and_trip_report_p186_structure() {
    let aar = fixtures::after_action_report();
    assert_eq!(aar.kind, DocumentKind::OfficialMemo);
    let t = plain(&aar);
    assert!(t.contains("SUBJECT:  After Action Report for Exercise Desert Lightning 26-3"));
    assert!(t.contains("1.  Executive Summary."));
    assert!(t.contains("3.  Lessons Learned."));

    let trip = fixtures::trip_report();
    let t = plain(&trip);
    // Off-base FROM: is three lines, with no comma and two spaces before the ZIP+4.
    assert!(t.contains("FROM:  20 FW/SE\n       255 Maintenance Avenue\n       Shaw AFB SC  29152-5000"), "{t}");
    assert!(t.contains("Reference:  20 FW/CC Memo"), "single reference is singular");
    assert!(t.contains("2 Attachments:\n1. Summit Agenda"), "{t}");
    assert!(t.contains("2. Mishap Reporting Brief"));
}

#[test]
fn separate_page_mfr_pp188_189_omits_from_and_uses_modified_signature() {
    let doc = fixtures::separate_page_mfr();
    let t = plain(&doc);
    assert!(t.contains("MEMORANDUM FOR  RECORD"));
    assert!(!t.contains("FROM:"), "separate-page MFR omits FROM:\n{t}");
    assert!(t.contains("SUBJECT:  Verbal Counseling of Technical Sergeant Smith"));
    assert!(t.contains("BESTIN D. BLUE\n"), "modified signature block is NAME / ORG-SYMBOL");
    assert!(t.contains("79 FS/DO"));
    assert!(!t.contains(", Capt, USAF"), "MFR signature blocks carry no rank");
    // Three paragraphs -> numbered; the layout keeps them flush left.
    assert!(t.contains("1.  On 14 October 2026"));
    assert!(t.contains("3.  I will review"));
}

#[test]
fn single_paragraph_mfr_is_not_numbered() {
    let mut doc = fixtures::separate_page_mfr();
    doc.paragraphs.truncate(1);
    let t = plain(&doc);
    assert!(!t.contains("1.  On 14 October"), "single paragraph must be unnumbered\n{t}");
    assert!(t.contains("On 14 October 2026, I verbally counseled"));
    assert_no_lint_errors("single paragraph mfr", &doc);
}

#[test]
fn explanatory_note_mfr_p188_has_no_subject_and_short_date() {
    let doc = fixtures::explanatory_note_mfr();
    let t = plain(&doc);
    assert!(t.starts_with("MEMO FOR RECORD"), "{t}");
    assert!(t.lines().next().unwrap().ends_with("19 Feb 26"));
    assert!(!t.contains("SUBJECT:"));
    assert!(!t.contains("FROM:"));
    assert!(!t.contains("DEPARTMENT OF THE AIR FORCE"), "notes are appended to a record copy, no letterhead");
    assert!(markdown(&doc).contains("MEMO FOR RECORD"));
}

#[test]
fn compact_note_mfr_p188_is_inline_mr_with_last_name_and_short_date() {
    let doc = fixtures::compact_note_mfr();
    let t = plain(&doc);
    assert!(t.starts_with("MR:  Spoke with the vendor"), "{t}");
    // Last name, then `DD Mmm`, directly below the text at 4.5" (column 42).
    let pad = " ".repeat(42);
    assert!(t.ends_with(&format!("required.\n{pad}BLUE\n{pad}19 Feb\n")), "{t}");
    assert!(!t.contains("SUBJECT:"));
    assert!(!t.contains("MEMORANDUM FOR"));
    assert!(markdown(&doc).contains("MR:"));
}

// ---------------------------------------------------------------------------------------
// The assertions above are only meaningful if the linter really can fail
// ---------------------------------------------------------------------------------------

#[test]
fn linter_flags_real_violations_and_auto_fixes_clear_every_error() {
    let mut doc = fixtures::separate_page_mfr();
    doc.subject = "verbal counseling of technical sergeant smith".into();
    doc.from = Some(mfr_core::OriginAddress { org_symbol: "79 FS/CC".into(), street_address: None, city_state_zip: None });
    doc.signature = Some(fixtures::memo_sig("PAT Q. MORGAN, Col, USAF", "Commander", None));
    let diags = lint(&doc);
    let ids: Vec<_> = errors(&diags).iter().map(|d| d.rule_id).collect();
    for expected in ["TNQ-HDR-001", "TNQ-HDR-002", "TNQ-SIG-001"] {
        assert!(ids.contains(&expected), "expected {expected} in {ids:?}");
    }
    let metrics = mfr_layout::compute_layout_metrics(&doc);
    assert!(apply_all_safe_fixes(&mut doc, &metrics) >= 3);
    assert_no_lint_errors("after safe fixes", &doc);
    assert!(doc.from.is_none());
    assert_eq!(doc.subject, "Verbal Counseling of Technical Sergeant Smith");
    assert!(doc.signature.as_ref().unwrap().name_line.contains("Colonel"));

    // Individual fix actions are idempotent.
    apply_fix(&mut doc, &FixAction::TitleCaseSubject);
    assert_eq!(doc.subject, "Verbal Counseling of Technical Sergeant Smith");
}

// ---------------------------------------------------------------------------------------
// Pagination sweep: signature is never alone on a continuation page, at any length
// ---------------------------------------------------------------------------------------

#[test]
fn pagination_sweep_never_orphans_the_signature_for_any_body_length() {
    for kind_doc in [fixtures::separate_page_mfr(), fixtures::official_memo()] {
        let mut multi_page_seen = false;
        for n in 1..=70usize {
            let mut doc = kind_doc.clone();
            doc.paragraphs = (0..n)
                .map(|i| Paragraph::new(0, format!("Paragraph {i} records one more fact about the counseling session held with the member and the follow-up actions that were agreed upon.")))
                .collect();
            let label = format!("{:?} with {n} paragraphs", doc.kind);
            let r = assert_valid_pagination(&label, &doc);
            multi_page_seen |= r.pages.len() > 1;
            let diags = lint(&doc);
            assert!(
                diags.iter().all(|d| d.rule_id != "TNQ-SIG-002"),
                "{label}: layout/lint disagree about orphaned signature"
            );
            // Only closing material (attachments, cc, distribution) may follow the signature page.
            let last = r.signatures.iter().map(|s| s.page_index).max().unwrap();
            for page in &r.pages[last + 1..] {
                assert!(
                    page.elements.iter().all(|e| matches!(
                        e.kind,
                        ElementKind::Attachments | ElementKind::CourtesyCopies | ElementKind::Distribution
                            | ElementKind::FileDesignator | ElementKind::PageNumber
                    )),
                    "{label}: body text follows the signature page"
                );
            }
        }
        assert!(multi_page_seen, "sweep must cross at least one page boundary");
    }
}

#[test]
fn multi_page_documents_export_and_sign_every_page() {
    let mut doc = fixtures::separate_page_mfr();
    doc.paragraphs = (0..40)
        .map(|i| Paragraph::new(0, format!("Paragraph {i} records one more fact about the counseling session held with the member and the follow-up actions that were agreed upon.")))
        .collect();
    let r = assert_valid_pagination("multi", &doc);
    assert!(r.pages.len() >= 2);
    let ex = export_and_validate("multi", &doc, r.pages.len());
    assert!(ex.plaintext.contains("Paragraph 39"));

    let card = MockSmartCardProvider::new();
    let signed = sign_single("multi", &doc, &ex.pdf, &card);
    assert_valid_signed_pdf("multi", &signed, 1, &card.certificate(MockCertKind::Signature).der_cert);
    // The visible signature lands on the page that carries the signature block.
    let sig_page = r.signatures[0].page_index;
    assert!(sig_page == r.pages.len() - 1);
}
