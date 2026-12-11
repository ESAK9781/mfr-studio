use super::*;
use mfr_core::{AttachmentItem, OriginAddress, Paragraph};

const EPS: f32 = 0.01;

fn approx(a: f32, b: f32) -> bool {
    (a - b).abs() < EPS
}

const SENTENCE: &str = "This sentence is written to occupy a realistic amount of horizontal space on the page.";

/// A paragraph of roughly `lines` wrapped lines at 12 pt / 1" margins.
fn text_of_lines(lines: usize) -> String {
    let mut s = String::new();
    while wrap_text(&s, 468.0, 468.0, 12.0).len() < lines || s.is_empty() {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(SENTENCE);
    }
    s
}

fn signature(name: &str) -> SignatureBlock {
    SignatureBlock {
        name_line: name.to_string(),
        title_or_office_line: "20 FW/CC".to_string(),
        organization_line: None,
        electronic_signed_stamp: false,
        person_id: None,
    }
}

fn doc_with(paragraphs: Vec<Paragraph>) -> MfrDocument {
    let mut doc = MfrDocument::new_mfr("Layout Engine Test");
    doc.paragraphs = paragraphs;
    doc.signature = Some(signature("JOHN A. DOE"));
    doc
}

fn elements(r: &RenderedDocument, kind: ElementKind) -> Vec<(usize, &RenderedElement)> {
    r.pages
        .iter()
        .flat_map(|p| p.elements.iter().map(move |e| (p.index, e)))
        .filter(|(_, e)| e.kind == kind)
        .collect()
}

fn first(r: &RenderedDocument, kind: ElementKind) -> &RenderedElement {
    elements(r, kind)
        .first()
        .map(|(_, e)| *e)
        .unwrap_or_else(|| panic!("missing {kind:?}"))
}

// ---------------------------------------------------------------------------------------

#[test]
fn short_memo_uses_wider_margins() {
    let doc = MfrDocument::new_mfr("Short Test");
    let metrics = compute_layout_metrics(&doc);
    assert_eq!(metrics.margins.left_pt, 1.5 * INCH_PT);
    assert_eq!(metrics.page_count, 1);
    assert_eq!(metrics.font_size_pt, 12.0);
    assert_eq!(metrics.signature_x_pt, 4.5 * INCH_PT);
}

#[test]
fn dynamic_margin_tiers_and_strict_override() {
    let mut doc = doc_with(vec![Paragraph::new(0, text_of_lines(5))]);
    assert_eq!(compute_layout_metrics(&doc).margins.left_pt, 1.5 * INCH_PT);

    doc.paragraphs = vec![Paragraph::new(0, text_of_lines(15))];
    let m = compute_layout_metrics(&doc);
    assert!((10..20).contains(&m.estimated_body_lines));
    assert_eq!(m.margins.left_pt, 1.25 * INCH_PT);
    assert_eq!(m.margins.right_pt, 1.25 * INCH_PT);

    doc.paragraphs = vec![Paragraph::new(0, text_of_lines(25))];
    assert_eq!(compute_layout_metrics(&doc).margins.left_pt, 1.0 * INCH_PT);

    doc.paragraphs = vec![Paragraph::new(0, "Tiny.")];
    doc.auto_margins = false;
    let m = compute_layout_metrics(&doc);
    assert_eq!(m.margins, PageMargins::standard());
    assert_eq!(m.margins.bottom_pt, INCH_PT);
}

#[test]
fn letterhead_on_first_page_only() {
    let doc = doc_with(vec![Paragraph::new(0, text_of_lines(80))]);
    let r = layout_document(&doc);
    assert!(r.pages.len() >= 2);

    let dept = first(&r, ElementKind::LetterheadDepartment);
    let org = first(&r, ElementKind::LetterheadOrganization);
    assert!(approx(dept.y_pt, 0.625 * INCH_PT));
    assert_eq!(dept.font_size_pt, 12.0);
    assert_eq!(dept.font, FontFace::CopperplateGothicBold);
    assert_eq!(dept.align, TextAlign::Center);
    assert!(approx(dept.x_pt + dept.width_pt / 2.0, LETTER_WIDTH_PT / 2.0));
    assert!(approx(org.y_pt, dept.y_pt + 12.0 + 3.0));
    assert_eq!(org.font_size_pt, 10.5);
    assert_eq!(r.pages[0].seal, Some(SEAL_RECT));
    assert_eq!(r.pages[0].unit_seal, None, "no unit seal unless one is configured");

    let mut with_unit = doc.clone();
    with_unit.letterhead.unit_seal_path = Some("/seals/unit.png".into());
    let r2 = layout_document(&with_unit);
    assert_eq!(r2.pages[0].unit_seal, Some(UNIT_SEAL_RECT));
    assert_eq!(r2.pages[0].seal, Some(SEAL_RECT));
    // Right-hand seal mirrors the left one and never touches the centered letterhead lines.
    assert!(approx(UNIT_SEAL_RECT.x_pt + UNIT_SEAL_RECT.width_pt, LETTER_WIDTH_PT - 0.5 * INCH_PT));
    assert!(dept.x_pt + dept.width_pt < UNIT_SEAL_RECT.x_pt);
    assert!(SEAL_RECT.x_pt + SEAL_RECT.width_pt < dept.x_pt);
    // Unit seal is independent of the DAF seal toggle.
    with_unit.letterhead.show_seal = false;
    let r3 = layout_document(&with_unit);
    assert!(r3.pages[0].seal.is_none() && r3.pages[0].unit_seal.is_some());

    for page in &r.pages[1..] {
        assert!(page.is_continuation);
        assert!(page.seal.is_none() && page.unit_seal.is_none());
        assert!(page.elements.iter().all(|e| !matches!(
            e.kind,
            ElementKind::LetterheadDepartment | ElementKind::LetterheadOrganization
        )));
    }

    let mut plain = doc.clone();
    plain.letterhead.mode = LetterheadMode::PlainBond;
    let r = layout_document(&plain);
    assert!(elements(&r, ElementKind::LetterheadDepartment).is_empty());
    assert!(r.pages[0].seal.is_none());
    let mut plain_unit = plain.clone();
    plain_unit.letterhead.unit_seal_path = Some("/seals/unit.png".into());
    assert!(layout_document(&plain_unit).pages[0].unit_seal.is_none());
    // Date position is unaffected by letterhead mode.
    assert!(approx(first(&r, ElementKind::Date).y_pt, 1.75 * INCH_PT));
}

#[test]
fn date_flush_right_at_one_and_three_quarter_inches() {
    let mut doc = doc_with(vec![Paragraph::new(0, text_of_lines(25))]);
    doc.auto_margins = false;
    let r = layout_document(&doc);
    let date = first(&r, ElementKind::Date);
    assert!(approx(date.y_pt, 1.75 * INCH_PT));
    assert!(approx(date.x_pt + date.width_pt, LETTER_WIDTH_PT - INCH_PT));
    assert_eq!(date.align, TextAlign::Right);
    assert_eq!(date.text, doc.formatted_date());
}

#[test]
fn heading_lines_follow_afh_spacing() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.memorandum_for = vec!["20 OG/CC".into(), "20 MXG/CC".into()];
    doc.from = Some(OriginAddress {
        org_symbol: "20 FW/CC".into(),
        street_address: None,
        city_state_zip: None,
    });
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let date = first(&r, ElementKind::Date);
    let memo = elements(&r, ElementKind::MemorandumFor);
    // Label, first address, second address aligned under the first.
    assert_eq!(memo[0].1.text, "MEMORANDUM FOR  ");
    assert!(approx(memo[0].1.y_pt, date.y_pt + 2.0 * lh));
    assert!(approx(memo[2].1.x_pt, memo[1].1.x_pt));
    assert!(approx(memo[2].1.y_pt, memo[1].1.y_pt + lh));
    let from = first(&r, ElementKind::From);
    assert!(approx(from.y_pt, memo[2].1.y_pt + 2.0 * lh));
    let subject = first(&r, ElementKind::Subject);
    assert_eq!(subject.text, "SUBJECT:  ");
    assert!(approx(subject.y_pt, from.y_pt + 2.0 * lh));
    let body = first(&r, ElementKind::ParagraphText);
    assert!(approx(body.y_pt, subject.y_pt + 2.0 * lh));

    // MFRs omit FROM:.
    doc.kind = DocumentKind::MfrSeparatePage;
    let r = layout_document(&doc);
    assert!(elements(&r, ElementKind::From).is_empty());
}

#[test]
fn subject_continuation_aligns_under_title() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.subject = "Very Long Subject ".repeat(12);
    let r = layout_document(&doc);
    let subj = elements(&r, ElementKind::Subject);
    assert!(subj.len() >= 3);
    assert!(approx(subj[1].1.x_pt, subj[0].1.x_pt + subj[0].1.width_pt));
    assert!(approx(subj[2].1.x_pt, subj[1].1.x_pt));
}

#[test]
fn single_paragraph_is_unnumbered_and_flush_left() {
    let doc = doc_with(vec![Paragraph::new(0, text_of_lines(3))]);
    let r = layout_document(&doc);
    assert!(elements(&r, ElementKind::ParagraphLabel).is_empty());
    for (_, e) in elements(&r, ElementKind::ParagraphText) {
        assert!(approx(e.x_pt, r.metrics.margins.left_pt));
    }
}

