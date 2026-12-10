//! Pixel-accurate AFH 33-337 PDF 1.7 exporter powered by `pdf-writer` and `mfr-layout`.
//!
//! Consumes [`mfr_layout::RenderedDocument`] directly so exported PDF geometry matches the
//! deterministic US Letter layout engine (and GPUI live preview) point-for-point.

use std::f32::consts::PI;

use mfr_core::{DocumentKind, MfrDocument};
use mfr_layout::{
    FontFace, LayoutMetrics, Rect as LayoutRect, RenderedDocument, RenderedElement, RenderedPage,
    SignatureRect, SignatureRole, TextAlign, layout_document, layout_document_at,
};
use pdf_writer::types::{AnnotationFlags, FieldType, LineCapStyle, SigFlags};
use pdf_writer::{Content, Finish, Name, Pdf, Rect as PdfRect, Ref, Str, TextStr};

use crate::{
    ExportError, ExportFormat, Exporter, Result, flow, format_attachment_description,
    format_subject_with_suspense,
};

/// Configuration options for [`PdfExporter`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfExportOptions {
    /// When `true`, creates an unsigned PDF AcroForm `/Sig` widget annotation at each
    /// [`SignatureRect`] computed by `mfr-layout` (primary right-side and optional junior
    /// left-margin dual signature) so exported PDFs can be signed directly in Adobe Acrobat
    /// or by `mfr-sign`.
    pub reserve_signature_field: bool,
}

/// Deterministic AFH 33-337 PDF 1.7 exporter.
#[derive(Debug, Clone, Default)]
pub struct PdfExporter {
    pub options: PdfExportOptions,
}

impl PdfExporter {
    /// Creates a [`PdfExporter`] with default options (`reserve_signature_field = false`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a [`PdfExporter`] with explicit [`PdfExportOptions`].
    pub fn with_options(options: PdfExportOptions) -> Self {
        Self { options }
    }

    /// Enables or disables unsigned AcroForm `/Sig` widget reservation at [`SignatureRect`].
    pub fn reserve_signature_field(mut self, reserve: bool) -> Self {
        self.options.reserve_signature_field = reserve;
        self
    }

    /// Lays out `doc` via [`mfr_layout::layout_document`] and renders it to PDF 1.7 bytes.
    pub fn render(&self, doc: &MfrDocument) -> Result<Vec<u8>> {
        let rendered = layout_for_export(doc, None);
        self.render_layout(doc, &rendered)
    }

    /// Renders a precomputed [`RenderedDocument`] directly to PDF 1.7 bytes.
    pub fn render_layout(
        &self,
        doc: &MfrDocument,
        rendered: &RenderedDocument,
    ) -> Result<Vec<u8>> {
        if rendered.pages.is_empty() {
            return Err(ExportError::Failed(
                "cannot export PDF with zero rendered pages".into(),
            ));
        }

        let mut alloc = RefAlloc::new();
        let catalog_id = alloc.next();
        let info_id = alloc.next();
        let page_tree_id = alloc.next();

        // Standard 14 Type1 fonts (zero embedded font bloat, universally supported by PDF viewers).
        let font_times_roman_id = alloc.next();
        let font_times_bold_id = alloc.next();
        let font_times_italic_id = alloc.next();
        let font_helvetica_bold_id = alloc.next();

        let page_count = rendered.pages.len();
        let page_ids: Vec<Ref> = (0..page_count).map(|_| alloc.next()).collect();
        let content_ids: Vec<Ref> = (0..page_count).map(|_| alloc.next()).collect();

        // Pre-allocate optional unsigned AcroForm /Sig widget annotations per SignatureRect.
        let mut sig_widgets: Vec<ReservedSigWidget> = Vec::new();
        let mut page_annots: Vec<Vec<Ref>> = vec![Vec::new(); page_count];
        if self.options.reserve_signature_field {
            let mut primary_count = 0usize;
            let mut junior_count = 0usize;
            for sig in &rendered.signatures {
                if sig.page_index >= page_count {
                    continue;
                }
                let field_id = alloc.next();
                let ap_xobj_id = alloc.next();
                let (field_name, alt_name) = match sig.role {
                    SignatureRole::Primary => {
                        primary_count += 1;
                        let name = if primary_count == 1 {
                            "SignaturePrimary".to_string()
                        } else {
                            format!("SignaturePrimary{primary_count}")
                        };
                        (name, "Primary Signer Digital Signature")
                    }
                    SignatureRole::Junior => {
                        junior_count += 1;
                        let name = if junior_count == 1 {
                            "SignatureJunior".to_string()
                        } else {
                            format!("SignatureJunior{junior_count}")
                        };
                        (name, "Junior Signer Digital Signature")
                    }
                };
                page_annots[sig.page_index].push(field_id);
                sig_widgets.push(ReservedSigWidget {
                    field_id,
                    ap_xobj_id,
                    rect: *sig,
                    field_name,
                    alt_name,
                });
            }
        }

        let mut pdf = Pdf::new();
        pdf.set_version(1, 7);

        // Document Catalog (+ AcroForm if signature fields were reserved).
        {
            let mut catalog = pdf.catalog(catalog_id);
            catalog.pages(page_tree_id);
            if !sig_widgets.is_empty() {
                let mut form = catalog.form();
                form.fields(sig_widgets.iter().map(|w| w.field_id));
                form.sig_flags(SigFlags::SIGNATURES_EXIST);
                form.default_resources()
                    .fonts()
                    .pair(Name(b"F1"), font_times_roman_id);
                form.default_appearance(Str(b"/F1 10 Tf 0 g"));
            }
        }

        // Document Metadata (/Info dictionary).
        {
            let mut info = pdf.document_info(info_id);
            let title = doc.subject.trim();
            if !title.is_empty() {
                info.title(TextStr(title));
            } else {
                info.title(TextStr(doc.kind.display_name()));
            }
            if let Some(sig) = &doc.signature {
                let author = sig.name_line.trim();
                if !author.is_empty() {
                    info.author(TextStr(author));
                }
            }
            info.subject(TextStr(doc.kind.display_name()));
            info.creator(TextStr("MFR Studio"));
            info.producer(TextStr("MFR Studio (mfr-export / pdf-writer)"));
        }

        // Page Tree.
        pdf.pages(page_tree_id)
            .kids(page_ids.iter().copied())
            .count(page_count as i32);

        // Built-in Type1 standard font dictionaries with WinAnsiEncoding.
        write_standard_type1_font(&mut pdf, font_times_roman_id, b"Times-Roman");
        write_standard_type1_font(&mut pdf, font_times_bold_id, b"Times-Bold");
        write_standard_type1_font(&mut pdf, font_times_italic_id, b"Times-Italic");
        write_standard_type1_font(&mut pdf, font_helvetica_bold_id, b"Helvetica-Bold");

        // Pages & Content Streams.
        for (i, page) in rendered.pages.iter().enumerate() {
            let content_buf = render_page_content(page);
            pdf.stream(content_ids[i], content_buf.as_slice());

            let mut pdf_page = pdf.page(page_ids[i]);
            pdf_page
                .parent(page_tree_id)
                .media_box(PdfRect::new(0.0, 0.0, page.width_pt, page.height_pt))
                .contents(content_ids[i]);

            if !page_annots[i].is_empty() {
                pdf_page.annotations(page_annots[i].iter().copied());
            }

            let mut resources = pdf_page.resources();
            let mut fonts = resources.fonts();
            fonts.pair(Name(b"F1"), font_times_roman_id);
            fonts.pair(Name(b"F2"), font_times_bold_id);
            fonts.pair(Name(b"F3"), font_times_italic_id);
            fonts.pair(Name(b"F4"), font_helvetica_bold_id);
            fonts.finish();
            resources.finish();
        }

        // Reserved Unsigned Signature Field Widgets & Empty Normal Appearance Streams.
        for widget in &sig_widgets {
            let page_height = rendered.pages[widget.rect.page_index].height_pt;
            let [llx, lly, urx, ury] = signature_rect_to_pdf_coords(&widget.rect, page_height);

            // Empty Form XObject so unsigned widgets render cleanly without visual clutter
            // while remaining interactive in Acrobat and signable via incremental update.
            pdf.form_xobject(widget.ap_xobj_id, &[])
                .bbox(PdfRect::new(0.0, 0.0, widget.rect.width_pt, widget.rect.height_pt));

            let mut field = pdf.form_field(widget.field_id);
            field
                .field_type(FieldType::Signature)
                .partial_name(TextStr(&widget.field_name))
                .alternate_name(TextStr(widget.alt_name));

            let mut annot = field.into_annotation();
            annot
                .rect(PdfRect::new(llx, lly, urx, ury))
                .page(page_ids[widget.rect.page_index])
                .flags(AnnotationFlags::PRINT);
            annot.appearance().normal().stream(widget.ap_xobj_id);
        }

        Ok(pdf.finish())
    }
}

