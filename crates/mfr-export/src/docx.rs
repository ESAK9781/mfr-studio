//! Native Microsoft Word (`.docx` / OOXML) exporter compliant with AFH 33-337.
//!
//! Produces standards-compliant, fully editable OpenXML packages using zero external
//! dependencies (pure Rust `std` ZIP + WordprocessingML).

use mfr_core::{
    DateFormat, DecisionBlock, DocumentKind, IndorsementBlock, LetterheadMode, MfrDocument,
    Paragraph, SealFormat, SealImage, SignatureBlock, compute_paragraph_labels, format_date,
};
use mfr_layout::{
    FlowAnchor, LETTERHEAD_SEAL_CORRIDOR_PT, LayoutMetrics, SEAL_RECT, UNIT_SEAL_RECT,
    address_columns, continuation_text_top, layout_document_at, line_height_pt,
    dual_signature_columns_pt, single_signature_x_pt, text_width_pt, wrap_text,
};

use crate::{
    ExportFormat, Exporter, Result, explanatory_header, extract_last_name,
    format_attachment_description, format_attention_line, format_ordinal,
    format_reference_citation, format_subject_with_suspense, index_to_alpha,
    separate_page_indorsement_line,
};

/// Twips per typographic point (`1 pt = 20 twips`, `1 inch = 1440 twips`).
const TWIPS_PER_PT: f32 = 20.0;

/// US Letter width in twips (`8.5" * 1440 = 12240`).
pub const LETTER_WIDTH_TWIPS: u32 = 12_240;
/// US Letter height in twips (`11.0" * 1440 = 15840`).
pub const LETTER_HEIGHT_TWIPS: u32 = 15_840;
/// Signature block / authority line position from the left edge of the page (`4.5" = 6480` twips).
pub const SIGNATURE_X_TWIPS: u32 = 6_480;
/// Gutter between junior (left) and senior (right) dual signature columns (`0.25" = 360` twips).
const DUAL_SIGNATURE_GUTTER_TWIPS: u32 = 360;
/// Continuation-page left/right margins (`1.0" = 1440` twips, AFH 33-337 p. 179).
const CONTINUATION_MARGIN_TWIPS: u32 = 1_440;
/// Continuation header distance from top edge (`0.5" = 720` twips).
const HEADER_TOP_TWIPS: u32 = 720;
/// Extra top spacing on Page 1 letterhead line 1 so `0.5" + 0.125" = 0.625"` (5/8") from top.
const LETTERHEAD_EXTRA_TOP_TWIPS: u32 = 180;
/// Gap between letterhead line 1 and line 2 (`3 pt = 60` twips).
const LETTERHEAD_LINE_GAP_TWIPS: u32 = 60;
/// Nominal paragraph labels matching `mfr_layout` when a depth level is skipped.
const NOMINAL_LABELS: [&str; 7] = ["1.", "a.", "(1)", "(a)", "1", "a", "[1]"];
/// Two-space separator between paragraph labels and text per AFH 33-337.
const LABEL_SEPARATOR: &str = "  ";

/// Native Word (`.docx`) exporter producing editable AFH 33-337 memorandums.
pub struct DocxExporter;

impl DocxExporter {
    /// Generates raw `.docx` (ZIP/OOXML) bytes for `doc` using `metrics`.
    pub fn render_bytes(&self, doc: &MfrDocument, metrics: &LayoutMetrics) -> Result<Vec<u8>> {
        let font_size_pt = if metrics.font_size_pt >= 10.0 && metrics.font_size_pt <= 14.0 {
            metrics.font_size_pt
        } else {
            12.0
        };
        let rendered = layout_document_at(doc, font_size_pt);
        let page_count = metrics.page_count.max(rendered.metrics.page_count).max(1);
        let mut ctx = DocxContext::new(doc, metrics, font_size_pt, page_count);
        // Where the layout engine starts page 2 (natural overflow): page 1's section is closed
        // there so pages 2+ take the 1" continuation margins (AFH 33-337 p. 179). A split
        // paragraph moves to page 2 whole.
        ctx.natural_break = rendered.page2_start.map(|a| match a {
            FlowAnchor::BodyParagraph { index, .. } => FlowAnchor::BodyParagraph { index, split: false },
            other => other,
        });

        let pages = PageBreaks {
            attachments: rendered.attachments_on_separate_page,
            distribution: rendered.distribution_on_separate_page,
            indorsements: rendered.separate_page_indorsements.clone(),
        };
        let document_xml = build_document_xml(doc, &ctx, &pages);
        let styles_xml = build_styles_xml(&ctx);
        let settings_xml = build_settings_xml();
        let seals = FirstPageSeals::resolve(doc);
        let header1_xml = build_first_page_header_xml(doc, &seals, &ctx);
        let header2_xml = build_continuation_header_xml(doc, &ctx);
        let content_types_xml = build_content_types_xml(&seals);
        let root_rels_xml = build_root_rels_xml();
        let doc_rels_xml = build_document_rels_xml();
        let core_props_xml = build_core_props_xml(doc);
        let app_props_xml = build_app_props_xml(page_count);

        let mut zip = ZipWriter::new();
        zip.add_file("[Content_Types].xml", content_types_xml.as_bytes());
        zip.add_file("_rels/.rels", root_rels_xml.as_bytes());
        zip.add_file("word/_rels/document.xml.rels", doc_rels_xml.as_bytes());
        zip.add_file("word/document.xml", document_xml.as_bytes());
        zip.add_file("word/styles.xml", styles_xml.as_bytes());
        zip.add_file("word/settings.xml", settings_xml.as_bytes());
        zip.add_file("word/header1.xml", header1_xml.as_bytes());
        zip.add_file("word/header2.xml", header2_xml.as_bytes());
        if !seals.is_empty() {
            zip.add_file("word/_rels/header1.xml.rels", build_header1_rels_xml(&seals).as_bytes());
            for slot in seals.slots() {
                zip.add_file(&format!("word/media/{}", slot.media_name()), &slot.image.bytes);
            }
        }
        zip.add_file("docProps/core.xml", core_props_xml.as_bytes());
        zip.add_file("docProps/app.xml", app_props_xml.as_bytes());
        Ok(zip.finish())
    }
}

impl Exporter for DocxExporter {
    fn format(&self) -> ExportFormat {
        ExportFormat::Docx
    }

    fn export_bytes(&self, doc: &MfrDocument, metrics: &LayoutMetrics) -> Result<Vec<u8>> {
        self.render_bytes(doc, metrics)
    }
}

// ---------------------------------------------------------------------------
// Document geometry & typography context
// ---------------------------------------------------------------------------

/// Where the layout engine starts a new page explicitly (mirrored with page breaks here).
#[derive(Debug, Clone, Default)]
struct PageBreaks {
    /// Attachment list on its own page (`# Attachments (listed on next page)`).
    attachments: bool,
    /// Distribution list on its own page (`DISTRIBUTION (listed on next page)`).
    distribution: bool,
    /// Indorsements starting on a separate page (p. 183 heading).
    indorsements: Vec<usize>,
}

#[derive(Clone)]
struct DocxContext {
    font_size_pt: f32,
    half_pts: u32,
    line_height_twips: u32,
    left_twips: u32,
    right_twips: u32,
    bottom_twips: u32,
    top_margin_twips: u32,
    first_page_date_before_twips: u32,
    printable_width_twips: u32,
    printable_width_pt: f32,
    sig_indent_twips: u32,
    page_count: usize,
    /// Set once page 1's section (with widened margins) has been closed by a section break.
    sections_split: std::cell::Cell<bool>,
    /// Element the layout engine starts page 2 with (see [`FlowAnchor`]).
    natural_break: Option<FlowAnchor>,
}

impl DocxContext {
    fn new(doc: &MfrDocument, metrics: &LayoutMetrics, font_size_pt: f32, page_count: usize) -> Self {
        let lh_pt = line_height_pt(font_size_pt);
        let lh_twips = pt_to_twips(lh_pt);
        let half_pts = (font_size_pt * 2.0).round() as u32;

        let left_twips = pt_to_twips(metrics.margins.left_pt);
        let right_twips = pt_to_twips(metrics.margins.right_pt);
        let bottom_twips = pt_to_twips(metrics.margins.bottom_pt);
        let printable_width_twips = LETTER_WIDTH_TWIPS.saturating_sub(left_twips + right_twips);
        let printable_width_pt = printable_width_twips as f32 / TWIPS_PER_PT;

        // Continuation pages start 4 lines below the 0.5" page number.
        let cont_top_twips = pt_to_twips(continuation_text_top(lh_pt));
        let date_top_twips = pt_to_twips(metrics.margins.top_to_date_pt);

        let (top_margin_twips, first_page_date_before_twips) = match doc.kind {
            DocumentKind::MfrExplanatoryNote | DocumentKind::MfrCompactNote => {
                (1_440, 0)
            }
            _ => {
                let top = cont_top_twips.min(date_top_twips);
                (top, date_top_twips.saturating_sub(top))
            }
        };

        // 4.5" from physical left page edge, expressed relative to the left margin.
        let sig_indent_twips = SIGNATURE_X_TWIPS.saturating_sub(left_twips);

        Self {
            font_size_pt,
            half_pts,
            line_height_twips: lh_twips,
            left_twips,
            right_twips,
            bottom_twips,
            top_margin_twips,
            first_page_date_before_twips,
            printable_width_twips,
            printable_width_pt,
            sig_indent_twips,
            page_count,
            sections_split: std::cell::Cell::new(false),
            natural_break: None,
        }
    }

    /// `true` once page 1's widened-margin section has been closed: later paragraphs sit on
    /// continuation pages with 1" margins.
    fn on_continuation_margins(&self) -> bool {
        self.sections_split.get() && self.has_widened_margins()
    }

    /// Signature / authority-line indent (4.5" from the page edge) for the current section.
    fn sig_indent(&self) -> u32 {
        if self.on_continuation_margins() {
            SIGNATURE_X_TWIPS - CONTINUATION_MARGIN_TWIPS
        } else {
            self.sig_indent_twips
        }
    }

    /// Printable width (twips) of the current section.
    fn printable_twips(&self) -> u32 {
        if self.on_continuation_margins() {
            LETTER_WIDTH_TWIPS - 2 * CONTINUATION_MARGIN_TWIPS
        } else {
            self.printable_width_twips
        }
    }

    /// Printable width (points) of the current section.
    fn printable_pt(&self) -> f32 {
        self.printable_twips() as f32 / TWIPS_PER_PT
    }

    /// Closes page 1's section right before `anchor` when the layout engine starts page 2
    /// there (natural overflow), so continuation pages get 1" margins.
    fn natural_break_before(&self, out: &mut String, anchor: FlowAnchor) {
        if self.natural_break == Some(anchor) {
            begin_new_page(out, self);
        }
    }

    /// `true` when page 1 uses widened (short-memo) margins that continuation pages drop.
    fn has_widened_margins(&self) -> bool {
        self.left_twips != CONTINUATION_MARGIN_TWIPS || self.right_twips != CONTINUATION_MARGIN_TWIPS
    }

    /// The same context with the 1" continuation-page margins (AFH 33-337 p. 179).
    fn continuation(&self) -> Self {
        let mut c = self.clone();
        c.left_twips = CONTINUATION_MARGIN_TWIPS;
        c.right_twips = CONTINUATION_MARGIN_TWIPS;
        c.printable_width_twips = LETTER_WIDTH_TWIPS - 2 * CONTINUATION_MARGIN_TWIPS;
        c.printable_width_pt = c.printable_width_twips as f32 / TWIPS_PER_PT;
        c.sig_indent_twips = SIGNATURE_X_TWIPS - CONTINUATION_MARGIN_TWIPS;
        c
    }

    /// `<w:sectPr>` for page 1's section (`first`) or for the final section.
    fn section_props_xml(&self, first: bool) -> String {
        let split = self.sections_split.get();
        let (headers, margins, title_pg) = if first || !split {
            (
                "<w:headerReference w:type=\"first\" r:id=\"rId3\"/><w:headerReference w:type=\"default\" r:id=\"rId4\"/>",
                (self.left_twips, self.right_twips),
                "<w:titlePg/>",
            )
        } else {
            (
                "<w:headerReference w:type=\"default\" r:id=\"rId4\"/>",
                (CONTINUATION_MARGIN_TWIPS, CONTINUATION_MARGIN_TWIPS),
                "",
            )
        };
        format!(
            "<w:sectPr>{headers}\
             <w:pgSz w:w=\"{LETTER_WIDTH_TWIPS}\" w:h=\"{LETTER_HEIGHT_TWIPS}\"/>\
             <w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"{HEADER_TOP_TWIPS}\" w:footer=\"{HEADER_TOP_TWIPS}\" w:gutter=\"0\"/>\
             {title_pg}</w:sectPr>",
            self.top_margin_twips, margins.1, self.bottom_twips, margins.0
        )
    }

    fn text_twips(&self, text: &str) -> u32 {
        pt_to_twips(text_width_pt(text, self.font_size_pt))
    }

    fn one_line(&self) -> u32 {
        self.line_height_twips
    }

    /// Indent (from the left margin) of a lone signature block and its authority line:
    /// 4.5", or further left when the name line would not fit on one line before the right
    /// margin (AFH 33-337 p. 171). Same rule as the layout engine.
    /// Uses the current section's margins (1" once page 1's section has been closed).
    fn single_signature_indent(&self, name_line: &str) -> u32 {
        let (left, right) = if self.on_continuation_margins() {
            (CONTINUATION_MARGIN_TWIPS, CONTINUATION_MARGIN_TWIPS)
        } else {
            (self.left_twips, self.right_twips)
        };
        let left_pt = left as f32 / TWIPS_PER_PT;
        let right_pt = (LETTER_WIDTH_TWIPS - right) as f32 / TWIPS_PER_PT;
        let x_pt = single_signature_x_pt(name_line, left_pt, right_pt, self.font_size_pt);
        pt_to_twips(x_pt).saturating_sub(left)
    }

    fn lines(&self, n: u32) -> u32 {
        self.line_height_twips.saturating_mul(n)
    }

    fn rpr_xml(&self, underline: bool) -> String {
        let mut s = format!(
            "<w:rPr><w:rFonts w:ascii=\"Times New Roman\" w:hAnsi=\"Times New Roman\" w:cs=\"Times New Roman\"/><w:color w:val=\"000000\"/><w:sz w:val=\"{hp}\"/><w:szCs w:val=\"{hp}\"/>",
            hp = self.half_pts
        );
        if underline {
            s.push_str("<w:u w:val=\"single\"/>");
        }
        s.push_str("</w:rPr>");
        s
    }
}

fn pt_to_twips(pt: f32) -> u32 {
    (pt * TWIPS_PER_PT).round().max(0.0) as u32
}

// ---------------------------------------------------------------------------
// Body XML builders
// ---------------------------------------------------------------------------

fn build_document_xml(doc: &MfrDocument, ctx: &DocxContext, pages: &PageBreaks) -> String {
    let mut body = String::with_capacity(8192);

    match doc.kind {
        DocumentKind::MfrCompactNote => build_compact_note_body(&mut body, doc, ctx),
        DocumentKind::MfrExplanatoryNote => {
            build_explanatory_note_body(&mut body, doc, ctx, pages)
        }
        DocumentKind::MfrSeparatePage
        | DocumentKind::OfficialMemo
        | DocumentKind::InTurnMemo
        | DocumentKind::IndorsementMemo
        | DocumentKind::DecisionMemo => build_standard_memo_body(&mut body, doc, ctx, pages),
    }

    // WordprocessingML requires a paragraph after a trailing table (the dual-signature table
    // can be the last block of the body); a 1 pt exact-height paragraph keeps Word from
    // "repairing" the file without adding visible space or a spurious page.
    if body.ends_with("</w:tbl>") {
        body.push_str(
            "<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/></w:pPr></w:p>",
        );
    }

    // Section properties: US Letter, dynamic margins, differentFirstPage headers. When page 1
    // was closed by a section break the final section carries the 1" continuation margins.
    body.push_str(&ctx.section_props_xml(false));

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
                     xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <w:body>{body}</w:body>\
         </w:document>"
    )
}