#[test]
fn seven_level_labels_align_and_continuations_wrap_flush_left() {
    let long = text_of_lines(3);
    let paras: Vec<Paragraph> = (0..7).map(|d| Paragraph::new(d, long.clone())).collect();
    let mut doc = doc_with(paras);
    doc.auto_margins = false;
    let r = layout_document(&doc);
    let left = r.metrics.margins.left_pt;

    let labels = elements(&r, ElementKind::ParagraphLabel);
    let texts: Vec<&str> = labels.iter().map(|(_, e)| e.text.as_str()).collect();
    assert_eq!(texts, ["1.", "a.", "(1)", "(a)", "1", "a", "[1]"]);
    let underlined: Vec<bool> = labels.iter().map(|(_, e)| e.underline).collect();
    assert_eq!(underlined, [false, false, false, false, true, true, false]);
    assert!(approx(labels[0].1.x_pt, left));

    let body = elements(&r, ElementKind::ParagraphText);
    // First text line of each paragraph sits on the same row as its label.
    let firsts: Vec<&RenderedElement> = labels
        .iter()
        .map(|(_, l)| {
            body.iter()
                .find(|(_, t)| approx(t.y_pt, l.y_pt))
                .expect("text on label row")
                .1
        })
        .collect();
    for d in 0..7 {
        let label = labels[d].1;
        let sep = text_width_pt("  ", 12.0);
        assert!(approx(firsts[d].x_pt, label.x_pt + label.width_pt + sep));
        if d > 0 {
            // Label aligns under the first character of the parent's text.
            assert!(approx(label.x_pt, firsts[d - 1].x_pt));
        }
    }
    // Every line other than a paragraph's first line is flush left.
    let first_rows: Vec<f32> = labels.iter().map(|(_, l)| l.y_pt).collect();
    let continuations: Vec<_> = body
        .iter()
        .filter(|(_, t)| !first_rows.iter().any(|&y| approx(y, t.y_pt)))
        .collect();
    assert!(continuations.len() >= 7);
    for (_, e) in continuations {
        assert!(approx(e.x_pt, left));
    }
    // Nothing runs past the right margin.
    let right = LETTER_WIDTH_PT - r.metrics.margins.right_pt;
    for (_, e) in body {
        assert!(e.x_pt + e.width_pt <= right + EPS);
    }
}

#[test]
fn single_page_has_no_page_number() {
    let doc = doc_with(vec![Paragraph::new(0, "Short.")]);
    let r = layout_document(&doc);
    assert_eq!(r.pages.len(), 1);
    assert!(elements(&r, ElementKind::PageNumber).is_empty());
}

fn multi_page_doc(pages: usize) -> MfrDocument {
    let mut doc = doc_with(
        (0..pages * 12)
            .map(|_| Paragraph::new(0, text_of_lines(3)))
            .collect(),
    );
    doc.auto_fit_font = false;
    doc
}

#[test]
fn continuation_pages_numbered_from_page_two() {
    let doc = multi_page_doc(3);
    let r = layout_document(&doc);
    assert!(r.pages.len() >= 3);
    let lh = r.line_height_pt;
    let nums = elements(&r, ElementKind::PageNumber);
    assert_eq!(nums.len(), r.pages.len() - 1);
    for (page, e) in nums {
        assert!(page >= 1);
        assert_eq!(e.text, (page + 1).to_string());
        assert!(approx(e.y_pt, 0.5 * INCH_PT));
        assert!(approx(
            e.x_pt + e.width_pt,
            LETTER_WIDTH_PT - r.metrics.margins.right_pt
        ));
    }
    for page in &r.pages[1..] {
        let top = page
            .elements
            .iter()
            .filter(|e| e.kind != ElementKind::PageNumber)
            .map(|e| e.y_pt)
            .fold(f32::MAX, f32::min);
        assert!(approx(top, 0.5 * INCH_PT + 4.0 * lh));
    }
    // Nothing crosses the bottom margin.
    for page in &r.pages {
        for e in &page.elements {
            assert!(e.y_pt + lh <= LETTER_HEIGHT_PT - INCH_PT + EPS);
        }
    }
}

#[test]
fn two_page_numbering_is_toggleable() {
    let mut doc = multi_page_doc(2);
    let pages = layout_document(&doc).pages.len();
    let mut n = doc.paragraphs.len();
    while layout_document(&doc).pages.len() != 2 {
        n = if pages > 2 { n - 1 } else { n + 1 };
        doc.paragraphs.truncate(n.min(doc.paragraphs.len()));
        while doc.paragraphs.len() < n {
            doc.paragraphs.push(Paragraph::new(0, text_of_lines(3)));
        }
    }
    doc.show_page_numbers_on_two_page = true;
    assert_eq!(elements(&layout_document(&doc), ElementKind::PageNumber).len(), 1);
    doc.show_page_numbers_on_two_page = false;
    let r = layout_document(&doc);
    assert!(elements(&r, ElementKind::PageNumber).is_empty());
    // Text placement on page 2 is identical either way.
    let top = r.pages[1].elements.iter().map(|e| e.y_pt).fold(f32::MAX, f32::min);
    assert!(approx(top, continuation_text_top(r.line_height_pt)));
}

/// Groups body-text rows by paragraph, keyed by the paragraph's label row order.
fn paragraph_rows_per_page(r: &RenderedDocument) -> Vec<Vec<usize>> {
    // For each paragraph (in order) count rows per page.
    let mut out: Vec<Vec<usize>> = Vec::new();
    for page in &r.pages {
        let mut rows: Vec<(f32, bool)> = page
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::ParagraphText | ElementKind::ParagraphLabel))
            .map(|e| (e.y_pt, e.kind == ElementKind::ParagraphLabel))
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
        rows.dedup_by(|a, b| approx(a.0, b.0));
        let lh = r.line_height_pt;
        let mut prev_y: Option<f32> = None;
        for (y, is_label) in rows {
            let contiguous = prev_y.is_some_and(|p| approx(y, p + lh));
            // A label starts a new paragraph; an unlabeled row at the top of a page continues
            // the previous page's paragraph.
            if is_label || out.is_empty() || (!contiguous && prev_y.is_some()) {
                out.push(vec![0; r.pages.len()]);
            }
            out.last_mut().unwrap()[page.index] += 1;
            prev_y = Some(y);
        }
    }
    out
}

#[test]
fn widow_orphan_rules_hold_across_many_lengths() {
    for n in 8..40 {
        let paras: Vec<Paragraph> = (0..n)
            .map(|i| Paragraph::new(0, text_of_lines(1 + (i * 7) % 6)))
            .collect();
        let mut doc = doc_with(paras);
        doc.auto_fit_font = false;
        let r = layout_document(&doc);
        for counts in paragraph_rows_per_page(&r) {
            let total: usize = counts.iter().sum();
            let pages_used = counts.iter().filter(|&&c| c > 0).count();
            if total < 4 {
                assert_eq!(pages_used, 1, "short paragraph split (n={n}): {counts:?}");
            }
            for &c in &counts {
                assert!(c == 0 || c >= 2 || pages_used == 1, "widow/orphan (n={n}): {counts:?}");
            }
        }
        // Every continuation page carries at least 2 lines of body text.
        for page in &r.pages[1..] {
            let rows = page
                .elements
                .iter()
                .filter(|e| e.kind == ElementKind::ParagraphText)
                .count();
            assert!(rows >= 2, "page {} has {rows} text lines (n={n})", page.index);
        }
    }
}

#[test]
fn signature_never_alone_on_continuation_page() {
    let mut saw_pull = false;
    for n in 10..160 {
        // Alternate uniform and mixed paragraph lengths to hit every break position.
        let paras: Vec<Paragraph> = (0..n / 2)
            .map(|i| Paragraph::new(0, text_of_lines(if n % 2 == 0 { 2 } else { 1 + (i * 5) % 7 })))
            .collect();
        let mut doc = doc_with(paras);
        doc.auto_fit_font = false;
        let r = layout_document(&doc);
        let (sig_page, _) = elements(&r, ElementKind::SignatureBlock)[0];
        if sig_page > 0 {
            let text_rows = r.pages[sig_page]
                .elements
                .iter()
                .filter(|e| e.kind == ElementKind::ParagraphText)
                .count();
            assert!(text_rows >= 2, "signature alone on page {sig_page} (n={n})");
        }
        if r.lines_pulled_for_signature > 0 {
            saw_pull = true;
            assert!(r.metrics.signature_orphaned);
        }
    }
    assert!(saw_pull, "expected at least one layout that needed pull-back");
}

#[test]
fn auto_fit_scales_font_to_avoid_orphaned_signature() {
    let mut found = false;
    for n in 10..120 {
        let paras: Vec<Paragraph> = (0..n).map(|_| Paragraph::new(0, text_of_lines(2))).collect();
        let mut doc = doc_with(paras);
        doc.auto_fit_font = false;
        let fixed = layout_document(&doc);
        if !fixed.metrics.signature_orphaned {
            continue;
        }
        doc.auto_fit_font = true;
        let fitted = layout_document(&doc);
        if fitted.metrics.font_size_pt < 12.0 {
            found = true;
            assert!(!fitted.metrics.signature_orphaned);
            assert!([11.0, 10.0].contains(&fitted.metrics.font_size_pt));
            assert_eq!(fitted.lines_pulled_for_signature, 0);
            assert!(fitted
                .pages
                .iter()
                .flat_map(|p| &p.elements)
                .filter(|e| e.font == FontFace::TimesRoman)
                .all(|e| e.font_size_pt == fitted.metrics.font_size_pt));
        } else {
            // Scaling could not help: falls back to 12 pt with pulled text.
            assert!(fitted.metrics.signature_orphaned);
            assert!(fitted.lines_pulled_for_signature > 0);
        }
    }
    assert!(found, "expected auto-fit to resolve at least one orphan case");
}

