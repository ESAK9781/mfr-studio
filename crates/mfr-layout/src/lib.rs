//! AFH 33-337 page geometry, dynamic margin calculation, paragraph indentation,
//! pagination, and orphan-signature auto-fit engine.
//!
//! Shared by both the GPUI live preview and the PDF/DOCX exporters so preview == print.
//!
//! # Coordinate system
//! All coordinates are in typographic points (`1" = 72 pt`) on a US Letter page
//! (`612 x 792 pt`) with the origin at the **top-left** corner and `y` growing downward.
//! [`RenderedElement::y_pt`] is the top of the element's line box and
//! [`RenderedElement::baseline_y_pt`] its text baseline. PDF writers convert with
//! `pdf_y = LETTER_HEIGHT_PT - baseline_y_pt`.

pub mod text;

use mfr_core::{
    DateFormat, DocumentKind, LetterheadMode, MfrDocument, SignatureBlock,
    compute_paragraph_labels, format_date,
};
use serde::{Deserialize, Serialize};

pub use text::{
    FONT_ASCENT_FACTOR, LINE_HEIGHT_FACTOR, copperplate_width_estimate_pt, line_height_pt,
    text_width_pt, wrap_text,
};

/// US Letter dimensions in typographic points (`1 inch = 72 pt`).
pub const LETTER_WIDTH_PT: f32 = 612.0;
pub const LETTER_HEIGHT_PT: f32 = 792.0;
pub const INCH_PT: f32 = 72.0;

/// Letterhead line 1 (`DEPARTMENT OF THE AIR FORCE`) top: 5/8" from the top edge.
pub const LETTERHEAD_LINE1_TOP_PT: f32 = 0.625 * INCH_PT;
pub const LETTERHEAD_LINE1_SIZE_PT: f32 = 12.0;
/// Gap between letterhead line 1 and line 2.
pub const LETTERHEAD_LINE_GAP_PT: f32 = 3.0;
pub const LETTERHEAD_LINE2_SIZE_PT: f32 = 10.5;
/// Optional seal at the upper left, between 0.5" and 1.0" (here: 0.5" offset, 1.0" square).
pub const SEAL_RECT: Rect = Rect {
    x_pt: 0.5 * INCH_PT,
    y_pt: 0.5 * INCH_PT,
    width_pt: 1.0 * INCH_PT,
    height_pt: 1.0 * INCH_PT,
};
/// Continuation-page number: 0.5" from the top, flush right.
pub const PAGE_NUMBER_TOP_PT: f32 = 0.5 * INCH_PT;
/// Continuation-page text begins this many lines below the page number.
pub const CONTINUATION_LINES_BELOW_PAGE_NUMBER: usize = 4;
/// Signature block / authority line left edge: 4.5" from the left edge of the page.
pub const SIGNATURE_X_PT: f32 = 4.5 * INCH_PT;
/// Auto-fit font sizes, in order of preference (hard floor 10 pt).
pub const AUTO_FIT_FONT_SIZES_PT: [f32; 3] = [12.0, 11.0, 10.0];
/// Spacing between a paragraph label and its text (two spaces).
const LABEL_SEPARATOR: &str = "  ";
/// Gap between the junior (left) signature column and the primary column.
const DUAL_SIGNATURE_GUTTER_PT: f32 = 0.25 * INCH_PT;

/// Computed page margins in points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageMargins {
    pub top_to_date_pt: f32,
    pub left_pt: f32,
    pub right_pt: f32,
    pub bottom_pt: f32,
}

impl PageMargins {
    /// Standard 1-inch margins with 1.75" top-to-date (AFH 33-337 p. 163–164).
    pub fn standard() -> Self {
        Self {
            top_to_date_pt: 1.75 * INCH_PT,
            left_pt: 1.0 * INCH_PT,
            right_pt: 1.0 * INCH_PT,
            bottom_pt: 1.0 * INCH_PT,
        }
    }

    /// Dynamic margins based on estimated body line count (AFH 33-337 p. 163):
    /// - >= 20 lines -> 1.0"
    /// - 10-19 lines -> 1.25" (within 1" to 1.5")
    /// - 1-9 lines   -> 1.5"  (within 1.5" to 2")
    pub fn for_line_count(body_lines: usize) -> Self {
        let side = if body_lines >= 20 {
            1.0 * INCH_PT
        } else if body_lines >= 10 {
            1.25 * INCH_PT
        } else {
            1.5 * INCH_PT
        };
        Self {
            top_to_date_pt: 1.75 * INCH_PT,
            left_pt: side,
            right_pt: side,
            bottom_pt: 1.0 * INCH_PT,
        }
    }
}