fn build_standard_memo_body(out: &mut String, doc: &MfrDocument, ctx: &DocxContext, pages: &PageBreaks) {
    // 1. Date: 1.75" from top on Page 1, flush right.
    let date_text = doc.formatted_date();
    write_paragraph(
        out,
        &ParaSpec {
            space_before: ctx.first_page_date_before_twips,
            align: Align::Right,
            keep_next: true,
            ..Default::default()
        },
        &[RunSpec::plain(&date_text)],
        ctx,
    );

    // 2. MEMORANDUM FOR (2nd line below Date = 1 blank line).
    let mem_for_tab = ctx.text_twips("MEMORANDUM FOR  ");
    let recipients: Vec<&str> = if doc.memorandum_for.is_empty() {
        vec!["RECORD"]
    } else {
        doc.memorandum_for
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let recipients = if recipients.is_empty() {
        vec!["RECORD"]
    } else {
        recipients
    };

    write_memorandum_for(out, &recipients, mem_for_tab, ctx);

    if doc.kind == DocumentKind::InTurnMemo {
        let already_has_in_turn = recipients
            .last()
            .is_some_and(|r| r.eq_ignore_ascii_case("IN TURN"));
        if !already_has_in_turn {
            write_paragraph(
                out,
                &ParaSpec {
                    indent_left: mem_for_tab,
                    keep_next: true,
                    ..Default::default()
                },
                &[RunSpec::plain("IN TURN")],
                ctx,
            );
        }
    }

    // 3. Optional ATTENTION: / ATTN: / THROUGH: aligned directly under first addressee.
    if let Some(attn) = doc.attention.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let formatted = format_attention_line(attn);
        write_paragraph(
            out,
            &ParaSpec {
                indent_left: mem_for_tab,
                keep_next: true,
                ..Default::default()
            },
            &[RunSpec::plain(&formatted)],
            ctx,
        );
    }

    // 4. FROM: (omitted on MFR variants per AFH 33-337 p. 188), ORG/SYMBOL in uppercase.
    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        let org_upper = from.org_symbol.trim().to_uppercase();
        let org = org_upper.as_str();
        if !org.is_empty() {
            let from_tab = ctx.text_twips("FROM:  ");
            write_paragraph(
                out,
                &ParaSpec {
                    space_before: ctx.one_line(),
                    indent_left: from_tab,
                    hanging: from_tab,
                    tabs: vec![TabStop::left(from_tab)],
                    keep_next: true,
                    ..Default::default()
                },
                &[RunSpec::plain("FROM:"), RunSpec::tab(), RunSpec::plain(org)],
                ctx,
            );

            for extra in [&from.street_address, &from.city_state_zip]
                .into_iter()
                .flatten()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                write_paragraph(
                    out,
                    &ParaSpec {
                        indent_left: from_tab,
                        keep_next: true,
                        ..Default::default()
                    },
                    &[RunSpec::plain(extra)],
                    ctx,
                );
            }
        }
    }

    // 5. SUBJECT: (2nd line below FROM: or MEMORANDUM FOR; hanging indent under first word).
    let subject = format_subject_with_suspense(doc);
    if !subject.is_empty() {
        let subj_tab = ctx.text_twips("SUBJECT:  ");
        write_paragraph(
            out,
            &ParaSpec {
                space_before: ctx.one_line(),
                indent_left: subj_tab,
                hanging: subj_tab,
                tabs: vec![TabStop::left(subj_tab)],
                keep_next: true,
                ..Default::default()
            },
            &[
                RunSpec::plain("SUBJECT:"),
                RunSpec::tab(),
                RunSpec::plain(&subject),
            ],
            ctx,
        );
    }

    // 6. Optional Reference: / References:
    write_references(out, doc, ctx);

    // 7. Body paragraphs (glue final paragraph to authority/signature block to prevent orphan sig).
    let has_sig_or_auth = has_authority_or_signature(doc);
    write_body_paragraphs(out, &doc.paragraphs, ctx, has_sig_or_auth, true);

    // 8. Optional Authority Line + Signature Block(s).
    ctx.natural_break_before(out, FlowAnchor::Signature);
    let has_sig_section = write_authority_and_signatures(
        out,
        doc.authority_line.as_deref(),
        doc.dual_signature_left.as_ref(),
        doc.signature.as_ref(),
        ctx,
    );

    // 9. Closing elements (Attachments, cc:, DISTRIBUTION:, AFD, overflow list pages, Indorsements).
    write_closing_elements(out, doc, ctx, has_sig_section, pages);
}

fn build_explanatory_note_body(
    out: &mut String,
    doc: &MfrDocument,
    ctx: &DocxContext,
    pages: &PageBreaks,
) {
    // Header: `MEMO FOR RECORD` flush left + short date flush right; the record-copy markers
    // `MR ATTACHED` / `MR ON REVERSE` carry no date (p. 188).
    let header = explanatory_header(doc);
    let short_date = format_date(doc.date, DateFormat::MilitaryShort);
    let runs = if header == "MEMO FOR RECORD" {
        vec![RunSpec::plain(header), RunSpec::tab(), RunSpec::plain(&short_date)]
    } else {
        vec![RunSpec::plain(header)]
    };
    write_paragraph(
        out,
        &ParaSpec {
            tabs: vec![TabStop::right(ctx.printable_twips())],
            keep_next: true,
            ..Default::default()
        },
        &runs,
        ctx,
    );

    write_references(out, doc, ctx);

    let has_sig = doc.signature.is_some();
    write_body_paragraphs(out, &doc.paragraphs, ctx, has_sig, true);

    let has_sig_section = write_note_signoff(
        out,
        doc.dual_signature_left.as_ref(),
        doc.signature.as_ref(),
        None,
        ctx,
    );

    write_closing_elements(out, doc, ctx, has_sig_section, pages);
}

fn build_compact_note_body(out: &mut String, doc: &MfrDocument, ctx: &DocxContext) {
    let body_text = doc
        .paragraphs
        .iter()
        .map(|p| p.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("  ");

    // `MR:  <text>` wrapping flush left (AFH 33-337 p. 188).
    let full = if body_text.is_empty() {
        "MR:".to_string()
    } else {
        format!("MR:  {body_text}")
    };
    write_paragraph(
        out,
        &ParaSpec {
            keep_next: true,
            widow_control: true,
            ..Default::default()
        },
        &[RunSpec::plain(&full)],
        ctx,
    );

    // Last name, then the `DD Mmm` date, immediately below the text at 4.5" (as in the layout).
    let short_date = doc.date.format("%-d %b").to_string();
    write_note_signoff(
        out,
        doc.dual_signature_left.as_ref(),
        doc.signature.as_ref(),
        Some(&short_date),
        ctx,
    );
}

/// Last-name sign-off of the note MFRs (AFH 33-337 p. 188), directly below the text: an
/// optional `//SIGNED//` row, the last name(s) and, for compact notes, the `DD Mmm` date.
/// The primary signer sits at 4.5"; an optional junior signer signs at the left margin on
/// the same rows. Returns `true` when anything was written.
fn write_note_signoff(
    out: &mut String,
    junior: Option<&SignatureBlock>,
    primary: Option<&SignatureBlock>,
    date: Option<&str>,
    ctx: &DocxContext,
) -> bool {
    let name_of = |s: Option<&SignatureBlock>| s.map(|s| extract_last_name(&s.name_line));
    let stamped = |s: Option<&SignatureBlock>| s.is_some_and(|s| s.electronic_signed_stamp);
    // (junior text, primary text) per row.
    let mut rows: Vec<(String, String)> = Vec::new();
    if stamped(junior) || stamped(primary) {
        let stamp = |s: Option<&SignatureBlock>| {
            if stamped(s) { "//SIGNED//".to_string() } else { String::new() }
        };
        rows.push((stamp(junior), stamp(primary)));
    }
    if junior.is_some() || primary.is_some() {
        rows.push((name_of(junior).unwrap_or_default(), name_of(primary).unwrap_or_default()));
    }
    if let Some(date) = date {
        rows.push((
            if junior.is_some() { date.to_string() } else { String::new() },
            if primary.is_some() || junior.is_none() { date.to_string() } else { String::new() },
        ));
    }
    let last = rows.len().saturating_sub(1);
    for (idx, (j, p)) in rows.iter().enumerate() {
        let spec = ParaSpec {
            indent_left: if junior.is_none() { ctx.sig_indent() } else { 0 },
            tabs: if junior.is_some() && primary.is_some() {
                vec![TabStop::left(ctx.sig_indent())]
            } else {
                Vec::new()
            },
            keep_next: idx < last,
            keep_lines: true,
            ..Default::default()
        };
        let mut runs: Vec<RunSpec<'_>> = Vec::new();
        if junior.is_some() {
            runs.push(RunSpec::plain(j));
        }
        if junior.is_some() && primary.is_some() {
            runs.push(RunSpec::tab());
        }
        if primary.is_some() || junior.is_none() {
            runs.push(RunSpec::plain(p));
        }
        write_paragraph(out, &spec, &runs, ctx);
    }
    !rows.is_empty()
}

fn write_references(out: &mut String, doc: &MfrDocument, ctx: &DocxContext) {
    if doc.references.is_empty() {
        return;
    }

    if let [single] = doc.references.as_slice() {
        let citation = format_reference_citation(single);
        if citation.is_empty() {
            return;
        }
        let ref_tab = ctx.text_twips("Reference:  ");
        write_paragraph(
            out,
            &ParaSpec {
                space_before: ctx.one_line(),
                indent_left: ref_tab,
                hanging: ref_tab,
                tabs: vec![TabStop::left(ref_tab)],
                keep_next: true,
                ..Default::default()
            },
            &[
                RunSpec::plain("Reference:"),
                RunSpec::tab(),
                RunSpec::plain(&citation),
            ],
            ctx,
        );
        return;
    }

    let refs_tab = ctx.text_twips("References:  ");
    for (idx, item) in doc.references.iter().enumerate() {
        let citation = format_reference_citation(item);
        let letter = format!("({})", index_to_alpha(idx + 1));
        let letter_gap = ctx.text_twips(&format!("{letter} "));
        let text_tab = refs_tab + letter_gap;

        if idx == 0 {
            write_paragraph(
                out,
                &ParaSpec {
                    space_before: ctx.one_line(),
                    indent_left: text_tab,
                    hanging: text_tab,
                    tabs: vec![TabStop::left(refs_tab), TabStop::left(text_tab)],
                    keep_next: true,
                    ..Default::default()
                },
                &[
                    RunSpec::plain("References:"),
                    RunSpec::tab(),
                    RunSpec::plain(&letter),
                    RunSpec::tab(),
                    RunSpec::plain(&citation),
                ],
                ctx,
            );
        } else {
            write_paragraph(
                out,
                &ParaSpec {
                    indent_left: text_tab,
                    hanging: letter_gap,
                    tabs: vec![TabStop::left(text_tab)],
                    keep_next: true,
                    ..Default::default()
                },
                &[
                    RunSpec::plain(&letter),
                    RunSpec::tab(),
                    RunSpec::plain(&citation),
                ],
                ctx,
            );
        }
    }
}

/// Emits 7-level AFH 33-337 body paragraphs with first-line-only indent, flush-left wrap
/// (`w:left="0"`), underlined Level 5/6 labels, and widow/orphan protection.
fn write_body_paragraphs(
    out: &mut String,
    paragraphs: &[Paragraph],
    ctx: &DocxContext,
    glue_last_to_next: bool,
    main_body: bool,
) {
    if paragraphs.is_empty() {
        return;
    }

    let labels = compute_paragraph_labels(paragraphs);

    // Pre-compute nominal text-start offsets in twips, updated dynamically as each depth appears
    // (mirroring `mfr_layout::paragraph_blocks`).
    let sep_twips = ctx.text_twips(LABEL_SEPARATOR);
    let mut text_starts = [0u32; 7];
    let mut cursor = 0u32;
    for (d, nominal) in NOMINAL_LABELS.iter().enumerate() {
        cursor += ctx.text_twips(nominal) + sep_twips;
        text_starts[d] = cursor;
    }

    let last_idx = paragraphs.len() - 1;
    for (idx, (para, label)) in paragraphs.iter().zip(labels).enumerate() {
        if main_body {
            ctx.natural_break_before(out, FlowAnchor::BodyParagraph { index: idx, split: false });
        }
        let depth = usize::from(para.depth).min(6);
        let label_indent = if depth == 0 { 0 } else { text_starts[depth - 1] };
        let text_indent = if label.text.is_empty() {
            label_indent
        } else {
            label_indent + ctx.text_twips(&label.text) + sep_twips
        };
        text_starts[depth] = text_indent;

        let text = para.text.trim();
        // Estimate line count to avoid splitting short (< 4 lines) paragraphs across pages.
        let first_line_w_pt = (ctx.printable_pt() - text_indent as f32 / TWIPS_PER_PT).max(72.0);
        let est_lines = wrap_text(text, first_line_w_pt, ctx.printable_pt(), ctx.font_size_pt).len();
        let keep_lines = est_lines < 4;
        let keep_next = glue_last_to_next && idx == last_idx;

        if label.text.is_empty() {
            write_paragraph(
                out,
                &ParaSpec {
                    space_before: ctx.one_line(),
                    indent_left: 0,
                    first_line: label_indent,
                    keep_next,
                    keep_lines,
                    widow_control: true,
                    ..Default::default()
                },
                &[RunSpec::plain(text)],
                ctx,
            );
        } else {
            let label_run = if label.underlined {
                RunSpec::underlined(&label.text)
            } else {
                RunSpec::plain(&label.text)
            };
            write_paragraph(
                out,
                &ParaSpec {
                    space_before: ctx.one_line(),
                    indent_left: 0,
                    first_line: label_indent,
                    tabs: vec![TabStop::left(text_indent)],
                    keep_next,
                    keep_lines,
                    widow_control: true,
                    ..Default::default()
                },
                &[label_run, RunSpec::tab(), RunSpec::plain(text)],
                ctx,
            );
        }
    }
}

fn has_authority_or_signature(doc: &MfrDocument) -> bool {
    doc.authority_line
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || doc.signature.is_some()
        || doc.dual_signature_left.is_some()
}

/// Emits the optional Authority Line and single or dual Signature Block(s) with
/// `keepNext`/`keepLines` orphan protection. Returns `true` if any lines were written.
fn write_authority_and_signatures(
    out: &mut String,
    authority_line: Option<&str>,
    dual_left: Option<&SignatureBlock>,
    primary: Option<&SignatureBlock>,
    ctx: &DocxContext,
) -> bool {
    let authority = authority_line.map(str::trim).filter(|s| !s.is_empty());
    let has_any_sig = primary.is_some() || dual_left.is_some();
    // A lone signer whose name line is too long moves the whole block (and the authority
    // line) left of 4.5" (p. 171); with dual signatures the columns stay at 1.0" / 4.5".
    let sig_indent = match (dual_left, primary) {
        (None, Some(sig)) => ctx.single_signature_indent(&sig.name_line),
        _ => ctx.sig_indent(),
    };

    if !has_any_sig {
        if let Some(auth) = authority {
            let upper = auth.to_uppercase();
            write_paragraph(
                out,
                &ParaSpec {
                    space_before: ctx.one_line(),
                    indent_left: sig_indent,
                    keep_lines: true,
                    ..Default::default()
                },
                &[RunSpec::plain(&upper)],
                ctx,
            );
            return true;
        }
        return false;
    }

    // Authority line: 2nd line below last line of text (1 blank line), at 4.5", glued to sig block.
    if let Some(auth) = authority {
        let upper = auth.to_uppercase();
        write_paragraph(
            out,
            &ParaSpec {
                space_before: ctx.one_line(),
                indent_left: sig_indent,
                keep_next: true,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(&upper)],
            ctx,
        );
    }

    // 5th line below last text / authority line (4 blank lines before name, or 3 blank lines
    // before //SIGNED//).
    let blank_lines_before_name = 4;

    match (dual_left, primary) {
        (Some(left_sig), Some(right_sig)) => {
            write_dual_signature_table(out, left_sig, right_sig, blank_lines_before_name, ctx);
        }
        (None, Some(sig)) => {
            write_single_signature_block(out, sig, sig_indent, blank_lines_before_name, ctx);
        }
        (Some(sig), None) => {
            write_single_signature_block(out, sig, 0, blank_lines_before_name, ctx);
        }
        (None, None) => {}
    }

    true
}

fn signature_lines(sig: &SignatureBlock) -> Vec<String> {
    let mut lines = Vec::new();
    for line in [
        Some(sig.name_line.trim()),
        Some(sig.title_or_office_line.trim()),
        sig.organization_line.as_deref().map(str::trim),
    ]
    .into_iter()
    .flatten()
    {
        if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    lines
}

fn write_single_signature_block(
    out: &mut String,
    sig: &SignatureBlock,
    base_indent_twips: u32,
    blank_lines_before_name: u32,
    ctx: &DocxContext,
) {
    let lines = signature_lines(sig);
    let mut next_before = ctx.lines(blank_lines_before_name);

    if sig.electronic_signed_stamp {
        let stamp_before = ctx.lines(blank_lines_before_name.saturating_sub(1));
        write_paragraph(
            out,
            &ParaSpec {
                space_before: stamp_before,
                indent_left: base_indent_twips,
                keep_next: !lines.is_empty(),
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain("//SIGNED//")],
            ctx,
        );
        next_before = 0;
    }

    let last = lines.len().saturating_sub(1);
    for (idx, line) in lines.iter().enumerate() {
        // AFH 33-337 p. 170: long signature lines wrap indented under the 3rd character.
        let two_chars: String = line.chars().take(2).collect();
        let hang = ctx.text_twips(&two_chars);
        write_paragraph(
            out,
            &ParaSpec {
                space_before: if idx == 0 { next_before } else { 0 },
                indent_left: base_indent_twips + hang,
                hanging: hang,
                keep_next: idx < last,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(line)],
            ctx,
        );
    }
}

/// Emits a borderless 2-column table placing the junior signature at the left margin and the
/// senior signature at exactly `4.5"` from the left edge of the page.
fn write_dual_signature_table(
    out: &mut String,
    left_sig: &SignatureBlock,
    right_sig: &SignatureBlock,
    blank_lines_before_name: u32,
    ctx: &DocxContext,
) {
    let (left_twips, right_twips) = if ctx.on_continuation_margins() {
        (CONTINUATION_MARGIN_TWIPS, CONTINUATION_MARGIN_TWIPS)
    } else {
        (ctx.left_twips, ctx.right_twips)
    };
    let left_pt = left_twips as f32 / TWIPS_PER_PT;
    let right_pt = (LETTER_WIDTH_TWIPS - right_twips) as f32 / TWIPS_PER_PT;
    let (_, primary_x_pt, _) =
        dual_signature_columns_pt(left_sig, right_sig, left_pt, right_pt, ctx.font_size_pt);
    let col1_w = pt_to_twips(primary_x_pt)
        .saturating_sub(left_twips)
        .max(1_440);
    let col2_w = ctx.printable_twips().saturating_sub(col1_w).max(1_440);
    let total_w = col1_w + col2_w;
    let either_stamped = left_sig.electronic_signed_stamp || right_sig.electronic_signed_stamp;

    out.push_str(&format!(
        "<w:tbl>\
         <w:tblPr>\
           <w:tblW w:w=\"{total_w}\" w:type=\"dxa\"/>\
           <w:tblBorders>\
             <w:top w:val=\"none\" w:sz=\"0\" w:space=\"0\" w:color=\"auto\"/>\
             <w:left w:val=\"none\" w:sz=\"0\" w:space=\"0\" w:color=\"auto\"/>\
             <w:bottom w:val=\"none\" w:sz=\"0\" w:space=\"0\" w:color=\"auto\"/>\
             <w:right w:val=\"none\" w:sz=\"0\" w:space=\"0\" w:color=\"auto\"/>\
             <w:insideH w:val=\"none\" w:sz=\"0\" w:space=\"0\" w:color=\"auto\"/>\
             <w:insideV w:val=\"none\" w:sz=\"0\" w:space=\"0\" w:color=\"auto\"/>\
           </w:tblBorders>\
           <w:tblLayout w:type=\"fixed\"/>\
           <w:tblCellMar>\
             <w:top w:w=\"0\" w:type=\"dxa\"/>\
             <w:left w:w=\"0\" w:type=\"dxa\"/>\
             <w:bottom w:w=\"0\" w:type=\"dxa\"/>\
             <w:right w:w=\"0\" w:type=\"dxa\"/>\
           </w:tblCellMar>\
         </w:tblPr>\
         <w:tblGrid>\
           <w:gridCol w:w=\"{col1_w}\"/>\
           <w:gridCol w:w=\"{col2_w}\"/>\
         </w:tblGrid>\
         <w:tr><w:trPr><w:cantSplit/></w:trPr>"
    ));

    // Junior (left) cell with right gutter so it never collides with 4.5" column.
    out.push_str(&format!(
        "<w:tc><w:tcPr>\
           <w:tcW w:w=\"{col1_w}\" w:type=\"dxa\"/>\
           <w:tcMar><w:right w:w=\"{DUAL_SIGNATURE_GUTTER_TWIPS}\" w:type=\"dxa\"/></w:tcMar>\
           <w:vAlign w:val=\"top\"/>\
         </w:tcPr>"
    ));
    write_dual_cell_paragraphs(out, left_sig, either_stamped, blank_lines_before_name, ctx);
    out.push_str("</w:tc>");

    // Senior (right) cell starting at exact 4.5" from left edge of page.
    out.push_str(&format!(
        "<w:tc><w:tcPr>\
           <w:tcW w:w=\"{col2_w}\" w:type=\"dxa\"/>\
           <w:vAlign w:val=\"top\"/>\
         </w:tcPr>"
    ));
    write_dual_cell_paragraphs(out, right_sig, either_stamped, blank_lines_before_name, ctx);
    out.push_str("</w:tc></w:tr></w:tbl>");
}

fn write_dual_cell_paragraphs(
    out: &mut String,
    sig: &SignatureBlock,
    align_with_stamp_row: bool,
    blank_lines_before_name: u32,
    ctx: &DocxContext,
) {
    let lines = signature_lines(sig);
    let mut next_before = ctx.lines(blank_lines_before_name);

    if align_with_stamp_row {
        let stamp_before = ctx.lines(blank_lines_before_name.saturating_sub(1));
        let stamp_text = if sig.electronic_signed_stamp {
            "//SIGNED//"
        } else {
            ""
        };
        let runs: Vec<RunSpec<'_>> = if stamp_text.is_empty() {
            Vec::new()
        } else {
            vec![RunSpec::plain(stamp_text)]
        };
        write_paragraph(
            out,
            &ParaSpec {
                space_before: stamp_before,
                keep_next: !lines.is_empty(),
                keep_lines: true,
                ..Default::default()
            },
            &runs,
            ctx,
        );
        next_before = 0;
    }

    if lines.is_empty() {
        // OOXML requires every table cell to contain at least one <w:p>.
        if !align_with_stamp_row {
            write_paragraph(out, &ParaSpec::default(), &[], ctx);
        }
        return;
    }

    let last = lines.len() - 1;
    for (idx, line) in lines.iter().enumerate() {
        let two_chars: String = line.chars().take(2).collect();
        let hang = ctx.text_twips(&two_chars);
        write_paragraph(
            out,
            &ParaSpec {
                space_before: if idx == 0 { next_before } else { 0 },
                indent_left: hang,
                hanging: hang,
                keep_next: idx < last,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(line)],
            ctx,
        );
    }
}

/// Starts a new page for an overflow list or a separate-page indorsement. The first such
/// break closes page 1's section (widened margins) with a section break so continuation
/// pages use 1" margins (AFH 33-337 p. 179); returns `true` when the caller must still
/// request `pageBreakBefore` itself.
fn begin_new_page(out: &mut String, ctx: &DocxContext) -> bool {
    if ctx.sections_split.get() || !ctx.has_widened_margins() {
        return true;
    }
    out.push_str("<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/>");
    out.push_str(&ctx.section_props_xml(true));
    out.push_str("</w:pPr></w:p>");
    ctx.sections_split.set(true);
    false
}

fn write_closing_elements(
    out: &mut String,
    doc: &MfrDocument,
    ctx: &DocxContext,
    has_sig_section: bool,
    pages: &PageBreaks,
) {
    let has_atch = !doc.attachments.is_empty();

    // Attachments (3rd line below signature block = 2 blank lines).
    if has_atch {
        ctx.natural_break_before(out, FlowAnchor::Attachments);
        let gap = if has_sig_section {
            ctx.lines(2)
        } else {
            ctx.one_line()
        };
        if pages.attachments {
            let notice = if doc.attachments.len() == 1 {
                "Attachment (listed on next page)".to_string()
            } else {
                format!("{} Attachments (listed on next page)", doc.attachments.len())
            };
            write_paragraph(
                out,
                &ParaSpec {
                    space_before: gap,
                    keep_lines: true,
                    ..Default::default()
                },
                &[RunSpec::plain(&notice)],
                ctx,
            );
        } else {
            write_attachment_list(out, doc, gap, ctx);
        }
    }

    // Courtesy copies (`cc:`): 2nd line below Attachments (1 blank line), or 3rd line below sig (2 blank lines).
    if !doc.courtesy_copies.is_empty() {
        ctx.natural_break_before(out, FlowAnchor::CourtesyCopies);
        let gap = if has_atch || !has_sig_section {
            ctx.one_line()
        } else {
            ctx.lines(2)
        };
        write_paragraph(
            out,
            &ParaSpec {
                space_before: gap,
                keep_next: true,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain("cc:")],
            ctx,
        );
        let last = doc.courtesy_copies.len() - 1;
        for (idx, cc) in doc.courtesy_copies.iter().enumerate() {
            let line = match cc.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(note) => format!("{} {note}", cc.recipient.trim()),
                None => cc.recipient.trim().to_string(),
            };
            write_paragraph(
                out,
                &ParaSpec {
                    keep_next: idx < last,
                    keep_lines: true,
                    ..Default::default()
                },
                &[RunSpec::plain(&line)],
                ctx,
            );
        }
    }

    // Distribution (`DISTRIBUTION:`): 2nd line below Attachments/cc: (1 blank line), or 3rd
    // line below sig. Never split: `DISTRIBUTION (listed on next page)` on overflow (p. 173).
    if !doc.distribution.is_empty() {
        ctx.natural_break_before(out, FlowAnchor::Distribution);
        let prior = has_atch || !doc.courtesy_copies.is_empty();
        let gap = if prior || !has_sig_section {
            ctx.one_line()
        } else {
            ctx.lines(2)
        };
        if pages.distribution {
            write_paragraph(
                out,
                &ParaSpec {
                    space_before: gap,
                    keep_lines: true,
                    ..Default::default()
                },
                &[RunSpec::plain("DISTRIBUTION (listed on next page)")],
                ctx,
            );
        } else {
            write_distribution_list(out, doc, gap, false, ctx);
        }
    }

    // Optional Automated File Designator (AFD), part of the basic memorandum's closing.
    if let Some(afd) = doc
        .automated_file_designator
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ctx.natural_break_before(out, FlowAnchor::FileDesignator);
        let prior = has_atch || !doc.courtesy_copies.is_empty() || !doc.distribution.is_empty();
        let gap = if prior || !has_sig_section {
            ctx.one_line()
        } else {
            ctx.lines(2)
        };
        write_paragraph(
            out,
            &ParaSpec {
                space_before: gap,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(afd)],
            ctx,
        );
    }

    // Approver decision blocks (request / decision memorandums), as in the layout engine:
    // the first on the 3rd line below the closing elements (2nd line below the signature
    // block when there are none). Explanatory notes never carry them.
    if doc.kind != DocumentKind::MfrExplanatoryNote {
        let has_closing = has_atch
            || !doc.courtesy_copies.is_empty()
            || !doc.distribution.is_empty()
            || doc
                .automated_file_designator
                .as_deref()
                .is_some_and(|a| !a.trim().is_empty());
        for (k, decision) in doc.decision_blocks.iter().enumerate() {
            ctx.natural_break_before(out, FlowAnchor::Decision(k));
            let gap = if k > 0 || has_closing { ctx.lines(2) } else { ctx.one_line() };
            write_decision_block(out, doc, decision, gap, ctx);
        }
    }

    // Overflow lists on their own continuation pages, right after the basic memorandum and
    // ahead of any indorsement (AFH 33-337 pp. 171, 173), as in the layout engine.
    let cont = ctx.continuation();
    if has_atch && pages.attachments {
        let page_break = begin_new_page(out, ctx);
        let c = if ctx.sections_split.get() { &cont } else { ctx };
        write_attachment_list_on_new_page(out, doc, page_break, c);
    }
    if !doc.distribution.is_empty() && pages.distribution {
        let page_break = begin_new_page(out, ctx);
        let c = if ctx.sections_split.get() { &cont } else { ctx };
        write_distribution_list(out, doc, 0, page_break, c);
    }

    // Indorsements (`1st Ind`, `2d Ind`, ...) for IndorsementMemo or whenever populated.
    for (k, ind) in doc.indorsements.iter().enumerate() {
        let separate = pages.indorsements.contains(&k);
        if !separate {
            ctx.natural_break_before(out, FlowAnchor::Indorsement(k));
        }
        let page_break = separate && begin_new_page(out, ctx);
        let c = if ctx.sections_split.get() { &cont } else { ctx };
        write_indorsement(out, doc, ind, separate.then_some(page_break), c);
    }
}