#[test]
fn signature_rects_primary_and_junior() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body text."), Paragraph::new(0, "More.")]);
    doc.auto_margins = false;
    doc.dual_signature_left = Some(signature("JANE B. ROE"));
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    assert_eq!(r.signatures.len(), 2);
    let primary = r.signatures.iter().find(|s| s.role == SignatureRole::Primary).unwrap();
    let junior = r.signatures.iter().find(|s| s.role == SignatureRole::Junior).unwrap();
    assert!(approx(primary.x_pt, 4.5 * INCH_PT));
    assert!(approx(junior.x_pt, INCH_PT));
    assert!(approx(primary.y_pt, junior.y_pt));
    assert!(approx(primary.height_pt, 3.0 * lh));
    assert!(junior.x_pt + junior.width_pt < primary.x_pt);

    let name = elements(&r, ElementKind::SignatureBlock)[0].1;
    let jname = elements(&r, ElementKind::JuniorSignatureBlock)[0].1;
    assert_eq!(name.text, "JOHN A. DOE");
    assert_eq!(jname.text, "JANE B. ROE");
    assert!(approx(name.x_pt, 4.5 * INCH_PT));
    assert!(approx(jname.x_pt, INCH_PT));
    assert!(approx(name.y_pt, jname.y_pt));
    assert!(approx(primary.y_pt + primary.height_pt, name.y_pt));
    // Signature on the 5th line below the last line of text.
    let last_text = elements(&r, ElementKind::ParagraphText).last().unwrap().1;
    assert!(approx(name.y_pt, last_text.y_pt + 5.0 * lh));
}

#[test]
fn authority_line_and_signed_stamp_positions() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body text.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.authority_line = Some("FOR THE COMMANDER".into());
    doc.signature.as_mut().unwrap().electronic_signed_stamp = true;
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let text = first(&r, ElementKind::ParagraphText);
    let auth = first(&r, ElementKind::AuthorityLine);
    let stamp = first(&r, ElementKind::SignedStamp);
    let name = first(&r, ElementKind::SignatureBlock);
    assert!(approx(auth.x_pt, 4.5 * INCH_PT));
    assert!(approx(auth.y_pt, text.y_pt + 2.0 * lh));
    assert!(approx(name.y_pt, auth.y_pt + 5.0 * lh));
    assert!(approx(stamp.y_pt, name.y_pt - lh));
    assert!(approx(stamp.x_pt, name.x_pt));
}

#[test]
fn long_signature_lines_wrap_under_third_character() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.auto_margins = false;
    doc.signature.as_mut().unwrap().title_or_office_line =
        "Commander, Extraordinarily Long Organizational Duty Title Wing".into();
    let r = layout_document(&doc);
    let rows = elements(&r, ElementKind::SignatureBlock);
    assert!(rows.len() >= 3);
    let title = rows[1].1;
    let cont = rows[2].1;
    assert!(approx(title.x_pt, 4.5 * INCH_PT));
    assert!(approx(cont.x_pt, title.x_pt + text_width_pt("Co", 12.0)));
}

fn attachment(desc: &str) -> AttachmentItem {
    AttachmentItem {
        id: Paragraph::new(0, "").id,
        description: desc.to_string(),
        classification: None,
        copies: None,
        separate_cover: false,
        notal: false,
    }
}

#[test]
fn attachments_follow_signature_block() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.attachments = vec![attachment("Memo, 1 Jan 26"), attachment("Roster")];
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let atch = elements(&r, ElementKind::Attachments);
    let sig_last = elements(&r, ElementKind::SignatureBlock).last().unwrap().1;
    assert_eq!(atch[0].1.text, "2 Attachments:");
    assert!(approx(atch[0].1.y_pt, sig_last.y_pt + 3.0 * lh));
    assert!(approx(atch[0].1.x_pt, r.metrics.margins.left_pt));
    assert_eq!(atch[1].1.text, "1. ");
    assert!(!r.attachments_on_separate_page);

    doc.attachments.truncate(1);
    let r = layout_document(&doc);
    let atch = elements(&r, ElementKind::Attachments);
    assert_eq!(atch[0].1.text, "Attachment:");
    assert_eq!(atch[1].1.text, "Memo, 1 Jan 26");
}

#[test]
fn attachments_overflow_to_separate_page() {
    let mut saw_overflow = false;
    for n in 20..70 {
        let paras: Vec<Paragraph> = (0..n).map(|_| Paragraph::new(0, text_of_lines(2))).collect();
        let mut doc = doc_with(paras);
        doc.auto_fit_font = false;
        doc.attachments = (0..8).map(|i| attachment(&format!("Item {i}"))).collect();
        let r = layout_document(&doc);
        let atch = elements(&r, ElementKind::Attachments);
        let (sig_page, _) = elements(&r, ElementKind::SignatureBlock)[0];
        if !r.attachments_on_separate_page {
            // Either fits below the signature or moves whole to the next page.
            assert!(atch.iter().all(|(p, _)| *p == atch[0].0));
            continue;
        }
        saw_overflow = true;
        assert_eq!(atch[0].0, sig_page);
        assert_eq!(atch[0].1.text, "8 Attachments (listed on next page)");
        let last = r.pages.len() - 1;
        assert!(last > sig_page);
        let listed: Vec<_> = atch.iter().filter(|(p, _)| *p == last).collect();
        assert_eq!(listed[0].1.text, "8 Attachments:");
        assert!(listed.len() > 8);
        // The list is never split across pages.
        assert!(atch.iter().all(|(p, _)| *p == sig_page || *p == last));
        assert!(r.pages[last]
            .elements
            .iter()
            .all(|e| matches!(e.kind, ElementKind::Attachments | ElementKind::PageNumber)));
    }
    assert!(saw_overflow, "expected an attachments overflow case");
}

#[test]
fn closing_cc_and_distribution_spacing() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.courtesy_copies = vec![mfr_core::CourtesyCopyItem {
        id: Paragraph::new(0, "").id,
        recipient: "20 OG/CC".into(),
        note: Some("wo/Atch".into()),
    }];
    doc.distribution = vec!["20 MXG/CC".into()];
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let sig_last = elements(&r, ElementKind::SignatureBlock).last().unwrap().1;
    let cc = elements(&r, ElementKind::CourtesyCopies);
    assert_eq!(cc[0].1.text, "cc:");
    assert!(approx(cc[0].1.y_pt, sig_last.y_pt + 3.0 * lh));
    assert_eq!(cc[1].1.text, "20 OG/CC wo/Atch");
    let dist = first(&r, ElementKind::Distribution);
    assert!(approx(dist.y_pt, cc[1].1.y_pt + 2.0 * lh));
}

#[test]
fn layout_is_deterministic() {
    let doc = multi_page_doc(2);
    assert_eq!(layout_document(&doc), layout_document(&doc));
    assert_eq!(compute_layout_metrics(&doc), layout_document(&doc).metrics);
}


// ---------------------------------------------------------------------------------------
// Tasker 22 AFH 33-337 audit regressions
// ---------------------------------------------------------------------------------------

fn texts(r: &RenderedDocument, kind: ElementKind) -> Vec<String> {
    elements(r, kind).into_iter().map(|(_, e)| e.text.clone()).collect()
}

#[test]
fn explanatory_note_mfr_header_short_date_and_last_name_signoff() {
    // AFH 33-337 p. 188: `MEMO FOR RECORD` flush left + short date flush right, no SUBJECT:,
    // no letterhead, no full signature block (last name only).
    let mut doc = doc_with(vec![
        Paragraph::new(0, "This is an explanatory note MR."),
        Paragraph::new(0, "Second paragraph."),
    ]);
    doc.kind = DocumentKind::MfrExplanatoryNote;
    doc.date = chrono::NaiveDate::from_ymd_opt(2014, 2, 18).unwrap();
    doc.signature = Some(signature("BESTIN D. BLUE"));
    let r = layout_document(&doc);
    let lh = r.line_height_pt;

    assert!(elements(&r, ElementKind::LetterheadDepartment).is_empty());
    assert!(r.pages[0].seal.is_none());
    assert!(elements(&r, ElementKind::Subject).is_empty());
    let header = first(&r, ElementKind::MemorandumFor);
    assert_eq!(header.text, "MEMO FOR RECORD");
    assert!(approx(header.x_pt, r.metrics.margins.left_pt));
    assert!(approx(header.y_pt, NOTE_TOP_PT));
    let date = first(&r, ElementKind::Date);
    assert_eq!(date.text, "18 Feb 14");
    assert!(approx(date.y_pt, header.y_pt));
    assert!(approx(date.x_pt + date.width_pt, LETTER_WIDTH_PT - r.metrics.margins.right_pt));

    // Paragraphs numbered as in an official memo when there is more than one.
    assert_eq!(texts(&r, ElementKind::ParagraphLabel), vec!["1.", "2."]);
    let body = first(&r, ElementKind::ParagraphText);
    assert!(approx(body.y_pt, header.y_pt + 2.0 * lh));

    // Last-name sign-off only, at 4.5", on the line immediately below the text (p. 188).
    assert_eq!(texts(&r, ElementKind::SignatureBlock), vec!["BLUE"]);
    let name = first(&r, ElementKind::SignatureBlock);
    assert!(approx(name.x_pt, SIGNATURE_X_PT));
    let last_text = elements(&r, ElementKind::ParagraphText).last().unwrap().1.y_pt;
    assert!(approx(name.y_pt, last_text + lh));
    assert_eq!(r.signatures.len(), 1);
    assert!(approx(r.signatures[0].y_pt, name.y_pt));
    assert!(r.signatures[0].height_pt > 0.0);

    // `MR ATTACHED` / `MR ON REVERSE` replace the header text and carry no date.
    doc.memorandum_for = vec!["MR ON REVERSE".into()];
    let r = layout_document(&doc);
    assert_eq!(first(&r, ElementKind::MemorandumFor).text, "MR ON REVERSE");
    assert!(elements(&r, ElementKind::Date).is_empty());
    doc.memorandum_for = vec!["mr attached".into()];
    assert!(elements(&layout_document(&doc), ElementKind::Date).is_empty());
}