impl Exporter for PdfExporter {
    fn format(&self) -> ExportFormat {
        ExportFormat::Pdf
    }

    fn export_bytes(&self, doc: &MfrDocument, metrics: &LayoutMetrics) -> Result<Vec<u8>> {
        let mut rendered = layout_for_export(doc, None);
        if metrics.font_size_pt > 0.0
            && (rendered.metrics.font_size_pt - metrics.font_size_pt).abs() > 0.01
        {
            rendered = layout_for_export(doc, Some(metrics.font_size_pt));
        }
        self.render_layout(doc, &rendered)
    }
}

/// Lays `doc` out for PDF export.
///
/// `mfr_layout::layout_document` models the standard memorandum (letterhead, heading, outline
/// body, signature, attachments, `cc:`, `DISTRIBUTION:`). Three things are reconciled here so
/// the PDF matches the DOCX / Markdown / plain-text exporters and AFH 33-337:
///
/// * attachment descriptions, `SUBJECT:` suspense suffixes use the shared exporter formatting
///   (`desc (U) (2) (sep cover) (NOTAL)`, suspense in the document's date format);
/// * explanatory-note and compact-note MFRs get their own note layout (AFH 33-337 p. 188)
///   instead of being drawn as a full MFR with an empty `SUBJECT:`;
/// * indorsements (`1st Ind`, `2nd Ind`, ... p. 182) are appended after the original memorandum.
pub fn layout_for_export(doc: &MfrDocument, font_size_pt: Option<f32>) -> RenderedDocument {
    let normalized = normalize_for_layout(doc);
    let rendered = match font_size_pt {
        Some(size) => layout_document_at(&normalized, size),
        None => layout_document(&normalized),
    };
    match normalized.kind {
        DocumentKind::MfrExplanatoryNote | DocumentKind::MfrCompactNote => {
            flow::layout_note(&normalized, &rendered.metrics)
        }
        _ => {
            let mut rendered = rendered;
            flow::append_indorsements(&mut rendered, &normalized);
            rendered
        }
    }
}

/// Pre-formats fields whose rendering in `mfr-layout` differs from the shared exporter
/// helpers, so the layout engine prints exactly the shared text.
fn normalize_for_layout(doc: &MfrDocument) -> MfrDocument {
    let mut norm = doc.clone();
    norm.subject = format_subject_with_suspense(doc);
    norm.suspense_date = None;
    for item in &mut norm.attachments {
        item.description = format_attachment_description(item);
        item.classification = None;
        item.copies = None;
        item.separate_cover = false;
        item.notal = false;
    }
    norm
}

/// Converts a top-left-origin [`SignatureRect`] from `mfr-layout` into PDF bottom-left-origin
/// coordinates `[llx, lly, urx, ury]` in typographic points.
pub fn signature_rect_to_pdf_coords(sig: &SignatureRect, page_height_pt: f32) -> [f32; 4] {
    let llx = sig.x_pt;
    let lly = page_height_pt - (sig.y_pt + sig.height_pt);
    let urx = sig.x_pt + sig.width_pt;
    let ury = page_height_pt - sig.y_pt;
    [llx, lly, urx, ury]
}

// ---------------------------------------------------------------------------
// Internal PDF writing helpers
// ---------------------------------------------------------------------------

struct RefAlloc {
    next: i32,
}

impl RefAlloc {
    fn new() -> Self {
        Self { next: 1 }
    }

    fn next(&mut self) -> Ref {
        let id = Ref::new(self.next);
        self.next += 1;
        id
    }
}

struct ReservedSigWidget {
    field_id: Ref,
    ap_xobj_id: Ref,
    rect: SignatureRect,
    field_name: String,
    alt_name: &'static str,
}

fn write_standard_type1_font(pdf: &mut Pdf, id: Ref, base_font: &[u8]) {
    pdf.type1_font(id)
        .base_font(Name(base_font))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
}

