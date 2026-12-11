//! Pixel-accurate AFH 33-337 PDF 1.7 exporter powered by `pdf-writer` and `mfr-layout`.
//!
//! Consumes [`mfr_layout::RenderedDocument`] directly so exported PDF geometry matches the
//! deterministic US Letter layout engine (and GPUI live preview) point-for-point.

use mfr_core::MfrDocument;
use mfr_layout::{
    FontFace, LayoutMetrics, Rect as LayoutRect, RenderedDocument, RenderedElement, RenderedPage,
    SignatureRect, SignatureRole, TextAlign, layout_document, layout_document_at,
};
use pdf_writer::types::{AnnotationFlags, FieldType, LineCapStyle, SigFlags};
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect as PdfRect, Ref, Str, TextStr};

use crate::pdf_image::{PdfImage, Samples};
use crate::{ExportError, ExportFormat, Exporter, Result};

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
        let rendered = layout_document(doc);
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

        // Letterhead seal: one shared `/Image` XObject (+ optional alpha `/SMask`) reused by
        // every page that draws it (Page 1 only in practice).
        let seal_image = rendered
            .pages
            .iter()
            .any(|p| p.seal.is_some())
            .then(|| PdfImage::for_letterhead(doc.letterhead.custom_seal_path.as_deref()));
        let seal_id = seal_image.as_ref().map(|_| alloc.next());
        let seal_mask_id = seal_image
            .as_ref()
            .and_then(|img| img.alpha.as_ref())
            .map(|_| alloc.next());
        // Optional right-hand unit seal: only drawn when its file loads (no fallback image).
        let unit_image = rendered
            .pages
            .iter()
            .any(|p| p.unit_seal.is_some())
            .then(|| PdfImage::for_unit_seal(doc.letterhead.unit_seal_path.as_deref()))
            .flatten();
        let unit_id = unit_image.as_ref().map(|_| alloc.next());
        let unit_mask_id = unit_image
            .as_ref()
            .and_then(|img| img.alpha.as_ref())
            .map(|_| alloc.next());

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
                        (name, "Primary Signer Digital Signature".to_string())
                    }
                    SignatureRole::Junior => {
                        junior_count += 1;
                        let name = if junior_count == 1 {
                            "SignatureJunior".to_string()
                        } else {
                            format!("SignatureJunior{junior_count}")
                        };
                        (name, "Junior Signer Digital Signature".to_string())
                    }
                    // Field names are unique per indorsement / decision block (1-based).
                    SignatureRole::Indorser(k) => (
                        format!("SignatureIndorser{}", k + 1),
                        format!("Indorsement {} Signer Digital Signature", k + 1),
                    ),
                    SignatureRole::Approver(k) => (
                        format!("SignatureApprover{}", k + 1),
                        format!("Decision {} Approver Digital Signature", k + 1),
                    ),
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
            let content_buf = render_page_content(page, seal_image.as_ref(), unit_image.as_ref());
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
            {
                let daf = seal_id.zip(page.seal);
                let unit = unit_id.zip(page.unit_seal);
                if daf.is_some() || unit.is_some() {
                    let mut xobjects = resources.x_objects();
                    if let Some((id, _)) = daf {
                        xobjects.pair(Name(b"Seal"), id);
                    }
                    if let Some((id, _)) = unit {
                        xobjects.pair(Name(b"UnitSeal"), id);
                    }
                }
            }
            let mut fonts = resources.fonts();
            fonts.pair(Name(b"F1"), font_times_roman_id);
            fonts.pair(Name(b"F2"), font_times_bold_id);
            fonts.pair(Name(b"F3"), font_times_italic_id);
            fonts.pair(Name(b"F4"), font_helvetica_bold_id);
            fonts.finish();
            resources.finish();
        }

        // Seal image XObject (+ alpha soft mask).
        if let (Some(img), Some(id)) = (&seal_image, seal_id) {
            write_seal_image(&mut pdf, id, seal_mask_id, img);
        }
        if let (Some(img), Some(id)) = (&unit_image, unit_id) {
            write_seal_image(&mut pdf, id, unit_mask_id, img);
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
                .alternate_name(TextStr(&widget.alt_name));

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
        let mut rendered = layout_document(doc);
        if metrics.font_size_pt > 0.0
            && (rendered.metrics.font_size_pt - metrics.font_size_pt).abs() > 0.01
        {
            rendered = layout_document_at(doc, metrics.font_size_pt);
        }
        self.render_layout(doc, &rendered)
    }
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
    alt_name: String,
}