#[test]
fn compact_note_mfr_inline_text_last_name_and_day_month() {
    // AFH 33-337 p. 188: `MR:  text`, wrapping flush left, then last name and `19 Feb`.
    let mut doc = doc_with(vec![Paragraph::new(0, text_of_lines(3))]);
    doc.kind = DocumentKind::MfrCompactNote;
    doc.date = chrono::NaiveDate::from_ymd_opt(2014, 2, 19).unwrap();
    doc.signature = Some(signature("BESTIN D. BLUE"));
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let left = r.metrics.margins.left_pt;

    assert!(elements(&r, ElementKind::LetterheadDepartment).is_empty());
    assert!(elements(&r, ElementKind::Subject).is_empty());
    let label = first(&r, ElementKind::MemorandumFor);
    assert_eq!(label.text, "MR:");
    assert!(approx(label.y_pt, NOTE_TOP_PT));
    let lines = elements(&r, ElementKind::ParagraphText);
    assert!(lines.len() >= 2);
    assert!(approx(lines[0].1.x_pt, left + text_width_pt("MR:  ", 12.0)));
    for (_, l) in &lines[1..] {
        assert!(approx(l.x_pt, left), "compact note wraps flush left");
    }
    let name = first(&r, ElementKind::SignatureBlock);
    assert_eq!(name.text, "BLUE");
    assert!(approx(name.x_pt, SIGNATURE_X_PT));
    let dates = elements(&r, ElementKind::Date);
    assert_eq!(dates.len(), 1);
    assert_eq!(dates[0].1.text, "19 Feb");
    assert!(approx(dates[0].1.y_pt, name.y_pt + lh));
}

#[test]
fn indorsements_render_below_original_with_military_ordinals() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Original."), Paragraph::new(0, "Two.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.date_format = DateFormat::MilitaryShort;
    {
        let ind = doc.add_indorsement("374 OG/CCE", "374 OSS/CCE");
        ind.date = chrono::NaiveDate::from_ymd_opt(2014, 4, 4).unwrap();
        ind.paragraphs[0].text = "Please review.".into();
        ind.signature = Some(signature("MACON D. CATCH, Capt, USAF"));
    }
    doc.add_indorsement("374 OSS/CCE", "374 AW/CCE").paragraphs[0].text = "Reviewed.".into();
    let r = layout_document(&doc);
    let lh = r.line_height_pt;

    let memo = texts(&r, ElementKind::IndorsementHeading);
    assert!(memo.contains(&"1st Ind, 374 OG/CCE".to_string()), "{memo:?}");
    assert!(memo.contains(&"2d Ind, 374 OSS/CCE".to_string()), "{memo:?}");
    assert!(memo.contains(&"374 OSS/CCE".to_string()));
    assert!(memo.contains(&"4 Apr 14".to_string()));
    // Indorsement elements never alias the basic memorandum's.
    assert!(!texts(&r, ElementKind::MemorandumFor).iter().any(|t| t.contains("Ind")));
    assert_eq!(texts(&r, ElementKind::Date).len(), 1);
    let body = texts(&r, ElementKind::IndorsementParagraphText);
    assert!(!texts(&r, ElementKind::ParagraphText).contains(&"Reviewed.".to_string()));
    assert!(body.contains(&"Please review.".to_string()) && body.contains(&"Reviewed.".to_string()));
    // A single-paragraph indorsement is not numbered.
    assert_eq!(texts(&r, ElementKind::ParagraphLabel), vec!["1.", "2."]);

    // 1st Ind starts on the 2nd line below the last element of the original memorandum.
    let main_sig = elements(&r, ElementKind::SignatureBlock)[1].1.y_pt;
    let ind_head = elements(&r, ElementKind::IndorsementHeading)
        .into_iter()
        .find(|(_, e)| e.text.starts_with("1st Ind"))
        .unwrap()
        .1;
    assert!(approx(ind_head.y_pt, main_sig + 2.0 * lh));
    assert!(elements(&r, ElementKind::IndorsementSignature)
        .iter()
        .any(|(_, e)| e.text == "MACON D. CATCH, Capt, USAF" && approx(e.x_pt, SIGNATURE_X_PT)));
    assert!(r.signatures.iter().any(|s| s.role == SignatureRole::Indorser(0)));
}

#[test]
fn in_turn_is_never_duplicated() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::InTurnMemo;
    doc.memorandum_for = vec!["HQ USAF/A4".into(), "HQ USAF/A3".into()];
    let r = layout_document(&doc);
    let memo = elements(&r, ElementKind::MemorandumFor);
    let in_turn: Vec<_> = memo.iter().filter(|(_, e)| e.text == "IN TURN").collect();
    assert_eq!(in_turn.len(), 1);
    // One line below the last address, aligned with the addresses.
    assert!(approx(in_turn[0].1.x_pt, memo[1].1.x_pt));
    assert!(approx(in_turn[0].1.y_pt, memo[2].1.y_pt + r.line_height_pt));

    doc.memorandum_for.push("IN TURN".into());
    let r = layout_document(&doc);
    assert_eq!(texts(&r, ElementKind::MemorandumFor).iter().filter(|t| *t == "IN TURN").count(), 1);
}

#[test]
fn memorandum_for_two_or_three_symbols_per_line_align_in_columns() {
    // AFH 33-337 p. 165: `42 ABW/JA  42 ABW/SE  42 ABW/XP`, later lines aligned under them.
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.memorandum_for = vec![
        "42 ABW/JA\t42 ABW/SE\t42 ABW/XP".into(),
        "42 MSG/CC  42 MDG/CC  42 CES/CC".into(),
    ];
    let r = layout_document(&doc);
    let memo = elements(&r, ElementKind::MemorandumFor);
    assert_eq!(memo.len(), 7, "label + 6 symbols");
    let row1: Vec<_> = memo[1..4].iter().map(|(_, e)| e).collect();
    let row2: Vec<_> = memo[4..7].iter().map(|(_, e)| e).collect();
    for (a, b) in row1.iter().zip(&row2) {
        assert!(approx(a.x_pt, b.x_pt), "columns align");
        assert!(approx(b.y_pt, a.y_pt + r.line_height_pt));
    }
    assert!(approx(row1[0].x_pt, memo[0].1.x_pt + memo[0].1.width_pt));
    assert!(row1[1].x_pt > row1[0].x_pt + row1[0].width_pt);
}

#[test]
fn suspense_suffix_uses_document_date_style() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.subject = "Self-Inspection Checklist Completion".into();
    doc.date_format = DateFormat::MilitaryShort;
    doc.suspense_date = chrono::NaiveDate::from_ymd_opt(2014, 9, 23);
    let r = layout_document(&doc);
    let subject = texts(&r, ElementKind::Subject).concat();
    assert!(subject.ends_with("(SUSPENSE: 23 Sep 14)"), "{subject}");

    // An author-typed `(SUSP: ...)` is not duplicated.
    doc.subject = "Checklist (SUSP: 23 Sep 14)".into();
    let subject = texts(&layout_document(&doc), ElementKind::Subject).concat();
    assert_eq!(subject.matches("SUSP").count(), 1, "{subject}");
}

#[test]
fn attachment_lines_use_tongue_and_quill_notation() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    let mut a = attachment("SAF CIO/A6 Memo, 30 Jun 12");
    a.classification = Some("U".into());
    a.copies = Some(2);
    let mut b = attachment("AFI XX-XXXX, 14 May 12");
    b.separate_cover = true;
    doc.attachments = vec![a, b];
    let r = layout_document(&doc);
    let atch = texts(&r, ElementKind::Attachments);
    assert!(atch.contains(&"SAF CIO/A6 Memo, 30 Jun 12 (U)(2)".to_string()), "{atch:?}");
    assert!(atch.contains(&"AFI XX-XXXX, 14 May 12 (sep cover)".to_string()), "{atch:?}");
}