/// One approver decision block, kept together on one page: optional heading (with the
/// decision date flush right), the `APPROVE / DISAPPROVE` line (a recorded decision is
/// underlined), optional comments, 4 blank signing lines, and the approver signature block.
fn write_decision_block(
    out: &mut String,
    doc: &MfrDocument,
    decision: &DecisionBlock,
    gap_before: u32,
    ctx: &DocxContext,
) {
    let heading = decision
        .heading
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or("");
    let date = decision
        .date
        .map(|d| format_date(d, doc.date_format))
        .unwrap_or_default();
    let mut choice_gap = gap_before;
    if !heading.is_empty() || !date.is_empty() {
        write_paragraph(
            out,
            &ParaSpec {
                space_before: gap_before,
                tabs: vec![TabStop::right(ctx.printable_twips())],
                keep_next: true,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(heading), RunSpec::tab(), RunSpec::plain(&date)],
            ctx,
        );
        choice_gap = ctx.one_line();
    }

    let selected = decision.selected_choice();
    let choices = decision.style.choices();
    let mut runs = Vec::new();
    for (i, label) in choices.iter().enumerate() {
        runs.push(if selected == Some(i) {
            RunSpec::underlined(label)
        } else {
            RunSpec::plain(label)
        });
        if i + 1 < choices.len() {
            runs.push(RunSpec::plain(" / "));
        }
    }
    write_paragraph(
        out,
        &ParaSpec {
            space_before: choice_gap,
            keep_next: true,
            keep_lines: true,
            ..Default::default()
        },
        &runs,
        ctx,
    );

    if let Some(comments) = decision.comments_text() {
        let tab = ctx.text_twips("Comments:  ");
        write_paragraph(
            out,
            &ParaSpec {
                space_before: ctx.one_line(),
                indent_left: tab,
                hanging: tab,
                tabs: vec![TabStop::left(tab)],
                keep_next: decision.signature.is_some(),
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain("Comments:"), RunSpec::tab(), RunSpec::plain(comments)],
            ctx,
        );
    }

    if let Some(sig) = &decision.signature {
        write_single_signature_block(out, sig, ctx.single_signature_indent(&sig.name_line), 4, ctx);
    }
}

/// `MEMORANDUM FOR` lines. An entry holding 2 or 3 office symbols (separated by a tab or
/// 2+ spaces) is laid out in tab-aligned columns under the symbols of the first line (AFH
/// 33-337 pp. 164-165), exactly as in the layout engine; otherwise each entry is one line
/// aligned under the first address.
fn write_memorandum_for(out: &mut String, recipients: &[&str], mem_for_tab: u32, ctx: &DocxContext) {
    let rows: Vec<Vec<&str>> = recipients
        .iter()
        .flat_map(|r| {
            let cols = address_columns(r);
            if cols.is_empty() {
                return vec![vec![r.trim()]];
            }
            cols.chunks(3).map(<[&str]>::to_vec).collect::<Vec<_>>()
        })
        .collect();
    let ncols = rows.iter().map(Vec::len).max().unwrap_or(1);
    let mut stops = vec![mem_for_tab];
    if ncols > 1 {
        let mut widths = vec![0u32; ncols];
        for row in &rows {
            for (k, cell) in row.iter().enumerate() {
                widths[k] = widths[k].max(ctx.text_twips(cell));
            }
        }
        let gap = ctx.text_twips("   ");
        for k in 1..ncols {
            stops.push(stops[k - 1] + widths[k - 1] + gap);
        }
        if stops[ncols - 1] + widths[ncols - 1] > ctx.printable_twips() {
            stops.truncate(1);
        }
    }
    let columns = stops.len() > 1;
    let lines: Vec<Vec<&str>> = if columns {
        rows
    } else {
        // Columns do not fit: each entry as single-spaced text, as in the layout engine.
        recipients.iter().map(|r| vec![r.trim()]).collect()
    };
    for (i, row) in lines.iter().enumerate() {
        let mut runs = Vec::new();
        if i == 0 {
            runs.push(RunSpec::plain("MEMORANDUM FOR"));
            runs.push(RunSpec::tab());
        }
        for (k, cell) in row.iter().enumerate() {
            if k > 0 {
                runs.push(RunSpec::tab());
            }
            runs.push(RunSpec::plain(cell));
        }
        write_paragraph(
            out,
            &ParaSpec {
                space_before: if i == 0 { ctx.one_line() } else { 0 },
                indent_left: mem_for_tab,
                hanging: if i == 0 { mem_for_tab } else { 0 },
                tabs: stops.iter().map(|&p| TabStop::left(p)).collect(),
                keep_next: true,
                ..Default::default()
            },
            &runs,
            ctx,
        );
    }
}

/// `DISTRIBUTION:` and its entries, kept together.
fn write_distribution_list(
    out: &mut String,
    doc: &MfrDocument,
    gap_before: u32,
    page_break_before: bool,
    ctx: &DocxContext,
) {
    write_paragraph(
        out,
        &ParaSpec {
            space_before: gap_before,
            keep_next: true,
            keep_lines: true,
            page_break_before,
            ..Default::default()
        },
        &[RunSpec::plain("DISTRIBUTION:")],
        ctx,
    );
    let last = doc.distribution.len() - 1;
    for (idx, entry) in doc.distribution.iter().enumerate() {
        write_paragraph(
            out,
            &ParaSpec {
                keep_next: idx < last,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(entry.trim())],
            ctx,
        );
    }
}

fn write_attachment_list(out: &mut String, doc: &MfrDocument, gap_before: u32, ctx: &DocxContext) {
    let n = doc.attachments.len();
    if n == 1 {
        write_paragraph(
            out,
            &ParaSpec {
                space_before: gap_before,
                keep_next: true,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain("Attachment:")],
            ctx,
        );
        let desc = format_attachment_description(&doc.attachments[0]);
        write_paragraph(
            out,
            &ParaSpec {
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(&desc)],
            ctx,
        );
        return;
    }

    let heading = format!("{n} Attachments:");
    write_paragraph(
        out,
        &ParaSpec {
            space_before: gap_before,
            keep_next: true,
            keep_lines: true,
            ..Default::default()
        },
        &[RunSpec::plain(&heading)],
        ctx,
    );

    let last = n - 1;
    for (idx, item) in doc.attachments.iter().enumerate() {
        let num = format!("{}.", idx + 1);
        let tab_pos = ctx.text_twips(&format!("{num} "));
        let desc = format_attachment_description(item);
        write_paragraph(
            out,
            &ParaSpec {
                indent_left: tab_pos,
                hanging: tab_pos,
                tabs: vec![TabStop::left(tab_pos)],
                keep_next: idx < last,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(&num), RunSpec::tab(), RunSpec::plain(&desc)],
            ctx,
        );
    }
}