/// Summary metrics produced by the layout engine for preview, export, and linting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutMetrics {
    pub font_size_pt: f32,
    pub margins: PageMargins,
    /// Wrapped body-text lines at 12 pt with 1" margins (drives dynamic margins).
    pub estimated_body_lines: usize,
    pub page_count: usize,
    /// `true` when the signature block would have landed alone on a continuation page and
    /// font auto-fit could not (or was not allowed to) prevent it. The layout still protects
    /// the signature by pulling text lines onto its page.
    pub signature_orphaned: bool,
    pub signature_x_pt: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FontFace {
    TimesRoman,
    CopperplateGothicBold,
}

/// How a renderer with its own font metrics should anchor the element.
///
/// `x_pt` is always the resolved left edge; for `Center` the anchor is `x_pt + width_pt / 2`,
/// for `Right` it is `x_pt + width_pt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ElementKind {
    LetterheadDepartment,
    LetterheadOrganization,
    Date,
    MemorandumFor,
    Attention,
    From,
    Subject,
    References,
    ParagraphLabel,
    ParagraphText,
    AuthorityLine,
    SignedStamp,
    SignatureBlock,
    JuniorSignatureBlock,
    Attachments,
    CourtesyCopies,
    Distribution,
    FileDesignator,
    PageNumber,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x_pt: f32,
    pub y_pt: f32,
    pub width_pt: f32,
    pub height_pt: f32,
}

/// A single positioned run of text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderedElement {
    pub kind: ElementKind,
    pub text: String,
    pub x_pt: f32,
    pub y_pt: f32,
    pub baseline_y_pt: f32,
    pub width_pt: f32,
    pub font_size_pt: f32,
    pub font: FontFace,
    pub align: TextAlign,
    pub underline: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderedPage {
    /// 0-based page index.
    pub index: usize,
    pub width_pt: f32,
    pub height_pt: f32,
    /// `true` for pages 2+ (plain bond, no letterhead).
    pub is_continuation: bool,
    /// Seal placement (page 1, computer-generated letterhead with seal only).
    pub seal: Option<Rect>,
    pub elements: Vec<RenderedElement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignatureRole {
    /// Senior/primary signer at 4.5".
    Primary,
    /// Junior signer at the left margin (dual signatures).
    Junior,
}

/// The blank signing space directly above a signature block's name line
/// (three line heights), where a CAC/PIV signature appearance is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SignatureRect {
    pub role: SignatureRole,
    pub page_index: usize,
    pub x_pt: f32,
    pub y_pt: f32,
    pub width_pt: f32,
    pub height_pt: f32,
}

/// Fully positioned document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderedDocument {
    pub pages: Vec<RenderedPage>,
    pub metrics: LayoutMetrics,
    pub line_height_pt: f32,
    pub signatures: Vec<SignatureRect>,
    /// Attachments did not fit below the signature block and are listed on a separate page.
    pub attachments_on_separate_page: bool,
    /// Text lines moved onto the signature page to keep it from standing alone.
    pub lines_pulled_for_signature: usize,
}

/// Computes layout metrics for a document (thin wrapper over [`layout_document`]).
pub fn compute_layout_metrics(doc: &MfrDocument) -> LayoutMetrics {
    layout_document(doc).metrics
}

/// Lays out a document, applying 12 → 11 → 10 pt auto-fit (when `doc.auto_fit_font`) if the
/// signature block would otherwise stand alone on a continuation page.
pub fn layout_document(doc: &MfrDocument) -> RenderedDocument {
    let base = layout_document_at(doc, AUTO_FIT_FONT_SIZES_PT[0]);
    if !base.metrics.signature_orphaned || !doc.auto_fit_font {
        return base;
    }
    AUTO_FIT_FONT_SIZES_PT[1..]
        .iter()
        .map(|&size| layout_document_at(doc, size))
        .find(|r| !r.metrics.signature_orphaned)
        .unwrap_or(base)
}