#[test]
fn references_letters_continue_past_z() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.references = (0..28)
        .map(|i| mfr_core::ReferenceItem {
            id: Paragraph::new(0, "").id,
            citation: format!("AFI {i}"),
            notal: false,
        })
        .collect();
    let refs = texts(&layout_document(&doc), ElementKind::References);
    assert!(refs.contains(&"(z) ".to_string()));
    assert!(refs.contains(&"(aa) ".to_string()));
    assert!(refs.contains(&"(ab) ".to_string()));
    assert_eq!(refs.iter().filter(|t| *t == "(a) ").count(), 1);
}

#[test]
fn indorsement_signature_never_alone_on_continuation_page() {
    for n in 30..60 {
        let mut doc = doc_with(vec![Paragraph::new(0, "Original."), Paragraph::new(0, "Two.")]);
        doc.kind = DocumentKind::IndorsementMemo;
        doc.auto_fit_font = false;
        let ind = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        ind.paragraphs = (0..n).map(|_| Paragraph::new(0, "Short line.")).collect();
        ind.signature = Some(signature("PAT Q. MORGAN, Colonel, USAF"));
        let r = layout_document(&doc);
        let (page, _) = elements(&r, ElementKind::IndorsementSignature)
            .into_iter()
            .find(|(_, e)| e.text.starts_with("PAT"))
            .unwrap();
        if page > 0 {
            let text_lines = r.pages[page]
                .elements
                .iter()
                .filter(|e| e.kind == ElementKind::IndorsementParagraphText)
                .count();
            assert!(text_lines >= 2, "n={n}: indorsement signature alone on page {page}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// AFH 33-337 compliance-fix regressions
// ---------------------------------------------------------------------------------------

#[test]
fn continuation_pages_reset_to_one_inch_margins() {
    // A short body (widened 1.25" page-1 margins) followed by a long distribution list that
    // spills onto page 2.
    let mut doc = doc_with(vec![Paragraph::new(0, text_of_lines(12))]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.auto_fit_font = false;
    doc.show_page_numbers_on_two_page = true;
    doc.courtesy_copies = (0..30)
        .map(|i| mfr_core::CourtesyCopyItem {
            id: Paragraph::new(0, "").id,
            recipient: format!("{i} FW/CC"),
            note: None,
        })
        .collect();
    let r = layout_document(&doc);
    assert_eq!(r.metrics.margins.left_pt, 1.25 * INCH_PT);
    assert!(r.pages.len() >= 2);
    let page1_cc: Vec<_> = elements(&r, ElementKind::CourtesyCopies)
        .into_iter()
        .filter(|(p, _)| *p == 0)
        .collect();
    let page2_cc: Vec<_> = elements(&r, ElementKind::CourtesyCopies)
        .into_iter()
        .filter(|(p, _)| *p == 1)
        .collect();
    assert!(!page2_cc.is_empty());
    for (_, e) in &page1_cc {
        assert!(approx(e.x_pt, 1.25 * INCH_PT));
    }
    for (_, e) in &page2_cc {
        assert!(approx(e.x_pt, INCH_PT), "continuation page uses 1\" left margin");
    }
    let num = first(&r, ElementKind::PageNumber);
    assert!(approx(num.x_pt + num.width_pt, 7.5 * INCH_PT));

    // A paragraph split across pages moves its page-2 lines to the 1" margin too.
    let mut doc = doc_with(vec![
        Paragraph::new(0, text_of_lines(3)),
        Paragraph::new(0, text_of_lines(14)),
    ]);
    doc.auto_fit_font = false;
    doc.letterhead.mode = LetterheadMode::PlainBond;
    doc.subject = "Margin Test".into();
    let r = layout_document(&doc);
    assert_eq!(r.metrics.margins.left_pt, 1.25 * INCH_PT);
    for page in &r.pages[1..] {
        for e in &page.elements {
            if e.kind == ElementKind::ParagraphText {
                assert!(e.x_pt >= INCH_PT - EPS && e.x_pt + e.width_pt <= 7.5 * INCH_PT + EPS);
            }
        }
    }
}

#[test]
fn notal_is_not_duplicated_in_references() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.references = vec![mfr_core::ReferenceItem {
        id: Paragraph::new(0, "").id,
        citation: "AFI 33-360, 1 Dec 15 (notal)".into(),
        notal: true,
    }];
    let refs = texts(&layout_document(&doc), ElementKind::References).concat();
    assert_eq!(refs.to_ascii_uppercase().matches("(NOTAL)").count(), 1, "{refs}");
    doc.references[0].citation = "AFI 33-360, 1 Dec 15".into();
    let refs = texts(&layout_document(&doc), ElementKind::References).concat();
    assert!(refs.ends_with("AFI 33-360, 1 Dec 15 (NOTAL)"), "{refs}");
}

#[test]
fn authority_line_is_rendered_uppercase() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.authority_line = Some("for the Commander".into());
    let r = layout_document(&doc);
    assert_eq!(texts(&r, ElementKind::AuthorityLine), vec!["FOR THE COMMANDER"]);
    doc.signature = None;
    let r = layout_document(&doc);
    assert_eq!(texts(&r, ElementKind::AuthorityLine), vec!["FOR THE COMMANDER"]);
}

#[test]
fn distribution_overflow_moves_list_to_separate_page() {
    let mut saw_overflow = false;
    for n in 20..70 {
        let paras: Vec<Paragraph> = (0..n).map(|_| Paragraph::new(0, text_of_lines(2))).collect();
        let mut doc = doc_with(paras);
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_fit_font = false;
        doc.distribution = (0..12).map(|i| format!("{i} FW/CC")).collect();
        let r = layout_document(&doc);
        let dist = elements(&r, ElementKind::Distribution);
        if !r.distribution_on_separate_page {
            assert!(dist.iter().all(|(p, _)| *p == dist[0].0), "n={n}: never split");
            continue;
        }
        saw_overflow = true;
        let (sig_page, _) = elements(&r, ElementKind::SignatureBlock)[0];
        assert_eq!(dist[0].0, sig_page);
        assert_eq!(dist[0].1.text, "DISTRIBUTION (listed on next page)");
        let last = r.pages.len() - 1;
        let listed: Vec<_> = dist.iter().filter(|(p, _)| *p == last).collect();
        assert_eq!(listed[0].1.text, "DISTRIBUTION:");
        assert_eq!(listed.len(), 13);
        assert!(dist.iter().all(|(p, _)| *p == sig_page || *p == last));
    }
    assert!(saw_overflow, "expected a distribution overflow case");
}

#[test]
fn overflow_attachment_list_precedes_indorsements() {
    let mut saw = false;
    for n in 20..70 {
        let paras: Vec<Paragraph> = (0..n).map(|_| Paragraph::new(0, text_of_lines(2))).collect();
        let mut doc = doc_with(paras);
        doc.kind = DocumentKind::IndorsementMemo;
        doc.auto_fit_font = false;
        doc.attachments = (0..8).map(|i| attachment(&format!("Item {i}"))).collect();
        doc.add_indorsement("20 OG/CC", "20 FW/CC").paragraphs[0].text = "Concur.".into();
        let r = layout_document(&doc);
        if !r.attachments_on_separate_page {
            continue;
        }
        saw = true;
        let list_page = elements(&r, ElementKind::Attachments)
            .into_iter()
            .find(|(_, e)| e.text == "8 Attachments:")
            .unwrap()
            .0;
        let ind_page = elements(&r, ElementKind::IndorsementHeading)
            .into_iter()
            .find(|(_, e)| e.text.starts_with("1st Ind"))
            .unwrap()
            .0;
        assert!(list_page < ind_page, "n={n}: list page {list_page} vs indorsement {ind_page}");
        // The indorsement then starts on its own page with the p. 183 heading.
        assert_eq!(r.separate_page_indorsements, vec![0]);
    }
    assert!(saw, "expected an attachments overflow case");
}

#[test]
fn separate_page_indorsement_uses_page_183_heading() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Original."), Paragraph::new(0, "Two.")]);
    doc.kind = DocumentKind::IndorsementMemo;
    doc.date_format = DateFormat::MilitaryShort;
    doc.date = chrono::NaiveDate::from_ymd_opt(2014, 2, 6).unwrap();
    doc.subject = "Recommendation for Promotion".into();
    doc.from = Some(OriginAddress {
        org_symbol: "32 AW/CC".into(),
        street_address: None,
        city_state_zip: None,
    });
    doc.auto_fit_font = false;
    // Pad the basic memo until the indorsement is pushed onto a new page.
    let mut found = false;
    for n in 0..60 {
        doc.paragraphs.push(Paragraph::new(0, "Filler line."));
        let mut d = doc.clone();
        d.indorsements.clear();
        let ind = d.add_indorsement("32 AW/CC", "HQ AFPC/DP");
        ind.date = chrono::NaiveDate::from_ymd_opt(2014, 2, 10).unwrap();
        ind.paragraphs[0].text = "Recommend approval.".into();
        ind.signature = Some(signature("PAT Q. MORGAN, Colonel, USAF"));
        let r = layout_document(&d);
        let memo = elements(&r, ElementKind::IndorsementHeading);
        if r.separate_page_indorsements.is_empty() {
            assert!(memo.iter().any(|(_, e)| e.text == "1st Ind, 32 AW/CC"), "n={n}");
            continue;
        }
        found = true;
        let head = memo
            .iter()
            .position(|(_, e)| e.text.starts_with("1st Ind to"))
            .unwrap_or_else(|| panic!("n={n}: {memo:?}"));
        let (page, line1) = memo[head];
        assert!(page > 0);
        assert_eq!(line1.text, "1st Ind to 32 AW/CC, 6 Feb 14, Recommendation for Promotion");
        let (_, office) = memo[head + 1];
        assert_eq!(office.text, "32 AW/CC");
        let lh = r.line_height_pt;
        assert!(approx(office.y_pt, line1.y_pt + 2.0 * lh));
        let ind_date = elements(&r, ElementKind::IndorsementHeading)
            .into_iter()
            .find(|(p, e)| *p == page && e.text == "10 Feb 14")
            .unwrap()
            .1;
        assert!(approx(ind_date.y_pt, office.y_pt));
        assert_eq!(ind_date.align, TextAlign::Right);
        // memo[head + 2] is the date on the office line.
        let (_, memo_for) = memo[head + 3];
        assert_eq!(memo_for.text, "MEMORANDUM FOR  ");
        assert!(approx(memo_for.y_pt, office.y_pt + 2.0 * lh));
        assert!(!memo.iter().any(|(_, e)| e.text == "1st Ind, 32 AW/CC"));
        break;
    }
    assert!(found, "expected the indorsement to start on a separate page");
}

#[test]
fn attention_line_is_uppercase_with_two_spaces() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.memorandum_for = vec!["20 OG/CC".into()];
    doc.attention = Some("Maj Jones".into());
    let r = layout_document(&doc);
    let att = first(&r, ElementKind::Attention);
    assert_eq!(att.text, "ATTENTION:  MAJ JONES");
    let addr = &elements(&r, ElementKind::MemorandumFor)[1].1;
    assert!(approx(att.x_pt, addr.x_pt));
    doc.attention = Some("attn: capt doe".into());
    assert_eq!(first(&layout_document(&doc), ElementKind::Attention).text, "ATTN:  CAPT DOE");
}

#[test]
fn long_name_line_moves_signature_block_left() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.auto_margins = false;
    doc.authority_line = Some("FOR THE COMMANDER".into());
    let long = "BARTHOLOMEW Q. WESTHALLER-MONTGOMERY III, Lieutenant General, USAF";
    doc.signature.as_mut().unwrap().name_line = long.into();
    let r = layout_document(&doc);
    let rows = elements(&r, ElementKind::SignatureBlock);
    let name = rows[0].1;
    assert_eq!(name.text, long, "name line is not wrapped");
    assert!(name.x_pt < SIGNATURE_X_PT);
    assert!(approx(name.x_pt + name.width_pt, LETTER_WIDTH_PT - INCH_PT));
    assert!(approx(rows[1].1.x_pt, name.x_pt), "block stays aligned");
    assert!(approx(first(&r, ElementKind::AuthorityLine).x_pt, name.x_pt));
    assert!(approx(r.signatures[0].x_pt, name.x_pt));
}