fn render_page_content(page: &RenderedPage) -> pdf_writer::Buf {
    let mut content = Content::new();
    // AFH 33-337 specifies black ink (#000000) for all text and graphic elements.
    content.set_fill_gray(0.0);
    content.set_stroke_gray(0.0);

    if let Some(seal) = page.seal {
        draw_vector_seal(&mut content, seal, page.height_pt);
    }

    for elem in &page.elements {
        render_element(&mut content, elem, page.height_pt);
    }

    content.finish()
}

fn render_element(content: &mut Content, elem: &RenderedElement, page_height_pt: f32) {
    if elem.text.is_empty() {
        return;
    }

    let font_name = match elem.font {
        FontFace::TimesRoman => Name(b"F1"),
        FontFace::CopperplateGothicBold => Name(b"F4"),
    };

    let (x, rendered_width) = resolve_element_x_and_width(elem);
    let pdf_baseline_y = page_height_pt - elem.baseline_y_pt;
    let encoded = encode_win_ansi(&elem.text);

    content.begin_text();
    content.set_font(font_name, elem.font_size_pt);
    content.set_text_matrix([1.0, 0.0, 0.0, 1.0, x, pdf_baseline_y]);
    content.show(Str(&encoded));
    content.end_text();

    // Draw underline outside BT...ET (e.g. Level 5 `1` and Level 6 `a` paragraph labels).
    if elem.underline && rendered_width > 0.0 {
        let underline_y = pdf_baseline_y - elem.font_size_pt * 0.12;
        let line_width = (elem.font_size_pt * 0.05).max(0.5);
        content.save_state();
        content.set_line_width(line_width);
        content.set_line_cap(LineCapStyle::ButtCap);
        content.set_stroke_gray(0.0);
        content.move_to(x, underline_y);
        content.line_to(x + rendered_width, underline_y);
        content.stroke();
        content.restore_state();
    }
}

/// Resolves the exact horizontal origin and width for `elem`.
///
/// `FontFace::TimesRoman` uses the exact Adobe Times-Roman AFM widths already computed by
/// `mfr-layout`, so `elem.x_pt` and `elem.width_pt` match PDF's `Times-Roman` 1:1.
/// `FontFace::CopperplateGothicBold` is rendered using PDF's built-in `Helvetica-Bold`, so
/// centered/right-aligned letterhead lines are re-anchored using `Helvetica-Bold` AFM widths.
fn resolve_element_x_and_width(elem: &RenderedElement) -> (f32, f32) {
    match elem.font {
        FontFace::TimesRoman => (elem.x_pt, elem.width_pt),
        FontFace::CopperplateGothicBold => {
            let actual_w = helvetica_bold_width_pt(&elem.text, elem.font_size_pt);
            let x = match elem.align {
                TextAlign::Left => elem.x_pt,
                TextAlign::Center => {
                    let center = elem.x_pt + elem.width_pt / 2.0;
                    center - actual_w / 2.0
                }
                TextAlign::Right => (elem.x_pt + elem.width_pt) - actual_w,
            };
            (x, actual_w)
        }
    }
}

/// Draws a minimalist monochrome vector USAF/DoD seal emblem placeholder within `seal`
/// (outer double ring + centered 5-pointed star).
fn draw_vector_seal(content: &mut Content, seal: LayoutRect, page_height_pt: f32) {
    let cx = seal.x_pt + seal.width_pt * 0.5;
    let cy = page_height_pt - (seal.y_pt + seal.height_pt * 0.5);
    let radius = seal.width_pt.min(seal.height_pt) * 0.5;
    if radius <= 0.0 {
        return;
    }

    content.save_state();
    content.set_stroke_gray(0.0);
    content.set_fill_gray(0.0);

    // Outer ring.
    content.set_line_width(1.2);
    append_circle_path(content, cx, cy, radius * 0.92);
    content.stroke();

    // Inner ring.
    content.set_line_width(0.6);
    append_circle_path(content, cx, cy, radius * 0.78);
    content.stroke();

    // Subtle central 5-pointed star (monochrome outline).
    let outer_r = radius * 0.44;
    let inner_r = outer_r * 0.381_966;
    content.set_line_width(0.8);
    for i in 0..10 {
        let angle = PI * 0.5 + (i as f32) * (PI / 5.0);
        let r = if i % 2 == 0 { outer_r } else { inner_r };
        let px = cx + r * angle.cos();
        let py = cy + r * angle.sin();
        if i == 0 {
            content.move_to(px, py);
        } else {
            content.line_to(px, py);
        }
    }
    content.close_path();
    content.stroke();

    content.restore_state();
}

/// Appends a 4-segment cubic Bézier circle path centered at `(cx, cy)` with radius `r`.
fn append_circle_path(content: &mut Content, cx: f32, cy: f32, r: f32) {
    const KAPPA: f32 = 0.552_284_8;
    let k = r * KAPPA;
    content.move_to(cx + r, cy);
    content.cubic_to(cx + r, cy + k, cx + k, cy + r, cx, cy + r);
    content.cubic_to(cx - k, cy + r, cx - r, cy + k, cx - r, cy);
    content.cubic_to(cx - r, cy - k, cx - k, cy - r, cx, cy - r);
    content.cubic_to(cx + k, cy - r, cx + r, cy - k, cx + r, cy);
    content.close_path();
}

/// Encodes a UTF-8 string into PDF `WinAnsiEncoding` (Windows-1252) bytes.
fn encode_win_ansi(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let byte = match ch {
            '\u{0020}'..='\u{007E}' => ch as u8,
            '\u{00A0}'..='\u{00FF}' => ch as u8,
            '\u{20AC}' => 0x80, // €
            '\u{201A}' => 0x82, // ‚
            '\u{0192}' => 0x83, // ƒ
            '\u{201E}' => 0x84, // „
            '\u{2026}' => 0x85, // …
            '\u{2020}' => 0x86, // †
            '\u{2021}' => 0x87, // ‡
            '\u{02C6}' => 0x88, // ˆ
            '\u{2030}' => 0x89, // ‰
            '\u{0160}' => 0x8A, // Š
            '\u{2039}' => 0x8B, // ‹
            '\u{0152}' => 0x8C, // Œ
            '\u{017D}' => 0x8E, // Ž
            '\u{2018}' => 0x91, // ‘
            '\u{2019}' => 0x92, // ’
            '\u{201C}' => 0x93, // “
            '\u{201D}' => 0x94, // ”
            '\u{2022}' => 0x95, // •
            '\u{2013}' => 0x96, // –
            '\u{2014}' => 0x97, // —
            '\u{02DC}' => 0x98, // ˜
            '\u{2122}' => 0x99, // ™
            '\u{0161}' => 0x9A, // š
            '\u{203A}' => 0x9B, // ›
            '\u{0153}' => 0x9C, // œ
            '\u{017E}' => 0x9E, // ž
            '\u{0178}' => 0x9F, // Ÿ
            '\t' => b' ',
            _ => b'?',
        };
        out.push(byte);
    }
    out
}