/// Lays out a document at a fixed font size (no auto-fit). Useful for previewing the
/// effect of a proposed font size.
pub fn layout_document_at(doc: &MfrDocument, font_size_pt: f32) -> RenderedDocument {
    let estimated_body_lines = count_body_lines(doc);
    let margins = if doc.auto_margins {
        PageMargins::for_line_count(estimated_body_lines)
    } else {
        PageMargins::standard()
    };
    let ctx = Ctx {
        size: font_size_pt,
        lh: line_height_pt(font_size_pt),
        left: margins.left_pt,
        right_edge: LETTER_WIDTH_PT - margins.right_pt,
    };

    let mut blocks = build_blocks(doc, &ctx);
    let bottom = LETTER_HEIGHT_PT - margins.bottom_pt;
    let cont_top = continuation_text_top(ctx.lh);
    let cap_first = capacity(bottom - margins.top_to_date_pt, ctx.lh);
    let cap_cont = capacity(bottom - cont_top, ctx.lh);
    let pag = paginate(&mut blocks, cap_first, cap_cont);

    let mut pages: Vec<RenderedPage> = (0..pag.page_count)
        .map(|index| RenderedPage {
            index,
            width_pt: LETTER_WIDTH_PT,
            height_pt: LETTER_HEIGHT_PT,
            is_continuation: index > 0,
            seal: None,
            elements: Vec::new(),
        })
        .collect();

    add_letterhead(doc, &mut pages[0]);

    let row_y = |page: usize, row: usize| {
        let top = if page == 0 {
            margins.top_to_date_pt
        } else {
            cont_top
        };
        top + row as f32 * ctx.lh
    };

    let mut signatures = Vec::new();
    for pl in &pag.placements {
        let block = &blocks[pl.block];
        let y = row_y(pl.page, pl.row);
        for piece in &block.lines[pl.line].pieces {
            pages[pl.page].elements.push(piece.render(y));
        }
        if block.name_line == Some(pl.line) {
            signatures.extend(block.sig_columns.iter().map(|&(role, x, w)| SignatureRect {
                role,
                page_index: pl.page,
                x_pt: x,
                y_pt: y - 3.0 * ctx.lh,
                width_pt: w,
                height_pt: 3.0 * ctx.lh,
            }));
        }
    }

    let page_count = pages.len();
    let numbered = page_count >= 3 || (page_count == 2 && doc.show_page_numbers_on_two_page);
    if numbered {
        for page in pages.iter_mut().skip(1) {
            let label = (page.index + 1).to_string();
            let mut piece = ctx.piece(ElementKind::PageNumber, label, 0.0);
            piece.x = ctx.right_edge - piece.width;
            piece.align = TextAlign::Right;
            page.elements.insert(0, piece.render(PAGE_NUMBER_TOP_PT));
        }
    }

    RenderedDocument {
        pages,
        metrics: LayoutMetrics {
            font_size_pt,
            margins,
            estimated_body_lines,
            page_count,
            signature_orphaned: pag.orphan_detected,
            signature_x_pt: SIGNATURE_X_PT,
        },
        line_height_pt: ctx.lh,
        signatures,
        attachments_on_separate_page: pag.attachments_overflow,
        lines_pulled_for_signature: pag.pulled,
    }
}

/// Top of the first text line on a continuation page.
pub fn continuation_text_top(line_height: f32) -> f32 {
    PAGE_NUMBER_TOP_PT + CONTINUATION_LINES_BELOW_PAGE_NUMBER as f32 * line_height
}

fn capacity(available_pt: f32, lh: f32) -> usize {
    ((available_pt / lh) + 1e-3).floor().max(1.0) as usize
}

/// Wrapped body-text line count at 12 pt with standard 1" margins.
fn count_body_lines(doc: &MfrDocument) -> usize {
    let m = PageMargins::standard();
    let ctx = Ctx {
        size: 12.0,
        lh: line_height_pt(12.0),
        left: m.left_pt,
        right_edge: LETTER_WIDTH_PT - m.right_pt,
    };
    paragraph_blocks(doc, &ctx)
        .iter()
        .map(|b| b.lines.len())
        .sum()
}

fn add_letterhead(doc: &MfrDocument, page: &mut RenderedPage) {
    if doc.letterhead.mode != LetterheadMode::ComputerGenerated {
        return;
    }
    let mut y = LETTERHEAD_LINE1_TOP_PT;
    let lines = [
        (
            ElementKind::LetterheadDepartment,
            &doc.letterhead.department_line,
            LETTERHEAD_LINE1_SIZE_PT,
        ),
        (
            ElementKind::LetterheadOrganization,
            &doc.letterhead.organization_line,
            LETTERHEAD_LINE2_SIZE_PT,
        ),
    ];
    for (kind, text, size) in lines {
        let text = text.to_uppercase();
        let width = copperplate_width_estimate_pt(&text, size);
        page.elements.push(RenderedElement {
            kind,
            x_pt: (LETTER_WIDTH_PT - width) / 2.0,
            y_pt: y,
            baseline_y_pt: y + size * FONT_ASCENT_FACTOR,
            width_pt: width,
            font_size_pt: size,
            font: FontFace::CopperplateGothicBold,
            align: TextAlign::Center,
            underline: false,
            text,
        });
        y += size + LETTERHEAD_LINE_GAP_PT;
    }
    if doc.letterhead.show_seal {
        page.seal = Some(SEAL_RECT);
    }
}