#[test]
fn memorandum_for_caps_columns_at_three() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.memorandum_for = vec!["1 FW/CC  2 FW/CC  3 FW/CC  4 FW/CC  5 FW/CC".into()];
    let r = layout_document(&doc);
    let memo = elements(&r, ElementKind::MemorandumFor);
    assert_eq!(memo.len(), 6, "label + 5 symbols");
    let y0 = memo[1].1.y_pt;
    assert_eq!(memo[1..].iter().filter(|(_, e)| approx(e.y_pt, y0)).count(), 3);
    let row2: Vec<_> = memo[1..].iter().filter(|(_, e)| !approx(e.y_pt, y0)).collect();
    assert_eq!(row2.len(), 2);
    assert!(approx(row2[0].1.x_pt, memo[1].1.x_pt));
    assert!(approx(row2[1].1.x_pt, memo[2].1.x_pt));
}

#[test]
fn continuation_page_keeps_two_text_lines_without_signature() {
    for n in 20..80 {
        let paras: Vec<Paragraph> = (0..n).map(|_| Paragraph::new(0, "Short line.")).collect();
        let mut doc = doc_with(paras.clone());
        doc.signature = None;
        doc.distribution = vec!["20 OG/CC".into()];
        let r = layout_document(&doc);
        for page in &r.pages[1..] {
            let text = page
                .elements
                .iter()
                .filter(|e| e.kind == ElementKind::ParagraphText)
                .count();
            let closing = page.elements.iter().any(|e| e.kind == ElementKind::Distribution);
            if closing {
                assert!(text >= 2, "n={n}: closing on page {} with {text} text lines", page.index);
            }
        }

        // No closing elements either: a 1-line last paragraph never stands alone.
        let mut doc = doc_with(paras);
        doc.signature = None;
        let r = layout_document(&doc);
        if let Some(last) = r.pages.last().filter(|p| p.index > 0) {
            let text = last
                .elements
                .iter()
                .filter(|e| e.kind == ElementKind::ParagraphText)
                .count();
            assert!(text >= 2, "n={n}: last page has {text} text lines");
        }
    }
}

#[test]
fn compact_note_name_sits_immediately_below_text() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Called the vendor; delivery confirmed.")]);
    doc.kind = DocumentKind::MfrCompactNote;
    doc.signature = Some(signature("BESTIN D. BLUE"));
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let text = elements(&r, ElementKind::ParagraphText).last().unwrap().1.y_pt;
    let name = first(&r, ElementKind::SignatureBlock);
    assert!(approx(name.y_pt, text + lh));
    assert!(approx(first(&r, ElementKind::Date).y_pt, name.y_pt + lh));
}

#[test]
fn closing_elements_without_signer_start_two_lines_below_text() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.signature = None;
    doc.attachments = vec![attachment("Roster")];
    doc.distribution = vec!["20 OG/CC".into()];
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let text = first(&r, ElementKind::ParagraphText).y_pt;
    let atch = first(&r, ElementKind::Attachments);
    assert!(approx(atch.y_pt, text + 2.0 * lh));
    doc.attachments.clear();
    let r = layout_document(&doc);
    assert!(approx(first(&r, ElementKind::Distribution).y_pt, text + 2.0 * lh));
}

// ---- Long / dual signature stress matrix (AFH 33-337 pp. 170-171) ------------------------

const GENERAL: &str = "MARTEL R. WESTHALLER III, Brigadier General, USAF, MC";
const LONG_TITLE: &str =
    "Deputy Chief of Staff for Strategic Plans, Programs, and Requirements Integration";
const LONG_ORG: &str = "Headquarters Air Combat Command, Joint Base Langley-Eustis, Virginia (Detachment 2)";

fn long_sig(name: &str) -> SignatureBlock {
    SignatureBlock {
        name_line: name.into(),
        title_or_office_line: LONG_TITLE.into(),
        organization_line: Some(LONG_ORG.into()),
        electronic_signed_stamp: false,
        person_id: None,
    }
}

/// Asserts every signature element stays inside the margins and (for duals) that the junior
/// column never reaches the primary column.
fn assert_signature_geometry(r: &RenderedDocument, what: &str) {
    let m = r.metrics.margins;
    let (left, right) = (m.left_pt, LETTER_WIDTH_PT - m.right_pt);
    let sig_kinds = [ElementKind::SignatureBlock, ElementKind::JuniorSignatureBlock];
    let all: Vec<_> = r
        .pages
        .iter()
        .flat_map(|p| p.elements.iter())
        .filter(|e| sig_kinds.contains(&e.kind))
        .collect();
    assert!(!all.is_empty(), "{what}: no signature printed");
    for e in &all {
        assert!(e.x_pt >= left - EPS, "{what}: {:?} left of margin", e.text);
        assert!(e.x_pt + e.width_pt <= right + EPS, "{what}: {:?} overflows right margin", e.text);
    }
    let junior: Vec<_> = all.iter().filter(|e| e.kind == ElementKind::JuniorSignatureBlock).collect();
    let primary: Vec<_> = all.iter().filter(|e| e.kind == ElementKind::SignatureBlock).collect();
    for j in &junior {
        for p in &primary {
            assert!(
                j.x_pt + j.width_pt + DUAL_SIGNATURE_GUTTER_PT <= p.x_pt + EPS,
                "{what}: junior {:?} collides with primary {:?}",
                j.text,
                p.text
            );
        }
    }
    for s in &r.signatures {
        assert!(s.x_pt >= left - EPS && s.x_pt + s.width_pt <= right + EPS, "{what}: sig rect off page");
    }
    if let (Some(j), Some(p)) = (
        r.signatures.iter().find(|s| s.role == SignatureRole::Junior),
        r.signatures.iter().find(|s| s.role == SignatureRole::Primary),
    ) {
        assert!(j.x_pt + j.width_pt <= p.x_pt + EPS, "{what}: sig rects overlap");
    }
}

fn stress_doc(short: bool, kind: DocumentKind) -> MfrDocument {
    let paras = if short {
        vec![Paragraph::new(0, "Body text.")]
    } else {
        vec![Paragraph::new(0, text_of_lines(14))]
    };
    let mut doc = doc_with(paras);
    doc.kind = kind;
    doc
}