fn write_attachment_list_on_new_page(
    out: &mut String,
    doc: &MfrDocument,
    page_break_before: bool,
    ctx: &DocxContext,
) {
    let n = doc.attachments.len();
    let heading = if n == 1 {
        "Attachment:".to_string()
    } else {
        format!("{n} Attachments:")
    };

    write_paragraph(
        out,
        &ParaSpec {
            page_break_before,
            keep_next: true,
            keep_lines: true,
            ..Default::default()
        },
        &[RunSpec::plain(&heading)],
        ctx,
    );

    if n == 1 {
        let desc = format_attachment_description(&doc.attachments[0]);
        write_paragraph(
            out,
            &ParaSpec {
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(&desc)],
            ctx,
        );
    } else {
        let last = n - 1;
        for (idx, item) in doc.attachments.iter().enumerate() {
            let num = format!("{}.", idx + 1);
            let tab_pos = ctx.text_twips(&format!("{num} "));
            let desc = format_attachment_description(item);
            write_paragraph(
                out,
                &ParaSpec {
                    indent_left: tab_pos,
                    hanging: tab_pos,
                    tabs: vec![TabStop::left(tab_pos)],
                    keep_next: idx < last,
                    keep_lines: true,
                    ..Default::default()
                },
                &[RunSpec::plain(&num), RunSpec::tab(), RunSpec::plain(&desc)],
                ctx,
            );
        }
    }
}

/// One indorsement. `separate_page` is `Some(page_break_before)` when the layout engine
/// starts it on a new page: the AFH 33-337 p. 183 heading is used instead of the p. 182 one.
fn write_indorsement(
    out: &mut String,
    doc: &MfrDocument,
    ind: &IndorsementBlock,
    separate_page: Option<bool>,
    ctx: &DocxContext,
) {
    let date_str = format_date(ind.date, doc.date_format);
    // Office symbols are typed in uppercase (AFH 33-337 pp. 166, 182).
    let office_upper = ind.office_symbol.trim().to_uppercase();
    let office = office_upper.as_str();

    if let Some(page_break_before) = separate_page {
        // `1st Ind to ORIG/SYMBOL, <date>, <Subject>`, then the office and date line below.
        let line1 = separate_page_indorsement_line(doc, ind);
        write_paragraph(
            out,
            &ParaSpec {
                page_break_before,
                keep_next: true,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(&line1)],
            ctx,
        );
        write_paragraph(
            out,
            &ParaSpec {
                space_before: ctx.one_line(),
                tabs: vec![TabStop::right(ctx.printable_twips())],
                keep_next: true,
                keep_lines: true,
                ..Default::default()
            },
            &[RunSpec::plain(office), RunSpec::tab(), RunSpec::plain(&date_str)],
            ctx,
        );
    } else {
        let ordinal = format_ordinal(ind.number);
        let left_hdr = if office.is_empty() {
            format!("{ordinal} Ind")
        } else {
            format!("{ordinal} Ind, {office}")
        };
        // 2nd line below the previous element (1 blank line, AFH 33-337 p. 182).
        write_paragraph(
            out,
            &ParaSpec {
                space_before: ctx.one_line(),
                tabs: vec![TabStop::right(ctx.printable_twips())],
                keep_next: true,
                keep_lines: true,
                ..Default::default()
            },
            &[
                RunSpec::plain(&left_hdr),
                RunSpec::tab(),
                RunSpec::plain(&date_str),
            ],
            ctx,
        );
    }

    let mem_for = ind.memorandum_for.trim();
    if !mem_for.is_empty() {
        let mem_for_tab = ctx.text_twips("MEMORANDUM FOR  ");
        write_paragraph(
            out,
            &ParaSpec {
                space_before: ctx.one_line(),
                indent_left: mem_for_tab,
                hanging: mem_for_tab,
                tabs: vec![TabStop::left(mem_for_tab)],
                keep_next: true,
                ..Default::default()
            },
            &[
                RunSpec::plain("MEMORANDUM FOR"),
                RunSpec::tab(),
                RunSpec::plain(mem_for),
            ],
            ctx,
        );
    }

    write_body_paragraphs(out, &ind.paragraphs, ctx, ind.signature.is_some(), false);

    if let Some(sig) = &ind.signature {
        write_single_signature_block(out, sig, ctx.single_signature_indent(&sig.name_line), 4, ctx);
    }
}

// ---------------------------------------------------------------------------
// Paragraph & run primitives (strict ECMA-376 element ordering)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Align {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, Copy)]
struct TabStop {
    val: &'static str,
    pos: u32,
}

impl TabStop {
    fn left(pos: u32) -> Self {
        Self { val: "left", pos }
    }

    fn right(pos: u32) -> Self {
        Self { val: "right", pos }
    }
}

#[derive(Default)]
struct ParaSpec {
    space_before: u32,
    space_after: u32,
    indent_left: u32,
    hanging: u32,
    first_line: u32,
    align: Align,
    tabs: Vec<TabStop>,
    keep_next: bool,
    keep_lines: bool,
    page_break_before: bool,
    widow_control: bool,
}

enum RunSpec<'a> {
    Text { text: &'a str, underline: bool },
    Tab,
}

impl<'a> RunSpec<'a> {
    fn plain(text: &'a str) -> Self {
        Self::Text {
            text,
            underline: false,
        }
    }

    fn underlined(text: &'a str) -> Self {
        Self::Text {
            text,
            underline: true,
        }
    }

    fn tab() -> Self {
        Self::Tab
    }
}

fn write_paragraph(out: &mut String, spec: &ParaSpec, runs: &[RunSpec<'_>], ctx: &DocxContext) {
    out.push_str("<w:p><w:pPr>");
    // ECMA-376 CT_PPr sequence: keepNext, keepLines, pageBreakBefore, widowControl, tabs, spacing, ind, jc
    if spec.keep_next {
        out.push_str("<w:keepNext/>");
    }
    if spec.keep_lines {
        out.push_str("<w:keepLines/>");
    }
    if spec.page_break_before {
        out.push_str("<w:pageBreakBefore/>");
    }
    if spec.widow_control {
        out.push_str("<w:widowControl/>");
    }
    if !spec.tabs.is_empty() {
        out.push_str("<w:tabs>");
        for tab in &spec.tabs {
            out.push_str(&format!(
                "<w:tab w:val=\"{}\" w:pos=\"{}\"/>",
                tab.val, tab.pos
            ));
        }
        out.push_str("</w:tabs>");
    }
    out.push_str(&format!(
        "<w:spacing w:before=\"{}\" w:after=\"{}\" w:line=\"240\" w:lineRule=\"auto\"/>",
        spec.space_before, spec.space_after
    ));
    if spec.indent_left > 0 || spec.hanging > 0 || spec.first_line > 0 {
        out.push_str(&format!("<w:ind w:left=\"{}\"", spec.indent_left));
        if spec.hanging > 0 {
            out.push_str(&format!(" w:hanging=\"{}\"", spec.hanging));
        } else if spec.first_line > 0 {
            out.push_str(&format!(" w:firstLine=\"{}\"", spec.first_line));
        }
        out.push_str("/>");
    }
    if spec.align == Align::Right {
        out.push_str("<w:jc w:val=\"right\"/>");
    }
    out.push_str("</w:pPr>");

    for run in runs {
        match run {
            RunSpec::Tab => {
                out.push_str("<w:r>");
                out.push_str(&ctx.rpr_xml(false));
                out.push_str("<w:tab/></w:r>");
            }
            RunSpec::Text { text, underline } => {
                if text.is_empty() {
                    continue;
                }
                out.push_str("<w:r>");
                out.push_str(&ctx.rpr_xml(*underline));
                let mut parts = text.split('\n').peekable();
                while let Some(part) = parts.next() {
                    let clean = part.trim_end_matches('\r');
                    out.push_str("<w:t xml:space=\"preserve\">");
                    push_xml_escaped(out, clean);
                    out.push_str("</w:t>");
                    if parts.peek().is_some() {
                        out.push_str("<w:br/>");
                    }
                }
                out.push_str("</w:r>");
            }
        }
    }

    out.push_str("</w:p>");
}

// ---------------------------------------------------------------------------
// Headers, Styles, Settings, Content Types, Relationships, DocProps
// ---------------------------------------------------------------------------

/// Which letterhead seal a header picture is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SealSlot {
    /// Upper-left DAF seal (or its replacement image).
    Daf,
    /// Upper-right unit seal.
    Unit,
}

struct PlacedSeal {
    slot: SealSlot,
    image: SealImage,
}

impl PlacedSeal {
    fn media_name(&self) -> String {
        let stem = match self.slot {
            SealSlot::Daf => "seal",
            SealSlot::Unit => "unit_seal",
        };
        format!("{stem}.{}", self.image.format.extension())
    }

    /// Relationship id inside `word/_rels/header1.xml.rels`.
    fn rel_id(&self) -> &'static str {
        match self.slot {
            SealSlot::Daf => "rId1",
            SealSlot::Unit => "rId2",
        }
    }
}

/// Seals drawn in the Page 1 header (Computer-Generated letterhead only).
struct FirstPageSeals {
    daf: Option<PlacedSeal>,
    unit: Option<PlacedSeal>,
}

impl FirstPageSeals {
    /// DAF seal when `show_seal` (replacement image if it loads, else the packaged seal) and the
    /// right-hand unit seal when configured and its file loads.
    fn resolve(doc: &MfrDocument) -> Self {
        let eligible = doc.letterhead.mode == LetterheadMode::ComputerGenerated
            && !matches!(
                doc.kind,
                DocumentKind::MfrExplanatoryNote | DocumentKind::MfrCompactNote
            );
        if !eligible {
            return Self { daf: None, unit: None };
        }
        let daf = doc.letterhead.show_seal.then(|| PlacedSeal {
            slot: SealSlot::Daf,
            image: SealImage::resolve(doc.letterhead.custom_seal_path.as_deref()),
        });
        let unit = doc
            .letterhead
            .unit_seal_path
            .as_deref()
            .and_then(SealImage::load)
            .map(|image| PlacedSeal { slot: SealSlot::Unit, image });
        Self { daf, unit }
    }

    fn slots(&self) -> impl Iterator<Item = &PlacedSeal> {
        self.daf.iter().chain(self.unit.iter())
    }

    fn is_empty(&self) -> bool {
        self.daf.is_none() && self.unit.is_none()
    }
}

const EMU_PER_PT: f32 = 12_700.0;

/// Page-anchored floating picture (`wrapNone`) at the AFH 33-337 seal rect, contained inside the
/// 1" square with the image's aspect ratio preserved.
fn seal_drawing_run(seal: &PlacedSeal) -> String {
    let rect = match seal.slot {
        SealSlot::Daf => SEAL_RECT,
        SealSlot::Unit => UNIT_SEAL_RECT,
    };
    let (dx, dy, w, h) = seal.image.fit_within(rect.width_pt, rect.height_pt);
    let emu = |pt: f32| (pt * EMU_PER_PT).round() as i64;
    let (x, y) = (emu(rect.x_pt + dx), emu(rect.y_pt + dy));
    let (cx, cy) = (emu(w), emu(h));
    let name = seal.media_name();
    let rel = seal.rel_id();
    let (doc_pr_id, doc_pr_name) = match seal.slot {
        SealSlot::Daf => (1, "Letterhead Seal"),
        SealSlot::Unit => (2, "Unit Seal"),
    };
    format!(
        "<w:r><w:drawing>\
         <wp:anchor distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" simplePos=\"0\" relativeHeight=\"{doc_pr_id}\" behindDoc=\"0\" locked=\"1\" layoutInCell=\"1\" allowOverlap=\"1\">\
           <wp:simplePos x=\"0\" y=\"0\"/>\
           <wp:positionH relativeFrom=\"page\"><wp:posOffset>{x}</wp:posOffset></wp:positionH>\
           <wp:positionV relativeFrom=\"page\"><wp:posOffset>{y}</wp:posOffset></wp:positionV>\
           <wp:extent cx=\"{cx}\" cy=\"{cy}\"/>\
           <wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/>\
           <wp:wrapNone/>\
           <wp:docPr id=\"{doc_pr_id}\" name=\"{doc_pr_name}\" descr=\"{doc_pr_name}\"/>\
           <wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>\
           <a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
             <a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
               <pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
                 <pic:nvPicPr><pic:cNvPr id=\"0\" name=\"{name}\"/><pic:cNvPicPr/></pic:nvPicPr>\
                 <pic:blipFill><a:blip r:embed=\"{rel}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
                 <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr>\
               </pic:pic>\
             </a:graphicData>\
           </a:graphic>\
         </wp:anchor></w:drawing></w:r>"
    )
}

fn build_header1_rels_xml(seals: &FirstPageSeals) -> String {
    let rels: String = seals
        .slots()
        .map(|s| {
            format!(
                "<Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/{}\"/>",
                s.rel_id(),
                s.media_name()
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{rels}</Relationships>"
    )
}

/// First-page header (`word/header1.xml`): Computer-Generated AFH 33-337 letterhead on Page 1 only.
fn build_first_page_header_xml(doc: &MfrDocument, seals: &FirstPageSeals, ctx: &DocxContext) -> String {
    let mut inner = String::new();
    // With a seal shown, letterhead lines wrap inside the corridor between the seals
    // (1.5" .. 7.0" from the left edge), never over either seal (as in the layout engine).
    let ind = if seals.is_empty() {
        String::new()
    } else {
        let (lo, hi) = LETTERHEAD_SEAL_CORRIDOR_PT;
        let left = pt_to_twips(lo).saturating_sub(ctx.left_twips);
        let right = LETTER_WIDTH_TWIPS
            .saturating_sub(pt_to_twips(hi))
            .saturating_sub(ctx.right_twips);
        format!("<w:ind w:left=\"{left}\" w:right=\"{right}\"/>")
    };

    if doc.letterhead.mode == LetterheadMode::ComputerGenerated
        && !matches!(
            doc.kind,
            DocumentKind::MfrExplanatoryNote | DocumentKind::MfrCompactNote
        )
    {
        let dept = doc.letterhead.department_line.trim().to_uppercase();
        let org = doc.letterhead.organization_line.trim().to_uppercase();

        if !dept.is_empty() {
            inner.push_str(&format!(
                "<w:p><w:pPr>\
                   <w:spacing w:before=\"{LETTERHEAD_EXTRA_TOP_TWIPS}\" w:after=\"{LETTERHEAD_LINE_GAP_TWIPS}\" w:line=\"240\" w:lineRule=\"auto\"/>\
                   {ind}<w:jc w:val=\"center\"/>\
                 </w:pPr>\
                 <w:r><w:rPr>\
                   <w:rFonts w:ascii=\"Copperplate Gothic Bold\" w:hAnsi=\"Copperplate Gothic Bold\" w:cs=\"Copperplate Gothic Bold\"/>\
                   <w:b/><w:color w:val=\"000000\"/><w:sz w:val=\"24\"/><w:szCs w:val=\"24\"/>\
                 </w:rPr><w:t xml:space=\"preserve\">"
            ));
            push_xml_escaped(&mut inner, &dept);
            inner.push_str("</w:t></w:r></w:p>");
        }

        if !org.is_empty() {
            let before = if dept.is_empty() {
                LETTERHEAD_EXTRA_TOP_TWIPS
            } else {
                0
            };
            inner.push_str(&format!(
                "<w:p><w:pPr>\
                   <w:spacing w:before=\"{before}\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>\
                   {ind}<w:jc w:val=\"center\"/>\
                 </w:pPr>\
                 <w:r><w:rPr>\
                   <w:rFonts w:ascii=\"Copperplate Gothic Bold\" w:hAnsi=\"Copperplate Gothic Bold\" w:cs=\"Copperplate Gothic Bold\"/>\
                   <w:b/><w:color w:val=\"000000\"/><w:sz w:val=\"21\"/><w:szCs w:val=\"21\"/>\
                 </w:rPr><w:t xml:space=\"preserve\">"
            ));
            push_xml_escaped(&mut inner, &org);
            inner.push_str("</w:t></w:r></w:p>");
        }
    }

    if !seals.is_empty() {
        let run: String = seals.slots().map(seal_drawing_run).collect();
        inner = if inner.is_empty() {
            format!("<w:p>{run}</w:p>")
        } else {
            // Anchor the floating picture in the first letterhead paragraph.
            inner.replacen("</w:pPr>", &format!("</w:pPr>{run}"), 1)
        };
    }
    if inner.is_empty() {
        inner.push_str("<w:p/>");
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
          xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
          xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\">{inner}</w:hdr>"
    )
}

/// Continuation-page header (`word/header2.xml`): flush-right page number at 0.5" from top
/// starting on Page 2 (never Page 1 because `<w:titlePg/>` is active).
fn build_continuation_header_xml(doc: &MfrDocument, ctx: &DocxContext) -> String {
    let show_page_numbers = ctx.page_count >= 3 || doc.show_page_numbers_on_two_page;
    let inner = if show_page_numbers {
        let rpr = ctx.rpr_xml(false);
        format!(
            "<w:p><w:pPr>\
               <w:spacing w:before=\"0\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>\
               <w:jc w:val=\"right\"/>\
             </w:pPr>\
             <w:r>{rpr}<w:fldChar w:fldCharType=\"begin\"/></w:r>\
             <w:r>{rpr}<w:instrText xml:space=\"preserve\"> PAGE </w:instrText></w:r>\
             <w:r>{rpr}<w:fldChar w:fldCharType=\"separate\"/></w:r>\
             <w:r>{rpr}<w:t>2</w:t></w:r>\
             <w:r>{rpr}<w:fldChar w:fldCharType=\"end\"/></w:r>\
             </w:p>"
        )
    } else {
        "<w:p/>".to_string()
    };

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">{inner}</w:hdr>"
    )
}

fn build_styles_xml(ctx: &DocxContext) -> String {
    let hp = ctx.half_pts;
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
           <w:docDefaults>\
             <w:rPrDefault><w:rPr>\
               <w:rFonts w:ascii=\"Times New Roman\" w:hAnsi=\"Times New Roman\" w:cs=\"Times New Roman\"/>\
               <w:color w:val=\"000000\"/>\
               <w:sz w:val=\"{hp}\"/><w:szCs w:val=\"{hp}\"/>\
             </w:rPr></w:rPrDefault>\
             <w:pPrDefault><w:pPr>\
               <w:spacing w:before=\"0\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>\
             </w:pPr></w:pPrDefault>\
           </w:docDefaults>\
           <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\">\
             <w:name w:val=\"Normal\"/>\
             <w:qFormat/>\
           </w:style>\
           <w:style w:type=\"paragraph\" w:styleId=\"Header\">\
             <w:name w:val=\"header\"/>\
             <w:basedOn w:val=\"Normal\"/>\
           </w:style>\
         </w:styles>"
    )
}