// ---------------------------------------------------------------------------------------
// Flow model
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Piece {
    kind: ElementKind,
    text: String,
    x: f32,
    width: f32,
    size: f32,
    align: TextAlign,
    underline: bool,
}

impl Piece {
    fn render(&self, y: f32) -> RenderedElement {
        RenderedElement {
            kind: self.kind,
            text: self.text.clone(),
            x_pt: self.x,
            y_pt: y,
            baseline_y_pt: y + self.size * FONT_ASCENT_FACTOR,
            width_pt: self.width,
            font_size_pt: self.size,
            font: FontFace::TimesRoman,
            align: self.align,
            underline: self.underline,
        }
    }
}

/// One row of text (possibly several pieces, e.g. a label + text, or dual signatures).
#[derive(Debug, Clone, Default)]
struct FlowLine {
    pieces: Vec<Piece>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Heading,
    Paragraph,
    Signature,
    Attachments,
    AttachmentList,
    Closing,
}

#[derive(Debug, Clone)]
struct Block {
    kind: BlockKind,
    /// Blank lines before this block (dropped at the top of a continuation page).
    gap_before: usize,
    lines: Vec<FlowLine>,
    /// Signature name line within `lines`.
    name_line: Option<usize>,
    /// `(role, x, width)` of each signature column.
    sig_columns: Vec<(SignatureRole, f32, f32)>,
    /// Attachments: replacement lines used when the list overflows to its own page.
    overflow_alt: Option<Vec<FlowLine>>,
    /// Always start on a fresh page.
    new_page: bool,
}

impl Block {
    fn new(kind: BlockKind, gap_before: usize, lines: Vec<FlowLine>) -> Self {
        Self {
            kind,
            gap_before,
            lines,
            name_line: None,
            sig_columns: Vec::new(),
            overflow_alt: None,
            new_page: false,
        }
    }
}

struct Ctx {
    size: f32,
    lh: f32,
    left: f32,
    right_edge: f32,
}

impl Ctx {
    fn width(&self, text: &str) -> f32 {
        text_width_pt(text, self.size)
    }

    fn piece(&self, kind: ElementKind, text: impl Into<String>, x: f32) -> Piece {
        let text = text.into();
        Piece {
            kind,
            width: self.width(&text),
            text,
            x,
            size: self.size,
            align: TextAlign::Left,
            underline: false,
        }
    }

    /// Lines wrapped between `x` and the right margin, every line aligned at `x`.
    fn aligned(&self, kind: ElementKind, x: f32, text: &str) -> Vec<FlowLine> {
        let w = self.right_edge - x;
        wrap_text(text, w, w, self.size)
            .into_iter()
            .map(|t| line_of(self, kind, t, x))
            .collect()
    }

    /// `label` flush left, text after it, continuation lines aligned under the text.
    fn hanging(&self, kind: ElementKind, label: &str, text: &str) -> Vec<FlowLine> {
        let x = self.left + self.width(label);
        let mut lines = self.aligned(kind, x, text);
        lines[0].pieces.insert(0, self.piece(kind, label, self.left));
        lines
    }

    /// Flush-left lines using the full text width.
    fn flush(&self, kind: ElementKind, text: &str) -> Vec<FlowLine> {
        self.aligned(kind, self.left, text)
    }
}

fn line_of(ctx: &Ctx, kind: ElementKind, text: String, x: f32) -> FlowLine {
    let pieces = if text.is_empty() {
        Vec::new()
    } else {
        vec![ctx.piece(kind, text, x)]
    };
    FlowLine { pieces }
}

fn blank() -> FlowLine {
    FlowLine::default()
}

// ---------------------------------------------------------------------------------------
// Block builders
// ---------------------------------------------------------------------------------------

fn build_blocks(doc: &MfrDocument, ctx: &Ctx) -> Vec<Block> {
    let mut blocks = vec![heading_block(doc, ctx)];
    let mut body = paragraph_blocks(doc, ctx);
    if let Some(first) = body.first_mut() {
        first.gap_before = 1;
    }
    blocks.extend(body);

    let sig = signature_block(doc, ctx);
    let has_sig = sig.is_some();
    blocks.extend(sig);

    let attachments = attachments_block(doc, ctx);
    let has_atch = attachments.is_some();
    blocks.extend(attachments);

    let after_closing_gap = |prior: bool| if prior { 1 } else { 2 };
    if !doc.courtesy_copies.is_empty() {
        let mut lines = ctx.flush(ElementKind::CourtesyCopies, "cc:");
        for cc in &doc.courtesy_copies {
            let text = match &cc.note {
                Some(note) if !note.is_empty() => format!("{} {}", cc.recipient, note),
                _ => cc.recipient.clone(),
            };
            lines.extend(ctx.flush(ElementKind::CourtesyCopies, &text));
        }
        blocks.push(Block::new(
            BlockKind::Closing,
            after_closing_gap(has_atch),
            lines,
        ));
    }
    if !doc.distribution.is_empty() {
        let mut lines = ctx.flush(ElementKind::Distribution, "DISTRIBUTION:");
        for d in &doc.distribution {
            lines.extend(ctx.flush(ElementKind::Distribution, d));
        }
        let prior = has_atch || !doc.courtesy_copies.is_empty();
        blocks.push(Block::new(
            BlockKind::Closing,
            after_closing_gap(prior),
            lines,
        ));
    }
    if let Some(afd) = doc
        .automated_file_designator
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        let prior = has_atch || !doc.courtesy_copies.is_empty() || !doc.distribution.is_empty();
        let gap = if prior || !has_sig { 1 } else { 2 };
        blocks.push(Block::new(
            BlockKind::Closing,
            gap,
            ctx.flush(ElementKind::FileDesignator, afd),
        ));
    }
    blocks
}