#[test]
fn long_signature_matrix_never_overflows_or_collides() {
    let names = [
        "JOHN A. DOE",
        "MARGARETTE S. LEWIS, Colonel, USAF",
        GENERAL,
        "BARTHOLOMEW Q. WESTHALLER-MONTGOMERY III, Lieutenant General, USAF, MC, BSC, CCHT",
        &"X".repeat(90),
    ];
    for short in [true, false] {
        for authority in [None, Some("FOR THE COMMANDER")] {
            for stamped in [false, true] {
                for name in &names {
                    let mut doc = stress_doc(short, DocumentKind::OfficialMemo);
                    doc.auto_margins = short; // short => 1.5", long => 1.0"
                    doc.authority_line = authority.map(Into::into);
                    let mut sig = long_sig(name);
                    sig.electronic_signed_stamp = stamped;
                    doc.signature = Some(sig);
                    let r = layout_document(&doc);
                    assert_signature_geometry(&r, &format!("single {name:?} short={short}"));

                    // Dual: long junior + long senior.
                    for jname in &names {
                        let mut d = doc.clone();
                        d.dual_signature_left = Some(long_sig(jname));
                        let r = layout_document(&d);
                        assert_signature_geometry(
                            &r,
                            &format!("dual {jname:?} + {name:?} short={short} stamp={stamped}"),
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn name_wider_than_printable_width_wraps_with_hanging_indent_at_left_margin() {
    let mut doc = stress_doc(false, DocumentKind::OfficialMemo);
    doc.auto_margins = false;
    doc.authority_line = Some("FOR THE COMMANDER".into());
    let name = format!("{} {}", "WESTHALLER-MONTGOMERY".repeat(2), "III, Lieutenant General, USAF, MC");
    doc.signature = Some(long_sig(&name));
    let r = layout_document(&doc);
    assert_signature_geometry(&r, "wider-than-page name");
    let rows = elements(&r, ElementKind::SignatureBlock);
    assert!(approx(rows[0].1.x_pt, INCH_PT), "block shifts to the left margin");
    assert!(rows[1].1.x_pt > rows[0].1.x_pt, "wrapped name hangs");
    assert!(approx(rows[1].1.x_pt, INCH_PT + text_width_pt(&name[..2], 12.0)));
    assert!(approx(first(&r, ElementKind::AuthorityLine).x_pt, INCH_PT));
}

#[test]
fn long_title_and_org_hang_under_third_character_on_both_margins() {
    for auto in [true, false] {
        let mut doc = stress_doc(auto, DocumentKind::OfficialMemo);
        doc.auto_margins = auto;
        doc.signature = Some(long_sig(GENERAL));
        let r = layout_document(&doc);
        let rows = elements(&r, ElementKind::SignatureBlock);
        let x0 = rows[0].1.x_pt;
        assert!(x0 <= SIGNATURE_X_PT + EPS);
        let mut prev: Option<&str> = None;
        for (_, e) in &rows {
            if approx(e.x_pt, x0) {
                prev = Some(&e.text);
            } else {
                assert!(prev.is_some());
                // Continuation lines start exactly 2 characters of the *block's first line* in.
                let indent = e.x_pt - x0;
                assert!(indent > 0.0 && indent < 3.0 * 12.0, "hang under 3rd char, got {indent}");
            }
        }
        assert!(rows.len() > 4, "title and org wrapped");
    }
}

#[test]
fn single_signature_x_pt_matches_layout() {
    let (left, right) = (INCH_PT, LETTER_WIDTH_PT - INCH_PT);
    assert!(approx(single_signature_x_pt("JOHN A. DOE", left, right, 12.0), SIGNATURE_X_PT));
    let x = single_signature_x_pt(GENERAL, left, right, 12.0);
    assert!(x < SIGNATURE_X_PT && x >= left);
    assert!(approx(x + text_width_pt(GENERAL, 12.0), right));
    assert!(approx(single_signature_x_pt(&"W".repeat(80), left, right, 12.0), left));
}

#[test]
fn notes_sign_off_with_last_name_for_primary_and_junior() {
    for kind in [DocumentKind::MfrExplanatoryNote, DocumentKind::MfrCompactNote] {
        let mut doc = stress_doc(true, kind);
        doc.signature = Some(long_sig(GENERAL));
        doc.dual_signature_left = Some(long_sig("JANE B. ROE"));
        let r = layout_document(&doc);
        assert_eq!(first(&r, ElementKind::SignatureBlock).text, "WESTHALLER");
        assert_eq!(first(&r, ElementKind::JuniorSignatureBlock).text, "ROE");
        assert_signature_geometry(&r, "note sign-off");
        assert!(elements(&r, ElementKind::SignatureBlock).len() == 1, "no title/org lines on notes");
    }
}

// ---------------------------------------------------------------------------------------
// Decision memorandum & AFH 33-337 pass-2 regressions
// ---------------------------------------------------------------------------------------

fn decision_doc() -> MfrDocument {
    let mut doc = doc_with(vec![Paragraph::new(0, "Purpose."), Paragraph::new(0, "Recommend approval.")]);
    doc.set_document_kind(DocumentKind::DecisionMemo, None);
    doc.signature = Some(signature("JOHN A. DOE, Capt, USAF"));
    let block = &mut doc.decision_blocks[0];
    block.signature = Some(signature("JANE R. ROE, Colonel, USAF"));
    doc
}

#[test]
fn decision_block_lays_out_choice_signing_space_and_approver_signature() {
    let mut doc = decision_doc();
    let r = layout_document(&doc);
    let lh = r.line_height_pt;
    let choice = elements(&r, ElementKind::DecisionChoice);
    let words: Vec<&str> = choice.iter().map(|(_, e)| e.text.as_str()).collect();
    assert_eq!(words.join(""), "APPROVE / DISAPPROVE");
    assert!(choice.iter().all(|(_, e)| !e.underline), "no decision recorded yet");
    let choice_y = choice[0].1.y_pt;
    assert!(approx(choice[0].1.x_pt, r.metrics.margins.left_pt));

    // No closing elements: 2nd line below the signature block.
    let main_sig = elements(&r, ElementKind::SignatureBlock);
    let last_main = main_sig.last().unwrap().1.y_pt;
    assert!(approx(choice_y, last_main + 2.0 * lh), "{choice_y} vs {last_main}");

    // 4 blank signing lines, approver block at 4.5".
    let approver = elements(&r, ElementKind::DecisionSignature);
    assert_eq!(approver[0].1.text, "JANE R. ROE, Colonel, USAF");
    assert!(approx(approver[0].1.y_pt, choice_y + 5.0 * lh));
    assert!(approx(approver[0].1.x_pt, SIGNATURE_X_PT));
    let rect = r
        .signatures
        .iter()
        .find(|s| s.role == SignatureRole::Approver(0))
        .expect("approver signature rect");
    assert!(approx(rect.height_pt, 4.0 * lh));
    assert!(approx(rect.y_pt + rect.height_pt, approver[0].1.y_pt));
    assert!(r.signatures.iter().any(|s| s.role == SignatureRole::Primary));

    // With attachments: 3rd line below the closing element.
    doc.attachments = vec![attachment("Cost Estimate")];
    let r = layout_document(&doc);
    let atch = elements(&r, ElementKind::Attachments).last().unwrap().1.y_pt;
    let choice_y = first(&r, ElementKind::DecisionChoice).y_pt;
    assert!(approx(choice_y, atch + 3.0 * r.line_height_pt));

    // A recorded decision is underlined; heading/date and comments are laid out.
    let block = &mut doc.decision_blocks[0];
    block.outcome = Some(mfr_core::DecisionOutcome::Approved);
    block.heading = Some("20 FW/CC DECISION".into());
    block.date = chrono::NaiveDate::from_ymd_opt(2026, 3, 2);
    block.comments = Some("Fund from FY26 O&M.".into());
    let r = layout_document(&doc);
    let choice = elements(&r, ElementKind::DecisionChoice);
    let approve = choice.iter().find(|(_, e)| e.text == "APPROVE").unwrap().1;
    assert!(approve.underline);
    assert!(!choice.iter().find(|(_, e)| e.text == "DISAPPROVE").unwrap().1.underline);
    assert!(choice.iter().any(|(_, e)| e.text == "Fund from FY26 O&M."));
    let heads = texts(&r, ElementKind::DecisionHeading);
    assert_eq!(heads, vec!["20 FW/CC DECISION", "2 March 2026"]);
}

#[test]
fn decision_block_is_never_split_from_its_approver_signature() {
    let mut saw_break = false;
    for n in 10..60 {
        let mut doc = decision_doc();
        doc.auto_fit_font = false;
        doc.paragraphs = (0..n).map(|_| Paragraph::new(0, "Filler line.")).collect();
        let r = layout_document(&doc);
        let (choice_page, _) = elements(&r, ElementKind::DecisionChoice)[0];
        let rect = r
            .signatures
            .iter()
            .find(|s| s.role == SignatureRole::Approver(0))
            .unwrap();
        assert_eq!(rect.page_index, choice_page, "n={n}");
        let (main_page, _) = elements(&r, ElementKind::SignatureBlock)[0];
        saw_break |= choice_page > main_page;
    }
    assert!(saw_break, "expected a decision block moved to a new page");
}

#[test]
fn letterhead_lines_stay_between_the_seals() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.letterhead.organization_line =
        "HEADQUARTERS AIR FORCE LIFE CYCLE MANAGEMENT CENTER (AFMC) WRIGHT-PATTERSON".into();
    assert!(doc.letterhead.organization_line.len() > 49);
    let r = layout_document(&doc);
    let (lo, hi) = LETTERHEAD_SEAL_CORRIDOR_PT;
    assert!(approx(lo, 108.0) && approx(hi, 504.0));
    let org = elements(&r, ElementKind::LetterheadOrganization);
    assert!(org.len() >= 2, "long organization line wraps: {org:?}");
    for (_, e) in elements(&r, ElementKind::LetterheadDepartment).iter().chain(&org) {
        assert!(e.x_pt >= lo - 0.5 && e.x_pt + e.width_pt <= hi + 0.5, "{}", e.text);
    }
    // Wrapped lines stack downward and stay above the 1.75" date line.
    assert!(org[1].1.y_pt > org[0].1.y_pt);
    assert!(org.last().unwrap().1.y_pt + 10.5 < first(&r, ElementKind::Date).y_pt);
    // Without seals the full 1" text width is available (fewer, wider lines).
    doc.letterhead.show_seal = false;
    let r = layout_document(&doc);
    let plain = elements(&r, ElementKind::LetterheadOrganization);
    assert!(plain.len() <= org.len());
    assert!(plain.iter().any(|(_, e)| e.width_pt > hi - lo));
    assert!(plain.iter().all(|(_, e)| e.x_pt >= INCH_PT - 0.5));
}

#[test]
fn note_mfrs_keep_one_inch_side_margins_with_auto_margins() {
    for kind in [DocumentKind::MfrExplanatoryNote, DocumentKind::MfrCompactNote] {
        let mut doc = doc_with(vec![Paragraph::new(0, "Short note.")]);
        doc.kind = kind;
        assert!(doc.auto_margins);
        let m = compute_layout_metrics(&doc).margins;
        assert_eq!(m.left_pt, INCH_PT, "{kind:?}");
        assert_eq!(m.right_pt, INCH_PT, "{kind:?}");
    }
}

#[test]
fn indorsement_heading_is_never_stranded_at_the_bottom_of_a_page() {
    let mut moved = false;
    for n in 0..70 {
        let mut doc = doc_with((0..=n).map(|_| Paragraph::new(0, "Filler line.")).collect());
        doc.kind = DocumentKind::IndorsementMemo;
        doc.auto_fit_font = false;
        let ind = doc.add_indorsement("20 og/cc", "20 FW/CC");
        ind.paragraphs = vec![Paragraph::new(0, text_of_lines(3))];
        ind.signature = Some(signature("PAT Q. MORGAN, Colonel, USAF"));
        let r = layout_document(&doc);
        let head_page = elements(&r, ElementKind::IndorsementHeading)[0].0;
        let body = elements(&r, ElementKind::IndorsementParagraphText);
        assert!(
            body.iter().take(2).all(|(p, _)| *p == head_page),
            "n={n}: heading on page {head_page}, body on {:?}",
            body.iter().map(|(p, _)| *p).collect::<Vec<_>>()
        );
        if r.separate_page_indorsements == vec![0] {
            moved = true;
            assert!(elements(&r, ElementKind::IndorsementHeading)[0].1.text.starts_with("1st Ind to"));
        }
    }
    assert!(moved, "expected an indorsement moved to its own page");
}

#[test]
fn from_and_indorsement_office_symbols_render_uppercase() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.kind = DocumentKind::IndorsementMemo;
    doc.from = Some(OriginAddress {
        org_symbol: "20 fw/cc".into(),
        street_address: None,
        city_state_zip: None,
    });
    doc.add_indorsement("20 og/cc", "20 FW/CC").paragraphs[0].text = "Concur.".into();
    let r = layout_document(&doc);
    assert!(texts(&r, ElementKind::From).contains(&"20 FW/CC".to_string()));
    assert!(texts(&r, ElementKind::IndorsementHeading).contains(&"1st Ind, 20 OG/CC".to_string()));
}

#[test]
fn metrics_report_the_shifted_long_signature_position() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    doc.auto_margins = false;
    doc.signature = Some(signature(
        "BARTHOLOMEW ALEXANDER MONTGOMERY-WESTHALLER III, Lieutenant General, USAF",
    ));
    let r = layout_document(&doc);
    let name = first(&r, ElementKind::SignatureBlock);
    assert!(name.x_pt < SIGNATURE_X_PT);
    assert!(approx(r.metrics.signature_x_pt, name.x_pt));
    doc.signature = Some(signature("JOHN A. DOE"));
    assert!(approx(compute_layout_metrics(&doc).signature_x_pt, SIGNATURE_X_PT));
}

#[test]
fn page2_start_names_the_first_element_on_page_two() {
    let doc = doc_with(vec![Paragraph::new(0, "Body.")]);
    assert_eq!(layout_document(&doc).page2_start, None);
    let mut doc = doc_with((0..40).map(|_| Paragraph::new(0, "Filler line.")).collect());
    doc.auto_fit_font = false;
    let r = layout_document(&doc);
    assert!(r.pages.len() > 1);
    match r.page2_start {
        Some(FlowAnchor::BodyParagraph { index, split: false }) => {
            assert!(index > 0 && index < 40);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn signature_wrapping_never_splits_multi_word_ranks_or_orphans_branch() {
    // Indivisible ranks and trailing branches stay intact even in narrow dual-signature columns.
    let cases = [
        ("BESTIN D. BLUE, Lt Col, USAF", &["Lt Col", "USAF"][..]),
        ("JANE A. SMITH, 2d Lt, USAF", &["2d Lt", "USAF"][..]),
        ("ALEX R. MERCER, 1st Lt, USSF", &["1st Lt", "USSF"][..]),
        ("MARTEL R. WESTHALLER, Brig Gen, USAF", &["Brig Gen", "USAF"][..]),
        ("PATRICIA K. HENDERSON, Brigadier General, USAF", &["Brigadier General"][..]),
        ("ROBERT L. WASHINGTON, GS-15, DAF", &["GS-15, DAF"][..]),
    ];
    for (name, must_keep) in cases {
        let wrapped = wrap_signature_text(name, 165.0, 155.0, 12.0);
        assert!(!wrapped.is_empty());
        for token in must_keep {
            assert!(
                wrapped.iter().any(|l| l.contains(token)),
                "token {token:?} was split across lines in {wrapped:?} for {name:?}"
            );
        }
        // Never orphan `, USAF` / `USAF` / `DAF` / `USSF` alone on a line.
        for line in &wrapped {
            let t = line.trim();
            assert!(
                !matches!(t, "USAF" | "DAF" | "USSF" | "Col" | "Lt" | "Gen"),
                "orphan token {t:?} in {wrapped:?} for {name:?}"
            );
            assert!(
                !line.contains('\u{a0}'),
                "non-breaking space leaked into rendered output: {line:?}"
            );
        }
    }
}

#[test]
fn single_long_signature_shifts_left_to_stay_on_one_line_even_on_short_memo() {
    let mut doc = doc_with(vec![Paragraph::new(0, "Short memo body.")]);
    doc.kind = DocumentKind::OfficialMemo;
    doc.auto_margins = true; // 1.5" side margins -> right_edge = 7.0"
    let long_name = "ELIZABETH A. MONTGOMERY, Brigadier General, USAF";
    doc.signature = Some(SignatureBlock {
        name_line: long_name.into(),
        title_or_office_line: "Commander".into(),
        organization_line: None,
        electronic_signed_stamp: false,
        person_id: None,
    });
    let r = layout_document(&doc);
    let rows = elements(&r, ElementKind::SignatureBlock);
    assert_eq!(rows[0].1.text, long_name, "name_line must stay on one unbroken line");
    assert!(rows[0].1.x_pt < SIGNATURE_X_PT);
    assert!(rows[0].1.x_pt >= r.metrics.margins.left_pt - EPS);
    assert!(rows[0].1.x_pt + rows[0].1.width_pt <= LETTER_WIDTH_PT - r.metrics.margins.right_pt + EPS);
}

#[test]
fn dual_signatures_balance_columns_cleanly_without_rank_splits() {
    for auto_margins in [false, true] {
        let mut doc = doc_with(vec![Paragraph::new(0, "Short memo body.")]);
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_margins = auto_margins;
        doc.dual_signature_left = Some(SignatureBlock {
            name_line: "BESTIN D. BLUE, Lt Col, USAF".into(),
            title_or_office_line: "Director of Operations".into(),
            organization_line: Some("79th Fighter Squadron".into()),
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.signature = Some(SignatureBlock {
            name_line: "MARGARETTE D. LEWIS, Colonel, USAF".into(),
            title_or_office_line: "Commander, 20th Fighter Wing".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        let r = layout_document(&doc);
        assert_signature_geometry(&r, &format!("dual auto_margins={auto_margins}"));
        let right_texts = texts(&r, ElementKind::SignatureBlock);
        let left_texts = texts(&r, ElementKind::JuniorSignatureBlock);
        for line in right_texts.iter().chain(left_texts.iter()) {
            let t = line.trim();
            assert!(
                !matches!(t, "USAF" | "Col" | "Lt"),
                "awkward orphan line {t:?} in auto_margins={auto_margins}: left={left_texts:?} right={right_texts:?}"
            );
        }
        // On 1" margins, balanced columns let both names stay on a single unbroken line.
        if !auto_margins {
            assert_eq!(left_texts[0], "BESTIN D. BLUE, Lt Col, USAF");
            assert_eq!(right_texts[0], "MARGARETTE D. LEWIS, Colonel, USAF");
        }
    }
}