fn write_standard_type1_font(pdf: &mut Pdf, id: Ref, base_font: &[u8]) {
    pdf.type1_font(id)
        .base_font(Name(base_font))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
}

fn render_page_content(
    page: &RenderedPage,
    seal_image: Option<&PdfImage>,
    unit_image: Option<&PdfImage>,
) -> pdf_writer::Buf {
    let mut content = Content::new();
    // AFH 33-337 specifies black ink (#000000) for all text and graphic elements.
    content.set_fill_gray(0.0);
    content.set_stroke_gray(0.0);

    if let (Some(seal), Some(img)) = (page.seal, seal_image) {
        draw_seal_image(&mut content, Name(b"Seal"), seal, img, page.height_pt);
    }
    if let (Some(seal), Some(img)) = (page.unit_seal, unit_image) {
        draw_seal_image(&mut content, Name(b"UnitSeal"), seal, img, page.height_pt);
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

/// Paints a seal image (aspect-preserving, centered) inside its layout rect.
fn draw_seal_image(
    content: &mut Content,
    name: Name,
    seal: LayoutRect,
    img: &PdfImage,
    page_height_pt: f32,
) {
    let (dx, dy, w, h) = img.fit_within(seal.width_pt, seal.height_pt);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let x = seal.x_pt + dx;
    let y = page_height_pt - (seal.y_pt + dy + h);
    content.save_state();
    content.transform([w, 0.0, 0.0, h, x, y]);
    content.x_object(name);
    content.restore_state();
}

/// Writes the seal as an `/Image` XObject (and its 8-bit alpha as an `/SMask` image).
fn write_seal_image(pdf: &mut Pdf, id: Ref, mask_id: Option<Ref>, img: &PdfImage) {
    let (data, filter) = match &img.color {
        Samples::Jpeg(b) => (b.as_slice(), Filter::DctDecode),
        Samples::Flate(b) => (b.as_slice(), Filter::FlateDecode),
    };
    {
        let mut image = pdf.image_xobject(id, data);
        image.filter(filter);
        image.width(img.width as i32);
        image.height(img.height as i32);
        if img.gray {
            image.color_space().device_gray();
        } else {
            image.color_space().device_rgb();
        }
        image.bits_per_component(8);
        image.interpolate(true);
        if let Some(mask) = mask_id {
            image.s_mask(mask);
        }
    }
    if let (Some(mask), Some(alpha)) = (mask_id, img.alpha.as_deref()) {
        let mut m = pdf.image_xobject(mask, alpha);
        m.filter(Filter::FlateDecode);
        m.width(img.width as i32);
        m.height(img.height as i32);
        m.color_space().device_gray();
        m.bits_per_component(8);
        m.interpolate(true);
    }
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
            custom_seal_path: None,
            unit_seal_path: None,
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
            // Skip binary image XObject streams (letterhead seal); keep page content only.
            let dict_start = rest[..start].rfind("obj").unwrap_or(0);
            if !rest[dict_start..start].contains("/Subtype /Image") {
                streams.push(after[..end].to_string());
            }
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
        // The real DAF seal is painted as an image XObject (no vector placeholder circle).
        assert!(page1.contains("/Seal Do"));
        assert!(!page1.contains(" c\n"));
    }

    /// Splits the PDF into `(dictionary text, stream bytes)` for every image XObject.
    fn image_xobjects(pdf: &[u8]) -> Vec<(String, Vec<u8>)> {
        let marker = b"/Subtype /Image";
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(pos) = pdf[from..].windows(marker.len()).position(|w| w == marker) {
            let at = from + pos;
            let obj_start = pdf[..at].windows(3).rposition(|w| w == b"obj").unwrap();
            let s_pos = at + pdf[at..].windows(7).position(|w| w == b"stream\n").unwrap() + 7;
            let e_pos = s_pos + pdf[s_pos..].windows(10).position(|w| w == b"\nendstream").unwrap();
            out.push((
                String::from_utf8_lossy(&pdf[obj_start..s_pos]).into_owned(),
                pdf[s_pos..e_pos].to_vec(),
            ));
            from = e_pos;
        }
        out
    }

    #[test]
    fn default_daf_seal_is_embedded_as_image_xobject_with_alpha_smask() {
        let doc = sample_mfr();
        let bytes = PdfExporter::new().render(&doc).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/XObject <<"), "page resources must expose the seal XObject");

        let images = image_xobjects(&bytes);
        assert_eq!(images.len(), 2, "color image + alpha soft mask");
        let (dict, data) = &images[0];
        assert!(dict.contains("/Width 512") && dict.contains("/Height 512"));
        assert!(dict.contains("/ColorSpace /DeviceGray"), "DAF seal is grayscale");
        assert!(dict.contains("/Filter /FlateDecode") && dict.contains("/SMask "));
        // Valid zlib stream, decompressing to exactly 512*512 gray samples.
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(data).unwrap();
        assert_eq!(raw.len(), 512 * 512);
        // Transparent corners + ink somewhere => real seal, not a blank square.
        let (_, mask) = &images[1];
        let alpha = miniz_oxide::inflate::decompress_to_vec_zlib(mask).unwrap();
        assert_eq!(alpha.len(), 512 * 512);
        assert_eq!(alpha[0], 0, "corner must be transparent");
        assert!(alpha.iter().filter(|&&a| a > 200).count() > 20_000);

        // Seal is placed in the 1" square at (0.5", 0.5") from the top-left: 72 0 0 72 36 684.
        let streams = extract_streams(&bytes);
        assert!(streams[0].contains("72 0 0 72 36 684 cm\n/Seal Do"));
    }

    fn write_test_png(path: &std::path::Path, w: u32, h: u32) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(file, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let px: Vec<u8> = (0..w * h).flat_map(|i| [10, 20, 30, if i % 2 == 0 { 255 } else { 0 }]).collect();
        enc.write_header().unwrap().write_image_data(&px).unwrap();
    }

    #[test]
    fn unit_seal_is_drawn_upper_right_in_addition_to_the_daf_seal() {
        let dir = std::env::temp_dir().join(format!("mfr-pdf-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let unit = dir.join("unit.png");
        write_test_png(&unit, 4, 4);

        let mut doc = sample_mfr();
        doc.letterhead.unit_seal_path = Some(unit.to_string_lossy().into_owned());
        let bytes = PdfExporter::new().render(&doc).unwrap();
        // DAF (color + mask) + unit (color + mask) image XObjects.
        assert_eq!(image_xobjects(&bytes).len(), 4);
        let page1 = &extract_streams(&bytes)[0];
        assert!(page1.contains("72 0 0 72 36 684 cm\n/Seal Do"), "{page1}");
        // 0.5" from the right edge: 612 - 36 - 72 = 504.
        assert!(page1.contains("72 0 0 72 504 684 cm\n/UnitSeal Do"), "{page1}");
        assert!(String::from_utf8_lossy(&bytes).contains("/UnitSeal "));

        // Unit seal works with the DAF seal hidden, and replacing the DAF seal keeps both.
        doc.letterhead.show_seal = false;
        let bytes = PdfExporter::new().render(&doc).unwrap();
        let page1 = &extract_streams(&bytes)[0];
        assert!(!page1.contains("/Seal Do") && page1.contains("/UnitSeal Do"));
        assert_eq!(image_xobjects(&bytes).len(), 2);

        // Missing unit seal file => nothing drawn (no placeholder, no DAF fallback on the right).
        doc.letterhead.show_seal = true;
        doc.letterhead.unit_seal_path = Some(dir.join("gone.png").to_string_lossy().into_owned());
        let bytes = PdfExporter::new().render(&doc).unwrap();
        assert!(!extract_streams(&bytes)[0].contains("/UnitSeal"));
        assert_eq!(image_xobjects(&bytes).len(), 2);

        // Plain bond never shows a unit seal.
        doc.letterhead.unit_seal_path = Some(unit.to_string_lossy().into_owned());
        doc.letterhead.mode = LetterheadMode::PlainBond;
        assert!(image_xobjects(&PdfExporter::new().render(&doc).unwrap()).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn show_seal_false_embeds_no_image() {
        let mut doc = sample_mfr();
        doc.letterhead.show_seal = false;
        let bytes = PdfExporter::new().render(&doc).unwrap();
        assert!(image_xobjects(&bytes).is_empty());
        assert!(!String::from_utf8_lossy(&bytes).contains("/Seal"));
    }

    #[test]
    fn custom_png_and_jpeg_seals_are_embedded_and_bad_paths_fall_back() {
        let dir = std::env::temp_dir().join(format!("mfr-pdf-seal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // 2x1 opaque RGB PNG (red, blue) built with the same `png` crate used to decode.
        let png_path = dir.join("unit.png");
        {
            let file = std::fs::File::create(&png_path).unwrap();
            let mut enc = png::Encoder::new(file, 2, 1);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&[255, 0, 0, 0, 0, 255]).unwrap();
        }
        let mut doc = sample_mfr();
        doc.letterhead.custom_seal_path = Some(png_path.to_string_lossy().into_owned());
        let bytes = PdfExporter::new().render(&doc).unwrap();
        let images = image_xobjects(&bytes);
        assert_eq!(images.len(), 1, "opaque PNG needs no soft mask");
        assert!(images[0].0.contains("/Width 2") && images[0].0.contains("/Height 1"));
        assert!(images[0].0.contains("/ColorSpace /DeviceRGB"));
        assert!(!images[0].0.contains("/SMask"));
        // 2:1 image is letterboxed (aspect preserved) inside the 72 pt square.
        let streams = extract_streams(&bytes);
        assert!(streams[0].contains("72 0 0 36 36 702 cm\n/Seal Do"), "{}", streams[0]);

        // JPEG passes through untouched via /DCTDecode.
        let jpg_path = dir.join("unit.jpg");
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 8, 0x00, 8, 0x03]);
        jpg.extend_from_slice(&[0x01, 0x11, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00]);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9]);
        std::fs::write(&jpg_path, &jpg).unwrap();
        doc.letterhead.custom_seal_path = Some(jpg_path.to_string_lossy().into_owned());
        let bytes = PdfExporter::new().render(&doc).unwrap();
        let images = image_xobjects(&bytes);
        assert_eq!(images.len(), 1);
        assert!(images[0].0.contains("/Filter /DCTDecode"));
        assert_eq!(images[0].1, jpg);

        // Missing file => packaged DAF seal.
        doc.letterhead.custom_seal_path = Some(dir.join("gone.png").to_string_lossy().into_owned());
        let bytes = PdfExporter::new().render(&doc).unwrap();
        assert!(image_xobjects(&bytes)[0].0.contains("/Width 512"));
        let _ = std::fs::remove_dir_all(dir);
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
            assert!(!page1.contains("/Seal Do"), "seal must not be drawn");
            assert!(image_xobjects(&bytes).is_empty());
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
        assert!(page1.contains("(ATTENTION:  MAJ THOMAS MOORE) Tj"));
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

    /// `(x, text)` of every `Tm` + `Tj` pair on the page content streams.
    fn placed_text(bytes: &[u8]) -> Vec<(f32, String)> {
        let mut out = Vec::new();
        for stream in extract_streams(bytes) {
            let mut x = 0.0_f32;
            for line in stream.lines() {
                let line = line.trim();
                if let Some(tm) = line.strip_suffix(" Tm") {
                    x = tm.split_whitespace().nth(4).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                } else if let Some(t) = line.strip_suffix(") Tj").and_then(|l| l.strip_prefix('(')) {
                    out.push((x, t.to_string()));
                }
            }
        }
        out
    }

    #[test]
    fn pdf_long_and_dual_signatures_stay_inside_margins_without_collision() {
        use mfr_layout::{ElementKind, text_width_pt};
        for (auto, paras) in [(true, 1usize), (false, 40)] {
            for (jname, pname) in [
                (GENERAL, GENERAL),
                ("JANE B. ROE", GENERAL),
                (GENERAL, "JOHN A. DOE"),
            ] {
                let mut doc = MfrDocument::new_mfr("Long Signatures");
                doc.kind = DocumentKind::OfficialMemo;
                doc.auto_margins = auto;
                doc.authority_line = Some("FOR THE COMMANDER".into());
                doc.paragraphs = (0..paras).map(|i| Paragraph::new(0, format!("Body line {i}."))).collect();
                doc.signature = Some(long_sig(pname));
                doc.dual_signature_left = Some(long_sig(jname));
                let rendered = layout_document(&doc);
                let m = rendered.metrics.margins;
                let right = LETTER_WIDTH_PT - m.right_pt;
                let bytes = PdfExporter::new().render(&doc).unwrap();
                let placed = placed_text(&bytes);

                let mut seen = 0;
                for e in rendered.pages.iter().flat_map(|p| &p.elements) {
                    let is_junior = e.kind == ElementKind::JuniorSignatureBlock;
                    if !is_junior && e.kind != ElementKind::SignatureBlock {
                        continue;
                    }
                    let (x, _) = placed
                        .iter()
                        .find(|(x, t)| t == &e.text && (x - e.x_pt).abs() < 0.01)
                        .unwrap_or_else(|| panic!("{:?} missing/misplaced in the PDF", e.text));
                    let w = text_width_pt(&e.text, e.font_size_pt);
                    assert!(x + w <= right + 0.01, "{:?} overflows the right margin", e.text);
                    let primary_x = rendered.metrics.signature_x_pt;
                    if is_junior {
                        assert!(
                            x + w + mfr_layout::DUAL_SIGNATURE_GUTTER_PT <= primary_x + 0.01,
                            "junior {:?} collides with the senior column",
                            e.text
                        );
                    } else {
                        assert!(*x >= primary_x - 0.01, "senior {:?} starts left of primary column", e.text);
                    }
                    seen += 1;
                }
                assert!(seen >= 6, "signature lines printed ({seen})");
            }
        }
    }

    #[test]
    fn pdf_single_long_name_moves_block_left_and_signature_widget_follows() {
        let mut doc = MfrDocument::new_mfr("Long Name");
        doc.kind = DocumentKind::OfficialMemo;
        doc.auto_margins = false;
        doc.authority_line = Some("FOR THE COMMANDER".into());
        doc.paragraphs = vec![Paragraph::new(0, "Body text.")];
        doc.signature = Some(long_sig(GENERAL));
        let rendered = layout_document(&doc);
        let bytes = PdfExporter::new().reserve_signature_field(true).render_layout(&doc, &rendered).unwrap();
        let placed = placed_text(&bytes);
        let (name_x, _) = placed.iter().find(|(_, t)| t == GENERAL).expect("name on one line");
        assert!(*name_x < 4.5 * INCH_PT);
        assert!((name_x + mfr_layout::text_width_pt(GENERAL, 12.0) - (LETTER_WIDTH_PT - INCH_PT)).abs() < 0.01);
        let (auth_x, _) = placed.iter().find(|(_, t)| t == "FOR THE COMMANDER").unwrap();
        assert!((auth_x - name_x).abs() < 0.01);
        let primary = rendered.signatures.iter().find(|s| s.role == SignatureRole::Primary).unwrap();
        let [llx, _, urx, _] = signature_rect_to_pdf_coords(primary, LETTER_HEIGHT_PT);
        assert!((llx - name_x).abs() < 0.01 && urx <= LETTER_WIDTH_PT - INCH_PT + 0.01);
    }
}