fn heading_block(doc: &MfrDocument, ctx: &Ctx) -> Block {
    let mut lines = Vec::new();

    // Date: 1.75" from top, flush right.
    let date = doc.formatted_date();
    let mut date_piece = ctx.piece(ElementKind::Date, date, 0.0);
    date_piece.x = ctx.right_edge - date_piece.width;
    date_piece.align = TextAlign::Right;
    lines.push(FlowLine {
        pieces: vec![date_piece],
    });
    lines.push(blank());

    // MEMORANDUM FOR (2nd line below date), extra addressees aligned under the first.
    let label = "MEMORANDUM FOR  ";
    let addr_x = ctx.left + ctx.width(label);
    let recipients: Vec<&str> = if doc.memorandum_for.is_empty() {
        vec!["RECORD"]
    } else {
        doc.memorandum_for.iter().map(String::as_str).collect()
    };
    lines.extend(ctx.hanging(ElementKind::MemorandumFor, label, recipients[0]));
    for r in &recipients[1..] {
        lines.extend(ctx.aligned(ElementKind::MemorandumFor, addr_x, r));
    }
    if doc.kind == DocumentKind::InTurnMemo {
        lines.extend(ctx.aligned(ElementKind::MemorandumFor, addr_x, "IN TURN"));
    }

    // ATTENTION:/ATTN:/THROUGH: immediately below, aligned under the address.
    if let Some(att) = doc.attention.as_deref().filter(|s| !s.trim().is_empty()) {
        let upper = att.trim_start().to_uppercase();
        let text = if ["ATTENTION:", "ATTN:", "THROUGH:"]
            .iter()
            .any(|p| upper.starts_with(p))
        {
            att.trim().to_string()
        } else {
            format!("ATTENTION:  {}", att.trim())
        };
        lines.extend(ctx.aligned(ElementKind::Attention, addr_x, &text));
    }

    // FROM: (omitted on MFRs), 2nd line below.
    if !doc.kind.omits_from_line()
        && let Some(from) = &doc.from
    {
        lines.push(blank());
        let label = "FROM:  ";
        let x = ctx.left + ctx.width(label);
        lines.extend(ctx.hanging(ElementKind::From, label, &from.org_symbol));
        for extra in [&from.street_address, &from.city_state_zip]
            .into_iter()
            .flatten()
        {
            lines.extend(ctx.aligned(ElementKind::From, x, extra));
        }
    }

    // SUBJECT:, 2nd line below; continuation lines under the first character of the title.
    lines.push(blank());
    let mut subject = doc.subject.trim().to_string();
    if let Some(d) = doc.suspense_date
        && !subject.to_uppercase().contains("SUSPENSE")
    {
        subject = format!(
            "{subject} (SUSPENSE: {})",
            format_date(d, DateFormat::MilitaryLong)
        );
    }
    lines.extend(ctx.hanging(ElementKind::Subject, "SUBJECT:  ", &subject));

    // References, 2nd line below SUBJECT:.
    if !doc.references.is_empty() {
        lines.push(blank());
        let cite = |r: &mfr_core::ReferenceItem| {
            if r.notal {
                format!("{} (NOTAL)", r.citation)
            } else {
                r.citation.clone()
            }
        };
        if let [single] = doc.references.as_slice() {
            lines.extend(ctx.hanging(ElementKind::References, "Reference:  ", &cite(single)));
        } else {
            let label = "References:  ";
            let item_x = ctx.left + ctx.width(label);
            for (i, r) in doc.references.iter().enumerate() {
                let letter = format!("({}) ", (b'a' + (i % 26) as u8) as char);
                let text_x = item_x + ctx.width(&letter);
                let mut item = ctx.aligned(ElementKind::References, text_x, &cite(r));
                item[0]
                    .pieces
                    .insert(0, ctx.piece(ElementKind::References, letter, item_x));
                if i == 0 {
                    item[0]
                        .pieces
                        .insert(0, ctx.piece(ElementKind::References, label, ctx.left));
                }
                lines.extend(item);
            }
        }
    }

    Block::new(BlockKind::Heading, 0, lines)
}