fn build_settings_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
     <w:settings xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
       <w:zoom w:percent=\"100\"/>\
       <w:defaultTabStop w:val=\"720\"/>\
       <w:compat>\
         <w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"15\"/>\
       </w:compat>\
     </w:settings>"
        .to_string()
}

fn build_content_types_xml(seals: &FirstPageSeals) -> String {
    let mut formats: Vec<SealFormat> = Vec::new();
    for s in seals.slots() {
        if !formats.contains(&s.image.format) {
            formats.push(s.image.format);
        }
    }
    let image_default: String = formats
        .iter()
        .map(|f| format!("<Default Extension=\"{}\" ContentType=\"{}\"/>", f.extension(), f.mime()))
        .collect();
    format!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
     <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
       <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
       <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
       {image_default}\
       <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
       <Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>\
       <Override PartName=\"/word/settings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml\"/>\
       <Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/>\
       <Override PartName=\"/word/header2.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/>\
       <Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>\
       <Override PartName=\"/docProps/app.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>\
     </Types>"
    )
}

fn build_root_rels_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
     <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
       <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
       <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>\
       <Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties\" Target=\"docProps/app.xml\"/>\
     </Relationships>"
        .to_string()
}

fn build_document_rels_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
     <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
       <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
       <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings\" Target=\"settings.xml\"/>\
       <Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/>\
       <Relationship Id=\"rId4\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header2.xml\"/>\
     </Relationships>"
        .to_string()
}

fn build_core_props_xml(doc: &MfrDocument) -> String {
    let mut title = String::new();
    push_xml_escaped(&mut title, doc.subject.trim());
    let mut creator = String::new();
    let creator_raw = doc
        .signature
        .as_ref()
        .map(|s| s.name_line.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("MFR Studio");
    push_xml_escaped(&mut creator, creator_raw);
    let created = doc.created_at.format("%Y-%m-%dT%H:%M:%SZ");
    let modified = doc.updated_at.format("%Y-%m-%dT%H:%M:%SZ");

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
                            xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
                            xmlns:dcterms=\"http://purl.org/dc/terms/\" \
                            xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\
           <dc:title>{title}</dc:title>\
           <dc:creator>{creator}</dc:creator>\
           <dcterms:created xsi:type=\"dcterms:W3CDTF\">{created}</dcterms:created>\
           <dcterms:modified xsi:type=\"dcterms:W3CDTF\">{modified}</dcterms:modified>\
         </cp:coreProperties>"
    )
}

fn build_app_props_xml(page_count: usize) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">\
           <Application>MFR Studio</Application>\
           <Pages>{page_count}</Pages>\
         </Properties>"
    )
}

/// Escapes XML 1.0 special characters and filters out illegal XML control bytes.
fn push_xml_escaped(out: &mut String, input: &str) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control characters (keep tab, LF, CR).
            '\u{0000}'..='\u{0008}' | '\u{000B}' | '\u{000C}' | '\u{000E}'..='\u{001F}' => {}
            _ => out.push(ch),
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency ZIP archive writer (STORE method, IEEE 802.3 CRC-32)
// ---------------------------------------------------------------------------

struct ZipEntry {
    name: String,
    crc32: u32,
    size: u32,
    local_header_offset: u32,
}

struct ZipWriter {
    buf: Vec<u8>,
    entries: Vec<ZipEntry>,
}