/// Adobe Helvetica-Bold AFM advance widths for ASCII `0x20..=0x7E` (units per 1000 em),
/// used to pixel-center letterhead lines rendered in standard Type1 `Helvetica-Bold`.
const HELVETICA_BOLD_ASCII: [u16; 95] = [
    // space ! " # $ % & ' ( ) * + , - . /
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278,
    // 0-9
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556,
    // : ; < = > ? @
    333, 333, 584, 584, 584, 611, 975,
    // A-Z
    722, 722, 722, 722, 667, 611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667,
    611, 722, 667, 944, 667, 667, 611,
    // [ \ ] ^ _ `
    333, 278, 333, 584, 556, 333,
    // a-z
    556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556, 278, 889, 611, 611, 611, 611, 389, 556,
    333, 611, 556, 778, 556, 556, 500,
    // { | } ~
    389, 280, 389, 584,
];

fn helvetica_bold_width_pt(text: &str, font_size_pt: f32) -> f32 {
    let units: u32 = text
        .chars()
        .map(|c| match c {
            ' '..='~' => u32::from(HELVETICA_BOLD_ASCII[c as usize - 0x20]),
            '\u{2013}' => 556,
            '\u{2014}' => 1000,
            _ => 556,
        })
        .sum();
    units as f32 * font_size_pt / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use mfr_core::{
        AttachmentItem, CourtesyCopyItem, DateFormat, DocumentKind, LetterheadConfig,
        LetterheadMode, OriginAddress, Paragraph, ReferenceItem, SignatureBlock,
    };
    use mfr_layout::{INCH_PT, LETTER_HEIGHT_PT, LETTER_WIDTH_PT, PAGE_NUMBER_TOP_PT};

    fn sample_mfr() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Summary of Flight Safety Coordination");
        doc.date = "2026-10-15".parse().unwrap();
        doc.date_format = DateFormat::MilitaryLong;
        doc.letterhead = LetterheadConfig {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".into(),
            organization_line: "20TH FIGHTER WING (ACC)".into(),
            show_seal: true,
        };
        doc.paragraphs = vec![
            Paragraph::new(
                0,
                "On 14 October 2026, representatives from 79 FS/DO and 20 FW/SE met to review updated local flying area separation procedures.",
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
            id: "00000000-0000-0000-0000-000000000000".parse().unwrap(),
            description: "79 FS Departure Corridor Map, 14 Oct 26".into(),
            classification: None,
            copies: None,
            separate_cover: false,
            notal: false,
        }];
        doc
    }

    fn multi_page_official_memo() -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Updated Wing Readiness Reporting Standards");
        doc.kind = DocumentKind::OfficialMemo;
        doc.date = "2026-10-15".parse().unwrap();
        doc.date_format = DateFormat::MilitaryLong;
        doc.auto_margins = false;
        doc.letterhead = LetterheadConfig {
            mode: LetterheadMode::ComputerGenerated,
            department_line: "DEPARTMENT OF THE AIR FORCE".into(),
            organization_line: "20TH FIGHTER WING (ACC)".into(),
            show_seal: true,
        };
        doc.memorandum_for = vec!["79 FS/CC".into(), "55 FS/CC".into()];
        doc.attention = Some("Maj Thomas Moore".into());
        doc.from = Some(OriginAddress {
            org_symbol: "20 FW/CC".into(),
            street_address: Some("524 Stuart St".into()),
            city_state_zip: Some("Shaw AFB SC  29152-5000".into()),
        });
        doc.references = vec![
            ReferenceItem {
                id: "00000000-0000-0000-0000-000000000000".parse().unwrap(),
                citation: "AFMAN 33-326, 25 November 2011, Preparing Official Communications"
                    .into(),
                notal: false,
            },
            ReferenceItem {
                id: "00000000-0000-0000-0000-000000000000".parse().unwrap(),
                citation: "ACC/A3 Memo, 12 August 2026, Wing Readiness Reporting".into(),
                notal: true,
            },
        ];
        let body_sentence = "All operational squadrons shall submit consolidated monthly readiness reports to the wing command post no later than the fifth duty day of each month to maintain theater readiness posture across all assigned units.";
        doc.paragraphs = (0..18)
            .map(|i| {
                Paragraph::new(
                    0,
                    format!("Section {}: {body_sentence} {body_sentence}", i + 1),
                )
            })
            .collect();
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
            electronic_signed_stamp: false,
            person_id: None,
        });
        doc.attachments = vec![
            AttachmentItem {
                id: "00000000-0000-0000-0000-000000000000".parse().unwrap(),
                description: "20 FW Readiness Checklist, 10 Oct 26".into(),
                classification: Some("U".into()),
                copies: Some(2),
                separate_cover: false,
                notal: false,
            },
            AttachmentItem {
                id: "00000000-0000-0000-0000-000000000000".parse().unwrap(),
                description: "ACC Readiness Supplement, 1 Sep 26".into(),
                classification: None,
                copies: None,
                separate_cover: true,
                notal: true,
            },
        ];
        doc.courtesy_copies = vec![CourtesyCopyItem {
            id: "00000000-0000-0000-0000-000000000000".parse().unwrap(),
            recipient: "HQ ACC/A3".into(),
            note: Some("wo/Atch".into()),
        }];
        doc.distribution = vec!["79 FS/DO".into(), "55 FS/DO".into()];
        doc.automated_file_designator = Some("AFD: 20FW/XP/readiness_2026.mfr".into());
        doc
    }

    /// Extracts all raw content streams (`stream\n...\nendstream`) from an uncompressed PDF.
    fn extract_streams(pdf_bytes: &[u8]) -> Vec<String> {
        let text = String::from_utf8_lossy(pdf_bytes);
        let mut streams = Vec::new();
        let mut rest = text.as_ref();
        while let Some(start) = rest.find("stream\n") {
            let after = &rest[start + "stream\n".len()..];
            let Some(end) = after.find("\nendstream") else {
                break;
            };
            streams.push(after[..end].to_string());
            rest = &after[end + "\nendstream".len()..];
        }
        streams
    }

    #[test]
    fn exports_valid_pdf_1_7_for_single_page_mfr() {
        let doc = sample_mfr();
        let rendered = layout_document(&doc);
        assert_eq!(rendered.pages.len(), 1);

        let bytes = PdfExporter::new().render(&doc).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.7\n"), "missing %PDF-1.7 header");
        let pdf_text = String::from_utf8_lossy(&bytes);
        assert!(
            pdf_text.trim_end().ends_with("%%EOF"),
            "PDF must end with %%EOF"
        );
        assert!(pdf_text.contains("xref\n"), "missing xref table");
        assert!(pdf_text.contains("trailer\n"), "missing trailer");

        // Verify page count and US Letter MediaBox.
        assert!(pdf_text.contains("/Type /Pages"));
        assert!(pdf_text.contains("/Kids ["));
        assert!(pdf_text.contains("/Count 1"));
        assert!(pdf_text.contains("/MediaBox [0 0 612 792]"));

        // Verify all 4 built-in Type1 standard fonts are registered.
        assert!(pdf_text.contains("/BaseFont /Times-Roman"));
        assert!(pdf_text.contains("/BaseFont /Times-Bold"));
        assert!(pdf_text.contains("/BaseFont /Times-Italic"));
        assert!(pdf_text.contains("/BaseFont /Helvetica-Bold"));
        assert!(pdf_text.contains("/Encoding /WinAnsiEncoding"));

        // Verify content stream contains letterhead, date, heading, body, signature, attachment.
        let streams = extract_streams(&bytes);
        assert_eq!(streams.len(), 1);
        let page1 = &streams[0];
        assert!(page1.contains("/F4 12 Tf"));
        assert!(page1.contains("(DEPARTMENT OF THE AIR FORCE) Tj"));
        assert!(page1.contains("/F4 10.5 Tf"));
        assert!(page1.contains("(20TH FIGHTER WING (ACC)) Tj"));
        assert!(page1.contains("(15 October 2026) Tj"));
        assert!(page1.contains("(MEMORANDUM FOR  ) Tj"));
        assert!(page1.contains("(RECORD) Tj"));
        assert!(page1.contains("(SUBJECT:  ) Tj"));
        assert!(page1.contains("(Summary of Flight Safety Coordination) Tj"));
        assert!(page1.contains("(//SIGNED//) Tj"));
        assert!(page1.contains("(JORDAN K. VANCE) Tj"));
        assert!(page1.contains("(79 FS/DO) Tj"));
        assert!(page1.contains("(Attachment:) Tj"));
        // MFR omits FROM:, and single-page MFR has no AcroForm by default.
        assert!(!page1.contains("FROM:"));
        assert!(!pdf_text.contains("/AcroForm"));
        // Vector seal drawn via Bézier curves `c` and stroke `S`.
        assert!(page1.contains(" c\n"));
        assert!(page1.contains("\nS\n"));
    }

    #[test]
    fn plain_bond_and_preprinted_omit_letterhead_and_seal() {
        for mode in [LetterheadMode::PlainBond, LetterheadMode::PrePrintedReserve] {
            let mut doc = sample_mfr();
            doc.letterhead.mode = mode;
            let bytes = PdfExporter::new().render(&doc).unwrap();
            let streams = extract_streams(&bytes);
            assert_eq!(streams.len(), 1);
            let page1 = &streams[0];
            assert!(!page1.contains("DEPARTMENT OF THE AIR FORCE"));
            assert!(!page1.contains("20TH FIGHTER WING"));
            assert!(!page1.contains(" c\n"), "seal must not be drawn");
            assert!(page1.contains("(15 October 2026) Tj"));
        }
    }

    #[test]
    fn multi_page_official_memo_has_letterhead_page1_only_and_page_numbers_from_page2() {
        let doc = multi_page_official_memo();
        let rendered = layout_document(&doc);
        assert!(
            rendered.pages.len() >= 2,
            "fixture must span multiple pages"
        );

        let bytes = PdfExporter::new().render(&doc).unwrap();
        let pdf_text = String::from_utf8_lossy(&bytes);
        assert!(pdf_text.starts_with("%PDF-1.7\n"));
        assert!(pdf_text.trim_end().ends_with("%%EOF"));
        assert!(pdf_text.contains(&format!("/Count {}", rendered.pages.len())));

        let streams = extract_streams(&bytes);
        assert_eq!(streams.len(), rendered.pages.len());

        // Page 1: letterhead + FROM: + ATTENTION: + References:, and NO page number at 0.5" top.
        let page1 = &streams[0];
        assert!(page1.contains("(DEPARTMENT OF THE AIR FORCE) Tj"));
        assert!(page1.contains("(20TH FIGHTER WING (ACC)) Tj"));
        assert!(page1.contains("(FROM:  ) Tj"));
        assert!(page1.contains("(20 FW/CC) Tj"));
        assert!(page1.contains("(524 Stuart St) Tj"));
        assert!(page1.contains("(Shaw AFB SC  29152-5000) Tj"));
        assert!(page1.contains("(ATTENTION:  Maj Thomas Moore) Tj"));
        assert!(page1.contains("(References:  ) Tj"));

        let page_num_pdf_y = LETTER_HEIGHT_PT
            - (PAGE_NUMBER_TOP_PT + rendered.metrics.font_size_pt * mfr_layout::FONT_ASCENT_FACTOR);
        let page_num_y_prefix = format!("{page_num_pdf_y:.1}");
        assert!(
            !page1.contains("(1) Tj"),
            "page 1 must never show a page number"
        );

        // Pages 2+: plain bond (no letterhead/seal), page number flush right at 0.5" from top.
        for (idx, stream) in streams.iter().enumerate().skip(1) {
            let expected_num = format!("({}) Tj", idx + 1);
            assert!(
                !stream.contains("DEPARTMENT OF THE AIR FORCE"),
                "continuation page {} must not repeat letterhead",
                idx + 1
            );
            assert!(
                !stream.contains(" c\n"),
                "continuation page {} must not draw seal",
                idx + 1
            );
            assert!(
                stream.contains(&expected_num),
                "continuation page {} missing page number operator {expected_num}",
                idx + 1
            );
            assert!(
                stream.contains(&page_num_y_prefix),
                "continuation page {} page number y should be near {page_num_y_prefix}",
                idx + 1
            );
        }

        // Closing elements appear across the full PDF.
        let combined = streams.join("\n");
        assert!(combined.contains("(FOR THE COMMANDER) Tj"));
        assert!(combined.contains("(JANE A. DOE, Capt, USAF) Tj"));
        assert!(combined.contains("(MARGARETTE S. LEWIS, Colonel, USAF) Tj"));
        assert!(combined.contains("(cc:) Tj"));
        assert!(combined.contains("(DISTRIBUTION:) Tj"));
        assert!(combined.contains("(AFD: 20FW/XP/readiness_2026.mfr) Tj"));
    }

    #[test]
    fn seven_level_hierarchy_draws_underlines_for_levels_5_and_6() {
        let mut doc = MfrDocument::new_mfr("Seven Level Hierarchy");
        doc.letterhead.mode = LetterheadMode::PlainBond;
        doc.auto_margins = false;
        doc.paragraphs = (0..7)
            .map(|d| Paragraph::new(d, format!("Body text at depth {d}.")))
            .collect();

        let bytes = PdfExporter::new().render(&doc).unwrap();
        let streams = extract_streams(&bytes);
        assert_eq!(streams.len(), 1);
        let s = &streams[0];

        // All 7 labels present in text operators.
        assert!(s.contains("(1.) Tj"));
        assert!(s.contains("(a.) Tj"));
        assert!(s.contains("((1)) Tj"));
        assert!(s.contains("((a)) Tj"));
        assert!(s.contains("(1) Tj"));
        assert!(s.contains("(a) Tj"));
        assert!(s.contains("([1]) Tj"));

        // Exactly two stroke commands (`S`) for the underlined Level 5 (`1`) and Level 6 (`a`) labels
        // (PlainBond has no seal, so all `S` strokes on this page come from underlined labels).
        let stroke_count = s.lines().filter(|line| line.trim() == "S").count();
        assert_eq!(
            stroke_count, 2,
            "expected exactly 2 underline strokes for levels 5 and 6, got {stroke_count}"
        );
    }

    #[test]
    fn reserve_signature_field_emits_acroform_sig_widgets_at_layout_coordinates() {
        let doc = multi_page_official_memo();
        let rendered = layout_document(&doc);
        assert_eq!(
            rendered.signatures.len(),
            2,
            "dual-signature memo must yield primary and junior SignatureRects"
        );

        let bytes = PdfExporter::new()
            .reserve_signature_field(true)
            .render_layout(&doc, &rendered)
            .unwrap();
        let pdf_text = String::from_utf8_lossy(&bytes);

        assert!(pdf_text.contains("/AcroForm"));
        assert!(pdf_text.contains("/SigFlags 1"));
        assert!(pdf_text.contains("/FT /Sig"));
        assert!(pdf_text.contains("/Subtype /Widget"));
        assert!(pdf_text.contains("/T (SignaturePrimary)"));
        assert!(pdf_text.contains("/T (SignatureJunior)"));
        assert!(pdf_text.contains("/Annots ["));
        assert!(pdf_text.contains("/F 4"));

        // Verify primary signature widget sits at 4.5" (324 pt) and matches converted coords.
        let primary = rendered
            .signatures
            .iter()
            .find(|s| s.role == SignatureRole::Primary)
            .unwrap();
        let [llx, lly, urx, ury] = signature_rect_to_pdf_coords(primary, LETTER_HEIGHT_PT);
        assert!((llx - 4.5 * INCH_PT).abs() < 0.01);
        assert!(urx <= LETTER_WIDTH_PT);
        assert!(ury > lly);

        // Verify the integer/rounded coordinates appear in the emitted `/Rect`.
        let expected_llx = format!("/Rect [{llx}");
        assert!(
            pdf_text.contains(&expected_llx),
            "expected widget /Rect starting with {expected_llx}"
        );
    }

    #[test]
    fn win_ansi_encoding_handles_smart_quotes_dashes_and_parentheses() {
        let mut doc = MfrDocument::new_mfr("Guidance — “Pilot” Review (NOTAL)");
        doc.letterhead.mode = LetterheadMode::PlainBond;
        doc.paragraphs = vec![Paragraph::new(
            0,
            "Verify ‘phase-1’ criteria – effective immediately.",
        )];

        let bytes = PdfExporter::new().render(&doc).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.7\n"));
        assert!(String::from_utf8_lossy(&bytes).trim_end().ends_with("%%EOF"));

        let encoded = encode_win_ansi("“A” — ‘B’ – C");
        assert_eq!(encoded, vec![0x93, b'A', 0x94, b' ', 0x97, b' ', 0x91, b'B', 0x92, b' ', 0x96, b' ', b'C']);
    }

    #[test]
    fn exporter_trait_respects_custom_font_size_metrics() {
        let doc = sample_mfr();
        let mut metrics = mfr_layout::compute_layout_metrics(&doc);
        metrics.font_size_pt = 10.0;

        let bytes = PdfExporter::new().export_bytes(&doc, &metrics).unwrap();
        let streams = extract_streams(&bytes);
        assert!(streams[0].contains("/F1 10 Tf"));
    }

    #[test]
    fn two_page_memo_respects_show_page_numbers_toggle() {
        let mut doc = sample_mfr();
        doc.auto_margins = false;
        let para = "This paragraph provides detailed coordination history across multiple squadrons to ensure the memorandum spans cleanly onto a second page.";
        doc.paragraphs = (0..12)
            .map(|i| Paragraph::new(0, format!("Item {}: {para} {para}", i + 1)))
            .collect();

        // Confirm fixture is 2 pages.
        let r = layout_document(&doc);
        assert_eq!(r.pages.len(), 2, "expected 2-page memo");

        // With show_page_numbers_on_two_page = true: page 2 shows `(2) Tj`.
        doc.show_page_numbers_on_two_page = true;
        let with_num = PdfExporter::new().render(&doc).unwrap();
        let streams = extract_streams(&with_num);
        assert_eq!(streams.len(), 2);
        assert!(!streams[0].contains("(1) Tj"));
        assert!(streams[1].contains("(2) Tj"));

        // With show_page_numbers_on_two_page = false: page 2 omits page number.
        doc.show_page_numbers_on_two_page = false;
        let without_num = PdfExporter::new().render(&doc).unwrap();
        let streams_no_num = extract_streams(&without_num);
        assert_eq!(streams_no_num.len(), 2);
        assert!(!streams_no_num[1].contains("(2) Tj"));
    }

    #[test]
    fn startxref_points_to_xref_table_and_reserve_sig_without_signature_is_safe() {
        let mut doc = sample_mfr();
        doc.signature = None;
        let bytes = PdfExporter::new()
            .reserve_signature_field(true)
            .render(&doc)
            .unwrap();
        let pdf_text = String::from_utf8_lossy(&bytes);

        // No SignatureRect -> no dangling AcroForm.
        assert!(!pdf_text.contains("/AcroForm"));

        // Verify startxref byte offset points directly to `xref\n`.
        let marker = "startxref\n";
        let pos = pdf_text.rfind(marker).expect("missing startxref");
        let after = &pdf_text[pos + marker.len()..];
        let offset_str = after.lines().next().expect("missing xref offset").trim();
        let offset: usize = offset_str.parse().expect("invalid xref offset");
        assert!(
            bytes[offset..].starts_with(b"xref\n"),
            "startxref offset {offset} did not point to xref table"
        );
    }

    // ---- Tasker 23 export-audit regressions -------------------------------------------

    fn all_elements(r: &RenderedDocument) -> Vec<&RenderedElement> {
        r.pages.iter().flat_map(|p| p.elements.iter()).collect()
    }

    fn find<'a>(r: &'a RenderedDocument, text: &str) -> &'a RenderedElement {
        all_elements(r)
            .into_iter()
            .find(|e| e.text == text)
            .unwrap_or_else(|| panic!("element {text:?} not rendered"))
    }

    fn signer(name: &str, title: &str) -> SignatureBlock {
        SignatureBlock {
            name_line: name.into(),
            title_or_office_line: title.into(),
            organization_line: None,
            electronic_signed_stamp: false,
            person_id: None,
        }
    }

    fn indorsed_memo(ind_paragraphs: usize) -> MfrDocument {
        let mut doc = MfrDocument::new_mfr("Request for Approval of Annual Training Schedule");
        doc.kind = DocumentKind::IndorsementMemo;
        doc.date = "2026-10-15".parse().unwrap();
        doc.memorandum_for = vec!["20 OG/CC".into()];
        doc.from = Some(OriginAddress {
            org_symbol: "79 FS/CC".into(),
            street_address: None,
            city_state_zip: None,
        });
        doc.paragraphs = vec![Paragraph::new(0, "Request approval of the attached schedule.")];
        doc.signature = Some(signer("CHRIS T. WING, Lt Col, USAF", "Commander"));
        let filler = "Concur with the request and recommend approval of the schedule as submitted by the squadron after coordination with all affected agencies.";
        let ind = doc.add_indorsement("20 OG/CC", "20 FW/CC");
        ind.date = "2026-10-20".parse().unwrap();
        ind.paragraphs = (0..ind_paragraphs)
            .map(|i| Paragraph::new(0, format!("Paragraph {}: {filler} {filler}", i + 1)))
            .collect();
        ind.signature = Some(signer("ALEX Q. GROUP, Colonel, USAF", "Commander"));
        doc
    }

    #[test]
    fn indorsements_are_rendered_two_lines_below_the_original_signature() {
        let doc = indorsed_memo(2);
        let r = layout_for_export(&doc, None);
        assert_eq!(r.pages.len(), 1);

        let orig_title = find(&r, "Commander"); // first match = original signer's title
        let hdr = find(&r, "1st Ind, 20 OG/CC");
        let lh = r.line_height_pt;
        assert!(
            (hdr.baseline_y_pt - orig_title.baseline_y_pt - 2.0 * lh).abs() < 0.01,
            "1st Ind must start on the 2nd line below the last element of the memo"
        );
        assert!((hdr.x_pt - r.metrics.margins.left_pt).abs() < 0.01);

        // Date flush right on the same line as `1st Ind`.
        let date = find(&r, "20 October 2026");
        assert_eq!(date.baseline_y_pt, hdr.baseline_y_pt);
        assert!(
            (date.x_pt + date.width_pt - (LETTER_WIDTH_PT - r.metrics.margins.right_pt)).abs()
                < 0.01
        );

        // `MEMORANDUM FOR  20 FW/CC` one blank line below, exactly two spaces.
        let mf = all_elements(&r)
            .into_iter()
            .find(|e| e.text == "MEMORANDUM FOR  " && e.y_pt > hdr.y_pt)
            .expect("indorsement MEMORANDUM FOR");
        assert!((mf.baseline_y_pt - hdr.baseline_y_pt - 2.0 * lh).abs() < 0.01);

        // Indorser signature at 4.5".
        let sig = find(&r, "ALEX Q. GROUP, Colonel, USAF");
        assert!((sig.x_pt - 4.5 * INCH_PT).abs() < 0.01);
        assert!(sig.baseline_y_pt > mf.baseline_y_pt);
        // ... and a signing rectangle was registered for it.
        assert_eq!(r.signatures.len(), 2);

        // End to end through the exporter: text is present in the PDF content stream.
        let bytes = PdfExporter::new().render(&doc).unwrap();
        let streams = extract_streams(&bytes);
        assert!(streams[0].contains("(1st Ind, 20 OG/CC) Tj"));
        assert!(streams[0].contains("(20 FW/CC) Tj"));
    }

    #[test]
    fn indorsement_overflow_continues_on_numbered_pages_without_orphan_signature() {
        let doc = indorsed_memo(14);
        let r = layout_for_export(&doc, None);
        assert!(r.pages.len() >= 2, "expected overflow onto a continuation page");
        assert_eq!(r.metrics.page_count, r.pages.len());

        // Page 1 never numbered; continuation pages numbered flush right at 0.5".
        assert!(
            !r.pages[0]
                .elements
                .iter()
                .any(|e| e.kind == mfr_layout::ElementKind::PageNumber)
        );
        for page in &r.pages[1..] {
            let num = page
                .elements
                .iter()
                .find(|e| e.kind == mfr_layout::ElementKind::PageNumber)
                .expect("continuation page number");
            assert_eq!(num.text, (page.index + 1).to_string());
            assert!((num.y_pt - PAGE_NUMBER_TOP_PT).abs() < 0.01);
            let top_text = page
                .elements
                .iter()
                .filter(|e| e.kind != mfr_layout::ElementKind::PageNumber)
                .map(|e| e.y_pt)
                .fold(f32::MAX, f32::min);
            assert!(
                (top_text - mfr_layout::continuation_text_top(r.line_height_pt)).abs() < 0.01,
                "continuation text starts 4 lines below the page number"
            );
        }

        // The indorser's signature is never alone on its page: >= 2 body text rows precede it.
        let sig = find(&r, "ALEX Q. GROUP, Colonel, USAF");
        let sig_page = r
            .pages
            .iter()
            .find(|p| p.elements.iter().any(|e| std::ptr::eq(e, sig)))
            .unwrap();
        let text_rows_above: std::collections::BTreeSet<i32> = sig_page
            .elements
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    mfr_layout::ElementKind::ParagraphText | mfr_layout::ElementKind::ParagraphLabel
                ) && e.baseline_y_pt < sig.baseline_y_pt
            })
            .map(|e| e.baseline_y_pt.round() as i32)
            .collect();
        assert!(text_rows_above.len() >= 2, "signature orphaned on its page");

        // Nothing is clipped below the bottom margin.
        let bottom = LETTER_HEIGHT_PT - r.metrics.margins.bottom_pt;
        for e in all_elements(&r) {
            assert!(e.y_pt + r.line_height_pt <= bottom + 0.5, "{} overflows", e.text);
        }
    }

    #[test]
    fn explanatory_note_renders_note_layout_not_a_full_mfr() {
        let mut doc = MfrDocument::new_mfr("");
        doc.kind = DocumentKind::MfrExplanatoryNote;
        doc.date = "2026-02-18".parse().unwrap();
        doc.paragraphs = vec![Paragraph::new(0, "This is an explanatory note.")];
        doc.signature = Some(signer("BESTIN D. BLUE", "ACSC/CCS"));
        let r = layout_for_export(&doc, None);
        let texts: Vec<&str> = all_elements(&r).iter().map(|e| e.text.as_str()).collect();

        assert!(!texts.iter().any(|t| t.contains("SUBJECT")), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("MEMORANDUM FOR")), "{texts:?}");
        assert!(
            !all_elements(&r).iter().any(|e| matches!(
                e.kind,
                mfr_layout::ElementKind::LetterheadDepartment
                    | mfr_layout::ElementKind::LetterheadOrganization
            )),
            "notes carry no letterhead"
        );
        assert!(r.pages[0].seal.is_none());

        // `MEMO FOR RECORD` flush left, short date flush right, on one line.
        let hdr = find(&r, "MEMO FOR RECORD");
        let date = find(&r, "18 Feb 26");
        assert_eq!(hdr.baseline_y_pt, date.baseline_y_pt);
        assert!((hdr.x_pt - r.metrics.margins.left_pt).abs() < 0.01);
        assert!(
            (date.x_pt + date.width_pt - (LETTER_WIDTH_PT - r.metrics.margins.right_pt)).abs()
                < 0.01
        );
        assert!((hdr.y_pt - 72.0).abs() < 0.01, "note starts at the 1.0\" top margin");

        // Last-name sign-off block at 4.5", two blank lines below the text.
        let body = find(&r, "This is an explanatory note.");
        let name = find(&r, "BESTIN D. BLUE");
        assert!((name.x_pt - 4.5 * INCH_PT).abs() < 0.01);
        assert!((name.baseline_y_pt - body.baseline_y_pt - 3.0 * r.line_height_pt).abs() < 0.01);

        // MR ATTACHED variant swaps the header text.
        doc.memorandum_for = vec!["MR ATTACHED".into()];
        let r2 = layout_for_export(&doc, None);
        find(&r2, "MR ATTACHED");
    }

    #[test]
    fn compact_note_renders_inline_mr_with_last_name_and_short_date() {
        let mut doc = MfrDocument::new_mfr("");
        doc.kind = DocumentKind::MfrCompactNote;
        doc.date = "2026-02-19".parse().unwrap();
        doc.paragraphs = vec![Paragraph::new(0, "Discussed roster with Capt Doe.")];
        doc.signature = Some(signer("BESTIN D. BLUE", "ACSC/CCS"));
        let r = layout_for_export(&doc, None);
        assert_eq!(r.pages.len(), 1);
        let line = find(&r, "MR:  Discussed roster with Capt Doe. (BLUE, 19 Feb)");
        assert!((line.x_pt - r.metrics.margins.left_pt).abs() < 0.01);
        assert!(
            !all_elements(&r).iter().any(|e| e.text.contains("SUBJECT")),
            "compact note has no SUBJECT:"
        );

        // Signing space is reserved at 4.5" just below the text, inside the page.
        assert_eq!(r.signatures.len(), 1);
        let sig = r.signatures[0];
        assert!((sig.x_pt - 4.5 * INCH_PT).abs() < 0.01);
        assert!(sig.y_pt >= line.y_pt + r.line_height_pt - 0.01);
        assert!(sig.y_pt + sig.height_pt <= LETTER_HEIGHT_PT - r.metrics.margins.bottom_pt + 0.01);
        let pdf = PdfExporter::new().reserve_signature_field(true).render(&doc).unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("/AcroForm"));
    }

    #[test]
    fn attachment_and_suspense_text_matches_the_other_exporters() {
        let mut doc = multi_page_official_memo();
        doc.date_format = DateFormat::Civilian;
        doc.suspense_date = Some("2026-11-30".parse().unwrap());
        let r = layout_for_export(&doc, None);
        let texts: Vec<String> = all_elements(&r).iter().map(|e| e.text.clone()).collect();
        let joined = texts.join("\n");

        // AFH 33-337 p. 171: description first, then (U) / copies, then (sep cover) / (NOTAL).
        assert!(joined.contains("20 FW Readiness Checklist, 10 Oct 26 (U) (2)"), "{joined}");
        assert!(
            joined.contains("ACC Readiness Supplement, 1 Sep 26 (sep cover) (NOTAL)"),
            "{joined}"
        );
        assert!(!joined.contains("(U) 20 FW"));

        // Suspense follows the document's date format, like DOCX / Markdown / text.
        assert!(joined.contains("(SUSPENSE:"), "{joined}");
        assert!(joined.contains("November 30, 2026"), "{joined}");
        assert!(!joined.contains("30 November 2026)"));

        // Matches the plain-text exporter's attachment lines verbatim.
        let txt = crate::export_document(&doc, ExportFormat::PlainText).unwrap();
        let txt = String::from_utf8(txt).unwrap();
        assert!(txt.contains("1. 20 FW Readiness Checklist, 10 Oct 26 (U) (2)"));
    }

    #[test]
    fn note_and_indorsement_layouts_honor_font_override_and_never_panic_when_empty() {
        let mut doc = indorsed_memo(1);
        doc.indorsements[0].paragraphs.clear();
        doc.indorsements[0].signature = None;
        doc.indorsements[0].memorandum_for.clear();
        let bytes = PdfExporter::new().render(&doc).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.7"));

        let mut note = MfrDocument::new_mfr("");
        note.kind = DocumentKind::MfrExplanatoryNote;
        note.paragraphs.clear();
        note.signature = None;
        let r = layout_for_export(&note, Some(11.0));
        assert!((r.metrics.font_size_pt - 11.0).abs() < 0.01);
        assert!(PdfExporter::new().render(&note).is_ok());
    }
}