/// Nominal labels used to estimate indents when a depth is skipped.
const NOMINAL_LABELS: [&str; 7] = ["1.", "a.", "(1)", "(a)", "1", "a", "[1]"];

/// One block per body paragraph. The label of depth `d` aligns under the first character of
/// the depth `d - 1` text; every line after the first wraps flush with the left margin.
fn paragraph_blocks(doc: &MfrDocument, ctx: &Ctx) -> Vec<Block> {
    let labels = compute_paragraph_labels(&doc.paragraphs);
    let mut text_starts = [0.0_f32; 7];
    let mut x = ctx.left;
    for (d, nominal) in NOMINAL_LABELS.iter().enumerate() {
        x += ctx.width(nominal) + ctx.width(LABEL_SEPARATOR);
        text_starts[d] = x;
    }

    let full_width = ctx.right_edge - ctx.left;
    doc.paragraphs
        .iter()
        .zip(labels)
        .map(|(p, label)| {
            let depth = usize::from(p.depth).min(6);
            let label_x = if depth == 0 {
                ctx.left
            } else {
                text_starts[depth - 1]
            };
            let text_x = if label.text.is_empty() {
                label_x
            } else {
                label_x + ctx.width(&label.text) + ctx.width(LABEL_SEPARATOR)
            };
            text_starts[depth] = text_x;

            let wrapped = wrap_text(&p.text, ctx.right_edge - text_x, full_width, ctx.size);
            let lines = wrapped
                .into_iter()
                .enumerate()
                .map(|(i, t)| {
                    let x = if i == 0 { text_x } else { ctx.left };
                    let mut line = line_of(ctx, ElementKind::ParagraphText, t, x);
                    if i == 0 && !label.text.is_empty() {
                        let mut lp = ctx.piece(ElementKind::ParagraphLabel, &label.text, label_x);
                        lp.underline = label.underlined;
                        line.pieces.insert(0, lp);
                    }
                    line
                })
                .collect();
            Block::new(BlockKind::Paragraph, 1, lines)
        })
        .collect()
}

/// Signature block rows at `x`, wrapping long lines under the 3rd character of the line above.
fn signature_rows(ctx: &Ctx, kind: ElementKind, sig: &SignatureBlock, x: f32, right: f32) -> Vec<Piece> {
    let mut rows = Vec::new();
    let texts = [
        Some(sig.name_line.as_str()),
        Some(sig.title_or_office_line.as_str()),
        sig.organization_line.as_deref(),
    ];
    for text in texts.into_iter().flatten().filter(|t| !t.is_empty()) {
        let indent: String = text.chars().take(2).collect();
        let cont_x = x + ctx.width(&indent);
        for (i, t) in wrap_text(text, right - x, right - cont_x, ctx.size)
            .into_iter()
            .enumerate()
        {
            rows.push(ctx.piece(kind, t, if i == 0 { x } else { cont_x }));
        }
    }
    rows
}

fn signature_block(doc: &MfrDocument, ctx: &Ctx) -> Option<Block> {
    let authority = doc
        .authority_line
        .as_deref()
        .filter(|s| !s.trim().is_empty());
    if doc.signature.is_none() && doc.dual_signature_left.is_none() {
        // No signer: an authority line alone sits 2nd line below the text.
        return authority.map(|a| {
            let lines = ctx.aligned(ElementKind::AuthorityLine, SIGNATURE_X_PT, a);
            Block::new(BlockKind::Signature, 1, lines)
        });
    }

    let mut lines = Vec::new();
    let gap_before = if let Some(a) = authority {
        lines.extend(ctx.aligned(ElementKind::AuthorityLine, SIGNATURE_X_PT, a));
        lines.extend([blank(), blank(), blank()]);
        1
    } else {
        3
    };

    // Line directly above the name line: optional //SIGNED// stamp.
    let junior_x = ctx.left;
    let junior_right = SIGNATURE_X_PT - DUAL_SIGNATURE_GUTTER_PT;
    let mut stamp = blank();
    let mut columns = Vec::new();
    let mut primary_rows = Vec::new();
    let mut junior_rows = Vec::new();
    if let Some(sig) = &doc.dual_signature_left {
        if sig.electronic_signed_stamp {
            stamp.pieces.push(ctx.piece(ElementKind::SignedStamp, "//SIGNED//", junior_x));
        }
        junior_rows = signature_rows(ctx, ElementKind::JuniorSignatureBlock, sig, junior_x, junior_right);
        columns.push((SignatureRole::Junior, junior_x, junior_right - junior_x));
    }
    if let Some(sig) = &doc.signature {
        if sig.electronic_signed_stamp {
            stamp
                .pieces
                .push(ctx.piece(ElementKind::SignedStamp, "//SIGNED//", SIGNATURE_X_PT));
        }
        primary_rows = signature_rows(ctx, ElementKind::SignatureBlock, sig, SIGNATURE_X_PT, ctx.right_edge);
        columns.insert(
            0,
            (
                SignatureRole::Primary,
                SIGNATURE_X_PT,
                ctx.right_edge - SIGNATURE_X_PT,
            ),
        );
    }
    lines.push(stamp);

    let name_line = lines.len();
    let rows = primary_rows.len().max(junior_rows.len()).max(1);
    let mut junior_rows = junior_rows.into_iter();
    let mut primary_rows = primary_rows.into_iter();
    for _ in 0..rows {
        let pieces = junior_rows.next().into_iter().chain(primary_rows.next()).collect();
        lines.push(FlowLine { pieces });
    }

    let mut block = Block::new(BlockKind::Signature, gap_before, lines);
    block.name_line = Some(name_line);
    block.sig_columns = columns;
    Some(block)
}