impl ZipWriter {
    const DOS_TIME: u16 = 0x0000;
    /// 2026-01-01 in MS-DOS date format: `(2026 - 1980) << 9 | (1 << 5) | 1`.
    const DOS_DATE: u16 = 0x5C21;

    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(16 * 1024),
            entries: Vec::new(),
        }
    }

    fn add_file(&mut self, name: &str, data: &[u8]) {
        let offset = self.buf.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;

        // Local file header (30 bytes + filename + payload)
        self.buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        self.buf.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // general purpose flags
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // compression: 0 (STORED)
        self.buf.extend_from_slice(&Self::DOS_TIME.to_le_bytes());
        self.buf.extend_from_slice(&Self::DOS_DATE.to_le_bytes());
        self.buf.extend_from_slice(&crc.to_le_bytes());
        self.buf.extend_from_slice(&size.to_le_bytes()); // compressed size
        self.buf.extend_from_slice(&size.to_le_bytes()); // uncompressed size
        self.buf.extend_from_slice(&name_len.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra field len
        self.buf.extend_from_slice(name_bytes);
        self.buf.extend_from_slice(data);

        self.entries.push(ZipEntry {
            name: name.to_string(),
            crc32: crc,
            size,
            local_header_offset: offset,
        });
    }

    fn finish(mut self) -> Vec<u8> {
        let cd_offset = self.buf.len() as u32;

        for entry in &self.entries {
            let name_bytes = entry.name.as_bytes();
            let name_len = name_bytes.len() as u16;

            // Central directory file header (46 bytes + filename)
            self.buf.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            self.buf.extend_from_slice(&20u16.to_le_bytes()); // version made by
            self.buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // flags
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // compression: STORED
            self.buf.extend_from_slice(&Self::DOS_TIME.to_le_bytes());
            self.buf.extend_from_slice(&Self::DOS_DATE.to_le_bytes());
            self.buf.extend_from_slice(&entry.crc32.to_le_bytes());
            self.buf.extend_from_slice(&entry.size.to_le_bytes());
            self.buf.extend_from_slice(&entry.size.to_le_bytes());
            self.buf.extend_from_slice(&name_len.to_le_bytes());
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number start
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            self.buf.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            self.buf
                .extend_from_slice(&entry.local_header_offset.to_le_bytes());
            self.buf.extend_from_slice(name_bytes);
        }

        let cd_size = (self.buf.len() as u32).saturating_sub(cd_offset);
        let count = self.entries.len() as u16;

        // End of central directory record (22 bytes)
        self.buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk number
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk with CD start
        self.buf.extend_from_slice(&count.to_le_bytes()); // entries on disk
        self.buf.extend_from_slice(&count.to_le_bytes()); // total entries
        self.buf.extend_from_slice(&cd_size.to_le_bytes());
        self.buf.extend_from_slice(&cd_offset.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len

        self.buf
    }
}

/// Computes the standard IEEE 802.3 CRC-32 checksum used by ZIP archives.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use mfr_core::{
        AttachmentItem, CourtesyCopyItem, DateFormat, DocumentKind, IndorsementBlock,
        LetterheadConfig, LetterheadMode, MfrDocument, OriginAddress, Paragraph, ReferenceItem,
        SignatureBlock,
    };
    use mfr_layout::{compute_layout_metrics, layout_document};

    use super::*;
    use crate::{ExportFormat, export_document};

    /// Strict ZIP reader/validator used by unit tests to verify EOCD, Central Directory,
    /// Local File Headers, entry lengths, and IEEE 802.3 CRC-32 checksums.
    fn parse_and_validate_zip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
        assert!(bytes.len() >= 22, "zip archive too small");
        assert_eq!(&bytes[0..4], b"PK\x03\x04", "missing local file header magic");

        // Locate End of Central Directory (no comment => last 22 bytes).
        let eocd_off = bytes.len() - 22;
        assert_eq!(
            &bytes[eocd_off..eocd_off + 4],
            b"PK\x05\x06",
            "missing EOCD signature"
        );
        let read_u16 = |off: usize| u16::from_le_bytes([bytes[off], bytes[off + 1]]);
        let read_u32 = |off: usize| {
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
        };

        let entry_count = read_u16(eocd_off + 10) as usize;
        let cd_size = read_u32(eocd_off + 12) as usize;
        let cd_offset = read_u32(eocd_off + 16) as usize;
        assert_eq!(cd_offset + cd_size, eocd_off, "CD does not end at EOCD");

        let mut files = BTreeMap::new();
        let mut pos = cd_offset;
        for _ in 0..entry_count {
            assert_eq!(
                &bytes[pos..pos + 4],
                b"PK\x01\x02",
                "bad central directory header signature"
            );
            let method = read_u16(pos + 10);
            assert_eq!(method, 0, "expected STORED method");
            let cd_crc = read_u32(pos + 16);
            let comp_size = read_u32(pos + 20) as usize;
            let uncomp_size = read_u32(pos + 24) as usize;
            assert_eq!(comp_size, uncomp_size);
            let name_len = read_u16(pos + 28) as usize;
            let extra_len = read_u16(pos + 30) as usize;
            let comment_len = read_u16(pos + 32) as usize;
            let local_off = read_u32(pos + 42) as usize;

            let name = std::str::from_utf8(&bytes[pos + 46..pos + 46 + name_len])
                .expect("valid UTF-8 zip filename")
                .to_string();
            pos += 46 + name_len + extra_len + comment_len;

            // Validate matching Local File Header
            assert_eq!(
                &bytes[local_off..local_off + 4],
                b"PK\x03\x04",
                "bad local file header for {name}"
            );
            let lfh_crc = read_u32(local_off + 14);
            let lfh_size = read_u32(local_off + 18) as usize;
            let lfh_name_len = read_u16(local_off + 26) as usize;
            let lfh_extra_len = read_u16(local_off + 28) as usize;
            assert_eq!(lfh_crc, cd_crc, "CRC mismatch between CD and LFH for {name}");
            assert_eq!(lfh_size, comp_size, "size mismatch for {name}");
            assert_eq!(
                &bytes[local_off + 30..local_off + 30 + lfh_name_len],
                name.as_bytes()
            );

            let data_start = local_off + 30 + lfh_name_len + lfh_extra_len;
            let payload = bytes[data_start..data_start + lfh_size].to_vec();
            assert_eq!(
                crc32(&payload),
                cd_crc,
                "computed CRC-32 mismatch for {name}"
            );

            files.insert(name, payload);
        }
        assert_eq!(pos, eocd_off, "extra trailing bytes in central directory");
        files
    }

    fn zip_text(files: &BTreeMap<String, Vec<u8>>, name: &str) -> String {
        String::from_utf8(
            files
                .get(name)
                .unwrap_or_else(|| panic!("missing archive part {name}"))
                .clone(),
        )
        .unwrap_or_else(|e| panic!("non-UTF-8 part {name}: {e}"))
    }

    fn test_uuid(n: u8) -> String {
        format!("00000000-0000-0000-0000-0000000000{n:02}")
    }

    fn mfr_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Summary of Flight Safety Coordination");
        doc.date = "2026-10-15".parse().unwrap();
        doc.date_format = DateFormat::MilitaryLong;
        doc.letterhead = LetterheadConfig {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".into(),
            organization_line: "20TH FIGHTER WING (ACC)".into(),
            show_seal: true,
            custom_seal_path: None,
            unit_seal_path: None,
        };
        // Intentionally populate FROM: to verify MFR exporter never emits it.
        doc.from = Some(OriginAddress {
            org_symbol: "SHOULD/NOT/APPEAR".into(),
            street_address: None,
            city_state_zip: None,
        });
        doc.paragraphs = vec![
            Paragraph::new(
                0,
                "On 14 October 2026, representatives from 79 FS/DO and 20 FW/SE met to review updated local flying area separation procedures.",
            ),
            Paragraph::new(
                1,
                "All aircrew will review the updated departure corridor map prior to local sorties.",
            ),
            Paragraph::new(
                1,
                "Squadron scheduling will incorporate a five-minute safety brief during weekly mass briefings.",
            ),
            Paragraph::new(
                0,
                "Direct questions regarding this record to Maj Jordan K. Vance at DSN 555-0142.",
            ),
        ];
        doc.signature = Some(SignatureBlock {
            name_line: "JORDAN K. VANCE".into(),
            title_or_office_line: "79 FS/DO".into(),
            organization_line: None,
            electronic_signed_stamp: true,
            person_id: None,
        });
        doc.attachments = vec![AttachmentItem {
            id: test_uuid(1).parse().unwrap(),
            description: "79 FS Departure Corridor Map, 14 Oct 26".into(),
            classification: None,
            copies: None,
            separate_cover: false,
            notal: false,
        }];
        doc
    }

    fn official_memo_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Updated Squadron Readiness Reporting Standards");
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_margins = false;
        doc.date = "2026-10-15".parse().unwrap();
        doc.date_format = DateFormat::MilitaryLong;
        doc.letterhead = LetterheadConfig {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".into(),
            organization_line: "20TH FIGHTER WING (ACC)".into(),
            show_seal: true,
            custom_seal_path: None,
            unit_seal_path: None,
        };
        doc.memorandum_for = vec!["79 FS/CC".into(), "55 FS/CC".into()];
        doc.attention = Some("Maj Thomas Moore".into());
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: Some("524 Stuart St".into()),
            city_state_zip: Some("Shaw AFB SC  29152-5000".into()),
        });
        doc.suspense_date = Some("2026-11-01".parse().unwrap());
        doc.references = vec![
            ReferenceItem {
                id: test_uuid(2).parse().unwrap(),
                citation: "AFMAN 33-326, 25 November 2011, Preparing Official Communications"
                    .into(),
                notal: false,
            },
            ReferenceItem {
                id: test_uuid(3).parse().unwrap(),
                citation: "ACC/A3 Memo, 12 August 2026, Wing Readiness Reporting".into(),
                notal: true,
            },
        ];
        doc.paragraphs = vec![
            Paragraph::new(
                0,
                "This memorandum establishes updated readiness reporting timelines across all operational fighter squadrons.",
            ),
            Paragraph::new(
                0,
                "If you have any questions, contact Capt Alex Morgan at DSN 555-0199 or alex.morgan@us.af.mil.",
            ),
        ];
        doc.authority_line = Some("FOR THE COMMANDER".into());
        doc.dual_signature_left = Some(SignatureBlock {
            name_line: "JANE A. DOE, Capt, USAF".into(),
            title_or_office_line: "Chief, Readiness Plans".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.signature = Some(SignatureBlock {
            name_line: "MARGARETTE S. LEWIS, Colonel, USAF".into(),
            title_or_office_line: "Vice Commander".into(),
            organization_line: None,
            electronic_signed_stamp: true,
            person_id: None,
        });
        doc.attachments = vec![
            AttachmentItem {
                id: test_uuid(4).parse().unwrap(),
                description: "20 FW Readiness Checklist, 10 Oct 26".into(),
                classification: Some("U".into()),
                copies: Some(2),
                separate_cover: false,
                notal: false,
            },
            AttachmentItem {
                id: test_uuid(5).parse().unwrap(),
                description: "ACC Readiness Supplement, 1 Sep 26".into(),
                classification: None,
                copies: None,
                separate_cover: true,
                notal: true,
            },
        ];
        doc.courtesy_copies = vec![
            CourtesyCopyItem {
                id: test_uuid(6).parse().unwrap(),
                recipient: "HQ ACC/A3".into(),
                note: Some("wo/Atch".into()),
            },
            CourtesyCopyItem {
                id: test_uuid(7).parse().unwrap(),
                recipient: "20 OG/CC".into(),
                note: None,
            },
        ];
        doc.distribution = vec!["79 FS/DO".into(), "55 FS/DO".into()];
        doc.automated_file_designator = Some("AFD: 20FW/XP/readiness_2026.mfr".into());
        doc
    }

    #[test]
    fn crc32_matches_standard_ieee_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0x0000_0000);
    }

    #[test]
    fn docx_zip_archive_contains_all_required_ooxml_parts() {
        let doc = mfr_fixture();
        let bytes = export_document(&doc, ExportFormat::Docx).unwrap();
        let files = parse_and_validate_zip(&bytes);

        let required = [
            "[Content_Types].xml",
            "_rels/.rels",
            "word/_rels/document.xml.rels",
            "word/document.xml",
            "word/styles.xml",
            "word/settings.xml",
            "word/header1.xml",
            "word/header2.xml",
            "docProps/core.xml",
            "docProps/app.xml",
        ];
        for part in required {
            let xml = zip_text(&files, part);
            assert!(
                xml.starts_with("<?xml version=\"1.0\""),
                "{part} missing XML declaration"
            );
        }

        let ct = zip_text(&files, "[Content_Types].xml");
        assert!(ct.contains("/word/document.xml"));
        assert!(ct.contains("/word/header1.xml"));
        assert!(ct.contains("/word/header2.xml"));
        assert!(ct.contains("/word/styles.xml"));

        let rels = zip_text(&files, "word/_rels/document.xml.rels");
        assert!(rels.contains("Target=\"header1.xml\""));
        assert!(rels.contains("Target=\"header2.xml\""));
        assert!(rels.contains("Target=\"styles.xml\""));
    }

    #[test]
    fn docx_separate_page_mfr_letterhead_headers_and_body() {
        let doc = mfr_fixture();
        let bytes = export_document(&doc, ExportFormat::Docx).unwrap();
        let files = parse_and_validate_zip(&bytes);

        let document_xml = zip_text(&files, "word/document.xml");
        let header1_xml = zip_text(&files, "word/header1.xml");
        let header2_xml = zip_text(&files, "word/header2.xml");
        let styles_xml = zip_text(&files, "word/styles.xml");

        // US Letter dimensions (12240 x 15840 twips) & differentFirstPage (<w:titlePg/>)
        assert!(document_xml.contains("<w:pgSz w:w=\"12240\" w:h=\"15840\"/>"));
        assert!(document_xml.contains("<w:titlePg/>"));
        assert!(document_xml.contains("<w:headerReference w:type=\"first\" r:id=\"rId3\"/>"));
        assert!(document_xml.contains("<w:headerReference w:type=\"default\" r:id=\"rId4\"/>"));

        // First-page-only letterhead: Copperplate Gothic Bold 12pt (24 half-pts) & 10.5pt (21)
        assert!(header1_xml.contains("Copperplate Gothic Bold"));
        assert!(header1_xml.contains("DEPARTMENT OF THE AIR FORCE"));
        assert!(header1_xml.contains("20TH FIGHTER WING (ACC)"));
        assert!(header1_xml.contains("<w:sz w:val=\"24\"/>"));
        assert!(header1_xml.contains("<w:sz w:val=\"21\"/>"));
        assert!(!header1_xml.contains("PAGE"));

        // Continuation page header: flush-right PAGE field
        assert!(header2_xml.contains("<w:jc w:val=\"right\"/>"));
        assert!(header2_xml.contains(" PAGE "));

        // Default style: Times New Roman 12pt black ink
        assert!(styles_xml.contains("Times New Roman"));
        assert!(styles_xml.contains("<w:color w:val=\"000000\"/>"));
        assert!(styles_xml.contains("<w:sz w:val=\"24\"/>"));

        // Heading & MFR rules (FROM: strictly omitted)
        assert!(document_xml.contains("15 October 2026"));
        assert!(document_xml.contains("MEMORANDUM FOR"));
        assert!(document_xml.contains("RECORD"));
        assert!(document_xml.contains("SUBJECT:"));
        assert!(document_xml.contains("Summary of Flight Safety Coordination"));
        assert!(!document_xml.contains("FROM:"));
        assert!(!document_xml.contains("SHOULD/NOT/APPEAR"));

        // Body paragraphs, signature block with keepNext/keepLines, attachment
        assert!(document_xml.contains(">1.</w:t>"));
        assert!(document_xml.contains(">a.</w:t>"));
        assert!(document_xml.contains(">b.</w:t>"));
        assert!(document_xml.contains(">2.</w:t>"));
        assert!(document_xml.contains("//SIGNED//"));
        assert!(document_xml.contains("JORDAN K. VANCE"));
        assert!(document_xml.contains("79 FS/DO"));
        assert!(document_xml.contains("Attachment:"));
        assert!(document_xml.contains("79 FS Departure Corridor Map, 14 Oct 26"));
        assert!(document_xml.contains("<w:keepNext/>"));
        assert!(document_xml.contains("<w:keepLines/>"));
    }

    #[test]
    fn docx_official_memo_includes_from_refs_authority_dual_sig_and_closing() {
        let doc = official_memo_fixture();
        let bytes = export_document(&doc, ExportFormat::Docx).unwrap();
        let files = parse_and_validate_zip(&bytes);
        let xml = zip_text(&files, "word/document.xml");

        // Strict 1" margins (`auto_margins = false`) -> 1440 twips
        assert!(xml.contains("w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\""));

        // Addressees & ATTENTION
        assert!(xml.contains("79 FS/CC"));
        assert!(xml.contains("55 FS/CC"));
        assert!(xml.contains("ATTENTION:  MAJ THOMAS MOORE"));

        // 3-line FROM:
        assert!(xml.contains(">FROM:</w:t>"));
        assert!(xml.contains("20 FW/CC"));
        assert!(xml.contains("524 Stuart St"));
        assert!(xml.contains("Shaw AFB SC  29152-5000"));

        // SUBJECT with SUSPENSE
        assert!(xml.contains("Updated Squadron Readiness Reporting Standards (SUSPENSE: 1 November 2026)"));

        // Multiple References
        assert!(xml.contains(">References:</w:t>"));
        assert!(xml.contains(">(a)</w:t>"));
        assert!(xml.contains(">(b)</w:t>"));
        assert!(xml.contains("Wing Readiness Reporting (NOTAL)"));

        // Authority Line at 4.5" (6480 - 1440 = 5040 twips from 1" left margin)
        assert!(xml.contains("FOR THE COMMANDER"));
        assert!(xml.contains("<w:ind w:left=\"5040\"/>"));

        // Dual signature table: cantSplit, col1 = 5040 twips so col2 begins at exact 4.5"
        assert!(xml.contains("<w:tbl>"));
        assert!(xml.contains("<w:cantSplit/>"));
        assert!(xml.contains("<w:gridCol w:w=\"5040\"/>"));
        assert!(xml.contains("JANE A. DOE, Capt, USAF"));
        assert!(xml.contains("Chief, Readiness Plans"));
        assert!(xml.contains("//SIGNED//"));
        assert!(xml.contains("MARGARETTE S. LEWIS, Colonel, USAF"));
        assert!(xml.contains("Vice Commander"));

        // Attachments, cc:, DISTRIBUTION:, AFD
        assert!(xml.contains("2 Attachments:"));
        assert!(xml.contains("20 FW Readiness Checklist, 10 Oct 26 (U)(2)"));
        assert!(xml.contains("ACC Readiness Supplement, 1 Sep 26 (sep cover) (NOTAL)"));
        assert!(xml.contains(">cc:</w:t>"));
        assert!(xml.contains("HQ ACC/A3 wo/Atch"));
        assert!(xml.contains("20 OG/CC"));
        assert!(xml.contains(">DISTRIBUTION:</w:t>"));
        assert!(xml.contains("79 FS/DO"));
        assert!(xml.contains("AFD: 20FW/XP/readiness_2026.mfr"));
    }

    #[test]
    fn docx_dynamic_margins_adjust_page_margins_and_signature_axis() {
        // Short memo (1-9 lines): 1.5" = 2160 twips; 4.5" sig axis = 6480 - 2160 = 4320 twips
        let mut short_doc = MfrDocument::new_mfr("Short Memo Margins");
        short_doc.auto_margins = true;
        short_doc.paragraphs = vec![Paragraph::new(0, "Brief single paragraph.")];
        short_doc.signature = Some(SignatureBlock {
            name_line: "ALEX MORGAN".into(),
            title_or_office_line: "79 FS/DO".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        let short_files =
            parse_and_validate_zip(&export_document(&short_doc, ExportFormat::Docx).unwrap());
        let short_xml = zip_text(&short_files, "word/document.xml");
        assert!(short_xml.contains("w:right=\"2160\" w:bottom=\"1440\" w:left=\"2160\""));
        // Signature block line hangs under 3rd char on top of 4320 base indent
        let two_char_hang = pt_to_twips(text_width_pt("AL", 12.0));
        let expected_ind = 4320 + two_char_hang;
        assert!(
            short_xml.contains(&format!(
                "<w:ind w:left=\"{expected_ind}\" w:hanging=\"{two_char_hang}\"/>"
            )),
            "expected signature indent at 4.5\" page axis ({expected_ind})"
        );
        // Single-paragraph memo must NOT emit "1." label
        assert!(!short_xml.contains(">1.</w:t>"));

        // Override to strict 1.0" = 1440 twips
        short_doc.auto_margins = false;
        let strict_files =
            parse_and_validate_zip(&export_document(&short_doc, ExportFormat::Docx).unwrap());
        let strict_xml = zip_text(&strict_files, "word/document.xml");
        assert!(strict_xml.contains("w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\""));
    }

    #[test]
    fn docx_seven_level_hierarchy_uses_first_line_indent_flush_left_and_underlines() {
        let mut doc = MfrDocument::new_mfr("Seven Level Hierarchy");
        doc.letterhead.mode = LetterheadMode::PlainBond;
        doc.paragraphs = (0..=6)
            .map(|d| Paragraph::new(d, format!("Body text at depth {d}.")))
            .collect();

        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        let xml = zip_text(&files, "word/document.xml");
        let hdr1 = zip_text(&files, "word/header1.xml");

        // PlainBond emits empty first-page header (no letterhead text)
        assert!(!hdr1.contains("DEPARTMENT OF THE AIR FORCE"));

        // All 7 labels present
        assert!(xml.contains(">1.</w:t>"));
        assert!(xml.contains(">a.</w:t>"));
        assert!(xml.contains(">(1)</w:t>"));
        assert!(xml.contains(">(a)</w:t>"));
        assert!(xml.contains(">[1]</w:t>"));

        // Depth 4 (`1`) and Depth 5 (`a`) have underlined label runs ONLY (exactly 2 underlines)
        assert_eq!(xml.matches("<w:u w:val=\"single\"/>").count(), 2);
        assert!(xml.contains("<w:u w:val=\"single\"/></w:rPr><w:t xml:space=\"preserve\">1</w:t>"));
        assert!(xml.contains("<w:u w:val=\"single\"/></w:rPr><w:t xml:space=\"preserve\">a</w:t>"));

        // Every subparagraph (depths 1..=6) has w:left="0" with strictly increasing w:firstLine
        let mut first_lines = Vec::new();
        for segment in xml.split("<w:ind w:left=\"0\" w:firstLine=\"").skip(1) {
            let num: u32 = segment
                .split('"')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            first_lines.push(num);
        }
        assert_eq!(first_lines.len(), 6, "depths 1..=6 must each use firstLine indent with left=0");
        for pair in first_lines.windows(2) {
            assert!(
                pair[1] > pair[0],
                "subparagraph firstLine indents must strictly increase: {first_lines:?}"
            );
        }
    }

    #[test]
    fn docx_respects_auto_fit_font_size_and_continuation_page_number_rules() {
        let mut doc = mfr_fixture();
        let mut metrics = compute_layout_metrics(&doc);
        metrics.font_size_pt = 11.0;
        let files_11 = parse_and_validate_zip(&DocxExporter.export_bytes(&doc, &metrics).unwrap());
        assert!(zip_text(&files_11, "word/styles.xml").contains("<w:sz w:val=\"22\"/>"));
        assert!(zip_text(&files_11, "word/document.xml").contains("<w:sz w:val=\"22\"/>"));

        metrics.font_size_pt = 10.0;
        let files_10 = parse_and_validate_zip(&DocxExporter.export_bytes(&doc, &metrics).unwrap());
        assert!(zip_text(&files_10, "word/styles.xml").contains("<w:sz w:val=\"20\"/>"));

        // 2-page memo with show_page_numbers_on_two_page = false omits PAGE field in header2
        doc.show_page_numbers_on_two_page = false;
        metrics.page_count = 2;
        let files_2p_off =
            parse_and_validate_zip(&DocxExporter.export_bytes(&doc, &metrics).unwrap());
        assert!(!zip_text(&files_2p_off, "word/header2.xml").contains(" PAGE "));

        // 3-page memo always includes PAGE field even when show_page_numbers_on_two_page = false
        metrics.page_count = 3;
        let files_3p = parse_and_validate_zip(&DocxExporter.export_bytes(&doc, &metrics).unwrap());
        assert!(zip_text(&files_3p, "word/header2.xml").contains(" PAGE "));
    }

    #[test]
    fn docx_supports_in_turn_indorsement_explanatory_and_compact_variants() {
        // IN TURN
        let mut in_turn = MfrDocument::new_mfr("Quarterly Exercise Routing");
        in_turn.kind = DocumentKind::InTurnMemo;
        in_turn.memorandum_for = vec!["79 FS/DO".into(), "79 FS/CC".into()];
        in_turn.from = Some(OriginAddress {
            org_symbol: "20 FW/XP".into(),
            street_address: None,
            city_state_zip: None,
        });
        let in_turn_xml = zip_text(
            &parse_and_validate_zip(&export_document(&in_turn, ExportFormat::Docx).unwrap()),
            "word/document.xml",
        );
        assert!(in_turn_xml.contains(">IN TURN</w:t>"));

        // Indorsement
        let mut ind_doc = MfrDocument::new_mfr("Training Request");
        ind_doc.kind = DocumentKind::IndorsementMemo;
        ind_doc.date = "2026-10-15".parse().unwrap();
        ind_doc.memorandum_for = vec!["20 OG/CC".into()];
        ind_doc.from = Some(OriginAddress {
            org_symbol: "79 FS/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        ind_doc.indorsements = vec![IndorsementBlock {
            id: test_uuid(8).parse().unwrap(),
            number: 1,
            office_symbol: "20 OG/CC".into(),
            date: "2026-10-16".parse().unwrap(),
            memorandum_for: "20 FW/CC".into(),
            paragraphs: vec![Paragraph::new(0, "Concur and recommend approval.")],
            signature: Some(SignatureBlock {
                name_line: "SAMUEL T. COLE, Colonel, USAF".into(),
                title_or_office_line: "Commander".into(),
                organization_line: None,
                electronic_signed_stamp: false,
                person_id: None,
            }),
        }];
        let ind_xml = zip_text(
            &parse_and_validate_zip(&export_document(&ind_doc, ExportFormat::Docx).unwrap()),
            "word/document.xml",
        );
        assert!(ind_xml.contains("1st Ind, 20 OG/CC"));
        assert!(ind_xml.contains("16 October 2026"));
        assert!(ind_xml.contains("20 FW/CC"));
        assert!(ind_xml.contains("Concur and recommend approval."));
        assert!(ind_xml.contains("SAMUEL T. COLE, Colonel, USAF"));

        // Explanatory Note MFR
        let mut expl = MfrDocument::new_mfr("Ignored Subject");
        expl.kind = DocumentKind::MfrExplanatoryNote;
        expl.date = "2026-10-15".parse().unwrap();
        expl.paragraphs = vec![Paragraph::new(0, "Coordinated verbally with 20 FW/JA.")];
        expl.signature = Some(SignatureBlock {
            name_line: "JORDAN K. VANCE".into(),
            title_or_office_line: "79 FS/DO".into(),
            organization_line: Some("79th Fighter Squadron".into()),
            electronic_signed_stamp: false,
            person_id: None,
        });
        let expl_files =
            parse_and_validate_zip(&export_document(&expl, ExportFormat::Docx).unwrap());
        let expl_xml = zip_text(&expl_files, "word/document.xml");
        assert!(expl_xml.contains("MEMO FOR RECORD"));
        assert!(expl_xml.contains("15 Oct 26"));
        assert!(!expl_xml.contains("SUBJECT:"));
        assert!(!expl_xml.contains("79th Fighter Squadron"));
        // AFH 33-337 p. 188: explanatory notes are signed with the last name only.
        assert!(expl_xml.contains(">VANCE</w:t>"));
        assert!(!expl_xml.contains("JORDAN K. VANCE"));
        assert!(!expl_xml.contains(">79 FS/DO</w:t>"));
        assert!(!zip_text(&expl_files, "word/header1.xml").contains("DEPARTMENT OF THE AIR FORCE"));

        // Compact Note MFR
        let mut compact = MfrDocument::new_mfr("");
        compact.kind = DocumentKind::MfrCompactNote;
        compact.date = "2026-02-19".parse().unwrap();
        compact.paragraphs = vec![Paragraph::new(0, "Verified schedule change via phone.")];
        compact.signature = Some(SignatureBlock {
            name_line: "MARTEL R. WESTHALLER III, Colonel, USAF".into(),
            title_or_office_line: "Commander".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        let compact_xml = zip_text(
            &parse_and_validate_zip(&export_document(&compact, ExportFormat::Docx).unwrap()),
            "word/document.xml",
        );
        // AFH 33-337 p. 188: last name and day/month below the text at 4.5", not inline.
        assert!(compact_xml.contains(">MR:  Verified schedule change via phone.</w:t>"));
        assert!(!compact_xml.contains("(WESTHALLER"));
        let left = pt_to_twips(mfr_layout::compute_layout_metrics(&compact).margins.left_pt);
        let sig_ind = format!("<w:ind w:left=\"{}\"/>", SIGNATURE_X_TWIPS - left);
        let name_at = compact_xml.find(">WESTHALLER</w:t>").expect("last name");
        let date_at = compact_xml.find(">19 Feb</w:t>").expect("day/month");
        assert!(name_at < date_at);
        let name_para = &compact_xml[compact_xml[..name_at].rfind("<w:p>").unwrap()..name_at];
        assert!(name_para.contains(&sig_ind), "{name_para}");
    }

    #[test]
    fn docx_attachments_overflow_emits_listed_on_next_page_and_page_break() {
        let mut doc = MfrDocument::new_mfr("Attachment Overflow Test");
        doc.auto_margins = false;
        doc.auto_fit_font = false;
        // Start with 1 paragraph and grow until Page 1 holds the signature + "(listed on next page)"
        // while the 6-item attachment list overflows onto Page 2.
        doc.paragraphs = vec![Paragraph::new(0, "Initial operational coordination summary.")];
        doc.signature = Some(SignatureBlock {
            name_line: "JORDAN K. VANCE".into(),
            title_or_office_line: "79 FS/DO".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.attachments = (1..=6)
            .map(|i| AttachmentItem {
                id: test_uuid(20 + i).parse().unwrap(),
                description: format!("Annex {i} Supporting Data Package, 15 Oct 26"),
                classification: None,
                copies: None,
                separate_cover: false,
                notal: false,
            })
            .collect();

        while !layout_document(&doc).attachments_on_separate_page && doc.paragraphs.len() < 40 {
            doc.paragraphs.push(Paragraph::new(
                0,
                "Additional operational coordination line item.",
            ));
        }
        let rendered = layout_document(&doc);
        assert!(
            rendered.attachments_on_separate_page,
            "fixture must trigger attachments_on_separate_page"
        );

        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        let xml = zip_text(&files, "word/document.xml");
        assert!(xml.contains("6 Attachments (listed on next page)"));
        assert!(xml.contains("<w:pageBreakBefore/>"));
        assert!(xml.contains("6 Attachments:"));
        assert!(xml.contains("Annex 1 Supporting Data Package, 15 Oct 26"));
        assert!(xml.contains("Annex 6 Supporting Data Package, 15 Oct 26"));
    }

    #[test]
    fn docx_escapes_xml_special_characters_and_strips_control_bytes() {
        let mut doc = MfrDocument::new_mfr("R&D <Alpha> \"Test\" 'Quote'");
        doc.paragraphs = vec![Paragraph::new(
            0,
            "Check A & B < C > D \"E\" 'F' with bell\x07removed.",
        )];
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        let xml = zip_text(&files, "word/document.xml");
        let core = zip_text(&files, "docProps/core.xml");

        assert!(xml.contains("R&amp;D &lt;Alpha&gt; &quot;Test&quot; &apos;Quote&apos;"));
        assert!(xml.contains("Check A &amp; B &lt; C &gt; D &quot;E&quot; &apos;F&apos; with bellremoved."));
        assert!(!xml.contains('\x07'));
        assert!(core.contains("R&amp;D &lt;Alpha&gt; &quot;Test&quot; &apos;Quote&apos;"));
    }

    /// Lightweight XML well-formedness check verifying balanced open/close tags across every
    /// part of an exported `.docx` archive.
    fn assert_xml_well_formed(part: &str, xml: &str) {
        assert!(
            xml.starts_with("<?xml version=\"1.0\""),
            "{part}: missing XML declaration"
        );
        let bytes = xml.as_bytes();
        let mut i = xml.find("?>").expect("unterminated XML declaration") + 2;
        let mut stack: Vec<String> = Vec::new();
        while i < bytes.len() {
            if bytes[i] == b'<' {
                let end = xml[i..].find('>').unwrap_or_else(|| panic!("{part}: unclosed '<' at {i}")) + i;
                let tag = &xml[i + 1..end];
                assert!(!tag.is_empty(), "{part}: empty tag <> at {i}");
                if let Some(closing) = tag.strip_prefix('/') {
                    let expected = stack
                        .pop()
                        .unwrap_or_else(|| panic!("{part}: unexpected closing tag </{closing}>"));
                    assert_eq!(
                        closing.trim(),
                        expected,
                        "{part}: mismatched closing tag </{closing}> for <{expected}>"
                    );
                } else {
                    let self_closing = tag.ends_with('/');
                    let name = tag
                        .split(|c: char| c.is_ascii_whitespace() || c == '/')
                        .next()
                        .unwrap();
                    assert!(!name.is_empty(), "{part}: unnamed tag <{tag}>");
                    // Ensure all attribute quotes are balanced inside the tag.
                    assert_eq!(
                        tag.bytes().filter(|&b| b == b'"').count() % 2,
                        0,
                        "{part}: unbalanced quotes in <{tag}>"
                    );
                    if !self_closing {
                        stack.push(name.to_string());
                    }
                }
                i = end + 1;
            } else {
                // Verify no bare '&' outside known XML entities in text nodes.
                if bytes[i] == b'&' {
                    let tail = &xml[i..];
                    assert!(
                        tail.starts_with("&amp;")
                            || tail.starts_with("&lt;")
                            || tail.starts_with("&gt;")
                            || tail.starts_with("&quot;")
                            || tail.starts_with("&apos;"),
                        "{part}: unescaped '&' near {:?}",
                        &tail[..tail.len().min(16)]
                    );
                }
                i += 1;
            }
        }
        assert!(stack.is_empty(), "{part}: unclosed XML tags: {stack:?}");
    }

    #[test]
    fn docx_all_ooxml_parts_are_well_formed_xml_across_fixtures() {
        let mut expl = MfrDocument::new_mfr("Explanatory");
        expl.kind = DocumentKind::MfrExplanatoryNote;
        expl.paragraphs = vec![Paragraph::new(0, "Note text.")];

        let mut compact = MfrDocument::new_mfr("");
        compact.kind = DocumentKind::MfrCompactNote;
        compact.paragraphs = vec![Paragraph::new(0, "Compact text.")];

        let fixtures = [
            mfr_fixture(),
            official_memo_fixture(),
            expl,
            compact,
            MfrDocument::new_mfr("R&D <Check>"),
        ];

        for doc in &fixtures {
            let bytes = export_document(doc, ExportFormat::Docx).unwrap();
            let files = parse_and_validate_zip(&bytes);
            for (name, payload) in &files {
                if name.starts_with("word/media/") {
                    continue; // binary seal image
                }
                let xml = std::str::from_utf8(payload).expect("UTF-8 XML part");
                assert_xml_well_formed(name, xml);
            }
        }
    }

    #[test]
    fn docx_embeds_default_daf_seal_in_first_page_header() {
        let doc = mfr_fixture();
        let bytes = export_document(&doc, ExportFormat::Docx).unwrap();
        let files = parse_and_validate_zip(&bytes);

        // Real PNG payload, byte-identical to the packaged DAF seal.
        assert_eq!(files.get("word/media/seal.png").map(Vec::as_slice), Some(mfr_core::DAF_SEAL_PNG));
        assert!(zip_text(&files, "[Content_Types].xml")
            .contains("<Default Extension=\"png\" ContentType=\"image/png\"/>"));
        let rels = zip_text(&files, "word/_rels/header1.xml.rels");
        assert!(rels.contains("Id=\"rId1\"") && rels.contains("Target=\"media/seal.png\""));

        let header1 = zip_text(&files, "word/header1.xml");
        assert!(header1.contains("<w:drawing>") && header1.contains("<wp:anchor"));
        assert!(header1.contains("<a:blip r:embed=\"rId1\"/>"));
        // 0.5" from the page's top-left (457200 EMU), 1" square (914400 EMU).
        assert!(header1.contains("<wp:posOffset>457200</wp:posOffset>"));
        assert!(header1.contains("<wp:extent cx=\"914400\" cy=\"914400\"/>"));
        assert!(header1.contains("relativeFrom=\"page\""));
        // Letterhead text is still present and the continuation header has no seal.
        assert!(header1.contains("DEPARTMENT OF THE AIR FORCE"));
        assert!(!zip_text(&files, "word/header2.xml").contains("<w:drawing>"));
    }

    #[test]
    fn usafa_squadron_patch_is_embedded_as_the_unit_seal() {
        let mut doc = mfr_fixture();
        let sq = mfr_core::CadetSquadron::get(21).unwrap();
        doc.letterhead.unit_seal_path = Some(sq.seal_key());
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        assert_eq!(files.get("word/media/unit_seal.jpg").map(Vec::as_slice), Some(sq.patch_jpeg()));

        let pdf = export_document(&doc, ExportFormat::Pdf).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/UnitSeal") && text.contains("/DCTDecode"));
    }

    #[test]
    fn docx_embeds_unit_seal_on_the_right_alongside_the_daf_seal() {
        let path = std::env::temp_dir().join(format!("mfr-docx-unit-{}.png", std::process::id()));
        std::fs::write(&path, mfr_core::DAF_SEAL_PNG).unwrap();
        let mut doc = mfr_fixture();
        doc.letterhead.unit_seal_path = Some(path.to_string_lossy().into_owned());
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        let _ = std::fs::remove_file(&path);

        assert!(files.contains_key("word/media/seal.png"));
        assert!(files.contains_key("word/media/unit_seal.png"));
        let rels = zip_text(&files, "word/_rels/header1.xml.rels");
        assert!(rels.contains("Id=\"rId1\"") && rels.contains("media/seal.png"));
        assert!(rels.contains("Id=\"rId2\"") && rels.contains("media/unit_seal.png"));
        let header1 = zip_text(&files, "word/header1.xml");
        assert!(header1.contains("<a:blip r:embed=\"rId1\"/>") && header1.contains("<a:blip r:embed=\"rId2\"/>"));
        // Unit seal: 612 - 36 - 72 = 504 pt = 6400800 EMU from the left of the page.
        assert!(header1.contains("<wp:posOffset>6400800</wp:posOffset>"));
        assert_eq!(header1.matches("<wp:anchor").count(), 2);
        // PNG default declared once.
        assert_eq!(zip_text(&files, "[Content_Types].xml").matches("Extension=\"png\"").count(), 1);

        // Unit seal still appears when the DAF seal is hidden.
        let mut hidden = doc.clone();
        hidden.letterhead.show_seal = false;
        let path2 = std::env::temp_dir().join(format!("mfr-docx-unit2-{}.png", std::process::id()));
        std::fs::write(&path2, mfr_core::DAF_SEAL_PNG).unwrap();
        hidden.letterhead.unit_seal_path = Some(path2.to_string_lossy().into_owned());
        let files = parse_and_validate_zip(&export_document(&hidden, ExportFormat::Docx).unwrap());
        let _ = std::fs::remove_file(&path2);
        assert!(!files.contains_key("word/media/seal.png"));
        assert!(files.contains_key("word/media/unit_seal.png"));
    }

    #[test]
    fn docx_omits_seal_when_hidden_or_not_computer_generated() {
        let mut doc = mfr_fixture();
        doc.letterhead.show_seal = false;
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        assert!(!files.contains_key("word/media/seal.png"));
        assert!(!files.contains_key("word/_rels/header1.xml.rels"));
        assert!(!zip_text(&files, "word/header1.xml").contains("<w:drawing>"));

        let mut doc = mfr_fixture();
        doc.letterhead.mode = LetterheadMode::PlainBond;
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        assert!(!files.keys().any(|k| k.starts_with("word/media/")));
    }

    #[test]
    fn docx_embeds_custom_jpeg_unit_seal_with_correct_aspect() {
        let path = std::env::temp_dir().join(format!("mfr-docx-seal-{}.jpg", std::process::id()));
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 50, 0x00, 100, 0x03]);
        jpg.extend_from_slice(&[0x01, 0x11, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00]);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9]);
        std::fs::write(&path, &jpg).unwrap();

        let mut doc = mfr_fixture();
        doc.letterhead.custom_seal_path = Some(path.to_string_lossy().into_owned());
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        let _ = std::fs::remove_file(&path);

        assert_eq!(files.get("word/media/seal.jpg"), Some(&jpg));
        assert!(!files.contains_key("word/media/seal.png"));
        assert!(zip_text(&files, "[Content_Types].xml")
            .contains("<Default Extension=\"jpg\" ContentType=\"image/jpeg\"/>"));
        let header1 = zip_text(&files, "word/header1.xml");
        // 2:1 image letterboxed inside the 1" square: 914400 x 457200 EMU, centered vertically.
        assert!(header1.contains("<wp:extent cx=\"914400\" cy=\"457200\"/>"));
        assert!(header1.contains("<wp:posOffset>685800</wp:posOffset>"));
    }

    #[test]
    fn docx_body_never_ends_with_a_bare_table() {
        // Dual signatures with no attachments / cc / distribution: the table is the last block.
        let mut doc = official_memo_fixture();
        doc.attachments.clear();
        doc.courtesy_copies.clear();
        doc.distribution.clear();
        doc.automated_file_designator = None;
        doc.indorsements.clear();
        let bytes = export_document(&doc, ExportFormat::Docx).unwrap();
        let files = parse_and_validate_zip(&bytes);
        let xml = zip_text(&files, "word/document.xml");

        let tbl_end = xml.rfind("</w:tbl>").expect("dual signature table");
        let after = &xml[tbl_end + "</w:tbl>".len()..];
        assert!(
            after.starts_with("<w:p>"),
            "a paragraph must follow the trailing table, got: {}",
            &after[..after.len().min(80)]
        );
        // 1 pt exact-height spacer: invisible and never forces a page break.
        assert!(after.contains("w:line=\"20\" w:lineRule=\"exact\""));
        assert!(after.contains("<w:sectPr>"));
        assert_xml_well_formed("word/document.xml", &xml);
    }

    // ---- AFH 33-337 compliance-fix regressions ----------------------------------------

    fn sig(name: &str) -> SignatureBlock {
        SignatureBlock {
            name_line: name.into(),
            title_or_office_line: "Commander".into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        }
    }

    fn docx_xml(doc: &MfrDocument) -> String {
        let files = parse_and_validate_zip(&export_document(doc, ExportFormat::Docx).unwrap());
        let xml = zip_text(&files, "word/document.xml");
        assert_xml_well_formed("word/document.xml", &xml);
        xml
    }

    /// A short (widened-margin) memo whose attachment list overflows onto its own page.
    fn widened_overflow_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Widened Margin Overflow");
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_fit_font = false;
        doc.memorandum_for = vec!["20 OG/CC".into()];
        doc.paragraphs = vec![Paragraph::new(0, "Short body text for a short memorandum.")];
        doc.signature = Some(sig("PAT Q. MORGAN, Colonel, USAF"));
        let mut n = 10;
        loop {
            doc.attachments = (1..=n)
                .map(|i| AttachmentItem {
                    id: test_uuid(30).parse().unwrap(),
                    description: format!("Supporting Item {i}, 15 Oct 26"),
                    classification: None,
                    copies: None,
                    separate_cover: false,
                    notal: false,
                })
                .collect();
            if layout_document(&doc).attachments_on_separate_page {
                return doc;
            }
            n += 1;
            assert!(n < 80, "fixture must overflow the attachment list");
        }
    }

    #[test]
    fn docx_continuation_pages_use_one_inch_margins() {
        let doc = widened_overflow_fixture();
        let metrics = compute_layout_metrics(&doc);
        let page1_left = pt_to_twips(metrics.margins.left_pt);
        assert!(page1_left > 1_440, "fixture uses widened page-1 margins");
        let xml = docx_xml(&doc);

        // Page 1's section ends with a section break carrying the widened margins and the
        // letterhead header; the final section uses 1" margins and the page-number header.
        let sects: Vec<&str> = xml.split("<w:sectPr>").skip(1).collect();
        assert_eq!(sects.len(), 2, "two sections");
        assert!(sects[0].contains(&format!("w:left=\"{page1_left}\"")));
        assert!(sects[0].contains("<w:titlePg/>"));
        assert!(sects[0].contains("w:type=\"first\""));
        assert!(sects[1].contains("w:left=\"1440\"") && sects[1].contains("w:right=\"1440\""));
        assert!(!sects[1].contains("<w:titlePg/>"));
        assert!(!sects[1].contains("w:type=\"first\""));
        // The section break already starts the new page: no extra pageBreakBefore.
        assert!(!xml.contains("<w:pageBreakBefore/>"));
        let list = xml.find(">2 Attachments:</w:t>").or_else(|| xml.find(" Attachments:</w:t>"));
        assert!(list.unwrap() > xml.find("<w:sectPr>").unwrap());

        // Strict 1" margins: a single section and an ordinary page break.
        let mut strict = doc.clone();
        strict.auto_margins = false;
        let xml = docx_xml(&strict);
        assert_eq!(xml.matches("<w:sectPr>").count(), 1);
        assert!(xml.contains("<w:pageBreakBefore/>"));
    }

    #[test]
    fn docx_distribution_overflow_lists_on_next_page() {
        let mut doc = MfrDocument::new_mfr("Distribution Overflow");
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_margins = false;
        doc.auto_fit_font = false;
        doc.memorandum_for = vec!["DISTRIBUTION".into()];
        doc.signature = Some(sig("PAT Q. MORGAN, Colonel, USAF"));
        doc.distribution = (1..=12).map(|i| format!("{i} FW/CC")).collect();
        doc.paragraphs = vec![Paragraph::new(0, "Opening paragraph.")];
        while !layout_document(&doc).distribution_on_separate_page {
            doc.paragraphs.push(Paragraph::new(0, "Additional coordination line item."));
            assert!(doc.paragraphs.len() < 80, "fixture must overflow the distribution list");
        }
        let xml = docx_xml(&doc);
        let notice = xml.find(">DISTRIBUTION (listed on next page)</w:t>").expect("notice");
        let heading = xml.find(">DISTRIBUTION:</w:t>").expect("list heading");
        assert!(notice < heading);
        let heading_para = &xml[xml[..heading].rfind("<w:p>").unwrap()..heading];
        assert!(heading_para.contains("<w:pageBreakBefore/>"));
        assert!(xml.contains(">12 FW/CC</w:t>"));
    }

    fn indorsed_fixture() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Training Request");
        doc.kind = DocumentKind::IndorsementMemo;
        doc.date = "2026-10-15".parse().unwrap();
        doc.auto_margins = false;
        doc.auto_fit_font = false;
        doc.memorandum_for = vec!["20 OG/CC".into()];
        doc.from = Some(OriginAddress {
            org_symbol: "79 FS/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        doc.paragraphs = vec![Paragraph::new(0, "Request approval.")];
        doc.signature = Some(sig("PAT Q. MORGAN, Lieutenant Colonel, USAF"));
        let ind = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        ind.date = "2026-10-16".parse().unwrap();
        ind.paragraphs[0].text = "Concur.".into();
        doc
    }

    #[test]
    fn docx_indorsement_starts_on_second_line_below() {
        let doc = indorsed_fixture();
        let xml = docx_xml(&doc);
        let at = xml.find(">1st Ind, 20 OG/CC</w:t>").expect("indorsement heading");
        let para = &xml[xml[..at].rfind("<w:p>").unwrap()..at];
        let one_line = pt_to_twips(line_height_pt(12.0));
        assert!(
            para.contains(&format!("w:before=\"{one_line}\"")),
            "1 blank line above the indorsement (p. 182): {para}"
        );
    }

    #[test]
    fn docx_separate_page_indorsement_uses_page_183_heading() {
        let mut doc = indorsed_fixture();
        while layout_document(&doc).separate_page_indorsements.is_empty() {
            doc.paragraphs.push(Paragraph::new(0, "Additional justification line."));
            assert!(doc.paragraphs.len() < 80, "fixture must push the indorsement to a new page");
        }
        let xml = docx_xml(&doc);
        assert!(!xml.contains(">1st Ind, 20 OG/CC</w:t>"));
        let line1 = xml
            .find(">1st Ind to 79 FS/CC, 15 October 2026, Training Request</w:t>")
            .expect("p. 183 line 1");
        let para = &xml[xml[..line1].rfind("<w:p>").unwrap()..line1];
        assert!(para.contains("<w:pageBreakBefore/>"));
        let office = xml[line1..].find(">20 OG/CC</w:t>").expect("indorsing office") + line1;
        let date = xml[office..].find(">16 October 2026</w:t>").expect("indorsement date") + office;
        let memo_for = xml[date..].find(">MEMORANDUM FOR</w:t>").expect("memo for") + date;
        assert!(xml[memo_for..].contains(">20 FW/CC</w:t>"));
    }

    #[test]
    fn docx_explanatory_note_signoff_and_record_markers() {
        let mut doc = MfrDocument::new_mfr("");
        doc.kind = DocumentKind::MfrExplanatoryNote;
        doc.date = "2026-10-15".parse().unwrap();
        doc.paragraphs = vec![Paragraph::new(0, "Coordinated verbally with 20 FW/JA.")];
        doc.signature = Some(sig("JORDAN K. VANCE"));
        let xml = docx_xml(&doc);
        let name = xml.find(">VANCE</w:t>").unwrap();
        let para = &xml[xml[..name].rfind("<w:p>").unwrap()..name];
        assert!(para.contains("w:before=\"0\""), "name directly below the text: {para}");

        doc.memorandum_for = vec!["MR ON REVERSE".into()];
        let xml = docx_xml(&doc);
        assert!(xml.contains(">MR ON REVERSE</w:t>"));
        assert!(!xml.contains(">15 Oct 26</w:t>"), "record-copy markers carry no date");
    }

    // ---- Long / dual signature stress matrix ------------------------------------------

    const GENERAL: &str = "MARTEL R. WESTHALLER III, Brigadier General, USAF, MC";

    fn long_sig(name: &str) -> SignatureBlock {
        SignatureBlock {
            name_line: name.into(),
            title_or_office_line:
                "Deputy Chief of Staff for Strategic Plans, Programs, and Requirements Integration"
                    .into(),
            organization_line: Some(
                "Headquarters Air Combat Command, Joint Base Langley-Eustis, Virginia".into(),
            ),
            electronic_signed_stamp: false,
            person_id: None,
        }
    }

    /// `(left, hanging)` indent twips of the `<w:p>` that contains `text` (`None` when absent).
    fn para_indent(xml: &str, text: &str) -> Option<(u32, u32)> {
        let at = xml.find(&format!(">{text}</w:t>"))?;
        let para = &xml[xml[..at].rfind("<w:p>")?..at];
        let attr = |name: &str| -> u32 {
            para.find(name)
                .and_then(|i| para[i + name.len()..].split('"').next())
                .and_then(|v| v.parse().ok())
                .unwrap_or(0)
        };
        Some((attr("w:left=\""), attr("w:hanging=\"")))
    }

    fn stress_docx(name: &str, auto_margins: bool, authority: bool) -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Long Signature");
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_margins = auto_margins;
        doc.paragraphs = vec![Paragraph::new(0, "Body text.")];
        doc.authority_line = authority.then(|| "FOR THE COMMANDER".to_string());
        doc.signature = Some(long_sig(name));
        doc
    }

    #[test]
    fn docx_long_single_name_shifts_block_and_authority_left_of_4_5_inches() {
        for auto in [true, false] {
            let doc = stress_docx(GENERAL, auto, true);
            let xml = docx_xml(&doc);
            let ctx_left = pt_to_twips(mfr_layout::compute_layout_metrics(&doc).margins.left_pt);
            let ctx_right = pt_to_twips(mfr_layout::compute_layout_metrics(&doc).margins.right_pt);
            let printable = LETTER_WIDTH_TWIPS - ctx_left - ctx_right;
            let (name_left, name_hang) = para_indent(&xml, GENERAL).expect("name para");
            let base = name_left - name_hang;
            let width = pt_to_twips(text_width_pt(GENERAL, 12.0));
            assert!(base + 2 < SIGNATURE_X_TWIPS - ctx_left, "shifted left of 4.5\" (auto={auto})");
            assert!(base + width <= printable + 2, "name fits before the right margin (auto={auto})");
            // Title and organization hang from the same shifted x.
            let (t_left, t_hang) = para_indent(&xml, "Deputy Chief of Staff for Strategic Plans, Programs, and Requirements Integration").unwrap();
            assert_eq!(t_left - t_hang, base);
            // Authority line shares the shifted x.
            assert_eq!(para_indent(&xml, "FOR THE COMMANDER").unwrap().0, base);
        }
    }

    #[test]
    fn docx_short_name_stays_at_4_5_inches_and_wider_than_page_name_goes_to_margin() {
        let xml = docx_xml(&stress_docx("JOHN A. DOE", false, true));
        let (l, h) = para_indent(&xml, "JOHN A. DOE").unwrap();
        assert_eq!(l - h, SIGNATURE_X_TWIPS - 1440);
        let huge = format!("{} III, Lieutenant General, USAF, MC", "WESTHALLER-MONTGOMERY".repeat(2));
        let xml = docx_xml(&stress_docx(&huge, false, true));
        let (l, h) = para_indent(&xml, &huge).unwrap();
        assert_eq!(l - h, 0, "block starts at the left margin");
        assert!(h > 0, "wrapped name hangs under the 3rd character");
        assert_eq!(para_indent(&xml, "FOR THE COMMANDER").unwrap().0, 0);
    }

    #[test]
    fn docx_dual_signature_columns_keep_gutter_and_fit_both_margins() {
        for auto in [true, false] {
            let mut doc = stress_docx(GENERAL, auto, false);
            doc.dual_signature_left = Some(long_sig(GENERAL));
            let xml = docx_xml(&doc);
            let metrics = mfr_layout::compute_layout_metrics(&doc);
            let m = metrics.margins;
            let (left, right) = (pt_to_twips(m.left_pt), pt_to_twips(m.right_pt));
            let printable = LETTER_WIDTH_TWIPS - left - right;
            let col1 = pt_to_twips(metrics.signature_x_pt) - left;
            assert!(xml.contains(&format!("<w:gridCol w:w=\"{col1}\"/>")), "col 1 matches balanced split");
            assert!(xml.contains(&format!("<w:gridCol w:w=\"{}\"/>", printable - col1)));
            // Junior cell reserves the 0.25" gutter so its text can never touch column 2.
            assert!(xml.contains(&format!(
                "<w:tcMar><w:right w:w=\"{DUAL_SIGNATURE_GUTTER_TWIPS}\" w:type=\"dxa\"/></w:tcMar>"
            )));
            // The junior name (wider than its cell) wraps inside it: cell text width < name width.
            let cell_w = col1 - DUAL_SIGNATURE_GUTTER_TWIPS;
            assert!(pt_to_twips(text_width_pt(GENERAL, 12.0)) > cell_w);
            // Both cells hang continuation lines under the 3rd character.
            let two = pt_to_twips(text_width_pt("MA", 12.0));
            assert!(xml.matches(&format!("w:left=\"{two}\" w:hanging=\"{two}\"")).count() >= 2);
        }
    }

    #[test]
    fn docx_note_signoff_uses_last_name_for_primary_and_junior() {
        for kind in [DocumentKind::MfrExplanatoryNote, DocumentKind::MfrCompactNote] {
            let mut doc = MfrDocument::new_mfr("Note");
            doc.kind = kind;
            doc.paragraphs = vec![Paragraph::new(0, "Verified.")];
            doc.signature = Some(long_sig(GENERAL));
            doc.dual_signature_left = Some(long_sig("JANE B. ROE"));
            let xml = docx_xml(&doc);
            assert!(xml.contains(">WESTHALLER</w:t>"));
            assert!(xml.contains(">ROE</w:t>"));
            assert!(!xml.contains("Brigadier General"), "no rank line on a note sign-off");
            assert!(!xml.contains("Deputy Chief of Staff"), "no title line on a note sign-off");
        }
    }

    // ---- Decision memorandum & AFH 33-337 pass-2 regressions -------------------------

    fn decision_fixture() -> MfrDocument {
        let mut doc = official_memo_fixture();
        doc.set_document_kind(DocumentKind::DecisionMemo, None);
        let d = &mut doc.decision_blocks[0];
        d.heading = Some("20 FW/CC DECISION".into());
        d.outcome = Some(mfr_core::DecisionOutcome::Disapproved);
        d.comments = Some("Resubmit with FY27 funding.".into());
        d.signature = Some(sig("JANE R. ROE, Colonel, USAF"));
        doc
    }

    #[test]
    fn docx_renders_decision_block_with_underlined_outcome_and_signing_space() {
        let doc = decision_fixture();
        let xml = docx_xml(&doc);
        let choice = xml.find(">APPROVE</w:t>").expect("choice line");
        assert!(xml[choice..].contains(">DISAPPROVE</w:t>"));
        // The recorded decision is underlined; the other choice is not.
        let dis = xml.find(">DISAPPROVE</w:t>").unwrap();
        let run_start = xml[..dis].rfind("<w:r>").unwrap();
        assert!(xml[run_start..dis].contains("<w:u w:val=\"single\"/>"));
        let run_start = xml[..choice].rfind("<w:r>").unwrap();
        assert!(!xml[run_start..choice].contains("<w:u "));
        assert!(xml.contains(">20 FW/CC DECISION</w:t>"));
        assert!(xml.contains(">Resubmit with FY27 funding.</w:t>"));
        // Approver signature: 4 blank lines before the name, at 4.5", after the AFD.
        let name = xml.find(">JANE R. ROE, Colonel, USAF</w:t>").unwrap();
        let para = &xml[xml[..name].rfind("<w:p>").unwrap()..name];
        let ctx = DocxContext::new(&doc, &compute_layout_metrics(&doc), 12.0, 1);
        assert!(para.contains(&format!("w:before=\"{}\"", ctx.lines(4))), "{para}");
        assert!(para.contains(&format!("w:left=\"{}\"", ctx.sig_indent() + ctx.text_twips("JA"))));
        let afd = xml.find(">AFD: ").unwrap_or(0);
        assert!(afd < choice, "AFD closes the basic memorandum before the decision");
    }

    #[test]
    fn docx_uppercases_from_and_indorsement_office_symbols() {
        let mut doc = official_memo_fixture();
        doc.kind = DocumentKind::IndorsementMemo;
        doc.from.as_mut().unwrap().org_symbol = "20 fw/cc".into();
        doc.add_indorsement("20 og/cc", "20 FW/CC").paragraphs[0].text = "Concur.".into();
        let xml = docx_xml(&doc);
        assert!(xml.contains(">20 FW/CC</w:t>"));
        assert!(!xml.contains("20 fw/cc"));
        assert!(xml.contains(">1st Ind, 20 OG/CC</w:t>") || xml.contains(">20 OG/CC</w:t>"));
        assert!(!xml.contains("20 og/cc"));
        // Short memo: the indorsement follows on page 1 with the p. 182 heading.
        let mut short = MfrDocument::new_mfr("Short");
        short.kind = DocumentKind::IndorsementMemo;
        short.add_indorsement("20 og/cc", "20 FW/CC").paragraphs[0].text = "Concur.".into();
        assert!(docx_xml(&short).contains(">1st Ind, 20 OG/CC</w:t>"));
    }

    #[test]
    fn docx_letterhead_header_is_indented_into_the_seal_corridor() {
        let mut doc = official_memo_fixture();
        doc.letterhead.organization_line =
            "HEADQUARTERS AIR FORCE LIFE CYCLE MANAGEMENT CENTER WRIGHT-PATTERSON AFB".into();
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        let header = zip_text(&files, "word/header1.xml");
        let m = compute_layout_metrics(&doc);
        let left = 2_160 - pt_to_twips(m.margins.left_pt);
        let right = 2_160 - pt_to_twips(m.margins.right_pt);
        assert_eq!(header.matches(&format!("<w:ind w:left=\"{left}\" w:right=\"{right}\"/>")).count(), 2);
        doc.letterhead.show_seal = false;
        let files = parse_and_validate_zip(&export_document(&doc, ExportFormat::Docx).unwrap());
        assert!(!zip_text(&files, "word/header1.xml").contains("<w:ind "));
    }

    #[test]
    fn docx_natural_overflow_switches_page_two_to_one_inch_margins() {
        let mut doc = MfrDocument::new_mfr("Natural Overflow");
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_fit_font = false;
        doc.memorandum_for = vec!["20 OG/CC".into()];
        doc.paragraphs = vec![Paragraph::new(0, "Short body text for a short memorandum.")];
        doc.signature = Some(sig("PAT Q. MORGAN, Colonel, USAF"));
        let mut n = 5;
        loop {
            doc.courtesy_copies = (0..n)
                .map(|i| CourtesyCopyItem {
                    id: test_uuid(40).parse().unwrap(),
                    recipient: format!("{i} OSS/CC"),
                    note: None,
                })
                .collect();
            if layout_document(&doc).page2_start == Some(mfr_layout::FlowAnchor::CourtesyCopies) {
                break;
            }
            n += 1;
            assert!(n < 60, "fixture must push cc: to page 2");
        }
        assert!(compute_layout_metrics(&doc).margins.left_pt > 72.0);
        let xml = docx_xml(&doc);
        let sects: Vec<&str> = xml.split("<w:sectPr>").skip(1).collect();
        assert_eq!(sects.len(), 2, "page 1 closes with a section break");
        assert!(sects[1].contains("w:left=\"1440\"") && sects[1].contains("w:right=\"1440\""));
        assert!(xml.find("<w:sectPr>").unwrap() < xml.find(">cc:</w:t>").unwrap());
    }

    #[test]
    fn docx_multi_column_memorandum_for_uses_tab_stops() {
        let mut doc = official_memo_fixture();
        doc.memorandum_for = vec!["42 ABW/JA  42 ABW/SE  42 ABW/XP".into(), "42 MSG/CC  42 MDG/CC".into()];
        let xml = docx_xml(&doc);
        let first = xml.find(">MEMORANDUM FOR</w:t>").unwrap();
        let para_end = first + xml[first..].find("</w:p>").unwrap();
        let para = &xml[xml[..first].rfind("<w:p>").unwrap()..para_end];
        assert_eq!(para.matches("<w:tab w:val=\"left\"").count(), 3, "{para}");
        assert_eq!(para.matches("<w:tab/>").count(), 3);
        assert!(para.contains(">42 ABW/XP</w:t>"));
        // The second row reuses the same stops.
        let second = xml.find(">42 MSG/CC</w:t>").unwrap();
        let p2 = &xml[xml[..second].rfind("<w:p>").unwrap()..second];
        assert_eq!(p2.matches("<w:tab w:val=\"left\"").count(), 3);
    }

    #[test]
    fn docx_long_single_signer_name_moves_block_left() {
        let mut doc = official_memo_fixture();
        doc.dual_signature_left = None;
        doc.authority_line = None;
        doc.auto_margins = false;
        let long = "BARTHOLOMEW A. MONTGOMERY-WESTHALLER, Lieutenant General, USAF";
        doc.signature = Some(sig(long));
        let xml = docx_xml(&doc);
        let ctx = DocxContext::new(&doc, &compute_layout_metrics(&doc), 12.0, 1);
        let name = xml.find(&format!(">{long}</w:t>")).unwrap();
        let para = &xml[xml[..name].rfind("<w:p>").unwrap()..name];
        let indent = ctx.printable_twips() - ctx.text_twips(long);
        assert!(indent < ctx.sig_indent());
        assert!(para.contains(&format!("w:left=\"{}\"", indent + ctx.text_twips("BA"))), "{para}");
    }
}