fn attachments_block(doc: &MfrDocument, ctx: &Ctx) -> Option<Block> {
    let n = doc.attachments.len();
    if n == 0 {
        return None;
    }
    let describe = |a: &mfr_core::AttachmentItem| {
        let mut s = String::new();
        if let Some(c) = a.classification.as_deref().filter(|c| !c.is_empty()) {
            if c.starts_with('(') {
                s.push_str(c);
            } else {
                s.push_str(&format!("({c})"));
            }
            s.push(' ');
        }
        s.push_str(&a.description);
        if let Some(copies) = a.copies.filter(|&c| c > 1) {
            s.push_str(&format!(" ({copies})"));
        }
        if a.notal {
            s.push_str(" (NOTAL)");
        }
        if a.separate_cover {
            s.push_str(" (sep cover)");
        }
        s
    };

    let (heading, alt) = if n == 1 {
        ("Attachment:".to_string(), "Attachment (listed on next page)".to_string())
    } else {
        (
            format!("{n} Attachments:"),
            format!("{n} Attachments (listed on next page)"),
        )
    };
    let mut lines = ctx.flush(ElementKind::Attachments, &heading);
    if n == 1 {
        lines.extend(ctx.flush(ElementKind::Attachments, &describe(&doc.attachments[0])));
    } else {
        for (i, a) in doc.attachments.iter().enumerate() {
            let label = format!("{}. ", i + 1);
            lines.extend(ctx.hanging(ElementKind::Attachments, &label, &describe(a)));
        }
    }
    let mut block = Block::new(BlockKind::Attachments, 2, lines);
    block.overflow_alt = Some(ctx.flush(ElementKind::Attachments, &alt));
    Some(block)
}

// ---------------------------------------------------------------------------------------
// Pagination
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Placement {
    page: usize,
    row: usize,
    block: usize,
    line: usize,
}

struct Pagination {
    placements: Vec<Placement>,
    page_count: usize,
    orphan_detected: bool,
    pulled: usize,
    attachments_overflow: bool,
}

/// Places blocks line by line, enforcing:
/// - paragraphs under 4 lines are never split; longer ones keep >= 2 lines on each page;
/// - the signature group is kept together and never starts a continuation page alone
///   (text lines are pulled onto its page instead);
/// - attachments are never split; on overflow a "listed on next page" line replaces them
///   and the list moves to its own page at the end.
fn paginate(blocks: &mut Vec<Block>, cap_first: usize, cap_cont: usize) -> Pagination {
    let cap = |page: usize| if page == 0 { cap_first } else { cap_cont };
    let mut placements: Vec<Placement> = Vec::new();
    let (mut page, mut used) = (0usize, 0usize);
    let mut orphan_detected = false;
    let mut pulled = 0;
    let mut attachments_overflow = false;
    let mut sig_pull_attempted = false;
    let (mut i, mut start) = (0usize, 0usize);

    while i < blocks.len() {
        let len = blocks[i].lines.len();
        if blocks[i].new_page && start == 0 && used > 0 {
            page += 1;
            used = 0;
        }
        if start >= len {
            i += 1;
            start = 0;
            continue;
        }
        let remaining = len - start;
        let gap = if used == 0 || start > 0 {
            0
        } else {
            blocks[i].gap_before
        };
        let avail = cap(page).saturating_sub(used + gap);
        let place = |count: usize, placements: &mut Vec<Placement>, used: &mut usize| {
            let row0 = *used + gap;
            for k in 0..count {
                placements.push(Placement {
                    page,
                    row: row0 + k,
                    block: i,
                    line: start + k,
                });
            }
            *used = row0 + count;
        };

        // Hard rule: the signature block never starts a continuation page without at least
        // 2 lines of text. Detect it up front (doesn't fit here, or would land on a
        // continuation page with < 2 text lines) and pull text lines along.
        if blocks[i].kind == BlockKind::Signature && start == 0 && !sig_pull_attempted {
            sig_pull_attempted = true;
            let fits = remaining <= avail;
            let text_here = placements
                .iter()
                .rev()
                .take_while(|p| p.page == page)
                .filter(|p| blocks[p.block].kind == BlockKind::Paragraph)
                .count();
            if !fits || (page > 0 && text_here < 2) {
                orphan_detected = true;
                let m = pull_count(&placements, blocks, i, page);
                if m > 0 {
                    let moved = placements.split_off(placements.len() - m);
                    page = moved[0].page + 1;
                    pulled = m;
                    let mut row = 0;
                    let mut prev_block = None;
                    for mut pl in moved {
                        if let Some(pb) = prev_block {
                            row += if pb == pl.block {
                                1
                            } else {
                                1 + blocks[pl.block].gap_before
                            };
                        }
                        prev_block = Some(pl.block);
                        pl.page = page;
                        pl.row = row;
                        placements.push(pl);
                    }
                    used = row + 1;
                } else if !fits {
                    page += 1;
                    used = 0;
                }
                continue;
            }
        }

        if remaining <= avail {
            place(remaining, &mut placements, &mut used);
            i += 1;
            start = 0;
            continue;
        }
        if used == 0 {
            // Larger than an entire fresh page: split as late as possible.
            place(avail, &mut placements, &mut used);
            start += avail;
            page += 1;
            used = 0;
            continue;
        }

        match blocks[i].kind {
            BlockKind::Attachments if !attachments_overflow => {
                // Use the "(listed on next page)" line only if it fits below the signature;
                // otherwise the whole (unsplit) list simply moves to the next page.
                let alt_fits = blocks[i]
                    .overflow_alt
                    .as_ref()
                    .is_some_and(|alt| used + gap + alt.len() <= cap(page));
                if alt_fits && let Some(alt) = blocks[i].overflow_alt.take() {
                    attachments_overflow = true;
                    let list = std::mem::replace(&mut blocks[i].lines, alt);
                    let mut list_block = Block::new(BlockKind::AttachmentList, 0, list);
                    list_block.new_page = true;
                    blocks.push(list_block);
                    continue;
                }
                page += 1;
                used = 0;
            }
            BlockKind::Paragraph if len >= 4 => {
                let take = avail.min(remaining.saturating_sub(2));
                if take >= 2 {
                    place(take, &mut placements, &mut used);
                    start += take;
                }
                page += 1;
                used = 0;
            }
            _ => {
                page += 1;
                used = 0;
            }
        }
    }

    let page_count = placements.iter().map(|p| p.page + 1).max().unwrap_or(1);
    Pagination {
        placements,
        page_count,
        orphan_detected,
        pulled,
        attachments_overflow,
    }
}

/// How many trailing placements to carry with the signature block onto its page.
///
/// Gathers at least 2 lines of text (walking back across short paragraphs, at most to the
/// page before `page`) while honoring the split rules: a paragraph under 4 lines moves
/// whole, and a split paragraph keeps at least 2 lines on each page. Returns 0 when that
/// would leave the source page empty.
fn pull_count(placements: &[Placement], blocks: &[Block], sig: usize, page: usize) -> usize {
    let min_page = page.saturating_sub(1);
    let mut m = 0;
    let mut b = sig;
    while m < 2 && b > 0 {
        b -= 1;
        if blocks[b].kind != BlockKind::Paragraph {
            break;
        }
        let k = placements[..placements.len() - m]
            .iter()
            .rev()
            .take_while(|p| p.page >= min_page && p.block == b)
            .count();
        let n = blocks[b].lines.len();
        let need = (2 - m).max(2);
        if n >= 4 && k >= need + 2 {
            m += need;
            break;
        }
        m += k;
        if k < n {
            // The paragraph continues on an earlier page (or beyond the walk window).
            break;
        }
    }
    if m == 0 || m >= placements.len() {
        return 0;
    }
    let src_page = placements[placements.len() - m].page;
    let left_on_src = placements[..placements.len() - m]
        .iter()
        .filter(|p| p.page == src_page)
        .count();
    if left_on_src == 0 { 0 } else { m }
}

#[cfg(test)]
mod tests;
